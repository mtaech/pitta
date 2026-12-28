//! 后端与引擎同步调用封装（按垂直领域拆分为子模块，在后台任务中执行并回传 GPUI 实体）。

use gpui_kit::{App, Entity};

use super::app_state::AppState;

mod batch;
mod clipboard;
mod copy;
pub mod denoise;
mod export;
mod import;
pub mod plugins;
mod preview;
mod quick_identify;
pub(crate) mod recognize;
mod scan;
mod semantic;
mod tagger;

pub use batch::{
    apply_context_menu_action, delete_paths, delete_selected_to_trash, pick_batch_target_dir,
    set_color_label, set_flag, set_flag_for_paths, set_rating, start_batch_op, start_batch_rename,
};
pub use clipboard::{copy_image_to_clipboard, copy_text_to_system_clipboard};
pub use copy::{
    CopyPreviewCounts, cancel_copy, copy_dest_error, copy_outcome_counts, copy_preview_counts,
    copy_preview_state_fingerprint, copy_results_from_report, copy_source_paths,
    copy_source_paths_from, copy_summary, open_removable_source, refresh_copy_preview,
    refresh_removable_drives, schedule_copy_preview_refresh, set_copy_dest, set_copy_pair_raw,
    set_copy_scope, start_copy,
};
pub use denoise::{
    DenoisedPreview, SharedImageDenoiser, cancel_denoise_current, clear_denoised_preview,
    save_denoised_current, start_denoise_current,
};
pub use export::{pick_export_dest, start_export};
pub(crate) use import::start_import_scan_worker;
pub use import::{
    browse_import, handle_external_drop, load_import_preview, open_import, open_import_from,
    pick_import_folder, refresh_import_devices, refresh_import_plan, run_import, scan_import,
};
pub use preview::{
    apply_adjustments_batch, apply_crop_batch, apply_tone_batch, hydrate_cropped_thumbs,
    load_adjustments, load_media_preview_image, load_preview_base_image, load_preview_full,
    load_preview_image, load_preview_image_with_options, load_preview_image_with_params,
    persist_adjustments, play_media_externally, refresh_cropped_thumb, render_adjust_full,
    render_adjust_preview, render_crop_canvas,
};
pub(crate) use quick_identify::{QuickIdentifyRequest, run_quick_identify_blocking};
pub use recognize::{
    open_stats_photo, release_recognizer, start_recognition, start_recognition_targets,
    start_recognition_targets_with_policy, start_recognizer_idle_watch, start_region_recognition,
};
pub use scan::{
    list_subdirectories, rewrite_folder_index_dates, start_background_enrich,
    start_media_enrich_pipeline, start_scan, start_thumb_pipeline,
};
pub use semantic::{
    activate_similarity_target_in_state, exit_similarity_search,
    load_semantic_prototypes_for_registry, rel_path_for_capture, schedule_optional_text_encoding,
    set_similarity_threshold, start_extract_embeddings, start_find_similar_for_path,
    sync_embeddings_after_undo_ops,
};
pub use tagger::{SharedImageTagger, start_image_tagging};

/// 在监听器里安全触发一个「会同步 update AppState」的入口（扫描 / 识别 / 删除 …）。
///
/// GPUI 的 `Context::listener` 运行时 AppState 已被租借，此时再 `entity.update` 会 panic
/// （cannot update ... while it is already being updated）。`Context::defer_in` 的回调里
/// 实体同样处于租借状态，也不能用。这里用 `cx.spawn` 把调用排到本轮 effect 之后，
/// 由 `AsyncApp::update` 执行——那时实体已经归还给 App。
pub fn defer_entity_action(
    cx: &mut gpui_kit::Context<AppState>,
    entity: Entity<AppState>,
    f: impl FnOnce(Entity<AppState>, &mut App) + 'static,
) {
    cx.spawn(
        async move |_weak: gpui_kit::WeakEntity<AppState>, async_cx: &mut gpui_kit::AsyncApp| {
            let _ = async_cx.update(|cx| f(entity, cx));
        },
    )
    .detach();
}
