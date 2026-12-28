//! 右栏「信息」面板（极简暗房风格，对齐 #4 §4.1、Q3=A 与 Modern Birding 设计系统）。
//!
//! 区块优先级自上而下：
//! 1. EXIF / 媒体信息（2×2 曝光四格 + 默认展开可扩展详情：相机/镜头/时间/GPS/对焦点）
//! 2. 文件概览（文件名 + 格式徽标 + 分辨率/体积 + 0B 警告，无直方图）
//! 3. 快速标记（评分 / 旗标分段 / 色标方片合并为一节，1366×768 首屏触达）
//! 4. 物种识别（语义状态芯片 + 物种中文名 + 斜体拉丁学名 + 相似度/间隔 + 失败/候选 + 多主体列表 + 检测框/校核）
//! 5. 画质评估（综合分 + 主体/头部锐度 + 美学构图）
//! 6. 标签与关键词（自动标签 + 可移除 Chips + 内联回车新增输入 + 一键观鸟快捷标签）
//! 7. 观鸟记录绑定（多条绑定列表与快捷绑定入口）
//! 8. 插件扩展节（`UiInspectorSection`）

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    rating::Rating as ComponentRating,
    v_flex,
};
use gpui_kit::{
    Context, Hsla, IntoElement, KeyDownEvent, SharedString, TestSupportExt as _, Window, div,
    prelude::*, px,
};
use photo_domain::{
    CaptureMeta, ColorLabel, Flag, FocusPoint, FocusShape, Rating, TAG_KEY_IN_FLIGHT, TagStatus,
};

use crate::actions::RunImageTaggers;
use crate::state::AppState;
use crate::state::engine_ops::{
    defer_entity_action, play_media_externally, set_color_label, set_flag, set_rating,
};
use crate::theme::{
    BORDER_WIDTH, COLOR_LABEL_BLUE, COLOR_LABEL_GREEN, COLOR_LABEL_PURPLE, COLOR_LABEL_RED,
    COLOR_LABEL_YELLOW, is_dark, semantic_colors,
};
use crate::views::right_panel::components::{
    SegmentedItem, rp_body, rp_empty_state, rp_inset_box, rp_kv_row, rp_kv_row_with_tooltip,
    rp_mono_badge, rp_multi_select_banner, rp_section, rp_section_first, rp_section_header,
    rp_segmented, rp_shell,
};

/// 观鸟高频一键快捷关键词。
const BIRDING_QUICK_KEYWORDS: &[&str] = &["飞版", "呆版", "觅食", "水倒影"];

/// 渲染右栏「信息」Tab。
pub fn render_info_tab(
    state: &AppState,
    meta: Option<&CaptureMeta>,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let Some(meta) = meta else {
        return rp_empty_state("info-empty", "未选择图片", None, cx).into_any_element();
    };

    let sticky_top = if state.selected_indices.len() > 1 {
        let box_col = v_flex().gap_1p5().child(rp_multi_select_banner(state, cx));
        Some(box_col.into_any_element())
    } else {
        None
    };

    let caps = state.plugin_manager.capabilities();
    let mut inspector_bindings =
        caps.bindings_for(photo_plugin::ExtensionPointId::UiInspectorSection);
    inspector_bindings.sort_by(|a, b| {
        a.decl
            .order()
            .cmp(&b.decl.order())
            .then_with(|| {
                b.decl
                    .priority
                    .unwrap_or(0)
                    .cmp(&a.decl.priority.unwrap_or(0))
            })
            .then_with(|| a.plugin_id.cmp(&b.plugin_id))
    });
    let inspector_sections: Vec<(String, String, String, Option<String>, i32)> = inspector_bindings
        .into_iter()
        .filter(|b| state.evaluate_visible_when(b.decl.visible_when(), false))
        .map(|b| {
            let slot_id = b
                .decl
                .get_str("slot_id")
                .unwrap_or(&b.plugin_id)
                .to_string();
            let title = b
                .decl
                .get_str("title")
                .unwrap_or(&b.plugin_name)
                .to_string();
            let badge = b
                .decl
                .badge()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            (b.plugin_id.clone(), slot_id, title, badge, b.decl.order())
        })
        .collect();

    let has_recognition_card_plugin = inspector_sections
        .iter()
        .any(|(_, sid, _, _, _)| sid == "recognition_card");

    let mut early_inspectors: Vec<gpui_kit::AnyElement> = Vec::new();
    let mut late_inspectors: Vec<gpui_kit::AnyElement> = Vec::new();
    for (pid, sid, title, badge, order) in inspector_sections {
        let slot =
            crate::views::plugin_ui::render_plugin_slot_inspector(&pid, &sid, state, window, cx);
        let badge_el = badge.map(|b| {
            let t = cx.theme();
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(t.radius)
                .bg(t.popover)
                .border(crate::theme::BORDER_WIDTH)
                .border_color(t.border)
                .text_xs()
                .font_medium()
                .text_color(t.muted_foreground)
                .child(b)
                .into_any_element()
        });
        let section_el = rp_section(cx)
            .id(SharedString::from(format!(
                "info-plugin-inspector-{pid}-{sid}"
            )))
            .test_support()
            .gap_1p5()
            .child(rp_section_header(title, badge_el, cx))
            .child(slot)
            .into_any_element();
        if order < 50 {
            early_inspectors.push(section_el);
        } else {
            late_inspectors.push(section_el);
        }
    }

    let body = rp_body()
        .when(meta.is_image(), |b| {
            b.child(render_shooting_section(state, meta, cx))
        })
        .child(render_file_overview(meta, cx))
        .child(render_quick_marks(meta, cx))
        .children(early_inspectors)
        .when(!has_recognition_card_plugin, |b| {
            b.when_some(
                render_recognition_readonly_section(state, meta, cx),
                |b, sec| b.child(sec),
            )
        })
        .when(meta.is_image(), |b| {
            b.children(render_quality_section(state, meta, cx))
        })
        .child(render_keywords_section(state, meta, cx))
        .children(late_inspectors);

    rp_shell(
        "info-panel",
        "info-scroll",
        &state.info_scroll,
        sticky_top,
        body,
        None,
        cx,
    )
    .into_any_element()
}

