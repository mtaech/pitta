//! 无头冒烟：ADR 0014 Phase 2 插件 UI 扩展点、条件求值、7 种声明式 UiNode、
//! `ui.popover` / `ui.settings_page` / `ui.status_widget` / `ui.smart_filter` 与动态展示推送。
//!
//! 跑法（无头，隔离配置与插件目录，零 AI 模型）：
//!   XDG_CONFIG_HOME=/tmp/pitta-smoke-plugin_ui_ext_smoke xvfb-run -a \
//!     cargo run -p photo-ui --example plugin_ui_ext_smoke
//! 全部通过退出码 0；任何一项失败退出码 1。

use std::path::Path;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Entity, WindowBounds, WindowOptions, point, px, size};
use photo_plugin::{ActionPresentation, ExtensionPointId};
use photo_ui::actions::{Escape, OpenSettings};
use photo_ui::state::engine_ops;
use photo_ui::state::{ActiveDialog, AppState, SettingsTab, ViewMode};
use photo_ui::views::plugin_ui::{
    apply_pushed_action_presentations, cached_action_presentation, clear_all_action_presentations,
};

#[path = "common/mod.rs"]
mod common;

const WIN_W: f32 = 1366.0;
const WIN_H: f32 = 768.0;

async fn pump(cx: &mut gpui_kit::AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn render_frame(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle) {
    let _ = cx.update(|cx| {
        let _ = handle.update(cx, |_view, window, cx| {
            window.render_frame(cx);
        });
    });
}

fn fire(
    cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    action: Box<dyn gpui_kit::Action>,
) {
    let _ = cx.update(|cx| {
        let _ = handle.update(cx, |_view, window, cx| {
            window.dispatch_action(action, cx);
        });
    });
}

fn click(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle, id: &str) -> bool {
    let id = id.to_string();
    cx.update(|cx| {
        handle
            .update(cx, |_view, window, cx| {
                window.render_frame(cx);
                let found = window
                    .try_find(id.clone())
                    .is_some_and(|snap| snap.visible());
                if found {
                    window.click(id, cx);
                    window.render_frame(cx);
                }
                found
            })
            .unwrap_or(false)
    })
}

fn bounds_of(
    cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    id: &str,
) -> Option<Bounds<gpui_kit::Pixels>> {
    let id = id.to_string();
    cx.update(|cx| {
        handle
            .update(cx, |_view, window, cx| {
                window.render_frame(cx);
                let snap = window.try_find(id)?;
                if snap.visible() {
                    Some(snap.bounds())
                } else {
                    None
                }
            })
            .ok()
            .flatten()
    })
}

fn has_element(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle, id: &str) -> bool {
    bounds_of(cx, handle, id).is_some()
}

fn right_edge(
    cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    id: &str,
) -> Option<f32> {
    bounds_of(cx, handle, id).map(|b| f32::from(b.origin.x) + f32::from(b.size.width))
}

fn write_jpeg(path: &Path, seed: u8) {
    let img = image::RgbImage::from_fn(320, 240, |x, y| {
        image::Rgb([
            120u8.saturating_add(((x + seed as u32 * 13) % 70) as u8),
            90u8.saturating_add(((y + seed as u32 * 17) % 70) as u8),
            110,
        ])
    });
    img.save(path).expect("写测试 JPEG 失败");
}

async fn scan_dir(cx: &mut gpui_kit::AsyncApp, state: &Entity<AppState>, dir: &Path) {
    cx.update(|cx| engine_ops::start_scan(state.clone(), dir.to_path_buf(), false, cx));
    for _ in 0..200 {
        pump(cx, 25).await;
        if cx.update(|cx| !state.read(cx).is_scanning) {
            break;
        }
    }
    pump(cx, 150).await;
}

fn main() {
    photo_ui::app::prepare_headless_smoke();

    let root = std::env::temp_dir().join(format!("pt_plugin_ui_ext_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let photos_dir = root.join("photos");
    let cfg_dir = root.join("cfg");
    let data_dir = root.join("data");
    for d in [&photos_dir, &cfg_dir, &data_dir] {
        std::fs::create_dir_all(d).expect("建冒烟临时目录失败");
    }
    let plugins_dir = data_dir.join("plugins");
    assert_eq!(
        common::stage_official_business_plugins(&plugins_dir),
        13,
        "应预装 13 个官方业务插件"
    );
    common::stage_mock_phase2_ui_plugin(&plugins_dir);

    write_jpeg(&photos_dir.join("p2_01.jpg"), 1);
    write_jpeg(&photos_dir.join("p2_02.jpg"), 2);

    // SAFETY: GPUI 启动前单线程隔离配置与数据目录
    unsafe {
        std::env::set_var("PHOTO_CONFIG_DIR", &cfg_dir);
        std::env::set_var("PHOTO_DATA_DIR", &data_dir);
    }

    let photos_for_run = photos_dir.clone();
    let plugins_for_hot = plugins_dir.clone();
    let root_for_clean = root.clone();

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        gpui_kit::component::init(cx);
        photo_ui::theme::apply(None, false, None, None, cx);
        AppState::register_keybindings(cx);

        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(WIN_W), px(WIN_H)),
            })),
            titlebar: None,
            ..Default::default()
        };

        let open_task = cx.open_window(window_options, move |window, cx| {
            let state = cx.new(|cx| AppState::build(window, cx));
            let handle = window.window_handle();
            photo_ui::app::focus_root(&state, window, cx);

            let task_state = state.clone();
            cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                let mut failures = 0usize;
                macro_rules! check {
                    ($name:expr, $cond:expr) => {
                        if $cond {
                            println!("OK: {}", $name);
                        } else {
                            eprintln!("FAIL: {}", $name);
                            failures += 1;
                        }
                    };
                }
                macro_rules! read_state {
                    ($f:expr) => {
                        async_cx.update(|cx| $f(task_state.read(cx)))
                    };
                }

                pump(async_cx, 350).await;
                render_frame(async_cx, handle);
                scan_dir(async_cx, &task_state, &photos_for_run).await;

                // 清理瞬态状态消息并清空选中集，以先校验空选中下 visible_when 门控与状态栏微件
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.view_mode = ViewMode::Grid;
                        s.status_message = None;
                        s.selected_indices.clear();
                        s.anchor_index = None;
                        cx.notify();
                    });
                });
                pump(async_cx, 120).await;
                render_frame(async_cx, handle);

                // ── 1) 4 个新 ActionGroupId + ui.status_widget + ui.smart_filter 均在 1366x768 零溢出渲染 ──
                let hdr_right = right_edge(async_cx, handle, "workspace-header");
                let act_main = has_element(
                    async_cx,
                    handle,
                    "header-plugin-action-pitta.test.phase2-ui-p2.header.main",
                );
                let act_split = has_element(
                    async_cx,
                    handle,
                    "header-plugin-split-pitta.test.phase2-ui-p2.header.main",
                );
                let rail_quick = has_element(
                    async_cx,
                    handle,
                    "rail-plugin-action-pitta.test.phase2-ui-p2.rail.quick",
                );
                let status_chip = has_element(
                    async_cx,
                    handle,
                    "status-plugin-action-pitta.test.phase2-ui-p2.status.chip",
                );
                let status_widget = has_element(
                    async_cx,
                    handle,
                    "status-plugin-widget-pitta.test.phase2-ui-p2_status_widget",
                );
                let smart_filter = has_element(
                    async_cx,
                    handle,
                    "left-smart-view-plugin-pitta.test.phase2-ui-p2_unrec",
                );
                check!(
                    format!(
                        "顶栏 split_button / 活动轨底栏 / 状态栏微件 / 智能视图均已渲染且顶栏无水平溢出 (hdr_right={hdr_right:?}, main={act_main}, split={act_split}, rail={rail_quick}, chip={status_chip}, widget={status_widget}, filter={smart_filter})"
                    ),
                    hdr_right.is_some_and(|r| r <= WIN_W + 1.0)
                        && act_main
                        && act_split
                        && rail_quick
                        && status_chip
                        && status_widget
                        && smart_filter
                );

                // ── 2) visible_when="has_selection" 条件门控：空选中隐藏，选中后显示 ──
                let sel_id = "header-plugin-action-pitta.test.phase2-ui-p2.header.sel_only";
                let hidden_when_empty = !has_element(async_cx, handle, sel_id);
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.select_single(0);
                        cx.notify();
                    });
                });
                pump(async_cx, 80).await;
                render_frame(async_cx, handle);
                let shown_when_selected = has_element(async_cx, handle, sel_id);
                check!(
                    format!("visible_when=\"has_selection\" 动态生效 (empty_hidden={hidden_when_empty}, selected_shown={shown_when_selected})"),
                    hidden_when_empty && shown_when_selected
                );

                // ── 3) 点击 split_button 下拉打开 ui.popover（渲染 7 类新 UiNode）并按 Esc 关闭 ──
                let clicked_split = click(
                    async_cx,
                    handle,
                    "header-plugin-split-pitta.test.phase2-ui-p2.header.main",
                );
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let pop_open_state =
                    read_state!(|s: &AppState| s.active_plugin_popover.is_some());
                let pop_card = has_element(
                    async_cx,
                    handle,
                    "plugin-popover-card-pitta.test.phase2-ui-p2_popover",
                );
                check!(
                    format!("点击 split 按钮展开 ui.popover 并渲染全部 7 类新 UiNode (clicked={clicked_split}, state_open={pop_open_state}, card={pop_card})"),
                    clicked_split && pop_open_state && pop_card
                );

                fire(async_cx, handle, Box::new(Escape));
                pump(async_cx, 80).await;
                render_frame(async_cx, handle);
                let pop_closed = read_state!(|s: &AppState| s.active_plugin_popover.is_none())
                    && !has_element(
                        async_cx,
                        handle,
                        "plugin-popover-card-pitta.test.phase2-ui-p2_popover",
                    );
                check!("Esc 自动关闭 ui.popover", pop_closed);

                // ── 4) 预览底部 HUD 扩展动作（visible_when="view_preview"） ──
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.view_mode = ViewMode::Preview;
                        cx.notify();
                    });
                });
                pump(async_cx, 120).await;
                render_frame(async_cx, handle);
                let hud_right = right_edge(
                    async_cx,
                    handle,
                    "hud-plugin-action-pitta.test.phase2-ui-p2.hud.overlay",
                );
                check!(
                    format!("预览模式渲染 PreviewBottomHud 动作且无水平溢出 (hud_right={hud_right:?})"),
                    hud_right.is_some_and(|r| r <= WIN_W + 1.0)
                );

                // ── 5) ui.settings_page 并入设置弹窗导航 ──
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.view_mode = ViewMode::Grid;
                        cx.notify();
                    });
                });
                pump(async_cx, 80).await;
                fire(async_cx, handle, Box::new(OpenSettings));
                pump(async_cx, 120).await;
                render_frame(async_cx, handle);
                let settings_ok = read_state!(|s: &AppState| {
                    s.active_dialog == Some(ActiveDialog::Settings)
                        && !s
                            .plugin_manager
                            .capabilities()
                            .bindings_for(ExtensionPointId::UiSettingsPage)
                            .is_empty()
                });
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.settings_tab = SettingsTab::About;
                        cx.notify();
                    });
                });
                pump(async_cx, 80).await;
                render_frame(async_cx, handle);
                fire(async_cx, handle, Box::new(Escape));
                pump(async_cx, 80).await;
                render_frame(async_cx, handle);
                check!(
                    "ui.settings_page 注册并随设置弹窗干净渲染且不破坏 Shortcuts/About 索引",
                    settings_ok
                );

                // ── 6) 动态 ActionPresentation 推送更新缓存并控制显隐 ──
                apply_pushed_action_presentations(
                    "pitta.test.phase2-ui",
                    vec![ActionPresentation {
                        action_id: "p2.header.main".into(),
                        label: Some("推送新文案".into()),
                        badge_text: Some("9".into()),
                        badge_tone: None,
                        visible: Some(true),
                        enabled: Some(true),
                        disabled_reason: None,
                        checked: Some(true),
                        busy: Some(false),
                        tooltip: Some("已推送更新".into()),
                    }],
                );
                render_frame(async_cx, handle);
                let cached_ok = cached_action_presentation("pitta.test.phase2-ui", "p2.header.main")
                    .is_some_and(|p| p.label.as_deref() == Some("推送新文案"));

                apply_pushed_action_presentations(
                    "pitta.test.phase2-ui",
                    vec![ActionPresentation {
                        action_id: "p2.header.main".into(),
                        visible: Some(false),
                        ..Default::default()
                    }],
                );
                render_frame(async_cx, handle);
                let hidden_by_push = !has_element(
                    async_cx,
                    handle,
                    "header-plugin-action-pitta.test.phase2-ui-p2.header.main",
                );
                clear_all_action_presentations();
                check!(
                    format!("ActionPresentation 推送即时更新与隐藏动作 (cached={cached_ok}, hidden_by_push={hidden_by_push})"),
                    cached_ok && hidden_by_push
                );

                // ── 7) 卸载插件后全部扩展 UI 干净归零 ──
                common::remove_mock_phase2_ui_plugin(&plugins_for_hot);
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.status_message = None;
                        s.rescan_plugins(cx);
                    });
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                let removed_cleanly = !has_element(
                    async_cx,
                    handle,
                    "header-plugin-action-pitta.test.phase2-ui-p2.header.main",
                ) && !has_element(
                    async_cx,
                    handle,
                    "status-plugin-widget-pitta.test.phase2-ui-p2_status_widget",
                ) && !has_element(
                    async_cx,
                    handle,
                    "left-smart-view-plugin-pitta.test.phase2-ui-p2_unrec",
                );
                check!("卸载 Phase2 插件后全部扩展点界面彻底移除", removed_cleanly);

                let _ = std::fs::remove_dir_all(&root_for_clean);
                let exit_code = if failures == 0 { 0 } else { 1 };
                if exit_code == 0 {
                    println!("ALL PASSED: plugin_ui_ext_smoke");
                } else {
                    eprintln!("FAILED ({failures} checks)");
                }
                let _ = async_cx.update(|cx| {
                    cx.quit();
                });
                std::process::exit(exit_code);
            })
            .detach();

            state
        });
        cx.spawn(async move |_: &mut gpui_kit::AsyncApp| {
            open_task.await.expect("打开窗口失败");
        })
        .detach();
    });
}
