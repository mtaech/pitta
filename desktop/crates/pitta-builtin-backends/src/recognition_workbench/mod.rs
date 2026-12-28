//! AI 识别工作台进程插件库与 JSON-RPC 2.0 协议分发（ADR 0014 Phase 3）。

use std::sync::{Arc, Mutex};

use photo_plugin::transport::{HostCaller, RpcConnection};
use photo_plugin::{UiContextSnapshot, UiEvent};
use serde_json::{Value, json};

pub mod presentations;
pub mod slots;

pub const PROTOCOL_VERSION: u32 = 2;
pub const JOB_QUICK_IDENTIFY: &str = "quick_identify.run";
const PLUGIN_NAME: &str = "photo-plugin-recognition-workbench";
const PLUGIN_METHODS: [&str; 5] = [
    "initialize",
    "ui.action_presentations",
    "ui.render",
    "ui.event",
    "background.run",
];

pub trait HostRpc {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        HostCaller::request(self, method, params).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct CatalogHit {
    pub taxon_id: Option<i64>,
    pub display_name: String,
    pub cn_name: String,
    pub latin_name: String,
    pub cn_level: String,
    pub ranks: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct QuickIdentifySubject {
    pub index: u32,
    pub display_name: String,
    pub latin_name: String,
    pub confidence: Option<f32>,
    pub bbox: Option<[f32; 4]>,
    pub candidates: Vec<QuickIdentifyCand>,
}

#[derive(Debug, Clone)]
pub struct QuickIdentifyCand {
    pub display_name: String,
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct QuickIdentifyItem {
    pub id: u64,
    pub display_name: String,
    pub source_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub image_png_b64: String,
    pub annotated_png_b64: String,
    pub bbox: Option<[f32; 4]>,
    pub selected_subject: Option<u32>,
    pub taxon_name: Option<String>,
    pub latin_name: Option<String>,
    pub confidence: Option<f32>,
    pub region_display: String,
    pub subjects: Vec<QuickIdentifySubject>,
}

fn parse_bbox_json(v: &Value) -> Option<[f32; 4]> {
    let arr = v.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    let mut out = [0.0f32; 4];
    for (i, item) in arr.iter().enumerate() {
        let f = item.as_f64()? as f32;
        if !f.is_finite() {
            return None;
        }
        out[i] = f;
    }
    Some(out)
}

#[derive(Debug, Clone)]
pub struct PendingQuickIdRequest {
    pub seq: u64,
    pub source: String,
    pub path: Option<String>,
    pub display_name: String,
    pub country: String,
    pub region: String,
    pub classifier_mode: String,
}

#[derive(Debug, Clone)]
pub struct QuickIdentifyState {
    pub initialized: bool,
    pub country: String,
    pub region: String,
    pub classifier_mode: String,
    pub show_bbox: bool,
    pub entries: Vec<QuickIdentifyItem>,
    pub active_id: Option<u64>,
    pub next_id: u64,
    pub last_error: Option<String>,
    pub running: bool,
    pub running_label: Option<String>,
    pub request_seq: u64,
    pub pending_job: Option<PendingQuickIdRequest>,
    pub job_active: bool,
    pub job_started: bool,
    pub job_dispatched_at: Option<std::time::Instant>,
}

impl Default for QuickIdentifyState {
    fn default() -> Self {
        Self {
            initialized: false,
            country: "CN".into(),
            region: String::new(),
            classifier_mode: "auto".into(),
            show_bbox: true,
            entries: Vec::new(),
            active_id: None,
            next_id: 1,
            last_error: None,
            running: false,
            running_label: None,
            request_seq: 0,
            pending_job: None,
            job_active: false,
            job_started: false,
            job_dispatched_at: None,
        }
    }
}

impl QuickIdentifyState {
    pub fn active(&self) -> Option<&QuickIdentifyItem> {
        self.active_id
            .and_then(|id| self.entries.iter().find(|e| e.id == id))
            .or_else(|| self.entries.first())
    }

