//! 批量操作撤销日志（单槽：只记最近一次批量操作的逆操作）。
//!
//! 覆盖移动/复制/重命名的逆操作（删除走回收站，不在撤销范围）：
//! - 移动 A→B 的逆 = 把 B 移回 A
//! - 重命名 A→B 的逆 = 改回原名
//! - 复制 A→B 的逆 = 删除副本 B（仅当副本仍存在且源文件也仍在，否则跳过并报告）
//!
//! 全同步；错误处理复用 [`crate::ops::OpError`]（thiserror）。
//! 日志仅存内存（重启失效可接受），由 `photo-ui` 的 `AppState` 持有。

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use thiserror::Error;

use photo_domain::{AdjustParams, Recognition, XmpMetadata};

use crate::folder_db::{FolderDb, FolderPhotoSnapshot};
use crate::global_db::{GlobalDb, GlobalPhotoSnapshot};
use crate::ops::OpError;

/// 单张被移入回收站照片的双库完整元数据墓碑快照（`FolderDb` 8 表 + `GlobalDb` 4 表）。
///
/// 即使删除后立即触发 `sync_with_scan` 将 SQLite 行物理清理，按 `Ctrl+Z` 从回收站恢复文件时
/// 仍可将识别结论、三层核验改派、观鸟记录绑定、星级旗标、关键词、裁切与调色参数原样写回双库。
#[derive(Debug, Clone, Default)]
pub struct PhotoTombstoneSnapshot {
    pub folder: Option<FolderPhotoSnapshot>,
    pub global_entries: Vec<(String, String, GlobalPhotoSnapshot)>,
}

impl PhotoTombstoneSnapshot {
    pub fn is_empty(&self) -> bool {
        self.folder.as_ref().is_none_or(|f| f.is_empty())
            && self
                .global_entries
                .iter()
                .all(|(_, _, snap)| snap.is_empty())
    }
}

/// 回收站条目的最小快照（撤销删除用）。
///
/// 只保留恢复所需字段，**不直接存 `trash::TrashItem`**：后者依赖 trash crate 的
/// 平台模块（`os_limited` 仅 Linux freedesktop / Windows 存在），存进跨平台的
/// `UndoOp` 会让 macOS 构建编不过。恢复时再回填成 `TrashItem`。
#[derive(Debug, Clone)]
pub struct TrashedItem {
    /// 平台相关标识：Linux 为 .trashinfo 绝对路径，Windows 为 shell 显示名
    pub id: OsString,
    /// 原文件名
    pub name: OsString,
    /// 原父目录（Linux 上为 canonicalize 之后的路径）
    pub original_parent: PathBuf,
    /// 删除时刻（Unix 秒）
    pub time_deleted: i64,
    /// 删除前导出的双库完整元数据墓碑快照（恢复文件时自动回写双库）
    pub tombstone: Option<Box<PhotoTombstoneSnapshot>>,
}

impl PartialEq for TrashedItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.original_parent == other.original_parent
            && self.time_deleted == other.time_deleted
    }
}

impl Eq for TrashedItem {}

/// 本平台是否支持通过系统回收站 API 定位/恢复条目（Linux freedesktop / Windows）
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
))]
const CAN_RESTORE_FROM_TRASH: bool = true;
#[cfg(not(any(
    target_os = "windows",
    all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    )
)))]
const CAN_RESTORE_FROM_TRASH: bool = false;

/// 单条逆向操作（文件粒度；from/to 均为完整路径）。
///
/// 注意：Adjust 带浮点参数，所以整体只派生 PartialEq（不再有 Eq）。
#[derive(Debug, Clone, PartialEq)]
pub enum UndoOp {
    /// 移动：from → to（逆操作 = 把 to 移回 from）
    Move { from: PathBuf, to: PathBuf },
    /// 重命名：from → to（逆操作 = 把 to 改回 from）
    Rename { from: PathBuf, to: PathBuf },
    /// 复制：from → to（逆操作 = 删除副本 to）
    Copy { from: PathBuf, to: PathBuf },
    /// 删除：移到回收站（逆操作 = 从回收站恢复到 original）
    Trash {
        /// 原路径
        original: PathBuf,
        /// 回收站条目（恢复用）
        item: TrashedItem,
    },
    /// 调整参数（逆操作 = 把 before 写回 folder_db 的这一行）。
    /// 一条记录一张图：与文件类 op 一样「一条 op 一个结果」，撤销报告才能逐张说清成败。
    Adjust {
        /// folder_db 的相对路径键（分隔符统一为 /）
        rel_path: String,
        /// 记录时的旧参数（撤销要写回的值）
        before: AdjustParams,
        /// 本次写入的新参数（报告口径用；撤销本身不用）
        after: AdjustParams,
    },
    /// 物种识别校核记录（逆操作 = 把 before 写回 folder_db，或 before=None 时删除该行）。
    Recognition {
        /// folder_db 的相对路径键（分隔符统一为 /）
        rel_path: String,
        /// 变更前的识别记录（None = 变更前尚无记录，撤销时删行）
        before: Option<Recognition>,
        /// 变更后的识别记录（报告口径/诊断用；撤销本身只恢复 before）
        after: Option<Recognition>,
    },
    /// 批量标记（评分 / 色标 / 旗标，如 AI 智能初筛）：逆操作 = 把 before 写回 folder_db.xmp_meta
    XmpMeta {
        /// 目标照片完整路径（与 `FolderDb::put_xmp` 同键口径）
        path: PathBuf,
        /// 变更前的标记（撤销时写回）
        before: XmpMetadata,
        /// 变更后的标记（报告口径/诊断用）
        after: XmpMetadata,
    },
}

impl UndoOp {
    /// 撤销时操作的目标路径（副本/移动后的位置；删除 = 要恢复回的原路径）。
    /// Adjust / Recognition / XmpMeta 在 folder_db 里、不是文件路径 → None。
    pub fn target(&self) -> Option<&Path> {
        match self {
            UndoOp::Move { to, .. } | UndoOp::Rename { to, .. } | UndoOp::Copy { to, .. } => {
                Some(to)
            }
            UndoOp::Trash { original, .. } => Some(original),
            UndoOp::Adjust { .. } | UndoOp::Recognition { .. } | UndoOp::XmpMeta { .. } => None,
        }
    }

    /// 撤销时应恢复的源路径（Adjust / Recognition / XmpMeta → None，见上）
    pub fn origin(&self) -> Option<&Path> {
        match self {
            UndoOp::Move { from, .. } | UndoOp::Rename { from, .. } | UndoOp::Copy { from, .. } => {
                Some(from)
            }
            UndoOp::Trash { original, .. } => Some(original),
            UndoOp::Adjust { .. } | UndoOp::Recognition { .. } | UndoOp::XmpMeta { .. } => None,
        }
    }
}

