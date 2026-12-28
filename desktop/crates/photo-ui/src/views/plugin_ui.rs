//! 声明式 `UiNode` IR 渲染器、2000ms 熔断降级卡与插件 `ui.settings` 表单渲染（ADR 0012 Wave 2）。
//!
//! 视觉与安全约束：
//! - 严格锁定 `BORDER_WIDTH` (`0.5px`) 发丝边框、最小 12px 字号（14 / 13 / 12 三档）；
//! - 严禁中点 `·` 分隔符与卡片左边缘彩色线条；
//! - `TextInput` 通过 `ensure_ui_node_inputs` / `ensure_plugin_settings_inputs` 由宿主创建原生
//!   `InputState` 承载中文 IME 组合字；
//! - 宿主握画笔，插件仅输出 `UiNode` 与声明式 `HostEffect`。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, CursorStyle, Entity, Hsla, ImageSource as GpuiImageSource, IntoElement,
    MouseButton, ObjectFit, RenderImage, ScrollHandle, SharedString, Subscription,
    TestSupportExt as _, Window, div, img, prelude::*, px, relative,
};
use photo_plugin::{
    ActionGroupId, ActionPresentation, Align, BoundAction, ButtonVariant, ExtensionPointId,
    ImageOverlayBox, ImageSource, PluginManifest, SemanticTone, SettingFieldKind,
    SettingFieldSchema, TextStyle, Tone, UiContextSnapshot, UiEvent, UiNode, UiRenderOutcome,
};

use crate::model::{
    clamp_pan_axis, cursor_zoom, effective_zoom, encode_zoom, pan_after_cursor_zoom,
    preview_center_offset, preview_fit, wheel_scroll_pan, wheel_zoom_factor, zoom_bounds,
    zoom_step,
};
use crate::state::engine_ops::plugins::{
    apply_host_effects_for_plugin_slot, build_ui_context_snapshot, dispatch_plugin_click_async,
    toggle_plugin_enabled,
};
use crate::state::engine_ops::{defer_entity_action, rel_path_for_capture};
use crate::state::{ActivePluginPopover, AppState, PluginOverflowGroup, PluginPopoverPlacement};
use crate::theme::{BORDER_WIDTH, floating_toolbar_shadow, semantic_colors, viewing_canvas_style};

/// 将内存 `DynamicImage` 转为 GPUI 原生 **BGRA** 通道序 `RenderImage`（按长边上限等比缩放）。
///
/// GPUI 的 `RenderImage` 内部固定期望 BGRA8 像素序；直接传 RGBA8 会出现蓝红反色。
pub fn dynamic_image_to_render_image(img: &image::DynamicImage, max_edge: u32) -> Arc<RenderImage> {
    let long = img.width().max(img.height());
    let resized = if max_edge > 0 && long > max_edge {
        std::borrow::Cow::Owned(img.resize(
            max_edge,
            max_edge,
            image::imageops::FilterType::Triangle,
        ))
    } else {
        std::borrow::Cow::Borrowed(img)
    };
    let mut bgra = resized.to_rgba8();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let frame = image::Frame::new(bgra);
    Arc::new(RenderImage::new([frame]))
}

/// 插件内联 `Base64Png` 解码上限（16 MiB），防止恶意/超大载荷拖垮内存。
const MAX_BASE64_PNG_BYTES: usize = 16 * 1024 * 1024;
/// 插件内联图片 LRU 缓存容量上限。
const BASE64_IMAGE_CACHE_CAP: usize = 32;

#[derive(Clone)]
enum CachedSlotContent {
    Ok(Arc<UiNode>),
    Faulted { reason: String },
}

#[derive(Clone)]
struct CachedSlotRender {
    generation: u64,
    context_fingerprint: u64,
    content: CachedSlotContent,
}

struct CachedSlider {
    state: Entity<SliderState>,
    _sub: Subscription,
    min: f32,
    max: f32,
    step: f32,
    last_synced_value: f32,
}

struct CachedInput {
    state: Entity<InputState>,
    _sub: Subscription,
    secret: bool,
    /// 最近一次从插件/配置侧同步进来的外部值（仅外部变更时更新，不随本地按键改写）。
    last_synced: String,
}

#[derive(Clone)]
enum CachedBase64Image {
    Ready(Arc<RenderImage>),
    Failed(String),
}

struct Base64ImageCacheEntry {
    value: CachedBase64Image,
    last_used: u64,
}

#[derive(Debug, Clone)]
struct PluginImageViewState {
    zoom: f64,
    pan: (f64, f64),
    viewport_rect: Option<(f64, f64, f64, f64)>,
    drag_start: Option<(f64, f64)>,
    click_down: Option<(f64, f64)>,
}

impl Default for PluginImageViewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
            viewport_rect: None,
            drag_start: None,
            click_down: None,
        }
    }
}

#[derive(Default)]
struct PluginUiThreadCache {
    slots: HashMap<(String, String), CachedSlotRender>,
    in_flight: HashSet<(String, String)>,
    collapsed_sections: HashSet<String>,
    open_selects: HashSet<String>,
    combobox_queries: HashMap<String, String>,
    dropdown_scrolls: HashMap<String, ScrollHandle>,
    image_views: HashMap<String, PluginImageViewState>,
    sliders: HashMap<String, CachedSlider>,
    inputs: HashMap<String, CachedInput>,
    base64_images: HashMap<u64, Base64ImageCacheEntry>,
    base64_in_flight: HashSet<u64>,
    base64_lru_tick: u64,
    debounce_seqs: HashMap<String, u64>,
    /// 每个 Slot 的异步渲染序号：仅最新一次请求的结果允许写入缓存。
    render_seqs: HashMap<(String, String), u64>,
    /// 每个插件动作的动态文案/角标/显隐覆盖缓存（`0ms` 渲染热路径只读）。
    action_presentations: HashMap<(String, String), ActionPresentation>,
    /// 按 `plugin_id` 缓存最近一次拉取 `ui.action_presentations` 的 `(generation, fingerprint)`。
    action_fetch_fp: HashMap<String, (u64, u64)>,
    action_fetch_in_flight: HashSet<String>,
}

impl PluginUiThreadCache {
    fn get_base64_lru(&mut self, key: u64) -> Option<CachedBase64Image> {
        self.base64_lru_tick = self.base64_lru_tick.wrapping_add(1);
        let tick = self.base64_lru_tick;
        let entry = self.base64_images.get_mut(&key)?;
        entry.last_used = tick;
        Some(entry.value.clone())
    }

    fn insert_base64_lru(&mut self, key: u64, value: CachedBase64Image) {
        if !self.base64_images.contains_key(&key)
            && self.base64_images.len() >= BASE64_IMAGE_CACHE_CAP
            && let Some(evict_key) = self
                .base64_images
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| *k)
        {
            self.base64_images.remove(&evict_key);
        }
        self.base64_lru_tick = self.base64_lru_tick.wrapping_add(1);
        let tick = self.base64_lru_tick;
        self.base64_images.insert(
            key,
            Base64ImageCacheEntry {
                value,
                last_used: tick,
            },
        );
    }
}

thread_local! {
    static UI_CACHE: RefCell<PluginUiThreadCache> = RefCell::new(PluginUiThreadCache::default());
}

fn toggle_open_dropdown(open_selects: &mut HashSet<String>, key: &str) -> bool {
    if open_selects.remove(key) {
        false
    } else {
        open_selects.clear();
        open_selects.insert(key.to_string());
        true
    }
}

fn image_view_layout(
    view: &PluginImageViewState,
    natural: (f64, f64),
    fallback_container: (f64, f64),
) -> (f64, f64, f64, f64, f64, f64, bool, u32) {
    let container = view
        .viewport_rect
        .map(|(_, _, w, h)| (w.max(1.0), h.max(1.0)))
        .unwrap_or((fallback_container.0.max(1.0), fallback_container.1.max(1.0)));
    let nat = (natural.0.max(1.0), natural.1.max(1.0));
    let fit = preview_fit(container, nat);
    let eff = effective_zoom(view.zoom, fit);
    let scale = fit * eff;
    let disp_w = (nat.0 * scale).max(1.0);
    let disp_h = (nat.1 * scale).max(1.0);
    let pan_x = clamp_pan_axis(disp_w, container.0, view.pan.0);
    let pan_y = clamp_pan_axis(disp_h, container.1, view.pan.1);
    let offset_x = preview_center_offset(disp_w, container.0) + pan_x;
    let offset_y = preview_center_offset(disp_h, container.1) + pan_y;
    let can_pan = disp_w > container.0 + 0.5 || disp_h > container.1 + 0.5;
    let zoom_pct = (eff * 100.0).round() as u32;
    (
        disp_w, disp_h, offset_x, offset_y, pan_x, pan_y, can_pan, zoom_pct,
    )
}

fn image_view_apply_wheel(
    view: &mut PluginImageViewState,
    natural: (f64, f64),
    delta: (f64, f64),
    cursor_win: (f64, f64),
    shift: bool,
) -> bool {
    let Some((vx, vy, vw, vh)) = view.viewport_rect else {
        return false;
    };
    let container = (vw.max(1.0), vh.max(1.0));
    let nat = (natural.0.max(1.0), natural.1.max(1.0));
    let fit = preview_fit(container, nat);
    let eff = effective_zoom(view.zoom, fit);
    let scale = fit * eff;
    let disp = ((nat.0 * scale).max(1.0), (nat.1 * scale).max(1.0));
    view.pan = (
        clamp_pan_axis(disp.0, container.0, view.pan.0),
        clamp_pan_axis(disp.1, container.1, view.pan.1),
    );
    if delta.0.abs() > delta.1.abs() {
        if let Some(next_pan) = wheel_scroll_pan(disp, container, view.pan, delta, shift) {
            view.pan = next_pan;
            return true;
        }
        return false;
    }
    let cursor = (cursor_win.0 - vx, cursor_win.1 - vy);
    let Some((next_zoom, next_pan)) = cursor_zoom(
        view.zoom,
        fit,
        disp,
        container,
        view.pan,
        cursor,
        wheel_zoom_factor(delta.1),
    ) else {
        return false;
    };
    view.zoom = next_zoom;
    view.pan = next_pan;
    true
}

fn image_view_apply_drag(
    view: &mut PluginImageViewState,
    natural: (f64, f64),
    cur_win: (f64, f64),
) -> bool {
    let (Some((sx, sy)), Some((_, _, vw, vh))) = (view.drag_start, view.viewport_rect) else {
        return false;
    };
    let container = (vw.max(1.0), vh.max(1.0));
    let nat = (natural.0.max(1.0), natural.1.max(1.0));
    let fit = preview_fit(container, nat);
    let eff = effective_zoom(view.zoom, fit);
    let scale = fit * eff;
    let disp = ((nat.0 * scale).max(1.0), (nat.1 * scale).max(1.0));
    let dx = cur_win.0 - sx;
    let dy = cur_win.1 - sy;
    view.drag_start = Some(cur_win);
    if dx.abs() < 0.01 && dy.abs() < 0.01 {
        return false;
    }
    view.pan = (
        clamp_pan_axis(disp.0, container.0, view.pan.0 + dx),
        clamp_pan_axis(disp.1, container.1, view.pan.1 + dy),
    );
    true
}

fn image_view_set_zoom_target(
    view: &mut PluginImageViewState,
    natural: (f64, f64),
    target_zoom: f64,
    cursor_local: (f64, f64),
) {
    let Some((_, _, vw, vh)) = view.viewport_rect else {
        view.zoom = target_zoom;
        view.pan = (0.0, 0.0);
        return;
    };
    let container = (vw.max(1.0), vh.max(1.0));
    let nat = (natural.0.max(1.0), natural.1.max(1.0));
    let fit = preview_fit(container, nat);
    let old_scale = fit * effective_zoom(view.zoom, fit);
    let old_disp = ((nat.0 * old_scale).max(1.0), (nat.1 * old_scale).max(1.0));
    let (lo, hi) = zoom_bounds(fit);
    let new_rel = effective_zoom(target_zoom, fit).clamp(lo, hi);
    let new_scale = fit * new_rel;
    let new_disp = ((nat.0 * new_scale).max(1.0), (nat.1 * new_scale).max(1.0));
    let clamped_old_pan = (
        clamp_pan_axis(old_disp.0, container.0, view.pan.0),
        clamp_pan_axis(old_disp.1, container.1, view.pan.1),
    );
    let next_pan =
        pan_after_cursor_zoom(old_disp, new_disp, container, clamped_old_pan, cursor_local);
    view.zoom = encode_zoom(new_rel, fit);
    view.pan = (
        clamp_pan_axis(new_disp.0, container.0, next_pan.0),
        clamp_pan_axis(new_disp.1, container.1, next_pan.1),
    );
}

fn image_view_toggle_double_click(
    view: &mut PluginImageViewState,
    natural: (f64, f64),
    cursor_win: (f64, f64),
) {
    if (view.zoom - 1.0).abs() >= 1e-3 {
        view.zoom = 1.0;
        view.pan = (0.0, 0.0);
        return;
    }
    let container = view
        .viewport_rect
        .map(|(_, _, w, h)| (w.max(1.0), h.max(1.0)))
        .unwrap_or((660.0, 480.0));
    let fit = preview_fit(container, (natural.0.max(1.0), natural.1.max(1.0)));
    let target = if fit < 0.99 { 0.0 } else { 2.5 };
    let cursor_local = view
        .viewport_rect
        .map(|(vx, vy, _, _)| (cursor_win.0 - vx, cursor_win.1 - vy))
        .unwrap_or((container.0 / 2.0, container.1 / 2.0));
    image_view_set_zoom_target(view, natural, target, cursor_local);
}

fn image_view_zoom_step_center(view: &mut PluginImageViewState, natural: (f64, f64), factor: f64) {
    let container = view
        .viewport_rect
        .map(|(_, _, w, h)| (w.max(1.0), h.max(1.0)))
        .unwrap_or((660.0, 480.0));
    let fit = preview_fit(container, (natural.0.max(1.0), natural.1.max(1.0)));
    let target = zoom_step(view.zoom, fit, factor);
    image_view_set_zoom_target(
        view,
        natural,
        target,
        (container.0 / 2.0, container.1 / 2.0),
    );
}

fn sanitize_image_overlay_bbox(raw: [f32; 4]) -> Option<[f32; 4]> {
    if raw.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let x1 = raw[0].min(raw[2]).clamp(0.0, 1.0);
    let y1 = raw[1].min(raw[3]).clamp(0.0, 1.0);
    let x2 = raw[0].max(raw[2]).clamp(0.0, 1.0);
    let y2 = raw[1].max(raw[3]).clamp(0.0, 1.0);
    if (x2 - x1) <= 1e-6 || (y2 - y1) <= 1e-6 {
        return None;
    }
    Some([x1, y1, x2, y2])
}

fn sorted_overlay_indices(overlays: &[ImageOverlayBox]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..overlays.len()).collect();
    order.sort_by(|&a, &b| {
        let oa = &overlays[a];
        let ob = &overlays[b];
        let area_a = sanitize_image_overlay_bbox(oa.bbox)
            .map(|[x1, y1, x2, y2]| (x2 - x1) * (y2 - y1))
            .unwrap_or(0.0);
        let area_b = sanitize_image_overlay_bbox(ob.bbox)
            .map(|[x1, y1, x2, y2]| (x2 - x1) * (y2 - y1))
            .unwrap_or(0.0);
        oa.active
            .cmp(&ob.active)
            .then_with(|| {
                area_b
                    .partial_cmp(&area_a)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.cmp(&b))
    });
    order
}

fn overlay_badge_placement(bx: f64, by: f64, bh: f64, disp_w: f64) -> (bool, bool) {
    let place_inside_y = bh >= 24.0 || by < 20.0;
    let align_right_x = disp_w - bx < 36.0 && bx >= 36.0;
    (place_inside_y, align_right_x)
}

fn overlay_badge_text(ov: &ImageOverlayBox, bw: f64) -> String {
    let label = ov.label.trim();
    if ov.active
        && bw >= 84.0
        && let Some(cap) = ov
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        if label.is_empty() {
            cap.to_string()
        } else {
            format!("{label} {cap}")
        }
    } else {
        label.to_string()
    }
}

fn hit_test_image_overlays(
    overlays: &[ImageOverlayBox],
    view: &PluginImageViewState,
    natural: (f64, f64),
    click_win: (f64, f64),
) -> Option<String> {
    let (vx, vy, vw, vh) = view.viewport_rect?;
    let (disp_w, disp_h, offset_x, offset_y, _, _, _, _) =
        image_view_layout(view, natural, (vw, vh));
    let ix = click_win.0 - (vx + offset_x);
    let iy = click_win.1 - (vy + offset_y);
    let order = sorted_overlay_indices(overlays);

    // 1. 优先命中序号角标（按渲染顶层逆序，确保最上层可见角标优先响应）
    for &idx in order.iter().rev() {
        let ov = &overlays[idx];
        let Some(aid) = ov.action_id.as_ref() else {
            continue;
        };
        let Some([x1, y1, x2, y2]) = sanitize_image_overlay_bbox(ov.bbox) else {
            continue;
        };
        let bx = f64::from(x1) * disp_w;
        let by = f64::from(y1) * disp_h;
        let bw = (f64::from(x2 - x1) * disp_w).max(2.0);
        let bh = (f64::from(y2 - y1) * disp_h).max(2.0);
        let badge_text = overlay_badge_text(ov, bw);
        let text_chars = badge_text.chars().count();
        if text_chars == 0 {
            continue;
        }
        let (place_inside_y, align_right_x) = overlay_badge_placement(bx, by, bh, disp_w);
        let badge_w = ((text_chars * 8 + 10) as f64).clamp(24.0, (bw - 4.0).max(32.0));
        let badge_top = if place_inside_y { by + 1.0 } else { by - 19.0 };
        let badge_left = if align_right_x {
            bx + bw - badge_w
        } else if place_inside_y {
            bx + 1.0
        } else {
            bx
        };
        if ix >= badge_left
            && ix <= badge_left + badge_w
            && iy >= badge_top
            && iy <= badge_top + 18.0
        {
            return Some(aid.clone());
        }
    }

    // 2. 次选命中检测框主体（重叠时最小面积优先，面积相等按序号升序）
    let mut best: Option<(f32, usize, &str)> = None;
    for (idx, ov) in overlays.iter().enumerate() {
        let Some(aid) = ov.action_id.as_deref() else {
            continue;
        };
        let Some([x1, y1, x2, y2]) = sanitize_image_overlay_bbox(ov.bbox) else {
            continue;
        };
        let bx = f64::from(x1) * disp_w;
        let by = f64::from(y1) * disp_h;
        let bw = (f64::from(x2 - x1) * disp_w).max(2.0);
        let bh = (f64::from(y2 - y1) * disp_h).max(2.0);
        if ix >= bx && ix <= bx + bw && iy >= by && iy <= by + bh {
            let area = (x2 - x1) * (y2 - y1);
            let replace = match best {
                None => true,
                Some((best_area, best_idx, _)) => {
                    area < best_area || ((area - best_area).abs() <= f32::EPSILON && idx < best_idx)
                }
            };
            if replace {
                best = Some((area, idx, aid));
            }
        }
    }
    best.map(|(_, _, aid)| aid.to_string())
}

fn render_image_overlay_boxes(
    this: gpui_kit::Div,
    overlays: &[ImageOverlayBox],
    disp_w: f64,
    disp_h: f64,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    let sem = semantic_colors(cx);
    let theme = cx.theme();
    let popover_bg = theme.popover.opacity(0.92);
    let fg = theme.foreground;

    let boxes: Vec<AnyElement> = sorted_overlay_indices(overlays)
        .into_iter()
        .filter_map(|idx| {
            let ov = &overlays[idx];
            let [x1, y1, x2, y2] = sanitize_image_overlay_bbox(ov.bbox)?;
            let bx = f64::from(x1) * disp_w;
            let by = f64::from(y1) * disp_h;
            let bw = (f64::from(x2 - x1) * disp_w).max(2.0);
            let bh = (f64::from(y2 - y1) * disp_h).max(2.0);

            let (border_color, border_w, fill_opacity) = if ov.active {
                (sem.bbox_selected, px(2.), 0.12)
            } else {
                match ov.tone {
                    SemanticTone::Success => (sem.bbox_unselected, px(1.5), 0.05),
                    SemanticTone::Warning => (sem.bbox_review, px(1.5), 0.06),
                    SemanticTone::Danger => (sem.reject, px(1.5), 0.06),
                    SemanticTone::Accent | SemanticTone::Info => (sem.bbox_selected, px(1.5), 0.06),
                    SemanticTone::Neutral => (sem.bbox_unrecognized, px(1.25), 0.03),
                }
            };

            let badge_text = overlay_badge_text(ov, bw);
            let badge = (!badge_text.is_empty()).then(|| {
                let (place_inside_y, align_right_x) = overlay_badge_placement(bx, by, bh, disp_w);
                let mut el = div()
                    .absolute()
                    .top(if place_inside_y { px(1.) } else { px(-19.) })
                    .when(align_right_x, |d| d.right(px(0.)))
                    .when(!align_right_x, |d| {
                        d.left(if place_inside_y { px(1.) } else { px(0.) })
                    })
                    .px_1()
                    .py(px(1.))
                    .rounded(px(2.))
                    .text_xs()
                    .font_semibold()
                    .whitespace_nowrap();
                if ov.active {
                    el = el
                        .bg(sem.bbox_selected)
                        .text_color(theme.primary_foreground);
                    if place_inside_y {
                        el = el.max_w(px((bw - 4.0).max(28.0) as f32)).truncate();
                    }
                } else {
                    el = el
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(border_color)
                        .text_color(if matches!(ov.tone, SemanticTone::Warning) {
                            sem.review
                        } else {
                            fg
                        });
                }
                el.child(badge_text)
            });

            Some(
                div()
                    .id(SharedString::from(format!("plugin-img-overlay-{idx}")))
                    .test_support()
                    .absolute()
                    .top(px(by as f32))
                    .left(px(bx as f32))
                    .w(px(bw as f32))
                    .h(px(bh as f32))
                    .border(border_w)
                    .border_color(border_color)
                    .bg(border_color.opacity(fill_opacity))
                    .when_some(badge, |el, b| el.child(b))
                    .into_any_element(),
            )
        })
        .collect();

    this.children(boxes)
}

