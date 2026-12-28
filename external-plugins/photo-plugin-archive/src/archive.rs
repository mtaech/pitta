//! 模板化归档计划与执行引擎（纯 std::fs 流式复制，严格非破坏性）。

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use photo_domain::ImageFormat;
use serde_json::Value;

use crate::template::{parse_date_parts, parse_seq_width, sanitize_filename};
use crate::xmp;

static COPY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 单条待归档照片的元数据输入。
#[derive(Debug, Clone, Default)]
pub struct ArchiveSourceItem {
    pub primary_path: PathBuf,
    pub base_name: String,
    pub species: Option<String>,
    pub latin_name: Option<String>,
    pub date_taken: Option<String>,
    pub location: Option<String>,
    pub province: Option<String>,
    pub camera: Option<String>,
    pub file_size: u64,
    pub rating: u8,
    pub flag: Option<String>,
    pub color_label: Option<String>,
    pub keywords: Vec<String>,
    pub is_bird: Option<bool>,
    pub metadata: Option<Value>,
}

/// 模板归档导出配置。
#[derive(Debug, Clone)]
pub struct ArchiveExportOptions {
    pub dest_root: PathBuf,
    pub folder_template: String,
    pub filename_template: String,
    pub include_siblings: bool,
    pub generate_xmp: bool,
    pub xmp_include_adjustments: bool,
    pub start_seq: u32,
}

impl Default for ArchiveExportOptions {
    fn default() -> Self {
        Self {
            dest_root: PathBuf::new(),
            folder_template: "{year}/{month}/{species}".into(),
            filename_template: "{name}".into(),
            include_siblings: true,
            generate_xmp: false,
            xmp_include_adjustments: true,
            start_seq: 1,
        }
    }
}

/// 单个归档文件复制计划（主文件或兄弟文件）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFileCopy {
    pub source_path: PathBuf,
    pub dest_path: PathBuf,
    pub rel_display: String,
    pub is_sibling: bool,
    pub file_size: u64,
}

/// 单次拍摄（画面）的归档计划分组。
#[derive(Debug, Clone)]
pub struct PlannedArchiveGroup {
    pub primary_source: PathBuf,
    pub files: Vec<PlannedFileCopy>,
    pub xmp_dest_path: Option<PathBuf>,
    pub source_item: ArchiveSourceItem,
}

/// 完整归档计划。
#[derive(Debug, Clone, Default)]
pub struct ArchivePlan {
    pub groups: Vec<PlannedArchiveGroup>,
    pub total_files: usize,
    pub sibling_files: usize,
    pub total_bytes: u64,
    pub collision_count: usize,
    pub xmp_count: usize,
}

/// 轻量 UI 路径样例预览项（纯内存计算，零磁盘 I/O）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSampleItem {
    pub rel_display: String,
    pub file_size: u64,
}

/// 轻量 UI 路径预览汇总（不触碰磁盘 readdir/stat/exists）。
#[derive(Debug, Clone, Default)]
pub struct ArchivePreview {
    pub total_groups: usize,
    pub total_bytes: u64,
    pub in_batch_collisions: usize,
    pub samples: Vec<PreviewSampleItem>,
}

/// 执行进度快照。
#[derive(Debug, Clone)]
pub struct ArchiveExportProgress {
    pub done_files: usize,
    pub total_files: usize,
    pub current_file: String,
}

/// 执行汇总结果。
#[derive(Debug, Clone, Default)]
pub struct ArchiveExportReport {
    pub copied_files: usize,
    pub skipped_same_path: usize,
    pub failed_files: usize,
    pub xmp_written: usize,
    pub xmp_skipped: usize,
    pub xmp_failed: usize,
    pub cancelled: bool,
    pub errors: Vec<(String, String)>,
}

fn is_unrecognized_species(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || trimmed == "<未识别>" || trimmed == "未识别"
}

