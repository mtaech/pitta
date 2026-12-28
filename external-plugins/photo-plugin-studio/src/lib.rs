//! 出图工坊进程插件：EXIF 边框水印卡片与观鸟多图拼图卡。
//!
//! 通过宿主 Socket 双向 JSON-RPC 2.0 通信；照片清单、EXIF/物种元数据与缩略图来自
//! host.library.list / host.library.metadata / host.asset.render（旧宿主回退
//! host.asset.thumbnail），保护等级来自
//! host.catalog.protection。导出成片通过 HostEffect::WriteExportFiles 交给宿主落盘。

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, ExportFilePayload, HostEffect, ImageSource, SelectOption, SemanticTone,
    Spacing, StudioTemplateDecl, TextStyle, Tone, UiEvent, UiNode, UiResponse,
};
use serde_json::{Value, json};

pub mod render;

use render::{
    CollageLayout, CollageOptions, CollageTheme, ProtectionLevel, StudioMode, StudioOutputFormat,
    StudioPhotoMeta, WatermarkOptions, WatermarkTemplate, encode_image, render_collage_from_images,
    render_watermark_from_image,
};

/// Socket 进程插件协议版本（与宿主 PROCESS_PROTOCOL_VERSION 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-studio";
const PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];
/// 菜单动作 id（与 plugin.toml 的 [[actions]] 保留一致）。
pub const ACTION_ID: &str = "studio.open";
/// 通用插件模态窗槽位 id。
pub const DIALOG_SLOT: &str = "export_studio.dialog";
/// 后台导出任务 id。
pub const EXPORT_JOB_ID: &str = "studio.export";
/// 后台预览任务 id。
pub const PREVIEW_JOB_ID: &str = "studio.preview";
/// 照片清单缓存有效期（UI 交互节流，避免每次按键都全量请求 host.library.list）。
const LIBRARY_CACHE_TTL: Duration = Duration::from_millis(2000);
/// 单个 `HostEffect::WriteExportFiles` 批次的 Base64 估算上限（64 MiB），确保单帧远低于 256 MiB 传输上限。
const EXPORT_BATCH_MAX_B64_BYTES: usize = 64 * 1024 * 1024;
/// 单张成片的 Base64 安全上限（240 MiB），为 JSON-RPC 帧封装留出余量。
const EXPORT_SINGLE_FILE_MAX_B64_BYTES: usize = 240 * 1024 * 1024;

/// 宿主 RPC 抽象：便于单测注入假宿主。
trait HostRpc {
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match HostCaller::request(self, method, params) {
            Ok(value) => Ok(value),
            Err(RpcError::Remote(message)) => Err(message),
            Err(err) => Err(format!("宿主服务请求失败: {err}")),
        }
    }
}

/// 插件进程内存状态（对话框选项与最近一次结果）。
struct LibraryCache {
    photos: Vec<LibraryPhoto>,
    fetched_at: Instant,
    ctx_key: String,
}

/// 分批导出续传上下文：避免批量大文件导出超出 256 MiB RPC 帧上限。
struct PendingExportBatch {
    watermark_opts: WatermarkOptions,
    remaining_targets: VecDeque<LibraryPhoto>,
    carryover: Option<ExportFilePayload>,
    used_names: HashSet<String>,
    succeeded_names: Vec<String>,
    failed: Vec<(String, String)>,
    processed: usize,
    total: usize,
    batch_index: usize,
}

pub struct PluginState {
    mode: StudioMode,
    selected_template_id: String,
    watermark: WatermarkOptions,
    collage: CollageOptions,
    watermark_batch_selected: bool,
    collage_use_selected: bool,
    selected_paths: Vec<String>,
    status: Option<String>,
    exporting: bool,
    previewing: bool,
    /// 最近一次按当前选项生成的预览 PNG（base64）与宽高比。
    preview: Option<(String, f32)>,
    defaults_loaded: bool,
    default_signature: String,
    custom_credit_edited: bool,
    last_ctx_settings: Option<Value>,
    templates: Option<Vec<StudioTemplateDecl>>,
    template_initialized: bool,
    library_cache: Option<LibraryCache>,
    pending_export: Option<PendingExportBatch>,
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            mode: StudioMode::Watermark,
            selected_template_id: "classic_bottom".to_string(),
            watermark: WatermarkOptions::default(),
            collage: CollageOptions::default(),
            watermark_batch_selected: true,
            collage_use_selected: true,
            selected_paths: Vec::new(),
            status: None,
            exporting: false,
            previewing: false,
            preview: None,
            defaults_loaded: false,
            default_signature: String::new(),
            custom_credit_edited: false,
            last_ctx_settings: None,
            templates: None,
            template_initialized: false,
            library_cache: None,
            pending_export: None,
        }
    }
}

impl PluginState {
    fn reset_options(&mut self) {
        self.mode = StudioMode::Watermark;
        self.selected_template_id = "classic_bottom".to_string();
        self.watermark = WatermarkOptions::default();
        self.watermark.custom_credit = self.default_signature.clone();
        self.custom_credit_edited = false;
        self.collage = CollageOptions::default();
        self.watermark_batch_selected = true;
        self.collage_use_selected = true;
        self.preview = None;
        self.pending_export = None;
        if self.templates.is_some() {
            apply_template_flags(self, "classic_bottom");
        }
        self.status = Some("已恢复默认选项".to_string());
    }
}

fn plugin_dir() -> std::path::PathBuf {
    std::env::var_os("PITTA_PLUGIN_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        })
}

fn inline_studio_templates() -> Vec<StudioTemplateDecl> {
    vec![
        StudioTemplateDecl {
            id: "classic_bottom".to_string(),
            name: "经典底栏".to_string(),
            description: "纯白底栏，左物种右参数".to_string(),
            border_px: 24,
            show_exif: true,
            show_species: true,
            footer_template: None,
        },
        StudioTemplateDecl {
            id: "minimal_polaroid".to_string(),
            name: "极简拍立得".to_string(),
            description: "暖白画框，居中留白".to_string(),
            border_px: 40,
            show_exif: true,
            show_species: true,
            footer_template: None,
        },
        StudioTemplateDecl {
            id: "darkroom_gallery".to_string(),
            name: "暗房画廊".to_string(),
            description: "深岩画廊，暗调高对比".to_string(),
            border_px: 28,
            show_exif: true,
            show_species: true,
            footer_template: None,
        },
        StudioTemplateDecl {
            id: "corner_watermark".to_string(),
            name: "角标水印".to_string(),
            description: "满幅画面，底角渐变叠加".to_string(),
            border_px: 0,
            show_exif: true,
            show_species: true,
            footer_template: None,
        },
    ]
}

/// 动态读取插件目录全部 `templates/*.json`；内置 4 套缺失或解析失败时回退内联定义，
/// 其余自定义模板按 id 排序动态追加。
fn load_studio_templates_from(dir: &std::path::Path) -> Vec<StudioTemplateDecl> {
    let mut loaded: BTreeMap<String, StudioTemplateDecl> = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(decl) = serde_json::from_str::<StudioTemplateDecl>(&text) else {
                continue;
            };
            if decl.id.trim().is_empty() || decl.name.trim().is_empty() {
                continue;
            }
            loaded.insert(decl.id.clone(), decl);
        }
    }
    let mut templates = inline_studio_templates();
    for decl in &mut templates {
        if let Some(file_decl) = loaded.remove(&decl.id) {
            *decl = file_decl;
        }
    }
    templates.extend(loaded.into_values());
    templates
}

fn load_studio_templates() -> Vec<StudioTemplateDecl> {
    load_studio_templates_from(&plugin_dir().join("templates"))
}

fn ensure_templates(state: &mut PluginState) {
    if state.templates.is_none() {
        state.templates = Some(load_studio_templates());
    }
    if !state.template_initialized {
        let active_id = state.selected_template_id.clone();
        apply_template_flags(state, &active_id);
        state.template_initialized = true;
    }
}

fn template_decl(state: &PluginState, id: &str) -> StudioTemplateDecl {
    if let Some(found) = state
        .templates
        .as_ref()
        .and_then(|list| list.iter().find(|t| t.id == id))
    {
        return found.clone();
    }
    inline_studio_templates()
        .into_iter()
        .find(|t| t.id == id)
        .unwrap_or_else(|| inline_studio_templates()[0].clone())
}

fn watermark_style_for_template_id(id: &str) -> WatermarkTemplate {
    match id {
        "minimal_polaroid" => WatermarkTemplate::MinimalPolaroid,
        "darkroom_gallery" => WatermarkTemplate::DarkroomGallery,
        "corner_watermark" => WatermarkTemplate::CornerWatermark,
        _ => WatermarkTemplate::ClassicBottom,
    }
}

fn apply_template_flags(state: &mut PluginState, id: &str) {
    let decl = template_decl(state, id);
    state.selected_template_id = decl.id.clone();
    state.watermark.template = watermark_style_for_template_id(&decl.id);
    state.watermark.show_species = decl.show_species;
    state.watermark.show_latin = decl.show_species;
    state.watermark.show_camera_lens = decl.show_exif;
    state.watermark.show_exif_params = decl.show_exif;
    state.watermark.show_date_location = decl.show_exif;
    state.watermark.border_px = Some(decl.border_px);
    state.watermark.footer_template = decl.footer_template;
}

fn handle_request<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "name": PLUGIN_NAME,
            "methods": PLUGIN_METHODS,
        })),
        "ui.render" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = render_slot(host, state, slot, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "ui.event" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let event = params
                .get("event")
                .cloned()
                .and_then(|v| serde_json::from_value::<UiEvent>(v).ok())
                .unwrap_or(UiEvent::Mount);
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = handle_event(host, state, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "background.run" => handle_background(host, state, params),
        other => Err(format!("未知方法: {other}")),
    }
}

fn render_slot<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_ID {
        return Ok(UiResponse {
            tree: None,
            effects: vec![HostEffect::OpenDialog {
                dialog_id: DIALOG_SLOT.to_string(),
            }],
        });
    }
    sync_settings(host, state, ctx);
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        ensure_templates(&mut guard);
        sync_selection_from_ctx(&mut guard, ctx);
    }
    let image_count = library_image_count(host, state, ctx);
    let tree = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        render_tree(&guard, ctx, image_count)
    };
    Ok(UiResponse {
        tree: Some(tree),
        effects: Vec::new(),
    })
}