/// ② 文件概览：文件名 + 格式徽标 + 分辨率/体积 + 0B 警告（无直方图）。
fn render_file_overview(
    meta: &CaptureMeta,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let danger = sem.reject;
    let mono = theme.mono_font_family.clone();

    let display_name = meta.display_name();
    let full_name_tip = display_name.clone();
    let format_badge = format_badge_label(meta);
    let media_kind = meta.effective_media_kind();
    let resolution_text = if media_kind.is_non_image() {
        media_kind.label_zh().to_string()
    } else {
        match (meta.image_width, meta.image_height) {
            (Some(w), Some(h)) => format!("{w} × {h}"),
            _ => "未知分辨率".to_string(),
        }
    };
    let size_text = meta
        .file_size
        .map(format_file_size)
        .unwrap_or_else(|| "-".to_string());
    let play_path_opt = media_kind.is_non_image().then(|| meta.primary_path.clone());

    rp_section(cx)
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .id("info-file-name")
                        .test_support()
                        .flex_1()
                        .min_w(px(0.))
                        .font_semibold()
                        .text_xs()
                        .text_color(fg)
                        .truncate()
                        .tooltip(move |window, cx| {
                            Tooltip::new(full_name_tip.clone()).build(window, cx)
                        })
                        .child(display_name),
                )
                .when_some(format_badge, |row, fmt| {
                    row.child(rp_mono_badge(fmt, None, cx))
                }),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .font_family(mono)
                .text_xs()
                .text_color(muted)
                .child(div().min_w(px(0.)).truncate().child(resolution_text))
                .child(div().flex_shrink_0().child(size_text)),
        )
        .when(meta.is_empty_source(), |sec| {
            sec.child(
                div()
                    .id("info-empty-source")
                    .text_xs()
                    .text_color(danger)
                    .tooltip(|window, cx| {
                        Tooltip::new(
                            "源文件为 0 字节，可能因传输中断损坏，请重新拷贝或通过筛选定位处理",
                        )
                        .build(window, cx)
                    })
                    .child("空文件 (0 B)"),
            )
        })
        .when_some(play_path_opt, |sec, play_path| {
            sec.child(
                div().w_full().pt_1().child(
                    Button::new("info-btn-external-play")
                        .secondary()
                        .xsmall()
                        .w_full()
                        .justify_center()
                        .icon(IconName::Play)
                        .label("外部播放")
                        .tooltip("使用系统默认播放器打开 (Enter / 双击预览)")
                        .on_click(cx.listener(move |_state, _, _, cx| {
                            let p = play_path.clone();
                            let entity = cx.entity().clone();
                            defer_entity_action(cx, entity, move |ent, cx| {
                                play_media_externally(ent, p, cx);
                            });
                        })),
                ),
            )
        })
}

