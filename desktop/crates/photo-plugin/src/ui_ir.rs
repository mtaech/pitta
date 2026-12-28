use crate::PluginError;
use crate::extension_points::{ExtensionPointId, PluginPermission};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 字体档位（严格锁定三档：Title 14px / Body 13px / Caption 12px + 等宽变体，严禁低于 12px）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Title,
    Body,
    Caption,
    MonoBody,
    MonoCaption,
}

impl TextStyle {
    pub fn font_size_px(self) -> f32 {
        match self {
            Self::Title => 14.0,
            Self::Body | Self::MonoBody => 13.0,
            Self::Caption | Self::MonoCaption => 12.0,
        }
    }

    pub fn is_mono(self) -> bool {
        matches!(self, Self::MonoBody | Self::MonoCaption)
    }
}

/// 文本语义色调（由宿主映射到主题令牌，禁止插件指定自定义 Hex 颜色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Primary,
    Secondary,
    Muted,
    Accent,
    Success,
    Warning,
    Danger,
}

/// 徽标/状态标签语义色调。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticTone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spacing {
    Xs,
    Sm,
    Md,
    Lg,
}

impl Spacing {
    pub fn px(self) -> f32 {
        match self {
            Self::Xs => 4.0,
            Self::Sm => 8.0,
            Self::Md => 12.0,
            Self::Lg => 16.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub action_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisabledOption {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn default_semantic_neutral() -> SemanticTone {
    SemanticTone::Neutral
}

fn default_button_secondary() -> ButtonVariant {
    ButtonVariant::Secondary
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadgeSpec {
    pub label: String,
    #[serde(default = "default_semantic_neutral")]
    pub tone: SemanticTone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabItem {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub badge: Option<String>,
    pub content: Box<UiNode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableColumn {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub width_px: Option<f32>,
    #[serde(default)]
    pub mono: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRow {
    pub id: String,
    pub cells: Vec<String>,
    #[serde(default)]
    pub badge: Option<BadgeSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmptyStateAction {
    pub id: String,
    pub label: String,
    #[serde(default = "default_button_secondary")]
    pub variant: ButtonVariant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayContextAction {
    pub id: String,
    pub label: String,
}

/// 运行时动态动作展示覆盖（对标 IntelliJ `AnAction.update`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionPresentation {
    pub action_id: String,
    #[serde(default)]
    pub visible: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub disabled_reason: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub badge_text: Option<String>,
    #[serde(default)]
    pub badge_tone: Option<SemanticTone>,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub busy: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSource {
    PluginAsset { path: String },
    PhotoThumbnail { rel_path: String },
    Base64Png { data: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageOverlayBox {
    pub bbox: [f32; 4],
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default = "default_semantic_neutral")]
    pub tone: SemanticTone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
}

/// WIT 对齐的强约束声明式 UI 节点树（17 个标准节点）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiNode {
    VStack {
        gap: Spacing,
        children: Vec<UiNode>,
    },
    HStack {
        gap: Spacing,
        align: Align,
        children: Vec<UiNode>,
    },
    Section {
        title: String,
        #[serde(default)]
        collapsible: bool,
        children: Vec<UiNode>,
    },
    ScrollArea {
        #[serde(default)]
        max_height: Option<f32>,
        child: Box<UiNode>,
    },
    Split {
        ratio: f32,
        left: Box<UiNode>,
        right: Box<UiNode>,
    },
    Divider,
    Text {
        value: String,
        style: TextStyle,
        tone: Tone,
    },
    KeyValue {
        label: String,
        value: String,
        #[serde(default)]
        mono: bool,
    },
    Badge {
        label: String,
        tone: SemanticTone,
    },
    Progress {
        #[serde(default)]
        value: Option<f32>,
        #[serde(default)]
        label: Option<String>,
    },
    List {
        items: Vec<ListItem>,
        empty_text: String,
    },
    Image {
        source: ImageSource,
        #[serde(default)]
        aspect: Option<f32>,
        #[serde(default)]
        clickable_action: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overlays: Vec<ImageOverlayBox>,
    },
    Button {
        id: String,
        label: String,
        variant: ButtonVariant,
        #[serde(default)]
        disabled: bool,
    },
    Toggle {
        id: String,
        label: String,
        checked: bool,
    },
    Select {
        id: String,
        label: String,
        value: String,
        options: Vec<SelectOption>,
    },
    Slider {
        id: String,
        label: String,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    TextInput {
        id: String,
        placeholder: String,
        value: String,
        #[serde(default)]
        secret: bool,
    },
    Segmented {
        id: String,
        value: String,
        options: Vec<SelectOption>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        disabled_options: Vec<DisabledOption>,
    },
    Combobox {
        id: String,
        label: String,
        value: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        search_placeholder: String,
        options: Vec<SelectOption>,
        #[serde(default)]
        clearable: bool,
    },
    Tabs {
        id: String,
        active: String,
        tabs: Vec<TabItem>,
    },
    Grid {
        columns: u8,
        gap: Spacing,
        children: Vec<UiNode>,
    },
    Card {
        id: String,
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        badges: Vec<BadgeSpec>,
        #[serde(default)]
        clickable_action: Option<String>,
        #[serde(default)]
        active: bool,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Table {
        id: String,
        columns: Vec<TableColumn>,
        rows: Vec<TableRow>,
        #[serde(default)]
        empty_text: String,
        #[serde(default)]
        selectable: bool,
    },
    EmptyState {
        #[serde(default)]
        icon: Option<String>,
        title: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        action: Option<EmptyStateAction>,
    },
}

/// 宿主派发给插件 Slot 的用户交互事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    Mount,
    ContextChanged,
    Click { id: String },
    ToggleChanged { id: String, checked: bool },
    SelectChanged { id: String, value: String },
    SliderChanged { id: String, value: f32 },
    TextChanged { id: String, value: String },
    TextSubmitted { id: String, value: String },
    TabChanged { id: String, tab_id: String },
    RowClick { id: String, row_id: String },
    SearchChanged { id: String, query: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportFilePayload {
    pub rel_name: String,
    #[serde(with = "base64_bytes")]
    pub bytes: Vec<u8>,
}

/// `ExportFilePayload.bytes` 的线格式：标准 Base64 字符串，而非 JSON 数字数组。
mod base64_bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let raw = String::deserialize(deserializer)?;
        STANDARD
            .decode(raw.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewOverlayItem {
    #[serde(default)]
    pub id: Option<String>,
    pub bbox: photo_domain::BBox,
    pub label: String,
    #[serde(default)]
    pub confidence: Option<f32>,
    #[serde(default)]
    pub clickable_action: Option<String>,
    #[serde(default)]
    pub context_actions: Vec<OverlayContextAction>,
}

/// 插件声明的受控宿主副作用（插件不得直接写磁盘或 SQLite）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEffect {
    Notify {
        message: String,
        #[serde(default)]
        is_error: bool,
    },
    ApplyTaxon {
        rel_path: String,
        subject_index: u32,
        taxon: photo_domain::TaxonMatch,
        #[serde(default)]
        confidence: Option<f32>,
        #[serde(default)]
        mark_verified: bool,
        /// 默认 false：若目标记录已 human_verified == true，除用户单张显式确认外宿主拒绝覆盖。
        #[serde(default)]
        overwrite_verified: bool,
    },
    UpdateKeywords {
        rel_paths: Vec<String>,
        #[serde(default)]
        add: Vec<String>,
        #[serde(default)]
        remove: Vec<String>,
    },
    SetMarks {
        rel_paths: Vec<String>,
        #[serde(default)]
        rating: Option<u8>,
        #[serde(default)]
        flag: Option<String>,
        #[serde(default)]
        color_label: Option<String>,
    },
    /// 打开该插件声明的 UiCenterView 中央视图槽位。
    OpenCenterView {
        slot_id: String,
    },
    /// 打开（或切换）该插件声明的 UiToolWindow 工具面板。
    OpenToolWindow {
        slot_id: String,
        #[serde(default)]
        placement: String,
    },
    /// 将插件产出的识别结论写回宿主内存摘要（识别结果已由服务端落库）。
    ApplyRecognition {
        rel_path: String,
        recognition: photo_domain::Recognition,
    },
    /// 将插件评估出的画质指标写回宿主照片元数据与目录数据库。
    SetQuality {
        entries: Vec<QualityEntry>,
    },
    /// 将指定相对路径的照片移入系统回收站（可撤销，复用宿主批量删除通道）。
    TrashPaths {
        rel_paths: Vec<String>,
    },
    WriteExportFiles {
        files: Vec<ExportFilePayload>,
    },
    JumpToPhoto {
        folder: String,
        rel_path: String,
    },
    OpenDialog {
        dialog_id: String,
    },
    CloseDialog,
    SetPreviewOverlay {
        overlays: Vec<PreviewOverlayItem>,
    },
    StartBackgroundJob {
        job_id: String,
        label: String,
        /// 可选进度（0.0–1.0）；缺省时任务中心按不确定进度展示。
        #[serde(default)]
        progress: Option<f32>,
        /// 是否允许用户在任务中心取消该后台任务；缺省 false 以兼容旧清单。
        #[serde(default)]
        cancellable: bool,
    },
    /// 关闭当前由该插件动作打开的 `ui.popover` 浮层。
    ClosePopover,
    /// 在交互响应时同步更新关联动作文案与角标。
    UpdateActions {
        presentations: Vec<ActionPresentation>,
    },
    /// 写回插件自身设置并触发持久化（替代显式 `host.settings.set`）。
    SetSetting {
        key: String,
        value: serde_json::Value,
    },
    /// 触发宿主白名单内的通用能力（`filter.set` / `dialog.pick_files` / `pipeline.recognize`）。
    RunHostAction {
        action_id: String,
        #[serde(default)]
        args: serde_json::Value,
    },
}

/// 插件单次渲染返回结果（UI 树 + 副作用指令集）。
/// 单张照片的画质评估结果（与 photo_domain::QualityMetrics 字段一致）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QualityEntry {
    pub rel_path: String,
    #[serde(default)]
    pub subject_sharpness: Option<f32>,
    #[serde(default)]
    pub head_sharpness: Option<f32>,
    #[serde(default)]
    pub aesthetic_score: Option<f32>,
    #[serde(default)]
    pub quality_score: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiResponse {
    #[serde(default)]
    pub tree: Option<UiNode>,
    #[serde(default)]
    pub effects: Vec<HostEffect>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoContextSummary {
    pub rel_path: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub species_cn: Option<String>,
    #[serde(default)]
    pub species_latin: Option<String>,
    #[serde(default)]
    pub human_verified: bool,
    #[serde(default)]
    pub rating: u8,
    #[serde(default)]
    pub gps: Option<(f64, f64)>,
    #[serde(default)]
    pub file_size: Option<u64>,
    /// 拍摄时间字符串（如 EXIF `DateTimeOriginal`）；缺省兼容旧宿主快照。
    #[serde(default)]
    pub taken_at: Option<String>,
    /// 媒体类型：image / video / audio / other。
    #[serde(default)]
    pub media_kind: Option<String>,
    #[serde(default)]
    pub media_info: Option<MediaInfoSummary>,
}

/// 视频/音频媒体元数据摘要（供插件渲染媒体信息卡片）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfoSummary {
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub channels: Option<u16>,
    #[serde(default)]
    pub bit_depth: Option<u16>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
}

/// 传给插件的只读宿主上下文快照。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiContextSnapshot {
    pub slot_id: String,
    #[serde(default)]
    pub active_folder: Option<String>,
    #[serde(default)]
    pub selected_paths: Vec<String>,
    #[serde(default)]
    pub writable_dir: bool,
    #[serde(default)]
    pub active_photo: Option<PhotoContextSummary>,
    #[serde(default)]
    pub settings: serde_json::Value,
    #[serde(default)]
    pub view_mode: Option<String>,
    #[serde(default)]
    pub total_items: usize,
    #[serde(default)]
    pub filtered_items: usize,
    #[serde(default)]
    pub unrecognized_count: usize,
    #[serde(default)]
    pub review_count: usize,
    #[serde(default)]
    pub has_active_filters: bool,
    #[serde(default)]
    pub enabled_points: Vec<String>,
    #[serde(default)]
    pub is_recognizing: bool,
    #[serde(default)]
    pub selected_subject_index: Option<u32>,
    #[serde(default)]
    pub show_bbox: bool,
    #[serde(default)]
    pub region_select: bool,
    #[serde(default)]
    pub similarity_active: bool,
    #[serde(default)]
    pub review_panel_open: bool,
    #[serde(default)]
    pub review_subject_count: usize,
    #[serde(default)]
    pub active_filter_recognition: Option<String>,
}

/// 挂载到宿主界面 Slot 的完整插件贡献描述。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiContribution {
    pub plugin_id: String,
    pub point: ExtensionPointId,
    pub slot_id: String,
    pub title: String,
    #[serde(default)]
    pub placement: Option<String>,
    pub tree: UiNode,
}

/// 权限守卫：校验插件声明的副作用是否全部在其 `permissions` 白名单之内。
pub struct PermissionGuard;

impl PermissionGuard {
    pub fn required_permission_for_effect(effect: &HostEffect) -> Option<PluginPermission> {
        match effect {
            HostEffect::ApplyTaxon { .. }
            | HostEffect::UpdateKeywords { .. }
            | HostEffect::SetMarks { .. }
            | HostEffect::SetQuality { .. }
            | HostEffect::ApplyRecognition { .. } => Some(PluginPermission::PhotoWriteMetadata),
            HostEffect::TrashPaths { .. } => Some(PluginPermission::PhotoDelete),
            HostEffect::WriteExportFiles { .. } => Some(PluginPermission::FsExport),
            HostEffect::OpenDialog { dialog_id }
                if matches!(dialog_id.as_str(), "deleteConfirm" | "pluginTrashConfirm") =>
            {
                Some(PluginPermission::PhotoDelete)
            }
            HostEffect::JumpToPhoto { folder, .. } if !folder.trim().is_empty() => {
                Some(PluginPermission::PhotoRead)
            }
            HostEffect::RunHostAction { action_id, .. }
                if matches!(
                    action_id.as_str(),
                    "pipeline.recognize" | "recognition.mutate_subject" | "recognition.set_config"
                ) =>
            {
                Some(PluginPermission::PhotoWriteMetadata)
            }
            HostEffect::RunHostAction { action_id, .. }
                if matches!(
                    action_id.as_str(),
                    "dialog.pick_files" | "clipboard.copy_text"
                ) =>
            {
                Some(PluginPermission::PhotoRead)
            }
            HostEffect::Notify { .. }
            | HostEffect::JumpToPhoto { .. }
            | HostEffect::OpenDialog { .. }
            | HostEffect::CloseDialog
            | HostEffect::SetPreviewOverlay { .. }
            | HostEffect::StartBackgroundJob { .. }
            | HostEffect::OpenToolWindow { .. }
            | HostEffect::OpenCenterView { .. }
            | HostEffect::ClosePopover
            | HostEffect::UpdateActions { .. }
            | HostEffect::SetSetting { .. }
            | HostEffect::RunHostAction { .. } => None,
        }
    }

    pub fn validate_effects(
        plugin_id: &str,
        granted: &[PluginPermission],
        effects: &[HostEffect],
    ) -> Result<(), PluginError> {
        for eff in effects {
            if let Some(req) = Self::required_permission_for_effect(eff)
                && !granted.contains(&req)
            {
                return Err(PluginError::PermissionDenied {
                    plugin_id: plugin_id.to_string(),
                    permission: req.as_str().to_string(),
                });
            }
        }
        Ok(())
    }
}

/// 声明式 `studio.template` 模板 JSON 定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioTemplateDecl {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub border_px: u32,
    #[serde(default)]
    pub show_exif: bool,
    #[serde(default)]
    pub show_species: bool,
    #[serde(default)]
    pub footer_template: Option<String>,
}

/// 声明式 `record.exporter` 导出模板 JSON 定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordExporterDecl {
    pub id: String,
    pub name: String,
    pub file_extension: String,
    #[serde(default)]
    pub delimiter: Option<String>,
    #[serde(default)]
    pub columns: Vec<String>,
}

/// 声明式 `ui.map_layer` GeoJSON 图层定义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapLayerDecl {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub features: Vec<GeoJsonFeature>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoJsonFeature {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub properties: serde_json::Value,
    pub geometry: GeoJsonGeometry,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoJsonGeometry {
    #[serde(rename = "type")]
    pub kind: String,
    pub coordinates: serde_json::Value,
}

pub fn load_ui_tree_json(path: &Path) -> Result<UiNode, PluginError> {
    let content = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&content)?)
}

pub fn load_studio_template(path: &Path) -> Result<StudioTemplateDecl, PluginError> {
    let content = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&content)?)
}

pub fn load_record_exporter(path: &Path) -> Result<RecordExporterDecl, PluginError> {
    let content = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&content)?)
}

pub fn load_map_layer_geojson(path: &Path) -> Result<MapLayerDecl, PluginError> {
    let content = std::fs::read_to_string(path)?;
    let layer: MapLayerDecl = serde_json::from_str(&content)?;
    if layer.kind != "FeatureCollection" {
        return Err(PluginError::InvalidManifest(format!(
            "GeoJSON 图层根节点必须为 FeatureCollection，实际为 '{}'",
            layer.kind
        )));
    }
    Ok(layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_ui_node_17_variants_roundtrip_and_font_floor() {
        assert_eq!(TextStyle::Title.font_size_px(), 14.0);
        assert_eq!(TextStyle::Body.font_size_px(), 13.0);
        assert_eq!(TextStyle::Caption.font_size_px(), 12.0);
        assert!(TextStyle::MonoCaption.is_mono());

        let tree = UiNode::VStack {
            gap: Spacing::Md,
            children: vec![
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Text {
                            value: "标题".into(),
                            style: TextStyle::Title,
                            tone: Tone::Primary,
                        },
                        UiNode::Badge {
                            label: "可用".into(),
                            tone: SemanticTone::Success,
                        },
                    ],
                },
                UiNode::Section {
                    title: "详情".into(),
                    collapsible: true,
                    children: vec![
                        UiNode::KeyValue {
                            label: "ID".into(),
                            value: "pitta.test".into(),
                            mono: true,
                        },
                        UiNode::Divider,
                        UiNode::Progress {
                            value: Some(0.5),
                            label: Some("50%".into()),
                        },
                        UiNode::List {
                            items: vec![ListItem {
                                id: "1".into(),
                                title: "Item".into(),
                                subtitle: None,
                                badge: None,
                                action_id: None,
                            }],
                            empty_text: "空".into(),
                        },
                        UiNode::Image {
                            source: ImageSource::PluginAsset {
                                path: "preview.png".into(),
                            },
                            aspect: Some(1.5),
                            clickable_action: None,
                            overlays: vec![ImageOverlayBox {
                                bbox: [0.1, 0.2, 0.5, 0.7],
                                label: "#1".into(),
                                caption: Some("黑枕黄鹂".into()),
                                active: true,
                                tone: SemanticTone::Success,
                                action_id: Some("sel:0".into()),
                            }],
                        },
                        UiNode::Toggle {
                            id: "t1".into(),
                            label: "开关".into(),
                            checked: true,
                        },
                        UiNode::Select {
                            id: "s1".into(),
                            label: "格式".into(),
                            value: "csv".into(),
                            options: vec![SelectOption {
                                value: "csv".into(),
                                label: "CSV".into(),
                            }],
                        },
                        UiNode::Slider {
                            id: "sl1".into(),
                            label: "阈值".into(),
                            value: 0.45,
                            min: 0.0,
                            max: 1.0,
                            step: 0.05,
                        },
                        UiNode::TextInput {
                            id: "ti1".into(),
                            placeholder: "输入".into(),
                            value: String::new(),
                            secret: false,
                        },
                        UiNode::Button {
                            id: "btn".into(),
                            label: "执行".into(),
                            variant: ButtonVariant::Primary,
                            disabled: false,
                        },
                    ],
                },
                UiNode::ScrollArea {
                    max_height: Some(200.0),
                    child: Box::new(UiNode::Split {
                        ratio: 0.4,
                        left: Box::new(UiNode::Divider),
                        right: Box::new(UiNode::Divider),
                    }),
                },
            ],
        };

        let json = serde_json::to_string(&tree).unwrap();
        let back: UiNode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, tree);
    }