fn render_stage_zoom_btn<F>(
    id: SharedString,
    label: String,
    active: bool,
    cx: &mut Context<AppState>,
    on_click: F,
) -> AnyElement
where
    F: Fn(&mut AppState, &gpui_kit::ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
{
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let primary = theme.primary;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    h_flex()
        .id(id)
        .h(px(22.))
        .px_1p5()
        .rounded(radius)
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_xs()
        .when(active, |d| {
            d.bg(primary.opacity(0.16))
                .font_medium()
                .text_color(primary)
        })
        .when(!active, |d| {
            d.text_color(fg)
                .hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .on_click(cx.listener(on_click))
        .child(
            div()
                .text_color(if active { primary } else { muted })
                .when(active, |d| d.text_color(primary))
                .child(label),
        )
        .into_any_element()
}

fn hash_json_value<H: Hasher>(val: &serde_json::Value, hasher: &mut H) {
    match val {
        serde_json::Value::Null => 0u8.hash(hasher),
        serde_json::Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        serde_json::Value::Number(n) => {
            2u8.hash(hasher);
            if let Some(i) = n.as_i64() {
                0u8.hash(hasher);
                i.hash(hasher);
            } else if let Some(u) = n.as_u64() {
                1u8.hash(hasher);
                u.hash(hasher);
            } else if let Some(f) = n.as_f64() {
                2u8.hash(hasher);
                f.to_bits().hash(hasher);
            }
        }
        serde_json::Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        serde_json::Value::Array(arr) => {
            4u8.hash(hasher);
            arr.len().hash(hasher);
            for item in arr {
                hash_json_value(item, hasher);
            }
        }
        serde_json::Value::Object(map) => {
            5u8.hash(hasher);
            map.len().hash(hasher);
            for (k, v) in map {
                k.hash(hasher);
                hash_json_value(v, hasher);
            }
        }
    }
}

/// 零分配 `serde::Serializer`：将任意 `Serialize` 值（包括 `toml::Table` / `serde_json::Value`）
/// 直接流式喂入 `Hasher`，避免热路径上构造临时 `serde_json::Value` 或 `.to_string()` 堆分配。
struct HashingSerializer<'a, H: Hasher>(&'a mut H);

#[derive(Debug)]
struct HashSerError;

impl std::fmt::Display for HashSerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("hash serialize error")
    }
}

impl std::error::Error for HashSerError {}

impl serde::ser::Error for HashSerError {
    fn custom<T: std::fmt::Display>(_msg: T) -> Self {
        Self
    }
}

impl<H: Hasher> serde::Serializer for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(self, v: bool) -> Result<(), HashSerError> {
        1u8.hash(&mut *self.0);
        v.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_i8(self, v: i8) -> Result<(), HashSerError> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i16(self, v: i16) -> Result<(), HashSerError> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i32(self, v: i32) -> Result<(), HashSerError> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i64(self, v: i64) -> Result<(), HashSerError> {
        2u8.hash(&mut *self.0);
        v.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<(), HashSerError> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u16(self, v: u16) -> Result<(), HashSerError> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u32(self, v: u32) -> Result<(), HashSerError> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u64(self, v: u64) -> Result<(), HashSerError> {
        3u8.hash(&mut *self.0);
        v.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<(), HashSerError> {
        self.serialize_f64(v as f64)
    }
    fn serialize_f64(self, v: f64) -> Result<(), HashSerError> {
        4u8.hash(&mut *self.0);
        v.to_bits().hash(&mut *self.0);
        Ok(())
    }
    fn serialize_char(self, v: char) -> Result<(), HashSerError> {
        5u8.hash(&mut *self.0);
        v.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_str(self, v: &str) -> Result<(), HashSerError> {
        6u8.hash(&mut *self.0);
        v.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), HashSerError> {
        7u8.hash(&mut *self.0);
        v.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_none(self) -> Result<(), HashSerError> {
        8u8.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_some<T: ?Sized + serde::Serialize>(self, value: &T) -> Result<(), HashSerError> {
        9u8.hash(&mut *self.0);
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), HashSerError> {
        10u8.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_unit_struct(self, name: &'static str) -> Result<(), HashSerError> {
        11u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
    ) -> Result<(), HashSerError> {
        12u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        variant_index.hash(&mut *self.0);
        variant.hash(&mut *self.0);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<(), HashSerError> {
        13u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), HashSerError> {
        14u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        variant_index.hash(&mut *self.0);
        variant.hash(&mut *self.0);
        value.serialize(self)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, HashSerError> {
        15u8.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, HashSerError> {
        16u8.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
    fn serialize_tuple_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, HashSerError> {
        17u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
    fn serialize_tuple_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, HashSerError> {
        18u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        variant_index.hash(&mut *self.0);
        variant.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, HashSerError> {
        19u8.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
    fn serialize_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, HashSerError> {
        20u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
    fn serialize_struct_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, HashSerError> {
        21u8.hash(&mut *self.0);
        name.hash(&mut *self.0);
        variant_index.hash(&mut *self.0);
        variant.hash(&mut *self.0);
        len.hash(&mut *self.0);
        Ok(self)
    }
}

impl<H: Hasher> serde::ser::SerializeSeq for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_element<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), HashSerError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

impl<H: Hasher> serde::ser::SerializeTuple for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_element<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), HashSerError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

impl<H: Hasher> serde::ser::SerializeTupleStruct for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), HashSerError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

impl<H: Hasher> serde::ser::SerializeTupleVariant for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), HashSerError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

impl<H: Hasher> serde::ser::SerializeMap for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_key<T: ?Sized + serde::Serialize>(&mut self, key: &T) -> Result<(), HashSerError> {
        key.serialize(&mut **self)
    }
    fn serialize_value<T: ?Sized + serde::Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), HashSerError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

impl<H: Hasher> serde::ser::SerializeStruct for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), HashSerError> {
        key.hash(&mut *self.0);
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

impl<H: Hasher> serde::ser::SerializeStructVariant for &mut HashingSerializer<'_, H> {
    type Ok = ();
    type Error = HashSerError;
    fn serialize_field<T: ?Sized + serde::Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), HashSerError> {
        key.hash(&mut *self.0);
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), HashSerError> {
        0xffu8.hash(&mut *self.0);
        Ok(())
    }
}

fn hash_serializable<T: serde::Serialize + ?Sized, H: Hasher>(val: &T, hasher: &mut H) {
    let mut ser = HashingSerializer(hasher);
    let _ = val.serialize(&mut ser);
}

#[allow(dead_code)]
fn context_fingerprint(ctx: &UiContextSnapshot, plugin_id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    plugin_id.hash(&mut hasher);
    ctx.slot_id.hash(&mut hasher);
    ctx.active_folder.hash(&mut hasher);
    ctx.selected_paths.hash(&mut hasher);
    ctx.writable_dir.hash(&mut hasher);
    if let Some(p) = &ctx.active_photo {
        1u8.hash(&mut hasher);
        p.rel_path.hash(&mut hasher);
        p.display_name.hash(&mut hasher);
        p.species_cn.hash(&mut hasher);
        p.species_latin.hash(&mut hasher);
        p.human_verified.hash(&mut hasher);
        p.rating.hash(&mut hasher);
        p.gps
            .map(|(lat, lon)| (lat.to_bits(), lon.to_bits()))
            .hash(&mut hasher);
        p.file_size.hash(&mut hasher);
        p.media_kind.hash(&mut hasher);
        p.taken_at.hash(&mut hasher);
        if let Some(mi) = &p.media_info {
            1u8.hash(&mut hasher);
            mi.duration_ms.hash(&mut hasher);
            mi.width.hash(&mut hasher);
            mi.height.hash(&mut hasher);
            mi.sample_rate.hash(&mut hasher);
            mi.channels.hash(&mut hasher);
            mi.bit_depth.hash(&mut hasher);
            mi.codec.hash(&mut hasher);
            mi.bitrate_kbps.hash(&mut hasher);
        } else {
            0u8.hash(&mut hasher);
        }
    } else {
        0u8.hash(&mut hasher);
    }
    ctx.view_mode.hash(&mut hasher);
    ctx.total_items.hash(&mut hasher);
    ctx.filtered_items.hash(&mut hasher);
    ctx.unrecognized_count.hash(&mut hasher);
    ctx.review_count.hash(&mut hasher);
    ctx.has_active_filters.hash(&mut hasher);
    ctx.enabled_points.hash(&mut hasher);
    ctx.is_recognizing.hash(&mut hasher);
    ctx.selected_subject_index.hash(&mut hasher);
    ctx.show_bbox.hash(&mut hasher);
    ctx.region_select.hash(&mut hasher);
    ctx.similarity_active.hash(&mut hasher);
    ctx.review_panel_open.hash(&mut hasher);
    ctx.review_subject_count.hash(&mut hasher);
    ctx.active_filter_recognition.hash(&mut hasher);
    hash_json_value(&ctx.settings, &mut hasher);
    hasher.finish()
}

/// 零分配热路径上下文指纹：直接从 `&AppState` 哈希，不构造 `UiContextSnapshot`、不序列化 JSON。
fn context_fingerprint_from_state(state: &AppState, plugin_id: &str, slot_id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    plugin_id.hash(&mut hasher);
    slot_id.hash(&mut hasher);
    state.plugin_generation.hash(&mut hasher);
    state.library_content_revision.hash(&mut hasher);
    state.current_dir.hash(&mut hasher);
    state.selected_indices.len().hash(&mut hasher);
    for &idx in &state.selected_indices {
        if let Some(m) = state.items.get(idx) {
            m.primary_path.hash(&mut hasher);
        }
    }
    let writable_dir = state.current_dir.is_some() && !state.is_current_dir_removable();
    writable_dir.hash(&mut hasher);
    std::mem::discriminant(&state.view_mode).hash(&mut hasher);
    state.items.len().hash(&mut hasher);
    state.display_order.len().hash(&mut hasher);
    crate::model::filter::has_active_filters(&state.criteria).hash(&mut hasher);
    std::mem::discriminant(&state.criteria.recognition_filter).hash(&mut hasher);
    state.is_recognizing.hash(&mut hasher);
    state.selected_subject_index.hash(&mut hasher);
    state.subject_cluster_species.hash(&mut hasher);
    state.subject_delete_confirm.hash(&mut hasher);
    state.show_bbox.hash(&mut hasher);
    state.region_select.hash(&mut hasher);
    state.similarity_target.is_some().hash(&mut hasher);
    state.subject_review_focus.hash(&mut hasher);
    state.recognize_force_overwrite.hash(&mut hasher);
    state.is_recognizer_resident().hash(&mut hasher);
    std::mem::discriminant(&state.app_config.detection_source).hash(&mut hasher);
    state.app_config.recognition_country.hash(&mut hasher);
    state.app_config.recognition_region.hash(&mut hasher);
    std::mem::discriminant(&state.app_config.recognition_classifier_mode).hash(&mut hasher);
    std::mem::discriminant(&state.app_config.tile_detection).hash(&mut hasher);
    state.app_config.recognition_max_subjects.hash(&mut hasher);
    state
        .app_config
        .recognition_review_threshold
        .to_bits()
        .hash(&mut hasher);
    state
        .app_config
        .recognition_review_gap_threshold
        .to_bits()
        .hash(&mut hasher);
    state
        .app_config
        .recognizer_idle_unload_minutes
        .hash(&mut hasher);
    if let Some(m) = state.primary_selected_meta() {
        1u8.hash(&mut hasher);
        m.primary_path.hash(&mut hasher);
        m.base_name.hash(&mut hasher);
        m.taxon_name.hash(&mut hasher);
        m.subjects
            .first()
            .map(|s| s.latin_name.as_str())
            .filter(|s| !s.is_empty())
            .hash(&mut hasher);
        m.human_verified.hash(&mut hasher);
        (m.rating as u8).hash(&mut hasher);
        m.gps_lat
            .zip(m.gps_lon)
            .map(|(lat, lon)| (lat.to_bits(), lon.to_bits()))
            .hash(&mut hasher);
        m.file_size.hash(&mut hasher);
        std::mem::discriminant(&m.effective_media_kind()).hash(&mut hasher);
        m.date_taken.hash(&mut hasher);
        if let Some(mi) = &m.media_info {
            1u8.hash(&mut hasher);
            mi.duration_ms.hash(&mut hasher);
            mi.width.hash(&mut hasher);
            mi.height.hash(&mut hasher);
            mi.sample_rate.hash(&mut hasher);
            mi.channels.hash(&mut hasher);
            mi.bit_depth.hash(&mut hasher);
            mi.codec.hash(&mut hasher);
            mi.bitrate_kbps.hash(&mut hasher);
        } else {
            0u8.hash(&mut hasher);
        }
    } else {
        0u8.hash(&mut hasher);
    }
    if let Some(table) = state.app_config.plugins.settings.get(plugin_id) {
        1u8.hash(&mut hasher);
        hash_serializable(table, &mut hasher);
    } else {
        0u8.hash(&mut hasher);
    }
    hasher.finish()
}

pub fn invalidate_plugin_slots(plugin_id: &str) {
    let slot_prefix = format!("slot:{plugin_id}:");
    let section_prefix = format!("{plugin_id}:");
    UI_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.slots.retain(|(pid, _), _| pid != plugin_id);
        cache.in_flight.retain(|key| key.0 != plugin_id);
        cache.render_seqs.retain(|key, _| key.0 != plugin_id);
        cache.inputs.retain(|k, _| !k.starts_with(&slot_prefix));
        cache.sliders.retain(|k, _| !k.starts_with(&slot_prefix));
        cache.open_selects.retain(|k| !k.starts_with(&slot_prefix));
        cache
            .combobox_queries
            .retain(|k, _| !k.starts_with(&slot_prefix));
        cache
            .dropdown_scrolls
            .retain(|k, _| !k.starts_with(&slot_prefix));
        cache
            .image_views
            .retain(|k, _| !k.starts_with(&slot_prefix));
        cache
            .collapsed_sections
            .retain(|k| !k.starts_with(&section_prefix));
        cache
            .debounce_seqs
            .retain(|k, _| !k.starts_with(&slot_prefix));
    });
}

/// 失效指定插件的单个 UI 槽位（`slot_id == None` 时等价于 [`invalidate_plugin_slots`]）。
pub fn invalidate_plugin_slot(plugin_id: &str, slot_id: Option<&str>) {
    let Some(sid) = slot_id.map(str::trim).filter(|s| !s.is_empty()) else {
        invalidate_plugin_slots(plugin_id);
        return;
    };
    let slot_prefix = format!("slot:{plugin_id}:{sid}:");
    let section_prefix = format!("{plugin_id}:{sid}:");
    UI_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        let key = (plugin_id.to_string(), sid.to_string());
        cache.slots.remove(&key);
        cache.in_flight.remove(&key);
        cache.render_seqs.remove(&key);
        cache.inputs.retain(|k, _| !k.starts_with(&slot_prefix));
        cache.sliders.retain(|k, _| !k.starts_with(&slot_prefix));
        cache.open_selects.retain(|k| !k.starts_with(&slot_prefix));
        cache
            .combobox_queries
            .retain(|k, _| !k.starts_with(&slot_prefix));
        cache
            .dropdown_scrolls
            .retain(|k, _| !k.starts_with(&slot_prefix));
        cache
            .image_views
            .retain(|k, _| !k.starts_with(&slot_prefix));
        cache
            .collapsed_sections
            .retain(|k| !k.starts_with(&section_prefix));
        cache
            .debounce_seqs
            .retain(|k, _| !k.starts_with(&slot_prefix));
    });
}

/// 将插件推送或拉取到的 `ActionPresentation` 写入渲染缓存。
pub fn apply_pushed_action_presentations(plugin_id: &str, presentations: Vec<ActionPresentation>) {
    UI_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        for pres in presentations {
            cache
                .action_presentations
                .insert((plugin_id.to_string(), pres.action_id.clone()), pres);
        }
    });
}

/// 在插件重载 / `rescan_plugins` 时清空所有动态动作展示覆盖与拉取指纹。
pub fn clear_all_action_presentations() {
    UI_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.action_presentations.clear();
        cache.action_fetch_fp.clear();
        cache.action_fetch_in_flight.clear();
    });
}

/// 将插件清单或 `EmptyState` 声明的图标名统一映射到宿主 `IconName`（缺省回退 `Blocks`）。
pub fn map_plugin_icon(name: Option<&str>) -> IconName {
    match name
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "grid" | "layout_grid" | "layout-grid" => IconName::LayoutGrid,
        "folder" | "folder_open" | "folder-open" => IconName::FolderOpen,
        "folder_tree" | "folder-tree" => IconName::FolderTree,
        "globe" | "map" | "map_pin" | "map-pin" => IconName::Globe,
        "book" | "book_open" | "book-open" | "atlas" => IconName::BookOpen,
        "file_text" | "file-text" | "records" => IconName::FileText,
        "sparkles" | "ai" => IconName::Sparkles,
        "scan" => IconName::Scan,
        "square_dashed" | "square-dashed" => IconName::SquareDashed,
        "square_check" | "square-check" => IconName::SquareCheck,
        "triangle_alert" | "triangle-alert" | "alert" => IconName::TriangleAlert,
        "feather" => IconName::Feather,
        "copy" | "clipboard" => IconName::Copy,
        "check" | "shield_check" | "shield-check" => IconName::Check,
        "shield" => IconName::ShieldCheck,
        "layers" => IconName::Layers,
        "image" => IconName::Image,
        "search" => IconName::Search,
        "sliders" | "sliders_horizontal" | "sliders-horizontal" | "tune" => {
            IconName::SlidersHorizontal
        }
        "download" | "ingest" => IconName::Download,
        "external_link" | "external-link" | "export" => IconName::ExternalLink,
        "tag" | "tags" => IconName::Tag,
        "info" => IconName::Info,
        "eye" => IconName::Eye,
        "settings" => IconName::Settings,
        "trash" | "delete" => IconName::Delete,
        "rotate_cw" | "rotate-cw" | "refresh" => IconName::RotateCw,
        "plus" => IconName::Plus,
        "play" | "audio" => IconName::Play,
        "cpu" => IconName::Cpu,
        "zap" => IconName::Zap,
        "camera" => IconName::Camera,
        _ => IconName::Blocks,
    }
}

/// 主线程 `0ms` 只读读取动作缓存的动态展示覆盖（不触发异步拉取）。
pub fn cached_action_presentation(plugin_id: &str, action_id: &str) -> Option<ActionPresentation> {
    UI_CACHE.with(|c| {
        c.borrow()
            .action_presentations
            .get(&(plugin_id.to_string(), action_id.to_string()))
            .cloned()
    })
}

/// 读取动作当前解析后的动态展示覆盖（主线程 `0ms` 只读缓存；开启 `dynamic_presentation` 且指纹变化时异步拉取）。
pub fn resolved_action_presentation(
    state: &AppState,
    action: &BoundAction,
    cx: &mut Context<AppState>,
) -> Option<ActionPresentation> {
    let pid = &action.plugin_id;
    let aid = &action.decl.id;
    let cached = UI_CACHE.with(|c| {
        c.borrow()
            .action_presentations
            .get(&(pid.clone(), aid.clone()))
            .cloned()
    });

    if action.decl.dynamic_presentation {
        let gen_num = state.plugin_generation;
        let fp = context_fingerprint_from_state(state, pid, "__actions__");
        let need_fetch = UI_CACHE.with(|c| {
            let mut cache = c.borrow_mut();
            let same_fp = cache.action_fetch_fp.get(pid).copied() == Some((gen_num, fp));
            if same_fp || cache.action_fetch_in_flight.contains(pid) {
                false
            } else {
                cache.action_fetch_in_flight.insert(pid.clone());
                true
            }
        });
        if need_fetch {
            let pid_owned = pid.clone();
            let action_ids: Vec<String> = state
                .plugin_manager
                .capabilities()
                .actions
                .iter()
                .filter(|a| a.plugin_id == pid_owned && a.decl.dynamic_presentation)
                .map(|a| a.decl.id.clone())
                .collect();
            if action_ids.is_empty() {
                UI_CACHE.with(|c| {
                    c.borrow_mut().action_fetch_in_flight.remove(&pid_owned);
                });
            } else {
                let ctx_snap = build_ui_context_snapshot(state, &pid_owned, "__actions__");
                let app = cx.entity().clone();
                defer_entity_action(cx, app, move |app, cx| {
                    let mut ticket = app
                        .read(cx)
                        .plugin_runtime
                        .start_action_presentations(&pid_owned, action_ids, ctx_snap);
                    let app_done = app.clone();
                    let pid_done = pid_owned.clone();
                    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                        let res = loop {
                            if let Some(res) = ticket.poll() {
                                break res;
                            }
                            async_cx
                                .background_executor()
                                .timer(Duration::from_millis(16))
                                .await;
                        };
                        UI_CACHE.with(|c| {
                            let mut cache = c.borrow_mut();
                            cache.action_fetch_in_flight.remove(&pid_done);
                            cache
                                .action_fetch_fp
                                .insert(pid_done.clone(), (gen_num, fp));
                            if let Ok(list) = res {
                                for pres in list {
                                    cache
                                        .action_presentations
                                        .insert((pid_done.clone(), pres.action_id.clone()), pres);
                                }
                            }
                        });
                        let _ = async_cx.update(|cx| {
                            app_done.update(cx, |_, cx| cx.notify());
                        });
                    })
                    .detach();
                });
            }
        }
    }

    cached
}

