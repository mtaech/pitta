//! 文件夹导入与批量导出任务（可取消、进度回调、防路径穿越、冲突策略）。
//!
//! 复用了既有能力：
//! - 导入规划与执行回接 [`photo_engine::ingest`]（画面组 RAW+JPG+XMP 共享序号与冲突后缀、64KB 头部真 EXIF 日期、
//!   跨会话账本 L1/L2 快哈希去重、源 `.pt/data.db` 只读元数据迁移、`import-thumbs` 缓存衔接、256KB 流式拷贝与空间预检）。
//! - 冲突策略复用 [`crate::file_ops::OnConflict`]（导出别名 [`ConflictPolicy`]）。
//! - 图片烘焙/缩放/色调与 JPEG/PNG 编码复用 [`photo_engine::convert`]；TIFF 通过 `image` crate 编码。

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Local};
use photo_domain::{AdjustParams, ImageFormat, SourceFile};
use photo_engine::convert::{ConvertError, bake_rgb8, encode_rgb8_to_file};
use photo_engine::ingest::{
    self, ImportConflictPolicy, ImportFileOutcome, ImportPlan, ImportPlanExtOptions,
    ImportPlanOptions, ImportSubdirLayout, PlanAction,
};
use photo_engine::ops::copy_file_to;
use photo_engine::template::{NameTemplateContext, render_name_template, sanitize_filename};
use photo_engine::undo::UndoOp;

use crate::cancel::CancelToken;
pub use crate::file_ops::OnConflict as ConflictPolicy;
use crate::scan::GRID_THUMB_SIZE;

/// 导入模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImportMode {
    /// 复制源文件到目标目录（默认）。
    #[default]
    Copy,
    /// 移动源文件到目标目录（只读介质或未显式放行的可移动介质拒绝删源）。
    Move,
}

impl ImportMode {
    /// 从字符串解析导入模式（大小写不敏感）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "copy" => Some(Self::Copy),
            "move" => Some(Self::Move),
            _ => None,
        }
    }
}

/// 导入目标子目录组织规则。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(non_camel_case_types)]
pub enum SubdirRule {
    /// 不建子目录，平铺到目标根目录（默认）。
    #[default]
    None,
    /// 保留源目录相对结构。
    PreserveSource,
    /// 按真 EXIF 拍摄日期（无 EXIF 回退修改时间）建子目录：`YYYY-MM-DD`。
    Date,
    /// 按拍摄年月建子目录：`YYYY/MM`。
    YearMonth,
    /// 按拍摄年/日期建子目录：`YYYY/YYYY-MM-DD`。
    ByDateY_Ymd,
    /// 按拍摄年/月/日建子目录：`YYYY/MM/DD`。
    ByDateYmd,
}

impl SubdirRule {
    /// 从字符串解析子目录规则（大小写不敏感；旧值 `"species"` 平滑降级为 `PreserveSource`）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" | "flat" | "" => Some(Self::None),
            "preserve_source" | "preserve" => Some(Self::PreserveSource),
            "date" | "date_flat" | "ymd" | "by_date_flat" => Some(Self::Date),
            "year_month" | "yearmonth" | "ym" | "date_ym" => Some(Self::YearMonth),
            "by_date_y_ymd" | "y_ymd" | "date_y_ymd" => Some(Self::ByDateY_Ymd),
            "by_date_ymd" | "date_ymd" => Some(Self::ByDateYmd),
            "species" | "taxon" => Some(Self::PreserveSource),
            _ => None,
        }
    }

    /// 稳定机器标识。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PreserveSource => "preserve_source",
            Self::Date => "date",
            Self::YearMonth => "year_month",
            Self::ByDateY_Ymd => "by_date_y_ymd",
            Self::ByDateYmd => "by_date_ymd",
        }
    }
}

/// 导入请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRequest {
    /// 源目录。
    pub source: PathBuf,
    /// 目标目录。
    pub dest: PathBuf,
    /// 文件名模板（支持 `{date}`、`{name}`、`{seq}`、`{seq:N}` 等；空串回退 `{name}`）。
    pub template: String,
    /// 目标文件冲突策略。
    pub on_conflict: ConflictPolicy,
    /// 是否递归扫描子目录。
    pub recursive: bool,
    /// 导入模式（复制 / 移动；只读介质或未显式放行的可移动介质拒绝删源）。
    pub mode: ImportMode,
    /// 目标子目录组织规则。
    pub subdir_rule: SubdirRule,
    /// 可选的源文件路径白名单（`None` 表示扫描整个源目录）。
    pub selected_paths: Option<Vec<String>>,
    /// 是否启用跨会话导入账本（L1/L2）与目标同内容快哈希去重。
    pub skip_duplicates: bool,
    /// 是否自动配对同目录同 stem 的 RAW 与 `.xmp` sidecar 共享序号与冲突后缀。
    pub pair_raw_and_xmp: bool,
    /// 是否显式允许可写外置移动硬盘执行 `Move`（只读介质恒拒绝 `Move`）。
    pub allow_writable_removable_move: bool,
    /// 可选跨会话导入账本路径（如 `<config_dir>/import_ledger.db`）。
    pub ledger_path: Option<PathBuf>,
    /// 可选导入审阅零写卡缩略图缓存目录（如 `<config_dir>/import-thumbs`）。
    pub import_thumb_cache_dir: Option<PathBuf>,
    /// 可选目标缩略图缓存目录（`None` 时回退 `<dest>/.pt/thumbs`）。
    pub dest_thumb_cache_dir: Option<PathBuf>,
}

impl Default for ImportRequest {
    fn default() -> Self {
        Self {
            source: PathBuf::new(),
            dest: PathBuf::new(),
            template: "{name}".to_string(),
            on_conflict: ConflictPolicy::Rename,
            recursive: true,
            mode: ImportMode::Copy,
            subdir_rule: SubdirRule::None,
            selected_paths: None,
            skip_duplicates: true,
            pair_raw_and_xmp: true,
            allow_writable_removable_move: false,
            ledger_path: None,
            import_thumb_cache_dir: None,
            dest_thumb_cache_dir: None,
        }
    }
}

