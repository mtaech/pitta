//! pitta-theme：框架无关的双区色彩与语义色（从 photo-ui/src/theme 的纯算法部分迁入）。
//!
//! 双区色彩职责（与 photo-ui 相同口径）：
//! - **Zone A 照片画布区**：严格保持 `chroma = 0`（`R == G == B`）校准中性灰
//!   （Dark `#121212` / Light `#EAEAEA` + 固定暗房灰阶），确保羽色判断零同时对比色偏；
//! - **Zone B 工作台壳体区**：暗色锚定深岩暗房（Obsidian Slate），浅色锚定自然史宣纸石纹
//!   （Archival Herbarium），强调色（默认林苔 `#4e7a5b`）只驱动主动作、选中描边、进度条与焦点环，
//!   绝不染浊壳体表面。
//!
//! 迁入内容：
//! - [`material`]（CAM16/HCT 色彩引擎）与 [`scheme`]（4 套预设 + 自定义 hex 的色彩方案）全文；
//! - 原 `theme/mod.rs` 中不依赖 GPUI 的常量与纯函数：画布色、色标色、`BORDER_WIDTH` 数值、
//!   [`semantic_colors_for`]、hex 转换、字体回退链、[`viewing_background_rgba`]、[`resolve_seed`]；
//! - [`tokens`]：由 GPU 主题配置映射抽取出的 [`ThemeTokens`]（Zone B 壳体阶梯 + accent 一族 + 状态色）；
//! - [`nsh`]：把同一个 [`ThemeTokens`] 生成 nsh 0.10.1 主题文件（`cssVars` 结构）的 [`nsh::theme_json`]。

pub mod color;
pub mod material;
pub mod nsh;
pub mod scheme;
pub mod tokens;

pub use color::{Hsla, Rgba, hsla, rgba};
pub use scheme::{ACCENT_PRESETS, AccentPreset, DEFAULT_ACCENT, Scheme};
pub use tokens::{ThemeTokens, theme_tokens};

/// 全系统统一发丝边框宽度数值（`0.5` 逻辑像素）。
/// 迁移说明：photo-ui 里是 `gpui::Pixels`（`px(0.5)`），本 crate 只保留数值。
pub const BORDER_WIDTH: f32 = 0.5;

// ── Zone A 校准中性画布常量（严格 chroma = 0，R == G == B） ──
pub const CANVAS_DARK_BG: Rgba = const_rgb(0x121212);
pub const CANVAS_LIGHT_BG: Rgba = const_rgb(0xeaeaea);
pub const CANVAS_DARK_WELL: Rgba = const_rgb(0x191919);
pub const CANVAS_LIGHT_WELL: Rgba = const_rgb(0xdfdfdf);
pub const CANVAS_DIM_BG: Rgba = const_rgb(0x0b0b0b);
pub const CANVAS_DIM_WELL: Rgba = const_rgb(0x121212);
pub const CANVAS_BLACKOUT_BG: Rgba = const_rgb(0x000000);
pub const CANVAS_BLACKOUT_WELL: Rgba = const_rgb(0x050505);

// ── 摄影五色标与兼容领域色常量（去饱和，亮暗统一） ──
pub const COLOR_LABEL_RED: Rgba = const_rgb(0xd45753);
pub const COLOR_LABEL_YELLOW: Rgba = const_rgb(0xc98e24);
pub const COLOR_LABEL_GREEN: Rgba = const_rgb(0x4c9e66);
pub const COLOR_LABEL_BLUE: Rgba = const_rgb(0x4e80ce);
pub const COLOR_LABEL_PURPLE: Rgba = const_rgb(0x8a6fcf);

pub const COLOR_PICK: Rgba = const_rgb(0x469e6b);
pub const COLOR_REJECT: Rgba = const_rgb(0xd45b56);
pub const COLOR_RATING: Rgba = const_rgb(0xe0a33a);
pub const COLOR_FOCUS: Rgba = const_rgb(0xe0a43e);

