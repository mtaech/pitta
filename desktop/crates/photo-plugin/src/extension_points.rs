use crate::PluginError;
use crate::manifest::PluginManifest;
use serde::{Deserialize, Serialize};
use std::fmt;

/// 宿主命名动作组（Action Groups，对齐 ADR 0012 & ADR 0013 五区工作台）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ActionGroupId {
    #[serde(alias = "header_primary_toolbar")]
    HeaderPrimaryToolbar,
    #[serde(alias = "header_import_menu")]
    HeaderImportMenu,
    #[serde(alias = "activity_rail_bottom")]
    ActivityRailBottom,
    #[serde(alias = "grid_cull_menu")]
    GridCullMenu,
    #[serde(alias = "grid_organize_menu")]
    GridOrganizeMenu,
    #[serde(alias = "import_export_menu")]
    ImportExportMenu,
    #[serde(alias = "grid_action_bar")]
    GridActionBar,
    #[serde(alias = "grid_overflow")]
    GridOverflow,
    #[serde(alias = "preview_bottom_hud")]
    PreviewBottomHud,
    #[serde(alias = "photo_context_menu")]
    PhotoContextMenu,
    #[serde(alias = "command_palette")]
    CommandPalette,
    #[serde(alias = "status_bar_right")]
    StatusBarRight,
    #[serde(alias = "menu_bar_file")]
    MenuBarFile,
    #[serde(alias = "menu_bar_view")]
    MenuBarView,
    #[serde(alias = "menu_bar_recognize")]
    MenuBarRecognize,
    #[serde(alias = "menu_bar_birding")]
    MenuBarBirding,
    #[serde(alias = "menu_bar_tools")]
    MenuBarTools,
}

impl ActionGroupId {
    pub const ALL: &'static [ActionGroupId] = &[
        Self::HeaderPrimaryToolbar,
        Self::HeaderImportMenu,
        Self::ActivityRailBottom,
        Self::GridCullMenu,
        Self::GridOrganizeMenu,
        Self::ImportExportMenu,
        Self::GridActionBar,
        Self::GridOverflow,
        Self::PreviewBottomHud,
        Self::PhotoContextMenu,
        Self::CommandPalette,
        Self::StatusBarRight,
        Self::MenuBarFile,
        Self::MenuBarView,
        Self::MenuBarRecognize,
        Self::MenuBarBirding,
        Self::MenuBarTools,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::HeaderPrimaryToolbar => "HeaderPrimaryToolbar",
            Self::HeaderImportMenu => "HeaderImportMenu",
            Self::ActivityRailBottom => "ActivityRailBottom",
            Self::GridCullMenu => "GridCullMenu",
            Self::GridOrganizeMenu => "GridOrganizeMenu",
            Self::ImportExportMenu => "ImportExportMenu",
            Self::GridActionBar => "GridActionBar",
            Self::GridOverflow => "GridOverflow",
            Self::PreviewBottomHud => "PreviewBottomHud",
            Self::PhotoContextMenu => "PhotoContextMenu",
            Self::CommandPalette => "CommandPalette",
            Self::StatusBarRight => "StatusBarRight",
            Self::MenuBarFile => "MenuBarFile",
            Self::MenuBarView => "MenuBarView",
            Self::MenuBarRecognize => "MenuBarRecognize",
            Self::MenuBarBirding => "MenuBarBirding",
            Self::MenuBarTools => "MenuBarTools",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "HeaderPrimaryToolbar" | "header_primary_toolbar" => Some(Self::HeaderPrimaryToolbar),
            "HeaderImportMenu" | "header_import_menu" => Some(Self::HeaderImportMenu),
            "ActivityRailBottom" | "activity_rail_bottom" => Some(Self::ActivityRailBottom),
            "GridCullMenu" | "grid_cull_menu" => Some(Self::GridCullMenu),
            "GridOrganizeMenu" | "grid_organize_menu" => Some(Self::GridOrganizeMenu),
            "ImportExportMenu" | "import_export_menu" => Some(Self::ImportExportMenu),
            "GridActionBar" | "grid_action_bar" => Some(Self::GridActionBar),
            "GridOverflow" | "grid_overflow" => Some(Self::GridOverflow),
            "PreviewBottomHud" | "preview_bottom_hud" => Some(Self::PreviewBottomHud),
            "PhotoContextMenu" | "photo_context_menu" => Some(Self::PhotoContextMenu),
            "CommandPalette" | "command_palette" => Some(Self::CommandPalette),
            "StatusBarRight" | "status_bar_right" => Some(Self::StatusBarRight),
            "MenuBarFile" | "menu_bar_file" => Some(Self::MenuBarFile),
            "MenuBarView" | "menu_bar_view" => Some(Self::MenuBarView),
            "MenuBarRecognize" | "menu_bar_recognize" => Some(Self::MenuBarRecognize),
            "MenuBarBirding" | "menu_bar_birding" => Some(Self::MenuBarBirding),
            "MenuBarTools" | "menu_bar_tools" => Some(Self::MenuBarTools),
            _ => None,
        }
    }

    /// 若当前动作组对应内置顶部菜单栏，返回标准菜单 ID（`file`/`view`/`recognize`/`birding`/`tools`）。
    pub fn menu_bar_id(self) -> Option<&'static str> {
        match self {
            Self::MenuBarFile => Some("file"),
            Self::MenuBarView => Some("view"),
            Self::MenuBarRecognize => Some("recognize"),
            Self::MenuBarBirding => Some("birding"),
            Self::MenuBarTools => Some("tools"),
            _ => None,
        }
    }
}

