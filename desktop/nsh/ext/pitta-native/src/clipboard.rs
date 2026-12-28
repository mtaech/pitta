//! 系统剪贴板图像与图片文件读写桥（`ClipboardApi` 模块）。
//!
//! - Windows：通过 `arboard` 与 `clipboard-win` 读写位图（PNG / CF_DIBV5 / CF_BITMAP 兜底）、
//!   资源管理器文件列表（`CF_HDROP`）以及文本路径 / `file:///` URI；
//! - macOS：通过 `arboard` 读写位图、文件列表与路径文本；
//! - Linux：优先 `wl-clipboard-rs` 多 MIME 原字节直传，不可用时回退 X11 selection 服务（含 `INCR`），
//!   读取阶段支持 `wl-clipboard-rs` 与 `arboard` 兜底；
//! - 无图形会话或剪贴板无图片时均返回结构化 JSON（绝不 panic 或阻塞退出）。

use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::ImageDecoder as _;
use nsh_core::JsonValue;
use nsh_core::prelude::*;
use photo_domain::ImageFormat;
use serde_json::json;

use crate::state::with_store;

/// `text/uri-list`（freedesktop 文件列表 MIME）。
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
))]
pub const URI_LIST_MIME: &str = "text/uri-list";
/// `image/png` MIME。
pub const PNG_MIME: &str = "image/png";

/// 返回常规图片格式对应的剪贴板 MIME；RAW 或未知格式返回 `None`。
pub fn image_mime_for(format: &ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Png => Some("image/png"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::Tiff => Some("image/tiff"),
        ImageFormat::Bmp => Some("image/bmp"),
        ImageFormat::Heif => Some("image/heif"),
        ImageFormat::Raw(_) | ImageFormat::Other => None,
    }
}

/// 剥离 Windows 规范化长路径前缀（`\\?\UNC\server\share` → `\\server\share`，`\\?\C:\...` → `C:\...`）。
pub(crate) fn strip_windows_verbatim_str(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            return format!(r"\\{}", &rest[4..]);
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return rest.to_owned();
        }
    }
    raw.to_owned()
}

/// 若路径含 Windows `\\?\` 扩展前缀则剥离，否则零开销原样返回。
pub(crate) fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\?\") {
        PathBuf::from(strip_windows_verbatim_str(&raw))
    } else {
        path
    }
}

/// 按指定平台风格构造 RFC 8089 `file://` URI（CRLF 结尾）。
pub(crate) fn encode_file_uri_str(raw: &str, windows_style: bool) -> String {
    let cleaned = if windows_style {
        strip_windows_verbatim_str(raw)
    } else {
        raw.to_owned()
    };
    if windows_style {
        if let Some(unc_rest) = cleaned.strip_prefix(r"\\") {
            let slashed = unc_rest.replace('\\', "/");
            return format!("file://{}\r\n", percent_encode_uri(&slashed));
        }
        let slashed = cleaned.replace('\\', "/");
        let absolute = if slashed.starts_with('/') {
            slashed
        } else {
            format!("/{slashed}")
        };
        return format!("file://{}\r\n", percent_encode_uri(&absolute));
    }
    let absolute = if cleaned.starts_with('/') {
        cleaned
    } else {
        format!("/{cleaned}")
    };
    format!("file://{}\r\n", percent_encode_uri(&absolute))
}

/// RFC 8089 `file://` URI（CRLF 结尾）。
pub fn uri_list(path: &Path) -> String {
    encode_file_uri_str(&path.to_string_lossy(), cfg!(windows))
}

fn percent_encode_uri(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.as_bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'/'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b'='
                    | b':'
                    | b'@'
            );
        if keep {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn has_display_env() -> bool {
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    ))]
    {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
    }
    #[cfg(not(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    )))]
    {
        true
    }
}

fn copy_file_as_image(path: &Path, mime: &str) -> Result<usize, String> {
    let abs = strip_windows_verbatim_prefix(
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
    );
    let bytes = std::fs::read(&abs).map_err(|e| format!("读取源文件失败：{e}"))?;
    let len = bytes.len();
    let uri = uri_list(&abs);
    copy_payload(bytes, mime, Some(uri))?;
    Ok(len)
}

fn copy_image_bytes(bytes: Vec<u8>, mime: &str) -> Result<usize, String> {
    if bytes.is_empty() {
        return Err("图片字节为空".to_owned());
    }
    let len = bytes.len();
    copy_payload(bytes, mime, None)?;
    Ok(len)
}

fn decode_image_oriented(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("识别图片格式失败：{e}"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("创建图片解码器失败：{e}"))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img =
        image::DynamicImage::from_decoder(decoder).map_err(|e| format!("解码图片失败：{e}"))?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn copy_payload(bytes: Vec<u8>, mime: &str, uri: Option<String>) -> Result<(), String> {
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    ))]
    {
        platform::copy(bytes, mime, uri)
    }
    #[cfg(not(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    )))]
    {
        let _ = uri;
        let _ = mime;
        let img = decode_image_oriented(&bytes)?;
        let rgba = img.to_rgba8();
        let mut cb = arboard::Clipboard::new().map_err(|e| format!("打开系统剪贴板失败：{e}"))?;
        cb.set_image(arboard::ImageData {
            width: rgba.width() as usize,
            height: rgba.height() as usize,
            bytes: std::borrow::Cow::Owned(rgba.into_raw()),
        })
        .map_err(|e| format!("写入系统剪贴板失败：{e}"))
    }
}

