//! pitta-tasks：框架无关的任务编排（任务板、取消令牌、世代号、任务执行器抽象）。
//!
//! 范围（S3）：
//! - [key]：TaskKey / TaskState / DedupeKey 等任务标识。
//! - [generation]：Generation（单调递增的世代号）。
//! - [cancel]：CancelToken（仅对同一 TaskKey 的当前代有效的取消令牌）。
//! - [progress]：Progress、TaskProgress、TaskOutcome、BlockingJob、AsyncJob。
//! - [task_context]：TaskContext trait（任务内部的进度回写与世代查询通道）。
//! - [board]：TaskBoard（任务记录、状态、进度、取消令牌、世代号、started_at）。
//! - [runner]：TaskRunner trait 与 ManualRunner（测试用，手动推进）。
//! - [progress_queue]：进度合并器（16ms 窗口，可按任务板调整）。
//! - [service]：TaskService（启动、取消、完成、shutdown 的统一编排）。
//! - [state_bridge]：对接 pitta-state 的 `commit_from_task`（key + generation）。
//! - [file_ops]：删除到回收站、复制、移动、重命名；结果写回 State 并登记撤销日志。
//! - [import_export]：文件夹导入与批量导出任务（可取消、进度回调、防路径穿越、冲突策略）。
//!
//! 不依赖 nsh、不依赖 gpui。任务执行器由 pitta-app 注入（NshRunner 或其他实现）。

pub mod board;
pub mod cancel;
pub mod file_ops;
pub mod generation;
pub mod import_export;
pub mod key;
pub mod progress;
pub mod progress_queue;
pub mod recognize;
pub mod runner;
pub mod scan;
pub mod service;
pub mod state_bridge;
pub mod task_context;

pub use board::{Breakdown, HISTORY_LIMIT, TaskBoard, TaskRecord, TaskSnapshot};
pub use cancel::CancelToken;
pub use file_ops::{
    FileOpOutcome, FileOpResult, OnConflict, RenameItem, apply_outcome, capture_of, copy_files,
    copy_files_with_dbs, delete_to_trash, delete_to_trash_with_dbs, move_files,
    move_files_with_dbs, rename_by_template, rename_by_template_with_meta,
    rename_by_template_with_meta_and_dbs, rename_by_template_with_meta_cancellable,
};
pub use generation::Generation;
pub use import_export::{
    ConflictPolicy, ExportFormat, ExportItem, ExportReport, ExportRequest, ExportScope,
    ImportExportError, ImportMode, ImportPlanSummary, ImportReport, ImportRequest, SubdirRule,
    plan_import_folder, run_export_folder, run_import_folder,
};
pub use key::{DedupeKey, TaskKey, TaskState};
pub use progress::{AsyncJob, BlockingJob, Progress, TaskFuture, TaskOutcome, TaskProgress};
pub use progress_queue::{CoalescedProgress, ProgressCoalescer};
pub use recognize::{
    RecognizeSummary, RecognizeTarget, default_catalog_path, has_installed_recognition_plugin,
    recognize_options_from_config, resolve_builtin_data_dir, run_recognition_batch,
    run_recognition_batch_with_options, try_build_recognizer,
};
pub use runner::{ManualCall, ManualRunner, TaskRunner};
pub use scan::{
    GRID_THUMB_SIZE, ScanOutput, ScanProgress, ScanRequest, ScanTaskError, ThumbBatchOutcome,
    default_scan_request, default_thumb_cache_dir, read_thumb_encoded, run_thumbnails,
    scan_directory_cancellable, source_file_of_path,
};
pub use service::{StartResult, TaskHandle, TaskService};
pub use state_bridge::{commit_from_task, commit_from_task_fn, to_state_snapshot};
pub use task_context::TaskContext;

#[cfg(test)]
mod tests;