impl fmt::Display for ActionGroupId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 插件权限枚举（Phase 3 强制校验，安装与详情页显式标注高权限项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PluginPermission {
    UiPanel,
    PhotoRead,
    PhotoWriteMetadata,
    PhotoDelete,
    Network,
    FsExport,
}

impl PluginPermission {
    pub const ALL: &'static [PluginPermission] = &[
        Self::UiPanel,
        Self::PhotoRead,
        Self::PhotoWriteMetadata,
        Self::PhotoDelete,
        Self::Network,
        Self::FsExport,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::UiPanel => "ui.panel",
            Self::PhotoRead => "photo.read",
            Self::PhotoWriteMetadata => "photo.write_metadata",
            Self::PhotoDelete => "photo.delete",
            Self::Network => "network",
            Self::FsExport => "fs.export",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "ui.panel" => Some(Self::UiPanel),
            "photo.read" => Some(Self::PhotoRead),
            "photo.write_metadata" => Some(Self::PhotoWriteMetadata),
            "photo.delete" => Some(Self::PhotoDelete),
            "network" => Some(Self::Network),
            "fs.export" => Some(Self::FsExport),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::UiPanel => "界面面板渲染",
            Self::PhotoRead => "读取照片与元数据",
            Self::PhotoWriteMetadata => "写入物种与标记",
            Self::PhotoDelete => "删除照片到回收站",
            Self::Network => "网络访问",
            Self::FsExport => "导出文件写盘",
        }
    }

    /// 是否属于需要在安装/详情页做语义色风险标注的权限。
    pub fn is_elevated(self) -> bool {
        matches!(
            self,
            Self::PhotoWriteMetadata | Self::PhotoDelete | Self::Network | Self::FsExport
        )
    }
}

impl fmt::Display for PluginPermission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for PluginPermission {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PluginPermission {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("未知插件权限标识: {raw}")))
    }
}

/// 标准扩展点注册表枚举（覆盖 ADR 0012 全量 AI、名录选片、导入导出与 UI 壳体扩展点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExtensionPointId {
    RecognizeDetector,
    RecognizeVisualEmbedder,
    RecognizeClassifier,
    RecognizeTaxonIndex,
    RecognizeSpecialist,
    RecognizeTextSemantic,
    RecognizeAudioClassifier,
    RecognizeImageTagger,
    EnhanceDenoiser,
    TaxonomyCatalogProvider,
    TaxonomyRarityProvider,
    CullQualityScorer,
    CullBurstPolicy,
    InspectionDuplicateFinder,
    IngestSource,
    RecordImporter,
    RecordExporter,
    ExportArchiver,
    MetadataSidecar,
    StudioTemplate,
    ExternalTool,
    SyncProvider,
    UiCenterView,
    UiToolWindow,
    UiInspectorSection,
    UiCanvasOverlay,
    UiMapLayer,
    UiSmartFilter,
    UiAction,
    UiSettings,
    UiPopover,
    UiSettingsPage,
    UiStatusWidget,
    UiMenuBar,
    MetadataExifProvider,
    ExportNamingToken,
    EditPreset,
    EnhanceUpscaler,
    ExportTranscoder,
    DecodeProvider,
    GeoRegionProvider,
    EventHook,
    AutomationTrigger,
}