#[cfg(any(
    test,
    all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    )
))]
fn transcode_to_png_oriented(
    bytes: &[u8],
    direct_limit: Option<usize>,
) -> Result<Vec<u8>, String> {
    let img = decode_image_oriented(bytes)?;
    let encode = |im: &image::DynamicImage| -> Result<Vec<u8>, String> {
        let mut out = Cursor::new(Vec::new());
        im.write_to(&mut out, image::ImageFormat::Png)
            .map_err(|e| format!("编码 PNG 失败：{e}"))?;
        Ok(out.into_inner())
    };
    let png = encode(&img)?;
    if let Some(limit) = direct_limit
        && png.len() > limit
        && img.width().max(img.height()) > 2560
    {
        let scaled = img.resize(2560, 2560, image::imageops::FilterType::Triangle);
        if let Ok(smaller) = encode(&scaled)
            && smaller.len() < png.len()
        {
            return Ok(smaller);
        }
    }
    Ok(png)
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
))]
mod platform {
    use super::{PNG_MIME, URI_LIST_MIME, transcode_to_png_oriented};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    pub(super) fn copy(bytes: Vec<u8>, mime: &str, uri: Option<String>) -> Result<(), String> {
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if has_wayland {
            match wayland_copy(&bytes, mime, uri.as_deref()) {
                Ok(()) => return Ok(()),
                Err(_) if has_x11 => {
                    return x11_copy(bytes, mime, uri);
                }
                Err(wl_err) => return Err(wl_err),
            }
        }
        if has_x11 {
            return x11_copy(bytes, mime, uri);
        }
        Err("当前图形会话不可用，无法写入系统剪贴板".to_owned())
    }

    fn wayland_copy(bytes: &[u8], mime: &str, uri: Option<&str>) -> Result<(), String> {
        use wl_clipboard_rs::copy::{ClipboardType, MimeSource, MimeType, Options, Source};
        let mut opts = Options::new();
        opts.clipboard(ClipboardType::Regular);
        let mut sources = vec![MimeSource {
            source: Source::Bytes(bytes.to_vec().into_boxed_slice()),
            mime_type: MimeType::Specific(mime.to_owned()),
        }];
        if let Some(uri) = uri {
            sources.push(MimeSource {
                source: Source::Bytes(uri.as_bytes().to_vec().into_boxed_slice()),
                mime_type: MimeType::Specific(URI_LIST_MIME.to_owned()),
            });
        }
        opts.copy_multi(sources)
            .map_err(|e| format!("写入系统剪贴板失败：{e}"))
    }

    static X11_OWNER: OnceLock<Mutex<Option<std::thread::JoinHandle<()>>>> = OnceLock::new();

    struct IncrTransfer {
        target: u32,
        data: Arc<Vec<u8>>,
        offset: usize,
        last_activity: Instant,
    }

    fn compute_limits(max_request_bytes: usize) -> (usize, usize) {
        let direct_limit = max_request_bytes.saturating_sub(4096).max(1024);
        let incr_chunk = (direct_limit / 4)
            .clamp(64 * 1024, 1024 * 1024)
            .min(direct_limit);
        (direct_limit, incr_chunk)
    }

    struct ServeAtoms {
        targets: u32,
        timestamp: u32,
        incr: u32,
        primary_mime: u32,
        png_mime: u32,
    }

    fn x11_copy(bytes: Vec<u8>, mime: &str, uri: Option<String>) -> Result<(), String> {
        use x11rb::connection::{Connection, RequestConnection as _};
        use x11rb::protocol::xproto::{
            Atom, ConnectionExt as _, CreateWindowAux, EventMask, WindowClass,
        };
        use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

        let (conn, screen_num) =
            x11rb::connect(None).map_err(|e| format!("无法连接系统剪贴板：{e}"))?;
        let max_req = conn.maximum_request_bytes();
        let (direct_limit, chunk_size) = compute_limits(max_req);
        let under_xwayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let screen = conn.setup().roots[screen_num].clone();
        let win = conn.generate_id().map_err(|e| e.to_string())?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            win,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(|e| e.to_string())?
        .check()
        .map_err(|e| e.to_string())?;

        let intern = |name: &str| -> Result<Atom, String> {
            conn.intern_atom(false, name.as_bytes())
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())
                .map(|r| r.atom)
        };
        let clipboard = intern("CLIPBOARD")?;
        let targets = intern("TARGETS")?;
        let timestamp = intern("TIMESTAMP")?;
        let incr = intern("INCR")?;
        let mime_atom = intern(mime)?;
        let png_atom = intern(PNG_MIME)?;
        let uri_atom = intern(URI_LIST_MIME)?;
        let utf8_atom = intern("UTF8_STRING")?;

