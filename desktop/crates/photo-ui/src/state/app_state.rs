//! 应用主状态定义与状态机（对应 §3、§5、§8）。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use photo_config::AppConfig;
use photo_domain::{
    AdjustParams, BBox, CaptureMeta, CropParams, ImageFormat, PhotoEmbedding, SortBy, SortDirection,
};
use photo_engine::folder_db::FolderDb;
use photo_engine::global_db::GlobalDb;
use photo_engine::histogram::HistogramData;
use photo_engine::lifer::{CaptureHighlight, DiscoveryNotice, LifeListSnapshot};
use photo_engine::protection::{ProtectionIndex, ProtectionLevel};
use photo_engine::semantic_search::{
    HybridSearchContext, SemanticChip, SemanticIntent, SemanticMatch, SemanticPrototypeBank,
    SimilarityOptions, parse_semantic_query, rank_visual_similarity, search_hybrid,
};
use photo_engine::undo::OpJournal;

use gpui_kit::component::combobox::ComboboxState;
use gpui_kit::component::dock::{DockArea, DockEvent, DockPlacement};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollbarHandle as _;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::SelectState;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{
    App, AppContext as _, Context, Entity, ScrollHandle, SharedString, Subscription,
    UniformListScrollHandle, Window,
};

use crate::image::{ImageManager, LruImageCache, source_file_of};
use crate::model::adjust::{
    AdjustField, adjust_targets, describe_adjust, preset_chip_label, preset_from_params,
    preset_index_for_params, previous_in_order,
};
use crate::model::crop::{
    CropDragState, CropGuideMode, CropHit, CropOverlayVisibility, describe_crop,
};
use crate::model::export::ExportDraft;
use crate::model::filter::{FilterCriteria, default_filter_criteria, has_active_filters};
use crate::model::sort::apply_filter_and_sort_with_lifers;
use crate::model::stacks::{
    STACK_TIME_GAP_MS, StackGroup, group_by_time, group_singles, group_stacks,
};
use crate::model::workspace::{
    BOTTOM_PANEL_MAX_HEIGHT, BOTTOM_PANEL_MIN_HEIGHT, BackgroundTaskSnapshot, SmartViewId,
    TaskSource,
};

/// 右侧停靠栏宽度约束（与 photo-config 保持一致：240–480px，默认 268px）。
pub const RIGHT_PANEL_MIN_WIDTH: f32 = 240.0;
pub const RIGHT_PANEL_MAX_WIDTH: f32 = 480.0;
pub const RIGHT_PANEL_DEFAULT_WIDTH: f32 = 268.0;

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
    pub fn get(&self, placement: crate::model::workspace::ToolWindowPlacement) -> Option<&str> {
        match placement {
            crate::model::workspace::ToolWindowPlacement::Left => self.left.as_deref(),
            crate::model::workspace::ToolWindowPlacement::Right => self.right.as_deref(),
            crate::model::workspace::ToolWindowPlacement::Bottom => self.bottom.as_deref(),
        }
    }

    pub fn get_mut(
        &mut self,
        placement: crate::model::workspace::ToolWindowPlacement,
    ) -> &mut Option<String> {
        match placement {
            crate::model::workspace::ToolWindowPlacement::Left => &mut self.left,
            crate::model::workspace::ToolWindowPlacement::Right => &mut self.right,
            crate::model::workspace::ToolWindowPlacement::Bottom => &mut self.bottom,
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

    pub fn clear(&mut self, placement: crate::model::workspace::ToolWindowPlacement) {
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

/// 下拉候选项模型（value = 稳定机器值 / label = 显示名，支持中英文实时搜索过滤）
#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceOption {
    pub value: SharedString,
    pub label: SharedString,
}

impl SearchableListItem for ChoiceOption {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }

    fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        self.label.to_lowercase().contains(&q) || self.value.to_lowercase().contains(&q)
    }
}

pub type ChoiceSelectState = SelectState<SearchableVec<ChoiceOption>>;

/// 多选下拉状态（镜头 / 物种筛选器，§13.3）：候选项随目录变化，扫描后重建
pub type ChoiceComboboxState = ComboboxState<SearchableVec<ChoiceOption>>;

/// 由标签列表构造下拉候选项（value = label，多选筛选按原字符串比对）
fn options_from_labels(labels: Vec<String>) -> SearchableVec<ChoiceOption> {
    SearchableVec::new(
        labels
            .into_iter()
            .map(|label| ChoiceOption {
                value: label.clone().into(),
                label: label.into(),
            })
            .collect::<Vec<_>>(),
    )
}

/// 构造静态下拉选项（value/label 成对，顺序即显示顺序）
pub fn choice_options(items: &[(&str, &str)]) -> SearchableVec<ChoiceOption> {
    SearchableVec::new(
        items
            .iter()
            .map(|(value, label)| ChoiceOption {
                value: (*value).into(),
                label: (*label).into(),
            })
            .collect::<Vec<_>>(),
    )
}

/// 全局字体预设与偏好设置弹窗下拉辅助
pub fn build_font_options(current_font: &str, cx: &App) -> SearchableVec<ChoiceOption> {
    let presets: &[(&str, &str)] = &[
        (".SystemUIFont", "系统默认 UI 字体 (.SystemUIFont)"),
        ("Microsoft YaHei UI", "微软雅黑 (Microsoft YaHei UI)"),
        ("PingFang SC", "苹方 (PingFang SC)"),
        ("Noto Sans CJK SC", "思源黑体 (Noto Sans CJK SC)"),
        ("Segoe UI", "Segoe UI (Windows 现代无衬线)"),
        ("Arial", "Arial (标准西文无衬线)"),
        ("Inter", "Inter (现代高易读无衬线)"),
        ("Roboto", "Roboto (Google 规范无衬线)"),
        ("LXGW WenKai", "霞鹜文楷 (LXGW WenKai 开源书体)"),
        ("Fira Code", "Fira Code (等宽编程字体)"),
        ("Cascadia Code", "Cascadia Code (微软等宽字体)"),
        ("JetBrains Mono", "JetBrains Mono (开发者推荐等宽字体)"),
        ("Maple Mono", "Maple Mono (圆角等宽字体)"),
    ];

    let mut options = Vec::new();
    let mut seen = HashSet::new();

    // 1. 常用推荐预设
    for &(val, label) in presets {
        options.push(ChoiceOption {
            value: val.into(),
            label: label.into(),
        });
        seen.insert(val.to_string());
    }

    // 2. 当前已配置字体（若不在预设列表中，插在最前）
    let current_trimmed = current_font.trim();
    if !current_trimmed.is_empty() && !seen.contains(current_trimmed) {
        options.insert(
            0,
            ChoiceOption {
                value: current_trimmed.to_string().into(),
                label: format!("{current_trimmed} (当前配置)").into(),
            },
        );
        seen.insert(current_trimmed.to_string());
    }

    // 3. 从 GPUI TextSystem 枚举当前操作系统中已安装的全部字体（跨 Linux / Windows / macOS）
    let sys_fonts = cx.text_system().all_font_names();
    for font in sys_fonts {
        if !seen.contains(&font) && !font.starts_with('.') {
            options.push(ChoiceOption {
                value: font.clone().into(),
                label: font.clone().into(),
            });
            seen.insert(font);
        }
    }

    SearchableVec::new(options)
}

/// 常驻识别器（懒加载，装配一次 ~1-2s 后复用；批量识别、框选与快速识图共用同一实例）。
/// `Arc<Mutex<Option<..>>>`：克隆后 move 进后台执行器线程；None = 尚未装配。
pub type SharedRecognizer = Arc<parking_lot::Mutex<Option<photo_recognize::Recognizer>>>;

fn recognizer_resident_registry() -> &'static parking_lot::Mutex<HashMap<usize, Arc<AtomicBool>>> {
    static REG: std::sync::OnceLock<parking_lot::Mutex<HashMap<usize, Arc<AtomicBool>>>> =
        std::sync::OnceLock::new();
    REG.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn register_recognizer_resident_flag(slot: &SharedRecognizer, flag: Arc<AtomicBool>) {
    recognizer_resident_registry()
        .lock()
        .insert(Arc::as_ptr(slot) as usize, flag);
}

fn unregister_recognizer_resident_flag(slot: &SharedRecognizer) {
    recognizer_resident_registry()
        .lock()
        .remove(&(Arc::as_ptr(slot) as usize));
}

/// 同步指定 `SharedRecognizer` 对应的无锁常驻标记（由 `ensure_recognizer` / 卸载路径调用）。
pub(crate) fn set_recognizer_resident(slot: &SharedRecognizer, resident: bool) {
    if let Some(flag) = recognizer_resident_registry()
        .lock()
        .get(&(Arc::as_ptr(slot) as usize))
    {
        flag.store(resident, Ordering::Release);
    }
}

/// 可选 BioCLIP 文本塔 + 概念原型后端（后台按需懒发现，缺文本 ONNX 时优雅降级）。
pub type SharedSemanticBackend =
    Arc<parking_lot::Mutex<Option<photo_recognize::SemanticTextBackend>>>;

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
    pub items: Vec<crate::model::context_menu::MenuItem>,
    /// 键盘/鼠标高亮的项下标
    pub selected: usize,
    /// 插件通过 `PhotoContextMenu` 动作组贡献的动作元数据
    pub plugin_actions: Vec<crate::model::context_menu::PluginContextAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PluginSmartFilterSpec {
    Tag(String),
    Predicate(String),
    ProcessSlot { slot_id: String },
}

/// 「保存到电脑」的复制范围口径。
///
/// - `Selected`：只复制当前选中的照片（`selected_indices`）；
/// - `VisibleRange`：复制当前全部可见照片（`display_order`，已含筛选/排序结果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyScope {
    /// 当前选中的照片
    Selected,
    /// 当前可见范围（筛选后的全部照片）
    VisibleRange,
}

/// 「保存到电脑」面板的草稿状态（目标目录 / 是否配对 RAW / 预览计数）。
///
/// `preview_*` 全部由 `engine_ops::refresh_copy_preview` 计算，配对与冲突口径
/// 与执行阶段完全一致（都走 `photo_engine::copy::build_copy_plan`），
/// 避免 UI 自己另写一套 RAW 配对逻辑产生漂移。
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
    /// 预览：目标同名但内容不同、将改名另存 `_1` 的数量（来自 `CopyPlan.conflicts`）
    pub preview_conflicts: usize,
    /// 预览：目标同名且内容相同、将跳过的数量（来自 `CopyPlan.skipped_same`）
    pub preview_skipped_same: usize,
    /// 后台异步预览刷新世代号（防过期后台结果覆盖最新状态）
    pub preview_generation: u64,
    /// 最近一次已调度/完成的预览状态指纹（防扫描/渲染/选中恢复重复刷盘）
    pub preview_fingerprint: Option<u64>,
}

/// 单个计划条目的复制结果（完成态计数与失败清单都从这里来）。
///
/// 为什么不是一个 `Result`：`Ok` 既可能是「真的复制了」也可能是「目标内容相同所以跳过」，
/// 面板完成态据此分不出 copied / skipped（上一版「跳过」恒为 0 就是这个原因）。
/// 引擎的 `CopyReport` 本来就把两者分在 `copied` / `skipped` 两个列表里，
/// 这里按同一口径落成三态，数字才是真的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyOutcome {
    /// 真正写出到磁盘（目标路径；冲突时是改名后的 `stem_1.ext`）
    Copied(String),
    /// 目标已有同名且逐字节相同，跳过、不重写（目标路径）
    Skipped(String),
    /// 失败（真实错误文案）
    Failed(String),
}

/// 应用核心权威与派生状态
pub struct AppState {
    pub settings_tab: SettingsTab,
    // ── 权威副本 ──
    pub current_dir: Option<PathBuf>,
    pub items: Vec<CaptureMeta>,
    pub folder_db: Option<FolderDb>,
    pub global_db: Option<GlobalDb>,
    /// 常驻识别器（识别路径懒装配一次后复用，避免每次识别/框选重装 ~1-2s 模型）
    pub recognizer: SharedRecognizer,
    /// 常驻识别器是否已装配的无锁原子标记（UI 线程严禁加锁 `recognizer`，一律读本标志）。
    pub recognizer_resident: Arc<AtomicBool>,
    pub app_config: AppConfig,
    pub image_manager: ImageManager,
    /// 有界缩略图解码缓存（网格 / 胶片条 / 统计 / 查重 / 预览与幻灯片占位，上限 256）
    pub thumb_image_cache: Option<Entity<LruImageCache>>,
    /// 有界原图解码缓存（预览直出原图兜底路径，上限 2）
    pub preview_original_cache: Option<Entity<LruImageCache>>,
    pub op_journal: OpJournal,
    pub(crate) browse_loaded_generation: Option<u64>,
    pub(crate) browse_save_seq: u64,
    pub(crate) browse_dirty: bool,
    pub(crate) _browse_observer: Option<Subscription>,
    /// 批量移动/复制的目标目录（点左栏按钮时先选目录，再弹确认框）
    pub batch_target_dir: Option<PathBuf>,
    /// 批量重命名弹窗的模板输入框（首次打开弹窗时懒创建）
    pub rename_template_input: Option<Entity<InputState>>,
    /// 无激活筛选时用户是否已「显式确认」对全目录执行批量操作（§13 安全逃生门）。
    /// 任何筛选变化都会复位（recompute_pipeline），避免解锁状态被带到下一次筛选。
    pub batch_ignore_filter: bool,
    /// 最近一次批量操作结果（含「Ctrl+Z 可撤销」提示）。状态栏消息会被随后的重扫
    /// 「扫描完成，共 N 张照片」覆盖，所以在这里留一份常驻，左栏批量面板显示。
    pub batch_result: Option<String>,

    // ── 多选筛选器（§13.3：镜头 / 物种；筛选栏展开面板里的两个可搜索多选下拉）──
    /// 镜头多选（候选 = 当前目录照片的 EXIF lens）
    pub lens_filter_select: Option<Entity<ChoiceComboboxState>>,
    /// 物种多选（候选 = 顶层展示名 + 各主体展示名）
    pub species_filter_select: Option<Entity<ChoiceComboboxState>>,
    /// 拍摄日期多选（候选 = 当前目录规范化 YYYY-MM-DD 拍摄日期，倒序）
    pub date_filter_select: Option<Entity<ChoiceComboboxState>>,
    /// 候选下拉的选中项由 criteria 驱动，改动经这些订阅写回
    pub _lens_filter_sub: Option<Subscription>,
    pub _species_filter_sub: Option<Subscription>,
    pub _date_filter_sub: Option<Subscription>,
    /// 已经同步过候选项的扫描世代：与 scan_generation 不同才重建（避免每帧重设）
    pub filter_options_generation: u64,
    /// 常驻识别器最近一次「在用」的时刻：空闲自动卸载（#17）据此计时。
    /// 识别进行中每个检查 tick 都会刷新，所以长批量跑完还有完整的一段空闲窗口。
    pub recognizer_last_used: Instant,

    // ── 右键菜单（§13.4）──
    /// 打开中的右键菜单（None = 未打开）
    pub context_menu: Option<PhotoContextMenu>,
    /// 胶片条「切图自动定位」的进度：上一次同步过的（扫描世代, 管线版本, 主选中项）。
    pub filmstrip_synced: std::cell::Cell<Option<(u64, u64, Option<usize>)>>,
    /// 图库网格「跳转/切图自动定位」的进度：上一次同步过的（扫描世代, 管线版本, 列数, 主选中项）。
    pub grid_synced: std::cell::Cell<Option<(u64, u64, usize, Option<usize>)>>,

    /// 菜单内容的滚动句柄（超过最大高度时用；键盘移动会 scroll_to_item 跟随）
    pub context_menu_scroll: ScrollHandle,

    // ── 派生管线 ──
    /// 每次 `recompute_pipeline()` 递增，供图库网格 / 胶片条在筛选、排序或 EXIF 重排后重新定位当前选中项。
    pub pipeline_version: u64,
    pub criteria: FilterCriteria,
    pub sort_by: SortBy,
    pub sort_direction: SortDirection,
    pub display_order: Vec<usize>,
    pub stack_groups: Vec<StackGroup>,

    // ── 选择集（items 下标） ──
    pub selected_indices: Vec<usize>,
    pub anchor_index: Option<usize>,

    // ── 视图状态机 ──
    pub view_mode: ViewMode,
    pub view_before_slideshow: ViewMode,

    // ── 预览状态 ──
    /// 预览母版（后台加载，避免渲染层解原图）：(源路径, 已解码句柄)
    pub preview_image: Option<(String, Arc<gpui_kit::Image>)>,
    /// 最近一次已发起的预览母版加载路径（成功/失败都保留，用于去重、避免失败重试风暴）
    pub preview_request: Option<String>,
    /// 预览母版加载取消令牌（切图 / 切目录 / 退出预览 / 关窗时置 true）
    pub preview_cancel: Arc<AtomicBool>,
    /// 1:1 全分辨率图源（RAW 专用：显示尺寸超过母版像素时后台加载）
    pub preview_full: Option<(String, Arc<gpui_kit::Image>)>,
    /// 最近一次已发起的 1:1 全分辨率加载路径（去重；失败保留，避免重试风暴）
    pub preview_full_request: Option<String>,
    /// 1:1 全分辨率解码取消令牌（切图 / 退出 1:1 / 切目录 / 退出预览 / 关窗时置 true）
    pub preview_full_cancel: Arc<AtomicBool>,
    /// 16-bit RAW 调色母版解码取消令牌（切图 / 复位中性 / 切目录 / 退出预览 / 关窗时置 true）
    pub raw16_cancel: Arc<AtomicBool>,
    /// 当前在途的 16-bit RAW 调色母版解码路径（同图拖滑杆去重，切图/取消时清空）
    pub raw16_request: Option<String>,
    /// preview_full 里这张是不是「调整/暗部提亮后的全分辨率帧」，以及渲染参数与暗部提亮标志
    /// （None = 槽位里是未调整图源 / 空）
    pub preview_full_toned_params: Option<(String, AdjustParams, bool)>,
    /// 全分辨率调整/暗部提亮帧的在途去重标记（path + 参数 + shadow_boost）
    pub preview_full_toned_request: Option<(String, AdjustParams, bool)>,
    /// 滑杆停手去抖（400ms 内有新改动则作废）
    pub adjust_full_debounce_seq: u64,
    /// 全分辨率渲染世代：只有最新一次允许写回 preview_full
    pub adjust_full_render_seq: u64,
    /// 参数是否已停手（停手后才允许跑全分辨率重算；切图/装载后视为已停手）
    pub adjust_full_settled: bool,
    pub preview_zoom: f64,
    pub preview_pan: (f64, f64),
    pub show_bbox: bool,
    pub show_focus: bool,
    pub show_clipping: bool,
    /// 对焦峰值配置（仅预览：模式 Off/Details/Edge、高亮色、灵敏度；绝不改写调整参数）
    pub preview_peaking: photo_engine::peaking::FocusPeakingConfig,
    /// 对焦峰值叠加图（键 = 所属图片路径；主图同尺寸叠放，天然对齐缩放/平移/裁切/旋转）
    pub preview_peaking_mask: Option<(String, Arc<gpui_kit::Image>)>,
    /// 暗部提亮预览开关（Shift+S：仅预览渲染态强拉暗部，绝不修改持久化 `AdjustParams` 与 `folder_db`）
    pub preview_shadow_boost: bool,
    /// 关灯模式（L）：三态循环（正常 → 暗光 → 全黑关灯 → 正常），
    /// 在四周壳体上叠加纯黑暗房幕布并同步压黑画布背景，零布局重排。
    pub lights_out: crate::theme::LightsOutMode,
    /// 关灯切档时在画布顶部展示的瞬态深色浮标：`(档位, 世代号)`（1.6s 后自动消退）。
    pub lights_out_toast: Option<(crate::theme::LightsOutMode, u64)>,
    /// 关灯浮标世代号：快速连续按 L 时作废旧定时器的隐藏动作。
    pub lights_out_toast_gen: u64,
    /// 个人新种（Lifer）与国家保护等级高亮映射（键 = `CaptureMeta.primary_path`）。
    pub capture_highlights: HashMap<String, CaptureHighlight>,
    /// 当前目录命中「个人新种（Lifer）」的照片主路径集合（供 `recompute_pipeline` O(1) 筛选）。
    pub lifer_paths: HashSet<String>,
    /// 当前目录命中「保护物种」（国家一级/二级/三有或 IUCN 受威胁）的照片张数。
    pub protected_count: usize,
    /// 识别/修正发现新种或国家重点保护物种时的瞬态浮标通知（4.5s 自动消退或点击关闭）。
    pub discovery_toast: Option<(DiscoveryToast, u64)>,
    /// 新种/保护发现浮标世代号（新通知到来时作废旧自动隐藏定时器）。
    pub discovery_toast_gen: u64,
    /// 预览视口实际容器尺寸 (width, height)；由视口容器 prepaint 动态更新
    pub preview_viewport_size: Option<(f64, f64)>,
    /// 图片显示 div 在**窗口**里的 bounds `(x, y, w, h)`（该 div 自己的 `on_prepaint` 实测）。
    /// 框选拖拽（鼠标事件 = 窗口坐标）与叠加框（画在该 div 里）都锚在它上面，
    /// 否则框会整体偏移「左活动栏 + 左停靠区 + 顶栏」那么多（用户报过）。
    pub preview_image_rect: Option<(f64, f64, f64, f64)>,
    /// 预览图片拖拽平移的鼠标起点 (x, y)
    pub preview_drag_start: Option<(gpui_kit::Pixels, gpui_kit::Pixels)>,
    /// 预览「框选识别」模式开关（工具条按钮 toggle；开启时左键拖拽画框而非平移）
    pub region_select: bool,
    /// 是否按住 Shift（预览区 modifier 事件跟踪）：按住时左键拖拽也画框，提示文字与十字光标随之切换
    pub region_shift_held: bool,
    /// 框选拖拽起点（图片视口坐标）；None = 未在拖拽
    pub region_drag_start: Option<(f64, f64)>,
    /// 进行中/最近一次的框选矩形（归一化 0-1，叠加层绘制用）
    pub region_bbox: Option<BBox>,
    /// 框选识别进行中（防重复触发 + 状态栏提示）
    pub region_recognizing: bool,
    /// 框选识别世代号：每次发起或取消/切图/重扫递增，用于丢弃取消后迟到的后台识别结果
    pub region_recog_gen: u64,

    // ── 统计页右栏（全局物种统计：选中物种 → 照片记录） ──
    /// 待选中路径：跨文件夹跳转先记下，扫描完成后按此定位选中
    pub pending_select_path: Option<String>,

    // ── 调整状态（ADR 0007：右栏「调整」tab，参数随图入库） ──
    /// 焦点图的调整参数（全零 = 无调整，走未调整母版）
    pub adjust: AdjustParams,
    /// `adjust` 当前所属图片路径；None = 尚未装载
    pub adjust_path: Option<String>,
    /// 有未落盘的改动（350ms 去抖后写库）
    pub adjust_dirty: bool,
    /// 去抖世代：350ms 内又有改动则本世代作废，只保存最后一次
    pub adjust_persist_seq: u64,
    /// 预览渲染世代：只有最新一次结果允许写回 `preview_image`
    pub adjust_render_seq: u64,
    /// 当前 `preview_image` 是否为调整后的图（中性参数时避免无谓重算）
    pub adjust_preview_toned: bool,
    /// 当前调整帧是否来自 RAW 的 16-bit 母版（ADR 0007；非 RAW / 8-bit 兜底时为 false）
    pub adjust_preview_16bit: bool,
    /// 当前预览图的直方图（有调整时 = 调整后的像素，§7.4）
    pub preview_histogram: Option<HistogramData>,
    /// 原图（中性）基线直方图——同屏对比「这一拉往哪边偏了」
    pub preview_base_histogram: Option<HistogramData>,
    /// 剪切警告叠加图（键 = 所属图片路径；仅 show_clipping 打开时生成，主图同尺寸叠放）
    pub preview_clip_mask: Option<(String, Arc<gpui_kit::Image>)>,
    /// before/after：按住反斜杠时预览改用未调整母版（只有当前图确实有调整时才生效）
    pub before_after_held: bool,
    /// 未调整母版图源（before/after 专用槽位；与 preview_image 分开，按住/松开互不覆盖）
    pub preview_base_image: Option<(String, Arc<gpui_kit::Image>)>,
    /// 三条滑杆实体（首次渲染调整 tab 时懒创建）
    pub adjust_sliders: Option<AdjustSliders>,
    /// 进程内「调整参数剪贴板」（不占系统剪贴板：Ctrl+C 已经是复制图片）
    pub adjust_clipboard: Option<AdjustParams>,
    /// 本次未落盘改动的「改前值」：落盘时写一条 UndoOp::Adjust（单张滑杆也能 Ctrl+Z）
    pub adjust_before_change: Option<AdjustParams>,

    // ── 裁切与拉直（对标 Lightroom Crop & Straighten） ──
    /// 是否处于裁切叠加编辑模式（R 进入，R/Enter 确认，Esc 取消）
    pub crop_mode: bool,
    /// 当前裁切编辑会话草稿（拖动中仅改此草稿，不写 DB）
    pub crop_draft: CropParams,
    /// 进入裁切编辑会话时的初始值（Esc 取消时还原）
    pub crop_session_origin: CropParams,
    /// 旋转/拉直/角度滑杆拖动起点快照（往回旋回 0° 时据此自然展开框体）
    pub crop_rotate_base: Option<CropParams>,
    /// 画布当前拖拽状态
    pub crop_drag: CropDragState,
    /// 画布悬停命中项（驱动手柄高亮、光标与 Auto 参考线显示）
    pub crop_hover: Option<CropHit>,
    /// 拉直尺工具开关（点击启用，或按住 Ctrl 临时启用）
    pub crop_straighten_tool: bool,
    /// 构图参考线模式（O 循环）
    pub crop_guide: CropGuideMode,
    /// 构图参考线方向索引（Shift+O 切换）
    pub crop_guide_orientation: u8,
    /// 参考线显隐策略（H 循环：Always / Auto / Never）
    pub crop_guide_visibility: CropOverlayVisibility,
    /// 右栏角度滑杆（-45° ~ +45°，步进 0.1°）
    pub crop_angle_slider: Option<Entity<SliderState>>,
    pub _crop_angle_sub: Option<Subscription>,
    /// 右栏自定义宽高比面板展开态与输入框
    pub crop_custom_ratio_open: bool,
    pub crop_custom_w_input: Option<Entity<InputState>>,
    pub crop_custom_h_input: Option<Entity<InputState>>,
    /// 进程内裁切参数剪贴板（与色调剪贴板分离，决策 A4）
    pub crop_clipboard: Option<CropParams>,
    /// 裁切编辑态旋转/翻转/调色后的完整原图 BGRA 纹理
    pub crop_canvas_image: Option<(String, Arc<gpui_kit::RenderImage>)>,
    /// 待延迟释放的裁切画布纹理（无 `cx` 路径切图时暂存，下一帧释放）
    pub pending_drop_crop_images: Vec<Arc<gpui_kit::RenderImage>>,
    /// 当前 `crop_canvas_image` 对应的几何+色调指纹，避免纯框缩放时重复重绘旋转图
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
    /// 网格/胶片条裁切缩略图缓存：`primary_path -> (crop_hash, path, dims)`
    pub cropped_thumbs: HashMap<String, (u64, PathBuf, (u32, u32))>,
    /// 裁切缩略图后台生成去重标记 `(primary_path, crop_hash)`
    pub cropped_thumbs_in_flight: HashSet<(String, u64)>,
    /// 视频海报 / 鸟声波形频谱网格缩略图缓存：`primary_path -> (png_path, dims)`
    pub media_thumb_paths: HashMap<String, (PathBuf, (u32, u32))>,
    /// 当前视频/音频主预览高分辨率海报或波形频谱图：`(primary_path, png_path, dims)`
    pub media_preview_path: Option<(String, PathBuf, (u32, u32))>,
    /// 在途主预览媒体图请求路径（防止重复派生后台解码）
    pub media_preview_request: Option<String>,
    /// 最近一次主预览媒体图生成失败的路径（避免渲染帧无限重试后台任务）
    pub media_preview_failed: Option<String>,
    /// 取消在途主预览媒体图生成的令牌
    pub media_preview_cancel: Arc<AtomicBool>,

    // ── 幻灯片状态 ──
    pub slideshow_pos: usize,
    pub slideshow_paused: bool,

    // ── Dock 工作区（左/右停靠区 + 中央主视图）与持久化宽度 ──
    pub dock_area: Option<Entity<DockArea>>,
    pub left_panel_width: f32,
    pub right_panel_width: f32,
    pub filter_bar_expanded: bool,
    pub grid_columns: usize,
    /// 网格滚动句柄：每帧交给 `uniform_list.track_scroll`，并给 `Scrollbar` 当数据源
    /// （GPUI 的溢出滚动容器不会自动画滚动条，必须显式绑定）。
    pub grid_scroll: UniformListScrollHandle,
    /// 网格容器实测尺寸（post-layout prepaint 回填）；缩略图边长按它算，
    /// 首帧为空时按窗口与停靠区宽度估算。
    pub grid_viewport_size: Option<(f64, f64)>,
    pub filmstrip_scroll: ScrollHandle,
    /// 胶片条虚拟列表的固定栅格尺寸：数量未变时复用，不在每帧重建全量元素。
    pub filmstrip_item_sizes: std::rc::Rc<Vec<gpui_kit::Size<gpui_kit::Pixels>>>,
    /// 拖宽去抖保存的世代号（350ms 内多次变更只落盘一次）
    layout_save_generation: u64,
    /// Dock 布局事件订阅（drop 即取消，必须持有）
    _dock_subscription: Option<Subscription>,

    // ── 任务状态机与生成号 ──
    pub scan_generation: u64,
    pub is_scanning: bool,
    pub scan_stage: Option<String>,
    pub scan_done: u32,
    pub scan_total: u32,
    pub scan_cancel: Arc<AtomicBool>,
    /// 当前视图的扫描模式（递归与否），由 start_scan 记录，**不复读配置**。
    ///
    /// 为什么要有它：include_subdirectories 只是「打开新目录时的默认值」；「打开一个
    /// 顶层没有照片的目录」这类入口会自愈成显式递归扫描。而删除 / 撤销 / 批量操作 /
    /// F5 后的重扫以前一律读配置——于是「递归打开、配置未勾」的视图在一次操作后被退回
    /// 单层扫描，子目录里的照片全部从列表里消失（用户报的「多选删除后所有图片都不显示了」
    /// 就是这个）。
    pub scan_recursive: bool,
    /// 本次扫描是否跳过了 RAW（可移动设备默认跳过 或 RAW 解码插件未启用）。
    /// 状态栏用它解释「为什么没有 RAW」——不给一句话，用户会以为是丢文件。
    pub scan_skip_raw: bool,
    /// 本次扫描跳过 RAW 的具体原因（与真实可移动设备判定解耦）。
    pub scan_skip_raw_reason: ScanSkipRawReason,
    /// 当前目录所在的可移动存储设备名（挂载点 / 盘符根，见 `removable::drive_of_path`）；
    /// 仅在目录确实位于可移动设备上时为 `Some`，绝不复用存放插件禁用文案。
    pub scan_removable_device: Option<String>,
    /// 图库照片内容单调修订号（仅在扫描/识别/元数据/标签/关键词/画质变更时递增，与筛选排序 `pipeline_version` 解耦）。
    pub library_content_revision: u64,
    /// 个人新种 `lifer_paths` 单调修订号（仅在生涯名录高亮变更时递增）。
    pub lifer_revision: u64,

    // ── 缩略图后台生成管线（§7.1）──
    pub thumb_done: usize,
    pub thumb_total: usize,
    /// 视口优先缩略图调度器句柄（当前扫描世代运行中为 Some）
    pub thumb_scheduler: Option<photo_engine::thumbnail_scheduler::ThumbnailScheduler>,
    /// 最近一次上报给调度器的视口键 `(scan_generation, tag, a, b)`，避免每帧重复推送
    pub(crate) last_thumb_viewport_key: std::cell::Cell<(u64, u8, usize, usize)>,

    pub is_recognizing: bool,
    pub recognize_done: u32,
    pub recognize_total: u32,
    pub recognize_current: String,
    pub recognize_cancel: Arc<AtomicBool>,
    /// 批量重识别是否强制覆盖人工核实记录（默认 false，保护 `human_verified == true`）
    pub recognize_force_overwrite: bool,
    /// 在途一次性快速识图并发计数（防止识别器空闲自动释放中途卸载）
    pub quick_identify_active: Arc<AtomicUsize>,

    // ── AI 画质评估与智能初筛（Smart Auto-Cull） ──

    // ── 通用图片自动标签器（`recognize.image_tagger` 扩展点） ──
    pub tagger_engine: crate::state::engine_ops::SharedImageTagger,
    pub is_tagging: bool,
    pub tagging_done: u32,
    pub tagging_total: u32,
    pub tagging_cancel: Arc<AtomicBool>,

