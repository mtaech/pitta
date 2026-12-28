//! BioCLIP 语义向量提取、以图搜图（「找相似画面」）与可选文本塔查询桥接。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{App, Entity};
use photo_domain::{BBox, CaptureMeta, ImageFormat, PhotoEmbedding, SourceFile};
use photo_engine::folder_db::FolderDb;
use photo_engine::semantic_search::{DEFAULT_SIMILARITY_THRESHOLD, SemanticPrototypeBank};
use photo_engine::undo::UndoOp;

use crate::image::{ImageManager, source_file_of};

use super::super::app_state::{
    AppState, SharedRecognizer, SharedSemanticBackend, SimilarityTarget, ViewMode,
};

/// 后台语义向量提取的批量落库条数（避免中途取消丢失全部进度）
const EMBED_PERSIST_BATCH_SIZE: usize = 8;

/// 将 `primary_path` 转为相对 `current_dir` 的正斜杠相对路径键（与 `folder_db` 统一口径）。
pub fn rel_path_for_capture(dir: Option<&Path>, primary_path: &str) -> String {
    let p = Path::new(primary_path);
    if let Some(root) = dir
        && let Ok(rel) = p.strip_prefix(root)
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| primary_path.replace('\\', "/"))
}

/// 从已启用插件目录及宿主基础数据目录懒加载概念原型库（`semantic_prototypes.json` + `bif_prototypes.json`），
/// 轻量且纯 JSON 读取，缺文件时安全返回空库。
pub fn load_semantic_prototypes_for_registry(
    registry: &photo_plugin::PluginRegistry,
    data_root: Option<&Path>,
) -> Option<Arc<SemanticPrototypeBank>> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for point in [
        photo_plugin::ExtensionPointId::RecognizeTextSemantic,
        photo_plugin::ExtensionPointId::RecognizeVisualEmbedder,
        photo_plugin::ExtensionPointId::RecognizeTaxonIndex,
    ] {
        for binding in registry.capabilities.bindings_for(point) {
            if let Some(dir) = registry
                .get(&binding.plugin_id)
                .and_then(|p| p.install_dir.as_ref())
                && !dirs.contains(dir)
            {
                dirs.push(dir.clone());
            }
        }
    }
    if let Some(root) = data_root {
        let taxon_dir = root.join("data/taxon");
        if !dirs.contains(&taxon_dir) {
            dirs.push(taxon_dir);
        }
    }
    let dir_refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    let bank = SemanticPrototypeBank::load_from_dirs(&dir_refs);
    if bank.is_empty() {
        None
    } else {
        Some(Arc::new(bank))
    }
}