impl ImportRequest {
    /// 以默认导入选项构造指定 `source` 与 `dest` 的请求。
    pub fn new(source: impl Into<PathBuf>, dest: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            dest: dest.into(),
            ..Self::default()
        }
    }
}

/// 只读导入预检汇总（不写任何文件、不创建目标目录、绝不在源盘建 `.pt/`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlanSummary {
    pub to_transfer_groups: usize,
    pub to_transfer_files: usize,
    pub duplicate_count: usize,
    pub conflict_count: usize,
    pub total_bytes: u64,
    pub available_bytes: Option<u64>,
    pub insufficient_space: bool,
    pub sample_destination: Option<PathBuf>,
    pub is_source_removable: bool,
    pub is_source_read_only: bool,
}

/// 导入报告。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportReport {
    /// 成功导入文件数。
    pub imported: usize,
    /// 因去重或冲突跳过的文件数。
    pub skipped: usize,
    /// 失败文件数。
    pub failed: usize,
    /// 是否因取消提前终止（已完成的条目仍保留在 `outputs` 与 `undo_ops` 中）。
    pub cancelled: bool,
    /// 已写出的目标文件路径（按执行顺序）。
    pub outputs: Vec<PathBuf>,
    /// 已成功传输的 `(源文件路径, 目标文件路径)` 映射（用于衔接读卡器临时识别会话到目标目录）。
    pub transferred_pairs: Vec<(PathBuf, PathBuf)>,
    /// 失败原因列表。
    pub errors: Vec<String>,
    /// 对应的撤销操作日志（可供上层写入 `op_journal`）。
    pub undo_ops: Vec<UndoOp>,
    /// 从源 `.pt/data.db` 迁移写入目标 `.pt/data.db` 的元数据记录数。
    pub written_metadata: usize,
    /// 从 `import-thumbs` 衔接至目标缩略图缓存的数量。
    pub carried_thumbs: usize,
    /// 实际传输总字节数。
    pub bytes_transferred: u64,
}

/// 导出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg,
    Png,
    Tiff,
    Original,
}

impl ExportFormat {
    /// 从字符串解析导出格式（大小写不敏感）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "png" => Some(Self::Png),
            "tif" | "tiff" => Some(Self::Tiff),
            "original" | "orig" | "raw" => Some(Self::Original),
            _ => None,
        }
    }

    /// 输出扩展名（不含点）；`Original` 保留源文件扩展名故返回空串。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Tiff => "tif",
            Self::Original => "",
        }
    }
}

/// 导出范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    Selected,
    Filtered,
    All,
}

impl ExportScope {
    /// 从字符串解析导出范围（大小写不敏感）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "selected" => Some(Self::Selected),
            "filtered" => Some(Self::Filtered),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// 单个导出项。
#[derive(Debug, Clone)]
pub struct ExportItem {
    /// 源文件路径。
    pub path: PathBuf,
    /// 展示名/基名（空串时回退源文件 file_stem）。
    pub name: String,
    /// 调整参数（导出非 `Original` 格式时烘焙到输出图像）。
    pub adjust: AdjustParams,
    /// 物种名（用于命名模板 `{species}`）。
    pub species: Option<String>,
    /// 相机型号（用于命名模板 `{camera}`）。
    pub camera: Option<String>,
    /// 拍摄日期（用于命名模板 `{date}` 等；空时回退文件修改时间）。
    pub date_taken: Option<String>,
}

/// 导出请求。
#[derive(Debug, Clone)]
pub struct ExportRequest {
    /// 输出目录。
    pub dest: PathBuf,
    /// 目标格式。
    pub format: ExportFormat,
    /// JPEG 质量（1..=100，执行前钳制）。
    pub quality: u8,
    /// 输出长边上限（None 或 Some(0) 表示原尺寸，不放大）。
    pub long_edge: Option<u32>,
    /// 输出文件名模板（空串回退 `{name}`）。
    pub template: String,
    /// 待导出条目清单。
    pub items: Vec<ExportItem>,
    /// 是否启用 AI 降噪增强（无推理驱动时安全回退并在 `ExportReport::notes` 说明）。
    pub ai_denoise: bool,
    /// 是否启用 AI 超分增强（无推理驱动时安全回退并在 `ExportReport::notes` 说明）。
    pub ai_upscale: bool,
}

/// 导出报告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportReport {
    /// 成功导出文件数。
    pub exported: usize,
    /// 跳过条目数（如非图像媒体或自拷贝）。
    pub skipped: usize,
    /// 失败条目数。
    pub failed: usize,
    /// 是否因取消提前终止（已完成的条目仍保留在 `outputs` 中）。
    pub cancelled: bool,
    /// 已写出的输出文件路径（按执行顺序）。
    pub outputs: Vec<PathBuf>,
    /// 失败原因列表。
    pub errors: Vec<String>,
    /// 非致命提示（如请求的 AI 增强无推理驱动已安全回退）。
    pub notes: Vec<String>,
}

/// 导入/导出前置错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportExportError {
    /// 无效路径或参数。
    InvalidPath(String),
    /// 目录创建或读取等 IO 错误。
    Io(String),
    /// 操作被取消。
    Cancelled,
}

impl std::fmt::Display for ImportExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath(msg) => write!(f, "无效路径: {msg}"),
            Self::Io(msg) => write!(f, "IO 错误: {msg}"),
            Self::Cancelled => write!(f, "已取消"),
        }
    }
}

impl std::error::Error for ImportExportError {}

fn to_engine_import_mode(mode: ImportMode) -> ingest::ImportMode {
    match mode {
        ImportMode::Copy => ingest::ImportMode::Copy,
        ImportMode::Move => ingest::ImportMode::Move,
    }
}

