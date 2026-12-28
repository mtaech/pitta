//! 观鸟记录互通进程插件：eBird / 中国观鸟记录中心导出与历史台账导入。
//!
//! 通过宿主 Socket 双向 JSON-RPC 2.0 通信。导出读取 host.library.observations，
//! 导入解析 CSV / XLSX 后通过 host.records.import 写回宿主。

use std::sync::{Arc, Mutex};

use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, ExportFilePayload, HostEffect, ListItem, SelectOption, Spacing,
    TextStyle, Tone, UiEvent, UiNode, UiResponse,
};
use serde_json::{Value, json};

pub mod export;
mod geo;
pub mod html_report;
mod import;
pub mod media_pack;
pub mod species;
pub mod xlsx;

pub use html_report::{
    HtmlReportObservation, HtmlReportOptions, HtmlReportResult, HtmlReportSummary,
    default_report_file_name, generate_html_report, generate_html_report_to_file,
};
pub use media_pack::{MediaPackOptions, MediaPackSummary, export_representative_media_pack};
pub use species::{
    SpeciesDetail, SpeciesMatchKind, SpeciesSearchHit, TaxonomyScheme, TaxonomySchemeInfo,
    get_species_detail, is_sensitive_species, list_taxonomy_schemes, resolve_display_name,
    search_species, species_count,
};
pub use export::{
    TripChecklistMeta, TripExportRow, TripSpeciesItem, build_trip_export_rows,
    format_trip_birdreport_csv, format_trip_ebird_csv,
};
pub use xlsx::{export_birdreport_xlsx_to_file, export_trip_birdreport_xlsx_to_file};

use export::{ExportFormat, ExportScope, Observation};
use import::{ChecklistSourceHint, ImportPreview, ParsedChecklist, preview_local};

pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-records";
const PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];
const ACTION_EXPORT: &str = "records.export_ebird";
const ACTION_IMPORT: &str = "records.import_log";
const SLOT_EXPORT_DIALOG: &str = "records.export.dialog";
const SLOT_IMPORT_DIALOG: &str = "records.import.dialog";
const SETTING_DEFAULT_FORMAT: &str = "default_export_format";

#[derive(Debug, Clone)]
struct ExportState {
    format: String,
    scope: String,
    rows: Vec<export::ExportRow>,
    raw_observations: Vec<Observation>,
    observation_count: usize,
    loaded: bool,
    loading: bool,
    generating: bool,
    settings_loaded: bool,
    last_settings_format: Option<String>,
    status: Option<String>,
    error: Option<String>,
}

