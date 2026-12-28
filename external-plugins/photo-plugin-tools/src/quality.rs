//! 图像技术画质评分、主体锐度与飞版判定引擎（从 photo-engine::quality 迁入 smart-cull 插件进程）。

use image::{DynamicImage, GenericImageView, RgbImage, imageops::FilterType};
use photo_domain::{BBox, FocusPoint, FocusShape, QualityMetrics};

/// 主体裁片锐度分析长边上限（小主体保持原生像素，超大框适度缩放控时）
const SUBJECT_ANALYSIS_MAX_SIDE: u32 = 768;
/// 全图背景/曝光/天空分析长边上限（快速且保真）
const FULL_ANALYSIS_MAX_SIDE: u32 = 512;
/// 独立文件评估时的解码长边上限
const STANDALONE_DECODE_MAX_SIDE: u32 = 1280;
/// 构图边缘裁切判定阈值（归一化比例）
const EDGE_CLIP_EPS: f32 = 0.015;
/// 飞版（BIF）综合得分阈值
const BIF_THRESHOLD: f32 = 0.56;

/// 画质评估输入上下文
#[derive(Debug, Clone, Default)]
pub struct QualityInput {
    /// 检测到的主主体归一化框（None = 回退中心显著区/整图）
    pub subject_bbox: Option<BBox>,
    /// 主体是否为鸟类（检测器 `bird` 或分类器 `Aves`；仅鸟类计算 `head_sharpness` 与 BIF 飞版判定）
    pub is_bird: bool,
    /// 可选：BioCLIP 图像 embedding 与「飞版 vs 停栖」文本原型的余弦差值（正值偏飞版，负值偏停栖）
    pub bif_embedding_margin: Option<f32>,
}

/// 完整画质评估报告（含分项诊断，可无损转换为 `QualityMetrics`）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityReport {
    /// 主体锐度分（0–100）
    pub subject_sharpness: f32,
    /// 鸟类头部/眼部高细节区锐度分（0–100；非鸟为 None）
    pub head_sharpness: Option<f32>,
    /// 美学/技术评分（0–100）
    pub aesthetic_score: f32,
    /// 综合画质评分（0–100）
    pub quality_score: f32,
    /// 飞版（BIF）标签（非鸟恒为 false）
    pub is_in_flight: bool,
    /// 子项：主体-背景虚化分离度（0–100）
    pub bokeh_separation: f32,
    /// 子项：构图完整度 / 裁边惩罚（0–100）
    pub framing_score: f32,
    /// 子项：主体占比甜区分（0–100）
    pub size_ratio_score: f32,
    /// 子项：曝光平衡分（0–100）
    pub exposure_score: f32,
    /// 子项：飞版综合置信度（0.0–1.0）
    pub bif_score: f32,
}

impl QualityReport {
    /// 转换为持久化与 UI 消费的轻量 `QualityMetrics`
    pub fn to_metrics(&self) -> QualityMetrics {
        QualityMetrics {
            subject_sharpness: Some(round1(self.subject_sharpness)),
            head_sharpness: self.head_sharpness.map(round1),
            aesthetic_score: Some(round1(self.aesthetic_score)),
            quality_score: Some(round1(self.quality_score)),
            is_in_flight: Some(self.is_in_flight),
        }
    }

    /// 转换为纯画质评估指标（不包含飞版姿态布尔标签，由独立图片标签插件产出）。
    pub fn to_metrics_without_bif(&self) -> QualityMetrics {
        QualityMetrics {
            subject_sharpness: Some(round1(self.subject_sharpness)),
            head_sharpness: self.head_sharpness.map(round1),
            aesthetic_score: Some(round1(self.aesthetic_score)),
            quality_score: Some(round1(self.quality_score)),
            is_in_flight: None,
        }
    }
}

/// 将相机对焦点转为近似主体框（独立评估无检测框时的回退 ROI）
pub fn focus_point_to_bbox(fp: &FocusPoint) -> BBox {
    const MIN_SIDE: f32 = 0.18;
    match fp.shape {
        FocusShape::Point => {
            let side = 0.30_f32.max(MIN_SIDE);
            BBox::new(
                fp.x - side * 0.5,
                fp.y - side * 0.5,
                fp.x + side * 0.5,
                fp.y + side * 0.5,
            )
        }
        FocusShape::Circle => {
            let side = (fp.width.max(0.0) * 1.6).max(MIN_SIDE);
            BBox::new(
                fp.x - side * 0.5,
                fp.y - side * 0.5,
                fp.x + side * 0.5,
                fp.y + side * 0.5,
            )
        }
        FocusShape::Rectangle => {
            let rw = (fp.width.max(0.0) * 1.4).max(MIN_SIDE);
            let rh = (fp.height.max(0.0) * 1.4).max(MIN_SIDE);
            let cx = fp.x + fp.width * 0.5;
            let cy = fp.y + fp.height * 0.5;
            BBox::new(cx - rw * 0.5, cy - rh * 0.5, cx + rw * 0.5, cy + rh * 0.5)
        }
    }
}

/// 对已解码图像执行完整画质评估与飞版判定。
pub fn evaluate_image_quality(img: &DynamicImage, input: &QualityInput) -> QualityReport {
    evaluate_image_quality_impl(img, input, true)
}

/// 对已解码图像执行纯画质评估（不执行飞版姿态分类，`is_in_flight = false, bif_score = 0.0`）。
pub fn evaluate_image_quality_without_bif(
    img: &DynamicImage,
    input: &QualityInput,
) -> QualityReport {
    evaluate_image_quality_impl(img, input, false)
}

/// 独立鸟类飞行姿态（飞版 / BIF）判定纯函数，供图片标签插件驱动调用。
pub fn score_bird_in_flight_image(
    img: &DynamicImage,
    subject_bbox: Option<BBox>,
    embedding_margin: Option<f32>,
    threshold: f32,
) -> (bool, f32) {
    let (w, h) = img.dimensions();
    if w < 4 || h < 4 {
        return (false, 0.0);
    }
    let valid_bbox = subject_bbox.and_then(sanitize_bbox);
    let has_distinct_bbox = valid_bbox.is_some_and(|b| b.area() < 0.92);
    let full_rgb = resize_to_max_side_rgb(img, FULL_ANALYSIS_MAX_SIDE);
    let full_luma = rgb_to_luma(&full_rgb);
    classify_bif_with_threshold(
        &full_rgb,
        &full_luma,
        valid_bbox,
        has_distinct_bbox,
        embedding_margin,
        threshold,
    )
}