/// ② 快速标记：评分 / 旗标 / 色标合并为一节紧凑区域，1366×768 首屏触达。
fn render_quick_marks(meta: &CaptureMeta, cx: &mut Context<AppState>) -> impl IntoElement + use<> {
    let muted = cx.theme().muted_foreground;
    let cur_val = match meta.rating {
        Rating::None => 0,
        Rating::One => 1,
        Rating::Two => 2,
        Rating::Three => 3,
        Rating::Four => 4,
        Rating::Five => 5,
    };

    let clear_rating_btn = (meta.rating != Rating::None).then(|| {
        Button::new("clear-rating")
            .ghost()
            .xsmall()
            .label("清除评分")
            .on_click(cx.listener(|state, _, _, cx| {
                set_rating(state, Rating::None);
                cx.notify();
            }))
            .into_any_element()
    });

    let flag_items = vec![
        SegmentedItem::new("flag-pick", "入选", meta.flag == Some(Flag::Pick))
            .tooltip("标记为入选 (P)")
            .on_click(cx.listener(|state, _, _, cx| {
                set_flag(state, Some(Flag::Pick));
                cx.notify();
            })),
        SegmentedItem::new("flag-reject", "淘汰", meta.flag == Some(Flag::Reject))
            .tooltip("标记为淘汰 (X)")
            .on_click(cx.listener(|state, _, _, cx| {
                set_flag(state, Some(Flag::Reject));
                cx.notify();
            })),
        SegmentedItem::new("flag-clear", "无", meta.flag.is_none())
            .tooltip("清除旗标 (U)")
            .on_click(cx.listener(|state, _, _, cx| {
                set_flag(state, None);
                cx.notify();
            })),
    ];

    rp_section(cx)
        .gap_1p5()
        .child(rp_section_header("标记", clear_rating_btn, cx))
        // 评分行
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child("评分"),
                )
                .child(
                    ComponentRating::new("info-panel-rating")
                        .small()
                        .value(cur_val)
                        .max(5)
                        .on_click(cx.listener(|state, &new_val, _window, cx| {
                            let target = match new_val {
                                1 => Rating::One,
                                2 => Rating::Two,
                                3 => Rating::Three,
                                4 => Rating::Four,
                                5 => Rating::Five,
                                _ => Rating::None,
                            };
                            set_rating(state, target);
                            cx.notify();
                        })),
                ),
        )
        // 旗标分段
        .child(rp_segmented(flag_items, cx))
        // 色标行
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child("色标"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(render_color_dot(
                            ColorLabel::Red,
                            Some(COLOR_LABEL_RED.into()),
                            "红色标签 (6)",
                            meta.color_label,
                            cx,
                        ))
                        .child(render_color_dot(
                            ColorLabel::Yellow,
                            Some(COLOR_LABEL_YELLOW.into()),
                            "黄色标签 (7)",
                            meta.color_label,
                            cx,
                        ))
                        .child(render_color_dot(
                            ColorLabel::Green,
                            Some(COLOR_LABEL_GREEN.into()),
                            "绿色标签 (8)",
                            meta.color_label,
                            cx,
                        ))
                        .child(render_color_dot(
                            ColorLabel::Blue,
                            Some(COLOR_LABEL_BLUE.into()),
                            "蓝色标签 (9)",
                            meta.color_label,
                            cx,
                        ))
                        .child(render_color_dot(
                            ColorLabel::Purple,
                            Some(COLOR_LABEL_PURPLE.into()),
                            "紫色标签 (Ctrl+6)",
                            meta.color_label,
                            cx,
                        ))
                        .child(render_color_dot(
                            ColorLabel::None,
                            None,
                            "清除颜色标签",
                            meta.color_label,
                            cx,
                        )),
                ),
        )
}

/// 单个色标块：全 `0.5px` 边框；选中态外框用 `primary` 描边高亮；「无」采用透明底 + 清除图标。
fn render_color_dot(
    label: ColorLabel,
    swatch_color: Option<Hsla>,
    tip: &'static str,
    current: ColorLabel,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let is_selected = label == current;
    let theme = cx.theme();
    let border = theme.border;
    let primary = theme.primary;
    let muted = theme.muted_foreground;
    let radius = theme.radius;
    let transparent_border = border.opacity(0.0);

    div()
        .id(SharedString::from(format!("color-dot-{label:?}")))
        .test_support()
        .w(px(22.))
        .h(px(22.))
        .p(px(2.))
        .rounded(radius)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .border(BORDER_WIDTH)
        .border_color(if is_selected {
            primary
        } else {
            transparent_border
        })
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(cx.listener(move |state, _, _, cx| {
            let target = if is_selected { ColorLabel::None } else { label };
            set_color_label(state, target);
            cx.notify();
        }))
        .child(match swatch_color {
            Some(color) => div()
                .w(px(16.))
                .h(px(16.))
                .rounded(radius)
                .bg(color)
                .border(BORDER_WIDTH)
                .border_color(border.opacity(0.6))
                .into_any_element(),
            None => div()
                .w(px(16.))
                .h(px(16.))
                .rounded(radius)
                .border(BORDER_WIDTH)
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::X).size(px(12.)).text_color(muted))
                .into_any_element(),
        })
}

/// 抽取主物种拉丁学名（优先当前选中主体，其次主主体；与展示名重复时省略）。
fn primary_latin_name(
    meta: &CaptureMeta,
    selected_idx: Option<u32>,
    species_name: &str,
) -> Option<String> {
    let subj = selected_idx
        .and_then(|idx| meta.subjects.iter().find(|s| s.index == idx))
        .or_else(|| meta.subjects.first())?;
    let latin = subj.latin_name.trim();
    if latin.is_empty() || latin == species_name.trim() {
        None
    } else {
        Some(latin.to_string())
    }
}

