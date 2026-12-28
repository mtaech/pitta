//! 数据真相源 State 与纯状态方法（从 photo-ui/src/state/app_state.rs 复制迁入，无 GPUI）。
//!
//! 迁入规则：
//! - 只含无 `cx` 无 `window` 的方法；GPUI 实体字段（InputState、Subscription、ScrollHandle 等）不进本 crate。
//! - 图像槽位的内容从 `Arc<gpui_kit::Image>`、`Arc<RenderImage>` 改为 `pitta_imaging::EncodedImage`、`RgbaFrame`。
//! - 插件进程句柄（PluginManager、PluginRuntime、PluginLifecycleGate）归 pitta-plugin-host，本 crate 不持有。
//! - 任务字段（scan_generation、is_scanning 等）暂留；S3 任务板与 S4 任务迁移后再替换。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use photo_config::AppConfig;
use photo_domain::{
    AdjustParams, BBox, CaptureMeta, CropParams, PhotoEmbedding, SortBy, SortDirection,
};
use photo_engine::folder_db::FolderDb;
use photo_engine::global_db::GlobalDb;
use photo_engine::histogram::HistogramData;
use photo_engine::lifer::CaptureHighlight;
use photo_engine::peaking::FocusPeakingConfig;
use photo_engine::semantic_search::{
    HybridSearchContext, SemanticChip, SemanticIntent, SemanticMatch, SemanticPrototypeBank,
    SimilarityOptions, parse_semantic_query, rank_visual_similarity, search_hybrid,
};
use photo_engine::undo::OpJournal;

use pitta_imaging::{BoundedLru, EncodedImage, ImageManager, RgbaFrame, SubjectCrop};
use pitta_model::adjust::AdjustField;
use pitta_model::crop::{CropDragState, CropGuideMode, CropHit, CropOverlayVisibility};
use pitta_model::export::ExportDraft;
use pitta_model::filter::{FilterCriteria, default_filter_criteria};
use pitta_model::sort::apply_filter_and_sort_with_lifers;
use pitta_model::stacks::{
    STACK_TIME_GAP_MS, StackGroup, group_by_time, group_singles_with_derivatives, group_stacks,
};
use pitta_theme::LightsOutMode;

/// 右侧停靠栏宽度约束（与 photo-config 保持一致：240–480px，默认 268px）。
pub const RIGHT_PANEL_MIN_WIDTH: f32 = 240.0;
pub const RIGHT_PANEL_MAX_WIDTH: f32 = 480.0;
pub const RIGHT_PANEL_DEFAULT_WIDTH: f32 = 268.0;

pub use pitta_model::workspace::SmartViewId;

/// 视图模式（§3.3）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Grid,
    Preview,
    Slideshow,
}

/// 识别或人工修正发现「个人新种（Lifer）」或「国家一级/二级重点保护物种」时的画布顶部浮标通知。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryToast {
    pub title: String,
    pub subtitle: String,
    pub has_lifer: bool,
    pub has_class1: bool,
    pub has_class2: bool,
}

/// 活动弹窗类型（§9.10）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveDialog {
    Import,
    Settings,
    Export,
    BatchConfirm(photo_domain::BatchOpType),
    /// 直接删除选中项到回收站的确认（Delete 键；与左栏批量删除同一套口径）
    DeleteConfirm,
    /// 批量重命名（命名模板 + 实时预览）
    Rename,
    /// 全局命令面板（Ctrl+K / Ctrl+Shift+P）
    CommandPalette,
    /// 插件管理模态框（Ctrl+Shift+X）
    Plugins,
    /// 通用插件模态窗：由进程插件的 `OpenDialog` 副作用打开，槽位由插件自行渲染。
    PluginModal {
        plugin_id: String,
        slot_id: String,
    },
    /// 插件请求将文件移至回收站的宿主二次确认弹窗（`HostEffect::TrashPaths`）。
    PluginTrashConfirm,
}

/// 插件请求移至回收站的待确认负载。
#[derive(Debug, Clone)]
pub struct PendingPluginTrash {
    pub plugin_id: String,
    pub plugin_name: String,
    pub paths: Vec<PathBuf>,
}

/// 扫描跳过 RAW 的具体原因（与可移动设备只读态严格分离，避免禁用 RAW 插件被误判为只读 SD 卡）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScanSkipRawReason {
    #[default]
    None,
    /// 可移动存储设备默认跳过 RAW（设置项 `skip_raw_on_removable`）
    RemovableDefault,
    /// 内置 RAW 解码插件未启用
    RawPluginDisabled,
}

/// 各停靠方位（左 / 右 / 底）独立维护的激活插件工具面板槽位（格式 `{plugin_id}::{slot_id}`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivePluginToolWindows {
    pub left: Option<String>,
    pub right: Option<String>,
    pub bottom: Option<String>,
}

impl ActivePluginToolWindows {
    pub fn get(&self, placement: pitta_model::workspace::ToolWindowPlacement) -> Option<&str> {
        match placement {
            pitta_model::workspace::ToolWindowPlacement::Left => self.left.as_deref(),
            pitta_model::workspace::ToolWindowPlacement::Right => self.right.as_deref(),
            pitta_model::workspace::ToolWindowPlacement::Bottom => self.bottom.as_deref(),
        }
    }

    pub fn get_mut(
        &mut self,
        placement: pitta_model::workspace::ToolWindowPlacement,
    ) -> &mut Option<String> {
        match placement {
            pitta_model::workspace::ToolWindowPlacement::Left => &mut self.left,
            pitta_model::workspace::ToolWindowPlacement::Right => &mut self.right,
            pitta_model::workspace::ToolWindowPlacement::Bottom => &mut self.bottom,
        }
    }

    pub fn get_by_str(&self, placement: &str) -> Option<&str> {
        if placement.eq_ignore_ascii_case("left") {
            self.left.as_deref()
        } else if placement.eq_ignore_ascii_case("right") {
            self.right.as_deref()
        } else if placement.eq_ignore_ascii_case("bottom") {
            self.bottom.as_deref()
        } else {
            None
        }
    }

    pub fn clear(&mut self, placement: pitta_model::workspace::ToolWindowPlacement) {
        *self.get_mut(placement) = None;
    }

    pub fn retain_enabled(&mut self, mut is_enabled: impl FnMut(&str) -> bool) {
        for slot in [&mut self.left, &mut self.right, &mut self.bottom] {
            if let Some(spec) = slot.as_deref() {
                let pid = spec.split_once("::").map(|(p, _)| p).unwrap_or(spec);
                if !is_enabled(pid) {
                    *slot = None;
                }
            }
        }
    }
}

/// 插件告警与更新汇总统计（按插件 ID 去重，使用 `semver::Version` 精确比较版本）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PluginAlertStats {
    /// 不兼容隔离插件数量。
    pub incompatible_count: usize,
    /// 运行时或清单故障插件数量。
    pub faulted_count: usize,
    /// 存在兼容更新（含隔离态有兼容替代版）的已安装插件数量。
    pub update_count: usize,
    /// 按插件 ID 去重后的总告警数（不兼容 ∪ 故障 ∪ 可更新，杜绝重复计数）。
    pub total_alerts: usize,
}

/// 设置弹窗子 Tab（§9.10）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Typography,
    Shortcuts,
    About,
}

/// 「找相似画面」参考图状态（激活时按 BioCLIP 余弦相似度排序并显示「退出相似检索」条）。
#[derive(Debug, Clone)]
pub struct SimilarityTarget {
    pub primary_path: String,
    pub rel_path: String,
    pub display_name: String,
    pub reference_vector: Vec<f32>,
    pub reference_full_frame: Option<Vec<f32>>,
    pub threshold: f32,
}

/// 照片右键菜单的打开状态（§13.4：自绘菜单，键盘导航 + 最大高度滚动）
#[derive(Debug, Clone)]
pub struct PhotoContextMenu {
    /// 打开位置（**窗口坐标**：右键事件的 position 就是这个口径，直接当绝对定位用）
    pub x: f32,
    pub y: f32,
    /// 右键命中的照片（主路径）：动作都作用在它（先被选中）
    pub target: String,
    pub items: Vec<pitta_model::context_menu::MenuItem>,
    /// 键盘/鼠标高亮的项下标
    pub selected: usize,
    /// 插件通过 `PhotoContextMenu` 动作组贡献的动作元数据
    pub plugin_actions: Vec<pitta_model::context_menu::PluginContextAction>,
}

/// 「保存到电脑」的复制范围口径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyScope {
    /// 当前选中的照片
    Selected,
    /// 当前可见范围（筛选后的全部照片）
    VisibleRange,
}

/// 「保存到电脑」面板的草稿状态（目标目录 / 是否配对 RAW / 预览计数）。
#[derive(Debug, Clone)]
pub struct CopyDraft {
    /// 复制范围
    pub scope: CopyScope,
    /// 是否给主照片配对同目录同 stem 的 RAW
    pub pair_raw: bool,
    /// 目标文件夹（记忆在 `AppConfig.copy_dir`）
    pub dest_dir: Option<PathBuf>,
    /// 预览：预计复制的文件数（含配对的 RAW）
    pub preview_files: usize,
    /// 预览：预计复制的字节数
    pub preview_bytes: u64,
    /// 预览：目标同名但内容不同、将改名另存 `_1` 的数量
    pub preview_conflicts: usize,
    /// 预览：目标同名且内容相同、将跳过的数量
    pub preview_skipped_same: usize,
    /// 后台异步预览刷新世代号（防过期后台结果覆盖最新状态）
    pub preview_generation: u64,
    /// 最近一次已调度/完成的预览状态指纹
    pub preview_fingerprint: Option<u64>,
}

/// 单个计划条目的复制结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyOutcome {
    /// 真正写出到磁盘（目标路径；冲突时是改名后的 `stem_1.ext`）
    Copied(String),
    /// 目标已有同名且逐字节相同，跳过、不重写（目标路径）
    Skipped(String),
    /// 失败（真实错误文案）
    Failed(String),
}

/// 插件 `ui.popover` 浮层在壳体中的锚定方位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginPopoverPlacement {
    HeaderRight,
    LeftRail,
    GridBar,
    PreviewHud,
    StatusBar,
}

/// 当前打开的插件 `ui.popover` 浮层描述。
#[derive(Debug, Clone, PartialEq)]
pub struct ActivePluginPopover {
    pub plugin_id: String,
    pub slot_id: String,
    pub title: String,
    pub anchor_id: String,
    pub width: f32,
    pub placement: PluginPopoverPlacement,
}

/// 超过单组窄屏直出上限时，承载溢出插件动作的扩展组枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginOverflowGroup {
    HeaderPrimary,
    ActivityRailBottom,
    PreviewHud,
}

/// 插件管理对话框的子 Tab（插件界面数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginsDialogTab {
    #[default]
    Marketplace,
    Installed,
}

/// 插件详情子 Tab。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginDetailTab {
    #[default]
    Overview,
    Extensions,
    Settings,
    Files,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PluginSmartFilterSpec {
    Tag(String),
    Predicate(String),
    ProcessSlot { slot_id: String },
}

/// 通用插件模态窗内容（由 pitta-plugin-host 写入，state 只存界面数据）。
#[derive(Debug, Clone)]
pub struct PluginsDialogState {
    pub tab: PluginsDialogTab,
    pub detail_tab: PluginDetailTab,
    pub selected_id: Option<String>,
    pub search_query: String,
    pub category_filter: Option<String>,
    pub status_filter: Option<String>,
    pub installed_downloaded_collapsed: bool,
    pub expanded_bundle: Option<String>,
    pub remote_registry: photo_plugin::RemoteRegistry,
    pub remote_loading: bool,
    pub remote_error: Option<String>,
    pub pending_confirm: Option<String>,
    pub verify_report: Option<(String, Result<usize, String>)>,
    pub repo_editor_open: bool,
    pub last_error: Option<String>,
    pub pending_focus_search: bool,
}

impl Default for PluginsDialogState {
    fn default() -> Self {
        Self {
            tab: PluginsDialogTab::default(),
            detail_tab: PluginDetailTab::default(),
            selected_id: None,
            search_query: String::new(),
            category_filter: None,
            status_filter: None,
            installed_downloaded_collapsed: false,
            expanded_bundle: None,
            remote_registry: photo_plugin::builtin_default_registry(),
            remote_loading: false,
            remote_error: None,
            pending_confirm: None,
            verify_report: None,
            repo_editor_open: false,
            last_error: None,
            pending_focus_search: false,
        }
    }
}

/// 待应用宿主动作队列条目（host.ingest.open 等）。
#[derive(Debug, Clone)]
pub enum PendingHostAction {
    OpenImportWorkspace {
        source: Option<String>,
        mode: String,
        recursive: bool,
        skip_duplicates: bool,
    },
    ApplyAudioRecognition {
        rel_path: String,
        recognition: photo_domain::Recognition,
    },
    UpdateRecognitionConfig(serde_json::Value),
    MutateSubject {
        op: String,
        subject_index: Option<u32>,
        candidate_index: Option<usize>,
    },
}

/// 活跃插件后台作业跟踪。
#[derive(Debug, Clone)]
pub struct PluginBackgroundJob {
    pub id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub label: String,
    pub started_at: Instant,
    pub cancel: Arc<AtomicBool>,
    /// 可选的 0.0–1.0 进度快照。
    pub progress: Option<f32>,
    /// 最近一条 `host.task.progress` 上报的当前处理项说明。
    pub current_item: Option<String>,
    /// 是否允许用户从任务中心取消。
    pub cancellable: bool,
}

/// 进程级模型句柄（图片打标器）。
pub type SharedImageTagger = Arc<parking_lot::Mutex<Option<photo_recognize::ImageTaggerEngine>>>;
/// 进程级模型句柄（图片降噪器）。
pub type SharedImageDenoiser =
    Arc<parking_lot::Mutex<Option<Box<dyn photo_plugins::enhance::denoise::ImageDenoiser>>>>;
/// 进程级模型句柄（图片超分器）。
pub type SharedImageUpscaler =
    Arc<parking_lot::Mutex<Option<Box<dyn photo_plugins::enhance::upscale::ImageUpscaler>>>>;
/// 进程级模型句柄（音频识别器）。
pub type SharedAudioRecognizer =
    Arc<parking_lot::Mutex<Option<Box<dyn photo_recognize::AudioRecognizer>>>>;

/// 常驻识别器（懒加载，装配一次后复用）。
pub type SharedRecognizer = Arc<parking_lot::Mutex<Option<photo_recognize::Recognizer>>>;

/// 可选 BioCLIP 文本塔 + 概念原型后端。
pub type SharedSemanticBackend =
    Arc<parking_lot::Mutex<Option<photo_recognize::SemanticTextBackend>>>;

/// 降噪预览（图像内容改为 RGBA 帧，不再持有 GPUI Image 或 image::RgbImage）。
#[derive(Clone)]
pub struct DenoisedPreview {
    pub path: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub frame: RgbaFrame,
    pub cropped_dims: (u32, u32),
    pub output_dims: (u32, u32),
    pub elapsed_ms: u64,
}

impl std::fmt::Debug for DenoisedPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DenoisedPreview")
            .field("path", &self.path)
            .field("plugin_id", &self.plugin_id)
            .field("plugin_name", &self.plugin_name)
            .field("dims", &(self.frame.width, self.frame.height))
            .field("cropped_dims", &self.cropped_dims)
            .field("output_dims", &self.output_dims)
            .field("elapsed_ms", &self.elapsed_ms)
            .finish()
    }
}

/// 裁切草稿与叠加层状态快照（供 `pitta-native` 读取序列化）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropDraftSnapshot {
    pub active: bool,
    pub rect: (f32, f32, f32, f32),
    pub crop: CropParams,
    pub rotation: f32,
    pub quarter_turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
    pub aspect_locked: bool,
    pub guide: CropGuideMode,
    pub guide_orientation: u8,
    pub overlay_visible: CropOverlayVisibility,
    pub straighten: bool,
}

/// 缩略图路径缓存的容量（LRU 条目数）。
pub const THUMB_LRU_CAPACITY: usize = 4096;

/// 缩略图缓存键：源文件路径 + 文件大小 + 缩略图边长（与 photo-engine 缓存键同口径）。
pub fn thumb_cache_key(path: &str, file_size: Option<u64>, size: u32) -> String {
    let norm = path.replace('\\', "/");
    match file_size {
        Some(sz) => format!("{norm}\0{sz}\0{size}"),
        None => format!("{norm}\0-\0{size}"),
    }
}

/// 进程级单调时钟起点，用于跨线程无锁刷新识别器最近使用毫秒时间戳（返回值恒 >= 1）。
pub fn monotonic_recognizer_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let base = EPOCH.get_or_init(Instant::now);
    (base.elapsed().as_millis() as u64).saturating_add(1)
}

/// 活跃推理任务的 RAII 计数与心跳守卫：创建即递增活跃计数并刷新时间戳，Drop 时自动递减（panic 安全）。
pub struct RecognizerJobGuard {
    active: Arc<AtomicUsize>,
    last_used_ms: Arc<AtomicU64>,
}

impl RecognizerJobGuard {
    pub fn new(active: Arc<AtomicUsize>, last_used_ms: Arc<AtomicU64>) -> Self {
        active.fetch_add(1, Ordering::AcqRel);
        last_used_ms.store(monotonic_recognizer_ms(), Ordering::Release);
        Self {
            active,
            last_used_ms,
        }
    }

    /// 后台逐张推理完成时无锁刷新最后活跃时间戳。
    pub fn touch(&self) {
        self.last_used_ms
            .store(monotonic_recognizer_ms(), Ordering::Release);
    }
}

impl Drop for RecognizerJobGuard {
    fn drop(&mut self) {
        self.last_used_ms
            .store(monotonic_recognizer_ms(), Ordering::Release);
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 应用核心权威与派生状态
pub struct State {
    // ── 配置与历史 ──
    pub app_config: AppConfig,
    /// 是否允许 `save_config()` 落盘到默认配置路径（`State::new()` 为 true；`State::with_config()` 为 false）。
    pub persist_config: bool,
    /// 可选的配置文件覆盖路径（优先于默认路径，用于隔离测试与便携模式）。
    pub config_path_override: Option<PathBuf>,
    /// 未映射到 `AppConfig` 专用字段的设置项键值对（如 `theme_mode` / `grid_density` / `batch_filter_guard`）。
    pub extra_settings: BTreeMap<String, String>,
    pub favorite_dirs: Vec<PathBuf>,
    pub recent_dirs: Vec<PathBuf>,
    pub subdirs: Vec<PathBuf>,
    // ── 目录与照片清单 ──
    pub current_dir: Option<PathBuf>,
    pub dir_history: Vec<PathBuf>,
    pub items: Vec<CaptureMeta>,
    pub folder_db: Option<FolderDb>,
    pub global_db: Option<GlobalDb>,
    /// 缩略图磁盘路径缓存（键 = 源文件路径 + 文件大小 + 缩略图边长，可跨扫描复用）。
    pub thumbs: BoundedLru<String, PathBuf>,
    /// 浏览位置去抖保存的去抖世代（由 pitta-app 用 TaskRunner::set_timeout 清理）
    pub browse_loaded_generation: Option<u64>,
    pub browse_save_seq: u64,
    pub browse_dirty: bool,
    pub batch_target_dir: Option<PathBuf>,
    pub batch_ignore_filter: bool,
    pub batch_result: Option<String>,
    pub pipeline_version: u64,
    // ── 派生管线 ──
    pub criteria: FilterCriteria,
    pub sort_by: SortBy,
    pub sort_direction: SortDirection,
    pub display_order: Vec<usize>,
    pub stack_groups: Vec<StackGroup>,
    // ── 选择集 ──
    pub selected_indices: Vec<usize>,
    pub anchor_index: Option<usize>,
    // ── 扫描事实 ──
    pub scan_recursive: bool,
    pub scan_skip_raw: bool,
    pub scan_skip_raw_reason: ScanSkipRawReason,
    pub scan_removable_device: Option<String>,
    // ── 图像与缓存句柄 ──
    pub image_manager: ImageManager,
    pub cropped_thumbs: HashMap<String, (u64, PathBuf, (u32, u32))>,
    pub cropped_thumbs_in_flight: HashSet<(String, u64)>,
    pub media_thumb_paths: HashMap<String, (PathBuf, (u32, u32))>,
    pub media_preview_path: Option<(String, PathBuf, (u32, u32))>,
    pub media_preview_request: Option<String>,
    pub media_preview_failed: Option<String>,
    pub media_preview_cancel: Arc<AtomicBool>,
    pub subject_crop_image: Option<(String, u32, SubjectCrop)>,
    pub subject_crop_request: Option<(String, u32)>,
    pub subject_cluster_crops: HashMap<u32, SubjectCrop>,
    pub subject_cluster_crop_request: Option<(String, String)>,
    // ── 撤销日志 ──
    pub op_journal: OpJournal,
    // ── 预览与调整数据 ──
    pub preview_image: Option<(String, EncodedImage)>,
    pub preview_request: Option<String>,
    pub preview_cancel: Arc<AtomicBool>,
    pub preview_full: Option<(String, EncodedImage)>,
    pub preview_full_request: Option<String>,
    pub preview_full_cancel: Arc<AtomicBool>,
    pub raw16_cancel: Arc<AtomicBool>,
    pub raw16_request: Option<String>,
    pub preview_full_toned_params: Option<(String, AdjustParams, bool)>,
    pub preview_full_toned_request: Option<(String, AdjustParams, bool)>,
    pub adjust_full_debounce_seq: u64,
    pub adjust_full_render_seq: u64,
    pub adjust_full_settled: bool,
    pub preview_peaking: FocusPeakingConfig,
    pub preview_peaking_mask: Option<(String, EncodedImage)>,
    pub preview_histogram: Option<HistogramData>,
    pub preview_base_histogram: Option<HistogramData>,
    pub preview_clip_mask: Option<(String, EncodedImage)>,
    pub preview_base_image: Option<(String, EncodedImage)>,
    pub adjust: AdjustParams,
    pub adjust_path: Option<String>,
    pub adjust_dirty: bool,
    pub adjust_persist_seq: u64,
    pub adjust_render_seq: u64,
    pub adjust_preview_toned: bool,
    pub adjust_preview_16bit: bool,
    pub adjust_clipboard: Option<AdjustParams>,
    pub adjust_before_change: Option<AdjustParams>,
    // ── 裁切与拉直 ──
    pub crop_draft: CropParams,
    pub crop_session_origin: CropParams,
    pub crop_rotate_base: Option<CropParams>,
    pub crop_clipboard: Option<CropParams>,
    pub crop_canvas_image: Option<(String, RgbaFrame)>,
    pub crop_canvas_geom_key: Option<(
        String,
        i32,
        u8,
        bool,
        bool,
        (i32, i32, i32, i32, i32, i32, i32),
    )>,
    pub crop_canvas_seq: u64,
    pub crop_canvas_settle_seq: u64,
    pub crop_canvas_in_flight: bool,
    pub crop_canvas_pending: Option<(String, photo_domain::SourceFile, AdjustParams, u32)>,
    // ── 识别缓存 ──
    pub capture_highlights: HashMap<String, CaptureHighlight>,
    pub lifer_paths: HashSet<String>,
    pub protected_count: usize,
    pub photo_embeddings: HashMap<String, PhotoEmbedding>,
    pub semantic_prototypes: Option<Arc<SemanticPrototypeBank>>,
    pub semantic_matches: HashMap<String, SemanticMatch>,
    pub semantic_text_query_vec: Option<(String, Vec<f32>)>,
    pub similarity_target: Option<SimilarityTarget>,
    pub semantic_chips: Vec<SemanticChip>,
    pub semantic_backend: SharedSemanticBackend,
    pub semantic_text_encoder_absent: bool,
    // ── 导出与复制 ──
    pub export: ExportDraft,
    pub copy: CopyDraft,
    pub export_results: Vec<(String, Result<String, String>)>,
    pub copy_results: Vec<(String, CopyOutcome)>,
    pub copy_cancelled: bool,
    pub gps_place_cache: HashMap<String, Option<photo_engine::geo::GeoPlace>>,
    /// 当前目录来自 `FolderDb::geo_overrides` 的单照片位置展示名覆写（键为 `primary_path`）。
    pub geo_override_locations: HashMap<String, String>,
    pub gps_resolving: HashSet<String>,
    pub removable_drives: Vec<photo_engine::removable::DriveInfo>,
    // ── 模型句柄 ──
    pub recognizer: SharedRecognizer,
    pub recognizer_resident: Arc<AtomicBool>,
    pub recognizer_last_used: Instant,
    pub recognizer_active_jobs: Arc<AtomicUsize>,
    pub recognizer_last_used_ms: Arc<AtomicU64>,
    pub tagger_engine: Arc<parking_lot::Mutex<Option<SharedImageTagger>>>,
    pub image_denoiser: Arc<parking_lot::Mutex<Option<SharedImageDenoiser>>>,
    pub image_upscaler: Arc<parking_lot::Mutex<Option<SharedImageUpscaler>>>,
    pub audio_recognizer: Arc<parking_lot::Mutex<Option<SharedAudioRecognizer>>>,
    pub quick_identify_active: Arc<AtomicUsize>,
    pub audio_recognize_active: Arc<AtomicUsize>,
    // ── 插件界面数据 ──
    pub plugin_capabilities: photo_plugin::EffectiveCapabilities,
    pub plugin_generation: u64,
    pub plugins_ui: PluginsDialogState,
    pub active_plugin_center_view: Option<String>,
    pub active_plugin_tool_windows: ActivePluginToolWindows,
    pub plugin_preview_overlays: Vec<photo_plugin::PreviewOverlayItem>,
    pub plugin_preview_overlay_source: Option<(String, String)>,
    pub active_plugin_popover: Option<ActivePluginPopover>,
    pub plugin_overflow_popover: Option<PluginOverflowGroup>,
    pub pending_plugin_trash: Option<PendingPluginTrash>,
    pub pending_plugin_effects: Vec<(String, Vec<photo_plugin::HostEffect>)>,
    pub pending_host_actions: Arc<parking_lot::Mutex<Vec<PendingHostAction>>>,
    pub active_plugin_jobs: Vec<PluginBackgroundJob>,
    pub plugin_startup_automations_done: bool,
    // ── 视图状态 ──
    pub view_mode: ViewMode,
    pub view_before_slideshow: ViewMode,
    pub slideshow_pos: usize,
    pub slideshow_paused: bool,
    pub compare_mode: bool,
    pub compare_secondary_path: Option<String>,
    pub compare_secondary_image: Option<(String, EncodedImage)>,
    pub compare_secondary_request: Option<String>,
    pub compare_secondary_cancel: Arc<AtomicBool>,
    pub selected_subject_index: Option<u32>,
    pub subject_review_focus: bool,
    pub subject_delete_confirm: Option<u32>,
    pub subject_cluster_species: Option<String>,
    pub info_exif_expanded: bool,
    pub smart_views_collapsed: bool,
    pub settings_tab: SettingsTab,
    pub active_dialog: Option<ActiveDialog>,
    pub filter_bar_expanded: bool,
    pub client_title_bar: bool,
    pub active_location_filter: Option<String>,
    pub grid_columns: usize,
    pub left_panel_width: f32,
    pub right_panel_width: f32,
    pub bottom_panel_height: f32,
    pub viewing_popover_open: bool,
    pub semantic_bar_expanded: bool,
    pub import_menu_open: bool,
    pub media_menu_open: bool,
    pub cull_menu_open: bool,
    pub organize_menu_open: bool,
    pub export_menu_open: bool,
    pub overflow_menu_open: bool,
    pub task_center_open: bool,
    pub command_palette_query: String,
    pub command_palette_selected: usize,
    pub pending_focus_command_palette: bool,
    pub pending_activate_review_panel: bool,
    pub pending_focus_root: bool,
    pub preview_zoom: f64,
    pub preview_pan: (f64, f64),
    pub show_bbox: bool,
    pub show_focus: bool,
    pub show_clipping: bool,
    pub preview_shadow_boost: bool,
    pub before_after_held: bool,
    pub lights_out: LightsOutMode,
    pub lights_out_toast: Option<(LightsOutMode, u64)>,
    pub lights_out_toast_gen: u64,
    pub discovery_toast: Option<(DiscoveryToast, u64)>,
    pub discovery_toast_gen: u64,
    pub preview_viewport_size: Option<(f64, f64)>,
    pub preview_image_rect: Option<(f64, f64, f64, f64)>,
    pub preview_drag_start: Option<(f64, f64)>,
    pub region_select: bool,
    pub region_shift_held: bool,
    pub region_drag_start: Option<(f64, f64)>,
    pub region_bbox: Option<BBox>,
    pub crop_mode: bool,
    pub crop_drag: CropDragState,
    pub crop_hover: Option<CropHit>,
    pub crop_straighten_tool: bool,
    pub crop_guide: CropGuideMode,
    pub crop_guide_orientation: u8,
    pub crop_guide_visibility: CropOverlayVisibility,
    pub crop_custom_ratio_open: bool,
    pub status_message: Option<(String, Instant)>,
    pub pending_select_path: Option<String>,
    pub context_menu: Option<PhotoContextMenu>,

    // ── 暂留的旧机制字段（S3 任务板、S4 任务迁移时替换为 TaskBoard/CancelToken）──
    pub scan_generation: u64,
    pub is_scanning: bool,
    pub scan_stage: Option<String>,
    pub scan_done: u32,
    pub scan_total: u32,
    pub scan_cancel: Arc<AtomicBool>,
    pub library_content_revision: u64,
    pub lifer_revision: u64,
    pub thumb_done: usize,
    pub thumb_total: usize,
    pub thumb_scheduler: Option<photo_engine::thumbnail_scheduler::ThumbnailScheduler>,
    pub last_thumb_viewport_key: std::cell::Cell<(u64, u8, usize, usize)>,
    pub is_recognizing: bool,
    pub recognize_done: u32,
    pub recognize_total: u32,
    pub recognize_current: String,
    pub recognize_cancel: Arc<AtomicBool>,
    pub recognize_force_overwrite: bool,
    pub is_tagging: bool,
    pub tagging_done: u32,
    pub tagging_total: u32,
    pub tagging_cancel: Arc<AtomicBool>,
    pub is_denoising: bool,
    pub denoise_done_tiles: u32,
    pub denoise_total_tiles: u32,
    pub denoise_cancel: Arc<AtomicBool>,
    pub denoised_preview: Option<DenoisedPreview>,
    pub denoise_compare_original: bool,
    pub is_exporting: bool,
    pub export_done: u32,
    pub export_total: u32,
    pub export_current: String,
    pub export_cancel: Arc<AtomicBool>,
    pub is_copying: bool,
    pub copy_done: u32,
    pub copy_total: u32,
    pub copy_current: String,
    pub copy_cancel: Arc<AtomicBool>,
    pub is_extracting_embeddings: bool,
    pub embed_extract_done: u32,
    pub embed_extract_total: u32,
    pub embed_extract_cancel: Arc<AtomicBool>,
    pub semantic_query_seq: u64,
    pub region_recognizing: bool,
    pub region_recog_gen: u64,
    pub layout_save_generation: u64,
    pub task_started_at: std::cell::RefCell<HashMap<&'static str, Instant>>,
}

/// 从 GPS 地点缓存或离线省界解析照片地点名（避免对 `State` 整体借用冲突）。
fn location_label_from(
    geo_override_locations: &HashMap<String, String>,
    gps_place_cache: &HashMap<String, Option<photo_engine::geo::GeoPlace>>,
    item: &CaptureMeta,
) -> Option<String> {
    if let Some(ov_loc) = geo_override_locations
        .get(&item.primary_path)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return Some(ov_loc.to_owned());
    }
    let (lat, lon) = (item.gps_lat?, item.gps_lon?);
    if !(lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon))
    {
        return None;
    }
    let key = photo_engine::geo::cache_key(lat, lon);
    if let Some(Some(place)) = gps_place_cache.get(&key) {
        if let Some(spot) = place.spot_name().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(spot.to_owned());
        }
        if !place.display_name.trim().is_empty() {
            return Some(place.display_name.clone());
        }
    }
    photo_engine::geo::offline_province_for_coord(lat, lon).map(|p| p.name.to_owned())
}

