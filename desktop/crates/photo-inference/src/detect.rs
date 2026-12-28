//! 原生 ONNX YOLO 检测器实现（从 `photo-recognize` 迁出）。
//!
//! 仅保留模型配置、Session 推理与 ONNX 输出解析；LetterBox 预处理、切片网格、
//! 多检测器融合与主体筛选仍在宿主 `photo-recognize::detect` 中。

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use ort::session::Session;
use ort::value::TensorRef;
use serde::Deserialize;

use photo_domain::BBox;
use photo_plugin::{ExtensionDecl, FileDecl};
use photo_recognize::detect::{
    CLASS_NAMES, Candidate, DEFAULT_INPUT_SIZE, DEFAULT_NMS_IOU, DEFAULT_RESCUE_INPUT_SIZE,
    LETTERBOX_PAD_VAL, LetterBoxMeta, RescueCandidate, RescueCandidateKind, SCORE_THRESHOLD,
    coarse_class_id, iou, match_weak_aerial_class,
};
use photo_recognize::{Backend, Detector, DetectorCaps, RecognizeError};

use crate::model::ort_error;

/// `CLASS_NAMES` 中对应的粗类 id
const CLASS_ID_ANIMAL: usize = 0;
const CLASS_ID_BIRD: usize = 1;
const CLASS_ID_MAMMAL: usize = 2;
const CLASS_ID_REPTILE: usize = 3;
const CLASS_ID_AMPHIBIAN: usize = 4;
const CLASS_ID_FISH: usize = 5;
const CLASS_ID_INSECT: usize = 6;
const CLASS_ID_SPIDER: usize = 7;
const CLASS_ID_CRUSTACEAN: usize = 8;
const CLASS_ID_MOLLUSK: usize = 9;
const CLASS_ID_WORM: usize = 10;
const CLASS_ID_PLANT: usize = 11;
const CLASS_ID_FLOWER: usize = 12;
const CLASS_ID_TREE: usize = 13;
const CLASS_ID_LEAF: usize = 14;
const CLASS_ID_FRUIT: usize = 15;
const CLASS_ID_GRASS: usize = 16;
const CLASS_ID_MUSHROOM: usize = 17;
const CLASS_ID_LICHEN: usize = 18;

/// ONNX 检测器输出张量布局。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetectorOutputLayout {
    /// 按推理输出 shape 自动分派 `[1, 4+C, N]` 与 `[1, N, >=6]`
    #[default]
    Auto,
    /// Ultralytics YOLOv8 / YOLO11 转置输出 `[1, 4 + num_classes, num_anchors]`
    UltralyticsTransposed,
    /// 内置 NMS 端到端输出 `[1, N, >=6]`（每行 `[x1, y1, x2, y2, score, cls, ...]`）
    End2EndXyxyScoreCls,
}

impl DetectorOutputLayout {
    pub fn parse(raw: &str) -> Result<Self, RecognizeError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Ok(Self::Auto),
            "ultralytics_transposed" | "transposed" => Ok(Self::UltralyticsTransposed),
            "end2end_xyxy_score_cls" | "end2end" | "xyxy_score_cls" => {
                Ok(Self::End2EndXyxyScoreCls)
            }
            other => Err(RecognizeError::ModelLoad(format!(
                "未知检测器 output_layout: '{other}'"
            ))),
        }
    }
}

/// End2End 检测框输出坐标空间。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetectorBoxCoords {
    #[default]
    Pixel,
    Normalized,
}

