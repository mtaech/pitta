//! BioCLIP 2.5 语义检索资产加载器：外部进程视觉/文本编码器 + 概念原型库。
//!
//! 资产发现规则（全部从已启用外部插件解析，缺失时优雅降级）：
//! - `recognize.visual_embedder` 插件（`driver = "process"`）：
//!   由插件进程提取归一化 1024-D 图像向量（`embed_image` 方法）；
//! - `recognize.text_semantic` 插件（`driver = "process"`）：由插件进程编码自然语言文本向量；
//! - 插件目录 / `data/taxon/` 下的 `semantic_prototypes.json` 与 `bif_prototypes.json`（可选）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::DynamicImage;
use photo_domain::{BBox, PhotoEmbedding, l2_normalize_vec};
use photo_engine::semantic_search::SemanticPrototypeBank;
use photo_plugin::{ExtensionPointId, PluginRegistry, SharedProcessClient};
use serde_json::json;

use crate::RecognizeError;
use crate::pipeline::{self, RecognizeInput};

/// 可选 BioCLIP 2.5 文本塔模型文件名（原生推理已迁至 `photo-inference`）。
pub const TEXT_MODEL_FILE: &str = "bioclip25h_text.onnx";

/// OpenCLIP / BioCLIP 2.5 标准文本上下文长度
pub const CLIP_CONTEXT_LENGTH: usize = 77;
/// OpenCLIP 标准起止控制符 ID（`<|startoftext|>` / `<|endoftext|>`）
pub const CLIP_SOT_TOKEN: i64 = 49406;
pub const CLIP_EOT_TOKEN: i64 = 49407;

const BIF_PROTOTYPES_JSON: &str = "bif_prototypes.json";

/// 进程插件视觉嵌入方法名（与 SDK 现有 `embed` 方法区分：`embed` 用于标签插件区域向量）。
const PROCESS_EMBED_IMAGE_METHOD: &str = "embed_image";
/// 进程插件文本嵌入方法名。
const PROCESS_EMBED_TEXT_METHOD: &str = "embed_text";

/// BioCLIP 飞版/停栖文本原型对（维度与视觉塔一致，L2 归一化）
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BifPrototypes {
    pub in_flight: Vec<f32>,
    pub perched: Vec<f32>,
}

impl BifPrototypes {
    /// 计算 L2 归一化图像特征与「飞版 vs 停栖」原型的余弦差值（正值偏飞版，负值偏停栖）
    pub fn score_margin(&self, img_emb: &[f32]) -> Option<f32> {
        score_bif_embedding_margin(img_emb, &self.in_flight, &self.perched)
    }
}

/// 纯函数：计算图像 embedding 与飞版/停栖原型向量的余弦相似度差值。
pub fn score_bif_embedding_margin(
    img_emb: &[f32],
    in_flight_proto: &[f32],
    perched_proto: &[f32],
) -> Option<f32> {
    if img_emb.is_empty()
        || img_emb.len() != in_flight_proto.len()
        || img_emb.len() != perched_proto.len()
    {
        return None;
    }
    let cos = |a: &[f32], b: &[f32]| -> Option<f32> {
        let mut dot = 0.0_f32;
        let mut na = 0.0_f32;
        let mut nb = 0.0_f32;
        for (&x, &y) in a.iter().zip(b.iter()) {
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            dot += x * y;
            na += x * x;
            nb += y * y;
        }
        let denom = (na * nb).sqrt();
        if denom <= f32::MIN_POSITIVE {
            None
        } else {
            Some(dot / denom)
        }
    };
    let s_flight = cos(img_emb, in_flight_proto)?;
    let s_perch = cos(img_emb, perched_proto)?;
    Some(s_flight - s_perch)
}

