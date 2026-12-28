//! 无头冒烟：ADR 0013 五区可扩展工作区壳体与 1366×768 零溢出验收。
//!
//! 不依赖 ONNX 模型：使用自建合成 JPEG 与隔离配置目录，验证：
//!   1) 1366×768（左栏 200px + 右栏 268px 全开）下，顶栏、筛选栏 Row 1、动作栏 Row 2、
//!      左活动轨、右工具边条全部存在且子控件零水平溢出
//!   2) 左活动轨：主视图（rail-view-grid）与左栏折叠/展开（rail-left-explorer ×2）
//!   3) 右工具边条：切换 Info -> Adjustments -> SubjectReview -> Copy，校验单面板标题头
//!      `right-dock-panel-header` 存在，再点激活项折叠并重开右栏
//!   4) 底部抽屉：`ToggleBottomPanel` 与 `stripe-bottom-toggle` 开关 `DockPlacement::Bottom`，
//!      期间左右停靠区尺寸与显隐不变
//!   5) 全局命令面板：`OpenCommandPalette` 渲染 `command-palette-dialog`，执行命令并写入 `recent_commands`
//!   6) 并行任务中心：同时开启扫描与识别时出现 `status-task-aggregate`（2 项任务运行中），
//!      展开 `task-center-popover`
//!   7) 关灯模式：`ToggleLightsOut` 触发后左右活动轨/工具边条及原有五区遮罩全部就位且零布局重排
//!
//! 跑法（无头，用 XDG_CONFIG_HOME 隔离配置）：
//!   XDG_CONFIG_HOME=/tmp/pitta-smoke-workspace_shell_smoke xvfb-run -a \
//!     cargo run -p photo-ui --example workspace_shell_smoke
//! 全部通过退出码 0；任何一项失败退出码 1。

use std::path::Path;
use std::time::Duration;

use gpui_kit::component::dock::DockPlacement;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Entity, WindowBounds, WindowOptions, point, px, size};
use photo_config::{LEFT_PANEL_DEFAULT_WIDTH, RIGHT_PANEL_DEFAULT_WIDTH};
use photo_ui::actions::{Escape, OpenCommandPalette, ToggleBottomPanel, ToggleLightsOut};
use photo_ui::state::engine_ops;
use photo_ui::state::{ActiveDialog, AppState, ViewMode};
use photo_ui::theme::LightsOutMode;
use photo_ui::views::dock_panels::{DockPanelKind, active_right_panel};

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

fn edges(b: Bounds<gpui_kit::Pixels>) -> (f32, f32, f32, f32) {
    let l = f32::from(b.origin.x);
    let t = f32::from(b.origin.y);
    let r = l + f32::from(b.size.width);
    let bt = t + f32::from(b.size.height);
    (l, t, r, bt)
}

fn check_children_no_overflow(
    cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    parent_id: &str,
    required_children: &[&str],
    optional_children: &[&str],
) -> Result<(), String> {
    let Some(pb) = bounds_of(cx, handle, parent_id) else {
        return Err(format!("父容器 {parent_id} 未渲染或不可见"));
    };
    let (pl, _, pr, _) = edges(pb);
    if pr > WIN_W + 1.0 {
        return Err(format!("{parent_id} 右边界 {pr:.1} 超出窗口 {WIN_W:.1}"));
    }

    let mut bad = Vec::new();
    for &cid in required_children {
        match bounds_of(cx, handle, cid) {
            Some(cb) => {
                let (cl, _, cr, _) = edges(cb);
                if cl < pl - 1.0 || cr > pr + 1.0 {
                    bad.push(format!("{cid}[{cl:.1}..{cr:.1}] 超出 [{pl:.1}..{pr:.1}]"));
                }
            }
            None => bad.push(format!("{cid}=缺失")),
        }
    }
    for &cid in optional_children {
        if let Some(cb) = bounds_of(cx, handle, cid) {
            let (cl, _, cr, _) = edges(cb);
            if cl < pl - 1.0 || cr > pr + 1.0 {
                bad.push(format!("{cid}[{cl:.1}..{cr:.1}] 超出 [{pl:.1}..{pr:.1}]"));
            }
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("{parent_id} 子元素异常: {}", bad.join(", ")))
    }
}

