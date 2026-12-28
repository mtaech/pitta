//! 纯内存快速识图与原生图片选择器辅助模块。
//!
//! - 不落盘任何 `.pt/` / `folder_db` / `global.db`；
//! - 支持本地成图/RAW（经 `decode_image_for_recognition`）、`dataUri` / `bytesBase64`、剪贴板来源；
//! - 始终输出解码后的预览 JPEG data URI，以及识别成功后的框选标注 JPEG data URI；
//! - 异步入口通过纯 `std` 线程 + `Waker` `Future` 离开 UI/JS 线程执行，绝不阻塞主线程或持锁跑推理；
//! - 识别器装配或推理失败时诚实返回错误原因，绝不吞错伪装成 `no_model`。

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nsh_core::JsonValue;
use photo_config::{AppConfig, TileDetectionMode as CfgTileMode};
use photo_domain::{BBox, ImageFormat, Recognition};
use photo_recognize::{
    ClassifierMode, RecognizeInput, RecognizeMode, RecognizeOptions, TileDetectionMode,
};
use pitta_state::SharedRecognizer;
use serde_json::json;

const QUICK_RECOGNIZE_MAX_SIDE: u32 = 2048;
const QUICK_PREVIEW_MAX_EDGE: u32 = 1200;
const QUICK_PREVIEW_JPEG_QUALITY: u8 = 88;
static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 单张图片选择器允许的扩展名（覆盖常见成图与主流相机 RAW）。
pub const IMAGE_PICKER_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "gif", "heif", "heic", "cr2", "cr3",
    "nef", "arw", "rw2", "orf", "raf", "dng",
];

/// 快速识图异步执行所需的只读快照与共享识别器句柄（在持锁阶段一次性克隆）。
pub struct QuickIdentifyCtx {
    pub config: AppConfig,
    pub has_global_history: bool,
    pub current_dir: Option<PathBuf>,
    pub recognizer: SharedRecognizer,
    pub recognizer_resident: Arc<AtomicBool>,
}