/// 根据经纬度与自定义地点名构造逆地理缓存项（自动附带中国离线省级归属）。
pub fn build_override_geo_place(
    lat: f64,
    lon: f64,
    location_name: &str,
) -> photo_engine::geo::GeoPlace {
    let loc = location_name.trim();
    let province = if pitta_model::is_valid_gps_coord(lat, lon) {
        photo_engine::geo::offline_province_for_coord(lat, lon).map(|p| p.name.to_owned())
    } else {
        None
    };
    let country = province.as_ref().map(|_| "中国".to_owned());
    let country_code = province.as_ref().map(|_| "CN".to_owned());
    let built = photo_engine::geo::GeoPlace::build_display_name(
        country.as_deref(),
        province.as_deref(),
        None,
        None,
        (!loc.is_empty()).then_some(loc),
    );
    photo_engine::geo::GeoPlace {
        country,
        country_code,
        province,
        city: None,
        district: None,
        locality: (!loc.is_empty()).then(|| loc.to_owned()),
        display_name: if built.is_empty() {
            loc.to_owned()
        } else {
            built
        },
    }
}

fn strip_verbatim_and_slash(raw: &str) -> String {
    let norm = raw.replace('\\', "/");
    if let Some(rest) = norm
        .strip_prefix("//?/UNC/")
        .or_else(|| norm.strip_prefix("//?/unc/"))
    {
        return format!("//{rest}");
    }
    if let Some(rest) = norm.strip_prefix("//?/") {
        return rest.to_string();
    }
    norm
}

/// 将 `primary_path` 转为相对 `current_dir` 的正斜杠相对路径键（与 `folder_db` 统一口径）。
pub fn rel_path_for_capture(dir: Option<&std::path::Path>, primary_path: &str) -> String {
    let p = std::path::Path::new(primary_path);
    if let Some(root) = dir {
        if let Ok(rel) = p.strip_prefix(root) {
            return rel.to_string_lossy().replace('\\', "/");
        }
        let root_norm = strip_verbatim_and_slash(&root.to_string_lossy());
        let root_trimmed = root_norm.trim_end_matches('/');
        let path_norm = strip_verbatim_and_slash(primary_path);
        if !root_trimmed.is_empty() {
            if let Some(rest) = path_norm.strip_prefix(root_trimmed)
                && let Some(after) = rest.strip_prefix('/')
            {
                return after.to_string();
            }
            #[cfg(windows)]
            {
                let root_lower = root_trimmed.to_lowercase();
                let path_lower = path_norm.to_lowercase();
                if path_lower.starts_with(&root_lower) {
                    let tail = &path_norm[root_trimmed.len()..];
                    if let Some(after) = tail.strip_prefix('/') {
                        return after.to_string();
                    }
                }
            }
        }
    }
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| primary_path.replace('\\', "/"))
}

/// 读取便携配置（缺失/损坏回退默认）。启动与 State 共用同一份加载逻辑。
pub fn load_app_config() -> AppConfig {
    photo_config::determine_config_path()
        .ok()
        .as_deref()
        .and_then(|path| photo_config::load_config(path).ok())
        .unwrap_or_default()
}

/// 定位只读资产根目录（`data/bird_catalog.db`、预装 `plugins/` 或兼容 `models/`），统一委托 `photo_config::data_root()`。
pub fn data_root() -> Option<PathBuf> {
    photo_config::data_root()
}

/// 全局物种索引库（`global.db`）的存储目录。
pub fn global_db_dir() -> Option<PathBuf> {
    photo_config::config_dir().ok()
}

/// 在指定可写目录打开全局物种索引库（失败仅记日志并降级返回 `None`，不阻塞启动）。
pub(crate) fn open_global_db_in(dir: &std::path::Path) -> Option<GlobalDb> {
    match GlobalDb::open(dir) {
        Ok(db) => Some(db),
        Err(e) => {
            tracing::warn!("打开全局索引库失败 ({}/global.db): {e}", dir.display());
            None
        }
    }
}

