//! 统一工作区顶栏（40px 高，0.5px 底部发丝线，1366×768 零溢出，零中点 `·`，最低 12px）。
//!
//! 收敛为稳定的三段式单行壳体：
//! - 左：左栏切换 | 返回 / 上一级 / 刷新 + 可点击精简面包屑（`/` 分隔）+ 收藏星标 + 条件 `SD 只读` 芯片
//! - 中：定宽全局命令栏触发器（`Ctrl+K`）
//! - 右：条件扫描微进度 + `AI 识别 ▾` + `导入 ▾` + `显示 ▾` + `熄灯` | `右栏开关`

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, ClickEvent, Context, Entity, IntoElement, SharedString,
    TestSupportExt as _, Window, deferred, div, prelude::*, px,
};
use photo_config::{StackMode, Theme as ConfigTheme, ViewingBackground};

use crate::actions::{OpenImport, Rescan, ToggleLeftPanel, ToggleLightsOut, ToggleRightPanel};
use crate::state::AppState;
use crate::state::engine_ops::{defer_entity_action, start_scan};
use crate::theme::{
    ACCENT_PRESETS, BORDER_WIDTH, LightsOutMode, hex_to_rgba, is_dark, overlay_shadow,
    prefers_dark_ink, resolve_seed, semantic_colors, viewing_background_rgba,
};

pub fn render_header(
    state: &AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let current = state.current_dir.clone();
    let removable = state.is_current_dir_removable();
    let favorited = current
        .as_deref()
        .is_some_and(|dir| state.favorite_dirs.iter().any(|d| d == dir));
    let parent = current
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let back = back_target(state);
    let segments = current
        .as_deref()
        .map(breadcrumb_segments)
        .unwrap_or_default();

    let (
        title_bar_bg,
        border,
        radius,
        tab_bar_bg,
        muted_fg,
        accent_bg,
        popover_bg,
        primary,
        mono_font,
    ) = {
        let theme = cx.theme();
        (
            theme.title_bar,
            theme.border,
            theme.radius,
            theme.tab_bar,
            theme.muted_foreground,
            theme.accent,
            theme.popover,
            theme.primary,
            theme.mono_font_family.clone(),
        )
    };
    let sem = semantic_colors(cx);
    let lights_out = state.lights_out;
    let viewing_open = state.viewing_popover_open;
    let import_menu_open = state.import_menu_open;
    let skip_raw = state.scan_skip_raw;
    let app_entity = cx.entity().clone();

    h_flex()
        .id("workspace-header")
        .test_support()
        .w_full()
        .h(px(40.))
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .bg(title_bar_bg)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        // ── 左段：左栏切换 + 返回 / 上一级 / 刷新 + 精简面包屑 + 收藏星标 + 条件 SD 只读芯片 ──
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_1()
                .overflow_x_hidden()
                .child(
                    Button::new("header-toggle-left")
                        .ghost()
                        .small()
                        .icon(IconName::PanelLeft)
                        .tooltip("切换左侧栏 (Ctrl+[)")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleLeftPanel), cx);
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(BORDER_WIDTH)
                        .h(px(14.))
                        .mx_0p5()
                        .bg(border),
                )
                .child(nav_icon_button(
                    "header-nav-back",
                    IconName::ArrowLeft,
                    "返回上一个浏览目录",
                    back.is_some(),
                    cx,
                    move |_state, _, _, cx| {
                        let Some(target) = back.clone() else {
                            return;
                        };
                        let entity = cx.entity().clone();
                        defer_entity_action(cx, entity, move |entity, cx| {
                            let recursive = entity.read(cx).scan_recursive;
                            start_scan(entity, target, recursive, cx);
                        });
                    },
                ))
                .child(nav_icon_button(
                    "header-nav-up",
                    IconName::ChevronUp,
                    "打开上一级目录",
                    parent.is_some(),
                    cx,
                    move |_state, _, _, cx| {
                        let Some(target) = parent.clone() else {
                            return;
                        };
                        let entity = cx.entity().clone();
                        defer_entity_action(cx, entity, move |entity, cx| {
                            let recursive = entity.read(cx).scan_recursive;
                            start_scan(entity, target, recursive, cx);
                        });
                    },
                ))
                .child(nav_icon_button(
                    "header-nav-refresh",
                    IconName::RefreshCw,
                    "刷新当前目录 (F5)",
                    current.is_some() && !state.is_scanning,
                    cx,
                    |_state, _, window, cx| {
                        window.dispatch_action(Box::new(Rescan), cx);
                    },
                ))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(BORDER_WIDTH)
                        .h(px(14.))
                        .mx_0p5()
                        .bg(border),
                )
                .children(if segments.is_empty() {
                    vec![
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(muted_fg)
                            .child("未打开目录")
                            .into_any_element(),
                    ]
                } else {
                    render_breadcrumb(&segments, cx)
                })
                .when_some(current.clone(), |this, dir| {
                    let hover_bg = accent_bg;
                    let star_color = if favorited { sem.rating } else { muted_fg };
                    let tip = if favorited {
                        "取消收藏"
                    } else {
                        "加入收藏"
                    };
                    this.child(
                        div()
                            .id("header-favorite-current")
                            .flex_shrink_0()
                            .w(px(24.))
                            .h(px(24.))
                            .rounded(radius)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                            .child(
                                Icon::new(if favorited {
                                    IconName::StarFill
                                } else {
                                    IconName::Star
                                })
                                .size(px(13.))
                                .text_color(star_color),
                            )
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.toggle_favorite_dir(&dir);
                                cx.notify();
                            })),
                    )
                })
                .when(removable, |this| {
                    let amber = sem.removable_amber;
                    let dir_opt = current.clone();
                    let tip = if skip_raw {
                        "可移动存储卡只读保护：当前仅显示 JPEG（点击切换含 RAW）"
                    } else {
                        "可移动存储卡只读保护：当前含 RAW（点击切换仅 JPEG）"
                    };
                    this.child(
                        h_flex()
                            .id("header-removable-pill")
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .h(px(22.))
                            .rounded(radius)
                            .bg(amber.opacity(0.14))
                            .border(BORDER_WIDTH)
                            .border_color(amber.opacity(0.45))
                            .cursor_pointer()
                            .hover(move |s| s.bg(amber.opacity(0.22)))
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                            .child(div().size(px(6.)).rounded_full().bg(amber))
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(amber)
                                    .child("SD 只读"),
                            )
                            .on_click(cx.listener(move |state, _, _, cx| {
                                state.app_config.skip_raw_on_removable =
                                    !state.app_config.skip_raw_on_removable;
                                state.save_config();
                                let recursive = state.scan_recursive;
                                if let Some(dir) = dir_opt.clone() {
                                    let entity = cx.entity().clone();
                                    defer_entity_action(cx, entity, move |entity, cx| {
                                        start_scan(entity, dir, recursive, cx);
                                    });
                                } else {
                                    cx.notify();
                                }
                            })),
                    )
                }),
        )
        // ── 中段：全局命令栏触发器（定宽 240px，上限 300px） ──
        .child(
            h_flex()
                .id("header-command-trigger")
                .test_support()
                .w(px(240.))
                .max_w(px(300.))
                .flex_shrink_0()
                .h(px(26.))
                .px_2()
                .rounded(radius)
                .bg(tab_bar_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .hover(move |s| s.border_color(primary.opacity(0.5)).bg(accent_bg))
                .tooltip(|window, cx| {
                    Tooltip::new("搜索照片、动作或插件 (Ctrl+K)").build(window, cx)
                })
                .on_click(cx.listener(|state, _, window, cx| {
                    state.close_shell_popovers();
                    state.open_command_palette(window, cx);
                }))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::Search)
                                .size(px(12.))
                                .text_color(muted_fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(muted_fg)
                                .child("搜索照片、动作或插件…"),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .py(px(1.))
                        .rounded(px(3.))
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .font_family(mono_font)
                        .text_xs()
                        .text_color(muted_fg)
                        .child("Ctrl+K"),
                ),
        )
        // ── 右段：扫描微进度 + AI 识别 ▾ + 导入 ▾ + 显示 ▾ + 熄灯 | 右栏开关 ──
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .justify_end()
                .gap_1p5()
                .when(state.is_scanning, |this| {
                    this.child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .text_xs()
                            .text_color(muted_fg)
                            .child(Icon::new(IconName::RotateCw).size(px(12.)))
                            .child(
                                state
                                    .scan_stage
                                    .clone()
                                    .unwrap_or_else(|| "扫描中".to_string()),
                            ),
                    )
                })
                .children(render_header_primary_toolbar_actions(state, cx))
                .child(render_import_split_button(state, import_menu_open, cx))
                .child(render_viewing_popover(app_entity, viewing_open))
                .child(render_lights_out_button(lights_out, cx))
                .child(div().flex_shrink_0().w(BORDER_WIDTH).h(px(14.)).bg(border))
                .child(
                    Button::new("header-toggle-right")
                        .ghost()
                        .small()
                        .icon(IconName::PanelRight)
                        .tooltip("切换右侧检查器 (Ctrl+])")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleRightPanel), cx);
                        }),
                ),
        )
}

