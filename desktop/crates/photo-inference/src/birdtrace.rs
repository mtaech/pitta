//! BirdTrace-FastViT-MA36-10K 专职鸟类分类后端（可选资产）。
//!
//! 当 `models/birdtrace.onnx` 与 `data/taxon/birdtrace_map.json` 同时存在时由 [`crate::Recognizer`]
//! 自动启用，仅承接经检测器确认（或 BioCLIP 验证为鸟纲）的鸟类主体框；缺失时优雅降级全走 BioCLIP 2。
//!
//! ## 推理契约（严格对齐上游 `warden123/BirdTrace-FastViT-MA36-10K`）
//! - 输入 `image`: `float32 [1, 3, 384, 384]`（NCHW RGB，`[0.0, 1.0]`；
//!   **ONNX 图已内嵌 ImageNet mean/std 归一化，禁止外部二次归一化**）
//! - 裁切：必须采用**以鸟为中心、带真实背景的正方形裁剪**（`DEFAULT_SQUARE_PAD_SCALE = 1.30`），
//!   避免矩形压扁破坏鸟体比例导致掉点与高置信误判
//! - 输出 `visual_logits`: `float32 [1, 10480]`（raw logits，无 softmax/地理先验）
//! - 地理先验与过滤：
//!   - 始终屏蔽 4 个杂交种条目（`hybrid == true`）
//!   - 全国模式（`region == ""`）：对非中国分布鸟种施加温和软惩罚（`-NON_CHINA_LOGIT_PENALTY`），
//!     既压制非洲/美洲相似种对国内鸟种小图的干扰，又允许清晰拍摄的境外/动物园/迷鸟胜出
//!   - 省级过滤模式（`region != ""`）：与 BioCLIP 2 同口径，基于 `bird_regions.json` 硬过滤外省鸟种
//!     （仅限中国鸟；无地区记录的中国鸟按盲区放行）

use std::collections::{HashMap, HashSet};
use std::path::Path;

use image::{DynamicImage, GenericImageView, Rgb, RgbImage, imageops::FilterType};
use ort::session::Session;
use ort::value::Tensor;
use photo_domain::{BBox, CnLevel, RecognitionFailureStage, TaxonCandidate, TaxonMatch};
use serde::Deserialize;

use crate::RecognizeError;
use crate::bioclip::resolve_aux_asset;
use crate::catalog::CatalogDb;
use crate::classifier::{
    Classified, Classifier, ClassifierCapabilities, ClassifierKind, StandaloneGuardConfig,
};
use crate::model::ort_error;
use crate::region::{
    BIRD_COUNTRIES_JSON, CHINA_COUNTRY_CODE, RegionSelection, load_bird_countries_from_file,
    parse_region_spec,
};

/// 专职鸟类分类模型文件名（可选，CC BY-NC 4.0）
pub const MODEL_FILE: &str = "birdtrace.onnx";

/// 离线鸟种类别映射表文件名（位于 `data/taxon/`，由 `scripts/build_birdtrace_map.py` 生成）
pub const MAP_FILE: &str = "birdtrace_map.json";

/// 省级鸟种分布文件名（与 BioCLIP 共用 `data/taxon/bird_regions.json`）
const REGION_JSON: &str = "bird_regions.json";

/// BirdTrace 输入边长（384×384 正方形）
pub const INPUT_SIZE: usize = 384;

/// 保留的 Top-K 数量（Top-1 + 4 候选 = 5）
const TOPK: usize = 5;

/// 正方形裁切边长相对主体长边的外扩倍率（以鸟为中心、保留真实背景）
pub const DEFAULT_SQUARE_PAD_SCALE: f32 = 1.30;

/// 全国模式下对非中国分布鸟种的 logit 软惩罚：
/// 实测能消除小图麻雀被非洲/北美相似种（logit 差 0.7–2.3）干扰的问题，
/// 同时清晰拍摄的境外/动物园/迷鸟（logit 差常 >10）仍可正常胜出。
pub const NON_CHINA_LOGIT_PENALTY: f32 = 4.0;

/// 当正方形裁切边长超出源图短边时的居中补边灰度（与检测 LetterBox 一致）
const PAD_GRAY: Rgb<u8> = Rgb([114, 114, 114]);

/// `birdtrace_map.json` 单条类别映射
#[derive(Debug, Clone, Deserialize)]
pub struct BirdTraceEntry {
    pub latin: String,
    #[serde(default)]
    pub en: String,
    #[serde(default)]
    pub cn: String,
    #[serde(default)]
    pub cn_level: String,
    #[serde(default)]
    pub ranks: Vec<String>,
    #[serde(default)]
    pub in_china: bool,
    #[serde(default)]
    pub region_key: Option<String>,
    #[serde(default)]
    pub hybrid: bool,
}

impl BirdTraceEntry {
    fn parsed_cn_level(&self) -> CnLevel {
        if self.cn.is_empty() {
            return CnLevel::Missing;
        }
        match self.cn_level.as_str() {
            "species" => CnLevel::Species,
            "genus" => CnLevel::Genus,
            "family" => CnLevel::Family,
            _ => CnLevel::Species,
        }
    }
}

/// BirdTrace 离线类别映射资产
#[derive(Debug, Clone, Deserialize)]
pub struct BirdTraceMap {
    pub schema: u32,
    pub model: String,
    pub num_classes: usize,
    pub entries: Vec<Option<BirdTraceEntry>>,
}

impl BirdTraceMap {
    /// 从 `birdtrace_map.json` 加载并校验 schema 与类别数一致性。
    pub fn load(path: &Path) -> Result<Self, RecognizeError> {
        let bytes = std::fs::read(path)?;
        let map: Self = serde_json::from_slice(&bytes)?;
        if map.schema != 1 {
            return Err(RecognizeError::ModelLoad(format!(
                "BirdTrace 映射表 schema 版本不受支持: {}（期望 1，路径 {}）",
                map.schema,
                path.display()
            )));
        }
        if map.entries.len() != map.num_classes || map.num_classes == 0 {
            return Err(RecognizeError::ModelLoad(format!(
                "BirdTrace 映射表长度与 num_classes 不一致: entries={} vs num_classes={}（{}）",
                map.entries.len(),
                map.num_classes,
                path.display()
            )));
        }
        Ok(map)
    }

    pub fn class_count(&self) -> usize {
        self.num_classes
    }
}

/// BirdTrace 地区过滤状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BirdTraceRegionMode {
    /// 全球（不限地区）：仅屏蔽杂交种，取消所有地理软先验惩罚
    Global,
    /// 中国全国：屏蔽杂交种 + 对非中国鸟施加软先验惩罚（`-NON_CHINA_LOGIT_PENALTY`）
    National,
    /// 指定国家/地区（非中国）：屏蔽杂交种 + 对非该国分布鸟种施加软先验惩罚
    Country {
        code: String,
        in_country: Vec<bool>,
        active_classes: usize,
    },
    /// 中国省级过滤：仅保留目标省有记录（或无地区数据的盲区中国鸟），屏蔽外省与境外鸟
    Province {
        allowed: Vec<bool>,
        active_classes: usize,
    },
}

/// 根据地区编码与省级分布构建 BirdTrace 地区策略（不含国家级分布表时的兼容入口）。
pub fn build_birdtrace_region_mode(
    region: &str,
    map: &BirdTraceMap,
    bird_regions: &HashMap<String, HashMap<String, u32>>,
) -> BirdTraceRegionMode {
    build_birdtrace_region_mode_with_countries(region, map, bird_regions, &HashMap::new())
}

