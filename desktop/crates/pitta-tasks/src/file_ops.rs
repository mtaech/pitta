//! 文件操作任务：删除到回收站、复制、移动、重命名。
//!
//! 每个任务在工作线程执行文件操作；结果与可撤销的操作经 commit 队列由引擎线程写回 State：
//! 撤销日志登记、状态栏消息与 toast。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use photo_domain::{Capture, CaptureMeta, SourceFile};
use photo_engine::folder_db::FolderDb;
use photo_engine::global_db::GlobalDb;
use photo_engine::ops::{
    copy_file_to, delete_file_to_trash_with_dbs, move_file_to, rename_captures_templated_journaled,
    resolve_name_conflict, sync_file_ops_dbs,
};
use photo_engine::template::NameTemplateContext;
use photo_engine::undo::UndoOp;
use pitta_state::{Applied, Notice, RevisionDomain, State, ToastKind};

/// 导入或复制时的冲突处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    Skip,
    Rename,
    Overwrite,
}

impl OnConflict {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "skip" => Some(Self::Skip),
            "rename" => Some(Self::Rename),
            "overwrite" => Some(Self::Overwrite),
            _ => None,
        }
    }
}

/// 文件操作的结果摘要。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileOpOutcome {
    pub done: usize,
    pub failed: usize,
    /// 已执行成功但无法记录逆操作（例如系统回收站未返回可恢复条目）的数量。
    pub unundoable: usize,
    pub first_error: Option<String>,
}

impl FileOpOutcome {
    pub fn is_ok(&self) -> bool {
        self.failed == 0 && self.done > 0
    }
    pub fn summary(&self, verb: &str) -> String {
        let mut text = if self.failed == 0 {
            format!("{verb} {} 张", self.done)
        } else {
            format!("{verb} {} 张，{} 张失败", self.done, self.failed)
        };
        if self.unundoable > 0 {
            text.push_str(&format!("，其中 {} 张不可撤销", self.unundoable));
        }
        text
    }
}

/// 文件操作的结果与其可撤销的操作。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileOpResult {
    pub outcome: FileOpOutcome,
    pub undo_ops: Vec<UndoOp>,
}

/// 跳过标记：目标已存在且策略为跳过，不计入失败。
const SKIPPED: &str = "\u{0}skipped";

pub fn capture_of(meta: &CaptureMeta) -> Capture {
    let path = PathBuf::from(&meta.primary_path);
    let format = path
        .extension()
        .and_then(|ext| ext.to_str())
        .and_then(photo_domain::ImageFormat::from_extension)
        .unwrap_or(photo_domain::ImageFormat::Jpeg);
    let mut source_files = vec![SourceFile {
        path: path.clone(),
        format,
        file_size: meta.file_size,
    }];
    // 自动带入同目录、同文件茎的伴随 RAW 与 XMP sidecar 文件。
    if let (Some(parent), Some(stem)) = (path.parent(), path.file_stem())
        && let Ok(entries) = std::fs::read_dir(parent)
    {
        let primary_key = path_dedup_key(&path);
        let mut companions: Vec<SourceFile> = Vec::new();
        for entry in entries.flatten() {
            let candidate = entry.path();
            if path_dedup_key(&candidate) == primary_key {
                continue;
            }
            if !candidate.is_file() {
                continue;
            }
            let Some(cand_stem) = candidate.file_stem() else {
                continue;
            };
            if !stem_matches(stem, cand_stem) {
                continue;
            }
            let Some(ext) = candidate.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            let comp_format = if photo_domain::ImageFormat::is_raw_extension(ext) {
                photo_domain::ImageFormat::Raw(ext.to_ascii_uppercase())
            } else if ext.eq_ignore_ascii_case("xmp") {
                photo_domain::ImageFormat::Other
            } else {
                continue;
            };
            let file_size = entry.metadata().ok().map(|m| m.len());
            companions.push(SourceFile {
                path: candidate,
                format: comp_format,
                file_size,
            });
        }
        companions.sort_by(|a, b| a.path.cmp(&b.path));
        source_files.extend(companions);
    }
    Capture {
        base_name: meta.base_name.clone(),
        source_files,
        primary_index: 0,
    }
}

fn path_dedup_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        raw.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

