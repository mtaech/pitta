//! BioCLIP 2.5 ONNX 视觉/文本编码器（原生推理实现）。
//!
//! 从 `photo-recognize` 迁出：包含视觉塔与文本塔的 ONNX Session 推理、模型输入输出解析、
//! 词表加载与飞版原型补充。进程驱动版本仍留在宿主 `photo-recognize` 中。

use std::collections::HashMap;
use std::path::Path;

use image::DynamicImage;
use ort::session::Session;
use ort::value::{Tensor, TensorElementType};
use photo_domain::{BBox, BIOCLIP_25_MODEL_ID, PhotoEmbedding, l2_normalize_vec};

use photo_recognize::{
    BifPrototypes, CLIP_CONTEXT_LENGTH, RecognizeError, RecognizeInput, TEXT_MODEL_FILE,
    resolve_input, tokenize_clip_text,
};

use crate::bioclip::{self, DIM, MODEL_FILE as VISUAL_MODEL_FILE, SZ};
use crate::load_cpu_model;
use crate::model::ort_error;

const BIF_PROTOTYPES_JSON: &str = "bif_prototypes.json";
const VOCAB_CANDIDATES: &[&str] = &["bioclip25h_vocab.json", "clip_vocab.json", "vocab.json"];

fn load_bif_prototypes_from_dirs(dirs: &[&Path], dim: usize) -> Option<BifPrototypes> {
    for dir in dirs {
        let path = dir.join(BIF_PROTOTYPES_JSON);
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(proto) = serde_json::from_slice::<BifPrototypes>(&bytes)
            && proto.in_flight.len() == dim
            && proto.perched.len() == dim
        {
            return Some(BifPrototypes {
                in_flight: l2_normalize_vec(&proto.in_flight),
                perched: l2_normalize_vec(&proto.perched),
            });
        }
    }
    None
}

fn load_optional_vocab(models_dir: &Path, taxon_dir: &Path) -> Option<HashMap<String, i64>> {
    for dir in [models_dir, taxon_dir] {
        for file in VOCAB_CANDIDATES {
            let path = dir.join(file);
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(map) = serde_json::from_slice::<HashMap<String, i64>>(&bytes)
            {
                return Some(map);
            }
        }
    }
    None
}

/// 轻量级 BioCLIP 2.5 视觉编码器（仅加载视觉塔 ONNX，专用于「提取语义向量」批处理，
/// 免去 YOLO 检测与 ~350MB 文本矩阵内存开销）。
pub struct BioClipVisualEncoder {
    session: Session,
    dim: usize,
    embed_space: String,
    bif_prototypes: Option<BifPrototypes>,
}

impl BioClipVisualEncoder {
    /// 从显式模型路径与可选原型目录加载视觉编码器。
    pub fn load_model_path(
        model_path: &Path,
        embed_space: impl Into<String>,
        prototype_dirs: &[&Path],
    ) -> Result<Self, RecognizeError> {
        if !model_path.exists() {
            return Err(RecognizeError::ModelLoad(format!(
                "视觉编码器模型不存在: {}",
                model_path.display()
            )));
        }
        let session = load_cpu_model(model_path)?;
        let dim = session
            .outputs()
            .first()
            .and_then(|o| o.dtype().tensor_shape())
            .and_then(|shape| shape.last().copied())
            .and_then(|d| usize::try_from(d).ok())
            .filter(|&d| d > 0)
            .unwrap_or(DIM);
        let bif_prototypes = load_bif_prototypes_from_dirs(prototype_dirs, dim);
        Ok(Self {
            session,
            dim,
            embed_space: embed_space.into(),
            bif_prototypes,
        })
    }

    /// 兼容入口：加载目录内视觉塔模型与可选飞版原型。
    pub fn load(models_dir: &Path, taxon_dir: Option<&Path>) -> Result<Self, RecognizeError> {
        let model_path = models_dir.join(VISUAL_MODEL_FILE);
        let mut proto_dirs = Vec::new();
        if let Some(dir) = taxon_dir {
            proto_dirs.push(dir);
        }
        proto_dirs.push(models_dir);
        Self::load_model_path(&model_path, BIOCLIP_25_MODEL_ID, &proto_dirs)
    }

    /// 输出向量维度（BioCLIP 2.5 为 1024）
    pub fn dim(&self) -> usize {
        self.dim
    }

    /// 对已解码图像计算主区域（无框时整图）L2 归一化 BioCLIP 视觉向量。
    pub fn embed_image(
        &mut self,
        img: &DynamicImage,
        bbox: Option<BBox>,
    ) -> Result<PhotoEmbedding, RecognizeError> {
        let target_bbox = bbox.unwrap_or_else(BBox::full);
        let vector = self.run_single(img, target_bbox)?;
        let bif_margin = self
            .bif_prototypes
            .as_ref()
            .and_then(|p| p.score_margin(&vector));
        let mut emb = PhotoEmbedding::new_bioclip(
            vector,
            None,
            bbox,
            bif_margin,
            chrono::Utc::now().to_rfc3339(),
        );
        emb.model = self.embed_space.clone();
        Ok(emb)
    }

    /// 解析输入源（Capture / 缓存母版字节 / 已解码图像）并提取视觉语义向量。
    pub fn embed_input(
        &mut self,
        input: RecognizeInput<'_>,
        bbox: Option<BBox>,
    ) -> Result<PhotoEmbedding, RecognizeError> {
        let img =
            resolve_input(input).map_err(|(_, msg)| RecognizeError::RawPreview(msg.to_string()))?;
        self.embed_image(&img, bbox)
    }

