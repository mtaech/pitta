//! 导入来源业务：可移动存储卡来源探测与来源目录只读扫描（真正导入仍由宿主核心引擎执行）。

use std::path::{Path, PathBuf};

use photo_domain::ImageFormat;
use serde_json::json;

use crate::HostRpc;

/// 可移动驱动器信息。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DriveInfo {
    pub path: String,
    pub label: Option<String>,
    pub dcim_path: Option<String>,
    pub is_read_only: bool,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
}

/// 导入来源条目（供导入弹窗列表展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEntry {
    pub path: String,
    pub label: String,
    pub kind: String,
    pub detail: Option<String>,
}

/// 来源目录只读扫描汇总。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub files: usize,
    pub bytes: u64,
    pub sample: Vec<String>,
    pub truncated: bool,
}

/// 探测挂载根下的相机标准目录（优先 DCIM，其次 PRIVATE）。
pub fn find_dcim_path(mount_root: &Path) -> Option<PathBuf> {
    for candidate in ["DCIM", "dcim", "Dcim", "PRIVATE"] {
        let p = mount_root.join(candidate);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(entries) = std::fs::read_dir(mount_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().eq_ignore_ascii_case("dcim") && entry.path().is_dir() {
                return Some(entry.path());
            }
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
const LINUX_MOUNT_PREFIXES: [&str; 3] = ["/run/media/", "/media/", "/mnt/"];

#[cfg(any(target_os = "linux", test))]
fn unescape_proc_mount_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let (a, b, c) = (bytes[i + 1], bytes[i + 2], bytes[i + 3]);
            if (b'0'..=b'3').contains(&a)
                && (b'0'..=b'7').contains(&b)
                && (b'0'..=b'7').contains(&c)
            {
                let val = ((a - b'0') << 6) | ((b - b'0') << 3) | (c - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_mounts_detailed(content: &str) -> Vec<(String, String, String)> {
    content
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let dev = unescape_proc_mount_field(fields.next()?);
            let mount = unescape_proc_mount_field(fields.next()?);
            let _fstype = fields.next()?;
            let options = fields.next().unwrap_or_default().to_string();
            Some((dev, mount, options))
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn mount_options_is_readonly(options: &str) -> bool {
    options.split(',').any(|opt| opt == "ro")
}

#[cfg(any(target_os = "linux", test))]
fn is_removable_mount_point(mount: &str) -> bool {
    LINUX_MOUNT_PREFIXES
        .iter()
        .any(|p| mount.len() > p.len() && mount.starts_with(p))
}

/// 将 `/dev/disk/by-*` 等设备软链接解析为真实块设备名（如 `sdb1`、`mmcblk0p1`），便于查询 `/sys/block`。
#[cfg(any(target_os = "linux", all(test, unix)))]
fn resolve_block_device_name(dev_path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(dev_path).unwrap_or_else(|_| dev_path.to_path_buf());
    let resolved_str = resolved.to_string_lossy();
    let name = if let Some(stripped) = resolved_str.strip_prefix("/dev/") {
        if stripped.contains('/') {
            resolved.file_name()?.to_string_lossy().into_owned()
        } else {
            stripped.to_string()
        }
    } else {
        resolved.file_name()?.to_string_lossy().into_owned()
    };
    (!name.is_empty()).then_some(name)
}

#[cfg(target_os = "linux")]
fn is_block_removable(block: &str) -> bool {
    // 同时覆盖 /sys/block/<dev>/removable（整盘）与 /sys/class/block/<dev>/removable（含分区父盘）。
    let mut checked = Vec::new();
    let sys_block = PathBuf::from("/sys/block").join(block);
    checked.push(sys_block);
    let class_block = PathBuf::from("/sys/class/block").join(block);
    checked.push(class_block.clone());
    for path in &checked {
        if let Ok(text) = std::fs::read_to_string(path.join("removable"))
            && text.trim() == "1"
        {
            return true;
        }
    }
    if let Ok(real) = std::fs::canonicalize(&class_block) {
        // 分区节点（如 mmcblk0p1、sdb1）的 removable 在父级整盘目录上，逐级向上检查。
        let mut cur = real.as_path();
        for _ in 0..4 {
            if let Ok(text) = std::fs::read_to_string(cur.join("removable"))
                && text.trim() == "1"
            {
                return true;
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        if real.components().any(|c| {
            let lower = c.as_os_str().to_string_lossy().to_ascii_lowercase();
            lower.starts_with("usb") || lower.starts_with("mmc") || lower.starts_with("sdio")
        }) {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn detect_linux() -> Vec<DriveInfo> {
    let Ok(content) = std::fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (dev, mount, opts) in parse_proc_mounts_detailed(&content) {
        if !is_removable_mount_point(&mount) || !dev.starts_with("/dev/") {
            continue;
        }
        let Some(block) = resolve_block_device_name(Path::new(&dev)) else {
            continue;
        };
        if !is_block_removable(&block) {
            continue;
        }
        let path = PathBuf::from(&mount);
        let label = path.file_name().map(|n| n.to_string_lossy().to_string());
        let dcim = find_dcim_path(&path).map(|p| p.to_string_lossy().to_string());
        out.push(DriveInfo {
            path: mount,
            label,
            dcim_path: dcim,
            is_read_only: mount_options_is_readonly(&opts),
            total_bytes: None,
            available_bytes: None,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(target_os = "macos")]
fn detect_platform() -> Vec<DriveInfo> {
    let volumes = Path::new("/Volumes");
    let Ok(entries) = std::fs::read_dir(volumes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "Macintosh HD" {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path);
        if meta.map(|m| m.file_type().is_symlink()).unwrap_or(true) || !path.is_dir() {
            continue;
        }
        let dcim = find_dcim_path(&path).map(|p| p.to_string_lossy().to_string());
        out.push(DriveInfo {
            path: path.to_string_lossy().to_string(),
            label: Some(name),
            dcim_path: dcim,
            is_read_only: false,
            total_bytes: None,
            available_bytes: None,
        });
    }
    out
}

#[cfg(target_os = "windows")]
mod win32_drive {
    pub const DRIVE_REMOVABLE: u32 = 2;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }

    pub fn is_removable_drive(root: &str) -> bool {
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 buffer for the duration of the call.
        unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_REMOVABLE }
    }
}

#[cfg(target_os = "windows")]
fn detect_platform() -> Vec<DriveInfo> {
    let mut out = Vec::new();
    for letter in b'D'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        if !win32_drive::is_removable_drive(&root) {
            continue;
        }
        let path = Path::new(&root);
        if !path.is_dir() {
            continue;
        }
        let dcim = find_dcim_path(path).map(|p| p.to_string_lossy().to_string());
        out.push(DriveInfo {
            path: root,
            label: Some(format!("{} 盘", letter as char)),
            dcim_path: dcim,
            is_read_only: false,
            total_bytes: None,
            available_bytes: None,
        });
    }
    out
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn detect_platform() -> Vec<DriveInfo> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn detect_platform() -> Vec<DriveInfo> {
    detect_linux()
}

/// 枚举当前挂载的可移动驱动器（Linux 走 /proc/mounts + canonicalize + sysfs；Windows 走 GetDriveTypeW）。
pub fn detect_removable_drives() -> Vec<DriveInfo> {
    detect_platform()
}

/// 汇总可用导入来源：本机可移动设备探测 + 当前目录兜底。
pub fn gather_sources(active_folder: Option<&str>) -> Vec<SourceEntry> {
    let mut entries = Vec::new();
    for drive in detect_removable_drives() {
        entries.push(SourceEntry {
            path: drive.path.clone(),
            label: drive
                .label
                .clone()
                .unwrap_or_else(|| "可移动存储".to_string()),
            kind: "device".to_string(),
            detail: drive.dcim_path.clone(),
        });
    }
    if let Some(folder) = active_folder.map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(SourceEntry {
            path: folder.to_string(),
            label: "当前目录".to_string(),
            kind: "folder".to_string(),
            detail: None,
        });
    }
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| seen.insert(e.path.clone()));
    entries
}

/// 只读扫描来源目录中可导入的媒体文件数量、体积与样例路径。
pub fn scan_source<H: HostRpc>(
    host: &H,
    source: &str,
    recursive: bool,
    max_files: usize,
) -> Result<ScanSummary, String> {
    let root = PathBuf::from(source);
    if !root.is_dir() {
        return Err(format!("来源目录不存在或不是目录：{source}"));
    }
    let mut summary = ScanSummary::default();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                if dir == root {
                    return Err(format!("读取来源目录失败：{e}"));
                }
                // 无权限或已移除的子目录跳过，不中断整次扫描
                continue;
            }
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // 跳过符号链接，避免目录环与越界扫描
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if recursive && name != ".pt" {
                    stack.push(path);
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !ImageFormat::is_viewable(ext) {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            summary.files += 1;
            summary.bytes = summary.bytes.saturating_add(size);
            if summary.sample.len() < 20 {
                let rel = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                summary.sample.push(rel);
            }
            if summary.files >= max_files {
                summary.truncated = true;
                return Ok(summary);
            }
            if summary.files % 100 == 0 {
                let _ = host.call(
                    "host.task.progress",
                    json!({
                        "task_id": "ingest.scan",
                        "current": summary.files as u64,
                        "message": format!("已扫描 {} 个文件", summary.files)
                    }),
                );
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tempfile::TempDir;

    #[derive(Clone)]
    struct NoopHost;

    impl HostRpc for NoopHost {
        fn call(&self, _method: &str, _params: Value) -> Result<Value, String> {
            Err("unsupported".into())
        }
    }

    #[test]
    fn test_parse_proc_mounts_and_prefix_gate() {
        let content = "/dev/sdb1 /run/media/user/SDCARD vfat rw,noatime 0 0\n/dev/sda1 / ext4 rw 0 0\n/dev/sdc1 /media/user/Card\\040A exfat ro 0 0\n";
        let parsed = parse_proc_mounts_detailed(content);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[2].1, "/media/user/Card A");
        assert!(is_removable_mount_point("/run/media/user/SDCARD"));
        assert!(is_removable_mount_point("/mnt/card"));
        assert!(!is_removable_mount_point("/mnt"));
        assert!(!is_removable_mount_point("/"));
        assert!(mount_options_is_readonly(&parsed[2].2));
        assert!(!mount_options_is_readonly(&parsed[0].2));
    }

    #[test]
    fn test_resolve_block_device_name_resolves_by_uuid_symlinks() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let tmp = TempDir::new().unwrap();
            let real_dev = tmp.path().join("sdb1");
            std::fs::write(&real_dev, b"").unwrap();
            let by_uuid = tmp.path().join("by-uuid");
            std::fs::create_dir_all(&by_uuid).unwrap();
            let link = by_uuid.join("ABCD-1234");
            symlink(&real_dev, &link).unwrap();
            assert_eq!(
                resolve_block_device_name(&link).as_deref(),
                Some("sdb1"),
                "symlinks like /dev/disk/by-uuid/* must canonicalize to target block name"
            );
        }
    }

    #[test]
    fn test_scan_source_and_dcim_detection() {
        let tmp = TempDir::new().unwrap();
        let dcim = tmp.path().join("DCIM").join("100CANON");
        std::fs::create_dir_all(&dcim).unwrap();
        std::fs::write(dcim.join("A.JPG"), b"1234").unwrap();
        std::fs::write(dcim.join("A.NEF"), b"123456").unwrap();
        std::fs::write(dcim.join("note.txt"), b"x").unwrap();
        std::fs::write(tmp.path().join("root.jpg"), b"12").unwrap();
        let host = NoopHost;
        let flat = scan_source(&host, &tmp.path().to_string_lossy(), false, 100).unwrap();
        assert_eq!(flat.files, 1);
        assert_eq!(flat.bytes, 2);
        let recursive = scan_source(&host, &tmp.path().to_string_lossy(), true, 100).unwrap();
        assert_eq!(recursive.files, 3);
        assert_eq!(recursive.bytes, 12);
        let dcim_found = find_dcim_path(tmp.path()).unwrap();
        assert_eq!(dcim_found, tmp.path().join("DCIM"));
    }

    #[test]
    fn test_scan_source_skips_symlink_loops_and_tolerates_denied_dirs() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("A.JPG"), b"1234").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let denied = tmp.path().join("denied");
            std::fs::create_dir_all(&denied).unwrap();
            std::fs::write(denied.join("B.JPG"), b"12").unwrap();
            std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
            symlink(tmp.path(), tmp.path().join("loop")).unwrap();
            symlink(tmp.path().join("A.JPG"), tmp.path().join("link.jpg")).unwrap();

            let unordered = std::fs::read_dir(&denied).is_ok();
            let host = NoopHost;
            let summary = scan_source(&host, &tmp.path().to_string_lossy(), true, 100).unwrap();
            // 符号链接（文件与目录环）必须跳过；无权限子目录跳过但不报错
            assert!(summary.sample.iter().all(|s| s != "link.jpg"));
            assert_eq!(summary.files, if unordered { 2 } else { 1 });
            let _ = std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn test_gather_sources_includes_active_folder_without_rpc() {
        let sources = gather_sources(Some("/photos/trip"));
        assert!(
            sources
                .iter()
                .any(|s| s.path == "/photos/trip" && s.kind == "folder")
        );
    }
}