/// 选项 A：当无外部识别工作台插件贡献 `recognition_card` 时，若照片已有历史物种名则只读展示（无按钮/芯片/交互）。
fn render_recognition_readonly_section(
    state: &AppState,
    meta: &CaptureMeta,
    cx: &mut Context<AppState>,
) -> Option<gpui_kit::AnyElement> {
    let species_name = meta
        .taxon_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let latin_name = primary_latin_name(meta, state.selected_subject_index, &species_name);
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    Some(
        rp_section(cx)
            .id("info-recognition-readonly")
            .test_support()
            .gap_1p5()
            .child(rp_section_header("物种标注", None, cx))
            .child(
                v_flex()
                    .w_full()
                    .gap_0p5()
                    .child(
                        div()
                            .w_full()
                            .font_semibold()
                            .text_sm()
                            .text_color(fg)
                            .truncate()
                            .child(species_name),
                    )
                    .when_some(latin_name, |col, latin| {
                        let tip = latin.clone();
                        col.child(
                            div()
                                .id("info-species-latin-readonly")
                                .italic()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(latin),
                        )
                    }),
            )
            .into_any_element(),
    )
}

fn has_quality_metrics(meta: &CaptureMeta) -> bool {
    meta.quality_score.is_some_and(|v| v.is_finite())
        || meta.subject_sharpness.is_some_and(|v| v.is_finite())
        || meta.head_sharpness.is_some_and(|v| v.is_finite())
        || meta.aesthetic_score.is_some_and(|v| v.is_finite())
}

/// ③b AI 画质评估节：展示综合画质分、主体/头部锐度与美学构图分（无有效分值时不渲染空节）。
fn render_quality_section(
    _state: &AppState,
    meta: &CaptureMeta,
    cx: &mut Context<AppState>,
) -> Option<impl IntoElement + use<>> {
    if !has_quality_metrics(meta) {
        return None;
    }

    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let primary = theme.primary;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    let header_right = if let Some(q) = meta.quality_score.filter(|v| v.is_finite()) {
        let color = if q >= 75.0 {
            sem.pick
        } else if q >= 50.0 {
            primary
        } else {
            sem.review
        };
        Some(
            div()
                .flex_shrink_0()
                .px_1p5()
                .py(px(1.))
                .rounded(radius)
                .bg(color.opacity(0.14))
                .border(BORDER_WIDTH)
                .border_color(color.opacity(0.40))
                .font_family(mono.clone())
                .text_xs()
                .font_semibold()
                .text_color(color)
                .child(format!("{q:.0}"))
                .into_any_element(),
        )
    } else {
        None
    };

    let mut sec = rp_section(cx)
        .gap_1p5()
        .child(rp_section_header("画质评估", header_right, cx));

    if let Some(s) = meta.subject_sharpness.filter(|v| v.is_finite()) {
        sec = sec.child(rp_kv_row("主体锐度", format!("{s:.1}"), None, true, cx));
    }
    if let Some(hs) = meta.head_sharpness.filter(|v| v.is_finite()) {
        sec = sec.child(rp_kv_row("头部锐度", format!("{hs:.1}"), None, true, cx));
    }
    if let Some(a) = meta.aesthetic_score.filter(|v| v.is_finite()) {
        sec = sec.child(rp_kv_row("美学构图", format!("{a:.1}"), None, true, cx));
    }
    Some(sec)
}