fn to_engine_conflict_policy(policy: ConflictPolicy) -> ImportConflictPolicy {
    match policy {
        ConflictPolicy::Rename => ImportConflictPolicy::Rename,
        ConflictPolicy::Skip => ImportConflictPolicy::Skip,
        ConflictPolicy::Overwrite => ImportConflictPolicy::Overwrite,
    }
}

fn to_engine_subdir_layout(
    rule: SubdirRule,
) -> (photo_engine::template::SubdirRule, ImportSubdirLayout) {
    match rule {
        SubdirRule::None => (
            photo_engine::template::SubdirRule::Flat,
            ImportSubdirLayout::Flat,
        ),
        SubdirRule::PreserveSource => (
            photo_engine::template::SubdirRule::PreserveSource,
            ImportSubdirLayout::PreserveSource,
        ),
        SubdirRule::Date => (
            photo_engine::template::SubdirRule::ByDateFlat,
            ImportSubdirLayout::ByDateFlat,
        ),
        SubdirRule::YearMonth => (
            photo_engine::template::SubdirRule::ByDateYmd,
            ImportSubdirLayout::YearMonth,
        ),
        SubdirRule::ByDateY_Ymd => (
            photo_engine::template::SubdirRule::ByDateY_Ymd,
            ImportSubdirLayout::ByDateY_Ymd,
        ),
        SubdirRule::ByDateYmd => (
            photo_engine::template::SubdirRule::ByDateYmd,
            ImportSubdirLayout::ByDateYmd,
        ),
    }
}

fn build_engine_import_plan(
    req: &ImportRequest,
    cancel: &CancelToken,
) -> Result<ImportPlan, ImportExportError> {
    if !req.source.is_dir() {
        return Err(ImportExportError::InvalidPath(format!(
            "源目录不存在或不是目录: {}",
            req.source.display()
        )));
    }
    if req.dest.as_os_str().is_empty() {
        return Err(ImportExportError::InvalidPath(
            "目标目录不能为空".to_string(),
        ));
    }

    let dest_canon = std::fs::canonicalize(&req.dest).ok();
    let mut files = Vec::new();
    if let Some(selected) = req.selected_paths.as_deref() {
        collect_selected_media_files(
            &req.source,
            selected,
            dest_canon.as_deref(),
            cancel,
            &mut files,
        )?;
    } else {
        collect_media_files(
            &req.source,
            req.recursive,
            dest_canon.as_deref(),
            cancel,
            &mut files,
        )?;
    }
    files.sort();

    let (base_rule, subdir_layout) = to_engine_subdir_layout(req.subdir_rule);
    let effective_template = if req.template.trim().is_empty() {
        "{name}".to_string()
    } else {
        req.template.clone()
    };

    let ext_opts = ImportPlanExtOptions {
        base: ImportPlanOptions {
            mode: to_engine_import_mode(req.mode),
            destination: req.dest.clone(),
            subdir_rule: base_rule,
            name_template: effective_template,
            seq_start: 1,
            skip_duplicates: req.skip_duplicates,
            pair_raw_and_xmp: req.pair_raw_and_xmp,
            ledger_path: req.ledger_path.clone(),
            import_thumb_cache_dir: req.import_thumb_cache_dir.clone(),
            dest_thumb_cache_dir: req.dest_thumb_cache_dir.clone(),
            thumb_size: GRID_THUMB_SIZE,
        },
        subdir_layout,
        conflict_policy: to_engine_conflict_policy(req.on_conflict),
        allow_writable_removable_move: req.allow_writable_removable_move,
        sanitize_template_traversal: true,
    };

    ingest::plan_import_ext(&req.source, &files, &ext_opts, cancel.flag().as_ref())
        .map_err(ImportExportError::InvalidPath)
}

/// 只读预检文件夹导入计划（不写磁盘、不建目标目录、绝不写源盘 `.pt/`）。
pub fn plan_import_folder(req: &ImportRequest) -> Result<ImportPlanSummary, ImportExportError> {
    let cancel = CancelToken::new();
    let plan = build_engine_import_plan(req, &cancel)?;
    Ok(ImportPlanSummary {
        to_transfer_groups: plan.to_transfer_groups,
        to_transfer_files: plan.to_transfer_count,
        duplicate_count: plan.duplicate_count,
        conflict_count: plan.conflict_count,
        total_bytes: plan.total_bytes,
        available_bytes: plan.available_bytes,
        insufficient_space: plan.insufficient_space,
        sample_destination: plan.sample_destination,
        is_source_removable: plan.is_source_removable,
        is_source_read_only: plan.is_source_read_only,
    })
}