impl DetectorBoxCoords {
    pub fn parse(raw: &str) -> Result<Self, RecognizeError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pixel" | "px" | "" => Ok(Self::Pixel),
            "normalized" | "norm" => Ok(Self::Normalized),
            other => Err(RecognizeError::ModelLoad(format!(
                "未知检测器 box_coords: '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Deserialize)]
struct DetectorClassMapFile {
    schema: u32,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    num_classes: Option<usize>,
    #[serde(default)]
    classes: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    weak_aerial_classes: std::collections::BTreeMap<String, String>,
}

/// 模型原始类别号 → 本系统 19 个标准粗类 (`CLASS_NAMES`) 的声明式映射表（含可选弱空中补救类别）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectorClassMap {
    pub num_classes: usize,
    /// `(raw_class_id, coarse_class_id)`，按 `raw_class_id` 升序排列
    pub mappings: Vec<(usize, usize)>,
    /// 二次补救扫描专用的弱空中类别映射 `(raw_class_id, "kite" | "airplane" | ...)`
    pub weak_aerial_mappings: Vec<(usize, &'static str)>,
    is_mapped: Vec<bool>,
    pub provided_classes: Arc<[String]>,
}

impl DetectorClassMap {
    /// 从 `mappings` 构建（校验至少存在 1 条有效映射）。
    pub fn from_pairs(
        pairs: impl IntoIterator<Item = (usize, usize)>,
        num_classes: Option<usize>,
    ) -> Result<Self, RecognizeError> {
        let mut dedup = std::collections::BTreeMap::new();
        for (raw_id, coarse_id) in pairs {
            if coarse_id < CLASS_NAMES.len() {
                dedup.insert(raw_id, coarse_id);
            }
        }
        if dedup.is_empty() {
            return Err(RecognizeError::ModelLoad(
                "检测器类别映射表为空或不含任何受支持的标准粗类".into(),
            ));
        }
        let max_raw = dedup.keys().copied().max().unwrap_or(0);
        let effective_num_classes = num_classes.filter(|&n| n > max_raw).unwrap_or(max_raw + 1);
        let mut is_mapped = vec![false; effective_num_classes];
        let mut mappings = Vec::with_capacity(dedup.len());
        let mut seen_coarse = BTreeSet::new();
        for (raw_id, coarse_id) in dedup {
            is_mapped[raw_id] = true;
            mappings.push((raw_id, coarse_id));
            seen_coarse.insert(coarse_id);
        }
        let provided_classes: Arc<[String]> = seen_coarse
            .into_iter()
            .map(|cid| CLASS_NAMES[cid].to_string())
            .collect::<Vec<_>>()
            .into();
        Ok(Self {
            num_classes: effective_num_classes,
            mappings,
            weak_aerial_mappings: Vec::new(),
            is_mapped,
            provided_classes,
        })
    }

    /// 附加二次补救扫描使用的弱空中候选通道映射（如 COCO 80 类中的 `4 -> "airplane"`、`33 -> "kite"`）。
    pub fn with_weak_aerial_pairs(
        mut self,
        pairs: impl IntoIterator<Item = (usize, &'static str)>,
    ) -> Self {
        let mut dedup = std::collections::BTreeMap::new();
        for (raw_id, label) in pairs {
            if raw_id < self.num_classes && !self.is_raw_class_mapped(raw_id) {
                dedup.insert(raw_id, label);
            }
        }
        self.weak_aerial_mappings = dedup.into_iter().collect();
        self
    }

    #[inline]
    pub fn resolve_weak_aerial(&self, raw_cls: usize) -> Option<&'static str> {
        self.weak_aerial_mappings
            .binary_search_by_key(&raw_cls, |&(r, _)| r)
            .ok()
            .map(|idx| self.weak_aerial_mappings[idx].1)
    }

    /// 恒等 19 粗类映射（仅用于未提供映射文件的 End2End `[1, N, >=6]` 兼容模型）。
    pub fn identity_coarse_19() -> Self {
        let pairs = (0..CLASS_NAMES.len()).map(|i| (i, i));
        Self::from_pairs(pairs, Some(CLASS_NAMES.len())).expect("19 coarse classes non-empty")
    }

    pub fn from_json_file(path: &Path) -> Result<Self, RecognizeError> {
        let bytes = std::fs::read(path)?;
        Self::from_json_slice(&bytes)
    }

    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, RecognizeError> {
        let parsed: DetectorClassMapFile = serde_json::from_slice(bytes)?;
        if parsed.schema != 1 {
            return Err(RecognizeError::ModelLoad(format!(
                "检测器 class_map.json schema={} 不受支持（期望 1）",
                parsed.schema
            )));
        }
        let mut pairs = Vec::with_capacity(parsed.classes.len());
        for (raw_key, coarse_name) in &parsed.classes {
            let Ok(raw_id) = raw_key.trim().parse::<usize>() else {
                tracing::warn!("检测器类别映射包含非整数类别键 '{raw_key}'，已跳过");
                continue;
            };
            let Some(coarse_id) = coarse_class_id(coarse_name) else {
                tracing::warn!(
                    "检测器类别映射引用未知粗类名 '{coarse_name}' (raw_id={raw_id})，已跳过"
                );
                continue;
            };
            pairs.push((raw_id, coarse_id));
        }
        let mut map = Self::from_pairs(pairs, parsed.num_classes)?;
        if !parsed.weak_aerial_classes.is_empty() {
            let mut weak_pairs = Vec::new();
            for (raw_key, name) in &parsed.weak_aerial_classes {
                if let Ok(raw_id) = raw_key.trim().parse::<usize>()
                    && let Some(weak) = match_weak_aerial_class(name)
                {
                    weak_pairs.push((raw_id, weak));
                }
            }
            map = map.with_weak_aerial_pairs(weak_pairs);
        } else if parsed.num_classes == Some(80)
            && (parsed
                .model
                .as_deref()
                .is_some_and(|m| m.to_ascii_lowercase().contains("coco"))
                || map.resolve_coarse_id(14) == Some(CLASS_ID_BIRD))
        {
            // COCO 80 类标准编号：4 = airplane，33 = kite（远景天空小飞鸟最常被误检的两个弱类别）
            map = map.with_weak_aerial_pairs([(4, "airplane"), (33, "kite")]);
        }
        Ok(map)
    }

    pub fn from_toml_table(
        table: &toml::Table,
        num_classes: Option<usize>,
    ) -> Result<Self, RecognizeError> {
        let mut pairs = Vec::with_capacity(table.len());
        for (raw_key, val) in table {
            let Ok(raw_id) = raw_key.trim().parse::<usize>() else {
                tracing::warn!("内联 class_map 包含非整数键 '{raw_key}'，已跳过");
                continue;
            };
            let Some(coarse_name) = val.as_str() else {
                tracing::warn!("内联 class_map 键 '{raw_key}' 值非字符串，已跳过");
                continue;
            };
            let Some(coarse_id) = coarse_class_id(coarse_name) else {
                tracing::warn!("内联 class_map 引用未知粗类名 '{coarse_name}'，已跳过");
                continue;
            };
            pairs.push((raw_id, coarse_id));
        }
        Self::from_pairs(pairs, num_classes)
    }

    #[inline]
    pub fn is_raw_class_mapped(&self, raw_cls: usize) -> bool {
        self.is_mapped.get(raw_cls).copied().unwrap_or(false)
    }

    #[inline]
    pub fn resolve_coarse_id(&self, raw_cls: usize) -> Option<usize> {
        self.mappings
            .binary_search_by_key(&raw_cls, |&(r, _)| r)
            .ok()
            .map(|idx| self.mappings[idx].1)
    }
}

/// 通用声明式 YOLO/ONNX 目标检测器配置。
#[derive(Debug, Clone)]
pub struct YoloDetectorConfig {
    pub plugin_id: String,
    pub input_size: u32,
    pub pad_value: f32,
    pub output_layout: DetectorOutputLayout,
    pub box_coords: DetectorBoxCoords,
    pub score_threshold: f32,
    pub standalone_min_score: f32,
    pub nms_iou: f32,
    pub apply_nms: Option<bool>,
    pub non_bio_suppress_ratio: Option<f32>,
    pub plant_over_bird_suppress_ratio: Option<f32>,
    pub collapse_plant_hierarchy: bool,
    pub collapse_animal_hierarchy: bool,
    pub clean_plant_overlap_iou: Option<f32>,
    pub is_bird_specialist: bool,
    pub provided_classes: Arc<[String]>,
    pub class_map: DetectorClassMap,
}

fn setting_f32(settings: Option<&toml::Table>, key: &str) -> Option<f32> {
    settings?.get(key).and_then(|v| match v {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    })
}

impl YoloDetectorConfig {
    /// 从外部插件 `[[extensions]]` 与 `[plugins.settings.<id>]` 解析检测器配置。
    pub fn from_extension_decl<F>(
        plugin_id: &str,
        decl: &ExtensionDecl,
        plugin_settings: Option<&toml::Table>,
        mut resolve_asset: F,
    ) -> Result<Self, RecognizeError>
    where
        F: FnMut(&str, &str) -> Option<std::path::PathBuf>,
    {
        let input_size = decl
            .get_i64("input_size")
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v >= 32 && v <= 4096)
            .unwrap_or(DEFAULT_INPUT_SIZE);
        let pad_value = decl
            .get_f64("pad_value")
            .map(|v| (v as f32).clamp(0.0, 1.0))
            .unwrap_or(LETTERBOX_PAD_VAL);
        let output_layout = decl
            .get_str("output_layout")
            .map(DetectorOutputLayout::parse)
            .transpose()?
            .unwrap_or(DetectorOutputLayout::Auto);
        let box_coords = decl
            .get_str("box_coords")
            .map(DetectorBoxCoords::parse)
            .transpose()?
            .unwrap_or(DetectorBoxCoords::Pixel);

        let is_bird_specialist =
            decl.is_bird_specialist() || decl.driver.as_deref().is_some_and(|d| d == "yolo_coco");

        let score_threshold = setting_f32(plugin_settings, "score_threshold")
            .or_else(|| decl.get_f64("score_threshold").map(|v| v as f32))
            .unwrap_or(SCORE_THRESHOLD)
            .clamp(0.01, 0.99);

        let default_standalone = if is_bird_specialist { 0.45 } else { 0.25 };
        let standalone_min_score = setting_f32(plugin_settings, "standalone_min_score")
            .or_else(|| decl.get_f64("standalone_min_score").map(|v| v as f32))
            .unwrap_or(default_standalone)
            .clamp(0.05, 0.99);

        let nms_iou = setting_f32(plugin_settings, "nms_iou")
            .or_else(|| decl.get_f64("nms_iou").map(|v| v as f32))
            .unwrap_or(DEFAULT_NMS_IOU)
            .clamp(0.05, 0.95);

        let apply_nms = decl.get_bool("apply_nms");
        let non_bio_suppress_ratio = decl
            .get_f64("non_bio_suppress_ratio")
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v as f32);
        let plant_over_bird_suppress_ratio = decl
            .get_f64("plant_over_bird_suppress_ratio")
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v as f32);
        let collapse_plant_hierarchy = decl.get_bool("collapse_plant_hierarchy").unwrap_or(false);
        let collapse_animal_hierarchy = decl.get_bool("collapse_animal_hierarchy").unwrap_or(false);
        let clean_plant_overlap_iou = decl
            .get_f64("clean_plant_overlap_iou")
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0)
            .map(|v| v as f32);

        let num_classes_hint = decl
            .get_i64("num_classes")
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&v| v > 0);

        let class_map = if let Some(map_rel) = decl.class_map_file() {
            FileDecl::validate_relative_path(map_rel).map_err(|e| {
                RecognizeError::ModelLoad(format!("检测插件 {plugin_id} class_map_file 非法: {e}"))
            })?;
            let map_path = resolve_asset(plugin_id, map_rel).ok_or_else(|| {
                RecognizeError::ModelLoad(format!(
                    "检测插件 {plugin_id} 缺少类别映射文件: {map_rel}"
                ))
            })?;
            DetectorClassMap::from_json_file(&map_path)?
        } else if let Some(inline_map) = decl.get_table("class_map") {
            DetectorClassMap::from_toml_table(inline_map, num_classes_hint)?
        } else if output_layout == DetectorOutputLayout::End2EndXyxyScoreCls {
            DetectorClassMap::identity_coarse_19()
        } else {
            return Err(RecognizeError::ModelLoad(format!(
                "检测插件 {plugin_id} 必须声明 class_map_file 或内联 class_map（不再提供宿主硬编码类别映射）"
            )));
        };

        let decl_classes = decl.provided_classes();
        let provided_classes: Arc<[String]> = if !decl_classes.is_empty() {
            decl_classes.into()
        } else {
            class_map.provided_classes.clone()
        };

