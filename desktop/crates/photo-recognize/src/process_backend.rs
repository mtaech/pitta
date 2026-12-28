//! 原生进程插件识别后端：`process` 驱动把检测 / 分类推理交给插件进程。
//!
//! 宿主通过 [`photo_plugin::SharedProcessClient`]（共享进程池）以 JSON-RPC 调用插件：
//! `detect` 返回原始检测框与粗类名；`classify` 返回物种结论与候选。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::DynamicImage;
use photo_domain::{BBox, RecognitionFailureStage, TaxonCandidate, TaxonMatch};
use photo_plugin::{ExtensionBinding, ExtensionPointId, PluginPermission, SharedProcessClient};
use serde::Deserialize;
use serde_json::json;

use crate::RecognizeError;
use crate::classifier::{
    Classified, Classifier, ClassifierCapabilities, ClassifierKind, StandaloneGuardConfig,
};
use crate::detect::{Candidate, Detector, DetectorCaps, LetterBoxMeta};

/// 将整张图片编码为 PNG。宿主不再按 bbox 预裁剪，归一化框随请求原样交给插件处理。
pub(crate) fn encode_full_image(img: &DynamicImage) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    if img.write_to(&mut cursor, image::ImageFormat::Png).is_err() {
        return Vec::new();
    }
    out
}