/// 执行文件夹导入任务（可取消，回接 `photo_engine::ingest` 两阶段引擎）。
///
/// - 画面组绑定：同目录同 stem 的主图 + 配对 RAW + `.xmp` sidecar 共享 `{seq}` 与冲突后缀 `_N`。
/// - 拍摄日期优先读取 64KB 头部真 EXIF，无 EXIF 再回退 `mtime`。
/// - 启用 `skip_duplicates` 时走跨会话账本（L1 零读卡 + L2 192KB 快哈希）与目标同内容快哈希去重。
/// - 源目录只读打开 `.pt/data.db`（零写卡）单事务迁入目标 `.pt/data.db`，并衔接 `import-thumbs` 缓存。
/// - 执行前校验目标盘剩余空间，256KB 分块流式可取消拷贝，保留 `mtime` 并清除目标只读位。
pub fn run_import_folder(
    req: &ImportRequest,
    cancel: &CancelToken,
    mut on_progress: impl FnMut(u64, u64, &str),
) -> Result<ImportReport, ImportExportError> {
    if !req.source.is_dir() {
        return Err(ImportExportError::InvalidPath(format!(
            "源目录不存在或不是目录: {}",
            req.source.display()
        )));
    }
    if req.dest.as_os_str().is_empty() {
        return Err(ImportExportError::InvalidPath(
            "目标目录不能为空".to_string(),
        ));
    }

    if cancel.is_cancelled() {
        return Ok(ImportReport {
            cancelled: true,
            ..Default::default()
        });
    }

    let plan = build_engine_import_plan(req, cancel)?;
    if cancel.is_cancelled() {
        return Ok(ImportReport {
            cancelled: true,
            ..Default::default()
        });
    }
    if plan.insufficient_space {
        return Err(ImportExportError::Io(format!(
            "目标磁盘可用空间不足：需要 {} 字节，可用 {} 字节",
            plan.total_bytes,
            plan.available_bytes.unwrap_or(0)
        )));
    }

    std::fs::create_dir_all(&req.dest).map_err(|e| {
        ImportExportError::Io(format!("无法创建目标目录 {}: {e}", req.dest.display()))
    })?;

    let total_plan_files = plan.items.len();
    let mut last_reported_done = 0usize;
    for item in &plan.items {
        if !matches!(item.action, PlanAction::Transfer { .. }) {
            last_reported_done += 1;
            let label = item
                .source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| item.source.display().to_string());
            on_progress(last_reported_done as u64, total_plan_files as u64, &label);
            if cancel.is_cancelled() {
                break;
            }
        }
    }

    let exec = ingest::execute_import_plan_ext(
        &plan,
        to_engine_conflict_policy(req.on_conflict),
        cancel.flag().as_ref(),
        |prog| {
            if prog.done_files > last_reported_done {
                for done in (last_reported_done + 1)..=prog.done_files {
                    on_progress(done as u64, prog.total_files as u64, &prog.current_file);
                }
                last_reported_done = prog.done_files;
            }
        },
    )
    .map_err(ImportExportError::Io)?;

    let mut outputs = Vec::with_capacity(exec.copied);
    let mut transferred_pairs = Vec::with_capacity(exec.copied);
    let mut errors = Vec::with_capacity(exec.failed);
    for (src, outcome) in exec.results {
        match outcome {
            ImportFileOutcome::Transferred(target) => {
                transferred_pairs.push((src, target.clone()));
                outputs.push(target);
            }
            ImportFileOutcome::Failed(err) => {
                errors.push(format!("{}: {err}", src.display()));
            }
            ImportFileOutcome::Skipped(_) | ImportFileOutcome::SkippedSymlink(_) => {}
        }
    }

    Ok(ImportReport {
        imported: exec.copied,
        skipped: exec.skipped,
        failed: exec.failed,
        cancelled: exec.cancelled || cancel.is_cancelled(),
        outputs,
        transferred_pairs,
        errors,
        undo_ops: exec.undo_ops,
        written_metadata: exec.written_metadata,
        carried_thumbs: exec.carried_thumbs,
        bytes_transferred: exec.bytes_transferred,
    })
}

/// 执行文件夹批量导出任务（可取消）。
///
/// - `ExportFormat::Original`：直接复制源文件并保留原始扩展名。
/// - `Jpeg` / `Png` / `Tiff`：解码图像（含 `item.adjust` 调整与裁切），可选按 `long_edge`
///   等比缩小（不放大），再编码为目标格式（JPEG 质量钳制到 `1..=100`）。
/// - 按 `req.template` 安全展开文件名并避免路径穿越；磁盘或本批重名时自动追加 `_1`/`_2`…后缀。
/// - 每处理完一条目回调 `on_progress(done, total, current_label)`；
///   取消令牌置位后立即停止并返回 `Ok(report)`（`report.cancelled == true`）。
pub fn run_export_folder(
    req: &ExportRequest,
    cancel: &CancelToken,
    mut on_progress: impl FnMut(u64, u64, &str),
) -> Result<ExportReport, ImportExportError> {
    std::fs::create_dir_all(&req.dest).map_err(|e| {
        ImportExportError::Io(format!("无法创建输出目录 {}: {e}", req.dest.display()))
    })?;

    let mut report = ExportReport::default();
    if cancel.is_cancelled() {
        report.cancelled = true;
        return Ok(report);
    }

    if req.ai_denoise {
        let msg = if req.format == ExportFormat::Original {
            "原图导出跳过 AI 降噪"
        } else {
            "未加载 AI 降噪驱动，已按常规导出"
        };
        report.notes.push(msg.to_string());
    }
    if req.ai_upscale {
        let msg = if req.format == ExportFormat::Original {
            "原图导出跳过 AI 超分"
        } else {
            "未加载 AI 超分驱动，已按常规导出"
        };
        report.notes.push(msg.to_string());
    }

    let quality = req.quality.clamp(1, 100);
    let long_edge = req.long_edge.filter(|&px| px > 0);
    let total = req.items.len() as u64;
    let mut used: HashSet<String> = HashSet::new();

    for (idx, item) in req.items.iter().enumerate() {
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let label = if !item.name.trim().is_empty() {
            item.name.clone()
        } else {
            item.path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| item.path.display().to_string())
        };
        let base_name = if !item.name.trim().is_empty() {
            item.name.clone()
        } else {
            item.path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        let ctx = NameTemplateContext {
            name: base_name,
            species: item.species.clone(),
            date: item
                .date_taken
                .clone()
                .filter(|d| !d.trim().is_empty())
                .or_else(|| file_mtime_date_str(&item.path)),
            camera: item.camera.clone(),
            seq: (idx + 1) as u32,
        };
        let stem = safe_rendered_stem(&req.template, &ctx);
        let ext = match req.format {
            ExportFormat::Original => item.path.extension().and_then(|e| e.to_str()).unwrap_or(""),
            other => other.extension(),
        };
        let output = unique_target_path(&req.dest, &stem, ext, &mut used)?;

        let result = match req.format {
            ExportFormat::Original => {
                if same_canonical_path(&item.path, &output) {
                    report.skipped += 1;
                    on_progress((idx + 1) as u64, total, &label);
                    continue;
                }
                copy_file_to(&item.path, &output, false).map_err(|e| e.to_string())
            }
            format => match export_encoded_item(item, &output, format, quality, long_edge) {
                Ok(ExportEncodedStatus::Exported) => Ok(()),
                Ok(ExportEncodedStatus::Skipped) => {
                    report.skipped += 1;
                    on_progress((idx + 1) as u64, total, &label);
                    continue;
                }
                Err(e) => Err(e),
            },
        };

        match result {
            Ok(()) => {
                report.exported += 1;
                report.outputs.push(output);
            }
            Err(e) => {
                report.failed += 1;
                report.errors.push(format!("{}: {e}", item.path.display()));
            }
        }
        on_progress((idx + 1) as u64, total, &label);
    }

    Ok(report)
}

