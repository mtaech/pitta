//! 把 [`ThemeTokens`] 生成为 nsh 0.11.0 的主题文件（`nsh.json` 的 `theme` 字段）。
//!
//! 格式依据 nsh-base 0.11.0 `src/theme.rs` 的 `Theme::from_json`：顶层是 shadcn 的 `cssVars`，
//! 内含 `theme`（明暗共用）、`light`、`dark` 三段，值为 CSS 颜色 / 长度 / 字体字符串。
//! `Theme::from_json` 会把文件叠在默认 neutral 主题之上，这里为每个 shadcn 令牌都写出
//! light 与 dark 的值，不依赖默认值。
//!
//! 双区口径：shadcn 令牌全部是 Zone B 壳体色；Zone A 画布色与色标色作为应用自定义令牌
//! （`zone-a-*`、`color-label-*`）写入，并保留 `BORDER_WIDTH` 数值令牌。

use serde_json::{Map, Value};

use crate::tokens::ThemeTokens;

/// 生成 nsh 主题文件（`{ "cssVars": { "theme": {…}, "light": {…}, "dark": {…} } }`）的 JSON 文本。
///
/// `seed_hex` 为强调色 seed（预设 hex 或任意 `#rrggbb`），非法时回退默认林苔。
/// `font_sans` 为界面字体家族（`None` 时退到 `.SystemUIFont`；系统默认不写 font-sans）。
pub fn theme_json(seed_hex: &str, font_sans: Option<&str>) -> String {
    let light = crate::tokens::theme_tokens_with_font(seed_hex, false, font_sans);
    let dark = crate::tokens::theme_tokens_with_font(seed_hex, true, font_sans);
    serde_json::to_string_pretty(&theme_value(&light, &dark)).expect("nsh 主题 JSON 必须可序列化")
}

/// 生成 nsh 主题文件并返回 [`Value`]。
pub fn theme_value(light: &ThemeTokens, dark: &ThemeTokens) -> Value {
    let mut css_vars = Map::new();
    css_vars.insert("theme".into(), theme_section(light));
    css_vars.insert("light".into(), appearance_section(light));
    css_vars.insert("dark".into(), appearance_section(dark));
    let mut root = Map::new();
    root.insert("name".into(), Value::String("Pitta".into()));
    root.insert("cssVars".into(), Value::Object(css_vars));
    Value::Object(root)
}