pub(crate) fn load_bif_prototypes_from_dirs(dirs: &[&Path], dim: usize) -> Option<BifPrototypes> {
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

/// 轻量级 BioCLIP 2.5 视觉编码器（通过外部进程插件提取语义向量，
/// 免去 YOLO 检测与 ~350MB 文本矩阵内存开销）。
pub struct BioClipVisualEncoder {
    client: SharedProcessClient,
    dim: usize,
    embed_space: String,
    bif_prototypes: Option<BifPrototypes>,
}

fn encode_process_bbox(bbox: &BBox) -> [f32; 4] {
    [bbox.x1, bbox.y1, bbox.x2, bbox.y2]
}

fn encode_png_bytes(img: &DynamicImage) -> Result<Vec<u8>, RecognizeError> {
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    img.write_to(&mut cursor, image::ImageFormat::Png)?;
    Ok(out)
}

fn parse_process_vector(
    method: &str,
    result: serde_json::Value,
) -> Result<Vec<f32>, RecognizeError> {
    let vector = result.get("vector").cloned().ok_or_else(|| {
        RecognizeError::ModelLoad(format!("进程方法 {method} 返回缺少 vector 字段"))
    })?;
    let vector: Vec<f32> = serde_json::from_value(vector).map_err(|e| {
        RecognizeError::ModelLoad(format!("进程方法 {method} 返回向量格式错误: {e}"))
    })?;
    if vector.is_empty() {
        return Err(RecognizeError::ClassificationOutputEmpty);
    }
    Ok(vector)
}

impl BioClipVisualEncoder {
    /// 从已启用外部插件注册表加载视觉特征编码器（`recognize.visual_embedder`，必须为 process 驱动）。
    pub fn from_registry(
        registry: &PluginRegistry,
        builtin_data_dir: Option<&Path>,
    ) -> Result<Self, RecognizeError> {
        let bindings = registry
            .capabilities
            .bindings_for(ExtensionPointId::RecognizeVisualEmbedder);
        if bindings.is_empty() {
            return Err(RecognizeError::NoPluginsInstalled(
                "未安装或未启用 BioCLIP 2.5 视觉特征编码器外部插件，请在「插件管理」中安装启用"
                    .into(),
            ));
        }

        let mut last_err: Option<RecognizeError> = None;
        for binding in bindings {
            let Some(plugin) = registry.get(&binding.plugin_id) else {
                continue;
            };
            let Some(driver) = crate::resolve_decl_driver(
                ExtensionPointId::RecognizeVisualEmbedder,
                &binding.plugin_id,
                &binding.decl,
            ) else {
                continue;
            };
            if driver == "process" {
                let client = match crate::process_backend::process_client_with_permissions(
                    &binding.plugin_id,
                    binding,
                    registry.capabilities.permissions_for(&binding.plugin_id),
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!("视觉编码器插件 {} 进程装配失败: {e}", binding.plugin_id);
                        last_err = Some(e);
                        continue;
                    }
                };
                if let Some(builtin) = builtin_data_dir {
                    photo_plugin::update_recognition_host_context(|ctx| {
                        ctx.builtin_data_dir = Some(builtin.to_path_buf());
                    });
                }
                let dim = binding
                    .decl
                    .dim()
                    .map(|d| d as usize)
                    .filter(|&d| d > 0)
                    .unwrap_or(1024);
                let embed_space = binding
                    .decl
                    .embed_space()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("process")
                    .to_string();
                let mut proto_dirs: Vec<PathBuf> = Vec::new();
                if let Some(install_dir) = &plugin.install_dir {
                    proto_dirs.push(install_dir.clone());
                }
                if let Some(builtin) = builtin_data_dir {
                    proto_dirs.push(builtin.to_path_buf());
                    proto_dirs.push(builtin.join("taxon"));
                }
                let proto_refs: Vec<&Path> = proto_dirs.iter().map(PathBuf::as_path).collect();
                let bif_prototypes = load_bif_prototypes_from_dirs(&proto_refs, dim);
                tracing::info!(
                    "视觉编码器进程插件已装配: {} (dim={dim}, embed_space={embed_space})",
                    binding.plugin_id
                );
                return Ok(Self {
                    client,
                    dim,
                    embed_space,
                    bif_prototypes,
                });
            }
            tracing::warn!(
                "视觉编码器插件 {} 的驱动 '{}' 不再支持宿主原生装配（仅支持 process），跳过",
                binding.plugin_id,
                driver
            );
        }

        Err(last_err.unwrap_or_else(|| {
            RecognizeError::NoPluginsInstalled(
                "未找到可用的视觉特征编码器插件（需 driver = process）".into(),
            )
        }))
    }

    /// 输出向量维度（BioCLIP 2.5 为 1024）
    pub fn dim(&self) -> usize {
        self.dim
    }

    /// 对已解码图像计算主区域（无框时整图）L2 归一化视觉向量。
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
        let img = pipeline::resolve_input(input)
            .map_err(|(_, msg)| RecognizeError::RawPreview(msg.to_string()))?;
        self.embed_image(&img, bbox)
    }

    fn run_single(&mut self, img: &DynamicImage, bbox: BBox) -> Result<Vec<f32>, RecognizeError> {
        let image_png = encode_png_bytes(img)?;
        let image_png_b64 = BASE64.encode(&image_png);
        let result = self
            .client
            .request(
                PROCESS_EMBED_IMAGE_METHOD,
                json!({
                    "image_png_b64": image_png_b64,
                    "width": img.width(),
                    "height": img.height(),
                    "bbox": encode_process_bbox(&bbox),
                }),
            )
            .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?;
        let vector = parse_process_vector(PROCESS_EMBED_IMAGE_METHOD, result)?;
        if vector.len() != self.dim {
            return Err(RecognizeError::ModelLoad(format!(
                "视觉塔进程输出维度应为 {}，实际 {}",
                self.dim,
                vector.len()
            )));
        }
        Ok(l2_normalize_vec(&vector))
    }
}

