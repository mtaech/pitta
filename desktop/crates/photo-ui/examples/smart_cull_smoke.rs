//! 手动冒烟：画质评分与智能初筛经外部进程插件（pitta.bundled.smart-cull → photo-plugin-tools --mode smart-cull）。
//!
//! 前置：已构建 `cargo build --manifest-path external-plugins/photo-plugin-tools/Cargo.toml --target-dir desktop/target`。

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

/// 生成清晰主体（高频纹理）或模糊图（低对比平滑块）。
fn write_image(path: &Path, sharp: bool) {
    let img = image::RgbImage::from_fn(480, 360, |x, y| {
        let v = if sharp {
            if ((x + y) / 2) % 2 == 0 { 205 } else { 55 }
        } else {
            if ((x + y) / 48) % 2 == 0 { 130 } else { 120 }
        };
        image::Rgb([v, (v as f32 * 0.88) as u8, (v as f32 * 0.72) as u8])
    });
    img.save(path).expect("写测试素材失败");
}

#[path = "common/mod.rs"]
mod common;

fn main() {
    photo_ui::app::prepare_headless_smoke();
    let plugins_dir = common::isolated_business_plugins_dir("smart_cull_smoke");
    common::install_plugin_binary(
        &plugins_dir,
        "pitta.bundled.smart-cull",
        "photo-plugin-tools",
    );
    let cfg_dir = std::env::temp_dir().join("pt_smart_cull_smoke_config");
    let _ = std::fs::remove_dir_all(&cfg_dir);
    std::fs::create_dir_all(&cfg_dir).expect("建隔离配置目录失败");
    // SAFETY: 在 GPUI 启动前、进程单线程时设置
    unsafe {
        std::env::set_var("PHOTO_CONFIG_DIR", &cfg_dir);
    }

    let dir = std::env::temp_dir().join("pt_smart_cull_smoke");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建素材目录失败");
    write_image(&dir.join("sharp_a.png"), true);
    write_image(&dir.join("sharp_b.png"), true);
    write_image(&dir.join("blur_a.png"), false);
    write_image(&dir.join("blur_b.png"), false);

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
                    if async_cx.update(|cx| task_state.read(cx).items.len()) == 4 {
                        break;
                    }
                }
                let count = async_cx.update(|cx| task_state.read(cx).items.len());
                check!("扫描到 4 张素材", count == 4);
                if count != 4 {
                    eprintln!("FAIL: 扫描没有结果，后续检查无意义");
                    std::process::exit(1);
                }

                // 1) 点击插件动作打开通用插件模态窗
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.smart-cull",
                            "cull.auto_cull",
                        ),
                        UiEvent::Click {
                            id: "cull.auto_cull".into(),
                        },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.smart-cull".into(),
                        "cull.auto_cull".into(),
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
                check!("插件动作打开通用插件模态窗", opened);

                // 2) 点击「评估画质」：插件后台任务经 host.asset.thumbnail + 内置画质算法打分
                let click_in_dialog = |async_cx: &mut gpui_kit::AsyncApp, id: &str| {
                    let id_owned = id.to_string();
                    let (ctx_snap, event) = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        (
                            photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                                s,
                                "pitta.bundled.smart-cull",
                                "cull.dialog",
                            ),
                            UiEvent::Click {
                                id: id_owned.clone(),
                            },
                        )
                    });
                    let _ = async_cx.update(|cx| {
                        photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                            task_state.clone(),
                            "pitta.bundled.smart-cull".into(),
                            "cull.dialog".into(),
                            ctx_snap,
                            event,
                            None,
                            "插件执行失败",
                            cx,
                        );
                    });
                };
                click_in_dialog(async_cx, "cull.evaluate");
                let mut evaluated = false;
                for _ in 0..200 {
                    pump(async_cx, 100).await;
                    let all_scored = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        !s.items.is_empty() && s.items.iter().all(|m| m.quality_score.is_some())
                    });
                    let busy =
                        async_cx.update(|cx| !task_state.read(cx).active_plugin_jobs.is_empty());
                    if all_scored && !busy {
                        evaluated = true;
                        break;
                    }
                }
                for _ in 0..10 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 30).await;
                }
                check!(
                    "插件评估画质写回宿主（全部照片有 quality_score）",
                    evaluated
                );

                // 3) 点击「应用初筛」：插件请求保护名录、计算方案并写回标记
                click_in_dialog(async_cx, "cull.run");
                let mut applied = false;
                for _ in 0..200 {
                    pump(async_cx, 100).await;
                    let (marked, busy) = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        (
                            s.items.iter().any(|m| {
                                m.flag.is_some() || m.rating != photo_domain::Rating::None
                            }),
                            !s.active_plugin_jobs.is_empty(),
                        )
                    });
                    if marked && !busy {
                        applied = true;
                        break;
                    }
                }
                check!("插件初筛写回筛选标记", applied);

                // 4) 关闭插件模态窗
                click_in_dialog(async_cx, "cull.close");
                let mut closed = false;
                for _ in 0..60 {
                    pump(async_cx, 100).await;
                    if async_cx.update(|cx| task_state.read(cx).active_dialog.is_none()) {
                        closed = true;
                        break;
                    }
                }
                check!("插件 CloseDialog 副作用关闭模态窗", closed);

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