/// 根据地区编码、`bird_regions.json`（中国省级）与 `bird_countries.json`（全球各国）
/// 构建 BirdTrace 地区策略。
///
/// 规则：
/// - `GLOBAL` → `Global`（取消非中国软惩罚，所有非杂交全球鸟平等竞争）
/// - `""` 或 `CN` → `National`（中国全国软先验）
/// - 其他 ISO 国家码（如 `JP`, `US`）→ 若 `bird_countries` 有该国数据则 `Country` 软先验
///   （在目标国有记录或无任何国家数据的盲区鸟种不降权，其余降权 `-NON_CHINA_LOGIT_PENALTY`）；
///   数据缺失或无命中时回落 `Global`
/// - 中国省份名（如 `浙江省`）→ `Province` 硬过滤（同 BioCLIP 2 口径）
pub fn build_birdtrace_region_mode_with_countries(
    region: &str,
    map: &BirdTraceMap,
    bird_regions: &HashMap<String, HashMap<String, u32>>,
    bird_countries: &HashMap<String, HashSet<String>>,
) -> BirdTraceRegionMode {
    match parse_region_spec(region) {
        RegionSelection::Global => BirdTraceRegionMode::Global,
        RegionSelection::Country(code) if code == CHINA_COUNTRY_CODE => {
            BirdTraceRegionMode::National
        }
        RegionSelection::Country(code) => {
            if bird_countries.is_empty() {
                return BirdTraceRegionMode::Global;
            }
            let mut in_country = Vec::with_capacity(map.entries.len());
            let mut active_classes = 0usize;
            let mut matched_in_target = 0usize;
            for entry_opt in &map.entries {
                let keep = match entry_opt {
                    None => false,
                    Some(entry) if entry.hybrid => false,
                    Some(entry) => {
                        match photo_recognize::region::is_species_in_country(
                            bird_countries,
                            &entry.latin,
                            entry.region_key.as_deref(),
                            &code,
                        ) {
                            None => true, // 数据盲区不施加惩罚
                            Some(true) => {
                                matched_in_target += 1;
                                true
                            }
                            Some(false) => false,
                        }
                    }
                };
                if keep {
                    active_classes += 1;
                }
                in_country.push(keep);
            }
            if matched_in_target == 0 {
                BirdTraceRegionMode::Global
            } else {
                BirdTraceRegionMode::Country {
                    code,
                    in_country,
                    active_classes,
                }
            }
        }
        RegionSelection::ChinaProvince(prov) => {
            if bird_regions.is_empty() {
                return BirdTraceRegionMode::National;
            }
            if !photo_recognize::region::CHINA_PROVINCES.contains(&prov.as_str())
                && !bird_regions.values().any(|m| m.contains_key(prov.as_str()))
            {
                return BirdTraceRegionMode::National;
            }
            let mut allowed = Vec::with_capacity(map.entries.len());
            let mut active_classes = 0usize;
            for entry_opt in &map.entries {
                let keep = match entry_opt {
                    None => false,
                    Some(entry) if entry.hybrid || !entry.in_china => false,
                    Some(entry) => photo_recognize::region::is_species_allowed_in_province(
                        bird_regions,
                        &entry.latin,
                        entry.region_key.as_deref(),
                        &prov,
                    ),
                };
                if keep {
                    active_classes += 1;
                }
                allowed.push(keep);
            }

            if active_classes == 0 {
                BirdTraceRegionMode::National
            } else {
                BirdTraceRegionMode::Province {
                    allowed,
                    active_classes,
                }
            }
        }
    }
}

/// BirdTrace-FastViT-MA36-10K 分类后端。
pub struct BirdTraceClassifier {
    session: Session,
    backend: photo_recognize::Backend,
    fallback_model_path: Option<std::path::PathBuf>,
    map: BirdTraceMap,
    bird_regions: HashMap<String, HashMap<String, u32>>,
    bird_countries: HashMap<String, HashSet<String>>,
    region_name: String,
    region_mode: BirdTraceRegionMode,
    /// 若未来用户替换为重导出的动态 batch ONNX（第 0 维非静态 1），可走单次批推；
    /// 官方 `model.onnx` 为静态 `[1, 3, 384, 384]`，固定逐框推理。
    supports_dynamic_batch: bool,
    plugin_id: String,
    domains: Vec<String>,
    trigger_classes: Vec<String>,
    priority: i32,
    guard: StandaloneGuardConfig,
    direct_min_det_score: f32,
    verify_below_confidence: f32,
}

impl BirdTraceClassifier {
    /// 从已加载的 ONNX Session 与 `taxon_dir`（含 `birdtrace_map.json`、可选 `bird_regions.json` 与 `bird_countries.json`）装配。
    pub fn with_region(
        session: Session,
        taxon_dir: &Path,
        region: &str,
    ) -> Result<Self, RecognizeError> {
        Self::with_region_and_fallback(
            session,
            &taxon_dir.join(MAP_FILE),
            taxon_dir,
            taxon_dir,
            region,
            "pitta.classifier.birdtrace",
            StandaloneGuardConfig::default(),
        )
    }

    /// 双目录资产解析装配：映射表从 `map_path` 加载，`bird_regions.json` 与 `bird_countries.json`
    /// 优先查 `primary_dir`（插件包目录），缺省回退读取宿主 `builtin_data_dir`（或其 `taxon/` 子目录）。
    pub fn with_region_and_fallback(
        session: Session,
        map_path: &Path,
        primary_dir: &Path,
        builtin_data_dir: &Path,
        region: &str,
        plugin_id: impl Into<String>,
        guard: StandaloneGuardConfig,
    ) -> Result<Self, RecognizeError> {
        let map = BirdTraceMap::load(map_path)?;
        let bird_regions = resolve_aux_asset(primary_dir, builtin_data_dir, REGION_JSON)
            .map(|p| load_bird_regions(&p))
            .unwrap_or_default();
        let bird_countries = resolve_aux_asset(primary_dir, builtin_data_dir, BIRD_COUNTRIES_JSON)
            .map(|p| load_bird_countries_from_file(&p))
            .unwrap_or_default();
        let supports_dynamic_batch = session
            .inputs()
            .first()
            .and_then(|inp| inp.dtype().tensor_shape())
            .and_then(|shape| shape.first().copied())
            .is_some_and(|dim0| dim0 < 0);

        let mut this = Self {
            session,
            backend: photo_recognize::Backend::Cpu,
            fallback_model_path: None,
            map,
            bird_regions,
            bird_countries,
            region_name: String::new(),
            region_mode: BirdTraceRegionMode::National,
            supports_dynamic_batch,
            plugin_id: plugin_id.into(),
            domains: vec!["Aves".to_string()],
            trigger_classes: vec!["bird".to_string()],
            priority: 100,
            guard,
            direct_min_det_score: 0.60,
            verify_below_confidence: 85.0,
        };
        if !region.trim().is_empty() {
            this.set_region(region);
        }
        Ok(this)
    }

    pub fn with_fallback_model_path(
        mut self,
        model_path: impl Into<std::path::PathBuf>,
        backend: photo_recognize::Backend,
    ) -> Self {
        self.fallback_model_path = Some(model_path.into());
        self.backend = backend;
        self
    }

    pub fn with_extension_overrides(
        mut self,
        domains: Vec<String>,
        trigger_classes: Vec<String>,
        priority: i32,
        direct_min_det_score: f32,
        verify_below_confidence: f32,
    ) -> Self {
        if !domains.is_empty() {
            self.domains = domains;
        }
        if !trigger_classes.is_empty() {
            self.trigger_classes = trigger_classes;
        }
        self.priority = priority;
        self.direct_min_det_score = direct_min_det_score;
        self.verify_below_confidence = verify_below_confidence;
        self
    }

    pub fn class_count(&self) -> usize {
        self.map.class_count()
    }

    /// 原地热切换地区过滤（<1ms）。
    pub fn set_region(&mut self, region: &str) -> bool {
        let canonical = parse_region_spec(region).canonical_spec();
        if self.region_name == canonical {
            return self.region_filter_active();
        }
        self.region_mode = build_birdtrace_region_mode_with_countries(
            &canonical,
            &self.map,
            &self.bird_regions,
            &self.bird_countries,
        );
        self.region_name = canonical.clone();
        match &self.region_mode {
            BirdTraceRegionMode::Global => {
                tracing::info!("[BirdTrace] 全球模式生效（无地区过滤与地理先验惩罚）")
            }
            BirdTraceRegionMode::Country {
                code,
                active_classes,
                ..
            } => tracing::info!(
                "[BirdTrace] 国家级软先验生效：{}，当地/盲区 {}/{} 类（非当地 -{:.1}）",
                code,
                active_classes,
                self.map.class_count(),
                NON_CHINA_LOGIT_PENALTY
            ),
            BirdTraceRegionMode::Province { active_classes, .. } => tracing::info!(
                "[BirdTrace] 省级鸟种过滤生效：{}，允许 {}/{} 类",
                canonical,
                active_classes,
                self.map.class_count()
            ),
            BirdTraceRegionMode::National if !canonical.is_empty() => tracing::info!(
                "[BirdTrace] 地区 {} 无可用省级过滤数据，回退中国全国软先验模式",
                canonical
            ),
            BirdTraceRegionMode::National => {
                tracing::info!("[BirdTrace] 地区过滤已设为中国全国（软先验模式）")
            }
        }
        self.region_filter_active()
    }

    pub fn region_filter_active(&self) -> bool {
        matches!(
            self.region_mode,
            BirdTraceRegionMode::Province { .. } | BirdTraceRegionMode::Country { .. }
        )
    }