fn render_segment(tpl: &str, item: &ArchiveSourceItem, seq: u32, is_folder_seg: bool) -> String {
    let dt = parse_date_parts(item.date_taken.as_deref());
    let species_val = item
        .species
        .as_deref()
        .map(str::trim)
        .filter(|s| !is_unrecognized_species(s))
        .unwrap_or("未识别");
    let latin_val = item
        .latin_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let province_val = item
        .province
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "未知" && *s != "未识别" && *s != "<未识别>")
        .unwrap_or("未知省份");
    let location_val = item
        .location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            item.province
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "未知" && *s != "未识别" && *s != "<未识别>")
                .unwrap_or("未知地点")
        });
    let camera_val = item
        .camera
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("未知机身");

    let mut out = String::with_capacity(tpl.len() + 24);
    let mut rest = tpl;
    while let Some(pos) = rest.find('{') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(end) = after.find('}') {
            let key = &after[..end];
            match key {
                "year" => out.push_str(dt.as_ref().map(|d| d.year).unwrap_or("未知年份")),
                "month" => out.push_str(dt.as_ref().map(|d| d.month).unwrap_or("未知月份")),
                "day" => out.push_str(dt.as_ref().map(|d| d.day).unwrap_or("未知日")),
                "date" | "date_dash" => {
                    if let Some(d) = &dt {
                        out.push_str(d.year);
                        out.push('-');
                        out.push_str(d.month);
                        out.push('-');
                        out.push_str(d.day);
                    } else {
                        out.push_str("未知日期");
                    }
                }
                "date_compact" => {
                    if let Some(d) = &dt {
                        out.push_str(d.year);
                        out.push_str(d.month);
                        out.push_str(d.day);
                    } else {
                        out.push_str("未知日期");
                    }
                }
                "time" => {
                    if let Some(t) = dt.as_ref().and_then(|d| d.time.as_deref()) {
                        out.push_str(t);
                    } else if is_folder_seg {
                        out.push_str("000000");
                    }
                }
                "species" => out.push_str(species_val),
                "latin" => out.push_str(latin_val),
                "location" => out.push_str(location_val),
                "province" => out.push_str(province_val),
                "camera" => out.push_str(camera_val),
                "name" => out.push_str(item.base_name.trim()),
                "seq" => out.push_str(&format!("{seq:03}")),
                _ if parse_seq_width(key).is_some() => {
                    let width = parse_seq_width(key).unwrap_or(3);
                    out.push_str(&format!("{seq:0width$}"));
                }
                _ => {
                    out.push('{');
                    out.push_str(key);
                    out.push('}');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push('{');
            out.push_str(after);
            rest = "";
        }
    }
    out.push_str(rest);
    sanitize_filename(&out)
}

/// 将目录模板与文件名模板渲染为 `(安全相对子目录, 安全文件主干)`。
pub fn render_archive_relative_target(
    folder_template: &str,
    filename_template: &str,
    item: &ArchiveSourceItem,
    seq: u32,
) -> (PathBuf, String) {
    let mut rel_dir = PathBuf::new();
    let folder_norm = folder_template.replace('\\', "/");
    for seg in folder_norm.split('/') {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = render_segment(trimmed, item, seq, true);
        if !cleaned.is_empty() && cleaned != "." && cleaned != ".." {
            rel_dir.push(cleaned);
        }
    }

    let file_norm = filename_template.replace('\\', "/");
    let file_segs: Vec<&str> = file_norm
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let stem = if file_segs.is_empty() {
        let fb = sanitize_filename(&item.base_name);
        if fb.is_empty() {
            format!("photo_{seq:03}")
        } else {
            fb
        }
    } else {
        for &dir_seg in &file_segs[..file_segs.len() - 1] {
            let cleaned = render_segment(dir_seg, item, seq, true);
            if !cleaned.is_empty() && cleaned != "." && cleaned != ".." {
                rel_dir.push(cleaned);
            }
        }
        let last = render_segment(file_segs[file_segs.len() - 1], item, seq, false);
        if last.is_empty() || last == "." || last == ".." {
            let fb = sanitize_filename(&item.base_name);
            if fb.is_empty() {
                format!("photo_{seq:03}")
            } else {
                fb
            }
        } else {
            last
        }
    };

    (rel_dir, stem)
}