/// 可选 BioCLIP 2.5 文本塔编码器（通过外部进程插件编码查询文本）。
pub struct BioClipTextEncoder {
    client: SharedProcessClient,
}

impl BioClipTextEncoder {
    /// 从已启用 `recognize.text_semantic` 外部插件加载文本编码器（未启用时返回 `Ok(None)`）。
    pub fn from_registry(registry: &PluginRegistry) -> Result<Option<Self>, RecognizeError> {
        for binding in registry
            .capabilities
            .bindings_for(ExtensionPointId::RecognizeTextSemantic)
        {
            let Some(_plugin) = registry.get(&binding.plugin_id) else {
                continue;
            };
            let Some(driver) = crate::resolve_decl_driver(
                ExtensionPointId::RecognizeTextSemantic,
                &binding.plugin_id,
                &binding.decl,
            ) else {
                continue;
            };
            if driver == "process" {
                match crate::process_backend::process_client_with_permissions(
                    &binding.plugin_id,
                    binding,
                    registry.capabilities.permissions_for(&binding.plugin_id),
                ) {
                    Ok(client) => {
                        tracing::info!("文本语义进程插件已装配: {}", binding.plugin_id);
                        return Ok(Some(Self { client }));
                    }
                    Err(e) => {
                        tracing::warn!("文本语义插件 {} 进程装配失败: {e}", binding.plugin_id);
                        continue;
                    }
                }
            }
            tracing::warn!(
                "文本语义插件 {} 的驱动 '{}' 不再支持宿主原生装配（仅支持 process），跳过",
                binding.plugin_id,
                driver
            );
        }
        Ok(None)
    }

    /// 将自然语言查询编码为 L2 归一化语义向量。
    pub fn encode_text(&mut self, query: &str) -> Result<Vec<f32>, RecognizeError> {
        let result = self
            .client
            .request(PROCESS_EMBED_TEXT_METHOD, json!({ "text": query }))
            .map_err(|e| RecognizeError::ModelLoad(e.to_string()))?;
        let vector = parse_process_vector(PROCESS_EMBED_TEXT_METHOD, result)?;
        Ok(l2_normalize_vec(&vector))
    }
}

/// 统一的语义文本后端：自动发现 `semantic_prototypes.json` / `bif_prototypes.json`
/// 与可选进程文本编码器，并在无文本编码器时优雅回退原型库。
pub struct SemanticTextBackend {
    prototypes: SemanticPrototypeBank,
    text_encoder: Option<BioClipTextEncoder>,
}