    #[test]
    fn test_permission_guard_and_declarative_loaders() {
        let write_effect = HostEffect::ApplyTaxon {
            rel_path: "a.jpg".into(),
            subject_index: 0,
            taxon: photo_domain::TaxonMatch {
                taxon_id: Some(1),
                cn_name: "普通翠鸟".into(),
                latin_name: "Alcedo atthis".into(),
                cn_level: photo_domain::CnLevel::Species,
                ranks: vec![],
            },
            confidence: Some(90.0),
            mark_verified: false,
            overwrite_verified: false,
        };
        assert!(
            PermissionGuard::validate_effects(
                "pitta.test",
                &[PluginPermission::UiPanel],
                std::slice::from_ref(&write_effect)
            )
            .is_err()
        );
        assert!(
            PermissionGuard::validate_effects(
                "pitta.test",
                &[PluginPermission::PhotoWriteMetadata],
                &[write_effect]
            )
            .is_ok()
        );

        let tmp = TempDir::new().unwrap();
        let tpl_path = tmp.path().join("studio.json");
        std::fs::write(
            &tpl_path,
            r#"{"id":"tpl1","name":"Field Card","borderPx":16,"showExif":true,"showSpecies":true}"#,
        )
        .unwrap();
        assert_eq!(load_studio_template(&tpl_path).unwrap().border_px, 16);

        let exp_path = tmp.path().join("exp.json");
        std::fs::write(
            &exp_path,
            r#"{"id":"exp1","name":"Custom CSV","fileExtension":"csv","columns":["species","date"]}"#,
        )
        .unwrap();
        assert_eq!(load_record_exporter(&exp_path).unwrap().columns.len(), 2);

        let geo_path = tmp.path().join("layer.geojson");
        std::fs::write(
            &geo_path,
            r#"{"type":"FeatureCollection","name":"Reserves","features":[{"type":"Feature","properties":{"name":"Yancheng"},"geometry":{"type":"Point","coordinates":[120.5,33.5]}}]}"#,
        )
        .unwrap();
        let layer = load_map_layer_geojson(&geo_path).unwrap();
        assert_eq!(layer.features.len(), 1);
    }

