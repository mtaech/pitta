//! 单图预览视图组件（对应 §4.6、§7.1–§7.4、§9.6 与 Modern Birding 预览舞台规范）。
//!
//! - 纯净 Zone A 校准中性画布（移除常驻 Shift+拖拽 教学条幅；仅在激活框选或按住 `\` 时显露精简状态胶囊）
//! - 语义主体检测框（`V`）：`theme::semantic_colors` 区分选中 / 已确认 / 待复核 / 未识别，保留小框优先命中
//! - 相机 AF 对焦点光学准星（`F`）：中空中心避免遮挡鸟眼瞳孔 + 四角光学刻度角标
//! - 1:1 审焦导航缩略图（Minimap）：放大超过 1.05× 时浮现右下角，复用已解码母版零额外解码，支持点击/拖拽瞬移
//! - 双图同步并排对比模式（`C`）：双窗格校准分屏、同步缩放平移、逐帧 EXIF 遥测与一键「保留此图」
//! - 精简底部悬浮 HUD（`<= 580px`，0.5px 发丝边框、零模糊、零中点 `·`，含条件堆叠成员切换）
//! - 底部虚拟胶片条（80px）

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::dock::DockPlacement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    progress::ProgressCircle,
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, CursorStyle, Decorations, Hsla, ImageSource, IntoElement, MouseButton,
    SharedString, StyledImage as _, TestSupportExt as _, Window, div, img, prelude::*, px,
};
use photo_config::StackMode;
use photo_domain::{
    BBox, CaptureMeta, CropParams, Flag, FocusShape, RecognitionFailureStage, RecognitionStatus,
};
use photo_engine::crop::{
    project_bbox_orig_to_cropped, project_point_orig_to_cropped, unproject_point_cropped_to_orig,
};
use photo_engine::peaking::{FocusPeakingColor, FocusPeakingMode};

use crate::actions::{
    CenterSubject, CycleFocusPeaking, Export, OpenSpeciesCorrect, ToggleClipping, ToggleCompare,
    ToggleCropOverlay, ToggleFocus, ToggleShadowBoost, ToggleView, ZoomIn, ZoomOut,
};
use crate::image::{MASTER_SIZE, source_file_of};
use crate::model::preview_math::{
    MINIMAP_H, MINIMAP_W, clamp_pan_axis, exceeds_master_res, minimap_click_to_pan,
    minimap_geometry, preview_center_offset, region_bbox_from_drag, should_show_minimap,
    wants_original, wants_raw_full, wheel_scroll_pan, wheel_zoom_factor, zoom_step,
};
use crate::model::region::starts_region_drag;
use crate::model::subject_review::hit_test_subject;
use crate::state::AppState;
use crate::state::engine_ops::{
    defer_entity_action, load_media_preview_image, load_preview_full, load_preview_image,
    load_preview_image_with_options, play_media_externally, set_flag_for_paths,
    start_region_recognition,
};
use crate::theme::{
    BORDER_WIDTH, is_dark, lights_out_chrome, lights_out_floating, semantic_colors,
    viewing_canvas_style_for,
};
use crate::views::filmstrip::render_filmstrip;

const MINIMAP_PAD: f64 = 4.0;

thread_local! {
    /// 记录普通左键按下坐标，用于区分「点选主体框」与「按住平移拖拽」（仅 UI 主线程访问）。
    static BBOX_CLICK_DOWN: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    /// 导航缩略图内框在窗口中的左上角原点 `(x, y)`（由 `on_prepaint` 实测）。
    static MINIMAP_INNER_ORIGIN: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    /// 是否正在拖拽导航缩略图视口框。
    static MINIMAP_DRAGGING: Cell<bool> = const { Cell::new(false) };
    /// 双图对比单窗格图片区实测尺寸 `(w, h)`（避免与单图视口高度互相污染）。
    static COMPARE_PANE_SIZE: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
}