/// 独立关灯开关（使用 `IconName::Aperture` 光圈图标，三态循环：正常 → 暗光 → 全黑 → 正常）。
fn render_lights_out_button(mode: LightsOutMode, cx: &Context<AppState>) -> impl IntoElement {
    let theme = cx.theme();
    let active_bg = match mode {
        LightsOutMode::Off => gpui_kit::rgba(0x0000_0000).into(),
        LightsOutMode::Dim => theme.selection,
        LightsOutMode::Blackout => theme.primary,
    };
    let active_border = if mode.is_active() {
        theme.primary
    } else {
        gpui_kit::rgba(0x0000_0000).into()
    };
    let hover_bg = match mode {
        LightsOutMode::Off => theme.accent,
        LightsOutMode::Dim => theme.selection,
        LightsOutMode::Blackout => theme.primary,
    };
    let fg = match mode {
        LightsOutMode::Off => theme.foreground,
        LightsOutMode::Dim => theme.primary,
        LightsOutMode::Blackout => theme.primary_foreground,
    };
    let tip = mode.tooltip_text();
    div()
        .id("header-lights-out")
        .test_support()
        .flex_shrink_0()
        .w(px(26.))
        .h(px(26.))
        .rounded(theme.radius)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .border(BORDER_WIDTH)
        .border_color(active_border)
        .when(mode.is_active(), |d| d.bg(active_bg))
        .hover(move |s| s.bg(hover_bg))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(Icon::new(IconName::Aperture).size(px(14.)).text_color(fg))
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(ToggleLightsOut), cx);
        })
}

