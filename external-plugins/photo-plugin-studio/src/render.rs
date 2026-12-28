//! 出图工坊渲染算法（从宿主 photo-engine::studio 迁入）：EXIF 边框水印模板与多图拼图卡。
//!
//! 复用工作区锁定的 cosmic-text（fontdb + harfrust + swash）加载系统 CJK / Sans / Monospace 字体，
//! 纯函数几何与内存图像渲染，支持 PNG / JPEG 编码。

use std::borrow::Cow;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::OnceLock;

use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, Style, SwashCache, Weight,
};
use image::{Rgb, RgbImage};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

#[derive(Debug)]
pub enum StudioError {
    NoPhotos,
    Image(image::ImageError),
    Io(std::io::Error),
}

impl std::fmt::Display for StudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPhotos => write!(f, "没有可用于出图的照片"),
            Self::Image(err) => write!(f, "图像编解码失败：{err}"),
            Self::Io(err) => write!(f, "文件读写失败：{err}"),
        }
    }
}

impl std::error::Error for StudioError {}

impl From<image::ImageError> for StudioError {
    fn from(err: image::ImageError) -> Self {
        Self::Image(err)
    }
}

impl From<std::io::Error> for StudioError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// 保护等级本地副本（与宿主 ProtectionLevel 的 label 文案一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionLevel {
    Class1,
    Class2,
    SanYou,
}

impl ProtectionLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Class1 => "国家一级",
            Self::Class2 => "国家二级",
            Self::SanYou => "三有",
        }
    }
}

/// 单张照片的出图元数据快照（与宿主 UI / DB 解耦）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioPhotoMeta {
    pub source_path: PathBuf,
    #[serde(default)]
    pub camera_make: Option<String>,
    #[serde(default)]
    pub camera_model: Option<String>,
    #[serde(default)]
    pub lens: Option<String>,
    #[serde(default)]
    pub focal_length: Option<String>,
    #[serde(default)]
    pub f_number: Option<String>,
    #[serde(default)]
    pub exposure_time: Option<String>,
    #[serde(default)]
    pub iso: Option<u32>,
    #[serde(default)]
    pub species_cn: Option<String>,
    #[serde(default)]
    pub species_latin: Option<String>,
    #[serde(default)]
    pub protection_level: Option<ProtectionLevel>,
    #[serde(default)]
    pub iucn_code: Option<String>,
    #[serde(default)]
    pub is_lifer: bool,
    #[serde(default)]
    pub date_taken: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
}

impl Default for StudioPhotoMeta {
    fn default() -> Self {
        Self {
            source_path: PathBuf::new(),
            camera_make: None,
            camera_model: None,
            lens: None,
            focal_length: None,
            f_number: None,
            exposure_time: None,
            iso: None,
            species_cn: None,
            species_latin: None,
            protection_level: None,
            iucn_code: None,
            is_lifer: false,
            date_taken: None,
            location: None,
        }
    }
}

fn is_date_sep(b: u8) -> bool {
    matches!(b, b'-' | b':' | b'/')
}

fn parse_date_month(raw: &str) -> Option<usize> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 7 || !is_date_sep(bytes[4]) {
        return None;
    }
    let year: u32 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    if !(1000..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if let Some(&next) = bytes.get(7)
        && !is_date_sep(next)
        && !matches!(next, b' ' | b'T' | b't' | b'Z')
    {
        return None;
    }
    Some((month - 1) as usize)
}

/// 将 date_taken 规范化为 YYYY-MM-DD（若仅含年月则回退 YYYY-MM）；非法返回 None。
pub fn normalize_date_ymd(raw: &str) -> Option<String> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    let month_idx = parse_date_month(s)?;
    let year: u32 = s.get(0..4)?.parse().ok()?;
    let month = month_idx as u32 + 1;

    if bytes.len() >= 10 && is_date_sep(bytes[7]) {
        if let Some(day_str) = s.get(8..10)
            && let Ok(day) = day_str.parse::<u32>()
            && (1..=31).contains(&day)
            && bytes
                .get(10)
                .is_none_or(|&b| matches!(b, b' ' | b'T' | b't' | b'Z' | b'+' | b'-'))
        {
            return Some(format!("{year:04}-{month:02}-{day:02}"));
        }
        return None;
    }
    if bytes.len() == 7 {
        return Some(format!("{year:04}-{month:02}"));
    }
    None
}

/// 规范化机身名称（自动去重品牌前缀，如 NIKON CORPORATION + NIKON Z 8 -> NIKON Z 8）。
pub fn format_camera_display(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            let first_word = mk.split_whitespace().next().unwrap_or(mk);
            if md
                .to_ascii_lowercase()
                .starts_with(&first_word.to_ascii_lowercase())
            {
                Some(md.to_string())
            } else {
                Some(format!("{first_word} {md}"))
            }
        }
        (None, Some(md)) => Some(md.to_string()),
        (Some(mk), None) => Some(mk.to_string()),
        (None, None) => None,
    }
}

/// 格式化光学曝光四参数（空格分隔，零中点）。
pub fn format_exposure_line(
    focal_length: Option<&str>,
    f_number: Option<&str>,
    exposure_time: Option<&str>,
    iso: Option<u32>,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::with_capacity(4);
    if let Some(fl) = focal_length.map(str::trim).filter(|s| !s.is_empty()) {
        if fl.to_ascii_lowercase().ends_with("mm") {
            parts.push(fl.to_string());
        } else {
            parts.push(format!("{fl}mm"));
        }
    }
    if let Some(fn_str) = f_number.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = fn_str.to_ascii_lowercase();
        if lower.starts_with("f/") || lower.starts_with('ƒ') {
            parts.push(fn_str.to_string());
        } else {
            parts.push(format!("f/{fn_str}"));
        }
    }
    if let Some(exp) = exposure_time.map(str::trim).filter(|s| !s.is_empty()) {
        if exp.ends_with('s') || exp.ends_with('S') {
            parts.push(exp.to_string());
        } else {
            parts.push(format!("{exp}s"));
        }
    }
    if let Some(iso_v) = iso.filter(|&v| v > 0) {
        parts.push(format!("ISO {iso_v}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("   "))
    }
}

/// 规范化拍摄日期为 YYYY-MM-DD（兼容 EXIF 冒号与 ISO 字符串）。
pub fn format_date_display(date_taken: Option<&str>) -> Option<String> {
    date_taken.and_then(normalize_date_ymd)
}

/// 组合日期、地点与署名行（双空格分隔，零中点）。
pub fn format_date_location_line(
    date_taken: Option<&str>,
    location: Option<&str>,
    custom_location: &str,
    custom_credit: &str,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(d) = format_date_display(date_taken) {
        parts.push(d);
    }
    let loc = if !custom_location.trim().is_empty() {
        Some(custom_location.trim())
    } else {
        location.map(str::trim).filter(|s| !s.is_empty())
    };
    if let Some(l) = loc {
        parts.push(l.to_string());
    }
    let credit = custom_credit.trim();
    if !credit.is_empty() {
        parts.push(credit.to_string());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("   "))
    }
}

/// 构造保护徽标文案（国家保护优先，其次 IUCN 受威胁代码）。
pub fn format_protection_badge_text(
    level: Option<ProtectionLevel>,
    iucn_code: Option<&str>,
) -> Option<String> {
    if let Some(lv) = level {
        return Some(lv.label().to_string());
    }
    iucn_code
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|code| format!("IUCN {code}"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StudioMode {
    /// 单张/批量 EXIF 边框水印卡片
    #[default]
    Watermark,
    /// 多图观鸟图鉴拼图卡
    Collage,
}

impl StudioMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Watermark => "EXIF 边框水印",
            Self::Collage => "多图拼图卡",
        }
    }
}

/// 导出图像格式
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StudioOutputFormat {
    #[default]
    Jpeg,
    Png,
}

impl StudioOutputFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }
}

/// EXIF 边框水印模板（4 套极简美学模板）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WatermarkTemplate {
    /// 经典白底信息栏（左物种与时间地点，右相机镜头与光学参数）
    #[default]
    ClassicBottom,
    /// 极简拍立得留白画框（四边暖白留白 + 居中诗意排版）
    MinimalPolaroid,
    /// 暗房画廊展陈画框（深岩炭黑留白 + 细发丝框 + 高对比铭牌）
    DarkroomGallery,
    /// 满幅角标水印（无外边框，底部自然暗角渐变保证高可读性）
    CornerWatermark,
}

impl WatermarkTemplate {
    pub const ALL: &'static [Self] = &[
        Self::ClassicBottom,
        Self::MinimalPolaroid,
        Self::DarkroomGallery,
        Self::CornerWatermark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ClassicBottom => "经典底栏",
            Self::MinimalPolaroid => "极简拍立得",
            Self::DarkroomGallery => "暗房画廊",
            Self::CornerWatermark => "角标水印",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::ClassicBottom => "纯白底栏，左物种右参数",
            Self::MinimalPolaroid => "暖白画框，居中留白",
            Self::DarkroomGallery => "深岩画廊，暗调高对比",
            Self::CornerWatermark => "满幅画面，底角渐变叠加",
        }
    }
}

/// 多图拼图 / 观鸟图鉴卡片布局
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CollageLayout {
    /// 2×2 四宫格
    #[default]
    Grid2x2,
    /// 3×1 三联横幅
    Strip3x1,
    /// 1+2 左主图 + 右双辅图
    Feature1Plus2,
    /// 自适应拼图网格（支持 2–12 张自动行列排布）
    MosaicGrid,
}

impl CollageLayout {
    pub const ALL: &'static [Self] = &[
        Self::Grid2x2,
        Self::Strip3x1,
        Self::Feature1Plus2,
        Self::MosaicGrid,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Grid2x2 => "2×2",
            Self::Strip3x1 => "3×1",
            Self::Feature1Plus2 => "1+2",
            Self::MosaicGrid => "拼图网格",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Grid2x2 => "四格均衡图鉴",
            Self::Strip3x1 => "三联横幅连拍",
            Self::Feature1Plus2 => "左主图右双附",
            Self::MosaicGrid => "多图自适应网格",
        }
    }

    /// 该布局推荐展示的最大照片数量
    pub fn max_photos(self) -> usize {
        match self {
            Self::Grid2x2 => 4,
            Self::Strip3x1 => 3,
            Self::Feature1Plus2 => 3,
            Self::MosaicGrid => 12,
        }
    }
}

/// 拼图卡画布主题
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CollageTheme {
    /// 宣纸浅底（暖白展板 + 深墨文字）
    #[default]
    LightArchival,
    /// 暗房深底（深岩黑底 + 暖白文字）
    DarkGallery,
}

