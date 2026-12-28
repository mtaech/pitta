//! 预览视口状态机（纯逻辑，无 GPU 依赖）。
//!
//! 口径与 pitta-model 的 preview_math 一致：
//! - `zoom` 是相对「适应窗口」的倍率：`0.0` 是 1:1 哨兵、`1.0` 是适应窗口、其余是 `fit × zoom`。
//! - `pan` 是相对居中偏移的平移量，单位是视口点（pt）。
//!
//! 渲染器从属性里读的是 authority 侧的原始片段（[PreviewState]，例如 zoom 哨兵、
//! 1:1 标记、不透明度、背景色），本模块把它们规范成渲染用的 [Viewport]（每帧根据
//! 当前帧尺寸解析）。这样同一份状态可以同时喂给主线程 UI 和渲染线程。

use nsh_core::JsonValue;
use nsh_core::color::Rgba;
use pitta_model::preview_math::{
    Vec2, clamp_pan_axis, cursor_zoom, effective_zoom, encode_zoom as math_encode_zoom,
    preview_center_offset, preview_fit, subject_center_transform, wheel_scroll_pan,
    wheel_zoom_factor, zoom_step,
};

/// preview_zoom 口径的吸附：`0.0` 是 1:1 哨兵，原样保留；其余值交给 preview_math::encode_zoom。
pub fn encode_zoom(zoom: f64, fit: f64) -> f64 {
    if zoom == 0.0 {
        0.0
    } else {
        math_encode_zoom(zoom, fit)
    }
}

/// 图片自然尺寸（像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageSize {
    pub width: f64,
    pub height: f64,
}

impl ImageSize {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width: width as f64,
            height: height as f64,
        }
    }

    /// 合法尺寸：宽高都大于 0 且有限。
    pub fn is_valid(self) -> bool {
        self.width > 0.0 && self.height > 0.0 && self.width.is_finite() && self.height.is_finite()
    }

    pub fn as_vec(self) -> Vec2 {
        (self.width, self.height)
    }
}

/// 视口容器尺寸（点）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportSize {
    pub width: f64,
    pub height: f64,
}

impl ViewportSize {
    pub fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }

    pub fn as_vec(self) -> Vec2 {
        (self.width, self.height)
    }
}

/// 纯逻辑视口状态（框架无关，可单测）。
///
/// 字段与 photo-ui 单张预览的 `preview_zoom`、`pan` 对应，默认值是「适应窗口、居中」。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    /// preview_zoom 口径：`0.0 = 1:1 哨兵`、`1.0 = 适应窗口`、其余为 `fit × zoom`。
    pub zoom: f64,
    /// 相对居中偏移的平移（点）。
    pub pan: Vec2,
    /// 用户是否显式点了 1:1（与哨兵同时成立；标签与换原图判定用）。
    pub one_to_one: bool,
    /// 视口容器尺寸（点）。
    pub container: Vec2,
    /// 图片自然尺寸（像素）。
    pub natural: Vec2,
    /// 当前显示源的长边上限（母版长边或原图长边），换原图判定的阈值。
    pub master_long: u32,
    /// 当前显示源是否为原文件。
    pub showing_original: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
            one_to_one: false,
            container: (0.0, 0.0),
            natural: (0.0, 0.0),
            master_long: 0,
            showing_original: false,
        }
    }
}

/// 视口需要换源时给出的建议。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceHint {
    /// 保持当前源。
    Keep,
    /// 需要全分辨率原文件。
    NeedOriginal,
    /// RAW 需要后台全尺寸母版。
    NeedRawFull,
}

impl Viewport {
    /// 构造一个适应窗口的视口。
    pub fn new_fit(container: Vec2, natural: Vec2) -> Self {
        Self {
            container,
            natural,
            ..Self::default()
        }
    }

    /// 视口是否可用于渲染/计算（容器与图片尺寸合法）。
    pub fn is_ready(&self) -> bool {
        self.container.0 > 0.0
            && self.container.1 > 0.0
            && self.natural.0 > 0.0
            && self.natural.1 > 0.0
            && self.container.0.is_finite()
            && self.container.1.is_finite()
            && self.natural.0.is_finite()
            && self.natural.1.is_finite()
    }

    /// 适应窗口系数（同 preview_math::preview_fit：含 16pt 内边距，小图不放大）。
    pub fn fit(&self) -> f64 {
        preview_fit(self.container, self.natural)
    }