fn norm_path_key(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn extension_of(p: &Path) -> String {
    p.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string()
}

/// 纯内存轻量路径预览：严禁触碰磁盘 `readdir`/`stat`/`dst.exists()`，适用于 `ui.render` / `TextChanged` 热路径。
pub fn build_archive_preview(
    items: &[ArchiveSourceItem],
    options: &ArchiveExportOptions,
    max_samples: usize,
) -> ArchivePreview {
    let mut preview = ArchivePreview::default();
    if items.is_empty() {
        return preview;
    }

    let mut seen_shot_keys: HashSet<(PathBuf, String)> = HashSet::new();
    let mut used_rel_keys: HashSet<String> = HashSet::new();
    let mut seq = options.start_seq.max(1);

    for item in items {
        if options.include_siblings {
            let parent = item
                .primary_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let stem_key = item
                .primary_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_lowercase())
                .unwrap_or_else(|| item.base_name.to_lowercase());
            if !seen_shot_keys.insert((parent, stem_key)) {
                continue;
            }
        }

        preview.total_groups += 1;
        preview.total_bytes = preview.total_bytes.saturating_add(item.file_size);

        if preview.samples.len() < max_samples {
            let (rel_dir, base_stem) = render_archive_relative_target(
                &options.folder_template,
                &options.filename_template,
                item,
                seq,
            );
            let ext = extension_of(&item.primary_path);
            let mut suffix: u32 = 0;
            let (rel_display, rel_key) = loop {
                let candidate_stem = if suffix == 0 {
                    base_stem.clone()
                } else {
                    format!("{base_stem}_{suffix:03}")
                };
                let fname = if ext.is_empty() {
                    candidate_stem
                } else {
                    format!("{candidate_stem}.{ext}")
                };
                let rel_path = if rel_dir.as_os_str().is_empty() {
                    PathBuf::from(&fname)
                } else {
                    rel_dir.join(&fname)
                };
                let key = norm_path_key(&rel_path);
                if !used_rel_keys.contains(&key) {
                    let display = rel_path.to_string_lossy().replace('\\', "/");
                    break (display, key);
                }
                suffix += 1;
            };
            if suffix > 0 {
                preview.in_batch_collisions += 1;
            }
            used_rel_keys.insert(rel_key);
            preview.samples.push(PreviewSampleItem {
                rel_display,
                file_size: item.file_size,
            });
        }
        seq += 1;
    }

    preview
}

fn discover_siblings(
    primary: &Path,
    dir_cache: &mut HashMap<PathBuf, Vec<(String, PathBuf, u64)>>,
) -> Vec<(PathBuf, u64)> {
    let Some(parent) = primary.parent().map(Path::to_path_buf) else {
        let size = std::fs::symlink_metadata(primary)
            .map(|m| m.len())
            .unwrap_or(0);
        return vec![(primary.to_path_buf(), size)];
    };
    let Some(stem) = primary
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_lowercase())
    else {
        let size = std::fs::symlink_metadata(primary)
            .map(|m| m.len())
            .unwrap_or(0);
        return vec![(primary.to_path_buf(), size)];
    };

    let entries = dir_cache.entry(parent.clone()).or_insert_with(|| {
        let mut list = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&parent) {
            for ent in rd.flatten() {
                // 使用 entry.file_type() 严禁跟随符号链接，避免把软链目标作为兄弟文件复制。
                let Ok(ft) = ent.file_type() else {
                    continue;
                };
                if ft.is_symlink() || !ft.is_file() {
                    continue;
                }
                let path = ent.path();
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if !ImageFormat::is_viewable(ext) {
                    continue;
                }
                if let Some(st) = path.file_stem().and_then(|s| s.to_str()) {
                    let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    list.push((st.to_lowercase(), path, size));
                }
            }
        }
        list.sort_by(|a, b| a.1.cmp(&b.1));
        list
    });

    let mut out = Vec::new();
    let mut primary_size = None;
    for (st, path, size) in entries.iter() {
        if *st == stem {
            if path == primary {
                primary_size = Some(*size);
            } else {
                out.push((path.clone(), *size));
            }
        }
    }
    let p_size = primary_size.unwrap_or_else(|| {
        std::fs::symlink_metadata(primary)
            .map(|m| m.len())
            .unwrap_or(0)
    });
    out.insert(0, (primary.to_path_buf(), p_size));
    out
}