fn encode_f32_b64(data: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(data.len() * 4);
    for value in data {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    BASE64.encode(&bytes)
}

fn table_f32(value: &toml::Value) -> Option<f32> {
    match value {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

/// 读取扩展声明的路由参数：优先 `[extensions.routing]` 表，其次兼容旧的扁平键。
fn routing_f32(binding: &ExtensionBinding, key: &str) -> Option<f32> {
    binding
        .decl
        .get_table("routing")
        .and_then(|table| table.get(key))
        .and_then(table_f32)
        .or_else(|| binding.decl.get_f32(key))
}

fn routing_bool(binding: &ExtensionBinding, key: &str) -> Option<bool> {
    binding
        .decl
        .get_table("routing")
        .and_then(|table| table.get(key))
        .and_then(toml::Value::as_bool)
        .or_else(|| binding.decl.get_bool(key))
}

/// 进程分类器的资产版本：优先从映射表读出类别数，否则回退到插件清单版本。
fn process_asset_version(plugin_id: &str, binding: &ExtensionBinding) -> Option<String> {
    let dir = binding.install_dir.as_ref()?;
    if let Some(map_rel) = binding.decl.map_file() {
        let mut candidates = vec![dir.join(map_rel)];
        if let Some(builtin) = photo_plugin::recognition_host_context().builtin_data_dir {
            candidates.push(builtin.join("taxon").join(map_rel));
            candidates.push(builtin.join(map_rel));
        }
        for path in candidates {
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                if let Some(n) = value.get("num_classes").and_then(serde_json::Value::as_u64) {
                    return Some(format!("{plugin_id}:{n}"));
                }
                if let Some(entries) = value.get("entries").and_then(serde_json::Value::as_array) {
                    return Some(format!("{plugin_id}:{}", entries.len()));
                }
                if let Some(classes) = value.get("classes").and_then(serde_json::Value::as_array) {
                    return Some(format!("{plugin_id}:{}", classes.len()));
                }
            }
        }
    }
    photo_plugin::PluginManifest::from_toml_file(&dir.join("plugin.toml"))
        .ok()
        .map(|manifest| format!("{plugin_id}:{}", manifest.version))
        .or_else(|| Some(format!("{plugin_id}:builtin")))
}

enum DetectorTransport {
    Process(SharedProcessClient),
    BuiltinBroker {
        plugin_id: String,
        plugin_dir: std::path::PathBuf,
    },
}

enum ClassifierTransport {
    Process(SharedProcessClient),
    BuiltinBroker {
        plugin_id: String,
        plugin_dir: std::path::PathBuf,
        mode: String,
    },
}

pub(crate) fn process_client_with_permissions(
    plugin_id: &str,
    binding: &ExtensionBinding,
    permissions: Option<&[PluginPermission]>,
) -> Result<SharedProcessClient, RecognizeError> {
    let dir = binding
        .install_dir
        .as_ref()
        .ok_or_else(|| RecognizeError::ModelLoad(format!("进程插件 {plugin_id} 缺少安装目录")))?;
    let decl = binding.process.clone().ok_or_else(|| {
        RecognizeError::ModelLoad(format!("进程插件 {plugin_id} 缺少 [process] 配置"))
    })?;
    Ok(photo_plugin::shared_process_client(
        plugin_id,
        dir,
        decl,
        permissions.map(|list| list.to_vec()),
    ))
}

#[derive(Deserialize)]
struct DetectorResponse {
    #[serde(default)]
    candidates: Vec<DetectorCandidate>,
}

#[derive(Deserialize)]
struct DetectorCandidate {
    bbox: [f32; 4],
    score: f32,
    #[serde(default)]
    class: Option<String>,
}

pub struct ProcessDetector {
    transport: DetectorTransport,
    caps: DetectorCaps,
    pad_value: f32,
    is_bird_specialist: bool,
    rescue_input_size: Option<u32>,
}

impl ProcessDetector {
    #[cfg(all(test, unix))]
    pub fn from_binding(
        plugin_id: &str,
        binding: &ExtensionBinding,
    ) -> Result<Self, RecognizeError> {
        Self::from_binding_with_permissions(plugin_id, binding, None)
    }

    pub fn from_binding_with_permissions(
        plugin_id: &str,
        binding: &ExtensionBinding,
        permissions: Option<&[PluginPermission]>,
    ) -> Result<Self, RecognizeError> {
        let transport = if binding.decl.driver.as_deref() == Some("builtin_broker") {
            let dir = binding.install_dir.clone().ok_or_else(|| {
                RecognizeError::ModelLoad(format!("内置插件 {plugin_id} 缺少模型目录"))
            })?;
            DetectorTransport::BuiltinBroker {
                plugin_id: plugin_id.to_string(),
                plugin_dir: dir,
            }
        } else {
            DetectorTransport::Process(process_client_with_permissions(
                plugin_id,
                binding,
                permissions,
            )?)
        };
        let provided: Vec<String> = binding.decl.provided_classes();
        let input_size = binding.decl.get_u32("input_size").unwrap_or(640);
        let standalone_min_score = binding.decl.get_f32("standalone_min_score").unwrap_or(0.45);
        let pad_value = binding
            .decl
            .get_f32("pad_value")
            .unwrap_or(crate::detect::LETTERBOX_PAD_VAL);
        let is_bird_specialist = binding
            .decl
            .get_bool("is_bird_specialist")
            .unwrap_or_else(|| {
                !provided.is_empty()
                    && provided.iter().any(|c| c == "bird")
                    && provided
                        .iter()
                        .all(|c| matches!(c.as_str(), "bird" | "mammal" | "animal"))
            });
        let rescue_input_size = match binding.decl.get_i64("rescue_input_size") {
            Some(v) if v <= 0 => None,
            Some(v) => Some((v as u32).clamp(input_size.max(32), 4096)),
            None if is_bird_specialist => {
                Some(crate::detect::DEFAULT_RESCUE_INPUT_SIZE.max(input_size.max(32)))
            }
            None => None,
        };
        Ok(Self {
            transport,
            caps: DetectorCaps {
                plugin_id: plugin_id.to_string(),
                input_size,
                provided_classes: provided.into(),
                standalone_min_score,
            },
            pad_value,
            is_bird_specialist,
            rescue_input_size,
        })
    }
}

impl Detector for ProcessDetector {
    fn caps(&self) -> &DetectorCaps {
        &self.caps
    }

    fn pad_value(&self) -> f32 {
        self.pad_value
    }

    fn is_bird_specialist_detector(&self) -> bool {
        self.is_bird_specialist
    }

    fn rescue_input_size(&self) -> Option<u32> {
        self.rescue_input_size
    }

    fn detect_rescue_letterbox(
        &mut self,
        input: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
        include_weak_aerial: bool,
    ) -> Result<Vec<crate::detect::RescueCandidate>, RecognizeError> {
        let per_channel = input.len() / 3;
        let side = (per_channel as f64).sqrt().round() as usize;
        let input_size = if side >= 32 && 3 * side * side == input.len() {
            side as u32
        } else {
            self.caps.input_size.max(32)
        };
        let payload = json!({
            "input": "letterbox",
            "input_size": input_size,
            "data_b64": encode_f32_b64(input),
            "score_floor": score_floor,
            "rescue": true,
            "include_weak_aerial": include_weak_aerial,
            "pad_x": meta.pad_x,
            "pad_y": meta.pad_y,
            "scaled_w": meta.scaled_w,
            "scaled_h": meta.scaled_h,
        });
        let result = match &self.transport {
            DetectorTransport::Process(client) => client
                .request("detect", payload)
                .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?,
            DetectorTransport::BuiltinBroker {
                plugin_id,
                plugin_dir,
            } => photo_plugin::broker::handle_inference(
                plugin_id,
                plugin_dir,
                "host.inference.vision.detect",
                payload,
            )
            .map_err(RecognizeError::ModelLoad)?,
        };
        parse_rescue_detector_response(result, meta, include_weak_aerial)
    }

    fn detect_letterbox(
        &mut self,
        input: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
    ) -> Result<Vec<Candidate>, RecognizeError> {
        let input_size = self.caps.input_size.max(32);
        let payload = json!({
            "input": "letterbox",
            "input_size": input_size,
            "data_b64": encode_f32_b64(input),
            "score_floor": score_floor,
            "pad_x": meta.pad_x,
            "pad_y": meta.pad_y,
            "scaled_w": meta.scaled_w,
            "scaled_h": meta.scaled_h,
        });
        let result = match &self.transport {
            DetectorTransport::Process(client) => client
                .request("detect", payload)
                .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?,
            DetectorTransport::BuiltinBroker {
                plugin_id,
                plugin_dir,
            } => photo_plugin::broker::handle_inference(
                plugin_id,
                plugin_dir,
                "host.inference.vision.detect",
                payload,
            )
            .map_err(RecognizeError::ModelLoad)?,
        };
        let parsed: DetectorResponse = serde_json::from_value(result)
            .map_err(|e| RecognizeError::ModelLoad(format!("进程检测器返回格式错误: {e}")))?;
        let mut out = Vec::new();
        for c in parsed.candidates {
            let class_name = c.class.as_deref().unwrap_or("animal");
            let class_id = crate::detect::coarse_class_id(class_name).unwrap_or(0);
            if let Some(bbox) = meta.unmap_box(c.bbox[0], c.bbox[1], c.bbox[2], c.bbox[3]) {
                out.push(Candidate {
                    bbox,
                    score: c.score,
                    class_id,
                    clipped_at_seam: false,
                });
            }
        }
        Ok(out)
    }
}

fn parse_rescue_detector_response(
    result: serde_json::Value,
    meta: LetterBoxMeta,
    include_weak_aerial: bool,
) -> Result<Vec<crate::detect::RescueCandidate>, RecognizeError> {
    let parsed: DetectorResponse = serde_json::from_value(result)
        .map_err(|e| RecognizeError::ModelLoad(format!("进程检测器补救结果格式错误: {e}")))?;
    let bird_id = crate::detect::coarse_class_id("bird").unwrap_or(1);
    let mut out = Vec::new();
    for c in parsed.candidates {
        let Some(bbox) = meta.unmap_box(c.bbox[0], c.bbox[1], c.bbox[2], c.bbox[3]) else {
            continue;
        };
        let class_name = c.class.as_deref().unwrap_or("");
        if let Some(weak_name) = crate::detect::match_weak_aerial_class(class_name) {
            if include_weak_aerial {
                out.push(crate::detect::RescueCandidate {
                    bbox,
                    score: c.score,
                    kind: crate::detect::RescueCandidateKind::WeakAerial(weak_name),
                    clipped_at_seam: false,
                });
            }
        } else if crate::detect::coarse_class_id(class_name) == Some(bird_id) {
            out.push(crate::detect::RescueCandidate {
                bbox,
                score: c.score,
                kind: crate::detect::RescueCandidateKind::Bird,
                clipped_at_seam: false,
            });
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
struct ClassifyResponse {
    #[serde(default)]
    taxon: Option<TaxonMatch>,
    #[serde(default)]
    #[serde(alias = "classIndex")]
    class_index: Option<u32>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default)]
    candidates: Vec<TaxonCandidate>,
    #[serde(default)]
    failure: Option<String>,
}

pub struct ProcessClassifier {
    transport: ClassifierTransport,
    plugin_id: String,
    caps: ClassifierCapabilities,
    region: String,
    direct_min_det_score: f32,
    verify_below_confidence: f32,
    asset_version: Option<String>,
    bif_prototypes: Option<crate::semantic::BifPrototypes>,
}

impl ProcessClassifier {
    #[cfg(all(test, unix))]
    pub fn from_binding(
        plugin_id: &str,
        binding: &ExtensionBinding,
        point: ExtensionPointId,
    ) -> Result<Self, RecognizeError> {
        Self::from_binding_with_region_and_permissions(plugin_id, binding, point, "", None)
    }

    pub fn from_binding_with_region_and_permissions(
        plugin_id: &str,
        binding: &ExtensionBinding,
        point: ExtensionPointId,
        region: &str,
        permissions: Option<&[PluginPermission]>,
    ) -> Result<Self, RecognizeError> {
        let transport = if binding.decl.driver.as_deref() == Some("builtin_broker") {
            let dir = binding.install_dir.clone().ok_or_else(|| {
                RecognizeError::ModelLoad(format!("内置插件 {plugin_id} 缺少模型目录"))
            })?;
            let mode = if point == ExtensionPointId::RecognizeSpecialist {
                "birdtrace".to_string()
            } else {
                "bioclip".to_string()
            };
            ClassifierTransport::BuiltinBroker {
                plugin_id: plugin_id.to_string(),
                plugin_dir: dir,
                mode,
            }
        } else {
            ClassifierTransport::Process(process_client_with_permissions(
                plugin_id,
                binding,
                permissions,
            )?)
        };
        let domains = binding.decl.domains();
        let trigger_classes = binding.decl.trigger_classes();
        let priority = binding.decl.priority.unwrap_or(100);
        let can_verify_coarse = routing_bool(binding, "can_verify_coarse").unwrap_or(false);
        let direct_min_det_score = routing_f32(binding, "direct_min_det_score")
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .unwrap_or(0.60);
        let verify_below_confidence = routing_f32(binding, "verify_below_confidence")
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
            .unwrap_or(85.0);
        let guard = StandaloneGuardConfig {
            min_det_score: routing_f32(binding, "standalone_min_det_score")
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.05, 0.99))
                .unwrap_or(0.45),
            min_confidence: routing_f32(binding, "standalone_min_confidence")
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.0, 100.0))
                .unwrap_or(55.0),
            allow_whole_image_fallback: routing_bool(binding, "standalone_allow_whole_image")
                .unwrap_or(false),
        };
        let kind = if point == ExtensionPointId::RecognizeSpecialist {
            ClassifierKind::DomainSpecialist {
                domains,
                trigger_classes,
                priority,
            }
        } else {
            ClassifierKind::GeneralOpenSet {
                embed_space: binding.decl.embed_space().unwrap_or("process").to_string(),
            }
        };
        Ok(Self {
            transport,
            plugin_id: plugin_id.to_string(),
            caps: ClassifierCapabilities {
                plugin_id: plugin_id.to_string(),
                backend_id: "process".to_string(),
                kind,
                can_verify_coarse,
                guard,
            },
            region: region.to_string(),
            direct_min_det_score,
            verify_below_confidence,
            asset_version: process_asset_version(plugin_id, binding),
            bif_prototypes: {
                let dim = binding
                    .decl
                    .dim()
                    .map(|d| d as usize)
                    .filter(|&d| d > 0)
                    .unwrap_or(1024);
                let mut dirs: Vec<std::path::PathBuf> = Vec::new();
                if let Some(install_dir) = &binding.install_dir {
                    dirs.push(install_dir.clone());
                }
                if let Some(builtin) = photo_plugin::recognition_host_context().builtin_data_dir {
                    dirs.push(builtin.clone());
                    dirs.push(builtin.join("taxon"));
                }
                let refs: Vec<&std::path::Path> =
                    dirs.iter().map(std::path::PathBuf::as_path).collect();
                crate::semantic::load_bif_prototypes_from_dirs(&refs, dim)
            },
        })
    }
    fn classify_encoded(
        &mut self,
        image_png_b64: &str,
        width: u32,
        height: u32,
        bbox: BBox,
    ) -> Result<Classified, RecognizeError> {
        let result = match &self.transport {
            ClassifierTransport::Process(client) => client
                .request(
                    "classify",
                    json!({
                        "image_png_b64": image_png_b64,
                        "bbox": [bbox.x1, bbox.y1, bbox.x2, bbox.y2],
                        "width": width,
                        "height": height,
                        "region": self.region,
                    }),
                )
                .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?,
            ClassifierTransport::BuiltinBroker {
                plugin_id,
                plugin_dir,
                mode,
            } => photo_plugin::broker::handle_inference(
                plugin_id,
                plugin_dir,
                "host.inference.vision.classify",
                json!({
                    "mode": mode,
                    "image_png_b64": image_png_b64,
                    "bbox": [bbox.x1, bbox.y1, bbox.x2, bbox.y2],
                    "width": width,
                    "height": height,
                    "region": self.region,
                }),
            )
            .map_err(RecognizeError::ModelLoad)?,
        };
        let parsed: ClassifyResponse = serde_json::from_value(result)
            .map_err(|e| RecognizeError::ModelLoad(format!("进程分类器返回格式错误: {e}")))?;
        let failure = match parsed.failure.as_deref() {
            Some("classification") => RecognitionFailureStage::Classification,
            Some("mapping") => RecognitionFailureStage::Mapping,
            Some("none") | None => RecognitionFailureStage::None,
            Some(_) => RecognitionFailureStage::Classification,
        };
        Ok(Classified {
            taxon: parsed.taxon,
            class_index: parsed.class_index,
            confidence: parsed.confidence,
            candidates: parsed.candidates,
            failure,
            backend_plugin_id: Some(self.plugin_id.clone()),
        })
    }
}

