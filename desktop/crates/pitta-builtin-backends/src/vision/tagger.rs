//! 飞版（Bird in Flight, BIF）启发式判定：从宿主 `photo-engine::quality` 迁入插件进程。
//!
//! 输入为宿主发送的已解码图像与主体框；判定线索包括开阔天空/背景占比、
//! 下方无栖木支撑、展翅纵横比、主体框四角开阔度与可选的 embedding 余弦差值。

use image::{DynamicImage, GenericImageView, RgbImage, imageops::FilterType};
use serde::Deserialize;
use serde_json::{Value, json};

const FULL_ANALYSIS_MAX_SIDE: u32 = 512;
pub const DEFAULT_BIF_THRESHOLD: f32 = 0.56;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct BBox {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl BBox {
    fn area(&self) -> f32 {
        ((self.x2 - self.x1).max(0.0) * (self.y2 - self.y1).max(0.0)).max(0.0)
    }
}

pub fn parse_bbox(value: Option<&Value>) -> Option<BBox> {
    let value = value?;
    serde_json::from_value::<BBox>(value.clone()).ok()
}

struct LumaGrid {
    w: usize,
    data: Vec<f32>,
}

impl LumaGrid {
    #[inline]
    fn get(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.w + x]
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

fn rgb_to_luma(rgb: &RgbImage) -> LumaGrid {
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let raw = rgb.as_raw();
    let mut data = Vec::with_capacity(w * h);
    for chunk in raw.chunks_exact(3) {
        let y = 0.299 * chunk[0] as f32 + 0.587 * chunk[1] as f32 + 0.114 * chunk[2] as f32;
        data.push(y);
    }
    LumaGrid { w, data }
}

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
        BBox {
            x1: 0.20,
            y1: 0.20,
            x2: 0.80,
            y2: 0.80,
        }
    };

    let bx1 = ((roi.x1 * w as f32).floor() as usize).clamp(1, w.saturating_sub(2));
    let by1 = ((roi.y1 * h as f32).floor() as usize).clamp(1, h.saturating_sub(2));
    let bx2 = ((roi.x2 * w as f32).ceil() as usize).clamp(bx1 + 1, w.saturating_sub(1));
    let by2 = ((roi.y2 * h as f32).ceil() as usize).clamp(by1 + 1, h.saturating_sub(1));
    let bw = (bx2 - bx1).max(1);
    let bh = (by2 - by1).max(1);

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
        0.15
    } else {
        sky_open_ratio
    };

    let wingspan_cue = if has_distinct_bbox {
        let aspect = (bw as f32) / (bh as f32);
        if aspect >= 1.35 {
            (0.55 + ((aspect - 1.35) / 0.85) * 0.45).clamp(0.0, 1.0)
        } else if aspect >= 1.05 {
            0.35 + ((aspect - 1.05) / 0.30) * 0.20
        } else if aspect <= 0.65 {
            0.30
        } else {
            0.15
        }
    } else {
        0.35
    };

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

    let mut visual_score = 0.34 * sky_open_ratio
        + 0.26 * no_perch_below
        + 0.24 * wingspan_cue
        + 0.16 * corner_open_ratio;
    if no_perch_below < 0.30 {
        visual_score *= 0.65;
    }

    let final_score = match embedding_margin.filter(|m| m.is_finite()) {
        Some(margin) => {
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
    let is_blue_sky = b >= r + 8.0 && b >= g - 8.0 && y >= 90.0 && grad < 10.0;
    let is_overcast_sky = y >= 178.0 && sat <= 0.18 && grad < 8.0;
    let is_smooth_open = grad < 3.0 && y >= 110.0 && !(g > r + 14.0 && g > b + 14.0);
    is_blue_sky || is_overcast_sky || is_smooth_open
}

/// 按标签器协议构造飞版/停栖标签。
pub fn build_tags(
    is_bif: bool,
    score: f32,
    show_grid_badge: bool,
    emit_perched_tag: bool,
) -> Value {
    let mut tags = Vec::new();
    if is_bif {
        tags.push(json!({
            "tag_key": "pose:in_flight",
            "label": "飞版",
            "namespace": "pose",
            "confidence": score.clamp(0.0, 1.0),
            "status": "auto",
            "show_badge": show_grid_badge,
        }));
    } else if emit_perched_tag {
        tags.push(json!({
            "tag_key": "pose:perched",
            "label": "停栖",
            "namespace": "pose",
            "confidence": (1.0 - score).clamp(0.0, 1.0),
            "status": "auto",
            "show_badge": false,
        }));
    }
    json!({ "tags": tags })
}