/// ④ 关键词编辑节：已有标签可点 `×` 移除、内联输入框回车/点 `+` 新增、一键观鸟快捷标签。
fn render_keywords_section(
    state: &AppState,
    meta: &CaptureMeta,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let dark = is_dark(cx);
    let theme = cx.theme();
    let fg = theme.foreground;
    let primary = theme.primary;
    let muted = theme.muted_foreground;
    let chip_bg = theme.muted.opacity(0.45);
    let hover_bg = theme.list_hover;
    let border = theme.border.opacity(0.65);
    let radius = theme.radius;
    let keyword_input = state.keyword_input.clone();

    let visible_auto_tags = state.visible_auto_tags_for(meta);
    let pose_tagger_plugin_id: Option<String> = state
        .plugin_manager
        .capabilities()
        .bindings_for(photo_plugin::ExtensionPointId::RecognizeImageTagger)
        .into_iter()
        .find(|b| b.decl.get_str("namespace") == Some("pose"))
        .map(|b| b.plugin_id.clone());
    let legacy_bif_only = meta.effective_in_flight() == Some(true)
        && !visible_auto_tags
            .iter()
            .any(|t| t.tag_key == TAG_KEY_IN_FLIGHT)
        && pose_tagger_plugin_id.is_some();
    let total_tags = meta.keywords.len() + visible_auto_tags.len() + usize::from(legacy_bif_only);
    let has_taggers = state.plugin_manager.capabilities().has_image_taggers;

    let right_slot = if total_tags > 0 || has_taggers {
        let mut right = h_flex().items_center().gap_1();
        if total_tags > 0 {
            right = right.child(rp_mono_badge(format!("{total_tags}"), None, cx));
        }
        if has_taggers {
            right = right.child(
                Button::new("info-run-taggers")
                    .ghost()
                    .xsmall()
                    .label(if state.is_tagging {
                        "打标中…"
                    } else {
                        "打标"
                    })
                    .disabled(state.is_tagging)
                    .tooltip("运行已启用的图片标签器插件")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(RunImageTaggers), cx);
                    }),
            );
        }
        Some(right.into_any_element())
    } else {
        None
    };

    let mut sec = rp_section(cx)
        .gap_1p5()
        .child(rp_section_header("标签与关键词", right_slot, cx));

    if !visible_auto_tags.is_empty() || legacy_bif_only {
        let mut tag_chips: Vec<_> = visible_auto_tags
            .iter()
            .enumerate()
            .map(|(i, tag)| {
                let confirmed = tag.status == TagStatus::Confirmed;
                let tag_key_confirm = tag.tag_key.clone();
                let plugin_id_confirm = tag.plugin_id.clone();
                let tag_key_reject = tag.tag_key.clone();
                let plugin_id_reject = tag.plugin_id.clone();
                let label_reject = tag.label.clone();
                let ns_reject = tag.namespace.clone();
                let chip_label = if confirmed {
                    tag.label.clone()
                } else {
                    format!("{} {:.0}%", tag.label, tag.confidence * 100.0)
                };
                let bg = if confirmed {
                    primary.opacity(if dark { 0.22 } else { 0.13 })
                } else {
                    chip_bg
                };
                let bd = if confirmed {
                    primary.opacity(0.55)
                } else {
                    border
                };
                let txt_color = if confirmed { primary } else { fg };
                let mut chip = h_flex()
                    .id(SharedString::from(format!("info-auto-tag-chip-{i}")))
                    .max_w_full()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(radius)
                    .bg(bg)
                    .border(BORDER_WIDTH)
                    .border_color(bd)
                    .text_xs()
                    .text_color(txt_color)
                    .child(div().min_w(px(0.)).truncate().child(chip_label));
                if !confirmed {
                    chip = chip.child(
                        div()
                            .id(SharedString::from(format!("info-auto-tag-confirm-{i}")))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .rounded(px(2.))
                            .hover(move |s| s.bg(hover_bg))
                            .tooltip(|window, cx| Tooltip::new("确认保留标签").build(window, cx))
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.confirm_photo_tag(&tag_key_confirm, &plugin_id_confirm);
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::Check).size(px(12.)).text_color(primary)),
                    );
                }
                chip.child(
                    div()
                        .id(SharedString::from(format!("info-auto-tag-reject-{i}")))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .rounded(px(2.))
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(|window, cx| Tooltip::new("否定移除标签").build(window, cx))
                        .on_click(cx.listener(move |state, _, _, cx| {
                            state.reject_photo_tag(
                                &tag_key_reject,
                                &plugin_id_reject,
                                &label_reject,
                                &ns_reject,
                            );
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::X).size(px(12.)).text_color(muted)),
                )
            })
            .collect();

        if let Some(pose_pid) = pose_tagger_plugin_id.filter(|_| legacy_bif_only) {
            let pose_pid_confirm = pose_pid.clone();
            let pose_pid_reject = pose_pid;
            tag_chips.push(
                h_flex()
                    .id("info-auto-tag-chip-legacy-bif")
                    .max_w_full()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(radius)
                    .bg(chip_bg)
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .text_xs()
                    .text_color(fg)
                    .child(div().min_w(px(0.)).truncate().child("飞版"))
                    .child(
                        div()
                            .id("info-auto-tag-confirm-legacy-bif")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .rounded(px(2.))
                            .hover(move |s| s.bg(hover_bg))
                            .tooltip(|window, cx| Tooltip::new("确认保留标签").build(window, cx))
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.apply_photo_tag_decision(
                                    TAG_KEY_IN_FLIGHT,
                                    &pose_pid_confirm,
                                    TagStatus::Confirmed,
                                    "飞版",
                                    "pose",
                                );
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::Check).size(px(12.)).text_color(primary)),
                    )
                    .child(
                        div()
                            .id("info-auto-tag-reject-legacy-bif")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .rounded(px(2.))
                            .hover(move |s| s.bg(hover_bg))
                            .tooltip(|window, cx| Tooltip::new("否定移除标签").build(window, cx))
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.reject_photo_tag(
                                    TAG_KEY_IN_FLIGHT,
                                    &pose_pid_reject,
                                    "飞版",
                                    "pose",
                                );
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::X).size(px(12.)).text_color(muted)),
                    ),
            );
        }

        sec = sec.child(h_flex().w_full().flex_wrap().gap_1().children(tag_chips));
    }

    if !meta.keywords.is_empty() {
        let chips: Vec<_> = meta
            .keywords
            .iter()
            .enumerate()
            .map(|(i, kw)| {
                let kw_remove = kw.clone();
                let kw_label = kw.clone();
                h_flex()
                    .id(SharedString::from(format!("info-keyword-chip-{i}")))
                    .max_w_full()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .py(px(1.))
                    .rounded(radius)
                    .bg(chip_bg)
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .text_xs()
                    .text_color(fg)
                    .child(div().min_w(px(0.)).truncate().child(kw_label))
                    .child(
                        div()
                            .id(SharedString::from(format!("info-keyword-remove-{i}")))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .rounded(px(2.))
                            .hover(move |s| s.bg(hover_bg))
                            .tooltip(|window, cx| Tooltip::new("移除关键词").build(window, cx))
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.remove_keyword(&kw_remove);
                                cx.notify();
                            }))
                            .child(Icon::new(IconName::X).size(px(12.)).text_color(muted)),
                    )
            })
            .collect();
        sec = sec.child(h_flex().w_full().flex_wrap().gap_1().children(chips));
    }

    if let Some(input) = keyword_input {
        let input_for_enter = input.clone();
        let input_for_btn = input.clone();
        sec = sec.child(
            h_flex()
                .w_full()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .capture_key_down(cx.listener(
                            move |state, event: &KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "return")
                                    && !event.is_held
                                {
                                    let val = input_for_enter.read(cx).value().to_string();
                                    if state.add_keyword(&val) {
                                        input_for_enter.update(cx, |s, cx| {
                                            s.set_value("", window, cx);
                                        });
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(Input::new(&input).small().w_full()),
                )
                .child(
                    Button::new("info-keyword-add")
                        .secondary()
                        .xsmall()
                        .flex_shrink_0()
                        .icon(IconName::Plus)
                        .tooltip("添加关键词 (Enter)")
                        .on_click(cx.listener(move |state, _, window, cx| {
                            let val = input_for_btn.read(cx).value().to_string();
                            if state.add_keyword(&val) {
                                input_for_btn.update(cx, |s, cx| {
                                    s.set_value("", window, cx);
                                });
                                cx.notify();
                            }
                        })),
                ),
        );
    }

    let caps = state.plugin_manager.capabilities();
    let show_birding_quick_keywords = caps.has_aves_capability || caps.has_image_taggers;
    if !show_birding_quick_keywords {
        return sec;
    }

    // 一键观鸟快捷标签（点击即切换增删，当前已拥有时用强调微底标示）
    let quick_chips: Vec<_> = BIRDING_QUICK_KEYWORDS
        .iter()
        .enumerate()
        .map(|(i, &tag)| {
            let active = meta.keywords.iter().any(|k| k == tag);
            let bg = if active {
                primary.opacity(if dark { 0.20 } else { 0.12 })
            } else {
                chip_bg
            };
            let bd = if active {
                primary.opacity(0.65)
            } else {
                border
            };
            let txt_color = if active { primary } else { muted };
            div()
                .id(SharedString::from(format!("info-quick-kw-{i}")))
                .px_1p5()
                .py(px(1.))
                .rounded(radius)
                .bg(bg)
                .border(BORDER_WIDTH)
                .border_color(bd)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .text_xs()
                .text_color(txt_color)
                .on_click(cx.listener(move |state, _, _, cx| {
                    if active {
                        state.remove_keyword(tag);
                    } else {
                        state.add_keyword(tag);
                    }
                    cx.notify();
                }))
                .child(if active {
                    format!("✓ {tag}")
                } else {
                    format!("+ {tag}")
                })
        })
        .collect();

    sec.child(h_flex().w_full().flex_wrap().gap_1().children(quick_chips))
}

/// ① EXIF / 媒体信息：2×2 曝光四格（0.5px 发丝边框）+ 默认展开扩展 EXIF（相机/镜头/时间/GPS/对焦点）。
fn render_shooting_section(
    state: &AppState,
    meta: &CaptureMeta,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let focal = meta
        .focal_length
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let aperture = meta
        .f_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|f| {
            if f.starts_with('f') || f.starts_with('F') {
                f.to_string()
            } else {
                format!("f/{f}")
            }
        });
    let shutter = meta
        .exposure_time
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let iso = meta.iso.map(|v| v.to_string());

    let camera = format_camera_label(meta.camera_make.as_deref(), meta.camera_model.as_deref());
    let lens = meta
        .lens
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let date_taken = meta
        .date_taken
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_date_taken);
    let gps_coords = match (meta.gps_lat, meta.gps_lon) {
        (Some(lat), Some(lon)) => Some((lat, lon)),
        _ => None,
    };
    let gps_resolved: Option<(String, Option<String>)> = gps_coords.map(|(lat, lon)| {
        let coords_str = format!("{lat:.6}, {lon:.6}");
        let key = photo_engine::geo::cache_key(lat, lon);
        if let Some(entry) = state.gps_place_cache.get(&key) {
            match entry {
                Some(place) if !place.display_name.is_empty() => {
                    (place.display_name.clone(), Some(coords_str))
                }
                _ => (coords_str, None),
            }
        } else {
            if !state.gps_resolving.contains(&key) {
                cx.spawn(async move |weak, async_cx| {
                    let _ = weak.update(async_cx, |s, cx| s.request_gps_resolve(lat, lon, cx));
                })
                .detach();
            }
            (format!("解析位置中… ({lat:.4}, {lon:.4})"), None)
        }
    });
    let focus = meta.focus_point.as_ref().map(format_focus_point);

    let has_details = camera.is_some()
        || lens.is_some()
        || date_taken.is_some()
        || gps_resolved.is_some()
        || focus.is_some();

    let toggle_btn = has_details.then(|| {
        Button::new("info-exif-toggle")
            .ghost()
            .xsmall()
            .label(if state.info_exif_expanded {
                "收起"
            } else {
                "详情"
            })
            .on_click(cx.listener(|state, _, _, cx| {
                state.info_exif_expanded = !state.info_exif_expanded;
                cx.notify();
            }))
            .into_any_element()
    });

    let mut sec = rp_section_first()
        .id("info-exif-section")
        .test_support()
        .gap_1p5()
        .child(rp_section_header("EXIF", toggle_btn, cx))
        .child(
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .child(exposure_cell("焦距", focal, cx))
                        .child(exposure_cell("光圈", aperture, cx)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .child(exposure_cell("快门", shutter, cx))
                        .child(exposure_cell("ISO", iso, cx)),
                ),
        );

    if state.info_exif_expanded && has_details {
        let mut details = v_flex().w_full().pt_0p5().gap_1();
        if let Some(cam) = camera {
            details = details.child(rp_kv_row_with_tooltip(
                "info-exif-camera",
                "相机",
                cam,
                None,
                false,
                cx,
            ));
        }
        if let Some(l) = lens {
            details = details.child(rp_kv_row_with_tooltip(
                "info-exif-lens",
                "镜头",
                l,
                None,
                false,
                cx,
            ));
        }
        if let Some(dt) = date_taken {
            details = details.child(rp_kv_row("时间", dt, None, true, cx));
        }
        if let Some((place_text, coords_opt)) = gps_resolved {
            let theme = cx.theme();
            let fg = theme.foreground;
            let muted = theme.muted_foreground;
            let mono = theme.mono_font_family.clone();
            let is_coords_only = coords_opt.is_none();
            let tip_text: SharedString = match coords_opt {
                Some(coords) => format!("{place_text}\n{coords}").into(),
                None => place_text.clone().into(),
            };
            details = details.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted)
                            .child("位置"),
                    )
                    .child(
                        div()
                            .id("info-exif-gps")
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(fg)
                            .when(is_coords_only, |d| d.font_family(mono))
                            .tooltip(move |window, cx| {
                                Tooltip::new(tip_text.clone()).build(window, cx)
                            })
                            .child(place_text),
                    ),
            );
        }
        if let Some(fp) = focus {
            details = details.child(rp_kv_row("对焦", fp, None, true, cx));
        }
        sec = sec.child(details);
    }

    sec
}

