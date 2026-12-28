//! 目录扫描与缩略图任务（数据层）。
//!
//! - [`scan_directory_cancellable`]：调用 `photo_engine::scanner` 扫描目录，同步 `folder_db`，
//!   回填 xmp / 关键词 / EXIF / 识别 / 画质 / 标签 / 调整标记，产物是 `ScanOutput`。
//! - [`ScanOutput::apply`]：把扫描结果写入 pitta-state（`State`），经 `commit_from_task` 在引擎线程执行。
//! - [`run_thumbnails`]：用 `pitta_imaging::ImageManager` 生成缩略图并缓存到 `State::thumbs`，可取消。
//!
//! 本模块只写数据层，不创建线程、不依赖 nsh；任务执行器由调用方注入。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use photo_domain::{CaptureMeta, FilterCriteria};
use photo_engine::folder_db::{ExifCacheRow, FileEntry, FolderDb};
use photo_engine::scanner;
use pitta_imaging::{EncodedImage, ImageManager, THUMB_SIZE_GRID};

use pitta_state::{Applied, RevisionDomain, State};

/// 扫描参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    /// 要扫描的目录。
    pub dir: PathBuf,
    /// 是否递归子目录。
    pub recursive: bool,
    /// 是否跳过 RAW（可移动设备或 RAW 解码插件未启用时为 true）。
    pub skip_raw: bool,
}

impl ScanRequest {
    /// 构造扫描参数（默认单层、不跳过 RAW）。
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            recursive: false,
            skip_raw: false,
        }
    }

    /// 是否递归扫描。
    pub fn with_recursive(mut self, recursive: bool) -> Self {
        self.recursive = recursive;
        self
    }

    /// 是否跳过 RAW。
    pub fn with_skip_raw(mut self, skip_raw: bool) -> Self {
        self.skip_raw = skip_raw;
        self
    }

    /// 扫描模式提示：可移动设备上默认跳过 RAW。
    pub fn with_removable_awareness(mut self) -> Self {
        let removable = photo_engine::removable::drive_of_path(&self.dir).is_some();
        self.skip_raw |= removable;
        self
    }
}

/// 扫描输出：照片清单与文件夹库。
pub struct ScanOutput {
    /// 照片清单（已回填元数据）。
    pub items: Vec<CaptureMeta>,
    /// 文件夹级 SQLite 库（只读或可写打开，取决于可移动设备）。
    pub folder_db: Option<FolderDb>,
    /// 扫描目录。
    pub dir: PathBuf,
    /// 照片数量。
    pub total: usize,
    /// 视频数量。
    pub videos: usize,
    /// 录音数量。
    pub audios: usize,
    /// 0 字节源文件数量。
    pub empty_sources: usize,
    /// 实际生效的递归模式（非递归扫描为空并自动回退递归时为 `true`）。
    pub recursive: bool,
    /// 实际生效的跳过 RAW 标记。
    pub skip_raw: bool,
}

