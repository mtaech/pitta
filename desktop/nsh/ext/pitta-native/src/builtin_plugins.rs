//! 内置观鸟插件的进程内执行器（`BuiltinPluginExecutor`）。
//!
//! 将 8 个核心观鸟插件作为原生内置插件（`builtin: true`）直接接入宿主进程内，
//! 复用完全相同的 `PluginRuntime`、`PermissionGuard`、`UiContextSnapshot`、`UiEvent`、
//! `UiResponse`、`HostEffect` 与单槽位熔断器；外部磁盘安装同名 `[process]` 插件时自动优先覆盖。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use nsh_core::JsonValue;
use photo_plugin::host_services::dispatch_host_service_with_permissions;
use photo_plugin::{
    Align, ButtonVariant, HostEffect, PluginError, PluginExecutor, PluginPermission,
    SemanticTone, Spacing, TextStyle, Tone, UiContextSnapshot, UiEvent, UiNode, UiResponse,
};
use pitta_builtin_backends::{
    atlas, birdreport, ebird, footprint, recognition_workbench, records, vision,
};
use serde_json::json;

/// 原生内置的 11 个核心内置插件 `legacy_id` 清单。
pub const BUILTIN_BIRDING_LEGACY_IDS: &[&str] = &[
    "pitta.recognition.workbench",
    "pitta.bundled.birding-atlas",
    "pitta.bundled.footprint-map",
    "pitta.bundled.multimodal-media",
    "pitta.bundled.semantic-vlm",
    "pitta.bundled.denoise-studio",
    "pitta.bundled.birding-records",
    "pitta.bundled.trip-checklist",
    "pitta.bundled.ebird-sync",
    "pitta.bundled.birdreport-sync",
    "pitta.bundled.bird-pose-tagger",
];

/// 判断指定 ID（`legacy_id`）是否属于原生内置观鸟插件。
pub fn is_builtin_legacy_id(legacy_id: &str) -> bool {
    BUILTIN_BIRDING_LEGACY_IDS.contains(&legacy_id)
}

/// 解析内置插件的持久化数据目录（`<config_dir>/plugin-data/<legacy_id>`）。
/// 单元测试环境下隔离到系统临时目录，绝不污染 `~/.config`。
pub fn builtin_data_dir(legacy_id: &str) -> PathBuf {
    let base = if cfg!(test) {
        std::env::temp_dir().join(format!("pitta-builtin-plugin-test-{}", std::process::id()))
    } else {
        photo_config::config_dir().unwrap_or_else(|_| std::env::temp_dir().join("pitta"))
    };
    let dir = base.join("plugin-data").join(legacy_id);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 进程内宿主 RPC 桥：直接调用 `photo_plugin::host_services::dispatch_host_service_with_permissions`。
pub struct InProcessHostRpc {
    plugin_id: String,
    data_dir: PathBuf,
    permissions: Vec<PluginPermission>,
}

impl InProcessHostRpc {
    pub fn new(plugin_id: impl Into<String>, data_dir: PathBuf, permissions: Vec<PluginPermission>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            data_dir,
            permissions,
        }
    }

    pub fn call(&self, method: &str, params: JsonValue) -> Result<JsonValue, String> {
        dispatch_host_service_with_permissions(
            &self.plugin_id,
            &self.data_dir,
            Some(&self.permissions),
            method,
            params,
        )
    }
}

enum BuiltinBackend {
    RecognitionWorkbench(recognition_workbench::InProcessSession),
    BirdingAtlas(atlas::InProcessSession),
    FootprintMap(footprint::InProcessSession),
    MultimodalMedia,
    SemanticVlm,
    DenoiseStudio,
    BirdingRecords(records::InProcessSession),
    TripChecklist,
    EbirdSync(ebird::InProcessSession),
    BirdreportSync(birdreport::InProcessSession),
    BirdPoseTagger(vision::InProcessSession),
}

