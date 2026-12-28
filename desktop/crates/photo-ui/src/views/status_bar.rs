//! 状态栏组件（24px 高，0.5px 顶部发丝线，三段式，零中点分隔符，最低 12px 字号）。
//!
//! - 左：当前目录绝对路径（等宽截断，悬停看全路径）
//! - 中：总数 / 筛选数 | 已选数 | 条件堆叠/SD 提示 | 可点击「待复核」直达芯片
//! - 右：并行任务中心（0 项显示失败提示或瞬态消息/地区与就绪；1 项内联进度与取消；>=2 项聚合胶囊）

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Context, IntoElement, MouseButton, SharedString, TestSupportExt as _, Window, div, prelude::*,
    px, relative,
};
use photo_config::StackMode;

use crate::model::workspace::{BackgroundTaskSnapshot, TaskSource};
use crate::state::{ActiveDialog, AppState, import_session::ImportPhase};
use crate::theme::{BORDER_WIDTH, semantic_colors};
use crate::views::dock_panels::DockPanelKind;

pub fn render_status_bar(
    state: &AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let dir_path = state
        .current_dir
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "未打开目录".to_string());
    let dir_tip: SharedString = dir_path.clone().into();

    let total_count = state.items.len();
    let filtered_count = state.display_order.len();
    let selected_count = state.selected_indices.len();
    let count_label = if filtered_count < total_count {
        format!("显示 {filtered_count} / {total_count} 项")
    } else {
        format!("共 {total_count} 项")
    };

    let stack_badge: Option<&'static str> = match state.app_config.stack_mode {
        StackMode::None => None,
        StackMode::ByFileName => Some("同名合并"),
        StackMode::ByTime => Some("连拍堆叠"),
    };
    let sd_skip_raw = state.scan_skip_raw
        && state.is_current_dir_removable()
        && state.scan_skip_raw_reason
            != crate::state::app_state::ScanSkipRawReason::RawPluginDisabled;

    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let border = theme.border;
    let muted_fg = theme.muted_foreground;
    let muted_bg = theme.muted;
    let radius = theme.radius;
    let mono_font = theme.mono_font_family.clone();

    h_flex()
        .w_full()
        .h(px(24.))
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .bg(theme.status_bar)
        .border_t(BORDER_WIDTH)
        .border_color(border)
        .text_xs()
        .text_color(muted_fg)
        // ── 左段：当前目录路径（弹性截断，悬停显示完整路径） ──
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_1p5()
                .overflow_hidden()
                .child(
                    Icon::new(IconName::Folder)
                        .size(px(12.))
                        .text_color(muted_fg),
                )
                .child(
                    div()
                        .id("status-current-path")
                        .min_w(px(0.))
                        .truncate()
                        .font_family(mono_font.clone())
                        .text_xs()
                        .text_color(muted_fg)
                        .tooltip(move |window, cx| Tooltip::new(dir_tip.clone()).build(window, cx))
                        .child(dir_path),
                ),
        )
        // ── 中段：总数 / 已选 / 堆叠或 SD 态 / 待复核直达芯片（发丝竖线分隔） ──
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .text_xs()
                .child(
                    div()
                        .font_family(mono_font.clone())
                        .text_color(muted_fg)
                        .child(count_label),
                )
                .when(selected_count > 0, |this| {
                    this.child(div().w(BORDER_WIDTH).h(px(12.)).bg(border))
                        .child(
                            div()
                                .px_1p5()
                                .rounded(radius)
                                .bg(theme.selection)
                                .font_family(mono_font.clone())
                                .font_medium()
                                .text_color(theme.primary)
                                .child(format!("已选 {selected_count} 项")),
                        )
                })
                .when_some(stack_badge, |this, label| {
                    this.child(div().w(BORDER_WIDTH).h(px(12.)).bg(border))
                        .child(
                            div()
                                .px_1p5()
                                .rounded(radius)
                                .bg(muted_bg.opacity(0.6))
                                .border(BORDER_WIDTH)
                                .border_color(border)
                                .text_xs()
                                .text_color(muted_fg)
                                .child(label),
                        )
                })
                .when(sd_skip_raw, |this| {
                    this.child(div().w(BORDER_WIDTH).h(px(12.)).bg(border))
                        .child(
                            div()
                                .px_1p5()
                                .rounded(radius)
                                .bg(sem.removable_amber.opacity(0.12))
                                .border(BORDER_WIDTH)
                                .border_color(sem.removable_amber.opacity(0.35))
                                .text_xs()
                                .text_color(sem.removable_amber)
                                .child("SD 仅 JPEG"),
                        )
                }),
        )
        // ── 右段：并行后台任务中心 / 瞬态提示 / 识别地区与就绪 ──
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .justify_end()
                .overflow_hidden()
                .child(render_status_right(state, cx)),
        )
}