/// 曝光参数单格：基于 `rp_inset_box`（0.5px 边框 + 等宽数值；缺失 `-` 降权显示）。
fn exposure_cell(
    label: &'static str,
    value: Option<String>,
    cx: &gpui_kit::App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let mono = theme.mono_font_family.clone();
    let (display, val_color, is_some) = match value {
        Some(v) => (v, fg, true),
        None => ("-".to_string(), muted, false),
    };

    rp_inset_box(cx)
        .flex_1()
        .min_w(px(0.))
        .px_2()
        .py_1()
        .gap_0p5()
        .child(div().text_xs().text_color(muted).child(label))
        .child(
            div()
                .font_family(mono)
                .when(is_some, |d| d.font_semibold())
                .text_xs()
                .text_color(val_color)
                .truncate()
                .child(display),
        )
}

/// 派生紧凑格式徽标文本（优先取真实扩展名大写如 `JPG`/`CR3`/`NEF`，回退 `primary_format`）。
fn format_badge_label(meta: &CaptureMeta) -> Option<String> {
    if let Some(ext) = Path::new(&meta.primary_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        return Some(ext.to_uppercase());
    }
    let fmt = meta.primary_format.trim();
    if !fmt.is_empty() && !fmt.eq_ignore_ascii_case("OTHER") {
        Some(fmt.to_uppercase())
    } else {
        None
    }
}