pub fn render_photo_preview(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    // 离开图库态后，下次切回图库时强制重新滚到预览当前照片
    state.grid_synced.set(None);
    let Some(meta) = state.primary_selected_meta().cloned() else {
        let canvas =
            viewing_canvas_style_for(state.app_config.viewing_background, state.lights_out, cx);
        return div()
            .w_full()
            .h_full()
            .bg(canvas.bg)
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(canvas.ink_muted)
            .child("未选中照片")
            .into_any_element();
    };

    // 视频与鸟声录音：走多模态媒体预览舞台（视频海报 / 波形 + STFT 频谱 + 外部播放 + 手动物种标注）
    if meta.is_non_image() {
        return render_media_preview(state, &meta, window, cx).into_any_element();
    }

    // 视口尺寸：优先使用 post-layout prepaint 实测尺寸；首帧回退根据窗口与边栏动态估算
    let (container_w, container_h) = estimate_viewport_size(state, window, cx);

    // ── 双图并排同步对比模式（C 键） ──
    if state.compare_mode {
        return render_compare_preview(state, &meta, container_w, container_h, window, cx)
            .into_any_element();
    }

    // 调整参数（ADR 0007）：装载焦点图的参数；非中性时预览走「调整母版」，不再请求原图母版
    state.ensure_adjustments_loaded(&meta.primary_path, window, cx);
    if state.crop_mode {
        return crate::views::crop_overlay::render_crop_stage(
            state,
            &meta,
            container_w,
            container_h,
            window,
            cx,
        );
    }
    let adjust_active = state.adjust_path.as_deref() == Some(meta.primary_path.as_str())
        && !state.adjust.is_neutral();
    let shadow_boost_active = state.preview_shadow_boost;
    let display_baked = adjust_active || shadow_boost_active;
    // before/after：按住反斜杠时改用未调整母版（无调整且无暗部提亮时预览本来就是原图，无需切换）
    let holding_original = state.before_after_held && display_baked;

    let denoised_active = state
        .denoised_preview
        .as_ref()
        .is_some_and(|d| d.path == meta.primary_path);
    let denoise_showing_before =
        denoised_active && (state.before_after_held || state.denoise_compare_original);
    let denoised_img = (denoised_active && !denoise_showing_before).then(|| {
        state
            .denoised_preview
            .as_ref()
            .expect("checked")
            .image
            .clone()
    });

    let orig_w = meta.image_width.unwrap_or(4000).max(1);
    let orig_h = meta.image_height.unwrap_or(3000).max(1);
    let active_crop = (!holding_original
        && state.adjust_path.as_deref() == Some(meta.primary_path.as_str())
        && !state.adjust.crop.is_identity())
    .then_some(state.adjust.crop);
    let (natural_w, natural_h) = if let Some(crop) = active_crop {
        let (cw, ch) = crop.output_dimensions(orig_w, orig_h);
        (cw as f64, ch as f64)
    } else {
        (orig_w as f64, orig_h as f64)
    };

    // 适应窗口的绝对缩放系数（内边距 / 小图不放大都在 preview_fit 里，与状态层同源）
    let fit = crate::model::preview_fit((container_w, container_h), (natural_w, natural_h));
    let scale = if state.preview_zoom == 0.0 {
        1.0 // 1:1 原图自然尺寸
    } else if (state.preview_zoom - 1.0).abs() < 1e-4 {
        fit
    } else {
        fit * state.preview_zoom
    };

    let disp_w = natural_w * scale;
    let disp_h = natural_h * scale;

    let clamped_pan_x = clamp_pan_axis(disp_w, container_w, state.preview_pan.0);
    let clamped_pan_y = clamp_pan_axis(disp_h, container_h, state.preview_pan.1);
    let offset_x = preview_center_offset(disp_w, container_w) + clamped_pan_x;
    let offset_y = preview_center_offset(disp_h, container_h) + clamped_pan_y;

    // 网格缩略图：既是列表图，也是预览的即时占位（§7.2），零系统调用查内存索引
    state.prioritize_around_active(2);
    let thumb_path = if !holding_original && meta.has_crop && meta.crop_hash != 0 {
        state
            .cropped_thumbs
            .get(&meta.primary_path)
            .filter(|(h, _, _)| *h == meta.crop_hash)
            .map(|(_, p, _)| p.clone())
            .or_else(|| state.image_manager.ready_thumb_for_meta(&meta))
    } else {
        state.image_manager.ready_thumb_for_meta(&meta)
    };

    // §7.2：预览绝不直接渲染原图；命中内存母版直接画，否则本帧用缩略图占位并在后台备母版。
    let source = source_file_of(&meta);
    let has_master = state
        .preview_image
        .as_ref()
        .is_some_and(|(p, _)| p == &meta.primary_path);
    if !has_master
        && !display_baked
        && state.preview_request.as_deref() != Some(meta.primary_path.as_str())
    {
        if let Some(src) = source.clone() {
            let cancel = state.begin_preview_load(meta.primary_path.clone());
            load_preview_image_with_options(
                cx.entity().clone(),
                state.image_manager.clone(),
                meta.primary_path.clone(),
                src,
                photo_domain::AdjustParams::default(),
                state.preview_render_options(),
                cancel,
                cx,
            );
        }
    }

    let is_raw = source
        .as_ref()
        .is_some_and(|s| matches!(s.format, photo_domain::ImageFormat::Raw(_)));
    let original_path = PathBuf::from(&meta.primary_path);
    let use_original = wants_original(
        is_raw,
        (disp_w, disp_h),
        MASTER_SIZE,
        original_path.exists(),
        display_baked,
        state.preview_zoom == 0.0,
    );

    let master = state
        .preview_image
        .as_ref()
        .filter(|(p, _)| p == &meta.primary_path)
        .map(|(_, img)| img.clone());

    let base_image = if holding_original {
        state
            .preview_base_image
            .as_ref()
            .filter(|(p, _)| p == &meta.primary_path)
            .map(|(_, img)| img.clone())
    } else {
        None
    };

    let need_full = wants_raw_full(is_raw, (disp_w, disp_h), MASTER_SIZE, display_baked);
    if !need_full && state.preview_full_request.is_some() {
        // 退出 1:1 或缩小到母版像素以内时立即取消在途 RAW 全尺寸解码
        state.cancel_preview_full_load();
    }
    let full = if need_full {
        state
            .preview_full
            .as_ref()
            .filter(|(p, _)| p == &meta.primary_path)
            .map(|(_, img)| img.clone())
    } else {
        None
    };
    if need_full
        && full.is_none()
        && state.preview_full_request.as_deref() != Some(meta.primary_path.as_str())
        && let Some(src) = source.clone()
    {
        let cancel = state.begin_preview_full_load(meta.primary_path.clone());
        load_preview_full(
            cx.entity().clone(),
            state.image_manager.clone(),
            meta.primary_path.clone(),
            src,
            cancel,
            cx,
        );
    }

    let want_full_adjusted = display_baked
        && !holding_original
        && exceeds_master_res((disp_w, disp_h), crate::image::ADJUST_SOURCE_SIZE);
    let toned_full_ready = state
        .preview_full_toned_params
        .as_ref()
        .is_some_and(|(p, _, sb)| p == &meta.primary_path && *sb == shadow_boost_active);
    let full_toned = if want_full_adjusted && toned_full_ready {
        state
            .preview_full
            .as_ref()
            .filter(|(p, _)| p == &meta.primary_path)
            .map(|(_, img)| img.clone())
    } else {
        None
    };
    if want_full_adjusted && full_toned.is_none() {
        state.request_adjust_full(cx);
    }

    let backdrop_master = if use_original || full.is_some() || full_toned.is_some() {
        master.clone()
    } else {
        None
    };

    let busy_label = if need_full && full.is_none() && state.preview_full_request.is_some() {
        Some("正在解码原图…")
    } else if want_full_adjusted
        && full_toned.is_none()
        && state.preview_full_toned_request.is_some()
    {
        Some("正在渲染全分辨率…")
    } else {
        None
    };

    let is_fit = (state.preview_zoom - 1.0).abs() < 1e-4;
    let zoom_pct = if state.preview_zoom == 0.0 {
        100
    } else if natural_w > 0.0 {
        ((disp_w / natural_w) * 100.0).round() as i32
    } else {
        100
    };

    let entity = cx.entity().clone();
    let image_entity = cx.entity().clone();
    let is_dragging = state.preview_drag_start.is_some();
    let can_pan = disp_w > container_w || disp_h > container_h;
    let clip_mask = if state.show_clipping && !holding_original {
        state
            .preview_clip_mask
            .as_ref()
            .filter(|(p, _)| p == &meta.primary_path)
            .map(|(_, img)| img.clone())
    } else {
        None
    };
    let peaking_mask = if state.preview_peaking.mode.is_active() && !holding_original {
        state
            .preview_peaking_mask
            .as_ref()
            .filter(|(p, _)| p == &meta.primary_path)
            .map(|(_, img)| img.clone())
    } else {
        None
    };
    let region_overlay = state.region_bbox;
    let region_path = meta.primary_path.clone();

    let sem = semantic_colors(cx);
    let dark_theme = is_dark(cx);
    let lights_out = state.lights_out;
    let canvas = viewing_canvas_style_for(state.app_config.viewing_background, lights_out, cx);

    // 仅在主动进入框选态 / 存在已画框 / 框选识别中 / 按住 Shift / 按住 `\` 对比原图 / AI 降噪态时显露精简状态胶囊；常态画布 100% 洁净
    let active_mode_pill = render_active_mode_pill(
        state,
        holding_original,
        denoise_showing_before && !holding_original,
        denoised_img.is_some(),
        sem.review,
        cx,
    );
    // 左上角个人新种与国家保护等级 HUD（仅当本图命中新种 / 保护物种 / 已知生涯首见时显露）
    let species_highlight_hud =
        render_preview_species_highlight_hud(state, &meta, active_mode_pill.is_some(), cx);
    // 右上角条件审片浮标（仅预览暗部提亮 / 对焦峰值控制胶囊；常态隐藏）
    let inspect_badges = render_preview_inspect_badges(state, sem.review, cx);

    // 1:1 审焦导航缩略图（仅放大 > 1.05× 且溢出视口时显现，直接复用已解码母版零额外解码）
    let minimap_el = should_show_minimap(
        state.preview_zoom,
        fit,
        (disp_w, disp_h),
        (container_w, container_h),
    )
    .then(|| {
        let inner_box = (MINIMAP_W - MINIMAP_PAD * 2.0, MINIMAP_H - MINIMAP_PAD * 2.0);
        let geom = minimap_geometry(
            (disp_w, disp_h),
            (container_w, container_h),
            (clamped_pan_x, clamped_pan_y),
            inner_box,
        )?;
        Some(render_minimap(
            geom,
            (disp_w, disp_h),
            (container_w, container_h),
            zoom_pct,
            master.clone(),
            thumb_path.clone(),
            state.thumb_image_cache.as_ref(),
            canvas.tile_well,
            sem.bbox_selected,
            cx,
        ))
    })
    .flatten();

    let bottom_hud = render_bottom_hud(state, is_fit, zoom_pct, cx);

    v_flex()
        .w_full()
        .h_full()
        .bg(canvas.bg)
        .relative()
        .overflow_hidden()
        // ── 1. 图片主视口 ──
        .child(
            div()
                .id("photo-preview-viewport")
                .test_support()
                .w_full()
                .flex_1()
                .relative()
                .overflow_hidden()
                .bg(canvas.bg)
                .cursor(if is_dragging {
                    CursorStyle::ClosedHand
                } else if state.region_select
                    || state.region_shift_held
                    || state.region_drag_start.is_some()
                {
                    CursorStyle::Crosshair
                } else if can_pan {
                    CursorStyle::OpenHand
                } else {
                    CursorStyle::Arrow
                })
                .on_prepaint(move |bounds, _window, cx| {
                    let w = f32::from(bounds.size.width) as f64;
                    let h = f32::from(bounds.size.height) as f64;
                    if w > 10.0 && h > 10.0 {
                        entity.update(cx, |state, cx| {
                            let changed = match state.preview_viewport_size {
                                Some((cur_w, cur_h)) => {
                                    (cur_w - w).abs() >= 1.0 || (cur_h - h).abs() >= 1.0
                                }
                                None => true,
                            };
                            if changed {
                                state.preview_viewport_size = Some((w, h));
                                cx.notify();
                            }
                        });
                    }
                })
                .on_modifiers_changed(cx.listener(
                    |state, event: &gpui_kit::ModifiersChangedEvent, _window, cx| {
                        if state.region_shift_held != event.modifiers.shift {
                            state.region_shift_held = event.modifiers.shift;
                            cx.notify();
                        }
                    },
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|state, event: &gpui_kit::MouseDownEvent, window, cx| {
                        // 点击画布时恢复 PhotoBrowser 根焦点（未在「校核」输入/键盘态时），确保 Esc 立即响应
                        if !state.subject_review_focus
                            && let Some(focus) = state.focus_handle.clone()
                        {
                            focus.focus(window, cx);
                        }
                        if event.click_count == 2 {
                            BBOX_CLICK_DOWN.set(None);
                            if (state.preview_zoom - 1.0).abs() < 1e-4 {
                                state.preview_zoom = 0.0;
                            } else {
                                state.preview_zoom = 1.0;
                                state.cancel_preview_full_load();
                            }
                            state.preview_pan = (0.0, 0.0);
                            cx.notify();
                        } else if starts_region_drag(state.region_select, event.modifiers.shift) {
                            BBOX_CLICK_DOWN.set(None);
                            // 重画新框前先作废上一次未完成的框选识别
                            state.clear_region_box();
                            state.region_drag_start = Some((
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            ));
                            cx.notify();
                        } else {
                            BBOX_CLICK_DOWN.set(Some((
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            )));
                            state.preview_drag_start = Some((event.position.x, event.position.y));
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|state, event: &gpui_kit::MouseDownEvent, _window, cx| {
                        BBOX_CLICK_DOWN.set(None);
                        // 正在拖拽、已有已画框或框选识别进行中：右键立即取消并清除（不弹右键菜单）
                        if state.region_drag_start.is_some()
                            || state.region_bbox.is_some()
                            || state.region_recognizing
                        {
                            let was_recog = state.clear_region_box();
                            state.set_status_message(if was_recog {
                                "已取消框选识别"
                            } else {
                                "已取消框选"
                            });
                            cx.notify();
                            return;
                        }
                        let path = state
                            .primary_selected_meta()
                            .map(|m| m.primary_path.clone())
                            .unwrap_or_default();
                        if path.is_empty() {
                            return;
                        }
                        // 开启检测框时右键直接命中主体框：选中该主体并在菜单顶部提供「删除主体框 #N」
                        if state.show_bbox
                            && let Some((rx, ry, rw, rh)) = state.preview_image_rect
                            && rw > 0.0
                            && rh > 0.0
                        {
                            let raw_nx = ((f32::from(event.position.x) as f64 - rx) / rw) as f32;
                            let raw_ny = ((f32::from(event.position.y) as f64 - ry) / rh) as f32;
                            let (norm_x, norm_y) = unproject_preview_norm(state, raw_nx, raw_ny);
                            if let Some(hit_idx) = state
                                .primary_selected_meta()
                                .and_then(|m| hit_test_subject(&m.subjects, norm_x, norm_y))
                            {
                                state.select_subject(hit_idx, cx);
                                state.open_subject_context_menu(
                                    f32::from(event.position.x),
                                    f32::from(event.position.y),
                                    path,
                                    hit_idx,
                                    cx,
                                );
                                return;
                            }
                        }
                        state.open_photo_context_menu(
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                            path,
                            cx,
                        );
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |state, event: &gpui_kit::MouseUpEvent, _window, cx| {
                        MINIMAP_DRAGGING.set(false);
                        if let Some(start) = state.region_drag_start.take() {
                            BBOX_CLICK_DOWN.set(None);
                            let end = (
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            );
                            let bbox = state
                                .preview_image_rect
                                .and_then(|rect| region_bbox_from_drag(start, end, rect))
                                .map(|b| unproject_region_bbox(state, b))
                                .filter(|b| (b.x2 - b.x1) * (b.y2 - b.y1) >= 0.0004);
                            state.region_bbox = bbox;
                            if let Some(b) = bbox {
                                let entity = cx.entity().clone();
                                let path = PathBuf::from(region_path.clone());
                                let expected_gen = state.region_recog_gen;
                                defer_entity_action(cx, entity, move |entity, cx| {
                                    let still_active = {
                                        let s = entity.read(cx);
                                        s.region_bbox == Some(b)
                                            && s.region_recog_gen == expected_gen
                                    };
                                    if still_active {
                                        start_region_recognition(entity, path, b, cx);
                                    }
                                });
                            }
                            cx.notify();
                        } else {
                            state.preview_drag_start = None;
                            if let Some((down_x, down_y)) = BBOX_CLICK_DOWN.take() {
                                let up_x = f32::from(event.position.x) as f64;
                                let up_y = f32::from(event.position.y) as f64;
                                // 位移 <= 5px 视为点击（不干扰缩放平移），开启检测框时按小框优先命中主体
                                if (up_x - down_x).hypot(up_y - down_y) <= 5.0
                                    && state.show_bbox
                                    && let Some((rx, ry, rw, rh)) = state.preview_image_rect
                                    && rw > 0.0
                                    && rh > 0.0
                                {
                                    let raw_nx = ((up_x - rx) / rw) as f32;
                                    let raw_ny = ((up_y - ry) / rh) as f32;
                                    let (norm_x, norm_y) =
                                        unproject_preview_norm(state, raw_nx, raw_ny);
                                    if let Some(hit_idx) = state
                                        .primary_selected_meta()
                                        .and_then(|m| hit_test_subject(&m.subjects, norm_x, norm_y))
                                    {
                                        state.select_subject(hit_idx, cx);
                                    }
                                }
                            }
                        }
                    }),
                )
                .on_mouse_move(cx.listener(
                    move |state, event: &gpui_kit::MouseMoveEvent, _window, cx| {
                        let shift = event.modifiers.shift;
                        let shift_changed = state.region_shift_held != shift;
                        state.region_shift_held = shift;

                        if let Some(start) = state.region_drag_start {
                            let end = (
                                f32::from(event.position.x) as f64,
                                f32::from(event.position.y) as f64,
                            );
                            state.region_bbox = state
                                .preview_image_rect
                                .and_then(|rect| region_bbox_from_drag(start, end, rect))
                                .map(|b| unproject_region_bbox(state, b));
                            cx.notify();
                        } else if let Some((start_x, start_y)) = state.preview_drag_start {
                            let dx = f32::from(event.position.x - start_x) as f64;
                            let dy = f32::from(event.position.y - start_y) as f64;
                            if let Some((down_x, down_y)) = BBOX_CLICK_DOWN.get() {
                                let cur_x = f32::from(event.position.x) as f64;
                                let cur_y = f32::from(event.position.y) as f64;
                                if (cur_x - down_x).hypot(cur_y - down_y) > 5.0 {
                                    BBOX_CLICK_DOWN.set(None);
                                }
                            }
                            if dx.abs() > 0.0 || dy.abs() > 0.0 {
                                state.preview_pan.0 += dx;
                                state.preview_pan.1 += dy;
                                state.preview_drag_start =
                                    Some((event.position.x, event.position.y));
                                cx.notify();
                            }
                        } else if shift_changed {
                            cx.notify();
                        }
                    },
                ))
                .on_scroll(
                    cx.listener(|state, event: &gpui_kit::ScrollEvent, _window, cx| {
                        handle_preview_scroll(state, event, cx);
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(offset_y as f32))
                        .left(px(offset_x as f32))
                        .w(px(disp_w as f32))
                        .h(px(disp_h as f32))
                        .on_prepaint(move |bounds, _window, cx| {
                            let rect = (
                                f32::from(bounds.origin.x) as f64,
                                f32::from(bounds.origin.y) as f64,
                                f32::from(bounds.size.width) as f64,
                                f32::from(bounds.size.height) as f64,
                            );
                            image_entity.update(cx, |state, cx| {
                                let changed = match state.preview_image_rect {
                                    Some((x, y, w, h)) => {
                                        (x - rect.0).abs() >= 0.5
                                            || (y - rect.1).abs() >= 0.5
                                            || (w - rect.2).abs() >= 0.5
                                            || (h - rect.3).abs() >= 0.5
                                    }
                                    None => true,
                                };
                                if changed {
                                    state.preview_image_rect = Some(rect);
                                    cx.notify();
                                }
                            });
                        })
                        // 母版底座（见上方 backdrop_master）：观察点给无头冒烟断言
                        .children(backdrop_master.map(|base| {
                            div()
                                .id("preview-image-backdrop")
                                .test_support()
                                .absolute()
                                .top(px(0.))
                                .left(px(0.))
                                .w_full()
                                .h_full()
                                .child(img(base).w_full().h_full())
                                .into_any_element()
                        }))
                        .child({
                            let is_thumb_fallback = denoised_img.is_none()
                                && !use_original
                                && full.is_none()
                                && full_toned.is_none()
                                && base_image.is_none()
                                && master.is_none();
                            let source: Option<ImageSource> = if let Some(dn_img) = denoised_img {
                                Some(dn_img.into())
                            } else if use_original {
                                Some(original_path.clone().into())
                            } else if let Some(full_img) = full {
                                Some(full_img.into())
                            } else if let Some(toned_full) = full_toned {
                                Some(toned_full.into())
                            } else if let Some(base_img) = base_image {
                                Some(base_img.into())
                            } else if let Some(master_img) = master {
                                Some(master_img.into())
                            } else {
                                thumb_path.clone().map(Into::into)
                            };
                            let (popover, border, fg) = (
                                cx.theme().popover.opacity(0.92),
                                cx.theme().border.opacity(0.6),
                                cx.theme().muted_foreground,
                            );
                            match source {
                                Some(src) => img(src)
                                    .when_some(
                                        use_original
                                            .then_some(state.preview_original_cache.as_ref())
                                            .flatten(),
                                        |el, c| el.image_cache(c),
                                    )
                                    .when_some(
                                        is_thumb_fallback
                                            .then_some(state.thumb_image_cache.as_ref())
                                            .flatten(),
                                        |el, c| el.image_cache(c),
                                    )
                                    .id("preview-image-source")
                                    .w_full()
                                    .h_full()
                                    .with_loading(move || {
                                        div()
                                            .size_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(preview_loading_pill(
                                                "preview-loading-texture",
                                                "正在载入原图…",
                                                popover,
                                                border,
                                                fg,
                                            ))
                                            .into_any_element()
                                    })
                                    .into_any_element(),
                                None => div()
                                    .w_full()
                                    .h_full()
                                    .bg(canvas.tile_well)
                                    .into_any_element(),
                            }
                        })
                        // ── 叠加层：剪切警告 ──
                        .children(clip_mask.map(|mask| {
                            div()
                                .absolute()
                                .top(px(0.))
                                .left(px(0.))
                                .w_full()
                                .h_full()
                                .opacity(0.7)
                                .child(img(mask).w_full().h_full())
                        }))
                        // ── 叠加层：对焦峰值（Shift+P：细节/边缘合焦像素高亮，严格对齐缩放/平移/裁切/旋转）──
                        .children(peaking_mask.map(|mask| {
                            div()
                                .id("preview-focus-peaking-overlay")
                                .test_support()
                                .absolute()
                                .top(px(0.))
                                .left(px(0.))
                                .w_full()
                                .h_full()
                                .child(img(mask).w_full().h_full())
                        }))
                        // ── 叠加层：克制语义多主体检测框（V）──
                        .when(state.show_bbox, |this| {
                            render_subject_bboxes(
                                this,
                                state,
                                &meta,
                                disp_w,
                                disp_h,
                                (orig_w, orig_h),
                                active_crop,
                                cx,
                            )
                        })
                        // ── 叠加层：插件预览标注（HostEffect::SetPreviewOverlay）──
                        .when(
                            state.show_bbox && !state.plugin_preview_overlays.is_empty(),
                            |this| {
                                render_plugin_preview_overlays(
                                    this,
                                    state,
                                    &state.plugin_preview_overlays,
                                    disp_w,
                                    disp_h,
                                    (orig_w, orig_h),
                                    active_crop,
                                    cx,
                                )
                            },
                        )
                        // ── 叠加层：手动框选矩形（已画框时右上角带一键取消 `×`）──
                        .when(region_overlay.is_some(), |this| {
                            let raw_bbox = region_overlay.unwrap();
                            let bbox = active_crop
                                .and_then(|c| {
                                    project_bbox_orig_to_cropped(&raw_bbox, &c, orig_w, orig_h)
                                })
                                .unwrap_or(raw_bbox);
                            let bx = bbox.x1 as f64 * disp_w;
                            let by = bbox.y1 as f64 * disp_h;
                            let bw = ((bbox.x2 - bbox.x1) as f64 * disp_w).max(2.0);
                            let bh = ((bbox.y2 - bbox.y1) as f64 * disp_h).max(2.0);
                            let show_cancel_btn = state.region_drag_start.is_none();
                            let popover_bg = cx.theme().popover.opacity(0.94);
                            let hover_bg = cx.theme().secondary_hover;
                            let review_col = sem.review;

                            this.child(
                                div()
                                    .id("preview-region-bbox")
                                    .test_support()
                                    .absolute()
                                    .top(px(by as f32))
                                    .left(px(bx as f32))
                                    .w(px(bw as f32))
                                    .h(px(bh as f32))
                                    .border(px(1.5))
                                    .border_color(review_col)
                                    .bg(review_col.opacity(0.12))
                                    .when(show_cancel_btn, |el| {
                                        let inside = bw >= 28.0 && bh >= 24.0;
                                        el.child(
                                            div()
                                                .id("preview-region-bbox-cancel")
                                                .test_support()
                                                .absolute()
                                                .top(if inside { px(2.) } else { px(-21.) })
                                                .right(if inside { px(2.) } else { px(0.) })
                                                .w(px(20.))
                                                .h(px(20.))
                                                .rounded(px(3.))
                                                .bg(popover_bg)
                                                .border(BORDER_WIDTH)
                                                .border_color(review_col)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("取消框选 (Esc / 右键)")
                                                        .build(window, cx)
                                                })
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|state, _, window, cx| {
                                                        cx.stop_propagation();
                                                        BBOX_CLICK_DOWN.set(None);
                                                        if !state.subject_review_focus
                                                            && let Some(focus) =
                                                                state.focus_handle.clone()
                                                        {
                                                            focus.focus(window, cx);
                                                        }
                                                        let was_recog = state.clear_region_box();
                                                        state.set_status_message(if was_recog {
                                                            "已取消框选识别"
                                                        } else {
                                                            "已清除框选"
                                                        });
                                                        cx.notify();
                                                    }),
                                                )
                                                .on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(|_, _, _, cx| {
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child(
                                                    Icon::new(IconName::X)
                                                        .size(px(12.))
                                                        .text_color(review_col),
                                                ),
                                        )
                                    }),
                            )
                        })
                        // ── 叠加层：相机 AF 对焦点光学准星（F）──
                        .when(state.show_focus && meta.focus_point.is_some(), |this| {
                            let pt = meta.focus_point.as_ref().unwrap();
                            render_af_reticle(
                                this,
                                pt,
                                disp_w,
                                disp_h,
                                (orig_w, orig_h),
                                active_crop,
                                sem.af_reticle,
                            )
                        }),
                )
                // ── 条件模式胶囊（常态隐藏；框选/已画框/识别中提供可点取消与退出按钮）──
                .when_some(active_mode_pill, |this, pill| this.child(pill))
                // ── 左上角个人新种 / 国家保护等级与生涯首见 HUD ──
                .when_some(species_highlight_hud, |this, hud| this.child(hud))
                // ── 右上角审片浮标（暗部提亮仅预览标识 / 对焦峰值模式、颜色与灵敏度调节）──
                .when_some(inspect_badges, |this, badges| this.child(badges))
                // ── 1:1 审焦导航缩略图（右下角内嵌，复用母版零额外解码）──
                .when_some(minimap_el, |this, mm| this.child(mm))
                // ── 叠加层：加载中 ──
                .children(busy_label.map(|label| {
                    preview_loading_overlay(
                        "preview-loading",
                        label,
                        cx.theme().popover.opacity(0.92),
                        cx.theme().border.opacity(0.6),
                        cx.theme().muted_foreground,
                    )
                })),
        )
        // ── 2. 精简底部浮动暗房 HUD 工具条（<= 580px，关灯态隐退、悬停唤醒）──
        .child(bottom_hud)
        // ── 3. 胶片条（80px，关灯态叠加黑幕、悬停唤醒）──
        .child(lights_out_chrome(
            "lights-out-scrim-filmstrip",
            render_filmstrip(state, window, cx),
            lights_out,
            false,
            dark_theme,
        ))
        .into_any_element()
}

/// 渲染预览左上角「个人新种 / 国家保护等级 / 生涯首见」轻量暗房 HUD 胶囊（0.5px 边框、零 `·`）。
fn render_preview_species_highlight_hud(
    state: &AppState,
    meta: &CaptureMeta,
    below_mode_pill: bool,
    cx: &Context<AppState>,
) -> Option<AnyElement> {
    let hl = state.highlight_for(&meta.primary_path)?;
    let has_prot = hl.protection.as_ref().is_some_and(|p| p.is_protected());
    if !hl.is_lifer && !has_prot {
        return None;
    }

    let theme = cx.theme();
    let popover_bg = theme.popover.opacity(0.92);
    let border_col = theme.border;
    let muted = theme.muted_foreground;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    let lifer_gold = crate::theme::hex_to_hsla(crate::theme::const_rgb(0xd99b26));
    let prot_info = hl.protection.as_ref().filter(|p| p.is_protected());
    let prot_color = prot_info.map(|p| match p.cn_level {
        Some(photo_engine::protection::ProtectionLevel::Class1) => {
            crate::theme::hex_to_hsla(crate::theme::const_rgb(0xd45753))
        }
        Some(photo_engine::protection::ProtectionLevel::Class2) => {
            crate::theme::hex_to_hsla(crate::theme::const_rgb(0xd88832))
        }
        Some(photo_engine::protection::ProtectionLevel::SanYou) => {
            crate::theme::hex_to_hsla(crate::theme::const_rgb(0x469297))
        }
        None => crate::theme::hex_to_hsla(crate::theme::const_rgb(0xc9624c)),
    });
    let prot_label = prot_info.map(|p| p.full_label()).filter(|s| !s.is_empty());
    let first_seen = hl.first_seen_display();
    let top_px = if below_mode_pill { px(44.) } else { px(10.) };

    let pill = h_flex()
        .id("preview-species-highlight-hud")
        .test_support()
        .items_center()
        .gap_1p5()
        .px_2()
        .py(px(4.))
        .rounded(radius)
        .bg(popover_bg)
        .border(BORDER_WIDTH)
        .border_color(border_col)
        .text_xs()
        .when(hl.is_lifer, |row| {
            row.child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(px(3.))
                    .bg(lifer_gold.opacity(0.18))
                    .border(BORDER_WIDTH)
                    .border_color(lifer_gold.opacity(0.6))
                    .text_color(lifer_gold)
                    .font_semibold()
                    .child(
                        Icon::new(IconName::Sparkles)
                            .size(px(11.))
                            .text_color(lifer_gold),
                    )
                    .child("个人新种"),
            )
        })
        .when_some(prot_label.zip(prot_color), |row, (label, col)| {
            row.child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(px(3.))
                    .bg(col.opacity(0.16))
                    .border(BORDER_WIDTH)
                    .border_color(col.opacity(0.55))
                    .text_color(col)
                    .font_semibold()
                    .child(
                        Icon::new(IconName::ShieldCheck)
                            .size(px(11.))
                            .text_color(col),
                    )
                    .child(label),
            )
        })
        .when_some(first_seen, |row, fs| {
            row.child(
                div()
                    .font_family(mono)
                    .text_color(muted)
                    .child(format!("首见 {fs}")),
            )
        });

    Some(
        div()
            .absolute()
            .top(top_px)
            .left(px(10.))
            .child(lights_out_floating(
                "lights-out-hud-species-highlight",
                pill,
                state.lights_out,
            ))
            .into_any_element(),
    )
}