enum ExportEncodedStatus {
    Exported,
    Skipped,
}

fn export_encoded_item(
    item: &ExportItem,
    output: &Path,
    format: ExportFormat,
    quality: u8,
    long_edge: Option<u32>,
) -> Result<ExportEncodedStatus, String> {
    let ext = item.path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let Some(img_format) = ImageFormat::from_extension(ext) else {
        return Err(format!("不支持的文件格式: {}", item.path.display()));
    };
    if img_format.is_other() {
        return Ok(ExportEncodedStatus::Skipped);
    }
    let file_size = std::fs::metadata(&item.path).ok().map(|m| m.len());
    let source = SourceFile {
        path: item.path.clone(),
        format: img_format,
        file_size,
    };
    let mut rgb8 = bake_rgb8(&source, &item.adjust, long_edge).map_err(format_convert_err)?;
    if let Some(max_edge) = long_edge {
        let (w, h) = rgb8.dimensions();
        if w > max_edge || h > max_edge {
            let scale = max_edge as f32 / w.max(h) as f32;
            let nw = ((w as f32 * scale).floor().max(1.0) as u32).min(max_edge);
            let nh = ((h as f32 * scale).floor().max(1.0) as u32).min(max_edge);
            rgb8 = image::imageops::resize(&rgb8, nw, nh, image::imageops::FilterType::Triangle);
        }
    }

    match format {
        ExportFormat::Jpeg => encode_rgb8_to_file(
            &rgb8,
            quality,
            output,
            photo_engine::convert::ExportFormat::Jpeg,
        )
        .map(|_| ExportEncodedStatus::Exported)
        .map_err(format_convert_err),
        ExportFormat::Png => encode_rgb8_to_file(
            &rgb8,
            quality,
            output,
            photo_engine::convert::ExportFormat::Png,
        )
        .map(|_| ExportEncodedStatus::Exported)
        .map_err(format_convert_err),
        ExportFormat::Tiff => {
            encode_rgb8_tiff_to_file(&rgb8, output).map(|_| ExportEncodedStatus::Exported)
        }
        ExportFormat::Original => unreachable!(),
    }
}

fn format_convert_err(err: ConvertError) -> String {
    err.to_string()
}

fn encode_rgb8_tiff_to_file(rgb8: &image::RgbImage, output: &Path) -> Result<(), String> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut buf = Cursor::new(Vec::new());
    let encoder = image::codecs::tiff::TiffEncoder::new(&mut buf);
    image::ImageEncoder::write_image(
        encoder,
        rgb8.as_raw(),
        rgb8.width(),
        rgb8.height(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(output, buf.into_inner()).map_err(|e| e.to_string())
}

fn collect_media_files(
    dir: &Path,
    recursive: bool,
    skip_inside: Option<&Path>,
    cancel: &CancelToken,
    out: &mut Vec<PathBuf>,
) -> Result<(), ImportExportError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| ImportExportError::Io(format!("无法读取目录 {}: {e}", dir.display())))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if let Some(skip_root) = skip_inside
            && let Ok(canon) = std::fs::canonicalize(&path)
            && canon.starts_with(skip_root)
        {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if recursive {
                collect_media_files(&path, true, skip_inside, cancel, out)?;
            }
        } else if ft.is_file() {
            let is_media = path
                .extension()
                .and_then(|e| e.to_str())
                .and_then(ImageFormat::from_extension)
                .is_some();
            if is_media {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn collect_selected_media_files(
    source: &Path,
    selected: &[String],
    skip_inside: Option<&Path>,
    cancel: &CancelToken,
    out: &mut Vec<PathBuf>,
) -> Result<(), ImportExportError> {
    let source_canon = std::fs::canonicalize(source).ok();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in selected {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let raw_path = Path::new(trimmed);
        let candidate = if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            if raw_path.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::Prefix(_) | Component::RootDir
                )
            }) {
                return Err(ImportExportError::InvalidPath(format!(
                    "选中路径越界: {trimmed}"
                )));
            }
            source.join(raw_path)
        };
        if let Some(root) = source_canon.as_deref()
            && let Ok(canon) = std::fs::canonicalize(&candidate)
            && !canon.starts_with(root)
        {
            return Err(ImportExportError::InvalidPath(format!(
                "选中路径越界: {trimmed}"
            )));
        }
        if std::fs::symlink_metadata(&candidate)
            .ok()
            .is_none_or(|m| m.file_type().is_symlink() || !m.file_type().is_file())
        {
            continue;
        }
        if let Some(name) = candidate.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            continue;
        }
        if let Some(skip_root) = skip_inside
            && let Ok(canon) = std::fs::canonicalize(&candidate)
            && canon.starts_with(skip_root)
        {
            continue;
        }
        let is_media = candidate
            .extension()
            .and_then(|e| e.to_str())
            .and_then(ImageFormat::from_extension)
            .is_some();
        if !is_media {
            continue;
        }
        let key = dedup_path_key(&candidate);
        if seen.insert(key) {
            out.push(candidate);
        }
    }
    Ok(())
}