    fn run_single(&mut self, img: &DynamicImage, bbox: BBox) -> Result<Vec<f32>, RecognizeError> {
        let mut data = Vec::with_capacity(3 * INPUT_SIZE * INPUT_SIZE);
        preprocess_square_into(img, bbox, DEFAULT_SQUARE_PAD_SCALE, &mut data);
        let input = Tensor::from_array((
            [1usize, 3, INPUT_SIZE, INPUT_SIZE],
            data.clone().into_boxed_slice(),
        ))
        .map_err(ort_error)?;
        let first_attempt: Result<Option<Vec<f32>>, ort::Error> = {
            let outputs = self.session.run(ort::inputs![input]);
            match outputs {
                Ok(out) => {
                    if out.len() == 0 {
                        Ok(None)
                    } else {
                        out[0]
                            .try_extract_tensor::<f32>()
                            .map(|(_, f)| Some(f.to_vec()))
                    }
                }
                Err(e) => Err(e),
            }
        };
        let flat_vec = match first_attempt {
            Ok(Some(v)) => v,
            Ok(None) => return Err(RecognizeError::ClassificationOutputEmpty),
            Err(e) => {
                let path_clone = self.fallback_model_path.clone();
                if crate::model::try_fallback_session_to_cpu(
                    &mut self.session,
                    &mut self.backend,
                    path_clone.as_deref(),
                    &e,
                ) {
                    let retry_input = Tensor::from_array((
                        [1usize, 3, INPUT_SIZE, INPUT_SIZE],
                        data.into_boxed_slice(),
                    ))
                    .map_err(ort_error)?;
                    let outputs = self
                        .session
                        .run(ort::inputs![retry_input])
                        .map_err(ort_error)?;
                    if outputs.len() == 0 {
                        return Err(RecognizeError::ClassificationOutputEmpty);
                    }
                    let (_shape, flat) =
                        outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
                    flat.to_vec()
                } else {
                    return Err(ort_error(e));
                }
            }
        };
        if flat_vec.len() != self.map.num_classes {
            return Err(RecognizeError::ModelLoad(format!(
                "BirdTrace 输出维度应为 {}，实际 {}",
                self.map.num_classes,
                flat_vec.len()
            )));
        }
        Ok(flat_vec)
    }

    fn run_batch(
        &mut self,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Result<Vec<Vec<f32>>, RecognizeError> {
        let n = bboxes.len();
        let mut data = Vec::with_capacity(n * 3 * INPUT_SIZE * INPUT_SIZE);
        for &bbox in bboxes {
            preprocess_square_into(img, bbox, DEFAULT_SQUARE_PAD_SCALE, &mut data);
        }
        let input = Tensor::from_array((
            [n, 3, INPUT_SIZE, INPUT_SIZE],
            data.clone().into_boxed_slice(),
        ))
        .map_err(ort_error)?;
        let first_attempt: Result<Option<Vec<f32>>, ort::Error> = {
            let outputs = self.session.run(ort::inputs![input]);
            match outputs {
                Ok(out) => {
                    if out.len() == 0 {
                        Ok(None)
                    } else {
                        out[0]
                            .try_extract_tensor::<f32>()
                            .map(|(_, f)| Some(f.to_vec()))
                    }
                }
                Err(e) => Err(e),
            }
        };
        let flat_vec = match first_attempt {
            Ok(Some(v)) => v,
            Ok(None) => return Err(RecognizeError::ClassificationOutputEmpty),
            Err(e) => {
                let path_clone = self.fallback_model_path.clone();
                if crate::model::try_fallback_session_to_cpu(
                    &mut self.session,
                    &mut self.backend,
                    path_clone.as_deref(),
                    &e,
                ) {
                    let retry_input = Tensor::from_array((
                        [n, 3, INPUT_SIZE, INPUT_SIZE],
                        data.into_boxed_slice(),
                    ))
                    .map_err(ort_error)?;
                    let outputs = self
                        .session
                        .run(ort::inputs![retry_input])
                        .map_err(ort_error)?;
                    if outputs.len() == 0 {
                        return Err(RecognizeError::ClassificationOutputEmpty);
                    }
                    let (_shape, flat) =
                        outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
                    flat.to_vec()
                } else {
                    return Err(ort_error(e));
                }
            }
        };
        let expected = n * self.map.num_classes;
        if flat_vec.len() != expected {
            return Err(RecognizeError::ModelLoad(format!(
                "BirdTrace 批量输出长度应为 {expected} ({n}×{})，实际 {}",
                self.map.num_classes,
                flat_vec.len()
            )));
        }
        Ok(flat_vec
            .chunks_exact(self.map.num_classes)
            .map(|c| c.to_vec())
            .collect())
    }

    fn logits_to_classified(
        &self,
        catalog: &CatalogDb,
        logits: &[f32],
    ) -> Result<Classified, RecognizeError> {
        let ranked = rank_logits(logits, &self.map, &self.region_mode, TOPK);
        let &(top_prob, top_idx) = ranked
            .first()
            .ok_or(RecognizeError::ClassificationOutputEmpty)?;
        let taxon = self.build_taxon(catalog, top_idx as usize);
        let candidates = ranked
            .iter()
            .skip(1)
            .map(|&(prob, idx)| TaxonCandidate {
                class_index: idx,
                confidence: prob,
                taxon: self.build_taxon(catalog, idx as usize),
            })
            .collect();
        let failure = if taxon.is_some() {
            RecognitionFailureStage::None
        } else {
            RecognitionFailureStage::Mapping
        };
        Ok(Classified {
            taxon,
            class_index: Some(top_idx),
            confidence: Some(top_prob),
            candidates,
            failure,
            backend_plugin_id: Some(self.plugin_id.clone()),
        })
    }

    fn build_taxon(&self, catalog: &CatalogDb, idx: usize) -> Option<TaxonMatch> {
        let entry = self.map.entries.get(idx)?.as_ref()?;
        let mut taxon = TaxonMatch {
            taxon_id: None,
            cn_name: entry.cn.clone(),
            latin_name: entry.latin.clone(),
            cn_level: entry.parsed_cn_level(),
            ranks: entry.ranks.clone(),
        };
        let from_catalog = catalog.resolve_latin(&entry.latin).or_else(|| {
            entry
                .region_key
                .as_deref()
                .and_then(|k| catalog.resolve_latin(k))
        });
        if let Some(cat) = from_catalog {
            taxon.taxon_id = cat.taxon_id;
            if taxon.cn_name.is_empty() && !cat.cn_name.is_empty() {
                taxon.cn_name = cat.cn_name;
                taxon.cn_level = CnLevel::Species;
            }
        }
        Some(taxon)
    }
}

impl Classifier for BirdTraceClassifier {
    fn classify(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Classified, RecognizeError> {
        let logits = self.run_single(img, bbox)?;
        self.logits_to_classified(catalog, &logits)
    }

    fn classify_batch(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Vec<Result<Classified, RecognizeError>> {
        if bboxes.is_empty() {
            return Vec::new();
        }
        if bboxes.len() > 1 && self.supports_dynamic_batch {
            match self.run_batch(img, bboxes) {
                Ok(rows) => {
                    return rows
                        .iter()
                        .map(|logits| self.logits_to_classified(catalog, logits))
                        .collect();
                }
                Err(e) => {
                    tracing::warn!(
                        "[BirdTrace] 批量推理 (batch={}) 失败，回退逐框推理: {e}",
                        bboxes.len()
                    );
                }
            }
        }
        bboxes
            .iter()
            .map(|&bbox| self.classify(catalog, img, bbox))
            .collect()
    }

    fn backend(&self) -> &'static str {
        "birdtrace"
    }

    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn capabilities(&self) -> ClassifierCapabilities {
        ClassifierCapabilities {
            plugin_id: self.plugin_id.clone(),
            backend_id: "birdtrace".to_string(),
            kind: ClassifierKind::DomainSpecialist {
                domains: self.domains.clone(),
                trigger_classes: self.trigger_classes.clone(),
                priority: self.priority,
            },
            can_verify_coarse: false,
            guard: self.guard.clone(),
        }
    }

    fn direct_min_det_score(&self) -> f32 {
        self.direct_min_det_score
    }

    fn verify_below_confidence(&self) -> f32 {
        self.verify_below_confidence
    }

    fn asset_version(&self) -> Option<String> {
        Some(format!("birdtrace:{}", self.map.num_classes))
    }

    fn region_filter_active(&self) -> bool {
        BirdTraceClassifier::region_filter_active(self)
    }

    fn set_region(&mut self, region: &str) -> bool {
        BirdTraceClassifier::set_region(self, region)
    }
}

fn load_bird_regions(path: &Path) -> HashMap<String, HashMap<String, u32>> {
    photo_recognize::region::load_bird_regions_from_file(path)
}

/// 计算以鸟为中心、带真实背景的正方形裁片，并缩放到 `target_size × target_size`。
///
/// - `side = max(bw_px, bh_px) * pad_scale`；
/// - 当 `side <= min(img_w, img_h)` 时，把正方形平移钳制到图像边界内（100% 真实背景、零拉伸变形）；
/// - 当 `side > min(img_w, img_h)` 时（如整图或贴满短边的大鸟），用 114 中性灰居中补成正方形后再缩放。
pub fn crop_square_context_size(
    img: &DynamicImage,
    bbox: BBox,
    pad_scale: f32,
    target_size: u32,
) -> RgbImage {
    let (orig_w, orig_h) = img.dimensions();
    let w = orig_w.max(1);
    let h = orig_h.max(1);
    let x1 = bbox.x1.min(bbox.x2).clamp(0.0, 1.0) * w as f32;
    let y1 = bbox.y1.min(bbox.y2).clamp(0.0, 1.0) * h as f32;
    let x2 = bbox.x2.max(bbox.x1).clamp(0.0, 1.0) * w as f32;
    let y2 = bbox.y2.max(bbox.y1).clamp(0.0, 1.0) * h as f32;

    let scale = if pad_scale.is_finite() {
        pad_scale.max(1.0)
    } else {
        DEFAULT_SQUARE_PAD_SCALE
    };
    let cx = (x1 + x2) * 0.5;
    let cy = (y1 + y2) * 0.5;
    let side = ((x2 - x1).max(y2 - y1) * scale).max(1.0);
    let min_dim = w.min(h) as f32;

    let square_crop: RgbImage = if side <= min_dim {
        let side_u = (side.round() as u32).clamp(1, w.min(h));
        let max_x = (w - side_u) as f32;
        let max_y = (h - side_u) as f32;
        let sx = (cx - side_u as f32 * 0.5).clamp(0.0, max_x).round() as u32;
        let sy = (cy - side_u as f32 * 0.5).clamp(0.0, max_y).round() as u32;
        img.crop_imm(sx, sy, side_u, side_u).to_rgb8()
    } else {
        let canvas_side = (side.round() as u32).clamp(1, w.max(h).saturating_mul(2));
        let sx = (cx - canvas_side as f32 * 0.5).round() as i64;
        let sy = (cy - canvas_side as f32 * 0.5).round() as i64;
        let ix1 = sx.max(0).min(w as i64) as u32;
        let iy1 = sy.max(0).min(h as i64) as u32;
        let ix2 = (sx + canvas_side as i64).max(0).min(w as i64) as u32;
        let iy2 = (sy + canvas_side as i64).max(0).min(h as i64) as u32;

        let mut canvas = RgbImage::from_pixel(canvas_side, canvas_side, PAD_GRAY);
        if ix2 > ix1 && iy2 > iy1 {
            let sub = img.crop_imm(ix1, iy1, ix2 - ix1, iy2 - iy1).to_rgb8();
            let dst_x = (ix1 as i64 - sx).max(0) as u32;
            let dst_y = (iy1 as i64 - sy).max(0) as u32;
            image::imageops::overlay(&mut canvas, &sub, dst_x as i64, dst_y as i64);
        }
        canvas
    };

    let sz = target_size.max(16);
    image::imageops::resize(&square_crop, sz, sz, FilterType::CatmullRom)
}

/// 计算以鸟为中心、带真实背景的正方形裁片，并缩放到 `INPUT_SIZE × INPUT_SIZE`（384×384）。
pub fn crop_square_context(img: &DynamicImage, bbox: BBox, pad_scale: f32) -> RgbImage {
    crop_square_context_size(img, bbox, pad_scale, INPUT_SIZE as u32)
}

/// 专精模型裁切模式（来自 `plugin.toml` `[extensions.preprocess]`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpecialistCropMode {
    #[default]
    SquareContext,
    Squash,
}

/// 专精模型像素归一化方案。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpecialistNormalizeMode {
    #[default]
    Unit01,
    ImageNet,
    Clip,
}

