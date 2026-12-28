//! 全局命令面板（Ctrl+K / Ctrl+Shift+P，对应 ADR 0013 §6）。
//!
//! 交互特性：
//! - 520px 宽、最大 380px 高居中模态，0.5px 发丝边框，点击遮罩关闭；
//! - 打开即自动创建并聚焦搜索框，支持中文、英文与拼音首字母检索；
//! - 键盘 `↑/↓` 切换选中项、`Enter` 执行可用命令、`Esc` 关闭并归还焦点；
//! - 最近执行命令置顶，不可用命令沉底并透明展示原因，禁止执行不可用命令。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, KeyDownEvent, MouseButton, SharedString, TestSupportExt as _,
    Window, div, prelude::*, px,
};
use photo_domain::Flag;

use crate::model::command_palette::{
    BundledCommandFlags, CommandAvailabilityCtx, CommandEntry, CommandId,
    build_command_catalog_with_plugins, filter_and_rank_commands,
};
use crate::model::workspace::SmartViewId;
use crate::state::engine_ops::{
    defer_entity_action, open_import, set_flag, start_image_tagging, start_scan,
};
use crate::state::{ActiveDialog, AppState, ViewMode};
use crate::theme::BORDER_WIDTH;
use crate::views::dock_panels::DockPanelKind;
use crate::views::scroll_area::scroll_area_v;

fn availability_ctx(state: &AppState) -> CommandAvailabilityCtx {
    let is_removable = state.is_current_dir_removable();

    let caps = state.plugin_manager.capabilities();
    use photo_plugin::ExtensionPointId::*;
    CommandAvailabilityCtx {
        has_items: !state.items.is_empty(),
        selected_count: state.mark_indices().len(),
        is_removable,
        has_dir: state.current_dir.is_some(),
        bundled_enabled: BundledCommandFlags {
            bird_pose_tagger: caps.has_binding_with(RecognizeImageTagger, "namespace", "pose"),
            has_image_taggers: caps.has_image_taggers,
            has_any_recognition: caps.has_any_recognition,
            has_atlas: caps.has_binding_with(UiCenterView, "view_id", "species_atlas"),
        },
    }
}

fn palette_plugin_actions(
    state: &AppState,
    mut cx: Option<&mut Context<AppState>>,
) -> Vec<photo_plugin::BoundAction> {
    state
        .plugin_manager
        .capabilities()
        .actions_for(photo_plugin::ActionGroupId::CommandPalette)
        .into_iter()
        .filter(|a| state.evaluate_visible_when(a.decl.visible_when.as_deref(), false))
        .filter(|a| {
            let pres = match cx.as_deref_mut() {
                Some(cx) => crate::views::plugin_ui::resolved_action_presentation(state, a, cx),
                None => {
                    crate::views::plugin_ui::cached_action_presentation(&a.plugin_id, &a.decl.id)
                }
            };
            pres.is_none_or(|p| p.visible != Some(false))
        })
        .cloned()
        .collect()
}

fn command_catalog(state: &AppState, cx: Option<&mut Context<AppState>>) -> Vec<CommandEntry> {
    let ctx = availability_ctx(state);
    let plugin_actions = palette_plugin_actions(state, cx);
    let mut catalog = build_command_catalog_with_plugins(&ctx, &plugin_actions);
    for entry in &mut catalog {
        if let CommandId::PluginAction {
            plugin_id,
            action_id,
            ..
        } = &entry.cmd
            && let Some(act) = plugin_actions
                .iter()
                .find(|a| &a.plugin_id == plugin_id && &a.decl.id == action_id)
        {
            let pres = crate::views::plugin_ui::cached_action_presentation(plugin_id, action_id);
            if let Some(lbl) = pres.as_ref().and_then(|p| p.label.as_ref()) {
                entry.title = std::borrow::Cow::Owned(lbl.clone());
            }
            let when = act.decl.effective_enable_when();
            entry.unavailable_reason = if !state.evaluate_action_when(when, false) {
                Some(std::borrow::Cow::Borrowed(
                    state
                        .evaluate_action_when_reason(when, false)
                        .unwrap_or("当前条件不满足"),
                ))
            } else if pres.as_ref().is_some_and(|p| p.enabled == Some(false)) {
                Some(std::borrow::Cow::Owned(
                    pres.as_ref()
                        .and_then(|p| p.disabled_reason.clone())
                        .unwrap_or_else(|| "当前不可用".to_string()),
                ))
            } else {
                None
            };
        }
    }
    catalog
}