/// 亮/暗自适应语义状态色表（所有视图统一从此取色，禁止各处硬编码彩虹杂色）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticColors {
    /// 入选 Pick（Dark `#469E6B` / Light `#2D7A4E`）
    pub pick: Hsla,
    /// 淘汰 Reject（Dark `#D45B56` / Light `#B83B37`）
    pub reject: Hsla,
    /// 评分星级 Rating（Dark `#E0A33A` / Light `#B97E18`）
    pub rating: Hsla,
    /// 待复核 Review（Dark `#D8963A` / Light `#B4741A`）
    pub review: Hsla,
    /// 已核验 Verified（Dark `#469E6B` / Light `#2D7A4E`）
    pub verified: Hsla,
    /// 选中主体检测框描边（跟随当前主题强调色）
    pub bbox_selected: Hsla,
    /// 未选中已确认主体检测框描边
    pub bbox_unselected: Hsla,
    /// 未选中待复核主体检测框描边
    pub bbox_review: Hsla,
    /// 未识别主体检测框描边
    pub bbox_unrecognized: Hsla,
    /// 相机 AF 对焦点光学准星描边
    pub af_reticle: Hsla,
    /// SD/CF 可移动存储卡只读提示（琥珀色）
    pub removable_amber: Hsla,
}

/// 根据明暗模式与当前强调色构建语义色表（纯函数，便于单测）。
pub fn semantic_colors_for(dark: bool, primary: Hsla) -> SemanticColors {
    if dark {
        let verified = hex_to_hsla(const_rgb(0x469e6b));
        let review = hex_to_hsla(const_rgb(0xd8963a));
        SemanticColors {
            pick: verified,
            reject: hex_to_hsla(const_rgb(0xd45b56)),
            rating: hex_to_hsla(const_rgb(0xe0a33a)),
            review,
            verified,
            bbox_selected: primary,
            bbox_unselected: verified,
            bbox_review: review,
            bbox_unrecognized: rgba(0xffff_ff8c).into(),
            af_reticle: hex_to_hsla(const_rgb(0xe0a43e)),
            removable_amber: review,
        }
    } else {
        let verified = hex_to_hsla(const_rgb(0x2d7a4e));
        let review = hex_to_hsla(const_rgb(0xb4741a));
        SemanticColors {
            pick: verified,
            reject: hex_to_hsla(const_rgb(0xb83b37)),
            rating: hex_to_hsla(const_rgb(0xb97e18)),
            review,
            verified,
            bbox_selected: primary,
            bbox_unselected: verified,
            bbox_review: review,
            bbox_unrecognized: rgba(0xffff_ffa6).into(),
            af_reticle: hex_to_hsla(const_rgb(0xb57812)),
            removable_amber: review,
        }
    }
}

/// 由不透明 `0xRRGGBB` 构造 Rgba。
pub const fn const_rgb(hex: u32) -> Rgba {
    let r = ((hex >> 16) & 0xff) as f32 / 255.0;
    let g = ((hex >> 8) & 0xff) as f32 / 255.0;
    let b = (hex & 0xff) as f32 / 255.0;
    Rgba { r, g, b, a: 1.0 }
}

/// 转为 HSLA。
pub fn hex_to_hsla(color: impl Into<Hsla>) -> Hsla {
    color.into()
}

/// 转为 HSLA 并覆盖 alpha。
pub fn hex_to_hsla_alpha(color: impl Into<Hsla>, a: f32) -> Hsla {
    let mut hsla = color.into();
    hsla.a = a;
    hsla
}

/// hex（`#rrggbb` / `rrggbb`）→ 不透明 Rgba；非法回退默认 seed。
pub fn hex_to_rgba(hex: &str) -> Rgba {
    let argb = material::argb_from_hex(hex)
        .unwrap_or_else(|| material::argb_from_hex(DEFAULT_ACCENT).expect("默认 seed 必须合法"));
    const_rgb(argb & 0x00ff_ffff)
}

/// 该颜色上是否应使用深色前景（Rec.601 亮度阈值）。
/// 设置页与显示浮层色块上的对勾靠它决定画黑勾还是白勾。
pub fn prefers_dark_ink(hex: &str) -> bool {
    let c = hex_to_rgba(hex);
    0.299 * c.r + 0.587 * c.g + 0.114 * c.b > 0.6
}

// ── seed 解析 ──