impl SemanticTextBackend {
    /// 仅从已启用外部插件目录与可选宿主 `builtin_data_dir`（不含 `models/`）发现原型库与可选文本塔。
    pub fn from_registry(registry: &PluginRegistry, builtin_data_dir: Option<&Path>) -> Self {
        let mut proto_dirs: Vec<PathBuf> = Vec::new();
        for point in [
            ExtensionPointId::RecognizeTextSemantic,
            ExtensionPointId::RecognizeVisualEmbedder,
            ExtensionPointId::RecognizeTaxonIndex,
        ] {
            for binding in registry.capabilities.bindings_for(point) {
                if let Some(plugin) = registry.get(&binding.plugin_id)
                    && let Some(dir) = &plugin.install_dir
                    && !proto_dirs.contains(dir)
                {
                    proto_dirs.push(dir.clone());
                }
            }
        }
        if let Some(builtin) = builtin_data_dir {
            let taxon_dir = builtin.join("taxon");
            if taxon_dir.is_dir() && !proto_dirs.contains(&taxon_dir) {
                proto_dirs.push(taxon_dir);
            }
            if !proto_dirs.contains(&builtin.to_path_buf()) {
                proto_dirs.push(builtin.to_path_buf());
            }
        }
        let dir_refs: Vec<&Path> = proto_dirs.iter().map(PathBuf::as_path).collect();
        let prototypes = SemanticPrototypeBank::load_from_dirs(&dir_refs);
        let text_encoder = match BioClipTextEncoder::from_registry(registry) {
            Ok(enc) => enc,
            Err(e) => {
                tracing::warn!("BioCLIP 文本塔加载失败，将退化为原型库与混合检索: {e}");
                None
            }
        };
        Self {
            prototypes,
            text_encoder,
        }
    }

    /// 自动发现资产目录下的原型库（原生文本塔已迁至 `photo-inference`，不再加载）。
    pub fn discover(models_dir: &Path, taxon_dir: &Path) -> Self {
        let prototypes = SemanticPrototypeBank::load_from_dirs(&[taxon_dir, models_dir]);
        Self {
            prototypes,
            text_encoder: None,
        }
    }

    /// 是否已加载零样本文本塔编码器
    pub fn has_text_encoder(&self) -> bool {
        self.text_encoder.is_some()
    }

    /// 已加载的概念原型库引用
    pub fn prototypes(&self) -> &SemanticPrototypeBank {
        &self.prototypes
    }

    /// 消费并返回概念原型库
    pub fn into_prototypes(self) -> SemanticPrototypeBank {
        self.prototypes
    }

    /// 将查询文本编码为语义向量：优先调用文本编码器，其次回退原型库精确/别名匹配。
    pub fn encode_query(&mut self, query: &str) -> Option<Vec<f32>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(enc) = self.text_encoder.as_mut() {
            match enc.encode_text(trimmed) {
                Ok(v) => return Some(v),
                Err(e) => {
                    tracing::warn!("BioCLIP 文本塔推理失败，回退原型库: {e}");
                }
            }
        }
        self.prototypes.get(trimmed).map(|s| s.to_vec())
    }
}