impl CollageTheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::LightArchival => "宣纸浅底",
            Self::DarkGallery => "暗房深底",
        }
    }
}
/// EXIF 边框水印渲染选项
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatermarkOptions {
    pub template: WatermarkTemplate,
    pub show_species: bool,
    pub show_latin: bool,
    pub show_protection: bool,
    pub show_lifer: bool,
    pub show_camera_lens: bool,
    pub show_exif_params: bool,
    pub show_date_location: bool,
    pub show_brand_mark: bool,
    /// 手动填写或覆盖的拍摄地点（非空时优先于照片 GPS 解析地点）
    pub custom_location: String,
    /// 可选作者署名或图注
    pub custom_credit: String,
    /// 照片主体长边上限（None = 原图尺寸）
    pub long_edge: Option<u32>,
    pub output_format: StudioOutputFormat,
    pub jpeg_quality: u8,
    /// 可选自定义外边框像素（来自声明式模板 `borderPx`；`None` 时按模板默认比例计算）
    #[serde(default)]
    pub border_px: Option<u32>,
    /// 可选自定义注脚模板（来自声明式模板 `footerTemplate`）
    #[serde(default)]
    pub footer_template: Option<String>,
}

impl Default for WatermarkOptions {
    fn default() -> Self {
        Self {
            template: WatermarkTemplate::ClassicBottom,
            show_species: true,
            show_latin: true,
            show_protection: true,
            show_lifer: true,
            show_camera_lens: true,
            show_exif_params: true,
            show_date_location: true,
            show_brand_mark: true,
            custom_location: String::new(),
            custom_credit: String::new(),
            long_edge: Some(2560),
            output_format: StudioOutputFormat::Jpeg,
            jpeg_quality: 95,
            border_px: None,
            footer_template: None,
        }
    }
}

/// 多图拼图 / 观鸟图鉴卡片选项
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollageOptions {
    pub layout: CollageLayout,
    pub theme: CollageTheme,
    pub header_title: String,
    pub header_subtitle: String,
    pub show_captions: bool,
    pub show_latin: bool,
    pub show_badges: bool,
    pub show_brand_mark: bool,
    pub canvas_width: u32,
    pub gap_ratio: f32,
    pub output_format: StudioOutputFormat,
    pub jpeg_quality: u8,
}

impl Default for CollageOptions {
    fn default() -> Self {
        Self {
            layout: CollageLayout::Grid2x2,
            theme: CollageTheme::LightArchival,
            header_title: "观鸟记录图鉴".to_string(),
            header_subtitle: String::new(),
            show_captions: true,
            show_latin: true,
            show_badges: true,
            show_brand_mark: true,
            canvas_width: 2400,
            gap_ratio: 0.016,
            output_format: StudioOutputFormat::Png,
            jpeg_quality: 95,
        }
    }
}
// ============================================================================
// 纯 Rust 文本光栅引擎（cosmic-text + swash，进程级单例缓存系统字体）
// ============================================================================

struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    sans_family: Option<String>,
    mono_family: Option<String>,
}

impl TextEngine {
    fn global() -> &'static Mutex<TextEngine> {
        static ENGINE: OnceLock<Mutex<TextEngine>> = OnceLock::new();
        ENGINE.get_or_init(|| Mutex::new(Self::init()))
    }

    fn init() -> Self {
        let mut font_system = FontSystem::new();
        let db = font_system.db_mut();

        let preferred_cjk_sans = [
            "Noto Sans CJK SC",
            "Source Han Sans CN",
            "PingFang SC",
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "WenQuanYi Micro Hei",
            "Noto Sans CJK TC",
            "Noto Sans CJK JP",
            "Droid Sans Fallback",
            "Hiragino Sans GB",
        ];
        let mut sans_family = None;
        for cand in preferred_cjk_sans {
            if has_font_family(db, cand) {
                db.set_sans_serif_family(cand);
                sans_family = Some(cand.to_string());
                break;
            }
        }

        let preferred_mono = [
            "Source Code Pro",
            "JetBrains Mono",
            "Adwaita Mono",
            "Maple Mono NF CN",
            "Liberation Mono",
            "DejaVu Sans Mono",
            "SF Mono",
            "Consolas",
        ];
        let mut mono_family = None;
        for cand in preferred_mono {
            if has_font_family(db, cand) {
                db.set_monospace_family(cand);
                mono_family = Some(cand.to_string());
                break;
            }
        }

        Self {
            font_system,
            swash_cache: SwashCache::new(),
            sans_family,
            mono_family,
        }
    }

    fn make_attrs(&self, style: TextStyle) -> Attrs<'_> {
        let family = if style.mono {
            match self.mono_family.as_deref() {
                Some(name) => Family::Name(name),
                None => Family::Monospace,
            }
        } else {
            match self.sans_family.as_deref() {
                Some(name) => Family::Name(name),
                None => Family::SansSerif,
            }
        };
        let mut attrs = Attrs::new().family(family).weight(style.weight);
        if style.italic {
            attrs = attrs.style(Style::Italic);
        }
        attrs
    }

    fn measure_line(&mut self, text: &str, style: TextStyle) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, style.size);
        }
        let line_h = (style.size * 1.28).max(style.size + 2.0);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(style.size, line_h));
        buffer.set_size(None, Some(line_h * 2.0));
        let attrs = self.make_attrs(style);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let w = buffer.layout_runs().next().map(|r| r.line_w).unwrap_or(0.0);
        (w, line_h)
    }

    fn truncate_to_width(&mut self, text: &str, max_width: f32, style: TextStyle) -> String {
        if text.is_empty() || max_width <= 4.0 {
            return String::new();
        }
        let (w, _) = self.measure_line(text, style);
        if w <= max_width {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let mut cand: String = chars[..mid].iter().collect();
            cand.push('…');
            let (cw, _) = self.measure_line(&cand, style);
            if cw <= max_width {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            "…".to_string()
        } else {
            let mut out: String = chars[..lo].iter().collect();
            out.push('…');
            out
        }
    }

    /// 在 `canvas` 的 `(origin_x, origin_y)` 处按单行光栅化抗锯齿文字，返回实际排版宽度。
    fn draw_line(
        &mut self,
        canvas: &mut RgbImage,
        origin_x: i32,
        origin_y: i32,
        max_width: Option<f32>,
        text: &str,
        style: TextStyle,
        color: [u8; 3],
        alpha: f32,
        align: TextAlign,
    ) -> f32 {
        if text.is_empty() || alpha <= 0.001 {
            return 0.0;
        }
        let fitted = match max_width {
            Some(mw) => self.truncate_to_width(text, mw, style),
            None => text.to_string(),
        };
        if fitted.is_empty() {
            return 0.0;
        }
        let line_h = (style.size * 1.28).max(style.size + 2.0);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(style.size, line_h));
        buffer.set_size(None, Some(line_h * 2.0));
        let attrs = self.make_attrs(style);
        buffer.set_text(&fitted, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let line_w = buffer.layout_runs().next().map(|r| r.line_w).unwrap_or(0.0);

        let x_shift = match align {
            TextAlign::Left => 0,
            TextAlign::Center => -(line_w * 0.5).round() as i32,
            TextAlign::Right => -line_w.round() as i32,
        };

        let draw_x = origin_x + x_shift;
        let cw = canvas.width() as i32;
        let ch = canvas.height() as i32;
        let opacity = alpha.clamp(0.0, 1.0);
        let base_color = Color::rgb(color[0], color[1], color[2]);

        buffer.draw(
            &mut self.font_system,
            &mut self.swash_cache,
            base_color,
            |px_x, px_y, w, h, c| {
                let a_byte = c.a();
                if a_byte == 0 {
                    return;
                }
                let a = (a_byte as f32 / 255.0) * opacity;
                let src = [c.r(), c.g(), c.b()];
                for dy in 0..h as i32 {
                    let y = origin_y + px_y + dy;
                    if y < 0 || y >= ch {
                        continue;
                    }
                    for dx in 0..w as i32 {
                        let x = draw_x + px_x + dx;
                        if x < 0 || x >= cw {
                            continue;
                        }
                        blend_pixel(canvas, x as u32, y as u32, src, a);
                    }
                }
            },
        );
        line_w
    }
}

fn has_font_family(db: &cosmic_text::fontdb::Database, family_name: &str) -> bool {
    db.faces().any(|face| {
        face.families
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(family_name))
    })
}

#[derive(Debug, Clone, Copy)]
struct TextStyle {
    size: f32,
    weight: Weight,
    italic: bool,
    mono: bool,
}

impl TextStyle {
    fn sans(size: f32, weight: Weight) -> Self {
        Self {
            size,
            weight,
            italic: false,
            mono: false,
        }
    }

    fn italic_sans(size: f32) -> Self {
        Self {
            size,
            weight: Weight::NORMAL,
            italic: true,
            mono: false,
        }
    }