    /// 当前有效倍率（`zoom` 哨兵解释后）。
    pub fn effective_zoom(&self) -> f64 {
        effective_zoom(self.zoom, self.fit())
    }

    /// 当前绝对缩放系数（原点像素 → 视口点）：`effective_zoom(preview_zoom, fit) × fit`。
    pub fn absolute_zoom(&self) -> f64 {
        self.effective_zoom() * self.fit()
    }

    /// 当前显示尺寸（点）。
    pub fn display_size(&self) -> Vec2 {
        let s = self.absolute_zoom();
        (self.natural.0 * s, self.natural.1 * s)
    }

    /// 图片左上角在视口中的位置（点）：`origin = 居中偏移 + 钳制后的 pan`。
    pub fn image_origin(&self) -> Vec2 {
        let disp = self.display_size();
        let pan = self.clamped_pan();
        (
            preview_center_offset(disp.0, self.container.0) + pan.0,
            preview_center_offset(disp.1, self.container.1) + pan.1,
        )
    }

    /// 图片矩形在视口中的位置 `(x, y, w, h)`（点）。
    pub fn image_rect(&self) -> (f64, f64, f64, f64) {
        let disp = self.display_size();
        let (x, y) = self.image_origin();
        (x, y, disp.0, disp.1)
    }

    /// 按当前尺寸钳制后的 pan。
    pub fn clamped_pan(&self) -> Vec2 {
        let disp = self.display_size();
        (
            clamp_pan_axis(disp.0, self.container.0, self.pan.0),
            clamp_pan_axis(disp.1, self.container.1, self.pan.1),
        )
    }

    /// 规范化：把 pan 按边界钳制，并在非法尺寸下把 zoom 吸回适应窗口。
    pub fn normalized(mut self) -> Self {
        if !self.is_ready() {
            self.zoom = 1.0;
            self.one_to_one = false;
            self.pan = (0.0, 0.0);
            return self;
        }
        let fit = self.fit();
        // 0.0 是 1:1 哨兵，encode_zoom 原样保留；其余值按相对倍率吸附回哨兵。
        self.zoom = encode_zoom(self.zoom, fit);
        self.one_to_one = self.zoom == 0.0;
        self.pan = self.clamped_pan();
        self
    }

    /// 适应窗口：pan 归零、zoom=1.0。
    pub fn fit_window(&mut self) {
        self.zoom = 1.0;
        self.one_to_one = false;
        self.pan = (0.0, 0.0);
    }

    /// 1:1：zoom 走哨兵（0.0）；pan 保持并钳制。
    pub fn one_to_one(&mut self) {
        self.zoom = 0.0;
        self.one_to_one = true;
        self.pan = self.clamped_pan();
    }

    /// 相对当前倍率缩放一步（工具栏 + / -）。`factor > 1` 放大。
    pub fn zoom_by(&mut self, factor: f64) {
        let fit = self.fit();
        if fit <= 0.0 || !factor.is_finite() || factor <= 0.0 {
            return;
        }
        self.zoom = zoom_step(self.zoom, fit, factor);
        self.one_to_one = self.zoom == 0.0;
        self.pan = self.clamped_pan();
    }

    /// 滚轮一格（+ 放大 / - 缩小）的步进。
    pub fn wheel_notch(&mut self, notches: f64) {
        let factor = wheel_zoom_factor(notches * pitta_model::preview_math::WHEEL_NOTCH_PX);
        self.zoom_by(factor);
    }

    /// 以光标为锚点连续缩放（光标下图像点不动）。尺寸不合法或倍率非法时无变化。
    pub fn zoom_at_cursor(&mut self, cursor: Vec2, factor: f64) {
        if !self.is_ready() {
            return;
        }
        let fit = self.fit();
        let disp = self.display_size();
        if let Some((zoom, pan)) = cursor_zoom(
            self.zoom,
            fit,
            disp,
            self.container,
            self.clamped_pan(),
            cursor,
            factor,
        ) {
            self.zoom = zoom;
            self.one_to_one = zoom == 0.0;
            self.pan = pan;
        }
    }

    /// 滚轮缩放：光标在视口内时走光标锚点；否则按格数走中心缩放。
    pub fn wheel_zoom(&mut self, cursor: Option<Vec2>, wheel_px: f64) {
        let factor = wheel_zoom_factor(wheel_px);
        match cursor {
            Some(c) => self.zoom_at_cursor(c, factor),
            None => self.zoom_by(factor),
        }
    }