fn open_global_db() -> Option<GlobalDb> {
    match photo_config::config_dir() {
        Ok(dir) => {
            let db = open_global_db_in(&dir)?;
            // 后台轻量巡检一次已删除的本地目录与旧版嵌套重复键（离线移动盘自动跳过），不阻塞启动
            let bg_db = db.clone();
            std::thread::spawn(move || match bg_db.prune_missing_entries() {
                Ok((folders, rows)) if folders > 0 || rows > 0 => {
                    tracing::info!(
                        "global.db 启动巡检：清理 {} 个失效目录、整理 {} 条记录",
                        folders,
                        rows
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("global.db 启动巡检跳过: {e}"),
            });
            Some(db)
        }
        Err(e) => {
            tracing::warn!("无法定位全局索引库目录（config_dir 失败）: {e}");
            None
        }
    }
}

fn canonicalize_recognition_region(raw: &str) -> String {
    let trimmed = raw.trim();
    if matches!(
        trimmed,
        "" | "全国" | "中国" | "中国（全国）" | "中国(全国)"
    ) {
        String::new()
    } else if let Some(canonical) = photo_recognize::region::normalize_china_province_name(trimmed)
    {
        canonical.to_string()
    } else {
        trimmed.to_string()
    }
}

impl State {
    /// 在内存中构造默认 State（不读配置文件、不打开全局索引库；由调用方注入配置与数据库）。
    pub fn with_config(
        mut app_config: AppConfig,
        global_db: Option<GlobalDb>,
        plugin_generation: u64,
        plugins_ui: PluginsDialogState,
    ) -> Self {
        app_config.recognition_region =
            canonicalize_recognition_region(&app_config.recognition_region);
        let favorite_dirs = app_config.favorite_dirs.iter().map(PathBuf::from).collect();
        let recent_dirs = app_config
            .recent_directories
            .iter()
            .map(PathBuf::from)
            .collect();
        let left_panel_width = app_config.left_panel_width.clamp(200, 480) as f32;
        let right_panel_width = (app_config.right_panel_width as f32)
            .clamp(RIGHT_PANEL_MIN_WIDTH, RIGHT_PANEL_MAX_WIDTH);
        let bottom_panel_height = (app_config.bottom_panel_height as f32).clamp(
            pitta_model::workspace::BOTTOM_PANEL_MIN_HEIGHT,
            pitta_model::workspace::BOTTOM_PANEL_MAX_HEIGHT,
        );
        let smart_views_collapsed = app_config.smart_views_collapsed;
        let scan_recursive = app_config.include_subdirectories;
        let copy_dest = app_config.copy_dir.clone().map(PathBuf::from);

        let mut criteria = default_filter_criteria();
        criteria.review_threshold = app_config.recognition_review_threshold;
        criteria.review_gap_threshold = app_config.recognition_review_gap_threshold;

        let recognizer: SharedRecognizer = Arc::new(parking_lot::Mutex::new(None));
        let recognizer_resident = Arc::new(AtomicBool::new(false));
        let init_grid_columns = app_config.grid_columns.max(1) as usize;
        let mut extra_settings = BTreeMap::new();
        let init_theme_mode = match app_config
            .theme_mode
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("dark") => "dark",
            Some("light") => "light",
            Some("system") => "system",
            _ => match app_config.theme {
                photo_config::Theme::Light => "light",
                photo_config::Theme::Dark => "dark",
            },
        };
        extra_settings.insert("theme_mode".into(), init_theme_mode.into());
        if let Some(d) = app_config
            .grid_density
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .filter(|s| s == "comfortable" || s == "compact")
        {
            extra_settings.insert("grid_density".into(), d);
        }
        if let Some(fg) = app_config
            .batch_filter_guard
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .filter(|s| s == "lock" || s == "confirm")
        {
            extra_settings.insert("batch_filter_guard".into(), fg);
        }

        Self {
            app_config,
            persist_config: false,
            config_path_override: None,
            extra_settings,
            favorite_dirs,
            recent_dirs,
            subdirs: Vec::new(),
            current_dir: None,
            dir_history: Vec::new(),
            items: Vec::new(),
            folder_db: None,
            global_db,
            thumbs: BoundedLru::new(THUMB_LRU_CAPACITY),
            browse_loaded_generation: None,
            browse_save_seq: 0,
            browse_dirty: false,
            batch_target_dir: None,
            batch_ignore_filter: false,
            batch_result: None,
            pipeline_version: 0,
            criteria,
            sort_by: SortBy::FileName,
            sort_direction: SortDirection::Ascending,
            display_order: Vec::new(),
            stack_groups: Vec::new(),
            selected_indices: Vec::new(),
            anchor_index: None,
            scan_recursive,
            scan_skip_raw: false,
            scan_skip_raw_reason: ScanSkipRawReason::None,
            scan_removable_device: None,
            image_manager: ImageManager::new(None),
            cropped_thumbs: HashMap::new(),
            cropped_thumbs_in_flight: HashSet::new(),
            media_thumb_paths: HashMap::new(),
            media_preview_path: None,
            media_preview_request: None,
            media_preview_failed: None,
            media_preview_cancel: Arc::new(AtomicBool::new(false)),
            subject_crop_image: None,
            subject_crop_request: None,
            subject_cluster_crops: HashMap::new(),
            subject_cluster_crop_request: None,
            op_journal: OpJournal::new(),
            preview_image: None,
            preview_request: None,
            preview_cancel: Arc::new(AtomicBool::new(false)),
            preview_full: None,
            preview_full_request: None,
            preview_full_cancel: Arc::new(AtomicBool::new(false)),
            raw16_cancel: Arc::new(AtomicBool::new(false)),
            raw16_request: None,
            preview_full_toned_params: None,
            preview_full_toned_request: None,
            adjust_full_debounce_seq: 0,
            adjust_full_render_seq: 0,
            adjust_full_settled: true,
            preview_peaking: FocusPeakingConfig::default(),
            preview_peaking_mask: None,
            preview_histogram: None,
            preview_base_histogram: None,
            preview_clip_mask: None,
            preview_base_image: None,
            adjust: AdjustParams::default(),
            adjust_path: None,
            adjust_dirty: false,
            adjust_persist_seq: 0,
            adjust_render_seq: 0,
            adjust_preview_toned: false,
            adjust_preview_16bit: false,
            adjust_clipboard: None,
            adjust_before_change: None,
            crop_draft: CropParams::default(),
            crop_session_origin: CropParams::default(),
            crop_rotate_base: None,
            crop_clipboard: None,
            crop_canvas_image: None,
            crop_canvas_geom_key: None,
            crop_canvas_seq: 0,
            crop_canvas_settle_seq: 0,
            crop_canvas_in_flight: false,
            crop_canvas_pending: None,
            capture_highlights: HashMap::new(),
            lifer_paths: HashSet::new(),
            protected_count: 0,
            photo_embeddings: HashMap::new(),
            semantic_prototypes: None,
            semantic_matches: HashMap::new(),
            semantic_text_query_vec: None,
            similarity_target: None,
            semantic_chips: Vec::new(),
            semantic_backend: Arc::new(parking_lot::Mutex::new(None)),
            semantic_text_encoder_absent: false,
            export: ExportDraft::default(),
            copy: CopyDraft {
                scope: CopyScope::VisibleRange,
                pair_raw: true,
                dest_dir: copy_dest,
                preview_files: 0,
                preview_bytes: 0,
                preview_conflicts: 0,
                preview_skipped_same: 0,
                preview_generation: 0,
                preview_fingerprint: None,
            },
            export_results: Vec::new(),
            copy_results: Vec::new(),
            copy_cancelled: false,
            gps_place_cache: HashMap::new(),
            geo_override_locations: HashMap::new(),
            gps_resolving: HashSet::new(),
            removable_drives: Vec::new(),
            recognizer,
            recognizer_resident,
            recognizer_last_used: Instant::now(),
            recognizer_active_jobs: Arc::new(AtomicUsize::new(0)),
            recognizer_last_used_ms: Arc::new(AtomicU64::new(0)),
            tagger_engine: Arc::new(parking_lot::Mutex::new(None)),
            image_denoiser: Arc::new(parking_lot::Mutex::new(None)),
            image_upscaler: Arc::new(parking_lot::Mutex::new(None)),
            audio_recognizer: Arc::new(parking_lot::Mutex::new(None)),
            quick_identify_active: Arc::new(AtomicUsize::new(0)),
            audio_recognize_active: Arc::new(AtomicUsize::new(0)),
            plugin_capabilities: photo_plugin::EffectiveCapabilities::default(),
            plugin_generation,
            plugins_ui,
            active_plugin_center_view: None,
            active_plugin_tool_windows: ActivePluginToolWindows::default(),
            plugin_preview_overlays: Vec::new(),
            plugin_preview_overlay_source: None,
            active_plugin_popover: None,
            plugin_overflow_popover: None,
            pending_plugin_trash: None,
            pending_plugin_effects: Vec::new(),
            pending_host_actions: Arc::new(parking_lot::Mutex::new(Vec::new())),
            active_plugin_jobs: Vec::new(),
            plugin_startup_automations_done: false,
            view_mode: ViewMode::Grid,
            view_before_slideshow: ViewMode::Grid,
            slideshow_pos: 0,
            slideshow_paused: false,
            compare_mode: false,
            compare_secondary_path: None,
            compare_secondary_image: None,
            compare_secondary_request: None,
            compare_secondary_cancel: Arc::new(AtomicBool::new(false)),
            selected_subject_index: None,
            subject_review_focus: false,
            subject_delete_confirm: None,
            subject_cluster_species: None,
            info_exif_expanded: true,
            smart_views_collapsed,
            settings_tab: SettingsTab::General,
            active_dialog: None,
            filter_bar_expanded: false,
            client_title_bar: false,
            active_location_filter: None,
            grid_columns: init_grid_columns,
            left_panel_width,
            right_panel_width,
            bottom_panel_height,
            viewing_popover_open: false,
            semantic_bar_expanded: false,
            import_menu_open: false,
            media_menu_open: false,
            cull_menu_open: false,
            organize_menu_open: false,
            export_menu_open: false,
            overflow_menu_open: false,
            task_center_open: false,
            command_palette_query: String::new(),
            command_palette_selected: 0,
            pending_focus_command_palette: false,
            pending_activate_review_panel: false,
            pending_focus_root: false,
            preview_zoom: 1.0,
            preview_pan: (0.0, 0.0),
            show_bbox: true,
            show_focus: false,
            show_clipping: false,
            preview_shadow_boost: false,
            before_after_held: false,
            lights_out: LightsOutMode::Off,
            lights_out_toast: None,
            lights_out_toast_gen: 0,
            discovery_toast: None,
            discovery_toast_gen: 0,
            preview_viewport_size: None,
            preview_image_rect: None,
            preview_drag_start: None,
            region_select: false,
            region_shift_held: false,
            region_drag_start: None,
            region_bbox: None,
            crop_mode: false,
            crop_drag: CropDragState::None,
            crop_hover: None,
            crop_straighten_tool: false,
            crop_guide: CropGuideMode::RuleOfThirds,
            crop_guide_orientation: 0,
            crop_guide_visibility: CropOverlayVisibility::Always,
            crop_custom_ratio_open: false,
            status_message: None,
            pending_select_path: None,
            context_menu: None,
            // 暂留的旧机制字段
            scan_generation: 0,
            is_scanning: false,
            scan_stage: None,
            scan_done: 0,
            scan_total: 0,
            scan_cancel: Arc::new(AtomicBool::new(false)),
            library_content_revision: 0,
            lifer_revision: 0,
            thumb_done: 0,
            thumb_total: 0,
            thumb_scheduler: None,
            last_thumb_viewport_key: std::cell::Cell::new((0, 0, 0, 0)),
            is_recognizing: false,
            recognize_done: 0,
            recognize_total: 0,
            recognize_current: String::new(),
            recognize_cancel: Arc::new(AtomicBool::new(false)),
            recognize_force_overwrite: false,
            is_tagging: false,
            tagging_done: 0,
            tagging_total: 0,
            tagging_cancel: Arc::new(AtomicBool::new(false)),
            is_denoising: false,
            denoise_done_tiles: 0,
            denoise_total_tiles: 0,
            denoise_cancel: Arc::new(AtomicBool::new(false)),
            denoised_preview: None,
            denoise_compare_original: false,
            is_exporting: false,
            export_done: 0,
            export_total: 0,
            export_current: String::new(),
            export_cancel: Arc::new(AtomicBool::new(false)),
            is_copying: false,
            copy_done: 0,
            copy_total: 0,
            copy_current: String::new(),
            copy_cancel: Arc::new(AtomicBool::new(false)),
            is_extracting_embeddings: false,
            embed_extract_done: 0,
            embed_extract_total: 0,
            embed_extract_cancel: Arc::new(AtomicBool::new(false)),
            semantic_query_seq: 0,
            region_recognizing: false,
            region_recog_gen: 0,
            layout_save_generation: 0,
            task_started_at: std::cell::RefCell::new(HashMap::new()),
        }
    }

    /// 构造默认 State：读取配置、打开全局索引库（与 photo-ui AppState::new 同口径）。
    ///
    /// 插件进程句柄（PluginManager/PluginRuntime）由 pitta-plugin-host 负责；本方法只记录
    /// `plugin_generation` 与空的界面数据。
    pub fn new() -> Self {
        let app_config = load_app_config();
        let global_db = open_global_db();
        let mut state = Self::with_config(app_config, global_db, 0, PluginsDialogState::default());
        state.persist_config = !cfg!(test);
        state
    }

    // ── 目录打开、关闭与重扫（数据层） ──

    /// 打开目录：切前落盘当前未保存调色参数，更新 `dir_history`、`recent_dirs`、`app_config` 并落盘配置。
    /// 若此前已打开不同目录，会把旧目录压入 `dir_history`（最多保留 64 条）。
    /// 扫描本身由任务层的 Scan 任务发起，结果经 `commit_from_task` 写回 `items` 与 `folder_db`。
    pub fn open_directory(&mut self, dir: PathBuf) {
        self.open_directory_with_options(dir, true, true);
    }

    /// 按可选历史与最近列表策略打开目录：
    /// - `record_history`: 为真且目标目录与旧 `current_dir` 不同时，将旧目录压入 `dir_history`（最多保留 64 条）；
    /// - `record_recent`: 为真时更新 `recent_dirs` 与 `app_config.recent_directories`（最多保留 20 条）；
    ///   为假时保持 `recent_dirs` 与 `app_config.recent_directories` 原有内容与顺序完全不变。
    /// 无论 `record_recent` 取何值，均会落盘未保存调色、更新 `app_config.last_directory` 并 `save_config()`、
    /// 切换 `current_dir`、清空当前目录清单并刷新 `subdirs`。
    pub fn open_directory_with_options(
        &mut self,
        dir: PathBuf,
        record_history: bool,
        record_recent: bool,
    ) {
        self.flush_adjustments();
        if record_history
            && let Some(prev) = self.current_dir.as_ref()
            && prev != &dir
        {
            const MAX_DIR_HISTORY: usize = 64;
            if self.dir_history.len() >= MAX_DIR_HISTORY {
                self.dir_history.remove(0);
            }
            self.dir_history.push(prev.clone());
        }
        if record_recent {
            const MAX_RECENT_DIRS: usize = 20;
            self.recent_dirs.retain(|d| d != &dir);
            self.recent_dirs.insert(0, dir.clone());
            self.recent_dirs.truncate(MAX_RECENT_DIRS);
            self.app_config.recent_directories = self
                .recent_dirs
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
        }
        self.app_config.last_directory = Some(dir.to_string_lossy().to_string());
        self.save_config();

        self.current_dir = Some(dir);
        self.clear_directory_data();
        self.refresh_subdirs();
    }

    /// 刷新当前目录的直接子目录列表（跳过隐藏目录如 `.pt`，按目录名排序）。
    pub fn refresh_subdirs(&mut self) {
        let Some(dir) = self.current_dir.as_deref() else {
            self.subdirs.clear();
            return;
        };
        let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') {
                    return None;
                }
                let path = entry.path();
                path.is_dir().then_some(path)
            })
            .collect();
        children.sort_by(|a, b| {
            let na = a.file_name().map(|n| n.to_string_lossy().to_lowercase());
            let nb = b.file_name().map(|n| n.to_string_lossy().to_lowercase());
            na.cmp(&nb)
        });
        self.subdirs = children;
    }

    /// 打开目录但不记录历史（用于后退导航，避免把当前目录重新压回栈顶）。
    pub fn open_directory_no_history(&mut self, dir: PathBuf) {
        self.current_dir = Some(dir);
        self.clear_directory_data();
        self.refresh_subdirs();
    }

    /// 是否存在可返回的浏览历史目录。
    pub fn can_go_back(&self) -> bool {
        !self.dir_history.is_empty()
    }

    /// 弹出并返回上一个浏览历史目录。
    pub fn pop_dir_history(&mut self) -> Option<PathBuf> {
        self.dir_history.pop()
    }

    /// 当前目录的上级目录（根目录或无目录时返回 None）。
    pub fn parent_dir(&self) -> Option<PathBuf> {
        self.current_dir
            .as_deref()
            .and_then(|p| p.parent())
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
    }

    /// 是否存在可跳转的上级目录。
    pub fn can_go_up(&self) -> bool {
        self.parent_dir().is_some()
    }

    /// 关闭目录：清空 `current_dir`、历史、清单、选中与缩略图路径缓存。
    pub fn close_directory(&mut self) {
        self.current_dir = None;
        self.dir_history.clear();
        self.subdirs.clear();
        self.clear_directory_data();
        self.thumbs.clear();
    }

    /// 重扫当前目录：保持 `current_dir` 与扫描模式，只重置清单与管线。
    /// 未打开目录时不做任何事。
    pub fn rescan_directory(&mut self) {
        if self.current_dir.is_some() {
            self.clear_directory_data();
        }
    }

    /// 开启一个后台推理任务守卫（覆盖批量识别、框选识别、向量提取等），供空闲卸载探测识别忙碌态。
    pub fn begin_recognizer_job(&self) -> RecognizerJobGuard {
        RecognizerJobGuard::new(
            Arc::clone(&self.recognizer_active_jobs),
            Arc::clone(&self.recognizer_last_used_ms),
        )
    }

    /// 刷新识别器最近使用时间（同步更新 `Instant` 与跨线程原子毫秒戳）。
    pub fn touch_recognizer_used(&mut self) {
        self.recognizer_last_used = Instant::now();
        self.recognizer_last_used_ms
            .store(monotonic_recognizer_ms(), Ordering::Release);
    }

    /// 判断识别器是否正被任一前台/后台推理流程占用。
    pub fn is_recognizer_busy(&self) -> bool {
        self.recognizer_active_jobs.load(Ordering::Acquire) > 0
            || self.quick_identify_active.load(Ordering::Acquire) > 0
            || self.is_recognizing
            || self.region_recognizing
            || self.is_extracting_embeddings
    }

    /// 计算识别器距最近一次活跃的真实空闲时长（综合引擎侧 `recognizer_last_used` 与后台原子心跳取较小值）。
    pub fn recognizer_idle_elapsed(&self) -> Duration {
        let base = self.recognizer_last_used.elapsed();
        let atomic_ts = self.recognizer_last_used_ms.load(Ordering::Acquire);
        if atomic_ts == 0 {
            return base;
        }
        let now_ms = monotonic_recognizer_ms();
        let atomic_elapsed = Duration::from_millis(now_ms.saturating_sub(atomic_ts));
        base.min(atomic_elapsed)
    }

    /// 目录级数据的公共重置：递增 `scan_generation` 会话栅栏、置位全部目录任务取消标志，并清空清单、文件夹库、选中与预览槽位。
    fn clear_directory_data(&mut self) {
        self.scan_generation = self.scan_generation.wrapping_add(1);
        self.scan_cancel.store(true, Ordering::Release);
        self.scan_cancel = Arc::new(AtomicBool::new(false));
        self.recognize_cancel.store(true, Ordering::Release);
        self.recognize_cancel = Arc::new(AtomicBool::new(false));
        self.is_recognizing = false;
        self.tagging_cancel.store(true, Ordering::Release);
        self.tagging_cancel = Arc::new(AtomicBool::new(false));
        self.is_tagging = false;
        self.denoise_cancel.store(true, Ordering::Release);
        self.denoise_cancel = Arc::new(AtomicBool::new(false));
        self.is_denoising = false;
        self.denoised_preview = None;
        self.embed_extract_cancel.store(true, Ordering::Release);
        self.embed_extract_cancel = Arc::new(AtomicBool::new(false));
        self.is_extracting_embeddings = false;
        self.photo_embeddings.clear();
        self.semantic_matches.clear();
        self.similarity_target = None;
        self.region_recognizing = false;
        self.region_bbox = None;
        self.region_recog_gen = self.region_recog_gen.wrapping_add(1);
        self.items = Vec::new();
        self.folder_db = None;
        self.geo_override_locations.clear();
        self.selected_indices = Vec::new();
        self.anchor_index = None;
        self.display_order = Vec::new();
        self.stack_groups = Vec::new();
        self.cancel_all_preview_loads();
        self.recompute_pipeline();
    }

    /// 读取缩略图路径缓存（未命中返回 None）。
    pub fn cached_thumb_path(
        &self,
        path: &str,
        file_size: Option<u64>,
        size: u32,
    ) -> Option<PathBuf> {
        let key = thumb_cache_key(path, file_size, size);
        self.thumbs.peek(&key).cloned()
    }

    /// 写入缩略图路径缓存。
    pub fn remember_thumb_path(
        &mut self,
        path: &str,
        file_size: Option<u64>,
        size: u32,
        thumb: PathBuf,
    ) {
        let key = thumb_cache_key(path, file_size, size);
        self.thumbs.insert(key, thumb, false);
    }

    /// 清空缩略图路径缓存。
    pub fn clear_thumb_cache(&mut self) {
        self.thumbs.clear();
    }

    /// 读取当前目录下照片清单的一页快照（按 input index 偏移分页，offset/limit 越界安全）。
    pub fn item_page(&self, offset: usize, limit: usize) -> &[CaptureMeta] {
        if offset >= self.items.len() || limit == 0 {
            return &[];
        }
        let end = offset.saturating_add(limit).min(self.items.len());
        &self.items[offset..end]
    }

    // ── 选择集与导航 ──

    // ── 选择集与导航 ──

    /// 单击选择
    pub fn select_single(&mut self, item_idx: usize) {
        let previous_primary = self.primary_selected_index();
        self.selected_indices = vec![item_idx];
        self.anchor_index = Some(item_idx);
        self.preview_zoom = 1.0;
        self.preview_pan = (0.0, 0.0);
        self.preview_drag_start = None;
        self.sync_region_overlay_to_selection(previous_primary);
        self.sync_adjustments_to_primary();
        self.refresh_copy_preview_after_selection();
    }

    /// Ctrl+单击切换选择
    pub fn toggle_select(&mut self, item_idx: usize) {
        let previous_primary = self.primary_selected_index();
        if let Some(pos) = self.selected_indices.iter().position(|&x| x == item_idx) {
            self.selected_indices.remove(pos);
            if self.anchor_index == Some(item_idx) {
                self.anchor_index = self.selected_indices.last().copied();
            }
        } else {
            self.selected_indices.push(item_idx);
            self.anchor_index = Some(item_idx);
        }
        self.sync_region_overlay_to_selection(previous_primary);
        self.sync_adjustments_to_primary();
        self.refresh_copy_preview_after_selection();
    }

    /// Shift+单击范围选择（基于 display_order）
    pub fn select_range(&mut self, target_idx: usize) {
        let previous_primary = self.primary_selected_index();
        let Some(anchor) = self.anchor_index else {
            self.select_single(target_idx);
            return;
        };

        let pos_anchor = self.display_order.iter().position(|&x| x == anchor);
        let pos_target = self.display_order.iter().position(|&x| x == target_idx);

        if let (Some(pa), Some(pt)) = (pos_anchor, pos_target) {
            let start = pa.min(pt);
            let end = pa.max(pt);
            self.selected_indices = self.display_order[start..=end].to_vec();
        } else {
            self.select_single(target_idx);
        }
        self.sync_region_overlay_to_selection(previous_primary);
        self.sync_adjustments_to_primary();
        self.refresh_copy_preview_after_selection();
    }

    /// 全选（当前筛选结果）
    pub fn select_all(&mut self) {
        let previous_primary = self.primary_selected_index();
        self.selected_indices = self.display_order.clone();
        if self.anchor_index.is_none() {
            self.anchor_index = self.selected_indices.first().copied();
        }
        self.sync_region_overlay_to_selection(previous_primary);
        self.sync_adjustments_to_primary();
        self.refresh_copy_preview_after_selection();
    }

    /// 取消全选
    pub fn deselect_all(&mut self) {
        let previous_primary = self.primary_selected_index();
        self.selected_indices.clear();
        self.anchor_index = None;
        self.sync_region_overlay_to_selection(previous_primary);
        self.sync_adjustments_to_primary();
        self.refresh_copy_preview_after_selection();
    }

    /// 聚焦到指定项（已选中则改主选，否则单选）
    pub fn focus_selection_on(&mut self, item_idx: usize) {
        let previous_primary = self.primary_selected_index();
        if self.selected_indices.contains(&item_idx) {
            self.anchor_index = Some(item_idx);
        } else {
            self.select_single(item_idx);
        }
        self.sync_region_overlay_to_selection(previous_primary);
        self.sync_adjustments_to_primary();
    }

    /// 当前主选中项的下标
    pub fn primary_selected_index(&self) -> Option<usize> {
        self.anchor_index
            .or_else(|| self.selected_indices.last().copied())
    }

    /// 当前主选中项的元数据
    pub fn primary_selected_meta(&self) -> Option<&CaptureMeta> {
        self.primary_selected_index()
            .and_then(|i| self.items.get(i))
    }

    /// 当前主选中项的原图尺寸（缺省 4000×3000）
    pub fn primary_original_dims(&self) -> (u32, u32) {
        self.primary_selected_meta()
            .map(|m| {
                (
                    m.image_width.unwrap_or(4000),
                    m.image_height.unwrap_or(3000),
                )
            })
            .unwrap_or((4000, 3000))
    }

    /// 当前操作作用的项下标（幻灯片态下只作用于当前幻灯片项）
    pub fn mark_indices(&self) -> Vec<usize> {
        match self.view_mode {
            ViewMode::Slideshow => {
                if let Some(&idx) = self.display_order.get(self.slideshow_pos) {
                    vec![idx]
                } else {
                    Vec::new()
                }
            }
            _ => self.selected_indices.clone(),
        }
    }

    /// 在堆叠组间移动导航（<- / ->）
    pub fn navigate_stack_group(&mut self, delta: isize) {
        if self.stack_groups.is_empty() {
            return;
        }

        let cur_active = self.primary_selected_index();
        let cur_group_pos = cur_active
            .and_then(|idx| {
                self.stack_groups
                    .iter()
                    .position(|g| g.members.contains(&idx))
            })
            .unwrap_or(0);

        let new_group_pos = (cur_group_pos as isize + delta)
            .clamp(0, self.stack_groups.len() as isize - 1) as usize;

        let target_group = &self.stack_groups[new_group_pos];
        self.select_single(target_group.active);
    }

    /// 堆叠内切换成员（Q / E）
    pub fn navigate_intra_stack(&mut self, delta: isize) {
        let Some(cur_idx) = self.primary_selected_index() else {
            return;
        };
        let Some(group) = self
            .stack_groups
            .iter_mut()
            .find(|g| g.members.contains(&cur_idx))
        else {
            return;
        };

        if group.members.len() <= 1 {
            return;
        }

        let cur_pos = group
            .members
            .iter()
            .position(|&x| x == cur_idx)
            .unwrap_or(0);
        let new_pos = (cur_pos as isize + delta).rem_euclid(group.members.len() as isize) as usize;

        let new_member = group.members[new_pos];
        group.active = new_member;
        self.select_single(new_member);
    }

    /// 切换到当前照片所属堆叠组的指定成员（0 基 `member_index`）。
    pub fn select_stack_member(&mut self, member_index: usize) -> bool {
        let Some(cur_idx) = self.primary_selected_index() else {
            return false;
        };
        let target_member = {
            let Some(group) = self
                .stack_groups
                .iter_mut()
                .find(|g| g.members.len() > 1 && g.members.contains(&cur_idx))
            else {
                return false;
            };
            let Some(&member) = group.members.get(member_index) else {
                return false;
            };
            group.active = member;
            member
        };
        self.select_single(target_member);
        true
    }

    /// 将当前主选照片设为所属堆叠组的主图（置为组首与 active）。
    pub fn promote_stack_leader(&mut self) -> bool {
        let Some(cur_idx) = self.primary_selected_index() else {
            return false;
        };
        let Some(group) = self
            .stack_groups
            .iter_mut()
            .find(|g| g.members.len() > 1 && g.members.contains(&cur_idx))
        else {
            return false;
        };
        if let Some(pos) = group.members.iter().position(|&m| m == cur_idx)
            && pos > 0
        {
            group.members.remove(pos);
            group.members.insert(0, cur_idx);
        }
        group.active = cur_idx;
        self.set_status_message("已设为堆叠主图");
        true
    }

    fn refresh_copy_preview_after_selection(&mut self) {
        if self.copy.scope == CopyScope::Selected {
            self.copy.preview_fingerprint = None;
        }
    }

    fn sync_region_overlay_to_selection(&mut self, previous_primary: Option<usize>) {
        if pitta_model::region::region_overlay_outdated(
            previous_primary,
            self.primary_selected_index(),
        ) {
            self.cancel_preview_load();
            self.cancel_preview_full_load();
            self.cancel_raw16_load();
            self.clear_region_box();
            self.plugin_preview_overlays.clear();
            self.plugin_preview_overlay_source = None;
            self.reset_subject_review_for_photo();
        }
    }

    /// 重算当前目录全部照片的筛选排序管线：criteria 变化后调用。
    pub fn recompute_pipeline(&mut self) {
        self.pipeline_version = self.pipeline_version.wrapping_add(1);
        self.last_thumb_viewport_key.set((0, 0, 0, 0));
        self.criteria.review_threshold = self.app_config.recognition_review_threshold;
        self.criteria.review_gap_threshold = self.app_config.recognition_review_gap_threshold;
        // 筛选一变就撤销「对全目录执行」的显式确认：解锁状态不能跨筛选条件存活，
        // 否则用户上次解锁过、这次清空筛选后会**在没有二次确认的情况下**拿到全目录批量操作权限
        if self.has_active_semantic_or_filter() {
            self.batch_ignore_filter = false;
        }

        // 1. 筛选、语义/相似检索与排序 -> display_order
        self.semantic_matches.clear();
        let query_trimmed = self.criteria.search_query.trim().to_string();
        let semantic_or_sim_active = self.similarity_target.is_some()
            || !self.semantic_chips.is_empty()
            || !query_trimmed.is_empty();

        if semantic_or_sim_active {
            // 先按全部非搜索结构化条件过滤并沿用用户排序，作为后续语义/相似排序的候选池
            let mut base_criteria = self.criteria.clone();
            base_criteria.search_query.clear();
            let base_indices = apply_filter_and_sort_with_lifers(
                &self.items,
                &base_criteria,
                self.sort_by,
                self.sort_direction,
                Some(&self.lifer_paths),
            );
            let dir = self.current_dir.as_deref();
            let cand_metas: Vec<CaptureMeta> = base_indices
                .iter()
                .map(|&i| self.items[i].clone())
                .collect();
            let cand_rels: Vec<String> = cand_metas
                .iter()
                .map(|m| rel_path_for_capture(dir, &m.primary_path))
                .collect();

            if let Some(target) = self.similarity_target.as_ref() {
                let ref_dim = target.reference_vector.len();
                let compat_sim_embs =
                    filter_embeddings_by_dim(&self.photo_embeddings, (ref_dim > 0).then_some(ref_dim));
                let ref_full = target
                    .reference_full_frame
                    .as_deref()
                    .filter(|v| v.len() == ref_dim);
                let opts = SimilarityOptions {
                    min_similarity: target.threshold,
                    include_self: false,
                    ..SimilarityOptions::default()
                };
                let mut hits = if ref_dim == 0 {
                    Vec::new()
                } else {
                    rank_visual_similarity(
                        &cand_metas,
                        &cand_rels,
                        &compat_sim_embs,
                        &target.reference_vector,
                        ref_full,
                        Some(target.rel_path.as_str()),
                        &opts,
                    )
                };
                // 若同时输入了搜索词或点亮了行为芯片，在相似结果上进一步交集收敛
                if !query_trimmed.is_empty() || !self.semantic_chips.is_empty() {
                    let extra_intents: Vec<SemanticIntent> =
                        self.semantic_chips.iter().map(|c| c.intent()).collect();
                    let text_vec = self
                        .semantic_text_query_vec
                        .as_ref()
                        .filter(|(q, v)| q.trim() == query_trimmed.as_str() && !v.is_empty())
                        .map(|(_, v)| v.as_slice());
                    let compat_text_embs =
                        filter_embeddings_by_dim(&self.photo_embeddings, text_vec.map(<[f32]>::len));
                    let ctx = HybridSearchContext {
                        embeddings: &compat_text_embs,
                        prototypes: self.semantic_prototypes.as_deref(),
                        query_text_vector: text_vec,
                        exemplar_vectors: &[],
                        extra_intents: &extra_intents,
                        min_score: photo_engine::semantic_search::DEFAULT_HYBRID_MIN_SCORE,
                    };
                    let mut sem_hits = search_hybrid(&cand_metas, &cand_rels, &query_trimmed, &ctx);
                    if let Some(qv) = text_vec {
                        let parsed = parse_semantic_query(&query_trimmed);
                        if extra_intents.is_empty() {
                            maybe_supplement_siglip2_vlm_hits(
                                &cand_metas,
                                &cand_rels,
                                &compat_text_embs,
                                &parsed,
                                qv,
                                &mut sem_hits,
                            );
                        }
                    }
                    let sem_keep: HashSet<usize> = sem_hits.into_iter().map(|m| m.index).collect();
                    hits.retain(|h| sem_keep.contains(&h.index));
                }
                let mut ordered = Vec::with_capacity(hits.len());
                for mut hit in hits {
                    let item_idx = base_indices[hit.index];
                    hit.index = item_idx;
                    self.semantic_matches
                        .insert(self.items[item_idx].primary_path.clone(), hit);
                    ordered.push(item_idx);
                }
                self.display_order = ordered;
            } else {
                let extra_intents: Vec<SemanticIntent> =
                    self.semantic_chips.iter().map(|c| c.intent()).collect();
                let text_vec = self
                    .semantic_text_query_vec
                    .as_ref()
                    .filter(|(q, v)| q.trim() == query_trimmed.as_str() && !v.is_empty())
                    .map(|(_, v)| v.as_slice());
                let compat_text_embs =
                    filter_embeddings_by_dim(&self.photo_embeddings, text_vec.map(<[f32]>::len));
                let parsed = parse_semantic_query(&query_trimmed);
                let ctx = HybridSearchContext {
                    embeddings: &compat_text_embs,
                    prototypes: self.semantic_prototypes.as_deref(),
                    query_text_vector: text_vec,
                    exemplar_vectors: &[],
                    extra_intents: &extra_intents,
                    min_score: photo_engine::semantic_search::DEFAULT_HYBRID_MIN_SCORE,
                };
                let mut hits = search_hybrid(&cand_metas, &cand_rels, &query_trimmed, &ctx);
                let mut supplemented_siglip2 = false;
                if let Some(qv) = text_vec
                    && extra_intents.is_empty()
                {
                    supplemented_siglip2 = maybe_supplement_siglip2_vlm_hits(
                        &cand_metas,
                        &cand_rels,
                        &compat_text_embs,
                        &parsed,
                        qv,
                        &mut hits,
                    );
                }
                let use_semantic_rank = !parsed.intents.is_empty()
                    || !extra_intents.is_empty()
                    || supplemented_siglip2
                    || hits.iter().any(|h| {
                        h.reasons
                            .iter()
                            .any(|r| r.starts_with("语义") || r.starts_with("相似"))
                    });

                if use_semantic_rank {
                    let mut ordered = Vec::with_capacity(hits.len());
                    for mut hit in hits {
                        let item_idx = base_indices[hit.index];
                        hit.index = item_idx;
                        self.semantic_matches
                            .insert(self.items[item_idx].primary_path.clone(), hit);
                        ordered.push(item_idx);
                    }
                    self.display_order = ordered;
                } else {
                    // 纯文件名/物种名/镜头检索：保留用户既定排序，同时记录匹配详情
                    let mut keep: HashSet<usize> = HashSet::with_capacity(hits.len());
                    for mut hit in hits {
                        let item_idx = base_indices[hit.index];
                        hit.index = item_idx;
                        keep.insert(item_idx);
                        self.semantic_matches
                            .insert(self.items[item_idx].primary_path.clone(), hit);
                    }
                    self.display_order = base_indices
                        .into_iter()
                        .filter(|idx| keep.contains(idx))
                        .collect();
                }
            }
        } else {
            self.display_order = apply_filter_and_sort_with_lifers(
                &self.items,
                &self.criteria,
                self.sort_by,
                self.sort_direction,
                Some(&self.lifer_paths),
            );
        }

        // 1b. 足迹地点筛选（若激活）
        if let Some(ref target_loc) = self.active_location_filter.clone() {
            let needle = target_loc.trim().to_ascii_lowercase();
            if !needle.is_empty() {
                let items = &self.items;
                let ov_locs = &self.geo_override_locations;
                let cache = &self.gps_place_cache;
                self.display_order.retain(|&idx| {
                    let Some(meta) = items.get(idx) else {
                        return false;
                    };
                    location_label_from(ov_locs, cache, meta)
                        .is_some_and(|loc| loc.to_ascii_lowercase().contains(&needle))
                });
            }
        }

        // 2. 堆叠分组
        self.stack_groups = match self.app_config.stack_mode {
            photo_config::StackMode::None => {
                group_singles_with_derivatives(&self.display_order, &self.items)
            }
            photo_config::StackMode::ByFileName => group_stacks(&self.display_order, &self.items),
            photo_config::StackMode::ByTime => {
                group_by_time(&self.display_order, &self.items, STACK_TIME_GAP_MS)
            }
        };

        // 4. 清理不在筛选结果内的选中项（筛选把当前图筛掉时，框选叠加层也要跟着作废）
        let previous_primary = self.primary_selected_index();
        let visible_set: HashSet<usize> = self.display_order.iter().copied().collect();
        self.selected_indices.retain(|i| visible_set.contains(i));
        if let Some(anchor) = self.anchor_index {
            if !visible_set.contains(&anchor) {
                self.anchor_index = self.selected_indices.last().copied();
            }
        }
        self.sync_region_overlay_to_selection(previous_primary);
    }

    // ── 语义与筛选 ──

    /// 是否存在生效的筛选、语义芯片、地点筛选或相似检索
    pub fn has_active_semantic_or_filter(&self) -> bool {
        pitta_model::filter::has_active_filters(&self.criteria)
            || !self.semantic_chips.is_empty()
            || self.similarity_target.is_some()
            || self
                .active_location_filter
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    /// 当前单选物种筛选名（来自 `criteria.taxon_names` 首项）。
    pub fn active_species_filter(&self) -> Option<&str> {
        self.criteria
            .taxon_names
            .first()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
    }

    /// 设置或清空物种名筛选并重算管线。
    pub fn set_species_filter(&mut self, species: Option<String>) {
        self.criteria.taxon_names.clear();
        if let Some(name) = species
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            self.criteria.taxon_names.push(name);
        }
        self.recompute_pipeline();
    }

    /// 设置或清空足迹地点筛选并重算管线。
    pub fn set_location_filter(&mut self, location: Option<String>) {
        self.active_location_filter = location
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self.recompute_pipeline();
    }

    /// 解析照片的地点显示名（优先 `geo_override_locations` 与 `gps_place_cache`，回退离线省级归属）。
    pub fn location_label_for_item(&self, item: &CaptureMeta) -> Option<String> {
        location_label_from(&self.geo_override_locations, &self.gps_place_cache, item)
    }

    // ── 非破坏照片位置覆写（geo_overrides）与 GPX 轨迹补位 ──

    fn ensure_writable_folder_db(&mut self) {
        if self.folder_db.is_some() {
            return;
        }
        let Some(ref dir) = self.current_dir else {
            return;
        };
        if !dir.is_dir() || photo_engine::removable::drive_of_path(dir).is_some() {
            return;
        }
        if let Ok(db) = FolderDb::open_in_dir(dir) {
            self.folder_db = Some(db.with_subdir_routing());
        }
    }

    fn sync_item_geo_to_global_db(&self, item_idx: usize) {
        let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_deref()) else {
            return;
        };
        let Some(meta) = self.items.get(item_idx) else {
            return;
        };
        let rel = rel_path_for_capture(Some(dir), &meta.primary_path);
        let (folder_str, file_rel) = photo_engine::global_db::canonical_photo_key(dir, &rel);
        let loc_name = self.location_label_for_item(meta);
        let prov = meta
            .gps_lat
            .zip(meta.gps_lon)
            .filter(|&(la, lo)| pitta_model::is_valid_gps_coord(la, lo))
            .and_then(|(la, lo)| {
                photo_engine::geo::offline_province_for_coord(la, lo).map(|p| p.name)
            });

        if let Some(rec) = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel).ok().flatten())
        {
            let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                &folder_str,
                &file_rel,
                &rec,
                meta.date_taken.as_deref(),
                meta.gps_lat,
                meta.gps_lon,
                prov,
                loc_name.as_deref(),
            );
            if !rows.is_empty() {
                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
            }
            return;
        }

        if meta.recognition_status == Some(photo_domain::RecognitionStatus::Unrecognized) {
            return;
        }
        let status_str = meta
            .recognition_status
            .map(|s| s.as_str().to_owned())
            .unwrap_or_else(|| "confirmed".to_owned());
        let now = photo_engine::species_decisions::now_iso_utc();
        let mut rows: Vec<photo_engine::global_db::SpeciesRow> = Vec::new();
        if !meta.subjects.is_empty() {
            for (i, s) in meta.subjects.iter().enumerate() {
                let sp = s.display_name.trim();
                if sp.is_empty() || sp == "<未识别>" {
                    continue;
                }
                let row = photo_engine::global_db::SpeciesRow {
                    folder: folder_str.clone(),
                    rel_path: file_rel.clone(),
                    subject_index: i as i32,
                    species_name: sp.to_owned(),
                    confidence: s.confidence.map(f64::from),
                    status: status_str.clone(),
                    date_taken: meta.date_taken.clone(),
                    updated_at: now.clone(),
                    subject_sharpness: meta.subject_sharpness.map(f64::from),
                    head_sharpness: meta.head_sharpness.map(f64::from),
                    aesthetic_score: meta.aesthetic_score.map(f64::from),
                    quality_score: meta.quality_score.map(f64::from),
                    is_in_flight: meta.is_in_flight,
                    gps_lat: None,
                    gps_lon: None,
                    province: None,
                    location_name: None,
                }
                .with_geo(
                    meta.gps_lat,
                    meta.gps_lon,
                    prov.map(str::to_owned),
                    loc_name.clone(),
                );
                rows.push(row);
            }
        } else if let Some(sp) = meta
            .taxon_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<未识别>")
        {
            let row = photo_engine::global_db::SpeciesRow {
                folder: folder_str.clone(),
                rel_path: file_rel.clone(),
                subject_index: 0,
                species_name: sp.to_owned(),
                confidence: meta.taxon_confidence.map(f64::from),
                status: status_str,
                date_taken: meta.date_taken.clone(),
                updated_at: now,
                subject_sharpness: meta.subject_sharpness.map(f64::from),
                head_sharpness: meta.head_sharpness.map(f64::from),
                aesthetic_score: meta.aesthetic_score.map(f64::from),
                quality_score: meta.quality_score.map(f64::from),
                is_in_flight: meta.is_in_flight,
                gps_lat: None,
                gps_lon: None,
                province: None,
                location_name: None,
            }
            .with_geo(
                meta.gps_lat,
                meta.gps_lon,
                prov.map(str::to_owned),
                loc_name,
            );
            rows.push(row);
        }
        if !rows.is_empty() {
            let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
        }
    }

    /// 将给定的 `GeoOverride` 映射表叠加到内存 `items`、`geo_override_locations` 与 `gps_place_cache`，返回命中的照片数。
    pub fn apply_geo_overrides_map(
        &mut self,
        overrides: &HashMap<String, photo_engine::folder_db::GeoOverride>,
    ) -> usize {
        if overrides.is_empty() || self.items.is_empty() {
            return 0;
        }
        let cur_dir = self.current_dir.clone();
        let mut applied = 0usize;
        for item in &mut self.items {
            let rel = rel_path_for_capture(cur_dir.as_deref(), &item.primary_path)
                .replace('\\', "/");
            let hit = overrides
                .get(&rel)
                .or_else(|| overrides.get(&item.primary_path));
            let Some(ov) = hit else {
                continue;
            };
            if !pitta_model::is_valid_gps_coord(ov.lat, ov.lon) {
                continue;
            };
            item.gps_lat = Some(ov.lat);
            item.gps_lon = Some(ov.lon);
            if let Some(loc) = ov
                .location_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.geo_override_locations
                    .insert(item.primary_path.clone(), loc.to_owned());
                self.gps_place_cache.insert(
                    photo_engine::geo::cache_key(ov.lat, ov.lon),
                    Some(build_override_geo_place(ov.lat, ov.lon, loc)),
                );
            }
            applied += 1;
        }
        applied
    }

    /// 从当前目录 `FolderDb::get_geo_overrides()` 读取覆盖经纬度与地点名并融合到内存态。
    pub fn sync_geo_overrides_from_folder_db(&mut self) -> usize {
        let Some(overrides) = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_geo_overrides().ok())
        else {
            return 0;
        };
        let count = self.apply_geo_overrides_map(&overrides);
        if count > 0 {
            self.bump_library_content_revision();
            self.recompute_pipeline();
        }
        count
    }

    /// 批量赋位置：写入 `FolderDb::set_geo_overrides_batch`（`source = "manual"`），同步内存 `items`、`gps_place_cache` 与 `GlobalDb`。
    pub fn batch_assign_location(
        &mut self,
        scope: pitta_model::GeoAssignScope,
        lat: f64,
        lon: f64,
        location_name: Option<&str>,
    ) -> Result<usize, String> {
        if !pitta_model::is_valid_gps_coord(lat, lon) {
            return Err("经纬度超出合法范围".to_owned());
        }
        let loc_opt = location_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref loc) = loc_opt {
            self.gps_place_cache.insert(
                photo_engine::geo::cache_key(lat, lon),
                Some(build_override_geo_place(lat, lon, loc)),
            );
        }

        let targets = pitta_model::geo_assign_targets(&self.items, &self.selected_indices, scope);
        if targets.is_empty() {
            return Ok(0);
        }

        self.ensure_writable_folder_db();
        let now = photo_engine::species_decisions::now_iso_utc();
        let cur_dir = self.current_dir.clone();
        let overrides: Vec<photo_engine::folder_db::GeoOverride> = targets
            .iter()
            .filter_map(|&idx| {
                let meta = self.items.get(idx)?;
                let rel_path = rel_path_for_capture(cur_dir.as_deref(), &meta.primary_path)
                    .replace('\\', "/");
                Some(photo_engine::folder_db::GeoOverride {
                    rel_path,
                    lat,
                    lon,
                    altitude: None,
                    location_name: loc_opt.clone(),
                    source: "manual".to_owned(),
                    updated_at: now.clone(),
                })
            })
            .collect();

        if let Some(ref fdb) = self.folder_db {
            fdb.set_geo_overrides_batch(&overrides)
                .map_err(|e| format!("写入位置覆写失败: {e}"))?;
        }

        for &idx in &targets {
            if let Some(meta) = self.items.get_mut(idx) {
                meta.gps_lat = Some(lat);
                meta.gps_lon = Some(lon);
                match &loc_opt {
                    Some(loc) => {
                        self.geo_override_locations
                            .insert(meta.primary_path.clone(), loc.clone());
                    }
                    None => {
                        self.geo_override_locations.remove(&meta.primary_path);
                    }
                }
            }
        }
        if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_deref()) {
            let gdb_updates: Vec<(String, Option<(f64, f64)>, Option<String>)> = targets
                .iter()
                .filter_map(|&idx| {
                    let meta = self.items.get(idx)?;
                    let rel = rel_path_for_capture(Some(dir), &meta.primary_path);
                    let eff_loc = loc_opt
                        .clone()
                        .or_else(|| self.location_label_for_item(meta));
                    Some((rel, Some((lat, lon)), eff_loc))
                })
                .collect();
            let _ = gdb.update_photo_geo_batch(dir, &gdb_updates);
        }
        for &idx in &targets {
            self.sync_item_geo_to_global_db(idx);
        }
        self.bump_library_content_revision();
        self.recompute_pipeline();
        Ok(targets.len())
    }

    /// 按已解析的 GPX 轨迹点序列匹配当前目录照片拍摄时间并批量落库 `geo_overrides`（`source = "gpx"`）。
    /// 返回 `(matched, skipped_existing, unmatched)`。
    pub fn import_gpx_track_points(
        &mut self,
        points: &[photo_engine::gpx::GpxTrackPoint],
        only_missing_gps: bool,
        max_gap_secs: i64,
        tz_offset_minutes: i32,
    ) -> Result<(usize, usize, usize), String> {
        let mut skipped_existing = 0usize;
        let mut unmatched = 0usize;
        let mut matched_entries: Vec<(usize, String, photo_engine::gpx::GpxFix)> = Vec::new();
        let cur_dir = self.current_dir.clone();

        let cached_exif = self
            .folder_db
            .as_ref()
            .and_then(|db| db.all_exif().ok())
            .unwrap_or_default();

        for idx in 0..self.items.len() {
            if only_missing_gps && pitta_model::has_valid_gps(&self.items[idx]) {
                skipped_existing += 1;
                continue;
            }
            let rel = rel_path_for_capture(cur_dir.as_deref(), &self.items[idx].primary_path)
                .replace('\\', "/");
            let mut dt = self.items[idx].date_taken.clone();
            if dt.is_none() {
                dt = cached_exif
                    .get(&rel)
                    .or_else(|| cached_exif.get(&self.items[idx].primary_path))
                    .and_then(|row| row.exif.date_time_original.clone());
            }
            if dt.is_none() {
                let p = std::path::Path::new(&self.items[idx].primary_path);
                if p.is_file()
                    && let Some(ext) = p.extension().and_then(|e| e.to_str())
                    && let Some(fmt) = photo_domain::ImageFormat::from_extension(ext)
                    && !fmt.is_other()
                    && let Some(cd) = photo_engine::exif::read_capture_date_fast(p, &fmt)
                {
                    self.items[idx].date_taken = Some(cd.date_time.clone());
                    dt = Some(cd.date_time);
                }
            }
            let Some(utc_ms) = dt
                .as_deref()
                .and_then(|s| photo_engine::gpx::parse_exif_to_utc_ms(s, tz_offset_minutes))
            else {
                unmatched += 1;
                continue;
            };
            match photo_engine::gpx::match_timestamp_ms(points, utc_ms, max_gap_secs)
                .filter(|fix| pitta_model::is_valid_gps_coord(fix.lat, fix.lon))
            {
                Some(fix) => matched_entries.push((idx, rel, fix)),
                None => unmatched += 1,
            }
        }

        let matched = matched_entries.len();
        if matched > 0 {
            self.ensure_writable_folder_db();
            let now = photo_engine::species_decisions::now_iso_utc();
            let overrides: Vec<photo_engine::folder_db::GeoOverride> = matched_entries
                .iter()
                .map(|(_, rel, fix)| photo_engine::folder_db::GeoOverride {
                    rel_path: rel.clone(),
                    lat: fix.lat,
                    lon: fix.lon,
                    altitude: fix.elevation,
                    location_name: None,
                    source: "gpx".to_owned(),
                    updated_at: now.clone(),
                })
                .collect();
            if let Some(ref fdb) = self.folder_db {
                fdb.set_geo_overrides_batch(&overrides)
                    .map_err(|e| format!("写入 GPX 位置覆写失败: {e}"))?;
            }
            for &(idx, _, fix) in &matched_entries {
                if let Some(meta) = self.items.get_mut(idx) {
                    meta.gps_lat = Some(fix.lat);
                    meta.gps_lon = Some(fix.lon);
                    self.geo_override_locations.remove(&meta.primary_path);
                }
            }
            if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_deref())
            {
                let gdb_updates: Vec<(String, Option<(f64, f64)>, Option<String>)> =
                    matched_entries
                        .iter()
                        .map(|&(idx, ref rel, fix)| {
                            let eff_loc = self
                                .items
                                .get(idx)
                                .and_then(|m| self.location_label_for_item(m));
                            (rel.clone(), Some((fix.lat, fix.lon)), eff_loc)
                        })
                        .collect();
                let _ = gdb.update_photo_geo_batch(dir, &gdb_updates);
            }
            for &(idx, _, _) in &matched_entries {
                self.sync_item_geo_to_global_db(idx);
            }
            self.bump_library_content_revision();
            self.recompute_pipeline();
        }
        Ok((matched, skipped_existing, unmatched))
    }

    /// 切换行为/姿态芯片（命中则移除，否则加入）并重算管线
    pub fn toggle_semantic_chip(&mut self, chip: SemanticChip) {
        if let Some(pos) = self.semantic_chips.iter().position(|&c| c == chip) {
            self.semantic_chips.remove(pos);
        } else {
            self.semantic_chips.push(chip);
        }
        self.recompute_pipeline();
    }

    /// 清空语义检索状态（芯片、相似目标、文本向量、命中详情）
    pub fn clear_semantic_state(&mut self) {
        self.semantic_chips.clear();
        self.similarity_target = None;
        self.semantic_text_query_vec = None;
        self.semantic_matches.clear();
    }

    /// 清空全部筛选条件与语义检索状态（保留复核阈值并重算管线）。
    pub fn clear_all_filters(&mut self) {
        let review_threshold = self.criteria.review_threshold;
        let review_gap_threshold = self.criteria.review_gap_threshold;
        self.criteria = FilterCriteria::default();
        self.criteria.review_threshold = review_threshold;
        self.criteria.review_gap_threshold = review_gap_threshold;
        self.active_location_filter = None;
        self.clear_semantic_state();
        self.recompute_pipeline();
    }

    /// 取消并复位语义向量提取
    pub fn cancel_and_reset_embedding_extraction(&mut self) {
        self.embed_extract_cancel.store(true, Ordering::Relaxed);
        self.is_extracting_embeddings = false;
        self.embed_extract_done = 0;
        self.embed_extract_total = 0;
    }

    /// 目标项被筛选隐藏时清除筛选并返回 true；已可见则返回 false
    pub fn ensure_item_visible_for_jump(&mut self, index: usize) -> bool {
        if self.display_order.contains(&index) {
            return false;
        }
        self.criteria = Default::default();
        self.clear_semantic_state();
        self.recompute_pipeline();
        self.set_status_message("目标照片被筛选隐藏，已清除筛选");
        true
    }

    /// 已缓存语义向量的数量与可提取总数
    pub fn cached_embedding_stats(&self) -> (usize, usize) {
        let dir = self.current_dir.as_deref();
        let mut total = 0usize;
        let mut cached = 0usize;
        for meta in &self.items {
            if meta.is_empty_source() || meta.primary_format == "OTHER" {
                continue;
            }
            total += 1;
            let rel = rel_path_for_capture(dir, &meta.primary_path);
            if self.photo_embeddings.contains_key(&rel) {
                cached += 1;
            }
        }
        (cached, total)
    }

    /// 为双图对比选右窗格照片
    pub fn pick_compare_secondary_index(&self, primary_idx: usize) -> Option<usize> {
        let primary_path = self.items.get(primary_idx)?.primary_path.as_str();
        let is_valid_secondary = |idx: usize| -> bool {
            idx != primary_idx
                && self
                    .items
                    .get(idx)
                    .is_some_and(|m| m.primary_path != primary_path && m.is_image())
        };

        self.selected_indices
            .iter()
            .copied()
            .find(|&idx| is_valid_secondary(idx))
            .or_else(|| {
                let g = self
                    .stack_groups
                    .iter()
                    .find(|g| g.members.len() > 1 && g.members.contains(&primary_idx))?;
                let pos = g.members.iter().position(|&m| m == primary_idx)?;
                (1..g.members.len())
                    .map(|step| g.members[(pos + step) % g.members.len()])
                    .find(|&idx| is_valid_secondary(idx))
            })
            .or_else(|| {
                let pos = self
                    .display_order
                    .iter()
                    .position(|&idx| idx == primary_idx)?;
                self.display_order[pos + 1..]
                    .iter()
                    .copied()
                    .find(|&idx| is_valid_secondary(idx))
                    .or_else(|| {
                        self.display_order[..pos]
                            .iter()
                            .rev()
                            .copied()
                            .find(|&idx| is_valid_secondary(idx))
                    })
            })
    }

    // ── 预览加载取消令牌 ──

    pub fn cancel_preview_load(&mut self) {
        self.preview_cancel.store(true, Ordering::Relaxed);
        self.preview_cancel = Arc::new(AtomicBool::new(false));
        self.preview_request = None;
    }

    pub fn begin_preview_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.preview_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.preview_cancel = token.clone();
        self.preview_request = Some(path);
        token
    }

    pub fn cancel_preview_full_load(&mut self) {
        self.preview_full_cancel.store(true, Ordering::Relaxed);
        self.preview_full_cancel = Arc::new(AtomicBool::new(false));
        self.preview_full_request = None;
    }

    pub fn begin_preview_full_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.preview_full_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.preview_full_cancel = token.clone();
        self.preview_full_request = Some(path);
        token
    }

    pub fn cancel_raw16_load(&mut self) {
        self.raw16_cancel.store(true, Ordering::Relaxed);
        self.raw16_cancel = Arc::new(AtomicBool::new(false));
        self.raw16_request = None;
    }

    pub fn begin_raw16_load(&mut self, path: String) -> Option<Arc<AtomicBool>> {
        if self.raw16_request.as_deref() == Some(path.as_str()) {
            return None;
        }
        self.raw16_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.raw16_cancel = token.clone();
        self.raw16_request = Some(path);
        Some(token)
    }

    pub fn cancel_compare_secondary_load(&mut self) {
        self.compare_secondary_cancel.store(true, Ordering::Relaxed);
        self.compare_secondary_cancel = Arc::new(AtomicBool::new(false));
        self.compare_secondary_request = None;
    }

    pub fn begin_compare_secondary_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.compare_secondary_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.compare_secondary_cancel = token.clone();
        self.compare_secondary_request = Some(path);
        token
    }

    pub fn should_request_media_preview(&self, path: &str, is_empty_source: bool) -> bool {
        if is_empty_source {
            return false;
        }
        let has_hi_res = self
            .media_preview_path
            .as_ref()
            .is_some_and(|(p, _, _)| p == path);
        let in_flight = self.media_preview_request.as_deref() == Some(path);
        let failed = self.media_preview_failed.as_deref() == Some(path);
        !has_hi_res && !in_flight && !failed
    }

    pub fn cancel_media_preview_load(&mut self) {
        self.media_preview_cancel.store(true, Ordering::Relaxed);
        self.media_preview_cancel = Arc::new(AtomicBool::new(false));
        self.media_preview_request = None;
        self.media_preview_failed = None;
    }

    pub fn begin_media_preview_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.media_preview_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.media_preview_cancel = token.clone();
        self.media_preview_request = Some(path);
        self.media_preview_failed = None;
        token
    }

    pub fn cancel_all_preview_loads(&mut self) {
        self.cancel_preview_load();
        self.cancel_preview_full_load();
        self.cancel_raw16_load();
        self.cancel_compare_secondary_load();
        self.cancel_media_preview_load();
    }

    // ── 配置与历史目录 ──

    /// 把 app_config 落盘（夹具/启动时调用）。
    ///
    /// - 若设置了 `config_path_override`，写入该路径（不触碰 `~/.config`）。
    /// - 若 `persist_config` 为 false（`State::with_config` 默认），直接跳过，避免测试污染用户配置。
    pub fn save_config(&self) {
        if let Some(path) = self.config_path_override.as_ref() {
            if let Err(err) = photo_config::save_config(path, &self.app_config.clone().clamped()) {
                tracing::warn!("保存配置失败 ({}): {err}", path.display());
            }
            return;
        }
        if !self.persist_config {
            return;
        }
        let Ok(path) = photo_config::determine_config_path() else {
            tracing::warn!("无法定位配置路径，主题设置未落盘");
            return;
        };
        if let Err(err) = photo_config::save_config(&path, &self.app_config.clone().clamped()) {
            tracing::warn!("保存配置失败: {err}");
        }
    }

    /// 配置只读视图。
    pub fn config(&self) -> &AppConfig {
        &self.app_config
    }

    /// 扩展设置表只读视图。
    pub fn extra_settings(&self) -> &BTreeMap<String, String> {
        &self.extra_settings
    }

    /// 读取单个扩展设置项。
    pub fn extra_setting(&self, key: &str) -> Option<&str> {
        self.extra_settings.get(key).map(String::as_str)
    }

    /// 设置配置文件覆盖路径（测试或隔离实例用）。
    pub fn set_config_path_override(&mut self, path: Option<PathBuf>) {
        self.config_path_override = path;
    }

    /// 更新设置项（返回是否实际修改了配置及状态提示文案）。
    pub fn set_setting(&mut self, key: &str, value: &str) -> (bool, String) {
        let k = key.trim();
        let v = value.trim();
        let vl = v.to_ascii_lowercase();
        let parse_bool = |s: &str| -> Option<bool> {
            match s {
                "true" | "1" | "yes" | "on" => Some(true),
                "false" | "0" | "no" | "off" => Some(false),
                _ => None,
            }
        };

        let (changed, msg) = match k {
            "theme" | "theme_mode" => match vl.as_str() {
                "dark" => {
                    self.app_config.theme = photo_config::Theme::Dark;
                    self.app_config.theme_mode = Some("dark".into());
                    self.extra_settings
                        .insert("theme_mode".into(), "dark".into());
                    self.save_config();
                    (true, "已切换主题：深色".to_string())
                }
                "light" => {
                    self.app_config.theme = photo_config::Theme::Light;
                    self.app_config.theme_mode = Some("light".into());
                    self.extra_settings
                        .insert("theme_mode".into(), "light".into());
                    self.save_config();
                    (true, "已切换主题：浅色".to_string())
                }
                "system" => {
                    self.app_config.theme_mode = Some("system".into());
                    self.extra_settings
                        .insert("theme_mode".into(), "system".into());
                    self.save_config();
                    (true, "已切换主题：跟随系统".to_string())
                }
                _ => (false, format!("无效的主题取值：{v}")),
            },
            "density" | "grid_density" => match vl.as_str() {
                "comfortable" | "compact" => {
                    self.app_config.grid_density = Some(vl.clone());
                    self.extra_settings
                        .insert("grid_density".into(), vl.clone());
                    self.save_config();
                    let label = if vl == "compact" { "紧凑" } else { "舒适" };
                    (true, format!("已切换网格密度：{label}"))
                }
                _ => (false, format!("无效的网格密度：{v}")),
            },
            "filter_guard" | "batch_filter_guard" => match vl.as_str() {
                "lock" | "confirm" => {
                    self.app_config.batch_filter_guard = Some(vl.clone());
                    self.extra_settings
                        .insert("batch_filter_guard".into(), vl.clone());
                    self.save_config();
                    let label = if vl == "confirm" {
                        "确认后放行"
                    } else {
                        "锁定"
                    };
                    (true, format!("已切换批量筛选守卫：{label}"))
                }
                _ => (false, format!("无效的筛选守卫取值：{v}")),
            },
            "accent" | "accent_color" => {
                if v.is_empty() || vl == "default" || vl == "none" {
                    self.app_config.accent_color = None;
                    self.save_config();
                    (true, "已恢复默认强调色".to_string())
                } else if vl == "system" {
                    self.app_config.accent_color = Some("system".to_string());
                    self.save_config();
                    (true, "已切换强调色：跟随系统".to_string())
                } else {
                    let preset_hex = match vl.as_str() {
                        "moss" => Some("#4e7a5b"),
                        "kingfisher" => Some("#3b7a9e"),
                        "sandstone" => Some("#9e6b43"),
                        "ink" => Some("#52525b"),
                        _ => None,
                    };
                    if let Some(hex) = preset_hex
                        .map(str::to_string)
                        .or_else(|| photo_config::normalize_accent_hex(v))
                    {
                        self.app_config.accent_color = Some(hex.clone());
                        self.save_config();
                        (true, format!("已更新强调色：{hex}"))
                    } else {
                        (false, format!("无效的强调色：{v}"))
                    }
                }
            }
            "auto_advance_after_mark" => match parse_bool(&vl) {
                Some(b) => {
                    self.app_config.auto_advance_after_mark = b;
                    self.save_config();
                    (
                        true,
                        if b {
                            "已开启标记后自动下一张"
                        } else {
                            "已关闭标记后自动下一张"
                        }
                        .to_string(),
                    )
                }
                None => (false, format!("无效的布尔值：{v}")),
            },
            "remember_browse_position" => match parse_bool(&vl) {
                Some(b) => {
                    self.app_config.remember_browse_position = b;
                    self.save_config();
                    (
                        true,
                        if b {
                            "已开启记住浏览位置"
                        } else {
                            "已关闭记住浏览位置"
                        }
                        .to_string(),
                    )
                }
                None => (false, format!("无效的布尔值：{v}")),
            },
            "stack_mode" => match vl.as_str() {
                "none" | "by_file_name" | "by_time" => {
                    let mode = match vl.as_str() {
                        "by_file_name" => photo_config::StackMode::ByFileName,
                        "by_time" => photo_config::StackMode::ByTime,
                        _ => photo_config::StackMode::None,
                    };
                    self.app_config.stack_mode = mode;
                    self.recompute_pipeline();
                    self.save_config();
                    let label = match mode {
                        photo_config::StackMode::None => "不堆叠",
                        photo_config::StackMode::ByFileName => "按文件名",
                        photo_config::StackMode::ByTime => "按时间",
                    };
                    (true, format!("已切换堆叠模式：{label}"))
                }
                _ => (false, format!("无效的堆叠模式：{v}")),
            },
            "viewing_background" => match vl.as_str() {
                "follow_theme" | "black" | "charcoal" | "mid_gray" | "gray18" => {
                    let (bg, label) = match vl.as_str() {
                        "black" => (photo_config::ViewingBackground::Black, "纯黑"),
                        "charcoal" => (photo_config::ViewingBackground::Charcoal, "深炭灰"),
                        "mid_gray" => (photo_config::ViewingBackground::MidGray, "中灰"),
                        "gray18" => (photo_config::ViewingBackground::Gray18, "18% 灰"),
                        _ => (photo_config::ViewingBackground::FollowTheme, "跟随主题"),
                    };
                    self.app_config.viewing_background = bg;
                    self.save_config();
                    (true, format!("已切换画布背景：{label}"))
                }
                _ => (false, format!("无效的画布背景：{v}")),
            },
            "grid_columns" => match v.parse::<u32>() {
                Ok(n) => {
                    let cols = n.clamp(2, 5);
                    self.app_config.grid_columns = cols;
                    self.grid_columns = cols as usize;
                    self.save_config();
                    (true, format!("已设置网格列数：{cols}"))
                }
                Err(_) => (false, format!("无效的网格列数：{v}")),
            },
            "recursive_scan" | "include_subdirectories" => match parse_bool(&vl) {
                Some(b) => {
                    self.app_config.include_subdirectories = b;
                    self.scan_recursive = b;
                    self.save_config();
                    (
                        true,
                        if b {
                            "已开启递归扫描"
                        } else {
                            "已关闭递归扫描"
                        }
                        .to_string(),
                    )
                }
                None => (false, format!("无效的布尔值：{v}")),
            },
            "skip_raw_on_removable" => match parse_bool(&vl) {
                Some(b) => {
                    self.app_config.skip_raw_on_removable = b;
                    self.save_config();
                    (
                        true,
                        if b {
                            "已开启可移动设备跳过 RAW"
                        } else {
                            "已关闭可移动设备跳过 RAW"
                        }
                        .to_string(),
                    )
                }
                None => (false, format!("无效的布尔值：{v}")),
            },
            "font_family" => {
                if v.is_empty() {
                    (false, "字体名称不能为空".to_string())
                } else {
                    self.app_config.font_family = v.to_string();
                    self.save_config();
                    (true, format!("已设置界面字体：{v}"))
                }
            }
            "detection_source" => match vl.as_str() {
                "yolo" | "focus" => {
                    let (src, label) = if vl == "focus" {
                        (photo_config::DetectionSource::Focus, "相机对焦点优先")
                    } else {
                        (photo_config::DetectionSource::Yolo, "全图 YOLO 检测")
                    };
                    self.app_config.detection_source = src;
                    self.save_config();
                    (true, format!("已切换定位来源：{label}"))
                }
                _ => (false, format!("无效的定位来源：{v}")),
            },
            "recognition_classifier_mode" => match vl.as_str() {
                "auto" | "birds_only" | "bird_trace_only" | "birdtrace_only" | "all_species"
                | "bio_clip_only" | "bioclip_only" => {
                    let (mode, model_id, label) = match vl.as_str() {
                        "birds_only" | "bird_trace_only" | "birdtrace_only" => (
                            photo_config::RecognitionClassifierMode::BirdTraceOnly,
                            photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID,
                            "仅鸟类",
                        ),
                        "all_species" | "bio_clip_only" | "bioclip_only" => (
                            photo_config::RecognitionClassifierMode::BioClipOnly,
                            photo_config::BIOCLIP_CLASSIFIER_MODEL_ID,
                            "全物种",
                        ),
                        _ => (
                            photo_config::RecognitionClassifierMode::Auto,
                            photo_config::DEFAULT_RECOGNITION_CLASSIFIER_MODEL,
                            "自动分流",
                        ),
                    };
                    self.app_config.recognition_classifier_mode = mode;
                    self.app_config.recognition_classifier_model = model_id.to_string();
                    self.save_config();
                    (true, format!("已切换分类器模式：{label}"))
                }
                _ => (false, format!("无效的分类器模式：{v}")),
            },
            "recognition_classifier_model" => {
                let normalized = photo_config::normalize_classifier_model_id(v);
                let (synced_mode, label): (photo_config::RecognitionClassifierMode, String) =
                    match normalized.as_str() {
                        photo_config::DEFAULT_RECOGNITION_CLASSIFIER_MODEL => (
                            photo_config::RecognitionClassifierMode::Auto,
                            "自动优选".to_string(),
                        ),
                        photo_config::BIRDTRACE_CLASSIFIER_MODEL_ID => (
                            photo_config::RecognitionClassifierMode::BirdTraceOnly,
                            "BirdTrace".to_string(),
                        ),
                        photo_config::BIOCLIP_CLASSIFIER_MODEL_ID => (
                            photo_config::RecognitionClassifierMode::BioClipOnly,
                            "BioCLIP 2.5".to_string(),
                        ),
                        other => (
                            photo_config::RecognitionClassifierMode::Auto,
                            other.to_string(),
                        ),
                    };
                self.app_config.recognition_classifier_model = normalized;
                self.app_config.recognition_classifier_mode = synced_mode;
                self.save_config();
                (true, format!("已切换识别模型：{label}"))
            }
            "recognition_country" => {
                let country = v.to_ascii_uppercase();
                if country.is_empty() {
                    (false, "国家/地区代码不能为空".to_string())
                } else {
                    self.app_config.recognition_country = country.clone();
                    self.save_config();
                    (true, format!("已设置识别国家/地区：{country}"))
                }
            }
            "recognition_region" => {
                let canonical = canonicalize_recognition_region(v);
                self.app_config.recognition_region = canonical.clone();
                self.save_config();
                let label = if canonical.is_empty() {
                    "全国"
                } else {
                    canonical.as_str()
                };
                (true, format!("已设置识别省份：{label}"))
            }
            "tile_detection" => match vl.as_str() {
                "auto" | "always" | "off" | "never" => {
                    let (mode, label) = match vl.as_str() {
                        "always" => (photo_config::TileDetectionMode::Always, "始终切片"),
                        "off" | "never" => (photo_config::TileDetectionMode::Off, "关闭切片"),
                        _ => (photo_config::TileDetectionMode::Auto, "自动切片"),
                    };
                    self.app_config.tile_detection = mode;
                    self.save_config();
                    (true, format!("已切换切片检测：{label}"))
                }
                _ => (false, format!("无效的切片检测模式：{v}")),
            },
            "recognition_max_subjects" => match v.parse::<usize>() {
                Ok(n) => {
                    let clamped = n.clamp(1, 64);
                    self.app_config.recognition_max_subjects = clamped;
                    self.save_config();
                    (true, format!("已设置单图识别主体上限：{clamped}"))
                }
                Err(_) => (false, format!("无效的主体上限：{v}")),
            },
            "recognition_review_threshold" => match v.parse::<f32>() {
                Ok(n) if n.is_finite() => {
                    let clamped = n.clamp(0.0, 100.0);
                    self.app_config.recognition_review_threshold = clamped;
                    self.criteria.review_threshold = clamped;
                    self.save_config();
                    (true, format!("已设置待复核阈值：{clamped:.1}%"))
                }
                _ => (false, format!("无效的复核阈值：{v}")),
            },
            "recognizer_idle_unload_minutes" => match v.parse::<u32>() {
                Ok(n) => {
                    let clamped = n.clamp(0, 240);
                    self.app_config.recognizer_idle_unload_minutes = clamped;
                    self.save_config();
                    let msg = if clamped == 0 {
                        "已关闭识别器空闲自动释放".to_string()
                    } else {
                        format!("已设置识别器空闲释放：{clamped} 分钟")
                    };
                    (true, msg)
                }
                Err(_) => (false, format!("无效的空闲释放分钟数：{v}")),
            },
            "" => (false, "设置键不能为空".to_string()),
            other => {
                self.extra_settings
                    .insert(other.to_string(), value.to_string());
                (true, format!("已更新设置：{other}"))
            }
        };
        self.set_status_message(msg.clone());
        (changed, msg)
    }

    /// 切换明暗主题（dark ↔ light）并更新 `theme_mode` 扩展设置。
    pub fn toggle_theme_mode(&mut self) -> photo_config::Theme {
        let next = match self.app_config.theme {
            photo_config::Theme::Dark => photo_config::Theme::Light,
            photo_config::Theme::Light => photo_config::Theme::Dark,
        };
        self.app_config.theme = next;
        let label = match next {
            photo_config::Theme::Dark => "dark",
            photo_config::Theme::Light => "light",
        };
        self.app_config.theme_mode = Some(label.into());
        self.extra_settings
            .insert("theme_mode".into(), label.into());
        self.save_config();
        let msg = if next == photo_config::Theme::Dark {
            "已切换主题：深色"
        } else {
            "已切换主题：浅色"
        };
        self.set_status_message(msg);
        next
    }

    pub fn toggle_favorite_dir(&mut self, dir: &std::path::Path) -> bool {
        let now_favorited = match self.favorite_dirs.iter().position(|d| d == dir) {
            Some(pos) => {
                self.favorite_dirs.remove(pos);
                false
            }
            None => {
                self.favorite_dirs.insert(0, dir.to_path_buf());
                true
            }
        };
        self.app_config.favorite_dirs = self
            .favorite_dirs
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        self.save_config();
        now_favorited
    }

    pub fn remove_recent_dir(&mut self, dir: &std::path::Path) {
        self.recent_dirs.retain(|d| d != dir);
        self.app_config.recent_directories = self
            .recent_dirs
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        if self.app_config.last_directory.as_deref() == Some(&*dir.to_string_lossy()) {
            self.app_config.last_directory = self
                .recent_dirs
                .first()
                .map(|p| p.to_string_lossy().to_string());
        }
        self.save_config();
    }

    /// 记录最近执行过的命令 ID（供命令面板置顶展示）
    pub fn record_recent_command(&mut self, cmd_id: &str) {
        self.app_config.record_recent_command(cmd_id);
        self.save_config();
    }

    /// 保存当前 7 项色调参数为命名调色预设并落盘（同名覆盖，受 `persist_config` 守卫）。
    pub fn save_adjust_preset(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("预设名不能为空".to_owned());
        }
        let preset = pitta_model::adjust::preset_from_params(trimmed, &self.adjust).clamped();
        if let Some(existing) = self
            .app_config
            .adjust_presets
            .iter_mut()
            .find(|p| p.name.trim() == trimmed)
        {
            *existing = preset;
        } else {
            self.app_config.adjust_presets.push(preset);
        }
        self.save_config();
        Ok(trimmed.to_owned())
    }

    /// 应用指定名称的调色预设（同时查找用户预设与只读插件预设，保留各图裁切）。
    pub fn apply_adjust_preset(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        let preset = self
            .app_config
            .adjust_presets
            .iter()
            .find(|p| p.name.trim() == trimmed)
            .cloned()
            .or_else(|| {
                self.plugin_adjust_presets()
                    .into_iter()
                    .find(|p| p.name.trim() == trimmed)
            })
            .ok_or_else(|| format!("未找到调色预设：{trimmed}"))?;
        let preset = preset.clamped();
        let params = AdjustParams {
            exposure: preset.exposure,
            contrast: preset.contrast,
            saturation: preset.saturation,
            shadows: preset.shadows,
            highlights: preset.highlights,
            temperature: preset.temperature,
            tint: preset.tint,
            crop: CropParams::default(),
        };
        let targets = self.adjust_apply_scope();
        if targets.is_empty() {
            self.note_adjust_before_change();
            self.adjust = self.adjust.with_tone_from(&params);
            self.adjust_dirty = true;
            self.denoised_preview = None;
            self.denoise_compare_original = false;
        } else {
            let active_covered = self.adjust_path.as_deref().is_some_and(|ap| {
                targets
                    .iter()
                    .any(|&idx| self.items.get(idx).is_some_and(|m| m.primary_path == ap))
            });
            self.apply_tone_to_indices(&targets, &params);
            if !active_covered {
                self.adjust = self.adjust.with_tone_from(&params);
                self.denoised_preview = None;
                self.denoise_compare_original = false;
            }
        }
        Ok(preset.name)
    }

    /// 删除指定名称的调色预设并落盘（受 `persist_config` 守卫）。
    pub fn delete_adjust_preset(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        let before = self.app_config.adjust_presets.len();
        self.app_config
            .adjust_presets
            .retain(|p| p.name.trim() != trimmed);
        if self.app_config.adjust_presets.len() == before {
            return Err(format!("未找到调色预设：{trimmed}"));
        }
        self.save_config();
        Ok(trimmed.to_owned())
    }

    /// 保存命名导出预设并落盘（同名覆盖，受 `persist_config` 守卫）。
    ///
    /// 注：`photo_config::ExportPreset` 结构体仅包含 `name` / `long_edge` / `quality` / `template`。
    pub fn save_export_preset(
        &mut self,
        name: &str,
        _format: &str,
        quality: u8,
        long_edge: Option<u32>,
        template: &str,
    ) -> Result<String, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("预设名不能为空".to_owned());
        }
        let tpl = if template.trim().is_empty() {
            "{name}".to_owned()
        } else {
            template.to_owned()
        };
        let preset = photo_config::ExportPreset {
            name: trimmed.to_owned(),
            long_edge,
            quality,
            template: tpl,
        }
        .clamped();
        if let Some(existing) = self
            .app_config
            .export_presets
            .iter_mut()
            .find(|p| p.name.trim() == trimmed)
        {
            *existing = preset;
        } else {
            self.app_config.export_presets.push(preset);
        }
        self.save_config();
        Ok(trimmed.to_owned())
    }

    /// 删除指定名称的导出预设并落盘（受 `persist_config` 守卫）。
    pub fn delete_export_preset(&mut self, name: &str) -> Result<String, String> {
        let trimmed = name.trim();
        let before = self.app_config.export_presets.len();
        self.app_config
            .export_presets
            .retain(|p| p.name.trim() != trimmed);
        if self.app_config.export_presets.len() == before {
            return Err(format!("未找到导出预设：{trimmed}"));
        }
        self.save_config();
        Ok(trimmed.to_owned())
    }

    /// 调整相似画面检索阈值（钳制到 `0.0..=1.0`）并重算管线。
    pub fn set_similarity_threshold(&mut self, threshold: f32) -> bool {
        if !threshold.is_finite() {
            return false;
        }
        let clamped = threshold.clamp(0.0, 1.0);
        let Some(target) = self.similarity_target.as_mut() else {
            return false;
        };
        if (target.threshold - clamped).abs() < 1e-6 {
            return false;
        }
        target.threshold = clamped;
        self.recompute_pipeline();
        true
    }

    /// 退出相似画面检索并重算管线。
    pub fn exit_similarity_search(&mut self) -> bool {
        if self.similarity_target.take().is_none() {
            return false;
        }
        self.recompute_pipeline();
        true
    }

    /// 将全局「国家/地区 + 中国省份」两级配置合成为识别器可解析的地区编码串。
    pub fn effective_recognition_region(&self) -> String {
        photo_recognize::format_region_spec(
            &self.app_config.recognition_country,
            &self.app_config.recognition_region,
        )
    }

    // ── 预览缩放 ──

    /// 适应窗口的缩放基准
    pub fn preview_fit(&self) -> Option<f64> {
        let container = self.preview_viewport_size?;
        let meta = self.primary_selected_meta()?;
        let natural = (
            meta.image_width.unwrap_or(4000) as f64,
            meta.image_height.unwrap_or(3000) as f64,
        );
        Some(pitta_model::preview_math::preview_fit(container, natural))
    }

    pub fn zoom_preview_step(&mut self, factor: f64) {
        let fit = self.preview_fit().unwrap_or(1.0);
        self.preview_zoom = pitta_model::preview_math::zoom_step(self.preview_zoom, fit, factor);
        if (self.preview_zoom - 1.0).abs() < 1e-4 {
            self.cancel_preview_full_load();
        }
    }

    pub fn zoom_preview_at_cursor(&mut self, wheel_px: f64, cursor_window: (f64, f64)) -> bool {
        let (Some(rect), Some(container)) = (self.preview_image_rect, self.preview_viewport_size)
        else {
            return false;
        };
        let disp = (rect.2, rect.3);
        if disp.0 <= 0.0 || disp.1 <= 0.0 || container.0 <= 0.0 || container.1 <= 0.0 {
            return false;
        }
        // 拖拽会把 pan 留在越界位置（渲染层每帧收边）；先用同一口径收一遍，
        // 锚点换算才和屏幕上的画面在同一个坐标系里。
        self.preview_pan = (
            pitta_model::preview_math::clamp_pan_axis(disp.0, container.0, self.preview_pan.0),
            pitta_model::preview_math::clamp_pan_axis(disp.1, container.1, self.preview_pan.1),
        );
        let origin = (
            pitta_model::preview_math::preview_center_offset(disp.0, container.0)
                + self.preview_pan.0,
            pitta_model::preview_math::preview_center_offset(disp.1, container.1)
                + self.preview_pan.1,
        );
        let cursor = (
            cursor_window.0 - (rect.0 - origin.0),
            cursor_window.1 - (rect.1 - origin.1),
        );
        let fit = self.preview_fit().unwrap_or(1.0);
        let Some((zoom, pan)) = pitta_model::preview_math::cursor_zoom(
            self.preview_zoom,
            fit,
            disp,
            container,
            self.preview_pan,
            cursor,
            pitta_model::preview_math::wheel_zoom_factor(wheel_px),
        ) else {
            return false;
        };
        self.preview_zoom = zoom;
        self.preview_pan = pan;
        if (self.preview_zoom - 1.0).abs() < 1e-4 {
            self.cancel_preview_full_load();
        }
        true
    }

    /// 当前预览帧烘焙选项（剪切警告 / 仅预览暗部提亮 / 对焦峰值）。
    pub fn preview_render_options(&self) -> pitta_imaging::PreviewRenderOptions {
        pitta_imaging::PreviewRenderOptions {
            want_clip_mask: self.show_clipping,
            shadow_boost: self.preview_shadow_boost,
            peaking: self.preview_peaking,
        }
    }

    /// 当前焦点图的直方图（仅当 preview_image 属于 primary_path 时返回）
    pub fn histogram_for(
        &self,
        primary_path: &str,
    ) -> (Option<&HistogramData>, Option<&HistogramData>) {
        let matches = self
            .preview_image
            .as_ref()
            .is_some_and(|(p, _)| p == primary_path);
        if matches {
            (
                self.preview_histogram.as_ref(),
                self.preview_base_histogram.as_ref(),
            )
        } else {
            (None, None)
        }
    }

    // ── 缩略图调度优先级 ──

    pub fn prioritize_sources(&self, sources: Vec<photo_domain::SourceFile>) {
        if sources.is_empty() {
            return;
        }
        if let Some(scheduler) = &self.thumb_scheduler {
            scheduler.prioritize_viewport(sources);
        }
    }

    pub fn prioritize_grid_thumbnails(&self, row_range: std::ops::Range<usize>, cols: usize) {
        let Some(scheduler) = &self.thumb_scheduler else {
            return;
        };
        if cols == 0 || self.stack_groups.is_empty() || row_range.is_empty() {
            return;
        }
        let key = (self.scan_generation, 1u8, row_range.start, row_range.end);
        if self.last_thumb_viewport_key.get() == key {
            return;
        }
        self.last_thumb_viewport_key.set(key);

        let total_groups = self.stack_groups.len();
        let row_count = total_groups.div_ceil(cols);
        let vis_start = row_range.start.min(row_count);
        let vis_end = row_range.end.min(row_count);
        let pre_start = vis_start.saturating_sub(2);
        let pre_end = (vis_end + 2).min(row_count);

        let mut sources = Vec::new();
        let mut push_rows = |rows: std::ops::Range<usize>| {
            for row in rows {
                let start = row * cols;
                let end = (start + cols).min(total_groups);
                for group in &self.stack_groups[start..end] {
                    if let Some(meta) = self.items.get(group.active)
                        && let Some(src) = pitta_imaging::source_file_of(meta)
                        && !src.format.is_other()
                    {
                        sources.push(src);
                    }
                }
            }
        };
        push_rows(vis_start..vis_end);
        push_rows(vis_end..pre_end);
        push_rows(pre_start..vis_start);

        if !sources.is_empty() {
            scheduler.prioritize_viewport(sources);
        }
    }

    pub fn prioritize_filmstrip_thumbnails(&self, item_range: std::ops::Range<usize>) {
        let Some(scheduler) = &self.thumb_scheduler else {
            return;
        };
        let total = self.display_order.len();
        if total == 0 || item_range.is_empty() {
            return;
        }
        let key = (self.scan_generation, 2u8, item_range.start, item_range.end);
        if self.last_thumb_viewport_key.get() == key {
            return;
        }
        self.last_thumb_viewport_key.set(key);

        let vis_start = item_range.start.min(total);
        let vis_end = item_range.end.min(total);
        let pre_start = vis_start.saturating_sub(6);
        let pre_end = (vis_end + 6).min(total);

        let mut sources = Vec::new();
        let mut push_positions = |positions: std::ops::Range<usize>| {
            for pos in positions {
                if let Some(&item_idx) = self.display_order.get(pos)
                    && let Some(meta) = self.items.get(item_idx)
                    && let Some(src) = pitta_imaging::source_file_of(meta)
                    && !src.format.is_other()
                {
                    sources.push(src);
                }
            }
        };
        push_positions(vis_start..vis_end);
        push_positions(vis_end..pre_end);
        push_positions(pre_start..vis_start);

        if !sources.is_empty() {
            scheduler.prioritize_viewport(sources);
        }
    }

    pub fn prioritize_around_active(&self, radius: usize) {
        let Some(scheduler) = &self.thumb_scheduler else {
            return;
        };
        let Some(active_idx) = self.primary_selected_index() else {
            return;
        };
        let Some(pos) = self.display_order.iter().position(|&i| i == active_idx) else {
            return;
        };
        let key = (self.scan_generation, 3u8, pos, radius);
        if self.last_thumb_viewport_key.get() == key {
            return;
        }
        self.last_thumb_viewport_key.set(key);

        let total = self.display_order.len();
        let mut sources = Vec::new();
        let mut push_pos = |p: usize| {
            if let Some(&item_idx) = self.display_order.get(p)
                && let Some(meta) = self.items.get(item_idx)
                && let Some(src) = pitta_imaging::source_file_of(meta)
                && !src.format.is_other()
            {
                sources.push(src);
            }
        };
        push_pos(pos);
        for d in 1..=radius {
            if pos + d < total {
                push_pos(pos + d);
            }
            if let Some(prev) = pos.checked_sub(d) {
                push_pos(prev);
            }
        }

        if !sources.is_empty() {
            scheduler.prioritize_viewport(sources);
        }
    }

    // ── 框选与主体校核复位 ──

    /// 清除当前手动框选拖拽/已画框并作废任何在途框选识别；返回取消前是否在识别中。
    pub fn clear_region_box(&mut self) -> bool {
        let was_recognizing = self.region_recognizing;
        self.region_drag_start = None;
        self.region_bbox = None;
        if self.region_recognizing {
            self.region_recognizing = false;
            self.region_recog_gen = self.region_recog_gen.wrapping_add(1);
        }
        was_recognizing
    }

    /// 退出框选模式（清框并关闭开关）
    pub fn exit_region_mode(&mut self) {
        self.clear_region_box();
        self.region_select = false;
    }

    /// 切图时复位主体校核状态
    pub fn reset_subject_review_for_photo(&mut self) {
        self.selected_subject_index = None;
        self.subject_crop_image = None;
        self.subject_crop_request = None;
        self.subject_cluster_species = None;
        self.subject_cluster_crops.clear();
        self.subject_cluster_crop_request = None;
        self.subject_delete_confirm = None;
    }

    /// 当前目录是否位于可移动存储设备
    pub fn is_current_dir_removable(&self) -> bool {
        self.scan_removable_device.is_some()
            || self.current_dir.as_deref().is_some_and(|dir| {
                self.removable_drives
                    .iter()
                    .any(|d| dir.starts_with(&d.path))
            })
    }

    // ── 识别与语义句柄状态 ──

    pub fn is_recognizer_resident(&self) -> bool {
        self.recognizer_resident.load(Ordering::Acquire)
    }

    /// 插件能力快照（由 pitta-plugin-host 写入；未注入时为空能力）。
    pub fn capabilities(&self) -> &photo_plugin::EffectiveCapabilities {
        &self.plugin_capabilities
    }

    /// 统计当前目录已缓存语义向量中与当前视觉编码器 `embed_space` 不一致的陈旧条目数。
    pub fn stale_embedding_count(&self) -> usize {
        let Some(active_space) = self.active_embed_space() else {
            return 0;
        };
        self.photo_embeddings
            .values()
            .filter(|emb| !emb.model.is_empty() && emb.model != active_space)
            .count()
    }

    /// 当前启用的视觉编码器 embed_space
    pub fn active_embed_space(&self) -> Option<String> {
        self.plugin_capabilities
            .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
            .into_iter()
            .find_map(|b| b.decl.embed_space().map(str::to_string))
    }

    // ── 插件界面数据（只读查询）──

    /// 幂等：清空插件中央主视图并取消预览加载，返回之前是否处于插件视图
    pub fn clear_plugin_center_view(&mut self) -> bool {
        if self.active_plugin_center_view.take().is_some() {
            self.cancel_all_preview_loads();
            true
        } else {
            false
        }
    }

    /// 拆解当前激活的插件中央主视图 `(plugin_id, slot_id)`。
    pub fn active_plugin_center_view_parts(&self) -> Option<(&str, &str)> {
        self.active_plugin_center_view
            .as_deref()
            .and_then(|s| s.split_once("::"))
    }

    /// 查询指定方位的激活插件工具窗口（插件、槽位、标题）；插件未启用或未绑定时返回 None。
    pub fn active_plugin_tool_window_for(
        &self,
        expected_placement: &str,
    ) -> Option<(String, String, String)> {
        let (plugin_id, slot_id) = self
            .active_plugin_tool_windows
            .get_by_str(expected_placement)
            .and_then(|s| s.split_once("::"))?;
        if !self.plugin_capabilities.enabled_plugins.contains(plugin_id) {
            return None;
        }
        let bindings = self
            .plugin_capabilities
            .bindings_for(photo_plugin::ExtensionPointId::UiToolWindow);
        let binding = bindings
            .iter()
            .find(|b| b.plugin_id == plugin_id && b.decl.get_str("slot_id") == Some(slot_id))
            .or_else(|| bindings.iter().find(|b| b.plugin_id == plugin_id))?;
        let title = binding
            .decl
            .get_str("title")
            .unwrap_or(&binding.plugin_name)
            .to_string();
        Some((plugin_id.to_string(), slot_id.to_string(), title))
    }

    /// 右栏工具窗口槽位当前是否被主体校核占用
    pub fn is_subject_review_tool_window_active(&self) -> bool {
        self.active_plugin_tool_windows
            .get(pitta_model::workspace::ToolWindowPlacement::Right)
            .is_some_and(|k| k.ends_with("::subject_review"))
    }

    // ── 右键菜单查询 ──

    pub fn context_menu_scope_count(&self, target: &str) -> usize {
        let Some(idx) = self.items.iter().position(|m| m.primary_path == target) else {
            return 1;
        };
        if self.selected_indices.contains(&idx) {
            self.mark_indices().len().max(1)
        } else {
            1
        }
    }

    pub fn context_menu_paths(&self, target: &str) -> Vec<String> {
        let Some(idx) = self.items.iter().position(|m| m.primary_path == target) else {
            return vec![target.to_string()];
        };
        if !self.selected_indices.contains(&idx) {
            return vec![target.to_string()];
        }
        let mut paths: Vec<String> = self
            .display_order
            .iter()
            .filter(|i| self.selected_indices.contains(i))
            .filter_map(|&i| self.items.get(i).map(|m| m.primary_path.clone()))
            .collect();
        if paths.is_empty() {
            paths.push(target.to_string());
        }
        paths
    }

    pub fn move_context_menu_selection(&mut self, delta: i32) {
        if let Some(menu) = &mut self.context_menu {
            menu.selected =
                pitta_model::context_menu::move_selection(&menu.items, menu.selected, delta);
        }
    }

    pub fn selected_context_menu_action(
        &self,
    ) -> Option<(pitta_model::context_menu::ContextMenuAction, String)> {
        let menu = self.context_menu.as_ref()?;
        let item = menu.items.get(menu.selected)?;
        (!item.disabled).then(|| (item.action, menu.target.clone()))
    }

    // ── 条件求值（插件 visible_when / enable_when）──

    /// 构造插件条件上下文
    pub fn with_condition_context<R>(
        &self,
        has_target_photo: bool,
        f: impl FnOnce(&photo_plugin::ConditionContext<'_>) -> R,
    ) -> R {
        let caps = self.plugin_capabilities.clone();
        let active_kind = self
            .primary_selected_meta()
            .map(CaptureMeta::effective_media_kind);
        let has_unrecognized = self
            .items
            .iter()
            .any(|m| m.taxon_name.as_deref().is_none_or(|t| t.trim().is_empty()));
        let has_review_items = pitta_model::filter::review_queue_summary(
            &self.items,
            self.app_config.recognition_review_threshold,
            self.app_config.recognition_review_gap_threshold,
        )
        .0 > 0;
        let ctx = photo_plugin::ConditionContext {
            has_dir: self.current_dir.is_some(),
            writable_dir: self.current_dir.is_some() && !self.is_current_dir_removable(),
            has_items: !self.items.is_empty(),
            selected_count: self.selected_indices.len(),
            has_target_photo,
            view_grid: self.view_mode == ViewMode::Grid,
            view_preview: self.view_mode == ViewMode::Preview,
            is_image: active_kind == Some(photo_domain::MediaKind::Image),
            is_video: active_kind == Some(photo_domain::MediaKind::Video),
            is_audio: active_kind == Some(photo_domain::MediaKind::Audio),
            has_active_filters: pitta_model::filter::has_active_filters(&self.criteria),
            has_unrecognized,
            has_review_items,
            is_recognizing: self.is_recognizing,
            capabilities: Some(&caps),
        };
        f(&ctx)
    }

    /// 求值扩展/动作的 `visible_when` 布尔表达式。
    pub fn evaluate_visible_when(&self, expr: Option<&str>, has_target_photo: bool) -> bool {
        if expr.map(str::trim).is_none_or(str::is_empty) {
            return true;
        }
        self.with_condition_context(has_target_photo, |ctx| {
            photo_plugin::evaluate_condition(expr, ctx)
        })
    }

    /// 求值插件动作 `when` / `enable_when` 门控条件
    pub fn evaluate_action_when(&self, when: Option<&str>, has_target_photo: bool) -> bool {
        self.evaluate_action_when_reason(when, has_target_photo)
            .is_none()
    }

    /// 求值插件动作 `when` / `enable_when` 不可用原因；返回 `None` 表示可用。
    pub fn evaluate_action_when_reason(
        &self,
        when: Option<&str>,
        has_target_photo: bool,
    ) -> Option<&'static str> {
        if when.map(str::trim).is_none_or(str::is_empty) {
            return None;
        }
        self.with_condition_context(has_target_photo, |ctx| {
            photo_plugin::evaluate_condition_reason(when, ctx)
        })
    }

    /// 是否启用了「在途」筛选
    pub fn is_bif_filter_active(&self) -> bool {
        self.criteria.bif_only
            || self
                .criteria
                .tag_filter
                .iter()
                .any(|t| t == photo_domain::TAG_KEY_IN_FLIGHT)
    }

    /// 切换「在途」筛选并重算管线
    pub fn toggle_bif_filter(&mut self) {
        if self.is_bif_filter_active() {
            self.criteria.bif_only = false;
            self.criteria
                .tag_filter
                .retain(|t| t != photo_domain::TAG_KEY_IN_FLIGHT);
        } else {
            self.criteria.bif_only = false;
            if !self
                .criteria
                .tag_filter
                .iter()
                .any(|t| t == photo_domain::TAG_KEY_IN_FLIGHT)
            {
                self.criteria
                    .tag_filter
                    .push(photo_domain::TAG_KEY_IN_FLIGHT.to_string());
            }
        }
        self.recompute_pipeline();
    }

    // ── 弹窗、状态消息、壳层浮层 ──

    pub fn try_open_dialog(&mut self, dialog: ActiveDialog) -> bool {
        if self.active_dialog == Some(ActiveDialog::Import) && dialog != ActiveDialog::Import {
            return false;
        }
        self.active_dialog = Some(dialog);
        true
    }

    /// 设置状态栏消息（带时间戳）
    pub fn set_status_message(&mut self, msg: impl Into<String>) {
        self.status_message = Some((msg.into(), Instant::now()));
    }

    /// 关闭壳层弹出菜单（顶栏各拆分菜单、溢出菜单）
    pub fn close_shell_popovers(&mut self) {
        self.import_menu_open = false;
        self.media_menu_open = false;
        self.cull_menu_open = false;
        self.organize_menu_open = false;
        self.export_menu_open = false;
        self.overflow_menu_open = false;
    }

    /// 顶栏是否有弹出菜单处于打开态
    pub fn has_open_header_popover(&self) -> bool {
        self.import_menu_open
            || self.export_menu_open
            || self.overflow_menu_open
            || self.cull_menu_open
            || self.organize_menu_open
    }

    /// 筛选栏是否有弹出菜单处于打开态
    pub fn has_open_filter_popover(&self) -> bool {
        self.media_menu_open || self.viewing_popover_open
    }

    // ── 调整参数 ──

    /// 确保指定路径的调整参数已装载到内存（切图时先 flush 旧的脏参数，再从 folder_db 装载目标参数）。
    pub fn ensure_adjustments_loaded(&mut self, path: &str) {
        if self.adjust_path.as_deref() == Some(path) {
            return;
        }
        self.flush_adjustments();
        let loaded =
            load_adjustments_for_path(self.folder_db.as_ref(), self.current_dir.as_deref(), path)
                .unwrap_or_default();
        self.adjust = loaded;
        self.adjust_path = Some(path.to_owned());
        self.adjust_dirty = false;
        self.adjust_before_change = None;
    }

    /// 将当前调整缓冲同步至当前主选中照片（无选中时 flush 并清空 `adjust_path`）。
    pub fn sync_adjustments_to_primary(&mut self) {
        let path = self
            .primary_selected_index()
            .and_then(|idx| self.items.get(idx))
            .map(|m| m.primary_path.clone());
        match path {
            Some(p) => self.ensure_adjustments_loaded(&p),
            None => {
                if self.adjust_path.is_some() {
                    self.flush_adjustments();
                    self.adjust_path = None;
                    self.adjust = AdjustParams::default();
                    self.adjust_dirty = false;
                    self.adjust_before_change = None;
                }
            }
        }
    }

    /// 设置待确认的插件回收站请求，并打开二次确认对话框。
    pub fn set_pending_plugin_trash(&mut self, pending: PendingPluginTrash) {
        self.pending_plugin_trash = Some(pending);
        self.active_dialog = Some(ActiveDialog::PluginTrashConfirm);
    }

    /// 取出待确认的插件回收站请求并关闭对应对话框。
    pub fn take_pending_plugin_trash(&mut self) -> Option<PendingPluginTrash> {
        if matches!(self.active_dialog, Some(ActiveDialog::PluginTrashConfirm)) {
            self.active_dialog = None;
        }
        self.pending_plugin_trash.take()
    }

    /// 为当前标记作用域（选中集或主选）添加关键词并持久化到 folder_db。
    pub fn add_keyword(&mut self, raw: &str) -> usize {
        let kw = raw.trim();
        if kw.is_empty() {
            return 0;
        }
        let indices = self.mark_indices();
        let mut changed = 0usize;
        for idx in indices {
            let Some(item) = self.items.get_mut(idx) else {
                continue;
            };
            if item.keywords.iter().any(|existing| existing == kw) {
                continue;
            }
            item.keywords.push(kw.to_owned());
            let path = item.primary_path.clone();
            let keywords = item.keywords.clone();
            if let Some(db) = self.folder_db.as_ref() {
                if let Err(e) = db.set_keywords(&path, &keywords) {
                    tracing::warn!("写入关键词失败 {path}: {e}");
                }
            }
            changed += 1;
        }
        changed
    }

    /// 从当前标记作用域（选中集或主选）移除关键词并持久化到 folder_db。
    pub fn remove_keyword(&mut self, raw: &str) -> usize {
        let kw = raw.trim();
        if kw.is_empty() {
            return 0;
        }
        let indices = self.mark_indices();
        let mut changed = 0usize;
        for idx in indices {
            let Some(item) = self.items.get_mut(idx) else {
                continue;
            };
            let before = item.keywords.len();
            item.keywords.retain(|existing| existing != kw);
            if item.keywords.len() == before {
                continue;
            }
            let path = item.primary_path.clone();
            let keywords = item.keywords.clone();
            if let Some(db) = self.folder_db.as_ref() {
                if let Err(e) = db.set_keywords(&path, &keywords) {
                    tracing::warn!("删除关键词失败 {path}: {e}");
                }
            }
            changed += 1;
        }
        changed
    }

    /// 把未落盘的调整参数写进 folder_db（切图 / 去抖到期时调用）
    pub fn flush_adjustments(&mut self) {
        if !self.adjust_dirty {
            return;
        }
        let Some(path) = self.adjust_path.clone() else {
            return;
        };
        let params = self.adjust;
        persist_adjustments(self, &path, &params);
        // 单张改动也进撤销日志（与批量/粘贴/预设共用同一条 Ctrl+Z 通道）：
        // 一次连续拖动只记一条（快照在改动起点打，见 note_adjust_before_change）
        let before = self.adjust_before_change.take();
        if let Some(before) = before
            && before != params
        {
            let rel = rel_path_for_capture(self.current_dir.as_deref(), &path);
            self.op_journal
                .record(vec![photo_engine::undo::UndoOp::Adjust {
                    rel_path: rel,
                    before,
                    after: params,
                }]);
        }
        self.adjust_dirty = false;
    }

    /// 当前参数命中的预设下标（chip 选中态 / 删除按钮的判据）
    pub fn current_adjust_preset(&self) -> Option<usize> {
        pitta_model::adjust::preset_index_for_params(&self.app_config.adjust_presets, &self.adjust)
    }

    /// 暗部提亮预览开关的纯状态迁移
    pub fn apply_shadow_boost_toggle_state(&mut self) {
        self.preview_shadow_boost = !self.preview_shadow_boost;
        self.preview_full = None;
        self.preview_full_toned_params = None;
        self.preview_full_toned_request = None;
        self.adjust_full_render_seq = self.adjust_full_render_seq.wrapping_add(1);
        self.cancel_preview_full_load();
        if self.preview_shadow_boost {
            self.set_status_message("暗部提亮已开启（仅预览，不修改调整参数）");
        } else {
            if self.adjust.is_neutral() && !self.adjust_preview_toned {
                // 快速连续开关时作废仍在途的提亮帧，防止关闭后被迟到的提亮帧覆盖
                self.adjust_render_seq = self.adjust_render_seq.wrapping_add(1);
            }
            self.set_status_message("已关闭暗部提亮预览");
        }
    }

    /// 批量 / 粘贴的作用域：有选中 → 选中集 ∩ 筛选结果；无选中 → 只作用于焦点图。
    pub fn adjust_apply_scope(&self) -> Vec<usize> {
        let targets: Vec<usize> =
            pitta_model::adjust::adjust_targets(&self.selected_indices, &self.display_order)
                .into_iter()
                .filter(|&idx| self.items.get(idx).is_some_and(CaptureMeta::is_image))
                .collect();
        if !targets.is_empty() {
            return targets;
        }
        self.primary_selected_index()
            .filter(|&idx| self.items.get(idx).is_some_and(CaptureMeta::is_image))
            .into_iter()
            .collect()
    }

    /// 当前目录中「可见顺序里的上一张」是否存在。
    pub fn has_previous_photo(&self) -> bool {
        pitta_model::adjust::previous_in_order(self.primary_selected_index(), &self.display_order)
            .is_some()
    }

    /// 把指定色调参数套用到目标下标列表（保留各目标原有裁切），返回实际更新的图片数量。
    fn apply_tone_to_indices(&mut self, targets: &[usize], params: &AdjustParams) -> usize {
        if targets.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        let mut undo_ops: Vec<photo_engine::undo::UndoOp> = Vec::new();
        let active_before_snapshot = self.adjust_before_change.take();
        for &idx in targets {
            let Some(meta) = self.items.get_mut(idx) else {
                continue;
            };
            if !meta.is_image() {
                continue;
            }
            let path = meta.primary_path.clone();
            let rel = rel_path_for_capture(self.current_dir.as_deref(), &path);
            let is_active = self.adjust_path.as_deref() == Some(path.as_str());
            let (before, merged) = if is_active {
                let prev = active_before_snapshot.unwrap_or(self.adjust);
                let next = self.adjust.with_tone_from(params);
                self.adjust = next;
                self.adjust_dirty = false;
                self.denoised_preview = None;
                self.denoise_compare_original = false;
                (prev, next)
            } else {
                let base = load_adjustments_for_path(
                    self.folder_db.as_ref(),
                    self.current_dir.as_deref(),
                    &path,
                )
                .unwrap_or_default();
                let next = base.with_tone_from(params);
                (base, next)
            };
            meta.has_adjustments = !merged.is_neutral();
            meta.has_crop = !merged.crop.is_identity();
            meta.crop_hash = if meta.has_crop {
                merged.crop.cache_hash()
            } else {
                0
            };
            if let Some(db) = self.folder_db.as_ref()
                && let Err(e) = db.put_adjustments(&rel, &merged)
            {
                tracing::warn!("批量套用调整参数失败 {rel}: {e}");
            }
            if before != merged {
                undo_ops.push(photo_engine::undo::UndoOp::Adjust {
                    rel_path: rel,
                    before,
                    after: merged,
                });
            }
            count += 1;
        }
        if !undo_ops.is_empty() {
            self.op_journal.record(undo_ops);
        }
        if count > 0 {
            self.bump_library_content_revision();
        }
        count
    }

    /// 「套用到选中 N 张」：将当前 7 项色调参数套用到选中集 ∩ 筛选结果（保留各自裁切）。
    pub fn apply_adjustments_to_selection(&mut self) -> usize {
        let params = self.adjust;
        let targets: Vec<usize> =
            pitta_model::adjust::adjust_targets(&self.selected_indices, &self.display_order)
                .into_iter()
                .filter(|&idx| self.items.get(idx).is_some_and(CaptureMeta::is_image))
                .collect();
        let count = self.apply_tone_to_indices(&targets, &params);
        if count > 0 {
            self.set_status_message(format!("已将调整参数套用到 {count} 张照片"));
        } else {
            self.set_status_message("没有可套用调整参数的照片");
        }
        count
    }

    /// 沿用「可见顺序里的上一张」的 7 项色调参数（保留目标各自裁切）。
    pub fn reuse_previous_adjustments(&mut self) -> Option<usize> {
        let prev = pitta_model::adjust::previous_in_order(
            self.primary_selected_index(),
            &self.display_order,
        )?;
        let prev_path = self.items.get(prev)?.primary_path.clone();
        let params = if self.adjust_path.as_deref() == Some(prev_path.as_str()) {
            self.adjust
        } else {
            load_adjustments_for_path(
                self.folder_db.as_ref(),
                self.current_dir.as_deref(),
                &prev_path,
            )
            .unwrap_or_default()
        };
        let targets = self.adjust_apply_scope();
        let count = self.apply_tone_to_indices(&targets, &params);
        if count > 0 {
            self.set_status_message(format!("已沿用上一张调整参数（{count} 张）"));
        } else {
            self.set_status_message("没有可套用调整参数的照片");
        }
        Some(count)
    }

    /// 统计左栏快捷视图计数：`(all, pick, review, unrecognized, lifer, protected)`。
    pub fn smart_counts(&self) -> (usize, usize, usize, usize, usize, usize) {
        let all = self.items.len();
        let mut pick = 0usize;
        let mut review = 0usize;
        let mut unrecognized = 0usize;
        let mut lifer = 0usize;
        let mut protected = 0usize;
        let prot_index = photo_engine::protection::ProtectionIndex::global();
        let rt = self.criteria.review_threshold;
        let rg = self.criteria.review_gap_threshold;
        for m in &self.items {
            if m.flag == Some(photo_domain::Flag::Pick) {
                pick += 1;
            }
            if m.has_subject_needing_review(rt, rg) {
                review += 1;
            }
            if m.recognition_status == Some(photo_domain::RecognitionStatus::Unrecognized)
                || (m.recognition_status.is_none()
                    && m.taxon_name.is_none()
                    && m.subjects.is_empty())
            {
                unrecognized += 1;
            }
            if self.lifer_paths.contains(&m.primary_path) {
                lifer += 1;
            }
            if prot_index
                .lookup_capture_detail(m)
                .is_some_and(|info| info.is_protected())
            {
                protected += 1;
            }
        }
        if protected == 0 && self.protected_count > 0 {
            protected = self.protected_count;
        }
        (all, pick, review, unrecognized, lifer, protected)
    }

    /// 基于 `GlobalDb` 与当前目录内存照片列表刷新个人新种（`lifer_paths`）及国家重点保护高亮快照。
    /// 当 `self.global_db` 为 `None`（纯内存单测场景）时保持手工注入的 `lifer_paths` 不变。
    pub fn refresh_lifer_highlights(&mut self) {
        let Some(gdb) = self.global_db.as_ref() else {
            return;
        };
        let prot_idx = photo_engine::protection::ProtectionIndex::global();
        let snap = photo_engine::lifer::LifeListSnapshot::from_global_db(
            gdb,
            prot_idx,
            self.current_dir.as_deref(),
            &self.items,
        )
        .unwrap_or_else(|_| photo_engine::lifer::LifeListSnapshot::protection_only(prot_idx));
        let highlights = snap.evaluate_all(&self.items);
        let next_lifers: HashSet<String> = highlights
            .iter()
            .filter_map(|(path, hl)| hl.is_lifer.then(|| path.clone()))
            .collect();
        if next_lifers != self.lifer_paths {
            self.lifer_paths = next_lifers;
            self.lifer_revision = self.lifer_revision.wrapping_add(1);
        }
        self.protected_count = highlights.values().filter(|hl| hl.is_protected()).count();
        self.capture_highlights = highlights;
    }

    pub fn copy_adjustments(&mut self) {
        self.adjust_clipboard = Some(self.adjust);
        self.set_status_message("已复制调整参数");
    }

    /// 粘贴已复制的色调调整参数（保留目标图裁切）。
    pub fn paste_adjustments(&mut self) -> bool {
        let Some(copied) = self.adjust_clipboard else {
            self.set_status_message("剪贴板里没有调整参数");
            return false;
        };
        let targets = self.adjust_apply_scope();
        if targets.is_empty() {
            self.note_adjust_before_change();
            let next = self.adjust.with_tone_from(&copied);
            self.adjust = next;
            self.adjust_dirty = true;
            self.denoised_preview = None;
            self.denoise_compare_original = false;
            self.set_status_message("已粘贴调整参数");
            return true;
        }
        let active_covered = self.adjust_path.as_deref().is_some_and(|ap| {
            targets
                .iter()
                .any(|&idx| self.items.get(idx).is_some_and(|m| m.primary_path == ap))
        });
        self.apply_tone_to_indices(&targets, &copied);
        if !active_covered {
            let next = self.adjust.with_tone_from(&copied);
            self.adjust = next;
            self.denoised_preview = None;
            self.denoise_compare_original = false;
        }

        self.set_status_message("已粘贴调整参数");
        true
    }

    /// 对指定下标列表应用 XMP 标记并重算管线（乐观内存更新 + 若有 `folder_db` 则同步落库）。
    pub fn apply_xmp_mark_indices(
        &mut self,
        indices: &[usize],
        update_meta: impl Fn(&mut CaptureMeta),
        update_xmp: impl FnMut(&mut photo_domain::XmpMetadata),
    ) -> usize {
        let mut paths: Vec<PathBuf> = Vec::with_capacity(indices.len());
        for &idx in indices {
            if let Some(item) = self.items.get_mut(idx) {
                update_meta(item);
                paths.push(PathBuf::from(&item.primary_path));
            }
        }
        if let Some(db) = self.folder_db.as_ref()
            && !paths.is_empty()
        {
            let path_refs: Vec<&std::path::Path> = paths.iter().map(PathBuf::as_path).collect();
            if let Err(e) = db.update_xmp_batch(&path_refs, update_xmp) {
                tracing::warn!("批量写入 XMP 标记失败（{} 条）: {e}", path_refs.len());
            }
        }
        if !paths.is_empty() {
            self.bump_library_content_revision();
        }
        self.recompute_pipeline();
        paths.len()
    }

    /// 单张打标后若开启 `auto_advance_after_mark`，沿 `display_order` 自动前进到下一张。
    fn apply_xmp_mark_with_auto_advance(
        &mut self,
        indices: &[usize],
        update_meta: impl Fn(&mut CaptureMeta),
        update_xmp: impl FnMut(&mut photo_domain::XmpMetadata),
    ) -> usize {
        let prev_primary = self.primary_selected_index();
        let prev_pos =
            prev_primary.and_then(|idx| self.display_order.iter().position(|&x| x == idx));
        let count = self.apply_xmp_mark_indices(indices, update_meta, update_xmp);
        if count > 0 && indices.len() == 1 && self.app_config.auto_advance_after_mark {
            let next_target = match prev_primary
                .and_then(|idx| self.display_order.iter().position(|&x| x == idx))
            {
                Some(cur_pos) => self.display_order.get(cur_pos + 1).copied(),
                None => prev_pos
                    .and_then(|pos| self.display_order.get(pos).copied())
                    .or_else(|| self.display_order.last().copied()),
            };
            if let Some(next_idx) = next_target {
                self.select_single(next_idx);
            }
        }
        count
    }

    /// 对当前标记作用域设置评分（钳制到 0..=5）。
    pub fn set_rating(&mut self, raw: u8) -> usize {
        let rating = match raw.clamp(0, 5) {
            1 => photo_domain::Rating::One,
            2 => photo_domain::Rating::Two,
            3 => photo_domain::Rating::Three,
            4 => photo_domain::Rating::Four,
            5 => photo_domain::Rating::Five,
            _ => photo_domain::Rating::None,
        };
        let indices = self.mark_indices();
        self.apply_xmp_mark_with_auto_advance(
            &indices,
            |item| item.rating = rating,
            |xmp| xmp.set_rating(rating),
        )
    }

    /// 对当前标记作用域设置旗标。
    pub fn set_flag(&mut self, flag: Option<photo_domain::Flag>) -> usize {
        let indices = self.mark_indices();
        self.apply_xmp_mark_with_auto_advance(
            &indices,
            |item| item.flag = flag,
            |xmp| xmp.set_flag(flag),
        )
    }

    /// 对指定路径集合设置旗标。
    pub fn set_flag_for_paths(
        &mut self,
        paths: &[String],
        flag: Option<photo_domain::Flag>,
    ) -> usize {
        let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| path_set.contains(item.primary_path.as_str()))
            .map(|(i, _)| i)
            .collect();
        self.apply_xmp_mark_indices(&indices, |item| item.flag = flag, |xmp| xmp.set_flag(flag))
    }

    /// 对指定路径集合设置评分。
    pub fn set_rating_for_paths(&mut self, paths: &[String], raw: u8) -> usize {
        let rating = match raw.clamp(0, 5) {
            1 => photo_domain::Rating::One,
            2 => photo_domain::Rating::Two,
            3 => photo_domain::Rating::Three,
            4 => photo_domain::Rating::Four,
            5 => photo_domain::Rating::Five,
            _ => photo_domain::Rating::None,
        };
        let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| path_set.contains(item.primary_path.as_str()))
            .map(|(i, _)| i)
            .collect();
        self.apply_xmp_mark_indices(
            &indices,
            |item| item.rating = rating,
            |xmp| xmp.set_rating(rating),
        )
    }

    /// 对当前标记作用域设置色标。
    pub fn set_color_label(&mut self, label: photo_domain::ColorLabel) -> usize {
        let indices = self.mark_indices();
        self.apply_xmp_mark_with_auto_advance(
            &indices,
            |item| item.color_label = label,
            |xmp| xmp.set_color_label(label),
        )
    }

    /// 裁切草稿与叠加层只读快照（供 `pitta-native` 读取）。
    pub fn crop_draft_state(&self) -> CropDraftSnapshot {
        let c = self.crop_draft.sanitized();
        CropDraftSnapshot {
            active: self.crop_mode,
            rect: (c.left, c.top, c.right - c.left, c.bottom - c.top),
            crop: c,
            rotation: c.angle,
            quarter_turns: c.quarter_turns,
            flip_h: c.flip_h,
            flip_v: c.flip_v,
            aspect_locked: c.aspect_locked,
            guide: self.crop_guide,
            guide_orientation: self.crop_guide_orientation,
            overlay_visible: self.crop_guide_visibility,
            straighten: self.crop_straighten_tool,
        }
    }

    /// 应用几何变换到裁切草稿（非裁切模式下同步写入 `adjust.crop` 并标脏）。
    fn update_crop_geometry(&mut self, f: impl FnOnce(&CropParams, u32, u32) -> CropParams) {
        let (ow, oh) = self.primary_original_dims();
        let base = if self.crop_mode {
            self.crop_draft
        } else {
            self.adjust.crop
        };
        let next = f(&base, ow, oh).sanitized();
        self.crop_draft = next;
        if !self.crop_mode {
            self.note_adjust_before_change();
            self.adjust.crop = next;
            self.adjust_dirty = true;
            self.denoised_preview = None;
            self.denoise_compare_original = false;
        }
    }

    /// 设置裁切草稿归一化矩形 `(x, y, w, h)`。
    pub fn set_crop_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let x = if x.is_finite() { x } else { 0.0 };
        let y = if y.is_finite() { y } else { 0.0 };
        let w = if w.is_finite() { w.max(0.01) } else { 1.0 };
        let h = if h.is_finite() { h.max(0.01) } else { 1.0 };
        let mut next = self.crop_draft;
        next.left = x;
        next.top = y;
        next.right = x + w;
        next.bottom = y + h;
        self.crop_draft = next.sanitized();
    }

    /// 设置裁切拉直旋转角度（度，钳制 `-45..=45`，无黑边约束）。
    pub fn set_crop_rotation(&mut self, deg: f32) {
        let (ow, oh) = self.primary_original_dims();
        self.crop_draft =
            photo_engine::crop::rotate_crop_preserving_frame(&self.crop_draft, deg, ow, oh);
    }

    /// 重置裁切参数为恒等裁切。
    pub fn reset_crop(&mut self) {
        let identity = CropParams::default();
        self.crop_draft = identity;
        self.crop_rotate_base = None;
        self.crop_straighten_tool = false;
        if !self.crop_mode {
            self.note_adjust_before_change();
            self.adjust.crop = identity;
            self.adjust_dirty = true;
        }
    }

    /// 互换裁切框横竖方向。
    pub fn flip_crop_orientation(&mut self) {
        let (ow, oh) = self.primary_original_dims();
        self.crop_draft = photo_engine::crop::flip_crop_orientation(&self.crop_draft, ow, oh);
    }

    /// 翻转构图参考线方向/象限。
    pub fn flip_crop_guide_orientation(&mut self) {
        let modulo = if self.crop_guide == CropGuideMode::Triangle {
            2
        } else {
            4
        };
        self.crop_guide_orientation = (self.crop_guide_orientation + 1) % modulo;
    }

    /// 顺时针/逆时针 90° 旋转。
    pub fn rotate_crop_90(&mut self, delta_cw: i8) {
        self.update_crop_geometry(|crop, _, _| {
            photo_engine::crop::apply_quarter_turn(crop, delta_cw)
        });
    }

    /// 水平镜像翻转。
    pub fn flip_crop_horizontal(&mut self) {
        self.update_crop_geometry(|crop, _, _| photo_engine::crop::apply_flip_h(crop));
    }

    /// 垂直镜像翻转。
    pub fn flip_crop_vertical(&mut self) {
        self.update_crop_geometry(|crop, _, _| photo_engine::crop::apply_flip_v(crop));
    }

    /// 校核台：确保当前照片有有效的主体选中项（优先首个待复核主体，其次主主体）。
    pub fn ensure_valid_selected_subject_sync(&mut self) {
        let threshold = self.app_config.recognition_review_threshold;
        let gap_threshold = self.app_config.recognition_review_gap_threshold;
        let valid = self.primary_selected_meta().and_then(|meta| {
            if let Some(cur) = self.selected_subject_index
                && meta.subjects.iter().any(|s| s.index == cur)
            {
                return Some(cur);
            }
            pitta_model::subject_review::next_review_subject(
                &meta.subjects,
                None,
                threshold,
                gap_threshold,
            )
            .or_else(|| meta.subjects.first().map(|s| s.index))
        });
        self.selected_subject_index = valid;
    }

    /// 校核台：在当前照片主体间按方向循环切换。
    pub fn review_step_subject(&mut self, delta: isize) -> Option<u32> {
        let next = self.primary_selected_meta().and_then(|meta| {
            pitta_model::subject_review::adjacent_subject(
                &meta.subjects,
                self.selected_subject_index,
                delta,
            )
        });
        if let Some(idx) = next {
            self.selected_subject_index = Some(idx);
            self.subject_delete_confirm = None;
        }
        next
    }

    /// 把识别记录写回 `folder_db` + `global_db`、刷新内存并登记 `UndoOp::Recognition`。
    fn persist_recognition_with_undo(
        &mut self,
        item_idx: usize,
        rel_path: String,
        before: photo_domain::Recognition,
        after: photo_domain::Recognition,
    ) -> Result<(), String> {
        if let Some(db) = self.folder_db.as_ref() {
            db.upsert_recognition(&rel_path, &after)
                .map_err(|e| format!("写入识别记录失败：{e}"))?;
        }
        if let (Some(global_db), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_ref()) {
            let (folder_str, file_rel) =
                photo_engine::global_db::canonical_photo_key(dir, &rel_path);
            let date_taken = self
                .items
                .get(item_idx)
                .and_then(|m| m.date_taken.as_deref());
            let rows = photo_engine::global_db::SpeciesRow::from_recognition(
                &folder_str,
                &file_rel,
                &after,
                date_taken,
            );
            let _ = global_db.replace_photo_rows(&folder_str, &file_rel, &rows);
        }
        if let Some(meta) = self.items.get_mut(item_idx) {
            meta.enrich_with_recognition(&after);
        }
        self.op_journal
            .record(vec![photo_engine::undo::UndoOp::Recognition {
                rel_path,
                before: Some(before),
                after: Some(after),
            }]);
        Ok(())
    }

    /// 从 `CaptureMeta` 与既有识别记录构建可写回的 `Recognition`。
    fn build_recognition_from_meta(
        meta: &photo_domain::CaptureMeta,
        existing: Option<photo_domain::Recognition>,
    ) -> photo_domain::Recognition {
        if let Some(rec) = existing {
            return rec;
        }
        let subjects: Vec<photo_domain::SubjectRecognition> = meta
            .subjects
            .iter()
            .map(|s| photo_domain::SubjectRecognition {
                index: s.index,
                bbox: s.bbox,
                taxon: photo_domain::TaxonMatch::custom(
                    &s.display_name,
                    (!s.latin_name.trim().is_empty()).then_some(s.latin_name.as_str()),
                ),
                class_index: None,
                confidence: s.confidence,
                candidates: s
                    .candidates
                    .iter()
                    .enumerate()
                    .map(|(ci, c)| photo_domain::TaxonCandidate {
                        class_index: ci as u32,
                        confidence: c.confidence.unwrap_or(0.0),
                        taxon: photo_domain::TaxonMatch::custom(
                            &c.display_name,
                            (!c.latin_name.trim().is_empty()).then_some(c.latin_name.as_str()),
                        ),
                    })
                    .collect(),
                failure: s.failure,
                source: s.source,
                verified: s.verified,
                backend: None,
            })
            .collect();
        let top_taxon = subjects.first().and_then(|s| s.taxon.clone()).or_else(|| {
            meta.taxon_name
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .and_then(|n| photo_domain::TaxonMatch::custom(n, None))
        });
        let status = meta.recognition_status.unwrap_or_else(|| {
            if top_taxon.is_some() {
                photo_domain::RecognitionStatus::Confirmed
            } else {
                photo_domain::RecognitionStatus::Unrecognized
            }
        });
        photo_domain::Recognition {
            status,
            taxon: top_taxon,
            class_index: None,
            confidence: subjects.first().and_then(|s| s.confidence),
            bbox: meta.taxon_bbox.or_else(|| subjects.first().map(|s| s.bbox)),
            candidates: Vec::new(),
            failure_stage: photo_domain::RecognitionFailureStage::None,
            recognized_at: photo_engine::species_decisions::now_iso_utc(),
            human_verified: meta.human_verified,
            subjects,
            ..Default::default()
        }
    }

    /// 查找当前激活照片所属连拍组（优先复用非格式堆叠的 `state.stack_groups`，未开启堆叠时按 EXIF 2s 时间窗自动聚类），
    /// 调用 [`photo_recognize::sync_photo_species_to_burst`] 将人工确认/改判的鸟种同步至同组其余连拍帧，保留各帧原有 `bbox`。
    pub fn sync_active_photo_species_to_burst_peers(
        &mut self,
        options: photo_recognize::ManualBurstSyncOptions,
    ) -> usize {
        let Some(source_idx) = self.selected_indices.first().copied() else {
            return 0;
        };
        if self.items.len() < 2 || source_idx >= self.items.len() {
            return 0;
        }

        // 1. 优先查当前活跃连拍堆叠组（排除单纯 RAW+JPG 同文件名格式堆叠）
        let mut members: Option<Vec<usize>> = self
            .stack_groups
            .iter()
            .find(|g| {
                g.members.len() >= 2
                    && g.members.contains(&source_idx)
                    && !pitta_model::stacks::is_format_stack(g, &self.items)
            })
            .map(|g| g.members.clone());

        // 2. 若用户当前关闭了网格堆叠（StackMode::Off），按全目录 EXIF 拍摄时间窗（<= 2000ms）查找同次连拍伙伴
        if members.is_none() {
            let all_indices: Vec<usize> = (0..self.items.len()).collect();
            let time_groups = pitta_model::stacks::group_by_time(
                &all_indices,
                &self.items,
                pitta_model::stacks::STACK_TIME_GAP_MS,
            );
            members = time_groups
                .into_iter()
                .find(|g| {
                    g.members.len() >= 2
                        && g.members.contains(&source_idx)
                        && !pitta_model::stacks::is_format_stack(g, &self.items)
                })
                .map(|g| g.members);
        }

        let Some(group_members) = members else {
            return 0;
        };
        if group_members.len() < 2 {
            return 0;
        }

        let group_id = format!("burst-manual-{source_idx}");
        let mut frames: Vec<photo_recognize::BurstFrame> = Vec::with_capacity(group_members.len());
        let mut before_map: std::collections::HashMap<usize, Option<photo_domain::Recognition>> =
            std::collections::HashMap::with_capacity(group_members.len());
        let mut idx_by_photo_id: std::collections::HashMap<String, usize> =
            std::collections::HashMap::with_capacity(group_members.len());

        for &idx in &group_members {
            let Some(meta) = self.items.get(idx) else {
                continue;
            };
            let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &meta.primary_path);
            let db_before = self
                .folder_db
                .as_ref()
                .and_then(|db| db.get_recognition(&rel_path).ok().flatten());
            before_map.insert(idx, db_before.clone());
            let rec = if idx == source_idx {
                Self::build_recognition_from_meta(meta, None)
            } else {
                Self::build_recognition_from_meta(meta, db_before)
            };
            let photo_id = format!("{idx}:{rel_path}");
            idx_by_photo_id.insert(photo_id.clone(), idx);
            frames.push(photo_recognize::BurstFrame {
                photo_id,
                sort_key: meta.base_name.clone(),
                burst_group_id: Some(group_id.clone()),
                recognition: rec,
            });
        }

        let source_rel = rel_path_for_capture(
            self.current_dir.as_deref(),
            &self.items[source_idx].primary_path,
        );
        let source_photo_id = format!("{source_idx}:{source_rel}");
        let Some(sync_res) =
            photo_recognize::sync_photo_species_to_burst(&frames, &source_photo_id, options)
        else {
            return 0;
        };

        let updated_set: std::collections::HashSet<&str> = sync_res
            .updated_photo_ids
            .iter()
            .map(String::as_str)
            .collect();
        let mut undo_ops: Vec<photo_engine::undo::UndoOp> = Vec::new();
        let mut peer_synced = 0usize;

        for frame in sync_res.frames {
            if !updated_set.contains(frame.photo_id.as_str()) {
                continue;
            }
            let Some(&idx) = idx_by_photo_id.get(&frame.photo_id) else {
                continue;
            };
            if idx == source_idx {
                continue;
            }
            let Some(meta) = self.items.get_mut(idx) else {
                continue;
            };
            let primary_path = meta.primary_path.clone();
            let date_taken = meta.date_taken.clone();
            let gps_lat = meta.gps_lat;
            let gps_lon = meta.gps_lon;
            meta.enrich_with_recognition(&frame.recognition);

            let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
            if let Some(db) = self.folder_db.as_ref() {
                let _ = db.upsert_recognition(&rel_path, &frame.recognition);
                undo_ops.push(photo_engine::undo::UndoOp::Recognition {
                    rel_path: rel_path.clone(),
                    before: before_map.remove(&idx).flatten(),
                    after: Some(frame.recognition.clone()),
                });
            }
            if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_ref()) {
                let (folder_str, file_rel) =
                    photo_engine::global_db::canonical_photo_key(dir, &rel_path);
                let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                    &folder_str,
                    &file_rel,
                    &frame.recognition,
                    date_taken.as_deref(),
                    gps_lat,
                    gps_lon,
                    None,
                    None,
                );
                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
            }
            peer_synced += 1;
        }

        if !undo_ops.is_empty() {
            self.op_journal.record(undo_ops);
        }
        peer_synced
    }

    /// 在 `display_order` 中按方向查找下一张/上一张含待复核主体的其他照片（支持环形回绕）。
    fn find_next_review_photo(
        &self,
        from_item_idx: usize,
        delta: isize,
        wrap: bool,
    ) -> Option<usize> {
        let len = self.display_order.len();
        if len == 0 {
            return None;
        }
        let threshold = self.app_config.recognition_review_threshold;
        let gap_threshold = self.app_config.recognition_review_gap_threshold;
        let cur_pos = self.display_order.iter().position(|&x| x == from_item_idx);
        let step = if delta < 0 { -1isize } else { 1isize };
        let Some(pos) = cur_pos else {
            return self.display_order.iter().copied().find(|&idx| {
                idx != from_item_idx
                    && self
                        .items
                        .get(idx)
                        .is_some_and(|m| m.needs_review_count(threshold, gap_threshold) > 0)
            });
        };
        if wrap {
            for offset in 1..len {
                let next_pos =
                    (pos as isize + step * offset as isize).rem_euclid(len as isize) as usize;
                let idx = self.display_order[next_pos];
                if idx != from_item_idx
                    && self
                        .items
                        .get(idx)
                        .is_some_and(|m| m.needs_review_count(threshold, gap_threshold) > 0)
                {
                    return Some(idx);
                }
            }
            None
        } else {
            let mut next_pos = pos as isize + step;
            while next_pos >= 0 && next_pos < len as isize {
                let idx = self.display_order[next_pos as usize];
                if self
                    .items
                    .get(idx)
                    .is_some_and(|m| m.needs_review_count(threshold, gap_threshold) > 0)
                {
                    return Some(idx);
                }
                next_pos += step;
            }
            None
        }
    }

    /// 校核动作后的自动推进：
    /// 1. 优先选中本张下一只待复核主体；
    /// 2. 本张无剩余待复核主体且 `advance_photo_if_done` 为真时，自动切到下一张待复核照片。
    /// 返回是否发生了切图。
    fn advance_after_review_action(
        &mut self,
        item_idx: usize,
        acted_subject_idx: Option<u32>,
        advance_photo_if_done: bool,
    ) -> bool {
        let threshold = self.app_config.recognition_review_threshold;
        let gap_threshold = self.app_config.recognition_review_gap_threshold;
        let next_subj = self.items.get(item_idx).and_then(|meta| {
            pitta_model::subject_review::next_review_subject(
                &meta.subjects,
                acted_subject_idx,
                threshold,
                gap_threshold,
            )
        });
        if let Some(next) = next_subj {
            self.selected_subject_index = Some(next);
            return false;
        }
        if !advance_photo_if_done {
            let next_unverified = self.items.get(item_idx).and_then(|meta| {
                let len = meta.subjects.len();
                if len == 0 {
                    return None;
                }
                let start = acted_subject_idx
                    .and_then(|idx| meta.subjects.iter().position(|s| s.index == idx))
                    .map(|pos| (pos + 1) % len)
                    .unwrap_or(0);
                for step in 0..len {
                    let s = &meta.subjects[(start + step) % len];
                    if !s.verified {
                        return Some(s.index);
                    }
                }
                None
            });
            if let Some(next) = next_unverified {
                self.selected_subject_index = Some(next);
                return false;
            }
        }
        if advance_photo_if_done
            && let Some(next_photo) = self.find_next_review_photo(item_idx, 1, true)
        {
            self.select_single(next_photo);
            self.selected_subject_index = None;
            self.ensure_valid_selected_subject_sync();
            return true;
        }
        if let Some(cur) = acted_subject_idx
            && self
                .items
                .get(item_idx)
                .is_some_and(|m| m.subjects.iter().any(|s| s.index == cur))
        {
            self.selected_subject_index = Some(cur);
        } else {
            self.ensure_valid_selected_subject_sync();
        }
        false
    }

    /// 校核台：按候选下标改判当前主体物种（落库 `folder_db` + `global_db`、可选连拍同步、登记撤销栈并自动推进）。
    pub fn review_pick_candidate_with_options(
        &mut self,
        candidate_index: usize,
        sync_burst: bool,
    ) -> Option<(String, usize, bool)> {
        self.review_pick_candidate_ex(candidate_index, sync_burst, true)
    }

    /// 校核台：按候选下标改判当前主体物种（支持控制整张无 `needs_review` 时是否自动切下一张照片）。
    pub fn review_pick_candidate_ex(
        &mut self,
        candidate_index: usize,
        sync_burst: bool,
        advance_photo_if_done: bool,
    ) -> Option<(String, usize, bool)> {
        let item_idx = self.primary_selected_index()?;
        let cur_subj = self.selected_subject_index;
        let (primary_path, target_subj, cand_name) = {
            let meta = self.items.get(item_idx)?;
            let target_subj = cur_subj
                .filter(|&s| meta.subjects.iter().any(|item| item.index == s))
                .or_else(|| meta.subjects.first().map(|item| item.index))?;
            let pos = meta
                .subjects
                .iter()
                .position(|item| item.index == target_subj)?;
            let cand = meta.subjects[pos].candidates.get(candidate_index)?;
            (
                meta.primary_path.clone(),
                target_subj,
                cand.display_name.clone(),
            )
        };

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        let stored_rec = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten());

        let mut persisted = false;
        if let Some(mut rec) = stored_rec {
            let before = rec.clone();
            if rec.pick_subject_candidate(target_subj, candidate_index) {
                if let Err(err) =
                    self.persist_recognition_with_undo(item_idx, rel_path, before, rec)
                {
                    self.set_status_message(err);
                    return None;
                }
                persisted = true;
            }
        }
        if !persisted {
            let meta = self.items.get_mut(item_idx)?;
            let pos = meta
                .subjects
                .iter()
                .position(|item| item.index == target_subj)?;
            let cand = meta.subjects[pos].candidates.get(candidate_index)?.clone();
            meta.subjects[pos].display_name = cand.display_name;
            meta.subjects[pos].latin_name = cand.latin_name;
            meta.subjects[pos].confidence = cand.confidence;
            meta.subjects[pos].source = photo_domain::SubjectSource::Picked;
            meta.subjects[pos].verified = true;
            meta.subjects[pos].failure = photo_domain::RecognitionFailureStage::None;
            if pos == 0 {
                meta.taxon_name = Some(cand_name.clone());
            }
            meta.human_verified = true;
            meta.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
        }
        self.selected_subject_index = Some(target_subj);
        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_override(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let advanced_photo =
            self.advance_after_review_action(item_idx, Some(target_subj), advance_photo_if_done);
        let msg = if burst_synced > 0 {
            format!("已改判为 {cand_name}（同步连拍 {burst_synced} 张）")
        } else {
            format!("已改判为 {cand_name}")
        };
        self.set_status_message(msg);
        Some((cand_name, burst_synced, advanced_photo))
    }

    /// 校核台：按候选下标改判当前主体物种（默认同步连拍并自动推进）。
    pub fn review_pick_candidate(&mut self, candidate_index: usize) -> Option<String> {
        self.review_pick_candidate_with_options(candidate_index, true)
            .map(|(name, _, _)| name)
    }

    /// 校核台：确认当前主体并自动推进（可选连拍同步）。
    pub fn review_confirm_subject_with_options(
        &mut self,
        sync_burst: bool,
    ) -> Option<(u32, usize, bool)> {
        let item_idx = self.primary_selected_index()?;
        let cur_subj = self.selected_subject_index;
        let (primary_path, target_subj) = {
            let meta = self.items.get(item_idx)?;
            let target_subj = cur_subj
                .filter(|&s| meta.subjects.iter().any(|item| item.index == s))
                .or_else(|| meta.subjects.first().map(|item| item.index))?;
            (meta.primary_path.clone(), target_subj)
        };

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        let stored_rec = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten());

        let mut persisted = false;
        if let Some(mut rec) = stored_rec {
            let before = rec.clone();
            if rec.set_subject_verified(target_subj, true) {
                if let Err(err) =
                    self.persist_recognition_with_undo(item_idx, rel_path, before, rec)
                {
                    self.set_status_message(err);
                    return None;
                }
                persisted = true;
            }
        }
        if !persisted {
            let meta = self.items.get_mut(item_idx)?;
            let subj = meta
                .subjects
                .iter_mut()
                .find(|item| item.index == target_subj)?;
            subj.verified = true;
            meta.human_verified = true;
        }
        self.selected_subject_index = Some(target_subj);
        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_confirm(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let advanced_photo = self.advance_after_review_action(item_idx, Some(target_subj), true);
        let msg = if burst_synced > 0 {
            format!(
                "已确认主体 #{}（同步连拍 {burst_synced} 张）",
                target_subj + 1
            )
        } else {
            format!("已确认主体 #{}", target_subj + 1)
        };
        self.set_status_message(msg);
        Some((target_subj, burst_synced, advanced_photo))
    }

    /// 校核台：确认当前主体并跳转到下一个待复核主体（默认同步连拍并在本张清完后切图）。
    pub fn review_confirm_subject(&mut self) -> Option<u32> {
        self.review_confirm_subject_with_options(true)
            .map(|(idx, _, _)| idx)
    }

    /// 校核台：确认当前照片所有剩余未核实主体并推进至下一张待复核照片。
    pub fn review_confirm_all_subjects_with_options(
        &mut self,
        sync_burst: bool,
    ) -> Option<(usize, usize, bool)> {
        let item_idx = self.primary_selected_index()?;
        let (primary_path, unverified_indices) = {
            let meta = self.items.get(item_idx)?;
            if meta.subjects.is_empty() {
                return None;
            }
            let list: Vec<u32> = meta
                .subjects
                .iter()
                .filter(|s| !s.verified)
                .map(|s| s.index)
                .collect();
            (meta.primary_path.clone(), list)
        };
        if unverified_indices.is_empty() {
            let advanced =
                self.advance_after_review_action(item_idx, self.selected_subject_index, true);
            self.set_status_message("本张主体已全部确认");
            return Some((0, 0, advanced));
        }

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        let stored_rec = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten());
        let mut persisted = false;
        if let Some(mut rec) = stored_rec {
            let before = rec.clone();
            for &idx in &unverified_indices {
                let _ = rec.set_subject_verified(idx, true);
            }
            if let Err(err) = self.persist_recognition_with_undo(item_idx, rel_path, before, rec) {
                self.set_status_message(err);
                return None;
            }
            persisted = true;
        }
        if !persisted {
            let meta = self.items.get_mut(item_idx)?;
            for subj in &mut meta.subjects {
                subj.verified = true;
            }
            meta.human_verified = true;
        }
        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_confirm(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let count = unverified_indices.len();
        let advanced =
            self.advance_after_review_action(item_idx, self.selected_subject_index, true);
        let msg = if burst_synced > 0 {
            format!("已确认本张 {count} 只主体（同步连拍 {burst_synced} 张）")
        } else {
            format!("已确认本张 {count} 只主体")
        };
        self.set_status_message(msg);
        Some((count, burst_synced, advanced))
    }

    /// 校核台：确认当前照片所有剩余未核实主体并推进至下一张待复核照片。
    pub fn review_confirm_all_subjects(&mut self) -> Option<usize> {
        self.review_confirm_all_subjects_with_options(true)
            .map(|(count, _, _)| count)
    }

    /// 校核台：跳过当前主体，前往本张下一只待复核主体（无其他待复核则切下一张待复核照片）。
    pub fn review_skip_subject(&mut self) -> Option<u32> {
        let item_idx = self.primary_selected_index()?;
        let threshold = self.app_config.recognition_review_threshold;
        let gap_threshold = self.app_config.recognition_review_gap_threshold;
        let cur_subj = self.selected_subject_index;
        let next_in_photo = self.items.get(item_idx).and_then(|meta| {
            pitta_model::subject_review::next_review_subject(
                &meta.subjects,
                cur_subj,
                threshold,
                gap_threshold,
            )
        });
        if let Some(next) = next_in_photo
            && Some(next) != cur_subj
        {
            self.selected_subject_index = Some(next);
            self.subject_delete_confirm = None;
            return Some(next);
        }
        if let Some(next_photo) = self.find_next_review_photo(item_idx, 1, true) {
            self.select_single(next_photo);
            self.selected_subject_index = None;
            self.ensure_valid_selected_subject_sync();
            return self.selected_subject_index;
        }
        self.review_step_subject(1)
    }

    /// 校核台：按物种展示名批量确认当前照片该物种组内所有未核实主体。
    pub fn review_confirm_species_cluster_with_options(
        &mut self,
        display_name: &str,
        sync_burst: bool,
    ) -> (usize, usize, bool) {
        let Some(item_idx) = self.primary_selected_index() else {
            return (0, 0, false);
        };
        let target_key = if display_name.trim().is_empty() {
            "<未识别>"
        } else {
            display_name.trim()
        };
        let (primary_path, matched_indices) = {
            let Some(meta) = self.items.get(item_idx) else {
                return (0, 0, false);
            };
            let list: Vec<u32> = meta
                .subjects
                .iter()
                .filter(|s| {
                    let key = if s.display_name.trim().is_empty() {
                        "<未识别>"
                    } else {
                        s.display_name.trim()
                    };
                    key == target_key && !s.verified
                })
                .map(|s| s.index)
                .collect();
            (meta.primary_path.clone(), list)
        };
        if matched_indices.is_empty() {
            return (0, 0, false);
        }

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        let stored_rec = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten());
        let mut persisted = false;
        if let Some(mut rec) = stored_rec {
            let before = rec.clone();
            for &idx in &matched_indices {
                let _ = rec.set_subject_verified(idx, true);
            }
            if let Err(err) = self.persist_recognition_with_undo(item_idx, rel_path, before, rec) {
                self.set_status_message(err);
                return (0, 0, false);
            }
            persisted = true;
        }
        if !persisted && let Some(meta) = self.items.get_mut(item_idx) {
            for subj in &mut meta.subjects {
                if matched_indices.contains(&subj.index) {
                    subj.verified = true;
                }
            }
            meta.human_verified = true;
        }
        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_confirm(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let count = matched_indices.len();
        let advanced =
            self.advance_after_review_action(item_idx, self.selected_subject_index, true);
        let msg = if burst_synced > 0 {
            format!("已确认 {target_key} {count} 只（同步连拍 {burst_synced} 张）")
        } else {
            format!("已确认 {target_key} {count} 只")
        };
        self.set_status_message(msg);
        (count, burst_synced, advanced)
    }

    /// 校核台：按物种展示名批量确认当前照片该组未核实主体。
    pub fn review_confirm_species_cluster(&mut self, display_name: &str) -> usize {
        self.review_confirm_species_cluster_with_options(display_name, true)
            .0
    }

    /// 校核台：手动指定物种（若 `meta.subjects` 为空则自动新建整图 `Manual` 主体落库并支持撤销）。
    pub fn review_set_manual_species(
        &mut self,
        cn: String,
        latin: String,
        sync_burst: bool,
    ) -> Result<(String, usize, bool), String> {
        let cn = cn.trim().to_owned();
        let latin = latin.trim().to_owned();
        if cn.is_empty() {
            return Err("物种名称不能为空".to_owned());
        }
        let Some(item_idx) = self.primary_selected_index() else {
            return Err("未选中照片".to_owned());
        };
        let target_subj = self.selected_subject_index;
        let (
            primary_path,
            date_taken,
            gps_lat,
            gps_lon,
            target_idx,
            updated_subjects,
            created_full,
        ) = {
            let Some(meta) = self.items.get_mut(item_idx) else {
                return Err("未选中照片".to_owned());
            };
            let (target, created_full) = if meta.subjects.is_empty() {
                meta.subjects.push(photo_domain::SubjectSummary {
                    index: 0,
                    display_name: cn.clone(),
                    latin_name: latin.clone(),
                    confidence: None,
                    bbox: photo_domain::BBox::full(),
                    source: photo_domain::SubjectSource::Manual,
                    verified: true,
                    failure: photo_domain::RecognitionFailureStage::None,
                    gap_to_runner_up: None,
                    candidates: Vec::new(),
                });
                meta.taxon_name = Some(cn.clone());
                meta.taxon_bbox = Some(photo_domain::BBox::full());
                (0u32, true)
            } else {
                let target = target_subj
                    .filter(|&s| meta.subjects.iter().any(|item| item.index == s))
                    .or_else(|| meta.subjects.first().map(|item| item.index))
                    .ok_or_else(|| "当前没有可修正的主体".to_owned())?;
                let pos = meta
                    .subjects
                    .iter()
                    .position(|item| item.index == target)
                    .ok_or_else(|| "当前没有可修正的主体".to_owned())?;
                meta.subjects[pos].display_name = cn.clone();
                meta.subjects[pos].latin_name = latin.clone();
                meta.subjects[pos].confidence = None;
                meta.subjects[pos].source = photo_domain::SubjectSource::Manual;
                meta.subjects[pos].verified = true;
                meta.subjects[pos].failure = photo_domain::RecognitionFailureStage::None;
                if pos == 0 {
                    meta.taxon_name = Some(cn.clone());
                }
                (target, false)
            };
            meta.human_verified = true;
            meta.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
            (
                meta.primary_path.clone(),
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
                target,
                meta.subjects.clone(),
                created_full,
            )
        };
        self.selected_subject_index = Some(target_idx);

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        let existing = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten());
        let mut rec = existing
            .clone()
            .unwrap_or_else(|| photo_domain::Recognition {
                status: photo_domain::RecognitionStatus::Confirmed,
                taxon: None,
                class_index: None,
                confidence: None,
                bbox: updated_subjects.first().map(|s| s.bbox),
                candidates: Vec::new(),
                failure_stage: photo_domain::RecognitionFailureStage::None,
                recognized_at: photo_engine::species_decisions::now_iso_utc(),
                subjects: updated_subjects
                    .iter()
                    .map(|s| photo_domain::SubjectRecognition {
                        index: s.index,
                        bbox: s.bbox,
                        taxon: photo_domain::TaxonMatch::custom(
                            &s.display_name,
                            (!s.latin_name.trim().is_empty()).then_some(s.latin_name.as_str()),
                        ),
                        class_index: None,
                        confidence: s.confidence,
                        candidates: Vec::new(),
                        failure: s.failure,
                        source: s.source,
                        verified: s.verified,
                        backend: None,
                    })
                    .collect(),
                ..Default::default()
            });
        let manual_taxon =
            photo_domain::TaxonMatch::custom(&cn, (!latin.is_empty()).then_some(latin.as_str()));
        if created_full && rec.subjects.is_empty() {
            rec.subjects.push(photo_domain::SubjectRecognition {
                index: 0,
                bbox: photo_domain::BBox::full(),
                taxon: manual_taxon.clone(),
                class_index: None,
                confidence: None,
                candidates: Vec::new(),
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Manual,
                verified: true,
                backend: None,
            });
            rec.bbox = Some(photo_domain::BBox::full());
        } else if let Some(subj) = rec.subjects.iter_mut().find(|s| s.index == target_idx) {
            subj.taxon = manual_taxon.clone();
            subj.confidence = None;
            subj.source = photo_domain::SubjectSource::Manual;
            subj.verified = true;
            subj.failure = photo_domain::RecognitionFailureStage::None;
        }
        if target_idx == 0 || rec.subjects.first().is_some_and(|s| s.index == target_idx) {
            rec.taxon = manual_taxon;
        }
        rec.status = photo_domain::RecognitionStatus::Confirmed;
        rec.human_verified = true;
        if let Some(db) = self.folder_db.as_ref() {
            let _ = db.upsert_recognition(&rel_path, &rec);
            self.op_journal
                .record(vec![photo_engine::undo::UndoOp::Recognition {
                    rel_path: rel_path.clone(),
                    before: existing,
                    after: Some(rec.clone()),
                }]);
        }
        if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_ref()) {
            let (folder_str, file_rel) =
                photo_engine::global_db::canonical_photo_key(dir, &rel_path);
            let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                &folder_str,
                &file_rel,
                &rec,
                date_taken.as_deref(),
                gps_lat,
                gps_lon,
                None,
                None,
            );
            let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
        }

        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_override(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let advanced = self.advance_after_review_action(item_idx, Some(target_idx), true);
        let msg = if burst_synced > 0 {
            format!("已修正为 {cn}（同步连拍 {burst_synced} 张）")
        } else {
            format!("已修正为 {cn}")
        };
        self.set_status_message(msg);
        Ok((cn, burst_synced, advanced))
    }

    /// 校核台：单步立即删除当前主体（由 `UndoOp::Recognition` 兜底 `Ctrl+Z` 撤销），
    /// 并优先推进至下一只待复核主体。
    pub fn review_delete_subject(&mut self) -> Option<bool> {
        let item_idx = self.primary_selected_index()?;
        let target_subj = {
            let meta = self.items.get(item_idx)?;
            self.selected_subject_index
                .filter(|&s| meta.subjects.iter().any(|item| item.index == s))
                .or_else(|| meta.subjects.first().map(|item| item.index))?
        };
        self.selected_subject_index = Some(target_subj);
        let ok = self.delete_subject(target_subj);
        if ok {
            let threshold = self.app_config.recognition_review_threshold;
            let gap_threshold = self.app_config.recognition_review_gap_threshold;
            let next_review = self.items.get(item_idx).and_then(|meta| {
                pitta_model::subject_review::next_review_subject(
                    &meta.subjects,
                    None,
                    threshold,
                    gap_threshold,
                )
            });
            if let Some(next) = next_review {
                self.selected_subject_index = Some(next);
            } else if let Some(next_photo) = self.find_next_review_photo(item_idx, 1, true) {
                self.select_single(next_photo);
                self.selected_subject_index = None;
                self.ensure_valid_selected_subject_sync();
            }
            self.set_status_message(format!("已删除主体 #{}（Ctrl+Z 可撤销）", target_subj + 1));
        }
        Some(ok)
    }

    /// 校核台：对指定的一组主体序号批量改判物种（单次落库 `folder_db` + `global_db` 并合并为单条 `Ctrl+Z` 撤销记录）。
    pub fn review_correct_subjects_with_options(
        &mut self,
        subject_indices: &[u32],
        cn: String,
        latin: String,
        sync_burst: bool,
        advance_photo_if_done: bool,
    ) -> Result<(usize, usize, bool), String> {
        let cn = cn.trim().to_owned();
        let latin = latin.trim().to_owned();
        if cn.is_empty() {
            return Err("物种名称不能为空".to_owned());
        }
        let Some(taxon) =
            photo_domain::TaxonMatch::custom(&cn, (!latin.is_empty()).then_some(latin.as_str()))
        else {
            return Err("物种名称不能为空".to_owned());
        };
        let Some(item_idx) = self.primary_selected_index() else {
            return Err("未选中照片".to_owned());
        };
        let (primary_path, date_taken, gps_lat, gps_lon, matched, mut rec, existing) = {
            let Some(meta) = self.items.get(item_idx) else {
                return Err("未选中照片".to_owned());
            };
            if meta.subjects.is_empty() {
                let (name, synced, adv) = self.review_set_manual_species(cn, latin, sync_burst)?;
                let _ = name;
                return Ok((1, synced, adv));
            }
            let mut targets: Vec<u32> = subject_indices
                .iter()
                .copied()
                .filter(|&idx| meta.subjects.iter().any(|s| s.index == idx))
                .collect();
            targets.sort_unstable();
            targets.dedup();
            if targets.is_empty() {
                return Err("未匹配到可修改的主体".to_owned());
            }
            let rel = rel_path_for_capture(self.current_dir.as_deref(), &meta.primary_path);
            let existing = self
                .folder_db
                .as_ref()
                .and_then(|db| db.get_recognition(&rel).ok().flatten());
            let rec = Self::build_recognition_from_meta(meta, existing.clone());
            (
                meta.primary_path.clone(),
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
                targets,
                rec,
                existing,
            )
        };

        for &idx in &matched {
            let _ = rec.set_subject_manual_taxon(idx, taxon.clone());
        }
        rec.human_verified = true;
        rec.status = photo_domain::RecognitionStatus::Confirmed;

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        if let Some(db) = self.folder_db.as_ref() {
            db.upsert_recognition(&rel_path, &rec)
                .map_err(|e| format!("写入识别记录失败：{e}"))?;
        }
        if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_ref()) {
            let (folder_str, file_rel) =
                photo_engine::global_db::canonical_photo_key(dir, &rel_path);
            let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                &folder_str,
                &file_rel,
                &rec,
                date_taken.as_deref(),
                gps_lat,
                gps_lon,
                None,
                None,
            );
            let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
        }
        if let Some(meta) = self.items.get_mut(item_idx) {
            meta.enrich_with_recognition(&rec);
        }
        self.op_journal
            .record(vec![photo_engine::undo::UndoOp::Recognition {
                rel_path,
                before: existing,
                after: Some(rec),
            }]);

        let last_acted = matched.last().copied();
        if let Some(first) = matched.first().copied() {
            self.selected_subject_index = Some(first);
        }
        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_override(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let advanced = self.advance_after_review_action(item_idx, last_acted, advance_photo_if_done);
        let count = matched.len();
        let base_msg = if count == 1 {
            format!("已改为 {cn}")
        } else {
            format!("已将 {count} 只改为 {cn}")
        };
        let msg = if burst_synced > 0 {
            format!("{base_msg}（同步连拍 {burst_synced} 张）")
        } else {
            base_msg
        };
        self.set_status_message(msg);
        Ok((count, burst_synced, advanced))
    }

    /// 校核台：对指定的一组主体序号批量确认（单次落库 + 单条 `Ctrl+Z` 撤销记录）。
    pub fn review_confirm_subjects_with_options(
        &mut self,
        subject_indices: &[u32],
        sync_burst: bool,
        advance_photo_if_done: bool,
    ) -> (usize, usize, bool) {
        let Some(item_idx) = self.primary_selected_index() else {
            return (0, 0, false);
        };
        let (primary_path, date_taken, gps_lat, gps_lon, matched, mut rec, existing) = {
            let Some(meta) = self.items.get(item_idx) else {
                return (0, 0, false);
            };
            let mut targets: Vec<u32> = subject_indices
                .iter()
                .copied()
                .filter(|&idx| meta.subjects.iter().any(|s| s.index == idx && !s.verified))
                .collect();
            targets.sort_unstable();
            targets.dedup();
            if targets.is_empty() {
                return (0, 0, false);
            }
            let rel = rel_path_for_capture(self.current_dir.as_deref(), &meta.primary_path);
            let existing = self
                .folder_db
                .as_ref()
                .and_then(|db| db.get_recognition(&rel).ok().flatten());
            let rec = Self::build_recognition_from_meta(meta, existing.clone());
            (
                meta.primary_path.clone(),
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
                targets,
                rec,
                existing,
            )
        };

        for &idx in &matched {
            let _ = rec.set_subject_verified(idx, true);
        }
        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        if let Some(db) = self.folder_db.as_ref()
            && let Err(e) = db.upsert_recognition(&rel_path, &rec)
        {
            self.set_status_message(format!("写入识别记录失败：{e}"));
            return (0, 0, false);
        }
        if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_ref()) {
            let (folder_str, file_rel) =
                photo_engine::global_db::canonical_photo_key(dir, &rel_path);
            let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                &folder_str,
                &file_rel,
                &rec,
                date_taken.as_deref(),
                gps_lat,
                gps_lon,
                None,
                None,
            );
            let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
        }
        if let Some(meta) = self.items.get_mut(item_idx) {
            meta.enrich_with_recognition(&rec);
        }
        self.op_journal
            .record(vec![photo_engine::undo::UndoOp::Recognition {
                rel_path,
                before: existing,
                after: Some(rec),
            }]);

        let last_acted = matched.last().copied();
        let burst_synced = if sync_burst {
            self.sync_active_photo_species_to_burst_peers(
                photo_recognize::ManualBurstSyncOptions::manual_confirm(),
            )
        } else {
            0
        };
        self.subject_delete_confirm = None;
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let count = matched.len();
        let advanced = self.advance_after_review_action(item_idx, last_acted, advance_photo_if_done);
        let msg = if burst_synced > 0 {
            format!("已确认 {count} 只（同步连拍 {burst_synced} 张）")
        } else {
            format!("已确认 {count} 只")
        };
        self.set_status_message(msg);
        (count, burst_synced, advanced)
    }

    /// 校核台：对指定的一组主体序号批量删除误检框（降序移除避免下标移位，单条 `Ctrl+Z` 撤销记录）。
    pub fn review_delete_subjects_with_options(
        &mut self,
        subject_indices: &[u32],
        advance_photo_if_done: bool,
    ) -> (usize, bool) {
        let Some(item_idx) = self.primary_selected_index() else {
            return (0, false);
        };
        let (primary_path, date_taken, gps_lat, gps_lon, matched_desc, mut rec, existing) = {
            let Some(meta) = self.items.get(item_idx) else {
                return (0, false);
            };
            let mut targets: Vec<u32> = subject_indices
                .iter()
                .copied()
                .filter(|&idx| meta.subjects.iter().any(|s| s.index == idx))
                .collect();
            targets.sort_unstable_by(|a, b| b.cmp(a));
            targets.dedup();
            if targets.is_empty() {
                return (0, false);
            }
            let rel = rel_path_for_capture(self.current_dir.as_deref(), &meta.primary_path);
            let existing = self
                .folder_db
                .as_ref()
                .and_then(|db| db.get_recognition(&rel).ok().flatten());
            let rec = Self::build_recognition_from_meta(meta, existing.clone());
            (
                meta.primary_path.clone(),
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
                targets,
                rec,
                existing,
            )
        };

        let first_deleted = *matched_desc.last().unwrap_or(&0);
        let mut removed = 0usize;
        for &idx in &matched_desc {
            if rec.remove_subject(idx) {
                removed += 1;
            }
        }
        if removed == 0 {
            return (0, false);
        }

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        if let Some(db) = self.folder_db.as_ref()
            && let Err(e) = db.upsert_recognition(&rel_path, &rec)
        {
            self.set_status_message(format!("写入识别记录失败：{e}"));
            return (0, false);
        }
        if let (Some(gdb), Some(dir)) = (self.global_db.as_ref(), self.current_dir.as_ref()) {
            let (folder_str, file_rel) =
                photo_engine::global_db::canonical_photo_key(dir, &rel_path);
            let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                &folder_str,
                &file_rel,
                &rec,
                date_taken.as_deref(),
                gps_lat,
                gps_lon,
                None,
                None,
            );
            let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
        }
        if let Some(meta) = self.items.get_mut(item_idx) {
            meta.enrich_with_recognition(&rec);
        }
        self.op_journal
            .record(vec![photo_engine::undo::UndoOp::Recognition {
                rel_path,
                before: existing,
                after: Some(rec),
            }]);

        self.subject_delete_confirm = None;
        self.subject_crop_image = None;
        self.subject_crop_request = None;
        self.subject_cluster_crops.clear();
        self.subject_cluster_crop_request = None;
        self.ensure_valid_selected_subject_sync();
        self.bump_library_content_revision();
        self.recompute_pipeline();
        let advanced = self.advance_after_review_action(item_idx, None, advance_photo_if_done);
        let msg = if removed == 1 {
            format!("已删除主体 #{}（Ctrl+Z 可撤销）", first_deleted + 1)
        } else {
            format!("已删除 {removed} 个主体（Ctrl+Z 可撤销）")
        };
        self.set_status_message(msg);
        (removed, advanced)
    }

    /// 选中当前主选照片的指定主体序号（`None` 清除主体选中）。
    pub fn select_subject(&mut self, index: Option<u32>) -> bool {
        match index {
            None => {
                let changed = self.selected_subject_index.take().is_some()
                    || self.subject_delete_confirm.take().is_some();
                changed
            }
            Some(target) => {
                let exists = self
                    .primary_selected_meta()
                    .is_some_and(|meta| meta.subjects.iter().any(|s| s.index == target));
                if !exists {
                    return false;
                }
                self.selected_subject_index = Some(target);
                self.subject_delete_confirm = None;
                true
            }
        }
    }

    /// 立即删除当前主选照片的指定主体（重排序号、同步 `folder_db` / `global_db` 并登记 `UndoOp::Recognition`）。
    pub fn delete_subject(&mut self, subject_index: u32) -> bool {
        let Some(item_idx) = self.primary_selected_index() else {
            self.set_status_message("未选中照片");
            return false;
        };
        let Some(primary_path) = self.items.get(item_idx).and_then(|meta| {
            meta.subjects
                .iter()
                .any(|s| s.index == subject_index)
                .then(|| meta.primary_path.clone())
        }) else {
            self.set_status_message("删除失败：主体不存在");
            return false;
        };

        let rel_path = rel_path_for_capture(self.current_dir.as_deref(), &primary_path);
        let stored_rec = self
            .folder_db
            .as_ref()
            .and_then(|db| db.get_recognition(&rel_path).ok().flatten());

        if let Some(mut rec) = stored_rec {
            let before = rec.clone();
            if !rec.remove_subject(subject_index) {
                self.set_status_message("删除失败：主体不存在");
                return false;
            }
            if let Err(err) = self.persist_recognition_with_undo(item_idx, rel_path, before, rec) {
                self.set_status_message(err);
                return false;
            }
        } else if let Some(meta) = self.items.get_mut(item_idx) {
            meta.subjects.retain(|s| s.index != subject_index);
            for (i, subj) in meta.subjects.iter_mut().enumerate() {
                subj.index = i as u32;
            }
            if let Some(first) = meta.subjects.first() {
                let trimmed = first.display_name.trim();
                meta.taxon_name = (!trimmed.is_empty() && trimmed != "<未识别>")
                    .then(|| first.display_name.clone());
                meta.taxon_bbox = Some(first.bbox);
                meta.human_verified = meta
                    .subjects
                    .iter()
                    .any(|s| s.verified || s.source != photo_domain::SubjectSource::Auto);
            } else {
                meta.taxon_name = None;
                meta.taxon_bbox = None;
                meta.recognition_status = Some(photo_domain::RecognitionStatus::Unrecognized);
                meta.human_verified = false;
            }
        }

        self.subject_delete_confirm = None;
        self.subject_crop_image = None;
        self.subject_crop_request = None;
        self.subject_cluster_crops.clear();
        self.subject_cluster_crop_request = None;

        let next_sel = self.items.get(item_idx).and_then(|meta| {
            meta.subjects
                .iter()
                .find(|s| s.index == subject_index)
                .or_else(|| meta.subjects.last())
                .map(|s| s.index)
        });
        self.selected_subject_index = next_sel;
        if next_sel.is_none() {
            self.subject_cluster_species = None;
        }
        self.bump_library_content_revision();
        self.recompute_pipeline();
        self.set_status_message(format!("已删除主体 #{}", subject_index + 1));
        true
    }

    /// 校核台：逐级退出（取消删除确认 → 退出同种聚合 → 退出校核焦点）。
    pub fn review_exit(&mut self) {
        if self.subject_delete_confirm.is_some() {
            self.subject_delete_confirm = None;
            return;
        }
        if self.subject_cluster_species.is_some() {
            self.subject_cluster_species = None;
            self.subject_cluster_crops.clear();
            self.subject_cluster_crop_request = None;
            return;
        }
        if self.subject_review_focus {
            self.subject_review_focus = false;
            self.pending_focus_root = true;
        }
    }

    /// 校核台：在 `display_order` 中前后切图（优先定位含待复核主体的照片，无则回退相邻照片）。
    pub fn review_step_photo(&mut self, delta: isize) -> Option<usize> {
        if self.display_order.is_empty() {
            return None;
        }
        let target_idx = if let Some(cur_idx) = self.primary_selected_index() {
            if let Some(review_idx) = self.find_next_review_photo(cur_idx, delta, false) {
                review_idx
            } else {
                let next_pos = match self.display_order.iter().position(|&x| x == cur_idx) {
                    Some(pos) => (pos as isize + delta)
                        .clamp(0, self.display_order.len() as isize - 1)
                        as usize,
                    None => {
                        if delta < 0 {
                            self.display_order.len() - 1
                        } else {
                            0
                        }
                    }
                };
                self.display_order[next_pos]
            }
        } else if delta < 0 {
            *self.display_order.last()?
        } else {
            *self.display_order.first()?
        };
        self.select_single(target_idx);
        self.selected_subject_index = None;
        self.ensure_valid_selected_subject_sync();
        Some(target_idx)
    }

    pub fn copy_crop(&mut self) {
        self.crop_clipboard = Some(self.adjust.crop);
        self.set_status_message("已复制裁切参数");
    }

    /// 读取 `edit.preset` 插件绑定的只读调色预设
    pub fn plugin_adjust_presets(&self) -> Vec<photo_config::AdjustPreset> {
        photo_plugins::edit::preset::collect(&self.plugin_capabilities)
    }

    /// 清理当前已不存在的照片对应的预览状态
    pub fn prune_preview_if_absent(&mut self) {
        if let Some(path) = self.preview_image.as_ref().map(|(p, _)| p.clone())
            && !self.items.iter().any(|m| m.primary_path == path)
        {
            self.preview_image = None;
            self.preview_histogram = None;
            self.preview_base_histogram = None;
            self.preview_request = None;
        }
    }

    /// Ctrl+Z 的统一入口：带 `folder_db` + `global_db` 双库联动撤销（含回收站墓碑快照完整恢复），并同步刷新内存缓存
    pub fn undo_last_op(&mut self) -> Vec<photo_engine::undo::UndoOutcome> {
        let outcomes = self
            .op_journal
            .take()
            .undo_with_dbs(self.folder_db.as_ref(), self.global_db.as_ref());
        let mut refreshed_recognition = false;
        let mut refreshed_adjust = false;
        for outcome in &outcomes {
            if outcome.result.is_err() {
                continue;
            }
            match &outcome.op {
                photo_engine::undo::UndoOp::Adjust {
                    rel_path, before, ..
                } => {
                    let norm_target = rel_path.replace('\\', "/");
                    let item_idx = self.items.iter().position(|m| {
                        rel_path_for_capture(self.current_dir.as_deref(), &m.primary_path)
                            == norm_target
                    });
                    if let Some(idx) = item_idx
                        && let Some(meta) = self.items.get_mut(idx)
                    {
                        meta.has_adjustments = !before.is_neutral();
                        meta.has_crop = !before.crop.is_identity();
                        meta.crop_hash = if meta.has_crop {
                            before.crop.cache_hash()
                        } else {
                            0
                        };
                        if self.adjust_path.as_deref() == Some(meta.primary_path.as_str()) {
                            self.adjust = *before;
                            self.adjust_dirty = false;
                            self.adjust_before_change = None;
                            self.denoised_preview = None;
                            self.denoise_compare_original = false;
                        }
                    } else if let Some(ap) = self.adjust_path.as_deref()
                        && rel_path_for_capture(self.current_dir.as_deref(), ap) == norm_target
                    {
                        self.adjust = *before;
                        self.adjust_dirty = false;
                        self.adjust_before_change = None;
                        self.denoised_preview = None;
                        self.denoise_compare_original = false;
                    }
                    refreshed_adjust = true;
                }
                photo_engine::undo::UndoOp::Recognition {
                    rel_path, before, ..
                } => {
                    let norm_target = rel_path.replace('\\', "/");
                    let item_idx = self.items.iter().position(|m| {
                        rel_path_for_capture(self.current_dir.as_deref(), &m.primary_path)
                            == norm_target
                    });
                    let date_taken = item_idx
                        .and_then(|i| self.items.get(i))
                        .and_then(|m| m.date_taken.clone());
                    match before {
                        Some(rec) => {
                            if let Some(idx) = item_idx
                                && let Some(meta) = self.items.get_mut(idx)
                            {
                                meta.enrich_with_recognition(rec);
                            }
                            if let (Some(gdb), Some(dir)) =
                                (self.global_db.as_ref(), self.current_dir.as_ref())
                            {
                                let (folder_str, file_rel) =
                                    photo_engine::global_db::canonical_photo_key(dir, &norm_target);
                                let rows = photo_engine::global_db::SpeciesRow::from_recognition(
                                    &folder_str,
                                    &file_rel,
                                    rec,
                                    date_taken.as_deref(),
                                );
                                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
                            }
                        }
                        None => {
                            if let Some(idx) = item_idx
                                && let Some(meta) = self.items.get_mut(idx)
                            {
                                meta.taxon_name = None;
                                meta.taxon_bbox = None;
                                meta.recognition_status = None;
                                meta.human_verified = false;
                                meta.subjects.clear();
                            }
                            if let (Some(gdb), Some(dir)) =
                                (self.global_db.as_ref(), self.current_dir.as_ref())
                            {
                                let (folder_str, file_rel) =
                                    photo_engine::global_db::canonical_photo_key(dir, &norm_target);
                                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &[]);
                            }
                        }
                    }
                    refreshed_recognition = true;
                }
                _ => {}
            }
        }
        if refreshed_adjust {
            self.bump_library_content_revision();
        }
        if refreshed_recognition {
            self.subject_delete_confirm = None;
            self.ensure_valid_selected_subject_sync();
            self.bump_library_content_revision();
            self.recompute_pipeline();
        }
        outcomes
    }

    /// 单张改动的撤销快照
    pub fn note_adjust_before_change(&mut self) {
        if !self.adjust_dirty {
            self.adjust_before_change = Some(self.adjust);
        }
    }

    /// 同步当前 `adjust_path` 对应项的 `has_adjustments` 徽章状态。
    fn sync_active_item_adjust_flag(&mut self) {
        let Some(path) = self.adjust_path.as_deref() else {
            return;
        };
        let adjusted = !self.adjust.is_neutral();
        if let Some(meta) = self.items.iter_mut().find(|m| m.primary_path == path) {
            meta.has_adjustments = adjusted;
        }
    }

    /// 设置某个调整字段（量化 + 钳制 + 标记脏）
    pub fn apply_adjust_field(&mut self, field: AdjustField, raw: f32) {
        self.note_adjust_before_change();
        field.apply(&mut self.adjust, raw);
        self.adjust_dirty = true;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        self.sync_active_item_adjust_flag();
    }

    /// 按增量步进某个调整字段（量化 + 钳制 + 标记脏）
    pub fn step_adjust_field(&mut self, field: AdjustField, delta: f32) {
        self.sync_adjustments_to_primary();
        self.note_adjust_before_change();
        let next = field.slider_value(&self.adjust) + delta;
        field.apply(&mut self.adjust, next);
        self.adjust_dirty = true;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        self.sync_active_item_adjust_flag();
    }

    /// 重置某个调整字段
    pub fn reset_adjust_field(&mut self, field: AdjustField) {
        self.note_adjust_before_change();
        field.reset(&mut self.adjust);
        self.adjust_dirty = true;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        self.sync_active_item_adjust_flag();
    }

    /// 重置全部调整（保留裁切？按 photo-ui 口径恢复默认参数）
    pub fn reset_all_adjustments(&mut self) {
        self.note_adjust_before_change();
        self.adjust = AdjustParams::default();
        self.adjust_dirty = true;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        self.sync_active_item_adjust_flag();
    }

    /// 进入裁切模式草稿（由 pitta-app 传入初始裁切）
    pub fn enter_crop_draft(&mut self, draft: CropParams) {
        self.crop_mode = true;
        self.crop_draft = draft;
        self.crop_session_origin = draft;
        self.crop_rotate_base = None;
    }

    /// 提交裁切草稿到调整参数（返回是否变化）
    pub fn commit_crop_draft(&mut self) -> bool {
        let changed = self.adjust.crop != self.crop_draft;
        if changed {
            self.adjust.crop = self.crop_draft;
            self.adjust_dirty = true;
        }
        self.crop_mode = false;
        self.crop_rotate_base = None;
        changed
    }

    /// 提交裁切（无 GPUI：同步参数、落库、更新元数据与撤销日志；返回需由 pitta-app 刷新缩略图的项）
    pub fn commit_crop_sync(&mut self) -> Option<(String, photo_domain::SourceFile, CropParams)> {
        if !self.crop_mode {
            return None;
        }
        self.crop_mode = false;
        self.crop_drag = CropDragState::None;
        self.crop_hover = None;
        self.crop_rotate_base = None;
        self.crop_straighten_tool = false;
        self.crop_canvas_pending = None;
        self.crop_canvas_geom_key = None;

        let final_crop = self.crop_draft.sanitized();
        if final_crop == self.crop_session_origin {
            return None;
        }
        let before = self.adjust;
        let next = self.adjust.with_crop(final_crop);
        self.adjust = next;
        self.crop_draft = final_crop;
        self.crop_session_origin = final_crop;
        self.adjust_dirty = false;
        self.adjust_before_change = None;

        let path = self.adjust_path.clone()?;
        persist_adjustments(self, &path, &next);

        if let Some(dir) = self.current_dir.as_ref()
            && let Some(rel) = pitta_model::adjust::rel_path_of(dir, std::path::Path::new(&path))
            && before != next
        {
            self.op_journal
                .record(vec![photo_engine::undo::UndoOp::Adjust {
                    rel_path: rel,
                    before,
                    after: next,
                }]);
        }

        let cropped = !final_crop.is_identity();
        let crop_hash = if cropped { final_crop.cache_hash() } else { 0 };
        if crop_hash == 0 {
            self.cropped_thumbs.remove(&path);
        }
        let mut source = None;
        if let Some(meta) = self.items.iter_mut().find(|m| m.primary_path == path) {
            meta.has_adjustments = !next.is_neutral();
            meta.has_crop = cropped;
            meta.crop_hash = crop_hash;
            source = pitta_imaging::source_file_of(meta);
        }
        source.map(|s| (path, s, final_crop))
    }

    /// 取消裁切模式并还原会话前裁切
    pub fn cancel_crop_draft(&mut self) {
        self.crop_mode = false;
        self.crop_draft = self.crop_session_origin;
        self.crop_rotate_base = None;
    }

    // ── 插件能力查询（只读，基于 plugin_capabilities）──

    /// 指定路径的个人新种/保护高亮
    pub fn highlight_for(&self, primary_path: &str) -> Option<&CaptureHighlight> {
        self.capture_highlights.get(primary_path)
    }

    /// 某个快捷视图是否是当前生效的筛选状态
    pub fn is_smart_view_active(&self, view: &pitta_model::workspace::SmartViewId) -> bool {
        match view {
            SmartViewId::All => {
                self.criteria.flag_filter.is_none()
                    && !self.criteria.unflagged_filter
                    && !self.criteria.bif_only
                    && !self.criteria.lifer_only
                    && !self.criteria.protected_only
                    && self.criteria.recognition_filter == photo_domain::RecognitionFilter::All
                    && self.criteria.media_kind.is_none()
                    && self.criteria.tag_filter.is_empty()
            }
            SmartViewId::Pick => self.criteria.flag_filter == Some(photo_domain::Flag::Pick),
            SmartViewId::Lifer => self.criteria.lifer_only,
            SmartViewId::Protected => self.criteria.protected_only,
            SmartViewId::BirdsInFlight => {
                self.criteria.bif_only
                    || (self.criteria.tag_filter.len() == 1
                        && self.criteria.tag_filter[0] == photo_domain::TAG_KEY_IN_FLIGHT)
            }
            SmartViewId::Media(kind) => self.criteria.media_kind == Some(*kind),
            SmartViewId::PluginFilter {
                plugin_id,
                filter_id,
            } => match self.plugin_smart_filter_spec(plugin_id, filter_id) {
                Some(PluginSmartFilterSpec::Tag(target)) => {
                    self.criteria.tag_filter.len() == 1 && self.criteria.tag_filter[0] == target
                }
                Some(PluginSmartFilterSpec::Predicate(pred)) => match pred.trim() {
                    "recognition_status:needs_review" => {
                        self.criteria.recognition_filter
                            == photo_domain::RecognitionFilter::NeedsReviewSubject
                    }
                    "recognition_status:unrecognized" => {
                        self.criteria.recognition_filter
                            == photo_domain::RecognitionFilter::NotRecognized
                    }
                    "recognition_status:recognized" => {
                        self.criteria.recognition_filter
                            == photo_domain::RecognitionFilter::Confirmed
                    }
                    "lifer" => self.criteria.lifer_only,
                    "protected" => self.criteria.protected_only,
                    _ => false,
                },
                _ => false,
            },
        }
    }

    /// 解析插件智能筛选定义（标签 / 谓词 / 进程槽位）
    fn plugin_smart_filter_spec(
        &self,
        plugin_id: &str,
        filter_id: &str,
    ) -> Option<PluginSmartFilterSpec> {
        let caps = &self.plugin_capabilities;
        let b = caps
            .bindings_for(photo_plugin::ExtensionPointId::UiSmartFilter)
            .into_iter()
            .find(|b| {
                b.plugin_id == plugin_id
                    && b.decl
                        .get_str("filter_id")
                        .or_else(|| b.decl.get_str("slot_id"))
                        .unwrap_or(&b.plugin_id)
                        == filter_id
            })?;
        if let Some(tag) = b
            .decl
            .get_str("tag_key")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                b.decl
                    .get_str("keyword")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        {
            return Some(PluginSmartFilterSpec::Tag(tag.to_string()));
        }
        if let Some(pred) = b.decl.predicate() {
            return Some(PluginSmartFilterSpec::Predicate(pred.to_string()));
        }
        if b.decl.driver.as_deref() == Some("process") {
            let slot_id = b
                .decl
                .get_str("slot_id")
                .or_else(|| b.decl.get_str("filter_id"))
                .unwrap_or(&b.plugin_id)
                .to_string();
            return Some(PluginSmartFilterSpec::ProcessSlot { slot_id });
        }
        None
    }

    /// 插件智能筛选绑定的标签键
    pub fn plugin_smart_filter_tag(&self, plugin_id: &str, filter_id: &str) -> Option<String> {
        match self.plugin_smart_filter_spec(plugin_id, filter_id) {
            Some(PluginSmartFilterSpec::Tag(tag)) => Some(tag),
            _ => None,
        }
    }

    /// 是否存在尚未落盘的插件设置
    pub fn has_dirty_plugin_settings(&self) -> bool {
        photo_plugin::has_dirty_settings()
    }

    /// 读取插件布尔设置
    pub fn plugin_setting_bool(&self, plugin_id: &str, key: &str, default: bool) -> bool {
        self.app_config
            .plugins
            .settings
            .get(plugin_id)
            .and_then(|t| t.get(key))
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    /// 读取插件浮点设置
    pub fn plugin_setting_f32(&self, plugin_id: &str, key: &str, default: f32) -> f32 {
        self.app_config
            .plugins
            .settings
            .get(plugin_id)
            .and_then(|t| t.get(key))
            .and_then(|v| {
                v.as_float()
                    .map(|f| f as f32)
                    .or_else(|| v.as_integer().map(|i| i as f32))
            })
            .unwrap_or(default)
    }

    /// 导出模板占位符字典
    pub fn export_template_tokens(&self) -> std::collections::BTreeMap<String, String> {
        photo_plugins::export::naming_token::collect_tokens(&self.plugin_capabilities)
    }

    /// 是否启用了某扩展点
    pub fn has_extension_point(&self, point: photo_plugin::ExtensionPointId) -> bool {
        self.plugin_capabilities.has_point(point)
    }

    /// 是否启用了某扩展点的某个键值绑定
    pub fn has_extension_binding(
        &self,
        point: photo_plugin::ExtensionPointId,
        key: &str,
        value: &str,
    ) -> bool {
        self.plugin_capabilities.has_binding_with(point, key, value)
    }

    /// 是否启用了某扩展点的某个驱动
    pub fn has_extension_driver(
        &self,
        point: photo_plugin::ExtensionPointId,
        driver: &str,
    ) -> bool {
        self.plugin_capabilities.has_driver(point, driver)
    }

    /// 查找提供指定命令的插件动作
    pub fn find_action_provider(&self, command: &str) -> Option<(String, String)> {
        self.plugin_capabilities
            .actions
            .iter()
            .filter(|a| {
                a.decl.command.as_deref() == Some(command)
                    && self.evaluate_visible_when(a.decl.visible_when.as_deref(), false)
            })
            .min_by(|a, b| a.plugin_id.cmp(&b.plugin_id))
            .map(|a| (a.plugin_id.clone(), a.decl.id.clone()))
    }

    // ── 旧修订号字段（S2 改为 StateStore 的域修订号；保留方法仅为兼容）──
    pub fn bump_library_content_revision(&mut self) {
        self.library_content_revision = self.library_content_revision.wrapping_add(1);
    }

    pub fn bump_lifer_revision(&mut self) {
        self.lifer_revision = self.lifer_revision.wrapping_add(1);
    }
}