impl Default for ExportState {
    fn default() -> Self {
        Self {
            format: "ebird".to_string(),
            scope: "all".to_string(),
            rows: Vec::new(),
            raw_observations: Vec::new(),
            observation_count: 0,
            loaded: false,
            loading: false,
            generating: false,
            settings_loaded: false,
            last_settings_format: None,
            status: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct HostImportSummary {
    #[allow(dead_code)]
    total: Option<usize>,
    imported: Option<usize>,
    skipped: Option<usize>,
    new_count: Option<usize>,
    duplicate_imported_count: Option<usize>,
    photo_overlap_count: Option<usize>,
    rows: Vec<(String, String)>,
}

impl HostImportSummary {
    fn status_for(&self, dedup_key: &str) -> Option<&str> {
        self.rows
            .iter()
            .find(|(key, _)| key == dedup_key)
            .map(|(_, status)| status.as_str())
    }
}

#[derive(Debug, Clone)]
struct ImportState {
    path: String,
    hint: String,
    dedup_photos: bool,
    parsed: Option<ParsedChecklist>,
    preview: Option<ImportPreview>,
    host_preview: Option<HostImportSummary>,
    last_summary: Option<HostImportSummary>,
    busy: bool,
    status: Option<String>,
    error: Option<String>,
}

impl Default for ImportState {
    fn default() -> Self {
        Self {
            path: String::new(),
            hint: "auto".to_string(),
            dedup_photos: true,
            parsed: None,
            preview: None,
            host_preview: None,
            last_summary: None,
            busy: false,
            status: None,
            error: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct PluginState {
    export: ExportState,
    import: ImportState,
}

trait HostRpc {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match HostCaller::request(self, method, params) {
            Ok(value) => Ok(value),
            Err(RpcError::Remote(message)) => Err(message),
            Err(err) => Err(format!("宿主服务请求失败: {err}")),
        }
    }
}

fn lock_state(state: &Mutex<PluginState>) -> std::sync::MutexGuard<'_, PluginState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn notify_effect(message: &str, is_error: bool) -> HostEffect {
    HostEffect::Notify {
        message: message.to_string(),
        is_error,
    }
}

#[cfg(test)]
fn handle_request<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let shared = Mutex::new(std::mem::take(state));
    let res = handle_request_shared(host, &shared, method, params);
    *state = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    res
}

fn handle_request_shared<H: HostRpc>(
    host: &mut H,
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
            let resp = render_slot_shared(host, state, slot, &ctx)?;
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
            let resp = handle_event_shared(host, state, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "background.run" => handle_background_shared(host, state, params),
        other => Err(format!("未知方法: {other}")),
    }
}

fn open_dialog_response(dialog_id: &str) -> UiResponse {
    UiResponse {
        tree: None,
        effects: vec![HostEffect::OpenDialog {
            dialog_id: dialog_id.to_string(),
        }],
    }
}

fn sync_export_settings_shared<H: HostRpc>(host: &mut H, state: &Mutex<PluginState>, ctx: &Value) {
    if let Some(value) = ctx
        .get("settings")
        .and_then(|s| s.get(SETTING_DEFAULT_FORMAT))
        .and_then(Value::as_str)
        && matches!(value, "ebird" | "birdreport" | "birdreport_xlsx" | "html")
    {
        let mut guard = lock_state(state);
        if guard.export.last_settings_format.as_deref() != Some(value) {
            guard.export.format = value.to_string();
            guard.export.last_settings_format = Some(value.to_string());
        }
        guard.export.settings_loaded = true;
        return;
    }
    let already_loaded = { lock_state(state).export.settings_loaded };
    if already_loaded {
        return;
    }
    let fetched = host
        .call(
            "host.settings.get",
            json!({ "key": SETTING_DEFAULT_FORMAT }),
        )
        .ok()
        .and_then(|resp| {
            resp.get("value")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|v| matches!(v.as_str(), "ebird" | "birdreport" | "birdreport_xlsx" | "html"));
    let mut guard = lock_state(state);
    if let Some(value) = fetched {
        guard.export.format = value.clone();
        guard.export.last_settings_format = Some(value);
    }
    guard.export.settings_loaded = true;
}

fn action_response_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    slot: &str,
    ctx: &Value,
) -> UiResponse {
    if slot == ACTION_EXPORT {
        {
            let mut guard = lock_state(state);
            guard.export.loaded = false;
            guard.export.loading = false;
            guard.export.generating = false;
            guard.export.settings_loaded = false;
            guard.export.rows.clear();
            guard.export.raw_observations.clear();
            guard.export.status = None;
            guard.export.error = None;
        }
        sync_export_settings_shared(host, state, ctx);
        return open_dialog_response(SLOT_EXPORT_DIALOG);
    }
    {
        let mut guard = lock_state(state);
        guard.import.parsed = None;
        guard.import.preview = None;
        guard.import.host_preview = None;
        guard.import.last_summary = None;
        guard.import.busy = false;
        guard.import.status = None;
        guard.import.error = None;
    }
    open_dialog_response(SLOT_IMPORT_DIALOG)
}

fn render_slot_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_EXPORT || slot == ACTION_IMPORT {
        return Ok(action_response_shared(host, state, slot, ctx));
    }
    match slot {
        SLOT_EXPORT_DIALOG => {
            sync_export_settings_shared(host, state, ctx);
            let guard = lock_state(state);
            Ok(UiResponse {
                tree: Some(render_export_tree(&guard, ctx)),
                effects: Vec::new(),
            })
        }
        SLOT_IMPORT_DIALOG => {
            let guard = lock_state(state);
            Ok(UiResponse {
                tree: Some(render_import_tree(&guard)),
                effects: Vec::new(),
            })
        }
        other => Ok(UiResponse {
            tree: Some(UiNode::Text {
                value: format!("未知插件槽位：{other}"),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            }),
            effects: Vec::new(),
        }),
    }
}

fn handle_event_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_EXPORT || slot == ACTION_IMPORT {
        return Ok(action_response_shared(host, state, slot, ctx));
    }
    let mut effects: Vec<HostEffect> = Vec::new();
    match slot {
        SLOT_EXPORT_DIALOG => {
            sync_export_settings_shared(host, state, ctx);
            let mut format_to_save: Option<String> = None;
            let tree = {
                let mut guard = lock_state(state);
                match event {
                    UiEvent::Mount => {
                        if !guard.export.loaded && !guard.export.loading {
                            guard.export.loading = true;
                            guard.export.error = None;
                            guard.export.status = Some("正在汇总当前目录观鸟记录".to_string());
                            effects.push(HostEffect::StartBackgroundJob {
                                job_id: "records.export.preview".to_string(),
                                label: "汇总观鸟记录".to_string(),
                                progress: None,
                                cancellable: false,
                            });
                        }
                    }
                    UiEvent::SelectChanged { id, value } if id == "records.export.format" => {
                        guard.export.format = match value.as_str() {
                            "birdreport" => "birdreport".to_string(),
                            "birdreport_xlsx" => "birdreport_xlsx".to_string(),
                            "html" => "html".to_string(),
                            _ => "ebird".to_string(),
                        };
                        guard.export.last_settings_format = Some(guard.export.format.clone());
                        format_to_save = Some(guard.export.format.clone());
                    }
                    UiEvent::SelectChanged { id, value } if id == "records.export.scope" => {
                        guard.export.scope = match value.as_str() {
                            "confirmed" => "confirmed".to_string(),
                            "located" => "located".to_string(),
                            _ => "all".to_string(),
                        };
                        if !guard.export.loading {
                            guard.export.loading = true;
                            guard.export.error = None;
                            effects.push(HostEffect::StartBackgroundJob {
                                job_id: "records.export.preview".to_string(),
                                label: "汇总观鸟记录".to_string(),
                                progress: None,
                                cancellable: false,
                            });
                        }
                    }
                    UiEvent::Click { id } if id == "records.export.refresh" => {
                        if !guard.export.loading && !guard.export.generating {
                            guard.export.loading = true;
                            guard.export.error = None;
                            guard.export.status = Some("正在汇总当前目录观鸟记录".to_string());
                            effects.push(HostEffect::StartBackgroundJob {
                                job_id: "records.export.preview".to_string(),
                                label: "汇总观鸟记录".to_string(),
                                progress: None,
                                cancellable: false,
                            });
                        }
                    }
                    UiEvent::Click { id } if id == "records.export.generate" => {
                        if guard.export.rows.is_empty() {
                            effects.push(notify_effect("没有可导出的观鸟记录", true));
                        } else if !guard.export.loading && !guard.export.generating {
                            let btn_label = export_submit_button_label(&guard.export.format);
                            guard.export.generating = true;
                            guard.export.error = None;
                            guard.export.status = Some(format!("正在{btn_label}"));
                            effects.push(HostEffect::StartBackgroundJob {
                                job_id: "records.export.generate".to_string(),
                                label: btn_label.to_string(),
                                progress: None,
                                cancellable: false,
                            });
                        }
                    }
                    UiEvent::Click { id } if id == "records.export.close" => {
                        return Ok(UiResponse {
                            tree: None,
                            effects: vec![HostEffect::CloseDialog],
                        });
                    }
                    _ => {}
                }
                render_export_tree(&guard, ctx)
            };
            if let Some(fmt) = format_to_save {
                let _ = host.call(
                    "host.settings.set",
                    json!({ "key": SETTING_DEFAULT_FORMAT, "value": fmt }),
                );
            }
            Ok(UiResponse {
                tree: Some(tree),
                effects,
            })
        }
        SLOT_IMPORT_DIALOG => {
            let mut guard = lock_state(state);
            match event {
                UiEvent::TextChanged { id, value } if id == "records.import.path" => {
                    guard.import.path = value;
                    guard.import.parsed = None;
                    guard.import.preview = None;
                    guard.import.host_preview = None;
                    guard.import.error = None;
                }
                UiEvent::TextSubmitted { id, value } if id == "records.import.path" => {
                    guard.import.path = value;
                    if !guard.import.path.trim().is_empty() && !guard.import.busy {
                        guard.import.busy = true;
                        guard.import.error = None;
                        guard.import.status = Some("正在解析台账文件".to_string());
                        effects.push(HostEffect::StartBackgroundJob {
                            job_id: "records.import.parse".to_string(),
                            label: "解析观鸟记录台账".to_string(),
                            progress: None,
                            cancellable: false,
                        });
                    }
                }
                UiEvent::SelectChanged { id, value } if id == "records.import.hint" => {
                    let next = match value.as_str() {
                        "ebird" => "ebird".to_string(),
                        "birdreport" => "birdreport".to_string(),
                        _ => "auto".to_string(),
                    };
                    if guard.import.hint != next {
                        guard.import.hint = next;
                        guard.import.parsed = None;
                        guard.import.preview = None;
                        guard.import.host_preview = None;
                        guard.import.last_summary = None;
                        guard.import.error = None;
                        guard.import.status = None;
                    }
                }
                UiEvent::ToggleChanged { id, checked } if id == "records.import.dedup_photos" => {
                    guard.import.dedup_photos = checked;
                    if guard.import.parsed.is_some() && !guard.import.busy {
                        guard.import.busy = true;
                        effects.push(HostEffect::StartBackgroundJob {
                            job_id: "records.import.preview".to_string(),
                            label: "更新导入预览".to_string(),
                            progress: None,
                            cancellable: false,
                        });
                    }
                }
                UiEvent::Click { id }
                    if id == "records.import.preview" || id == "records.import.parse" =>
                {
                    if guard.import.path.trim().is_empty() {
                        effects.push(notify_effect("请输入 CSV 或 XLSX 文件路径", true));
                    } else if !guard.import.busy {
                        guard.import.busy = true;
                        guard.import.error = None;
                        guard.import.status = Some("正在解析台账文件".to_string());
                        effects.push(HostEffect::StartBackgroundJob {
                            job_id: "records.import.parse".to_string(),
                            label: "解析观鸟记录台账".to_string(),
                            progress: None,
                            cancellable: false,
                        });
                    }
                }
                UiEvent::Click { id } if id == "records.import.commit" => {
                    if guard.import.parsed.is_none() {
                        effects.push(notify_effect("请先解析台账并确认预览", true));
                    } else if !guard.import.busy {
                        guard.import.busy = true;
                        guard.import.error = None;
                        guard.import.status = Some("正在导入观鸟记录".to_string());
                        effects.push(HostEffect::StartBackgroundJob {
                            job_id: "records.import.commit".to_string(),
                            label: "导入观鸟记录台账".to_string(),
                            progress: None,
                            cancellable: false,
                        });
                    }
                }
                UiEvent::Click { id } if id == "records.import.clear" => {
                    guard.import.parsed = None;
                    guard.import.preview = None;
                    guard.import.host_preview = None;
                    guard.import.last_summary = None;
                    guard.import.status = None;
                    guard.import.error = None;
                }
                UiEvent::Click { id } if id == "records.import.close" => {
                    return Ok(UiResponse {
                        tree: None,
                        effects: vec![HostEffect::CloseDialog],
                    });
                }
                _ => {}
            }
            Ok(UiResponse {
                tree: Some(render_import_tree(&guard)),
                effects,
            })
        }
        other => Ok(UiResponse {
            tree: Some(UiNode::Text {
                value: format!("未知插件槽位：{other}"),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            }),
            effects,
        }),
    }
}

fn handle_background_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
    match job_id {
        "records.export.preview" => {
            run_export_preview_shared(host, state);
            Ok(json!([]))
        }
        "records.export.generate" => run_export_generate_shared(state),
        "records.import.preview" => {
            run_import_preview_shared(host, state);
            Ok(json!([]))
        }
        "records.import.parse" => run_import_parse_shared(host, state),
        "records.import.commit" => run_import_commit_shared(host, state),
        _ => Ok(json!([])),
    }
}