/// 明暗共用段：圆角、字体与 Zone A / 色标常量。
fn theme_section(t: &ThemeTokens) -> Value {
    let mut m = Map::new();
    m.insert("radius".into(), Value::String(format!("{}px", t.radius)));
    if let Some(font) = font_stack(&t.font_family) {
        m.insert("font-sans".into(), Value::String(font));
    }
    // 应用扩展令牌：发丝线宽度、Zone A 画布（严格零彩度）与色标
    let mut put = |k: &str, v: String| {
        m.insert(k.into(), Value::String(v));
    };
    put("border-width", format!("{}px", crate::BORDER_WIDTH));
    // ── nsh-longbridge 种子与组件尺度令牌（同心圆角 4/8、三档字号 12/13/14、零动画、扁平阴影） ──
    put("spacing", "4px".into());
    put("radius-xs", "2px".into());
    put("radius-sm", "4px".into());
    put("radius-md", "4px".into());
    put("radius-lg", "8px".into());
    put("radius-xl", "8px".into());
    put("control-height", "32px".into());
    put("control-height-xs", "24px".into());
    put("control-height-sm", "28px".into());
    put("control-height-md", "32px".into());
    put("control-height-lg", "36px".into());
    put("text-control", "14px".into());
    put("text-control-xs", "12px".into());
    put("text-control-sm", "13px".into());
    put("text-control-md", "14px".into());
    put("text-control-lg", "14px".into());
    put("text-2xs", "12px".into());
    put("text-xs", "12px".into());
    put("text-sm", "14px".into());
    put("text-base", "14px".into());
    put("text-lg", "14px".into());
    put("badge-font-size", "12px".into());
    put("badge-padding-x", "6px".into());
    put("badge-padding-y", "2px".into());
    put("tooltip-font-size", "12px".into());
    put("tooltip-border-width", "0.5px".into());
    put("tooltip-padding-x", "8px".into());
    put("tooltip-padding-y", "5px".into());
    put("tooltip-max-width", "240px".into());
    put("tooltip-radius", "4px".into());
    put("tooltip-shadow", "0".into());
    put("tooltip-animate", "0".into());
    put("tooltip-delay", "400".into());
    put("kbd-font-size", "12px".into());
    put("toast-font-size", "12px".into());
    put("toast-shadow", "0".into());
    put("toast-animate", "0".into());
    put("toast-duration", "4000".into());
    put("toast-placement", "5".into());
    put("empty-title-font-size", "14px".into());
    put("empty-title-font-weight", "600".into());
    put("empty-description-font-size", "13px".into());
    put("empty-radius", "8px".into());
    put("empty-media-size", "40px".into());
    put("empty-media-icon-size", "20px".into());
    put("empty-max-width", "280px".into());
    put("dialog-title-font-size", "14px".into());
    put("dialog-description-font-size", "13px".into());
    put("dialog-radius", "8px".into());
    put("dialog-padding", "16px".into());
    put("dialog-gap", "12px".into());
    put("dialog-shadow", "0".into());
    put("dialog-animate", "0".into());
    put("dialog-from-press", "0".into());
    put("popover-shadow", "0".into());
    put("popover-animate", "0".into());
    put("popover-padding", "10px".into());
    put("card-title-font-size", "14px".into());
    put("card-description-font-size", "13px".into());
    put("card-radius", "8px".into());
    put("card-shadow", "0".into());
    put("button-radius", "4px".into());
    put("button-outline-shadow", "0".into());
    put("input-radius", "4px".into());
    put("input-border-width", "0.5px".into());
    put("input-shadow", "0".into());
    put("checkbox-shadow", "0".into());
    put("switch-shadow", "0".into());
    put("switch-radius", "9999px".into());
    put("slider-thumb-size", "14px".into());
    put("slider-track-thickness", "4px".into());
    put("slider-thumb-shadow", "0".into());
    put("slider-bubble-animate", "0".into());
    put("tabs-list-radius", "8px".into());
    put("tabs-list-padding", "2px".into());
    put("tabs-trigger-radius", "4px".into());
    put("tabs-trigger-selected-shadow", "0".into());
    put("tabs-line-indicator-width", "2px".into());
    put("command-shadow", "0".into());
    put("progress-animate", "0".into());
    put("separator-thickness", "0.5px".into());
    put("duration", "0".into());
    put("scale-active", "1".into());
    put("ring-width", "2px".into());
    put("ring-opacity", "1".into());
    put("item-radius", "4px".into());
    put("filter-chip-radius", "9999px".into());
    put("toggle-radius", "4px".into());
    put("toggle-outline-shadow", "0".into());
    put("zone-a-dark-bg", rgba_hex(crate::CANVAS_DARK_BG));
    put("zone-a-light-bg", rgba_hex(crate::CANVAS_LIGHT_BG));
    put("zone-a-dark-well", rgba_hex(crate::CANVAS_DARK_WELL));
    put("zone-a-light-well", rgba_hex(crate::CANVAS_LIGHT_WELL));
    put("zone-a-dim-bg", rgba_hex(crate::CANVAS_DIM_BG));
    put("zone-a-dim-well", rgba_hex(crate::CANVAS_DIM_WELL));
    put("zone-a-blackout-bg", rgba_hex(crate::CANVAS_BLACKOUT_BG));
    put(
        "zone-a-blackout-well",
        rgba_hex(crate::CANVAS_BLACKOUT_WELL),
    );
    put("zone-a-bg-black", "#000000".into());
    put("zone-a-well-black", "#0a0a0a".into());
    put("zone-a-bg-charcoal", "#1c1c1c".into());
    put("zone-a-well-charcoal", "#242424".into());
    put("zone-a-bg-mid-gray", "#3a3a3a".into());
    put("zone-a-well-mid-gray", "#444444".into());
    put("zone-a-bg-gray18", "#737373".into());
    put("zone-a-well-gray18", "#666666".into());
    put("color-label-red", rgba_hex(crate::COLOR_LABEL_RED));
    put("color-label-yellow", rgba_hex(crate::COLOR_LABEL_YELLOW));
    put("color-label-green", rgba_hex(crate::COLOR_LABEL_GREEN));
    put("color-label-blue", rgba_hex(crate::COLOR_LABEL_BLUE));
    put("color-label-purple", rgba_hex(crate::COLOR_LABEL_PURPLE));
    put("color-pick", rgba_hex(crate::COLOR_PICK));
    put("color-reject", rgba_hex(crate::COLOR_REJECT));
    put("color-rating", rgba_hex(crate::COLOR_RATING));
    put("color-focus", rgba_hex(crate::COLOR_FOCUS));
    drop(put);
    Value::Object(m)
}