impl Classifier for ProcessClassifier {
    fn classify(
        &mut self,
        _catalog: &crate::catalog::CatalogDb,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Classified, RecognizeError> {
        let image_png_b64 = BASE64.encode(encode_full_image(img));
        self.classify_encoded(&image_png_b64, img.width(), img.height(), bbox)
    }

    fn classify_batch(
        &mut self,
        _catalog: &crate::catalog::CatalogDb,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Vec<Result<Classified, RecognizeError>> {
        if bboxes.is_empty() {
            return Vec::new();
        }
        // 多主体同一张图只编码一次 PNG + Base64，避免每个 bbox 重复压图。
        let image_png_b64 = BASE64.encode(encode_full_image(img));
        let (width, height) = (img.width(), img.height());
        bboxes
            .iter()
            .map(|&bbox| self.classify_encoded(&image_png_b64, width, height, bbox))
            .collect()
    }

    fn backend(&self) -> &'static str {
        "process"
    }

    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn capabilities(&self) -> ClassifierCapabilities {
        self.caps.clone()
    }

    fn direct_min_det_score(&self) -> f32 {
        self.direct_min_det_score
    }

    fn verify_below_confidence(&self) -> f32 {
        self.verify_below_confidence
    }

    fn asset_version(&self) -> Option<String> {
        self.asset_version.clone()
    }

    fn score_bif_margin_of(&self, embedding: &[f32]) -> Option<f32> {
        self.bif_prototypes
            .as_ref()
            .and_then(|prototypes| prototypes.score_margin(embedding))
    }

    fn embed_region(
        &mut self,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Option<Vec<f32>>, RecognizeError> {
        let image_png_b64 = BASE64.encode(encode_full_image(img));
        let result = match &self.transport {
            ClassifierTransport::Process(client) => client
                .request(
                    "embed",
                    json!({
                        "image_png_b64": image_png_b64,
                        "bbox": [bbox.x1, bbox.y1, bbox.x2, bbox.y2],
                        "width": img.width(),
                        "height": img.height(),
                        "region": self.region,
                    }),
                )
                .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?,
            ClassifierTransport::BuiltinBroker {
                plugin_id,
                plugin_dir,
                mode,
            } => photo_plugin::broker::handle_inference(
                plugin_id,
                plugin_dir,
                "host.inference.vision.embed",
                json!({
                    "mode": mode,
                    "image_png_b64": image_png_b64,
                    "bbox": [bbox.x1, bbox.y1, bbox.x2, bbox.y2],
                    "width": img.width(),
                    "height": img.height(),
                    "region": self.region,
                }),
            )
            .map_err(RecognizeError::ModelLoad)?,
        };
        let vector: Option<Vec<f32>> = serde_json::from_value(
            result
                .get("vector")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        )
        .map_err(|e| RecognizeError::ModelLoad(format!("进程分类器返回向量格式错误: {e}")))?;
        Ok(vector)
    }

    fn region_filter_active(&self) -> bool {
        !self.region.trim().is_empty()
    }

    fn set_region(&mut self, region: &str) -> bool {
        self.region = region.to_string();
        self.region_filter_active()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::classifier::Classifier;
    use crate::detect::Detector;
    use std::os::unix::fs::PermissionsExt;

    fn write_plugin(dir: &std::path::Path, toml: &str, script: &str) {
        std::fs::write(dir.join("plugin.toml"), toml).unwrap();
        let path = dir.join("plugin.py");
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
    }

    fn binding_with_process(dir: &std::path::Path) -> ExtensionBinding {
        let toml_src = format!(
            r#"
schema = 1
id = "org.example.proc"
name = "进程识别示例"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
embed_space = "proc-test"
"#
        );
        let manifest = photo_plugin::PluginManifest::from_toml_str(&toml_src).unwrap();
        ExtensionBinding {
            plugin_id: manifest.id.clone(),
            plugin_name: manifest.name.clone(),
            decl: manifest.extensions[0].clone(),
            process: manifest.process.clone(),
            install_dir: Some(dir.to_path_buf()),
        }
    }

    fn python_echo_script() -> &'static str {
        r#"#!/usr/bin/env python3
import socket, struct, json, os
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
import base64
def validate_image_request(req):
    params = req.get('params') or {}
    if params.get('image_png_b64'):
        raw = base64.b64decode(params['image_png_b64'])
    else:
        raw = bytes(params.get('image_png') or [])
    if len(raw) < 24 or raw[:8] != b'\x89PNG\r\n\x1a\n':
        return 'image_png 缺少合法 PNG 头'
    png_w, png_h = struct.unpack('>II', raw[16:24])
    if (png_w, png_h) != (32, 32):
        return 'image_png 不是整图 32x32: %r' % ((png_w, png_h),)
    if (params.get('width'), params.get('height')) != (32, 32):
        return 'width/height 不是整图尺寸: %r' % ((params.get('width'), params.get('height')),)
    if params.get('bbox') != [0, 0, 0.5, 0.5]:
        return 'bbox 未原样传递: %r' % (params.get('bbox'),)
    return None
for req in iter(read_msg, None):
    method = req.get('method')
    rid = req.get('id')
    if method == 'classify':
        err = validate_image_request(req)
        if err is not None:
            write_msg({'jsonrpc': '2.0', 'id': rid, 'error': {'message': err}})
            continue
        result = {
            'taxon': {
                'taxonId': None,
                'cnName': '麻雀',
                'latinName': 'Passer montanus',
                'cnLevel': 'species',
                'ranks': [],
            },
            'classIndex': 7,
            'confidence': 88.5,
            'candidates': [],
            'failure': 'none',
        }
    elif method == 'detect':
        import base64
        p = req.get('params') or {}
        assert 'data_b64' in p, 'detect 缺少 data_b64'
        assert len(base64.b64decode(p['data_b64'])) == 3 * 640 * 640 * 4
        result = {'candidates': [{'bbox': [10, 10, 100, 100], 'score': 0.9, 'class': 'bird'}]}
    elif method == 'embed':
        err = validate_image_request(req)
        if err is not None:
            write_msg({'jsonrpc': '2.0', 'id': rid, 'error': {'message': err}})
            continue
        result = {'vector': [0.1, 0.2]}
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': rid, 'result': result})
"#
    }

    #[test]
    fn test_process_classifier_runs_in_plugin_process() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_plugin(tmp.path(), "", python_echo_script());
        let binding = binding_with_process(tmp.path());
        let mut clf = ProcessClassifier::from_binding(
            &binding.plugin_id,
            &binding,
            ExtensionPointId::RecognizeTaxonIndex,
        )
        .unwrap();
        let db_path = tmp.path().join("catalog.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
            [],
        )
        .unwrap();
        drop(conn);
        let catalog = crate::catalog::CatalogDb::open(&db_path).unwrap();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(32, 32));
        let bbox = BBox::new(0.0, 0.0, 0.5, 0.5);
        let classified = clf.classify(&catalog, &img, bbox).unwrap();
        assert_eq!(classified.confidence, Some(88.5));
        assert_eq!(
            classified.taxon.as_ref().map(|t| t.latin_name.as_str()),
            Some("Passer montanus")
        );
        assert_eq!(
            classified.backend_plugin_id.as_deref(),
            Some("org.example.proc")
        );
        assert_eq!(classified.failure, RecognitionFailureStage::None);
    }