/// 切换插件 `ui.popover` 共享浮层。
pub fn toggle_plugin_popover(
    state: &mut AppState,
    plugin_id: &str,
    slot_id: &str,
    anchor_id: &str,
    placement: PluginPopoverPlacement,
    cx: &mut Context<AppState>,
) {
    let same_open = state.active_plugin_popover.as_ref().is_some_and(|p| {
        p.plugin_id == plugin_id && p.slot_id == slot_id && p.placement == placement
    });
    UI_CACHE.with(|c| c.borrow_mut().open_selects.clear());
    state.close_shell_popovers();
    if same_open {
        cx.notify();
        return;
    }
    let caps = state.plugin_manager.capabilities();
    let binding = caps
        .bindings_for(ExtensionPointId::UiPopover)
        .into_iter()
        .find(|b| {
            b.plugin_id == plugin_id && b.decl.get_str("slot_id").unwrap_or(&b.plugin_id) == slot_id
        });
    let width = binding
        .and_then(|b| b.decl.width())
        .unwrap_or(300.0)
        .clamp(240.0, 360.0);
    let title = binding
        .and_then(|b| b.decl.get_str("title"))
        .map(str::to_string)
        .or_else(|| {
            state
                .plugin_manager
                .registry
                .get(plugin_id)
                .map(|p| p.manifest.name.clone())
        })
        .unwrap_or_else(|| plugin_id.to_string());
    state.active_plugin_popover = Some(ActivePluginPopover {
        plugin_id: plugin_id.to_string(),
        slot_id: slot_id.to_string(),
        title,
        anchor_id: anchor_id.to_string(),
        width,
        placement,
    });
    cx.notify();
}

/// 统一派发来自工作区动作组（`HeaderPrimaryToolbar` / `ActivityRailBottom` / `PreviewBottomHud` /
/// `StatusBarRight` / `GridActionBar` 等）的插件动作。
pub fn dispatch_bound_action(
    state: &mut AppState,
    action: &BoundAction,
    anchor_id: &str,
    placement: PluginPopoverPlacement,
    cx: &mut Context<AppState>,
) {
    if !state.evaluate_visible_when(action.decl.visible_when.as_deref(), false) {
        return;
    }
    if let Some(reason) =
        state.evaluate_action_when_reason(action.decl.effective_enable_when(), false)
    {
        state.set_status_message(format!("{}：{reason}", action.decl.label));
        cx.notify();
        return;
    }
    if let Some(pres) = UI_CACHE.with(|c| {
        c.borrow()
            .action_presentations
            .get(&(action.plugin_id.clone(), action.decl.id.clone()))
            .cloned()
    }) && pres.enabled == Some(false)
    {
        let reason = pres.disabled_reason.as_deref().unwrap_or("当前不可用");
        state.set_status_message(format!("{}：{reason}", action.decl.label));
        cx.notify();
        return;
    }

    if action.decl.effective_kind() == "popover"
        && let Some(pop_slot) = action.decl.popover_slot.as_deref()
    {
        toggle_plugin_popover(state, &action.plugin_id, pop_slot, anchor_id, placement, cx);
        return;
    }

    state.close_shell_popovers();
    let pid = action.plugin_id.clone();
    let aid = action.decl.id.clone();
    let slot_id = action.decl.command.clone().unwrap_or_else(|| aid.clone());
    let ctx_snap = build_ui_context_snapshot(state, &pid, &slot_id);
    let entity = cx.entity().clone();
    defer_entity_action(cx, entity, move |app, cx| {
        dispatch_plugin_click_async(
            app,
            pid,
            slot_id,
            ctx_snap,
            UiEvent::Click { id: aid },
            None,
            "插件动作执行失败",
            cx,
        );
    });
    cx.notify();
}

fn clear_plugin_settings_widget_cache(plugin_id: &str) {
    let cfg_prefix = format!("cfg:{plugin_id}:");
    UI_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.inputs.retain(|k, _| !k.starts_with(&cfg_prefix));
        cache.sliders.retain(|k, _| !k.starts_with(&cfg_prefix));
        cache
            .debounce_seqs
            .retain(|k, _| !k.starts_with(&cfg_prefix));
    });
}

fn is_explicit_user_action(event: &UiEvent) -> bool {
    matches!(
        event,
        UiEvent::Click { .. }
            | UiEvent::TextSubmitted { .. }
            | UiEvent::ToggleChanged { .. }
            | UiEvent::SelectChanged { .. }
            | UiEvent::SliderChanged { .. }
            | UiEvent::TabChanged { .. }
            | UiEvent::RowClick { .. }
            | UiEvent::SearchChanged { .. }
    )
}

fn next_render_seq(plugin_id: &str, slot_id: &str) -> u64 {
    UI_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        let key = (plugin_id.to_string(), slot_id.to_string());
        let next = cache
            .render_seqs
            .get(&key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        cache.render_seqs.insert(key, next);
        next
    })
}

/// 在后台线程启动一次插件 Slot 渲染，并在完成后回到主线程更新缓存、熔断与宿主副作用。
///
/// 整个过程只通过 [`RenderTicket::poll`] 非阻塞轮询，绝不冻结 GPUI 渲染帧。
pub(crate) fn start_slot_render_task(
    app: Entity<AppState>,
    plugin_id: String,
    slot_id: String,
    event: UiEvent,
    cx: &mut gpui_kit::App,
) {
    let seq = next_render_seq(&plugin_id, &slot_id);
    if matches!(&event, UiEvent::Click { id } if id.starts_with("quick_id_hist:")) {
        let prefix = format!("slot:{plugin_id}:{slot_id}:");
        UI_CACHE.with(|c| {
            c.borrow_mut()
                .image_views
                .retain(|k, _| !k.starts_with(&prefix));
        });
    }
    let explicit_action = is_explicit_user_action(&event);
    // 请求发起时刻捕获上下文与 generation/fingerprint；回写时若界面上下文已变化则丢弃过期渲染树。
    let (request_gen, request_fp, request_ctx) = {
        let state = app.read(cx);
        let fp = context_fingerprint_from_state(state, &plugin_id, &slot_id);
        let ctx = build_ui_context_snapshot(state, &plugin_id, &slot_id);
        (state.plugin_generation, fp, ctx)
    };
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let mut ticket = async_cx.update(|cx| {
            let state = app.read(cx);
            state
                .plugin_runtime
                .start_render_slot(&plugin_id, &slot_id, request_ctx, Some(event))
        });
        let outcome = loop {
            if let Some(outcome) = ticket.poll() {
                break outcome;
            }
            async_cx
                .background_executor()
                .timer(Duration::from_millis(16))
                .await;
        };

        let _ = async_cx.update(|cx| {
            let (current_gen, current_fp) = {
                let state = app.read(cx);
                (
                    state.plugin_generation,
                    context_fingerprint_from_state(state, &plugin_id, &slot_id),
                )
            };
            let same_gen = current_gen == request_gen;
            let fresh = same_gen && current_fp == request_fp;
            if fresh || (explicit_action && same_gen) {
                app.update(cx, |state, _| {
                    state
                        .plugin_runtime
                        .note_render_outcome(&plugin_id, &outcome);
                });
            }
            let (maybe_tree, fault_reason, effects) = match outcome {
                UiRenderOutcome::Ok { response, .. } => (response.tree, None, response.effects),
                UiRenderOutcome::Faulted { reason, .. } => (None, Some(reason), Vec::new()),
            };
            let is_latest = UI_CACHE.with(|c| {
                let mut cache = c.borrow_mut();
                let key = (plugin_id.clone(), slot_id.clone());
                let latest = cache.render_seqs.get(&key).copied() == Some(seq);
                if latest {
                    cache.in_flight.remove(&key);
                }
                // 仅最新序号且上下文未变化的渲染结果允许覆盖缓存，避免慢响应把新界面盖回旧树
                if latest && fresh {
                    cache_slot_outcome(
                        &mut cache,
                        key,
                        request_gen,
                        request_fp,
                        maybe_tree,
                        fault_reason,
                        explicit_action,
                    );
                }
                latest
            });
            // 被动渲染（Mount / ContextChanged）若上下文已变则丢弃副作用；
            // 显式用户动作（Click / TextSubmitted 等）即使期间切图/导航，只要插件仍存活仍需应用返回副作用。
            let should_apply_effects = if explicit_action {
                same_gen
            } else {
                is_latest && fresh
            };
            if should_apply_effects && !effects.is_empty() {
                apply_host_effects_for_plugin_slot(
                    app.clone(),
                    Some(plugin_id.as_str()),
                    Some(slot_id.as_str()),
                    effects,
                    None,
                    cx,
                );
            } else if should_apply_effects {
                app.update(cx, |state, _| {
                    state.sync_plugin_settings_if_dirty();
                });
            }
            if is_latest || (explicit_action && same_gen) {
                app.update(cx, |_, cx| cx.notify());
            }
        });
    })
    .detach();
}

/// 缓存未命中或上下文变更时异步调度一次 Slot 渲染（同一 Slot 已有在途请求则去重）。
fn schedule_slot_fetch(cx: &mut Context<AppState>, plugin_id: &str, slot_id: &str, had_prev: bool) {
    let app = cx.entity().clone();
    let pid = plugin_id.to_string();
    let sid = slot_id.to_string();
    let inserted = UI_CACHE.with(|c| c.borrow_mut().in_flight.insert((pid.clone(), sid.clone())));
    if !inserted {
        return;
    }
    defer_entity_action(cx, app, move |app, cx| {
        let event = if had_prev {
            UiEvent::ContextChanged
        } else {
            UiEvent::Mount
        };
        start_slot_render_task(app, pid, sid, event, cx);
    });
}

fn plugin_slot_loading_element(cx: &mut Context<AppState>) -> AnyElement {
    let border = cx.theme().border;
    let tab_bar = cx.theme().tab_bar;
    let muted = cx.theme().muted_foreground;
    let radius = cx.theme().radius;
    h_flex()
        .w_full()
        .p_2()
        .rounded(radius)
        .bg(tab_bar)
        .border(BORDER_WIDTH)
        .border_color(border)
        .items_center()
        .gap_2()
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child("正在加载插件扩展视图…"),
        )
        .into_any_element()
}

/// 更新已渲染的 Slot 缓存并在执行 `UiEvent` 后异步刷新界面（不阻塞主线程）。
fn handle_slot_ui_event(
    cx: &mut Context<AppState>,
    plugin_id: String,
    slot_id: String,
    event: UiEvent,
) {
    let app = cx.entity().clone();
    defer_entity_action(cx, app, move |app, cx| {
        start_slot_render_task(app, plugin_id, slot_id, event, cx);
    });
}

/// 非阻塞渲染插件 Slot（用于中心视图 / 停靠工具面板）：
/// 缓存命中时立即返回；未命中或上下文变化时后台线程渲染，并先展示旧缓存或加载占位。
pub fn render_plugin_slot(
    plugin_id: &str,
    slot_id: &str,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (cached_hit, stale_fallback) = slot_cache_lookup(plugin_id, slot_id, state);
    if let Some(content) = cached_hit {
        if let CachedSlotContent::Ok(node) = &content {
            ensure_ui_node_inputs(node, plugin_id, slot_id, window, cx);
        }
        return render_slot_container(&content, plugin_id, slot_id, state, Some(window), cx);
    }

    schedule_slot_fetch(cx, plugin_id, slot_id, stale_fallback.is_some());

    if let Some(content) = stale_fallback {
        if let CachedSlotContent::Ok(node) = &content {
            ensure_ui_node_inputs(node, plugin_id, slot_id, window, cx);
        }
        return render_slot_container(&content, plugin_id, slot_id, state, Some(window), cx);
    }
    plugin_slot_loading_element(cx)
}

/// `&AppState` 安全渲染插件 Slot（供信息栏 `UiInspectorSection` 等只读视图路径调用）。
///
/// 缓存未命中或上下文变更时在后台线程渲染并在完成后 `cx.notify()`，不阻塞渲染帧。
pub fn render_plugin_slot_view(
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (cached_hit, stale_fallback) = slot_cache_lookup(plugin_id, slot_id, state);
    if let Some(content) = cached_hit {
        if let CachedSlotContent::Ok(node) = &content {
            schedule_missing_input_init(plugin_id, slot_id, node, cx);
        }
        return render_slot_container(&content, plugin_id, slot_id, state, None, cx);
    }

    schedule_slot_fetch(cx, plugin_id, slot_id, stale_fallback.is_some());

    if let Some(content) = stale_fallback {
        if let CachedSlotContent::Ok(node) = &content {
            schedule_missing_input_init(plugin_id, slot_id, node, cx);
        }
        return render_slot_container(&content, plugin_id, slot_id, state, None, cx);
    }
    plugin_slot_loading_element(cx)
}

/// `UiInspectorSection` 等带 `Window` 的只读视图入口：命中缓存后立即为 `TextInput` 初始化原生输入框。
pub fn render_plugin_slot_inspector(
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (cached_hit, stale_fallback) = slot_cache_lookup(plugin_id, slot_id, state);
    if let Some(content) = cached_hit {
        if let CachedSlotContent::Ok(node) = &content {
            ensure_ui_node_inputs(node, plugin_id, slot_id, window, cx);
        }
        return render_slot_container(&content, plugin_id, slot_id, state, Some(window), cx);
    }

    schedule_slot_fetch(cx, plugin_id, slot_id, stale_fallback.is_some());

    if let Some(content) = stale_fallback {
        if let CachedSlotContent::Ok(node) = &content {
            ensure_ui_node_inputs(node, plugin_id, slot_id, window, cx);
        }
        return render_slot_container(&content, plugin_id, slot_id, state, Some(window), cx);
    }
    plugin_slot_loading_element(cx)
}

fn node_has_missing_text_input(node: &UiNode, plugin_id: &str, slot_id: &str) -> bool {
    match node {
        UiNode::VStack { children, .. }
        | UiNode::HStack { children, .. }
        | UiNode::Section { children, .. }
        | UiNode::Grid { children, .. }
        | UiNode::Card { children, .. } => children
            .iter()
            .any(|child| node_has_missing_text_input(child, plugin_id, slot_id)),
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .is_some_and(|t| node_has_missing_text_input(&t.content, plugin_id, slot_id)),
        UiNode::ScrollArea { child, .. } => node_has_missing_text_input(child, plugin_id, slot_id),
        UiNode::Split { left, right, .. } => {
            node_has_missing_text_input(left, plugin_id, slot_id)
                || node_has_missing_text_input(right, plugin_id, slot_id)
        }
        UiNode::TextInput { id, .. } => {
            let cache_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            UI_CACHE.with(|c| !c.borrow().inputs.contains_key(&cache_key))
        }
        UiNode::Combobox { id, .. } => {
            let combo_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            let is_open = UI_CACHE.with(|c| c.borrow().open_selects.contains(&combo_key));
            if !is_open {
                return false;
            }
            let search_key = format!("{combo_key}#search");
            UI_CACHE.with(|c| !c.borrow().inputs.contains_key(&search_key))
        }
        _ => false,
    }
}

/// 无 `Window` 参数的只读视图入口（如旧 `UiInspectorSection` 路径）延迟到下一帧补建 `InputState`。
fn schedule_missing_input_init(
    plugin_id: &str,
    slot_id: &str,
    node: &Arc<UiNode>,
    cx: &mut Context<AppState>,
) {
    if !node_has_missing_text_input(node, plugin_id, slot_id) {
        return;
    }
    let app = cx.entity().clone();
    let pid = plugin_id.to_string();
    let sid = slot_id.to_string();
    let node = node.clone();
    cx.defer(move |cx| {
        let handle = cx
            .window_stack()
            .and_then(|stack| stack.into_iter().next())
            .or_else(|| cx.windows().into_iter().next());
        let Some(handle) = handle else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            let _ = app.update(cx, |_state, cx| {
                ensure_ui_node_inputs(&node, &pid, &sid, window, cx);
                cx.notify();
            });
        });
    });
}

fn cache_slot_outcome(
    cache: &mut PluginUiThreadCache,
    key: (String, String),
    request_gen: u64,
    request_fp: u64,
    maybe_tree: Option<UiNode>,
    fault_reason: Option<String>,
    explicit_action: bool,
) {
    let content = if let Some(reason) = fault_reason {
        CachedSlotContent::Faulted { reason }
    } else if let Some(tree) = maybe_tree {
        CachedSlotContent::Ok(Arc::new(tree))
    } else if explicit_action
        && let Some(CachedSlotRender {
            content: CachedSlotContent::Ok(prev_tree),
            ..
        }) = cache.slots.get(&key)
    {
        CachedSlotContent::Ok(Arc::clone(prev_tree))
    } else {
        CachedSlotContent::Ok(Arc::new(UiNode::Text {
            value: "插件未返回界面内容".into(),
            style: TextStyle::Caption,
            tone: Tone::Muted,
        }))
    };
    cache.slots.insert(
        key,
        CachedSlotRender {
            generation: request_gen,
            context_fingerprint: request_fp,
            content,
        },
    );
}

fn resolve_plugin_modal_title(
    actions: &[BoundAction],
    plugin_name: Option<&str>,
    plugin_id: &str,
    slot_id: &str,
) -> String {
    let open_cmd = format!("open_{slot_id}");
    actions
        .iter()
        .find(|a| {
            a.plugin_id == plugin_id
                && (a.decl.command.as_deref() == Some(slot_id)
                    || a.decl.command.as_deref() == Some(open_cmd.as_str())
                    || a.decl.id == slot_id)
        })
        .map(|a| a.decl.label.clone())
        .or_else(|| plugin_name.map(str::to_string))
        .unwrap_or_else(|| plugin_id.to_string())
}

/// 通用插件模态窗：渲染进程插件自行声明的 `UiNode` 界面。
pub fn render_plugin_modal(
    plugin_id: &str,
    slot_id: &str,
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let scroll = state.plugin_modal_scroll.clone();
    let caps = state.plugin_manager.capabilities();
    let plugin_name = state
        .plugin_manager
        .registry
        .get(plugin_id)
        .map(|p| p.manifest.name.as_str());
    let title = resolve_plugin_modal_title(&caps.actions, plugin_name, plugin_id, slot_id);
    let vp = window.viewport_size();
    let (modal_w, modal_h, fixed_h) = if slot_id == "quick_identify" {
        (
            (f32::from(vp.width) - 48.0).clamp(640.0, 1180.0),
            (f32::from(vp.height) - 48.0).clamp(480.0, 800.0),
            true,
        )
    } else {
        let max_modal_w = if slot_id == "species_correct" {
            520.0
        } else {
            860.0
        };
        let max_modal_h = if slot_id == "species_correct" {
            620.0
        } else {
            660.0
        };
        (
            (f32::from(vp.width) - 64.0).clamp(320.0, max_modal_w),
            (f32::from(vp.height) - 64.0).clamp(280.0, max_modal_h),
            false,
        )
    };
    let close_pid = plugin_id.to_string();
    let content = render_plugin_slot(plugin_id, slot_id, state, window, cx);
    let theme = cx.theme();
    div()
        .id(SharedString::from(format!(
            "plugin-modal-overlay-{plugin_id}-{slot_id}"
        )))
        .when(slot_id == "quick_identify", |d| {
            d.key_context("QuickIdentifyModal")
        })
        .test_support()
        .occlude()
        .absolute()
        .inset_0()
        .bg(theme.overlay)
        .flex()
        .items_center()
        .justify_center()
        .child(
            v_flex()
                .id(SharedString::from(format!(
                    "plugin-modal-card-{plugin_id}-{slot_id}"
                )))
                .test_support()
                .w(px(modal_w))
                .when(fixed_h, |d| d.h(px(modal_h)))
                .when(!fixed_h, |d| d.max_h(px(modal_h)))
                .bg(theme.background)
                .rounded(theme.radius)
                .border(BORDER_WIDTH)
                .border_color(theme.border)
                .shadow(crate::theme::overlay_shadow())
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .h(px(40.))
                        .flex_shrink_0()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .bg(theme.sidebar)
                        .border_b(BORDER_WIDTH)
                        .border_color(theme.border)
                        .child(
                            div()
                                .font_semibold()
                                .text_size(px(TextStyle::Title.font_size_px()))
                                .text_color(theme.foreground)
                                .child(title),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "close-plugin-modal-{plugin_id}-{slot_id}"
                            )))
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .on_click(cx.listener(
                                move |state, _, _, cx| {
                                    // 关闭弹窗时立即清理该插件的全部 Slot 缓存与密文输入框，避免密码残留。
                                    invalidate_plugin_slots(&close_pid);
                                    state.close_active_dialog(cx);
                                },
                            )),
                        ),
                )
                .child(
                    div()
                        .id("plugin-modal-body")
                        .w_full()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .p_4()
                        .child(content),
                ),
        )
        .into_any_element()
}

fn slot_cache_lookup(
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
) -> (Option<CachedSlotContent>, Option<CachedSlotContent>) {
    let fp = context_fingerprint_from_state(state, plugin_id, slot_id);
    let gen_num = state.plugin_generation;
    let key = (plugin_id.to_string(), slot_id.to_string());
    UI_CACHE.with(|c| {
        let cache = c.borrow();
        match cache.slots.get(&key) {
            Some(entry) if entry.generation == gen_num && entry.context_fingerprint == fp => {
                (Some(entry.content.clone()), None)
            }
            Some(entry) => (None, Some(entry.content.clone())),
            None => (None, None),
        }
    })
}