    // ── AI 图像降噪扩展点（`enhance.denoiser`，纯外部插件） ──
    pub image_denoiser: crate::state::engine_ops::SharedImageDenoiser,
    // ── AI 图像超分扩展点（`enhance.upscaler`，纯外部插件，导出时按需装配） ──
    pub image_upscaler: crate::state::engine_ops::denoise::SharedImageUpscaler,
    pub is_denoising: bool,
    pub denoise_done_tiles: u32,
    pub denoise_total_tiles: u32,
    pub denoise_cancel: Arc<AtomicBool>,
    pub denoised_preview: Option<crate::state::engine_ops::DenoisedPreview>,
    pub denoise_compare_original: bool,

    pub status_message: Option<(String, Instant)>,
    pub active_dialog: Option<ActiveDialog>,
    pub import_session: Option<Entity<super::import_session::ImportSession>>,

    // ── 历史/收藏目录 ──
    pub favorite_dirs: Vec<PathBuf>,
    pub recent_dirs: Vec<PathBuf>,
    pub subdirs: Vec<PathBuf>,
    pub focus_handle: Option<gpui_kit::FocusHandle>,
    /// 设置页「自定义主题色」输入框（创建需要 Window，故在 AppState::build 里初始化）。
    pub accent_input: Option<Entity<InputState>>,
    /// 设置页「自定义全局字体」输入框（创建需要 Window，故在 AppState::build 里初始化）。
    pub font_input: Option<Entity<InputState>>,
    /// 设置页「全局界面字体」可搜索选择器（创建需要 Window，故在 AppState::build 里初始化）。
    pub font_select: Option<Entity<ChoiceSelectState>>,
    /// 字体选择器确认事件订阅（持有 Subscription 保证事件持续接收）
    pub _font_select_sub: Option<Subscription>,
    /// 筛选栏「排序方式」下拉（创建需要 Window）
    pub sort_select: Option<Entity<ChoiceSelectState>>,
    /// 筛选栏「每行列数」下拉（创建需要 Window）
    pub grid_cols_select: Option<Entity<ChoiceSelectState>>,
    /// 两个下拉的确认事件订阅（持有保证持续接收）
    pub _sort_select_sub: Option<Subscription>,
    pub _grid_cols_select_sub: Option<Subscription>,

    // ── 导出（Batch 1.1：engine + UI 接线）──
    /// 导出草稿：目标目录 / 长边 / 质量 / 命名模板
    pub export: ExportDraft,
    /// 目标目录输入框（创建需要 Window）
    pub export_dest_input: Option<Entity<InputState>>,
    /// 命名模板输入框（创建需要 Window）
    pub export_template_input: Option<Entity<InputState>>,
    /// 质量滑杆（懒创建，需要 Window；1-100 步进 1）
    pub export_quality_slider: Option<Entity<SliderState>>,
    /// 质量滑杆 Change 订阅（持有保证持续接收）
    pub _export_quality_sub: Option<Subscription>,
    pub is_exporting: bool,
    /// eBird / 中国观鸟记录中心 CSV 导出进行中（单文件导出：只在状态栏报结果，不做进度弹窗）
    /// 观鸟记录导出预览弹窗状态（格式 / 可信度过滤 / 结果预览）
    /// GPS 逆地理编码内存缓存（key = `geo::cache_key(lat, lon)`，None 表示解析失败/离线）
    pub gps_place_cache: HashMap<String, Option<photo_engine::geo::GeoPlace>>,
    /// 正在后台解析中的 GPS 坐标键集合（防止重复发请求）
    pub gps_resolving: std::collections::HashSet<String>,
    pub export_done: u32,
    pub export_total: u32,
    pub export_current: String,
    pub export_cancel: Arc<AtomicBool>,
    /// 逐文件结果（显示名 → 成功路径 / 失败真实错误）；导出完成后对话框展示
    pub export_results: Vec<(String, Result<String, String>)>,

    // ── 「保存到电脑」（方案 C：来源导航 + 保存到电脑面板；T3 只做状态层）──
    /// 复制草稿：范围 / 配对 RAW / 目标目录 / 预览计数
    pub copy: CopyDraft,
    /// 复制进行中（驱动面板进度与「取消」按钮）
    pub is_copying: bool,
    /// 已处理条目数（含跳过 / 失败）
    pub copy_done: u32,
    /// 计划条目总数
    pub copy_total: u32,
    /// 当前处理的文件名
    pub copy_current: String,
    /// 本次复制的取消令牌。新一次 start_copy 会把旧标志置位并换新 Arc（照抄 start_scan）；
    /// 任务回主线程写状态前用 `Arc::ptr_eq` 校验自己那一代仍是当前的。
    pub copy_cancel: Arc<AtomicBool>,
    /// 最近一次复制是否被取消（来自引擎 `CopyReport.cancelled`；完成态文案据此措辞）
    pub copy_cancelled: bool,
    /// 逐文件结果（相对路径 → Copied / Skipped / Failed）
    pub copy_results: Vec<(String, CopyOutcome)>,
    /// 当前挂载的可移动设备（来源导航展示；由 `refresh_removable_drives` 刷新）
    pub removable_drives: Vec<photo_engine::removable::DriveInfo>,

    /// 通用插件模态窗内容滚动句柄
    pub plugin_modal_scroll: ScrollHandle,

    // ── 群鸟多主体校核台（§6.1 / §6.3 / §6.5 / §6.6）──
    /// 当前选中主体序号（对应 `SubjectSummary.index`；切图时复位）
    pub selected_subject_index: Option<u32>,
    /// 是否处于「校核台」键位上下文（true 时 1–5 改判候选，绝不触发照片评分）
    pub subject_review_focus: bool,
    /// 当前选中主体的放大裁片缓存：`(primary_path, subject_index, crop)`
    pub subject_crop_image: Option<(String, u32, crate::image::SubjectCrop)>,
    /// 主裁片在途去重键
    pub subject_crop_request: Option<(String, u32)>,
    /// 单张同种聚合核对态展开的物种展示名（None = 单只校核态）
    pub subject_cluster_species: Option<String>,
    /// 同种聚合裁片墙缩略裁片缓存（键 = `subject.index`，切图清空）
    pub subject_cluster_crops: HashMap<u32, crate::image::SubjectCrop>,
    /// 同种聚合裁片墙在途去重键 `(primary_path, species)`
    pub subject_cluster_crop_request: Option<(String, String)>,
    /// 删除主体轻量二次确认（`Some(subject_index)` = 待确认删除）
    pub subject_delete_confirm: Option<u32>,
    /// 校核面板滚动句柄
    pub review_scroll: ScrollHandle,
    /// 右栏「信息」面板滚动句柄
    pub info_scroll: ScrollHandle,
    /// 右栏「调整」面板滚动句柄
    pub adjust_scroll: ScrollHandle,
    /// 右栏「保存」面板滚动句柄（统一收归 AppState，替代原 thread_local!）
    pub copy_scroll: ScrollHandle,
    /// 右栏「信息」面板扩展拍摄参数（机身/镜头/时间/GPS/对焦点）是否展开
    pub info_exif_expanded: bool,
    /// 无 Window 入口调用 `open_subject_review` 后，排到下一帧切到右栏「校核」tab 并聚焦
    pub(crate) pending_activate_review_panel: bool,
    /// 退出校核态后下一帧将焦点归还根视图（恢复 `PhotoBrowser` 键位）
    pub(crate) pending_focus_root: bool,

    // ── Wave 2 预接线共享状态（检索 / 关键词编辑 / 鸟种名录档案 / 双图对比 / 显示浮层）──
    /// 图库检索输入框（Ctrl+F 聚焦；变更同步 `criteria.search_query` + `recompute_pipeline()`）
    pub search_input: Option<Entity<InputState>>,
    /// 图库检索输入框事件订阅（drop 即退订）
    pub _search_input_sub: Option<Subscription>,
    /// 右栏「信息」面板关键词编辑输入框
    pub keyword_input: Option<Entity<InputState>>,
    /// 鸟种名录页搜索输入框（匹配中文名 / 拉丁学名 / 科名）
    /// 鸟种名录搜索输入框事件订阅
    /// 鸟种名录按科筛选（None = 全部科）
    /// 鸟种名录排序模式（照片数 / 最近目击 / 按科分组）
    /// 鸟种名录已折叠的科名集合
    /// 当前选中鸟种的 12 个月目击频次（下标 0..12 对应 1–12 月）
    /// 鸟种名录照片拍摄日期映射（key = full_path，value = YYYY-MM-DD）
    /// 鸟种名录当前选中的观鸟点位/目录过滤（None = 全部点位）
    /// 预览双图并排对比开关（C 键切换）
    pub compare_mode: bool,
    /// 双图对比右窗格照片主路径
    pub compare_secondary_path: Option<String>,
    /// 双图对比右窗格预览图源（与 `preview_image` 同类型 `Arc<gpui_kit::Image>`，走 `ImageManager`）
    pub compare_secondary_image: Option<(String, Arc<gpui_kit::Image>)>,
    /// 双图对比右窗格母版在途请求路径（去重）
    pub compare_secondary_request: Option<String>,
    /// 双图对比右窗格母版加载取消令牌
    pub compare_secondary_cancel: Arc<AtomicBool>,
    /// 顶栏「显示」快捷浮层展开状态
    pub viewing_popover_open: bool,

    // ── BioCLIP 语义检索、行为芯片与以图搜图（Wave 2 / P1-5）──
    /// 当前目录已缓存的 BioCLIP 2.5 图像向量（键为相对路径 `rel_path`）
    pub photo_embeddings: HashMap<String, PhotoEmbedding>,
    /// 已加载的概念原型库（`semantic_prototypes.json` / `bif_prototypes.json`，可选）
    pub semantic_prototypes: Option<Arc<SemanticPrototypeBank>>,
    /// 可选文本塔 ONNX 懒加载句柄
    pub semantic_backend: SharedSemanticBackend,
    /// 已确认当前安装不含 `bioclip25h_text.onnx`（短路后续后台探测）
    pub semantic_text_encoder_absent: bool,
    /// 后台可选文本编码请求世代号（防过期结果写回）
    pub semantic_query_seq: u64,
    /// 最近一次由可选文本塔编码的自然语言查询向量 `(raw_query, vector)`
    pub semantic_text_query_vec: Option<(String, Vec<f32>)>,
    /// 可折叠语义检索/行为快捷芯片条是否展开
    pub semantic_bar_expanded: bool,
    /// 当前激活的行为/姿态/场景快捷芯片
    pub semantic_chips: Vec<SemanticChip>,
    /// 「找相似画面」当前参考图（Some = 处于相似画面检索态）
    pub similarity_target: Option<SimilarityTarget>,
    /// 最近一次语义/相似检索命中详情（键 = `primary_path`，供网格卡片徽标与悬停提示消费）
    pub semantic_matches: HashMap<String, SemanticMatch>,
    /// 后台一键「提取语义向量」状态
    pub is_extracting_embeddings: bool,
    pub embed_extract_done: u32,
    pub embed_extract_total: u32,
    pub embed_extract_cancel: Arc<AtomicBool>,

    // ── Wave 2 / P1-6：足迹地图、历史记录逆向导入与模板化归档导出 ──
    /// 从足迹地图点位跳转到图库时的路径白名单筛选：`(地点标题, 允许的 primary_path 集合)`
    /// 跨目录跳转待激活的足迹筛选（目标目录扫描完成后自动生效）
    /// 鸟种名录右栏当前选中物种的历史导入观鸟记录
    /// 出图工坊弹窗状态（EXIF 边框水印 + 观鸟图鉴多图拼图卡）

    // ── ADR 0013 可扩展工作区壳体状态 ──
    /// 底部宽幅工具抽屉当前高度（px，160–320）
    pub bottom_panel_height: f32,
    /// 左栏「快捷视图」折叠开关
    pub smart_views_collapsed: bool,
    /// 顶栏 `[导入 ▾]` 拆分菜单开合态
    pub import_menu_open: bool,
    /// 筛选栏媒体类型下拉菜单开合态
    pub media_menu_open: bool,
    /// 动作栏 `[初筛与查重 ▾]` 菜单开合态
    pub cull_menu_open: bool,
    /// 动作栏 `[整理与批处理 ▾]` 菜单开合态
    pub organize_menu_open: bool,
    /// 动作栏 `[导出与互通 ▾]` 菜单开合态
    pub export_menu_open: bool,
    /// 动作栏 `[⋯]` 溢出菜单开合态
    pub overflow_menu_open: bool,
    /// 状态栏右下角并行任务中心浮层开合态
    pub task_center_open: bool,
    /// 全局命令面板检索输入框实体
    pub command_palette_input: Option<Entity<InputState>>,
    pub _command_palette_sub: Option<Subscription>,
    pub command_palette_query: String,
    pub command_palette_selected: usize,
    pub command_palette_scroll: ScrollHandle,
    pub pending_focus_command_palette: bool,
    /// 底部任务控制台滚动句柄
    pub task_console_scroll: ScrollHandle,
    /// 各后台任务开始时刻缓存（用于并行任务中心实时耗时展示）
    pub task_started_at: std::cell::RefCell<HashMap<&'static str, Instant>>,

    // ── ADR 0012 插件系统运行时、门控、管理页与声纹状态 ──
    pub plugin_manager: photo_plugin::PluginManager,
    pub plugin_generation: u64,
    pub plugin_lifecycle_gate: crate::state::engine_ops::plugins::PluginLifecycleGate,
    pub plugin_runtime: photo_plugin::PluginRuntime,
    pub audio_recognizer: crate::state::engine_ops::plugins::SharedAudioRecognizer,
    /// 活跃中的 `host.audio.recognize` 并发调用计数（接入 `is_recognizer_active_busy` 保护卸载门控）。
    pub audio_recognize_active: Arc<AtomicUsize>,
    pub plugins_ui: crate::state::engine_ops::plugins::PluginsDialogState,
    pub active_plugin_center_view: Option<String>,
    /// 左 / 右 / 底各方位独立维护的激活插件工具面板槽位。
    pub active_plugin_tool_windows: ActivePluginToolWindows,
    /// 插件通过 `HostEffect::SetPreviewOverlay` 发布的预览叠加框（由 `views/preview.rs` 渲染，切图/重扫清空）。
    pub plugin_preview_overlays: Vec<photo_plugin::PreviewOverlayItem>,
    /// 当前预览叠加框来源 `(plugin_id, slot_id)`，用于回传叠加框点击与右键动作事件。
    pub plugin_preview_overlay_source: Option<(String, String)>,
    /// 当前展开的插件自定义 `ui.popover` 浮层状态。
    pub active_plugin_popover: Option<ActivePluginPopover>,
    /// 当前展开的插件扩展组 `⋯` 溢出浮层。
    pub plugin_overflow_popover: Option<PluginOverflowGroup>,
    /// 插件通过 `HostEffect::TrashPaths` 触发的待确认删除负载。
    pub pending_plugin_trash: Option<PendingPluginTrash>,
    /// 插件声明式 UI 产生的待应用宿主副作用队列（每帧或响应时排空执行）
    pub pending_plugin_effects: Vec<(String, Vec<photo_plugin::HostEffect>)>,
    /// 插件宿主服务请求的待处理动作队列（如 host.ingest.open，每帧排空执行）
    pub pending_host_actions:
        Arc<parking_lot::Mutex<Vec<crate::state::engine_ops::plugins::PendingHostAction>>>,
    /// 活跃插件后台作业跟踪（供状态栏并行任务中心与取消操作消费）
    pub active_plugin_jobs: Vec<PluginBackgroundJob>,
    /// 启动自动化触发器是否已执行（整个进程只触发一次，避免 rescan 重复通知）
    pub plugin_startup_automations_done: bool,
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

/// 调整 tab 的三条滑杆实体 + 事件订阅。
///
/// 懒创建：`SliderState` 需要 `Context` 才建得出来，而 `AppState::new` 里没有；
/// 首次渲染调整 tab 时构造，之后随 AppState 生命周期持有（drop 即自动退订）。
pub struct AdjustSliders {
    /// 与 AdjustField::ALL 同序（下标 = field.index()）
    sliders: Vec<Entity<SliderState>>,
    /// 各滑杆的 Change 事件订阅；drop 即取消，必须持有
    _subscriptions: Vec<Subscription>,
}

impl AdjustSliders {
    fn entity(&self, field: AdjustField) -> &Entity<SliderState> {
        &self.sliders[field.index()]
    }

    /// 全部滑杆实体（视图按 AdjustField::ALL 顺序取用）
    pub fn all_entities(&self) -> Vec<Entity<SliderState>> {
        self.sliders.clone()
    }
}

impl AppState {
    // ── 调整 tab（ADR 0007）：装载 / 修改 / 去抖落盘 / 预览重算 ──

    /// 确保焦点图的调整参数已装载。面板与预览两处渲染都调用（幂等），
    /// 所以无论从哪条路径切图都不会漏；切图时先把上一张未落盘的一笔写回。
    pub fn ensure_adjustments_loaded(
        &mut self,
        primary_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.adjust_path.as_deref() == Some(primary_path) {
            return;
        }
        self.flush_adjustments();
        self.cancel_raw16_load();
        // 换图先清统计：否则上一张的直方图 / 剪切掩码 / 对焦峰值会顶在面板上直到新帧到达
        self.preview_histogram = None;
        self.preview_base_histogram = None;
        self.preview_clip_mask = None;
        self.preview_peaking_mask = None;
        self.preview_base_image = None;
        self.before_after_held = false;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        self.denoise_cancel.store(true, Ordering::Relaxed);
        self.adjust_preview_16bit = false;
        self.preview_full_toned_params = None;
        self.preview_full_toned_request = None;
        self.adjust_full_settled = true;
        self.adjust_before_change = None;
        self.adjust = super::engine_ops::load_adjustments(self, primary_path);
        self.adjust_path = Some(primary_path.to_string());
        self.adjust_dirty = false;
        self.crop_draft = self.adjust.crop;
        self.crop_session_origin = self.adjust.crop;
        self.crop_rotate_base = None;
        self.crop_drag = CropDragState::None;
        self.crop_hover = None;
        self.sync_sliders(window, cx);
        self.sync_crop_angle_slider(Some(window), cx);
        self.request_adjust_preview(cx);
    }

    /// 懒创建全部滑杆并接上 Change 事件（首次渲染调整 tab 时）。
    ///
    /// 数量与范围完全由 AdjustField::ALL 决定：加参数只需改枚举，这里不用动。
    pub fn ensure_adjust_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.adjust_sliders.is_some() {
            return;
        }
        let mut sliders = Vec::with_capacity(AdjustField::ALL.len());
        let mut subscriptions = Vec::with_capacity(AdjustField::ALL.len());
        for field in AdjustField::ALL {
            let (min, max, step) = field.range();
            let slider = cx.new(|_| SliderState::new().min(min).max(max).step(step));
            subscriptions.push(cx.subscribe(&slider, move |state, _, event, cx| {
                if let SliderEvent::Change(value) = event {
                    state.set_adjust_field(field, value.start(), cx);
                }
            }));
            sliders.push(slider);
        }

        self.adjust_sliders = Some(AdjustSliders {
            sliders,
            _subscriptions: subscriptions,
        });
        self.sync_sliders(window, cx);
    }

    /// 滑杆改动 → 更新参数（值没变则不做任何事）并触发落盘 + 预览重算
    pub fn set_adjust_field(&mut self, field: AdjustField, raw: f32, cx: &mut Context<Self>) {
        let mut next = self.adjust;
        field.apply(&mut next, raw);
        if next == self.adjust {
            return;
        }
        self.note_adjust_before_change();
        self.adjust = next;
        self.on_adjust_changed(cx);
    }

    /// 单项重置（数值 chip 旁的「重置」）
    pub fn reset_adjust_field(
        &mut self,
        field: AdjustField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if field.is_neutral(&self.adjust) {
            return;
        }
        self.note_adjust_before_change();
        field.reset(&mut self.adjust);
        self.sync_one_slider(field, window, cx);
        self.on_adjust_changed(cx);
    }