/// 单条撤销的结果（path 用于前端报告「跳过/失败的是哪个文件」）
#[derive(Debug)]
pub struct UndoOutcome {
    pub op: UndoOp,
    pub result: Result<(), UndoError>,
}

/// 撤销失败/跳过原因
#[derive(Error, Debug)]
pub enum UndoError {
    /// 条件不满足而跳过（不算错误，前端按「跳过」展示原因）
    #[error("跳过：{0}")]
    Skipped(String),
    /// 执行失败（IO 等，复用 ops 错误）
    #[error(transparent)]
    Failed(#[from] OpError),
}

/// 记录时目标文件的轻量身份。只读元数据，不在 UI 日志记录路径上扫描大图字节。
/// Unix 同时比较 dev/inode/ctime；Windows 额外记录卷序列号与文件索引（抵御 NTFS 时间戳隧道复用）；
/// 其他平台比较创建时间、mtime、大小与文件类型。
/// 这是误操作保护，不是对抗恶意篡改的内容校验，也不消除检查与执行之间的外部竞态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileStamp {
    size: u64,
    modified: std::time::SystemTime,
    created: Option<std::time::SystemTime>,
    symlink: bool,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(windows)]
    volume_serial: Option<u32>,
    #[cfg(windows)]
    file_index: Option<u64>,
}

#[cfg(windows)]
fn windows_file_identity_from_raw_handle(handle: *mut core::ffi::c_void) -> Option<(u32, u64)> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if ok != 0 {
        let index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some((info.dwVolumeSerialNumber, index))
    } else {
        None
    }
}

#[cfg(windows)]
fn windows_file_identity_for_path(path: &Path, follow_symlink: bool) -> Option<(u32, u64)> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return None;
    }
    wide.push(0);
    let flags = if follow_symlink {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    let invalid = -1isize as *mut core::ffi::c_void;
    if raw.is_null() || raw == invalid {
        return None;
    }
    // SAFETY: `raw` is a newly created valid Win32 handle returned by `CreateFileW`.
    let owned = unsafe { OwnedHandle::from_raw_handle(raw) };
    windows_file_identity_from_raw_handle(owned.as_raw_handle())
}

impl FileStamp {
    pub(crate) fn read(path: &Path) -> std::io::Result<Self> {
        #[allow(unused_mut)]
        let mut stamp = Self::from_metadata(&std::fs::symlink_metadata(path)?)?;
        #[cfg(windows)]
        if let Some((vol, idx)) = windows_file_identity_for_path(path, false) {
            stamp.volume_serial = Some(vol);
            stamp.file_index = Some(idx);
        }
        Ok(stamp)
    }

    pub(crate) fn read_source(path: &Path) -> std::io::Result<Self> {
        // Copy 读取的是链接指向的照片，源身份也必须跟随链接。
        #[allow(unused_mut)]
        let mut stamp = Self::from_metadata(&std::fs::metadata(path)?)?;
        #[cfg(windows)]
        if let Some((vol, idx)) = windows_file_identity_for_path(path, true) {
            stamp.volume_serial = Some(vol);
            stamp.file_index = Some(idx);
        }
        Ok(stamp)
    }

    pub(crate) fn from_file(file: &std::fs::File) -> std::io::Result<Self> {
        #[allow(unused_mut)]
        let mut stamp = Self::from_metadata(&file.metadata()?)?;
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle as _;
            if let Some((vol, idx)) = windows_file_identity_from_raw_handle(file.as_raw_handle()) {
                stamp.volume_serial = Some(vol);
                stamp.file_index = Some(idx);
            }
        }
        Ok(stamp)
    }

    pub(crate) fn from_metadata(metadata: &std::fs::Metadata) -> std::io::Result<Self> {
        if !metadata.is_file() && !metadata.file_type().is_symlink() {
            return Err(std::io::Error::new(
                ErrorKind::InvalidInput,
                "撤销目标不是照片文件或链接",
            ));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
            symlink: metadata.file_type().is_symlink(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(windows)]
            volume_serial: None,
            #[cfg(windows)]
            file_index: None,
        })
    }
}

#[derive(Debug)]
struct JournalEntry {
    op: UndoOp,
    // None = 非文件操作；Err = 记录时无法确定身份，撤销时必须保守跳过。
    expected: Option<Result<FileStamp, String>>,
    expected_source: Option<Result<FileStamp, String>>,
}

/// 携带身份快照的撤销批次；取走日志后快照也不会丢失。
/// 内容不公开，调用方只能消费本批次，不能把身份检查绕回裸 UndoOp 列表。
#[derive(Debug, Default)]
pub struct UndoBatch {
    entries: Vec<JournalEntry>,
}

impl UndoBatch {
    /// 逐条执行逆操作：目标被编辑、替换或记录时不可读均跳过，其余条目继续执行。
    pub fn undo(self, db: Option<&FolderDb>) -> Vec<UndoOutcome> {
        self.undo_with_dbs(db, None)
    }

    /// 带 `FolderDb` + `GlobalDb` 的双库联动撤销：
    /// - `Rename` / `Move` 还原磁盘文件的同时回滚双库全表路径键；
    /// - `Copy` 删除副本的同时清理副本在双库中的记录；
    /// - `Trash` 从系统回收站还原文件后，若携带 `tombstone` 墓碑快照则一并回写恢复 `FolderDb` 与 `GlobalDb`。
    pub fn undo_with_dbs(
        self,
        db: Option<&FolderDb>,
        global_db: Option<&GlobalDb>,
    ) -> Vec<UndoOutcome> {
        #[cfg(unix)]
        let mut touched = std::collections::HashSet::new();
        #[cfg(not(unix))]
        let touched = std::collections::HashSet::new();
        // 严格预检整批，不能因后续允许自身 ctime 更新而放过撤销前的外部修改。
        let preflight: Vec<_> = self
            .entries
            .iter()
            .map(|entry| {
                verify_stamp(&entry.expected, entry.op.target(), "目标", &touched).and_then(|()| {
                    verify_stamp(
                        &entry.expected_source,
                        entry.op.origin(),
                        "源文件",
                        &touched,
                    )
                })
            })
            .collect();
        self.entries
            .into_iter()
            .zip(preflight)
            .map(|(entry, preflight)| {
                let result = preflight
                    .and_then(|()| {
                        verify_stamp(&entry.expected, entry.op.target(), "目标", &touched)
                    })
                    .and_then(|()| {
                        verify_stamp(
                            &entry.expected_source,
                            entry.op.origin(),
                            "源文件",
                            &touched,
                        )
                    })
                    .and_then(|()| undo_one_with_dbs(&entry.op, db, global_db));
                #[cfg(unix)]
                if result.is_ok() {
                    if let Some(Ok(stamp)) = &entry.expected {
                        // rename/unlink 会更新共享 inode 的 ctime；同批硬链接不能因此被误判。
                        touched.insert((stamp.device, stamp.inode));
                    }
                }
                UndoOutcome {
                    op: entry.op,
                    result,
                }
            })
            .collect()
    }
}