fn task_icon(task_id: &str) -> IconName {
    match task_id {
        "import" => IconName::Download,
        "scan" => IconName::RotateCw,
        "recognize" => IconName::Sparkles,
        "export" | "archive-export" => IconName::ExternalLink,
        "xmp-export" => IconName::FileText,
        "duplicates" => IconName::Copy,
        "quality-eval" => IconName::Check,
        "embeddings" => IconName::Cpu,
        "copy" => IconName::FolderOutput,
        "thumbs" => IconName::Image,
        _ => IconName::Layers,
    }
}

fn format_task_progress(task: &BackgroundTaskSnapshot) -> String {
    match task.total {
        Some(total) if total > 0 => format!("{} {}/{}", task.title, task.done.min(total), total),
        _ if task.done > 0 => format!("{} {}", task.title, task.done),
        _ => task.title.to_string(),
    }
}

fn task_progress_ratio(task: &BackgroundTaskSnapshot) -> f32 {
    match task.total {
        Some(total) if total > 0 => (task.done as f32 / total as f32).clamp(0.0, 1.0),
        _ => 0.35,
    }
}

fn render_status_right(state: &AppState, cx: &mut Context<AppState>) -> impl IntoElement {
    let theme = cx.theme();
    let sem = semantic_colors(cx);
    let mono_font = theme.mono_font_family.clone();
    let tasks = state.active_background_tasks(cx);

    if tasks.len() >= 2 {
        let count = tasks.len();
        let primary = &tasks[0];
        let primary_label = format_task_progress(primary);
        let open = state.task_center_open;

        return h_flex()
            .id("status-task-aggregate")
            .test_support()
            .cursor_pointer()
            .items_center()
            .gap_1p5()
            .h(px(18.))
            .px_1p5()
            .rounded(theme.radius)
            .border(BORDER_WIDTH)
            .border_color(if open {
                theme.primary.opacity(0.65)
            } else {
                theme.border
            })
            .bg(if open {
                theme.selection
            } else {
                theme.muted.opacity(0.6)
            })
            .hover(|s| s.opacity(0.9))
            .tooltip(|window, cx| Tooltip::new("点击展开或收起后台任务中心").build(window, cx))
            .on_click(cx.listener(|state, _, _, cx| {
                state.task_center_open = !state.task_center_open;
                cx.notify();
            }))
            .child(
                Icon::new(IconName::RotateCw)
                    .size(px(12.))
                    .text_color(theme.primary),
            )
            .child(
                div()
                    .font_medium()
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(format!("{count} 项任务运行中")),
            )
            .child(div().w(BORDER_WIDTH).h(px(10.)).bg(theme.border))
            .child(
                div()
                    .font_family(mono_font)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(primary_label),
            )
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronUp
                })
                .size(px(12.))
                .text_color(theme.muted_foreground),
            )
            .into_any_element();
    }

    if let Some(task) = tasks.first() {
        const BAR_W: f32 = 64.0;
        let ratio = task_progress_ratio(task);
        let label = format_task_progress(task);
        let icon = task_icon(task.id.as_ref());
        let accent = if task.cancelling {
            theme.warning
        } else if task.id.as_ref() == "recognize" {
            sem.review
        } else {
            theme.primary
        };
        let cancel_id = task.id.clone();
        let cancellable = task.cancellable;
        let cancelling = task.cancelling;

        return h_flex()
            .items_center()
            .gap_1p5()
            .child(
                h_flex()
                    .id("status-task-single")
                    .test_support()
                    .cursor_pointer()
                    .items_center()
                    .gap_2()
                    .text_color(accent)
                    .tooltip(|window, cx| Tooltip::new("点击展开后台任务中心").build(window, cx))
                    .on_click(cx.listener(|state, _, _, cx| {
                        state.task_center_open = !state.task_center_open;
                        cx.notify();
                    }))
                    .child(Icon::new(icon).size(px(12.)).text_color(accent))
                    .child(div().font_family(mono_font).text_xs().child(label))
                    .child(
                        div()
                            .w(px(BAR_W))
                            .h(px(3.))
                            .rounded(px(2.))
                            .bg(theme.muted)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .rounded(px(2.))
                                    .bg(accent)
                                    .w(px(BAR_W * ratio)),
                            ),
                    )
                    .when_some(task.current_item.clone(), |row, item| {
                        row.child(
                            div()
                                .max_w(px(140.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(item),
                        )
                    }),
            )
            .when(cancellable, |row| {
                row.child(
                    Button::new("status-task-cancel")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .disabled(cancelling)
                        .tooltip(if cancelling {
                            "正在取消任务…"
                        } else {
                            "取消任务"
                        })
                        .on_click(cx.listener(move |state, _, _, cx| {
                            state.cancel_background_task(cancel_id.as_ref(), cx);
                        })),
                )
            })
            .into_any_element();
    }

    // 0 活跃任务：保留导入失败提醒胶囊
    if let Some(session) = state.import_session.clone() {
        if let ImportPhase::Finished(summary) = &session.read(cx).phase {
            if summary.has_failures() && state.active_dialog != Some(ActiveDialog::Import) {
                let open_session = session;
                let failed_len = summary.failed.len();
                return h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .id("status-import-failed")
                            .cursor_pointer()
                            .items_center()
                            .gap_1p5()
                            .px_1p5()
                            .rounded(theme.radius)
                            .bg(theme.danger.opacity(0.12))
                            .border(BORDER_WIDTH)
                            .border_color(theme.danger.opacity(0.4))
                            .text_color(theme.danger)
                            .tooltip(|window, cx| {
                                Tooltip::new("点击打开导入窗口查看失败明细并重试").build(window, cx)
                            })
                            .on_click(cx.listener(move |state, _, window, cx| {
                                let grid_focus = open_session.read(cx).grid_focus.clone();
                                state.context_menu = None;
                                if state.try_open_dialog(ActiveDialog::Import) {
                                    window.on_next_frame(move |window, cx| {
                                        grid_focus.focus(window, cx);
                                    });
                                    cx.notify();
                                }
                            }))
                            .child(Icon::new(IconName::Download).size(px(12.)))
                            .child(format!("导入失败 {failed_len} 项")),
                    )
                    .into_any_element();
            }
        }
    }

    // 瞬态提示（4s 自动消失）
    if let Some((msg, created_at)) = &state.status_message {
        if created_at.elapsed() < Duration::from_secs(4) {
            return h_flex()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .text_color(theme.foreground)
                .child(
                    h_flex()
                        .min_w(px(0.))
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(IconName::Info)
                                .size(px(12.))
                                .text_color(theme.primary),
                        )
                        .child(div().min_w(px(0.)).truncate().child(msg.clone())),
                )
                .into_any_element();
        }
    }

    // 默认：扩展微件/动作芯片 + 就绪
    let sb_muted_fg = theme.muted_foreground;
    let plugin_chips = render_status_plugin_items(state, cx);
    h_flex()
        .items_center()
        .gap_1p5()
        .text_color(sb_muted_fg)
        .children(plugin_chips)
        .child("就绪")
        .into_any_element()
}

