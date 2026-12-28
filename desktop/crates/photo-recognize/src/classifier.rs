//! 分类器后端接缝。
//!
//! 当前唯一实现是 BioCLIP（`bioclip.rs`）：名录子集余弦检索 → 标签本身就是学名 →
//! 名录只做补充。接缝保留是为了后续换/加通用分类模型时管线零改动——
//! 管线（检测、分类、交叉验证、进度、结果拼装）只认 `Classified`，不关心后端实现。

use image::DynamicImage;
use photo_domain::{BBox, RecognitionFailureStage, TaxonCandidate, TaxonMatch};

use crate::RecognizeError;
use crate::catalog::CatalogDb;

/// 分类器能力种类（通用开放集 vs 垂类闭集专精）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassifierKind {
    /// 通用开放集分类器（如 BioCLIP 2.5），可做全物种检索与粗类核验
    GeneralOpenSet { embed_space: String },
    /// 垂类闭集专精分类器（如 BirdTrace 鸟类、未来昆虫/植物模型）
    DomainSpecialist {
        /// 对应的生物界/纲/门路由域（如 `["Aves"]`）
        domains: Vec<String>,
        /// 触发该专精模型的检测器粗类标签（如 `["bird"]`）
        trigger_classes: Vec<String>,
        /// 同触发类多专精竞争时的优先级（高优先级优先）
        priority: i32,
    },
}

/// 无通用核验器（Standalone Specialist Mode）下的独立防误检守卫参数。
#[derive(Debug, Clone, PartialEq)]
pub struct StandaloneGuardConfig {
    /// 无核验器时的最低检测分数门槛（推荐 0.45）
    pub min_det_score: f32,
    /// 无核验器时的最低置信度门槛（0–100，推荐 55.0；低于此值降为 NeedsReview）
    pub min_confidence: f32,
    /// 自动无框或全部过滤后是否允许用闭集专精对整图兜底（闭集专精默认 false）
    pub allow_whole_image_fallback: bool,
}

impl Default for StandaloneGuardConfig {
    fn default() -> Self {
        Self {
            min_det_score: 0.45,
            min_confidence: 55.0,
            allow_whole_image_fallback: false,
        }
    }
}

/// 分类器能力描述（供动态识别管线路由与 Standalone 防误检守卫读取）。
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierCapabilities {
    pub plugin_id: String,
    pub backend_id: String,
    pub kind: ClassifierKind,
    pub can_verify_coarse: bool,
    pub guard: StandaloneGuardConfig,
}

/// 一次分类 + 落到物种的结果。
pub struct Classified {
    /// Top-1 物种结论（None = 没落到任何物种）
    pub taxon: Option<TaxonMatch>,
    /// Top-1 识别器类别号（诊断用）
    pub class_index: Option<u32>,
    /// Top-1 置信度（0–100，BioCLIP 为余弦相似度 × 100）
    pub confidence: Option<f32>,
    /// 其余候选（不含 Top-1）
    pub candidates: Vec<TaxonCandidate>,
    /// 失败阶段：None = 有结论；Classification = 推理失败；Mapping = 推理成功但没落到物种
    pub failure: RecognitionFailureStage,
    /// 产生该结论的插件 ID（如 `"pitta.classifier.birdtrace"`；测试或未绑定插件时可为 `None`）
    pub backend_plugin_id: Option<String>,
}

/// 识别后端。
///
/// `Send`：识别器要常驻缓存（`photo-ui` 的批量识别与框选识别共用同一个实例，
/// 装配一次约 1-2s），实例会跨到后台执行器线程。
pub trait Classifier: Send {
    /// 对给定区域分类并落到物种。
    ///
    /// 推理层故障返回 Err（管线映射为 NeedsReview(Classification)）；
    /// 业务失败（没映射上）体现在 `Classified::failure`。
    fn classify(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Classified, RecognizeError>;

    /// 对同一张图上的多个候选框批量分类并落到物种。
    ///
    /// 默认逐框回退到 [`Classifier::classify`]；BioCLIP 实现会在单次矩阵检索（`rank`）
    /// 内完成所有主体的 top-k 排序，并尽量复用单次批量推理，大幅降低多主体场景内存带宽开销。
    /// 单个框失败只影响对应槽位，不拖垮同一张图里的其余主体。
    fn classify_batch(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Vec<Result<Classified, RecognizeError>> {
        bboxes
            .iter()
            .map(|&bbox| self.classify(catalog, img, bbox))
            .collect()
    }

    /// 稳定标识：进日志与结果诊断（当前恒为 `"bioclip"`）
    fn backend(&self) -> &'static str;

    /// 产生溯源的插件 ID（如 `"pitta.taxon.bioclip25-cn"` 或 `"pitta.classifier.birdtrace"`）。
    fn plugin_id(&self) -> &str {
        self.backend()
    }

    /// 返回分类器能力与独立守卫配置（供动态管线路由与防误检策略使用）。
    fn capabilities(&self) -> ClassifierCapabilities {
        let backend_id = self.backend().to_string();
        ClassifierCapabilities {
            plugin_id: self.plugin_id().to_string(),
            backend_id: backend_id.clone(),
            kind: ClassifierKind::GeneralOpenSet {
                embed_space: backend_id,
            },
            can_verify_coarse: true,
            guard: StandaloneGuardConfig {
                min_det_score: 0.25,
                min_confidence: 0.0,
                allow_whole_image_fallback: true,
            },
        }
    }

    /// 协同模式下直通专精分类器的最低检测分数门槛（默认 0.60）。
    fn direct_min_det_score(&self) -> f32 {
        0.60
    }

    /// 协同模式下低于该置信度时回验通用粗类核验器（默认 85.0%）。
    fn verify_below_confidence(&self) -> f32 {
        85.0
    }

    /// 资产版本（`class_index` 的语义依赖它；没有版本信息时为 None）
    fn asset_version(&self) -> Option<String> {
        None
    }

    /// 当前识别是否启用了地区过滤（诊断/冒烟用；默认无）。
    fn region_filter_active(&self) -> bool {
        false
    }

    /// 原地热切换地区过滤（空串切回全国 = 关闭过滤），返回切换后地区过滤是否生效。
    fn set_region(&mut self, _region: &str) -> bool {
        false
    }

    /// 可选：读取最近一次分类该主体框时由视觉 embedding 计算的「飞版 vs 停栖」余弦差值
    /// （正值偏飞版，负值偏停栖；未加载飞版原型或非嵌入后端返回 None）。
    fn last_bif_margin_for(&self, _bbox: BBox) -> Option<f32> {
        None
    }

    /// 可选：读取最近一次分类该主体框时由视觉塔计算的 L2 归一化特征向量（零额外推理开销）。
    fn last_embedding_for(&self, _bbox: BBox) -> Option<Vec<f32>> {
        None
    }

    /// 可选：主动对图像指定框计算一次 L2 归一化视觉特征向量（当主主体由 BirdTrace 1-pass 直出、
    /// 或独立批量提取语义向量时按需调用；非视觉嵌入后端返回 `Ok(None)`）。
    fn embed_region(
        &mut self,
        _img: &DynamicImage,
        _bbox: BBox,
    ) -> Result<Option<Vec<f32>>, RecognizeError> {
        Ok(None)
    }

    /// 可选：基于已算出的视觉特征向量计算「飞版 vs 停栖」原型余弦差值（未加载原型返回 None）。
    fn score_bif_margin_of(&self, _embedding: &[f32]) -> Option<f32> {
        None
    }
}