fn evaluate_image_quality_impl(
    img: &DynamicImage,
    input: &QualityInput,
    include_bif: bool,
) -> QualityReport {
    let (w, h) = img.dimensions();
    if w < 4 || h < 4 {
        return QualityReport {
            subject_sharpness: 0.0,
            head_sharpness: input.is_bird.then_some(0.0),
            aesthetic_score: 0.0,
            quality_score: 0.0,
            is_in_flight: false,
            bokeh_separation: 0.0,
            framing_score: 50.0,
            size_ratio_score: 50.0,
            exposure_score: 50.0,
            bif_score: 0.0,
        };
    }

    let valid_bbox = input.subject_bbox.and_then(sanitize_bbox);
    let has_distinct_bbox = valid_bbox.is_some_and(|b| b.area() < 0.92);
    let subject_roi = if has_distinct_bbox {
        valid_bbox.unwrap()
    } else {
        // 无主体框时回退中心 60%×60% 显著区（避开边缘暗角与背景树梢）
        BBox::new(0.20, 0.20, 0.80, 0.80)
    };

    // 1. 提取主体灰度图（小主体保原生像素，大框按上限缩放）
    let subject_luma = extract_roi_luma(img, subject_roi, SUBJECT_ANALYSIS_MAX_SIDE);
    let (subject_sharpness, subject_raw_sharp) = compute_subject_sharpness(&subject_luma);

    // 2. 鸟类头部/眼部高细节峰值窗口锐度
    let head_sharpness = if input.is_bird {
        Some(compute_bird_head_sharpness(
            &subject_luma,
            subject_sharpness,
        ))
    } else {
        None
    };

    // 3. 构建全图快速分析缓冲（≤512px 长边，用于虚化分离度 / 曝光 / BIF 天空与栖木分析）
    let full_rgb = resize_to_max_side_rgb(img, FULL_ANALYSIS_MAX_SIDE);
    let full_luma = rgb_to_luma(&full_rgb);

    // 4. 美学/技术四维评分
    let bokeh_separation = compute_bokeh_separation(&full_luma, subject_roi, has_distinct_bbox);
    let framing_score = if has_distinct_bbox {
        compute_framing_score(subject_roi)
    } else {
        70.0
    };
    let size_ratio_score = if has_distinct_bbox {
        compute_size_ratio_score(subject_roi)
    } else {
        65.0
    };
    let exposure_score = compute_exposure_score(&subject_luma, &full_luma);

    let aesthetic_score = (0.35 * bokeh_separation
        + 0.25 * framing_score
        + 0.20 * size_ratio_score
        + 0.20 * exposure_score)
        .clamp(0.0, 100.0);

    // 5. 综合画质评分（锐度为核心权重 + 虚焦硬上限闸门）
    let effective_sharp = match head_sharpness {
        Some(hs) => 0.55 * hs + 0.45 * subject_sharpness,
        None => subject_sharpness,
    };
    let raw_quality = 0.65 * effective_sharp + 0.35 * aesthetic_score;
    // 严重虚焦的照片不能仅靠柔和背景/正常曝光拉到高分
    let quality_score = if effective_sharp < 30.0 {
        raw_quality.min(effective_sharp + 18.0)
    } else {
        raw_quality
    }
    .clamp(0.0, 100.0);

    // 6. BIF 飞版判定（仅鸟类；融合视觉几何线索 + 可选 BioCLIP embedding 差值）
    let (is_in_flight, bif_score) = if include_bif && input.is_bird {
        classify_bif(
            &full_rgb,
            &full_luma,
            valid_bbox,
            has_distinct_bbox,
            input.bif_embedding_margin,
        )
    } else {
        (false, 0.0)
    };

    let _ = subject_raw_sharp;

    QualityReport {
        subject_sharpness: subject_sharpness.clamp(0.0, 100.0),
        head_sharpness: head_sharpness.map(|v| v.clamp(0.0, 100.0)),
        aesthetic_score,
        quality_score,
        is_in_flight,
        bokeh_separation,
        framing_score,
        size_ratio_score,
        exposure_score,
        bif_score,
    }
}

// ---------------------------------------------------------------------------
// 内部灰度缓冲与核心算法
// ---------------------------------------------------------------------------

struct LumaGrid {
    w: usize,
    h: usize,
    data: Vec<f32>, // 0.0..=255.0
}

impl LumaGrid {
    #[inline]
    fn get(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.w + x]
    }

    fn downsample_half(&self) -> Option<Self> {
        let nw = self.w / 2;
        let nh = self.h / 2;
        if nw < 6 || nh < 6 {
            return None;
        }
        let mut out = vec![0.0_f32; nw * nh];
        for y in 0..nh {
            let sy = y * 2;
            for x in 0..nw {
                let sx = x * 2;
                let sum = self.get(sx, sy)
                    + self.get(sx + 1, sy)
                    + self.get(sx, sy + 1)
                    + self.get(sx + 1, sy + 1);
                out[y * nw + x] = sum * 0.25;
            }
        }
        Some(Self {
            w: nw,
            h: nh,
            data: out,
        })
    }
}

fn sanitize_bbox(b: BBox) -> Option<BBox> {
    if !b.x1.is_finite() || !b.y1.is_finite() || !b.x2.is_finite() || !b.y2.is_finite() {
        return None;
    }
    let x1 = b.x1.min(b.x2).clamp(0.0, 1.0);
    let y1 = b.y1.min(b.y2).clamp(0.0, 1.0);
    let x2 = b.x2.max(b.x1).clamp(0.0, 1.0);
    let y2 = b.y2.max(b.y1).clamp(0.0, 1.0);
    if (x2 - x1) < 0.005 || (y2 - y1) < 0.005 {
        return None;
    }
    Some(BBox { x1, y1, x2, y2 })
}

fn resize_to_max_side_rgb(img: &DynamicImage, max_side: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest <= max_side {
        return img.to_rgb8();
    }
    let scale = max_side as f32 / longest as f32;
    let nw = ((w as f32 * scale).round() as u32).max(4);
    let nh = ((h as f32 * scale).round() as u32).max(4);
    img.resize_exact(nw, nh, FilterType::Triangle).to_rgb8()
}