/// 渲染左上角条件模式胶囊：常态不占画布；在框选模式/已画框/框选识别中提供一键「取消 / 清除框选 / 退出框选」按钮。
fn render_active_mode_pill(
    state: &AppState,
    holding_original: bool,
    denoise_before: bool,
    denoise_previewing: bool,
    review_color: Hsla,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let theme = cx.theme();
    let popover_bg = theme.popover.opacity(0.92);
    let border_col = theme.border;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let hover_bg = theme.secondary_hover;
    let radius = theme.radius;

    enum PillKind {
        Dragging,
        Recognizing,
        HasBox { in_mode: bool },
        RegionMode,
        ShiftHeld,
        HoldingOriginal,
        DenoiseBefore,
        DenoisePreview,
    }

    let kind = if state.region_drag_start.is_some() {
        PillKind::Dragging
    } else if state.region_recognizing {
        PillKind::Recognizing
    } else if state.region_bbox.is_some() {
        PillKind::HasBox {
            in_mode: state.region_select,
        }
    } else if state.region_select {
        PillKind::RegionMode
    } else if state.region_shift_held {
        PillKind::ShiftHeld
    } else if holding_original {
        PillKind::HoldingOriginal
    } else if denoise_before {
        PillKind::DenoiseBefore
    } else if denoise_previewing {
        PillKind::DenoisePreview
    } else {
        return None;
    };

    let (label, text_col): (&'static str, Hsla) = match kind {
        PillKind::Dragging => ("松开左键识别 / 右键或 Esc 取消", review_color),
        PillKind::Recognizing => ("框选识别中…", review_color),
        PillKind::HasBox { .. } => ("已框选区域", review_color),
        PillKind::RegionMode => ("框选模式 / 拖拽画框 / Esc 退出", review_color),
        PillKind::ShiftHeld => ("Shift 框选 / 左键拖拽画框", review_color),
        PillKind::HoldingOriginal => ("原图对比", fg),
        PillKind::DenoiseBefore => ("降噪前对比", fg),
        PillKind::DenoisePreview => ("AI 降噪预览", theme.primary),
    };

    let mut pill = h_flex()
        .id("preview-active-mode-pill")
        .test_support()
        .absolute()
        .top(px(10.))
        .left(px(10.))
        .items_center()
        .gap_2()
        .px_2()
        .py(px(3.))
        .rounded(radius)
        .bg(popover_bg)
        .border(BORDER_WIDTH)
        .border_color(border_col)
        .text_xs()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
            }),
        )
        .child(div().text_color(text_col).child(label));

    let make_action_btn =
        |id: &'static str, btn_label: &'static str, btn_color: Hsla, btn_border: Hsla| {
            div()
                .id(id)
                .test_support()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(3.))
                .border(BORDER_WIDTH)
                .border_color(btn_border)
                .text_xs()
                .text_color(btn_color)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .child(btn_label)
        };

    match kind {
        PillKind::Recognizing => {
            pill = pill.child(
                make_action_btn("preview-region-cancel", "取消", review_color, review_color)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|state, _, window, cx| {
                            cx.stop_propagation();
                            BBOX_CLICK_DOWN.set(None);
                            if !state.subject_review_focus
                                && let Some(focus) = state.focus_handle.clone()
                            {
                                focus.focus(window, cx);
                            }
                            state.clear_region_box();
                            state.set_status_message("已取消框选识别");
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        PillKind::HasBox { in_mode } => {
            pill = pill.child(
                make_action_btn(
                    "preview-region-clear",
                    "清除框选",
                    review_color,
                    review_color,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|state, _, window, cx| {
                        cx.stop_propagation();
                        BBOX_CLICK_DOWN.set(None);
                        if !state.subject_review_focus
                            && let Some(focus) = state.focus_handle.clone()
                        {
                            focus.focus(window, cx);
                        }
                        state.clear_region_box();
                        state.set_status_message("已清除框选");
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                    }),
                ),
            );
            if in_mode {
                pill = pill.child(
                    make_action_btn("preview-region-exit", "退出", muted, border_col)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|state, _, window, cx| {
                                cx.stop_propagation();
                                BBOX_CLICK_DOWN.set(None);
                                if !state.subject_review_focus
                                    && let Some(focus) = state.focus_handle.clone()
                                {
                                    focus.focus(window, cx);
                                }
                                state.exit_region_mode();
                                state.set_status_message("已退出框选模式");
                                cx.notify();
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                            }),
                        ),
                );
            }
        }
        PillKind::RegionMode => {
            pill = pill.child(
                make_action_btn("preview-region-exit", "退出框选", muted, border_col)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|state, _, window, cx| {
                            cx.stop_propagation();
                            BBOX_CLICK_DOWN.set(None);
                            if !state.subject_review_focus
                                && let Some(focus) = state.focus_handle.clone()
                            {
                                focus.focus(window, cx);
                            }
                            state.exit_region_mode();
                            state.set_status_message("已退出框选模式");
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        PillKind::Dragging
        | PillKind::ShiftHeld
        | PillKind::HoldingOriginal
        | PillKind::DenoiseBefore
        | PillKind::DenoisePreview => {}
    }

    Some(pill.into_any_element())
}

/// 渲染右上角仅预览审片浮标：
/// - 暗部提亮激活时显示克制「暗部提亮 仅预览」标识（提醒用户未修改持久化调整参数）；
/// - 对焦峰值激活时显示「模式 / 颜色 / 灵敏度」交互微调条与一键关闭。
fn render_preview_inspect_badges(
    state: &AppState,
    accent_amber: Hsla,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let shadow_on = state.preview_shadow_boost;
    let peaking = state.preview_peaking;
    let peaking_on = peaking.mode.is_active();
    if !shadow_on && !peaking_on {
        return None;
    }

    let theme = cx.theme();
    let popover_bg = theme.popover.opacity(0.92);
    let border_col = theme.border;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let hover_bg = theme.secondary_hover;
    let radius = theme.radius;

    let mut strip = h_flex()
        .id("preview-inspect-badges")
        .test_support()
        .absolute()
        .top(px(10.))
        .right(px(10.))
        .items_center()
        .gap_1p5()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
            }),
        );

    if shadow_on {
        strip = strip.child(
            h_flex()
                .id("preview-shadow-boost-badge")
                .test_support()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(3.))
                .rounded(radius)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(accent_amber.opacity(0.65))
                .text_xs()
                .tooltip(|window, cx| {
                    Tooltip::new(
                        "仅在预览显示层提亮暗部，不修改已保存的调整参数与导出效果 (Shift+S)",
                    )
                    .build(window, cx)
                })
                .child(
                    Icon::new(IconName::Sun)
                        .size(px(12.))
                        .text_color(accent_amber),
                )
                .child(
                    div()
                        .font_medium()
                        .text_color(accent_amber)
                        .child("暗部提亮 仅预览"),
                )
                .child(
                    div()
                        .id("preview-shadow-boost-close")
                        .w(px(16.))
                        .h(px(16.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|state, _, _, cx| {
                                cx.stop_propagation();
                                state.toggle_shadow_boost(cx);
                            }),
                        )
                        .child(Icon::new(IconName::X).size(px(11.)).text_color(muted)),
                ),
        );
    }

    if peaking_on {
        let swatch_rgba = match peaking.color {
            FocusPeakingColor::Green => gpui_kit::rgba(0x1ee6_50ff),
            FocusPeakingColor::Red => gpui_kit::rgba(0xff2e_2eff),
            FocusPeakingColor::Cyan => gpui_kit::rgba(0x1ae6_ffff),
        };
        let mode_text = format!("峰值 {}", peaking.mode.label());
        let sens_text = format!("灵敏度 {}", peaking.sensitivity_label());

        strip = strip.child(
            h_flex()
                .id("preview-peaking-badge")
                .test_support()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(3.))
                .rounded(radius)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border_col)
                .text_xs()
                .child(
                    div()
                        .id("preview-peaking-mode-btn")
                        .px_1()
                        .py(px(1.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .font_medium()
                        .text_color(fg)
                        .tooltip(|window, cx| {
                            Tooltip::new(
                                "切换对焦峰值模式：细节（羽丝/眼神光） / 边缘 / 关闭 (Shift+P)",
                            )
                            .build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|state, _, _, cx| {
                                cx.stop_propagation();
                                state.cycle_focus_peaking(cx);
                            }),
                        )
                        .child(mode_text),
                )
                .child(div().w(BORDER_WIDTH).h(px(12.)).bg(border_col))
                .child(
                    h_flex()
                        .id("preview-peaking-color-btn")
                        .items_center()
                        .gap_1()
                        .px_1()
                        .py(px(1.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(|window, cx| {
                            Tooltip::new("切换对焦峰值高亮颜色：绿 / 红 / 青").build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|state, _, _, cx| {
                                cx.stop_propagation();
                                state.cycle_focus_peaking_color(cx);
                            }),
                        )
                        .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(swatch_rgba))
                        .child(div().text_color(muted).child(peaking.color.label())),
                )
                .child(div().w(BORDER_WIDTH).h(px(12.)).bg(border_col))
                .child(
                    div()
                        .id("preview-peaking-sens-btn")
                        .px_1()
                        .py(px(1.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .text_color(muted)
                        .tooltip(|window, cx| {
                            Tooltip::new("切换对焦峰值灵敏度阈值：低 / 中 / 高").build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|state, _, _, cx| {
                                cx.stop_propagation();
                                state.cycle_focus_peaking_sensitivity(cx);
                            }),
                        )
                        .child(sens_text),
                )
                .child(
                    div()
                        .id("preview-peaking-close")
                        .w(px(16.))
                        .h(px(16.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|state, _, _, cx| {
                                cx.stop_propagation();
                                state.set_focus_peaking_mode(FocusPeakingMode::Off, cx);
                            }),
                        )
                        .child(Icon::new(IconName::X).size(px(11.)).text_color(muted)),
                ),
        );
    }

    Some(strip.into_any_element())
}

/// 估算预览视口容器尺寸（优先取 prepaint 实测值）。
fn estimate_viewport_size(state: &AppState, window: &Window, cx: &Context<AppState>) -> (f64, f64) {
    if let Some((w, h)) = state.preview_viewport_size {
        return (w, h);
    }
    let win_size = window.viewport_size();
    let win_w = f32::from(win_size.width) as f64;
    let win_h = f32::from(win_size.height) as f64;

    let mut avail_w = win_w;
    if let Some(area) = &state.dock_area {
        let area_ref = area.read(cx);
        if area_ref.is_dock_open(DockPlacement::Left) {
            let lw = area_ref
                .dock_size(DockPlacement::Left)
                .map(|p| f32::from(p) as f64)
                .unwrap_or(state.left_panel_width as f64);
            avail_w -= lw;
        }
        if area_ref.is_dock_open(DockPlacement::Right) {
            let rw = area_ref
                .dock_size(DockPlacement::Right)
                .map(|p| f32::from(p) as f64)
                .unwrap_or(state.right_panel_width as f64);
            avail_w -= rw;
        }
    } else {
        avail_w -= (state.left_panel_width + state.right_panel_width) as f64;
    }

    let is_client_dec = matches!(window.window_decorations(), Decorations::Client { .. });
    let title_h = if is_client_dec { 34.0 } else { 0.0 };
    let header_h = 40.0;
    let status_h = 24.0;
    let filmstrip_h = 80.0;

    let avail_h = win_h - title_h - header_h - status_h - filmstrip_h;
    (avail_w.max(400.0), avail_h.max(300.0))
}

/// 统一处理预览视口滚轮事件（横向平移 / 纵向光标锚定连续缩放）。
fn handle_preview_scroll(
    state: &mut AppState,
    event: &gpui_kit::ScrollEvent,
    cx: &mut Context<AppState>,
) {
    const LINE_TO_PX: f64 = 50.0;
    let (delta_x, delta_y) = match event.delta {
        gpui_kit::ScrollDelta::Lines(p) => {
            (f64::from(p.x) * LINE_TO_PX, f64::from(p.y) * LINE_TO_PX)
        }
        gpui_kit::ScrollDelta::Pixels(p) => (f64::from(p.x), f64::from(p.y)),
    };
    if delta_x.abs() < 0.01 && delta_y.abs() < 0.01 {
        return;
    }
    if delta_x.abs() > delta_y.abs() {
        if let (Some(rect), Some(viewport)) =
            (state.preview_image_rect, state.preview_viewport_size)
            && let Some(pan) = wheel_scroll_pan(
                (rect.2, rect.3),
                viewport,
                state.preview_pan,
                (delta_x, delta_y),
                event.modifiers.shift,
            )
        {
            state.preview_pan = pan;
            cx.notify();
        }
        return;
    }
    let cursor = (
        f32::from(event.position.x) as f64,
        f32::from(event.position.y) as f64,
    );
    if state.zoom_preview_at_cursor(delta_y, cursor) {
        cx.notify();
    }
}

/// 当预览正在显示裁切成品时，把屏幕归一化坐标逆映射到原图归一化空间，供命中检测与手动框选复用。
fn unproject_preview_norm(state: &AppState, nx: f32, ny: f32) -> (f32, f32) {
    let holding_original = state.before_after_held && !state.adjust.is_neutral();
    if holding_original || state.adjust.crop.is_identity() {
        return (nx, ny);
    }
    let (ow, oh) = state
        .primary_selected_meta()
        .map(|m| {
            (
                m.image_width.unwrap_or(4000),
                m.image_height.unwrap_or(3000),
            )
        })
        .unwrap_or((4000, 3000));
    unproject_point_cropped_to_orig(nx, ny, &state.adjust.crop, ow, oh).unwrap_or((nx, ny))
}

fn unproject_region_bbox(state: &AppState, bbox: BBox) -> BBox {
    let holding_original = state.before_after_held && !state.adjust.is_neutral();
    if holding_original || state.adjust.crop.is_identity() {
        return bbox;
    }
    let (ow, oh) = state
        .primary_selected_meta()
        .map(|m| {
            (
                m.image_width.unwrap_or(4000),
                m.image_height.unwrap_or(3000),
            )
        })
        .unwrap_or((4000, 3000));
    let corners = [
        (bbox.x1, bbox.y1),
        (bbox.x2, bbox.y1),
        (bbox.x1, bbox.y2),
        (bbox.x2, bbox.y2),
    ];
    let mut min_x = 1.0_f32;
    let mut min_y = 1.0_f32;
    let mut max_x = 0.0_f32;
    let mut max_y = 0.0_f32;
    let mut mapped_any = false;
    for (cx, cy) in corners {
        if let Some((ox, oy)) = unproject_point_cropped_to_orig(cx, cy, &state.adjust.crop, ow, oh)
        {
            min_x = min_x.min(ox);
            min_y = min_y.min(oy);
            max_x = max_x.max(ox);
            max_y = max_y.max(oy);
            mapped_any = true;
        }
    }
    if !mapped_any {
        return bbox;
    }
    BBox {
        x1: min_x.clamp(0.0, 1.0),
        y1: min_y.clamp(0.0, 1.0),
        x2: max_x.clamp(0.0, 1.0),
        y2: max_y.clamp(0.0, 1.0),
    }
}

/// 渲染语义化多主体检测框：摒弃彩虹杂色，统一走 `theme::semantic_colors`。
/// 当前选中主体框右上角附一键删除 `×`（走 `review_ops::delete_subject`，`Ctrl+Z` 可撤销）。
#[allow(clippy::too_many_arguments)]
fn render_subject_bboxes(
    this: gpui_kit::Div,
    state: &AppState,
    meta: &CaptureMeta,
    disp_w: f64,
    disp_h: f64,
    orig_dims: (u32, u32),
    active_crop: Option<CropParams>,
    cx: &mut Context<AppState>,
) -> gpui_kit::Div {
    let sem = semantic_colors(cx);
    let theme = cx.theme();
    let popover_bg = theme.popover.opacity(0.92);
    let hover_bg = theme.secondary_hover;
    let fg = theme.foreground;
    let reject_color = sem.reject;

    if !meta.subjects.is_empty() {
        let threshold = state.app_config.recognition_review_threshold;
        let gap_threshold = state.app_config.recognition_review_gap_threshold;
        let selected_idx = state.selected_subject_index;

        // 大框先画、小框后画，当前选中主体压在最上层，避免遮挡小框与编号徽标
        let mut order: Vec<usize> = (0..meta.subjects.len()).collect();
        order.sort_by(|&a, &b| {
            let sa = &meta.subjects[a];
            let sb = &meta.subjects[b];
            let sel_a = selected_idx == Some(sa.index);
            let sel_b = selected_idx == Some(sb.index);
            sel_a
                .cmp(&sel_b)
                .then_with(|| {
                    sb.bbox
                        .area()
                        .partial_cmp(&sa.bbox.area())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| sa.index.cmp(&sb.index))
        });

        let boxes: Vec<AnyElement> = order
            .into_iter()
            .filter_map(|pos| {
                let subj = &meta.subjects[pos];
                let subj_idx = subj.index;
                let projected = if let Some(crop) = active_crop {
                    project_bbox_orig_to_cropped(&subj.bbox, &crop, orig_dims.0, orig_dims.1)?
                } else {
                    subj.bbox
                };
                let bx = projected.x1 as f64 * disp_w;
                let by = projected.y1 as f64 * disp_h;
                let bw = ((projected.x2 - projected.x1) as f64 * disp_w).max(2.0);
                let bh = ((projected.y2 - projected.y1) as f64 * disp_h).max(2.0);
                let is_selected = selected_idx == Some(subj_idx);
                let needs_review = subj.needs_review(threshold, gap_threshold);
                let is_unrecognized = subj.display_name.trim().is_empty()
                    || subj.display_name == "<未识别>"
                    || (subj.failure != RecognitionFailureStage::None && !needs_review);

                let (border_color, border_w, fill_opacity) = if is_selected {
                    (sem.bbox_selected, px(2.), 0.12)
                } else if subj.verified {
                    (sem.verified, px(1.5), 0.04)
                } else if needs_review {
                    (sem.review, px(1.5), 0.06)
                } else if is_unrecognized {
                    (sem.bbox_unrecognized, px(1.25), 0.03)
                } else {
                    (sem.bbox_unselected, px(1.25), 0.04)
                };

                let show_name = is_selected
                    && bw >= 76.0
                    && !subj.display_name.trim().is_empty()
                    && subj.display_name != "<未识别>";
                let badge_label = if show_name {
                    format!("#{} {}", subj_idx + 1, subj.display_name)
                } else {
                    format!("{}", subj_idx + 1)
                };

                let badge_right_reserve = if is_selected {
                    if subj.verified { 42.0 } else { 22.0 }
                } else {
                    4.0
                };

                let badge = if is_selected {
                    div()
                        .absolute()
                        .top(px(1.))
                        .left(px(1.))
                        .max_w(px((bw - badge_right_reserve).max(20.0) as f32))
                        .px_1()
                        .py(px(1.))
                        .rounded(px(2.))
                        .bg(sem.bbox_selected)
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.primary_foreground)
                        .truncate()
                        .child(badge_label)
                } else {
                    div()
                        .absolute()
                        .top(px(1.))
                        .left(px(1.))
                        .px_1()
                        .py(px(1.))
                        .rounded(px(2.))
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(border_color)
                        .text_xs()
                        .font_semibold()
                        .text_color(if needs_review { sem.review } else { fg })
                        .child(badge_label)
                };

                let delete_btn = is_selected.then(|| {
                    let place_inside = bw >= 44.0 && bh >= 24.0;
                    let right_px = if !place_inside {
                        px(0.)
                    } else if subj.verified {
                        px(21.)
                    } else {
                        px(1.)
                    };
                    let top_px = if place_inside { px(1.) } else { px(-19.) };
                    div()
                        .id(SharedString::from(format!(
                            "preview-subject-delete-{subj_idx}"
                        )))
                        .test_support()
                        .absolute()
                        .top(top_px)
                        .right(right_px)
                        .w(px(18.))
                        .h(px(18.))
                        .rounded(px(2.))
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(reject_color.opacity(0.75))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(|window, cx| {
                            Tooltip::new("删除此主体框（Ctrl+Z 可撤销）").build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |state, _, window, cx| {
                                cx.stop_propagation();
                                BBOX_CLICK_DOWN.set(None);
                                if !state.subject_review_focus
                                    && let Some(focus) = state.focus_handle.clone()
                                {
                                    focus.focus(window, cx);
                                }
                                crate::state::review_ops::delete_subject(state, subj_idx, cx);
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| {
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            Icon::new(IconName::X)
                                .size(px(12.))
                                .text_color(reject_color),
                        )
                });

                Some(
                    div()
                        .id(SharedString::from(format!(
                            "preview-subject-bbox-{subj_idx}"
                        )))
                        .test_support()
                        .absolute()
                        .top(px(by as f32))
                        .left(px(bx as f32))
                        .w(px(bw as f32))
                        .h(px(bh as f32))
                        .border(border_w)
                        .border_color(border_color)
                        .bg(border_color.opacity(fill_opacity))
                        .child(badge)
                        .when_some(delete_btn, |el, btn| el.child(btn))
                        .when(subj.verified, |el| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "preview-subject-verified-{subj_idx}"
                                    )))
                                    .test_support()
                                    .absolute()
                                    .top(px(1.))
                                    .right(px(1.))
                                    .px(px(2.))
                                    .py(px(1.))
                                    .rounded(px(2.))
                                    .bg(popover_bg)
                                    .border(BORDER_WIDTH)
                                    .border_color(sem.verified)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(sem.verified),
                                    ),
                            )
                        })
                        .into_any_element(),
                )
            })
            .collect();

        this.children(boxes)
    } else if let Some(raw_bbox) = meta.taxon_bbox.as_ref() {
        // 旧记录 subjects 为空时退化为单框渲染
        let Some(bbox) = (if let Some(crop) = active_crop {
            project_bbox_orig_to_cropped(raw_bbox, &crop, orig_dims.0, orig_dims.1)
        } else {
            Some(*raw_bbox)
        }) else {
            return this;
        };
        let bx = bbox.x1 as f64 * disp_w;
        let by = bbox.y1 as f64 * disp_h;
        let bw = ((bbox.x2 - bbox.x1) as f64 * disp_w).max(2.0);
        let bh = ((bbox.y2 - bbox.y1) as f64 * disp_h).max(2.0);
        let color = match meta.recognition_status {
            Some(RecognitionStatus::NeedsReview) => sem.review,
            Some(RecognitionStatus::Confirmed) => sem.verified,
            _ => sem.bbox_selected,
        };
        this.child(
            div()
                .id("preview-subject-bbox-fallback")
                .test_support()
                .absolute()
                .top(px(by as f32))
                .left(px(bx as f32))
                .w(px(bw as f32))
                .h(px(bh as f32))
                .border(px(2.))
                .border_color(color)
                .bg(color.opacity(0.10))
                .child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .left(px(1.))
                        .px_1()
                        .py(px(1.))
                        .rounded(px(2.))
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(color)
                        .text_xs()
                        .font_semibold()
                        .text_color(fg)
                        .child("1"),
                ),
        )
    } else {
        this
    }
}

