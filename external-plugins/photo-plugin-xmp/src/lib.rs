//! XMP 旁车导出与外部编辑器进程插件。
//!
//! 通过宿主 Socket 双向 JSON-RPC 2.0 通信；照片元数据来自 `host.library.metadata`，
//! 选项与外部编辑器路径统一以 `ctx.settings` / `host.settings` 为单一真源，旁车 `.xmp` 由插件进程直接读写。

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use photo_domain::{
    AdjustParams, BBox, CnLevel, ColorLabel, CropParams, Flag, Rating, Recognition,
    RecognitionFailureStage, RecognitionStatus, SubjectRecognition, SubjectSource, TaxonMatch,
};
use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ListItem, Spacing, TextStyle, Tone, UiEvent, UiNode,
    UiResponse,
};
use serde_json::{Value, json};

mod xmp;

use xmp::{
    MAX_OPEN_EDITOR_FILES, XmpBatchSummary, XmpExportItem, XmpExportOptions, XmpFileOutcome,
    export_xmp_for_item, open_in_external_editor,
};

/// Socket 进程插件协议版本（与宿主 `PROCESS_PROTOCOL_VERSION` 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-xmp";
const PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];
const ACTION_EXPORT: &str = "interop.export_xmp";
const ACTION_OPEN_EDITOR: &str = "interop.open_external_editor";
const DIALOG_SLOT: &str = "xmp.dialog";
const JOB_EXPORT: &str = "xmp.export";
const JOB_OPEN_EDITOR: &str = "xmp.open_editor";
const SETTING_INCLUDE_ADJ: &str = "include_adjustments";
const SETTING_INCLUDE_AI: &str = "include_ai_tags";
const SETTING_EDITOR: &str = "external_editor_path";

/// 单张照片的最近导出结果（供模态窗列表展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExportRecord {
    rel_path: String,
    outcome: &'static str,
    detail: String,
}

/// 插件进程内存状态。
#[derive(Debug, Clone)]
pub struct PluginState {
    include_adjustments: bool,
    include_ai_tags: bool,
    editor_path: String,
    editor_path_dirty: bool,
    last_synced_editor: String,
    last_ctx_settings: Option<Value>,
    busy: bool,
    summary: Option<String>,
    records: Vec<ExportRecord>,
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            include_adjustments: true,
            include_ai_tags: false,
            editor_path: String::new(),
            editor_path_dirty: false,
            last_synced_editor: String::new(),
            last_ctx_settings: None,
            busy: false,
            summary: None,
            records: Vec::new(),
        }
    }
}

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

fn setting_get<H: HostRpc>(host: &H, key: &str) -> Value {
    host.call("host.settings.get", json!({ "key": key }))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .unwrap_or(Value::Null)
}

fn setting_set<H: HostRpc>(host: &H, key: &str, value: Value) {
    let _ = host.call("host.settings.set", json!({ "key": key, "value": value }));
}

/// 同步插件设置：以 `ctx.settings` / `host.settings` 为单一真源，设置变更时自动热更新。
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
        let include_adjustments = map
            .get(SETTING_INCLUDE_ADJ)
            .and_then(Value::as_bool)
            .or_else(|| {
                fallback_host
                    .then(|| setting_get(host, SETTING_INCLUDE_ADJ).as_bool())
                    .flatten()
            })
            .unwrap_or(true);
        let include_ai_tags = map
            .get(SETTING_INCLUDE_AI)
            .and_then(Value::as_bool)
            .or_else(|| {
                fallback_host
                    .then(|| setting_get(host, SETTING_INCLUDE_AI).as_bool())
                    .flatten()
            })
            .unwrap_or(false);
        let editor_path = map
            .get(SETTING_EDITOR)
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                fallback_host
                    .then(|| {
                        setting_get(host, SETTING_EDITOR)
                            .as_str()
                            .map(str::to_string)
                    })
                    .flatten()
            })
            .unwrap_or_default();
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.include_adjustments = include_adjustments;
        guard.include_ai_tags = include_ai_tags;
        guard.editor_path = editor_path.clone();
        guard.last_synced_editor = editor_path;
        guard.editor_path_dirty = false;
        guard.last_ctx_settings = Some(settings_val.clone());
        return;
    }

    // 未携带 ctx.settings（如独立单测或旧宿主）时，直接从 host.settings 读取（绝不由 host.storage 覆盖）。
    let adj = setting_get(host, SETTING_INCLUDE_ADJ)
        .as_bool()
        .unwrap_or(true);
    let ai = setting_get(host, SETTING_INCLUDE_AI)
        .as_bool()
        .unwrap_or(false);
    let editor = setting_get(host, SETTING_EDITOR)
        .as_str()
        .unwrap_or("")
        .to_string();
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.include_adjustments = adj;
    guard.include_ai_tags = ai;
    if !guard.editor_path_dirty || editor != guard.last_synced_editor {
        guard.editor_path = editor.clone();
        guard.last_synced_editor = editor;
        guard.editor_path_dirty = false;
    }
}

fn save_options<H: HostRpc>(host: &H, include_adjustments: bool, include_ai_tags: bool) {
    setting_set(host, SETTING_INCLUDE_ADJ, json!(include_adjustments));
    setting_set(host, SETTING_INCLUDE_AI, json!(include_ai_tags));
}

fn save_editor_path<H: HostRpc>(host: &H, editor_path: &str) {
    setting_set(host, SETTING_EDITOR, json!(editor_path.trim()));
}

fn ctx_is_readonly(ctx: &Value) -> bool {
    ctx.get("writableDir")
        .or_else(|| ctx.get("writable_dir"))
        .and_then(Value::as_bool)
        == Some(false)
}

fn notify_effect(message: &str, is_error: bool) -> HostEffect {
    HostEffect::Notify {
        message: message.to_string(),
        is_error,
    }
}

fn start_job_effect(job_id: &str, label: &str) -> HostEffect {
    HostEffect::StartBackgroundJob {
        job_id: job_id.to_string(),
        label: label.to_string(),
        progress: None,
        cancellable: false,
    }
}

// ============================================================================
// 元数据契约解析（host.library.metadata）
// ============================================================================

fn value_str<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            return text;
        }
    }
    ""
}

fn parse_rating(meta: &Value) -> Rating {
    match meta.get("rating").and_then(Value::as_u64).unwrap_or(0) {
        1 => Rating::One,
        2 => Rating::Two,
        3 => Rating::Three,
        4 => Rating::Four,
        5 => Rating::Five,
        _ => Rating::None,
    }
}

fn parse_flag(meta: &Value) -> Option<Flag> {
    let flag = value_str(meta, &["flag"]).trim().to_ascii_lowercase();
    match flag.as_str() {
        "pick" => Some(Flag::Pick),
        "reject" => Some(Flag::Reject),
        _ => None,
    }
}

fn parse_color_label(meta: &Value) -> ColorLabel {
    let label = value_str(meta, &["color_label", "colorLabel"])
        .trim()
        .to_ascii_lowercase();
    match label.as_str() {
        "red" => ColorLabel::Red,
        "yellow" => ColorLabel::Yellow,
        "green" => ColorLabel::Green,
        "blue" => ColorLabel::Blue,
        "purple" => ColorLabel::Purple,
        _ => ColorLabel::None,
    }
}

fn parse_string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn number_f32(value: &Value, keys: &[&str], default: f32) -> f32 {
    for key in keys {
        if let Some(n) = value.get(*key).and_then(Value::as_f64) {
            return n as f32;
        }
    }
    default
}

fn number_i32(value: &Value, keys: &[&str], default: i32) -> i32 {
    for key in keys {
        if let Some(n) = value.get(*key).and_then(Value::as_f64) {
            return n.round() as i32;
        }
    }
    default
}