    #[test]
    fn test_process_classifier_sends_full_image_and_original_bbox() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_plugin(tmp.path(), "", python_echo_script());
        let binding = binding_with_process(tmp.path());
        let mut clf = ProcessClassifier::from_binding(
            &binding.plugin_id,
            &binding,
            ExtensionPointId::RecognizeTaxonIndex,
        )
        .unwrap();
        let db_path = tmp.path().join("catalog.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
            [],
        )
        .unwrap();
        drop(conn);
        let catalog = crate::catalog::CatalogDb::open(&db_path).unwrap();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32,
            32,
            image::Rgb([10, 20, 30]),
        ));
        // 非整图 bbox：插件应收到整图 PNG（32x32）、整图宽高与原始归一化框。
        let bbox = BBox::new(0.0, 0.0, 0.5, 0.5);
        let classified = clf.classify(&catalog, &img, bbox).unwrap();
        assert_eq!(classified.confidence, Some(88.5));
        let vector = clf.embed_region(&img, bbox).unwrap();
        assert_eq!(vector, Some(vec![0.1, 0.2]));
    }

    #[test]
    fn test_process_detector_returns_candidates() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_plugin(tmp.path(), "", python_echo_script());
        let binding = binding_with_process(tmp.path());
        let mut det = ProcessDetector::from_binding(&binding.plugin_id, &binding).unwrap();
        let tensor = vec![0.0f32; 3 * 640 * 640];
        let candidates = det
            .detect_letterbox(&tensor, crate::detect::LetterBoxMeta::identity(), 0.25)
            .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].score, 0.9);
        assert_eq!(
            candidates[0].class_id,
            crate::detect::coarse_class_id("bird").unwrap()
        );
    }

    #[test]
    fn test_process_classifier_reads_routing_table_asset_version_and_bif_margin() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_plugin(tmp.path(), "", "#!/usr/bin/env python3\n");
        std::fs::write(
            tmp.path().join("birdtrace_map.json"),
            r#"{"schema":1,"model":"test","num_classes":7,"entries":[null,null,null,null,null,null,null]}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("bif_prototypes.json"),
            r#"{"in_flight":[1.0,0.0,0.0,0.0],"perched":[0.0,1.0,0.0,0.0]}"#,
        )
        .unwrap();
        let toml_src = r#"