/// 专精模型预处理参数。
#[derive(Debug, Clone, PartialEq)]
pub struct SpecialistPreprocessConfig {
    pub input_size: usize,
    pub crop_mode: SpecialistCropMode,
    pub pad_scale: f32,
    pub normalize: SpecialistNormalizeMode,
}

impl Default for SpecialistPreprocessConfig {
    fn default() -> Self {
        Self {
            input_size: INPUT_SIZE,
            crop_mode: SpecialistCropMode::SquareContext,
            pad_scale: DEFAULT_SQUARE_PAD_SCALE,
            normalize: SpecialistNormalizeMode::Unit01,
        }
    }
}

/// 专精模型路由与 Standalone 防误检守卫参数。
#[derive(Debug, Clone, PartialEq)]
pub struct SpecialistRoutingConfig {
    pub direct_min_det_score: f32,
    pub verify_below_confidence: f32,
    pub guard: StandaloneGuardConfig,
}

impl Default for SpecialistRoutingConfig {
    fn default() -> Self {
        Self {
            direct_min_det_score: 0.60,
            verify_below_confidence: 85.0,
            guard: StandaloneGuardConfig::default(),
        }
    }
}

fn table_f32(table: &toml::Table, key: &str) -> Option<f32> {
    table.get(key).and_then(|v| match v {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    })
}

/// 通用配置驱动的 ONNX Softmax 垂类专精分类器（`driver = "onnx_softmax_classifier"`）。
///
/// 由 `plugin.toml` 的 `[[extensions]]`、`[extensions.preprocess]` 与 `[extensions.routing]` 驱动，
/// 可直接用于鸟类、昆虫、植物、真菌等闭集垂类专精分类插件。
pub struct OnnxSoftmaxSpecialist {
    session: Session,
    map: BirdTraceMap,
    bird_regions: HashMap<String, HashMap<String, u32>>,
    bird_countries: HashMap<String, HashSet<String>>,
    region_name: String,
    region_mode: BirdTraceRegionMode,
    use_bird_region_filter: bool,
    supports_dynamic_batch: bool,
    plugin_id: String,
    domains: Vec<String>,
    trigger_classes: Vec<String>,
    priority: i32,
    can_verify_coarse: bool,
    preprocess: SpecialistPreprocessConfig,
    routing: SpecialistRoutingConfig,
}

impl OnnxSoftmaxSpecialist {
    /// 从 `plugin.toml` `ExtensionDecl` 解析预处理参数。
    pub fn parse_preprocess_from_decl(
        decl: &photo_plugin::ExtensionDecl,
    ) -> SpecialistPreprocessConfig {
        let mut cfg = SpecialistPreprocessConfig::default();
        if let Some(pp) = decl.get_table("preprocess") {
            if let Some(sz) = pp.get("input_size").and_then(|v| v.as_integer())
                && sz >= 16
            {
                cfg.input_size = sz as usize;
            }
            if let Some(mode) = pp.get("crop_mode").and_then(|v| v.as_str()) {
                cfg.crop_mode = match mode.trim() {
                    "squash" => SpecialistCropMode::Squash,
                    _ => SpecialistCropMode::SquareContext,
                };
            }
            if let Some(pad) = table_f32(pp, "pad_scale")
                && pad.is_finite()
                && pad >= 1.0
            {
                cfg.pad_scale = pad;
            }
            if let Some(norm) = pp.get("normalize").and_then(|v| v.as_str()) {
                cfg.normalize = match norm.trim() {
                    "imagenet" => SpecialistNormalizeMode::ImageNet,
                    "clip" => SpecialistNormalizeMode::Clip,
                    _ => SpecialistNormalizeMode::Unit01,
                };
            }
        }
        cfg
    }

