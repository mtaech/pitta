//! Command 与 StateEvent。Command 是唯一的写入口，StateEvent 是唯一的变更通知。

use std::sync::Arc;

use photo_domain::{AdjustParams, SortBy, SortDirection};

use crate::revision::{DomainSet, Revision};
use crate::state::{State, ViewMode};
use pitta_model::adjust::AdjustField;
use pitta_theme::LightsOutMode;

/// 变更来源：谁触发的这次提交。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeOrigin {
    /// 用户操作。
    User,
    /// 后台任务（任务键与世代号）。
    Task(String, u64),
    /// 插件（插件 id）。
    Plugin(String),
    /// 系统内部（初始化、生命周期等）。
    System,
}

impl ChangeOrigin {
    /// 系统来源常量。
    pub fn system() -> Self {
        ChangeOrigin::System
    }

    /// 用户来源常量。
    pub fn user() -> Self {
        ChangeOrigin::User
    }
}

/// 状态栏消息、toast、焦点请求、滚动请求。
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// 状态栏消息。
    Status { text: String },
    /// 瞬态 toast。
    Toast {
        kind: ToastKind,
        text: String,
        ttl_ms: u64,
    },
    /// 焦点请求（由 pitta-app 消费）。
    Focus(FocusRequest),
    /// 滚动请求（由 pitta-app 消费）。
    ScrollTo(ScrollAnchor),
}

/// toast 语义类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

/// 焦点请求目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusRequest {
    Root,
    CommandPalette,
    SearchInput,
    ReviewPanel,
}

/// 滚动锚点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollAnchor {
    GridItem(usize),
    FilmstripItem(usize),
    ReviewSubject(u32),
}

/// 任务板快照（S3 的 TaskBoard 接入前占位结构；S2 不发 Tasks 增量）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSnapshot {
    pub key: String,
    pub generation: u64,
    pub running: bool,
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub current: Option<String>,
}

/// 状态变更通知。批量提交后只发一条，按域去重。
#[derive(Debug, Clone, PartialEq)]
pub struct StateEvent {
    /// 全局提交序号，单调递增。
    pub revision: Revision,
    /// 本次涉及的域。
    pub domains: DomainSet,
    /// 变更来源。
    pub origin: ChangeOrigin,
    /// 任务板增量（仅 Tasks 域）。
    pub tasks: Vec<TaskSnapshot>,
    /// 状态栏消息、toast、焦点请求、滚动请求。
    pub notices: Vec<Notice>,
}

impl StateEvent {
    /// 构造一个只带修订域的事件。
    pub fn new(revision: Revision, domains: DomainSet, origin: ChangeOrigin) -> Self {
        Self {
            revision,
            domains,
            origin,
            tasks: Vec::new(),
            notices: Vec::new(),
        }
    }

    /// 事件是否涉及某域。
    pub fn touches(&self, d: crate::revision::RevisionDomain) -> bool {
        self.domains.contains(d)
    }
}

/// 订阅回调。在 StateStore 的锁外执行，只携带 StateEvent。
pub type Sink = Arc<dyn Fn(&StateEvent) + Send + Sync>;

/// 事务结果：本次应用涉及的域与附带的 notice。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Applied {
    pub domains: DomainSet,
    pub notices: Vec<Notice>,
}

impl Applied {
    /// 无变更。
    pub fn none() -> Self {
        Self::default()
    }

    /// 只带一个域的变更。
    pub fn domain(d: crate::revision::RevisionDomain) -> Self {
        Self {
            domains: DomainSet::single(d),
            notices: Vec::new(),
        }
    }

    /// 合并另一个 Applied。
    pub fn merge(mut self, other: Applied) -> Self {
        self.domains = self.domains.union(other.domains);
        self.notices.extend(other.notices);
        self
    }

    /// 加入一个域。
    pub fn insert(&mut self, d: crate::revision::RevisionDomain) {
        self.domains.insert(d);
    }

    /// 加入一条 notice。
    pub fn push_notice(&mut self, notice: Notice) {
        self.notices.push(notice);
    }
}

/// 快捷筛选模式（与过滤栏快捷按钮及 nsh 桥对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickFilter {
    All,
    Pick,
    Review,
    Unrecognized,
}