fn handle_event<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_ID {
        return render_slot(host, state, slot, ctx);
    }
    sync_settings(host, state, ctx);
    let invalidate_cache = matches!(&event, UiEvent::Mount | UiEvent::ContextChanged);
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        ensure_templates(&mut guard);
        sync_selection_from_ctx(&mut guard, ctx);
        if invalidate_cache {
            guard.library_cache = None;
        }
    }
    let image_count = library_image_count(host, state, ctx);
    let clear_preview = matches!(
        &event,
        UiEvent::ToggleChanged { .. }
            | UiEvent::SelectChanged { .. }
            | UiEvent::SliderChanged { .. }
            | UiEvent::TextChanged { .. }
            | UiEvent::TextSubmitted { .. }
    );
    let mut effects: Vec<HostEffect> = Vec::new();
    let tree = {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            UiEvent::Mount | UiEvent::ContextChanged => {}
            UiEvent::Click { id } => match id.as_str() {
                "studio.close" => {
                    effects.push(HostEffect::CloseDialog);
                }
                "studio.reset" => {
                    guard.reset_options();
                }
                "studio.export" => {
                    if guard.exporting {
                        return Ok(UiResponse {
                            tree: Some(render_tree(&guard, ctx, image_count)),
                            effects,
                        });
                    }
                    guard.exporting = true;
                    guard.pending_export = None;
                    guard.status = Some("正在后台导出成片…".to_string());
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: EXPORT_JOB_ID.to_string(),
                        label: "出图工坊导出".to_string(),
                        progress: Some(0.0),
                        cancellable: false,
                    });
                }
                "studio.preview" => {
                    if !guard.exporting && !guard.previewing {
                        guard.previewing = true;
                        guard.status = Some("正在生成预览…".to_string());
                        effects.push(HostEffect::StartBackgroundJob {
                            job_id: PREVIEW_JOB_ID.to_string(),
                            label: "出图工坊预览".to_string(),
                            progress: None,
                            cancellable: false,
                        });
                    }
                }
                _ => {}
            },
            UiEvent::ToggleChanged { id, checked } => match id.as_str() {
                "mode.collage" => {
                    guard.mode = if checked {
                        StudioMode::Collage
                    } else {
                        StudioMode::Watermark
                    }
                }
                "wm.show_species" => guard.watermark.show_species = checked,
                "wm.show_latin" => guard.watermark.show_latin = checked,
                "wm.show_protection" => guard.watermark.show_protection = checked,
                "wm.show_lifer" => guard.watermark.show_lifer = checked,
                "wm.show_camera_lens" => guard.watermark.show_camera_lens = checked,
                "wm.show_exif_params" => guard.watermark.show_exif_params = checked,
                "wm.show_date_location" => guard.watermark.show_date_location = checked,
                "wm.show_brand_mark" => guard.watermark.show_brand_mark = checked,
                "wm.batch_selected" => guard.watermark_batch_selected = checked,
                "collage.show_captions" => guard.collage.show_captions = checked,
                "collage.show_latin" => guard.collage.show_latin = checked,
                "collage.show_badges" => guard.collage.show_badges = checked,
                "collage.show_brand_mark" => guard.collage.show_brand_mark = checked,
                "collage.use_selected" => guard.collage_use_selected = checked,
                _ => {}
            },
            UiEvent::SelectChanged { id, value } => match id.as_str() {
                "mode" => {
                    guard.mode = if value == "collage" {
                        StudioMode::Collage
                    } else {
                        StudioMode::Watermark
                    };
                }
                "wm.template" => {
                    apply_template_flags(&mut guard, &value);
                }
                "wm.long_edge" => {
                    guard.watermark.long_edge = match value.as_str() {
                        "original" => None,
                        "3840" => Some(3840),
                        "1920" => Some(1920),
                        _ => Some(2560),
                    };
                }
                "wm.output_format" => {
                    guard.watermark.output_format = parse_format(&value);
                }
                "wm.jpeg_quality" => {
                    if let Ok(q) = value.parse::<u8>() {
                        guard.watermark.jpeg_quality = q.clamp(1, 100);
                    }
                }
                "collage.layout" => {
                    guard.collage.layout = match value.as_str() {
                        "strip_3x1" => CollageLayout::Strip3x1,
                        "feature_1_plus_2" => CollageLayout::Feature1Plus2,
                        "mosaic_grid" => CollageLayout::MosaicGrid,
                        _ => CollageLayout::Grid2x2,
                    };
                }
                "collage.theme" => {
                    guard.collage.theme = if value == "dark_gallery" {
                        CollageTheme::DarkGallery
                    } else {
                        CollageTheme::LightArchival
                    };
                }
                "collage.canvas_width" => {
                    if let Ok(w) = value.parse::<u32>() {
                        guard.collage.canvas_width = w.clamp(480, 7680);
                    }
                }
                "collage.output_format" => {
                    guard.collage.output_format = parse_format(&value);
                }
                "collage.jpeg_quality" => {
                    if let Ok(q) = value.parse::<u8>() {
                        guard.collage.jpeg_quality = q.clamp(1, 100);
                    }
                }
                _ => {}
            },
            UiEvent::SliderChanged { id, value } => match id.as_str() {
                "collage.gap_ratio" => guard.collage.gap_ratio = value.clamp(0.004, 0.06),
                _ => {}
            },
            UiEvent::TextChanged { id, value } | UiEvent::TextSubmitted { id, value } => {
                match id.as_str() {
                    "wm.custom_location" => guard.watermark.custom_location = value,
                    "wm.custom_credit" => {
                        guard.watermark.custom_credit = value;
                        guard.custom_credit_edited = true;
                    }
                    "collage.header_title" => guard.collage.header_title = value,
                    "collage.header_subtitle" => guard.collage.header_subtitle = value,
                    _ => {}
                }
            }
            UiEvent::TabChanged { .. }
            | UiEvent::RowClick { .. }
            | UiEvent::SearchChanged { .. } => {}
        }
        if clear_preview {
            guard.preview = None;
        }
        render_tree(&guard, ctx, image_count)
    };
    Ok(UiResponse {
        tree: Some(tree),
        effects,
    })
}

fn parse_format(value: &str) -> StudioOutputFormat {
    if value == "png" {
        StudioOutputFormat::Png
    } else {
        StudioOutputFormat::Jpeg
    }
}

/// 同步插件设置：当 `ctx.settings` 变化时热更新 `default_signature`，缺省时查询 `host.settings.get`。
fn sync_settings<H: HostRpc>(host: &H, state: &Mutex<PluginState>, ctx: &Value) {
    if let Some(settings_val) = ctx.get("settings").filter(|v| v.is_object()) {
        let (needs_refresh, is_first) = {
            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.last_ctx_settings.as_ref() != Some(settings_val),
                guard.last_ctx_settings.is_none(),
            )
        };
        if !needs_refresh {
            return;
        }
        let map = settings_val.as_object().expect("checked is_object");
        let fallback_host = is_first && map.is_empty();
        let new_sig = map
            .get("default_signature")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                fallback_host
                    .then(|| {
                        host.call("host.settings.get", json!({ "key": "default_signature" }))
                            .ok()
                            .and_then(|v| {
                                v.get("value").and_then(Value::as_str).map(str::to_string)
                            })
                    })
                    .flatten()
            })
            .unwrap_or_default();
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let should_sync_credit = !guard.custom_credit_edited
            || guard.watermark.custom_credit.is_empty()
            || guard.watermark.custom_credit == guard.default_signature;
        guard.default_signature = new_sig.clone();
        if should_sync_credit {
            guard.watermark.custom_credit = new_sig;
        }
        guard.defaults_loaded = true;
        guard.last_ctx_settings = Some(settings_val.clone());
        return;
    }

    let fetched = host
        .call("host.settings.get", json!({ "key": "default_signature" }))
        .ok()
        .and_then(|v| v.get("value").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.defaults_loaded || fetched != guard.default_signature {
        let should_sync_credit = !guard.custom_credit_edited
            || guard.watermark.custom_credit.is_empty()
            || guard.watermark.custom_credit == guard.default_signature;
        guard.default_signature = fetched.clone();
        if should_sync_credit {
            guard.watermark.custom_credit = fetched;
        }
        guard.defaults_loaded = true;
    }
}

fn normalize_ctx_path(ctx: &Value, raw: &str) -> String {
    let path = raw.trim();
    if path.is_empty() {
        return String::new();
    }
    let strip_verbatim = |v: &str| -> String {
        let norm = v.replace('\\', "/");
        if let Some(rest) = norm
            .strip_prefix("//?/UNC/")
            .or_else(|| norm.strip_prefix("//?/unc/"))
        {
            format!("//{rest}")
        } else if let Some(rest) = norm.strip_prefix("//?/") {
            rest.to_string()
        } else {
            norm
        }
    };
    let folder = ctx
        .get("activeFolder")
        .and_then(Value::as_str)
        .unwrap_or("");
    let norm = strip_verbatim(path);
    if !folder.is_empty() {
        let folder_norm = strip_verbatim(folder);
        let prefix = format!("{}/", folder_norm.trim_end_matches('/'));
        if let Some(stripped) = norm.strip_prefix(&prefix) {
            return stripped.to_string();
        }
        #[cfg(windows)]
        {
            let p_low = prefix.to_lowercase();
            let n_low = norm.to_lowercase();
            if n_low.starts_with(&p_low) {
                return norm[prefix.len()..].to_string();
            }
        }
    }
    norm
}

fn sync_selection_from_ctx(state: &mut PluginState, ctx: &Value) {
    let mut paths: Vec<String> = ctx
        .get("selectedPaths")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|raw| normalize_ctx_path(ctx, raw))
                .filter(|p| !p.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if paths.is_empty()
        && let Some(active) = ctx
            .get("activePhoto")
            .and_then(|p| p.get("relPath"))
            .and_then(Value::as_str)
    {
        let normalized = normalize_ctx_path(ctx, active);
        if !normalized.is_empty() {
            paths.push(normalized);
        }
    }
    state.selected_paths = paths;
}