fn run_export_preview_shared<H: HostRpc>(host: &mut H, state: &Mutex<PluginState>) {
    let scope = { ExportScope::parse(&lock_state(state).export.scope) };
    // 不持锁执行宿主 RPC 与汇总计算，确保并发 ui.render 不被阻塞。
    let call_result = host.call("host.library.observations", json!({}));
    match call_result {
        Ok(value) => {
            let observations: Vec<Observation> = value
                .get("observations")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<Observation>>(v).ok())
                .unwrap_or_default();
            let observation_count = observations.len();
            let rows = export::build_export_rows(&observations, scope);
            let row_count = rows.len();
            let mut guard = lock_state(state);
            guard.export.rows = rows;
            guard.export.raw_observations = observations;
            guard.export.observation_count = observation_count;
            guard.export.loaded = true;
            guard.export.loading = false;
            guard.export.error = None;
            guard.export.status = Some(format!(
                "已汇总 {observation_count} 条观测，按日期、地点与物种聚合为 {row_count} 行"
            ));
        }
        Err(err) => {
            let mut guard = lock_state(state);
            guard.export.loading = false;
            guard.export.loaded = false;
            guard.export.rows.clear();
            guard.export.raw_observations.clear();
            guard.export.error = Some(format!("读取观鸟记录失败：{err}"));
            guard.export.status = None;
        }
    }
}

fn observations_to_html_inputs(
    observations: &[Observation],
    scope: ExportScope,
) -> Vec<HtmlReportObservation> {
    let mut out = Vec::new();
    for obs in observations {
        if obs.sci_name.trim().is_empty() && obs.zh_name.as_deref().unwrap_or("").trim().is_empty()
        {
            continue;
        }
        let needs_review = obs
            .notes
            .as_deref()
            .map(|n| n.trim() == "待确认")
            .unwrap_or(false);
        match scope {
            ExportScope::Confirmed if needs_review => continue,
            ExportScope::Located if obs.lat.is_none() || obs.lng.is_none() => continue,
            _ => {}
        }
        let photo_path = obs.folder.as_deref().and_then(|folder| {
            let folder_t = folder.trim();
            let rel_t = obs.rel_path.trim();
            if folder_t.is_empty() || rel_t.is_empty() {
                None
            } else {
                Some(
                    std::path::Path::new(folder_t)
                        .join(rel_t)
                        .to_string_lossy()
                        .to_string(),
                )
            }
        });
        out.push(HtmlReportObservation {
            photo_path,
            image_bytes: None,
            rel_path: obs.rel_path.clone(),
            sci_name: obs.sci_name.clone(),
            zh_name: obs.zh_name.clone(),
            en_name: None,
            observed_at: obs
                .observed_at
                .clone()
                .or_else(|| obs.taken_at.clone())
                .or_else(|| obs.modified_at.clone()),
            captured_ms: None,
            burst_group_id: None,
            location_name: obs.location_name.clone(),
            province: obs.province.clone(),
            lat: obs.lat,
            lng: obs.lng,
            count: Some(1),
            is_lifer: false,
            cn_protection: None,
            confidence: None,
            notes: obs.notes.clone(),
        });
    }
    out
}