    /// 拖拽平移：`delta` 是光标在视口内的位移（点，正 = 向右/向下）。图片跟随光标移动。
    pub fn drag(&mut self, delta: Vec2) {
        let disp = self.display_size();
        self.pan = (
            clamp_pan_axis(disp.0, self.container.0, self.pan.0 + delta.0),
            clamp_pan_axis(disp.1, self.container.1, self.pan.1 + delta.1),
        );
    }

    /// 滚轮滚动：内容溢出时滚动，否则返回 `false`（调用方回退成缩放）。
    pub fn wheel_scroll(&mut self, delta: Vec2, shift: bool) -> bool {
        let disp = self.display_size();
        match wheel_scroll_pan(disp, self.container, self.clamped_pan(), delta, shift) {
            Some(pan) => {
                self.pan = pan;
                true
            }
            None => false,
        }
    }

    /// 主体框居中（Z）：`bbox` 为归一化 `(x1, y1, x2, y2)`。
    pub fn center_subject(&mut self, bbox: (f64, f64, f64, f64)) -> bool {
        let fit = self.fit();
        match subject_center_transform(bbox, self.natural, self.container, fit) {
            Some((zoom, pan)) => {
                self.zoom = zoom;
                self.one_to_one = zoom == 0.0;
                self.pan = pan;
                true
            }
            None => false,
        }
    }

    /// 以给定中心点（图片归一化坐标 0..=1）和 `zoom` 口径设置视图。
    /// 用于脚本化交互：`zoom` 口径与 [Self::zoom] 一致（`0.0` = 1:1 哨兵）。
    pub fn set_view(&mut self, zoom: f64, center: Vec2) {
        // 哨兵与吸附：0.0 原样保留，其余值落在适应窗口/1:1 附近时吸回哨兵。
        let fit = self.fit();
        self.zoom = encode_zoom(zoom, fit);
        self.one_to_one = self.zoom == 0.0;
        let eff = effective_zoom(self.zoom, fit);
        let disp = (self.natural.0 * eff, self.natural.1 * eff);
        let pan_x = self.container.0 / 2.0
            - center.0 * disp.0
            - preview_center_offset(disp.0, self.container.0);
        let pan_y = self.container.1 / 2.0
            - center.1 * disp.1
            - preview_center_offset(disp.1, self.container.1);
        self.pan = (
            clamp_pan_axis(disp.0, self.container.0, pan_x),
            clamp_pan_axis(disp.1, self.container.1, pan_y),
        );
    }

    /// 中心对应的图片归一化坐标（0.5 = 图片中心）；用于状态透出。
    pub fn center_normalized(&self) -> Vec2 {
        let disp = self.display_size();
        let (ox, oy) = self.image_origin();
        if disp.0 <= 0.0 || disp.1 <= 0.0 {
            return (0.5, 0.5);
        }
        (
            ((self.container.0 / 2.0 - ox) / disp.0).clamp(0.0, 1.0),
            ((self.container.1 / 2.0 - oy) / disp.1).clamp(0.0, 1.0),
        )
    }

    /// 源替换或尺寸变化后，zoom 哨兵需要按新 fit 重新编码，保持有效倍率不变。
    pub fn on_source_resized(&mut self, natural: Vec2, container: Vec2) {
        let old_fit = self.fit();
        let old_zoom = self.zoom;
        self.natural = natural;
        self.container = container;
        let new_fit = self.fit();
        if old_fit > 0.0 && new_fit > 0.0 && old_fit != new_fit {
            if old_zoom == 0.0 {
                // 1:1 哨兵：目标本来就不随 fit 变，保持哨兵。
                self.zoom = 0.0;
            } else {
                // 保持绝对倍率不变：新相对倍率 = 旧绝对倍率 / 新 fit。
                let old_abs = effective_zoom(old_zoom, old_fit) * old_fit;
                self.zoom = encode_zoom(old_abs / new_fit, new_fit);
            }
        }
        self.one_to_one = self.zoom == 0.0;
        self.pan = self.clamped_pan();
    }