fn render_slot_container(
    content: &CachedSlotContent,
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
    window: Option<&mut Window>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let root_path = format!("{plugin_id}-{slot_id}-root");
    let inner = match content {
        CachedSlotContent::Ok(node) => {
            render_node_inner(node, plugin_id, slot_id, state, window, cx, &root_path)
        }
        CachedSlotContent::Faulted { reason } => {
            render_host_fault_fallback_card(plugin_id, slot_id, reason, cx)
        }
    };
    // 用带 plugin_id + slot_id 的外层容器隔离每个插件槽位的 GPUI ElementId 作用域，
    // 防止多个兄弟槽位（如多个 ui.inspector_section）在滚动/熔断卡等 ID 上冲突。
    div()
        .id(SharedString::from(format!(
            "plugin-slot-{plugin_id}-{slot_id}"
        )))
        .w_full()
        .child(inner)
        .into_any_element()
}

/// 宿主原生渲染的熔断降级卡：重试/禁用按钮仅作用于当前 `plugin_id`，严禁由插件 `UiNode::Button` 伪造。
fn render_host_fault_fallback_card(
    plugin_id: &str,
    slot_id: &str,
    reason: &str,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let sem = semantic_colors(cx);
    let (muted, radius, mono) = {
        let t = cx.theme();
        (t.muted_foreground, t.radius, t.mono_font_family.clone())
    };
    let retry_pid = plugin_id.to_string();
    let disable_pid = plugin_id.to_string();
    div()
        .id("plugin-slot-fallback")
        .test_support()
        .w_full()
        .p_2()
        .rounded(radius)
        .bg(sem.reject.opacity(0.06))
        .border(BORDER_WIDTH)
        .border_color(sem.reject.opacity(0.45))
        .child(
            v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(radius)
                                .bg(sem.reject.opacity(0.14))
                                .border(BORDER_WIDTH)
                                .border_color(sem.reject.opacity(0.45))
                                .text_xs()
                                .font_medium()
                                .text_color(sem.reject)
                                .child("插件异常已熔断"),
                        )
                        .child(
                            div()
                                .font_family(mono)
                                .text_xs()
                                .text_color(muted)
                                .child(plugin_id.to_string()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(TextStyle::Body.font_size_px()))
                        .text_color(muted)
                        .child(reason.to_string()),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!(
                                "host-fault-retry-{plugin_id}-{slot_id}"
                            )))
                            .small()
                            .secondary()
                            .label("重试")
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    let target = retry_pid.clone();
                                    let app = cx.entity().clone();
                                    defer_entity_action(cx, app, move |app, cx| {
                                        app.update(cx, |st, cx| {
                                            st.plugin_runtime.clear_fault(&target);
                                            invalidate_plugin_slots(&target);
                                            cx.notify();
                                        });
                                    });
                                },
                            )),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "host-fault-disable-{plugin_id}-{slot_id}"
                            )))
                            .small()
                            .danger()
                            .label("禁用插件")
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    let target = disable_pid.clone();
                                    let app = cx.entity().clone();
                                    defer_entity_action(cx, app, move |app, cx| {
                                        toggle_plugin_enabled(app, target, false, cx);
                                    });
                                },
                            )),
                        ),
                ),
        )
        .into_any_element()
}

/// 递归扫描 `UiNode` 树，为其中所有 `TextInput` 创建/同步原生 `InputState`（支持中文 IME）。
pub fn ensure_ui_node_inputs(
    node: &UiNode,
    plugin_id: &str,
    slot_id: &str,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    match node {
        UiNode::VStack { children, .. }
        | UiNode::HStack { children, .. }
        | UiNode::Section { children, .. }
        | UiNode::Grid { children, .. }
        | UiNode::Card { children, .. } => {
            for child in children {
                ensure_ui_node_inputs(child, plugin_id, slot_id, window, cx);
            }
        }
        UiNode::Tabs { active, tabs, .. } => {
            if let Some(tab) = tabs
                .iter()
                .find(|t| &t.id == active)
                .or_else(|| tabs.first())
            {
                ensure_ui_node_inputs(&tab.content, plugin_id, slot_id, window, cx);
            }
        }
        UiNode::Combobox {
            id,
            search_placeholder,
            ..
        } => {
            let combo_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            let is_open = UI_CACHE.with(|c| c.borrow().open_selects.contains(&combo_key));
            if is_open {
                let search_key = format!("{combo_key}#search");
                let cur_q = UI_CACHE.with(|c| {
                    c.borrow()
                        .combobox_queries
                        .get(&combo_key)
                        .cloned()
                        .unwrap_or_default()
                });
                let ph = if search_placeholder.trim().is_empty() {
                    "搜索选项…"
                } else {
                    search_placeholder.as_str()
                };
                ensure_cached_input(search_key, ph, &cur_q, false, window, cx, {
                    let ck = combo_key;
                    let pid = plugin_id.to_string();
                    let sid = slot_id.to_string();
                    let nid = id.clone();
                    move |_submitted, query, cx| {
                        UI_CACHE.with(|c| {
                            c.borrow_mut()
                                .combobox_queries
                                .insert(ck.clone(), query.clone());
                        });
                        handle_slot_ui_event(
                            cx,
                            pid.clone(),
                            sid.clone(),
                            UiEvent::SearchChanged {
                                id: nid.clone(),
                                query,
                            },
                        );
                    }
                });
            }
        }
        UiNode::ScrollArea { child, .. } => {
            ensure_ui_node_inputs(child, plugin_id, slot_id, window, cx);
        }
        UiNode::Split { left, right, .. } => {
            ensure_ui_node_inputs(left, plugin_id, slot_id, window, cx);
            ensure_ui_node_inputs(right, plugin_id, slot_id, window, cx);
        }
        UiNode::TextInput {
            id,
            placeholder,
            value,
            secret,
        } => {
            let cache_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            ensure_cached_input(cache_key, placeholder, value, *secret, window, cx, {
                let pid = plugin_id.to_string();
                let sid = slot_id.to_string();
                let nid = id.clone();
                move |submitted, val, cx| {
                    let ev = if submitted {
                        UiEvent::TextSubmitted {
                            id: nid.clone(),
                            value: val,
                        }
                    } else {
                        UiEvent::TextChanged {
                            id: nid.clone(),
                            value: val,
                        }
                    };
                    handle_slot_ui_event(cx, pid.clone(), sid.clone(), ev);
                }
            });
        }
        _ => {}
    }
}

fn ensure_cached_input(
    cache_key: String,
    placeholder: &str,
    current_value: &str,
    secret: bool,
    window: &mut Window,
    cx: &mut Context<AppState>,
    on_commit: impl Fn(bool, String, &mut Context<AppState>) + 'static,
) {
    let existing = UI_CACHE.with(|c| {
        c.borrow()
            .inputs
            .get(&cache_key)
            .map(|entry| (entry.state.clone(), entry.secret, entry.last_synced.clone()))
    });

    if let Some((entity, prev_secret, last_synced)) = existing
        && prev_secret == secret
    {
        // 密文输入框（secret == true）插件通常会回传空字符串避免回显密码；
        // 常规重渲染时严禁借空值清空用户输入（仅在弹窗关闭 / Slot 失效 / 显式重置时清空）。
        let skip_secret_empty_wipe = secret && current_value.is_empty();
        if !skip_secret_empty_wipe && last_synced != current_value {
            if entity.read(cx).value().as_ref() != current_value {
                let val_owned = current_value.to_string();
                entity.update(cx, |inp, cx| inp.set_value(val_owned, window, cx));
            }
            UI_CACHE.with(|c| {
                if let Some(entry) = c.borrow_mut().inputs.get_mut(&cache_key) {
                    entry.last_synced = current_value.to_string();
                }
            });
        }
        return;
    }

    let ph = placeholder.to_string();
    let val = current_value.to_string();
    let input = cx.new(|cx| {
        let mut s = InputState::new(window, cx)
            .default_value(val.clone())
            .placeholder(ph);
        if secret {
            s = s.masked(true);
        }
        s
    });

    let commit_cb = Arc::new(on_commit);
    let key_for_sub = cache_key.clone();
    let sub = cx.subscribe(
        &input,
        move |_, entity, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => {
                let text = entity.read(cx).value().to_string();
                commit_cb(true, text, cx);
            }
            InputEvent::Change => {
                let text = entity.read(cx).value().to_string();
                let seq = UI_CACHE.with(|c| {
                    let mut cache = c.borrow_mut();
                    let next = cache
                        .debounce_seqs
                        .get(&key_for_sub)
                        .copied()
                        .unwrap_or(0)
                        .wrapping_add(1);
                    cache.debounce_seqs.insert(key_for_sub.clone(), next);
                    next
                });
                let cb = Arc::clone(&commit_cb);
                let key_check = key_for_sub.clone();
                cx.spawn(
                    async move |weak: gpui_kit::WeakEntity<AppState>,
                                async_cx: &mut gpui_kit::AsyncApp| {
                        async_cx
                            .background_executor()
                            .timer(Duration::from_millis(180))
                            .await;
                        let latest = UI_CACHE.with(|c| {
                            c.borrow().debounce_seqs.get(&key_check).copied() == Some(seq)
                        });
                        if !latest {
                            return;
                        }
                        let _ = weak.update(async_cx, |_, cx| {
                            cb(false, text, cx);
                        });
                    },
                )
                .detach();
            }
            _ => {}
        },
    );

    UI_CACHE.with(|c| {
        c.borrow_mut().inputs.insert(
            cache_key,
            CachedInput {
                state: input,
                _sub: sub,
                secret,
                last_synced: current_value.to_string(),
            },
        );
    });
}

/// 将声明式 `UiNode` 树渲染为 GPUI 元素（覆盖全部 17 种节点变体，0.5px 边框，最低 12px 字号，零 `·`）。
pub fn render_ui_node(
    node: &UiNode,
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let root_path = format!("{plugin_id}-{slot_id}-root");
    render_node_inner(node, plugin_id, slot_id, state, None, cx, &root_path)
}