/// 解析 seed：非法 / 缺失回退默认林苔（`#4e7a5b`），统一小写 `#rrggbb`。
pub fn resolve_seed(seed_hex: Option<&str>) -> String {
    seed_hex
        .and_then(photo_config::normalize_accent_hex)
        .unwrap_or_else(|| DEFAULT_ACCENT.to_string())
}

// ── 字体回退 ──

/// 各平台默认 CJK 界面字体回退链（纯函数，便于跨平台单测）：
/// - Windows：`Microsoft YaHei UI` → `Microsoft YaHei` → `Segoe UI` → `SimHei` → `.SystemUIFont`
/// - macOS：`PingFang SC` → `Hiragino Sans GB` → `Heiti SC` → `STHeiti` → `.SystemUIFont`
/// - Linux / 其它 Unix：`Noto Sans CJK SC` → `Source Han Sans CN` → `WenQuanYi Micro Hei` → `Microsoft YaHei UI` → `.SystemUIFont`
pub const fn cjk_font_fallbacks_for(os: &str) -> &'static [&'static str] {
    match os.as_bytes() {
        b"windows" => &[
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "Segoe UI",
            "SimHei",
            ".SystemUIFont",
        ],
        b"macos" => &[
            "PingFang SC",
            "Hiragino Sans GB",
            "Heiti SC",
            "STHeiti",
            ".SystemUIFont",
        ],
        _ => &[
            "Noto Sans CJK SC",
            "Source Han Sans CN",
            "WenQuanYi Micro Hei",
            "Microsoft YaHei UI",
            ".SystemUIFont",
        ],
    }
}

/// 当前目标平台的 CJK 界面字体回退链。
pub const fn cjk_font_fallbacks() -> &'static [&'static str] {
    cjk_font_fallbacks_for(std::env::consts::OS)
}

/// 解析字体家族：非法 / 缺失回退系统默认 UI 字体（`.SystemUIFont`）。
/// 迁移说明：photo-ui 原来返回 `gpui::SharedString`，这里返回 `String`。
pub fn resolve_font(font: Option<&str>) -> String {
    match font.map(str::trim) {
        Some(f) if !f.is_empty() && f != "System" && f != "默认" && f != ".SystemUIFont" => {
            f.to_string()
        }
        _ => ".SystemUIFont".to_string(),
    }
}

/// 结合平台 CJK 回退链与本机已安装字体探测器解析最终字体家族（纯函数，便于单测）。
///
/// - 用户显式选择系统默认（空 / `System` / `默认` / `.SystemUIFont`）→ 保持 `.SystemUIFont`；
/// - 请求字体本机已安装 → 直接采用；
/// - 请求字体本机缺失（如把 Windows 的 `Microsoft YaHei UI` 配置带到 macOS）→ 按 `fallbacks`
///   顺序挑选第一个本机已安装的 CJK 字体；
/// - 若探针返回全 false（例如无头单测的 stub text system），保守保留请求值（不误覆盖用户配置）。
pub fn resolve_font_with_fallbacks(
    requested: Option<&str>,
    fallbacks: &[&str],
    mut is_installed: impl FnMut(&str) -> bool,
) -> String {
    let resolved = resolve_font(requested);
    if resolved == ".SystemUIFont" {
        return resolved;
    }
    if is_installed(&resolved) {
        return resolved;
    }
    for &candidate in fallbacks {
        if candidate == ".SystemUIFont" {
            continue;
        }
        if is_installed(candidate) {
            return candidate.to_string();
        }
    }
    resolved
}

// ── Zone A 画布 ──

/// 关灯模式档位（对标 Lightroom Classic `L` 键三态循环）。
///
/// 采用覆盖四周壳体的纯黑暗房幕布（black scrim）而非低不透明度淡出，
/// 确保亮色与暗色主题下都真正压黑、零透底、零布局重排，并支持鼠标悬停该区临时唤醒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LightsOutMode {
    /// 正常（关灯关闭）
    #[default]
    Off,
    /// 暗光（Lights Dim）：四周黑幕压暗，隐约可见轮廓
    Dim,
    /// 全黑关灯（Lights Out）：四周纯黑完全隔绝，只留照片本身
    Blackout,
}