impl BuiltinBackend {
    fn from_legacy_id(legacy_id: &str) -> Option<Self> {
        match legacy_id {
            "pitta.recognition.workbench" => Some(Self::RecognitionWorkbench(Default::default())),
            "pitta.bundled.birding-atlas" => Some(Self::BirdingAtlas(Default::default())),
            "pitta.bundled.footprint-map" => Some(Self::FootprintMap(Default::default())),
            "pitta.bundled.multimodal-media" => Some(Self::MultimodalMedia),
            "pitta.bundled.semantic-vlm" => Some(Self::SemanticVlm),
            "pitta.bundled.denoise-studio" => Some(Self::DenoiseStudio),
            "pitta.bundled.birding-records" => Some(Self::BirdingRecords(Default::default())),
            "pitta.bundled.trip-checklist" => Some(Self::TripChecklist),
            "pitta.bundled.ebird-sync" => Some(Self::EbirdSync(Default::default())),
            "pitta.bundled.birdreport-sync" => Some(Self::BirdreportSync(Default::default())),
            "pitta.bundled.bird-pose-tagger" => Some(Self::BirdPoseTagger(
                vision::InProcessSession::new("tagger"),
            )),
            _ => None,
        }
    }

    fn dispatch(&self, rpc: &Arc<InProcessHostRpc>, method: &str, params: &JsonValue) -> Result<JsonValue, String> {
        match self {
            Self::RecognitionWorkbench(session) => {
                let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
                recognition_workbench::handle_in_process_request(session, &mut call, method, params)
            }
            Self::BirdingAtlas(session) => {
                let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
                atlas::handle_in_process_request(session, &mut call, method, params)
            }
            Self::FootprintMap(session) => {
                let rpc_cloned = Arc::clone(rpc);
                let call = Arc::new(move |m: &str, p: JsonValue| rpc_cloned.call(m, p));
                footprint::handle_in_process_request(session, call, method, params)
            }
            Self::MultimodalMedia => dispatch_multimodal_media(method, params),
            Self::SemanticVlm => dispatch_semantic_vlm(method, params),
            Self::DenoiseStudio => dispatch_denoise_studio(method, params),
            Self::BirdingRecords(session) => {
                let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
                records::handle_in_process_request(session, &mut call, method, params)
            }
            Self::TripChecklist => dispatch_trip_checklist(method, params),
            Self::EbirdSync(session) => {
                let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
                ebird::handle_in_process_request(session, &mut call, method, params)
            }
            Self::BirdreportSync(session) => {
                let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
                birdreport::handle_in_process_request(session, &mut call, method, params)
            }
            Self::BirdPoseTagger(session) => {
                if method == "ui.render" || method == "ui.event" {
                    return dispatch_bird_pose_tagger_ui(method, params);
                }
                let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
                vision::handle_in_process_request(session, &mut call, method, params)
            }
        }
    }
}

/// 包装内置观鸟插件为标准 `PluginExecutor`，经由 `PluginRuntime` 统一调度与熔断。
pub struct BuiltinPluginExecutor {
    legacy_id: String,
    rpc: Arc<InProcessHostRpc>,
    backend: BuiltinBackend,
}

impl BuiltinPluginExecutor {
    pub fn new(legacy_id: &str, permissions: Vec<PluginPermission>) -> Option<Self> {
        Self::with_data_dir(legacy_id, builtin_data_dir(legacy_id), permissions)
    }

    pub fn with_data_dir(legacy_id: &str, data_dir: PathBuf, permissions: Vec<PluginPermission>) -> Option<Self> {
        let backend = BuiltinBackend::from_legacy_id(legacy_id)?;
        let _ = std::fs::create_dir_all(&data_dir);
        Some(Self {
            legacy_id: legacy_id.to_owned(),
            rpc: Arc::new(InProcessHostRpc::new(legacy_id, data_dir, permissions)),
            backend,
        })
    }

    #[cfg(test)]
    pub fn legacy_id(&self) -> &str {
        &self.legacy_id
    }

    #[cfg(test)]
    pub fn data_dir(&self) -> &Path {
        &self.rpc.data_dir
    }

    /// 直接发起一次进程内 JSON-RPC 请求（如 `tag`、`catalog.lookup`）。
    #[cfg(test)]
    pub fn request(&self, method: &str, params: &JsonValue) -> Result<JsonValue, String> {
        self.backend.dispatch(&self.rpc, method, params)
    }
}

impl PluginExecutor for BuiltinPluginExecutor {
    fn render_slot(
        &self,
        slot_id: &str,
        ctx: &UiContextSnapshot,
        event: Option<&UiEvent>,
    ) -> Result<UiResponse, PluginError> {
        let method = if event.is_some() {
            "ui.event"
        } else {
            "ui.render"
        };
        let params = json!({
            "slotId": slot_id,
            "ctx": ctx,
            "event": event,
        });
        let value = self
            .backend
            .dispatch(&self.rpc, method, &params)
            .map_err(|e| PluginError::RuntimeFault(format!("内置插件 {} 执行失败: {e}", self.legacy_id)))?;
        serde_json::from_value::<UiResponse>(value).map_err(|e| {
            PluginError::RuntimeFault(format!(
                "内置插件 {} 返回非法 UiResponse: {e}",
                self.legacy_id
            ))
        })
    }