    fn mono(size: f32, weight: Weight) -> Self {
        Self {
            size,
            weight,
            italic: false,
            mono: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TextAlign {
    Left,
    Center,
    Right,
}

// ============================================================================
// 基础图形光栅原语（全抗锯齿 / Alpha 混合）
// ============================================================================

#[inline]
fn blend_pixel(canvas: &mut RgbImage, x: u32, y: u32, src: [u8; 3], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let dst = canvas.get_pixel_mut(x, y);
    if a >= 0.999 {
        *dst = Rgb(src);
        return;
    }
    let inv = 1.0 - a;
    dst.0[0] = (src[0] as f32 * a + dst.0[0] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst.0[1] = (src[1] as f32 * a + dst.0[1] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    dst.0[2] = (src[2] as f32 * a + dst.0[2] as f32 * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
}

fn fill_rect(canvas: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, color: [u8; 3], alpha: f32) {
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(cw);
    let y1 = (y + h).min(ch);
    for py in y0..y1 {
        for px in x0..x1 {
            blend_pixel(canvas, px as u32, py as u32, color, alpha);
        }
    }
}

fn stroke_rect_1px(
    canvas: &mut RgbImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: [u8; 3],
    alpha: f32,
) {
    if w <= 1 || h <= 1 {
        return;
    }
    fill_rect(canvas, x, y, w, 1, color, alpha);
    fill_rect(canvas, x, y + h - 1, w, 1, color, alpha);
    fill_rect(canvas, x, y + 1, 1, h - 2, color, alpha);
    fill_rect(canvas, x + w - 1, y + 1, 1, h - 2, color, alpha);
}

/// 抗锯齿圆角矩形（用于国家保护等级 / 个人新种胶囊徽标）。
fn fill_rounded_rect(
    canvas: &mut RgbImage,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: [u8; 3],
    alpha: f32,
) {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let x0 = (x.floor() as i32 - 1).max(0);
    let y0 = (y.floor() as i32 - 1).max(0);
    let x1 = ((x + w).ceil() as i32 + 1).min(cw);
    let y1 = ((y + h).ceil() as i32 + 1).min(ch);

    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let half_w = w * 0.5 - r;
    let half_h = h * 0.5 - r;

    for py in y0..y1 {
        for px in x0..x1 {
            let dx = (px as f32 + 0.5 - cx).abs() - half_w;
            let dy = (py as f32 + 0.5 - cy).abs() - half_h;
            let outside = dx.max(0.0).hypot(dy.max(0.0));
            let inside = dx.max(dy).min(0.0);
            let dist = outside + inside - r;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.001 {
                blend_pixel(canvas, px as u32, py as u32, color, alpha * cov);
            }
        }
    }
}

/// 抗锯齿圆点（用于极简 Pitta 几何标识）。
fn fill_circle(canvas: &mut RgbImage, cx: f32, cy: f32, r: f32, color: [u8; 3], alpha: f32) {
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let x0 = ((cx - r - 1.0).floor() as i32).max(0);
    let y0 = ((cy - r - 1.0).floor() as i32).max(0);
    let x1 = ((cx + r + 1.0).ceil() as i32).min(cw);
    let y1 = ((cy + r + 1.0).ceil() as i32).min(ch);
    for py in y0..y1 {
        for px in x0..x1 {
            let d = (px as f32 + 0.5 - cx).hypot(py as f32 + 0.5 - cy) - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.001 {
                blend_pixel(canvas, px as u32, py as u32, color, alpha * cov);
            }
        }
    }
}

/// 底部平滑渐变暗幕（供 `角标水印` 模板保证高反差可读性）。
fn fill_bottom_scrim_rect(
    canvas: &mut RgbImage,
    left_x: u32,
    right_x: u32,
    top_y: u32,
    bottom_y: u32,
    max_alpha: f32,
) {
    let h = bottom_y.saturating_sub(top_y).max(1) as f32;
    let cw = canvas.width();
    let ch = canvas.height();
    let x0 = left_x.min(cw);
    let x1 = right_x.min(cw);
    for y in top_y..bottom_y.min(ch) {
        let t = ((y - top_y) as f32 / h).clamp(0.0, 1.0);
        // 平滑二次曲线：顶部无硬边界，底部稳定承托白色文字
        let a = t * t * max_alpha;
        for x in x0..x1 {
            blend_pixel(canvas, x, y, [10, 12, 15], a);
        }
    }
}

/// 将源图像贴入目标画布指定 `(dx, dy)` 位置。
fn blit_rgb(dst: &mut RgbImage, src: &RgbImage, dx: u32, dy: u32) {
    let dw = dst.width();
    let dh = dst.height();
    let copy_w = src.width().min(dw.saturating_sub(dx));
    let copy_h = src.height().min(dh.saturating_sub(dy));
    for y in 0..copy_h {
        for x in 0..copy_w {
            *dst.get_pixel_mut(dx + x, dy + y) = *src.get_pixel(x, y);
        }
    }
}

/// 按 Cover 方式居中裁切并缩放至精确 `(target_w, target_h)`（绝不拉伸变形）。
pub fn resize_cover(src: &RgbImage, target_w: u32, target_h: u32) -> RgbImage {
    let target_w = target_w.max(1);
    let target_h = target_h.max(1);
    let (sw, sh) = src.dimensions();
    if sw == 0 || sh == 0 {
        return RgbImage::from_pixel(target_w, target_h, Rgb([28, 28, 30]));
    }
    if sw == target_w && sh == target_h {
        return src.clone();
    }

    let src_aspect = sw as f64 / sh as f64;
    let dst_aspect = target_w as f64 / target_h as f64;
    let (crop_x, crop_y, crop_w, crop_h) = if src_aspect > dst_aspect {
        let cw = ((sh as f64 * dst_aspect).round() as u32).clamp(1, sw);
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        let ch = ((sw as f64 / dst_aspect).round() as u32).clamp(1, sh);
        (0, (sh - ch) / 2, sw, ch)
    };

    let cropped = image::imageops::crop_imm(src, crop_x, crop_y, crop_w, crop_h).to_image();
    image::imageops::resize(
        &cropped,
        target_w,
        target_h,
        image::imageops::FilterType::Triangle,
    )
}

/// 绘制极简克制的 **Pitta** 构筑主义宝石标识 + 字标（返回总占用宽度）。
fn draw_pitta_brand(
    engine: &mut TextEngine,
    canvas: &mut RgbImage,
    right_x: i32,
    center_y: f32,
    font_size: f32,
    dark_bg: bool,
) -> f32 {
    let style = TextStyle::sans(font_size, Weight::SEMIBOLD);
    let text_color = if dark_bg {
        [176, 184, 180]
    } else {
        [96, 108, 100]
    };
    let (tw, lh) = engine.measure_line("Pitta", style);
    let ty = (center_y - lh * 0.5).round() as i32;
    engine.draw_line(
        canvas,
        right_x,
        ty,
        None,
        "Pitta",
        style,
        text_color,
        0.9,
        TextAlign::Right,
    );

    // 紧贴字标左侧的三色极简八色鸫几何圆点（林苔绿 + 翠羽蓝 + 暖朱砂）
    let r = (font_size * 0.24).clamp(2.2, 6.0);
    let gap = (font_size * 0.36).max(4.0);
    let icon_cx = right_x as f32 - tw - gap - r;
    fill_circle(canvas, icon_cx, center_y, r * 1.15, [78, 122, 91], 0.92);
    fill_circle(
        canvas,
        icon_cx - r * 1.65,
        center_y,
        r * 0.78,
        [52, 138, 158],
        0.85,
    );
    fill_circle(
        canvas,
        icon_cx + r * 0.55,
        center_y + r * 0.55,
        r * 0.45,
        [206, 94, 72],
        0.92,
    );
    tw + gap + r * 3.8
}

/// 绘制单个圆角胶囊徽标（保护等级或个人新种），返回占用宽度。
fn draw_pill_badge(
    engine: &mut TextEngine,
    canvas: &mut RgbImage,
    x: i32,
    center_y: f32,
    label: &str,
    font_size: f32,
    bg_color: [u8; 3],
    fg_color: [u8; 3],
) -> f32 {
    let style = TextStyle::sans(font_size, Weight::SEMIBOLD);
    let (tw, lh) = engine.measure_line(label, style);
    let pad_x = (font_size * 0.52).max(5.0);
    let pill_h = (font_size * 1.48).max(16.0);
    let pill_w = tw + pad_x * 2.0;
    let top_y = center_y - pill_h * 0.5;
    fill_rounded_rect(
        canvas,
        x as f32,
        top_y,
        pill_w,
        pill_h,
        (pill_h * 0.28).max(3.0),
        bg_color,
        0.95,
    );
    let text_y = (center_y - lh * 0.5 + font_size * 0.03).round() as i32;
    engine.draw_line(
        canvas,
        (x as f32 + pad_x).round() as i32,
        text_y,
        None,
        label,
        style,
        fg_color,
        1.0,
        TextAlign::Left,
    );
    pill_w
}

fn protection_badge_colors(level: Option<ProtectionLevel>) -> ([u8; 3], [u8; 3]) {
    match level {
        Some(ProtectionLevel::Class1) => ([198, 56, 52], [255, 255, 255]),
        Some(ProtectionLevel::Class2) => ([198, 108, 30], [255, 255, 255]),
        Some(ProtectionLevel::SanYou) => ([54, 120, 124], [255, 255, 255]),
        None => ([178, 78, 58], [255, 255, 255]),
    }
}
/// 纯内存渲染 EXIF 边框水印成片（供实时预览与高分辨率导出共用）。
pub fn render_watermark_from_image(
    source_img: &RgbImage,
    meta: &StudioPhotoMeta,
    options: &WatermarkOptions,
) -> RgbImage {
    let working = fit_long_edge_rgb(source_img, options.long_edge);
    let mut engine = TextEngine::global().lock();
    match options.template {
        WatermarkTemplate::ClassicBottom => {
            render_classic_bottom(&mut engine, &working, meta, options)
        }
        WatermarkTemplate::MinimalPolaroid => {
            render_minimal_polaroid(&mut engine, &working, meta, options)
        }
        WatermarkTemplate::DarkroomGallery => {
            render_darkroom_gallery(&mut engine, &working, meta, options)
        }
        WatermarkTemplate::CornerWatermark => {
            render_corner_watermark(&mut engine, &working, meta, options)
        }
    }
}
fn fit_long_edge_rgb(img: &RgbImage, long_edge: Option<u32>) -> Cow<'_, RgbImage> {
    let Some(max_side) = long_edge.filter(|&v| v > 0) else {
        return Cow::Borrowed(img);
    };
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long <= max_side {
        return Cow::Borrowed(img);
    }
    let scale = max_side as f32 / long as f32;
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    Cow::Owned(image::imageops::resize(
        img,
        nw,
        nh,
        image::imageops::FilterType::Triangle,
    ))
}

fn is_unrecognized_species_label(s: &str) -> bool {
    matches!(s.trim(), "" | "<未识别>" | "未识别")
}

/// 展开声明式模板的 `footerTemplate` 占位符。
///
/// 支持 `{species}` / `{latin}` / `{camera}` / `{lens}` / `{exif}` / `{focal_length}` /
/// `{f_number}` / `{exposure_time}` / `{iso}` / `{date}` / `{location}` / `{credit}` / `{protection}`
/// （同时兼容双大括号 `{{...}}`）。
pub fn render_footer_template(
    template: &str,
    meta: &StudioPhotoMeta,
    opts: &WatermarkOptions,
) -> Option<String> {
    let tpl = template.trim();
    if tpl.is_empty() {
        return None;
    }
    let species = opts
        .show_species
        .then(|| {
            meta.species_cn
                .as_deref()
                .map(str::trim)
                .filter(|s| !is_unrecognized_species_label(s))
        })
        .flatten()
        .unwrap_or("");
    let latin = opts
        .show_latin
        .then(|| {
            meta.species_latin
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten()
        .unwrap_or("");
    let camera = opts
        .show_camera_lens
        .then(|| format_camera_display(meta.camera_make.as_deref(), meta.camera_model.as_deref()))
        .flatten()
        .unwrap_or_default();
    let lens = opts
        .show_camera_lens
        .then(|| {
            meta.lens
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten()
        .unwrap_or("");
    let exif = opts
        .show_exif_params
        .then(|| {
            format_exposure_line(
                meta.focal_length.as_deref(),
                meta.f_number.as_deref(),
                meta.exposure_time.as_deref(),
                meta.iso,
            )
        })
        .flatten()
        .unwrap_or_default();
    let focal_length = opts
        .show_exif_params
        .then(|| meta.focal_length.as_deref().map(str::trim).unwrap_or(""))
        .unwrap_or("");
    let f_number = opts
        .show_exif_params
        .then(|| meta.f_number.as_deref().map(str::trim).unwrap_or(""))
        .unwrap_or("");
    let exposure_time = opts
        .show_exif_params
        .then(|| meta.exposure_time.as_deref().map(str::trim).unwrap_or(""))
        .unwrap_or("");
    let iso = opts
        .show_exif_params
        .then(|| meta.iso.filter(|&v| v > 0).map(|v| format!("ISO {v}")))
        .flatten()
        .unwrap_or_default();
    let date = opts
        .show_date_location
        .then(|| format_date_display(meta.date_taken.as_deref()))
        .flatten()
        .unwrap_or_default();
    let location = opts
        .show_date_location
        .then(|| {
            let custom = opts.custom_location.trim();
            if !custom.is_empty() {
                Some(custom)
            } else {
                meta.location
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            }
        })
        .flatten()
        .unwrap_or("");
    let credit = opts.custom_credit.trim();
    let protection = opts
        .show_protection
        .then(|| format_protection_badge_text(meta.protection_level, meta.iucn_code.as_deref()))
        .flatten()
        .unwrap_or_default();

    let mut rendered = tpl.to_string();
    let replacements: [(&str, &str); 17] = [
        ("species_cn", species),
        ("species", species),
        ("species_latin", latin),
        ("latin", latin),
        ("camera", camera.as_str()),
        ("lens", lens),
        ("exif", exif.as_str()),
        ("focal_length", focal_length),
        ("f_number", f_number),
        ("aperture", f_number),
        ("exposure_time", exposure_time),
        ("shutter", exposure_time),
        ("iso", iso.as_str()),
        ("date", date.as_str()),
        ("location", location),
        ("credit", credit),
        ("signature", credit),
    ];
    for (key, val) in replacements {
        let double_tok = format!("{{{{{key}}}}}");
        let single_tok = format!("{{{key}}}");
        rendered = rendered.replace(&double_tok, val).replace(&single_tok, val);
    }
    rendered = rendered
        .replace("{{protection}}", protection.as_str())
        .replace("{protection}", protection.as_str());

    // 折叠多余空格（保留双空格/三空格分隔风格时不把正常分隔吞成单字粘连，仅清理头尾与空分隔符）
    let cleaned = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned
        .trim_matches(|c: char| matches!(c, '|' | '/' | '-' | '—'))
        .trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

struct PreparedText<'a> {
    species: Option<String>,
    latin: Option<String>,
    prot_badge: Option<(String, Option<ProtectionLevel>)>,
    show_lifer: bool,
    camera: Option<String>,
    lens: Option<String>,
    exif_line: Option<String>,
    date_loc: Option<String>,
    footer_line: Option<String>,
    show_brand: bool,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn prepare_watermark_text<'a>(
    meta: &'a StudioPhotoMeta,
    opts: &'a WatermarkOptions,
) -> PreparedText<'a> {
    let species = opts
        .show_species
        .then(|| meta.species_cn.clone())
        .flatten()
        .filter(|s| !is_unrecognized_species_label(s));
    let latin = opts
        .show_latin
        .then(|| meta.species_latin.clone())
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let prot_badge = opts
        .show_protection
        .then(|| {
            format_protection_badge_text(meta.protection_level, meta.iucn_code.as_deref())
                .map(|txt| (txt, meta.protection_level))
        })
        .flatten();
    let show_lifer = opts.show_lifer && meta.is_lifer;
    let camera = opts
        .show_camera_lens
        .then(|| format_camera_display(meta.camera_make.as_deref(), meta.camera_model.as_deref()))
        .flatten();
    let lens = opts
        .show_camera_lens
        .then(|| meta.lens.clone())
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let exif_line = opts
        .show_exif_params
        .then(|| {
            format_exposure_line(
                meta.focal_length.as_deref(),
                meta.f_number.as_deref(),
                meta.exposure_time.as_deref(),
                meta.iso,
            )
        })
        .flatten();
    let date_loc = opts
        .show_date_location
        .then(|| {
            format_date_location_line(
                meta.date_taken.as_deref(),
                meta.location.as_deref(),
                &opts.custom_location,
                &opts.custom_credit,
            )
        })
        .flatten();
    let footer_line = opts
        .footer_template
        .as_deref()
        .and_then(|tpl| render_footer_template(tpl, meta, opts));
    PreparedText {
        species,
        latin,
        prot_badge,
        show_lifer,
        camera,
        lens,
        exif_line,
        date_loc,
        footer_line,
        show_brand: opts.show_brand_mark,
        _marker: std::marker::PhantomData,
    }
}

/// 模板 1：经典底栏（纯白底栏，左物种 + 保护徽标 + 学名/时间地点，右机身 + 镜头 + 曝光参数 + Pitta 标）。
fn render_classic_bottom(
    engine: &mut TextEngine,
    photo: &RgbImage,
    meta: &StudioPhotoMeta,
    opts: &WatermarkOptions,
) -> RgbImage {
    let (pw, ph) = photo.dimensions();
    let short_edge = pw.min(ph) as f32;
    let side = opts.border_px.map(|b| b.min(400)).unwrap_or(0);
    let footer_h = (short_edge * 0.145).round().clamp(88.0, 420.0) as u32;
    let cw = pw + side * 2;
    let ch = ph + side + footer_h;
    let mut canvas = RgbImage::from_pixel(cw, ch, Rgb([255, 255, 255]));
    blit_rgb(&mut canvas, photo, side, side);

    if side > 0 {
        stroke_rect_1px(
            &mut canvas,
            side as i32 - 1,
            side as i32 - 1,
            pw as i32 + 2,
            ph as i32 + 2,
            [232, 232, 230],
            1.0,
        );
    } else {
        // 照片与底栏间 1px 极细暖灰分隔线
        fill_rect(
            &mut canvas,
            0,
            ph as i32,
            cw as i32,
            1,
            [232, 232, 230],
            1.0,
        );
    }

    let info = prepare_watermark_text(meta, opts);
    let pad_x = if side > 0 {
        side.max(16) as i32
    } else {
        ((pw as f32) * 0.036).round().clamp(20.0, 120.0) as i32
    };
    let mid_y = (side + ph) as f32 + footer_h as f32 * 0.5;
    let title_sz = (footer_h as f32 * 0.255).clamp(15.0, 72.0);
    let sub_sz = (footer_h as f32 * 0.145).clamp(11.0, 40.0);
    let badge_sz = (footer_h as f32 * 0.125).clamp(10.0, 32.0);
    let ink = [26, 28, 30];
    let muted = [112, 116, 122];

    let max_left_w = (cw as f32 * 0.50 - pad_x as f32).max(80.0);
    let max_right_w = (cw as f32 * 0.44 - pad_x as f32).max(80.0);

    // ── 左侧：物种名 + 保护/新种胶囊 + 斜体学名 + 日期地点/自定义注脚 ──
    let top_row_y = (mid_y - footer_h as f32 * 0.24).round() as i32;
    let mid_row_y = (mid_y + footer_h as f32 * 0.04).round() as i32;
    let bot_row_y = (mid_y + footer_h as f32 * 0.24).round() as i32;

    let mut cursor_x = pad_x;
    if let Some(ref sp) = info.species {
        let style = TextStyle::sans(title_sz, Weight::BOLD);
        let used = engine.draw_line(
            &mut canvas,
            cursor_x,
            top_row_y,
            Some(max_left_w * 0.72),
            sp,
            style,
            ink,
            1.0,
            TextAlign::Left,
        );
        cursor_x += used.ceil() as i32 + (title_sz * 0.35).round() as i32;
    }
    let badge_cy = top_row_y as f32 + title_sz * 0.64;
    if let Some((ref btxt, lv)) = info.prot_badge {
        let (bg, fg) = protection_badge_colors(lv);
        let bw = draw_pill_badge(
            engine,
            &mut canvas,
            cursor_x,
            badge_cy,
            btxt,
            badge_sz,
            bg,
            fg,
        );
        cursor_x += bw.ceil() as i32 + (badge_sz * 0.45).round() as i32;
    }
    if info.show_lifer {
        let _ = draw_pill_badge(
            engine,
            &mut canvas,
            cursor_x,
            badge_cy,
            "个人新种",
            badge_sz,
            [204, 146, 36],
            [255, 255, 255],
        );
    }

    if let Some(ref latin) = info.latin {
        engine.draw_line(
            &mut canvas,
            pad_x,
            mid_row_y,
            Some(max_left_w),
            latin,
            TextStyle::italic_sans(sub_sz),
            muted,
            0.95,
            TextAlign::Left,
        );
    }
    if let Some(dl) = info.footer_line.as_ref().or(info.date_loc.as_ref()) {
        let y = if info.latin.is_some() {
            bot_row_y
        } else {
            mid_row_y + (sub_sz * 0.35) as i32
        };
        engine.draw_line(
            &mut canvas,
            pad_x,
            y,
            Some(max_left_w),
            dl,
            TextStyle::sans(sub_sz * 0.92, Weight::NORMAL),
            muted,
            0.9,
            TextAlign::Left,
        );
    }

    // ── 右侧：机身 + 镜头 + 曝光四参数 + 可选 Pitta 标识 ──
    let right_edge = cw as i32 - pad_x;
    let right_text_edge = if info.show_brand {
        let brand_w = draw_pitta_brand(
            engine,
            &mut canvas,
            right_edge,
            mid_y,
            (sub_sz * 1.05).clamp(11.0, 34.0),
            false,
        );
        let div_x = right_edge - brand_w.ceil() as i32 - (sub_sz * 0.9).round() as i32;
        let div_h = (footer_h as f32 * 0.44).round() as i32;
        fill_rect(
            &mut canvas,
            div_x,
            (mid_y - div_h as f32 * 0.5).round() as i32,
            1,
            div_h,
            [216, 218, 220],
            1.0,
        );
        div_x - (sub_sz * 0.9).round() as i32
    } else {
        right_edge
    };

    let right_avail = (max_right_w - if info.show_brand { sub_sz * 6.0 } else { 0.0 }).max(80.0);
    let cam_sz = (footer_h as f32 * 0.19).clamp(12.0, 52.0);
    if let Some(ref cam) = info.camera {
        engine.draw_line(
            &mut canvas,
            right_text_edge,
            top_row_y + (title_sz * 0.10) as i32,
            Some(right_avail),
            cam,
            TextStyle::sans(cam_sz, Weight::BOLD),
            ink,
            1.0,
            TextAlign::Right,
        );
    }
    if let Some(ref lens) = info.lens {
        engine.draw_line(
            &mut canvas,
            right_text_edge,
            mid_row_y,
            Some(right_avail),
            lens,
            TextStyle::sans(sub_sz * 0.94, Weight::NORMAL),
            muted,
            0.95,
            TextAlign::Right,
        );
    }
    if let Some(ref exif) = info.exif_line {
        let y = if info.lens.is_some() {
            bot_row_y
        } else {
            mid_row_y + (sub_sz * 0.35) as i32
        };
        engine.draw_line(
            &mut canvas,
            right_text_edge,
            y,
            Some(right_avail),
            exif,
            TextStyle::mono(sub_sz * 0.92, Weight::MEDIUM),
            [64, 68, 74],
            1.0,
            TextAlign::Right,
        );
    }

    canvas
}

/// 模板 2：极简拍立得（四边暖白宣纸留白 + 居中优雅排版）。
fn render_minimal_polaroid(
    engine: &mut TextEngine,
    photo: &RgbImage,
    meta: &StudioPhotoMeta,
    opts: &WatermarkOptions,
) -> RgbImage {
    let (pw, ph) = photo.dimensions();
    let short_edge = pw.min(ph) as f32;
    let side = opts
        .border_px
        .map(|b| b.min(400))
        .unwrap_or_else(|| (short_edge * 0.048).round().clamp(16.0, 140.0) as u32);
    let chin = (short_edge * 0.185).round().clamp(108.0, 480.0) as u32;
    let cw = pw + side * 2;
    let ch = ph + side + chin;

    let mut canvas = RgbImage::from_pixel(cw, ch, Rgb([250, 249, 245]));
    blit_rgb(&mut canvas, photo, side, side);
    if side > 0 {
        stroke_rect_1px(
            &mut canvas,
            side as i32 - 1,
            side as i32 - 1,
            pw as i32 + 2,
            ph as i32 + 2,
            [226, 223, 215],
            1.0,
        );
    }

    let info = prepare_watermark_text(meta, opts);
    let center_x = (cw / 2) as i32;
    let content_w = (pw as f32 * 0.92).max(120.0);
    let chin_top = (side + ph) as f32;

    let title_sz = (chin as f32 * 0.215).clamp(15.0, 68.0);
    let sub_sz = (chin as f32 * 0.122).clamp(11.0, 36.0);
    let badge_sz = (chin as f32 * 0.102).clamp(10.0, 28.0);
    let ink = [32, 34, 36];
    let muted = [118, 120, 122];

    let y1 = (chin_top + chin as f32 * 0.16).round() as i32;
    let y2 = (chin_top + chin as f32 * 0.44).round() as i32;
    let y3 = (chin_top + chin as f32 * 0.64).round() as i32;
    let y4 = (chin_top + chin as f32 * 0.81).round() as i32;

    // 居中标题行：物种名 + 保护/新种徽标
    let mut row_items_w = 0.0f32;
    let gap = (title_sz * 0.34).max(6.0);
    let sp_w = if let Some(ref sp) = info.species {
        let (w, _) = engine.measure_line(sp, TextStyle::sans(title_sz, Weight::BOLD));
        let capped = w.min(content_w * 0.72);
        row_items_w += capped;
        capped
    } else {
        0.0
    };
    let prot_w = if let Some((ref txt, _)) = info.prot_badge {
        let (w, _) = engine.measure_line(txt, TextStyle::sans(badge_sz, Weight::SEMIBOLD));
        let pw_pill = w + (badge_sz * 0.52).max(5.0) * 2.0;
        if row_items_w > 0.0 {
            row_items_w += gap;
        }
        row_items_w += pw_pill;
        pw_pill
    } else {
        0.0
    };
    let lifer_w = if info.show_lifer {
        let (w, _) = engine.measure_line("个人新种", TextStyle::sans(badge_sz, Weight::SEMIBOLD));
        let lw_pill = w + (badge_sz * 0.52).max(5.0) * 2.0;
        if row_items_w > 0.0 {
            row_items_w += gap;
        }
        row_items_w += lw_pill;
        lw_pill
    } else {
        0.0
    };

    let mut cur_x = (center_x as f32 - row_items_w * 0.5).round() as i32;
    let badge_cy = y1 as f32 + title_sz * 0.62;
    if let Some(ref sp) = info.species {
        engine.draw_line(
            &mut canvas,
            cur_x,
            y1,
            Some(sp_w + 2.0),
            sp,
            TextStyle::sans(title_sz, Weight::BOLD),
            ink,
            1.0,
            TextAlign::Left,
        );
        cur_x += sp_w.ceil() as i32 + gap.round() as i32;
    }
    if let Some((ref btxt, lv)) = info.prot_badge {
        let (bg, fg) = protection_badge_colors(lv);
        let _ = draw_pill_badge(engine, &mut canvas, cur_x, badge_cy, btxt, badge_sz, bg, fg);
        cur_x += prot_w.ceil() as i32 + gap.round() as i32;
    }
    if info.show_lifer && lifer_w > 0.0 {
        let _ = draw_pill_badge(
            engine,
            &mut canvas,
            cur_x,
            badge_cy,
            "个人新种",
            badge_sz,
            [204, 146, 36],
            [255, 255, 255],
        );
    }

    // 第 2 行：斜体拉丁学名
    if let Some(ref latin) = info.latin {
        engine.draw_line(
            &mut canvas,
            center_x,
            y2,
            Some(content_w),
            latin,
            TextStyle::italic_sans(sub_sz),
            muted,
            0.95,
            TextAlign::Center,
        );
    }

    // 第 3 行：机身 + 镜头 + 曝光四参数（空格分隔，零 `·`）
    let mut gear_parts = Vec::new();
    if let Some(ref cam) = info.camera {
        gear_parts.push(cam.clone());
    }
    if let Some(ref lens) = info.lens {
        gear_parts.push(lens.clone());
    }
    if let Some(ref exif) = info.exif_line {
        gear_parts.push(exif.clone());
    }
    if !gear_parts.is_empty() {
        let gear_line = gear_parts.join("   |   ");
        engine.draw_line(
            &mut canvas,
            center_x,
            y3,
            Some(content_w),
            &gear_line,
            TextStyle::mono(sub_sz * 0.88, Weight::NORMAL),
            [76, 80, 84],
            0.95,
            TextAlign::Center,
        );
    }

    // 第 4 行：日期地点/自定义注脚 + 可选 Pitta 标识
    if let Some(dl) = info.footer_line.as_ref().or(info.date_loc.as_ref()) {
        engine.draw_line(
            &mut canvas,
            center_x,
            y4,
            Some(content_w * 0.72),
            dl,
            TextStyle::sans(sub_sz * 0.85, Weight::NORMAL),
            muted,
            0.85,
            TextAlign::Center,
        );
    }
    if info.show_brand {
        let brand_right_x = if side > 0 {
            (side + pw) as i32
        } else {
            cw as i32 - 16
        };
        let _ = draw_pitta_brand(
            engine,
            &mut canvas,
            brand_right_x,
            y4 as f32 + sub_sz * 0.55,
            (sub_sz * 0.88).clamp(10.0, 26.0),
            false,
        );
    }

    canvas
}

/// 模板 3：暗房画廊（深岩炭黑展陈画框 + 极细银灰发丝框 + 典藏铭牌）。
fn render_darkroom_gallery(
    engine: &mut TextEngine,
    photo: &RgbImage,
    meta: &StudioPhotoMeta,
    opts: &WatermarkOptions,
) -> RgbImage {
    let (pw, ph) = photo.dimensions();
    let short_edge = pw.min(ph) as f32;
    let side = opts
        .border_px
        .map(|b| b.min(400))
        .unwrap_or_else(|| (short_edge * 0.052).round().clamp(18.0, 148.0) as u32);
    let footer = (short_edge * 0.165).round().clamp(96.0, 440.0) as u32;
    let cw = pw + side * 2;
    let ch = ph + side + footer;

    let mut canvas = RgbImage::from_pixel(cw, ch, Rgb([20, 21, 23]));
    blit_rgb(&mut canvas, photo, side, side);
    if side > 0 {
        stroke_rect_1px(
            &mut canvas,
            side as i32 - 1,
            side as i32 - 1,
            pw as i32 + 2,
            ph as i32 + 2,
            [54, 58, 64],
            1.0,
        );
    }

    let info = prepare_watermark_text(meta, opts);
    let left_x = side.max(16) as i32;
    let right_x = if side > 0 {
        (side + pw) as i32
    } else {
        cw as i32 - 16
    };
    let band_top = (side + ph) as f32;
    let mid_y = band_top + footer as f32 * 0.52;

    let title_sz = (footer as f32 * 0.23).clamp(15.0, 68.0);
    let sub_sz = (footer as f32 * 0.132).clamp(11.0, 36.0);
    let badge_sz = (footer as f32 * 0.112).clamp(10.0, 28.0);
    let fg = [242, 243, 245];
    let muted = [156, 162, 170];

    let max_left_w = (pw as f32 * 0.52).max(90.0);
    let max_right_w = (pw as f32 * 0.44).max(90.0);

    let top_y = (band_top + footer as f32 * 0.20).round() as i32;
    let mid_row_y = (band_top + footer as f32 * 0.50).round() as i32;
    let bot_row_y = (band_top + footer as f32 * 0.70).round() as i32;

    // 左侧铭牌
    let mut cursor_x = left_x;
    if let Some(ref sp) = info.species {
        let used = engine.draw_line(
            &mut canvas,
            cursor_x,
            top_y,
            Some(max_left_w * 0.72),
            sp,
            TextStyle::sans(title_sz, Weight::BOLD),
            fg,
            1.0,
            TextAlign::Left,
        );
        cursor_x += used.ceil() as i32 + (title_sz * 0.34).round() as i32;
    }
    let badge_cy = top_y as f32 + title_sz * 0.62;
    if let Some((ref btxt, lv)) = info.prot_badge {
        let (bg, bfg) = protection_badge_colors(lv);
        let bw = draw_pill_badge(
            engine,
            &mut canvas,
            cursor_x,
            badge_cy,
            btxt,
            badge_sz,
            bg,
            bfg,
        );
        cursor_x += bw.ceil() as i32 + (badge_sz * 0.45).round() as i32;
    }
    if info.show_lifer {
        let _ = draw_pill_badge(
            engine,
            &mut canvas,
            cursor_x,
            badge_cy,
            "个人新种",
            badge_sz,
            [216, 158, 42],
            [20, 21, 23],
        );
    }
    if let Some(ref latin) = info.latin {
        engine.draw_line(
            &mut canvas,
            left_x,
            mid_row_y,
            Some(max_left_w),
            latin,
            TextStyle::italic_sans(sub_sz),
            muted,
            0.95,
            TextAlign::Left,
        );
    }
    if let Some(dl) = info.footer_line.as_ref().or(info.date_loc.as_ref()) {
        let y = if info.latin.is_some() {
            bot_row_y
        } else {
            mid_row_y + (sub_sz * 0.3) as i32
        };
        engine.draw_line(
            &mut canvas,
            left_x,
            y,
            Some(max_left_w),
            dl,
            TextStyle::sans(sub_sz * 0.90, Weight::NORMAL),
            [132, 138, 146],
            0.95,
            TextAlign::Left,
        );
    }

    // 右侧光学铭牌 + Pitta 暗房角标
    let right_text_edge = if info.show_brand {
        let brand_w = draw_pitta_brand(
            engine,
            &mut canvas,
            right_x,
            mid_y,
            (sub_sz * 1.02).clamp(11.0, 32.0),
            true,
        );
        let div_x = right_x - brand_w.ceil() as i32 - (sub_sz * 0.85).round() as i32;
        let div_h = (footer as f32 * 0.40).round() as i32;
        fill_rect(
            &mut canvas,
            div_x,
            (mid_y - div_h as f32 * 0.5).round() as i32,
            1,
            div_h,
            [62, 66, 74],
            1.0,
        );
        div_x - (sub_sz * 0.85).round() as i32
    } else {
        right_x
    };
    let right_avail = (max_right_w - if info.show_brand { sub_sz * 5.8 } else { 0.0 }).max(80.0);
    let cam_sz = (footer as f32 * 0.175).clamp(12.0, 48.0);
    if let Some(ref cam) = info.camera {
        engine.draw_line(
            &mut canvas,
            right_text_edge,
            top_y + (title_sz * 0.12) as i32,
            Some(right_avail),
            cam,
            TextStyle::sans(cam_sz, Weight::SEMIBOLD),
            fg,
            0.96,
            TextAlign::Right,
        );
    }
    if let Some(ref lens) = info.lens {
        engine.draw_line(
            &mut canvas,
            right_text_edge,
            mid_row_y,
            Some(right_avail),
            lens,
            TextStyle::sans(sub_sz * 0.92, Weight::NORMAL),
            muted,
            0.92,
            TextAlign::Right,
        );
    }
    if let Some(ref exif) = info.exif_line {
        let y = if info.lens.is_some() {
            bot_row_y
        } else {
            mid_row_y + (sub_sz * 0.3) as i32
        };
        engine.draw_line(
            &mut canvas,
            right_text_edge,
            y,
            Some(right_avail),
            exif,
            TextStyle::mono(sub_sz * 0.90, Weight::MEDIUM),
            [202, 208, 214],
            0.95,
            TextAlign::Right,
        );
    }

    canvas
}

/// 模板 4：角标水印（满幅无框，底部平滑渐暗保证任意背景下的清晰度）。
fn render_corner_watermark(
    engine: &mut TextEngine,
    photo: &RgbImage,
    meta: &StudioPhotoMeta,
    opts: &WatermarkOptions,
) -> RgbImage {
    let (pw, ph) = photo.dimensions();
    let side = opts.border_px.map(|b| b.min(400)).unwrap_or(0);
    let mut canvas = if side > 0 {
        let mut framed = RgbImage::from_pixel(pw + side * 2, ph + side * 2, Rgb([20, 21, 23]));
        blit_rgb(&mut framed, photo, side, side);
        framed
    } else {
        photo.clone()
    };
    let short_edge = pw.min(ph) as f32;
    let band_h = (short_edge * 0.18).round().clamp(84.0, 400.0) as u32;
    let scrim_top = ph.saturating_sub((band_h as f32 * 1.45) as u32);
    fill_bottom_scrim_rect(
        &mut canvas,
        side,
        side + pw,
        side + scrim_top,
        side + ph,
        0.68,
    );

    let info = prepare_watermark_text(meta, opts);
    let pad_x = (pw as f32 * 0.032).round().clamp(16.0, 110.0) as i32;
    let pad_b = (band_h as f32 * 0.18).round().clamp(14.0, 64.0) as i32;

    let title_sz = (band_h as f32 * 0.22).clamp(14.0, 60.0);
    let sub_sz = (band_h as f32 * 0.125).clamp(11.0, 34.0);
    let badge_sz = (band_h as f32 * 0.105).clamp(10.0, 26.0);
    let white = [252, 253, 255];
    let soft_white = [214, 218, 224];

    let max_left_w = (pw as f32 * 0.50 - pad_x as f32).max(80.0);
    let max_right_w = (pw as f32 * 0.44 - pad_x as f32).max(80.0);

    let left_x = side as i32 + pad_x;
    let line3_y = (side + ph) as i32 - pad_b - (sub_sz * 1.25).round() as i32;
    let line2_y = line3_y - (sub_sz * 1.38).round() as i32;
    let line1_y = line2_y - (title_sz * 1.32).round() as i32;

    // 左下角：物种名 + 保护/新种标 + 学名 + 日期地点/自定义注脚
    let mut cursor_x = left_x;
    if let Some(ref sp) = info.species {
        let used = engine.draw_line(
            &mut canvas,
            cursor_x,
            line1_y,
            Some(max_left_w * 0.72),
            sp,
            TextStyle::sans(title_sz, Weight::BOLD),
            white,
            0.98,
            TextAlign::Left,
        );
        cursor_x += used.ceil() as i32 + (title_sz * 0.32).round() as i32;
    }
    let badge_cy = line1_y as f32 + title_sz * 0.62;
    if let Some((ref btxt, lv)) = info.prot_badge {
        let (bg, bfg) = protection_badge_colors(lv);
        let bw = draw_pill_badge(
            engine,
            &mut canvas,
            cursor_x,
            badge_cy,
            btxt,
            badge_sz,
            bg,
            bfg,
        );
        cursor_x += bw.ceil() as i32 + (badge_sz * 0.45).round() as i32;
    }
    if info.show_lifer {
        let _ = draw_pill_badge(
            engine,
            &mut canvas,
            cursor_x,
            badge_cy,
            "个人新种",
            badge_sz,
            [216, 158, 42],
            [20, 21, 23],
        );
    }
    if let Some(ref latin) = info.latin {
        engine.draw_line(
            &mut canvas,
            left_x,
            line2_y,
            Some(max_left_w),
            latin,
            TextStyle::italic_sans(sub_sz),
            soft_white,
            0.92,
            TextAlign::Left,
        );
    }
    if let Some(dl) = info.footer_line.as_ref().or(info.date_loc.as_ref()) {
        engine.draw_line(
            &mut canvas,
            left_x,
            line3_y,
            Some(max_left_w),
            dl,
            TextStyle::sans(sub_sz * 0.90, Weight::NORMAL),
            soft_white,
            0.88,
            TextAlign::Left,
        );
    }

    // 右下角：机身 + 镜头 + 曝光四参数 + 可选 Pitta 标
    let right_x = (side + pw) as i32 - pad_x;
    if let Some(ref cam) = info.camera {
        let cam_line = match info.lens.as_deref() {
            Some(l) => format!("{cam}  {l}"),
            None => cam.clone(),
        };
        engine.draw_line(
            &mut canvas,
            right_x,
            line2_y,
            Some(max_right_w),
            &cam_line,
            TextStyle::sans(sub_sz * 0.95, Weight::SEMIBOLD),
            white,
            0.94,
            TextAlign::Right,
        );
    }
    if let Some(ref exif) = info.exif_line {
        engine.draw_line(
            &mut canvas,
            right_x,
            line3_y,
            Some(max_right_w),
            exif,
            TextStyle::mono(sub_sz * 0.90, Weight::MEDIUM),
            soft_white,
            0.92,
            TextAlign::Right,
        );
    }
    if info.show_brand {
        let _ = draw_pitta_brand(
            engine,
            &mut canvas,
            right_x,
            line1_y as f32 + title_sz * 0.62,
            (sub_sz * 0.95).clamp(11.0, 28.0),
            true,
        );
    }

    canvas
}
/// 拼图画布内单个单元格的精确像素矩形（纯数据，便于单测验证无重叠/边距/纵横比）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollageCellRect {
    pub photo_index: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub image_height: u32,
    pub caption_height: u32,
}

/// 拼图整卡几何计算结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollageGeometry {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub pad: u32,
    pub gap: u32,
    pub header_height: u32,
    pub footer_height: u32,
    pub cells: Vec<CollageCellRect>,
}

/// 纯函数计算多图拼图布局几何（确定性、零重叠、自动适配 1–12 张）。
pub fn compute_collage_geometry(photo_count: usize, opts: &CollageOptions) -> CollageGeometry {
    let cw = opts.canvas_width.clamp(480, 7680);
    let pad = ((cw as f32) * 0.036).round().clamp(16.0, 180.0) as u32;
    let gap = ((cw as f32) * opts.gap_ratio.clamp(0.004, 0.06))
        .round()
        .clamp(6.0, 96.0) as u32;

    let has_header =
        !opts.header_title.trim().is_empty() || !opts.header_subtitle.trim().is_empty();
    let header_height = if has_header {
        ((cw as f32) * 0.068).round().clamp(44.0, 220.0) as u32
    } else {
        0
    };
    let footer_height = if opts.show_brand_mark {
        ((cw as f32) * 0.032).round().clamp(24.0, 96.0) as u32
    } else {
        0
    };
    let caption_h = if opts.show_captions {
        ((cw as f32) * 0.036).round().clamp(26.0, 110.0) as u32
    } else {
        0
    };

    let n = photo_count.min(opts.layout.max_photos());
    let inner_w = cw.saturating_sub(pad * 2).max(64);
    let content_top = pad + header_height;

    let mut cells = Vec::with_capacity(n);
    let body_h: u32 = if n == 0 {
        0
    } else {
        match opts.layout {
            CollageLayout::Grid2x2 => {
                let cols = if n == 1 { 1 } else { 2 };
                let rows = n.div_ceil(cols);
                let cell_w = (inner_w.saturating_sub(gap * (cols as u32 - 1))) / cols as u32;
                let img_h = ((cell_w as f32) * 0.72).round().max(32.0) as u32;
                let cell_h = img_h + caption_h;
                for idx in 0..n {
                    let r = (idx / cols) as u32;
                    let c = (idx % cols) as u32;
                    cells.push(CollageCellRect {
                        photo_index: idx,
                        x: pad + c * (cell_w + gap),
                        y: content_top + r * (cell_h + gap),
                        width: cell_w,
                        height: cell_h,
                        image_height: img_h,
                        caption_height: caption_h,
                    });
                }
                rows as u32 * cell_h + (rows as u32).saturating_sub(1) * gap
            }
            CollageLayout::Strip3x1 => {
                let cols = n.clamp(1, 3) as u32;
                let cell_w = (inner_w.saturating_sub(gap * (cols - 1))) / cols;
                let img_h = ((cell_w as f32) * 1.15).round().max(48.0) as u32;
                let cell_h = img_h + caption_h;
                for idx in 0..n {
                    let c = idx as u32;
                    cells.push(CollageCellRect {
                        photo_index: idx,
                        x: pad + c * (cell_w + gap),
                        y: content_top,
                        width: cell_w,
                        height: cell_h,
                        image_height: img_h,
                        caption_height: caption_h,
                    });
                }
                cell_h
            }
            CollageLayout::Feature1Plus2 => {
                if n == 1 {
                    let img_h = ((inner_w as f32) * 0.66).round().max(48.0) as u32;
                    let cell_h = img_h + caption_h;
                    cells.push(CollageCellRect {
                        photo_index: 0,
                        x: pad,
                        y: content_top,
                        width: inner_w,
                        height: cell_h,
                        image_height: img_h,
                        caption_height: caption_h,
                    });
                    cell_h
                } else if n == 2 {
                    let left_w = ((inner_w.saturating_sub(gap) as f32) * 0.58).round() as u32;
                    let right_w = inner_w.saturating_sub(gap + left_w).max(32);
                    let img_h = ((left_w as f32) * 0.78).round().max(48.0) as u32;
                    let cell_h = img_h + caption_h;
                    cells.push(CollageCellRect {
                        photo_index: 0,
                        x: pad,
                        y: content_top,
                        width: left_w,
                        height: cell_h,
                        image_height: img_h,
                        caption_height: caption_h,
                    });
                    cells.push(CollageCellRect {
                        photo_index: 1,
                        x: pad + left_w + gap,
                        y: content_top,
                        width: right_w,
                        height: cell_h,
                        image_height: img_h,
                        caption_height: caption_h,
                    });
                    cell_h
                } else {
                    // 经典 1+2 杂志跨页：左主图占 60% 宽、通高；右侧 2 张上下等高并严格对齐总高
                    let left_w = ((inner_w.saturating_sub(gap) as f32) * 0.60).round() as u32;
                    let right_w = inner_w.saturating_sub(gap + left_w).max(32);
                    let sub_img_h = ((right_w as f32) * 0.68).round().max(32.0) as u32;
                    let sub_h = sub_img_h + caption_h;
                    let total_h = sub_h * 2 + gap;
                    let left_img_h = total_h.saturating_sub(caption_h).max(32);

                    cells.push(CollageCellRect {
                        photo_index: 0,
                        x: pad,
                        y: content_top,
                        width: left_w,
                        height: total_h,
                        image_height: left_img_h,
                        caption_height: caption_h,
                    });
                    cells.push(CollageCellRect {
                        photo_index: 1,
                        x: pad + left_w + gap,
                        y: content_top,
                        width: right_w,
                        height: sub_h,
                        image_height: sub_img_h,
                        caption_height: caption_h,
                    });
                    cells.push(CollageCellRect {
                        photo_index: 2,
                        x: pad + left_w + gap,
                        y: content_top + sub_h + gap,
                        width: right_w,
                        height: sub_h,
                        image_height: sub_img_h,
                        caption_height: caption_h,
                    });
                    total_h
                }
            }
            CollageLayout::MosaicGrid => {
                let cols: usize = match n {
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    4 => 2,
                    5..=6 => 3,
                    7..=9 => 3,
                    _ => 4,
                };
                let rows = n.div_ceil(cols);
                let cell_w = (inner_w.saturating_sub(gap * (cols as u32 - 1))) / cols as u32;
                let img_h = ((cell_w as f32) * 0.75).round().max(32.0) as u32;
                let cell_h = img_h + caption_h;
                for idx in 0..n {
                    let r = (idx / cols) as u32;
                    let c = (idx % cols) as u32;
                    cells.push(CollageCellRect {
                        photo_index: idx,
                        x: pad + c * (cell_w + gap),
                        y: content_top + r * (cell_h + gap),
                        width: cell_w,
                        height: cell_h,
                        image_height: img_h,
                        caption_height: caption_h,
                    });
                }
                rows as u32 * cell_h + (rows as u32).saturating_sub(1) * gap
            }
        }
    };

    let canvas_height = (pad * 2 + header_height + body_h + footer_height).max(200);
    CollageGeometry {
        canvas_width: cw,
        canvas_height,
        pad,
        gap,
        header_height,
        footer_height,
        cells,
    }
}

/// 纯内存渲染观鸟多图拼图 / 图鉴卡片（供实时预览与导出共用）。
pub fn render_collage_from_images(
    items: &[(RgbImage, StudioPhotoMeta)],
    options: &CollageOptions,
) -> Result<RgbImage, StudioError> {
    if items.is_empty() {
        return Err(StudioError::NoPhotos);
    }
    let geom = compute_collage_geometry(items.len(), options);
    let dark = options.theme == CollageTheme::DarkGallery;
    let bg = if dark { [20, 21, 23] } else { [250, 249, 245] };
    let card_bg = if dark { [28, 30, 34] } else { [255, 255, 255] };
    let border_col = if dark { [54, 58, 64] } else { [226, 223, 215] };
    let fg = if dark { [242, 243, 245] } else { [28, 30, 32] };
    let muted = if dark {
        [152, 158, 166]
    } else {
        [112, 116, 120]
    };

    let mut canvas = RgbImage::from_pixel(geom.canvas_width, geom.canvas_height, Rgb(bg));
    let mut engine = TextEngine::global().lock();

    // 1. 可选卡片顶部标题区
    if geom.header_height > 0 {
        let title_sz = (geom.header_height as f32 * 0.42).clamp(16.0, 72.0);
        let sub_sz = (geom.header_height as f32 * 0.22).clamp(11.0, 36.0);
        let title_y = geom.pad as i32 + (geom.header_height as f32 * 0.08).round() as i32;
        let max_w = (geom.canvas_width.saturating_sub(geom.pad * 2)) as f32;
        if !options.header_title.trim().is_empty() {
            engine.draw_line(
                &mut canvas,
                geom.pad as i32,
                title_y,
                Some(max_w * 0.72),
                options.header_title.trim(),
                TextStyle::sans(title_sz, Weight::BOLD),
                fg,
                1.0,
                TextAlign::Left,
            );
        }
        let subtitle = if !options.header_subtitle.trim().is_empty() {
            options.header_subtitle.trim().to_string()
        } else {
            let unique_species: std::collections::BTreeSet<&str> = items
                .iter()
                .take(geom.cells.len())
                .filter_map(|(_, m)| m.species_cn.as_deref())
                .filter(|s| !is_unrecognized_species_label(s))
                .collect();
            if unique_species.is_empty() {
                format!("共 {} 张作品", geom.cells.len())
            } else {
                format!(
                    "共 {} 张  {} 种记录",
                    geom.cells.len(),
                    unique_species.len()
                )
            }
        };
        engine.draw_line(
            &mut canvas,
            (geom.canvas_width - geom.pad) as i32,
            title_y + (title_sz * 0.34).round() as i32,
            Some(max_w * 0.36),
            &subtitle,
            TextStyle::sans(sub_sz, Weight::NORMAL),
            muted,
            0.92,
            TextAlign::Right,
        );
        // 标题底 1px 极细分隔线
        fill_rect(
            &mut canvas,
            geom.pad as i32,
            (geom.pad + geom.header_height).saturating_sub((geom.gap / 2).max(4)) as i32,
            geom.canvas_width.saturating_sub(geom.pad * 2) as i32,
            1,
            border_col,
            0.85,
        );
    }

    // 2. 逐格贴图 + 注脚条 + 保护/新种角标
    for cell in &geom.cells {
        let Some((src_img, meta)) = items.get(cell.photo_index) else {
            continue;
        };
        fill_rect(
            &mut canvas,
            cell.x as i32,
            cell.y as i32,
            cell.width as i32,
            cell.height as i32,
            card_bg,
            1.0,
        );
        let fitted = resize_cover(src_img, cell.width, cell.image_height);
        blit_rgb(&mut canvas, &fitted, cell.x, cell.y);

        // 格子内右上角保护/新种小标
        if options.show_badges {
            let badge_sz = ((cell.width as f32) * 0.024).clamp(10.0, 24.0);
            let margin = (badge_sz * 0.7).round() as i32;
            let mut right_cursor = (cell.x + cell.width) as i32 - margin;
            let cy = cell.y as f32 + margin as f32 + badge_sz * 0.75;

            if let Some(badge_txt) =
                format_protection_badge_text(meta.protection_level, meta.iucn_code.as_deref())
            {
                let (bg_c, fg_c) = protection_badge_colors(meta.protection_level);
                let (tw, _) =
                    engine.measure_line(&badge_txt, TextStyle::sans(badge_sz, Weight::SEMIBOLD));
                let pw = tw + (badge_sz * 0.52).max(5.0) * 2.0;
                right_cursor -= pw.ceil() as i32;
                let _ = draw_pill_badge(
                    &mut engine,
                    &mut canvas,
                    right_cursor,
                    cy,
                    &badge_txt,
                    badge_sz,
                    bg_c,
                    fg_c,
                );
                right_cursor -= (badge_sz * 0.45).round() as i32;
            }
            if meta.is_lifer {
                let (tw, _) =
                    engine.measure_line("新种", TextStyle::sans(badge_sz, Weight::SEMIBOLD));
                let pw = tw + (badge_sz * 0.52).max(5.0) * 2.0;
                right_cursor -= pw.ceil() as i32;
                let _ = draw_pill_badge(
                    &mut engine,
                    &mut canvas,
                    right_cursor,
                    cy,
                    "新种",
                    badge_sz,
                    [204, 146, 36],
                    [255, 255, 255],
                );
            }
        }

        // 格子底部物种与学名注脚条
        if cell.caption_height > 0 {
            let cap_top = cell.y + cell.image_height;
            let pad_in = (cell.caption_height as f32 * 0.28).round().clamp(8.0, 28.0) as i32;
            let sp_sz = (cell.caption_height as f32 * 0.38).clamp(11.0, 34.0);
            let sub_sz = (cell.caption_height as f32 * 0.28).clamp(10.0, 24.0);
            let mid_y = cap_top as f32 + cell.caption_height as f32 * 0.5;
            let avail_w = (cell.width as i32 - pad_in * 2).max(40) as f32;

            let title = meta
                .species_cn
                .as_deref()
                .filter(|s| !is_unrecognized_species_label(s))
                .map(str::to_string)
                .unwrap_or_else(|| {
                    meta.source_path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("未命名")
                        .to_string()
                });

            let sp_y = (mid_y - sp_sz * 0.64).round() as i32;
            let used_w = engine.draw_line(
                &mut canvas,
                cell.x as i32 + pad_in,
                sp_y,
                Some(avail_w * 0.62),
                &title,
                TextStyle::sans(sp_sz, Weight::SEMIBOLD),
                fg,
                1.0,
                TextAlign::Left,
            );

            if options.show_latin
                && let Some(ref latin) = meta.species_latin
            {
                let rem = avail_w - used_w - (sp_sz * 0.55);
                if rem > 48.0 {
                    let lat_y = (mid_y - sub_sz * 0.58).round() as i32;
                    engine.draw_line(
                        &mut canvas,
                        (cell.x + cell.width) as i32 - pad_in,
                        lat_y,
                        Some(rem),
                        latin,
                        TextStyle::italic_sans(sub_sz),
                        muted,
                        0.92,
                        TextAlign::Right,
                    );
                }
            }
        }

        stroke_rect_1px(
            &mut canvas,
            cell.x as i32,
            cell.y as i32,
            cell.width as i32,
            cell.height as i32,
            border_col,
            0.9,
        );
    }

    // 3. 可选底栏 Pitta 品牌标识
    if geom.footer_height > 0 && options.show_brand_mark {
        let foot_cy = (geom.canvas_height - geom.pad) as f32 - geom.footer_height as f32 * 0.36;
        let brand_sz = (geom.footer_height as f32 * 0.44).clamp(11.0, 28.0);
        let _ = draw_pitta_brand(
            &mut engine,
            &mut canvas,
            (geom.canvas_width - geom.pad) as i32,
            foot_cy,
            brand_sz,
            dark,
        );
    }

    Ok(canvas)
}
// ============================================================================
// 编码与安全命名落盘
// ============================================================================

/// 将渲染后的 RGB8 画布编码为 PNG 或 JPEG 字节。
pub fn encode_image(
    img: &RgbImage,
    format: StudioOutputFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, StudioError> {
    let mut buf = Cursor::new(Vec::new());
    match format {
        StudioOutputFormat::Jpeg => {
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut buf,
                jpeg_quality.clamp(1, 100),
            );
            enc.encode(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgb8,
            )?;
        }
        StudioOutputFormat::Png => {
            let enc = image::codecs::png::PngEncoder::new(&mut buf);
            image::ImageEncoder::write_image(
                enc,
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgb8,
            )?;
        }
    }
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_photo(w: u32, h: u32, base_r: u8, base_g: u8, base_b: u8) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let dr = ((x * 40) / w.max(1)) as u8;
            let dg = ((y * 40) / h.max(1)) as u8;
            Rgb([base_r.saturating_add(dr), base_g.saturating_add(dg), base_b])
        })
    }

    fn sample_meta() -> StudioPhotoMeta {
        StudioPhotoMeta {
            source_path: PathBuf::from("/trips/2026-04-12/DSC_0001.jpg"),
            camera_make: Some("NIKON CORPORATION".to_string()),
            camera_model: Some("NIKON Z 8".to_string()),
            lens: Some("NIKKOR Z 600mm f/4 TC VR S".to_string()),
            focal_length: Some("600mm".to_string()),
            f_number: Some("f/4.0".to_string()),
            exposure_time: Some("1/2000".to_string()),
            iso: Some(800),
            species_cn: Some("丹顶鹤".to_string()),
            species_latin: Some("Grus japonensis".to_string()),
            protection_level: Some(ProtectionLevel::Class1),
            iucn_code: Some("VU".to_string()),
            is_lifer: true,
            date_taken: Some("2026:04:12 07:35:18".to_string()),
            location: Some("黑龙江 扎龙湿地".to_string()),
        }
    }

    #[test]
    fn test_metadata_formatting_clean_and_zero_middle_dot() {
        assert_eq!(
            format_camera_display(Some("NIKON CORPORATION"), Some("NIKON Z 8")).as_deref(),
            Some("NIKON Z 8")
        );
        assert_eq!(
            format_camera_display(Some("SONY"), Some("ILCE-1")).as_deref(),
            Some("SONY ILCE-1")
        );
        let exp =
            format_exposure_line(Some("600"), Some("4.0"), Some("1/2000"), Some(800)).unwrap();
        assert_eq!(exp, "600mm   f/4.0   1/2000s   ISO 800");
        assert!(!exp.contains('·'));

        let dl = format_date_location_line(
            Some("2026:04:12 07:35:18"),
            Some("扎龙湿地"),
            "",
            "观鸟手记",
        )
        .unwrap();
        assert_eq!(dl, "2026-04-12   扎龙湿地   观鸟手记");
        assert!(!dl.contains('·'));
    }

    #[test]
    fn test_all_watermark_templates_render_non_blank_png_and_jpeg_with_cjk_glyphs() {
        let photo = sample_photo(800, 533, 45, 70, 55);
        let meta = sample_meta();

        for &tpl in WatermarkTemplate::ALL {
            let opts = WatermarkOptions {
                template: tpl,
                long_edge: Some(800),
                ..WatermarkOptions::default()
            };
            let rendered = render_watermark_from_image(&photo, &meta, &opts);
            assert!(rendered.width() >= 800);
            assert!(rendered.height() >= 533);

            if tpl != WatermarkTemplate::CornerWatermark {
                assert!(rendered.height() > 533, "{tpl:?} 应包含底栏/画框高度");
                let footer_y0 = rendered.height() - 80;
                let bg_pixel = *rendered.get_pixel(2, rendered.height() - 2);
                let mut ink_pixels = 0usize;
                for y in footer_y0..rendered.height() {
                    for x in 0..rendered.width() {
                        let p = *rendered.get_pixel(x, y);
                        let diff = (p.0[0] as i32 - bg_pixel.0[0] as i32).abs()
                            + (p.0[1] as i32 - bg_pixel.0[1] as i32).abs()
                            + (p.0[2] as i32 - bg_pixel.0[2] as i32).abs();
                        if diff > 30 {
                            ink_pixels += 1;
                        }
                    }
                }
                assert!(
                    ink_pixels > 200,
                    "模板 {tpl:?} 底栏应光栅化出可见 CJK 与 EXIF 像素，实际仅 {ink_pixels}"
                );
            }

            let png_bytes = encode_image(&rendered, StudioOutputFormat::Png, 95).unwrap();
            let decoded_png = image::load_from_memory(&png_bytes).unwrap();
            assert_eq!(decoded_png.width(), rendered.width());

            let jpg_bytes = encode_image(&rendered, StudioOutputFormat::Jpeg, 92).unwrap();
            let decoded_jpg = image::load_from_memory(&jpg_bytes).unwrap();
            assert_eq!(decoded_jpg.height(), rendered.height());
        }
    }

    #[test]
    fn test_collage_layout_geometry_non_overlapping_and_within_canvas() {
        for &(layout, count, expected_cells) in &[
            (CollageLayout::Grid2x2, 4, 4),
            (CollageLayout::Grid2x2, 6, 4),
            (CollageLayout::Strip3x1, 3, 3),
            (CollageLayout::Feature1Plus2, 3, 3),
            (CollageLayout::MosaicGrid, 6, 6),
            (CollageLayout::MosaicGrid, 9, 9),
        ] {
            let opts = CollageOptions {
                layout,
                canvas_width: 1200,
                ..CollageOptions::default()
            };
            let geom = compute_collage_geometry(count, &opts);
            assert_eq!(geom.cells.len(), expected_cells, "布局 {layout:?}");
            for (i, a) in geom.cells.iter().enumerate() {
                assert!(a.width > 0 && a.height > 0 && a.image_height > 0);
                assert!(a.x + a.width <= geom.canvas_width);
                assert!(a.y + a.height <= geom.canvas_height);
                for b in &geom.cells[i + 1..] {
                    let sep_x = a.x + a.width <= b.x || b.x + b.width <= a.x;
                    let sep_y = a.y + a.height <= b.y || b.y + b.height <= a.y;
                    assert!(sep_x || sep_y, "布局 {layout:?} 出现重叠单元格");
                }
            }
            if layout == CollageLayout::Feature1Plus2 && expected_cells == 3 {
                let left = geom.cells[0];
                let r_top = geom.cells[1];
                let r_bot = geom.cells[2];
                assert_eq!(left.y, r_top.y);
                assert_eq!(left.y + left.height, r_bot.y + r_bot.height);
                assert!(left.width > r_top.width);
            }
        }
    }

    #[test]
    fn test_collage_render_and_encode_roundtrip() {
        let items = vec![
            (sample_photo(640, 480, 40, 80, 60), sample_meta()),
            (sample_photo(480, 640, 90, 50, 45), sample_meta()),
            (sample_photo(800, 450, 50, 60, 110), sample_meta()),
        ];
        let opts = CollageOptions {
            layout: CollageLayout::Feature1Plus2,
            theme: CollageTheme::DarkGallery,
            header_title: "扎龙观鸟图鉴".to_string(),
            canvas_width: 960,
            ..CollageOptions::default()
        };
        let rendered = render_collage_from_images(&items, &opts).unwrap();
        assert_eq!(rendered.width(), 960);
        assert!(rendered.height() > 400);

        let png = encode_image(&rendered, StudioOutputFormat::Png, 95).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded.width(), rendered.width());
        assert_eq!(decoded.height(), rendered.height());
    }

    #[test]
    fn test_watermark_border_px_and_footer_template_affect_render() {
        let photo = sample_photo(400, 300, 40, 60, 80);
        let meta = sample_meta();

        let no_border = render_watermark_from_image(
            &photo,
            &meta,
            &WatermarkOptions {
                template: WatermarkTemplate::ClassicBottom,
                long_edge: Some(400),
                border_px: Some(0),
                ..WatermarkOptions::default()
            },
        );
        let wide_border = render_watermark_from_image(
            &photo,
            &meta,
            &WatermarkOptions {
                template: WatermarkTemplate::ClassicBottom,
                long_edge: Some(400),
                border_px: Some(36),
                ..WatermarkOptions::default()
            },
        );
        assert_eq!(no_border.width(), 400);
        assert_eq!(wide_border.width(), 400 + 36 * 2);
        assert_eq!(wide_border.height(), no_border.height() + 36);

        let corner_framed = render_watermark_from_image(
            &photo,
            &meta,
            &WatermarkOptions {
                template: WatermarkTemplate::CornerWatermark,
                long_edge: Some(400),
                border_px: Some(20),
                ..WatermarkOptions::default()
            },
        );
        assert_eq!(corner_framed.width(), 440);
        assert_eq!(corner_framed.height(), 340);

        let footer_opts = WatermarkOptions {
            template: WatermarkTemplate::ClassicBottom,
            long_edge: Some(400),
            show_species: true,
            show_latin: false,
            show_protection: false,
            show_lifer: false,
            show_camera_lens: false,
            show_exif_params: true,
            show_date_location: true,
            show_brand_mark: false,
            custom_credit: "摄影师甲".to_string(),
            footer_template: Some("{species} | {date} | {credit}".to_string()),
            ..WatermarkOptions::default()
        };
        let rendered_footer =
            render_footer_template("{species} | {date} | {credit}", &meta, &footer_opts).unwrap();
        assert_eq!(rendered_footer, "丹顶鹤 | 2026-04-12 | 摄影师甲");

        let plain_opts = WatermarkOptions {
            footer_template: None,
            show_date_location: false,
            ..footer_opts.clone()
        };
        let with_custom_footer = render_watermark_from_image(&photo, &meta, &footer_opts);
        let without_footer = render_watermark_from_image(&photo, &meta, &plain_opts);
        assert_ne!(
            with_custom_footer.as_raw(),
            without_footer.as_raw(),
            "footer_template 应实际渲染到底栏像素"
        );
    }

    #[test]
    fn test_text_engine_translucent_alpha_is_not_squared() {
        let mut engine = TextEngine::global().lock();
        let mut canvas = RgbImage::from_pixel(240, 80, Rgb([0, 0, 0]));
        let _ = engine.draw_line(
            &mut canvas,
            16,
            12,
            None,
            "PITTA 888",
            TextStyle::sans(40.0, Weight::BOLD),
            [255, 255, 255],
            0.5,
            TextAlign::Left,
        );
        let peak = canvas.pixels().map(|p| p.0[0]).max().unwrap_or(0);
        assert!(
            (105..=145).contains(&peak),
            "半透明文字（alpha=0.5）峰值亮度应接近 128，实际为 {peak}"
        );
    }
}