fn filtered_commands(state: &AppState, cx: &mut Context<AppState>) -> Vec<CommandEntry> {
    let query = state
        .command_palette_input
        .as_ref()
        .map(|input| input.read(cx).value().to_string())
        .unwrap_or_else(|| state.command_palette_query.clone());
    let catalog = command_catalog(state, Some(cx));
    filter_and_rank_commands(&catalog, &query, &state.app_config.recent_commands)
}

fn ensure_command_palette_input(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    if state.command_palette_input.is_none() {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索命令、视图、面板或插件…"));
        let sub = cx.subscribe(&input, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let next = entity.read(cx).value().to_string();
                if this.command_palette_query != next {
                    this.command_palette_query = next;
                    this.command_palette_selected = 0;
                    cx.notify();
                }
            }
        });
        state.command_palette_input = Some(input);
        state._command_palette_sub = Some(sub);
    }

    if state.pending_focus_command_palette {
        state.pending_focus_command_palette = false;
        state.command_palette_query.clear();
        state.command_palette_selected = 0;
        if let Some(input) = state.command_palette_input.clone() {
            input.update(cx, |input_state, cx| {
                input_state.set_value("", window, cx);
                input_state.focus(window, cx);
            });
        }
    }
}

fn close_command_palette(
    state: &mut AppState,
    window: Option<&mut Window>,
    cx: &mut Context<AppState>,
) {
    if state.active_dialog == Some(ActiveDialog::CommandPalette) {
        state.active_dialog = None;
    }
    state.pending_focus_command_palette = false;
    if let (Some(win), Some(focus)) = (window, state.focus_handle.clone()) {
        win.on_next_frame(move |w, cx| focus.focus(w, cx));
    } else {
        state.pending_focus_root = true;
    }
    cx.notify();
}