schema = 1
id = "org.example.proc-bird"
name = "进程鸟类专精示例"
version = "1.2.3"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.specialist"
driver = "process"
domains = ["Aves"]
trigger_classes = ["bird"]
priority = 100
model_file = "birdtrace.onnx"
map_file = "birdtrace_map.json"
dim = 4

[extensions.routing]
standard = true
direct_min_det_score = 0.55
verify_below_confidence = 80.0
standalone_min_det_score = 0.42
standalone_min_confidence = 40.0
standalone_allow_whole_image = true
"#;
        let manifest = photo_plugin::PluginManifest::from_toml_str(toml_src).unwrap();
        let binding = ExtensionBinding {
            plugin_id: manifest.id.clone(),
            plugin_name: manifest.name.clone(),
            decl: manifest.extensions[0].clone(),
            process: manifest.process.clone(),
            install_dir: Some(tmp.path().to_path_buf()),
        };
        let clf = ProcessClassifier::from_binding(
            &binding.plugin_id,
            &binding,
            ExtensionPointId::RecognizeSpecialist,
        )
        .unwrap();
        assert!((clf.direct_min_det_score() - 0.55).abs() < 1e-5);
        assert!((clf.verify_below_confidence() - 80.0).abs() < 1e-5);
        let caps = clf.capabilities();
        assert!((caps.guard.min_det_score - 0.42).abs() < 1e-5);
        assert!((caps.guard.min_confidence - 40.0).abs() < 1e-5);
        assert!(caps.guard.allow_whole_image_fallback);
        assert_eq!(
            clf.asset_version().as_deref(),
            Some("org.example.proc-bird:7")
        );
        let margin = clf.score_bif_margin_of(&[0.9, 0.1, 0.0, 0.0]).unwrap();
        assert!(margin > 0.5, "飞版向量应产出正余弦差值，实际 {margin}");

        // 未配置 routing 时回退标准阈值。
        let flat = binding_with_process(tmp.path());
        let default_clf = ProcessClassifier::from_binding(
            &flat.plugin_id,
            &flat,
            ExtensionPointId::RecognizeTaxonIndex,
        )
        .unwrap();
        assert!((default_clf.direct_min_det_score() - 0.60).abs() < 1e-5);
        assert!((default_clf.verify_below_confidence() - 85.0).abs() < 1e-5);
    }

    #[test]
    fn test_process_detector_respects_explicit_is_bird_specialist_flag() {
        let tmp = tempfile::TempDir::new().unwrap();
        let make_binding = |id: &str, extra: &str| {
            let toml_src = format!(
                r#"
schema = 1
id = "{id}"
name = "Detector Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.detector"
driver = "process"
{extra}
"#
            );
            let manifest = photo_plugin::PluginManifest::from_toml_str(&toml_src).unwrap();
            ExtensionBinding {
                plugin_id: manifest.id.clone(),
                plugin_name: manifest.name.clone(),
                decl: manifest.extensions[0].clone(),
                process: manifest.process.clone(),
                install_dir: Some(tmp.path().to_path_buf()),
            }
        };

        // 显式 is_bird_specialist = false，即使 provided_classes 含 bird 也不应判为鸟类专精检测器。
        let general = make_binding(
            "pitta.detector.general",
            "provided_classes = [\"animal\", \"bird\", \"plant\"]\nis_bird_specialist = false",
        );
        let det_general = ProcessDetector::from_binding(&general.plugin_id, &general).unwrap();
        assert!(!det_general.is_bird_specialist_detector());

        // 显式 is_bird_specialist = true，即使插件 ID 不含 bird 也应判为鸟类专精检测器。
        let custom = make_binding("org.custom.avian", "is_bird_specialist = true");
        let det_custom = ProcessDetector::from_binding(&custom.plugin_id, &custom).unwrap();
        assert!(det_custom.is_bird_specialist_detector());
    }
}