fn run_export_generate_shared(state: &Mutex<PluginState>) -> Result<Value, String> {
    let (format_raw, scope, rows, raw_observations) = {
        let guard = lock_state(state);
        (
            guard.export.format.clone(),
            ExportScope::parse(&guard.export.scope),
            guard.export.rows.clone(),
            guard.export.raw_observations.clone(),
        )
    };
    if rows.is_empty() {
        let msg = "没有可导出的观鸟记录".to_string();
        let mut guard = lock_state(state);
        guard.export.generating = false;
        guard.export.error = Some(msg.clone());
        return Ok(json!([notify_effect(&msg, true)]));
    }
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let (rel_name, bytes, msg) = if format_raw == "html" {
        let inputs = observations_to_html_inputs(&raw_observations, scope);
        let result = html_report::generate_html_report(&inputs, &HtmlReportOptions::default());
        let rel = html_report::default_report_file_name(&today);
        let msg = format!(
            "已生成离线观鸟行程报告（{} 个鸟种，内联 {} 张代表照）",
            result.summary.species_count, result.summary.embedded_photo_count
        );
        (rel, result.html.into_bytes(), msg)
    } else if format_raw == "birdreport_xlsx" {
        match xlsx::build_birdreport_xlsx_bytes(&raw_observations, scope, true) {
            Ok((xlsx_bytes, row_count)) => {
                let rel = format!("观鸟记录_birdreport_{today}.xlsx");
                let msg = format!("已生成 {row_count} 行观鸟记录（中国观鸟记录中心 XLSX）");
                (rel, xlsx_bytes, msg)
            }
            Err(err) => {
                let msg = format!("生成记录中心 XLSX 失败：{err}");
                let mut guard = lock_state(state);
                guard.export.generating = false;
                guard.export.error = Some(msg.clone());
                return Ok(json!([notify_effect(&msg, true)]));
            }
        }
    } else {
        let format = ExportFormat::parse(&format_raw);
        let bytes = match format {
            ExportFormat::Ebird => export::format_ebird_csv(&rows),
            ExportFormat::BirdReport => export::format_birdreport_csv(&rows),
        };
        let rel = export::export_file_name(format, &today);
        let msg = format!("已生成 {} 行观鸟记录（{}）", rows.len(), format.label());
        (rel, bytes, msg)
    };
    {
        let mut guard = lock_state(state);
        guard.export.generating = false;
        guard.export.status = Some(msg.clone());
        guard.export.error = None;
    }
    let effects = vec![
        HostEffect::WriteExportFiles {
            files: vec![ExportFilePayload { rel_name, bytes }],
        },
        notify_effect(&msg, false),
    ];
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn build_host_records(parsed: &ParsedChecklist) -> Vec<Value> {
    parsed
        .sightings
        .iter()
        .map(|s| {
            json!({
                "sci_name": s.latin_name,
                "zh_name": s.species_cn,
                "en_name": s.en_name,
                "count": s.count,
                "observed_at": s.obs_date,
                "lat": s.lat,
                "lng": s.lon,
                "location_name": s.location_name,
                "province": s.province,
                "notes": s.note,
                "source": s.source.as_str(),
                "dedup_key": s.dedup_key,
                "submission_id": s.submission_id,
            })
        })
        .collect()
}

fn parse_host_import_summary(value: &Value) -> HostImportSummary {
    let us = |key: &str| value.get(key).and_then(Value::as_u64).map(|v| v as usize);
    let rows = value
        .get("rows")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|row| {
                    let key = row.get("dedup_key").and_then(Value::as_str)?;
                    let status = row.get("status").and_then(Value::as_str)?;
                    Some((key.to_string(), status.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    HostImportSummary {
        total: us("total"),
        imported: us("imported"),
        skipped: us("skipped"),
        new_count: us("new_count"),
        duplicate_imported_count: us("duplicate_imported_count"),
        photo_overlap_count: us("photo_overlap_count"),
        rows,
    }
}

fn call_host_import<H: HostRpc>(
    host: &mut H,
    parsed: &ParsedChecklist,
    dedup_photos: bool,
    dry_run: bool,
) -> Result<HostImportSummary, String> {
    let records = build_host_records(parsed);
    let value = host.call(
        "host.records.import",
        json!({
            "records": records,
            "deduplicate_against_photos": dedup_photos,
            "dry_run": dry_run,
        }),
    )?;
    Ok(parse_host_import_summary(&value))
}

fn run_import_parse_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Value, String> {
    let (path, hint, dedup_photos) = {
        let guard = lock_state(state);
        (
            guard.import.path.trim().to_string(),
            ChecklistSourceHint::parse(&guard.import.hint),
            guard.import.dedup_photos,
        )
    };
    // 磁盘解析与预览不持锁，防止阻塞并发 ui.render。
    let parsed = match import::parse_checklist_file(std::path::Path::new(&path), hint) {
        Ok(parsed) => parsed,
        Err(err) => {
            let msg = format!("解析台账失败：{err}");
            let mut guard = lock_state(state);
            guard.import.busy = false;
            guard.import.parsed = None;
            guard.import.preview = None;
            guard.import.host_preview = None;
            guard.import.error = Some(msg.clone());
            guard.import.status = None;
            return Ok(json!([notify_effect(&msg, true)]));
        }
    };
    let preview = preview_local(&parsed);
    let summary = parsed.sightings.len();
    {
        let mut guard = lock_state(state);
        guard.import.parsed = Some(parsed.clone());
        guard.import.preview = Some(preview);
        guard.import.host_preview = None;
        guard.import.error = None;
        guard.import.status = Some(format!("已解析 {summary} 条观鸟记录"));
    }
    // 宿主预览（可选）：不持锁执行，且必须在完成后再清除 busy。
    let host_res = call_host_import(host, &parsed, dedup_photos, true);
    {
        let mut guard = lock_state(state);
        match host_res {
            Ok(host_summary) => {
                guard.import.status = Some(format!(
                    "已解析 {} 条记录（新增 {}，重复 {}）",
                    summary,
                    host_summary.new_count.unwrap_or(0),
                    host_summary.duplicate_imported_count.unwrap_or(0)
                        + host_summary.photo_overlap_count.unwrap_or(0)
                ));
                guard.import.host_preview = Some(host_summary);
            }
            Err(err) => {
                guard.import.status =
                    Some(format!("已解析 {summary} 条记录（宿主去重不可用：{err}）"));
            }
        }
        guard.import.busy = false;
    }
    Ok(json!([]))
}

fn run_import_preview_shared<H: HostRpc>(host: &mut H, state: &Mutex<PluginState>) {
    let (parsed, dedup_photos) = {
        let mut guard = lock_state(state);
        let Some(parsed) = guard.import.parsed.clone() else {
            guard.import.busy = false;
            return;
        };
        (parsed, guard.import.dedup_photos)
    };
    let res = call_host_import(host, &parsed, dedup_photos, true);
    let mut guard = lock_state(state);
    match res {
        Ok(summary) => {
            guard.import.host_preview = Some(summary);
            guard.import.error = None;
        }
        Err(err) => {
            guard.import.host_preview = None;
            guard.import.status = Some(format!("宿主去重不可用：{err}"));
        }
    }
    guard.import.busy = false;
}

fn run_import_commit_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Value, String> {
    let (parsed, dedup_photos) = {
        let mut guard = lock_state(state);
        let Some(parsed) = guard.import.parsed.clone() else {
            guard.import.busy = false;
            return Ok(json!([notify_effect("没有可导入的台账数据", true)]));
        };
        (parsed, guard.import.dedup_photos)
    };
    let res = call_host_import(host, &parsed, dedup_photos, false);
    let mut guard = lock_state(state);
    match res {
        Ok(summary) => {
            guard.import.busy = false;
            guard.import.error = None;
            let imported = summary.imported.unwrap_or(0);
            let skipped = summary.skipped.unwrap_or(0);
            let msg = format!("观鸟记录导入完成：写入 {imported} 条，跳过 {skipped} 条");
            guard.import.status = Some(msg.clone());
            guard.import.last_summary = Some(summary);
            Ok(
                serde_json::to_value(vec![notify_effect(&msg, false)])
                    .map_err(|e| e.to_string())?,
            )
        }
        Err(err) => {
            guard.import.busy = false;
            let msg = format!("导入观鸟记录失败：{err}");
            guard.import.error = Some(msg.clone());
            Ok(serde_json::to_value(vec![notify_effect(&msg, true)]).map_err(|e| e.to_string())?)
        }
    }
}

fn format_label(raw: &str) -> &'static str {
    match raw {
        "birdreport" => "中国观鸟记录中心 CSV",
        "birdreport_xlsx" => "中国观鸟记录中心 XLSX",
        "html" => "单文件离线 HTML 行程报告",
        _ => "eBird Record Format CSV",
    }
}

fn export_submit_button_label(raw: &str) -> &'static str {
    match raw {
        "html" => "导出 HTML 报告",
        "birdreport_xlsx" => "导出记录中心 XLSX",
        _ => "导出 CSV",
    }
}

fn status_label(raw: &str) -> &'static str {
    match raw {
        "new" => "新增",
        "duplicate_imported" | "duplicate" => "重复",
        "covered_by_photo" => "照片已有",
        "imported" => "已导入",
        "skipped" => "已跳过",
        _ => "新增",
    }
}

fn render_export_tree(state: &PluginState, ctx: &Value) -> UiNode {
    let mut children: Vec<UiNode> = Vec::new();
    children.push(UiNode::Text {
        value: "导出观鸟记录".to_string(),
        style: TextStyle::Title,
        tone: Tone::Primary,
    });
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Start,
        children: vec![
            UiNode::Select {
                id: "records.export.format".to_string(),
                label: "导出格式".to_string(),
                value: state.export.format.clone(),
                options: vec![
                    SelectOption {
                        value: "ebird".to_string(),
                        label: ExportFormat::Ebird.label().to_string(),
                    },
                    SelectOption {
                        value: "birdreport".to_string(),
                        label: ExportFormat::BirdReport.label().to_string(),
                    },
                    SelectOption {
                        value: "birdreport_xlsx".to_string(),
                        label: "中国观鸟记录中心 XLSX".to_string(),
                    },
                    SelectOption {
                        value: "html".to_string(),
                        label: "单文件离线 HTML 行程报告".to_string(),
                    },
                ],
            },
            UiNode::Select {
                id: "records.export.scope".to_string(),
                label: "导出范围".to_string(),
                value: state.export.scope.clone(),
                options: vec![
                    SelectOption {
                        value: "all".to_string(),
                        label: ExportScope::All.label().to_string(),
                    },
                    SelectOption {
                        value: "confirmed".to_string(),
                        label: ExportScope::Confirmed.label().to_string(),
                    },
                    SelectOption {
                        value: "located".to_string(),
                        label: ExportScope::Located.label().to_string(),
                    },
                ],
            },
        ],
    });
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Button {
                id: "records.export.refresh".to_string(),
                label: "重新汇总".to_string(),
                variant: ButtonVariant::Secondary,
                disabled: state.export.loading || state.export.generating,
            },
            UiNode::Button {
                id: "records.export.generate".to_string(),
                label: export_submit_button_label(&state.export.format).to_string(),
                variant: ButtonVariant::Primary,
                disabled: state.export.loading
                    || state.export.generating
                    || state.export.rows.is_empty(),
            },
            UiNode::Button {
                id: "records.export.close".to_string(),
                label: "关闭".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
        ],
    });
    if state.export.loading {
        children.push(UiNode::Progress {
            value: None,
            label: Some("正在汇总当前目录观鸟记录".to_string()),
        });
    }
    if let Some(err) = &state.export.error {
        children.push(UiNode::Text {
            value: err.clone(),
            style: TextStyle::Caption,
            tone: Tone::Danger,
        });
    }
    if let Some(status) = &state.export.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }
    let active_folder = ctx
        .get("activeFolder")
        .and_then(Value::as_str)
        .map(|p| {
            std::path::Path::new(p)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| p.to_string())
        })
        .unwrap_or_else(|| "未打开目录".to_string());
    children.push(UiNode::KeyValue {
        label: "当前目录".to_string(),
        value: active_folder,
        mono: false,
    });
    children.push(UiNode::KeyValue {
        label: "导出格式".to_string(),
        value: format_label(&state.export.format).to_string(),
        mono: false,
    });
    children.push(UiNode::KeyValue {
        label: "聚合行数".to_string(),
        value: state.export.rows.len().to_string(),
        mono: true,
    });
    children.push(UiNode::KeyValue {
        label: "观测条数".to_string(),
        value: state.export.observation_count.to_string(),
        mono: true,
    });

    if state.export.loaded {
        if state.export.rows.is_empty() {
            children.push(UiNode::Text {
                value: "当前范围内没有可导出的观鸟记录".to_string(),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            });
        } else {
            let items: Vec<ListItem> = state
                .export
                .rows
                .iter()
                .take(40)
                .enumerate()
                .map(|(i, r)| ListItem {
                    id: format!("export.row.{i}"),
                    title: if r.species_sci.is_empty() {
                        r.species_cn.clone()
                    } else {
                        format!("{} ({})", r.species_cn, r.species_sci)
                    },
                    subtitle: Some(format!("{} {} x{}", r.date, r.location_name, r.count)),
                    badge: r.note.clone().or_else(|| Some(format!("x{}", r.count))),
                    action_id: None,
                })
                .collect();
            children.push(UiNode::List {
                items,
                empty_text: "暂无预览".to_string(),
            });
            if state.export.rows.len() > 40 {
                children.push(UiNode::Text {
                    value: format!("仅显示前 40 行，共 {} 行", state.export.rows.len()),
                    style: TextStyle::Caption,
                    tone: Tone::Muted,
                });
            }
        }
    }
    UiNode::VStack {
        gap: Spacing::Md,
        children,
    }
}