/// 生成完整归档计划（包含兄弟文件发现与磁盘冲突检查，仅应在后台任务或显式导出 RPC 中调用）。
pub fn build_archive_plan(
    items: &[ArchiveSourceItem],
    options: &ArchiveExportOptions,
) -> ArchivePlan {
    let mut plan = ArchivePlan::default();
    if items.is_empty() {
        return plan;
    }

    let mut dir_cache: HashMap<PathBuf, Vec<(String, PathBuf, u64)>> = HashMap::new();
    let mut seen_shot_keys: HashSet<(PathBuf, String)> = HashSet::new();
    let mut used_dest_keys: HashSet<String> = HashSet::new();
    let mut seq = options.start_seq.max(1);

    for item in items {
        if options.include_siblings {
            let parent = item
                .primary_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let stem_key = item
                .primary_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_lowercase())
                .unwrap_or_else(|| item.base_name.to_lowercase());
            if !seen_shot_keys.insert((parent, stem_key)) {
                continue;
            }
        }

        let source_files: Vec<(PathBuf, u64)> = if options.include_siblings {
            discover_siblings(&item.primary_path, &mut dir_cache)
        } else {
            let sz = if item.file_size > 0 {
                item.file_size
            } else {
                std::fs::metadata(&item.primary_path)
                    .map(|m| m.len())
                    .unwrap_or(0)
            };
            vec![(item.primary_path.clone(), sz)]
        };

        let (rel_dir, base_stem) = render_archive_relative_target(
            &options.folder_template,
            &options.filename_template,
            item,
            seq,
        );
        seq += 1;

        let dest_dir = if rel_dir.as_os_str().is_empty() {
            options.dest_root.clone()
        } else {
            options.dest_root.join(&rel_dir)
        };

        let mut suffix: u32 = 0;
        let resolved_stem = loop {
            let candidate_stem = if suffix == 0 {
                base_stem.clone()
            } else {
                format!("{base_stem}_{suffix:03}")
            };
            let mut collides = source_files.iter().any(|(src, _)| {
                let ext = extension_of(src);
                let fname = if ext.is_empty() {
                    candidate_stem.clone()
                } else {
                    format!("{candidate_stem}.{ext}")
                };
                let dst = dest_dir.join(fname);
                let key = norm_path_key(&dst);
                used_dest_keys.contains(&key)
                    || (!options.dest_root.as_os_str().is_empty() && dst.exists())
            });
            if !collides && options.generate_xmp {
                let xmp_dst = dest_dir.join(format!("{candidate_stem}.xmp"));
                let key = norm_path_key(&xmp_dst);
                collides = used_dest_keys.contains(&key)
                    || (!options.dest_root.as_os_str().is_empty() && xmp_dst.exists());
            }
            if !collides {
                break candidate_stem;
            }
            suffix += 1;
        };

        let collision_renamed = suffix > 0;
        if collision_renamed {
            plan.collision_count += 1;
        }

        let mut planned_files = Vec::with_capacity(source_files.len());
        for (idx, (src, sz)) in source_files.into_iter().enumerate() {
            let ext = extension_of(&src);
            let fname = if ext.is_empty() {
                resolved_stem.clone()
            } else {
                format!("{resolved_stem}.{ext}")
            };
            let dst = dest_dir.join(&fname);
            used_dest_keys.insert(norm_path_key(&dst));
            let rel_path = if rel_dir.as_os_str().is_empty() {
                PathBuf::from(&fname)
            } else {
                rel_dir.join(&fname)
            };
            let rel_display = rel_path.to_string_lossy().replace('\\', "/");
            let is_sibling = idx > 0;
            if is_sibling {
                plan.sibling_files += 1;
            }
            plan.total_files += 1;
            plan.total_bytes = plan.total_bytes.saturating_add(sz);
            planned_files.push(PlannedFileCopy {
                source_path: src,
                dest_path: dst,
                rel_display,
                is_sibling,
                file_size: sz,
            });
        }

        let xmp_dest_path = if options.generate_xmp
            && let Some(first) = planned_files.first()
        {
            let xmp_dst = first.dest_path.with_extension("xmp");
            used_dest_keys.insert(norm_path_key(&xmp_dst));
            plan.xmp_count += 1;
            Some(xmp_dst)
        } else {
            None
        };

        plan.groups.push(PlannedArchiveGroup {
            primary_source: item.primary_path.clone(),
            files: planned_files,
            xmp_dest_path,
            source_item: item.clone(),
        });
    }

    plan
}

fn is_same_file_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

enum CommitError {
    AlreadyExists,
    IsDirectory,
    Other(std::io::Error),
}

fn stage_file_copy(src: &Path, parent: &Path, file_name: &str) -> Result<PathBuf, String> {
    let mut input = std::fs::File::open(src).map_err(|e| format!("打开源文件失败: {e}"))?;
    let pid = std::process::id();
    let seq = COPY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut last_err: Option<std::io::Error> = None;
    for attempt in 0..32u32 {
        let staging = parent.join(format!(".{file_name}.tmp.{pid}.{seq}.{attempt}"));
        let mut output = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
                continue;
            }
            Err(err) => {
                return Err(format!("创建临时目标文件失败: {err}"));
            }
        };
        let result = (|| -> Result<(), std::io::Error> {
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                output.write_all(&buf[..n])?;
            }
            output.flush()?;
            output.sync_all()?;
            Ok(())
        })();
        drop(output);
        match result {
            Ok(()) => return Ok(staging),
            Err(err) => {
                let _ = std::fs::remove_file(&staging);
                return Err(format!("复制文件失败: {err}"));
            }
        }
    }
    Err(format!(
        "无法在目标目录创建临时文件: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "临时文件重名过多".to_string())
    ))
}

