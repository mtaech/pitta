//! 可移动设备检测（SD 卡 / CF / CFexpress / 读卡器 / U 盘）。
//!
//! 用途：「打开一个位于可移动设备上的目录」时默认跳过 RAW，只浏览 JPG
//! （判据在 `is_removable_path`，生效点在 `scanner::ScanOptions::skip_raw`）——
//! 卡上 RAW 解码与缩略图既慢，又多只是主格式 JPG 的备份。
//!
//! - Linux：解析 `/proc/mounts` 找出覆盖该路径的挂载点（最长前缀），挂载点须位于
//!   可移动介质常规前缀（`/run/media/`、`/media/`、`/mnt/`）下，再按
//!   `/sys/class/block/<dev>/removable` 或 sysfs 路径上的 `usbN` 组件判定可移动介质
//!   （读卡器常把 removable 报成 0）。
//! - macOS：扫描 `/Volumes/<Name>` 独立挂载卷（跳过指向 `/` 的系统卷软链、隐藏目录及
//!   虚拟磁盘镜像），通过 `diskutil info` 与 `statvfs` 判定外置/可移动/USB/SD 介质。
//! - Windows：取路径的盘符根，`GetDriveTypeW == DRIVE_REMOVABLE`（跳过未插卡的空槽位）。
//! - 其他平台：不做判定（返回 None，按固定盘处理）。
//!
//! 零外部依赖；纯解析函数在 `cfg(test)` 下全平台编译可测。

use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// 可移动驱动器信息
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DriveInfo {
    /// 根路径（Windows 如 "E:\\"，Linux 为挂载点如 "/run/media/user/CANON"）
    pub path: String,
    /// 卷标（读取失败/空卷标为 None；Linux 取挂载点末段——udisks 按卷标挂载）
    pub label: Option<String>,
    /// 探测到的相机目录（如 `<mount>/DCIM` 或 `<mount>/PRIVATE`）；无则为 None
    pub dcim_path: Option<PathBuf>,
    /// 稳定卷标识（Linux 文件系统 UUID / fsid；Windows 卷序列号），供跨会话导入账本使用
    pub volume_id: Option<String>,
    /// 介质是否只读（挂载为 `ro` 或写保护卡）
    pub is_read_only: bool,
    /// 卷总字节数（读取失败为 None）
    pub total_bytes: Option<u64>,
    /// 卷当前可用字节数（读取失败为 None）
    pub available_bytes: Option<u64>,
}

impl DriveInfo {
    /// 是否属于相机存储卡或只读介质（只读卷或带 `DCIM`/`PRIVATE` 相机目录）。
    pub fn is_camera_card(&self) -> bool {
        self.is_read_only || self.dcim_path.is_some()
    }

    /// 是否属于可写外置存储卷（非只读且非标准相机卡目录结构）。
    pub fn is_writable_external_drive(&self) -> bool {
        !self.is_read_only && self.dcim_path.is_none()
    }
}

// ============================================================================
// 测试 / 排查用的强制覆盖
// ============================================================================

/// 无头冒烟与人工排查的覆盖值：(路径前缀, 伪设备卷标, 是否只读)。
/// 真实机器上永远是 None，检测走 /proc/mounts + sysfs / GetDriveTypeW / diskutil。
static REMOVABLE_OVERRIDE: RwLock<Option<(PathBuf, Option<String>, bool)>> = RwLock::new(None);
/// 供并行单测按独立临时目录隔离挂载模拟的作用域覆盖表：(id, 路径前缀, 伪卷标, 是否只读)。
static SCOPED_OVERRIDES: RwLock<Vec<(u64, PathBuf, Option<String>, bool)>> =
    RwLock::new(Vec::new());
static NEXT_OVERRIDE_ID: AtomicU64 = AtomicU64::new(1);

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn path_matches_override_prefix(path: &Path, prefix: &Path) -> bool {
    if path.starts_with(prefix) {
        return true;
    }
    let clean_path = strip_verbatim_prefix(path);
    let clean_prefix = strip_verbatim_prefix(prefix);
    clean_path.starts_with(&clean_prefix)
}

/// 强制把「位于 prefix 下的路径」当成在可移动设备上（无头冒烟与排查用）。
///
/// label 是给状态栏文案用的伪卷标；传 None 恢复真实检测。
/// 只有进程内一处覆盖，冒烟跑完应清掉。
pub fn set_removable_override(prefix: Option<PathBuf>, label: Option<String>) {
    if let Ok(mut guard) = REMOVABLE_OVERRIDE.write() {
        *guard = prefix.map(|p| (p, label, false));
    }
}

/// 作用域级可移动设备模拟守卫（退出作用域自动移除本条覆盖，不干扰并行测试线程）。
pub struct ScopedRemovableOverride {
    id: u64,
}

impl Drop for ScopedRemovableOverride {
    fn drop(&mut self) {
        if let Ok(mut guard) = SCOPED_OVERRIDES.write() {
            guard.retain(|(entry_id, _, _, _)| *entry_id != self.id);
        }
    }
}

/// 为指定目录前缀注册一条线程安全的作用域可移动介质覆盖（可指定 `is_read_only`）。
pub fn push_scoped_removable_override(
    prefix: PathBuf,
    label: Option<String>,
    is_read_only: bool,
) -> ScopedRemovableOverride {
    let id = NEXT_OVERRIDE_ID.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut guard) = SCOPED_OVERRIDES.write() {
        guard.push((id, prefix, label, is_read_only));
    }
    ScopedRemovableOverride { id }
}

fn build_override_drive_info(
    prefix: &Path,
    label: &Option<String>,
    is_read_only: bool,
) -> DriveInfo {
    let clean_prefix = strip_verbatim_prefix(prefix);
    let (available_bytes, total_bytes) = disk_space_info(&clean_prefix)
        .map(|(avail, total)| (Some(avail), Some(total)))
        .unwrap_or((None, None));
    DriveInfo {
        path: clean_prefix.to_string_lossy().to_string(),
        label: label.clone(),
        dcim_path: find_dcim_path(&clean_prefix),
        volume_id: Some(format!("override:{}", clean_prefix.to_string_lossy())),
        is_read_only,
        total_bytes,
        available_bytes,
    }
}

fn override_hit(path: &Path) -> Option<DriveInfo> {
    if let Ok(scoped) = SCOPED_OVERRIDES.read() {
        for (_, prefix, label, is_ro) in scoped.iter().rev() {
            if path_matches_override_prefix(path, prefix) {
                return Some(build_override_drive_info(prefix, label, *is_ro));
            }
        }
    }
    let guard = REMOVABLE_OVERRIDE.read().ok()?;
    let (prefix, label, is_ro) = guard.as_ref()?;
    path_matches_override_prefix(path, prefix)
        .then(|| build_override_drive_info(prefix, label, *is_ro))
}

// ============================================================================
// 公共入口
// ============================================================================