fn library_ctx_key(ctx: &Value) -> String {
    ctx.get("activeFolder")
        .or_else(|| ctx.get("active_folder"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn refresh_library<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    ctx_key: &str,
    force: bool,
) -> Result<usize, String> {
    if !force {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = &guard.library_cache
            && cache.ctx_key == ctx_key
            && cache.fetched_at.elapsed() < LIBRARY_CACHE_TTL
        {
            return Ok(cache.photos.len());
        }
    }
    let photos = fetch_library(host)?;
    let count = photos.len();
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.library_cache = Some(LibraryCache {
        photos,
        fetched_at: Instant::now(),
        ctx_key: ctx_key.to_string(),
    });
    Ok(count)
}

fn library_image_count<H: HostRpc>(host: &H, state: &Mutex<PluginState>, ctx: &Value) -> usize {
    let key = library_ctx_key(ctx);
    match refresh_library(host, state, &key, false) {
        Ok(count) => count,
        Err(_) => {
            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .library_cache
                .as_ref()
                .filter(|cache| cache.ctx_key == key)
                .map(|cache| cache.photos.len())
                .unwrap_or(0)
        }
    }
}

fn target_count(state: &PluginState, image_count: usize) -> usize {
    let selected = state.selected_paths.len();
    match state.mode {
        StudioMode::Watermark => {
            if state.watermark_batch_selected && selected > 1 {
                selected
            } else if selected >= 1 {
                1
            } else {
                image_count.min(1)
            }
        }
        StudioMode::Collage => {
            let max_n = state.collage.layout.max_photos();
            if state.collage_use_selected && selected >= 2 {
                selected.min(max_n)
            } else {
                image_count.min(max_n)
            }
        }
    }
}

fn select_node(id: &str, label: &str, value: &str, options: &[(&str, &str)]) -> UiNode {
    UiNode::Select {
        id: id.to_string(),
        label: label.to_string(),
        value: value.to_string(),
        options: options
            .iter()
            .map(|(v, l)| SelectOption {
                value: (*v).to_string(),
                label: (*l).to_string(),
            })
            .collect(),
    }
}

fn toggle_node(id: &str, label: &str, checked: bool) -> UiNode {
    UiNode::Toggle {
        id: id.to_string(),
        label: label.to_string(),
        checked,
    }
}

fn text_input(id: &str, placeholder: &str, value: &str) -> UiNode {
    UiNode::TextInput {
        id: id.to_string(),
        placeholder: placeholder.to_string(),
        value: value.to_string(),
        secret: false,
    }
}

fn render_tree(state: &PluginState, _ctx: &Value, image_count: usize) -> UiNode {
    let targets = target_count(state, image_count);
    let mut children: Vec<UiNode> = Vec::new();
    children.push(UiNode::HStack {
        gap: Spacing::Md,
        align: Align::Center,
        children: vec![
            select_node(
                "mode",
                "模式",
                if state.mode == StudioMode::Collage {
                    "collage"
                } else {
                    "watermark"
                },
                &[("watermark", "EXIF 边框水印"), ("collage", "多图拼图卡")],
            ),
            UiNode::Badge {
                label: format!("目标 {targets} 张"),
                tone: if targets > 0 {
                    SemanticTone::Info
                } else {
                    SemanticTone::Warning
                },
            },
        ],
    });
    if let Some(status) = &state.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }
    if let Some((data, aspect)) = &state.preview {
        children.push(UiNode::Image {
            source: ImageSource::Base64Png { data: data.clone() },
            aspect: Some(*aspect),
            clickable_action: None,
            overlays: Vec::new(),
        });
    }
    match state.mode {
        StudioMode::Watermark => {
            let wm = &state.watermark;
            let available_templates = state
                .templates
                .clone()
                .unwrap_or_else(inline_studio_templates);
            let template_value = if available_templates
                .iter()
                .any(|t| t.id == state.selected_template_id)
            {
                state.selected_template_id.as_str()
            } else {
                match wm.template {
                    WatermarkTemplate::ClassicBottom => "classic_bottom",
                    WatermarkTemplate::MinimalPolaroid => "minimal_polaroid",
                    WatermarkTemplate::DarkroomGallery => "darkroom_gallery",
                    WatermarkTemplate::CornerWatermark => "corner_watermark",
                }
            };
            let template_option_refs: Vec<(&str, &str)> = available_templates
                .iter()
                .map(|t| (t.id.as_str(), t.name.as_str()))
                .collect();
            children.push(UiNode::Section {
                title: "边框水印模板".to_string(),
                collapsible: false,
                children: vec![
                    select_node("wm.template", "模板", template_value, &template_option_refs),
                    select_node(
                        "wm.long_edge",
                        "长边尺寸",
                        match wm.long_edge {
                            None => "original",
                            Some(3840) => "3840",
                            Some(2560) => "2560",
                            Some(1920) => "1920",
                            Some(_) => "2560",
                        },
                        &[
                            ("original", "原尺寸"),
                            ("3840", "3840px"),
                            ("2560", "2560px"),
                            ("1920", "1920px"),
                        ],
                    ),
                    select_node(
                        "wm.output_format",
                        "输出格式",
                        if wm.output_format == StudioOutputFormat::Png {
                            "png"
                        } else {
                            "jpeg"
                        },
                        &[("jpeg", "JPEG"), ("png", "PNG")],
                    ),
                    select_node(
                        "wm.jpeg_quality",
                        "JPEG 质量",
                        &wm.jpeg_quality.to_string(),
                        &[("85", "85"), ("92", "92"), ("95", "95"), ("100", "100")],
                    ),
                ],
            });
            children.push(UiNode::Section {
                title: "展示字段".to_string(),
                collapsible: false,
                children: vec![
                    toggle_node("wm.show_species", "物种名", wm.show_species),
                    toggle_node("wm.show_latin", "拉丁学名", wm.show_latin),
                    toggle_node("wm.show_protection", "保护等级", wm.show_protection),
                    toggle_node("wm.show_lifer", "个人新种", wm.show_lifer),
                    toggle_node("wm.show_camera_lens", "机身与镜头", wm.show_camera_lens),
                    toggle_node("wm.show_exif_params", "曝光参数", wm.show_exif_params),
                    toggle_node("wm.show_date_location", "日期与地点", wm.show_date_location),
                    toggle_node("wm.show_brand_mark", "Pitta 标识", wm.show_brand_mark),
                    toggle_node(
                        "wm.batch_selected",
                        "导出时批量处理选中照片",
                        state.watermark_batch_selected,
                    ),
                ],
            });
            children.push(UiNode::Section {
                title: "自定义注记".to_string(),
                collapsible: false,
                children: vec![
                    text_input(
                        "wm.custom_location",
                        "留空自动使用 GPS 地点",
                        &wm.custom_location,
                    ),
                    text_input("wm.custom_credit", "可选作者署名或手记", &wm.custom_credit),
                ],
            });
        }
        StudioMode::Collage => {
            let col = &state.collage;
            let layout_value = match col.layout {
                CollageLayout::Grid2x2 => "grid_2x2",
                CollageLayout::Strip3x1 => "strip_3x1",
                CollageLayout::Feature1Plus2 => "feature_1_plus_2",
                CollageLayout::MosaicGrid => "mosaic_grid",
            };
            children.push(UiNode::Section {
                title: "拼图版式".to_string(),
                collapsible: false,
                children: vec![
                    select_node(
                        "collage.layout",
                        "版式",
                        layout_value,
                        &[
                            ("grid_2x2", "2×2 四格均衡图鉴"),
                            ("strip_3x1", "3×1 三联横幅连拍"),
                            ("feature_1_plus_2", "1+2 左主图右双附"),
                            ("mosaic_grid", "拼图网格"),
                        ],
                    ),
                    toggle_node(
                        "collage.use_selected",
                        "使用选中的照片",
                        state.collage_use_selected,
                    ),
                    select_node(
                        "collage.theme",
                        "画布主题",
                        if col.theme == CollageTheme::DarkGallery {
                            "dark_gallery"
                        } else {
                            "light_archival"
                        },
                        &[("light_archival", "宣纸浅底"), ("dark_gallery", "暗房深底")],
                    ),
                    select_node(
                        "collage.canvas_width",
                        "画布宽度",
                        &col.canvas_width.to_string(),
                        &[("1920", "1920px"), ("2400", "2400px"), ("3840", "3840px")],
                    ),
                ],
            });
            children.push(UiNode::Section {
                title: "图鉴样式与注脚".to_string(),
                collapsible: false,
                children: vec![
                    text_input(
                        "collage.header_title",
                        "留空则隐藏顶部标题栏",
                        &col.header_title,
                    ),
                    text_input(
                        "collage.header_subtitle",
                        "可选副标题",
                        &col.header_subtitle,
                    ),
                    toggle_node("collage.show_captions", "显示物种注脚", col.show_captions),
                    toggle_node("collage.show_latin", "显示拉丁学名", col.show_latin),
                    toggle_node("collage.show_badges", "显示保护与新种角标", col.show_badges),
                    toggle_node(
                        "collage.show_brand_mark",
                        "显示 Pitta 标识",
                        col.show_brand_mark,
                    ),
                    UiNode::Slider {
                        id: "collage.gap_ratio".to_string(),
                        label: "留白间距".to_string(),
                        value: col.gap_ratio,
                        min: 0.004,
                        max: 0.06,
                        step: 0.002,
                    },
                ],
            });
            children.push(UiNode::Section {
                title: "输出规格".to_string(),
                collapsible: false,
                children: vec![
                    select_node(
                        "collage.output_format",
                        "输出格式",
                        if col.output_format == StudioOutputFormat::Png {
                            "png"
                        } else {
                            "jpeg"
                        },
                        &[("png", "PNG"), ("jpeg", "JPEG")],
                    ),
                    select_node(
                        "collage.jpeg_quality",
                        "JPEG 质量",
                        &col.jpeg_quality.to_string(),
                        &[("85", "85"), ("92", "92"), ("95", "95"), ("100", "100")],
                    ),
                ],
            });
        }
    }
    if targets == 0 {
        children.push(UiNode::Text {
            value: "当前目录没有可出图的照片".to_string(),
            style: TextStyle::Caption,
            tone: Tone::Warning,
        });
    }
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Button {
                id: "studio.export".to_string(),
                label: "导出成片".to_string(),
                variant: ButtonVariant::Primary,
                disabled: state.exporting || targets == 0,
            },
            UiNode::Button {
                id: "studio.preview".to_string(),
                label: "刷新预览".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: state.exporting || state.previewing || targets == 0,
            },
            UiNode::Button {
                id: "studio.reset".to_string(),
                label: "恢复默认".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: state.exporting,
            },
            UiNode::Button {
                id: "studio.close".to_string(),
                label: "关闭".to_string(),
                variant: ButtonVariant::Secondary,
                disabled: false,
            },
        ],
    });
    UiNode::VStack {
        gap: Spacing::Md,
        children,
    }
}

// ── 后台导出 ────────────────────────────────────────────────────────────────

enum ExportBatchOutcome {
    /// 全部完成（含可选最终批次文件与失败摘要）。
    Completed {
        files: Vec<ExportFilePayload>,
        succeeded_names: Vec<String>,
        failed: Vec<(String, String)>,
    },
    /// 当前批次已达传输体积阈值，先写出当前批次并续传剩余照片。
    Chunked {
        files: Vec<ExportFilePayload>,
        batch_index: usize,
        processed: usize,
        total: usize,
    },
}

fn estimated_payload_b64_bytes(payload: &ExportFilePayload) -> usize {
    payload.bytes.len().div_ceil(3) * 4 + payload.rel_name.len() + 64
}

