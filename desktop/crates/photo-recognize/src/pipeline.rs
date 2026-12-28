//! 识别管线编排：输入解析 → 主体检测 → 批量分类 → 交叉验证 → 跨类去重与限数。
//!
//! ## 失败阶段 → 状态映射
//!
//! | 阶段 | 状态 | 说明 |
//! |------|------|------|
//! | 检测无框 | 退回整图识别 | 整图分类仍按下方分类/映射规则落状态 |
//! | 分类/检测推理异常 | `NeedsReview`(Classification) | 模型推理或解析异常 |
//! | 映射失败 | `NeedsReview`(Mapping) | 无映射或歧义映射 |
//! | 源文件不可用 | `NeedsReview`(Assets) | 图片文件不存在/无法解码 |
//! | 全部成功 | `Confirmed`(None) | 检测→分类→映射均成功 |

use image::DynamicImage;

use photo_domain::{
    BBox, Capture, FocusPoint, FocusShape, PhotoEmbedding, PhotoTag, Recognition,
    RecognitionFailureStage, RecognitionStatus, SubjectRecognition, SubjectSource,
    TAG_KEY_IN_FLIGHT,
};

use crate::RecognizeError;
use crate::catalog::CatalogDb;
use crate::classifier::{Classified, Classifier, ClassifierKind, StandaloneGuardConfig};
use crate::crop;
use crate::detect::{self, Detector};
use crate::quality_scorer::QualityScorerEngine;
use crate::tagger::{ImageTaggerEngine, TaggingInput};

/// 进度回调：进度 0.0-1.0 + 阶段文本
pub type ProgressCallback = dyn Fn(RecognitionProgress) + Send;

/// 识别进度信息
#[derive(Debug, Clone)]
pub struct RecognitionProgress {
    /// 进度值 (0.0-1.0)
    pub value: f32,
    /// 中文阶段描述
    pub stage: &'static str,
}

/// 识别输入源：允许调用方按场景传入原 Capture、已缓存母版字节或已预解码图像。
pub enum RecognizeInput<'a> {
    /// 磁盘源文件：经 `photo_engine::thumbnail::decode_image_for_recognition` 快速解码并 EXIF 旋正
    Capture(&'a Capture),
    /// 优先解码调用方已缓存的派生字节（如 2560px 母版），解码失败自动回退到 `capture`
    CachedBytes {
        capture: &'a Capture,
        bytes: &'a [u8],
    },
    /// 调用方已在预取线程解码并旋正好的图像（直接进入检测/分类，避免重复解码）
    Decoded {
        base_name: &'a str,
        image: DynamicImage,
    },
}

impl<'a> RecognizeInput<'a> {
    /// 供诊断日志使用的短名称。
    pub fn base_name(&self) -> &'a str {
        match self {
            Self::Capture(c) | Self::CachedBytes { capture: c, .. } => &c.base_name,
            Self::Decoded { base_name, .. } => base_name,
        }
    }
}

/// 识别模式：自动（全图检测或相机对焦点先验）或手动框选区域。
#[derive(Debug, Clone, Copy)]
pub enum RecognizeMode {
    /// 自动模式：`focus_override = Some` 跳过检测直接用对焦点 ROI 分类；`None` 走全图检测
    Auto { focus_override: Option<FocusPoint> },
    /// 手动框选模式：跳过检测，直接对给定归一化 0–1 坐标的 `BBox` 分类
    Region(BBox),
}

/// 识别分类器选择模式（默认 `Auto`：高分鸟框智能分流 BirdTrace，非鸟走 BioCLIP 2）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClassifierMode {
    #[default]
    Auto,
    /// 强制专职鸟类模型（BirdTrace-FastViT-MA36-10K）：自动检测、整图兜底与手动框选均直走 BirdTrace
    /// （未加载 `birdtrace.onnx` 时回退 BioCLIP 2）
    BirdTraceOnly,
    /// 强制全物种模型（BioCLIP 2）：跳过 BirdTrace，全部走 BioCLIP 2
    BioClipOnly,
}

/// 识别管线选项（切片策略、主体上限、小裁片保护阈值、两段式补救扫描与分类器选择），默认与原行为完全兼容。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecognizeOptions {
    /// 群鸟切片检测模式（默认 [`detect::TileDetectionMode::Auto`]）
    pub tile_detection: detect::TileDetectionMode,
    /// 未触发切片时的主体上限（默认 8；触发切片后本轮自动放宽到 `max(max_subjects, 32)`）
    pub max_subjects: usize,
    /// 小裁片保护的像素短边下限（按外扩前原始框计算；默认 32px，0 表示关闭保护）
    pub min_crop_short_side: u32,
    /// 分类器选择模式（默认 [`ClassifierMode::Auto`]）
    pub classifier_mode: ClassifierMode,
    /// 两段式小鸟/飞鸟补救扫描配置（快路径不变；仅初检无鸟或最高鸟置信度低于阈值时触发）
    pub rescue_scan: detect::RescueScanConfig,
}

impl Default for RecognizeOptions {
    fn default() -> Self {
        Self {
            tile_detection: detect::TileDetectionMode::Auto,
            max_subjects: detect::MAX_SUBJECTS,
            min_crop_short_side: crop::DEFAULT_MIN_CROP_SHORT_SIDE,
            classifier_mode: ClassifierMode::Auto,
            rescue_scan: detect::RescueScanConfig::default(),
        }
    }
}

impl RecognizeOptions {
    /// 本轮生效的主体上限：切片触发时自动放宽到至少 [`detect::TILED_MAX_SUBJECTS`]（32）。
    pub(crate) fn effective_max_subjects(&self, tiled: bool) -> usize {
        let base = self.max_subjects.max(1);
        if tiled {
            base.max(detect::TILED_MAX_SUBJECTS)
        } else {
            base
        }
    }
}

/// 识别源图长边上限（px）。检测/分类输入为 640/224，2048 源图足够；
/// 超限缩放在 `photo_engine::thumbnail::decode_*_for_recognition` 内部完成。
pub(crate) const SOURCE_MAX_SIDE: u32 = 2048;

/// 解析识别输入源为已按 EXIF Orientation 旋正、长边 ≤ [`SOURCE_MAX_SIDE`] 的 `DynamicImage`。
pub fn resolve_input(
    input: RecognizeInput<'_>,
) -> Result<DynamicImage, (RecognitionFailureStage, &'static str)> {
    match input {
        RecognizeInput::Decoded { image, .. } => Ok(image),
        RecognizeInput::CachedBytes { capture, bytes } => {
            if !bytes.is_empty() {
                match photo_engine::thumbnail::decode_bytes_for_recognition(bytes, SOURCE_MAX_SIDE)
                {
                    Ok(img) => return Ok(img),
                    Err(e) => {
                        tracing::warn!("[识别] 缓存派生图字节解码失败，回退源文件解码: {e}");
                    }
                }
            }
            decode_capture(capture)
        }
        RecognizeInput::Capture(capture) => decode_capture(capture),
    }
}

fn decode_capture(
    capture: &Capture,
) -> Result<DynamicImage, (RecognitionFailureStage, &'static str)> {
    let primary = capture
        .source_files
        .get(capture.primary_index)
        .or_else(|| capture.source_files.first())
        .ok_or((RecognitionFailureStage::Assets, "Capture 无源文件"))?;
    let path = &primary.path;

    if !path.exists() {
        return Err((RecognitionFailureStage::Assets, "识别源文件不存在"));
    }
    if primary.format.is_other() {
        let msg = match primary.media_kind() {
            photo_domain::MediaKind::Audio => "鸟声录音暂不支持视觉识别（请手动标注物种）",
            _ => "视频文件暂不支持视觉识别（请手动标注物种）",
        };
        return Err((RecognitionFailureStage::Assets, msg));
    }

    photo_engine::thumbnail::decode_image_for_recognition(path, &primary.format, SOURCE_MAX_SIDE)
        .map_err(|e| {
            tracing::warn!("[识别] 图片解码失败: {} — {e}", path.display());
            (RecognitionFailureStage::Assets, "无法解码图片")
        })
}

/// 对焦点 ROI 的边长下限（归一化比例）：AF 区域/点没有鸟体范围信息，
/// 外扩后仍需保底尺寸，防止极小框（远处小鸟的 AF 区域可能很小）。
const FOCUS_MIN_SIDE_RATIO: f32 = 0.18;

/// 相机对焦点 → 分类用归一化 bbox（焦点优先路径的 ROI 构造，跳过 YOLO 检测）。
///
/// FocusPoint 的坐标/尺寸已全部归一化（相对 orientation 修正后的显示方向，
/// exif.rs `normalize_focus`），与 BBox 同一坐标系，直接在此空间构造：
/// Point 以 30% 图幅比例正方形；Circle 以圆心为中心按直径外扩 1.6×；
/// Rectangle 以中心外扩 1.4× 保持纵横比。统一夹紧 0-1（`BBox::new` 自带）。
/// 注：归一化空间的「正方形」在像素空间随图宽高比伸缩，ROI 本就是近似。
fn focus_to_bbox(fp: &FocusPoint) -> BBox {
    match fp.shape {
        FocusShape::Point => {
            // 无尺寸信息：以点为中心、30% 图幅比例的正方形（猜测鸟体范围）
            let side = 0.3f32.max(FOCUS_MIN_SIDE_RATIO);
            BBox::new(
                fp.x - side / 2.0,
                fp.y - side / 2.0,
                fp.x + side / 2.0,
                fp.y + side / 2.0,
            )
        }
        FocusShape::Circle => {
            // 圆心 + 直径（归一化）：外扩 1.6× 并保底下限（AF 区域通常小于鸟体）
            let side = (fp.width.max(0.0) * 1.6).max(FOCUS_MIN_SIDE_RATIO);
            BBox::new(
                fp.x - side / 2.0,
                fp.y - side / 2.0,
                fp.x + side / 2.0,
                fp.y + side / 2.0,
            )
        }
        FocusShape::Rectangle => {
            // 左上角 + 宽高（归一化）：以中心外扩 1.4×，保持纵横比并保底下限
            let rw = (fp.width.max(0.0) * 1.4).max(FOCUS_MIN_SIDE_RATIO);
            let rh = (fp.height.max(0.0) * 1.4).max(FOCUS_MIN_SIDE_RATIO);
            let cx = fp.x + fp.width / 2.0;
            let cy = fp.y + fp.height / 2.0;
            BBox::new(cx - rw / 2.0, cy - rh / 2.0, cx + rw / 2.0, cy + rh / 2.0)
        }
    }
}

fn focus_center(fp: &FocusPoint) -> (f32, f32) {
    match fp.shape {
        FocusShape::Rectangle => (
            (fp.x + fp.width.max(0.0) * 0.5).clamp(0.0, 1.0),
            (fp.y + fp.height.max(0.0) * 0.5).clamp(0.0, 1.0),
        ),
        FocusShape::Point | FocusShape::Circle => (fp.x.clamp(0.0, 1.0), fp.y.clamp(0.0, 1.0)),
    }
}

/// 对焦点引导紧致主体框收敛：
/// 相机鸟眼/鸟头对焦点往往落在鸟体一角（如头部边缘），盲切 `focus_to_bbox` 对称方框会卷入大片树枝背景；
/// 当检测器可用时，优先在对焦点周围局部高分窗口（必要时补整图）检测并吸附到覆盖对焦点或重叠最高的主体紧致框，
/// 仅在检测器未检出匹配主体时回退 `raw_focus_bbox`。
#[allow(clippy::too_many_arguments)]
fn refine_focus_bbox_with_detectors(
    detectors: &mut [Box<dyn Detector>],
    fp: &FocusPoint,
    raw_focus_bbox: BBox,
    img: &DynamicImage,
    score_floor: f32,
    standalone_mode: bool,
    active_specialists: &[Box<dyn Classifier>],
    classifier_mode: ClassifierMode,
) -> Option<BBox> {
    if detectors.is_empty() {
        return None;
    }
    let (img_w, img_h) = (img.width(), img.height());
    if img_w == 0 || img_h == 0 {
        return None;
    }
    let (fx, fy) = focus_center(fp);
    let raw_w = (raw_focus_bbox.x2 - raw_focus_bbox.x1).max(FOCUS_MIN_SIDE_RATIO);
    let raw_h = (raw_focus_bbox.y2 - raw_focus_bbox.y1).max(FOCUS_MIN_SIDE_RATIO);
    let win_w_norm = (raw_w * 2.0).max(0.58).min(1.0);
    let win_h_norm = (raw_h * 2.0).max(0.58).min(1.0);
    let win_w = ((img_w as f32 * win_w_norm).round() as u32).clamp(1, img_w);
    let win_h = ((img_h as f32 * win_h_norm).round() as u32).clamp(1, img_h);
    let cx_px = (fx * img_w as f32).round() as i64;
    let cy_px = (fy * img_h as f32).round() as i64;
    let max_x = (img_w - win_w) as i64;
    let max_y = (img_h - win_h) as i64;
    let tile_x = (cx_px - (win_w as i64) / 2).clamp(0, max_x) as u32;
    let tile_y = (cy_px - (win_h as i64) / 2).clamp(0, max_y) as u32;
    let focus_tile = detect::TileRect {
        x: tile_x,
        y: tile_y,
        w: win_w,
        h: win_h,
    };

    let bird_only_mode =
        classifier_mode == ClassifierMode::BirdTraceOnly && !active_specialists.is_empty();
    let mut cands = detect::run_detectors_tile_for_image(
        detectors,
        false,
        img,
        focus_tile,
        img_w,
        img_h,
        score_floor,
    )
    .ok()
    .unwrap_or_default();

    let is_full_tile = win_w == img_w && win_h == img_h;
        let filter_dets = |raw: &[detect::Candidate]| -> Vec<detect::DetectionResult> {
        let mut dets = detect::pick_subjects_with_limit(raw, detect::MAX_CANDIDATES);
        if standalone_mode {
            let allow_all = active_specialists.len() == 1
                && specialist_has_empty_triggers(active_specialists[0].as_ref());
            if !allow_all {
                dets.retain(|d| any_specialist_matches_class(active_specialists, d.class_name));
            }
        }
        if bird_only_mode {
            dets.retain(|d| d.class_name == "bird");
        } else {
            dets.retain(|d| !matches!(d.class_name, "plant" | "tree" | "grass" | "leaf"));
        }
        dets
    };

    let pick_best = |dets: &[detect::DetectionResult]| -> Option<BBox> {
        let pad = 0.025f32;
        let contains_focus = |b: &BBox| -> bool {
            fx >= (b.x1 - pad) && fx <= (b.x2 + pad) && fy >= (b.y1 - pad) && fy <= (b.y2 + pad)
        };
        let mut best: Option<(bool, f32, BBox)> = None;
        for d in dets {
            let hit_point = contains_focus(&d.bbox);
            let overlap = detect::iou(&d.bbox, &raw_focus_bbox);
            if !hit_point && overlap < 0.08 {
                continue;
            }
            let dcx = (d.bbox.x1 + d.bbox.x2) * 0.5;
            let dcy = (d.bbox.y1 + d.bbox.y2) * 0.5;
            let dist = ((dcx - fx).powi(2) + (dcy - fy).powi(2)).sqrt();
            let rank = d.raw_score + 0.35 * overlap - 0.5 * dist;
            let replace = match best {
                None => true,
                Some((prev_hit, prev_rank, _)) => {
                    (hit_point && !prev_hit) || (hit_point == prev_hit && rank > prev_rank)
                }
            };
            if replace {
                best = Some((hit_point, rank, d.bbox));
            }
        }
        best.map(|(_, _, b)| b)
    };

    let dets = filter_dets(&cands);
    if let Some(snapped) = pick_best(&dets) {
        return Some(snapped);
    }
    if !is_full_tile
        && let Ok(full_cands) = detect::run_detectors_for_image(detectors, img, score_floor)
    {
        cands.extend(full_cands);
        let merged_dets = filter_dets(&cands);
        if let Some(snapped) = pick_best(&merged_dets) {
            return Some(snapped);
        }
    }
    None
}

/// 鸟框直接走专职鸟类分类器（BirdTrace）的最低检测分数门槛：
/// 高分干净鸟框直接 1-pass 走 BirdTrace（更快更准）；中低分（0.25..0.60）或与非鸟/植被框重叠的
/// 可疑鸟框先经 BioCLIP 2 确认属于鸟纲（Aves）且相似度达标，再交 BirdTrace 精认，杜绝树叶/枝桠误检绕过交叉验证。
const BIRD_SPECIALIST_DIRECT_MIN_SCORE: f32 = 0.60;

/// 鸟框与非鸟框（含花/果/树/叶/草/虫/哺乳/蘑菇等）重叠达到该 IoU 时，视为存在类别歧义，
/// 不直通 BirdTrace，先由 BioCLIP 2 裁定粗类。
const BIRD_SPECIALIST_CONFLICT_IOU: f32 = 0.35;

/// BioCLIP 2.5（1024-D）核验鸟纲（`Aves`）时的最低余弦相似度（百分制，真实生物通常 46–66%）：
/// 低于此值说明裁片更像纯背景/噪点/非生物杂物，不予放行或升级给 BirdTrace。
const BIOCLIP_BIRD_VERIFY_MIN_CONFIDENCE: f32 = 42.0;

/// 跳过分类的极小裁片（`< min_crop_short_side`）允许保留为待复核框的最低检测分数：
/// 低于此值的微小碎片多为切片放大的枝叶/反光噪点，直接丢弃不画框。
const TINY_CROP_KEEP_MIN_SCORE: f32 = 0.65;

/// 识别结果、可选 BioCLIP 视觉语义嵌入与各图片标签插件产出。
#[derive(Debug, Clone)]
pub struct RecognitionWithEmbedding {
    pub recognition: Recognition,
    pub embedding: Option<PhotoEmbedding>,
    pub tags_by_plugin: Vec<(String, Vec<PhotoTag>)>,
}

/// 带显式选项的统一识别入口：支持多检测器融合、切片策略、通用/专精协同与无 BioCLIP 独立守卫。
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub(crate) fn recognize_input_with_options(
    detectors: &mut [Box<dyn Detector>],
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    tagger_engine: Option<&mut ImageTaggerEngine>,
    quality_scorer: Option<&mut QualityScorerEngine>,
    input: RecognizeInput<'_>,
    mode: RecognizeMode,
    options: RecognizeOptions,
    on_progress: Option<&ProgressCallback>,
) -> Result<Recognition, RecognizeError> {
    let mut no_extra: [Box<dyn Classifier>; 0] = [];
    recognize_input_with_options_and_model(
        detectors,
        general_classifier,
        &mut no_extra,
        specialists,
        catalog,
        tagger_engine,
        quality_scorer,
        input,
        mode,
        options,
        None,
        on_progress,
    )
}

/// 带显式选项与可选目标分类模型 ID 路由的统一识别入口。
#[allow(clippy::too_many_arguments)]
pub(crate) fn recognize_input_with_options_and_model(
    detectors: &mut [Box<dyn Detector>],
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    extra_general_classifiers: &mut [Box<dyn Classifier>],
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    tagger_engine: Option<&mut ImageTaggerEngine>,
    quality_scorer: Option<&mut QualityScorerEngine>,
    input: RecognizeInput<'_>,
    mode: RecognizeMode,
    options: RecognizeOptions,
    target_classifier_id: Option<&str>,
    on_progress: Option<&ProgressCallback>,
) -> Result<Recognition, RecognizeError> {
    let out = recognize_input_internal(
        detectors,
        general_classifier,
        extra_general_classifiers,
        specialists,
        catalog,
        tagger_engine,
        quality_scorer,
        input,
        mode,
        options,
        target_classifier_id,
        on_progress,
        false,
    )?;
    Ok(out.recognition)
}

/// 带可选 BioCLIP 主主体视觉嵌入提取的统一识别入口：
/// 优先复用分类阶段已计算的 BioCLIP 视觉特征（零额外推理）；仅当主主体由 BirdTrace 1-pass 直出
/// 或未检出主体退回整图时按需补算一次主向量。识别结论与 [`recognize_input_with_options`] 完全一致。
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub(crate) fn recognize_input_with_embedding_options(
    detectors: &mut [Box<dyn Detector>],
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    tagger_engine: Option<&mut ImageTaggerEngine>,
    quality_scorer: Option<&mut QualityScorerEngine>,
    input: RecognizeInput<'_>,
    mode: RecognizeMode,
    options: RecognizeOptions,
    on_progress: Option<&ProgressCallback>,
) -> Result<RecognitionWithEmbedding, RecognizeError> {
    let mut no_extra: [Box<dyn Classifier>; 0] = [];
    recognize_input_with_embedding_options_and_model(
        detectors,
        general_classifier,
        &mut no_extra,
        specialists,
        catalog,
        tagger_engine,
        quality_scorer,
        input,
        mode,
        options,
        None,
        on_progress,
    )
}

/// 带可选目标分类模型 ID 路由与主主体视觉嵌入提取的统一识别入口。
#[allow(clippy::too_many_arguments)]
pub(crate) fn recognize_input_with_embedding_options_and_model(
    detectors: &mut [Box<dyn Detector>],
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    extra_general_classifiers: &mut [Box<dyn Classifier>],
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    tagger_engine: Option<&mut ImageTaggerEngine>,
    quality_scorer: Option<&mut QualityScorerEngine>,
    input: RecognizeInput<'_>,
    mode: RecognizeMode,
    options: RecognizeOptions,
    target_classifier_id: Option<&str>,
    on_progress: Option<&ProgressCallback>,
) -> Result<RecognitionWithEmbedding, RecognizeError> {
    recognize_input_internal(
        detectors,
        general_classifier,
        extra_general_classifiers,
        specialists,
        catalog,
        tagger_engine,
        quality_scorer,
        input,
        mode,
        options,
        target_classifier_id,
        on_progress,
        true,
    )
}

fn specialist_matches_class(spec: &dyn Classifier, class_name: &str) -> bool {
    match spec.capabilities().kind {
        ClassifierKind::DomainSpecialist {
            trigger_classes, ..
        } => trigger_classes.iter().any(|c| c == class_name),
        ClassifierKind::GeneralOpenSet { .. } => false,
    }
}

fn specialist_has_empty_triggers(spec: &dyn Classifier) -> bool {
    match spec.capabilities().kind {
        ClassifierKind::DomainSpecialist {
            trigger_classes, ..
        } => trigger_classes.is_empty(),
        ClassifierKind::GeneralOpenSet { .. } => false,
    }
}

fn is_aves_only_specialist(spec: &dyn Classifier) -> bool {
    match spec.capabilities().kind {
        ClassifierKind::DomainSpecialist {
            domains,
            trigger_classes,
            ..
        } => {
            let domains_aves = domains.is_empty() || domains.iter().all(|d| d == "Aves");
            let triggers_bird =
                !trigger_classes.is_empty() && trigger_classes.iter().all(|c| c == "bird");
            domains_aves && triggers_bird
        }
        ClassifierKind::GeneralOpenSet { .. } => false,
    }
}

fn specialist_priority(spec: &dyn Classifier) -> i32 {
    match spec.capabilities().kind {
        ClassifierKind::DomainSpecialist { priority, .. } => priority,
        ClassifierKind::GeneralOpenSet { .. } => i32::MIN,
    }
}

fn any_specialist_matches_class(specialists: &[Box<dyn Classifier>], class_name: &str) -> bool {
    specialists
        .iter()
        .any(|s| specialist_matches_class(s.as_ref(), class_name))
}

