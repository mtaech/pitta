//! 框架无关的基础颜色类型，语义对齐 photo-ui 原来使用的 `gpui::Rgba` / `gpui::Hsla`。
//!
//! 迁移说明：photo-ui 通过 `gpui_kit::Rgba` / `Hsla` 传递颜色；本 crate 去掉 GPUI 依赖，
//! 用同名同字段的四元组结构体承载。`hsla(a)` 把不透明 sRGB 转成 HSL：流式主题值用
//! `hex_to_hsla(const_rgb(..))` 计算，得到与 GPUI 转换后的主题令牌一致的颜色值。

/// 线性/域颜色：与 gpui `Rgba` 同字段（r/g/b/a 均为 0..=1 归一化值，**sRGB 编码**）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    /// 由不透明 `0xRRGGBB` 构造。
    pub const fn from_rgb(hex: u32) -> Self {
        let r = ((hex >> 16) & 0xff) as f32 / 255.0;
        let g = ((hex >> 8) & 0xff) as f32 / 255.0;
        let b = (hex & 0xff) as f32 / 255.0;
        Rgba { r, g, b, a: 1.0 }
    }

    /// 由 `0xRRGGBBAA` 构造（alpha 在最低字节）。
    pub const fn from_rgba_hex(hex: u32) -> Self {
        let r = ((hex >> 24) & 0xff) as f32 / 255.0;
        let g = ((hex >> 16) & 0xff) as f32 / 255.0;
        let b = ((hex >> 8) & 0xff) as f32 / 255.0;
        let a = (hex & 0xff) as f32 / 255.0;
        Rgba { r, g, b, a }
    }

    /// 改变不透明度。
    pub const fn opacity(self, alpha: f32) -> Self {
        Rgba { a: alpha, ..self }
    }

    /// 转为 HSLA（保持同一 RGB 值）。
    pub fn to_hsla(self) -> Hsla {
        Hsla::from(self)
    }
}

/// 色相/饱和度/亮度/透明度；与 gpui `Hsla` 同字段（h 为 0..360 度，s/l/a 为 0..=1）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsla {
    pub h: f32,
    pub s: f32,
    pub l: f32,
    pub a: f32,
}

impl Hsla {
    /// 不透明纯色。
    pub const fn new(h: f32, s: f32, l: f32, a: f32) -> Self {
        Hsla { h, s, l, a }
    }

    /// 只改色相。
    pub const fn with_hue(self, h: f32) -> Self {
        Hsla { h, ..self }
    }

    /// 只改亮度。
    pub const fn with_luminance(self, l: f32) -> Self {
        Hsla { l, ..self }
    }

    /// 改变不透明度。
    pub const fn opacity(self, alpha: f32) -> Self {
        Hsla { a: alpha, ..self }
    }

    /// 是否与另一颜色近似相等（容差 1e-4）。
    pub fn approx_eq(self, other: Hsla) -> bool {
        const EPS: f32 = 1e-4;
        (self.h - other.h).abs() < EPS
            && (self.s - other.s).abs() < EPS
            && (self.l - other.l).abs() < EPS
            && (self.a - other.a).abs() < EPS
    }
}

impl From<Rgba> for Hsla {
    fn from(rgba: Rgba) -> Self {
        let r = rgba.r.clamp(0.0, 1.0);
        let g = rgba.g.clamp(0.0, 1.0);
        let b = rgba.b.clamp(0.0, 1.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let l = (max + min) / 2.0;
        let s = if delta == 0.0 {
            0.0
        } else {
            delta / (1.0 - (2.0 * l - 1.0).abs())
        };
        let h = if delta == 0.0 {
            0.0
        } else if max == r {
            60.0 * (((g - b) / delta) % 6.0)
        } else if max == g {
            60.0 * ((b - r) / delta + 2.0)
        } else {
            60.0 * ((r - g) / delta + 4.0)
        };
        let h = if h < 0.0 { h + 360.0 } else { h };
        Hsla { h, s, l, a: rgba.a }
    }
}

/// 由 8 位 `0xRRGGBBAA` 构造 Rgba（语义对齐 gpui 的 `rgba()` helper）。
pub const fn rgba(hex: u32) -> Rgba {
    Rgba::from_rgba_hex(hex)
}

/// 由 HSL 构造 Hsla（语义对齐 gpui 的 `hsla()` helper）。
pub const fn hsla(h: f32, s: f32, l: f32, a: f32) -> Hsla {
    Hsla { h, s, l, a }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rgba_hex_alpha_and_opacity() {
        let c = rgba(0xffff_ff8c);
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.a - 0x8c as f32 / 255.0).abs() < 1e-6);
        assert!((c.opacity(0.5).a - 0.5).abs() < 1e-6);
        assert!((c.opacity(0.5).r - c.r).abs() < 1e-6);
    }

    #[test]
    fn test_rgba_to_hsla_primaries() {
        let red: Hsla = Rgba::from_rgb(0xff0000).into();
        assert!((red.h - 0.0).abs() < 1e-3);
        assert!((red.s - 1.0).abs() < 1e-6);
        assert!((red.l - 0.5).abs() < 1e-6);
        let green: Hsla = Rgba::from_rgb(0x00ff00).into();
        assert!((green.h - 120.0).abs() < 1e-3);
        let blue: Hsla = Rgba::from_rgb(0x0000ff).into();
        assert!((blue.h - 240.0).abs() < 1e-3);
        let white: Hsla = Rgba::from_rgb(0xffffff).into();
        assert!((white.s - 0.0).abs() < 1e-6);
        assert!((white.l - 1.0).abs() < 1e-6);
        let black: Hsla = Rgba::from_rgb(0x000000).into();
        assert!((black.l - 0.0).abs() < 1e-6);
    }

    #[test]
    fn test_hsla_helpers() {
        let c = hsla(10.0, 0.5, 0.4, 1.0);
        assert_eq!(c.with_hue(20.0).h, 20.0);
        assert_eq!(c.with_luminance(0.3).l, 0.3);
        assert_eq!(c.opacity(0.2).a, 0.2);
        assert!(c.approx_eq(c));
    }
}