#[cfg(test)]
mod cross_platform_tests {
    use super::*;
    use crate::detect::{Detector, LetterBoxMeta, RescueCandidateKind};

    #[test]
    fn test_process_detector_rescue_input_size_and_weak_aerial_response_parsing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let make_det = |id: &str, extra: &str| {
            let toml_src = format!(
                r#"
schema = 1
id = "{id}"
name = "Detector Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "recognize.detector"
driver = "builtin_broker"
{extra}
"#
            );
            let manifest = photo_plugin::PluginManifest::from_toml_str(&toml_src).unwrap();
            let binding = ExtensionBinding {
                plugin_id: manifest.id.clone(),
                plugin_name: manifest.name.clone(),
                decl: manifest.extensions[0].clone(),
                process: None,
                install_dir: Some(tmp.path().to_path_buf()),
            };
            ProcessDetector::from_binding_with_permissions(&binding.plugin_id, &binding, None)
                .unwrap()
        };

        // 鸟类专精检测器默认启用 1280px 高分补救；通用检测器默认 None；可显式配置或置 0 关闭
        let bird_det = make_det("pitta.detector.bird", "is_bird_specialist = true");
        assert_eq!(bird_det.rescue_input_size(), Some(1280));
        let gen_det = make_det("pitta.detector.general", "is_bird_specialist = false");
        assert_eq!(gen_det.rescue_input_size(), None);
        let custom_det = make_det(
            "org.custom.bird",
            "is_bird_specialist = true\nrescue_input_size = 960",
        );
        assert_eq!(custom_det.rescue_input_size(), Some(960));
        let disabled_det = make_det(
            "org.custom.bird2",
            "is_bird_specialist = true\nrescue_input_size = 0",
        );
        assert_eq!(disabled_det.rescue_input_size(), None);