    #[test]
    fn test_host_effect_start_background_job_serde_roundtrip_and_legacy_defaults() {
        let effect = HostEffect::StartBackgroundJob {
            job_id: "job-1".into(),
            label: "导出归档".into(),
            progress: Some(0.5),
            cancellable: true,
        };
        let json = serde_json::to_string(&effect).unwrap();
        assert!(json.contains("\"type\":\"start_background_job\""));
        assert!(json.contains("\"progress\":0.5"));
        assert!(json.contains("\"cancellable\":true"));
        let back: HostEffect = serde_json::from_str(&json).unwrap();
        assert_eq!(back, effect);

        // 旧清单只有 job_id / label：缺省字段必须能反序列化。
        let legacy: HostEffect = serde_json::from_str(
            r#"{"type":"start_background_job","job_id":"job-2","label":"旧任务"}"#,
        )
        .unwrap();
        assert_eq!(
            legacy,
            HostEffect::StartBackgroundJob {
                job_id: "job-2".into(),
                label: "旧任务".into(),
                progress: None,
                cancellable: false,
            }
        );

        // 后台任务不要求额外写权限，仅走运行时效果校验。
        assert!(
            PermissionGuard::validate_effects("pitta.test", &[], std::slice::from_ref(&effect))
                .is_ok()
        );
    }