fn sanitize_overlay_bbox(bbox: &BBox) -> Option<BBox> {
    if !bbox.x1.is_finite() || !bbox.y1.is_finite() || !bbox.x2.is_finite() || !bbox.y2.is_finite()
    {
        return None;
    }
    let x1 = bbox.x1.min(bbox.x2).clamp(0.0, 1.0);
    let y1 = bbox.y1.min(bbox.y2).clamp(0.0, 1.0);
    let x2 = bbox.x1.max(bbox.x2).clamp(0.0, 1.0);
    let y2 = bbox.y1.max(bbox.y2).clamp(0.0, 1.0);
    if (x2 - x1) <= 1e-6 || (y2 - y1) <= 1e-6 {
        return None;
    }
    Some(BBox { x1, y1, x2, y2 })
}

fn format_overlay_confidence(confidence: Option<f32>) -> Option<String> {
    let raw = confidence.filter(|c| c.is_finite() && *c >= 0.0)?;
    let pct = if raw <= 1.0 {
        raw * 100.0
    } else {
        raw.clamp(0.0, 100.0)
    };
    Some(format!("{pct:.0}%"))
}

/// 渲染插件通过 `HostEffect::SetPreviewOverlay` 声明的预览画布标注框（`bbox` / `label` / `confidence`），
/// 并支持点击 (`clickable_action`) 与右键快捷动作 (`context_actions`) 回传。
#[allow(clippy::too_many_arguments)]
fn render_plugin_preview_overlays(
    this: gpui_kit::Div,
    state: &AppState,
    overlays: &[photo_plugin::PreviewOverlayItem],
    disp_w: f64,
    disp_h: f64,
    orig_dims: (u32, u32),
    active_crop: Option<CropParams>,
    cx: &mut Context<AppState>,
) -> gpui_kit::Div {
    let theme = cx.theme();
    let accent = theme.primary;
    let popover_bg = theme.popover.opacity(0.92);
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let mono = theme.mono_font_family.clone();
    let overlay_source = state.plugin_preview_overlay_source.clone();

    let items: Vec<AnyElement> = overlays
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let clean = sanitize_overlay_bbox(&item.bbox)?;
            let projected = if let Some(crop) = active_crop {
                project_bbox_orig_to_cropped(&clean, &crop, orig_dims.0, orig_dims.1)?
            } else {
                clean
            };
            let bx = projected.x1 as f64 * disp_w;
            let by = projected.y1 as f64 * disp_h;
            let bw = ((projected.x2 - projected.x1) as f64 * disp_w).max(2.0);
            let bh = ((projected.y2 - projected.y1) as f64 * disp_h).max(2.0);

            let label_text = item.label.trim();
            let conf_text = format_overlay_confidence(item.confidence);
            let has_caption = !label_text.is_empty() || conf_text.is_some();

            let caption = has_caption.then(|| {
                let inside = bh >= 24.0;
                h_flex()
                    .absolute()
                    .top(if inside { px(1.) } else { px(-20.) })
                    .left(px(1.))
                    .max_w(px((bw - 4.0).max(96.0) as f32))
                    .px_1p5()
                    .py(px(1.))
                    .gap_1()
                    .items_center()
                    .rounded(px(2.))
                    .bg(popover_bg)
                    .border(BORDER_WIDTH)
                    .border_color(accent.opacity(0.7))
                    .text_xs()
                    .when(!label_text.is_empty(), |row| {
                        row.child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .font_medium()
                                .text_color(fg)
                                .child(label_text.to_string()),
                        )
                    })
                    .when_some(conf_text, |row, pct| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .font_family(mono.clone())
                                .text_color(muted)
                                .child(pct),
                        )
                    })
            });

            let click_act = item.clickable_action.clone();
            let ctx_act = item.context_actions.first().cloned();
            let src_click = overlay_source.clone();
            let src_right = overlay_source.clone();

            Some(
                div()
                    .id(SharedString::from(format!("preview-plugin-overlay-{idx}")))
                    .test_support()
                    .absolute()
                    .top(px(by as f32))
                    .left(px(bx as f32))
                    .w(px(bw as f32))
                    .h(px(bh as f32))
                    .border(px(1.5))
                    .border_color(accent)
                    .bg(accent.opacity(0.08))
                    .when(click_act.is_some(), |el| {
                        el.cursor_pointer().on_click(cx.listener(move |state, _, _, cx| {
                            if let Some((pid, sid)) = &src_click
                                && let Some(aid) = &click_act
                            {
                                let snap =
                                    crate::state::engine_ops::plugins::build_ui_context_snapshot(
                                        state, pid, sid,
                                    );
                                let pid_c = pid.clone();
                                let sid_c = sid.clone();
                                let aid_c = aid.clone();
                                let entity = cx.entity().clone();
                                crate::state::engine_ops::defer_entity_action(
                                    cx,
                                    entity,
                                    move |app, cx| {
                                        crate::state::engine_ops::plugins::dispatch_plugin_click_async(
                                            app,
                                            pid_c,
                                            sid_c,
                                            snap,
                                            photo_plugin::UiEvent::Click { id: aid_c },
                                            None,
                                            "叠加框点击事件失败",
                                            cx,
                                        );
                                    },
                                );
                            }
                        }))
                    })
                    .when_some(ctx_act, |el, first_ctx| {
                        el.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |state, _, _, cx| {
                                cx.stop_propagation();
                                if let Some((pid, sid)) = &src_right {
                                    let snap =
                                        crate::state::engine_ops::plugins::build_ui_context_snapshot(
                                            state, pid, sid,
                                        );
                                    let pid_c = pid.clone();
                                    let sid_c = sid.clone();
                                    let aid_c = first_ctx.id.clone();
                                    let label_c = first_ctx.label.clone();
                                    let entity = cx.entity().clone();
                                    crate::state::engine_ops::defer_entity_action(
                                        cx,
                                        entity,
                                        move |app, cx| {
                                            crate::state::engine_ops::plugins::dispatch_plugin_click_async(
                                                app,
                                                pid_c,
                                                sid_c,
                                                snap,
                                                photo_plugin::UiEvent::Click { id: aid_c },
                                                Some(format!("已触发标注动作：{label_c}")),
                                                "叠加框动作失败",
                                                cx,
                                            );
                                        },
                                    );
                                }
                            }),
                        )
                    })
                    .when_some(caption, |el, pill| el.child(pill))
                    .into_any_element(),
            )
        })
        .collect();

    this.children(items)
}

