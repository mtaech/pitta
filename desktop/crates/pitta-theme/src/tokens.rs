//! 双区主题令牌的字符串值表（Zone B 壳体阶梯 + accent 一族 + 状态色），
//! 由 photo-ui `theme_config_with_font` 的映射原样抽取。
//!
//! photo-ui 的 GPUI 适配层与 nsh 主题生成都消费同一份 [`ThemeTokens`]，保证两边口径一致。
//! 所有颜色都是 `#rrggbb` 或 `#rrggbbaa`（小写）。

use crate::scheme::{DEFAULT_ACCENT, Scheme};

/// 一套主题令牌：壳体表面阶梯 + accent 一族 + 状态色 + 图表色 + 基本参数。
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeTokens {
    pub dark: bool,
    /// 主题名（photo-ui：暗色「深岩暗房」/ 浅色「标本宣纸」）。
    pub name: &'static str,
    pub background: String,
    pub foreground: String,
    /// 顶栏 / 侧栏 / 状态栏底色。
    pub chrome: String,
    /// 列表面 / 表格 / 折叠面板 / 按钮底。
    pub list_bg: String,
    /// 浮层 / 卡片 / 抬升面。
    pub popover: String,
    pub muted: String,
    pub secondary: String,
    pub secondary_hover: String,
    pub secondary_active: String,
    pub surface_hover: String,
    pub surface_head: String,
    pub tab_track: String,
    pub surface_even: String,
    pub muted_foreground: String,
    pub border: String,
    pub row_border: String,
    pub input: String,
    pub window_border: String,
    pub scrollbar_thumb: String,
    pub scrollbar_thumb_hover: String,
    pub switch_bg: String,
    pub switch_thumb: String,
    pub slider_bar: String,
    pub primary: String,
    pub primary_foreground: String,
    pub primary_hover: String,
    pub primary_active: String,
    /// 选中容器：柔和半透明强调色（Dark 14% / Light 10%）。
    pub selection: String,
    pub danger: String,
    pub danger_foreground: String,
    pub success: String,
    pub success_foreground: String,
    pub warning: String,
    pub warning_foreground: String,
    pub info: String,
    pub info_foreground: String,
    pub chart_1: String,
    pub chart_2: String,
    pub chart_3: String,
    pub chart_4: String,
    pub chart_5: String,
    pub transparent: String,
    pub overlay: String,
    pub font_family: String,
    pub font_size: f32,
    pub radius: u32,
    pub radius_lg: u32,
    pub shadow: bool,
}

/// 由 seed 与明暗模式生成 [`ThemeTokens`]。seed 非法时回退默认林苔。
pub fn theme_tokens(seed_hex: &str, dark: bool) -> ThemeTokens {
    theme_tokens_with_font(seed_hex, dark, None)
}