/// 该路径所在的可移动设备；None = 固定盘 / 检测不到（含非 Linux/Windows 平台）。
pub fn drive_of_path(path: &Path) -> Option<DriveInfo> {
    if let Some(fake) = override_hit(path) {
        return Some(fake);
    }
    platform::drive_of_path(path)
}

/// 路径是否位于可移动设备上（SD 卡 / CF / CFexpress / 读卡器 / U 盘）。
pub fn is_removable_path(path: &Path) -> bool {
    drive_of_path(path).is_some()
}

/// 枚举当前挂载的可移动驱动器（无则空；Linux 需位于常规挂载前缀下）
pub fn detect_removable_drives() -> Vec<DriveInfo> {
    platform::detect_removable_drives()
}

/// 探测挂载根下的相机标准目录（优先 `DCIM`，其次大小写变体与 `PRIVATE`）。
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

/// 向上寻找路径最近存在的祖先目录（支持尚待创建的目标目录空间查询，且绝不返回文件路径以免 Windows `GetDiskFreeSpaceExW` 报 `ERROR_DIRECTORY`）。
fn nearest_existing_ancestor(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut cursor: Option<&Path> = Some(absolute.as_path());
    while let Some(p) = cursor {
        if p.is_dir() {
            return Ok(p.to_path_buf());
        }
        cursor = p.parent();
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("找不到可用祖先目录: {}", path.display()),
    ))
}

/// 查询路径所在卷的 `(可用字节数, 总字节数)`；路径尚未创建时自动向上查最近存在祖先。
pub fn disk_space_info(path: &Path) -> std::io::Result<(u64, u64)> {
    let target = nearest_existing_ancestor(path)?;
    platform::disk_space_info(&target)
}

/// 查询路径所在卷当前可用于非特权用户的剩余字节数；路径尚未创建时自动向上查最近存在祖先。
pub fn available_disk_space(path: &Path) -> std::io::Result<u64> {
    Ok(disk_space_info(path)?.0)
}

/// 获取路径所在卷的稳定标识（供跨会话导入账本绑定来源卷，即使挂载点/盘符变化也能命中）。
pub fn volume_id_of_path(path: &Path) -> Option<String> {
    if let Some(fake) = override_hit(path) {
        return fake.volume_id;
    }
    platform::volume_id_of_path(path)
}

/// 判定路径所在卷是否处于只读状态（覆盖可移动写保护卡及固定只读挂载卷）。
pub fn is_volume_read_only(path: &Path) -> bool {
    if let Some(info) = drive_of_path(path) {
        return info.is_read_only;
    }
    let Ok(target) = nearest_existing_ancestor(path) else {
        return false;
    };
    platform::is_volume_read_only(&target)
}

// ============================================================================
// Linux 解析（纯函数跨平台可测；sys/proc 探测仅 cfg(linux)）
// ============================================================================

/// Linux 可移动介质常规挂载前缀（/run/media/<user>/ 与 /media/<user>/ 为
/// udisks 自动挂载点，/mnt/ 为手动挂载惯例）。
///
/// 为什么要这道闸门：可移动判定只看块设备（sysfs removable / USB 总线），而
/// 「系统盘恰好是 SD 卡 / U 盘」（树莓派、Live USB）时 / 本身就是可移动设备——
/// 不加前缀闸门就会把全部目录都判成「卡上」，把 RAW 全跳过。
#[cfg(any(target_os = "linux", test))]
const LINUX_MOUNT_PREFIXES: [&str; 3] = ["/run/media/", "/media/", "/mnt/"];

/// 解码 `/proc/mounts` 字段中的八进制转义序列（`\040` 空格、`\011` Tab、`\012` 换行、`\134` 反斜杠等）。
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

/// 挂载选项串（逗号分隔）是否含精确 `ro` 只读标记。
#[cfg(any(target_os = "linux", test))]
fn mount_options_is_readonly(options: &str) -> bool {
    options.split(',').any(|opt| opt == "ro")
}

/// 解析 `/proc/mounts` 内容 → `(设备路径, 挂载点, 挂载选项)` 列表。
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

/// 解析 /proc/mounts 内容 → (设备路径, 挂载点) 列表。
/// 行格式：dev mount fstype options dump pass；字段八进制转义自动还原。
#[cfg(test)]
fn parse_proc_mounts(content: &str) -> Vec<(String, String)> {
    parse_proc_mounts_detailed(content)
        .into_iter()
        .map(|(dev, mount, _)| (dev, mount))
        .collect()
}

/// 挂载点是否位于可移动介质常规前缀下（排除前缀目录本身，如 /mnt 根）
#[cfg(any(target_os = "linux", test))]
fn is_removable_mount_point(mount: &str) -> bool {
    LINUX_MOUNT_PREFIXES
        .iter()
        .any(|p| mount.len() > p.len() && mount.starts_with(p))
}

/// 挂载点是否覆盖该路径（**整段**前缀：/mnt/sdcard2 不算在 /mnt/sdcard 下）
#[cfg(any(target_os = "linux", test))]
fn mount_covers(mount: &str, path: &str) -> bool {
    let m = mount.trim_end_matches('/');
    if m.is_empty() {
        return path.starts_with('/'); // 根挂载覆盖一切绝对路径
    }
    path == m
        || path
            .strip_prefix(m)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// 覆盖该路径的挂载项（最长前缀匹配——嵌套挂载点取最内层）。
/// 纯函数，单测覆盖；path 应为绝对路径（调用方先 canonicalize）。
#[cfg(test)]
fn covering_mount<'a>(mounts: &'a [(String, String)], path: &str) -> Option<&'a (String, String)> {
    mounts
        .iter()
        .filter(|(_, m)| mount_covers(m, path))
        .max_by_key(|(_, m)| m.len())
}

/// 覆盖该路径的详细挂载项（含挂载选项，最长前缀匹配）。
#[cfg(any(target_os = "linux", test))]
fn covering_mount_detailed<'a>(
    mounts: &'a [(String, String, String)],
    path: &str,
) -> Option<&'a (String, String, String)> {
    mounts
        .iter()
        .filter(|(_, m, _)| mount_covers(m, path))
        .max_by_key(|(_, m, _)| m.len())
}

/// /dev/ 设备路径 → 块设备名（/dev/sdb1 → sdb1；/dev/mapper/xxx 等嵌套形态返回 None）
#[cfg(any(target_os = "linux", test))]
fn block_device_name(dev: &str) -> Option<&str> {
    dev.strip_prefix("/dev/")
        .filter(|n| !n.is_empty() && !n.contains('/'))
}