        conn.set_selection_owner(win, clipboard, CURRENT_TIME)
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| e.to_string())?;
        let owner = conn
            .get_selection_owner(clipboard)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?
            .owner;
        if owner != win {
            return Err("获取系统剪贴板所有权失败".to_owned());
        }

        let mut target_order: Vec<Atom> = vec![targets, timestamp, mime_atom];
        let offer_lazy_png = mime != PNG_MIME;
        if offer_lazy_png {
            target_order.push(png_atom);
        }
        let mut static_data: HashMap<Atom, Arc<Vec<u8>>> = HashMap::new();
        static_data.insert(mime_atom, Arc::new(bytes));
        if let Some(uri) = uri {
            let uri_bytes = Arc::new(uri.into_bytes());
            static_data.insert(uri_atom, Arc::clone(&uri_bytes));
            static_data.insert(utf8_atom, uri_bytes);
            target_order.push(uri_atom);
            target_order.push(utf8_atom);
        }
        let atoms = ServeAtoms {
            targets,
            timestamp,
            incr,
            primary_mime: mime_atom,
            png_mime: png_atom,
        };
        let handle = std::thread::Builder::new()
            .name("pitta-nsh-clipboard-x11".to_owned())
            .spawn(move || {
                serve(
                    conn,
                    atoms,
                    target_order,
                    static_data,
                    offer_lazy_png,
                    direct_limit,
                    chunk_size,
                    under_xwayland,
                )
            })
            .map_err(|e| format!("启动剪贴板服务线程失败：{e}"))?;
        if let Ok(mut guard) = X11_OWNER.get_or_init(|| Mutex::new(None)).lock() {
            *guard = Some(handle);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn send_bytes<C: x11rb::connection::Connection>(
        conn: &C,
        requestor: u32,
        property: u32,
        target: u32,
        incr_atom: u32,
        bytes: Arc<Vec<u8>>,
        direct_limit: usize,
        active_incr: &mut HashMap<(u32, u32), IncrTransfer>,
    ) -> bool {
        use x11rb::protocol::xproto::{
            ChangeWindowAttributesAux, ConnectionExt as _, EventMask, PropMode,
        };
        use x11rb::wrapper::ConnectionExt as _;

        if bytes.len() <= direct_limit {
            return conn
                .change_property8(PropMode::REPLACE, requestor, property, target, &bytes)
                .is_ok();
        }
        if conn
            .change_window_attributes(
                requestor,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .is_err()
        {
            return false;
        }
        let lower_bound = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        if conn
            .change_property32(
                PropMode::REPLACE,
                requestor,
                property,
                incr_atom,
                &[lower_bound],
            )
            .is_err()
        {
            return false;
        }
        active_incr.insert(
            (requestor, property),
            IncrTransfer {
                target,
                data: bytes,
                offset: 0,
                last_activity: Instant::now(),
            },
        );
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn serve<C: x11rb::connection::Connection>(
        conn: C,
        atoms: ServeAtoms,
        target_order: Vec<u32>,
        static_data: HashMap<u32, Arc<Vec<u8>>>,
        offer_lazy_png: bool,
        direct_limit: usize,
        chunk_size: usize,
        under_xwayland: bool,
    ) {
        use x11rb::NONE;
        use x11rb::protocol::Event;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt as _, EventMask, PropMode, Property, SELECTION_NOTIFY_EVENT,
            SelectionNotifyEvent,
        };
        use x11rb::wrapper::ConnectionExt as _;

        let mut lazy_png: Option<Option<Arc<Vec<u8>>>> = None;
        let mut active_incr: HashMap<(u32, u32), IncrTransfer> = HashMap::new();
        let mut owned = true;
        const INCR_STALE_TIMEOUT: Duration = Duration::from_secs(30);

        loop {
            let Ok(event) = conn.wait_for_event() else {
                break;
            };
            let now = Instant::now();
            active_incr.retain(|_, tx| now.duration_since(tx.last_activity) < INCR_STALE_TIMEOUT);

            match event {
                Event::SelectionRequest(request) => {
                    let property = if request.property == NONE {
                        request.target
                    } else {
                        request.property
                    };
                    let served = if request.target == atoms.targets {
                        conn.change_property32(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            AtomEnum::ATOM,
                            &target_order,
                        )
                        .is_ok()
                    } else if request.target == atoms.timestamp {
                        conn.change_property32(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            AtomEnum::INTEGER,
                            &[request.time],
                        )
                        .is_ok()
                    } else if let Some(bytes) = static_data.get(&request.target) {
                        send_bytes(
                            &conn,
                            request.requestor,
                            property,
                            request.target,
                            atoms.incr,
                            Arc::clone(bytes),
                            direct_limit,
                            &mut active_incr,
                        )
                    } else if offer_lazy_png && request.target == atoms.png_mime {
                        let png_opt = lazy_png.get_or_insert_with(|| {
                            let src = static_data.get(&atoms.primary_mime)?;
                            let wl_cap = under_xwayland.then_some(direct_limit);
                            transcode_to_png_oriented(src, wl_cap).ok().map(Arc::new)
                        });
                        if let Some(png_bytes) = png_opt {
                            send_bytes(
                                &conn,
                                request.requestor,
                                property,
                                request.target,
                                atoms.incr,
                                Arc::clone(png_bytes),
                                direct_limit,
                                &mut active_incr,
                            )
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    let reply = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: request.sequence,
                        time: request.time,
                        requestor: request.requestor,
                        selection: request.selection,
                        target: request.target,
                        property: if served { property } else { NONE },
                    };
                    let _ = conn.send_event(false, request.requestor, EventMask::NO_EVENT, reply);
                    let _ = conn.flush();
                }
                Event::PropertyNotify(ev) if ev.state == Property::DELETE => {
                    let key = (ev.window, ev.atom);
                    let mut remove = false;
                    if let Some(tx) = active_incr.get_mut(&key) {
                        tx.last_activity = now;
                        if tx.offset < tx.data.len() {
                            let end = (tx.offset + chunk_size).min(tx.data.len());
                            let ok = conn
                                .change_property8(
                                    PropMode::REPLACE,
                                    ev.window,
                                    ev.atom,
                                    tx.target,
                                    &tx.data[tx.offset..end],
                                )
                                .is_ok();
                            let _ = conn.flush();
                            if ok {
                                tx.offset = end;
                            } else {
                                remove = true;
                            }
                        } else {
                            let _ = conn.change_property8(
                                PropMode::REPLACE,
                                ev.window,
                                ev.atom,
                                tx.target,
                                &[],
                            );
                            let _ = conn.flush();
                            remove = true;
                        }
                    }
                    if remove {
                        active_incr.remove(&key);
                    }
                    if !owned && active_incr.is_empty() {
                        break;
                    }
                }
                Event::SelectionClear(_) => {
                    owned = false;
                    if active_incr.is_empty() {
                        break;
                    }
                }
                _ => {}
            }
        }
    }
}

fn is_viewable_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(ImageFormat::from_extension)
        .is_some_and(|f| !matches!(f, ImageFormat::Other))
}

fn first_existing_viewable_file(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .map(|p| strip_windows_verbatim_prefix(p.clone()))
        .find(|p| p.is_file() && is_viewable_image_path(p))
}

/// 去除首尾空白及成对包裹的英文引号（兼容 Windows 资源管理器「复制文件地址」格式 `"C:\...\a.jpg"`）。
fn unquote_path_token(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn normalize_windows_drive_path(raw: &str, windows_style: bool) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && (bytes[1] == b':' || bytes[1] == b'|')
        && bytes.get(2).is_none_or(|&b| b == b'/' || b == b'\\')
    {
        let mut drive_path = raw.to_owned();
        if bytes[1] == b'|' {
            drive_path.replace_range(1..2, ":");
        }
        if windows_style {
            return Some(drive_path.replace('/', r"\"));
        }
        return Some(drive_path);
    }
    None
}

/// 按指定平台风格将 `file://` URI 解码为本地文件路径。
pub(crate) fn decode_file_uri_str(line: &str, windows_style: bool) -> Option<String> {
    let trimmed = unquote_path_token(line);
    let prefix = trimmed.get(..7)?;
    if !prefix.eq_ignore_ascii_case("file://") {
        return None;
    }
    let mut rest = &trimmed[7..];
    if rest.len() >= 10
        && rest[..9].eq_ignore_ascii_case("localhost")
        && rest.as_bytes().get(9) == Some(&b'/')
    {
        rest = &rest[9..];
    }
    if rest.starts_with('/') {
        let decoded = percent_decode(rest);
        // 多斜杠 UNC 形态：file:////server/share/a.jpg 或 file://///server/share/a.jpg
        if decoded.starts_with("//") {
            let stripped = decoded.trim_start_matches('/');
            if stripped.is_empty() {
                return None;
            }
            if let Some(drive) = normalize_windows_drive_path(stripped, windows_style) {
                return Some(drive);
            }
            return if windows_style {
                Some(format!(r"\\{}", stripped.replace('/', r"\")))
            } else {
                Some(format!("//{stripped}"))
            };
        }
        if let Some(drive) = normalize_windows_drive_path(&decoded[1..], windows_style) {
            return Some(drive);
        }
        return Some(decoded);
    }
    let decoded = percent_decode(rest);
    if decoded.is_empty() {
        return None;
    }
    // 非标准双斜杠盘符形态：file://C:/Users/a.jpg 或 file://C%3A/Users/a.jpg
    if let Some(drive) = normalize_windows_drive_path(&decoded, windows_style) {
        return Some(drive);
    }
    if windows_style {
        Some(format!(r"\\{}", decoded.replace('/', r"\")))
    } else {
        Some(format!("//{decoded}"))
    }
}

/// 将用户或前端传入的路径字符串归一化为本地路径（支持引号包裹、`file:///` URI 与 `\\?\` 前缀）。
pub(crate) fn resolve_local_path_str(raw: &str) -> String {
    let unquoted = unquote_path_token(raw);
    if unquoted.is_empty() {
        return String::new();
    }
    if let Some(decoded) = decode_file_uri_str(unquoted, cfg!(windows)) {
        return strip_windows_verbatim_str(&decoded);
    }
    strip_windows_verbatim_str(unquoted)
}

#[cfg(any(
    test,
    all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    )
))]
fn parse_uri_list_paths(raw: &[u8]) -> Vec<PathBuf> {
    let text = String::from_utf8_lossy(raw);
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|line| decode_file_uri_str(line, cfg!(windows)).map(PathBuf::from))
        .collect()
}

/// 解析剪贴板纯文本中的图片路径列表（同时兼容 `file:///` URI、Windows「复制文件地址」带引号路径及裸路径）。
fn parse_clipboard_text_paths(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(decoded) = decode_file_uri_str(trimmed, cfg!(windows)) {
            out.push(PathBuf::from(strip_windows_verbatim_str(&decoded)));
            continue;
        }
        let unquoted = unquote_path_token(trimmed);
        if !unquoted.is_empty() {
            out.push(PathBuf::from(strip_windows_verbatim_str(unquoted)));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
))]
fn read_wayland_image() -> Option<(Vec<u8>, &'static str)> {
    use std::io::Read as _;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    const MIMES: [&str; 6] = [
        "image/png",
        "image/jpeg",
        "image/webp",
        "image/bmp",
        "image/tiff",
        "image/gif",
    ];
    for mime in MIMES {
        if let Ok((mut reader, _)) =
            get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(mime))
        {
            let mut bytes = Vec::new();
            if reader.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                return Some((bytes, mime));
            }
        }
    }
    None
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
))]
fn read_wayland_uri_list() -> Option<PathBuf> {
    use std::io::Read as _;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    let (mut reader, _) = get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        MimeType::Specific(URI_LIST_MIME),
    )
    .ok()?;
    let mut raw = Vec::new();
    reader.read_to_end(&mut raw).ok()?;
    first_existing_viewable_file(&parse_uri_list_paths(&raw))
}