    fn run_background(
        &self,
        job_id: &str,
        ctx: &UiContextSnapshot,
    ) -> Result<Vec<HostEffect>, PluginError> {
        let params = json!({
            "jobId": job_id,
            "ctx": ctx,
        });
        let value = self
            .backend
            .dispatch(&self.rpc, "background.run", &params)
            .map_err(|e| PluginError::RuntimeFault(format!("内置插件 {} 后台任务失败: {e}", self.legacy_id)))?;
        if let Some(effects_val) = value.get("effects").cloned() {
            serde_json::from_value::<Vec<HostEffect>>(effects_val).map_err(|e| {
                PluginError::RuntimeFault(format!("内置插件 {} 返回非法 effects: {e}", self.legacy_id))
            })
        } else {
            Ok(Vec::new())
        }
    }

    fn kill_on_ui_timeout(&self) -> bool {
        false
    }
}

/// 便捷构造内置执行器 `Arc`。
pub fn create_builtin_executor(
    legacy_id: &str,
    permissions: Vec<PluginPermission>,
) -> Option<Arc<BuiltinPluginExecutor>> {
    BuiltinPluginExecutor::new(legacy_id, permissions).map(Arc::new)
}

/// 直接在进程内运行 `bird-pose-tagger`（`photo-plugin-vision --mode tagger`）为指定图片打标。
pub fn run_builtin_pose_tagger_on_path(
    image_path: &Path,
    is_bird: bool,
    subject_bbox: Option<[f32; 4]>,
) -> Result<JsonValue, String> {
    let bytes = std::fs::read(image_path).map_err(|e| format!("读取图像失败 {}: {e}", image_path.display()))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let session = vision::InProcessSession::new("tagger");
    let data_dir = builtin_data_dir("pitta.bundled.bird-pose-tagger");
    let rpc = InProcessHostRpc::new(
        "pitta.bundled.bird-pose-tagger",
        data_dir,
        vec![PluginPermission::PhotoRead],
    );
    let mut params = serde_json::Map::new();
    params.insert("is_bird".into(), JsonValue::from(is_bird));
    params.insert("detected_domains".into(), json!(["Aves"]));
    params.insert("image_png_b64".into(), JsonValue::from(b64));
    if let Some([x1, y1, x2, y2]) = subject_bbox {
        params.insert("subject_bbox".into(), json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2 }));
    }
    let mut call = |m: &str, p: JsonValue| rpc.call(m, p);
    vision::handle_in_process_request(&session, &mut call, "tag", &JsonValue::Object(params))
}

fn dispatch_trip_checklist(method: &str, params: &JsonValue) -> Result<JsonValue, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": 2,
            "name": "pitta.bundled.trip-checklist",
            "methods": ["initialize", "ui.render", "ui.event"],
        })),
        "ui.render" | "ui.event" => {
            let slot = params.get("slotId").and_then(JsonValue::as_str).unwrap_or("trip_checklist");
            let resp = UiResponse {
                tree: Some(UiNode::VStack {
                    gap: Spacing::Sm,
                    children: vec![UiNode::Text {
                        value: format!("单日观鸟行程与地区少见度工作台 ({slot})"),
                        style: TextStyle::Caption,
                        tone: Tone::Secondary,
                    }],
                }),
                effects: Vec::new(),
            };
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        other => Err(format!("未知方法: {other}")),
    }
}

