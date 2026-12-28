//! 通用图片自动标签批量执行桥接（`recognize.image_tagger` 扩展点）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::{App, Entity};
use photo_domain::{BBox, CaptureMeta, ImageFormat, PhotoTag, TagStatus};
use photo_engine::protection::ProtectionIndex;
use photo_recognize::{ImageTaggerEngine, TaggingInput};

use crate::image::source_file_of;
use crate::model::sort::iucn_rank_for_capture;

use super::super::app_state::AppState;
use super::recognize::any_recognition_plugin_unloading;
use super::semantic::rel_path_for_capture;

/// 共享图片标签器引擎句柄（复用 ONNX Session 与原型库，避免每轮重新加载模型）。
pub type SharedImageTagger = Arc<parking_lot::Mutex<Option<ImageTaggerEngine>>>;

const TAGGER_DECODE_MAX_SIDE: u32 = 1280;

enum TaggerEvent {
    Progress {
        done: usize,
        total: usize,
    },
    Finished {
        /// `(rel_path, full_path, tags_by_plugin, db_reloaded_tags)`
        updates: Vec<(
            String,
            PathBuf,
            Vec<(String, Vec<PhotoTag>)>,
            Option<Vec<PhotoTag>>,
        )>,
    },
}

struct TagJob {
    path: PathBuf,
    rel_path: String,
    format: ImageFormat,
    subject_bbox: Option<BBox>,
    is_bird: bool,
    detected_domains: Vec<String>,
    cached_master_bytes: Option<Vec<u8>>,
    embedding: Option<Vec<f32>>,
    embed_space: Option<String>,
    bif_margin: Option<f32>,
}

fn infer_is_bird(meta: &CaptureMeta) -> bool {
    iucn_rank_for_capture(meta).is_some()
        || ProtectionIndex::global().lookup_capture(meta).is_some()
}

