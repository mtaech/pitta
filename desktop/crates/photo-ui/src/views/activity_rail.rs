//! 左侧垂直活动轨（38px 宽，0.5px 右发丝线，零中点 `·`，零左边缘彩条）。
//!
//! 承载一级主视图路由（图库 / 预览 / 名录 / 足迹地图）、左停靠区面板切换与折叠，
//! 以及快速识图、插件管理、设置等系统入口。

use gpui_kit::assets::IconName;
use gpui_kit::base::Popover;
use gpui_kit::component::dock::DockPlacement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, ClickEvent, Context, Hsla, IntoElement, SharedString, TestSupportExt as _,
    Window, div, prelude::*, px,
};
use photo_plugin::ExtensionPointId;

use crate::actions::OpenSettings;
use crate::model::workspace::{ACTIVITY_RAIL_WIDTH, ToolWindowPlacement};
use crate::state::{ActiveDialog, AppState, ViewMode};
use crate::theme::{BORDER_WIDTH, overlay_shadow, semantic_colors};
use crate::views::dock_panels::{DockPanelKind, active_left_panel};

const MAX_RAIL_CENTER_VIEWS: usize = 6;
const MAX_RAIL_BOTTOM_ACTIONS: usize = 3;

pub fn render_activity_rail(
    state: &AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let (left_open, left_active) = state
        .dock_area
        .as_ref()
        .map(|area| {
            let a = area.read(cx);
            (
                a.is_dock_open(DockPlacement::Left),
                active_left_panel(area, cx),
            )
        })
        .unwrap_or((false, None));

    let view_mode = state.view_mode;
    let plugin_center = state.active_plugin_center_view.as_deref();
    let left_plugin_tool = state.active_plugin_tool_window_for("left");
    let preview_disabled = state.items.is_empty() || state.primary_selected_meta().is_none();
    let plugins_active = state.active_dialog == Some(ActiveDialog::Plugins);
    let settings_active = state.active_dialog == Some(ActiveDialog::Settings);

    let alert_stats = state.plugin_alert_stats();
    let alert_count = alert_stats.total_alerts;
    let plugins_tooltip = if alert_count > 0 {
        format!("插件管理 ({alert_count} 项提醒，Ctrl+Shift+X)")
    } else {
        "插件管理 (Ctrl+Shift+X)".to_string()
    };

    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let bg = theme.title_bar;
    let border = theme.border;
    let popover_bg = theme.popover;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let hover_bg = theme.accent;
    let selection = theme.selection;
    let primary = theme.primary;
    let radius = theme.radius;
    let radius_lg = theme.radius_lg;
    let caps = state.plugin_manager.capabilities();

    // ── 上段：中央主视图（内置 + 外部 UiCenterView，超过 6 项折叠进 rail `⋯`） ──
    let mut center_buttons: Vec<AnyElement> = Vec::new();
    center_buttons.push(
        rail_button(
            "rail-view-grid",
            IconName::LayoutGrid,
            "图库 (G)",
            plugin_center.is_none() && view_mode == ViewMode::Grid,
            false,
            None,
            cx,
            |state, _, window, cx| {
                if state.crop_mode {
                    state.confirm_crop(Some(window), cx);
                }
                state.leave_plugin_center_view(cx);
                state.view_mode = ViewMode::Grid;
                state.cancel_all_preview_loads();
                cx.notify();
            },
        )
        .into_any_element(),
    );
    center_buttons.push(
        rail_button(
            "rail-view-preview",
            IconName::Image,
            "预览 (G)",
            plugin_center.is_none() && view_mode == ViewMode::Preview,
            preview_disabled,
            None,
            cx,
            |state, _, window, cx| {
                if state.primary_selected_meta().is_some() {
                    if state.crop_mode {
                        state.confirm_crop(Some(window), cx);
                    }
                    state.leave_plugin_center_view(cx);
                    state.view_mode = ViewMode::Preview;
                    state.preview_zoom = 1.0;
                    state.preview_pan = (0.0, 0.0);
                    state.preview_drag_start = None;
                    cx.notify();
                }
            },
        )
        .into_any_element(),
    );
    let external_center_views: Vec<(String, String, String, IconName)> = caps
        .bindings_for(ExtensionPointId::UiCenterView)
        .into_iter()
        .filter(|b| state.evaluate_visible_when(b.decl.visible_when(), false))
        .map(|b| {
            let slot_id = b
                .decl
                .get_str("slot_id")
                .or_else(|| b.decl.get_str("view_id"))
                .unwrap_or(&b.plugin_id)
                .to_string();
            let title = b
                .decl
                .get_str("title")
                .unwrap_or(&b.plugin_name)
                .to_string();
            let icon = crate::views::plugin_ui::map_plugin_icon(b.decl.get_str("icon"));
            (b.plugin_id.clone(), slot_id, title, icon)
        })
        .collect();

    let mut overflow_center_views: Vec<(String, String, String, IconName)> = Vec::new();
    let direct_limit = if center_buttons.len() + external_center_views.len() > MAX_RAIL_CENTER_VIEWS
    {
        MAX_RAIL_CENTER_VIEWS - 1
    } else {
        MAX_RAIL_CENTER_VIEWS
    };

    for (plugin_id, slot_id, title, icon) in external_center_views {
        if center_buttons.len() < direct_limit {
            let key = format!("{plugin_id}::{slot_id}");
            let active = plugin_center == Some(key.as_str());
            let pid = plugin_id.clone();
            let sid = slot_id.clone();
            center_buttons.push(
                rail_button(
                    SharedString::from(format!("rail-plugin-view-{plugin_id}-{slot_id}")),
                    icon,
                    SharedString::from(title),
                    active,
                    false,
                    None,
                    cx,
                    move |state, _, window, cx| {
                        if state.crop_mode {
                            state.confirm_crop(Some(window), cx);
                        }
                        state.activate_plugin_center_view(&pid, &sid, cx);
                    },
                )
                .into_any_element(),
            );
        } else {
            overflow_center_views.push((plugin_id, slot_id, title, icon));
        }
    }

    if !overflow_center_views.is_empty() {
        let app_ovf = cx.entity().clone();
        let any_ovf_active = overflow_center_views.iter().any(|(pid, sid, _, _)| {
            let key = format!("{pid}::{sid}");
            plugin_center == Some(key.as_str())
        });
        let trigger = div()
            .id("rail-center-overflow")
            .test_support()
            .w(px(28.))
            .h(px(28.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius)
            .border(BORDER_WIDTH)
            .when(any_ovf_active, |d| {
                d.bg(selection).border_color(primary.opacity(0.5))
            })
            .when(!any_ovf_active, |d| {
                d.border_color(gpui_kit::rgba(0x0000_0000))
                    .hover(move |s| s.bg(hover_bg))
            })
            .cursor_pointer()
            .tooltip(|window, cx| Tooltip::new("更多插件主视图").build(window, cx))
            .child(
                Icon::new(IconName::Ellipsis)
                    .size(px(15.))
                    .text_color(if any_ovf_active { primary } else { muted }),
            )
            .into_any_element();

        let ovf_items = overflow_center_views;
        center_buttons.push(
            Popover::new("rail-center-overflow-popover")
                .anchor(Anchor::TopLeft)
                .offset(px(4.))
                .overlay_closable(true)
                .trigger_with(move |_open, _window, _cx| trigger)
                .content(move |_pop, _window, cx| {
                    let cur_center = app_ovf.read(cx).active_plugin_center_view.clone();
                    let pop_entity = cx.entity().clone();
                    v_flex()
                        .id("rail-center-overflow-menu")
                        .w(px(200.))
                        .p_1()
                        .gap_0p5()
                        .rounded(radius_lg)
                        .bg(popover_bg)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .shadow(overlay_shadow())
                        .children(ovf_items.iter().enumerate().map(
                            |(i, (pid, sid, title, icon))| {
                                let key = format!("{pid}::{sid}");
                                let active = cur_center.as_deref() == Some(key.as_str());
                                let pid_click = pid.clone();
                                let sid_click = sid.clone();
                                let app_click = app_ovf.clone();
                                let pop_close = pop_entity.clone();
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "rail-ovf-item-{pid}-{sid}-{i}"
                                    )))
                                    .w_full()
                                    .h(px(26.))
                                    .px_2()
                                    .gap_2()
                                    .items_center()
                                    .rounded(radius)
                                    .cursor_pointer()
                                    .when(active, |d| d.bg(selection))
                                    .when(!active, |d| d.hover(move |s| s.bg(hover_bg)))
                                    .on_click(move |_, window, cx| {
                                        app_click.update(cx, |state, cx| {
                                            if state.crop_mode {
                                                state.confirm_crop(Some(window), cx);
                                            }
                                            state.activate_plugin_center_view(
                                                &pid_click, &sid_click, cx,
                                            );
                                        });
                                        pop_close.update(cx, |p, cx| p.dismiss(window, cx));
                                    })
                                    .child(Icon::new(*icon).size(px(13.)).text_color(if active {
                                        primary
                                    } else {
                                        muted
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_xs()
                                            .text_color(if active { primary } else { fg })
                                            .child(title.clone()),
                                    )
                            },
                        ))
                        .into_any_element()
                })
                .into_any_element(),
        );
    }

    // ── 中段：左停靠区面板切换（内置 + 外部 UiToolWindow placement="left"） ──
    let mut left_tool_buttons: Vec<AnyElement> = vec![
        rail_button(
            "rail-left-explorer",
            IconName::FolderTree,
            "资源与视图 (Ctrl+[)",
            left_open && left_active == Some(DockPanelKind::FileTree) && left_plugin_tool.is_none(),
            false,
            None,
            cx,
            |state, _, window, cx| {
                state.activate_or_toggle_left_panel(DockPanelKind::FileTree, window, cx);
            },
        )
        .into_any_element(),
        rail_button(
            "rail-left-batch",
            IconName::Layers,
            "批处理",
            left_open && left_active == Some(DockPanelKind::BatchOps) && left_plugin_tool.is_none(),
            false,
            None,
            cx,
            |state, _, window, cx| {
                state.activate_or_toggle_left_panel(DockPanelKind::BatchOps, window, cx);
            },
        )
        .into_any_element(),
    ];

    for b in caps
        .bindings_for(ExtensionPointId::UiToolWindow)
        .into_iter()
        .filter(|b| {
            b.decl.placement() == Some("left")
                && state.evaluate_visible_when(b.decl.visible_when(), false)
        })
    {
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
        let icon = crate::views::plugin_ui::map_plugin_icon(b.decl.get_str("icon"));
        let active = left_open
            && left_plugin_tool
                .as_ref()
                .is_some_and(|(ap, asid, _)| ap == &b.plugin_id && asid == &slot_id);
        let badge_dot = b
            .decl
            .badge()
            .is_some_and(|s| !s.trim().is_empty())
            .then_some(primary);
        let pid = b.plugin_id.clone();
        let sid = slot_id.clone();
        left_tool_buttons.push(
            rail_button(
                SharedString::from(format!("rail-plugin-tool-{}-{slot_id}", b.plugin_id)),
                icon,
                SharedString::from(title),
                active,
                false,
                badge_dot,
                cx,
                move |state, _, window, cx| {
                    state.toggle_plugin_tool_window(
                        &pid,
                        &sid,
                        ToolWindowPlacement::Left,
                        window,
                        cx,
                    );
                },
            )
            .into_any_element(),
        );
    }

    let rail_bottom_actions: Vec<AnyElement> = {
        let visible_bottom: Vec<&photo_plugin::BoundAction> = caps
            .actions_for(photo_plugin::ActionGroupId::ActivityRailBottom)
            .into_iter()
            .filter(|a| state.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
            .filter(|a| {
                crate::views::plugin_ui::resolved_action_presentation(state, a, cx)
                    .is_none_or(|p| p.visible != Some(false))
            })
            .collect();
        let mut btns: Vec<AnyElement> = visible_bottom
            .iter()
            .take(MAX_RAIL_BOTTOM_ACTIONS)
            .map(|act| {
                let pres = crate::views::plugin_ui::resolved_action_presentation(state, act, cx);
                let label = pres
                    .as_ref()
                    .and_then(|p| p.label.clone())
                    .unwrap_or_else(|| act.decl.label.clone());
                let disabled = state
                    .evaluate_action_when_reason(act.decl.effective_enable_when(), false)
                    .is_some()
                    || pres.as_ref().is_some_and(|p| p.enabled == Some(false));
                let badge_dot = pres
                    .as_ref()
                    .and_then(|p| p.badge_text.as_deref())
                    .is_some_and(|b| !b.trim().is_empty())
                    .then_some(primary);
                let active = pres.as_ref().is_some_and(|p| p.checked == Some(true))
                    || act.decl.popover_slot.as_deref().is_some_and(|ps| {
                        state.active_plugin_popover.as_ref().is_some_and(|p| {
                            p.plugin_id == act.plugin_id
                                && p.slot_id == ps
                                && p.placement == crate::state::PluginPopoverPlacement::LeftRail
                        })
                    });
                let tip = pres
                    .as_ref()
                    .and_then(|p| p.tooltip.clone())
                    .unwrap_or(label);
                let icon = crate::views::plugin_ui::map_plugin_icon(act.decl.icon.as_deref());
                let btn_id = SharedString::from(format!(
                    "rail-plugin-action-{}-{}",
                    act.plugin_id, act.decl.id
                ));
                let anchor_id = btn_id.to_string();
                let act_click = (*act).clone();
                rail_button(
                    btn_id,
                    icon,
                    SharedString::from(tip),
                    active,
                    disabled,
                    badge_dot,
                    cx,
                    move |state, _, _, cx| {
                        crate::views::plugin_ui::dispatch_bound_action(
                            state,
                            &act_click,
                            &anchor_id,
                            crate::state::PluginPopoverPlacement::LeftRail,
                            cx,
                        );
                    },
                )
                .into_any_element()
            })
            .collect();
        if visible_bottom.len() > MAX_RAIL_BOTTOM_ACTIONS {
            let overflow_active = state.plugin_overflow_popover
                == Some(crate::state::PluginOverflowGroup::ActivityRailBottom);
            btns.push(
                rail_button(
                    "rail-bottom-overflow",
                    IconName::Ellipsis,
                    "更多活动轨扩展动作",
                    overflow_active,
                    false,
                    None,
                    cx,
                    |state, _, _, cx| {
                        let next = !matches!(
                            state.plugin_overflow_popover,
                            Some(crate::state::PluginOverflowGroup::ActivityRailBottom)
                        );
                        state.close_shell_popovers();
                        if next {
                            state.plugin_overflow_popover =
                                Some(crate::state::PluginOverflowGroup::ActivityRailBottom);
                        }
                        cx.notify();
                    },
                )
                .into_any_element(),
            );
        }
        btns
    };

    v_flex()
        .id("activity-rail")
        .test_support()
        .w(px(ACTIVITY_RAIL_WIDTH))
        .h_full()
        .flex_shrink_0()
        .items_center()
        .py_1p5()
        .gap_1()
        .bg(bg)
        .border_r(BORDER_WIDTH)
        .border_color(border)
        // ── 上段：中央主视图（ViewMode + 外部 UiCenterView） ──
        .children(center_buttons)
        // 0.5px 水平发丝分隔线
        .child(div().w(px(20.)).h(BORDER_WIDTH).my_1().bg(border))
        // ── 中段：左停靠区面板切换（再点已激活面板自动折叠） ──
        .children(left_tool_buttons)
        // ── 下段：系统级模态入口与插件扩展动作（沉底） ──
        .child(
            v_flex()
                .mt_auto()
                .items_center()
                .gap_1()
                .children(rail_bottom_actions)
                .child(rail_button(
                    "rail-plugins",
                    IconName::Blocks,
                    plugins_tooltip,
                    plugins_active,
                    false,
                    (alert_count > 0).then_some(sem.removable_amber),
                    cx,
                    |state, _, _, cx| {
                        state.open_plugins_dialog(cx);
                    },
                ))
                .child(rail_button(
                    "rail-settings",
                    IconName::Settings,
                    "设置 (Ctrl+,)",
                    settings_active,
                    false,
                    None,
                    cx,
                    |_state, _, window, cx| {
                        window.dispatch_action(Box::new(OpenSettings), cx);
                    },
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn rail_button<F>(
    id: impl Into<SharedString>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    badge_dot: Option<Hsla>,
    cx: &mut Context<AppState>,
    on_click: F,
) -> impl IntoElement
where
    F: Fn(&mut AppState, &ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
{
    let id = id.into();
    let tooltip = tooltip.into();
    let theme = cx.theme();
    let selection = theme.selection;
    let primary = theme.primary;
    let muted = theme.muted_foreground;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    let transparent = gpui_kit::rgba(0x0000_0000);

    div()
        .id(id)
        .test_support()
        .relative()
        .w(px(28.))
        .h(px(28.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius)
        .border(BORDER_WIDTH)
        .when(active && !disabled, |d| {
            d.bg(selection).border_color(primary.opacity(0.5))
        })
        .when(!active || disabled, |d| d.border_color(transparent))
        .when(disabled, |d| d.opacity(0.4).cursor_default())
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(on_click))
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(
            Icon::new(icon)
                .size(px(15.))
                .text_color(if active && !disabled { primary } else { muted }),
        )
        .when_some(badge_dot, |d, color| {
            d.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .w(px(5.))
                    .h(px(5.))
                    .rounded_full()
                    .bg(color),
            )
        })
}