fn stem_matches(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn resolve_under(current: Option<&Path>, rel: &str) -> PathBuf {
    let p = Path::new(rel);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    match current {
        Some(dir) => dir.join(p),
        None => p.to_path_buf(),
    }
}

fn for_each_path(
    current_dir: Option<&Path>,
    paths: &[String],
    cancel: &AtomicBool,
    mut op: impl FnMut(&Path) -> Result<Option<UndoOp>, String>,
) -> FileOpResult {
    let mut result = FileOpResult::default();
    for rel in paths {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match op(&resolve_under(current_dir, rel)) {
            Ok(Some(op)) => {
                result.outcome.done += 1;
                result.undo_ops.push(op);
            }
            Ok(None) => {
                result.outcome.done += 1;
                result.outcome.unundoable += 1;
            }
            Err(e) if e == SKIPPED => {}
            Err(e) => {
                result.outcome.failed += 1;
                if result.outcome.first_error.is_none() {
                    result.outcome.first_error = Some(e);
                }
            }
        }
    }
    result
}

/// 删除到回收站，并在删除前导出 `FolderDb` + `GlobalDb` 完整墓碑快照挂入 `UndoOp::Trash`、清理双库旧行。
pub fn delete_to_trash_with_dbs(
    current_dir: Option<&Path>,
    paths: &[String],
    folder_db: Option<&FolderDb>,
    global_db: Option<&GlobalDb>,
    cancel: &AtomicBool,
) -> FileOpResult {
    for_each_path(
        current_dir,
        paths,
        cancel,
        |path| match delete_file_to_trash_with_dbs(path, folder_db, global_db) {
            Ok(Some(item)) => Ok(Some(UndoOp::Trash {
                original: path.to_path_buf(),
                item,
            })),
            Ok(None) => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        },
    )
}

/// 删除到回收站（自动探测父目录 `.pt/data.db` 墓碑快照）。
pub fn delete_to_trash(
    current_dir: Option<&Path>,
    paths: &[String],
    cancel: &AtomicBool,
) -> FileOpResult {
    delete_to_trash_with_dbs(current_dir, paths, None, None, cancel)
}

/// 目标路径：按冲突策略决定跳过、改名或覆盖。
fn target_for(src: &Path, dest: &Path, on_conflict: OnConflict) -> Result<PathBuf, String> {
    let name = src.file_name().map(PathBuf::from).unwrap_or_default();
    let mut target = dest.join(&name);
    if target.exists() {
        match on_conflict {
            OnConflict::Skip => return Err(SKIPPED.to_owned()),
            OnConflict::Rename => target = resolve_name_conflict(&target),
            OnConflict::Overwrite => {}
        }
    }
    Ok(target)
}

/// 复制到目标目录，并同步复制 `FolderDb` 与 `GlobalDb` 中的照片元数据。
pub fn copy_files_with_dbs(
    current_dir: Option<&Path>,
    paths: &[String],
    dest: &Path,
    on_conflict: OnConflict,
    folder_db: Option<&FolderDb>,
    global_db: Option<&GlobalDb>,
    cancel: &AtomicBool,
) -> std::io::Result<FileOpResult> {
    std::fs::create_dir_all(dest)?;
    let overwrite = on_conflict == OnConflict::Overwrite;
    let res = for_each_path(current_dir, paths, cancel, |src| {
        let target = target_for(src, dest, on_conflict)?;
        copy_file_to(src, &target, overwrite)
            .map(|()| {
                Some(UndoOp::Copy {
                    from: src.to_path_buf(),
                    to: target,
                })
            })
            .map_err(|e| format!("{}: {e}", src.display()))
    });
    if !res.undo_ops.is_empty() {
        sync_file_ops_dbs(&res.undo_ops, folder_db, global_db);
    }
    Ok(res)
}

/// 复制到目标目录。
pub fn copy_files(
    current_dir: Option<&Path>,
    paths: &[String],
    dest: &Path,
    on_conflict: OnConflict,
    cancel: &AtomicBool,
) -> std::io::Result<FileOpResult> {
    copy_files_with_dbs(current_dir, paths, dest, on_conflict, None, None, cancel)
}

/// 移动到目标目录，并在触发目录重扫前将 `FolderDb` 与 `GlobalDb` 全表路径键迁移至目标目录。
pub fn move_files_with_dbs(
    paths: &[String],
    dest: &Path,
    on_conflict: OnConflict,
    folder_db: Option<&FolderDb>,
    global_db: Option<&GlobalDb>,
    cancel: &AtomicBool,
) -> std::io::Result<FileOpResult> {
    std::fs::create_dir_all(dest)?;
    let res = for_each_path(None, paths, cancel, |src| {
        let target = target_for(src, dest, on_conflict)?;
        move_file_to(src, &target)
            .map(|()| {
                Some(UndoOp::Move {
                    from: src.to_path_buf(),
                    to: target,
                })
            })
            .map_err(|e| format!("{}: {e}", src.display()))
    });
    if !res.undo_ops.is_empty() {
        sync_file_ops_dbs(&res.undo_ops, folder_db, global_db);
    }
    Ok(res)
}

/// 移动到目标目录。
pub fn move_files(
    paths: &[String],
    dest: &Path,
    on_conflict: OnConflict,
    cancel: &AtomicBool,
) -> std::io::Result<FileOpResult> {
    move_files_with_dbs(paths, dest, on_conflict, None, None, cancel)
}

/// 批量重命名条目（携带物种、相机与拍摄日期用于模板渲染）。
#[derive(Debug, Clone)]
pub struct RenameItem {
    pub capture: Capture,
    pub species: Option<String>,
    pub camera: Option<String>,
    pub date_taken: Option<String>,
}

/// 批量重命名（支持合作式取消 + 双库全表键原子迁移）：
/// 在触发目录重扫（`sync_with_scan`）前先完成 `FolderDb` 全表与 `GlobalDb` 路径键同步，避免重扫误删识别/调色数据。
pub fn rename_by_template_with_meta_and_dbs(
    items: &[RenameItem],
    template: &str,
    folder_db: Option<&FolderDb>,
    global_db: Option<&GlobalDb>,
    cancel: &AtomicBool,
) -> FileOpResult {
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_error: Option<String> = None;
    let mut undo_ops = Vec::new();
    let mut cancelled_early = false;

    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            cancelled_early = true;
            break;
        }
        let species = item.species.clone();
        let date_taken = item.date_taken.clone();
        let camera = item.camera.clone();
        let start_seq = 1u32.saturating_add(idx as u32);
        let step = rename_captures_templated_journaled(
            &[&item.capture],
            template,
            start_seq,
            move |capture| NameTemplateContext {
                name: capture.base_name.clone(),
                species: species.clone(),
                date: date_taken.clone(),
                camera: camera.clone(),
                seq: 0,
            },
        );
        done += step.ok_count;
        failed += step.fail_count;
        if first_error.is_none() {
            first_error = step.results.iter().find_map(|(path, res)| {
                res.as_ref()
                    .err()
                    .map(|e| format!("{}: {e}", path.display()))
            });
        }
        undo_ops.extend(step.undo_ops);
    }

    if !undo_ops.is_empty() {
        sync_file_ops_dbs(&undo_ops, folder_db, global_db);
    }

    let mut outcome = FileOpOutcome {
        done,
        failed,
        unundoable: 0,
        first_error,
    };
    if outcome.failed == 0 && outcome.done == 0 {
        outcome.first_error = Some(if cancelled_early {
            "重命名已取消".to_owned()
        } else {
            "没有可重命名的文件".to_owned()
        });
    }
    FileOpResult { outcome, undo_ops }
}