#[cfg(windows)]
fn read_windows_clipboard_image_fallback() -> Option<(Vec<u8>, &'static str, u32, u32)> {
    let _clip = clipboard_win::Clipboard::new_attempts(5).ok()?;

    // 1. 优先尝试常见注册图片格式（兼容 Qt / Electron / 浏览器等写入的 MIME 格式名）
    const REGISTERED_MIMES: [(&str, &str); 5] = [
        ("image/png", "image/png"),
        ("PNG", "image/png"),
        ("image/jpeg", "image/jpeg"),
        ("JFIF", "image/jpeg"),
        ("image/webp", "image/webp"),
    ];
    for (format_name, mime) in REGISTERED_MIMES {
        if let Some(fmt) = clipboard_win::register_format(format_name)
            && clipboard_win::raw::is_format_avail(fmt.get())
        {
            let mut raw = Vec::new();
            if clipboard_win::raw::get_vec(fmt.get(), &mut raw).is_ok()
                && !raw.is_empty()
                && let Ok(img) = image::load_from_memory(&raw)
            {
                return Some((raw, mime, img.width(), img.height()));
            }
        }
    }

    // 2. 兜底读取 CF_BITMAP 并转码为 PNG（覆盖仅写传统 GDI 位图的旧应用）
    if clipboard_win::raw::is_format_avail(clipboard_win::formats::CF_BITMAP) {
        let mut bmp = Vec::new();
        if clipboard_win::raw::get_bitmap(&mut bmp).is_ok()
            && !bmp.is_empty()
            && let Ok(img) = image::load_from_memory(&bmp)
        {
            let (w, h) = (img.width(), img.height());
            let mut png = Cursor::new(Vec::new());
            if img.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                return Some((png.into_inner(), PNG_MIME, w, h));
            }
        }
    }
    None
}