impl ScanOutput {
    /// 把扫描结果写入 State：设置目录、清单、文件夹库与扫描模式标记并重算管线。
    /// 同目录刷新（`RescanDirectory`）时按 `primary_path` 保留仍存在照片的选中集与锚点。
    ///
    /// 返回 Applied：Library、Pipeline、Selection、View 四个域。
    pub fn apply(self, state: &mut State) -> Applied {
        let same_dir = state
            .current_dir
            .as_deref()
            .is_some_and(|cur| cur == self.dir.as_path());
        let prev_selected_paths: Vec<String> = if same_dir {
            state
                .selected_indices
                .iter()
                .filter_map(|&idx| state.items.get(idx).map(|m| m.primary_path.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let prev_anchor_path: Option<String> = if same_dir {
            state
                .anchor_index
                .and_then(|idx| state.items.get(idx))
                .map(|m| m.primary_path.clone())
        } else {
            None
        };

        state.current_dir = Some(self.dir);
        state.refresh_subdirs();
        state.items = self.items;
        state.folder_db = self.folder_db;
        state.scan_recursive = self.recursive;
        state.scan_skip_raw = self.skip_raw;
        state.selected_indices.clear();
        state.anchor_index = None;
        if same_dir && !prev_selected_paths.is_empty() {
            let mut path_to_idx: HashMap<&str, usize> =
                HashMap::with_capacity(state.items.len());
            for (idx, meta) in state.items.iter().enumerate() {
                path_to_idx.insert(meta.primary_path.as_str(), idx);
            }
            for p in &prev_selected_paths {
                if let Some(&idx) = path_to_idx.get(p.as_str())
                    && !state.selected_indices.contains(&idx)
                {
                    state.selected_indices.push(idx);
                }
            }
            if let Some(ref anchor_p) = prev_anchor_path {
                state.anchor_index = path_to_idx.get(anchor_p.as_str()).copied();
            }
            if state.anchor_index.is_none() {
                state.anchor_index = state.selected_indices.first().copied();
            }
        }
        state.refresh_lifer_highlights();
        state.recompute_pipeline();
        let mut applied = Applied::domain(RevisionDomain::Library);
        applied.insert(RevisionDomain::Pipeline);
        applied.insert(RevisionDomain::Selection);
        applied.insert(RevisionDomain::View);
        applied
    }
}

/// 扫描中的错误。
#[derive(Debug)]
pub enum ScanTaskError {
    /// 任务被取消。
    Cancelled,
    /// 扫描引擎报错。
    Engine(String),
    /// IO 错误。
    Io(String),
}

impl std::fmt::Display for ScanTaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanTaskError::Cancelled => write!(f, "已取消"),
            ScanTaskError::Engine(msg) => write!(f, "扫描失败: {msg}"),
            ScanTaskError::Io(msg) => write!(f, "扫描 IO 失败: {msg}"),
        }
    }
}

impl std::error::Error for ScanTaskError {}

/// 扫描进度回调：`(done, total, current_path_or_stage)`。
pub type ScanProgress = Arc<dyn Fn(u64, Option<u64>, Option<&str>) + Send + Sync>;

