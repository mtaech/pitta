//! 手动冒烟：多模态媒体插件（pitta.bundled.multimodal-media → photo-plugin-tools --mode multimodal-media）。
//!
//! 前置：已构建 `cargo build --manifest-path external-plugins/photo-plugin-tools/Cargo.toml --target-dir desktop/target`。

use std::path::Path;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Point, WindowBounds, WindowOptions, px, size};

use photo_plugin::UiEvent;
use photo_ui::actions::Rescan;
use photo_ui::state::AppState;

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

/// 写一个 0.5 秒单声道 16-bit WAV（440Hz 正弦）。
fn write_wav(path: &Path) {
    let sample_rate = 44_100u32;
    let samples: Vec<i16> = (0..sample_rate / 2)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12000.0) as i16
        })
        .collect();
    let data_len = (samples.len() * 2) as u32;
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out).expect("写 WAV 失败");
}

#[path = "common/mod.rs"]
mod common;

fn main() {
    photo_ui::app::prepare_headless_smoke();
    let plugins_dir = common::isolated_business_plugins_dir("multimodal_smoke");
    common::install_plugin_binary(
        &plugins_dir,
        "pitta.bundled.multimodal-media",
        "photo-plugin-tools",
    );
    let cfg_dir = std::env::temp_dir().join("pt_multimodal_smoke_config");
    let _ = std::fs::remove_dir_all(&cfg_dir);
    std::fs::create_dir_all(&cfg_dir).expect("建隔离配置目录失败");
    // SAFETY: 在 GPUI 启动前、进程单线程时设置
    unsafe {
        std::env::set_var("PHOTO_CONFIG_DIR", &cfg_dir);
    }

    let dir = std::env::temp_dir().join("pt_multimodal_smoke");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建素材目录失败");
    write_wav(&dir.join("chirp.wav"));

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
                for _ in 0..80 {
                    pump(async_cx, 100).await;
                    if async_cx.update(|cx| task_state.read(cx).items.len()) == 1 {
                        break;
                    }
                }
                let count = async_cx.update(|cx| task_state.read(cx).items.len());
                check!("扫描到 1 个音频素材", count == 1);
                if count != 1 {
                    eprintln!("FAIL: 扫描没有结果，后续检查无意义");
                    std::process::exit(1);
                }
                let mut has_media_info = false;
                for _ in 0..80 {
                    pump(async_cx, 100).await;
                    has_media_info = async_cx.update(|cx| {
                        task_state
                            .read(cx)
                            .items
                            .first()
                            .is_some_and(|m| m.media_info.is_some())
                    });
                    if has_media_info {
                        break;
                    }
                }
                check!("音频媒体元数据已探测", has_media_info);

                // 1) 点击插件动作打开底部工具窗口（OpenToolWindow 副作用）
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.multimodal-media",
                            "view.open_audio_spectrogram",
                        ),
                        UiEvent::Click {
                            id: "view.open_audio_spectrogram".into(),
                        },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.multimodal-media".into(),
                        "view.open_audio_spectrogram".into(),
                        ctx_snap,
                        event,
                        None,
                        "插件执行失败",
                        cx,
                    );
                });
                let mut opened = false;
                for _ in 0..80 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 100).await;
                    let tool = async_cx.update(|cx| {
                        task_state
                            .read(cx)
                            .active_plugin_tool_windows
                            .bottom
                            .clone()
                    });
                    if tool
                        .as_deref()
                        .is_some_and(|t| t.contains("audio_spectrogram"))
                    {
                        opened = true;
                        break;
                    }
                }
                check!("插件动作打开底部声纹工具窗口", opened);

                // 2) 渲染多帧，插件槽位（media_info / audio_spectrogram）渲染不 panic
                for _ in 0..10 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 40).await;
                }
                check!("插件工具窗口渲染多帧", true);

                // 3) 点击「声纹识别」：无 BirdNET 插件时后台任务优雅报错结束
                async_cx.update(|cx| {
                    task_state.update(cx, |state, cx| {
                        state.selected_indices = vec![0];
                        cx.notify();
                    });
                });
                for _ in 0..4 {
                    render_frame(async_cx, handle);
                    pump(async_cx, 40).await;
                }
                let (ctx_snap, event) = async_cx.update(|cx| {
                    let s = task_state.read(cx);
                    (
                        photo_ui::state::engine_ops::plugins::build_ui_context_snapshot(
                            s,
                            "pitta.bundled.multimodal-media",
                            "audio_spectrogram",
                        ),
                        UiEvent::Click {
                            id: "audio.recognize".into(),
                        },
                    )
                });
                async_cx.update(|cx| {
                    photo_ui::state::engine_ops::plugins::dispatch_plugin_click_async(
                        task_state.clone(),
                        "pitta.bundled.multimodal-media".into(),
                        "audio_spectrogram".into(),
                        ctx_snap,
                        event,
                        None,
                        "插件执行失败",
                        cx,
                    );
                });
                let mut job_started = false;
                let mut job_done = false;
                for _ in 0..150 {
                    pump(async_cx, 100).await;
                    let (status, busy) = async_cx.update(|cx| {
                        let s = task_state.read(cx);
                        (
                            s.status_message.as_ref().map(|(m, _)| m.clone()),
                            !s.active_plugin_jobs.is_empty(),
                        )
                    });
                    let matched = status.as_deref().is_some_and(|m| m.contains("声纹识别"));
                    if matched {
                        job_started = true;
                    }
                    if matched && !busy {
                        job_done = true;
                        break;
                    }
                }
                check!("点击声纹识别后插件任务给出结果（状态栏）", job_started);
                check!("声纹识别任务优雅结束（无 BirdNET 插件也可收尾）", job_done);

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
