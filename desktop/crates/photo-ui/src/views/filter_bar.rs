//! 图库筛选栏与独立左对齐动作栏（仅网格态渲染，ADR 0013 三级收敛架构）。
//!
//! 严格两行分离架构：
//! - Row 1（36px，底 0.5px 发丝线）：紧凑搜索框 + 媒体类型下拉胶囊 + 核心四态快筛 + 语义/筛选开关
//!   | 右侧：排序下拉 + 升降序 + 堆叠模式速切 + 列数下拉
//! - 统一条件上下文条（28px，底 0.5px 发丝线，仅当存在点位/相似/筛选条件时显现，零中点 `·`）
//! - 可展开内联高级筛选面板（格式 / 星级 / 旗标 / 识别态 / 色标 / 日期 / 物种 / 镜头 / 画质 / 飞版 / 新种 / 保护物种 / 0B 空文件）
//! - Row 2（34px，底 0.5px 发丝线，严格左对齐）：
//!   - 本地目录：核心直出（AI 识别 / 入选 / 淘汰 / 删除）+ 三大领域分组菜单（初筛与查重 / 整理与批处理 / 导出与互通）+ 重扫 + 确定性溢出桶 `⋯` + 右对齐已选计数
//!   - 可移动存储卡（SD/CF）：隐藏本地破坏性/非适用动作，提供 仅 JPEG / 含 RAW + 仅本层 / 含子目录 + 导入…

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::Popover;
use gpui_kit::component::dock::DockPlacement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, combobox::Combobox, h_flex, input::Input,
    select::Select, v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, ClickEvent, Context, Entity, EntityId, Hsla, IntoElement,
    SharedString, TestSupportExt as _, Window, div, prelude::*, px,
};
use photo_config::StackMode;
use photo_domain::{
    ColorLabel, Flag, ImageFormat, MediaKind, Rating, RecognitionFilter, SortDirection,
};
use photo_engine::semantic_search::SemanticChip;

use crate::actions::{Delete, ExtractEmbeddings, FindSimilar, Rescan, SetFlagPick, SetFlagReject};
use crate::model::filter::{default_filter_criteria, has_active_filters};
use crate::model::workspace::{
    ActionBarItemSpec, compute_center_stage_width, partition_overflow_items,
};
use crate::state::AppState;
use crate::state::engine_ops::{
    defer_entity_action, exit_similarity_search, open_import_from, set_similarity_threshold,
    start_scan,
};
use crate::theme::{
    BORDER_WIDTH, COLOR_LABEL_BLUE, COLOR_LABEL_GREEN, COLOR_LABEL_PURPLE, COLOR_LABEL_RED,
    COLOR_LABEL_YELLOW, hex_to_hsla, overlay_shadow, semantic_colors,
};
use crate::views::dock_panels::{DockPanelKind, activate_panel};

thread_local! {
    static SYNCED_SEARCH_PLACEHOLDER_STATE: std::cell::Cell<Option<(EntityId, &'static str)>> =
        const { std::cell::Cell::new(None) };
}

fn is_bif_filter_active(criteria: &crate::model::filter::FilterCriteria) -> bool {
    criteria.bif_only
        || criteria
            .tag_filter
            .iter()
            .any(|t| t == photo_domain::TAG_KEY_IN_FLIGHT)
}

fn toggle_bif_filter(criteria: &mut crate::model::filter::FilterCriteria) {
    if is_bif_filter_active(criteria) {
        criteria.bif_only = false;
        criteria
            .tag_filter
            .retain(|t| t != photo_domain::TAG_KEY_IN_FLIGHT);
    } else if !criteria
        .tag_filter
        .iter()
        .any(|t| t == photo_domain::TAG_KEY_IN_FLIGHT)
    {
        criteria
            .tag_filter
            .push(photo_domain::TAG_KEY_IN_FLIGHT.to_string());
    }
}

pub fn render_filter_bar(
    state: &AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    // 镜头 / 物种下拉的候选项随目录变化：扫描完成后重建一次。
    // 渲染期才有 window（set_items 需要），所以走 defer_in 把实体先归还再改。
    if state.filter_options_generation != state.scan_generation {
        cx.defer_in(window, |state, window, cx| {
            state.sync_filter_option_selects(window, cx);
        });
    }

    let caps = state.plugin_manager.capabilities();
    let has_any_recognition = caps.has_any_recognition;
    let has_visual_embedder = !caps
        .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
        .is_empty();
    let search_placeholder: &'static str = if has_visual_embedder && has_any_recognition {
        "语义/物种/文件"
    } else if has_any_recognition {
        "物种/文件/关键词"
    } else {
        "文件名/关键词"
    };

    // 把检索框占位文案收敛为适配 1366×768 的简短提示（按实体 ID 与能力状态同步）
    if let Some(search_input) = state.search_input.as_ref() {
        let id = search_input.entity_id();
        let needs_sync = SYNCED_SEARCH_PLACEHOLDER_STATE.with(|cell| {
            if cell.get() == Some((id, search_placeholder)) {
                false
            } else {
                cell.set(Some((id, search_placeholder)));
                true
            }
        });
        if needs_sync {
            cx.defer_in(window, move |state, window, cx| {
                if let Some(input) = state.search_input.clone() {
                    input.update(cx, |s, cx| {
                        s.set_placeholder(search_placeholder, window, cx)
                    });
                }
            });
        }
    }

    let app_entity = cx.entity().clone();
    let has_active_chips = has_active_filters(&state.criteria) || !state.semantic_chips.is_empty();
    let show_context_strip = state.similarity_target.is_some() || has_active_chips;
    let has_filter = state.has_active_semantic_or_filter();
    let is_expanded = state.filter_bar_expanded;
    let semantic_expanded = state.semantic_bar_expanded;
    let active_count = active_filter_count(&state.criteria)
        + state.semantic_chips.len()
        + usize::from(state.similarity_target.is_some());
    let on_removable = current_on_removable(state);
    let center_stage_width = compute_center_stage_width(state, window, cx);

    v_flex()
        .w_full()
        .flex_shrink_0()
        // ── Row 1：筛选与排布栏（36px，底 0.5px 发丝线） ──
        .child(render_filter_row(
            state,
            app_entity.clone(),
            has_filter,
            is_expanded,
            active_count,
            has_visual_embedder,
            cx,
        ))
        // ── 统一条件上下文条（28px，仅当存在点位/相似/筛选条件时显现） ──
        .when(show_context_strip, |this| {
            this.child(render_active_context_strip(state, has_visual_embedder, cx))
        })
        // ── 可折叠 BioCLIP 语义检索与行为快捷芯片条 ──
        .when(has_visual_embedder && semantic_expanded, |this| {
            this.child(render_semantic_bar(state, cx))
        })
        // ── 可展开内联高级筛选面板 ──
        .when(is_expanded, |this| {
            this.child(render_more_filters_panel(state, has_filter, cx))
        })
        // ── Row 2：独立左对齐动作栏（34px，底 0.5px 发丝线） ──
        .child(render_action_row(
            state,
            app_entity,
            on_removable,
            center_stage_width,
            cx,
        ))
}

/// Row 1：紧凑搜索框 + 媒体类型下拉 + 核心四态快筛 + 语义/筛选开关 | 排序 + 升降序 + 堆叠速切 + 列数。
fn render_filter_row(
    state: &AppState,
    app: Entity<AppState>,
    has_filter: bool,
    is_expanded: bool,
    active_count: usize,
    has_visual_embedder: bool,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let sidebar_bg = theme.sidebar;
    let border = theme.border;
    let tab_bar = theme.tab_bar;
    let popover = theme.popover;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let primary = theme.primary;
    let selection = theme.selection;
    let hover_bg = theme.accent;
    let radius = theme.radius;

    let has_search = !state.criteria.search_query.trim().is_empty();
    let is_all_quick = state.criteria.flag_filter.is_none()
        && !state.criteria.unflagged_filter
        && !state.criteria.bif_only
        && !state.criteria.lifer_only
        && !state.criteria.protected_only
        && state.criteria.recognition_filter == RecognitionFilter::All;
    let is_pick_quick = state.criteria.flag_filter == Some(Flag::Pick);

    let filter_label = if active_count > 0 {
        format!("筛选 {active_count}")
    } else {
        "筛选".to_string()
    };

    let media_active = state.criteria.media_kind.is_some();
    let media_label = media_dropdown_label(state.criteria.media_kind);
    let media_open = state.media_menu_open;

    let stack_mode = state.app_config.stack_mode;
    let stack_label = stack_mode_short_label(stack_mode);
    let stack_active = stack_mode != StackMode::None;
    let stack_tip = match stack_mode {
        StackMode::None => "堆叠模式：全部展开（点击切换同名合并）",
        StackMode::ByFileName => "堆叠模式：同名 RAW+JPG 合并（点击切换连拍堆叠）",
        StackMode::ByTime => "堆叠模式：连拍时间堆叠（点击全部展开）",
    };

    let sort_asc = state.sort_direction == SortDirection::Ascending;

    h_flex()
        .id("filter-bar-row-1")
        .test_support()
        .w_full()
        .h(px(36.))
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_1()
        .px_2()
        .bg(sidebar_bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        // ── 左区：搜索框 + 媒体下拉 + 核心四态快筛 + 语义 + 筛选抽屉 ──
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_1()
                // 紧凑搜索框（保持 144px，支持 Ctrl+F 聚焦与一键清空）
                .when_some(state.search_input.clone(), |this, input| {
                    this.child(
                        h_flex()
                            .id("filter-search-box")
                            .test_support()
                            .flex_shrink_0()
                            .w(px(144.))
                            .h(px(24.))
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .rounded(radius)
                            .bg(tab_bar)
                            .border(BORDER_WIDTH)
                            .border_color(if has_search {
                                primary.opacity(0.6)
                            } else {
                                border
                            })
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(12.))
                                    .text_color(if has_search { primary } else { muted }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(Input::new(&input).appearance(false).small().w_full()),
                            )
                            .when(has_search, |box_el| {
                                box_el.child(
                                    div()
                                        .id("btn-clear-search")
                                        .flex_shrink_0()
                                        .w(px(16.))
                                        .h(px(16.))
                                        .rounded(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("清空搜索").build(window, cx)
                                        })
                                        .child(Icon::new(IconName::X).size(px(11.)).text_color(muted))
                                        .on_click(cx.listener(|state, _, window, cx| {
                                            state.clear_search_query(window, cx);
                                        })),
                                )
                            }),
                    )
                })
                // 紧凑媒体类型下拉胶囊（78px，替代原 4 个平铺胶囊）
                .child(render_media_dropdown(
                    app,
                    media_label,
                    media_active,
                    media_open,
                    cx,
                ))
                // 核心四态选片分段组：全部 | 入选 | 待复核 N | 未识别
                .child(
                    h_flex()
                        .id("filter-core-pills")
                        .test_support()
                        .flex_shrink_0()
                        .items_center()
                        .p(px(2.))
                        .gap(px(1.))
                        .rounded(radius)
                        .bg(tab_bar)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .child(render_triage_pill(
                            "triage-all",
                            "全部".to_string(),
                            is_all_quick,
                            None,
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.flag_filter = None;
                                state.criteria.unflagged_filter = false;
                                state.criteria.bif_only = false;
                                state.criteria.lifer_only = false;
                                state.criteria.protected_only = false;
                                state.criteria.recognition_filter = RecognitionFilter::All;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_triage_pill(
                            "triage-pick",
                            "入选".to_string(),
                            is_pick_quick,
                            Some(sem.pick),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.unflagged_filter = false;
                                state.criteria.flag_filter =
                                    if state.criteria.flag_filter == Some(Flag::Pick) {
                                        None
                                    } else {
                                        Some(Flag::Pick)
                                    };
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        )),
                )
                // BioCLIP 语义栏折叠开关（无视觉编码器插件时隐藏）
                .when(has_visual_embedder, |row| {
                    row.child({
                        let sem_active = state.semantic_bar_expanded
                            || !state.semantic_chips.is_empty()
                            || state.similarity_target.is_some()
                            || state.is_extracting_embeddings;
                        let sem_label = if !state.semantic_chips.is_empty() {
                            format!("语义 {}", state.semantic_chips.len())
                        } else if state.is_extracting_embeddings {
                            "提取中".to_string()
                        } else {
                            "语义".to_string()
                        };
                        h_flex()
                            .id("btn-semantic-bar")
                            .test_support()
                            .flex_shrink_0()
                            .h(px(24.))
                            .items_center()
                            .gap(px(3.))
                            .px_1p5()
                            .rounded(radius)
                            .cursor_pointer()
                            .text_xs()
                            .border(BORDER_WIDTH)
                            .when(sem_active, |d| {
                                d.bg(selection)
                                    .border_color(primary.opacity(0.5))
                                    .text_color(primary)
                                    .font_medium()
                            })
                            .when(!sem_active, |d| {
                                d.bg(popover)
                                    .border_color(border)
                                    .text_color(muted)
                                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new("展开 BioCLIP 语义行为筛选芯片、相似画面与向量提取")
                                    .build(window, cx)
                            })
                            .child(Icon::new(IconName::Sparkles).size(px(12.)))
                            .child(sem_label)
                            .on_click(cx.listener(|state, _, _, cx| {
                                state.semantic_bar_expanded = !state.semantic_bar_expanded;
                                cx.notify();
                            }))
                    })
                })
                // 高级筛选抽屉开关
                .child(
                    h_flex()
                        .id("btn-filter-expand")
                        .test_support()
                        .flex_shrink_0()
                        .h(px(24.))
                        .items_center()
                        .gap(px(3.))
                        .px_1p5()
                        .rounded(radius)
                        .cursor_pointer()
                        .text_xs()
                        .border(BORDER_WIDTH)
                        .when(is_expanded || has_filter, |d| {
                            d.bg(selection)
                                .border_color(primary.opacity(0.5))
                                .text_color(primary)
                                .font_medium()
                        })
                        .when(!is_expanded && !has_filter, |d| {
                            d.bg(popover)
                                .border_color(border)
                                .text_color(muted)
                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                        })
                        .tooltip(|window, cx| {
                            Tooltip::new("展开高级筛选抽屉（格式、星级、日期、物种、镜头、飞版、新种、保护物种）")
                                .build(window, cx)
                        })
                        .child(Icon::new(IconName::Funnel).size(px(12.)))
                        .child(filter_label)
                        .child(
                            Icon::new(if is_expanded {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .size(px(11.)),
                        )
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.filter_bar_expanded = !state.filter_bar_expanded;
                            cx.notify();
                        })),
                ),
        )
        // ── 右区：排序 + 升降序 + 堆叠速切 + 列数 ──
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .when_some(state.sort_select.clone(), |this, select| {
                    this.child(
                        Select::new(&select)
                            .small()
                            .w(px(104.))
                            .menu_width(px(148.)),
                    )
                })
                .child(
                    div()
                        .id("btn-sort-dir")
                        .test_support()
                        .flex_shrink_0()
                        .w(px(24.))
                        .h(px(24.))
                        .rounded(radius)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .bg(popover)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(move |window, cx| {
                            Tooltip::new(if sort_asc {
                                "当前升序（点击切降序）"
                            } else {
                                "当前降序（点击切升序）"
                            })
                            .build(window, cx)
                        })
                        .child(
                            Icon::new(if sort_asc {
                                IconName::ArrowUp
                            } else {
                                IconName::ArrowDown
                            })
                            .size(px(12.))
                            .text_color(fg),
                        )
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.sort_direction = match state.sort_direction {
                                SortDirection::Ascending => SortDirection::Descending,
                                SortDirection::Descending => SortDirection::Ascending,
                            };
                            state.recompute_pipeline();
                            cx.notify();
                        })),
                )
                .child(
                    h_flex()
                        .id("btn-stack-mode")
                        .test_support()
                        .flex_shrink_0()
                        .h(px(24.))
                        .items_center()
                        .gap(px(3.))
                        .px_1p5()
                        .rounded(radius)
                        .cursor_pointer()
                        .text_xs()
                        .border(BORDER_WIDTH)
                        .when(stack_active, |d| {
                            d.bg(selection)
                                .border_color(primary.opacity(0.5))
                                .text_color(primary)
                                .font_medium()
                        })
                        .when(!stack_active, |d| {
                            d.bg(popover)
                                .border_color(border)
                                .text_color(muted)
                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                        })
                        .tooltip(move |window, cx| Tooltip::new(stack_tip).build(window, cx))
                        .child(Icon::new(IconName::Layers).size(px(12.)))
                        .child(stack_label)
                        .on_click(cx.listener(|state, _, _, cx| {
                            let next = match state.app_config.stack_mode {
                                StackMode::None => StackMode::ByFileName,
                                StackMode::ByFileName => StackMode::ByTime,
                                StackMode::ByTime => StackMode::None,
                            };
                            state.set_stack_mode(next, cx);
                        })),
                )
                .when_some(state.grid_cols_select.clone(), |this, select| {
                    this.child(
                        Select::new(&select)
                            .small()
                            .w(px(68.))
                            .menu_width(px(96.)),
                    )
                }),
        )
}

