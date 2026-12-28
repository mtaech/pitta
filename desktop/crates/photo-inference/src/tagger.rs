//! 原生图片标签器实现（从 `photo-recognize` 迁出）。
//!
//! 包含：`HeuristicBifTagger`（内置鸟类飞版启发式）、`EmbeddingPrototypeTagger`
//! （向量原型多标签）与 `OnnxImageTagger`（ONNX 多标签/Softmax 分类器）。
//! 宿主 `photo-recognize::tagger` 仅保留 trait、进程适配与引擎。

use std::collections::HashMap;
use std::path::Path;

use image::{DynamicImage, GenericImageView, imageops::FilterType};
use ort::session::Session;
use ort::value::Tensor;
use photo_domain::{
    BBox, PhotoTag, TAG_KEY_IN_FLIGHT, TAG_KEY_PERCHED, TagStatus, cosine_similarity,
    l2_normalize_vec,
};
use photo_plugin::ExtensionDecl;
use serde::Deserialize;

use photo_recognize::tagger::domains_satisfied;
use photo_recognize::{ImageTagger, RecognizeError, TaggerCaps, TaggingInput};

use crate::birdtrace::{
    DEFAULT_SQUARE_PAD_SCALE, SpecialistNormalizeMode, crop_square_context_size,
};
use crate::model::ort_error;

fn setting_f32(table: Option<&toml::Table>, key: &str) -> Option<f32> {
    table?.get(key).and_then(|v| match v {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    })
}