/// 渲染相机 AF 对焦点光学准星：中空中心避免遮挡鸟眼瞳孔 + 四角 L 形光学刻度角标。
fn render_af_reticle(
    this: gpui_kit::Div,
    pt: &photo_domain::FocusPoint,
    disp_w: f64,
    disp_h: f64,
    orig_dims: (u32, u32),
    active_crop: Option<CropParams>,
    color: Hsla,
) -> gpui_kit::Div {
    let (px_norm, py_norm) = if let Some(crop) = active_crop {
        project_point_orig_to_cropped(pt.x, pt.y, &crop, orig_dims.0, orig_dims.1)
    } else {
        (pt.x, pt.y)
    };
    if !(0.0..=1.0).contains(&px_norm) || !(0.0..=1.0).contains(&py_norm) {
        return this;
    }
    let fx = px_norm as f64 * disp_w;
    let fy = py_norm as f64 * disp_h;
    const BOX: f32 = 28.0;
    const HALF: f64 = 14.0;
    const CORNER: f32 = 6.0;
    const STROKE: f32 = 1.5;

    let mut reticle = div()
        .absolute()
        .top(px((fy - HALF) as f32))
        .left(px((fx - HALF) as f32))
        .w(px(BOX))
        .h(px(BOX));

    if pt.shape == FocusShape::Circle {
        reticle = reticle
            .rounded(px(BOX / 2.0))
            .border(px(STROKE))
            .border_color(color);
    } else {
        // 四角 L 形断角光学取景框
        reticle = reticle
            // 左上
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(CORNER))
                    .h(px(STROKE))
                    .bg(color),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(STROKE))
                    .h(px(CORNER))
                    .bg(color),
            )
            // 右上
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .right(px(0.))
                    .w(px(CORNER))
                    .h(px(STROKE))
                    .bg(color),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .right(px(0.))
                    .w(px(STROKE))
                    .h(px(CORNER))
                    .bg(color),
            )
            // 左下
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .w(px(CORNER))
                    .h(px(STROKE))
                    .bg(color),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .w(px(STROKE))
                    .h(px(CORNER))
                    .bg(color),
            )
            // 右下
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .right(px(0.))
                    .w(px(CORNER))
                    .h(px(STROKE))
                    .bg(color),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .right(px(0.))
                    .w(px(STROKE))
                    .h(px(CORNER))
                    .bg(color),
            );
    }

    // 中空十字刻度臂（左右/上下各 5px，中心留 6px 净空不压鸟眼高光点）
    reticle = reticle
        .child(
            div()
                .absolute()
                .top(px(13.25))
                .left(px(5.))
                .w(px(5.))
                .h(px(STROKE))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .top(px(13.25))
                .right(px(5.))
                .w(px(5.))
                .h(px(STROKE))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .top(px(5.))
                .left(px(13.25))
                .w(px(STROKE))
                .h(px(5.))
                .bg(color),
        )
        .child(
            div()
                .absolute()
                .bottom(px(5.))
                .left(px(13.25))
                .w(px(STROKE))
                .h(px(5.))
                .bg(color),
        );

    this.child(reticle)
}

/// 渲染 1:1 审焦导航缩略图（136×96px，右下角内嵌，复用已解码预览母版零额外解码，支持点击/拖拽平移）。
#[allow(clippy::too_many_arguments)]
fn render_minimap(
    geom: crate::model::preview_math::MinimapGeometry,
    disp: (f64, f64),
    container: (f64, f64),
    zoom_pct: i32,
    master: Option<Arc<gpui_kit::Image>>,
    thumb_path: Option<PathBuf>,
    thumb_cache: Option<&gpui_kit::Entity<crate::image::LruImageCache>>,
    well_bg: Hsla,
    accent: Hsla,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let theme = cx.theme();
    let border = theme.border;
    let popover_bg = theme.popover.opacity(0.92);
    let fg = theme.foreground;
    let mono = theme.mono_font_family.clone();

    let (tx, ty, tw, th) = geom.thumb_rect;
    let (vx, vy, vw, vh) = geom.viewport_rect;
    // 窄视口时上移避让底部居中 HUD
    let bottom_offset = if container.0 < 740.0 { 56.0 } else { 12.0 };

    let img_source: Option<ImageSource> = if let Some(m) = master {
        Some(m.into())
    } else {
        thumb_path.map(Into::into)
    };
    let is_thumb = img_source
        .as_ref()
        .is_some_and(|s| matches!(s, ImageSource::Resource(_)));

    let apply_pan = move |state: &mut AppState, pos: gpui_kit::Point<gpui_kit::Pixels>| {
        let Some((ox, oy)) = MINIMAP_INNER_ORIGIN.get() else {
            return false;
        };
        let local = (f32::from(pos.x) as f64 - ox, f32::from(pos.y) as f64 - oy);
        state.preview_pan = minimap_click_to_pan(local, &geom, disp, container);
        true
    };

    div()
        .id("preview-minimap")
        .test_support()
        .absolute()
        .right(px(12.))
        .bottom(px(bottom_offset))
        .w(px(MINIMAP_W as f32))
        .h(px(MINIMAP_H as f32))
        .p(px(MINIMAP_PAD as f32))
        .rounded(px(4.))
        .bg(well_bg)
        .border(BORDER_WIDTH)
        .border_color(border)
        .shadow(crate::theme::floating_toolbar_shadow(cx))
        .cursor(CursorStyle::PointingHand)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                move |state, event: &gpui_kit::MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    MINIMAP_DRAGGING.set(true);
                    if apply_pan(state, event.position) {
                        cx.notify();
                    }
                },
            ),
        )
        .on_mouse_move(cx.listener(
            move |state, event: &gpui_kit::MouseMoveEvent, _window, cx| {
                if MINIMAP_DRAGGING.get() {
                    cx.stop_propagation();
                    if apply_pan(state, event.position) {
                        cx.notify();
                    }
                }
            },
        ))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|_state, _event, _window, cx| {
                if MINIMAP_DRAGGING.take() {
                    cx.stop_propagation();
                }
            }),
        )
        .child(
            div()
                .relative()
                .w_full()
                .h_full()
                .overflow_hidden()
                .on_prepaint(|bounds, _window, _cx| {
                    MINIMAP_INNER_ORIGIN.set(Some((
                        f32::from(bounds.origin.x) as f64,
                        f32::from(bounds.origin.y) as f64,
                    )));
                })
                .children(img_source.map(|src| {
                    div()
                        .absolute()
                        .left(px(tx as f32))
                        .top(px(ty as f32))
                        .w(px(tw as f32))
                        .h(px(th as f32))
                        .child(
                            img(src)
                                .when_some(is_thumb.then_some(thumb_cache).flatten(), |el, c| {
                                    el.image_cache(c)
                                })
                                .w(px(tw as f32))
                                .h(px(th as f32)),
                        )
                }))
                // 实时可视视口框
                .child(
                    div()
                        .absolute()
                        .left(px(vx as f32))
                        .top(px(vy as f32))
                        .w(px(vw as f32))
                        .h(px(vh as f32))
                        .border(px(1.5))
                        .border_color(accent)
                        .bg(accent.opacity(0.14)),
                )
                // 右下角当前倍率微标（12px 等宽）
                .child(
                    div()
                        .absolute()
                        .right(px(2.))
                        .bottom(px(2.))
                        .px_1()
                        .rounded(px(2.))
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .font_family(mono)
                        .text_xs()
                        .text_color(fg)
                        .child(format!("{zoom_pct}%")),
                ),
        )
        .into_any_element()
}

/// 精简底部暗房悬浮 HUD（强制 `<= 580px`，0.5px 发丝边框、零模糊、零中点）。
fn render_bottom_hud(
    state: &AppState,
    is_fit: bool,
    zoom_pct: i32,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let lights_active = state.lights_out.is_active();
    let dark = is_dark(cx) || lights_active;
    let theme = cx.theme();
    let (border, popover, fg, muted, hover_bg): (Hsla, Hsla, Hsla, Hsla, Hsla) = if lights_active {
        // 关灯态统一采用暗房悬浮色板，避免浅色主题下在黑底画布上出现白灰鬼影条或悬停刺眼白框
        (
            gpui_kit::rgba(0xffff_ff28).into(),
            gpui_kit::rgba(0x1416_15eb).into(),
            gpui_kit::rgba(0xeded_efff).into(),
            gpui_kit::rgba(0xa0a2_a8ff).into(),
            gpui_kit::rgba(0xffff_ff1a).into(),
        )
    } else {
        (
            theme.border,
            theme.popover.opacity(0.94),
            theme.foreground,
            theme.muted_foreground,
            theme.secondary_hover,
        )
    };
    let primary = if lights_active && theme.primary.l < 0.45 {
        Hsla {
            l: 0.68,
            ..theme.primary
        }
    } else {
        theme.primary
    };
    let radius = theme.radius;
    let radius_lg = theme.radius_lg;
    let mono = theme.mono_font_family.clone();
    let primary_fg = theme.primary_foreground;

    let sep = || {
        div()
            .flex_shrink_0()
            .w(BORDER_WIDTH)
            .h(px(14.))
            .mx(px(2.))
            .bg(border)
    };

    // 条件堆叠成员切换组（仅当当前照片属于多成员 StackGroup 时显示）
    let stack_switcher = render_inline_stack_switcher(state, cx);

    let zoom_label = if is_fit {
        "适应".to_string()
    } else {
        format!("{zoom_pct}%")
    };
    // 导出（LR 式：预览/裁切确认后直接导出，不用退回图库找筛选栏按钮）
    let can_export = !state.items.is_empty() && !state.is_exporting;

    div()
        .absolute()
        .bottom(px(94.))
        .w_full()
        .flex()
        .justify_center()
        .child(lights_out_floating(
            "lights-out-hud-preview",
            h_flex()
                .id("preview-bottom-hud")
                .test_support()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(radius_lg)
                .bg(popover)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(crate::theme::floating_toolbar_shadow(cx))
                .text_xs()
                // ── 1. 缩放与主体组（直用 HUD 自适配 fg/hover_bg，浅色主题关灯暗房浮条同样高对比）──
                .child(hud_ghost_icon(
                    "zoom-out",
                    IconName::Minus,
                    "缩小 (-)",
                    fg,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ZoomOut), cx),
                ))
                .child(
                    div()
                        .id("zoom-pct-toggle")
                        .min_w(px(42.))
                        .h(px(22.))
                        .px_1()
                        .rounded(radius)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .font_family(mono)
                        .font_semibold()
                        .text_xs()
                        .text_color(fg)
                        .tooltip(|window, cx| {
                            Tooltip::new("点击切换 适应窗口 / 1:1 原图").build(window, cx)
                        })
                        .on_click(cx.listener(|state, _, _, cx| {
                            if (state.preview_zoom - 1.0).abs() < 1e-4 {
                                state.preview_zoom = 0.0;
                            } else {
                                state.preview_zoom = 1.0;
                                state.cancel_preview_full_load();
                            }
                            state.preview_pan = (0.0, 0.0);
                            cx.notify();
                        }))
                        .child(zoom_label),
                )
                .child(hud_ghost_icon(
                    "zoom-in",
                    IconName::Plus,
                    "放大 (=)",
                    fg,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ZoomIn), cx),
                ))
                .child(
                    div()
                        .id("zoom-fit")
                        .h(px(22.))
                        .px_1p5()
                        .rounded(radius)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .text_xs()
                        .text_color(fg)
                        .tooltip(move |window, cx| {
                            Tooltip::new(if is_fit {
                                "切换 1:1 原图"
                            } else {
                                "适应窗口"
                            })
                            .build(window, cx)
                        })
                        .on_click(cx.listener(move |state, _, _, cx| {
                            state.preview_zoom = if is_fit { 0.0 } else { 1.0 };
                            if !is_fit {
                                state.cancel_preview_full_load();
                            }
                            state.preview_pan = (0.0, 0.0);
                            cx.notify();
                        }))
                        .child(if is_fit { "1:1" } else { "适应" }),
                )
                .child(
                    div()
                        .id("center-subject")
                        .h(px(22.))
                        .px_1p5()
                        .rounded(radius)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .text_xs()
                        .text_color(fg)
                        .tooltip(|window, cx| {
                            Tooltip::new("把识别出的主体框放大到视口 70% 并居中 (Z)")
                                .build(window, cx)
                        })
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(CenterSubject), cx);
                        })
                        .child("主体"),
                )
                // ── 2. 条件堆叠成员切换组（仅多成员堆叠组可见）──
                .when_some(stack_switcher, |hud, switcher| {
                    hud.child(sep()).child(switcher)
                })
                .child(sep())
                // ── 3. 光学叠加图标组（检测框/框选由识别工作台插件通过 PreviewBottomHud 注入）──
                .child(hud_toggle_icon(
                    "toggle-focus",
                    IconName::Crosshair,
                    "对焦点 (F)",
                    state.show_focus,
                    dark,
                    primary,
                    muted,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ToggleFocus), cx),
                ))
                .child(hud_toggle_icon(
                    "toggle-clipping",
                    IconName::Contrast,
                    "溢出警告 (O)",
                    state.show_clipping,
                    dark,
                    primary,
                    muted,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ToggleClipping), cx),
                ))
                .child(hud_toggle_icon(
                    "toggle-focus-peaking",
                    IconName::Eye,
                    match state.preview_peaking.mode {
                        FocusPeakingMode::Off => "对焦峰值：关闭，点击切换细节/边缘 (Shift+P)",
                        FocusPeakingMode::Details => "对焦峰值：细节，点击切换边缘/关闭 (Shift+P)",
                        FocusPeakingMode::Edge => "对焦峰值：边缘，点击关闭 (Shift+P)",
                    },
                    state.preview_peaking.mode.is_active(),
                    dark,
                    primary,
                    muted,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(CycleFocusPeaking), cx),
                ))
                .child(hud_toggle_icon(
                    "toggle-shadow-boost",
                    IconName::Sun,
                    "暗部提亮（仅预览，不修改调整参数）(Shift+S)",
                    state.preview_shadow_boost,
                    dark,
                    primary,
                    muted,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ToggleShadowBoost), cx),
                ))
                .child(hud_toggle_icon(
                    "toggle-crop",
                    IconName::Crop,
                    "裁切与拉直 (R)",
                    state.crop_mode,
                    dark,
                    primary,
                    muted,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ToggleCropOverlay), cx),
                ))
                .child(sep())
                // ── 4. 对比 / 插件扩展（校核、找相似等）/ 返回图库 ──
                .child(hud_toggle_pill(
                    "toggle-compare",
                    IconName::Columns2,
                    "对比",
                    "双图并排对比 (C)",
                    state.compare_mode,
                    dark,
                    primary,
                    fg,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ToggleCompare), cx),
                ))
                .children(render_preview_hud_plugin_actions(
                    state, dark, primary, fg, muted, hover_bg, radius, cx,
                ))
                .child(hud_toggle_pill(
                    "back-grid",
                    IconName::LayoutGrid,
                    "图库",
                    "返回图库 (G)",
                    false,
                    dark,
                    primary,
                    fg,
                    hover_bg,
                    radius,
                    |_, window, cx| window.dispatch_action(Box::new(ToggleView), cx),
                ))
                // ── 5. 主操作：导出（与裁切 HUD 的「完成」同样落在最右端、实心强调色）──
                .child(
                    div()
                        .id("hud-export")
                        .test_support()
                        .h(px(22.))
                        .px_2()
                        .rounded(radius)
                        .flex()
                        .items_center()
                        .gap_1()
                        .bg(if can_export {
                            primary
                        } else {
                            primary.opacity(0.35)
                        })
                        .text_xs()
                        .font_semibold()
                        .text_color(primary_fg)
                        .when(can_export, |el| el.cursor_pointer())
                        .tooltip(|window, cx| {
                            Tooltip::new("导出照片到目标目录 (Ctrl+E)").build(window, cx)
                        })
                        .on_click(cx.listener(|state, _, window, cx| {
                            if state.items.is_empty() || state.is_exporting {
                                return;
                            }
                            window.dispatch_action(Box::new(Export), cx);
                        }))
                        .child(
                            Icon::new(IconName::ExternalLink)
                                .size(px(12.))
                                .text_color(primary_fg),
                        )
                        .child("导出"),
                ),
            state.lights_out,
        ))
        .into_any_element()
}