fn render_status_plugin_items(
    state: &AppState,
    cx: &mut Context<AppState>,
) -> Vec<gpui_kit::AnyElement> {
    let theme = cx.theme();
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let tab_bar = theme.tab_bar;
    let border = theme.border;
    let hover_bg = theme.accent;
    let radius = theme.radius;
    let caps = state.plugin_manager.capabilities();
    let mut chips: Vec<gpui_kit::AnyElement> = Vec::new();

    for act in caps.actions_for(photo_plugin::ActionGroupId::StatusBarRight) {
        if !state.evaluate_visible_when(act.decl.visible_when.as_deref(), false) {
            continue;
        }
        let pres = crate::views::plugin_ui::resolved_action_presentation(state, act, cx);
        if pres.as_ref().is_some_and(|p| p.visible == Some(false)) {
            continue;
        }
        let label = pres
            .as_ref()
            .and_then(|p| p.label.clone())
            .unwrap_or_else(|| act.decl.label.clone());
        let badge = pres.as_ref().and_then(|p| p.badge_text.clone());
        let display = match badge {
            Some(b) if !b.trim().is_empty() => format!("{label} {b}"),
            _ => label,
        };
        let disabled = state
            .evaluate_action_when_reason(act.decl.effective_enable_when(), false)
            .is_some()
            || pres.as_ref().is_some_and(|p| p.enabled == Some(false));
        let tip = pres
            .as_ref()
            .and_then(|p| p.tooltip.clone())
            .unwrap_or_else(|| display.clone());
        let icon = crate::views::plugin_ui::map_plugin_icon(act.decl.icon.as_deref());
        let act_click = act.clone();
        let chip_id = SharedString::from(format!(
            "status-plugin-action-{}-{}",
            act.plugin_id, act.decl.id
        ));
        let click_id = chip_id.to_string();
        chips.push(
            h_flex()
                .id(chip_id)
                .test_support()
                .h(px(18.))
                .max_w(px(120.))
                .flex_shrink_0()
                .px_1p5()
                .gap_1()
                .items_center()
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .text_xs()
                .text_color(if disabled { muted } else { fg })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when(!disabled, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |state, _, _, cx| {
                            crate::views::plugin_ui::dispatch_bound_action(
                                state,
                                &act_click,
                                &click_id,
                                crate::state::PluginPopoverPlacement::StatusBar,
                                cx,
                            );
                        }))
                })
                .child(Icon::new(icon).size(px(12.)).text_color(muted))
                .child(div().min_w(px(0.)).truncate().child(display))
                .into_any_element(),
        );
    }

    let mut widgets = caps.bindings_for(photo_plugin::ExtensionPointId::UiStatusWidget);
    widgets.sort_by(|a, b| {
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
    for w in widgets {
        if !state.evaluate_visible_when(w.decl.visible_when(), false) {
            continue;
        }
        let slot_id = w
            .decl
            .get_str("slot_id")
            .unwrap_or(&w.plugin_id)
            .to_string();
        let dyn_pres = crate::views::plugin_ui::cached_action_presentation(&w.plugin_id, &slot_id);
        if dyn_pres.as_ref().is_some_and(|p| p.visible == Some(false)) {
            continue;
        }
        let title = dyn_pres
            .as_ref()
            .and_then(|p| p.label.clone())
            .or_else(|| {
                w.decl
                    .get_str("title")
                    .or_else(|| w.decl.get_str("label"))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| w.plugin_name.clone());
        let badge = dyn_pres
            .as_ref()
            .and_then(|p| p.badge_text.clone())
            .or_else(|| w.decl.badge().map(str::to_string));
        let display = match badge {
            Some(b) if !b.trim().is_empty() && title.trim().is_empty() => b,
            Some(b) if !b.trim().is_empty() => format!("{title} {b}"),
            _ => title.clone(),
        };
        let icon = crate::views::plugin_ui::map_plugin_icon(w.decl.get_str("icon"));
        let popover_slot = w.decl.get_str("popover_slot").map(str::to_string);
        let command = w.decl.get_str("command").map(str::to_string);
        let pid = w.plugin_id.clone();
        let sid = slot_id.clone();
        let chip_id = SharedString::from(format!("status-plugin-widget-{pid}-{sid}"));
        let click_anchor = chip_id.to_string();
        let tip = dyn_pres
            .as_ref()
            .and_then(|p| p.tooltip.clone())
            .unwrap_or_else(|| w.decl.get_str("tooltip").unwrap_or(&title).to_string());
        let clickable = popover_slot.is_some() || command.is_some();

        chips.push(
            h_flex()
                .id(chip_id)
                .test_support()
                .h(px(18.))
                .max_w(px(180.))
                .flex_shrink_0()
                .px_1p5()
                .gap_1()
                .items_center()
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .text_xs()
                .text_color(fg)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when(clickable, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |state, _, _, cx| {
                        if let Some(pop_slot) = popover_slot.as_deref() {
                            crate::views::plugin_ui::toggle_plugin_popover(
                                state,
                                &pid,
                                pop_slot,
                                &click_anchor,
                                crate::state::PluginPopoverPlacement::StatusBar,
                                cx,
                            );
                        } else if let Some(cmd) = command.as_deref() {
                            let ctx_snap =
                                crate::state::engine_ops::plugins::build_ui_context_snapshot(
                                    state, &pid, &sid,
                                );
                            let pid_c = pid.clone();
                            let sid_c = sid.clone();
                            let cmd_c = cmd.to_string();
                            let entity = cx.entity().clone();
                            crate::state::engine_ops::defer_entity_action(
                                cx,
                                entity,
                                move |app, cx| {
                                    crate::state::engine_ops::plugins::dispatch_plugin_click_async(
                                        app,
                                        pid_c,
                                        sid_c,
                                        ctx_snap,
                                        photo_plugin::UiEvent::Click { id: cmd_c },
                                        None,
                                        "状态栏插件执行失败",
                                        cx,
                                    );
                                },
                            );
                        }
                    }))
                })
                .child(Icon::new(icon).size(px(12.)).text_color(muted))
                .child(div().min_w(px(0.)).truncate().child(display))
                .into_any_element(),
        );
    }

    chips
}