impl ExtensionPointId {
    pub const ALL: &'static [ExtensionPointId] = &[
        Self::RecognizeDetector,
        Self::RecognizeVisualEmbedder,
        Self::RecognizeClassifier,
        Self::RecognizeTaxonIndex,
        Self::RecognizeSpecialist,
        Self::RecognizeTextSemantic,
        Self::RecognizeAudioClassifier,
        Self::RecognizeImageTagger,
        Self::EnhanceDenoiser,
        Self::TaxonomyCatalogProvider,
        Self::TaxonomyRarityProvider,
        Self::CullQualityScorer,
        Self::CullBurstPolicy,
        Self::InspectionDuplicateFinder,
        Self::IngestSource,
        Self::RecordImporter,
        Self::RecordExporter,
        Self::ExportArchiver,
        Self::MetadataSidecar,
        Self::StudioTemplate,
        Self::ExternalTool,
        Self::SyncProvider,
        Self::UiCenterView,
        Self::UiToolWindow,
        Self::UiInspectorSection,
        Self::UiCanvasOverlay,
        Self::UiMapLayer,
        Self::UiSmartFilter,
        Self::UiAction,
        Self::UiSettings,
        Self::UiPopover,
        Self::UiSettingsPage,
        Self::UiStatusWidget,
        Self::UiMenuBar,
        Self::MetadataExifProvider,
        Self::ExportNamingToken,
        Self::EditPreset,
        Self::EnhanceUpscaler,
        Self::ExportTranscoder,
        Self::DecodeProvider,
        Self::GeoRegionProvider,
        Self::EventHook,
        Self::AutomationTrigger,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RecognizeDetector => "recognize.detector",
            Self::RecognizeVisualEmbedder => "recognize.visual_embedder",
            Self::RecognizeClassifier => "recognize.classifier",
            Self::RecognizeTaxonIndex => "recognize.taxon_index",
            Self::RecognizeSpecialist => "recognize.specialist",
            Self::RecognizeTextSemantic => "recognize.text_semantic",
            Self::RecognizeAudioClassifier => "recognize.audio_classifier",
            Self::RecognizeImageTagger => "recognize.image_tagger",
            Self::EnhanceDenoiser => "enhance.denoiser",
            Self::TaxonomyCatalogProvider => "taxonomy.catalog_provider",
            Self::TaxonomyRarityProvider => "taxonomy.rarity_provider",
            Self::CullQualityScorer => "cull.quality_scorer",
            Self::CullBurstPolicy => "cull.burst_policy",
            Self::InspectionDuplicateFinder => "inspection.duplicate_finder",
            Self::IngestSource => "ingest.source",
            Self::RecordImporter => "record.importer",
            Self::RecordExporter => "record.exporter",
            Self::ExportArchiver => "export.archiver",
            Self::MetadataSidecar => "metadata.sidecar",
            Self::StudioTemplate => "studio.template",
            Self::ExternalTool => "external.tool",
            Self::SyncProvider => "sync.provider",
            Self::UiCenterView => "ui.center_view",
            Self::UiToolWindow => "ui.tool_window",
            Self::UiInspectorSection => "ui.inspector_section",
            Self::UiCanvasOverlay => "ui.canvas_overlay",
            Self::UiMapLayer => "ui.map_layer",
            Self::UiSmartFilter => "ui.smart_filter",
            Self::UiAction => "ui.action",
            Self::UiSettings => "ui.settings",
            Self::UiPopover => "ui.popover",
            Self::UiSettingsPage => "ui.settings_page",
            Self::UiStatusWidget => "ui.status_widget",
            Self::UiMenuBar => "ui.menu_bar",
            Self::MetadataExifProvider => "metadata.exif_provider",
            Self::ExportNamingToken => "export.naming_token",
            Self::EditPreset => "edit.preset",
            Self::EnhanceUpscaler => "enhance.upscaler",
            Self::ExportTranscoder => "export.transcoder",
            Self::DecodeProvider => "decode.provider",
            Self::GeoRegionProvider => "geo.region_provider",
            Self::EventHook => "event.hook",
            Self::AutomationTrigger => "automation.trigger",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "recognize.detector" => Some(Self::RecognizeDetector),
            "recognize.visual_embedder" => Some(Self::RecognizeVisualEmbedder),
            "recognize.classifier" => Some(Self::RecognizeClassifier),
            "recognize.taxon_index" => Some(Self::RecognizeTaxonIndex),
            "recognize.specialist" => Some(Self::RecognizeSpecialist),
            "recognize.text_semantic" => Some(Self::RecognizeTextSemantic),
            "recognize.audio_classifier" => Some(Self::RecognizeAudioClassifier),
            "recognize.image_tagger" => Some(Self::RecognizeImageTagger),
            "enhance.denoiser" => Some(Self::EnhanceDenoiser),
            "taxonomy.catalog_provider" => Some(Self::TaxonomyCatalogProvider),
            "taxonomy.rarity_provider" => Some(Self::TaxonomyRarityProvider),
            "cull.quality_scorer" => Some(Self::CullQualityScorer),
            "cull.burst_policy" => Some(Self::CullBurstPolicy),
            "inspection.duplicate_finder" => Some(Self::InspectionDuplicateFinder),
            "ingest.source" => Some(Self::IngestSource),
            "record.importer" => Some(Self::RecordImporter),
            "record.exporter" => Some(Self::RecordExporter),
            "export.archiver" => Some(Self::ExportArchiver),
            "metadata.sidecar" => Some(Self::MetadataSidecar),
            "studio.template" => Some(Self::StudioTemplate),
            "external.tool" => Some(Self::ExternalTool),
            "sync.provider" => Some(Self::SyncProvider),
            "ui.center_view" => Some(Self::UiCenterView),
            "ui.tool_window" => Some(Self::UiToolWindow),
            "ui.inspector_section" => Some(Self::UiInspectorSection),
            "ui.canvas_overlay" => Some(Self::UiCanvasOverlay),
            "ui.map_layer" => Some(Self::UiMapLayer),
            "ui.smart_filter" => Some(Self::UiSmartFilter),
            "ui.action" => Some(Self::UiAction),
            "ui.settings" => Some(Self::UiSettings),
            "ui.popover" => Some(Self::UiPopover),
            "ui.settings_page" => Some(Self::UiSettingsPage),
            "ui.status_widget" => Some(Self::UiStatusWidget),
            "ui.menu_bar" => Some(Self::UiMenuBar),
            "metadata.exif_provider" => Some(Self::MetadataExifProvider),
            "export.naming_token" => Some(Self::ExportNamingToken),
            "edit.preset" => Some(Self::EditPreset),
            "enhance.upscaler" => Some(Self::EnhanceUpscaler),
            "export.transcoder" => Some(Self::ExportTranscoder),
            "decode.provider" => Some(Self::DecodeProvider),
            "geo.region_provider" => Some(Self::GeoRegionProvider),
            "event.hook" => Some(Self::EventHook),
            "automation.trigger" => Some(Self::AutomationTrigger),
            _ => None,
        }
    }

    pub fn domain_group(self) -> &'static str {
        match self {
            Self::RecognizeDetector
            | Self::RecognizeVisualEmbedder
            | Self::RecognizeClassifier
            | Self::RecognizeTaxonIndex
            | Self::RecognizeSpecialist
            | Self::RecognizeTextSemantic
            | Self::RecognizeAudioClassifier
            | Self::RecognizeImageTagger
            | Self::EnhanceDenoiser
            | Self::EditPreset
            | Self::EnhanceUpscaler => "AI 与多模态",
            Self::TaxonomyCatalogProvider
            | Self::TaxonomyRarityProvider
            | Self::CullQualityScorer
            | Self::CullBurstPolicy
            | Self::InspectionDuplicateFinder
            | Self::GeoRegionProvider => "名录与选片",
            Self::IngestSource
            | Self::RecordImporter
            | Self::RecordExporter
            | Self::ExportArchiver
            | Self::MetadataSidecar
            | Self::StudioTemplate
            | Self::ExternalTool
            | Self::SyncProvider
            | Self::MetadataExifProvider
            | Self::ExportNamingToken
            | Self::ExportTranscoder
            | Self::DecodeProvider => "导入导出与协同",
            Self::UiCenterView
            | Self::UiToolWindow
            | Self::UiInspectorSection
            | Self::UiCanvasOverlay
            | Self::UiMapLayer
            | Self::UiSmartFilter
            | Self::UiAction
            | Self::UiSettings
            | Self::UiPopover
            | Self::UiSettingsPage
            | Self::UiStatusWidget
            | Self::UiMenuBar => "视图与交互壳体",
            Self::EventHook | Self::AutomationTrigger => "事件与自动化",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::RecognizeDetector => "主体检测器",
            Self::RecognizeVisualEmbedder => "视觉特征编码器",
            Self::RecognizeClassifier => "物种分类识别模型",
            Self::RecognizeTaxonIndex => "零样本分类索引",
            Self::RecognizeSpecialist => "垂类精认分类器",
            Self::RecognizeTextSemantic => "自然语言语义塔",
            Self::RecognizeAudioClassifier => "声纹识别器",
            Self::RecognizeImageTagger => "图片标签器",
            Self::EnhanceDenoiser => "AI 图像降噪器",
            Self::TaxonomyCatalogProvider => "物种名录叠加",
            Self::TaxonomyRarityProvider => "地区少见度名录提供器",
            Self::CullQualityScorer => "画质评分器",
            Self::CullBurstPolicy => "连拍初筛策略",
            Self::InspectionDuplicateFinder => "近重复检测器",
            Self::IngestSource => "导入源",
            Self::RecordImporter => "观鸟记录导入器",
            Self::RecordExporter => "观测记录导出器",
            Self::ExportArchiver => "模板归档目标",
            Self::MetadataSidecar => "旁车元数据处理器",
            Self::StudioTemplate => "出图工坊模板",
            Self::ExternalTool => "外部修图工具",
            Self::SyncProvider => "云端同步后端",
            Self::UiCenterView => "中央主视图",
            Self::UiToolWindow => "停靠工具面板",
            Self::UiInspectorSection => "信息栏卡片段",
            Self::UiCanvasOverlay => "画布角标与框叠加",
            Self::UiMapLayer => "足迹地图图层",
            Self::UiSmartFilter => "左栏快捷智能视图",
            Self::UiAction => "动作菜单贡献",
            Self::UiSettings => "插件配置表单",
            Self::UiPopover => "顶栏/动作浮层",
            Self::UiSettingsPage => "偏好设置独立页",
            Self::UiStatusWidget => "状态栏微件",
            Self::UiMenuBar => "顶部菜单栏扩展",
            Self::MetadataExifProvider => "EXIF 元数据提供器",
            Self::ExportNamingToken => "导出命名模板变量",
            Self::EditPreset => "调色预设",
            Self::EnhanceUpscaler => "AI 超分辨率放大器",
            Self::ExportTranscoder => "导出转码器",
            Self::DecodeProvider => "媒体解码后端",
            Self::GeoRegionProvider => "地理区域先验提供器",
            Self::EventHook => "事件钩子",
            Self::AutomationTrigger => "自动化触发器",
        }
    }

    /// 是否为物种分类识别模型扩展点（包含统一扩展点 `recognize.classifier` 及兼容历史别名 `recognize.specialist` / `recognize.taxon_index`）。
    pub fn is_classifier(self) -> bool {
        matches!(
            self,
            Self::RecognizeClassifier | Self::RecognizeSpecialist | Self::RecognizeTaxonIndex
        )
    }

    /// 该扩展点在当前宿主的支持级别。
    pub fn host_support(self) -> HostSupport {
        match self {
            Self::UiAction => HostSupport::Deprecated,
            _ => HostSupport::Supported,
        }
    }

    /// 该扩展点允许声明的驱动名列表（空列表表示暂不限制）。
    ///
    /// AI 识别与图像增强扩展点在当前宿主中支持进程插件驱动（`process`）以及内置模型直连推理服务驱动（`builtin_broker`），
    /// 拒绝已移除的进程内 `onnx_*` / `npy_*` 历史驱动，避免不可执行清单被静默标记为 `Enabled`。
    pub fn supported_drivers(self) -> &'static [&'static str] {
        match self {
            Self::RecognizeDetector => &["process", "builtin_broker"],
            Self::RecognizeVisualEmbedder => &["process"],
            Self::RecognizeClassifier => &["process"],
            Self::RecognizeTaxonIndex => &["process"],
            Self::RecognizeSpecialist => &["process", "builtin_broker"],
            Self::RecognizeTextSemantic => &["process"],
            Self::RecognizeAudioClassifier => &["process"],
            Self::RecognizeImageTagger => &["process"],
            Self::EnhanceDenoiser => &["process"],
            Self::TaxonomyCatalogProvider => &["sqlite_builtin", "declarative_json"],
            Self::TaxonomyRarityProvider => &["county_rarity_gz", "declarative_json", "process"],
            Self::CullQualityScorer => &["process"],
            Self::CullBurstPolicy => &["process"],
            Self::InspectionDuplicateFinder => &["process"],
            Self::IngestSource => &["process"],
            Self::RecordImporter => &["declarative_json", "declarative_template", "process"],
            Self::RecordExporter => &["declarative_json", "declarative_template", "process"],
            Self::ExportArchiver => &["declarative_json", "declarative_template", "process"],
            Self::MetadataSidecar => &["process"],
            Self::StudioTemplate => &["declarative_json", "process"],
            Self::ExternalTool => &["process"],
            Self::SyncProvider => &["process"],
            Self::UiCenterView => &["declarative_ui", "process"],
            Self::UiToolWindow => &["declarative_ui", "process"],
            Self::UiInspectorSection => &["declarative_ui", "process"],
            Self::UiCanvasOverlay => &["declarative_ui", "process"],
            Self::UiMapLayer => &["geojson_overlay", "process"],
            Self::UiSmartFilter => &["declarative_json", "process"],
            Self::UiAction => &[],
            Self::UiSettings => &["declarative_ui", "declarative_json", "process"],
            Self::UiPopover => &["declarative_ui", "process"],
            Self::UiSettingsPage => &["declarative_schema", "declarative_ui", "process"],
            Self::UiStatusWidget => &["declarative_ui", "process"],
            Self::UiMenuBar => &["declarative_ui", "declarative_json", "process"],
            Self::MetadataExifProvider => &["builtin_exiftool", "builtin_flashraw"],
            Self::ExportNamingToken => &["declarative_token"],
            Self::EditPreset => &["declarative_preset"],
            Self::ExportTranscoder => &["builtin_jpeg", "builtin_png"],
            Self::GeoRegionProvider => &["geojson_regions"],
            Self::EventHook | Self::AutomationTrigger => &["builtin_notify", "builtin_log"],
            Self::EnhanceUpscaler => &["process"],
            Self::DecodeProvider => &["builtin_image_decoder", "builtin_raw_decoder"],
        }
    }
}