impl LightsOutMode {
    /// 按 `L` 键或点顶栏按钮时的三态循环：正常 → 暗光 → 全黑关灯 → 正常。
    pub const fn next(self) -> Self {
        match self {
            Self::Off => Self::Dim,
            Self::Dim => Self::Blackout,
            Self::Blackout => Self::Off,
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// 四周停靠壳体叠加纯黑幕布的不透明度。
    /// 浅色主题下底面更亮，暗光档提高遮光强度至 `0.90` 以对齐深色暗房体感；全黑档统一 `1.0`。
    pub const fn scrim_alpha(self, dark_theme: bool) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Dim => {
                if dark_theme {
                    0.82
                } else {
                    0.90
                }
            }
            Self::Blackout => 1.0,
        }
    }

    /// 浮于照片画布之上的悬浮 HUD（如预览工具条、幻灯片控制条）在不透明度上的退让值：
    /// 悬浮元素不叠加黑幕以免在照片上压出黑块，而是淡出并在悬停时恢复 `1.0`。
    pub const fn floating_hud_opacity(self) -> f32 {
        match self {
            Self::Off => 1.0,
            Self::Dim => 0.18,
            Self::Blackout => 0.0,
        }
    }

    /// 档位短名（顶栏浮标与显示 Popover 用）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Dim => "暗光",
            Self::Blackout => "全黑",
        }
    }

    /// 切档时画布顶部浮标提示主标题与快捷键提示（零中点 `·`）。
    pub const fn toast_parts(self) -> (&'static str, &'static str) {
        match self {
            Self::Dim => ("暗光模式", "L 切全黑 / Esc 退出"),
            Self::Blackout => ("全黑关灯", "L 恢复 / Esc 退出"),
            Self::Off => ("已退出关灯", "正常界面"),
        }
    }

    /// 状态栏同步文案（零中点 `·`）。
    pub const fn status_text(self) -> &'static str {
        match self {
            Self::Dim => "暗光模式（再按 L 切全黑 / Esc 退出）",
            Self::Blackout => "全黑关灯（再按 L 恢复 / Esc 退出）",
            Self::Off => "已退出关灯模式",
        }
    }

    /// 顶栏光圈按钮悬停提示文案。
    pub const fn tooltip_text(self) -> &'static str {
        match self {
            Self::Off => "关灯模式：按 L 循环 正常 / 暗光 / 全黑",
            Self::Dim => "当前：暗光模式（再按 L 进全黑 / Esc 退出）",
            Self::Blackout => "当前：全黑关灯（再按 L 恢复 / Esc 退出）",
        }
    }
}

/// Zone A 照片画布（网格 / 导入 / 单图 / 幻灯片）的成套对比度令牌。
///
/// 严格保证 `FollowTheme` 与固定暗房四档均为校准中性灰阶（`FollowTheme` 严格 `R == G == B`），
/// 彻底隔离 Zone B 壳体的低彩度矿物/宣纸色调，避免羽色产生同时对比色偏。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewingCanvasStyle {
    pub bg: Hsla,
    pub is_light: bool,
    pub ink: Hsla,
    pub ink_muted: Hsla,
    pub tile_well: Hsla,
    pub hover_border: Hsla,
    pub accent: Hsla,
    pub accent_fg: Hsla,
    pub checkbox_unchecked_bg: Hsla,
    pub checkbox_unchecked_border: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub badge_warning: Hsla,
    pub badge_danger: Hsla,
    pub hud_bg: Hsla,
    pub hud_border: Hsla,
}

/// 纯函数：解析指定档位与明暗模式下的 Zone A 画布背景色（便于单测校验 `R == G == B`）。
pub fn viewing_background_rgba(bg: photo_config::ViewingBackground, dark: bool) -> Rgba {
    match bg.rgb() {
        Some(rgb) => const_rgb(rgb),
        None => {
            if dark {
                CANVAS_DARK_BG
            } else {
                CANVAS_LIGHT_BG
            }
        }
    }
}

