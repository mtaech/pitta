//! 主体检测引擎（泛型 `Detector` 契约 + 多检测器融合与切片）：
//! 等比 LetterBox（默认 114 灰边居中填充）→ RGB/255 归一化 NCHW（同输入尺寸检测器自动共享张量）
//! → 检测器推理（由调用方实现，宿主只装配 `process` 驱动）→ 反算回原图归一化坐标
//! → 跨片/跨模型融合、群体框抑制与去重。
//!
//! 具体检测模型权重、类别映射表、ONNX 输出解析与原生 `OnnxYoloDetector` 已迁至
//! `photo-inference`；本模块保留通用类型、trait、LetterBox/切片与候选筛选逻辑。

use std::cmp::Ordering;
use std::sync::Arc;

use image::{DynamicImage, GenericImageView};

use photo_domain::BBox;

use crate::{Backend, RecognizeError};

/// 默认检测器输入边长（px）
pub const DEFAULT_INPUT_SIZE: u32 = 640;

/// LetterBox 默认填充灰度（Ultralytics 标准 114/255）
pub const LETTERBOX_PAD_VAL: f32 = 114.0 / 255.0;

/// 默认检测分数阈值
pub const SCORE_THRESHOLD: f32 = 0.25;

/// 默认同类 NMS IoU 阈值
pub const DEFAULT_NMS_IOU: f32 = 0.45;

/// 两段式补救扫描默认触发门槛：初检无鸟或最高鸟框置信度低于此值时启动二次补救扫描。
pub const DEFAULT_RESCUE_TRIGGER_MIN_BIRD_SCORE: f32 = 0.35;

/// 两段式补救扫描默认高分辨率目标输入边长（px）。
pub const DEFAULT_RESCUE_INPUT_SIZE: u32 = 1280;

/// 两段式补救扫描默认低置信度检测下限（0..1）。
pub const DEFAULT_RESCUE_SCORE_FLOOR: f32 = 0.08;

/// 两段式补救扫描分类器守门确认默认门槛（0..1 概率标度，0.10 = 10%）。
pub const DEFAULT_RESCUE_CLASSIFIER_MIN_TOP1: f32 = 0.10;

/// 分类器不可用时两段式补救扫描优雅降级仅接受的最低鸟类检测分（0..1）。
pub const DEFAULT_RESCUE_NO_CLASSIFIER_MIN_BIRD_SCORE: f32 = 0.35;

/// 天空远景小飞鸟常被通用检测器误判的弱候选类别（需经分类器守门确认方能转正为鸟）。
pub const WEAK_AERIAL_CLASS_NAMES: [&str; 4] = ["kite", "airplane", "aeroplane", "drone"];

/// 匹配天空远景小飞鸟弱候选类别名（大小写不敏感）。
pub fn match_weak_aerial_class(name: &str) -> Option<&'static str> {
    let trimmed = name.trim();
    WEAK_AERIAL_CLASS_NAMES
        .iter()
        .copied()
        .find(|&c| c.eq_ignore_ascii_case(trimmed))
}

/// 二次补救扫描候选类别：区分直接检出的鸟类框与远景飞鸟弱候选（如 `kite` / `airplane`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RescueCandidateKind {
    /// 检测器明确报出的鸟类候选（`"bird"`）
    Bird,
    /// 天空远景小飞鸟弱候选（如 `"kite"` / `"airplane"`），须经鸟类分类器守门确认
    WeakAerial(&'static str),
}

impl RescueCandidateKind {
    pub fn is_bird(self) -> bool {
        matches!(self, Self::Bird)
    }

    pub fn class_name(self) -> &'static str {
        match self {
            Self::Bird => "bird",
            Self::WeakAerial(name) => name,
        }
    }
}

/// 二次补救扫描产出的候选框（纯数据，便于单测与跨片合并）。
#[derive(Debug, Clone, PartialEq)]
pub struct RescueCandidate {
    pub bbox: BBox,
    pub score: f32,
    pub kind: RescueCandidateKind,
    pub clipped_at_seam: bool,
}

/// 两段式小鸟/飞鸟补救扫描配置。
///
/// 快路径保持不变：仅当第一阶段初检无鸟或最高鸟类检测置信度低于
/// `trigger_min_bird_score` 时，复用同一张已解码图像执行高分辨率、低置信度二次补救检测。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RescueScanConfig {
    /// 是否启用两段式小鸟/飞鸟补救扫描（默认 `true`）
    pub enabled: bool,
    /// 初检最高鸟类置信度低于该阈值（或无鸟）时触发补救扫描（0..1，默认 `0.35`）
    pub trigger_min_bird_score: f32,
    /// 二次补救扫描的高分辨率目标输入边长（px，默认 `1280`）
    pub rescue_input_size: u32,
    /// 二次补救扫描的低置信度检测下限（0..1，默认 `0.08`）
    pub rescue_score_floor: f32,
    /// 是否接纳天空远景小飞鸟弱候选（如 `kite` / `airplane`，默认 `true`）
    pub include_weak_aerial_candidates: bool,
    /// 分类器守门确认门槛（0..1 概率标度，默认 `0.10`，对应 10.0%）
    pub classifier_gate_min_prob: f32,
    /// 分类器不可用时的优雅降级门槛：仅接受高分重扫中 `>=` 该分数的 `bird` 框（默认 `0.35`）
    pub no_classifier_min_bird_score: f32,
    /// 无通用核验器的独立专精模式下，初检完全 0 框时是否允许触发固定小尺寸检测器的 2×2 切片补救（默认 `false`）
    pub allow_standalone_empty: bool,
}

impl Default for RescueScanConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            trigger_min_bird_score: DEFAULT_RESCUE_TRIGGER_MIN_BIRD_SCORE,
            rescue_input_size: DEFAULT_RESCUE_INPUT_SIZE,
            rescue_score_floor: DEFAULT_RESCUE_SCORE_FLOOR,
            include_weak_aerial_candidates: true,
            classifier_gate_min_prob: DEFAULT_RESCUE_CLASSIFIER_MIN_TOP1,
            no_classifier_min_bird_score: DEFAULT_RESCUE_NO_CLASSIFIER_MIN_BIRD_SCORE,
            allow_standalone_empty: false,
        }
    }
}

impl RescueScanConfig {
    /// 返回关闭两段式补救扫描的配置。
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// 将 `0..1` 标度的分类器守门门槛换算为管线使用的百分制置信度（`0..100`）。
    pub fn classifier_gate_min_confidence_pct(&self) -> f32 {
        let p = if self.classifier_gate_min_prob.is_finite() {
            self.classifier_gate_min_prob.clamp(0.0, 1.0)
        } else {
            DEFAULT_RESCUE_CLASSIFIER_MIN_TOP1
        };
        p * 100.0
    }
}

/// 判断第一阶段初检结果是否应触发两段式小鸟/飞鸟补救扫描：
/// - `config.enabled == false` → `false`；
/// - 初检无任何 `"bird"` 框，或所有 `"bird"` 框最高置信度 `< trigger_min_bird_score` → `true`；
/// - 初检已有足够高置信鸟框 → `false`（快路径保持零额外开销）。
pub fn should_trigger_rescue_scan(
    full_dets: &[DetectionResult],
    config: &RescueScanConfig,
) -> bool {
    if !config.enabled {
        return false;
    }
    let threshold = if config.trigger_min_bird_score.is_finite() {
        config.trigger_min_bird_score.clamp(0.0, 1.0)
    } else {
        DEFAULT_RESCUE_TRIGGER_MIN_BIRD_SCORE
    };
    let max_bird_score = full_dets
        .iter()
        .filter(|d| d.class_name == "bird")
        .map(|d| d.raw_score)
        .filter(|s| s.is_finite())
        .fold(None, |acc: Option<f32>, s| {
            Some(acc.map_or(s, |cur| cur.max(s)))
        });
    match max_bird_score {
        None => true,
        Some(score) => score < threshold,
    }
}

/// `CLASS_NAMES` 中对应的粗类 id
const CLASS_ID_ANIMAL: usize = 0;
const CLASS_ID_BIRD: usize = 1;
const CLASS_ID_WORM: usize = 10;

/// 开放词表标准粗类表（0..18）
pub const CLASS_NAMES: [&str; 19] = [
    "animal",
    "bird",
    "mammal",
    "reptile",
    "amphibian",
    "fish",
    "insect",
    "spider",
    "crustacean",
    "mollusk",
    "worm",
    "plant",
    "flower",
    "tree",
    "leaf",
    "fruit",
    "grass",
    "mushroom",
    "lichen",
];

/// 将标准粗类名解析为 `CLASS_NAMES` 下标（大小写不敏感，去除首尾空白）。
pub fn coarse_class_id(name: &str) -> Option<usize> {
    let trimmed = name.trim();
    CLASS_NAMES
        .iter()
        .position(|&c| c.eq_ignore_ascii_case(trimmed))
}

/// 近满幅候选的面积占比下限：这类框几乎总是背景（树冠/天空/整片植物），
/// 当图内还有更小的主体框时优先取后者。
const BACKGROUND_AREA_RATIO: f32 = 0.9;

/// 大幅生境背景（`tree`/`grass`/`plant`）面积下限：当它包住更小前景主体（如芦苇丛里的白鹭）时剔除。
const HABITAT_BACKDROP_MIN_AREA: f32 = 0.55;

/// 触发「仅有大幅背景框」切片救场的面积下限
const BACKDROP_ONLY_AREA_RATIO: f32 = 0.70;

/// OpenImages `IsGroupOf` 群体大框抑制参数：
/// 若一个框包含 ≥ 2 个互不重叠（`IoU < 0.20`）、未贴切片缝隙、且各自面积 `< 大框面积 × 0.45` 的
/// 同类独立子框（包含度 ≥ 0.70），则判定该大框为包住多个个体的群体框并剔除，保留各个独立个体框。
const GROUP_BOX_CHILD_MAX_RATIO: f32 = 0.45;
const GROUP_BOX_CHILD_CONTAINMENT_IOA: f32 = 0.70;
const GROUP_BOX_CHILD_MAX_PAIR_IOU: f32 = 0.20;

/// 贴切片内部缝隙的判定边距（切片归一化坐标）
const SEAM_EDGE_EPS: f32 = 0.015;

/// 切片缝隙截断半框被完整框包含的最小交集占比（`inter / min(area_a, area_b)`）
const SEAM_CONTAINMENT_IOA: f32 = 0.70;