    fn run_single(&mut self, img: &DynamicImage, bbox: BBox) -> Result<Vec<f32>, RecognizeError> {
        let mut data = Vec::with_capacity(3 * SZ * SZ);
        bioclip::preprocess_into(img, bbox, &mut data);
        let input = Tensor::from_array(([1usize, 3, SZ, SZ], data.into_boxed_slice()))
            .map_err(ort_error)?;
        let outputs = self.session.run(ort::inputs![input]).map_err(ort_error)?;
        if outputs.len() == 0 {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        let (_shape, flat) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
        if flat.len() != self.dim {
            return Err(RecognizeError::ModelLoad(format!(
                "视觉塔输出维度应为 {}，实际 {}",
                self.dim,
                flat.len()
            )));
        }
        Ok(l2_normalize_vec(flat))
    }
}

/// 可选 BioCLIP 2.5 文本塔编码器（当 `bioclip25h_text.onnx` 存在时自动启用）。
pub struct BioClipTextEncoder {
    session: Session,
    context_len: usize,
    use_i32_inputs: bool,
    expects_attention_mask: bool,
    vocab: Option<HashMap<String, i64>>,
}

impl BioClipTextEncoder {
    /// 尝试从 `models_dir` 或 `taxon_dir` 发现并加载 `bioclip25h_text.onnx`。
    /// 文件不存在时返回 `Ok(None)`（优雅降级）。
    pub fn try_load(models_dir: &Path, taxon_dir: &Path) -> Result<Option<Self>, RecognizeError> {
        let candidates = [
            models_dir.join(TEXT_MODEL_FILE),
            taxon_dir.join(TEXT_MODEL_FILE),
        ];
        let Some(model_path) = candidates.into_iter().find(|p| p.is_file()) else {
            return Ok(None);
        };
        Self::from_model_path(&model_path, models_dir, taxon_dir).map(Some)
    }

    fn from_model_path(
        model_path: &Path,
        primary_dir: &Path,
        secondary_dir: &Path,
    ) -> Result<Self, RecognizeError> {
        let session = load_cpu_model(model_path)?;

        let first_input = session.inputs().first();
        let use_i32_inputs = first_input
            .and_then(|inp| inp.dtype().tensor_type())
            .is_some_and(|dt| matches!(dt, TensorElementType::Int32));
        let context_len = first_input
            .and_then(|inp| inp.dtype().tensor_shape())
            .and_then(|shape| shape.last().copied())
            .and_then(|d| usize::try_from(d).ok())
            .filter(|&d| d >= 4)
            .unwrap_or(CLIP_CONTEXT_LENGTH);
        let expects_attention_mask = session.inputs().len() >= 2;
        let vocab = load_optional_vocab(primary_dir, secondary_dir);

        tracing::info!(
            "BioCLIP 文本塔已启用: {} (ctx={context_len}, i32={use_i32_inputs}, mask={expects_attention_mask}, vocab={})",
            model_path.display(),
            vocab.as_ref().map_or(0, HashMap::len)
        );
        Ok(Self {
            session,
            context_len,
            use_i32_inputs,
            expects_attention_mask,
            vocab,
        })
    }

    /// 将自然语言查询编码为 L2 归一化语义向量。
    pub fn encode_text(&mut self, query: &str) -> Result<Vec<f32>, RecognizeError> {
        let (ids, mask) = tokenize_clip_text(query, self.vocab.as_ref(), self.context_len);
        let outputs = if self.use_i32_inputs {
            let ids_i32: Vec<i32> = ids.into_iter().map(|v| v as i32).collect();
            let t_ids =
                Tensor::from_array(([1usize, self.context_len], ids_i32.into_boxed_slice()))
                    .map_err(ort_error)?;
            if self.expects_attention_mask {
                let mask_i32: Vec<i32> = mask.into_iter().map(|v| v as i32).collect();
                let t_mask =
                    Tensor::from_array(([1usize, self.context_len], mask_i32.into_boxed_slice()))
                        .map_err(ort_error)?;
                self.session
                    .run(ort::inputs![t_ids, t_mask])
                    .map_err(ort_error)?
            } else {
                self.session.run(ort::inputs![t_ids]).map_err(ort_error)?
            }
        } else {
            let t_ids = Tensor::from_array(([1usize, self.context_len], ids.into_boxed_slice()))
                .map_err(ort_error)?;
            if self.expects_attention_mask {
                let t_mask =
                    Tensor::from_array(([1usize, self.context_len], mask.into_boxed_slice()))
                        .map_err(ort_error)?;
                self.session
                    .run(ort::inputs![t_ids, t_mask])
                    .map_err(ort_error)?
            } else {
                self.session.run(ort::inputs![t_ids]).map_err(ort_error)?
            }
        };

        if outputs.len() == 0 {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        let (_shape, flat) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
        if flat.is_empty() {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        Ok(l2_normalize_vec(flat))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semantic_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<BioClipVisualEncoder>();
        assert_send::<BioClipTextEncoder>();
    }

    #[test]
    fn test_visual_and_text_encoders_missing_assets_graceful() {
        let tmp = tempfile::TempDir::new().unwrap();
        let models = tmp.path().join("models");
        let taxon = tmp.path().join("taxon");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&taxon).unwrap();

        assert!(BioClipVisualEncoder::load(&models, Some(&taxon)).is_err());
        assert!(
            BioClipTextEncoder::try_load(&models, &taxon)
                .unwrap()
                .is_none()
        );
    }
}
