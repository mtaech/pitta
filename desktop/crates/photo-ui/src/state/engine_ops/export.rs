//! 批量导出（烘焙调整参数 → 可选 AI 降噪/超分 → 按插件 `export.transcoder` 选定的图片编码，默认 JPEG）与 eBird CSV 导出。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::{App, Context, Entity, Window};
use photo_domain::{AdjustParams, SourceFile};

use crate::image::source_file_of;
use photo_plugins::export::transcoder::ExportTranscoder;

use super::super::app_state::AppState;
use super::preview::load_adjustments;

/// 一个导出作业：源文件 + 已解析的调整参数 + 已排定的输出路径。
struct ExportJob {
    filename: String,
    source: SourceFile,
    params: AdjustParams,
    output: PathBuf,
}

/// 导出结果（后台 worker → 前台）。
enum ExportOutcome {
    Progress {
        label: String,
    },
    Done {
        filename: String,
        result: Result<String, String>,
    },
    Finished,
}

fn export_summary(done: usize, total: usize, failed: usize) -> String {
    if done < total {
        format!("导出已取消：完成 {done}/{total}（失败 {failed}）")
    } else if failed > 0 {
        format!(
            "导出完成：成功 {} 张，失败 {failed} 张（详见导出面板）",
            done - failed
        )
    } else {
        format!("导出完成：{done} 张")
    }
}