fn render_media_dropdown(
    app: Entity<AppState>,
    label: &'static str,
    active: bool,
    is_open: bool,
    cx: &Context<AppState>,
) -> impl IntoElement {
    let theme = cx.theme();
    let border = theme.border;
    let popover = theme.popover;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let primary = theme.primary;
    let selection = theme.selection;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    let highlighted = active || is_open;

    let trigger = h_flex()
        .id("filter-media-dropdown")
        .test_support()
        .flex_shrink_0()
        .w(px(78.))
        .h(px(24.))
        .items_center()
        .justify_between()
        .gap_0p5()
        .px_1p5()
        .rounded(radius)
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(highlighted, |d| {
            d.bg(selection)
                .border_color(primary.opacity(0.5))
                .text_color(primary)
                .font_medium()
        })
        .when(!highlighted, |d| {
            d.bg(popover)
                .border_color(border)
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg))
        })
        .tooltip(|window, cx| {
            Tooltip::new("按媒体类型筛选（全部、照片、视频、录音）").build(window, cx)
        })
        .child(div().min_w(px(0.)).truncate().child(label))
        .child(
            Icon::new(if is_open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .size(px(11.))
            .text_color(if highlighted { primary } else { muted }),
        )
        .into_any_element();

    render_dropdown_popover(
        "popover-media-kind",
        Anchor::TopLeft,
        is_open,
        ShellMenuKind::Media,
        trigger,
        app,
        |app, _window, cx| {
            let cur_kind = app.read(cx).criteria.media_kind;
            let theme = cx.theme();
            let popover_bg = theme.popover;
            let border = theme.border;
            let radius_lg = theme.radius_lg;

            let opts = [
                ("media-opt-all", IconName::LayoutGrid, "全部媒体", None),
                (
                    "media-opt-image",
                    IconName::Image,
                    "照片",
                    Some(MediaKind::Image),
                ),
                (
                    "media-opt-video",
                    IconName::Film,
                    "视频",
                    Some(MediaKind::Video),
                ),
                (
                    "media-opt-audio",
                    IconName::AudioWaveform,
                    "录音",
                    Some(MediaKind::Audio),
                ),
            ];

            v_flex()
                .id("filter-media-menu")
                .w(px(136.))
                .p_1()
                .gap_0p5()
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .children(opts.into_iter().map(|(id, icon, text, kind)| {
                    let selected = cur_kind == kind;
                    let app_item = app.clone();
                    render_menu_row(id, icon, text, "", selected, false, cx, move |_, _, cx| {
                        app_item.update(cx, |state, cx| {
                            state.criteria.media_kind = kind;
                            state.close_shell_popovers();
                            state.recompute_pipeline();
                            cx.notify();
                        });
                    })
                }))
                .into_any_element()
        },
    )
}