/// 块设备名 → 磁盘名（去分区后缀）：sdb1→sdb、mmcblk0p1→mmcblk0、nvme0n1p2→nvme0n1。
/// 规则：先剥 p<数字> 后缀（mmcblk/nvme 形态，基底以数字结尾才剥），再剥纯数字
/// 后缀（sdX 形态，基底全字母才剥）。
/// 注意：磁盘名本身以数字结尾时（mmcblk0）两种规则都可能误剥，故本函数仅作兜底
/// 候选——调用方（is_removable_device）必须先查原名节点，查不到才用本结果
#[cfg(any(target_os = "linux", test))]
fn block_disk_name(dev_name: &str) -> &str {
    // mmcblk0p1 / nvme0n1p2 形态：'p'+数字后缀，且磁盘名本身以数字结尾
    if let Some(pidx) = dev_name.rfind('p') {
        let (base, part) = dev_name.split_at(pidx);
        if base.ends_with(|c: char| c.is_ascii_digit())
            && part.len() > 1
            && part[1..].chars().all(|c| c.is_ascii_digit())
        {
            return base;
        }
    }
    // sdb1 形态：纯数字后缀，且磁盘名全字母（mmcblk0 这类以数字结尾的整体名不动）
    let stripped = dev_name.trim_end_matches(|c: char| c.is_ascii_digit());
    if stripped.len() < dev_name.len()
        && !stripped.is_empty()
        && stripped.chars().all(|c| c.is_ascii_alphabetic())
    {
        return stripped;
    }
    dev_name
}

/// sysfs 路径是否位于 USB 总线下（组件名以 "usb" 开头，如 usb8）。
/// 部分读卡器/移动硬盘把 removable 报成 0，但 sysfs 路径仍带 usbN 组件。
#[cfg(any(target_os = "linux", test))]
fn is_usb_sysfs_path(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with("usb"))
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{
        DriveInfo, block_device_name, block_disk_name, covering_mount_detailed, find_dcim_path,
        is_removable_mount_point, is_usb_sysfs_path, mount_options_is_readonly,
        parse_proc_mounts_detailed,
    };
    use std::path::Path;

    /// 从设备路径解析出一个或多个 `/sys/class/block/<name>` 候选名：
    /// - 常规 `/dev/sdb1` 直接返回 `["sdb1"]`；
    /// - 符号链接（如 `/dev/disk/by-uuid/...`、`/dev/mapper/luks-...`）先 canonicalize 还原到 `/dev/dm-0` / `/dev/sdb1`；
    /// - 若最终落在 `dm-*`，继续读 `/sys/block/<dm>/slaves/` 提取底层块设备，确保加密可移动盘也能识别。
    fn resolve_block_device_names(dev: &str) -> Vec<String> {
        if let Some(direct) = block_device_name(dev) {
            return expand_dm_slaves(direct);
        }
        if !dev.starts_with("/dev/") {
            return Vec::new();
        }
        let Ok(real) = std::fs::canonicalize(dev) else {
            return Vec::new();
        };
        let real_str = real.to_string_lossy();
        match block_device_name(&real_str) {
            Some(name) => expand_dm_slaves(name),
            None => Vec::new(),
        }
    }

    fn expand_dm_slaves(name: &str) -> Vec<String> {
        let mut out = vec![name.to_string()];
        if name.starts_with("dm-")
            && let Ok(slaves) = std::fs::read_dir(format!("/sys/block/{name}/slaves"))
        {
            for entry in slaves.flatten() {
                if let Some(s) = entry.file_name().to_str()
                    && !s.is_empty()
                {
                    out.push(s.to_string());
                }
            }
        }
        out
    }

    /// 判定块设备是否可移动介质：
    /// 1. /sys/class/block/<name>/removable == "1"；
    /// 2. 否则看设备是否挂在 USB 总线下（读卡器常把 removable 报成 0，
    ///    如 sda removable=0 但 sysfs 路径含 usb8）；
    /// 分区节点无该属性时回退磁盘名（sdb1→sdb、mmcblk0p1→mmcblk0）。
    fn is_removable_device(dev_name: &str) -> bool {
        for name in [dev_name, block_disk_name(dev_name)] {
            if let Ok(v) = std::fs::read_to_string(format!("/sys/class/block/{name}/removable"))
                && v.trim() == "1"
            {
                return true;
            }
            if let Ok(real) = std::fs::canonicalize(format!("/sys/class/block/{name}"))
                && is_usb_sysfs_path(&real)
            {
                return true;
            }
        }
        false
    }

    fn is_removable_dev_path(dev: &str) -> bool {
        resolve_block_device_names(dev)
            .iter()
            .any(|name| is_removable_device(name))
    }

    /// 卷标：udisks 按卷标挂载（/run/media/<user>/<LABEL>），挂载点末段即卷标
    fn label_of(mount: &str) -> Option<String> {
        Path::new(mount)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
    }

    /// 通过 `/dev/disk/by-uuid` 反向解析设备对应的文件系统 UUID。
    fn uuid_for_dev(dev: &str) -> Option<String> {
        let target = std::fs::canonicalize(dev).ok()?;
        let entries = std::fs::read_dir("/dev/disk/by-uuid").ok()?;
        for entry in entries.flatten() {
            if let Ok(resolved) = std::fs::canonicalize(entry.path())
                && resolved == target
            {
                let uuid = entry.file_name().to_string_lossy().to_string();
                if !uuid.is_empty() {
                    return Some(format!("uuid:{uuid}"));
                }
            }
        }
        None
    }

    /// Unix `statvfs`：查询 `(available_bytes, total_bytes)`。
    pub(super) fn disk_space_info(path: &Path) -> std::io::Result<(u64, u64)> {
        let st = rustix::fs::statvfs(path)
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
        let unit = if st.f_frsize > 0 {
            st.f_frsize
        } else {
            st.f_bsize
        };
        let avail = st.f_bavail.saturating_mul(unit);
        let total = st.f_blocks.saturating_mul(unit);
        Ok((avail, total))
    }

    fn statvfs_is_readonly(path: &Path) -> bool {
        rustix::fs::statvfs(path)
            .map(|st| st.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
            .unwrap_or(false)
    }

    pub(super) fn is_volume_read_only(path: &Path) -> bool {
        statvfs_is_readonly(path)
    }

    fn build_drive_info(dev: &str, mount: &str, options: &str) -> DriveInfo {
        let mount_path = Path::new(mount);
        let (available_bytes, total_bytes) = disk_space_info(mount_path)
            .map(|(a, t)| (Some(a), Some(t)))
            .unwrap_or((None, None));
        let volume_id = uuid_for_dev(dev).or_else(|| {
            rustix::fs::statvfs(mount_path)
                .ok()
                .filter(|st| st.f_fsid != 0)
                .map(|st| format!("fsid:{:016x}", st.f_fsid))
        });
        let is_read_only = mount_options_is_readonly(options) || statvfs_is_readonly(mount_path);
        DriveInfo {
            path: mount.to_string(),
            label: label_of(mount),
            dcim_path: find_dcim_path(mount_path),
            volume_id,
            is_read_only,
            total_bytes,
            available_bytes,
        }
    }

    pub(super) fn volume_id_of_path(path: &Path) -> Option<String> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Ok(mounts) = std::fs::read_to_string("/proc/mounts") {
            let entries = parse_proc_mounts_detailed(&mounts);
            if let Some((dev, _, _)) =
                covering_mount_detailed(&entries, &canonical.to_string_lossy())
                && let Some(uuid) = uuid_for_dev(dev)
            {
                return Some(uuid);
            }
        }
        rustix::fs::statvfs(&canonical)
            .ok()
            .filter(|st| st.f_fsid != 0)
            .map(|st| format!("fsid:{:016x}", st.f_fsid))
    }

    pub(super) fn drive_of_path(path: &Path) -> Option<DriveInfo> {
        // 软链接/相对路径统一成绝对真实路径，才能和 /proc/mounts 的挂载点比前缀
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mounts = std::fs::read_to_string("/proc/mounts").ok()?;
        let entries = parse_proc_mounts_detailed(&mounts);
        let (dev, mount, options) =
            covering_mount_detailed(&entries, &canonical.to_string_lossy())?;
        if !is_removable_mount_point(mount) {
            return None;
        }
        if !is_removable_dev_path(dev) {
            return None;
        }
        Some(build_drive_info(dev, mount, options))
    }

    /// 枚举可移动驱动器（/proc/mounts 过滤挂载前缀 + /sys removable 判定 + 挂载点去重）
    pub(super) fn detect_removable_drives() -> Vec<DriveInfo> {
        let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        parse_proc_mounts_detailed(&mounts)
            .into_iter()
            .filter(|(_, m, _)| is_removable_mount_point(m))
            .filter(|(d, _, _)| is_removable_dev_path(d))
            .filter(|(_, m, _)| seen.insert(m.clone())) // bind mount 等同点去重
            .map(|(d, m, opts)| build_drive_info(&d, &m, &opts))
            .collect()
    }
}