/// 按目标向量维度安全过滤 `PhotoEmbedding`：全部维度吻合且有效时零拷贝借用；存在跨模型混合维度
/// （如 BioCLIP 1024-D 与 SigLIP2 768-D 并存）或异常空向量时自动剔除不匹配项，杜绝维度不齐异常。
fn filter_embeddings_by_dim(
    embeddings: &HashMap<String, PhotoEmbedding>,
    expected_dim: Option<usize>,
) -> std::borrow::Cow<'_, HashMap<String, PhotoEmbedding>> {
    let matches_dim = |emb: &PhotoEmbedding| -> bool {
        emb.is_valid() && expected_dim.is_none_or(|d| d > 0 && emb.vector.len() == d)
    };
    if embeddings.values().all(matches_dim) {
        return std::borrow::Cow::Borrowed(embeddings);
    }
    let filtered = embeddings
        .iter()
        .filter(|(_, emb)| matches_dim(emb))
        .map(|(k, emb)| (k.clone(), emb.clone()))
        .collect();
    std::borrow::Cow::Owned(filtered)
}

/// 协调「数据库精确文字检索（鸟种/文件名/器材/关键词）」与「SigLIP 2 全画幅场景语义检索」：
///
/// 1. 若用户输入的全部自由词均已命中数据库元数据（如搜已校核入库的鸟种名「白鹭」或文件名），
///    且未夹带视觉意图词，则直接保留精确数据库命中，不混入 SigLIP 2 泛语义结果，杜绝串种。
/// 2. 若输入为「物种名 + 场景词」混合查询（如「白鹭 岸边」），先用命中的数据库元数据词锁定候选范围，
///    再在限定子集内跑 SigLIP 2 场景语义召回与排序。
/// 3. 若输入为纯场景/姿态描述（含「岸边」「飞鸟」及命中内置词典的「飞版」「水面」「倒影」「逆光」），
///    则调用自适应阈值的 `supplement_siglip2_vlm_hits` 补充全画幅语义召回。
fn maybe_supplement_siglip2_vlm_hits(
    items: &[CaptureMeta],
    rel_paths: &[String],
    embeddings: &HashMap<String, PhotoEmbedding>,
    parsed: &photo_engine::semantic_search::ParsedSemanticQuery,
    query_vec: &[f32],
    hits: &mut Vec<SemanticMatch>,
) -> bool {
    if query_vec.is_empty() || items.len() != rel_paths.len() {
        return false;
    }

    // 区分哪些自由词项命中了目录数据库元数据（物种名/拉丁名/关键词/器材/文件名）。
    let mut matched_meta_terms: Vec<&str> = Vec::new();
    let mut unmatched_terms: Vec<&str> = Vec::new();
    for term in &parsed.text_terms {
        let any_meta_hit = items
            .iter()
            .any(|meta| photo_engine::semantic_search::matches_metadata_term(meta, term));
        if any_meta_hit {
            matched_meta_terms.push(term.as_str());
        } else {
            unmatched_terms.push(term.as_str());
        }
    }

    // 纯数据库文字精确检索（例如搜「白鹭」「P1095454」）：全部自由词都命中了库内字段且无视觉意图词，
    // 已有精确命中时严禁被开放语义结果掺杂。
    if !matched_meta_terms.is_empty()
        && unmatched_terms.is_empty()
        && parsed.intents.is_empty()
        && !hits.is_empty()
    {
        return false;
    }

    // 若存在已命中数据库元数据的限定词（如「白鹭 岸边」或「白鹭 飞版」），将语义召回限定在该物种/元数据子集内。
    let allowed_mask: Option<Vec<bool>> = if !matched_meta_terms.is_empty() {
        Some(
            items
                .iter()
                .map(|meta| {
                    matched_meta_terms
                        .iter()
                        .all(|t| photo_engine::semantic_search::matches_metadata_term(meta, t))
                })
                .collect(),
        )
    } else {
        None
    };

    supplement_siglip2_vlm_hits(
        items,
        rel_paths,
        embeddings,
        query_vec,
        allowed_mask.as_deref(),
        hits,
    )
}