    #[test]
    fn test_export_file_payload_bytes_use_base64_wire_format() {
        let effect = HostEffect::WriteExportFiles {
            files: vec![ExportFilePayload {
                rel_name: "report.csv".into(),
                bytes: vec![0x00, 0x01, 0xfe, 0xff],
            }],
        };
        let json = serde_json::to_string(&effect).unwrap();
        assert!(json.contains(r#""bytes":"AAH+/w==""#), "实际 JSON: {json}");
        let back: HostEffect = serde_json::from_str(&json).unwrap();
        assert_eq!(back, effect);

        let bad: Result<ExportFilePayload, _> =
            serde_json::from_str(r#"{"rel_name":"a.bin","bytes":"@@@"}"#);
        assert!(bad.is_err());
    }

    #[test]
    fn test_photo_context_summary_taken_at_roundtrip_and_default() {
        let legacy: PhotoContextSummary = serde_json::from_str(r#"{"relPath":"a.jpg"}"#).unwrap();
        assert_eq!(legacy.taken_at, None);

        let with_taken = PhotoContextSummary {
            rel_path: "a.jpg".into(),
            taken_at: Some("2026-12-17 08:30:00".into()),
            ..Default::default()
        };
        let encoded = serde_json::to_string(&with_taken).unwrap();
        assert!(encoded.contains(r#""takenAt":"2026-12-17 08:30:00""#));
        let decoded: PhotoContextSummary = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, with_taken);
    }

    #[test]
    fn test_phase2_ui_nodes_events_effects_and_snapshot_compat() {
        let phase2_tree = UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::Segmented {
                    id: "seg.mode".into(),
                    value: "bird".into(),
                    options: vec![
                        SelectOption {
                            value: "auto".into(),
                            label: "自动".into(),
                        },
                        SelectOption {
                            value: "bird".into(),
                            label: "仅鸟类".into(),
                        },
                        SelectOption {
                            value: "bioclip".into(),
                            label: "全物种".into(),
                        },
                    ],
                    disabled_options: vec![DisabledOption {
                        value: "bioclip".into(),
                        reason: Some("未安装".into()),
                    }],
                },
                UiNode::Combobox {
                    id: "combo.region".into(),
                    label: "地区".into(),
                    value: "CN-JS".into(),
                    placeholder: "选择省份".into(),
                    search_placeholder: "搜索...".into(),
                    options: vec![SelectOption {
                        value: "CN-JS".into(),
                        label: "江苏".into(),
                    }],
                    clearable: true,
                },
                UiNode::Tabs {
                    id: "tabs.main".into(),
                    active: "t1".into(),
                    tabs: vec![TabItem {
                        id: "t1".into(),
                        label: "队列".into(),
                        badge: Some("3".into()),
                        content: Box::new(UiNode::Grid {
                            columns: 2,
                            gap: Spacing::Xs,
                            children: vec![UiNode::Card {
                                id: "card.1".into(),
                                title: "白鹭".into(),
                                subtitle: Some("Egretta garzetta".into()),
                                badges: vec![BadgeSpec {
                                    label: "92%".into(),
                                    tone: SemanticTone::Success,
                                }],
                                clickable_action: Some("pick:1".into()),
                                active: true,
                                children: vec![],
                            }],
                        }),
                    }],
                },
                UiNode::Table {
                    id: "tbl.review".into(),
                    columns: vec![
                        TableColumn {
                            key: "sp".into(),
                            label: "物种".into(),
                            width_px: None,
                            mono: false,
                        },
                        TableColumn {
                            key: "conf".into(),
                            label: "置信".into(),
                            width_px: Some(64.0),
                            mono: true,
                        },
                    ],
                    rows: vec![TableRow {
                        id: "r1".into(),
                        cells: vec!["白鹭".into(), "92%".into()],
                        badge: Some(BadgeSpec {
                            label: "已核".into(),
                            tone: SemanticTone::Success,
                        }),
                    }],
                    empty_text: "暂无".into(),
                    selectable: true,
                },
                UiNode::EmptyState {
                    icon: Some("sparkles".into()),
                    title: "暂无待复核".into(),
                    description: Some("全部已确认".into()),
                    action: Some(EmptyStateAction {
                        id: "act.run".into(),
                        label: "开始识别".into(),
                        variant: ButtonVariant::Primary,
                    }),
                },
            ],
        };
        let tree_json = serde_json::to_string(&phase2_tree).unwrap();
        let tree_back: UiNode = serde_json::from_str(&tree_json).unwrap();
        assert_eq!(tree_back, phase2_tree);

        for ev in [
            UiEvent::TabChanged {
                id: "tabs.main".into(),
                tab_id: "t1".into(),
            },
            UiEvent::RowClick {
                id: "tbl.review".into(),
                row_id: "r1".into(),
            },
            UiEvent::SearchChanged {
                id: "combo.region".into(),
                query: "苏".into(),
            },
        ] {
            let j = serde_json::to_string(&ev).unwrap();
            let b: UiEvent = serde_json::from_str(&j).unwrap();
            assert_eq!(b, ev);
        }

        let effects = vec![
            HostEffect::ClosePopover,
            HostEffect::UpdateActions {
                presentations: vec![ActionPresentation {
                    action_id: "act.1".into(),
                    label: Some("识别 (3)".into()),
                    badge_text: Some("3".into()),
                    busy: Some(false),
                    ..Default::default()
                }],
            },
            HostEffect::SetSetting {
                key: "mode".into(),
                value: serde_json::json!("bird"),
            },
            HostEffect::RunHostAction {
                action_id: "filter.set".into(),
                args: serde_json::json!({"recognition_filter": "unrecognized"}),
            },
        ];
        assert!(PermissionGuard::validate_effects("p.test", &[], &effects).is_ok());

        let rec_action = [HostEffect::RunHostAction {
            action_id: "pipeline.recognize".into(),
            args: serde_json::json!({}),
        }];
        assert!(PermissionGuard::validate_effects("p.test", &[], &rec_action).is_err());
        assert!(
            PermissionGuard::validate_effects(
                "p.test",
                &[PluginPermission::PhotoWriteMetadata],
                &rec_action
            )
            .is_ok()
        );

        // 收紧的高危副作用必须校验显式权限，零权限或仅 ui.panel 一律拦截
        let cross_jump = [HostEffect::JumpToPhoto {
            folder: "/arbitrary/other/folder".into(),
            rel_path: "a.jpg".into(),
        }];
        assert!(
            PermissionGuard::validate_effects("p.test", &[PluginPermission::UiPanel], &cross_jump)
                .is_err()
        );
        assert!(
            PermissionGuard::validate_effects(
                "p.test",
                &[PluginPermission::PhotoRead],
                &cross_jump
            )
            .is_ok()
        );
        let same_dir_jump = [HostEffect::JumpToPhoto {
            folder: String::new(),
            rel_path: "a.jpg".into(),
        }];
        assert!(PermissionGuard::validate_effects("p.test", &[], &same_dir_jump).is_ok());

        let del_dialog = [HostEffect::OpenDialog {
            dialog_id: "deleteConfirm".into(),
        }];
        assert!(
            PermissionGuard::validate_effects(
                "p.test",
                &[PluginPermission::PhotoRead],
                &del_dialog
            )
            .is_err()
        );
        assert!(
            PermissionGuard::validate_effects(
                "p.test",
                &[PluginPermission::PhotoDelete],
                &del_dialog
            )
            .is_ok()
        );

        for sensitive_action in ["dialog.pick_files", "clipboard.copy_text"] {
            let eff = [HostEffect::RunHostAction {
                action_id: sensitive_action.into(),
                args: serde_json::json!({}),
            }];
            assert!(
                PermissionGuard::validate_effects("p.test", &[PluginPermission::UiPanel], &eff)
                    .is_err(),
                "{sensitive_action} should require PhotoRead"
            );
            assert!(
                PermissionGuard::validate_effects("p.test", &[PluginPermission::PhotoRead], &eff)
                    .is_ok()
            );
        }

        // 旧版精简 UiContextSnapshot 可兼容反序列化并回落默认值
        let legacy_ctx: UiContextSnapshot = serde_json::from_str(r#"{"slotId":"s1"}"#).unwrap();
        assert_eq!(legacy_ctx.slot_id, "s1");
        assert_eq!(legacy_ctx.total_items, 0);
        assert!(legacy_ctx.enabled_points.is_empty());

        // 缺省 disabled_options 的旧版 Segmented JSON 向后兼容
        let legacy_seg: UiNode = serde_json::from_str(
            r#"{"type":"segmented","id":"m","value":"auto","options":[{"value":"auto","label":"自动"}]}"#,
        )
        .unwrap();
        match legacy_seg {
            UiNode::Segmented {
                disabled_options, ..
            } => assert!(disabled_options.is_empty()),
            other => panic!("expected Segmented, got {other:?}"),
        }

        // 缺省 overlays 的旧版 Image JSON 向后兼容
        let legacy_img: UiNode = serde_json::from_str(
            r#"{"type":"image","source":{"kind":"plugin_asset","path":"a.png"}}"#,
        )
        .unwrap();
        match legacy_img {
            UiNode::Image { overlays, .. } => assert!(overlays.is_empty()),
            other => panic!("expected Image, got {other:?}"),
        }
    }
}