fn render_node_inner(
    node: &UiNode,
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
    mut window: Option<&mut Window>,
    cx: &mut Context<AppState>,
    path_id: &str,
) -> AnyElement {
    let sem = semantic_colors(cx);
    let (border, fg, muted, primary, popover, tab_bar, hover_bg, radius, mono) = {
        let t = cx.theme();
        (
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.popover,
            t.tab_bar,
            t.accent,
            t.radius,
            t.mono_font_family.clone(),
        )
    };

    match node {
        UiNode::VStack { gap, children } => v_flex()
            .w_full()
            .gap(px(gap.px()))
            .children(children.iter().enumerate().map(|(i, child)| {
                render_node_inner(
                    child,
                    plugin_id,
                    slot_id,
                    state,
                    window.as_deref_mut(),
                    cx,
                    &format!("{path_id}.v{i}"),
                )
            }))
            .into_any_element(),

        UiNode::HStack {
            gap,
            align,
            children,
        } => {
            let all_inline = !children.is_empty()
                && children
                    .iter()
                    .all(|c| matches!(c, UiNode::Badge { .. } | UiNode::Button { .. }));
            let is_footer_pair = children.len() == 2
                && matches!(children[0], UiNode::Text { .. })
                && matches!(children[1], UiNode::Button { .. } | UiNode::HStack { .. });
            let has_dropdown = children
                .iter()
                .any(|c| matches!(c, UiNode::Combobox { .. } | UiNode::Select { .. }));
            let mut row = h_flex().w_full().gap(px(gap.px()));
            if all_inline {
                row = row.flex_wrap();
            }
            if is_footer_pair {
                row = row.justify_between();
            }
            row = if has_dropdown {
                row.items_start()
            } else {
                match align {
                    Align::Start => row.items_start(),
                    Align::Center => row.items_center(),
                    Align::End => row.items_end(),
                    Align::Stretch => row.items_stretch(),
                }
            };
            row.children(children.iter().enumerate().map(|(i, child)| {
                let rendered = render_node_inner(
                    child,
                    plugin_id,
                    slot_id,
                    state,
                    window.as_deref_mut(),
                    cx,
                    &format!("{path_id}.h{i}"),
                );
                let expand = matches!(
                    child,
                    UiNode::Combobox { .. }
                        | UiNode::Select { .. }
                        | UiNode::Segmented { .. }
                        | UiNode::TextInput { .. }
                );
                if expand {
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(rendered)
                        .into_any_element()
                } else {
                    rendered
                }
            }))
            .into_any_element()
        }

        UiNode::Section {
            title,
            collapsible,
            children,
        } => {
            let sec_key = format!("{plugin_id}:{slot_id}:{path_id}:{title}");
            let collapsed =
                *collapsible && UI_CACHE.with(|c| c.borrow().collapsed_sections.contains(&sec_key));
            let header = h_flex()
                .id(SharedString::from(format!("plugin-sec-{sec_key}")))
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .when(*collapsible, |d| d.cursor_pointer())
                .when(*collapsible, |d| {
                    let key = sec_key.clone();
                    d.on_click(cx.listener(move |_, _, _, cx| {
                        UI_CACHE.with(|c| {
                            let mut cache = c.borrow_mut();
                            if !cache.collapsed_sections.remove(&key) {
                                cache.collapsed_sections.insert(key.clone());
                            }
                        });
                        cx.notify();
                    }))
                })
                .child(
                    div()
                        .text_size(px(13.))
                        .font_semibold()
                        .text_color(fg)
                        .child(title.clone()),
                )
                .when(*collapsible, |d| {
                    d.child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(12.))
                        .text_color(muted),
                    )
                });

            v_flex()
                .w_full()
                .p_2p5()
                .gap_2()
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .child(header)
                .when(!collapsed, |col| {
                    col.child(v_flex().w_full().gap_1p5().children(
                        children.iter().enumerate().map(|(i, child)| {
                            render_node_inner(
                                child,
                                plugin_id,
                                slot_id,
                                state,
                                window.as_deref_mut(),
                                cx,
                                &format!("{path_id}.s{i}"),
                            )
                        }),
                    ))
                })
                .into_any_element()
        }

        UiNode::ScrollArea { max_height, child } => {
            let inner = render_node_inner(
                child,
                plugin_id,
                slot_id,
                state,
                window.as_deref_mut(),
                cx,
                &format!("{path_id}.scroll"),
            );
            div()
                .id(SharedString::from(format!("plugin-scroll-{path_id}")))
                .w_full()
                .overflow_y_scroll()
                .when_some(*max_height, |d, h| d.max_h(px(h.max(60.0))))
                .child(inner)
                .into_any_element()
        }

        UiNode::Split { ratio, left, right } => {
            let r = ratio.clamp(0.15, 0.85);
            h_flex()
                .w_full()
                .gap_2()
                .items_start()
                .child(div().w(relative(r)).min_w(px(0.)).child(render_node_inner(
                    left,
                    plugin_id,
                    slot_id,
                    state,
                    window.as_deref_mut(),
                    cx,
                    &format!("{path_id}.L"),
                )))
                .child(div().flex_1().min_w(px(0.)).child(render_node_inner(
                    right,
                    plugin_id,
                    slot_id,
                    state,
                    window.as_deref_mut(),
                    cx,
                    &format!("{path_id}.R"),
                )))
                .into_any_element()
        }

        UiNode::Divider => div().w_full().h(BORDER_WIDTH).bg(border).into_any_element(),

        UiNode::Text { value, style, tone } => {
            let color = map_text_tone(
                *tone,
                fg,
                muted,
                primary,
                sem.verified,
                sem.review,
                sem.reject,
            );
            let mut el = div()
                .text_size(px(style.font_size_px().max(12.0)))
                .text_color(color);
            if style.is_mono() {
                el = el.font_family(mono);
            }
            if *style == TextStyle::Title {
                el = el.font_semibold();
            }
            el.child(value.clone()).into_any_element()
        }

        UiNode::KeyValue {
            label,
            value,
            mono: use_mono,
        } => h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(muted)
                    .child(label.clone()),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .text_right()
                    .when(*use_mono, |d| d.font_family(mono))
                    .text_color(fg)
                    .child(value.clone()),
            )
            .into_any_element(),

        UiNode::Badge { label, tone } => {
            let accent_col = match tone {
                SemanticTone::Neutral => muted,
                SemanticTone::Accent | SemanticTone::Info => primary,
                SemanticTone::Success => sem.verified,
                SemanticTone::Warning => sem.review,
                SemanticTone::Danger => sem.reject,
            };
            let bg = match tone {
                SemanticTone::Neutral => popover,
                _ => accent_col.opacity(0.14),
            };
            let border_col = match tone {
                SemanticTone::Neutral => border,
                _ => accent_col.opacity(0.45),
            };
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(radius)
                .bg(bg)
                .border(BORDER_WIDTH)
                .border_color(border_col)
                .text_xs()
                .font_medium()
                .text_color(if matches!(tone, SemanticTone::Neutral) {
                    fg
                } else {
                    accent_col
                })
                .child(label.clone())
                .into_any_element()
        }

        UiNode::Progress { value, label } => {
            let (loading, pct) = match value {
                None => (true, 0.0),
                Some(v) => {
                    let scaled = if *v <= 1.0 { *v * 100.0 } else { *v };
                    (false, scaled.clamp(0.0, 100.0))
                }
            };
            v_flex()
                .w_full()
                .gap_1()
                .when_some(label.clone(), |col, text| {
                    col.child(div().text_xs().text_color(muted).child(text))
                })
                .child(
                    Progress::new(SharedString::from(format!("plugin-prog-{path_id}")))
                        .loading(loading)
                        .value(pct),
                )
                .into_any_element()
        }

        UiNode::List { items, empty_text } => {
            if items.is_empty() {
                return div()
                    .w_full()
                    .py_3()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(muted)
                    .child(empty_text.clone())
                    .into_any_element();
            }
            v_flex()
                .w_full()
                .gap_1()
                .children(items.iter().enumerate().map(|(i, item)| {
                    let pid = plugin_id.to_string();
                    let sid = slot_id.to_string();
                    let act = item.action_id.clone();
                    h_flex()
                        .id(SharedString::from(format!(
                            "plugin-list-{path_id}-{i}-{}",
                            item.id
                        )))
                        .w_full()
                        .px_2p5()
                        .py_1p5()
                        .rounded(radius)
                        .bg(popover)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .when_some(act, |row, action_id| {
                            row.cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    handle_slot_ui_event(
                                        cx,
                                        pid.clone(),
                                        sid.clone(),
                                        UiEvent::Click {
                                            id: action_id.clone(),
                                        },
                                    );
                                }))
                        })
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_0p5()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_medium()
                                        .text_color(fg)
                                        .child(item.title.clone()),
                                )
                                .when_some(item.subtitle.clone(), |col, sub| {
                                    col.child(
                                        div().truncate().text_xs().text_color(muted).child(sub),
                                    )
                                }),
                        )
                        .when_some(item.badge.clone(), |row, badge| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(radius)
                                    .bg(tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(border)
                                    .text_xs()
                                    .text_color(muted)
                                    .child(badge),
                            )
                        })
                }))
                .into_any_element()
        }

        UiNode::Image {
            source,
            aspect,
            clickable_action,
            overlays,
        } => {
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let click_act = clickable_action.clone();
            let resolved = resolve_ui_image_source(source, plugin_id, slot_id, state, cx);

            if slot_id == "quick_identify"
                && click_act.is_none()
                && let ResolvedUiImage::Render(render_img) = resolved
            {
                let vp_h = window
                    .as_ref()
                    .map(|w| f32::from(w.viewport_size().height))
                    .unwrap_or(768.0);
                let stage_h = ((vp_h - 48.0).clamp(480.0, 800.0) - 216.0).clamp(300.0, 560.0);
                let img_size = render_img.size(0);
                let natural = (
                    f64::from(u32::from(img_size.width)).max(1.0),
                    f64::from(u32::from(img_size.height)).max(1.0),
                );
                let view_key = format!("slot:{plugin_id}:{slot_id}:{path_id}");
                let view_state = UI_CACHE.with(|c| {
                    c.borrow()
                        .image_views
                        .get(&view_key)
                        .cloned()
                        .unwrap_or_default()
                });
                let (disp_w, disp_h, offset_x, offset_y, _px, _py, can_pan, zoom_pct) =
                    image_view_layout(&view_state, natural, (660.0, f64::from(stage_h)));
                let is_fit = (view_state.zoom - 1.0).abs() < 1e-3;
                let is_one_to_one = view_state.zoom == 0.0;
                let is_dragging = view_state.drag_start.is_some();
                let canvas_bg = viewing_canvas_style(state.app_config.viewing_background, cx).bg;
                let zoom_label = if is_fit {
                    "适应".to_string()
                } else {
                    format!("{zoom_pct}%")
                };

                let entity = cx.entity().clone();
                let vk_prepaint = view_key.clone();
                let vk_scroll = view_key.clone();
                let vk_down = view_key.clone();
                let vk_move = view_key.clone();
                let vk_up = view_key.clone();
                let vk_up_out = view_key.clone();
                let vk_zoom_out = view_key.clone();
                let vk_zoom_reset = view_key.clone();
                let vk_zoom_in = view_key.clone();
                let vk_zoom_1to1 = view_key.clone();
                let overlays_up = overlays.clone();
                let pid_up = pid.clone();
                let sid_up = sid.clone();

                let zoom_bar = h_flex()
                    .id(SharedString::from(format!("plugin-img-bar-{path_id}")))
                    .occlude()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .px_1()
                    .py_0p5()
                    .gap_0p5()
                    .rounded(radius)
                    .bg(popover.opacity(0.92))
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .shadow(floating_toolbar_shadow(cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(render_stage_zoom_btn(
                        SharedString::from(format!("plugin-img-zout-{path_id}")),
                        "−".to_string(),
                        false,
                        cx,
                        move |_, _, _, cx| {
                            UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                let v = cache.image_views.entry(vk_zoom_out.clone()).or_default();
                                image_view_zoom_step_center(v, natural, 1.0 / 1.25);
                            });
                            cx.notify();
                        },
                    ))
                    .child(render_stage_zoom_btn(
                        SharedString::from(format!("plugin-img-zfit-{path_id}")),
                        zoom_label,
                        is_fit,
                        cx,
                        move |_, _, _, cx| {
                            UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                let v = cache.image_views.entry(vk_zoom_reset.clone()).or_default();
                                v.zoom = 1.0;
                                v.pan = (0.0, 0.0);
                            });
                            cx.notify();
                        },
                    ))
                    .child(render_stage_zoom_btn(
                        SharedString::from(format!("plugin-img-zin-{path_id}")),
                        "+".to_string(),
                        false,
                        cx,
                        move |_, _, _, cx| {
                            UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                let v = cache.image_views.entry(vk_zoom_in.clone()).or_default();
                                image_view_zoom_step_center(v, natural, 1.25);
                            });
                            cx.notify();
                        },
                    ))
                    .child(render_stage_zoom_btn(
                        SharedString::from(format!("plugin-img-z1to1-{path_id}")),
                        "1:1".to_string(),
                        is_one_to_one,
                        cx,
                        move |_, _, _, cx| {
                            UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                let v = cache.image_views.entry(vk_zoom_1to1.clone()).or_default();
                                let container = v
                                    .viewport_rect
                                    .map(|(_, _, w, h)| (w.max(1.0), h.max(1.0)))
                                    .unwrap_or((660.0, 480.0));
                                let fit = preview_fit(container, natural);
                                let next_target = if (v.zoom - 1.0).abs() < 1e-3 {
                                    if fit < 0.99 { 0.0 } else { 2.5 }
                                } else if v.zoom == 0.0 {
                                    1.0
                                } else if fit < 0.99 {
                                    0.0
                                } else {
                                    2.5
                                };
                                image_view_set_zoom_target(
                                    v,
                                    natural,
                                    next_target,
                                    (container.0 / 2.0, container.1 / 2.0),
                                );
                            });
                            cx.notify();
                        },
                    ));

                return div()
                    .id(SharedString::from(format!("plugin-img-stage-{path_id}")))
                    .relative()
                    .w_full()
                    .h(px(stage_h))
                    .rounded(radius)
                    .bg(canvas_bg)
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .overflow_hidden()
                    .cursor(if is_dragging {
                        CursorStyle::ClosedHand
                    } else if can_pan {
                        CursorStyle::OpenHand
                    } else {
                        CursorStyle::Arrow
                    })
                    .on_prepaint(move |bounds, _window, cx| {
                        let rect = (
                            f32::from(bounds.origin.x) as f64,
                            f32::from(bounds.origin.y) as f64,
                            f32::from(bounds.size.width) as f64,
                            f32::from(bounds.size.height) as f64,
                        );
                        if rect.2 <= 10.0 || rect.3 <= 10.0 {
                            return;
                        }
                        let changed = UI_CACHE.with(|c| {
                            let mut cache = c.borrow_mut();
                            let v = cache.image_views.entry(vk_prepaint.clone()).or_default();
                            let diff = match v.viewport_rect {
                                Some(cur) => {
                                    (cur.0 - rect.0).abs() >= 1.0
                                        || (cur.1 - rect.1).abs() >= 1.0
                                        || (cur.2 - rect.2).abs() >= 1.0
                                        || (cur.3 - rect.3).abs() >= 1.0
                                }
                                None => true,
                            };
                            if diff {
                                v.viewport_rect = Some(rect);
                            }
                            diff
                        });
                        if changed {
                            entity.update(cx, |_, cx| cx.notify());
                        }
                    })
                    .on_scroll(cx.listener(move |_, event: &gpui_kit::ScrollEvent, _, cx| {
                        cx.stop_propagation();
                        const LINE_TO_PX: f64 = 50.0;
                        let (dx, dy) = match event.delta {
                            gpui_kit::ScrollDelta::Lines(p) => {
                                (f64::from(p.x) * LINE_TO_PX, f64::from(p.y) * LINE_TO_PX)
                            }
                            gpui_kit::ScrollDelta::Pixels(p) => (f64::from(p.x), f64::from(p.y)),
                        };
                        if dx.abs() < 0.01 && dy.abs() < 0.01 {
                            return;
                        }
                        let cursor_win = (
                            f32::from(event.position.x) as f64,
                            f32::from(event.position.y) as f64,
                        );
                        let moved = UI_CACHE.with(|c| {
                            let mut cache = c.borrow_mut();
                            let v = cache.image_views.entry(vk_scroll.clone()).or_default();
                            image_view_apply_wheel(
                                v,
                                natural,
                                (dx, dy),
                                cursor_win,
                                event.modifiers.shift,
                            )
                        });
                        if moved {
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, event: &gpui_kit::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let pos = (
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            );
                            if event.click_count == 2 {
                                UI_CACHE.with(|c| {
                                    let mut cache = c.borrow_mut();
                                    let v = cache.image_views.entry(vk_down.clone()).or_default();
                                    v.drag_start = None;
                                    v.click_down = None;
                                    image_view_toggle_double_click(v, natural, pos);
                                });
                                cx.notify();
                                return;
                            }
                            UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                let v = cache.image_views.entry(vk_down.clone()).or_default();
                                v.click_down = Some(pos);
                                if can_pan {
                                    v.drag_start = Some(pos);
                                }
                            });
                            if can_pan {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(
                        move |_, event: &gpui_kit::MouseMoveEvent, _, cx| {
                            if event.pressed_button != Some(MouseButton::Left) {
                                let had = UI_CACHE.with(|c| {
                                    let mut cache = c.borrow_mut();
                                    cache.image_views.get_mut(&vk_move).is_some_and(|v| {
                                        v.click_down = None;
                                        v.drag_start.take().is_some()
                                    })
                                });
                                if had {
                                    cx.notify();
                                }
                                return;
                            }
                            let cur = (
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            );
                            let moved = UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                cache.image_views.get_mut(&vk_move).is_some_and(|v| {
                                    if v.click_down.is_some_and(|(dx0, dy0)| {
                                        (cur.0 - dx0).hypot(cur.1 - dy0) > 5.0
                                    }) {
                                        v.click_down = None;
                                    }
                                    image_view_apply_drag(v, natural, cur)
                                })
                            });
                            if moved {
                                cx.notify();
                            }
                        },
                    ))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |_, event: &gpui_kit::MouseUpEvent, _, cx| {
                            let up_pos = (
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            );
                            let (had_drag, hit_action) = UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                let Some(v) = cache.image_views.get_mut(&vk_up) else {
                                    return (false, None);
                                };
                                let had = v.drag_start.take().is_some();
                                let clicked = v.click_down.take().filter(|(dx0, dy0)| {
                                    (up_pos.0 - dx0).hypot(up_pos.1 - dy0) <= 5.0
                                });
                                let hit = if clicked.is_some() && !overlays_up.is_empty() {
                                    hit_test_image_overlays(&overlays_up, v, natural, up_pos)
                                } else {
                                    None
                                };
                                (had, hit)
                            });
                            if had_drag {
                                cx.notify();
                            }
                            if let Some(action_id) = hit_action {
                                handle_slot_ui_event(
                                    cx,
                                    pid_up.clone(),
                                    sid_up.clone(),
                                    UiEvent::Click { id: action_id },
                                );
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            let had = UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                cache.image_views.get_mut(&vk_up_out).is_some_and(|v| {
                                    v.click_down = None;
                                    v.drag_start.take().is_some()
                                })
                            });
                            if had {
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(offset_x as f32))
                            .top(px(offset_y as f32))
                            .w(px(disp_w as f32))
                            .h(px(disp_h as f32))
                            .child(
                                img(GpuiImageSource::Render(render_img))
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                            .when(!overlays.is_empty(), |el| {
                                render_image_overlay_boxes(el, overlays, disp_w, disp_h, cx)
                            }),
                    )
                    .child(zoom_bar)
                    .into_any_element();
            }

            let ref_w = if slot_id == "quick_identify" {
                360.0
            } else {
                220.0
            };
            let (min_h, max_h) = if slot_id == "quick_identify" {
                (200.0, 420.0)
            } else {
                (60.0, 280.0)
            };
            let box_h = aspect
                .map(|a| (ref_w / a.max(0.25)).clamp(min_h, max_h))
                .unwrap_or(if slot_id == "quick_identify" {
                    300.0
                } else {
                    140.0
                });

            let content = match resolved {
                ResolvedUiImage::Path(path) => img(path)
                    .w_full()
                    .h(px(box_h))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                ResolvedUiImage::Render(render_img) => img(GpuiImageSource::Render(render_img))
                    .w_full()
                    .h(px(box_h))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                ResolvedUiImage::Missing(label) => div()
                    .w_full()
                    .h(px(box_h.min(180.0)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(muted)
                    .child(label)
                    .into_any_element(),
            };

            div()
                .id(SharedString::from(format!("plugin-img-{path_id}")))
                .w_full()
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .overflow_hidden()
                .when_some(click_act, |el, act_id| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            handle_slot_ui_event(
                                cx,
                                pid.clone(),
                                sid.clone(),
                                UiEvent::Click { id: act_id.clone() },
                            );
                        }))
                })
                .child(content)
                .into_any_element()
        }

        UiNode::Button {
            id,
            label,
            variant,
            disabled,
        } => {
            let btn_id = SharedString::from(format!("plugin-btn-{plugin_id}-{slot_id}-{id}"));
            let mut btn = Button::new(btn_id)
                .small()
                .disabled(*disabled)
                .label(label.clone());
            btn = match variant {
                ButtonVariant::Primary => btn.primary(),
                ButtonVariant::Secondary => btn.secondary().outline(),
                ButtonVariant::Ghost => btn.ghost(),
                ButtonVariant::Danger => btn.danger(),
            };
            let raw_id = id.clone();
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            btn.on_click(cx.listener(move |_, _, _, cx| {
                // 插件返回的按钮一律仅派发为常规 UiEvent::Click，绝不解释宿主特权前缀。
                handle_slot_ui_event(
                    cx,
                    pid.clone(),
                    sid.clone(),
                    UiEvent::Click { id: raw_id.clone() },
                );
            }))
            .into_any_element()
        }

        UiNode::Toggle { id, label, checked } => {
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let nid = id.clone();
            let app = cx.entity().clone();
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(13.))
                        .text_color(fg)
                        .child(label.clone()),
                )
                .child(
                    Switch::new(SharedString::from(format!(
                        "plugin-toggle-{pid}-{sid}-{nid}"
                    )))
                    .small()
                    .checked(*checked)
                    .on_change(move |val, _window, cx| {
                        let next = *val;
                        let pid_c = pid.clone();
                        let sid_c = sid.clone();
                        let nid_c = nid.clone();
                        let app_c = app.clone();
                        start_slot_render_task(
                            app_c,
                            pid_c,
                            sid_c,
                            UiEvent::ToggleChanged {
                                id: nid_c,
                                checked: next,
                            },
                            cx,
                        );
                    }),
                )
                .into_any_element()
        }

        UiNode::Select {
            id,
            label,
            value,
            options,
        } => {
            let select_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            let is_open = UI_CACHE.with(|c| c.borrow().open_selects.contains(&select_key));
            let current_label = options
                .iter()
                .find(|o| &o.value == value)
                .map(|o| o.label.clone())
                .unwrap_or_else(|| value.clone());
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let nid = id.clone();

            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_xs().text_color(muted).child(label.clone()))
                        .child(
                            h_flex()
                                .id(SharedString::from(format!("plugin-sel-btn-{select_key}")))
                                .px_2()
                                .py_1()
                                .rounded(radius)
                                .bg(popover)
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .items_center()
                                .gap_1p5()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener({
                                    let k = select_key.clone();
                                    move |_, _, _, cx| {
                                        UI_CACHE.with(|c| {
                                            toggle_open_dropdown(
                                                &mut c.borrow_mut().open_selects,
                                                &k,
                                            );
                                        });
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(fg)
                                        .child(current_label),
                                )
                                .child(
                                    Icon::new(if is_open {
                                        IconName::ChevronUp
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .size(px(12.))
                                    .text_color(muted),
                                ),
                        ),
                )
                .when(is_open, |col| {
                    let scroll_handle = UI_CACHE.with(|c| {
                        c.borrow_mut()
                            .dropdown_scrolls
                            .entry(select_key.clone())
                            .or_insert_with(ScrollHandle::new)
                            .clone()
                    });
                    let opt_count = options.len();
                    let list_h = if opt_count == 0 {
                        28.0
                    } else {
                        (opt_count as f32 * 26.0 + opt_count.saturating_sub(1) as f32 * 2.0)
                            .min(168.0)
                    };
                    col.child(
                        v_flex()
                            .w_full()
                            .p_1()
                            .rounded(radius)
                            .bg(popover)
                            .border(BORDER_WIDTH)
                            .border_color(border)
                            .overflow_hidden()
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(list_h))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "plugin-sel-list-{select_key}"
                                            )))
                                            .size_full()
                                            .overflow_y_scroll()
                                            .track_scroll(&scroll_handle)
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .flex_shrink_0()
                                                    .pr_2()
                                                    .gap_0p5()
                                                    .children(options.iter().enumerate().map(
                                                        |(i, opt)| {
                                                            let selected = &opt.value == value;
                                                            let opt_val = opt.value.clone();
                                                            let k = select_key.clone();
                                                            let pid_c = pid.clone();
                                                            let sid_c = sid.clone();
                                                            let nid_c = nid.clone();
                                                            h_flex()
                                                            .id(SharedString::from(format!(
                                                                "plugin-sel-opt-{select_key}-{i}"
                                                            )))
                                                            .w_full()
                                                            .h(px(26.))
                                                            .flex_shrink_0()
                                                            .px_2()
                                                            .rounded(radius)
                                                            .items_center()
                                                            .justify_between()
                                                            .gap_1()
                                                            .cursor_pointer()
                                                            .when(selected, |r| {
                                                                r.bg(primary.opacity(0.14))
                                                            })
                                                            .when(!selected, |r| {
                                                                r.hover(move |s| s.bg(hover_bg))
                                                            })
                                                            .on_click(cx.listener(
                                                                move |_, _, _, cx| {
                                                                    UI_CACHE.with(|c| {
                                                                        c.borrow_mut()
                                                                            .open_selects
                                                                            .remove(&k);
                                                                    });
                                                                    handle_slot_ui_event(
                                                                        cx,
                                                                        pid_c.clone(),
                                                                        sid_c.clone(),
                                                                        UiEvent::SelectChanged {
                                                                            id: nid_c.clone(),
                                                                            value: opt_val.clone(),
                                                                        },
                                                                    );
                                                                },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .min_w(px(0.))
                                                                    .truncate()
                                                                    .text_xs()
                                                                    .text_color(if selected {
                                                                        primary
                                                                    } else {
                                                                        fg
                                                                    })
                                                                    .child(opt.label.clone()),
                                                            )
                                                            .when(selected, |r| {
                                                                r.child(
                                                                    Icon::new(IconName::Check)
                                                                        .size(px(12.))
                                                                        .flex_shrink_0()
                                                                        .text_color(primary),
                                                                )
                                                            })
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(Scrollbar::vertical(&scroll_handle)),
                            ),
                    )
                })
                .into_any_element()
        }

        UiNode::Slider {
            id,
            label,
            value,
            min,
            max,
            step,
        } => {
            let slider_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            let slider_entity = ensure_cached_slider(
                slider_key,
                *value,
                *min,
                *max,
                *step,
                window.as_deref_mut(),
                cx,
                {
                    let pid = plugin_id.to_string();
                    let sid = slot_id.to_string();
                    let nid = id.clone();
                    move |val, cx| {
                        handle_slot_ui_event(
                            cx,
                            pid.clone(),
                            sid.clone(),
                            UiEvent::SliderChanged {
                                id: nid.clone(),
                                value: val,
                            },
                        );
                    }
                },
            );
            let live_val = slider_entity.read(cx).value().start();
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().text_color(muted).child(label.clone()))
                        .child(
                            div()
                                .font_family(mono)
                                .text_xs()
                                .text_color(fg)
                                .child(format!("{live_val:.2}")),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .child(Slider::new(&slider_entity).horizontal()),
                )
                .into_any_element()
        }

        UiNode::TextInput {
            id,
            placeholder,
            value,
            secret,
        } => {
            let cache_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            let cached_input =
                UI_CACHE.with(|c| c.borrow().inputs.get(&cache_key).map(|e| e.state.clone()));
            if let Some(input) = cached_input {
                div()
                    .w_full()
                    .child(Input::new(&input).small().w_full())
                    .into_any_element()
            } else {
                let shown = if value.is_empty() {
                    placeholder.clone()
                } else if *secret {
                    "••••••••".to_string()
                } else {
                    value.clone()
                };
                div()
                    .w_full()
                    .px_2p5()
                    .py_1()
                    .rounded(radius)
                    .bg(popover)
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .text_xs()
                    .text_color(if value.is_empty() { muted } else { fg })
                    .child(shown)
                    .into_any_element()
            }
        }

        UiNode::Segmented {
            id,
            value,
            options,
            disabled_options,
        } => {
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let nid = id.clone();
            h_flex()
                .w_full()
                .h(px(28.))
                .p(px(2.))
                .gap(px(2.))
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .children(options.iter().enumerate().map(|(oi, opt)| {
                    let disabled_entry = disabled_options.iter().find(|d| d.value == opt.value);
                    let is_disabled = disabled_entry.is_some();
                    let disabled_reason = disabled_entry.and_then(|d| d.reason.clone());
                    let active = !is_disabled && &opt.value == value;
                    let opt_val = opt.value.clone();
                    let pid_c = pid.clone();
                    let sid_c = sid.clone();
                    let nid_c = nid.clone();
                    let item = h_flex()
                        .id(SharedString::from(format!("plugin-seg-{path_id}-{oi}")))
                        .flex_1()
                        .min_w(px(44.))
                        .h_full()
                        .px_2()
                        .rounded(px(2.))
                        .border(BORDER_WIDTH)
                        .border_color(if active { border } else { border.opacity(0.0) })
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .when(is_disabled, |d| {
                            d.opacity(0.42).text_color(muted).cursor_default()
                        })
                        .when(!is_disabled, |d| d.cursor_pointer())
                        .when(active, |d| d.bg(popover).font_medium().text_color(fg))
                        .when(!active && !is_disabled, |d| {
                            d.text_color(muted).hover(move |s| s.text_color(fg))
                        })
                        .when(!is_disabled, |d| {
                            d.on_click(cx.listener(move |_, _, _, cx| {
                                handle_slot_ui_event(
                                    cx,
                                    pid_c.clone(),
                                    sid_c.clone(),
                                    UiEvent::SelectChanged {
                                        id: nid_c.clone(),
                                        value: opt_val.clone(),
                                    },
                                );
                            }))
                        })
                        .when_some(disabled_reason, |d, tip| {
                            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        });
                    item.child(div().truncate().child(opt.label.clone()))
                }))
                .into_any_element()
        }

        UiNode::Combobox {
            id,
            label,
            value,
            placeholder,
            options,
            clearable,
            ..
        } => {
            let combo_key = format!("slot:{plugin_id}:{slot_id}:{id}");
            let is_open = UI_CACHE.with(|c| c.borrow().open_selects.contains(&combo_key));
            let query = UI_CACHE.with(|c| {
                c.borrow()
                    .combobox_queries
                    .get(&combo_key)
                    .cloned()
                    .unwrap_or_default()
            });
            let search_key = format!("{combo_key}#search");
            let search_input =
                UI_CACHE.with(|c| c.borrow().inputs.get(&search_key).map(|e| e.state.clone()));
            let current_label = options
                .iter()
                .find(|o| &o.value == value)
                .map(|o| o.label.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| (!value.is_empty()).then(|| value.clone()))
                .unwrap_or_else(|| {
                    if placeholder.trim().is_empty() {
                        "请选择…".to_string()
                    } else {
                        placeholder.clone()
                    }
                });
            let has_val = !value.is_empty();
            let q_lower = query.trim().to_ascii_lowercase();
            let filtered: Vec<_> = options
                .iter()
                .filter(|o| {
                    q_lower.is_empty()
                        || o.label.to_ascii_lowercase().contains(&q_lower)
                        || o.value.to_ascii_lowercase().contains(&q_lower)
                })
                .collect();
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let nid = id.clone();

            let has_label = !label.trim().is_empty();
            let trigger_btn = h_flex()
                .id(SharedString::from(format!("plugin-combo-btn-{combo_key}")))
                .when(!has_label, |d| d.w_full().min_w(px(0.)))
                .when(has_label, |d| d.min_w(px(136.)).max_w(px(220.)))
                .h(px(28.))
                .px_2p5()
                .rounded(radius)
                .bg(popover)
                .border(BORDER_WIDTH)
                .border_color(if is_open {
                    primary.opacity(0.55)
                } else {
                    border
                })
                .items_center()
                .justify_between()
                .gap_1p5()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener({
                    let k = combo_key.clone();
                    move |_, _, _, cx| {
                        UI_CACHE.with(|c| {
                            toggle_open_dropdown(&mut c.borrow_mut().open_selects, &k);
                        });
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(if has_val { fg } else { muted })
                        .child(current_label),
                )
                .when(*clearable && has_val, |row| {
                    let k_clr = combo_key.clone();
                    let pid_clr = pid.clone();
                    let sid_clr = sid.clone();
                    let nid_clr = nid.clone();
                    row.child(
                        div()
                            .id(SharedString::from(format!("plugin-combo-clr-{combo_key}")))
                            .flex_shrink_0()
                            .size(px(16.))
                            .rounded(px(2.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(tab_bar))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                UI_CACHE.with(|c| {
                                    let mut cache = c.borrow_mut();
                                    cache.open_selects.remove(&k_clr);
                                    cache.combobox_queries.remove(&k_clr);
                                    cache.inputs.remove(&format!("{k_clr}#search"));
                                });
                                handle_slot_ui_event(
                                    cx,
                                    pid_clr.clone(),
                                    sid_clr.clone(),
                                    UiEvent::SelectChanged {
                                        id: nid_clr.clone(),
                                        value: String::new(),
                                    },
                                );
                            }))
                            .child(Icon::new(IconName::Close).size(px(10.)).text_color(muted)),
                    )
                })
                .child(
                    Icon::new(if is_open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .size(px(12.))
                    .text_color(muted),
                );

            v_flex()
                .w_full()
                .gap_1()
                .child(if has_label {
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_xs().text_color(muted).child(label.clone()))
                        .child(trigger_btn)
                        .into_any_element()
                } else {
                    trigger_btn.into_any_element()
                })
                .when(is_open, |col| {
                    let scroll_handle = UI_CACHE.with(|c| {
                        c.borrow_mut()
                            .dropdown_scrolls
                            .entry(combo_key.clone())
                            .or_insert_with(ScrollHandle::new)
                            .clone()
                    });
                    let shown_count = filtered.len().min(200);
                    let list_h = if shown_count == 0 {
                        28.0
                    } else {
                        (shown_count as f32 * 26.0 + shown_count.saturating_sub(1) as f32 * 2.0)
                            .min(150.0)
                    };
                    col.child(
                        v_flex()
                            .w_full()
                            .p_1p5()
                            .gap_1()
                            .rounded(radius)
                            .bg(popover)
                            .border(BORDER_WIDTH)
                            .border_color(border)
                            .overflow_hidden()
                            .when_some(search_input, |panel, inp| {
                                panel.child(Input::new(&inp).small().w_full())
                            })
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(list_h))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "plugin-combo-list-{combo_key}"
                                            )))
                                            .size_full()
                                            .overflow_y_scroll()
                                            .track_scroll(&scroll_handle)
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .flex_shrink_0()
                                                    .pr_2()
                                                    .gap_0p5()
                                                    .when(shown_count == 0, |list| {
                                                        list.child(
                                                            div()
                                                                .h(px(26.))
                                                                .flex_shrink_0()
                                                                .px_2()
                                                                .flex()
                                                                .items_center()
                                                                .text_xs()
                                                                .text_color(muted)
                                                                .child("无匹配项"),
                                                        )
                                                    })
                                                    .children(
                                                        filtered
                                                            .into_iter()
                                                            .take(200)
                                                            .enumerate()
                                                            .map(|(i, opt)| {
                                                                let selected = &opt.value == value;
                                                                let opt_val = opt.value.clone();
                                                                let k = combo_key.clone();
                                                                let pid_c = pid.clone();
                                                                let sid_c = sid.clone();
                                                                let nid_c = nid.clone();
                                                                h_flex()
                                                                    .id(SharedString::from(
                                                                        format!(
                                                                            "plugin-combo-opt-{combo_key}-{i}"
                                                                        ),
                                                                    ))
                                                                    .w_full()
                                                                    .h(px(26.))
                                                                    .flex_shrink_0()
                                                                    .px_2()
                                                                    .rounded(radius)
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_1()
                                                                    .cursor_pointer()
                                                                    .when(selected, |r| {
                                                                        r.bg(primary.opacity(0.14))
                                                                    })
                                                                    .when(!selected, |r| {
                                                                        r.hover(move |s| {
                                                                            s.bg(hover_bg)
                                                                        })
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |_, _, _, cx| {
                                                                            UI_CACHE.with(|c| {
                                                                                let mut cache =
                                                                                    c.borrow_mut();
                                                                                cache
                                                                                    .open_selects
                                                                                    .remove(&k);
                                                                                cache
                                                                                    .combobox_queries
                                                                                    .remove(&k);
                                                                                cache.inputs.remove(
                                                                                    &format!(
                                                                                        "{k}#search"
                                                                                    ),
                                                                                );
                                                                            });
                                                                            handle_slot_ui_event(
                                                                                cx,
                                                                                pid_c.clone(),
                                                                                sid_c.clone(),
                                                                                UiEvent::SelectChanged {
                                                                                    id: nid_c
                                                                                        .clone(),
                                                                                    value: opt_val
                                                                                        .clone(),
                                                                                },
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        div()
                                                                            .min_w(px(0.))
                                                                            .truncate()
                                                                            .text_xs()
                                                                            .text_color(if selected {
                                                                                primary
                                                                            } else {
                                                                                fg
                                                                            })
                                                                            .child(opt.label.clone()),
                                                                    )
                                                                    .when(selected, |r| {
                                                                        r.child(
                                                                            Icon::new(
                                                                                IconName::Check,
                                                                            )
                                                                            .size(px(12.))
                                                                            .flex_shrink_0()
                                                                            .text_color(primary),
                                                                        )
                                                                    })
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .child(Scrollbar::vertical(&scroll_handle)),
                            ),
                    )
                })
                .into_any_element()
        }

        UiNode::Tabs { id, active, tabs } => {
            if tabs.is_empty() {
                return div().into_any_element();
            }
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let nid = id.clone();
            let selected_tab = tabs.iter().find(|t| &t.id == active).unwrap_or(&tabs[0]);
            let tab_bar_row = h_flex()
                .w_full()
                .gap_1()
                .pb_1()
                .border_b(BORDER_WIDTH)
                .border_color(border)
                .children(tabs.iter().enumerate().map(|(ti, tab)| {
                    let is_active = tab.id == selected_tab.id;
                    let tid = tab.id.clone();
                    let pid_c = pid.clone();
                    let sid_c = sid.clone();
                    let nid_c = nid.clone();
                    h_flex()
                        .id(SharedString::from(format!("plugin-tab-{path_id}-{ti}")))
                        .px_2()
                        .py_1()
                        .rounded(radius)
                        .border(BORDER_WIDTH)
                        .border_color(if is_active {
                            primary.opacity(0.45)
                        } else {
                            border.opacity(0.0)
                        })
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_xs()
                        .when(is_active, |d| {
                            d.bg(primary.opacity(0.12))
                                .font_medium()
                                .text_color(primary)
                        })
                        .when(!is_active, |d| {
                            d.text_color(muted)
                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            handle_slot_ui_event(
                                cx,
                                pid_c.clone(),
                                sid_c.clone(),
                                UiEvent::TabChanged {
                                    id: nid_c.clone(),
                                    tab_id: tid.clone(),
                                },
                            );
                        }))
                        .child(tab.label.clone())
                        .when_some(tab.badge.clone(), |row, badge| {
                            row.child(
                                div()
                                    .px_1()
                                    .rounded(px(2.))
                                    .bg(tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(border)
                                    .text_xs()
                                    .text_color(muted)
                                    .child(badge),
                            )
                        })
                }));

            let content_el = render_node_inner(
                &selected_tab.content,
                plugin_id,
                slot_id,
                state,
                window,
                cx,
                &format!("{path_id}.tab.{}", selected_tab.id),
            );
            v_flex()
                .w_full()
                .gap_2()
                .child(tab_bar_row)
                .child(content_el)
                .into_any_element()
        }

        UiNode::Grid {
            columns,
            gap,
            children,
        } => {
            let cols = (*columns).clamp(1, 6) as usize;
            let gap_px = px(gap.px());
            let mut rows_els: Vec<AnyElement> = Vec::new();
            for (row_idx, chunk) in children.chunks(cols).enumerate() {
                let mut cells: Vec<AnyElement> = Vec::with_capacity(cols);
                for (col_idx, child) in chunk.iter().enumerate() {
                    cells.push(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(render_node_inner(
                                child,
                                plugin_id,
                                slot_id,
                                state,
                                window.as_deref_mut(),
                                cx,
                                &format!("{path_id}.g{row_idx}_{col_idx}"),
                            ))
                            .into_any_element(),
                    );
                }
                while cells.len() < cols {
                    cells.push(div().flex_1().min_w(px(0.)).into_any_element());
                }
                rows_els.push(
                    h_flex()
                        .w_full()
                        .gap(gap_px)
                        .items_stretch()
                        .children(cells)
                        .into_any_element(),
                );
            }
            v_flex()
                .w_full()
                .gap(gap_px)
                .children(rows_els)
                .into_any_element()
        }

        UiNode::Card {
            id,
            title,
            subtitle,
            badges,
            clickable_action,
            active,
            children,
        } => {
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let click_act = clickable_action.clone();
            v_flex()
                .id(SharedString::from(format!("plugin-card-{path_id}-{id}")))
                .w_full()
                .p_2()
                .gap_1p5()
                .rounded(radius)
                .bg(if *active {
                    primary.opacity(0.10)
                } else {
                    popover
                })
                .border(BORDER_WIDTH)
                .border_color(if *active {
                    primary.opacity(0.55)
                } else {
                    border
                })
                .when_some(click_act, |card, act_id| {
                    card.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            handle_slot_ui_event(
                                cx,
                                pid.clone(),
                                sid.clone(),
                                UiEvent::Click { id: act_id.clone() },
                            );
                        }))
                })
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_0p5()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_medium()
                                        .text_color(fg)
                                        .child(title.clone()),
                                )
                                .when_some(subtitle.clone(), |col, sub| {
                                    col.child(
                                        div().truncate().text_xs().text_color(muted).child(sub),
                                    )
                                }),
                        )
                        .when(!badges.is_empty(), |row| {
                            row.child(
                                h_flex().flex_shrink_0().gap_1().children(
                                    badges
                                        .iter()
                                        .map(|b| render_plugin_badge(&b.label, b.tone, cx)),
                                ),
                            )
                        }),
                )
                .when(!children.is_empty(), |card| {
                    card.children(children.iter().enumerate().map(|(ci, child)| {
                        render_node_inner(
                            child,
                            plugin_id,
                            slot_id,
                            state,
                            window.as_deref_mut(),
                            cx,
                            &format!("{path_id}.c{ci}"),
                        )
                    }))
                })
                .into_any_element()
        }

        UiNode::Table {
            id,
            columns,
            rows,
            empty_text,
            selectable,
        } => {
            if rows.is_empty() {
                let text = if empty_text.trim().is_empty() {
                    "暂无数据"
                } else {
                    empty_text.as_str()
                };
                return div()
                    .w_full()
                    .py_3()
                    .rounded(radius)
                    .bg(tab_bar)
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(muted)
                    .child(text.to_string())
                    .into_any_element();
            }
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            let nid = id.clone();
            v_flex()
                .w_full()
                .rounded(radius)
                .bg(popover)
                .border(BORDER_WIDTH)
                .border_color(border)
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .bg(tab_bar)
                        .border_b(BORDER_WIDTH)
                        .border_color(border)
                        .children(columns.iter().map(|col| {
                            let mut cell = div()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .font_medium()
                                .text_color(muted);
                            if let Some(w) = col.width_px {
                                cell = cell.w(px(w.max(32.0))).flex_shrink_0();
                            } else {
                                cell = cell.flex_1();
                            }
                            cell.child(col.label.clone())
                        })),
                )
                .children(rows.iter().enumerate().map(|(ri, row)| {
                    let row_id = row.id.clone();
                    let pid_c = pid.clone();
                    let sid_c = sid.clone();
                    let nid_c = nid.clone();
                    h_flex()
                        .id(SharedString::from(format!(
                            "plugin-tbl-row-{path_id}-{ri}-{}",
                            row.id
                        )))
                        .w_full()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .when(ri > 0, |r| r.border_t(BORDER_WIDTH).border_color(border))
                        .when(*selectable, |r| {
                            r.cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    handle_slot_ui_event(
                                        cx,
                                        pid_c.clone(),
                                        sid_c.clone(),
                                        UiEvent::RowClick {
                                            id: nid_c.clone(),
                                            row_id: row_id.clone(),
                                        },
                                    );
                                }))
                        })
                        .children(columns.iter().enumerate().map(|(ci, col)| {
                            let val = row.cells.get(ci).cloned().unwrap_or_default();
                            let mut cell = div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(13.))
                                .text_color(fg);
                            if col.mono {
                                cell = cell.font_family(mono.clone());
                            }
                            if let Some(w) = col.width_px {
                                cell = cell.w(px(w.max(32.0))).flex_shrink_0();
                            } else {
                                cell = cell.flex_1();
                            }
                            cell.child(val)
                        }))
                        .when_some(row.badge.clone(), |r, b| {
                            r.child(render_plugin_badge(&b.label, b.tone, cx))
                        })
                }))
                .into_any_element()
        }

        UiNode::EmptyState {
            icon,
            title,
            description,
            action,
        } => {
            let pid = plugin_id.to_string();
            let sid = slot_id.to_string();
            v_flex()
                .w_full()
                .px_6()
                .py_8()
                .gap_2()
                .items_center()
                .justify_center()
                .rounded(radius)
                .bg(tab_bar.opacity(0.6))
                .border(BORDER_WIDTH)
                .border_color(border)
                .child(
                    Icon::new(map_plugin_icon(icon.as_deref()))
                        .size(px(22.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_medium()
                        .text_color(fg)
                        .child(title.clone()),
                )
                .when_some(description.clone(), |col, desc| {
                    col.child(div().text_xs().text_color(muted).child(desc))
                })
                .when_some(action.clone(), |col, act| {
                    let mut btn = Button::new(SharedString::from(format!(
                        "plugin-empty-act-{path_id}-{}",
                        act.id
                    )))
                    .small()
                    .label(act.label);
                    btn = match act.variant {
                        ButtonVariant::Primary => btn.primary(),
                        ButtonVariant::Secondary => btn.secondary().outline(),
                        ButtonVariant::Ghost => btn.ghost(),
                        ButtonVariant::Danger => btn.danger(),
                    };
                    let aid = act.id;
                    col.child(
                        div()
                            .mt_1()
                            .child(btn.on_click(cx.listener(move |_, _, _, cx| {
                                handle_slot_ui_event(
                                    cx,
                                    pid.clone(),
                                    sid.clone(),
                                    UiEvent::Click { id: aid.clone() },
                                );
                            }))),
                    )
                })
                .into_any_element()
        }
    }
}