/// 状态栏右下角并行任务中心浮层（340px 宽，0.5px 边框，底部附任务日志入口）。
pub fn render_task_center_popover(
    state: &AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement {
    let tasks = state.active_background_tasks(cx);
    let (popover, sidebar, tab_bar, border, fg, muted, primary, warning, radius, radius_lg, mono) = {
        let t = cx.theme();
        (
            t.popover,
            t.sidebar,
            t.tab_bar,
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.warning,
            t.radius,
            t.radius_lg,
            t.mono_font_family.clone(),
        )
    };

    v_flex()
        .id("task-center-popover")
        .test_support()
        .occlude()
        .absolute()
        .bottom(px(28.))
        .right(px(12.))
        .w(px(340.))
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
        // ── 顶栏（34px） ──
        .child(
            h_flex()
                .w_full()
                .h(px(34.))
                .px_3()
                .items_center()
                .justify_between()
                .gap_2()
                .bg(sidebar)
                .border_b(BORDER_WIDTH)
                .border_color(border)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(IconName::Layers)
                                .size(px(13.))
                                .text_color(primary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(fg)
                                .child("后台任务中心"),
                        )
                        .child(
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
                                .child(format!("{} 项", tasks.len())),
                        ),
                )
                .child(
                    Button::new("task-center-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|state, _, _, cx| {
                            state.task_center_open = false;
                            cx.notify();
                        })),
                ),
        )
        // ── 任务列表 ──
        .child(
            v_flex()
                .id("task-center-list")
                .w_full()
                .max_h(px(280.))
                .p_2p5()
                .gap_2()
                .overflow_y_scroll()
                .when(tasks.is_empty(), |list| {
                    list.child(
                        div()
                            .w_full()
                            .py_4()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(muted)
                            .child("当前无运行中的后台任务"),
                    )
                })
                .children(tasks.iter().enumerate().map(|(i, task)| {
                    let source_label: SharedString = match &task.source {
                        TaskSource::HostCore => SharedString::from("宿主"),
                        TaskSource::Plugin { plugin_name, .. } => {
                            SharedString::from(plugin_name.clone())
                        }
                    };
                    let ratio = task_progress_ratio(task);
                    let progress_text = match task.total {
                        Some(total) if total > 0 => format!("{}/{}", task.done.min(total), total),
                        _ if task.done > 0 => format!("{}", task.done),
                        _ => "进行中".to_string(),
                    };
                    let elapsed_text = format!("{}s", task.started_at.elapsed().as_secs());
                    let bar_color = if task.cancelling { warning } else { primary };
                    let cancel_id = task.id.clone();
                    let cancellable = task.cancellable;
                    let cancelling = task.cancelling;

                    v_flex()
                        .id(SharedString::from(format!("task-center-item-{i}")))
                        .test_support()
                        .w_full()
                        .px_2p5()
                        .py_2()
                        .gap_1p5()
                        .rounded(radius)
                        .bg(tab_bar)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        // 第 1 行：图标 + 标题 + 来源胶囊 + 耗时秒数
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            Icon::new(task_icon(task.id.as_ref()))
                                                .size(px(12.))
                                                .text_color(bar_color),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(fg)
                                                .child(task.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px_1p5()
                                                .py(px(1.))
                                                .rounded(radius)
                                                .bg(popover)
                                                .border(BORDER_WIDTH)
                                                .border_color(border)
                                                .text_xs()
                                                .text_color(muted)
                                                .child(source_label),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(mono.clone())
                                        .text_xs()
                                        .text_color(muted)
                                        .child(elapsed_text),
                                ),
                        )
                        // 第 2 行：进度条 + 进度计数
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(popover)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded(px(2.))
                                                .bg(bar_color)
                                                .w(relative(ratio)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(mono.clone())
                                        .text_xs()
                                        .text_color(muted)
                                        .child(progress_text),
                                ),
                        )
                        // 第 3 行：当前条目 + 独立取消按钮
                        .when(task.current_item.is_some() || cancellable, |card| {
                            card.child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(
                                                task.current_item.clone().unwrap_or_else(|| {
                                                    SharedString::from("执行中")
                                                }),
                                            ),
                                    )
                                    .when(cancellable, |row| {
                                        row.child(
                                            Button::new(SharedString::from(format!(
                                                "task-center-cancel-{i}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .disabled(cancelling)
                                            .label(if cancelling { "取消中" } else { "取消" })
                                            .on_click(cx.listener(move |state, _, _, cx| {
                                                state
                                                    .cancel_background_task(cancel_id.as_ref(), cx);
                                            })),
                                        )
                                    }),
                            )
                        })
                })),
        )
        // ── 底栏（36px）：打开底部任务日志 ──
        .child(
            h_flex()
                .w_full()
                .h(px(36.))
                .px_3()
                .items_center()
                .bg(sidebar)
                .border_t(BORDER_WIDTH)
                .border_color(border)
                .child(
                    Button::new("task-center-open-console")
                        .secondary()
                        .xsmall()
                        .w_full()
                        .icon(IconName::Terminal)
                        .label("打开底部任务日志")
                        .on_click(cx.listener(|state, _, window, cx| {
                            state.task_center_open = false;
                            state.open_bottom_panel(DockPanelKind::TaskConsole, window, cx);
                        })),
                ),
        )
}