    /// 换源提示：按当前显示尺寸与母版长边判断是否需要全分辨率原文件。
    pub fn source_hint(
        &self,
        is_raw: bool,
        original_exists: bool,
        adjust_active: bool,
    ) -> SourceHint {
        let disp = self.display_size();
        if pitta_model::preview_math::wants_original(
            is_raw,
            disp,
            self.master_long,
            original_exists,
            adjust_active,
            self.one_to_one,
        ) {
            SourceHint::NeedOriginal
        } else if pitta_model::preview_math::wants_raw_full(
            is_raw,
            disp,
            self.master_long,
            adjust_active,
        ) {
            SourceHint::NeedRawFull
        } else {
            SourceHint::Keep
        }
    }
}

/// 一帧的渲染几何（由 [Viewport] 与帧尺寸算出）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameGeometry {
    /// 目标像素 / 图片像素：`zoom_points × pixels_per_point`。
    pub scale_px: f64,
    /// 图片左上角（像素，目标坐标系）。
    pub offset_x: f64,
    pub offset_y: f64,
    /// 图片自然像素尺寸。
    pub img_w: f64,
    pub img_h: f64,
}

impl FrameGeometry {
    /// 由视口与帧目标尺寸/缩放算出。`frame_width_px` / `frame_height_px` 是目标像素；
    /// `pixels_per_point` 是 `frame.scale()`。帧的目标尺寸决定容器，覆盖视口里的旧容器。
    pub fn from_viewport(
        vp: &Viewport,
        frame_width_px: f32,
        frame_height_px: f32,
        pixels_per_point: f32,
    ) -> Self {
        let ppp = pixels_per_point.max(f32::MIN_POSITIVE) as f64;
        let vw_pt = frame_width_px as f64 / ppp;
        let vh_pt = frame_height_px as f64 / ppp;
        let mut v = *vp;
        v.container = (vw_pt, vh_pt);
        let fit = v.fit();
        let zoom_pt = effective_zoom(v.zoom, fit) * fit;
        let scale_px = zoom_pt * ppp;
        let img_w = v.natural.0.max(1.0);
        let img_h = v.natural.1.max(1.0);
        let disp = v.display_size();
        let pan = v.clamped_pan();
        let origin_x = preview_center_offset(disp.0, v.container.0) + pan.0;
        let origin_y = preview_center_offset(disp.1, v.container.1) + pan.1;
        Self {
            scale_px,
            offset_x: origin_x * ppp,
            offset_y: origin_y * ppp,
            img_w,
            img_h,
        }
    }
}

/// 从属性 JSON 读出的 authority 状态（不依赖上一次状态）。
///
/// 对应 TSX 侧 `state={...}` 对象：`zoom`（preview_zoom 口径）、`pan`（`{x, y}` 点）、
/// `one_to_one`（可选覆盖）、`opacity`、`background`（`#rrggbb` 或 `#rrggbbaa`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewState {
    /// preview_zoom 口径；`0.0` 为 1:1 哨兵。
    pub zoom: f64,
    /// 相对居中偏移的平移（点）。
    pub pan: Vec2,
    /// 是否 1:1；`None` 时由 zoom 哨兵推断。
    pub one_to_one: Option<bool>,
    /// 视图不透明度（0..=1），`None` 为不透明。
    pub opacity: Option<f32>,
    /// 视口背景色（图片外区域），`None` 为默认深灰。
    pub background: Option<Rgba>,
    /// 图片自然尺寸（像素）；`None` 表示未提供，沿用源的实际尺寸。
    pub natural: Option<ImageSize>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
            one_to_one: None,
            opacity: None,
            background: None,
            natural: None,
        }
    }
}

/// 解析属性对象。缺省字段保持默认值；非有限数值忽略。
pub fn parse_state(value: &JsonValue) -> PreviewState {
    let mut st = PreviewState::default();
    let Some(obj) = value.as_object() else {
        return st;
    };
    if let Some(z) = obj.get("zoom").and_then(JsonValue::as_f64)
        && z.is_finite()
        && z >= 0.0
    {
        st.zoom = z;
    }
    if let Some(p) = obj.get("pan").and_then(JsonValue::as_object)
        && let (Some(x), Some(y)) = (
            p.get("x").and_then(JsonValue::as_f64),
            p.get("y").and_then(JsonValue::as_f64),
        )
        && x.is_finite()
        && y.is_finite()
    {
        st.pan = (x, y);
    }
    st.one_to_one = obj.get("one_to_one").and_then(JsonValue::as_bool);
    if let Some(o) = obj.get("opacity").and_then(JsonValue::as_f64)
        && o.is_finite()
    {
        st.opacity = Some(o.clamp(0.0, 1.0) as f32);
    }
    if let Some(s) = obj.get("background").and_then(JsonValue::as_str) {
        st.background = parse_hex_rgba(s);
    }
    if let Some(n) = obj.get("natural").and_then(JsonValue::as_object)
        && let (Some(w), Some(h)) = (
            n.get("width").and_then(JsonValue::as_f64),
            n.get("height").and_then(JsonValue::as_f64),
        )
        && w > 0.0
        && h > 0.0
        && w.is_finite()
        && h.is_finite()
    {
        st.natural = Some(ImageSize {
            width: w,
            height: h,
        });
    }
    st
}