fn specialist_matches_taxon_domains(
    spec: &dyn Classifier,
    taxon: Option<&photo_domain::TaxonMatch>,
) -> bool {
    let Some(t) = taxon else {
        return false;
    };
    match spec.capabilities().kind {
        ClassifierKind::DomainSpecialist { domains, .. } => {
            if domains.is_empty() {
                return is_bird_taxon(Some(t));
            }
            domains.iter().any(|d| t.ranks.iter().any(|r| r == d))
        }
        ClassifierKind::GeneralOpenSet { .. } => false,
    }
}

fn collect_standalone_guard(specialists: &[Box<dyn Classifier>]) -> StandaloneGuardConfig {
    if specialists.is_empty() {
        return StandaloneGuardConfig::default();
    }
    let min_det_score = specialists
        .iter()
        .map(|s| s.capabilities().guard.min_det_score)
        .filter(|v| v.is_finite())
        .fold(f32::INFINITY, f32::min);
    let min_confidence = specialists
        .iter()
        .map(|s| s.capabilities().guard.min_confidence)
        .filter(|v| v.is_finite())
        .fold(f32::INFINITY, f32::min);
    let allow_whole_image_fallback = specialists
        .iter()
        .any(|s| s.capabilities().guard.allow_whole_image_fallback);

    StandaloneGuardConfig {
        min_det_score: if min_det_score.is_finite() {
            min_det_score.clamp(0.05, 0.99)
        } else {
            0.45
        },
        min_confidence: if min_confidence.is_finite() {
            min_confidence.clamp(0.0, 100.0)
        } else {
            55.0
        },
        allow_whole_image_fallback,
    }
}

fn apply_standalone_confidence_guard(subj: &mut SubjectRecognition, min_confidence: f32) {
    if subj.failure == RecognitionFailureStage::None
        && subj.confidence.is_some_and(|c| c < min_confidence)
    {
        tracing::debug!(
            "[识别] Standalone 专精置信度过低 ({:.1}% < {:.1}%)，降级为 NeedsReview",
            subj.confidence.unwrap_or(0.0),
            min_confidence
        );
        subj.failure = RecognitionFailureStage::Classification;
    }
}

#[allow(clippy::too_many_arguments)]
fn recognize_input_internal(
    detectors: &mut [Box<dyn Detector>],
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    extra_general_classifiers: &mut [Box<dyn Classifier>],
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    mut tagger_engine: Option<&mut ImageTaggerEngine>,
    mut quality_scorer: Option<&mut QualityScorerEngine>,
    input: RecognizeInput<'_>,
    mode: RecognizeMode,
    mut options: RecognizeOptions,
    target_classifier_id: Option<&str>,
    on_progress: Option<&ProgressCallback>,
    capture_embedding: bool,
) -> Result<RecognitionWithEmbedding, RecognizeError> {
    let recognized_at = chrono::Utc::now().to_rfc3339();
    let base_name = input.base_name();
    tracing::debug!(
        "[识别] 进入识别: {base_name}（mode={:?}, options={:?}, target_model={:?}）",
        mode,
        options,
        target_classifier_id
    );

    // ---- 1. 输入源解析 ----
    let img = match resolve_input(input) {
        Ok(img) => img,
        Err((stage, msg)) => {
            tracing::warn!("[识别] 输入源解析失败: {base_name} — {msg}");
            let (status, failure_stage) = stage_to_status(stage, false);
            let bbox = match mode {
                RecognizeMode::Region(b) => Some(b),
                RecognizeMode::Auto { .. } => None,
            };
            return Ok(RecognitionWithEmbedding {
                recognition: Recognition {
                    status,
                    taxon: None,
                    class_index: None,
                    confidence: None,
                    bbox,
                    candidates: vec![],
                    failure_stage,
                    recognized_at,
                    subjects: vec![],
                    ..Default::default()
                },
                embedding: None,
                tags_by_plugin: Vec::new(),
            });
        }
    };

    let explicit_target = target_classifier_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(|s| match s {
            "birds_only" | "bird_trace_only" | "birdtrace_only" => "pitta.classifier.birdtrace",
            "all_species" | "bio_clip_only" | "bioclip_only" => "pitta.classifier.bioclip25",
            other => other,
        });

    let mut explicit_specialist_direct = false;
    let (mut active_general, active_specialists): (
        Option<&mut (dyn Classifier + 'static)>,
        &mut [Box<dyn Classifier>],
    ) = if let Some(target_id) = explicit_target {
        if general_classifier
            .as_ref()
            .is_some_and(|c| c.plugin_id() == target_id)
        {
            options.classifier_mode = ClassifierMode::BioClipOnly;
            (general_classifier, &mut [])
        } else if let Some(extra_idx) = extra_general_classifiers
            .iter()
            .position(|c| c.plugin_id() == target_id)
        {
            options.classifier_mode = ClassifierMode::BioClipOnly;
            (Some(extra_general_classifiers[extra_idx].as_mut()), &mut [])
        } else if let Some(spec_idx) = specialists
            .iter()
            .position(|s| s.plugin_id() == target_id)
        {
            let single_spec = &mut specialists[spec_idx..=spec_idx];
            if is_aves_only_specialist(single_spec[0].as_ref()) && !detectors.is_empty() {
                options.classifier_mode = ClassifierMode::BirdTraceOnly;
                (general_classifier, single_spec)
            } else {
                explicit_specialist_direct = true;
                options.classifier_mode = ClassifierMode::Auto;
                (None, single_spec)
            }
        } else {
            tracing::warn!(
                "[识别] 请求的分类模型 '{}' 未加载，回退已装配的可用分类模型",
                target_id
            );
            options.classifier_mode = ClassifierMode::Auto;
            if general_classifier.is_some() || !specialists.is_empty() {
                (general_classifier, specialists)
            } else if let Some(first_extra) = extra_general_classifiers.first_mut() {
                (Some(first_extra.as_mut()), &mut [])
            } else {
                (None, &mut [])
            }
        }
    } else {
        match options.classifier_mode {
            ClassifierMode::BioClipOnly => {
                if general_classifier.is_some() {
                    (general_classifier, &mut [])
                } else if let Some(first_extra) = extra_general_classifiers.first_mut() {
                    (Some(first_extra.as_mut()), &mut [])
                } else {
                    tracing::warn!("[识别] 已请求 BioClipOnly 但未加载通用分类器，回退已装配专精插件");
                    (None, specialists)
                }
            }
            ClassifierMode::BirdTraceOnly => {
                if specialists.is_empty() {
                    tracing::warn!("[识别] 已请求仅用专精分类器，但专精插件未加载，回退通用分类器");
                    if general_classifier.is_some() {
                        (general_classifier, &mut [])
                    } else {
                        (
                            extra_general_classifiers.first_mut().map(|c| c.as_mut()),
                            &mut [],
                        )
                    }
                } else {
                    (general_classifier, specialists)
                }
            }
            ClassifierMode::Auto => {
                if general_classifier.is_some() {
                    (general_classifier, specialists)
                } else if let Some(first_extra) = extra_general_classifiers.first_mut() {
                    (Some(first_extra.as_mut()), specialists)
                } else {
                    (None, specialists)
                }
            }
        }
    };
    let standalone_mode = active_general.is_none() && !active_specialists.is_empty();
    let mut standalone_guard = collect_standalone_guard(active_specialists);
    if explicit_specialist_direct {
        standalone_guard.min_confidence = 0.0;
        if detectors.is_empty() {
            standalone_guard.allow_whole_image_fallback = true;
        }
    }
    let has_coarse_verifier = active_general
        .as_ref()
        .is_some_and(|c| c.capabilities().can_verify_coarse)
        || active_specialists
            .iter()
            .any(|s| s.capabilities().can_verify_coarse);

    match mode {
        // ---- 手动框选模式：跳过检测，按分类器模式分类（Standalone 仍允许直通专精） ----
        RecognizeMode::Region(bbox) => {
            report_progress(on_progress, 0.2, "图片加载完成");
            report_progress(on_progress, 0.5, "分类中");
            let subject = classify_single_for_components(
                active_general.as_deref_mut(),
                active_specialists,
                catalog,
                &img,
                bbox,
                0,
                options.classifier_mode,
            );
            report_progress(on_progress, 0.85, "结果整理中");
            let mut rec = build_recognition(vec![subject], recognized_at);
            let embed_space = general_embed_space(active_general.as_deref());
            let (bif_margin, embedding) = finalize_embedding_opt(
                active_general.as_deref_mut(),
                &img,
                Some(bbox),
                &rec.recognized_at,
                capture_embedding,
            );
            attach_quality_metrics(&mut rec, &img, false, quality_scorer.as_deref_mut());
            let tags_by_plugin = run_taggers_after_recognition(
                &mut rec,
                tagger_engine.as_deref_mut(),
                &img,
                false,
                embedding.as_ref().map(|e| e.vector.as_slice()),
                embed_space.as_deref(),
                bif_margin,
            );
            Ok(RecognitionWithEmbedding {
                recognition: rec,
                embedding,
                tags_by_plugin,
            })
        }

        // ---- 焦点优先路径：以对焦点引导检测器紧致收敛主体框（未检出匹配主体时兜底回退对焦点 ROI） ----
        RecognizeMode::Auto {
            focus_override: Some(fp),
        } => {
            report_progress(on_progress, 0.1, "图片加载完成");
            report_progress(on_progress, 0.35, "对焦点定位");
            let raw_focus_bbox = focus_to_bbox(&fp);
            let score_floor = if !has_coarse_verifier && standalone_mode {
                standalone_guard.min_det_score
            } else {
                detect::SCORE_THRESHOLD
            };
            let bbox = refine_focus_bbox_with_detectors(
                detectors,
                &fp,
                raw_focus_bbox,
                &img,
                score_floor,
                standalone_mode,
                active_specialists,
                options.classifier_mode,
            )
            .unwrap_or(raw_focus_bbox);
            report_progress(on_progress, 0.5, "检测完成");
            report_progress(on_progress, 0.7, "分类中");
            let subject = classify_single_for_components(
                active_general.as_deref_mut(),
                active_specialists,
                catalog,
                &img,
                bbox,
                0,
                options.classifier_mode,
            );
            report_progress(on_progress, 0.85, "结果整理中");
            let mut rec = build_recognition(vec![subject], recognized_at);
            let embed_space = general_embed_space(active_general.as_deref());
            let (bif_margin, embedding) = finalize_embedding_opt(
                active_general.as_deref_mut(),
                &img,
                Some(bbox),
                &rec.recognized_at,
                capture_embedding,
            );
            attach_quality_metrics(&mut rec, &img, false, quality_scorer.as_deref_mut());
            let tags_by_plugin = run_taggers_after_recognition(
                &mut rec,
                tagger_engine.as_deref_mut(),
                &img,
                false,
                embedding.as_ref().map(|e| e.vector.as_slice()),
                embed_space.as_deref(),
                bif_margin,
            );
            Ok(RecognitionWithEmbedding {
                recognition: rec,
                embedding,
                tags_by_plugin,
            })
        }

        // ---- 全图多模型检测 → 按需切片检测 → 小裁片保护 + 批量分类 / Standalone 守卫 → 交叉验证 → 跨类去重 ----
        RecognizeMode::Auto {
            focus_override: None,
        } => {
            report_progress(on_progress, 0.1, "图片加载完成");

            let score_floor = if !has_coarse_verifier && standalone_mode {
                standalone_guard.min_det_score
            } else {
                detect::SCORE_THRESHOLD
            };

            let (img_w, img_h) = (img.width(), img.height());
            report_progress(on_progress, 0.35, "检测中");
            let full_raw = match detect::run_detectors_for_image(detectors, &img, score_floor) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("[识别] 检测系统错误: {e}");
                    let (status, failure_stage) =
                        stage_to_status(RecognitionFailureStage::Classification, false);
                    return Ok(RecognitionWithEmbedding {
                        recognition: Recognition {
                            status,
                            taxon: None,
                            class_index: None,
                            confidence: None,
                            bbox: None,
                            candidates: vec![],
                            failure_stage,
                            recognized_at,
                            subjects: vec![],
                            ..Default::default()
                        },
                        embedding: None,
                        tags_by_plugin: Vec::new(),
                    });
                }
            };
            let full_cand_limit = detect::MAX_CANDIDATES.max(options.effective_max_subjects(false));
            let mut full_dets = detect::pick_subjects_with_limit(&full_raw, full_cand_limit);
            let allow_all_standalone_classes = explicit_specialist_direct
                && active_specialists.len() == 1
                && specialist_has_empty_triggers(active_specialists[0].as_ref());
            if standalone_mode && !allow_all_standalone_classes {
                full_dets
                    .retain(|d| any_specialist_matches_class(active_specialists, d.class_name));
            }
            let bird_only_mode = options.classifier_mode == ClassifierMode::BirdTraceOnly
                && !active_specialists.is_empty();

            // 「仅鸟类」模式下，若整图已检出鸟框，则切片触发判定只看鸟框（避免旁边花/树叶凑够多框白触发切片）；
            // 若整图尚无鸟框，则沿用 full_dets（纯树林/空景仍触发 2×2 救场找远鸟，但特写单朵花/松鼠不无故切片）。
            let tile_trigger_dets: Vec<detect::DetectionResult>;
            let tile_trigger_slice: &[detect::DetectionResult] =
                if bird_only_mode && full_dets.iter().any(|d| d.class_name == "bird") {
                    tile_trigger_dets = full_dets
                        .iter()
                        .filter(|d| d.class_name == "bird")
                        .cloned()
                        .collect();
                    &tile_trigger_dets
                } else {
                    &full_dets
                };

            let full_dets_empty = full_dets.is_empty();
            // 按整图检测结果决定是否触发 2×2 / 3×3 切片检测（普通单鸟照返回 None，零额外耗时；
            // 无通用核验器的 Standalone 模式下，整图 0 框时不再触发 2×2 空框救场，防特写昆虫/叶片放大后误检）
            let skip_empty_standalone_rescue = standalone_mode
                && !has_coarse_verifier
                && full_dets_empty
                && options.tile_detection == detect::TileDetectionMode::Auto;
            let (mut detections, tiled) = if !detectors.is_empty()
                && !skip_empty_standalone_rescue
                && let Some(grid_n) = detect::choose_tile_grid(
                    img_w,
                    img_h,
                    tile_trigger_slice,
                    options.tile_detection,
                ) {
                report_progress(on_progress, 0.42, "切片检测中");
                let has_bird_specialist_det =
                    detectors.iter().any(|d| d.is_bird_specialist_detector());
                let only_bird_tiles = grid_n >= 3
                    && has_bird_specialist_det
                    && !full_dets.is_empty()
                    && full_dets.iter().all(|d| {
                        matches!(
                            d.class_name,
                            "bird" | "animal" | "mammal" | "plant" | "tree" | "grass" | "leaf"
                        )
                    });
                let dets = run_tiled_detection(
                    detectors,
                    only_bird_tiles,
                    &img,
                    base_name,
                    full_raw.clone(),
                    grid_n,
                    &options,
                    score_floor,
                );
                (dets, true)
            } else {
                (full_dets, false)
            };
            if standalone_mode && !allow_all_standalone_classes {
                detections
                    .retain(|d| any_specialist_matches_class(active_specialists, d.class_name));
            }
            let effective_max_subjects = options.effective_max_subjects(tiled);
            report_progress(on_progress, 0.5, "检测完成");

            let has_high_res_rescue_detector =
                detectors.iter().any(|d| d.rescue_input_size().is_some());
            let skip_standalone_empty_rescue = standalone_mode
                && !has_coarse_verifier
                && full_dets_empty
                && !options.rescue_scan.allow_standalone_empty
                && !has_high_res_rescue_detector;
            let can_classify_birds = active_general.is_some()
                || active_specialists
                    .iter()
                    .any(|s| specialist_matches_class(s.as_ref(), "bird"))
                || active_specialists.is_empty();
            let should_try_rescue = !detectors.is_empty()
                && can_classify_birds
                && !skip_standalone_empty_rescue
                && detect::should_trigger_rescue_scan(&detections, &options.rescue_scan);
            let mut rescue_executed = false;

            // 检测无框（或仅鸟类模式下无任何匹配专精触发类的框）→ 先尝试两段式小鸟/飞鸟补救扫描，仍无果再退回整图识别
            let has_effective_dets =
                if bird_only_mode || (standalone_mode && !allow_all_standalone_classes) {
                    detections
                        .iter()
                        .any(|d| any_specialist_matches_class(active_specialists, d.class_name))
                } else {
                    !detections.is_empty()
                };
            if !has_effective_dets {
                if should_try_rescue {
                    report_progress(on_progress, 0.62, "小鸟/飞鸟补救扫描中");
                    let rescued = run_two_stage_bird_rescue(
                        detectors,
                        active_general.as_deref_mut(),
                        active_specialists,
                        catalog,
                        &img,
                        base_name,
                        &options,
                        &[],
                    );
                    if !rescued.is_empty() {
                        report_progress(on_progress, 0.85, "结果整理中");
                        let primary_bbox = rescued.first().map(|s| s.bbox);
                        let mut rec = build_recognition(rescued, recognized_at);
                        let embed_space = general_embed_space(active_general.as_deref());
                        let (bif_margin, embedding) = finalize_embedding_opt(
                            active_general.as_deref_mut(),
                            &img,
                            primary_bbox,
                            &rec.recognized_at,
                            capture_embedding,
                        );
                        attach_quality_metrics(&mut rec, &img, true, quality_scorer.as_deref_mut());
                        let tags_by_plugin = run_taggers_after_recognition(
                            &mut rec,
                            tagger_engine.as_deref_mut(),
                            &img,
                            true,
                            embedding.as_ref().map(|e| e.vector.as_slice()),
                            embed_space.as_deref(),
                            bif_margin,
                        );
                        return Ok(RecognitionWithEmbedding {
                            recognition: rec,
                            embedding,
                            tags_by_plugin,
                        });
                    }
                }
                tracing::debug!("[识别] {base_name} 未检出有效主体，检查整图兜底策略");
                report_progress(on_progress, 0.5, "整图识别");
                let subjects = classify_whole_image_fallback_components(
                    active_general.as_deref_mut(),
                    active_specialists,
                    catalog,
                    &img,
                    options.classifier_mode,
                    &standalone_guard,
                );
                report_progress(on_progress, 0.85, "结果整理中");
                let mut rec = build_recognition(subjects, recognized_at);
                let embed_space = general_embed_space(active_general.as_deref());
                let (bif_margin, embedding) = finalize_embedding_opt(
                    active_general.as_deref_mut(),
                    &img,
                    None,
                    &rec.recognized_at,
                    capture_embedding,
                );
                attach_quality_metrics(&mut rec, &img, false, quality_scorer.as_deref_mut());
                let tags_by_plugin = run_taggers_after_recognition(
                    &mut rec,
                    tagger_engine.as_deref_mut(),
                    &img,
                    false,
                    embedding.as_ref().map(|e| e.vector.as_slice()),
                    embed_space.as_deref(),
                    bif_margin,
                );
                return Ok(RecognitionWithEmbedding {
                    recognition: rec,
                    embedding,
                    tags_by_plugin,
                });
            }

            // 小裁片保护 + 按能力组合批量分类
            report_progress(on_progress, 0.7, "分类中");
            let classified = classify_detections_for_components(
                active_general.as_deref_mut(),
                active_specialists,
                catalog,
                &img,
                &detections,
                options.min_crop_short_side,
                options.classifier_mode,
            );

            // 先交叉验证剔除粗类/细类不自洽与低分微小噪点框，再清理伴生枝叶背景 + 跨类去重 + 动态上限截断
            let det_classes: Vec<&str> = detections.iter().map(|d| d.class_name).collect();
            let det_scores: Vec<f32> = detections.iter().map(|d| d.raw_score).collect();
            let mut subjects = prune_subjects_with_options(
                classified,
                &det_classes,
                Some(&det_scores),
                bird_only_mode,
                effective_max_subjects,
            );

            // 两段式小鸟/飞鸟补救扫描：当第一阶段无鸟或最高鸟置信度低于阈值时，复用已解码图像做高分低阈值二次补救并经分类器守门确认
            if should_try_rescue {
                rescue_executed = true;
                report_progress(on_progress, 0.74, "小鸟/飞鸟补救扫描中");
                let rescued = run_two_stage_bird_rescue(
                    detectors,
                    active_general.as_deref_mut(),
                    active_specialists,
                    catalog,
                    &img,
                    base_name,
                    &options,
                    &subjects,
                );
                if !rescued.is_empty() {
                    subjects = merge_rescued_bird_subjects(
                        subjects,
                        rescued,
                        options.effective_max_subjects(tiled),
                    );
                }
            }

            // 交叉验证清空救场：整图框全被判为不自洽（如仅框出树冠但图中有鸟）且尚未切片时，
            // 在 Auto 模式且图边 ≥ 640px 下补跑一次 2×2 切片，仍无主体才退回整图识别。
            if subjects.is_empty()
                && !tiled
                && !rescue_executed
                && !detectors.is_empty()
                && !(standalone_mode && !has_coarse_verifier && detections.is_empty())
                && options.tile_detection == detect::TileDetectionMode::Auto
                && img_w.max(img_h) >= detect::TILE_RESCUE_MIN_SIDE
            {
                tracing::debug!(
                    "[识别] {base_name} 整图 {} 框未通过交叉验证，触发 2×2 切片救场",
                    detections.len()
                );
                report_progress(on_progress, 0.76, "切片检测中");
                let mut rescue_dets = run_tiled_detection(
                    detectors,
                    false,
                    &img,
                    base_name,
                    full_raw,
                    2,
                    &options,
                    score_floor,
                );
                if standalone_mode {
                    rescue_dets
                        .retain(|d| any_specialist_matches_class(active_specialists, d.class_name));
                }
                if !rescue_dets.is_empty() {
                    let rescue_classified = classify_detections_for_components(
                        active_general.as_deref_mut(),
                        active_specialists,
                        catalog,
                        &img,
                        &rescue_dets,
                        options.min_crop_short_side,
                        options.classifier_mode,
                    );
                    let rescue_classes: Vec<&str> =
                        rescue_dets.iter().map(|d| d.class_name).collect();
                    let rescue_scores: Vec<f32> = rescue_dets.iter().map(|d| d.raw_score).collect();
                    subjects = prune_subjects_with_options(
                        rescue_classified,
                        &rescue_classes,
                        Some(&rescue_scores),
                        bird_only_mode,
                        options.effective_max_subjects(true),
                    );
                }
            }

            if subjects.is_empty() {
                tracing::debug!(
                    "[识别] {base_name} 的 {} 个检测框全部未通过交叉验证，检查整图兜底策略",
                    detections.len()
                );
                report_progress(on_progress, 0.8, "整图识别");
                let fallback_subjects = classify_whole_image_fallback_components(
                    active_general.as_deref_mut(),
                    active_specialists,
                    catalog,
                    &img,
                    options.classifier_mode,
                    &standalone_guard,
                );
                report_progress(on_progress, 0.85, "结果整理中");
                let mut rec = build_recognition(fallback_subjects, recognized_at);
                let embed_space = general_embed_space(active_general.as_deref());
                let (bif_margin, embedding) = finalize_embedding_opt(
                    active_general.as_deref_mut(),
                    &img,
                    None,
                    &rec.recognized_at,
                    capture_embedding,
                );
                attach_quality_metrics(&mut rec, &img, false, quality_scorer.as_deref_mut());
                let tags_by_plugin = run_taggers_after_recognition(
                    &mut rec,
                    tagger_engine.as_deref_mut(),
                    &img,
                    false,
                    embedding.as_ref().map(|e| e.vector.as_slice()),
                    embed_space.as_deref(),
                    bif_margin,
                );
                return Ok(RecognitionWithEmbedding {
                    recognition: rec,
                    embedding,
                    tags_by_plugin,
                });
            }

            report_progress(on_progress, 0.85, "结果整理中");
            let primary_bbox = subjects.first().map(|s| s.bbox);
            let primary_det_is_bird = primary_bbox.is_some_and(|pb| {
                detections
                    .iter()
                    .any(|d| d.class_name == "bird" && detect::iou(&d.bbox, &pb) >= 0.7)
            });
            let mut rec = build_recognition(subjects, recognized_at);
            let embed_space = general_embed_space(active_general.as_deref());
            let (bif_margin, embedding) = finalize_embedding_opt(
                active_general.as_deref_mut(),
                &img,
                primary_bbox,
                &rec.recognized_at,
                capture_embedding,
            );
            attach_quality_metrics(
                &mut rec,
                &img,
                primary_det_is_bird,
                quality_scorer.as_deref_mut(),
            );
            let tags_by_plugin = run_taggers_after_recognition(
                &mut rec,
                tagger_engine.as_deref_mut(),
                &img,
                primary_det_is_bird,
                embedding.as_ref().map(|e| e.vector.as_slice()),
                embed_space.as_deref(),
                bif_margin,
            );
            Ok(RecognitionWithEmbedding {
                recognition: rec,
                embedding,
                tags_by_plugin,
            })
        }
    }
}