/// 批量导出（§9.10 / §10.6）：把当前目标集按草稿参数导出为当前转码器选定的图片格式。
pub fn start_export(state_entity: Entity<AppState>, cx: &mut App) {
    const TICK_MS: u64 = 250;

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    let (mut draft, transcoder) = {
        let state = state_entity.read(cx);
        (
            state.export.clone().clamped(),
            ExportTranscoder::from_capabilities(&state.plugin_manager.capabilities()),
        )
    };

    let prep = state_entity.update(cx, |state, cx| {
        // 已有在途导出时直接返回 None，绝不碰 state.is_exporting。
        if state.is_exporting {
            return None;
        }
        if draft.ai_denoise && !state.plugin_manager.capabilities().has_image_denoisers {
            draft.ai_denoise = false;
        }
        if draft.ai_upscale
            && !state
                .plugin_manager
                .capabilities()
                .has_point(photo_plugin::ExtensionPointId::EnhanceUpscaler)
        {
            draft.ai_upscale = false;
            state.set_status_message("未启用 AI 超分插件，已按普通导出执行");
        }
        if draft.ai_denoise
            && super::denoise::any_denoiser_plugin_unloading(
                &state.plugin_lifecycle_gate,
                &state.plugin_manager.registry,
            )
        {
            state.set_status_message("降噪插件正在卸载或更新，请稍后再试");
            cx.notify();
            return None;
        }
        if draft.ai_upscale
            && super::denoise::any_upscaler_plugin_unloading(
                &state.plugin_lifecycle_gate,
                &state.plugin_manager.registry,
            )
        {
            state.set_status_message("超分插件正在卸载或更新，请稍后再试");
            cx.notify();
            return None;
        }
        state.export = draft.clone();
        if !draft.is_ready() {
            state.set_status_message("导出失败：未选择目标目录");
            cx.notify();
            return None;
        }
        let dest = PathBuf::from(draft.dest_dir.trim());
        if let Err(e) = std::fs::create_dir_all(&dest) {
            state.set_status_message(format!(
                "导出失败：无法创建目标目录 {}（{e}）",
                dest.display()
            ));
            cx.notify();
            return None;
        }

        let targets =
            crate::model::export::export_targets(&state.selected_indices, &state.display_order);
        if targets.is_empty() {
            state.set_status_message("导出失败：没有可导出的照片");
            cx.notify();
            return None;
        }

        let mut used = std::collections::HashSet::new();
        let template_tokens = state.export_template_tokens();
        let mut jobs: Vec<ExportJob> = Vec::with_capacity(targets.len());
        let mut skipped_non_image = 0usize;
        for (n, idx) in targets.iter().enumerate() {
            let Some(meta) = state.items.get(*idx) else {
                continue;
            };
            if meta.is_non_image() {
                skipped_non_image += 1;
                continue;
            }
            let Some(source) = source_file_of(meta) else {
                continue;
            };
            if source.format.is_other() {
                skipped_non_image += 1;
                continue;
            }
            let ctx = photo_engine::template::NameTemplateContext {
                name: meta.base_name.clone(),
                species: meta.taxon_name.clone(),
                date: meta.date_taken.clone(),
                camera: meta.camera_model.clone(),
                seq: (n + 1) as u32,
            };
            let base = photo_engine::template::render_name_template_with_tokens(
                &draft.template,
                &ctx,
                &template_tokens,
            );
            let output = crate::model::export::unique_output_path(
                &dest,
                &base,
                transcoder.extension(),
                &mut used,
            );
            jobs.push(ExportJob {
                filename: meta.display_name(),
                source,
                params: load_adjustments(state, &meta.primary_path),
                output,
            });
        }

        if jobs.is_empty() {
            state.set_status_message(if skipped_non_image > 0 {
                format!(
                    "所选条目均为视频或录音，暂不支持导出为 {}",
                    transcoder.label()
                )
            } else {
                "导出失败：没有可导出的照片".to_string()
            });
            cx.notify();
            return None;
        }

        state.is_exporting = true;
        state.export_cancel = cancel.clone();
        state.export_done = 0;
        state.export_total = jobs.len() as u32;
        state.export_current.clear();
        state.export_results.clear();
        state.app_config.export_dir = Some(draft.dest_dir.trim().to_string());
        state.save_config();
        cx.notify();
        Some((
            jobs,
            state.image_denoiser.clone(),
            state.image_upscaler.clone(),
            state.plugin_manager.registry.clone(),
            state.app_config.plugins.settings.clone(),
        ))
    });

    let Some((jobs, shared_denoiser, shared_upscaler, registry, plugin_settings)) = prep else {
        return;
    };
    let export_format = transcoder.engine_format();

    let (tx, rx) = std::sync::mpsc::channel::<ExportOutcome>();

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        async_cx
            .background_executor()
            .spawn(async move {
                for job in jobs {
                    if cancel_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let result = if draft.ai_denoise || draft.ai_upscale {
                        let prep_label = match (draft.ai_denoise, draft.ai_upscale) {
                            (true, true) => "解码与 AI 降噪/超分…",
                            (true, false) => "解码与 AI 降噪…",
                            (false, true) => "解码与 AI 超分…",
                            (false, false) => "解码与处理…",
                        };
                        let _ = tx.send(ExportOutcome::Progress {
                            label: format!("{}（{prep_label}）", job.filename),
                        });
                        match (|| -> Result<String, String> {
                            let baked = photo_engine::convert::bake_rgb8_for_denoise(
                                &job.source,
                                &job.params,
                                draft.long_edge,
                                Some(cancel_flag.clone()),
                            )
                            .map_err(|e| match e {
                                photo_engine::convert::ConvertError::Cancelled => {
                                    "CANCELLED".to_string()
                                }
                                other => other.to_string(),
                            })?;
                            if cancel_flag.load(Ordering::Relaxed) {
                                return Err("CANCELLED".to_string());
                            }
                            let mut processed = baked.image;
                            if draft.ai_denoise {
                                let denoised = {
                                    let mut guard = shared_denoiser.lock();
                                    if guard.is_none() {
                                        let loaded =
                                            photo_plugins::load_image_denoiser_from_registry(
                                                &registry,
                                                &plugin_settings,
                                            )
                                            .map_err(|e| e.to_string())?;
                                        *guard = Some(loaded);
                                    }
                                    let denoiser = guard.as_mut().expect("denoiser initialized");
                                    let fname = job.filename.clone();
                                    let tx_prog = tx.clone();
                                    denoiser
                                        .denoise_rgb8(
                                            &processed,
                                            None,
                                            Some(&cancel_flag),
                                            &mut |p| {
                                                let _ = tx_prog.send(ExportOutcome::Progress {
                                                    label: format!(
                                                        "{fname}（降噪 {}/{} 块）",
                                                        p.done_tiles, p.total_tiles
                                                    ),
                                                });
                                            },
                                        )
                                        .map_err(|e| match e {
                                            photo_plugins::DenoiseError::Cancelled => {
                                                "CANCELLED".to_string()
                                            }
                                            other => other.to_string(),
                                        })?
                                };
                                processed = denoised;
                            }
                            if cancel_flag.load(Ordering::Relaxed) {
                                return Err("CANCELLED".to_string());
                            }
                            if draft.ai_upscale {
                                let upscaled: Result<Option<image::RgbImage>, String> = (|| {
                                    let mut guard = shared_upscaler.lock();
                                    if guard.is_none() {
                                        match photo_plugins::load_image_upscaler_from_registry(
                                            &registry,
                                            &plugin_settings,
                                        ) {
                                            Ok(loaded) => *guard = Some(loaded),
                                            Err(e) => {
                                                tracing::warn!("AI 超分插件不可用，跳过超分: {e}");
                                                return Ok(None);
                                            }
                                        }
                                    }
                                    let upscaler = guard.as_mut().expect("upscaler initialized");
                                    let fname = job.filename.clone();
                                    let tx_prog = tx.clone();
                                    upscaler
                                        .upscale_rgb8(
                                            &processed,
                                            None,
                                            Some(&cancel_flag),
                                            &mut |p| {
                                                let _ = tx_prog.send(ExportOutcome::Progress {
                                                    label: format!(
                                                        "{fname}（超分 {}/{} 块）",
                                                        p.done_tiles, p.total_tiles
                                                    ),
                                                });
                                            },
                                        )
                                        .map(Some)
                                        .map_err(|e| match e {
                                            photo_plugins::UpscaleError::Cancelled => {
                                                "CANCELLED".to_string()
                                            }
                                            other => other.to_string(),
                                        })
                                })(
                                );
                                match upscaled {
                                    Ok(Some(img)) => processed = img,
                                    Ok(None) => {}
                                    Err(msg) => return Err(msg),
                                }
                            }
                            if cancel_flag.load(Ordering::Relaxed) {
                                return Err("CANCELLED".to_string());
                            }
                            photo_engine::convert::encode_rgb8_to_file(
                                &processed,
                                draft.quality,
                                &job.output,
                                export_format,
                            )
                            .map(|p| p.to_string_lossy().to_string())
                            .map_err(|e| e.to_string())
                        })() {
                            Err(msg) if msg == "CANCELLED" => break,
                            other => other,
                        }
                    } else {
                        photo_engine::convert::export_with_preset_format(
                            &job.source,
                            &job.params,
                            draft.long_edge,
                            draft.quality,
                            &job.output,
                            export_format,
                        )
                        .map(|p| p.to_string_lossy().to_string())
                        .map_err(|e| e.to_string())
                    };

                    if tx
                        .send(ExportOutcome::Done {
                            filename: job.filename,
                            result,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                let _ = tx.send(ExportOutcome::Finished);
            })
            .detach();

        loop {
            async_cx
                .background_executor()
                .timer(Duration::from_millis(TICK_MS))
                .await;

            let keep_running = async_cx.update(|cx| {
                state_entity.update(cx, |state, cx| {
                    if !Arc::ptr_eq(&state.export_cancel, &cancel) {
                        return false;
                    }

                    let mut applied = 0usize;
                    let mut finished = false;

                    while let Ok(outcome) = rx.try_recv() {
                        match outcome {
                            ExportOutcome::Progress { label } => {
                                state.export_current = label;
                                applied += 1;
                            }
                            ExportOutcome::Done { filename, result } => {
                                state.export_done += 1;
                                state.export_current = filename.clone();
                                state.export_results.push((filename, result));
                                applied += 1;
                            }
                            ExportOutcome::Finished => finished = true,
                        }
                    }

                    if finished || !state.is_exporting {
                        let done = state.export_done as usize;
                        let total = state.export_total as usize;
                        let failed = state
                            .export_results
                            .iter()
                            .filter(|(_, r)| r.is_err())
                            .count();
                        state.is_exporting = false;
                        state.set_status_message(export_summary(done, total, failed));
                        cx.notify();
                        return false;
                    }

                    if applied > 0 {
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

/// 选择导出目标目录（系统目录对话框）→ 回填草稿与输入框。
pub fn pick_export_dest(window: &mut Window, cx: &mut Context<AppState>) {
    super::super::folder_picker::pick_folder_async(window, cx, |entity, window, cx, path| {
        let text = path.to_string_lossy().to_string();
        entity.update(cx, |state, cx| {
            state.export.dest_dir = text.clone();
            if let Some(input) = state.export_dest_input.clone() {
                input.update(cx, |input_state, cx| {
                    input_state.set_value(text.clone(), window, cx);
                });
            }
            cx.notify();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_export_summary_branches() {
        assert_eq!(export_summary(2, 5, 1), "导出已取消：完成 2/5（失败 1）");
        assert_eq!(
            export_summary(5, 5, 2),
            "导出完成：成功 3 张，失败 2 张（详见导出面板）"
        );
        assert_eq!(export_summary(5, 5, 0), "导出完成：5 张");
    }
}
