//! 纯算法规范（无 IO、无 UI 依赖、完全可单元测试）。
//!
//! 对应《GUI 设计手册》§4 与附录 B。

pub mod a11y;
pub mod adjust;
pub mod command_palette;
pub mod context_menu;
pub mod crop;
pub mod culling;
pub mod export;
pub mod filmstrip;
pub mod filter;
pub mod histogram;
pub mod preview_math;
pub mod quick_identify;
pub mod recognizer;
pub mod region;
pub mod sort;
pub mod stacks;
pub mod subject_review;
pub mod workspace;

#[cfg(test)]
mod tests;

pub use a11y::{
    filmstrip_item_label, filmstrip_label, grid_cell_label, grid_container_label, menu_item_label,
};
pub use adjust::{
    AdjustField, EXPOSURE_MAX, EXPOSURE_MIN, EXPOSURE_STEP, TONE_MAX, TONE_MIN, TONE_STEP,
    adjust_targets, describe_adjust, format_exposure, format_tone, has_adjustments,
    previous_in_order, quantize_exposure, quantize_tone, rel_path_of,
};
pub use context_menu::{
    ContextMenuAction, ContextMenuCapabilities, MenuItem, initial_selection, media_menu_items,
    media_menu_items_with_caps, move_selection, photo_menu_items, photo_menu_items_with_caps,
};
pub use export::{
    ExportDraft, LONG_EDGE_OPTIONS, QUALITY_OPTIONS, export_targets, unique_output_path,
};
pub use filter::{
    FilterCriteria, default_filter_criteria, filter_captures, filter_captures_with_lifers,
    has_active_filters, lens_options, parse_focal_length_mm, review_queue_summary, taxon_options,
};
pub use histogram::{HIST_BINS, bin_heights, clip_percent, downsample, luma_bins};
pub use preview_math::{
    PREVIEW_PAD, SUBJECT_FILL, WHEEL_NOTCH_PX, WHEEL_ZOOM_PER_NOTCH, ZOOM_MAX, ZOOM_MIN,
    clamp_pan_axis, cursor_zoom, effective_zoom, encode_zoom, exceeds_master_res, fit_scale,
    pan_after_cursor_zoom, preview_center_offset, preview_fit, region_bbox_from_drag,
    subject_center_transform, wants_original, wants_raw_full, wheel_scroll_pan, wheel_zoom_factor,
    zoom_bounds, zoom_step,
};
pub use recognizer::should_unload_recognizer;
pub use region::{region_hint_text, starts_region_drag};
pub use sort::{
    GRID_COL_OPTIONS, SORT_OPTIONS, apply_filter_and_sort, apply_filter_and_sort_with_lifers,
    compare_captures, grid_columns_from_value, sort_by_from_value, sort_by_value,
};
pub use stacks::{
    STACK_TIME_GAP_MS, StackGroup, group_by_time, group_singles, group_stacks, pick_primary,
};