/// 非覆盖原子提交：优先 `hard_link`（内核原子拒绝覆盖已有目标），不支持硬链的文件系统回退前严格检查 `symlink_metadata`。
fn commit_staged_no_overwrite(staging: &Path, dst: &Path) -> Result<(), CommitError> {
    if let Ok(meta) = std::fs::symlink_metadata(dst)
        && meta.is_dir()
    {
        return Err(CommitError::IsDirectory);
    }
    match std::fs::hard_link(staging, dst) {
        Ok(()) => {
            let _ = std::fs::remove_file(staging);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(CommitError::AlreadyExists)
        }
        Err(_) => match std::fs::symlink_metadata(dst) {
            Ok(meta) if meta.is_dir() => Err(CommitError::IsDirectory),
            Ok(_) => Err(CommitError::AlreadyExists),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::rename(staging, dst).map_err(CommitError::Other)
            }
            Err(err) => Err(CommitError::Other(err)),
        },
    }
}

#[cfg(test)]
fn copy_file_streaming(src: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = dst
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "目标文件路径无效".to_string())?;
    let staging = stage_file_copy(src, parent, &file_name)?;
    match commit_staged_no_overwrite(&staging, dst) {
        Ok(()) => Ok(()),
        Err(CommitError::IsDirectory) => {
            let _ = std::fs::remove_file(&staging);
            Err("目标路径已存在同名目录".to_string())
        }
        Err(CommitError::AlreadyExists) => {
            let _ = std::fs::remove_file(&staging);
            Err("目标文件已存在，拒绝静默覆盖".to_string())
        }
        Err(CommitError::Other(err)) => {
            let _ = std::fs::remove_file(&staging);
            Err(format!("复制文件失败: {err}"))
        }
    }
}

/// 冲突安全的流式复制：单次写入暂存文件，若提交瞬间目标已出现（TOCTOU），绝不覆盖并原子落位到顺延唯一文件名。
fn copy_file_streaming_conflict_safe(src: &Path, dst: &Path) -> Result<PathBuf, String> {
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = dst
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "目标文件路径无效".to_string())?;
    let stem = dst
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let ext = extension_of(dst);
    let staging = stage_file_copy(src, parent, &file_name)?;

    for suffix in 0..=9999u32 {
        let candidate = if suffix == 0 {
            dst.to_path_buf()
        } else if ext.is_empty() {
            parent.join(format!("{stem}_{suffix:03}"))
        } else {
            parent.join(format!("{stem}_{suffix:03}.{ext}"))
        };
        match commit_staged_no_overwrite(&staging, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(CommitError::AlreadyExists) => continue,
            Err(CommitError::IsDirectory) => {
                if suffix == 0 {
                    let _ = std::fs::remove_file(&staging);
                    return Err("目标路径已存在同名目录".to_string());
                }
                continue;
            }
            Err(CommitError::Other(err)) => {
                let _ = std::fs::remove_file(&staging);
                return Err(format!("复制文件失败: {err}"));
            }
        }
    }
    let _ = std::fs::remove_file(&staging);
    Err("目标目录冲突文件过多，无法分配唯一归档文件名".to_string())
}