fn file_mtime_date_str(path: &Path) -> Option<String> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let dt: DateTime<Local> = modified.into();
    Some(dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

/// 渲染并严格清洗文件基名：禁止路径分隔符、`..`、控制字符与 Windows 保留名。
fn safe_rendered_stem(template: &str, ctx: &NameTemplateContext) -> String {
    let effective = if template.trim().is_empty() {
        "{name}"
    } else {
        template
    };
    let rendered = render_name_template(effective, ctx);
    let cleaned = strip_traversal(&rendered);
    if cleaned.is_empty() {
        let fallback = strip_traversal(&sanitize_filename(&ctx.name));
        if fallback.is_empty() {
            "photo".to_string()
        } else {
            fallback
        }
    } else {
        cleaned
    }
}

fn strip_traversal(raw: &str) -> String {
    let mut s = raw
        .chars()
        .filter(|&c| c != '/' && c != '\\' && c != '\0' && !c.is_control())
        .collect::<String>();
    while s.contains("..") {
        s = s.replace("..", "");
    }
    let trimmed = s.trim_matches(|c: char| c == ' ' || c == '.');
    sanitize_filename(trimmed)
}

fn sanitize_extension(ext: &str) -> String {
    ext.chars()
        .filter(|&c| {
            c != '/' && c != '\\' && c != '.' && c != '\0' && !c.is_control() && !c.is_whitespace()
        })
        .collect()
}

fn safe_target_path(dest: &Path, stem: &str, ext: &str) -> Result<PathBuf, ImportExportError> {
    let clean_stem = strip_traversal(stem);
    let clean_stem = if clean_stem.is_empty() {
        "photo".to_string()
    } else {
        clean_stem
    };
    let clean_ext = sanitize_extension(ext);
    let file_name = if clean_ext.is_empty() {
        clean_stem
    } else {
        format!("{clean_stem}.{clean_ext}")
    };
    let candidate = dest.join(&file_name);
    // 纵深防御：确保拼接结果严格落在 dest 下第一层。
    if candidate.parent() != Some(dest)
        || candidate.components().count() != dest.components().count() + 1
    {
        return Err(ImportExportError::InvalidPath(format!(
            "输出文件名越界: {file_name}"
        )));
    }
    Ok(candidate)
}

fn dedup_path_key(path: &Path) -> String {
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

fn unique_target_path(
    dest: &Path,
    stem: &str,
    ext: &str,
    used: &mut HashSet<String>,
) -> Result<PathBuf, ImportExportError> {
    let clean_stem = strip_traversal(stem);
    let clean_stem = if clean_stem.is_empty() {
        "photo".to_string()
    } else {
        clean_stem
    };
    let clean_ext = sanitize_extension(ext);
    let mut candidate = safe_target_path(dest, &clean_stem, &clean_ext)?;
    let mut n = 1u32;
    while used.contains(&dedup_path_key(&candidate)) || candidate.exists() {
        candidate = safe_target_path(dest, &format!("{clean_stem}_{n}"), &clean_ext)?;
        n += 1;
    }
    used.insert(dedup_path_key(&candidate));
    Ok(candidate)
}

fn same_canonical_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_image(path: &Path, w: u32, h: u32, rgb: [u8; 3], fmt: image::ImageFormat) {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb(rgb));
        img.save_with_format(path, fmt).expect("write test image");
    }

    #[test]
    fn test_format_and_scope_parse() {
        assert_eq!(ExportFormat::parse("jpeg"), Some(ExportFormat::Jpeg));
        assert_eq!(ExportFormat::parse("JPG"), Some(ExportFormat::Jpeg));
        assert_eq!(ExportFormat::parse("png"), Some(ExportFormat::Png));
        assert_eq!(ExportFormat::parse("tiff"), Some(ExportFormat::Tiff));
        assert_eq!(ExportFormat::parse("tif"), Some(ExportFormat::Tiff));
        assert_eq!(
            ExportFormat::parse("original"),
            Some(ExportFormat::Original)
        );
        assert_eq!(ExportFormat::parse("bogus"), None);

        assert_eq!(ExportScope::parse("selected"), Some(ExportScope::Selected));
        assert_eq!(ExportScope::parse("filtered"), Some(ExportScope::Filtered));
        assert_eq!(ExportScope::parse("ALL"), Some(ExportScope::All));
        assert_eq!(ExportScope::parse("none"), None);
    }

    #[test]
    fn test_import_conflict_skip_rename_overwrite() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("a.jpg"), b"new-bytes").unwrap();
        std::fs::write(dst.path().join("a.jpg"), b"old-bytes").unwrap();

        let cancel = CancelToken::new();

        // Skip
        let skip_rep = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Skip,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(skip_rep.imported, 0);
        assert_eq!(skip_rep.skipped, 1);
        assert_eq!(skip_rep.failed, 0);
        assert_eq!(
            std::fs::read(dst.path().join("a.jpg")).unwrap(),
            b"old-bytes"
        );

        // Rename
        let rename_rep = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Rename,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rename_rep.imported, 1);
        assert_eq!(rename_rep.skipped, 0);
        assert!(dst.path().join("a_1.jpg").is_file());
        assert_eq!(
            std::fs::read(dst.path().join("a_1.jpg")).unwrap(),
            b"new-bytes"
        );
        assert_eq!(
            std::fs::read(dst.path().join("a.jpg")).unwrap(),
            b"old-bytes"
        );

        // Overwrite
        let over_rep = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Overwrite,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(over_rep.imported, 1);
        assert_eq!(
            std::fs::read(dst.path().join("a.jpg")).unwrap(),
            b"new-bytes"
        );
    }

    #[test]
    fn test_import_recursive_and_skips_hidden_and_non_media() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let sub = src.path().join("sub");
        let hidden = src.path().join(".pt");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(src.path().join("top.jpg"), b"1").unwrap();
        std::fs::write(src.path().join("readme.txt"), b"ignore").unwrap();
        std::fs::write(sub.join("nested.png"), b"2").unwrap();
        std::fs::write(hidden.join("secret.jpg"), b"3").unwrap();

        let cancel = CancelToken::new();
        let flat = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Rename,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(flat.imported, 1);
        assert!(dst.path().join("top.jpg").is_file());

        let dst2 = tempfile::tempdir().unwrap();
        let mut progress_calls = Vec::new();
        let rec = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst2.path().to_path_buf(),
                template: "{date}_{name}_{seq:4}".into(),
                on_conflict: ConflictPolicy::Rename,
                recursive: true,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &cancel,
            |done, total, label| progress_calls.push((done, total, label.to_string())),
        )
        .unwrap();
        assert_eq!(rec.imported, 2);
        assert_eq!(rec.failed, 0);
        assert_eq!(progress_calls.len(), 2);
        assert_eq!(progress_calls[0].0, 1);
        assert_eq!(progress_calls[1].0, 2);
        assert_eq!(progress_calls[1].1, 2);

        let names: Vec<String> = rec
            .outputs
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(
            names.iter().any(|n| n.ends_with("_nested_0001.png")),
            "got {names:?}"
        );
        assert!(
            names.iter().any(|n| n.ends_with("_top_0002.jpg")),
            "got {names:?}"
        );
        // {date} 展开为 8 位 YYYYMMDD。
        for n in &names {
            let date_part = n.split('_').next().unwrap();
            assert_eq!(date_part.len(), 8, "date part should be YYYYMMDD: {n}");
            assert!(date_part.bytes().all(|b| b.is_ascii_digit()));
        }
    }

    #[test]
    fn test_template_expansion_and_path_traversal_safety() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("bird.jpg"), b"payload").unwrap();
        let cancel = CancelToken::new();

        for tpl in [
            "../../escape/{name}",
            "..\\..\\evil\\{seq}",
            "..",
            "../",
            "/etc/passwd",
        ] {
            let out_dir = dst.path().join(format!("case_{}", tpl.len()));
            let rep = run_import_folder(
                &ImportRequest {
                    source: src.path().to_path_buf(),
                    dest: out_dir.clone(),
                    template: tpl.into(),
                    on_conflict: ConflictPolicy::Overwrite,
                    recursive: false,
                    mode: ImportMode::Copy,
                    subdir_rule: SubdirRule::None,
                    selected_paths: None,
                    ..ImportRequest::default()
                },
                &cancel,
                |_, _, _| {},
            )
            .unwrap();
            assert_eq!(rep.imported, 1, "template {tpl:?} should import safely");
            let out_path = &rep.outputs[0];
            assert_eq!(
                out_path.parent(),
                Some(out_dir.as_path()),
                "escaped dest for {tpl:?}: {out_path:?}"
            );
            let fname = out_path.file_name().unwrap().to_string_lossy();
            assert!(!fname.contains(".."), "filename still contains ..: {fname}");
            assert!(!fname.contains('/'), "filename contains /: {fname}");
            assert!(!fname.contains('\\'), "filename contains \\: {fname}");
        }
    }

    #[test]
    fn test_export_jpeg_png_tiff_original_and_long_edge_resize() {
        let src = tempfile::tempdir().unwrap();
        let input_path = src.path().join("sample.png");
        write_test_image(
            &input_path,
            200,
            100,
            [40, 120, 200],
            image::ImageFormat::Png,
        );

        let item = ExportItem {
            path: input_path.clone(),
            name: "sample".into(),
            adjust: AdjustParams::default(),
            species: None,
            camera: None,
            date_taken: None,
        };
        let cancel = CancelToken::new();

        // JPEG + long_edge=100
        let out_jpg = tempfile::tempdir().unwrap();
        let rep = run_export_folder(
            &ExportRequest {
                dest: out_jpg.path().to_path_buf(),
                format: ExportFormat::Jpeg,
                quality: 85,
                long_edge: Some(100),
                template: "{name}_{seq}".into(),
                items: vec![item.clone()],
                ai_denoise: false,
                ai_upscale: false,
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.exported, 1);
        assert_eq!(rep.failed, 0);
        let p = &rep.outputs[0];
        assert!(p.ends_with("sample_001.jpg"));
        let decoded = image::open(p).unwrap();
        assert_eq!(decoded.width(), 100);
        assert_eq!(decoded.height(), 50);

        // PNG (no upscale when long_edge > source)
        let out_png = tempfile::tempdir().unwrap();
        let rep = run_export_folder(
            &ExportRequest {
                dest: out_png.path().to_path_buf(),
                format: ExportFormat::Png,
                quality: 100,
                long_edge: Some(500),
                template: "{name}".into(),
                items: vec![item.clone()],
                ai_denoise: false,
                ai_upscale: false,
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.exported, 1);
        let decoded_png = image::open(&rep.outputs[0]).unwrap();
        assert_eq!((decoded_png.width(), decoded_png.height()), (200, 100));

        // TIFF + collision avoidance across batch
        let out_tif = tempfile::tempdir().unwrap();
        let rep = run_export_folder(
            &ExportRequest {
                dest: out_tif.path().to_path_buf(),
                format: ExportFormat::Tiff,
                quality: 95,
                long_edge: Some(80),
                template: "same".into(),
                items: vec![item.clone(), item.clone()],
                ai_denoise: false,
                ai_upscale: false,
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.exported, 2);
        assert!(rep.outputs[0].ends_with("same.tif"));
        assert!(rep.outputs[1].ends_with("same_1.tif"));
        let decoded_tif = image::open(&rep.outputs[0]).unwrap();
        assert_eq!((decoded_tif.width(), decoded_tif.height()), (80, 40));

        // Original copies bytes untouched
        let out_orig = tempfile::tempdir().unwrap();
        let rep = run_export_folder(
            &ExportRequest {
                dest: out_orig.path().to_path_buf(),
                format: ExportFormat::Original,
                quality: 10,
                long_edge: Some(10),
                template: "{name}_orig".into(),
                items: vec![item],
                ai_denoise: false,
                ai_upscale: false,
            },
            &cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.exported, 1);
        assert!(rep.outputs[0].ends_with("sample_orig.png"));
        assert_eq!(
            std::fs::read(&rep.outputs[0]).unwrap(),
            std::fs::read(&input_path).unwrap()
        );
    }

    #[test]
    fn test_import_and_export_respect_cancellation() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let img_a = src.path().join("a.png");
        let img_b = src.path().join("b.png");
        write_test_image(&img_a, 16, 16, [10, 20, 30], image::ImageFormat::Png);
        write_test_image(&img_b, 16, 16, [40, 50, 60], image::ImageFormat::Png);

        // 预先取消
        let pre_cancel = CancelToken::new();
        pre_cancel.cancel();
        let imp = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Rename,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &pre_cancel,
            |_, _, _| {},
        )
        .unwrap();
        assert!(imp.cancelled);
        assert_eq!(imp.imported, 0);

        // 进度回调内取消（导出只处理第 1 张）
        let mid_cancel = CancelToken::new();
        let mid_clone = mid_cancel.clone();
        let exp = run_export_folder(
            &ExportRequest {
                dest: dst.path().to_path_buf(),
                format: ExportFormat::Jpeg,
                quality: 90,
                long_edge: None,
                template: "{name}".into(),
                items: vec![
                    ExportItem {
                        path: img_a,
                        name: "a".into(),
                        adjust: AdjustParams::default(),
                        species: None,
                        camera: None,
                        date_taken: None,
                    },
                    ExportItem {
                        path: img_b,
                        name: "b".into(),
                        adjust: AdjustParams::default(),
                        species: None,
                        camera: None,
                        date_taken: None,
                    },
                ],
                ai_denoise: false,
                ai_upscale: false,
            },
            &mid_cancel,
            |done, _, _| {
                if done == 1 {
                    mid_clone.cancel();
                }
            },
        )
        .unwrap();
        assert!(exp.cancelled);
        assert_eq!(exp.exported, 1);
    }

    #[test]
    fn test_import_rejects_missing_source_dir() {
        let dst = tempfile::tempdir().unwrap();
        let err = run_import_folder(
            &ImportRequest {
                source: dst.path().join("does-not-exist"),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Skip,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: None,
                ..ImportRequest::default()
            },
            &CancelToken::new(),
            |_, _, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, ImportExportError::InvalidPath(_)));
    }

    #[test]
    fn test_import_mode_move_subdir_rules_and_selected_paths() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let a = src.path().join("a.jpg");
        let b = src.path().join("b.jpg");
        std::fs::write(&a, b"aaa").unwrap();
        std::fs::write(&b, b"bbb").unwrap();

        let rep = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Rename,
                recursive: false,
                mode: ImportMode::Move,
                subdir_rule: SubdirRule::YearMonth,
                selected_paths: Some(vec![a.to_string_lossy().to_string()]),
                ..ImportRequest::default()
            },
            &CancelToken::new(),
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.imported, 1);
        assert_eq!(rep.failed, 0);
        assert!(!a.exists(), "moved source should be removed");
        assert!(b.exists(), "unselected source should stay");
        assert!(matches!(rep.undo_ops.as_slice(), [UndoOp::Move { .. }]));
        assert!(rep.outputs[0].starts_with(dst.path()));
        // YearMonth places output under <dest>/<YYYY>/<MM>/<file>
        assert_eq!(
            rep.outputs[0].components().count(),
            dst.path().components().count() + 3
        );
    }

    #[test]
    fn test_export_uses_species_camera_and_date_taken_in_template() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let input_path = src.path().join("raw_shot.png");
        write_test_image(&input_path, 32, 32, [10, 80, 160], image::ImageFormat::Png);

        let rep = run_export_folder(
            &ExportRequest {
                dest: dst.path().to_path_buf(),
                format: ExportFormat::Original,
                quality: 90,
                long_edge: None,
                template: "{date}_{species}_{camera}_{name}".into(),
                items: vec![ExportItem {
                    path: input_path,
                    name: "raw_shot".into(),
                    adjust: AdjustParams::default(),
                    species: Some("红嘴蓝鹊".into()),
                    camera: Some("EOS R7".into()),
                    date_taken: Some("2025-03-14 08:30:00".into()),
                }],
                ai_denoise: false,
                ai_upscale: false,
            },
            &CancelToken::new(),
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.exported, 1);
        let fname = rep.outputs[0].file_name().unwrap().to_string_lossy();
        assert_eq!(fname, "20250314_红嘴蓝鹊_EOS R7_raw_shot.png");
    }

    #[test]
    fn test_export_ai_flags_fallback_safely_with_notes() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let input_path = src.path().join("shot.png");
        write_test_image(&input_path, 32, 32, [20, 60, 100], image::ImageFormat::Png);

        let rep = run_export_folder(
            &ExportRequest {
                dest: dst.path().to_path_buf(),
                format: ExportFormat::Jpeg,
                quality: 88,
                long_edge: None,
                template: "{name}".into(),
                items: vec![ExportItem {
                    path: input_path,
                    name: "shot".into(),
                    adjust: AdjustParams::default(),
                    species: None,
                    camera: None,
                    date_taken: None,
                }],
                ai_denoise: true,
                ai_upscale: true,
            },
            &CancelToken::new(),
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(rep.exported, 1);
        assert_eq!(rep.failed, 0);
        assert_eq!(rep.notes.len(), 2);
        assert!(rep.notes.iter().any(|n| n.contains("AI 降噪")));
        assert!(rep.notes.iter().any(|n| n.contains("AI 超分")));
    }

    #[test]
    fn test_import_selected_paths_rejects_parent_traversal() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let err = run_import_folder(
            &ImportRequest {
                source: src.path().to_path_buf(),
                dest: dst.path().to_path_buf(),
                template: "{name}".into(),
                on_conflict: ConflictPolicy::Skip,
                recursive: false,
                mode: ImportMode::Copy,
                subdir_rule: SubdirRule::None,
                selected_paths: Some(vec!["../outside.jpg".into()]),
                ..ImportRequest::default()
            },
            &CancelToken::new(),
            |_, _, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, ImportExportError::InvalidPath(_)));
    }
}