#[derive(Debug, Clone, PartialEq)]
struct DockSnapshot {
    left_open: bool,
    right_open: bool,
    bottom_open: bool,
    left_w: Option<f32>,
    right_w: Option<f32>,
    bottom_h: Option<f32>,
}

fn dock_snapshot(cx: &mut gpui_kit::AsyncApp, state: &Entity<AppState>) -> Option<DockSnapshot> {
    cx.update(|cx| {
        state.read(cx).dock_area.as_ref().map(|area| {
            let a = area.read(cx);
            DockSnapshot {
                left_open: a.is_dock_open(DockPlacement::Left),
                right_open: a.is_dock_open(DockPlacement::Right),
                bottom_open: a.is_dock_open(DockPlacement::Bottom),
                left_w: a.dock_size(DockPlacement::Left).map(f32::from),
                right_w: a.dock_size(DockPlacement::Right).map(f32::from),
                bottom_h: a.dock_size(DockPlacement::Bottom).map(f32::from),
            }
        })
    })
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
    pump(cx, 200).await;
}

#[path = "common/mod.rs"]
mod common;

fn main() {
    photo_ui::app::prepare_headless_smoke();

    let root =
        std::env::temp_dir().join(format!("pt_workspace_shell_smoke_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let photos_dir = root.join("photos");
    let cfg_dir = root.join("cfg");
    let data_dir = root.join("data");
    for d in [&photos_dir, &cfg_dir, &data_dir] {
        std::fs::create_dir_all(d).expect("建冒烟临时目录失败");
    }
    assert_eq!(
        common::stage_official_business_plugins(&data_dir.join("plugins")),
        13,
        "应预装 13 个官方业务插件"
    );
    write_jpeg(&photos_dir.join("ws_01.jpg"), 1);
    write_jpeg(&photos_dir.join("ws_02.jpg"), 2);

    // SAFETY: GPUI 启动前单线程隔离配置与数据目录，确保左栏 200px + 右栏 268px 处于默认初始态
    unsafe {
        std::env::set_var("PHOTO_CONFIG_DIR", &cfg_dir);
        std::env::set_var("PHOTO_DATA_DIR", &data_dir);
    }

    let photos_for_run = photos_dir.clone();
    let root_for_clean = root.clone();
    let plugins_dir_for_hot = data_dir.join("plugins");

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
                async_cx.update(|cx| {
                    // 冒烟使用隔离数据目录，`Auto` 模式下观鸟工作流按已安装插件决定；
                    // 显式启用观鸟工作流以验收工作区活动轨与官方插件入口。
                    engine_ops::plugins::set_birding_workflow_mode(
                        task_state.clone(),
                        photo_config::BirdingWorkflowMode::Enabled,
                        cx,
                    );
                    task_state.update(cx, |s, cx| {
                        s.view_mode = ViewMode::Grid;
                        if !s.items.is_empty() {
                            s.select_single(0);
                        }
                        cx.notify();
                    });
                });
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);

                // ── 1) 1366×768 双栏全开：容器存在性与零水平溢出 ──
                let init_dock = dock_snapshot(async_cx, &task_state);
                check!(
                    format!(
                        "初始 Dock 状态为 Left={}px / Right={}px 全开且 Bottom 收起 ({init_dock:?})",
                        LEFT_PANEL_DEFAULT_WIDTH, RIGHT_PANEL_DEFAULT_WIDTH
                    ),
                    init_dock.as_ref().is_some_and(|d| {
                        d.left_open
                            && d.right_open
                            && !d.bottom_open
                            && d.left_w
                                .is_some_and(|w| (w - LEFT_PANEL_DEFAULT_WIDTH as f32).abs() <= 1.0)
                            && d.right_w.is_some_and(|w| {
                                (w - RIGHT_PANEL_DEFAULT_WIDTH as f32).abs() <= 1.0
                            })
                    })
                );

                let header_chk = check_children_no_overflow(
                    async_cx,
                    handle,
                    "workspace-header",
                    &[
                        "header-toggle-left",
                        "header-command-trigger",
                        "header-import-btn",
                        "header-lights-out",
                    ],
                    &["header-toggle-right"],
                );
                check!(format!("workspace-header 存在且零水平溢出 ({header_chk:?})"), header_chk.is_ok());

                let filter_chk = check_children_no_overflow(
                    async_cx,
                    handle,
                    "filter-bar-row-1",
                    &[
                        "filter-search-box",
                        "filter-media-dropdown",
                        "filter-core-pills",
                        "btn-filter-expand",
                        "btn-sort-dir",
                        "btn-stack-mode",
                    ],
                    &["btn-semantic-bar"],
                );
                check!(format!("filter-bar-row-1 存在且零水平溢出 ({filter_chk:?})"), filter_chk.is_ok());

                let action_chk = check_children_no_overflow(
                    async_cx,
                    handle,
                    "grid-action-bar",
                    &[
                        "act-flag-pick",
                        "act-flag-reject",
                        "act-delete",
                        "action-group-cull",
                        "action-group-organize",
                        "action-group-export",
                        "act-rescan",
                    ],
                    &["action-group-overflow", "act-selected-count"],
                );
                check!(format!("grid-action-bar 存在且零水平溢出 ({action_chk:?})"), action_chk.is_ok());

                let rail_chk = check_children_no_overflow(
                    async_cx,
                    handle,
                    "activity-rail",
                    &[
                        "rail-view-grid",
                        "rail-view-preview",
                        "rail-left-explorer",
                        "rail-left-batch",
                        "rail-plugins",
                        "rail-settings",
                    ],
                    &[],
                );
                check!(format!("activity-rail 存在且零水平溢出 ({rail_chk:?})"), rail_chk.is_ok());

                let stripe_chk = check_children_no_overflow(
                    async_cx,
                    handle,
                    "tool-stripe",
                    &[
                        "stripe-right-info",
                        "stripe-right-adjust",
                        "stripe-right-copy",
                        "stripe-bottom-toggle",
                    ],
                    &[],
                );
                check!(format!("tool-stripe 存在且零水平溢出 ({stripe_chk:?})"), stripe_chk.is_ok());

                for hidden_id in [
                    "header-recognize-all",
                    "act-recognize",
                    "rail-quick-id",
                    "stripe-right-review",
                    "triage-review",
                    "triage-unrecognized",
                    "header-plugin-action-pitta.recognition.workbench-recognize_main",
                    "act-plugin-pitta.recognition.workbench-grid_recognize-0",
                    "rail-plugin-action-pitta.recognition.workbench-rail_quick_identify",
                    "stripe-plugin-pitta.recognition.workbench-subject_review",
                ] {
                    check!(
                        format!("无识别插件时隐藏 {hidden_id}"),
                        !has_element(async_cx, handle, hidden_id)
                    );
                }

                // ── 1b) 选项 A：无识别工作台时有历史物种名仍只读展示 #info-recognition-readonly ──
                let (target_idx, saved_taxon, saved_exif_exp) = async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        let idx = s.primary_selected_index().unwrap_or(0);
                        let prev = s.items.get(idx).and_then(|m| m.taxon_name.clone());
                        let prev_exp = s.info_exif_expanded;
                        s.info_exif_expanded = false;
                        if let Some(m) = s.items.get_mut(idx) {
                            m.taxon_name = Some("白鹭".to_string());
                        }
                        s.info_scroll.set_offset(gpui_kit::point(
                            gpui_kit::px(0.0),
                            gpui_kit::px(-260.0),
                        ));
                        cx.notify();
                        (idx, prev, prev_exp)
                    })
                });
                pump(async_cx, 120).await;
                render_frame(async_cx, handle);
                check!(
                    "选项 A：无识别工作台时历史物种只读卡 #info-recognition-readonly 显现",
                    has_element(async_cx, handle, "info-recognition-readonly")
                );
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.info_exif_expanded = saved_exif_exp;
                        if let Some(m) = s.items.get_mut(target_idx) {
                            m.taxon_name = saved_taxon.clone();
                        }
                        s.info_scroll.set_offset(gpui_kit::point(
                            gpui_kit::px(0.0),
                            gpui_kit::px(0.0),
                        ));
                        cx.notify();
                    })
                });
                pump(async_cx, 100).await;

                // ── 2) 左活动轨：主视图切换 + rail-left-explorer 双击折叠/展开左栏 ──
                let c_grid = click(async_cx, handle, "rail-view-grid");
                pump(async_cx, 150).await;
                check!(
                    "点击 rail-view-grid 切回 ViewMode::Grid",
                    c_grid && read_state!(|s: &AppState| s.view_mode == ViewMode::Grid)
                );

                let c_left_1 = click(async_cx, handle, "rail-left-explorer");
                pump(async_cx, 150).await;
                let after_left_1 = dock_snapshot(async_cx, &task_state);
                check!(
                    "首次点击 rail-left-explorer 折叠 DockPlacement::Left",
                    c_left_1 && after_left_1.as_ref().is_some_and(|d| !d.left_open)
                );

                let c_left_2 = click(async_cx, handle, "rail-left-explorer");
                pump(async_cx, 150).await;
                let after_left_2 = dock_snapshot(async_cx, &task_state);
                check!(
                    "再次点击 rail-left-explorer 重开 DockPlacement::Left",
                    c_left_2 && after_left_2.as_ref().is_some_and(|d| d.left_open)
                );

                // ── 3) 右工具边条：切 4 面板 + 单面板头 + 再点激活项折叠/重开右栏 ──
                let active_r = |cx: &mut gpui_kit::AsyncApp| {
                    cx.update(|cx| {
                        task_state
                            .read(cx)
                            .dock_area
                            .as_ref()
                            .and_then(|area| active_right_panel(area, cx))
                    })
                };
                check!(
                    "初始右栏为 Info 且存在 right-dock-panel-header",
                    active_r(async_cx) == Some(DockPanelKind::Info)
                        && has_element(async_cx, handle, "right-dock-panel-header")
                );

                for (stripe_id, expected_kind) in [
                    ("stripe-right-adjust", DockPanelKind::Adjustments),
                    ("stripe-right-copy", DockPanelKind::Copy),
                ] {
                    let clicked = click(async_cx, handle, stripe_id);
                    pump(async_cx, 150).await;
                    let got = active_r(async_cx);
                    let hdr = has_element(async_cx, handle, "right-dock-panel-header");
                    check!(
                        format!("点击 {stripe_id} 切到 {expected_kind:?} 且保留 right-dock-panel-header"),
                        clicked && got == Some(expected_kind) && hdr
                    );
                    if expected_kind == DockPanelKind::Adjustments {
                        check!(
                            "无降噪插件时调节面板隐藏 adjust-denoise-section",
                            !has_element(async_cx, handle, "adjust-denoise-section")
                        );
                    }
                }

                // 当前激活为 Copy，再点 stripe-right-copy 应折叠 RightDock；再点应重开
                let c_right_collapse = click(async_cx, handle, "stripe-right-copy");
                pump(async_cx, 150).await;
                check!(
                    "再点激活的 stripe-right-copy 折叠 DockPlacement::Right",
                    c_right_collapse
                        && dock_snapshot(async_cx, &task_state)
                            .is_some_and(|d| !d.right_open)
                );
                let c_right_reopen = click(async_cx, handle, "stripe-right-info");
                pump(async_cx, 150).await;
                check!(
                    "点击 stripe-right-info 重开 DockPlacement::Right 并激活 Info",
                    c_right_reopen
                        && dock_snapshot(async_cx, &task_state)
                            .is_some_and(|d| d.right_open)
                        && active_r(async_cx) == Some(DockPanelKind::Info)
                );

                // ── 4) 底部面板：ToggleBottomPanel 与 stripe-bottom-toggle 开关且不影响左右栏尺寸 ──
                let before_bottom = dock_snapshot(async_cx, &task_state);
                fire(async_cx, handle, Box::new(ToggleBottomPanel));
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let open_bottom = dock_snapshot(async_cx, &task_state);
                check!(
                    format!("ToggleBottomPanel 展开 Bottom 且左右 Dock 尺寸不变 ({open_bottom:?})"),
                    matches!((&before_bottom, &open_bottom), (Some(b), Some(o))
                        if o.bottom_open
                            && o.left_open == b.left_open
                            && o.right_open == b.right_open
                            && o.left_w == b.left_w
                            && o.right_w == b.right_w)
                );

                fire(async_cx, handle, Box::new(ToggleBottomPanel));
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let close_bottom = dock_snapshot(async_cx, &task_state);
                check!(
                    "再次 ToggleBottomPanel 收起 Bottom 且左右 Dock 尺寸不变",
                    matches!((&before_bottom, &close_bottom), (Some(b), Some(c))
                        if !c.bottom_open && c.left_w == b.left_w && c.right_w == b.right_w)
                );

                let c_bot_1 = click(async_cx, handle, "stripe-bottom-toggle");
                pump(async_cx, 200).await;
                let bot_clicked_open = dock_snapshot(async_cx, &task_state);
                let c_bot_2 = click(async_cx, handle, "stripe-bottom-toggle");
                pump(async_cx, 200).await;
                let bot_clicked_close = dock_snapshot(async_cx, &task_state);
                check!(
                    "stripe-bottom-toggle 点击可开合 Bottom 且左右栏不变",
                    c_bot_1
                        && c_bot_2
                        && bot_clicked_open.as_ref().is_some_and(|d| d.bottom_open)
                        && matches!((&before_bottom, &bot_clicked_close), (Some(b), Some(c))
                            if !c.bottom_open && c.left_w == b.left_w && c.right_w == b.right_w)
                );

                // ── 5) 全局命令面板 (Ctrl+K) ──
                fire(async_cx, handle, Box::new(OpenCommandPalette));
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                check!(
                    "OpenCommandPalette 渲染 command-palette-dialog",
                    read_state!(|s: &AppState| matches!(
                        s.active_dialog,
                        Some(ActiveDialog::CommandPalette)
                    )) && has_element(async_cx, handle, "command-palette-dialog")
                );

                // 在命令面板输入 "plugins" 并按 Enter 执行，验证打开插件管理且写入 recent_commands
                let _ = async_cx.update(|cx| {
                    let _ = handle.update(cx, |_view, window, cx| {
                        window.input("plugins", cx);
                        window.render_frame(cx);
                    });
                });
                pump(async_cx, 150).await;
                let _ = async_cx.update(|cx| {
                    let _ = handle.update(cx, |_view, window, cx| {
                        window.press("enter", cx);
                        window.render_frame(cx);
                    });
                });
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let recent_after = read_state!(|s: &AppState| s.app_config.recent_commands.clone());
                let dialog_after = read_state!(|s: &AppState| s.active_dialog.clone());
                check!(
                    format!(
                        "命令面板执行插件管理生效且写入 recent_commands (dialog={dialog_after:?}, recent={recent_after:?})"
                    ),
                    matches!(dialog_after, Some(ActiveDialog::Plugins))
                        && has_element(async_cx, handle, "plugins-dialog")
                        && !recent_after.is_empty()
                );

                // 关闭弹窗并切回 Grid，保证后续检查处于主网格态
                fire(async_cx, handle, Box::new(Escape));
                pump(async_cx, 150).await;
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.active_dialog = None;
                        s.view_mode = ViewMode::Grid;
                        cx.notify();
                    });
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);

                // ── 6) 状态栏并行任务中心 ──
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.is_scanning = true;
                        s.is_recognizing = true;
                        cx.notify();
                    });
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);

                let task_count = async_cx.update(|cx| {
                    task_state.read(cx).active_background_tasks(cx).len()
                });
                let has_agg = has_element(async_cx, handle, "status-task-aggregate");
                check!(
                    format!("并行扫描+识别时 active_background_tasks={task_count} 且 status-task-aggregate 存在={has_agg}"),
                    task_count >= 2 && has_agg
                );

                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.task_center_open = true;
                        cx.notify();
                    });
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);
                check!(
                    "task_center_open = true 渲染 task-center-popover",
                    has_element(async_cx, handle, "task-center-popover")
                );

                // 复位后台任务状态
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| {
                        s.is_scanning = false;
                        s.is_recognizing = false;
                        s.task_center_open = false;
                        cx.notify();
                    });
                });
                pump(async_cx, 150).await;
                render_frame(async_cx, handle);

                // ── 7) 关灯模式：新增左右轨遮罩 + 既有五区遮罩全部就位且零重排 ──
                let before_lights = dock_snapshot(async_cx, &task_state);
                fire(async_cx, handle, Box::new(ToggleLightsOut));
                pump(async_cx, 200).await;
                render_frame(async_cx, handle);
                let after_lights = dock_snapshot(async_cx, &task_state);

                let scrims_ok = [
                    "lights-out-scrim-left-rail",
                    "lights-out-scrim-right-rail",
                    "lights-out-scrim-header",
                    "lights-out-scrim-status",
                    "lights-out-scrim-left-dock",
                    "lights-out-scrim-right-dock",
                    "lights-out-scrim-filter",
                ]
                .iter()
                .all(|id| has_element(async_cx, handle, id));

                check!(
                    "ToggleLightsOut 进入 Dim 且 7 个关灯遮罩全部就位、Dock 尺寸零重排",
                    read_state!(|s: &AppState| s.lights_out == LightsOutMode::Dim)
                        && scrims_ok
                        && before_lights == after_lights
                );

                // 切回正常模式
                fire(async_cx, handle, Box::new(Escape));
                pump(async_cx, 150).await;

                // ── 8) 识别插件热插拔：安装模拟识别与工作台插件后入口显现且零溢出，卸载后重新隐藏 ──
                common::stage_mock_recognition_plugin(&plugins_dir_for_hot);
                common::stage_recognition_workbench_plugin(&plugins_dir_for_hot);
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| s.rescan_plugins(cx));
                });
                pump(async_cx, 450).await;
                render_frame(async_cx, handle);
                pump(async_cx, 250).await;
                render_frame(async_cx, handle);

                for shown_id in [
                    "header-plugin-action-pitta.recognition.workbench-recognize_main",
                    "act-plugin-pitta.recognition.workbench-grid_recognize-0",
                    "rail-plugin-action-pitta.recognition.workbench-rail_quick_identify",
                    "stripe-plugin-pitta.recognition.workbench-subject_review",
                    "left-smart-view-plugin-pitta.recognition.workbench-needs_review",
                    "left-smart-view-plugin-pitta.recognition.workbench-unrecognized",
                ] {
                    check!(
                        format!("安装识别插件与工作台并 rescan 后显现 {shown_id}"),
                        has_element(async_cx, handle, shown_id)
                    );
                }
                let hot_action_chk = check_children_no_overflow(
                    async_cx,
                    handle,
                    "grid-action-bar",
                    &[
                        "act-plugin-pitta.recognition.workbench-grid_recognize-0",
                        "act-flag-pick",
                        "act-flag-reject",
                        "act-delete",
                        "action-group-cull",
                        "action-group-organize",
                        "action-group-export",
                        "act-rescan",
                    ],
                    &["action-group-overflow", "act-selected-count"],
                );
                check!(
                    format!("热加载识别插件后 grid-action-bar 仍零水平溢出 ({hot_action_chk:?})"),
                    hot_action_chk.is_ok()
                );

                common::remove_mock_recognition_plugin(&plugins_dir_for_hot);
                common::remove_recognition_workbench_plugin(&plugins_dir_for_hot);
                async_cx.update(|cx| {
                    task_state.update(cx, |s, cx| s.rescan_plugins(cx));
                });
                pump(async_cx, 250).await;
                render_frame(async_cx, handle);

                for hidden_id in [
                    "header-plugin-action-pitta.recognition.workbench-recognize_main",
                    "act-plugin-pitta.recognition.workbench-grid_recognize-0",
                    "rail-plugin-action-pitta.recognition.workbench-rail_quick_identify",
                    "stripe-plugin-pitta.recognition.workbench-subject_review",
                    "left-smart-view-plugin-pitta.recognition.workbench-needs_review",
                    "left-smart-view-plugin-pitta.recognition.workbench-unrecognized",
                ] {
                    check!(
                        format!("卸载识别插件并 rescan 后重新隐藏 {hidden_id}"),
                        !has_element(async_cx, handle, hidden_id)
                    );
                }

                let _ = std::fs::remove_dir_all(&root_for_clean);

                if failures > 0 {
                    eprintln!("{failures} 项失败");
                    std::process::exit(1);
                }
                println!("全部通过");
                std::process::exit(0);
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