    /// 全部重置（色调 + 裁切）
    pub fn reset_all_adjustments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.adjust.is_neutral() && (!self.crop_mode || self.crop_draft.is_identity()) {
            return;
        }
        self.note_adjust_before_change();
        self.cancel_raw16_load();
        self.adjust = AdjustParams::default();
        self.crop_draft = CropParams::default();
        self.crop_session_origin = CropParams::default();
        self.crop_rotate_base = None;
        if let Some(path) = self.adjust_path.clone() {
            self.cropped_thumbs.remove(&path);
        }
        self.sync_sliders(window, cx);
        self.sync_crop_angle_slider(Some(window), cx);
        self.on_adjust_changed(cx);
        if self.crop_mode {
            self.request_crop_canvas_render(false, cx);
        }
    }

    /// 参数变化后的统一收尾：立即重绘（数值 chip 跟手）+ 标脏去抖落盘 + 预览重算
    fn on_adjust_changed(&mut self, cx: &mut Context<Self>) {
        self.adjust_dirty = true;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        // 1:1 / 高倍放大下的全分辨率重算：滑杆停手 400ms 后才跑（拖动中只走 1600 即时链路）
        self.schedule_adjust_full(cx);
        // 网格 / 胶片条的「已调整 / 已裁切」徽标立即跟上，不等重扫
        let mut refresh_thumb: Option<(String, photo_domain::SourceFile, CropParams)> = None;
        if let Some(path) = self.adjust_path.clone() {
            let adjusted = !self.adjust.is_neutral();
            let cropped = !self.adjust.crop.is_identity();
            let crop_hash = if cropped {
                self.adjust.crop.cache_hash()
            } else {
                0
            };
            if crop_hash == 0 {
                self.cropped_thumbs.remove(&path);
            }
            if let Some(meta) = self.items.iter_mut().find(|m| m.primary_path == path) {
                let hash_changed = meta.crop_hash != crop_hash;
                meta.has_adjustments = adjusted;
                meta.has_crop = cropped;
                meta.crop_hash = crop_hash;
                if !self.crop_mode
                    && hash_changed
                    && crop_hash != 0
                    && let Some(src) = source_file_of(meta)
                {
                    refresh_thumb = Some((path, src, self.adjust.crop));
                }
            }
        }
        cx.notify();
        self.schedule_adjust_persist(cx);
        self.request_adjust_preview(cx);
        if self.crop_mode {
            self.request_crop_canvas_render(true, cx);
        } else if let Some((p, src, c)) = refresh_thumb {
            super::engine_ops::refresh_cropped_thumb(self, p, src, c, cx);
        }
    }

    /// 350ms 去抖后写库（拖动期间每帧都改内存，但不每帧写盘）
    fn schedule_adjust_persist(&mut self, cx: &mut Context<Self>) {
        self.adjust_persist_seq = self.adjust_persist_seq.wrapping_add(1);
        let seq = self.adjust_persist_seq;
        let entity = cx.entity();
        cx.spawn(
            async move |_weak: gpui_kit::WeakEntity<AppState>,
                        async_cx: &mut gpui_kit::AsyncApp| {
                async_cx
                    .background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                async_cx.update(|cx| {
                    entity.update(cx, |state, _cx| {
                        if state.adjust_persist_seq == seq {
                            state.flush_adjustments();
                        }
                    });
                });
            },
        )
        .detach();
    }

    /// 立即把未落盘的调整参数写进 folder_db（切图 / 去抖到期时调用）
    pub fn flush_adjustments(&mut self) {
        if !self.adjust_dirty {
            return;
        }
        let Some(path) = self.adjust_path.clone() else {
            return;
        };
        let params = self.adjust;
        super::engine_ops::persist_adjustments(self, &path, &params);
        // 单张改动也进撤销日志（与批量/粘贴/预设共用同一条 Ctrl+Z 通道）：
        // 一次连续拖动只记一条（快照在改动起点打，见 note_adjust_before_change）
        let before = self.adjust_before_change.take();
        if let Some(before) = before
            && before != params
            && let Some(dir) = self.current_dir.as_ref()
            && let Some(rel) = crate::model::adjust::rel_path_of(dir, std::path::Path::new(&path))
        {
            self.op_journal
                .record(vec![photo_engine::undo::UndoOp::Adjust {
                    rel_path: rel,
                    before,
                    after: params,
                }]);
        }
        self.adjust_dirty = false;
    }

    /// 当前预览帧烘焙选项（剪切警告 / 仅预览暗部提亮 / 对焦峰值）。
    pub fn preview_render_options(&self) -> crate::image::PreviewRenderOptions {
        crate::image::PreviewRenderOptions {
            want_clip_mask: self.show_clipping,
            shadow_boost: self.preview_shadow_boost,
            peaking: self.preview_peaking,
        }
    }

    /// 重新渲染当前焦点图的调整/预览帧（含直方图、剪切掩码、暗部提亮预览与对焦峰值叠加）。
    ///
    /// 中性参数 + 当前预览本来就是原图 + 无叠加/提亮需求 → 跳过无谓重算。
    fn request_adjust_preview(&mut self, cx: &mut Context<Self>) {
        let opts = self.preview_render_options();
        if self.adjust.is_neutral()
            && !self.adjust_preview_toned
            && !opts.want_clip_mask
            && !opts.shadow_boost
            && !opts.peaking.mode.is_active()
        {
            return;
        }
        let Some(path) = self.adjust_path.clone() else {
            return;
        };
        let Some(meta) = self.items.iter().find(|m| m.primary_path == path) else {
            return;
        };
        let Some(source) = source_file_of(meta) else {
            return;
        };
        self.adjust_render_seq = self.adjust_render_seq.wrapping_add(1);
        let seq = self.adjust_render_seq;
        let params = self.adjust;
        let preview_cancel = self.begin_preview_load(path.clone());
        let raw16_cancel = if (!params.is_neutral() || opts.shadow_boost)
            && matches!(source.format, photo_domain::ImageFormat::Raw(_))
            && !self.image_manager.has_raw16_master(&source)
        {
            self.begin_raw16_load(path.clone())
        } else {
            None
        };
        super::engine_ops::render_adjust_preview(
            cx.entity(),
            self.image_manager.clone(),
            path,
            source,
            params,
            opts,
            seq,
            preview_cancel,
            raw16_cancel,
            cx,
        );
    }

    /// 全分辨率调整帧的停手去抖：400ms 内还有新改动就作废（ADR 0007：拖动中不跑全尺寸）。
    fn schedule_adjust_full(&mut self, cx: &mut Context<Self>) {
        self.adjust_full_settled = false;
        self.adjust_full_debounce_seq = self.adjust_full_debounce_seq.wrapping_add(1);
        let seq = self.adjust_full_debounce_seq;
        let entity = cx.entity();
        cx.spawn(
            async move |_weak: gpui_kit::WeakEntity<AppState>,
                        async_cx: &mut gpui_kit::AsyncApp| {
                async_cx
                    .background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                async_cx.update(|cx| {
                    entity.update(cx, |state, cx| {
                        if state.adjust_full_debounce_seq == seq {
                            state.adjust_full_settled = true;
                            state.request_adjust_full(cx);
                        }
                    });
                });
            },
        )
        .detach();
    }

    /// 发起全分辨率调整帧（若确实需要、且同 (path, 参数) 还没跑过）。
    ///
    /// 「是否需要」由渲染层判定：它知道当前缩放与视口（显示尺寸是否超过 1600 链路）。
    /// 这里只做停手闸门 + 去重，避免每帧重复发起秒级的全尺寸解码。
    pub fn request_adjust_full(&mut self, cx: &mut Context<Self>) {
        let shadow_boost = self.preview_shadow_boost;
        if !self.adjust_full_settled || (self.adjust.is_neutral() && !shadow_boost) {
            return;
        }
        if self.view_mode != ViewMode::Preview {
            return;
        }
        let Some(path) = self.adjust_path.clone() else {
            return;
        };
        let params = self.adjust;
        let done = self
            .preview_full_toned_params
            .as_ref()
            .is_some_and(|(p, prm, sb)| p == &path && *prm == params && *sb == shadow_boost);
        if done {
            return;
        }
        let in_flight = self
            .preview_full_toned_request
            .as_ref()
            .is_some_and(|(p, prm, sb)| p == &path && *prm == params && *sb == shadow_boost);
        if in_flight {
            return;
        }
        let Some(meta) = self.items.iter().find(|m| m.primary_path == path) else {
            return;
        };
        let Some(source) = source_file_of(meta) else {
            return;
        };
        self.adjust_full_render_seq = self.adjust_full_render_seq.wrapping_add(1);
        let seq = self.adjust_full_render_seq;
        self.preview_full_toned_request = Some((path.clone(), params, shadow_boost));
        super::engine_ops::render_adjust_full(
            cx.entity(),
            self.image_manager.clone(),
            path,
            source,
            params,
            shadow_boost,
            seq,
            cx,
        );
    }

    /// 工具条 / 快捷键切换叠加或暗部提亮后强制刷新一次预览帧。
    pub fn refresh_adjust_preview(&mut self, cx: &mut Context<Self>) {
        self.request_adjust_preview(cx);
    }

    /// 循环切换对焦峰值模式（关闭 → 细节 → 边缘 → 关闭，快捷键 Shift+P）。
    pub fn cycle_focus_peaking(&mut self, cx: &mut Context<Self>) {
        let next = self.preview_peaking.mode.next();
        self.set_focus_peaking_mode(next, cx);
    }

    /// 设置对焦峰值模式（仅预览叠加，绝不修改持久化调整参数）。
    pub fn set_focus_peaking_mode(
        &mut self,
        mode: photo_engine::peaking::FocusPeakingMode,
        cx: &mut Context<Self>,
    ) {
        self.preview_peaking.mode = mode;
        if mode.is_active() {
            self.set_status_message(format!(
                "对焦峰值：{}（{} / 灵敏度{}）",
                mode.label(),
                self.preview_peaking.color.label(),
                self.preview_peaking.sensitivity_label()
            ));
            self.refresh_adjust_preview(cx);
        } else {
            self.preview_peaking_mask = None;
            if self.adjust.is_neutral()
                && !self.adjust_preview_toned
                && !self.preview_shadow_boost
                && !self.show_clipping
            {
                // 作废可能仍在途的上一帧峰值计算，避免关闭后迟到写回
                self.adjust_render_seq = self.adjust_render_seq.wrapping_add(1);
            }
            self.set_status_message("已关闭对焦峰值");
        }
        cx.notify();
    }

    /// 循环切换对焦峰值高亮颜色（绿 → 红 → 青 → 绿）。
    pub fn cycle_focus_peaking_color(&mut self, cx: &mut Context<Self>) {
        self.preview_peaking.color = self.preview_peaking.color.next();
        self.set_status_message(format!(
            "对焦峰值颜色：{}",
            self.preview_peaking.color.label()
        ));
        if self.preview_peaking.mode.is_active() {
            self.refresh_adjust_preview(cx);
        }
        cx.notify();
    }

    /// 循环切换对焦峰值灵敏度（低 0.30 → 中 0.55 → 高 0.80 → 低）。
    pub fn cycle_focus_peaking_sensitivity(&mut self, cx: &mut Context<Self>) {
        let cur = self.preview_peaking.sensitivity;
        self.preview_peaking.sensitivity = if cur < 0.42 {
            0.55
        } else if cur < 0.72 {
            0.80
        } else {
            0.30
        };
        self.set_status_message(format!(
            "对焦峰值灵敏度：{}",
            self.preview_peaking.sensitivity_label()
        ));
        if self.preview_peaking.mode.is_active() {
            self.refresh_adjust_preview(cx);
        }
        cx.notify();
    }

    /// 暗部提亮预览开关的纯状态迁移（供 `toggle_shadow_boost` 与单测共用）：
    /// - 翻转 `preview_shadow_boost`；
    /// - 清空 `preview_full` / `preview_full_toned_params` / `preview_full_toned_request`、取消在途 1:1 解码并推进
    ///   `adjust_full_render_seq`，确保中性 RAW 在 1:1 下关闭暗部提亮时绝不滞留提亮后的全分辨率帧，也不被迟到帧覆盖；
    /// - 绝不触碰 `adjust`、`adjust_dirty` 或持久化库。
    pub(crate) fn apply_shadow_boost_toggle_state(&mut self) {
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

    /// 一键切换「暗部提亮」仅预览模式（Shift+S）：
    /// 绝不修改 `self.adjust`、`self.adjust_dirty` 或 `folder_db`，仅影响预览显示层。
    pub fn toggle_shadow_boost(&mut self, cx: &mut Context<Self>) {
        self.apply_shadow_boost_toggle_state();
        self.refresh_adjust_preview(cx);
        cx.notify();
    }

    /// 批量 / 粘贴的作用域：有选中 → 选中集 ∩ 筛选结果；无选中 → 只作用于焦点图。
    /// 绝不退化成「整个目录」（安全边界与批量文件操作同口径）。
    pub fn adjust_apply_scope(&self) -> Vec<usize> {
        let targets: Vec<usize> = adjust_targets(&self.selected_indices, &self.display_order)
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

    /// 仅套用 7 项色调到目标集（保留目标图各自原有的裁切，决策 A4）：逐张落库 + 记撤销 + 焦点图同步。
    pub fn apply_tone_to(
        &mut self,
        targets: &[usize],
        tone_source: &AdjustParams,
        verb: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            self.set_status_message("未选中照片");
            cx.notify();
            return;
        }
        self.adjust_before_change = None;
        let ops = super::engine_ops::apply_tone_batch(self, targets, tone_source);
        if !ops.is_empty() {
            self.op_journal.record(ops);
        }
        if let Some(path) = self.adjust_path.clone()
            && let Some(idx) = self.items.iter().position(|m| m.primary_path == path)
            && targets.contains(&idx)
        {
            self.adjust = self.adjust.with_tone_from(tone_source);
            self.adjust_dirty = false;
            self.sync_sliders(window, cx);
            self.request_adjust_preview(cx);
            if self.crop_mode {
                self.request_crop_canvas_render(false, cx);
            }
        }
        let n = targets.len();
        self.set_status_message(format!(
            "{verb}色调调整到 {n} 张（已保留各自裁切，Ctrl+Z 可撤销）"
        ));
        cx.notify();
    }

    /// 「套用到选中 N 张」按钮：只套用 7 项色调（不覆盖选中集各自的裁切，决策 A4）。
    pub fn apply_adjustments_to_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = self.adjust;
        let targets = adjust_targets(&self.selected_indices, &self.display_order);
        self.apply_tone_to(&targets, &params, "套用", window, cx);
    }

    /// 复制焦点图的色调调整参数到进程内剪贴板（不含裁切，决策 A4）
    pub fn copy_adjustments(&mut self) {
        if self
            .primary_selected_meta()
            .is_some_and(CaptureMeta::is_non_image)
        {
            self.set_status_message("视频与录音不支持色彩调整参数");
            return;
        }
        if self.adjust_path.is_none() {
            self.set_status_message("未选中照片");
            return;
        }
        self.adjust_clipboard = Some(self.adjust);
        self.set_status_message(format!(
            "已复制调整参数（{}）",
            describe_adjust(&self.adjust)
        ));
    }

    /// 粘贴色调到作用域（选中集 ∩ 筛选结果；无选中 = 焦点图），保留目标图裁切（决策 A4）
    pub fn paste_adjustments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(params) = self.adjust_clipboard else {
            self.set_status_message("剪贴板里没有调整参数（先按 Ctrl+Shift+C 复制）");
            cx.notify();
            return;
        };
        let targets = self.adjust_apply_scope();
        if targets.is_empty() {
            self.set_status_message("视频与录音不支持粘贴色彩调整参数");
            cx.notify();
            return;
        }
        self.apply_tone_to(&targets, &params, "粘贴", window, cx);
    }

    /// 复制当前裁切参数到进程内裁切剪贴板（独立于色调，决策 A4）
    pub fn copy_crop(&mut self) {
        let Some(meta) = self.primary_selected_meta() else {
            self.set_status_message("未选中照片");
            return;
        };
        let crop = if self.crop_mode {
            self.crop_draft
        } else {
            self.adjust.crop
        };
        let (ow, oh) = (
            meta.image_width.unwrap_or(4000),
            meta.image_height.unwrap_or(3000),
        );
        self.crop_clipboard = Some(crop);
        self.set_status_message(format!(
            "已复制裁切参数（{}）",
            describe_crop(&crop, ow, oh)
        ));
    }

    /// 粘贴裁切参数到作用域（保留目标图各自色调，决策 A4）
    pub fn paste_crop(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(crop) = self.crop_clipboard else {
            self.set_status_message("还没有复制裁切参数");
            cx.notify();
            return;
        };
        let targets = self.adjust_apply_scope();
        if targets.is_empty() {
            self.set_status_message("未选中照片");
            cx.notify();
            return;
        }
        self.adjust_before_change = None;
        let (ops, changed) = super::engine_ops::apply_crop_batch(self, &targets, crop);
        if !ops.is_empty() {
            self.op_journal.record(ops);
        }
        let applied_focus = self.adjust_path.as_ref().and_then(|path| {
            let idx = self.items.iter().position(|m| &m.primary_path == path)?;
            changed
                .iter()
                .find(|(ci, _)| *ci == idx)
                .map(|(_, c)| *c)
                .or_else(|| {
                    targets.contains(&idx).then(|| {
                        if crop.angle.abs() > 1e-4 {
                            let ow = self.items[idx].image_width.unwrap_or(4000).max(1);
                            let oh = self.items[idx].image_height.unwrap_or(3000).max(1);
                            photo_engine::crop::constrain_crop_to_image(&crop.sanitized(), ow, oh)
                        } else {
                            crop.sanitized()
                        }
                    })
                })
        });
        if let Some(applied_crop) = applied_focus {
            self.adjust = self.adjust.with_crop(applied_crop);
            self.crop_draft = self.adjust.crop;
            self.crop_session_origin = self.adjust.crop;
            self.crop_rotate_base = None;
            self.adjust_dirty = false;
            self.sync_crop_angle_slider(window, cx);
            self.request_adjust_preview(cx);
            if self.crop_mode {
                self.request_crop_canvas_render(false, cx);
            }
        }
        for (idx, target_crop) in changed {
            if let Some(meta) = self.items.get(idx).cloned()
                && meta.has_crop
                && let Some(src) = source_file_of(&meta)
            {
                super::engine_ops::refresh_cropped_thumb(
                    self,
                    meta.primary_path,
                    src,
                    target_crop,
                    cx,
                );
            }
        }
        let n = targets.len();
        self.set_status_message(format!("粘贴裁切参数到 {n} 张（Ctrl+Z 可撤销）"));
        cx.notify();
    }

    /// 保存当前参数为调整预设（自动命名「预设 N」；落配置文件，重启后仍在；预设不含裁切）
    pub fn save_adjust_preset(&mut self, cx: &mut Context<Self>) {
        let name = format!("预设 {}", self.app_config.adjust_presets.len() + 1);
        let preset = preset_from_params(name.clone(), &self.adjust);
        self.app_config.adjust_presets.push(preset);
        self.save_config();
        self.set_status_message(format!(
            "已保存调整预设「{name}」（{}）",
            preset_chip_label(
                &self.app_config.adjust_presets[self.app_config.adjust_presets.len() - 1]
            )
        ));
        cx.notify();
    }

    /// 套用某个调整预设到作用域（仅套用 7 项色调，保留各图裁切，决策 A4），可 Ctrl+Z 撤销
    pub fn apply_adjust_preset(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(preset) = self.app_config.adjust_presets.get(index).cloned() else {
            self.set_status_message("预设不存在（可能已被删除）");
            cx.notify();
            return;
        };
        let params = AdjustParams {
            exposure: preset.exposure,
            contrast: preset.contrast,
            saturation: preset.saturation,
            shadows: preset.shadows,
            highlights: preset.highlights,
            temperature: preset.temperature,
            tint: preset.tint,
            ..Default::default()
        };
        let targets = self.adjust_apply_scope();
        let verb = format!("套用预设「{}」的", preset.name);
        self.apply_tone_to(&targets, &params, &verb, window, cx);
    }

    /// 读取 `edit.preset` 插件绑定的只读调色预设（驱动 `declarative_preset`）。
    /// 参数按 `AdjustPreset::clamped` 同口径钳制，不写入用户配置预设列表。
    pub fn plugin_adjust_presets(&self) -> Vec<photo_config::AdjustPreset> {
        photo_plugins::edit::preset::collect(&self.plugin_manager.capabilities())
    }

    /// 套用插件只读调色预设到作用域（与配置预设同样的刷新与落盘流程，可 Ctrl+Z 撤销）。
    pub fn apply_plugin_adjust_preset(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let presets = self.plugin_adjust_presets();
        let Some(preset) = presets.get(index).cloned() else {
            self.set_status_message("插件预设不存在（插件可能已禁用）");
            cx.notify();
            return;
        };
        let params = AdjustParams {
            exposure: preset.exposure,
            contrast: preset.contrast,
            saturation: preset.saturation,
            shadows: preset.shadows,
            highlights: preset.highlights,
            temperature: preset.temperature,
            tint: preset.tint,
            ..Default::default()
        };
        let targets = self.adjust_apply_scope();
        let verb = format!("套用插件预设「{}」的", preset.name);
        self.apply_tone_to(&targets, &params, &verb, window, cx);
    }

    /// 删除某个调整预设（落配置文件）
    pub fn delete_adjust_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.app_config.adjust_presets.len() {
            return;
        }
        let removed = self.app_config.adjust_presets.remove(index);
        self.save_config();
        self.set_status_message(format!("已删除调整预设「{}」", removed.name));
        cx.notify();
    }

    /// 当前参数命中的预设下标（chip 选中态 / 删除按钮的判据）
    pub fn current_adjust_preset(&self) -> Option<usize> {
        preset_index_for_params(&self.app_config.adjust_presets, &self.adjust)
    }

    /// 沿用「可见顺序里的上一张」的色调调整参数（不覆盖目标裁切，决策 A4）
    pub fn reuse_previous_adjustments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prev) = previous_in_order(self.primary_selected_index(), &self.display_order)
        else {
            self.set_status_message("没有上一张可沿用");
            cx.notify();
            return;
        };
        let Some(prev_path) = self.items.get(prev).map(|m| m.primary_path.clone()) else {
            return;
        };
        let params = super::engine_ops::load_adjustments(self, &prev_path);
        let targets = self.adjust_apply_scope();
        self.apply_tone_to(&targets, &params, "沿用上一张的", window, cx);
    }

    /// 重扫后调用：焦点图若已不在列表里（源文件被外部删除），把预览 / 调整槽位一起清掉。
    ///
    /// 不清的话面板还挂着那张已经不存在的图（预览图、直方图、掩码、调整参数都是它）。
    pub fn prune_preview_if_absent(&mut self) {
        if let Some((media_path, _, _)) = self.media_preview_path.as_ref()
            && !self.items.iter().any(|m| m.primary_path == *media_path)
        {
            self.media_preview_path = None;
            self.cancel_media_preview_load();
        }
        if let Some(failed_path) = self.media_preview_failed.as_ref()
            && !self.items.iter().any(|m| m.primary_path == *failed_path)
        {
            self.media_preview_failed = None;
        }
        let Some((path, _)) = self.preview_image.as_ref() else {
            return;
        };
        let path = path.clone();
        if self.items.iter().any(|m| m.primary_path == path) {
            return;
        }
        self.cancel_all_preview_loads();
        self.preview_image = None;
        self.preview_full = None;
        self.preview_full_toned_params = None;
        self.preview_full_toned_request = None;
        self.preview_histogram = None;
        self.preview_base_histogram = None;
        self.preview_clip_mask = None;
        self.preview_peaking_mask = None;
        self.preview_base_image = None;
        self.denoised_preview = None;
        self.denoise_compare_original = false;
        self.denoise_cancel.store(true, Ordering::Relaxed);
        self.adjust_path = None;
        self.adjust = AdjustParams::default();
        self.adjust_preview_toned = false;
        self.adjust_preview_16bit = false;
        self.adjust_dirty = false;
        self.adjust_before_change = None;
        self.crop_mode = false;
        self.crop_draft = CropParams::default();
        self.crop_session_origin = CropParams::default();
        self.crop_rotate_base = None;
        self.crop_drag = CropDragState::None;
        self.crop_hover = None;
        self.crop_straighten_tool = false;
        if let Some((_, old)) = self.crop_canvas_image.take() {
            self.pending_drop_crop_images.push(old);
        }
        self.crop_canvas_geom_key = None;
        self.crop_canvas_pending = None;
        self.reset_subject_review_for_photo();
    }

    /// Ctrl+Z 的统一入口：带 folder_db 撤销（调整参数类 op 要写回库；文件类 op 不受影响）
    pub fn undo_last_op(&mut self) -> Vec<photo_engine::undo::UndoOutcome> {
        self.op_journal.take().undo(self.folder_db.as_ref())
    }

    /// 单张改动的撤销快照：一次「未落盘的连续改动」开始时记下改前值。
    /// 落盘（flush_adjustments）时据此写一条 UndoOp::Adjust —— 拖动一次只记一条，
    /// 不是每帧一条（否则撤销栈会被拖动过程淹没）。
    fn note_adjust_before_change(&mut self) {
        if !self.adjust_dirty {
            self.adjust_before_change = Some(self.adjust);
        }
    }

    /// 键盘微调（[ / ]）：在当前值上叠加 delta，之后走与滑杆**完全相同**的量化 / 钳制 /
    /// 落盘 / 预览重算路径（不另开一条写入逻辑，避免两处口径漂移）。
    pub fn nudge_adjust(
        &mut self,
        field: AdjustField,
        delta: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.adjust;
        field.apply(&mut next, field.slider_value(&self.adjust) + delta);
        if next == self.adjust {
            return;
        }
        self.note_adjust_before_change();
        self.adjust = next;
        self.sync_one_slider(field, window, cx);
        self.on_adjust_changed(cx);
    }

    /// before/after：按住反斜杠切到「未调整母版」。没调整时预览本来就是原图，不必动。
    pub fn set_before_after(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.before_after_held == held {
            return;
        }
        self.before_after_held = held;
        if held {
            self.ensure_base_preview(cx);
        }
        cx.notify();
    }

    /// 确保当前焦点图的未调整母版已备好（before/after 首次按住时后台加载一次）。
    fn ensure_base_preview(&mut self, cx: &mut Context<Self>) {
        if self.adjust.is_neutral() && !self.preview_shadow_boost {
            return;
        }
        let Some(path) = self.adjust_path.clone() else {
            return;
        };
        if self
            .preview_base_image
            .as_ref()
            .is_some_and(|(p, _)| p == &path)
        {
            return;
        }
        let Some(meta) = self.items.iter().find(|m| m.primary_path == path) else {
            return;
        };
        let Some(source) = source_file_of(meta) else {
            return;
        };
        super::engine_ops::load_preview_base_image(
            cx.entity(),
            self.image_manager.clone(),
            path,
            source,
            self.preview_cancel.clone(),
            cx,
        );
    }

    /// 把内存参数写回滑杆（装载/重置后用，避免滑杆显示与参数不一致）
    fn sync_sliders(&self, window: &mut Window, cx: &mut Context<Self>) {
        for field in AdjustField::ALL {
            self.sync_one_slider(field, window, cx);
        }
    }

    fn sync_one_slider(&self, field: AdjustField, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sliders) = &self.adjust_sliders else {
            return;
        };
        let entity = sliders.entity(field).clone();
        let value = field.slider_value(&self.adjust);
        entity.update(cx, |slider, cx| slider.set_value(value, window, cx));
    }
}

impl Drop for AppState {
    /// 退出前兜底：350ms 去抖还没到期就关窗时，未落盘的一笔在这里写回。
    fn drop(&mut self) {
        self.cancel_all_preview_loads();
        self.embed_extract_cancel.store(true, Ordering::Relaxed);
        for dl in &self.plugins_ui.download_tasks {
            dl.cancel.store(true, Ordering::Relaxed);
        }
        for job in &self.active_plugin_jobs {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.remember_current_browse_position();
        self.flush_browse_position();
        self.flush_adjustments();
        // 退出前将 `host.settings.set` 写入的插件设置变更落盘，避免来不及刷盘即退出。
        if !self.sync_plugin_settings_if_dirty() {
            crate::state::engine_ops::plugins::sync_plugin_settings_from_host(self);
        }
        // 退出前结束独立推理服务，避免留下 broker 子进程与临时 Socket 目录。
        unregister_recognizer_resident_flag(&self.recognizer);
        photo_plugin::broker::shutdown_broker();
    }
}

/// 读取便携配置（缺失/损坏回退默认）。启动与 AppState 共用同一份加载逻辑。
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

/// 写入宿主识别上下文（内置资产目录、名录库与各插件设置），供独立视觉编码器
/// （`BioClipVisualEncoder`）与推理服务转发路径使用，路径口径与 `photo-recognize` 装配处一致。
fn sync_recognition_host_context(plugins_config: &photo_config::PluginsConfig) {
    let builtin_data_dir = data_root()
        .map(|r| r.join("data"))
        .unwrap_or_else(|| PathBuf::from("data"));
    let catalog_db = builtin_data_dir.join("bird_catalog.db");
    photo_plugin::set_recognition_host_context(photo_plugin::RecognitionHostContext {
        builtin_data_dir: Some(builtin_data_dir),
        catalog_db: Some(catalog_db),
        plugin_settings: plugins_config.settings.clone(),
    });
}

/// `data_root` 的纯逻辑实现（委托 `photo_config::data_root_from`，供单测校验）。
#[cfg(test)]
fn data_root_from(
    env_dir: Option<std::ffi::OsString>,
    current_exe: Option<&std::path::Path>,
    dev_starts: &[PathBuf],
) -> Option<PathBuf> {
    photo_config::data_root_from(env_dir, current_exe, dev_starts)
}

/// 全局物种索引库（`global.db`）的存储目录。
///
/// 统一落在可写用户配置目录（`photo_config::config_dir()`，默认 `~/.config/pt`，
/// 遵循 `PHOTO_CONFIG_DIR` / `XDG_CONFIG_HOME`），绝不写入 `data_root()`：
/// AppImage 运行时 `$APPDIR` 为只读 SquashFS，往 `data_root()/data` 建库会触发 EROFS。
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

impl AppState {
    pub fn new() -> Self {
        let app_config = load_app_config();
        let favorite_dirs = app_config.favorite_dirs.iter().map(PathBuf::from).collect();
        let recent_dirs = app_config
            .recent_directories
            .iter()
            .map(PathBuf::from)
            .collect();
        let left_panel_width = app_config.left_panel_width.clamp(200, 480) as f32;
        let right_panel_width = (app_config.right_panel_width as f32)
            .clamp(RIGHT_PANEL_MIN_WIDTH, RIGHT_PANEL_MAX_WIDTH);
        let bottom_panel_height = (app_config.bottom_panel_height as f32)
            .clamp(BOTTOM_PANEL_MIN_HEIGHT, BOTTOM_PANEL_MAX_HEIGHT);
        let smart_views_collapsed = app_config.smart_views_collapsed;

        let global_db = open_global_db();
        // 视图扫描模式的初值 = 配置默认（真正权威的值由 start_scan 每次记录）
        let scan_recursive = app_config.include_subdirectories;
        // 「保存到电脑」目标目录记忆（T2 的 AppConfig.copy_dir）：None 就保持未选择，
        // 首次使用必须由用户显式挑一个目录，不替用户默认写回扫描源附近。
        let copy_dest = app_config.copy_dir.clone().map(PathBuf::from);

        let mut criteria = default_filter_criteria();
        criteria.review_threshold = app_config.recognition_review_threshold;
        criteria.review_gap_threshold = app_config.recognition_review_gap_threshold;

        let has_global_history = global_db.as_ref().is_some_and(|gdb| {
            gdb.distinct_folder_count().is_ok_and(|c| c > 0)
                || gdb.imported_summary().is_ok_and(|s| s.total_records > 0)
        });
        let plugin_manager =
            photo_plugin::PluginManager::discover(&app_config.plugins, has_global_history);
        sync_recognition_host_context(&app_config.plugins);
        photo_plugins::metadata::exif_provider::sync_from_capabilities(
            &plugin_manager.capabilities(),
        );
        photo_plugins::geo::region_provider::sync_from_registry(&plugin_manager.registry);
        photo_plugins::decode::provider::sync_from_registry(&plugin_manager.registry);
        let plugin_generation = plugin_manager.generation();
        crate::state::plugin_library::ensure_backend();
        crate::state::engine_ops::plugins::ensure_host_service_listeners();
        let mut plugin_runtime = photo_plugin::PluginRuntime::default();
        Self::sync_plugin_runtime(&mut plugin_runtime, &plugin_manager.registry);
        let mut plugins_ui = crate::state::engine_ops::plugins::PluginsDialogState::default();
        plugins_ui.remote_registry = photo_plugin::builtin_default_registry();

        let recognizer: SharedRecognizer = Arc::new(parking_lot::Mutex::new(None));
        let recognizer_resident = Arc::new(AtomicBool::new(false));
        register_recognizer_resident_flag(&recognizer, recognizer_resident.clone());

        let mut state = Self {
            settings_tab: SettingsTab::General,
            current_dir: None,
            items: Vec::new(),
            folder_db: None,
            global_db,
            recognizer,
            recognizer_resident,
            app_config,
            image_manager: ImageManager::new(None),
            thumb_image_cache: None,
            preview_original_cache: None,
            op_journal: OpJournal::new(),
            browse_loaded_generation: None,
            browse_save_seq: 0,
            browse_dirty: false,
            _browse_observer: None,
            batch_target_dir: None,
            rename_template_input: None,
            batch_ignore_filter: false,
            batch_result: None,
            lens_filter_select: None,
            species_filter_select: None,
            date_filter_select: None,
            _lens_filter_sub: None,
            _species_filter_sub: None,
            _date_filter_sub: None,
            filter_options_generation: 0,
            recognizer_last_used: Instant::now(),
            context_menu: None,
            context_menu_scroll: ScrollHandle::new(),

            pipeline_version: 0,
            criteria,
            sort_by: SortBy::FileName,
            sort_direction: SortDirection::Ascending,
            display_order: Vec::new(),
            stack_groups: Vec::new(),

            selected_indices: Vec::new(),
            anchor_index: None,

            view_mode: ViewMode::Grid,
            view_before_slideshow: ViewMode::Grid,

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
            preview_zoom: 1.0,
            preview_pan: (0.0, 0.0),
            show_bbox: true,
            show_focus: false,
            show_clipping: false,
            preview_peaking: photo_engine::peaking::FocusPeakingConfig::default(),
            preview_peaking_mask: None,
            preview_shadow_boost: false,
            lights_out: crate::theme::LightsOutMode::Off,
            lights_out_toast: None,
            lights_out_toast_gen: 0,
            capture_highlights: HashMap::new(),
            lifer_paths: HashSet::new(),
            protected_count: 0,
            discovery_toast: None,
            discovery_toast_gen: 0,
            preview_viewport_size: None,
            preview_image_rect: None,
            preview_drag_start: None,
            region_select: false,
            region_shift_held: false,
            region_drag_start: None,
            region_bbox: None,
            region_recognizing: false,
            region_recog_gen: 0,
            pending_select_path: None,

            adjust: AdjustParams::default(),
            adjust_path: None,
            adjust_dirty: false,
            adjust_persist_seq: 0,
            adjust_render_seq: 0,
            adjust_preview_toned: false,
            adjust_preview_16bit: false,
            preview_histogram: None,
            preview_base_histogram: None,
            preview_clip_mask: None,
            before_after_held: false,
            preview_base_image: None,
            adjust_sliders: None,
            adjust_clipboard: None,
            adjust_before_change: None,

            crop_mode: false,
            crop_draft: CropParams::default(),
            crop_session_origin: CropParams::default(),
            crop_rotate_base: None,
            crop_drag: CropDragState::None,
            crop_hover: None,
            crop_straighten_tool: false,
            crop_guide: CropGuideMode::RuleOfThirds,
            crop_guide_orientation: 0,
            crop_guide_visibility: CropOverlayVisibility::Always,
            crop_angle_slider: None,
            _crop_angle_sub: None,
            crop_custom_ratio_open: false,
            crop_custom_w_input: None,
            crop_custom_h_input: None,
            crop_clipboard: None,
            crop_canvas_image: None,
            pending_drop_crop_images: Vec::new(),
            crop_canvas_geom_key: None,
            crop_canvas_seq: 0,
            crop_canvas_settle_seq: 0,
            crop_canvas_in_flight: false,
            crop_canvas_pending: None,
            cropped_thumbs: HashMap::new(),
            cropped_thumbs_in_flight: HashSet::new(),
            media_thumb_paths: HashMap::new(),
            media_preview_path: None,
            media_preview_request: None,
            media_preview_failed: None,
            media_preview_cancel: Arc::new(AtomicBool::new(false)),

            slideshow_pos: 0,
            slideshow_paused: false,

            dock_area: None,
            left_panel_width,
            right_panel_width,
            filter_bar_expanded: false,
            grid_columns: 4,
            grid_scroll: UniformListScrollHandle::new(),
            grid_viewport_size: None,
            filmstrip_scroll: ScrollHandle::new(),
            filmstrip_item_sizes: std::rc::Rc::new(Vec::new()),
            filmstrip_synced: std::cell::Cell::new(None),
            grid_synced: std::cell::Cell::new(None),
            plugin_modal_scroll: ScrollHandle::new(),
            layout_save_generation: 0,
            _dock_subscription: None,

            scan_generation: 0,
            is_scanning: false,
            scan_stage: None,
            scan_done: 0,
            scan_total: 0,
            scan_cancel: Arc::new(AtomicBool::new(false)),
            scan_recursive,
            scan_skip_raw: false,
            scan_skip_raw_reason: ScanSkipRawReason::None,
            scan_removable_device: None,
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
            quick_identify_active: Arc::new(AtomicUsize::new(0)),

            tagger_engine: Arc::new(parking_lot::Mutex::new(None)),
            is_tagging: false,
            tagging_done: 0,
            tagging_total: 0,
            tagging_cancel: Arc::new(AtomicBool::new(false)),
            image_denoiser: Arc::new(parking_lot::Mutex::new(None)),
            image_upscaler: Arc::new(parking_lot::Mutex::new(None)),
            is_denoising: false,
            denoise_done_tiles: 0,
            denoise_total_tiles: 0,
            denoise_cancel: Arc::new(AtomicBool::new(false)),
            denoised_preview: None,
            denoise_compare_original: false,

            status_message: None,
            active_dialog: None,
            import_session: None,

            favorite_dirs,
            recent_dirs,
            subdirs: Vec::new(),
            focus_handle: None,
            accent_input: None,
            font_input: None,
            font_select: None,
            _font_select_sub: None,
            sort_select: None,
            grid_cols_select: None,
            _sort_select_sub: None,
            _grid_cols_select_sub: None,
            export: ExportDraft::default(),
            export_dest_input: None,
            export_template_input: None,
            export_quality_slider: None,
            _export_quality_sub: None,
            is_exporting: false,
            gps_place_cache: HashMap::new(),
            gps_resolving: std::collections::HashSet::new(),
            export_done: 0,
            export_total: 0,
            export_current: String::new(),
            export_cancel: Arc::new(AtomicBool::new(false)),
            export_results: Vec::new(),

            copy: CopyDraft {
                // 默认「可见范围」：不选中也能整目录保存，符合卡 → 电脑的常见动线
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
            is_copying: false,
            copy_done: 0,
            copy_total: 0,
            copy_current: String::new(),
            copy_cancel: Arc::new(AtomicBool::new(false)),
            copy_cancelled: false,
            copy_results: Vec::new(),
            removable_drives: Vec::new(),

            selected_subject_index: None,
            subject_review_focus: false,
            subject_crop_image: None,
            subject_crop_request: None,
            subject_cluster_species: None,
            subject_cluster_crops: HashMap::new(),
            subject_cluster_crop_request: None,
            subject_delete_confirm: None,
            review_scroll: ScrollHandle::new(),
            info_scroll: ScrollHandle::new(),
            adjust_scroll: ScrollHandle::new(),
            copy_scroll: ScrollHandle::new(),
            info_exif_expanded: true,
            pending_activate_review_panel: false,
            pending_focus_root: false,

            search_input: None,
            _search_input_sub: None,
            keyword_input: None,
            compare_mode: false,
            compare_secondary_path: None,
            compare_secondary_image: None,
            compare_secondary_request: None,
            compare_secondary_cancel: Arc::new(AtomicBool::new(false)),
            viewing_popover_open: false,

            photo_embeddings: HashMap::new(),
            semantic_prototypes: None,
            semantic_backend: Arc::new(parking_lot::Mutex::new(None)),
            semantic_text_encoder_absent: false,
            semantic_query_seq: 0,
            semantic_text_query_vec: None,
            semantic_bar_expanded: false,
            semantic_chips: Vec::new(),
            similarity_target: None,
            semantic_matches: HashMap::new(),
            is_extracting_embeddings: false,
            embed_extract_done: 0,
            embed_extract_total: 0,
            embed_extract_cancel: Arc::new(AtomicBool::new(false)),

            bottom_panel_height,
            smart_views_collapsed,
            import_menu_open: false,
            media_menu_open: false,
            cull_menu_open: false,
            organize_menu_open: false,
            export_menu_open: false,
            overflow_menu_open: false,
            task_center_open: false,
            command_palette_input: None,
            _command_palette_sub: None,
            command_palette_query: String::new(),
            command_palette_selected: 0,
            command_palette_scroll: ScrollHandle::new(),
            pending_focus_command_palette: false,
            task_console_scroll: ScrollHandle::new(),
            task_started_at: std::cell::RefCell::new(HashMap::new()),
            plugin_manager,
            plugin_generation,
            plugin_lifecycle_gate: crate::state::engine_ops::plugins::PluginLifecycleGate::default(
            ),
            plugin_runtime,
            audio_recognizer: Arc::new(parking_lot::Mutex::new(None)),
            audio_recognize_active: Arc::new(AtomicUsize::new(0)),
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
        };
        state.run_plugin_startup_automations();
        state
    }

    // ── 导出弹窗（§9.10：预设 / 长边 / 质量 / 命名模板 / 目标目录）──

    /// 统一弹窗打开入口：当独立导入工作区处于打开态时，禁止其他模态弹窗将其覆写摘离渲染树。
    pub fn try_open_dialog(&mut self, dialog: ActiveDialog) -> bool {
        if self.active_dialog == Some(ActiveDialog::Import) && dialog != ActiveDialog::Import {
            return false;
        }
        self.active_dialog = Some(dialog);
        true
    }

    /// 打开导出弹窗：预填目标目录（配置记忆 → 否则 `<当前目录>/exports`）与草稿参数。
    /// 目录里一张照片都没有时只提示，不开空弹窗。
    pub fn open_export_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_dialog == Some(ActiveDialog::Import) {
            return;
        }
        if self.items.is_empty() {
            self.set_status_message("导出失败：当前目录没有照片");
            cx.notify();
            return;
        }
        // 目标目录：上次用过的（配置）→ 否则当前目录下 exports/
        if self.export.dest_dir.trim().is_empty() {
            self.export.dest_dir = self
                .app_config
                .export_dir
                .clone()
                .or_else(|| {
                    self.current_dir
                        .as_ref()
                        .map(|d| d.join("exports").to_string_lossy().to_string())
                })
                .unwrap_or_default();
        }
        // 上一批的逐文件结果不带到新一次导出里
        self.export_results.clear();
        self.ensure_export_quality_slider(window, cx);
        self.sync_export_inputs(window, cx);
        self.try_open_dialog(ActiveDialog::Export);
        cx.notify();
    }

    // ── 批量重命名弹窗（§9.10）──