        Ok(Self {
            plugin_id: plugin_id.to_string(),
            input_size,
            pad_value,
            output_layout,
            box_coords,
            score_threshold,
            standalone_min_score,
            nms_iou,
            apply_nms,
            non_bio_suppress_ratio,
            plant_over_bird_suppress_ratio,
            collapse_plant_hierarchy,
            collapse_animal_hierarchy,
            clean_plant_overlap_iou,
            is_bird_specialist,
            provided_classes,
            class_map,
        })
    }
}

/// 通用声明式 ONNX YOLO 检测器（`driver = "onnx_yolo"`，兼容 `yolo_custom`/`yolo_oiv7`/`yolo_coco`）。
pub struct OnnxYoloDetector {
    session: Session,
    caps: DetectorCaps,
    config: YoloDetectorConfig,
    backend: Backend,
    fallback_model_path: Option<std::path::PathBuf>,
    supports_dynamic_spatial: bool,
    rescue_input_size: Option<u32>,
}

impl OnnxYoloDetector {
    pub fn from_config(session: Session, config: YoloDetectorConfig, backend: Backend) -> Self {
        let supports_dynamic_spatial = session
            .inputs()
            .first()
            .and_then(|inp| inp.dtype().tensor_shape())
            .is_some_and(|shape| shape.len() == 4 && shape[2] < 0 && shape[3] < 0);
        let rescue_input_size = config
            .is_bird_specialist
            .then(|| DEFAULT_RESCUE_INPUT_SIZE.max(config.input_size.max(32)));
        let caps = DetectorCaps {
            plugin_id: config.plugin_id.clone(),
            input_size: config.input_size,
            provided_classes: config.provided_classes.clone(),
            standalone_min_score: config.standalone_min_score,
        };
        Self {
            session,
            caps,
            config,
            backend,
            fallback_model_path: None,
            supports_dynamic_spatial,
            rescue_input_size,
        }
    }

    pub fn with_fallback_model_path(mut self, model_path: impl Into<std::path::PathBuf>) -> Self {
        self.fallback_model_path = Some(model_path.into());
        self
    }

    pub fn config(&self) -> &YoloDetectorConfig {
        &self.config
    }

    /// 融合外部传入 `score_floor` 与插件配置阈值：
    /// - 协同模式（`score_floor == SCORE_THRESHOLD`）采用插件 `score_threshold`；
    /// - Standalone 独立模式（`score_floor > SCORE_THRESHOLD`）取 `max(score_floor, standalone_min_score)`；
    /// - 显式下探低阈值（`score_floor < SCORE_THRESHOLD`）按调用方地板放行。
    fn effective_threshold(&self, score_floor: f32) -> f32 {
        if !score_floor.is_finite() {
            return self.config.score_threshold;
        }
        if (score_floor - SCORE_THRESHOLD).abs() < 1e-6 {
            self.config.score_threshold
        } else if score_floor > SCORE_THRESHOLD {
            score_floor.max(self.config.standalone_min_score)
        } else {
            score_floor.clamp(0.01, 0.99)
        }
    }
}

impl Detector for OnnxYoloDetector {
    fn caps(&self) -> &DetectorCaps {
        &self.caps
    }

    fn detect_letterbox(
        &mut self,
        tensor: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
    ) -> Result<Vec<Candidate>, RecognizeError> {
        let threshold = self.effective_threshold(score_floor);
        let sz = self.config.input_size.max(32) as usize;
        run_onnx_yolo_raw_with_fallback(
            &mut self.session,
            &mut self.backend,
            self.fallback_model_path.as_deref(),
            tensor,
            sz,
            meta,
            &self.config,
            threshold,
        )
    }

    fn rescue_input_size(&self) -> Option<u32> {
        self.rescue_input_size
    }

    fn detect_rescue_letterbox(
        &mut self,
        tensor: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
        include_weak_aerial: bool,
    ) -> Result<Vec<RescueCandidate>, RecognizeError> {
        let threshold = self.effective_threshold(score_floor);
        let base_sz = self.config.input_size.max(32) as usize;
        let per_ch = tensor.len() / 3;
        let side = (per_ch as f64).sqrt().round() as usize;
        if side < 32 || 3 * side * side != tensor.len() {
            return Err(RecognizeError::ModelLoad(format!(
                "检测器 {} 补救输入张量长度非法: {}",
                self.config.plugin_id,
                tensor.len()
            )));
        }

        // 若张量边长等于模型原生输入尺寸，或模型本身支持动态 H×W，直接单次推理
        if side == base_sz || self.supports_dynamic_spatial {
            return run_onnx_yolo_rescue_single(
                &mut self.session,
                &mut self.backend,
                self.fallback_model_path.as_deref(),
                tensor,
                side,
                0.0,
                0.0,
                meta,
                &self.config,
                threshold,
                include_weak_aerial,
            );
        }

        // 静态输入尺寸模型（如 [1, 3, 640, 640]）收到高分张量（如 1280×1280）：
        // 直接在内存中切出覆盖四角与中心的原生尺寸窗口推理，零插值损失且无接缝盲区。
        if side > base_sz {
            let windows = build_highres_subwindows(side, base_sz);
            let mut merged: Vec<RescueCandidate> = Vec::new();
            let mut sub_buf = vec![0.0f32; 3 * base_sz * base_sz];
            for (ox, oy) in windows {
                extract_nchw_subwindow(tensor, side, ox, oy, base_sz, &mut sub_buf);
                let cands = run_onnx_yolo_rescue_single(
                    &mut self.session,
                    &mut self.backend,
                    self.fallback_model_path.as_deref(),
                    &sub_buf,
                    base_sz,
                    ox as f32,
                    oy as f32,
                    meta,
                    &self.config,
                    threshold,
                    include_weak_aerial,
                )?;
                merged.extend(cands);
            }
            return Ok(rescue_nms(merged, self.config.nms_iou));
        }

        Err(RecognizeError::ModelLoad(format!(
            "检测器 {} 不支持小于原生尺寸 {} 的补救输入 {}",
            self.config.plugin_id, base_sz, side
        )))
    }

    fn execution_backend(&self) -> Option<Backend> {
        Some(self.backend)
    }

    fn is_bird_specialist_detector(&self) -> bool {
        self.config.is_bird_specialist
    }

    fn pad_value(&self) -> f32 {
        self.config.pad_value
    }
}

fn build_highres_subwindows(full_side: usize, win_side: usize) -> Vec<(usize, usize)> {
    let step = (win_side * 3 / 4).max(1);
    let axis_positions = |full: usize, win: usize| -> Vec<usize> {
        if full <= win {
            return vec![0];
        }
        let mut pts = Vec::new();
        let mut cur = 0usize;
        while cur + win < full {
            pts.push(cur);
            cur += step;
        }
        let last = full - win;
        if pts.last().copied() != Some(last) {
            pts.push(last);
        }
        // 对恰好 2× 倍率（如 1280 / 640）补充中心窗口，消除中线接缝截断
        if full == 2 * win {
            let mid = win / 2;
            if !pts.contains(&mid) {
                pts.push(mid);
                pts.sort_unstable();
            }
        }
        pts
    };
    let xs = axis_positions(full_side, win_side);
    let ys = axis_positions(full_side, win_side);
    let mut out = Vec::new();
    if full_side == 2 * win_side {
        let end = full_side - win_side;
        let mid = win_side / 2;
        out.extend([(0, 0), (end, 0), (0, end), (end, end), (mid, mid)]);
    } else {
        for &y in &ys {
            for &x in &xs {
                out.push((x, y));
            }
        }
    }
    out
}

fn extract_nchw_subwindow(
    src: &[f32],
    full_side: usize,
    ox: usize,
    oy: usize,
    win_side: usize,
    dst: &mut [f32],
) {
    let full_plane = full_side * full_side;
    let win_plane = win_side * win_side;
    for ch in 0..3 {
        let src_ch = ch * full_plane;
        let dst_ch = ch * win_plane;
        for row in 0..win_side {
            let s_start = src_ch + (oy + row) * full_side + ox;
            let d_start = dst_ch + row * win_side;
            dst[d_start..d_start + win_side].copy_from_slice(&src[s_start..s_start + win_side]);
        }
    }
}