/// 批量重命名（支持合作式取消）：使用真实物种/相机/拍摄日期元数据按模板逐条重命名；
/// 取消后立即停止后续文件改名，但保留已落盘改名条目的 `undo_ops`。
pub fn rename_by_template_with_meta_cancellable(
    items: &[RenameItem],
    template: &str,
    cancel: &AtomicBool,
) -> FileOpResult {
    rename_by_template_with_meta_and_dbs(items, template, None, None, cancel)
}

/// 批量重命名：使用真实物种/相机/拍摄日期元数据按模板重命名。
pub fn rename_by_template_with_meta(items: &[RenameItem], template: &str) -> FileOpResult {
    rename_by_template_with_meta_cancellable(items, template, &AtomicBool::new(false))
}

/// 批量重命名：按模板重命名。
pub fn rename_by_template(captures: &[Capture], template: &str) -> FileOpResult {
    let items: Vec<RenameItem> = captures
        .iter()
        .cloned()
        .map(|capture| RenameItem {
            capture,
            species: None,
            camera: None,
            date_taken: None,
        })
        .collect();
    rename_by_template_with_meta(&items, template)
}

/// 把文件操作结果写回状态。
pub fn apply_outcome(
    state: &mut State,
    verb: &str,
    result: &FileOpResult,
    needs_rescan: bool,
) -> Applied {
    if !result.undo_ops.is_empty() {
        state.op_journal.record(result.undo_ops.clone());
    }
    let mut applied = Applied::domain(RevisionDomain::View);
    applied.insert(RevisionDomain::Tasks);
    if needs_rescan {
        applied.insert(RevisionDomain::Library);
        applied.insert(RevisionDomain::Pipeline);
    }
    let outcome = &result.outcome;
    if outcome.is_ok() {
        let text = outcome.summary(verb);
        state.set_status_message(text);
    } else {
        let text = match &outcome.first_error {
            Some(err) => format!("{verb}失败：{err}"),
            None => format!("{verb}没有可处理的文件"),
        };
        state.set_status_message(text.clone());
        applied.push_notice(Notice::Toast {
            kind: ToastKind::Error,
            text,
            ttl_ms: 4000,
        });
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pitta-fileops-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn no_cancel() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn on_conflict_parses_three_values() {
        assert_eq!(OnConflict::parse("skip"), Some(OnConflict::Skip));
        assert_eq!(OnConflict::parse("nope"), None);
    }

    #[test]
    fn copy_files_skip_rename_overwrite() {
        let src = temp_dir("src");
        let dst = temp_dir("dst");
        let a = src.join("a.jpg");
        std::fs::write(&a, b"new").unwrap();
        std::fs::write(dst.join("a.jpg"), b"old").unwrap();
        let paths = vec![a.to_string_lossy().to_string()];
        let skipped = copy_files(None, &paths, &dst, OnConflict::Skip, &no_cancel()).unwrap();
        assert_eq!((skipped.outcome.done, skipped.outcome.failed), (0, 0));
        let renamed = copy_files(None, &paths, &dst, OnConflict::Rename, &no_cancel()).unwrap();
        assert_eq!(renamed.outcome.done, 1);
        assert!(dst.join("a_1.jpg").exists());
        let over = copy_files(None, &paths, &dst, OnConflict::Overwrite, &no_cancel()).unwrap();
        assert_eq!(over.outcome.done, 1);
        assert_eq!(std::fs::read(dst.join("a.jpg")).unwrap(), b"new");
    }

    #[test]
    fn move_files_moves_into_dest() {
        let src = temp_dir("msrc");
        let dst = temp_dir("mdst");
        let b = src.join("b.jpg");
        std::fs::write(&b, b"x").unwrap();
        let r = move_files(
            &[b.to_string_lossy().to_string()],
            &dst,
            OnConflict::Rename,
            &no_cancel(),
        )
        .unwrap();
        assert_eq!(r.outcome.done, 1);
        assert!(!b.exists());
        assert!(dst.join("b.jpg").exists());
    }

    #[test]
    fn apply_outcome_records_undo_and_reports_failure() {
        let mut state = State::new();
        let r = FileOpResult {
            outcome: FileOpOutcome {
                done: 0,
                failed: 1,
                unundoable: 0,
                first_error: Some("x".into()),
            },
            undo_ops: vec![],
        };
        let applied = apply_outcome(&mut state, "删除", &r, false);
        assert!(
            applied
                .notices
                .iter()
                .any(|n| matches!(n, Notice::Toast { .. }))
        );
    }

    #[test]
    fn capture_of_includes_companion_raw_and_xmp() {
        let dir = temp_dir("comp");
        let jpg = dir.join("DSC_0001.JPG");
        let nef = dir.join("DSC_0001.NEF");
        let xmp = dir.join("DSC_0001.xmp");
        let other = dir.join("DSC_0002.NEF");
        std::fs::write(&jpg, b"j").unwrap();
        std::fs::write(&nef, b"n").unwrap();
        std::fs::write(&xmp, b"x").unwrap();
        std::fs::write(&other, b"o").unwrap();

        let meta = CaptureMeta {
            base_name: "DSC_0001".into(),
            primary_path: jpg.to_string_lossy().to_string(),
            file_size: Some(1),
            ..Default::default()
        };
        let cap = capture_of(&meta);
        assert_eq!(cap.source_files.len(), 3);
        assert_eq!(cap.primary_index, 0);
        assert_eq!(cap.source_files[0].path, jpg);
        assert!(cap.source_files.iter().any(|f| f.path == nef));
        assert!(cap.source_files.iter().any(|f| f.path == xmp));
        assert!(!cap.source_files.iter().any(|f| f.path == other));
    }

    #[test]
    fn rename_by_template_with_meta_renders_species_camera_date() {
        let dir = temp_dir("renmeta");
        let jpg = dir.join("shot.jpg");
        let nef = dir.join("shot.NEF");
        std::fs::write(&jpg, b"j").unwrap();
        std::fs::write(&nef, b"n").unwrap();

        let meta = CaptureMeta {
            base_name: "shot".into(),
            primary_path: jpg.to_string_lossy().to_string(),
            file_size: Some(1),
            ..Default::default()
        };
        let item = RenameItem {
            capture: capture_of(&meta),
            species: Some("白鹭".into()),
            camera: Some("Z9".into()),
            date_taken: Some("2025-05-01 07:00:00".into()),
        };
        let res = rename_by_template_with_meta(&[item], "{date}_{species}_{camera}_{seq}");
        assert_eq!(res.outcome.done, 2);
        assert_eq!(res.outcome.failed, 0);
        assert!(dir.join("20250501_白鹭_Z9_001.jpg").exists());
        assert!(dir.join("20250501_白鹭_Z9_001.NEF").exists());
    }

    #[test]
    fn for_each_path_counts_unundoable_without_fake_undo_op() {
        let res = for_each_path(None, &["a.jpg".into()], &no_cancel(), |_| Ok(None));
        assert_eq!(res.outcome.done, 1);
        assert_eq!(res.outcome.unundoable, 1);
        assert_eq!(res.outcome.failed, 0);
        assert!(res.undo_ops.is_empty());
        assert!(res.outcome.summary("删除").contains("不可撤销"));
    }

    #[test]
    fn rename_by_template_with_meta_cancellable_stops_when_cancelled() {
        let dir = temp_dir("rencancel");
        let f1 = dir.join("a.jpg");
        let f2 = dir.join("b.jpg");
        std::fs::write(&f1, b"1").unwrap();
        std::fs::write(&f2, b"2").unwrap();
        let mk = |base: &str, p: &Path| RenameItem {
            capture: Capture {
                base_name: base.to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: p.to_path_buf(),
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(1),
                }],
                primary_index: 0,
            },
            species: Some("苍鹭".into()),
            camera: None,
            date_taken: None,
        };
        let cancel = AtomicBool::new(true);
        let res = rename_by_template_with_meta_cancellable(
            &[mk("a", &f1), mk("b", &f2)],
            "{species}_{seq}",
            &cancel,
        );
        assert_eq!(res.outcome.done, 0);
        assert!(res.undo_ops.is_empty());
        assert!(f1.exists() && f2.exists());
    }

    #[test]
    fn rename_and_move_preserve_folder_and_global_dbs_across_rescan_and_ctrl_z_undo() {
        let dir = temp_dir("dual_db_ren_src");
        let dst = temp_dir("dual_db_ren_dst");
        let gdb_dir = temp_dir("dual_db_ren_gdb");

        let jpg = dir.join("orig.jpg");
        std::fs::write(&jpg, b"bird-bytes").unwrap();

        let fdb = FolderDb::open_in_dir(&dir).unwrap();
        let gdb = GlobalDb::open(&gdb_dir).unwrap();

        let taxon = photo_domain::TaxonMatch::custom("白鹭", Some("Egretta garzetta")).unwrap();
        let rec = photo_domain::Recognition::manual(taxon, None);
        fdb.upsert_recognition("orig.jpg", &rec).unwrap();
        let mut adj = photo_domain::AdjustParams::default();
        adj.exposure = 0.85;
        fdb.put_adjustments("orig.jpg", &adj).unwrap();
        fdb.set_keywords("orig.jpg", &["湿地".to_owned()]).unwrap();

        let (folder_str, file_rel) = photo_engine::global_db::canonical_photo_key(&dir, "orig.jpg");
        let rows = photo_engine::global_db::SpeciesRow::from_recognition(
            &folder_str,
            &file_rel,
            &rec,
            Some("2026-05-01"),
        );
        gdb.replace_photo_rows(&folder_str, &file_rel, &rows)
            .unwrap();

        // 1. 重命名 orig.jpg -> 白鹭_001.jpg，紧接着跑 sync_with_scan（模拟自动重扫）
        let meta = CaptureMeta {
            base_name: "orig".into(),
            primary_path: jpg.to_string_lossy().to_string(),
            file_size: Some(10),
            ..Default::default()
        };
        let item = RenameItem {
            capture: capture_of(&meta),
            species: Some("白鹭".into()),
            camera: None,
            date_taken: None,
        };
        let ren = rename_by_template_with_meta_and_dbs(
            &[item],
            "{species}_{seq}",
            Some(&fdb),
            Some(&gdb),
            &no_cancel(),
        );
        assert_eq!(ren.outcome.done, 1);
        let renamed_path = dir.join("白鹭_001.jpg");
        assert!(renamed_path.exists());

        // 模拟自动重扫：若未迁移键，sync_with_scan 会把旧键物理删除
        let entries = vec![photo_engine::folder_db::FileEntry {
            full_path: renamed_path.clone(),
            rel_path: "白鹭_001.jpg".to_owned(),
            file_size: 10,
            mtime_ns: 0,
            format: photo_domain::ImageFormat::Jpeg,
        }];
        fdb.sync_with_scan(&entries, &|_, _| {}).unwrap();
        assert!(
            fdb.get_recognition("白鹭_001.jpg").unwrap().is_some(),
            "重命名后重扫不得丢失识别记录"
        );
        assert_eq!(
            fdb.get_adjustments("白鹭_001.jpg")
                .unwrap()
                .unwrap()
                .exposure,
            0.85,
            "重命名后重扫不得丢失调色参数"
        );
        assert!(!gdb.photos_of_species("白鹭").unwrap().is_empty());

        // 2. Ctrl+Z 撤销重命名：磁盘文件与双库键同步回滚至 orig.jpg
        let mut st = State::new();
        st.persist_config = false;
        st.current_dir = Some(dir.clone());
        st.folder_db = Some(fdb.clone());
        st.global_db = Some(gdb.clone());
        st.op_journal.record(ren.undo_ops);
        let outcomes = st.undo_last_op();
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok());
        assert!(jpg.exists() && !renamed_path.exists());
        let orig_entries = vec![photo_engine::folder_db::FileEntry {
            full_path: jpg.clone(),
            rel_path: "orig.jpg".to_owned(),
            file_size: 10,
            mtime_ns: 0,
            format: photo_domain::ImageFormat::Jpeg,
        }];
        fdb.sync_with_scan(&orig_entries, &|_, _| {}).unwrap();
        assert!(fdb.get_recognition("orig.jpg").unwrap().is_some());
        assert_eq!(
            fdb.get_adjustments("orig.jpg").unwrap().unwrap().exposure,
            0.85
        );

        // 3. 跨目录移动 orig.jpg -> dst/orig.jpg 并 Ctrl+Z 撤销还原
        let mv = move_files_with_dbs(
            &[jpg.to_string_lossy().to_string()],
            &dst,
            OnConflict::Rename,
            Some(&fdb),
            Some(&gdb),
            &no_cancel(),
        )
        .unwrap();
        assert_eq!(mv.outcome.done, 1);
        let dst_fdb = FolderDb::open_in_dir(&dst).unwrap();
        assert!(dst_fdb.get_recognition("orig.jpg").unwrap().is_some());
        st.op_journal.record(mv.undo_ops);
        let mv_undo = st.undo_last_op();
        assert!(mv_undo[0].result.is_ok());
        assert!(jpg.exists());
        assert!(fdb.get_recognition("orig.jpg").unwrap().is_some());

        // 4. 移入系统回收站 -> 触发 sync_with_scan 空列表重扫 -> Ctrl+Z 从回收站与墓碑完整还原文件及双库记录
        let tr = delete_to_trash_with_dbs(
            Some(&dir),
            &["orig.jpg".to_owned()],
            Some(&fdb),
            Some(&gdb),
            &no_cancel(),
        );
        assert_eq!(tr.outcome.done, 1);
        assert!(!jpg.exists());
        fdb.sync_with_scan(&[], &|_, _| {}).unwrap();
        assert!(fdb.get_recognition("orig.jpg").unwrap().is_none());
        if !tr.undo_ops.is_empty() {
            st.op_journal.record(tr.undo_ops);
            let tr_undo = st.undo_last_op();
            assert!(tr_undo[0].result.is_ok(), "{:?}", tr_undo[0].result);
            assert!(jpg.exists(), "Ctrl+Z 必须从回收站还原文件");
            assert!(
                fdb.get_recognition("orig.jpg").unwrap().is_some(),
                "Ctrl+Z 必须通过墓碑还原 FolderDb 识别记录"
            );
            assert_eq!(
                fdb.get_adjustments("orig.jpg").unwrap().unwrap().exposure,
                0.85,
                "Ctrl+Z 必须通过墓碑还原 FolderDb 调色参数"
            );
            assert!(
                !gdb.photos_of_species("白鹭").unwrap().is_empty(),
                "Ctrl+Z 必须通过墓碑还原 GlobalDb 物种索引"
            );
        }
    }
}