/// 运行 `grid_n × grid_n` 切片检测，合并整图与全部切片原始候选并做跨片去重。
#[allow(clippy::too_many_arguments)]
fn run_tiled_detection(
    detectors: &mut [Box<dyn Detector>],
    only_bird_specialist: bool,
    img: &DynamicImage,
    base_name: &str,
    mut all_candidates: Vec<detect::Candidate>,
    grid_n: u32,
    options: &RecognizeOptions,
    score_floor: f32,
) -> Vec<detect::DetectionResult> {
    let (img_w, img_h) = (img.width(), img.height());
    let tiles = detect::generate_tile_grid(img_w, img_h, grid_n, detect::DEFAULT_TILE_OVERLAP);
    tracing::debug!(
        "[识别] {base_name} 触发 {grid_n}×{grid_n} 切片检测（整图原始 {} 候选，源图 {}×{}，only_bird_specialist={only_bird_specialist}）",
        all_candidates.len(),
        img_w,
        img_h,
    );
    for tile in tiles {
        match detect::run_detectors_tile_for_image(
            detectors,
            only_bird_specialist,
            img,
            tile,
            img_w,
            img_h,
            score_floor,
        ) {
            Ok(mapped) => all_candidates.extend(mapped),
            Err(e) => {
                tracing::warn!("[识别] {base_name} 切片 {:?} 检测失败，跳过该片: {e}", tile);
            }
        }
    }
    let tiled_cand_limit =
        detect::TILED_MAX_CANDIDATES.max(options.effective_max_subjects(true) * 2);
    detect::pick_subjects_with_limit(&all_candidates, tiled_cand_limit)
}

/// 分类器不可用时的两段式补救优雅降级：丢弃 `kite`/`airplane` 等弱候选，
/// 仅接受高分重扫中 `score >= no_classifier_min_bird_score` 的鸟类达标框。
fn degrade_rescue_without_classifier(
    candidates: &[detect::RescueCandidate],
    config: &detect::RescueScanConfig,
    max_subjects: usize,
) -> Vec<SubjectRecognition> {
    let min_score = if config.no_classifier_min_bird_score.is_finite() {
        config.no_classifier_min_bird_score.clamp(0.0, 1.0)
    } else {
        detect::DEFAULT_RESCUE_NO_CLASSIFIER_MIN_BIRD_SCORE
    };
    candidates
        .iter()
        .filter(|c| c.kind.is_bird() && c.score >= min_score)
        .take(max_subjects.max(1))
        .enumerate()
        .map(|(i, c)| SubjectRecognition {
            index: i as u32,
            bbox: c.bbox,
            taxon: None,
            class_index: None,
            confidence: None,
            candidates: Vec::new(),
            failure: RecognitionFailureStage::Classification,
            source: SubjectSource::Auto,
            verified: false,
            backend: None,
        })
        .collect()
}

/// 判断单条补救分类结果是否通过分类器守门确认（属于鸟纲 `Aves` 且 `top1 >= 门槛`）。
fn passes_rescue_classifier_gate(subj: &SubjectRecognition, min_conf_pct: f32) -> bool {
    subj.failure == RecognitionFailureStage::None
        && is_bird_taxon(subj.taxon.as_ref())
        && subj
            .confidence
            .is_some_and(|c| c.is_finite() && c >= min_conf_pct)
}

/// 两段式小鸟/飞鸟补救扫描与分类器守门确认（复用同一张已解码图像 `img`）：
/// - 高分辨率、低置信度重扫（兼顾天空远景小飞鸟被误检为 `kite`/`airplane` 等弱候选）；
/// - 分类器可用时，送入分类器守门确认（必须为鸟纲且 `top1 >= classifier_gate_min_prob`，默认 `0.10`）；
/// - 分类器不可用（未加载或运行时全部异常）时优雅降级：丢弃弱空中候选，仅保留高分重扫达标的鸟类框。
#[allow(clippy::too_many_arguments)]
fn run_two_stage_bird_rescue(
    detectors: &mut [Box<dyn Detector>],
    mut general_classifier: Option<&mut (dyn Classifier + 'static)>,
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    img: &DynamicImage,
    base_name: &str,
    options: &RecognizeOptions,
    existing_subjects: &[SubjectRecognition],
) -> Vec<SubjectRecognition> {
    let config = &options.rescue_scan;
    if !config.enabled || detectors.is_empty() {
        return Vec::new();
    }

    let raw_rescue = match detect::run_rescue_detectors_for_image(detectors, img, config) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("[识别] {base_name} 两段式补救检测异常，跳过补救: {e}");
            return Vec::new();
        }
    };
    let max_cands = detect::TILED_MAX_CANDIDATES.max(options.effective_max_subjects(true) * 2);
    let picked = detect::pick_rescue_candidates(&raw_rescue, config, max_cands);
    if picked.is_empty() {
        return Vec::new();
    }

    // 跳过已被已有确认鸟类主体覆盖的重复框，避免重复分类
    let candidates: Vec<detect::RescueCandidate> = picked
        .into_iter()
        .filter(|c| {
            !existing_subjects.iter().any(|s| {
                s.failure == RecognitionFailureStage::None
                    && is_bird_taxon(s.taxon.as_ref())
                    && detect::iou(&s.bbox, &c.bbox) >= detect::DUP_IOU_THRESHOLD
            })
        })
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }

    let max_out = options.effective_max_subjects(true);
    let min_conf_pct = config.classifier_gate_min_confidence_pct();
    let has_general = general_classifier.is_some();
    let bird_specialist_idx = specialists
        .iter()
        .enumerate()
        .filter(|(_, s)| specialist_matches_class(s.as_ref(), "bird"))
        .max_by_key(|(_, s)| specialist_priority(s.as_ref()))
        .map(|(idx, _)| idx);

    if !has_general && bird_specialist_idx.is_none() {
        tracing::debug!(
            "[识别] {base_name} 补救扫描无可用分类器，优雅降级仅保留达标鸟类框（候选 {} 个）",
            candidates.len()
        );
        return degrade_rescue_without_classifier(&candidates, config, max_out);
    }

    let bboxes: Vec<BBox> = candidates.iter().map(|c| c.bbox).collect();
    let mut gated: Vec<SubjectRecognition> = Vec::new();
    let mut any_classifier_ok = false;

    if let Some(general) = general_classifier.as_deref_mut() {
        let gen_plugin_id = general.plugin_id().to_string();
        let gen_results = general.classify_batch(catalog, img, &bboxes);
        let mut refine_slots: Vec<(usize, BBox, SubjectRecognition)> = Vec::new();

        for (slot, (cand, res)) in candidates.iter().zip(gen_results.into_iter()).enumerate() {
            if res.is_ok() {
                any_classifier_ok = true;
            }
            let gen_subj = classified_to_subject_with_backend(
                slot as u32,
                cand.bbox,
                res,
                Some(&gen_plugin_id),
            );
            // 弱空中候选（kite/airplane）或低分鸟框均需先确认属于鸟纲 Aves
            if !is_bird_taxon(gen_subj.taxon.as_ref()) {
                continue;
            }
            if options.classifier_mode != ClassifierMode::BioClipOnly
                && bird_specialist_idx.is_some()
            {
                refine_slots.push((slot, cand.bbox, gen_subj));
            } else if passes_rescue_classifier_gate(&gen_subj, min_conf_pct) {
                gated.push(gen_subj);
            }
        }

        if let Some(spec_idx) = bird_specialist_idx
            && !refine_slots.is_empty()
        {
            let spec = specialists[spec_idx].as_mut();
            let spec_plugin_id = spec.plugin_id().to_string();
            let refine_bboxes: Vec<BBox> = refine_slots.iter().map(|(_, b, _)| *b).collect();
            let spec_results = spec.classify_batch(catalog, img, &refine_bboxes);
            for ((slot, bbox, fallback_gen), res) in
                refine_slots.into_iter().zip(spec_results.into_iter())
            {
                match res {
                    Ok(c) if c.taxon.is_some() => {
                        any_classifier_ok = true;
                        let subj = classified_to_subject_with_backend(
                            slot as u32,
                            bbox,
                            Ok(c),
                            Some(&spec_plugin_id),
                        );
                        if passes_rescue_classifier_gate(&subj, min_conf_pct) {
                            gated.push(subj);
                        }
                    }
                    Ok(_) => {
                        any_classifier_ok = true;
                        if passes_rescue_classifier_gate(&fallback_gen, min_conf_pct) {
                            gated.push(fallback_gen);
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            "[识别] {base_name} 补救候选 {slot} 专精分类失败，回退通用分类器结论: {e}"
                        );
                        if passes_rescue_classifier_gate(&fallback_gen, min_conf_pct) {
                            gated.push(fallback_gen);
                        }
                    }
                }
            }
        }
    } else if let Some(spec_idx) = bird_specialist_idx {
        let spec = specialists[spec_idx].as_mut();
        let spec_plugin_id = spec.plugin_id().to_string();
        let spec_results = spec.classify_batch(catalog, img, &bboxes);
        for (slot, (cand, res)) in candidates.iter().zip(spec_results.into_iter()).enumerate() {
            if res.is_ok() {
                any_classifier_ok = true;
            }
            let subj = classified_to_subject_with_backend(
                slot as u32,
                cand.bbox,
                res,
                Some(&spec_plugin_id),
            );
            if passes_rescue_classifier_gate(&subj, min_conf_pct) {
                gated.push(subj);
            }
        }
    }

    // 分类器运行时全部异常（视同分类器不可用）→ 优雅降级，仅接受达标鸟框
    if !any_classifier_ok {
        tracing::warn!("[识别] {base_name} 补救扫描分类器运行时不可用，优雅降级仅保留达标鸟类框");
        return degrade_rescue_without_classifier(&candidates, config, max_out);
    }

    dedup_and_cap_subjects_with_limit(gated, max_out)
}

/// 将二次补救确认的鸟类主体合并进第一阶段主体列表（保留第一阶段非重叠主体，去重并重排序号）。
fn merge_rescued_bird_subjects(
    mut existing: Vec<SubjectRecognition>,
    rescued: Vec<SubjectRecognition>,
    max_subjects: usize,
) -> Vec<SubjectRecognition> {
    existing.extend(rescued);
    dedup_and_cap_subjects_with_limit(existing, max_subjects)
}

/// 分类后主体裁剪（默认上限 [`detect::MAX_SUBJECTS`] = 8）。
#[cfg(test)]
fn prune_subjects(
    subjects: Vec<SubjectRecognition>,
    det_classes: &[&str],
) -> Vec<SubjectRecognition> {
    prune_subjects_with_limit(subjects, det_classes, detect::MAX_SUBJECTS)
}

/// 分类后主体裁剪：先交叉验证剔除误检框，再剔除伴生枝叶背景（仅当存在经验证的脊椎动物主体时），
/// 最后做跨类 IoU/包含去重 + 截断到 `max_subjects` + 连续重排 `index`。
///
/// 顺序不可颠倒：如果先跨类去重，同一位置的高分误检框（例如 `bird 0.72` 实为植物）
/// 会先把低分真框（`flower 0.65`）顶掉，随后误检框又被交叉验证丢弃，导致真框丢失。
#[cfg(test)]
fn prune_subjects_with_limit(
    subjects: Vec<SubjectRecognition>,
    det_classes: &[&str],
    max_subjects: usize,
) -> Vec<SubjectRecognition> {
    prune_subjects_with_options(subjects, det_classes, None, false, max_subjects)
}

/// 带检测分数与「仅鸟类」过滤选项的分类后主体裁剪。
fn prune_subjects_with_options(
    subjects: Vec<SubjectRecognition>,
    det_classes: &[&str],
    det_scores: Option<&[f32]>,
    bird_only: bool,
    max_subjects: usize,
) -> Vec<SubjectRecognition> {
    let validated_pairs =
        cross_validate_subject_pairs(subjects, det_classes, det_scores, bird_only);
    let cleaned = filter_incidental_foliage_backdrop(validated_pairs);
    dedup_and_cap_subjects_with_limit(cleaned, max_subjects)
}

/// 候选框交叉验证（保留对应检测粗类，供后续伴生枝叶清理使用）。
fn cross_validate_subject_pairs<'a>(
    subjects: Vec<SubjectRecognition>,
    det_classes: &[&'a str],
    det_scores: Option<&[f32]>,
    bird_only: bool,
) -> Vec<(SubjectRecognition, &'a str)> {
    let mut kept = Vec::with_capacity(subjects.len());
    for (idx, (subject, &det_class)) in subjects.into_iter().zip(det_classes.iter()).enumerate() {
        if bird_only && det_class != "bird" {
            continue;
        }
        // 前置核验明确过滤的槽位（无物种/类别/置信度且无故障阶段，如仅鸟类模式跳过的非鸟框、
        // 或 BioCLIP 低相似度拒绝的伪鸟背景框）直接丢弃。
        if subject.taxon.is_none()
            && subject.class_index.is_none()
            && subject.confidence.is_none()
            && subject.failure == RecognitionFailureStage::None
        {
            continue;
        }
        let det_score = det_scores.and_then(|s| s.get(idx).copied());
        // 极小裁片跳过分类（taxon == None && failure == Detection）时，
        // 仅保留高置信检测框（>= 0.50），低分微小碎片多为切片放大的枝叶/光斑噪点，直接丢弃。
        if subject.taxon.is_none()
            && subject.failure == RecognitionFailureStage::Detection
            && det_score.is_some_and(|s| s < TINY_CROP_KEEP_MIN_SCORE)
        {
            tracing::debug!(
                "[识别] 丢弃低分极小裁片: 检测器={det_class} score={:.2} bbox={:?}",
                det_score.unwrap_or(0.0),
                subject.bbox
            );
            continue;
        }
        let consistent = subject
            .taxon
            .as_ref()
            .map_or(true, |t| detect::class_is_consistent(det_class, &t.ranks));
        if consistent {
            kept.push((subject, det_class));
        } else {
            let latin = subject
                .taxon
                .as_ref()
                .map(|t| t.latin_name.clone())
                .unwrap_or_default();
            tracing::debug!(
                "[识别] 交叉验证丢弃误检框: 检测器={det_class} 分类器={latin} bbox={:?}",
                subject.bbox
            );
        }
    }
    for (i, (subject, _)) in kept.iter_mut().enumerate() {
        subject.index = i as u32;
    }
    kept
}

/// 当画面中已确认存在鸟/哺乳/爬行等动物主体时，丢弃伴生生境植被（`plant` / `tree` / `grass` / `leaf`），
/// 避免拍鸟图把背景草丛/芦苇/树枝混入校核主体列表；`flower` / `fruit` / `insect` 等前景主体不受影响。
/// 必须在交叉验证**之后**调用，防止植物图上的误检鸟框把真植物误杀。
fn filter_incidental_foliage_backdrop(
    pairs: Vec<(SubjectRecognition, &str)>,
) -> Vec<SubjectRecognition> {
    let has_verified_vertebrate = pairs.iter().any(|(s, cls)| {
        s.taxon.is_some()
            && matches!(
                *cls,
                "bird" | "animal" | "mammal" | "reptile" | "amphibian" | "fish"
            )
    });
    if !has_verified_vertebrate {
        return pairs.into_iter().map(|(s, _)| s).collect();
    }
    let filtered: Vec<SubjectRecognition> = pairs
        .into_iter()
        .filter(|(_, cls)| !matches!(*cls, "plant" | "tree" | "grass" | "leaf"))
        .map(|(s, _)| s)
        .collect();
    filtered
}

/// 候选框交叉验证：丢掉「检测器粗类与分类器细类不自洽」的误检框，并把 index 重排成连续。
#[cfg(test)]
fn cross_validate_subjects(
    subjects: Vec<SubjectRecognition>,
    det_classes: &[&str],
) -> Vec<SubjectRecognition> {
    cross_validate_subject_pairs(subjects, det_classes, None, false)
        .into_iter()
        .map(|(s, _)| s)
        .collect()
}

/// 跨类 IoU 去重 + 截断到默认 [`detect::MAX_SUBJECTS`]（8）。
#[cfg(test)]
fn dedup_and_cap_subjects(subjects: Vec<SubjectRecognition>) -> Vec<SubjectRecognition> {
    dedup_and_cap_subjects_with_limit(subjects, detect::MAX_SUBJECTS)
}

/// 跨类 IoU/包含去重（阈值 [`detect::DUP_IOU_THRESHOLD`]）+ 截断到 `max_subjects` + 连续重排 `index`。
///
/// 输入按检测置信度降序排列：高分框优先保留，与已保留框重叠 ≥ 0.5 或被严格包含的小局部框跳过。
fn dedup_and_cap_subjects_with_limit(
    subjects: Vec<SubjectRecognition>,
    max_subjects: usize,
) -> Vec<SubjectRecognition> {
    let limit = max_subjects.max(1);
    let mut kept: Vec<SubjectRecognition> = Vec::with_capacity(subjects.len().min(limit));
    for subject in subjects {
        if kept.len() >= limit {
            break;
        }
        let area_s = detect::bbox_area(subject.bbox);
        if kept.iter().any(|k| {
            detect::iou(&k.bbox, &subject.bbox) >= detect::DUP_IOU_THRESHOLD
                || (area_s < detect::bbox_area(k.bbox) * 0.65
                    && detect::ioa_smaller(&k.bbox, &subject.bbox) >= 0.85)
        }) {
            continue;
        }
        kept.push(subject);
    }
    for (i, subject) in kept.iter_mut().enumerate() {
        subject.index = i as u32;
    }
    kept
}

/// 判断物种结论是否属于鸟纲（`ranks[2] == "Aves"`）。
fn is_bird_taxon(taxon: Option<&photo_domain::TaxonMatch>) -> bool {
    taxon.is_some_and(|t| t.ranks.get(2).is_some_and(|c| c == "Aves"))
}

/// 判断 BioCLIP 2 的核验结果是否确认为有效鸟类：
/// 必须落在鸟纲（`Aves`），且余弦相似度达到 [`BIOCLIP_BIRD_VERIFY_MIN_CONFIDENCE`]（50%），
/// 防止纯背景/噪点在无背景类的 BioCLIP 中低分落入水鸟/林鸟后被放行。
fn is_verified_bird_by_bioclip(subj: &SubjectRecognition) -> bool {
    is_bird_taxon(subj.taxon.as_ref())
        && subj
            .confidence
            .is_none_or(|c| c >= BIOCLIP_BIRD_VERIFY_MIN_CONFIDENCE)
}

/// 构造“前置核验已明确过滤”的占位主体（`taxon: None` 且 `failure: None`），
/// 供下游 `cross_validate_subject_pairs` 统一剔除，不会画框上屏。
fn filtered_out_subject(index: u32, bbox: BBox) -> SubjectRecognition {
    SubjectRecognition {
        index,
        bbox,
        taxon: None,
        class_index: None,
        confidence: None,
        candidates: vec![],
        failure: RecognitionFailureStage::None,
        source: SubjectSource::Auto,
        verified: false,
        backend: None,
    }
}

/// 判断第 `idx` 个检测框是否可直接 1-pass 分流到专职鸟类分类器（BirdTrace）：
/// - 必须是 `"bird"` 且检测分数 ≥ [`BIRD_SPECIALIST_DIRECT_MIN_SCORE`]（0.60）
/// - 不得与任何非鸟框（含花/果/树/叶/草/虫/哺乳/蘑菇等）显著重叠（IoU ≥ 0.35）
///
/// 不满足上述条件的中低分或歧义 `"bird"` 框先由 BioCLIP 2 裁定粗类，确认为 `Aves` 且相似度达标后再交 BirdTrace 精认；
/// 这样既让正常清晰鸟框免去双模型耗时，又绝不让误检树叶/花果/虫/松鼠绕过交叉验证。
fn should_route_direct_to_bird_specialist(
    detections: &[detect::DetectionResult],
    idx: usize,
) -> bool {
    let Some(det) = detections.get(idx) else {
        return false;
    };
    if det.class_name != "bird" || det.raw_score < BIRD_SPECIALIST_DIRECT_MIN_SCORE {
        return false;
    }
    let has_conflicting_non_bird = detections.iter().enumerate().any(|(j, other)| {
        j != idx
            && !matches!(other.class_name, "bird" | "animal")
            && detect::iou(&det.bbox, &other.bbox) >= BIRD_SPECIALIST_CONFLICT_IOU
    });
    !has_conflicting_non_bird
}