/// 对当前筛选目录或指定照片列表运行全部已启用的 `recognize.image_tagger` 插件。
pub fn start_image_tagging(
    state_entity: Entity<AppState>,
    targets_override: Option<Vec<usize>>,
    cx: &mut App,
) {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();

    let Some((jobs, shared_tagger, registry, plugin_settings, folder_db, generation)) =
        state_entity.update(cx, |state, cx| {
            if state.is_tagging || state.is_scanning {
                return None;
            }
            if !state.plugin_manager.capabilities().has_image_taggers {
                state.set_status_message("当前未启用任何图片标签插件，请在「插件管理」启用");
                cx.notify();
                return None;
            }
            if any_recognition_plugin_unloading(
                &state.plugin_lifecycle_gate,
                &state.plugin_manager.registry,
            ) {
                state.set_status_message("图片标签插件正在卸载或更新，请稍后再试");
                cx.notify();
                return None;
            }

            let scope_indices: Vec<usize> = match targets_override {
                Some(v) => v,
                None => {
                    if !state.display_order.is_empty() {
                        state.display_order.clone()
                    } else {
                        (0..state.items.len()).collect()
                    }
                }
            };
            if scope_indices.is_empty() {
                return None;
            }

            let active_space = state.active_embed_space();
            let prototypes = state.semantic_prototypes.clone();
            let image_manager = state.image_manager.clone();
            let current_dir = state.current_dir.as_deref();

            let jobs: Vec<TagJob> = scope_indices
                .into_iter()
                .filter_map(|idx| {
                    let meta = state.items.get(idx)?;
                    if meta.is_empty_source() {
                        return None;
                    }
                    let source = source_file_of(meta)?;
                    if source.format.is_other() {
                        return None;
                    }
                    let rel_path = rel_path_for_capture(current_dir, &meta.primary_path);
                    let is_bird = infer_is_bird(meta);
                    let mut detected_domains = Vec::new();
                    if is_bird {
                        detected_domains.push("Aves".to_string());
                    }
                    let emb_opt = state.photo_embeddings.get(&rel_path);
                    let embedding = emb_opt.map(|e| e.vector.clone());
                    let embed_space = emb_opt
                        .map(|e| e.model.clone())
                        .filter(|s| !s.is_empty())
                        .or_else(|| active_space.clone());
                    let bif_margin = emb_opt.and_then(|e| {
                        e.bif_margin
                            .or_else(|| prototypes.as_deref().and_then(|p| p.bif_margin(&e.vector)))
                    });
                    let cached_master_bytes = image_manager.cached_master_bytes(&source);

                    Some(TagJob {
                        path: source.path,
                        rel_path,
                        format: source.format,
                        subject_bbox: meta.taxon_bbox,
                        is_bird,
                        detected_domains,
                        cached_master_bytes,
                        embedding,
                        embed_space,
                        bif_margin,
                    })
                })
                .collect();

            if jobs.is_empty() {
                state.set_status_message("所选条目暂不支持图片打标");
                cx.notify();
                return None;
            }

            state.is_tagging = true;
            state.tagging_done = 0;
            state.tagging_total = jobs.len() as u32;
            state.tagging_cancel = cancel.clone();
            state.set_status_message(format!("正在生成图片标签 0/{}…", jobs.len()));
            cx.notify();

            Some((
                jobs,
                state.tagger_engine.clone(),
                state.plugin_manager.registry.clone(),
                state.app_config.plugins.settings.clone(),
                state.folder_db.clone(),
                state.scan_generation,
            ))
        })
    else {
        return;
    };

    let (tx, rx) = std::sync::mpsc::channel::<TaggerEvent>();
    std::thread::spawn(move || {
        let total = jobs.len();
        let mut updates: Vec<(
            String,
            PathBuf,
            Vec<(String, Vec<PhotoTag>)>,
            Option<Vec<PhotoTag>>,
        )> = Vec::with_capacity(total);
        let mut per_plugin_batches: HashMap<String, Vec<(String, Vec<PhotoTag>)>> = HashMap::new();

        {
            let mut guard = shared_tagger.lock();
            if guard.is_none() {
                *guard = Some(ImageTaggerEngine::from_registry(
                    &registry,
                    &plugin_settings,
                ));
            }
            if let Some(engine) = guard.as_mut() {
                let needs_image = engine.needs_image();
                for (i, job) in jobs.iter().enumerate() {
                    if cancel_worker.load(Ordering::Relaxed) {
                        break;
                    }
                    let decoded_img = if needs_image {
                        if let Some(bytes) = job.cached_master_bytes.as_deref()
                            && !bytes.is_empty()
                        {
                            photo_engine::thumbnail::decode_bytes_for_recognition(
                                bytes,
                                TAGGER_DECODE_MAX_SIDE,
                            )
                            .or_else(|_| {
                                photo_engine::thumbnail::decode_image_for_recognition(
                                    &job.path,
                                    &job.format,
                                    TAGGER_DECODE_MAX_SIDE,
                                )
                            })
                            .ok()
                        } else {
                            photo_engine::thumbnail::decode_image_for_recognition(
                                &job.path,
                                &job.format,
                                TAGGER_DECODE_MAX_SIDE,
                            )
                            .ok()
                        }
                    } else {
                        None
                    };

                    if needs_image && decoded_img.is_none() {
                        let _ = tx.send(TaggerEvent::Progress { done: i + 1, total });
                        continue;
                    }

                    let tags_by_plugin = engine.tag_image(&TaggingInput {
                        image: decoded_img.as_ref(),
                        subject_bbox: job.subject_bbox,
                        is_bird: job.is_bird,
                        detected_domains: &job.detected_domains,
                        embedding: job.embedding.as_deref(),
                        embed_space: job.embed_space.as_deref(),
                        bif_margin: job.bif_margin,
                    });

                    for (pid, tags) in &tags_by_plugin {
                        per_plugin_batches
                            .entry(pid.clone())
                            .or_default()
                            .push((job.rel_path.clone(), tags.clone()));
                    }
                    updates.push((job.rel_path.clone(), job.path.clone(), tags_by_plugin, None));
                    let _ = tx.send(TaggerEvent::Progress { done: i + 1, total });
                }
            }
        }

        if !cancel_worker.load(Ordering::Relaxed)
            && !per_plugin_batches.is_empty()
            && let Some(db) = folder_db.as_ref()
        {
            for (plugin_id, entries) in &per_plugin_batches {
                let refs: Vec<(&str, &[PhotoTag])> = entries
                    .iter()
                    .map(|(rel, tags)| (rel.as_str(), tags.as_slice()))
                    .collect();
                if let Err(e) = db.upsert_auto_tags_for_plugin(plugin_id, &refs) {
                    tracing::warn!("写入插件 {plugin_id} 自动标签失败: {e}");
                }
            }
            for item in &mut updates {
                if let Ok(reloaded) = db.get_photo_tags(&item.0) {
                    item.3 = Some(reloaded);
                }
            }
        }

        let _ = tx.send(TaggerEvent::Finished { updates });
    });

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        loop {
            async_cx
                .background_executor()
                .timer(Duration::from_millis(80))
                .await;

            let mut latest_progress: Option<(usize, usize)> = None;
            let mut finished = None;
            let mut disconnected = false;

            loop {
                match rx.try_recv() {
                    Ok(TaggerEvent::Progress { done, total }) => {
                        latest_progress = Some((done, total));
                    }
                    Ok(TaggerEvent::Finished { updates }) => {
                        finished = Some(updates);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }

            if let Some((done, total)) = latest_progress {
                let _ = async_cx.update(|cx| {
                    state_entity.update(cx, |state, cx| {
                        if state.scan_generation == generation && state.is_tagging {
                            state.tagging_done = done as u32;
                            state.tagging_total = total as u32;
                            state.set_status_message(format!("正在生成图片标签 {done}/{total}…"));
                            cx.notify();
                        }
                    });
                });
            }

            if let Some(updates) = finished {
                let cancelled = cancel.load(Ordering::Relaxed);
                let _ = async_cx.update(|cx| {
                    state_entity.update(cx, |state, cx| {
                        if state.scan_generation != generation {
                            return;
                        }
                        state.is_tagging = false;
                        if !cancelled && !updates.is_empty() {
                            let mut by_path: HashMap<PathBuf, Vec<PhotoTag>> = HashMap::new();
                            let mut hit_count = 0usize;
                            let photo_count = updates.len();
                            for (_, path, tags_by_plugin, db_tags) in updates {
                                let final_tags = match db_tags {
                                    Some(t) => t,
                                    None => tags_by_plugin
                                        .into_iter()
                                        .flat_map(|(_, tags)| tags)
                                        .collect(),
                                };
                                if final_tags.iter().any(|t| t.is_active()) {
                                    hit_count += 1;
                                }
                                by_path.insert(path, final_tags);
                            }
                            for meta in &mut state.items {
                                if let Some(tags) =
                                    by_path.remove(std::path::Path::new(&meta.primary_path))
                                {
                                    merge_or_apply_tags_in_memory(meta, tags);
                                }
                            }
                            state.recompute_pipeline();
                            state.set_status_message(format!(
                                "图片打标完成：已处理 {photo_count} 张，命中标签 {hit_count} 张"
                            ));
                        } else if cancelled {
                            state.set_status_message("已取消图片打标");
                        } else {
                            state.set_status_message("图片打标完成，无有效结果");
                        }
                        cx.notify();
                    });
                });
                break;
            }

            if disconnected {
                let _ = async_cx.update(|cx| {
                    state_entity.update(cx, |state, cx| {
                        if state.scan_generation == generation {
                            state.is_tagging = false;
                            cx.notify();
                        }
                    });
                });
                break;
            }
        }
    })
    .detach();
}

