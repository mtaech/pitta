//! 对焦峰值叠加引擎（Focus Peaking，对标 FastRawViewer，纯 Rust 同步计算）。
//!
//! 提供两种面向野鸟与自然摄影的对焦检查模式：
//! - [`FocusPeakingMode::Details`]（细节模式）：8-邻域各向同性拉普拉斯高通滤波，专用于检查鸟眼瞳孔、
//!   羽枝纹理等 1–2px 像素级锐度，对平滑虚化焦外几乎零响应；
//! - [`FocusPeakingMode::Edge`]（边缘模式）：3×3 Sobel 梯度幅值，突出高反差合焦轮廓与边缘。
//!
//! 输出与输入图同尺寸的 RGBA 叠加掩码（未命中像素完全透明），便于直接按归一化尺寸叠放在
//! 预览图上，天然跟随缩放、平移、裁切与旋转对齐。

use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageError, RgbImage, RgbaImage};

/// 对焦峰值叠加模式（快捷键 `Shift+P` 在 `Off → Details → Edge → Off` 间循环）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FocusPeakingMode {
    /// 关闭
    #[default]
    Off,
    /// 细节模式：像素级 8-邻域 Laplacian 纹理（看鸟眼 / 羽毛丝锐度）
    Details,
    /// 边缘模式：3×3 Sobel 高反差边缘梯度
    Edge,
}

impl FocusPeakingMode {
    /// 循环切换下一模式：`Off → Details → Edge → Off`
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Details,
            Self::Details => Self::Edge,
            Self::Edge => Self::Off,
        }
    }

    /// 是否处于开启状态
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// 完整中文模式名
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Details => "细节",
            Self::Edge => "边缘",
        }
    }
}

/// 对焦峰值高亮色
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FocusPeakingColor {
    /// 荧光绿（深色羽毛、林下背景最醒目）
    #[default]
    Green,
    /// 亮红（绿色植被、芦苇背景最醒目）
    Red,
    /// 亮青（暖棕羽色、秋叶背景最醒目）
    Cyan,
}

impl FocusPeakingColor {
    /// 循环切换高亮色：`Green → Red → Cyan → Green`
    pub fn next(self) -> Self {
        match self {
            Self::Green => Self::Red,
            Self::Red => Self::Cyan,
            Self::Cyan => Self::Green,
        }
    }

    /// 对应 RGB 颜色值
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Self::Green => [0, 235, 96],
            Self::Red => [255, 48, 48],
            Self::Cyan => [0, 224, 255],
        }
    }

    /// 中文颜色短名
    pub fn label(self) -> &'static str {
        match self {
            Self::Green => "绿",
            Self::Red => "红",
            Self::Cyan => "青",
        }
    }
}

/// 默认峰值灵敏度（0.0–1.0 中档）
pub const DEFAULT_PEAKING_SENSITIVITY: f32 = 0.5;

/// 对焦峰值配置（模式 + 高亮色 + 灵敏度）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusPeakingConfig {
    pub mode: FocusPeakingMode,
    pub color: FocusPeakingColor,
    /// 灵敏度（`0.0..=1.0`，默认 `0.5`）：值越高阈值越低（越灵敏），值越低只高亮最锋利的合焦尖峰
    pub sensitivity: f32,
}

impl Default for FocusPeakingConfig {
    fn default() -> Self {
        Self {
            mode: FocusPeakingMode::Off,
            color: FocusPeakingColor::Green,
            sensitivity: DEFAULT_PEAKING_SENSITIVITY,
        }
    }
}