/// OpenCLIP 风格定长 `[context_len]` 分词器：
/// - 存在词表 JSON 时优先按词/结尾词（`word</w>`）查精确 token ID；
/// - 缺词表或 OOV 时回退确定性 UTF-8 字节级哈希映射至 `[256, 49405]`，保证输入长度与起止符恒合法。
pub fn tokenize_clip_text(
    text: &str,
    vocab: Option<&HashMap<String, i64>>,
    context_len: usize,
) -> (Vec<i64>, Vec<i64>) {
    let ctx = context_len.max(2);
    let mut ids = vec![0i64; ctx];
    let mut mask = vec![0i64; ctx];
    ids[0] = CLIP_SOT_TOKEN;
    mask[0] = 1;

    let mut pos = 1usize;
    let limit = ctx - 1; // 末位留给 EOT
    let lower = text.trim().to_lowercase();

    for word in lower.split_whitespace() {
        if pos >= limit {
            break;
        }
        if let Some(v) = vocab {
            let end_word = format!("{word}</w>");
            if let Some(&id) = v.get(&end_word).or_else(|| v.get(word)) {
                ids[pos] = id;
                mask[pos] = 1;
                pos += 1;
                continue;
            }
        }
        if word.is_ascii() {
            let mut h: u32 = 2166136261;
            for b in word.as_bytes() {
                h ^= *b as u32;
                h = h.wrapping_mul(16777619);
            }
            let mapped = 256 + (h as i64 % (CLIP_SOT_TOKEN - 256));
            ids[pos] = mapped;
            mask[pos] = 1;
            pos += 1;
        } else {
            for ch in word.chars() {
                if pos >= limit {
                    break;
                }
                let code = ch as u32;
                let mapped = 256 + ((code as i64) % (CLIP_SOT_TOKEN - 256));
                ids[pos] = mapped;
                mask[pos] = 1;
                pos += 1;
            }
        }
    }

    ids[pos] = CLIP_EOT_TOKEN;
    mask[pos] = 1;
    (ids, mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_engine::semantic_search::SEMANTIC_PROTOTYPES_FILE;

    #[test]
    fn test_semantic_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<BioClipVisualEncoder>();
        assert_send::<BioClipTextEncoder>();
        assert_send::<SemanticTextBackend>();
    }

    #[test]
    fn test_clip_tokenizer_bounds_and_vocab_lookup() {
        let mut vocab = HashMap::new();
        vocab.insert("bird</w>".to_string(), 1629);
        vocab.insert("flight</w>".to_string(), 3284);

        let (ids, mask) = tokenize_clip_text("Bird flight", Some(&vocab), CLIP_CONTEXT_LENGTH);
        assert_eq!(ids.len(), CLIP_CONTEXT_LENGTH);
        assert_eq!(mask.len(), CLIP_CONTEXT_LENGTH);
        assert_eq!(ids[0], CLIP_SOT_TOKEN);
        assert_eq!(ids[1], 1629);
        assert_eq!(ids[2], 3284);
        assert_eq!(ids[3], CLIP_EOT_TOKEN);
        assert_eq!(&mask[..4], &[1, 1, 1, 1]);
        assert!(mask[4..].iter().all(|&m| m == 0));

        let long = "egret ".repeat(200);
        let (ids_long, _) = tokenize_clip_text(&long, None, CLIP_CONTEXT_LENGTH);
        assert_eq!(ids_long[0], CLIP_SOT_TOKEN);
        assert_eq!(ids_long[CLIP_CONTEXT_LENGTH - 1], CLIP_EOT_TOKEN);
    }

    #[test]
    fn test_semantic_text_backend_discover_loads_prototypes_without_native_text_model() {
        let tmp = tempfile::TempDir::new().unwrap();
        let models = tmp.path().join("models");
        let taxon = tmp.path().join("taxon");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&taxon).unwrap();

        std::fs::write(
            taxon.join(SEMANTIC_PROTOTYPES_FILE),
            r#"{"concepts":{"in_flight":{"vector":[1.0,0.0,0.0,0.0],"aliases":["飞版","in flight"]}}}"#,
        )
        .unwrap();
        let mut backend = SemanticTextBackend::discover(&models, &taxon);
        assert!(!backend.has_text_encoder());
        assert_eq!(backend.prototypes().concept_count(), 1);
        let vec = backend.encode_query("飞版").expect("应命中概念原型");
        assert_eq!(vec, vec![1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn test_visual_encoder_from_registry_requires_enabled_external_plugin() {
        let tmp = tempfile::TempDir::new().unwrap();
        let user_dir = tmp.path().join("plugins");
        let empty_mgr = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir.clone()),
            None,
            Default::default(),
            false,
        );
        let err = match BioClipVisualEncoder::from_registry(&empty_mgr.registry, None) {
            Ok(_) => panic!("空注册表不应装配 BioClipVisualEncoder"),
            Err(e) => e,
        };
        assert!(matches!(err, RecognizeError::NoPluginsInstalled(_)));

        // 安装但禁用 process 插件，同样不得装配
        let pdir = user_dir.join("pitta.classifier.bioclip25");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            r#"
schema = 1
id = "pitta.classifier.bioclip25"
name = "BioCLIP 2.5"
version = "2026.12.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.visual_embedder"
driver = "process"
embed_space = "bioclip-2.5-vit-h-14"
dim = 1024
"#,
        )
        .unwrap();

        let mut disabled_mgr = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir),
            None,
            Default::default(),
            false,
        );
        disabled_mgr
            .set_plugin_enabled("pitta.classifier.bioclip25", false)
            .unwrap();
        let err_disabled = match BioClipVisualEncoder::from_registry(&disabled_mgr.registry, None) {
            Ok(_) => panic!("禁用插件不应装配 BioClipVisualEncoder"),
            Err(e) => e,
        };
        assert!(matches!(
            err_disabled,
            RecognizeError::NoPluginsInstalled(_)
        ));
    }

    #[test]
    fn test_semantic_text_backend_from_registry_loads_plugin_prototypes_without_models_dir() {
        let tmp = tempfile::TempDir::new().unwrap();
        let user_dir = tmp.path().join("plugins");
        let pdir = user_dir.join("pitta.classifier.bioclip25");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join(SEMANTIC_PROTOTYPES_FILE),
            r#"{"concepts":{"wetland":{"vector":[0.0,1.0,0.0,0.0],"aliases":["湿地","water"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            pdir.join("plugin.toml"),
            r#"
schema = 1
id = "pitta.classifier.bioclip25"
name = "BioCLIP 2.5"
version = "2026.12.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.visual_embedder"
driver = "process"
embed_space = "bioclip-2.5-vit-h-14"
dim = 1024
model_file = "bioclip25h_visual_int8.onnx"
"#,
        )
        .unwrap();

        let mgr = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir),
            None,
            Default::default(),
            false,
        );
        let mut backend = SemanticTextBackend::from_registry(&mgr.registry, None);
        assert!(!backend.has_text_encoder());
        assert_eq!(backend.prototypes().concept_count(), 1);
        assert_eq!(backend.encode_query("湿地"), Some(vec![0.0, 1.0, 0.0, 0.0]));
    }

    #[cfg(unix)]
    fn write_process_plugin(dir: &Path, manifest: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;

        std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
        let script_path = dir.join("plugin.py");
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();
    }

    #[cfg(unix)]
    const PROCESS_VISUAL_MANIFEST: &str = r#"