/// SigLIP 2（Sigmoid Loss）的跨模态正相关余弦分布随中英文与场景词水位波动（常见于 `0.074..0.13`），
/// 不可使用单一高硬阈值一刀切。此处基于当前候选池的余弦统计分布（`mean`、`std`、`max`）执行自适应召回：
/// - 峰值底线 `SIGLIP2_PEAK_MIN = 0.080` 拦截与整目录完全无关的查询（如搜键盘/汽车/披萨）；
/// - 边缘峰值（`< 0.095`）额外要求显著区分度（`z_max >= 1.85` 或 `max - mean >= 0.011`）防噪声误凑；
/// - 命中门槛取 `max(0.074, mean + 1.0 * std, max - 0.024)`，按相对分 + 绝对置信度单调映射展示百分比。
fn supplement_siglip2_vlm_hits(
    items: &[CaptureMeta],
    rel_paths: &[String],
    embeddings: &HashMap<String, PhotoEmbedding>,
    query_vec: &[f32],
    allowed_mask: Option<&[bool]>,
    hits: &mut Vec<SemanticMatch>,
) -> bool {
    const SIGLIP2_PEAK_MIN: f32 = 0.080;
    const SIGLIP2_STRONG_PEAK: f32 = 0.095;
    const SIGLIP2_ABS_FLOOR: f32 = 0.074;
    const SIGLIP2_SMALL_POOL_COS_MIN: f32 = 0.085;
    const SIGLIP2_MIN_SPREAD: f32 = 0.011;
    const SIGLIP2_MIN_ZMAX: f32 = 1.85;
    const SIGLIP2_REL_Z_MULT: f32 = 1.0;
    const SIGLIP2_MAX_DROP_FROM_PEAK: f32 = 0.024;

    if query_vec.is_empty() || items.len() != rel_paths.len() {
        return false;
    }

    let mut scored: Vec<(usize, String, f32)> = Vec::new();
    for (idx, rel) in rel_paths.iter().enumerate() {
        if let Some(mask) = allowed_mask
            && !mask.get(idx).copied().unwrap_or(false)
        {
            continue;
        }
        let rel_norm = rel.replace('\\', "/");
        let Some(emb) = embeddings.get(&rel_norm).or_else(|| embeddings.get(rel)) else {
            continue;
        };
        if emb.model != "siglip2-base-p16-224" || emb.vector.len() != query_vec.len() {
            continue;
        }
        let Some(cos) = photo_domain::cosine_similarity(query_vec, &emb.vector) else {
            continue;
        };
        if cos.is_finite() {
            scored.push((idx, rel_norm, cos));
        }
    }
    if scored.is_empty() {
        return false;
    }

    let max_cos = scored
        .iter()
        .map(|(_, _, c)| *c)
        .fold(f32::NEG_INFINITY, f32::max);
    if max_cos < SIGLIP2_PEAK_MIN {
        return false;
    }

    let threshold = if scored.len() < 4 {
        SIGLIP2_SMALL_POOL_COS_MIN
    } else {
        let n = scored.len() as f32;
        let mean = scored.iter().map(|(_, _, c)| *c).sum::<f32>() / n;
        let var = scored
            .iter()
            .map(|(_, _, c)| {
                let d = *c - mean;
                d * d
            })
            .sum::<f32>()
            / n;
        let std = var.sqrt();
        let spread = max_cos - mean;
        let z_max = if std > 1e-6 { spread / std } else { 0.0 };
        if max_cos < SIGLIP2_STRONG_PEAK && z_max < SIGLIP2_MIN_ZMAX && spread < SIGLIP2_MIN_SPREAD
        {
            return false;
        }
        SIGLIP2_ABS_FLOOR
            .max(mean + SIGLIP2_REL_Z_MULT * std)
            .max(max_cos - SIGLIP2_MAX_DROP_FROM_PEAK)
            .min(max_cos)
    };

    let mut existing_by_idx: HashMap<usize, usize> = hits
        .iter()
        .enumerate()
        .map(|(pos, h)| (h.index, pos))
        .collect();
    let mut changed = false;
    let span = (max_cos - threshold).max(0.015);

    for (idx, rel_norm, cos) in scored {
        if cos < threshold {
            continue;
        }
        let rel_pos = ((cos - threshold) / span).clamp(0.0, 1.0);
        let abs_conf = ((cos - 0.065) / 0.075).clamp(0.0, 1.0);
        let vlm_score = (0.42 + 0.36 * rel_pos + 0.20 * abs_conf).clamp(0.35, 0.98);
        let pct_label = format!("语义 {:.0}%", (vlm_score * 100.0).round());

        if let Some(&pos) = existing_by_idx.get(&idx) {
            let entry = &mut hits[pos];
            if vlm_score > entry.score {
                entry.score = vlm_score;
                changed = true;
            }
            entry.visual_similarity =
                Some(entry.visual_similarity.map_or(cos, |prev| prev.max(cos)));
            if !entry.reasons.iter().any(|r| r.starts_with("语义")) {
                entry.reasons.push(pct_label);
            }
        } else {
            existing_by_idx.insert(idx, hits.len());
            hits.push(SemanticMatch {
                index: idx,
                rel_path: rel_norm,
                score: vlm_score,
                visual_similarity: Some(cos),
                reasons: vec![pct_label],
                is_reference: false,
            });
            changed = true;
        }
    }

    if changed {
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| {
                    let qa = items[a.index].quality_score.unwrap_or(-1.0);
                    let qb = items[b.index].quality_score.unwrap_or(-1.0);
                    qb.total_cmp(&qa)
                })
                .then_with(|| a.index.cmp(&b.index))
        });
    }
    changed
}