// ============================================================================
// macOS `/Volumes` 解析（纯函数跨平台可测；系统探测仅 cfg(target_os = "macos")）
// ============================================================================

/// macOS `diskutil info <mount>` 解析出的关键属性。
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct MacOsDiskInfo {
    volume_name: Option<String>,
    volume_uuid: Option<String>,
    removable_media: Option<bool>,
    internal: Option<bool>,
    protocol: Option<String>,
    read_only: Option<bool>,
    is_virtual: bool,
}

/// 提取 macOS `/Volumes/<Name>` 卷根路径（排除 `/Volumes` 本身、隐藏项 `.xxx` 与非 `/Volumes` 路径）。
#[cfg(any(target_os = "macos", test))]
fn macos_volume_root(path: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix("/Volumes").ok()?;
    let mut comps = rest.components();
    let first = comps.next()?;
    let name = first.as_os_str().to_str()?;
    if name.is_empty() || name.starts_with('.') {
        return None;
    }
    Some(PathBuf::from("/Volumes").join(name))
}

/// 解析 `diskutil info <mount>` 的文本输出（纯函数，跨平台单测）。
#[cfg(any(target_os = "macos", test))]
fn parse_macos_diskutil_info(output: &str) -> MacOsDiskInfo {
    let mut info = MacOsDiskInfo::default();
    for line in output.lines() {
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "Volume Name" => {
                if !val.eq_ignore_ascii_case("Not applicable (no file system)") {
                    info.volume_name = Some(val.to_string());
                }
            }
            "Volume UUID" | "Disk / Partition UUID" => {
                if info.volume_uuid.is_none()
                    && !val.eq_ignore_ascii_case("None")
                    && !val.eq_ignore_ascii_case("Not applicable")
                {
                    info.volume_uuid = Some(val.to_string());
                }
            }
            "Removable Media" => {
                if val.eq_ignore_ascii_case("Removable") {
                    info.removable_media = Some(true);
                } else if val.eq_ignore_ascii_case("Fixed") {
                    info.removable_media = Some(false);
                }
            }
            "Ejectable" => {
                if val.eq_ignore_ascii_case("Yes") && info.removable_media.is_none() {
                    info.removable_media = Some(true);
                }
            }
            "Device Location" => {
                if val.eq_ignore_ascii_case("Internal") {
                    info.internal = Some(true);
                } else if val.eq_ignore_ascii_case("External") {
                    info.internal = Some(false);
                }
            }
            "Internal" => {
                if val.eq_ignore_ascii_case("Yes") {
                    info.internal = Some(true);
                } else if val.eq_ignore_ascii_case("No") {
                    info.internal = Some(false);
                }
            }
            "Protocol" => {
                if val.to_ascii_lowercase().contains("disk image") {
                    info.is_virtual = true;
                }
                info.protocol = Some(val.to_string());
            }
            "Virtual" => {
                if val.eq_ignore_ascii_case("Yes") {
                    info.is_virtual = true;
                }
            }
            "Read-Only Volume" | "Volume Read-Only" => {
                if val.starts_with("Yes") || val.eq_ignore_ascii_case("Yes") {
                    info.read_only = Some(true);
                } else if val.starts_with("No") || val.eq_ignore_ascii_case("No") {
                    info.read_only = Some(false);
                }
            }
            _ => {}
        }
    }
    info
}