/// 执行命令面板选定动作；不可用命令直接拦截并禁止执行。
pub fn execute_palette_command(
    state: &mut AppState,
    cmd: CommandId,
    cmd_id: &str,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    let catalog = command_catalog(state, None);
    if let Some(entry) = catalog.iter().find(|e| e.cmd == cmd) {
        if let Some(reason) = entry.unavailable_reason.as_deref() {
            state.set_status_message(format!("当前不可执行：{reason}"));
            cx.notify();
            return;
        }
    }

    // 先关闭命令面板，避免后续弹窗被旧弹窗态遮蔽
    if state.active_dialog == Some(ActiveDialog::CommandPalette) {
        state.active_dialog = None;
    }
    state.pending_focus_command_palette = false;
    state.record_recent_command(cmd_id);

    match cmd {
        // ── 主视图 ──
        CommandId::Grid => {
            if state.crop_mode {
                state.confirm_crop(Some(window), cx);
            }
            state.leave_plugin_center_view(cx);
            state.view_mode = ViewMode::Grid;
            state.cancel_all_preview_loads();
        }
        CommandId::Preview => {
            if state.crop_mode {
                state.confirm_crop(Some(window), cx);
            }
            if state.primary_selected_meta().is_some() {
                state.leave_plugin_center_view(cx);
                state.view_mode = ViewMode::Preview;
                state.preview_zoom = 1.0;
                state.preview_pan = (0.0, 0.0);
                state.preview_drag_start = None;
            }
        }
        CommandId::Slideshow => {
            if state.crop_mode {
                state.confirm_crop(Some(window), cx);
            }
            if !state.display_order.is_empty() {
                state.leave_plugin_center_view(cx);
                state.cancel_preview_full_load();
                state.cancel_raw16_load();
                state.cancel_compare_secondary_load();
                state.view_before_slideshow = state.view_mode;
                let cur = state.primary_selected_index().unwrap_or(0);
                let pos = state
                    .display_order
                    .iter()
                    .position(|&x| x == cur)
                    .unwrap_or(0);
                state.slideshow_pos = pos;
                state.slideshow_paused = false;
                state.view_mode = ViewMode::Slideshow;
            }
        }
        // ── 左右底面板 ──
        CommandId::FileTree => {
            state.activate_or_toggle_left_panel(DockPanelKind::FileTree, window, cx);
        }
        CommandId::BatchOps => {
            state.activate_or_toggle_left_panel(DockPanelKind::BatchOps, window, cx);
        }
        CommandId::RightInfo => {
            state.ensure_right_panel(DockPanelKind::Info, window, cx);
        }
        CommandId::RightAdjust => {
            state.ensure_right_panel(DockPanelKind::Adjustments, window, cx);
        }
        CommandId::RightCopy => {
            state.ensure_right_panel(DockPanelKind::Copy, window, cx);
        }
        CommandId::BottomTaskConsole => {
            state.open_bottom_panel(DockPanelKind::TaskConsole, window, cx);
        }
        CommandId::ToggleBottom => {
            state.toggle_bottom_panel(window, cx);
        }

        // ── 快捷视图 ──
        CommandId::All => state.apply_smart_view(SmartViewId::All, window, cx),
        CommandId::Pick => state.apply_smart_view(SmartViewId::Pick, window, cx),
        CommandId::Lifer => state.apply_smart_view(SmartViewId::Lifer, window, cx),
        CommandId::Protected => state.apply_smart_view(SmartViewId::Protected, window, cx),
        CommandId::BirdsInFlight => {
            state.apply_smart_view(SmartViewId::BirdsInFlight, window, cx);
        }

        // ── 筛选与标定 ──
        CommandId::SetPick => set_flag(state, Some(Flag::Pick)),
        CommandId::SetReject => set_flag(state, Some(Flag::Reject)),
        CommandId::RunImageTaggers => {
            let targets = state.mark_indices();
            let override_targets = if targets.is_empty() {
                None
            } else {
                Some(targets)
            };
            let entity = cx.entity().clone();
            defer_entity_action(cx, entity, move |entity, cx| {
                start_image_tagging(entity, override_targets, cx);
            });
        }
        CommandId::ToggleLightsOut => state.cycle_lights_out(cx),

        // ── 整理与导出 ──
        CommandId::OpenImport => {
            let entity = cx.entity();
            window.defer(cx, move |window, cx| open_import(entity, window, cx));
        }
        CommandId::ExportPhotos => state.open_export_dialog(window, cx),
        CommandId::BatchRename => state.open_rename_dialog(window, cx),
        CommandId::Rescan => {
            if let Some(dir) = state.current_dir.clone() {
                state.leave_plugin_center_view(cx);
                let recursive = state.scan_recursive;
                let entity = cx.entity().clone();
                defer_entity_action(cx, entity, move |entity, cx| {
                    start_scan(entity, dir, recursive, cx);
                });
            }
        }

        // ── 系统 ──
        CommandId::OpenPlugins => state.open_plugins_dialog(cx),
        CommandId::OpenSettings => {
            state.sync_accent_input(window, cx);
            state.sync_font_input(window, cx);
            state.sync_font_select(window, cx);
            state.try_open_dialog(ActiveDialog::Settings);
        }
        CommandId::TaskCenter => {
            state.task_center_open = !state.task_center_open;
        }
        CommandId::PluginAction {
            plugin_id,
            action_id,
            command,
        } => {
            let slot_id = command.unwrap_or_else(|| action_id.clone());
            let ctx_snap = crate::state::engine_ops::plugins::build_ui_context_snapshot(
                state, &plugin_id, &slot_id,
            );
            let event = photo_plugin::UiEvent::Click {
                id: action_id.clone(),
            };
            let success_message = format!("已执行插件命令：{action_id}");
            let entity = cx.entity();
            defer_entity_action(cx, entity, move |app, cx| {
                crate::state::engine_ops::plugins::dispatch_plugin_click_async(
                    app,
                    plugin_id,
                    slot_id,
                    ctx_snap,
                    event,
                    Some(success_message),
                    "插件命令执行失败",
                    cx,
                );
            });
        }
    }

    if !matches!(state.active_dialog, Some(ActiveDialog::Import))
        && let Some(focus) = state.focus_handle.clone()
    {
        window.on_next_frame(move |w, cx| focus.focus(w, cx));
    }
    cx.notify();
}