/// 用户动作命令。`StateStore::apply_command` 消费命令并返回 `Applied`。
///
/// 命令覆盖有语义的入口；具体方法保持在 `State` 上，命令只做参数转发与域标记。
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// 单击选中。
    SelectSingle(usize),
    /// Ctrl 单击切换选择。
    ToggleSelect(usize),
    /// Shift 单击范围选择。
    SelectRange(usize),
    /// 全选当前筛选结果。
    SelectAll,
    /// 取消全选。
    DeselectAll,
    /// 设置排序方式与方向。
    SetSort {
        by: SortBy,
        direction: SortDirection,
    },
    /// 设置排序方式（保持方向）。
    SetSortBy(SortBy),
    /// 设置搜索词。
    SetSearchQuery(String),
    /// 清空搜索词。
    ClearSearchQuery,
    /// 切换视图模式。
    SetViewMode(ViewMode),
    /// 进入/退出裁切模式。
    EnterCropMode,
    CommitCrop,
    CancelCrop,
    /// 滚轮缩放预览（倍率因子）。
    ZoomPreviewStep(f64),
    /// 设置某个调整字段。
    SetAdjustField {
        field: AdjustField,
        raw: f32,
    },
    /// 按增量步进某个调整字段（量化 + 钳制）。
    StepAdjustField {
        field: AdjustField,
        delta: f32,
    },
    /// 重置某个调整字段。
    ResetAdjustField(AdjustField),
    /// 重置全部调整。
    ResetAllAdjustments,
    /// 同步预览缩放与平移视口状态。
    SetPreviewView {
        zoom: f64,
        pan: (f64, f64),
    },
    /// 堆叠组间移动。
    NavigateStackGroup(isize),
    /// 堆叠内移动。
    NavigateIntraStack(isize),
    /// 打开右键菜单。
    OpenPhotoContextMenu {
        x: f32,
        y: f32,
        target: String,
    },
    /// 关闭右键菜单。
    CloseContextMenu,
    /// 右键菜单移动高亮项。
    MoveContextMenuSelection(i32),
    /// 打开对话框。
    OpenDialog(crate::state::ActiveDialog),
    /// 关闭对话框。
    CloseDialog,
    /// 设置状态栏消息。
    SetStatusMessage(String),
    /// 设置面板宽度等视图状态（通用轻量命令）。
    SetGridColumns(usize),
    /// 切换灯模式到指定档位。
    SetLightsOut(LightsOutMode),
    /// 切换灯模式三态循环。
    CycleLightsOut,
    /// 重算管线。
    RecomputePipeline,
    /// 切换一个语义芯片。
    ToggleSemanticChip(photo_engine::semantic_search::SemanticChip),
    /// 清空语义状态。
    ClearSemanticState,
    /// 打开目录：切换 current_dir、清空旧清单并重置管线；扫描由任务层发起。
    OpenDirectory(String),
    /// 关闭目录：清空 current_dir、清单、选中与缩略图缓存。
    CloseDirectory,
    /// 重扫当前目录：保持 current_dir 与扫描模式，只重置清单与管线。
    Rescan,
    /// 更新应用设置项（键名映射至 AppConfig 字段或 extra_settings 兜底）。
    SetSetting {
        key: String,
        value: String,
    },
    /// 执行当前打开的右键菜单中匹配稳定 ID 的可用项。
    RunContextMenuItem {
        id: String,
    },
    /// 批量/单张设置评分（钳制到 0..=5）。
    SetRating(u8),
    /// 批量/单张设置旗标（Pick / Reject / 清除）。
    SetFlag(Option<photo_domain::Flag>),
    /// 批量/单张设置色标。
    SetColorLabel(photo_domain::ColorLabel),
    /// 撤销最近一次操作。
    Undo,
    /// 复制当前调整参数。
    CopyAdjustments,
    /// 粘贴调整参数（保留目标裁切）。
    PasteAdjustments,
    /// 跳转到当前显示列表首张。
    NavigateFirst,
    /// 跳转到当前显示列表末张。
    NavigateLast,
    /// 切换幻灯片播放/暂停。
    ToggleSlideshowPlay,
    /// 重置预览缩放到适应窗口。
    ResetPreviewZoom,
    /// 在适应窗口与 1:1 像素视图间切换。
    ToggleOneToOne,
    /// 切换双图对比模式。
    ToggleCompare,
    /// 切换识别框叠加显示。
    ToggleBbox,
    /// 切换对焦点叠加显示。
    ToggleFocus,
    /// 切换高光/阴影剪切警告。
    ToggleClipping,
    /// 循环对焦峰值模式（关闭 → 细节 → 边缘 → 关闭）。
    CycleFocusPeaking,
    /// 显式设置对焦峰值模式（关闭 / 细节 / 边缘）。
    SetFocusPeakingMode(photo_engine::peaking::FocusPeakingMode),
    /// 循环对焦峰值高亮颜色（绿 → 红 → 青 → 绿）。
    CycleFocusPeakingColor,
    /// 循环对焦峰值灵敏度档位（低 → 中 → 高 → 低）。
    CycleFocusPeakingSensitivity,
    /// 切换仅预览暗部提亮。
    ToggleShadowBoost,
    /// 切换明暗主题模式（dark ↔ light）。
    ToggleThemeMode,
    /// 设置裁切草稿归一化矩形（x, y, w, h）。
    SetCropRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// 设置裁切拉直旋转角度（度，钳制 -45..=45）。
    SetCropRotation(f32),
    /// 重置裁切参数为恒等裁切。
    ResetCrop,
    /// 循环构图参考线模式。
    CycleCropGuide,
    /// 翻转构图参考线方向/象限。
    FlipCropGuideOrientation,
    /// 互换裁切框横竖方向。
    FlipCropOrientation,
    /// 切换裁切长宽比锁定。
    ToggleCropAspectLock,
    /// 循环裁切参考线显隐策略。
    CycleCropOverlayVisibility,
    /// 切换水平拉直工具。
    ToggleCropStraighten,
    /// 顺时针旋转 90°。
    Rotate90Cw,
    /// 逆时针旋转 90°。
    Rotate90Ccw,
    /// 水平镜像翻转。
    FlipHorizontal,
    /// 垂直镜像翻转。
    FlipVertical,
    /// 校核台：上一个主体。
    ReviewPrevSubject,
    /// 校核台：下一个主体。
    ReviewNextSubject,
    /// 校核台：按候选下标改判当前主体物种。
    ReviewPickCandidate(usize),
    /// 校核台：确认当前主体并跳至下一个待复核主体（本张清完自动切下一张待复核照片）。
    ReviewConfirmSubject,
    /// 校核台：确认当前照片所有剩余未核实主体并推进至下一张待复核照片。
    ReviewConfirmAllSubjects,
    /// 校核台：跳过当前主体，前往本张下一只待复核主体或下一张待复核照片。
    ReviewSkipSubject,
    /// 校核台：按物种展示名批量确认当前照片该组内未核实主体。
    ReviewConfirmSpeciesCluster(String),
    /// 校核台：对当前主体（无主体框时创建整图手动主体）手动指定物种。
    ReviewSetManualSpecies {
        cn: String,
        latin: String,
    },
    /// 校核台：单步立即删除当前主体（可 Ctrl+Z 撤销）。
    ReviewDeleteSubject,
    /// 校核台：逐级退出（取消删除确认 → 退出同种聚合 → 退出校核焦点）。
    ReviewExit,
    /// 校核台：下一张照片（优先待复核）。
    ReviewNextPhoto,
    /// 校核台：上一张照片（优先待复核）。
    ReviewPrevPhoto,
    /// 显式设置检测框叠加层开关。
    SetShowBbox(bool),
    /// 按媒体类型筛选（None = 全部）。
    SetMediaKind(Option<photo_domain::MediaKind>),
    /// 快捷筛选（all / pick / review / unrecognized）。
    SetQuickFilter(QuickFilter),
    /// 设置网格堆叠模式（不直接写盘，写盘走 SetSetting）。
    SetStackMode(photo_config::StackMode),
    /// 切换/设置批量操作忽略筛选安全锁。
    ToggleBatchIgnoreFilter(Option<bool>),
    /// 清空所有筛选条件与语义状态（保留复核阈值）。
    ClearAllFilters,
    /// 设置最低评分筛选（0 = 不限，1..=5 = >= N 星）。
    SetMinRating(u8),
    /// 切换收藏目录状态。
    ToggleFavoriteDir(std::path::PathBuf),
    /// 从最近打开列表移除指定目录。
    RemoveRecentDir(std::path::PathBuf),
    /// 将当前焦点图的 7 项色调参数套用到选中集（保留各自裁切）。
    ApplyAdjustmentsToSelection,
    /// 沿用可见顺序里上一张照片的 7 项色调参数（保留各自裁切）。
    ReusePreviousAdjustments,
    /// 运行图像自动标签模型（无模型时给出明确提示）。
    RunImageTaggers,
    /// 切换或显式设置预览框选识别模式。
    ToggleRegionSelect(Option<bool>),
    /// 预览主体居中放大 / 复位切换。
    CenterSubject,
    /// 以当前照片的语义向量检索相似画面。
    FindSimilar,
    /// 提取当前目录照片的语义向量。
    ExtractEmbeddings,
    /// 展开或收起语义检索栏（`None` 为切换）。
    ToggleSemanticBar(Option<bool>),
    /// 开始保存到电脑（复制任务）。
    StartCopy,
    /// 取消进行中的保存到电脑任务。
    CancelCopy,
    /// 按物种名筛选（`None` 或空串清空）。
    SetSpeciesFilter(Option<String>),
    /// 按足迹地点名筛选（`None` 或空串清空）。
    SetLocationFilter(Option<String>),
    /// 按文件格式筛选（`None` = 全部）。
    SetFormatFilter(Option<photo_domain::ImageFormat>),
    /// 按旗标筛选（支持 Pick / Reject / 未标记）。
    SetFlagFilter {
        flag: Option<photo_domain::Flag>,
        unflagged: bool,
    },
    /// 按色标筛选（`None` 或 `ColorLabel::None` = 全部）。
    SetColorFilter(Option<photo_domain::ColorLabel>),
    /// 按识别状态筛选。
    SetRecognitionFilter(photo_domain::RecognitionFilter),
    /// 开关客户端自绘标题栏。
    SetClientTitleBar(bool),
    /// 为选中照片添加关键词并持久化到 folder_db。
    AddKeyword(String),
    /// 从选中照片移除关键词并持久化到 folder_db。
    RemoveKeyword(String),
    /// 确认删除插件请求移至回收站的文件列表（仅针对 `pending_plugin_trash.paths`）。
    ConfirmPluginTrash,
    /// 取消插件请求移至回收站操作。
    CancelPluginTrash,
    /// 选中当前照片的指定主体框（`None` 清空主体选中）。
    SelectSubject(Option<u32>),
    /// 立即删除当前照片的指定主体（持久化到 folder_db/global_db 并登记撤销栈）。
    DeleteSubject(u32),
    /// 切换到当前照片所属堆叠组的第 `member_index` 个成员（0 基）。
    SelectStackMember(usize),
    /// 将当前照片设为所属堆叠组的主图（移至组首并置为 active）。
    PromoteStackLeader,
    /// 保存当前 7 项色调参数为命名调色预设并持久化到 `app_config.adjust_presets`。
    SaveAdjustPreset {
        name: String,
    },
    /// 应用指定名称的调色预设到当前作用域照片（保留各自裁切）。
    ApplyAdjustPreset {
        name: String,
    },
    /// 删除指定名称的调色预设并持久化。
    DeleteAdjustPreset {
        name: String,
    },
    /// 保存命名导出预设并持久化到 `app_config.export_presets`（`photo_config::ExportPreset` 无 `format` 字段，仅保存 `name`/`long_edge`/`quality`/`template`）。
    SaveExportPreset {
        name: String,
        format: String,
        quality: u8,
        long_edge: Option<u32>,
        template: String,
    },
    /// 删除指定名称的导出预设并持久化。
    DeleteExportPreset {
        name: String,
    },
    /// 设置相似画面检索阈值（0.0..=1.0）并重算管线。
    SetSimilarityThreshold(f32),
    /// 退出相似画面检索并重算管线。
    ExitSimilaritySearch,
}