/// 由 seed、明暗模式与可选字体家族生成 [`ThemeTokens`]。
pub fn theme_tokens_with_font(
    seed_hex: &str,
    dark: bool,
    font_family: Option<&str>,
) -> ThemeTokens {
    let seed = crate::material::argb_from_hex(seed_hex).unwrap_or_else(|| {
        crate::material::argb_from_hex(DEFAULT_ACCENT).expect("默认 seed 必须合法")
    });
    let s = Scheme::from_seed(seed, dark);

    // ── Zone B 壳体表面阶梯（Dark Obsidian Slate / Light Archival Herbarium） ──
    // 严格锚定低彩度矿物深岩与宣纸石纹，不被任何强调色污染变浊。
    let (
        background,
        chrome,
        list_bg,
        popover,
        muted,
        secondary,
        secondary_hover,
        secondary_active,
        surface_hover,
        surface_head,
        tab_track,
        surface_even,
        foreground,
        muted_foreground,
        border,
        row_border,
        input,
        window_border,
        scrollbar_thumb,
        scrollbar_thumb_hover,
        switch_bg,
        switch_thumb,
        slider_bar,
    ) = if dark {
        (
            "#151716", "#1a1d1c", "#1a1d1c", "#202423", "#202423", "#202423", "#272c2a", "#2e3532",
            "#272c2a", "#181b1a", "#121413", "#1c201f", "#ecefed", "#959e99", "#282d2b", "#222725",
            "#363d3a", "#282d2b", "#3c4440", "#505a55", "#343b38", "#ecefed", "#303734",
        )
    } else {
        (
            "#f2f1ec", "#f9f8f4", "#f9f8f4", "#ffffff", "#eae8e1", "#f2f1ec", "#e8e6df", "#dddbd2",
            "#e8e6df", "#f2f1ec", "#eae8e1", "#f6f5f0", "#1f2220", "#636864", "#dcdad2", "#e5e3db",
            "#c5c2b8", "#d1cec4", "#c2bfb5", "#9f9c92", "#cbc8be", "#ffffff", "#d6d3ca",
        )
    };

    // ── Accent 一族（自然主题色 / 极简墨白 / 自定义 seed） ──
    let primary = s.primary();
    let primary_foreground = s.on_primary();
    let primary_hover = s.primary_hover();
    let primary_active = s.primary_active();
    let selection = format!("{}{}", primary, if dark { "24" } else { "1a" });

    let (danger, danger_foreground) = s.danger();
    let (success, success_foreground) = s.success();
    let (warning, warning_foreground) = s.warning();
    let (info, info_foreground) = s.info();

    let transparent = "#00000000";
    let overlay = if dark { "#0a0b0bad" } else { "#1416146b" };

    let (chart_1, chart_2, chart_3, chart_4, chart_5) = if dark {
        ("#e0a33a", "#469e6b", "#66bcc9", "#8a6fcf", "#d45b56")
    } else {
        ("#b97e18", "#2d7a4e", "#1f6b78", "#7459b8", "#b83b37")
    };

    ThemeTokens {
        dark,
        name: if dark { "深岩暗房" } else { "标本宣纸" },
        background: background.to_string(),
        foreground: foreground.to_string(),
        chrome: chrome.to_string(),
        list_bg: list_bg.to_string(),
        popover: popover.to_string(),
        muted: muted.to_string(),
        secondary: secondary.to_string(),
        secondary_hover: secondary_hover.to_string(),
        secondary_active: secondary_active.to_string(),
        surface_hover: surface_hover.to_string(),
        surface_head: surface_head.to_string(),
        tab_track: tab_track.to_string(),
        surface_even: surface_even.to_string(),
        muted_foreground: muted_foreground.to_string(),
        border: border.to_string(),
        row_border: row_border.to_string(),
        input: input.to_string(),
        window_border: window_border.to_string(),
        scrollbar_thumb: scrollbar_thumb.to_string(),
        scrollbar_thumb_hover: scrollbar_thumb_hover.to_string(),
        switch_bg: switch_bg.to_string(),
        switch_thumb: switch_thumb.to_string(),
        slider_bar: slider_bar.to_string(),
        primary,
        primary_foreground,
        primary_hover,
        primary_active,
        selection,
        danger: danger.to_string(),
        danger_foreground: danger_foreground.to_string(),
        success: success.to_string(),
        success_foreground: success_foreground.to_string(),
        warning: warning.to_string(),
        warning_foreground: warning_foreground.to_string(),
        info: info.to_string(),
        info_foreground: info_foreground.to_string(),
        chart_1: chart_1.to_string(),
        chart_2: chart_2.to_string(),
        chart_3: chart_3.to_string(),
        chart_4: chart_4.to_string(),
        chart_5: chart_5.to_string(),
        transparent: transparent.to_string(),
        overlay: overlay.to_string(),
        font_family: crate::resolve_font(font_family),
        font_size: 14.0,
        radius: 4,
        radius_lg: 6,
        shadow: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(hex: &str) -> (u8, u8, u8) {
        let r = u8::from_str_radix(&hex[1..3], 16).unwrap();
        let g = u8::from_str_radix(&hex[3..5], 16).unwrap();
        let b = u8::from_str_radix(&hex[5..7], 16).unwrap();
        (r, g, b)
    }

    fn relative_luminance(hex: &str) -> f64 {
        let (r, g, b) = rgb(hex);
        let lin = |c: u8| {
            let s = c as f64 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    fn contrast_ratio(a: &str, b: &str) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn test_dual_zone_zone_b_surfaces_match_obsidian_and_herbarium() {
        let dark = theme_tokens(DEFAULT_ACCENT, true);
        assert_eq!(dark.background, "#151716");
        assert_eq!(dark.chrome, "#1a1d1c");
        assert_eq!(dark.popover, "#202423");
        assert_eq!(dark.secondary, "#202423");
        assert_eq!(dark.secondary_hover, "#272c2a");
        assert_eq!(dark.secondary_active, "#2e3532");
        assert_eq!(dark.border, "#282d2b");
        assert_eq!(dark.foreground, "#ecefed");
        assert_eq!(dark.muted_foreground, "#959e99");
        assert_eq!(dark.name, "深岩暗房");

        let light = theme_tokens(DEFAULT_ACCENT, false);
        assert_eq!(light.background, "#f2f1ec");
        assert_eq!(light.chrome, "#f9f8f4");
        assert_eq!(light.popover, "#ffffff");
        assert_eq!(light.secondary, "#f2f1ec");
        assert_eq!(light.secondary_hover, "#e8e6df");
        assert_eq!(light.secondary_active, "#dddbd2");
        assert_eq!(light.border, "#dcdad2");
        assert_eq!(light.foreground, "#1f2220");
        assert_eq!(light.muted_foreground, "#636864");
        assert_eq!(light.name, "标本宣纸");

        assert_eq!(light.radius, 4);
        assert_eq!(light.radius_lg, 6);
        assert!(!light.shadow);
    }

    #[test]
    fn test_accent_seed_never_pollutes_zone_b_surfaces_and_keeps_wcag_contrast() {
        for preset in crate::ACCENT_PRESETS {
            for dark in [false, true] {
                let c = theme_tokens(preset.hex, dark);
                assert_eq!(c.background, if dark { "#151716" } else { "#f2f1ec" });
                assert_eq!(c.chrome, if dark { "#1a1d1c" } else { "#f9f8f4" });
                let cr_primary = contrast_ratio(&c.primary, &c.primary_foreground);
                assert!(
                    cr_primary >= 4.5,
                    "预设 {} (dark={dark}) 主按钮对比度不足: {cr_primary:.2}",
                    preset.name
                );
                let cr_fg = contrast_ratio(&c.foreground, &c.chrome);
                let cr_muted = contrast_ratio(&c.muted_foreground, &c.chrome);
                assert!(cr_fg >= 10.0, "正文对比度不足: {cr_fg:.2}");
                assert!(cr_muted >= 4.5, "次要文字对比度不足: {cr_muted:.2}");
            }
        }
    }

    #[test]
    fn test_mono_and_custom_blue_seeds_work_cleanly() {
        let mono_light = theme_tokens("#111111", false);
        assert!(rgb(&mono_light.primary).0 < 60);
        assert!(rgb(&mono_light.primary_foreground).0 > 200);
        let mono_dark = theme_tokens("#111111", true);
        assert!(rgb(&mono_dark.primary).0 > 200);
        assert!(rgb(&mono_dark.primary_foreground).0 < 60);

        let blue = theme_tokens("#3b82f6", false);
        let (r, _, b) = rgb(&blue.primary);
        assert!(b > r, "蓝色自定义 seed 的主色应偏蓝");
    }

    #[test]
    fn test_all_accent_presets_build_valid_tokens() {
        for p in crate::ACCENT_PRESETS {
            for dark in [false, true] {
                let c = theme_tokens(p.hex, dark);
                for val in [&c.background, &c.popover, &c.list_bg, &c.border, &c.primary] {
                    assert!(
                        val.starts_with('#') && val.len() >= 7,
                        "预设 {} 应为合法 hex: {val}",
                        p.name
                    );
                }
            }
        }
    }

    #[test]
    fn test_font_family_resolution_and_default() {
        let cfg = theme_tokens_with_font("#3B82F6", false, Some("Noto Sans CJK SC"));
        assert_eq!(cfg.font_family, "Noto Sans CJK SC");
        let cfg_default = theme_tokens_with_font("#3B82F6", false, None);
        assert_eq!(cfg_default.font_family, ".SystemUIFont");
    }
}
