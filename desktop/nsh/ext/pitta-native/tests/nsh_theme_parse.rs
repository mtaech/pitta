//! 用 nsh-base 0.11.0 的真实解析器验证 `pitta_theme::nsh::theme_json` 的输出。

use nsh_base::Theme;
use nsh_core::color::{Hsla, Rgba};

/// nsh 颜色 → `(r, g, b, a)` 字节通道。
fn channels(c: Hsla) -> (u8, u8, u8, u8) {
    let rgba: Rgba = c.into();
    (
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn rgba_of(hex: &str) -> (u8, u8, u8, u8) {
    let body = hex.trim_start_matches('#');
    let r = u8::from_str_radix(&body[0..2], 16).unwrap();
    let g = u8::from_str_radix(&body[2..4], 16).unwrap();
    let b = u8::from_str_radix(&body[4..6], 16).unwrap();
    let a = if body.len() >= 8 {
        u8::from_str_radix(&body[6..8], 16).unwrap()
    } else {
        255
    };
    (r, g, b, a)
}

#[test]
fn test_nsh_base_parses_generated_theme_without_ignored_tokens() {
    let json = pitta_theme::nsh::theme_json(pitta_theme::DEFAULT_ACCENT, None);
    let (theme, ignored) = Theme::from_json_lenient(&json).expect("nsh-base 必须能解析生成的 theme.json");
    assert!(
        ignored.is_empty(),
        "nsh-base 忽略了以下令牌（说明生成了它不认识的写法）: {ignored:?}"
    );

    // Zone B 壳体表面在 light / dark 下解析为设计令牌值。
    assert_eq!(channels(theme.background.light), rgba_of("#f2f1ec"));
    assert_eq!(channels(theme.background.dark), rgba_of("#151716"));
    assert_eq!(channels(theme.sidebar.light), rgba_of("#f9f8f4"));
    assert_eq!(channels(theme.sidebar.dark), rgba_of("#1a1d1c"));
    assert_eq!(channels(theme.popover.light), rgba_of("#ffffff"));
    assert_eq!(channels(theme.popover.dark), rgba_of("#202423"));
    assert_eq!(channels(theme.border.light), rgba_of("#dcdad2"));
    assert_eq!(channels(theme.border.dark), rgba_of("#282d2b"));
    assert_eq!(channels(theme.foreground.light), rgba_of("#1f2220"));
    assert_eq!(channels(theme.foreground.dark), rgba_of("#ecefed"));
    assert_eq!(channels(theme.muted_foreground.light), rgba_of("#636864"));
    assert_eq!(channels(theme.muted_foreground.dark), rgba_of("#959e99"));

    // 默认林苔预设：light / dark 主色与前景。
    assert_eq!(channels(theme.primary.light), rgba_of("#356645"));
    assert_eq!(channels(theme.primary.dark), rgba_of("#7cb88e"));
    assert_eq!(channels(theme.primary_foreground.light), rgba_of("#ffffff"));
    assert_eq!(channels(theme.primary_foreground.dark), rgba_of("#0e1f14"));

    // 圆角：4px。
    assert_eq!(theme.radius, nsh_core::geometry::px(4.0));

    // 应用扩展令牌（自定义令牌）：选区带 alpha，Zone A 为不透明零彩度。
    let selection = theme.color("selection").expect("selection 令牌必须存在");
    assert_eq!(channels(selection.dark), rgba_of("#7cb88e24"));
    assert_eq!(channels(selection.light), rgba_of("#3566451a"));
    let zone_a = theme.color("zone-a-dark-bg").expect("zone-a-dark-bg 令牌必须存在");
    assert_eq!(channels(zone_a.light), rgba_of("#121212"));
    assert_eq!(channels(zone_a.dark), rgba_of("#121212"));
    let zone_a_light = theme.color("zone-a-light-bg").unwrap();
    assert_eq!(channels(zone_a_light.light), rgba_of("#eaeaea"));
    let zone_a_adaptive = theme.color("zone-a-bg").expect("zone-a-bg 令牌必须存在");
    assert_eq!(channels(zone_a_adaptive.light), rgba_of("#eaeaea"));
    assert_eq!(channels(zone_a_adaptive.dark), rgba_of("#121212"));
    let zone_a_hud = theme.color("zone-a-hud-bg").expect("zone-a-hud-bg 令牌必须存在");
    assert_eq!(channels(zone_a_hud.light), rgba_of("#fffffff0"));
    assert_eq!(channels(zone_a_hud.dark), rgba_of("#1a1d1cf0"));
    let zone_a_gray18 = theme.color("zone-a-bg-gray18").expect("zone-a-bg-gray18 令牌必须存在");
    assert_eq!(channels(zone_a_gray18.light), rgba_of("#737373"));
    assert_eq!(channels(zone_a_gray18.dark), rgba_of("#737373"));
    let border_width = theme.number("border-width").expect("border-width 数值令牌必须存在");
    assert!((border_width - 0.5).abs() < 1e-6, "border-width={border_width}");
}

#[test]
fn test_nsh_base_parses_all_presets_and_mono_without_ignored_tokens() {
    for preset in pitta_theme::ACCENT_PRESETS {
        let json = pitta_theme::nsh::theme_json(preset.hex, None);
        let (theme, ignored) = Theme::from_json_lenient(&json).unwrap_or_else(|e| {
            panic!("预设 {} 的 theme.json 解析失败: {e}", preset.name)
        });
        assert!(
            ignored.is_empty(),
            "预设 {} 有被忽略的令牌: {ignored:?}",
            preset.name
        );
        let expected = pitta_theme::theme_tokens(preset.hex, false);
        assert_eq!(channels(theme.primary.light), rgba_of(&expected.primary));
        let expected_dark = pitta_theme::theme_tokens(preset.hex, true);
        assert_eq!(channels(theme.primary.dark), rgba_of(&expected_dark.primary));
    }
    // 自定义 hex seed。
    let json = pitta_theme::nsh::theme_json("#3b82f6", None);
    let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
    assert!(ignored.is_empty(), "自定义 seed 有被忽略的令牌: {ignored:?}");
    let custom = pitta_theme::theme_tokens("#3b82f6", false);
    assert_eq!(channels(theme.primary.light), rgba_of(&custom.primary));
}

#[test]
fn test_nsh_base_reads_font_sans() {
    let json = pitta_theme::nsh::theme_json(pitta_theme::DEFAULT_ACCENT, Some("Noto Sans CJK SC"));
    let (theme, ignored) = Theme::from_json_lenient(&json).unwrap();
    assert!(ignored.is_empty(), "有被忽略的令牌: {ignored:?}");
    assert_eq!(
        theme.font_sans.as_deref(),
        Some("Noto Sans CJK SC"),
        "显式字体应写入 font-sans"
    );
    // 系统默认字体不写 font-sans，保持 nsh 默认（None）。
    let json_system = pitta_theme::nsh::theme_json(pitta_theme::DEFAULT_ACCENT, None);
    let theme_system = Theme::from_json(&json_system).unwrap();
    assert_eq!(theme_system.font_sans, None);
}