/// 当存在可选 `models/bioclip25h_text.onnx` 时，后台将自然语言查询编码为 L2 归一化文本向量，
/// 编码完成后写回 `AppState.semantic_text_query_vec` 并重算语义排序。
pub fn schedule_optional_text_encoding(
    state_entity: Entity<AppState>,
    query: String,
    cx: &mut App,
) {
    let trimmed = query.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let Some((backend_slot, gate, registry, seq)) = state_entity.update(cx, |state, _| {
        // 已判定当前安装不含文本 ONNX 时直接短路，零后台开销
        if state.semantic_text_encoder_absent {
            return None;
        }
        if super::recognize::any_recognition_plugin_unloading(
            &state.plugin_lifecycle_gate,
            &state.plugin_manager.registry,
        ) {
            return None;
        }
        state.semantic_query_seq = state.semantic_query_seq.wrapping_add(1);
        Some((
            state.semantic_backend.clone(),
            state.plugin_lifecycle_gate.clone(),
            state.plugin_manager.registry.clone(),
            state.semantic_query_seq,
        ))
    }) else {
        return;
    };

    let builtin_data_dir = super::super::app_state::data_root().map(|r| r.join("data"));

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let encoded: (bool, Option<Arc<SemanticPrototypeBank>>, Option<Vec<f32>>) = async_cx
            .background_executor()
            .spawn(async move {
                if super::recognize::any_recognition_plugin_unloading(&gate, &registry) {
                    return (false, None, None);
                }
                let mut guard = backend_slot.lock();
                if guard.is_none() {
                    *guard = Some(photo_recognize::SemanticTextBackend::from_registry(
                        &registry,
                        builtin_data_dir.as_deref(),
                    ));
                }
                let backend = guard.as_mut().expect("semantic backend initialized");
                let has_text = backend.has_text_encoder();
                let proto = if backend.prototypes().is_empty() {
                    None
                } else {
                    Some(Arc::new(backend.prototypes().clone()))
                };
                let vec = if has_text {
                    backend.encode_query(&trimmed)
                } else {
                    None
                };
                (!has_text, proto, vec)
            })
            .await;

        let (text_absent, proto, vec) = encoded;
        let _ = async_cx.update(|cx| {
            state_entity.update(cx, |state, cx| {
                state.semantic_text_encoder_absent = text_absent;
                if state.semantic_prototypes.is_none() && proto.is_some() {
                    state.semantic_prototypes = proto;
                }
                if state.semantic_query_seq != seq {
                    return;
                }
                if let Some(v) = vec {
                    state.semantic_text_query_vec = Some((query, v));
                    state.recompute_pipeline();
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

/// 激活「找相似画面」模式（基于目标照片的 BioCLIP 视觉向量）。
///
/// - 若目录已有目标图向量且有其他候选向量：立即切换至图库视图并按余弦相似度降序展示；
/// - 若尚未提取语义向量：自动触发一键向量提取，完成后自动进入该参考图的相似检索结果。
pub fn start_find_similar_for_path(
    state_entity: Entity<AppState>,
    target_primary_path: String,
    cx: &mut App,
) {
    let need_extract = state_entity.update(cx, |state, cx| {
        let Some(meta) = state
            .items
            .iter()
            .find(|m| m.primary_path == target_primary_path)
            .cloned()
        else {
            state.set_status_message("未找到目标照片，无法执行相似画面检索");
            cx.notify();
            return None;
        };
        if meta.is_non_image() {
            state.set_status_message("视频与录音暂不支持相似画面检索");
            cx.notify();
            return None;
        }
        let rel = rel_path_for_capture(state.current_dir.as_deref(), &meta.primary_path);
        let has_ref = state.photo_embeddings.contains_key(&rel);
        let other_cached = state
            .photo_embeddings
            .keys()
            .filter(|k| k.as_str() != rel.as_str())
            .count();
        let total_candidates = state
            .items
            .iter()
            .filter(|m| !m.is_empty_source() && m.primary_format != "OTHER")
            .count();

        if has_ref && (other_cached > 0 || total_candidates <= 1) {
            activate_similarity_target_in_state(state, &meta, &rel, cx);
            Some(false)
        } else {
            Some(true)
        }
    });

    if need_extract == Some(true) {
        start_extract_embeddings(state_entity, true, Some(target_primary_path), cx);
    }
}

/// 立即在内存状态中激活以图搜图结果并切换至图库视图（纯状态更新，无 UI 上下文依赖）。
fn activate_similarity_target_only(state: &mut AppState, meta: &CaptureMeta, rel: &str) -> bool {
    let Some(emb) = state.photo_embeddings.get(rel).cloned() else {
        state.set_status_message("参考照片尚无 BioCLIP 语义向量，请先提取语义向量");
        return false;
    };
    let threshold = state
        .similarity_target
        .as_ref()
        .map(|t| t.threshold)
        .unwrap_or(DEFAULT_SIMILARITY_THRESHOLD);
    let display_name = meta.display_name();
    state.similarity_target = Some(SimilarityTarget {
        primary_path: meta.primary_path.clone(),
        rel_path: rel.to_string(),
        display_name: display_name.clone(),
        reference_vector: emb.vector,
        reference_full_frame: emb.full_frame_vector,
        threshold,
    });
    if state.view_mode != ViewMode::Grid || state.active_plugin_center_view.is_some() {
        state.clear_plugin_center_view();
        state.view_mode = ViewMode::Grid;
        state.cancel_all_preview_loads();
    }
    state.recompute_pipeline();
    let matched = state.display_order.len();
    state.set_status_message(format!(
        "相似画面检索（参考 {display_name}）：找到 {matched} 张相似照片（阈值 ≥ {:.0}%）",
        threshold * 100.0
    ));
    true
}

/// 立即在内存状态中激活以图搜图结果并切换至图库视图。
pub fn activate_similarity_target_in_state(
    state: &mut AppState,
    meta: &CaptureMeta,
    rel: &str,
    cx: &mut gpui_kit::Context<AppState>,
) -> bool {
    state.leave_plugin_center_view(cx);
    let ok = activate_similarity_target_only(state, meta, rel);
    cx.notify();
    ok
}

/// 退出相似画面检索并恢复常规筛选/排序。
pub fn exit_similarity_search(state: &mut AppState) {
    if state.similarity_target.take().is_some() {
        state.recompute_pipeline();
        state.set_status_message("已退出相似画面检索");
    }
}

/// 调整当前相似画面检索的余弦相似度阈值并实时重排。
pub fn set_similarity_threshold(state: &mut AppState, threshold: f32) {
    let clamped = threshold.clamp(0.10, 0.99);
    if let Some(target) = state.similarity_target.as_mut() {
        target.threshold = clamped;
        let name = target.display_name.clone();
        state.recompute_pipeline();
        let matched = state.display_order.len();
        state.set_status_message(format!(
            "相似画面检索（参考 {name}）：阈值 ≥ {:.0}%，匹配 {matched} 张",
            clamped * 100.0
        ));
    }
}

struct EmbedJob {
    rel_path: String,
    capture: photo_domain::Capture,
    bbox: Option<BBox>,
}

enum EmbedOutcome {
    Done {
        rel_path: String,
        embedding: PhotoEmbedding,
    },
    Progress {
        done: usize,
        total: usize,
    },
    Fatal(String),
    Finished,
}

fn capture_from_meta(meta: &CaptureMeta) -> photo_domain::Capture {
    let source = source_file_of(meta).unwrap_or_else(|| {
        let path = PathBuf::from(&meta.primary_path);
        let format = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(ImageFormat::from_extension)
            .unwrap_or(ImageFormat::Jpeg);
        SourceFile {
            path,
            format,
            file_size: meta.file_size,
        }
    });
    photo_domain::Capture {
        base_name: meta.base_name.clone(),
        source_files: vec![source],
        primary_index: 0,
    }
}

fn decode_for_embed(
    image_manager: &ImageManager,
    source: &SourceFile,
) -> Option<image::DynamicImage> {
    const EMBED_MAX_SIDE: u32 = 1280;
    if let Some(bytes) = image_manager.cached_master_bytes(source)
        && let Ok(img) =
            photo_engine::thumbnail::decode_bytes_for_recognition(&bytes, EMBED_MAX_SIDE)
    {
        return Some(img);
    }
    photo_engine::thumbnail::decode_image_for_recognition(
        &source.path,
        &source.format,
        EMBED_MAX_SIDE,
    )
    .ok()
}

/// 单轮轮询后台语义向量提取通道的推进结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmbedPollStep {
    /// 任务仍在运行，继续下一轮轮询（bool = 本轮是否有 UI 状态更新需要 notify）。
    Continue(bool),
    /// 任务已终止（完成 / 取消 / 致命错误 / 通道断开 / 世代已切换），退出轮询（bool = 是否需要 notify）。
    Stop(bool),
}

/// 排空一轮后台语义向量提取消息并推进 `AppState` 状态机。
fn poll_embedding_events(
    state: &mut AppState,
    rx: &std::sync::mpsc::Receiver<EmbedOutcome>,
    cancel: &Arc<AtomicBool>,
    generation: u64,
    after_find_similar_for: Option<&str>,
) -> EmbedPollStep {
    if state.scan_generation != generation || !Arc::ptr_eq(&state.embed_extract_cancel, cancel) {
        cancel.store(true, Ordering::Relaxed);
        return EmbedPollStep::Stop(false);
    }

    let mut changed = false;
    let mut finished = false;
    let mut disconnected = false;
    let mut fatal: Option<String> = None;

    loop {
        match rx.try_recv() {
            Ok(EmbedOutcome::Done {
                rel_path,
                embedding,
            }) => {
                state.photo_embeddings.insert(rel_path, embedding);
                state.recognizer_last_used = Instant::now();
                changed = true;
            }
            Ok(EmbedOutcome::Progress { done, total }) => {
                state.embed_extract_done = done as u32;
                state.embed_extract_total = total as u32;
                state.recognizer_last_used = Instant::now();
                state.set_status_message(format!("正在提取语义向量 {done}/{total}…"));
                changed = true;
            }
            Ok(EmbedOutcome::Fatal(msg)) => {
                fatal = Some(msg);
            }
            Ok(EmbedOutcome::Finished) => {
                finished = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                disconnected = true;
                break;
            }
        }
    }

    if let Some(msg) = fatal {
        state.is_extracting_embeddings = false;
        state.recompute_pipeline();
        state.set_status_message(msg);
        return EmbedPollStep::Stop(true);
    }

    if disconnected && !finished {
        let (done, total) = (state.embed_extract_done, state.embed_extract_total);
        let cancelled = cancel.load(Ordering::Relaxed);
        state.is_extracting_embeddings = false;
        state.recompute_pipeline();
        state.set_status_message(if cancelled {
            format!("已取消语义向量提取：已完成 {done}/{total}")
        } else {
            format!("语义向量提取意外中断（已完成 {done}/{total}）")
        });
        return EmbedPollStep::Stop(true);
    }

    if finished || !state.is_extracting_embeddings {
        let (done, total) = (state.embed_extract_done, state.embed_extract_total);
        let cancelled = cancel.load(Ordering::Relaxed);
        state.is_extracting_embeddings = false;
        state.recognizer_last_used = Instant::now();

        if !cancelled
            && let Some(target_path) = after_find_similar_for
            && let Some(meta) = state
                .items
                .iter()
                .find(|m| m.primary_path == target_path)
                .cloned()
        {
            let rel = rel_path_for_capture(state.current_dir.as_deref(), &meta.primary_path);
            activate_similarity_target_only(state, &meta, &rel);
            return EmbedPollStep::Stop(true);
        }

        state.recompute_pipeline();
        state.set_status_message(if cancelled {
            format!("已取消语义向量提取：已完成 {done}/{total}")
        } else {
            format!(
                "语义向量提取完成：当前目录已缓存 {} 张照片",
                state.photo_embeddings.len()
            )
        });
        return EmbedPollStep::Stop(true);
    }

    EmbedPollStep::Continue(changed)
}

/// 当复用的常驻识别器在提取中途被释放时，按需回退加载独立轻量视觉编码器；
/// 若加载失败则返回致命错误，避免静默丢弃剩余照片并误报完成。
fn recover_standalone_encoder<E, F>(
    standalone_encoder: &mut Option<E>,
    load_standalone: F,
) -> Result<&mut E, String>
where
    F: FnOnce() -> Result<E, String>,
{
    match load_standalone() {
        Ok(enc) => Ok(standalone_encoder.insert(enc)),
        Err(e) => Err(format!(
            "语义向量提取中断（识别器已释放，且无法加载视觉编码器）：{e}"
        )),
    }
}

/// 一键为当前目录缺失语义向量的照片批量提取 BioCLIP 2.5 视觉向量，并持久化到 `.pt/data.db`。
///
/// - 优先复用常驻 `Recognizer` 内的视觉塔（零额外模型内存）；
/// - 未装配识别器时加载轻量 `BioClipVisualEncoder`（仅视觉塔 ONNX，无需 YOLO 与 9.3 万类矩阵）；
/// - 可移动只读存储卡仅写内存不写盘；
/// - 若传入 `after_find_similar_for`，提取完成后自动激活该参考图的相似画面检索。
pub fn start_extract_embeddings(
    state_entity: Entity<AppState>,
    only_missing: bool,
    after_find_similar_for: Option<String>,
    cx: &mut App,
) {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();

    let Some((
        jobs,
        shared_recognizer,
        gate,
        registry,
        image_manager,
        folder_db,
        is_removable,
        generation,
    )) = state_entity.update(cx, |state, cx| {
        if state.is_extracting_embeddings || state.is_scanning {
            return None;
        }
        if super::recognize::any_recognition_plugin_unloading(
            &state.plugin_lifecycle_gate,
            &state.plugin_manager.registry,
        ) {
            state.set_status_message("识别插件正在卸载或更新，请稍后再试");
            cx.notify();
            return None;
        }
        let dir = state.current_dir.as_deref();
        let is_removable = state.scan_removable_device.is_some()
            || dir.is_some_and(|d| {
                state
                    .removable_drives
                    .iter()
                    .any(|drv| d.starts_with(&drv.path))
            });

        let mut jobs: Vec<EmbedJob> = Vec::new();
        for meta in &state.items {
            if meta.is_empty_source() || meta.is_non_image() || meta.primary_format == "OTHER" {
                continue;
            }
            let rel = rel_path_for_capture(dir, &meta.primary_path);
            if only_missing && state.photo_embeddings.contains_key(&rel) {
                continue;
            }
            jobs.push(EmbedJob {
                rel_path: rel,
                capture: capture_from_meta(meta),
                bbox: meta.taxon_bbox,
            });
        }

        if jobs.is_empty() {
            if let Some(ref target_path) = after_find_similar_for
                && let Some(meta) = state
                    .items
                    .iter()
                    .find(|m| &m.primary_path == target_path)
                    .cloned()
            {
                let rel = rel_path_for_capture(dir, &meta.primary_path);
                activate_similarity_target_in_state(state, &meta, &rel, cx);
            } else {
                state.set_status_message("当前目录所有照片均已缓存语义向量");
                cx.notify();
            }
            return None;
        }

        let has_embedder_binding = !state
            .plugin_manager
            .capabilities()
            .bindings_for(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder)
            .is_empty();
        if !has_embedder_binding {
            state.set_status_message(
                "提取语义向量需要安装并启用「BioCLIP 2.5 视觉特征编码器」外部插件",
            );
            state.open_plugins_for_bioclip(cx);
            return None;
        }

        state.is_extracting_embeddings = true;
        state.recognizer_last_used = Instant::now();
        state.embed_extract_done = 0;
        state.embed_extract_total = jobs.len() as u32;
        state.embed_extract_cancel = cancel.clone();
        state.set_status_message(format!("正在提取语义向量 0/{}…", jobs.len()));
        cx.notify();

        Some((
            jobs,
            state.recognizer.clone(),
            state.plugin_lifecycle_gate.clone(),
            state.plugin_manager.registry.clone(),
            state.image_manager.clone(),
            state.folder_db.clone(),
            is_removable,
            state.scan_generation,
        ))
    })
    else {
        return;
    };

    let builtin_data_dir = super::super::app_state::data_root().map(|r| r.join("data"));

    let (tx, rx) = std::sync::mpsc::channel::<EmbedOutcome>();

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        async_cx
            .background_executor()
            .spawn(async move {
                run_embedding_worker(
                    jobs,
                    shared_recognizer,
                    gate,
                    registry,
                    image_manager,
                    folder_db,
                    is_removable,
                    builtin_data_dir,
                    cancel_worker,
                    tx,
                );
            })
            .detach();

        loop {
            async_cx
                .background_executor()
                .timer(Duration::from_millis(80))
                .await;

            let keep_running = async_cx.update(|cx| {
                state_entity.update(cx, |state, cx| {
                    match poll_embedding_events(
                        state,
                        &rx,
                        &cancel,
                        generation,
                        after_find_similar_for.as_deref(),
                    ) {
                        EmbedPollStep::Continue(changed) => {
                            if changed {
                                cx.notify();
                            }
                            true
                        }
                        EmbedPollStep::Stop(notify) => {
                            if notify {
                                cx.notify();
                            }
                            false
                        }
                    }
                })
            });

            if !keep_running {
                break;
            }
        }
    })
    .detach();
}

#[allow(clippy::too_many_arguments)]
fn run_embedding_worker(
    jobs: Vec<EmbedJob>,
    shared_recognizer: SharedRecognizer,
    gate: crate::state::engine_ops::plugins::PluginLifecycleGate,
    registry: photo_plugin::PluginRegistry,
    image_manager: ImageManager,
    folder_db: Option<FolderDb>,
    is_removable: bool,
    builtin_data_dir: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    tx: std::sync::mpsc::Sender<EmbedOutcome>,
) {
    if super::recognize::any_recognition_plugin_unloading(&gate, &registry) {
        let _ = tx.send(EmbedOutcome::Fatal(
            "识别插件正在卸载或更新，请稍后再试".to_string(),
        ));
        let _ = tx.send(EmbedOutcome::Finished);
        return;
    }
    let total = jobs.len();
    // 若常驻识别器已装配，直接复用其视觉塔；否则按需加载轻量级独立视觉编码器
    let reuse_recognizer = shared_recognizer
        .lock()
        .as_ref()
        .is_some_and(|r| r.has_general_classifier());
    let mut standalone_encoder = if reuse_recognizer {
        None
    } else {
        match photo_recognize::BioClipVisualEncoder::from_registry(
            &registry,
            builtin_data_dir.as_deref(),
        ) {
            Ok(enc) => Some(enc),
            Err(e) => {
                let _ = tx.send(EmbedOutcome::Fatal(format!("提取语义向量失败：{e}")));
                let _ = tx.send(EmbedOutcome::Finished);
                return;
            }
        }
    };

    let mut pending_persist: Vec<(String, PhotoEmbedding)> =
        Vec::with_capacity(EMBED_PERSIST_BATCH_SIZE);

    let flush_batch = |batch: &mut Vec<(String, PhotoEmbedding)>| {
        if batch.is_empty() || is_removable {
            batch.clear();
            return;
        }
        if let Some(db) = folder_db.as_ref() {
            let refs: Vec<(&str, &PhotoEmbedding)> =
                batch.iter().map(|(r, e)| (r.as_str(), e)).collect();
            if let Err(e) = db.upsert_embeddings_batch(&refs) {
                tracing::warn!("批量写入语义向量失败（{} 条）: {e}", refs.len());
            }
        }
        batch.clear();
    };

    for (idx, job) in jobs.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let decoded = job
            .capture
            .source_files
            .get(job.capture.primary_index)
            .and_then(|src| decode_for_embed(&image_manager, src));
        let input = match decoded {
            Some(image) => photo_recognize::RecognizeInput::Decoded {
                base_name: &job.capture.base_name,
                image,
            },
            None => photo_recognize::RecognizeInput::Capture(&job.capture),
        };

        let emb_res = if standalone_encoder.is_some() {
            standalone_encoder
                .as_mut()
                .expect("standalone encoder checked Some")
                .embed_input(input, job.bbox)
                .map(Some)
        } else {
            let mut guard = shared_recognizer.lock();
            if let Some(rec) = guard.as_mut() {
                rec.extract_embedding(input, job.bbox)
            } else {
                drop(guard);
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                match recover_standalone_encoder(&mut standalone_encoder, || {
                    photo_recognize::BioClipVisualEncoder::from_registry(
                        &registry,
                        builtin_data_dir.as_deref(),
                    )
                    .map_err(|e| e.to_string())
                }) {
                    Ok(enc) => enc.embed_input(input, job.bbox).map(Some),
                    Err(msg) => {
                        flush_batch(&mut pending_persist);
                        let _ = tx.send(EmbedOutcome::Fatal(msg));
                        let _ = tx.send(EmbedOutcome::Finished);
                        return;
                    }
                }
            }
        };

        match emb_res {
            Ok(Some(emb)) => {
                pending_persist.push((job.rel_path.clone(), emb.clone()));
                let _ = tx.send(EmbedOutcome::Done {
                    rel_path: job.rel_path,
                    embedding: emb,
                });
                if pending_persist.len() >= EMBED_PERSIST_BATCH_SIZE {
                    flush_batch(&mut pending_persist);
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("提取语义向量失败 {}: {e}", job.rel_path);
            }
        }
        let _ = tx.send(EmbedOutcome::Progress {
            done: idx + 1,
            total,
        });
    }

    flush_batch(&mut pending_persist);
    let _ = tx.send(EmbedOutcome::Finished);
}

/// 批量文件操作（重命名 / 移动 / 复制 / 删除）后同步 `folder_db.photo_embeddings`，
/// 确保已缓存的 BioCLIP 向量随文件移动/改名保留，不因重扫 GC 白白丢失。
pub fn sync_embeddings_after_undo_ops(
    folder_db: Option<&FolderDb>,
    current_dir: Option<&Path>,
    undo_ops: &[UndoOp],
) {
    let (Some(db), Some(root)) = (folder_db, current_dir) else {
        return;
    };
    let mut copies_by_dest: HashMap<PathBuf, Vec<(String, String)>> = HashMap::new();
    let mut moves_by_dest: HashMap<PathBuf, Vec<(String, String)>> = HashMap::new();
    let mut deletes: Vec<String> = Vec::new();

    for op in undo_ops {
        match op {
            UndoOp::Rename { from, to } => {
                let old_rel = rel_path_for_capture(Some(root), &from.to_string_lossy());
                let new_rel = rel_path_for_capture(Some(root), &to.to_string_lossy());
                if old_rel != new_rel {
                    let _ = db.rename_embedding(&old_rel, &new_rel);
                    let _ = photo_engine::ops::sync_rename_photo_tags(db, &old_rel, &new_rel);
                }
            }
            UndoOp::Copy { from, to } => {
                if let (Some(dst_dir), Some(dst_name)) = (to.parent(), to.file_name()) {
                    let src_rel = rel_path_for_capture(Some(root), &from.to_string_lossy());
                    copies_by_dest
                        .entry(dst_dir.to_path_buf())
                        .or_default()
                        .push((src_rel, dst_name.to_string_lossy().to_string()));
                }
            }
            UndoOp::Move { from, to } => {
                if let (Some(dst_dir), Some(dst_name)) = (to.parent(), to.file_name()) {
                    let src_rel = rel_path_for_capture(Some(root), &from.to_string_lossy());
                    moves_by_dest
                        .entry(dst_dir.to_path_buf())
                        .or_default()
                        .push((src_rel, dst_name.to_string_lossy().to_string()));
                }
            }
            UndoOp::Trash { original, .. } => {
                deletes.push(rel_path_for_capture(
                    Some(root),
                    &original.to_string_lossy(),
                ));
            }
            _ => {}
        }
    }

    for (dst_dir, entries) in copies_by_dest {
        if let Ok(mut dst_db) = FolderDb::open_in_dir(&dst_dir) {
            let _ = photo_engine::ops::sync_copy_embeddings(db, &mut dst_db, &entries);
            let _ = photo_engine::ops::sync_copy_photo_tags(db, &mut dst_db, &entries);
        }
    }
    for (dst_dir, entries) in moves_by_dest {
        if let Ok(mut dst_db) = FolderDb::open_in_dir(&dst_dir) {
            let _ = photo_engine::ops::sync_move_embeddings(db, &mut dst_db, &entries);
            let _ = photo_engine::ops::sync_move_photo_tags(db, &mut dst_db, &entries);
        }
    }
    if !deletes.is_empty() {
        let _ = photo_engine::ops::sync_delete_embeddings(db, &deletes);
        let _ = photo_engine::ops::sync_delete_photo_tags(db, &deletes);
    }
}

/// 辅助类型：确保 `SharedSemanticBackend` 在编译期可跨线程传递。
#[allow(dead_code)]
fn _assert_semantic_backend_send() {
    fn assert_send<T: Send + Sync>() {}
    assert_send::<SharedSemanticBackend>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{Capture, SubjectSummary};
    use photo_engine::semantic_search::SemanticChip;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("ftpt-sem-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).expect("建测试目录");
            Self(p)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_meta(dir: &Path, name: &str, idx: usize) -> CaptureMeta {
        let path = dir.join(format!("{name}.jpg"));
        CaptureMeta::from_capture(
            &Capture {
                base_name: name.into(),
                source_files: vec![SourceFile {
                    path,
                    format: ImageFormat::Jpeg,
                    file_size: Some(2_000_000),
                }],
                primary_index: 0,
            },
            idx,
        )
    }

    fn make_emb(vec: Vec<f32>, bif_margin: Option<f32>) -> PhotoEmbedding {
        PhotoEmbedding::new_bioclip(vec, None, None, bif_margin, "2026-12-15T00:00:00Z".into())
    }

    #[test]
    fn test_app_state_semantic_query_chips_and_visual_similarity_pipeline() {
        let dir = TestDir::new("pipeline");
        let mut m0 = sample_meta(dir.path(), "egret_bif", 0);
        m0.taxon_name = Some("白鹭".into());
        m0.is_in_flight = Some(true);
        m0.quality_score = Some(89.0);

        let mut m1 = sample_meta(dir.path(), "egret_sim", 1);
        m1.taxon_name = Some("白鹭".into());
        m1.is_in_flight = Some(false);
        m1.quality_score = Some(76.0);

        let mut m2 = sample_meta(dir.path(), "sparrow_flock", 2);
        m2.taxon_name = Some("树麻雀".into());
        m2.subjects = vec![
            SubjectSummary {
                index: 0,
                display_name: "树麻雀".into(),
                ..Default::default()
            },
            SubjectSummary {
                index: 1,
                display_name: "树麻雀".into(),
                ..Default::default()
            },
        ];

        let mut state = AppState::new();
        state.current_dir = Some(dir.path().to_path_buf());
        state.items = vec![m0.clone(), m1.clone(), m2.clone()];
        state.photo_embeddings.insert(
            "egret_bif.jpg".into(),
            make_emb(vec![1.0, 0.0, 0.0, 0.0], Some(0.15)),
        );
        state.photo_embeddings.insert(
            "egret_sim.jpg".into(),
            make_emb(vec![0.92, 0.39, 0.0, 0.0], Some(-0.10)),
        );
        state.photo_embeddings.insert(
            "sparrow_flock.jpg".into(),
            make_emb(vec![0.0, 0.0, 1.0, 0.0], None),
        );

        // 1. 语义查询 "in flight" 过滤并产生匹配徽标
        state.criteria.search_query = "in flight".into();
        state.recompute_pipeline();
        assert_eq!(state.display_order, vec![0]);
        assert!(state.semantic_matches.contains_key(&m0.primary_path));

        // 2. 行为快捷芯片：群鸟
        state.criteria.search_query.clear();
        state.toggle_semantic_chip(SemanticChip::Flock);
        assert_eq!(state.display_order, vec![2]);
        assert!(state.has_active_semantic_or_filter());
        state.toggle_semantic_chip(SemanticChip::Flock);
        assert_eq!(state.display_order, vec![0, 1, 2]);

        // 3. 视觉相似检索 + 阈值切换 + Esc 退出
        state.similarity_target = Some(SimilarityTarget {
            primary_path: m0.primary_path.clone(),
            rel_path: "egret_bif.jpg".into(),
            display_name: m0.display_name(),
            reference_vector: state.photo_embeddings["egret_bif.jpg"].vector.clone(),
            reference_full_frame: None,
            threshold: 0.70,
        });
        state.recompute_pipeline();
        assert_eq!(state.display_order, vec![1]);
        let badge = state
            .semantic_matches
            .get(&m1.primary_path)
            .and_then(|m| m.primary_badge())
            .expect("相似匹配应有百分比徽标");
        assert!(badge.starts_with("相似 "));

        // 提高阈值至 0.96 -> 过滤掉 ~92% 的 m1
        set_similarity_threshold(&mut state, 0.96);
        assert!(state.display_order.is_empty());

        // 降回 0.80 召回 m1，再按 Esc 退出相似检索恢复全部 3 张
        set_similarity_threshold(&mut state, 0.80);
        assert_eq!(state.display_order, vec![1]);
        assert!(state.handle_escape());
        assert!(state.similarity_target.is_none());
        assert_eq!(state.display_order, vec![0, 1, 2]);
        assert_eq!(state.cached_embedding_stats(), (3, 3));
    }

    #[test]
    fn test_sync_embeddings_after_undo_ops_handles_rename_copy_move_delete() {
        let src_dir = TestDir::new("undo-src");
        let dst_dir = TestDir::new("undo-dst");
        let db = FolderDb::open_in_dir(src_dir.path()).unwrap();
        let emb = make_emb(vec![0.6, 0.8, 0.0, 0.0], None);
        db.upsert_embedding("a.jpg", &emb).unwrap();
        db.upsert_embedding("b.jpg", &emb).unwrap();
        db.upsert_embedding("c.jpg", &emb).unwrap();

        let ops = vec![
            UndoOp::Rename {
                from: src_dir.path().join("a.jpg"),
                to: src_dir.path().join("a_renamed.jpg"),
            },
            UndoOp::Copy {
                from: src_dir.path().join("b.jpg"),
                to: dst_dir.path().join("b_copy.jpg"),
            },
            UndoOp::Move {
                from: src_dir.path().join("c.jpg"),
                to: dst_dir.path().join("c_moved.jpg"),
            },
        ];
        sync_embeddings_after_undo_ops(Some(&db), Some(src_dir.path()), &ops);

        assert!(db.get_embedding("a.jpg").unwrap().is_none());
        assert!(db.get_embedding("a_renamed.jpg").unwrap().is_some());
        assert!(db.get_embedding("b.jpg").unwrap().is_some());
        assert!(db.get_embedding("c.jpg").unwrap().is_none());

        let dst_db = FolderDb::open_in_dir(dst_dir.path()).unwrap();
        assert!(dst_db.get_embedding("b_copy.jpg").unwrap().is_some());
        assert!(dst_db.get_embedding("c_moved.jpg").unwrap().is_some());
    }

    #[test]
    fn test_scan_reset_and_app_state_drop_cancel_embedding_extraction() {
        let mut state = AppState::new();
        let old_cancel = Arc::new(AtomicBool::new(false));
        state.scan_generation = 7;
        state.is_extracting_embeddings = true;
        state.embed_extract_done = 3;
        state.embed_extract_total = 10;
        state.embed_extract_cancel = old_cancel.clone();

        // 模拟切目录 / 重扫时 start_scan 取消并重置在途提取任务
        state.scan_generation = state.scan_generation.wrapping_add(1);
        state.cancel_and_reset_embedding_extraction();

        assert!(old_cancel.load(Ordering::Relaxed));
        assert!(!state.is_extracting_embeddings);
        assert_eq!(state.embed_extract_done, 0);
        assert_eq!(state.embed_extract_total, 0);

        // 旧世代的轮询器收到世代变更时应立即退出，不得干扰后续新任务
        let (_tx, rx) = std::sync::mpsc::channel::<EmbedOutcome>();
        let new_cancel = Arc::new(AtomicBool::new(false));
        state.is_extracting_embeddings = true;
        state.embed_extract_cancel = new_cancel.clone();
        let step = poll_embedding_events(&mut state, &rx, &old_cancel, 7, None);
        assert_eq!(step, EmbedPollStep::Stop(false));
        assert!(state.is_extracting_embeddings);
        assert!(!new_cancel.load(Ordering::Relaxed));

        // AppState Drop 时必须取消仍在途的提取令牌，防止后台线程泄漏
        drop(state);
        assert!(new_cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn test_poll_embedding_events_handles_disconnect_and_fatal_without_looping() {
        // 1. Worker 异常退出（未发 Finished 即 drop sender）-> 停止轮询并清除 extracting 标志
        let mut state = AppState::new();
        let cancel = Arc::new(AtomicBool::new(false));
        state.scan_generation = 2;
        state.is_extracting_embeddings = true;
        state.embed_extract_total = 5;
        state.embed_extract_cancel = cancel.clone();

        let (tx, rx) = std::sync::mpsc::channel::<EmbedOutcome>();
        tx.send(EmbedOutcome::Done {
            rel_path: "a.jpg".into(),
            embedding: make_emb(vec![1.0, 0.0, 0.0, 0.0], None),
        })
        .unwrap();
        tx.send(EmbedOutcome::Progress { done: 1, total: 5 })
            .unwrap();
        drop(tx); // 模拟 worker panic / 提前退出

        let step = poll_embedding_events(&mut state, &rx, &cancel, 2, None);
        assert_eq!(step, EmbedPollStep::Stop(true));
        assert!(!state.is_extracting_embeddings);
        assert!(state.photo_embeddings.contains_key("a.jpg"));
        let msg = state
            .status_message
            .as_ref()
            .map(|(m, _)| m.as_str())
            .unwrap_or("");
        assert!(msg.contains("意外中断"), "got status: {msg}");

        // 2. Fatal + Finished 同时入队时优先报告 Fatal 而非误报完成
        let cancel2 = Arc::new(AtomicBool::new(false));
        state.is_extracting_embeddings = true;
        state.embed_extract_cancel = cancel2.clone();
        let (tx2, rx2) = std::sync::mpsc::channel::<EmbedOutcome>();
        tx2.send(EmbedOutcome::Fatal("识别器已释放".into()))
            .unwrap();
        tx2.send(EmbedOutcome::Finished).unwrap();
        drop(tx2);

        let step2 = poll_embedding_events(&mut state, &rx2, &cancel2, 2, None);
        assert_eq!(step2, EmbedPollStep::Stop(true));
        assert!(!state.is_extracting_embeddings);
        let msg2 = state
            .status_message
            .as_ref()
            .map(|(m, _)| m.as_str())
            .unwrap_or("");
        assert_eq!(msg2, "识别器已释放");
    }

    #[test]
    fn test_recognizer_idle_busy_and_mid_run_release_fallback() {
        let mut state = AppState::new();
        assert!(!super::super::recognize::is_recognizer_busy(&state, false));
        state.is_extracting_embeddings = true;
        let busy = super::super::recognize::is_recognizer_busy(&state, false);
        assert!(busy);
        // 提取进行中即使空闲时长超过阈值，空闲监视器也不得卸载常驻识别器
        assert!(!crate::model::recognizer::should_unload_recognizer(
            15,
            true,
            busy,
            Duration::from_secs(30 * 60),
        ));

        // 识别器被手动释放后，回退加载成功时接管编码器
        let mut standalone: Option<String> = None;
        let enc = recover_standalone_encoder(&mut standalone, || Ok("visual-encoder".to_string()))
            .expect("回退加载应成功");
        assert_eq!(enc.as_str(), "visual-encoder");
        assert_eq!(standalone.as_deref(), Some("visual-encoder"));

        // 回退加载失败时返回明确致命错误（绝不静默跳过并误报完成）
        let mut standalone_fail: Option<String> = None;
        let err = recover_standalone_encoder(&mut standalone_fail, || {
            Err("缺少 bioclip25h_visual_int8.onnx".to_string())
        })
        .unwrap_err();
        assert!(err.contains("识别器已释放"), "got err: {err}");
        assert!(
            err.contains("bioclip25h_visual_int8.onnx"),
            "got err: {err}"
        );

        // 端到端验证 run_embedding_worker 在无常驻识别器且模型缺失时发出 Fatal（不误报完成）
        let dir = TestDir::new("missing-model");
        let meta = sample_meta(dir.path(), "sample", 0);
        let job = EmbedJob {
            rel_path: "sample.jpg".into(),
            capture: capture_from_meta(&meta),
            bbox: None,
        };
        let (tx, rx) = std::sync::mpsc::channel::<EmbedOutcome>();
        let cancel = Arc::new(AtomicBool::new(false));
        run_embedding_worker(
            vec![job],
            Arc::new(parking_lot::Mutex::new(None)),
            crate::state::engine_ops::plugins::PluginLifecycleGate::default(),
            photo_plugin::PluginRegistry::default(),
            ImageManager::new(None),
            None,
            true,
            None,
            cancel.clone(),
            tx,
        );
        state.scan_generation = 9;
        state.is_extracting_embeddings = true;
        state.embed_extract_cancel = cancel.clone();
        let step = poll_embedding_events(&mut state, &rx, &cancel, 9, None);
        assert_eq!(step, EmbedPollStep::Stop(true));
        assert!(!state.is_extracting_embeddings);
        let msg = state
            .status_message
            .as_ref()
            .map(|(m, _)| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("失败"),
            "expected fatal failure status, got: {msg}"
        );
    }

    #[test]
    fn test_stats_jump_clears_semantic_chips_and_similarity_mode() {
        let dir = TestDir::new("stats-jump");
        let mut m0 = sample_meta(dir.path(), "egret_flight", 0);
        m0.taxon_name = Some("白鹭".into());
        m0.is_in_flight = Some(true);

        let mut m1 = sample_meta(dir.path(), "egret_perched", 1);
        m1.taxon_name = Some("白鹭".into());
        m1.is_in_flight = Some(false);

        let mut state = AppState::new();
        state.current_dir = Some(dir.path().to_path_buf());
        state.items = vec![m0.clone(), m1.clone()];
        state.photo_embeddings.insert(
            "egret_flight.jpg".into(),
            make_emb(vec![1.0, 0.0, 0.0, 0.0], Some(0.18)),
        );
        state.photo_embeddings.insert(
            "egret_perched.jpg".into(),
            make_emb(vec![0.0, 1.0, 0.0, 0.0], Some(-0.12)),
        );

        // 1. 激活「飞版」行为芯片隐藏停栖照片 m1；从统计页跳转 m1 时必须清除语义芯片使其可见
        state.toggle_semantic_chip(SemanticChip::InFlight);
        assert_eq!(state.display_order, vec![0]);
        assert!(!state.ensure_item_visible_for_jump(0)); // 已可见项不清除筛选
        assert_eq!(state.semantic_chips, vec![SemanticChip::InFlight]);

        assert!(state.ensure_item_visible_for_jump(1));
        assert!(state.semantic_chips.is_empty());
        assert!(state.display_order.contains(&1));

        // 2. 激活「找相似画面」（默认排除参考图本身且阈值过滤掉正交照片 m1）；跳转 m0 或 m1 均须退出相似模式
        state.similarity_target = Some(SimilarityTarget {
            primary_path: m0.primary_path.clone(),
            rel_path: "egret_flight.jpg".into(),
            display_name: m0.display_name(),
            reference_vector: vec![1.0, 0.0, 0.0, 0.0],
            reference_full_frame: None,
            threshold: 0.70,
        });
        state.recompute_pipeline();
        assert!(state.display_order.is_empty());

        assert!(state.ensure_item_visible_for_jump(0));
        assert!(state.similarity_target.is_none());
        assert!(state.semantic_matches.is_empty());
        assert_eq!(state.display_order, vec![0, 1]);
    }
}