fn parse_crop(value: &Value) -> CropParams {
    let default = CropParams::default();
    CropParams {
        left: number_f32(value, &["left"], default.left),
        top: number_f32(value, &["top"], default.top),
        right: number_f32(value, &["right"], default.right),
        bottom: number_f32(value, &["bottom"], default.bottom),
        angle: number_f32(value, &["angle"], default.angle),
        quarter_turns: number_f32(
            value,
            &["quarterTurns", "quarter_turns"],
            default.quarter_turns as f32,
        ) as u8,
        flip_h: value
            .get("flipH")
            .or_else(|| value.get("flip_h"))
            .and_then(Value::as_bool)
            .unwrap_or(default.flip_h),
        flip_v: value
            .get("flipV")
            .or_else(|| value.get("flip_v"))
            .and_then(Value::as_bool)
            .unwrap_or(default.flip_v),
        aspect_locked: value
            .get("aspectLocked")
            .or_else(|| value.get("aspect_locked"))
            .and_then(Value::as_bool)
            .unwrap_or(default.aspect_locked),
        aspect_ratio: value
            .get("aspectRatio")
            .or_else(|| value.get("aspect_ratio"))
            .and_then(Value::as_f64)
            .map(|v| v as f32),
    }
}

fn parse_adjustments(meta: &Value) -> Option<AdjustParams> {
    let adjustments_value = meta.get("adjustments");
    let parsed = adjustments_value.filter(|v| v.is_object()).map(|v| {
        let mut crop = v.get("crop").filter(|c| c.is_object()).map(parse_crop);
        if crop.is_none() {
            crop = meta.get("crop").filter(|c| c.is_object()).map(parse_crop);
        }
        AdjustParams {
            exposure: number_f32(v, &["exposure"], 0.0),
            contrast: number_i32(v, &["contrast"], 0),
            saturation: number_i32(v, &["saturation"], 0),
            shadows: number_i32(v, &["shadows"], 0),
            highlights: number_i32(v, &["highlights"], 0),
            temperature: number_i32(v, &["temperature"], 0),
            tint: number_i32(v, &["tint"], 0),
            crop: crop.unwrap_or_default(),
        }
    });
    if parsed.is_some() {
        return parsed;
    }
    meta.get("crop")
        .filter(|v| v.is_object())
        .map(|v| AdjustParams {
            crop: parse_crop(v),
            ..AdjustParams::default()
        })
}

fn is_unrecognized_taxon_label(name: &str) -> bool {
    matches!(name.trim(), "" | "<未识别>" | "未识别")
}

fn recognition_from_metadata(meta: &Value) -> Option<Recognition> {
    let mut subjects: Vec<SubjectRecognition> = Vec::new();
    if let Some(items) = meta.get("subjects").and_then(Value::as_array) {
        for item in items {
            let display = value_str(item, &["display_name", "displayName"]).trim();
            let latin = value_str(item, &["latin_name", "latinName"]).trim();
            if is_unrecognized_taxon_label(display) && latin.is_empty() {
                continue;
            }
            let cn = if is_unrecognized_taxon_label(display) || display == latin {
                String::new()
            } else {
                display.to_string()
            };
            let cn_level = if cn.is_empty() {
                CnLevel::Missing
            } else {
                CnLevel::Species
            };
            let ranks = parse_string_list(item.get("ranks"));
            let taxon_id = item
                .get("taxon_id")
                .or_else(|| item.get("taxonId"))
                .and_then(Value::as_i64);
            subjects.push(SubjectRecognition {
                index: subjects.len() as u32,
                bbox: BBox::full(),
                taxon: Some(TaxonMatch {
                    taxon_id,
                    cn_name: cn,
                    latin_name: latin.to_string(),
                    cn_level,
                    ranks,
                }),
                class_index: None,
                confidence: None,
                candidates: Vec::new(),
                failure: RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            });
        }
    }
    if subjects.is_empty() {
        let raw_name = value_str(meta, &["taxon_name", "taxonName"]).trim();
        let latin = value_str(meta, &["species_latin", "speciesLatin"]).trim();
        let display = if is_unrecognized_taxon_label(raw_name) {
            ""
        } else {
            raw_name
        };
        if !display.is_empty() || !latin.is_empty() {
            let cn = if display == latin {
                String::new()
            } else {
                display.to_string()
            };
            let cn_level = if cn.is_empty() {
                CnLevel::Missing
            } else {
                CnLevel::Species
            };
            let ranks = parse_string_list(
                meta.get("ranks")
                    .or_else(|| meta.get("taxon_ranks"))
                    .or_else(|| meta.get("taxonRanks")),
            );
            let taxon_id = meta
                .get("taxon_id")
                .or_else(|| meta.get("taxonId"))
                .and_then(Value::as_i64);
            subjects.push(SubjectRecognition {
                index: 0,
                bbox: BBox::full(),
                taxon: Some(TaxonMatch {
                    taxon_id,
                    cn_name: cn,
                    latin_name: latin.to_string(),
                    cn_level,
                    ranks,
                }),
                class_index: None,
                confidence: None,
                candidates: Vec::new(),
                failure: RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            });
        }
    }
    if subjects.is_empty() {
        return None;
    }
    let primary_taxon = subjects.first().and_then(|s| s.taxon.clone());
    Some(Recognition {
        status: RecognitionStatus::Confirmed,
        taxon: primary_taxon,
        subjects,
        ..Default::default()
    })
}

fn item_from_metadata(rel_path: &str, meta: &Value, folder: Option<&str>) -> XmpExportItem {
    let primary = value_str(meta, &["primary_path", "primaryPath"]).trim();
    let photo_path = if !primary.is_empty() {
        let path = PathBuf::from(primary);
        if path.is_absolute() {
            path
        } else if let Some(folder) = folder {
            PathBuf::from(folder).join(path)
        } else {
            path
        }
    } else if let Some(folder) = folder {
        PathBuf::from(folder).join(rel_path)
    } else {
        PathBuf::from(rel_path)
    };
    XmpExportItem {
        photo_path,
        rating: parse_rating(meta),
        color_label: parse_color_label(meta),
        flag: parse_flag(meta),
        keywords: parse_string_list(meta.get("keywords")),
        auto_tags: parse_string_list(meta.get("tags").or_else(|| meta.get("auto_tags"))),
        recognition: recognition_from_metadata(meta),
        adjustments: parse_adjustments(meta),
    }
}

// ============================================================================
// 上下文路径与摘要文案
// ============================================================================

fn ctx_str<'a>(ctx: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(value) = ctx.get(*key).and_then(Value::as_str) {
            return Some(value);
        }
    }
    None
}