impl FocusPeakingConfig {
    /// 构造指定模式的配置（默认绿色、中档灵敏度）
    pub fn with_mode(mode: FocusPeakingMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    /// 规范化灵敏度到 `[0.0, 1.0]`（防御 NaN / Inf）
    pub fn sanitized_sensitivity(self) -> f32 {
        if self.sensitivity.is_finite() {
            self.sensitivity.clamp(0.0, 1.0)
        } else {
            DEFAULT_PEAKING_SENSITIVITY
        }
    }

    /// 细节模式（8-邻域 Laplacian 绝对值）触发阈值：
    /// - sensitivity = 0.0（严格）：280
    /// - sensitivity = 0.5（默认）：170
    /// - sensitivity = 1.0（灵敏）：60
    pub fn details_threshold(self) -> i32 {
        let s = self.sanitized_sensitivity();
        (280.0 - s * 220.0).round() as i32
    }

    /// 边缘模式（3×3 Sobel 欧氏梯度幅值）触发阈值：
    /// - sensitivity = 0.0（严格）：420
    /// - sensitivity = 0.5（默认）：260
    /// - sensitivity = 1.0（灵敏）：100
    pub fn edge_threshold(self) -> i32 {
        let s = self.sanitized_sensitivity();
        (420.0 - s * 320.0).round() as i32
    }

    /// 灵敏度三档中文标签（低 / 中 / 高）
    pub fn sensitivity_label(self) -> &'static str {
        let s = self.sanitized_sensitivity();
        if s < 0.34 {
            "低"
        } else if s > 0.66 {
            "高"
        } else {
            "中"
        }
    }
}

/// 快速将 RGB8 转为 BT.601 灰度平面（纯整数移位，零除法）
#[inline]
fn rgb_to_luma_plane(img: &RgbImage) -> Vec<u8> {
    let raw = img.as_raw();
    let pixels = (img.width() as usize).saturating_mul(img.height() as usize);
    let mut luma = Vec::with_capacity(pixels);
    for chunk in raw.chunks_exact(3) {
        let y = (77u32 * u32::from(chunk[0])
            + 150u32 * u32::from(chunk[1])
            + 29u32 * u32::from(chunk[2]))
            >> 8;
        luma.push(y as u8);
    }
    luma
}

/// 将超出阈值的响应强度映射为不透明度（`90..=255`），使微弱合焦呈半透明、锐利合焦呈实色高亮
#[inline]
fn response_alpha(excess: i32, threshold: i32) -> u8 {
    let denom = threshold.max(1);
    let boost = (excess.saturating_mul(165) / denom).min(165);
    (90 + boost).min(255) as u8
}

