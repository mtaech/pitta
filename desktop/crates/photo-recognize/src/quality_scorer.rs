//! 画质评分器（cull.quality_scorer）扩展点引擎与 process 驱动适配。
//!
//! 宿主不再内置画质算法；评分能力由外部进程插件通过 score_quality 方法提供。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::DynamicImage;
use photo_domain::{BBox, QualityMetrics};
use photo_plugin::{EffectiveCapabilities, ExtensionPointId, SharedProcessClient};

pub const METHOD_SCORE_QUALITY: &str = "score_quality";

/// 画质评分器引擎：装配首个启用且声明为 process 驱动的 cull.quality_scorer 绑定。
#[derive(Default)]
pub struct QualityScorerEngine {
    client: Option<SharedProcessClient>,
    plugin_id: Option<String>,
}

impl QualityScorerEngine {
    pub fn from_capabilities(capabilities: &EffectiveCapabilities) -> Self {
        for binding in capabilities.bindings_for(ExtensionPointId::CullQualityScorer) {
            let Some(driver) = crate::resolve_decl_driver(
                ExtensionPointId::CullQualityScorer,
                &binding.plugin_id,
                &binding.decl,
            ) else {
                continue;
            };
            if driver != "process" {
                tracing::warn!(
                    "画质评分插件 {} 的驱动 '{}' 不受支持（仅支持 process），跳过",
                    binding.plugin_id,
                    driver
                );
                continue;
            }
            match crate::process_backend::process_client_with_permissions(
                &binding.plugin_id,
                binding,
                capabilities.permissions_for(&binding.plugin_id),
            ) {
                Ok(client) => {
                    return Self {
                        client: Some(client),
                        plugin_id: Some(binding.plugin_id.clone()),
                    };
                }
                Err(e) => {
                    tracing::warn!("画质评分插件 {} 进程装配失败，跳过: {e}", binding.plugin_id);
                }
            }
        }
        Self::default()
    }

    pub fn is_enabled(&self) -> bool {
        self.client.is_some()
    }

    pub fn plugin_id(&self) -> Option<&str> {
        self.plugin_id.as_deref()
    }

    /// 调用插件对整图打分；未装配插件或调用失败时返回 None。
    pub fn score(
        &mut self,
        img: &DynamicImage,
        subject_bbox: Option<BBox>,
        is_bird: bool,
        bif_embedding_margin: Option<f32>,
    ) -> Option<QualityMetrics> {
        let client = self.client.as_mut()?;
        let png = crate::process_backend::encode_full_image(img);
        if png.is_empty() {
            return None;
        }
        let bbox = subject_bbox.map(|b| serde_json::json!([b.x1, b.y1, b.x2, b.y2]));
        let params = serde_json::json!({
            "image_png_b64": BASE64.encode(&png),
            "subject_bbox": bbox,
            "is_bird": is_bird,
            "bif_embedding_margin": bif_embedding_margin,
        });
        match client.request(METHOD_SCORE_QUALITY, params) {
            Ok(value) => Some(QualityMetrics {
                subject_sharpness: value
                    .get("subject_sharpness")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32),
                head_sharpness: value
                    .get("head_sharpness")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32),
                aesthetic_score: value
                    .get("aesthetic_score")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32),
                quality_score: value
                    .get("quality_score")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32),
                is_in_flight: value
                    .get("is_in_flight")
                    .and_then(serde_json::Value::as_bool),
            }),
            Err(err) => {
                tracing::warn!(
                    "画质评分插件 {} 调用失败: {err}",
                    self.plugin_id.as_deref().unwrap_or("unknown")
                );
                None
            }
        }
    }
}