fn ctx_selected_paths(ctx: &Value) -> Vec<String> {
    ctx.get("selectedPaths")
        .or_else(|| ctx.get("selected_paths"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn normalize_rel_path(raw: &str, folder: Option<&str>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        if let Some(folder) = folder
            && let Ok(rel) = path.strip_prefix(Path::new(folder))
        {
            return rel.to_string_lossy().replace('\\', "/");
        }
        if let Some(name) = path.file_name() {
            return name.to_string_lossy().to_string();
        }
    }
    trimmed.replace('\\', "/")
}

fn collect_export_targets<H: HostRpc>(
    host: &H,
    ctx: &Value,
) -> Result<(Option<String>, Vec<String>), String> {
    let folder = ctx_str(ctx, &["activeFolder", "active_folder"]).map(str::to_string);
    let mut rels: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in ctx_selected_paths(ctx) {
        let rel = normalize_rel_path(&raw, folder.as_deref());
        if !rel.is_empty() && seen.insert(rel.clone()) {
            rels.push(rel);
        }
    }
    if !rels.is_empty() {
        return Ok((folder, rels));
    }
    let list = host.call("host.library.list", json!({}))?;
    let list_folder = list
        .get("folder")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(folder);
    if let Some(photos) = list.get("photos").and_then(Value::as_array) {
        for photo in photos {
            if photo.get("is_image").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let rel = value_str(photo, &["rel_path", "relPath"]);
            if rel.is_empty() {
                continue;
            }
            let rel = rel.to_string();
            if seen.insert(rel.clone()) {
                rels.push(rel);
            }
        }
    }
    Ok((list_folder, rels))
}

fn validate_editor_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("非法照片相对路径：路径为空".to_string());
    }
    if trimmed.contains('\0') {
        return Err(format!("非法照片相对路径（包含空字节）：{raw}"));
    }
    let bytes = trimmed.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || has_drive_prefix
        || Path::new(trimmed).is_absolute()
    {
        return Err(format!("非法照片相对路径（不允许绝对路径）：{raw}"));
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(format!("非法照片相对路径（不允许包含 ..）：{raw}"));
    }
    let normalized = trimmed.replace('\\', "/");
    let path = Path::new(&normalized);
    let mut clean_parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean_parts.push(part.to_string_lossy().to_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("非法照片相对路径：{raw}"));
            }
        }
    }
    if clean_parts.is_empty() {
        return Err(format!("非法照片相对路径：{raw}"));
    }
    Ok(clean_parts.join("/"))
}

fn collect_open_editor_paths<H: HostRpc>(host: &H, ctx: &Value) -> Result<Vec<PathBuf>, String> {
    let folder = ctx_str(ctx, &["activeFolder", "active_folder"]).map(str::to_string);
    let mut raw_paths = ctx_selected_paths(ctx);
    if raw_paths.is_empty() {
        if let Some(photo) = ctx.get("activePhoto") {
            let rel = value_str(photo, &["relPath", "rel_path"]);
            if !rel.trim().is_empty() {
                raw_paths.push(rel.to_string());
            }
        }
    }
    if raw_paths.is_empty() {
        return Err("请先选择要在外部编辑器中打开的照片".to_string());
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for raw in raw_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rel = validate_editor_rel_path(trimmed)?;
        let mut path = if let Some(folder) = folder.as_deref() {
            PathBuf::from(folder).join(&rel)
        } else {
            PathBuf::from(&rel)
        };
        if !path.is_file() {
            if let Ok(meta) = host.call("host.library.metadata", json!({ "rel_path": rel })) {
                let primary = value_str(&meta, &["primary_path", "primaryPath"]).trim();
                if !primary.is_empty() {
                    let cand = PathBuf::from(primary);
                    if cand.is_file() {
                        path = cand;
                    }
                }
            }
        }
        if seen.insert(path.clone()) {
            if paths.len() >= MAX_OPEN_EDITOR_FILES {
                return Err(format!(
                    "一次最多在外部编辑器中打开 {MAX_OPEN_EDITOR_FILES} 张照片，请缩小选择范围"
                ));
            }
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Err("请先选择要在外部编辑器中打开的照片".to_string());
    }
    Ok(paths)
}

fn short_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn editor_display_name(configured_editor: Option<&str>) -> String {
    let Some(raw) = configured_editor.map(str::trim).filter(|s| !s.is_empty()) else {
        return "系统默认应用".to_string();
    };
    let unquoted = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(raw)
        .trim();
    if unquoted.is_empty() {
        return "系统默认应用".to_string();
    }
    let normalized = unquoted.replace('\\', "/");
    let base = normalized
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(&normalized);
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .or_else(|| base.strip_suffix(".app"))
        .or_else(|| base.strip_suffix(".APP"))
        .unwrap_or(base);
    if stem.is_empty() {
        unquoted.to_string()
    } else {
        stem.to_string()
    }
}

fn format_xmp_single_summary(outcome: &XmpFileOutcome, had_metadata: bool) -> String {
    match outcome {
        XmpFileOutcome::Written(path) => {
            format!("已导出 XMP 旁车：{}", short_file_name(path))
        }
        XmpFileOutcome::Updated(path) => {
            format!("已更新 XMP 旁车：{}", short_file_name(path))
        }
        XmpFileOutcome::Skipped(path) => {
            if !had_metadata {
                "跳过 XMP 导出：当前照片暂无评分、旗标、色标、物种或调整参数".to_string()
            } else {
                format!("XMP 旁车已是最新，无需更新：{}", short_file_name(path))
            }
        }
    }
}

fn format_xmp_batch_summary(summary: &XmpBatchSummary) -> String {
    if summary.total() == 0 {
        return "没有可导出 XMP 旁车的照片".to_string();
    }
    if summary.written == 0 && summary.updated == 0 && summary.failed == 0 {
        return format!("XMP 旁车导出完成：共 {} 张均无需更新", summary.skipped);
    }
    let mut parts: Vec<String> = Vec::new();
    if summary.written > 0 {
        parts.push(format!("新建 {}", summary.written));
    }
    if summary.updated > 0 {
        parts.push(format!("更新 {}", summary.updated));
    }
    if summary.skipped > 0 {
        parts.push(format!("跳过 {}", summary.skipped));
    }
    if summary.failed > 0 {
        let detail = summary
            .errors
            .first()
            .map(|(_, err)| format!("（{err}）"))
            .unwrap_or_default();
        parts.push(format!("失败 {}{detail}", summary.failed));
    }
    format!("XMP 旁车导出完成：{}", parts.join("，"))
}

// ============================================================================
// UI 渲染与事件
// ============================================================================

fn record_badge(outcome: &str) -> &'static str {
    match outcome {
        "written" => "新建",
        "updated" => "更新",
        "skipped" => "跳过",
        "failed" => "失败",
        _ => "结果",
    }
}

fn render_dialog(state: &PluginState, readonly: bool) -> UiNode {
    let editor_label = if state.editor_path.trim().is_empty() {
        "系统默认应用".to_string()
    } else {
        editor_display_name(Some(state.editor_path.as_str()))
    };
    let items: Vec<ListItem> = state
        .records
        .iter()
        .enumerate()
        .map(|(index, record)| ListItem {
            id: format!("xmp.result.{index}"),
            title: record.rel_path.clone(),
            subtitle: Some(record.detail.clone()),
            badge: Some(record_badge(record.outcome).to_string()),
            action_id: None,
        })
        .collect();
    let result_text = if let Some(summary) = &state.summary {
        summary.clone()
    } else if state.busy {
        "正在导出 XMP 旁车…".to_string()
    } else {
        "尚未执行".to_string()
    };
    UiNode::VStack {
        gap: Spacing::Md,
        children: vec![
            UiNode::Section {
                title: "导出选项".to_string(),
                collapsible: false,
                children: vec![
                    UiNode::Toggle {
                        id: "xmp.include_adjustments".to_string(),
                        label: "写入 crs 调色参数".to_string(),
                        checked: state.include_adjustments,
                    },
                    UiNode::Toggle {
                        id: "xmp.include_ai_tags".to_string(),
                        label: "写入 AI 自动标签".to_string(),
                        checked: state.include_ai_tags,
                    },
                ],
            },
            UiNode::Section {
                title: "外部编辑器".to_string(),
                collapsible: false,
                children: vec![
                    UiNode::KeyValue {
                        label: "当前编辑器".to_string(),
                        value: editor_label,
                        mono: false,
                    },
                    UiNode::TextInput {
                        id: "xmp.editor_path".to_string(),
                        placeholder: "可执行文件路径，留空使用系统默认应用".to_string(),
                        value: state.editor_path.clone(),
                        secret: false,
                    },
                    UiNode::HStack {
                        gap: Spacing::Sm,
                        align: Align::Start,
                        children: vec![
                            UiNode::Button {
                                id: "xmp.save_editor".to_string(),
                                label: "保存路径".to_string(),
                                variant: ButtonVariant::Secondary,
                                disabled: false,
                            },
                            UiNode::Button {
                                id: "xmp.open_editor".to_string(),
                                label: "在外部编辑器中打开".to_string(),
                                variant: ButtonVariant::Secondary,
                                disabled: false,
                            },
                        ],
                    },
                ],
            },
            UiNode::Section {
                title: "最近结果".to_string(),
                collapsible: false,
                children: vec![
                    UiNode::Text {
                        value: result_text,
                        style: TextStyle::Body,
                        tone: Tone::Primary,
                    },
                    UiNode::List {
                        items,
                        empty_text: "暂无记录".to_string(),
                    },
                ],
            },
            UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Start,
                children: vec![
                    UiNode::Button {
                        id: "xmp.export.start".to_string(),
                        label: "导出 XMP 旁车".to_string(),
                        variant: ButtonVariant::Primary,
                        disabled: state.busy || readonly,
                    },
                    UiNode::Button {
                        id: "xmp.close".to_string(),
                        label: "关闭".to_string(),
                        variant: ButtonVariant::Ghost,
                        disabled: false,
                    },
                ],
            },
        ],
    }
}

