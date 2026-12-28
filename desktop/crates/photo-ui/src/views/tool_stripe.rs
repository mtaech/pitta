//! 右侧垂直工具边条（32px 宽，0.5px 左发丝线，零中点 `·`，零边缘彩条）。
//!
//! 驱动右侧停靠区面板切换（信息 / 调整 / 校核 / 保存），点击已激活面板图标直接折叠右栏，
//! 底部锚定 `Ctrl+J` 底部宽幅工具抽屉开关。

use gpui_kit::assets::IconName;
use gpui_kit::component::dock::DockPlacement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, v_flex};
use gpui_kit::{
    AnyElement, ClickEvent, Context, Hsla, IntoElement, SharedString, TestSupportExt as _, Window,
    div, prelude::*, px,
};
use photo_plugin::ExtensionPointId;

use crate::model::workspace::{TOOL_STRIPE_WIDTH, ToolWindowPlacement};
use crate::state::AppState;
use crate::theme::{BORDER_WIDTH, semantic_colors};
use crate::views::dock_panels::{DockPanelKind, active_right_panel};

pub fn render_tool_stripe(
    state: &AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let (right_open, right_active, bottom_open) = state
        .dock_area
        .as_ref()
        .map(|area| {
            let a = area.read(cx);
            (
                a.is_dock_open(DockPlacement::Right),
                active_right_panel(area, cx),
                a.is_dock_open(DockPlacement::Bottom),
            )
        })
        .unwrap_or((false, None, false));

    let right_plugin_tool = state.active_plugin_tool_window_for("right");
    let caps = state.plugin_manager.capabilities();
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let bg = theme.title_bar;
    let border = theme.border;
    let primary = theme.primary;

    let right_plugin_buttons: Vec<AnyElement> = caps
        .bindings_for(ExtensionPointId::UiToolWindow)
        .into_iter()
        .filter(|b| {
            b.decl.placement().unwrap_or("right") == "right"
                && state.evaluate_visible_when(b.decl.visible_when(), false)
        })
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
            let icon = crate::views::plugin_ui::map_plugin_icon(b.decl.get_str("icon"));
            let active = right_open
                && right_plugin_tool
                    .as_ref()
                    .is_some_and(|(ap, asid, _)| ap == &b.plugin_id && asid == &slot_id);
            let dyn_pres =
                crate::views::plugin_ui::cached_action_presentation(&b.plugin_id, &slot_id);
            let badge_dot = dyn_pres
                .as_ref()
                .and_then(|p| {
                    p.badge_text
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|_| match p.badge_tone {
                            Some(photo_plugin::SemanticTone::Warning) => sem.review,
                            Some(photo_plugin::SemanticTone::Success) => sem.verified,
                            Some(photo_plugin::SemanticTone::Danger) => sem.reject,
                            _ => primary,
                        })
                })
                .or_else(|| {
                    b.decl
                        .badge()
                        .is_some_and(|s| !s.trim().is_empty())
                        .then_some(primary)
                });
            let pid = b.plugin_id.clone();
            let sid = slot_id.clone();
            stripe_button(
                SharedString::from(format!("stripe-plugin-{}-{slot_id}", b.plugin_id)),
                icon,
                SharedString::from(title),
                active,
                badge_dot,
                cx,
                move |state, _, window, cx| {
                    state.toggle_plugin_tool_window(
                        &pid,
                        &sid,
                        ToolWindowPlacement::Right,
                        window,
                        cx,
                    );
                },
            )
            .into_any_element()
        })
        .collect();

    v_flex()
        .id("tool-stripe")
        .test_support()
        .w(px(TOOL_STRIPE_WIDTH))
        .h_full()
        .flex_shrink_0()
        .items_center()
        .py_1p5()
        .gap_1()
        .bg(bg)
        .border_l(BORDER_WIDTH)
        .border_color(border)
        // ── 上段：右停靠区面板切换（再点已激活面板自动折叠右栏） ──
        .child(stripe_button(
            "stripe-right-info",
            IconName::Info,
            "信息 (Alt+1)",
            right_open && right_plugin_tool.is_none() && right_active == Some(DockPanelKind::Info),
            None,
            cx,
            |state, _, window, cx| {
                state.activate_or_toggle_right_panel(DockPanelKind::Info, window, cx);
            },
        ))
        .child(stripe_button(
            "stripe-right-adjust",
            IconName::SlidersHorizontal,
            "调整 (Alt+2)",
            right_open
                && right_plugin_tool.is_none()
                && right_active == Some(DockPanelKind::Adjustments),
            None,
            cx,
            |state, _, window, cx| {
                state.activate_or_toggle_right_panel(DockPanelKind::Adjustments, window, cx);
            },
        ))
        .child(stripe_button(
            "stripe-right-copy",
            IconName::FolderInput,
            "保存",
            right_open && right_plugin_tool.is_none() && right_active == Some(DockPanelKind::Copy),
            None,
            cx,
            |state, _, window, cx| {
                state.activate_or_toggle_right_panel(DockPanelKind::Copy, window, cx);
            },
        ))
        // ── 外部插件右栏面板按钮（0.5px 分割线后挂载） ──
        .when(!right_plugin_buttons.is_empty(), |col| {
            col.child(div().w(px(16.)).h(BORDER_WIDTH).my_1().bg(border))
                .children(right_plugin_buttons)
        })
        // ── 下段锚点：底部宽幅面板开关 ──
        .child(
            v_flex()
                .mt_auto()
                .items_center()
                .gap_1()
                .child(stripe_button(
                    "stripe-bottom-toggle",
                    IconName::PanelBottom,
                    "底部面板 (Ctrl+J)",
                    bottom_open,
                    None,
                    cx,
                    |state, _, window, cx| {
                        state.toggle_bottom_panel(window, cx);
                    },
                )),
        )
}

fn stripe_button<F>(
    id: impl Into<SharedString>,
    icon: IconName,
    tooltip: impl Into<SharedString>,
    active: bool,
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
        .w(px(24.))
        .h(px(24.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius)
        .border(BORDER_WIDTH)
        .cursor_pointer()
        .when(active, |d| {
            d.bg(selection).border_color(primary.opacity(0.5))
        })
        .when(!active, |d| {
            d.border_color(transparent).hover(move |s| s.bg(hover_bg))
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .on_click(cx.listener(on_click))
        .child(
            Icon::new(icon)
                .size(px(14.))
                .text_color(if active { primary } else { muted }),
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