/// 同类局部小框（如鸟头）被高分完整框严格包含的最小交集占比
const STRICT_CONTAINMENT_IOA: f32 = 0.85;

/// 最终多主体上限：一张照片最多保留几个主体（在交叉验证 + 跨类去重之后截断）
pub(crate) const MAX_SUBJECTS: usize = 8;

/// 切片触发后的多主体放宽上限（本轮取 `max(configured_max, TILED_MAX_SUBJECTS)`）
pub(crate) const TILED_MAX_SUBJECTS: usize = 32;

/// 检测阶段宽松候选上限（未切片路径）：同类去重后保留给批量分类 + 交叉验证的候选上限，
/// 防止极端密集场景送出上百个框导致推理爆炸。
pub(crate) const MAX_CANDIDATES: usize = 24;

/// 切片检测阶段候选上限：切片后跨片收拢并做同类去重，保留更宽候选供后续交叉验证与跨类去重。
pub(crate) const TILED_MAX_CANDIDATES: usize = 64;

/// 默认切片重叠率（相邻切片重叠约占单片宽/高的 15%）。
pub const DEFAULT_TILE_OVERLAP: f32 = 0.15;

/// 0 框 / 纯背景框自动触发 2×2 切片救场的最小图边（小于 640px 切片只会放大模糊像素，直接跳过）
pub(crate) const TILE_RESCUE_MIN_SIDE: u32 = 640;

/// 自动触发切片的整图最少框数阈值
const TILE_TRIGGER_MIN_BOXES: usize = 4;
/// 自动触发切片的小框面积占比上限（相对全图面积）
const TILE_TRIGGER_SMALL_BOX_AREA: f32 = 0.02;
/// 自动触发切片的高清图长边阈值（与管线 `SOURCE_MAX_SIDE = 2048` 匹配，避免原 3000 死条件）
const TILE_TRIGGER_LARGE_IMAGE_SIDE: u32 = 1920;
/// 高清图多框触发切片所需的整图最少框数
const TILE_TRIGGER_LARGE_IMAGE_MIN_BOXES: usize = 2;
/// 高清图多框触发切片时，至少应存在面积小于该占比的中小主体（避免 2 只特写大鸟白切）
const TILE_TRIGGER_MEDIUM_BOX_AREA: f32 = 0.08;
/// 升级 3×3 切片网格的整图最少框数阈值
const TILE_UPGRADE_3X3_MIN_BOXES: usize = 6;

/// 群鸟切片检测模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TileDetectionMode {
    /// 自动：整图先跑一遍，满足多框/小框/大图条件时才切片
    #[default]
    Auto,
    /// 始终切片（整图 ≥ 6 框升 3×3，否则 2×2）
    Always,
    /// 关闭切片，仅跑整图检测
    Off,
}

/// 切片在源图上的像素矩形区域（保证 `x + w <= img_w`、`y + h <= img_h`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// 切片触发判定输入（纯数据，便于单测与调用方传参）。
#[derive(Debug, Clone, Copy)]
pub struct TileTriggerInput<'a> {
    pub img_w: u32,
    pub img_h: u32,
    pub full_dets: &'a [DetectionResult],
    pub mode: TileDetectionMode,
}

/// 去重 IoU 阈值：与已保留框重叠超过该值的候选视为同一主体。
/// 检测阶段仅做**同类**去重；跨类去重推迟到管线交叉验证之后，避免高分误检框把低分真框顶掉。
pub(crate) const DUP_IOU_THRESHOLD: f32 = 0.5;

/// 检测结果
#[derive(Debug, Clone)]
pub struct DetectionResult {
    /// 归一化边界框 (0-1)
    pub bbox: BBox,
    /// 原始检测分数 (0-1，非百分制)
    pub raw_score: f32,
    /// 开放词表类别名（诊断用：能看出这段框是花还是鸟）
    pub class_name: &'static str,
}

/// 一个候选框（解析后的中间形态，纯数据便于单测与跨片聚合）
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub bbox: BBox,
    pub score: f32,
    pub class_id: usize,
    /// 该框是否贴到了切片的**内部**切割边（用于跨片去重时识别被切半的局部碎片）
    pub clipped_at_seam: bool,
}

/// 等比 LetterBox 变换参数（把 `src_w × src_h` 居中放进 `input_size × input_size` 灰底画布）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LetterBoxMeta {
    pub pad_x: f32,
    pub pad_y: f32,
    pub scaled_w: f32,
    pub scaled_h: f32,
}

impl LetterBoxMeta {
    /// 640×640 无填充恒等变换（供直接构造 640 像素坐标的单测使用）。
    pub const fn identity() -> Self {
        Self::identity_for(DEFAULT_INPUT_SIZE)
    }

    /// 指定边长正方形无填充恒等变换。
    pub const fn identity_for(input_size: u32) -> Self {
        let s = if input_size == 0 {
            DEFAULT_INPUT_SIZE as f32
        } else {
            input_size as f32
        };
        Self {
            pad_x: 0.0,
            pad_y: 0.0,
            scaled_w: s,
            scaled_h: s,
        }
    }

    /// 计算给定宽高图在 640×640 下的等比 LetterBox 缩放后尺寸与居中偏移。
    pub fn compute(src_w: u32, src_h: u32) -> (u32, u32, u32, u32, Self) {
        Self::compute_for(src_w, src_h, DEFAULT_INPUT_SIZE)
    }

    /// 计算给定宽高图在 `input_size × input_size` 下的等比 LetterBox 缩放后尺寸与居中偏移。
    pub fn compute_for(src_w: u32, src_h: u32, input_size: u32) -> (u32, u32, u32, u32, Self) {
        let size = input_size.max(32);
        let w = src_w.max(1);
        let h = src_h.max(1);
        let scale = (size as f32 / w as f32).min(size as f32 / h as f32);
        let new_w = ((w as f32 * scale).round() as u32).clamp(1, size);
        let new_h = ((h as f32 * scale).round() as u32).clamp(1, size);
        let pad_x = (size - new_w) / 2;
        let pad_y = (size - new_h) / 2;
        let meta = Self {
            pad_x: pad_x as f32,
            pad_y: pad_y as f32,
            scaled_w: new_w as f32,
            scaled_h: new_h as f32,
        };
        (new_w, new_h, pad_x, pad_y, meta)
    }

    /// 把 LetterBox 像素空间框反算回源图 `[0, 1]` 归一化坐标；退化框返回 `None`。
    pub fn unmap_box(self, x1: f32, y1: f32, x2: f32, y2: f32) -> Option<BBox> {
        let nx1 = ((x1 - self.pad_x) / self.scaled_w).clamp(0.0, 1.0);
        let ny1 = ((y1 - self.pad_y) / self.scaled_h).clamp(0.0, 1.0);
        let nx2 = ((x2 - self.pad_x) / self.scaled_w).clamp(0.0, 1.0);
        let ny2 = ((y2 - self.pad_y) / self.scaled_h).clamp(0.0, 1.0);
        if nx2 <= nx1 || ny2 <= ny1 {
            None
        } else {
            Some(BBox::new(nx1, ny1, nx2, ny2))
        }
    }
}

/// 检测器插件能力元数据。
#[derive(Debug, Clone)]
pub struct DetectorCaps {
    pub plugin_id: String,
    pub input_size: u32,
    pub provided_classes: Arc<[String]>,
    pub standalone_min_score: f32,
}

/// 可插拔目标检测器契约（同尺寸检测器自动共享 LetterBox NCHW 张量）。
pub trait Detector: Send {
    fn caps(&self) -> &DetectorCaps;

    fn detect_letterbox(
        &mut self,
        tensor: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
    ) -> Result<Vec<Candidate>, RecognizeError>;

    fn execution_backend(&self) -> Option<Backend> {
        None
    }

    fn is_bird_specialist_detector(&self) -> bool {
        false
    }

    /// LetterBox 填充像素值（`0.0..=1.0`，默认 `114.0 / 255.0`）。
    fn pad_value(&self) -> f32 {
        LETTERBOX_PAD_VAL
    }

    /// 可选：检测器直接支持的高分辨率补救扫描输入边长（如 `Some(1280)`）；
    /// 返回 `None` 表示固定尺寸检测器（补救扫描时在同一张已解码图上以重叠切片实现高分重扫）。
    fn rescue_input_size(&self) -> Option<u32> {
        None
    }