/// 带可选 BirdTrace 分流的多主体批量分类（含小裁片保护，兼容 `Auto` 与 `BirdTraceOnly`）：
/// - 未启用 `bird_classifier` 时回退 BioCLIP 2；
/// - 启用 `bird_classifier` 时：
///   1. 若 `bird_only == true`（仅鸟类模式），非 `"bird"` 框仅作为冲突检测上下文、跳过推理直接滤除；
///   2. 高分干净 `"bird"` 框直通 BirdTrace（1-pass，更快更准；置信度 `< 85%` 时补做 BioCLIP 2 鸟纲核验，推理异常自动回退 BioCLIP 2）；
///   3. 其余待分类框（`Auto` 下的非鸟框 + 中低分/冲突 `"bird"` 框 + 低置信回验框）批量送 BioCLIP 2；
///   4. 经 BioCLIP 2 确认为 `Aves` 且余弦相似度达标（≥ 50%）的 `"bird"` 框交 BirdTrace 精认，否则交由交叉验证丢弃。
#[cfg(test)]
fn classify_detections_batch_guarded(
    classifier: &mut dyn Classifier,
    bird_classifier: Option<&mut (dyn Classifier + 'static)>,
    catalog: &CatalogDb,
    img: &DynamicImage,
    detections: &[detect::DetectionResult],
    min_crop_short_side: u32,
) -> Vec<SubjectRecognition> {
    classify_detections_batch_guarded_inner(
        classifier,
        bird_classifier,
        catalog,
        img,
        detections,
        min_crop_short_side,
        false,
    )
}

fn classify_detections_batch_guarded_inner(
    classifier: &mut dyn Classifier,
    bird_classifier: Option<&mut (dyn Classifier + 'static)>,
    catalog: &CatalogDb,
    img: &DynamicImage,
    detections: &[detect::DetectionResult],
    min_crop_short_side: u32,
    bird_only: bool,
) -> Vec<SubjectRecognition> {
    let Some(bc) = bird_classifier else {
        let bboxes: Vec<BBox> = detections.iter().map(|d| d.bbox).collect();
        return classify_subjects_batch_guarded(
            classifier,
            catalog,
            img,
            &bboxes,
            min_crop_short_side,
        );
    };

    let (img_w, img_h) = (img.width(), img.height());
    let guard_active =
        min_crop_short_side > 0 && img_w.min(img_h) >= min_crop_short_side.saturating_mul(4);
    let mut out: Vec<Option<SubjectRecognition>> = (0..detections.len()).map(|_| None).collect();
    let mut direct_bird_slots = Vec::new();
    let mut direct_bird_bboxes = Vec::new();
    let mut general_slots = Vec::new();
    let mut general_bboxes = Vec::new();
    let mut birdtrace_fallback_slots = std::collections::HashSet::new();
    // 直通 BirdTrace 但置信度低于 `BIRD_SPECIALIST_VERIFY_BELOW_CONFIDENCE` 的暂存结果：
    // 一并送入 BioCLIP 2 批量核验是否为 `Aves` 且相似度达标，通过则保留 BirdTrace 精认，否则剔除误检框。
    let mut pending_verify_birdtrace: std::collections::HashMap<usize, SubjectRecognition> =
        std::collections::HashMap::new();

    for (i, det) in detections.iter().enumerate() {
        let bbox = det.bbox;
        if bird_only && det.class_name != "bird" {
            out[i] = Some(filtered_out_subject(i as u32, bbox));
            continue;
        }
        if guard_active && crop::is_crop_too_small(img_w, img_h, bbox, min_crop_short_side) {
            let (cw, ch) = crop::crop_pixel_dimensions(img_w, img_h, bbox);
            tracing::debug!(
                "[识别] 主体 {i} 裁片过小 ({cw}×{ch}px < {min_crop_short_side}px)，跳过分类转待复核"
            );
            out[i] = Some(SubjectRecognition {
                index: i as u32,
                bbox,
                taxon: None,
                class_index: None,
                confidence: None,
                candidates: vec![],
                failure: RecognitionFailureStage::Detection,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            });
        } else if should_route_direct_to_bird_specialist(detections, i) {
            direct_bird_slots.push(i);
            direct_bird_bboxes.push(bbox);
        } else {
            general_slots.push(i);
            general_bboxes.push(bbox);
        }
    }

    // 1. 高分干净鸟框直通 BirdTrace；低置信结论转入 BioCLIP 鸟纲核验，推理异常时无缝回退 BioCLIP 2
    if !direct_bird_bboxes.is_empty() {
        let bc_plugin_id = bc.plugin_id().to_string();
        let verify_below = bc.verify_below_confidence();
        let bt_results = bc.classify_batch(catalog, img, &direct_bird_bboxes);
        for ((slot, bbox), res) in direct_bird_slots
            .into_iter()
            .zip(direct_bird_bboxes.into_iter())
            .zip(bt_results.into_iter())
        {
            match res {
                Ok(c) if c.taxon.is_some() => {
                    let conf = c.confidence.unwrap_or(0.0);
                    let subj = classified_to_subject_with_backend(
                        slot as u32,
                        bbox,
                        Ok(c),
                        Some(&bc_plugin_id),
                    );
                    if conf >= verify_below {
                        out[slot] = Some(subj);
                    } else {
                        tracing::debug!(
                            "[识别] BirdTrace 主体 {slot} 置信度偏低 ({conf:.1}% < {verify_below:.0}%)，补做 BioCLIP 鸟纲核验"
                        );
                        pending_verify_birdtrace.insert(slot, subj);
                        general_slots.push(slot);
                        general_bboxes.push(bbox);
                    }
                }
                Ok(_) => {
                    tracing::warn!("[识别] BirdTrace 主体 {slot} 未映射到物种，回退 BioCLIP 2");
                    birdtrace_fallback_slots.insert(slot);
                    general_slots.push(slot);
                    general_bboxes.push(bbox);
                }
                Err(e) => {
                    tracing::warn!("[识别] BirdTrace 主体 {slot} 推理异常，回退 BioCLIP 2: {e}");
                    birdtrace_fallback_slots.insert(slot);
                    general_slots.push(slot);
                    general_bboxes.push(bbox);
                }
            }
        }
    }

    // 2. 非鸟框 + 中低分/冲突鸟框 + 低置信待核验框 + BirdTrace 回退框统一送 BioCLIP 2 批量推理
    if !general_bboxes.is_empty() {
        let bio_plugin_id = classifier.plugin_id().to_string();
        let bio_results = classifier.classify_batch(catalog, img, &general_bboxes);
        let mut refine_slots = Vec::new();
        let mut refine_bboxes = Vec::new();
        for ((slot, bbox), res) in general_slots
            .into_iter()
            .zip(general_bboxes.into_iter())
            .zip(bio_results.into_iter())
        {
            let bio_subj =
                classified_to_subject_with_backend(slot as u32, bbox, res, Some(&bio_plugin_id));
            if let Some(bt_subj) = pending_verify_birdtrace.remove(&slot) {
                // 低置信直通 BirdTrace 核验：BioCLIP 确认为鸟纲且相似度达标则保留 BirdTrace 精认；
                // 若 BioCLIP 判为非鸟（花/叶/虫等）或相似度过低，交由下游剔除误检框。
                if is_verified_bird_by_bioclip(&bio_subj) {
                    out[slot] = Some(bt_subj);
                } else {
                    tracing::debug!(
                        "[识别] BirdTrace 主体 {slot} 未通过 BioCLIP 鸟纲核验（BioCLIP={:?}, conf={:?}），交由交叉验证过滤",
                        bio_subj.taxon.as_ref().map(|t| t.latin_name.as_str()),
                        bio_subj.confidence
                    );
                    if is_bird_taxon(bio_subj.taxon.as_ref()) {
                        out[slot] = Some(filtered_out_subject(slot as u32, bbox));
                    } else {
                        out[slot] = Some(bio_subj);
                    }
                }
                continue;
            }
            // 中低分/冲突鸟框经 BioCLIP 确认为 Aves 且相似度达标后，再交 BirdTrace 精认；
            // 若 BioCLIP 虽判 Aves 但相似度低于门槛，视作低置信背景误检滤除。
            if !birdtrace_fallback_slots.contains(&slot) && detections[slot].class_name == "bird" {
                if is_verified_bird_by_bioclip(&bio_subj) {
                    refine_slots.push(slot);
                    refine_bboxes.push(bbox);
                    out[slot] = Some(bio_subj);
                } else if is_bird_taxon(bio_subj.taxon.as_ref()) {
                    tracing::debug!(
                        "[识别] 鸟框主体 {slot} BioCLIP 相似度过低 ({:?} < {BIOCLIP_BIRD_VERIFY_MIN_CONFIDENCE:.0}%)，按误检滤除",
                        bio_subj.confidence
                    );
                    out[slot] = Some(filtered_out_subject(slot as u32, bbox));
                } else {
                    out[slot] = Some(bio_subj);
                }
            } else {
                out[slot] = Some(bio_subj);
            }
        }

        // 3. 对经 BioCLIP 验证为鸟纲的低分/冲突鸟框执行 BirdTrace 精认（失败保留 BioCLIP 结论）
        if !refine_bboxes.is_empty() {
            let bc_plugin_id = bc.plugin_id().to_string();
            let refined = bc.classify_batch(catalog, img, &refine_bboxes);
            for ((slot, bbox), res) in refine_slots
                .into_iter()
                .zip(refine_bboxes.into_iter())
                .zip(refined.into_iter())
            {
                match res {
                    Ok(c) if c.taxon.is_some() => {
                        out[slot] = Some(classified_to_subject_with_backend(
                            slot as u32,
                            bbox,
                            Ok(c),
                            Some(&bc_plugin_id),
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(
                            "[识别] BirdTrace 精认主体 {slot} 失败，保留 BioCLIP 2 结论: {e}"
                        );
                    }
                }
            }
        }
    }

    out.into_iter()
        .enumerate()
        .map(|(i, item)| {
            item.unwrap_or_else(|| {
                classified_to_subject(
                    i as u32,
                    detections[i].bbox,
                    Err(RecognizeError::ClassificationOutputEmpty),
                )
            })
        })
        .collect()
}

/// 多主体批量分类（含小裁片保护）：
/// - 正常尺寸图片（短边 ≥ `min_crop_short_side * 4`）中，原始框像素短边 `< min_crop_short_side` 的
///   极小裁片跳过 BioCLIP 推理，产出 `failure = Detection`（业务层「主体过小待复核」，不与
///   `Classification` 系统推理异常混淆），避免低像素裁片产出高自信误判；
/// - 极小缩略图本身（如 75×75px）不做像素绝对值拦截，直接正常分类；
/// - 其余合格裁片一次性送入 `classifier.classify_batch`，单框失败不影响其余主体，
///   按原输入顺序合并返回。
fn classify_subjects_batch_guarded(
    classifier: &mut dyn Classifier,
    catalog: &CatalogDb,
    img: &DynamicImage,
    bboxes: &[BBox],
    min_crop_short_side: u32,
) -> Vec<SubjectRecognition> {
    let (img_w, img_h) = (img.width(), img.height());
    let guard_active =
        min_crop_short_side > 0 && img_w.min(img_h) >= min_crop_short_side.saturating_mul(4);
    let mut out: Vec<Option<SubjectRecognition>> = (0..bboxes.len()).map(|_| None).collect();
    let mut valid_indices = Vec::with_capacity(bboxes.len());
    let mut valid_bboxes = Vec::with_capacity(bboxes.len());

    for (i, &bbox) in bboxes.iter().enumerate() {
        if guard_active && crop::is_crop_too_small(img_w, img_h, bbox, min_crop_short_side) {
            let (cw, ch) = crop::crop_pixel_dimensions(img_w, img_h, bbox);
            tracing::debug!(
                "[识别] 主体 {i} 裁片过小 ({cw}×{ch}px < {min_crop_short_side}px)，跳过分类转待复核"
            );
            out[i] = Some(SubjectRecognition {
                index: i as u32,
                bbox,
                taxon: None,
                class_index: None,
                confidence: None,
                candidates: vec![],
                failure: RecognitionFailureStage::Detection,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            });
        } else {
            valid_indices.push(i);
            valid_bboxes.push(bbox);
        }
    }

    if !valid_bboxes.is_empty() {
        let clf_plugin_id = classifier.plugin_id().to_string();
        let batch_results = classifier.classify_batch(catalog, img, &valid_bboxes);
        for ((slot, bbox), res) in valid_indices
            .into_iter()
            .zip(valid_bboxes.into_iter())
            .zip(batch_results.into_iter())
        {
            out[slot] = Some(classified_to_subject_with_backend(
                slot as u32,
                bbox,
                res,
                Some(&clf_plugin_id),
            ));
        }
    }

    out.into_iter()
        .enumerate()
        .map(|(i, item)| {
            item.unwrap_or_else(|| {
                classified_to_subject(
                    i as u32,
                    bboxes[i],
                    Err(RecognizeError::ClassificationOutputEmpty),
                )
            })
        })
        .collect()
}

/// 无通用核验器（Standalone Specialist Mode）下的独立批量分类与防误检守卫：
/// - 仅处理匹配某个专精插件 `trigger_classes` 的框（其余框置占位丢弃）；
/// - 保留小裁片保护（`< min_crop_short_side`）；
/// - 低于 `guard.min_confidence`（如 `55.0%`）的结论降级为 `NeedsReview`（`Classification`），保留最佳猜测与候选供复核。
fn classify_standalone_specialists(
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    img: &DynamicImage,
    detections: &[detect::DetectionResult],
    min_crop_short_side: u32,
) -> Vec<SubjectRecognition> {
    let (img_w, img_h) = (img.width(), img.height());
    let guard_active =
        min_crop_short_side > 0 && img_w.min(img_h) >= min_crop_short_side.saturating_mul(4);
    let mut out: Vec<Option<SubjectRecognition>> = (0..detections.len()).map(|_| None).collect();
    let mut buckets: Vec<Vec<(usize, BBox)>> = vec![Vec::new(); specialists.len()];

    for (i, det) in detections.iter().enumerate() {
        let bbox = det.bbox;
        if guard_active && crop::is_crop_too_small(img_w, img_h, bbox, min_crop_short_side) {
            out[i] = Some(SubjectRecognition {
                index: i as u32,
                bbox,
                taxon: None,
                class_index: None,
                confidence: None,
                candidates: vec![],
                failure: RecognitionFailureStage::Detection,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            });
            continue;
        }
        let chosen_idx = specialists
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                specialist_matches_class(s.as_ref(), det.class_name)
                    || (specialists.len() == 1 && specialist_has_empty_triggers(s.as_ref()))
            })
            .max_by_key(|(_, s)| specialist_priority(s.as_ref()))
            .map(|(idx, _)| idx);

        if let Some(spec_idx) = chosen_idx {
            buckets[spec_idx].push((i, bbox));
        } else {
            out[i] = Some(filtered_out_subject(i as u32, bbox));
        }
    }

    for (spec_idx, items) in buckets.into_iter().enumerate() {
        if items.is_empty() {
            continue;
        }
        let spec = specialists[spec_idx].as_mut();
        let spec_caps = spec.capabilities();
        let min_conf = spec_caps.guard.min_confidence;
        let spec_plugin_id = spec_caps.plugin_id;
        let bboxes: Vec<BBox> = items.iter().map(|&(_, b)| b).collect();
        let results = spec.classify_batch(catalog, img, &bboxes);

        for ((slot, bbox), res) in items.into_iter().zip(results.into_iter()) {
            let mut subj =
                classified_to_subject_with_backend(slot as u32, bbox, res, Some(&spec_plugin_id));
            apply_standalone_confidence_guard(&mut subj, min_conf);
            out[slot] = Some(subj);
        }
    }

    out.into_iter()
        .enumerate()
        .map(|(i, item)| item.unwrap_or_else(|| filtered_out_subject(i as u32, detections[i].bbox)))
        .collect()
}

/// 基于能力组合的检测框批量分类入口。
fn classify_detections_for_components(
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    img: &DynamicImage,
    detections: &[detect::DetectionResult],
    min_crop_short_side: u32,
    mode: ClassifierMode,
) -> Vec<SubjectRecognition> {
    if let Some(general) = general_classifier {
        let primary_specialist = specialists.first_mut().map(|b| b.as_mut());
        classify_detections_for_mode(
            general,
            primary_specialist,
            catalog,
            img,
            detections,
            min_crop_short_side,
            mode,
        )
    } else {
        classify_standalone_specialists(specialists, catalog, img, detections, min_crop_short_side)
    }
}

/// 基于能力组合的整图兜底入口。
fn classify_whole_image_fallback_components(
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    img: &DynamicImage,
    mode: ClassifierMode,
    standalone_guard: &StandaloneGuardConfig,
) -> Vec<SubjectRecognition> {
    if let Some(general) = general_classifier {
        let primary_specialist = specialists.first_mut().map(|b| b.as_mut());
        return classify_whole_image_fallback(general, primary_specialist, catalog, img, mode);
    }
    if !standalone_guard.allow_whole_image_fallback {
        tracing::debug!(
            "[识别] 无通用核验器且 allow_whole_image_fallback=false，整图兜底返回 Unrecognized"
        );
        return Vec::new();
    }
    let full = BBox::full();
    let Some(spec) = specialists.first_mut() else {
        return Vec::new();
    };
    let caps = spec.capabilities();
    let mut subj = classify_single_subject(spec.as_mut(), catalog, img, full, 0);
    apply_standalone_confidence_guard(&mut subj, caps.guard.min_confidence);
    vec![subj]
}

/// 基于能力组合的单框（手动框选 / 对焦点）分类入口。
fn classify_single_for_components(
    general_classifier: Option<&mut (dyn Classifier + 'static)>,
    specialists: &mut [Box<dyn Classifier>],
    catalog: &CatalogDb,
    img: &DynamicImage,
    bbox: BBox,
    index: u32,
    mode: ClassifierMode,
) -> SubjectRecognition {
    if let Some(general) = general_classifier {
        if mode == ClassifierMode::Auto && specialists.len() > 1 {
            let base = classify_single_subject(general, catalog, img, bbox, index);
            if let Some(spec) = specialists
                .iter_mut()
                .filter(|s| specialist_matches_taxon_domains(s.as_ref(), base.taxon.as_ref()))
                .max_by_key(|s| specialist_priority(s.as_ref()))
            {
                let spec_id = spec.plugin_id().to_string();
                match spec.classify(catalog, img, bbox) {
                    Ok(c) if c.taxon.is_some() => {
                        return classified_to_subject_with_backend(
                            index,
                            bbox,
                            Ok(c),
                            Some(&spec_id),
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!("[识别] 专精单框精认失败，保留通用结论: {e}");
                    }
                }
            }
            return base;
        }
        let primary_specialist = specialists.first_mut().map(|b| b.as_mut());
        return classify_single_for_mode(
            general,
            primary_specialist,
            catalog,
            img,
            bbox,
            index,
            mode,
        );
    }

    // Standalone Specialist Mode：手动框选与相机对焦点允许直通专精分类
    let Some(spec) = specialists
        .iter_mut()
        .max_by_key(|s| specialist_priority(s.as_ref()))
    else {
        return filtered_out_subject(index, bbox);
    };
    let min_conf = spec.capabilities().guard.min_confidence;
    let mut subj = classify_single_subject(spec.as_mut(), catalog, img, bbox, index);
    apply_standalone_confidence_guard(&mut subj, min_conf);
    subj
}

/// 单主体分类（整图兜底路径，仅用全物种 BioCLIP 2，避免非鸟整图触发 BirdTrace 误报）。
/// 按分类器模式分发检测框批量分类。
fn classify_detections_for_mode(
    classifier: &mut dyn Classifier,
    bird_classifier: Option<&mut (dyn Classifier + 'static)>,
    catalog: &CatalogDb,
    img: &DynamicImage,
    detections: &[detect::DetectionResult],
    min_crop_short_side: u32,
    mode: ClassifierMode,
) -> Vec<SubjectRecognition> {
    match mode {
        ClassifierMode::BioClipOnly => {
            let bboxes: Vec<BBox> = detections.iter().map(|d| d.bbox).collect();
            classify_subjects_batch_guarded(classifier, catalog, img, &bboxes, min_crop_short_side)
        }
        ClassifierMode::BirdTraceOnly => classify_detections_batch_guarded_inner(
            classifier,
            bird_classifier,
            catalog,
            img,
            detections,
            min_crop_short_side,
            true,
        ),
        ClassifierMode::Auto => classify_detections_batch_guarded_inner(
            classifier,
            bird_classifier,
            catalog,
            img,
            detections,
            min_crop_short_side,
            false,
        ),
    }
}

/// 自动检测无框/交叉验证清空后的整图兜底分类：
/// - `BioClipOnly` / `Auto`：保持原整图识别行为（`Auto` 在 BioCLIP 确认为鸟纲后用 BirdTrace 精认）；
/// - `BirdTraceOnly`：先经 BioCLIP 2 核验整图是否属于鸟纲（`Aves`）且相似度达标，
///   确认为鸟再交 BirdTrace 精认；若整图是树林/花草/建筑等非鸟画面，返回空主体列表（`Unrecognized`），
///   绝不把非鸟整图强行认成某种鸟。
fn classify_whole_image_fallback(
    classifier: &mut dyn Classifier,
    bird_classifier: Option<&mut (dyn Classifier + 'static)>,
    catalog: &CatalogDb,
    img: &DynamicImage,
    mode: ClassifierMode,
) -> Vec<SubjectRecognition> {
    let full = BBox::new(0.0, 0.0, 1.0, 1.0);
    match mode {
        ClassifierMode::BioClipOnly => {
            vec![classify_single_subject(classifier, catalog, img, full, 0)]
        }
        ClassifierMode::Auto => vec![classify_single_subject_with_bird_refine(
            classifier,
            bird_classifier,
            catalog,
            img,
            full,
            0,
        )],
        ClassifierMode::BirdTraceOnly => {
            let base = classify_single_subject(classifier, catalog, img, full, 0);
            if !is_verified_bird_by_bioclip(&base) {
                tracing::debug!(
                    "[识别] 仅鸟类模式整图兜底未通过 BioCLIP 鸟纲核验（BioCLIP={:?}, conf={:?}），不输出误检鸟",
                    base.taxon.as_ref().map(|t| t.latin_name.as_str()),
                    base.confidence
                );
                return Vec::new();
            }
            if let Some(bc) = bird_classifier {
                let bc_plugin_id = bc.plugin_id().to_string();
                match bc.classify(catalog, img, full) {
                    Ok(c) if c.taxon.is_some() => {
                        return vec![classified_to_subject_with_backend(
                            0,
                            full,
                            Ok(c),
                            Some(&bc_plugin_id),
                        )];
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!("[识别] BirdTrace 整图精认失败，保留 BioCLIP 2 结论: {e}");
                    }
                }
            }
            vec![base]
        }
    }
}

/// 按分类器模式分发单框 / 整图兜底分类。
fn classify_single_for_mode(
    classifier: &mut dyn Classifier,
    bird_classifier: Option<&mut (dyn Classifier + 'static)>,
    catalog: &CatalogDb,
    img: &DynamicImage,
    bbox: BBox,
    index: u32,
    mode: ClassifierMode,
) -> SubjectRecognition {
    match mode {
        ClassifierMode::BioClipOnly => {
            classify_single_subject(classifier, catalog, img, bbox, index)
        }
        ClassifierMode::BirdTraceOnly => {
            if let Some(bc) = bird_classifier {
                classify_single_subject(bc, catalog, img, bbox, index)
            } else {
                classify_single_subject(classifier, catalog, img, bbox, index)
            }
        }
        ClassifierMode::Auto => classify_single_subject_with_bird_refine(
            classifier,
            bird_classifier,
            catalog,
            img,
            bbox,
            index,
        ),
    }
}

/// 分类单张图片中指定区域（不含智能鸟类精认；仅供 `BioClipOnly` / `BirdTraceOnly` 及回退调用）。
fn classify_single_subject(
    classifier: &mut dyn Classifier,
    catalog: &CatalogDb,
    img: &DynamicImage,
    bbox: BBox,
    index: u32,
) -> SubjectRecognition {
    let plugin_id = classifier.plugin_id().to_string();
    let res = classifier.classify(catalog, img, bbox);
    classified_to_subject_with_backend(index, bbox, res, Some(&plugin_id))
}

/// 手动框选 / 对焦点单主体分类：先用 BioCLIP 2 判别全物种；若确认为鸟纲（`Aves`）且
/// BirdTrace 已启用，再用 BirdTrace 精认具体鸟种（失败则保留 BioCLIP 2 结论）。
fn classify_single_subject_with_bird_refine(
    classifier: &mut dyn Classifier,
    bird_classifier: Option<&mut (dyn Classifier + 'static)>,
    catalog: &CatalogDb,
    img: &DynamicImage,
    bbox: BBox,
    index: u32,
) -> SubjectRecognition {
    let base = classify_single_subject(classifier, catalog, img, bbox, index);
    if let Some(bc) = bird_classifier
        && is_bird_taxon(base.taxon.as_ref())
    {
        let bc_plugin_id = bc.plugin_id().to_string();
        match bc.classify(catalog, img, bbox) {
            Ok(c) if c.taxon.is_some() => {
                return classified_to_subject_with_backend(index, bbox, Ok(c), Some(&bc_plugin_id));
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("[识别] BirdTrace 单框精认失败，保留 BioCLIP 2 结论: {e}");
            }
        }
    }
    base
}

fn classified_to_subject(
    index: u32,
    bbox: BBox,
    res: Result<Classified, RecognizeError>,
) -> SubjectRecognition {
    classified_to_subject_with_backend(index, bbox, res, None)
}

fn classified_to_subject_with_backend(
    index: u32,
    bbox: BBox,
    res: Result<Classified, RecognizeError>,
    default_backend: Option<&str>,
) -> SubjectRecognition {
    match res {
        Ok(c) => {
            let backend = c
                .backend_plugin_id
                .or_else(|| default_backend.map(str::to_string));
            SubjectRecognition {
                index,
                bbox,
                taxon: c.taxon,
                class_index: c.class_index,
                confidence: c.confidence,
                candidates: c.candidates,
                failure: c.failure,
                source: SubjectSource::Auto,
                verified: false,
                backend,
            }
        }
        Err(e) => {
            tracing::error!("[识别] 主体 {index} 分类错误: {e}");
            SubjectRecognition {
                index,
                bbox,
                taxon: None,
                class_index: None,
                confidence: None,
                candidates: vec![],
                failure: RecognitionFailureStage::Classification,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            }
        }
    }
}

/// 各主体结论 → 最终 Recognition。
///
/// - 顶层字段恒 = 主主体（subjects[0]），兼容既有展示 / 筛选 / 持久化
/// - 照片状态：任一主体有结论（failure == None）→ Confirmed；
///   所有主体都失败 → NeedsReview(首个失败阶段)；无主体 → Unrecognized(Detection)
fn build_recognition(subjects: Vec<SubjectRecognition>, recognized_at: String) -> Recognition {
    let primary = subjects.first();
    let backend = primary.and_then(|s| s.backend.clone());
    let (status, failure_stage) = match subjects
        .iter()
        .find(|s| s.failure == RecognitionFailureStage::None)
    {
        Some(_) => (RecognitionStatus::Confirmed, RecognitionFailureStage::None),
        None => match subjects.first() {
            Some(s) => (RecognitionStatus::NeedsReview, s.failure),
            None => (
                RecognitionStatus::Unrecognized,
                RecognitionFailureStage::Detection,
            ),
        },
    };
    Recognition {
        status,
        taxon: primary.and_then(|s| s.taxon.clone()),
        class_index: primary.and_then(|s| s.class_index),
        confidence: primary.and_then(|s| s.confidence),
        bbox: primary.map(|s| s.bbox),
        candidates: primary.map(|s| s.candidates.clone()).unwrap_or_default(),
        failure_stage,
        recognized_at,
        backend,
        subjects,
        ..Default::default()
    }
}

fn finalize_embedding_opt(
    classifier: Option<&mut (dyn Classifier + 'static)>,
    img: &DynamicImage,
    primary_bbox: Option<BBox>,
    computed_at: &str,
    capture_embedding: bool,
) -> (Option<f32>, Option<PhotoEmbedding>) {
    match classifier {
        Some(clf) => finalize_embedding(clf, img, primary_bbox, computed_at, capture_embedding),
        None => (None, None),
    }
}

/// 在识别收尾阶段提取/复用 BioCLIP 视觉语义向量与飞版余弦差值：
/// - `capture_embedding == false`：零额外计算，仅读取已有 `last_bif_margin_for`（保持历史行为 100% 一致）；
/// - `capture_embedding == true`：优先复用本次推理已缓存的 `last_embedding_for`，仅在 BirdTrace 1-pass
///   未跑 BioCLIP 时按需补算一次主区域嵌入，确保每张识别过的照片都能沉淀 BioCLIP 2.5 向量。
fn finalize_embedding(
    classifier: &mut dyn Classifier,
    img: &DynamicImage,
    primary_bbox: Option<BBox>,
    computed_at: &str,
    capture_embedding: bool,
) -> (Option<f32>, Option<PhotoEmbedding>) {
    let target_bbox = primary_bbox.unwrap_or_else(BBox::full);
    let cached_bif = classifier.last_bif_margin_for(target_bbox);
    if !capture_embedding {
        return (cached_bif, None);
    }

    let vec_opt = classifier.last_embedding_for(target_bbox).or_else(|| {
        match classifier.embed_region(img, target_bbox) {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!("[识别] 按需提取 BioCLIP 视觉向量失败，跳过持久化: {e}");
                None
            }
        }
    });
    let Some(vec) = vec_opt else {
        return (cached_bif, None);
    };
    let bif_margin = cached_bif.or_else(|| classifier.score_bif_margin_of(&vec));
    let emb =
        PhotoEmbedding::new_bioclip(vec, None, primary_bbox, bif_margin, computed_at.to_string());
    (bif_margin, Some(emb))
}

fn general_embed_space(classifier: Option<&(dyn Classifier + 'static)>) -> Option<String> {
    let clf = classifier?;
    match clf.capabilities().kind {
        ClassifierKind::GeneralOpenSet { embed_space } => Some(embed_space),
        ClassifierKind::DomainSpecialist { .. } => None,
    }
}

/// 在识别管线收尾通过画质评分插件附加主体锐度、鸟头锐度、美学分与综合画质。
pub(crate) fn attach_quality_metrics(
    rec: &mut Recognition,
    img: &DynamicImage,
    primary_det_is_bird: bool,
    quality_scorer: Option<&mut QualityScorerEngine>,
) {
    let Some(scorer) = quality_scorer else {
        return;
    };
    if !scorer.is_enabled() {
        return;
    }
    let is_bird = primary_det_is_bird
        || is_bird_taxon(rec.taxon.as_ref())
        || rec
            .subjects
            .first()
            .is_some_and(|s| is_bird_taxon(s.taxon.as_ref()));
    if let Some(metrics) = scorer.score(img, rec.bbox, is_bird, None) {
        rec.apply_quality(&metrics);
    }
}

/// 运行已装配的 `recognize.image_tagger` 插件并同步兼容性字段 `rec.is_in_flight`。
pub(crate) fn run_taggers_after_recognition(
    rec: &mut Recognition,
    tagger_engine: Option<&mut ImageTaggerEngine>,
    img: &DynamicImage,
    primary_det_is_bird: bool,
    embedding: Option<&[f32]>,
    embed_space: Option<&str>,
    bif_margin: Option<f32>,
) -> Vec<(String, Vec<PhotoTag>)> {
    let Some(engine) = tagger_engine else {
        return Vec::new();
    };
    if engine.is_empty() {
        return Vec::new();
    }

    let is_bird = primary_det_is_bird
        || is_bird_taxon(rec.taxon.as_ref())
        || rec.subjects.iter().any(|s| is_bird_taxon(s.taxon.as_ref()));
    let mut domains: Vec<String> = Vec::new();
    if is_bird {
        domains.push("Aves".to_string());
    }
    if let Some(t) = rec.taxon.as_ref() {
        for r in &t.ranks {
            let trimmed = r.trim();
            if !trimmed.is_empty() && !domains.iter().any(|d| d == trimmed) {
                domains.push(trimmed.to_string());
            }
        }
    }

    let tags_by_plugin = engine.tag_image(&TaggingInput {
        image: Some(img),
        subject_bbox: rec.bbox,
        is_bird,
        detected_domains: &domains,
        embedding,
        embed_space,
        bif_margin,
    });

    let has_in_flight = tags_by_plugin
        .iter()
        .flat_map(|(_, tags)| tags.iter())
        .any(|t| t.tag_key == TAG_KEY_IN_FLIGHT && t.is_active());

    if has_in_flight {
        rec.is_in_flight = Some(true);
    } else if engine.handles_namespace("pose") || engine.handles_tag_key(TAG_KEY_IN_FLIGHT) {
        rec.is_in_flight = Some(false);
    }

    tags_by_plugin
}

fn report_progress(on_progress: Option<&ProgressCallback>, value: f32, stage: &'static str) {
    if let Some(cb) = on_progress {
        cb(RecognitionProgress { value, stage });
    }
}

/// 失败阶段 → (状态, 失败阶段) 推断。
///
/// 与文件顶部「失败阶段 → 状态映射」表保持一致：
/// - 检测无框 → `Unrecognized(Detection)`
/// - 全部成功 → `Confirmed(None)`
/// - 其余（分类/映射/资源异常）→ `NeedsReview(原阶段)`
pub(crate) fn stage_to_status(
    failure_stage: RecognitionFailureStage,
    is_detection_failure: bool,
) -> (RecognitionStatus, RecognitionFailureStage) {
    match failure_stage {
        RecognitionFailureStage::Detection if is_detection_failure => (
            RecognitionStatus::Unrecognized,
            RecognitionFailureStage::Detection,
        ),
        RecognitionFailureStage::None => {
            (RecognitionStatus::Confirmed, RecognitionFailureStage::None)
        }
        stage => (RecognitionStatus::NeedsReview, stage),
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::{
        ClassifierMode, RecognizeOptions, build_recognition, classify_detections_batch_guarded,
        classify_detections_for_mode, classify_single_for_mode,
        classify_single_subject_with_bird_refine, classify_subjects_batch_guarded,
        classify_whole_image_fallback, cross_validate_subjects, dedup_and_cap_subjects,
        focus_to_bbox, prune_subjects, prune_subjects_with_limit, prune_subjects_with_options,
        should_route_direct_to_bird_specialist, stage_to_status,
    };
    use crate::RecognizeError;
    use crate::catalog::CatalogDb;
    use crate::classifier::{Classified, Classifier};
    use crate::detect;
    use photo_domain::{
        BBox, CnLevel, FocusPoint, RecognitionFailureStage, RecognitionStatus, SubjectRecognition,
        SubjectSource, TaxonMatch,
    };

    fn subject_at(index: u32, kind: &str, bbox: BBox) -> SubjectRecognition {
        let ranks = match kind {
            "bird" => vec!["Animalia", "Chordata", "Aves"],
            "plant" => vec!["Plantae", "Tracheophyta", "Magnoliopsida"],
            _ => vec!["", "", ""],
        };
        SubjectRecognition {
            index,
            bbox,
            taxon: (kind != "none").then(|| TaxonMatch {
                taxon_id: None,
                cn_name: String::new(),
                latin_name: format!("{kind}us testus"),
                cn_level: CnLevel::Missing,
                ranks: ranks.iter().map(|s| s.to_string()).collect(),
            }),
            class_index: Some(1),
            confidence: Some(50.0),
            candidates: vec![],
            failure: RecognitionFailureStage::None,
            source: SubjectSource::Auto,
            verified: false,
            backend: None,
        }
    }

    fn subject(index: u32, kind: &str) -> SubjectRecognition {
        subject_at(index, kind, BBox::new(0.1, 0.1, 0.4, 0.4))
    }

    #[test]
    fn test_cross_validate_drops_mismatched_and_renumbers() {
        // 三个框：鸟（检测器说 bird，自洽）、植物（检测器说 flower，自洽）、
        // 一朵被误检成鸟的花（检测器说 bird、分类器说是植物 → 丢）
        let subjects = vec![subject(0, "bird"), subject(1, "plant"), subject(2, "plant")];
        let classes = ["bird", "flower", "bird"];
        let kept = cross_validate_subjects(subjects, &classes);
        assert_eq!(kept.len(), 2, "误检框应被丢掉");
        assert_eq!(kept[0].index, 0);
        assert_eq!(kept[1].index, 1, "丢框后序号要重排成连续");
        assert_eq!(kept[0].taxon.as_ref().unwrap().latin_name, "birdus testus");
        assert_eq!(kept[1].taxon.as_ref().unwrap().latin_name, "plantus testus");
    }

    #[test]
    fn test_cross_validate_keeps_unmapped_and_unknown_classes() {
        // 没有物种结论的主体、以及未知粗类名都放行（不拿不确定当证据丢框）
        let subjects = vec![subject(0, "none"), subject(1, "bird")];
        let kept = cross_validate_subjects(subjects, &["plant", "unknown"]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].index, 0);
        assert_eq!(kept[1].index, 1);
    }

    #[test]
    fn test_cross_validate_can_empty_out() {
        // 全部不自洽 → 空（调用方据此退回整图识别，不丢整张图）
        let subjects = vec![subject(0, "plant"), subject(1, "bird")];
        let kept = cross_validate_subjects(subjects, &["bird", "flower"]);
        assert!(kept.is_empty());
    }

    /// 回归测试：同一位置高分误检框（bird 0.72 实际为植物）与低分真框（flower 0.65 实际为植物）
    /// 重叠时，先交叉验证再跨类去重 → 误检框被丢、低分真框完整保留并重排为 index=0。
    #[test]
    fn test_prune_subjects_cross_validates_before_cross_class_dedup() {
        let false_bird_box = BBox::new(0.10, 0.10, 0.40, 0.40);
        let true_flower_box = BBox::new(0.11, 0.11, 0.41, 0.41);
        assert!(
            detect::iou(&false_bird_box, &true_flower_box) >= detect::DUP_IOU_THRESHOLD,
            "测试前置条件：两框 IoU 必须 ≥ 0.5"
        );
        // 检测按分数降序：[bird 0.72（实为植物）, flower 0.65（实为植物）]
        let subjects = vec![
            subject_at(0, "plant", false_bird_box),
            subject_at(1, "plant", true_flower_box),
        ];
        let kept = prune_subjects(subjects, &["bird", "flower"]);
        assert_eq!(
            kept.len(),
            1,
            "高分误检框应被交叉验证剔除，低分真框必须保留"
        );
        assert_eq!(kept[0].index, 0);
        assert_eq!(kept[0].bbox, true_flower_box);
        assert_eq!(kept[0].taxon.as_ref().unwrap().latin_name, "plantus testus");
    }

    /// 交叉验证后，两个都自洽的跨类重叠框（如同一只鸟同时出 bird 与 animal）应做跨类去重，
    /// 并且超过 MAX_SUBJECTS（8）的非重叠主体应截断到 8 且序号连续。
    #[test]
    fn test_prune_subjects_dedups_consistent_cross_class_and_caps_at_max() {
        let b1 = BBox::new(0.10, 0.10, 0.40, 0.40);
        let b2 = BBox::new(0.11, 0.11, 0.41, 0.41);
        let subjects = vec![subject_at(0, "bird", b1), subject_at(1, "bird", b2)];
        let kept = prune_subjects(subjects, &["bird", "animal"]);
        assert_eq!(kept.len(), 1, "自洽的跨类重叠框应在交叉验证后去重");
        assert_eq!(kept[0].bbox, b1);

        // 12 个互不重叠的自洽主体 → 截断到 MAX_SUBJECTS(8) 且 index = 0..8
        let mut many = Vec::new();
        for i in 0..12u32 {
            let x = (i % 4) as f32 * 0.22 + 0.02;
            let y = (i / 4) as f32 * 0.28 + 0.02;
            many.push(subject_at(i, "bird", BBox::new(x, y, x + 0.12, y + 0.12)));
        }
        let capped = dedup_and_cap_subjects(many);
        assert_eq!(capped.len(), detect::MAX_SUBJECTS);
        let indices: Vec<u32> = capped.iter().map(|s| s.index).collect();
        assert_eq!(
            indices,
            (0..detect::MAX_SUBJECTS as u32).collect::<Vec<_>>()
        );
    }

    /// 对焦点 → ROI 构造：三种形状的尺寸/位置语义与保底下限
    #[test]
    fn test_focus_to_bbox_shapes() {
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-5;
        // Point：以点为中心、30% 图幅比例的正方形
        let b = focus_to_bbox(&FocusPoint::point(0.5, 0.5));
        assert!(
            approx(b.x1, 0.35) && approx(b.y1, 0.35) && approx(b.x2, 0.65) && approx(b.y2, 0.65)
        );

        // Circle：圆心 + 直径外扩 1.6×（0.2 → 0.32）
        let b = focus_to_bbox(&FocusPoint::circle(0.5, 0.5, 0.2));
        assert!(
            approx(b.x1, 0.34) && approx(b.y1, 0.34) && approx(b.x2, 0.66) && approx(b.y2, 0.66)
        );

        // Rectangle：中心外扩 1.4×，保持纵横比（0.2×0.4 → 0.28×0.56）
        let b = focus_to_bbox(&FocusPoint::rectangle(0.2, 0.3, 0.2, 0.4));
        assert!(
            approx(b.x1, 0.16) && approx(b.y1, 0.22) && approx(b.x2, 0.44) && approx(b.y2, 0.78)
        );
    }

    /// 极小/越界对焦点：保底下限与 0-1 夹紧
    #[test]
    fn test_focus_to_bbox_clamp_and_floor() {
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-5;
        // 极小圆直径 → 保底 18% 图幅比例
        let b = focus_to_bbox(&FocusPoint::circle(0.5, 0.5, 0.001));
        assert!(
            approx(b.x1, 0.41) && approx(b.y1, 0.41) && approx(b.x2, 0.59) && approx(b.y2, 0.59)
        );

        // 点靠近边缘：负坐标夹到 0，框贴边（BBox::new 逐坐标夹紧）
        let b = focus_to_bbox(&FocusPoint::point(0.05, 0.05));
        assert_eq!((b.x1, b.y1), (0.0, 0.0));
        assert!(approx(b.x2, 0.2));

        // 零尺寸矩形 → 保底下限
        let b = focus_to_bbox(&FocusPoint::rectangle(0.1, 0.1, 0.0, 0.0));
        assert!(approx(b.x2 - b.x1, 0.18));
        assert!(approx(b.y2 - b.y1, 0.18));
    }

    /// 测试失败阶段 → 状态映射的完备性（断言生产函数 stage_to_status；
    /// 生产路径与测试共用同一实现）
    #[test]
    fn test_failure_stage_to_status_mapping() {
        assert_eq!(
            stage_to_status(RecognitionFailureStage::Detection, true),
            (
                RecognitionStatus::Unrecognized,
                RecognitionFailureStage::Detection
            )
        );
        assert_eq!(
            stage_to_status(RecognitionFailureStage::Classification, false),
            (
                RecognitionStatus::NeedsReview,
                RecognitionFailureStage::Classification
            )
        );
        assert_eq!(
            stage_to_status(RecognitionFailureStage::Mapping, false),
            (
                RecognitionStatus::NeedsReview,
                RecognitionFailureStage::Mapping
            )
        );
        assert_eq!(
            stage_to_status(RecognitionFailureStage::Assets, false),
            (
                RecognitionStatus::NeedsReview,
                RecognitionFailureStage::Assets
            )
        );
        assert_eq!(
            stage_to_status(RecognitionFailureStage::None, false),
            (RecognitionStatus::Confirmed, RecognitionFailureStage::None)
        );
    }

    /// 造一个主体（taxon 全空，仅指定失败阶段）
    fn subject_with(failure: RecognitionFailureStage, conf: Option<f32>) -> SubjectRecognition {
        SubjectRecognition {
            index: 0,
            bbox: BBox::new(0.1, 0.1, 0.5, 0.5),
            taxon: None,
            class_index: None,
            confidence: conf,
            candidates: vec![],
            failure,
            source: SubjectSource::Auto,
            verified: false,
            backend: None,
        }
    }

    #[test]
    fn test_build_recognition_status_aggregation() {
        // 任一主体有结论 → Confirmed；顶层字段 = 主主体（subjects[0]）
        let r = build_recognition(
            vec![subject_with(RecognitionFailureStage::None, Some(88.0))],
            "t".into(),
        );
        assert_eq!(r.status, RecognitionStatus::Confirmed);
        assert_eq!(r.failure_stage, RecognitionFailureStage::None);
        assert_eq!(r.subjects.len(), 1);
        assert_eq!(r.confidence, Some(88.0));

        // 全部失败 → NeedsReview(首个失败阶段)
        let r = build_recognition(
            vec![subject_with(RecognitionFailureStage::Classification, None)],
            "t".into(),
        );
        assert_eq!(r.status, RecognitionStatus::NeedsReview);
        assert_eq!(r.failure_stage, RecognitionFailureStage::Classification);

        // 多主体混合：一个有结论 → Confirmed，主主体仍是 subjects[0]
        let r = build_recognition(
            vec![
                subject_with(RecognitionFailureStage::None, Some(70.0)),
                subject_with(RecognitionFailureStage::None, Some(80.0)),
            ],
            "t".into(),
        );
        assert_eq!(r.status, RecognitionStatus::Confirmed);
        assert_eq!(r.subjects.len(), 2);
        assert_eq!(r.confidence, Some(70.0), "主主体 = subjects[0] 的置信度");

        // 无主体 → Unrecognized(Detection)
        let r = build_recognition(vec![], "t".into());
        assert_eq!(r.status, RecognitionStatus::Unrecognized);
        assert_eq!(r.failure_stage, RecognitionFailureStage::Detection);
    }

    #[test]
    fn test_recognize_options_effective_max_subjects() {
        let def = RecognizeOptions::default();
        assert_eq!(def.tile_detection, detect::TileDetectionMode::Auto);
        assert_eq!(def.effective_max_subjects(false), 8);
        assert_eq!(def.effective_max_subjects(true), 32);

        // 用户把上限调高到 48 时，切片与非切片都不应向下截断
        let higher = RecognizeOptions {
            max_subjects: 48,
            ..def
        };
        assert_eq!(higher.effective_max_subjects(false), 48);
        assert_eq!(higher.effective_max_subjects(true), 48);

        // 防御：0 保底为 1；切片仍放宽到 32
        let zero = RecognizeOptions {
            max_subjects: 0,
            ..def
        };
        assert_eq!(zero.effective_max_subjects(false), 1);
        assert_eq!(zero.effective_max_subjects(true), 32);
    }

    #[test]
    fn test_prune_subjects_with_limit_relaxes_cap_for_flock() {
        // 36 个互不重叠的群鸟主体：切片放宽到 32 时应保留 32 个且序号连续
        let mut flock = Vec::new();
        let mut classes = Vec::new();
        for i in 0..36u32 {
            let x = (i % 9) as f32 * 0.105 + 0.01;
            let y = (i / 9) as f32 * 0.23 + 0.01;
            flock.push(subject_at(i, "bird", BBox::new(x, y, x + 0.07, y + 0.12)));
            classes.push("bird");
        }
        let kept = prune_subjects_with_limit(flock, &classes, 32);
        assert_eq!(kept.len(), 32);
        let indices: Vec<u32> = kept.iter().map(|s| s.index).collect();
        assert_eq!(indices, (0..32u32).collect::<Vec<_>>());
    }

    struct RecordingClassifier {
        seen_batches: Vec<Vec<BBox>>,
    }

    impl Classifier for RecordingClassifier {
        fn classify(
            &mut self,
            _catalog: &CatalogDb,
            _img: &image::DynamicImage,
            _bbox: BBox,
        ) -> Result<Classified, RecognizeError> {
            unreachable!("guarded 批量路径应调用 classify_batch")
        }

        fn classify_batch(
            &mut self,
            _catalog: &CatalogDb,
            _img: &image::DynamicImage,
            bboxes: &[BBox],
        ) -> Vec<Result<Classified, RecognizeError>> {
            self.seen_batches.push(bboxes.to_vec());
            bboxes
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: Some(i as i64 + 1),
                            cn_name: "白鹭".into(),
                            latin_name: "Egretta garzetta".into(),
                            cn_level: CnLevel::Species,
                            ranks: vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
                        }),
                        class_index: Some(i as u32),
                        confidence: Some(72.0),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: None,
                    })
                })
                .collect()
        }

        fn backend(&self) -> &'static str {
            "mock"
        }
    }

    #[test]
    fn test_classify_subjects_batch_guarded_skips_tiny_crops_and_preserves_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("catalog.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
            [],
        )
        .unwrap();
        drop(conn);
        let catalog = CatalogDb::open(&db_path).unwrap();

        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(2048, 1365));
        let ok_1 = BBox::new(0.10, 0.10, 0.25, 0.25); // 307×205 px
        let tiny = BBox::new(0.40, 0.40, 0.41, 0.415); // 20×20 px (< 32px)
        let ok_2 = BBox::new(0.60, 0.60, 0.625, 0.63); // 51×41 px (>= 32px)
        let bboxes = [ok_1, tiny, ok_2];

        let mut clf = RecordingClassifier {
            seen_batches: Vec::new(),
        };
        let subjects = classify_subjects_batch_guarded(&mut clf, &catalog, &img, &bboxes, 32);

        // 仅 2 个合格框走了一次 classify_batch，极小框未送入分类器
        assert_eq!(clf.seen_batches.len(), 1);
        assert_eq!(clf.seen_batches[0], vec![ok_1, ok_2]);

        // 返回顺序与输入完全一致：0=成功, 1=小裁片保护(Detection 业务待复核), 2=成功
        assert_eq!(subjects.len(), 3);
        assert_eq!(subjects[0].failure, RecognitionFailureStage::None);
        assert_eq!(subjects[0].bbox, ok_1);
        assert_eq!(subjects[1].failure, RecognitionFailureStage::Detection);
        assert!(subjects[1].taxon.is_none());
        assert_eq!(subjects[1].bbox, tiny);
        assert_eq!(subjects[2].failure, RecognitionFailureStage::None);
        assert_eq!(subjects[2].bbox, ok_2);

        // 若全部都是极小框：一次都不调 classify_batch，且整张照片落 NeedsReview(Detection)
        let mut clf_all_tiny = RecordingClassifier {
            seen_batches: Vec::new(),
        };
        let only_tiny =
            classify_subjects_batch_guarded(&mut clf_all_tiny, &catalog, &img, &[tiny], 32);
        assert!(clf_all_tiny.seen_batches.is_empty());
        let rec = build_recognition(only_tiny, "t".into());
        assert_eq!(rec.status, RecognitionStatus::NeedsReview);
        assert_eq!(rec.failure_stage, RecognitionFailureStage::Detection);

        // 极小缩略图源图本身（75×75px < 32×4）不做像素绝对值拦截，正常送入分类
        let thumb_img = image::DynamicImage::ImageRgb8(image::RgbImage::new(75, 75));
        let mut clf_thumb = RecordingClassifier {
            seen_batches: Vec::new(),
        };
        let thumb_box = BBox::new(0.2, 0.2, 0.5, 0.5); // 22×22px
        let thumb_res =
            classify_subjects_batch_guarded(&mut clf_thumb, &catalog, &thumb_img, &[thumb_box], 32);
        assert_eq!(clf_thumb.seen_batches.len(), 1);
        assert_eq!(thumb_res[0].failure, RecognitionFailureStage::None);
    }

    #[test]
    fn test_prune_drops_incidental_foliage_only_when_verified_vertebrate_exists() {
        let bird = subject_at(0, "bird", BBox::new(0.2, 0.2, 0.5, 0.5));
        let leaf = subject_at(1, "plant", BBox::new(0.6, 0.6, 0.8, 0.8));
        let flower = subject_at(2, "plant", BBox::new(0.05, 0.05, 0.18, 0.18));

        // 1) 拍鸟图：经验证的鸟 + 伴生树叶/背景草丛(plant) + 前景花朵 → 剔除伴生植被，保留鸟与花朵
        let bush = subject_at(3, "plant", BBox::new(0.7, 0.1, 0.95, 0.4));
        let kept = prune_subjects(
            vec![bird.clone(), leaf.clone(), bush.clone(), flower.clone()],
            &["bird", "leaf", "plant", "flower"],
        );
        assert_eq!(kept.len(), 2, "伴生树叶与背景草丛应剔除，鸟与花朵应保留");
        assert_eq!(kept[0].taxon.as_ref().unwrap().latin_name, "birdus testus");
        assert_eq!(kept[1].taxon.as_ref().unwrap().latin_name, "plantus testus");
        assert_eq!(kept[1].bbox, flower.bbox);

        // 2) 纯植物图：误检鸟框（实为植物）+ 真植物框 → 交叉验证先丢误检鸟，真植物必须保留
        let false_bird = subject_at(0, "plant", BBox::new(0.2, 0.2, 0.5, 0.5));
        let kept_plant = prune_subjects(vec![false_bird, bush.clone()], &["bird", "plant"]);
        assert_eq!(
            kept_plant.len(),
            1,
            "误检鸟被交叉验证剔除后，真植物不应被误杀"
        );
        assert_eq!(kept_plant[0].bbox, bush.bbox);
    }

    #[test]
    fn test_dedup_cross_class_drops_strictly_contained_subpart() {
        // 整只鸟（bird）与严格落在其内部的局部鸟头（animal，面积 20%、包含度 100%、IoU=0.2 < 0.5）
        let full = subject_at(0, "bird", BBox::new(0.20, 0.20, 0.60, 0.60));
        let head = subject_at(1, "bird", BBox::new(0.25, 0.22, 0.42, 0.40));
        let kept = prune_subjects(vec![full.clone(), head], &["bird", "animal"]);
        assert_eq!(kept.len(), 1, "严格包含在整鸟框内的跨类局部碎片应合并去重");
        assert_eq!(kept[0].bbox, full.bbox);
    }

    fn temp_empty_catalog() -> (tempfile::TempDir, CatalogDb) {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("catalog.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
            [],
        )
        .unwrap();
        drop(conn);
        let catalog = CatalogDb::open(&db_path).unwrap();
        (dir, catalog)
    }

    struct StubClassifier {
        tag: &'static str,
        calls: Vec<BBox>,
        /// 按调用顺序或固定返回的物种类别（"bird" | "plant" | "err"）
        responder: Box<dyn Fn(BBox) -> Result<Classified, RecognizeError> + Send>,
    }

    impl StubClassifier {
        fn fixed(tag: &'static str, kind: &'static str, cn: &'static str, conf: f32) -> Self {
            Self {
                tag,
                calls: Vec::new(),
                responder: Box::new(move |_| {
                    if kind == "err" {
                        return Err(RecognizeError::ClassificationOutputEmpty);
                    }
                    let ranks = if kind == "bird" {
                        vec!["Animalia".into(), "Chordata".into(), "Aves".into()]
                    } else {
                        vec![
                            "Plantae".into(),
                            "Tracheophyta".into(),
                            "Magnoliopsida".into(),
                        ]
                    };
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: None,
                            cn_name: cn.into(),
                            latin_name: format!("{tag} {kind}"),
                            cn_level: CnLevel::Species,
                            ranks,
                        }),
                        class_index: Some(1),
                        confidence: Some(conf),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: None,
                    })
                }),
            }
        }
    }

    impl Classifier for StubClassifier {
        fn classify(
            &mut self,
            _catalog: &CatalogDb,
            _img: &image::DynamicImage,
            bbox: BBox,
        ) -> Result<Classified, RecognizeError> {
            self.calls.push(bbox);
            (self.responder)(bbox)
        }

        fn classify_batch(
            &mut self,
            catalog: &CatalogDb,
            img: &image::DynamicImage,
            bboxes: &[BBox],
        ) -> Vec<Result<Classified, RecognizeError>> {
            bboxes
                .iter()
                .map(|&b| self.classify(catalog, img, b))
                .collect()
        }

        fn backend(&self) -> &'static str {
            self.tag
        }
    }

    #[test]
    fn test_bird_specialist_routing_direct_gate_refine_and_false_bird_protection() {
        let (_dir, catalog) = temp_empty_catalog();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1000, 1000));

        let clean_bird = BBox::new(0.05, 0.05, 0.25, 0.25);
        let low_score_bird = BBox::new(0.35, 0.05, 0.55, 0.25);
        let conflict_false_bird = BBox::new(0.65, 0.05, 0.85, 0.25);
        let real_flower = BBox::new(0.66, 0.06, 0.86, 0.26);

        let dets = vec![
            detect::DetectionResult {
                bbox: clean_bird,
                raw_score: 0.72,
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: low_score_bird,
                raw_score: 0.31, // < 0.40：先 BioCLIP 门控，确认为鸟后再 BirdTrace 精认
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: conflict_false_bird,
                raw_score: 0.65, // 与 flower 高度重叠：先 BioCLIP 裁定，不得直通 BirdTrace
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: real_flower,
                raw_score: 0.60,
                class_name: "flower",
            },
        ];

        assert!(should_route_direct_to_bird_specialist(&dets, 0));
        assert!(!should_route_direct_to_bird_specialist(&dets, 1));
        assert!(!should_route_direct_to_bird_specialist(&dets, 2));
        assert!(!should_route_direct_to_bird_specialist(&dets, 3));

        // BioCLIP：low_score_bird 判为鸟（Aves），conflict_false_bird / real_flower 判为植物（Plantae）
        let mut bioclip = StubClassifier {
            tag: "bioclip",
            calls: Vec::new(),
            responder: Box::new(move |b| {
                let is_low_bird = (b.x1 - low_score_bird.x1).abs() < 1e-4;
                let (cn, ranks) = if is_low_bird {
                    (
                        "山麻雀",
                        vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
                    )
                } else {
                    (
                        "月季",
                        vec![
                            "Plantae".into(),
                            "Tracheophyta".into(),
                            "Magnoliopsida".into(),
                        ],
                    )
                };
                Ok(Classified {
                    taxon: Some(TaxonMatch {
                        taxon_id: None,
                        cn_name: cn.into(),
                        latin_name: if is_low_bird {
                            "Passer rutilans".into()
                        } else {
                            "Rosa chinensis".into()
                        },
                        cn_level: CnLevel::Species,
                        ranks,
                    }),
                    class_index: Some(1),
                    confidence: Some(71.0),
                    candidates: vec![],
                    failure: RecognitionFailureStage::None,
                    backend_plugin_id: None,
                })
            }),
        };
        let mut birdtrace = StubClassifier::fixed("birdtrace", "bird", "麻雀", 98.5);

        let classified = classify_detections_batch_guarded(
            &mut bioclip,
            Some(&mut birdtrace),
            &catalog,
            &img,
            &dets,
            32,
        );

        // clean_bird 直通 BirdTrace（不耗 BioCLIP）
        assert!(!bioclip.calls.contains(&clean_bird));
        assert!(birdtrace.calls.contains(&clean_bird));
        assert_eq!(classified[0].taxon.as_ref().unwrap().cn_name, "麻雀");

        // low_score_bird 先走 BioCLIP 确认是鸟，再由 BirdTrace 精认成「麻雀 98.5%」
        assert!(bioclip.calls.contains(&low_score_bird));
        assert!(birdtrace.calls.contains(&low_score_bird));
        assert_eq!(classified[1].taxon.as_ref().unwrap().cn_name, "麻雀");
        assert_eq!(classified[1].confidence, Some(98.5));

        // conflict_false_bird 被 BioCLIP 识破为植物，绝不送 BirdTrace；再经交叉验证剔除，保留真花
        assert!(bioclip.calls.contains(&conflict_false_bird));
        assert!(!birdtrace.calls.contains(&conflict_false_bird));
        assert!(!birdtrace.calls.contains(&real_flower));
        let det_classes: Vec<&str> = dets.iter().map(|d| d.class_name).collect();
        let pruned = prune_subjects(classified, &det_classes);
        assert_eq!(
            pruned.len(),
            3,
            "两只真鸟 + 一朵真花应保留，误检鸟框应被交叉验证剔除"
        );
        assert_eq!(pruned[2].taxon.as_ref().unwrap().cn_name, "月季");
    }

    #[test]
    fn test_bird_specialist_runtime_error_falls_back_to_bioclip() {
        let (_dir, catalog) = temp_empty_catalog();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1000, 1000));
        let bbox = BBox::new(0.1, 0.1, 0.4, 0.4);
        let dets = vec![detect::DetectionResult {
            bbox,
            raw_score: 0.85,
            class_name: "bird",
        }];
        let mut bioclip = StubClassifier::fixed("bioclip", "bird", "白鹭", 72.0);
        let mut broken_bt = StubClassifier::fixed("birdtrace", "err", "", 0.0);

        let res = classify_detections_batch_guarded(
            &mut bioclip,
            Some(&mut broken_bt),
            &catalog,
            &img,
            &dets,
            32,
        );
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].failure, RecognitionFailureStage::None);
        assert_eq!(res[0].taxon.as_ref().unwrap().cn_name, "白鹭");
        assert_eq!(bioclip.calls, vec![bbox]);
    }

    #[test]
    fn test_single_subject_with_bird_refine_only_refines_aves() {
        let (_dir, catalog) = temp_empty_catalog();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(600, 600));
        let bbox = BBox::new(0.2, 0.2, 0.6, 0.6);

        let mut bio_bird = StubClassifier::fixed("bioclip", "bird", "山麻雀", 71.0);
        let mut bt = StubClassifier::fixed("birdtrace", "bird", "麻雀", 99.0);
        let s_bird = classify_single_subject_with_bird_refine(
            &mut bio_bird,
            Some(&mut bt),
            &catalog,
            &img,
            bbox,
            0,
        );
        assert_eq!(s_bird.taxon.as_ref().unwrap().cn_name, "麻雀");
        assert_eq!(bt.calls.len(), 1);

        let mut bio_plant = StubClassifier::fixed("bioclip", "plant", "月季", 74.0);
        let mut bt2 = StubClassifier::fixed("birdtrace", "bird", "麻雀", 99.0);
        let s_plant = classify_single_subject_with_bird_refine(
            &mut bio_plant,
            Some(&mut bt2),
            &catalog,
            &img,
            bbox,
            0,
        );
        assert_eq!(s_plant.taxon.as_ref().unwrap().cn_name, "月季");
        assert!(bt2.calls.is_empty(), "非鸟手动框选绝不能调用 BirdTrace");
    }

    #[test]
    fn test_direct_birdtrace_low_confidence_is_verified_by_bioclip() {
        let (_dir, catalog) = temp_empty_catalog();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1000, 1000));
        let fake_leaf_bird = BBox::new(0.1, 0.1, 0.3, 0.3);
        let real_distant_bird = BBox::new(0.5, 0.5, 0.7, 0.7);

        let dets = vec![
            detect::DetectionResult {
                bbox: fake_leaf_bird,
                raw_score: 0.62, // 高分误检鸟框（树叶）
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: real_distant_bird,
                raw_score: 0.65, // 高分真鸟框，但 BirdTrace 仅给 45%
                class_name: "bird",
            },
        ];

        // BirdTrace 对两框都只给 45% (< 70%)
        let mut bt = StubClassifier::fixed("birdtrace", "bird", "大斑啄木鸟", 45.0);
        // BioCLIP 判 fake_leaf_bird 为银杏(Plantae)，判 real_distant_bird 为鸟(Aves)
        let mut bio = StubClassifier {
            tag: "bioclip",
            calls: Vec::new(),
            responder: Box::new(move |b| {
                let is_real = (b.x1 - real_distant_bird.x1).abs() < 1e-4;
                Ok(Classified {
                    taxon: Some(TaxonMatch {
                        taxon_id: None,
                        cn_name: if is_real {
                            "麻雀".into()
                        } else {
                            "银杏".into()
                        },
                        latin_name: if is_real {
                            "Passer montanus".into()
                        } else {
                            "Ginkgo biloba".into()
                        },
                        cn_level: CnLevel::Species,
                        ranks: if is_real {
                            vec!["Animalia".into(), "Chordata".into(), "Aves".into()]
                        } else {
                            vec![
                                "Plantae".into(),
                                "Tracheophyta".into(),
                                "Ginkgoopsida".into(),
                            ]
                        },
                    }),
                    class_index: Some(1),
                    confidence: Some(72.0),
                    candidates: vec![],
                    failure: RecognitionFailureStage::None,
                    backend_plugin_id: None,
                })
            }),
        };

        let classified =
            classify_detections_batch_guarded(&mut bio, Some(&mut bt), &catalog, &img, &dets, 32);
        // 两框因 BirdTrace < 70% 都补跑了 BioCLIP 核验
        assert_eq!(bio.calls.len(), 2);
        // fake_leaf_bird 被替换为银杏，随后被交叉验证剔除
        assert_eq!(classified[0].taxon.as_ref().unwrap().cn_name, "银杏");
        // real_distant_bird 经 BioCLIP 确认为 Aves，保留 BirdTrace 精认结论
        assert_eq!(classified[1].taxon.as_ref().unwrap().cn_name, "大斑啄木鸟");

        let pruned = prune_subjects(classified, &["bird", "bird"]);
        assert_eq!(pruned.len(), 1, "树叶误检鸟框必须被交叉验证剔除");
        assert_eq!(pruned[0].bbox, real_distant_bird);
    }

    #[test]
    fn test_classifier_mode_routing_controls_single_and_batch_dispatch() {
        let (_dir, catalog) = temp_empty_catalog();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(800, 600));
        let bbox = BBox::new(0.2, 0.2, 0.6, 0.6);
        let dets = vec![detect::DetectionResult {
            bbox,
            raw_score: 0.45,
            class_name: "bird",
        }];

        // BioClipOnly：即使提供 bird_classifier 也不走 BirdTrace
        let mut bio1 = StubClassifier::fixed("bioclip", "bird", "山麻雀", 71.0);
        let mut bt1 = StubClassifier::fixed("birdtrace", "bird", "麻雀", 99.0);
        let single_bio = classify_single_for_mode(
            &mut bio1,
            Some(&mut bt1),
            &catalog,
            &img,
            bbox,
            0,
            ClassifierMode::BioClipOnly,
        );
        assert_eq!(single_bio.taxon.as_ref().unwrap().cn_name, "山麻雀");
        assert!(bt1.calls.is_empty());

        let batch_bio = classify_detections_for_mode(
            &mut bio1,
            Some(&mut bt1),
            &catalog,
            &img,
            &dets,
            32,
            ClassifierMode::BioClipOnly,
        );
        assert_eq!(batch_bio[0].taxon.as_ref().unwrap().cn_name, "山麻雀");

        // BirdTraceOnly：
        // - 手动框选（classify_single_for_mode）尊重用户指定，直走 BirdTrace 不经过 BioCLIP
        let mut bio2 = StubClassifier::fixed("bioclip", "plant", "银杏", 75.0);
        let mut bt2 = StubClassifier::fixed("birdtrace", "bird", "蛎鹬", 99.5);
        let single_bt = classify_single_for_mode(
            &mut bio2,
            Some(&mut bt2),
            &catalog,
            &img,
            bbox,
            0,
            ClassifierMode::BirdTraceOnly,
        );
        assert_eq!(single_bt.taxon.as_ref().unwrap().cn_name, "蛎鹬");
        assert!(
            bio2.calls.is_empty(),
            "BirdTraceOnly 手动框选不应调用 BioCLIP"
        );
        assert_eq!(bt2.calls, vec![bbox]);

        // - 自动检测批量路径（classify_detections_for_mode）：低分假鸟框（0.45 < 0.60）必须先经 BioCLIP 核验，
        //   被识破为植物（银杏）后不送 BirdTrace 且在交叉验证阶段丢弃，杜绝树枝树叶被强行认成鸟
        let batch_bt = classify_detections_for_mode(
            &mut bio2,
            Some(&mut bt2),
            &catalog,
            &img,
            &dets,
            32,
            ClassifierMode::BirdTraceOnly,
        );
        assert_eq!(
            bio2.calls,
            vec![bbox],
            "BirdTraceOnly 低分鸟框应先过 BioCLIP 核验"
        );
        assert_eq!(
            bt2.calls.len(),
            1,
            "未通过 BioCLIP 鸟纲核验的框不应再送 BirdTrace"
        );
        let pruned_bt = prune_subjects_with_options(batch_bt, &["bird"], Some(&[0.45]), true, 8);
        assert!(
            pruned_bt.is_empty(),
            "被 BioCLIP 判为植物的假鸟框必须被交叉验证丢弃"
        );
    }

    #[test]
    fn test_bird_only_mode_blocks_vegetation_false_birds_and_low_conf_tiny_crops() {
        let (_dir, catalog) = temp_empty_catalog();
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(2000, 1500));

        let real_bird = BBox::new(0.05, 0.05, 0.25, 0.25);
        let leaf_conflict_bird = BBox::new(0.35, 0.05, 0.55, 0.25);
        let overlap_tree = BBox::new(0.36, 0.06, 0.56, 0.26);
        let low_sim_bg_bird = BBox::new(0.65, 0.05, 0.85, 0.25);
        let tiny_noise = BBox::new(0.10, 0.60, 0.11, 0.61); // 20×15 px (< 32px)

        let dets = vec![
            detect::DetectionResult {
                bbox: real_bird,
                raw_score: 0.78, // 高分干净鸟：直通 BirdTrace
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: leaf_conflict_bird,
                raw_score: 0.66, // 虽 >= 0.60，但与 tree 高度重叠：不得直通，先走 BioCLIP
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: overlap_tree,
                raw_score: 0.62, // 仅作冲突上下文，BirdTraceOnly 不输出
                class_name: "tree",
            },
            detect::DetectionResult {
                bbox: low_sim_bg_bird,
                raw_score: 0.38, // 低分背景框：BioCLIP 碰巧落 Aves 但余弦分 38% < 50% → 滤除
                class_name: "bird",
            },
            detect::DetectionResult {
                bbox: tiny_noise,
                raw_score: 0.30, // < 32px 且 score < 0.50 → 滤除不画框
                class_name: "bird",
            },
        ];

        assert!(should_route_direct_to_bird_specialist(&dets, 0));
        assert!(
            !should_route_direct_to_bird_specialist(&dets, 1),
            "与 tree 高度重叠的鸟框不得直通 BirdTrace"
        );

        let mut bio = StubClassifier {
            tag: "bioclip",
            calls: Vec::new(),
            responder: Box::new(move |b| {
                if (b.x1 - leaf_conflict_bird.x1).abs() < 1e-4 {
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: None,
                            cn_name: "银杏".into(),
                            latin_name: "Ginkgo biloba".into(),
                            cn_level: CnLevel::Species,
                            ranks: vec![
                                "Plantae".into(),
                                "Tracheophyta".into(),
                                "Ginkgoopsida".into(),
                            ],
                        }),
                        class_index: Some(1),
                        confidence: Some(72.0),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: None,
                    })
                } else {
                    // low_sim_bg_bird：落入 Aves 但余弦相似度仅 38% (< 50%)
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: None,
                            cn_name: "绿头鸭".into(),
                            latin_name: "Anas platyrhynchos".into(),
                            cn_level: CnLevel::Species,
                            ranks: vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
                        }),
                        class_index: Some(2),
                        confidence: Some(38.0),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: None,
                    })
                }
            }),
        };
        let mut bt = StubClassifier::fixed("birdtrace", "bird", "白头鹎", 96.0);

        let classified = classify_detections_for_mode(
            &mut bio,
            Some(&mut bt),
            &catalog,
            &img,
            &dets,
            32,
            ClassifierMode::BirdTraceOnly,
        );
        let classes: Vec<&str> = dets.iter().map(|d| d.class_name).collect();
        let scores: Vec<f32> = dets.iter().map(|d| d.raw_score).collect();
        let kept = prune_subjects_with_options(classified, &classes, Some(&scores), true, 8);

        assert_eq!(
            kept.len(),
            1,
            "仅应保留 1 只真鸟，冲突树叶/低相似度背景/低分极小噪点全部剔除"
        );
        assert_eq!(kept[0].bbox, real_bird);
        assert_eq!(kept[0].taxon.as_ref().unwrap().cn_name, "白头鹎");

        // 整图兜底：仅鸟类模式下非鸟整图返回空主体（不强行认成鸟），真鸟整图走 BirdTrace 精认
        let mut bio_plant = StubClassifier::fixed("bioclip", "plant", "银杏", 74.0);
        let mut bt_unused = StubClassifier::fixed("birdtrace", "bird", "麻雀", 99.0);
        let empty_fb = classify_whole_image_fallback(
            &mut bio_plant,
            Some(&mut bt_unused),
            &catalog,
            &img,
            ClassifierMode::BirdTraceOnly,
        );
        assert!(empty_fb.is_empty(), "仅鸟类模式对非鸟整图不得强行输出鸟种");
        assert!(bt_unused.calls.is_empty());

        let mut bio_bird = StubClassifier::fixed("bioclip", "bird", "山麻雀", 68.0);
        let mut bt_used = StubClassifier::fixed("birdtrace", "bird", "麻雀", 95.0);
        let bird_fb = classify_whole_image_fallback(
            &mut bio_bird,
            Some(&mut bt_used),
            &catalog,
            &img,
            ClassifierMode::BirdTraceOnly,
        );
        assert_eq!(bird_fb.len(), 1);
        assert_eq!(bird_fb[0].taxon.as_ref().unwrap().cn_name, "麻雀");
    }

    #[test]
    fn test_pose_tagger_sets_in_flight_from_plugin_tag() {
        let mut rgb = image::RgbImage::from_pixel(240, 180, image::Rgb([130, 180, 235]));
        for y in 45..135u32 {
            for x in 60..180u32 {
                let v = if ((x + y) / 2) % 2 == 0 { 210 } else { 45 };
                rgb.put_pixel(x, y, image::Rgb([v, v, v]));
            }
        }
        let img = image::DynamicImage::ImageRgb8(rgb);
        let bbox = BBox::new(0.25, 0.25, 0.75, 0.75);

        let mut bird_rec = build_recognition(vec![subject_at(0, "bird", bbox)], "t".into());

        // 纯画质评分不自带 BIF 判定；需由 ImageTaggerEngine 插件产出
        assert_eq!(bird_rec.is_in_flight, None);

        struct MockBifTagger {
            caps: crate::tagger::TaggerCaps,
        }
        impl crate::tagger::ImageTagger for MockBifTagger {
            fn caps(&self) -> &crate::tagger::TaggerCaps {
                &self.caps
            }
            fn tag(
                &mut self,
                input: &crate::tagger::TaggingInput<'_>,
            ) -> Result<Vec<photo_domain::PhotoTag>, RecognizeError> {
                if !input.is_bird {
                    return Ok(Vec::new());
                }
                Ok(vec![photo_domain::PhotoTag {
                    tag_key: photo_domain::TAG_KEY_IN_FLIGHT.into(),
                    label: "飞版".into(),
                    namespace: "pose".into(),
                    plugin_id: self.caps.plugin_id.clone(),
                    confidence: 0.9,
                    status: photo_domain::TagStatus::Auto,
                    show_badge: true,
                    updated_at: String::new(),
                }])
            }
        }
        let mut tagger =
            crate::tagger::ImageTaggerEngine::with_components(vec![Box::new(MockBifTagger {
                caps: crate::tagger::TaggerCaps {
                    plugin_id: photo_plugin::BUNDLED_BIRD_POSE_TAGGER_ID.into(),
                    namespace: "pose".into(),
                    requires_image: true,
                    requires_embedding: false,
                    embed_space: None,
                    requires_domains: vec!["Aves".into()],
                },
            })]);
        let bird_tags = super::run_taggers_after_recognition(
            &mut bird_rec,
            Some(&mut tagger),
            &img,
            true,
            None,
            None,
            Some(0.15),
        );
        assert_eq!(bird_rec.is_in_flight, Some(true));
        assert!(
            bird_tags
                .iter()
                .flat_map(|(_, v)| v.iter())
                .any(|t| t.tag_key == photo_domain::TAG_KEY_IN_FLIGHT)
        );

        let mut flower_rec = build_recognition(vec![subject_at(0, "plant", bbox)], "t".into());

        let flower_tags = super::run_taggers_after_recognition(
            &mut flower_rec,
            Some(&mut tagger),
            &img,
            false,
            None,
            None,
            None,
        );
        assert_eq!(flower_rec.is_in_flight, Some(false));
        assert!(flower_tags.iter().all(|(_, v)| v.is_empty()));

        // 第三方自定义 plugin_id（非内置 ID）只要声明 namespace = "pose"，未命中飞版时也应置 Some(false)。
        let mut custom_pose =
            crate::tagger::ImageTaggerEngine::with_components(vec![Box::new(MockBifTagger {
                caps: crate::tagger::TaggerCaps {
                    plugin_id: "org.custom.avian-pose".into(),
                    namespace: "pose".into(),
                    requires_image: true,
                    requires_embedding: false,
                    embed_space: None,
                    requires_domains: vec!["Aves".into()],
                },
            })]);
        let mut custom_flower = build_recognition(vec![subject_at(0, "plant", bbox)], "t".into());
        super::run_taggers_after_recognition(
            &mut custom_flower,
            Some(&mut custom_pose),
            &img,
            false,
            None,
            None,
            None,
        );
        assert_eq!(custom_flower.is_in_flight, Some(false));

        // 仅启用非 pose 命名空间标签器时，不应把 is_in_flight 强行写成 Some(false)。
        let mut scene_only =
            crate::tagger::ImageTaggerEngine::with_components(vec![Box::new(MockBifTagger {
                caps: crate::tagger::TaggerCaps {
                    plugin_id: "org.custom.scene-tagger".into(),
                    namespace: "scene".into(),
                    requires_image: true,
                    requires_embedding: false,
                    embed_space: None,
                    requires_domains: vec![],
                },
            })]);
        let mut scene_rec = build_recognition(vec![subject_at(0, "plant", bbox)], "t".into());
        super::run_taggers_after_recognition(
            &mut scene_rec,
            Some(&mut scene_only),
            &img,
            false,
            None,
            None,
            None,
        );
        assert_eq!(scene_rec.is_in_flight, None);
    }

    #[test]
    fn test_finalize_embedding_reuses_cache_and_falls_back_on_demand() {
        struct EmbedStub {
            cached: Option<(BBox, Vec<f32>)>,
            embed_calls: usize,
            fallback_vec: Vec<f32>,
            bif_margin: Option<f32>,
        }
        impl Classifier for EmbedStub {
            fn classify(
                &mut self,
                _catalog: &CatalogDb,
                _img: &image::DynamicImage,
                _bbox: BBox,
            ) -> Result<Classified, RecognizeError> {
                Err(RecognizeError::ClassificationOutputEmpty)
            }
            fn backend(&self) -> &'static str {
                "bioclip"
            }
            fn last_embedding_for(&self, bbox: BBox) -> Option<Vec<f32>> {
                self.cached.as_ref().and_then(|(b, v)| {
                    ((b.x1 - bbox.x1).abs() < 1e-4 && (b.x2 - bbox.x2).abs() < 1e-4)
                        .then(|| v.clone())
                })
            }
            fn embed_region(
                &mut self,
                _img: &image::DynamicImage,
                _bbox: BBox,
            ) -> Result<Option<Vec<f32>>, RecognizeError> {
                self.embed_calls += 1;
                Ok(Some(self.fallback_vec.clone()))
            }
            fn score_bif_margin_of(&self, _embedding: &[f32]) -> Option<f32> {
                self.bif_margin
            }
        }

        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(64, 64));
        let bbox = BBox::new(0.1, 0.1, 0.6, 0.6);

        // 1. capture_embedding == false 时不调用 embed_region
        let mut stub_off = EmbedStub {
            cached: None,
            embed_calls: 0,
            fallback_vec: vec![1.0, 0.0, 0.0, 0.0],
            bif_margin: Some(0.12),
        };
        let (m, emb) = super::finalize_embedding(&mut stub_off, &img, Some(bbox), "t", false);
        assert!(m.is_none());
        assert!(emb.is_none());
        assert_eq!(stub_off.embed_calls, 0);

        // 2. 命中 last_embedding_for 时零额外推理，直接复用缓存向量
        let mut stub_hit = EmbedStub {
            cached: Some((bbox, vec![3.0, 4.0, 0.0, 0.0])),
            embed_calls: 0,
            fallback_vec: vec![1.0, 0.0, 0.0, 0.0],
            bif_margin: Some(0.18),
        };
        let (m, emb) = super::finalize_embedding(&mut stub_hit, &img, Some(bbox), "t", true);
        assert_eq!(stub_hit.embed_calls, 0);
        assert_eq!(m, Some(0.18));
        let emb = emb.expect("应复用缓存嵌入");
        assert_eq!(emb.dim, 4);
        assert!((emb.vector[0] - 0.6).abs() < 1e-5);
        assert!((emb.vector[1] - 0.8).abs() < 1e-5);
        assert_eq!(emb.bbox, Some(bbox));

        // 3. 未命中缓存（如 BirdTrace 1-pass 直出）时按需调 embed_region 补算
        let mut stub_miss = EmbedStub {
            cached: None,
            embed_calls: 0,
            fallback_vec: vec![0.0, 0.0, 1.0, 0.0],
            bif_margin: Some(-0.07),
        };
        let (m, emb) = super::finalize_embedding(&mut stub_miss, &img, Some(bbox), "t", true);
        assert_eq!(stub_miss.embed_calls, 1);
        assert_eq!(m, Some(-0.07));
        assert_eq!(emb.unwrap().vector, vec![0.0, 0.0, 1.0, 0.0]);
    }

    struct MockDetector {
        caps: detect::DetectorCaps,
        seen_floors: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
        candidates: Vec<detect::Candidate>,
        is_bird_det: bool,
    }

    impl detect::Detector for MockDetector {
        fn caps(&self) -> &detect::DetectorCaps {
            &self.caps
        }

        fn detect_letterbox(
            &mut self,
            _tensor: &[f32],
            _meta: detect::LetterBoxMeta,
            score_floor: f32,
        ) -> Result<Vec<detect::Candidate>, RecognizeError> {
            self.seen_floors.lock().unwrap().push(score_floor);
            Ok(self
                .candidates
                .iter()
                .filter(|c| c.score >= score_floor)
                .cloned()
                .collect())
        }

        fn execution_backend(&self) -> Option<crate::Backend> {
            Some(crate::Backend::Cpu)
        }

        fn is_bird_specialist_detector(&self) -> bool {
            self.is_bird_det
        }
    }

    struct MockSpecialist {
        plugin_id: String,
        conf: f32,
        guard: crate::classifier::StandaloneGuardConfig,
        calls: std::sync::Arc<std::sync::Mutex<Vec<BBox>>>,
    }

    impl Classifier for MockSpecialist {
        fn classify(
            &mut self,
            _catalog: &CatalogDb,
            _img: &image::DynamicImage,
            bbox: BBox,
        ) -> Result<Classified, RecognizeError> {
            self.calls.lock().unwrap().push(bbox);
            Ok(Classified {
                taxon: Some(TaxonMatch {
                    taxon_id: None,
                    cn_name: "红胁蓝尾鸲".into(),
                    latin_name: "Tarsiger cyanurus".into(),
                    cn_level: CnLevel::Species,
                    ranks: vec![
                        "Animalia".into(),
                        "Chordata".into(),
                        "Aves".into(),
                        "Passeriformes".into(),
                        "Muscicapidae".into(),
                        "Tarsiger".into(),
                        "cyanurus".into(),
                    ],
                }),
                class_index: Some(42),
                confidence: Some(self.conf),
                candidates: vec![],
                failure: RecognitionFailureStage::None,
                backend_plugin_id: Some(self.plugin_id.clone()),
            })
        }

        fn backend(&self) -> &'static str {
            "birdtrace"
        }

        fn plugin_id(&self) -> &str {
            &self.plugin_id
        }

        fn capabilities(&self) -> crate::classifier::ClassifierCapabilities {
            crate::classifier::ClassifierCapabilities {
                plugin_id: self.plugin_id.clone(),
                backend_id: "birdtrace".into(),
                kind: crate::classifier::ClassifierKind::DomainSpecialist {
                    domains: vec!["Aves".into()],
                    trigger_classes: vec!["bird".into()],
                    priority: 100,
                },
                can_verify_coarse: false,
                guard: self.guard.clone(),
            }
        }
    }

    struct MockGeneralClassifier {
        plugin_id: String,
    }

    impl Classifier for MockGeneralClassifier {
        fn classify(
            &mut self,
            _catalog: &CatalogDb,
            _img: &image::DynamicImage,
            _bbox: BBox,
        ) -> Result<Classified, RecognizeError> {
            Ok(Classified {
                taxon: Some(TaxonMatch {
                    taxon_id: None,
                    cn_name: "月季".into(),
                    latin_name: "Rosa chinensis".into(),
                    cn_level: CnLevel::Species,
                    ranks: vec![
                        "Plantae".into(),
                        "Tracheophyta".into(),
                        "Magnoliopsida".into(),
                    ],
                }),
                class_index: Some(7),
                confidence: Some(74.0),
                candidates: vec![],
                failure: RecognitionFailureStage::None,
                backend_plugin_id: Some(self.plugin_id.clone()),
            })
        }

        fn backend(&self) -> &'static str {
            "bioclip"
        }

        fn plugin_id(&self) -> &str {
            &self.plugin_id
        }

        fn capabilities(&self) -> crate::classifier::ClassifierCapabilities {
            crate::classifier::ClassifierCapabilities {
                plugin_id: self.plugin_id.clone(),
                backend_id: "bioclip".into(),
                kind: crate::classifier::ClassifierKind::GeneralOpenSet {
                    embed_space: "bioclip-2.5-vit-h-14".into(),
                },
                can_verify_coarse: true,
                guard: crate::classifier::StandaloneGuardConfig {
                    min_det_score: 0.25,
                    min_confidence: 0.0,
                    allow_whole_image_fallback: true,
                },
            }
        }
    }

    #[test]
    fn test_recognizer_from_registry_zero_plugins_returns_no_plugins_installed() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("bird_catalog.db");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
            [],
        )
        .unwrap();
        drop(conn);

        let reg = photo_plugin::PluginRegistry::default();
        let res = crate::Recognizer::from_registry(&reg, dir.path(), &db_path, "");
        assert!(matches!(res, Err(RecognizeError::NoPluginsInstalled(_))));
    }

    #[test]
    fn test_recognizer_with_components_standalone_specialist_guard_and_backend() {
        let (_dir, catalog) = temp_empty_catalog();
        let seen_floors = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let spec_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

        let det = MockDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.bird".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into(), "mammal".into()]),
                standalone_min_score: 0.45,
            },
            seen_floors: seen_floors.clone(),
            candidates: vec![
                // 低分伪鸟框 (0.35 < 0.45)：Standalone 下应被 score_floor 在源头拦掉
                detect::Candidate {
                    bbox: BBox::new(0.05, 0.05, 0.20, 0.20),
                    score: 0.35,
                    class_id: 1, // bird
                    clipped_at_seam: false,
                },
                // 高分哺乳动物框 (0.85)：未命中 trigger_classes=["bird"]，Standalone 下必须丢弃
                detect::Candidate {
                    bbox: BBox::new(0.30, 0.30, 0.50, 0.50),
                    score: 0.85,
                    class_id: 2, // mammal
                    clipped_at_seam: false,
                },
                // 达标鸟框 (0.62 >= 0.45)：应送入 BirdTrace 并保留
                detect::Candidate {
                    bbox: BBox::new(0.60, 0.20, 0.85, 0.55),
                    score: 0.62,
                    class_id: 1, // bird
                    clipped_at_seam: false,
                },
            ],
            is_bird_det: true,
        };

        let spec = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 91.5,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: spec_calls.clone(),
        };

        let mut rec_engine = crate::Recognizer::with_components(
            vec![Box::new(det)],
            None,
            vec![Box::new(spec)],
            catalog,
        );
        assert!(rec_engine.is_standalone_specialist_mode());
        assert!(!rec_engine.has_general_classifier());
        assert!(!rec_engine.has_coarse_verifier());
        assert!(rec_engine.bird_detector_active());
        assert!(rec_engine.bird_classifier_active());

        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(800, 600));
        let rec = rec_engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "bird_only",
                    image: img.clone(),
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            )
            .unwrap();

        assert_eq!(seen_floors.lock().unwrap()[0], 0.45);
        assert_eq!(rec.status, RecognitionStatus::Confirmed);
        assert_eq!(
            rec.subjects.len(),
            1,
            "mammal 与低分伪鸟框必须全部被守卫剔除"
        );
        assert_eq!(
            rec.backend.as_deref(),
            Some("pitta.classifier.birdtrace"),
            "顶层 Recognition.backend 应自动回填"
        );
        assert_eq!(
            rec.subjects[0].backend.as_deref(),
            Some("pitta.classifier.birdtrace")
        );

        // 验证 < standalone_min_confidence (55.0%) 时降级为 NeedsReview
        let (_dir2, catalog2) = temp_empty_catalog();
        let det2 = MockDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.bird".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.45,
            },
            seen_floors: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            candidates: vec![detect::Candidate {
                bbox: BBox::new(0.2, 0.2, 0.5, 0.5),
                score: 0.70,
                class_id: 1,
                clipped_at_seam: false,
            }],
            is_bird_det: true,
        };
        let low_conf_spec = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 46.0, // < 55.0%
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let mut low_engine = crate::Recognizer::with_components(
            vec![Box::new(det2)],
            None,
            vec![Box::new(low_conf_spec)],
            catalog2,
        );
        let low_rec = low_engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "low_conf",
                    image: img.clone(),
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(low_rec.status, RecognitionStatus::NeedsReview);
        assert_eq!(
            low_rec.failure_stage,
            RecognitionFailureStage::Classification
        );
        assert!(low_rec.taxon.is_some());
        assert_eq!(
            low_rec.backend.as_deref(),
            Some("pitta.classifier.birdtrace")
        );

        // 验证无鸟框时（如纯花草/空景）整图兜底返回 Unrecognized，而非强行套 BirdTrace
        let (_dir3, catalog3) = temp_empty_catalog();
        let det_flower_only = MockDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.general".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["flower".into()]),
                standalone_min_score: 0.25,
            },
            seen_floors: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            candidates: vec![detect::Candidate {
                bbox: BBox::new(0.2, 0.2, 0.6, 0.6),
                score: 0.88,
                class_id: 12, // flower
                clipped_at_seam: false,
            }],
            is_bird_det: false,
        };
        let unused_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let spec3 = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 95.0,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: unused_calls.clone(),
        };
        let mut flower_engine = crate::Recognizer::with_components(
            vec![Box::new(det_flower_only)],
            None,
            vec![Box::new(spec3)],
            catalog3,
        );
        let empty_rec = flower_engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "flower_scene",
                    image: img.clone(),
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(empty_rec.status, RecognitionStatus::Unrecognized);
        assert!(empty_rec.subjects.is_empty());
        assert!(unused_calls.lock().unwrap().is_empty());

        // 但手动框选（Region）与相机对焦点（FocusPoint）仍允许直通专精分类
        let manual_rec = flower_engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "manual",
                    image: img.clone(),
                },
                super::RecognizeMode::Region(BBox::new(0.2, 0.2, 0.6, 0.6)),
                None,
            )
            .unwrap();
        assert_eq!(manual_rec.status, RecognitionStatus::Confirmed);
        assert_eq!(
            manual_rec.backend.as_deref(),
            Some("pitta.classifier.birdtrace")
        );

        let focus_rec = flower_engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "focus",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: Some(FocusPoint::point(0.5, 0.5)),
                },
                None,
            )
            .unwrap();
        assert_eq!(focus_rec.status, RecognitionStatus::Confirmed);
        assert_eq!(unused_calls.lock().unwrap().len(), 2);

        // 当检测器在局部窗口检出覆盖鸟眼对焦点的紧致鸟框（如鸟眼在鸟体左上角，身体向右下延伸）时，
        // 焦点优先模式应自动吸附到紧致鸟框，而非停留在盲切 30%×30% 的树枝大框。
        let det_eye_corner_bird = MockDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.bird-yolo".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
            seen_floors: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            candidates: vec![
                detect::Candidate {
                    bbox: BBox::new(0.02, 0.02, 0.15, 0.15),
                    score: 0.96,
                    class_id: 1, // bird
                    clipped_at_seam: false,
                },
                detect::Candidate {
                    bbox: BBox::new(0.45, 0.45, 0.90, 0.90),
                    score: 0.88,
                    class_id: 1, // bird
                    clipped_at_seam: false,
                },
            ],
            is_bird_det: true,
        };
        let (_dir4, catalog4) = temp_empty_catalog();
        let spec4 = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 93.0,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let mut eye_af_engine = crate::Recognizer::with_components(
            vec![Box::new(det_eye_corner_bird)],
            None,
            vec![Box::new(spec4)],
            catalog4,
        );
        let snapped_rec = eye_af_engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "eye_af_thrush",
                    image: image::DynamicImage::ImageRgb8(image::RgbImage::new(1000, 1000)),
                },
                super::RecognizeMode::Auto {
                    focus_override: Some(FocusPoint::point(0.52, 0.55)),
                },
                None,
            )
            .unwrap();
        assert_eq!(snapped_rec.status, RecognitionStatus::Confirmed);
        let snapped_box = snapped_rec.bbox.expect("snapped bbox");
        assert!(
            snapped_box.x1 > 0.45 && snapped_box.x2 > 0.72,
            "expected tight snapped bird bbox, got {snapped_box:?}"
        );
    }

    #[test]
    fn test_recognizer_with_components_synergy_populates_per_subject_backend() {
        let (_dir, catalog) = temp_empty_catalog();
        let seen_floors = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let det = MockDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.general".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into(), "flower".into()]),
                standalone_min_score: 0.25,
            },
            seen_floors: seen_floors.clone(),
            candidates: vec![
                detect::Candidate {
                    bbox: BBox::new(0.1, 0.1, 0.3, 0.3),
                    score: 0.80,
                    class_id: 1, // bird
                    clipped_at_seam: false,
                },
                detect::Candidate {
                    bbox: BBox::new(0.5, 0.5, 0.8, 0.8),
                    score: 0.70,
                    class_id: 12, // flower
                    clipped_at_seam: false,
                },
            ],
            is_bird_det: false,
        };
        let general = MockGeneralClassifier {
            plugin_id: "pitta.taxon.bioclip25-cn".into(),
        };
        let spec = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 93.0,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let mut engine = crate::Recognizer::with_components(
            vec![Box::new(det)],
            Some(Box::new(general)),
            vec![Box::new(spec)],
            catalog,
        );
        assert!(!engine.is_standalone_specialist_mode());
        assert!(engine.has_general_classifier());
        assert!(engine.has_coarse_verifier());

        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(800, 600));
        let rec = engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "synergy",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(seen_floors.lock().unwrap()[0], 0.25);
        assert_eq!(rec.subjects.len(), 2);
        assert_eq!(
            rec.subjects[0].backend.as_deref(),
            Some("pitta.classifier.birdtrace")
        );
        assert_eq!(
            rec.subjects[1].backend.as_deref(),
            Some("pitta.taxon.bioclip25-cn")
        );
        assert_eq!(rec.backend.as_deref(), Some("pitta.classifier.birdtrace"));
    }

    #[test]
    fn test_standalone_mode_skips_empty_detection_2x2_tile_rescue() {
        let (_dir, catalog) = temp_empty_catalog();
        let seen_floors = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let det = MockDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.bird".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.45,
            },
            seen_floors: seen_floors.clone(),
            candidates: vec![],
            is_bird_det: true,
        };
        let spec_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let spec = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 90.0,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: spec_calls.clone(),
        };
        let mut engine = crate::Recognizer::with_components(
            vec![Box::new(det)],
            None,
            vec![Box::new(spec)],
            catalog,
        );
        // 1024x768 >= 640px: 协同模式会触发 2x2 切片救场（共 5 次 detect），Standalone 模式必须只跑 1 次整图检测
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1024, 768));
        let rec = engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "empty_macro",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(rec.status, RecognitionStatus::Unrecognized);
        assert_eq!(
            seen_floors.lock().unwrap().len(),
            1,
            "Standalone 整图 0 框不得触发 2x2 切片救场"
        );
        assert!(spec_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn test_two_stage_rescue_fast_path_skips_rescue_when_bird_score_is_high() {
        struct CountingRescueDetector {
            caps: detect::DetectorCaps,
            rescue_calls: std::sync::Arc<std::sync::Mutex<usize>>,
        }
        impl detect::Detector for CountingRescueDetector {
            fn caps(&self) -> &detect::DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<detect::Candidate>, RecognizeError> {
                Ok(vec![detect::Candidate {
                    bbox: BBox::new(0.2, 0.2, 0.5, 0.5),
                    score: 0.78, // >= 0.35 快路径达标
                    class_id: 1,
                    clipped_at_seam: false,
                }])
            }
            fn rescue_input_size(&self) -> Option<u32> {
                Some(1280)
            }
            fn detect_rescue_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
                _include_weak_aerial: bool,
            ) -> Result<Vec<detect::RescueCandidate>, RecognizeError> {
                *self.rescue_calls.lock().unwrap() += 1;
                Ok(vec![])
            }
        }

        let (_dir, catalog) = temp_empty_catalog();
        let rescue_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let det = CountingRescueDetector {
            caps: detect::DetectorCaps {
                plugin_id: "det.fast".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
            rescue_calls: rescue_calls.clone(),
        };
        let general = MockGeneralClassifier {
            plugin_id: "pitta.taxon.bioclip25-cn".into(),
        };
        let spec = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 92.0,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let mut engine = crate::Recognizer::with_components(
            vec![Box::new(det)],
            Some(Box::new(general)),
            vec![Box::new(spec)],
            catalog,
        );
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1280, 960));
        let rec = engine
            .recognize_input(
                super::RecognizeInput::Decoded {
                    base_name: "fast_bird",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(rec.status, RecognitionStatus::Confirmed);
        assert_eq!(
            *rescue_calls.lock().unwrap(),
            0,
            "快路径初检高分鸟不得触发二次补救扫描"
        );
    }

    #[test]
    fn test_two_stage_rescue_promotes_confirmed_weak_aerial_and_rejects_low_prob_or_non_bird() {
        struct SkyBirdRescueDetector {
            caps: detect::DetectorCaps,
            rescue_calls: std::sync::Arc<std::sync::Mutex<usize>>,
        }
        impl detect::Detector for SkyBirdRescueDetector {
            fn caps(&self) -> &detect::DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<detect::Candidate>, RecognizeError> {
                // 初检漏检天空远景小飞鸟
                Ok(vec![])
            }
            fn rescue_input_size(&self) -> Option<u32> {
                Some(1280)
            }
            fn detect_rescue_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
                include_weak_aerial: bool,
            ) -> Result<Vec<detect::RescueCandidate>, RecognizeError> {
                *self.rescue_calls.lock().unwrap() += 1;
                assert!(include_weak_aerial);
                Ok(vec![
                    // 远景飞鸟被误检为 kite，分类器确认是雀鹰（top1 = 18% >= 10%）→ 放行
                    detect::RescueCandidate {
                        bbox: BBox::new(0.10, 0.10, 0.16, 0.16),
                        score: 0.12,
                        kind: detect::RescueCandidateKind::WeakAerial("kite"),
                        clipped_at_seam: false,
                    },
                    // 真风筝/飞机：分类器判非鸟 → 拦截
                    detect::RescueCandidate {
                        bbox: BBox::new(0.45, 0.12, 0.52, 0.19),
                        score: 0.25,
                        kind: detect::RescueCandidateKind::WeakAerial("airplane"),
                        clipped_at_seam: false,
                    },
                    // 极低置信度鸟候选（top1 = 6% < 10%）→ 被守门门槛拦截
                    detect::RescueCandidate {
                        bbox: BBox::new(0.75, 0.15, 0.80, 0.20),
                        score: 0.09,
                        kind: detect::RescueCandidateKind::Bird,
                        clipped_at_seam: false,
                    },
                ])
            }
        }

        let (_dir, catalog) = temp_empty_catalog();
        let rescue_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let det = SkyBirdRescueDetector {
            caps: detect::DetectorCaps {
                plugin_id: "det.sky".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
            rescue_calls: rescue_calls.clone(),
        };
        let bio = StubClassifier {
            tag: "bioclip",
            calls: Vec::new(),
            responder: Box::new(|b| {
                if (b.x1 - 0.10).abs() < 1e-3 {
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: None,
                            cn_name: "雀鹰".into(),
                            latin_name: "Accipiter nisus".into(),
                            cn_level: CnLevel::Species,
                            ranks: vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
                        }),
                        class_index: Some(1),
                        confidence: Some(55.0),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: Some("pitta.taxon.bioclip25-cn".into()),
                    })
                } else if (b.x1 - 0.45).abs() < 1e-3 {
                    // 非鸟（植物/杂物）
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: None,
                            cn_name: "风筝杂物".into(),
                            latin_name: "Pinus massoniana".into(),
                            cn_level: CnLevel::Species,
                            ranks: vec![
                                "Plantae".into(),
                                "Tracheophyta".into(),
                                "Pinopsida".into(),
                            ],
                        }),
                        class_index: Some(2),
                        confidence: Some(60.0),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: Some("pitta.taxon.bioclip25-cn".into()),
                    })
                } else {
                    // 鸟纲但低置信度
                    Ok(Classified {
                        taxon: Some(TaxonMatch {
                            taxon_id: None,
                            cn_name: "家燕".into(),
                            latin_name: "Hirundo rustica".into(),
                            cn_level: CnLevel::Species,
                            ranks: vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
                        }),
                        class_index: Some(3),
                        confidence: Some(45.0),
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        backend_plugin_id: Some("pitta.taxon.bioclip25-cn".into()),
                    })
                }
            }),
        };

        struct GatedBirdTrace;
        impl Classifier for GatedBirdTrace {
            fn classify(
                &mut self,
                _catalog: &CatalogDb,
                _img: &image::DynamicImage,
                bbox: BBox,
            ) -> Result<Classified, RecognizeError> {
                let (cn, latin, conf) = if (bbox.x1 - 0.10).abs() < 1e-3 {
                    ("雀鹰", "Accipiter nisus", 18.0) // top1 = 0.18 >= 0.10
                } else {
                    ("家燕", "Hirundo rustica", 6.0) // top1 = 0.06 < 0.10
                };
                Ok(Classified {
                    taxon: Some(TaxonMatch {
                        taxon_id: None,
                        cn_name: cn.into(),
                        latin_name: latin.into(),
                        cn_level: CnLevel::Species,
                        ranks: vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
                    }),
                    class_index: Some(9),
                    confidence: Some(conf),
                    candidates: vec![],
                    failure: RecognitionFailureStage::None,
                    backend_plugin_id: Some("pitta.classifier.birdtrace".into()),
                })
            }
            fn backend(&self) -> &'static str {
                "birdtrace"
            }
            fn plugin_id(&self) -> &str {
                "pitta.classifier.birdtrace"
            }
            fn capabilities(&self) -> crate::classifier::ClassifierCapabilities {
                crate::classifier::ClassifierCapabilities {
                    plugin_id: "pitta.classifier.birdtrace".into(),
                    backend_id: "birdtrace".into(),
                    kind: crate::classifier::ClassifierKind::DomainSpecialist {
                        domains: vec!["Aves".into()],
                        trigger_classes: vec!["bird".into()],
                        priority: 100,
                    },
                    can_verify_coarse: false,
                    guard: crate::classifier::StandaloneGuardConfig::default(),
                }
            }
        }

        let mut engine = crate::Recognizer::with_components(
            vec![Box::new(det)],
            Some(Box::new(bio)),
            vec![Box::new(GatedBirdTrace)],
            catalog,
        );
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1600, 1000));
        let rec = engine
            .recognize_input_with_options(
                super::RecognizeInput::Decoded {
                    base_name: "sky_hawk",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                RecognizeOptions {
                    tile_detection: detect::TileDetectionMode::Off,
                    ..RecognizeOptions::default()
                },
                None,
            )
            .unwrap();

        assert_eq!(*rescue_calls.lock().unwrap(), 1);
        assert_eq!(rec.status, RecognitionStatus::Confirmed);
        assert_eq!(
            rec.subjects.len(),
            1,
            "仅通过守门门槛的 kite→雀鹰 应放行，真飞机与 <10% 低分鸟应拦下"
        );
        assert_eq!(rec.subjects[0].taxon.as_ref().unwrap().cn_name, "雀鹰");
        assert_eq!(rec.subjects[0].confidence, Some(18.0));
    }

    #[test]
    fn test_two_stage_rescue_degrades_gracefully_without_classifier() {
        struct DegradeRescueDetector {
            caps: detect::DetectorCaps,
        }
        impl detect::Detector for DegradeRescueDetector {
            fn caps(&self) -> &detect::DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<detect::Candidate>, RecognizeError> {
                Ok(vec![])
            }
            fn rescue_input_size(&self) -> Option<u32> {
                Some(1280)
            }
            fn detect_rescue_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
                _include_weak_aerial: bool,
            ) -> Result<Vec<detect::RescueCandidate>, RecognizeError> {
                Ok(vec![
                    // 高分 kite：无分类器守门时必须丢弃
                    detect::RescueCandidate {
                        bbox: BBox::new(0.10, 0.10, 0.20, 0.20),
                        score: 0.65,
                        kind: detect::RescueCandidateKind::WeakAerial("kite"),
                        clipped_at_seam: false,
                    },
                    // 低分 bird（0.20 < 0.35）：无分类器守门时丢弃
                    detect::RescueCandidate {
                        bbox: BBox::new(0.40, 0.20, 0.48, 0.28),
                        score: 0.20,
                        kind: detect::RescueCandidateKind::Bird,
                        clipped_at_seam: false,
                    },
                    // 高分重扫达标 bird（0.48 >= 0.35）：优雅降级保留该鸟框
                    detect::RescueCandidate {
                        bbox: BBox::new(0.70, 0.30, 0.78, 0.38),
                        score: 0.48,
                        kind: detect::RescueCandidateKind::Bird,
                        clipped_at_seam: false,
                    },
                ])
            }
        }

        let (_dir, catalog) = temp_empty_catalog();
        let det = DegradeRescueDetector {
            caps: detect::DetectorCaps {
                plugin_id: "det.only".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
        };
        // 无任何可用分类器
        let mut engine =
            crate::Recognizer::with_components(vec![Box::new(det)], None, vec![], catalog);
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1600, 1000));
        let rec = engine
            .recognize_input_with_options(
                super::RecognizeInput::Decoded {
                    base_name: "no_clf",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                RecognizeOptions {
                    tile_detection: detect::TileDetectionMode::Off,
                    ..RecognizeOptions::default()
                },
                None,
            )
            .unwrap();

        assert_eq!(rec.status, RecognitionStatus::NeedsReview);
        assert_eq!(rec.failure_stage, RecognitionFailureStage::Classification);
        assert_eq!(
            rec.subjects.len(),
            1,
            "无分类器时仅应接受高分重扫中的鸟类达标框"
        );
        assert!((rec.subjects[0].bbox.x1 - 0.70).abs() < 1e-6);
        assert!(rec.subjects[0].taxon.is_none());
    }

    #[test]
    fn test_two_stage_rescue_triggers_on_weak_initial_bird_and_honors_custom_gate_threshold() {
        struct WeakInitRescueDetector {
            caps: detect::DetectorCaps,
            rescue_calls: std::sync::Arc<std::sync::Mutex<usize>>,
        }
        impl detect::Detector for WeakInitRescueDetector {
            fn caps(&self) -> &detect::DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<detect::Candidate>, RecognizeError> {
                // 初检仅检出一只低于 0.35 门槛的弱鸟（0.28）
                Ok(vec![detect::Candidate {
                    bbox: BBox::new(0.10, 0.20, 0.25, 0.35),
                    score: 0.28,
                    class_id: 1,
                    clipped_at_seam: false,
                }])
            }
            fn rescue_input_size(&self) -> Option<u32> {
                Some(1280)
            }
            fn detect_rescue_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
                _include_weak_aerial: bool,
            ) -> Result<Vec<detect::RescueCandidate>, RecognizeError> {
                *self.rescue_calls.lock().unwrap() += 1;
                Ok(vec![detect::RescueCandidate {
                    bbox: BBox::new(0.65, 0.10, 0.72, 0.17),
                    score: 0.13,
                    kind: detect::RescueCandidateKind::WeakAerial("kite"),
                    clipped_at_seam: false,
                }])
            }
        }

        let (_dir, catalog) = temp_empty_catalog();
        let rescue_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let det = WeakInitRescueDetector {
            caps: detect::DetectorCaps {
                plugin_id: "det.weakinit".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into()]),
                standalone_min_score: 0.25,
            },
            rescue_calls: rescue_calls.clone(),
        };
        // 分类器对远景 kite 返回鸟纲 18%：默认 0.10 门槛通过，但自定义 0.25 门槛拦截
        let bio = StubClassifier::fixed("bioclip", "bird", "红隼", 60.0);
        let bt = MockSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            conf: 18.0,
            guard: crate::classifier::StandaloneGuardConfig::default(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let mut engine = crate::Recognizer::with_components(
            vec![Box::new(det)],
            Some(Box::new(bio)),
            vec![Box::new(bt)],
            catalog,
        );
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(1600, 1000));

        // 1. 默认守门门槛 0.10（10%）：初检弱鸟 + 补救救回的远景飞鸟同时保留（2 只）
        let rec_default = engine
            .recognize_input_with_options(
                super::RecognizeInput::Decoded {
                    base_name: "weak_init_default",
                    image: img.clone(),
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                RecognizeOptions {
                    tile_detection: detect::TileDetectionMode::Off,
                    ..RecognizeOptions::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(*rescue_calls.lock().unwrap(), 1);
        assert_eq!(rec_default.subjects.len(), 2);

        // 2. 调高守门门槛到 0.25（25%）：18% 补救候选被挡下，仅保留初检弱鸟（1 只）
        let rec_strict = engine
            .recognize_input_with_options(
                super::RecognizeInput::Decoded {
                    base_name: "weak_init_strict",
                    image: img,
                },
                super::RecognizeMode::Auto {
                    focus_override: None,
                },
                RecognizeOptions {
                    tile_detection: detect::TileDetectionMode::Off,
                    rescue_scan: detect::RescueScanConfig {
                        classifier_gate_min_prob: 0.25,
                        ..detect::RescueScanConfig::default()
                    },
                    ..RecognizeOptions::default()
                },
                None,
            )
            .unwrap();
        assert_eq!(*rescue_calls.lock().unwrap(), 2);
        assert_eq!(rec_strict.subjects.len(), 1);
    }

    #[test]
    fn test_explicit_target_classifier_id_routes_multi_bird_third_party_and_falls_back() {
        use crate::classifier::{ClassifierKind, StandaloneGuardConfig};
        use super::{RecognizeInput, RecognizeMode};
        use image::DynamicImage;

        struct InlineDetector {
            caps: detect::DetectorCaps,
            cands: Vec<detect::Candidate>,
        }
        impl detect::Detector for InlineDetector {
            fn caps(&self) -> &detect::DetectorCaps {
                &self.caps
            }
            fn detect_letterbox(
                &mut self,
                _tensor: &[f32],
                _meta: detect::LetterBoxMeta,
                _score_floor: f32,
            ) -> Result<Vec<detect::Candidate>, RecognizeError> {
                Ok(self.cands.clone())
            }
        }

        struct NamedSpecialist {
            plugin_id: String,
            cn_name: String,
            latin_name: String,
            ranks: [String; 3],
            triggers: Vec<String>,
            priority: i32,
        }
        impl Classifier for NamedSpecialist {
            fn classify(
                &mut self,
                _catalog: &CatalogDb,
                _img: &DynamicImage,
                _bbox: BBox,
            ) -> Result<Classified, RecognizeError> {
                Ok(Classified {
                    taxon: Some(photo_domain::TaxonMatch {
                        taxon_id: None,
                        cn_name: self.cn_name.clone(),
                        latin_name: self.latin_name.clone(),
                        cn_level: photo_domain::CnLevel::Species,
                        ranks: self.ranks.to_vec(),
                    }),
                    class_index: Some(1),
                    confidence: Some(93.0),
                    candidates: vec![],
                    failure: RecognitionFailureStage::None,
                    backend_plugin_id: Some(self.plugin_id.clone()),
                })
            }
            fn backend(&self) -> &'static str {
                "specialist"
            }
            fn plugin_id(&self) -> &str {
                &self.plugin_id
            }
            fn capabilities(&self) -> crate::classifier::ClassifierCapabilities {
                crate::classifier::ClassifierCapabilities {
                    plugin_id: self.plugin_id.clone(),
                    backend_id: "specialist".into(),
                    kind: ClassifierKind::DomainSpecialist {
                        domains: vec![self.ranks[2].clone()],
                        trigger_classes: self.triggers.clone(),
                        priority: self.priority,
                    },
                    can_verify_coarse: false,
                    guard: StandaloneGuardConfig {
                        min_det_score: 0.35,
                        min_confidence: 50.0,
                        allow_whole_image_fallback: true,
                    },
                }
            }
        }

        struct NamedOpenSet {
            plugin_id: String,
            cn_name: String,
            latin_name: String,
            ranks: [String; 3],
        }
        impl Classifier for NamedOpenSet {
            fn classify(
                &mut self,
                _catalog: &CatalogDb,
                _img: &DynamicImage,
                _bbox: BBox,
            ) -> Result<Classified, RecognizeError> {
                Ok(Classified {
                    taxon: Some(photo_domain::TaxonMatch {
                        taxon_id: None,
                        cn_name: self.cn_name.clone(),
                        latin_name: self.latin_name.clone(),
                        cn_level: photo_domain::CnLevel::Species,
                        ranks: self.ranks.to_vec(),
                    }),
                    class_index: Some(2),
                    confidence: Some(88.0),
                    candidates: vec![],
                    failure: RecognitionFailureStage::None,
                    backend_plugin_id: Some(self.plugin_id.clone()),
                })
            }
            fn backend(&self) -> &'static str {
                "openset"
            }
            fn plugin_id(&self) -> &str {
                &self.plugin_id
            }
        }

        let (_dir, catalog) = temp_empty_catalog();
        let bird_cls = detect::coarse_class_id("bird").unwrap();
        let insect_cls = detect::coarse_class_id("insect").unwrap();
        let det = InlineDetector {
            caps: detect::DetectorCaps {
                plugin_id: "pitta.detector.general".into(),
                input_size: 640,
                provided_classes: std::sync::Arc::from(["bird".into(), "insect".into()]),
                standalone_min_score: 0.25,
            },
            cands: vec![
                detect::Candidate {
                    bbox: BBox::new(0.10, 0.10, 0.45, 0.45),
                    score: 0.88,
                    class_id: bird_cls,
                    clipped_at_seam: false,
                },
                detect::Candidate {
                    bbox: BBox::new(0.55, 0.55, 0.90, 0.90),
                    score: 0.84,
                    class_id: insect_cls,
                    clipped_at_seam: false,
                },
            ],
        };
        let bio = NamedOpenSet {
            plugin_id: "pitta.classifier.bioclip25".into(),
            cn_name: "白头鹎".into(),
            latin_name: "Pycnonotus sinensis".into(),
            ranks: ["Animalia".into(), "Chordata".into(), "Aves".into()],
        };
        let extra_open = NamedOpenSet {
            plugin_id: "org.example.open-bio".into(),
            cn_name: "大山雀".into(),
            latin_name: "Parus minor".into(),
            ranks: ["Animalia".into(), "Chordata".into(), "Aves".into()],
        };
        let bt_official = NamedSpecialist {
            plugin_id: "pitta.classifier.birdtrace".into(),
            cn_name: "白鹭".into(),
            latin_name: "Egretta garzetta".into(),
            ranks: ["Animalia".into(), "Chordata".into(), "Aves".into()],
            triggers: vec!["bird".into()],
            priority: 200,
        };
        let bt_custom = NamedSpecialist {
            plugin_id: "org.example.china-birds-v2".into(),
            cn_name: "普通翠鸟".into(),
            latin_name: "Alcedo atthis".into(),
            ranks: ["Animalia".into(), "Chordata".into(), "Aves".into()],
            triggers: vec!["bird".into()],
            priority: 120,
        };
        let insect_spec = NamedSpecialist {
            plugin_id: "org.example.insect-net".into(),
            cn_name: "碧伟蜓".into(),
            latin_name: "Anax parthenope".into(),
            ranks: ["Animalia".into(), "Arthropoda".into(), "Insecta".into()],
            triggers: vec!["insect".into()],
            priority: 160,
        };

        let mut rec = crate::Recognizer::with_components(
            vec![Box::new(det)],
            Some(Box::new(bio)),
            vec![Box::new(bt_official), Box::new(bt_custom), Box::new(insect_spec)],
            catalog,
        )
        .with_extra_classifier(Box::new(extra_open));

        let img = DynamicImage::ImageRgb8(image::RgbImage::new(640, 640));
        let opts = RecognizeOptions {
            tile_detection: detect::TileDetectionMode::Off,
            ..RecognizeOptions::default()
        };

        // 1. Explicit 2nd bird model overrides higher-priority official BirdTrace
        let r_bird2 = rec
            .recognize_input_with_model(
                RecognizeInput::Decoded {
                    base_name: "b2",
                    image: img.clone(),
                },
                RecognizeMode::Auto {
                    focus_override: None,
                },
                opts,
                Some("org.example.china-birds-v2"),
                None,
            )
            .unwrap();
        assert_eq!(r_bird2.subjects.len(), 1);
        assert_eq!(
            r_bird2.subjects[0].backend.as_deref(),
            Some("org.example.china-birds-v2")
        );
        assert_eq!(
            r_bird2.taxon.as_ref().map(|t| t.display_name()),
            Some("普通翠鸟".into())
        );

        // 2. Explicit 3rd-party insect specialist routes directly to insect model
        let r_insect = rec
            .recognize_input_with_model(
                RecognizeInput::Decoded {
                    base_name: "ins",
                    image: img.clone(),
                },
                RecognizeMode::Auto {
                    focus_override: None,
                },
                opts,
                Some("org.example.insect-net"),
                None,
            )
            .unwrap();
        assert_eq!(r_insect.subjects.len(), 1);
        assert_eq!(
            r_insect.subjects[0].backend.as_deref(),
            Some("org.example.insect-net")
        );
        assert_eq!(
            r_insect.taxon.as_ref().map(|t| t.display_name()),
            Some("碧伟蜓".into())
        );

        // 3. Explicit extra open-set classifier routes directly to that open-set model
        let r_open2 = rec
            .recognize_input_with_model(
                RecognizeInput::Decoded {
                    base_name: "open2",
                    image: img.clone(),
                },
                RecognizeMode::Region(BBox::new(0.1, 0.1, 0.5, 0.5)),
                opts,
                Some("org.example.open-bio"),
                None,
            )
            .unwrap();
        assert_eq!(
            r_open2.subjects[0].backend.as_deref(),
            Some("org.example.open-bio")
        );

        // 4. Uninstalled model ID gracefully falls back without panicking
        rec.set_target_classifier(Some("org.example.not-installed"));
        let r_fallback = rec
            .recognize_input_with_options(
                RecognizeInput::Decoded {
                    base_name: "fb",
                    image: img,
                },
                RecognizeMode::Auto {
                    focus_override: None,
                },
                opts,
                None,
            )
            .unwrap();
        assert!(!r_fallback.subjects.is_empty());
        rec.set_target_classifier(None);
    }
}