/// 统一条件上下文条（28px，单行合流：地图点位过滤 / 相似画面检索 / 激活筛选芯片 / 清空全部）。
fn render_active_context_strip(
    state: &AppState,
    has_visual_embedder: bool,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let border = theme.border;
    let sidebar_bg = theme.sidebar;
    let popover = theme.popover;
    let selection = theme.selection;
    let primary = theme.primary;
    let primary_fg = theme.primary_foreground;
    let muted = theme.muted_foreground;
    let hover_bg = theme.accent;
    let fg = theme.foreground;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    let search_q = state.criteria.search_query.trim().to_string();
    let shown_count = state.display_order.len();
    let (cached, total) = state.cached_embedding_stats();
    let missing = total.saturating_sub(cached);
    let stale_count = if has_visual_embedder && !state.is_extracting_embeddings {
        state.stale_embedding_count()
    } else {
        0
    };

    h_flex()
        .id("active-context-strip")
        .test_support()
        .w_full()
        .h(px(28.))
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_1p5()
        .px_2()
        .bg(sidebar_bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_1p5()
                .overflow_x_hidden()
                // 2. 相似画面检索参考条
                .when_some(state.similarity_target.as_ref(), |this, target| {
                    let cur_thr = target.threshold;
                    let ref_name = target.display_name.clone();
                    this.child(
                        h_flex()
                            .id("similarity-active-banner")
                            .flex_shrink_0()
                            .h(px(22.))
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .rounded(radius)
                            .bg(selection)
                            .border(BORDER_WIDTH)
                            .border_color(primary.opacity(0.45))
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(12.))
                                    .text_color(primary),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(primary)
                                    .child(format!("相似：{ref_name}")),
                            )
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("{shown_count} 张")),
                            )
                            .children(
                                [
                                    ("sim-thr-55", "≥55%", 0.55_f32),
                                    ("sim-thr-70", "≥70%", 0.70_f32),
                                    ("sim-thr-80", "≥80%", 0.80_f32),
                                ]
                                .into_iter()
                                .map(|(id, label, thr)| {
                                    let active = (cur_thr - thr).abs() < 0.02;
                                    render_compact_strip_pill(
                                        id,
                                        label,
                                        active,
                                        cx,
                                        cx.listener(move |state, _, _, cx| {
                                            set_similarity_threshold(state, thr);
                                            cx.notify();
                                        }),
                                    )
                                }),
                            )
                            .when(missing > 0 && !state.is_extracting_embeddings, |row| {
                                row.child(
                                    div()
                                        .id("btn-sim-extract-missing")
                                        .h(px(18.))
                                        .px_1p5()
                                        .rounded(px(3.))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .bg(popover)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .text_xs()
                                        .text_color(fg)
                                        .hover(move |s| s.bg(hover_bg))
                                        .child(format!("补全向量 ({missing})"))
                                        .on_click(|_, window, cx| {
                                            window.dispatch_action(Box::new(ExtractEmbeddings), cx);
                                        }),
                                )
                            })
                            .child(
                                h_flex()
                                    .id("btn-exit-similarity")
                                    .flex_shrink_0()
                                    .h(px(18.))
                                    .items_center()
                                    .gap_0p5()
                                    .px_1p5()
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .bg(primary)
                                    .text_xs()
                                    .font_medium()
                                    .text_color(primary_fg)
                                    .child(
                                        Icon::new(IconName::X).size(px(11.)).text_color(primary_fg),
                                    )
                                    .child("退出")
                                    .on_click(cx.listener(|state, _, _, cx| {
                                        exit_similarity_search(state);
                                        cx.notify();
                                    })),
                            ),
                    )
                })
                // 3. 激活筛选芯片
                .when(!search_q.is_empty(), |this| {
                    this.child(active_chip(
                        "clear-search-chip",
                        format!("搜索: {search_q}"),
                        None,
                        None,
                        "清除搜索词",
                        cx,
                        cx.listener(|state, _, window, cx| {
                            state.clear_search_query(window, cx);
                        }),
                    ))
                })
                .when_some(state.criteria.media_kind, |this, kind| {
                    this.child(active_chip(
                        "clear-media-kind",
                        format!("类型: {}", media_kind_filter_label(kind)),
                        None,
                        Some(theme.primary),
                        "清除媒体类型筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.media_kind = None;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when_some(state.criteria.format_filter.clone(), |this, fmt| {
                    this.child(active_chip(
                        "clear-format",
                        format_filter_label(&fmt),
                        None,
                        None,
                        "清除格式筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.format_filter = None;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when_some(state.criteria.min_rating, |this, r| {
                    this.child(active_chip(
                        "clear-rating",
                        rating_filter_label(r).to_string(),
                        None,
                        Some(sem.rating),
                        "清除评分筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.min_rating = None;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when_some(state.criteria.flag_filter, |this, f| {
                    let tint = match f {
                        Flag::Pick => Some(sem.pick),
                        Flag::Reject => Some(sem.reject),
                    };
                    this.child(active_chip(
                        "clear-flag",
                        flag_filter_label(f).to_string(),
                        None,
                        tint,
                        "清除旗标筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.flag_filter = None;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(state.criteria.unflagged_filter, |this| {
                    this.child(active_chip(
                        "clear-unflagged",
                        "未标记".to_string(),
                        None,
                        None,
                        "清除未标记筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.unflagged_filter = false;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(
                    state.criteria.recognition_filter != RecognitionFilter::All,
                    |this| {
                        let rf = state.criteria.recognition_filter;
                        let tint = match rf {
                            RecognitionFilter::Confirmed => Some(sem.verified),
                            RecognitionFilter::NeedsReview
                            | RecognitionFilter::NeedsReviewSubject => Some(sem.review),
                            _ => None,
                        };
                        this.child(active_chip(
                            "clear-recog",
                            recognition_filter_label(rf).to_string(),
                            None,
                            tint,
                            "清除识别状态筛选",
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.recognition_filter = RecognitionFilter::All;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                    },
                )
                .when_some(state.criteria.color_label, |this, cl| {
                    if cl == ColorLabel::None {
                        this
                    } else {
                        this.child(active_chip(
                            "clear-color",
                            color_label_name(cl).to_string(),
                            color_label_swatch(cl),
                            None,
                            "清除色标筛选",
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.color_label = None;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                    }
                })
                .when(state.criteria.empty_source_only, |this| {
                    this.child(active_chip(
                        "clear-empty-source",
                        "空文件 (0B)".to_string(),
                        None,
                        Some(sem.reject),
                        "清除空文件筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.empty_source_only = false;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(is_bif_filter_active(&state.criteria), |this| {
                    this.child(active_chip(
                        "clear-bif-only",
                        "飞版 (BIF)".to_string(),
                        None,
                        Some(theme.primary),
                        "清除飞版筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.bif_only = false;
                            state
                                .criteria
                                .tag_filter
                                .retain(|t| t != photo_domain::TAG_KEY_IN_FLIGHT);
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(state.criteria.lifer_only, |this| {
                    this.child(active_chip(
                        "clear-lifer-only",
                        "仅新种".to_string(),
                        None,
                        Some(sem.rating),
                        "清除仅新种筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.lifer_only = false;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(state.criteria.protected_only, |this| {
                    this.child(active_chip(
                        "clear-protected-only",
                        "保护物种".to_string(),
                        None,
                        Some(sem.reject),
                        "清除保护物种筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.protected_only = false;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when_some(state.criteria.min_quality_score, |this, min_q| {
                    this.child(active_chip(
                        "clear-min-quality",
                        format!("画质 ≥ {min_q:.0}"),
                        None,
                        Some(sem.pick),
                        "清除最低画质筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.min_quality_score = None;
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(!state.criteria.lens_filter.is_empty(), |this| {
                    let text = multi_value_label("镜头", &state.criteria.lens_filter);
                    this.child(active_chip(
                        "clear-lens-filter",
                        text,
                        None,
                        None,
                        "清除镜头筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.lens_filter.clear();
                            if let Some(select) = state.lens_filter_select.clone() {
                                select.update(cx, |s, cx| s.clear_selection(cx));
                            }
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(!state.criteria.taxon_names.is_empty(), |this| {
                    let text = multi_value_label("物种", &state.criteria.taxon_names);
                    this.child(active_chip(
                        "clear-taxon-filter",
                        text,
                        None,
                        None,
                        "清除物种筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.taxon_names.clear();
                            if let Some(select) = state.species_filter_select.clone() {
                                select.update(cx, |s, cx| s.clear_selection(cx));
                            }
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(!state.criteria.date_filter.is_empty(), |this| {
                    let text = multi_value_label("拍摄日期", &state.criteria.date_filter);
                    this.child(active_chip(
                        "clear-date-filter",
                        text,
                        None,
                        None,
                        "清除拍摄日期筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.date_filter.clear();
                            if let Some(select) = state.date_filter_select.clone() {
                                select.update(cx, |s, cx| s.clear_selection(cx));
                            }
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(
                    state.criteria.date_from.is_some() || state.criteria.date_to.is_some(),
                    |this| {
                        let text = match (state.criteria.date_from, state.criteria.date_to) {
                            (Some(from), Some(to)) if from == to => {
                                format!("拍摄日期: {}", from.format("%Y-%m-%d"))
                            }
                            (Some(from), Some(to)) => {
                                format!(
                                    "拍摄日期: {} 至 {}",
                                    from.format("%Y-%m-%d"),
                                    to.format("%Y-%m-%d")
                                )
                            }
                            (Some(from), None) => {
                                format!("拍摄日期: {} 起", from.format("%Y-%m-%d"))
                            }
                            (None, Some(to)) => format!("拍摄日期: {} 止", to.format("%Y-%m-%d")),
                            (None, None) => String::new(),
                        };
                        this.child(active_chip(
                            "clear-date-range-filter",
                            text,
                            None,
                            None,
                            "清除拍摄日期范围筛选",
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.date_from = None;
                                state.criteria.date_to = None;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                    },
                )
                .when(!state.criteria.keyword_filter.is_empty(), |this| {
                    let text = multi_value_label("关键词", &state.criteria.keyword_filter);
                    this.child(active_chip(
                        "clear-keyword-filter",
                        text,
                        None,
                        None,
                        "清除关键词筛选",
                        cx,
                        cx.listener(|state, _, _, cx| {
                            state.criteria.keyword_filter.clear();
                            state.recompute_pipeline();
                            cx.notify();
                        }),
                    ))
                })
                .when(
                    state
                        .criteria
                        .tag_filter
                        .iter()
                        .any(|t| t != photo_domain::TAG_KEY_IN_FLIGHT),
                    |this| {
                        let visible_tags: Vec<String> = state
                            .criteria
                            .tag_filter
                            .iter()
                            .filter(|t| t.as_str() != photo_domain::TAG_KEY_IN_FLIGHT)
                            .cloned()
                            .collect();
                        let text = multi_value_label("标签", &visible_tags);
                        this.child(active_chip(
                            "clear-tag-filter",
                            text,
                            None,
                            None,
                            "清除标签筛选",
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state
                                    .criteria
                                    .tag_filter
                                    .retain(|t| t == photo_domain::TAG_KEY_IN_FLIGHT);
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                    },
                )
                .children(
                    state
                        .semantic_chips
                        .iter()
                        .copied()
                        .enumerate()
                        .map(|(i, chip)| {
                            active_chip(
                                match i {
                                    0 => "clear-sem-chip-0",
                                    1 => "clear-sem-chip-1",
                                    2 => "clear-sem-chip-2",
                                    3 => "clear-sem-chip-3",
                                    _ => "clear-sem-chip-more",
                                },
                                format!("语义: {}", chip.label()),
                                None,
                                Some(theme.primary),
                                "移除语义行为筛选",
                                cx,
                                cx.listener(move |state, _, _, cx| {
                                    state.toggle_semantic_chip(chip);
                                    cx.notify();
                                }),
                            )
                        }),
                )
                .when(stale_count > 0, |row| {
                    let amber = sem.removable_amber;
                    row.child(
                        h_flex()
                            .id("strip-stale-embedding-notice")
                            .flex_shrink_0()
                            .h(px(22.))
                            .items_center()
                            .gap_1p5()
                            .px_1p5()
                            .rounded(radius)
                            .bg(amber.opacity(0.12))
                            .border(BORDER_WIDTH)
                            .border_color(amber.opacity(0.45))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(amber)
                                    .child(format!("旧模型向量 {stale_count} 张不匹配")),
                            )
                            .child(
                                div()
                                    .id("btn-strip-reextract-stale")
                                    .test_support()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(3.))
                                    .border(BORDER_WIDTH)
                                    .border_color(amber.opacity(0.55))
                                    .bg(popover)
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(amber)
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|_state, _, _, cx| {
                                        let entity = cx.entity().clone();
                                        defer_entity_action(cx, entity, |entity, cx| {
                                            crate::state::engine_ops::start_extract_embeddings(
                                                entity, false, None, cx,
                                            );
                                        });
                                    }))
                                    .child("重提语义向量"),
                            ),
                    )
                }),
        )
        .child(
            div()
                .id("btn-clear-all-filters")
                .flex_shrink_0()
                .h(px(22.))
                .px_2()
                .rounded(radius)
                .flex()
                .items_center()
                .cursor_pointer()
                .text_xs()
                .text_color(muted)
                .hover(move |s| s.bg(hover_bg).text_color(fg))
                .child("清空全部")
                .on_click(cx.listener(|state, _, window, cx| {
                    clear_all_filters(state, window, cx);
                })),
        )
}

/// 可折叠 BioCLIP 语义行为快捷芯片条 + 一键「提取语义向量」（0.5px 边框，零 `·`）。
fn render_semantic_bar(state: &AppState, cx: &mut Context<AppState>) -> impl IntoElement {
    let theme = cx.theme();
    let border = theme.border;
    let sidebar_bg = theme.sidebar;
    let popover = theme.popover;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let primary = theme.primary;
    let selection = theme.selection;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    let (cached, total) = state.cached_embedding_stats();
    let has_selection = state.primary_selected_meta().is_some();
    let sim_active = state.similarity_target.is_some();
    let extracting = state.is_extracting_embeddings;
    let extract_done = state.embed_extract_done;
    let extract_total = state.embed_extract_total;
    let has_items = total > 0;
    let missing = total.saturating_sub(cached);
    let stale_count = state.stale_embedding_count();
    let amber = cx.theme().warning;

    let vec_status = if extracting {
        format!("提取向量 {extract_done}/{extract_total}")
    } else {
        format!("向量 {cached}/{total}")
    };

    h_flex()
        .id("semantic-quick-bar")
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_2()
        .gap_y_1()
        .px_3()
        .py_1()
        .bg(sidebar_bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        // 左区：行为 / 姿态 / 场景快捷芯片 + 相似画面
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(filter_group_label("行为场景", muted))
                .children(SemanticChip::ALL.into_iter().map(|chip| {
                    let active = state.semantic_chips.contains(&chip);
                    let id = match chip {
                        SemanticChip::InFlight => "sem-chip-bif",
                        SemanticChip::Flock => "sem-chip-flock",
                        SemanticChip::SharpFocus => "sem-chip-sharp",
                        SemanticChip::TelephotoCloseUp => "sem-chip-tele",
                        SemanticChip::WideHabitat => "sem-chip-wide",
                        SemanticChip::Backlit => "sem-chip-backlit",
                        SemanticChip::FeedingNesting => "sem-chip-feed",
                        SemanticChip::WaterWetland => "sem-chip-water",
                    };
                    render_filter_chip(
                        id,
                        chip.label(),
                        active,
                        cx,
                        cx.listener(move |state, _, _, cx| {
                            state.toggle_semantic_chip(chip);
                            cx.notify();
                        }),
                    )
                }))
                .child(hairline_v(border))
                .child(
                    h_flex()
                        .id("sem-chip-similar")
                        .flex_shrink_0()
                        .h(px(22.))
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded(radius)
                        .text_xs()
                        .border(BORDER_WIDTH)
                        .when(sim_active, |d| {
                            d.bg(selection)
                                .border_color(primary.opacity(0.6))
                                .text_color(primary)
                                .font_medium()
                                .cursor_pointer()
                        })
                        .when(!sim_active && has_selection, |d| {
                            d.bg(popover)
                                .border_color(border)
                                .text_color(fg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                        })
                        .when(!sim_active && !has_selection, |d| {
                            d.bg(popover)
                                .border_color(border)
                                .text_color(muted)
                                .opacity(0.55)
                        })
                        .tooltip(|window, cx| {
                            Tooltip::new("以当前选中照片为参考，基于 BioCLIP 向量查找相似画面")
                                .build(window, cx)
                        })
                        .child(Icon::new(IconName::Search).size(px(11.)))
                        .child("相似画面")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(FindSimilar), cx);
                        }),
                ),
        )
        // 右区：语义向量缓存计数 + 旧模型不匹配提示 + 一键「提取/重提语义向量」
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .when(stale_count > 0 && !extracting, |row| {
                    row.child(
                        h_flex()
                            .id("semantic-stale-notice")
                            .test_support()
                            .items_center()
                            .gap_1p5()
                            .px_1p5()
                            .h(px(22.))
                            .rounded(radius)
                            .bg(amber.opacity(0.12))
                            .border(BORDER_WIDTH)
                            .border_color(amber.opacity(0.45))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(amber)
                                    .child(format!("有 {stale_count} 张旧模型向量与当前模型不匹配")),
                            )
                            .child(
                                div()
                                    .id("btn-reextract-stale-embeddings")
                                    .test_support()
                                    .h(px(18.))
                                    .px_1p5()
                                    .rounded(px(3.))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .bg(popover)
                                    .border(BORDER_WIDTH)
                                    .border_color(amber.opacity(0.6))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(amber)
                                    .hover(move |s| s.bg(hover_bg))
                                    .child("重提语义向量")
                                    .on_click(cx.listener(|_state, _, _, cx| {
                                        let entity = cx.entity().clone();
                                        defer_entity_action(cx, entity, |entity, cx| {
                                            crate::state::engine_ops::start_extract_embeddings(
                                                entity, false, None, cx,
                                            );
                                        });
                                    })),
                            ),
                    )
                })
                .child(
                    div()
                        .font_family(mono)
                        .text_xs()
                        .text_color(muted)
                        .child(vec_status),
                )
                .when(extracting, |row| {
                    row.child(
                        div()
                            .id("btn-cancel-extract-emb")
                            .h(px(22.))
                            .px_2()
                            .rounded(radius)
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor_pointer()
                            .bg(popover)
                            .border(BORDER_WIDTH)
                            .border_color(border)
                            .text_xs()
                            .text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .child(Icon::new(IconName::X).size(px(11.)))
                            .child("取消")
                            .on_click(cx.listener(|state, _, _, cx| {
                                state
                                    .embed_extract_cancel
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                                cx.notify();
                            })),
                    )
                })
                .when(!extracting, |row| {
                    let btn_label = if missing > 0 {
                        format!("提取语义向量 ({missing})")
                    } else {
                        "提取语义向量".to_string()
                    };
                    let can_run = has_items && missing > 0 && !state.is_scanning;
                    row.child(
                        h_flex()
                            .id("btn-extract-embeddings")
                            .flex_shrink_0()
                            .h(px(22.))
                            .items_center()
                            .gap_1()
                            .px_2()
                            .rounded(radius)
                            .text_xs()
                            .border(BORDER_WIDTH)
                            .when(can_run, |d| {
                                d.bg(selection)
                                    .border_color(primary.opacity(0.55))
                                    .text_color(primary)
                                    .font_medium()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                            })
                            .when(!can_run, |d| {
                                d.bg(popover)
                                    .border_color(border)
                                    .text_color(muted)
                                    .opacity(0.55)
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new(
                                    "为当前目录尚未缓存向量的照片提取 BioCLIP 2.5 语义向量并持久化到 .pt/data.db",
                                )
                                .build(window, cx)
                            })
                            .child(Icon::new(IconName::Sparkles).size(px(11.)))
                            .child(btn_label)
                            .when(can_run, |d| {
                                d.on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(ExtractEmbeddings), cx);
                                })
                            }),
                    )
                }),
        )
}

/// 可展开内联高级筛选面板（紧凑 2 行，0.5px 边框）。
fn render_more_filters_panel(
    state: &AppState,
    has_filter: bool,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let caps = state.plugin_manager.capabilities();
    let has_any_recognition = caps.has_any_recognition;
    let has_quality_scorer = caps.has_point(photo_plugin::ExtensionPointId::CullQualityScorer);

    let theme = cx.theme();
    let border = theme.border;
    let sidebar_bg = theme.sidebar;
    let tab_bar = theme.tab_bar;
    let muted = theme.muted_foreground;
    let fg = theme.foreground;
    let hover_bg = theme.accent;
    let primary = theme.primary;
    let radius = theme.radius;

    v_flex()
        .w_full()
        .px_3()
        .py_2()
        .gap_2()
        .bg(sidebar_bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        // ── 展开第 1 行：格式 | 星级 | 旗标 | 识别状态 ──
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1p5()
                // 媒体类型
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(filter_group_label("类型", muted))
                        .child(render_filter_chip(
                            "more-media-all",
                            "全部",
                            state.criteria.media_kind.is_none(),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.media_kind = None;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "more-media-image",
                            "照片",
                            state.criteria.media_kind == Some(MediaKind::Image),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.media_kind = Some(MediaKind::Image);
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "more-media-video",
                            "视频",
                            state.criteria.media_kind == Some(MediaKind::Video),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.media_kind = Some(MediaKind::Video);
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "more-media-audio",
                            "录音",
                            state.criteria.media_kind == Some(MediaKind::Audio),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.media_kind = Some(MediaKind::Audio);
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        )),
                )
                .child(hairline_v(border))
                // 格式
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(filter_group_label("格式", muted))
                        .child(render_filter_chip(
                            "fmt-all",
                            "全部",
                            state.criteria.format_filter.is_none(),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.format_filter = None;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "fmt-jpeg",
                            "JPEG",
                            matches!(state.criteria.format_filter, Some(ImageFormat::Jpeg)),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.format_filter = Some(ImageFormat::Jpeg);
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "fmt-raw",
                            "RAW",
                            matches!(state.criteria.format_filter, Some(ImageFormat::Raw(_))),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.format_filter =
                                    Some(ImageFormat::Raw("RAW".to_string()));
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        )),
                )
                .child(hairline_v(border))
                // 星级（1★–5★ >=N 语义）
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(filter_group_label("星级", muted))
                        .child(render_filter_chip(
                            "rate-all",
                            "全部",
                            state.criteria.min_rating.is_none(),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.min_rating = None;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .children(
                            [
                                ("rate-1", "1★", Rating::One),
                                ("rate-2", "2★", Rating::Two),
                                ("rate-3", "3★", Rating::Three),
                                ("rate-4", "4★", Rating::Four),
                                ("rate-5", "5★", Rating::Five),
                            ]
                            .into_iter()
                            .map(|(id, label, r)| {
                                render_filter_chip(
                                    id,
                                    label,
                                    state.criteria.min_rating == Some(r),
                                    cx,
                                    cx.listener(move |state, _, _, cx| {
                                        state.criteria.min_rating =
                                            if state.criteria.min_rating == Some(r) {
                                                None
                                            } else {
                                                Some(r)
                                            };
                                        state.recompute_pipeline();
                                        cx.notify();
                                    }),
                                )
                            }),
                        ),
                )
                .child(hairline_v(border))
                // 旗标
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(filter_group_label("旗标", muted))
                        .child(render_filter_chip(
                            "flag-all",
                            "全部",
                            state.criteria.flag_filter.is_none()
                                && !state.criteria.unflagged_filter,
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.flag_filter = None;
                                state.criteria.unflagged_filter = false;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "flag-f-pick",
                            "入选",
                            state.criteria.flag_filter == Some(Flag::Pick),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.flag_filter = Some(Flag::Pick);
                                state.criteria.unflagged_filter = false;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "flag-f-reject",
                            "淘汰",
                            state.criteria.flag_filter == Some(Flag::Reject),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.flag_filter = Some(Flag::Reject);
                                state.criteria.unflagged_filter = false;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .child(render_filter_chip(
                            "flag-f-unflagged",
                            "未标记",
                            state.criteria.unflagged_filter,
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.flag_filter = None;
                                state.criteria.unflagged_filter = true;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        )),
                )
                .when(has_any_recognition, |row| {
                    row.child(hairline_v(border))
                        // 识别状态
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1()
                                .child(filter_group_label("识别", muted))
                                .children(
                                    [
                                        ("rec-all", "全部", RecognitionFilter::All),
                                        ("rec-confirmed", "已识别", RecognitionFilter::Confirmed),
                                        (
                                            "rec-needs-review",
                                            "待确认",
                                            RecognitionFilter::NeedsReview,
                                        ),
                                        (
                                            "rec-review-subj",
                                            "待复核",
                                            RecognitionFilter::NeedsReviewSubject,
                                        ),
                                        ("rec-unrec", "未检出", RecognitionFilter::Unrecognized),
                                        ("rec-notrec", "未识别", RecognitionFilter::NotRecognized),
                                    ]
                                    .into_iter()
                                    .map(|(id, label, rf)| {
                                        render_filter_chip(
                                            id,
                                            label,
                                            state.criteria.recognition_filter == rf,
                                            cx,
                                            cx.listener(move |state, _, _, cx| {
                                                if rf == RecognitionFilter::NeedsReviewSubject {
                                                    state.criteria.review_threshold = state
                                                        .app_config
                                                        .recognition_review_threshold;
                                                    state.criteria.review_gap_threshold = state
                                                        .app_config
                                                        .recognition_review_gap_threshold;
                                                }
                                                state.criteria.recognition_filter = rf;
                                                state.recompute_pipeline();
                                                cx.notify();
                                            }),
                                        )
                                    }),
                                ),
                        )
                }),
        )
        // ── 展开第 2 行：色标 | 物种多选 | 镜头多选 | 0B 空文件 | 重置 ──
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1p5()
                // 摄影五色标方片
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(filter_group_label("色标", muted))
                        .child(render_filter_chip(
                            "color-all",
                            "全部",
                            state.criteria.color_label.is_none(),
                            cx,
                            cx.listener(|state, _, _, cx| {
                                state.criteria.color_label = None;
                                state.recompute_pipeline();
                                cx.notify();
                            }),
                        ))
                        .children(
                            [
                                ("color-red", ColorLabel::Red, COLOR_LABEL_RED, "红色"),
                                (
                                    "color-yellow",
                                    ColorLabel::Yellow,
                                    COLOR_LABEL_YELLOW,
                                    "黄色",
                                ),
                                ("color-green", ColorLabel::Green, COLOR_LABEL_GREEN, "绿色"),
                                ("color-blue", ColorLabel::Blue, COLOR_LABEL_BLUE, "蓝色"),
                                (
                                    "color-purple",
                                    ColorLabel::Purple,
                                    COLOR_LABEL_PURPLE,
                                    "紫色",
                                ),
                            ]
                            .into_iter()
                            .map(|(id, cl, rgba, tip)| {
                                let active = state.criteria.color_label == Some(cl);
                                div()
                                    .id(id)
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(radius)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .border(BORDER_WIDTH)
                                    .border_color(if active { primary } else { border })
                                    .bg(if active {
                                        hex_to_hsla(rgba).opacity(0.18)
                                    } else {
                                        tab_bar
                                    })
                                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                                    .child(
                                        div()
                                            .w(px(12.))
                                            .h(px(12.))
                                            .rounded(px(2.))
                                            .bg(hex_to_hsla(rgba)),
                                    )
                                    .on_click(cx.listener(move |state, _, _, cx| {
                                        state.criteria.color_label =
                                            if state.criteria.color_label == Some(cl) {
                                                None
                                            } else {
                                                Some(cl)
                                            };
                                        state.recompute_pipeline();
                                        cx.notify();
                                    }))
                            }),
                        ),
                )
                .child(hairline_v(border))
                // 拍摄日期可搜索多选下拉
                .when_some(state.date_filter_select.clone(), |this, select| {
                    this.child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(filter_group_label("日期", muted))
                            .child(
                                h_flex()
                                    .w(px(156.))
                                    .h(px(24.))
                                    .items_center()
                                    .px_1()
                                    .rounded(radius)
                                    .bg(tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(border)
                                    .child(
                                        Combobox::new(&select)
                                            .appearance(false)
                                            .placeholder("全部日期")
                                            .menu_width(px(200.))
                                            .menu_max_h(px(300.))
                                            .search_placeholder("搜索拍摄日期…")
                                            .cleanable(true),
                                    ),
                            ),
                    )
                })
                // 物种可搜索多选下拉
                .when(has_any_recognition, |row| {
                    row.when_some(state.species_filter_select.clone(), |this, select| {
                        this.child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(filter_group_label("物种", muted))
                                .child(
                                    h_flex()
                                        .w(px(176.))
                                        .h(px(24.))
                                        .items_center()
                                        .px_1()
                                        .rounded(radius)
                                        .bg(tab_bar)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .child(
                                            Combobox::new(&select)
                                                .appearance(false)
                                                .placeholder("全部物种")
                                                .menu_width(px(280.))
                                                .menu_max_h(px(300.))
                                                .search_placeholder("搜索物种…")
                                                .cleanable(true),
                                        ),
                                ),
                        )
                    })
                })
                // 镜头可搜索多选下拉
                .when_some(state.lens_filter_select.clone(), |this, select| {
                    this.child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(filter_group_label("镜头", muted))
                            .child(
                                h_flex()
                                    .w(px(176.))
                                    .h(px(24.))
                                    .items_center()
                                    .px_1()
                                    .rounded(radius)
                                    .bg(tab_bar)
                                    .border(BORDER_WIDTH)
                                    .border_color(border)
                                    .child(
                                        Combobox::new(&select)
                                            .appearance(false)
                                            .placeholder("全部镜头")
                                            .menu_width(px(280.))
                                            .menu_max_h(px(300.))
                                            .search_placeholder("搜索镜头…")
                                            .cleanable(true),
                                    ),
                            ),
                    )
                })
                // AI 画质门槛 + 飞版（BIF）筛选 + 动态自动标签（Top-10）
                .when_some(
                    {
                        let bif_active = is_bif_filter_active(&state.criteria);
                        let show_bif_chip = state.has_extension_binding(
                            photo_plugin::ExtensionPointId::RecognizeImageTagger,
                            "namespace",
                            "pose",
                        ) || bif_active;
                        let atlas_enabled = state.has_extension_binding(
                            photo_plugin::ExtensionPointId::UiCenterView,
                            "view_id",
                            "species_atlas",
                        );
                        let show_quality_row =
                            has_quality_scorer || state.criteria.min_quality_score.is_some();
                        let show_lifer_chip = atlas_enabled || state.criteria.lifer_only;
                        let show_protected_chip = atlas_enabled || state.criteria.protected_only;
                        (show_quality_row
                            || show_bif_chip
                            || show_lifer_chip
                            || show_protected_chip)
                            .then(|| {
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .when(show_quality_row, |row| {
                                        row.child(filter_group_label("画质", muted))
                                            .child(render_filter_chip(
                                                "qual-all",
                                                "全部",
                                                state.criteria.min_quality_score.is_none(),
                                                cx,
                                                cx.listener(|state, _, _, cx| {
                                                    state.criteria.min_quality_score = None;
                                                    state.recompute_pipeline();
                                                    cx.notify();
                                                }),
                                            ))
                                            .children(
                                                [
                                                    ("qual-50", "≥ 50", 50.0_f32),
                                                    ("qual-65", "≥ 65", 65.0_f32),
                                                    ("qual-80", "≥ 80", 80.0_f32),
                                                ]
                                                .into_iter()
                                                .map(|(id, label, thr)| {
                                                    let active = state
                                                        .criteria
                                                        .min_quality_score
                                                        .is_some_and(|v| (v - thr).abs() < 0.5);
                                                    render_filter_chip(
                                                        id,
                                                        label,
                                                        active,
                                                        cx,
                                                        cx.listener(move |state, _, _, cx| {
                                                            state.criteria.min_quality_score =
                                                                if active {
                                                                    None
                                                                } else {
                                                                    Some(thr)
                                                                };
                                                            state.recompute_pipeline();
                                                            cx.notify();
                                                        }),
                                                    )
                                                }),
                                            )
                                    })
                                    .when(show_bif_chip, |row| {
                                        row.child(render_filter_chip(
                                            "bif-only-chip",
                                            "仅飞版 (BIF)",
                                            bif_active,
                                            cx,
                                            cx.listener(|state, _, _, cx| {
                                                toggle_bif_filter(&mut state.criteria);
                                                state.recompute_pipeline();
                                                cx.notify();
                                            }),
                                        ))
                                    })
                                    .when(show_lifer_chip, |row| {
                                        row.child(render_filter_chip(
                                            "lifer-only-chip",
                                            "仅新种",
                                            state.criteria.lifer_only,
                                            cx,
                                            cx.listener(|state, _, _, cx| {
                                                state.criteria.lifer_only =
                                                    !state.criteria.lifer_only;
                                                state.recompute_pipeline();
                                                cx.notify();
                                            }),
                                        ))
                                    })
                                    .when(show_protected_chip, |row| {
                                        row.child(render_filter_chip(
                                            "protected-only-chip",
                                            "保护物种",
                                            state.criteria.protected_only,
                                            cx,
                                            cx.listener(|state, _, _, cx| {
                                                state.criteria.protected_only =
                                                    !state.criteria.protected_only;
                                                state.recompute_pipeline();
                                                cx.notify();
                                            }),
                                        ))
                                    })
                            })
                    },
                    |row, group| row.child(hairline_v(border)).child(group),
                )
                .children({
                    let show_bif_chip = state.has_extension_binding(
                        photo_plugin::ExtensionPointId::RecognizeImageTagger,
                        "namespace",
                        "pose",
                    ) || is_bif_filter_active(&state.criteria);
                    let mut counts: std::collections::HashMap<String, (String, usize)> =
                        std::collections::HashMap::new();
                    for m in &state.items {
                        for tag in state.visible_auto_tags_for(m) {
                            // 飞版芯片已在左侧统一展示，此处不再重复渲染 `pose:in_flight` 芯片
                            if show_bif_chip && tag.tag_key == photo_domain::TAG_KEY_IN_FLIGHT {
                                continue;
                            }
                            let entry = counts
                                .entry(tag.tag_key.clone())
                                .or_insert_with(|| (tag.label.clone(), 0));
                            entry.1 += 1;
                        }
                    }
                    let mut top_tags: Vec<(String, String, usize)> = counts
                        .into_iter()
                        .map(|(k, (label, cnt))| (k, label, cnt))
                        .collect();
                    top_tags.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
                    top_tags.truncate(10);
                    if top_tags.is_empty() {
                        Vec::<AnyElement>::new()
                    } else {
                        vec![
                            hairline_v(border).into_any_element(),
                            h_flex()
                                .items_center()
                                .flex_wrap()
                                .gap_1()
                                .child(filter_group_label("标签", muted))
                                .children(top_tags.into_iter().enumerate().map(
                                    |(i, (tag_key, label, count))| {
                                        let active =
                                            state.criteria.tag_filter.iter().any(|k| k == &tag_key);
                                        let key_toggle = tag_key.clone();
                                        render_filter_chip(
                                            SharedString::from(format!("tag-filter-chip-{i}")),
                                            SharedString::from(format!("{label} {count}")),
                                            active,
                                            cx,
                                            cx.listener(move |state, _, _, cx| {
                                                if let Some(pos) = state
                                                    .criteria
                                                    .tag_filter
                                                    .iter()
                                                    .position(|k| k == &key_toggle)
                                                {
                                                    state.criteria.tag_filter.remove(pos);
                                                } else {
                                                    state
                                                        .criteria
                                                        .tag_filter
                                                        .push(key_toggle.clone());
                                                }
                                                state.recompute_pipeline();
                                                cx.notify();
                                            }),
                                        )
                                    },
                                ))
                                .into_any_element(),
                        ]
                    }
                })
                .child(hairline_v(border))
                // 0B 空文件开关
                .child(render_filter_chip(
                    "empty-source-only",
                    "仅 0B 空文件",
                    state.criteria.empty_source_only,
                    cx,
                    cx.listener(|state, _, _, cx| {
                        state.criteria.empty_source_only = !state.criteria.empty_source_only;
                        state.recompute_pipeline();
                        cx.notify();
                    }),
                ))
                // 重置全部按钮
                .when(has_filter, |this| {
                    this.child(
                        div()
                            .id("btn-reset-filters")
                            .h(px(22.))
                            .px_2()
                            .rounded(radius)
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(fg))
                            .child("重置全部筛选")
                            .on_click(cx.listener(|state, _, window, cx| {
                                clear_all_filters(state, window, cx);
                            })),
                    )
                }),
        )
}

#[derive(Clone)]
struct PluginBarAction {
    action: photo_plugin::BoundAction,
    icon: IconName,
    label: String,
    shortcut: String,
    priority: i32,
    disabled: bool,
    checked: bool,
}

/// Row 2：独立左对齐动作栏（34px，紧贴筛选栏下方，底 0.5px 发丝线）。
///
/// - 本地可写目录：三级收敛（核心直出 + 3 领域分组菜单 + 插件动作 + 重扫 + 确定性溢出桶 `⋯`），在 `1366×768` 双栏全开（`828px`）下零裁切；
/// - 窄视口（`< 700px` 中央净宽）按优先级将低优组折叠进 `[⋯]` 浮层；
/// - 可移动存储卡（SD/CF）保持只读安全栏：`仅 JPEG / 含 RAW` + `仅本层 / 含子目录` + `导入…`。
fn render_action_row(
    state: &AppState,
    app: Entity<AppState>,
    on_removable: bool,
    center_stage_width: f32,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let bg = theme.background;
    let border = theme.border;
    let tab_bar = theme.tab_bar;
    let primary = theme.primary;
    let selection = theme.selection;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    let selected_count = state.selected_indices.len();
    let has_dir = state.current_dir.is_some();
    let is_scanning = state.is_scanning;

    let caps = state.plugin_manager.capabilities();
    let has_external_cull_actions = caps
        .actions_for(photo_plugin::ActionGroupId::GridCullMenu)
        .into_iter()
        .any(|a| {
            state.evaluate_visible_when(a.decl.visible_when.as_deref(), false)
                && crate::views::plugin_ui::resolved_action_presentation(state, a, cx)
                    .is_none_or(|p| p.visible != Some(false))
        });
    let has_cull_items = caps.has_image_taggers || has_external_cull_actions;

    let del_label = if selected_count > 1 {
        format!("删除 {selected_count}")
    } else {
        "删除".to_string()
    };

    let bar_plugin_actions: Vec<PluginBarAction> = caps
        .actions_for(photo_plugin::ActionGroupId::GridActionBar)
        .into_iter()
        .filter(|a| state.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
        .filter_map(|a| {
            let pres = crate::views::plugin_ui::resolved_action_presentation(state, a, cx);
            if pres.as_ref().is_some_and(|p| p.visible == Some(false)) {
                return None;
            }
            let base_label = pres
                .as_ref()
                .and_then(|p| p.label.clone())
                .unwrap_or_else(|| a.decl.label.clone());
            let label = match pres
                .as_ref()
                .and_then(|p| p.badge_text.as_deref())
                .map(str::trim)
                .filter(|b| !b.is_empty())
            {
                Some(b) => format!("{base_label} ({b})"),
                None => base_label,
            };
            let disabled = state
                .evaluate_action_when_reason(a.decl.effective_enable_when(), false)
                .is_some()
                || pres
                    .as_ref()
                    .is_some_and(|p| p.enabled == Some(false) || p.busy == Some(true));
            let checked = pres.as_ref().is_some_and(|p| p.checked == Some(true))
                || a.decl.popover_slot.as_deref().is_some_and(|ps| {
                    state.active_plugin_popover.as_ref().is_some_and(|p| {
                        p.plugin_id == a.plugin_id
                            && p.slot_id == ps
                            && p.placement == crate::state::PluginPopoverPlacement::GridBar
                    })
                });
            Some(PluginBarAction {
                icon: crate::views::plugin_ui::map_plugin_icon(a.decl.icon.as_deref()),
                shortcut: a.decl.shortcut.clone().unwrap_or_default(),
                priority: a.decl.priority.unwrap_or(5),
                label,
                disabled,
                checked,
                action: (*a).clone(),
            })
        })
        .collect();
    let has_overflow_plugin_actions = caps
        .actions_for(photo_plugin::ActionGroupId::GridOverflow)
        .into_iter()
        .any(|a| {
            state.evaluate_visible_when(a.decl.visible_when.as_deref(), false)
                && crate::views::plugin_ui::resolved_action_presentation(state, a, cx)
                    .is_none_or(|p| p.visible != Some(false))
        });

    // 单帧确定性宽度预算与溢出分配（仅在本地可写模式启用）
    let mut specs = action_bar_secondary_specs(has_cull_items);
    let builtin_spec_count = specs.len();
    for (i, act) in bar_plugin_actions.iter().enumerate() {
        let est_width = (34.0 + act.label.chars().count() as f32 * 13.0).max(64.0);
        specs.push(ActionBarItemSpec {
            id: SharedString::from(format!(
                "plugin-bar-{}-{}-{i}",
                act.action.plugin_id, act.action.decl.id
            )),
            label: SharedString::from(act.label.clone()),
            priority: act.priority,
            est_width,
        });
    }
    let (visible_secondary, overflow_secondary) = if on_removable {
        (Vec::new(), Vec::new())
    } else {
        let del_w = if selected_count > 1 { 74.0 } else { 56.0 };
        let core_w = 56.0 + 56.0 + del_w + 10.0 + 28.0;
        let selected_badge_w = if selected_count > 0 { 66.0 } else { 0.0 };
        let raw_budget = (center_stage_width - core_w - selected_badge_w).max(0.0);
        let (vis, ovf) = partition_overflow_items(raw_budget, &specs);
        if ovf.is_empty() && !has_overflow_plugin_actions {
            (vis, ovf)
        } else {
            partition_overflow_items((raw_budget - 36.0).max(0.0), &specs)
        }
    };

    let visible_ids: Vec<&'static str> = visible_secondary
        .iter()
        .copied()
        .filter(|&idx| idx < builtin_spec_count)
        .filter_map(|idx| specs.get(idx).map(|s| s.id.as_ref()))
        .map(|s| match s {
            "cull" => "cull",
            "organize" => "organize",
            "export" => "export",
            _ => "rescan",
        })
        .collect();
    let visible_bar_plugins: Vec<PluginBarAction> = visible_secondary
        .iter()
        .copied()
        .filter(|&idx| idx >= builtin_spec_count)
        .filter_map(|idx| bar_plugin_actions.get(idx - builtin_spec_count).cloned())
        .collect();
    let overflow_ids: Vec<&'static str> = overflow_secondary
        .iter()
        .copied()
        .filter(|&idx| idx < builtin_spec_count)
        .filter_map(|idx| specs.get(idx).map(|s| s.id.as_ref()))
        .map(|s| match s {
            "cull" => "cull",
            "organize" => "organize",
            "export" => "export",
            _ => "rescan",
        })
        .collect();
    let overflow_bar_plugin_keys: Vec<(String, String)> = overflow_secondary
        .iter()
        .copied()
        .filter(|&idx| idx >= builtin_spec_count)
        .filter_map(|idx| {
            bar_plugin_actions
                .get(idx - builtin_spec_count)
                .map(|a| (a.action.plugin_id.clone(), a.action.decl.id.clone()))
        })
        .collect();
    let show_overflow_menu = !overflow_ids.is_empty()
        || !overflow_bar_plugin_keys.is_empty()
        || has_overflow_plugin_actions;

    let show_cull = has_cull_items && visible_ids.contains(&"cull");
    let show_organize = visible_ids.contains(&"organize");
    let show_export = visible_ids.contains(&"export");
    let show_rescan = visible_ids.contains(&"rescan");

    let skip_raw = state.scan_skip_raw || state.app_config.skip_raw_on_removable;
    let recursive = state.scan_recursive;
    let current_dir = state.current_dir.clone();
    let import_src = current_removable_import_source(state);

    h_flex()
        .id("grid-action-bar")
        .test_support()
        .w_full()
        .h(px(34.))
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_1p5()
        .px_2p5()
        .bg(bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .justify_start()
                .gap_1p5()
                // 1. 核心直出：入选 (P) / 淘汰 (X) / 删除 (Del)
                .child(action_button(
                    "act-flag-pick",
                    IconName::Check,
                    "入选".to_string(),
                    selected_count == 0,
                    false,
                    Some(sem.pick),
                    "标记选中照片为入选 (P)",
                    cx,
                    |_, window, cx| {
                        window.dispatch_action(Box::new(SetFlagPick), cx);
                    },
                ))
                .child(action_button(
                    "act-flag-reject",
                    IconName::X,
                    "淘汰".to_string(),
                    selected_count == 0,
                    false,
                    Some(sem.reject),
                    "标记选中照片为淘汰 (X)",
                    cx,
                    |_, window, cx| {
                        window.dispatch_action(Box::new(SetFlagReject), cx);
                    },
                ))
                .when(!on_removable, |this| {
                    this.child(action_button(
                        "act-delete",
                        IconName::Trash,
                        del_label,
                        selected_count == 0,
                        false,
                        Some(sem.reject),
                        "将选中照片移至回收站 (Delete)",
                        cx,
                        |_, window, cx| {
                            window.dispatch_action(Box::new(Delete), cx);
                        },
                    ))
                    .child(hairline_v(border))
                })
                // 3. 本地可写模式：三大领域分组菜单 + 插件动作 + 重扫 + 溢出桶 `⋯`
                .when(!on_removable && show_cull, |this| {
                    this.child(render_cull_group_menu(
                        app.clone(),
                        state.cull_menu_open,
                        cx,
                    ))
                })
                .when(!on_removable && show_organize, |this| {
                    this.child(render_organize_group_menu(
                        app.clone(),
                        state.organize_menu_open,
                        cx,
                    ))
                })
                .when(!on_removable && show_export, |this| {
                    this.child(render_export_group_menu(
                        app.clone(),
                        state.export_menu_open,
                        cx,
                    ))
                })
                .when(!on_removable && !visible_bar_plugins.is_empty(), |this| {
                    this.children(visible_bar_plugins.into_iter().enumerate().map(|(i, act)| {
                        let btn_id = SharedString::from(format!(
                            "act-plugin-{}-{}-{i}",
                            act.action.plugin_id, act.action.decl.id
                        ));
                        let anchor_id = btn_id.to_string();
                        let bound = act.action.clone();
                        let tip = if act.shortcut.is_empty() {
                            act.label.clone()
                        } else {
                            format!("{} ({})", act.label, act.shortcut)
                        };
                        let is_primary =
                            act.action.decl.effective_variant() == "primary" || act.checked;
                        action_button(
                            btn_id,
                            act.icon,
                            act.label,
                            act.disabled,
                            is_primary,
                            act.checked.then_some(primary),
                            tip,
                            cx,
                            cx.listener(move |state, _, _, cx| {
                                crate::views::plugin_ui::dispatch_bound_action(
                                    state,
                                    &bound,
                                    &anchor_id,
                                    crate::state::PluginPopoverPlacement::GridBar,
                                    cx,
                                );
                            }),
                        )
                    }))
                })
                .when(on_removable || show_rescan, |this| {
                    this.child(action_button(
                        "act-rescan",
                        IconName::RefreshCw,
                        "重扫".to_string(),
                        !has_dir || is_scanning,
                        false,
                        None,
                        "重新扫描当前目录 (F5)",
                        cx,
                        |_, window, cx| {
                            window.dispatch_action(Box::new(Rescan), cx);
                        },
                    ))
                })
                .when(!on_removable && show_overflow_menu, |this| {
                    this.child(render_overflow_group_menu(
                        app,
                        state.overflow_menu_open,
                        overflow_ids,
                        overflow_bar_plugin_keys,
                        cx,
                    ))
                })
                // 4. 可移动存储卡只读保护模式：仅 JPEG / 含 RAW + 仅本层 / 含子目录 + 导入…
                .when(on_removable, |this| {
                    let dir_jpeg = current_dir.clone();
                    let dir_raw = current_dir.clone();
                    let dir_flat = current_dir.clone();
                    let dir_rec = current_dir.clone();
                    this.child(hairline_v(border))
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .p(px(2.))
                                .gap(px(2.))
                                .rounded(radius)
                                .bg(tab_bar)
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .child(sd_seg_item(
                                    "act-sd-jpeg-only",
                                    "仅 JPEG",
                                    skip_raw,
                                    cx,
                                    cx.listener(move |state, _, _, cx| {
                                        if state.app_config.skip_raw_on_removable
                                            && state.scan_skip_raw
                                        {
                                            return;
                                        }
                                        state.app_config.skip_raw_on_removable = true;
                                        state.save_config();
                                        let rec = state.scan_recursive;
                                        if let Some(dir) = dir_jpeg.clone() {
                                            let entity = cx.entity().clone();
                                            defer_entity_action(cx, entity, move |entity, cx| {
                                                start_scan(entity, dir, rec, cx);
                                            });
                                        }
                                    }),
                                ))
                                .child(sd_seg_item(
                                    "act-sd-with-raw",
                                    "含 RAW",
                                    !skip_raw,
                                    cx,
                                    cx.listener(move |state, _, _, cx| {
                                        if !state.app_config.skip_raw_on_removable
                                            && !state.scan_skip_raw
                                        {
                                            return;
                                        }
                                        state.app_config.skip_raw_on_removable = false;
                                        state.save_config();
                                        let rec = state.scan_recursive;
                                        if let Some(dir) = dir_raw.clone() {
                                            let entity = cx.entity().clone();
                                            defer_entity_action(cx, entity, move |entity, cx| {
                                                start_scan(entity, dir, rec, cx);
                                            });
                                        }
                                    }),
                                )),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .p(px(2.))
                                .gap(px(2.))
                                .rounded(radius)
                                .bg(tab_bar)
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .child(sd_seg_item(
                                    "act-sd-flat",
                                    "仅本层",
                                    !recursive,
                                    cx,
                                    cx.listener(move |state, _, _, cx| {
                                        if !state.scan_recursive {
                                            return;
                                        }
                                        state.app_config.include_subdirectories = false;
                                        state.scan_recursive = false;
                                        state.save_config();
                                        if let Some(dir) = dir_flat.clone() {
                                            let entity = cx.entity().clone();
                                            defer_entity_action(cx, entity, move |entity, cx| {
                                                start_scan(entity, dir, false, cx);
                                            });
                                        }
                                    }),
                                ))
                                .child(sd_seg_item(
                                    "act-sd-recursive",
                                    "含子目录",
                                    recursive,
                                    cx,
                                    cx.listener(move |state, _, _, cx| {
                                        if state.scan_recursive {
                                            return;
                                        }
                                        state.app_config.include_subdirectories = true;
                                        state.scan_recursive = true;
                                        state.save_config();
                                        if let Some(dir) = dir_rec.clone() {
                                            let entity = cx.entity().clone();
                                            defer_entity_action(cx, entity, move |entity, cx| {
                                                start_scan(entity, dir, true, cx);
                                            });
                                        }
                                    }),
                                )),
                        )
                        .child(action_button(
                            "act-sd-import",
                            IconName::Download,
                            "导入…".to_string(),
                            false,
                            true,
                            None,
                            "从当前存储卡打开导入工作区 (Ctrl+Shift+I)",
                            cx,
                            cx.listener(move |_state, _, window, cx| {
                                let entity = cx.entity().clone();
                                let src = import_src.clone();
                                window.defer(cx, move |window, cx| {
                                    open_import_from(entity, src, None, window, cx);
                                });
                            }),
                        ))
                }),
        )
        // 5. 右对齐紧凑选中计数（非零时显现，永不裁切）
        .when(selected_count > 0, |this| {
            this.child(
                div()
                    .id("act-selected-count")
                    .test_support()
                    .flex_shrink_0()
                    .h(px(22.))
                    .px_1p5()
                    .rounded(radius)
                    .bg(selection)
                    .border(BORDER_WIDTH)
                    .border_color(primary.opacity(0.35))
                    .flex()
                    .items_center()
                    .font_family(mono)
                    .text_xs()
                    .font_medium()
                    .text_color(primary)
                    .child(format!("已选 {selected_count}")),
            )
        })
}

fn action_bar_secondary_specs(include_cull: bool) -> Vec<ActionBarItemSpec> {
    let mut specs = Vec::with_capacity(4);
    if include_cull {
        specs.push(ActionBarItemSpec {
            id: "cull".into(),
            label: "初筛与查重".into(),
            priority: 40,
            est_width: 112.0,
        });
    }
    specs.push(ActionBarItemSpec {
        id: "organize".into(),
        label: "整理与批处理".into(),
        priority: 20,
        est_width: 124.0,
    });
    specs.push(ActionBarItemSpec {
        id: "export".into(),
        label: "导出与互通".into(),
        priority: 30,
        est_width: 112.0,
    });
    specs.push(ActionBarItemSpec {
        id: "rescan".into(),
        label: "重扫".into(),
        priority: 10,
        est_width: 62.0,
    });
    specs
}

fn render_cull_group_menu(
    app: Entity<AppState>,
    is_open: bool,
    cx: &Context<AppState>,
) -> impl IntoElement {
    let trigger = render_group_trigger(
        "action-group-cull",
        IconName::Sparkles,
        "初筛与查重",
        is_open,
        "连拍选优、AI 智能初筛、近重复检测与画质评估",
        cx,
    );

    render_dropdown_popover(
        "popover-action-cull",
        Anchor::TopLeft,
        is_open,
        ShellMenuKind::Cull,
        trigger,
        app,
        |app, _window, cx| {
            let theme = cx.theme();
            let popover_bg = theme.popover;
            let border = theme.border;
            let radius_lg = theme.radius_lg;

            v_flex()
                .id("menu-action-cull")
                .w(px(220.))
                .p_1()
                .gap_0p5()
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .children(render_cull_menu_items(&app, "cull", cx))
                .into_any_element()
        },
    )
}

fn render_organize_group_menu(
    app: Entity<AppState>,
    is_open: bool,
    cx: &Context<AppState>,
) -> impl IntoElement {
    let trigger = render_group_trigger(
        "action-group-organize",
        IconName::Layers,
        "整理与批处理",
        is_open,
        "批量重命名、保存到电脑面板与左侧批处理工作台",
        cx,
    );

    render_dropdown_popover(
        "popover-action-organize",
        Anchor::TopLeft,
        is_open,
        ShellMenuKind::Organize,
        trigger,
        app,
        |app, _window, cx| {
            let theme = cx.theme();
            let popover_bg = theme.popover;
            let border = theme.border;
            let radius_lg = theme.radius_lg;

            v_flex()
                .id("menu-action-organize")
                .w(px(216.))
                .p_1()
                .gap_0p5()
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .children(render_organize_menu_items(&app, "org", cx))
                .into_any_element()
        },
    )
}

fn render_export_group_menu(
    app: Entity<AppState>,
    is_open: bool,
    cx: &Context<AppState>,
) -> impl IntoElement {
    let trigger = render_group_trigger(
        "action-group-export",
        IconName::ExternalLink,
        "导出与互通",
        is_open,
        "导出照片、出图工坊、归档导出、XMP 旁车与观鸟记录",
        cx,
    );

    render_dropdown_popover(
        "popover-action-export",
        Anchor::TopLeft,
        is_open,
        ShellMenuKind::Export,
        trigger,
        app,
        |app, _window, cx| {
            let theme = cx.theme();
            let popover_bg = theme.popover;
            let border = theme.border;
            let radius_lg = theme.radius_lg;

            v_flex()
                .id("menu-action-export")
                .w(px(272.))
                .p_1()
                .gap_0p5()
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .children(render_export_menu_items(&app, "exp", cx))
                .into_any_element()
        },
    )
}

fn render_overflow_group_menu(
    app: Entity<AppState>,
    is_open: bool,
    overflow_ids: Vec<&'static str>,
    overflow_bar_plugin_keys: Vec<(String, String)>,
    cx: &Context<AppState>,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let hover_bg = theme.accent;
    let selection = theme.selection;
    let primary = theme.primary;
    let radius = theme.radius;

    let trigger = h_flex()
        .id("action-group-overflow")
        .test_support()
        .flex_shrink_0()
        .w(px(28.))
        .h(px(24.))
        .items_center()
        .justify_center()
        .rounded(radius)
        .cursor_pointer()
        .border(BORDER_WIDTH)
        .when(is_open, |d| {
            d.bg(selection)
                .border_color(primary.opacity(0.5))
                .text_color(primary)
        })
        .when(!is_open, |d| {
            d.bg(popover)
                .border_color(border)
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg))
        })
        .tooltip(|window, cx| Tooltip::new("更多动作（窗口较窄时自动收纳于此）").build(window, cx))
        .child(
            Icon::new(IconName::Ellipsis)
                .size(px(13.))
                .text_color(if is_open { primary } else { muted }),
        )
        .into_any_element();

    render_dropdown_popover(
        "popover-action-overflow",
        Anchor::TopRight,
        is_open,
        ShellMenuKind::Overflow,
        trigger,
        app,
        move |app, _window, cx| {
            let theme = cx.theme();
            let popover_bg = theme.popover;
            let border = theme.border;
            let muted = theme.muted_foreground;
            let radius_lg = theme.radius_lg;

            let (has_dir, is_scanning, ext_overflow_actions) = {
                let s = app.read(cx);
                let caps = s.plugin_manager.capabilities();
                let mut ext: Vec<(
                    String,
                    String,
                    Option<String>,
                    IconName,
                    String,
                    String,
                    bool,
                )> = caps
                    .actions_for(photo_plugin::ActionGroupId::GridActionBar)
                    .into_iter()
                    .filter(|a| {
                        overflow_bar_plugin_keys
                            .iter()
                            .any(|(pid, aid)| pid == &a.plugin_id && aid == &a.decl.id)
                    })
                    .chain(
                        caps.actions_for(photo_plugin::ActionGroupId::GridOverflow)
                            .into_iter(),
                    )
                    .filter(|a| s.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
                    .map(|a| {
                        (
                            a.plugin_id.clone(),
                            a.decl.id.clone(),
                            a.decl.command.clone(),
                            crate::views::plugin_ui::map_plugin_icon(a.decl.icon.as_deref()),
                            a.decl.label.clone(),
                            a.decl.shortcut.clone().unwrap_or_default(),
                            !s.evaluate_action_when(a.decl.effective_enable_when(), false),
                        )
                    })
                    .collect();
                ext.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
                (s.current_dir.is_some(), s.is_scanning, ext)
            };

            let mut children: Vec<AnyElement> = Vec::new();
            for &group_id in &overflow_ids {
                if !children.is_empty() {
                    children.push(
                        div()
                            .w_full()
                            .h(BORDER_WIDTH)
                            .my_0p5()
                            .bg(border)
                            .into_any_element(),
                    );
                }
                match group_id {
                    "cull" => {
                        children.push(menu_section_title("初筛与查重", muted).into_any_element());
                        children.extend(render_cull_menu_items(&app, "ovf-cull", cx));
                    }
                    "organize" => {
                        children.push(menu_section_title("整理与批处理", muted).into_any_element());
                        children.extend(render_organize_menu_items(&app, "ovf-org", cx));
                    }
                    "export" => {
                        children.push(menu_section_title("导出与互通", muted).into_any_element());
                        children.extend(render_export_menu_items(&app, "ovf-exp", cx));
                    }
                    "rescan" => {
                        let app_rescan = app.clone();
                        let disabled = !has_dir || is_scanning;
                        children.push(
                            render_menu_row(
                                "ovf-act-rescan",
                                IconName::RefreshCw,
                                "重扫当前目录",
                                "F5",
                                false,
                                disabled,
                                cx,
                                move |_, window, cx| {
                                    let scan_target = app_rescan.update(cx, |state, cx| {
                                        state.close_shell_popovers();
                                        cx.notify();
                                        state.current_dir.clone().map(|d| (d, state.scan_recursive))
                                    });
                                    if let Some((dir, recursive)) = scan_target {
                                        let entity = app_rescan.clone();
                                        window.defer(cx, move |_, cx| {
                                            start_scan(entity, dir, recursive, cx);
                                        });
                                    }
                                },
                            )
                            .into_any_element(),
                        );
                    }
                    _ => {}
                }
            }

            if !ext_overflow_actions.is_empty() {
                if !children.is_empty() {
                    children.push(
                        div()
                            .w_full()
                            .h(BORDER_WIDTH)
                            .my_0p5()
                            .bg(border)
                            .into_any_element(),
                    );
                }
                children.push(menu_section_title("插件动作", muted).into_any_element());
                for (idx, (pid, aid, command, icon, label, shortcut, disabled)) in
                    ext_overflow_actions.into_iter().enumerate()
                {
                    let app_ext = app.clone();
                    let label_click = label.clone();
                    children.push(
                        render_menu_row(
                            SharedString::from(format!("ovf-ext-{pid}-{aid}-{idx}")),
                            icon,
                            label,
                            shortcut,
                            false,
                            disabled,
                            cx,
                            move |_, window, cx| {
                                trigger_plugin_bar_action(
                                    &app_ext,
                                    pid.clone(),
                                    aid.clone(),
                                    command.clone(),
                                    label_click.clone(),
                                    window,
                                    cx,
                                );
                            },
                        )
                        .into_any_element(),
                    );
                }
            }

            v_flex()
                .id("menu-action-overflow")
                .w(px(268.))
                .p_1()
                .gap_0p5()
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .children(children)
                .into_any_element()
        },
    )
}

fn trigger_plugin_bar_action(
    app: &Entity<AppState>,
    plugin_id: String,
    action_id: String,
    command: Option<String>,
    label: String,
    _window: &mut Window,
    cx: &mut App,
) {
    let slot_id = command.unwrap_or_else(|| action_id.clone());
    let pid_for_snap = plugin_id.clone();
    let slot_for_snap = slot_id.clone();
    let ctx_snap = app.update(cx, |state, cx| {
        state.close_shell_popovers();
        let ctx_snap = crate::state::engine_ops::plugins::build_ui_context_snapshot(
            state,
            &pid_for_snap,
            &slot_for_snap,
        );
        cx.notify();
        ctx_snap
    });
    let event = photo_plugin::UiEvent::Click {
        id: action_id.clone(),
    };
    crate::state::engine_ops::plugins::dispatch_plugin_click_async(
        app.clone(),
        plugin_id,
        slot_id,
        ctx_snap,
        event,
        Some(format!("已触发插件动作：{label}")),
        "插件执行失败",
        cx,
    );
}

fn render_cull_menu_items(
    app: &Entity<AppState>,
    prefix: &'static str,
    cx: &App,
) -> Vec<AnyElement> {
    let (has_items, is_tagging, has_image_taggers, ext_actions) = {
        let s = app.read(cx);
        let caps = s.plugin_manager.capabilities();
        let ext: Vec<(
            String,
            String,
            Option<String>,
            IconName,
            String,
            String,
            bool,
        )> = caps
            .actions_for(photo_plugin::ActionGroupId::GridCullMenu)
            .into_iter()
            .filter(|a| s.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
            .map(|a| {
                (
                    a.plugin_id.clone(),
                    a.decl.id.clone(),
                    a.decl.command.clone(),
                    crate::views::plugin_ui::map_plugin_icon(a.decl.icon.as_deref()),
                    a.decl.label.clone(),
                    a.decl.shortcut.clone().unwrap_or_default(),
                    !s.evaluate_action_when(a.decl.effective_enable_when(), false),
                )
            })
            .collect();
        (
            !s.items.is_empty(),
            s.is_tagging,
            caps.has_image_taggers,
            ext,
        )
    };

    let app_tag = app.clone();

    let id_tag: SharedString = format!("{prefix}-taggers").into();

    let mut items = Vec::new();
    if has_image_taggers {
        items.push(
            render_menu_row(
                id_tag,
                IconName::Tag,
                "运行图片标签器",
                "",
                false,
                !has_items || is_tagging,
                cx,
                move |_, window, cx| {
                    let targets = app_tag.update(cx, |state, cx| {
                        state.close_shell_popovers();
                        cx.notify();
                        let t = state.mark_indices();
                        if t.is_empty() { None } else { Some(t) }
                    });
                    let entity = app_tag.clone();
                    window.defer(cx, move |_, cx| {
                        crate::state::engine_ops::start_image_tagging(entity, targets, cx);
                    });
                },
            )
            .into_any_element(),
        );
    }
    for (idx, (pid, aid, command, icon, label, shortcut, disabled)) in
        ext_actions.into_iter().enumerate()
    {
        let app_ext = app.clone();
        let label_click = label.clone();
        items.push(
            render_menu_row(
                SharedString::from(format!("{prefix}-ext-cull-{idx}")),
                icon,
                label,
                shortcut,
                false,
                disabled,
                cx,
                move |_, window, cx| {
                    trigger_plugin_bar_action(
                        &app_ext,
                        pid.clone(),
                        aid.clone(),
                        command.clone(),
                        label_click.clone(),
                        window,
                        cx,
                    );
                },
            )
            .into_any_element(),
        );
    }
    items
}

fn render_organize_menu_items(
    app: &Entity<AppState>,
    prefix: &'static str,
    cx: &App,
) -> Vec<AnyElement> {
    let (has_items, _selected_count, ext_actions) = {
        let s = app.read(cx);
        let ext: Vec<(
            String,
            String,
            Option<String>,
            IconName,
            String,
            String,
            bool,
        )> = s
            .plugin_manager
            .capabilities()
            .actions_for(photo_plugin::ActionGroupId::GridOrganizeMenu)
            .into_iter()
            .filter(|a| s.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
            .map(|a| {
                (
                    a.plugin_id.clone(),
                    a.decl.id.clone(),
                    a.decl.command.clone(),
                    crate::views::plugin_ui::map_plugin_icon(a.decl.icon.as_deref()),
                    a.decl.label.clone(),
                    a.decl.shortcut.clone().unwrap_or_default(),
                    !s.evaluate_action_when(a.decl.effective_enable_when(), false),
                )
            })
            .collect();
        (!s.items.is_empty(), s.selected_indices.len(), ext)
    };
    let border = cx.theme().border;
    let app_rename = app.clone();
    let app_copy = app.clone();
    let app_batch = app.clone();

    let id_rename: SharedString = format!("{prefix}-rename").into();
    let id_copy: SharedString = format!("{prefix}-copy").into();
    let id_batch: SharedString = format!("{prefix}-batch").into();

    let mut items = vec![
        render_menu_row(
            id_rename,
            IconName::FileText,
            "批量重命名…",
            "",
            false,
            !has_items,
            cx,
            move |_, window, cx| {
                app_rename.update(cx, |state, cx| {
                    state.close_shell_popovers();
                    state.open_rename_dialog(window, cx);
                });
            },
        )
        .into_any_element(),
        render_menu_row(
            id_copy,
            IconName::Copy,
            "保存到电脑面板…",
            "",
            false,
            !has_items,
            cx,
            move |_, window, cx| {
                app_copy.update(cx, |state, cx| {
                    state.close_shell_popovers();
                    if let Some(area) = state.dock_area.clone() {
                        if !area.read(cx).is_dock_open(DockPlacement::Right) {
                            area.update(cx, |a, cx| {
                                a.toggle_dock(DockPlacement::Right, window, cx);
                            });
                        }
                        activate_panel(&area, DockPanelKind::Copy, window, cx);
                    }
                    cx.notify();
                });
            },
        )
        .into_any_element(),
        render_menu_row(
            id_batch,
            IconName::Layers,
            "打开批处理面板",
            "",
            false,
            false,
            cx,
            move |_, window, cx| {
                app_batch.update(cx, |state, cx| {
                    state.close_shell_popovers();
                    state.activate_or_toggle_left_panel(DockPanelKind::BatchOps, window, cx);
                });
            },
        )
        .into_any_element(),
    ];

    if !ext_actions.is_empty() {
        items.push(
            div()
                .w_full()
                .h(BORDER_WIDTH)
                .my_0p5()
                .bg(border)
                .into_any_element(),
        );
        for (idx, (pid, aid, command, icon, label, shortcut, disabled)) in
            ext_actions.into_iter().enumerate()
        {
            let app_ext = app.clone();
            let label_click = label.clone();
            items.push(
                render_menu_row(
                    SharedString::from(format!("{prefix}-ext-org-{idx}")),
                    icon,
                    label,
                    shortcut,
                    false,
                    disabled,
                    cx,
                    move |_, window, cx| {
                        trigger_plugin_bar_action(
                            &app_ext,
                            pid.clone(),
                            aid.clone(),
                            command.clone(),
                            label_click.clone(),
                            window,
                            cx,
                        );
                    },
                )
                .into_any_element(),
            );
        }
    }

    items
}

fn render_export_menu_items(
    app: &Entity<AppState>,
    prefix: &'static str,
    cx: &App,
) -> Vec<AnyElement> {
    let (has_items, _selected_count, is_exporting, ext_export_actions) = {
        let s = app.read(cx);
        let caps = s.plugin_manager.capabilities();
        let mut ext: Vec<(
            String,
            String,
            Option<String>,
            IconName,
            String,
            String,
            bool,
        )> = caps
            .actions_for(photo_plugin::ActionGroupId::ImportExportMenu)
            .into_iter()
            .filter(|a| s.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
            .map(|a| {
                (
                    a.plugin_id.clone(),
                    a.decl.id.clone(),
                    a.decl.command.clone(),
                    crate::views::plugin_ui::map_plugin_icon(a.decl.icon.as_deref()),
                    a.decl.label.clone(),
                    a.decl.shortcut.clone().unwrap_or_default(),
                    !s.evaluate_action_when(a.decl.effective_enable_when(), false),
                )
            })
            .collect();
        for b in caps.bindings_for(photo_plugin::ExtensionPointId::RecordExporter) {
            if ext
                .iter()
                .any(|(pid, _, _, _, _, _, _)| pid == &b.plugin_id)
            {
                continue;
            }
            let exporter_id = b
                .decl
                .get_str("exporter_id")
                .or_else(|| b.decl.get_str("slot_id"))
                .unwrap_or(&b.plugin_id)
                .to_string();
            let title = b
                .decl
                .get_str("title")
                .unwrap_or(&b.plugin_name)
                .to_string();
            ext.push((
                b.plugin_id.clone(),
                exporter_id,
                None,
                crate::views::plugin_ui::map_plugin_icon(b.decl.get_str("icon")),
                title,
                String::new(),
                false,
            ));
        }
        (
            !s.items.is_empty(),
            s.selected_indices.len(),
            s.is_exporting,
            ext,
        )
    };
    let border = cx.theme().border;

    let app_exp = app.clone();

    let id_exp: SharedString = format!("{prefix}-export").into();

    let mut items = vec![
        render_menu_row(
            id_exp,
            IconName::ExternalLink,
            "导出照片…",
            "Ctrl+E",
            false,
            !has_items || is_exporting,
            cx,
            move |_, window, cx| {
                app_exp.update(cx, |state, cx| {
                    state.close_shell_popovers();
                    state.open_export_dialog(window, cx);
                });
            },
        )
        .into_any_element(),
    ];

    if !ext_export_actions.is_empty() {
        items.push(
            div()
                .w_full()
                .h(BORDER_WIDTH)
                .my_0p5()
                .bg(border)
                .into_any_element(),
        );
        for (idx, (pid, aid, command, icon, label, shortcut, disabled)) in
            ext_export_actions.into_iter().enumerate()
        {
            let app_ext = app.clone();
            let label_click = label.clone();
            items.push(
                render_menu_row(
                    SharedString::from(format!("{prefix}-ext-exp-{idx}")),
                    icon,
                    label,
                    shortcut,
                    false,
                    disabled,
                    cx,
                    move |_, window, cx| {
                        trigger_plugin_bar_action(
                            &app_ext,
                            pid.clone(),
                            aid.clone(),
                            command.clone(),
                            label_click.clone(),
                            window,
                            cx,
                        );
                    },
                )
                .into_any_element(),
            );
        }
    }

    items
}

// ── 基础原语与下拉浮层 ──

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellMenuKind {
    Media,
    Cull,
    Organize,
    Export,
    Overflow,
}

fn menu_open_flag(state: &AppState, kind: ShellMenuKind) -> bool {
    match kind {
        ShellMenuKind::Media => state.media_menu_open,
        ShellMenuKind::Cull => state.cull_menu_open,
        ShellMenuKind::Organize => state.organize_menu_open,
        ShellMenuKind::Export => state.export_menu_open,
        ShellMenuKind::Overflow => state.overflow_menu_open,
    }
}

fn set_menu_open_flag(state: &mut AppState, kind: ShellMenuKind, open: bool) {
    match kind {
        ShellMenuKind::Media => state.media_menu_open = open,
        ShellMenuKind::Cull => state.cull_menu_open = open,
        ShellMenuKind::Organize => state.organize_menu_open = open,
        ShellMenuKind::Export => state.export_menu_open = open,
        ShellMenuKind::Overflow => state.overflow_menu_open = open,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_dropdown_popover(
    popover_id: &'static str,
    anchor: Anchor,
    is_open: bool,
    menu_kind: ShellMenuKind,
    trigger_el: AnyElement,
    app: Entity<AppState>,
    content_builder: impl FnOnce(Entity<AppState>, &mut Window, &mut App) -> AnyElement + 'static,
) -> impl IntoElement {
    let app_change = app.clone();
    let app_content = app;

    Popover::new(popover_id)
        .anchor(anchor)
        .offset(px(4.))
        .overlay_closable(true)
        .open(is_open)
        .on_open_change(move |open, _window, cx| {
            let next = *open;
            app_change.update(cx, |state, cx| {
                let cur = menu_open_flag(state, menu_kind);
                if cur != next {
                    if next {
                        state.close_shell_popovers();
                    }
                    set_menu_open_flag(state, menu_kind, next);
                    cx.notify();
                }
            });
        })
        .trigger_with(move |_open, _window, _cx| trigger_el)
        .content(move |_pop, window, cx| content_builder(app_content, window, cx))
}

fn render_group_trigger(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    is_open: bool,
    tooltip: &'static str,
    cx: &Context<AppState>,
) -> AnyElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let hover_bg = theme.accent;
    let selection = theme.selection;
    let primary = theme.primary;
    let radius = theme.radius;

    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(24.))
        .items_center()
        .gap_1()
        .px_2()
        .rounded(radius)
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(is_open, |d| {
            d.bg(selection)
                .border_color(primary.opacity(0.5))
                .text_color(primary)
                .font_medium()
        })
        .when(!is_open, |d| {
            d.bg(popover)
                .border_color(border)
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg))
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .child(
            Icon::new(icon)
                .size(px(12.))
                .text_color(if is_open { primary } else { fg }),
        )
        .child(label)
        .child(
            Icon::new(if is_open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .size(px(11.))
            .text_color(if is_open { primary } else { muted }),
        )
        .into_any_element()
}

fn menu_section_title(title: &'static str, muted: Hsla) -> impl IntoElement {
    div()
        .px_2()
        .py_0p5()
        .text_xs()
        .font_medium()
        .text_color(muted)
        .child(title)
}

#[allow(clippy::too_many_arguments)]
fn render_menu_row(
    id: impl Into<SharedString>,
    icon: IconName,
    label: impl Into<SharedString>,
    shortcut: impl Into<SharedString>,
    selected: bool,
    disabled: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let shortcut = shortcut.into();
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let primary = theme.primary;
    let selection = theme.selection;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    h_flex()
        .id(id.into())
        .w_full()
        .h(px(28.))
        .px_2()
        .rounded(radius)
        .items_center()
        .justify_between()
        .gap_2()
        .when(selected && !disabled, |d| d.bg(selection))
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(if selected { selection } else { hover_bg }))
                .on_click(on_click)
        })
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .child(Icon::new(icon).size(px(13.)).text_color(if disabled {
                    muted
                } else if selected {
                    primary
                } else {
                    muted
                }))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .when(selected, |d| d.font_medium().text_color(primary))
                        .when(!selected, |d| d.text_color(fg))
                        .child(label.into()),
                ),
        )
        .when(!shortcut.is_empty(), |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .font_family(mono)
                    .text_xs()
                    .text_color(muted)
                    .child(shortcut.clone()),
            )
        })
        .when(shortcut.is_empty() && selected, |d| {
            d.child(Icon::new(IconName::Check).size(px(12.)).text_color(primary))
        })
}

fn render_compact_strip_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    cx: &Context<AppState>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let hover_bg = theme.accent;
    let primary = theme.primary;

    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(18.))
        .items_center()
        .px_1()
        .rounded(px(3.))
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(active, |d| {
            d.bg(primary.opacity(0.14))
                .border_color(primary.opacity(0.5))
                .text_color(primary)
                .font_medium()
        })
        .when(!active, |d| {
            d.bg(popover)
                .border_color(border)
                .text_color(muted)
                .hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .child(label)
        .on_click(on_click)
}

fn hairline_v(border: Hsla) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .w(BORDER_WIDTH)
        .h(px(14.))
        .mx_0p5()
        .bg(border)
}

fn filter_group_label(text: &'static str, muted: Hsla) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .text_xs()
        .font_medium()
        .text_color(muted)
        .child(text)
}

fn render_triage_pill(
    id: &'static str,
    label: String,
    active: bool,
    semantic_tint: Option<Hsla>,
    cx: &Context<AppState>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let transparent = gpui_kit::rgba(0x0000_0000);

    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(20.))
        .items_center()
        .px_1p5()
        .rounded(px(3.))
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(active, |d| {
            if let Some(tint) = semantic_tint {
                d.bg(tint.opacity(0.16))
                    .border_color(tint.opacity(0.45))
                    .text_color(tint)
                    .font_medium()
            } else {
                d.bg(popover)
                    .border_color(border)
                    .text_color(fg)
                    .font_medium()
            }
        })
        .when(!active, |d| {
            d.border_color(transparent)
                .text_color(muted)
                .hover(move |s| s.text_color(fg))
        })
        .child(label)
        .on_click(on_click)
}

fn sd_seg_item(
    id: &'static str,
    label: &'static str,
    active: bool,
    cx: &Context<AppState>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let transparent = gpui_kit::rgba(0x0000_0000);

    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(20.))
        .items_center()
        .px_1p5()
        .rounded(px(3.))
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(active, |d| {
            d.bg(popover)
                .border_color(border)
                .text_color(fg)
                .font_medium()
        })
        .when(!active, |d| {
            d.border_color(transparent)
                .text_color(muted)
                .hover(move |s| s.text_color(fg))
        })
        .child(label)
        .on_click(on_click)
}

#[allow(clippy::too_many_arguments)]
fn action_button(
    id: impl Into<SharedString>,
    icon: IconName,
    label: String,
    disabled: bool,
    accent: bool,
    icon_tint: Option<Hsla>,
    tooltip: impl Into<SharedString>,
    cx: &Context<AppState>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let id = id.into();
    let tooltip = tooltip.into();
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let hover_bg = theme.accent;
    let primary = theme.primary;
    let selection = theme.selection;
    let radius = theme.radius;

    let (bg_color, border_color, text_color) = if disabled {
        (
            popover.opacity(0.45),
            border.opacity(0.6),
            muted.opacity(0.55),
        )
    } else if accent {
        (selection, primary.opacity(0.45), primary)
    } else {
        (popover, border, fg)
    };
    let icon_color = if disabled {
        muted.opacity(0.5)
    } else {
        icon_tint.unwrap_or(text_color)
    };

    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(24.))
        .items_center()
        .gap_1()
        .px_2()
        .rounded(radius)
        .bg(bg_color)
        .border(BORDER_WIDTH)
        .border_color(border_color)
        .text_xs()
        .text_color(text_color)
        .when(accent && !disabled, |d| d.font_medium())
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| {
                    if accent {
                        s.bg(primary.opacity(0.22))
                            .border_color(primary.opacity(0.65))
                    } else {
                        s.bg(hover_bg)
                    }
                })
                .on_click(on_click)
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(Icon::new(icon).size(px(12.)).text_color(icon_color))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn active_chip(
    clear_id: &'static str,
    label: String,
    swatch: Option<Hsla>,
    semantic_tint: Option<Hsla>,
    clear_tip: &'static str,
    cx: &Context<AppState>,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let hover_bg = theme.accent;
    let radius = theme.radius;

    let (bg_c, border_c, text_c) = if let Some(tint) = semantic_tint {
        (tint.opacity(0.12), tint.opacity(0.38), tint)
    } else {
        (popover, border, fg)
    };

    h_flex()
        .flex_shrink_0()
        .h(px(22.))
        .items_center()
        .gap_1()
        .pl_2()
        .pr_1()
        .rounded(radius)
        .bg(bg_c)
        .border(BORDER_WIDTH)
        .border_color(border_c)
        .text_xs()
        .text_color(text_c)
        .when_some(swatch, |d, color| {
            d.child(div().w(px(8.)).h(px(8.)).rounded(px(2.)).bg(color))
        })
        .child(label)
        .child(
            div()
                .id(clear_id)
                .w(px(16.))
                .h(px(16.))
                .rounded(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .tooltip(move |window, cx| Tooltip::new(clear_tip).build(window, cx))
                .child(Icon::new(IconName::X).size(px(12.)).text_color(muted))
                .on_click(on_clear),
        )
}

fn render_filter_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &Context<AppState>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    let hover_bg = theme.accent;
    let selection = theme.selection;
    let primary = theme.primary;
    let radius = theme.radius;

    h_flex()
        .id(id.into())
        .flex_shrink_0()
        .h(px(22.))
        .items_center()
        .gap_1()
        .px_2()
        .rounded(radius)
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(active, |this| {
            this.bg(selection)
                .text_color(primary)
                .font_medium()
                .border_color(primary.opacity(0.55))
        })
        .when(!active, |this| {
            this.bg(popover)
                .text_color(muted)
                .border_color(border)
                .hover(move |s| s.bg(hover_bg).text_color(fg))
        })
        .child(label.into())
        .on_click(on_click)
}

// ── 状态与中文格式化纯函数 ──

fn clear_all_filters(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) {
    state.criteria = default_filter_criteria();
    state.criteria.review_threshold = state.app_config.recognition_review_threshold;
    state.criteria.review_gap_threshold = state.app_config.recognition_review_gap_threshold;
    state.clear_semantic_state();
    if let Some(select) = state.lens_filter_select.clone() {
        select.update(cx, |s, cx| s.clear_selection(cx));
    }
    if let Some(select) = state.species_filter_select.clone() {
        select.update(cx, |s, cx| s.clear_selection(cx));
    }
    if let Some(select) = state.date_filter_select.clone() {
        select.update(cx, |s, cx| s.clear_selection(cx));
    }
    if let Some(input) = state.search_input.clone() {
        input.update(cx, |s, cx| {
            if !s.value().is_empty() {
                s.set_value("", window, cx);
            }
        });
    }
    state.recompute_pipeline();
    cx.notify();
}

fn current_on_removable(state: &AppState) -> bool {
    if state.scan_skip_raw || state.scan_removable_device.is_some() {
        return true;
    }
    let Some(dir) = state.current_dir.as_deref() else {
        return false;
    };
    state
        .removable_drives
        .iter()
        .any(|d| dir.starts_with(&d.path))
}

fn current_removable_import_source(state: &AppState) -> Option<PathBuf> {
    let dir = state.current_dir.as_deref()?;
    if let Some(drive) = state
        .removable_drives
        .iter()
        .find(|d| dir.starts_with(&d.path))
    {
        return Some(
            drive
                .dcim_path
                .clone()
                .unwrap_or_else(|| PathBuf::from(&drive.path)),
        );
    }
    Some(dir.to_path_buf())
}

fn stack_mode_short_label(mode: StackMode) -> &'static str {
    match mode {
        StackMode::None => "展开",
        StackMode::ByFileName => "同名",
        StackMode::ByTime => "连拍",
    }
}

fn active_filter_count(criteria: &crate::model::filter::FilterCriteria) -> usize {
    let mut n = 0;
    if !criteria.search_query.trim().is_empty() {
        n += 1;
    }
    if criteria.media_kind.is_some() {
        n += 1;
    }
    if criteria.format_filter.is_some() {
        n += 1;
    }
    if criteria.min_rating.is_some() {
        n += 1;
    }
    if criteria.flag_filter.is_some() || criteria.unflagged_filter {
        n += 1;
    }
    if criteria.recognition_filter != RecognitionFilter::All {
        n += 1;
    }
    if criteria.color_label.is_some_and(|c| c != ColorLabel::None) {
        n += 1;
    }
    if criteria.empty_source_only {
        n += 1;
    }
    if !criteria.lens_filter.is_empty() {
        n += 1;
    }
    if !criteria.taxon_names.is_empty() {
        n += 1;
    }
    if !criteria.keyword_filter.is_empty() {
        n += 1;
    }
    if !criteria.tag_filter.is_empty() {
        n += 1;
    }
    if !criteria.date_filter.is_empty()
        || criteria.date_from.is_some()
        || criteria.date_to.is_some()
    {
        n += 1;
    }
    if criteria.iso_min.is_some() || criteria.iso_max.is_some() {
        n += 1;
    }
    if criteria.focal_min.is_some() || criteria.focal_max.is_some() {
        n += 1;
    }
    if criteria.bif_only {
        n += 1;
    }
    if criteria.lifer_only {
        n += 1;
    }
    if criteria.protected_only {
        n += 1;
    }
    if criteria.min_quality_score.is_some() {
        n += 1;
    }
    n
}

fn media_dropdown_label(kind: Option<MediaKind>) -> &'static str {
    match kind {
        None => "全部媒体",
        Some(k) => media_kind_filter_label(k),
    }
}

fn media_kind_filter_label(kind: MediaKind) -> &'static str {
    kind.label_zh()
}

fn format_filter_label(fmt: &ImageFormat) -> String {
    match fmt {
        ImageFormat::Jpeg => "JPEG".to_string(),
        ImageFormat::Png => "PNG".to_string(),
        ImageFormat::Tiff => "TIFF".to_string(),
        ImageFormat::Heif => "HEIF".to_string(),
        ImageFormat::WebP => "WebP".to_string(),
        ImageFormat::Bmp => "BMP".to_string(),
        ImageFormat::Gif => "GIF".to_string(),
        ImageFormat::Raw(ext) => {
            if ext.trim().is_empty() || ext.eq_ignore_ascii_case("RAW") {
                "RAW".to_string()
            } else {
                ext.to_ascii_uppercase()
            }
        }
        ImageFormat::Other => "视频".to_string(),
    }
}

fn rating_filter_label(rating: Rating) -> &'static str {
    match rating {
        Rating::None => "无星",
        Rating::One => "≥ 1星",
        Rating::Two => "≥ 2星",
        Rating::Three => "≥ 3星",
        Rating::Four => "≥ 4星",
        Rating::Five => "≥ 5星",
    }
}

fn flag_filter_label(flag: Flag) -> &'static str {
    match flag {
        Flag::Pick => "入选",
        Flag::Reject => "淘汰",
    }
}

fn color_label_name(label: ColorLabel) -> &'static str {
    match label {
        ColorLabel::None => "无色标",
        ColorLabel::Red => "红色",
        ColorLabel::Yellow => "黄色",
        ColorLabel::Green => "绿色",
        ColorLabel::Blue => "蓝色",
        ColorLabel::Purple => "紫色",
    }
}

fn color_label_swatch(label: ColorLabel) -> Option<Hsla> {
    match label {
        ColorLabel::None => None,
        ColorLabel::Red => Some(hex_to_hsla(COLOR_LABEL_RED)),
        ColorLabel::Yellow => Some(hex_to_hsla(COLOR_LABEL_YELLOW)),
        ColorLabel::Green => Some(hex_to_hsla(COLOR_LABEL_GREEN)),
        ColorLabel::Blue => Some(hex_to_hsla(COLOR_LABEL_BLUE)),
        ColorLabel::Purple => Some(hex_to_hsla(COLOR_LABEL_PURPLE)),
    }
}

fn recognition_filter_label(rf: RecognitionFilter) -> &'static str {
    match rf {
        RecognitionFilter::All => "全部",
        RecognitionFilter::Confirmed => "已识别",
        RecognitionFilter::NeedsReview => "待人工确认",
        RecognitionFilter::NeedsReviewSubject => "待复核",
        RecognitionFilter::Unrecognized => "未检出",
        RecognitionFilter::NotRecognized => "未识别",
    }
}

fn multi_value_label(prefix: &'static str, values: &[String]) -> String {
    let shown = values
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join(" / ");
    if values.len() > 2 {
        format!("{prefix}: {shown} 等 {} 项", values.len())
    } else {
        format!("{prefix}: {shown}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_chip_labels_are_localized_chinese_without_debug_leaks() {
        assert_eq!(format_filter_label(&ImageFormat::Jpeg), "JPEG");
        assert_eq!(format_filter_label(&ImageFormat::Raw("RAW".into())), "RAW");
        assert_eq!(format_filter_label(&ImageFormat::Raw("arw".into())), "ARW");
        assert_eq!(format_filter_label(&ImageFormat::Other), "视频");
        assert_eq!(media_kind_filter_label(MediaKind::Image), "照片");
        assert_eq!(media_kind_filter_label(MediaKind::Video), "视频");
        assert_eq!(media_kind_filter_label(MediaKind::Audio), "录音");

        let mut fc = crate::model::filter::FilterCriteria::default();
        assert_eq!(active_filter_count(&fc), 0);
        fc.media_kind = Some(MediaKind::Audio);
        assert_eq!(active_filter_count(&fc), 1);

        assert_eq!(rating_filter_label(Rating::One), "≥ 1星");
        assert_eq!(rating_filter_label(Rating::Four), "≥ 4星");
        assert_eq!(rating_filter_label(Rating::Five), "≥ 5星");

        assert_eq!(flag_filter_label(Flag::Pick), "入选");
        assert_eq!(flag_filter_label(Flag::Reject), "淘汰");

        assert_eq!(color_label_name(ColorLabel::Red), "红色");
        assert_eq!(color_label_name(ColorLabel::Yellow), "黄色");
        assert_eq!(color_label_name(ColorLabel::Green), "绿色");
        assert_eq!(color_label_name(ColorLabel::Blue), "蓝色");
        assert_eq!(color_label_name(ColorLabel::Purple), "紫色");

        assert_eq!(
            recognition_filter_label(RecognitionFilter::Confirmed),
            "已识别"
        );
        assert_eq!(
            recognition_filter_label(RecognitionFilter::NeedsReviewSubject),
            "待复核"
        );
        assert_eq!(
            recognition_filter_label(RecognitionFilter::NotRecognized),
            "未识别"
        );
        assert_eq!(
            recognition_filter_label(RecognitionFilter::Unrecognized),
            "未检出"
        );

        let multi = multi_value_label(
            "物种",
            &["普通翠鸟".into(), "黑脸琵鹭".into(), "白鹭".into()],
        );
        assert_eq!(multi, "物种: 普通翠鸟 / 黑脸琵鹭 等 3 项");
        assert!(!multi.contains('·'));

        assert_eq!(media_dropdown_label(None), "全部媒体");
        assert_eq!(media_dropdown_label(Some(MediaKind::Image)), "照片");
        assert_eq!(media_dropdown_label(Some(MediaKind::Video)), "视频");
        assert_eq!(media_dropdown_label(Some(MediaKind::Audio)), "录音");
    }

    #[test]
    fn test_action_bar_convergence_and_narrow_overflow() {
        let specs = action_bar_secondary_specs(true);
        // 1366x768 双栏全开（828px 中央净宽，扣除核心按钮约 312px 后预算 ~516px）：全部 4 个二级组可见
        let (vis_wide, ovf_wide) = partition_overflow_items(516.0, &specs);
        assert_eq!(vis_wide, vec![0, 1, 2, 3]);
        assert!(ovf_wide.is_empty());

        // 窄视口（< 700px 中央净宽）：按优先级将低优组折叠进 [⋯]
        let (vis_mid, ovf_mid) = partition_overflow_items(330.0, &specs);
        assert_eq!(vis_mid, vec![0, 2, 3]);
        assert_eq!(ovf_mid, vec![1]);

        let (vis_narrow, ovf_narrow) = partition_overflow_items(260.0, &specs);
        assert_eq!(vis_narrow, vec![0, 2]);
        assert_eq!(ovf_narrow, vec![1, 3]);
    }
}