fn verify_stamp(
    expected: &Option<Result<FileStamp, String>>,
    path: Option<&Path>,
    label: &str,
    _touched: &std::collections::HashSet<(u64, u64)>,
) -> Result<(), UndoError> {
    if expected.is_some()
        && label == "源文件"
        && path.is_some_and(|path| {
            std::fs::metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
        })
    {
        return Err(UndoError::Skipped("源文件已不存在，保留副本".into()));
    }
    match expected {
        None => Ok(()),
        Some(Err(reason)) => Err(UndoError::Skipped(format!(
            "记录时无法确认{label}身份：{reason}"
        ))),
        Some(Ok(expected)) => {
            let path = path.expect("受保护的文件撤销必有路径");
            let current = if label == "源文件" {
                FileStamp::read_source(path)
            } else {
                FileStamp::read(path)
            };
            match current {
                Ok(current) if stamp_agrees(&current, expected, _touched) => Ok(()),
                Ok(_) => Err(UndoError::Skipped(format!(
                    "{label}已被编辑或替换，保留文件：{}",
                    path.display()
                ))),
                Err(error) => Err(UndoError::Skipped(format!(
                    "无法确认{label} {}：{error}",
                    path.display()
                ))),
            }
        }
    }
}

fn stamp_agrees(
    current: &FileStamp,
    expected: &FileStamp,
    _touched: &std::collections::HashSet<(u64, u64)>,
) -> bool {
    if current == expected {
        return true;
    }
    #[cfg(unix)]
    if _touched.contains(&(expected.device, expected.inode)) {
        // 只允许本批次操作导致的 ctime 变化，大小/mtime/创建时间/类型/dev/inode 仍须一致。
        let mut after_own_operation = expected.clone();
        after_own_operation.changed = current.changed;
        return current == &after_own_operation;
    }
    false
}

/// 批量操作日志：只存最近一批，记录时绑定移动/重命名目标和复制副本、源文件的身份。
#[derive(Debug, Default)]
pub struct OpJournal {
    batch: UndoBatch,
}

impl OpJournal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_pending(&self) -> bool {
        !self.batch.entries.is_empty()
    }

    /// 覆盖上一批；绑定记录时的目标，绝不在撤销时临时认领后来出现的同名文件。
    pub fn record(&mut self, ops: Vec<UndoOp>) {
        self.batch.entries = ops
            .into_iter()
            .map(|op| {
                let expected = match &op {
                    UndoOp::Copy { to, .. }
                    | UndoOp::Move { to, .. }
                    | UndoOp::Rename { to, .. } => {
                        Some(FileStamp::read(to).map_err(|e| e.to_string()))
                    }
                    _ => None,
                };
                let expected_source = match &op {
                    UndoOp::Copy { from, .. } => {
                        Some(FileStamp::read_source(from).map_err(|e| e.to_string()))
                    }
                    _ => None,
                };
                JournalEntry {
                    op,
                    expected,
                    expected_source,
                }
            })
            .collect();
    }

    pub fn clear(&mut self) {
        self.batch.entries.clear();
    }

    /// 取走整批（包括身份），清空日志；可以安全传进后台任务执行。
    pub fn take(&mut self) -> UndoBatch {
        std::mem::take(&mut self.batch)
    }

    pub fn undo_last(&mut self) -> Vec<UndoOutcome> {
        self.take().undo(None)
    }

    pub fn undo_last_with_db(&mut self, db: Option<&FolderDb>) -> Vec<UndoOutcome> {
        self.take().undo(db)
    }

    pub fn undo_last_with_dbs(
        &mut self,
        db: Option<&FolderDb>,
        global_db: Option<&GlobalDb>,
    ) -> Vec<UndoOutcome> {
        self.take().undo_with_dbs(db, global_db)
    }
}

/// 低层机械撤销，不包含记录时的身份快照；产品入口必须通过 OpJournal / UndoBatch。
/// 执行一批逆操作，逐条返回结果（跳过/失败不中止后续条目）。
/// 不带数据库：Adjust 会被判为「跳过」（调用方应改用 undo_ops_with_db）。
pub fn undo_ops(ops: &[UndoOp]) -> Vec<UndoOutcome> {
    undo_ops_with_dbs(ops, None, None)
}

/// 带文件夹数据库的撤销：Adjust 把 before 写回对应行。
pub fn undo_ops_with_db(ops: &[UndoOp], db: Option<&FolderDb>) -> Vec<UndoOutcome> {
    undo_ops_with_dbs(ops, db, None)
}

/// 带双库（`FolderDb` + `GlobalDb`）的机械撤销。
pub fn undo_ops_with_dbs(
    ops: &[UndoOp],
    db: Option<&FolderDb>,
    global_db: Option<&GlobalDb>,
) -> Vec<UndoOutcome> {
    ops.iter()
        .map(|op| UndoOutcome {
            op: op.clone(),
            result: undo_one_with_dbs(op, db, global_db),
        })
        .collect()
}