/// 预览底部 HUD 插件扩展动作（`PreviewBottomHud`）：最多直出 4 项，超限折入 `⋯`。
#[allow(clippy::too_many_arguments)]
fn render_preview_hud_plugin_actions(
    state: &AppState,
    dark: bool,
    primary: Hsla,
    fg: Hsla,
    muted: Hsla,
    hover_bg: Hsla,
    radius: gpui_kit::Pixels,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let caps = state.plugin_manager.capabilities();
    let visible: Vec<&photo_plugin::BoundAction> = caps
        .actions_for(photo_plugin::ActionGroupId::PreviewBottomHud)
        .into_iter()
        .filter(|a| state.evaluate_visible_when(a.decl.visible_when.as_deref(), true))
        .filter(|a| {
            crate::views::plugin_ui::resolved_action_presentation(state, a, cx)
                .is_none_or(|p| p.visible != Some(false))
        })
        .collect();
    if visible.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<AnyElement> = Vec::with_capacity(visible.len().min(4) + 1);
    for act in visible.iter().take(4) {
        let pres = crate::views::plugin_ui::resolved_action_presentation(state, act, cx);
        let label = pres
            .as_ref()
            .and_then(|p| p.label.clone())
            .unwrap_or_else(|| act.decl.label.clone());
        let disabled_reason = state
            .evaluate_action_when_reason(act.decl.effective_enable_when(), true)
            .map(str::to_string)
            .or_else(|| {
                pres.as_ref().filter(|p| p.enabled == Some(false)).map(|p| {
                    p.disabled_reason
                        .clone()
                        .unwrap_or_else(|| "当前不可用".to_string())
                })
            });
        let active = pres.as_ref().is_some_and(|p| p.checked == Some(true))
            || act.decl.popover_slot.as_deref().is_some_and(|ps| {
                state.active_plugin_popover.as_ref().is_some_and(|p| {
                    p.plugin_id == act.plugin_id
                        && p.slot_id == ps
                        && p.placement == crate::state::PluginPopoverPlacement::PreviewHud
                })
            });
        let tip = disabled_reason
            .clone()
            .or_else(|| pres.as_ref().and_then(|p| p.tooltip.clone()))
            .unwrap_or_else(|| label.clone());
        let icon = crate::views::plugin_ui::map_plugin_icon(act.decl.icon.as_deref());
        let pill_id = SharedString::from(format!(
            "hud-plugin-action-{}-{}",
            act.plugin_id, act.decl.id
        ));
        let anchor_id = pill_id.to_string();
        let bound = (*act).clone();
        let disabled = disabled_reason.is_some();

        out.push(
            div()
                .id(pill_id)
                .test_support()
                .h(px(22.))
                .px_1p5()
                .rounded(radius)
                .flex()
                .items_center()
                .gap_1()
                .when(active && !disabled, |el| {
                    el.bg(primary.opacity(if dark { 0.24 } else { 0.14 }))
                        .border(BORDER_WIDTH)
                        .border_color(primary.opacity(0.6))
                })
                .when(!active && !disabled, |el| el.hover(move |s| s.bg(hover_bg)))
                .when(disabled, |el| el.opacity(0.45))
                .when(!disabled, |el| el.cursor_pointer())
                .text_xs()
                .text_color(if active && !disabled {
                    primary
                } else if disabled {
                    muted
                } else {
                    fg
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when(!disabled, |el| {
                    el.on_click(cx.listener(move |state, _, _, cx| {
                        crate::views::plugin_ui::dispatch_bound_action(
                            state,
                            &bound,
                            &anchor_id,
                            crate::state::PluginPopoverPlacement::PreviewHud,
                            cx,
                        );
                    }))
                })
                .child(
                    Icon::new(icon)
                        .size(px(12.))
                        .text_color(if active && !disabled {
                            primary
                        } else if disabled {
                            muted
                        } else {
                            fg
                        }),
                )
                .when(!label.trim().is_empty(), |el| el.child(label))
                .into_any_element(),
        );
    }

    if visible.len() > 4 {
        let ovf_open =
            state.plugin_overflow_popover == Some(crate::state::PluginOverflowGroup::PreviewHud);
        out.push(
            div()
                .id("hud-plugin-overflow")
                .test_support()
                .w(px(22.))
                .h(px(22.))
                .rounded(radius)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(ovf_open, |el| {
                    el.bg(primary.opacity(if dark { 0.24 } else { 0.14 }))
                        .border(BORDER_WIDTH)
                        .border_color(primary.opacity(0.6))
                })
                .when(!ovf_open, |el| el.hover(move |s| s.bg(hover_bg)))
                .tooltip(|window, cx| Tooltip::new("更多预览扩展动作").build(window, cx))
                .on_click(cx.listener(|state, _, _, cx| {
                    let next = !matches!(
                        state.plugin_overflow_popover,
                        Some(crate::state::PluginOverflowGroup::PreviewHud)
                    );
                    state.close_shell_popovers();
                    if next {
                        state.plugin_overflow_popover =
                            Some(crate::state::PluginOverflowGroup::PreviewHud);
                    }
                    cx.notify();
                }))
                .child(Icon::new(IconName::Ellipsis).size(px(13.)).text_color(fg))
                .into_any_element(),
        );
    }

    out
}

/// HUD 紧凑无框图标动作按钮（22×22px，显式使用传入前景/悬停底，兼容浅色主题关灯暗房浮条）。
fn hud_ghost_icon(
    id: &'static str,
    icon: IconName,
    tip: &'static str,
    fg: Hsla,
    hover_bg: Hsla,
    radius: gpui_kit::Pixels,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(22.))
        .h(px(22.))
        .rounded(radius)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(Icon::new(icon).size(px(13.)).text_color(fg))
        .on_click(on_click)
}

/// HUD 图标开关按钮（24×24px，激活态使用强调色底 + 0.5px 强调描边 + 强调前景）。
#[allow(clippy::too_many_arguments)]
fn hud_toggle_icon(
    id: &'static str,
    icon: IconName,
    tip: &'static str,
    active: bool,
    dark: bool,
    primary: Hsla,
    muted: Hsla,
    hover_bg: Hsla,
    radius: gpui_kit::Pixels,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let bg = if active {
        primary.opacity(if dark { 0.22 } else { 0.14 })
    } else {
        gpui_kit::hsla(0., 0., 0., 0.)
    };
    let hover = if active {
        primary.opacity(if dark { 0.30 } else { 0.22 })
    } else {
        hover_bg
    };
    let border = if active {
        primary.opacity(0.85)
    } else {
        gpui_kit::hsla(0., 0., 0., 0.)
    };
    let fg = if active { primary } else { muted };

    div()
        .id(id)
        .test_support()
        .w(px(24.))
        .h(px(22.))
        .rounded(radius)
        .bg(bg)
        .border(BORDER_WIDTH)
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(on_click)
        .child(Icon::new(icon).size(px(13.)).text_color(fg))
        .into_any_element()
}

/// HUD 图标+短文字开关按钮（校核 / 对比 / 图库）。
#[allow(clippy::too_many_arguments)]
fn hud_toggle_pill(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    tip: &'static str,
    active: bool,
    dark: bool,
    primary: Hsla,
    fg_default: Hsla,
    hover_bg: Hsla,
    radius: gpui_kit::Pixels,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let bg = if active {
        primary.opacity(if dark { 0.22 } else { 0.14 })
    } else {
        gpui_kit::hsla(0., 0., 0., 0.)
    };
    let hover = if active {
        primary.opacity(if dark { 0.30 } else { 0.22 })
    } else {
        hover_bg
    };
    let border = if active {
        primary.opacity(0.85)
    } else {
        gpui_kit::hsla(0., 0., 0., 0.)
    };
    let fg = if active { primary } else { fg_default };

    h_flex()
        .id(id)
        .test_support()
        .h(px(22.))
        .px_1p5()
        .gap_1()
        .rounded(radius)
        .bg(bg)
        .border(BORDER_WIDTH)
        .border_color(border)
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(on_click)
        .child(Icon::new(icon).size(px(12.)).text_color(fg))
        .child(
            div()
                .text_xs()
                .when(active, |el| el.font_semibold())
                .text_color(fg)
                .child(label),
        )
        .into_any_element()
}

/// 底部 HUD 内联堆叠成员切换器（仅当前照片在多成员堆叠组内时显现，严控总宽）。
fn render_inline_stack_switcher(
    state: &AppState,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    if state.app_config.stack_mode == StackMode::None {
        return None;
    }
    let active_idx = state.primary_selected_index()?;
    let group_pos = state
        .stack_groups
        .iter()
        .position(|g| g.members.len() > 1 && g.members.contains(&active_idx))?;
    let group = &state.stack_groups[group_pos];
    let members = group.members.clone();

    let dark = is_dark(cx);
    let theme = cx.theme();
    let primary = theme.primary;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let hover_bg = theme.secondary_hover;
    let border = theme.border;
    let tab_bar = theme.tab_bar;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    if members.len() <= 3 {
        // 成员扩展名互异时展示短格式标（JPG / ARW），否则展示序数（1 / 2 / 3）
        let exts: Vec<String> = members
            .iter()
            .map(|&idx| {
                state
                    .items
                    .get(idx)
                    .and_then(|m| {
                        std::path::Path::new(&m.primary_path)
                            .extension()
                            .and_then(|e| e.to_str())
                    })
                    .map(|e| e.to_ascii_uppercase())
                    .unwrap_or_default()
            })
            .collect();
        let distinct_exts = {
            let mut uniq: std::collections::HashSet<&str> = std::collections::HashSet::new();
            exts.iter()
                .all(|e| !e.is_empty() && uniq.insert(e.as_str()))
        };

        let pills: Vec<AnyElement> = members
            .iter()
            .enumerate()
            .map(|(i, &member_idx)| {
                let is_cur = member_idx == active_idx;
                let label = if distinct_exts {
                    exts[i].clone()
                } else {
                    format!("{}", i + 1)
                };
                let bg = if is_cur {
                    primary.opacity(if dark { 0.24 } else { 0.16 })
                } else {
                    gpui_kit::hsla(0., 0., 0., 0.)
                };
                let bd = if is_cur {
                    primary.opacity(0.85)
                } else {
                    gpui_kit::hsla(0., 0., 0., 0.)
                };
                let txt = if is_cur { primary } else { muted };
                let mono_pill = mono.clone();
                div()
                    .id(SharedString::from(format!("preview-stack-member-{i}")))
                    .h(px(20.))
                    .px_1p5()
                    .rounded(px(3.))
                    .bg(bg)
                    .border(BORDER_WIDTH)
                    .border_color(bd)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .font_family(mono_pill)
                    .text_xs()
                    .when(is_cur, |el| el.font_semibold())
                    .text_color(txt)
                    .tooltip(|window, cx| Tooltip::new("切换堆叠内成员 (Q / E)").build(window, cx))
                    .on_click(cx.listener(move |state, _, _, cx| {
                        if let Some(g) = state.stack_groups.get_mut(group_pos)
                            && g.members.contains(&member_idx)
                        {
                            g.active = member_idx;
                        }
                        state.select_single(member_idx);
                        cx.notify();
                    }))
                    .child(label)
                    .into_any_element()
            })
            .collect();

        Some(
            h_flex()
                .items_center()
                .gap(px(2.))
                .p(px(1.))
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .children(pills)
                .into_any_element(),
        )
    } else {
        let cur_pos = members.iter().position(|&m| m == active_idx).unwrap_or(0) + 1;
        let total = members.len();
        Some(
            h_flex()
                .items_center()
                .gap(px(2.))
                .p(px(1.))
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .child(
                    div()
                        .id("preview-stack-prev")
                        .w(px(18.))
                        .h(px(20.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(|window, cx| Tooltip::new("堆叠上一张 (Q)").build(window, cx))
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.navigate_intra_stack(-1);
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::ChevronLeft)
                                .size(px(12.))
                                .text_color(fg),
                        ),
                )
                .child(
                    div()
                        .px_1()
                        .font_family(mono)
                        .text_xs()
                        .text_color(fg)
                        .child(format!("{cur_pos}/{total}")),
                )
                .child(
                    div()
                        .id("preview-stack-next")
                        .w(px(18.))
                        .h(px(20.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(|window, cx| Tooltip::new("堆叠下一张 (E)").build(window, cx))
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.navigate_intra_stack(1);
                            cx.notify();
                        }))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(12.))
                                .text_color(fg),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// 解析双图对比的右窗格目标照片：优先既有 `compare_secondary_path`（必须为图片），
/// 次选多选第二张 / 同堆叠下一张 / 可见序列邻张图片（自动跳过视频与录音）。
fn resolve_compare_secondary(
    state: &mut AppState,
    primary_path: &str,
) -> Option<(usize, CaptureMeta)> {
    if let Some(existing_path) = state.compare_secondary_path.as_deref()
        && existing_path != primary_path
        && let Some((idx, meta)) = state
            .items
            .iter()
            .enumerate()
            .find(|(_, m)| m.primary_path == existing_path && m.is_image())
    {
        return Some((idx, meta.clone()));
    }

    let primary_idx = state.primary_selected_index()?;
    let Some(idx) = state.pick_compare_secondary_index(primary_idx) else {
        if state.compare_secondary_path.is_some() {
            state.cancel_compare_secondary_load();
            state.compare_secondary_path = None;
            state.compare_secondary_image = None;
        }
        return None;
    };
    let meta = state.items.get(idx)?.clone();
    if state.compare_secondary_path.as_deref() != Some(meta.primary_path.as_str()) {
        state.cancel_compare_secondary_load();
        state.compare_secondary_path = Some(meta.primary_path.clone());
    }
    Some((idx, meta))
}

/// 后台加载双图对比右窗格的 2560 预览母版（同 `Arc<gpui_kit::Image>`，复用 `ImageManager` 缓存）。
fn ensure_compare_secondary_loaded(
    state: &mut AppState,
    sec_meta: &CaptureMeta,
    cx: &mut Context<AppState>,
) -> Option<Arc<gpui_kit::Image>> {
    if sec_meta.is_non_image() {
        return None;
    }
    if let Some((p, img)) = &state.compare_secondary_image
        && p == &sec_meta.primary_path
    {
        return Some(img.clone());
    }

    let already_in_flight =
        state.compare_secondary_request.as_deref() == Some(sec_meta.primary_path.as_str());
    if !already_in_flight
        && let Some(src) = source_file_of(sec_meta).filter(|s| !s.format.is_other())
    {
        let path = sec_meta.primary_path.clone();
        let sec_params = if state.adjust_path.as_deref() == Some(path.as_str()) {
            state.adjust
        } else {
            crate::state::engine_ops::load_adjustments(state, &path)
        };
        let cancel = state.begin_compare_secondary_load(path.clone());
        let bg_cancel = cancel.clone();
        let manager = state.image_manager.clone();
        let entity = cx.entity().clone();
        cx.spawn(async move |_weak, async_cx: &mut gpui_kit::AsyncApp| {
            let result = async_cx
                .background_executor()
                .spawn(async move {
                    if sec_params.is_neutral() {
                        manager.load_master_image(&src, Some(bg_cancel))
                    } else {
                        manager
                            .build_preview_frame(&src, &sec_params, false, Some(bg_cancel))
                            .map(|frame| frame.image)
                    }
                })
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = async_cx.update(|cx| {
                let _ = entity.update(cx, |state, cx| {
                    if cancel.load(Ordering::Relaxed)
                        || !Arc::ptr_eq(&state.compare_secondary_cancel, &cancel)
                    {
                        return;
                    }
                    match result {
                        Ok(image) => {
                            if state.compare_secondary_path.as_deref() == Some(path.as_str()) {
                                state.compare_secondary_image = Some((path.clone(), image));
                            }
                        }
                        Err(e) if crate::image::is_cancelled_err(&e) => return,
                        Err(e) => tracing::warn!("双图对比副图母版加载失败 {path}: {e}"),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    None
}

/// 2 图同步并排对比模式渲染（`state.compare_mode == true`）。
fn render_compare_preview(
    state: &mut AppState,
    primary_meta: &CaptureMeta,
    container_w: f64,
    container_h: f64,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let lights_out = state.lights_out;
    let dark_theme = is_dark(cx);
    let canvas = viewing_canvas_style_for(state.app_config.viewing_background, lights_out, cx);
    let theme = cx.theme();
    let border = theme.border;
    let compare_divider = match lights_out {
        crate::theme::LightsOutMode::Off => border,
        crate::theme::LightsOutMode::Dim => gpui_kit::rgba(0xffff_ff1c).into(),
        crate::theme::LightsOutMode::Blackout => gpui_kit::rgba(0xffff_ff10).into(),
    };
    let sidebar_bg = theme.sidebar;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let mono = theme.mono_font_family.clone();

    let Some((secondary_idx, sec_meta)) =
        resolve_compare_secondary(state, &primary_meta.primary_path)
    else {
        return v_flex()
            .w_full()
            .h_full()
            .bg(canvas.bg)
            .relative()
            .overflow_hidden()
            .child(
                v_flex()
                    .id("photo-preview-viewport")
                    .test_support()
                    .w_full()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(canvas.ink_muted)
                            .child("当前范围不足 2 张照片，无法进行双图并排对比"),
                    )
                    .child(
                        Button::new("compare-empty-exit")
                            .secondary()
                            .xsmall()
                            .label("退出对比 (C)")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ToggleCompare), cx);
                            }),
                    ),
            )
            .child(lights_out_chrome(
                "lights-out-scrim-filmstrip",
                render_filmstrip(state, window, cx),
                lights_out,
                false,
                dark_theme,
            ))
            .into_any_element();
    };

    // 装载主图调整参数：若主图已调整/裁切则复用烘焙母版，避免被原始母版盖回
    state.ensure_adjustments_loaded(&primary_meta.primary_path, window, cx);
    let primary_adjust_active = state.adjust_path.as_deref()
        == Some(primary_meta.primary_path.as_str())
        && !state.adjust.is_neutral();
    let primary_crop = (!state.adjust.crop.is_identity()).then_some(state.adjust.crop);

    // 确保主图母版已触发加载
    let has_primary_master = state
        .preview_image
        .as_ref()
        .is_some_and(|(p, _)| p == &primary_meta.primary_path);
    if !has_primary_master
        && !primary_adjust_active
        && state.preview_request.as_deref() != Some(primary_meta.primary_path.as_str())
        && let Some(src) = source_file_of(primary_meta)
    {
        let cancel = state.begin_preview_load(primary_meta.primary_path.clone());
        load_preview_image(
            cx.entity().clone(),
            state.image_manager.clone(),
            primary_meta.primary_path.clone(),
            src,
            false,
            cancel,
            cx,
        );
    }
    let primary_master = state
        .preview_image
        .as_ref()
        .filter(|(p, _)| p == &primary_meta.primary_path)
        .map(|(_, img)| img.clone());
    let primary_thumb = if primary_meta.has_crop && primary_meta.crop_hash != 0 {
        state
            .cropped_thumbs
            .get(&primary_meta.primary_path)
            .filter(|(h, _, _)| *h == primary_meta.crop_hash)
            .map(|(_, p, _)| p.clone())
            .or_else(|| state.image_manager.ready_thumb_for_meta(primary_meta))
    } else {
        state.image_manager.ready_thumb_for_meta(primary_meta)
    };

    let secondary_master = ensure_compare_secondary_loaded(state, &sec_meta, cx);
    let secondary_thumb = if sec_meta.has_crop && sec_meta.crop_hash != 0 {
        state
            .cropped_thumbs
            .get(&sec_meta.primary_path)
            .filter(|(h, _, _)| *h == sec_meta.crop_hash)
            .map(|(_, p, _)| p.clone())
            .or_else(|| state.image_manager.ready_thumb_for_meta(&sec_meta))
    } else {
        state.image_manager.ready_thumb_for_meta(&sec_meta)
    };
    let sec_crop = {
        let p = crate::state::engine_ops::load_adjustments(state, &sec_meta.primary_path);
        (!p.crop.is_identity()).then_some(p.crop)
    };

    let (pane_w, pane_h) = COMPARE_PANE_SIZE.get().unwrap_or((
        ((container_w - 1.0) / 2.0).max(200.0),
        (container_h - 64.0).max(160.0),
    ));

    let (p_ow, p_oh) = (
        primary_meta.image_width.unwrap_or(4000).max(1),
        primary_meta.image_height.unwrap_or(3000).max(1),
    );
    let primary_nat = if let Some(c) = primary_crop {
        let (cw, ch) = c.output_dimensions(p_ow, p_oh);
        (cw as f64, ch as f64)
    } else {
        (p_ow as f64, p_oh as f64)
    };
    let primary_fit = crate::model::preview_fit((pane_w, pane_h), primary_nat);
    let primary_scale = if state.preview_zoom == 0.0 {
        1.0
    } else if (state.preview_zoom - 1.0).abs() < 1e-4 {
        primary_fit
    } else {
        primary_fit * state.preview_zoom
    };
    let zoom_pct = if state.preview_zoom == 0.0 {
        100
    } else {
        (primary_scale * 100.0).round() as i32
    };

    let swap_primary_path = primary_meta.primary_path.clone();

    let top_bar = h_flex()
        .id("preview-bottom-hud")
        .test_support()
        .w_full()
        .h(px(32.))
        .flex_shrink_0()
        .px_3()
        .items_center()
        .justify_between()
        .gap_2()
        .bg(sidebar_bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        .text_xs()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(div().font_semibold().text_color(fg).child("双图对比"))
                .child(div().text_color(muted).child("同步缩放平移")),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new("compare-zoom-out")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Minus)
                        .tooltip("缩小 (-)")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ZoomOut), cx);
                        }),
                )
                .child(
                    div()
                        .min_w(px(42.))
                        .text_center()
                        .font_family(mono)
                        .font_semibold()
                        .text_color(fg)
                        .child(format!("{zoom_pct}%")),
                )
                .child(
                    Button::new("compare-zoom-in")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .tooltip("放大 (=)")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ZoomIn), cx);
                        }),
                )
                .child(
                    Button::new("compare-zoom-fit")
                        .ghost()
                        .xsmall()
                        .label("适应")
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.preview_zoom = 1.0;
                            state.cancel_preview_full_load();
                            state.preview_pan = (0.0, 0.0);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("compare-zoom-1-1")
                        .ghost()
                        .xsmall()
                        .label("1:1")
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.preview_zoom = 0.0;
                            state.preview_pan = (0.0, 0.0);
                            cx.notify();
                        })),
                )
                .child(div().w(BORDER_WIDTH).h(px(14.)).mx(px(2.)).bg(border))
                .child(
                    Button::new("compare-swap")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ArrowLeftRight)
                        .label("交换")
                        .tooltip("交换左右两张照片")
                        .on_click(cx.listener(move |state, _, _, cx| {
                            state.cancel_compare_secondary_load();
                            state.compare_secondary_path = Some(swap_primary_path.clone());
                            state.compare_secondary_image = None;
                            state.select_single(secondary_idx);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("compare-exit")
                        .secondary()
                        .xsmall()
                        .icon(IconName::X)
                        .label("退出对比 (C)")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleCompare), cx);
                        }),
                ),
        );

    let left_pane = render_compare_pane(
        "preview-compare-left",
        "主图",
        true,
        primary_meta,
        &sec_meta.primary_path,
        primary_crop,
        primary_master,
        primary_thumb,
        state.thumb_image_cache.as_ref(),
        (pane_w, pane_h),
        state.preview_zoom,
        state.preview_pan,
        canvas,
        lights_out,
        dark_theme,
        cx,
    );
    let right_pane = render_compare_pane(
        "preview-compare-right",
        "对比",
        false,
        &sec_meta,
        &primary_meta.primary_path,
        sec_crop,
        secondary_master,
        secondary_thumb,
        state.thumb_image_cache.as_ref(),
        (pane_w, pane_h),
        state.preview_zoom,
        state.preview_pan,
        canvas,
        lights_out,
        dark_theme,
        cx,
    );

    v_flex()
        .w_full()
        .h_full()
        .bg(canvas.bg)
        .overflow_hidden()
        .child(lights_out_chrome(
            "lights-out-scrim-compare-top",
            top_bar,
            lights_out,
            false,
            dark_theme,
        ))
        .child(
            h_flex()
                .id("photo-preview-viewport")
                .test_support()
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(left_pane)
                .child(
                    div()
                        .w(BORDER_WIDTH)
                        .h_full()
                        .flex_shrink_0()
                        .bg(compare_divider),
                )
                .child(right_pane),
        )
        .child(lights_out_chrome(
            "lights-out-scrim-filmstrip",
            render_filmstrip(state, window, cx),
            lights_out,
            false,
            dark_theme,
        ))
        .into_any_element()
}