#[cfg(windows)]
fn read_windows_hdrop_paths() -> Option<Vec<PathBuf>> {
    let _clip = clipboard_win::Clipboard::new_attempts(5).ok()?;
    if !clipboard_win::raw::is_format_avail(clipboard_win::formats::CF_HDROP) {
        return None;
    }
    let mut paths = Vec::new();
    clipboard_win::raw::get_file_list_path(&mut paths).ok()?;
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

/// 将纯文本写入系统剪贴板（供 `ClipboardApi.copyText` 与右键菜单 `copy_path` 复用）。
pub fn copy_text_json(text: &str) -> JsonValue {
    if text.is_empty() {
        return json!({
            "ok": false,
            "error": "没有可复制的文本",
        });
    }
    if !has_display_env() {
        return json!({
            "ok": false,
            "error": "当前图形会话不可用，无法写入系统剪贴板",
        });
    }
    let result: Result<(), String> = {
        #[cfg(all(
            unix,
            not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
        ))]
        {
            let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            let wl_res = if has_wayland {
                use wl_clipboard_rs::copy::{ClipboardType, MimeType, Options, Source};
                let mut opts = Options::new();
                opts.clipboard(ClipboardType::Regular);
                opts.copy(
                    Source::Bytes(text.as_bytes().to_vec().into_boxed_slice()),
                    MimeType::Text,
                )
                .map_err(|e| format!("写入系统剪贴板失败：{e}"))
            } else {
                Err(String::new())
            };
            if wl_res.is_ok() {
                Ok(())
            } else {
                arboard::Clipboard::new()
                    .map_err(|e| format!("打开系统剪贴板失败：{e}"))
                    .and_then(|mut cb| {
                        cb.set_text(text.to_owned())
                            .map_err(|e| format!("写入系统剪贴板失败：{e}"))
                    })
            }
        }
        #[cfg(not(all(
            unix,
            not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
        )))]
        {
            arboard::Clipboard::new()
                .map_err(|e| format!("打开系统剪贴板失败：{e}"))
                .and_then(|mut cb| {
                    cb.set_text(text.to_owned())
                        .map_err(|e| format!("写入系统剪贴板失败：{e}"))
                })
        }
    };
    match result {
        Ok(()) => json!({
            "ok": true,
            "bytes": text.len(),
        }),
        Err(err) => json!({
            "ok": false,
            "error": err,
        }),
    }
}