fn dispatch_multimodal_media(method: &str, params: &JsonValue) -> Result<JsonValue, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": 2,
            "name": "pitta.bundled.multimodal-media",
            "methods": ["initialize", "ui.render", "ui.event"],
        })),
        "ui.render" => {
            let slot = params.get("slotId").and_then(JsonValue::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(JsonValue::Null);
            let active_photo = ctx.get("activePhoto");
            let active = active_photo
                .and_then(|p| {
                    p.get("displayName")
                        .and_then(JsonValue::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| p.get("relPath").and_then(JsonValue::as_str))
                })
                .filter(|s| !s.is_empty())
                .unwrap_or("未选择媒体");
            let selected = ctx
                .get("selectedPaths")
                .and_then(JsonValue::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let tree = match slot {
                "audio_spectrogram" => UiNode::VStack {
                    gap: Spacing::Sm,
                    children: vec![
                        UiNode::HStack {
                            gap: Spacing::Sm,
                            align: Align::Center,
                            children: vec![
                                UiNode::Text {
                                    value: "声纹与媒体".to_owned(),
                                    style: TextStyle::Title,
                                    tone: Tone::Primary,
                                },
                                UiNode::Badge {
                                    label: "内置".to_owned(),
                                    tone: SemanticTone::Info,
                                },
                            ],
                        },
                        UiNode::Text {
                            value: format!("当前焦点：{active}（已选 {selected} 项）。选择录音文件后可分析鸟鸣声纹。"),
                            style: TextStyle::Caption,
                            tone: Tone::Secondary,
                        },
                        UiNode::Button {
                            id: "audio_recognize".to_owned(),
                            label: "识别鸟鸣".to_owned(),
                            variant: ButtonVariant::Secondary,
                            disabled: selected == 0,
                        },
                    ],
                },
                _ => UiNode::Section {
                    title: "媒体信息".to_owned(),
                    collapsible: true,
                    children: vec![
                        UiNode::KeyValue {
                            label: "当前文件".to_owned(),
                            value: active.to_owned(),
                            mono: false,
                        },
                        UiNode::KeyValue {
                            label: "运行方式".to_owned(),
                            value: "内置（进程内）".to_owned(),
                            mono: false,
                        },
                        UiNode::KeyValue {
                            label: "已选数量".to_owned(),
                            value: selected.to_string(),
                            mono: true,
                        },
                    ],
                },
            };
            serde_json::to_value(UiResponse {
                tree: Some(tree),
                effects: vec![],
            })
            .map_err(|e| e.to_string())
        }
        "ui.event" => {
            let event = params
                .get("event")
                .cloned()
                .and_then(|v| serde_json::from_value::<UiEvent>(v).ok())
                .unwrap_or(UiEvent::Mount);
            let effects = match event {
                UiEvent::Click { id } if id == "audio_recognize" => vec![HostEffect::Notify {
                    message: "已请求鸟鸣声纹分析（内置多模态引擎）".to_owned(),
                    is_error: false,
                }],
                _ => vec![],
            };
            let rendered = dispatch_multimodal_media("ui.render", params)?;
            let mut resp: UiResponse = serde_json::from_value(rendered).map_err(|e| e.to_string())?;
            resp.effects = effects;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        other => Err(format!("multimodal-media 未知方法: {other}")),
    }
}

fn dispatch_semantic_vlm(method: &str, params: &JsonValue) -> Result<JsonValue, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": 2,
            "name": "pitta.bundled.semantic-vlm",
            "methods": ["initialize", "ui.render", "ui.event", "event.hook"],
        })),
        "event.hook" => {
            let event_name = params
                .get("event")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            if event_name == crate::plugins::EVENT_IMPORT_COMPLETED {
                let payload = params.get("payload").unwrap_or(params);
                return Ok(crate::semantic_vlm::on_import_completed_hook(payload));
            }
            Ok(json!({
                "handled": false,
                "skippedReason": "unsubscribed_event",
                "event": event_name,
            }))
        }
        "ui.render" => {
            let slot = params.get("slotId").and_then(JsonValue::as_str).unwrap_or("settings");
            let tree = UiNode::Section {
                title: "轻量多语语义检索引擎 (SigLIP 2)".to_owned(),
                collapsible: slot == "settings",
                children: vec![
                    UiNode::HStack {
                        gap: Spacing::Sm,
                        align: Align::Center,
                        children: vec![
                            UiNode::Badge {
                                label: "内置引擎".to_owned(),
                                tone: SemanticTone::Info,
                            },
                            UiNode::Text {
                                value: "768 维 INT8 双塔向量检索".to_owned(),
                                style: TextStyle::Caption,
                                tone: Tone::Secondary,
                            },
                        ],
                    },
                    UiNode::Text {
                        value: "支持魔搭 ModelScope、HuggingFace 与自定义源按需下载模型，无需安装 BioCLIP。".to_owned(),
                        style: TextStyle::Caption,
                        tone: Tone::Secondary,
                    },
                ],
            };
            serde_json::to_value(UiResponse {
                tree: Some(tree),
                effects: vec![],
            })
            .map_err(|e| e.to_string())
        }
        "ui.event" => {
            let rendered = dispatch_semantic_vlm("ui.render", params)?;
            let resp: UiResponse = serde_json::from_value(rendered).map_err(|e| e.to_string())?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        other => Err(format!("semantic-vlm 未知方法: {other}")),
    }
}