impl fmt::Display for ExtensionPointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ExtensionPointId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ExtensionPointId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| serde::de::Error::custom(format!("未知扩展点 ID: {raw}")))
    }
}

/// 扩展点在当前宿主的支持级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostSupport {
    /// 宿主已消费该扩展点（或内置清单已驱动）。
    Supported,
    /// 仅完成协议声明，宿主尚未接线。
    DeclaredOnly,
    /// 已废弃，但允许旧清单继续通过。
    Deprecated,
}

/// 扩展点描述符（用于文档化与插件详情页展示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionPointDescriptor {
    pub id: ExtensionPointId,
    pub domain_group: &'static str,
    pub display_name: &'static str,
    pub host_support: HostSupport,
    pub supported_drivers: &'static [&'static str],
}

pub fn all_extension_point_descriptors() -> Vec<ExtensionPointDescriptor> {
    ExtensionPointId::ALL
        .iter()
        .copied()
        .map(|id| ExtensionPointDescriptor {
            id,
            domain_group: id.domain_group(),
            display_name: id.display_name(),
            host_support: id.host_support(),
            supported_drivers: id.supported_drivers(),
        })
        .collect()
}

/// 校验清单中声明的扩展点与驱动是否被当前宿主接受。
///
/// - 命中 `DeclaredOnly` 扩展点时返回 `Incompatible`；
/// - 驱动存在且该扩展点设置了允许列表但不包含该驱动时返回 `InvalidManifest`；
/// - `Deprecated` 扩展点允许通过。
pub fn validate_manifest_extensions(manifest: &PluginManifest) -> Result<(), PluginError> {
    for ext in &manifest.extensions {
        match ext.point.host_support() {
            HostSupport::DeclaredOnly => {
                return Err(PluginError::Incompatible(format!(
                    "插件 '{}' 使用了当前宿主尚未接线的扩展点 '{}'",
                    manifest.id,
                    ext.point.as_str()
                )));
            }
            HostSupport::Deprecated => continue,
            HostSupport::Supported => {}
        }
        if let Some(driver) = ext.driver.as_deref() {
            if driver == "process" && manifest.process.is_none() {
                return Err(PluginError::InvalidManifest(format!(
                    "插件 '{}' 在扩展点 '{}' 声明了 process 驱动，但缺少 [process] 配置",
                    manifest.id,
                    ext.point.as_str()
                )));
            }
            let allowed = ext.point.supported_drivers();
            if !allowed.is_empty() && !allowed.contains(&driver) {
                return Err(PluginError::InvalidManifest(format!(
                    "插件 '{}' 在扩展点 '{}' 声明了不支持的驱动 '{}'",
                    manifest.id,
                    ext.point.as_str(),
                    driver
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with_ext(point: &str, driver: Option<&str>) -> PluginManifest {
        let driver_line = driver
            .map(|d| format!("driver = \"{d}\"\n"))
            .unwrap_or_default();
        let toml_src = format!(
            r#"
schema = 1
id = "org.example.ext-test"
name = "扩展点测试"
version = "1.0.0"
category = "interop"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "{point}"
{driver_line}"#
        );
        PluginManifest::from_toml_str(&toml_src).unwrap()
    }

    #[test]
    fn test_extension_point_roundtrip_and_host_support() {
        assert_eq!(ActionGroupId::ALL.len(), 17);
        for g in ActionGroupId::ALL {
            assert_eq!(ActionGroupId::parse(g.as_str()), Some(*g));
        }
        assert_eq!(
            ActionGroupId::parse("header_primary_toolbar"),
            Some(ActionGroupId::HeaderPrimaryToolbar)
        );
        assert_eq!(
            ActionGroupId::parse("activity_rail_bottom"),
            Some(ActionGroupId::ActivityRailBottom)
        );
        assert_eq!(
            ActionGroupId::parse("preview_bottom_hud"),
            Some(ActionGroupId::PreviewBottomHud)
        );
        assert_eq!(
            ActionGroupId::parse("status_bar_right"),
            Some(ActionGroupId::StatusBarRight)
        );
        assert_eq!(
            ActionGroupId::parse("menu_bar_file"),
            Some(ActionGroupId::MenuBarFile)
        );
        assert_eq!(
            ActionGroupId::parse("menu_bar_view"),
            Some(ActionGroupId::MenuBarView)
        );
        assert_eq!(
            ActionGroupId::parse("menu_bar_recognize"),
            Some(ActionGroupId::MenuBarRecognize)
        );
        assert_eq!(
            ActionGroupId::parse("menu_bar_birding"),
            Some(ActionGroupId::MenuBarBirding)
        );
        assert_eq!(
            ActionGroupId::parse("menu_bar_tools"),
            Some(ActionGroupId::MenuBarTools)
        );
        assert_eq!(ActionGroupId::MenuBarFile.menu_bar_id(), Some("file"));
        assert_eq!(ActionGroupId::MenuBarView.menu_bar_id(), Some("view"));
        assert_eq!(
            ActionGroupId::MenuBarRecognize.menu_bar_id(),
            Some("recognize")
        );
        assert_eq!(ActionGroupId::MenuBarBirding.menu_bar_id(), Some("birding"));
        assert_eq!(ActionGroupId::MenuBarTools.menu_bar_id(), Some("tools"));
        assert_eq!(ActionGroupId::CommandPalette.menu_bar_id(), None);

        assert_eq!(ExtensionPointId::ALL.len(), 42);
        for id in ExtensionPointId::ALL {
            assert_eq!(ExtensionPointId::parse(id.as_str()), Some(*id));
            assert!(!id.domain_group().is_empty());
            assert!(!id.display_name().is_empty());
        }

        let new_points = [
            ExtensionPointId::MetadataExifProvider,
            ExtensionPointId::ExportNamingToken,
            ExtensionPointId::EditPreset,
            ExtensionPointId::EnhanceUpscaler,
            ExtensionPointId::ExportTranscoder,
            ExtensionPointId::DecodeProvider,
            ExtensionPointId::GeoRegionProvider,
            ExtensionPointId::EventHook,
            ExtensionPointId::AutomationTrigger,
        ];
        let expected_ids = [
            "metadata.exif_provider",
            "export.naming_token",
            "edit.preset",
            "enhance.upscaler",
            "export.transcoder",
            "decode.provider",
            "geo.region_provider",
            "event.hook",
            "automation.trigger",
        ];
        for (id, expected_id) in new_points.iter().copied().zip(expected_ids) {
            assert_eq!(id.as_str(), expected_id);
            assert_eq!(ExtensionPointId::parse(expected_id), Some(id));
        }
        for id in [
            ExtensionPointId::MetadataExifProvider,
            ExtensionPointId::ExportNamingToken,
            ExtensionPointId::EditPreset,
            ExtensionPointId::ExportTranscoder,
            ExtensionPointId::GeoRegionProvider,
            ExtensionPointId::EventHook,
            ExtensionPointId::AutomationTrigger,
        ] {
            assert_eq!(id.host_support(), HostSupport::Supported);
        }
        assert_eq!(
            ExtensionPointId::EnhanceUpscaler.host_support(),
            HostSupport::Supported
        );
        assert_eq!(
            ExtensionPointId::DecodeProvider.host_support(),
            HostSupport::Supported
        );
        assert_eq!(
            ExtensionPointId::ExportTranscoder.supported_drivers(),
            &["builtin_jpeg", "builtin_png"]
        );
        assert_eq!(
            ExtensionPointId::GeoRegionProvider.supported_drivers(),
            &["geojson_regions"]
        );
        assert_eq!(
            ExtensionPointId::EventHook.supported_drivers(),
            &["builtin_notify", "builtin_log"]
        );
        assert_eq!(
            ExtensionPointId::MetadataExifProvider.supported_drivers(),
            &["builtin_exiftool", "builtin_flashraw"]
        );
        for id in [
            ExtensionPointId::MetadataSidecar,
            ExtensionPointId::StudioTemplate,
            ExtensionPointId::ExternalTool,
        ] {
            assert!(
                id.supported_drivers().contains(&"process"),
                "{} 应允许 process 驱动",
                id.as_str()
            );
        }
        assert_eq!(
            ExtensionPointId::MetadataSidecar.supported_drivers(),
            &["process"]
        );
        assert_eq!(
            ExtensionPointId::StudioTemplate.supported_drivers(),
            &["declarative_json", "process"]
        );
        assert_eq!(
            ExtensionPointId::ExternalTool.supported_drivers(),
            &["process"]
        );
        assert_eq!(
            ExtensionPointId::IngestSource.supported_drivers(),
            &["process"]
        );
        assert_eq!(
            ExtensionPointId::RecordImporter.supported_drivers(),
            &["declarative_json", "declarative_template", "process"]
        );
        assert_eq!(
            ExtensionPointId::RecordExporter.supported_drivers(),
            &["declarative_json", "declarative_template", "process"]
        );
        assert_eq!(
            ExtensionPointId::ExportArchiver.supported_drivers(),
            &["declarative_json", "declarative_template", "process"]
        );
        assert_eq!(
            ExtensionPointId::UiCenterView.supported_drivers(),
            &["declarative_ui", "process"]
        );
        assert_eq!(
            ExtensionPointId::UiSettings.supported_drivers(),
            &["declarative_ui", "declarative_json", "process"]
        );
        assert!(ExtensionPointId::UiAction.supported_drivers().is_empty());
        assert_eq!(
            ExtensionPointId::ExportNamingToken.supported_drivers(),
            &["declarative_token"]
        );
        assert_eq!(
            ExtensionPointId::EditPreset.supported_drivers(),
            &["declarative_preset"]
        );
        assert_eq!(
            ExtensionPointId::UiAction.host_support(),
            HostSupport::Deprecated
        );
        assert_eq!(
            ExtensionPointId::RecognizeDetector.host_support(),
            HostSupport::Supported
        );
        assert_eq!(
            ExtensionPointId::UiCanvasOverlay.host_support(),
            HostSupport::Supported
        );

        let descriptors = all_extension_point_descriptors();
        assert_eq!(descriptors.len(), 42);
        assert_eq!(
            ExtensionPointId::parse("ui.popover"),
            Some(ExtensionPointId::UiPopover)
        );
        assert_eq!(
            ExtensionPointId::parse("ui.settings_page"),
            Some(ExtensionPointId::UiSettingsPage)
        );
        assert_eq!(
            ExtensionPointId::parse("ui.status_widget"),
            Some(ExtensionPointId::UiStatusWidget)
        );
        assert_eq!(
            ExtensionPointId::parse("ui.menu_bar"),
            Some(ExtensionPointId::UiMenuBar)
        );
        assert_eq!(
            ExtensionPointId::UiPopover.host_support(),
            HostSupport::Supported
        );
        assert_eq!(
            ExtensionPointId::UiSettingsPage.host_support(),
            HostSupport::Supported
        );
        assert_eq!(
            ExtensionPointId::UiStatusWidget.host_support(),
            HostSupport::Supported
        );
        assert_eq!(
            ExtensionPointId::UiMenuBar.host_support(),
            HostSupport::Supported
        );
        for descriptor in descriptors {
            assert_eq!(descriptor.host_support, descriptor.id.host_support());
            assert_eq!(
                descriptor.supported_drivers,
                descriptor.id.supported_drivers()
            );
            if descriptor.host_support == HostSupport::Supported {
                assert!(!descriptor.supported_drivers.is_empty());
            }
        }
    }

    #[test]
    fn test_validate_manifest_extensions_rejects_declared_only_and_unknown_driver() {
        // 新增扩展点（DeclaredOnly）一律拒绝
        for point in ExtensionPointId::ALL {
            if point.host_support() == HostSupport::DeclaredOnly {
                let manifest = manifest_with_ext(point.as_str(), Some("builtin_x"));
                let err = validate_manifest_extensions(&manifest).unwrap_err();
                assert!(matches!(err, PluginError::Incompatible(_)));
            }
        }

        // 已知扩展点 + 未知或已下线的历史进程内驱动均拒绝
        for (point, driver) in [
            ("recognize.detector", "unknown_driver"),
            ("recognize.detector", "yolo_coco"),
            ("recognize.detector", "onnx_yolo"),
            ("recognize.visual_embedder", "onnx_clip_visual"),
            ("recognize.taxon_index", "npy_cosine_index"),
            ("recognize.specialist", "onnx_softmax_classifier"),
            ("recognize.audio_classifier", "onnx_birdnet_v24"),
            ("enhance.denoiser", "onnx_tiled_rgb"),
            ("enhance.upscaler", "onnx_tiled_rgb"),
        ] {
            let bad = manifest_with_ext(point, Some(driver));
            let err = validate_manifest_extensions(&bad).unwrap_err();
            assert!(
                matches!(err, PluginError::InvalidManifest(_)),
                "{point} 应拒绝历史/未知驱动 {driver}，实际: {err:?}"
            );
        }

        // 已知扩展点 + 允许驱动通过
        let mut proc_detector = manifest_with_ext("recognize.detector", Some("process"));
        proc_detector.process = Some(crate::manifest::ProcessDecl {
            command: "bin/photo-plugin-vision".into(),
            ..Default::default()
        });
        assert!(validate_manifest_extensions(&proc_detector).is_ok());
        assert!(
            validate_manifest_extensions(&manifest_with_ext(
                "ui.tool_window",
                Some("declarative_ui")
            ))
            .is_ok()
        );
        // 已接线的三处新扩展点：允许驱动通过，其他驱动拒绝
        for (point, driver) in [
            ("metadata.exif_provider", "builtin_exiftool"),
            ("metadata.exif_provider", "builtin_flashraw"),
            ("export.naming_token", "declarative_token"),
            ("edit.preset", "declarative_preset"),
        ] {
            assert!(
                validate_manifest_extensions(&manifest_with_ext(point, Some(driver))).is_ok(),
                "{point} 应接受驱动 {driver}"
            );
        }
        for (point, driver) in [
            ("metadata.exif_provider", "declarative_json"),
            ("export.naming_token", "declarative_json"),
            ("edit.preset", "declarative_json"),
            ("metadata.sidecar", "builtin_adobe_xmp"),
            ("studio.template", "builtin_studio_templates"),
            ("external.tool", "builtin_external_editor"),
        ] {
            let err =
                validate_manifest_extensions(&manifest_with_ext(point, Some(driver))).unwrap_err();
            assert!(matches!(err, PluginError::InvalidManifest(_)));
        }
        // 新进程化扩展点接受 process 驱动（需同时提供 [process] 配置）
        for path in ["metadata.sidecar", "studio.template", "external.tool"] {
            let without_process = manifest_with_ext(path, Some("process"));
            assert!(matches!(
                validate_manifest_extensions(&without_process),
                Err(PluginError::InvalidManifest(_))
            ));
        }
        // 未声明驱动也通过
        assert!(
            validate_manifest_extensions(&manifest_with_ext("recognize.detector", None)).is_ok()
        );
        // Deprecated 扩展点允许通过
        assert!(
            validate_manifest_extensions(&manifest_with_ext("ui.action", Some("legacy_driver")))
                .is_ok()
        );
    }

    #[test]
    fn test_official_plugin_templates_pass_extension_validation() {
        let templates_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../external-plugins");
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&templates_dir).unwrap() {
            let dir = entry.unwrap().path();
            let process_manifest = dir.join("plugin-process.toml");
            let manifest_path = if process_manifest.is_file() {
                process_manifest
            } else {
                dir.join("plugin.toml")
            };
            if !manifest_path.is_file() {
                continue;
            }
            let manifest = PluginManifest::from_toml_file(&manifest_path).unwrap();
            assert!(
                validate_manifest_extensions(&manifest).is_ok(),
                "插件模板 {} ({}) 未通过扩展点校验",
                manifest.id,
                manifest_path.display()
            );
            checked += 1;
        }
        assert!(checked >= 5, "应至少校验 5 个官方插件模板，实际 {checked}");
    }

    #[test]
    fn test_recognize_classifier_extension_point_and_legacy_aliases() {
        let pt = ExtensionPointId::RecognizeClassifier;
        assert_eq!(pt.as_str(), "recognize.classifier");
        assert_eq!(
            ExtensionPointId::parse("recognize.classifier"),
            Some(ExtensionPointId::RecognizeClassifier)
        );
        assert_eq!(pt.display_name(), "物种分类识别模型");
        assert_eq!(pt.host_support(), HostSupport::Supported);
        assert_eq!(pt.supported_drivers(), &["process"]);

        assert!(ExtensionPointId::RecognizeClassifier.is_classifier());
        assert!(ExtensionPointId::RecognizeSpecialist.is_classifier());
        assert!(ExtensionPointId::RecognizeTaxonIndex.is_classifier());
        assert!(!ExtensionPointId::RecognizeDetector.is_classifier());
        assert!(!ExtensionPointId::RecognizeVisualEmbedder.is_classifier());
        assert!(!ExtensionPointId::RecognizeImageTagger.is_classifier());

        let mut proc_clf = manifest_with_ext("recognize.classifier", Some("process"));
        assert!(validate_manifest_extensions(&proc_clf).is_err());
        proc_clf.process = Some(crate::manifest::ProcessDecl {
            command: "bin/classifier-plugin".into(),
            ..Default::default()
        });
        assert!(validate_manifest_extensions(&proc_clf).is_ok());
    }
}