/// 文件体积格式化（0 B / KB / MB / GB）。
fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KB * KB * KB {
        format!("{:.2} GB", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.1} MB", b / (KB * KB))
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// 合并相机品牌与型号，避免 `"NIKON CORPORATION NIKON Z 8"` 类重复前缀。
fn format_camera_label(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            let mk_first = mk.split_whitespace().next().unwrap_or(mk);
            if md.to_lowercase().starts_with(&mk_first.to_lowercase()) {
                Some(md.to_string())
            } else {
                Some(format!("{mk} {md}"))
            }
        }
        (None, Some(md)) => Some(md.to_string()),
        (Some(mk), None) => Some(mk.to_string()),
        (None, None) => None,
    }
}

/// 规范化 EXIF / ISO 日期时间字符串（`YYYY:MM:DD HH:MM:SS` / `YYYY-MM-DDTHH:MM:SS` → `YYYY-MM-DD HH:MM:SS`）。
fn format_date_taken(raw: &str) -> String {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() >= 19
        && b[0..4].iter().all(u8::is_ascii_digit)
        && matches!(b[4], b':' | b'-')
        && b[5..7].iter().all(u8::is_ascii_digit)
        && matches!(b[7], b':' | b'-')
        && b[8..10].iter().all(u8::is_ascii_digit)
        && matches!(b[10], b' ' | b'T')
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b[16] == b':'
        && b[17..19].iter().all(u8::is_ascii_digit)
    {
        return format!(
            "{}-{}-{} {}{}",
            &s[0..4],
            &s[5..7],
            &s[8..10],
            &s[11..19],
            &s[19..]
        );
    }
    s.to_string()
}