/// 为右键菜单动作生成稳定的字符串 ID（供前后端派发与测试复用）。
pub fn context_menu_action_id(action: pitta_model::context_menu::ContextMenuAction) -> String {
    use pitta_model::context_menu::ContextMenuAction as A;
    match action {
        A::OpenPreview => "open_preview".to_string(),
        A::PlayExternal => "play_external".to_string(),
        A::CopyImage => "copy_image".to_string(),
        A::CopyPath => "copy_path".to_string(),
        A::OpenFolder => "open_folder".to_string(),
        A::SetPick => "set_pick".to_string(),
        A::SetReject => "set_reject".to_string(),
        A::ClearFlag => "clear_flag".to_string(),
        A::RateFive => "rate_five".to_string(),
        A::MoveToTrash => "move_to_trash".to_string(),
        A::ConfirmSubject(n) => format!("confirm_subject:{n}"),
        A::CorrectSubject(n) => format!("correct_subject:{n}"),
        A::DeleteSubject(n) => format!("delete_subject:{n}"),
        A::PluginAction(n) => format!("plugin:{n}"),
    }
}

/// 命令的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    /// 未知/未支持的命令。
    Unsupported,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::Unsupported => write!(f, "unsupported command"),
        }
    }
}

impl std::error::Error for CommandError {}

/// 命令是否合法（占位钩子，S2 命令均为无条件可执行）。
pub fn validate_command(_cmd: &Command) -> Result<(), CommandError> {
    Ok(())
}

/// 调整参数拷贝的便捷构造（供命令与测试复用）。
pub fn default_adjust_params() -> AdjustParams {
    AdjustParams::default()
}

/// 大跨度标记选择的辅助：判断一个下标是否为当前主选。
pub fn is_primary(state: &State, index: usize) -> bool {
    state.primary_selected_index() == Some(index)
}