/// 纯 `std` 后台线程 Future：在独立 OS 线程上运行阻塞任务并在完成后唤醒执行器。
pub fn run_off_thread<T, F>(work: F) -> impl Future<Output = T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    struct ThreadFuture<T> {
        state: Arc<parking_lot::Mutex<(Option<T>, Option<Waker>)>>,
    }

    impl<T> Future for ThreadFuture<T> {
        type Output = T;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut guard = self.state.lock();
            if let Some(value) = guard.0.take() {
                Poll::Ready(value)
            } else {
                guard.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    let state: Arc<parking_lot::Mutex<(Option<T>, Option<Waker>)>> =
        Arc::new(parking_lot::Mutex::new((None, None)));
    let state_bg = Arc::clone(&state);
    let spawn_res = std::thread::Builder::new()
        .name("pitta-qi".into())
        .spawn(move || {
            let result = work();
            let waker = {
                let mut guard = state_bg.lock();
                guard.0 = Some(result);
                guard.1.take()
            };
            if let Some(w) = waker {
                w.wake();
            }
        });
    if let Err(err) = spawn_res {
        panic!("启动快速识图后台线程失败：{err}");
    }
    ThreadFuture { state }
}

#[cfg(target_os = "windows")]
mod win_picker {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;

    use nsh_core::JsonValue;
    use serde_json::json;

    const OFN_HIDEREADONLY: u32 = 0x0000_0004;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const FOS_NOCHANGEDIR: u32 = 0x0000_0008;
    const FOS_PICKFOLDERS: u32 = 0x0000_0020;
    const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
    const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
    const SIGDN_FILESYSPATH: i32 = -2_147_123_200; // 0x8005_8000
    const HRESULT_ERROR_CANCELLED: i32 = -2_147_023_673; // 0x8007_04C7

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // CLSID_FileOpenDialog = {DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}
    const CLSID_FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xdc1c_5a9c,
        data2: 0xe88a,
        data3: 0x4dde,
        data4: [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7],
    };

    // IID_IFileDialog = {42F85136-DB7E-439C-85F1-E4075D135FC8}
    const IID_I_FILE_DIALOG: Guid = Guid {
        data1: 0x42f8_5136,
        data2: 0xdb7e,
        data3: 0x439c,
        data4: [0x85, 0xf1, 0xe4, 0x07, 0x5d, 0x13, 0x5f, 0xc8],
    };

    // IID_IShellItem = {43826D1E-E718-42EE-BC55-A1E261C37BFE}
    const IID_I_SHELL_ITEM: Guid = Guid {
        data1: 0x4382_6d1e,
        data2: 0xe718,
        data3: 0x42ee,
        data4: [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
    };

    #[repr(C)]
    struct IUnknownVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct IFileDialogVtbl {
        unknown: IUnknownVtbl,
        show: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        set_file_types: usize,
        set_file_type_index: usize,
        get_file_type_index: usize,
        advise: usize,
        unadvise: usize,
        set_options: unsafe extern "system" fn(*mut c_void, u32) -> i32,
        get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        set_default_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        set_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
        get_folder: usize,
        get_current_selection: usize,
        set_file_name: usize,
        get_file_name: usize,
        set_title: unsafe extern "system" fn(*mut c_void, *const u16) -> i32,
        set_ok_button_label: usize,
        set_file_name_label: usize,
        get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    }

    #[repr(C)]
    struct IShellItemVtbl {
        unknown: IUnknownVtbl,
        bind_to_handler: usize,
        get_parent: usize,
        get_display_name: unsafe extern "system" fn(*mut c_void, i32, *mut *mut u16) -> i32,
    }

    struct ComPtr(*mut c_void);
    impl ComPtr {
        fn as_ptr(&self) -> *mut c_void {
            self.0
        }
    }
    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let vtbl = *(self.0 as *const *const IUnknownVtbl);
                    ((*vtbl).release)(self.0);
                }
            }
        }
    }

    struct CoTaskMemPtr(*mut u16);
    impl Drop for CoTaskMemPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(self.0 as *mut c_void) };
            }
        }
    }

    #[repr(C)]
    pub(super) struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut c_void,
        h_instance: *mut c_void,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: *const c_void,
        lp_template_name: *const u16,
        pv_reserved: *mut c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
        fn CommDlgExtendedError() -> u32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHCreateItemFromParsingName(
            psz_path: *const u16,
            pbc: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    struct ComStaGuard(bool);
    impl ComStaGuard {
        fn enter() -> Self {
            // S_OK (0) 或 S_FALSE (1) 均表示 COM 已初始化且需要配对 CoUninitialize。
            let hr = unsafe {
                CoInitializeEx(
                    std::ptr::null_mut(),
                    COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                )
            };
            Self(hr == 0 || hr == 1)
        }
    }
    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn build_filter_utf16(extensions: &[&str]) -> Vec<u16> {
        let pattern = extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";");
        let mut out = Vec::new();
        out.extend("图片文件".encode_utf16());
        out.push(0);
        out.extend(pattern.encode_utf16());
        out.push(0);
        out.extend("所有文件 (*.*)".encode_utf16());
        out.push(0);
        out.extend("*.*".encode_utf16());
        out.push(0);
        out.push(0);
        out
    }

    pub(super) fn pick_image(start: Option<&Path>, extensions: &[&str]) -> JsonValue {
        let _com = ComStaGuard::enter();
        let filter = build_filter_utf16(extensions);
        let title = to_wide_nul("选择图片");
        let initial_dir: Option<Vec<u16>> = start
            .filter(|p| p.is_dir())
            .map(|p| crate::clipboard::strip_windows_verbatim_prefix(p.to_path_buf()))
            .map(|p| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect());
        let mut file_buf = vec![0u16; 32_768];

        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: std::ptr::null_mut(),
            h_instance: std::ptr::null_mut(),
            lpstr_filter: filter.as_ptr(),
            lpstr_custom_filter: std::ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: file_buf.as_mut_ptr(),
            n_max_file: file_buf.len() as u32,
            lpstr_file_title: std::ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: initial_dir
                .as_ref()
                .map_or(std::ptr::null(), |buf| buf.as_ptr()),
            lpstr_title: title.as_ptr(),
            flags: OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR
                | OFN_HIDEREADONLY,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: std::ptr::null(),
            l_cust_data: 0,
            lpfn_hook: std::ptr::null(),
            lp_template_name: std::ptr::null(),
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok == 0 {
            let err_code = unsafe { CommDlgExtendedError() };
            if err_code == 0 {
                return json!({ "ok": true, "cancelled": true });
            }
            return json!({
                "ok": false,
                "cancelled": false,
                "error": format!("打开文件选择器失败（错误码 0x{err_code:X}）"),
            });
        }

        let nul_pos = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
        let picked = String::from_utf16_lossy(&file_buf[..nul_pos]);
        if picked.trim().is_empty() {
            return json!({ "ok": true, "cancelled": true });
        }
        let clean = crate::clipboard::strip_windows_verbatim_str(&picked);
        let path = std::path::PathBuf::from(&clean);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| clean.clone());
        json!({
            "ok": true,
            "cancelled": false,
            "path": clean,
            "name": name,
        })
    }

    /// 持有已配置好的 `IFileDialog` 与 STA COM 守卫。
    /// 字段顺序严格保证 `dialog`（`IFileDialog::Release`）永远先于 `_com`（`CoUninitialize`）析构。
    pub(super) struct FolderDialogSession {
        dialog: ComPtr,
        _com: ComStaGuard,
    }

    /// 构造并配置用于选择文件夹的 `IFileDialog` COM 实例（拆出以便单测在不弹窗的情况下真实验证 COM 链路）。
    pub(super) fn create_configured_folder_dialog(
        title: Option<&str>,
        start: Option<&Path>,
    ) -> Result<FolderDialogSession, String> {
        let com = ComStaGuard::enter();
        let mut raw_dialog: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_FILE_OPEN_DIALOG,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_I_FILE_DIALOG,
                &mut raw_dialog,
            )
        };
        if hr < 0 || raw_dialog.is_null() {
            return Err(format!("创建系统文件夹选择器失败（错误码 0x{:08X}）", hr as u32));
        }
        let dialog = ComPtr(raw_dialog);
        let vtbl = unsafe { &*(*(dialog.as_ptr() as *const *const IFileDialogVtbl)) };

        let mut opts: u32 = 0;
        let hr_get = unsafe { (vtbl.get_options)(dialog.as_ptr(), &mut opts) };
        if hr_get < 0 {
            return Err(format!("读取文件夹选择器选项失败（错误码 0x{:08X}）", hr_get as u32));
        }
        let next_opts =
            opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
        let hr_set = unsafe { (vtbl.set_options)(dialog.as_ptr(), next_opts) };
        if hr_set < 0 {
            return Err(format!("配置文件夹选择器选项失败（错误码 0x{:08X}）", hr_set as u32));
        }

        let title_str = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("选择文件夹");
        let wide_title = to_wide_nul(title_str);
        let _ = unsafe { (vtbl.set_title)(dialog.as_ptr(), wide_title.as_ptr()) };

        if let Some(dir) = start.filter(|p| p.is_dir()) {
            let clean_dir = crate::clipboard::strip_windows_verbatim_prefix(dir.to_path_buf());
            let wide_dir: Vec<u16> = clean_dir
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut raw_item: *mut c_void = std::ptr::null_mut();
            let hr_item = unsafe {
                SHCreateItemFromParsingName(
                    wide_dir.as_ptr(),
                    std::ptr::null_mut(),
                    &IID_I_SHELL_ITEM,
                    &mut raw_item,
                )
            };
            if hr_item >= 0 && !raw_item.is_null() {
                let item = ComPtr(raw_item);
                let _ = unsafe { (vtbl.set_folder)(dialog.as_ptr(), item.as_ptr()) };
            }
        }

        Ok(FolderDialogSession { dialog, _com: com })
    }

    pub(super) fn pick_folder(title: Option<&str>, start: Option<&Path>) -> JsonValue {
        let session = match create_configured_folder_dialog(title, start) {
            Ok(session) => session,
            Err(err) => {
                return json!({
                    "ok": false,
                    "cancelled": false,
                    "error": err,
                });
            }
        };

        let dialog_ptr = session.dialog.as_ptr();
        let vtbl = unsafe { &*(*(dialog_ptr as *const *const IFileDialogVtbl)) };
        let hr_show = unsafe { (vtbl.show)(dialog_ptr, std::ptr::null_mut()) };
        if hr_show == HRESULT_ERROR_CANCELLED {
            return json!({ "ok": true, "cancelled": true });
        }
        if hr_show < 0 {
            return json!({
                "ok": false,
                "cancelled": false,
                "error": format!("打开文件夹选择器失败（错误码 0x{:08X}）", hr_show as u32),
            });
        }

        let mut raw_result: *mut c_void = std::ptr::null_mut();
        let hr_res = unsafe { (vtbl.get_result)(dialog_ptr, &mut raw_result) };
        if hr_res < 0 || raw_result.is_null() {
            return json!({
                "ok": false,
                "cancelled": false,
                "error": "读取所选文件夹失败",
            });
        }
        let result_item = ComPtr(raw_result);
        let item_vtbl = unsafe { &*(*(result_item.as_ptr() as *const *const IShellItemVtbl)) };

        let mut raw_name: *mut u16 = std::ptr::null_mut();
        let hr_name = unsafe {
            (item_vtbl.get_display_name)(result_item.as_ptr(), SIGDN_FILESYSPATH, &mut raw_name)
        };
        if hr_name < 0 || raw_name.is_null() {
            return json!({
                "ok": false,
                "cancelled": false,
                "error": "无法解析所选文件夹路径",
            });
        }
        let _name_guard = CoTaskMemPtr(raw_name);
        let picked = unsafe {
            let mut len = 0usize;
            while *raw_name.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(raw_name, len))
        };
        if picked.trim().is_empty() {
            return json!({ "ok": true, "cancelled": true });
        }
        let clean = crate::clipboard::strip_windows_verbatim_str(&picked);
        let path = std::path::PathBuf::from(&clean);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| clean.clone());
        json!({
            "ok": true,
            "cancelled": false,
            "path": clean,
            "name": name,
        })
    }
}