/// 纯函数：解析指定档位、关灯模式与明暗主题下的 Zone A 画布底色与槽位色 `(bg, tile_well)`。
/// 无论用户处于浅色主题还是中灰/18%灰画布，开启关灯后画布都会同步压入零彩度暗房深黑。
pub fn effective_viewing_canvas_rgba(
    bg: photo_config::ViewingBackground,
    mode: LightsOutMode,
    dark: bool,
) -> (Rgba, Rgba) {
    match mode {
        LightsOutMode::Off => {
            let canvas_bg = viewing_background_rgba(bg, dark);
            let well = match bg {
                photo_config::ViewingBackground::FollowTheme => {
                    if dark {
                        CANVAS_DARK_WELL
                    } else {
                        CANVAS_LIGHT_WELL
                    }
                }
                photo_config::ViewingBackground::Black => const_rgb(0x0a0a0a),
                photo_config::ViewingBackground::Charcoal => const_rgb(0x191a20),
                photo_config::ViewingBackground::MidGray => const_rgb(0x32353d),
                photo_config::ViewingBackground::Gray18 => const_rgb(0x6c6c6c),
            };
            (canvas_bg, well)
        }
        LightsOutMode::Dim => {
            if bg == photo_config::ViewingBackground::Black {
                (CANVAS_BLACKOUT_BG, const_rgb(0x080808))
            } else {
                (CANVAS_DIM_BG, CANVAS_DIM_WELL)
            }
        }
        LightsOutMode::Blackout => (CANVAS_BLACKOUT_BG, CANVAS_BLACKOUT_WELL),
    }
}