/// 执行归档计划（严格非破坏性复制，逐文件进度回报）。
pub fn execute_archive_plan<F>(
    plan: &ArchivePlan,
    options: &ArchiveExportOptions,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> ArchiveExportReport
where
    F: FnMut(ArchiveExportProgress),
{
    let mut report = ArchiveExportReport::default();
    let total_files = plan.total_files;
    let mut done_files = 0usize;

    for group in &plan.groups {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let mut primary_dest_copied: Option<PathBuf> = None;

        for file in &group.files {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            let file_label = file
                .dest_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| file.rel_display.clone());

            if is_same_file_path(&file.source_path, &file.dest_path) {
                report.skipped_same_path += 1;
                if primary_dest_copied.is_none() {
                    primary_dest_copied = Some(file.dest_path.clone());
                }
            } else {
                if let Some(parent) = file.dest_path.parent()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    report.failed_files += 1;
                    report.errors.push((
                        file.source_path.to_string_lossy().to_string(),
                        format!("创建目标目录失败: {e}"),
                    ));
                    done_files += 1;
                    on_progress(ArchiveExportProgress {
                        done_files,
                        total_files,
                        current_file: file_label,
                    });
                    continue;
                }
                match copy_file_streaming_conflict_safe(&file.source_path, &file.dest_path) {
                    Ok(committed_path) => {
                        report.copied_files += 1;
                        if primary_dest_copied.is_none() {
                            primary_dest_copied = Some(committed_path);
                        }
                    }
                    Err(e) => {
                        report.failed_files += 1;
                        report
                            .errors
                            .push((file.source_path.to_string_lossy().to_string(), e));
                    }
                }
            }

            done_files += 1;
            on_progress(ArchiveExportProgress {
                done_files,
                total_files,
                current_file: file_label,
            });
        }

        if report.cancelled {
            break;
        }

        if let Some(planned_xmp) = &group.xmp_dest_path
            && let Some(primary_dst) = &primary_dest_copied
        {
            let xmp_dest = if group
                .files
                .first()
                .is_some_and(|f| &f.dest_path != primary_dst)
            {
                primary_dst.with_extension("xmp")
            } else {
                planned_xmp.clone()
            };
            match xmp::build_xmp_for_item(&group.source_item, options.xmp_include_adjustments) {
                Some(xml) => {
                    if let Some(parent) = xmp_dest.parent()
                        && let Err(e) = std::fs::create_dir_all(parent)
                    {
                        report.xmp_failed += 1;
                        report.errors.push((
                            group.primary_source.to_string_lossy().to_string(),
                            format!("创建 XMP 目标目录失败: {e}"),
                        ));
                        continue;
                    }
                    match xmp::write_xmp_atomic_conflict_safe(&xmp_dest, &xml) {
                        Ok(_) => report.xmp_written += 1,
                        Err(e) => {
                            report.xmp_failed += 1;
                            report.errors.push((
                                group.primary_source.to_string_lossy().to_string(),
                                format!("写入 XMP 旁车失败: {e}"),
                            ));
                        }
                    }
                }
                None => report.xmp_skipped += 1,
            }
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::{ArchiveTemplatePreset, validate_archive_templates};
    use serde_json::json;
    use tempfile::TempDir;

    fn sample_item(
        path: PathBuf,
        stem: &str,
        species: Option<&str>,
        date: Option<&str>,
    ) -> ArchiveSourceItem {
        ArchiveSourceItem {
            primary_path: path,
            base_name: stem.to_string(),
            species: species.map(str::to_string),
            latin_name: species.map(|_| "Alcedo atthis".to_string()),
            date_taken: date.map(str::to_string),
            location: Some("紫金山".to_string()),
            province: Some("江苏省".to_string()),
            camera: Some("NIKON Z8".to_string()),
            file_size: 11,
            rating: 0,
            flag: None,
            color_label: None,
            keywords: Vec::new(),
            is_bird: None,
            metadata: None,
        }
    }

    #[test]
    fn test_render_target_all_presets_and_fallbacks() {
        let item = sample_item(
            PathBuf::from("/src/DSC_0001.JPG"),
            "DSC_0001",
            Some("普通翠鸟"),
            Some("2026:05:12 07:30:00"),
        );
        let (dir1, stem1) = render_archive_relative_target(
            ArchiveTemplatePreset::YearMonthSpecies.folder_template(),
            ArchiveTemplatePreset::YearMonthSpecies.filename_template(),
            &item,
            1,
        );
        assert_eq!(dir1, PathBuf::from("2026/05/普通翠鸟"));
        assert_eq!(stem1, "DSC_0001");
        let (dir2, stem2) = render_archive_relative_target(
            ArchiveTemplatePreset::SpeciesDate.folder_template(),
            ArchiveTemplatePreset::SpeciesDate.filename_template(),
            &item,
            1,
        );
        assert_eq!(dir2, PathBuf::from("普通翠鸟/2026-05-12"));
        assert_eq!(stem2, "DSC_0001");
        let (dir3, stem3) = render_archive_relative_target(
            ArchiveTemplatePreset::DateLocationSpecies.folder_template(),
            ArchiveTemplatePreset::DateLocationSpecies.filename_template(),
            &item,
            1,
        );
        assert_eq!(dir3, PathBuf::from("2026-05-12_紫金山/普通翠鸟"));
        assert_eq!(stem3, "DSC_0001");
        let (dir4, stem4) = render_archive_relative_target(
            ArchiveTemplatePreset::DateSpeciesSeq.folder_template(),
            ArchiveTemplatePreset::DateSpeciesSeq.filename_template(),
            &item,
            7,
        );
        assert_eq!(dir4, PathBuf::new());
        assert_eq!(stem4, "2026-05-12_普通翠鸟_007");
        let (dir_prov, _) =
            render_archive_relative_target("{province}/{species}", "{name}", &item, 1);
        assert_eq!(dir_prov, PathBuf::from("江苏省/普通翠鸟"));
        let missing = sample_item(PathBuf::from("/src/IMG_9.JPG"), "IMG_9", None, None);
        let (dir_m, _) =
            render_archive_relative_target("{year}/{month}/{species}", "{name}", &missing, 1);
        assert_eq!(dir_m, PathBuf::from("未知年份/未知月份/未识别"));
        assert!(validate_archive_templates("{year}/{species}", "{name}_{seq:4}").is_ok());
    }

    #[test]
    fn test_plan_and_execute_collision_siblings_xmp() {
        let src_dir = TempDir::new().unwrap();
        let dst_dir = TempDir::new().unwrap();
        let jpg_a = src_dir.path().join("DSC_001.JPG");
        let nef_a = src_dir.path().join("DSC_001.NEF");
        let jpg_b = src_dir.path().join("DSC_002.JPG");
        std::fs::write(&jpg_a, b"jpg-data-a").unwrap();
        std::fs::write(&nef_a, b"nef-data-a").unwrap();
        std::fs::write(&jpg_b, b"jpg-data-b").unwrap();

        let pre_dir = dst_dir.path().join("2026").join("05").join("普通翠鸟");
        std::fs::create_dir_all(&pre_dir).unwrap();
        std::fs::write(pre_dir.join("2026-05-12_普通翠鸟.JPG"), b"existing").unwrap();

        let mut item_a = sample_item(
            jpg_a.clone(),
            "DSC_001",
            Some("普通翠鸟"),
            Some("2026:05:12 07:30:00"),
        );
        item_a.rating = 5;
        item_a.color_label = Some("green".into());
        item_a.flag = Some("pick".into());
        item_a.metadata = Some(json!({
            "rating": 5,
            "color_label": "green",
            "flag": "pick",
            "is_bird": true,
            "subjects": [{ "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" }],
            "adjustments": { "exposure": 0.35, "contrast": 0, "saturation": 0, "shadows": 0, "highlights": 0, "temperature": 0, "tint": 0 },
        }));
        let item_nef = sample_item(
            nef_a.clone(),
            "DSC_001",
            Some("普通翠鸟"),
            Some("2026:05:12 07:30:00"),
        );
        let item_b = sample_item(
            jpg_b.clone(),
            "DSC_002",
            Some("普通翠鸟"),
            Some("2026:05:12 07:31:00"),
        );

        let items = vec![item_a, item_nef, item_b];
        let opts = ArchiveExportOptions {
            dest_root: dst_dir.path().to_path_buf(),
            folder_template: "{year}/{month}/{species}".into(),
            filename_template: "{date}_{species}".into(),
            include_siblings: true,
            generate_xmp: true,
            xmp_include_adjustments: true,
            start_seq: 1,
        };
        let plan = build_archive_plan(&items, &opts);
        assert_eq!(plan.groups.len(), 2);
        assert_eq!(plan.total_files, 3);
        assert_eq!(plan.sibling_files, 1);
        assert_eq!(plan.collision_count, 2);
        assert_eq!(plan.xmp_count, 2);
        assert_eq!(
            plan.groups[0].files[0].dest_path,
            pre_dir.join("2026-05-12_普通翠鸟_001.JPG")
        );
        assert_eq!(
            plan.groups[0].files[1].dest_path,
            pre_dir.join("2026-05-12_普通翠鸟_001.NEF")
        );
        assert_eq!(
            plan.groups[1].files[0].dest_path,
            pre_dir.join("2026-05-12_普通翠鸟_002.JPG")
        );

        let cancel = AtomicBool::new(false);
        let mut progress_hits = 0usize;
        let report = execute_archive_plan(&plan, &opts, &cancel, |_| progress_hits += 1);
        assert_eq!(progress_hits, 3);
        assert_eq!(report.copied_files, 3);
        assert_eq!(report.failed_files, 0);
        assert_eq!(report.xmp_written, 2);
        assert_eq!(report.xmp_skipped, 0);
        assert_eq!(std::fs::read(&jpg_a).unwrap(), b"jpg-data-a");
        assert_eq!(std::fs::read(&nef_a).unwrap(), b"nef-data-a");
        assert!(!src_dir.path().join("DSC_001.xmp").exists());
        assert_eq!(
            std::fs::read(pre_dir.join("2026-05-12_普通翠鸟.JPG")).unwrap(),
            b"existing"
        );
        assert_eq!(
            std::fs::read(pre_dir.join("2026-05-12_普通翠鸟_001.JPG")).unwrap(),
            b"jpg-data-a"
        );
        let xmp_content =
            std::fs::read_to_string(pre_dir.join("2026-05-12_普通翠鸟_001.xmp")).unwrap();
        assert!(xmp_content.contains("xmp:Rating=\"5\""));
        assert!(xmp_content.contains("普通翠鸟"));
        assert!(xmp_content.contains("Alcedo atthis"));
        assert!(xmp_content.contains("crs:Exposure2012=\"+0.35\""));
    }

    #[test]
    fn test_discover_siblings_skips_symlinks() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let src_dir = TempDir::new().unwrap();
            let secret_dir = TempDir::new().unwrap();
            let secret_file = secret_dir.path().join("secret.nef");
            std::fs::write(&secret_file, b"top-secret").unwrap();

            let primary = src_dir.path().join("DSC_100.JPG");
            let real_sibling = src_dir.path().join("DSC_100.ARW");
            let symlink_sibling = src_dir.path().join("DSC_100.NEF");
            std::fs::write(&primary, b"jpg").unwrap();
            std::fs::write(&real_sibling, b"arw").unwrap();
            symlink(&secret_file, &symlink_sibling).unwrap();

            let mut cache = HashMap::new();
            let found = discover_siblings(&primary, &mut cache);
            let paths: Vec<PathBuf> = found.into_iter().map(|(p, _)| p).collect();
            assert!(paths.contains(&primary));
            assert!(paths.contains(&real_sibling));
            assert!(
                !paths.contains(&symlink_sibling),
                "symlink sibling must be skipped: {paths:?}"
            );
        }
    }

    #[test]
    fn test_toctou_commit_never_overwrites_existing_target() {
        let src_dir = TempDir::new().unwrap();
        let dst_dir = TempDir::new().unwrap();
        let src = src_dir.path().join("DSC_001.JPG");
        std::fs::write(&src, b"new-photo-bytes").unwrap();

        let item = sample_item(
            src.clone(),
            "DSC_001",
            Some("普通翠鸟"),
            Some("2026:05:12 07:30:00"),
        );
        let opts = ArchiveExportOptions {
            dest_root: dst_dir.path().to_path_buf(),
            folder_template: "{species}".into(),
            filename_template: "{name}".into(),
            include_siblings: false,
            generate_xmp: false,
            xmp_include_adjustments: false,
            start_seq: 1,
        };
        let plan = build_archive_plan(&[item], &opts);
        let planned_dst = plan.groups[0].files[0].dest_path.clone();

        // 模拟规划之后、执行之前外部并发创建了同名目标文件（TOCTOU）
        std::fs::create_dir_all(planned_dst.parent().unwrap()).unwrap();
        std::fs::write(&planned_dst, b"precious-existing-data").unwrap();

        let cancel = AtomicBool::new(false);
        let report = execute_archive_plan(&plan, &opts, &cancel, |_| {});
        assert_eq!(report.copied_files, 1);
        assert_eq!(report.failed_files, 0);
        // 原文件完好无损，新文件顺延到 _001
        assert_eq!(
            std::fs::read(&planned_dst).unwrap(),
            b"precious-existing-data"
        );
        assert_eq!(
            std::fs::read(planned_dst.with_file_name("DSC_001_001.JPG")).unwrap(),
            b"new-photo-bytes"
        );
    }

    #[test]
    fn test_copy_file_streaming_atomic_and_cleans_temp_on_failure() {
        let src_dir = TempDir::new().unwrap();
        let dst_dir = TempDir::new().unwrap();
        let src = src_dir.path().join("big.bin");
        let payload: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &payload).unwrap();
        let dst = dst_dir.path().join("copy.bin");
        copy_file_streaming(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        // 再次复制到同一路径必须拒绝覆盖且不残留临时文件
        assert!(copy_file_streaming(&src, &dst).is_err());
        let entries: Vec<String> = std::fs::read_dir(dst_dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["copy.bin".to_string()], "不应残留临时文件");

        // 目标为已存在目录导致提交失败时，临时文件必须清理
        let bad_dst = dst_dir.path().join("target_dir");
        std::fs::create_dir(&bad_dst).unwrap();
        assert!(copy_file_streaming(&src, &bad_dst).is_err());
        let leftovers: Vec<String> = std::fs::read_dir(dst_dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "失败后残留临时文件: {leftovers:?}");
    }
}