/// 单个明暗段：shadcn 令牌 + 应用扩展令牌（photo-ui 语义色）。
fn appearance_section(t: &ThemeTokens) -> Value {
    let mut m = Map::new();
    let mut put = |k: &str, v: &str| {
        m.insert(k.into(), Value::String(v.into()));
    };
    // ── shadcn/ui 令牌（Zone B 壳体） ──
    put("background", &t.background);
    put("foreground", &t.foreground);
    put("card", &t.popover);
    put("card-foreground", &t.foreground);
    put("popover", &t.popover);
    put("popover-foreground", &t.foreground);
    put("primary", &t.primary);
    put("primary-foreground", &t.primary_foreground);
    put("secondary", &t.secondary);
    put("secondary-foreground", &t.foreground);
    put("muted", &t.muted);
    put("muted-foreground", &t.muted_foreground);
    put("accent", &t.surface_hover);
    put("accent-foreground", &t.foreground);
    put("destructive", &t.danger);
    put("border", &t.border);
    put("input", &t.input);
    put("ring", &t.primary_hover);
    put("chart-1", &t.chart_1);
    put("chart-2", &t.chart_2);
    put("chart-3", &t.chart_3);
    put("chart-4", &t.chart_4);
    put("chart-5", &t.chart_5);
    put("sidebar", &t.chrome);
    put("sidebar-foreground", &t.foreground);
    put("sidebar-primary", &t.primary);
    put("sidebar-primary-foreground", &t.primary_foreground);
    put("sidebar-accent", &t.surface_hover);
    put("sidebar-accent-foreground", &t.foreground);
    put("sidebar-border", &t.border);
    put("sidebar-ring", &t.primary);
    // ── nsh-longbridge 语义色与组件色令牌 ──
    put("destructive-foreground", &t.danger_foreground);
    put("success", &t.success);
    put("success-foreground", &t.success_foreground);
    put("warning", &t.warning);
    put("warning-foreground", &t.warning_foreground);
    put("info", &t.info);
    put("info-foreground", &t.info_foreground);
    put("overlay", &t.overlay);
    put("button-default", &t.primary);
    put("button-default-foreground", &t.primary_foreground);
    put("button-default-hover", &t.primary_hover);
    put("button-secondary", &t.secondary);
    put("button-secondary-foreground", &t.foreground);
    put("button-secondary-hover", &t.secondary_hover);
    put("button-outline", &t.popover);
    put("button-outline-foreground", &t.foreground);
    put("button-outline-border", &t.input);
    put("button-outline-hover", &t.surface_hover);
    put("button-outline-hover-foreground", &t.foreground);
    put("button-ghost-foreground", &t.foreground);
    put("button-ghost-hover", &t.surface_hover);
    put("button-ghost-hover-foreground", &t.foreground);
    put("button-destructive", &t.danger);
    put("button-destructive-foreground", &t.danger_foreground);
    put("button-destructive-hover", &t.danger);
    put("badge-default", &t.selection);
    put("badge-default-foreground", &t.primary);
    put("badge-secondary", &t.muted);
    put("badge-secondary-foreground", &t.muted_foreground);
    put("badge-destructive", &t.danger);
    put("badge-destructive-foreground", &t.danger_foreground);
    put("badge-success", &t.success);
    put("badge-success-foreground", &t.success_foreground);
    put("badge-warning", &t.warning);
    put("badge-warning-foreground", &t.warning_foreground);
    put("badge-info", &t.info);
    put("badge-info-foreground", &t.info_foreground);
    put("badge-outline-border", &t.border);
    put("badge-outline-foreground", &t.foreground);
    put("tooltip", &t.popover);
    put("tooltip-foreground", &t.foreground);
    put("tooltip-border", &t.border);
    put("dialog", &t.popover);
    put("dialog-foreground", &t.foreground);
    put("dialog-border", &t.border);
    put("dialog-overlay", &t.overlay);
    put("dialog-description-foreground", &t.muted_foreground);
    put("toast", &t.popover);
    put("toast-foreground", &t.foreground);
    put("toast-border", &t.border);
    put("toast-description-foreground", &t.muted_foreground);
    put("switch", &t.switch_bg);
    put("switch-checked", &t.primary);
    put("switch-thumb", &t.switch_thumb);
    put("switch-checked-thumb", &t.primary_foreground);
    put("slider-track", &t.slider_bar);
    put("slider-range", &t.primary);
    put("slider-thumb", &t.primary);
    put("slider-thumb-border", &t.primary);
    put("tabs-list", &t.tab_track);
    put("tabs-list-border", &t.border);
    put("tabs-trigger-foreground", &t.muted_foreground);
    put("tabs-trigger-selected", &t.popover);
    put("tabs-trigger-selected-foreground", &t.foreground);
    put("tabs-trigger-selected-border", &t.border);
    put("tabs-line-indicator", &t.primary);
    put("empty-border", &t.border);
    put("empty-media", &t.muted);
    put("empty-media-foreground", &t.muted_foreground);
    put("empty-description-foreground", &t.muted_foreground);
    put("item-outline-border", &t.border);
    put("item-muted", &t.muted);
    put("item-description-foreground", &t.muted_foreground);
    put("separator", &t.border);
    put("progress", &t.muted);
    put("progress-indicator", &t.primary);
    put("kbd", &t.popover);
    put("kbd-foreground", &t.muted_foreground);
    put("card-border", &t.border);
    put("card-description-foreground", &t.muted_foreground);
    put("toggle-pressed", &t.selection);
    put("toggle-pressed-foreground", &t.primary);
    put("toggle-pressed-border", &t.primary);
    put("toggle-outline-border", &t.border);
    put("filter-chip", &t.muted);
    put("filter-chip-border", &t.border);
    put("filter-chip-foreground", &t.foreground);
    put("filter-chip-hover", &t.surface_hover);
    put("filter-chip-applied", &t.selection);
    put("filter-chip-applied-border", &t.primary);
    put("filter-chip-value-foreground", &t.primary);
    put("filter-chip-icon-foreground", &t.muted_foreground);
    // ── 应用扩展令牌：photo-ui 壳体表面阶梯与语义色 ──
    put("pitta-title-bar", &t.chrome);
    put("pitta-status-bar", &t.chrome);
    put("pitta-list", &t.list_bg);
    put("pitta-list-head", &t.surface_head);
    put("pitta-list-hover", &t.surface_hover);
    put("pitta-list-even", &t.surface_even);
    put("pitta-list-active", &t.selection);
    put("pitta-button", &t.popover);
    put("pitta-button-hover", &t.surface_hover);
    put("pitta-button-active", &t.secondary_active);
    put("pitta-button-secondary", &t.secondary);
    put("pitta-button-secondary-hover", &t.secondary_hover);
    put("pitta-button-secondary-active", &t.secondary_active);
    put("pitta-group-box", &t.muted);
    put("pitta-tab-track", &t.tab_track);
    put("pitta-tab-fg", &t.muted_foreground);
    put("pitta-tab-active", &t.popover);
    put("pitta-row-border", &t.row_border);
    put("pitta-window-border", &t.window_border);
    put("pitta-input", &t.input);
    put("pitta-switch", &t.switch_bg);
    put("pitta-switch-thumb", &t.switch_thumb);
    put("pitta-slider", &t.slider_bar);
    put("pitta-scrollbar", &t.transparent);
    put("pitta-scrollbar-thumb", &t.scrollbar_thumb);
    put("pitta-scrollbar-thumb-hover", &t.scrollbar_thumb_hover);
    put("pitta-overlay", &t.overlay);
    if t.dark {
        put("pitta-shadow", "#00000044");
        put("pitta-shadow-strong", "#0000007a");
    } else {
        put("pitta-shadow", "#14161414");
        put("pitta-shadow-strong", "#14161429");
    }
    // nsh 的选区令牌名：`Theme::selection()` 读 `selection`，未设置时退回 primary 22%
    put("selection", &t.selection);
    put("pitta-primary-hover", &t.primary_hover);
    put("pitta-primary-active", &t.primary_active);
    put("pitta-danger", &t.danger);
    put("pitta-danger-foreground", &t.danger_foreground);
    put("pitta-success", &t.success);
    put("pitta-success-foreground", &t.success_foreground);
    put("pitta-warning", &t.warning);
    put("pitta-warning-foreground", &t.warning_foreground);
    put("pitta-info", &t.info);
    put("pitta-info-foreground", &t.info_foreground);
    // ── 应用扩展令牌：Zone A 自适应画布色与暗房 HUD / 角标 ──
    if t.dark {
        put("zone-a-bg", "#121212");
        put("zone-a-well", "#191919");
        put("zone-a-ink", "#ecefed");
        put("zone-a-ink-muted", "#959e99");
        put("zone-a-hover-border", "#ffffff38");
        put("zone-a-hud-bg", "#1a1d1cf0");
        put("zone-a-hud-border", "#282d2b");
    } else {
        put("zone-a-bg", "#eaeaea");
        put("zone-a-well", "#dfdfdf");
        put("zone-a-ink", "#1c1c1c");
        put("zone-a-ink-muted", "#5e5e5e");
        put("zone-a-hover-border", "#00000038");
        put("zone-a-hud-bg", "#fffffff0");
        put("zone-a-hud-border", "#dcdad2");
    }
    put("zone-a-badge-bg", "#101010d4");
    put("zone-a-badge-fg", "#ffffff");
    put("zone-a-badge-border", "#ffffff28");
    drop(put);
    Value::Object(m)
}