fn run_session_flat_output(
    session: &mut Session,
    backend: &mut Backend,
    fallback_model_path: Option<&Path>,
    input_data: &[f32],
    sz: usize,
    plugin_id: &str,
) -> Result<(Vec<i64>, Vec<f32>), RecognizeError> {
    let expected_len = 3 * sz * sz;
    if input_data.len() != expected_len {
        return Err(RecognizeError::ModelLoad(format!(
            "检测器 {plugin_id} 输入张量长度不匹配: 期望 {expected_len} (3x{sz}x{sz})，实际 {}",
            input_data.len()
        )));
    }
    let tensor =
        TensorRef::from_array_view(([1usize, 3, sz, sz], input_data)).map_err(ort_error)?;
    let first_attempt: Result<Option<(Vec<i64>, Vec<f32>)>, ort::Error> = {
        let outputs = session.run(ort::inputs![tensor]);
        match outputs {
            Ok(out) => {
                if out.len() == 0 {
                    Ok(None)
                } else {
                    out[0]
                        .try_extract_tensor::<f32>()
                        .map(|(shape, flat)| Some((shape.iter().copied().collect(), flat.to_vec())))
                }
            }
            Err(e) => Err(e),
        }
    };
    match first_attempt {
        Ok(Some(res)) => Ok(res),
        Ok(None) => Err(RecognizeError::ModelLoad(format!(
            "检测器 {plugin_id} 推理无输出"
        ))),
        Err(e) => {
            if crate::model::try_fallback_session_to_cpu(session, backend, fallback_model_path, &e)
            {
                let retry_tensor = TensorRef::from_array_view(([1usize, 3, sz, sz], input_data))
                    .map_err(ort_error)?;
                let outputs = session.run(ort::inputs![retry_tensor]).map_err(ort_error)?;
                if outputs.len() == 0 {
                    return Err(RecognizeError::ModelLoad(format!(
                        "检测器 {plugin_id} 推理无输出"
                    )));
                }
                let (shape, flat) = outputs[0].try_extract_tensor::<f32>().map_err(ort_error)?;
                Ok((shape.iter().copied().collect(), flat.to_vec()))
            } else {
                Err(ort_error(e))
            }
        }
    }
}

fn resolve_yolo_layout(
    shape: &[i64],
    config: &YoloDetectorConfig,
) -> Result<(DetectorOutputLayout, usize, usize), RecognizeError> {
    if shape.len() != 3 || shape[0] != 1 {
        return Err(RecognizeError::ModelLoad(format!(
            "检测器 {} 输出形状异常（期望三维 [1, *, *]），实际 {shape:?}",
            config.plugin_id
        )));
    }
    let d1 = shape[1].max(0) as usize;
    let d2 = shape[2].max(0) as usize;
    let min_transposed_channels = 4 + config.class_map.num_classes;
    let layout = match config.output_layout {
        DetectorOutputLayout::UltralyticsTransposed => {
            if d1 < min_transposed_channels {
                return Err(RecognizeError::ModelLoad(format!(
                    "检测器 {} 输出通道不足（期望 [1, >={}, N]），实际 {shape:?}",
                    config.plugin_id, min_transposed_channels
                )));
            }
            DetectorOutputLayout::UltralyticsTransposed
        }
        DetectorOutputLayout::End2EndXyxyScoreCls => {
            if d2 < 6 {
                return Err(RecognizeError::ModelLoad(format!(
                    "检测器 {} End2End 输出列数不足（期望 [1, N, >=6]），实际 {shape:?}",
                    config.plugin_id
                )));
            }
            DetectorOutputLayout::End2EndXyxyScoreCls
        }
        DetectorOutputLayout::Auto => {
            if d1 >= min_transposed_channels && (d2 > d1 || d1 == min_transposed_channels) {
                DetectorOutputLayout::UltralyticsTransposed
            } else if d2 >= 6 {
                DetectorOutputLayout::End2EndXyxyScoreCls
            } else {
                return Err(RecognizeError::ModelLoad(format!(
                    "检测器 {} 无法识别输出形状 {shape:?}（需 [1, >={}, N] 或 [1, N, >=6]）",
                    config.plugin_id, min_transposed_channels
                )));
            }
        }
    };
    Ok((layout, d1, d2))
}

fn run_onnx_yolo_raw_with_fallback(
    session: &mut Session,
    backend: &mut Backend,
    fallback_model_path: Option<&Path>,
    input_data: &[f32],
    sz: usize,
    meta: LetterBoxMeta,
    config: &YoloDetectorConfig,
    threshold: f32,
) -> Result<Vec<Candidate>, RecognizeError> {
    let (shape, flat) = run_session_flat_output(
        session,
        backend,
        fallback_model_path,
        input_data,
        sz,
        &config.plugin_id,
    )?;
    let (resolved_layout, d1, d2) = resolve_yolo_layout(&shape, config)?;
    match resolved_layout {
        DetectorOutputLayout::UltralyticsTransposed => Ok(parse_ultralytics_transposed_candidates(
            &flat, d1, d2, meta, config, threshold,
        )),
        DetectorOutputLayout::End2EndXyxyScoreCls => Ok(parse_end2end_xyxy_candidates(
            &flat, d1, d2, meta, config, threshold,
        )),
        DetectorOutputLayout::Auto => unreachable!(),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_onnx_yolo_rescue_single(
    session: &mut Session,
    backend: &mut Backend,
    fallback_model_path: Option<&Path>,
    input_data: &[f32],
    sz: usize,
    offset_x: f32,
    offset_y: f32,
    meta: LetterBoxMeta,
    config: &YoloDetectorConfig,
    threshold: f32,
    include_weak_aerial: bool,
) -> Result<Vec<RescueCandidate>, RecognizeError> {
    let (shape, flat) = run_session_flat_output(
        session,
        backend,
        fallback_model_path,
        input_data,
        sz,
        &config.plugin_id,
    )?;
    let (resolved_layout, d1, d2) = resolve_yolo_layout(&shape, config)?;
    match resolved_layout {
        DetectorOutputLayout::UltralyticsTransposed => Ok(parse_ultralytics_rescue_candidates(
            &flat,
            d1,
            d2,
            offset_x,
            offset_y,
            meta,
            config,
            threshold,
            include_weak_aerial,
        )),
        DetectorOutputLayout::End2EndXyxyScoreCls => Ok(parse_end2end_rescue_candidates(
            &flat,
            d1,
            d2,
            sz,
            offset_x,
            offset_y,
            meta,
            config,
            threshold,
            include_weak_aerial,
        )),
        DetectorOutputLayout::Auto => unreachable!(),
    }
}

fn rescue_nms(mut raw: Vec<RescueCandidate>, nms_iou: f32) -> Vec<RescueCandidate> {
    // Bird 优先于 WeakAerial，同类型内高分优先
    raw.sort_by(|a, b| {
        b.kind
            .is_bird()
            .cmp(&a.kind.is_bird())
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal))
    });
    let mut kept: Vec<RescueCandidate> = Vec::with_capacity(raw.len());
    for cand in raw {
        if kept.iter().any(|k| iou(&k.bbox, &cand.bbox) >= nms_iou) {
            continue;
        }
        kept.push(cand);
    }
    kept
}