    pub fn push_from_json(&mut self, val: &Value) {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let subjects: Vec<QuickIdentifySubject> = val["subjects"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|s| QuickIdentifySubject {
                        index: s["index"].as_u64().unwrap_or(0) as u32,
                        display_name: s["display_name"].as_str().unwrap_or("未识别").to_string(),
                        latin_name: s["latin_name"].as_str().unwrap_or("").to_string(),
                        confidence: s["confidence"].as_f64().map(|v| v as f32),
                        bbox: parse_bbox_json(&s["bbox"]),
                        candidates: s["candidates"]
                            .as_array()
                            .map(|cs| {
                                cs.iter()
                                    .map(|c| QuickIdentifyCand {
                                        display_name: c["display_name"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_string(),
                                        confidence: c["confidence"].as_f64().map(|v| v as f32),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let selected_subject = subjects.first().map(|s| s.index);

        let item = QuickIdentifyItem {
            id,
            display_name: val["display_name"]
                .as_str()
                .unwrap_or("识图样本")
                .to_string(),
            source_path: val["source_path"].as_str().map(str::to_string),
            width: val["width"].as_u64().unwrap_or(320) as u32,
            height: val["height"].as_u64().unwrap_or(240) as u32,
            image_png_b64: val["image_png_b64"].as_str().unwrap_or("").to_string(),
            annotated_png_b64: val["annotated_png_b64"].as_str().unwrap_or("").to_string(),
            bbox: parse_bbox_json(&val["bbox"]),
            selected_subject,
            taxon_name: val["taxon_name"].as_str().map(str::to_string),
            latin_name: val["latin_name"].as_str().map(str::to_string),
            confidence: val["confidence"].as_f64().map(|v| v as f32),
            region_display: val["region_display"]
                .as_str()
                .unwrap_or("中国（全国）")
                .to_string(),
            subjects,
        };
        self.entries.insert(0, item);
        self.entries.truncate(16);
        self.active_id = Some(id);
    }
}

#[derive(Debug, Default)]
pub struct WorkbenchState {
    pub quick_identify: QuickIdentifyState,
    pub species_correct_photo: Option<String>,
    pub species_correct_query: String,
    pub species_correct_latin: String,
    pub species_correct_results: Vec<CatalogHit>,
    pub species_correct_results_query: String,
    pub species_correct_selected: usize,
    pub review_delete_armed: Option<(String, u32)>,
    pub review_crop_cache: Option<((String, u32), String)>,
}

fn lock_state(state: &Mutex<WorkbenchState>) -> std::sync::MutexGuard<'_, WorkbenchState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle_request<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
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
    state: &Mutex<WorkbenchState>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "initialize" | "plugin.handshake" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "name": PLUGIN_NAME,
            "methods": PLUGIN_METHODS,
        })),
        "ui.action_presentations" => {
            let action_ids: Vec<String> = params
                .get("actionIds")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let ctx: UiContextSnapshot = params
                .get("ctx")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let recog_state = host.call("host.recognition.state", json!({})).ok();
            let list = presentations::build_presentations(&action_ids, &ctx, recog_state.as_ref());
            Ok(json!({ "presentations": list }))
        }
        "ui.render" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let ctx: UiContextSnapshot = params
                .get("ctx")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let mut guard = lock_state(state);
            let resp = slots::render_slot(host, &mut guard, slot, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "ui.event" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let event = params
                .get("event")
                .cloned()
                .and_then(|v| serde_json::from_value::<UiEvent>(v).ok())
                .unwrap_or(UiEvent::Mount);
            let ctx: UiContextSnapshot = params
                .get("ctx")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let mut guard = lock_state(state);
            let resp = slots::handle_event(host, &mut guard, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "background.run" => handle_background_shared(host, state, params),
        other => Err(format!("未知方法: {other}")),
    }
}

fn handle_background_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<WorkbenchState>,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params
        .get("jobId")
        .or_else(|| params.get("job_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if job_id != JOB_QUICK_IDENTIFY {
        return Ok(json!({ "effects": [] }));
    }

    loop {
        let next_req = {
            let mut guard = lock_state(state);
            let qi = &mut guard.quick_identify;
            qi.job_started = true;
            match qi.pending_job.take() {
                Some(req) => Some(req),
                None => {
                    qi.running = false;
                    qi.running_label = None;
                    qi.job_active = false;
                    qi.job_started = false;
                    qi.job_dispatched_at = None;
                    None
                }
            }
        };
        let Some(req) = next_req else {
            break;
        };

        let _ = host.call(
            "host.task.progress",
            json!({
                "jobId": JOB_QUICK_IDENTIFY,
                "label": format!("正在识别 {}", req.display_name),
                "currentItem": req.display_name,
            }),
        );

        let payload = json!({
            "source": req.source,
            "path": req.path,
            "country": req.country,
            "region": req.region,
            "classifier_mode": req.classifier_mode,
        });
        let outcome = host.call("host.recognition.quick_identify", payload);

        {
            let mut guard = lock_state(state);
            let qi = &mut guard.quick_identify;
            if qi.request_seq == req.seq {
                match outcome {
                    Ok(resp) => {
                        qi.last_error = None;
                        qi.push_from_json(&resp);
                    }
                    Err(err) => {
                        qi.last_error = Some(err);
                    }
                }
            }
            if qi.pending_job.is_none() {
                qi.running = false;
                qi.running_label = None;
                qi.job_active = false;
                qi.job_started = false;
                qi.job_dispatched_at = None;
            }
        }

        let _ = host.call(
            "host.ui.invalidate_slot",
            json!({ "slotId": slots::SLOT_QUICK_IDENTIFY }),
        );
    }

    Ok(json!({ "effects": [] }))
}

pub fn run() {
    let state = Arc::new(Mutex::new(WorkbenchState::default()));
    if let Err(err) = RpcConnection::serve_from_env(move |mut caller, method, params| {
        handle_request_shared(&mut caller, &state, &method, &params)
    }) {
        eprintln!("{PLUGIN_NAME} 服务循环异常退出: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::{HostEffect, PhotoContextSummary, PluginManifest, UiNode, UiResponse};
    use std::path::Path;

    struct MockHost {
        calls: Vec<(String, Value)>,
        recog_state: Value,
        catalog_hits: Value,
    }

    impl MockHost {
        fn new() -> Self {
            let active_photo = json!({
                "rel_path": "egret.jpg",
                "base_name": "egret.jpg",
                "is_image": true,
                "is_non_image": false,
                "recognition_status": "needs_review",
                "taxon_name": "白鹭",
                "latin_name": "Egretta garzetta",
                "taxon_confidence": 55.0,
                "taxon_gap": 3.0,
                "human_verified": false,
                "failure_stage": null,
                "backend_label": "BirdTrace",
                "candidates": [
                    { "display_name": "夜鹭", "latin_name": "Nycticorax nycticorax", "confidence": 52.0 }
                ],
                "highlights": {
                    "is_lifer": true,
                    "first_seen": "2026-12-18",
                    "cn_level": "国家二级",
                    "iucn_code": "LC",
                    "iucn_label": "无危",
                    "iucn_threatened": false
                },
                "subjects": [
                    {
                        "index": 0,
                        "display_name": "白鹭",
                        "latin_name": "Egretta garzetta",
                        "confidence": 55.0,
                        "gap": 3.0,
                        "bbox": [0.1, 0.1, 0.4, 0.4],
                        "source": "auto",
                        "verified": false,
                        "needs_review": true,
                        "candidates": [
                            { "display_name": "夜鹭", "latin_name": "Nycticorax nycticorax", "confidence": 52.0 }
                        ]
                    },
                    {
                        "index": 1,
                        "display_name": "白鹭",
                        "latin_name": "Egretta garzetta",
                        "confidence": 72.0,
                        "gap": 20.0,
                        "bbox": [0.5, 0.2, 0.8, 0.6],
                        "source": "auto",
                        "verified": true,
                        "needs_review": false,
                        "candidates": []
                    }
                ],
                "clusters": [
                    { "species": "白鹭", "indices": [0, 1] }
                ]
            });
            Self {
                calls: Vec::new(),
                recog_state: json!({
                    "config": {
                        "detection_source": "yolo",
                        "recognition_country": "CN",
                        "recognition_region": "福建省",
                        "recognition_classifier_mode": "auto",
                        "tile_detection": "auto",
                        "recognition_max_subjects": 16,
                        "recognition_review_threshold": 60.0,
                        "recognition_review_gap_threshold": 5.0,
                        "recognizer_idle_unload_minutes": 15,
                        "force_overwrite": false
                    },
                    "region_display": "福建省",
                    "is_default_region": false,
                    "countries": [
                        { "code": "CN", "zh": "中国", "en": "China", "label": "中国 (CN)" },
                        { "code": "GLOBAL", "zh": "全球", "en": "Global", "label": "全球（不限地区）" }
                    ],
                    "china_provinces": ["福建省", "浙江省"],
                    "resident": true,
                    "ram_mb": 380,
                    "ram_label": "BirdTrace",
                    "providers": {
                        "detectors": [{ "id": "pitta.detector.bird", "name": "Bird Det", "enabled": true }],
                        "embedders": [],
                        "taxon_indices": [],
                        "specialists": [{ "id": "pitta.classifier.birdtrace", "name": "BirdTrace", "enabled": true }],
                        "catalog_available": true
                    },
                    "review_queue": { "photos": 2, "subjects": 3 },
                    "cluster_species": null,
                    "selected_subject_index": 0,
                    "active_photo": active_photo
                }),
                catalog_hits: json!({
                    "results": [
                        {
                            "taxon_id": 2,
                            "display_name": "白领翡翠",
                            "cn_name": "白领翡翠",
                            "latin_name": "Todiramphus chloris",
                            "cn_level": "Species",
                            "ranks": []
                        }
                    ]
                }),
            }
        }
    }

    impl HostRpc for MockHost {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            self.calls.push((method.to_string(), params.clone()));
            match method {
                "host.recognition.state" => Ok(self.recog_state.clone()),
                "host.recognition.set_config" => {
                    if let Some(country) = params.get("recognition_country") {
                        self.recog_state["config"]["recognition_country"] = country.clone();
                    }
                    if let Some(mode) = params.get("recognition_classifier_mode") {
                        self.recog_state["config"]["recognition_classifier_mode"] = mode.clone();
                    }
                    if let Some(force) = params.get("force_overwrite") {
                        self.recog_state["config"]["force_overwrite"] = force.clone();
                    }
                    Ok(json!({ "ok": true }))
                }
                "host.recognition.subject_crop" => Ok(json!({
                    "image_png_b64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAoMBgQmY9m0AAAAASUVORK5CYII=",
                    "width": 64,
                    "height": 64
                })),
                "host.recognition.mutate_subject" => Ok(json!({ "ok": true })),
                "host.recognition.quick_identify" => Ok(json!({
                    "display_name": "sample.jpg",
                    "source_path": "/tmp/sample.jpg",
                    "width": 200,
                    "height": 150,
                    "image_png_b64": "AAA",
                    "annotated_png_b64": "BBB",
                    "taxon_name": "黑枕黄鹂",
                    "latin_name": "Oriolus chinensis",
                    "confidence": 91.2,
                    "region_display": "福建省",
                    "subjects": []
                })),
                "host.catalog.search" => Ok(self.catalog_hits.clone()),
                "host.task.progress" | "host.ui.invalidate_slot" => Ok(json!({ "ok": true })),
                other => Err(format!("unexpected host call: {other}")),
            }
        }
    }

    fn collect_text(node: &UiNode, out: &mut Vec<String>) {
        match node {
            UiNode::Text { value, .. } => out.push(value.clone()),
            UiNode::Badge { label, .. } => out.push(label.clone()),
            UiNode::Progress { label: Some(l), .. } => out.push(l.clone()),
            UiNode::Button { label, .. } => out.push(label.clone()),
            UiNode::Toggle { label, .. } => out.push(label.clone()),
            UiNode::KeyValue { label, value, .. } => {
                out.push(label.clone());
                out.push(value.clone());
            }
            UiNode::Card {
                title,
                subtitle,
                badges,
                children,
                ..
            } => {
                out.push(title.clone());
                if let Some(s) = subtitle {
                    out.push(s.clone());
                }
                for b in badges {
                    out.push(b.label.clone());
                }
                for ch in children {
                    collect_text(ch, out);
                }
            }
            UiNode::VStack { children, .. }
            | UiNode::HStack { children, .. }
            | UiNode::Section { children, .. }
            | UiNode::Grid { children, .. } => {
                for ch in children {
                    collect_text(ch, out);
                }
            }
            UiNode::ScrollArea { child, .. } => collect_text(child, out),
            UiNode::Split { left, right, .. } => {
                collect_text(left, out);
                collect_text(right, out);
            }
            UiNode::List { items, empty_text } => {
                out.push(empty_text.clone());
                for item in items {
                    out.push(item.title.clone());
                    if let Some(s) = &item.subtitle {
                        out.push(s.clone());
                    }
                    if let Some(b) = &item.badge {
                        out.push(b.clone());
                    }
                }
            }
            _ => {}
        }
    }

    #[test]
    fn test_manifest_parses_and_validates_cleanly() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../external-plugins/pitta.recognition.workbench/plugin.toml");
        let manifest = PluginManifest::from_toml_file(&manifest_path).expect("parse plugin.toml");
        photo_plugin::validate_manifest_extensions(&manifest).expect("validate manifest");
        assert_eq!(manifest.id, "pitta.recognition.workbench");
        assert_eq!(manifest.extensions.len(), 7);
        assert_eq!(manifest.actions.len(), 17);
    }

    #[test]
    fn test_action_presentations_zero_middle_dot_and_dynamic_counts() {
        let mut host = MockHost::new();
        let mut state = WorkbenchState::default();
        let ctx = UiContextSnapshot {
            total_items: 12,
            filtered_items: 12,
            unrecognized_count: 4,
            review_count: 2,
            review_subject_count: 3,
            selected_paths: vec!["a.jpg".into(), "b.jpg".into(), "c.jpg".into()],
            show_bbox: true,
            region_select: false,
            similarity_active: true,
            review_panel_open: true,
            ..Default::default()
        };
        let res = handle_request(
            &mut host,
            &mut state,
            "ui.action_presentations",
            &json!({
                "actionIds": [
                    "recognize_main",
                    "grid_recognize",
                    "ctx_recognize",
                    "preview_bbox",
                    "preview_region",
                    "preview_review",
                    "preview_find_similar",
                    "status_review_queue"
                ],
                "ctx": ctx
            }),
        )
        .unwrap();
        let serialized = res.to_string();
        assert!(!serialized.contains('·'), "严禁使用中点分隔符");
        let arr = res["presentations"].as_array().unwrap();
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "recognize_main" && p["label"] == "AI 识别 4")
        );
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "grid_recognize" && p["label"] == "识别选中 3")
        );
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "ctx_recognize" && p["label"] == "识别选中的 3 张")
        );
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "preview_bbox" && p["checked"] == true)
        );
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "preview_find_similar" && p["checked"] == true)
        );
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "status_review_queue" && p["badgeText"] == "2张 3只")
        );
        assert!(
            arr.iter()
                .any(|p| p["actionId"] == "subject_review" && p["badgeText"] == "3")
        );
        assert!(arr.iter().any(
            |p| p["actionId"] == "recognition_status" && p["label"] == "BirdTrace 380MB 福建省"
        ));
    }

    #[test]
    fn test_all_seven_slots_render_and_dispatch_effects() {
        let mut host = MockHost::new();
        let mut state = WorkbenchState::default();
        let ctx = UiContextSnapshot {
            view_mode: Some("preview".into()),
            total_items: 5,
            filtered_items: 5,
            selected_paths: vec!["egret.jpg".into()],
            selected_subject_index: Some(0),
            active_photo: Some(PhotoContextSummary {
                rel_path: "egret.jpg".into(),
                display_name: "egret.jpg".into(),
                species_cn: Some("白鹭".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        for slot in [
            slots::SLOT_RECOGNIZE_OPTIONS,
            slots::SLOT_RECOGNITION_CARD,
            slots::SLOT_SUBJECT_REVIEW,
            slots::SLOT_RECOGNITION_SETTINGS,
            slots::SLOT_QUICK_IDENTIFY,
            slots::SLOT_SPECIES_CORRECT,
        ] {
            let v = handle_request(
                &mut host,
                &mut state,
                "ui.render",
                &json!({ "slotId": slot, "ctx": ctx }),
            )
            .unwrap();
            let resp: UiResponse = serde_json::from_value(v).unwrap();
            let tree = resp.tree.expect("slot must return UiNode tree");
            let mut texts = Vec::new();
            collect_text(&tree, &mut texts);
            assert!(
                texts.iter().all(|t| !t.contains('·')),
                "slot {slot} 文本包含禁止的中点: {texts:?}"
            );
        }

        // 1. recognize_options 事件：改覆盖开关 + 点开始识别 -> ClosePopover + pipeline.recognize
        let _ = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_RECOGNIZE_OPTIONS,
                "event": { "type": "toggle_changed", "id": "rec_force_overwrite", "checked": true },
                "ctx": ctx
            }),
        )
        .unwrap();
        let start_val = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_RECOGNIZE_OPTIONS,
                "event": { "type": "click", "id": "rec_start" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let start_resp: UiResponse = serde_json::from_value(start_val).unwrap();
        assert!(start_resp.effects.contains(&HostEffect::ClosePopover));
        assert!(start_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::RunHostAction { action_id, args }
            if action_id == "pipeline.recognize" && args["force"] == true
        )));

        // 2. species_correct 检索与提交防陈旧同步刷新
        let _ = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_SPECIES_CORRECT,
                "event": { "type": "text_submitted", "id": "sc_query", "value": "blfc" },
                "ctx": ctx
            }),
        )
        .unwrap();
        assert!(host.calls.iter().any(|(m, p)| {
            m == "host.recognition.mutate_subject"
                && p["op"] == "set_manual_taxon"
                && p["species_name"] == "白领翡翠"
                && p["taxon_id"] == 2
        }));

        // 3. quick_identify 粘贴仅入队并派发 StartBackgroundJob（不阻塞 ui.event），background.run 完成后产出结果
        let paste_v = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_QUICK_IDENTIFY,
                "event": { "type": "click", "id": "quick_id_paste_btn" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let paste_resp: UiResponse = serde_json::from_value(paste_v).unwrap();
        assert!(paste_resp.tree.is_some());
        assert!(paste_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_QUICK_IDENTIFY
        )));
        assert!(
            !host
                .calls
                .iter()
                .any(|(m, _)| m == "host.recognition.quick_identify"),
            "ui.event must never synchronously call host.recognition.quick_identify"
        );
        assert!(state.quick_identify.running);

        let _ = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": JOB_QUICK_IDENTIFY }),
        )
        .unwrap();
        assert!(!state.quick_identify.running);
        assert_eq!(state.quick_identify.entries.len(), 1);
        assert_eq!(
            state.quick_identify.active().unwrap().taxon_name.as_deref(),
            Some("黑枕黄鹂")
        );
    }

    #[test]
    fn ui_event_mount_context_changed_and_effects_clicks_always_return_tree() {
        let mut host = MockHost::new();
        let mut state = WorkbenchState::default();
        let ctx = json!({
            "activeFolder": "/tmp/photos",
            "selectedPaths": ["a.jpg"],
            "activePhoto": {
                "relPath": "a.jpg",
                "fileName": "a.jpg",
                "mediaKind": "image",
                "taxonName": "红隼",
                "latinName": "Falco tinnunculus"
            },
            "reviewCount": 2,
            "reviewSubjectCount": 3,
            "enabledPoints": ["recognize.detector", "recognize.specialist"]
        });

        for slot in [
            slots::SLOT_RECOGNIZE_OPTIONS,
            slots::SLOT_RECOGNITION_CARD,
            slots::SLOT_SUBJECT_REVIEW,
            slots::SLOT_RECOGNITION_SETTINGS,
            slots::SLOT_QUICK_IDENTIFY,
            slots::SLOT_SPECIES_CORRECT,
            slots::SLOT_RECOGNITION_STATUS,
        ] {
            for ev_type in ["mount", "context_changed"] {
                let v = handle_request(
                    &mut host,
                    &mut state,
                    "ui.event",
                    &json!({
                        "slotId": slot,
                        "event": { "type": ev_type },
                        "ctx": ctx
                    }),
                )
                .unwrap();
                let resp: UiResponse = serde_json::from_value(v).unwrap();
                assert!(
                    resp.tree.is_some(),
                    "slot {slot} ui.event({ev_type}) must return non-empty tree"
                );
            }
        }

        // Effects-only clicks on UI slots keep returning tree alongside effects.
        let card_v = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_RECOGNITION_CARD,
                "event": { "type": "click", "id": "card_toggle_bbox" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let card_resp: UiResponse = serde_json::from_value(card_v).unwrap();
        assert!(!card_resp.effects.is_empty());
        assert!(card_resp.tree.is_some());

        let qid_v = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_QUICK_IDENTIFY,
                "event": { "type": "click", "id": "quick_id_pick_btn" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let qid_resp: UiResponse = serde_json::from_value(qid_v).unwrap();
        assert!(qid_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::RunHostAction { action_id, .. } if action_id == "dialog.pick_files"
        )));
        assert!(qid_resp.tree.is_some());

        let cancel_v = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_SPECIES_CORRECT,
                "event": { "type": "click", "id": "sc_cancel" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let cancel_resp: UiResponse = serde_json::from_value(cancel_v).unwrap();
        assert!(cancel_resp.effects.contains(&HostEffect::CloseDialog));
    }

    fn find_segmented<'a>(
        node: &'a UiNode,
        target_id: &str,
    ) -> Option<(&'a str, &'a [photo_plugin::DisabledOption])> {
        match node {
            UiNode::Segmented {
                id,
                value,
                disabled_options,
                ..
            } if id == target_id => Some((value.as_str(), disabled_options.as_slice())),
            UiNode::VStack { children, .. }
            | UiNode::HStack { children, .. }
            | UiNode::Section { children, .. }
            | UiNode::Grid { children, .. }
            | UiNode::Card { children, .. } => {
                children.iter().find_map(|c| find_segmented(c, target_id))
            }
            UiNode::Tabs { tabs, .. } => tabs
                .iter()
                .find_map(|t| find_segmented(&t.content, target_id)),
            UiNode::ScrollArea { child, .. } => find_segmented(child, target_id),
            UiNode::Split { left, right, .. } => {
                find_segmented(left, target_id).or_else(|| find_segmented(right, target_id))
            }
            _ => None,
        }
    }

    #[test]
    fn classifier_mode_disables_uninstalled_models_and_rejects_events() {
        let mut host = MockHost::new();
        // 默认 MockHost 仅安装 BirdTrace，未安装 BioCLIP。
        host.recog_state["config"]["recognition_classifier_mode"] = json!("bioclip");
        let mut state = WorkbenchState::default();
        let ctx = UiContextSnapshot::default();

        // 1. 仅装 BirdTrace：三个槽位均应禁用 "bioclip"，并把原本无效的 "bioclip" 纠正为 "birdtrace"。
        for (slot, seg_id) in [
            (slots::SLOT_RECOGNIZE_OPTIONS, "rec_classifier_mode"),
            (slots::SLOT_RECOGNITION_SETTINGS, "set_classifier_mode"),
            (slots::SLOT_QUICK_IDENTIFY, "quick_id_mode"),
        ] {
            let v = handle_request(
                &mut host,
                &mut state,
                "ui.render",
                &json!({ "slotId": slot, "ctx": ctx }),
            )
            .unwrap();
            let resp: UiResponse = serde_json::from_value(v).unwrap();
            let tree = resp.tree.unwrap();
            let (val, disabled) = find_segmented(&tree, seg_id).expect("segmented exists");
            assert_eq!(
                val, "birdtrace",
                "slot {slot} should fallback bioclip -> birdtrace"
            );
            assert!(
                disabled.iter().any(|d| d.value == "bioclip"),
                "slot {slot} must disable bioclip"
            );
            assert!(
                !disabled.iter().any(|d| d.value == "birdtrace"),
                "slot {slot} must keep birdtrace enabled"
            );
        }

        // 点击被禁用的 "bioclip" 应拒绝修改配置并返回 Warning Toast。
        host.calls.clear();
        let blocked_v = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_RECOGNIZE_OPTIONS,
                "event": { "type": "select_changed", "id": "rec_classifier_mode", "value": "bioclip" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let blocked_resp: UiResponse = serde_json::from_value(blocked_v).unwrap();
        assert!(
            !host
                .calls
                .iter()
                .any(|(m, _)| m == "host.recognition.set_config")
        );
        assert!(
            blocked_resp
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::Notify { is_error: true, .. }))
        );

        // 2. 仅装 BioCLIP（无 BirdTrace）：禁用 "birdtrace"，保留 "bioclip"。
        host.recog_state["providers"]["specialists"] = json!([]);
        host.recog_state["providers"]["embedders"] =
            json!([{ "id": "pitta.classifier.bioclip25", "name": "BioCLIP", "enabled": true }]);
        host.recog_state["providers"]["taxon_indices"] =
            json!([{ "id": "pitta.classifier.bioclip25", "name": "BioCLIP", "enabled": true }]);
        host.recog_state["config"]["recognition_classifier_mode"] = json!("birdtrace");
        let bio_v = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": slots::SLOT_RECOGNIZE_OPTIONS, "ctx": ctx }),
        )
        .unwrap();
        let bio_resp: UiResponse = serde_json::from_value(bio_v).unwrap();
        let bio_tree = bio_resp.tree.unwrap();
        let (val, disabled) = find_segmented(&bio_tree, "rec_classifier_mode").unwrap();
        assert_eq!(val, "bioclip");
        assert!(disabled.iter().any(|d| d.value == "birdtrace"));
        assert!(!disabled.iter().any(|d| d.value == "bioclip"));

        // 3. 同时装 BirdTrace + BioCLIP：全部可用（disabled_options 为空），可切换为 "bioclip"。
        host.recog_state["providers"]["specialists"] =
            json!([{ "id": "pitta.classifier.birdtrace", "name": "BirdTrace", "enabled": true }]);
        let both_v = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": slots::SLOT_RECOGNIZE_OPTIONS, "ctx": ctx }),
        )
        .unwrap();
        let both_resp: UiResponse = serde_json::from_value(both_v).unwrap();
        let both_tree = both_resp.tree.unwrap();
        let (_, disabled) = find_segmented(&both_tree, "rec_classifier_mode").unwrap();
        assert!(disabled.is_empty());

        host.calls.clear();
        let sw_v = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_RECOGNIZE_OPTIONS,
                "event": { "type": "select_changed", "id": "rec_classifier_mode", "value": "bioclip" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let sw_resp: UiResponse = serde_json::from_value(sw_v).unwrap();
        assert!(host.calls.iter().any(|(m, p)| {
            m == "host.recognition.set_config" && p["recognition_classifier_mode"] == "bioclip"
        }));
        let sw_tree = sw_resp.tree.unwrap();
        let (val_after, _) = find_segmented(&sw_tree, "rec_classifier_mode").unwrap();
        assert_eq!(val_after, "bioclip");
    }

    #[test]
    fn quick_identify_background_is_lock_free_nonblocking_and_coalesces_queued_requests() {
        use std::sync::{Arc, Mutex, mpsc};
        use std::time::{Duration, Instant};

        struct BlockingQuickIdHost {
            started_tx: mpsc::Sender<Value>,
            release_rx: mpsc::Receiver<Value>,
            progress_calls: usize,
            invalidated_slots: Vec<String>,
        }

        impl HostRpc for BlockingQuickIdHost {
            fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
                match method {
                    "host.task.progress" => {
                        self.progress_calls += 1;
                        Ok(json!({ "ok": true }))
                    }
                    "host.ui.invalidate_slot" => {
                        if let Some(s) = params.get("slotId").and_then(Value::as_str) {
                            self.invalidated_slots.push(s.to_string());
                        }
                        Ok(json!({ "ok": true }))
                    }
                    "host.recognition.quick_identify" => {
                        let _ = self.started_tx.send(params);
                        self.release_rx
                            .recv_timeout(Duration::from_secs(5))
                            .map_err(|e| e.to_string())
                    }
                    other => Err(format!("unexpected call: {other}")),
                }
            }
        }

        let shared = Arc::new(Mutex::new(WorkbenchState::default()));
        let mut ui_host = MockHost::new();
        let ctx = json!({});

        // 1. 选择 RAW 文件应在 ui.event 内立即返回加载态树 + StartBackgroundJob，不阻塞，不掉 200ms 熔断。
        let t0 = Instant::now();
        let pick_v = handle_request_shared(
            &mut ui_host,
            &shared,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_QUICK_IDENTIFY,
                "event": { "type": "text_submitted", "id": "quick_id_pick_file", "value": "/photos/P1095423.RW2" },
                "ctx": ctx
            }),
        )
        .unwrap();
        assert!(t0.elapsed() < Duration::from_millis(100));
        let pick_resp: UiResponse = serde_json::from_value(pick_v).unwrap();
        assert!(pick_resp.tree.is_some());
        assert!(pick_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_QUICK_IDENTIFY
        )));
        assert!(
            !ui_host
                .calls
                .iter()
                .any(|(m, _)| m == "host.recognition.quick_identify")
        );

        // 2. 启动后台任务线程：模拟正在解码 + 推理阻塞。
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let shared_bg = Arc::clone(&shared);
        let bg_handle = std::thread::spawn(move || {
            let mut bg_host = BlockingQuickIdHost {
                started_tx,
                release_rx,
                progress_calls: 0,
                invalidated_slots: Vec::new(),
            };
            let res = handle_request_shared(
                &mut bg_host,
                &shared_bg,
                "background.run",
                &json!({ "jobId": JOB_QUICK_IDENTIFY }),
            );
            (res, bg_host.progress_calls, bg_host.invalidated_slots)
        });

        let first_payload = started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first_payload["path"], "/photos/P1095423.RW2");

        // 3. 后台推理阻塞期间，并发 ui.render 与切地区事件必须无锁秒回且不重复派发 StartBackgroundJob。
        let t_render = Instant::now();
        let render_v = handle_request_shared(
            &mut ui_host,
            &shared,
            "ui.render",
            &json!({ "slotId": slots::SLOT_QUICK_IDENTIFY, "ctx": ctx }),
        )
        .unwrap();
        assert!(t_render.elapsed() < Duration::from_millis(100));
        let render_resp: UiResponse = serde_json::from_value(render_v).unwrap();
        let mut texts = Vec::new();
        collect_text(&render_resp.tree.unwrap(), &mut texts);
        assert!(texts.iter().any(|t| t.contains("P1095423.RW2")));

        // 放行首次结果写入，使 active().source_path 存在，随后验证已有 job_active 时切换地区不会重复发 StartBackgroundJob。
        release_tx
            .send(json!({
                "display_name": "P1095423.RW2",
                "source_path": "/photos/P1095423.RW2",
                "width": 800,
                "height": 533,
                "image_png_b64": "AAA",
                "annotated_png_b64": "BBB",
                "taxon_name": "灰雁",
                "latin_name": "Anser anser",
                "confidence": 88.0,
                "region_display": "全国",
                "subjects": []
            }))
            .unwrap();
        let (res, progress_calls, invalidated_slots) = bg_handle.join().unwrap();
        res.unwrap();
        assert_eq!(progress_calls, 1);
        assert_eq!(
            invalidated_slots,
            vec![slots::SLOT_QUICK_IDENTIFY.to_string()]
        );

        // 4. 在一次 ui.event + job_active 期间再次触发地区变更：不重复 StartBackgroundJob，后续 background.run 自动排空。
        ui_host.calls.clear();
        let r1: UiResponse = serde_json::from_value(
            handle_request_shared(
                &mut ui_host,
                &shared,
                "ui.event",
                &json!({
                    "slotId": slots::SLOT_QUICK_IDENTIFY,
                    "event": { "type": "select_changed", "id": "quick_id_country", "value": "GLOBAL" },
                    "ctx": ctx
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            r1.effects
                .iter()
                .filter(|e| matches!(e, HostEffect::StartBackgroundJob { .. }))
                .count(),
            1
        );

        let r2: UiResponse = serde_json::from_value(
            handle_request_shared(
                &mut ui_host,
                &shared,
                "ui.event",
                &json!({
                    "slotId": slots::SLOT_QUICK_IDENTIFY,
                    "event": { "type": "select_changed", "id": "quick_id_country", "value": "CN" },
                    "ctx": ctx
                }),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            r2.effects
                .iter()
                .filter(|e| matches!(e, HostEffect::StartBackgroundJob { .. }))
                .count(),
            0,
            "must coalesce while job_active is true instead of cancelling running background.run"
        );
    }

    fn find_first_image<'a>(
        node: &'a UiNode,
    ) -> Option<(
        &'a photo_plugin::ImageSource,
        &'a [photo_plugin::ImageOverlayBox],
    )> {
        match node {
            UiNode::Image {
                source, overlays, ..
            } => Some((source, overlays.as_slice())),
            UiNode::VStack { children, .. }
            | UiNode::HStack { children, .. }
            | UiNode::Section { children, .. }
            | UiNode::Grid { children, .. }
            | UiNode::Card { children, .. } => children.iter().find_map(find_first_image),
            UiNode::Tabs { tabs, .. } => tabs.iter().find_map(|t| find_first_image(&t.content)),
            UiNode::ScrollArea { child, .. } => find_first_image(child),
            UiNode::Split { left, right, .. } => {
                find_first_image(left).or_else(|| find_first_image(right))
            }
            _ => None,
        }
    }

    fn find_card<'a>(node: &'a UiNode, target_id: &str) -> Option<(&'a str, bool)> {
        match node {
            UiNode::Card {
                id, title, active, ..
            } if id == target_id => Some((title.as_str(), *active)),
            UiNode::VStack { children, .. }
            | UiNode::HStack { children, .. }
            | UiNode::Section { children, .. }
            | UiNode::Grid { children, .. }
            | UiNode::Card { children, .. } => {
                children.iter().find_map(|c| find_card(c, target_id))
            }
            UiNode::Tabs { tabs, .. } => tabs.iter().find_map(|t| find_card(&t.content, target_id)),
            UiNode::ScrollArea { child, .. } => find_card(child, target_id),
            UiNode::Split { left, right, .. } => {
                find_card(left, target_id).or_else(|| find_card(right, target_id))
            }
            _ => None,
        }
    }

    #[test]
    fn quick_identify_multi_bird_overlays_match_subject_numbers_and_selection() {
        let mut host = MockHost::new();
        let mut state = WorkbenchState::default();
        let ctx = UiContextSnapshot::default();

        state.quick_identify.push_from_json(&json!({
            "display_name": "flock.jpg",
            "source_path": "/tmp/flock.jpg",
            "width": 1200,
            "height": 800,
            "image_png_b64": "CLEAN_IMG",
            "annotated_png_b64": "BAKED_IMG",
            "taxon_name": "泽鹬",
            "latin_name": "Tringa stagnatilis",
            "confidence": 82.5,
            "region_display": "全国",
            "subjects": [
                {
                    "index": 0,
                    "display_name": "泽鹬",
                    "latin_name": "Tringa stagnatilis",
                    "confidence": 82.5,
                    "bbox": [0.2, 0.3, 0.45, 0.6],
                    "candidates": [
                        { "display_name": "泽鹬", "latin_name": "Tringa stagnatilis", "confidence": 82.5 }
                    ]
                },
                {
                    "index": 1,
                    "display_name": "青脚鹬",
                    "latin_name": "Tringa nebularia",
                    "confidence": 64.0,
                    "bbox": [0.55, 0.35, 0.85, 0.7],
                    "candidates": [
                        { "display_name": "青脚鹬", "latin_name": "Tringa nebularia", "confidence": 64.0 }
                    ]
                }
            ]
        }));

        // 1. 初始渲染：使用干净原图 CLEAN_IMG + 矢量序号框 #1 (active) / #2 (inactive)
        let v1 = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": slots::SLOT_QUICK_IDENTIFY, "ctx": ctx }),
        )
        .unwrap();
        let resp1: UiResponse = serde_json::from_value(v1).unwrap();
        let tree1 = resp1.tree.unwrap();
        let mut texts = Vec::new();
        collect_text(&tree1, &mut texts);
        assert!(texts.iter().all(|t| !t.contains('·')), "严禁中点分隔符");

        let (src1, overlays1) = find_first_image(&tree1).expect("image exists");
        assert!(
            matches!(src1, photo_plugin::ImageSource::Base64Png { data } if data == "CLEAN_IMG")
        );
        assert_eq!(overlays1.len(), 2);
        assert_eq!(overlays1[0].label, "#1");
        assert!(overlays1[0].active);
        assert_eq!(
            overlays1[0].action_id.as_deref(),
            Some("quick_id_select_subj:0")
        );
        assert_eq!(overlays1[1].label, "#2");
        assert!(!overlays1[1].active);
        assert_eq!(overlays1[1].tone, photo_plugin::SemanticTone::Warning);
        assert_eq!(
            overlays1[1].action_id.as_deref(),
            Some("quick_id_select_subj:1")
        );
        assert_eq!(
            find_card(&tree1, "quick_id_primary_card"),
            Some(("#1 泽鹬", true))
        );
        assert_eq!(find_card(&tree1, "quick_subj_0"), Some(("#1 泽鹬", true)));
        assert_eq!(
            find_card(&tree1, "quick_subj_1"),
            Some(("#2 青脚鹬", false))
        );

        // 2. 点击 #2 框或列表项：主卡、矢量框激活态与列表高亮同步切到 #2
        let v2 = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_QUICK_IDENTIFY,
                "event": { "type": "click", "id": "quick_id_select_subj:1" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let resp2: UiResponse = serde_json::from_value(v2).unwrap();
        let tree2 = resp2.tree.unwrap();
        let (_, overlays2) = find_first_image(&tree2).expect("image exists");
        assert!(!overlays2[0].active);
        assert!(overlays2[1].active);
        assert_eq!(
            find_card(&tree2, "quick_id_primary_card"),
            Some(("#2 青脚鹬", true))
        );
        assert_eq!(find_card(&tree2, "quick_subj_0"), Some(("#1 泽鹬", false)));
        assert_eq!(find_card(&tree2, "quick_subj_1"), Some(("#2 青脚鹬", true)));

        // 3. 关闭检测框开关：清空 overlays，仍保留 CLEAN_IMG 避免重解码闪烁
        let v3 = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": slots::SLOT_QUICK_IDENTIFY,
                "event": { "type": "toggle_changed", "id": "quick_id_show_bbox", "checked": false },
                "ctx": ctx
            }),
        )
        .unwrap();
        let resp3: UiResponse = serde_json::from_value(v3).unwrap();
        let tree3 = resp3.tree.unwrap();
        let (src3, overlays3) = find_first_image(&tree3).expect("image exists");
        assert!(
            matches!(src3, photo_plugin::ImageSource::Base64Png { data } if data == "CLEAN_IMG")
        );
        assert!(overlays3.is_empty());
    }
}

// ── 进程内宿主直调适配器（append-only，不影响独立进程入口）──

struct InProcessHost<'a>(&'a mut dyn FnMut(&str, Value) -> Result<Value, String>);

impl HostRpc for InProcessHost<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        (self.0)(method, params)
    }
}

/// 进程内会话状态（包装插件自身 `WorkbenchState`）。
#[derive(Default)]
pub struct InProcessSession(Mutex<WorkbenchState>);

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