fn dispatch_denoise_studio(method: &str, params: &JsonValue) -> Result<JsonValue, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": 2,
            "name": "pitta.bundled.denoise-studio",
            "methods": ["initialize", "ui.render", "ui.event"],
        })),
        "ui.render" => {
            let slot = params.get("slotId").and_then(JsonValue::as_str).unwrap_or("denoise");
            let tree = UiNode::Section {
                title: "DeepPRIME 观鸟降噪工作台".to_owned(),
                collapsible: slot == "settings",
                children: vec![
                    UiNode::HStack {
                        gap: Spacing::Sm,
                        align: Align::Center,
                        children: vec![
                            UiNode::Badge {
                                label: "内置引擎".to_owned(),
                                tone: SemanticTone::Info,
                            },
                            UiNode::Text {
                                value: "光学羽丝保护 + SCUNet PSNR/GAN 双引擎".to_owned(),
                                style: TextStyle::Caption,
                                tone: Tone::Secondary,
                            },
                        ],
                    },
                    UiNode::Text {
                        value: "支持 1:1 鸟眼分屏放大镜、主体羽化保护蒙版、散景柔化与 HF 镜像按需下载。".to_owned(),
                        style: TextStyle::Caption,
                        tone: Tone::Secondary,
                    },
                ],
            };
            serde_json::to_value(UiResponse {
                tree: Some(tree),
                effects: vec![],
            })
            .map_err(|e| e.to_string())
        }
        "ui.event" => {
            let rendered = dispatch_denoise_studio("ui.render", params)?;
            let resp: UiResponse = serde_json::from_value(rendered).map_err(|e| e.to_string())?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        other => Err(format!("denoise-studio 未知方法: {other}")),
    }
}

fn dispatch_bird_pose_tagger_ui(method: &str, params: &JsonValue) -> Result<JsonValue, String> {
    let slot = params.get("slotId").and_then(JsonValue::as_str).unwrap_or("pose_in_flight");
    let tree = UiNode::Section {
        title: "鸟类姿态标签（飞版）".to_owned(),
        collapsible: true,
        children: vec![
            UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Center,
                children: vec![
                    UiNode::Badge {
                        label: "内置标签器".to_owned(),
                        tone: SemanticTone::Info,
                    },
                    UiNode::Text {
                        value: format!("槽位：{slot}"),
                        style: TextStyle::Caption,
                        tone: Tone::Secondary,
                    },
                ],
            },
            UiNode::Text {
                value: "基于视觉几何在进程内自动识别飞版姿态，可由外部模型包覆盖升级。".to_owned(),
                style: TextStyle::Caption,
                tone: Tone::Secondary,
            },
            UiNode::Button {
                id: "run_pose_tagger".to_owned(),
                label: "为选中照片打飞版标签".to_owned(),
                variant: ButtonVariant::Primary,
                disabled: false,
            },
        ],
    };
    let effects = if method == "ui.event" {
        let ev = params
            .get("event")
            .cloned()
            .and_then(|v| serde_json::from_value::<UiEvent>(v).ok());
        match ev {
            Some(UiEvent::Click { id }) if id == "run_pose_tagger" => vec![HostEffect::Notify {
                message: "已触发飞版姿态打标".to_owned(),
                is_error: false,
            }],
            Some(UiEvent::Click { id }) if id == "filter" => vec![HostEffect::RunHostAction {
                action_id: "filter.set".to_owned(),
                args: json!({
                    "tag": photo_domain::TAG_KEY_IN_FLIGHT,
                    "toggle_tag": true,
                }),
            }],
            _ => vec![],
        }
    } else {
        vec![]
    };
    serde_json::to_value(UiResponse {
        tree: Some(tree),
        effects,
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builtin_executor_accessors_and_initialize() {
        let exec = BuiltinPluginExecutor::new(
            "pitta.bundled.birding-atlas",
            vec![PluginPermission::UiPanel, PluginPermission::PhotoRead],
        )
        .expect("atlas builtin exists");
        assert_eq!(exec.legacy_id(), "pitta.bundled.birding-atlas");
        assert!(exec.data_dir().exists());
        let init = exec.request("initialize", &json!({})).expect("initialize ok");
        assert_eq!(init["protocolVersion"].as_u64(), Some(2));
    }
}
