//! AI 图像降噪执行桥接（`enhance.denoiser` 外部插件扩展点）。
//!
//! 职责：
//! - 缓存并复用常驻 [`ImageDenoiser`] ONNX 会话（切插件 / 释放内存时随 `TakenInferenceHandles` 安全释放）；
//! - 「预览降噪」：对当前焦点图执行 RAW 无预滤波 16-bit 解码 → 先裁切 → 长边上限 2560px → 色调烘焙 → 分块降噪，
//!   结果同时保留 GPU `Arc<Image>`（零卡顿切换 `\` 对比原图）与内存 `Arc<RgbImage>`（一键另存 `*_denoised.jpg`）；
//! - 逐块进度推送与毫秒级取消。

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Entity, Image, ImageFormat};
use photo_plugin::{ExtensionPointId, PluginRegistry};
use photo_plugins::{
    DenoiseError, DenoiseProgress, ImageDenoiser, ImageUpscaler, load_image_denoiser_from_registry,
};

use crate::image::source_file_of;
use crate::model::export::unique_output_path;

use super::super::app_state::AppState;
use super::plugins::PluginLifecycleGate;
use super::preview::load_adjustments;

/// 共享图像降噪器句柄（复用 ONNX Session，避免每次降噪重复加载几十 MB 权重）。
pub type SharedImageDenoiser = Arc<parking_lot::Mutex<Option<Box<dyn ImageDenoiser>>>>;

/// 共享图像超分器句柄（仅在导出时按需装配并复用 ONNX Session）。
pub type SharedImageUpscaler = Arc<parking_lot::Mutex<Option<Box<dyn ImageUpscaler>>>>;

/// 预览快速降噪的长边上限（既能 1:1 审片羽翼细节，又把推理耗时压在数十秒内；全分辨率请走导出）。
pub const PREVIEW_DENOISE_MAX_EDGE: u32 = 2560;

/// 当前焦点图的 AI 降噪预览成果（切图 / 调色 / 热卸载插件时自动失效）。
#[derive(Clone)]
pub struct DenoisedPreview {
    pub path: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub image: Arc<Image>,
    pub rgb: Arc<image::RgbImage>,
    pub cropped_dims: (u32, u32),
    pub output_dims: (u32, u32),
    pub elapsed_ms: u64,
}

enum DenoiseEvent {
    Progress(DenoiseProgress),
    Finished(Result<DenoisedPreview, String>),
}

/// 检查当前是否有已启用的 AI 降噪插件正处于卸载/更新门控期。
pub(crate) fn any_denoiser_plugin_unloading(
    gate: &PluginLifecycleGate,
    registry: &PluginRegistry,
) -> bool {
    registry.plugins.values().any(|p| {
        p.is_enabled()
            && p.manifest
                .extensions
                .iter()
                .any(|ext| ext.point == ExtensionPointId::EnhanceDenoiser)
            && gate.is_unloading(&p.manifest.id)
    })
}

/// 检查当前是否有已启用的 AI 超分插件正处于卸载/更新门控期。
pub(crate) fn any_upscaler_plugin_unloading(
    gate: &PluginLifecycleGate,
    registry: &PluginRegistry,
) -> bool {
    registry.plugins.values().any(|p| {
        p.is_enabled()
            && p.manifest
                .extensions
                .iter()
                .any(|ext| ext.point == ExtensionPointId::EnhanceUpscaler)
            && gate.is_unloading(&p.manifest.id)
    })
}