fn action_response<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    ctx: &Value,
) -> UiResponse {
    if slot == ACTION_EXPORT {
        sync_settings(host, state, ctx);
        if ctx_is_readonly(ctx) {
            let message = "当前目录为只读目录，无法导出 XMP 旁车".to_string();
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.busy = false;
            guard.summary = Some(message.clone());
            return UiResponse {
                tree: None,
                effects: vec![notify_effect(&message, true)],
            };
        }
        {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.busy = true;
            guard.summary = None;
            guard.records.clear();
        }
        return UiResponse {
            tree: None,
            effects: vec![
                HostEffect::OpenDialog {
                    dialog_id: DIALOG_SLOT.to_string(),
                },
                start_job_effect(JOB_EXPORT, "导出 XMP 旁车"),
            ],
        };
    }
    if slot == ACTION_OPEN_EDITOR {
        return UiResponse {
            tree: None,
            effects: vec![start_job_effect(JOB_OPEN_EDITOR, "在外部编辑器中打开")],
        };
    }
    UiResponse::default()
}

fn saved_editor_message(editor_path: &str) -> String {
    if editor_path.trim().is_empty() {
        "已清空外部编辑器路径，将使用系统默认应用".to_string()
    } else {
        format!(
            "已保存外部编辑器路径：{}",
            editor_display_name(Some(editor_path))
        )
    }
}