schema = 1
id = "org.example.proc.visual"
name = "进程视觉编码器示例"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.visual_embedder"
driver = "process"
embed_space = "proc-visual-test"
dim = 4
"#;

    #[cfg(unix)]
    const PROCESS_TEXT_MANIFEST: &str = r#"
schema = 1
id = "org.example.proc.text"
name = "进程文本编码器示例"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "plugin.py"
timeout_ms = 3000

[[extensions]]
point = "recognize.text_semantic"
driver = "process"
embed_space = "proc-text-test"
dim = 4
"#;

    #[cfg(unix)]
    const PROCESS_VISUAL_SCRIPT: &str = r#"#!/usr/bin/env python3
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

def respond(rid, result=None, error=None):
    if error is not None:
        msg = {'jsonrpc': '2.0', 'id': rid, 'error': {'code': -32602, 'message': error}}
    else:
        msg = {'jsonrpc': '2.0', 'id': rid, 'result': result if result is not None else {}}
    write_msg(msg)

for req in iter(read_msg, None):
    method = req.get('method')
    rid = req.get('id')
    params = req.get('params') or {}
    if method == 'embed_image':
        import base64
        encoded = params.get('image_png_b64')
        ok_png = False
        if isinstance(encoded, str):
            try:
                png = base64.b64decode(encoded)
                ok_png = len(png) >= 8 and png[:8] == bytes([137, 80, 78, 71, 13, 10, 26, 10])
            except Exception:
                ok_png = False
        bbox = params.get('bbox')
        ok_bbox = isinstance(bbox, list) and len(bbox) == 4
        if not ok_png or not ok_bbox or params.get('width') != 8 or params.get('height') != 6:
            respond(rid, error='bad embed_image params')
            continue
        respond(rid, {'vector': [3.0, 4.0, 0.0, 0.0]})
    else:
        respond(rid, {})
"#;

    #[cfg(unix)]
    const PROCESS_TEXT_SCRIPT: &str = r#"#!/usr/bin/env python3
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

def respond(rid, result=None, error=None):
    if error is not None:
        msg = {'jsonrpc': '2.0', 'id': rid, 'error': {'code': -32602, 'message': error}}
    else:
        msg = {'jsonrpc': '2.0', 'id': rid, 'result': result if result is not None else {}}
    write_msg(msg)

for req in iter(read_msg, None):
    method = req.get('method')
    rid = req.get('id')
    params = req.get('params') or {}
    if method == 'embed_text':
        if params.get('text') != '湿地':
            respond(rid, error='bad embed_text params')
            continue
        respond(rid, {'vector': [3.0, 4.0, 0.0, 0.0]})
    else:
        respond(rid, {})