/// 将指定本地图片文件原字节挂上系统剪贴板（供 `ClipboardApi.copySelectedImage` 与测试复用）。
#[allow(dead_code)]
pub fn copy_selected_path_json(path: Option<&Path>) -> JsonValue {
    copy_image_for_path_json(path, None, None)
}

/// 判断调整参数是否存在非中性色调或裁切。
pub(crate) fn adjust_needs_bake(params: &photo_domain::AdjustParams) -> bool {
    !params.is_tone_neutral() || !params.crop.sanitized().is_identity()
}

/// 将指定本地图片复制到系统剪贴板；若传入非中性调色/裁切参数，先烘焙为 PNG 再复制。
pub(crate) fn copy_image_for_path_json(
    path: Option<&Path>,
    file_size: Option<u64>,
    params: Option<&photo_domain::AdjustParams>,
) -> JsonValue {
    let Some(path) = path else {
        return json!({
            "ok": false,
            "error": "当前没有选中的照片",
        });
    };
    let clean_path = strip_windows_verbatim_prefix(path.to_path_buf());
    if !clean_path.is_file() {
        return json!({
            "ok": false,
            "path": clean_path.to_string_lossy(),
            "error": format!("照片文件不存在：{}", clean_path.display()),
        });
    }
    if !has_display_env() {
        return json!({
            "ok": false,
            "path": clean_path.to_string_lossy(),
            "error": "当前图形会话不可用，无法写入系统剪贴板",
        });
    }
    let format = clean_path
        .extension()
        .and_then(|e| e.to_str())
        .and_then(ImageFormat::from_extension)
        .unwrap_or(ImageFormat::Other);

    if let Some(adjust) = params.filter(|p| adjust_needs_bake(p)) {
        let source = photo_domain::SourceFile {
            path: clean_path.clone(),
            format,
            file_size,
        };
        let baked_res = photo_engine::convert::bake_rgb8(&source, adjust, None)
            .map_err(|e| format!("烘焙调色/裁切失败：{e}"))
            .and_then(|rgb| {
                let mut png = Cursor::new(Vec::new());
                image::DynamicImage::ImageRgb8(rgb)
                    .write_to(&mut png, image::ImageFormat::Png)
                    .map_err(|e| format!("编码 PNG 失败：{e}"))?;
                copy_image_bytes(png.into_inner(), PNG_MIME).map(|bytes| (bytes, PNG_MIME))
            });
        return match baked_res {
            Ok((bytes, mime)) => json!({
                "ok": true,
                "path": clean_path.to_string_lossy(),
                "bytes": bytes,
                "mime": mime,
                "baked": true,
            }),
            Err(err) => json!({
                "ok": false,
                "path": clean_path.to_string_lossy(),
                "error": err,
            }),
        };
    }

    let outcome = if let Some(mime) = image_mime_for(&format) {
        copy_file_as_image(&clean_path, mime).map(|bytes| (bytes, mime))
    } else if matches!(format, ImageFormat::Raw(_)) {
        photo_engine::thumbnail::extract_raw_embedded_jpeg(&clean_path)
            .or_else(|_| photo_engine::thumbnail::decode_raw_preview(&clean_path, 2560))
            .map_err(|e| format!("提取 RAW 预览 JPEG 失败：{e}"))
            .and_then(|jpeg| copy_image_bytes(jpeg, "image/jpeg").map(|bytes| (bytes, "image/jpeg")))
    } else {
        Err("不支持的图片格式".to_owned())
    };

    match outcome {
        Ok((bytes, mime)) => json!({
            "ok": true,
            "path": clean_path.to_string_lossy(),
            "bytes": bytes,
            "mime": mime,
            "baked": false,
        }),
        Err(err) => json!({
            "ok": false,
            "path": clean_path.to_string_lossy(),
            "error": err,
        }),
    }
}

