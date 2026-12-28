//! 手动冒烟：近重复检测经外部进程插件（pitta.bundled.duplicates → photo-plugin-tools）。
//!
//! 跑法：
//!   XDG_CONFIG_HOME=/tmp/pt-dup-config xvfb-run -a \
//!     cargo run -p photo-ui --example duplicates_smoke
//! 前置：已构建 `cargo build --manifest-path external-plugins/photo-plugin-tools/Cargo.toml --target-dir desktop/target`。
//! 全部通过退出码 0；失败退出码 1。

use std::path::Path;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Point, WindowBounds, WindowOptions, px, size};

use photo_plugin::UiEvent;
use photo_ui::actions::Rescan;
use photo_ui::state::{ActiveDialog, AppState};

async fn pump(async_cx: &mut gpui_kit::AsyncApp, ms: u64) {
    async_cx
        .background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn fire(
    async_cx: &mut gpui_kit::AsyncApp,
    handle: gpui_kit::AnyWindowHandle,
    action: Box<dyn gpui_kit::Action>,
) {
    let _ = async_cx.update(|cx| {
        let _ = handle.update(cx, |_view, window, cx| {
            window.dispatch_action(action, cx);
        });
    });
}

fn render_frame(cx: &mut gpui_kit::AsyncApp, handle: gpui_kit::AnyWindowHandle) {
    let _ = cx.update(|cx| {
        let _ = handle.update(cx, |_view, window, cx| {
            window.render_frame(cx);
        });
    });
}

/// 直接构造 dHash 位模式可控的素材（9×8 灰度网格，位模式决定「左 < 右」）。
fn write_pattern(path: &Path, pattern: u8) {
    const CELL: u32 = 24;
    let mut grid = [[0u8; 9]; 8];
    for y in 0..8usize {
        let mut v: i32 = 128;
        grid[y][0] = v as u8;
        for x in 0..8usize {
            let bit = (pattern >> x) & 1 == 1;
            v += if bit { 12 } else { -12 };
            grid[y][x + 1] = v as u8;
        }
    }
    let img = image::RgbImage::from_fn(9 * CELL, 8 * CELL, |x, y| {
        let v = grid[(y / CELL).min(7) as usize][(x / CELL).min(8) as usize];
        image::Rgb([v, v, v])
    });
    img.save(path).expect("写测试素材失败");
}

#[path = "common/mod.rs"]
mod common;

fn main() {
    photo_ui::app::prepare_headless_smoke();
    let plugins_dir = common::isolated_business_plugins_dir("duplicates_smoke");
    common::install_plugin_binary(
        &plugins_dir,
        "pitta.bundled.duplicates",
        "photo-plugin-tools",
    );
    let cfg_dir = std::env::temp_dir().join("pt_duplicates_smoke_config");
    let _ = std::fs::remove_dir_all(&cfg_dir);
    std::fs::create_dir_all(&cfg_dir).expect("建隔离配置目录失败");
    // SAFETY: 在 GPUI 启动前、进程单线程时设置
    unsafe {
        std::env::set_var("PHOTO_CONFIG_DIR", &cfg_dir);
    }

    let dir = std::env::temp_dir().join("pt_duplicates_smoke");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建素材目录失败");
    write_pattern(&dir.join("a1.png"), 0xAA);
    write_pattern(&dir.join("a2.png"), 0xAA);
    write_pattern(&dir.join("b1.png"), 0x55);
    write_pattern(&dir.join("b2.png"), 0x55);
    write_pattern(&dir.join("c1.png"), 0xF0);
    write_pattern(&dir.join("c2.png"), 0x0F);
    write_pattern(&dir.join("c3.png"), 0xCC);
    write_pattern(&dir.join("c4.png"), 0x33);

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        gpui_kit::component::init(cx);
        photo_ui::theme::apply(None, false, None, None, cx);
        AppState::register_keybindings(cx);
        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point {
                    x: px(0.),
                    y: px(0.),
                },
                size: size(px(1100.), px(760.)),
            })),
            titlebar: None,
            ..Default::default()
        };
        let open_task = cx.open_window(window_options, move |window, cx| {
            let state = cx.new(|cx| AppState::build(window, cx));
            let handle = window.window_handle();
            photo_ui::app::focus_root(&state, window, cx);
            state.update(cx, |state, cx| {
                state.current_dir = Some(dir.clone());
                cx.notify();
            });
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

                pump(async_cx, 300).await;
                fire(async_cx, handle, Box::new(Rescan));
                for _ in 0..60 {
                    pump(async_cx, 100).await;
                    if async_cx.update(|cx| task_state.read(cx).items.len()) == 8 {
                        break;
                    }
                }
                let count = async_cx.update(|cx| task_state.read(cx).items.len());
                check!("扫描到 8 张素材", count == 8);
                if count != 8 {
                    eprintln!("FAIL: 扫描没有结果，后续检查无意义");
                    std::process::exit(1);
                }

                // 1) 通过插件动作（GridCullMenu 动作 id）触发 OpenDialog 副作用
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.duplicates",
                            "inspection.find_duplicates",
                        ),
                        UiEvent::Click {
                            id: "inspection.find_duplicates".into(),
                        },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.duplicates".into(),
                        "inspection.find_duplicates".into(),
                        ctx_snap,
                        event,
                        None,
                        "插件执行失败",
                        cx,
                    );
                });
                let mut opened = false;
                for _ in 0..60 {
                    pump(async_cx, 100).await;
                    let dialog = async_cx.update(|cx| task_state.read(cx).active_dialog.clone());
                    if matches!(dialog, Some(ActiveDialog::PluginModal { .. })) {
                        opened = true;
                        break;
                    }
                }
                for _ in 0..10 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 30).await;
                }
                check!("插件动作打开通用插件模态窗", opened);

                // 2) 点击模态窗中的开始检测按钮：走 ui.event -> StartBackgroundJob
                async_cx.update(|cx| {
                    task_state.update(cx, |s, _| {
                        s.status_message = None;
                    });
                });
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.duplicates",
                            "duplicates.dialog",
                        ),
                        UiEvent::Click {
                            id: "duplicates.start".into(),
                        },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.duplicates".into(),
                        "duplicates.dialog".into(),
                        ctx_snap,
                        event,
                        None,
                        "插件执行失败",
                        cx,
                    );
                });
                let mut saw_job = false;
                let mut job_done = false;
                for _ in 0..300 {
                    pump(async_cx, 10).await;
                    let (running, busy, completed_status) = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        (
                            !s.active_plugin_jobs.is_empty(),
                            s.active_plugin_jobs
                                .iter()
                                .any(|j| j.id == "duplicates.scan"),
                            s.status_message
                                .as_ref()
                                .is_some_and(|(m, _)| m.contains("近重复照片检测")),
                        )
                    });
                    if busy || completed_status {
                        saw_job = true;
                    }
                    if saw_job && !running {
                        job_done = true;
                        break;
                    }
                }
                for _ in 0..10 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 30).await;
                }
                check!("点击开始检测后启动插件后台任务", saw_job);
                check!("后台任务执行完成并退场", job_done);

                // 3) 清理第一组多余照片：先从实时 UiNode 树取出稳定的 `duplicates.trash:<group_id>` 按钮，
                //    触发 TrashPaths 副作用 -> PluginTrashConfirm 二次确认 -> 宿主移入回收站
                let tree_snap_ctx = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                        s,
                        "pitta.bundled.duplicates",
                        "duplicates.dialog",
                    )
                });
                let mut trash_btn_id: Option<String> = None;
                {
                    let mut ticket = async_cx.update(|cx| {
                        task_state.read(cx).plugin_runtime.start_render_slot(
                            "pitta.bundled.duplicates",
                            "duplicates.dialog",
                            tree_snap_ctx,
                            None,
                        )
                    });
                    fn find_trash_id(v: &serde_json::Value) -> Option<String> {
                        match v {
                            serde_json::Value::Object(map) => {
                                if let Some(serde_json::Value::String(id)) = map.get("id")
                                    && id.starts_with("duplicates.trash:")
                                {
                                    return Some(id.clone());
                                }
                                map.values().find_map(find_trash_id)
                            }
                            serde_json::Value::Array(arr) => arr.iter().find_map(find_trash_id),
                            _ => None,
                        }
                    }
                    for _ in 0..60 {
                        if let Some(photo_plugin::UiRenderOutcome::Ok { response, .. }) =
                            ticket.poll()
                        {
                            if let Some(tree) = response.tree
                                && let Ok(val) = serde_json::to_value(&tree)
                            {
                                trash_btn_id = find_trash_id(&val);
                            }
                            break;
                        }
                        pump(async_cx, 20).await;
                    }
                }
                let trash_btn_id = trash_btn_id.unwrap_or_else(|| "duplicates.trash:0".to_string());
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.duplicates",
                            "duplicates.dialog",
                        ),
                        UiEvent::Click { id: trash_btn_id },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.duplicates".into(),
                        "duplicates.dialog".into(),
                        ctx_snap,
                        event,
                        None,
                        "插件执行失败",
                        cx,
                    );
                });
                let mut trash_confirm_ready = false;
                for _ in 0..60 {
                    pump(async_cx, 50).await;
                    let ready = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        matches!(s.active_dialog, Some(ActiveDialog::PluginTrashConfirm))
                            && s.pending_plugin_trash.as_ref().is_some_and(|p| {
                                p.paths.iter().any(|path| path.ends_with("a2.png"))
                            })
                    });
                    if ready {
                        trash_confirm_ready = true;
                        break;
                    }
                }
                check!(
                    "TrashPaths 触发 PluginTrashConfirm 确认弹窗",
                    trash_confirm_ready
                );
                if trash_confirm_ready {
                    async_cx.update(|cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            window.render_frame(cx);
                            window.click("plugin-trash-confirm", cx);
                            window.render_frame(cx);
                        });
                    });
                }
                let mut removed = false;
                for _ in 0..100 {
                    pump(async_cx, 50).await;
                    if !dir.join("a2.png").exists() {
                        removed = true;
                        break;
                    }
                }
                check!("多余照片被移入回收站（a2.png 不再位于素材目录）", removed);
                for _ in 0..10 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 30).await;
                }

                // 4) 重开插件模态窗并验证 CloseDialog 副作用关闭模态窗
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.duplicates",
                            "inspection.find_duplicates",
                        ),
                        UiEvent::Click {
                            id: "inspection.find_duplicates".into(),
                        },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.duplicates".into(),
                        "inspection.find_duplicates".into(),
                        ctx_snap,
                        event,
                        None,
                        "插件执行失败",
                        cx,
                    );
                });
                let mut reopened = false;
                for _ in 0..60 {
                    pump(async_cx, 50).await;
                    let dialog = async_cx.update(|cx| task_state.read(cx).active_dialog.clone());
                    if matches!(dialog, Some(ActiveDialog::PluginModal { .. })) {
                        reopened = true;
                        break;
                    }
                }
                if reopened {
                    let (ctx_snap, event) = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        (
                            photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                                s,
                                "pitta.bundled.duplicates",
                                "duplicates.dialog",
                            ),
                            UiEvent::Click {
                                id: "duplicates.close".into(),
                            },
                        )
                    });
                    async_cx.update(|cx| {
                        photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                            task_state.clone(),
                            "pitta.bundled.duplicates".into(),
                            "duplicates.dialog".into(),
                            ctx_snap,
                            event,
                            None,
                            "插件执行失败",
                            cx,
                        );
                    });
                }
                let mut closed = false;
                for _ in 0..60 {
                    pump(async_cx, 100).await;
                    if reopened && async_cx.update(|cx| task_state.read(cx).active_dialog.is_none())
                    {
                        closed = true;
                        break;
                    }
                }
                check!("插件 CloseDialog 副作用关闭模态窗", closed);

                let hold = std::env::var("PHOTO_SMOKE_HOLD_MS")
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(300);
                pump(async_cx, hold).await;
                if failures == 0 {
                    println!("ALL PASS");
                } else {
                    eprintln!("{failures} 项失败");
                    std::process::exit(1);
                }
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