fn extract_roi_luma(img: &DynamicImage, roi: BBox, max_side: u32) -> LumaGrid {
    let (w, h) = img.dimensions();
    let px1 = ((roi.x1 * w as f32).floor() as u32).min(w.saturating_sub(1));
    let py1 = ((roi.y1 * h as f32).floor() as u32).min(h.saturating_sub(1));
    let px2 = ((roi.x2 * w as f32).ceil() as u32).clamp(px1 + 1, w);
    let py2 = ((roi.y2 * h as f32).ceil() as u32).clamp(py1 + 1, h);
    let cw = (px2 - px1).max(1);
    let ch = (py2 - py1).max(1);

    let cropped = img.crop_imm(px1, py1, cw, ch);
    let rgb = resize_to_max_side_rgb(&cropped, max_side);
    rgb_to_luma(&rgb)
}

fn rgb_to_luma(rgb: &RgbImage) -> LumaGrid {
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let raw = rgb.as_raw();
    let mut data = Vec::with_capacity(w * h);
    for chunk in raw.chunks_exact(3) {
        let y = 0.299 * chunk[0] as f32 + 0.587 * chunk[1] as f32 + 0.114 * chunk[2] as f32;
        data.push(y);
    }
    LumaGrid { w, h, data }
}

/// 单个矩形区域内的拉普拉斯方差（RMS）与 Tenengrad Sobel 梯度均方根
struct RegionSharpMetrics {
    lap_rms: f32,
    ten_rms: f32,
    mean_y: f32,
    std_y: f32,
}