    /// 从 `plugin.toml` `ExtensionDecl` 解析路由与 Standalone 防误检守卫参数。
    pub fn parse_routing_from_decl(decl: &photo_plugin::ExtensionDecl) -> SpecialistRoutingConfig {
        let mut cfg = SpecialistRoutingConfig::default();
        if let Some(rt) = decl.get_table("routing") {
            if let Some(v) = table_f32(rt, "direct_min_det_score")
                && v.is_finite()
            {
                cfg.direct_min_det_score = v.clamp(0.0, 1.0);
            }
            if let Some(v) = table_f32(rt, "verify_below_confidence")
                && v.is_finite()
            {
                cfg.verify_below_confidence = v.clamp(0.0, 100.0);
            }
            if let Some(v) = table_f32(rt, "standalone_min_det_score")
                && v.is_finite()
            {
                cfg.guard.min_det_score = v.clamp(0.05, 0.99);
            }
            if let Some(v) = table_f32(rt, "standalone_min_confidence")
                && v.is_finite()
            {
                cfg.guard.min_confidence = v.clamp(0.0, 100.0);
            }
            if let Some(v) = rt
                .get("standalone_allow_whole_image")
                .and_then(|v| v.as_bool())
            {
                cfg.guard.allow_whole_image_fallback = v;
            }
        }
        cfg
    }

    /// 根据 `plugin.toml` 声明与双目录资产装配通用 ONNX Softmax 专精分类器。
    pub fn from_extension(
        session: Session,
        map_path: &Path,
        primary_dir: &Path,
        builtin_data_dir: &Path,
        plugin_id: impl Into<String>,
        decl: &photo_plugin::ExtensionDecl,
        region: &str,
    ) -> Result<Self, RecognizeError> {
        let map = BirdTraceMap::load(map_path)?;
        let domains = decl.domains();
        let trigger_classes = decl.trigger_classes();
        let priority = decl.priority.unwrap_or(50);
        let can_verify_coarse = decl.can_verify_coarse();
        let preprocess = Self::parse_preprocess_from_decl(decl);
        let routing = Self::parse_routing_from_decl(decl);
        let region_filter_spec = decl.get_str("region_filter").unwrap_or("");
        let use_bird_region_filter = region_filter_spec == "bird_regions_and_countries"
            || (region_filter_spec.is_empty() && domains.iter().any(|d| d == "Aves"));

        let (bird_regions, bird_countries) = if use_bird_region_filter {
            (
                resolve_aux_asset(primary_dir, builtin_data_dir, REGION_JSON)
                    .map(|p| load_bird_regions(&p))
                    .unwrap_or_default(),
                resolve_aux_asset(primary_dir, builtin_data_dir, BIRD_COUNTRIES_JSON)
                    .map(|p| load_bird_countries_from_file(&p))
                    .unwrap_or_default(),
            )
        } else {
            (HashMap::new(), HashMap::new())
        };

        let supports_dynamic_batch = session
            .inputs()
            .first()
            .and_then(|inp| inp.dtype().tensor_shape())
            .and_then(|shape| shape.first().copied())
            .is_some_and(|dim0| dim0 < 0);

        let mut this = Self {
            session,
            map,
            bird_regions,
            bird_countries,
            region_name: String::new(),
            region_mode: if use_bird_region_filter {
                BirdTraceRegionMode::National
            } else {
                BirdTraceRegionMode::Global
            },
            use_bird_region_filter,
            supports_dynamic_batch,
            plugin_id: plugin_id.into(),
            domains,
            trigger_classes,
            priority,
            can_verify_coarse,
            preprocess,
            routing,
        };
        if use_bird_region_filter && !region.trim().is_empty() {
            this.set_region(region);
        }
        Ok(this)
    }

    pub fn class_count(&self) -> usize {
        self.map.class_count()
    }