/// 对当前焦点照片执行 AI 降噪预览（长边上限 `2560px`，不修改原图）。
pub fn start_denoise_current(state_entity: Entity<AppState>, cx: &mut App) {
    const TICK_MS: u64 = 120;

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();

    let prepared = state_entity.update(cx, |state, cx| {
        if state.is_denoising {
            return None;
        }
        if !state.plugin_manager.capabilities().has_image_denoisers {
            state.set_status_message("未启用任何 AI 降噪插件，请在「插件管理」中安装启用");
            cx.notify();
            return None;
        }
        if any_denoiser_plugin_unloading(
            &state.plugin_lifecycle_gate,
            &state.plugin_manager.registry,
        ) {
            state.set_status_message("降噪插件正在卸载或更新，请稍后再试");
            cx.notify();
            return None;
        }

        let Some(meta) = state.primary_selected_meta().cloned() else {
            state.set_status_message("请先选择一张照片");
            cx.notify();
            return None;
        };
        if meta.is_non_image() {
            state.set_status_message("视频与录音暂不支持 AI 图像降噪");
            cx.notify();
            return None;
        }
        let Some(source) = source_file_of(&meta) else {
            state.set_status_message("无法定位照片文件，无法降噪");
            cx.notify();
            return None;
        };
        if source.format.is_other() {
            state.set_status_message("当前文件格式不支持 AI 降噪");
            cx.notify();
            return None;
        }

        let path = meta.primary_path.clone();
        let params = if state.adjust_path.as_deref() == Some(path.as_str()) {
            state.adjust
        } else {
            load_adjustments(state, &path)
        };

        state.is_denoising = true;
        state.denoise_done_tiles = 0;
        state.denoise_total_tiles = 0;
        state.denoise_cancel = cancel.clone();
        state.denoise_compare_original = false;
        state.set_status_message("正在解码并准备 AI 降噪…");
        cx.notify();

        Some((
            path,
            source,
            params,
            state.image_denoiser.clone(),
            state.plugin_manager.registry.clone(),
            state.app_config.plugins.settings.clone(),
            state.plugin_generation,
        ))
    });

    let Some((path, source, params, shared_denoiser, registry, plugin_settings, plugin_gen)) =
        prepared
    else {
        return;
    };

    let (tx, rx) = std::sync::mpsc::channel::<DenoiseEvent>();

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let tx_worker = tx.clone();
        async_cx
            .background_executor()
            .spawn(async move {
                let started = Instant::now();
                let res = (|| -> Result<DenoisedPreview, String> {
                    let baked = photo_engine::convert::bake_rgb8_for_denoise(
                        &source,
                        &params,
                        Some(PREVIEW_DENOISE_MAX_EDGE),
                        Some(cancel_worker.clone()),
                    )
                    .map_err(|e| match e {
                        photo_engine::convert::ConvertError::Cancelled => "CANCELLED".to_string(),
                        other => format!("解码图像失败: {other}"),
                    })?;

                    if cancel_worker.load(Ordering::Relaxed) {
                        return Err("CANCELLED".to_string());
                    }

                    let (denoised_rgb, plugin_id, plugin_name) = {
                        let mut guard = shared_denoiser.lock();
                        if guard.is_none() {
                            let loaded =
                                load_image_denoiser_from_registry(&registry, &plugin_settings)
                                    .map_err(|e| e.to_string())?;
                            *guard = Some(loaded);
                        }
                        let denoiser = guard.as_mut().expect("denoiser just initialized");
                        let info = denoiser.info().clone();
                        let out = denoiser
                            .denoise_rgb8(&baked.image, None, Some(&cancel_worker), &mut |p| {
                                let _ = tx_worker.send(DenoiseEvent::Progress(p));
                            })
                            .map_err(|e| match e {
                                DenoiseError::Cancelled => "CANCELLED".to_string(),
                                other => other.to_string(),
                            })?;
                        (out, info.plugin_id, info.plugin_name)
                    };

                    if cancel_worker.load(Ordering::Relaxed) {
                        return Err("CANCELLED".to_string());
                    }

                    let jpeg_bytes =
                        photo_engine::convert::encode_rgb8_jpeg_bytes(&denoised_rgb, 95)
                            .map_err(|e| format!("编码降噪预览失败: {e}"))?;
                    let output_dims = denoised_rgb.dimensions();
                    let image = Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg_bytes));
                    Ok(DenoisedPreview {
                        path: path.clone(),
                        plugin_id,
                        plugin_name,
                        image,
                        rgb: Arc::new(denoised_rgb),
                        cropped_dims: baked.cropped_dims,
                        output_dims,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    })
                })();
                let _ = tx_worker.send(DenoiseEvent::Finished(res));
            })
            .detach();

        loop {
            async_cx
                .background_executor()
                .timer(Duration::from_millis(TICK_MS))
                .await;

            let keep_running = async_cx.update(|cx| {
                state_entity.update(cx, |state, cx| {
                    if !Arc::ptr_eq(&state.denoise_cancel, &cancel) {
                        return false;
                    }

                    let mut finished: Option<Result<DenoisedPreview, String>> = None;
                    let mut progress_changed = false;
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            DenoiseEvent::Progress(p) => {
                                state.denoise_done_tiles = p.done_tiles as u32;
                                state.denoise_total_tiles = p.total_tiles as u32;
                                progress_changed = true;
                            }
                            DenoiseEvent::Finished(res) => {
                                finished = Some(res);
                            }
                        }
                    }

                    if let Some(res) = finished {
                        state.is_denoising = false;
                        state.denoise_done_tiles = 0;
                        state.denoise_total_tiles = 0;
                        match res {
                            Ok(preview) => {
                                let same_photo = state
                                    .primary_selected_meta()
                                    .is_some_and(|m| m.primary_path == preview.path);
                                if state.plugin_generation == plugin_gen && same_photo {
                                    let secs = preview.elapsed_ms as f32 / 1000.0;
                                    let (w, h) = preview.output_dims;
                                    state.denoised_preview = Some(preview);
                                    state.denoise_compare_original = false;
                                    state.set_status_message(format!(
                                        "AI 降噪完成：{w}×{h}（耗时 {secs:.1}s）"
                                    ));
                                }
                            }
                            Err(msg) if msg == "CANCELLED" => {
                                state.set_status_message("已取消 AI 降噪");
                            }
                            Err(err) => {
                                state.set_status_message(format!("AI 降噪失败：{err}"));
                            }
                        }
                        cx.notify();
                        return false;
                    }

                    if progress_changed {
                        if state.denoise_total_tiles > 0 {
                            state.set_status_message(format!(
                                "AI 降噪中 {}/{} 块…",
                                state.denoise_done_tiles, state.denoise_total_tiles
                            ));
                        }
                        cx.notify();
                    }
                    true
                })
            });

            if !keep_running {
                break;
            }
        }
    })
    .detach();
}