/// 从 `folder_db` 读取调整参数（优先相对路径键，兼容旧绝对路径回退）。
fn load_adjustments_for_path(
    db: Option<&FolderDb>,
    current_dir: Option<&std::path::Path>,
    path: &str,
) -> Option<AdjustParams> {
    let db = db?;
    let rel = rel_path_for_capture(current_dir, path);
    if let Some(hit) = db.get_adjustments(&rel).ok().flatten() {
        return Some(hit);
    }
    if rel != path {
        return db.get_adjustments(path).ok().flatten();
    }
    None
}

/// 把调整参数写回 folder_db（统一相对路径键；纯同步；失败记日志）。
fn persist_adjustments(state: &mut State, path: &str, params: &AdjustParams) {
    let Some(db) = state.folder_db.as_ref() else {
        return;
    };
    let rel = rel_path_for_capture(state.current_dir.as_deref(), path);
    match db.put_adjustments(&rel, params) {
        Ok(_) => {}
        Err(e) => tracing::warn!("写入调整参数失败 {rel}: {e}"),
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel_all_preview_loads();
        self.embed_extract_cancel.store(true, Ordering::Relaxed);
        for job in &self.active_plugin_jobs {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.flush_adjustments();
    }
}

#[cfg(test)]
mod recognition_region_tests {
    use super::*;
    use crate::{Command, StateStore};

    #[test]
    fn test_with_config_and_set_setting_normalize_short_province_names() {
        let mut cfg = AppConfig::default();
        cfg.recognition_country = "CN".into();
        cfg.recognition_region = "江西".into();

        let state = State::with_config(cfg, None, 0, PluginsDialogState::default());
        assert_eq!(state.app_config.recognition_region, "江西省");
        assert_eq!(state.effective_recognition_region(), "江西省");

        let mut national_cfg = AppConfig::default();
        national_cfg.recognition_region = "全国".into();
        let national_state =
            State::with_config(national_cfg, None, 0, PluginsDialogState::default());
        assert_eq!(national_state.app_config.recognition_region, "");
        assert_eq!(national_state.effective_recognition_region(), "");

        let dir = tempfile::TempDir::new().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let mut st =
            State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default());
        st.config_path_override = Some(cfg_path.clone());
        st.persist_config = true;

        let store = StateStore::new(st);
        for (raw, expected, expected_msg_suffix) in [
            ("江西", "江西省", "江西省"),
            ("内蒙", "内蒙古自治区", "内蒙古自治区"),
            ("广西", "广西壮族自治区", "广西壮族自治区"),
            ("新疆", "新疆维吾尔自治区", "新疆维吾尔自治区"),
            ("台湾", "台湾省", "台湾省"),
            ("全国", "", "全国"),
        ] {
            let applied = store.apply_command(Command::SetSetting {
                key: "recognition_region".into(),
                value: raw.into(),
            });
            assert!(
                applied.notices.iter().any(|n| matches!(
                    n,
                    crate::Notice::Status { text } if text.ends_with(expected_msg_suffix)
                )),
                "unexpected notices for {raw}: {:?}",
                applied.notices
            );
            store.read(|s| {
                assert_eq!(s.app_config.recognition_region, expected);
                assert_eq!(s.effective_recognition_region(), expected);
            });
            let persisted = photo_config::load_config(&cfg_path).unwrap();
            assert_eq!(persisted.recognition_region, expected);
        }
    }

    #[test]
    fn test_mixed_768_and_1024_embeddings_dimension_safety_and_siglip2_vlm_recall() {
        let mut st = State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default());
        let dir = PathBuf::from("/tmp/pitta_dim_test");
        st.current_dir = Some(dir);

        let make_item = |name: &str| -> CaptureMeta {
            let mut m = CaptureMeta::default();
            m.base_name = name.trim_end_matches(".jpg").to_owned();
            m.primary_path = format!("/tmp/pitta_dim_test/{name}");
            m.primary_format = "JPEG".to_owned();
            m
        };
        st.items = vec![
            make_item("beach_plover.jpg"),
            make_item("forest_tit_bioclip1024.jpg"),
            make_item("reed_warbler.jpg"),
        ];

        // 1. beach_plover: 768-D SigLIP 2 向量（与 "海边" 查询向量余弦 ~ 0.18）
        let mut v_beach = vec![0.0f32; 768];
        v_beach[0] = 0.18;
        v_beach[1] = (1.0f32 - 0.18f32 * 0.18f32).sqrt();
        st.photo_embeddings.insert(
            "beach_plover.jpg".into(),
            PhotoEmbedding {
                model: "siglip2-base-p16-224".into(),
                dim: 768,
                vector: v_beach.clone(),
                full_frame_vector: None,
                bbox: None,
                bif_margin: Some(0.05),
                computed_at: "2026-12-26T00:00:00Z".into(),
            },
        );

        // 2. forest_tit: 旧 1024-D BioCLIP 向量（混在同一目录缓存中，不得引发 panic 或误匹配）
        let mut v_bioclip = vec![0.0f32; 1024];
        v_bioclip[0] = 1.0;
        st.photo_embeddings.insert(
            "forest_tit_bioclip1024.jpg".into(),
            PhotoEmbedding {
                model: "bioclip-2.5-vit-h-14".into(),
                dim: 1024,
                vector: v_bioclip,
                full_frame_vector: None,
                bbox: None,
                bif_margin: Some(-0.06),
                computed_at: "2026-12-26T00:00:00Z".into(),
            },
        );

        // 3. reed_warbler: 768-D SigLIP 2 向量（与 "海边" 余弦 0.02，低分淘汰）
        let mut v_reed = vec![0.0f32; 768];
        v_reed[0] = 0.02;
        v_reed[2] = (1.0f32 - 0.02f32 * 0.02f32).sqrt();
        st.photo_embeddings.insert(
            "reed_warbler.jpg".into(),
            PhotoEmbedding {
                model: "siglip2-base-p16-224".into(),
                dim: 768,
                vector: v_reed,
                full_frame_vector: None,
                bbox: None,
                bif_margin: Some(-0.03),
                computed_at: "2026-12-26T00:00:00Z".into(),
            },
        );

        // A. 768-D 自然语言查询 "海边"：仅召回 beach_plover(0)，1024-D 与低余弦 768-D 安全忽略
        let mut q_seaside = vec![0.0f32; 768];
        q_seaside[0] = 1.0;
        st.criteria.search_query = "海边".into();
        st.semantic_text_query_vec = Some(("海边".into(), q_seaside));
        st.recompute_pipeline();
        assert_eq!(st.display_order, vec![0]);

        // B. 以图搜图（768-D 参考图找相似）：安全跳过 1024-D，不崩溃
        st.criteria.search_query.clear();
        st.semantic_text_query_vec = None;
        st.similarity_target = Some(SimilarityTarget {
            primary_path: "/tmp/pitta_dim_test/beach_plover.jpg".into(),
            rel_path: "beach_plover.jpg".into(),
            display_name: "beach_plover".into(),
            reference_vector: v_beach,
            reference_full_frame: None,
            threshold: 0.01,
        });
        st.recompute_pipeline();
        assert!(!st.display_order.contains(&1), "1024-D vector must be ignored for 768-D similarity");
    }

    #[test]
    fn test_siglip2_adaptive_threshold_metadata_priority_and_intent_integration() {
        let mut st = State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default());
        let dir = PathBuf::from("/tmp/pitta_siglip2_adaptive");
        st.current_dir = Some(dir);

        let make_emb = |cos_dim0: f32, cos_dim1: f32| -> PhotoEmbedding {
            let mut v = vec![0.0f32; 768];
            v[0] = cos_dim0;
            v[1] = cos_dim1;
            let rem = (1.0 - cos_dim0 * cos_dim0 - cos_dim1 * cos_dim1).max(0.0).sqrt();
            v[2] = rem;
            PhotoEmbedding {
                model: "siglip2-base-p16-224".into(),
                dim: 768,
                vector: v,
                full_frame_vector: None,
                bbox: None,
                bif_margin: None,
                computed_at: "2026-12-27T00:00:00Z".into(),
            }
        };

        // 构造 8 张照片：2 张白鹭（0 在岸边 0.092，1 停枝 0.070），6 张其他鸟（2 在岸边 0.090，其余 0.068..0.074）
        let specs = [
            ("egret_shore.jpg", Some("小白鹭"), 0.092_f32, 0.065_f32),
            ("egret_tree.jpg", Some("小白鹭"), 0.070_f32, 0.068_f32),
            ("plover_shore.jpg", Some("环颈鸻"), 0.090_f32, 0.066_f32),
            ("tit_1.jpg", Some("大山雀"), 0.072_f32, 0.070_f32),
            ("tit_2.jpg", Some("大山雀"), 0.071_f32, 0.062_f32),
            ("tit_3.jpg", Some("大山雀"), 0.069_f32, 0.058_f32),
            ("tit_4.jpg", Some("大山雀"), 0.073_f32, 0.060_f32),
            ("tit_5.jpg", Some("大山雀"), 0.068_f32, 0.061_f32),
        ];
        for (name, species, c_shore, c_keyboard) in specs {
            let mut m = CaptureMeta::default();
            m.base_name = name.trim_end_matches(".jpg").to_owned();
            m.primary_path = format!("/tmp/pitta_siglip2_adaptive/{name}");
            m.primary_format = "JPEG".to_owned();
            m.taxon_name = species.map(str::to_owned);
            st.items.push(m);
            st.photo_embeddings
                .insert(name.to_owned(), make_emb(c_shore, c_keyboard));
        }

        let mut q_dim0 = vec![0.0f32; 768];
        q_dim0[0] = 1.0;
        let mut q_dim1 = vec![0.0f32; 768];
        q_dim1[1] = 1.0;

        // 1. 纯场景词「岸边」：峰值 0.092（低于旧硬阈值 0.11），自适应阈值精准召回 0 和 2
        st.criteria.search_query = "岸边".into();
        st.semantic_text_query_vec = Some(("岸边".into(), q_dim0.clone()));
        st.recompute_pipeline();
        assert_eq!(st.display_order, vec![0, 2]);

        // 2. 无关词「键盘」：峰值 0.070 < 0.080，拦截 0 误召回
        st.criteria.search_query = "键盘".into();
        st.semantic_text_query_vec = Some(("键盘".into(), q_dim1));
        st.recompute_pipeline();
        assert!(st.display_order.is_empty(), "irrelevant query must return 0 hits");

        // 3. 数据库已入库鸟种「小白鹭」：严格只返回库内精确命中的 0、1，绝不把高余弦的 2(环颈鸻) 混进来
        st.criteria.search_query = "小白鹭".into();
        st.semantic_text_query_vec = Some(("小白鹭".into(), q_dim0.clone()));
        st.recompute_pipeline();
        assert_eq!(st.display_order, vec![0, 1]);

        // 4. 混合查询「小白鹭 岸边」：将 SigLIP 2 语义召回限定在「小白鹭」子集内，仅返回 0
        st.criteria.search_query = "小白鹭 岸边".into();
        st.semantic_text_query_vec = Some(("小白鹭 岸边".into(), q_dim0.clone()));
        st.recompute_pipeline();
        assert_eq!(st.display_order, vec![0]);

        // 5. 命中内置意图词「水面」：不再跳过 SigLIP 2 补充召回，正常召回 0 与 2
        st.criteria.search_query = "水面".into();
        st.semantic_text_query_vec = Some(("水面".into(), q_dim0));
        st.recompute_pipeline();
        assert!(
            st.display_order.contains(&0) && st.display_order.contains(&2),
            "intent query should include SigLIP 2 adaptive hits, got {:?}",
            st.display_order
        );
    }

    #[test]
    fn test_open_directory_with_options_preserves_recent_dirs_when_record_recent_false() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        let dir_bird = tmp.path().join("Bird");
        let dir_sub = dir_bird.join("2026-12-12");
        let dir_other = tmp.path().join("Other");
        std::fs::create_dir_all(&dir_sub).unwrap();
        std::fs::create_dir_all(&dir_other).unwrap();

        let mut st =
            State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default());
        st.config_path_override = Some(cfg_path.clone());
        st.persist_config = true;

        st.open_directory(dir_other.clone());
        st.open_directory(dir_bird.clone());
        assert_eq!(st.recent_dirs, vec![dir_bird.clone(), dir_other.clone()]);

        // 打开子目录但 record_recent = false：更新 current_dir、dir_history 与 last_directory，不触碰 recent_dirs
        st.open_directory_with_options(dir_sub.clone(), true, false);
        assert_eq!(st.current_dir, Some(dir_sub.clone()));
        assert_eq!(st.dir_history.last(), Some(&dir_bird));
        assert_eq!(st.recent_dirs, vec![dir_bird.clone(), dir_other.clone()]);
        assert_eq!(
            st.app_config.recent_directories,
            vec![
                dir_bird.to_string_lossy().to_string(),
                dir_other.to_string_lossy().to_string()
            ]
        );
        assert_eq!(
            st.app_config.last_directory,
            Some(dir_sub.to_string_lossy().to_string())
        );

        // 点击已有最近目录但 record_recent = false：原顺序保持 [Bird, Other]，不置顶重排
        st.open_directory_with_options(dir_other.clone(), true, false);
        assert_eq!(st.current_dir, Some(dir_other.clone()));
        assert_eq!(st.recent_dirs, vec![dir_bird.clone(), dir_other.clone()]);

        let persisted = photo_config::load_config(&cfg_path).unwrap();
        assert_eq!(
            persisted.recent_directories,
            vec![
                dir_bird.to_string_lossy().to_string(),
                dir_other.to_string_lossy().to_string()
            ]
        );
        assert_eq!(
            persisted.last_directory,
            Some(dir_other.to_string_lossy().to_string())
        );
    }

    #[test]
    fn test_set_setting_recognition_classifier_model_persists_and_syncs_legacy_mode() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.toml");

        let mut st =
            State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default());
        st.config_path_override = Some(cfg_path.clone());
        st.persist_config = true;

        // 1. Select BirdTrace by plugin ID
        let (ok, _) = st.set_setting("recognition_classifier_model", "pitta.classifier.birdtrace");
        assert!(ok);
        assert_eq!(
            st.app_config.recognition_classifier_model,
            "pitta.classifier.birdtrace"
        );
        assert_eq!(
            st.app_config.recognition_classifier_mode,
            photo_config::RecognitionClassifierMode::BirdTraceOnly
        );
        assert_eq!(
            st.app_config.effective_classifier_model(),
            "pitta.classifier.birdtrace"
        );

        // 2. Select 3rd-party classifier model ID
        let (ok, _) = st.set_setting(
            "recognition_classifier_model",
            "  org.example.butterfly-classifier  ",
        );
        assert!(ok);
        assert_eq!(
            st.app_config.recognition_classifier_model,
            "org.example.butterfly-classifier"
        );
        assert_eq!(
            st.app_config.recognition_classifier_mode,
            photo_config::RecognitionClassifierMode::Auto
        );
        assert_eq!(
            st.app_config.effective_classifier_model(),
            "org.example.butterfly-classifier"
        );
        let disk = photo_config::load_config(&cfg_path).unwrap();
        assert_eq!(
            disk.effective_classifier_model(),
            "org.example.butterfly-classifier"
        );

        // 3. Empty string normalizes back to "auto"
        let (ok, _) = st.set_setting("recognition_classifier_model", "   ");
        assert!(ok);
        assert_eq!(st.app_config.recognition_classifier_model, "auto");
        assert_eq!(st.app_config.effective_classifier_model(), "auto");

        // 4. Legacy recognition_classifier_mode keeps recognition_classifier_model in sync
        let (ok, _) = st.set_setting("recognition_classifier_mode", "all_species");
        assert!(ok);
        assert_eq!(
            st.app_config.recognition_classifier_model,
            "pitta.classifier.bioclip25"
        );
        assert_eq!(
            st.app_config.effective_classifier_model(),
            "pitta.classifier.bioclip25"
        );
    }
}