fn render_slot<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_EXPORT || slot == ACTION_OPEN_EDITOR {
        return Ok(action_response(host, state, slot, ctx));
    }
    sync_settings(host, state, ctx);
    let readonly = ctx_is_readonly(ctx);
    let tree = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        render_dialog(&guard, readonly)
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
    if slot == ACTION_EXPORT || slot == ACTION_OPEN_EDITOR {
        return Ok(action_response(host, state, slot, ctx));
    }
    sync_settings(host, state, ctx);
    let readonly = ctx_is_readonly(ctx);
    match event {
        UiEvent::Click { id } => match id.as_str() {
            "xmp.export.start" => {
                if readonly {
                    let message = "当前目录为只读目录，无法导出 XMP 旁车".to_string();
                    let tree = {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.busy = false;
                        guard.summary = Some(message.clone());
                        render_dialog(&guard, readonly)
                    };
                    return Ok(UiResponse {
                        tree: Some(tree),
                        effects: vec![notify_effect(&message, true)],
                    });
                }
                let tree = {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.busy = true;
                    guard.summary = None;
                    guard.records.clear();
                    render_dialog(&guard, readonly)
                };
                Ok(UiResponse {
                    tree: Some(tree),
                    effects: vec![start_job_effect(JOB_EXPORT, "导出 XMP 旁车")],
                })
            }
            "xmp.open_editor" => {
                let tree = {
                    let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    render_dialog(&guard, readonly)
                };
                Ok(UiResponse {
                    tree: Some(tree),
                    effects: vec![start_job_effect(JOB_OPEN_EDITOR, "在外部编辑器中打开")],
                })
            }
            "xmp.save_editor" => {
                let (editor_path, tree) = {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    let trimmed = guard.editor_path.trim().to_string();
                    guard.last_synced_editor = trimmed.clone();
                    guard.editor_path_dirty = false;
                    let tree = render_dialog(&guard, readonly);
                    (trimmed, tree)
                };
                save_editor_path(host, &editor_path);
                let message = saved_editor_message(&editor_path);
                Ok(UiResponse {
                    tree: Some(tree),
                    effects: vec![notify_effect(&message, false)],
                })
            }
            "xmp.close" => Ok(UiResponse {
                tree: None,
                effects: vec![HostEffect::CloseDialog],
            }),
            _ => {
                let tree = {
                    let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    render_dialog(&guard, readonly)
                };
                Ok(UiResponse {
                    tree: Some(tree),
                    effects: Vec::new(),
                })
            }
        },
        UiEvent::ToggleChanged { id, checked } => {
            let (include_adjustments, include_ai_tags, tree) = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                match id.as_str() {
                    "xmp.include_adjustments" => guard.include_adjustments = checked,
                    "xmp.include_ai_tags" => guard.include_ai_tags = checked,
                    _ => {}
                }
                let tree = render_dialog(&guard, readonly);
                (guard.include_adjustments, guard.include_ai_tags, tree)
            };
            save_options(host, include_adjustments, include_ai_tags);
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
        UiEvent::TextChanged { id, value } => {
            let tree = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                if id == "xmp.editor_path" {
                    guard.editor_path = value;
                    guard.editor_path_dirty = true;
                }
                render_dialog(&guard, readonly)
            };
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
        UiEvent::TextSubmitted { id, value } => {
            if id == "xmp.editor_path" {
                let (editor_path, tree) = {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.editor_path = value;
                    let trimmed = guard.editor_path.trim().to_string();
                    guard.last_synced_editor = trimmed.clone();
                    guard.editor_path_dirty = false;
                    let tree = render_dialog(&guard, readonly);
                    (trimmed, tree)
                };
                save_editor_path(host, &editor_path);
                let message = saved_editor_message(&editor_path);
                return Ok(UiResponse {
                    tree: Some(tree),
                    effects: vec![notify_effect(&message, false)],
                });
            }
            let tree = {
                let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                render_dialog(&guard, readonly)
            };
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
        _ => {
            let tree = {
                let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                render_dialog(&guard, readonly)
            };
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
    }
}

// ============================================================================
// 后台任务
// ============================================================================

fn handle_export_job<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    ctx: &Value,
) -> Result<Value, String> {
    sync_settings(host, state, ctx);
    let mut effects: Vec<HostEffect> = Vec::new();
    if ctx_is_readonly(ctx) {
        let message = "当前目录为只读目录，无法导出 XMP 旁车".to_string();
        {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.busy = false;
            guard.summary = Some(message.clone());
        }
        effects.push(notify_effect(&message, true));
        return serde_json::to_value(effects).map_err(|e| e.to_string());
    }
    let options = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        XmpExportOptions {
            include_adjustments: guard.include_adjustments,
            include_ai_tags: guard.include_ai_tags,
        }
    };
    let (folder, rels) = match collect_export_targets(host, ctx) {
        Ok(targets) => targets,
        Err(err) => {
            let message = format!("导出 XMP 旁车失败：{err}");
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.busy = false;
                guard.summary = Some(message.clone());
            }
            effects.push(notify_effect(&message, true));
            return serde_json::to_value(effects).map_err(|e| e.to_string());
        }
    };
    if rels.is_empty() {
        let message = "没有可导出 XMP 旁车的照片".to_string();
        {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.busy = false;
            guard.summary = Some(message.clone());
        }
        effects.push(notify_effect(&message, true));
        return serde_json::to_value(effects).map_err(|e| e.to_string());
    }
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.busy = true;
        guard.records.clear();
        guard.summary = None;
    }
    let total = rels.len();
    let mut summary = XmpBatchSummary::default();
    let mut single: Option<(XmpFileOutcome, bool)> = None;
    for (index, rel) in rels.iter().enumerate() {
        let metadata = match host.call("host.library.metadata", json!({ "rel_path": rel })) {
            Ok(value) => Some(value),
            Err(err) => {
                summary.failed += 1;
                let message = format!("读取照片元数据失败：{err}");
                summary.errors.push((PathBuf::from(rel), message.clone()));
                {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.records.push(ExportRecord {
                        rel_path: rel.clone(),
                        outcome: "failed",
                        detail: message,
                    });
                }
                single = None;
                None
            }
        };
        if let Some(metadata) = metadata {
            let item = item_from_metadata(rel, &metadata, folder.as_deref());
            let had_metadata = item.has_exportable_metadata(options);
            match export_xmp_for_item(&item, options) {
                Ok(outcome) => {
                    let (kind, detail_path) = match &outcome {
                        XmpFileOutcome::Written(path) => {
                            summary.written += 1;
                            ("written", path.clone())
                        }
                        XmpFileOutcome::Updated(path) => {
                            summary.updated += 1;
                            ("updated", path.clone())
                        }
                        XmpFileOutcome::Skipped(path) => {
                            summary.skipped += 1;
                            ("skipped", path.clone())
                        }
                    };
                    {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.records.push(ExportRecord {
                            rel_path: rel.clone(),
                            outcome: kind,
                            detail: short_file_name(&detail_path),
                        });
                    }
                    single = Some((outcome, had_metadata));
                }
                Err(err) => {
                    summary.failed += 1;
                    let message = err.to_string();
                    summary
                        .errors
                        .push((item.photo_path.clone(), message.clone()));
                    {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.records.push(ExportRecord {
                            rel_path: rel.clone(),
                            outcome: "failed",
                            detail: message,
                        });
                    }
                    single = None;
                }
            }
        }
        let _ = host.call(
            "host.task.progress",
            json!({
                "task_id": JOB_EXPORT,
                "current": index + 1,
                "total": total,
                "message": rel,
            }),
        );
    }
    let message = if total == 1 {
        match single {
            Some((outcome, had_metadata)) => format_xmp_single_summary(&outcome, had_metadata),
            None => format_xmp_batch_summary(&summary),
        }
    } else {
        format_xmp_batch_summary(&summary)
    };
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.busy = false;
        guard.summary = Some(message.clone());
    }
    let is_error = summary.failed > 0 && summary.written == 0 && summary.updated == 0;
    effects.push(notify_effect(&message, is_error));
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn handle_open_editor_job<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    ctx: &Value,
) -> Result<Value, String> {
    sync_settings(host, state, ctx);
    let mut effects: Vec<HostEffect> = Vec::new();
    let paths = match collect_open_editor_paths(host, ctx) {
        Ok(paths) => paths,
        Err(message) => {
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.summary = Some(message.clone());
            }
            effects.push(notify_effect(&message, true));
            return serde_json::to_value(effects).map_err(|e| e.to_string());
        }
    };
    let configured_owned = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let trimmed = guard.editor_path.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };
    let configured = configured_owned.as_deref();
    let has_custom = configured.is_some();
    let label = editor_display_name(configured);
    match open_in_external_editor(&paths, configured) {
        Ok(()) => {
            let message = if has_custom {
                format!("已在 {label} 中打开 {} 张照片", paths.len())
            } else {
                format!("已使用系统默认应用打开 {} 张照片", paths.len())
            };
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.summary = Some(message.clone());
            }
            effects.push(notify_effect(&message, false));
        }
        Err(err) => {
            let message = format!("在外部编辑器中打开失败：{err}");
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.summary = Some(message.clone());
            }
            effects.push(notify_effect(&message, true));
        }
    }
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn handle_background<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    match job_id {
        JOB_EXPORT => handle_export_job(host, state, &ctx),
        JOB_OPEN_EDITOR => handle_open_editor_job(host, state, &ctx),
        _ => Ok(json!([])),
    }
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
            let response = render_slot(host, state, slot, &ctx)?;
            serde_json::to_value(response).map_err(|e| e.to_string())
        }
        "ui.event" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let event = params
                .get("event")
                .cloned()
                .and_then(|value| serde_json::from_value::<UiEvent>(value).ok())
                .unwrap_or(UiEvent::Mount);
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let response = handle_event(host, state, slot, event, &ctx)?;
            serde_json::to_value(response).map_err(|e| e.to_string())
        }
        "background.run" => handle_background(host, state, params),
        other => Err(format!("未知方法: {other}")),
    }
}