    /// 打开批量重命名弹窗：没有照片时只提示，不开空弹窗。
    /// 模板输入框懒创建（需要 Window），默认给一个能直接跑通的模板。
    pub fn open_rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_dialog == Some(ActiveDialog::Import) {
            return;
        }
        if self.items.is_empty() {
            self.set_status_message("重命名失败：当前目录没有照片");
            cx.notify();
            return;
        }
        if self.rename_template_input.is_none() {
            self.rename_template_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("{name}_{date}_{seq}（留空 = 不做任何改动）")
            }));
        }
        // 每次打开都重置成默认模板：上一次的输入不带到新一次（与导出口径一致）
        if let Some(input) = self.rename_template_input.clone() {
            input.update(cx, |input_state, cx| {
                input_state.set_value("", window, cx);
            });
        }
        self.try_open_dialog(ActiveDialog::Rename);
        cx.notify();
    }

    // ── Wave 2 / P1-6：足迹地图、历史记录逆向导入与模板化归档导出 ──

    /// 懒创建质量滑杆（1-100 步进 1）并接 Change 事件——滑杆是真实控件，
    /// 值直接落草稿（`{quality}` 只在执行时才钳制）。
    pub fn ensure_export_quality_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_quality_slider.is_some() {
            return;
        }
        let slider = cx.new(|_| SliderState::new().min(1.0).max(100.0).step(1.0));
        let sub = cx.subscribe(&slider, |state, _, event, cx| {
            if let SliderEvent::Change(value) = event {
                let quality = value.start().round().clamp(1.0, 100.0) as u8;
                if quality != state.export.quality {
                    state.export.quality = quality;
                    cx.notify();
                }
            }
        });
        self.export_quality_slider = Some(slider);
        self._export_quality_sub = Some(sub);
        self.sync_export_quality_slider(window, cx);
    }

    /// 把草稿的四个参数写进两个输入框与质量滑杆
    ///（打开弹窗、点预设、或从配置重载后调用，避免控件显示与草稿不一致）。
    pub fn sync_export_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dest = self.export.dest_dir.clone();
        if let Some(input) = self.export_dest_input.clone() {
            input.update(cx, |input_state, cx| {
                input_state.set_value(dest, window, cx);
            });
        }
        let template = self.export.template.clone();
        if let Some(input) = self.export_template_input.clone() {
            input.update(cx, |input_state, cx| {
                input_state.set_value(template, window, cx);
            });
        }
        self.sync_export_quality_slider(window, cx);
    }

    /// 把草稿质量写回滑杆。
    pub fn sync_export_quality_slider(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slider) = self.export_quality_slider.clone() else {
            return;
        };
        let value = self.export.quality.clamp(1, 100) as f32;
        slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
    }

    /// 把两个输入框的当前文本同步进草稿（点「开始导出」前调用；滑杆走事件订阅）。
    pub fn read_export_inputs(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = self.export_dest_input.clone() {
            self.export.dest_dir = input.read(cx).value().to_string();
        }
        if let Some(input) = self.export_template_input.clone() {
            self.export.template = input.read(cx).value().to_string();
        }
    }

    // ── 右键菜单（§13.4）──

    /// 把「主选中」定位到右键命中的照片，但**保留多选**。
    ///
    /// 右键动作分发以前无条件 select_single(命中项)：批量选中 5 张后右键其中一张点
    /// 「识别 / 移至回收站 / 旗标」，作用域被塌成 1 张（用户报的 bug）。正确语义与
    /// 资源管理器一致——命中项已在选中集里 → 整个选中集照旧，只把 anchor 移到它身上；
    /// 不在选中集里 → 单选到它。anchor 必须跟着走，否则「在预览中打开」「复制图片到
    /// 剪贴板」这类只作用于一张的动作会落到选中集里另一张（anchor ?? 末尾）身上。
    pub fn focus_selection_on(&mut self, item_idx: usize) {
        let previous_primary = self.primary_selected_index();
        if self.selected_indices.contains(&item_idx) {
            self.anchor_index = Some(item_idx);
        } else {
            self.select_single(item_idx);
        }
        self.sync_region_overlay_to_selection(previous_primary);
    }

    /// 右键菜单上**批量动作会作用于几张照片**：命中项已在选中集里 = 整个选中集，
    /// 否则 1。必须与 apply_context_menu_action 实际作用范围一致——动作走
    /// mark_indices()（网格/预览态 = 选中集），菜单文案按这个数生成。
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

    /// 右键「复制文件路径」要复制的路径：命中项在选中集里且多选 → 整个选中集
    /// （按显示顺序，一行一个）；否则只有命中那一张。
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

    fn append_plugin_context_menu_items(
        &self,
        items: &mut Vec<crate::model::context_menu::MenuItem>,
    ) -> Vec<crate::model::context_menu::PluginContextAction> {
        use crate::model::context_menu::{ContextMenuAction, MenuItem, PluginContextAction};
        let caps = self.plugin_manager.capabilities();
        let mut plugin_actions: Vec<PluginContextAction> = Vec::new();
        for a in caps.actions_for(photo_plugin::ActionGroupId::PhotoContextMenu) {
            if !self.evaluate_visible_when(a.decl.visible_when.as_deref(), true) {
                continue;
            }
            let pres =
                crate::views::plugin_ui::cached_action_presentation(&a.plugin_id, &a.decl.id);
            if pres.as_ref().is_some_and(|p| p.visible == Some(false)) {
                continue;
            }
            let label = pres
                .as_ref()
                .and_then(|p| p.label.clone())
                .unwrap_or_else(|| a.decl.label.clone());
            let disabled = !self.evaluate_action_when(a.decl.effective_enable_when(), true)
                || pres.as_ref().is_some_and(|p| p.enabled == Some(false));
            let idx = plugin_actions.len();
            plugin_actions.push(PluginContextAction {
                plugin_id: a.plugin_id.clone(),
                action_id: a.decl.id.clone(),
                command: a.decl.command.clone(),
                label: label.clone(),
                icon: a.decl.icon.clone(),
            });
            items.push(MenuItem {
                label,
                action: ContextMenuAction::PluginAction(idx),
                disabled,
            });
        }
        plugin_actions
    }

    /// 当前已打开目录是否位于可移动存储设备（SD 卡 / CF / 读卡器）。
    ///
    /// 严禁把「禁用 RAW 解码插件」误判为只读可移动设备。
    pub fn is_current_dir_removable(&self) -> bool {
        self.scan_removable_device.is_some()
            || self.current_dir.as_deref().is_some_and(|dir| {
                self.removable_drives
                    .iter()
                    .any(|d| dir.starts_with(&d.path))
            })
    }

    /// 无锁查询常驻识别器当前是否已装配到内存（严禁在 UI 线程加锁 `state.recognizer`）。
    pub fn is_recognizer_resident(&self) -> bool {
        self.recognizer_resident.load(Ordering::Acquire)
    }

    /// 递增图库内容修订号（照片列表/元数据/识别/关键词/标签/画质变更时调用，触发插件快照按需刷新）。
    pub fn bump_library_content_revision(&mut self) {
        self.library_content_revision = self.library_content_revision.wrapping_add(1);
    }

    /// 递增 Lifer 新种集合修订号。
    pub fn bump_lifer_revision(&mut self) {
        self.lifer_revision = self.lifer_revision.wrapping_add(1);
    }

    /// 在当前界面状态上构建 [`photo_plugin::ConditionContext`] 并执行闭包。
    pub fn with_condition_context<R>(
        &self,
        has_target_photo: bool,
        f: impl FnOnce(&photo_plugin::ConditionContext<'_>) -> R,
    ) -> R {
        let caps = self.plugin_manager.capabilities();
        let active_kind = self
            .primary_selected_meta()
            .map(CaptureMeta::effective_media_kind);
        let has_unrecognized = self
            .items
            .iter()
            .any(|m| m.taxon_name.as_deref().is_none_or(|t| t.trim().is_empty()));
        let has_review_items = crate::model::filter::review_queue_summary(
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
            has_active_filters: has_active_filters(&self.criteria),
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

    /// 统一求值插件 `ui.action` 的 `when` / `enable_when` 门控条件：返回 `true` 表示当前上下文允许执行。
    ///
    /// - `has_target_photo`：右键菜单等带显式目标照片的上下文传 `true`，即使未提前勾选也满足 `has_selection`。
    /// - 供 `HeaderPrimaryToolbar`、`HeaderImportMenu`、`PhotoContextMenu`、`filter_bar`、HUD 与命令面板统一消费。
    pub fn evaluate_action_when(&self, when: Option<&str>, has_target_photo: bool) -> bool {
        self.evaluate_action_when_reason(when, has_target_photo)
            .is_none()
    }

    /// 统一求值插件动作 `when` / `enable_when` 不可用原因；返回 `None` 表示可用。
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

    /// 飞版（`pose:in_flight`）筛选当前是否激活（兼容旧 `bif_only` 与规范 `tag_filter`）。
    pub fn is_bif_filter_active(&self) -> bool {
        self.criteria.bif_only
            || self
                .criteria
                .tag_filter
                .iter()
                .any(|t| t == photo_domain::TAG_KEY_IN_FLIGHT)
    }

    /// 切换飞版（`pose:in_flight`）筛选，统一写入 `criteria.tag_filter` 并清掉旧 `bif_only`。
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

    /// 打开照片右键菜单（x/y 是**窗口坐标**，与 MouseDownEvent.position 同口径）。
    pub fn open_photo_context_menu(
        &mut self,
        x: f32,
        y: f32,
        target: String,
        cx: &mut Context<Self>,
    ) {
        use crate::model::context_menu::{
            ContextMenuCapabilities, initial_selection, media_menu_items_with_caps,
        };
        // 命中的照片若已在选中集里，菜单上的批量动作就是对整批生效——文案随之变化
        let affected = self.context_menu_scope_count(&target);
        let kind = self
            .items
            .iter()
            .find(|m| m.primary_path == target)
            .map(CaptureMeta::effective_media_kind)
            .unwrap_or_else(|| photo_domain::MediaKind::from_path(std::path::Path::new(&target)));
        let caps = self.plugin_manager.capabilities();
        let menu_caps = ContextMenuCapabilities {
            has_recognition: caps.has_any_recognition,
            has_visual_embedder: !caps
                .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
                .is_empty(),
        };
        let mut items = media_menu_items_with_caps(
            self.view_mode == ViewMode::Preview,
            affected,
            kind,
            menu_caps,
        );
        let plugin_actions = self.append_plugin_context_menu_items(&mut items);
        self.context_menu = Some(PhotoContextMenu {
            x,
            y,
            target,
            selected: initial_selection(&items),
            items,
            plugin_actions,
        });
        cx.notify();
    }

    /// 预览画布上右键命中已有主体框时打开右键菜单：顶部附带「修正主体 #N 物种」与「删除主体框 #N」（`Ctrl+Z` 可撤销）。
    pub fn open_subject_context_menu(
        &mut self,
        x: f32,
        y: f32,
        target: String,
        subject_index: u32,
        cx: &mut Context<Self>,
    ) {
        use crate::model::context_menu::{
            ContextMenuAction, ContextMenuCapabilities, MenuItem, initial_selection,
            photo_menu_items_with_caps,
        };
        let affected = self.context_menu_scope_count(&target);
        let caps = self.plugin_manager.capabilities();
        let menu_caps = ContextMenuCapabilities {
            has_recognition: caps.has_any_recognition,
            has_visual_embedder: !caps
                .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
                .is_empty(),
        };
        let mut items = Vec::with_capacity(17);
        items.push(MenuItem {
            label: format!("修正主体 #{} 物种", subject_index + 1),
            action: ContextMenuAction::CorrectSubject(subject_index),
            disabled: false,
        });
        items.push(MenuItem {
            label: format!("删除主体框 #{}", subject_index + 1),
            action: ContextMenuAction::DeleteSubject(subject_index),
            disabled: false,
        });
        items.extend(photo_menu_items_with_caps(
            self.view_mode == ViewMode::Preview,
            affected,
            menu_caps,
        ));
        let plugin_actions = self.append_plugin_context_menu_items(&mut items);
        self.context_menu = Some(PhotoContextMenu {
            x,
            y,
            target,
            selected: initial_selection(&items),
            items,
            plugin_actions,
        });
        cx.notify();
    }

    /// 关闭右键菜单（Esc / 点空白 / 执行完动作）。
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    /// 键盘上下移动高亮项（跳过置灰项，边界停住），并让滚动跟随选中项。
    pub fn move_context_menu_selection(&mut self, delta: i32) {
        if let Some(menu) = &mut self.context_menu {
            menu.selected =
                crate::model::context_menu::move_selection(&menu.items, menu.selected, delta);
            self.context_menu_scroll.scroll_to_item(menu.selected);
        }
    }

    /// 当前高亮项对应的动作与目标（置灰项返回 None）。
    pub fn selected_context_menu_action(
        &self,
    ) -> Option<(crate::model::context_menu::ContextMenuAction, String)> {
        let menu = self.context_menu.as_ref()?;
        let item = menu.items.get(menu.selected)?;
        (!item.disabled).then(|| (item.action, menu.target.clone()))
    }

    // ── 多选筛选器（§13.3）──

    /// 重建镜头 / 物种下拉的候选项（每次扫描完成后一次，渲染期经 defer_in 调用）。
    ///
    /// 候选项来自当前目录（镜头 = EXIF lens、物种 = 顶层展示名 + 主体展示名），
    /// 选中集始终以 criteria 为准——**候选里找不到的旧筛选值不会在这里被清掉**，
    /// 用户仍能在筛选栏 chip 上看到并手动清除（避免切换目录时静默改筛选）。
    pub fn sync_filter_option_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_options_generation = self.scan_generation;

        let lens_options = options_from_labels(crate::model::filter::lens_options(&self.items));
        let taxon_options = options_from_labels(crate::model::filter::taxon_options(&self.items));
        let date_options = options_from_labels(crate::model::filter::date_options(&self.items));
        let lens_selected: Vec<SharedString> = self
            .criteria
            .lens_filter
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let taxon_selected: Vec<SharedString> = self
            .criteria
            .taxon_names
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let date_selected: Vec<SharedString> = self
            .criteria
            .date_filter
            .iter()
            .cloned()
            .map(Into::into)
            .collect();

        if let Some(select) = self.lens_filter_select.clone() {
            select.update(cx, |state, cx| {
                state.set_items(lens_options, window, cx);
                state.set_selected_values(&lens_selected, window, cx);
            });
        }
        if let Some(select) = self.species_filter_select.clone() {
            select.update(cx, |state, cx| {
                state.set_items(taxon_options, window, cx);
                state.set_selected_values(&taxon_selected, window, cx);
            });
        }
        if let Some(select) = self.date_filter_select.clone() {
            select.update(cx, |state, cx| {
                state.set_items(date_options, window, cx);
                state.set_selected_values(&date_selected, window, cx);
            });
        }
    }

    // ── Dock 工作区（左右边栏可拖宽 / 可折叠）──

    /// 建 Dock 工作区：左/右/底停靠区 + 中央主视图；锁定布局（只可拖宽/折叠，不可重排）。
    pub fn init_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = crate::views::dock_panels::create_dock(
            cx.entity(),
            self.left_panel_width,
            self.right_panel_width,
            self.bottom_panel_height,
            window,
            cx,
        );
        // 拖宽/折叠/切 Tab → 宽度回写配置（350ms 去抖落盘）并同步校核焦点上下文
        let subscription = cx.subscribe(&area, |this, area, event, cx| {
            if matches!(event, DockEvent::LayoutChanged) {
                this.sync_dock_sizes(&area, cx);
            }
            if this.sync_review_focus_to_dock(&area, cx) {
                cx.notify();
            }
        });
        self._dock_subscription = Some(subscription);
        self.dock_area = Some(area);
    }

    /// 打开/关闭一侧停靠区（Ctrl+[ / Ctrl+] 与活动栏按钮共用）。
    pub fn toggle_dock(
        &mut self,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        area.update(cx, |area, cx| area.toggle_dock(placement, window, cx));
    }

    /// 右栏折叠或切离插件校核工具窗时自动退出 `SubjectReview` 键盘上下文并归还焦点至主浏览器，
    /// 彻底消除「切回信息/调整/保存后按 `1–5` 仍误改判物种而非评分」隐患。
    /// 返回是否发生了状态变更（便于事件回调决定是否 `cx.notify()`）。
    pub(crate) fn sync_review_focus_to_dock(&mut self, area: &Entity<DockArea>, cx: &App) -> bool {
        if !self.subject_review_focus || self.pending_activate_review_panel {
            return false;
        }
        let right_open = area.read(cx).is_dock_open(DockPlacement::Right);
        if !right_open || !self.is_subject_review_tool_window_active() {
            self.subject_review_focus = false;
            self.subject_delete_confirm = None;
            self.pending_focus_root = true;
            return true;
        }
        false
    }

    /// 把 Dock 当前宽度/高度同步进配置：内存即时，落盘去抖（拖拽期间每帧都会触发事件）。
    fn sync_dock_sizes(&mut self, area: &Entity<DockArea>, cx: &mut Context<Self>) {
        let (left, right, bottom) = {
            let area = area.read(cx);
            (
                area.dock_size(DockPlacement::Left),
                area.dock_size(DockPlacement::Right),
                area.dock_size(DockPlacement::Bottom),
            )
        };
        if let Some(size) = left {
            let value = f32::from(size).round().clamp(200.0, 480.0);
            self.left_panel_width = value;
            self.app_config.left_panel_width = value as u32;
        }
        if let Some(size) = right {
            let value = f32::from(size)
                .round()
                .clamp(RIGHT_PANEL_MIN_WIDTH, RIGHT_PANEL_MAX_WIDTH);
            self.right_panel_width = value;
            self.app_config.right_panel_width = value as u32;
        }
        if let Some(size) = bottom {
            let value = f32::from(size)
                .round()
                .clamp(BOTTOM_PANEL_MIN_HEIGHT, BOTTOM_PANEL_MAX_HEIGHT);
            self.bottom_panel_height = value;
            self.app_config.bottom_panel_height = value as u32;
        }
        self.schedule_layout_save(cx);
    }

    /// 返回指定照片路径对应的（当前直方图, 原图基线直方图）。
    ///
    /// 仅当 `preview_image` 正好指向 `primary_path` 时才返回，防止网格切换选中图后
    /// 将上一张预览图的直方图错画到当前照片上（信息 / 调整两面板共用同一真源）。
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

    /// 350ms 去抖后落盘（期间又有拖宽则本世代作废，只保存最后一次）。
    fn schedule_layout_save(&mut self, cx: &mut Context<Self>) {
        self.layout_save_generation = self.layout_save_generation.wrapping_add(1);
        let generation = self.layout_save_generation;
        let entity = cx.entity();
        cx.spawn(
            async move |_weak: gpui_kit::WeakEntity<AppState>,
                        async_cx: &mut gpui_kit::AsyncApp| {
                async_cx
                    .background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                async_cx.update(|cx| {
                    entity.update(cx, |state, _cx| {
                        if state.layout_save_generation == generation {
                            state.save_config();
                        }
                    });
                });
            },
        )
        .detach();
    }

    // ── 主题（手册 §6.6）：应用 + 落盘 ──

    /// 应用当前配置里的主题（seed + 明暗 + 字体）并写回 config.toml。
    pub fn apply_theme(&mut self, window: Option<&mut Window>, cx: &mut App) {
        let dark = matches!(self.app_config.theme, photo_config::Theme::Dark);
        let seed = self.app_config.accent_color.clone();
        let font = self.app_config.font_family.clone();
        crate::theme::apply(seed.as_deref(), dark, Some(&font), window, cx);
        self.save_config();
    }

    /// 切换明暗模式（活动栏按钮与设置页共用同一入口）。
    pub fn toggle_theme(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.app_config.theme = match self.app_config.theme {
            photo_config::Theme::Light => photo_config::Theme::Dark,
            photo_config::Theme::Dark => photo_config::Theme::Light,
        };
        self.apply_theme(window, cx);
    }

    /// 设置全局字体并即刻生效与落盘。
    pub fn set_font_family(&mut self, font: &str, window: Option<&mut Window>, cx: &mut App) {
        let trimmed = font.trim();
        if !trimmed.is_empty() {
            self.app_config.font_family = trimmed.to_string();
            self.apply_theme(window, cx);
        }
    }

    /// 把当前字体家族名回写到自定义字体输入框。
    pub fn sync_font_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.font_input.clone() else {
            return;
        };
        let font = self.app_config.font_family.clone();
        input.update(cx, |state, cx| state.set_value(font, window, cx));
    }

    /// 同步字体下拉选择框的选中项。
    pub fn sync_font_select(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(select) = self.font_select.clone() else {
            return;
        };
        let font: SharedString = self.app_config.font_family.clone().into();
        select.update(cx, |state, cx| {
            state.set_selected_value(&font, window, cx);
            if state.selected_value() != Some(&font) && !font.is_empty() {
                // 如果是新输入的自定义字体，刷新选项列表并选中
                let items = build_font_options(&font, cx);
                state.set_items(items, window, cx);
                state.set_selected_value(&font, window, cx);
            }
        });
    }

    /// 设置排序方式（筛选栏下拉的唯一入口；排序变化要重算管线）
    pub fn set_sort_by(&mut self, sort_by: SortBy, cx: &mut Context<Self>) {
        if self.sort_by == sort_by {
            return;
        }
        self.sort_by = sort_by;
        self.recompute_pipeline();
        cx.notify();
    }

    /// 设置画布背景灰度（写回配置；网格 / 单图 / 幻灯片的画布底色）。
    pub fn set_viewing_background(
        &mut self,
        bg: photo_config::ViewingBackground,
        cx: &mut Context<Self>,
    ) {
        if self.app_config.viewing_background == bg {
            return;
        }
        self.app_config.viewing_background = bg;
        self.save_config();
        cx.notify();
    }

    /// 设置网格堆叠模式（不堆叠 / 同名合并 / 连拍堆叠），立即重算管线并落盘。
    pub fn set_stack_mode(&mut self, mode: photo_config::StackMode, cx: &mut Context<Self>) {
        if self.app_config.stack_mode == mode {
            return;
        }
        self.app_config.stack_mode = mode;
        self.recompute_pipeline();
        self.save_config();
        cx.notify();
    }

    /// 开关「预览标星/标旗/色标后自动前进」（与设置页共享同一配置项）。
    pub fn set_auto_advance(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.app_config.auto_advance_after_mark == enabled {
            return;
        }
        self.app_config.auto_advance_after_mark = enabled;
        self.save_config();
        cx.notify();
    }

    /// 清空图库检索词并同步回写 `search_input`，立即重算管线。
    pub fn clear_search_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_query = !self.criteria.search_query.is_empty();
        self.criteria.search_query.clear();
        self.semantic_text_query_vec = None;
        if let Some(input) = self.search_input.clone() {
            input.update(cx, |state, cx| {
                if !state.value().is_empty() {
                    state.set_value("", window, cx);
                }
            });
        }
        if had_query {
            self.recompute_pipeline();
            cx.notify();
        }
    }

    /// 是否存在任意常规筛选、行为芯片、相似画面检索或足迹地图子集筛选处于激活态。
    pub fn has_active_semantic_or_filter(&self) -> bool {
        has_active_filters(&self.criteria)
            || !self.semantic_chips.is_empty()
            || self.similarity_target.is_some()
    }

    /// 切换单个行为/姿态快捷筛选芯片，并立即重算检索结果。
    pub fn toggle_semantic_chip(&mut self, chip: SemanticChip) {
        if let Some(pos) = self.semantic_chips.iter().position(|&c| c == chip) {
            self.semantic_chips.remove(pos);
        } else {
            self.semantic_chips.push(chip);
        }
        self.recompute_pipeline();
    }

    /// 清除全部语义行为芯片与相似画面检索状态。
    pub fn clear_semantic_state(&mut self) {
        self.semantic_chips.clear();
        self.similarity_target = None;
        self.semantic_text_query_vec = None;
        self.semantic_matches.clear();
    }

    /// 取消并重置在途的语义向量提取任务（切目录 / 重扫时调用，避免旧任务泄漏或锁死提取状态）。
    pub fn cancel_and_reset_embedding_extraction(&mut self) {
        self.embed_extract_cancel.store(true, Ordering::Relaxed);
        self.is_extracting_embeddings = false;
        self.embed_extract_done = 0;
        self.embed_extract_total = 0;
    }

    /// 显式跳转定位某张照片（统计 / 图谱跳转或导入定位）时，若目标被常规筛选、语义芯片、相似检索或足迹筛选隐藏，
    /// 一并清空筛选条件、语义状态与足迹筛选并重算管线，确保目标照片可见。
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

    /// 统计当前目录已缓存语义向量的图片数与可提取图片总数 `(cached, total_images)`。
    pub fn cached_embedding_stats(&self) -> (usize, usize) {
        let dir = self.current_dir.as_deref();
        let mut total = 0usize;
        let mut cached = 0usize;
        for meta in &self.items {
            if meta.is_empty_source() || meta.primary_format == "OTHER" {
                continue;
            }
            total += 1;
            let rel = crate::state::engine_ops::rel_path_for_capture(dir, &meta.primary_path);
            if self.photo_embeddings.contains_key(&rel) {
                cached += 1;
            }
        }
        (cached, total)
    }

    /// 从已选项 / 同堆叠组 / 可见序列中为双图对比挑选下一张**图片**副图（跳过视频与录音）。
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
                // 同堆叠组下一张图片（连拍挑眼锐度最高频）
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

    /// 切换双图并排对比模式（C 键）。开启时若尚未指定副图，自动挑选多选第二张或可见序列下一张图片；
    /// 若当前焦点为视频或录音，则拒绝开启并给出状态提示。
    pub fn toggle_compare_mode(&mut self, cx: &mut Context<Self>) {
        self.leave_plugin_center_view(cx);
        if !self.compare_mode {
            if self
                .primary_selected_meta()
                .is_some_and(CaptureMeta::is_non_image)
            {
                self.set_status_message("视频与录音不支持双图对比");
                cx.notify();
                return;
            }
            self.compare_mode = true;
            if self.view_mode == ViewMode::Grid && self.primary_selected_meta().is_some() {
                self.view_mode = ViewMode::Preview;
                self.preview_zoom = 1.0;
                self.preview_pan = (0.0, 0.0);
                self.preview_drag_start = None;
            }
            // 若已有副图路径指向非图片或已不存在，先清空再重挑
            let existing_valid = self.compare_secondary_path.as_deref().is_some_and(|p| {
                self.primary_selected_meta()
                    .is_none_or(|prim| prim.primary_path != p)
                    && self
                        .items
                        .iter()
                        .any(|m| m.primary_path == p && m.is_image())
            });
            if !existing_valid {
                self.compare_secondary_path = None;
                self.compare_secondary_image = None;
            }
            if self.compare_secondary_path.is_none()
                && let Some(primary) = self.primary_selected_index()
            {
                self.compare_secondary_path = self
                    .pick_compare_secondary_index(primary)
                    .and_then(|i| self.items.get(i))
                    .map(|m| m.primary_path.clone());
            }
        } else {
            self.compare_mode = false;
            self.cancel_compare_secondary_load();
            self.compare_secondary_image = None;
        }
        cx.notify();
    }

    // ── 预览 / 1:1 / 16-bit / 对比副图解码取消令牌生命周期 ──

    /// 取消当前在途的预览母版加载任务，并清空去重标记以便后续重新请求。
    pub fn cancel_preview_load(&mut self) {
        self.preview_cancel.store(true, Ordering::Relaxed);
        self.preview_cancel = Arc::new(AtomicBool::new(false));
        self.preview_request = None;
    }

    /// 发起新的预览母版加载：立即取消旧令牌、登记新路径并返回新取消令牌。
    pub fn begin_preview_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.preview_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.preview_cancel = token.clone();
        self.preview_request = Some(path);
        token
    }

    /// 取消当前在途的 1:1 全分辨率解码任务，并清空去重标记（再次进入 1:1 时可重新加载）。
    pub fn cancel_preview_full_load(&mut self) {
        self.preview_full_cancel.store(true, Ordering::Relaxed);
        self.preview_full_cancel = Arc::new(AtomicBool::new(false));
        self.preview_full_request = None;
    }

    /// 发起新的 1:1 全分辨率解码：立即取消旧令牌、登记新路径并返回新取消令牌。
    pub fn begin_preview_full_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.preview_full_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.preview_full_cancel = token.clone();
        self.preview_full_request = Some(path);
        token
    }

    /// 取消当前在途的 16-bit RAW 调色母版解码任务。
    pub fn cancel_raw16_load(&mut self) {
        self.raw16_cancel.store(true, Ordering::Relaxed);
        self.raw16_cancel = Arc::new(AtomicBool::new(false));
        self.raw16_request = None;
    }

    /// 尝试发起 16-bit RAW 调色母版解码：同路径已在途时返回 `None`（去重）；
    /// 否则立即取消旧令牌、登记新路径并返回新取消令牌。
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

    /// 取消当前在途的双图对比副图母版加载任务。
    pub fn cancel_compare_secondary_load(&mut self) {
        self.compare_secondary_cancel.store(true, Ordering::Relaxed);
        self.compare_secondary_cancel = Arc::new(AtomicBool::new(false));
        self.compare_secondary_request = None;
    }

    /// 发起新的双图对比副图母版加载：立即取消旧令牌、登记新路径并返回新取消令牌。
    pub fn begin_compare_secondary_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.compare_secondary_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.compare_secondary_cancel = token.clone();
        self.compare_secondary_request = Some(path);
        token
    }

    /// 判断给定路径是否需要发起后台媒体预览生成（已就绪 / 已在途 / 已失败 / 空文件均跳过）。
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

    /// 取消在途媒体预览图生成任务，并清空失败记录以便后续重进或重扫后可重新尝试。
    pub fn cancel_media_preview_load(&mut self) {
        self.media_preview_cancel.store(true, Ordering::Relaxed);
        self.media_preview_cancel = Arc::new(AtomicBool::new(false));
        self.media_preview_request = None;
        self.media_preview_failed = None;
    }

    /// 登记新一轮视频海报 / 音频波形频谱主预览加载，返回本代际取消令牌。
    pub fn begin_media_preview_load(&mut self, path: String) -> Arc<AtomicBool> {
        self.media_preview_cancel.store(true, Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(false));
        self.media_preview_cancel = token.clone();
        self.media_preview_request = Some(path);
        self.media_preview_failed = None;
        token
    }

    /// 取消所有在途预览解码任务（切目录、离开预览视图、关窗、销毁时调用）。
    pub fn cancel_all_preview_loads(&mut self) {
        self.cancel_preview_load();
        self.cancel_preview_full_load();
        self.cancel_raw16_load();
        self.cancel_compare_secondary_load();
        self.cancel_media_preview_load();
    }

    /// Z「主体框放大居中」：把当前照片的检测框放大到视口 70% 并居中。
    ///
    /// 网格态先切到单图（该键的语义是看焦点，和双击进单图一致）；
    /// 无检测框 / 视口或原图尺寸未知时只给状态栏提示，不动当前缩放。
    pub fn center_on_subject(&mut self, cx: &mut Context<Self>) {
        self.leave_plugin_center_view(cx);
        if self.view_mode != ViewMode::Preview {
            self.view_before_slideshow = self.view_mode;
            self.view_mode = ViewMode::Preview;
        }
        let Some(meta) = self.primary_selected_meta() else {
            self.set_status_message("未选中照片");
            cx.notify();
            return;
        };
        let bbox = self
            .selected_subject_index
            .and_then(|idx| {
                meta.subjects
                    .iter()
                    .find(|s| s.index == idx)
                    .map(|s| s.bbox)
            })
            .or(meta.taxon_bbox);
        let Some(bbox) = bbox else {
            self.set_status_message("这张没有识别出的主体框");
            cx.notify();
            return;
        };
        let Some((container_w, container_h)) = self.preview_viewport_size else {
            self.set_status_message("预览区尺寸未就绪，稍后再试");
            cx.notify();
            return;
        };
        // 与预览渲染同一口径（含缺省尺寸），否则 fit 不一致、缩放会跳
        let natural = (
            meta.image_width.unwrap_or(4000) as f64,
            meta.image_height.unwrap_or(3000) as f64,
        );
        let fit = crate::model::preview_fit((container_w, container_h), natural);
        let bbox_f = (
            bbox.x1 as f64,
            bbox.y1 as f64,
            bbox.x2 as f64,
            bbox.y2 as f64,
        );
        let Some((zoom, pan)) = crate::model::subject_center_transform(
            bbox_f,
            natural,
            (container_w, container_h),
            fit,
        ) else {
            self.set_status_message("主体框尺寸异常，无法居中");
            cx.notify();
            return;
        };
        self.preview_zoom = zoom;
        self.preview_pan = pan;
        self.set_status_message("已放大到主体框（Z）");
        cx.notify();
    }

    /// 设置网格每行列数（钳制 2–5，写回配置）
    pub fn set_grid_columns(&mut self, cols: usize, cx: &mut Context<Self>) {
        let cols = cols.clamp(2, 5);
        if self.grid_columns == cols {
            return;
        }
        self.grid_columns = cols;
        self.app_config.grid_columns = cols as u32;
        self.last_thumb_viewport_key.set((0, 0, 0, 0));
        self.save_config();
        cx.notify();
    }

    /// 同步「排序方式」下拉的选中项（排序从别处改动时调用）
    pub fn sync_sort_select(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(select) = self.sort_select.clone() else {
            return;
        };
        let value: SharedString = crate::model::sort_by_value(self.sort_by).into();
        select.update(cx, |state, cx| state.set_selected_value(&value, window, cx));
    }

    /// 同步「每行列数」下拉的选中项（设置页改列数时调用）
    pub fn sync_grid_cols_select(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(select) = self.grid_cols_select.clone() else {
            return;
        };
        let value: SharedString = self.grid_columns.to_string().into();
        select.update(cx, |state, cx| state.set_selected_value(&value, window, cx));
    }

    /// 设置主题色 seed；格式非法则不改动并返回 false（调用方给用户提示）。
    pub fn set_accent(&mut self, hex: &str, window: Option<&mut Window>, cx: &mut App) -> bool {
        let Some(normalized) = photo_config::normalize_accent_hex(hex) else {
            return false;
        };
        self.app_config.accent_color = Some(normalized);
        self.apply_theme(window, cx);
        true
    }

    /// 把当前 seed 回写到自定义输入框（点预设色块后保持一致）。
    pub fn sync_accent_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.accent_input.clone() else {
            return;
        };
        let hex = crate::theme::resolve_seed(self.app_config.accent_color.as_deref());
        input.update(cx, |state, cx| state.set_value(hex, window, cx));
    }

    /// 把内存里的 AppConfig 落盘。app_config 就是权威运行时副本
    /// （收藏 / 上次目录 / 最近打开都由前端维护），所以整体保存即可。
    pub fn save_config(&self) {
        let Ok(path) = photo_config::determine_config_path() else {
            tracing::warn!("无法定位配置路径，主题设置未落盘");
            return;
        };
        if let Err(err) = photo_config::save_config(&path, &self.app_config.clone().clamped()) {
            tracing::warn!("保存配置失败: {err}");
        }
    }

    // ── 收藏 / 最近打开（左栏目录行）──

    // ── 胶片条自动定位（§9.6）──

    /// 让胶片条滚到主选中那张（用户报「切换到单张的时候底下的滚动条没有同步定位」）。
    ///
    /// `key` = （扫描世代, 管线版本, 主选中项）——**只在换了图 / 切入预览 / 重排之后做一次**：
    /// 用户手动拖动胶片条时 key 没变，就不会被每帧拉回来。
    /// 若本帧胶片条刚挂载、视口或内容尚未完成首次布局测量，**不提前标成已同步**，留待下一帧布局完成后再定位。
    pub fn sync_filmstrip_to_active(&mut self, key: (u64, u64, Option<usize>)) -> bool {
        if self.filmstrip_synced.get() == Some(key) {
            return false;
        }

        let viewport_w = f32::from(self.filmstrip_scroll.bounds().size.width);
        if viewport_w <= 0.0 {
            return false; // 胶片条还没布局过（本帧刚出现），等下一帧重试
        }
        let Some(pos) = key
            .2
            .and_then(|idx| self.display_order.iter().position(|&i| i == idx))
        else {
            self.filmstrip_synced.set(Some(key));
            return false; // 主选中项不在可见序列里（被筛掉 / 列表为空）
        };

        let content_w = crate::model::filmstrip::content_width(self.display_order.len());
        let max_offset = f32::from(self.filmstrip_scroll.max_offset().x).max(0.0);
        if content_w > viewport_w + 1.0 && max_offset <= 0.0 {
            // 列表内容尚未完成首次测量，不能用 max_offset=0 把目标钳位回 0
            return false;
        }

        self.filmstrip_synced.set(Some(key));
        // 内容坐标口径：视口左缘 = −offset.x（gpui 的 offset 往右滚为负）
        let current = -f32::from(self.filmstrip_scroll.offset().x);
        let Some(target) = crate::model::filmstrip::ensure_visible_offset(
            current,
            viewport_w,
            max_offset,
            crate::model::filmstrip::item_left(pos),
            crate::model::filmstrip::THUMB_W,
        ) else {
            return false; // 已经在可视区里 → 不动
        };
        tracing::debug!(
            "胶片条定位：pos={pos} {current:.0} → {target:.0}（内容宽 {content_w:.0}）"
        );
        self.filmstrip_scroll.set_offset(gpui_kit::point(
            gpui_kit::px(-target),
            self.filmstrip_scroll.offset().y,
        ));
        true
    }

    /// 让图库网格滚到主选中照片所在的堆叠组行（名录跳转 / 预览切回图库 / 筛选排序重排后自动居中定位）。
    ///
    /// `key` = （扫描世代, 管线版本, 列数, 主选中项）；未完成首次布局时不提前标记已同步。
    pub fn sync_grid_to_active(&mut self, key: (u64, u64, usize, Option<usize>)) -> bool {
        if self.grid_synced.get() == Some(key) {
            return false;
        }
        let viewport_h = f32::from(self.grid_scroll.viewport_bounds().size.height);
        if viewport_h <= 0.0 {
            return false; // 网格视口尚未完成首次布局，等下一帧重试
        }
        let (_, _, cols, active_idx) = key;
        let cols = cols.max(1);
        let Some(group_idx) = active_idx.and_then(|idx| {
            self.stack_groups
                .iter()
                .position(|g| g.active == idx || g.members.contains(&idx))
        }) else {
            self.grid_synced.set(Some(key));
            return false;
        };

        self.grid_synced.set(Some(key));
        let row = group_idx / cols;
        tracing::debug!("图库网格定位：group={group_idx} row={row} cols={cols}");
        self.grid_scroll
            .scroll_to_item(row, gpui_kit::ScrollStrategy::Center);
        true
    }

    // ── 预览缩放（§9.6）──

    /// 「适应窗口」的绝对缩放系数（与渲染同一套几何：视口内边距 16px、小图不放大）。
    /// 视口还没量到尺寸 / 没有选中图时返回 `None`。
    pub fn preview_fit(&self) -> Option<f64> {
        let container = self.preview_viewport_size?;
        let meta = self.primary_selected_meta()?;
        let natural = (
            meta.image_width.unwrap_or(4000) as f64,
            meta.image_height.unwrap_or(3000) as f64,
        );
        Some(crate::model::preview_fit(container, natural))
    }

    /// 缩放一步（工具栏 +/−、键位 =/−）：`factor > 1` 放大。
    ///
    /// 哨兵换算见 `model::preview_math::effective_zoom`：`preview_zoom == 0.0` 是
    /// 「1:1」，真实倍率是 `1 / fit`。旧实现按 1.0 算，于是「在 1:1 按 +」会落到
    /// `fit × 1.25`——比 1:1 小一大截（图反而缩了）。平移不动，渲染层每帧会收边。
    pub fn zoom_preview_step(&mut self, factor: f64) {
        let fit = self.preview_fit().unwrap_or(1.0);
        self.preview_zoom = crate::model::zoom_step(self.preview_zoom, fit, factor);
        if (self.preview_zoom - 1.0).abs() < 1e-4 {
            self.cancel_preview_full_load();
        }
    }

    /// 滚轮缩放（§9.6）：以**光标**为锚点连续放大 / 缩小——滚轮就是缩放，不用按 Ctrl。
    ///
    /// `wheel_px` 是纵向滚轮增量（px，正 = 向上滚 = 放大）；`cursor_window` 是鼠标事件的
    /// **窗口**坐标。视口原点不单独存：图片在窗口里的 bounds（`preview_image_rect`）减去它
    /// 在容器里的偏移就是视口原点——两者锚在同一元素上，不引入会写错的中间量
    /// （见 AGENTS「GPUI 鼠标事件给的是窗口坐标」）。返回是否真的缩放了。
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
            crate::model::clamp_pan_axis(disp.0, container.0, self.preview_pan.0),
            crate::model::clamp_pan_axis(disp.1, container.1, self.preview_pan.1),
        );
        let origin = (
            crate::model::preview_center_offset(disp.0, container.0) + self.preview_pan.0,
            crate::model::preview_center_offset(disp.1, container.1) + self.preview_pan.1,
        );
        let cursor = (
            cursor_window.0 - (rect.0 - origin.0),
            cursor_window.1 - (rect.1 - origin.1),
        );
        let fit = self.preview_fit().unwrap_or(1.0);
        let Some((zoom, pan)) = crate::model::cursor_zoom(
            self.preview_zoom,
            fit,
            disp,
            container,
            self.preview_pan,
            cursor,
            crate::model::wheel_zoom_factor(wheel_px),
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

    /// 用滚轮滚胶片条（§9.6）：把滚轮增量（px，gpui 口径）落到横向偏移上。
    ///
    /// 为什么需要它：胶片条只有横向可滚，而 `h_virtual_list` 内部
    /// `.overflow_scroll().lock_scroll_axis()` **锁死滚动轴**——普通滚轮（不按 Shift）
    /// 只给纵向增量，纵向增量不会转成横向，胶片条纹丝不动（用户报「单张视图底部的
    /// 缩略图列表，我希望能鼠标滚轮滚动，不要加 shift」）。映射规则见
    /// `model::filmstrip::wheel_scroll_offset`；返回是否真的滚动了（调用方据此 notify）。
    pub fn scroll_filmstrip_by_wheel(&mut self, delta_x: f32, delta_y: f32) -> bool {
        let current = f32::from(self.filmstrip_scroll.offset().x);
        let max_offset = f32::from(self.filmstrip_scroll.max_offset().x);
        let Some(next) =
            crate::model::filmstrip::wheel_scroll_offset(current, max_offset, delta_x, delta_y)
        else {
            return false;
        };
        self.filmstrip_scroll.set_offset(gpui_kit::point(
            gpui_kit::px(next),
            self.filmstrip_scroll.offset().y,
        ));
        true
    }

    /// 切换某目录的收藏状态（左栏目录行的星号）。返回切换**之后**是否已收藏。
    ///
    /// 收藏与最近打开以前只有「读」：`favorite_dirs` 只拿来渲染、`recent_dirs` 没有移除
    /// 入口（用户报「最近打开不能移除和收藏」）。两个动作都要**写回配置并落盘**，
    /// 否则重启又是一场空。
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

    /// 从「最近打开」里移除一个目录（只动列表，不碰磁盘）。
    ///
    /// 如果移除的正是「上次打开的目录」，`last_directory` 一起退到新的第一条：
    /// 否则下次启动又会把它打开、重新加回列表——用户刚说不要它。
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

    /// 主选中项（§5.1）：anchor_index ?? 选中集末尾
    pub fn primary_selected_index(&self) -> Option<usize> {
        self.anchor_index
            .or_else(|| self.selected_indices.last().copied())
    }

    /// 获取主选中项元数据
    pub fn primary_selected_meta(&self) -> Option<&CaptureMeta> {
        self.primary_selected_index()
            .and_then(|i| self.items.get(i))
    }

    /// 标记键作用域（§5.3 markPaths）：
    /// 幻灯片态 -> 当前显示张
    /// 其余 -> 选中集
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

    // ── 缩略图视口优先调度（§7.1）──

    /// 将指定源文件列表推入缩略图调度器的高优队列。
    pub fn prioritize_sources(&self, sources: Vec<photo_domain::SourceFile>) {
        if sources.is_empty() {
            return;
        }
        if let Some(scheduler) = &self.thumb_scheduler {
            scheduler.prioritize_viewport(sources);
        }
    }

    /// 网格可视行优先调度：先排当前可视行激活成员，再补前后 2 行预取（tag=1 去重）。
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
                        && let Some(src) = source_file_of(meta)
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

    /// 胶片条可视区优先调度：先排可视项，再补前后 6 项预取（tag=2 去重）。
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
                    && let Some(src) = source_file_of(meta)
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

    /// 当前主选中项及其前后 `radius` 张优先调度（tag=3 去重）。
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
                && let Some(src) = source_file_of(meta)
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

    /// 重算派生管线（§3.2 顺序不可换）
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
                .map(|m| crate::state::engine_ops::rel_path_for_capture(dir, &m.primary_path))
                .collect();

            if let Some(target) = self.similarity_target.as_ref() {
                let opts = SimilarityOptions {
                    min_similarity: target.threshold,
                    include_self: false,
                    ..SimilarityOptions::default()
                };
                let mut hits = rank_visual_similarity(
                    &cand_metas,
                    &cand_rels,
                    &self.photo_embeddings,
                    &target.reference_vector,
                    target.reference_full_frame.as_deref(),
                    Some(target.rel_path.as_str()),
                    &opts,
                );
                // 若同时输入了搜索词或点亮了行为芯片，在相似结果上进一步交集收敛
                if !query_trimmed.is_empty() || !self.semantic_chips.is_empty() {
                    let extra_intents: Vec<SemanticIntent> =
                        self.semantic_chips.iter().map(|c| c.intent()).collect();
                    let text_vec = self
                        .semantic_text_query_vec
                        .as_ref()
                        .filter(|(q, _)| q.trim() == query_trimmed.as_str())
                        .map(|(_, v)| v.as_slice());
                    let ctx = HybridSearchContext {
                        embeddings: &self.photo_embeddings,
                        prototypes: self.semantic_prototypes.as_deref(),
                        query_text_vector: text_vec,
                        exemplar_vectors: &[],
                        extra_intents: &extra_intents,
                        min_score: photo_engine::semantic_search::DEFAULT_HYBRID_MIN_SCORE,
                    };
                    let sem_keep: HashSet<usize> =
                        search_hybrid(&cand_metas, &cand_rels, &query_trimmed, &ctx)
                            .into_iter()
                            .map(|m| m.index)
                            .collect();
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
                    .filter(|(q, _)| q.trim() == query_trimmed.as_str())
                    .map(|(_, v)| v.as_slice());
                let parsed = parse_semantic_query(&query_trimmed);
                let ctx = HybridSearchContext {
                    embeddings: &self.photo_embeddings,
                    prototypes: self.semantic_prototypes.as_deref(),
                    query_text_vector: text_vec,
                    exemplar_vectors: &[],
                    extra_intents: &extra_intents,
                    min_score: photo_engine::semantic_search::DEFAULT_HYBRID_MIN_SCORE,
                };
                let hits = search_hybrid(&cand_metas, &cand_rels, &query_trimmed, &ctx);
                let use_semantic_rank = !parsed.intents.is_empty()
                    || !extra_intents.is_empty()
                    || text_vec.is_some()
                    || hits.iter().any(|h| h.visual_similarity.is_some());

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
        // 胶片条的固定照片栅格几何只在数量变化时生成；切图和每帧渲染不做全量分配。
        let count = self.display_order.len();
        if self.filmstrip_item_sizes.len() != count {
            use crate::model::filmstrip::{THUMB_GAP, THUMB_W};
            self.filmstrip_item_sizes = std::rc::Rc::new(
                (0..count)
                    .map(|pos| {
                        gpui_kit::size(
                            gpui_kit::px(THUMB_W + if pos + 1 < count { THUMB_GAP } else { 0.0 }),
                            gpui_kit::px(72.),
                        )
                    })
                    .collect(),
            );
        }

        // 2. 堆叠分组
        self.stack_groups = match self.app_config.stack_mode {
            photo_config::StackMode::None => group_singles(&self.display_order),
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

    /// 选择变化后标记「保存到电脑」预览过期（不在此处同步 stat）。
    ///
    /// 只有「范围 = 选中」时才需要重算（可见范围与选择集无关）；
    /// 真正计算由右侧「保存」面板或显式刷新走后台异步 `schedule_copy_preview_refresh` 执行，
    /// 避免方向键 / 全选在主线程触发全盘 I/O 卡死界面。
    fn refresh_copy_preview_after_selection(&mut self) {
        if self.copy.scope == CopyScope::Selected {
            self.copy.preview_fingerprint = None;
        }
    }

    /// 将全局「国家/地区 + 中国省份」两级配置合成为识别器可解析的地区编码串。
    pub fn effective_recognition_region(&self) -> String {
        photo_recognize::format_region_spec(
            &self.app_config.recognition_country,
            &self.app_config.recognition_region,
        )
    }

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

    /// 退出框选模式：同时清掉拖拽/已画框并作废在途框选识别。
    pub fn exit_region_mode(&mut self) {
        self.clear_region_box();
        self.region_select = false;
    }

    /// 主选中照片变了就收掉手动框选叠加层。
    ///
    /// 框是相对「当时那张图」归一化的（region_bbox_from_drag 输出 0-1 相对坐标）：
    /// 留到下一张上既画错位置，也会被误读成「这张已经有框选结果」。
    /// 用户报过「手动切换图片后，手动拖拽的框体没有消失还存在」。
    fn sync_region_overlay_to_selection(&mut self, previous_primary: Option<usize>) {
        if crate::model::region::region_overlay_outdated(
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

    // ── 群鸟多主体校核台状态机（§6.1 / §6.3 / §6.5 / §6.6）──

    /// 切图 / 目录重置时清空本张照片专属的主体选中、裁片缓存与聚合墙态。
    pub fn reset_subject_review_for_photo(&mut self) {
        self.selected_subject_index = None;
        self.subject_crop_image = None;
        self.subject_crop_request = None;
        self.subject_cluster_species = None;
        self.subject_cluster_crops.clear();
        self.subject_cluster_crop_request = None;
        self.subject_delete_confirm = None;
    }

    /// 查找右栏贡献指定 `slot_id` 且当前可见的外部工具窗提供插件 ID（零硬编码插件 ID）。
    pub fn find_right_tool_window_slot(&self, slot_id: &str) -> Option<String> {
        self.plugin_manager
            .capabilities()
            .bindings_for(photo_plugin::ExtensionPointId::UiToolWindow)
            .into_iter()
            .filter(|b| {
                b.decl.get_str("placement").unwrap_or("right") == "right"
                    && b.decl.get_str("slot_id") == Some(slot_id)
                    && self.evaluate_visible_when(b.decl.visible_when(), false)
            })
            .min_by(|a, b| {
                a.decl
                    .order()
                    .cmp(&b.decl.order())
                    .then_with(|| a.plugin_id.cmp(&b.plugin_id))
            })
            .map(|b| b.plugin_id.clone())
    }

    /// 查找声明了指定 `command` 且当前可见的外部动作提供者 `(plugin_id, action_id)`（零硬编码插件 ID）。
    pub fn find_action_provider(&self, command: &str) -> Option<(String, String)> {
        self.plugin_manager
            .capabilities()
            .actions
            .iter()
            .filter(|a| {
                a.decl.command.as_deref() == Some(command)
                    && self.evaluate_visible_when(a.decl.visible_when.as_deref(), false)
            })
            .min_by(|a, b| a.plugin_id.cmp(&b.plugin_id))
            .map(|a| (a.plugin_id.clone(), a.decl.id.clone()))
    }

    /// 当前右栏是否正激活外置「主体校核」工具窗。
    pub fn is_subject_review_tool_window_active(&self) -> bool {
        self.active_plugin_tool_windows
            .get(crate::model::workspace::ToolWindowPlacement::Right)
            .is_some_and(|k| k.ends_with("::subject_review"))
    }

    /// 选中本张照片的某个主体并异步加载其 2560 母版放大裁片（供预览框点选 / 信息栏 / 聚合墙调用）。
    pub fn select_subject(&mut self, index: u32, cx: &mut Context<Self>) {
        let changed = self.selected_subject_index != Some(index);
        self.selected_subject_index = Some(index);
        self.subject_delete_confirm = None;
        self.subject_cluster_species = None;
        if changed {
            self.subject_crop_request = None;
        }
        super::review_ops::request_subject_crop(self, cx);
        cx.notify();
    }

    /// 打开并聚焦插件「主体校核」工具窗（无 Window 入口；实际挂载右栏由 `AppState::render` 在下一帧完成）。
    pub fn open_subject_review(&mut self, cx: &mut Context<Self>) {
        if self.find_right_tool_window_slot("subject_review").is_none() {
            return;
        }
        self.leave_plugin_center_view(cx);
        if self.view_mode == ViewMode::Grid && self.primary_selected_meta().is_some() {
            self.view_mode = ViewMode::Preview;
            self.preview_zoom = 1.0;
            self.preview_pan = (0.0, 0.0);
            self.preview_drag_start = None;
        }
        self.show_bbox = true;
        self.subject_review_focus = true;
        self.pending_activate_review_panel = true;
        self.ensure_valid_selected_subject(cx);
        cx.notify();
    }

    /// 带 Window 入口打开插件「主体校核」工具窗：立即展开右停靠区并切入校核键位上下文。
    pub fn open_subject_review_in_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_subject_review(cx);
        self.activate_subject_review_panel(window, cx);
    }

    /// 实际执行右停靠区展开 + 切换外置 `subject_review` 工具窗 + 保持根焦点（`SubjectReview` 键位上下文）。
    pub(crate) fn activate_subject_review_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_activate_review_panel = false;
        let Some(plugin_id) = self.find_right_tool_window_slot("subject_review") else {
            self.subject_review_focus = false;
            return;
        };
        self.open_plugin_tool_window(
            &plugin_id,
            "subject_review",
            crate::model::workspace::ToolWindowPlacement::Right,
            window,
            cx,
        );
    }

    /// 确保当前照片有有效的主体选中项（优先跳到首个待复核主体，其次主主体），并触发裁片加载。
    pub fn ensure_valid_selected_subject(&mut self, cx: &mut Context<Self>) {
        let threshold = self.app_config.recognition_review_threshold;
        let gap_threshold = self.app_config.recognition_review_gap_threshold;
        let valid = self.primary_selected_meta().and_then(|meta| {
            if let Some(cur) = self.selected_subject_index
                && meta.subjects.iter().any(|s| s.index == cur)
            {
                return Some(cur);
            }
            crate::model::subject_review::next_review_subject(
                &meta.subjects,
                None,
                threshold,
                gap_threshold,
            )
            .or_else(|| meta.subjects.first().map(|s| s.index))
        });
        self.selected_subject_index = valid;
        if valid.is_some() {
            super::review_ops::request_subject_crop(self, cx);
        }
    }

    /// 校核台退出链（Esc / `ReviewExit`）：删除确认 → 同种聚合墙 → 校核焦点回 `PhotoBrowser`。
    pub fn exit_subject_review(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.subject_delete_confirm.is_some() {
            self.subject_delete_confirm = None;
            cx.notify();
            return;
        }
        if self.subject_cluster_species.is_some() {
            self.exit_species_cluster(cx);
            return;
        }
        if self.subject_review_focus {
            self.subject_review_focus = false;
            if self.lights_out.is_active()
                && let Some(area) = self.dock_area.clone()
            {
                area.update(cx, |_, cx| cx.notify());
            }
            if let (Some(win), Some(root)) = (window, self.focus_handle.clone()) {
                win.on_next_frame(move |w, cx| root.focus(w, cx));
            } else {
                self.pending_focus_root = true;
            }
            cx.notify();
        }
    }

    /// 通过能力发现路由打开外部「修正物种」插件模态窗（Shift+K / 画布右键 / `/` 快捷键）。
    pub fn open_species_correct_dialog(
        &mut self,
        subject_index: Option<u32>,
        _window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.active_dialog == Some(ActiveDialog::Import) {
            return;
        }
        let Some(meta) = self.primary_selected_meta() else {
            self.set_status_message("未选中照片");
            cx.notify();
            return;
        };
        let target_subject = subject_index
            .filter(|&idx| meta.subjects.iter().any(|s| s.index == idx))
            .or_else(|| {
                self.selected_subject_index
                    .filter(|&idx| meta.subjects.iter().any(|s| s.index == idx))
            })
            .or_else(|| meta.subjects.first().map(|s| s.index));

        self.selected_subject_index = target_subject;
        let Some((plugin_id, _)) = self.find_action_provider("open_species_correct") else {
            self.set_status_message("未安装识别工作台插件，无法修正物种");
            cx.notify();
            return;
        };
        crate::views::plugin_ui::invalidate_plugin_slots(&plugin_id);
        self.try_open_dialog(ActiveDialog::PluginModal {
            plugin_id,
            slot_id: "species_correct".to_string(),
        });
        cx.notify();
    }

    /// 通过能力发现路由打开外部「快速识图」插件模态窗，返回提供插件 ID。
    pub fn open_quick_identify_modal(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if self.active_dialog == Some(ActiveDialog::Import) {
            return None;
        }
        let Some((plugin_id, _)) = self.find_action_provider("open_quick_identify") else {
            self.set_status_message("未安装识别工作台插件，无法打开快速识图");
            cx.notify();
            return None;
        };
        crate::views::plugin_ui::invalidate_plugin_slots(&plugin_id);
        if self.try_open_dialog(ActiveDialog::PluginModal {
            plugin_id: plugin_id.clone(),
            slot_id: "quick_identify".to_string(),
        }) {
            cx.notify();
            Some(plugin_id)
        } else {
            None
        }
    }

    /// 切入单张同种聚合核对态（§6.5），触发后台批量裁剪该种全部主体。
    pub fn enter_species_cluster(&mut self, species: String, cx: &mut Context<Self>) {
        self.subject_cluster_species = Some(species.clone());
        self.subject_delete_confirm = None;
        self.subject_cluster_crop_request = None;
        super::review_ops::request_cluster_crops(self, &species, cx);
        cx.notify();
    }

    /// 退出同种聚合核对态，回到单只校核态。
    pub fn exit_species_cluster(&mut self, cx: &mut Context<Self>) {
        self.subject_cluster_species = None;
        self.subject_cluster_crop_request = None;
        cx.notify();
    }

    /// 在本张照片的全部主体间上/下切换（`← / →` 键）。
    pub fn step_review_subject(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = self.primary_selected_meta().and_then(|meta| {
            crate::model::subject_review::adjacent_subject(
                &meta.subjects,
                self.selected_subject_index,
                delta,
            )
        });
        if let Some(idx) = next {
            self.select_subject(idx, cx);
        }
    }

    /// 校核队列内切到上/下一张照片（`P / N` 键），并自动选中新图的待复核主体。
    pub fn step_review_photo(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.navigate_stack_group(delta);
        self.ensure_valid_selected_subject(cx);
        cx.notify();
    }

    /// 单击选择
    pub fn select_single(&mut self, item_idx: usize) {
        let previous_primary = self.primary_selected_index();
        if previous_primary != Some(item_idx) && self.crop_mode {
            let _ = self.commit_crop_sync();
        }
        self.selected_indices = vec![item_idx];
        self.anchor_index = Some(item_idx);
        self.preview_zoom = 1.0;
        self.preview_pan = (0.0, 0.0);
        self.preview_drag_start = None;
        self.sync_region_overlay_to_selection(previous_primary);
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
        self.refresh_copy_preview_after_selection();
    }

    /// 取消全选
    pub fn deselect_all(&mut self) {
        let previous_primary = self.primary_selected_index();
        if self.crop_mode {
            let _ = self.commit_crop_sync();
        }
        self.selected_indices.clear();
        self.anchor_index = None;
        self.sync_region_overlay_to_selection(previous_primary);
        self.refresh_copy_preview_after_selection();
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

    /// 处理 Esc 按键（§5.4 严格按优先级链分发）
    pub fn handle_escape(&mut self) -> bool {
        // 0. 右键菜单打开 -> 关菜单（它盖在所有东西上面，优先级最高）
        if self.context_menu.is_some() {
            self.context_menu = None;
            return true;
        }
        // 0b. 顶栏「显示」快捷浮层或插件共享浮层打开 -> 关浮层
        if self.active_plugin_popover.take().is_some()
            || self.plugin_overflow_popover.take().is_some()
        {
            return true;
        }
        if self.viewing_popover_open {
            self.viewing_popover_open = false;
            return true;
        }
        if self.import_menu_open
            || self.media_menu_open
            || self.cull_menu_open
            || self.organize_menu_open
            || self.export_menu_open
            || self.overflow_menu_open
        {
            self.close_shell_popovers();
            return true;
        }
        if self.task_center_open {
            self.task_center_open = false;
            return true;
        }
        // 2. 弹窗打开 -> 关弹窗
        if let Some(dialog) = self.active_dialog.clone() {
            // 导入窗口自行处理 Esc，不允许外层强制销毁。
            if dialog == ActiveDialog::Import {
                return true;
            }
            if dialog == ActiveDialog::Plugins {
                if self.plugins_ui.pending_confirm.take().is_some() {
                    return true;
                }
                if self.plugins_ui.repo_editor_open {
                    self.plugins_ui.repo_editor_open = false;
                    return true;
                }
            }
            if let ActiveDialog::PluginModal { plugin_id, .. } = &dialog {
                crate::views::plugin_ui::invalidate_plugin_slots(plugin_id);
            }
            if dialog == ActiveDialog::PluginTrashConfirm {
                self.pending_plugin_trash = None;
            }
            self.active_dialog = None;
            return true;
        }
        // 2b. 插件中央主视图 -> 退出回宿主当前视图
        if self.active_plugin_center_view.is_some() {
            self.clear_plugin_center_view();
            return true;
        }
        // 3. 识别或语义向量提取进行中 -> 取消任务（顺手把框选叠加层与在途框选一起收掉）
        if self.is_recognizing {
            self.recognize_cancel.store(true, Ordering::Relaxed);
            self.clear_region_box();
            return true;
        }
        if self.is_extracting_embeddings {
            self.embed_extract_cancel.store(true, Ordering::Relaxed);
            return true;
        }
        // 3a. 裁切模式 -> Esc 逐级取消（进行中拖拽/拉直 > 关闭拉直工具 > 退出裁切并还原会话前裁切）
        if self.crop_mode {
            match self.crop_drag {
                CropDragState::Handle { start_crop, .. }
                | CropDragState::Move { start_crop, .. }
                | CropDragState::Rotate { start_crop, .. }
                | CropDragState::StraightenLine { start_crop, .. } => {
                    self.crop_drag = CropDragState::None;
                    self.crop_rotate_base = None;
                    self.crop_draft = start_crop;
                    self.set_status_message("已取消当前裁切操作");
                    return true;
                }
                CropDragState::None => {
                    if self.crop_custom_ratio_open {
                        self.crop_custom_ratio_open = false;
                        return true;
                    }
                    if self.crop_straighten_tool {
                        self.crop_straighten_tool = false;
                        self.set_status_message("已关闭拉直尺");
                        return true;
                    }
                    self.crop_mode = false;
                    self.crop_hover = None;
                    self.crop_rotate_base = None;
                    self.crop_draft = self.crop_session_origin;
                    self.crop_canvas_pending = None;
                    self.crop_canvas_geom_key = None;
                    if let Some((_, old)) = self.crop_canvas_image.take() {
                        self.pending_drop_crop_images.push(old);
                    }
                    self.set_status_message("已取消裁切");
                    return true;
                }
            }
        }
        // 3b. 框选状态 -> Esc 逐级取消（进行中拖拽 > 已画框/在途框选识别 > 框选模式）
        //     用户报过「Shift 框选不能取消」「框选识图没法取消已经框选的框」。
        match crate::model::region::region_escape_action(
            self.region_drag_start.is_some(),
            self.region_bbox.is_some() || self.region_recognizing,
            self.region_select,
        ) {
            crate::model::region::RegionEscape::CancelDrag => {
                self.clear_region_box();
                self.set_status_message("已取消框选");
                return true;
            }
            crate::model::region::RegionEscape::ClearBox => {
                let was_recog = self.clear_region_box();
                self.set_status_message(if was_recog {
                    "已取消框选识别"
                } else {
                    "已清除框选"
                });
                return true;
            }
            crate::model::region::RegionEscape::ExitMode => {
                self.exit_region_mode();
                self.set_status_message("已退出框选模式");
                return true;
            }
            crate::model::region::RegionEscape::None => {}
        }
        // 3c. 主体校核退出链（取消删除确认 / 退出同种聚合墙 / 退出校核焦点）
        if self.subject_delete_confirm.is_some() {
            self.subject_delete_confirm = None;
            return true;
        }
        if self.subject_cluster_species.is_some() {
            self.subject_cluster_species = None;
            self.subject_cluster_crop_request = None;
            return true;
        }
        if self.subject_review_focus {
            self.subject_review_focus = false;
            self.pending_focus_root = true;
            return true;
        }
        // 3d. 关灯模式开启 -> 直接退出关灯，保留当前预览/幻灯片/图库视图不跳走
        if self.lights_out.is_active() {
            self.lights_out = crate::theme::LightsOutMode::Off;
            return true;
        }
        // 4. 幻灯片态 -> 退出幻灯片
        if self.view_mode == ViewMode::Slideshow {
            self.view_mode = self.view_before_slideshow;
            if self.view_mode != ViewMode::Preview {
                self.cancel_all_preview_loads();
            } else {
                self.cancel_preview_load();
            }
            return true;
        }
        // 5. 统计态 / 足迹地图态 / 观鸟记录中心 -> 退出回网格
        // 6. 预览态 -> 返回网格
        if self.view_mode == ViewMode::Preview {
            self.view_mode = ViewMode::Grid;
            self.cancel_all_preview_loads();
            return true;
        }
        // 7. 网格相似画面检索态 -> 退出相似检索
        if self.similarity_target.is_some() {
            crate::state::engine_ops::exit_similarity_search(self);
            return true;
        }

        false
    }

    /// 切换关灯模式到指定档位（幂等；更新画布顶部瞬态深色浮标并刷新 Dock 遮罩）。
    pub fn set_lights_out(&mut self, mode: crate::theme::LightsOutMode, cx: &mut Context<Self>) {
        if self.lights_out == mode {
            return;
        }
        self.lights_out = mode;
        self.trigger_lights_out_feedback(mode, cx);
    }

    /// 关灯模式三态循环：正常 → 暗光 → 全黑关灯 → 正常。
    pub fn cycle_lights_out(&mut self, cx: &mut Context<Self>) {
        let next = self.lights_out.next();
        self.set_lights_out(next, cx);
    }

    /// 关灯档位变化后的统一反馈：更新顶部画布浮标（1.6s 自动消退）、状态栏文本，并通知 DockArea 重绘遮罩。
    pub fn trigger_lights_out_feedback(
        &mut self,
        mode: crate::theme::LightsOutMode,
        cx: &mut Context<Self>,
    ) {
        self.lights_out_toast_gen = self.lights_out_toast_gen.wrapping_add(1);
        let toast_gen = self.lights_out_toast_gen;
        self.lights_out_toast = Some((mode, toast_gen));
        self.set_status_message(mode.status_text());
        if let Some(area) = self.dock_area.clone() {
            area.update(cx, |_, cx| cx.notify());
        }
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1600))
                .await;
            let _ = weak.update(cx, |state, cx| {
                if state.lights_out_toast_gen == toast_gen {
                    state.lights_out_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 重算当前目录全部照片的「个人新种（Lifer）与国家保护等级」高亮映射。
    ///
    /// 融合 `global.db` 的跨目录照片记录与历史导入清单（`imported_sightings`）；
    /// 当 `global.db` 未就绪时优雅降级为仅计算保护/IUCN 等级，不误报新种。
    pub fn refresh_capture_highlights(&mut self) {
        // 新种/保护高亮由提供名录或鸟种名录视图的已启用插件驱动；
        // 禁用对应能力后清空高亮，不再显示 Lifer/国保徽标与新种提示。
        let caps = self.plugin_manager.capabilities();
        let atlas_plugin_id = caps
            .bindings_for(photo_plugin::ExtensionPointId::TaxonomyCatalogProvider)
            .into_iter()
            .next()
            .or_else(|| {
                caps.bindings_for(photo_plugin::ExtensionPointId::UiCenterView)
                    .into_iter()
                    .find(|b| b.decl.get_str("view_id") == Some("species_atlas"))
            })
            .map(|b| b.plugin_id.clone());
        let Some(atlas_pid) = atlas_plugin_id else {
            self.capture_highlights.clear();
            if !self.lifer_paths.is_empty() {
                self.lifer_paths.clear();
                self.bump_lifer_revision();
            }
            self.protected_count = 0;
            self.bump_library_content_revision();
            return;
        };
        let prot_idx = ProtectionIndex::global();
        let snap = match self.global_db.as_ref() {
            Some(gdb) => LifeListSnapshot::from_global_db(
                gdb,
                prot_idx,
                self.current_dir.as_deref(),
                &self.items,
            )
            .unwrap_or_else(|e| {
                tracing::warn!("读取 global.db 构建生涯名录快照失败，降级为仅评估保护等级: {e}");
                LifeListSnapshot::protection_only(prot_idx)
            }),
            None => LifeListSnapshot::protection_only(prot_idx),
        };
        let highlights = snap.evaluate_all(&self.items);
        let next_lifers: HashSet<String> = highlights
            .iter()
            .filter_map(|(path, hl)| hl.is_lifer.then(|| path.clone()))
            .collect();
        if next_lifers != self.lifer_paths {
            self.lifer_paths = next_lifers;
            self.bump_lifer_revision();
        }
        self.protected_count = highlights.values().filter(|hl| hl.is_protected()).count();
        let show_lifer = self.plugin_setting_bool(&atlas_pid, "show_lifer_badge", true);
        let show_protection = self.plugin_setting_bool(&atlas_pid, "show_protection_badge", true);
        self.capture_highlights = highlights
            .into_iter()
            .map(|(path, mut hl)| {
                if !show_lifer {
                    hl.is_lifer = false;
                    hl.lifer_species.clear();
                    hl.first_seen_date = None;
                }
                if !show_protection {
                    hl.protection = None;
                }
                (path, hl)
            })
            .collect();
        self.bump_library_content_revision();
    }

    /// 读取单张照片的 Lifer 与保护高亮缓存。
    pub fn highlight_for(&self, primary_path: &str) -> Option<&CaptureHighlight> {
        self.capture_highlights.get(primary_path)
    }

    /// 刷新高亮并在指定照片索引中检测个人新种 / 国家一级二级重点保护物种，命中即触发画布顶部 Toast。
    pub fn refresh_highlights_and_notify_discoveries(
        &mut self,
        indices: &[usize],
        cx: &mut Context<Self>,
    ) {
        self.refresh_capture_highlights();
        if indices.is_empty() {
            return;
        }
        let prot_idx = ProtectionIndex::global();
        let mut merged = DiscoveryNotice::default();
        for &idx in indices {
            let Some(meta) = self.items.get(idx) else {
                continue;
            };
            let mut single = DiscoveryNotice::default();
            if let Some(hl) = self.capture_highlights.get(&meta.primary_path) {
                single.new_lifers = hl.lifer_species.clone();
            }
            for (disp, latin) in photo_engine::lifer::extract_capture_species(meta) {
                if let Some(lv) = prot_idx.lookup(Some(disp.as_str()), latin.as_deref())
                    && lv.is_national_key()
                {
                    single.key_protected.push((disp, lv));
                }
            }
            merged.merge_from(single);
        }
        self.trigger_discovery_toast(&merged, cx);
    }

    /// 弹出「个人新种 / 重点保护物种发现」画布顶部浮标通知（4.5 秒后自动消退，可点击关闭）。
    pub fn trigger_discovery_toast(&mut self, notice: &DiscoveryNotice, cx: &mut Context<Self>) {
        let Some((title, subtitle)) = notice.format_toast() else {
            return;
        };
        self.discovery_toast_gen = self.discovery_toast_gen.wrapping_add(1);
        let toast_gen = self.discovery_toast_gen;
        let has_class1 = notice
            .key_protected
            .iter()
            .any(|(_, lv)| *lv == ProtectionLevel::Class1);
        let has_class2 = notice
            .key_protected
            .iter()
            .any(|(_, lv)| *lv == ProtectionLevel::Class2);
        let toast = DiscoveryToast {
            title,
            subtitle,
            has_lifer: !notice.new_lifers.is_empty(),
            has_class1,
            has_class2,
        };
        self.discovery_toast = Some((toast, toast_gen));
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(4500))
                .await;
            let _ = weak.update(cx, |state, cx| {
                if state.discovery_toast_gen == toast_gen {
                    state.discovery_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 异步解析 GPS 坐标对应的中文地点名（优先命中本地磁盘缓存，未命中则后台逆地理编码并刷新界面）。
    pub fn request_gps_resolve(&mut self, lat: f64, lon: f64, cx: &mut Context<Self>) {
        let key = photo_engine::geo::cache_key(lat, lon);
        if self.gps_place_cache.contains_key(&key) || self.gps_resolving.contains(&key) {
            return;
        }
        let cache_file = photo_config::config_dir()
            .ok()
            .map(|d| d.join("geo_cache.json"));
        if let Some(hit) = photo_engine::geo::lookup_cached(lat, lon, cache_file.as_deref()) {
            self.gps_place_cache.insert(key, Some(hit));
            cx.notify();
            return;
        }
        self.gps_resolving.insert(key.clone());
        cx.spawn(async move |weak, async_cx| {
            let place = async_cx
                .background_executor()
                .spawn(async move {
                    photo_engine::geo::reverse_geocode(lat, lon, cache_file.as_deref())
                })
                .await;
            let _ = weak.update(async_cx, |state, cx| {
                state.gps_resolving.remove(&key);
                state.gps_place_cache.insert(key, place);
                cx.notify();
            });
        })
        .detach();
    }

    /// 设置状态提示消息（4秒后自动消失）
    pub fn set_status_message(&mut self, msg: impl Into<String>) {
        self.status_message = Some((msg.into(), Instant::now()));
    }

    // ── ADR 0013 可扩展工作区壳体控制与任务聚合 ──

    /// 关闭所有壳体级下拉/浮层（顶栏、筛选栏与动作栏）。
    pub fn close_shell_popovers(&mut self) {
        self.import_menu_open = false;
        self.media_menu_open = false;
        self.cull_menu_open = false;
        self.organize_menu_open = false;
        self.export_menu_open = false;
        self.overflow_menu_open = false;
        self.viewing_popover_open = false;
        self.active_plugin_popover = None;
        self.plugin_overflow_popover = None;
    }

    /// 顶栏是否存在打开中的浮层（用于关灯模式自动揭幕）。
    pub fn has_open_header_popover(&self) -> bool {
        self.viewing_popover_open
            || self.import_menu_open
            || self
                .active_plugin_popover
                .as_ref()
                .is_some_and(|p| p.placement == PluginPopoverPlacement::HeaderRight)
            || self.plugin_overflow_popover == Some(PluginOverflowGroup::HeaderPrimary)
    }

    /// 筛选栏 / 动作栏是否存在打开中的浮层（用于关灯模式自动揭幕）。
    pub fn has_open_filter_popover(&self) -> bool {
        self.media_menu_open
            || self.cull_menu_open
            || self.organize_menu_open
            || self.export_menu_open
            || self.overflow_menu_open
            || self
                .active_plugin_popover
                .as_ref()
                .is_some_and(|p| p.placement == PluginPopoverPlacement::GridBar)
    }

    /// 切换左栏「快捷视图」折叠态并持久化配置。
    pub fn toggle_smart_views_collapsed(&mut self, cx: &mut Context<Self>) {
        self.smart_views_collapsed = !self.smart_views_collapsed;
        self.app_config.smart_views_collapsed = self.smart_views_collapsed;
        self.save_config();
        cx.notify();
    }

    /// 应用左栏快捷智能视图筛选，并确保主视图切至图库网格。
    pub fn apply_smart_view(
        &mut self,
        view: SmartViewId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_plugin_center_view(cx);
        if self.view_mode != ViewMode::Grid {
            self.view_mode = ViewMode::Grid;
            self.cancel_all_preview_loads();
        }
        self.criteria.flag_filter = None;
        self.criteria.unflagged_filter = false;
        self.criteria.bif_only = false;
        self.criteria.lifer_only = false;
        self.criteria.protected_only = false;
        self.criteria.recognition_filter = photo_domain::RecognitionFilter::All;
        self.criteria.media_kind = None;
        self.criteria.tag_filter.clear();

        match view {
            SmartViewId::All => {}
            SmartViewId::Pick => {
                self.criteria.flag_filter = Some(photo_domain::Flag::Pick);
            }
            SmartViewId::Lifer => {
                self.criteria.lifer_only = true;
            }
            SmartViewId::Protected => {
                self.criteria.protected_only = true;
            }
            SmartViewId::BirdsInFlight => {
                self.criteria.tag_filter = vec![photo_domain::TAG_KEY_IN_FLIGHT.to_string()];
            }
            SmartViewId::Media(kind) => {
                self.criteria.media_kind = Some(kind);
            }
            SmartViewId::PluginFilter {
                plugin_id,
                filter_id,
            } => match self.plugin_smart_filter_spec(&plugin_id, &filter_id) {
                Some(PluginSmartFilterSpec::Tag(target)) => {
                    self.criteria.tag_filter = vec![target];
                }
                Some(PluginSmartFilterSpec::Predicate(pred)) => match pred.trim() {
                    "recognition_status:needs_review" => {
                        self.criteria.review_threshold =
                            self.app_config.recognition_review_threshold;
                        self.criteria.review_gap_threshold =
                            self.app_config.recognition_review_gap_threshold;
                        self.criteria.recognition_filter =
                            photo_domain::RecognitionFilter::NeedsReviewSubject;
                    }
                    "recognition_status:unrecognized" => {
                        self.criteria.recognition_filter =
                            photo_domain::RecognitionFilter::NotRecognized;
                    }
                    "recognition_status:recognized" => {
                        self.criteria.recognition_filter =
                            photo_domain::RecognitionFilter::Confirmed;
                    }
                    "lifer" => {
                        self.criteria.lifer_only = true;
                    }
                    "protected" => {
                        self.criteria.protected_only = true;
                    }
                    _ => {}
                },
                Some(PluginSmartFilterSpec::ProcessSlot { slot_id }) => {
                    let snap = crate::state::engine_ops::plugins::build_ui_context_snapshot(
                        self, &plugin_id, &slot_id,
                    );
                    let entity = cx.entity().clone();
                    crate::state::engine_ops::defer_entity_action(cx, entity, move |app, cx| {
                        crate::state::engine_ops::plugins::dispatch_plugin_click_async(
                            app,
                            plugin_id,
                            slot_id,
                            snap,
                            photo_plugin::UiEvent::Click { id: filter_id },
                            None,
                            "插件快捷视图筛选失败",
                            cx,
                        );
                    });
                }
                None => {}
            },
        }

        self.recompute_pipeline();
        cx.notify();
    }

    /// 判断某个快捷智能视图当前是否处于激活态。
    pub fn is_smart_view_active(&self, view: &SmartViewId) -> bool {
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

    /// 左活动轨按钮：若左栏已展开且当前即目标面板则折叠，否则展开并切至目标面板。
    pub fn activate_or_toggle_left_panel(
        &mut self,
        kind: crate::views::dock_panels::DockPanelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        let is_open = area.read(cx).is_dock_open(DockPlacement::Left);
        let active = crate::views::dock_panels::active_left_panel(&area, cx);
        let showing_plugin = self.active_plugin_tool_window_for("left").is_some();
        if is_open && active == Some(kind) && !showing_plugin {
            area.update(cx, |a, cx| a.toggle_dock(DockPlacement::Left, window, cx));
        } else {
            if showing_plugin {
                self.active_plugin_tool_windows
                    .clear(crate::model::workspace::ToolWindowPlacement::Left);
            }
            if !is_open {
                area.update(cx, |a, cx| a.toggle_dock(DockPlacement::Left, window, cx));
            }
            crate::views::dock_panels::activate_panel(&area, kind, window, cx);
        }
        cx.notify();
    }

    /// 右工具边条按钮：若右栏已展开且当前即目标面板则折叠，否则展开并切至目标面板。
    pub fn activate_or_toggle_right_panel(
        &mut self,
        kind: crate::views::dock_panels::DockPanelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        let is_open = area.read(cx).is_dock_open(DockPlacement::Right);
        let active = crate::views::dock_panels::active_right_panel(&area, cx);
        let showing_plugin = self.active_plugin_tool_window_for("right").is_some();
        if is_open && active == Some(kind) && !showing_plugin {
            area.update(cx, |a, cx| a.toggle_dock(DockPlacement::Right, window, cx));
        } else {
            if showing_plugin {
                self.active_plugin_tool_windows
                    .clear(crate::model::workspace::ToolWindowPlacement::Right);
            }
            if !is_open {
                area.update(cx, |a, cx| a.toggle_dock(DockPlacement::Right, window, cx));
            }
            crate::views::dock_panels::activate_panel(&area, kind, window, cx);
        }
        cx.notify();
    }

    /// 确保右栏处于展开态并切至指定面板（永不因重复按下而折叠，供 Alt+1/Alt+2/Alt+R 使用）。
    pub fn ensure_right_panel(
        &mut self,
        kind: crate::views::dock_panels::DockPanelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        if self.active_plugin_tool_window_for("right").is_some() {
            self.active_plugin_tool_windows
                .clear(crate::model::workspace::ToolWindowPlacement::Right);
        }
        if !area.read(cx).is_dock_open(DockPlacement::Right) {
            area.update(cx, |a, cx| a.toggle_dock(DockPlacement::Right, window, cx));
        }
        crate::views::dock_panels::activate_panel(&area, kind, window, cx);
        cx.notify();
    }

    /// 切换底部宽幅工具抽屉显隐（Ctrl+J / 右工具边条底部按钮）。
    pub fn toggle_bottom_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_dock(DockPlacement::Bottom, window, cx);
        cx.notify();
    }

    /// 展开底部工具抽屉并切至目标面板。
    pub fn open_bottom_panel(
        &mut self,
        kind: crate::views::dock_panels::DockPanelKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        if kind != crate::views::dock_panels::DockPanelKind::AudioTimeline
            && self.active_plugin_tool_window_for("bottom").is_some()
        {
            self.active_plugin_tool_windows
                .clear(crate::model::workspace::ToolWindowPlacement::Bottom);
        }
        if !area.read(cx).is_dock_open(DockPlacement::Bottom) {
            area.update(cx, |a, cx| a.toggle_dock(DockPlacement::Bottom, window, cx));
        }
        crate::views::dock_panels::activate_panel(&area, kind, window, cx);
        cx.notify();
    }

    /// 打开或切换 `Ctrl+K` 全局命令面板并聚焦检索框。
    pub fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_dialog == Some(ActiveDialog::Import) {
            return;
        }
        if self.active_dialog == Some(ActiveDialog::CommandPalette) {
            self.active_dialog = None;
            if let Some(focus) = self.focus_handle.clone() {
                window.on_next_frame(move |window, cx| focus.focus(window, cx));
            }
            cx.notify();
            return;
        }
        self.close_shell_popovers();
        self.task_center_open = false;

        if self.command_palette_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("输入命令、视图或快捷键…"));
            let sub = cx.subscribe(&input, |this, entity, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let next = entity.read(cx).value().to_string();
                    if this.command_palette_query != next {
                        this.command_palette_query = next;
                        this.command_palette_selected = 0;
                        cx.notify();
                    }
                }
            });
            self.command_palette_input = Some(input);
            self._command_palette_sub = Some(sub);
        }

        self.command_palette_query.clear();
        self.command_palette_selected = 0;
        self.pending_focus_command_palette = true;
        if let Some(input) = self.command_palette_input.clone() {
            input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        }
        self.try_open_dialog(ActiveDialog::CommandPalette);
        cx.notify();
    }

    /// 打开插件管理模态框（Ctrl+Shift+X / 左活动轨插件图标）。
    pub fn open_plugins_dialog(&mut self, cx: &mut Context<Self>) {
        if self.active_dialog == Some(ActiveDialog::Import) {
            return;
        }
        self.close_shell_popovers();
        self.task_center_open = false;
        self.try_open_dialog(ActiveDialog::Plugins);
        cx.notify();
    }

    /// 打开插件管理模态框并定位至指定子页签（市场 / 已安装）。
    pub fn open_plugins_tab(
        &mut self,
        tab: crate::state::engine_ops::plugins::PluginsDialogTab,
        cx: &mut Context<Self>,
    ) {
        self.plugins_ui.tab = tab;
        self.open_plugins_dialog(cx);
    }

    /// 按扩展点能力查找已安装或远端市场中最匹配的插件 ID（避免硬编码具体插件 ID）。
    fn locate_plugin_by_capability(
        &self,
        point: photo_plugin::ExtensionPointId,
        remote_category: &str,
        remote_hint_tokens: &[&str],
    ) -> (bool, Option<String>) {
        if let Some(installed) = self
            .plugin_manager
            .registry
            .plugins
            .values()
            .find(|p| p.manifest.extensions.iter().any(|e| e.point == point))
        {
            return (true, Some(installed.manifest.id.clone()));
        }
        let remote_id = self
            .plugins_ui
            .remote_registry
            .plugins
            .iter()
            .find(|rp| {
                rp.category.eq_ignore_ascii_case(remote_category)
                    && remote_hint_tokens.iter().any(|tok| {
                        rp.id.to_ascii_lowercase().contains(tok)
                            || rp.name.to_ascii_lowercase().contains(tok)
                    })
            })
            .or_else(|| {
                self.plugins_ui
                    .remote_registry
                    .plugins
                    .iter()
                    .find(|rp| rp.category.eq_ignore_ascii_case(remote_category))
            })
            .map(|rp| rp.id.clone());
        (false, remote_id)
    }

    /// 打开插件管理模态框并筛选「增强」分类，聚焦图像降噪扩展插件。
    pub fn open_plugins_for_denoiser(&mut self, cx: &mut Context<Self>) {
        let (installed, selected_id) = self.locate_plugin_by_capability(
            photo_plugin::ExtensionPointId::EnhanceDenoiser,
            "enhance",
            &["denoise", "scunet"],
        );
        self.plugins_ui.tab = if installed {
            crate::state::engine_ops::plugins::PluginsDialogTab::Installed
        } else {
            crate::state::engine_ops::plugins::PluginsDialogTab::Marketplace
        };
        self.plugins_ui.category_filter = Some("enhance".to_string());
        self.plugins_ui.status_filter = None;
        self.plugins_ui.selected_id = selected_id;
        self.open_plugins_dialog(cx);
    }

    /// 打开插件管理模态框并聚焦视觉向量/通用生物识别插件。
    pub fn open_plugins_for_bioclip(&mut self, cx: &mut Context<Self>) {
        let (installed, selected_id) = self.locate_plugin_by_capability(
            photo_plugin::ExtensionPointId::RecognizeVisualEmbedder,
            "recognition",
            &["bioclip", "embed"],
        );
        self.plugins_ui.tab = if installed {
            crate::state::engine_ops::plugins::PluginsDialogTab::Installed
        } else {
            crate::state::engine_ops::plugins::PluginsDialogTab::Marketplace
        };
        self.plugins_ui.category_filter = None;
        self.plugins_ui.status_filter = None;
        self.plugins_ui.selected_id = selected_id;
        self.open_plugins_dialog(cx);
    }

    /// 打开插件管理模态框并聚焦主体检测定位插件。
    pub fn open_plugins_for_detectors(&mut self, cx: &mut Context<Self>) {
        let (installed, selected_id) = self.locate_plugin_by_capability(
            photo_plugin::ExtensionPointId::RecognizeDetector,
            "recognition",
            &["detector"],
        );
        self.plugins_ui.tab = if installed {
            crate::state::engine_ops::plugins::PluginsDialogTab::Installed
        } else {
            crate::state::engine_ops::plugins::PluginsDialogTab::Marketplace
        };
        self.plugins_ui.category_filter = Some("recognition".to_string());
        self.plugins_ui.status_filter = None;
        self.plugins_ui.selected_id = selected_id;
        self.open_plugins_dialog(cx);
    }

    /// 是否存在向指定扩展点注册的已启用插件绑定。
    pub fn has_extension_point(&self, point: photo_plugin::ExtensionPointId) -> bool {
        self.plugin_manager.capabilities().has_point(point)
    }

    /// 是否存在向指定扩展点注册且扩展参数 `key` 等于 `value` 的已启用插件绑定。
    pub fn has_extension_binding(
        &self,
        point: photo_plugin::ExtensionPointId,
        key: &str,
        value: &str,
    ) -> bool {
        self.plugin_manager
            .capabilities()
            .has_binding_with(point, key, value)
    }

    /// 是否存在向指定扩展点注册且驱动名为 `driver` 的已启用插件绑定。
    pub fn has_extension_driver(
        &self,
        point: photo_plugin::ExtensionPointId,
        driver: &str,
    ) -> bool {
        self.plugin_manager.capabilities().has_driver(point, driver)
    }

    /// 向已启用插件分发一次宿主事件（`event.hook` 与事件型 `automation.trigger`）。
    /// 返回实际执行的动作数量（`builtin_notify` 覆盖状态栏、`builtin_log` 写日志；未知驱动忽略）。
    pub fn dispatch_plugin_event(&mut self, event: &photo_plugins::events::PluginEvent) -> usize {
        let actions =
            photo_plugins::events::plan_event_dispatch(&self.plugin_manager.capabilities(), event);
        self.apply_plugin_event_actions(&actions)
    }

    /// 执行启动时机自动化（`automation.trigger` 且 `on` 为 startup/app_start/app.startup）。
    /// 整个进程只执行一次；后续 rescan 插件不会重复触发。
    pub fn run_plugin_startup_automations(&mut self) -> usize {
        if self.plugin_startup_automations_done {
            return 0;
        }
        self.plugin_startup_automations_done = true;
        let actions =
            photo_plugins::events::plan_startup_dispatch(&self.plugin_manager.capabilities());
        self.apply_plugin_event_actions(&actions)
    }

    fn apply_plugin_event_actions(
        &mut self,
        actions: &[photo_plugins::events::PlannedPluginAction],
    ) -> usize {
        use photo_plugins::events::PluginEventDelivery;

        let mut delivered = 0usize;
        for action in actions {
            match &action.delivery {
                PluginEventDelivery::Notify { message } => {
                    self.set_status_message(message.clone());
                    delivered += 1;
                }
                PluginEventDelivery::Log { message } => {
                    tracing::info!(
                        plugin_id = %action.plugin_id,
                        plugin_name = %action.plugin_name,
                        event = %action.event_name,
                        source = ?action.source,
                        message = %message,
                        "插件事件动作已触发"
                    );
                    delivered += 1;
                }
            }
        }
        delivered
    }

    /// 按 `export.naming_token` 绑定收集命名模板额外 token（`{token}` → `value`）。
    /// 仅消费驱动 `declarative_token`；同名 token 以优先级更高（先出现）的绑定为准。
    pub fn export_template_tokens(&self) -> std::collections::BTreeMap<String, String> {
        photo_plugins::export::naming_token::collect_tokens(&self.plugin_manager.capabilities())
    }

    /// 读取插件布尔设置（优先配置表，其次返回默认值）。
    pub fn plugin_setting_bool(&self, plugin_id: &str, key: &str, default: bool) -> bool {
        self.app_config
            .plugins
            .settings
            .get(plugin_id)
            .and_then(|t| t.get(key))
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    /// 读取插件浮点设置（优先配置表，其次返回默认值）。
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

    fn plugin_smart_filter_spec(
        &self,
        plugin_id: &str,
        filter_id: &str,
    ) -> Option<PluginSmartFilterSpec> {
        let caps = self.plugin_manager.capabilities();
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

    /// 查询外部 `ui.smart_filter` 插件贡献的目标标签键/关键词。
    pub fn plugin_smart_filter_tag(&self, plugin_id: &str, filter_id: &str) -> Option<String> {
        match self.plugin_smart_filter_spec(plugin_id, filter_id) {
            Some(PluginSmartFilterSpec::Tag(tag)) => Some(tag),
            _ => None,
        }
    }

    /// 返回当前在界面中可见的 AI 自动标签（保留人工 `Confirmed`，或产出插件仍处于启用态的活跃标签）。
    pub fn visible_auto_tags_for<'a>(
        &self,
        meta: &'a CaptureMeta,
    ) -> Vec<&'a photo_domain::PhotoTag> {
        meta.active_auto_tags()
            .filter(|t| {
                t.status == photo_domain::TagStatus::Confirmed
                    || self.plugin_manager.is_plugin_enabled(&t.plugin_id)
            })
            .collect()
    }

    /// 返回缩略图网格左下角可展示的标签文本列表（最多 2 枚；兼容旧库 `is_in_flight`）。
    pub fn visible_badge_tags_for(&self, meta: &CaptureMeta) -> Vec<String> {
        let caps = self.plugin_manager.capabilities();
        let pose_overlay_enabled = caps.has_binding_with(
            photo_plugin::ExtensionPointId::UiCanvasOverlay,
            "namespace",
            "pose",
        );
        let pose_tagger_pid = caps
            .bindings_for(photo_plugin::ExtensionPointId::RecognizeImageTagger)
            .into_iter()
            .find(|b| b.decl.get_str("namespace") == Some("pose"))
            .map(|b| b.plugin_id.clone());
        let show_pose_badge = pose_overlay_enabled
            && pose_tagger_pid
                .as_deref()
                .is_some_and(|pid| self.plugin_setting_bool(pid, "show_grid_badge", true));
        let mut out: Vec<String> = Vec::new();
        for tag in meta.badge_tags(4) {
            if tag.status != photo_domain::TagStatus::Confirmed
                && !self.plugin_manager.is_plugin_enabled(&tag.plugin_id)
            {
                continue;
            }
            if tag.namespace == "pose" && !show_pose_badge {
                continue;
            }
            if !out.contains(&tag.label) {
                out.push(tag.label.clone());
                if out.len() >= 2 {
                    return out;
                }
            }
        }
        // 旧库仅存 `is_in_flight == Some(true)` 而尚未迁移至 `photo_tags` 时的兼容兜底
        if out.len() < 2
            && show_pose_badge
            && meta.effective_in_flight() == Some(true)
            && !out.iter().any(|l| l == "飞版")
        {
            out.push("飞版".to_string());
        }
        out
    }

    /// 更新当前选区照片指定自动标签的人工核验决策（`Confirmed` / `Rejected`）。
    pub fn apply_photo_tag_decision(
        &mut self,
        tag_key: &str,
        plugin_id: &str,
        status: photo_domain::TagStatus,
        fallback_label: &str,
        fallback_namespace: &str,
    ) -> bool {
        let indices = self.mark_indices();
        if indices.is_empty() {
            return false;
        }
        let now = chrono::Utc::now().to_rfc3339();
        let dir = self.current_dir.clone();
        let db = self.folder_db.clone();
        let mut changed = false;

        for idx in indices {
            let Some(meta) = self.items.get_mut(idx) else {
                continue;
            };
            let decided_tag = if let Some(existing) = meta
                .auto_tags
                .iter_mut()
                .find(|t| t.tag_key == tag_key && t.plugin_id == plugin_id)
            {
                existing.status = status;
                existing.updated_at = now.clone();
                existing.clone()
            } else {
                let created = photo_domain::PhotoTag {
                    tag_key: tag_key.to_string(),
                    label: fallback_label.to_string(),
                    namespace: fallback_namespace.to_string(),
                    plugin_id: plugin_id.to_string(),
                    confidence: 1.0,
                    status,
                    show_badge: tag_key == photo_domain::TAG_KEY_IN_FLIGHT,
                    updated_at: now.clone(),
                };
                meta.auto_tags.push(created.clone());
                created
            };

            let updated_all = meta.auto_tags.clone();
            meta.enrich_with_tags(updated_all);

            if let Some(folder_db) = db.as_ref() {
                let rel = crate::state::engine_ops::rel_path_for_capture(
                    dir.as_deref(),
                    &meta.primary_path,
                );
                if let Err(e) = folder_db.upsert_tag_decision(&rel, &decided_tag) {
                    tracing::warn!("写入 photo_tags 决策失败 {rel}: {e}");
                }
            }
            changed = true;
        }

        if changed {
            self.bump_library_content_revision();
            self.recompute_pipeline();
        }
        changed
    }

    pub fn confirm_photo_tag(&mut self, tag_key: &str, plugin_id: &str) -> bool {
        self.apply_photo_tag_decision(
            tag_key,
            plugin_id,
            photo_domain::TagStatus::Confirmed,
            tag_key,
            "general",
        )
    }

    pub fn reject_photo_tag(
        &mut self,
        tag_key: &str,
        plugin_id: &str,
        fallback_label: &str,
        fallback_namespace: &str,
    ) -> bool {
        self.apply_photo_tag_decision(
            tag_key,
            plugin_id,
            photo_domain::TagStatus::Rejected,
            fallback_label,
            fallback_namespace,
        )
    }

    /// 同步声明式插件运行时执行器集合。
    fn sync_plugin_runtime(
        runtime: &mut photo_plugin::PluginRuntime,
        registry: &photo_plugin::PluginRegistry,
    ) {
        let mut active_ids = HashSet::new();
        for (id, plugin) in &registry.plugins {
            if !plugin.is_enabled() {
                runtime.unregister(id);
                continue;
            }
            let has_ui_ext = plugin.manifest.extensions.iter().any(|ext| {
                matches!(
                    ext.point,
                    photo_plugin::ExtensionPointId::UiCenterView
                        | photo_plugin::ExtensionPointId::UiToolWindow
                        | photo_plugin::ExtensionPointId::UiInspectorSection
                        | photo_plugin::ExtensionPointId::UiCanvasOverlay
                        | photo_plugin::ExtensionPointId::UiMapLayer
                        | photo_plugin::ExtensionPointId::UiSmartFilter
                        | photo_plugin::ExtensionPointId::UiAction
                        | photo_plugin::ExtensionPointId::UiSettings
                        | photo_plugin::ExtensionPointId::UiPopover
                        | photo_plugin::ExtensionPointId::UiSettingsPage
                        | photo_plugin::ExtensionPointId::UiStatusWidget
                )
            });
            if let Some(process) = plugin.manifest.process.clone() {
                let Some(dir) = plugin.install_dir.as_deref() else {
                    tracing::warn!(plugin = %id, "进程插件缺少安装目录，跳过 UI 执行器注册");
                    runtime.unregister(id);
                    continue;
                };
                active_ids.insert(id.clone());
                let exec = Arc::new(photo_plugin::ProcessExecutor::new_with_permissions(
                    id,
                    dir,
                    process,
                    plugin.manifest.permissions.clone(),
                ));
                runtime.register(id.clone(), plugin.manifest.permissions.clone(), exec);
                continue;
            }
            if !has_ui_ext
                && !plugin
                    .install_dir
                    .as_ref()
                    .is_some_and(|d| d.join("ui_tree.json").is_file())
            {
                runtime.unregister(id);
                continue;
            }
            active_ids.insert(id.clone());
            let exec = Arc::new(photo_plugin::DeclarativeExecutor::new(
                plugin.manifest.clone(),
                plugin.install_dir.as_deref(),
            ));
            runtime.register(id.clone(), plugin.manifest.permissions.clone(), exec);
        }
        let stale: Vec<String> = registry
            .plugins
            .keys()
            .filter(|id| !active_ids.contains(*id))
            .cloned()
            .collect();
        for id in stale {
            runtime.unregister(&id);
        }
    }

    /// 重新扫描 5 层插件目录并刷新运行时能力、声纹槽位与独占视图回退。
    pub fn rescan_plugins(&mut self, cx: &mut Context<Self>) {
        let has_global_history = self.global_db.as_ref().is_some_and(|gdb| {
            gdb.distinct_folder_count().is_ok_and(|c| c > 0)
                || gdb.imported_summary().is_ok_and(|s| s.total_records > 0)
        });
        self.plugin_manager
            .reload(self.app_config.plugins.clone(), has_global_history);
        sync_recognition_host_context(&self.app_config.plugins);
        self.plugin_generation = self.plugin_generation.saturating_add(1);
        Self::sync_plugin_runtime(&mut self.plugin_runtime, &self.plugin_manager.registry);

        let taken_audio = self.audio_recognizer.lock().take();
        drop(taken_audio);
        let taken_tagger = self.tagger_engine.lock().take();
        drop(taken_tagger);
        let taken_denoiser = self.image_denoiser.lock().take();
        drop(taken_denoiser);
        let taken_upscaler = self.image_upscaler.lock().take();
        drop(taken_upscaler);
        if !self.plugin_manager.capabilities().has_image_denoisers {
            self.denoised_preview = None;
            self.denoise_compare_original = false;
        }

        if let Some((pid, _)) = self.active_plugin_center_view_parts()
            && !self.plugin_manager.is_plugin_enabled(pid)
        {
            self.clear_plugin_center_view();
        }
        self.active_plugin_tool_windows
            .retain_enabled(|pid| self.plugin_manager.is_plugin_enabled(pid));
        if let Some(pop) = &self.active_plugin_popover
            && !self.plugin_manager.is_plugin_enabled(&pop.plugin_id)
        {
            self.active_plugin_popover = None;
        }
        self.plugin_overflow_popover = None;
        self.plugin_preview_overlays.clear();
        self.plugin_preview_overlay_source = None;
        crate::views::plugin_ui::clear_all_action_presentations();
        self.semantic_text_encoder_absent = false;
        self.semantic_prototypes = super::engine_ops::load_semantic_prototypes_for_registry(
            &self.plugin_manager.registry,
            data_root().as_deref(),
        );
        let caps = self.plugin_manager.capabilities();
        photo_plugins::metadata::exif_provider::sync_from_capabilities(&caps);
        photo_plugins::geo::region_provider::sync_from_registry(&self.plugin_manager.registry);
        photo_plugins::decode::provider::sync_from_registry(&self.plugin_manager.registry);
        let has_bioclip_embedder = !caps
            .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
            .is_empty();
        let mut needs_recompute = false;
        if !has_bioclip_embedder {
            self.semantic_bar_expanded = false;
            self.clear_semantic_state();
            needs_recompute = true;
        }
        if !caps.has_any_recognition {
            self.show_bbox = false;
            self.subject_review_focus = false;
            self.pending_activate_review_panel = false;
            self.exit_region_mode();
            if matches!(
                self.active_dialog,
                Some(ActiveDialog::PluginModal { ref slot_id, .. })
                if slot_id == "quick_identify" || slot_id == "species_correct"
            ) {
                self.active_dialog = None;
            }
            if self.is_subject_review_tool_window_active() {
                self.active_plugin_tool_windows
                    .clear(crate::model::workspace::ToolWindowPlacement::Right);
            }
            if self.criteria.recognition_filter != photo_domain::RecognitionFilter::All
                || !self.criteria.taxon_names.is_empty()
            {
                self.criteria.recognition_filter = photo_domain::RecognitionFilter::All;
                self.criteria.taxon_names.clear();
                needs_recompute = true;
            }
        }
        if !caps.has_point(photo_plugin::ExtensionPointId::CullQualityScorer)
            && self.criteria.min_quality_score.is_some()
        {
            self.criteria.min_quality_score = None;
            needs_recompute = true;
        }
        if needs_recompute {
            self.recompute_pipeline();
        }
        cx.notify();
    }

    /// 激活插件贡献的中央主视图（格式 `{plugin_id}::{slot_id}`）。
    pub fn activate_plugin_center_view(
        &mut self,
        plugin_id: &str,
        slot_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.active_plugin_center_view = Some(format!("{plugin_id}::{slot_id}"));
        self.cancel_all_preview_loads();
        cx.notify();
    }

    /// 清空插件中央主视图并取消在途预览加载（不发送重绘通知，供内部纯状态路径复用）。
    pub fn clear_plugin_center_view(&mut self) -> bool {
        if self.active_plugin_center_view.take().is_some() {
            self.cancel_all_preview_loads();
            true
        } else {
            false
        }
    }

    /// 离开插件中央主视图：清空独占视图、取消预览加载并通知重绘。
    pub fn leave_plugin_center_view(&mut self, cx: &mut Context<Self>) {
        if self.clear_plugin_center_view() {
            cx.notify();
        }
    }

    /// 拆解当前激活的插件中央主视图 `(plugin_id, slot_id)`。
    pub fn active_plugin_center_view_parts(&self) -> Option<(&str, &str)> {
        self.active_plugin_center_view
            .as_deref()
            .and_then(|s| s.split_once("::"))
    }

    /// 幂等打开指定方位的插件停靠工具面板（绝不因重复调用而折叠关闭）。
    ///
    /// 挂载到底部抽屉时自动切到「插件面板（AudioTimeline）」页签，保持「任务与日志」独立不受劫持。
    pub fn open_plugin_tool_window(
        &mut self,
        plugin_id: &str,
        slot_id: &str,
        placement: crate::model::workspace::ToolWindowPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.plugin_manager.is_plugin_enabled(plugin_id) {
            return;
        }
        let dock_placement = match placement {
            crate::model::workspace::ToolWindowPlacement::Left => DockPlacement::Left,
            crate::model::workspace::ToolWindowPlacement::Right => DockPlacement::Right,
            crate::model::workspace::ToolWindowPlacement::Bottom => DockPlacement::Bottom,
        };
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        let key = format!("{plugin_id}::{slot_id}");
        *self.active_plugin_tool_windows.get_mut(placement) = Some(key);
        if !area.read(cx).is_dock_open(dock_placement) {
            area.update(cx, |a, cx| a.toggle_dock(dock_placement, window, cx));
        }
        if placement == crate::model::workspace::ToolWindowPlacement::Bottom {
            crate::views::dock_panels::activate_panel(
                &area,
                crate::views::dock_panels::DockPanelKind::AudioTimeline,
                window,
                cx,
            );
        }
        if placement == crate::model::workspace::ToolWindowPlacement::Right
            && slot_id == "subject_review"
        {
            self.show_bbox = true;
            self.subject_review_focus = true;
            self.ensure_valid_selected_subject(cx);
            if let Some(root) = self.focus_handle.clone() {
                window.on_next_frame(move |window, cx| root.focus(window, cx));
            }
        }
        cx.notify();
    }

    /// 切换指定方位的插件停靠工具面板（再次点击当前已激活槽位则收起该侧抽屉）。
    pub fn toggle_plugin_tool_window(
        &mut self,
        plugin_id: &str,
        slot_id: &str,
        placement: crate::model::workspace::ToolWindowPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{plugin_id}::{slot_id}");
        let dock_placement = match placement {
            crate::model::workspace::ToolWindowPlacement::Left => DockPlacement::Left,
            crate::model::workspace::ToolWindowPlacement::Right => DockPlacement::Right,
            crate::model::workspace::ToolWindowPlacement::Bottom => DockPlacement::Bottom,
        };
        let Some(area) = self.dock_area.clone() else {
            return;
        };
        let is_open = area.read(cx).is_dock_open(dock_placement);
        if is_open && self.active_plugin_tool_windows.get(placement) == Some(key.as_str()) {
            self.active_plugin_tool_windows.clear(placement);
            if placement == crate::model::workspace::ToolWindowPlacement::Right
                && slot_id == "subject_review"
                && self.subject_review_focus
            {
                self.subject_review_focus = false;
                self.subject_delete_confirm = None;
                self.pending_focus_root = true;
            }
            area.update(cx, |a, cx| a.toggle_dock(dock_placement, window, cx));
            cx.notify();
        } else {
            self.open_plugin_tool_window(plugin_id, slot_id, placement, window, cx);
        }
    }

    /// 清空指定方位的插件停靠工具面板激活态（不干扰其他方位）。
    pub fn close_plugin_tool_window(
        &mut self,
        placement: crate::model::workspace::ToolWindowPlacement,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_plugin_tool_windows
            .get_mut(placement)
            .take()
            .is_some()
        {
            cx.notify();
        }
    }

    /// 判断指定方位当前激活的插件工具面板是否正是 `(plugin_id, slot_id)`。
    pub fn is_plugin_tool_window_active(
        &self,
        placement: crate::model::workspace::ToolWindowPlacement,
        plugin_id: &str,
        slot_id: &str,
    ) -> bool {
        self.active_plugin_tool_windows
            .get(placement)
            .and_then(|s| s.split_once("::"))
            .is_some_and(|(p, s)| p == plugin_id && s == slot_id)
    }

    /// 若当前有插件工具面板挂载到指定方位（`"left"` / `"right"` / `"bottom"`），返回 `(plugin_id, slot_id, title)`。
    pub fn active_plugin_tool_window_for(
        &self,
        expected_placement: &str,
    ) -> Option<(String, String, String)> {
        let (plugin_id, slot_id) = self
            .active_plugin_tool_windows
            .get_by_str(expected_placement)
            .and_then(|s| s.split_once("::"))?;
        if !self.plugin_manager.is_plugin_enabled(plugin_id) {
            return None;
        }
        let caps = self.plugin_manager.capabilities();
        let bindings = caps.bindings_for(photo_plugin::ExtensionPointId::UiToolWindow);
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

    /// 统一统计插件异常/故障/可更新告警（按插件 ID 去重、严格使用 `semver::Version`）。
    pub fn plugin_alert_stats(&self) -> PluginAlertStats {
        let resolutions = self
            .plugin_manager
            .resolve_remote_registry(&self.plugins_ui.remote_registry);
        let resolved_map: HashMap<String, photo_plugin::ResolvedRelease> = resolutions
            .into_iter()
            .filter_map(|r| r.resolved.map(|rel| (r.plugin_id, rel)))
            .collect();
        self.plugin_alert_stats_with_resolved(&resolved_map)
    }

    /// 复用已解析好的远端版本映射计算插件告警汇总（避免 `plugins_dialog.rs` 重复解析注册表）。
    pub fn plugin_alert_stats_with_resolved(
        &self,
        resolved_map: &HashMap<String, photo_plugin::ResolvedRelease>,
    ) -> PluginAlertStats {
        let mut stats = PluginAlertStats::default();
        let mut alerted_ids: HashSet<&str> = HashSet::new();

        for (id, plugin) in &self.plugin_manager.registry.plugins {
            let is_incompat =
                matches!(plugin.state, photo_plugin::PluginState::Incompatible { .. });
            let is_faulted = plugin.faulted_reason().is_some()
                || self.plugin_runtime.faulted_reason(id).is_some();
            let has_update = resolved_map.get(id.as_str()).is_some_and(|best| {
                if is_incompat {
                    true
                } else {
                    semver::Version::parse(best.release.version.trim())
                        .ok()
                        .zip(plugin.manifest.parsed_version().ok())
                        .is_some_and(|(remote_v, local_v)| remote_v > local_v)
                }
            });

            if is_incompat {
                stats.incompatible_count += 1;
                alerted_ids.insert(id.as_str());
            }
            if is_faulted {
                stats.faulted_count += 1;
                alerted_ids.insert(id.as_str());
            }
            if has_update {
                stats.update_count += 1;
                alerted_ids.insert(id.as_str());
            }
        }
        stats.total_alerts = alerted_ids.len();
        stats
    }

    /// 统计插件异常/更新红点数（按插件 ID 去重，委托 `plugin_alert_stats()`）。
    pub fn plugin_alert_count(&self) -> usize {
        self.plugin_alert_stats().total_alerts
    }

    /// 是否存在由 `host.settings.set` 写入、尚未落盘到 `config.toml` 的脏插件设置。
    pub fn has_dirty_plugin_settings(&self) -> bool {
        photo_plugin::has_dirty_settings()
    }

    /// 事件驱动同步脏插件设置：仅在 `host.settings.set` 标脏后才读取宿主上下文并落盘，无变更时 O(1) 零 IO。
    pub fn sync_plugin_settings_if_dirty(&mut self) -> bool {
        if !photo_plugin::has_dirty_settings() {
            return false;
        }
        let dirty_plugins = photo_plugin::take_dirty_settings_plugins();
        if dirty_plugins.is_empty() {
            return false;
        }
        let host_settings = photo_plugin::recognition_host_context().plugin_settings;
        if host_settings != self.app_config.plugins.settings {
            self.app_config.plugins.settings = host_settings.clone();
            self.plugin_manager.config.settings = host_settings;
            self.save_config();
            true
        } else {
            false
        }
    }

    /// 返回当前已启用 AI 识别插件组合的简洁标签与预估内存（MB）；无识别插件时返回 `None`。
    pub fn active_model_memory_badge(&self) -> Option<(String, u32)> {
        let caps = self.plugin_manager.capabilities();
        if !caps.has_any_recognition {
            return None;
        }
        let mut total_mb = 0u32;
        let mut labels: Vec<String> = Vec::new();
        for p in self.plugin_manager.registry.plugins.values() {
            if !p.is_enabled() {
                continue;
            }
            let is_recog = p.manifest.extensions.iter().any(|ext| {
                matches!(
                    ext.point,
                    photo_plugin::ExtensionPointId::RecognizeDetector
                        | photo_plugin::ExtensionPointId::RecognizeVisualEmbedder
                        | photo_plugin::ExtensionPointId::RecognizeTaxonIndex
                        | photo_plugin::ExtensionPointId::RecognizeSpecialist
                        | photo_plugin::ExtensionPointId::RecognizeTextSemantic
                        | photo_plugin::ExtensionPointId::RecognizeAudioClassifier
                )
            });
            if !is_recog {
                continue;
            }
            total_mb = total_mb.saturating_add(p.manifest.estimated_ram_mb.unwrap_or(0));
            // 纯检测定位器计入内存但不挤占状态栏紧凑模型名
            let has_classifier_or_encoder = p.manifest.extensions.iter().any(|ext| {
                matches!(
                    ext.point,
                    photo_plugin::ExtensionPointId::RecognizeVisualEmbedder
                        | photo_plugin::ExtensionPointId::RecognizeTaxonIndex
                        | photo_plugin::ExtensionPointId::RecognizeSpecialist
                        | photo_plugin::ExtensionPointId::RecognizeTextSemantic
                        | photo_plugin::ExtensionPointId::RecognizeAudioClassifier
                )
            });
            if !has_classifier_or_encoder {
                continue;
            }
            let short = p
                .manifest
                .name
                .split([' ', '（', '('])
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(p.manifest.name.as_str());
            if !labels.iter().any(|existing| existing == short) {
                labels.push(short.to_string());
            }
        }
        if labels.is_empty() {
            labels.push("AI 模型".to_string());
        }
        Some((labels.join("+"), total_mb))
    }

    /// 当前是否有识别、框选、向量提取或声纹识别任务占用推理会话。
    pub fn is_recognizer_active_busy(&self, _cx: &App) -> bool {
        let quick_busy = self.quick_identify_active.load(Ordering::Acquire) > 0;
        crate::state::engine_ops::recognize::is_recognizer_busy(self, quick_busy)
            || self.is_tagging
            || self.is_denoising
            || (self.is_exporting && (self.export.ai_denoise || self.export.ai_upscale))
            || self.audio_recognize_active.load(Ordering::Acquire) > 0
    }

    /// 返回当前已启用视觉编码器期望的 `embed_space`。
    pub fn active_embed_space(&self) -> Option<String> {
        self.plugin_manager
            .capabilities()
            .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
            .into_iter()
            .find_map(|b| b.decl.embed_space().map(str::to_string))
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

    /// 关闭当前非导入模态弹窗并归还根视图焦点。
    pub fn close_active_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.active_dialog.clone() {
            if let ActiveDialog::PluginModal { plugin_id, .. } = &dialog {
                crate::views::plugin_ui::invalidate_plugin_slots(plugin_id);
            }
            if dialog == ActiveDialog::PluginTrashConfirm {
                self.pending_plugin_trash = None;
            }
            self.active_dialog = None;
            self.pending_focus_root = true;
            cx.notify();
        }
    }

    /// 记录最近执行过的命令 ID 并落盘（供命令面板置顶展示）。
    pub fn record_recent_command(&mut self, cmd_id: &str) {
        self.app_config.record_recent_command(cmd_id);
        self.save_config();
    }

    /// 聚合全部在途后台任务的只读快照，供状态栏并行任务中心与底部任务控制台展示。
    pub fn active_background_tasks(&self, cx: &App) -> Vec<BackgroundTaskSnapshot> {
        let mut tasks = Vec::new();
        let mut active_keys: HashSet<&'static str> = HashSet::new();
        let mut started_map = self.task_started_at.borrow_mut();

        let mut push_task = |key: &'static str,
                             title: &str,
                             done: u64,
                             total: Option<u64>,
                             current_item: Option<String>,
                             cancellable: bool,
                             cancelling: bool| {
            active_keys.insert(key);
            let started_at = *started_map.entry(key).or_insert_with(Instant::now);
            tasks.push(BackgroundTaskSnapshot {
                id: SharedString::from(key),
                title: SharedString::from(title.to_string()),
                source: TaskSource::HostCore,
                done,
                total,
                current_item: current_item
                    .filter(|s| !s.is_empty())
                    .map(SharedString::from),
                started_at,
                cancellable,
                cancelling,
            });
        };

        if let Some(session) = &self.import_session {
            use super::import_session::ImportPhase;
            match &session.read(cx).phase {
                ImportPhase::Running(p) => {
                    push_task(
                        "import",
                        "照片导入",
                        p.done_files as u64,
                        (p.total_files > 0).then_some(p.total_files as u64),
                        Some(p.current_file.clone()),
                        true,
                        false,
                    );
                }
                ImportPhase::Cancelling(p) => {
                    push_task(
                        "import",
                        "照片导入",
                        p.done_files as u64,
                        (p.total_files > 0).then_some(p.total_files as u64),
                        Some(p.current_file.clone()),
                        true,
                        true,
                    );
                }
                _ => {}
            }
        }

        if self.is_scanning {
            let title = self.scan_stage.as_deref().unwrap_or("目录扫描");
            push_task(
                "scan",
                title,
                self.scan_done as u64,
                (self.scan_total > 0).then_some(self.scan_total as u64),
                None,
                true,
                self.scan_cancel.load(Ordering::Relaxed),
            );
        }

        if self.is_recognizing {
            push_task(
                "recognize",
                "物种识别",
                self.recognize_done as u64,
                (self.recognize_total > 0).then_some(self.recognize_total as u64),
                Some(self.recognize_current.clone()),
                true,
                self.recognize_cancel.load(Ordering::Relaxed),
            );
        }

        if self.is_exporting {
            push_task(
                "export",
                "照片导出",
                self.export_done as u64,
                (self.export_total > 0).then_some(self.export_total as u64),
                Some(self.export_current.clone()),
                true,
                self.export_cancel.load(Ordering::Relaxed),
            );
        }

        if self.is_extracting_embeddings {
            push_task(
                "embeddings",
                "语义向量提取",
                self.embed_extract_done as u64,
                (self.embed_extract_total > 0).then_some(self.embed_extract_total as u64),
                None,
                true,
                self.embed_extract_cancel.load(Ordering::Relaxed),
            );
        }

        if self.is_copying {
            push_task(
                "copy",
                "保存到电脑",
                self.copy_done as u64,
                (self.copy_total > 0).then_some(self.copy_total as u64),
                Some(self.copy_current.clone()),
                true,
                self.copy_cancel.load(Ordering::Relaxed),
            );
        }

        if self.thumb_total > 0 && self.thumb_done < self.thumb_total {
            push_task(
                "thumbs",
                "缩略图生成",
                self.thumb_done as u64,
                Some(self.thumb_total as u64),
                None,
                false,
                false,
            );
        }

        for dl in &self.plugins_ui.download_tasks {
            tasks.push(BackgroundTaskSnapshot {
                id: SharedString::from(format!("plugin-dl:{}", dl.plugin_id)),
                title: SharedString::from(format!("下载插件 {}", dl.title)),
                source: TaskSource::Plugin {
                    plugin_id: dl.plugin_id.clone(),
                    plugin_name: dl.title.clone(),
                },
                done: dl.done_bytes,
                total: (dl.total_bytes > 0).then_some(dl.total_bytes),
                current_item: None,
                started_at: dl.started_at,
                cancellable: true,
                cancelling: dl.cancelling,
            });
        }

        for job in &self.active_plugin_jobs {
            let (done, total) =
                crate::state::engine_ops::plugins::progress_to_task_counts(job.progress);
            tasks.push(BackgroundTaskSnapshot {
                id: SharedString::from(format!("plugin-job:{}", job.id)),
                title: SharedString::from(job.label.clone()),
                source: TaskSource::Plugin {
                    plugin_id: job.plugin_id.clone(),
                    plugin_name: job.plugin_name.clone(),
                },
                done,
                total,
                current_item: job
                    .current_item
                    .clone()
                    .filter(|s| !s.is_empty())
                    .map(SharedString::from),
                started_at: job.started_at,
                cancellable: job.cancellable,
                cancelling: job.cancel.load(Ordering::Relaxed),
            });
        }

        started_map.retain(|k, _| active_keys.contains(k));
        tasks
    }

    /// 根据任务 ID 触发独立取消。
    pub fn cancel_background_task(&mut self, task_id: &str, cx: &mut Context<Self>) {
        match task_id {
            "import" => {
                if let Some(session) = self.import_session.clone() {
                    session.update(cx, |s, cx| s.cancel_import(cx));
                }
            }
            "scan" => self.scan_cancel.store(true, Ordering::Relaxed),
            "recognize" => self.recognize_cancel.store(true, Ordering::Relaxed),
            "export" => self.export_cancel.store(true, Ordering::Relaxed),
            "embeddings" => self.embed_extract_cancel.store(true, Ordering::Relaxed),
            "copy" => self.copy_cancel.store(true, Ordering::Relaxed),
            other => {
                if let Some(plugin_id) = other.strip_prefix("plugin-dl:") {
                    if let Some(dl) = self
                        .plugins_ui
                        .download_tasks
                        .iter_mut()
                        .find(|t| t.plugin_id == plugin_id)
                    {
                        dl.cancel.store(true, Ordering::Relaxed);
                        dl.cancelling = true;
                    }
                } else if let Some(job_id) = other.strip_prefix("plugin-job:")
                    && let Some(job) = self
                        .active_plugin_jobs
                        .iter()
                        .find(|j| j.id == job_id && j.cancellable)
                {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        cx.notify();
    }

    /// 复制当前照片到系统剪贴板（全尺寸 RGBA）。
    ///
    /// 作用对象与标记键一致：预览/幻灯片取当前那张，网格取主选中项。
    /// 对应已删除的 Tauri 版 `copy_image_to_clipboard` command。
    pub fn copy_current_image_to_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(meta) = self.primary_selected_meta().cloned() else {
            self.set_status_message("未选中照片");
            cx.notify();
            return;
        };
        let Some(source) = source_file_of(&meta) else {
            self.set_status_message("无法识别该文件的图片格式，未复制");
            cx.notify();
            return;
        };
        if matches!(source.format, ImageFormat::Other) {
            self.set_status_message("视频与录音不支持复制图像到剪贴板");
            cx.notify();
            return;
        }
        self.flush_adjustments();
        let params = if self.adjust_path.as_deref() == Some(meta.primary_path.as_str()) {
            let mut p = self.adjust;
            if self.crop_mode {
                p.crop = self.crop_draft;
            }
            p
        } else {
            super::engine_ops::load_adjustments(self, &meta.primary_path)
        };
        let manager = self.image_manager.clone();
        self.set_status_message(if params.is_neutral() {
            "正在解码全尺寸图片…"
        } else {
            "正在烘焙裁切与调色成品…"
        });
        super::engine_ops::copy_image_to_clipboard(
            cx.entity().clone(),
            manager,
            source,
            params,
            cx,
        );
        cx.notify();
    }

    // ── 裁切与拉直会话状态机（对标 Lightroom） ──

    /// 释放已移出的裁切画布 GPU 纹理（在异步 App 更新中安全调用，避免窗口借用冲突）。
    pub fn flush_dropped_crop_images(&mut self, cx: &mut Context<Self>) {
        if self.pending_drop_crop_images.is_empty() {
            return;
        }
        let images = std::mem::take(&mut self.pending_drop_crop_images);
        cx.spawn(async move |_weak, async_cx: &mut gpui_kit::AsyncApp| {
            let _ = async_cx.update(|cx| {
                for img in images {
                    cx.drop_image(img, None);
                }
            });
        })
        .detach();
    }

    fn drop_crop_canvas_image_now(&mut self, cx: &mut Context<Self>) {
        if let Some((_, old)) = self.crop_canvas_image.take() {
            self.pending_drop_crop_images.push(old);
        }
        self.crop_canvas_geom_key = None;
        self.flush_dropped_crop_images(cx);
    }

    /// 当前焦点图原始像素尺寸（缺省 EXIF 时回落 4000×3000）。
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

    /// 懒创建右栏裁切角度滑杆与自定义比例输入框。
    pub fn ensure_crop_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.crop_angle_slider.is_none() {
            let slider = cx.new(|_| SliderState::new().min(-45.0).max(45.0).step(0.1));
            let sub = cx.subscribe(&slider, |state, _, event, cx| {
                if let SliderEvent::Change(val) = event {
                    let deg = ((val.start() * 10.0).round() / 10.0).clamp(-45.0, 45.0);
                    let deg = if deg.abs() < 0.05 { 0.0 } else { deg };
                    let (ow, oh) = state.primary_original_dims();
                    let base = if let Some(b) = state.crop_rotate_base {
                        b
                    } else {
                        let cur = if state.crop_mode {
                            state.crop_draft
                        } else {
                            state.adjust.crop
                        };
                        state.crop_rotate_base = Some(cur);
                        cur
                    };
                    let next = photo_engine::crop::rotate_crop_preserving_frame(&base, deg, ow, oh);
                    state.apply_crop_edit(next, true, false, None, cx);
                }
            });
            self.crop_angle_slider = Some(slider);
            self._crop_angle_sub = Some(sub);
            self.sync_crop_angle_slider(Some(window), cx);
        }
        if self.crop_custom_w_input.is_none() {
            let w_input = cx.new(|cx| InputState::new(window, cx).placeholder("宽 (如 16)"));
            let h_input = cx.new(|cx| InputState::new(window, cx).placeholder("高 (如 9)"));
            self.crop_custom_w_input = Some(w_input);
            self.crop_custom_h_input = Some(h_input);
        }
    }

    pub fn sync_crop_angle_slider(&self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(slider) = &self.crop_angle_slider else {
            return;
        };
        let angle = if self.crop_mode {
            self.crop_draft.angle
        } else {
            self.adjust.crop.angle
        };
        if let Some(win) = window {
            slider.update(cx, |s, cx| s.set_value(angle, win, cx));
        }
    }

    /// 从自定义宽/高输入框应用纵横比。
    pub fn apply_custom_aspect_ratio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w_in) = &self.crop_custom_w_input else {
            return;
        };
        let Some(h_in) = &self.crop_custom_h_input else {
            return;
        };
        let w_val = w_in.read(cx).value().trim().parse::<f32>().ok();
        let h_val = h_in.read(cx).value().trim().parse::<f32>().ok();
        let (Some(w), Some(h)) = (w_val, h_val) else {
            self.set_status_message("请输入有效的宽高正数（如 16 和 9）");
            cx.notify();
            return;
        };
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            self.set_status_message("宽高比例必须大于 0");
            cx.notify();
            return;
        }
        let ratio = (w / h).clamp(0.05, 20.0);
        let (ow, oh) = self.primary_original_dims();
        let cur = if self.crop_mode {
            self.crop_draft
        } else {
            self.adjust.crop
        };
        let next = photo_engine::crop::set_crop_aspect(&cur, Some(ratio), true, ow, oh);
        self.crop_rotate_base = None;
        self.crop_custom_ratio_open = false;
        self.apply_crop_edit(next, false, true, Some(window), cx);
        if let Some(root) = self.focus_handle.clone() {
            window.on_next_frame(move |win, cx| root.focus(win, cx));
        }
    }

    /// 进入裁切模式（R 键或按钮）：自动切入预览、退出对比/框选/校核、打开裁切画布。
    pub fn enter_crop_mode(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(meta) = self.primary_selected_meta().cloned() else {
            self.set_status_message("请先选择一张照片再裁切");
            cx.notify();
            return;
        };
        let Some(src) = source_file_of(&meta) else {
            return;
        };
        if src.format.is_other() {
            let msg = if meta.is_audio() {
                "鸟声录音不支持裁切"
            } else {
                "视频文件不支持裁切"
            };
            self.set_status_message(msg);
            cx.notify();
            return;
        }
        if self.crop_mode {
            return;
        }

        self.leave_plugin_center_view(cx);
        if self.view_mode != ViewMode::Preview {
            self.view_mode = ViewMode::Preview;
            self.preview_zoom = 1.0;
            self.preview_pan = (0.0, 0.0);
            self.preview_drag_start = None;
        }
        self.compare_mode = false;
        self.cancel_compare_secondary_load();
        self.cancel_preview_full_load();
        self.region_select = false;
        self.region_drag_start = None;
        self.region_bbox = None;
        self.subject_review_focus = false;
        self.before_after_held = false;

        if self.adjust_path.as_deref() != Some(meta.primary_path.as_str()) {
            self.flush_adjustments();
            self.adjust = super::engine_ops::load_adjustments(self, &meta.primary_path);
            self.adjust_path = Some(meta.primary_path.clone());
            self.adjust_dirty = false;
            self.adjust_before_change = None;
        } else {
            self.flush_adjustments();
        }

        self.crop_mode = true;
        self.crop_session_origin = self.adjust.crop;
        self.crop_draft = self.adjust.crop;
        self.crop_rotate_base = None;
        self.crop_drag = CropDragState::None;
        self.crop_hover = None;
        self.crop_straighten_tool = false;

        if let Some(win) = window {
            self.active_plugin_tool_windows
                .clear(crate::model::workspace::ToolWindowPlacement::Right);
            self.ensure_crop_controls(win, cx);
            self.sync_sliders(win, cx);
            self.sync_crop_angle_slider(Some(win), cx);
            if let Some(area) = self.dock_area.clone()
                && area.read(cx).is_dock_open(DockPlacement::Right)
            {
                crate::views::dock_panels::activate_panel(
                    &area,
                    crate::views::dock_panels::DockPanelKind::Adjustments,
                    win,
                    cx,
                );
            }
            if let Some(root) = self.focus_handle.clone() {
                win.on_next_frame(move |w, cx| root.focus(w, cx));
            }
        }
        self.request_crop_canvas_render(false, cx);
        cx.notify();
    }

    /// 同步提交当前裁切草稿到 `adjust`、`folder_db`、`op_journal` 与 `items` 元数据（供无 `cx` 的切图路径兜底）。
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
        if let Some((_, old)) = self.crop_canvas_image.take() {
            self.pending_drop_crop_images.push(old);
        }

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
        super::engine_ops::persist_adjustments(self, &path, &next);

        if let Some(dir) = self.current_dir.as_ref()
            && let Some(rel) = crate::model::adjust::rel_path_of(dir, std::path::Path::new(&path))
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
            source = source_file_of(meta);
        }
        source.map(|s| (path, s, final_crop))
    }

    /// 确认并退出裁切模式（R / Enter / 双击），写库并刷新预览、1:1 与网格缩略图。
    pub fn confirm_crop(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if !self.crop_mode {
            return;
        }
        let committed = self.commit_crop_sync();
        self.sync_crop_angle_slider(window, cx);
        self.flush_dropped_crop_images(cx);
        if let Some((path, source, crop)) = committed {
            self.request_adjust_preview(cx);
            self.schedule_adjust_full(cx);
            super::engine_ops::refresh_cropped_thumb(self, path, source, crop, cx);
            let (ow, oh) = self.primary_original_dims();
            self.set_status_message(format!(
                "已应用裁切（{}，Ctrl+Z 可撤销）",
                describe_crop(&crop, ow, oh)
            ));
        } else if self.adjust.crop.is_identity() && self.adjust_preview_toned {
            self.request_adjust_preview(cx);
        }
        cx.notify();
    }

    /// 取消裁切并退出（Esc / 取消按钮）：恢复进入前状态，不写库。
    pub fn cancel_crop(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if !self.crop_mode {
            return;
        }
        self.crop_mode = false;
        self.crop_drag = CropDragState::None;
        self.crop_hover = None;
        self.crop_rotate_base = None;
        self.crop_straighten_tool = false;
        self.crop_canvas_pending = None;
        self.crop_draft = self.crop_session_origin;
        self.sync_crop_angle_slider(window, cx);
        self.drop_crop_canvas_image_now(cx);
        self.set_status_message("已取消裁切");
        cx.notify();
    }

    /// 重置当前照片裁切（保留色调参数，Ctrl+Alt+R 或面板「重置」按钮）。
    pub fn reset_crop(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.crop_mode {
            self.crop_draft = CropParams::default();
            self.crop_rotate_base = None;
            self.crop_drag = CropDragState::None;
            self.sync_crop_angle_slider(window, cx);
            self.request_crop_canvas_render(false, cx);
            self.set_status_message("已重置裁切框");
            cx.notify();
        } else if !self.adjust.crop.is_identity() {
            self.note_adjust_before_change();
            self.adjust.crop = CropParams::default();
            self.crop_draft = CropParams::default();
            self.crop_session_origin = CropParams::default();
            self.crop_rotate_base = None;
            self.sync_crop_angle_slider(window, cx);
            self.on_adjust_changed(cx);
            self.set_status_message("已重置裁切（Ctrl+Z 可撤销）");
        }
    }

    /// 更新裁切参数：在裁切模式下只更新草稿并按需重算旋转画布；在非裁切模式下（如右栏按钮直接操作）直接落入调整管线。
    pub fn apply_crop_edit(
        &mut self,
        next: CropParams,
        interactive: bool,
        sync_slider: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let next = next.sanitized();
        if self.crop_mode {
            if self.crop_draft == next {
                return;
            }
            self.crop_draft = next;
            if sync_slider {
                self.sync_crop_angle_slider(window, cx);
            }
            self.request_crop_canvas_render(interactive, cx);
            cx.notify();
        } else {
            if self.adjust.crop == next {
                return;
            }
            self.note_adjust_before_change();
            self.adjust.crop = next;
            self.crop_draft = next;
            if sync_slider {
                self.sync_crop_angle_slider(window, cx);
            }
            self.on_adjust_changed(cx);
        }
    }

    /// 按需刷新裁切编辑态 BGRA 旋转画布（单在途合并 + 150ms 停手清晰化）。
    pub fn request_crop_canvas_render(&mut self, interactive: bool, cx: &mut Context<Self>) {
        if !self.crop_mode {
            return;
        }
        let Some(path) = self.adjust_path.clone() else {
            return;
        };
        let Some(meta) = self.items.iter().find(|m| m.primary_path == path) else {
            return;
        };
        let Some(source) = source_file_of(meta) else {
            return;
        };

        let crop = self.crop_draft.sanitized();
        let params = self.adjust.with_crop(crop);

        // 0°、无离散旋转/翻转、且色调完全中性时，直接复用现有预览母版，零旋转像素开销！
        if params.is_tone_neutral()
            && crop.angle.abs() < 1e-4
            && (crop.quarter_turns % 4) == 0
            && !crop.flip_h
            && !crop.flip_v
        {
            self.crop_canvas_pending = None;
            if self.crop_canvas_image.is_some() {
                self.drop_crop_canvas_image_now(cx);
            }
            return;
        }

        let angle_q = (crop.angle * 100.0).round() as i32;
        let tone_key = (
            (params.exposure * 100.0).round() as i32,
            params.contrast,
            params.saturation,
            params.shadows,
            params.highlights,
            params.temperature,
            params.tint,
        );
        let geom_key = (
            path.clone(),
            angle_q,
            crop.quarter_turns % 4,
            crop.flip_h,
            crop.flip_v,
            tone_key,
        );
        // 若旋转/朝向/色调都没变且已有有效纹理，纯框缩放/平移不必重算旋转整图！
        if self.crop_canvas_geom_key.as_ref() == Some(&geom_key)
            && self
                .crop_canvas_image
                .as_ref()
                .is_some_and(|(p, _)| p == &path)
        {
            return;
        }
        self.crop_canvas_geom_key = Some(geom_key);

        let max_edge = if interactive { 1000 } else { 1600 };
        if self.crop_canvas_in_flight {
            self.crop_canvas_pending = Some((path, source, params, max_edge));
        } else {
            self.crop_canvas_seq = self.crop_canvas_seq.wrapping_add(1);
            let seq = self.crop_canvas_seq;
            self.crop_canvas_in_flight = true;
            super::engine_ops::render_crop_canvas(
                cx.entity(),
                self.image_manager.clone(),
                path,
                source,
                params,
                max_edge,
                seq,
                cx,
            );
        }

        if interactive {
            self.crop_canvas_settle_seq = self.crop_canvas_settle_seq.wrapping_add(1);
            let settle_seq = self.crop_canvas_settle_seq;
            let entity = cx.entity();
            cx.spawn(async move |_weak, async_cx: &mut gpui_kit::AsyncApp| {
                async_cx
                    .background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let _ = async_cx.update(|cx| {
                    entity.update(cx, |state, cx| {
                        if state.crop_mode
                            && state.crop_canvas_settle_seq == settle_seq
                            && !state.crop_drag.is_active()
                        {
                            // 清除 geom_key 迫使 1600px 清晰版重算一次
                            state.crop_canvas_geom_key = None;
                            state.request_crop_canvas_render(false, cx);
                        }
                    });
                });
            })
            .detach();
        }
    }

    /// 撤销纯调整操作后同步内存元数据、当前焦点图面板与裁切缩略图（免整目录重扫）。
    pub fn refresh_after_adjust_undo(
        &mut self,
        outcomes: &[photo_engine::undo::UndoOutcome],
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.current_dir.clone() else {
            return;
        };
        let mut touched_focus = false;
        let mut to_refresh_thumbs: Vec<(String, photo_domain::SourceFile, CropParams)> = Vec::new();
        for outcome in outcomes {
            if outcome.result.is_err() {
                continue;
            }
            if let photo_engine::undo::UndoOp::Adjust {
                rel_path, before, ..
            } = &outcome.op
            {
                let target_full = dir.join(rel_path).to_string_lossy().to_string();
                let cropped = !before.crop.is_identity();
                let crop_hash = if cropped { before.crop.cache_hash() } else { 0 };
                if crop_hash == 0 {
                    self.cropped_thumbs.remove(&target_full);
                }
                if let Some(meta) = self.items.iter_mut().find(|m| {
                    crate::model::adjust::rel_path_of(&dir, std::path::Path::new(&m.primary_path))
                        .as_deref()
                        == Some(rel_path.as_str())
                }) {
                    meta.has_adjustments = !before.is_neutral();
                    meta.has_crop = cropped;
                    meta.crop_hash = crop_hash;
                    if crop_hash == 0 {
                        self.cropped_thumbs.remove(&meta.primary_path);
                    } else if let Some(src) = source_file_of(meta) {
                        to_refresh_thumbs.push((meta.primary_path.clone(), src, before.crop));
                    }
                    if self.adjust_path.as_deref() == Some(meta.primary_path.as_str()) {
                        self.adjust = *before;
                        self.crop_draft = before.crop;
                        self.crop_session_origin = before.crop;
                        self.crop_rotate_base = None;
                        self.adjust_dirty = false;
                        self.adjust_before_change = None;
                        touched_focus = true;
                    }
                }
            }
        }
        if touched_focus {
            if let Some(win) = window {
                self.sync_sliders(win, cx);
                self.sync_crop_angle_slider(Some(win), cx);
            }
            self.request_adjust_preview(cx);
            self.schedule_adjust_full(cx);
            if self.crop_mode {
                self.crop_canvas_geom_key = None;
                self.request_crop_canvas_render(false, cx);
            }
        }
        for (path, src, crop) in to_refresh_thumbs {
            super::engine_ops::refresh_cropped_thumb(self, path, src, crop, cx);
        }
        cx.notify();
    }

    /// 撤销批量 XMP 标记操作（如 AI 智能初筛）后即时同步内存 `CaptureMeta` 与派生管线（免重扫）。
    pub fn refresh_after_xmp_undo(
        &mut self,
        outcomes: &[photo_engine::undo::UndoOutcome],
        cx: &mut Context<Self>,
    ) -> usize {
        let mut refreshed = 0usize;
        for outcome in outcomes {
            if outcome.result.is_err() {
                continue;
            }
            if let photo_engine::undo::UndoOp::XmpMeta { path, before, .. } = &outcome.op {
                let target = path.as_path();
                if let Some(meta) = self
                    .items
                    .iter_mut()
                    .find(|m| std::path::Path::new(&m.primary_path) == target)
                {
                    meta.enrich_with_xmp(before);
                    refreshed += 1;
                }
            }
        }
        if refreshed > 0 {
            self.bump_library_content_revision();
            self.recompute_pipeline();
            cx.notify();
        }
        refreshed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::Path;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ftpt-appstate-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // 若用例将子目录设为了只读，先恢复权限再清理
                fn make_writable(p: &Path) {
                    if let Ok(meta) = std::fs::metadata(p) {
                        if meta.is_dir() {
                            let _ =
                                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
                            if let Ok(entries) = std::fs::read_dir(p) {
                                for e in entries.flatten() {
                                    make_writable(&e.path());
                                }
                            }
                        } else {
                            let _ =
                                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o644));
                        }
                    }
                }
                make_writable(&self.0);
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_data_root_priority_env_portable_and_appdir_fhs() {
        let tmp = TempDir::new("data-root");
        // 1. 显式 PHOTO_DATA_DIR 最高优先级（空串忽略）
        let env_dir = tmp.path().join("custom-data");
        assert_eq!(
            data_root_from(Some(OsString::from(&env_dir)), None, &[]),
            Some(env_dir)
        );
        assert_eq!(data_root_from(Some(OsString::from("")), None, &[]), None);

        // 2. 便携布局：exe 同级 models/
        let portable = tmp.path().join("portable");
        std::fs::create_dir_all(portable.join("models")).unwrap();
        let portable_exe = portable.join("pitta");
        assert_eq!(
            data_root_from(None, Some(&portable_exe), &[]),
            Some(portable)
        );

        // 3. AppImage / FHS 布局：usr/bin/pitta → usr/share/pitta/models
        let appdir = tmp.path().join("appdir");
        let bin_dir = appdir.join("usr").join("bin");
        let share_dir = appdir.join("usr").join("share").join("pitta");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(share_dir.join("models")).unwrap();
        let appdir_exe = bin_dir.join("pitta");
        assert_eq!(
            data_root_from(None, Some(&appdir_exe), &[]),
            Some(share_dir)
        );

        // 4. macOS .app Bundle 布局：Contents/MacOS/ftpt → Contents/Resources/models
        let mac_contents = tmp.path().join("Nest Desktop.app").join("Contents");
        let mac_bin_dir = mac_contents.join("MacOS");
        let mac_resources = mac_contents.join("Resources");
        std::fs::create_dir_all(&mac_bin_dir).unwrap();
        std::fs::create_dir_all(mac_resources.join("models")).unwrap();
        let mac_exe = mac_bin_dir.join("ftpt");
        assert_eq!(
            data_root_from(None, Some(&mac_exe), &[]),
            Some(mac_resources)
        );
    }

    #[test]
    fn test_open_global_db_in_writable_dir_with_readonly_data_root() {
        let tmp = TempDir::new("global-db-ro");
        let ro_data_root = tmp.path().join("appdir-share");
        let ro_data_dir = ro_data_root.join("data");
        std::fs::create_dir_all(&ro_data_dir).unwrap();
        let cfg_dir = tmp.path().join("writable-config");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ro_data_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            std::fs::set_permissions(&ro_data_root, std::fs::Permissions::from_mode(0o555))
                .unwrap();
            // 只读数据目录无法打开可写 SQLite（模拟 AppImage 只读 SquashFS 挂载；root 用户跳过权限限制检查）
            let write_blocked = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(ro_data_dir.join(".ro_probe"))
                .is_err();
            if write_blocked {
                assert!(
                    open_global_db_in(&ro_data_dir).is_none(),
                    "只读 data_root/data 应打开失败并降级为 None"
                );
            }
        }

        // 写入可写配置目录必须成功并持久化 global.db
        let gdb = open_global_db_in(&cfg_dir).expect("可写 config_dir 应成功打开 global.db");
        assert!(cfg_dir.join("global.db").is_file());
        assert_eq!(gdb.distinct_folder_count().unwrap(), 0);
        // 只读数据目录未被触碰
        assert!(!ro_data_dir.join("global.db").exists());
    }

    #[test]
    fn test_handle_escape_exits_lights_out_before_leaving_view() {
        use crate::theme::LightsOutMode;

        let mut state = AppState::new();
        state.view_mode = ViewMode::Preview;
        state.lights_out = LightsOutMode::Blackout;

        // 1. 浮层优先级高于关灯：先关显示/XMP 浮层，不退出关灯
        state.viewing_popover_open = true;
        assert!(state.handle_escape());
        assert!(!state.viewing_popover_open);
        assert_eq!(state.lights_out, LightsOutMode::Blackout);
        assert_eq!(state.view_mode, ViewMode::Preview);

        // 2. 无顶层浮层时：Esc 直接退出关灯，且停留在当前预览视图不踢回图库
        assert!(state.handle_escape());
        assert_eq!(state.lights_out, LightsOutMode::Off);
        assert_eq!(state.view_mode, ViewMode::Preview);

        // 3. 再次按 Esc 才从预览退回图库
        assert!(state.handle_escape());
        assert_eq!(state.view_mode, ViewMode::Grid);

        // 4. 暗光态在幻灯片中同样先退出关灯再退出幻灯片
        state.view_mode = ViewMode::Slideshow;
        state.view_before_slideshow = ViewMode::Preview;
        state.lights_out = LightsOutMode::Dim;
        assert!(state.handle_escape());
        assert_eq!(state.lights_out, LightsOutMode::Off);
        assert_eq!(state.view_mode, ViewMode::Slideshow);
    }

    #[test]
    fn test_scroll_sync_does_not_mark_done_before_layout_and_bumps_on_recompute() {
        let mut state = AppState::new();
        let v0 = state.pipeline_version;
        state.recompute_pipeline();
        assert_eq!(state.pipeline_version, v0 + 1);

        // 未布局前 viewport 宽高为 0：不能提前把 synced 标为已完成，否则首帧后会彻底丢定位
        let fkey = (state.scan_generation, state.pipeline_version, Some(0));
        assert!(!state.sync_filmstrip_to_active(fkey));
        assert_eq!(state.filmstrip_synced.get(), None);

        let gkey = (state.scan_generation, state.pipeline_version, 4, Some(0));
        assert!(!state.sync_grid_to_active(gkey));
        assert_eq!(state.grid_synced.get(), None);
    }

    fn stub_raw_meta(path: &str, index: usize) -> CaptureMeta {
        let capture = photo_domain::Capture {
            base_name: format!("IMG_{index:04}"),
            source_files: vec![photo_domain::SourceFile {
                path: PathBuf::from(path),
                format: ImageFormat::from_extension("RW2").unwrap(),
                file_size: Some(1024),
            }],
            primary_index: 0,
        };
        CaptureMeta::from_capture(&capture, index)
    }

    #[test]
    fn test_preview_cancel_lifecycle_on_photo_switch() {
        let mut state = AppState::new();
        state.items = vec![
            stub_raw_meta("/tmp/a.RW2", 0),
            stub_raw_meta("/tmp/b.RW2", 1),
        ];
        state.display_order = vec![0, 1];
        state.select_single(0);

        let prev_tok = state.begin_preview_load("/tmp/a.RW2".into());
        let full_tok = state.begin_preview_full_load("/tmp/a.RW2".into());
        let raw16_tok = state
            .begin_raw16_load("/tmp/a.RW2".into())
            .expect("first raw16 load should return token");
        // 同路径已在途时去重，不重复发起也不取消正在跑的令牌
        assert!(state.begin_raw16_load("/tmp/a.RW2".into()).is_none());
        assert!(!raw16_tok.load(Ordering::Relaxed));

        // 切图到第二张：旧三类令牌全部立即置 true，且去重槽位清空
        state.select_single(1);
        assert!(prev_tok.load(Ordering::Relaxed));
        assert!(full_tok.load(Ordering::Relaxed));
        assert!(raw16_tok.load(Ordering::Relaxed));
        assert!(state.preview_request.is_none());
        assert!(state.preview_full_request.is_none());
        assert!(state.raw16_request.is_none());

        // 新图发起加载使用全新令牌（初始为 false）
        let prev_tok2 = state.begin_preview_load("/tmp/b.RW2".into());
        assert!(!prev_tok2.load(Ordering::Relaxed));
        assert!(!Arc::ptr_eq(&prev_tok, &prev_tok2));
    }

    #[test]
    fn test_preview_full_cancel_on_zoom_out_and_reenter() {
        let mut state = AppState::new();
        state.preview_zoom = 0.0; // 1:1
        let full_tok = state.begin_preview_full_load("/tmp/a.RW2".into());
        assert!(!full_tok.load(Ordering::Relaxed));
        assert_eq!(state.preview_full_request.as_deref(), Some("/tmp/a.RW2"));

        // 退出 1:1（缩小回适应窗口）：取消旧令牌并清空去重标记
        state.cancel_preview_full_load();
        assert!(full_tok.load(Ordering::Relaxed));
        assert!(state.preview_full_request.is_none());

        // 再次进入 1:1 时可重新发起加载并使用新令牌
        let full_tok2 = state.begin_preview_full_load("/tmp/a.RW2".into());
        assert!(!full_tok2.load(Ordering::Relaxed));
        assert!(!Arc::ptr_eq(&full_tok, &full_tok2));
    }

    #[test]
    fn test_preview_cancel_on_view_exit_and_drop() {
        let mut state = AppState::new();
        state.view_mode = ViewMode::Preview;
        let t_prev = state.begin_preview_load("/tmp/a.RW2".into());
        let t_full = state.begin_preview_full_load("/tmp/a.RW2".into());
        let t_raw16 = state.begin_raw16_load("/tmp/a.RW2".into()).unwrap();
        let t_cmp = state.begin_compare_secondary_load("/tmp/b.RW2".into());

        // Esc 从预览退回图库：所有四类在途解码全部取消
        assert!(state.handle_escape());
        assert_eq!(state.view_mode, ViewMode::Grid);
        assert!(t_prev.load(Ordering::Relaxed));
        assert!(t_full.load(Ordering::Relaxed));
        assert!(t_raw16.load(Ordering::Relaxed));
        assert!(t_cmp.load(Ordering::Relaxed));

        // 关闭窗口 / AppState Drop 同样取消全部在途任务
        let t_drop_prev = state.begin_preview_load("/tmp/c.RW2".into());
        let t_drop_full = state.begin_preview_full_load("/tmp/c.RW2".into());
        let t_drop_raw16 = state.begin_raw16_load("/tmp/c.RW2".into()).unwrap();
        let t_drop_cmp = state.begin_compare_secondary_load("/tmp/d.RW2".into());
        drop(state);
        assert!(t_drop_prev.load(Ordering::Relaxed));
        assert!(t_drop_full.load(Ordering::Relaxed));
        assert!(t_drop_raw16.load(Ordering::Relaxed));
        assert!(t_drop_cmp.load(Ordering::Relaxed));
    }

    #[test]
    fn test_shadow_boost_toggle_invalidates_preview_full_and_preserves_adjust() {
        let mut state = AppState::new();
        let dummy_img = Arc::new(gpui_kit::Image::from_bytes(
            gpui_kit::ImageFormat::Jpeg,
            vec![0xff, 0xd8, 0xff, 0xd9],
        ));
        let path = "/tmp/backlit.RW2".to_string();

        // 模拟 1:1 下已加载未提亮 RAW 全分辨率帧
        let full_token = state.begin_preview_full_load(path.clone());
        state.preview_full = Some((path.clone(), dummy_img.clone()));
        let seq0 = state.adjust_full_render_seq;

        // 1. 开启暗部提亮：清掉旧全分辨率槽位、取消在途 1:1 解码、推进 seq，且不动 adjust
        state.apply_shadow_boost_toggle_state();
        assert!(state.preview_shadow_boost);
        assert!(state.preview_full.is_none());
        assert!(state.preview_full_toned_params.is_none());
        assert!(state.preview_full_toned_request.is_none());
        assert!(state.preview_full_request.is_none());
        assert!(full_token.load(Ordering::Relaxed));
        assert_eq!(state.adjust_full_render_seq, seq0.wrapping_add(1));
        assert!(state.adjust.is_neutral());
        assert!(!state.adjust_dirty);

        // 模拟 1:1 下提亮全分辨率帧已写回 preview_full，且又有一帧在途
        state.preview_full = Some((path.clone(), dummy_img));
        state.preview_full_toned_params = Some((path.clone(), AdjustParams::default(), true));
        state.preview_full_toned_request = Some((path, AdjustParams::default(), true));
        let seq1 = state.adjust_full_render_seq;
        let render_seq_before_off = state.adjust_render_seq;

        // 2. 关闭暗部提亮：必须清掉 preview_full 并再次推进 adjust_full_render_seq，
        //    避免中性 RAW 在 1:1 下滞留提亮帧或被迟到提亮帧覆盖
        state.apply_shadow_boost_toggle_state();
        assert!(!state.preview_shadow_boost);
        assert!(state.preview_full.is_none());
        assert!(state.preview_full_toned_params.is_none());
        assert!(state.preview_full_toned_request.is_none());
        assert_eq!(state.adjust_full_render_seq, seq1.wrapping_add(1));
        assert_eq!(
            state.adjust_render_seq,
            render_seq_before_off.wrapping_add(1)
        );
        assert!(state.adjust.is_neutral());
        assert!(!state.adjust_dirty);
    }

    #[test]
    fn test_media_preview_failed_prevents_infinite_retry_and_clears_on_lifecycle() {
        let mut state = AppState::new();
        let wav = "/tmp/broken.wav".to_string();
        let mp4 = "/tmp/clip.mp4".to_string();

        // 初始允许请求；空文件跳过
        assert!(state.should_request_media_preview(&wav, false));
        assert!(!state.should_request_media_preview(&wav, true));

        // 在途去重
        let _token = state.begin_media_preview_load(wav.clone());
        assert!(!state.should_request_media_preview(&wav, false));

        // 模拟后台失败：清 request、记 failed → 必须停止重试
        state.media_preview_request = None;
        state.media_preview_failed = Some(wav.clone());
        assert!(!state.should_request_media_preview(&wav, false));

        // 切到另一条媒体路径允许正常请求，并清空先前失败记录
        assert!(state.should_request_media_preview(&mp4, false));
        let _token2 = state.begin_media_preview_load(mp4.clone());
        assert!(state.media_preview_failed.is_none());

        // 若路径从目录移除，prune_preview_if_absent 清掉失败记录
        state.media_preview_request = None;
        state.media_preview_failed = Some(wav.clone());
        state.items.clear();
        state.prune_preview_if_absent();
        assert!(state.media_preview_failed.is_none());
        assert!(state.should_request_media_preview(&wav, false));

        // cancel_media_preview_load 同样清空失败记录并置取消令牌
        let token3 = state.begin_media_preview_load(wav.clone());
        state.media_preview_failed = Some(wav.clone());
        state.cancel_media_preview_load();
        assert!(token3.load(Ordering::Relaxed));
        assert!(state.media_preview_failed.is_none());
        assert!(state.should_request_media_preview(&wav, false));
    }

    #[test]
    fn test_pick_compare_secondary_index_skips_video_and_audio() {
        let mut state = AppState::new();
        let make_item = |name: &str, path: &str, fmt: photo_domain::ImageFormat, id: usize| {
            CaptureMeta::from_capture(
                &photo_domain::Capture {
                    base_name: name.into(),
                    source_files: vec![photo_domain::SourceFile {
                        path: PathBuf::from(path),
                        format: fmt,
                        file_size: Some(2048),
                    }],
                    primary_index: 0,
                },
                id,
            )
        };

        state.items = vec![
            make_item("bird", "/tmp/bird.jpg", photo_domain::ImageFormat::Jpeg, 0),
            make_item("song", "/tmp/song.wav", photo_domain::ImageFormat::Other, 1),
            make_item("clip", "/tmp/clip.mp4", photo_domain::ImageFormat::Other, 2),
            make_item("owl", "/tmp/owl.jpg", photo_domain::ImageFormat::Jpeg, 3),
        ];
        state.display_order = vec![0, 1, 2, 3];
        // 即使多选了图片 + 录音，对比副图仍必须跳过录音与视频，选中 owl.jpg (3)
        state.selected_indices = vec![0, 1];
        assert_eq!(state.pick_compare_secondary_index(0), Some(3));

        // 反向扫描：以 owl.jpg (3) 为主图，向前跳过视频与录音找到 bird.jpg (0)
        state.selected_indices = vec![3];
        assert_eq!(state.pick_compare_secondary_index(3), Some(0));

        // 若目录中只有一张图片其余全是视频/录音，必须返回 None 而非把非图片塞进对比窗格
        state.items.truncate(3);
        state.display_order = vec![0, 1, 2];
        state.selected_indices = vec![0, 1, 2];
        assert_eq!(state.pick_compare_secondary_index(0), None);
    }

    fn state_with_plugin_manifest(tag: &str, manifest_toml: &str) -> (TempDir, AppState) {
        let tmp = TempDir::new(tag);
        let user_dir = tmp.path().join("user_plugins");
        let data_root = tmp.path().join("data_root");
        let plugin_dir = user_dir.join("org.example.host-bindings");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::create_dir_all(&data_root).unwrap();
        std::fs::write(plugin_dir.join("plugin.toml"), manifest_toml).unwrap();
        let mut state = AppState::new();
        state.plugin_manager = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir),
            Some(data_root),
            Default::default(),
            false,
        );
        (tmp, state)
    }

    #[test]
    fn test_export_template_tokens_from_plugin_bindings() {
        let manifest = r#"
schema = 1
id = "org.example.host-bindings"
name = "示例扩展"
version = "1.0.0"
category = "interop"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
priority = 20
token = "{region}"
value = "华东"

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
priority = 10
token = "flag"
value = true

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
priority = 5
token = "region"
value = "华南"

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
priority = 5
token = "{seq_suffix}"
value = 7

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
priority = 5
token = "ratio"
value = 1.5
"#;
        let (_tmp, state) = state_with_plugin_manifest("tokens", manifest);
        let tokens = state.export_template_tokens();
        assert_eq!(tokens.get("region").map(String::as_str), Some("华东"));
        assert_eq!(tokens.get("flag").map(String::as_str), Some("true"));
        assert_eq!(tokens.get("seq_suffix").map(String::as_str), Some("7"));
        assert_eq!(tokens.get("ratio").map(String::as_str), Some("1.5"));

        let ctx = photo_engine::template::NameTemplateContext {
            name: "IMG_001".into(),
            species: None,
            date: None,
            camera: None,
            seq: 1,
        };
        let rendered = photo_engine::template::render_name_template_with_tokens(
            "{region}_{flag}_{seq_suffix}_{ratio}",
            &ctx,
            &tokens,
        );
        assert_eq!(rendered, "华东_true_7_1.5");
    }

    #[test]
    fn test_plugin_adjust_presets_parse_and_clamp_without_touching_config() {
        let manifest = r#"
schema = 1
id = "org.example.host-bindings"
name = "示例扩展"
version = "1.0.0"
category = "interop"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "edit.preset"
driver = "declarative_preset"
priority = 20
name = "胶片"
exposure = 9.0
contrast = 200
saturation = -150
shadows = 12
highlights = -8
temperature = 6
tint = 3

[[extensions]]
point = "edit.preset"
driver = "declarative_preset"
priority = 10
title = "标题预设"
exposure = 0.6

[[extensions]]
point = "edit.preset"
driver = "declarative_preset"
priority = 5
exposure = 0.3
"#;
        let (_tmp, state) = state_with_plugin_manifest("presets", manifest);
        let presets = state.plugin_adjust_presets();
        assert_eq!(presets.len(), 3);
        assert_eq!(presets[0].name, "胶片");
        assert_eq!(presets[0].exposure, 3.0);
        assert_eq!(presets[0].contrast, 100);
        assert_eq!(presets[0].saturation, -100);
        assert_eq!(presets[0].shadows, 12);
        assert_eq!(presets[0].highlights, -8);
        assert_eq!(presets[0].temperature, 6);
        assert_eq!(presets[0].tint, 3);
        assert_eq!(presets[1].name, "标题预设");
        assert_eq!(presets[1].exposure, 0.6);
        assert_eq!(presets[2].name, "示例扩展");
        assert_eq!(presets[2].exposure, 0.3);
        assert!(
            state.app_config.adjust_presets.is_empty(),
            "插件预设不应写入用户配置预设列表"
        );
    }

    #[test]
    fn test_is_current_dir_removable_decoupled_from_raw_plugin_disabled() {
        let mut state = AppState::new();
        state.current_dir = Some(PathBuf::from("/local/photos"));
        state.scan_skip_raw = true;
        state.scan_skip_raw_reason = ScanSkipRawReason::RawPluginDisabled;
        state.scan_removable_device = None;
        assert!(
            !state.is_current_dir_removable(),
            "disabling RAW decode plugin must never trigger removable read-only mode"
        );
        assert!(state.evaluate_action_when(Some("writable_dir"), false));

        state.scan_removable_device = Some("SD_CARD".into());
        assert!(state.is_current_dir_removable());
        assert!(!state.evaluate_action_when(Some("writable_dir"), false));
    }

    #[test]
    fn test_recognizer_resident_flag_is_lock_free() {
        let state = AppState::new();
        assert!(!state.is_recognizer_resident());
        // 即使识别器锁正被后台线程持有，is_recognizer_resident 也必须立即无锁返回。
        let _hold = state.recognizer.lock();
        set_recognizer_resident(&state.recognizer, true);
        assert!(state.is_recognizer_resident());
        set_recognizer_resident(&state.recognizer, false);
        assert!(!state.is_recognizer_resident());
    }

    #[test]
    fn test_handle_escape_closing_dialog_preserves_plugin_center_view() {
        let mut state = AppState::new();
        state.active_plugin_center_view = Some("pitta.bundled.birding-atlas::species_atlas".into());
        state.active_dialog = Some(ActiveDialog::Settings);
        assert!(state.handle_escape());
        assert_eq!(state.active_dialog, None);
        assert_eq!(
            state.active_plugin_center_view.as_deref(),
            Some("pitta.bundled.birding-atlas::species_atlas"),
            "closing a dialog must not clear active_plugin_center_view"
        );
        // 第二次 Esc 才退出插件中央主视图
        assert!(state.handle_escape());
        assert_eq!(state.active_plugin_center_view, None);
    }

    #[test]
    fn test_evaluate_action_when_supports_has_target_photo() {
        let mut state = AppState::new();
        state.current_dir = Some(PathBuf::from("/tmp"));
        assert!(!state.evaluate_action_when(Some("has_selection"), false));
        assert!(state.evaluate_action_when(Some("has_selection"), true));
        assert!(!state.evaluate_action_when(Some("has_items"), true));
        assert!(state.evaluate_action_when(Some("has_dir"), false));
        assert!(state.evaluate_action_when(Some("writable_dir"), false));
        state.current_dir = None;
        assert!(!state.evaluate_action_when(Some("writable_dir"), false));
    }

    #[test]
    fn test_per_side_active_plugin_tool_windows_are_independent() {
        use crate::model::workspace::ToolWindowPlacement;
        let mut wins = ActivePluginToolWindows::default();
        wins.left = Some("p1::left_slot".into());
        wins.right = Some("p2::right_slot".into());
        wins.bottom = Some("p3::bottom_slot".into());
        wins.clear(ToolWindowPlacement::Right);
        assert_eq!(wins.left.as_deref(), Some("p1::left_slot"));
        assert_eq!(wins.right, None);
        assert_eq!(wins.bottom.as_deref(), Some("p3::bottom_slot"));

        wins.retain_enabled(|pid| pid != "p3");
        assert_eq!(wins.left.as_deref(), Some("p1::left_slot"));
        assert_eq!(wins.bottom, None);
    }

    #[test]
    fn test_plugin_alert_stats_dedupes_incompatible_and_updatable() {
        let incompat_manifest = r#"
schema = 1
id = "org.example.incompat"
name = "旧插件"
version = "1.0.0-alpha"
category = "interop"
pitta_version = ">=99.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
token = "demo"
value = "1"
"#;
        let (_tmp, mut state) = state_with_plugin_manifest("alerts", incompat_manifest);
        let resolved_map = HashMap::from([(
            "org.example.incompat".to_string(),
            photo_plugin::ResolvedRelease {
                release: photo_plugin::RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.1.0, <9.0.0".into(),
                    wit_world: None,
                    onnx_opset: None,
                    archive: "org.example.incompat-1.0.0.pp".into(),
                    archive_mirrors: Vec::new(),
                    size_bytes: 1024,
                    sha256: "abc".into(),
                    files: Vec::new(),
                    requires: Vec::new(),
                    recommends: Vec::new(),
                    enhances: Vec::new(),
                },
                skipped_newer_version: None,
            },
        )]);
        let stats = state.plugin_alert_stats_with_resolved(&resolved_map);
        assert_eq!(stats.incompatible_count, 1);
        assert_eq!(stats.update_count, 1);
        assert_eq!(
            stats.total_alerts, 1,
            "incompatible + updatable plugin must not be double-counted"
        );
        state
            .plugin_runtime
            .note_render_fault("org.example.incompat", "boom");
        let stats2 = state.plugin_alert_stats_with_resolved(&resolved_map);
        assert_eq!(stats2.faulted_count, 1);
        assert_eq!(stats2.total_alerts, 1);

        // 同时验证兼容插件的 semver pre-release 比较：1.0.0-alpha < 1.0.0 触发更新，1.0.0 == 1.0.0 不触发
        let prerelease_manifest = r#"