    fn preprocess_into(&self, img: &DynamicImage, bbox: BBox, out: &mut Vec<f32>) {
        let sz = self.preprocess.input_size;
        let resized = match self.preprocess.crop_mode {
            SpecialistCropMode::SquareContext => {
                crop_square_context_size(img, bbox, self.preprocess.pad_scale, sz as u32)
            }
            SpecialistCropMode::Squash => {
                let (orig_w, orig_h) = img.dimensions();
                let w = orig_w.max(1);
                let h = orig_h.max(1);
                let expanded = crate::bioclip::expand_bbox_with_context(
                    bbox,
                    (self.preprocess.pad_scale - 1.0).max(0.0),
                );
                let cx1 = ((expanded.x1 * w as f32).floor() as u32).min(w - 1);
                let cy1 = ((expanded.y1 * h as f32).floor() as u32).min(h - 1);
                let cx2 = ((expanded.x2 * w as f32).ceil() as u32).max(cx1 + 1).min(w);
                let cy2 = ((expanded.y2 * h as f32).ceil() as u32).max(cy1 + 1).min(h);
                let crop = img.crop_imm(cx1, cy1, cx2 - cx1, cy2 - cy1).to_rgb8();
                image::imageops::resize(&crop, sz as u32, sz as u32, FilterType::CatmullRom)
            }
        };
        let (mean, std) = match self.preprocess.normalize {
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
        let base = out.len();
        out.resize(base + 3 * plane, 0.0);
        for (i, px) in resized.pixels().enumerate() {
            for c in 0..3 {
                out[base + c * plane + i] = (px[c] as f32 / 255.0 - mean[c]) / std[c];
            }
        }
    }

    fn run_single(&mut self, img: &DynamicImage, bbox: BBox) -> Result<Vec<f32>, RecognizeError> {
        let sz = self.preprocess.input_size;
        let mut data = Vec::with_capacity(3 * sz * sz);
        self.preprocess_into(img, bbox, &mut data);
        let input = Tensor::from_array(([1usize, 3, sz, sz], data.into_boxed_slice()))
            .map_err(ort_error)?;
        let outputs = self.session.run(ort::inputs![input]).map_err(ort_error)?;
        if outputs.len() == 0 {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        let (_shape, flat) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
        if flat.len() != self.map.num_classes {
            return Err(RecognizeError::ModelLoad(format!(
                "专精分类器 {} 输出维度应为 {}，实际 {}",
                self.plugin_id,
                self.map.num_classes,
                flat.len()
            )));
        }
        Ok(flat.to_vec())
    }

    fn run_batch(
        &mut self,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Result<Vec<Vec<f32>>, RecognizeError> {
        let n = bboxes.len();
        let sz = self.preprocess.input_size;
        let mut data = Vec::with_capacity(n * 3 * sz * sz);
        for &bbox in bboxes {
            self.preprocess_into(img, bbox, &mut data);
        }
        let input =
            Tensor::from_array(([n, 3, sz, sz], data.into_boxed_slice())).map_err(ort_error)?;
        let outputs = self.session.run(ort::inputs![input]).map_err(ort_error)?;
        if outputs.len() == 0 {
            return Err(RecognizeError::ClassificationOutputEmpty);
        }
        let (_shape, flat) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
        let expected = n * self.map.num_classes;
        if flat.len() != expected {
            return Err(RecognizeError::ModelLoad(format!(
                "专精分类器 {} 批量输出长度应为 {expected}，实际 {}",
                self.plugin_id,
                flat.len()
            )));
        }
        Ok(flat
            .chunks_exact(self.map.num_classes)
            .map(|c| c.to_vec())
            .collect())
    }

    fn logits_to_classified(
        &self,
        catalog: &CatalogDb,
        logits: &[f32],
    ) -> Result<Classified, RecognizeError> {
        let ranked = rank_logits(logits, &self.map, &self.region_mode, TOPK);
        let &(top_prob, top_idx) = ranked
            .first()
            .ok_or(RecognizeError::ClassificationOutputEmpty)?;
        let taxon = self.build_taxon(catalog, top_idx as usize);
        let candidates = ranked
            .iter()
            .skip(1)
            .map(|&(prob, idx)| TaxonCandidate {
                class_index: idx,
                confidence: prob,
                taxon: self.build_taxon(catalog, idx as usize),
            })
            .collect();
        let failure = if taxon.is_some() {
            RecognitionFailureStage::None
        } else {
            RecognitionFailureStage::Mapping
        };
        Ok(Classified {
            taxon,
            class_index: Some(top_idx),
            confidence: Some(top_prob),
            candidates,
            failure,
            backend_plugin_id: Some(self.plugin_id.clone()),
        })
    }

    fn build_taxon(&self, catalog: &CatalogDb, idx: usize) -> Option<TaxonMatch> {
        let entry = self.map.entries.get(idx)?.as_ref()?;
        let mut taxon = TaxonMatch {
            taxon_id: None,
            cn_name: entry.cn.clone(),
            latin_name: entry.latin.clone(),
            cn_level: entry.parsed_cn_level(),
            ranks: entry.ranks.clone(),
        };
        let from_catalog = catalog.resolve_latin(&entry.latin).or_else(|| {
            entry
                .region_key
                .as_deref()
                .and_then(|k| catalog.resolve_latin(k))
        });
        if let Some(cat) = from_catalog {
            taxon.taxon_id = cat.taxon_id;
            if taxon.cn_name.is_empty() && !cat.cn_name.is_empty() {
                taxon.cn_name = cat.cn_name;
                taxon.cn_level = CnLevel::Species;
            }
        }
        Some(taxon)
    }
}

impl Classifier for OnnxSoftmaxSpecialist {
    fn classify(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bbox: BBox,
    ) -> Result<Classified, RecognizeError> {
        let logits = self.run_single(img, bbox)?;
        self.logits_to_classified(catalog, &logits)
    }

    fn classify_batch(
        &mut self,
        catalog: &CatalogDb,
        img: &DynamicImage,
        bboxes: &[BBox],
    ) -> Vec<Result<Classified, RecognizeError>> {
        if bboxes.is_empty() {
            return Vec::new();
        }
        if bboxes.len() > 1 && self.supports_dynamic_batch {
            match self.run_batch(img, bboxes) {
                Ok(rows) => {
                    return rows
                        .iter()
                        .map(|logits| self.logits_to_classified(catalog, logits))
                        .collect();
                }
                Err(e) => {
                    tracing::warn!(
                        "[{}] 批量推理 (batch={}) 失败，回退逐框推理: {e}",
                        self.plugin_id,
                        bboxes.len()
                    );
                }
            }
        }
        bboxes
            .iter()
            .map(|&bbox| self.classify(catalog, img, bbox))
            .collect()
    }

    fn backend(&self) -> &'static str {
        if self.plugin_id == "pitta.classifier.birdtrace" {
            "birdtrace"
        } else {
            "onnx_softmax_classifier"
        }
    }

    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn capabilities(&self) -> ClassifierCapabilities {
        ClassifierCapabilities {
            plugin_id: self.plugin_id.clone(),
            backend_id: self.backend().to_string(),
            kind: ClassifierKind::DomainSpecialist {
                domains: self.domains.clone(),
                trigger_classes: self.trigger_classes.clone(),
                priority: self.priority,
            },
            can_verify_coarse: self.can_verify_coarse,
            guard: self.routing.guard.clone(),
        }
    }

    fn direct_min_det_score(&self) -> f32 {
        self.routing.direct_min_det_score
    }

    fn verify_below_confidence(&self) -> f32 {
        self.routing.verify_below_confidence
    }

    fn asset_version(&self) -> Option<String> {
        Some(format!("{}:{}", self.plugin_id, self.map.num_classes))
    }

    fn region_filter_active(&self) -> bool {
        self.use_bird_region_filter
            && matches!(
                self.region_mode,
                BirdTraceRegionMode::Province { .. } | BirdTraceRegionMode::Country { .. }
            )
    }

    fn set_region(&mut self, region: &str) -> bool {
        if !self.use_bird_region_filter {
            return false;
        }
        let canonical = parse_region_spec(region).canonical_spec();
        if self.region_name == canonical {
            return self.region_filter_active();
        }
        self.region_mode = build_birdtrace_region_mode_with_countries(
            &canonical,
            &self.map,
            &self.bird_regions,
            &self.bird_countries,
        );
        self.region_name = canonical;
        self.region_filter_active()
    }
}

/// 正方形背景裁切 → 384×384 → RGB `[0.0, 1.0]` NCHW 追加到 `out`（不做 mean/std，ONNX 已内嵌）。
fn preprocess_square_into(img: &DynamicImage, bbox: BBox, pad_scale: f32, out: &mut Vec<f32>) {
    let resized = crop_square_context(img, bbox, pad_scale);
    let plane = INPUT_SIZE * INPUT_SIZE;
    let base = out.len();
    out.resize(base + 3 * plane, 0.0);
    for (i, px) in resized.pixels().enumerate() {
        out[base + i] = px[0] as f32 / 255.0;
        out[base + plane + i] = px[1] as f32 / 255.0;
        out[base + 2 * plane + i] = px[2] as f32 / 255.0;
    }
}

/// 对 BirdTrace raw logits 做地理先验/省级掩码 + 数值稳定 softmax，返回 Top-K `(概率 0–100, class_index)` 降序。
pub fn rank_logits(
    logits: &[f32],
    map: &BirdTraceMap,
    region_mode: &BirdTraceRegionMode,
    topk: usize,
) -> Vec<(f32, u32)> {
    if topk == 0 || logits.is_empty() {
        return Vec::new();
    }
    let len = logits.len().min(map.entries.len());

    // 第一遍：按策略调整有效类别 logit，找最大值以保证 softmax 数值稳定
    let mut adjusted: Vec<(u32, f64)> = Vec::with_capacity(len);
    let mut max_val = f64::NEG_INFINITY;

    for i in 0..len {
        let raw = logits[i];
        if !raw.is_finite() {
            continue;
        }
        let Some(entry) = map.entries[i].as_ref() else {
            continue;
        };
        if entry.hybrid {
            continue;
        }
        let adj = match region_mode {
            BirdTraceRegionMode::Global => raw as f64,
            BirdTraceRegionMode::National => {
                if entry.in_china {
                    raw as f64
                } else {
                    raw as f64 - NON_CHINA_LOGIT_PENALTY as f64
                }
            }
            BirdTraceRegionMode::Country { in_country, .. } => {
                if in_country.get(i).copied().unwrap_or(true) {
                    raw as f64
                } else {
                    raw as f64 - NON_CHINA_LOGIT_PENALTY as f64
                }
            }
            BirdTraceRegionMode::Province { allowed, .. } => {
                if !allowed.get(i).copied().unwrap_or(false) {
                    continue;
                }
                raw as f64
            }
        };
        if adj > max_val {
            max_val = adj;
        }
        adjusted.push((i as u32, adj));
    }

    if adjusted.is_empty() || !max_val.is_finite() {
        return Vec::new();
    }

    // 第二遍：softmax 归一化 + 取 Top-K
    let mut denom = 0.0f64;
    for &(_, val) in &adjusted {
        denom += (val - max_val).exp();
    }
    if denom <= 0.0 || !denom.is_finite() {
        return Vec::new();
    }

    let k = topk.min(adjusted.len());
    adjusted.select_nth_unstable_by(k - 1, |a, b| {
        b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
    });
    let top = &mut adjusted[..k];
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    top.iter()
        .map(|&(idx, val)| {
            let prob = ((val - max_val).exp() / denom * 100.0) as f32;
            (prob, idx)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(
        latin: &str,
        cn: &str,
        in_china: bool,
        region_key: Option<&str>,
        hybrid: bool,
    ) -> Option<BirdTraceEntry> {
        Some(BirdTraceEntry {
            latin: latin.to_string(),
            en: latin.to_string(),
            cn: cn.to_string(),
            cn_level: if cn.is_empty() {
                "missing".to_string()
            } else {
                "species".to_string()
            },
            ranks: vec![
                "Animalia".into(),
                "Chordata".into(),
                "Aves".into(),
                "Passeriformes".into(),
                "Passeridae".into(),
                latin.split_whitespace().next().unwrap_or("").into(),
                latin.split_whitespace().nth(1).unwrap_or("").into(),
            ],
            in_china,
            region_key: region_key.map(str::to_string),
            hybrid,
        })
    }

    fn sample_map() -> BirdTraceMap {
        BirdTraceMap {
            schema: 1,
            model: "test".into(),
            num_classes: 5,
            entries: vec![
                sample_entry("Passer montanus", "麻雀", true, None, false),
                sample_entry("Passer eminibey", "", false, None, false), // 非洲鸟
                sample_entry("Anser anser", "灰雁", true, None, false),
                sample_entry("Anser anser x cygnoides", "", false, None, true), // 杂交种
                sample_entry(
                    "Astur gentilis",
                    "苍鹰",
                    true,
                    Some("Accipiter gentilis"),
                    false,
                ),
            ],
        }
    }

    #[test]
    fn test_rank_logits_skips_hybrids_and_applies_soft_china_prior() {
        let map = sample_map();
        // 非洲鸟 logit 比国内麻雀高 0.76，杂交种比灰雁高 5.0
        let logits = [-37.21_f32, -36.45, -50.0, -45.0, -60.0];
        let ranked = rank_logits(&logits, &map, &BirdTraceRegionMode::National, 3);
        assert_eq!(ranked.len(), 3);
        // 麻雀应翻盘第一；杂交种（idx=3）绝不能出现
        assert_eq!(ranked[0].1, 0, "全国软先验应压过微弱领先的非洲相似种");
        assert!(
            ranked[0].0 > 90.0,
            "麻雀归一化概率应显著领先: {}",
            ranked[0].0
        );
        assert!(ranked.iter().all(|&(_, idx)| idx != 3), "杂交种必须被过滤");

        // 但若是一张极其清晰的境外/动物园鸟（logit 领先 15.0），软惩罚 -4.0 后仍可胜出
        let exotic_logits = [-50.0_f32, -35.0, -60.0, -30.0, -60.0];
        let exotic_ranked = rank_logits(&exotic_logits, &map, &BirdTraceRegionMode::National, 2);
        assert_eq!(exotic_ranked[0].1, 1, "清晰的境外/动物园鸟不应被硬先验误杀");
        assert!(exotic_ranked[0].0 > 99.0);
    }

    #[test]
    fn test_region_mode_uses_region_key_and_blind_spot_passthrough() {
        let map = sample_map();
        let mut regions: HashMap<String, HashMap<String, u32>> = HashMap::new();
        // 麻雀在浙江省有记录；灰雁只在黑龙江省有记录；苍鹰用老属名 Accipiter gentilis 记在浙江省
        regions.insert(
            "Passer montanus".into(),
            HashMap::from([("浙江省".into(), 500)]),
        );
        regions.insert(
            "Anser anser".into(),
            HashMap::from([("黑龙江省".into(), 100)]),
        );
        regions.insert(
            "Accipiter gentilis".into(),
            HashMap::from([("浙江省".into(), 12)]),
        );

        let mode = build_birdtrace_region_mode("浙江省", &map, &regions);
        match &mode {
            BirdTraceRegionMode::Province {
                allowed,
                active_classes,
            } => {
                assert_eq!(*active_classes, 2);
                assert!(allowed[0], "麻雀应在浙江允许");
                assert!(!allowed[1], "非中国鸟应在省级模式排除");
                assert!(!allowed[2], "灰雁在浙江无记录应排除");
                assert!(!allowed[3], "杂交种应排除");
                assert!(
                    allowed[4],
                    "苍鹰应通过 region_key=Accipiter gentilis 命中浙江"
                );
            }
            other => panic!("浙江省应激活省级过滤，实际: {other:?}"),
        }

        // 即使灰雁 logit 最高，在浙江模式下也必须被掩码排除
        let logits = [-40.0_f32, -10.0, -5.0, -1.0, -42.0];
        let ranked = rank_logits(&logits, &map, &mode, 5);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].1, 0);
        assert_eq!(ranked[1].1, 4);
    }

    #[test]
    fn test_global_and_country_soft_prior_modes() {
        let map = sample_map();
        let mut countries: HashMap<String, HashSet<String>> = HashMap::new();
        countries.insert(
            "Passer montanus".into(),
            HashSet::from(["CN".into(), "JP".into()]),
        );
        countries.insert("Passer eminibey".into(), HashSet::from(["KE".into()]));
        countries.insert(
            "Anser anser".into(),
            HashSet::from(["CN".into(), "GB".into()]),
        );

        // 1) GLOBAL 模式取消非中国软惩罚：非洲鸟微弱领先时应保持第一，仍屏蔽杂交种
        let global_mode =
            build_birdtrace_region_mode_with_countries("GLOBAL", &map, &HashMap::new(), &countries);
        assert_eq!(global_mode, BirdTraceRegionMode::Global);
        let logits = [-37.21_f32, -36.45, -50.0, -30.0, -60.0];
        let ranked_global = rank_logits(&logits, &map, &global_mode, 3);
        assert_eq!(ranked_global[0].1, 1, "全球模式不应惩罚非中国鸟");
        assert!(
            ranked_global.iter().all(|&(_, idx)| idx != 3),
            "全球模式仍应过滤杂交种"
        );

        // 2) KE（肯尼亚）软先验模式：肯尼亚鸟不惩罚，中国鸟（麻雀）降权 -4.0
        let ke_mode =
            build_birdtrace_region_mode_with_countries("KE", &map, &HashMap::new(), &countries);
        assert!(matches!(ke_mode, BirdTraceRegionMode::Country { ref code, .. } if code == "KE"));
        let cn_slightly_higher = [-36.0_f32, -37.0, -50.0, -30.0, -60.0];
        let ranked_ke = rank_logits(&cn_slightly_higher, &map, &ke_mode, 3);
        assert_eq!(ranked_ke[0].1, 1, "肯尼亚软先验应压过微弱领先的非肯尼亚鸟");

        // 3) 国家数据为空时，海外国家回落 Global 而不是错误应用中国先验
        let fallback_mode = build_birdtrace_region_mode_with_countries(
            "KE",
            &map,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(fallback_mode, BirdTraceRegionMode::Global);
    }

    #[test]
    fn test_crop_square_context_stays_square_and_shifts_inside_bounds() {
        // 1000x600 图，贴左上角的扁长鸟框：side < min_dim(600)，应贴边平移无灰边
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(1000, 600, Rgb([20, 120, 220])));
        let bbox = BBox::new(0.0, 0.0, 0.2, 0.1);
        let cropped = crop_square_context(&img, bbox, DEFAULT_SQUARE_PAD_SCALE);
        assert_eq!(cropped.dimensions(), (INPUT_SIZE as u32, INPUT_SIZE as u32));
        // 所有像素都应是原图色（未触发灰边补齐）
        assert_eq!(cropped.get_pixel(0, 0), &Rgb([20, 120, 220]));

        // 整图非正方形 1000x400：side > min_dim(400)，应上下用 PAD_GRAY 补成正方形，不压扁
        let wide = DynamicImage::ImageRgb8(RgbImage::from_pixel(1000, 400, Rgb([200, 10, 10])));
        let padded = crop_square_context(&wide, BBox::full(), 1.0);
        assert_eq!(padded.dimensions(), (INPUT_SIZE as u32, INPUT_SIZE as u32));
        assert_eq!(padded.get_pixel(INPUT_SIZE as u32 / 2, 2), &PAD_GRAY);
        assert_eq!(
            padded.get_pixel(INPUT_SIZE as u32 / 2, INPUT_SIZE as u32 / 2),
            &Rgb([200, 10, 10])
        );
    }

    #[test]
    fn test_preprocess_range_is_unit_interval_without_double_norm() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(400, 400, Rgb([255, 0, 128])));
        let mut out = Vec::new();
        preprocess_square_into(&img, BBox::full(), 1.0, &mut out);
        let plane = INPUT_SIZE * INPUT_SIZE;
        assert_eq!(out.len(), 3 * plane);
        assert!(
            (out[0] - 1.0).abs() < 1e-4,
            "R 通道应为 1.0，不得二次归一化"
        );
        assert!(out[plane].abs() < 1e-4, "G 通道应为 0.0");
        assert!(
            (out[2 * plane] - 128.0 / 255.0).abs() < 1e-3,
            "B 通道应为 128/255"
        );
    }