/// 解析 `#rrggbb` 或 `#rrggbbaa`（不带 `#` 也接受）；非法返回 `None`。
pub fn parse_hex_rgba(s: &str) -> Option<Rgba> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    match hex.len() {
        6 => Some(Rgba {
            r: byte(0)? as f32 / 255.0,
            g: byte(2)? as f32 / 255.0,
            b: byte(4)? as f32 / 255.0,
            a: 1.0,
        }),
        8 => Some(Rgba {
            r: byte(0)? as f32 / 255.0,
            g: byte(2)? as f32 / 255.0,
            b: byte(4)? as f32 / 255.0,
            a: byte(6)? as f32 / 255.0,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(w: f64, h: f64, iw: f64, ih: f64) -> Viewport {
        Viewport::new_fit((w, h), (iw, ih))
    }

    #[test]
    fn fit_centers_image_with_padding() {
        let v = vp(1000.0, 640.0, 8000.0, 6000.0);
        let fit = v.fit();
        assert!((fit - ((640.0 - 32.0) / 6000.0)).abs() < 1e-9);
        let disp = v.display_size();
        assert!((disp.0 - 8000.0 * fit).abs() < 1e-6);
        assert!((disp.1 - 6000.0 * fit).abs() < 1e-6);
        let (x, y, w, h) = v.image_rect();
        assert!((x - (1000.0 - w) / 2.0).abs() < 1e-6);
        assert!((y - (640.0 - h) / 2.0).abs() < 1e-6);
    }

    #[test]
    fn small_image_is_not_upscaled_at_fit() {
        let v = vp(1000.0, 640.0, 400.0, 300.0);
        assert_eq!(v.fit(), 1.0);
        let (x, y, w, h) = v.image_rect();
        assert_eq!((w, h), (400.0, 300.0));
        assert!(x > 0.0 && y > 0.0);
    }

    #[test]
    fn one_to_one_uses_sentinel_and_center_stays() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.one_to_one();
        assert_eq!(v.zoom, 0.0);
        assert!(v.one_to_one);
        assert!((v.absolute_zoom() - 1.0).abs() < 1e-12);
        assert!((v.effective_zoom() - 1.0 / v.fit()).abs() < 1e-12);
        let disp = v.display_size();
        assert!((disp.0 - 8000.0).abs() < 1e-9);
        assert!((disp.1 - 6000.0).abs() < 1e-9);
        assert_eq!(v.center_normalized(), (0.5, 0.5));
    }

    #[test]
    fn zoom_step_at_one_to_one_does_not_shrink_on_plus() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.one_to_one();
        let before = v.effective_zoom();
        v.zoom_by(1.25);
        assert!(v.effective_zoom() > before);
        assert!(!v.one_to_one);
    }

    #[test]
    fn zoom_bounds_are_enforced() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.zoom_by(1e9);
        let (lo, hi) = pitta_model::preview_math::zoom_bounds(v.fit());
        assert!(v.effective_zoom() <= hi + 1e-9);
        v.zoom_by(1e-12);
        assert!(v.effective_zoom() >= lo - 1e-9);
    }

    #[test]
    fn wheel_notch_zooms_in_and_out_and_snaps_to_sentinels() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.fit_window();
        v.wheel_notch(1.0);
        assert!((v.effective_zoom() - 1.2).abs() < 1e-9);
        v.wheel_notch(-1.0);
        assert!((v.effective_zoom() - 1.0).abs() < 1e-6);
        assert_eq!(v.zoom, 1.0);
    }

    #[test]
    fn wheel_zoom_uses_cursor_when_outside_when_none() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        let before = v.effective_zoom();
        v.wheel_zoom(None, 150.0);
        assert!((v.effective_zoom() - before * 1.2).abs() < 1e-9);
    }

    #[test]
    fn cursor_zoom_keeps_pixel_under_cursor() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.zoom_by(2.0);
        let cursor = (300.0, 200.0);
        let before = v.image_rect();
        let px_before = (
            (cursor.0 - before.0) / before.2,
            (cursor.1 - before.1) / before.3,
        );
        v.zoom_at_cursor(cursor, 1.5);
        let after = v.image_rect();
        let px_after = (
            (cursor.0 - after.0) / after.2,
            (cursor.1 - after.1) / after.3,
        );
        assert!((px_before.0 - px_after.0).abs() < 1e-6);
        assert!((px_before.1 - px_after.1).abs() < 1e-6);
    }

    #[test]
    fn drag_clamps_to_image_edges() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.one_to_one();
        v.drag((100.0, 0.0));
        let disp = v.display_size();
        assert!(v.pan.0 <= (disp.0 - v.container.0) / 2.0 + 1e-9);
        let (ox, _, w, _) = v.image_rect();
        assert!(ox <= 0.0 + 1e-6);
        assert!(ox + w >= v.container.0 - 1e-6);
    }

    #[test]
    fn drag_on_fit_image_does_nothing() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.drag((50.0, 50.0));
        assert_eq!(v.pan, (0.0, 0.0));
    }

    #[test]
    fn center_subject_places_bbox_middle_at_center() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        assert!(v.center_subject((0.25, 0.25, 0.35, 0.35)));
        let (ox, oy, w, h) = v.image_rect();
        let cx = ox + 0.3 * w;
        let cy = oy + 0.3 * h;
        assert!((cx - 500.0).abs() < 1e-6);
        assert!((cy - 320.0).abs() < 1e-6);
        assert!(!v.center_subject((0.5, 0.5, 0.5, 0.5)));
    }

    #[test]
    fn set_view_roundtrip_maps_center_to_normalized() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        // 1:1 下图片 8000x6000 远大于视口，中心可落在 (500/8000=0.0625 附近) 的任何点；
        // 取视口中心可达的归一化点。
        v.set_view(0.0, (0.5, 0.5));
        assert_eq!(v.zoom, 0.0);
        assert!(v.one_to_one);
        assert!((v.absolute_zoom() - 1.0).abs() < 1e-12);
        let c = v.center_normalized();
        assert!((c.0 - 0.5).abs() < 1e-6);
        assert!((c.1 - 0.5).abs() < 1e-6);
        // 中心的归一化点 = 视口中心在图片上的落点：图片 1:1 居中时是图片中心
        let (ox, oy, w, h) = v.image_rect();
        assert!((ox + 0.5 * w - 500.0).abs() < 1e-6);
        assert!((oy + 0.5 * h - 320.0).abs() < 1e-6);
    }

    #[test]
    fn set_view_out_of_bounds_center_is_clamped() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.set_view(0.0, (0.01, 0.01));
        let (ox, oy, _, _) = v.image_rect();
        assert!(ox <= 0.0 + 1e-6);
        assert!(oy <= 0.0 + 1e-6);
    }

    #[test]
    fn set_view_fit_zoom_matches_fit() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        let fit = v.fit();
        v.set_view(2.295, (0.5, 0.5));
        let g = FrameGeometry::from_viewport(&v, 1000.0, 640.0, 1.0);
        assert!((g.scale_px - 2.295 * fit).abs() < 1e-12);
        v.set_view(0.0, (0.5, 0.5));
        let g = FrameGeometry::from_viewport(&v, 1000.0, 640.0, 1.0);
        assert!((g.scale_px - 1.0).abs() < 1e-12);
    }

    #[test]
    fn wheel_scroll_only_when_overflowing() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        assert!(!v.wheel_scroll((0.0, 100.0), false));
        assert_eq!(v.pan, (0.0, 0.0));
        v.one_to_one();
        assert!(v.wheel_scroll((0.0, 100.0), false));
        assert!(v.pan.1 < 0.0);
    }

    #[test]
    fn on_source_resized_keeps_effective_zoom() {
        let mut v = vp(1000.0, 640.0, 4000.0, 3000.0);
        v.one_to_one();
        let before = v.absolute_zoom();
        // 保持 1:1 哨兵：换源后 zoom 仍为 0.0（由 1:1 复位的效果保证）
        v.set_view(0.0, (0.5, 0.5));
        v.on_source_resized((8000.0, 6000.0), (1000.0, 640.0));
        assert_eq!(v.zoom, 0.0);
        assert_eq!(before, 1.0);
        assert!((v.absolute_zoom() - 1.0).abs() < 1e-12);
        // 非哨兵倍率跨容器变化保持绝对倍率（相对 fit 的倍率会跟着变）
        let mut u = vp(1000.0, 640.0, 4000.0, 3000.0);
        u.set_view(2.0, (0.5, 0.5));
        let eff = u.absolute_zoom();
        u.on_source_resized((8000.0, 6000.0), (1500.0, 960.0));
        assert!(
            (u.absolute_zoom() - eff).abs() < 1e-9,
            "absolute zoom {} != {}",
            u.absolute_zoom(),
            eff
        );
    }

    #[test]
    fn source_hint_requests_original_at_one_to_one() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.master_long = 2560;
        assert_eq!(v.source_hint(false, true, false), SourceHint::Keep);
        v.one_to_one();
        assert_eq!(v.source_hint(false, true, false), SourceHint::NeedOriginal);
        v.fit_window();
        assert_eq!(v.source_hint(false, true, false), SourceHint::Keep);
    }

    #[test]
    fn frame_geometry_centers_fit_at_scale_one() {
        let v = vp(1000.0, 640.0, 8000.0, 6000.0);
        let g = FrameGeometry::from_viewport(&v, 1000.0, 640.0, 1.0);
        let fit_pt = ((640.0 - 32.0) / 6000.0f64).min((1000.0 - 32.0) / 8000.0f64);
        assert!(
            (g.scale_px - fit_pt).abs() < 1e-6,
            "scale {} fit {}",
            g.scale_px,
            fit_pt
        );
        assert!((g.offset_x - (500.0 - 4000.0 * fit_pt)).abs() < 1e-6);
        assert!((g.offset_y - (320.0 - 3000.0 * fit_pt)).abs() < 1e-6);
    }

    #[test]
    fn frame_geometry_one_to_one_at_hi_dpi_uses_point_zoom() {
        let mut v = vp(1000.0, 640.0, 8000.0, 6000.0);
        v.one_to_one();
        let g = FrameGeometry::from_viewport(&v, 2000.0, 1280.0, 2.0);
        assert!((g.scale_px - 2.0).abs() < 1e-12);
        assert!((g.offset_x - (1000.0 - 8000.0)).abs() < 1e-6);
        assert!((g.offset_y - (640.0 - 6000.0)).abs() < 1e-6);
    }

    #[test]
    fn parse_state_handles_objects_and_bad_values() {
        let st = parse_state(&serde_json::json!({
            "zoom": 2.5, "pan": {"x": 12.0, "y": -4.0}, "opacity": 0.4, "background": "#102030"
        }));
        assert_eq!(st.zoom, 2.5);
        assert_eq!(st.pan, (12.0, -4.0));
        assert!((st.opacity.unwrap() - 0.4).abs() < 1e-6);
        assert_eq!(st.one_to_one, None);
        let bg = st.background.unwrap();
        assert!((bg.r - 0x10 as f32 / 255.0).abs() < 1e-6);
        assert!((bg.a - 1.0).abs() < 1e-6);

        let st = parse_state(&serde_json::json!("not-an-object"));
        assert_eq!(st, PreviewState::default());
        let st = parse_state(&serde_json::json!({
            "zoom": -5.0, "pan": {"x": "a"}, "opacity": 9.0, "background": "zzz"
        }));
        assert_eq!(st.zoom, 1.0);
        assert_eq!(st.pan, (0.0, 0.0));
        assert_eq!(st.opacity, Some(1.0));
        assert_eq!(st.background, None);
    }

    #[test]
    fn hex_rgba_parses_6_and_8_digits() {
        let c = parse_hex_rgba("#ff0080cc").unwrap();
        assert_eq!((c.r, c.g), (1.0, 0.0));
        assert!((c.b - 128.0f32 / 255.0).abs() < 1e-6);
        assert!((c.a - 204.0f32 / 255.0).abs() < 1e-6);
        assert!(parse_hex_rgba("#12345").is_none());
        assert!(parse_hex_rgba("#gggggg").is_none());
        assert!(parse_hex_rgba("112233").is_some());
    }
}