/// 启动全双工并发 Socket JSON-RPC 服务循环（常驻进程插件入口）。
///
/// 由 `RpcConnection::serve_from_env` 负责握手、stdin EOF 看门狗与有界工作线程池分发，
/// 确保 `background.run`（`xmp.export`）进行期间 `ui.render` / `ui.event` 永不被阻塞。
pub fn run() {
    let state = Arc::new(Mutex::new(PluginState::default()));
    let result = RpcConnection::serve_from_env(move |host, method, params| {
        handle_request(&host, &state, &method, &params)
    });
    if let Err(err) = result {
        eprintln!("photo-plugin-xmp Socket 服务异常退出: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let path = std::env::temp_dir().join(format!(
                "photo-plugin-xmp-lib-test-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct FakeHost {
        calls: Mutex<Vec<(String, Value)>>,
        settings: Mutex<HashMap<String, Value>>,
        storage: Mutex<HashMap<String, Value>>,
        photos: Vec<Value>,
        metadata: HashMap<String, Value>,
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                settings: Mutex::new(HashMap::new()),
                storage: Mutex::new(HashMap::new()),
                photos: Vec::new(),
                metadata: HashMap::new(),
            }
        }
    }

    impl HostRpc for FakeHost {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push((method.to_string(), params.clone()));
            match method {
                "host.storage.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    let val = self
                        .storage
                        .lock()
                        .unwrap()
                        .get(key)
                        .cloned()
                        .unwrap_or(Value::Null);
                    Ok(json!({ "value": val }))
                }
                "host.storage.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.storage.lock().unwrap().insert(key, value);
                    Ok(Value::Null)
                }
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
                "host.settings.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.settings.lock().unwrap().insert(key, value);
                    Ok(Value::Null)
                }
                "host.library.list" => Ok(json!({ "folder": "/photos", "photos": self.photos })),
                "host.library.metadata" => {
                    let rel = params.get("rel_path").and_then(Value::as_str).unwrap_or("");
                    self.metadata
                        .get(rel)
                        .cloned()
                        .ok_or_else(|| format!("当前目录未找到照片：{rel}"))
                }
                "host.task.progress" | "host.log.write" => Ok(Value::Null),
                _ => Ok(Value::Null),
            }
        }
    }

    fn metadata_for(path: &Path, rel_path: &str) -> Value {
        json!({
            "folder": path.parent().map(|p| p.to_string_lossy().to_string()),
            "rel_path": rel_path,
            "primary_path": path.to_string_lossy(),
            "file_name": path.file_name().map(|n| n.to_string_lossy().to_string()),
            "rating": 5,
            "flag": "pick",
            "color_label": "green",
            "keywords": ["湿地"],
            "taxon_name": "普通翠鸟",
            "species_latin": "Alcedo atthis",
            "subjects": [{ "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" }],
            "tags": ["AI觅食"],
            "adjustments": Value::Null,
            "crop": Value::Null,
        })
    }

    fn response_effects(value: &Value) -> Vec<HostEffect> {
        serde_json::from_value(value.clone()).unwrap()
    }

    #[test]
    fn test_initialize_and_action_effects() {
        let host = FakeHost::new();
        let state = Mutex::new(PluginState::default());
        let init = handle_request(&host, &state, "initialize", &json!({})).unwrap();
        assert_eq!(init["protocolVersion"], json!(2));
        assert_eq!(init["name"], json!("photo-plugin-xmp"));

        let export = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({ "slotId": ACTION_EXPORT, "event": { "type": "click", "id": ACTION_EXPORT } }),
        )
        .unwrap();
        let response: UiResponse = serde_json::from_value(export).unwrap();
        assert_eq!(
            response.effects,
            vec![
                HostEffect::OpenDialog {
                    dialog_id: DIALOG_SLOT.to_string(),
                },
                HostEffect::StartBackgroundJob {
                    job_id: JOB_EXPORT.to_string(),
                    label: "导出 XMP 旁车".to_string(),
                    progress: None,
                    cancellable: false,
                },
            ]
        );
        assert!(response.tree.is_none());

        let open = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({ "slotId": ACTION_OPEN_EDITOR, "event": { "type": "click", "id": ACTION_OPEN_EDITOR } }),
        )
        .unwrap();
        let response: UiResponse = serde_json::from_value(open).unwrap();
        assert_eq!(
            response.effects,
            vec![HostEffect::StartBackgroundJob {
                job_id: JOB_OPEN_EDITOR.to_string(),
                label: "在外部编辑器中打开".to_string(),
                progress: None,
                cancellable: false,
            }]
        );
    }

    #[test]
    fn test_dialog_toggles_and_editor_input_persist_via_host_settings() {
        let host = FakeHost::new();
        // 即使旧 host.storage 存在陈旧数据，也不得遮蔽 host.settings 真源
        host.storage.lock().unwrap().insert(
            "export_options".to_string(),
            json!({ "include_adjustments": false, "include_ai_tags": true }),
        );
        let state = Mutex::new(PluginState::default());
        let rendered = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": {} }),
        )
        .unwrap();
        let tree_json = rendered["tree"].to_string();
        assert!(tree_json.contains("xmp.include_adjustments"));
        assert!(tree_json.contains("xmp.editor_path"));
        assert!(!tree_json.contains('·'));
        {
            let guard = state.lock().unwrap();
            assert!(guard.include_adjustments, "storage 不得覆盖默认 settings");
            assert!(!guard.include_ai_tags, "storage 不得覆盖默认 settings");
        }

        handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "toggle_changed", "id": "xmp.include_ai_tags", "checked": true }
            }),
        )
        .unwrap();
        assert!(state.lock().unwrap().include_ai_tags);
        assert_eq!(
            host.settings.lock().unwrap().get(SETTING_INCLUDE_AI),
            Some(&json!(true))
        );
        assert_eq!(
            host.settings.lock().unwrap().get(SETTING_INCLUDE_ADJ),
            Some(&json!(true))
        );

        handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "text_submitted", "id": "xmp.editor_path", "value": "/usr/bin/darktable" }
            }),
        )
        .unwrap();
        assert_eq!(state.lock().unwrap().editor_path, "/usr/bin/darktable");
        assert_eq!(
            host.settings.lock().unwrap().get(SETTING_EDITOR),
            Some(&json!("/usr/bin/darktable"))
        );

        let save = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({ "slotId": DIALOG_SLOT, "event": { "type": "click", "id": "xmp.save_editor" } }),
        )
        .unwrap();
        let response: UiResponse = serde_json::from_value(save).unwrap();
        assert!(
            matches!(&response.effects[0], HostEffect::Notify { is_error: false, message } if message.contains("darktable"))
        );
    }

    #[test]
    fn test_settings_hot_reload_from_ctx_settings_and_host_settings() {
        let host = FakeHost::new();
        let state = Mutex::new(PluginState::default());

        // 首次从 ctx.settings 读取
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({
                "slotId": DIALOG_SLOT,
                "ctx": {
                    "settings": {
                        "include_adjustments": false,
                        "include_ai_tags": true,
                        "external_editor_path": "/opt/editor1"
                    }
                }
            }),
        )
        .unwrap();
        {
            let guard = state.lock().unwrap();
            assert!(!guard.include_adjustments);
            assert!(guard.include_ai_tags);
            assert_eq!(guard.editor_path, "/opt/editor1");
        }

        // 宿主设置面板修改后，ctx.settings 变更必须立即刷新（而非一次性锁死）
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({
                "slotId": DIALOG_SLOT,
                "ctx": {
                    "settings": {
                        "include_adjustments": true,
                        "include_ai_tags": false,
                        "external_editor_path": "/opt/editor2"
                    }
                }
            }),
        )
        .unwrap();
        {
            let guard = state.lock().unwrap();
            assert!(guard.include_adjustments);
            assert!(!guard.include_ai_tags);
            assert_eq!(guard.editor_path, "/opt/editor2");
        }

        // 恢复默认（ctx.settings 清空为 {}）后还原默认值
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({
                "slotId": DIALOG_SLOT,
                "ctx": { "settings": {} }
            }),
        )
        .unwrap();
        {
            let guard = state.lock().unwrap();
            assert!(guard.include_adjustments);
            assert!(!guard.include_ai_tags);
            assert_eq!(guard.editor_path, "");
        }
    }

    #[test]
    fn test_export_job_writes_sidecar_and_updates_dialog_state() {
        let dir = TempDir::new();
        let photo = dir.path().join("a.jpg");
        std::fs::write(&photo, b"jpg-bytes").unwrap();
        let mut host = FakeHost::new();
        host.metadata
            .insert("a.jpg".to_string(), metadata_for(&photo, "a.jpg"));
        let state = Mutex::new(PluginState::default());
        let effects = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": JOB_EXPORT,
                "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": ["a.jpg"] }
            }),
        )
        .unwrap();
        let effects = response_effects(&effects);
        assert!(
            matches!(&effects[0], HostEffect::Notify { is_error: false, message } if message.contains("已导出 XMP 旁车"))
        );
        {
            let guard = state.lock().unwrap();
            assert!(guard.summary.as_deref().unwrap().contains("a.xmp"));
            assert_eq!(guard.records.len(), 1);
            assert_eq!(guard.records[0].outcome, "written");
        }
        let sidecar = dir.path().join("a.xmp");
        let xml = std::fs::read_to_string(&sidecar).unwrap();
        assert!(xml.contains("xmp:Rating=\"5\""));
        assert!(xml.contains("xmp:Label=\"Green\""));
        assert!(
            xml.contains("<rdf:li>Bird|普通翠鸟|Alcedo atthis</rdf:li>")
                || xml.contains("<rdf:li>Wildlife|普通翠鸟|Alcedo atthis</rdf:li>")
        );
        assert!(xml.contains("<rdf:li>湿地</rdf:li>"));
        assert!(!xml.contains("AI觅食"));
        assert_eq!(std::fs::read(&photo).unwrap(), b"jpg-bytes");
        assert!(
            host.calls
                .lock()
                .unwrap()
                .iter()
                .any(|(method, params)| method == "host.library.metadata"
                    && params["rel_path"] == json!("a.jpg"))
        );
        assert!(
            host.calls
                .lock()
                .unwrap()
                .iter()
                .any(|(method, _)| method == "host.task.progress")
        );

        let rendered = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": {} }),
        )
        .unwrap();
        let tree_json = rendered["tree"].to_string();
        assert!(tree_json.contains("已导出 XMP 旁车：a.xmp"));
        assert!(tree_json.contains("a.jpg"));
        assert!(tree_json.contains("新建"));
    }

    #[test]
    fn test_export_job_respects_options_and_metadata_mapping() {
        let dir = TempDir::new();
        let photo = dir.path().join("b.jpg");
        std::fs::write(&photo, b"jpg").unwrap();
        let mut host = FakeHost::new();
        host.settings
            .lock()
            .unwrap()
            .insert(SETTING_INCLUDE_ADJ.to_string(), json!(false));
        host.settings
            .lock()
            .unwrap()
            .insert(SETTING_INCLUDE_AI.to_string(), json!(true));
        host.metadata.insert(
            "b.jpg".to_string(),
            json!({
                "primary_path": photo.to_string_lossy(),
                "rating": 0,
                "flag": "reject",
                "color_label": "purple",
                "keywords": [],
                "subjects": [],
                "taxon_name": "白鹭",
                "species_latin": "Egretta garzetta",
                "tags": ["AI景深"],
                "adjustments": { "exposure": 0.6, "contrast": 10, "saturation": 0, "shadows": 0, "highlights": 0, "temperature": 0, "tint": 0 },
                "crop": { "left": 0.1, "top": 0.1, "right": 0.9, "bottom": 0.9, "angle": 1.5 }
            }),
        );
        let state = Mutex::new(PluginState::default());
        handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": JOB_EXPORT,
                "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": [photo.to_string_lossy()] }
            }),
        )
        .unwrap();
        let xml = std::fs::read_to_string(dir.path().join("b.xmp")).unwrap();
        assert!(xml.contains("xmp:Rating=\"-1\""));
        assert!(xml.contains("xmp:Label=\"Purple\""));
        assert!(xml.contains("<rdf:li>AI景深</rdf:li>"));
        assert!(xml.contains("<rdf:li>白鹭</rdf:li>"));
        assert!(xml.contains("<rdf:li>Egretta garzetta</rdf:li>"));
        assert!(!xml.contains("crs:Exposure2012"));
        assert!(!xml.contains("crs:HasCrop"));
    }

    #[test]
    fn test_export_blocked_when_ctx_writable_dir_is_false() {
        let dir = TempDir::new();
        let photo = dir.path().join("ro.jpg");
        std::fs::write(&photo, b"jpg").unwrap();
        let mut host = FakeHost::new();
        host.metadata
            .insert("ro.jpg".to_string(), metadata_for(&photo, "ro.jpg"));
        let state = Mutex::new(PluginState::default());

        let click_resp = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "click", "id": "xmp.export.start" },
                "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": ["ro.jpg"], "writableDir": false }
            }),
        )
        .unwrap();
        let ui_resp: UiResponse = serde_json::from_value(click_resp).unwrap();
        assert!(
            matches!(&ui_resp.effects[0], HostEffect::Notify { is_error: true, message } if message.contains("只读"))
        );

        let bg_effects = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": JOB_EXPORT,
                "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": ["ro.jpg"], "writableDir": false }
            }),
        )
        .unwrap();
        let bg_effects = response_effects(&bg_effects);
        assert!(
            matches!(&bg_effects[0], HostEffect::Notify { is_error: true, message } if message.contains("只读"))
        );
        assert!(!dir.path().join("ro.xmp").exists());
    }

    #[test]
    fn test_export_job_current_folder_when_no_selection() {
        let dir = TempDir::new();
        let photo_a = dir.path().join("a.jpg");
        let photo_b = dir.path().join("b.mp4");
        std::fs::write(&photo_a, b"jpg").unwrap();
        std::fs::write(&photo_b, b"video").unwrap();
        let mut host = FakeHost::new();
        host.photos = vec![
            json!({ "rel_path": "a.jpg", "is_image": true }),
            json!({ "rel_path": "b.mp4", "is_image": false }),
        ];
        host.metadata
            .insert("a.jpg".to_string(), metadata_for(&photo_a, "a.jpg"));
        let state = Mutex::new(PluginState::default());
        handle_request(
            &host,
            &state,
            "background.run",
            &json!({ "jobId": JOB_EXPORT, "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": [] } }),
        )
        .unwrap();
        {
            let guard = state.lock().unwrap();
            assert_eq!(guard.records.len(), 1);
            assert_eq!(guard.records[0].rel_path, "a.jpg");
        }
        assert!(dir.path().join("a.xmp").exists());
        assert!(!dir.path().join("b.xmp").exists());
    }

    #[test]
    fn test_export_job_metadata_error_marks_failed() {
        let dir = TempDir::new();
        let host = FakeHost::new();
        let state = Mutex::new(PluginState::default());
        let effects = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": JOB_EXPORT,
                "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": ["missing.jpg"] }
            }),
        )
        .unwrap();
        let effects = response_effects(&effects);
        assert!(matches!(
            &effects[0],
            HostEffect::Notify { is_error: true, .. }
        ));
        let guard = state.lock().unwrap();
        assert_eq!(guard.records.len(), 1);
        assert_eq!(guard.records[0].outcome, "failed");
        assert!(guard.records[0].detail.contains("读取照片元数据失败"));
    }

    #[cfg(unix)]
    #[test]
    fn test_open_editor_job_uses_configured_setting_and_rejects_unsafe_paths() {
        let dir = TempDir::new();
        let photo = dir.path().join("a.jpg");
        std::fs::write(&photo, b"jpg").unwrap();
        let host = FakeHost::new();
        host.settings
            .lock()
            .unwrap()
            .insert(SETTING_EDITOR.to_string(), json!("/usr/bin/true"));
        let state = Mutex::new(PluginState::default());
        let effects = handle_request(
            &host,
            &state,
            "background.run",
            &json!({
                "jobId": JOB_OPEN_EDITOR,
                "ctx": { "activeFolder": dir.path().to_string_lossy(), "selectedPaths": ["a.jpg"] }
            }),
        )
        .unwrap();
        let effects = response_effects(&effects);
        assert!(
            matches!(&effects[0], HostEffect::Notify { is_error: false, message } if message.contains("true") && message.contains("1 张照片"))
        );

        // 拒绝 `..` 与绝对路径
        for bad in [
            "../secret.jpg",
            "/etc/passwd",
            "a/../../b.jpg",
            "C:\\evil.jpg",
        ] {
            let err = collect_open_editor_paths(
                &host,
                &json!({ "activeFolder": dir.path().to_string_lossy(), "selectedPaths": [bad] }),
            )
            .unwrap_err();
            assert!(err.contains("非法照片相对路径"), "应拒绝 {bad}: {err}");
        }

        // 超过批量打开上限（16 张）时拒绝
        let too_many: Vec<String> = (0..=MAX_OPEN_EDITOR_FILES)
            .map(|i| {
                let name = format!("f_{i}.jpg");
                std::fs::write(dir.path().join(&name), b"jpg").unwrap();
                name
            })
            .collect();
        let cap_err = collect_open_editor_paths(
            &host,
            &json!({ "activeFolder": dir.path().to_string_lossy(), "selectedPaths": too_many }),
        )
        .unwrap_err();
        assert!(cap_err.contains("最多"));
    }

    #[test]
    fn test_open_editor_job_rejects_missing_selection() {
        let host = FakeHost::new();
        let state = Mutex::new(PluginState::default());
        let effects = handle_request(
            &host,
            &state,
            "background.run",
            &json!({ "jobId": JOB_OPEN_EDITOR, "ctx": { "activeFolder": "/photos", "selectedPaths": [] } }),
        )
        .unwrap();
        let effects = response_effects(&effects);
        assert!(
            matches!(&effects[0], HostEffect::Notify { is_error: true, message } if message.contains("请先选择"))
        );
    }

    #[test]
    fn test_metadata_mapping_handles_fallback_taxon_and_crop() {
        let meta = json!({
            "primary_path": "/photos/c.jpg",
            "rating": 3,
            "flag": "reject",
            "color_label": "yellow",
            "keywords": ["鸣唱", "A|B"],
            "tags": ["飞版"],
            "taxon_name": "白头鹎",
            "species_latin": "Pycnonotus sinensis",
            "ranks": ["Animalia", "Chordata", "Aves"],
            "taxon_id": 42,
            "subjects": [],
            "adjustments": null,
            "crop": { "left": 0.2, "top": 0.3, "right": 0.8, "bottom": 0.7, "angle": 2.5, "quarterTurns": 1, "flipH": true }
        });
        let item = item_from_metadata("c.jpg", &meta, Some("/photos"));
        assert_eq!(item.photo_path, PathBuf::from("/photos/c.jpg"));
        assert_eq!(item.rating, Rating::Three);
        assert_eq!(item.flag, Some(Flag::Reject));
        assert_eq!(item.color_label, ColorLabel::Yellow);
        assert_eq!(item.keywords, vec!["鸣唱", "A|B"]);
        assert_eq!(item.auto_tags, vec!["飞版"]);
        let recognition = item.recognition.unwrap();
        let taxon = recognition.taxon.unwrap();
        assert_eq!(taxon.cn_name, "白头鹎");
        assert_eq!(taxon.latin_name, "Pycnonotus sinensis");
        assert_eq!(taxon.taxon_id, Some(42));
        assert_eq!(taxon.ranks, vec!["Animalia", "Chordata", "Aves"]);
        let adjustments = item.adjustments.unwrap();
        assert!(adjustments.is_tone_neutral());
        assert_eq!(adjustments.crop.left, 0.2);
        assert_eq!(adjustments.crop.quarter_turns, 1);
        assert!(adjustments.crop.flip_h);
    }

    #[test]
    fn test_metadata_mapping_filters_both_unrecognized_sentinels() {
        for sentinel in ["<未识别>", "未识别"] {
            let meta_subjects = json!({
                "primary_path": "/photos/u.jpg",
                "subjects": [{ "display_name": sentinel, "latin_name": "" }]
            });
            assert!(
                item_from_metadata("u.jpg", &meta_subjects, Some("/photos"))
                    .recognition
                    .is_none(),
                "应过滤 subjects 中的 {sentinel}"
            );
            let meta_fallback = json!({
                "primary_path": "/photos/u.jpg",
                "taxon_name": sentinel,
                "species_latin": "",
                "subjects": []
            });
            assert!(
                item_from_metadata("u.jpg", &meta_fallback, Some("/photos"))
                    .recognition
                    .is_none(),
                "应过滤 fallback 中的 {sentinel}"
            );
        }
    }

    #[test]
    fn test_metadata_mapping_accepts_optional_taxon_ranks() {
        let meta = json!({
            "primary_path": "/photos/d.jpg",
            "subjects": [{
                "display_name": "普通翠鸟",
                "latin_name": "Alcedo atthis",
                "ranks": ["Animalia", "Chordata", "Aves"],
                "taxon_id": 101
            }]
        });
        let item = item_from_metadata("d.jpg", &meta, Some("/photos"));
        let taxon = item.recognition.unwrap().taxon.unwrap();
        assert_eq!(taxon.taxon_id, Some(101));
        assert_eq!(taxon.ranks, vec!["Animalia", "Chordata", "Aves"]);
    }

    #[test]
    fn test_plugin_manifest_process_driver_and_actions() {
        let manifest_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../pitta.bundled.xmp-interop/plugin.toml");
        let manifest = photo_plugin::PluginManifest::from_toml_file(&manifest_path).unwrap();
        photo_plugin::validate_manifest_extensions(&manifest).unwrap();
        assert_eq!(
            manifest.process.as_ref().map(|p| p.command.as_str()),
            Some("bin/photo-plugin-xmp")
        );
        let action_ids: Vec<&str> = manifest.actions.iter().map(|a| a.id.as_str()).collect();
        assert!(action_ids.contains(&ACTION_EXPORT));
        assert!(action_ids.contains(&ACTION_OPEN_EDITOR));
        assert!(
            manifest
                .extensions
                .iter()
                .all(|ext| ext.driver.as_deref() == Some("process")),
            "所有扩展点均应显式声明 process 驱动"
        );
        assert!(
            manifest
                .permissions
                .contains(&photo_plugin::PluginPermission::UiPanel)
        );
        assert!(
            manifest
                .permissions
                .contains(&photo_plugin::PluginPermission::PhotoRead)
        );
        assert!(
            manifest
                .permissions
                .contains(&photo_plugin::PluginPermission::FsExport)
        );
        assert!(
            !manifest
                .permissions
                .contains(&photo_plugin::PluginPermission::PhotoWriteMetadata),
            "不得声明未使用的 photo.write_metadata 权限"
        );
        let setting_keys: Vec<&str> = manifest
            .settings_schema
            .iter()
            .map(|s| s.key.as_str())
            .collect();
        assert!(setting_keys.contains(&SETTING_INCLUDE_ADJ));
        assert!(setting_keys.contains(&SETTING_INCLUDE_AI));
        assert!(setting_keys.contains(&SETTING_EDITOR));
    }

    #[test]
    fn test_duplex_concurrent_ui_render_does_not_block_behind_export_job() {
        use photo_plugin::transport::SocketListener;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let dir = TempDir::new();
        let photo = dir.path().join("slow.jpg");
        std::fs::write(&photo, b"jpg").unwrap();
        let meta = metadata_for(&photo, "slow.jpg");

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();

        let state = Arc::new(Mutex::new(PluginState::default()));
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
        let host_conn = RpcConnection::new(stream, move |method, _params| match method.as_str() {
            "host.library.metadata" => {
                let _ = entered_tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5));
                Ok(meta.clone())
            }
            "host.settings.get" => Ok(json!({ "value": null })),
            "host.task.progress" | "host.settings.set" => Ok(Value::Null),
            other => Err(format!("未模拟方法: {other}")),
        })
        .unwrap();

        let bg_conn = Arc::clone(&host_conn);
        let folder_str = dir.path().to_string_lossy().to_string();
        let bg_handle = std::thread::spawn(move || {
            bg_conn.request(
                "background.run",
                json!({
                    "jobId": JOB_EXPORT,
                    "ctx": {
                        "activeFolder": folder_str,
                        "selectedPaths": ["slow.jpg"],
                        "writableDir": true,
                        "settings": {}
                    }
                }),
                Duration::from_secs(10),
            )
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("后台导出任务应已进入 host.library.metadata");

        let start = Instant::now();
        let ui_resp = host_conn
            .request(
                "ui.render",
                json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": { "writableDir": true, "settings": {} }
                }),
                Duration::from_secs(2),
            )
            .expect("后台任务阻塞期间 ui.render 必须并发完成");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "ui.render 不应被 background.run 阻塞"
        );
        assert!(ui_resp["tree"].to_string().contains("正在导出 XMP 旁车"));

        let _ = release_tx.send(());
        let bg_result = bg_handle
            .join()
            .unwrap()
            .expect("background.run 应成功完成");
        let effects = response_effects(&bg_result);
        assert!(
            matches!(&effects[0], HostEffect::Notify { is_error: false, message } if message.contains("slow.xmp"))
        );
        assert!(dir.path().join("slow.xmp").is_file());

        host_conn.close();
        server_handle.join().unwrap();
    }
}
