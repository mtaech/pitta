//! 照片右键菜单浮层（§13.4 + `DESIGN_SYSTEM.md` §7.1）：键盘导航 + 最大高度滚动 + `0.5px` 发丝边框。
//!
//! 保持与 `model::context_menu::menu_height` 精确对齐（单项高 `ITEM_H = 28px`，`py_1` 内边距），
//! 确保 10 项在常规窗口一次看全不出现伪滚动条，并完整保留 `Role::Menu` / `Role::MenuItem` 无障碍属性。

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    Context, IntoElement, MouseButton, Role, SharedString, TestSupportExt as _, Window, div,
    prelude::*, px,
};

use crate::model::context_menu::{ContextMenuAction, ITEM_H, menu_height};
use crate::state::AppState;
use crate::state::app_state::PhotoContextMenu;
use crate::state::engine_ops::defer_entity_action;
use crate::theme::{BORDER_WIDTH, semantic_colors};

const MENU_W: f32 = 276.0;

/// 关菜单 + 派发动作（点击与回车共用；动作本身必须 defer 到实体归还之后）
pub fn run_context_menu_action(
    state: &mut AppState,
    action: ContextMenuAction,
    target: String,
    cx: &mut Context<AppState>,
) {
    let plugin_action = match action {
        ContextMenuAction::PluginAction(idx) => state
            .context_menu
            .as_ref()
            .and_then(|menu| menu.plugin_actions.get(idx))
            .cloned(),
        _ => None,
    };
    state.context_menu = None;
    cx.notify();
    let entity = cx.entity().clone();
    if let Some(plugin_action) = plugin_action {
        defer_entity_action(cx, entity, move |entity, cx| {
            run_plugin_context_menu_action(entity, plugin_action, target, cx);
        });
    } else {
        defer_entity_action(cx, entity, move |entity, cx| {
            crate::state::engine_ops::apply_context_menu_action(entity, action, target, cx);
        });
    }
}

fn run_plugin_context_menu_action(
    app: gpui_kit::Entity<AppState>,
    action: crate::model::context_menu::PluginContextAction,
    target: String,
    cx: &mut gpui_kit::App,
) {
    let plugin_id = action.plugin_id;
    let action_id = action.action_id;
    let slot_id = action.command.unwrap_or_else(|| action_id.clone());
    let label = action.label;
    let ctx_snap = app.update(cx, |state, cx| {
        let Some(idx) = state.items.iter().position(|m| m.primary_path == target) else {
            state.set_status_message("该照片已不在当前目录（可能刚被移动或删除）");
            cx.notify();
            return None;
        };
        if let Some(when) = state
            .plugin_manager
            .capabilities()
            .actions_for(photo_plugin::ActionGroupId::PhotoContextMenu)
            .into_iter()
            .find(|a| a.plugin_id == plugin_id && a.decl.id == action_id)
            .and_then(|a| a.decl.effective_enable_when().map(str::to_string))
        {
            if !state.evaluate_action_when(Some(when.as_str()), true) {
                let reason = state
                    .evaluate_action_when_reason(Some(when.as_str()), true)
                    .unwrap_or("当前条件不满足");
                state.set_status_message(format!("当前不可执行：{reason}"));
                cx.notify();
                return None;
            }
        }
        state.focus_selection_on(idx);
        let snap = crate::state::engine_ops::plugins::build_ui_context_snapshot(
            state, &plugin_id, &slot_id,
        );
        cx.notify();
        Some(snap)
    });
    let Some(ctx_snap) = ctx_snap else {
        return;
    };
    crate::state::engine_ops::plugins::dispatch_plugin_click_async(
        app,
        plugin_id,
        slot_id,
        ctx_snap,
        photo_plugin::UiEvent::Click { id: action_id },
        Some(format!("已触发插件动作：{label}")),
        "插件动作执行失败",
        cx,
    );
}

fn action_icon_and_shortcut(action: ContextMenuAction) -> (IconName, &'static str, bool) {
    match action {
        ContextMenuAction::OpenPreview => (IconName::Eye, "G", false),
        ContextMenuAction::PlayExternal => (IconName::Play, "Enter", false),
        ContextMenuAction::CopyImage => (IconName::Image, "", false),
        ContextMenuAction::CopyPath => (IconName::Copy, "", false),
        ContextMenuAction::OpenFolder => (IconName::FolderOpen, "", false),
        ContextMenuAction::SetPick => (IconName::Check, "P", false),
        ContextMenuAction::SetReject => (IconName::X, "X", false),
        ContextMenuAction::ClearFlag => (IconName::Minus, "U", false),
        ContextMenuAction::RateFive => (IconName::Star, "5", false),
        ContextMenuAction::MoveToTrash => (IconName::Delete, "Del", true),
        ContextMenuAction::CorrectSubject(_) => (IconName::BookOpen, "", false),
        ContextMenuAction::DeleteSubject(_) => (IconName::X, "", true),
        ContextMenuAction::PluginAction(_) => (IconName::Blocks, "", false),
    }
}