/// 执行一次目录扫描（可取消）。
///
/// 1. 打开 `.pt/data.db`（可移动设备只读打开，绝不写卡）。
/// 2. 调用 `photo_engine::scanner` 扫描目录。
/// 3. 同步 folder_db 文件登记，回填 XMP / 关键词 / EXIF / 识别 / 画质 / 标签 / 调整标记。
/// 4. 返回 `ScanOutput`，由调用方经 `commit_from_task` 写入 State。
pub fn scan_directory_cancellable(
    request: &ScanRequest,
    cancel: Option<&AtomicBool>,
    progress: Option<&ScanProgress>,
) -> Result<ScanOutput, ScanTaskError> {
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    if cancelled() {
        return Err(ScanTaskError::Cancelled);
    }
    let dir = &request.dir;
    let is_removable = photo_engine::removable::drive_of_path(dir).is_some();
    if let Some(p) = progress {
        p(0, None, Some("正在扫描文件"));
    }
    let folder_db = if is_removable {
        FolderDb::open_readonly_in_dir(dir)
            .ok()
            .flatten()
            .map(|db| db.with_subdir_routing())
    } else {
        FolderDb::open_in_dir(dir)
            .ok()
            .map(|db| db.with_subdir_routing())
    };
    if cancelled() {
        return Err(ScanTaskError::Cancelled);
    }
    let options = scanner::ScanOptions {
        skip_raw: request.skip_raw,
        ..Default::default()
    };
    let filter = FilterCriteria::default();
    let mut effective_recursive = request.recursive;
    let mut captures = if request.recursive {
        scanner::scan_directory_recursive_with(dir, &filter, None, options)
    } else {
        scanner::scan_directory_with(dir, &filter, None, options)
    }
    .map_err(|e| ScanTaskError::Engine(e.to_string()))?;
    if !request.recursive && captures.is_empty() && !cancelled() {
        let fallback = scanner::scan_directory_recursive_with(dir, &filter, None, options)
            .map_err(|e| ScanTaskError::Engine(e.to_string()))?;
        if !fallback.is_empty() {
            captures = fallback;
            effective_recursive = true;
        }
    }
    if cancelled() {
        return Err(ScanTaskError::Cancelled);
    }
    if let Some(p) = progress {
        p(
            captures.len() as u64,
            Some(captures.len() as u64),
            Some("正在读取元数据"),
        );
    }

    // 构建文件指纹与 folder_db 登记项（递归时按直接父目录路由到各自子目录库）。
    let mut entries: Vec<FileEntry> = Vec::new();
    let mut fingerprints: HashMap<String, (u64, i64)> = HashMap::new();
    for f in captures.iter().flat_map(|c| c.source_files.iter()) {
        let Ok(rel) = f.path.strip_prefix(dir) else {
            continue;
        };
        let Some(meta) = std::fs::metadata(&f.path).ok() else {
            continue;
        };
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let full_key = f.path.to_string_lossy().to_string();
        fingerprints.insert(full_key, (meta.len(), mtime_ns));
        entries.push(FileEntry {
            full_path: f.path.clone(),
            rel_path: rel.to_string_lossy().replace('\\', "/"),
            file_size: meta.len(),
            mtime_ns,
            format: f.format.clone(),
        });
    }
    let mut sub_entries_by_dir: HashMap<PathBuf, Vec<FileEntry>> = HashMap::new();
    let mut root_entries: Vec<FileEntry> = Vec::new();
    for entry in &entries {
        let parent = entry.full_path.parent().unwrap_or(dir);
        if parent == dir {
            root_entries.push(FileEntry {
                full_path: entry.full_path.clone(),
                rel_path: entry.rel_path.clone(),
                file_size: entry.file_size,
                mtime_ns: entry.mtime_ns,
                format: entry.format.clone(),
            });
        } else if let Some(file_name) = entry.full_path.file_name() {
            sub_entries_by_dir
                .entry(parent.to_path_buf())
                .or_default()
                .push(FileEntry {
                    full_path: entry.full_path.clone(),
                    rel_path: file_name.to_string_lossy().to_string(),
                    file_size: entry.file_size,
                    mtime_ns: entry.mtime_ns,
                    format: entry.format.clone(),
                });
        }
    }
    if !is_removable && let Some(db) = &folder_db {
        let _ = db.sync_with_scan(&root_entries, &|_, _| {});
        for (sub_dir, sub_entries) in &sub_entries_by_dir {
            if let Some(sub_db) = db.open_routed_dir(sub_dir) {
                let _ = sub_db.sync_with_scan(sub_entries, &|_, _| {});
            }
        }
    }
    if cancelled() {
        return Err(ScanTaskError::Cancelled);
    }

    // 读取 folder_db 的各表（父库兜底，各子目录库按前缀覆盖）。
    let mut xmp_rows = folder_db
        .as_ref()
        .and_then(|db| db.all_xmp_meta().ok())
        .unwrap_or_default();
    let mut keyword_rows = folder_db
        .as_ref()
        .and_then(|db| db.all_keywords().ok())
        .unwrap_or_default();
    let mut exif_rows: HashMap<String, ExifCacheRow> = folder_db
        .as_ref()
        .and_then(|db| db.all_exif().ok())
        .unwrap_or_default();
    let mut media_info_rows = folder_db
        .as_ref()
        .and_then(|db| db.all_media_info().ok())
        .unwrap_or_default();
    if let Some(db) = &folder_db {
        for sub_dir in sub_entries_by_dir.keys() {
            let Ok(prefix) = sub_dir.strip_prefix(dir) else {
                continue;
            };
            let prefix_norm = prefix.to_string_lossy().replace('\\', "/");
            let Some(sub_db) = db.open_routed_dir(sub_dir) else {
                continue;
            };
            if let Ok(rows) = sub_db.all_xmp_meta() {
                for (k, v) in rows {
                    xmp_rows.insert(format!("{prefix_norm}/{k}"), v);
                }
            }
            if let Ok(rows) = sub_db.all_keywords() {
                for (k, v) in rows {
                    keyword_rows.insert(format!("{prefix_norm}/{k}"), v);
                }
            }
            if let Ok(rows) = sub_db.all_exif() {
                for (k, v) in rows {
                    exif_rows.insert(format!("{prefix_norm}/{k}"), v);
                }
            }
            if let Ok(rows) = sub_db.all_media_info() {
                for (k, v) in rows {
                    media_info_rows.insert(format!("{prefix_norm}/{k}"), v);
                }
            }
        }
    }

    let mut metas: Vec<CaptureMeta> = captures
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut meta = CaptureMeta::from_capture(c, i);
            let primary = &c.source_files[c.primary_index];
            let full_key = primary.path.to_string_lossy().to_string();
            let rel_key = primary
                .path
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| full_key.clone());
            if let Some(xmp) = xmp_rows.get(&rel_key).or_else(|| xmp_rows.get(&full_key)) {
                meta.enrich_with_xmp(xmp);
            }
            if let Some(kws) = keyword_rows
                .get(&rel_key)
                .or_else(|| keyword_rows.get(&full_key))
            {
                meta.enrich_with_keywords(kws);
            }
            if let Some(&(size, mtime_ns)) = fingerprints.get(&full_key)
                && let Some(row) = exif_rows.get(&rel_key).or_else(|| exif_rows.get(&full_key))
                && row.file_size == size as i64
                && row.mtime_ns == mtime_ns
            {
                meta.enrich_with_exif(&row.exif);
            }
            if meta.is_non_image()
                && let Some(&(size, mtime_ns)) = fingerprints.get(&full_key)
                && let Some(row) = media_info_rows
                    .get(&rel_key)
                    .or_else(|| media_info_rows.get(&full_key))
                && row.file_size == size as i64
                && row.mtime_ns == mtime_ns
            {
                meta.enrich_with_media_info(&row.info);
            }
            meta
        })
        .collect();

    // 识别、画质、标签与调整标记回填。
    if let Some(db) = &folder_db {
        let mut rec_map: HashMap<String, photo_domain::Recognition> = HashMap::new();
        let mut quality_map: HashMap<String, photo_domain::QualityMetrics> = HashMap::new();
        let mut tag_map: HashMap<String, Vec<photo_domain::PhotoTag>> = HashMap::new();
        if let Ok(recs) = db.all_recognitions() {
            for (rel, rec) in recs {
                rec_map.insert(rel, rec);
            }
        }
        if let Ok(quals) = db.all_quality() {
            for (rel, q) in quals {
                quality_map.insert(rel, q);
            }
        }
        if let Ok(tags) = db.all_photo_tags() {
            for (rel, list) in tags {
                tag_map.insert(rel, list);
            }
        }
        for sub_dir in sub_entries_by_dir.keys() {
            let Ok(prefix) = sub_dir.strip_prefix(dir) else {
                continue;
            };
            let prefix_norm = prefix.to_string_lossy().replace('\\', "/");
            if let Some(sub_db) = db.open_routed_dir(sub_dir) {
                if let Ok(sub_recs) = sub_db.all_recognitions() {
                    for (k, rec) in sub_recs {
                        rec_map.insert(format!("{prefix_norm}/{k}"), rec);
                    }
                }
                if let Ok(sub_quals) = sub_db.all_quality() {
                    for (k, q) in sub_quals {
                        quality_map.insert(format!("{prefix_norm}/{k}"), q);
                    }
                }
                if let Ok(sub_tags) = sub_db.all_photo_tags() {
                    for (k, list) in sub_tags {
                        tag_map.insert(format!("{prefix_norm}/{k}"), list);
                    }
                }
            }
        }
        for meta in metas.iter_mut() {
            let primary_path = Path::new(&meta.primary_path);
            let rel = primary_path
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if let Some(r) = rec_map.get(rel.as_str()) {
                meta.enrich_with_recognition(r);
            }
            if meta.quality_score.is_none()
                && let Some(q) = quality_map.get(rel.as_str())
            {
                meta.enrich_with_quality(q);
            }
            if let Some(tags) = tag_map.remove(rel.as_str()) {
                meta.enrich_with_tags(tags);
            }
        }
        let mut adj_map = db.all_adjustments().unwrap_or_default();
        for sub_dir in sub_entries_by_dir.keys() {
            let Ok(prefix) = sub_dir.strip_prefix(dir) else {
                continue;
            };
            let prefix_norm = prefix.to_string_lossy().replace('\\', "/");
            if let Some(sub_db) = db.open_routed_dir(sub_dir)
                && let Ok(sub_adj) = sub_db.all_adjustments()
            {
                for (k, params) in sub_adj {
                    adj_map.insert(format!("{prefix_norm}/{k}"), params);
                }
            }
        }
        for meta in metas.iter_mut() {
            let rel = Path::new(&meta.primary_path)
                .strip_prefix(dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if let Some(params) = adj_map
                .get(&rel)
                .or_else(|| adj_map.get(&meta.primary_path))
            {
                meta.has_adjustments = !params.is_neutral();
                meta.has_crop = !params.crop.is_identity();
                meta.crop_hash = if meta.has_crop {
                    params.crop.cache_hash()
                } else {
                    0
                };
            }
        }
    }

    if cancelled() {
        return Err(ScanTaskError::Cancelled);
    }
    let videos = metas.iter().filter(|m| m.is_video()).count();
    let audios = metas.iter().filter(|m| m.is_audio()).count();
    let empty_sources = metas.iter().filter(|m| m.is_empty_source()).count();
    if let Some(p) = progress {
        p(metas.len() as u64, Some(metas.len() as u64), None);
    }
    Ok(ScanOutput {
        total: metas.len(),
        items: metas,
        folder_db,
        dir: dir.clone(),
        videos,
        audios,
        empty_sources,
        recursive: effective_recursive,
        skip_raw: request.skip_raw,
    })
}