/// 当从 DB 重载标签时直接全量应用；若仅内存合并，则保留原有 `Confirmed` / `Rejected` 状态。
pub(crate) fn merge_or_apply_tags_in_memory(meta: &mut CaptureMeta, tags: Vec<PhotoTag>) {
    meta.enrich_with_tags(tags);
}

/// 在识别结果回写时按插件合并内存 `meta.auto_tags`（当没有现场查 DB 时的兜底保护）。
pub(crate) fn merge_plugin_tags_into_meta(
    meta: &mut CaptureMeta,
    tags_by_plugin: &[(String, Vec<PhotoTag>)],
) {
    if tags_by_plugin.is_empty() {
        return;
    }
    let mut next: Vec<PhotoTag> = meta
        .auto_tags
        .iter()
        .filter(|t| {
            !tags_by_plugin.iter().any(|(pid, _)| pid == &t.plugin_id)
                || t.status == TagStatus::Confirmed
                || t.status == TagStatus::Rejected
        })
        .cloned()
        .collect();

    for (pid, new_tags) in tags_by_plugin {
        for tag in new_tags {
            if let Some(existing) = next
                .iter_mut()
                .find(|t| t.plugin_id == *pid && t.tag_key == tag.tag_key)
            {
                if existing.status == TagStatus::Confirmed {
                    existing.confidence = tag.confidence;
                    existing.label = tag.label.clone();
                    existing.show_badge = tag.show_badge;
                    existing.updated_at = tag.updated_at.clone();
                }
                // Rejected stays Rejected
            } else {
                next.push(tag.clone());
            }
        }
    }
    meta.enrich_with_tags(next);
}