/// 单个双图对比窗格：同步缩放平移画布 + 底部 32px EXIF/体积/选片决策条。
#[allow(clippy::too_many_arguments)]
fn render_compare_pane(
    id: &'static str,
    role_tag: &'static str,
    measure_pane: bool,
    meta: &CaptureMeta,
    other_path: &str,
    crop: Option<CropParams>,
    master: Option<Arc<gpui_kit::Image>>,
    thumb: Option<PathBuf>,
    thumb_cache: Option<&gpui_kit::Entity<crate::image::LruImageCache>>,
    pane_size: (f64, f64),
    preview_zoom: f64,
    preview_pan: (f64, f64),
    canvas: crate::theme::ViewingCanvasStyle,
    lights_out: crate::theme::LightsOutMode,
    dark_theme: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let border = theme.border;
    let strip_bg = theme.title_bar;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let mono = theme.mono_font_family.clone();
    let radius = theme.radius;

    let ow = meta.image_width.unwrap_or(4000).max(1);
    let oh = meta.image_height.unwrap_or(3000).max(1);
    let (natural_w, natural_h) = if let Some(c) = crop {
        let (cw, ch) = c.output_dimensions(ow, oh);
        (cw as f64, ch as f64)
    } else {
        (ow as f64, oh as f64)
    };
    let fit = crate::model::preview_fit(pane_size, (natural_w, natural_h));
    let scale = if preview_zoom == 0.0 {
        1.0
    } else if (preview_zoom - 1.0).abs() < 1e-4 {
        fit
    } else {
        fit * preview_zoom
    };
    let disp_w = natural_w * scale;
    let disp_h = natural_h * scale;
    let pan_x = clamp_pan_axis(disp_w, pane_size.0, preview_pan.0);
    let pan_y = clamp_pan_axis(disp_h, pane_size.1, preview_pan.1);
    let offset_x = preview_center_offset(disp_w, pane_size.0) + pan_x;
    let offset_y = preview_center_offset(disp_h, pane_size.1) + pan_y;
    let can_pan = disp_w > pane_size.0 || disp_h > pane_size.1;

    let telemetry = format_compare_telemetry(meta);
    let file_name = meta.display_name();
    let this_path = meta.primary_path.clone();
    let reject_other_path = other_path.to_string();
    let flag_badge = match meta.flag {
        Some(Flag::Pick) => Some(("入选", sem.pick)),
        Some(Flag::Reject) => Some(("淘汰", sem.reject)),
        None => None,
    };

    let img_el = if let Some(image) = master {
        img(image)
            .w_full()
            .h_full()
            .object_fit(gpui_kit::ObjectFit::Contain)
            .into_any_element()
    } else if let Some(path) = thumb {
        img(path)
            .when_some(thumb_cache, |el, c| el.image_cache(c))
            .w_full()
            .h_full()
            .object_fit(gpui_kit::ObjectFit::Contain)
            .into_any_element()
    } else {
        div()
            .w_full()
            .h_full()
            .bg(canvas.tile_well)
            .into_any_element()
    };

    let pane_entity = cx.entity().clone();
    v_flex()
        .id(id)
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .flex_1()
                .relative()
                .overflow_hidden()
                .bg(canvas.bg)
                .cursor(if can_pan {
                    CursorStyle::OpenHand
                } else {
                    CursorStyle::Arrow
                })
                .when(measure_pane, |el| {
                    el.on_prepaint(move |bounds, _window, cx| {
                        let w = f32::from(bounds.size.width) as f64;
                        let h = f32::from(bounds.size.height) as f64;
                        if w > 10.0 && h > 10.0 {
                            let changed = match COMPARE_PANE_SIZE.get() {
                                Some((cw, ch)) => (cw - w).abs() >= 1.0 || (ch - h).abs() >= 1.0,
                                None => true,
                            };
                            if changed {
                                COMPARE_PANE_SIZE.set(Some((w, h)));
                                pane_entity.update(cx, |_s, cx| cx.notify());
                            }
                        }
                    })
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|state, event: &gpui_kit::MouseDownEvent, _window, cx| {
                        if event.click_count == 2 {
                            if (state.preview_zoom - 1.0).abs() < 1e-4 {
                                state.preview_zoom = 0.0;
                            } else {
                                state.preview_zoom = 1.0;
                                state.cancel_preview_full_load();
                            }
                            state.preview_pan = (0.0, 0.0);
                            cx.notify();
                        } else {
                            state.preview_drag_start = Some((event.position.x, event.position.y));
                        }
                    }),
                )
                .on_mouse_move(cx.listener(
                    |state, event: &gpui_kit::MouseMoveEvent, _window, cx| {
                        if let Some((sx, sy)) = state.preview_drag_start {
                            let dx = f32::from(event.position.x - sx) as f64;
                            let dy = f32::from(event.position.y - sy) as f64;
                            if dx.abs() > 0.0 || dy.abs() > 0.0 {
                                state.preview_pan.0 += dx;
                                state.preview_pan.1 += dy;
                                state.preview_drag_start =
                                    Some((event.position.x, event.position.y));
                                cx.notify();
                            }
                        }
                    },
                ))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|state, _event, _window, _cx| {
                        state.preview_drag_start = None;
                    }),
                )
                .on_scroll(
                    cx.listener(move |state, event: &gpui_kit::ScrollEvent, _window, cx| {
                        const LINE_TO_PX: f64 = 50.0;
                        let (delta_x, delta_y) = match event.delta {
                            gpui_kit::ScrollDelta::Lines(p) => {
                                (f64::from(p.x) * LINE_TO_PX, f64::from(p.y) * LINE_TO_PX)
                            }
                            gpui_kit::ScrollDelta::Pixels(p) => (f64::from(p.x), f64::from(p.y)),
                        };
                        if delta_x.abs() < 0.01 && delta_y.abs() < 0.01 {
                            return;
                        }
                        if delta_x.abs() > delta_y.abs() {
                            if let Some(pan) = wheel_scroll_pan(
                                (disp_w, disp_h),
                                pane_size,
                                state.preview_pan,
                                (delta_x, delta_y),
                                event.modifiers.shift,
                            ) {
                                state.preview_pan = pan;
                                cx.notify();
                            }
                            return;
                        }
                        state.preview_zoom =
                            zoom_step(state.preview_zoom, fit, wheel_zoom_factor(delta_y));
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(offset_y as f32))
                        .left(px(offset_x as f32))
                        .w(px(disp_w as f32))
                        .h(px(disp_h as f32))
                        .child(img_el),
                )
                // 左上角窗格标识（主图 / 对比）
                .child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .left(px(8.))
                        .child(lights_out_floating(
                            SharedString::from(format!("lights-out-tag-{id}")),
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(radius)
                                .bg(if lights_out.is_active() {
                                    gpui_kit::rgba(0x1416_15eb).into()
                                } else {
                                    theme.popover.opacity(0.90)
                                })
                                .border(BORDER_WIDTH)
                                .border_color(if lights_out.is_active() {
                                    gpui_kit::rgba(0xffff_ff28).into()
                                } else {
                                    border
                                })
                                .text_xs()
                                .font_medium()
                                .text_color(if lights_out.is_active() {
                                    gpui_kit::rgba(0xd4d4_d8ff).into()
                                } else {
                                    muted
                                })
                                .child(role_tag),
                            lights_out,
                        )),
                ),
        )
        // 底部 32px 单窗格遥测与一键保留条（关灯态叠加黑幕、悬停唤醒）
        .child(lights_out_chrome(
            SharedString::from(format!("lights-out-scrim-{id}-bar")),
            h_flex()
                .w_full()
                .h(px(32.))
                .flex_shrink_0()
                .px_2p5()
                .items_center()
                .justify_between()
                .gap_2()
                .bg(strip_bg)
                .border_t(BORDER_WIDTH)
                .border_color(border)
                .text_xs()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .min_w(px(0.))
                                .max_w(px(140.))
                                .truncate()
                                .font_medium()
                                .text_color(fg)
                                .child(file_name),
                        )
                        .when(!telemetry.is_empty(), |row| {
                            row.child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .font_family(mono)
                                    .text_color(muted)
                                    .child(telemetry),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1p5()
                        .when_some(flag_badge, |row, (label, color)| {
                            row.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(radius)
                                    .bg(color.opacity(0.14))
                                    .border(BORDER_WIDTH)
                                    .border_color(color.opacity(0.4))
                                    .text_color(color)
                                    .child(label),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("{id}-keep")))
                                .secondary()
                                .xsmall()
                                .label("保留此图")
                                .tooltip("将此图设为入选、另一张设为淘汰")
                                .on_click(cx.listener(move |state, _, _, cx| {
                                    set_flag_for_paths(
                                        state,
                                        std::slice::from_ref(&this_path),
                                        Some(Flag::Pick),
                                    );
                                    set_flag_for_paths(
                                        state,
                                        std::slice::from_ref(&reject_other_path),
                                        Some(Flag::Reject),
                                    );
                                    state.set_status_message("已保留此图并将对比图标记为淘汰");
                                    cx.notify();
                                })),
                        ),
                ),
            lights_out,
            false,
            dark_theme,
        ))
        .into_any_element()
}

/// 拼接双图对比窗格的紧凑 EXIF + 体积遥测串（空格分隔，零中点 `·`）。
fn format_compare_telemetry(meta: &CaptureMeta) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if let Some(fl) = &meta.focal_length
        && !fl.trim().is_empty()
    {
        parts.push(fl.trim().to_string());
    }
    if let Some(shutter) = &meta.exposure_time
        && !shutter.trim().is_empty()
    {
        parts.push(shutter.trim().to_string());
    }
    if let Some(f) = &meta.f_number
        && !f.trim().is_empty()
    {
        let trimmed = f.trim();
        if trimmed.starts_with('f') || trimmed.starts_with('F') {
            parts.push(trimmed.to_string());
        } else {
            parts.push(format!("f/{trimmed}"));
        }
    }
    if let Some(iso) = meta.iso {
        parts.push(format!("ISO {iso}"));
    }
    if let Some(bytes) = meta.file_size {
        let mb = bytes as f64 / 1_048_576.0;
        if mb >= 1.0 {
            parts.push(format!("{mb:.1} MB"));
        } else {
            parts.push(format!("{:.0} KB", bytes as f64 / 1024.0));
        }
    }
    parts.join("  ")
}