/// 缩略图任务的结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ThumbBatchOutcome {
    /// 已就绪（生成或命中缓存）的缩略图数量。
    pub ready: usize,
    /// 失败数量。
    pub failed: usize,
    /// 因取消提前停止。
    pub cancelled: bool,
}

/// 为目录内照片批量生成缩略图并写入缓存（可取消）。
///
/// - 使用调用方提供的 `ImageManager`（缓存目录由调用方设置）。
/// - 命中 `State::thumbs` 或磁盘缓存时不重复解码。
/// - 跳过视频、录音与 0 字节源文件。
/// - 每处理一张调用一次 `progress(done, total, current_path)`。
pub fn run_thumbnails(
    state: &mut State,
    manager: &ImageManager,
    size: u32,
    cancel: Option<&AtomicBool>,
    progress: Option<&dyn Fn(usize, usize, &str)>,
) -> ThumbBatchOutcome {
    let mut outcome = ThumbBatchOutcome::default();
    let items: Vec<(String, Option<u64>)> = state
        .items
        .iter()
        .filter(|m| !m.is_video() && !m.is_audio() && !m.is_empty_source())
        .map(|m| (m.primary_path.clone(), m.file_size))
        .collect();
    let total = items.len();
    for (done, (path, file_size)) in items.into_iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            outcome.cancelled = true;
            break;
        }
        if let Some(p) = progress {
            p(done, total, &path);
        }
        if let Some(hit) = state.cached_thumb_path(&path, file_size, size)
            && hit.is_file()
        {
            outcome.ready += 1;
            continue;
        }
        let Some(source) = source_file_of_path(&path, file_size) else {
            outcome.failed += 1;
            continue;
        };
        match manager.ensure_thumb(&source, size, cancel) {
            Ok(thumb) => {
                state.remember_thumb_path(&path, file_size, size, thumb);
                outcome.ready += 1;
            }
            Err(err) if pitta_imaging::is_cancelled_err(&err) => {
                outcome.cancelled = true;
                break;
            }
            Err(_) => outcome.failed += 1,
        }
    }
    if let Some(p) = progress {
        p(outcome.ready + outcome.failed, total, "");
    }
    outcome
}

/// 从路径与文件大小构造引擎侧 `SourceFile`（扩展名无法识别时返回 None）。
pub fn source_file_of_path(path: &str, file_size: Option<u64>) -> Option<photo_domain::SourceFile> {
    let p = PathBuf::from(path);
    let ext = p.extension()?.to_str()?;
    let format = photo_domain::ImageFormat::from_extension(ext)?;
    Some(photo_domain::SourceFile {
        path: p,
        format,
        file_size,
    })
}

/// 读取缩略图字节并转成 `EncodedImage`（JPEG）。
pub fn read_thumb_encoded(path: &Path) -> Option<EncodedImage> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(EncodedImage::jpeg(bytes))
}

/// 缩略图缓存目录（集中缓存，避免写照片目录）。
pub fn default_thumb_cache_dir() -> Option<PathBuf> {
    photo_config::thumb_cache_dir().ok()
}

/// 预置的网格缩略图边长（与 photo-ui 同口径）。
pub const GRID_THUMB_SIZE: u32 = THUMB_SIZE_GRID;

/// 扫描请求的默认构造：目录 + 单层 + 可移动设备判定。
pub fn default_scan_request(dir: &Path) -> ScanRequest {
    ScanRequest::new(dir).with_removable_awareness()
}