/// 顶栏主操作注册点（`HeaderPrimaryToolbar`）：窄屏直出最多 2 项，超限收纳入顶栏 `⋯` 溢出浮层。
fn render_header_primary_toolbar_actions(
    state: &AppState,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let caps = state.plugin_manager.capabilities();
    let visible_actions: Vec<&photo_plugin::BoundAction> = caps
        .actions_for(photo_plugin::ActionGroupId::HeaderPrimaryToolbar)
        .into_iter()
        .filter(|a| state.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
        .filter(|a| {
            crate::views::plugin_ui::resolved_action_presentation(state, a, cx)
                .is_none_or(|p| p.visible != Some(false))
        })
        .collect();
    if visible_actions.is_empty() {
        return Vec::new();
    }

    let overflow_open =
        state.plugin_overflow_popover == Some(crate::state::PluginOverflowGroup::HeaderPrimary);
    let mut elements: Vec<AnyElement> = Vec::with_capacity(visible_actions.len().min(2) + 1);
    for act in visible_actions.iter().take(2) {
        let pres = crate::views::plugin_ui::resolved_action_presentation(state, act, cx);
        let base_label = pres
            .as_ref()
            .and_then(|p| p.label.clone())
            .unwrap_or_else(|| act.decl.label.clone());
        let badge_text = pres.as_ref().and_then(|p| p.badge_text.clone());
        let label = match badge_text
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            Some(b) => format!("{base_label} ({b})"),
            None => base_label,
        };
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
        let busy = pres.as_ref().is_some_and(|p| p.busy == Some(true));
        let checked = pres.as_ref().is_some_and(|p| p.checked == Some(true));
        let disabled = disabled_reason.is_some() || busy;
        let tip = disabled_reason
            .or_else(|| pres.as_ref().and_then(|p| p.tooltip.clone()))
            .unwrap_or_else(|| match act.decl.shortcut.as_deref() {
                Some(sc) if !sc.trim().is_empty() => format!("{} ({sc})", act.decl.label),
                _ => act.decl.label.clone(),
            });
        let icon = crate::views::plugin_ui::map_plugin_icon(act.decl.icon.as_deref());
        let btn_id = SharedString::from(format!(
            "header-plugin-action-{}-{}",
            act.plugin_id, act.decl.id
        ));
        let anchor_id = btn_id.to_string();
        let kind = act.decl.effective_kind();
        let popover_slot = act.decl.popover_slot.clone();
        let popover_active = popover_slot.as_deref().is_some_and(|ps| {
            state.active_plugin_popover.as_ref().is_some_and(|p| {
                p.plugin_id == act.plugin_id
                    && p.slot_id == ps
                    && p.placement == crate::state::PluginPopoverPlacement::HeaderRight
            })
        });

        let mut btn = Button::new(btn_id)
            .small()
            .icon(icon)
            .label(label)
            .disabled(disabled)
            .tooltip(tip);
        btn = match act.decl.effective_variant() {
            "primary" => btn.primary(),
            "ghost" => btn.ghost(),
            "danger" => btn.danger(),
            _ => btn.secondary(),
        };
        if (kind == "toggle" && checked) || (kind == "popover" && popover_active) {
            btn = btn.selected(true);
        }

        let act_click = (*act).clone();
        let anchor_for_main = anchor_id.clone();
        btn = btn.on_click(cx.listener(move |state, _, _, cx| {
            crate::views::plugin_ui::dispatch_bound_action(
                state,
                &act_click,
                &anchor_for_main,
                crate::state::PluginPopoverPlacement::HeaderRight,
                cx,
            );
        }));

        if kind == "split_button"
            && let Some(pop_slot) = popover_slot
        {
            let pid = act.plugin_id.clone();
            let split_toggle_id = SharedString::from(format!(
                "header-plugin-split-{}-{}",
                act.plugin_id, act.decl.id
            ));
            let mut chev = Button::new(split_toggle_id)
                .small()
                .icon(IconName::ChevronDown)
                .selected(popover_active);
            chev = match act.decl.effective_variant() {
                "primary" => chev.primary(),
                "ghost" => chev.ghost(),
                "danger" => chev.danger(),
                _ => chev.secondary(),
            };
            chev = chev.on_click(cx.listener(move |state, _, _, cx| {
                crate::views::plugin_ui::toggle_plugin_popover(
                    state,
                    &pid,
                    &pop_slot,
                    &anchor_id,
                    crate::state::PluginPopoverPlacement::HeaderRight,
                    cx,
                );
            }));
            elements.push(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(1.))
                    .child(btn)
                    .child(chev)
                    .into_any_element(),
            );
        } else {
            elements.push(btn.into_any_element());
        }
    }

    if visible_actions.len() > 2 {
        elements.push(
            Button::new("header-primary-overflow")
                .ghost()
                .small()
                .icon(IconName::Ellipsis)
                .selected(overflow_open)
                .tooltip("更多顶栏扩展动作")
                .on_click(cx.listener(|state, _, _, cx| {
                    let next = !matches!(
                        state.plugin_overflow_popover,
                        Some(crate::state::PluginOverflowGroup::HeaderPrimary)
                    );
                    state.close_shell_popovers();
                    if next {
                        state.plugin_overflow_popover =
                            Some(crate::state::PluginOverflowGroup::HeaderPrimary);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        );
    }

    elements
}

/// 顶栏「导入 ▾」拆分按钮与延迟下拉菜单（`gpui_kit::deferred`）。
fn render_import_split_button(
    state: &AppState,
    import_menu_open: bool,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let theme = cx.theme();
    let popover_bg = theme.popover;
    let border = theme.border;
    let radius_lg = theme.radius_lg;

    let caps = state.plugin_manager.capabilities();
    let mut plugin_import_rows: Vec<(
        photo_plugin::BoundAction,
        IconName,
        String,
        Option<String>,
        bool,
    )> = Vec::new();
    for a in caps.actions_for(photo_plugin::ActionGroupId::HeaderImportMenu) {
        if !state.evaluate_visible_when(a.decl.visible_when.as_deref(), false) {
            continue;
        }
        let pres = crate::views::plugin_ui::resolved_action_presentation(state, a, cx);
        if pres.as_ref().is_some_and(|p| p.visible == Some(false)) {
            continue;
        }
        let label = pres
            .as_ref()
            .and_then(|p| p.label.clone())
            .unwrap_or_else(|| a.decl.label.clone());
        let disabled = state
            .evaluate_action_when_reason(a.decl.effective_enable_when(), false)
            .is_some()
            || pres.as_ref().is_some_and(|p| p.enabled == Some(false));
        let icon = crate::views::plugin_ui::map_plugin_icon(a.decl.icon.as_deref());
        plugin_import_rows.push(((*a).clone(), icon, label, a.decl.shortcut.clone(), disabled));
    }

    for b in caps
        .bindings_for(photo_plugin::ExtensionPointId::IngestSource)
        .into_iter()
        .chain(caps.bindings_for(photo_plugin::ExtensionPointId::RecordImporter))
    {
        if plugin_import_rows
            .iter()
            .any(|(act, _, _, _, _)| act.plugin_id == b.plugin_id)
        {
            continue;
        }
        let action_id = b
            .decl
            .get_str("importer_id")
            .or_else(|| b.decl.get_str("source_id"))
            .or_else(|| b.decl.get_str("slot_id"))
            .unwrap_or(&b.plugin_id)
            .to_string();
        let label = b
            .decl
            .get_str("title")
            .unwrap_or(&b.plugin_name)
            .to_string();
        let icon = crate::views::plugin_ui::map_plugin_icon(b.decl.get_str("icon"));
        let synth = photo_plugin::BoundAction {
            plugin_id: b.plugin_id.clone(),
            decl: photo_plugin::ActionDecl {
                id: action_id.clone(),
                label: label.clone(),
                add_to_group: photo_plugin::ActionGroupId::HeaderImportMenu,
                when: None,
                shortcut: None,
                priority: b.decl.priority,
                command: Some(action_id),
                icon: b.decl.get_str("icon").map(str::to_string),
                variant: None,
                kind: None,
                popover_slot: None,
                anchor: None,
                visible_when: None,
                enable_when: None,
                dynamic_presentation: false,
            },
        };
        plugin_import_rows.push((synth, icon, label, None, false));
    }

    h_flex()
        .id("header-import-split")
        .relative()
        .flex_shrink_0()
        .items_center()
        .gap(px(1.))
        .on_mouse_down_out(cx.listener(|state, _, _, cx| {
            if state.import_menu_open {
                state.import_menu_open = false;
                cx.notify();
            }
        }))
        .child(
            Button::new("header-import-btn")
                .ghost()
                .small()
                .icon(IconName::Download)
                .label("导入")
                .tooltip("从存储卡或文件夹导入照片 (Ctrl+Shift+I)")
                .on_click(cx.listener(|state, _, window, cx| {
                    state.close_shell_popovers();
                    window.dispatch_action(Box::new(OpenImport), cx);
                })),
        )
        .child(
            Button::new("header-import-menu-toggle")
                .ghost()
                .small()
                .icon(IconName::ChevronDown)
                .selected(import_menu_open)
                .tooltip("更多导入与识图入口")
                .on_click(cx.listener(|state, _, _, cx| {
                    let next = !state.import_menu_open;
                    state.close_shell_popovers();
                    state.import_menu_open = next;
                    cx.notify();
                })),
        )
        .when(import_menu_open, |this| {
            let plugin_items: Vec<AnyElement> = plugin_import_rows
                .into_iter()
                .enumerate()
                .map(|(idx, (act, icon, label, shortcut, disabled))| {
                    let row_id = SharedString::from(format!(
                        "header-import-plugin-{}-{}-{idx}",
                        act.plugin_id, act.decl.id
                    ));
                    let pid_click = act.plugin_id.clone();
                    let aid_click = act.decl.id.clone();
                    let slot_click = act.decl.command.unwrap_or_else(|| aid_click.clone());
                    let label_click = label.clone();
                    import_menu_row(
                        row_id,
                        icon,
                        label,
                        shortcut.map(SharedString::from),
                        disabled,
                        cx,
                        move |state, _, window, cx| {
                            state.close_shell_popovers();
                            let ctx_snap =
                                crate::state::engine_ops::plugins::build_ui_context_snapshot(
                                    state,
                                    &pid_click,
                                    &slot_click,
                                );
                            let event = photo_plugin::UiEvent::Click {
                                id: aid_click.clone(),
                            };
                            let success_message = format!("已触发导入扩展：{label_click}");
                            let pid_task = pid_click.clone();
                            let slot_task = slot_click.clone();
                            let entity = cx.entity();
                            let _ = window;
                            defer_entity_action(cx, entity, move |app, cx| {
                                crate::state::engine_ops::plugins::dispatch_plugin_click_async(
                                    app,
                                    pid_task,
                                    slot_task,
                                    ctx_snap,
                                    event,
                                    Some(success_message),
                                    "导入扩展执行失败",
                                    cx,
                                );
                            });
                            cx.notify();
                        },
                    )
                    .into_any_element()
                })
                .collect();

            this.child(
                deferred(
                    v_flex()
                        .id("header-import-menu")
                        .test_support()
                        .occlude()
                        .absolute()
                        .top(px(30.))
                        .right_0()
                        .w(px(244.))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(radius_lg)
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .shadow(overlay_shadow())
                        .child(import_menu_row(
                            "header-import-item-photos",
                            IconName::Download,
                            "导入存储卡/目录照片…",
                            Some(SharedString::from("Ctrl+Shift+I")),
                            false,
                            cx,
                            |state, _, window, cx| {
                                state.close_shell_popovers();
                                window.dispatch_action(Box::new(OpenImport), cx);
                            },
                        ))
                        .children(plugin_items),
                )
                .with_priority(20),
            )
        })
}

fn import_menu_row<F>(
    id: impl Into<SharedString>,
    icon: IconName,
    label: impl Into<SharedString>,
    shortcut: Option<SharedString>,
    disabled: bool,
    cx: &mut Context<AppState>,
    on_click: F,
) -> impl IntoElement
where
    F: Fn(&mut AppState, &ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
{
    let id = id.into();
    let label = label.into();
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    let mono = theme.mono_font_family.clone();

    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .h(px(28.))
        .px_2()
        .rounded(radius)
        .items_center()
        .justify_between()
        .gap_2()
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(on_click))
        })
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .child(Icon::new(icon).size(px(13.)).text_color(muted))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(if disabled { muted } else { fg })
                        .child(label),
                ),
        )
        .when_some(shortcut, |row, key| {
            row.child(
                div()
                    .flex_shrink_0()
                    .font_family(mono)
                    .text_xs()
                    .text_color(muted)
                    .child(key),
            )
        })
}