/// 二次补救专用 Ultralytics 转置输出解析器：同时采集 `bird` 与可选 `kite` / `airplane` 弱空中候选。
#[allow(clippy::too_many_arguments)]
pub fn parse_ultralytics_rescue_candidates(
    flat: &[f32],
    num_channels: usize,
    num_anchors: usize,
    offset_x: f32,
    offset_y: f32,
    meta: LetterBoxMeta,
    config: &YoloDetectorConfig,
    score_floor: f32,
    include_weak_aerial: bool,
) -> Vec<RescueCandidate> {
    let threshold = if score_floor.is_finite() {
        score_floor.clamp(0.01, 0.99)
    } else {
        config.score_threshold
    };
    if num_channels <= 4 || num_anchors == 0 || flat.len() < num_channels * num_anchors {
        return Vec::new();
    }
    let model_classes = num_channels - 4;
    let cx_row = &flat[0..num_anchors];
    let cy_row = &flat[num_anchors..2 * num_anchors];
    let w_row = &flat[2 * num_anchors..3 * num_anchors];
    let h_row = &flat[3 * num_anchors..4 * num_anchors];

    let mut raw: Vec<RescueCandidate> = Vec::new();
    for anchor in 0..num_anchors {
        let mut best_bird = 0.0f32;
        for &(raw_cls, coarse_id) in &config.class_map.mappings {
            if coarse_id == CLASS_ID_BIRD && raw_cls < model_classes {
                let s = flat[(4 + raw_cls) * num_anchors + anchor];
                if s.is_finite() && s > best_bird {
                    best_bird = s;
                }
            }
        }

        let mut best_weak: Option<(&'static str, f32)> = None;
        if include_weak_aerial {
            for &(raw_cls, weak_label) in &config.class_map.weak_aerial_mappings {
                if raw_cls < model_classes {
                    let s = flat[(4 + raw_cls) * num_anchors + anchor];
                    if s.is_finite() && s >= threshold && best_weak.is_none_or(|(_, prev)| s > prev)
                    {
                        best_weak = Some((weak_label, s));
                    }
                }
            }
        }

        if best_bird < threshold && best_weak.is_none() {
            continue;
        }

        let cx = cx_row[anchor];
        let cy = cy_row[anchor];
        let bw = w_row[anchor];
        let bh = h_row[anchor];
        if !cx.is_finite() || !cy.is_finite() || !bw.is_finite() || !bh.is_finite() {
            continue;
        }
        let Some(bbox) = meta.unmap_box(
            cx - bw * 0.5 + offset_x,
            cy - bh * 0.5 + offset_y,
            cx + bw * 0.5 + offset_x,
            cy + bh * 0.5 + offset_y,
        ) else {
            continue;
        };

        // 同 anchor 非生物且非弱空中通道压制（排除 kite/airplane 防止误杀同一远景飞鸟框）
        let mut max_irrelevant = 0.0f32;
        if let Some(ratio) = config.non_bio_suppress_ratio
            && ratio.is_finite()
            && ratio > 0.0
        {
            for raw_cls in 0..model_classes {
                if !config.class_map.is_raw_class_mapped(raw_cls)
                    && config.class_map.resolve_weak_aerial(raw_cls).is_none()
                {
                    let s = flat[(4 + raw_cls) * num_anchors + anchor];
                    if s.is_finite() && s > max_irrelevant {
                        max_irrelevant = s;
                    }
                }
            }
            if max_irrelevant >= threshold {
                if best_bird > 0.0 && max_irrelevant > best_bird * ratio {
                    best_bird = 0.0;
                }
                if let Some((_, ws)) = best_weak
                    && max_irrelevant > ws * ratio
                {
                    best_weak = None;
                }
            }
        }

        if best_bird >= threshold {
            raw.push(RescueCandidate {
                bbox,
                score: best_bird,
                kind: RescueCandidateKind::Bird,
                clipped_at_seam: false,
            });
        } else if let Some((weak_label, ws)) = best_weak {
            raw.push(RescueCandidate {
                bbox,
                score: ws,
                kind: RescueCandidateKind::WeakAerial(weak_label),
                clipped_at_seam: false,
            });
        }
    }

    if config.apply_nms.unwrap_or(true) {
        rescue_nms(raw, config.nms_iou)
    } else {
        raw
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_end2end_rescue_candidates(
    flat: &[f32],
    num_rows: usize,
    row_len: usize,
    sz: usize,
    offset_x: f32,
    offset_y: f32,
    meta: LetterBoxMeta,
    config: &YoloDetectorConfig,
    score_floor: f32,
    include_weak_aerial: bool,
) -> Vec<RescueCandidate> {
    let threshold = if score_floor.is_finite() {
        score_floor.clamp(0.01, 0.99)
    } else {
        config.score_threshold
    };
    if row_len < 6 || num_rows == 0 || flat.len() < num_rows * row_len {
        return Vec::new();
    }
    let scale = match config.box_coords {
        DetectorBoxCoords::Pixel => 1.0,
        DetectorBoxCoords::Normalized => sz.max(32) as f32,
    };
    let mut out = Vec::new();
    for row in flat[..num_rows * row_len].chunks_exact(row_len) {
        let score = row[4];
        if !score.is_finite() || score < threshold || !row[5].is_finite() || row[5] < 0.0 {
            continue;
        }
        let (x1, y1, x2, y2) = (
            row[0] * scale + offset_x,
            row[1] * scale + offset_y,
            row[2] * scale + offset_x,
            row[3] * scale + offset_y,
        );
        if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
            continue;
        }
        let Some(bbox) = meta.unmap_box(x1, y1, x2, y2) else {
            continue;
        };
        let raw_cls = row[5].round() as usize;
        if config.class_map.resolve_coarse_id(raw_cls) == Some(CLASS_ID_BIRD) {
            out.push(RescueCandidate {
                bbox,
                score,
                kind: RescueCandidateKind::Bird,
                clipped_at_seam: false,
            });
        } else if include_weak_aerial
            && let Some(weak_label) = config.class_map.resolve_weak_aerial(raw_cls)
        {
            out.push(RescueCandidate {
                bbox,
                score,
                kind: RescueCandidateKind::WeakAerial(weak_label),
                clipped_at_seam: false,
            });
        }
    }
    if config.apply_nms.unwrap_or(false) {
        rescue_nms(out, config.nms_iou)
    } else {
        out
    }
}

fn per_class_nms(mut raw: Vec<Candidate>, nms_iou: f32) -> Vec<Candidate> {
    raw.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
    let mut kept: Vec<Candidate> = Vec::with_capacity(raw.len());
    for cand in raw {
        if kept
            .iter()
            .any(|k| k.class_id == cand.class_id && iou(&k.bbox, &cand.bbox) >= nms_iou)
        {
            continue;
        }
        kept.push(cand);
    }
    kept
}

/// 通用 Ultralytics 转置输出 `[1, 4 + num_classes, num_anchors]` 解析器（完全由 `YoloDetectorConfig` 驱动）。
pub fn parse_ultralytics_transposed_candidates(
    flat: &[f32],
    num_channels: usize,
    num_anchors: usize,
    meta: LetterBoxMeta,
    config: &YoloDetectorConfig,
    score_floor: f32,
) -> Vec<Candidate> {
    let threshold = if score_floor.is_finite() {
        score_floor.clamp(0.01, 0.99)
    } else {
        config.score_threshold
    };
    if num_channels <= 4 || num_anchors == 0 || flat.len() < num_channels * num_anchors {
        return Vec::new();
    }
    let model_classes = num_channels - 4;

    // 1. 按映射通道行主序扫描，收集达标命中 (anchor_idx, coarse_id, score)
    let mut hits: Vec<(usize, usize, f32)> = Vec::new();
    for &(raw_cls, coarse_id) in &config.class_map.mappings {
        if raw_cls >= model_classes {
            continue;
        }
        let row_start = (4 + raw_cls) * num_anchors;
        let row = &flat[row_start..row_start + num_anchors];
        for (i, &score) in row.iter().enumerate() {
            if score.is_finite() && score >= threshold {
                hits.push((i, coarse_id, score));
            }
        }
    }
    if hits.is_empty() {
        return Vec::new();
    }

    // 2. 按 anchor 聚合与同 anchor 抑制/层级收拢
    hits.sort_unstable_by_key(|&(anchor, coarse, _)| (anchor, coarse));
    let cx_row = &flat[0..num_anchors];
    let cy_row = &flat[num_anchors..2 * num_anchors];
    let w_row = &flat[2 * num_anchors..3 * num_anchors];
    let h_row = &flat[3 * num_anchors..4 * num_anchors];

    let mut raw: Vec<Candidate> = Vec::new();
    let mut start = 0usize;
    while start < hits.len() {
        let anchor = hits[start].0;
        let mut end = start + 1;
        while end < hits.len() && hits[end].0 == anchor {
            end += 1;
        }

        let cx = cx_row[anchor];
        let cy = cy_row[anchor];
        let bw = w_row[anchor];
        let bh = h_row[anchor];
        let maybe_bbox = if cx.is_finite() && cy.is_finite() && bw.is_finite() && bh.is_finite() {
            meta.unmap_box(cx - bw * 0.5, cy - bh * 0.5, cx + bw * 0.5, cy + bh * 0.5)
        } else {
            None
        };
        if let Some(bbox) = maybe_bbox {
            let mut per_coarse = [0.0f32; CLASS_NAMES.len()];
            for &(_, coarse_id, score) in &hits[start..end] {
                if coarse_id < per_coarse.len() && score > per_coarse[coarse_id] {
                    per_coarse[coarse_id] = score;
                }
            }

            // 同 anchor 非目标通道压制（如 person / potted plant / architecture 压制顺带低分生物框）
            if let Some(ratio) = config.non_bio_suppress_ratio
                && ratio.is_finite()
                && ratio > 0.0
            {
                let mut max_unmapped = 0.0f32;
                for raw_cls in 0..model_classes {
                    if !config.class_map.is_raw_class_mapped(raw_cls) {
                        let s = flat[(4 + raw_cls) * num_anchors + anchor];
                        if s.is_finite() && s > max_unmapped {
                            max_unmapped = s;
                        }
                    }
                }
                if max_unmapped >= threshold {
                    for score in &mut per_coarse {
                        if *score > 0.0 && max_unmapped > *score * ratio {
                            *score = 0.0;
                        }
                    }
                }
            }

            // 同 anchor 植物占优压制鸟类
            if let Some(ratio) = config.plant_over_bird_suppress_ratio
                && ratio.is_finite()
                && ratio > 0.0
                && per_coarse[CLASS_ID_BIRD] > 0.0
            {
                let best_plant_score = [
                    per_coarse[CLASS_ID_PLANT],
                    per_coarse[CLASS_ID_FLOWER],
                    per_coarse[CLASS_ID_TREE],
                    per_coarse[CLASS_ID_LEAF],
                    per_coarse[CLASS_ID_FRUIT],
                    per_coarse[CLASS_ID_GRASS],
                ]
                .into_iter()
                .fold(0.0f32, f32::max);
                if best_plant_score > per_coarse[CLASS_ID_BIRD] * ratio {
                    per_coarse[CLASS_ID_BIRD] = 0.0;
                }
            }

            // 植物界同 anchor 收拢：flower / fruit > plant / tree
            if config.collapse_plant_hierarchy {
                let best_specific_plant = [CLASS_ID_FLOWER, CLASS_ID_FRUIT]
                    .into_iter()
                    .filter(|&c| per_coarse[c] > 0.0)
                    .max_by(|&a, &b| {
                        per_coarse[a]
                            .partial_cmp(&per_coarse[b])
                            .unwrap_or(Ordering::Equal)
                    });
                if let Some(winner) = best_specific_plant {
                    for c in [
                        CLASS_ID_PLANT,
                        CLASS_ID_FLOWER,
                        CLASS_ID_TREE,
                        CLASS_ID_FRUIT,
                    ] {
                        if c != winner {
                            per_coarse[c] = 0.0;
                        }
                    }
                } else if per_coarse[CLASS_ID_PLANT] > 0.0 && per_coarse[CLASS_ID_TREE] > 0.0 {
                    if per_coarse[CLASS_ID_TREE] >= per_coarse[CLASS_ID_PLANT] {
                        per_coarse[CLASS_ID_PLANT] = 0.0;
                    } else {
                        per_coarse[CLASS_ID_TREE] = 0.0;
                    }
                }
            }

            // 动物界同 anchor 收拢：具体子类置信度 >= 泛类 animal × 0.85 时剔除泛类 animal
            if config.collapse_animal_hierarchy {
                let generic_animal = per_coarse[CLASS_ID_ANIMAL];
                if generic_animal > 0.0 {
                    let max_specific_animal = (CLASS_ID_BIRD..=CLASS_ID_WORM)
                        .map(|c| per_coarse[c])
                        .fold(0.0f32, f32::max);
                    if max_specific_animal >= generic_animal * 0.85 {
                        per_coarse[CLASS_ID_ANIMAL] = 0.0;
                    }
                }
            }

            for (class_id, &score) in per_coarse.iter().enumerate() {
                if score >= threshold {
                    raw.push(Candidate {
                        bbox,
                        score,
                        class_id,
                        clipped_at_seam: false,
                    });
                }
            }
        }
        start = end;
    }

    // 3. 单帧同类 NMS（默认启用）
    let mut kept = if config.apply_nms.unwrap_or(true) {
        per_class_nms(raw, config.nms_iou)
    } else {
        raw.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
        raw
    };

    // 4. 清理与花/果高度重叠的泛类 plant 框
    if let Some(overlap_iou) = config.clean_plant_overlap_iou {
        let flower_or_fruit_boxes: Vec<BBox> = kept
            .iter()
            .filter(|c| matches!(c.class_id, CLASS_ID_FLOWER | CLASS_ID_FRUIT))
            .map(|c| c.bbox)
            .collect();
        if !flower_or_fruit_boxes.is_empty() {
            kept.retain(|c| {
                c.class_id != CLASS_ID_PLANT
                    || !flower_or_fruit_boxes
                        .iter()
                        .any(|b| iou(b, &c.bbox) >= overlap_iou)
            });
        }
    }

    let _ = (
        CLASS_ID_MAMMAL,
        CLASS_ID_REPTILE,
        CLASS_ID_AMPHIBIAN,
        CLASS_ID_FISH,
        CLASS_ID_INSECT,
        CLASS_ID_SPIDER,
        CLASS_ID_CRUSTACEAN,
        CLASS_ID_MOLLUSK,
        CLASS_ID_MUSHROOM,
        CLASS_ID_LICHEN,
    );
    kept
}

/// 通用 End2End `[1, N, row_len]`（每行 `[x1, y1, x2, y2, score, cls, ...]`）输出解析器。
pub fn parse_end2end_xyxy_candidates(
    flat: &[f32],
    num_rows: usize,
    row_len: usize,
    meta: LetterBoxMeta,
    config: &YoloDetectorConfig,
    score_floor: f32,
) -> Vec<Candidate> {
    let threshold = if score_floor.is_finite() {
        score_floor.clamp(0.01, 0.99)
    } else {
        config.score_threshold
    };
    if row_len < 6 || num_rows == 0 || flat.len() < num_rows * row_len {
        return Vec::new();
    }
    let scale = match config.box_coords {
        DetectorBoxCoords::Pixel => 1.0,
        DetectorBoxCoords::Normalized => config.input_size.max(32) as f32,
    };

    let mut out = Vec::new();
    for row in flat[..num_rows * row_len].chunks_exact(row_len) {
        let score = row[4];
        if !score.is_finite() || score < threshold {
            continue;
        }
        let (x1, y1, x2, y2) = (
            row[0] * scale,
            row[1] * scale,
            row[2] * scale,
            row[3] * scale,
        );
        if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
            continue;
        }
        let Some(bbox) = meta.unmap_box(x1, y1, x2, y2) else {
            continue;
        };
        if !row[5].is_finite() || row[5] < 0.0 {
            continue;
        }
        let raw_cls = row[5].round() as usize;
        let Some(class_id) = config.class_map.resolve_coarse_id(raw_cls) else {
            continue;
        };
        out.push(Candidate {
            bbox,
            score,
            class_id,
            clipped_at_seam: false,
        });
    }

    if config.apply_nms.unwrap_or(false) {
        per_class_nms(out, config.nms_iou)
    } else {
        out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn templates_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join("external-plugins")
    }

    fn load_template_config(plugin_id: &str) -> YoloDetectorConfig {
        let dir = templates_root().join(plugin_id);
        let manifest = photo_plugin::PluginManifest::from_toml_file(&dir.join("plugin.toml"))
            .expect("template plugin.toml should parse");
        let ext = manifest
            .extensions
            .iter()
            .find(|e| e.point == photo_plugin::ExtensionPointId::RecognizeDetector)
            .expect("template should declare recognize.detector");
        YoloDetectorConfig::from_extension_decl(plugin_id, ext, None, |_, rel| Some(dir.join(rel)))
            .expect("template YoloDetectorConfig should load")
    }

    /// 造一行 38 通道：[x1,y1,x2,y2, conf, cls, 32×系数]
    fn row(x1: f32, y1: f32, x2: f32, y2: f32, conf: f32, cls: f32) -> Vec<f32> {
        let mut r = vec![x1, y1, x2, y2, conf, cls];
        r.extend(std::iter::repeat_n(0.0, 32));
        r
    }

    #[test]
    fn test_end2end_parse_skips_padding_low_score_and_clamps_pixels() {
        let mut cfg = load_template_config("pitta.detector.general");
        cfg.class_map = DetectorClassMap::identity_coarse_19();
        cfg.output_layout = DetectorOutputLayout::End2EndXyxyScoreCls;

        let mut flat = Vec::new();
        flat.extend(row(10.0, 20.0, 300.0, 400.0, 0.9, 1.0));
        flat.extend(row(0.0, 0.0, 0.0, 0.0, 0.0, 0.0));
        flat.extend(row(50.0, 60.0, 100.0, 200.0, 0.1, 2.0));
        flat.extend(row(300.0, 20.0, 10.0, 400.0, 0.8, 3.0));
        let c = parse_end2end_xyxy_candidates(
            &flat,
            4,
            38,
            LetterBoxMeta::identity(),
            &cfg,
            SCORE_THRESHOLD,
        );
        assert_eq!(c.len(), 1);
        assert!((c[0].bbox.x1 - 10.0 / 640.0).abs() < 1e-6);
        assert!((c[0].bbox.y2 - 400.0 / 640.0).abs() < 1e-6);
        assert_eq!(c[0].class_id, 1);
        assert!((c[0].score - 0.9).abs() < 1e-6);

        let flat_clamp = row(-5.25, -0.01, 640.64, 637.44, 0.5, 13.0);
        let clamped = parse_end2end_xyxy_candidates(
            &flat_clamp,
            1,
            38,
            LetterBoxMeta::identity(),
            &cfg,
            SCORE_THRESHOLD,
        );
        assert_eq!(clamped.len(), 1);
        assert_eq!(clamped[0].bbox.x1, 0.0);
        assert_eq!(clamped[0].bbox.x2, 1.0);
        assert_eq!(clamped[0].bbox.y2, 637.44 / 640.0);

        assert!(
            parse_end2end_xyxy_candidates(&[], 0, 38, LetterBoxMeta::identity(), &cfg, 0.25)
                .is_empty()
        );
        assert!(
            parse_end2end_xyxy_candidates(
                &[1.0, 2.0, 3.0],
                1,
                38,
                LetterBoxMeta::identity(),
                &cfg,
                0.25
            )
            .is_empty()
        );
    }

    #[test]
    fn test_end2end_normalized_coords_and_custom_1280_single_class_config() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("class_map.json"),
            r#"{"schema":1,"num_classes":1,"classes":{"0":"bird"}}"#,
        )
        .unwrap();
        let manifest = photo_plugin::PluginManifest::from_toml_str(
            r#"
schema = 1
id = "org.custom.avian-1280"
name = "Custom Avian 1280"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "recognize.detector"
driver = "onnx_yolo"
model_file = "avian.onnx"
class_map_file = "class_map.json"
output_layout = "end2end_xyxy_score_cls"
box_coords = "normalized"
input_size = 1280
is_bird_specialist = true
apply_nms = true
nms_iou = 0.5
score_threshold = 0.30
"#,
        )
        .unwrap();
        let mut settings_map = toml::Table::new();
        settings_map.insert("score_threshold".into(), toml::Value::Float(0.40));
        let cfg = YoloDetectorConfig::from_extension_decl(
            &manifest.id,
            &manifest.extensions[0],
            Some(&settings_map),
            |_, rel| Some(dir.path().join(rel)),
        )
        .unwrap();
        assert_eq!(cfg.input_size, 1280);
        assert!(cfg.is_bird_specialist);
        assert!((cfg.score_threshold - 0.40).abs() < 1e-6);

        // [1, 2, 6]: normalized [0.1, 0.2, 0.5, 0.6], row0=0.85, row1=0.35 (< 0.40)
        let flat = vec![
            0.1, 0.2, 0.5, 0.6, 0.85, 0.0, // kept
            0.12, 0.22, 0.52, 0.62, 0.35, 0.0, // filtered by setting score_threshold=0.40
        ];
        let out = parse_end2end_xyxy_candidates(
            &flat,
            2,
            6,
            LetterBoxMeta::identity_for(1280),
            &cfg,
            cfg.score_threshold,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].class_id, CLASS_ID_BIRD);
        assert!((out[0].bbox.x1 - 0.1).abs() < 1e-5);
        assert!((out[0].bbox.y2 - 0.6).abs() < 1e-5);
    }

    #[test]
    fn test_config_rejects_missing_class_map_and_path_traversal() {
        let ext_missing = photo_plugin::ExtensionDecl {
            point: photo_plugin::ExtensionPointId::RecognizeDetector,
            driver: Some("onnx_yolo".into()),
            priority: Some(100),
            params: toml::Table::new(),
        };
        assert!(
            YoloDetectorConfig::from_extension_decl(
                "pitta.test.bad",
                &ext_missing,
                None,
                |_, _| None
            )
            .is_err()
        );

        let mut traversal_params = toml::Table::new();
        traversal_params.insert(
            "class_map_file".into(),
            toml::Value::String("../secret.json".into()),
        );
        let ext_traversal = photo_plugin::ExtensionDecl {
            point: photo_plugin::ExtensionPointId::RecognizeDetector,
            driver: Some("onnx_yolo".into()),
            priority: Some(100),
            params: traversal_params,
        };
        assert!(
            YoloDetectorConfig::from_extension_decl(
                "pitta.test.evil",
                &ext_traversal,
                None,
                |_, _| None
            )
            .is_err()
        );
    }

    #[test]
    fn test_bird_template_parses_coco_classes_and_applies_nms() {
        let cfg = load_template_config("pitta.detector.bird");
        assert_eq!(cfg.class_map.num_classes, 80);
        assert!(cfg.is_bird_specialist);

        let n = 4usize;
        let ch = 84usize;
        let mut flat = vec![0.0f32; ch * n];
        let set_anchor = |flat: &mut [f32],
                          idx: usize,
                          cx: f32,
                          cy: f32,
                          w: f32,
                          h: f32,
                          coco_cls: usize,
                          score: f32| {
            flat[idx] = cx;
            flat[n + idx] = cy;
            flat[2 * n + idx] = w;
            flat[3 * n + idx] = h;
            flat[(4 + coco_cls) * n + idx] = score;
        };
        set_anchor(&mut flat, 0, 150.0, 150.0, 100.0, 100.0, 14, 0.90);
        set_anchor(&mut flat, 1, 155.0, 155.0, 100.0, 100.0, 14, 0.70);
        set_anchor(&mut flat, 2, 300.0, 300.0, 120.0, 200.0, 0, 0.99);
        set_anchor(&mut flat, 3, 450.0, 450.0, 100.0, 100.0, 16, 0.80);

        let out = parse_ultralytics_transposed_candidates(
            &flat,
            ch,
            n,
            LetterBoxMeta::identity(),
            &cfg,
            cfg.score_threshold,
        );
        assert_eq!(out.len(), 2, "person 应被忽略，重叠鸟框应被 NMS 合并");
        assert_eq!(out[0].class_id, CLASS_ID_BIRD);
        assert!((out[0].score - 0.90).abs() < 1e-6);
        assert_eq!(out[1].class_id, CLASS_ID_MAMMAL);
        assert!((out[1].score - 0.80).abs() < 1e-6);
    }

    #[test]
    fn test_general_template_oiv7_class_map_integrity() {
        let cfg = load_template_config("pitta.detector.general");
        assert_eq!(cfg.class_map.num_classes, 601);
        assert_eq!(cfg.class_map.mappings.len(), 153);
        assert!(!cfg.is_bird_specialist);
        for non_bio in [90usize, 381, 112, 158, 525] {
            assert!(
                !cfg.class_map.is_raw_class_mapped(non_bio),
                "非生物类 {non_bio} 不应在白名单中"
            );
        }
    }

    #[test]
    fn test_general_template_oiv7_filters_non_bio_collapses_hierarchy_and_applies_nms() {
        let cfg = load_template_config("pitta.detector.general");
        let n = 6usize;
        let ch = 4 + 601;
        let mut flat = vec![0.0f32; ch * n];
        let set_box = |flat: &mut [f32], idx: usize, cx: f32, cy: f32, w: f32, h: f32| {
            flat[idx] = cx;
            flat[n + idx] = cy;
            flat[2 * n + idx] = w;
            flat[3 * n + idx] = h;
        };
        let set_cls = |flat: &mut [f32], idx: usize, oiv7_cls: usize, score: f32| {
            flat[(4 + oiv7_cls) * n + idx] = score;
        };

        set_box(&mut flat, 0, 120.0, 120.0, 80.0, 80.0);
        set_cls(&mut flat, 0, 479, 0.78); // Sparrow
        set_cls(&mut flat, 0, 49, 0.60); // Bird
        set_cls(&mut flat, 0, 7, 0.50); // Animal

        set_box(&mut flat, 1, 124.0, 122.0, 80.0, 80.0);
        set_cls(&mut flat, 1, 49, 0.65); // Bird (dup)

        set_box(&mut flat, 2, 320.0, 320.0, 160.0, 260.0);
        set_cls(&mut flat, 2, 381, 0.99); // Person (non-bio)

        set_box(&mut flat, 3, 480.0, 140.0, 100.0, 100.0);
        set_cls(&mut flat, 3, 427, 0.82); // Rose
        set_cls(&mut flat, 3, 195, 0.70); // Flower
        set_cls(&mut flat, 3, 393, 0.55); // Plant

        set_box(&mut flat, 4, 482.0, 142.0, 102.0, 100.0);
        set_cls(&mut flat, 4, 393, 0.60); // Plant overlapping Rose

        set_box(&mut flat, 5, 500.0, 500.0, 90.0, 90.0);
        set_cls(&mut flat, 5, 488, 0.65); // Squirrel

        let out = parse_ultralytics_transposed_candidates(
            &flat,
            ch,
            n,
            LetterBoxMeta::identity(),
            &cfg,
            cfg.score_threshold,
        );
        assert_eq!(
            out.len(),
            3,
            "应只剩 flower / bird / mammal 各 1 框，实际: {out:?}"
        );
        assert_eq!(out[0].class_id, CLASS_ID_FLOWER);
        assert!((out[0].score - 0.82).abs() < 1e-6);
        assert_eq!(out[1].class_id, CLASS_ID_BIRD);
        assert!((out[1].score - 0.78).abs() < 1e-6);
        assert_eq!(out[2].class_id, CLASS_ID_MAMMAL);
        assert!((out[2].score - 0.65).abs() < 1e-6);
    }

    #[test]
    fn test_general_and_bird_templates_suppress_non_bio_and_plant_dominant_anchors() {
        let general_cfg = load_template_config("pitta.detector.general");
        let n = 3usize;
        let ch = 4 + 601;
        let mut flat = vec![0.0f32; ch * n];
        flat[0] = 100.0;
        flat[n] = 100.0;
        flat[2 * n] = 80.0;
        flat[3 * n] = 80.0;
        flat[(4 + 0) * n] = 0.78;
        flat[(4 + 49) * n] = 0.35;
        flat[1] = 300.0;
        flat[n + 1] = 100.0;
        flat[2 * n + 1] = 120.0;
        flat[3 * n + 1] = 120.0;
        flat[(4 + 553) * n + 1] = 0.68;
        flat[(4 + 49) * n + 1] = 0.32;
        flat[2] = 500.0;
        flat[n + 2] = 300.0;
        flat[2 * n + 2] = 100.0;
        flat[3 * n + 2] = 100.0;
        flat[(4 + 49) * n + 2] = 0.65;
        flat[(4 + 553) * n + 2] = 0.30;

        let oiv7_out = parse_ultralytics_transposed_candidates(
            &flat,
            ch,
            n,
            LetterBoxMeta::identity(),
            &general_cfg,
            general_cfg.score_threshold,
        );
        let birds: Vec<_> = oiv7_out
            .iter()
            .filter(|c| c.class_id == CLASS_ID_BIRD)
            .collect();
        let trees: Vec<_> = oiv7_out
            .iter()
            .filter(|c| c.class_id == CLASS_ID_TREE)
            .collect();
        assert_eq!(
            birds.len(),
            1,
            "非生物占优与植物占优 anchor 的假鸟框应被抑制"
        );
        assert!((birds[0].score - 0.65).abs() < 1e-5);
        assert!(trees.iter().any(|c| (c.score - 0.68).abs() < 1e-5));

        let bird_cfg = load_template_config("pitta.detector.bird");
        let cn = 2usize;
        let cch = 84usize;
        let mut cflat = vec![0.0f32; cch * cn];
        cflat[0] = 150.0;
        cflat[cn] = 150.0;
        cflat[2 * cn] = 100.0;
        cflat[3 * cn] = 100.0;
        cflat[(4 + 58) * cn] = 0.72;
        cflat[(4 + 14) * cn] = 0.35;
        cflat[1] = 450.0;
        cflat[cn + 1] = 350.0;
        cflat[2 * cn + 1] = 90.0;
        cflat[3 * cn + 1] = 90.0;
        cflat[(4 + 14) * cn + 1] = 0.55;
        cflat[(4 + 0) * cn + 1] = 0.20;

        let coco_out = parse_ultralytics_transposed_candidates(
            &cflat,
            cch,
            cn,
            LetterBoxMeta::identity(),
            &bird_cfg,
            bird_cfg.score_threshold,
        );
        assert_eq!(
            coco_out.len(),
            1,
            "COCO 非生物高分占优的 anchor 不应产出 bird"
        );
        assert_eq!(coco_out[0].class_id, CLASS_ID_BIRD);
        assert!((coco_out[0].score - 0.55).abs() < 1e-5);
    }

    #[test]
    fn test_coco_bird_rescue_collects_kite_and_airplane_weak_aerial_candidates() {
        let bird_cfg = load_template_config("pitta.detector.bird");
        assert_eq!(bird_cfg.class_map.resolve_weak_aerial(4), Some("airplane"));
        assert_eq!(bird_cfg.class_map.resolve_weak_aerial(33), Some("kite"));

        // 3 个 anchor：#0 远景飞鸟被误检为 kite=0.22，#1 被误检为 airplane=0.18，#2 明确低分 bird=0.12 + kite=0.28（Bird 优先）
        let cn = 3usize;
        let cch = 84usize;
        let mut cflat = vec![0.0f32; cch * cn];
        cflat[0] = 100.0;
        cflat[cn] = 100.0;
        cflat[2 * cn] = 40.0;
        cflat[3 * cn] = 40.0;
        cflat[(4 + 33) * cn] = 0.22; // kite

        cflat[1] = 300.0;
        cflat[cn + 1] = 150.0;
        cflat[2 * cn + 1] = 50.0;
        cflat[3 * cn + 1] = 30.0;
        cflat[(4 + 4) * cn + 1] = 0.18; // airplane

        cflat[2] = 500.0;
        cflat[cn + 2] = 200.0;
        cflat[2 * cn + 2] = 60.0;
        cflat[3 * cn + 2] = 60.0;
        cflat[(4 + 14) * cn + 2] = 0.12; // bird
        cflat[(4 + 33) * cn + 2] = 0.28; // same anchor kite should NOT suppress bird

        let rescued = parse_ultralytics_rescue_candidates(
            &cflat,
            cch,
            cn,
            0.0,
            0.0,
            LetterBoxMeta::identity(),
            &bird_cfg,
            0.08,
            true,
        );
        assert_eq!(rescued.len(), 3);
        assert!(rescued.iter().any(|c| c.kind == RescueCandidateKind::Bird));
        assert!(
            rescued
                .iter()
                .any(|c| c.kind == RescueCandidateKind::WeakAerial("kite"))
        );
        assert!(
            rescued
                .iter()
                .any(|c| c.kind == RescueCandidateKind::WeakAerial("airplane"))
        );

        let without_aerial = parse_ultralytics_rescue_candidates(
            &cflat,
            cch,
            cn,
            0.0,
            0.0,
            LetterBoxMeta::identity(),
            &bird_cfg,
            0.08,
            false,
        );
        assert_eq!(without_aerial.len(), 1);
        assert_eq!(without_aerial[0].kind, RescueCandidateKind::Bird);
    }
}