fn measure_region_sharpness(
    grid: &LumaGrid,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> RegionSharpMetrics {
    let sx = x0.max(1);
    let sy = y0.max(1);
    let ex = x1.min(grid.w.saturating_sub(1));
    let ey = y1.min(grid.h.saturating_sub(1));
    if ex <= sx || ey <= sy {
        return RegionSharpMetrics {
            lap_rms: 0.0,
            ten_rms: 0.0,
            mean_y: 128.0,
            std_y: 0.0,
        };
    }

    let mut count = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut sum_y2 = 0.0_f64;
    let mut sum_lap = 0.0_f64;
    let mut sum_lap2 = 0.0_f64;
    let mut sum_ten2 = 0.0_f64;

    let w = grid.w;
    let d = &grid.data;
    for y in sy..ey {
        let row_up = (y - 1) * w;
        let row = y * w;
        let row_dn = (y + 1) * w;
        for x in sx..ex {
            let c = d[row + x] as f64;
            let l = d[row + x - 1] as f64;
            let r = d[row + x + 1] as f64;
            let u = d[row_up + x] as f64;
            let dn = d[row_dn + x] as f64;
            let ul = d[row_up + x - 1] as f64;
            let ur = d[row_up + x + 1] as f64;
            let dl = d[row_dn + x - 1] as f64;
            let dr = d[row_dn + x + 1] as f64;

            sum_y += c;
            sum_y2 += c * c;

            // 4-邻域离散拉普拉斯
            let lap = u + dn + l + r - 4.0 * c;
            sum_lap += lap;
            sum_lap2 += lap * lap;

            // Sobel 梯度（除以 4 归一化到像素差量纲）
            let gx = (-ul + ur - 2.0 * l + 2.0 * r - dl + dr) * 0.25;
            let gy = (-ul - 2.0 * u - ur + dl + 2.0 * dn + dr) * 0.25;
            sum_ten2 += gx * gx + gy * gy;

            count += 1.0;
        }
    }

    if count <= 0.0 {
        return RegionSharpMetrics {
            lap_rms: 0.0,
            ten_rms: 0.0,
            mean_y: 128.0,
            std_y: 0.0,
        };
    }

    let mean_y = sum_y / count;
    let var_y = (sum_y2 / count - mean_y * mean_y).max(0.0);
    let mean_lap = sum_lap / count;
    let var_lap = (sum_lap2 / count - mean_lap * mean_lap).max(0.0);
    let mean_ten2 = (sum_ten2 / count).max(0.0);

    RegionSharpMetrics {
        lap_rms: var_lap.sqrt() as f32,
        ten_rms: mean_ten2.sqrt() as f32,
        mean_y: mean_y as f32,
        std_y: var_y.sqrt() as f32,
    }
}

/// 将原始锐度指标按主体亮度与对比度归一化后映射到 0..100。
fn normalize_sharpness_energy(lap_rms: f32, ten_rms: f32, mean_y: f32, std_y: f32) -> (f32, f32) {
    // 对比度归一化：弱光低反差清晰鸟不吃亏，全平图因下限钳制仍归 0
    let contrast_scale = (std_y.clamp(16.0, 72.0) / 42.0).max(0.38);
    // 亮度温和补偿：避免暗羽鸟过低估，同时不放大近黑噪点
    let luma_scale = if mean_y < 18.0 {
        1.15
    } else if mean_y < 70.0 {
        (mean_y / 70.0).clamp(0.72, 1.0)
    } else {
        1.0
    };
    let denom = contrast_scale * luma_scale;

    let lap_n = lap_rms / denom;
    let ten_n = ten_rms / denom;

    // 噪点抑制：若拉普拉斯远高于梯度（纯高频椒盐/高感噪点），温和压制拉普拉斯占比
    let effective_lap = if ten_n > 0.1 {
        lap_n.min(ten_n * 2.6 + 4.0)
    } else {
        lap_n * 0.4
    };
    let combined = 0.52 * effective_lap + 0.48 * ten_n;

    // 单调平滑映射到 0..100：combined ≈ 0 → 0, ~14 → ~50, ~32 → ~75, ~60 → ~89
    let score = if combined <= 0.0 || !combined.is_finite() {
        0.0
    } else {
        100.0 * (1.0 - (-combined / 22.0).exp())
    };
    (score.clamp(0.0, 100.0), combined)
}

/// 在主体裁片内计算多尺度（1× + 0.5×）聚焦加权主体锐度（0–100）。
///
/// 通过 4×4 局部网格取前 40% 高能块均值，避免展翅飞鸟框内的空白天空/背景角落拉低主体锐度。
fn compute_subject_sharpness(subject: &LumaGrid) -> (f32, f32) {
    let whole = measure_region_sharpness(subject, 0, 0, subject.w, subject.h);
    let (scale1_lap, scale1_ten) = top_tile_sharpness(subject, 4, 4, 0.40);

    // 半尺度 0.5×：结构边缘清晰度，辅助抑制纯 1px 高感噪点
    let (combined_lap, combined_ten) = if let Some(half) = subject.downsample_half() {
        let (s2_lap, s2_ten) = top_tile_sharpness(&half, 3, 3, 0.45);
        // 1× 权重 0.68（精细合焦细节）+ 0.5× 权重 0.32（宏观结构清晰度）
        (
            0.68 * scale1_lap + 0.32 * (s2_lap * 1.15),
            0.68 * scale1_ten + 0.32 * (s2_ten * 1.15),
        )
    } else {
        (scale1_lap, scale1_ten)
    };

    normalize_sharpness_energy(combined_lap, combined_ten, whole.mean_y, whole.std_y)
}

/// 将区域切分为 `cols × rows` 网格，按综合锐度取前 `top_ratio` 高能格的加权均值。
fn top_tile_sharpness(grid: &LumaGrid, cols: usize, rows: usize, top_ratio: f32) -> (f32, f32) {
    if grid.w < cols * 4 || grid.h < rows * 4 {
        let m = measure_region_sharpness(grid, 0, 0, grid.w, grid.h);
        return (m.lap_rms, m.ten_rms);
    }

    let mut tiles: Vec<(f32, f32, f32)> = Vec::with_capacity(cols * rows);
    for r in 0..rows {
        let y0 = r * grid.h / rows;
        let y1 = (r + 1) * grid.h / rows;
        for c in 0..cols {
            let x0 = c * grid.w / cols;
            let x1 = (c + 1) * grid.w / cols;
            let m = measure_region_sharpness(grid, x0, y0, x1, y1);
            let energy = 0.52 * m.lap_rms + 0.48 * m.ten_rms;
            tiles.push((energy, m.lap_rms, m.ten_rms));
        }
    }
    tiles.sort_by(|a, b| b.0.total_cmp(&a.0));
    let keep = ((tiles.len() as f32 * top_ratio).ceil() as usize).clamp(1, tiles.len());
    let mut sum_lap = 0.0_f32;
    let mut sum_ten = 0.0_f32;
    for &(_, lap, ten) in &tiles[..keep] {
        sum_lap += lap;
        sum_ten += ten;
    }
    (sum_lap / keep as f32, sum_ten / keep as f32)
}

/// 鸟类头部/眼部高细节区锐度（0–100）：
/// 在鸟框上部 65% 的 4×3 重叠候选窗内寻找眼/喙/头部羽纹的高细节峰值窗口。
fn compute_bird_head_sharpness(subject: &LumaGrid, fallback_subject: f32) -> f32 {
    if subject.w < 16 || subject.h < 16 {
        return fallback_subject;
    }
    let whole = measure_region_sharpness(subject, 0, 0, subject.w, subject.h);
    let win_w = ((subject.w as f32 * 0.30).round() as usize).max(6);
    let win_h = ((subject.h as f32 * 0.30).round() as usize).max(6);
    let max_y = ((subject.h as f32 * 0.65).round() as usize)
        .max(win_h)
        .min(subject.h);
    let step_x = ((subject.w.saturating_sub(win_w)) / 3).max(1);
    let step_y = ((max_y.saturating_sub(win_h)) / 2).max(1);

    let mut scores: Vec<f32> = Vec::new();
    let mut y = 0usize;
    while y + win_h <= max_y {
        let mut x = 0usize;
        while x + win_w <= subject.w {
            let m = measure_region_sharpness(subject, x, y, x + win_w, y + win_h);
            // 结合整框对比度基准与局部窗口对比度，防止空窗被过度放大
            let ref_std = whole.std_y.max(m.std_y * 0.75);
            let (s, _) = normalize_sharpness_energy(m.lap_rms, m.ten_rms, m.mean_y, ref_std);
            scores.push(s);
            if x + win_w == subject.w {
                break;
            }
            x = (x + step_x).min(subject.w - win_w);
        }
        if y + win_h == max_y {
            break;
        }
        y = (y + step_y).min(max_y - win_h);
    }

    if scores.is_empty() {
        return fallback_subject;
    }
    scores.sort_by(|a, b| b.total_cmp(a));
    // 取前 2 峰值窗口均值（抗单点高光/杂草干扰）
    let top_n = scores.len().min(2);
    let peak = scores[..top_n].iter().sum::<f32>() / top_n as f32;
    peak.clamp(0.0, 100.0)
}

/// 主体-背景虚化分离度（Bokeh Isolation, 0–100）：
/// 在同一尺度全图上比较主体内部高能锐度与外部背景平均锐度。
fn compute_bokeh_separation(full: &LumaGrid, roi: BBox, has_distinct_bbox: bool) -> f32 {
    let bx1 = ((roi.x1 * full.w as f32).floor() as usize).clamp(1, full.w.saturating_sub(2));
    let by1 = ((roi.y1 * full.h as f32).floor() as usize).clamp(1, full.h.saturating_sub(2));
    let bx2 = ((roi.x2 * full.w as f32).ceil() as usize).clamp(bx1 + 1, full.w.saturating_sub(1));
    let by2 = ((roi.y2 * full.h as f32).ceil() as usize).clamp(by1 + 1, full.h.saturating_sub(1));

    let mut subj_sum = 0.0_f64;
    let mut subj_cnt = 0.0_f64;
    let mut bg_sum = 0.0_f64;
    let mut bg_cnt = 0.0_f64;

    let w = full.w;
    let d = &full.data;
    for y in 1..full.h.saturating_sub(1) {
        let row_up = (y - 1) * w;
        let row = y * w;
        let row_dn = (y + 1) * w;
        let in_y = y >= by1 && y < by2;
        for x in 1..full.w.saturating_sub(1) {
            let gx = (d[row + x + 1] - d[row + x - 1]) as f64;
            let gy = (d[row_dn + x] - d[row_up + x]) as f64;
            let g = (gx * gx + gy * gy).sqrt();
            if in_y && x >= bx1 && x < bx2 {
                subj_sum += g;
                subj_cnt += 1.0;
            } else {
                bg_sum += g;
                bg_cnt += 1.0;
            }
        }
    }

    if subj_cnt < 4.0 || bg_cnt < 4.0 {
        return 60.0;
    }

    let subj_mean = (subj_sum / subj_cnt) as f32;
    let bg_mean = (bg_sum / bg_cnt) as f32;

    if subj_mean < 1.5 {
        // 主体自身无纹理/完全失焦，不给虚化高分
        return 25.0;
    }

    let ratio = (subj_mean + 1.5) / (bg_mean + 1.5);
    // ratio = 0.5 → ~28, ratio = 1.0 → ~55, ratio = 2.0 → ~80, ratio >= 3.5 → ~96
    let mut score = if ratio >= 1.0 {
        55.0 + 45.0 * (1.0 - (-(ratio - 1.0) / 1.4).exp())
    } else {
        55.0 * ratio.clamp(0.15, 1.0)
    };

    // 极干净的背景（大光圈奶油虚化或纯蓝天，bg_mean < 4.0）且主体清晰时额外肯定
    if bg_mean < 4.0 && subj_mean >= 8.0 {
        score = score.max(88.0);
    }
    if !has_distinct_bbox {
        // 无明确框时收敛回温和区间
        score = 0.7 * score + 0.3 * 65.0;
    }
    score.clamp(0.0, 100.0)
}

/// 构图完整度与裁边惩罚（0–100）：主体触碰/被画面边缘切断时显著扣分。
fn compute_framing_score(bbox: BBox) -> f32 {
    let margins = [bbox.x1, bbox.y1, 1.0 - bbox.x2, 1.0 - bbox.y2];
    let clipped_edges = margins.iter().filter(|&&m| m < EDGE_CLIP_EPS).count();

    if clipped_edges > 0 {
        return match clipped_edges {
            1 => 50.0,
            2 => 26.0,
            3 => 12.0,
            _ => 5.0,
        };
    }

    // 未裁边：检查最小留白余量（< 0.04 偏局促，>= 0.05 舒适呼吸感）
    let min_margin = margins.into_iter().fold(1.0_f32, f32::min);
    let margin_score = if min_margin >= 0.05 {
        92.0
    } else {
        72.0 + ((min_margin - EDGE_CLIP_EPS) / (0.05 - EDGE_CLIP_EPS)).clamp(0.0, 1.0) * 20.0
    };

    // 三分线/黄金区构图微调加分（最多 +8）
    let cx = (bbox.x1 + bbox.x2) * 0.5;
    let cy = (bbox.y1 + bbox.y2) * 0.5;
    let dist_thirds = ((cx - 0.333)
        .abs()
        .min((cx - 0.667).abs())
        .min((cx - 0.5).abs() + 0.06))
        + ((cy - 0.333)
            .abs()
            .min((cy - 0.667).abs())
            .min((cy - 0.5).abs() + 0.06));
    let thirds_bonus = (1.0 - (dist_thirds / 0.45).clamp(0.0, 1.0)) * 8.0;

    (margin_score + thirds_bonus).clamp(0.0, 100.0)
}

/// 主体占比甜区分（0–100）：野生动物/拍鸟最佳主体面积占比约 6%–45%。
fn compute_size_ratio_score(bbox: BBox) -> f32 {
    let area = bbox.area().clamp(0.0, 1.0);
    if area < 0.005 {
        15.0
    } else if area < 0.06 {
        // 0.005 → 20, 0.06 → 88
        let t = ((area - 0.005) / (0.06 - 0.005)).sqrt();
        20.0 + t * 68.0
    } else if area <= 0.45 {
        // 甜区：0.15–0.28 满分附近
        let center_dist = (area - 0.22).abs() / 0.23;
        100.0 - center_dist.clamp(0.0, 1.0) * 10.0
    } else if area <= 0.80 {
        // 偏挤：0.45 → 90, 0.80 → 55
        let t = (area - 0.45) / 0.35;
        90.0 - t * 35.0
    } else {
        // 几乎撑满：55 → 38
        let t = ((area - 0.80) / 0.20).clamp(0.0, 1.0);
        55.0 - t * 17.0
    }
}

/// 曝光平衡分（0–100）：主体权重 65% + 全图权重 35%，惩罚高光死白与暗部死黑。
fn compute_exposure_score(subject: &LumaGrid, full: &LumaGrid) -> f32 {
    let subj_exp = exposure_score_of_grid(subject);
    let full_exp = exposure_score_of_grid(full);
    (0.65 * subj_exp + 0.35 * full_exp).clamp(0.0, 100.0)
}

fn exposure_score_of_grid(grid: &LumaGrid) -> f32 {
    if grid.data.is_empty() {
        return 50.0;
    }
    let n = grid.data.len() as f32;
    let mut hi_clip = 0usize;
    let mut lo_clip = 0usize;
    let mut sum = 0.0_f64;
    let mut hist = [0u32; 256];

    for &y in &grid.data {
        let b = y.round().clamp(0.0, 255.0) as usize;
        hist[b] += 1;
        sum += y as f64;
        if b >= 250 {
            hi_clip += 1;
        }
        if b <= 5 {
            lo_clip += 1;
        }
    }

    let hi_frac = hi_clip as f32 / n;
    let lo_frac = lo_clip as f32 / n;
    let mean = (sum / n as f64) as f32;

    // 计算 5%–95% 有效影调跨度
    let p05 = percentile_from_hist(&hist, grid.data.len(), 0.05) as f32;
    let p95 = percentile_from_hist(&hist, grid.data.len(), 0.95) as f32;
    let spread = (p95 - p05).max(0.0);

    let mut score = 100.0_f32;
    // 过曝死白扣分更重（鸟羽死白不可恢复）
    if hi_frac > 0.015 {
        score -= ((hi_frac - 0.015) * 230.0).min(55.0);
    }
    // 死黑欠曝扣分
    if lo_frac > 0.02 {
        score -= ((lo_frac - 0.02) * 170.0).min(45.0);
    }
    // 均值严重偏移甜区 [52, 202]
    if mean < 52.0 {
        score -= ((52.0 - mean) * 0.75).min(30.0);
    } else if mean > 202.0 {
        score -= ((mean - 202.0) * 0.95).min(38.0);
    }
    // 极度发灰无反差
    if spread < 35.0 {
        score -= ((35.0 - spread) * 0.5).min(15.0);
    }

    score.clamp(0.0, 100.0)
}

fn percentile_from_hist(hist: &[u32; 256], total: usize, p: f32) -> usize {
    let target = ((total as f32) * p).round() as u32;
    let mut acc = 0u32;
    for (bin, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if acc >= target {
            return bin;
        }
    }
    255
}

/// 飞版（Bird in Flight, BIF）综合判定：
/// 1. 开阔天空/均匀背景占比（`sky_open_ratio`）
/// 2. 鸟体下方紧邻条带无树枝/地面栖木支撑（`no_perch_below`）
/// 3. 展翅纵横比几何线索（`wingspan_cue`）
/// 4. 主体框四角开阔度（`corner_open_ratio`：展翅鸟在矩形框四角留出大量天空/背景）
/// 5. 可选 BioCLIP embedding 余弦差值（`bif_embedding_margin`）
fn classify_bif(
    full_rgb: &RgbImage,
    full_luma: &LumaGrid,
    bbox: Option<BBox>,
    has_distinct_bbox: bool,
    embedding_margin: Option<f32>,
) -> (bool, f32) {
    classify_bif_with_threshold(
        full_rgb,
        full_luma,
        bbox,
        has_distinct_bbox,
        embedding_margin,
        BIF_THRESHOLD,
    )
}

fn classify_bif_with_threshold(
    full_rgb: &RgbImage,
    full_luma: &LumaGrid,
    bbox: Option<BBox>,
    has_distinct_bbox: bool,
    embedding_margin: Option<f32>,
    threshold: f32,
) -> (bool, f32) {
    let (w, h) = (full_rgb.width() as usize, full_rgb.height() as usize);
    let roi = if has_distinct_bbox {
        bbox.unwrap()
    } else {
        BBox::new(0.20, 0.20, 0.80, 0.80)
    };

    let bx1 = ((roi.x1 * w as f32).floor() as usize).clamp(1, w.saturating_sub(2));
    let by1 = ((roi.y1 * h as f32).floor() as usize).clamp(1, h.saturating_sub(2));
    let bx2 = ((roi.x2 * w as f32).ceil() as usize).clamp(bx1 + 1, w.saturating_sub(1));
    let by2 = ((roi.y2 * h as f32).ceil() as usize).clamp(by1 + 1, h.saturating_sub(1));
    let bw = (bx2 - bx1).max(1);
    let bh = (by2 - by1).max(1);

    // 1. 背景区域统计：天空/均匀低纹理占比 & 背景均值色彩（供框角比对）
    let mut bg_total = 0usize;
    let mut bg_sky_open = 0usize;
    let mut bg_r_sum = 0.0_f64;
    let mut bg_g_sum = 0.0_f64;
    let mut bg_b_sum = 0.0_f64;

    for y in 1..h.saturating_sub(1) {
        let in_y = y >= by1 && y < by2;
        for x in 1..w.saturating_sub(1) {
            if in_y && x >= bx1 && x < bx2 {
                continue;
            }
            let p = full_rgb.get_pixel(x as u32, y as u32).0;
            let grad = local_grad(full_luma, x, y);
            bg_total += 1;
            bg_r_sum += p[0] as f64;
            bg_g_sum += p[1] as f64;
            bg_b_sum += p[2] as f64;
            if is_sky_or_open_air_pixel(p, grad) {
                bg_sky_open += 1;
            }
        }
    }

    let sky_open_ratio = if bg_total > 0 {
        bg_sky_open as f32 / bg_total as f32
    } else {
        0.0
    };
    let bg_mean_rgb = if bg_total > 0 {
        [
            (bg_r_sum / bg_total as f64) as f32,
            (bg_g_sum / bg_total as f64) as f32,
            (bg_b_sum / bg_total as f64) as f32,
        ]
    } else {
        [180.0, 200.0, 220.0]
    };

    // 2. 下方栖木检测：检查紧邻鸟框底部下方条带（以及鸟框最底 12% 边缘），
    //    停栖鸟脚下通常有高纹理/暗色枝干或地面，飞版鸟下方多为均匀天空/远景
    let below_y1 = by2.min(h.saturating_sub(2));
    let below_y2 = (by2 + (bh / 4).clamp(4, 36)).min(h.saturating_sub(1));
    let mut below_total = 0usize;
    let mut below_open = 0usize;
    if below_y2 > below_y1 {
        for y in below_y1..below_y2 {
            for x in bx1..bx2 {
                let p = full_rgb.get_pixel(x as u32, y as u32).0;
                let grad = local_grad(full_luma, x, y);
                below_total += 1;
                if is_sky_or_open_air_pixel(p, grad)
                    || (grad < 8.0 && color_dist(p, bg_mean_rgb) < 38.0)
                {
                    below_open += 1;
                }
            }
        }
    }
    let no_perch_below = if below_total > 0 {
        below_open as f32 / below_total as f32
    } else if roi.y2 > 0.95 {
        // 鸟贴底边，更可能是站在地面/栖木上
        0.15
    } else {
        sky_open_ratio
    };

    // 3. 展翅纵横比几何线索（宽展翅或俯冲大长宽比）
    let wingspan_cue = if has_distinct_bbox {
        let aspect = (bw as f32) / (bh as f32);
        if aspect >= 1.35 {
            // 横向展翅（w/h 1.35 → 0.55, 2.2+ → 1.0）
            (0.55 + ((aspect - 1.35) / 0.85) * 0.45).clamp(0.0, 1.0)
        } else if aspect >= 1.05 {
            // 略宽（滑翔/斜飞，中等线索）
            0.35 + ((aspect - 1.05) / 0.30) * 0.20
        } else if aspect <= 0.65 {
            // 极窄俯冲/仰飞：弱中等线索
            0.30
        } else {
            // 偏竖直/紧凑停栖姿态
            0.15
        }
    } else {
        0.35
    };

    // 4. 鸟框四角背景占比（展翅鸟在矩形框四角暴露出大量与背景一致的像素）
    let cw = (bw / 4).max(2);
    let ch = (bh / 4).max(2);
    let corner_rects = [
        (bx1, by1, (bx1 + cw).min(bx2), (by1 + ch).min(by2)),
        (
            bx2.saturating_sub(cw).max(bx1),
            by1,
            bx2,
            (by1 + ch).min(by2),
        ),
        (
            bx1,
            by2.saturating_sub(ch).max(by1),
            (bx1 + cw).min(bx2),
            by2,
        ),
        (
            bx2.saturating_sub(cw).max(bx1),
            by2.saturating_sub(ch).max(by1),
            bx2,
            by2,
        ),
    ];
    let mut corner_total = 0usize;
    let mut corner_bg = 0usize;
    for (cx1, cy1, cx2, cy2) in corner_rects {
        for y in cy1..cy2 {
            for x in cx1..cx2 {
                let p = full_rgb.get_pixel(x as u32, y as u32).0;
                let grad = local_grad(full_luma, x, y);
                corner_total += 1;
                if is_sky_or_open_air_pixel(p, grad)
                    || (grad < 8.0 && color_dist(p, bg_mean_rgb) < 35.0)
                {
                    corner_bg += 1;
                }
            }
        }
    }
    let corner_open_ratio = if corner_total > 0 {
        corner_bg as f32 / corner_total as f32
    } else {
        0.0
    };

    // 视觉融合分：若停栖在明显枝干上（no_perch_below 极低），即使背景偏蓝天也应谨慎抑制误判
    let mut visual_score = 0.34 * sky_open_ratio
        + 0.26 * no_perch_below
        + 0.24 * wingspan_cue
        + 0.16 * corner_open_ratio;
    if no_perch_below < 0.30 {
        visual_score *= 0.65;
    }

    let final_score = match embedding_margin.filter(|m| m.is_finite()) {
        Some(margin) => {
            // BioCLIP 余弦差值 sigmoid：+0.05 → ~0.71, +0.10 → ~0.86, -0.05 → ~0.29
            let emb_prob = 1.0 / (1.0 + (-margin * 18.0).exp());
            (0.45 * emb_prob + 0.55 * visual_score).clamp(0.0, 1.0)
        }
        None => visual_score.clamp(0.0, 1.0),
    };

    (final_score >= threshold, final_score)
}

#[inline]
fn local_grad(luma: &LumaGrid, x: usize, y: usize) -> f32 {
    let gx = luma.get(x + 1, y) - luma.get(x - 1, y);
    let gy = luma.get(x, y + 1) - luma.get(x, y - 1);
    (gx * gx + gy * gy).sqrt() * 0.5
}

#[inline]
fn color_dist(p: [u8; 3], mean: [f32; 3]) -> f32 {
    let dr = p[0] as f32 - mean[0];
    let dg = p[1] as f32 - mean[1];
    let db = p[2] as f32 - mean[2];
    (dr * dr + dg * dg + db * db).sqrt()
}

/// 判断像素是否属于天空/开阔远景（蓝天、明亮灰白云天或极平滑远景虚化）
#[inline]
fn is_sky_or_open_air_pixel(p: [u8; 3], grad: f32) -> bool {
    if grad > 12.0 {
        return false;
    }
    let r = p[0] as f32;
    let g = p[1] as f32;
    let b = p[2] as f32;
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let sat = if max_c > 1.0 {
        (max_c - min_c) / max_c
    } else {
        0.0
    };

    // 1. 蓝/青色晴空
    let is_blue_sky = b >= r + 8.0 && b >= g - 8.0 && y >= 90.0 && grad < 10.0;
    // 2. 明亮阴天/薄雾高空
    let is_overcast_sky = y >= 178.0 && sat <= 0.18 && grad < 8.0;
    // 3. 极度平滑的低纹理远景（开阔水面/雾气/远山虚化，排除暗绿林冠）
    let is_smooth_open = grad < 3.0 && y >= 110.0 && !(g > r + 14.0 && g > b + 14.0);

    is_blue_sky || is_overcast_sky || is_smooth_open
}

#[inline]
fn round1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// 生成背景平滑、中央主体带高频羽纹细节的合成清晰测试图
    fn make_sharp_subject_image(w: u32, h: u32, bbox: BBox) -> DynamicImage {
        let mut img = RgbImage::from_pixel(w, h, Rgb([140, 175, 220])); // 平滑蓝天背景
        let x1 = (bbox.x1 * w as f32) as u32;
        let y1 = (bbox.y1 * h as f32) as u32;
        let x2 = (bbox.x2 * w as f32) as u32;
        let y2 = (bbox.y2 * h as f32) as u32;
        for y in y1..y2.min(h) {
            for x in x1..x2.min(w) {
                // 清晰羽纹网格 + 头部高对比眼圈图案
                let stripe = if ((x + y) / 2) % 2 == 0 { 205 } else { 55 };
                let fine = if (x % 3 == 0) ^ (y % 3 == 0) { 30 } else { 0 };
                let v = (stripe as i32 + fine).clamp(20, 235) as u8;
                img.put_pixel(
                    x,
                    y,
                    Rgb([v, (v as f32 * 0.88) as u8, (v as f32 * 0.72) as u8]),
                );
            }
        }
        DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn test_sharp_subject_scores_strictly_higher_than_blurred() {
        let bbox = BBox::new(0.25, 0.25, 0.75, 0.75);
        let sharp_img = make_sharp_subject_image(320, 240, bbox);
        let blurred_img = sharp_img.blur(4.0);

        let input = QualityInput {
            subject_bbox: Some(bbox),
            is_bird: true,
            bif_embedding_margin: None,
        };
        let sharp_rep = evaluate_image_quality(&sharp_img, &input);
        let blur_rep = evaluate_image_quality(&blurred_img, &input);

        assert!(
            sharp_rep.subject_sharpness > blur_rep.subject_sharpness + 25.0,
            "清晰主体锐度 ({:.1}) 应显著高于模糊版本 ({:.1})",
            sharp_rep.subject_sharpness,
            blur_rep.subject_sharpness
        );
        assert!(
            sharp_rep.head_sharpness.unwrap() > blur_rep.head_sharpness.unwrap() + 25.0,
            "清晰鸟头锐度 ({:?}) 应显著高于模糊版本 ({:?})",
            sharp_rep.head_sharpness,
            blur_rep.head_sharpness
        );
        assert!(
            sharp_rep.quality_score > blur_rep.quality_score + 20.0,
            "清晰图综合画质 ({:.1}) 应显著高于模糊图 ({:.1})",
            sharp_rep.quality_score,
            blur_rep.quality_score
        );
    }

    #[test]
    fn test_subject_sharpness_ignores_busy_background_foliage() {
        // 背景铺满高频噪点/树叶，但主体本身是虚焦平缓的；对比主体清晰 + 平滑背景
        let bbox = BBox::new(0.30, 0.30, 0.70, 0.70);
        let mut blurry_bird_busy_bg = RgbImage::new(320, 240);
        for y in 0..240u32 {
            for x in 0..320u32 {
                // 杂乱高亮高频枝叶背景
                let bg = if (x ^ y) & 1 == 0 { 220 } else { 30 };
                blurry_bird_busy_bg.put_pixel(x, y, Rgb([40, bg, 40]));
            }
        }
        // 主体框内画低频模糊平滑椭圆
        for y in 72..168u32 {
            for x in 96..224u32 {
                blurry_bird_busy_bg.put_pixel(x, y, Rgb([120, 115, 110]));
            }
        }
        let busy_rep = evaluate_image_quality(
            &DynamicImage::ImageRgb8(blurry_bird_busy_bg),
            &QualityInput {
                subject_bbox: Some(bbox),
                is_bird: false,
                bif_embedding_margin: None,
            },
        );
        assert!(
            busy_rep.subject_sharpness < 20.0,
            "主体框内平滑失焦时不应被背景高频枝叶骗出高锐度，实际={:.1}",
            busy_rep.subject_sharpness
        );
        assert_eq!(
            busy_rep.head_sharpness, None,
            "非鸟主体不产出 head_sharpness"
        );
        assert!(!busy_rep.is_in_flight, "非鸟主体不标飞版");
    }

    #[test]
    fn test_border_clipped_subject_is_penalized_in_framing_and_quality() {
        let centered_bbox = BBox::new(0.25, 0.25, 0.70, 0.70);
        let clipped_bbox = BBox::new(0.0, 0.0, 0.45, 0.45); // 上、左两条边同时被裁切

        let img_centered = make_sharp_subject_image(320, 240, centered_bbox);
        let img_clipped = make_sharp_subject_image(320, 240, clipped_bbox);

        let rep_ok = evaluate_image_quality(
            &img_centered,
            &QualityInput {
                subject_bbox: Some(centered_bbox),
                is_bird: true,
                bif_embedding_margin: None,
            },
        );
        let rep_clip = evaluate_image_quality(
            &img_clipped,
            &QualityInput {
                subject_bbox: Some(clipped_bbox),
                is_bird: true,
                bif_embedding_margin: None,
            },
        );

        assert!(
            rep_ok.framing_score > rep_clip.framing_score + 40.0,
            "居中完整构图 ({:.1}) 应远高于双边裁切构图 ({:.1})",
            rep_ok.framing_score,
            rep_clip.framing_score
        );
        assert!(
            rep_ok.aesthetic_score > rep_clip.aesthetic_score + 10.0,
            "居中完整美学分 ({:.1}) 应高于裁切构图 ({:.1})",
            rep_ok.aesthetic_score,
            rep_clip.aesthetic_score
        );
        assert!(rep_ok.quality_score > rep_clip.quality_score);
    }

    #[test]
    fn test_exposure_penalizes_blown_highlights_and_crushed_shadows() {
        let bbox = BBox::new(0.25, 0.25, 0.75, 0.75);
        let balanced = make_sharp_subject_image(240, 180, bbox);
        let blown = DynamicImage::ImageRgb8(RgbImage::from_pixel(240, 180, Rgb([254, 254, 254])));
        let crushed = DynamicImage::ImageRgb8(RgbImage::from_pixel(240, 180, Rgb([2, 2, 2])));

        let input = QualityInput {
            subject_bbox: Some(bbox),
            is_bird: false,
            bif_embedding_margin: None,
        };
        let rep_ok = evaluate_image_quality(&balanced, &input);
        let rep_blown = evaluate_image_quality(&blown, &input);
        let rep_crushed = evaluate_image_quality(&crushed, &input);

        assert!(rep_ok.exposure_score > rep_blown.exposure_score + 30.0);
        assert!(rep_ok.exposure_score > rep_crushed.exposure_score + 30.0);
    }

    #[test]
    fn test_bif_detects_in_flight_bird_vs_perched_bird() {
        // 1. 蓝天展翅飞鸟：宽框 (aspect = 2.0)，中央横条鸟身+展翅，四角为蓝天，下方无枝干
        let mut bif_img = RgbImage::from_pixel(320, 240, Rgb([120, 175, 235]));
        let bif_bbox = BBox::new(0.20, 0.30, 0.80, 0.60); // 192×72, aspect ≈ 2.67
        // 画中央横向机身与 V 形展翅（保持四角开阔为蓝天）
        for y in 95..125u32 {
            for x in 72..248u32 {
                let dist_center =
                    ((x as i32 - 160).abs() as f32 / 88.0) + ((y as i32 - 110).abs() as f32 / 18.0);
                if dist_center < 1.05 {
                    let v = if (x + y) % 2 == 0 { 65 } else { 110 };
                    bif_img.put_pixel(x, y, Rgb([v, v, v]));
                }
            }
        }
        let bif_rep = evaluate_image_quality(
            &DynamicImage::ImageRgb8(bif_img),
            &QualityInput {
                subject_bbox: Some(bif_bbox),
                is_bird: true,
                bif_embedding_margin: None,
            },
        );
        assert!(
            bif_rep.is_in_flight,
            "蓝天展翅鸟应判为飞版 (bif_score={:.2})",
            bif_rep.bif_score
        );

        // 2. 林间停栖鸟：竖直紧凑框，杂乱绿林背景，正下方有一根明显褐色纹理树枝
        let mut perched_img = RgbImage::new(320, 240);
        for y in 0..240u32 {
            for x in 0..320u32 {
                let g = if (x / 3 + y / 3) % 2 == 0 { 95 } else { 55 };
                perched_img.put_pixel(x, y, Rgb([35, g, 30]));
            }
        }
        let perched_bbox = BBox::new(0.38, 0.25, 0.62, 0.68); // 竖直停栖姿态
        for y in 60..163u32 {
            for x in 122..198u32 {
                let v = if (x + y) % 2 == 0 { 150 } else { 85 };
                perched_img.put_pixel(x, y, Rgb([v, v - 15, v - 30]));
            }
        }
        // 鸟框正下方画粗糙褐色树枝
        for y in 163..186u32 {
            for x in 40..280u32 {
                let bark = if x % 2 == 0 { 95 } else { 50 };
                perched_img.put_pixel(x, y, Rgb([bark, bark / 2, 20]));
            }
        }
        let perched_rep = evaluate_image_quality(
            &DynamicImage::ImageRgb8(perched_img.clone()),
            &QualityInput {
                subject_bbox: Some(perched_bbox),
                is_bird: true,
                bif_embedding_margin: None,
            },
        );
        assert!(
            !perched_rep.is_in_flight,
            "停栖枝头林鸟不应判为飞版 (bif_score={:.2})",
            perched_rep.bif_score
        );

        // 3. BioCLIP embedding 强正向差值可显著提升 BIF 分数
        let boosted_rep = evaluate_image_quality(
            &DynamicImage::ImageRgb8(perched_img),
            &QualityInput {
                subject_bbox: Some(perched_bbox),
                is_bird: true,
                bif_embedding_margin: Some(0.18),
            },
        );
        assert!(boosted_rep.bif_score > perched_rep.bif_score + 0.30);
    }
}