    #[test]
    fn test_parse_extension_preprocess_and_routing_config() {
        let manifest_toml = r#"
            schema = 1
            id = "pitta.classifier.insect-test"
            name = "Insect Specialist"
            version = "1.0.0"
            category = "recognition"
            pitta_version = ">=0.2.0, <2.0.0"
            license = "MIT"
            commercial_ok = true

            [[extensions]]
            point = "recognize.specialist"
            driver = "onnx_softmax_classifier"
            domains = ["Insecta"]
            trigger_classes = ["insect", "spider"]
            priority = 90
            model_file = "insect.onnx"
            map_file = "insect_map.json"

            [extensions.preprocess]
            input_size = 224
            crop_mode = "squash"
            pad_scale = 1.15
            normalize = "imagenet"

            [extensions.routing]
            direct_min_det_score = 0.55
            verify_below_confidence = 80.0
            standalone_min_det_score = 0.42
            standalone_min_confidence = 40.0
            standalone_allow_whole_image = true
        "#;
        let manifest = photo_plugin::PluginManifest::from_toml_str(manifest_toml).unwrap();
        let decl = &manifest.extensions[0];
        let pp = OnnxSoftmaxSpecialist::parse_preprocess_from_decl(decl);
        assert_eq!(pp.input_size, 224);
        assert_eq!(pp.crop_mode, SpecialistCropMode::Squash);
        assert!((pp.pad_scale - 1.15).abs() < 1e-5);
        assert_eq!(pp.normalize, SpecialistNormalizeMode::ImageNet);

        let rt = OnnxSoftmaxSpecialist::parse_routing_from_decl(decl);
        assert!((rt.direct_min_det_score - 0.55).abs() < 1e-5);
        assert!((rt.verify_below_confidence - 80.0).abs() < 1e-5);
        assert!((rt.guard.min_det_score - 0.42).abs() < 1e-5);
        assert!((rt.guard.min_confidence - 40.0).abs() < 1e-5);
        assert!(rt.guard.allow_whole_image_fallback);
    }