fn render_import_tree(state: &PluginState) -> UiNode {
    let mut children: Vec<UiNode> = Vec::new();
    children.push(UiNode::Text {
        value: "导入观鸟记录台账".to_string(),
        style: TextStyle::Title,
        tone: Tone::Primary,
    });
    children.push(UiNode::TextInput {
        id: "records.import.path".to_string(),
        placeholder: "CSV / XLSX 文件路径".to_string(),
        value: state.import.path.clone(),
        secret: false,
    });
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Start,
        children: vec![
            UiNode::Select {
                id: "records.import.hint".to_string(),
                label: "来源格式".to_string(),
                value: state.import.hint.clone(),
                options: vec![
                    SelectOption {
                        value: "auto".to_string(),
                        label: "自动识别".to_string(),
                    },
                    SelectOption {
                        value: "ebird".to_string(),
                        label: "eBird".to_string(),
                    },
                    SelectOption {
                        value: "birdreport".to_string(),
                        label: "中国观鸟记录中心".to_string(),
                    },
                ],
            },
            UiNode::Toggle {
                id: "records.import.dedup_photos".to_string(),
                label: "跳过已有照片记录覆盖的观测".to_string(),
                checked: state.import.dedup_photos,
            },
        ],
    });
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Button {
                id: "records.import.preview".to_string(),
                label: "解析预览".to_string(),
                variant: ButtonVariant::Secondary,
                disabled: state.import.busy,
            },
            UiNode::Button {
                id: "records.import.commit".to_string(),
                label: "确认导入".to_string(),
                variant: ButtonVariant::Primary,
                disabled: state.import.busy || state.import.parsed.is_none(),
            },
            UiNode::Button {
                id: "records.import.clear".to_string(),
                label: "清空".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
            UiNode::Button {
                id: "records.import.close".to_string(),
                label: "关闭".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
        ],
    });
    if state.import.busy {
        children.push(UiNode::Progress {
            value: None,
            label: Some("正在处理观鸟记录台账".to_string()),
        });
    }
    if let Some(err) = &state.import.error {
        children.push(UiNode::Text {
            value: err.clone(),
            style: TextStyle::Caption,
            tone: Tone::Danger,
        });
    }
    if let Some(status) = &state.import.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }
    if let (Some(parsed), Some(preview)) =
        (state.import.parsed.as_ref(), state.import.preview.as_ref())
    {
        children.push(UiNode::Section {
            title: "解析摘要".to_string(),
            collapsible: false,
            children: vec![
                UiNode::KeyValue {
                    label: "文件".to_string(),
                    value: parsed.file_name.clone(),
                    mono: false,
                },
                UiNode::KeyValue {
                    label: "来源".to_string(),
                    value: parsed.source.label().to_string(),
                    mono: false,
                },
                UiNode::KeyValue {
                    label: "解析记录".to_string(),
                    value: preview.total_parsed.to_string(),
                    mono: true,
                },
                UiNode::KeyValue {
                    label: "忽略行".to_string(),
                    value: preview.invalid_rows.to_string(),
                    mono: true,
                },
                UiNode::KeyValue {
                    label: "物种数".to_string(),
                    value: preview.unique_species.to_string(),
                    mono: true,
                },
                UiNode::KeyValue {
                    label: "新增".to_string(),
                    value: state
                        .import
                        .host_preview
                        .as_ref()
                        .and_then(|h| h.new_count)
                        .unwrap_or(preview.new_count)
                        .to_string(),
                    mono: true,
                },
                UiNode::KeyValue {
                    label: "重复".to_string(),
                    value: state
                        .import
                        .host_preview
                        .as_ref()
                        .and_then(|h| h.duplicate_imported_count)
                        .unwrap_or(preview.duplicate_imported_count)
                        .to_string(),
                    mono: true,
                },
                UiNode::KeyValue {
                    label: "照片已有".to_string(),
                    value: state
                        .import
                        .host_preview
                        .as_ref()
                        .and_then(|h| h.photo_overlap_count)
                        .unwrap_or(preview.photo_overlap_count)
                        .to_string(),
                    mono: true,
                },
                UiNode::KeyValue {
                    label: "未命中名录".to_string(),
                    value: preview.unmatched_species_rows.to_string(),
                    mono: true,
                },
            ],
        });
        let items: Vec<ListItem> = preview
            .sample_rows
            .iter()
            .take(40)
            .enumerate()
            .map(|(i, (s, local_status))| {
                let badge = state
                    .import
                    .host_preview
                    .as_ref()
                    .and_then(|h| h.status_for(&s.dedup_key))
                    .map(status_label)
                    .unwrap_or_else(|| local_status.label());
                let mut title = if s.latin_name.is_empty() {
                    s.species_cn.clone()
                } else {
                    format!("{} ({})", s.species_cn, s.latin_name)
                };
                if !s.normalized {
                    title.push_str(" 未命中");
                }
                ListItem {
                    id: format!("import.row.{i}"),
                    title,
                    subtitle: Some(format!("{} {} x{}", s.obs_date, s.location_name, s.count)),
                    badge: Some(badge.to_string()),
                    action_id: None,
                }
            })
            .collect();
        children.push(UiNode::List {
            items,
            empty_text: "没有可导入的记录".to_string(),
        });
        for warning in &preview.warnings {
            children.push(UiNode::Text {
                value: warning.clone(),
                style: TextStyle::Caption,
                tone: Tone::Warning,
            });
        }
    }
    if let Some(summary) = &state.import.last_summary {
        let imported = summary.imported.unwrap_or(0);
        let skipped = summary.skipped.unwrap_or(0);
        children.push(UiNode::Text {
            value: format!("导入结果：写入 {imported} 条，跳过 {skipped} 条"),
            style: TextStyle::Caption,
            tone: Tone::Success,
        });
    }
    UiNode::VStack {
        gap: Spacing::Md,
        children,
    }
}