/// 判断 `diskutil info` 属性是否对应物理可移动存储介质（SD/CF/CFexpress/USB 读卡器/外置盘）。
#[cfg(any(target_os = "macos", test))]
fn is_macos_removable_disk(info: &MacOsDiskInfo) -> bool {
    if info.is_virtual {
        return false;
    }
    if info.removable_media == Some(true) {
        return true;
    }
    if let Some(proto) = info.protocol.as_deref() {
        let lower = proto.to_ascii_lowercase();
        if lower == "usb" || lower.contains("secure digital") || lower.contains("card reader") {
            return true;
        }
    }
    info.internal == Some(false)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{
        DriveInfo, MacOsDiskInfo, find_dcim_path, is_macos_removable_disk, macos_volume_root,
        parse_macos_diskutil_info,
    };
    use std::path::Path;
    use std::process::{Command, Stdio};

    pub(super) fn disk_space_info(path: &Path) -> std::io::Result<(u64, u64)> {
        let st = rustix::fs::statvfs(path)
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
        let unit = if st.f_frsize > 0 {
            st.f_frsize
        } else {
            st.f_bsize
        };
        Ok((
            st.f_bavail.saturating_mul(unit),
            st.f_blocks.saturating_mul(unit),
        ))
    }

    fn statvfs_fsid(path: &Path) -> Option<u64> {
        rustix::fs::statvfs(path)
            .ok()
            .map(|st| st.f_fsid)
            .filter(|&id| id != 0)
    }

    fn statvfs_is_readonly(path: &Path) -> bool {
        rustix::fs::statvfs(path)
            .map(|st| st.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
            .unwrap_or(false)
    }

    pub(super) fn is_volume_read_only(path: &Path) -> bool {
        statvfs_is_readonly(path)
    }

    fn query_diskutil(mount_path: &Path) -> Option<MacOsDiskInfo> {
        let out = Command::new("diskutil")
            .arg("info")
            .arg(mount_path)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Some(parse_macos_diskutil_info(&text))
    }

    /// 检查 `/Volumes/<Name>` 是否为独立挂载的物理可移动卷，并返回 `DriveInfo`。
    fn inspect_volume(vol_root: &Path, root_fsid: Option<u64>) -> Option<DriveInfo> {
        let meta = std::fs::symlink_metadata(vol_root).ok()?;
        // 跳过符号链接（macOS 在 `/Volumes/Macintosh HD` 挂了指向 `/` 的软链）与非目录项
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return None;
        }
        let canonical = std::fs::canonicalize(vol_root).unwrap_or_else(|_| vol_root.to_path_buf());
        if canonical == Path::new("/") {
            return None;
        }
        // 与根文件系统同 fsid 说明只是 `/Volumes` 下的普通残留空目录，并非已挂载卷
        let vol_fsid = statvfs_fsid(&canonical);
        if let (Some(rf), Some(vf)) = (root_fsid, vol_fsid)
            && rf == vf
        {
            return None;
        }

        let dcim_path = find_dcim_path(&canonical);
        let disk_info = query_diskutil(&canonical);
        let is_removable = match &disk_info {
            Some(info) => is_macos_removable_disk(info),
            // `diskutil` 不可用时的保守回退：仅当存在 DCIM/PRIVATE 目录才认定为相机卡
            None => dcim_path.is_some(),
        };
        if !is_removable {
            return None;
        }

        let (available_bytes, total_bytes) = disk_space_info(&canonical)
            .map(|(a, t)| (Some(a), Some(t)))
            .unwrap_or((None, None));
        let label = disk_info
            .as_ref()
            .and_then(|d| d.volume_name.clone())
            .or_else(|| {
                vol_root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
            });
        let volume_id = disk_info
            .as_ref()
            .and_then(|d| d.volume_uuid.as_deref())
            .map(|u| format!("uuid:{u}"))
            .or_else(|| vol_fsid.map(|id| format!("fsid:{id:016x}")));
        let is_read_only = disk_info
            .as_ref()
            .and_then(|d| d.read_only)
            .unwrap_or(false)
            || statvfs_is_readonly(&canonical);

        Some(DriveInfo {
            path: canonical.to_string_lossy().into_owned(),
            label,
            dcim_path,
            volume_id,
            is_read_only,
            total_bytes,
            available_bytes,
        })
    }

    pub(super) fn volume_id_of_path(path: &Path) -> Option<String> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(vol_root) = macos_volume_root(&canonical)
            && let Some(uuid) = query_diskutil(&vol_root).and_then(|d| d.volume_uuid)
        {
            return Some(format!("uuid:{uuid}"));
        }
        statvfs_fsid(&canonical).map(|id| format!("fsid:{id:016x}"))
    }

    pub(super) fn drive_of_path(path: &Path) -> Option<DriveInfo> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let vol_root = macos_volume_root(&canonical)?;
        let root_fsid = statvfs_fsid(Path::new("/"));
        inspect_volume(&vol_root, root_fsid)
    }

    pub(super) fn detect_removable_drives() -> Vec<DriveInfo> {
        let Ok(entries) = std::fs::read_dir("/Volumes") else {
            return Vec::new();
        };
        let root_fsid = statvfs_fsid(Path::new("/"));
        let mut drives = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            if let Some(info) = inspect_volume(&entry.path(), root_fsid) {
                drives.push(info);
            }
        }
        drives.sort_by(|a, b| a.path.cmp(&b.path));
        drives
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::DriveInfo;
    use std::path::Path;

    pub(super) fn drive_of_path(_path: &Path) -> Option<DriveInfo> {
        None
    }

    pub(super) fn detect_removable_drives() -> Vec<DriveInfo> {
        Vec::new()
    }

    pub(super) fn is_volume_read_only(_path: &Path) -> bool {
        false
    }

    pub(super) fn volume_id_of_path(_path: &Path) -> Option<String> {
        #[cfg(unix)]
        {
            rustix::fs::statvfs(_path)
                .ok()
                .filter(|st| st.f_fsid != 0)
                .map(|st| format!("fsid:{:016x}", st.f_fsid))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    pub(super) fn disk_space_info(_path: &Path) -> std::io::Result<(u64, u64)> {
        #[cfg(unix)]
        {
            let st = rustix::fs::statvfs(_path)
                .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
            let unit = if st.f_frsize > 0 {
                st.f_frsize
            } else {
                st.f_bsize
            };
            Ok((
                st.f_bavail.saturating_mul(unit),
                st.f_blocks.saturating_mul(unit),
            ))
        }
        #[cfg(not(unix))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "当前平台不支持磁盘空间查询",
            ))
        }
    }
}

// ============================================================================
// Windows 驱动器检测（kernel32 原生 FFI；cfg(windows) 门控）
// ============================================================================

/// 从 Windows 路径文本解析规范大写盘符（支持 `E:\DCIM`、`e:/a.jpg`、`\\?\E:\DCIM`；非盘符返回 None）。
#[cfg(any(windows, test))]
fn parse_windows_drive_letter(text: &str) -> Option<char> {
    let trimmed = text.strip_prefix(r"\\?\").unwrap_or(text);
    let mut chars = trimmed.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_alphabetic() || chars.next()? != ':' {
        return None;
    }
    Some(letter.to_ascii_uppercase())
}

/// 根目录是否存在直接子目录 `DCIM`（大小写不敏感；固定盘回退判定不单独匹配 `PRIVATE`，避免误伤普通数据盘）。
#[cfg(any(windows, test))]
fn has_direct_dcim_dir(root: &Path) -> bool {
    for candidate in ["DCIM", "dcim", "Dcim"] {
        if root.join(candidate).is_dir() {
            return true;
        }
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().eq_ignore_ascii_case("dcim") && entry.path().is_dir() {
                return true;
            }
        }
    }
    false
}