/// 从系统剪贴板读取图片原字节或图片路径（无图形会话 / 空剪贴板返回结构化 JSON，绝不 panic）。
pub fn read_image_json() -> JsonValue {
    if !has_display_env() {
        return json!({
            "ok": false,
            "empty": true,
            "error": "当前图形会话不可用，无法访问系统剪贴板",
        });
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
    ))]
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        if let Some((bytes, mime)) = read_wayland_image() {
            let b64 = BASE64.encode(&bytes);
            let dims = image::load_from_memory(&bytes)
                .ok()
                .map(|i| (i.width(), i.height()));
            return json!({
                "ok": true,
                "empty": false,
                "mime": mime,
                "bytes": bytes.len(),
                "base64": b64,
                "dataUri": format!("data:{mime};base64,{b64}"),
                "width": dims.map(|d| d.0),
                "height": dims.map(|d| d.1),
            });
        }
        if let Some(path) = read_wayland_uri_list() {
            return json!({
                "ok": true,
                "empty": false,
                "path": path.to_string_lossy(),
            });
        }
    }

    let mut clipboard = match arboard::Clipboard::new() {
        Ok(cb) => cb,
        Err(err) => {
            return json!({
                "ok": false,
                "empty": true,
                "error": format!("打开系统剪贴板失败：{err}"),
            });
        }
    };
    if let Ok(img) = clipboard.get_image()
        && img.width > 0
        && img.height > 0
        && !img.bytes.is_empty()
    {
        let width = img.width as u32;
        let height = img.height as u32;
        if let Some(rgba) = image::RgbaImage::from_raw(width, height, img.bytes.into_owned()) {
            let mut png = Cursor::new(Vec::new());
            if image::DynamicImage::ImageRgba8(rgba)
                .write_to(&mut png, image::ImageFormat::Png)
                .is_ok()
            {
                let bytes = png.into_inner();
                let b64 = BASE64.encode(&bytes);
                return json!({
                    "ok": true,
                    "empty": false,
                    "mime": PNG_MIME,
                    "bytes": bytes.len(),
                    "base64": b64,
                    "dataUri": format!("data:image/png;base64,{b64}"),
                    "width": width,
                    "height": height,
                });
            }
        }
    }
    #[cfg(windows)]
    if let Some((bytes, mime, width, height)) = read_windows_clipboard_image_fallback() {
        let b64 = BASE64.encode(&bytes);
        return json!({
            "ok": true,
            "empty": false,
            "mime": mime,
            "bytes": bytes.len(),
            "base64": b64,
            "dataUri": format!("data:{mime};base64,{b64}"),
            "width": width,
            "height": height,
        });
    }
    if let Ok(files) = clipboard.get().file_list()
        && let Some(path) = first_existing_viewable_file(&files)
    {
        return json!({
            "ok": true,
            "empty": false,
            "path": path.to_string_lossy(),
        });
    }
    #[cfg(windows)]
    if let Some(files) = read_windows_hdrop_paths()
        && let Some(path) = first_existing_viewable_file(&files)
    {
        return json!({
            "ok": true,
            "empty": false,
            "path": path.to_string_lossy(),
        });
    }
    if let Ok(text) = clipboard.get_text() {
        let paths = parse_clipboard_text_paths(&text);
        if let Some(path) = first_existing_viewable_file(&paths) {
            return json!({
                "ok": true,
                "empty": false,
                "path": path.to_string_lossy(),
            });
        }
    }

    json!({
        "ok": false,
        "empty": true,
        "error": "剪贴板中没有图片或本地图片文件",
    })
}

/// 系统剪贴板图像桥。
#[module]
pub struct ClipboardApi;

#[module]
impl ClipboardApi {
    /// 将文本写入系统剪贴板（不可用或空文本时安全返回 `{ ok: false, error }`）。
    pub fn copy_text(text: String) -> JsonValue {
        copy_text_json(&text)
    }

    /// 将当前选中的照片复制到系统剪贴板；存在非中性调色/裁切时先烘焙再复制。
    pub fn copy_selected_image() -> JsonValue {
        let target = with_store(|store| {
            store.read(|state| {
                let meta = state
                    .selected_indices
                    .first()
                    .and_then(|&i| state.items.get(i))?;
                let path_str = meta.primary_path.clone();
                let rel_path = pitta_state::state::rel_path_for_capture(
                    state.current_dir.as_deref(),
                    &path_str,
                );
                let adjust = if state.adjust_path.as_deref() == Some(path_str.as_str()) {
                    let mut p = state.adjust;
                    if state.crop_mode {
                        p.crop = state.crop_draft;
                    }
                    p
                } else {
                    state
                        .folder_db
                        .as_ref()
                        .and_then(|db| {
                            db.get_adjustments(&rel_path)
                                .ok()
                                .flatten()
                                .or_else(|| db.get_adjustments(&path_str).ok().flatten())
                        })
                        .unwrap_or_default()
                };
                Some((PathBuf::from(path_str), meta.file_size, adjust))
            })
        });
        match target {
            Some((path, file_size, adjust)) => {
                copy_image_for_path_json(Some(&path), file_size, Some(&adjust))
            }
            None => copy_image_for_path_json(None, None, None),
        }
    }