fn handle_background<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    if job_id == PREVIEW_JOB_ID {
        sync_settings(host, state, &ctx);
        {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.previewing = true;
            sync_selection_from_ctx(&mut guard, &ctx);
        }
        let preview_res = run_preview(host, state, &ctx);
        let effects = {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.previewing = false;
            match preview_res {
                Ok((b64, aspect)) => {
                    guard.preview = Some((b64, aspect));
                    guard.status = Some("预览已更新".to_string());
                    Vec::new()
                }
                Err(err) => {
                    let message = format!("预览失败：{err}");
                    guard.status = Some(message.clone());
                    vec![HostEffect::Notify {
                        message,
                        is_error: true,
                    }]
                }
            }
        };
        return serde_json::to_value(effects).map_err(|e| e.to_string());
    }
    if job_id != EXPORT_JOB_ID {
        return Ok(json!([]));
    }
    sync_settings(host, state, &ctx);
    let effects = handle_export_batch(host, state, &ctx, EXPORT_BATCH_MAX_B64_BYTES)?;
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn handle_export_batch<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    max_batch_b64_bytes: usize,
) -> Result<Vec<HostEffect>, String> {
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.exporting = true;
        if guard.pending_export.is_none() {
            sync_selection_from_ctx(&mut guard, ctx);
        }
    }
    match run_export_with_budget(host, state, ctx, max_batch_b64_bytes) {
        Ok(ExportBatchOutcome::Chunked {
            files,
            batch_index,
            processed,
            total,
        }) => {
            let progress = if total > 0 {
                Some((processed as f32 / total as f32).clamp(0.0, 1.0))
            } else {
                None
            };
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.status = Some(format!(
                    "正在分批导出成片（已完成第 {batch_index} 批，{processed}/{total}）…"
                ));
            }
            let mut effects = Vec::new();
            if !files.is_empty() {
                effects.push(HostEffect::WriteExportFiles { files });
            }
            effects.push(HostEffect::StartBackgroundJob {
                job_id: EXPORT_JOB_ID.to_string(),
                label: format!("出图工坊导出（第 {} 批）", batch_index + 1),
                progress,
                cancellable: false,
            });
            Ok(effects)
        }
        Ok(ExportBatchOutcome::Completed {
            files,
            succeeded_names,
            failed,
        }) => {
            let count = succeeded_names.len();
            let message = if failed.is_empty() {
                let names_text = succeeded_names.join("、");
                format!("出图完成：已生成 {count} 张成片（{names_text}）")
            } else {
                let first_err = failed
                    .first()
                    .map(|(p, e)| format!("{p}: {e}"))
                    .unwrap_or_default();
                format!(
                    "出图完成：成功 {count} 张，失败 {} 张（{first_err}）",
                    failed.len()
                )
            };
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.exporting = false;
                guard.pending_export = None;
                guard.status = Some(message.clone());
            }
            let mut effects = Vec::new();
            if !files.is_empty() {
                effects.push(HostEffect::WriteExportFiles { files });
            }
            effects.push(HostEffect::Notify {
                message,
                is_error: false,
            });
            Ok(effects)
        }
        Err(err) => {
            let message = format!("出图失败：{err}");
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.exporting = false;
                guard.pending_export = None;
                guard.status = Some(message.clone());
            }
            Ok(vec![HostEffect::Notify {
                message,
                is_error: true,
            }])
        }
    }
}

#[derive(Clone)]
struct LibraryPhoto {
    rel_path: String,
    base_name: String,
}

fn fetch_library<H: HostRpc>(host: &H) -> Result<Vec<LibraryPhoto>, String> {
    let list = host.call("host.library.list", json!({}))?;
    let photos = list
        .get("photos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(photos
        .into_iter()
        .filter(|p| p.get("is_image").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|p| {
            let rel_path = p.get("rel_path").and_then(Value::as_str)?.to_string();
            let base_name = p
                .get("base_name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    std::path::Path::new(&rel_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("photo")
                        .to_string()
                });
            Some(LibraryPhoto {
                rel_path,
                base_name,
            })
        })
        .collect())
}

fn normalize_rel_for_match(path: &str) -> String {
    let mut norm = path.trim().replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_string();
    }
    norm.trim_start_matches('/').to_string()
}

fn path_matches(rel_path: &str, selected: &str) -> bool {
    let rel_norm = normalize_rel_for_match(rel_path);
    let sel_norm = normalize_rel_for_match(selected);
    !rel_norm.is_empty() && rel_norm == sel_norm
}

#[derive(Clone)]
struct TargetSelectionConfig {
    mode: StudioMode,
    watermark_batch_selected: bool,
    collage_use_selected: bool,
    collage_max_photos: usize,
    selected_paths: Vec<String>,
}

fn pick_targets(
    cfg: &TargetSelectionConfig,
    library: &[LibraryPhoto],
) -> Result<Vec<LibraryPhoto>, String> {
    let selected: Vec<LibraryPhoto> = cfg
        .selected_paths
        .iter()
        .filter_map(|sel| {
            library
                .iter()
                .find(|p| path_matches(&p.rel_path, sel))
                .cloned()
        })
        .collect();
    let targets: Vec<LibraryPhoto> = match cfg.mode {
        StudioMode::Watermark => {
            if cfg.watermark_batch_selected && selected.len() > 1 {
                selected
            } else if let Some(first) = selected.first() {
                vec![first.clone()]
            } else if let Some(first) = library.first() {
                vec![first.clone()]
            } else {
                Vec::new()
            }
        }
        StudioMode::Collage => {
            let max_n = cfg.collage_max_photos;
            let pool = if cfg.collage_use_selected && selected.len() >= 2 {
                selected
            } else {
                library.to_vec()
            };
            pool.into_iter().take(max_n).collect()
        }
    };
    if targets.is_empty() {
        return Err("当前范围没有可导出的照片".to_string());
    }
    Ok(targets)
}

fn run_export_with_budget<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    max_batch_b64_bytes: usize,
) -> Result<ExportBatchOutcome, String> {
    let existing_batch = {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending_export.take()
    };

    if let Some(batch) = existing_batch {
        return run_watermark_export_batch(host, state, batch, max_batch_b64_bytes);
    }

    let (selection_cfg, wm_opts, col_opts, ctx_key) = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let ctx_key = {
            let key = library_ctx_key(ctx);
            if !key.is_empty() {
                key
            } else {
                guard
                    .library_cache
                    .as_ref()
                    .map(|c| c.ctx_key.clone())
                    .unwrap_or_default()
            }
        };
        (
            TargetSelectionConfig {
                mode: guard.mode,
                watermark_batch_selected: guard.watermark_batch_selected,
                collage_use_selected: guard.collage_use_selected,
                collage_max_photos: guard.collage.layout.max_photos(),
                selected_paths: guard.selected_paths.clone(),
            },
            guard.watermark.clone(),
            guard.collage.clone(),
            ctx_key,
        )
    };

    let library = fetch_library(host)?;
    let targets = pick_targets(&selection_cfg, &library)?;
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.library_cache = Some(LibraryCache {
            photos: library,
            fetched_at: Instant::now(),
            ctx_key,
        });
    }

    match selection_cfg.mode {
        StudioMode::Watermark => {
            let total = targets.len();
            let batch = PendingExportBatch {
                watermark_opts: wm_opts,
                remaining_targets: VecDeque::from(targets),
                carryover: None,
                used_names: HashSet::new(),
                succeeded_names: Vec::new(),
                failed: Vec::new(),
                processed: 0,
                total,
                batch_index: 0,
            };
            run_watermark_export_batch(host, state, batch, max_batch_b64_bytes)
        }
        StudioMode::Collage => {
            let _ = host.call(
                "host.task.progress",
                json!({
                    "task_id": EXPORT_JOB_ID,
                    "current": 0,
                    "total": 1,
                    "message": "拼图卡",
                }),
            );
            let max_side = col_opts.canvas_width.clamp(32, 7680);
            let mut items = Vec::with_capacity(targets.len());
            let mut failed: Vec<(String, String)> = Vec::new();
            for target in &targets {
                match load_photo_meta(host, &target.rel_path).and_then(|meta| {
                    load_photo_image(host, &target.rel_path, max_side).map(|img| (img, meta))
                }) {
                    Ok(pair) => items.push(pair),
                    Err(err) => failed.push((target.rel_path.clone(), err)),
                }
            }
            if items.is_empty() {
                let detail = failed
                    .first()
                    .map(|(p, e)| format!("{p}: {e}"))
                    .unwrap_or_else(|| "没有可用于拼图的照片".to_string());
                return Err(detail);
            }
            let rendered =
                render_collage_from_images(&items, &col_opts).map_err(|e| e.to_string())?;
            drop(items);
            let bytes = encode_image(&rendered, col_opts.output_format, col_opts.jpeg_quality)
                .map_err(|e| e.to_string())?;
            drop(rendered);
            let mut used_names = HashSet::new();
            let stem = if col_opts.header_title.trim().is_empty() {
                "Pitta_拼图卡".to_string()
            } else {
                col_opts.header_title.trim().to_string()
            };
            let rel_name =
                unique_batch_name(&mut used_names, &stem, col_opts.output_format.extension());
            let payload = ExportFilePayload {
                rel_name: rel_name.clone(),
                bytes,
            };
            if estimated_payload_b64_bytes(&payload) > EXPORT_SINGLE_FILE_MAX_B64_BYTES {
                return Err(
                    "拼图卡成片体积超过单帧传输上限（240 MiB Base64），请改用 JPEG 或调小画布宽度"
                        .to_string(),
                );
            }
            let _ = host.call(
                "host.task.progress",
                json!({
                    "task_id": EXPORT_JOB_ID,
                    "current": 1,
                    "total": 1,
                    "message": "完成",
                }),
            );
            Ok(ExportBatchOutcome::Completed {
                files: vec![payload],
                succeeded_names: vec![rel_name],
                failed,
            })
        }
    }
}