/// 纯函数：发丝边框宽度数值（`BORDER_WIDTH`）。
/// 迁移说明：photo-ui 的 `border(BORDER_WIDTH)` 需要 `Pixels`，消费侧用 `BORDER_WIDTH` 包一层。
pub const fn border_width() -> f32 {
    BORDER_WIDTH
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

    #[test]
    fn test_zone_a_canvas_strictly_achromatic_and_passes_luminance() {
        for dark in [false, true] {
            let bg = viewing_background_rgba(photo_config::ViewingBackground::FollowTheme, dark);
            assert!(
                (bg.r - bg.g).abs() < 1e-6 && (bg.g - bg.b).abs() < 1e-6,
                "Zone A FollowTheme 底色必须严格无彩 R==G==B (dark={dark}): {bg:?}"
            );
        }
        let light_hsla: Hsla = CANVAS_LIGHT_BG.into();
        let dark_hsla: Hsla = CANVAS_DARK_BG.into();
        assert!(
            light_hsla.l > 0.85,
            "浅色画布亮度应 > 0.85: {}",
            light_hsla.l
        );
        assert!(dark_hsla.l < 0.10, "深色画布亮度应 < 0.10: {}", dark_hsla.l);

        for well in [CANVAS_DARK_WELL, CANVAS_LIGHT_WELL] {
            assert!((well.r - well.g).abs() < 1e-6 && (well.g - well.b).abs() < 1e-6);
        }
    }

    #[test]
    fn test_border_width_is_half_pixel() {
        assert_eq!(BORDER_WIDTH, 0.5);
        assert_eq!(border_width(), 0.5);
    }

    #[test]
    fn test_semantic_colors_match_spec() {
        let primary = hex_to_hsla(const_rgb(0x7cb88e));
        let dark = semantic_colors_for(true, primary);
        let light = semantic_colors_for(false, primary);
        assert_eq!(dark.pick, hex_to_hsla(const_rgb(0x469e6b)));
        assert_eq!(dark.reject, hex_to_hsla(const_rgb(0xd45b56)));
        assert_eq!(dark.rating, hex_to_hsla(const_rgb(0xe0a33a)));
        assert_eq!(dark.review, hex_to_hsla(const_rgb(0xd8963a)));
        assert_eq!(dark.verified, hex_to_hsla(const_rgb(0x469e6b)));
        assert_eq!(dark.bbox_selected, primary);
        assert_eq!(dark.bbox_unrecognized, rgba(0xffff_ff8c).into());

        assert_eq!(light.pick, hex_to_hsla(const_rgb(0x2d7a4e)));
        assert_eq!(light.reject, hex_to_hsla(const_rgb(0xb83b37)));
        assert_eq!(light.rating, hex_to_hsla(const_rgb(0xb97e18)));
        assert_eq!(light.review, hex_to_hsla(const_rgb(0xb4741a)));
        assert_eq!(light.verified, hex_to_hsla(const_rgb(0x2d7a4e)));
        assert_eq!(light.bbox_selected, primary);
        assert_eq!(light.bbox_unrecognized, rgba(0xffff_ffa6).into());
    }

    #[test]
    fn test_hex_to_rgba_and_ink_choice() {
        let white = hex_to_rgba("#ffffff");
        assert!((white.r - 1.0).abs() < 1e-6 && (white.g - 1.0).abs() < 1e-6);
        assert!(prefers_dark_ink("#ffffff"), "白底应画黑勾");
        assert!(!prefers_dark_ink("#111111"), "黑底应画白勾");
        let fallback = hex_to_rgba("not-a-color");
        let default = hex_to_rgba(DEFAULT_ACCENT);
        assert!((fallback.r - default.r).abs() < 1e-6);
    }

    #[test]
    fn test_hex_to_hsla_alpha_preserves_hue_and_sets_alpha() {
        let c = hex_to_hsla_alpha(const_rgb(0x4e7a5b), 0.5);
        assert!((c.a - 0.5).abs() < 1e-6);
        assert!(c.s > 0.1);
    }

    #[test]
    fn test_resolve_seed_falls_back_to_default() {
        assert_eq!(resolve_seed(None), DEFAULT_ACCENT);
        assert_eq!(resolve_seed(Some("not-a-color")), DEFAULT_ACCENT);
        assert_eq!(resolve_seed(Some("#3B82F6")), "#3b82f6");
    }

    #[test]
    fn test_resolve_font() {
        assert_eq!(resolve_font(None), ".SystemUIFont");
        assert_eq!(resolve_font(Some("")), ".SystemUIFont");
        assert_eq!(resolve_font(Some("   ")), ".SystemUIFont");
        assert_eq!(resolve_font(Some("System")), ".SystemUIFont");
        assert_eq!(resolve_font(Some("默认")), ".SystemUIFont");
        assert_eq!(resolve_font(Some(".SystemUIFont")), ".SystemUIFont");
        assert_eq!(
            resolve_font(Some("Microsoft YaHei UI")),
            "Microsoft YaHei UI"
        );
        assert_eq!(resolve_font(Some("  PingFang SC  ")), "PingFang SC");
    }

    #[test]
    fn test_cjk_font_fallbacks_per_os_and_resolution() {
        assert_eq!(cjk_font_fallbacks_for("windows")[0], "Microsoft YaHei UI");
        assert_eq!(cjk_font_fallbacks_for("macos")[0], "PingFang SC");
        assert_eq!(cjk_font_fallbacks_for("linux")[0], "Noto Sans CJK SC");

        let mac_chosen = resolve_font_with_fallbacks(
            Some("Microsoft YaHei UI"),
            cjk_font_fallbacks_for("macos"),
            |f| f == "PingFang SC" || f == "Hiragino Sans GB",
        );
        assert_eq!(mac_chosen, "PingFang SC");

        let win_chosen = resolve_font_with_fallbacks(
            Some("PingFang SC"),
            cjk_font_fallbacks_for("windows"),
            |f| f == "Microsoft YaHei UI",
        );
        assert_eq!(win_chosen, "Microsoft YaHei UI");

        let stub_chosen = resolve_font_with_fallbacks(
            Some("Custom Font"),
            cjk_font_fallbacks_for("linux"),
            |_| false,
        );
        assert_eq!(stub_chosen, "Custom Font");
        assert_eq!(
            resolve_font_with_fallbacks(
                Some(".SystemUIFont"),
                cjk_font_fallbacks_for("macos"),
                |_| true
            ),
            ".SystemUIFont"
        );
    }

    #[test]
    fn test_lights_out_mode_cycle_and_scrim_contract() {
        assert_eq!(LightsOutMode::default(), LightsOutMode::Off);
        assert!(!LightsOutMode::Off.is_active());
        assert_eq!(LightsOutMode::Off.next(), LightsOutMode::Dim);
        assert!(LightsOutMode::Dim.is_active());
        assert_eq!(LightsOutMode::Dim.next(), LightsOutMode::Blackout);
        assert!(LightsOutMode::Blackout.is_active());
        assert_eq!(LightsOutMode::Blackout.next(), LightsOutMode::Off);

        assert_eq!(LightsOutMode::Off.scrim_alpha(true), 0.0);
        assert_eq!(LightsOutMode::Off.scrim_alpha(false), 0.0);
        assert!((LightsOutMode::Dim.scrim_alpha(true) - 0.82).abs() < 1e-6);
        assert!((LightsOutMode::Dim.scrim_alpha(false) - 0.90).abs() < 1e-6);
        assert_eq!(LightsOutMode::Blackout.scrim_alpha(true), 1.0);
        assert_eq!(LightsOutMode::Blackout.scrim_alpha(false), 1.0);

        assert_eq!(LightsOutMode::Off.floating_hud_opacity(), 1.0);
        assert!(LightsOutMode::Dim.floating_hud_opacity() < 0.25);
        assert_eq!(LightsOutMode::Blackout.floating_hud_opacity(), 0.0);

        for mode in [
            LightsOutMode::Off,
            LightsOutMode::Dim,
            LightsOutMode::Blackout,
        ] {
            let (title, hint) = mode.toast_parts();
            for text in [
                mode.label(),
                title,
                hint,
                mode.status_text(),
                mode.tooltip_text(),
            ] {
                assert!(!text.contains('·'), "关灯文案不应包含中点: {text}");
            }
        }
    }

    #[test]
    fn test_lights_out_canvas_syncs_to_achromatic_darkroom() {
        use photo_config::ViewingBackground as Vb;

        for bg in [
            Vb::FollowTheme,
            Vb::Black,
            Vb::Charcoal,
            Vb::MidGray,
            Vb::Gray18,
        ] {
            for dark in [false, true] {
                let (dim_bg, dim_well) =
                    effective_viewing_canvas_rgba(bg, LightsOutMode::Dim, dark);
                assert!(
                    (dim_bg.r - dim_bg.g).abs() < 1e-6 && (dim_bg.g - dim_bg.b).abs() < 1e-6,
                    "暗光画布必须严格零彩度 R==G==B ({bg:?}, dark={dark}): {dim_bg:?}"
                );
                assert!(
                    (dim_well.r - dim_well.g).abs() < 1e-6
                        && (dim_well.g - dim_well.b).abs() < 1e-6,
                    "暗光槽位必须严格零彩度 R==G==B"
                );
                let dim_l = Hsla::from(dim_bg).l;
                assert!(
                    dim_l < 0.06,
                    "暗光态即使在浅色/18%灰下也必须压暗 ({bg:?}): l={dim_l}"
                );
                if bg == Vb::Black {
                    assert_eq!(dim_bg, CANVAS_BLACKOUT_BG, "纯黑底在暗光态不应被提亮");
                }

                let (out_bg, out_well) =
                    effective_viewing_canvas_rgba(bg, LightsOutMode::Blackout, dark);
                assert_eq!(out_bg, CANVAS_BLACKOUT_BG, "全黑关灯画布必须纯黑 #000000");
                assert_eq!(out_well, CANVAS_BLACKOUT_WELL);
            }
        }
    }

    #[test]
    fn test_color_label_constants_match_legacy_values() {
        let _ = rgb("#d45753");
        assert_eq!(COLOR_LABEL_RED, const_rgb(0xd45753));
        assert_eq!(COLOR_LABEL_YELLOW, const_rgb(0xc98e24));
        assert_eq!(COLOR_LABEL_GREEN, const_rgb(0x4c9e66));
        assert_eq!(COLOR_LABEL_BLUE, const_rgb(0x4e80ce));
        assert_eq!(COLOR_LABEL_PURPLE, const_rgb(0x8a6fcf));
        assert_eq!(COLOR_PICK, const_rgb(0x469e6b));
        assert_eq!(COLOR_REJECT, const_rgb(0xd45b56));
        assert_eq!(COLOR_RATING, const_rgb(0xe0a33a));
        assert_eq!(COLOR_FOCUS, const_rgb(0xe0a43e));
    }
}