/// 解析 `PluginApi.pickFolder(requestJson)` 参数，返回 `(title, initial_dir)`。
pub fn parse_pick_folder_request(
    request_json: &str,
    fallback_dir: Option<PathBuf>,
) -> (Option<String>, Option<PathBuf>) {
    let trimmed = request_json.trim();
    if trimmed.is_empty() {
        return (None, fallback_dir);
    }
    let Ok(parsed) = serde_json::from_str::<JsonValue>(trimmed) else {
        return (None, fallback_dir);
    };
    let title = parsed
        .get("title")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let initial_dir = parsed
        .get("initialDir")
        .and_then(JsonValue::as_str)
        .map(crate::clipboard::resolve_local_path_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or(fallback_dir);
    (title, initial_dir)
}

/// 阻塞式弹出系统原生文件夹选择器（必须在独立线程调用；绝不枚举目录内文件）。
pub fn pick_folder_blocking(title: Option<&str>, start: Option<&Path>) -> JsonValue {
    #[cfg(target_os = "windows")]
    {
        win_picker::pick_folder(title, start)
    }
    #[cfg(target_os = "macos")]
    {
        let prompt = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("选择文件夹")
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let mut script = format!("POSIX path of (choose folder with prompt \"{prompt}\"");
        if let Some(dir) = start.filter(|p| p.is_dir()) {
            let escaped = dir
                .to_string_lossy()
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            script.push_str(&format!(" default location (POSIX file \"{escaped}\")"));
        }
        script.push(')');
        match std::process::Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
        {
            Ok(out) if out.status.success() => {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                let picked = if picked.len() > 1 {
                    picked.trim_end_matches('/').to_owned()
                } else {
                    picked
                };
                if picked.is_empty() {
                    return json!({ "ok": true, "cancelled": true });
                }
                let path = PathBuf::from(&picked);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| picked.clone());
                json!({
                    "ok": true,
                    "cancelled": false,
                    "path": picked,
                    "name": name,
                })
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                if stderr.contains("-128") || stderr.to_ascii_lowercase().contains("cancel") {
                    json!({ "ok": true, "cancelled": true })
                } else {
                    json!({
                        "ok": false,
                        "cancelled": false,
                        "error": "打开文件夹选择器失败",
                    })
                }
            }
            Err(_) => json!({
                "ok": false,
                "cancelled": false,
                "error": "打开文件夹选择器失败",
            }),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return json!({
                "ok": false,
                "cancelled": false,
                "error": "当前图形会话不可用，无法打开文件夹选择器",
            });
        }
        let title_str = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("选择文件夹");
        let kde = std::env::var("XDG_CURRENT_DESKTOP")
            .map(|v| v.to_ascii_uppercase().contains("KDE"))
            .unwrap_or(false);
        let order: [&str; 2] = if kde {
            ["kdialog", "zenity"]
        } else {
            ["zenity", "kdialog"]
        };
        let mut last_err: Option<String> = None;
        for tool in order {
            let mut cmd = std::process::Command::new(tool);
            if tool == "kdialog" {
                cmd.arg("--getexistingdirectory");
                if let Some(dir) = start.filter(|p| p.is_dir()) {
                    cmd.arg(dir);
                } else {
                    cmd.arg("");
                }
                cmd.arg("--title").arg(title_str);
            } else {
                cmd.arg("--file-selection")
                    .arg("--directory")
                    .arg(format!("--title={title_str}"));
                if let Some(dir) = start.filter(|p| p.is_dir()) {
                    cmd.arg(format!("--filename={}/", dir.display()));
                }
            }
            match cmd.output() {
                Ok(out) if out.status.success() => {
                    let raw = String::from_utf8_lossy(&out.stdout);
                    let picked = raw.lines().next().map(str::trim).unwrap_or("");
                    if picked.is_empty() {
                        return json!({ "ok": true, "cancelled": true });
                    }
                    let path = PathBuf::from(picked);
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| picked.to_owned());
                    return json!({
                        "ok": true,
                        "cancelled": false,
                        "path": picked,
                        "name": name,
                    });
                }
                Ok(out) if out.status.code() == Some(1) => {
                    return json!({ "ok": true, "cancelled": true });
                }
                Ok(_) => {
                    last_err = Some("打开文件夹选择器失败".to_owned());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    last_err = Some("打开文件夹选择器失败".to_owned());
                }
            }
        }
        json!({
            "ok": false,
            "cancelled": false,
            "error": last_err.unwrap_or_else(|| "当前系统未安装可用的图形文件夹选择器".to_owned()),
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (title, start);
        json!({
            "ok": false,
            "cancelled": false,
            "error": "当前平台暂不支持原生文件夹选择器",
        })
    }
}

/// 阻塞式弹出系统原生单张图片选择器（必须在独立线程调用）。
pub fn pick_image_file_blocking(start: Option<&Path>) -> JsonValue {
    #[cfg(target_os = "windows")]
    {
        win_picker::pick_image(start, IMAGE_PICKER_EXTENSIONS)
    }
    #[cfg(target_os = "macos")]
    {
        let mut script = String::from("POSIX path of (choose file with prompt \"选择图片\"");
        let types: Vec<String> = IMAGE_PICKER_EXTENSIONS
            .iter()
            .map(|ext| format!("\"{ext}\""))
            .collect();
        script.push_str(&format!(" of type {{{}}}", types.join(", ")));
        if let Some(dir) = start.filter(|p| p.is_dir()) {
            let escaped = dir
                .to_string_lossy()
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            script.push_str(&format!(" default location (POSIX file \"{escaped}\")"));
        }
        script.push(')');
        match std::process::Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
        {
            Ok(out) if out.status.success() => {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if picked.is_empty() {
                    return json!({ "ok": true, "cancelled": true });
                }
                let path = PathBuf::from(&picked);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| picked.clone());
                json!({
                    "ok": true,
                    "cancelled": false,
                    "path": picked,
                    "name": name,
                })
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                if stderr.contains("-128") || stderr.to_ascii_lowercase().contains("cancel") {
                    json!({ "ok": true, "cancelled": true })
                } else {
                    json!({
                        "ok": false,
                        "cancelled": false,
                        "error": "打开文件选择器失败",
                    })
                }
            }
            Err(_) => json!({
                "ok": false,
                "cancelled": false,
                "error": "打开文件选择器失败",
            }),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return json!({
                "ok": false,
                "cancelled": false,
                "error": "当前图形会话不可用，无法打开文件选择器",
            });
        }
        let kde = std::env::var("XDG_CURRENT_DESKTOP")
            .map(|v| v.to_ascii_uppercase().contains("KDE"))
            .unwrap_or(false);
        let order: [&str; 2] = if kde {
            ["kdialog", "zenity"]
        } else {
            ["zenity", "kdialog"]
        };
        let patterns: Vec<String> = IMAGE_PICKER_EXTENSIONS
            .iter()
            .flat_map(|ext| [format!("*.{ext}"), format!("*.{}", ext.to_ascii_uppercase())])
            .collect();
        let joined = patterns.join(" ");
        let mut last_err: Option<String> = None;
        for tool in order {
            let mut cmd = std::process::Command::new(tool);
            if tool == "kdialog" {
                cmd.arg("--getopenfilename");
                if let Some(dir) = start {
                    cmd.arg(dir);
                } else {
                    cmd.arg("");
                }
                cmd.arg(format!("图片文件 ({joined})"));
            } else {
                cmd.arg("--file-selection");
                if let Some(dir) = start {
                    cmd.arg(format!("--filename={}/", dir.display()));
                }
                cmd.arg(format!("--file-filter=图片文件 | {joined}"));
            }
            match cmd.output() {
                Ok(out) if out.status.success() => {
                    let raw = String::from_utf8_lossy(&out.stdout);
                    let picked = raw.lines().next().map(str::trim).unwrap_or("");
                    if picked.is_empty() {
                        return json!({ "ok": true, "cancelled": true });
                    }
                    let path = PathBuf::from(picked);
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| picked.to_owned());
                    return json!({
                        "ok": true,
                        "cancelled": false,
                        "path": picked,
                        "name": name,
                    });
                }
                Ok(out) if out.status.code() == Some(1) => {
                    return json!({ "ok": true, "cancelled": true });
                }
                Ok(_) => {
                    last_err = Some("打开文件选择器失败".to_owned());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    last_err = Some("打开文件选择器失败".to_owned());
                }
            }
        }
        json!({
            "ok": false,
            "cancelled": false,
            "error": last_err.unwrap_or_else(|| "当前系统未安装可用的图形文件选择器".to_owned()),
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = start;
        let _ = IMAGE_PICKER_EXTENSIONS;
        json!({
            "ok": false,
            "cancelled": false,
            "error": "当前平台暂不支持原生图片选择器",
        })
    }
}

fn model_id_to_legacy_mode(model_id: &str) -> (ClassifierMode, &'static str) {
    match model_id {
        photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID => (ClassifierMode::BirdTraceOnly, "birds_only"),
        photo_config::BIOCLIP_CLASSIFIER_MODEL_ID => (ClassifierMode::BioClipOnly, "all_species"),
        _ => (ClassifierMode::Auto, "auto"),
    }
}

fn resolve_classifier_model_and_mode(
    override_model: Option<&str>,
    override_mode: Option<&str>,
    cfg: &AppConfig,
) -> (String, ClassifierMode, &'static str) {
    let model_id = if let Some(m) = override_model.map(str::trim).filter(|s| !s.is_empty()) {
        photo_config::normalize_classifier_model_id(m)
    } else if let Some(mode_raw) = override_mode.map(str::trim).filter(|s| !s.is_empty()) {
        match mode_raw {
            "auto" => "auto".to_owned(),
            "birds_only" | "birdtrace_only" | "bird_trace_only" => {
                photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID.to_owned()
            }
            "all_species" | "bioclip_only" | "bio_clip_only" => {
                photo_config::BIOCLIP_CLASSIFIER_MODEL_ID.to_owned()
            }
            other => photo_config::normalize_classifier_model_id(other),
        }
    } else {
        cfg.effective_classifier_model().to_owned()
    };
    let (cm, mode_label) = model_id_to_legacy_mode(&model_id);
    (model_id, cm, mode_label)
}

fn resolve_effective_region(
    parsed: Option<&JsonValue>,
    cfg: &AppConfig,
) -> (String, String) {
    let raw_country = parsed.and_then(|v| v.get("country")).and_then(JsonValue::as_str);
    let raw_region = parsed.and_then(|v| v.get("region")).and_then(JsonValue::as_str);

    if raw_country.is_some_and(|c| c.trim().eq_ignore_ascii_case("GLOBAL"))
        || raw_region.is_some_and(|r| r.trim().eq_ignore_ascii_case("GLOBAL"))
    {
        return ("GLOBAL".to_owned(), "全球".to_owned());
    }

    let eff_country = raw_country
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(cfg.recognition_country.as_str());
    let eff_region = match raw_region {
        Some(r) => r.trim(),
        None if raw_country.is_some() => "",
        None => cfg.recognition_region.as_str(),
    };

    let spec = photo_recognize::format_region_spec(eff_country, eff_region);
    let display = if spec.eq_ignore_ascii_case("GLOBAL") {
        "全球".to_owned()
    } else if spec.is_empty() {
        photo_recognize::country_display_name(eff_country)
    } else if eff_country.trim().is_empty() || eff_country.trim().eq_ignore_ascii_case("CN") {
        format!("中国 · {spec}")
    } else {
        spec.clone()
    };
    (spec, display)
}

fn detect_classifier_caps(cfg: &AppConfig, has_global_history: bool) -> (bool, bool, bool) {
    let caps =
        photo_plugin::PluginManager::discover(&cfg.plugins, has_global_history).capabilities();
    let has_bird_trace = caps.bindings.iter().any(|b| {
        b.plugin_id == "pitta.classifier.birdtrace"
            || b.decl.point == photo_plugin::ExtensionPointId::RecognizeSpecialist
    });
    let has_bio_clip = caps.bindings.iter().any(|b| {
        b.plugin_id == "pitta.classifier.bioclip25"
            || b.decl.point == photo_plugin::ExtensionPointId::RecognizeTaxonIndex
    });
    let has_any = caps.has_any_recognition || !caps.classifier_bindings().is_empty();
    (has_any, has_bird_trace, has_bio_clip)
}

fn map_tile_mode(mode: CfgTileMode) -> TileDetectionMode {
    match mode {
        CfgTileMode::Auto => TileDetectionMode::Auto,
        CfgTileMode::Always => TileDetectionMode::Always,
        CfgTileMode::Off => TileDetectionMode::Off,
    }
}

fn strip_data_uri_base64(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("data:")
        && let Some(idx) = rest.find(";base64,")
    {
        return &rest[idx + ";base64,".len()..];
    }
    trimmed
}

fn decode_bytes_with_optional_name(
    bytes: &[u8],
    file_name: Option<&str>,
) -> Result<image::DynamicImage, String> {
    let ext = file_name
        .and_then(|n| Path::new(n).extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let is_raw = ext
        .as_deref()
        .and_then(ImageFormat::from_extension)
        .is_some_and(|f| matches!(f, ImageFormat::Raw(_)));
    if is_raw {
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_path = std::env::temp_dir().join(format!(
            "pitta-qi-{pid}-{seq}.{}",
            ext.as_deref().unwrap_or("raw")
        ));
        std::fs::write(&tmp_path, bytes).map_err(|e| format!("写入临时 RAW 文件失败：{e}"))?;
        let format = ImageFormat::from_extension(ext.as_deref().unwrap_or(""))
            .unwrap_or(ImageFormat::Raw("RAW".into()));
        let res = photo_engine::thumbnail::decode_image_for_recognition(
            &tmp_path,
            &format,
            QUICK_RECOGNIZE_MAX_SIDE,
        )
        .map_err(|e| format!("解码 RAW 图片失败：{e}"));
        let _ = std::fs::remove_file(&tmp_path);
        return res;
    }
    photo_engine::thumbnail::decode_bytes_for_recognition(bytes, QUICK_RECOGNIZE_MAX_SIDE)
        .map_err(|e| format!("解码图片字节失败：{e}"))
}

fn decode_local_image(path: &Path) -> Result<image::DynamicImage, (String, String)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let format = ImageFormat::from_extension(ext).unwrap_or(ImageFormat::Other);
    if format.is_other() {
        return Err((
            "unsupported_format".to_owned(),
            format!("暂不支持该文件格式：{}", path.display()),
        ));
    }
    photo_engine::thumbnail::decode_image_for_recognition(path, &format, QUICK_RECOGNIZE_MAX_SIDE)
        .map_err(|e| ("error".to_owned(), format!("读取图片失败：{e}")))
}

fn encode_rgb_jpeg_data_uri(rgb: &image::RgbImage, context: &str) -> Result<String, String> {
    let (w, h) = (rgb.width().max(1), rgb.height().max(1));
    let mut buf = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        &mut buf,
        QUICK_PREVIEW_JPEG_QUALITY,
    );
    encoder
        .encode(rgb.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("{context}：{e}"))?;
    Ok(format!("data:image/jpeg;base64,{}", BASE64.encode(&buf)))
}