fn render_plugin_badge(label: &str, tone: SemanticTone, cx: &mut Context<AppState>) -> AnyElement {
    let sem = semantic_colors(cx);
    let (border, fg, muted, primary, popover, radius) = {
        let t = cx.theme();
        (
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.popover,
            t.radius,
        )
    };
    let accent_col = match tone {
        SemanticTone::Neutral => muted,
        SemanticTone::Accent | SemanticTone::Info => primary,
        SemanticTone::Success => sem.verified,
        SemanticTone::Warning => sem.review,
        SemanticTone::Danger => sem.reject,
    };
    let bg = match tone {
        SemanticTone::Neutral => popover,
        _ => accent_col.opacity(0.14),
    };
    let border_col = match tone {
        SemanticTone::Neutral => border,
        _ => accent_col.opacity(0.45),
    };
    div()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.))
        .rounded(radius)
        .bg(bg)
        .border(BORDER_WIDTH)
        .border_color(border_col)
        .text_xs()
        .font_medium()
        .text_color(if matches!(tone, SemanticTone::Neutral) {
            fg
        } else {
            accent_col
        })
        .child(label.to_string())
        .into_any_element()
}

/// 渲染插件声明的 `ui.popover` 浮层容器（点击外部或 Esc 自动关闭）。
pub fn render_plugin_popover_overlay(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let pop = state.active_plugin_popover.clone()?;
    if !state.plugin_manager.is_plugin_enabled(&pop.plugin_id) {
        return None;
    }
    let content = render_plugin_slot(&pop.plugin_id, &pop.slot_id, state, window, cx);
    let (bg, border, fg, sidebar, radius) = {
        let t = cx.theme();
        (t.popover, t.border, t.foreground, t.sidebar, t.radius)
    };

    let mut card = v_flex()
        .id(SharedString::from(format!(
            "plugin-popover-card-{}-{}",
            pop.plugin_id, pop.slot_id
        )))
        .test_support()
        .occlude()
        .absolute()
        .w(px(pop.width.clamp(240.0, 360.0)))
        .max_h(px(520.))
        .rounded(radius)
        .bg(bg)
        .border(BORDER_WIDTH)
        .border_color(border)
        .shadow(crate::theme::overlay_shadow())
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .h(px(34.))
                .px_3()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .bg(sidebar)
                .border_b(BORDER_WIDTH)
                .border_color(border)
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(13.))
                        .font_semibold()
                        .text_color(fg)
                        .child(pop.title),
                )
                .child(
                    Button::new("plugin-popover-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|state, _, _, cx| {
                            UI_CACHE.with(|c| c.borrow_mut().open_selects.clear());
                            state.active_plugin_popover = None;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .id("plugin-popover-scroll-body")
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .p_3()
                .overflow_y_scroll()
                .child(content),
        );

    card = match pop.placement {
        PluginPopoverPlacement::HeaderRight => card.top(px(78.)).right(px(16.)),
        PluginPopoverPlacement::LeftRail => card.bottom(px(54.)).left(px(52.)),
        PluginPopoverPlacement::GridBar => card.top(px(148.)).left(px(220.)),
        PluginPopoverPlacement::PreviewHud => card.bottom(px(74.)).right(px(290.)),
        PluginPopoverPlacement::StatusBar => card.bottom(px(28.)).right(px(16.)),
    };

    Some(
        div()
            .id("plugin-popover-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|state, _, _, cx| {
                    UI_CACHE.with(|c| c.borrow_mut().open_selects.clear());
                    state.active_plugin_popover = None;
                    cx.notify();
                }),
            )
            .child(card)
            .into_any_element(),
    )
}

/// 渲染插件扩展动作组的 `⋯` 溢出浮层（顶栏主操作超 2 项 / 左轨底段超 3 项 / 预览 HUD 超 4 项）。
pub fn render_plugin_overflow_popover(
    state: &mut AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let group = state.plugin_overflow_popover?;
    let (action_group, skip, placement) = match group {
        PluginOverflowGroup::HeaderPrimary => (
            ActionGroupId::HeaderPrimaryToolbar,
            2usize,
            PluginPopoverPlacement::HeaderRight,
        ),
        PluginOverflowGroup::ActivityRailBottom => (
            ActionGroupId::ActivityRailBottom,
            3usize,
            PluginPopoverPlacement::LeftRail,
        ),
        PluginOverflowGroup::PreviewHud => (
            ActionGroupId::PreviewBottomHud,
            4usize,
            PluginPopoverPlacement::PreviewHud,
        ),
    };
    let caps = state.plugin_manager.capabilities();
    let visible_actions: Vec<BoundAction> = caps
        .actions_for(action_group)
        .into_iter()
        .filter(|a| state.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
        .filter(|a| {
            resolved_action_presentation(state, a, cx).is_none_or(|p| p.visible != Some(false))
        })
        .skip(skip)
        .cloned()
        .collect();
    if visible_actions.is_empty() {
        return None;
    }

    let (bg, border, fg, muted, hover_bg, radius_lg) = {
        let t = cx.theme();
        (
            t.popover,
            t.border,
            t.foreground,
            t.muted_foreground,
            t.accent,
            t.radius_lg,
        )
    };
    let mut rows: Vec<AnyElement> = Vec::with_capacity(visible_actions.len());
    for (idx, act) in visible_actions.into_iter().enumerate() {
        let pres = resolved_action_presentation(state, &act, cx);
        let label = pres
            .as_ref()
            .and_then(|p| p.label.clone())
            .unwrap_or_else(|| act.decl.label.clone());
        let badge_text = pres.as_ref().and_then(|p| p.badge_text.clone());
        let mut disabled_reason = state
            .evaluate_action_when_reason(act.decl.effective_enable_when(), false)
            .map(str::to_string);
        if let Some(p) = &pres
            && p.enabled == Some(false)
        {
            disabled_reason = Some(
                p.disabled_reason
                    .clone()
                    .unwrap_or_else(|| "当前不可用".to_string()),
            );
        }
        let disabled = disabled_reason.is_some();
        let act_click = act.clone();
        rows.push(
            h_flex()
                .id(SharedString::from(format!(
                    "plugin-overflow-row-{idx}-{}-{}",
                    act.plugin_id, act.decl.id
                )))
                .w_full()
                .px_2p5()
                .py_1p5()
                .rounded(px(4.))
                .items_center()
                .justify_between()
                .gap_2()
                .when(!disabled, |r| {
                    r.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |state, _, _, cx| {
                            state.plugin_overflow_popover = None;
                            dispatch_bound_action(
                                state,
                                &act_click,
                                &act_click.decl.id,
                                placement,
                                cx,
                            );
                        }))
                })
                .child(
                    h_flex()
                        .min_w(px(0.))
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(map_plugin_icon(act.decl.icon.as_deref()))
                                .size(px(12.))
                                .text_color(if disabled { muted } else { fg }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(if disabled { muted } else { fg })
                                .child(label),
                        ),
                )
                .when_some(badge_text, |r, bt| {
                    r.child(div().text_xs().text_color(muted).child(bt))
                })
                .into_any_element(),
        );
    }

    let mut menu = v_flex()
        .id("plugin-overflow-popover-card")
        .test_support()
        .occlude()
        .absolute()
        .w(px(220.))
        .p_1p5()
        .gap_0p5()
        .rounded(radius_lg)
        .bg(bg)
        .border(BORDER_WIDTH)
        .border_color(border)
        .shadow(crate::theme::overlay_shadow())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(rows);

    menu = match placement {
        PluginPopoverPlacement::HeaderRight => menu.top(px(44.)).right(px(120.)),
        PluginPopoverPlacement::LeftRail => menu.bottom(px(54.)).left(px(52.)),
        PluginPopoverPlacement::PreviewHud => menu.bottom(px(74.)).right(px(290.)),
        _ => menu.top(px(44.)).right(px(120.)),
    };

    Some(
        div()
            .id("plugin-overflow-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|state, _, _, cx| {
                    state.plugin_overflow_popover = None;
                    cx.notify();
                }),
            )
            .child(menu)
            .into_any_element(),
    )
}