/// 字体栈：用户显式选择非系统字体时原样写出；系统默认时为空（交给系统）。
fn font_stack(font_family: &str) -> Option<String> {
    if font_family == ".SystemUIFont" || font_family.is_empty() {
        None
    } else {
        Some(font_family.to_string())
    }
}

/// Rgba → `#rrggbb` 或 `#rrggbbaa`。
pub fn rgba_hex(c: crate::Rgba) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rgba_hex_formats_opaque_and_alpha() {
        assert_eq!(rgba_hex(crate::const_rgb(0x121212)), "#121212");
        assert_eq!(rgba_hex(crate::rgba(0xffff_ff8c)), "#ffffff8c");
        assert_eq!(rgba_hex(crate::rgba(0x0000_0000)), "#00000000");
    }

    #[test]
    fn test_theme_json_shape_has_css_vars_sections() {
        let text = theme_json(crate::DEFAULT_ACCENT, None);
        let v: Value = serde_json::from_str(&text).unwrap();
        let vars = v.get("cssVars").expect("顶层必须有 cssVars");
        for section in ["theme", "light", "dark"] {
            assert!(
                vars.get(section).and_then(Value::as_object).is_some(),
                "缺 cssVars.{section}"
            );
        }
        let light = &vars["light"];
        let dark = &vars["dark"];
        for key in [
            "background",
            "foreground",
            "card",
            "card-foreground",
            "popover",
            "popover-foreground",
            "primary",
            "primary-foreground",
            "secondary",
            "secondary-foreground",
            "muted",
            "muted-foreground",
            "accent",
            "accent-foreground",
            "destructive",
            "border",
            "input",
            "ring",
            "chart-1",
            "chart-2",
            "chart-3",
            "chart-4",
            "chart-5",
            "sidebar",
            "sidebar-foreground",
            "sidebar-primary",
            "sidebar-primary-foreground",
            "sidebar-accent",
            "sidebar-accent-foreground",
            "sidebar-border",
            "sidebar-ring",
        ] {
            assert!(
                light.get(key).and_then(Value::as_str).is_some(),
                "light 缺 {key}"
            );
            assert!(
                dark.get(key).and_then(Value::as_str).is_some(),
                "dark 缺 {key}"
            );
        }
    }

    #[test]
    fn test_default_theme_values_match_design_tokens() {
        let text = theme_json(crate::DEFAULT_ACCENT, None);
        let v: Value = serde_json::from_str(&text).unwrap();
        let vars = &v["cssVars"];
        assert_eq!(vars["dark"]["background"], "#151716");
        assert_eq!(vars["dark"]["sidebar"], "#1a1d1c");
        assert_eq!(vars["light"]["background"], "#f2f1ec");
        assert_eq!(vars["light"]["sidebar"], "#f9f8f4");
        assert_eq!(vars["light"]["primary"], "#356645");
        assert_eq!(vars["dark"]["primary"], "#7cb88e");
        assert_eq!(vars["theme"]["radius"], "4px");
        assert_eq!(vars["theme"]["border-width"], "0.5px");
        assert_eq!(vars["theme"]["zone-a-dark-bg"], "#121212");
        assert_eq!(vars["theme"]["zone-a-light-bg"], "#eaeaea");
        assert_eq!(vars["theme"]["zone-a-bg-black"], "#000000");
        assert_eq!(vars["theme"]["zone-a-well-black"], "#0a0a0a");
        assert_eq!(vars["theme"]["zone-a-bg-charcoal"], "#1c1c1c");
        assert_eq!(vars["theme"]["zone-a-well-charcoal"], "#242424");
        assert_eq!(vars["theme"]["zone-a-bg-mid-gray"], "#3a3a3a");
        assert_eq!(vars["theme"]["zone-a-well-mid-gray"], "#444444");
        assert_eq!(vars["theme"]["zone-a-bg-gray18"], "#737373");
        assert_eq!(vars["theme"]["zone-a-well-gray18"], "#666666");
        assert_eq!(vars["dark"]["zone-a-bg"], "#121212");
        assert_eq!(vars["light"]["zone-a-bg"], "#eaeaea");
        assert_eq!(vars["dark"]["zone-a-well"], "#191919");
        assert_eq!(vars["light"]["zone-a-well"], "#dfdfdf");
        assert_eq!(vars["dark"]["zone-a-ink"], "#ecefed");
        assert_eq!(vars["light"]["zone-a-ink"], "#1c1c1c");
        assert_eq!(vars["dark"]["zone-a-ink-muted"], "#959e99");
        assert_eq!(vars["light"]["zone-a-ink-muted"], "#5e5e5e");
        assert_eq!(vars["dark"]["zone-a-hover-border"], "#ffffff38");
        assert_eq!(vars["light"]["zone-a-hover-border"], "#00000038");
        assert_eq!(vars["dark"]["zone-a-hud-bg"], "#1a1d1cf0");
        assert_eq!(vars["light"]["zone-a-hud-bg"], "#fffffff0");
        assert_eq!(vars["dark"]["zone-a-hud-border"], "#282d2b");
        assert_eq!(vars["light"]["zone-a-hud-border"], "#dcdad2");
        assert_eq!(vars["dark"]["zone-a-badge-bg"], "#101010d4");
        assert_eq!(vars["light"]["zone-a-badge-bg"], "#101010d4");
        assert_eq!(vars["dark"]["zone-a-badge-fg"], "#ffffff");
        assert_eq!(vars["light"]["zone-a-badge-fg"], "#ffffff");
        assert_eq!(vars["dark"]["zone-a-badge-border"], "#ffffff28");
        assert_eq!(vars["light"]["zone-a-badge-border"], "#ffffff28");
        assert!(
            vars["theme"].get("font-sans").is_none(),
            "系统默认字体不写 font-sans"
        );
    }

    #[test]
    fn test_font_sans_written_when_explicit_font_given() {
        let text = theme_json(crate::DEFAULT_ACCENT, Some("Noto Sans CJK SC"));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["cssVars"]["theme"]["font-sans"], "Noto Sans CJK SC");
    }

    #[test]
    fn test_all_presets_produce_distinct_themes() {
        let mut seen = std::collections::HashSet::new();
        for p in crate::ACCENT_PRESETS {
            let text = theme_json(p.hex, None);
            let v: Value = serde_json::from_str(&text).unwrap();
            assert!(
                v["cssVars"]["light"]["primary"]
                    .as_str()
                    .is_some_and(|c| c.starts_with('#')),
                "预设 {} 的 primary 必须是 hex",
                p.name
            );
            assert!(seen.insert(text), "预设 {} 的主题应互不相同", p.name);
        }
    }
}