"#;

    #[test]
    #[cfg(unix)]
    fn test_visual_encoder_process_driver_sends_png_and_parses_vector() {
        let tmp = tempfile::TempDir::new().unwrap();
        let user_dir = tmp.path().join("plugins");
        let pdir = user_dir.join("org.example.proc.visual");
        std::fs::create_dir_all(&pdir).unwrap();
        write_process_plugin(&pdir, PROCESS_VISUAL_MANIFEST, PROCESS_VISUAL_SCRIPT);

        let mgr = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir),
            None,
            Default::default(),
            false,
        );
        let mut enc = BioClipVisualEncoder::from_registry(&mgr.registry, None)
            .unwrap_or_else(|e| panic!("进程视觉编码器应装配成功: {e}"));
        assert_eq!(enc.dim(), 4);
        assert_eq!(enc.embed_space, "proc-visual-test");

        let img = DynamicImage::ImageRgb8(image::RgbImage::from_fn(8, 6, |x, y| {
            image::Rgb([(x * 10) as u8, (y * 10) as u8, 128])
        }));
        let bbox = BBox::new(0.1, 0.2, 0.8, 0.9);
        let emb = enc.embed_image(&img, Some(bbox)).unwrap();
        assert_eq!(emb.dim, 4);
        assert_eq!(emb.model, "proc-visual-test");
        assert_eq!(emb.bbox, Some(bbox));
        assert!((emb.vector[0] - 0.6).abs() < 1e-5);
        assert!((emb.vector[1] - 0.8).abs() < 1e-5);
        assert_eq!(&emb.vector[2..], &[0.0, 0.0]);
    }

    #[test]
    fn test_score_bif_embedding_margin() {
        let flight = vec![1.0, 0.0, 0.0, 0.0];
        let perched = vec![0.0, 1.0, 0.0, 0.0];
        let img_flying = vec![0.9, 0.2, 0.1, 0.0];
        let img_sitting = vec![0.1, 0.95, 0.1, 0.0];

        let m_fly = score_bif_embedding_margin(&img_flying, &flight, &perched).unwrap();
        let m_sit = score_bif_embedding_margin(&img_sitting, &flight, &perched).unwrap();
        assert!(m_fly > 0.5, "飞版向量应产出正余弦差值，实际 {m_fly}");
        assert!(m_sit < -0.5, "停栖向量应产出负余弦差值，实际 {m_sit}");
        assert_eq!(score_bif_embedding_margin(&[1.0], &flight, &perched), None);
    }

    #[test]
    #[cfg(unix)]
    fn test_text_encoder_process_driver_sends_text_and_parses_vector() {
        let tmp = tempfile::TempDir::new().unwrap();
        let user_dir = tmp.path().join("plugins");
        let pdir = user_dir.join("org.example.proc.text");
        std::fs::create_dir_all(&pdir).unwrap();
        write_process_plugin(&pdir, PROCESS_TEXT_MANIFEST, PROCESS_TEXT_SCRIPT);

        let mgr = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir),
            None,
            Default::default(),
            false,
        );
        let mut enc = BioClipTextEncoder::from_registry(&mgr.registry)
            .unwrap()
            .expect("进程文本编码器应装配成功");
        let vector = enc.encode_text("湿地").unwrap();
        assert_eq!(vector.len(), 4);
        assert!((vector[0] - 0.6).abs() < 1e-5);
        assert!((vector[1] - 0.8).abs() < 1e-5);
        assert_eq!(&vector[2..], &[0.0, 0.0]);
    }

    #[cfg(unix)]
    #[test]
    fn test_visual_encoder_from_registry_preserves_runtime_host_settings() {
        let tmp = tempfile::TempDir::new().unwrap();
        let user_dir = tmp.path().join("plugins");
        let pdir = user_dir.join("org.example.proc.visual");
        std::fs::create_dir_all(&pdir).unwrap();
        write_process_plugin(&pdir, PROCESS_VISUAL_MANIFEST, PROCESS_VISUAL_SCRIPT);

        photo_plugin::update_recognition_host_context(|ctx| {
            ctx.plugin_settings
                .entry("test.runtime.semantic.preserve".to_string())
                .or_default()
                .insert("flag".into(), toml::Value::Boolean(true));
        });

        let mgr = photo_plugin::PluginManager::from_dirs(
            None,
            Some(user_dir),
            None,
            Default::default(),
            false,
        );
        let _enc = BioClipVisualEncoder::from_registry(&mgr.registry, Some(tmp.path())).unwrap();
        let ctx = photo_plugin::recognition_host_context();
        assert_eq!(
            ctx.plugin_settings
                .get("test.runtime.semantic.preserve")
                .and_then(|t| t.get("flag"))
                .and_then(toml::Value::as_bool),
            Some(true),
            "视觉编码器初始化 builtin_data_dir 不得覆盖运行时 host.settings.set"
        );
    }
}