fn undo_one_with_dbs(
    op: &UndoOp,
    db: Option<&FolderDb>,
    global_db: Option<&GlobalDb>,
) -> Result<(), UndoError> {
    match op {
        UndoOp::Move { from, to } | UndoOp::Rename { from, to } => {
            // 逆操作前提：目标存在、原位置未被占用（防覆盖已有文件造成数据丢失）
            if !to.exists() {
                return Err(UndoError::Skipped(format!("文件不存在: {}", to.display())));
            }
            if from.exists() {
                return Err(UndoError::Skipped(format!(
                    "原位置已有文件，为避免覆盖跳过: {}",
                    from.display()
                )));
            }
            if matches!(op, UndoOp::Move { .. }) {
                // 移动：与 ops::move_capture 一致，跨设备（EXDEV）走 copy + delete 回退
                move_file(to, from)?;
                crate::ops::sync_moved_file_dbs(to, from, None, db, global_db);
            } else {
                // 重命名：同目录改名，普通 rename 即可
                crate::ops::rename_file_to(to, from)?;
                crate::ops::sync_renamed_file_dbs(to, from, db, global_db);
            }
            Ok(())
        }
        UndoOp::Copy { from, to } => {
            if from == to || crate::ops::is_same_file_path(from, to) {
                return Err(UndoError::Skipped(
                    "源文件与副本同路径，拒绝删除原件".into(),
                ));
            }
            // 副本必须仍存在；源文件也必须仍在（源已删 → 保留副本，跳过）
            if !to.exists() {
                return Err(UndoError::Skipped(format!("副本不存在: {}", to.display())));
            }
            if !from.exists() {
                return Err(UndoError::Skipped(format!(
                    "源文件已不存在，保留副本: {}",
                    to.display()
                )));
            }
            std::fs::remove_file(to).map_err(OpError::from)?;
            crate::ops::purge_deleted_photo_dbs(to, db, global_db);
            Ok(())
        }
        UndoOp::Trash { original, item } => {
            // 原位置被占用时报错跳过，避免恢复过程覆盖新文件（与 Move/Rename 同口径）
            if original.exists() {
                return Err(UndoError::Skipped(format!(
                    "原位置已有文件，为避免覆盖跳过: {}",
                    original.display()
                )));
            }
            restore_from_trash(item)?;
            if let Some(tombstone) = item.tombstone.as_deref() {
                crate::ops::restore_photo_tombstone(original, tombstone, db, global_db);
            }
            Ok(())
        }
        UndoOp::Adjust {
            rel_path, before, ..
        } => {
            let Some(db) = db else {
                return Err(UndoError::Skipped(
                    "调整参数撤销需要文件夹数据库（应由 UI 层带库调用）".into(),
                ));
            };
            db.put_adjustments(rel_path, before)
                .map_err(|e| UndoError::Skipped(format!("写回调整参数失败 {rel_path}: {e}")))
        }
        UndoOp::Recognition {
            rel_path, before, ..
        } => {
            let Some(db) = db else {
                return Err(UndoError::Skipped(
                    "识别记录撤销需要文件夹数据库（应由 UI 层带库调用）".into(),
                ));
            };
            match before {
                Some(rec) => db
                    .upsert_recognition(rel_path, rec)
                    .map_err(|e| UndoError::Skipped(format!("写回识别记录失败 {rel_path}: {e}"))),
                None => db
                    .delete_recognitions(std::slice::from_ref(rel_path))
                    .map_err(|e| UndoError::Skipped(format!("删除识别记录失败 {rel_path}: {e}"))),
            }
        }
        UndoOp::XmpMeta { path, before, .. } => {
            let Some(db) = db else {
                return Err(UndoError::Skipped(
                    "标记撤销需要文件夹数据库（应由 UI 层带库调用）".into(),
                ));
            };
            db.put_xmp(path, before)
                .map_err(|e| UndoError::Skipped(format!("写回标记失败 {}: {e}", path.display())))
        }
    }
}

/// 从系统回收站恢复一个条目（Linux freedesktop / Windows）。
/// 平台不支持、条目已不在回收站 → 报可读原因，不算崩溃。
fn restore_from_trash(item: &TrashedItem) -> Result<(), UndoError> {
    if !CAN_RESTORE_FROM_TRASH {
        return Err(UndoError::Skipped(
            "当前平台不支持从回收站恢复，请在系统回收站里手动还原".into(),
        ));
    }
    #[cfg(any(
        target_os = "windows",
        all(
            unix,
            not(any(target_os = "macos", target_os = "ios", target_os = "android"))
        )
    ))]
    {
        let trash_item = trash::TrashItem {
            id: item.id.clone(),
            name: item.name.clone(),
            original_parent: item.original_parent.clone(),
            time_deleted: item.time_deleted,
        };
        trash::os_limited::restore_all([trash_item])
            .map_err(|e| UndoError::Failed(OpError::Trash(e)))
    }
    #[cfg(not(any(
        target_os = "windows",
        all(
            unix,
            not(any(target_os = "macos", target_os = "ios", target_os = "android"))
        )
    )))]
    {
        let _ = item;
        Err(UndoError::Skipped("当前平台不支持从回收站恢复".into()))
    }
}