/// 判定非系统固定盘根是否像相机存储卡（用于兼容 Windows 上被读卡器上报为 `DRIVE_FIXED` 的 SD/CFexpress 卡）。
/// 允许存在 Windows 自动生成的 `$Recycle.Bin` / `System Volume Information`，仅排除系统盘与常见操作系统目录。
#[cfg(any(windows, test))]
fn looks_like_camera_card_root(root: &Path, is_system_drive: bool) -> bool {
    if is_system_drive {
        return false;
    }
    const OS_MARKERS: [&str; 5] = [
        "Windows",
        "Users",
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
    ];
    if OS_MARKERS.iter().any(|marker| root.join(marker).exists()) {
        return false;
    }
    has_direct_dcim_dir(root)
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;

    use super::{
        DriveInfo, find_dcim_path, looks_like_camera_card_root, parse_windows_drive_letter,
    };

    /// DRIVE_REMOVABLE（winbase.h：可移动介质，如软驱/读卡器/U 盘）
    const DRIVE_REMOVABLE: u32 = 2;
    /// DRIVE_FIXED（winbase.h：固定盘；少数 USB 读卡器会被系统上报为固定盘）
    const DRIVE_FIXED: u32 = 3;
    /// FILE_READ_ONLY_VOLUME（卷只读标志位）
    const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;
    /// SEM_FAILCRITICALERRORS：探测空读卡器槽位时不弹出系统「请插入磁盘」模态弹窗
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    /// 卷标缓冲长度（MAX_PATH + 1，Windows 惯例）
    const MAX_VOLUME_NAME: u32 = 261;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        /// 返回 A: 到 Z: 的位掩码（bit 0 = A:）
        fn GetLogicalDrives() -> u32;
        /// 返回驱动器类型（DRIVE_REMOVABLE = 2）
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        /// 临时抑制当前线程的「无介质」关键错误模态框（Windows 7+）
        fn SetThreadErrorMode(dw_new_mode: u32, lp_old_mode: *mut u32) -> i32;
        /// 读取卷标 / 序列号 / 文件系统标志
        #[allow(non_snake_case)]
        fn GetVolumeInformationW(
            lp_root_path_name: *const u16,
            lp_volume_name_buffer: *mut u16,
            n_volume_name_size: u32,
            lp_volume_serial_number: *mut u32,
            lp_maximum_component_length: *mut u32,
            lp_file_system_flags: *mut u32,
            lp_file_system_name_buffer: *mut u16,
            n_file_system_name_size: u32,
        ) -> i32;
    }

    struct SuppressMediaDialogGuard {
        prev_mode: u32,
        active: bool,
    }

    impl SuppressMediaDialogGuard {
        fn enter() -> Self {
            let mut prev_mode = 0u32;
            let ok = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut prev_mode) };
            Self {
                prev_mode,
                active: ok != 0,
            }
        }
    }

    impl Drop for SuppressMediaDialogGuard {
        fn drop(&mut self) {
            if self.active {
                let mut _ignored = 0u32;
                unsafe {
                    SetThreadErrorMode(self.prev_mode, &mut _ignored);
                }
            }
        }
    }

    /// 路径 → 规范大写盘符根宽字符串（`e:\DCIM\a.jpg` → `E:\` + NUL）；相对路径先基于 cwd 补全。
    fn drive_root(path: &Path) -> Option<Vec<u16>> {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|c| c.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        let text = abs.to_string_lossy();
        let letter = parse_windows_drive_letter(&text)?;
        Some(
            format!("{letter}:\\")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect(),
        )
    }

    /// 读取 `(卷标, 卷序列号, 是否只读卷)`。
    fn volume_meta(root: &[u16]) -> (Option<String>, Option<String>, bool) {
        let _guard = SuppressMediaDialogGuard::enter();
        let mut buf = vec![0u16; MAX_VOLUME_NAME as usize];
        let mut serial: u32 = 0;
        let mut flags: u32 = 0;
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut serial,
                std::ptr::null_mut(),
                &mut flags,
                std::ptr::null_mut(),
                0,
            )
        };
        if ok == 0 {
            return (None, None, false);
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let label = OsString::from_wide(&buf[..len])
            .to_string_lossy()
            .trim()
            .to_string();
        let label = if label.is_empty() { None } else { Some(label) };
        let vol_id = if serial != 0 {
            Some(format!("win-vol:{serial:08X}"))
        } else {
            None
        };
        let is_ro = (flags & FILE_READ_ONLY_VOLUME) != 0;
        (label, vol_id, is_ro)
    }

    pub(super) fn disk_space_info(path: &Path) -> std::io::Result<(u64, u64)> {
        let _guard = SuppressMediaDialogGuard::enter();
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_available: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut _total_free: u64 = 0;
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_available,
                &mut total_bytes,
                &mut _total_free,
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok((free_available, total_bytes))
        }
    }

    pub(super) fn volume_id_of_path(path: &Path) -> Option<String> {
        let root = drive_root(path)?;
        volume_meta(&root).1
    }

    pub(super) fn is_volume_read_only(path: &Path) -> bool {
        let Some(root) = drive_root(path) else {
            return false;
        };
        volume_meta(&root).2
    }

    fn build_drive_info(root: &[u16]) -> DriveInfo {
        let path_str = String::from_utf16_lossy(&root[..root.len() - 1]);
        let (label, volume_id, is_read_only) = volume_meta(root);
        let root_path = Path::new(&path_str);
        let (available_bytes, total_bytes) = disk_space_info(root_path)
            .map(|(a, t)| (Some(a), Some(t)))
            .unwrap_or((None, None));
        let dcim_path = find_dcim_path(root_path);
        DriveInfo {
            path: path_str,
            label,
            dcim_path,
            volume_id,
            is_read_only,
            total_bytes,
            available_bytes,
        }
    }

    fn windows_system_drive_letter() -> char {
        std::env::var("SystemDrive")
            .ok()
            .and_then(|v| parse_windows_drive_letter(&v))
            .unwrap_or('C')
    }

    fn is_fixed_camera_card_root(root: &[u16]) -> bool {
        let len = root.iter().position(|&c| c == 0).unwrap_or(root.len());
        let path_str = String::from_utf16_lossy(&root[..len]);
        let Some(letter) = parse_windows_drive_letter(&path_str) else {
            return false;
        };
        let is_system_drive = letter == windows_system_drive_letter();
        looks_like_camera_card_root(Path::new(&path_str), is_system_drive)
    }

    pub(super) fn drive_of_path(path: &Path) -> Option<DriveInfo> {
        let root = drive_root(path)?;
        let dtype = unsafe { GetDriveTypeW(root.as_ptr()) };
        if dtype == DRIVE_REMOVABLE || (dtype == DRIVE_FIXED && is_fixed_camera_card_root(&root)) {
            Some(build_drive_info(&root))
        } else {
            None
        }
    }

    /// 枚举可移动驱动器（GetLogicalDrives + GetDriveTypeW + GetVolumeInformationW；跳过未插卡空槽位，并兼容上报为 DRIVE_FIXED 的相机卡读卡器）
    pub(super) fn detect_removable_drives() -> Vec<DriveInfo> {
        let _guard = SuppressMediaDialogGuard::enter();
        let mut drives = Vec::new();
        let mask = unsafe { GetLogicalDrives() };
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = char::from(b'A' + i as u8);
            let root: Vec<u16> = format!("{letter}:\\")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let dtype = unsafe { GetDriveTypeW(root.as_ptr()) };
            if dtype != DRIVE_REMOVABLE
                && !(dtype == DRIVE_FIXED && is_fixed_camera_card_root(&root))
            {
                continue;
            }
            let info = build_drive_info(&root);
            // 多合一读卡器空槽位会分配盘符但无卷信息且容量不可读，跳过以免污染来源导航
            if info.total_bytes.is_none() && info.volume_id.is_none() && info.label.is_none() {
                continue;
            }
            drives.push(info);
        }
        drives
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 形状断言；无可移动盘时为空的合法结果 ──

    #[test]
    fn test_detect_removable_drives_shape() {
        let drives = detect_removable_drives();
        for d in &drives {
            assert!(!d.path.is_empty(), "根路径不应为空");
            #[cfg(windows)]
            assert!(d.path.ends_with(":\\"), "Windows 根路径应为盘符根: {d:?}");
            #[cfg(target_os = "linux")]
            assert!(d.path.starts_with('/'), "Linux 根路径应为挂载点: {d:?}");
            #[cfg(target_os = "macos")]
            assert!(
                d.path.starts_with("/Volumes/"),
                "macOS 根路径应位于 /Volumes/: {d:?}"
            );
            if let Some(label) = &d.label {
                assert!(!label.is_empty());
            }
        }
    }

    #[test]
    fn test_parse_proc_mounts_basic_and_escape() {
        let content = "/dev/sda1 / ext4 rw 0 0\n\
                       /dev/sdb1 /run/media/user/CANON\\040EOS exfat rw,nosuid 0 0\n\
                       tmpfs /run/user/1000 tmpfs rw 0 0\n\
                       /dev/mmcblk0p1 /media/user/SD128 vfat rw 0 0\n";
        let mounts = parse_proc_mounts(content);
        assert_eq!(mounts.len(), 4);
        assert_eq!(mounts[0], ("/dev/sda1".to_string(), "/".to_string()));
        // \040 转义还原为空格
        assert_eq!(mounts[1].1, "/run/media/user/CANON EOS");
        assert_eq!(mounts[3].0, "/dev/mmcblk0p1");
    }

    #[test]
    fn test_is_removable_mount_point_prefixes() {
        assert!(is_removable_mount_point("/run/media/user/CANON"));
        assert!(is_removable_mount_point("/media/user/SD128"));
        assert!(is_removable_mount_point("/mnt/sdcard"));
        // 前缀目录本身与常规系统挂载点不算
        assert!(!is_removable_mount_point("/mnt"));
        assert!(!is_removable_mount_point("/mnt/"));
        assert!(!is_removable_mount_point("/"));
        assert!(!is_removable_mount_point("/home/user/photos"));
        assert!(!is_removable_mount_point("/boot/efi"));
    }

    #[test]
    fn test_block_device_name_filter() {
        assert_eq!(block_device_name("/dev/sdb1"), Some("sdb1"));
        assert_eq!(block_device_name("/dev/mmcblk0p1"), Some("mmcblk0p1"));
        // 嵌套路径（mapper/dm）与非 /dev 前缀不直接对应 /sys/class/block 节点
        assert_eq!(block_device_name("/dev/mapper/luks-1"), None);
        assert_eq!(block_device_name("tmpfs"), None);
        assert_eq!(block_device_name("/dev/"), None);
    }

    #[test]
    fn test_block_disk_name_partition_suffix() {
        assert_eq!(block_disk_name("sdb1"), "sdb");
        assert_eq!(block_disk_name("sda"), "sda"); // 无分区后缀不动
        assert_eq!(block_disk_name("mmcblk0p1"), "mmcblk0");
        assert_eq!(block_disk_name("nvme0n1p2"), "nvme0n1");
    }

    #[test]
    fn test_is_usb_sysfs_path() {
        // 真实读卡器：sda removable=0，但 sysfs 路径含 usb8
        assert!(is_usb_sysfs_path(Path::new(
            "/sys/devices/pci0000:00/0000:00:08.3/0000:09:00.4/usb8/8-1/8-1.4/8-1.4:1.0/host0/target0:0:0/0:0:0:0/block/sda"
        )));
        // 内置 NVMe：无 usb 组件
        assert!(!is_usb_sysfs_path(Path::new(
            "/sys/devices/pci0000:00/0000:00:01.2/0000:02:00.0/nvme/nvme1/nvme1n1"
        )));
    }

    // ── 路径 → 挂载点（「跳过 RAW」的判据基座）──

    #[test]
    fn test_mount_covers_is_segment_wise() {
        // 整段前缀才覆盖：/mnt/sdcard2 不在 /mnt/sdcard 下（否则会把邻居卡当同一张）
        assert!(mount_covers("/mnt/sdcard", "/mnt/sdcard"));
        assert!(mount_covers("/mnt/sdcard", "/mnt/sdcard/DCIM/a.jpg"));
        assert!(mount_covers("/mnt/sdcard/", "/mnt/sdcard/a.jpg"));
        assert!(!mount_covers("/mnt/sdcard", "/mnt/sdcard2/a.jpg"));
        // 根挂载覆盖全部绝对路径
        assert!(mount_covers("/", "/home/user/photos"));
        assert!(!mount_covers("/home/user", "/home/user2/a.jpg"));
    }

    #[test]
    fn test_covering_mount_picks_longest_prefix() {
        let mounts = parse_proc_mounts(
            "/dev/nvme0n1p2 / ext4 rw 0 0\n\
             /dev/sda1 /mnt ext4 rw 0 0\n\
             /dev/sdb1 /mnt/sdcard exfat rw 0 0\n",
        );
        // 嵌套挂载：取最内层
        let (dev, mount) = covering_mount(&mounts, "/mnt/sdcard/DCIM/100/a.jpg").unwrap();
        assert_eq!((dev.as_str(), mount.as_str()), ("/dev/sdb1", "/mnt/sdcard"));
        // 落在 /mnt 本体上则取 /mnt
        let (dev, mount) = covering_mount(&mounts, "/mnt/other/a.jpg").unwrap();
        assert_eq!((dev.as_str(), mount.as_str()), ("/dev/sda1", "/mnt"));
        // 系统盘路径取 /（不是可移动前缀 → 不会误判）
        let (_, mount) = covering_mount(&mounts, "/home/user/a.jpg").unwrap();
        assert_eq!(mount, "/");

        // 带挂载选项版本同样按最长前缀命中并保留 ro/rw 选项
        let detailed = parse_proc_mounts_detailed(
            "/dev/nvme0n1p2 / ext4 rw 0 0\n\
             /dev/sdb1 /mnt/sdcard exfat ro,nosuid 0 0\n",
        );
        let (dev_d, mount_d, opts_d) =
            covering_mount_detailed(&detailed, "/mnt/sdcard/DCIM/a.jpg").unwrap();
        assert_eq!(
            (dev_d.as_str(), mount_d.as_str()),
            ("/dev/sdb1", "/mnt/sdcard")
        );
        assert!(mount_options_is_readonly(opts_d));
    }

    #[test]
    fn test_override_hook_marks_prefix_removable() {
        let card = PathBuf::from("/tmp/pt-removable-override-test/card");
        set_removable_override(Some(card.clone()), Some("SMOKE-CARD".to_string()));
        let hit = drive_of_path(&card.join("DCIM/a.jpg")).expect("覆盖命中");
        assert_eq!(hit.path, card.to_string_lossy());
        assert_eq!(hit.label.as_deref(), Some("SMOKE-CARD"));
        assert!(is_removable_path(&card));
        // 前缀之外不受影响（真实检测决定；本机 /tmp 不在可移动前缀下）
        assert!(!is_removable_path(Path::new(
            "/tmp/pt-removable-override-test-other"
        )));
        set_removable_override(None, None);
        assert!(!is_removable_path(&card.join("DCIM/a.jpg")));
    }

    #[test]
    fn test_unescape_proc_mount_octal_sequences_and_readonly_options() {
        assert_eq!(
            unescape_proc_mount_field(r"/run/media/u/CANON\040EOS\011TAB\134A\012B"),
            "/run/media/u/CANON EOS\tTAB\\A\nB"
        );
        assert_eq!(
            unescape_proc_mount_field(r"/mnt/plain\999"),
            r"/mnt/plain\999"
        );

        assert!(mount_options_is_readonly("ro,nosuid,nodev"));
        assert!(mount_options_is_readonly("nosuid,ro"));
        assert!(!mount_options_is_readonly("rw,errors=remount-ro"));
    }

    #[test]
    fn test_available_disk_space_walks_up_for_nonexistent_descendant() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("does/not/exist/yet");
        let avail = available_disk_space(&nested).unwrap();
        let (avail2, total) = disk_space_info(&nested).unwrap();
        assert!(avail > 0);
        assert!(total >= avail2);

        // 传入已有文件路径时应上寻到其父目录而非把文件本身交给 statvfs/GetDiskFreeSpaceExW
        let file = tmp.path().join("photo.jpg");
        std::fs::write(&file, b"jpg").unwrap();
        assert_eq!(nearest_existing_ancestor(&file).unwrap(), tmp.path());
        assert!(available_disk_space(&file).unwrap() > 0);
    }

    #[test]
    fn test_find_dcim_path_detects_camera_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(find_dcim_path(tmp.path()), None);
        std::fs::create_dir(tmp.path().join("DCIM")).unwrap();
        assert_eq!(find_dcim_path(tmp.path()), Some(tmp.path().join("DCIM")));
    }

    #[test]
    fn test_macos_volume_root_and_diskutil_parsing() {
        assert_eq!(
            macos_volume_root(Path::new("/Volumes/SONY_CFX/DCIM/100MSDCF/DSC0001.ARW")),
            Some(PathBuf::from("/Volumes/SONY_CFX"))
        );
        assert_eq!(
            macos_volume_root(Path::new("/Volumes/CANON EOS")),
            Some(PathBuf::from("/Volumes/CANON EOS"))
        );
        assert_eq!(macos_volume_root(Path::new("/Volumes")), None);
        assert_eq!(
            macos_volume_root(Path::new("/Volumes/.timemachine/a")),
            None
        );
        assert_eq!(macos_volume_root(Path::new("/Users/alice/Photos")), None);

        // SD 卡 / USB 读卡器（含 Removable Media: Fixed 但 Protocol: USB 的读卡器）
        let sd_card = parse_macos_diskutil_info(
            "   Device Node:               /dev/disk4s1\n\
                Volume Name:               NIKON_Z8\n\
                Volume UUID:               12345678-ABCD-1234-ABCD-1234567890AB\n\
                Protocol:                  USB\n\
                Device Location:           External\n\
                Removable Media:           Fixed\n\
                Read-Only Volume:          No\n\
                Virtual:                   No\n",
        );
        assert_eq!(sd_card.volume_name.as_deref(), Some("NIKON_Z8"));
        assert_eq!(
            sd_card.volume_uuid.as_deref(),
            Some("12345678-ABCD-1234-ABCD-1234567890AB")
        );
        assert_eq!(sd_card.read_only, Some(false));
        assert!(is_macos_removable_disk(&sd_card));

        // 写保护 SD 卡
        let ro_card = parse_macos_diskutil_info(
            "   Volume Name:               SD_LOCKED\n\
                Protocol:                  Secure Digital\n\
                Removable Media:           Removable\n\
                Read-Only Volume:          Yes\n",
        );
        assert_eq!(ro_card.read_only, Some(true));
        assert!(is_macos_removable_disk(&ro_card));

        // 内置 SSD 分区不应判为可移动
        let internal_ssd = parse_macos_diskutil_info(
            "   Volume Name:               Data\n\
                Protocol:                  Apple Fabric\n\
                Device Location:           Internal\n\
                Removable Media:           Fixed\n\
                Virtual:                   No\n",
        );
        assert!(!is_macos_removable_disk(&internal_ssd));

        // DMG 虚拟磁盘镜像不应判为物理相机卡
        let dmg = parse_macos_diskutil_info(
            "   Volume Name:               Nest Desktop 0.1.4\n\
                Protocol:                  Disk Image\n\
                Device Location:           External\n\
                Removable Media:           Removable\n\
                Virtual:                   Yes\n",
        );
        assert!(!is_macos_removable_disk(&dmg));
    }

    #[test]
    fn test_parse_windows_drive_letter_variants() {
        assert_eq!(parse_windows_drive_letter(r"E:\DCIM\100CANON"), Some('E'));
        assert_eq!(parse_windows_drive_letter(r"e:\dcim"), Some('E'));
        assert_eq!(parse_windows_drive_letter(r"\\?\f:\PRIVATE"), Some('F'));
        assert_eq!(parse_windows_drive_letter("/mnt/sdcard"), None);
        assert_eq!(parse_windows_drive_letter(r"\\server\share\photos"), None);
    }

    #[test]
    fn test_looks_like_camera_card_root_accepts_dcim_on_non_system_root() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("DCIM")).unwrap();
        std::fs::create_dir_all(dir.path().join("System Volume Information")).unwrap();
        std::fs::create_dir_all(dir.path().join("$Recycle.Bin")).unwrap();
        assert!(looks_like_camera_card_root(dir.path(), false));
    }

    #[test]
    fn test_looks_like_camera_card_root_rejects_system_drive_and_os_markers() {
        let sys_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(sys_dir.path().join("DCIM")).unwrap();
        assert!(!looks_like_camera_card_root(sys_dir.path(), true));

        for marker in ["Users", "Windows", "Program Files"] {
            let os_dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(os_dir.path().join("DCIM")).unwrap();
            std::fs::create_dir_all(os_dir.path().join(marker)).unwrap();
            assert!(
                !looks_like_camera_card_root(os_dir.path(), false),
                "含 {marker} 目录的磁盘不应误判为相机卡"
            );
        }

        let private_only = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(private_only.path().join("PRIVATE")).unwrap();
        assert!(!looks_like_camera_card_root(private_only.path(), false));
    }
}