/// 从 RGB8 预览图计算对焦峰值 RGBA 叠加掩码（未命中像素 `[0, 0, 0, 0]`）。
///
/// 性能：1600×1067 纯整数内层循环，opt-level=3 下约 2–4ms。
pub fn focus_peaking_mask_rgba(img: &RgbImage, config: FocusPeakingConfig) -> RgbaImage {
    let (w, h) = img.dimensions();
    let total_bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    let mut out = vec![0u8; total_bytes];

    if !config.mode.is_active() || w < 3 || h < 3 {
        return RgbaImage::from_raw(w, h, out)
            .expect("peaking RGBA buffer length matches width * height * 4");
    }

    let luma = rgb_to_luma_plane(img);
    let [cr, cg, cb] = config.color.rgb();
    let w_usize = w as usize;
    let h_usize = h as usize;

    match config.mode {
        FocusPeakingMode::Off => {}
        FocusPeakingMode::Details => {
            let thresh = config.details_threshold().max(1);
            for y in 1..(h_usize - 1) {
                let r_prev = &luma[(y - 1) * w_usize..y * w_usize];
                let r_curr = &luma[y * w_usize..(y + 1) * w_usize];
                let r_next = &luma[(y + 1) * w_usize..(y + 2) * w_usize];
                let out_row = &mut out[y * w_usize * 4..(y + 1) * w_usize * 4];

                for x in 1..(w_usize - 1) {
                    let center = i32::from(r_curr[x]);
                    let neighbors = i32::from(r_prev[x - 1])
                        + i32::from(r_prev[x])
                        + i32::from(r_prev[x + 1])
                        + i32::from(r_curr[x - 1])
                        + i32::from(r_curr[x + 1])
                        + i32::from(r_next[x - 1])
                        + i32::from(r_next[x])
                        + i32::from(r_next[x + 1]);
                    let lap = (8 * center - neighbors).abs();
                    if lap >= thresh {
                        let a = response_alpha(lap - thresh, thresh);
                        let off = x * 4;
                        out_row[off] = cr;
                        out_row[off + 1] = cg;
                        out_row[off + 2] = cb;
                        out_row[off + 3] = a;
                    }
                }
            }
        }
        FocusPeakingMode::Edge => {
            let thresh = config.edge_threshold().max(1);
            let thresh_sq = thresh * thresh;
            for y in 1..(h_usize - 1) {
                let r_prev = &luma[(y - 1) * w_usize..y * w_usize];
                let r_curr = &luma[y * w_usize..(y + 1) * w_usize];
                let r_next = &luma[(y + 1) * w_usize..(y + 2) * w_usize];
                let out_row = &mut out[y * w_usize * 4..(y + 1) * w_usize * 4];

                for x in 1..(w_usize - 1) {
                    let tl = i32::from(r_prev[x - 1]);
                    let t = i32::from(r_prev[x]);
                    let tr = i32::from(r_prev[x + 1]);
                    let l = i32::from(r_curr[x - 1]);
                    let r = i32::from(r_curr[x + 1]);
                    let bl = i32::from(r_next[x - 1]);
                    let b = i32::from(r_next[x]);
                    let br = i32::from(r_next[x + 1]);

                    let gx = -tl + tr - 2 * l + 2 * r - bl + br;
                    let gy = -tl - 2 * t - tr + bl + 2 * b + br;
                    let mag_sq = gx * gx + gy * gy;
                    if mag_sq >= thresh_sq {
                        let mag = (mag_sq as f32).sqrt() as i32;
                        let a = response_alpha(mag - thresh, thresh);
                        let off = x * 4;
                        out_row[off] = cr;
                        out_row[off + 1] = cg;
                        out_row[off + 2] = cb;
                        out_row[off + 3] = a;
                    }
                }
            }
        }
    }

    RgbaImage::from_raw(w, h, out).expect("peaking RGBA buffer length matches width * height * 4")
}

/// 将对焦峰值 RGBA 掩码快速编码为 PNG 字节（`CompressionType::Fast` + `Sub` 滤波，适合稀疏透明掩码）
pub fn focus_peaking_mask_png(
    img: &RgbImage,
    config: FocusPeakingConfig,
) -> Result<Vec<u8>, ImageError> {
    let rgba = focus_peaking_mask_rgba(img, config);
    let mut out = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub);
    encoder.write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