/// 顶栏「显示」快捷浮层（零模糊、实心 `popover` 表面、`0.5px` 描边）。
fn render_viewing_popover(app: Entity<AppState>, viewing_open: bool) -> impl IntoElement {
    let app_change = app.clone();
    let app_content = app;

    Popover::new("viewing-control-popover")
        .anchor(Anchor::TopRight)
        .appearance(false)
        .overlay_closable(true)
        .open(viewing_open)
        .on_open_change(move |open, _window, cx| {
            let next = *open;
            app_change.update(cx, |state, cx| {
                if next {
                    state.close_shell_popovers();
                }
                if state.viewing_popover_open != next {
                    state.viewing_popover_open = next;
                    cx.notify();
                }
            });
        })
        .trigger(
            Button::new("header-viewing-control")
                .ghost()
                .small()
                .icon(IconName::Palette)
                .label("显示")
                .selected(viewing_open)
                .tooltip("外观主题、强调色、画布背景与显示设置"),
        )
        .content(move |_pop, _window, cx| {
            // 先读快照再立即释放 `app_content.read(cx)`，避免事件回调里双重借用。
            let (
                dark_mode,
                current_seed,
                viewing_bg,
                stack_mode,
                recursive,
                skip_raw,
                removable,
                current_dir,
                auto_advance,
                lights_out,
            ) = {
                let s = app_content.read(cx);
                (
                    is_dark(cx),
                    resolve_seed(s.app_config.accent_color.as_deref()),
                    s.app_config.viewing_background,
                    s.app_config.stack_mode,
                    s.scan_recursive,
                    s.scan_skip_raw,
                    s.is_current_dir_removable(),
                    s.current_dir.clone(),
                    s.app_config.auto_advance_after_mark,
                    s.lights_out,
                )
            };

            let theme = cx.theme();
            let border = theme.border;
            let fg = theme.foreground;
            let muted = theme.muted_foreground;
            let primary = theme.primary;
            let selection = theme.selection;
            let tab_bar = theme.tab_bar;
            let popover_bg = theme.popover;
            let hover_bg = theme.accent;
            let radius = theme.radius;
            let radius_lg = theme.radius_lg;

            v_flex()
                .id("viewing-popover-surface")
                .w(px(308.))
                .p_3()
                .gap_3()
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .text_xs()
                .text_color(fg)
                // ── 1. 界面外观（深色 / 浅色） ──
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(popover_section_title("界面外观", muted))
                        .child(
                            h_flex()
                                .w_full()
                                .p(px(2.))
                                .gap(px(2.))
                                .rounded(radius)
                                .bg(tab_bar)
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .child(popover_seg_item(
                                    "vp-theme-dark",
                                    "深色暗房",
                                    Some(IconName::Moon),
                                    dark_mode,
                                    cx,
                                    {
                                        let app = app_content.clone();
                                        move |_, window, cx| {
                                            app.update(cx, |s, cx| {
                                                if s.app_config.theme != ConfigTheme::Dark {
                                                    s.app_config.theme = ConfigTheme::Dark;
                                                    s.apply_theme(Some(window), cx);
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    },
                                ))
                                .child(popover_seg_item(
                                    "vp-theme-light",
                                    "浅色宣纸",
                                    Some(IconName::Sun),
                                    !dark_mode,
                                    cx,
                                    {
                                        let app = app_content.clone();
                                        move |_, window, cx| {
                                            app.update(cx, |s, cx| {
                                                if s.app_config.theme != ConfigTheme::Light {
                                                    s.app_config.theme = ConfigTheme::Light;
                                                    s.apply_theme(Some(window), cx);
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    },
                                )),
                        ),
                )
                // ── 2. 强调色（林苔 / 翠羽 / 暖岩 / 极简墨白） ──
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(popover_section_title("强调色", muted))
                        .child(
                            h_flex()
                                .w_full()
                                .gap_1p5()
                                .children(ACCENT_PRESETS.iter().map(|preset| {
                                    let selected = current_seed.eq_ignore_ascii_case(preset.hex);
                                    let swatch = hex_to_rgba(preset.hex);
                                    let mark = if prefers_dark_ink(preset.hex) {
                                        gpui_kit::black()
                                    } else {
                                        gpui_kit::white()
                                    };
                                    let hex = preset.hex;
                                    let short_name = if preset.name == "极简墨白" {
                                        "墨白"
                                    } else {
                                        preset.name
                                    };
                                    let app = app_content.clone();

                                    h_flex()
                                        .id(SharedString::from(format!("vp-accent-{hex}")))
                                        .flex_1()
                                        .items_center()
                                        .justify_center()
                                        .gap_1()
                                        .py_1()
                                        .px_1p5()
                                        .rounded(radius)
                                        .cursor_pointer()
                                        .border(BORDER_WIDTH)
                                        .border_color(if selected { primary } else { border })
                                        .bg(if selected { selection } else { tab_bar })
                                        .hover(move |s| s.border_color(primary))
                                        .child(
                                            div()
                                                .size(px(14.))
                                                .rounded(px(3.))
                                                .bg(swatch)
                                                .border(BORDER_WIDTH)
                                                .border_color(border)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when(selected, move |d| {
                                                    d.child(
                                                        Icon::new(IconName::Check)
                                                            .size(px(10.))
                                                            .text_color(mark),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(if selected { fg } else { muted })
                                                .child(short_name),
                                        )
                                        .on_click(move |_, window, cx| {
                                            app.update(cx, |s, cx| {
                                                s.set_accent(hex, Some(window), cx);
                                                s.sync_accent_input(window, cx);
                                                cx.notify();
                                            });
                                        })
                                })),
                        ),
                )
                // ── 3. Zone A 画布背景灰阶（5 档校准中性灰） ──
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(popover_section_title("画布背景（校准中性灰）", muted))
                        .child(
                            h_flex().w_full().gap_1().children(
                                [
                                    (ViewingBackground::FollowTheme, "跟随"),
                                    (ViewingBackground::Black, "纯黑"),
                                    (ViewingBackground::Charcoal, "深炭"),
                                    (ViewingBackground::MidGray, "中灰"),
                                    (ViewingBackground::Gray18, "18%"),
                                ]
                                .into_iter()
                                .map(|(bg, label)| {
                                    let selected = viewing_bg == bg;
                                    let swatch = viewing_background_rgba(bg, dark_mode);
                                    let app = app_content.clone();
                                    v_flex()
                                        .id(SharedString::from(format!("vp-canvas-{label}")))
                                        .flex_1()
                                        .items_center()
                                        .gap_1()
                                        .py_1()
                                        .px_1()
                                        .rounded(radius)
                                        .cursor_pointer()
                                        .border(BORDER_WIDTH)
                                        .border_color(if selected { primary } else { border })
                                        .bg(if selected { selection } else { tab_bar })
                                        .hover(move |s| s.border_color(primary))
                                        .child(
                                            div()
                                                .w(px(22.))
                                                .h(px(12.))
                                                .rounded(px(2.))
                                                .bg(swatch)
                                                .border(BORDER_WIDTH)
                                                .border_color(border),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(if selected { fg } else { muted })
                                                .child(label),
                                        )
                                        .on_click(move |_, _window, cx| {
                                            app.update(cx, |s, cx| {
                                                s.set_viewing_background(bg, cx);
                                            });
                                        })
                                }),
                            ),
                        ),
                )
                // ── 4. 网格堆叠模式（不堆叠 / 同名 / 连拍） ──
                .child(
                    v_flex()
                        .gap_1p5()
                        .child(popover_section_title("网格堆叠", muted))
                        .child(
                            h_flex()
                                .w_full()
                                .p(px(2.))
                                .gap(px(2.))
                                .rounded(radius)
                                .bg(tab_bar)
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .child(popover_seg_item(
                                    "vp-stack-none",
                                    "不堆叠",
                                    None,
                                    stack_mode == StackMode::None,
                                    cx,
                                    {
                                        let app = app_content.clone();
                                        move |_, _window, cx| {
                                            app.update(cx, |s, cx| {
                                                s.set_stack_mode(StackMode::None, cx);
                                            });
                                        }
                                    },
                                ))
                                .child(popover_seg_item(
                                    "vp-stack-name",
                                    "同名",
                                    None,
                                    stack_mode == StackMode::ByFileName,
                                    cx,
                                    {
                                        let app = app_content.clone();
                                        move |_, _window, cx| {
                                            app.update(cx, |s, cx| {
                                                s.set_stack_mode(StackMode::ByFileName, cx);
                                            });
                                        }
                                    },
                                ))
                                .child(popover_seg_item(
                                    "vp-stack-time",
                                    "连拍",
                                    None,
                                    stack_mode == StackMode::ByTime,
                                    cx,
                                    {
                                        let app = app_content.clone();
                                        move |_, _window, cx| {
                                            app.update(cx, |s, cx| {
                                                s.set_stack_mode(StackMode::ByTime, cx);
                                            });
                                        }
                                    },
                                )),
                        ),
                )
                // ── 5. 扫描与显示开关（含子目录 / 条件 SD RAW / 自动前进 / 熄灯） ──
                .child(
                    v_flex()
                        .pt_2()
                        .gap_1()
                        .border_t(BORDER_WIDTH)
                        .border_color(border)
                        .child(popover_toggle_row(
                            "vp-toggle-recursive",
                            "含子目录扫描",
                            recursive,
                            fg,
                            muted,
                            primary,
                            selection,
                            border,
                            hover_bg,
                            radius,
                            {
                                let app = app_content.clone();
                                let dir_opt = current_dir.clone();
                                move |_, _window, cx| {
                                    let next = !recursive;
                                    app.update(cx, |s, cx| {
                                        s.app_config.include_subdirectories = next;
                                        s.scan_recursive = next;
                                        s.save_config();
                                        cx.notify();
                                    });
                                    if let Some(dir) = dir_opt.clone() {
                                        start_scan(app.clone(), dir, next, cx);
                                    }
                                }
                            },
                        ))
                        .when(removable, |this| {
                            this.child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .py_0p5()
                                    .child(div().text_xs().text_color(fg).child("存储卡 RAW"))
                                    .child(
                                        h_flex()
                                            .p(px(2.))
                                            .gap(px(2.))
                                            .rounded(radius)
                                            .bg(tab_bar)
                                            .border(BORDER_WIDTH)
                                            .border_color(border)
                                            .child(popover_seg_item(
                                                "vp-sd-jpeg-only",
                                                "仅 JPEG",
                                                None,
                                                skip_raw,
                                                cx,
                                                {
                                                    let app = app_content.clone();
                                                    let dir_opt = current_dir.clone();
                                                    move |_, _window, cx| {
                                                        if skip_raw {
                                                            return;
                                                        }
                                                        let rec = app.update(cx, |s, _cx| {
                                                            s.app_config.skip_raw_on_removable =
                                                                true;
                                                            s.save_config();
                                                            s.scan_recursive
                                                        });
                                                        if let Some(dir) = dir_opt.clone() {
                                                            start_scan(app.clone(), dir, rec, cx);
                                                        }
                                                    }
                                                },
                                            ))
                                            .child(popover_seg_item(
                                                "vp-sd-with-raw",
                                                "含 RAW",
                                                None,
                                                !skip_raw,
                                                cx,
                                                {
                                                    let app = app_content.clone();
                                                    let dir_opt = current_dir.clone();
                                                    move |_, _window, cx| {
                                                        if !skip_raw {
                                                            return;
                                                        }
                                                        let rec = app.update(cx, |s, _cx| {
                                                            s.app_config.skip_raw_on_removable =
                                                                false;
                                                            s.save_config();
                                                            s.scan_recursive
                                                        });
                                                        if let Some(dir) = dir_opt.clone() {
                                                            start_scan(app.clone(), dir, rec, cx);
                                                        }
                                                    }
                                                },
                                            )),
                                    ),
                            )
                        })
                        .child(popover_toggle_row(
                            "vp-toggle-auto-advance",
                            "标星或标旗后自动前进",
                            auto_advance,
                            fg,
                            muted,
                            primary,
                            selection,
                            border,
                            hover_bg,
                            radius,
                            {
                                let app = app_content.clone();
                                move |_, _window, cx| {
                                    app.update(cx, |s, cx| {
                                        s.set_auto_advance(!auto_advance, cx);
                                    });
                                }
                            },
                        ))
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(popover_section_title("关灯模式 (L)", muted))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .p(px(2.))
                                        .gap(px(2.))
                                        .rounded(radius)
                                        .bg(tab_bar)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .children(
                                            [
                                                ("vp-lights-out-off", LightsOutMode::Off),
                                                ("vp-lights-out-dim", LightsOutMode::Dim),
                                                ("vp-lights-out-blackout", LightsOutMode::Blackout),
                                            ]
                                            .into_iter()
                                            .map(
                                                |(id, target)| {
                                                    let app = app_content.clone();
                                                    popover_seg_item(
                                                        id,
                                                        target.label(),
                                                        None,
                                                        lights_out == target,
                                                        cx,
                                                        move |_, _window, cx| {
                                                            app.update(cx, |s, cx| {
                                                                s.set_lights_out(target, cx);
                                                            });
                                                        },
                                                    )
                                                },
                                            ),
                                        ),
                                ),
                        ),
                )
        })
}

fn popover_section_title(title: &'static str, color: gpui_kit::Hsla) -> impl IntoElement {
    div()
        .text_xs()
        .font_semibold()
        .text_color(color)
        .child(title)
}

fn popover_seg_item(
    id: &'static str,
    label: &'static str,
    icon: Option<IconName>,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let popover = theme.popover;
    let border = theme.border;
    h_flex()
        .id(id)
        .flex_1()
        .items_center()
        .justify_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded(px(3.))
        .cursor_pointer()
        .text_xs()
        .border(BORDER_WIDTH)
        .when(active, |d| {
            d.bg(popover)
                .text_color(fg)
                .font_medium()
                .border_color(border)
        })
        .when(!active, |d| {
            d.border_color(gpui_kit::rgba(0x0000_0000))
                .text_color(muted)
                .hover(move |s| s.text_color(fg))
        })
        .when_some(icon, |d, ic| d.child(Icon::new(ic).size(px(12.))))
        .child(label)
        .on_click(on_click)
}

#[allow(clippy::too_many_arguments)]
fn popover_toggle_row(
    id: &'static str,
    label: &'static str,
    checked: bool,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
    primary: gpui_kit::Hsla,
    selection: gpui_kit::Hsla,
    border: gpui_kit::Hsla,
    hover_bg: gpui_kit::Hsla,
    radius: gpui_kit::Pixels,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .w_full()
        .items_center()
        .justify_between()
        .px_1p5()
        .py_1()
        .rounded(radius)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(div().text_xs().text_color(fg).child(label))
        .child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(radius)
                .border(BORDER_WIDTH)
                .border_color(if checked { primary } else { border })
                .bg(if checked {
                    selection
                } else {
                    gpui_kit::rgba(0x0000_0000).into()
                })
                .text_xs()
                .font_medium()
                .text_color(if checked { primary } else { muted })
                .child(if checked { "开启" } else { "关闭" }),
        )
        .on_click(on_click)
}

fn nav_icon_button<F>(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    enabled: bool,
    cx: &mut Context<AppState>,
    handler: F,
) -> Button
where
    F: Fn(&mut AppState, &ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
{
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(icon)
        .tooltip(tooltip)
        .disabled(!enabled)
        .on_click(cx.listener(handler))
}

/// 返回按钮的落点：最近浏览里第一个不等于当前目录的位置。
fn back_target(state: &AppState) -> Option<PathBuf> {
    let current = state.current_dir.as_deref()?;
    state
        .recent_dirs
        .iter()
        .find(|d| d.as_path() != current)
        .cloned()
}

/// 把当前路径切成精简面包屑：保留最后 3 段，确保 1366×768 零溢出。
fn breadcrumb_segments(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut acc = PathBuf::new();
    for comp in dir.components() {
        match comp {
            std::path::Component::RootDir => acc.push(comp.as_os_str()),
            std::path::Component::Normal(name) => {
                acc.push(name);
                out.push((name.to_string_lossy().to_string(), acc.clone()));
            }
            std::path::Component::CurDir => {}
            other => acc.push(other.as_os_str()),
        }
    }
    const KEEP: usize = 3;
    if out.len() > KEEP {
        out.split_off(out.len() - KEEP)
    } else {
        out
    }
}

/// 面包屑节点：`/` 分隔，祖先段可点击跳转，末段高亮截断。
fn render_breadcrumb(
    segments: &[(String, PathBuf)],
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let theme = cx.theme();
    let hover_bg = theme.accent;
    let muted = theme.muted_foreground;
    let foreground = theme.foreground;
    let radius = theme.radius;
    let mut out: Vec<AnyElement> = Vec::new();
    let last = segments.len().saturating_sub(1);
    for (i, (name, path)) in segments.iter().enumerate() {
        if i > 0 {
            out.push(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(muted)
                    .child("/")
                    .into_any_element(),
            );
        }
        if i == last {
            let full_tip: SharedString = path.to_string_lossy().to_string().into();
            out.push(
                div()
                    .id("header-crumb-current")
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .font_medium()
                    .text_color(foreground)
                    .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                    .child(name.clone())
                    .into_any_element(),
            );
        } else {
            let target = path.clone();
            let full_tip: SharedString = path.to_string_lossy().to_string().into();
            out.push(
                div()
                    .id(SharedString::from(format!("header-crumb-{i}")))
                    .flex_shrink_0()
                    .max_w(px(110.))
                    .truncate()
                    .px_1()
                    .py_0p5()
                    .rounded(radius)
                    .cursor_pointer()
                    .text_xs()
                    .text_color(muted)
                    .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                    .hover(move |s| s.bg(hover_bg).text_color(foreground))
                    .on_click(cx.listener(move |_state, _, _, cx| {
                        let target = target.clone();
                        let entity = cx.entity().clone();
                        defer_entity_action(cx, entity, move |entity, cx| {
                            let recursive = entity.read(cx).scan_recursive;
                            start_scan(entity, target, recursive, cx);
                        });
                    }))
                    .child(name.clone())
                    .into_any_element(),
            );
        }
    }
    out
}