        // 补救协议反序列化：保留 bird 与 kite/airplane 弱空中候选，过滤 mammal 等无关类
        let meta = LetterBoxMeta {
            pad_x: 0.0,
            pad_y: 0.0,
            scaled_w: 1280.0,
            scaled_h: 1280.0,
        };
        let raw = json!({
            "candidates": [
                { "bbox": [100.0, 100.0, 220.0, 220.0], "score": 0.14, "class": "bird" },
                { "bbox": [400.0, 120.0, 480.0, 180.0], "score": 0.19, "class": "kite" },
                { "bbox": [700.0, 80.0, 790.0, 140.0], "score": 0.22, "class": "airplane" },
                { "bbox": [50.0, 50.0, 300.0, 300.0], "score": 0.80, "class": "mammal" }
            ]
        });
        let with_aerial = parse_rescue_detector_response(raw.clone(), meta, true).unwrap();
        assert_eq!(with_aerial.len(), 3);
        assert_eq!(with_aerial[0].kind, RescueCandidateKind::Bird);
        assert_eq!(with_aerial[1].kind, RescueCandidateKind::WeakAerial("kite"));
        assert_eq!(
            with_aerial[2].kind,
            RescueCandidateKind::WeakAerial("airplane")
        );

        let bird_only = parse_rescue_detector_response(raw, meta, false).unwrap();
        assert_eq!(bird_only.len(), 1);
        assert_eq!(bird_only[0].kind, RescueCandidateKind::Bird);
    }
}