/// 启动全双工 Socket JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let state = Arc::new(Mutex::new(PluginState::default()));
    if let Err(err) = RpcConnection::serve_from_env(move |mut caller, method, params| {
        handle_request_shared(&mut caller, &state, &method, &params)
    }) {
        eprintln!("photo-plugin-records 服务循环异常退出: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeHost {
        calls: Vec<(String, Value)>,
        settings: HashMap<String, Value>,
        observations: Vec<Value>,
        import_preview: Value,
        import_result: Value,
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                calls: Vec::new(),
                settings: HashMap::new(),
                observations: Vec::new(),
                import_preview: json!({
                    "total": 1,
                    "new_count": 1,
                    "duplicate_imported_count": 0,
                    "photo_overlap_count": 0,
                    "rows": [{"dedup_key": "ebird|oxyura leucocephala|2026-12-14|紫金山", "status": "new"}]
                }),
                import_result: json!({"total": 1, "imported": 1, "skipped": 0}),
            }
        }
    }

    impl HostRpc for FakeHost {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            self.calls.push((method.to_string(), params.clone()));
            match method {
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(json!({"value": self.settings.get(key).cloned().unwrap_or(Value::Null)}))
                }
                "host.settings.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.settings.insert(key, value);
                    Ok(Value::Null)
                }
                "host.library.observations" => Ok(json!({"observations": self.observations})),
                "host.records.import" => {
                    let dry_run = params
                        .get("dry_run")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if dry_run {
                        Ok(self.import_preview.clone())
                    } else {
                        Ok(self.import_result.clone())
                    }
                }
                _ => Ok(Value::Null),
            }
        }
    }

    fn sample_observation() -> Value {
        json!({
            "folder": "/photos/nanjing",
            "rel_path": "a.jpg",
            "subject_index": 0,
            "sci_name": "Turdus merula",
            "zh_name": "乌鸫",
            "observed_at": "2026:12:14 07:30:00",
            "lat": 32.06,
            "lng": 118.79,
            "location_name": "江苏省 南京市 玄武区 紫金山",
            "notes": null
        })
    }

    #[test]
    fn test_initialize_and_action_opens_dialog() {
        let mut host = FakeHost::new();
        let mut state = PluginState::default();
        let init = handle_request(&mut host, &mut state, "initialize", &json!({})).unwrap();
        assert_eq!(init.get("protocolVersion").and_then(Value::as_u64), Some(2));
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_EXPORT,
                "event": {"type": "click", "id": ACTION_EXPORT}
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: SLOT_EXPORT_DIALOG.into()
            }]
        );
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_IMPORT,
                "event": {"type": "click", "id": ACTION_IMPORT}
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: SLOT_IMPORT_DIALOG.into()
            }]
        );
    }

    #[test]
    fn test_export_preview_and_generate_effect() {
        let mut host = FakeHost::new();
        host.observations.push(sample_observation());
        let mut state = PluginState::default();
        state.export.scope = "all".to_string();
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_EXPORT_DIALOG,
                "event": {"type": "mount"}
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &parsed.effects[0],
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == "records.export.preview"
        ));
        handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.preview"}),
        )
        .unwrap();
        assert_eq!(state.export.rows.len(), 1);
        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.generate"}),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        let write = effects
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files),
                _ => None,
            })
            .expect("应有 WriteExportFiles 副作用");
        assert_eq!(write.len(), 1);
        assert!(write[0].rel_name.starts_with("观鸟记录_ebird_"));
        let csv = String::from_utf8(write[0].bytes.clone()).unwrap();
        assert!(!csv.contains('"'));
        assert!(csv.starts_with(",Turdus,merula,"));
        assert!(csv.contains("12/14/2026"));
    }

    #[test]
    fn test_export_html_report_via_plugin_and_public_api() {
        let mut host = FakeHost::new();
        host.observations.push(sample_observation());
        let mut state = PluginState::default();
        state.export.format = "html".to_string();
        state.export.scope = "all".to_string();
        handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.preview"}),
        )
        .unwrap();
        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.generate"}),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        let write = effects
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files),
                _ => None,
            })
            .expect("应有 WriteExportFiles 副作用");
        assert_eq!(write.len(), 1);
        assert!(write[0].rel_name.starts_with("观鸟行程报告_"));
        assert!(write[0].rel_name.ends_with(".html"));
        let html = String::from_utf8(write[0].bytes.clone()).unwrap();
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("Turdus merula"));
        assert!(!html.contains("<script"));
        assert!(!html.contains('·'));

        // 同时验证 records 顶层重导出的多维速查公开入口
        let hits = search_species("ptcn", TaxonomyScheme::Default, 3);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].detail.scientific_name, "Alcedo atthis");
    }

    #[test]
    fn test_import_parse_and_commit_effects() {
        let mut host = FakeHost::new();
        let mut state = PluginState::default();
        let dir = std::env::temp_dir();
        let file = dir.join(format!("pitta-records-test-{}.csv", std::process::id()));
        std::fs::write(
            &file,
            "观测日期,中文名,拉丁名,数量,观测点名称\n2026-12-14,乌鸫,Turdus merula,2,紫金山\n",
        )
        .unwrap();
        state.import.path = file.to_string_lossy().to_string();
        handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.import.parse"}),
        )
        .unwrap();
        let _ = std::fs::remove_file(&file);
        assert_eq!(state.import.parsed.as_ref().unwrap().sightings.len(), 1);
        assert!(state.import.host_preview.is_some());
        let preview_tree = render_import_tree(&state);
        let json = serde_json::to_string(&preview_tree).unwrap();
        assert!(json.contains("解析摘要"));
        assert!(json.contains("乌鸫"));

        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.import.commit"}),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        assert!(matches!(
            &effects[0],
            HostEffect::Notify {
                is_error: false,
                ..
            }
        ));
        let commit_call = host
            .calls
            .iter()
            .rev()
            .find(|(method, params)| {
                method == "host.records.import"
                    && params.get("dry_run").and_then(Value::as_bool) == Some(false)
            })
            .expect("应调用 host.records.import 提交");
        let records = commit_call
            .1
            .get("records")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].get("sci_name").and_then(Value::as_str),
            Some("Turdus merula")
        );
        assert_eq!(
            records[0].get("observed_at").and_then(Value::as_str),
            Some("2026-12-14")
        );
    }

    #[test]
    fn test_render_export_tree_contains_controls() {
        let mut state = PluginState::default();
        state.export.loaded = true;
        state.export.rows = vec![export::ExportRow {
            species_cn: "乌鸫".into(),
            species_sci: "Turdus merula".into(),
            species_en: "Common Blackbird".into(),
            count: 2,
            date: "2026-12-14".into(),
            start_time: Some("07:30".into()),
            end_time: Some("07:30".into()),
            duration_min: None,
            lat: Some(32.06),
            lon: Some(118.79),
            location_name: "紫金山".into(),
            province: "江苏省".into(),
            city: String::new(),
            district: String::new(),
            note: None,
        }];
        let json = serde_json::to_string(&render_export_tree(
            &state,
            &json!({"activeFolder": "/photos/nanjing"}),
        ))
        .unwrap();
        assert!(json.contains("records.export.format"));
        assert!(json.contains("records.export.scope"));
        assert!(json.contains("records.export.generate"));
        assert!(json.contains("乌鸫"));
    }

    #[test]
    fn test_export_generate_reentrancy_and_settings_hot_reload() {
        let mut host = FakeHost::new();
        host.observations.push(sample_observation());
        let mut state = PluginState::default();
        // 热更新 ctx.settings 中的 default_export_format
        handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({
                "slotId": SLOT_EXPORT_DIALOG,
                "ctx": { "settings": { "default_export_format": "birdreport" } }
            }),
        )
        .unwrap();
        assert_eq!(state.export.format, "birdreport");
        handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({
                "slotId": SLOT_EXPORT_DIALOG,
                "ctx": { "settings": { "default_export_format": "ebird" } }
            }),
        )
        .unwrap();
        assert_eq!(state.export.format, "ebird");

        // 准备导出行并验证 generate 重入保护
        handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.preview"}),
        )
        .unwrap();
        assert!(
            state
                .export
                .status
                .as_deref()
                .unwrap_or("")
                .contains("地点")
        );

        let r1: UiResponse = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_EXPORT_DIALOG,
                    "event": {"type": "click", "id": "records.export.generate"}
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(r1.effects.len(), 1);
        assert!(state.export.generating);

        // 重入点击应被忽略
        let r2: UiResponse = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_EXPORT_DIALOG,
                    "event": {"type": "click", "id": "records.export.generate"}
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(r2.effects.is_empty());

        // 后台任务完成后 generating 复位
        handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.generate"}),
        )
        .unwrap();
        assert!(!state.export.generating);
    }

    #[test]
    fn test_import_hint_change_clears_cached_preview() {
        let mut host = FakeHost::new();
        let mut state = PluginState::default();
        let parsed = import::parse_checklist_bytes(
            "观测日期,中文名,拉丁名,数量,观测点名称\n2026-12-14,乌鸫,Turdus merula,2,紫金山\n"
                .as_bytes(),
            "test.csv",
            ChecklistSourceHint::Auto,
        )
        .unwrap();
        state.import.preview = Some(preview_local(&parsed));
        state.import.parsed = Some(parsed);

        handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_IMPORT_DIALOG,
                "event": serde_json::to_value(UiEvent::SelectChanged {
                    id: "records.import.hint".into(),
                    value: "ebird".into(),
                }).unwrap()
            }),
        )
        .unwrap();
        assert_eq!(state.import.hint, "ebird");
        assert!(state.import.parsed.is_none());
        assert!(state.import.preview.is_none());
        assert!(state.import.host_preview.is_none());
    }

    #[test]
    fn test_duplex_background_run_does_not_block_ui_render() {
        use photo_plugin::transport::{SocketListener, read_frame, write_frame};
        use std::time::Duration;

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let state = Arc::new(Mutex::new(PluginState::default()));
        {
            let mut guard = lock_state(&state);
            guard.export.loading = true;
            guard.export.settings_loaded = true;
        }
        let state_srv = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            RpcConnection::connect_and_serve(&endpoint, None, move |mut caller, method, params| {
                handle_request_shared(&mut caller, &state_srv, &method, &params)
            })
            .unwrap();
        });
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(s) => break s,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };

        // 1. 下发 background.run（将请求 host.library.observations 并阻塞等待宿主回复）
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 100, "method": "background.run", "params": {"jobId": "records.export.preview"}}),
        )
        .unwrap();
        let obs_req = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(obs_req["method"], "host.library.observations");
        let obs_req_id = obs_req["id"].clone();

        // 2. 在宿主尚未回复 host.library.observations 之前并发发送 ui.render，应立即返回！
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 101, "method": "ui.render", "params": {"slotId": SLOT_EXPORT_DIALOG, "ctx": {"settings": {"default_export_format": "ebird"}}}}),
        )
        .unwrap();
        let render_reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(render_reply["id"], 101);
        assert!(render_reply.get("result").is_some());

        // 3. 回复 host.library.observations，随后 background.run 完成
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": obs_req_id, "result": {"observations": []}}),
        )
        .unwrap();
        let bg_reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(bg_reply["id"], 100);
        assert!(bg_reply.get("result").is_some());

        drop(stream);
        handle.join().unwrap();
    }

    fn extract_generate_button_label(node: &UiNode) -> Option<String> {
        match node {
            UiNode::Button { id, label, .. } if id == "records.export.generate" => {
                Some(label.clone())
            }
            UiNode::VStack { children, .. }
            | UiNode::HStack { children, .. }
            | UiNode::Section { children, .. } => {
                children.iter().find_map(extract_generate_button_label)
            }
            _ => None,
        }
    }

    #[test]
    fn test_export_dialog_submit_button_label_tracks_selected_format_and_generates_xlsx() {
        let mut host = FakeHost::new();
        host.observations.push(sample_observation());
        let mut state = PluginState::default();

        handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.preview"}),
        )
        .unwrap();

        // 默认 ebird -> "导出 CSV"
        let tree_ebird = render_export_tree(&state, &json!({}));
        assert_eq!(
            extract_generate_button_label(&tree_ebird).as_deref(),
            Some("导出 CSV")
        );

        // 切换 html -> "导出 HTML 报告"
        let resp_html: UiResponse = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_EXPORT_DIALOG,
                    "event": serde_json::to_value(UiEvent::SelectChanged {
                        id: "records.export.format".into(),
                        value: "html".into(),
                    }).unwrap()
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            extract_generate_button_label(resp_html.tree.as_ref().unwrap()).as_deref(),
            Some("导出 HTML 报告")
        );

        // 切换 birdreport_xlsx -> "导出记录中心 XLSX"
        let resp_xlsx: UiResponse = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_EXPORT_DIALOG,
                    "event": serde_json::to_value(UiEvent::SelectChanged {
                        id: "records.export.format".into(),
                        value: "birdreport_xlsx".into(),
                    }).unwrap()
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            extract_generate_button_label(resp_xlsx.tree.as_ref().unwrap()).as_deref(),
            Some("导出记录中心 XLSX")
        );

        // 执行导出并验证产出的 XLSX 可被 import.rs 直接往返解析
        let effects_val = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({"jobId": "records.export.generate"}),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects_val).unwrap();
        let files = effects
            .iter()
            .find_map(|e| match e {
                HostEffect::WriteExportFiles { files } => Some(files),
                _ => None,
            })
            .expect("应产出 WriteExportFiles");
        assert_eq!(files.len(), 1);
        assert!(files[0].rel_name.ends_with(".xlsx"));
        let parsed = import::parse_checklist_bytes(
            &files[0].bytes,
            &files[0].rel_name,
            ChecklistSourceHint::Auto,
        )
        .unwrap();
        assert_eq!(parsed.sightings.len(), 1);
        assert_eq!(parsed.sightings[0].latin_name, "Turdus merula");

        // 切回 birdreport -> "导出 CSV"
        let resp_csv: UiResponse = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_EXPORT_DIALOG,
                    "event": serde_json::to_value(UiEvent::SelectChanged {
                        id: "records.export.format".into(),
                        value: "birdreport".into(),
                    }).unwrap()
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            extract_generate_button_label(resp_csv.tree.as_ref().unwrap()).as_deref(),
            Some("导出 CSV")
        );
    }
}

// ── 进程内宿主直调适配器（append-only，不影响独立进程入口）──

struct InProcessHost<'a>(&'a mut dyn FnMut(&str, Value) -> Result<Value, String>);

impl HostRpc for InProcessHost<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        (self.0)(method, params)
    }
}

/// 进程内会话状态（包装插件自身 `PluginState`）。
#[derive(Default)]
pub struct InProcessSession(Mutex<PluginState>);

/// 进程内直调入口：与独立进程 JSON-RPC 服务共用完全一致的 `handle_request_shared`。
pub fn handle_in_process_request(
    session: &InProcessSession,
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let mut host = InProcessHost(host_call);
    handle_request_shared(&mut host, &session.0, method, params)
}