/// 预览「加载中」胶囊（§9.6）。
fn preview_loading_pill(
    id: &'static str,
    label: &'static str,
    popover: Hsla,
    border: Hsla,
    fg: Hsla,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .flex()
        .items_center()
        .gap_1p5()
        .px_3()
        .py_1()
        .rounded(px(4.))
        .bg(popover)
        .border(BORDER_WIDTH)
        .border_color(border)
        .text_xs()
        .text_color(fg)
        .child(
            ProgressCircle::new(format!("{id}-spinner"))
                .loading(true)
                .xsmall()
                .color(fg),
        )
        .child(label)
        .into_any_element()
}

/// 视口级居中的加载胶囊（引擎侧全分辨率还在解，见 `preview_loading_pill`）。
fn preview_loading_overlay(
    id: &'static str,
    label: &'static str,
    popover: Hsla,
    border: Hsla,
    fg: Hsla,
) -> AnyElement {
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(preview_loading_pill(id, label, popover, border, fg))
        .into_any_element()
}

/// 多模态媒体主预览舞台（视频海报帧 / 鸟声波形 + STFT 频谱双视图 + 原生外部播放 + 手动物种标注）。
///
/// - 优先展示高分辨率 1200×680 媒体预览 PNG（后台异步生成并落集中磁盘缓存），加载期回退网格缩略图零闪屏；
/// - 双击预览画布、点击「外部播放」按钮或按 `Enter` 均可直接调用系统默认播放器打开；
/// - 支持通过「标注物种 / 修正物种」（`Shift+K`）直接写入 `folder_db` 与全局物种索引。
fn render_media_preview(
    state: &mut AppState,
    meta: &CaptureMeta,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let lights_out = state.lights_out;
    let dark_theme = is_dark(cx);
    let canvas = viewing_canvas_style_for(state.app_config.viewing_background, lights_out, cx);
    let sem = semantic_colors(cx);
    let kind = meta.effective_media_kind();
    let is_audio = kind.is_audio();
    let path_str = meta.primary_path.clone();
    let path = PathBuf::from(&path_str);
    let file_name = meta.display_name();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_uppercase())
        .unwrap_or_default();
    let size_str = meta
        .file_size
        .map(|s| {
            if s >= 1_048_576 {
                format!("{:.1} MB", s as f64 / 1_048_576.0)
            } else if s >= 1024 {
                format!("{:.0} KB", s as f64 / 1024.0)
            } else {
                format!("{s} B")
            }
        })
        .unwrap_or_default();

    // 触发高分辨率海报 / 波形频谱 PNG 异步生成（同路径去重 + 失败不再重试）
    let has_hi_res = state
        .media_preview_path
        .as_ref()
        .is_some_and(|(p, _, _)| p == &path_str);
    let preview_failed = state.media_preview_failed.as_deref() == Some(path_str.as_str());
    if state.should_request_media_preview(&path_str, meta.is_empty_source()) {
        let cancel = state.begin_media_preview_load(path_str.clone());
        load_media_preview_image(
            cx.entity().clone(),
            path_str.clone(),
            kind,
            meta.file_size,
            meta.media_info.clone(),
            cancel,
            cx,
        );
    }

    let preview_png: Option<(PathBuf, (u32, u32))> = state
        .media_preview_path
        .as_ref()
        .filter(|(p, _, _)| p == &path_str)
        .map(|(_, img_path, dims)| (img_path.clone(), *dims))
        .or_else(|| state.media_thumb_paths.get(&path_str).cloned());
    let is_loading = !has_hi_res && !preview_failed && !meta.is_empty_source();

    // 组装元数据摘要行（双空格分隔，零中点 `·`）
    let mut detail_parts: Vec<String> = Vec::new();
    if !ext.is_empty() {
        detail_parts.push(format!("{ext} {}", kind.label_zh()));
    } else {
        detail_parts.push(kind.label_zh().to_string());
    }
    if let Some(ref info) = meta.media_info {
        detail_parts.extend(info.summary_parts(kind));
    }
    if !size_str.is_empty() {
        detail_parts.push(size_str);
    }
    let detail_line = detail_parts.join("  ");

    let has_any_recognition = state.plugin_manager.capabilities().has_any_recognition;
    let species_name = meta.taxon_name.clone().filter(|s| !s.trim().is_empty());
    let species_btn_label = if species_name.is_some() {
        "修正物种"
    } else {
        "标注物种"
    };

    let (container_w, container_h) = estimate_viewport_size(state, window, cx);
    let max_stage_w = (container_w as f32 - 64.0).clamp(280.0, 1080.0);
    let max_stage_h = (container_h as f32 - 190.0).clamp(180.0, 580.0);
    let (img_w, img_h) = preview_png
        .as_ref()
        .map(|(_, (nw, nh))| {
            let nw = (*nw).max(1) as f32;
            let nh = (*nh).max(1) as f32;
            let scale = (max_stage_w / nw).min(max_stage_h / nh).min(1.0);
            ((nw * scale).max(120.0), (nh * scale).max(90.0))
        })
        .unwrap_or((max_stage_w.min(640.0), max_stage_h.min(360.0)));

    let theme = cx.theme();
    let border = theme.border;
    let primary = theme.primary;
    let radius = theme.radius;
    let radius_lg = theme.radius_lg;
    let popover = theme.popover;
    let fg = theme.foreground;
    let mono = theme.mono_font_family.clone();
    let stage_border = if lights_out.is_active() {
        gpui_kit::rgba(0xffff_ff24).into()
    } else {
        border
    };

    let play_path_canvas = path_str.clone();
    let play_path_btn = path_str.clone();
    let play_path_hud = path_str.clone();
    let ctx_path = path_str.clone();

    v_flex()
        .w_full()
        .h_full()
        .bg(canvas.bg)
        .relative()
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(
                move |state, event: &gpui_kit::MouseDownEvent, _window, cx| {
                    state.open_photo_context_menu(
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        ctx_path.clone(),
                        cx,
                    );
                },
            ),
        )
        // ── 1. 中央媒体预览舞台：海报 / 双视图波形频谱 + 动作条 ──
        .child(
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.))
                .items_center()
                .justify_center()
                .px_6()
                .pb(px(56.))
                .gap_3()
                // 标题与物种标签行
                .child(
                    h_flex()
                        .max_w(px(max_stage_w))
                        .items_center()
                        .justify_center()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py(px(2.))
                                .rounded(radius)
                                .bg(primary.opacity(0.14))
                                .border(BORDER_WIDTH)
                                .border_color(primary.opacity(0.42))
                                .text_xs()
                                .font_medium()
                                .text_color(primary)
                                .child(
                                    Icon::new(if is_audio {
                                        IconName::AudioWaveform
                                    } else {
                                        IconName::Film
                                    })
                                    .size(px(12.))
                                    .text_color(primary),
                                )
                                .child(kind.label_zh()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(canvas.ink)
                                .truncate()
                                .child(file_name),
                        )
                        .when_some(species_name.clone(), |row, sp| {
                            row.child(
                                h_flex()
                                    .id("media-preview-species-chip")
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded(radius)
                                    .bg(sem.verified.opacity(0.14))
                                    .border(BORDER_WIDTH)
                                    .border_color(sem.verified.opacity(0.42))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(sem.verified)
                                    .when(has_any_recognition, |chip| {
                                        chip.cursor_pointer()
                                            .tooltip(|window, cx| {
                                                Tooltip::new("点击修改物种标注 (Shift+K)")
                                                    .build(window, cx)
                                            })
                                            .on_click(|_, window, cx| {
                                                window.dispatch_action(
                                                    Box::new(OpenSpeciesCorrect),
                                                    cx,
                                                );
                                            })
                                    })
                                    .child(sp),
                            )
                        }),
                )
                // 海报 / 波形 + STFT 频谱画布（双击触发外部播放）
                .child(
                    div()
                        .id("media-preview-canvas")
                        .w(px(img_w))
                        .h(px(img_h))
                        .rounded(radius)
                        .bg(canvas.tile_well)
                        .border(BORDER_WIDTH)
                        .border_color(stage_border)
                        .overflow_hidden()
                        .relative()
                        .cursor_pointer()
                        .tooltip(|window, cx| {
                            Tooltip::new("双击或按 Enter 调用系统默认播放器外部播放")
                                .build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(
                                move |_state, event: &gpui_kit::MouseDownEvent, _window, cx| {
                                    if event.click_count >= 2 {
                                        let p = play_path_canvas.clone();
                                        let entity = cx.entity().clone();
                                        defer_entity_action(cx, entity, move |ent, cx| {
                                            play_media_externally(ent, p, cx);
                                        });
                                    }
                                },
                            ),
                        )
                        .child(if let Some((png_path, _)) = preview_png {
                            img(png_path)
                                .w(px(img_w))
                                .h(px(img_h))
                                .object_fit(gpui_kit::ObjectFit::Contain)
                                .into_any_element()
                        } else {
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .text_color(canvas.ink_muted)
                                .child(
                                    Icon::new(if is_audio {
                                        IconName::AudioWaveform
                                    } else {
                                        IconName::Film
                                    })
                                    .size(px(40.)),
                                )
                                .child(div().text_xs().child(if meta.is_empty_source() {
                                    "空文件 (0 B)"
                                } else if preview_failed {
                                    "无法生成预览图，可直接点击外部播放"
                                } else if is_audio {
                                    "正在生成波形与频谱图…"
                                } else {
                                    "正在提取视频海报帧…"
                                }))
                                .into_any_element()
                        })
                        .when(is_loading, |el| {
                            el.child(div().absolute().top_2().right_2().child(
                                preview_loading_pill(
                                    "media-preview-loading",
                                    if is_audio {
                                        "生成频谱中"
                                    } else {
                                        "提取海报中"
                                    },
                                    popover,
                                    border,
                                    fg,
                                ),
                            ))
                        }),
                )
                // 元数据遥测与操作按钮行
                .child(
                    v_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_family(mono)
                                .text_xs()
                                .text_color(canvas.ink_muted)
                                .child(detail_line),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Button::new("btn-media-external-play")
                                        .primary()
                                        .small()
                                        .icon(IconName::Play)
                                        .label("外部播放")
                                        .tooltip("调用系统默认播放器打开 (Enter / 双击画面)")
                                        .on_click(cx.listener(move |_state, _, _, cx| {
                                            let p = play_path_btn.clone();
                                            let entity = cx.entity().clone();
                                            defer_entity_action(cx, entity, move |ent, cx| {
                                                play_media_externally(ent, p, cx);
                                            });
                                        })),
                                )
                                .when(has_any_recognition, |row| {
                                    row.child(
                                        Button::new("btn-media-tag-species")
                                            .secondary()
                                            .small()
                                            .icon(IconName::BookOpen)
                                            .label(species_btn_label)
                                            .tooltip("手动标注或修正该媒体记录的物种 (Shift+K)")
                                            .on_click(|_, window, cx| {
                                                window.dispatch_action(
                                                    Box::new(OpenSpeciesCorrect),
                                                    cx,
                                                );
                                            }),
                                    )
                                }),
                        ),
                ),
        )
        // ── 2. 底部悬浮 HUD（0.5px 边框，关灯态隐退、悬停唤醒）──
        .child(
            div()
                .absolute()
                .bottom(px(92.))
                .w_full()
                .flex()
                .justify_center()
                .child(lights_out_floating(
                    "lights-out-hud-media",
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .px_3()
                        .py_1()
                        .rounded(radius_lg)
                        .bg(if lights_out.is_active() {
                            gpui_kit::rgba(0x1416_15eb).into()
                        } else {
                            popover.opacity(0.92)
                        })
                        .border(BORDER_WIDTH)
                        .border_color(if lights_out.is_active() {
                            gpui_kit::rgba(0xffff_ff28).into()
                        } else {
                            border
                        })
                        .shadow(crate::theme::floating_toolbar_shadow(cx))
                        .text_xs()
                        .child({
                            let v_fg: Hsla = if lights_out.is_active() {
                                gpui_kit::rgba(0xeded_efff).into()
                            } else {
                                fg
                            };
                            let v_hover: Hsla = if lights_out.is_active() {
                                gpui_kit::rgba(0xffff_ff1a).into()
                            } else {
                                cx.theme().secondary_hover
                            };
                            h_flex()
                                .id("back-grid-video")
                                .h(px(22.))
                                .px_1p5()
                                .gap_1()
                                .items_center()
                                .rounded(radius)
                                .cursor_pointer()
                                .hover(move |s| s.bg(v_hover))
                                .text_color(v_fg)
                                .child(
                                    Icon::new(IconName::LayoutGrid)
                                        .size(px(12.))
                                        .text_color(v_fg),
                                )
                                .child("图库")
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(ToggleView), cx);
                                })
                        })
                        .child({
                            let v_fg: Hsla = if lights_out.is_active() {
                                gpui_kit::rgba(0xeded_efff).into()
                            } else {
                                primary
                            };
                            let v_hover: Hsla = if lights_out.is_active() {
                                gpui_kit::rgba(0xffff_ff1a).into()
                            } else {
                                cx.theme().secondary_hover
                            };
                            h_flex()
                                .id("hud-media-external-play")
                                .h(px(22.))
                                .px_1p5()
                                .gap_1()
                                .items_center()
                                .rounded(radius)
                                .cursor_pointer()
                                .hover(move |s| s.bg(v_hover))
                                .text_color(v_fg)
                                .font_medium()
                                .child(Icon::new(IconName::Play).size(px(12.)).text_color(v_fg))
                                .child("外部播放")
                                .on_click(cx.listener(move |_state, _, _, cx| {
                                    let p = play_path_hud.clone();
                                    let entity = cx.entity().clone();
                                    defer_entity_action(cx, entity, move |ent, cx| {
                                        play_media_externally(ent, p, cx);
                                    });
                                }))
                        })
                        .when(has_any_recognition, |hud| {
                            hud.child({
                                let v_fg: Hsla = if lights_out.is_active() {
                                    gpui_kit::rgba(0xeded_efff).into()
                                } else {
                                    fg
                                };
                                let v_hover: Hsla = if lights_out.is_active() {
                                    gpui_kit::rgba(0xffff_ff1a).into()
                                } else {
                                    cx.theme().secondary_hover
                                };
                                h_flex()
                                    .id("hud-media-species-tag")
                                    .h(px(22.))
                                    .px_1p5()
                                    .gap_1()
                                    .items_center()
                                    .rounded(radius)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(v_hover))
                                    .text_color(v_fg)
                                    .child(
                                        Icon::new(IconName::BookOpen)
                                            .size(px(12.))
                                            .text_color(v_fg),
                                    )
                                    .child(species_btn_label)
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(OpenSpeciesCorrect), cx);
                                    })
                            })
                        }),
                    lights_out,
                )),
        )
        // ── 3. 胶片条 ──
        .child(lights_out_chrome(
            "lights-out-scrim-filmstrip",
            render_filmstrip(state, window, cx),
            lights_out,
            false,
            dark_theme,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_overlay_bbox_normalizes_and_rejects_invalid() {
        let swapped = sanitize_overlay_bbox(&BBox {
            x1: 0.8,
            y1: 0.7,
            x2: 0.2,
            y2: 0.1,
        })
        .unwrap();
        assert!((swapped.x1 - 0.2).abs() < 1e-6);
        assert!((swapped.y1 - 0.1).abs() < 1e-6);
        assert!((swapped.x2 - 0.8).abs() < 1e-6);
        assert!((swapped.y2 - 0.7).abs() < 1e-6);

        assert!(
            sanitize_overlay_bbox(&BBox {
                x1: f32::NAN,
                y1: 0.1,
                x2: 0.5,
                y2: 0.5,
            })
            .is_none()
        );
        assert!(
            sanitize_overlay_bbox(&BBox {
                x1: 0.5,
                y1: 0.5,
                x2: 0.5,
                y2: 0.8,
            })
            .is_none()
        );
    }

    #[test]
    fn format_overlay_confidence_handles_unit_and_percent_scales() {
        assert_eq!(
            format_overlay_confidence(Some(0.942)).as_deref(),
            Some("94%")
        );
        assert_eq!(
            format_overlay_confidence(Some(87.6)).as_deref(),
            Some("88%")
        );
        assert_eq!(format_overlay_confidence(Some(-0.2)), None);
        assert_eq!(format_overlay_confidence(Some(f32::NAN)), None);
        assert_eq!(format_overlay_confidence(None), None);
    }
}