fn pp_table_f32(table: &toml::Table, key: &str) -> Option<f32> {
    table.get(key).and_then(|v| match v {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Driver 2: EmbeddingPrototypeTagger (embedding_prototype_tagger)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PrototypeTagRule {
    tag_key: String,
    label: String,
    namespace: String,
    positive: Vec<f32>,
    negative: Option<Vec<f32>>,
    threshold: Option<f32>,
    show_badge: bool,
    mutually_exclusive_group: Option<String>,
}

#[derive(Deserialize)]
struct RichProtoTagJson {
    key: String,
    label: String,
    #[serde(default)]
    namespace: Option<String>,
    positive: Vec<f32>,
    #[serde(default)]
    negative: Option<Vec<f32>>,
    #[serde(default)]
    threshold: Option<f32>,
    #[serde(default)]
    show_badge: Option<bool>,
    #[serde(default)]
    mutually_exclusive_group: Option<String>,
}

#[derive(Deserialize)]
struct RichProtoTagsFile {
    #[serde(default)]
    embed_space: Option<String>,
    tags: Vec<RichProtoTagJson>,
}

#[derive(Deserialize)]
struct LegacyConceptEntry {
    vector: Vec<f32>,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Deserialize)]
struct LegacyRichConceptFile {
    concepts: HashMap<String, LegacyConceptEntry>,
}

#[derive(Deserialize)]
struct BifPairProtoFile {
    in_flight: Vec<f32>,
    perched: Vec<f32>,
}

/// 基于既有视觉嵌入向量 + 轻量 `prototypes.json` 原型库的多标签器（零额外视觉塔推理）。
pub struct EmbeddingPrototypeTagger {
    caps: TaggerCaps,
    rules: Vec<PrototypeTagRule>,
    default_threshold: Option<f32>,
}

impl EmbeddingPrototypeTagger {
    pub fn from_json_bytes(
        bytes: &[u8],
        plugin_id: &str,
        decl: &ExtensionDecl,
        settings: Option<&toml::Table>,
    ) -> Result<Self, RecognizeError> {
        let default_ns = decl.namespace().unwrap_or("semantic").to_string();
        let badge_tags = decl.badge_tags();
        let requires_domains = decl.requires_domains();
        let decl_space = decl.embed_space().map(str::to_string);
        let default_threshold = setting_f32(settings, "threshold").or_else(|| decl.threshold());

        let normalize_if_valid = |v: Vec<f32>| -> Option<Vec<f32>> {
            if v.is_empty() || !v.iter().all(|x| x.is_finite()) {
                return None;
            }
            let n = l2_normalize_vec(&v);
            let mag: f32 = n.iter().map(|x| x * x).sum();
            (mag > 1e-6).then_some(n)
        };

        let mut detected_space = decl_space;
        let mut rules: Vec<PrototypeTagRule> = Vec::new();

        if let Ok(rich) = serde_json::from_slice::<RichProtoTagsFile>(bytes) {
            if detected_space.is_none() {
                detected_space = rich.embed_space;
            }
            for item in rich.tags {
                let Some(pos) = normalize_if_valid(item.positive) else {
                    continue;
                };
                let neg = item.negative.and_then(normalize_if_valid);
                let ns = item.namespace.unwrap_or_else(|| default_ns.clone());
                let badge = item.show_badge.unwrap_or_else(|| {
                    badge_tags
                        .iter()
                        .any(|b| b == &item.key || b == &item.label)
                });
                rules.push(PrototypeTagRule {
                    tag_key: item.key,
                    label: item.label,
                    namespace: ns,
                    positive: pos,
                    negative: neg,
                    threshold: item.threshold,
                    show_badge: badge,
                    mutually_exclusive_group: item.mutually_exclusive_group,
                });
            }
        } else if let Ok(bif) = serde_json::from_slice::<BifPairProtoFile>(bytes) {
            if let (Some(flight), Some(perched)) = (
                normalize_if_valid(bif.in_flight),
                normalize_if_valid(bif.perched),
            ) {
                let show_bif_badge = badge_tags.is_empty()
                    || badge_tags
                        .iter()
                        .any(|b| b == TAG_KEY_IN_FLIGHT || b == "飞版");
                rules.push(PrototypeTagRule {
                    tag_key: TAG_KEY_IN_FLIGHT.to_string(),
                    label: "飞版".to_string(),
                    namespace: default_ns.clone(),
                    positive: flight.clone(),
                    negative: Some(perched.clone()),
                    threshold: Some(0.02),
                    show_badge: show_bif_badge,
                    mutually_exclusive_group: Some("pose".to_string()),
                });
                rules.push(PrototypeTagRule {
                    tag_key: TAG_KEY_PERCHED.to_string(),
                    label: "停栖".to_string(),
                    namespace: default_ns.clone(),
                    positive: perched,
                    negative: Some(flight),
                    threshold: Some(0.02),
                    show_badge: false,
                    mutually_exclusive_group: Some("pose".to_string()),
                });
            }
        } else if let Ok(concepts) = serde_json::from_slice::<LegacyRichConceptFile>(bytes) {
            for (k, entry) in concepts.concepts {
                let Some(pos) = normalize_if_valid(entry.vector) else {
                    continue;
                };
                let norm_k = PhotoTag::normalized_key(&k);
                let tag_key = if norm_k.contains(':') {
                    norm_k
                } else {
                    format!("{default_ns}:{norm_k}")
                };
                let label = entry
                    .aliases
                    .into_iter()
                    .find(|a| !a.trim().is_empty())
                    .unwrap_or(k);
                let badge = badge_tags.iter().any(|b| b == &tag_key || b == &label);
                rules.push(PrototypeTagRule {
                    tag_key,
                    label,
                    namespace: default_ns.clone(),
                    positive: pos,
                    negative: None,
                    threshold: None,
                    show_badge: badge,
                    mutually_exclusive_group: None,
                });
            }
        } else {
            let flat: HashMap<String, Vec<f32>> = serde_json::from_slice(bytes)?;
            for (k, vec) in flat {
                let Some(pos) = normalize_if_valid(vec) else {
                    continue;
                };
                let norm_k = PhotoTag::normalized_key(&k);
                let tag_key = if norm_k.contains(':') {
                    norm_k
                } else {
                    format!("{default_ns}:{norm_k}")
                };
                let badge = badge_tags.iter().any(|b| b == &tag_key || b == &k);
                rules.push(PrototypeTagRule {
                    tag_key,
                    label: k,
                    namespace: default_ns.clone(),
                    positive: pos,
                    negative: None,
                    threshold: None,
                    show_badge: badge,
                    mutually_exclusive_group: None,
                });
            }
        }

        if rules.is_empty() {
            return Err(RecognizeError::ModelLoad(format!(
                "原型标签插件 {plugin_id} 未解析到任何有效原型规则"
            )));
        }
        rules.sort_by(|a, b| a.tag_key.cmp(&b.tag_key));

        Ok(Self {
            caps: TaggerCaps {
                plugin_id: plugin_id.to_string(),
                namespace: default_ns,
                requires_image: false,
                requires_embedding: true,
                embed_space: Some(
                    detected_space.unwrap_or_else(|| "bioclip-2.5-vit-h-14".to_string()),
                ),
                requires_domains,
            },
            rules,
            default_threshold,
        })
    }

    pub fn from_file(
        path: &Path,
        plugin_id: &str,
        decl: &ExtensionDecl,
        settings: Option<&toml::Table>,
    ) -> Result<Self, RecognizeError> {
        let bytes = std::fs::read(path)?;
        Self::from_json_bytes(&bytes, plugin_id, decl, settings)
    }
}

impl ImageTagger for EmbeddingPrototypeTagger {
    fn caps(&self) -> &TaggerCaps {
        &self.caps
    }

    fn tag(&mut self, input: &TaggingInput<'_>) -> Result<Vec<PhotoTag>, RecognizeError> {
        let Some(emb) = input.embedding else {
            return Ok(Vec::new());
        };
        if let (Some(req_space), Some(actual_space)) =
            (self.caps.embed_space.as_deref(), input.embed_space)
            && req_space != actual_space
        {
            return Ok(Vec::new());
        }
        if !domains_satisfied(&self.caps.requires_domains, input) {
            return Ok(Vec::new());
        }

        let now = chrono::Utc::now().to_rfc3339();
        let mut free_tags: Vec<PhotoTag> = Vec::new();
        let mut grouped_best: HashMap<String, (f32, PhotoTag)> = HashMap::new();

        for rule in &self.rules {
            let Some(pos_cos) = cosine_similarity(emb, &rule.positive) else {
                continue;
            };
            let (raw_score, hit, confidence) = if let Some(neg) = rule.negative.as_deref() {
                let Some(neg_cos) = cosine_similarity(emb, neg) else {
                    continue;
                };
                let margin = pos_cos - neg_cos;
                let thr = self.default_threshold.or(rule.threshold).unwrap_or(0.02);
                let conf = (1.0 / (1.0 + (-margin * 18.0).exp())).clamp(0.0, 1.0);
                (margin, margin >= thr, conf)
            } else {
                let thr = self.default_threshold.or(rule.threshold).unwrap_or(0.24);
                let conf = ((pos_cos - 0.14) / 0.24).clamp(0.0, 1.0);
                (pos_cos, pos_cos >= thr, conf)
            };

            if !hit {
                continue;
            }
            let tag = PhotoTag {
                tag_key: rule.tag_key.clone(),
                label: rule.label.clone(),
                namespace: rule.namespace.clone(),
                plugin_id: self.caps.plugin_id.clone(),
                confidence,
                status: TagStatus::Auto,
                show_badge: rule.show_badge,
                updated_at: now.clone(),
            };
            if let Some(group) = rule.mutually_exclusive_group.as_deref() {
                match grouped_best.get(group) {
                    Some((best_score, _)) if *best_score >= raw_score => {}
                    _ => {
                        grouped_best.insert(group.to_string(), (raw_score, tag));
                    }
                }
            } else {
                free_tags.push(tag);
            }
        }

        free_tags.extend(grouped_best.into_values().map(|(_, t)| t));
        free_tags.sort_by(|a, b| {
            b.confidence
                .partial_cmp(&a.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.tag_key.cmp(&b.tag_key))
        });
        Ok(free_tags)
    }
}

// ---------------------------------------------------------------------------
// Driver 3: OnnxImageTagger (onnx_multilabel_tagger / onnx_softmax_tagger)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnnxTagCropMode {
    WholeImage,
    SquareContext,
    Squash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnnxActivationMode {
    MultilabelSigmoid,
    Softmax,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TagLabelSpec {
    pub tag_key: String,
    pub label: String,
    pub namespace: Option<String>,
    pub threshold: Option<f32>,
    pub show_badge: Option<bool>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawLabelEntry {
    Name(String),
    Obj {
        #[serde(default)]
        key: Option<String>,
        label: String,
        #[serde(default)]
        namespace: Option<String>,
        #[serde(default)]
        threshold: Option<f32>,
        #[serde(default)]
        show_badge: Option<bool>,
    },
}

/// 解析 ONNX 标签映射文件（支持字符串数组 `["飞版", ...]` 与对象数组 `[{ key?, label, namespace?, threshold?, show_badge? }]`）。
pub fn parse_tag_labels_json(
    bytes: &[u8],
    default_ns: &str,
) -> Result<Vec<TagLabelSpec>, RecognizeError> {
    let raw: Vec<RawLabelEntry> = serde_json::from_slice(bytes)?;
    let mut specs = Vec::with_capacity(raw.len());
    for entry in raw {
        match entry {
            RawLabelEntry::Name(name) => {
                let norm = PhotoTag::normalized_key(&name);
                let key = if norm.contains(':') {
                    norm
                } else {
                    format!("{default_ns}:{norm}")
                };
                specs.push(TagLabelSpec {
                    tag_key: key,
                    label: name,
                    namespace: None,
                    threshold: None,
                    show_badge: None,
                });
            }
            RawLabelEntry::Obj {
                key,
                label,
                namespace,
                threshold,
                show_badge,
            } => {
                let ns = namespace.clone().unwrap_or_else(|| default_ns.to_string());
                let resolved_key = key
                    .map(|k| PhotoTag::normalized_key(&k))
                    .filter(|k| !k.is_empty())
                    .unwrap_or_else(|| {
                        let norm = PhotoTag::normalized_key(&label);
                        if norm.contains(':') {
                            norm
                        } else {
                            format!("{ns}:{norm}")
                        }
                    });
                specs.push(TagLabelSpec {
                    tag_key: resolved_key,
                    label,
                    namespace,
                    threshold,
                    show_badge,
                });
            }
        }
    }
    Ok(specs)
}

/// 纯后处理函数：把 ONNX logits 转成排序截断后的 `PhotoTag` 列表（支持多标签 Sigmoid 与 Softmax）。
#[allow(clippy::too_many_arguments)]
pub fn postprocess_onnx_tag_logits(
    logits: &[f32],
    labels: &[TagLabelSpec],
    mode: OnnxActivationMode,
    default_threshold: f32,
    top_k: usize,
    default_ns: &str,
    plugin_id: &str,
    badge_tags: &[String],
    now: &str,
) -> Vec<PhotoTag> {
    let n = logits.len().min(labels.len());
    if n == 0 || top_k == 0 {
        return Vec::new();
    }

    let probs: Vec<f32> = match mode {
        OnnxActivationMode::MultilabelSigmoid => logits[..n]
            .iter()
            .map(|&z| {
                if z.is_finite() {
                    1.0 / (1.0 + (-z).exp())
                } else {
                    0.0
                }
            })
            .collect(),
        OnnxActivationMode::Softmax => {
            let max_z = logits[..n]
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(f32::NEG_INFINITY, f32::max);
            if !max_z.is_finite() {
                return Vec::new();
            }
            let exps: Vec<f32> = logits[..n]
                .iter()
                .map(|&z| {
                    if z.is_finite() {
                        (z - max_z).exp()
                    } else {
                        0.0
                    }
                })
                .collect();
            let sum: f32 = exps.iter().sum();
            if sum <= 0.0 {
                return Vec::new();
            }
            exps.into_iter().map(|e| e / sum).collect()
        }
    };

    let mut ranked: Vec<(usize, f32)> = probs
        .into_iter()
        .enumerate()
        .filter(|(idx, p)| {
            let thr = labels[*idx].threshold.unwrap_or(default_threshold);
            p.is_finite() && *p >= thr
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    let limit = match mode {
        OnnxActivationMode::Softmax => top_k.min(1),
        OnnxActivationMode::MultilabelSigmoid => top_k,
    };
    ranked.truncate(limit);

    ranked
        .into_iter()
        .map(|(idx, conf)| {
            let spec = &labels[idx];
            let show_badge = spec.show_badge.unwrap_or_else(|| {
                badge_tags
                    .iter()
                    .any(|b| b == &spec.tag_key || b == &spec.label)
            });
            PhotoTag {
                tag_key: spec.tag_key.clone(),
                label: spec.label.clone(),
                namespace: spec
                    .namespace
                    .clone()
                    .unwrap_or_else(|| default_ns.to_string()),
                plugin_id: plugin_id.to_string(),
                confidence: conf.clamp(0.0, 1.0),
                status: TagStatus::Auto,
                show_badge,
                updated_at: now.to_string(),
            }
        })
        .collect()
}

/// 通用 ONNX 图片标签分类器（支持 `onnx_multilabel_tagger` 与 `onnx_softmax_tagger`）。
pub struct OnnxImageTagger {
    caps: TaggerCaps,
    session: Session,
    labels: Vec<TagLabelSpec>,
    mode: OnnxActivationMode,
    input_size: usize,
    crop_mode: OnnxTagCropMode,
    pad_scale: f32,
    normalize: SpecialistNormalizeMode,
    default_threshold: f32,
    top_k: usize,
    badge_tags: Vec<String>,
}

impl OnnxImageTagger {
    pub fn from_extension(
        session: Session,
        labels_path: &Path,
        plugin_id: &str,
        decl: &ExtensionDecl,
        mode: OnnxActivationMode,
        settings: Option<&toml::Table>,
    ) -> Result<Self, RecognizeError> {
        let default_ns = decl.namespace().unwrap_or("general").to_string();
        let bytes = std::fs::read(labels_path)?;
        let labels = parse_tag_labels_json(&bytes, &default_ns)?;
        if labels.is_empty() {
            return Err(RecognizeError::ModelLoad(format!(
                "ONNX 标签插件 {plugin_id} 标签文件 {} 为空",
                labels_path.display()
            )));
        }

        let mut input_size = 224usize;
        let mut crop_mode = OnnxTagCropMode::WholeImage;
        let mut pad_scale = DEFAULT_SQUARE_PAD_SCALE;
        let mut normalize = SpecialistNormalizeMode::ImageNet;
        if let Some(pp) = decl.get_table("preprocess") {
            if let Some(sz) = pp.get("input_size").and_then(|v| v.as_integer())
                && sz >= 16
            {
                input_size = sz as usize;
            }
            if let Some(cm) = pp.get("crop_mode").and_then(|v| v.as_str()) {
                crop_mode = match cm.trim() {
                    "square_context" => OnnxTagCropMode::SquareContext,
                    "bbox" | "squash" => OnnxTagCropMode::Squash,
                    _ => OnnxTagCropMode::WholeImage,
                };
            }
            if let Some(pad) = pp_table_f32(pp, "pad_scale")
                && pad.is_finite()
                && pad >= 1.0
            {
                pad_scale = pad;
            }
            if let Some(norm) = pp.get("normalize").and_then(|v| v.as_str()) {
                normalize = match norm.trim() {
                    "unit_0_1" => SpecialistNormalizeMode::Unit01,
                    "clip" => SpecialistNormalizeMode::Clip,
                    _ => SpecialistNormalizeMode::ImageNet,
                };
            }
        }

        let default_threshold = setting_f32(settings, "threshold")
            .or_else(|| decl.threshold())
            .unwrap_or(0.50)
            .clamp(0.01, 0.99);
        let top_k = decl
            .get_i64("top_k")
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&k| k > 0)
            .unwrap_or(8);

        Ok(Self {
            caps: TaggerCaps {
                plugin_id: plugin_id.to_string(),
                namespace: default_ns,
                requires_image: true,
                requires_embedding: false,
                embed_space: None,
                requires_domains: decl.requires_domains(),
            },
            session,
            labels,
            mode,
            input_size,
            crop_mode,
            pad_scale,
            normalize,
            default_threshold,
            top_k,
            badge_tags: decl.badge_tags(),
        })
    }

    fn preprocess_nchw(&self, img: &DynamicImage, subject_bbox: Option<BBox>) -> Vec<f32> {
        let sz = self.input_size;
        let bbox = subject_bbox.unwrap_or_else(BBox::full);
        let resized = match self.crop_mode {
            OnnxTagCropMode::WholeImage => img
                .resize_exact(sz as u32, sz as u32, FilterType::CatmullRom)
                .to_rgb8(),
            OnnxTagCropMode::SquareContext => {
                crop_square_context_size(img, bbox, self.pad_scale, sz as u32)
            }
            OnnxTagCropMode::Squash => {
                let (orig_w, orig_h) = img.dimensions();
                let w = orig_w.max(1);
                let h = orig_h.max(1);
                let expanded =
                    crate::bioclip::expand_bbox_with_context(bbox, (self.pad_scale - 1.0).max(0.0));
                let cx1 = ((expanded.x1 * w as f32).floor() as u32).min(w - 1);
                let cy1 = ((expanded.y1 * h as f32).floor() as u32).min(h - 1);
                let cx2 = ((expanded.x2 * w as f32).ceil() as u32).max(cx1 + 1).min(w);
                let cy2 = ((expanded.y2 * h as f32).ceil() as u32).max(cy1 + 1).min(h);
                let crop = img.crop_imm(cx1, cy1, cx2 - cx1, cy2 - cy1).to_rgb8();
                image::imageops::resize(&crop, sz as u32, sz as u32, FilterType::CatmullRom)
            }
        };

        let (mean, std) = match self.normalize {
            SpecialistNormalizeMode::Unit01 => ([0.0f32, 0.0, 0.0], [1.0f32, 1.0, 1.0]),
            SpecialistNormalizeMode::ImageNet => {
                ([0.485f32, 0.456, 0.406], [0.229f32, 0.224, 0.225])
            }
            SpecialistNormalizeMode::Clip => (
                [0.48145466f32, 0.4578275, 0.40821073],
                [0.26862954f32, 0.26130258, 0.27577711],
            ),
        };
        let plane = sz * sz;
        let mut out = vec![0.0f32; 3 * plane];
        for (i, px) in resized.pixels().enumerate() {
            for c in 0..3 {
                out[c * plane + i] = (px[c] as f32 / 255.0 - mean[c]) / std[c];
            }
        }
        out
    }
}

impl ImageTagger for OnnxImageTagger {
    fn caps(&self) -> &TaggerCaps {
        &self.caps
    }

    fn tag(&mut self, input: &TaggingInput<'_>) -> Result<Vec<PhotoTag>, RecognizeError> {
        let Some(img) = input.image else {
            return Ok(Vec::new());
        };
        if !domains_satisfied(&self.caps.requires_domains, input) {
            return Ok(Vec::new());
        }
        let data = self.preprocess_nchw(img, input.subject_bbox);
        let sz = self.input_size;
        let tensor = Tensor::from_array(([1usize, 3, sz, sz], data.into_boxed_slice()))
            .map_err(ort_error)?;
        let outputs = self.session.run(ort::inputs![tensor]).map_err(ort_error)?;
        if outputs.len() == 0 {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        let (_shape, flat) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
        if flat.is_empty() {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        let now = chrono::Utc::now().to_rfc3339();
        Ok(postprocess_onnx_tag_logits(
            flat,
            &self.labels,
            self.mode,
            self.default_threshold,
            self.top_k,
            &self.caps.namespace,
            &self.caps.plugin_id,
            &self.badge_tags,
            &now,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_decl(
        point: photo_plugin::ExtensionPointId,
        driver: &str,
        extra: &[(&str, toml::Value)],
    ) -> ExtensionDecl {
        let mut params = toml::Table::new();
        for (k, v) in extra {
            params.insert((*k).to_string(), v.clone());
        }
        ExtensionDecl {
            point,
            driver: Some(driver.to_string()),
            priority: Some(100),
            params,
        }
    }
    #[test]
    fn test_embedding_prototype_tagger_multilabel_negative_and_mutex() {
        let json = br#"{
            "embed_space": "bioclip-2.5-vit-h-14",
            "tags": [
                {
                    "key": "pose:in_flight",
                    "label": "\u98de\u7248",
                    "namespace": "pose",
                    "positive": [1.0, 0.0, 0.0, 0.0],
                    "negative": [0.0, 1.0, 0.0, 0.0],
                    "threshold": 0.05,
                    "show_badge": true,
                    "mutually_exclusive_group": "pose"
                },
                {
                    "key": "pose:perched",
                    "label": "\u505c\u6816",
                    "namespace": "pose",
                    "positive": [0.0, 1.0, 0.0, 0.0],
                    "negative": [1.0, 0.0, 0.0, 0.0],
                    "threshold": 0.05,
                    "show_badge": false,
                    "mutually_exclusive_group": "pose"
                },
                {
                    "key": "scene:wetland",
                    "label": "\u6e7f\u5730",
                    "namespace": "scene",
                    "positive": [0.0, 0.0, 1.0, 0.0],
                    "threshold": 0.25,
                    "show_badge": false
                }
            ]
        }"#;
        let decl = make_decl(
            photo_plugin::ExtensionPointId::RecognizeImageTagger,
            "embedding_prototype_tagger",
            &[(
                "embed_space",
                toml::Value::String("bioclip-2.5-vit-h-14".into()),
            )],
        );
        let mut tagger = EmbeddingPrototypeTagger::from_json_bytes(
            json,
            "org.example.wetland-tags",
            &decl,
            None,
        )
        .unwrap();

        let emb = l2_normalize_vec(&[0.85, 0.05, 0.52, 0.0]);
        let tags = tagger
            .tag(&TaggingInput {
                image: None,
                subject_bbox: None,
                is_bird: true,
                detected_domains: &["Aves".into()],
                embedding: Some(&emb),
                embed_space: Some("bioclip-2.5-vit-h-14"),
                bif_margin: None,
            })
            .unwrap();
        assert_eq!(tags.len(), 2);
        assert!(
            tags.iter()
                .any(|t| t.tag_key == "pose:in_flight" && t.show_badge)
        );
        assert!(tags.iter().any(|t| t.tag_key == "scene:wetland"));
        assert!(!tags.iter().any(|t| t.tag_key == "pose:perched"));

        // embed_space 不匹配时安全返回空
        let mismatch = tagger
            .tag(&TaggingInput {
                image: None,
                subject_bbox: None,
                is_bird: true,
                detected_domains: &[],
                embedding: Some(&emb),
                embed_space: Some("other-model-v1"),
                bif_margin: None,
            })
            .unwrap();
        assert!(mismatch.is_empty());
    }

    #[test]
    fn test_onnx_tagger_labels_parse_and_sigmoid_softmax_postprocess() {
        let labels_bytes = br#"[
            { "key": "pose:in_flight", "label": "\u98de\u7248", "namespace": "pose", "show_badge": true },
            { "key": "behavior:feeding", "label": "\u5403\u98df", "threshold": 0.60 },
            "\u6e7f\u5730"
        ]"#;
        let specs = parse_tag_labels_json(labels_bytes, "scene").unwrap();
        assert_eq!(specs.len(), 3);
        assert_eq!(specs[2].tag_key, "scene:湿地");

        let logits = [1.5_f32, 0.2_f32, 2.0_f32]; // sigmoids ≈ [0.817, 0.550(<0.60), 0.881]
        let multi = postprocess_onnx_tag_logits(
            &logits,
            &specs,
            OnnxActivationMode::MultilabelSigmoid,
            0.50,
            5,
            "scene",
            "org.example.onnx-tag",
            &[],
            "2026-12-16T00:00:00Z",
        );
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].label, "湿地");
        assert_eq!(multi[1].tag_key, "pose:in_flight");
        assert!(multi[1].show_badge);

        let soft = postprocess_onnx_tag_logits(
            &logits,
            &specs,
            OnnxActivationMode::Softmax,
            0.40,
            3,
            "scene",
            "org.example.onnx-tag",
            &[],
            "2026-12-16T00:00:00Z",
        );
        assert_eq!(soft.len(), 1);
        assert_eq!(soft[0].label, "湿地");
    }
}