pub fn render_command_palette_dialog(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    ensure_command_palette_input(state, window, cx);

    let results = filtered_commands(state, cx);
    let selected_ix = state
        .command_palette_selected
        .min(results.len().saturating_sub(1));
    if state.command_palette_selected != selected_ix {
        state.command_palette_selected = selected_ix;
    }

    let available_count = results
        .iter()
        .filter(|e| e.unavailable_reason.is_none())
        .count();

    let (
        overlay,
        popover,
        sidebar,
        tab_bar,
        border,
        fg,
        muted,
        primary,
        selection,
        hover_bg,
        radius,
        radius_lg,
        mono,
    ) = {
        let t = cx.theme();
        (
            t.overlay,
            t.popover,
            t.sidebar,
            t.tab_bar,
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.selection,
            t.secondary_hover,
            t.radius,
            t.radius_lg,
            t.mono_font_family.clone(),
        )
    };

    let rows: Vec<AnyElement> = if results.is_empty() {
        vec![
            div()
                .w_full()
                .py_6()
                .px_3()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(muted)
                .child("未找到匹配命令，请尝试中文、英文关键词或拼音首字母")
                .into_any_element(),
        ]
    } else {
        results
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let highlighted = i == selected_ix;
                let unavailable_reason = entry.unavailable_reason.as_deref().map(str::to_string);
                let is_available = unavailable_reason.is_none();
                let cmd = entry.cmd.clone();
                let cmd_id = entry.id.as_ref().to_string();
                let title = entry.title.as_ref().to_string();
                let cat_label = entry.category.label();
                let shortcut = entry.shortcut.as_deref().map(str::to_string);

                h_flex()
                    .id(SharedString::from(format!("command-palette-row-{i}")))
                    .test_support()
                    .w_full()
                    .h(px(32.))
                    .px_2()
                    .rounded(radius)
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .when(highlighted, |d| d.bg(selection))
                    .when(!highlighted && is_available, |d| {
                        d.hover(move |s| s.bg(hover_bg))
                    })
                    .when(is_available, |d| {
                        d.cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                execute_palette_command(this, cmd.clone(), &cmd_id, window, cx);
                            }))
                    })
                    .when(!is_available, |d| d.opacity(0.6))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.command_palette_selected != i {
                            this.command_palette_selected = i;
                            cx.notify();
                        }
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(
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
                                    .child(cat_label),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(if is_available { fg } else { muted })
                                    .child(title),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .when_some(unavailable_reason, |row, reason| {
                                row.child(div().text_xs().text_color(muted).child(reason))
                            })
                            .when_some(shortcut, |row, sc| {
                                row.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(radius)
                                        .bg(tab_bar)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .font_family(mono.clone())
                                        .text_xs()
                                        .text_color(muted)
                                        .child(sc),
                                )
                            }),
                    )
                    .into_any_element()
            })
            .collect()
    };

    div()
        .id("command-palette-modal-overlay")
        .test_support()
        .occlude()
        .absolute()
        .inset_0()
        .bg(overlay)
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                close_command_palette(this, Some(window), cx);
            }),
        )
        .child(
            v_flex()
                .id("command-palette-dialog")
                .test_support()
                .w(px(520.))
                .max_h(px(380.))
                .bg(popover)
                .rounded(radius_lg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(crate::theme::overlay_shadow())
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                // ── 顶部搜索框行（44px） ──
                .child(
                    h_flex()
                        .w_full()
                        .h(px(44.))
                        .px_3()
                        .items_center()
                        .gap_2()
                        .bg(sidebar)
                        .border_b(BORDER_WIDTH)
                        .border_color(border)
                        .child(
                            Icon::new(IconName::Search)
                                .size(px(14.))
                                .text_color(primary),
                        )
                        .when_some(state.command_palette_input.clone(), |bar, input| {
                            bar.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .capture_key_down(cx.listener(
                                        move |this, event: &KeyDownEvent, window, cx| {
                                            match event.keystroke.key.as_str() {
                                                "down" => {
                                                    let items = filtered_commands(this, cx);
                                                    if !items.is_empty() {
                                                        this.command_palette_selected =
                                                            (this.command_palette_selected + 1)
                                                                .min(items.len() - 1);
                                                        this.command_palette_scroll.scroll_to_item(
                                                            this.command_palette_selected,
                                                        );
                                                        cx.notify();
                                                    }
                                                    cx.stop_propagation();
                                                }
                                                "up" => {
                                                    if this.command_palette_selected > 0 {
                                                        this.command_palette_selected -= 1;
                                                        this.command_palette_scroll.scroll_to_item(
                                                            this.command_palette_selected,
                                                        );
                                                        cx.notify();
                                                    }
                                                    cx.stop_propagation();
                                                }
                                                "enter" | "return" if !event.is_held => {
                                                    let items = filtered_commands(this, cx);
                                                    if let Some(entry) =
                                                        items.get(this.command_palette_selected)
                                                    {
                                                        if entry.unavailable_reason.is_none() {
                                                            let cmd = entry.cmd.clone();
                                                            let cmd_id =
                                                                entry.id.as_ref().to_string();
                                                            execute_palette_command(
                                                                this, cmd, &cmd_id, window, cx,
                                                            );
                                                        }
                                                    }
                                                    cx.stop_propagation();
                                                }
                                                "escape" if !event.is_held => {
                                                    close_command_palette(this, Some(window), cx);
                                                    cx.stop_propagation();
                                                }
                                                _ => {}
                                            }
                                        },
                                    ))
                                    .child(Input::new(&input).small().cleanable(true).w_full()),
                            )
                        })
                        .child(
                            Button::new("command-palette-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    close_command_palette(this, Some(window), cx);
                                })),
                        ),
                )
                // ── 居中命令列表（284px 滚动区，总高 44+284+32 = 360px <= 380px） ──
                .child(div().w_full().h(px(284.)).overflow_hidden().child(
                    h_flex().size_full().child(scroll_area_v(
                        "command-palette-scroll",
                        &state.command_palette_scroll,
                        v_flex().w_full().p_1p5().gap(px(2.)).children(rows),
                    )),
                ))
                // ── 底栏提示（32px） ──
                .child(
                    h_flex()
                        .w_full()
                        .h(px(32.))
                        .px_3()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .bg(sidebar)
                        .border_t(BORDER_WIDTH)
                        .border_color(border)
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("↑↓ 选择  Enter 执行  Esc 关闭"),
                        )
                        .child(
                            div()
                                .font_family(mono)
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{available_count} / {} 项命令", results.len())),
                        ),
                ),
        )
        .into_any_element()
}