#[allow(clippy::too_many_arguments)]
fn ensure_cached_slider(
    cache_key: String,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    window: Option<&mut Window>,
    cx: &mut Context<AppState>,
    on_change: impl Fn(f32, &mut Context<AppState>) + 'static,
) -> Entity<SliderState> {
    let safe_max = if max > min { max } else { min + 1.0 };
    let safe_step = if step > 0.0 { step } else { 0.1 };
    let clamped = value.clamp(min, safe_max);

    let hit = UI_CACHE.with(|c| {
        c.borrow().sliders.get(&cache_key).and_then(|s| {
            ((s.min - min).abs() < 1e-4
                && (s.max - safe_max).abs() < 1e-4
                && (s.step - safe_step).abs() < 1e-4)
                .then(|| (s.state.clone(), s.last_synced_value))
        })
    });
    if let Some((entity, last_synced)) = hit {
        if (last_synced - clamped).abs() >= 1e-4 {
            UI_CACHE.with(|c| {
                if let Some(entry) = c.borrow_mut().sliders.get_mut(&cache_key) {
                    entry.last_synced_value = clamped;
                }
            });
            if (entity.read(cx).value().start() - clamped).abs() >= 1e-4 {
                if let Some(win) = window {
                    entity.update(cx, |s, cx| s.set_value(clamped, win, cx));
                } else {
                    let slider_for_defer = entity.clone();
                    cx.defer(move |cx| {
                        let handle = cx
                            .window_stack()
                            .and_then(|stack| stack.into_iter().next())
                            .or_else(|| cx.windows().into_iter().next());
                        let Some(handle) = handle else {
                            return;
                        };
                        let _ = handle.update(cx, |_, window, cx| {
                            slider_for_defer.update(cx, |s, cx| s.set_value(clamped, window, cx));
                        });
                    });
                }
            }
        }
        return entity;
    }

    let slider = cx.new(|_| {
        SliderState::new()
            .min(min)
            .max(safe_max)
            .step(safe_step)
            .default_value(clamped)
    });
    let change_cb = Arc::new(on_change);
    let debounce_key = format!("{cache_key}#slider");
    let sub = cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
        if let SliderEvent::Change(val) = event {
            let next_val = val.start();
            let seq = UI_CACHE.with(|c| {
                let mut cache = c.borrow_mut();
                let next = cache
                    .debounce_seqs
                    .get(&debounce_key)
                    .copied()
                    .unwrap_or(0)
                    .wrapping_add(1);
                cache.debounce_seqs.insert(debounce_key.clone(), next);
                next
            });
            let cb = Arc::clone(&change_cb);
            let key_check = debounce_key.clone();
            cx.spawn(
                async move |weak: gpui_kit::WeakEntity<AppState>,
                            async_cx: &mut gpui_kit::AsyncApp| {
                    async_cx
                        .background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let latest = UI_CACHE
                        .with(|c| c.borrow().debounce_seqs.get(&key_check).copied() == Some(seq));
                    if !latest {
                        return;
                    }
                    let _ = weak.update(async_cx, |_, cx| {
                        cb(next_val, cx);
                    });
                },
            )
            .detach();
            cx.notify();
        }
    });
    UI_CACHE.with(|c| {
        c.borrow_mut().sliders.insert(
            cache_key,
            CachedSlider {
                state: slider.clone(),
                _sub: sub,
                min,
                max: safe_max,
                step: safe_step,
                last_synced_value: clamped,
            },
        );
    });
    slider
}

enum ResolvedUiImage {
    Path(PathBuf),
    Render(Arc<RenderImage>),
    Missing(String),
}