/// 对焦点摘要文案（形态 + 百分比坐标）。
fn format_focus_point(fp: &FocusPoint) -> String {
    let shape = match fp.shape {
        FocusShape::Point => "点",
        FocusShape::Circle => "圆",
        FocusShape::Rectangle => "框",
    };
    let x_pct = (fp.x * 100.0).round() as i32;
    let y_pct = (fp.y * 100.0).round() as i32;
    format!("{shape} ({x_pct}%, {y_pct}%)")
}

#[cfg(test)]
mod tests {
    use super::{
        format_badge_label, format_camera_label, format_date_taken, format_file_size,
        format_focus_point, has_quality_metrics,
    };
    use photo_domain::{CaptureMeta, ColorLabel, FocusPoint, FocusShape, Rating};

    fn dummy_meta(path: &str, fmt: &str) -> CaptureMeta {
        CaptureMeta {
            index: 0,
            base_name: "DSC_0001".to_string(),
            primary_path: path.to_string(),
            primary_format: fmt.to_string(),
            file_size: Some(2_097_152),
            date_taken: None,
            extensions: vec![],
            camera_make: None,
            camera_model: None,
            lens: None,
            exposure_time: None,
            f_number: None,
            iso: None,
            focal_length: None,
            image_width: Some(6000),
            image_height: Some(4000),
            gps_lat: None,
            gps_lon: None,
            focus_point: None,
            rating: Rating::None,
            color_label: ColorLabel::None,
            flag: None,
            keywords: vec![],
            taxon_name: None,
            taxon_confidence: None,
            taxon_gap: None,
            recognition_status: None,
            taxon_bbox: None,
            subjects: vec![],
            failure_stage: None,
            candidates: vec![],
            human_verified: false,
            has_adjustments: false,
            has_crop: false,
            crop_hash: 0,
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            ..Default::default()
        }
    }

    #[test]
    fn test_format_badge_label_prefers_real_extension() {
        assert_eq!(
            format_badge_label(&dummy_meta("/p/DSC_1.cr3", "CR3")).as_deref(),
            Some("CR3")
        );
        assert_eq!(
            format_badge_label(&dummy_meta("/p/DSC_1.jpg", "JPEG")).as_deref(),
            Some("JPG")
        );
        assert_eq!(
            format_badge_label(&dummy_meta("/p/noext", "JPEG")).as_deref(),
            Some("JPEG")
        );
        assert_eq!(format_badge_label(&dummy_meta("/p/noext", "OTHER")), None);
    }

    #[test]
    fn test_format_file_size_units() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(12 * 1024 * 1024), "12.0 MB");
    }

    #[test]
    fn test_format_camera_label_deduplicates_brand_prefix() {
        assert_eq!(
            format_camera_label(Some("NIKON CORPORATION"), Some("NIKON Z 8")).as_deref(),
            Some("NIKON Z 8")
        );
        assert_eq!(
            format_camera_label(Some("Sony"), Some("ILCE-1")).as_deref(),
            Some("Sony ILCE-1")
        );
        assert_eq!(
            format_camera_label(None, Some("EOS R5")).as_deref(),
            Some("EOS R5")
        );
        assert_eq!(format_camera_label(Some("  "), None), None);
    }

    #[test]
    fn test_format_focus_point_all_shapes() {
        let pt = FocusPoint::point(0.5, 0.42);
        assert_eq!(format_focus_point(&pt), "点 (50%, 42%)");
        let cir = FocusPoint {
            x: 0.25,
            y: 0.75,
            width: 0.1,
            height: 0.1,
            shape: FocusShape::Circle,
        };
        assert_eq!(format_focus_point(&cir), "圆 (25%, 75%)");
        let rect = FocusPoint {
            x: 0.1,
            y: 0.2,
            width: 0.3,
            height: 0.3,
            shape: FocusShape::Rectangle,
        };
        assert_eq!(format_focus_point(&rect), "框 (10%, 20%)");
    }

    #[test]
    fn test_format_date_taken_normalizes_exif_and_iso() {
        assert_eq!(
            format_date_taken("2026:12:05 07:32:18"),
            "2026-12-05 07:32:18"
        );
        assert_eq!(
            format_date_taken("  2026-12-05T07:32:18 "),
            "2026-12-05 07:32:18"
        );
        assert_eq!(
            format_date_taken("2026-12-05 07:32:18"),
            "2026-12-05 07:32:18"
        );
        assert_eq!(
            format_date_taken("  2026年12月5日清晨  "),
            "2026年12月5日清晨"
        );
    }

    #[test]
    fn test_has_quality_metrics_rejects_empty_and_non_finite() {
        let mut meta = dummy_meta("/p/a.jpg", "JPEG");
        assert!(!has_quality_metrics(&meta));

        meta.quality_score = Some(f32::NAN);
        meta.subject_sharpness = Some(f32::INFINITY);
        assert!(!has_quality_metrics(&meta));

        meta.aesthetic_score = Some(82.5);
        assert!(has_quality_metrics(&meta));
    }
}