    #[test]
    fn test_birdtrace_region_mode_preserves_genus_split_synonyms_in_province_and_country() {
        let map_json = r#"{
            "schema": 1,
            "model": "BirdTrace-test",
            "num_classes": 2,
            "entries": [
                {
                    "latin": "Mareca strepera",
                    "cn": "赤膀鸭",
                    "cn_level": "species",
                    "in_china": true,
                    "hybrid": false,
                    "ranks": ["Aves", "Anseriformes", "Anatidae"]
                },
                {
                    "latin": "Passer montanus",
                    "cn": "麻雀",
                    "cn_level": "species",
                    "in_china": true,
                    "hybrid": false,
                    "ranks": ["Aves", "Passeriformes", "Passeridae"]
                }
            ]
        }"#;
        let map: BirdTraceMap = serde_json::from_str(map_json).unwrap();
        // 省级与国家级分布表均仅登记旧学名 Anas strepera
        let mut regions: HashMap<String, HashMap<String, u32>> = HashMap::new();
        regions.insert(
            "Anas strepera".into(),
            HashMap::from([("江苏省".into(), 12u32)]),
        );
        regions.insert(
            "Passer montanus".into(),
            HashMap::from([("云南省".into(), 9u32)]),
        );

        match build_birdtrace_region_mode_with_countries("江苏省", &map, &regions, &HashMap::new())
        {
            BirdTraceRegionMode::Province {
                allowed,
                active_classes,
            } => {
                assert_eq!(active_classes, 1);
                assert_eq!(allowed, vec![true, false]);
            }
            other => panic!("expected Province mode, got {other:?}"),
        }

        let mut countries: HashMap<String, HashSet<String>> = HashMap::new();
        countries.insert("Anas strepera".into(), HashSet::from(["JP".to_string()]));
        countries.insert("Passer montanus".into(), HashSet::from(["CN".to_string()]));
        match build_birdtrace_region_mode_with_countries("JP", &map, &regions, &countries) {
            BirdTraceRegionMode::Country { in_country, .. } => {
                assert_eq!(in_country, vec![true, false]);
            }
            other => panic!("expected Country mode, got {other:?}"),
        }
    }

    #[test]
    fn test_birdtrace_unknown_province_falls_back_to_national() {
        let map = sample_map();
        let mut regions: HashMap<String, HashMap<String, u32>> = HashMap::new();
        regions.insert(
            "Passer montanus".into(),
            HashMap::from([("浙江省".into(), 500)]),
        );
        assert_eq!(
            build_birdtrace_region_mode("未知火星省", &map, &regions),
            BirdTraceRegionMode::National
        );
        assert_eq!(
            build_birdtrace_region_mode("全国", &map, &regions),
            BirdTraceRegionMode::National
        );
    }

    #[test]
    fn test_real_birdtrace_map_and_regions_filter_short_provinces_and_old_exotic_entries() {
        let taxon_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/taxon");
        let map_path = taxon_dir.join(MAP_FILE);
        let regions = photo_recognize::region::load_bird_regions(&taxon_dir);
        assert!(
            regions.len() >= 500,
            "expected full bird_regions.json, got {}",
            regions.len()
        );
        let map = BirdTraceMap::load(&map_path).expect("load birdtrace_map.json");

        // 校验更新后的 birdtrace_map.json 中所有非杂交 in_china=true 物种均在省级分布表有记录（零盲区）
        let mut blind_spots = Vec::new();
        for entry in map.entries.iter().flatten() {
            if !entry.hybrid && entry.in_china {
                let has_any = photo_recognize::region::CHINA_PROVINCES.iter().any(|prov| {
                    photo_recognize::region::is_species_allowed_in_province(
                        &regions,
                        &entry.latin,
                        entry.region_key.as_deref(),
                        prov,
                    )
                });
                if !has_any {
                    blind_spots.push(entry.latin.clone());
                }
            }
        }
        assert!(
            blind_spots.is_empty(),
            "存在无任何省级记录的 in_china=true 鸟种: {blind_spots:?}"
        );

        let idx_of = |latin: &str| -> usize {
            map.entries
                .iter()
                .position(|e| e.as_ref().is_some_and(|x| x.latin == latin))
                .unwrap_or_else(|| panic!("missing {latin} in birdtrace_map.json"))
        };

        let idx_vanellus = idx_of("Vanellus vanellus");
        let idx_cinereus = idx_of("Vanellus cinereus");
        let idx_gregarius = idx_of("Vanellus gregarius");
        let idx_leucurus = idx_of("Vanellus leucurus");
        let idx_indicus = idx_of("Vanellus indicus");
        let idx_duvaucelii = idx_of("Vanellus duvaucelii");
        let idx_oxyura = idx_of("Oxyura ferruginea");
        let idx_urocissa = idx_of("Urocissa caerulea");
        let idx_regulus = idx_of("Regulus goodfellowi");

        assert!(
            !map.entries[idx_oxyura].as_ref().unwrap().in_china,
            "Oxyura ferruginea 在新版 birdtrace_map.json 中必须为 in_china=false"
        );

        // 模拟用户磁盘上已安装的旧版插件 birdtrace_map.json（其中 Oxyura ferruginea 仍误标 in_china=true）
        let mut simulated_old_map = map.clone();
        simulated_old_map.entries[idx_oxyura]
            .as_mut()
            .unwrap()
            .in_china = true;

        for target_map in [&map, &simulated_old_map] {
            for jx in ["江西", "江西省", "CN:江西"] {
                let mode = build_birdtrace_region_mode(jx, target_map, &regions);
                let BirdTraceRegionMode::Province { allowed, .. } = &mode else {
                    panic!("{jx} 应激活省级过滤，实际: {mode:?}");
                };
                assert!(allowed[idx_vanellus], "凤头麦鸡应在 {jx} 放行");
                assert!(allowed[idx_cinereus], "灰头麦鸡应在 {jx} 放行");
                assert!(!allowed[idx_gregarius], "黄颊麦鸡应在 {jx} 拦截");
                assert!(!allowed[idx_leucurus], "白尾麦鸡应在 {jx} 拦截");
                assert!(!allowed[idx_indicus], "肉垂麦鸡应在 {jx} 拦截");
                assert!(!allowed[idx_duvaucelii], "距翅麦鸡应在 {jx} 拦截");
                assert!(
                    !allowed[idx_oxyura],
                    "安第斯硬尾鸭即使在旧版插件映射表下也必须在 {jx} 拦截"
                );
                assert!(!allowed[idx_urocissa], "台湾蓝鹊应在 {jx} 拦截");
                assert!(!allowed[idx_regulus], "台湾戴菊应在 {jx} 拦截");

                // 给黄颊麦鸡与安第斯硬尾鸭极高 logit，在江西省仍必须由凤头麦鸡胜出
                let mut logits = vec![-50.0f32; target_map.num_classes];
                logits[idx_gregarius] = 25.0;
                logits[idx_oxyura] = 30.0;
                logits[idx_vanellus] = 10.0;
                let ranked = rank_logits(&logits, target_map, &mode, 5);
                assert_eq!(ranked[0].1, idx_vanellus as u32);
                assert!(
                    ranked
                        .iter()
                        .all(|&(_, i)| i != idx_gregarius as u32 && i != idx_oxyura as u32)
                );
            }

            // 新疆简称：黄颊麦鸡放行，安第斯硬尾鸭与台湾蓝鹊拦截
            let xj_mode = build_birdtrace_region_mode("新疆", target_map, &regions);
            let BirdTraceRegionMode::Province { allowed: xj, .. } = xj_mode else {
                panic!("新疆应激活省级过滤");
            };
            assert!(xj[idx_gregarius]);
            assert!(!xj[idx_oxyura]);
            assert!(!xj[idx_urocissa]);

            // 台湾简称：台湾蓝鹊与台湾戴菊放行，安第斯硬尾鸭拦截
            let tw_mode = build_birdtrace_region_mode("台湾", target_map, &regions);
            let BirdTraceRegionMode::Province { allowed: tw, .. } = tw_mode else {
                panic!("台湾应激活省级过滤");
            };
            assert!(tw[idx_urocissa]);
            assert!(tw[idx_regulus]);
            assert!(!tw[idx_oxyura]);
        }
    }
}