/// 取消当前进行中的 AI 降噪任务。
pub fn cancel_denoise_current(state: &mut AppState, cx: &mut Context<AppState>) {
    state.denoise_cancel.store(true, Ordering::Relaxed);
    state.set_status_message("正在取消 AI 降噪…");
    cx.notify();
}

/// 清除当前照片的 AI 降噪预览效果（回到常规渲染，不删磁盘原图）。
pub fn clear_denoised_preview(state: &mut AppState, cx: &mut Context<AppState>) {
    state.denoised_preview = None;
    state.denoise_compare_original = false;
    state.set_status_message("已还原常规预览");
    cx.notify();
}

/// 将当前生效的 AI 降噪结果另存为原图同目录下的 `{stem}_denoised.jpg`（绝不覆盖原文件）。
pub fn save_denoised_current(state_entity: Entity<AppState>, cx: &mut App) {
    let payload = state_entity.update(cx, |state, cx| {
        let Some(preview) = state.denoised_preview.as_ref() else {
            state.set_status_message("当前没有可保存的降噪结果");
            cx.notify();
            return None;
        };
        let src_path = PathBuf::from(&preview.path);
        let Some(parent) = src_path.parent() else {
            state.set_status_message("无法确定原图所在目录");
            cx.notify();
            return None;
        };
        let stem = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("photo");
        let base_name = format!("{stem}_denoised");
        let mut used = HashSet::new();
        let output = unique_output_path(parent, &base_name, "jpg", &mut used);
        let rgb = Arc::clone(&preview.rgb);
        state.set_status_message("正在保存降噪图…");
        cx.notify();
        Some((rgb, output))
    });

    let Some((rgb, output)) = payload else {
        return;
    };

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let out_c = output.clone();
        let res = async_cx
            .background_executor()
            .spawn(async move {
                photo_engine::convert::encode_rgb8_jpeg_to_file(&rgb, 95, &out_c)
                    .map_err(|e| e.to_string())
            })
            .await;

        async_cx.update(|cx| {
            state_entity.update(cx, |state, cx| {
                match res {
                    Ok(saved) => {
                        let name = saved
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| saved.display().to_string());
                        state.set_status_message(format!("已保存降噪图：{name}"));
                    }
                    Err(e) => {
                        state.set_status_message(format!("保存降噪图失败：{e}"));
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}