fn run_watermark_export_batch<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    mut batch: PendingExportBatch,
    max_batch_b64_bytes: usize,
) -> Result<ExportBatchOutcome, String> {
    let budget = max_batch_b64_bytes.max(1);
    let max_side = batch
        .watermark_opts
        .long_edge
        .unwrap_or(7680)
        .clamp(32, 7680);
    let mut files: Vec<ExportFilePayload> = Vec::new();
    let mut current_b64: usize = 0;

    if let Some(carry) = batch.carryover.take() {
        current_b64 += estimated_payload_b64_bytes(&carry);
        files.push(carry);
    }

    while let Some(target) = batch.remaining_targets.pop_front() {
        let _ = host.call(
            "host.task.progress",
            json!({
                "task_id": EXPORT_JOB_ID,
                "current": batch.processed as u64,
                "total": batch.total as u64,
                "message": target.base_name,
            }),
        );
        let render_result = (|| -> Result<ExportFilePayload, String> {
            let meta = load_photo_meta(host, &target.rel_path)?;
            let image = load_photo_image(host, &target.rel_path, max_side)?;
            let rendered = render_watermark_from_image(&image, &meta, &batch.watermark_opts);
            drop(image);
            let bytes = encode_image(
                &rendered,
                batch.watermark_opts.output_format,
                batch.watermark_opts.jpeg_quality,
            )
            .map_err(|e| e.to_string())?;
            drop(rendered);
            let stem = std::path::Path::new(&target.base_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("photo");
            let label = format!("{stem}_pitta");
            let rel_name = unique_batch_name(
                &mut batch.used_names,
                &label,
                batch.watermark_opts.output_format.extension(),
            );
            let payload = ExportFilePayload { rel_name, bytes };
            if estimated_payload_b64_bytes(&payload) > EXPORT_SINGLE_FILE_MAX_B64_BYTES {
                return Err(
                    "成片体积超过单帧传输上限（240 MiB Base64），请改用 JPEG 或调小长边尺寸"
                        .to_string(),
                );
            }
            Ok(payload)
        })();
        batch.processed += 1;

        match render_result {
            Ok(payload) => {
                let est = estimated_payload_b64_bytes(&payload);
                batch.succeeded_names.push(payload.rel_name.clone());
                if !files.is_empty() && current_b64.saturating_add(est) > budget {
                    batch.carryover = Some(payload);
                    batch.batch_index += 1;
                    let batch_index = batch.batch_index;
                    let processed = batch.processed.saturating_sub(1);
                    let total = batch.total;
                    {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.pending_export = Some(batch);
                    }
                    return Ok(ExportBatchOutcome::Chunked {
                        files,
                        batch_index,
                        processed,
                        total,
                    });
                }
                current_b64 = current_b64.saturating_add(est);
                files.push(payload);
                if current_b64 >= budget && !batch.remaining_targets.is_empty() {
                    batch.batch_index += 1;
                    let batch_index = batch.batch_index;
                    let processed = batch.processed;
                    let total = batch.total;
                    {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.pending_export = Some(batch);
                    }
                    return Ok(ExportBatchOutcome::Chunked {
                        files,
                        batch_index,
                        processed,
                        total,
                    });
                }
            }
            Err(err) => {
                batch.failed.push((target.rel_path.clone(), err));
            }
        }
    }

    let _ = host.call(
        "host.task.progress",
        json!({
            "task_id": EXPORT_JOB_ID,
            "current": batch.total as u64,
            "total": batch.total as u64,
            "message": "完成",
        }),
    );

    if batch.succeeded_names.is_empty() {
        let detail = batch
            .failed
            .first()
            .map(|(p, e)| format!("{p}: {e}"))
            .unwrap_or_else(|| "没有可导出的成片".to_string());
        return Err(detail);
    }

    Ok(ExportBatchOutcome::Completed {
        files,
        succeeded_names: batch.succeeded_names,
        failed: batch.failed,
    })
}

const PREVIEW_MAX_EDGE: u32 = 960;

fn run_preview<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    ctx: &Value,
) -> Result<(String, f32), String> {
    let (selection_cfg, wm_opts, col_opts, ctx_key) = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let ctx_key = {
            let key = library_ctx_key(ctx);
            if !key.is_empty() {
                key
            } else {
                guard
                    .library_cache
                    .as_ref()
                    .map(|c| c.ctx_key.clone())
                    .unwrap_or_default()
            }
        };
        (
            TargetSelectionConfig {
                mode: guard.mode,
                watermark_batch_selected: guard.watermark_batch_selected,
                collage_use_selected: guard.collage_use_selected,
                collage_max_photos: guard.collage.layout.max_photos(),
                selected_paths: guard.selected_paths.clone(),
            },
            guard.watermark.clone(),
            guard.collage.clone(),
            ctx_key,
        )
    };
    let library = fetch_library(host)?;
    let targets = pick_targets(&selection_cfg, &library)?;
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.library_cache = Some(LibraryCache {
            photos: library,
            fetched_at: Instant::now(),
            ctx_key,
        });
    }
    let image = match selection_cfg.mode {
        StudioMode::Watermark => {
            let target = &targets[0];
            let meta = load_photo_meta(host, &target.rel_path)?;
            let source = load_photo_image(host, &target.rel_path, 1024)?;
            let opts = WatermarkOptions {
                long_edge: Some(PREVIEW_MAX_EDGE),
                output_format: StudioOutputFormat::Png,
                ..wm_opts
            };
            let rendered = render_watermark_from_image(&source, &meta, &opts);
            drop(source);
            rendered
        }
        StudioMode::Collage => {
            let mut items = Vec::with_capacity(targets.len());
            for target in &targets {
                let meta = load_photo_meta(host, &target.rel_path)?;
                let source = load_photo_image(host, &target.rel_path, 1024)?;
                items.push((source, meta));
            }
            let opts = CollageOptions {
                canvas_width: PREVIEW_MAX_EDGE,
                output_format: StudioOutputFormat::Png,
                ..col_opts
            };
            let rendered = render_collage_from_images(&items, &opts).map_err(|e| e.to_string())?;
            drop(items);
            rendered
        }
    };
    let bytes = encode_image(&image, StudioOutputFormat::Png, 90).map_err(|e| e.to_string())?;
    let aspect = image.width().max(1) as f32 / image.height().max(1) as f32;
    Ok((BASE64.encode(bytes), aspect))
}

fn sanitize_stem(stem: &str) -> String {
    let mut clean: String = stem
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            _ => c,
        })
        .collect();
    clean = clean.trim_matches(|c| c == '.' || c == ' ').to_string();
    if clean.len() > 120 {
        let mut end = 120usize;
        while end > 0 && !clean.is_char_boundary(end) {
            end -= 1;
        }
        clean.truncate(end);
        clean = clean.trim_end_matches(|c| c == '.' || c == ' ').to_string();
    }
    if clean.is_empty() || clean == "." || clean == ".." {
        "pitta_studio".to_string()
    } else {
        clean
    }
}

fn unique_batch_name(used: &mut HashSet<String>, stem: &str, ext: &str) -> String {
    let base = sanitize_stem(stem);
    let key_of = |name: &str| name.to_lowercase();
    let first = format!("{base}.{ext}");
    if used.insert(key_of(&first)) {
        return first;
    }
    for n in 1..=9999 {
        let cand = format!("{base}_{n:03}.{ext}");
        if used.insert(key_of(&cand)) {
            return cand;
        }
    }
    let mut n = 10000u32;
    loop {
        let cand = format!("{base}_{n}.{ext}");
        if used.insert(key_of(&cand)) {
            return cand;
        }
        n += 1;
    }
}

fn as_str(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_unrecognized_species(name: &str) -> bool {
    matches!(name.trim(), "" | "<未识别>" | "未识别")
}

fn load_photo_meta<H: HostRpc>(host: &H, rel_path: &str) -> Result<StudioPhotoMeta, String> {
    let value = host.call("host.library.metadata", json!({ "rel_path": rel_path }))?;
    let primary_path = as_str(&value, "primary_path")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(rel_path));
    let species_cn = as_str(&value, "taxon_name")
        .filter(|s| !is_unrecognized_species(s))
        .or_else(|| {
            value
                .get("subjects")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
                .and_then(|s| as_str(s, "display_name"))
                .filter(|s| !is_unrecognized_species(s))
        });
    let species_latin = as_str(&value, "species_latin").or_else(|| {
        value
            .get("subjects")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|s| as_str(s, "latin_name"))
    });
    let mut protection_level: Option<ProtectionLevel> = None;
    let mut iucn_code: Option<String> = None;
    if species_cn.is_some() || species_latin.is_some() {
        let mut params = json!({});
        if let Some(cn) = &species_cn {
            params["cn_name"] = json!(cn);
        }
        if let Some(latin) = &species_latin {
            params["latin_name"] = json!(latin);
        }
        if let Ok(prot) = host.call("host.catalog.protection", params) {
            protection_level = as_str(&prot, "cn_level").and_then(|level| match level.as_str() {
                "class1" => Some(ProtectionLevel::Class1),
                "class2" => Some(ProtectionLevel::Class2),
                "sanyou" => Some(ProtectionLevel::SanYou),
                _ => None,
            });
            iucn_code = as_str(&prot, "iucn")
                .filter(|code| matches!(code.to_ascii_uppercase().as_str(), "CR" | "EN" | "VU"));
        }
    }
    let location = as_str(&value, "location")
        .or_else(|| as_str(&value, "location_name"))
        .or_else(|| {
            value
                .get("xmp")
                .and_then(|xmp| as_str(xmp, "location_name").or_else(|| as_str(xmp, "location")))
        });
    let is_lifer = value
        .get("is_lifer")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(StudioPhotoMeta {
        source_path: primary_path,
        camera_make: as_str(&value, "camera_make"),
        camera_model: as_str(&value, "camera_model"),
        lens: as_str(&value, "lens"),
        focal_length: as_str(&value, "focal_length"),
        f_number: as_str(&value, "f_number"),
        exposure_time: as_str(&value, "exposure_time"),
        iso: value
            .get("iso")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        species_cn,
        species_latin,
        protection_level,
        iucn_code,
        is_lifer,
        date_taken: as_str(&value, "date_taken"),
        location,
    })
}

fn decode_png_b64(
    mut value: Value,
    rel_path: &str,
    source: &str,
) -> Result<image::RgbImage, String> {
    let b64 = match value.get_mut("image_png_b64") {
        Some(Value::String(text)) => std::mem::take(text),
        _ => return Err(format!("{source}响应缺少 image_png_b64：{rel_path}")),
    };
    drop(value);
    let bytes = BASE64
        .decode(&b64)
        .map_err(|e| format!("{source} base64 解码失败 {rel_path}：{e}"))?;
    drop(b64);
    let img =
        image::load_from_memory(&bytes).map_err(|e| format!("{source}解码失败 {rel_path}：{e}"))?;
    drop(bytes);
    Ok(img.into_rgb8())
}

fn is_unsupported_method_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    err.contains("未支持的宿主服务方法")
        || err.contains("未知方法")
        || err.contains("不支持该方法")
        || lower.contains("method not found")
        || lower.contains("unknown method")
        || lower.contains("unsupported method")
        || lower.contains("-32601")
}