/// O(1) 主线程快速缓存键：对 <=512B 全量哈希，对大载荷采样首/尾及中间共 8 段 64B 切片与精确长度，
/// 避免每帧在 GPUI 主线程线性扫描数 MiB 的 Base64 字符串。
fn fast_base64_cache_key(plugin_id: &str, slot_id: &str, data: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    plugin_id.hash(&mut hasher);
    slot_id.hash(&mut hasher);
    let bytes = data.as_bytes();
    bytes.len().hash(&mut hasher);
    const SAMPLE_CHUNK: usize = 64;
    const SAMPLE_COUNT: usize = 8;
    if bytes.len() <= SAMPLE_CHUNK * SAMPLE_COUNT {
        bytes.hash(&mut hasher);
    } else {
        let max_start = bytes.len() - SAMPLE_CHUNK;
        for i in 0..SAMPLE_COUNT {
            let start = (max_start * i) / (SAMPLE_COUNT - 1);
            bytes[start..start + SAMPLE_CHUNK].hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn resolve_ui_image_source(
    source: &ImageSource,
    plugin_id: &str,
    slot_id: &str,
    state: &AppState,
    cx: &mut Context<AppState>,
) -> ResolvedUiImage {
    match source {
        ImageSource::PluginAsset { path } => {
            if let Err(err) = photo_plugin::FileDecl::validate_relative_path(path) {
                return ResolvedUiImage::Missing(format!("插件图片路径非法：{err}"));
            }
            if let Some(resolved) = state
                .plugin_manager
                .registry
                .get(plugin_id)
                .and_then(|p| p.resolve_asset(path))
                && resolved.is_file()
            {
                return ResolvedUiImage::Path(resolved);
            }
            ResolvedUiImage::Missing(format!("未找到插件图片：{path}"))
        }
        ImageSource::PhotoThumbnail { rel_path } => {
            if let Err(err) = photo_plugin::host_services::validate_rel_path(rel_path) {
                return ResolvedUiImage::Missing(err);
            }
            let dir = state.current_dir.as_deref();
            let mut target = rel_path.trim().replace('\\', "/");
            while let Some(rest) = target.strip_prefix("./") {
                target = rest.to_string();
            }
            let Some(meta) = state.items.iter().find(|m| {
                let mut rel = rel_path_for_capture(dir, &m.primary_path).replace('\\', "/");
                while let Some(rest) = rel.strip_prefix("./") {
                    rel = rest.to_string();
                }
                rel == target
            }) else {
                return ResolvedUiImage::Missing(format!("未找到照片：{rel_path}"));
            };
            if let Some(source) = crate::image::source_file_of(meta)
                && let Some(thumb) = state
                    .image_manager
                    .get_cached_thumb_path(&source, crate::image::THUMB_SIZE_GRID)
            {
                return ResolvedUiImage::Path(thumb);
            }
            let candidate = PathBuf::from(&meta.primary_path);
            if let Some(dir) = dir
                && candidate.is_absolute()
                && !candidate.starts_with(dir)
            {
                return ResolvedUiImage::Missing(format!("未找到照片：{rel_path}"));
            }
            if candidate.is_file() {
                return ResolvedUiImage::Path(candidate);
            }
            ResolvedUiImage::Missing(format!("未找到照片：{rel_path}"))
        }
        ImageSource::Base64Png { data } => {
            let key = fast_base64_cache_key(plugin_id, slot_id, data);
            if let Some(cached) = UI_CACHE.with(|c| c.borrow_mut().get_base64_lru(key)) {
                return match cached {
                    CachedBase64Image::Ready(img) => ResolvedUiImage::Render(img),
                    CachedBase64Image::Failed(msg) => ResolvedUiImage::Missing(msg),
                };
            }
            // 快速预检：超过 16 MiB 解码上限对应的编码长度（留足空白字符余量）直接拒绝，避免无谓拷贝与解码。
            let max_encoded_chars = (MAX_BASE64_PNG_BYTES / 3 + 2) * 4;
            let trimmed = data.trim();
            let payload = trimmed
                .strip_prefix("data:image/png;base64,")
                .unwrap_or(trimmed);
            if payload.len() > max_encoded_chars.saturating_mul(2) {
                let msg = "图片数据超过 16 MiB 上限".to_string();
                UI_CACHE.with(|c| {
                    c.borrow_mut()
                        .insert_base64_lru(key, CachedBase64Image::Failed(msg.clone()));
                });
                return ResolvedUiImage::Missing(msg);
            }

            let should_spawn = UI_CACHE.with(|c| c.borrow_mut().base64_in_flight.insert(key));
            if should_spawn {
                let data_owned = data.clone();
                cx.spawn(
                    async move |weak: gpui_kit::WeakEntity<AppState>,
                                async_cx: &mut gpui_kit::AsyncApp| {
                        let decoded: Result<Arc<RenderImage>, String> = async_cx
                            .background_executor()
                            .spawn(async move {
                                let bytes =
                                    decode_base64_bytes_capped(&data_owned, MAX_BASE64_PNG_BYTES)?;
                                let img = image::load_from_memory(&bytes)
                                    .map_err(|_| "图片数据无效".to_string())?;
                                Ok(dynamic_image_to_render_image(&img, 1600))
                            })
                            .await;
                        let _ = weak.update(async_cx, |_, cx| {
                            UI_CACHE.with(|c| {
                                let mut cache = c.borrow_mut();
                                cache.base64_in_flight.remove(&key);
                                let val = match decoded {
                                    Ok(img) => CachedBase64Image::Ready(img),
                                    Err(msg) => CachedBase64Image::Failed(msg),
                                };
                                cache.insert_base64_lru(key, val);
                            });
                            cx.notify();
                        });
                    },
                )
                .detach();
            }
            ResolvedUiImage::Missing("正在解码图片…".into())
        }
    }
}

fn decode_base64_bytes_capped(input: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    let payload = trimmed
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(trimmed);
    let est = (payload.len() / 4).saturating_mul(3).min(max_bytes);
    let mut out = Vec::with_capacity(est);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for byte in payload.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return Err("图片数据无效".into()),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if out.len() >= max_bytes {
                return Err("图片数据超过 16 MiB 上限".into());
            }
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

fn map_text_tone(
    tone: Tone,
    fg: Hsla,
    muted: Hsla,
    primary: Hsla,
    verified: Hsla,
    review: Hsla,
    reject: Hsla,
) -> Hsla {
    match tone {
        Tone::Primary => fg,
        Tone::Secondary | Tone::Muted => muted,
        Tone::Accent => primary,
        Tone::Success => verified,
        Tone::Warning => review,
        Tone::Danger => reject,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// `ui.settings` 声明式插件配置表单（就地写入 `app_config.plugins.settings`）
// ─────────────────────────────────────────────────────────────────────────────

fn read_setting_json(
    plugin_id: &str,
    field: &SettingFieldSchema,
    state: &AppState,
) -> Option<serde_json::Value> {
    if let Some(table) = state.app_config.plugins.settings.get(plugin_id)
        && let Some(val) = table.get(&field.key)
        && let Ok(jv) = serde_json::to_value(val)
    {
        return Some(jv);
    }
    field
        .default_value
        .as_ref()
        .and_then(|v| serde_json::to_value(v).ok())
}

pub(crate) fn write_setting_json(
    plugin_id: &str,
    key: &str,
    val: serde_json::Value,
    state: &mut AppState,
    cx: &mut Context<AppState>,
) {
    state.sync_plugin_settings_if_dirty();
    let mut map: serde_json::Map<String, serde_json::Value> = state
        .app_config
        .plugins
        .settings
        .get(plugin_id)
        .and_then(|t| serde_json::to_value(t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    map.insert(key.to_string(), val);
    if let Ok(updated_table) = serde_json::from_value(serde_json::Value::Object(map)) {
        state
            .app_config
            .plugins
            .settings
            .insert(plugin_id.to_string(), updated_table);
        state.plugin_manager.config.settings = state.app_config.plugins.settings.clone();
        photo_plugin::update_plugin_settings(state.app_config.plugins.settings.clone());
        let taken_tagger = state.tagger_engine.lock().take();
        drop(taken_tagger);
        state.save_config();
        cx.notify();
    }
}

/// 为 `ui.settings` 中的文本/数字字段初始化原生 `InputState`（支持中文 IME）。
pub fn ensure_plugin_settings_inputs(
    plugin_id: &str,
    schema: &[SettingFieldSchema],
    state: &AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    for field in schema {
        if let SettingFieldKind::Text {
            secret,
            placeholder,
        } = &field.kind
        {
            let current = read_setting_json(plugin_id, field, state)
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let cache_key = format!("cfg:{plugin_id}:{}", field.key);
            let pid = plugin_id.to_string();
            let key = field.key.clone();
            ensure_cached_input(
                cache_key,
                placeholder.as_deref().unwrap_or(""),
                &current,
                *secret,
                window,
                cx,
                move |_submitted, text, cx| {
                    let app = cx.entity().clone();
                    let pid_c = pid.clone();
                    let key_c = key.clone();
                    defer_entity_action(cx, app, move |app, cx| {
                        app.update(cx, |st, cx| {
                            write_setting_json(
                                &pid_c,
                                &key_c,
                                serde_json::Value::String(text),
                                st,
                                cx,
                            );
                        });
                    });
                },
            );
        }
    }
}

/// 渲染插件 `settings_schema` 表单，改动即时落盘到 `[plugins.settings.<plugin_id>]`。
pub fn render_plugin_settings_form(
    plugin_id: &str,
    schema: &[SettingFieldSchema],
    state: &AppState,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (
        border,
        fg,
        muted,
        primary,
        popover,
        sidebar,
        tab_bar,
        list_hover,
        selection,
        radius,
        mono,
    ) = {
        let t = cx.theme();
        (
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.popover,
            t.sidebar,
            t.tab_bar,
            t.list_hover,
            t.selection,
            t.radius,
            t.mono_font_family.clone(),
        )
    };
    let transparent_border = border.opacity(0.0);

    if schema.is_empty() {
        return h_flex()
            .w_full()
            .px_4()
            .py_6()
            .gap_2()
            .items_center()
            .justify_center()
            .rounded(radius)
            .bg(sidebar)
            .border(BORDER_WIDTH)
            .border_color(border.opacity(0.8))
            .child(
                Icon::new(IconName::SlidersHorizontal)
                    .size(px(14.))
                    .text_color(muted),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("该插件暂无可配置项"),
            )
            .into_any_element();
    }

    let mut group_box = v_flex()
        .w_full()
        .rounded(radius)
        .bg(sidebar)
        .border(BORDER_WIDTH)
        .border_color(border.opacity(0.8))
        .overflow_hidden();

    for (idx, field) in schema.iter().enumerate() {
        let current_val = read_setting_json(plugin_id, field, state);
        let pid = plugin_id.to_string();
        let fkey = field.key.clone();

        let control: AnyElement = match &field.kind {
            SettingFieldKind::Toggle => {
                let checked = current_val
                    .as_ref()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let app = cx.entity().clone();
                Switch::new(SharedString::from(format!("cfg-toggle-{pid}-{fkey}")))
                    .checked(checked)
                    .on_change(move |val, _window, cx| {
                        let next = *val;
                        let pid_c = pid.clone();
                        let key_c = fkey.clone();
                        app.update(cx, |st, cx| {
                            write_setting_json(
                                &pid_c,
                                &key_c,
                                serde_json::Value::Bool(next),
                                st,
                                cx,
                            );
                        });
                    })
                    .into_any_element()
            }

            SettingFieldKind::Slider { min, max, step } => {
                let val = current_val
                    .as_ref()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(*min) as f32;
                let cache_key = format!("cfg:{pid}:{fkey}");
                let pid_c = pid.clone();
                let key_c = fkey.clone();
                let slider_entity = ensure_cached_slider(
                    cache_key,
                    val,
                    *min as f32,
                    *max as f32,
                    *step as f32,
                    None,
                    cx,
                    move |new_val, cx| {
                        let app = cx.entity().clone();
                        let p = pid_c.clone();
                        let k = key_c.clone();
                        defer_entity_action(cx, app, move |app, cx| {
                            app.update(cx, |st, cx| {
                                if let Some(num) = serde_json::Number::from_f64(new_val as f64) {
                                    write_setting_json(
                                        &p,
                                        &k,
                                        serde_json::Value::Number(num),
                                        st,
                                        cx,
                                    );
                                }
                            });
                        });
                    },
                );
                let live_val = slider_entity.read(cx).value().start();
                let val_text = if *step >= 1.0 && (live_val - live_val.round()).abs() < 1e-3 {
                    format!("{live_val:.0}")
                } else {
                    format!("{live_val:.2}")
                };
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(160.))
                            .child(Slider::new(&slider_entity).horizontal()),
                    )
                    .child(
                        h_flex()
                            .min_w(px(48.))
                            .h(px(24.))
                            .px_1p5()
                            .items_center()
                            .justify_center()
                            .rounded(radius)
                            .bg(popover)
                            .border(BORDER_WIDTH)
                            .border_color(border)
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(fg)
                            .child(val_text),
                    )
                    .into_any_element()
            }

            SettingFieldKind::Select { options } => {
                let cur_str = current_val
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if options.len() <= 3 {
                    h_flex()
                        .p(px(2.))
                        .gap(px(2.))
                        .rounded(radius)
                        .bg(tab_bar)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .items_center()
                        .children(options.iter().enumerate().map(|(oi, opt)| {
                            let active = opt.value == cur_str;
                            let opt_val = opt.value.clone();
                            let pid_c = pid.clone();
                            let key_c = fkey.clone();
                            div()
                                .id(SharedString::from(format!("cfg-sel-{pid}-{fkey}-{oi}")))
                                .test_support()
                                .px_2p5()
                                .py_1()
                                .rounded(px(2.))
                                .border(BORDER_WIDTH)
                                .text_xs()
                                .cursor_pointer()
                                .when(active, |d| {
                                    d.bg(popover)
                                        .border_color(border)
                                        .text_color(fg)
                                        .font_medium()
                                })
                                .when(!active, |d| {
                                    d.border_color(transparent_border)
                                        .text_color(muted)
                                        .hover(move |s| s.text_color(fg))
                                })
                                .on_click(cx.listener(move |st, _, _, cx| {
                                    write_setting_json(
                                        &pid_c,
                                        &key_c,
                                        serde_json::Value::String(opt_val.clone()),
                                        st,
                                        cx,
                                    );
                                }))
                                .child(opt.label.clone())
                        }))
                        .into_any_element()
                } else {
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children(options.iter().enumerate().map(|(oi, opt)| {
                            let active = opt.value == cur_str;
                            let opt_val = opt.value.clone();
                            let pid_c = pid.clone();
                            let key_c = fkey.clone();
                            div()
                                .id(SharedString::from(format!("cfg-sel-{pid}-{fkey}-{oi}")))
                                .test_support()
                                .h(px(24.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(radius)
                                .border(BORDER_WIDTH)
                                .text_xs()
                                .cursor_pointer()
                                .when(active, |d| {
                                    d.bg(selection)
                                        .border_color(primary.opacity(0.55))
                                        .text_color(primary)
                                        .font_medium()
                                })
                                .when(!active, |d| {
                                    d.bg(popover)
                                        .border_color(border)
                                        .text_color(muted)
                                        .hover(move |s| s.bg(list_hover).text_color(fg))
                                })
                                .on_click(cx.listener(move |st, _, _, cx| {
                                    write_setting_json(
                                        &pid_c,
                                        &key_c,
                                        serde_json::Value::String(opt_val.clone()),
                                        st,
                                        cx,
                                    );
                                }))
                                .child(opt.label.clone())
                        }))
                        .into_any_element()
                }
            }

            SettingFieldKind::Text {
                secret,
                placeholder,
            } => {
                let cache_key = format!("cfg:{pid}:{fkey}");
                let cached =
                    UI_CACHE.with(|c| c.borrow().inputs.get(&cache_key).map(|e| e.state.clone()));
                if let Some(input) = cached {
                    div()
                        .w(px(240.))
                        .h(px(26.))
                        .px_2()
                        .rounded(radius)
                        .bg(popover)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .flex()
                        .items_center()
                        .child(Input::new(&input).appearance(false).small().w_full())
                        .into_any_element()
                } else {
                    let cur = current_val.as_ref().and_then(|v| v.as_str()).unwrap_or("");
                    let shown = if cur.is_empty() {
                        placeholder.clone().unwrap_or_default()
                    } else if *secret {
                        "••••••••".to_string()
                    } else {
                        cur.to_string()
                    };
                    div()
                        .w(px(240.))
                        .h(px(26.))
                        .px_2()
                        .rounded(radius)
                        .bg(popover)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .flex()
                        .items_center()
                        .text_xs()
                        .text_color(if cur.is_empty() { muted } else { fg })
                        .child(shown)
                        .into_any_element()
                }
            }

            SettingFieldKind::Number { min, max } => {
                let cur = current_val
                    .as_ref()
                    .and_then(|v| v.as_f64())
                    .unwrap_or_else(|| min.unwrap_or(0.0));
                let lo = min.unwrap_or(f64::NEG_INFINITY);
                let hi = max.unwrap_or(f64::INFINITY);
                let pid_dec = pid.clone();
                let key_dec = fkey.clone();
                let pid_inc = pid.clone();
                let key_inc = fkey.clone();
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("cfg-num-dec-{pid}-{fkey}")))
                            .xsmall()
                            .secondary()
                            .icon(IconName::Minus)
                            .on_click(cx.listener(move |st, _, _, cx| {
                                let next = (cur - 1.0).clamp(lo, hi);
                                if let Some(num) = serde_json::Number::from_f64(next) {
                                    write_setting_json(
                                        &pid_dec,
                                        &key_dec,
                                        serde_json::Value::Number(num),
                                        st,
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        h_flex()
                            .min_w(px(44.))
                            .h(px(24.))
                            .px_2()
                            .items_center()
                            .justify_center()
                            .rounded(radius)
                            .bg(popover)
                            .border(BORDER_WIDTH)
                            .border_color(border)
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(fg)
                            .child(format!("{cur:.0}")),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cfg-num-inc-{pid}-{fkey}")))
                            .xsmall()
                            .secondary()
                            .icon(IconName::Plus)
                            .on_click(cx.listener(move |st, _, _, cx| {
                                let next = (cur + 1.0).clamp(lo, hi);
                                if let Some(num) = serde_json::Number::from_f64(next) {
                                    write_setting_json(
                                        &pid_inc,
                                        &key_inc,
                                        serde_json::Value::Number(num),
                                        st,
                                        cx,
                                    );
                                }
                            })),
                    )
                    .into_any_element()
            }
        };

        group_box = group_box.child(
            h_flex()
                .id(SharedString::from(format!(
                    "plugin-setting-row-{plugin_id}-{idx}"
                )))
                .w_full()
                .px_3p5()
                .py_2p5()
                .gap_3()
                .items_center()
                .justify_between()
                .when(idx > 0, |r| {
                    r.border_t(BORDER_WIDTH).border_color(border.opacity(0.55))
                })
                .hover(move |s| s.bg(list_hover.opacity(0.45)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_medium()
                                .text_color(fg)
                                .child(field.label.clone()),
                        )
                        .when_some(field.description.clone(), |col, desc| {
                            col.child(div().text_xs().text_color(muted).child(desc))
                        }),
                )
                .child(div().flex_shrink_0().child(control)),
        );
    }

    let mut form = v_flex().w_full().gap_3().child(group_box);

    // 底部附加恢复默认操作
    let has_custom = state.app_config.plugins.settings.contains_key(plugin_id);
    if has_custom {
        let pid = plugin_id.to_string();
        form = form.child(
            h_flex().w_full().justify_end().child(
                Button::new(SharedString::from(format!("cfg-reset-{pid}")))
                    .xsmall()
                    .ghost()
                    .icon(IconName::RotateCcw)
                    .label("恢复默认配置")
                    .on_click(cx.listener(move |st, _, _, cx| {
                        st.app_config.plugins.settings.remove(&pid);
                        st.plugin_manager.config.settings = st.app_config.plugins.settings.clone();
                        photo_plugin::update_plugin_settings(
                            st.app_config.plugins.settings.clone(),
                        );
                        clear_plugin_settings_widget_cache(&pid);
                        let taken_tagger = st.tagger_engine.lock().take();
                        drop(taken_tagger);
                        st.save_config();
                        st.set_status_message("已恢复该插件默认配置");
                        cx.notify();
                    })),
            ),
        );
    }

    form.into_any_element()
}

/// 若已安装插件包含配置表单，辅助触发一次输入状态同步（供外部调用）。
pub fn sync_manifest_settings_inputs(
    manifest: &PluginManifest,
    state: &AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    if !manifest.settings_schema.is_empty() {
        ensure_plugin_settings_inputs(&manifest.id, &manifest.settings_schema, state, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::PhotoContextSummary;

    #[test]
    fn decode_base64_capped_accepts_valid_and_rejects_oversized() {
        let ok = decode_base64_bytes_capped("data:image/png;base64,SGVsbG8=", 16).unwrap();
        assert_eq!(ok, b"Hello");

        let too_big = decode_base64_bytes_capped("SGVsbG8=", 4);
        assert!(too_big.is_err());

        let invalid = decode_base64_bytes_capped("!!!not-base64!!!", 64);
        assert!(invalid.is_err());
    }

    #[test]
    fn base64_lru_evicts_only_oldest_entry() {
        let mut cache = PluginUiThreadCache::default();
        for i in 0..BASE64_IMAGE_CACHE_CAP as u64 {
            cache.insert_base64_lru(i, CachedBase64Image::Failed(format!("e{i}")));
        }
        // 访问 key=0 使其变为最新，key=1 成为最久未使用
        assert!(cache.get_base64_lru(0).is_some());
        cache.insert_base64_lru(999, CachedBase64Image::Failed("new".into()));

        assert_eq!(cache.base64_images.len(), BASE64_IMAGE_CACHE_CAP);
        assert!(cache.base64_images.contains_key(&0));
        assert!(!cache.base64_images.contains_key(&1));
        assert!(cache.base64_images.contains_key(&999));
    }

    #[test]
    fn context_fingerprint_reflects_active_photo_extra_fields() {
        let base_photo = PhotoContextSummary {
            rel_path: "a.jpg".into(),
            display_name: "a".into(),
            file_size: Some(100),
            media_kind: Some("image".into()),
            ..Default::default()
        };
        let mut ctx = UiContextSnapshot {
            slot_id: "slot".into(),
            active_folder: Some("/tmp".into()),
            selected_paths: vec!["a.jpg".into()],
            writable_dir: true,
            active_photo: Some(base_photo),
            settings: serde_json::json!({"k": "v1"}),
            ..Default::default()
        };
        let fp0 = context_fingerprint(&ctx, "p.test");

        ctx.active_photo.as_mut().unwrap().gps = Some((39.9, 116.4));
        let fp_gps = context_fingerprint(&ctx, "p.test");
        assert_ne!(fp0, fp_gps);

        ctx.active_photo.as_mut().unwrap().media_kind = Some("audio".into());
        let fp_kind = context_fingerprint(&ctx, "p.test");
        assert_ne!(fp_gps, fp_kind);

        ctx.active_photo.as_mut().unwrap().file_size = Some(200);
        let fp_size = context_fingerprint(&ctx, "p.test");
        assert_ne!(fp_kind, fp_size);

        ctx.active_photo.as_mut().unwrap().display_name = "renamed".into();
        let fp_name = context_fingerprint(&ctx, "p.test");
        assert_ne!(fp_size, fp_name);

        ctx.settings = serde_json::json!({"k": "v2"});
        let fp_settings = context_fingerprint(&ctx, "p.test");
        assert_ne!(fp_name, fp_settings);
    }

    #[test]
    fn invalidate_plugin_slots_cleans_widget_and_debounce_caches_for_target_only() {
        UI_CACHE.with(|c| {
            let mut cache = c.borrow_mut();
            cache.collapsed_sections.insert("p.a:s1:root:sec".into());
            cache.collapsed_sections.insert("p.b:s1:root:sec".into());
            cache.open_selects.insert("slot:p.a:s1:sel".into());
            cache.open_selects.insert("slot:p.b:s1:sel".into());
            cache.debounce_seqs.insert("slot:p.a:s1:inp".into(), 1);
            cache.debounce_seqs.insert("slot:p.b:s1:inp".into(), 2);
            cache.in_flight.insert(("p.a".into(), "s1".into()));
            cache.in_flight.insert(("p.b".into(), "s1".into()));
            cache.render_seqs.insert(("p.a".into(), "s1".into()), 3);
            cache.render_seqs.insert(("p.b".into(), "s1".into()), 4);
        });

        invalidate_plugin_slots("p.a");

        UI_CACHE.with(|c| {
            let cache = c.borrow();
            assert!(!cache.collapsed_sections.contains("p.a:s1:root:sec"));
            assert!(cache.collapsed_sections.contains("p.b:s1:root:sec"));
            assert!(!cache.open_selects.contains("slot:p.a:s1:sel"));
            assert!(cache.open_selects.contains("slot:p.b:s1:sel"));
            assert!(!cache.debounce_seqs.contains_key("slot:p.a:s1:inp"));
            assert!(cache.debounce_seqs.contains_key("slot:p.b:s1:inp"));
            assert!(!cache.in_flight.contains(&("p.a".into(), "s1".into())));
            assert!(cache.in_flight.contains(&("p.b".into(), "s1".into())));
            assert!(!cache.render_seqs.contains_key(&("p.a".into(), "s1".into())));
            assert!(cache.render_seqs.contains_key(&("p.b".into(), "s1".into())));
        });
        invalidate_plugin_slots("p.b");
    }

    #[test]
    fn explicit_action_classification_distinguishes_passive_renders() {
        assert!(!is_explicit_user_action(&UiEvent::Mount));
        assert!(!is_explicit_user_action(&UiEvent::ContextChanged));
        assert!(is_explicit_user_action(&UiEvent::Click { id: "ok".into() }));
        assert!(is_explicit_user_action(&UiEvent::TextSubmitted {
            id: "q".into(),
            value: "bird".into(),
        }));
    }

    #[test]
    fn fast_base64_cache_key_is_namespaced_and_detects_head_mid_tail_changes() {
        let mut big = "A".repeat(4096);
        let k0 = fast_base64_cache_key("p.a", "s1", &big);
        let k_other_plugin = fast_base64_cache_key("p.b", "s1", &big);
        assert_ne!(k0, k_other_plugin);

        big.replace_range(0..1, "B");
        assert_ne!(k0, fast_base64_cache_key("p.a", "s1", &big));

        let mut big_tail = "A".repeat(4096);
        big_tail.replace_range(4095..4096, "Z");
        assert_ne!(k0, fast_base64_cache_key("p.a", "s1", &big_tail));
    }

    #[test]
    fn phase2_icon_mapping_and_explicit_events() {
        assert_eq!(map_plugin_icon(Some("sparkles")), IconName::Sparkles);
        assert_eq!(
            map_plugin_icon(Some("sliders")),
            IconName::SlidersHorizontal
        );
        assert_eq!(map_plugin_icon(Some("eye")), IconName::Eye);
        assert_eq!(map_plugin_icon(Some("tag")), IconName::Tag);
        assert_eq!(map_plugin_icon(Some("unknown-icon")), IconName::Blocks);
        assert_eq!(map_plugin_icon(None), IconName::Blocks);

        assert!(is_explicit_user_action(&UiEvent::TabChanged {
            id: "tabs".into(),
            tab_id: "t1".into(),
        }));
        assert!(is_explicit_user_action(&UiEvent::RowClick {
            id: "tbl".into(),
            row_id: "r1".into(),
        }));
        assert!(is_explicit_user_action(&UiEvent::SearchChanged {
            id: "cmb".into(),
            query: "pitta".into(),
        }));
    }

    #[test]
    fn phase2_action_presentation_cache_and_slot_invalidation() {
        clear_all_action_presentations();
        apply_pushed_action_presentations(
            "p.phase2",
            vec![ActionPresentation {
                action_id: "act.run".into(),
                label: Some("动态文案".into()),
                badge_text: Some("3".into()),
                badge_tone: None,
                visible: Some(true),
                enabled: Some(false),
                disabled_reason: Some("等待选片".into()),
                checked: Some(true),
                busy: Some(false),
                tooltip: Some("提示".into()),
            }],
        );
        let pres = cached_action_presentation("p.phase2", "act.run").expect("cached presentation");
        assert_eq!(pres.label.as_deref(), Some("动态文案"));
        assert_eq!(pres.badge_text.as_deref(), Some("3"));
        assert_eq!(pres.enabled, Some(false));
        assert!(cached_action_presentation("p.other", "act.run").is_none());

        UI_CACHE.with(|c| {
            let mut cache = c.borrow_mut();
            cache.open_selects.insert("slot:p.phase2:s1:sel".into());
            cache.open_selects.insert("slot:p.phase2:s2:sel".into());
        });
        invalidate_plugin_slot("p.phase2", Some("s1"));
        UI_CACHE.with(|c| {
            let cache = c.borrow();
            assert!(!cache.open_selects.contains("slot:p.phase2:s1:sel"));
            assert!(cache.open_selects.contains("slot:p.phase2:s2:sel"));
        });
        invalidate_plugin_slot("p.phase2", None);
        UI_CACHE.with(|c| {
            let cache = c.borrow();
            assert!(!cache.open_selects.contains("slot:p.phase2:s2:sel"));
        });
        clear_all_action_presentations();
    }

    #[test]
    fn context_fingerprint_reflects_phase2_workspace_fields() {
        let mut ctx = UiContextSnapshot {
            slot_id: "slot".into(),
            view_mode: Some("grid".into()),
            total_items: 10,
            filtered_items: 10,
            unrecognized_count: 2,
            review_count: 1,
            has_active_filters: false,
            enabled_points: vec!["ui.popover".into()],
            ..Default::default()
        };
        let fp0 = context_fingerprint(&ctx, "p.p2");

        ctx.view_mode = Some("preview".into());
        let fp1 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp0, fp1);

        ctx.total_items = 11;
        let fp2 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp1, fp2);

        ctx.filtered_items = 4;
        let fp3 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp2, fp3);

        ctx.unrecognized_count = 3;
        let fp4 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp3, fp4);

        ctx.review_count = 2;
        let fp5 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp4, fp5);

        ctx.has_active_filters = true;
        let fp6 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp5, fp6);

        ctx.enabled_points.push("ui.status_widget".into());
        let fp7 = context_fingerprint(&ctx, "p.p2");
        assert_ne!(fp6, fp7);
    }

    #[test]
    fn test_dynamic_image_to_render_image_swaps_rb_to_bgra_and_scales_long_edge() {
        let rgb = image::RgbImage::from_pixel(320, 160, image::Rgb([210, 80, 30]));
        let dyn_img = image::DynamicImage::ImageRgb8(rgb);
        let render = dynamic_image_to_render_image(&dyn_img, 160);
        let size = render.size(0);
        assert_eq!(u32::from(size.width), 160);
        assert_eq!(u32::from(size.height), 80);
        let bytes = render.as_bytes(0).expect("BGRA bytes");
        // BGRA8: B=30, G=80, R=210, A=255
        assert!(bytes[0] <= 35 && bytes[2] >= 200 && bytes[3] == 255);
    }

    #[test]
    fn explicit_effects_only_empty_tree_preserves_cached_slot_and_modal_title_matches_open_prefix()
    {
        let mut cache = PluginUiThreadCache::default();
        let key = ("p.wb".to_string(), "quick_identify".to_string());
        let initial_tree = UiNode::Text {
            value: "已有面板".into(),
            style: TextStyle::Body,
            tone: Tone::Muted,
        };
        cache_slot_outcome(
            &mut cache,
            key.clone(),
            1,
            10,
            Some(initial_tree),
            None,
            false,
        );
        cache_slot_outcome(&mut cache, key.clone(), 1, 10, None, None, true);
        match &cache.slots.get(&key).expect("cached slot").content {
            CachedSlotContent::Ok(node) => match node.as_ref() {
                UiNode::Text { value, .. } => assert_eq!(value, "已有面板"),
                other => panic!("expected preserved Text node, got {other:?}"),
            },
            _ => panic!("expected Ok content"),
        }

        // Passive empty render without previous tree still records fallback text.
        let key2 = ("p.wb".to_string(), "other_slot".to_string());
        cache_slot_outcome(&mut cache, key2.clone(), 1, 10, None, None, false);
        match &cache.slots.get(&key2).expect("fallback slot").content {
            CachedSlotContent::Ok(node) => match node.as_ref() {
                UiNode::Text { value, .. } => assert_eq!(value, "插件未返回界面内容"),
                other => panic!("expected fallback Text node, got {other:?}"),
            },
            _ => panic!("expected Ok content"),
        }

        let action = BoundAction {
            plugin_id: "p.wb".into(),
            decl: photo_plugin::ActionDecl {
                id: "rail_quick_identify".into(),
                label: "快速识图".into(),
                add_to_group: ActionGroupId::ActivityRailBottom,
                priority: Some(10),
                command: Some("open_quick_identify".into()),
                icon: None,
                variant: None,
                kind: None,
                popover_slot: None,
                anchor: None,
                visible_when: None,
                enable_when: None,
                when: None,
                shortcut: None,
                dynamic_presentation: false,
            },
        };
        assert_eq!(
            resolve_plugin_modal_title(&[action], Some("AI 识别工作台"), "p.wb", "quick_identify"),
            "快速识图"
        );
    }

    #[test]
    fn toggle_open_dropdown_enforces_single_open_and_toggles_off() {
        let mut open = HashSet::new();
        assert!(toggle_open_dropdown(&mut open, "slot:p:s:country"));
        assert!(open.contains("slot:p:s:country"));
        assert_eq!(open.len(), 1);

        assert!(toggle_open_dropdown(&mut open, "slot:p:s:province"));
        assert!(!open.contains("slot:p:s:country"));
        assert!(open.contains("slot:p:s:province"));
        assert_eq!(open.len(), 1);

        assert!(!toggle_open_dropdown(&mut open, "slot:p:s:province"));
        assert!(open.is_empty());
    }

    #[test]
    fn quick_identify_image_view_zoom_pan_and_double_click() {
        let natural = (1600.0, 1066.0);
        let mut view = PluginImageViewState::default();
        view.viewport_rect = Some((100.0, 120.0, 660.0, 480.0));

        // 适应态不可拖拽，滚轮向上缩放进入放大态
        let (_, _, _, _, _, _, can_pan_fit, _) = image_view_layout(&view, natural, (660.0, 480.0));
        assert!(!can_pan_fit);
        assert!(image_view_apply_wheel(
            &mut view,
            natural,
            (0.0, 150.0),
            (430.0, 360.0),
            false
        ));
        assert!(view.zoom > 1.0);

        // 大幅放大后可拖拽并按边缘钳制
        for _ in 0..5 {
            assert!(image_view_apply_wheel(
                &mut view,
                natural,
                (0.0, 150.0),
                (430.0, 360.0),
                false
            ));
        }
        let (disp_w, disp_h, _, _, _, _, can_pan_zoomed, _) =
            image_view_layout(&view, natural, (660.0, 480.0));
        assert!(can_pan_zoomed);
        assert!(disp_w > 660.0);

        view.drag_start = Some((400.0, 350.0));
        assert!(image_view_apply_drag(&mut view, natural, (9000.0, 9000.0)));
        assert_eq!(view.pan.0, clamp_pan_axis(disp_w, 660.0, view.pan.0));
        assert_eq!(view.pan.1, clamp_pan_axis(disp_h, 480.0, view.pan.1));

        // 双击放大态复位回适应，再次双击进入 1:1
        image_view_toggle_double_click(&mut view, natural, (430.0, 360.0));
        assert!((view.zoom - 1.0).abs() < 1e-3);
        assert_eq!(view.pan, (0.0, 0.0));
        image_view_toggle_double_click(&mut view, natural, (430.0, 360.0));
        assert_eq!(view.zoom, 0.0);
    }

    #[test]
    fn image_overlay_sort_order_places_large_before_small_and_active_on_top() {
        let overlays = vec![
            ImageOverlayBox {
                bbox: [0.1, 0.1, 0.3, 0.3], // area 0.04, inactive
                label: "#1".into(),
                caption: None,
                active: false,
                tone: SemanticTone::Success,
                action_id: Some("sel:0".into()),
            },
            ImageOverlayBox {
                bbox: [0.0, 0.0, 0.8, 0.8], // area 0.64, active (should draw last / topmost)
                label: "#2".into(),
                caption: None,
                active: true,
                tone: SemanticTone::Success,
                action_id: Some("sel:1".into()),
            },
            ImageOverlayBox {
                bbox: [0.05, 0.05, 0.65, 0.65], // area 0.36, inactive (largest inactive, draws first)
                label: "#3".into(),
                caption: None,
                active: false,
                tone: SemanticTone::Warning,
                action_id: Some("sel:2".into()),
            },
        ];
        assert_eq!(sorted_overlay_indices(&overlays), vec![2, 0, 1]);
    }

    #[test]
    fn image_overlay_hit_test_prefers_smaller_box_handles_zoom_pan_and_above_badge() {
        let natural = (1000.0, 500.0);
        let mut view = PluginImageViewState::default();
        view.viewport_rect = Some((100.0, 200.0, 500.0, 250.0));
        // fit = 0.5, disp = (500, 250), offset = (0, 0)
        let overlays = vec![
            ImageOverlayBox {
                bbox: [0.1, 0.1, 0.9, 0.9], // large outer box: [50..450, 25..225]
                label: "#1".into(),
                caption: None,
                active: false,
                tone: SemanticTone::Success,
                action_id: Some("sel:0".into()),
            },
            ImageOverlayBox {
                bbox: [0.4, 0.4, 0.6, 0.6], // small nested box: [200..300, 100..150]
                label: "#2".into(),
                caption: None,
                active: false,
                tone: SemanticTone::Success,
                action_id: Some("sel:1".into()),
            },
            ImageOverlayBox {
                bbox: [0.7, 0.5, 0.72, 0.56], // tiny box: [350..360, 125..140], bh = 15 < 24 -> badge above at y=106..124
                label: "#3".into(),
                caption: None,
                active: false,
                tone: SemanticTone::Warning,
                action_id: Some("sel:2".into()),
            },
        ];

        // 点击重叠区应小框优先命中 #2
        assert_eq!(
            hit_test_image_overlays(&overlays, &view, natural, (100.0 + 250.0, 200.0 + 125.0))
                .as_deref(),
            Some("sel:1")
        );

        // 点击极小框 #3 上方外置角标区域（y=115 在框外但处于角标内），应命中 #3
        assert_eq!(
            hit_test_image_overlays(&overlays, &view, natural, (100.0 + 358.0, 200.0 + 115.0))
                .as_deref(),
            Some("sel:2")
        );

        // 缩放 2.0x 并平移 (-100, -50) 后仍准确命中
        view.zoom = 2.0;
        view.pan = (-100.0, -50.0);
        let (disp_w, disp_h, offset_x, offset_y, _, _, _, _) =
            image_view_layout(&view, natural, (500.0, 250.0));
        let cx_win = 100.0 + offset_x + 0.5 * disp_w;
        let cy_win = 200.0 + offset_y + 0.5 * disp_h;
        assert_eq!(
            hit_test_image_overlays(&overlays, &view, natural, (cx_win, cy_win)).as_deref(),
            Some("sel:1")
        );
    }
}