schema = 1
id = "org.example.host-bindings"
name = "测试预发布"
version = "1.0.0-alpha"
category = "interop"
pitta_version = ">=0.1.0, <9.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "export.naming_token"
driver = "declarative_token"
token = "demo"
value = "1"
"#;
        let (_tmp2, state_pre) = state_with_plugin_manifest("alerts-pre", prerelease_manifest);
        let resolved_pre = HashMap::from([(
            "org.example.host-bindings".to_string(),
            photo_plugin::ResolvedRelease {
                release: photo_plugin::RemoteRelease {
                    version: "1.0.0".into(),
                    pitta_version: ">=0.1.0, <9.0.0".into(),
                    wit_world: None,
                    onnx_opset: None,
                    archive: "org.example.host-bindings-1.0.0.pp".into(),
                    archive_mirrors: Vec::new(),
                    size_bytes: 1024,
                    sha256: "abc".into(),
                    files: Vec::new(),
                    requires: Vec::new(),
                    recommends: Vec::new(),
                    enhances: Vec::new(),
                },
                skipped_newer_version: None,
            },
        )]);
        let stats_pre = state_pre.plugin_alert_stats_with_resolved(&resolved_pre);
        assert_eq!(stats_pre.incompatible_count, 0);
        assert_eq!(stats_pre.update_count, 1);
        assert_eq!(stats_pre.total_alerts, 1);
    }

    #[test]
    fn test_bif_filter_unified_on_tag_filter() {
        let mut state = AppState::new();
        assert!(!state.is_bif_filter_active());
        state.toggle_bif_filter();
        assert!(state.is_bif_filter_active());
        assert!(!state.criteria.bif_only);
        assert_eq!(
            state.criteria.tag_filter,
            vec![photo_domain::TAG_KEY_IN_FLIGHT.to_string()]
        );
        assert!(state.is_smart_view_active(&SmartViewId::BirdsInFlight));
        state.toggle_bif_filter();
        assert!(!state.is_bif_filter_active());
        assert!(state.criteria.tag_filter.is_empty());
    }
}