fn load_photo_image<H: HostRpc>(
    host: &H,
    rel_path: &str,
    max_side: u32,
) -> Result<image::RgbImage, String> {
    let requested = max_side.clamp(32, 7680);
    match host.call(
        "host.asset.render",
        json!({ "rel_path": rel_path, "max_side": requested }),
    ) {
        Ok(value) => decode_png_b64(value, rel_path, "原图渲染"),
        Err(render_err) if is_unsupported_method_error(&render_err) => {
            // 仅在旧宿主未实现 host.asset.render 时回退受 1024 上限约束的缩略图服务。
            let thumb_side = requested.min(1024);
            match host.call(
                "host.asset.thumbnail",
                json!({ "rel_path": rel_path, "max_side": thumb_side }),
            ) {
                Ok(value) => decode_png_b64(value, rel_path, "缩略图")
                    .map_err(|err| format!("{err}（原图渲染不可用：{render_err}）")),
                Err(err) => Err(format!(
                    "原图渲染不可用：{render_err}；缩略图回退失败：{err}"
                )),
            }
        }
        Err(render_err) => Err(format!("原图渲染失败（{rel_path}）：{render_err}")),
    }
}

/// 启动全双工并发 Socket JSON-RPC 服务循环（常驻进程插件入口）。
///
/// 由 `RpcConnection::serve_from_env` 负责握手、stdin EOF 看门狗与有界工作线程池分发，
/// 确保 `studio.export` / `studio.preview` 进行期间 `ui.render` / `ui.event` 永不被阻塞。
pub fn run() {
    let _dir = plugin_dir();
    let state = Arc::new(Mutex::new(PluginState::default()));
    let result = RpcConnection::serve_from_env(move |host, method, params| {
        handle_request(&host, &state, &method, &params)
    });
    if let Err(err) = result {
        eprintln!("photo-plugin-studio Socket 服务异常退出: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeHost {
        settings: Mutex<HashMap<String, Value>>,
        photos: Vec<Value>,
        metadata: HashMap<String, Value>,
        protection: HashMap<String, Value>,
        protect_calls: Mutex<usize>,
        library_calls: Mutex<usize>,
        render_calls: Mutex<Vec<u32>>,
        thumbnail_calls: Mutex<usize>,
        support_render: bool,
        render_fail_paths: HashMap<String, String>,
    }

    impl FakeHost {
        fn sample() -> Self {
            let mut metadata = HashMap::new();
            metadata.insert(
                "bird_a.jpg".to_string(),
                json!({
                    "primary_path": "/lib/bird_a.jpg",
                    "camera_make": "NIKON CORPORATION",
                    "camera_model": "NIKON Z 8",
                    "lens": "NIKKOR Z 600mm f/4",
                    "focal_length": "600",
                    "f_number": "4.0",
                    "exposure_time": "1/2000",
                    "iso": 800,
                    "taxon_name": "丹顶鹤",
                    "species_latin": "Grus japonensis",
                    "date_taken": "2026:04:12 07:35:18",
                }),
            );
            metadata.insert(
                "bird_b.jpg".to_string(),
                json!({
                    "primary_path": "/lib/bird_b.jpg",
                    "camera_model": "NIKON Z 8",
                    "taxon_name": "鸳鸯",
                    "species_latin": "Aix galericulata",
                    "date_taken": "2026-04-12T08:00:00",
                }),
            );
            let mut protection = HashMap::new();
            protection.insert(
                "丹顶鹤".to_string(),
                json!({ "cn_level": "class1", "iucn": "VU", "latin_name": "Grus japonensis" }),
            );
            protection.insert(
                "鸳鸯".to_string(),
                json!({ "cn_level": "class2", "iucn": "LC", "latin_name": "Aix galericulata" }),
            );
            Self {
                settings: Mutex::new(HashMap::new()),
                photos: vec![
                    json!({ "rel_path": "bird_a.jpg", "base_name": "bird_a.jpg", "is_image": true }),
                    json!({ "rel_path": "bird_b.jpg", "base_name": "bird_b.jpg", "is_image": true }),
                    json!({ "rel_path": "note.txt", "base_name": "note.txt", "is_image": false }),
                ],
                metadata,
                protection,
                protect_calls: Mutex::new(0),
                library_calls: Mutex::new(0),
                render_calls: Mutex::new(Vec::new()),
                thumbnail_calls: Mutex::new(0),
                support_render: true,
                render_fail_paths: HashMap::new(),
            }
        }

        fn sample_png_b64(w: u32, h: u32, r: u8) -> String {
            let img = image::RgbImage::from_fn(w, h, |x, y| {
                image::Rgb([
                    r,
                    ((x * 255) / w.max(1)) as u8,
                    ((y * 255) / h.max(1)) as u8,
                ])
            });
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            BASE64.encode(png)
        }
    }

    impl HostRpc for FakeHost {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    let val = self
                        .settings
                        .lock()
                        .unwrap()
                        .get(key)
                        .cloned()
                        .unwrap_or(Value::Null);
                    Ok(json!({ "value": val }))
                }
                "host.library.list" => {
                    *self.library_calls.lock().unwrap() += 1;
                    Ok(json!({ "photos": self.photos }))
                }
                "host.library.metadata" => {
                    let rel = params.get("rel_path").and_then(Value::as_str).unwrap_or("");
                    self.metadata
                        .get(rel)
                        .cloned()
                        .ok_or_else(|| format!("未找到元数据：{rel}"))
                }
                "host.asset.thumbnail" => {
                    *self.thumbnail_calls.lock().unwrap() += 1;
                    let max_side = params
                        .get("max_side")
                        .and_then(Value::as_u64)
                        .unwrap_or(256);
                    Ok(json!({
                        "image_png_b64": Self::sample_png_b64(max_side.min(320) as u32, (max_side.min(320) / 4 * 3) as u32, 40),
                        "width": max_side.min(320),
                        "height": max_side.min(320) / 4 * 3,
                    }))
                }
                "host.asset.render" => {
                    if !self.support_render {
                        return Err("未知方法: host.asset.render".to_string());
                    }
                    let rel = params.get("rel_path").and_then(Value::as_str).unwrap_or("");
                    if let Some(err) = self.render_fail_paths.get(rel) {
                        return Err(err.clone());
                    }
                    let max_side = params
                        .get("max_side")
                        .and_then(Value::as_u64)
                        .unwrap_or(256) as u32;
                    self.render_calls.lock().unwrap().push(max_side);
                    let w = max_side.min(320);
                    let h = (w / 4 * 3).max(1);
                    Ok(json!({
                        "image_png_b64": Self::sample_png_b64(w, h, 40),
                        "width": w,
                        "height": h,
                    }))
                }
                "host.catalog.protection" => {
                    *self.protect_calls.lock().unwrap() += 1;
                    let cn = params.get("cn_name").and_then(Value::as_str).unwrap_or("");
                    Ok(self.protection.get(cn).cloned().unwrap_or(json!({
                        "cn_level": null,
                        "iucn": null,
                        "latin_name": null,
                    })))
                }
                "host.task.progress" | "host.log.write" => Ok(Value::Null),
                other => Err(format!("未模拟宿主服务：{other}")),
            }
        }
    }

    fn dialog_ctx(selected: &[&str]) -> Value {
        json!({
            "selectedPaths": selected,
            "activeFolder": "/lib",
            "writableDir": true,
        })
    }

    fn parse_response(value: Value) -> UiResponse {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn test_initialize_and_action_opens_plugin_modal() {
        let host = FakeHost::sample();
        let state = Mutex::new(PluginState::default());
        let init = handle_request(&host, &state, "initialize", &json!({})).unwrap();
        assert_eq!(init["protocolVersion"], 2);
        assert_eq!(init["name"], PLUGIN_NAME);
        assert!(
            init["methods"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m == "background.run")
        );

        let resp = parse_response(
            handle_request(
                &host,
                &state,
                "ui.render",
                &json!({ "slotId": ACTION_ID, "ctx": dialog_ctx(&[]) }),
            )
            .unwrap(),
        );
        assert!(resp.tree.is_none());
        assert_eq!(
            resp.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: DIALOG_SLOT.to_string()
            }]
        );
    }

    #[test]
    fn test_dialog_render_contains_controls_and_events_update_state() {
        let host = FakeHost::sample();
        host.settings
            .lock()
            .unwrap()
            .insert("default_signature".to_string(), json!("Pitta 摄影"));
        let state = Mutex::new(PluginState::default());
        let resp = parse_response(
            handle_request(
                &host,
                &state,
                "ui.render",
                &json!({ "slotId": DIALOG_SLOT, "ctx": dialog_ctx(&["bird_a.jpg", "bird_b.jpg"]) }),
            )
            .unwrap(),
        );
        let text = serde_json::to_string(&resp.tree.unwrap()).unwrap();
        assert!(text.contains("wm.template"));
        assert!(text.contains("wm.show_species"));
        assert!(text.contains("studio.export"));
        assert!(text.contains("目标 2 张"));
        assert_eq!(state.lock().unwrap().watermark.custom_credit, "Pitta 摄影");

        // 切换模板、关闭字段、修改自定义注记
        let resp = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": dialog_ctx(&["bird_a.jpg"]),
                    "event": { "type": "select_changed", "id": "wm.template", "value": "darkroom_gallery" }
                }),
            )
            .unwrap(),
        );
        assert!(
            serde_json::to_string(&resp.tree.unwrap())
                .unwrap()
                .contains("darkroom_gallery")
        );
        let _ = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": dialog_ctx(&["bird_a.jpg"]),
                    "event": { "type": "toggle_changed", "id": "wm.show_lifer", "checked": false }
                }),
            )
            .unwrap(),
        );
        {
            let guard = state.lock().unwrap();
            assert_eq!(guard.watermark.template, WatermarkTemplate::DarkroomGallery);
            assert!(!guard.watermark.show_lifer);
        }

        // 切到拼图卡再点导出
        let _ = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": dialog_ctx(&["bird_a.jpg", "bird_b.jpg"]),
                    "event": { "type": "select_changed", "id": "mode", "value": "collage" }
                }),
            )
            .unwrap(),
        );
        let resp = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": dialog_ctx(&["bird_a.jpg", "bird_b.jpg"]),
                    "event": { "type": "click", "id": "studio.export" }
                }),
            )
            .unwrap(),
        );
        assert!(resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, cancellable: false, .. } if job_id == EXPORT_JOB_ID
        )));
        assert!(state.lock().unwrap().exporting);
    }

    #[test]
    fn test_background_watermark_exports_png_and_jpeg() {
        let host = FakeHost::sample();
        let state = Mutex::new(PluginState {
            mode: StudioMode::Watermark,
            watermark: WatermarkOptions {
                template: WatermarkTemplate::ClassicBottom,
                long_edge: Some(320),
                output_format: StudioOutputFormat::Png,
                ..WatermarkOptions::default()
            },
            ..PluginState::default()
        });
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": EXPORT_JOB_ID,
                "ctx": dialog_ctx(&["bird_a.jpg", "bird_b.jpg"]),
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(value).unwrap();
        let files = effects
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files.clone()),
                _ => None,
            })
            .expect("应包含 WriteExportFiles");
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].rel_name, "bird_a_pitta.png");
        assert_eq!(files[1].rel_name, "bird_b_pitta.png");
        let decoded = image::load_from_memory(&files[0].bytes).unwrap();
        assert!(decoded.width() <= 320);
        // 经典底栏模板会在照片下方追加底栏
        assert!(decoded.height() > 240);
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify {
                is_error: false,
                ..
            }
        )));
        assert!(*host.protect_calls.lock().unwrap() >= 2);
        let guard = state.lock().unwrap();
        assert!(!guard.exporting);
        assert!(guard.status.as_deref().unwrap_or("").contains("出图完成"));
    }

    #[test]
    fn test_background_collage_exports_one_card() {
        let host = FakeHost::sample();
        let state = Mutex::new(PluginState {
            mode: StudioMode::Collage,
            collage: CollageOptions {
                layout: CollageLayout::Grid2x2,
                header_title: "测试图鉴".to_string(),
                canvas_width: 640,
                output_format: StudioOutputFormat::Png,
                ..CollageOptions::default()
            },
            collage_use_selected: true,
            ..PluginState::default()
        });
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": EXPORT_JOB_ID,
                "ctx": dialog_ctx(&["bird_a.jpg", "bird_b.jpg"]),
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(value).unwrap();
        let files = effects
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files.clone()),
                _ => None,
            })
            .expect("应包含 WriteExportFiles");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel_name, "测试图鉴.png");
        let decoded = image::load_from_memory(&files[0].bytes).unwrap();
        assert_eq!(decoded.width(), 640);
        assert!(decoded.height() > 300);
    }

    #[test]
    fn test_unknown_job_returns_empty_effects() {
        let host = FakeHost::sample();
        let state = Mutex::new(PluginState::default());
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({ "jobId": "other", "ctx": dialog_ctx(&[]) }),
        )
        .unwrap();
        assert_eq!(value, json!([]));
    }

    #[test]
    fn test_export_state_without_photos_reports_error() {
        let mut host = FakeHost::sample();
        host.photos.clear();
        let state = Mutex::new(PluginState::default());
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": EXPORT_JOB_ID,
                "ctx": dialog_ctx(&[]),
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(value).unwrap();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, HostEffect::Notify { is_error: true, .. }))
        );
        assert!(
            state
                .lock()
                .unwrap()
                .status
                .as_deref()
                .unwrap_or("")
                .contains("出图失败")
        );
    }

    #[test]
    fn test_declarative_studio_templates_parse() {
        for raw in [
            include_str!("../../pitta.bundled.export-studio/templates/classic_bottom.json"),
            include_str!("../../pitta.bundled.export-studio/templates/minimal_polaroid.json"),
            include_str!("../../pitta.bundled.export-studio/templates/darkroom_gallery.json"),
            include_str!("../../pitta.bundled.export-studio/templates/corner_watermark.json"),
        ] {
            let decl: photo_plugin::StudioTemplateDecl = serde_json::from_str(raw).unwrap();
            assert!(!decl.id.is_empty());
            assert!(!decl.name.is_empty());
            assert!(decl.show_exif);
            assert!(decl.show_species);
        }
        let polaroid: photo_plugin::StudioTemplateDecl = serde_json::from_str(include_str!(
            "../../pitta.bundled.export-studio/templates/minimal_polaroid.json"
        ))
        .unwrap();
        assert!(polaroid.border_px >= 40);
    }

    #[test]
    fn test_plugin_manifest_valid_process_and_actions() {
        let text = include_str!("../../pitta.bundled.export-studio/plugin.toml");
        let manifest = photo_plugin::PluginManifest::from_toml_str(text).unwrap();
        assert_eq!(manifest.id, "pitta.bundled.export-studio");
        photo_plugin::validate_manifest_extensions(&manifest).unwrap();
        let process = manifest.process.as_ref().expect("应声明 [process]");
        assert_eq!(process.command, "bin/photo-plugin-studio");
        assert!(
            manifest
                .actions
                .iter()
                .any(|a| a.id == "studio.open" && a.command.as_deref() == Some("studio.open"))
        );
        assert!(
            manifest
                .permissions
                .contains(&photo_plugin::PluginPermission::FsExport)
        );
        assert!(
            manifest
                .permissions
                .contains(&photo_plugin::PluginPermission::PhotoRead)
        );
        assert!(!manifest.extensions.is_empty());
    }

    #[test]
    fn test_background_preview_generates_png_and_clears_on_option_change() {
        let host = FakeHost::sample();
        let state = Mutex::new(PluginState::default());
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": PREVIEW_JOB_ID,
                "ctx": dialog_ctx(&["bird_a.jpg"]),
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(value).unwrap();
        assert!(effects.is_empty());
        let (data, aspect) = state.lock().unwrap().preview.clone().expect("应生成预览图");
        assert!(!state.lock().unwrap().previewing);
        let bytes = BASE64.decode(data).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert!(decoded.width() <= PREVIEW_MAX_EDGE);
        assert!(aspect > 0.0);

        // 修改选项后预览失效，UI 树中不再输出 Image 节点
        let resp = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": dialog_ctx(&["bird_a.jpg"]),
                    "event": { "type": "toggle_changed", "id": "wm.show_species", "checked": false }
                }),
            )
            .unwrap(),
        );
        assert!(state.lock().unwrap().preview.is_none());
        assert!(
            !serde_json::to_string(&resp.tree.unwrap())
                .unwrap()
                .contains("base64_png")
        );
    }

    #[test]
    fn test_studio_templates_dynamic_load_symmetric_flags_and_border_footer_wiring() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path();
        std::fs::write(
            dir.join("classic_bottom.json"),
            r#"{"id":"classic_bottom","name":"自定义底栏","description":"x","borderPx":12,"showExif":false,"showSpecies":false,"footerTemplate":"{species} | {date}"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("field_card.json"),
            r#"{"id":"field_card","name":"野外手账卡","description":"custom","borderPx":48,"showExif":true,"showSpecies":true,"footerTemplate":"手账 {species} {location}"}"#,
        )
        .unwrap();
        std::fs::write(dir.join("ignored.json"), "not json").unwrap();
        let loaded = load_studio_templates_from(dir);
        assert_eq!(loaded.len(), 5, "应动态包含自定义模板而非硬编码 4 个");
        let classic = loaded.iter().find(|t| t.id == "classic_bottom").unwrap();
        assert_eq!(classic.name, "自定义底栏");
        assert!(!classic.show_exif);
        assert!(!classic.show_species);
        let custom = loaded.iter().find(|t| t.id == "field_card").unwrap();
        assert_eq!(custom.name, "野外手账卡");
        assert_eq!(custom.border_px, 48);
        assert_eq!(
            custom.footer_template.as_deref(),
            Some("手账 {species} {location}")
        );

        let mut state = PluginState {
            templates: Some(loaded),
            template_initialized: true,
            ..PluginState::default()
        };
        apply_template_flags(&mut state, "classic_bottom");
        assert!(!state.watermark.show_species);
        assert!(!state.watermark.show_latin);
        assert!(!state.watermark.show_exif_params);
        assert!(!state.watermark.show_camera_lens);
        assert!(!state.watermark.show_date_location);
        assert_eq!(state.watermark.border_px, Some(12));
        assert_eq!(
            state.watermark.footer_template.as_deref(),
            Some("{species} | {date}")
        );

        // 切回 showExif=true 的自定义模板：必须对称恢复所有 EXIF 开关、border_px 与 footer_template
        apply_template_flags(&mut state, "field_card");
        assert_eq!(state.selected_template_id, "field_card");
        assert!(state.watermark.show_species);
        assert!(state.watermark.show_latin);
        assert!(state.watermark.show_exif_params);
        assert!(state.watermark.show_camera_lens);
        assert!(state.watermark.show_date_location);
        assert_eq!(state.watermark.border_px, Some(48));
        assert_eq!(
            state.watermark.footer_template.as_deref(),
            Some("手账 {species} {location}")
        );

        // UI 下拉列表动态包含自定义模板
        let tree_json = serde_json::to_string(&render_tree(&state, &json!({}), 1)).unwrap();
        assert!(tree_json.contains("field_card"));
        assert!(tree_json.contains("野外手账卡"));

        // 目录缺失时全部回退内联定义
        let fallback = load_studio_templates_from(&tmp.path().join("missing"));
        assert_eq!(fallback.len(), 4);
        assert_eq!(fallback[0].name, "经典底栏");
    }

    #[test]
    fn test_ui_text_events_use_library_cache_instead_of_list_each_time() {
        let host = FakeHost::sample();
        let state = Mutex::new(PluginState::default());
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": dialog_ctx(&["bird_a.jpg"]) }),
        )
        .unwrap();
        assert_eq!(*host.library_calls.lock().unwrap(), 1);
        for idx in 0..5 {
            let _ = handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": dialog_ctx(&["bird_a.jpg"]),
                    "event": { "type": "text_changed", "id": "wm.custom_credit", "value": format!("作者{idx}") }
                }),
            )
            .unwrap();
        }
        assert_eq!(
            *host.library_calls.lock().unwrap(),
            1,
            "节流窗口内按键不应反复全量 list"
        );
    }

    #[test]
    fn test_export_uses_render_max_side_and_fallback_only_on_unsupported_method() {
        let mut host = FakeHost::sample();
        let state = Mutex::new(PluginState {
            mode: StudioMode::Watermark,
            watermark: WatermarkOptions {
                long_edge: None,
                output_format: StudioOutputFormat::Png,
                ..WatermarkOptions::default()
            },
            ..PluginState::default()
        });
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({ "jobId": EXPORT_JOB_ID, "ctx": dialog_ctx(&["bird_a.jpg"]) }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(value).unwrap();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, HostEffect::WriteExportFiles { .. }))
        );
        assert_eq!(*host.render_calls.lock().unwrap(), vec![7680]);
        assert_eq!(*host.thumbnail_calls.lock().unwrap(), 0);

        // 解码/IO 错误不得静默降级到低清缩略图
        host.render_fail_paths.insert(
            "bird_a.jpg".to_string(),
            "解码照片失败（bird_a.jpg）：文件损坏".to_string(),
        );
        let err = load_photo_image(&host, "bird_a.jpg", 2560).unwrap_err();
        assert!(err.contains("解码照片失败"));
        assert_eq!(
            *host.thumbnail_calls.lock().unwrap(),
            0,
            "解码/IO 错误不得回退 host.asset.thumbnail"
        );
        host.render_fail_paths.clear();

        // 旧宿主不支持 host.asset.render 时回退 thumbnail（上限 1024）
        host.support_render = false;
        let state = Mutex::new(PluginState {
            mode: StudioMode::Watermark,
            watermark: WatermarkOptions {
                long_edge: Some(1920),
                output_format: StudioOutputFormat::Png,
                ..WatermarkOptions::default()
            },
            ..PluginState::default()
        });
        let value = handle_request(
            &host,
            &state,
            "background.run",
            &json!({ "jobId": EXPORT_JOB_ID, "ctx": dialog_ctx(&["bird_a.jpg"]) }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(value).unwrap();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, HostEffect::WriteExportFiles { .. }))
        );
        assert_eq!(*host.thumbnail_calls.lock().unwrap(), 1);
        assert_eq!(*host.render_calls.lock().unwrap(), vec![7680]);
    }

    #[test]
    fn test_export_per_photo_error_resilience_and_chunked_write_export_files() {
        let mut host = FakeHost::sample();
        host.photos
            .push(json!({ "rel_path": "bad.jpg", "base_name": "bad.jpg", "is_image": true }));
        host.metadata.insert(
            "bad.jpg".to_string(),
            json!({ "primary_path": "/lib/bad.jpg", "taxon_name": "未识别" }),
        );
        host.render_fail_paths.insert(
            "bad.jpg".to_string(),
            "解码照片失败（bad.jpg）：损坏".to_string(),
        );

        let state = Mutex::new(PluginState {
            mode: StudioMode::Watermark,
            watermark: WatermarkOptions {
                long_edge: Some(320),
                output_format: StudioOutputFormat::Png,
                ..WatermarkOptions::default()
            },
            ..PluginState::default()
        });
        let ctx = dialog_ctx(&["bird_a.jpg", "bad.jpg", "bird_b.jpg"]);

        // 使用较小批次阈值（1 字节）验证单批拆分为多个 WriteExportFiles + StartBackgroundJob 续传，且 bad.jpg 不中断整批
        let batch1 = handle_export_batch(&host, &state, &ctx, 1).unwrap();
        let files1 = batch1
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files.clone()),
                _ => None,
            })
            .expect("第 1 批应写出成片");
        assert_eq!(files1.len(), 1);
        assert_eq!(files1[0].rel_name, "bird_a_pitta.png");
        assert!(batch1.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == EXPORT_JOB_ID
        )));
        assert!(state.lock().unwrap().exporting);

        // 第 2 批处理 bad.jpg（容错记录）+ bird_b.jpg（成功完成并汇总）
        let batch2 = handle_export_batch(&host, &state, &ctx, 1).unwrap();
        let files2 = batch2
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files.clone()),
                _ => None,
            })
            .expect("第 2 批应写出剩余成片");
        assert_eq!(files2.len(), 1);
        assert_eq!(files2[0].rel_name, "bird_b_pitta.png");
        assert!(batch2.iter().any(|e| matches!(
            e,
            HostEffect::Notify { is_error: false, message }
                if message.contains("成功 2 张") && message.contains("失败 1 张")
        )));
        assert!(!state.lock().unwrap().exporting);
    }

    #[test]
    fn test_path_matches_exact_normalized_rel_path_disambiguation() {
        assert!(path_matches("IMG_0001.JPG", "IMG_0001.JPG"));
        assert!(path_matches("sub/IMG_0001.JPG", "./sub\\IMG_0001.JPG"));
        assert!(
            !path_matches("IMG_0001.JPG", "sub/IMG_0001.JPG"),
            "同名文件位于不同子目录不得发生 ends_with 碰撞"
        );
        assert!(!path_matches("sub/IMG_0001.JPG", "IMG_0001.JPG"));
        assert!(!path_matches("a/sub/IMG_0001.JPG", "sub/IMG_0001.JPG"));
    }

    #[test]
    fn test_studio_reset_preview_guard_ctx_settings_reload_and_unrecognized_filter() {
        let mut host = FakeHost::sample();
        host.metadata.insert(
            "unrec.jpg".to_string(),
            json!({
                "primary_path": "/lib/unrec.jpg",
                "taxon_name": "未识别",
                "subjects": [{ "display_name": "<未识别>", "latin_name": "" }]
            }),
        );
        let meta = load_photo_meta(&host, "unrec.jpg").unwrap();
        assert!(meta.species_cn.is_none(), "应同时过滤 <未识别> 与 未识别");

        let state = Mutex::new(PluginState::default());
        let ctx1 = json!({
            "selectedPaths": ["bird_a.jpg"],
            "activeFolder": "/lib",
            "writableDir": true,
            "settings": { "default_signature": "初始署名" }
        });
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": ctx1 }),
        )
        .unwrap();
        assert_eq!(state.lock().unwrap().watermark.custom_credit, "初始署名");

        // 修改 ctx.settings 后自动热加载新默认署名
        let ctx2 = json!({
            "selectedPaths": ["bird_a.jpg"],
            "activeFolder": "/lib",
            "writableDir": true,
            "settings": { "default_signature": "新版署名" }
        });
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": ctx2 }),
        )
        .unwrap();
        assert_eq!(state.lock().unwrap().watermark.custom_credit, "新版署名");

        // 预览重入保护：首次点击触发后台预览，连续第二次点击被忽略
        let p1 = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": ctx2,
                    "event": { "type": "click", "id": "studio.preview" }
                }),
            )
            .unwrap(),
        );
        assert_eq!(p1.effects.len(), 1);
        assert!(state.lock().unwrap().previewing);

        let p2 = parse_response(
            handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": ctx2,
                    "event": { "type": "click", "id": "studio.preview" }
                }),
            )
            .unwrap(),
        );
        assert!(p2.effects.is_empty(), "预览进行中不得重复启动预览任务");

        // 模拟已有预览和手工覆盖署名后点击恢复默认：应清空 preview 并恢复 default_signature
        {
            let mut guard = state.lock().unwrap();
            guard.previewing = false;
            guard.preview = Some(("ZmFrZQ==".to_string(), 1.5));
            guard.watermark.custom_credit = "临时改写".to_string();
            guard.custom_credit_edited = true;
        }
        let _ = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "ctx": ctx2,
                "event": { "type": "click", "id": "studio.reset" }
            }),
        )
        .unwrap();
        let guard = state.lock().unwrap();
        assert!(guard.preview.is_none(), "studio.reset 必须清空 preview");
        assert_eq!(
            guard.watermark.custom_credit, "新版署名",
            "studio.reset 必须恢复最新 default_signature"
        );
    }

    #[test]
    fn test_unique_batch_name_case_insensitive_and_sanitize() {
        let mut used = HashSet::new();
        assert_eq!(unique_batch_name(&mut used, "Bird", "PNG"), "Bird.PNG");
        assert_eq!(unique_batch_name(&mut used, "bird", "png"), "bird_001.png");
        let clean = sanitize_stem(" ../evil\\name: ");
        assert!(!clean.contains('/'));
        assert!(!clean.contains('\\'));
        assert!(!clean.contains(':'));
        assert!(!clean.starts_with(".."));
        assert_eq!(sanitize_stem(".."), "pitta_studio");
    }

    #[test]
    fn test_duplex_concurrent_ui_render_does_not_block_behind_export_job() {
        use photo_plugin::transport::SocketListener;
        use std::sync::mpsc;

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();

        let state = Arc::new(Mutex::new(PluginState {
            mode: StudioMode::Watermark,
            watermark: WatermarkOptions {
                long_edge: Some(320),
                output_format: StudioOutputFormat::Png,
                ..WatermarkOptions::default()
            },
            ..PluginState::default()
        }));
        let srv_state = Arc::clone(&state);
        let srv_endpoint = endpoint.clone();
        let server_handle = std::thread::spawn(move || {
            let _ = RpcConnection::connect_and_serve(
                &srv_endpoint,
                None,
                move |host, method, params| handle_request(&host, &srv_state, &method, &params),
            );
        });

        let accept_deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            if let Some(s) = listener.accept().unwrap() {
                break s;
            }
            assert!(Instant::now() < accept_deadline, "等待插件连接超时");
            std::thread::sleep(Duration::from_millis(5));
        };
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let png_b64 = FakeHost::sample_png_b64(160, 120, 40);
        let host_conn = RpcConnection::new(stream, move |method, _params| match method.as_str() {
            "host.library.list" => Ok(json!({
                "photos": [{ "rel_path": "bird_a.jpg", "base_name": "bird_a.jpg", "is_image": true }]
            })),
            "host.library.metadata" => Ok(json!({
                "primary_path": "/lib/bird_a.jpg",
                "taxon_name": "丹顶鹤",
                "species_latin": "Grus japonensis"
            })),
            "host.catalog.protection" => Ok(json!({ "cn_level": "class1", "iucn": "VU" })),
            "host.asset.render" => {
                let _ = entered_tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5));
                Ok(json!({ "image_png_b64": png_b64, "width": 160, "height": 120 }))
            }
            "host.settings.get" => Ok(json!({ "value": null })),
            "host.task.progress" => Ok(Value::Null),
            other => Err(format!("未模拟方法: {other}")),
        })
        .unwrap();

        let bg_conn = Arc::clone(&host_conn);
        let bg_handle = std::thread::spawn(move || {
            bg_conn.request(
                "background.run",
                json!({
                    "jobId": EXPORT_JOB_ID,
                    "ctx": {
                        "activeFolder": "/lib",
                        "selectedPaths": ["bird_a.jpg"],
                        "writableDir": true,
                        "settings": {}
                    }
                }),
                Duration::from_secs(10),
            )
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("后台导出任务应已进入 host.asset.render");

        let start = Instant::now();
        let ui_resp = host_conn
            .request(
                "ui.render",
                json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": {
                        "activeFolder": "/lib",
                        "selectedPaths": ["bird_a.jpg"],
                        "writableDir": true,
                        "settings": {}
                    }
                }),
                Duration::from_secs(2),
            )
            .expect("后台导出阻塞期间 ui.render 必须并发完成");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "ui.render 不应被 studio.export 阻塞"
        );
        assert!(ui_resp["tree"].to_string().contains("studio.export"));

        let _ = release_tx.send(());
        let bg_result = bg_handle
            .join()
            .unwrap()
            .expect("background.run 应成功完成");
        let effects: Vec<HostEffect> = serde_json::from_value(bg_result).unwrap();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, HostEffect::WriteExportFiles { files } if files.len() == 1))
        );

        host_conn.close();
        server_handle.join().unwrap();
    }
}