/// 移动文件：优先 rename，跨文件系统（EXDEV）回退 copy + 删除源（对齐 ops::move_capture）
fn move_file(src: &Path, dest: &Path) -> Result<(), OpError> {
    crate::ops::move_file_to(src, dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// 调整参数撤销：把 before 写回 folder_db 的对应行（带库调用才有效）
    #[test]
    fn test_undo_adjust_writes_before_params_back() {
        let tmp = TempDir::new().unwrap();
        let db = crate::folder_db::FolderDb::open_in_dir(tmp.path()).unwrap();
        let before = AdjustParams {
            exposure: 0.5,
            contrast: 10,
            saturation: 0,
            ..AdjustParams::default()
        };
        let after = AdjustParams {
            exposure: 1.5,
            contrast: -5,
            saturation: 20,
            ..AdjustParams::default()
        };
        db.put_adjustments("a.jpg", &after).unwrap();

        let ops = vec![UndoOp::Adjust {
            rel_path: "a.jpg".into(),
            before,
            after,
        }];
        let outcomes = undo_ops_with_db(&ops, Some(&db));
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert_eq!(db.get_adjustments("a.jpg").unwrap().unwrap(), before);
    }

    /// 不带库时不 panic、不假装成功：明确报「跳过」并给可读原因
    #[test]
    fn test_undo_adjust_without_db_is_skipped() {
        let ops = vec![UndoOp::Adjust {
            rel_path: "a.jpg".into(),
            before: AdjustParams::default(),
            after: AdjustParams {
                exposure: 1.0,
                ..Default::default()
            },
        }];
        let outcomes = undo_ops(&ops);
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0].result, Err(UndoError::Skipped(_))));
    }

    fn sample_recognition(cn: &str, latin: &str, confidence: f32) -> Recognition {
        use photo_domain::{
            BBox, CnLevel, RecognitionFailureStage, RecognitionStatus, SubjectRecognition,
            SubjectSource, TaxonMatch,
        };
        let taxon = TaxonMatch {
            taxon_id: Some(1),
            cn_name: cn.into(),
            latin_name: latin.into(),
            cn_level: CnLevel::Species,
            ranks: vec![],
        };
        let bbox = BBox::new(0.1, 0.1, 0.5, 0.5);
        Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(taxon.clone()),
            class_index: Some(7),
            confidence: Some(confidence),
            bbox: Some(bbox),
            candidates: vec![],
            failure_stage: RecognitionFailureStage::None,
            recognized_at: "2026-10-24T10:00:00Z".into(),
            subjects: vec![SubjectRecognition {
                index: 0,
                bbox,
                taxon: Some(taxon),
                class_index: Some(7),
                confidence: Some(confidence),
                candidates: vec![],
                failure: RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            }],
            ..Default::default()
        }
    }

    /// 识别校核撤销：把 before 写回 folder_db 恢复旧主体列表
    #[test]
    fn test_undo_recognition_writes_before_back() {
        let tmp = TempDir::new().unwrap();
        let db = crate::folder_db::FolderDb::open_in_dir(tmp.path()).unwrap();
        let before = sample_recognition("白鹭", "Egretta garzetta", 72.5);
        let after = sample_recognition("苍鹭", "Ardea cinerea", 80.0);
        db.upsert_recognition("flock/a.jpg", &after).unwrap();

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Recognition {
            rel_path: "flock/a.jpg".into(),
            before: Some(before.clone()),
            after: Some(after),
        }]);
        let outcomes = journal.undo_last_with_db(Some(&db));
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert_eq!(db.get_recognition("flock/a.jpg").unwrap().unwrap(), before);
    }

    /// 识别校核撤销：before 为 None 时删除该识别行
    #[test]
    fn test_undo_recognition_deletes_when_before_is_none() {
        let tmp = TempDir::new().unwrap();
        let db = crate::folder_db::FolderDb::open_in_dir(tmp.path()).unwrap();
        let after = sample_recognition("白鹭", "Egretta garzetta", 72.5);
        db.upsert_recognition("a.jpg", &after).unwrap();

        let ops = vec![UndoOp::Recognition {
            rel_path: "a.jpg".into(),
            before: None,
            after: Some(after),
        }];
        let outcomes = undo_ops_with_db(&ops, Some(&db));
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert!(db.get_recognition("a.jpg").unwrap().is_none());
    }

    /// 不带库时识别记录撤销应安全跳过
    #[test]
    fn test_undo_recognition_without_db_is_skipped() {
        let ops = vec![UndoOp::Recognition {
            rel_path: "a.jpg".into(),
            before: None,
            after: None,
        }];
        let outcomes = undo_ops(&ops);
        assert_eq!(outcomes.len(), 1);
        assert!(matches!(outcomes[0].result, Err(UndoError::Skipped(_))));
    }

    /// 在 dir 下写一个内容确定的文件
    fn write_file(dir: &TempDir, name: &str) -> PathBuf {
        let p = dir.path().join(name);
        std::fs::write(&p, format!("data:{name}")).unwrap();
        p
    }

    fn is_skipped(result: &Result<(), UndoError>) -> bool {
        matches!(result, Err(UndoError::Skipped(_)))
    }

    #[test]
    fn test_journal_preserves_replaced_target_for_copy_move_and_rename() {
        for kind in 0..3 {
            let dir = TempDir::new().unwrap();
            let from = write_file(&dir, "a.jpg");
            let to = dir.path().join("target.jpg");
            if kind == 0 {
                std::fs::copy(&from, &to).unwrap();
            } else {
                std::fs::rename(&from, &to).unwrap();
            }
            let op = match kind {
                0 => UndoOp::Copy {
                    from: from.clone(),
                    to: to.clone(),
                },
                1 => UndoOp::Move {
                    from: from.clone(),
                    to: to.clone(),
                },
                _ => UndoOp::Rename {
                    from: from.clone(),
                    to: to.clone(),
                },
            };
            let mut journal = OpJournal::new();
            journal.record(vec![op]);
            let modified = std::fs::metadata(&to).unwrap().modified().unwrap();
            // 保留旧 inode，创建同长度且同 mtime 的新文件：仅看路径/大小/mtime 不够。
            std::fs::rename(&to, dir.path().join("original_saved.jpg")).unwrap();
            std::fs::write(&to, b"0123456789").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&to)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(modified))
                .unwrap();
            let outcomes = journal.undo_last();
            assert!(
                is_skipped(&outcomes[0].result),
                "kind={kind}: {:?}",
                outcomes[0].result
            );
            assert_eq!(std::fs::read(&to).unwrap(), b"0123456789");
            assert_eq!(from.exists(), kind == 0, "不能把替换文件移回原位置");
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_journal_detects_same_length_edit_with_restored_mtime() {
        let dir = TempDir::new().unwrap();
        let from = write_file(&dir, "a.jpg");
        let to = dir.path().join("copy.jpg");
        std::fs::copy(&from, &to).unwrap();
        let modified = std::fs::metadata(&to).unwrap().modified().unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from,
            to: to.clone(),
        }]);
        std::fs::write(&to, b"0123456789").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&to)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert!(is_skipped(&journal.undo_last()[0].result));
        assert_eq!(std::fs::read(to).unwrap(), b"0123456789");
    }

    #[test]
    fn test_journal_preserves_in_place_modified_copy() {
        let dir = TempDir::new().unwrap();
        let from = write_file(&dir, "a.jpg");
        let to = dir.path().join("copy.jpg");
        std::fs::copy(&from, &to).unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from,
            to: to.clone(),
        }]);
        std::fs::write(&to, b"edited-photo-with-new-content").unwrap();
        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result));
        assert_eq!(std::fs::read(to).unwrap(), b"edited-photo-with-new-content");
    }

    #[cfg(unix)]
    #[test]
    fn test_journal_preserves_old_copy_when_symlink_referent_changes() {
        let dir = TempDir::new().unwrap();
        let referent = write_file(&dir, "actual.jpg");
        let link = dir.path().join("alias.jpg");
        let copy = dir.path().join("copy.jpg");
        std::os::unix::fs::symlink(&referent, &link).unwrap();
        std::fs::copy(&link, &copy).unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from: link,
            to: copy.clone(),
        }]);
        std::fs::write(&referent, b"edited-real-photo").unwrap();
        let result = journal.undo_last();
        assert!(is_skipped(&result[0].result));
        assert_eq!(std::fs::read(copy).unwrap(), b"data:actual.jpg");
    }

    #[cfg(unix)]
    #[test]
    fn test_journal_undoes_all_hardlinked_moves_without_self_ctime_false_positive() {
        for kind in 0..2 {
            let dir = TempDir::new().unwrap();
            let a = write_file(&dir, "a.jpg");
            let b = dir.path().join("b.jpg");
            std::fs::hard_link(&a, &b).unwrap();
            let to_a = dir.path().join("moved_a.jpg");
            let to_b = dir.path().join("moved_b.jpg");
            std::fs::rename(&a, &to_a).unwrap();
            std::fs::rename(&b, &to_b).unwrap();
            let mut journal = OpJournal::new();
            let ops = if kind == 0 {
                vec![
                    UndoOp::Move {
                        from: a.clone(),
                        to: to_a.clone(),
                    },
                    UndoOp::Move {
                        from: b.clone(),
                        to: to_b.clone(),
                    },
                ]
            } else {
                vec![
                    UndoOp::Rename {
                        from: a.clone(),
                        to: to_a.clone(),
                    },
                    UndoOp::Rename {
                        from: b.clone(),
                        to: to_b.clone(),
                    },
                ]
            };
            journal.record(ops);
            let outcomes = journal.undo_last();
            assert!(
                outcomes.iter().all(|o| o.result.is_ok()),
                "kind={kind}: {outcomes:?}"
            );
            assert_eq!(std::fs::read(&a).unwrap(), b"data:a.jpg");
            assert_eq!(std::fs::read(&b).unwrap(), b"data:a.jpg");
            assert!(!to_a.exists() && !to_b.exists());
        }
    }

    #[test]
    fn test_journal_preserves_copy_when_source_was_replaced() {
        let dir = TempDir::new().unwrap();
        let from = write_file(&dir, "a.jpg");
        let to = dir.path().join("copy.jpg");
        std::fs::copy(&from, &to).unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from: from.clone(),
            to: to.clone(),
        }]);
        std::fs::rename(&from, dir.path().join("old_source_saved.jpg")).unwrap();
        std::fs::write(&from, b"different-source").unwrap();
        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result));
        assert_eq!(std::fs::read(to).unwrap(), b"data:a.jpg");
        assert_eq!(std::fs::read(from).unwrap(), b"different-source");
    }

    #[test]
    fn test_journal_missing_at_record_never_adopts_later_file() {
        let dir = TempDir::new().unwrap();
        let from = write_file(&dir, "a.jpg");
        let to = dir.path().join("later.jpg");
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from,
            to: to.clone(),
        }]);
        std::fs::write(&to, b"unrelated-later-file").unwrap();
        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result));
        assert_eq!(std::fs::read(to).unwrap(), b"unrelated-later-file");
    }

    #[test]
    fn test_undo_copy_same_path_is_skipped_and_preserves_original() {
        let dir = TempDir::new().unwrap();
        let original = write_file(&dir, "original.jpg");
        let outcomes = undo_ops(&[UndoOp::Copy {
            from: original.clone(),
            to: original.clone(),
        }]);
        assert!(is_skipped(&outcomes[0].result));
        assert_eq!(
            std::fs::read_to_string(original).unwrap(),
            "data:original.jpg"
        );
    }

    #[test]
    fn test_undo_move_restores_file() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let from = write_file(&src, "a.jpg");
        let to = dst.path().join("a.jpg");

        // 模拟正向移动
        std::fs::rename(&from, &to).unwrap();
        assert!(!from.exists() && to.exists());

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Move {
            from: from.clone(),
            to: to.clone(),
        }]);

        let outcomes = journal.undo_last();
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        // 文件回到原位置
        assert!(from.exists());
        assert!(!to.exists());
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "data:a.jpg");
        // 撤销后日志已空（单槽）
        assert!(!journal.has_pending());
    }

    #[test]
    fn test_undo_rename_restores_name() {
        let dir = TempDir::new().unwrap();
        let from = write_file(&dir, "DSC_0001.jpg");
        let to = dir.path().join("旅行_001.jpg");

        std::fs::rename(&from, &to).unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Rename {
            from: from.clone(),
            to: to.clone(),
        }]);

        let outcomes = journal.undo_last();
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert!(from.exists());
        assert!(!to.exists());
    }

    #[test]
    fn test_undo_copy_removes_copy_keeps_source() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let from = write_file(&src, "a.jpg");
        let to = dst.path().join("a.jpg");

        std::fs::copy(&from, &to).unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from: from.clone(),
            to: to.clone(),
        }]);

        let outcomes = journal.undo_last();
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        // 副本被删除、源文件保留
        assert!(!to.exists());
        assert!(from.exists());
    }

    #[test]
    fn test_undo_copy_skips_when_source_deleted() {
        // 源已删：副本应被保留（跳过并报告原因）
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let from = write_file(&src, "a.jpg");
        let to = dst.path().join("a.jpg");
        std::fs::copy(&from, &to).unwrap();
        std::fs::remove_file(&from).unwrap();

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from,
            to: to.clone(),
        }]);

        let outcomes = journal.undo_last();
        assert_eq!(outcomes.len(), 1);
        assert!(is_skipped(&outcomes[0].result), "{:?}", outcomes[0].result);
        // 副本仍在
        assert!(to.exists());
        let reason = match &outcomes[0].result {
            Err(UndoError::Skipped(r)) => r.clone(),
            _ => unreachable!(),
        };
        assert!(
            reason.contains("源文件已不存在"),
            "原因应说明保留副本: {reason}"
        );
    }

    #[test]
    fn test_undo_copy_skips_when_copy_missing() {
        // 副本不存在（复制本就失败/副本已被删）：跳过
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let from = write_file(&src, "a.jpg");
        let to = dst.path().join("a.jpg"); // 从未创建

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Copy {
            from,
            to: to.clone(),
        }]);

        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result), "{:?}", outcomes[0].result);
    }

    #[test]
    fn test_undo_move_skips_when_target_missing() {
        // 移动目标不存在（正向移动失败/文件已被再次移走）：跳过
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let from = write_file(&src, "a.jpg");
        let to = dst.path().join("a.jpg"); // 从未移动过去

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Move { from, to }]);
        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result), "{:?}", outcomes[0].result);
    }

    #[test]
    fn test_undo_move_skips_when_origin_occupied() {
        // 原位置已被新文件占用：跳过，避免覆盖（数据安全）
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let from = write_file(&src, "a.jpg");
        let to = dst.path().join("a.jpg");
        std::fs::rename(&from, &to).unwrap();
        // 原位置出现新文件（用户已放回同名文件）
        let occupant = write_file(&src, "a.jpg");

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Move {
            from: from.clone(),
            to: to.clone(),
        }]);
        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result), "{:?}", outcomes[0].result);
        assert!(to.exists(), "副本不应被覆盖删除");
        assert_eq!(
            std::fs::read_to_string(&from).unwrap(),
            std::fs::read_to_string(&occupant).unwrap(),
            "原位置文件应保持不动"
        );
    }

    #[test]
    fn test_undo_partial_failure_report() {
        // 部分失败报告：一条成功 + 一条跳过 + 一条失败，逐条独立报告、互不中止
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        // ① 可成功撤销的移动
        let ok_from = write_file(&src, "ok.jpg");
        let ok_to = dst.path().join("ok.jpg");
        std::fs::rename(&ok_from, &ok_to).unwrap();

        // ② 目标不存在 → 跳过
        let skip_to = dst.path().join("never_moved.jpg");

        // ③ 原位置被占用 → 跳过（防覆盖）
        let clash_from = write_file(&src, "clash.jpg");
        let clash_to = dst.path().join("clash.jpg");
        std::fs::rename(&clash_from, &clash_to).unwrap();
        write_file(&src, "clash.jpg");

        let mut journal = OpJournal::new();
        journal.record(vec![
            UndoOp::Move {
                from: ok_from.clone(),
                to: ok_to.clone(),
            },
            UndoOp::Move {
                from: src.path().join("never_moved.jpg"),
                to: skip_to,
            },
            UndoOp::Move {
                from: clash_from,
                to: clash_to,
            },
        ]);

        let outcomes = journal.undo_last();
        assert_eq!(outcomes.len(), 3);
        // ① 成功
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert!(ok_from.exists() && !ok_to.exists());
        // ② 跳过（目标不存在）
        assert!(is_skipped(&outcomes[1].result), "{:?}", outcomes[1].result);
        // ③ 跳过（原位置占用）
        assert!(is_skipped(&outcomes[2].result), "{:?}", outcomes[2].result);
        // 部分失败不中止后续条目（① 成功后 ②③ 仍被逐条处理）
        assert!(matches!(
            &outcomes[2].result,
            Err(UndoError::Skipped(r)) if r.contains("已有文件")
        ));
    }

    #[test]
    fn test_journal_single_slot_overwrites() {
        // 单槽语义：新批次覆盖旧批次，撤销只作用于最近一次
        let src = TempDir::new().unwrap();
        let a_from = write_file(&src, "a.jpg");
        let a_to = src.path().join("a_moved.jpg");
        std::fs::rename(&a_from, &a_to).unwrap();

        let b_from = write_file(&src, "b.jpg");
        let b_to = src.path().join("b_moved.jpg");
        std::fs::rename(&b_from, &b_to).unwrap();

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Rename {
            from: a_from.clone(),
            to: a_to.clone(),
        }]);
        journal.record(vec![UndoOp::Rename {
            from: b_from.clone(),
            to: b_to.clone(),
        }]);

        let outcomes = journal.undo_last();
        assert_eq!(outcomes.len(), 1);
        // 只有 b 被改回；a 仍处于移动后状态
        assert!(b_from.exists() && !b_to.exists());
        assert!(!a_from.exists() && a_to.exists());
    }

    #[test]
    fn test_undo_trash_restores_deleted_file() {
        // 走真实系统回收站：平台不支持/回收站不可用时自行跳过（macOS 构建不该因此变红）
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("trash_undo_probe.jpg");
        std::fs::write(&path, b"trash-undo-payload").unwrap();

        let item = match crate::ops::delete_file_to_trash(&path) {
            Ok(Some(item)) => item,
            Ok(None) => return,
            Err(e) => {
                eprintln!("回收站不可用，跳过该用例: {e}");
                return;
            }
        };
        assert!(!path.exists(), "文件应已进回收站");

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Trash {
            original: path.clone(),
            item,
        }]);
        let outcomes = journal.undo_last();
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert_eq!(std::fs::read(&path).unwrap(), b"trash-undo-payload");
    }

    #[test]
    fn test_undo_trash_skips_when_original_occupied() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("trash_occupied_probe.jpg");
        std::fs::write(&path, b"first").unwrap();

        let item = match crate::ops::delete_file_to_trash(&path) {
            Ok(Some(item)) => item,
            _ => return,
        };
        let cleanup_item = item.clone();

        // 撤销前原位置又出现同名文件 → 跳过，不覆盖
        std::fs::write(&path, b"new occupant").unwrap();
        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::Trash {
            original: path.clone(),
            item,
        }]);
        let outcomes = journal.undo_last();
        assert!(is_skipped(&outcomes[0].result), "{:?}", outcomes[0].result);
        assert_eq!(std::fs::read(&path).unwrap(), b"new occupant");

        // 清理：移走占位文件后把条目恢复回去，不在用户回收站里留垃圾
        std::fs::remove_file(&path).unwrap();
        let cleanup = undo_ops(&[UndoOp::Trash {
            original: path.clone(),
            item: cleanup_item,
        }]);
        assert!(cleanup[0].result.is_ok(), "{:?}", cleanup[0].result);
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
    }

    #[test]
    fn test_undo_xmp_meta_restores_previous_marks() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("bird.jpg");
        std::fs::write(&path, b"jpg").unwrap();
        let db = FolderDb::open_in_dir(dir.path()).unwrap();

        let before = XmpMetadata {
            rating: 1,
            color_label: "green".into(),
            flag: "".into(),
        };
        let after = XmpMetadata {
            rating: 3,
            color_label: "green".into(),
            flag: "pick".into(),
        };
        db.put_xmp(&path, &after).unwrap();
        assert_eq!(db.get_xmp(&path).unwrap(), Some(after.clone()));

        let mut journal = OpJournal::new();
        journal.record(vec![UndoOp::XmpMeta {
            path: path.clone(),
            before: before.clone(),
            after,
        }]);
        let outcomes = journal.undo_last_with_db(Some(&db));
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok(), "{:?}", outcomes[0].result);
        assert_eq!(db.get_xmp(&path).unwrap(), Some(before));
    }

    #[test]
    fn test_rename_move_and_tombstone_survive_sync_with_scan_and_undo_restores_dual_dbs() {
        use crate::folder_db::{FileEntry, FolderDb};
        use crate::global_db::{GlobalDb, SpeciesRow};
        use photo_domain::{CropParams, ImageFormat, PhotoTag, TagStatus};

        let ws = TempDir::new().unwrap();
        let src_dir = ws.path().join("day1");
        let dst_dir = ws.path().join("archive");
        let cfg_dir = ws.path().join("cfg");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let p_orig = src_dir.join("DSC001.JPG");
        std::fs::write(&p_orig, b"raw-jpeg-payload").unwrap();

        let fdb = FolderDb::open_in_dir(&src_dir).unwrap();
        let gdb = GlobalDb::open(&cfg_dir).unwrap();

        let rec = sample_recognition("白鹭", "Egretta garzetta", 91.0);
        let adj = AdjustParams {
            exposure: 1.25,
            crop: CropParams {
                left: 0.1,
                top: 0.1,
                right: 0.9,
                bottom: 0.9,
                ..CropParams::default()
            },
            ..AdjustParams::default()
        };
        let xmp = XmpMetadata {
            rating: 5,
            color_label: "red".into(),
            flag: "pick".into(),
        };
        let tag = PhotoTag {
            tag_key: "pose:in_flight".into(),
            label: "飞版".into(),
            namespace: "pose".into(),
            plugin_id: "pitta.tagger".into(),
            confidence: 0.95,
            status: TagStatus::Confirmed,
            show_badge: true,
            updated_at: "2026-12-24T00:00:00Z".into(),
        };

        fdb.upsert_recognition("DSC001.JPG", &rec).unwrap();
        fdb.put_adjustments("DSC001.JPG", &adj).unwrap();
        fdb.put_xmp(&p_orig, &xmp).unwrap();
        fdb.set_keywords("DSC001.JPG", &["首见".into(), "湿地".into()])
            .unwrap();
        fdb.upsert_tag_decision("DSC001.JPG", &tag).unwrap();

        let src_folder_str = src_dir.to_string_lossy().to_string();
        let rows =
            SpeciesRow::from_recognition(&src_folder_str, "DSC001.JPG", &rec, Some("2026-05-10"));
        gdb.upsert_rows(&rows).unwrap();
        gdb.reassign_species_photos(
            "白鹭",
            "中白鹭",
            Some("Ardea intermedia"),
            "2026-12-24T01:00:00Z",
        )
        .unwrap();

        // ── 1. 重命名 + sync_file_ops_dbs + sync_with_scan 重扫 + Ctrl+Z 双库回滚 ──
        let p_renamed = src_dir.join("20260510_中白鹭_001.JPG");
        crate::ops::rename_file_to(&p_orig, &p_renamed).unwrap();
        let rename_ops = vec![UndoOp::Rename {
            from: p_orig.clone(),
            to: p_renamed.clone(),
        }];
        crate::ops::sync_file_ops_dbs(&rename_ops, Some(&fdb), Some(&gdb));

        // 模拟紧随其后的自动目录重扫（此时旧 DSC001.JPG 已不存在）
        fdb.sync_with_scan(
            &[FileEntry {
                full_path: p_renamed.clone(),
                rel_path: "20260510_中白鹭_001.JPG".into(),
                file_size: 16,
                mtime_ns: 1,
                format: ImageFormat::Jpeg,
            }],
            &|_, _| {},
        )
        .unwrap();

        assert!(
            fdb.get_recognition("20260510_中白鹭_001.JPG")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            fdb.get_adjustments("20260510_中白鹭_001.JPG").unwrap(),
            Some(adj)
        );
        assert_eq!(fdb.get_xmp(&p_renamed).unwrap(), Some(xmp.clone()));
        assert_eq!(
            fdb.get_keywords("20260510_中白鹭_001.JPG").unwrap(),
            vec!["首见".to_string(), "湿地".to_string()]
        );
        assert_eq!(
            gdb.photos_of_species("中白鹭").unwrap(),
            vec![(
                src_folder_str.clone(),
                "20260510_中白鹭_001.JPG".to_string()
            )]
        );

        let mut journal = OpJournal::new();
        journal.record(rename_ops);
        let undo_res = journal.undo_last_with_dbs(Some(&fdb), Some(&gdb));
        assert!(undo_res[0].result.is_ok(), "{:?}", undo_res[0].result);
        assert!(p_orig.exists() && !p_renamed.exists());
        assert!(fdb.get_recognition("DSC001.JPG").unwrap().is_some());
        assert_eq!(fdb.get_adjustments("DSC001.JPG").unwrap(), Some(adj));
        assert_eq!(
            gdb.photos_of_species("中白鹭").unwrap(),
            vec![(src_folder_str.clone(), "DSC001.JPG".to_string())]
        );

        // ── 2. 跨文件夹移动 + sync_with_scan 清空源目录 + Ctrl+Z 双库还原 ──
        let p_moved = dst_dir.join("DSC001.JPG");
        crate::ops::move_file_to(&p_orig, &p_moved).unwrap();
        let move_ops = vec![UndoOp::Move {
            from: p_orig.clone(),
            to: p_moved.clone(),
        }];
        crate::ops::sync_file_ops_dbs(&move_ops, Some(&fdb), Some(&gdb));
        fdb.sync_with_scan(&[], &|_, _| {}).unwrap();

        let dst_fdb = FolderDb::open_in_dir(&dst_dir).unwrap();
        assert!(dst_fdb.get_recognition("DSC001.JPG").unwrap().is_some());
        assert_eq!(dst_fdb.get_adjustments("DSC001.JPG").unwrap(), Some(adj));
        assert_eq!(
            gdb.photos_of_species("中白鹭").unwrap(),
            vec![(
                dst_dir.to_string_lossy().to_string(),
                "DSC001.JPG".to_string()
            )]
        );

        journal.record(move_ops);
        let undo_move = journal.undo_last_with_dbs(Some(&fdb), Some(&gdb));
        assert!(undo_move[0].result.is_ok(), "{:?}", undo_move[0].result);
        assert!(p_orig.exists() && !p_moved.exists());
        assert!(fdb.get_recognition("DSC001.JPG").unwrap().is_some());
        assert_eq!(fdb.get_adjustments("DSC001.JPG").unwrap(), Some(adj));
        assert_eq!(
            gdb.photos_of_species("中白鹭").unwrap(),
            vec![(src_folder_str.clone(), "DSC001.JPG".to_string())]
        );

        // ── 3. 删除墓碑快照备份 -> sync_with_scan 物理删表行 -> 墓碑完整回写双库 ──
        let tombstone = crate::ops::snapshot_photo_tombstone(&p_orig, Some(&fdb), Some(&gdb));
        assert!(!tombstone.is_empty());
        std::fs::remove_file(&p_orig).unwrap();
        crate::ops::purge_deleted_photo_dbs(&p_orig, Some(&fdb), Some(&gdb));
        fdb.sync_with_scan(&[], &|_, _| {}).unwrap();
        assert!(fdb.get_recognition("DSC001.JPG").unwrap().is_none());
        assert!(gdb.photos_of_species("中白鹭").unwrap().is_empty());

        std::fs::write(&p_orig, b"raw-jpeg-payload").unwrap();
        crate::ops::restore_photo_tombstone(&p_orig, &tombstone, Some(&fdb), Some(&gdb));
        assert!(fdb.get_recognition("DSC001.JPG").unwrap().is_some());
        assert_eq!(fdb.get_adjustments("DSC001.JPG").unwrap(), Some(adj));
        assert_eq!(fdb.get_xmp(&p_orig).unwrap(), Some(xmp));
        assert_eq!(
            fdb.get_keywords("DSC001.JPG").unwrap(),
            vec!["首见".to_string(), "湿地".to_string()]
        );
        assert_eq!(fdb.get_photo_tags("DSC001.JPG").unwrap().len(), 1);
        assert_eq!(
            gdb.photos_of_species("中白鹭").unwrap(),
            vec![(src_folder_str, "DSC001.JPG".to_string())]
        );
    }
}