pub fn render_photo_context_menu(
    state: &AppState,
    menu: &PhotoContextMenu,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    let viewport = window.viewport_size();
    let viewport_h = f32::from(viewport.height);
    let height = menu_height(menu.items.len(), viewport_h);
    let x = menu
        .x
        .min((f32::from(viewport.width) - MENU_W - 6.0).max(0.0));
    let y = menu
        .y
        .min((f32::from(viewport.height) - height - 6.0).max(0.0));

    let sem = semantic_colors(cx);
    let (popover_bg, border, fg, muted, primary, selection, radius, radius_lg, mono) = {
        let t = cx.theme();
        (
            t.popover,
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.selection,
            t.radius,
            t.radius_lg,
            t.mono_font_family.clone(),
        )
    };

    let rows = v_flex()
        .w_full()
        .py_1()
        .px_1()
        .children(menu.items.iter().enumerate().map(|(i, item)| {
            let action = item.action;
            let target = menu.target.clone();
            let disabled = item.disabled;
            let highlighted = i == menu.selected && !disabled;
            let (mut icon_name, shortcut, is_danger) = action_icon_and_shortcut(action);
            if let ContextMenuAction::PluginAction(idx) = action
                && let Some(icon_str) = menu.plugin_actions.get(idx).and_then(|a| a.icon.as_deref())
            {
                icon_name = crate::views::plugin_ui::map_plugin_icon(Some(icon_str));
            }
            let group_divider = matches!(
                action,
                ContextMenuAction::SetPick | ContextMenuAction::MoveToTrash
            ) && i > 0
                || matches!(action, ContextMenuAction::PluginAction(_))
                    && !matches!(
                        i.checked_sub(1)
                            .and_then(|prev| menu.items.get(prev))
                            .map(|it| it.action),
                        Some(ContextMenuAction::PluginAction(_))
                    );

            let icon_color = match action {
                ContextMenuAction::SetPick => sem.pick,
                ContextMenuAction::SetReject
                | ContextMenuAction::MoveToTrash
                | ContextMenuAction::DeleteSubject(_) => sem.reject,
                ContextMenuAction::RateFive => sem.rating,
                ContextMenuAction::PlayExternal
                | ContextMenuAction::CorrectSubject(_)
                | ContextMenuAction::PluginAction(_) => primary,
                _ => muted,
            };
            let label_color = if is_danger { sem.reject } else { fg };
            let highlight_bg = if is_danger {
                sem.reject.opacity(0.14)
            } else {
                selection
            };

            div()
                .id(SharedString::from(format!("context-menu-item-{i}")))
                .w_full()
                .h(px(ITEM_H))
                .px_2()
                .rounded(radius)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .when(group_divider, |this| {
                    this.border_t(BORDER_WIDTH)
                        .border_color(border.opacity(0.55))
                })
                .when(disabled, |this| this.opacity(0.42))
                .when(!disabled, |this| this.cursor_pointer())
                .when(highlighted, |this| this.bg(highlight_bg))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(icon_name).size(px(13.)).text_color(icon_color))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(label_color)
                                .child(item.label.clone()),
                        ),
                )
                .when(!shortcut.is_empty(), |this| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(shortcut),
                    )
                })
                .on_mouse_move(cx.listener(move |state, _, _, cx| {
                    if disabled {
                        return;
                    }
                    if let Some(menu) = &mut state.context_menu
                        && menu.selected != i
                    {
                        menu.selected = i;
                        cx.notify();
                    }
                }))
                .when(!disabled, |this| {
                    this.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |state, _, _, cx| {
                            run_context_menu_action(state, action, target.clone(), cx);
                        }),
                    )
                })
                .role(Role::MenuItem)
                .aria_label(crate::model::menu_item_label(&item.label, disabled))
                .aria_selected(highlighted)
                .test_support()
        }));

    div()
        .id("context-menu-overlay")
        .occlude()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("context-menu-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|state, _, _, cx| {
                        state.context_menu = None;
                        cx.notify();
                    }),
                ),
        )
        .child(
            v_flex()
                .id("context-menu-card")
                .role(Role::Menu)
                .aria_label("照片操作菜单")
                .test_support()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(MENU_W))
                .h(px(height))
                .bg(popover_bg)
                .rounded(radius_lg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(crate::theme::overlay_shadow())
                .overflow_hidden()
                .child(
                    h_flex()
                        .size_full()
                        .child(crate::views::scroll_area::scroll_area_v(
                            "context-menu-scroll",
                            &state.context_menu_scroll,
                            rows,
                        )),
                ),
        )
}