    /// 从系统剪贴板读取图片原字节或图片路径（空剪贴板或不可用时安全返回 `{ ok: false, empty: true, error }`）。
    pub fn read_image() -> JsonValue {
        read_image_json()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_image_mime_for_and_uri_list() {
        assert_eq!(image_mime_for(&ImageFormat::Jpeg), Some("image/jpeg"));
        assert_eq!(image_mime_for(&ImageFormat::Png), Some("image/png"));
        assert_eq!(image_mime_for(&ImageFormat::Raw("RW2".into())), None);
        assert_eq!(
            uri_list(Path::new("/tmp/我的 照片#1.jpg")),
            "file:///tmp/%E6%88%91%E7%9A%84%20%E7%85%A7%E7%89%87%231.jpg\r\n"
        );
    }

    #[test]
    fn test_parse_uri_list_roundtrip() {
        let raw = uri_list(Path::new("/tmp/鸟图 test.jpg"));
        let parsed = parse_uri_list_paths(raw.as_bytes());
        assert_eq!(parsed, vec![PathBuf::from("/tmp/鸟图 test.jpg")]);
    }

    #[test]
    fn test_windows_uri_encode_decode_and_verbatim_paths() {
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\C:\Photos\白鹭 01.jpg"),
            r"C:\Photos\白鹭 01.jpg"
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\UNC\nas\birds\白鹭.jpg"),
            r"\\nas\birds\白鹭.jpg"
        );
        assert_eq!(
            strip_windows_verbatim_str(r"C:\Photos\普通翠鸟.jpg"),
            r"C:\Photos\普通翠鸟.jpg"
        );

        let win_uri = encode_file_uri_str(r"C:\Photos\白鹭 #1.jpg", true);
        assert_eq!(
            win_uri,
            "file:///C:/Photos/%E7%99%BD%E9%B9%AD%20%231.jpg\r\n"
        );
        assert_eq!(
            decode_file_uri_str(&win_uri, true).as_deref(),
            Some(r"C:\Photos\白鹭 #1.jpg")
        );

        // 带 \\?\ 前缀的路径编码为标准 RFC 8089 URI
        assert_eq!(
            encode_file_uri_str(r"\\?\C:\Photos\白鹭 #1.jpg", true),
            win_uri
        );

        // UNC 路径编码与解码往返
        let unc_uri = encode_file_uri_str(r"\\nas\birds\普通 翠鸟.arw", true);
        assert_eq!(
            unc_uri,
            "file://nas/birds/%E6%99%AE%E9%80%9A%20%E7%BF%A0%E9%B8%9F.arw\r\n"
        );
        assert_eq!(
            decode_file_uri_str(&unc_uri, true).as_deref(),
            Some(r"\\nas\birds\普通 翠鸟.arw")
        );
        assert_eq!(
            encode_file_uri_str(r"\\?\UNC\nas\birds\普通 翠鸟.arw", true),
            unc_uri
        );

        // localhost 与大小写 scheme 与编码冒号
        assert_eq!(
            decode_file_uri_str("FILE://localhost/D%3A/Bird%20Photos/crane.png", true).as_deref(),
            Some(r"D:\Bird Photos\crane.png")
        );

        // 非标准双斜杠盘符 URI（file://C:/... 与 file://C%3A/...）
        assert_eq!(
            decode_file_uri_str("file://C:/Users/%E7%99%BD%E9%B9%AD/a.jpg", true).as_deref(),
            Some(r"C:\Users\白鹭\a.jpg")
        );
        assert_eq!(
            decode_file_uri_str("file://C%3A/Users/a%20b.jpg", true).as_deref(),
            Some(r"C:\Users\a b.jpg")
        );

        // 多斜杠 UNC URI（file:////server/share/... 与 file://///server/share/...）
        assert_eq!(
            decode_file_uri_str("file:////server/share/a.jpg", true).as_deref(),
            Some(r"\\server\share\a.jpg")
        );
        assert_eq!(
            decode_file_uri_str("file://///server/share/%E7%BF%A0%E9%B8%9F%201.jpg", true).as_deref(),
            Some(r"\\server\share\翠鸟 1.jpg")
        );
    }

    #[test]
    fn test_parse_clipboard_text_paths_handles_quotes_uris_and_multiline() {
        let text = "# comment\r\n\"C:\\Photos\\白鹭 01.jpg\"\r\nfile:///D:/Birds/%E7%BF%A0%E9%B8%9F.ARW\r\n";
        let paths = parse_clipboard_text_paths(text);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], PathBuf::from(r"C:\Photos\白鹭 01.jpg"));
        if cfg!(windows) {
            assert_eq!(paths[1], PathBuf::from(r"D:\Birds\翠鸟.ARW"));
        } else {
            assert_eq!(paths[1], PathBuf::from("D:/Birds/翠鸟.ARW"));
        }
    }

    #[test]
    fn test_copy_selected_path_handles_missing_and_none() {
        let none_res = copy_selected_path_json(None);
        assert_eq!(none_res.get("ok").and_then(JsonValue::as_bool), Some(false));
        assert!(none_res.get("error").and_then(JsonValue::as_str).is_some());

        let missing = copy_selected_path_json(Some(Path::new("/nonexistent/pitta-clip-test.jpg")));
        assert_eq!(missing.get("ok").and_then(JsonValue::as_bool), Some(false));
        assert!(missing.get("error").and_then(JsonValue::as_str).is_some());
    }

    #[test]
    fn test_read_image_returns_structured_shape_without_platform_jargon() {
        // 无论当前剪贴板状态如何，都必须返回合法结构化 JSON 且不暴露底层显示协议词
        let res = read_image_json();
        assert!(res.get("ok").and_then(JsonValue::as_bool).is_some());
        assert!(res.get("empty").and_then(JsonValue::as_bool).is_some());
        if let Some(err) = res.get("error").and_then(JsonValue::as_str) {
            assert!(!err.contains("WAYLAND_DISPLAY"), "unexpected jargon: {err}");
            assert!(!err.contains("DISPLAY"), "unexpected jargon: {err}");
            assert!(!err.contains("Wayland"), "unexpected jargon: {err}");
            assert!(!err.contains("X11"), "unexpected jargon: {err}");
        }
    }

    #[test]
    fn test_has_display_env_enabled_on_windows_and_macos() {
        #[cfg(any(windows, target_os = "macos"))]
        assert!(has_display_env());
    }

    #[test]
    fn test_transcode_to_png_oriented_valid_png() {
        let mut jpeg = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 6, image::Rgb([10, 90, 180])))
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let png = transcode_to_png_oriented(&jpeg.into_inner(), None).expect("JPEG->PNG");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