    /// 可选：高分辨率低置信度二次补救检测（兼顾天空远景小飞鸟被误检为 `kite` / `airplane` 等弱候选）。
    ///
    /// 默认实现复用 [`Self::detect_letterbox`] 并筛选其中的鸟类候选；支持全类别或弱空中候选的
    /// 检测器可覆写此方法同时返回 [`RescueCandidateKind::WeakAerial`] 候选交由分类器守门确认。
    fn detect_rescue_letterbox(
        &mut self,
        tensor: &[f32],
        meta: LetterBoxMeta,
        score_floor: f32,
        _include_weak_aerial: bool,
    ) -> Result<Vec<RescueCandidate>, RecognizeError> {
        let cands = self.detect_letterbox(tensor, meta, score_floor)?;
        Ok(cands
            .into_iter()
            .filter(|c| c.class_id == CLASS_ID_BIRD)
            .map(|c| RescueCandidate {
                bbox: c.bbox,
                score: c.score,
                kind: RescueCandidateKind::Bird,
                clipped_at_seam: c.clipped_at_seam,
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// 声明式外部 ONNX 检测器配置与驱动（`onnx_yolo`）
// ---------------------------------------------------------------------------

/// 等比 LetterBox 640×640 + RGB/255 归一化 NCHW 张量（兼容快捷入口）。
#[cfg(test)]
pub(crate) fn prepare_letterbox_input(img: &DynamicImage) -> (Vec<f32>, LetterBoxMeta) {
    prepare_letterbox_input_size(img, DEFAULT_INPUT_SIZE, LETTERBOX_PAD_VAL)
}

/// 指定输入边长与填充灰度的等比 LetterBox + RGB/255 归一化 NCHW 张量。
pub(crate) fn prepare_letterbox_input_size(
    img: &DynamicImage,
    input_size: u32,
    pad_val: f32,
) -> (Vec<f32>, LetterBoxMeta) {
    let size = input_size.max(32) as usize;
    let pad = if pad_val.is_finite() {
        pad_val.clamp(0.0, 1.0)
    } else {
        LETTERBOX_PAD_VAL
    };
    let (src_w, src_h) = img.dimensions();
    let (new_w, new_h, pad_x, pad_y, meta) = LetterBoxMeta::compute_for(src_w, src_h, size as u32);
    let resized = if new_w == src_w && new_h == src_h {
        img.to_rgb8()
    } else {
        img.resize_exact(new_w, new_h, image::imageops::FilterType::Triangle)
            .to_rgb8()
    };

    let plane = size * size;
    let mut data = vec![pad; 3 * plane];
    let raw = resized.as_raw();
    let nw = new_w as usize;
    let nh = new_h as usize;
    let px = pad_x as usize;
    let py = pad_y as usize;
    for y in 0..nh {
        let dst_row = (py + y) * size + px;
        let src_row = y * nw * 3;
        for x in 0..nw {
            let s = src_row + x * 3;
            let d = dst_row + x;
            data[d] = raw[s] as f32 / 255.0;
            data[plane + d] = raw[s + 1] as f32 / 255.0;
            data[2 * plane + d] = raw[s + 2] as f32 / 255.0;
        }
    }
    (data, meta)
}

/// 从源图裁出指定切片并生成指定尺寸的 LetterBox NCHW 张量。
pub(crate) fn prepare_tile_letterbox_input_size(
    img: &DynamicImage,
    tile: TileRect,
    input_size: u32,
    pad_val: f32,
) -> (Vec<f32>, LetterBoxMeta) {
    let cropped = img.crop_imm(tile.x, tile.y, tile.w, tile.h);
    prepare_letterbox_input_size(&cropped, input_size, pad_val)
}

/// 生成 `grid_n × grid_n` 切片网格（行优先），覆盖整张 `img_w × img_h` 图像无漏边。
///
/// - 相邻切片重叠约 `overlap`（默认 [`DEFAULT_TILE_OVERLAP`] = 0.15，相对单片边长）；
/// - 兼容极小图：每片至少 1×1 且严格不越界；`img_w == 0 || img_h == 0` 返回空；
/// - `grid_n <= 1` 返回整图单片。
pub fn generate_tile_grid(img_w: u32, img_h: u32, grid_n: u32, overlap: f32) -> Vec<TileRect> {
    if img_w == 0 || img_h == 0 {
        return Vec::new();
    }
    if grid_n <= 1 {
        return vec![TileRect {
            x: 0,
            y: 0,
            w: img_w,
            h: img_h,
        }];
    }
    let xs = axis_tile_spans(img_w, grid_n, overlap);
    let ys = axis_tile_spans(img_h, grid_n, overlap);
    let mut tiles = Vec::with_capacity(xs.len() * ys.len());
    for &(y, h) in &ys {
        for &(x, w) in &xs {
            tiles.push(TileRect { x, y, w, h });
        }
    }
    tiles
}

/// 一维切片区间 `(start, len)`：保证覆盖 `[0, total)` 无间隙且 `start + len <= total`。
fn axis_tile_spans(total: u32, grid_n: u32, overlap: f32) -> Vec<(u32, u32)> {
    let r = if overlap.is_finite() {
        overlap.clamp(0.0, 0.45)
    } else {
        DEFAULT_TILE_OVERLAP
    };
    let denom = grid_n as f32 - (grid_n - 1) as f32 * r;
    let tile_len = ((total as f32 / denom).ceil() as u32).clamp(1, total);
    let span = total - tile_len;
    let mut out = Vec::with_capacity(grid_n as usize);
    for i in 0..grid_n {
        let start = if i + 1 == grid_n {
            span
        } else {
            (((i as f32) * (span as f32)) / ((grid_n - 1) as f32))
                .round()
                .clamp(0.0, span as f32) as u32
        };
        out.push((start, tile_len));
    }
    out
}

/// 根据整图检测结果决定是否触发切片检测与切片网格阶数（`None` / `Some(2)` / `Some(3)`）。
pub fn choose_tile_grid(
    img_w: u32,
    img_h: u32,
    full_dets: &[DetectionResult],
    mode: TileDetectionMode,
) -> Option<u32> {
    choose_tile_grid_for(TileTriggerInput {
        img_w,
        img_h,
        full_dets,
        mode,
    })
}

/// 是否为伴生植被背景类（`plant` / `tree` / `grass` / `leaf`），这类零碎枝叶/草丛不应单独触发群鸟切片。
fn is_foliage_clutter_class_name(class_name: &str) -> bool {
    matches!(class_name, "plant" | "tree" | "grass" | "leaf")
}

/// 是否为动物界粗类（画面中已有清晰动物主体时，只让小动物框触发小目标切片，避免鸟旁零星小果/花蕾白触发切片）。
fn is_animal_class_name(class_name: &str) -> bool {
    matches!(
        class_name,
        "animal"
            | "bird"
            | "mammal"
            | "reptile"
            | "amphibian"
            | "fish"
            | "insect"
            | "spider"
            | "crustacean"
            | "mollusk"
            | "worm"
    )
}

/// [`TileTriggerInput`] 形式的切片触发判定。
pub fn choose_tile_grid_for(input: TileTriggerInput<'_>) -> Option<u32> {
    let det_count = input.full_dets.len();
    let max_side = input.img_w.max(input.img_h);
    let grid_n = if det_count >= TILE_UPGRADE_3X3_MIN_BOXES {
        3
    } else {
        2
    };
    match input.mode {
        TileDetectionMode::Off => None,
        TileDetectionMode::Always => Some(grid_n),
        TileDetectionMode::Auto => {
            let only_backdrop_or_empty = input.full_dets.is_empty()
                || input
                    .full_dets
                    .iter()
                    .all(|d| bbox_area(d.bbox) >= BACKDROP_ONLY_AREA_RATIO);
            if only_backdrop_or_empty {
                return (max_side >= TILE_RESCUE_MIN_SIDE).then_some(2);
            }
            let has_animal = input
                .full_dets
                .iter()
                .any(|d| is_animal_class_name(d.class_name));
            let is_trigger_subject = |d: &DetectionResult| {
                !is_foliage_clutter_class_name(d.class_name)
                    && (!has_animal || is_animal_class_name(d.class_name))
            };
            let has_small_box = input
                .full_dets
                .iter()
                .any(|d| is_trigger_subject(d) && bbox_area(d.bbox) < TILE_TRIGGER_SMALL_BOX_AREA);
            let large_img_multi = max_side >= TILE_TRIGGER_LARGE_IMAGE_SIDE
                && det_count >= TILE_TRIGGER_LARGE_IMAGE_MIN_BOXES
                && input.full_dets.iter().any(|d| {
                    is_trigger_subject(d) && bbox_area(d.bbox) < TILE_TRIGGER_MEDIUM_BOX_AREA
                });
            if det_count >= TILE_TRIGGER_MIN_BOXES || has_small_box || large_img_multi {
                Some(grid_n)
            } else {
                None
            }
        }
    }
}

/// 将切片内归一化坐标（0..1）映射回全图归一化坐标并 clamp 到 `[0, 1]`。
pub fn map_tile_bbox_to_full(tile_bbox: BBox, tile_rect: TileRect, img_w: u32, img_h: u32) -> BBox {
    if img_w == 0 || img_h == 0 || tile_rect.w == 0 || tile_rect.h == 0 {
        return BBox::new(0.0, 0.0, 0.0, 0.0);
    }
    let iw = img_w as f32;
    let ih = img_h as f32;
    let tx = tile_rect.x as f32;
    let ty = tile_rect.y as f32;
    let tw = tile_rect.w as f32;
    let th = tile_rect.h as f32;
    let x1 = ((tx + tile_bbox.x1 * tw) / iw).clamp(0.0, 1.0);
    let y1 = ((ty + tile_bbox.y1 * th) / ih).clamp(0.0, 1.0);
    let x2 = ((tx + tile_bbox.x2 * tw) / iw).clamp(0.0, 1.0);
    let y2 = ((ty + tile_bbox.y2 * th) / ih).clamp(0.0, 1.0);
    BBox::new(x1, y1, x2, y2)
}

/// 判断切片内框是否贴到了切片的**内部**切割缝隙（不含原图真正外边界）。
fn touches_inner_tile_seam(tile_bbox: BBox, tile_rect: TileRect, img_w: u32, img_h: u32) -> bool {
    (tile_rect.x > 0 && tile_bbox.x1 <= SEAM_EDGE_EPS)
        || (tile_rect.x + tile_rect.w < img_w && tile_bbox.x2 >= 1.0 - SEAM_EDGE_EPS)
        || (tile_rect.y > 0 && tile_bbox.y1 <= SEAM_EDGE_EPS)
        || (tile_rect.y + tile_rect.h < img_h && tile_bbox.y2 >= 1.0 - SEAM_EDGE_EPS)
}

/// 将切片坐标系下的一批原始候选映射回全图归一化坐标并标记贴缝状态（不做背景过滤与去重）。
pub(crate) fn map_candidates_to_full(
    candidates: Vec<Candidate>,
    tile_rect: TileRect,
    img_w: u32,
    img_h: u32,
) -> Vec<Candidate> {
    candidates
        .into_iter()
        .filter_map(|mut c| {
            let clipped = touches_inner_tile_seam(c.bbox, tile_rect, img_w, img_h);
            let mapped = map_tile_bbox_to_full(c.bbox, tile_rect, img_w, img_h);
            if mapped.x2 <= mapped.x1 || mapped.y2 <= mapped.y1 {
                return None;
            }
            c.bbox = mapped;
            c.clipped_at_seam = clipped;
            Some(c)
        })
        .collect()
}

/// 对整图运行多检测器融合检测：按 `(input_size, pad_value)` 懒缓存共享 LetterBox 张量，
/// 相同尺寸检测器零重复缩放；不同尺寸检测器自动各自生成对应张量。
pub(crate) fn run_detectors_for_image(
    detectors: &mut [Box<dyn Detector>],
    img: &DynamicImage,
    score_floor: f32,
) -> Result<Vec<Candidate>, RecognizeError> {
    let mut cache: Vec<(u32, u32, Vec<f32>, LetterBoxMeta)> = Vec::new();
    let mut candidates = Vec::new();
    let mut any_ok = false;
    let mut first_err: Option<RecognizeError> = None;

    for det in detectors.iter_mut() {
        let input_size = det.caps().input_size.max(32);
        let pad_val = det.pad_value();
        let pad_bits = pad_val.to_bits();
        let cache_idx = if let Some(idx) = cache
            .iter()
            .position(|(sz, pb, _, _)| *sz == input_size && *pb == pad_bits)
        {
            idx
        } else {
            let (tensor, meta) = prepare_letterbox_input_size(img, input_size, pad_val);
            cache.push((input_size, pad_bits, tensor, meta));
            cache.len() - 1
        };
        let (_, _, ref tensor, meta) = cache[cache_idx];
        let plugin_id = det.caps().plugin_id.clone();
        match det.detect_letterbox(tensor, meta, score_floor) {
            Ok(cands) => {
                any_ok = true;
                candidates.extend(cands);
            }
            Err(e) => {
                tracing::warn!("[识别] 检测器 {plugin_id} 推理异常: {e}");
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    if !any_ok && let Some(err) = first_err {
        return Err(err);
    }
    Ok(candidates)
}

/// 对单个切片运行多检测器融合检测（按 `(input_size, pad_value)` 懒缓存共享切片 LetterBox 张量）
/// 并映射回全图归一化候选。
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_detectors_tile_for_image(
    detectors: &mut [Box<dyn Detector>],
    only_bird_specialist: bool,
    img: &DynamicImage,
    tile_rect: TileRect,
    img_w: u32,
    img_h: u32,
    score_floor: f32,
) -> Result<Vec<Candidate>, RecognizeError> {
    let has_bird_specialist = detectors.iter().any(|d| d.is_bird_specialist_detector());
    let mut cache: Vec<(u32, u32, Vec<f32>, LetterBoxMeta)> = Vec::new();
    let mut raw = Vec::new();
    let mut any_ok = false;
    let mut first_err: Option<RecognizeError> = None;

    for det in detectors.iter_mut() {
        if only_bird_specialist && has_bird_specialist && !det.is_bird_specialist_detector() {
            continue;
        }
        let input_size = det.caps().input_size.max(32);
        let pad_val = det.pad_value();
        let pad_bits = pad_val.to_bits();
        let cache_idx = if let Some(idx) = cache
            .iter()
            .position(|(sz, pb, _, _)| *sz == input_size && *pb == pad_bits)
        {
            idx
        } else {
            let (tensor, meta) =
                prepare_tile_letterbox_input_size(img, tile_rect, input_size, pad_val);
            cache.push((input_size, pad_bits, tensor, meta));
            cache.len() - 1
        };
        let (_, _, ref tensor, meta) = cache[cache_idx];
        let plugin_id = det.caps().plugin_id.clone();
        match det.detect_letterbox(tensor, meta, score_floor) {
            Ok(cands) => {
                any_ok = true;
                raw.extend(cands);
            }
            Err(e) => {
                tracing::warn!("[识别] 检测器 {plugin_id} 切片推理异常: {e}");
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    if !any_ok && let Some(err) = first_err {
        return Err(err);
    }
    Ok(map_candidates_to_full(raw, tile_rect, img_w, img_h))
}

fn map_rescue_candidates_to_full(
    candidates: Vec<RescueCandidate>,
    tile_rect: TileRect,
    img_w: u32,
    img_h: u32,
) -> Vec<RescueCandidate> {
    candidates
        .into_iter()
        .filter_map(|mut c| {
            let clipped = touches_inner_tile_seam(c.bbox, tile_rect, img_w, img_h);
            let mapped = map_tile_bbox_to_full(c.bbox, tile_rect, img_w, img_h);
            if mapped.x2 <= mapped.x1 || mapped.y2 <= mapped.y1 {
                return None;
            }
            c.bbox = mapped;
            c.clipped_at_seam = clipped;
            Some(c)
        })
        .collect()
}

/// 复用同一张已解码图像执行高分辨率、低置信度二次补救检测：
/// - 若检测器声明支持高分辨率输入（`rescue_input_size().is_some()`），直接以高分辨率 LetterBox 推理；
/// - 否则在源图长边 `>= 640px` 时以 2×2 重叠切片等效放大扫描，小于 640px 时直接低阈值重扫整图。
pub(crate) fn run_rescue_detectors_for_image(
    detectors: &mut [Box<dyn Detector>],
    img: &DynamicImage,
    config: &RescueScanConfig,
) -> Result<Vec<RescueCandidate>, RecognizeError> {
    if detectors.is_empty() || !config.enabled {
        return Ok(Vec::new());
    }
    let score_floor = if config.rescue_score_floor.is_finite() {
        config.rescue_score_floor.clamp(0.01, 0.99)
    } else {
        DEFAULT_RESCUE_SCORE_FLOOR
    };
    let (img_w, img_h) = img.dimensions();
    let tiles = if img_w.max(img_h) >= TILE_RESCUE_MIN_SIDE {
        generate_tile_grid(img_w, img_h, 2, DEFAULT_TILE_OVERLAP)
    } else {
        Vec::new()
    };

    let mut full_cache: Vec<(u32, u32, Vec<f32>, LetterBoxMeta)> = Vec::new();
    let mut tile_cache: Vec<(usize, u32, u32, Vec<f32>, LetterBoxMeta)> = Vec::new();
    let mut all = Vec::new();
    let mut any_ok = false;
    let mut first_err: Option<RecognizeError> = None;

    for det in detectors.iter_mut() {
        let base_size = det.caps().input_size.max(32);
        let pad_val = det.pad_value();
        let pad_bits = pad_val.to_bits();
        let plugin_id = det.caps().plugin_id.clone();

        if let Some(det_hi_res) = det.rescue_input_size() {
            let target_size = config
                .rescue_input_size
                .max(base_size)
                .min(det_hi_res.max(base_size))
                .max(32);
            let cache_idx = if let Some(idx) = full_cache
                .iter()
                .position(|(sz, pb, _, _)| *sz == target_size && *pb == pad_bits)
            {
                idx
            } else {
                let (tensor, meta) = prepare_letterbox_input_size(img, target_size, pad_val);
                full_cache.push((target_size, pad_bits, tensor, meta));
                full_cache.len() - 1
            };
            let (_, _, ref tensor, meta) = full_cache[cache_idx];
            match det.detect_rescue_letterbox(
                tensor,
                meta,
                score_floor,
                config.include_weak_aerial_candidates,
            ) {
                Ok(cands) => {
                    any_ok = true;
                    all.extend(cands);
                }
                Err(e) => {
                    tracing::warn!("[识别] 检测器 {plugin_id} 高分补救推理异常: {e}");
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        } else if !tiles.is_empty() {
            for (tile_idx, &tile) in tiles.iter().enumerate() {
                let cache_idx = if let Some(idx) =
                    tile_cache.iter().position(|(ti, sz, pb, _, _)| {
                        *ti == tile_idx && *sz == base_size && *pb == pad_bits
                    }) {
                    idx
                } else {
                    let (tensor, meta) =
                        prepare_tile_letterbox_input_size(img, tile, base_size, pad_val);
                    tile_cache.push((tile_idx, base_size, pad_bits, tensor, meta));
                    tile_cache.len() - 1
                };
                let (_, _, _, ref tensor, meta) = tile_cache[cache_idx];
                match det.detect_rescue_letterbox(
                    tensor,
                    meta,
                    score_floor,
                    config.include_weak_aerial_candidates,
                ) {
                    Ok(cands) => {
                        any_ok = true;
                        all.extend(map_rescue_candidates_to_full(cands, tile, img_w, img_h));
                    }
                    Err(e) => {
                        tracing::warn!(
                            "[识别] 检测器 {plugin_id} 切片补救推理异常 (tile={tile_idx}): {e}"
                        );
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
        } else {
            let cache_idx = if let Some(idx) = full_cache
                .iter()
                .position(|(sz, pb, _, _)| *sz == base_size && *pb == pad_bits)
            {
                idx
            } else {
                let (tensor, meta) = prepare_letterbox_input_size(img, base_size, pad_val);
                full_cache.push((base_size, pad_bits, tensor, meta));
                full_cache.len() - 1
            };
            let (_, _, ref tensor, meta) = full_cache[cache_idx];
            match det.detect_rescue_letterbox(
                tensor,
                meta,
                score_floor,
                config.include_weak_aerial_candidates,
            ) {
                Ok(cands) => {
                    any_ok = true;
                    all.extend(cands);
                }
                Err(e) => {
                    tracing::warn!("[识别] 检测器 {plugin_id} 低阈值补救推理异常: {e}");
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
    }

    if !any_ok && let Some(err) = first_err {
        return Err(err);
    }
    Ok(all)
}

/// 筛选、合并并去重二次补救扫描产出的候选框（纯函数）。
///
/// - `include_weak_aerial_candidates == false` 时剔除 `kite` / `airplane` 等弱候选；
/// - 剔除占画面 `>= 90%` 的近满幅背景框（除非全图仅有该候选）；
/// - 相同位置优先保留未贴缝且明确为 `Bird` 的候选，避免 `kite`/`airplane` 顶掉真实鸟框。
pub fn pick_rescue_candidates(
    candidates: &[RescueCandidate],
    config: &RescueScanConfig,
    max_candidates: usize,
) -> Vec<RescueCandidate> {
    if max_candidates == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let filtered: Vec<&RescueCandidate> = candidates
        .iter()
        .filter(|c| {
            c.score.is_finite()
                && bbox_area(c.bbox) > 0.0
                && (config.include_weak_aerial_candidates || c.kind.is_bird())
        })
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }

    let non_full: Vec<&RescueCandidate> = filtered
        .iter()
        .copied()
        .filter(|c| bbox_area(c.bbox) < BACKGROUND_AREA_RATIO)
        .collect();
    let mut pool = if !non_full.is_empty() {
        non_full
    } else {
        filtered
    };

    pool.sort_by(|a, b| {
        a.clipped_at_seam
            .cmp(&b.clipped_at_seam)
            .then_with(|| b.kind.is_bird().cmp(&a.kind.is_bird()))
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal))
    });

    let mut kept: Vec<&RescueCandidate> = Vec::new();
    for c in pool {
        let area_c = bbox_area(c.bbox);
        let is_dup = kept.iter().any(|k| {
            if iou(&k.bbox, &c.bbox) >= DUP_IOU_THRESHOLD {
                return true;
            }
            let area_k = bbox_area(k.bbox);
            if c.clipped_at_seam
                && area_c < area_k
                && ioa_smaller(&k.bbox, &c.bbox) >= SEAM_CONTAINMENT_IOA
            {
                return true;
            }
            area_c < area_k * 0.65 && ioa_smaller(&k.bbox, &c.bbox) >= STRICT_CONTAINMENT_IOA
        });
        if !is_dup {
            kept.push(c);
        }
    }

    kept.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.kind.is_bird().cmp(&a.kind.is_bird()))
            .then_with(|| a.clipped_at_seam.cmp(&b.clipped_at_seam))
    });
    kept.truncate(max_candidates);
    kept.into_iter().cloned().collect()
}

/// 是否为容易把整幅生境框进去的大面积植被背景类（`plant` / `tree` / `grass`）。
fn is_habitat_backdrop_class(class_id: usize) -> bool {
    matches!(
        CLASS_NAMES.get(class_id).copied(),
        Some("plant" | "tree" | "grass")
    )
}

/// 判断 `c` 是否为 OpenImages `IsGroupOf` 群体大框（包住 ≥ 2 个未贴缝、互不重叠的更小同类独立个体框）。
///
/// 仅计入 `!other.clipped_at_seam` 的完整个体框，避免跨切片缝隙的一只大鸟被左右两半截断框误判成群体框。
fn is_group_box_wrapping_individuals(c: &Candidate, non_full: &[&Candidate]) -> bool {
    let area_c = bbox_area(c.bbox);
    if area_c <= 0.0 {
        return false;
    }
    let children: Vec<&Candidate> = non_full
        .iter()
        .copied()
        .filter(|other| {
            if std::ptr::eq(*other, c) || other.clipped_at_seam {
                return false;
            }
            let class_matches = other.class_id == c.class_id
                || (c.class_id == CLASS_ID_ANIMAL
                    && (CLASS_ID_BIRD..=CLASS_ID_WORM).contains(&other.class_id));
            if !class_matches {
                return false;
            }
            let area_o = bbox_area(other.bbox);
            area_o > 0.0
                && area_o < area_c * GROUP_BOX_CHILD_MAX_RATIO
                && ioa_smaller(&c.bbox, &other.bbox) >= GROUP_BOX_CHILD_CONTAINMENT_IOA
        })
        .collect();
    if children.len() < 2 {
        return false;
    }
    for i in 0..children.len() {
        for j in (i + 1)..children.len() {
            if iou(&children[i].bbox, &children[j].bbox) < GROUP_BOX_CHILD_MAX_PAIR_IOU {
                return true;
            }
        }
    }
    false
}

/// 候选 → 检测阶段候选列表（纯函数，默认宽松上限 [`MAX_CANDIDATES`] = 24）。
#[cfg(test)]
pub(crate) fn pick_subjects(candidates: &[Candidate]) -> Vec<DetectionResult> {
    pick_subjects_with_limit(candidates, MAX_CANDIDATES)
}

/// 候选 → 检测阶段候选列表（纯函数，支持指定候选上限，例如切片路径 [`TILED_MAX_CANDIDATES`]）。
pub(crate) fn pick_subjects_with_limit(
    candidates: &[Candidate],
    max_candidates: usize,
) -> Vec<DetectionResult> {
    if max_candidates == 0 || candidates.is_empty() {
        return Vec::new();
    }
    let to_result = |c: &Candidate| DetectionResult {
        bbox: c.bbox,
        raw_score: c.score,
        class_name: CLASS_NAMES.get(c.class_id).copied().unwrap_or("unknown"),
    };
    let non_full: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| bbox_area(c.bbox) < BACKGROUND_AREA_RATIO)
        .collect();
    let subjects: Vec<&Candidate> = non_full
        .iter()
        .copied()
        .filter(|c| {
            let area_c = bbox_area(c.bbox);
            if is_habitat_backdrop_class(c.class_id)
                && area_c >= HABITAT_BACKDROP_MIN_AREA
                && non_full.iter().any(|other| {
                    let area_o = bbox_area(other.bbox);
                    area_o < 0.40
                        && area_o < area_c * 0.5
                        && ioa_smaller(&c.bbox, &other.bbox) >= 0.70
                })
            {
                return false;
            }
            if is_group_box_wrapping_individuals(c, &non_full) {
                return false;
            }
            true
        })
        .collect();
    let mut pool = if !subjects.is_empty() {
        subjects
    } else if !non_full.is_empty() {
        non_full
    } else {
        candidates.iter().collect::<Vec<_>>()
    };
    pool.sort_by(|a, b| {
        a.clipped_at_seam
            .cmp(&b.clipped_at_seam)
            .then_with(|| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal))
    });

    let mut kept: Vec<&Candidate> = Vec::new();
    for c in pool {
        let area_c = bbox_area(c.bbox);
        let is_dup = kept.iter().any(|k| {
            if k.class_id != c.class_id {
                return false;
            }
            if iou(&k.bbox, &c.bbox) >= DUP_IOU_THRESHOLD {
                return true;
            }
            let area_k = bbox_area(k.bbox);
            if c.clipped_at_seam
                && area_c < area_k
                && ioa_smaller(&k.bbox, &c.bbox) >= SEAM_CONTAINMENT_IOA
            {
                return true;
            }
            area_c < area_k * 0.65 && ioa_smaller(&k.bbox, &c.bbox) >= STRICT_CONTAINMENT_IOA
        });
        if is_dup {
            continue;
        }
        kept.push(c);
    }

    kept.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.clipped_at_seam.cmp(&b.clipped_at_seam))
    });
    kept.truncate(max_candidates);
    kept.into_iter().map(to_result).collect()
}

/// 交叉验证：检测器声称的**粗类群**与分类器认出的**细类群**是否自洽。
pub fn class_is_consistent(det_class: &str, ranks: &[String]) -> bool {
    if ranks.iter().all(|s| s.is_empty()) {
        return true;
    }
    let get = |i: usize| ranks.get(i).map_or("", String::as_str);
    let (kingdom, phylum, class) = (get(0), get(1), get(2));
    match det_class {
        "animal" => kingdom == "Animalia",
        "bird" => class == "Aves",
        "mammal" => class == "Mammalia",
        "reptile" => matches!(
            class,
            "Reptilia" | "Squamata" | "Testudines" | "Crocodylia" | "Rhynchocephalia"
        ),
        "amphibian" => class == "Amphibia",
        "fish" => matches!(
            class,
            "Actinopterygii"
                | "Chondrichthyes"
                | "Sarcopterygii"
                | "Myxini"
                | "Petromyzontida"
                | "Cephalaspidomorphi"
        ),
        "insect" => class == "Insecta",
        "spider" => class == "Arachnida",
        "crustacean" => matches!(
            class,
            "Malacostraca" | "Branchiopoda" | "Maxillopoda" | "Ostracoda" | "Remipedia"
        ),
        "mollusk" => phylum == "Mollusca",
        "worm" => matches!(
            phylum,
            "" | "Annelida" | "Platyhelminthes" | "Nematoda" | "Sipuncula" | "Echiura"
        ),
        "plant" | "flower" | "tree" | "leaf" | "fruit" | "grass" => {
            matches!(kingdom, "Plantae" | "Archaeplastida")
        }
        "mushroom" | "lichen" => kingdom == "Fungi",
        _ => true,
    }
}

/// 单个归一化框的面积（0..1）。
#[inline]
pub(crate) fn bbox_area(b: BBox) -> f32 {
    (b.x2 - b.x1).max(0.0) * (b.y2 - b.y1).max(0.0)
}

/// 两个归一化框的交集面积。
#[inline]
fn bbox_intersection(a: &BBox, b: &BBox) -> f32 {
    let ix = (a.x2.min(b.x2) - a.x1.max(b.x1)).max(0.0);
    let iy = (a.y2.min(b.y2) - a.y1.max(b.y1)).max(0.0);
    ix * iy
}

/// 两个归一化框的 IoU（0..1）。
pub fn iou(a: &BBox, b: &BBox) -> f32 {
    let inter = bbox_intersection(a, b);
    let area_a = bbox_area(*a);
    let area_b = bbox_area(*b);
    inter / (area_a + area_b - inter).max(f32::MIN_POSITIVE)
}

/// 交集占较小框面积的比例（IoMin / 包含度，0..1），用于识别被大框包住的切片半框或局部碎片。
pub(crate) fn ioa_smaller(a: &BBox, b: &BBox) -> f32 {
    let inter = bbox_intersection(a, b);
    let min_area = bbox_area(*a).min(bbox_area(*b));
    inter / min_area.max(f32::MIN_POSITIVE)
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc as StdArc, Mutex as StdMutex};

    fn ranks(kingdom: &str, phylum: &str, class: &str) -> Vec<String> {
        [kingdom, phylum, class, "", "", "", ""]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn test_class_is_consistent_accepts_matching_kinds() {
        let bird = ranks("Animalia", "Chordata", "Aves");
        assert!(class_is_consistent("bird", &bird));
        assert!(class_is_consistent("animal", &bird));
        let plant = ranks("Plantae", "Tracheophyta", "Magnoliopsida");
        assert!(class_is_consistent("flower", &plant));
        assert!(class_is_consistent("tree", &plant));
        let mushroom = ranks("Fungi", "Basidiomycota", "Agaricomycetes");
        assert!(class_is_consistent("mushroom", &mushroom));
        assert!(class_is_consistent("lichen", &mushroom));
    }

    #[test]
    fn test_class_is_consistent_rejects_mismatched_kinds() {
        let plant = ranks("Plantae", "Tracheophyta", "Magnoliopsida");
        assert!(!class_is_consistent("bird", &plant));
        assert!(!class_is_consistent("mammal", &plant));
        let bird = ranks("Animalia", "Chordata", "Aves");
        assert!(!class_is_consistent("flower", &bird));
        assert!(!class_is_consistent("insect", &bird));
    }

    #[test]
    fn test_class_is_consistent_passes_unknown_and_missing_ranks() {
        assert!(class_is_consistent("unknown", &ranks("Plantae", "", "")));
        assert!(class_is_consistent("worm", &ranks("", "", "")));
        assert!(class_is_consistent("animal", &[]));
        assert!(class_is_consistent("bird", &[]));
    }

    fn cand(bbox: BBox, score: f32, class_id: usize) -> Candidate {
        Candidate {
            bbox,
            score,
            class_id,
            clipped_at_seam: false,
        }
    }

    #[test]
    fn test_letterbox_compute_and_unmap_roundtrip() {
        let (nw, nh, px, py, meta) = LetterBoxMeta::compute(1200, 800);
        assert_eq!(nw, 640);
        assert_eq!(nh, 427);
        assert_eq!(px, 0);
        assert_eq!(py, 106);
        let full = meta
            .unmap_box(px as f32, py as f32, (px + nw) as f32, (py + nh) as f32)
            .unwrap();
        assert!((full.x1 - 0.0).abs() < 1e-6);
        assert!((full.y1 - 0.0).abs() < 1e-6);
        assert!((full.x2 - 1.0).abs() < 1e-6);
        assert!((full.y2 - 1.0).abs() < 1e-6);
        assert!(meta.unmap_box(10.0, 0.0, 100.0, 50.0).is_none());

        let (nw, nh, px, py, meta) = LetterBoxMeta::compute(400, 800);
        assert_eq!((nw, nh, px, py), (320, 640, 160, 0));
        let mid = meta.unmap_box(240.0, 160.0, 400.0, 480.0).unwrap();
        assert!((mid.x1 - 0.25).abs() < 1e-6);
        assert!((mid.x2 - 0.75).abs() < 1e-6);
        assert!((mid.y1 - 0.25).abs() < 1e-6);
        assert!((mid.y2 - 0.75).abs() < 1e-6);
    }

    #[test]
    fn test_prepare_letterbox_input_fills_114_padding_and_centered_pixels() {
        let img = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            200,
            100,
            image::Rgb([255, 0, 128]),
        ));
        let (buf, meta) = prepare_letterbox_input(&img);
        assert_eq!(buf.len(), 3 * 640 * 640);
        assert_eq!(
            (meta.pad_x, meta.pad_y, meta.scaled_w, meta.scaled_h),
            (0.0, 160.0, 640.0, 320.0)
        );
        let plane = 640 * 640;
        let pad_idx = 10 * 640 + 10;
        assert!((buf[pad_idx] - LETTERBOX_PAD_VAL).abs() < 1e-6);
        assert!((buf[plane + pad_idx] - LETTERBOX_PAD_VAL).abs() < 1e-6);
        assert!((buf[2 * plane + pad_idx] - LETTERBOX_PAD_VAL).abs() < 1e-6);
        let mid_idx = 320 * 640 + 320;
        assert!((buf[mid_idx] - 1.0).abs() < 1e-4);
        assert!((buf[plane + mid_idx] - 0.0).abs() < 1e-4);
        assert!((buf[2 * plane + mid_idx] - 128.0 / 255.0).abs() < 1e-2);
    }

    #[test]
    fn test_run_detectors_for_image_caches_and_shares_tensors_by_input_size() {
        struct RecordingDetector {
            caps: DetectorCaps,
            seen_lens: StdArc<StdMutex<Vec<usize>>>,
        }
        impl Detector for RecordingDetector {
            fn caps(&self) -> &DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                tensor: &[f32],
                _meta: LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<Candidate>, RecognizeError> {
                self.seen_lens.lock().unwrap().push(tensor.len());
                Ok(vec![])
            }
        }

        let lens = StdArc::new(StdMutex::new(Vec::new()));
        let mut detectors: Vec<Box<dyn Detector>> = vec![
            Box::new(RecordingDetector {
                caps: DetectorCaps {
                    plugin_id: "det.640.a".into(),
                    input_size: 640,
                    provided_classes: Arc::from(["bird".into()]),
                    standalone_min_score: 0.25,
                },
                seen_lens: lens.clone(),
            }),
            Box::new(RecordingDetector {
                caps: DetectorCaps {
                    plugin_id: "det.640.b".into(),
                    input_size: 640,
                    provided_classes: Arc::from(["flower".into()]),
                    standalone_min_score: 0.25,
                },
                seen_lens: lens.clone(),
            }),
            Box::new(RecordingDetector {
                caps: DetectorCaps {
                    plugin_id: "det.1280".into(),
                    input_size: 1280,
                    provided_classes: Arc::from(["bird".into()]),
                    standalone_min_score: 0.25,
                },
                seen_lens: lens.clone(),
            }),
        ];
        let img = DynamicImage::ImageRgb8(image::RgbImage::new(800, 600));
        run_detectors_for_image(&mut detectors, &img, 0.25).unwrap();
        let recorded = lens.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![3 * 640 * 640, 3 * 640 * 640, 3 * 1280 * 1280]
        );
    }

    #[test]
    fn test_pick_subjects_drops_oiv7_group_box_wrapping_multiple_birds() {
        let group = cand(BBox::new(0.10, 0.20, 0.70, 0.60), 0.55, CLASS_ID_BIRD);
        let b1 = cand(BBox::new(0.12, 0.25, 0.22, 0.35), 0.80, CLASS_ID_BIRD);
        let b2 = cand(BBox::new(0.32, 0.30, 0.42, 0.42), 0.40, CLASS_ID_BIRD);
        let b3 = cand(BBox::new(0.55, 0.35, 0.66, 0.48), 0.35, CLASS_ID_BIRD);
        let out = pick_subjects(&[group, b1, b2, b3]);
        assert_eq!(out.len(), 3, "群体大框应被剔除，3 只独立麻雀应全部保留");
        assert!(out.iter().all(|d| bbox_area(d.bbox) < 0.05));

        let single_bird = cand(BBox::new(0.20, 0.20, 0.60, 0.70), 0.85, CLASS_ID_BIRD);
        let single_head = cand(BBox::new(0.25, 0.22, 0.38, 0.36), 0.50, CLASS_ID_BIRD);
        let out_single = pick_subjects(&[single_bird, single_head]);
        assert_eq!(out_single.len(), 1, "单只鸟加一个局部框应合并保留整鸟");
        assert!((out_single[0].raw_score - 0.85).abs() < 1e-6);
    }

    #[test]
    fn test_pick_subjects_drops_full_frame_background() {
        let cands = vec![
            cand(BBox::new(0.307, 0.377, 0.606, 0.886), 0.681, 1),
            cand(BBox::new(0.0, 0.001, 0.994, 1.0), 0.617, 13),
        ];
        let out = pick_subjects(&cands);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].class_name, "bird");
        assert!((out[0].raw_score - 0.681).abs() < 1e-6);
    }

    #[test]
    fn test_pick_subjects_drops_habitat_backdrop_containing_bird() {
        let cands = vec![
            cand(BBox::new(0.0, 0.0, 1.0, 0.75), 0.571, 16),
            cand(BBox::new(0.42, 0.16, 0.57, 0.29), 0.454, 1),
        ];
        let out = pick_subjects(&cands);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].class_name, "bird");

        let pure_tree = vec![cand(BBox::new(0.0, 0.0, 1.0, 0.75), 0.60, 13)];
        let out_tree = pick_subjects(&pure_tree);
        assert_eq!(out_tree.len(), 1);
        assert_eq!(out_tree[0].class_name, "tree");
    }

    #[test]
    fn test_pick_subjects_keeps_full_frame_when_only_candidate() {
        let cands = vec![cand(BBox::new(0.005, 0.002, 0.999, 0.998), 0.273, 13)];
        let out = pick_subjects(&cands);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].class_name, "tree");
    }

    #[test]
    fn test_pick_subjects_multi_sorted_by_score() {
        let cands = vec![
            cand(BBox::new(0.1, 0.1, 0.3, 0.3), 0.5, 1),
            cand(BBox::new(0.6, 0.6, 0.9, 0.9), 0.7, 12),
            cand(BBox::new(0.05, 0.6, 0.2, 0.85), 0.4, 6),
        ];
        let out = pick_subjects(&cands);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].class_name, "flower");
        assert_eq!(out[1].class_name, "bird");
        assert_eq!(out[2].class_name, "insect");
    }

    #[test]
    fn test_pick_subjects_dedup_same_class_only() {
        let same_class = vec![
            cand(BBox::new(0.1, 0.1, 0.4, 0.4), 0.9, 1),
            cand(BBox::new(0.12, 0.12, 0.42, 0.42), 0.8, 1),
        ];
        let out = pick_subjects(&same_class);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].raw_score, 0.9);

        let cross_class = vec![
            cand(BBox::new(0.1, 0.1, 0.4, 0.4), 0.72, 1),
            cand(BBox::new(0.11, 0.11, 0.41, 0.41), 0.65, 12),
        ];
        let out = pick_subjects(&cross_class);
        assert_eq!(out.len(), 2, "跨类重叠框在检测阶段不应提前去重");
        assert_eq!(out[0].class_name, "bird");
        assert_eq!(out[1].class_name, "flower");
    }

    #[test]
    fn test_pick_subjects_suppresses_seam_clipped_fragment_even_with_higher_score() {
        let full_bird = Candidate {
            bbox: BBox::new(0.40, 0.50, 0.52, 0.60),
            score: 0.75,
            class_id: CLASS_ID_BIRD,
            clipped_at_seam: false,
        };
        let seam_head = Candidate {
            bbox: BBox::new(0.47, 0.51, 0.515, 0.58),
            score: 0.80,
            class_id: CLASS_ID_BIRD,
            clipped_at_seam: true,
        };
        let neighbor_bird = Candidate {
            bbox: BBox::new(0.51, 0.51, 0.62, 0.61),
            score: 0.70,
            class_id: CLASS_ID_BIRD,
            clipped_at_seam: false,
        };
        let out = pick_subjects(&[full_bird, seam_head, neighbor_bird]);
        assert_eq!(out.len(), 2, "贴缝半框应被剔除，邻近独立麻雀必须保留");
        assert!((out[0].bbox.x1 - 0.40).abs() < 1e-6);
        assert!((out[1].bbox.x1 - 0.51).abs() < 1e-6);
    }

    #[test]
    fn test_pick_subjects_unclipped_full_bird_beats_higher_score_seam_halves() {
        let full_goose = Candidate {
            bbox: BBox::new(0.39, 0.58, 0.63, 0.76),
            score: 0.89,
            class_id: CLASS_ID_BIRD,
            clipped_at_seam: false,
        };
        let right_half = Candidate {
            bbox: BBox::new(0.46, 0.58, 0.63, 0.76),
            score: 0.91,
            class_id: CLASS_ID_BIRD,
            clipped_at_seam: true,
        };
        let left_half = Candidate {
            bbox: BBox::new(0.39, 0.63, 0.54, 0.75),
            score: 0.79,
            class_id: CLASS_ID_BIRD,
            clipped_at_seam: true,
        };
        let out = pick_subjects(&[right_half, full_goose, left_half]);
        assert_eq!(
            out.len(),
            1,
            "跨缝一只灰雁应合并为单个完整主体，不能裂成两半"
        );
        assert!((out[0].bbox.x1 - 0.39).abs() < 1e-6);
        assert!((out[0].bbox.x2 - 0.63).abs() < 1e-6);
    }

    #[test]
    fn test_pick_subjects_caps_at_max_candidates_and_empty() {
        let mut cands = Vec::new();
        for i in 0..30u32 {
            let x = (i % 6) as f32 * 0.16 + 0.01;
            let y = (i / 6) as f32 * 0.18 + 0.01;
            cands.push(cand(
                BBox::new(x, y, x + 0.1, y + 0.1),
                0.95 - i as f32 * 0.01,
                1,
            ));
        }
        let out = pick_subjects(&cands);
        assert_eq!(out.len(), MAX_CANDIDATES);
        assert!(pick_subjects(&[]).is_empty());
    }

    fn det_box(x1: f32, y1: f32, x2: f32, y2: f32, score: f32) -> DetectionResult {
        DetectionResult {
            bbox: BBox::new(x1, y1, x2, y2),
            raw_score: score,
            class_name: "bird",
        }
    }

    #[test]
    fn test_generate_tile_grid_2x2_and_3x3_coverage_and_overlap() {
        for grid_n in [2u32, 3u32] {
            let (w, h) = (2048u32, 1365u32);
            let tiles = generate_tile_grid(w, h, grid_n, DEFAULT_TILE_OVERLAP);
            assert_eq!(tiles.len(), (grid_n * grid_n) as usize);

            for t in &tiles {
                assert!(t.w > 0 && t.h > 0);
                assert!(t.x + t.w <= w, "x+w 越界: {t:?}");
                assert!(t.y + t.h <= h, "y+h 越界: {t:?}");
            }

            let n = grid_n as usize;
            assert_eq!(tiles[0].x, 0);
            assert_eq!(tiles[0].y, 0);
            assert_eq!(tiles[n - 1].x + tiles[n - 1].w, w);
            assert_eq!(tiles[n * (n - 1)].y + tiles[n * (n - 1)].h, h);

            for col in 0..(n - 1) {
                let left = tiles[col];
                let right = tiles[col + 1];
                assert!(right.x < left.x + left.w, "水平相邻切片必须重叠");
                let ov_ratio = (left.x + left.w - right.x) as f32 / left.w as f32;
                assert!(
                    (ov_ratio - DEFAULT_TILE_OVERLAP).abs() < 0.02,
                    "水平重叠率偏离 15%: {ov_ratio}"
                );
            }
            for r_idx in 0..(n - 1) {
                let top = tiles[r_idx * n];
                let bottom = tiles[(r_idx + 1) * n];
                assert!(bottom.y < top.y + top.h, "垂直相邻切片必须重叠");
                let ov_ratio = (top.y + top.h - bottom.y) as f32 / top.h as f32;
                assert!(
                    (ov_ratio - DEFAULT_TILE_OVERLAP).abs() < 0.02,
                    "垂直重叠率偏离 15%: {ov_ratio}"
                );
            }
        }
    }

    #[test]
    fn test_generate_tile_grid_small_and_degenerate_images() {
        assert!(generate_tile_grid(0, 100, 2, 0.15).is_empty());
        assert!(generate_tile_grid(100, 0, 2, 0.15).is_empty());
        assert_eq!(
            generate_tile_grid(100, 80, 1, 0.15),
            vec![TileRect {
                x: 0,
                y: 0,
                w: 100,
                h: 80
            }]
        );

        for (w, h) in [(5u32, 3u32), (2, 2), (1, 1)] {
            let tiles = generate_tile_grid(w, h, 3, 0.15);
            assert_eq!(tiles.len(), 9);
            for t in &tiles {
                assert!(t.w >= 1 && t.h >= 1);
                assert!(
                    t.x + t.w <= w && t.y + t.h <= h,
                    "小图切片越界: {t:?} in {w}x{h}"
                );
            }
            for py in 0..h {
                for px in 0..w {
                    assert!(
                        tiles
                            .iter()
                            .any(|t| px >= t.x && px < t.x + t.w && py >= t.y && py < t.y + t.h),
                        "像素 ({px},{py}) 未被任何切片覆盖"
                    );
                }
            }
        }
    }

    #[test]
    fn test_map_tile_bbox_to_full_roundtrip_and_clamp() {
        let (img_w, img_h) = (2000u32, 1000u32);
        let tile = TileRect {
            x: 800,
            y: 400,
            w: 1200,
            h: 600,
        };
        let tile_box = BBox::new(0.25, 0.25, 0.50, 0.50);
        let full = map_tile_bbox_to_full(tile_box, tile, img_w, img_h);
        assert!((full.x1 - 0.55).abs() < 1e-6);
        assert!((full.y1 - 0.55).abs() < 1e-6);
        assert!((full.x2 - 0.70).abs() < 1e-6);
        assert!((full.y2 - 0.70).abs() < 1e-6);

        let full_tile = map_tile_bbox_to_full(BBox::new(0.0, 0.0, 1.0, 1.0), tile, img_w, img_h);
        assert!((full_tile.x1 - 0.40).abs() < 1e-6);
        assert!((full_tile.y1 - 0.40).abs() < 1e-6);
        assert!((full_tile.x2 - 1.0).abs() < 1e-6);
        assert!((full_tile.y2 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn test_cross_tile_dedup_keeps_higher_score_and_respects_tiled_limit() {
        let (img_w, img_h) = (2000u32, 1000u32);
        let tiles = generate_tile_grid(img_w, img_h, 2, DEFAULT_TILE_OVERLAP);
        let left_tile = tiles[0];
        let right_tile = tiles[1];

        // 同一只鸟跨左右切片缝隙：两片分别给出局部框（切片内归一化坐标）
        let to_tile_norm = |px: f32, origin: u32, len: u32| (px - origin as f32) / len as f32;
        let left_tile_box = BBox::new(
            to_tile_norm(960.0, left_tile.x, left_tile.w),
            to_tile_norm(200.0, left_tile.y, left_tile.h),
            to_tile_norm(1060.0, left_tile.x, left_tile.w),
            to_tile_norm(300.0, left_tile.y, left_tile.h),
        );
        let right_tile_box = BBox::new(
            to_tile_norm(962.0, right_tile.x, right_tile.w),
            to_tile_norm(202.0, right_tile.y, right_tile.h),
            to_tile_norm(1062.0, right_tile.x, right_tile.w),
            to_tile_norm(302.0, right_tile.y, right_tile.h),
        );

        let mut all = map_candidates_to_full(
            vec![Candidate {
                bbox: left_tile_box,
                score: 0.72,
                class_id: CLASS_ID_BIRD,
                clipped_at_seam: false,
            }],
            left_tile,
            img_w,
            img_h,
        );
        all.extend(map_candidates_to_full(
            vec![Candidate {
                bbox: right_tile_box,
                score: 0.89,
                class_id: CLASS_ID_BIRD,
                clipped_at_seam: false,
            }],
            right_tile,
            img_w,
            img_h,
        ));
        let picked = pick_subjects_with_limit(&all, TILED_MAX_CANDIDATES);
        assert_eq!(picked.len(), 1, "跨片重叠区同一只鸟应合并为 1 个框");
        assert!(
            (picked[0].raw_score - 0.89).abs() < 1e-6,
            "去重应保留高分框"
        );

        let mut many = Vec::new();
        for i in 0..50u32 {
            let x = (i % 10) as f32 * 0.095 + 0.01;
            let y = (i / 10) as f32 * 0.18 + 0.01;
            many.push(cand(
                BBox::new(x, y, x + 0.05, y + 0.08),
                0.95 - i as f32 * 0.01,
                1,
            ));
        }
        let picked_many = pick_subjects_with_limit(&many, TILED_MAX_CANDIDATES);
        assert_eq!(picked_many.len(), 50);
    }

    #[test]
    fn test_tile_full_box_not_dropped_as_full_frame_background() {
        let (img_w, img_h) = (2000u32, 2000u32);
        let tiles = generate_tile_grid(img_w, img_h, 2, DEFAULT_TILE_OVERLAP);

        // 单片内接近整片的大鸟框（切片内归一化坐标），映射回全图后仍是贴缝的完整鸟类主体
        let mut all = map_candidates_to_full(
            vec![Candidate {
                bbox: BBox::new(6.0 / 640.0, 6.0 / 640.0, 634.0 / 640.0, 634.0 / 640.0),
                score: 0.85,
                class_id: CLASS_ID_BIRD,
                clipped_at_seam: false,
            }],
            tiles[0],
            img_w,
            img_h,
        );
        all.push(cand(BBox::new(0.75, 0.75, 0.90, 0.90), 0.70, 1));
        all.push(cand(BBox::new(0.0, 0.0, 0.99, 0.99), 0.90, 13));

        let picked = pick_subjects_with_limit(&all, TILED_MAX_CANDIDATES);
        assert_eq!(
            picked.len(),
            2,
            "整图背景框应剔除，但占满单片的大鸟框必须保留"
        );
        assert!(picked.iter().all(|d| d.class_name == "bird"));
        assert!((picked[0].raw_score - 0.85).abs() < 1e-6);
    }

    #[test]
    fn test_choose_tile_grid_modes_and_boundaries() {
        let normal_bird = det_box(0.2, 0.2, 0.5, 0.6, 0.9);
        let medium_bird = det_box(0.2, 0.2, 0.4, 0.45, 0.8);
        let small_bird = det_box(0.1, 0.1, 0.2, 0.25, 0.7);
        let exact_threshold_bird = det_box(0.1, 0.1, 0.3, 0.2, 0.7);
        let backdrop_tree = DetectionResult {
            bbox: BBox::new(0.0, 0.0, 0.95, 0.90),
            raw_score: 0.6,
            class_name: "tree",
        };

        assert_eq!(
            choose_tile_grid(2048, 1365, &[normal_bird.clone()], TileDetectionMode::Auto),
            None
        );
        assert_eq!(
            choose_tile_grid(2048, 1365, &[], TileDetectionMode::Auto),
            Some(2)
        );
        assert_eq!(
            choose_tile_grid(1024, 682, &[], TileDetectionMode::Auto),
            Some(2)
        );
        assert_eq!(
            choose_tile_grid(320, 240, &[], TileDetectionMode::Auto),
            None
        );
        assert_eq!(
            choose_tile_grid(1024, 682, &[backdrop_tree], TileDetectionMode::Auto),
            Some(2)
        );
        assert_eq!(
            choose_tile_grid(2048, 1365, &[exact_threshold_bird], TileDetectionMode::Auto),
            None
        );
        assert_eq!(
            choose_tile_grid(2048, 1365, &[small_bird], TileDetectionMode::Auto),
            Some(2)
        );
        let tiny_leaf = DetectionResult {
            bbox: BBox::new(0.65, 0.35, 0.72, 0.55),
            raw_score: 0.30,
            class_name: "leaf",
        };
        let tiny_berry = DetectionResult {
            bbox: BBox::new(0.14, 0.71, 0.22, 0.83),
            raw_score: 0.28,
            class_name: "fruit",
        };
        assert_eq!(
            choose_tile_grid(
                1024,
                682,
                &[normal_bird.clone(), tiny_leaf],
                TileDetectionMode::Auto
            ),
            None
        );
        assert_eq!(
            choose_tile_grid(
                1024,
                682,
                &[normal_bird.clone(), tiny_berry.clone()],
                TileDetectionMode::Auto
            ),
            None
        );
        assert_eq!(
            choose_tile_grid(1024, 682, &[tiny_berry], TileDetectionMode::Auto),
            Some(2)
        );
        let three_large_birds = vec![normal_bird.clone(); 3];
        assert_eq!(
            choose_tile_grid(2048, 1365, &three_large_birds, TileDetectionMode::Auto),
            None
        );
        let four_birds = vec![normal_bird.clone(); 4];
        assert_eq!(
            choose_tile_grid(2048, 1365, &four_birds, TileDetectionMode::Auto),
            Some(2)
        );
        let six_birds = vec![normal_bird.clone(); 6];
        assert_eq!(
            choose_tile_grid(2048, 1365, &six_birds, TileDetectionMode::Auto),
            Some(3)
        );
        let two_medium_birds = vec![medium_bird.clone(); 2];
        assert_eq!(
            choose_tile_grid(1919, 1280, &two_medium_birds, TileDetectionMode::Auto),
            None
        );
        assert_eq!(
            choose_tile_grid(1920, 1280, &[medium_bird], TileDetectionMode::Auto),
            None
        );
        assert_eq!(
            choose_tile_grid(1920, 1280, &two_medium_birds, TileDetectionMode::Auto),
            Some(2)
        );
        assert_eq!(
            choose_tile_grid(
                2048,
                1365,
                &[normal_bird.clone(), normal_bird.clone()],
                TileDetectionMode::Auto
            ),
            None
        );
        assert_eq!(
            choose_tile_grid(4000, 3000, &six_birds, TileDetectionMode::Off),
            None
        );
        assert_eq!(
            choose_tile_grid(2048, 1365, &[], TileDetectionMode::Off),
            None
        );
        assert_eq!(
            choose_tile_grid(2048, 1365, &[normal_bird], TileDetectionMode::Always),
            Some(2)
        );
        assert_eq!(
            choose_tile_grid(2048, 1365, &six_birds, TileDetectionMode::Always),
            Some(3)
        );
    }

    #[test]
    fn test_should_trigger_rescue_scan_fast_path_and_thresholds() {
        let cfg = RescueScanConfig::default();
        let strong_bird = det_box(0.2, 0.2, 0.5, 0.5, 0.72);
        let weak_bird = det_box(0.4, 0.4, 0.45, 0.45, 0.24);
        let flower = DetectionResult {
            bbox: BBox::new(0.1, 0.1, 0.5, 0.5),
            raw_score: 0.90,
            class_name: "flower",
        };

        // 快路径：已有高置信鸟框（0.72 >= 0.35）时不触发补救扫描
        assert!(!should_trigger_rescue_scan(&[strong_bird.clone()], &cfg));
        assert!(!should_trigger_rescue_scan(
            &[weak_bird.clone(), strong_bird],
            &cfg
        ));

        // 触发路径：无框、仅有非鸟框、或最高鸟框置信度低于阈值
        assert!(should_trigger_rescue_scan(&[], &cfg));
        assert!(should_trigger_rescue_scan(&[flower], &cfg));
        assert!(should_trigger_rescue_scan(&[weak_bird], &cfg));

        // 关闭开关时永不触发
        assert!(!should_trigger_rescue_scan(
            &[],
            &RescueScanConfig::disabled()
        ));
    }

    #[test]
    fn test_pick_rescue_candidates_weak_aerial_and_dedup() {
        assert_eq!(match_weak_aerial_class("Kite"), Some("kite"));
        assert_eq!(match_weak_aerial_class(" airplane "), Some("airplane"));
        assert_eq!(match_weak_aerial_class("bird"), None);

        let bird_cand = RescueCandidate {
            bbox: BBox::new(0.10, 0.10, 0.18, 0.18),
            score: 0.14,
            kind: RescueCandidateKind::Bird,
            clipped_at_seam: false,
        };
        let overlap_kite = RescueCandidate {
            bbox: BBox::new(0.105, 0.105, 0.185, 0.185),
            score: 0.22,
            kind: RescueCandidateKind::WeakAerial("kite"),
            clipped_at_seam: false,
        };
        let distant_airplane = RescueCandidate {
            bbox: BBox::new(0.70, 0.12, 0.76, 0.18),
            score: 0.19,
            kind: RescueCandidateKind::WeakAerial("airplane"),
            clipped_at_seam: false,
        };

        let cfg = RescueScanConfig::default();
        let picked = pick_rescue_candidates(
            &[
                overlap_kite.clone(),
                bird_cand.clone(),
                distant_airplane.clone(),
            ],
            &cfg,
            16,
        );
        assert_eq!(
            picked.len(),
            2,
            "同位置重叠 kite 不应顶掉 bird，独立远景 airplane 弱候选应保留"
        );
        assert!(picked.iter().any(|c| c.kind == RescueCandidateKind::Bird));
        assert!(
            picked
                .iter()
                .any(|c| c.kind == RescueCandidateKind::WeakAerial("airplane"))
        );

        let bird_only_cfg = RescueScanConfig {
            include_weak_aerial_candidates: false,
            ..cfg
        };
        let picked_bird_only = pick_rescue_candidates(
            &[overlap_kite, bird_cand, distant_airplane],
            &bird_only_cfg,
            16,
        );
        assert_eq!(picked_bird_only.len(), 1);
        assert_eq!(picked_bird_only[0].kind, RescueCandidateKind::Bird);
    }

    #[test]
    fn test_run_rescue_detectors_reuses_image_for_high_res_and_tiled_detectors() {
        struct HighResRescueDetector {
            caps: DetectorCaps,
            seen: StdArc<StdMutex<Vec<(usize, f32, bool)>>>,
        }
        impl Detector for HighResRescueDetector {
            fn caps(&self) -> &DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<Candidate>, RecognizeError> {
                Ok(vec![])
            }
            fn rescue_input_size(&self) -> Option<u32> {
                Some(1280)
            }
            fn detect_rescue_letterbox(
                &mut self,
                tensor: &[f32],
                _meta: LetterBoxMeta,
                score_floor: f32,
                include_weak_aerial: bool,
            ) -> Result<Vec<RescueCandidate>, RecognizeError> {
                self.seen
                    .lock()
                    .unwrap()
                    .push((tensor.len(), score_floor, include_weak_aerial));
                Ok(vec![RescueCandidate {
                    bbox: BBox::new(0.45, 0.15, 0.50, 0.20),
                    score: 0.15,
                    kind: RescueCandidateKind::WeakAerial("kite"),
                    clipped_at_seam: false,
                }])
            }
        }

        let seen = StdArc::new(StdMutex::new(Vec::new()));
        let mut detectors: Vec<Box<dyn Detector>> = vec![Box::new(HighResRescueDetector {
            caps: DetectorCaps {
                plugin_id: "det.highres".into(),
                input_size: 640,
                provided_classes: Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
            seen: seen.clone(),
        })];
        let img = DynamicImage::ImageRgb8(image::RgbImage::new(1600, 1000));
        let cfg = RescueScanConfig::default();
        let rescued = run_rescue_detectors_for_image(&mut detectors, &img, &cfg).unwrap();
        assert_eq!(rescued.len(), 1);
        assert_eq!(rescued[0].kind, RescueCandidateKind::WeakAerial("kite"));
        let log = seen.lock().unwrap().clone();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].0, 3 * 1280 * 1280);
        assert!((log[0].1 - DEFAULT_RESCUE_SCORE_FLOOR).abs() < 1e-6);
        assert!(log[0].2);

        // 固定 640px 检测器（rescue_input_size == None）在大图上自动复用同一解码图执行 2×2 切片低阈值补救
        struct Fixed640Detector {
            caps: DetectorCaps,
            calls: StdArc<StdMutex<Vec<(usize, f32)>>>,
        }
        impl Detector for Fixed640Detector {
            fn caps(&self) -> &DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                tensor: &[f32],
                _meta: LetterBoxMeta,
                score_floor: f32,
            ) -> Result<Vec<Candidate>, RecognizeError> {
                self.calls.lock().unwrap().push((tensor.len(), score_floor));
                Ok(vec![Candidate {
                    bbox: BBox::new(0.4, 0.4, 0.6, 0.6),
                    score: 0.14,
                    class_id: CLASS_ID_BIRD,
                    clipped_at_seam: false,
                }])
            }
        }
        let tile_calls = StdArc::new(StdMutex::new(Vec::new()));
        let mut fixed_dets: Vec<Box<dyn Detector>> = vec![Box::new(Fixed640Detector {
            caps: DetectorCaps {
                plugin_id: "det.640".into(),
                input_size: 640,
                provided_classes: Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
            calls: tile_calls.clone(),
        })];
        let tile_rescued = run_rescue_detectors_for_image(&mut fixed_dets, &img, &cfg).unwrap();
        assert_eq!(
            tile_calls.lock().unwrap().len(),
            4,
            "固定 640px 检测器在大图上应跑 2×2 补救切片"
        );
        assert!(
            tile_calls
                .lock()
                .unwrap()
                .iter()
                .all(|&(len, floor)| len == 3 * 640 * 640
                    && (floor - DEFAULT_RESCUE_SCORE_FLOOR).abs() < 1e-6)
        );
        assert_eq!(tile_rescued.len(), 4);
    }
}