fn scaled_rgb(img: &image::DynamicImage) -> image::RgbImage {
    let long = img.width().max(img.height());
    if long > QUICK_PREVIEW_MAX_EDGE {
        img.resize(
            QUICK_PREVIEW_MAX_EDGE,
            QUICK_PREVIEW_MAX_EDGE,
            image::imageops::FilterType::Triangle,
        )
        .to_rgb8()
    } else {
        img.to_rgb8()
    }
}

fn bbox_outline_stroke(w: u32, h: u32) -> u32 {
    (w.max(h) / 220).clamp(4, 10)
}

fn draw_rect_outline(rgb: &mut image::RgbImage, bbox: BBox, color: image::Rgb<u8>) {
    let (w, h) = (rgb.width(), rgb.height());
    if w < 4 || h < 4 {
        return;
    }
    let x1 = ((bbox.x1.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y1 = ((bbox.y1.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    let x2 = ((bbox.x2.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y2 = ((bbox.y2.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    if x2 <= x1 || y2 <= y1 {
        return;
    }
    let stroke = bbox_outline_stroke(w, h);
    for t in 0..stroke {
        let top = (y1 + t).min(h - 1);
        let bot = y2.saturating_sub(t);
        for x in x1..=x2 {
            rgb.put_pixel(x, top, color);
            rgb.put_pixel(x, bot, color);
        }
        let left = (x1 + t).min(w - 1);
        let right = x2.saturating_sub(t);
        for y in y1..=y2 {
            rgb.put_pixel(left, y, color);
            rgb.put_pixel(right, y, color);
        }
    }
}

fn glyph_5x7_index(ch: char) -> [u8; 7] {
    match ch {
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        _ => [0; 7],
    }
}

fn draw_index_badge(
    rgb: &mut image::RgbImage,
    bbox: BBox,
    text: &str,
    is_primary: bool,
    border_color: image::Rgb<u8>,
) {
    let (w, h) = (rgb.width(), rgb.height());
    if w < 16 || h < 16 || text.is_empty() {
        return;
    }
    let x1 = ((bbox.x1.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y1 = ((bbox.y1.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    let x2 = ((bbox.x2.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y2 = ((bbox.y2.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    if x2 <= x1 || y2 <= y1 {
        return;
    }
    let stroke = bbox_outline_stroke(w, h);
    let scale = (w.max(h) / 500).clamp(2, 4);
    let chars: Vec<char> = text.chars().collect();
    let text_w = chars.len() as u32 * 6 * scale - scale;
    let text_h = 7 * scale;
    let pad_x = scale * 2;
    let pad_y = scale;
    let badge_w = (text_w + pad_x * 2).min(w);
    let badge_h = (text_h + pad_y * 2).min(h);
    let bx = (if y2.saturating_sub(y1) < badge_h + stroke * 2 + 4 && y1 >= badge_h + 2 {
        x1
    } else {
        x1.saturating_add(stroke)
    })
    .min(w.saturating_sub(badge_w));
    let by = if y2.saturating_sub(y1) < badge_h + stroke * 2 + 4 && y1 >= badge_h + 2 {
        y1.saturating_sub(badge_h + 1)
    } else {
        y1.saturating_add(stroke).min(h.saturating_sub(badge_h))
    };

    let (bg_col, fg_col) = if is_primary {
        (image::Rgb([235, 179, 52]), image::Rgb([20, 20, 20]))
    } else {
        (image::Rgb([24, 30, 40]), image::Rgb([255, 255, 255]))
    };

    for py in by..(by + badge_h).min(h) {
        for px in bx..(bx + badge_w).min(w) {
            let on_border = !is_primary
                && (px == bx || px + 1 == bx + badge_w || py == by || py + 1 == by + badge_h);
            rgb.put_pixel(px, py, if on_border { border_color } else { bg_col });
        }
    }

    let mut cx = bx + pad_x;
    let cy = by + pad_y;
    for ch in chars {
        let rows = glyph_5x7_index(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits & (1 << (4 - rx))) != 0 {
                    let px0 = cx + rx * scale;
                    let py0 = cy + (ry as u32) * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = px0 + dx;
                            let py = py0 + dy;
                            if px < w && py < h {
                                rgb.put_pixel(px, py, fg_col);
                            }
                        }
                    }
                }
            }
        }
        cx = cx.saturating_add(6 * scale);
    }
}

/// 生成带主/次检测框与 `#1` / `#2` 角标的 JPEG data URI。
#[allow(dead_code)]
pub fn draw_annotated_jpeg_data_uri(
    img: &image::DynamicImage,
    rec: &Recognition,
) -> Result<String, String> {
    draw_annotated_jpeg_data_uri_with_fallback(img, rec, None)
}

fn draw_annotated_jpeg_data_uri_with_fallback(
    img: &image::DynamicImage,
    rec: &Recognition,
    fallback_bbox: Option<BBox>,
) -> Result<String, String> {
    let mut rgb = scaled_rgb(img);
    let mut boxes: Vec<(bool, u32, BBox)> = if !rec.subjects.is_empty() {
        rec.subjects
            .iter()
            .enumerate()
            .map(|(i, s)| (i == 0, s.index + 1, s.bbox))
            .collect()
    } else if let Some(b) = rec.bbox.or(fallback_bbox) {
        vec![(true, 1, b)]
    } else {
        Vec::new()
    };
    boxes.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| {
                b.2.area()
                    .partial_cmp(&a.2.area())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.1.cmp(&b.1))
    });
    for (is_primary, display_num, bbox) in boxes {
        let color = if is_primary {
            image::Rgb([235, 179, 52])
        } else {
            image::Rgb([96, 165, 250])
        };
        draw_rect_outline(&mut rgb, bbox, color);
        draw_index_badge(&mut rgb, bbox, &format!("#{display_num}"), is_primary, color);
    }
    encode_rgb_jpeg_data_uri(&rgb, "编码快速识图框标注 JPEG 失败")
}

struct QuickIdentifyMeta<'a> {
    has_bird_trace: bool,
    has_bio_clip: bool,
    effective_classifier_mode: &'a str,
    effective_classifier_model: &'a str,
    effective_region: &'a str,
}

fn attach_qi_meta(mut val: JsonValue, meta: &QuickIdentifyMeta<'_>) -> JsonValue {
    if let Some(obj) = val.as_object_mut() {
        obj.insert("hasBirdTrace".into(), JsonValue::from(meta.has_bird_trace));
        obj.insert("hasBioClip".into(), JsonValue::from(meta.has_bio_clip));
        obj.insert(
            "effectiveClassifierMode".into(),
            JsonValue::from(meta.effective_classifier_mode),
        );
        obj.insert(
            "effectiveClassifierModel".into(),
            JsonValue::from(meta.effective_classifier_model),
        );
        obj.insert(
            "effectiveRegion".into(),
            JsonValue::from(meta.effective_region),
        );
    }
    val
}

fn error_json(status: &str, msg: &str) -> JsonValue {
    json!({
        "ok": false,
        "status": status,
        "error": msg,
        "message": msg,
        "candidates": [],
        "subjects": [],
    })
}

#[allow(clippy::too_many_arguments)]
fn error_with_preview(
    status: &str,
    ok: bool,
    msg: &str,
    image_data_uri: &str,
    display_name: &str,
    source_path: Option<&str>,
    width: u32,
    height: u32,
    meta: &QuickIdentifyMeta<'_>,
) -> JsonValue {
    attach_qi_meta(
        json!({
            "ok": ok,
            "status": status,
            "error": if ok { JsonValue::Null } else { JsonValue::from(msg) },
            "message": msg,
            "imageDataUri": image_data_uri,
            "displayName": display_name,
            "sourcePath": source_path,
            "width": width,
            "height": height,
            "candidates": [],
            "subjects": [],
        }),
        meta,
    )
}

fn parse_manual_bbox(parsed: Option<&JsonValue>) -> Option<[f32; 4]> {
    let p = parsed?;
    let raw = p.get("bbox").or_else(|| p.get("manualBbox"))?;
    let (rx1, ry1, rx2, ry2) = if let Some(arr) = raw.as_array() {
        if arr.len() != 4 {
            return None;
        }
        (
            arr[0].as_f64()? as f32,
            arr[1].as_f64()? as f32,
            arr[2].as_f64()? as f32,
            arr[3].as_f64()? as f32,
        )
    } else if let Some(obj) = raw.as_object() {
        (
            obj.get("x1")?.as_f64()? as f32,
            obj.get("y1")?.as_f64()? as f32,
            obj.get("x2")?.as_f64()? as f32,
            obj.get("y2")?.as_f64()? as f32,
        )
    } else {
        return None;
    };
    if !rx1.is_finite() || !ry1.is_finite() || !rx2.is_finite() || !ry2.is_finite() {
        return None;
    }
    let x1 = rx1.min(rx2).clamp(0.0, 1.0);
    let y1 = ry1.min(ry2).clamp(0.0, 1.0);
    let x2 = rx1.max(rx2).clamp(0.0, 1.0);
    let y2 = ry1.max(ry2).clamp(0.0, 1.0);
    if (x2 - x1) < 1e-4 || (y2 - y1) < 1e-4 {
        return None;
    }
    Some([x1, y1, x2, y2])
}

/// 纯内存快速识图核心逻辑（可在后台线程无锁运行，亦可由同步测试直接调用）。
pub fn quick_identify_exec(ctx: QuickIdentifyCtx, request_json: &str) -> JsonValue {
    crate::host_library::ensure_registered();

    let parsed: Option<JsonValue> = if request_json.trim().is_empty() {
        None
    } else {
        match serde_json::from_str::<JsonValue>(request_json) {
            Ok(v) => Some(v),
            Err(_) => return error_json("invalid_request", "快速识图请求 JSON 无效"),
        }
    };

    let str_field = |key: &str| -> Option<String> {
        parsed
            .as_ref()
            .and_then(|v| v.get(key))
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    let preview_only = parsed
        .as_ref()
        .and_then(|v| v.get("previewOnly"))
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let source = str_field("source");
    let raw_data_uri = str_field("dataUri");
    let raw_bytes_b64 = str_field("bytesBase64");
    let file_name = str_field("fileName");
    let explicit_path = str_field("path");
    let rel_path = str_field("relPath");
    let manual_bbox = parse_manual_bbox(parsed.as_ref());
    let raw_classifier_model =
        str_field("classifierModel").or_else(|| str_field("classifierPluginId"));
    let raw_classifier_mode = str_field("classifierMode");
    let (effective_model_str, classifier_mode, effective_mode_str) =
        resolve_classifier_model_and_mode(
            raw_classifier_model.as_deref(),
            raw_classifier_mode.as_deref(),
            &ctx.config,
        );
    let (region_spec, effective_region_display) =
        resolve_effective_region(parsed.as_ref(), &ctx.config);
    let (has_any_plugin, has_bird_trace, has_bio_clip) =
        detect_classifier_caps(&ctx.config, ctx.has_global_history);
    let has_resident_recognizer = ctx.recognizer_resident.load(Ordering::Acquire)
        || ctx.recognizer.try_lock().is_some_and(|g| g.is_some());
    let qi_meta = QuickIdentifyMeta {
        has_bird_trace,
        has_bio_clip,
        effective_classifier_mode: effective_mode_str,
        effective_classifier_model: &effective_model_str,
        effective_region: &effective_region_display,
    };

    let resolved: Option<(image::DynamicImage, String, Option<String>)> =
        if raw_data_uri.is_some() || raw_bytes_b64.is_some() {
            let encoded = raw_data_uri
                .as_deref()
                .or(raw_bytes_b64.as_deref())
                .unwrap_or("");
            let b64 = strip_data_uri_base64(encoded);
            let bytes = match BASE64.decode(b64) {
                Ok(b) if !b.is_empty() => b,
                Ok(_) => return error_json("error", "图片字节为空"),
                Err(e) => return error_json("error", &format!("Base64 解码失败：{e}")),
            };
            let decoded = match decode_bytes_with_optional_name(&bytes, file_name.as_deref()) {
                Ok(img) => img,
                Err(msg) => return error_json("error", &msg),
            };
            let name = file_name.unwrap_or_else(|| "剪贴板图片".to_owned());
            Some((decoded, name, None))
        } else if source.as_deref() == Some("clipboard") {
            let clip = crate::clipboard::read_image_json();
            if clip.get("ok").and_then(JsonValue::as_bool) != Some(true)
                || clip.get("empty").and_then(JsonValue::as_bool) == Some(true)
            {
                let msg = clip
                    .get("error")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("剪贴板中没有图片");
                return error_json("empty", msg);
            }
            if let Some(uri) = clip.get("dataUri").and_then(JsonValue::as_str) {
                let b64 = strip_data_uri_base64(uri);
                let bytes = match BASE64.decode(b64) {
                    Ok(b) => b,
                    Err(e) => return error_json("error", &format!("解码剪贴板图片失败：{e}")),
                };
                match decode_bytes_with_optional_name(&bytes, None) {
                    Ok(img) => Some((img, "剪贴板图片".to_owned(), None)),
                    Err(msg) => return error_json("error", &msg),
                }
            } else if let Some(p_str) = clip.get("path").and_then(JsonValue::as_str) {
                let path = PathBuf::from(p_str);
                if !path.is_file() {
                    return error_json("file_not_found", &format!("图片文件不存在：{p_str}"));
                }
                match decode_local_image(&path) {
                    Ok(img) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| p_str.to_owned());
                        Some((img, name, Some(p_str.to_owned())))
                    }
                    Err((status, msg)) => return error_json(&status, &msg),
                }
            } else {
                return error_json("empty", "剪贴板中没有图片");
            }
        } else if let Some(p_str) = explicit_path {
            let normalized = crate::clipboard::resolve_local_path_str(&p_str);
            let path = PathBuf::from(&normalized);
            if !path.is_file() {
                return error_json("file_not_found", &format!("图片文件不存在：{normalized}"));
            }
            match decode_local_image(&path) {
                Ok(img) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| normalized.clone());
                    Some((img, name, Some(normalized)))
                }
                Err((status, msg)) => return error_json(&status, &msg),
            }
        } else if let Some(rp) = rel_path
            && let Some(dir) = ctx.current_dir.as_ref()
            && dir.join(&rp).is_file()
        {
            let path = dir.join(&rp);
            match decode_local_image(&path) {
                Ok(img) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(rp);
                    let full = path.to_string_lossy().into_owned();
                    Some((img, name, Some(full)))
                }
                Err((status, msg)) => return error_json(&status, &msg),
            }
        } else {
            None
        };

    let Some((decoded, display_name, source_path)) = resolved else {
        if effective_model_str == photo_config::BIOCLIP_CLASSIFIER_MODEL_ID
            && !has_bio_clip
            && !has_resident_recognizer
        {
            return attach_qi_meta(
                json!({
                    "ok": true,
                    "status": "no_model",
                    "candidates": [],
                    "subjects": [],
                    "message": "需在插件管理安装 BioCLIP 2.5 全物种插件",
                }),
                &qi_meta,
            );
        }
        let models_ready = has_resident_recognizer
            || has_any_plugin
            || pitta_tasks::has_installed_recognition_plugin(&ctx.config, ctx.has_global_history);
        return if !models_ready {
            attach_qi_meta(
                json!({
                    "ok": true,
                    "status": "no_model",
                    "candidates": [],
                    "subjects": [],
                    "message": "未检测到已安装的本地识别模型权重，请先启用并安装检测与分类插件",
                }),
                &qi_meta,
            )
        } else {
            attach_qi_meta(
                json!({
                    "ok": true,
                    "status": "ready",
                    "candidates": [],
                    "subjects": [],
                    "message": "本地识别服务就绪，请选择图片或粘贴剪贴板图片开始识图",
                }),
                &qi_meta,
            )
        };
    };

    let preview_rgb = scaled_rgb(&decoded);
    let (width, height) = (preview_rgb.width(), preview_rgb.height());
    let image_data_uri = match encode_rgb_jpeg_data_uri(&preview_rgb, "编码快速识图预览 JPEG 失败")
    {
        Ok(uri) => uri,
        Err(msg) => return attach_qi_meta(error_json("error", &msg), &qi_meta),
    };

    if preview_only {
        return attach_qi_meta(
            json!({
                "ok": true,
                "status": "preview",
                "imageDataUri": image_data_uri,
                "displayName": display_name,
                "sourcePath": source_path,
                "width": width,
                "height": height,
                "candidates": [],
                "subjects": [],
                "message": format!("已加载 {display_name}"),
            }),
            &qi_meta,
        );
    }

    if effective_model_str == photo_config::BIOCLIP_CLASSIFIER_MODEL_ID
        && !has_bio_clip
        && !has_resident_recognizer
    {
        return error_with_preview(
            "no_model",
            true,
            "需在插件管理安装 BioCLIP 2.5 全物种插件",
            &image_data_uri,
            &display_name,
            source_path.as_deref(),
            width,
            height,
            &qi_meta,
        );
    }

    let default_region_spec = photo_recognize::format_region_spec(
        &ctx.config.recognition_country,
        &ctx.config.recognition_region,
    );
    let opts = RecognizeOptions {
        tile_detection: map_tile_mode(ctx.config.tile_detection),
        max_subjects: ctx.config.recognition_max_subjects.clamp(1, 64),
        classifier_mode,
        ..RecognizeOptions::default()
    };
    let manual_bbox_domain = manual_bbox.map(|[x1, y1, x2, y2]| BBox::new(x1, y1, x2, y2));
    let mode = if let Some(b) = manual_bbox_domain {
        RecognizeMode::Region(b)
    } else {
        RecognizeMode::Auto {
            focus_override: None,
        }
    };

    let rec_res = {
        let mut guard = ctx.recognizer.lock();
        if guard.is_none() {
            match pitta_tasks::try_build_recognizer(&ctx.config, ctx.has_global_history) {
                Ok(built) => {
                    ctx.recognizer_resident.store(true, Ordering::Release);
                    *guard = Some(built);
                }
                Err(err) => {
                    let is_no_model = err.contains("未检测到已启用的识别模型插件");
                    return error_with_preview(
                        if is_no_model { "no_model" } else { "error" },
                        is_no_model,
                        &err,
                        &image_data_uri,
                        &display_name,
                        source_path.as_deref(),
                        width,
                        height,
                        &qi_meta,
                    );
                }
            }
        }
        let recognizer = guard.as_mut().expect("recognizer initialized");
        recognizer.set_region(&region_spec);
        let result = recognizer.recognize_input_with_model(
            RecognizeInput::Decoded {
                base_name: &display_name,
                image: decoded.clone(),
            },
            mode,
            opts,
            Some(effective_model_str.as_str()),
            None,
        );
        recognizer.set_region(&default_region_spec);
        result
    };

    match rec_res {
        Ok(rec) => {
            let annotated_data_uri =
                draw_annotated_jpeg_data_uri_with_fallback(&decoded, &rec, manual_bbox_domain)
                    .unwrap_or_else(|_| image_data_uri.clone());
            let subjects: Vec<JsonValue> = rec
                .subjects
                .iter()
                .map(|s| {
                    let cands: Vec<JsonValue> = s
                        .candidates
                        .iter()
                        .take(5)
                        .filter_map(|c| {
                            let t = c.taxon.as_ref()?;
                            Some(json!({
                                "cnName": t.cn_name,
                                "latinName": t.latin_name,
                                "confidence": c.confidence,
                            }))
                        })
                        .collect();
                    json!({
                        "index": s.index,
                        "displayName": s.taxon.as_ref().map(|t| t.display_name()).unwrap_or_else(|| "未识别".to_owned()),
                        "latinName": s.taxon.as_ref().map(|t| t.latin_name.clone()).unwrap_or_default(),
                        "confidence": s.confidence,
                        "bbox": [s.bbox.x1, s.bbox.y1, s.bbox.x2, s.bbox.y2],
                        "backend": s.backend,
                        "candidates": cands,
                    })
                })
                .collect();
            let candidates: Vec<JsonValue> = rec
                .candidates
                .iter()
                .take(5)
                .filter_map(|c| {
                    let t = c.taxon.as_ref()?;
                    Some(json!({
                        "cnName": t.cn_name,
                        "latinName": t.latin_name,
                        "confidence": c.confidence,
                    }))
                })
                .collect();
            let msg = rec
                .taxon
                .as_ref()
                .map(|t| format!("识别结果：{}", t.display_name()))
                .unwrap_or_else(|| "未检测到明确物种".to_owned());
            attach_qi_meta(
                json!({
                    "ok": true,
                    "status": "ok",
                    "message": msg,
                    "taxonName": rec.taxon.as_ref().map(|t| t.display_name()),
                    "latinName": rec.taxon.as_ref().map(|t| t.latin_name.clone()),
                    "confidence": rec.confidence,
                    "bbox": rec.bbox.or(manual_bbox_domain).map(|b| [b.x1, b.y1, b.x2, b.y2]),
                    "imageDataUri": image_data_uri,
                    "annotatedDataUri": annotated_data_uri,
                    "displayName": display_name,
                    "sourcePath": source_path,
                    "width": width,
                    "height": height,
                    "subjects": subjects,
                    "candidates": candidates,
                }),
                &qi_meta,
            )
        }
        Err(err) => error_with_preview(
            "error",
            false,
            &format!("识图失败：{err}"),
            &image_data_uri,
            &display_name,
            source_path.as_deref(),
            width,
            height,
            &qi_meta,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{BBox, RecognitionFailureStage, RecognitionStatus, SubjectRecognition, SubjectSource};

    fn make_ctx() -> QuickIdentifyCtx {
        let mut cfg = AppConfig::default();
        cfg.plugins.disabled.insert("pitta.detector.bird".into());
        cfg.plugins.disabled.insert("pitta.detector.general".into());
        cfg.plugins.disabled.insert("pitta.classifier.bird".into());
        cfg.plugins.disabled.insert("pitta.classifier.birdtrace".into());
        cfg.plugins.disabled.insert("pitta.classifier.bioclip25".into());
        cfg.plugins.disabled.insert("pitta.classifier.general".into());
        cfg.plugins.disabled.insert("pitta.audio.birdnet-v24".into());
        QuickIdentifyCtx {
            config: cfg,
            has_global_history: false,
            current_dir: None,
            recognizer: Arc::new(parking_lot::Mutex::new(None)),
            recognizer_resident: Arc::new(AtomicBool::new(false)),
        }
    }

    fn make_jpeg_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            w,
            h,
            image::Rgb([80, 140, 110]),
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn missing_path_returns_file_not_found() {
        let res = quick_identify_exec(make_ctx(), r#"{"path":"/nonexistent/pitta-missing-qi.jpg"}"#);
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(res.get("status").and_then(JsonValue::as_str), Some("file_not_found"));
    }

    #[test]
    fn valid_data_uri_preview_only_decodes_cleanly() {
        let bytes = make_jpeg_bytes(320, 200);
        let uri = format!("data:image/jpeg;base64,{}", BASE64.encode(&bytes));
        let req = json!({
            "dataUri": uri,
            "fileName": "sample.jpg",
            "previewOnly": true,
        })
        .to_string();
        let res = quick_identify_exec(make_ctx(), &req);
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(res.get("status").and_then(JsonValue::as_str), Some("preview"));
        assert_eq!(res.get("width").and_then(JsonValue::as_u64), Some(320));
        assert_eq!(res.get("height").and_then(JsonValue::as_u64), Some(200));
        assert!(
            res.get("imageDataUri")
                .and_then(JsonValue::as_str)
                .is_some_and(|s| s.starts_with("data:image/jpeg;base64,"))
        );
    }

    #[test]
    fn draw_annotated_jpeg_produces_valid_jpeg() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            640,
            400,
            image::Rgb([128, 128, 128]),
        ));
        let rec = Recognition {
            status: RecognitionStatus::Confirmed,
            subjects: vec![SubjectRecognition {
                index: 0,
                bbox: BBox::new(0.1, 0.2, 0.45, 0.75),
                taxon: None,
                class_index: None,
                confidence: Some(85.0),
                candidates: Vec::new(),
                failure: RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            }],
            ..Recognition::default()
        };
        let uri = draw_annotated_jpeg_data_uri(&img, &rec).expect("annotated jpeg");
        assert!(uri.starts_with("data:image/jpeg;base64,"));
        let decoded = BASE64.decode(strip_data_uri_base64(&uri)).expect("base64");
        let parsed = image::load_from_memory(&decoded).expect("decode jpeg");
        assert_eq!((parsed.width(), parsed.height()), (640, 400));
    }

    #[test]
    fn draw_rect_outline_uses_thicker_stroke_and_aligns_index_badge() {
        assert_eq!(bbox_outline_stroke(640, 400), 4);
        assert_eq!(bbox_outline_stroke(1100, 800), 5);
        assert_eq!(bbox_outline_stroke(3000, 2000), 10);

        let mut rgb = image::RgbImage::from_pixel(1100, 800, image::Rgb([0, 0, 0]));
        let bbox = BBox::new(0.1, 0.2, 0.6, 0.8);
        let color = image::Rgb([235, 179, 52]);
        draw_rect_outline(&mut rgb, bbox, color);
        // x1 = 110, y1 = 160, stroke = 5 -> 顶边 y = 160..165 全部着框色，y = 165 为底色
        for dy in 0..5u32 {
            assert_eq!(*rgb.get_pixel(300, 160 + dy), color);
        }
        assert_eq!(*rgb.get_pixel(300, 165), image::Rgb([0, 0, 0]));

        draw_index_badge(&mut rgb, bbox, "#1", true, color);
        // 序号角标紧贴内侧起始于 (x1 + stroke, y1 + stroke) = (115, 165)，不覆盖左/顶框线
        assert_eq!(*rgb.get_pixel(114, 165), color);
        assert_eq!(*rgb.get_pixel(115, 164), color);
        assert_eq!(*rgb.get_pixel(115, 165), image::Rgb([235, 179, 52]));
    }

    #[test]
    fn disabled_plugins_with_valid_image_returns_preview_and_no_model() {
        let bytes = make_jpeg_bytes(240, 160);
        let tmp = std::env::temp_dir().join(format!(
            "pitta-qi-test-{}.jpg",
            std::process::id()
        ));
        std::fs::write(&tmp, &bytes).unwrap();
        let req = json!({ "path": tmp.to_string_lossy() }).to_string();
        let res = quick_identify_exec(make_ctx(), &req);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(res.get("status").and_then(JsonValue::as_str), Some("no_model"));
        assert!(
            res.get("imageDataUri")
                .and_then(JsonValue::as_str)
                .is_some_and(|s| s.starts_with("data:image/jpeg;base64,"))
        );
    }

    #[test]
    fn quick_identify_accepts_quoted_path_and_file_uri() {
        let bytes = make_jpeg_bytes(120, 80);
        let tmp = std::env::temp_dir().join(format!(
            "pitta qi 鸟图 {}.jpg",
            std::process::id()
        ));
        std::fs::write(&tmp, &bytes).unwrap();

        // 1. 带双引号的路径（Windows「复制文件地址」格式）
        let quoted = format!("\"{}\"", tmp.to_string_lossy());
        let req_quoted = json!({ "path": quoted, "previewOnly": true }).to_string();
        let res_quoted = quick_identify_exec(make_ctx(), &req_quoted);
        assert_eq!(res_quoted.get("ok").and_then(JsonValue::as_bool), Some(true), "{res_quoted}");
        assert_eq!(res_quoted.get("status").and_then(JsonValue::as_str), Some("preview"));

        // 2. file:/// URI（含空格与中文百分号编码）
        let uri = crate::clipboard::uri_list(&tmp).trim().to_owned();
        let req_uri = json!({ "path": uri, "previewOnly": true }).to_string();
        let res_uri = quick_identify_exec(make_ctx(), &req_uri);
        assert_eq!(res_uri.get("ok").and_then(JsonValue::as_bool), Some(true), "{res_uri}");
        assert_eq!(res_uri.get("status").and_then(JsonValue::as_str), Some("preview"));

        let _ = std::fs::remove_file(&tmp);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_picker_struct_layout_and_filter() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<win_picker::OpenFileNameW>(), 152);
        let filter = win_picker::build_filter_utf16(IMAGE_PICKER_EXTENSIONS);
        assert!(filter.ends_with(&[0, 0]));
        let decoded = String::from_utf16_lossy(&filter);
        assert!(decoded.contains("*.jpg;"));
        assert!(decoded.contains("*.cr3"));
        assert!(decoded.contains("*.*"));
    }

    #[test]
    fn parse_pick_folder_request_supports_empty_json_uri_and_fallback() {
        let fb = Some(PathBuf::from(r"C:\Fallback"));
        assert_eq!(parse_pick_folder_request("", fb.clone()), (None, fb.clone()));
        assert_eq!(parse_pick_folder_request("{}", fb.clone()), (None, fb.clone()));

        let req = json!({
            "title": "选择照片目录",
            "initialDir": "\"C:\\Photos\\鸟类 2026\""
        })
        .to_string();
        let (title, dir) = parse_pick_folder_request(&req, fb);
        assert_eq!(title.as_deref(), Some("选择照片目录"));
        assert_eq!(dir, Some(PathBuf::from(r"C:\Photos\鸟类 2026")));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_folder_dialog_com_init_and_configuration_succeeds() {
        let dir = std::env::temp_dir();
        let configured = win_picker::create_configured_folder_dialog(
            Some("选择照片文件夹"),
            Some(&dir),
        );
        assert!(configured.is_ok(), "IFileDialog COM setup failed: {:?}", configured.err());
    }

    #[test]
    fn quick_identify_status_probe_reports_ready_when_builtin_models_present() {
        let has_repo_models = photo_config::data_root()
            .and_then(|root| {
                let local = root.join("models").join("birdtrace.onnx");
                if local.is_file() {
                    return Some(local);
                }
                root.parent()
                    .map(|p| p.join("models").join("birdtrace.onnx"))
                    .filter(|p| p.is_file())
            })
            .is_some();
        if !has_repo_models {
            return;
        }
        let ctx = QuickIdentifyCtx {
            config: AppConfig::default(),
            has_global_history: false,
            current_dir: None,
            recognizer: Arc::new(parking_lot::Mutex::new(None)),
            recognizer_resident: Arc::new(AtomicBool::new(false)),
        };
        let res = quick_identify_exec(ctx, "{}");
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true), "{res}");
        assert_eq!(
            res.get("status").and_then(JsonValue::as_str),
            Some("ready"),
            "builtin models exist on disk, expected ready instead of no_model: {res}"
        );
    }
}