/// 统计掩码中被高亮的像素数（alpha > 0）
pub fn count_peaking_pixels(mask: &RgbaImage) -> usize {
    mask.pixels().filter(|p| p.0[3] > 0).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 简单可分离箱式模糊，用于生成平滑虚化对照区域
    fn box_blur(img: &RgbImage, radius: u32, passes: u32) -> RgbImage {
        let mut cur = img.clone();
        let (w, h) = cur.dimensions();
        for _ in 0..passes {
            let mut horiz = RgbImage::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let x0 = x.saturating_sub(radius);
                    let x1 = (x + radius).min(w - 1);
                    let count = x1 - x0 + 1;
                    let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
                    for xx in x0..=x1 {
                        let p = cur.get_pixel(xx, y);
                        sr += u32::from(p[0]);
                        sg += u32::from(p[1]);
                        sb += u32::from(p[2]);
                    }
                    horiz.put_pixel(
                        x,
                        y,
                        image::Rgb([(sr / count) as u8, (sg / count) as u8, (sb / count) as u8]),
                    );
                }
            }
            let mut vert = RgbImage::new(w, h);
            for y in 0..h {
                let y0 = y.saturating_sub(radius);
                let y1 = (y + radius).min(h - 1);
                let count = y1 - y0 + 1;
                for x in 0..w {
                    let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
                    for yy in y0..=y1 {
                        let p = horiz.get_pixel(x, yy);
                        sr += u32::from(p[0]);
                        sg += u32::from(p[1]);
                        sb += u32::from(p[2]);
                    }
                    vert.put_pixel(
                        x,
                        y,
                        image::Rgb([(sr / count) as u8, (sg / count) as u8, (sb / count) as u8]),
                    );
                }
            }
            cur = vert;
        }
        cur
    }

    #[test]
    fn test_mode_and_color_cycling() {
        assert_eq!(FocusPeakingMode::Off.next(), FocusPeakingMode::Details);
        assert_eq!(FocusPeakingMode::Details.next(), FocusPeakingMode::Edge);
        assert_eq!(FocusPeakingMode::Edge.next(), FocusPeakingMode::Off);
        assert!(!FocusPeakingMode::Off.is_active());
        assert!(FocusPeakingMode::Details.is_active());
        assert!(FocusPeakingMode::Edge.is_active());

        assert_eq!(FocusPeakingColor::Green.next(), FocusPeakingColor::Red);
        assert_eq!(FocusPeakingColor::Red.next(), FocusPeakingColor::Cyan);
        assert_eq!(FocusPeakingColor::Cyan.next(), FocusPeakingColor::Green);
    }

    #[test]
    fn test_off_mode_and_flat_image_produce_zero_peaking() {
        let sharp = RgbImage::from_fn(32, 32, |x, y| {
            let v = if (x + y) % 2 == 0 { 230 } else { 20 };
            image::Rgb([v, v, v])
        });
        let off_mask = focus_peaking_mask_rgba(&sharp, FocusPeakingConfig::default());
        assert_eq!(count_peaking_pixels(&off_mask), 0, "Off 模式必须全透明");

        let flat = RgbImage::from_pixel(48, 48, image::Rgb([110, 120, 130]));
        let details_flat = focus_peaking_mask_rgba(
            &flat,
            FocusPeakingConfig::with_mode(FocusPeakingMode::Details),
        );
        let edge_flat =
            focus_peaking_mask_rgba(&flat, FocusPeakingConfig::with_mode(FocusPeakingMode::Edge));
        assert_eq!(
            count_peaking_pixels(&details_flat),
            0,
            "纯色区域 Details 峰值应为 0"
        );
        assert_eq!(
            count_peaking_pixels(&edge_flat),
            0,
            "纯色区域 Edge 峰值应为 0"
        );
    }

    #[test]
    fn test_details_and_edge_highlight_sharp_region_and_ignore_blurred_region() {
        // 构造 120×60 对比图：左半为清晰高频羽纹/阶跃边缘，右半为经强虚化的同图案
        let raw_pattern = RgbImage::from_fn(60, 60, |x, y| {
            let fine = ((x / 2 + y / 2) % 2 == 0) && (12..48).contains(&x) && (12..48).contains(&y);
            let v = if fine { 230 } else { 30 };
            image::Rgb([v, v, v])
        });
        let blurred_pattern = box_blur(&raw_pattern, 6, 3);

        let mut split = RgbImage::new(120, 60);
        for y in 0..60 {
            for x in 0..60 {
                split.put_pixel(x, y, *raw_pattern.get_pixel(x, y));
                split.put_pixel(x + 60, y, *blurred_pattern.get_pixel(x, y));
            }
        }

        for mode in [FocusPeakingMode::Details, FocusPeakingMode::Edge] {
            let mask = focus_peaking_mask_rgba(&split, FocusPeakingConfig::with_mode(mode));
            let mut left_hits = 0usize;
            let mut right_hits = 0usize;
            for y in 0..60 {
                for x in 0..56 {
                    if mask.get_pixel(x, y).0[3] > 0 {
                        left_hits += 1;
                    }
                }
                for x in 64..120 {
                    if mask.get_pixel(x, y).0[3] > 0 {
                        right_hits += 1;
                    }
                }
            }
            assert!(
                left_hits >= 300,
                "{mode:?} 锐利半区应产生充足峰值像素，实际 {left_hits}"
            );
            assert_eq!(
                right_hits, 0,
                "{mode:?} 强虚化半区不应产生误报峰值，实际 {right_hits}"
            );
        }
    }

    #[test]
    fn test_highlight_color_and_sensitivity_controls() {
        // 中等对比度纹理：验证灵敏度与颜色参数
        let img = RgbImage::from_fn(64, 64, |x, y| {
            // 左侧弱反差纹理，右侧强反差纹理
            let v = if x < 32 {
                if (x + y) % 2 == 0 { 145 } else { 115 }
            } else if (x / 2 + y / 2) % 2 == 0 {
                220
            } else {
                40
            };
            image::Rgb([v, v, v])
        });

        for color in [
            FocusPeakingColor::Green,
            FocusPeakingColor::Red,
            FocusPeakingColor::Cyan,
        ] {
            let cfg = FocusPeakingConfig {
                mode: FocusPeakingMode::Details,
                color,
                sensitivity: 0.5,
            };
            let mask = focus_peaking_mask_rgba(&img, cfg);
            let mut found = false;
            for px in mask.pixels() {
                if px.0[3] > 0 {
                    assert_eq!(&px.0[..3], &color.rgb());
                    found = true;
                }
            }
            assert!(found, "应命中 {color:?} 峰值像素");
        }

        let low = focus_peaking_mask_rgba(
            &img,
            FocusPeakingConfig {
                mode: FocusPeakingMode::Details,
                color: FocusPeakingColor::Green,
                sensitivity: 0.1,
            },
        );
        let high = focus_peaking_mask_rgba(
            &img,
            FocusPeakingConfig {
                mode: FocusPeakingMode::Details,
                color: FocusPeakingColor::Green,
                sensitivity: 0.95,
            },
        );
        assert!(
            count_peaking_pixels(&high) > count_peaking_pixels(&low),
            "高灵敏度应检出更多峰值像素: high={} vs low={}",
            count_peaking_pixels(&high),
            count_peaking_pixels(&low)
        );

        // NaN 灵敏度安全回落默认中档
        let nan_cfg = FocusPeakingConfig {
            mode: FocusPeakingMode::Edge,
            color: FocusPeakingColor::Red,
            sensitivity: f32::NAN,
        };
        assert_eq!(nan_cfg.sanitized_sensitivity(), DEFAULT_PEAKING_SENSITIVITY);
    }

    #[test]
    fn test_tiny_images_and_png_roundtrip() {
        for (w, h) in [(0, 0), (1, 1), (2, 2)] {
            let tiny = RgbImage::new(w, h);
            let mask = focus_peaking_mask_rgba(
                &tiny,
                FocusPeakingConfig::with_mode(FocusPeakingMode::Details),
            );
            assert_eq!(mask.dimensions(), (w, h));
            assert_eq!(count_peaking_pixels(&mask), 0);
        }

        let sharp = RgbImage::from_fn(24, 24, |x, _y| {
            let v = if x < 12 { 20 } else { 235 };
            image::Rgb([v, v, v])
        });
        let png = focus_peaking_mask_png(
            &sharp,
            FocusPeakingConfig {
                mode: FocusPeakingMode::Edge,
                color: FocusPeakingColor::Cyan,
                sensitivity: 0.5,
            },
        )
        .expect("PNG 编码成功");
        let decoded = image::load_from_memory(&png)
            .expect("PNG 解码成功")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (24, 24));
        assert!(
            count_peaking_pixels(&decoded) > 0,
            "锐利垂直边缘应在 Edge 模式下高亮"
        );
    }
}
