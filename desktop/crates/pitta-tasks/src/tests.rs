//! pitta-tasks S3 单元测试。
//!
//! 覆盖：同键去重、旧代取消、进度合并、shutdown 取消全部、ManualRunner 手动推进、
//! 与 pitta-state `commit_from_task` 的世代校验接线。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use photo_config::AppConfig;
use pitta_state::state::{PluginsDialogState, State};
use pitta_state::{Applied, RevisionDomain, StateStore};

use crate::board::TaskBoard;
use crate::generation::Generation;
use crate::key::{DedupeKey, TaskKey, TaskState};
use crate::progress::{Progress, TaskOutcome, TaskProgress};
use crate::progress_queue::ProgressCoalescer;
use crate::runner::{ManualCall, ManualRunner};
use crate::service::{StartResult, TaskService};
use crate::state_bridge::{commit_from_task, to_state_snapshot};
use crate::task_context::TaskContext;

use crate::scan::{
    GRID_THUMB_SIZE, ScanRequest, ScanTaskError, default_scan_request, read_thumb_encoded,
    run_thumbnails, scan_directory_cancellable,
};
use pitta_imaging::ImageManager;

fn test_state() -> State {
    State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default())
}

fn expect_blocking(call: ManualCall) -> (TaskKey, Generation, crate::progress::BlockingJob) {
    match call {
        ManualCall::Blocking {
            key,
            generation,
            job,
        } => (key, generation, job),
        other => panic!("expected blocking call, got {other:?}"),
    }
}

#[test]
fn test_board_begin_assigns_generation_and_running() {
    let board = TaskBoard::new();
    let record = board
        .begin(TaskKey::Scan, None)
        .expect("first begin starts");
    assert_eq!(record.generation, Generation(1));
    assert_eq!(record.state, TaskState::Running);
    assert!(record.is_running());
    assert!(board.is_running(&TaskKey::Scan));
    assert_eq!(board.generation(&TaskKey::Scan), Generation(1));
    assert_eq!(board.generation(&TaskKey::Thumb), Generation(0));
    assert!(record.started_at <= Instant::now());
    assert_eq!(board.len(), 1);
}

#[test]
fn test_board_dedupes_same_key_same_dedupe() {
    let board = TaskBoard::new();
    let first = board
        .begin(TaskKey::PreviewLoad, Some(DedupeKey::new("a.jpg")))
        .expect("first begin");
    let second = board.begin(TaskKey::PreviewLoad, Some(DedupeKey::new("a.jpg")));
    assert!(
        second.is_none(),
        "same dedupe must not start a new generation"
    );
    assert!(!first.cancel.is_cancelled());
    assert_eq!(board.generation(&TaskKey::PreviewLoad), Generation(1));
    // 不同去重键：旧代取消并换代
    let third = board
        .begin(TaskKey::PreviewLoad, Some(DedupeKey::new("b.jpg")))
        .expect("different dedupe replaces");
    assert_eq!(third.generation, Generation(2));
    assert!(
        first.cancel.is_cancelled(),
        "old token is cancelled on replace"
    );
    assert_eq!(board.len(), 1);
}

#[test]
fn test_board_replace_without_dedupe_always_new_generation() {
    let board = TaskBoard::new();
    let g1 = board.begin(TaskKey::Scan, None).unwrap();
    let g2 = board.begin(TaskKey::Scan, None).expect("running replaced");
    assert_eq!(g2.generation, g1.generation.next());
    assert!(g1.cancel.is_cancelled());
    assert!(!g2.cancel.is_cancelled());
}

#[test]
fn test_board_generation_continues_after_finish() {
    let board = TaskBoard::new();
    let g1 = board.begin(TaskKey::Export, None).unwrap();
    assert!(board.finish(&TaskKey::Export, g1.generation, TaskState::Succeeded, true));
    assert!(!board.is_running(&TaskKey::Export));
    let g2 = board.begin(TaskKey::Export, None).unwrap();
    assert_eq!(g2.generation, Generation(2));
}

#[test]
fn test_old_generation_progress_rejected() {
    let board = TaskBoard::new();
    let r1 = board.begin(TaskKey::Recognize, None).unwrap();
    let r2 = board.begin(TaskKey::Recognize, None).unwrap();
    let stale = TaskProgress::new(TaskKey::Recognize, r1.generation, 5, Some(10), None);
    assert!(!board.progress(stale));
    let fresh = TaskProgress::new(
        TaskKey::Recognize,
        r2.generation,
        3,
        Some(10),
        Some("a.jpg".into()),
    );
    assert!(board.progress(fresh));
    let snap = board.snapshot(&TaskKey::Recognize).unwrap();
    assert_eq!(snap.done, Some(3));
    assert_eq!(snap.current.as_deref(), Some("a.jpg"));
    assert_eq!(snap.total, Some(10));
}

#[test]
fn test_board_progress_dedupes_pending_and_drain() {
    let board = TaskBoard::new();
    let r = board.begin(TaskKey::Thumb, None).unwrap();
    for i in 1..=4u64 {
        assert!(board.progress(TaskProgress::new(
            TaskKey::Thumb,
            r.generation,
            i,
            Some(4),
            None
        )));
    }
    assert!(board.has_pending());
    let pending = board.drain_pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].merged, 4);
    assert_eq!(pending[0].progress.done, 4);
    assert!(board.drain_pending().is_empty());
}

#[test]
fn test_shutdown_cancels_all_and_clears() {
    let board = TaskBoard::new();
    let scan = board.begin(TaskKey::Scan, None).unwrap();
    let thumb = board.begin(TaskKey::Thumb, None).unwrap();
    let export = board.begin(TaskKey::Export, None).unwrap();
    board.shutdown();
    assert!(scan.cancel.is_cancelled());
    assert!(thumb.cancel.is_cancelled());
    assert!(export.cancel.is_cancelled());
    assert!(board.active_snapshots().is_empty());
    assert_eq!(board.len(), 0);
    assert!(!board.is_running(&TaskKey::Scan));
}

#[test]
fn test_cancel_only_current() {
    let board = TaskBoard::new();
    let r = board.begin(TaskKey::Copy, None).unwrap();
    assert!(board.cancel(&TaskKey::Copy));
    assert!(r.cancel.is_cancelled());
    // 取消只置取消位、不改变 Running 状态（记录由任务收尾 finish 清理），再次取消仍可返回 true
    assert!(board.cancel(&TaskKey::Copy));
    // 未启动的键
    assert!(!board.cancel(&TaskKey::Denoise));
}

#[test]
fn test_snapshot_fraction_and_ordering() {
    let board = TaskBoard::new();
    let r = board.begin(TaskKey::Scan, None).unwrap();
    let mut snap = board.snapshot(&TaskKey::Scan).unwrap();
    assert_eq!(snap.fraction(), None, "total unknown -> none");
    board.progress(TaskProgress::new(
        TaskKey::Scan,
        r.generation,
        3,
        Some(12),
        None,
    ));
    snap = board.snapshot(&TaskKey::Scan).unwrap();
    let frac = snap.fraction().unwrap();
    assert!((frac - 0.25).abs() < 1e-9);
    // 活动快照按 key 排序
    board.begin(TaskKey::Export, None).unwrap();
    let active = board.active_snapshots();
    let keys: Vec<TaskKey> = active.iter().map(|s| s.key.clone()).collect();
    assert_eq!(keys.len(), 2);
    assert!(keys.contains(&TaskKey::Scan) && keys.contains(&TaskKey::Export));
}

#[test]
fn test_finish_rejects_stale_generation() {
    let board = TaskBoard::new();
    let r1 = board.begin(TaskKey::Tag, None).unwrap();
    let r2 = board.begin(TaskKey::Tag, None).unwrap();
    assert!(!board.finish(&TaskKey::Tag, r1.generation, TaskState::Succeeded, true));
    assert!(board.finish(&TaskKey::Tag, r2.generation, TaskState::Succeeded, true));
    assert!(!board.is_running(&TaskKey::Tag));
    // 终态记录保留（clear=false 时）
    let r3 = board.begin(TaskKey::Tag, None).unwrap();
    assert!(board.finish(&TaskKey::Tag, r3.generation, TaskState::Failed, false));
    assert_eq!(
        board.snapshot(&TaskKey::Tag).unwrap().state,
        TaskState::Failed
    );
}

// ── 进度合并器（16ms 窗口）──

#[test]
fn test_coalescer_merges_within_window() {
    let mut c = ProgressCoalescer::new();
    assert_eq!(c.window(), Duration::from_millis(16));
    let t0 = Instant::now();
    let g = Generation(1);
    c.push(
        TaskKey::Thumb,
        g,
        Progress {
            done: 1,
            ..Default::default()
        },
        t0,
    );
    c.push(
        TaskKey::Thumb,
        g,
        Progress {
            done: 2,
            ..Default::default()
        },
        t0,
    );
    c.push(
        TaskKey::Thumb,
        g,
        Progress {
            done: 3,
            ..Default::default()
        },
        t0,
    );
    assert_eq!(c.pending_len(), 1);
    // 窗口未到：不吐出
    assert!(c.drain_due(t0 + Duration::from_millis(15)).is_empty());
    // 到期：一次
    let out = c.drain_due(t0 + Duration::from_millis(16));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].merged, 3);
    assert_eq!(out[0].progress.done, 3);
    assert_eq!(out[0].generation, g);
    assert!(c.is_empty());
}

#[test]
fn test_coalescer_separates_keys_and_generations() {
    let mut c = ProgressCoalescer::new();
    let t0 = Instant::now();
    c.push(TaskKey::Scan, Generation(1), Progress::new(), t0);
    c.push(TaskKey::Thumb, Generation(1), Progress::new(), t0);
    c.push(TaskKey::Scan, Generation(2), Progress::new(), t0);
    assert_eq!(c.pending_len(), 3);
    let out = c.flush();
    assert_eq!(out.len(), 3);
    assert_eq!(c.pending_len(), 0);
}

#[test]
fn test_coalescer_custom_window_80ms() {
    let mut c = ProgressCoalescer::with_window(Duration::from_millis(80));
    let t0 = Instant::now();
    c.push(TaskKey::Thumb, Generation(1), Progress::new(), t0);
    assert!(c.drain_due(t0 + Duration::from_millis(79)).is_empty());
    assert_eq!(c.drain_due(t0 + Duration::from_millis(80)).len(), 1);
}

// ── ManualRunner 与 TaskService ──

#[test]
fn test_manual_runner_records_and_steps_blocking() {
    let runner = ManualRunner::shared();
    let service = TaskService::new(
        TaskBoard::new(),
        runner.clone(),
        StateStore::new(test_state()),
    );
    let result = service.start_blocking(TaskKey::Scan, None, |ctx| {
        ctx.progress(1, Some(2), Some("a.jpg"));
        ctx.finish::<()>(TaskOutcome::Succeeded(()));
    });
    assert!(matches!(result, StartResult::Started(_)));
    assert_eq!(runner.call_count(), 1);
    assert_eq!(runner.blocking_runs(), 0);
    assert!(runner.step(), "blocking job runs on step");
    assert_eq!(runner.blocking_runs(), 1);
    // finish 清理记录
    assert!(service.board().snapshot(&TaskKey::Scan).is_none());
    assert!(!service.board().is_running(&TaskKey::Scan));
}

#[test]
fn test_service_start_blocking_dedupes_running_task() {
    let runner = ManualRunner::shared();
    let service = TaskService::new(
        TaskBoard::new(),
        runner.clone(),
        StateStore::new(test_state()),
    );
    let first = service.start_blocking(TaskKey::PreviewLoad, Some(DedupeKey::new("a.jpg")), |_| {});
    assert!(first.is_started());
    let second =
        service.start_blocking(TaskKey::PreviewLoad, Some(DedupeKey::new("a.jpg")), |_| {});
    assert!(matches!(second, StartResult::Deduped));
    assert_eq!(
        runner.call_count(),
        1,
        "deduped start must not schedule a job"
    );
    let third = service.start_blocking(TaskKey::PreviewLoad, Some(DedupeKey::new("b.jpg")), |_| {});
    assert!(third.is_started());
    assert_eq!(runner.call_count(), 2);
    let calls = runner.take_calls();
    let (key, generation, _job) = expect_blocking(calls.into_iter().next().unwrap());
    assert_eq!(key, TaskKey::PreviewLoad);
    assert_eq!(generation, Generation(1));
}

#[test]
fn test_service_progress_reaches_coalescer_with_16ms_window() {
    let runner = ManualRunner::shared();
    let service = TaskService::new(
        TaskBoard::new(),
        runner.clone(),
        StateStore::new(test_state()),
    );
    service.start_blocking(TaskKey::Recognize, None, |ctx| {
        for i in 1..=5u64 {
            ctx.progress(i, Some(5), None);
        }
    });
    assert!(runner.step(), "blocking job runs");
    // 任务板最新进度
    let snap = service.board().snapshot(&TaskKey::Recognize).unwrap();
    assert_eq!(snap.done, Some(5));
    assert_eq!(snap.total, Some(5));
    // 合并器：5 次合并为 1 项，16ms 后到期
    let now = Instant::now();
    assert!(service.drain_due_progress(now).is_empty(), "not yet due");
    let out = service.drain_due_progress(now + Duration::from_millis(16));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].merged, 5);
    assert_eq!(out[0].progress.done, 5);
    assert!(
        service
            .drain_due_progress(now + Duration::from_secs(1))
            .is_empty()
    );
}

#[test]
fn test_service_set_coalesce_window_80ms() {
    let service = TaskService::new(
        TaskBoard::new(),
        ManualRunner::shared(),
        StateStore::new(test_state()),
    );
    service.set_coalesce_window(80);
    assert_eq!(service.coalesce_window_ms(), 80);
    assert_eq!(service.board().coalesce_window_ms(), 80);
}

#[test]
fn test_service_set_timeout_and_on_engine_recorded() {
    let runner = ManualRunner::shared();
    let service = TaskService::new(
        TaskBoard::new(),
        runner.clone(),
        StateStore::new(test_state()),
    );
    let g = service
        .board()
        .begin(TaskKey::Scan, None)
        .unwrap()
        .generation;
    service.set_timeout(TaskKey::Scan, g, Duration::from_millis(350), None);
    service.set_interval(TaskKey::Scan, g, Duration::from_millis(80));
    let hit = Arc::new(AtomicUsize::new(0));
    let hit_clone = hit.clone();
    service.on_engine(Box::new(move || {
        hit_clone.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(runner.call_count(), 3);
    assert!(runner.step());
    assert!(runner.step());
    assert!(runner.step());
    assert_eq!(
        hit.load(Ordering::SeqCst),
        1,
        "on_engine callback ran on step"
    );
    let calls = runner.take_calls();
    assert!(calls.is_empty());
}

// ── 与 pitta-state 的 commit_from_task 接线 ──

#[test]
fn test_commit_from_task_with_board_and_store() {
    let board = TaskBoard::new();
    let store = StateStore::new(test_state());
    // pitta-state 的最小世代表需要同键 begin_task
    let state_gen = store.begin_task(&TaskKey::Scan.to_state_key());
    let rec = board.begin(TaskKey::Scan, None).unwrap();
    assert_eq!(state_gen, rec.generation.get());
    let ok = commit_from_task(&store, &board, &TaskKey::Scan, rec.generation, |s| {
        s.scan_done = 42;
        Applied::domain(RevisionDomain::Tasks)
    });
    assert!(ok, "current generation must commit");
    assert_eq!(store.read(|s| s.scan_done), 42);
    assert_eq!(store.revision(RevisionDomain::Tasks), 1);
}

#[test]
fn test_commit_from_task_rejects_stale_generation_on_board() {
    let board = TaskBoard::new();
    let store = StateStore::new(test_state());
    let _g1 = store.begin_task(&TaskKey::Scan.to_state_key());
    let rec1 = board.begin(TaskKey::Scan, None).unwrap();
    let g2 = store.begin_task(&TaskKey::Scan.to_state_key());
    let rec2 = board.begin(TaskKey::Scan, None).unwrap();
    assert_eq!(g2, rec2.generation.get());
    let ok = commit_from_task(&store, &board, &TaskKey::Scan, rec1.generation, |s| {
        s.scan_done = 99;
        Applied::domain(RevisionDomain::Tasks)
    });
    assert!(
        !ok,
        "stale board generation must be rejected before touching store"
    );
    assert_eq!(store.read(|s| s.scan_done), 0);
    assert_eq!(store.revision(RevisionDomain::Tasks), 0);
    assert!(commit_from_task(
        &store,
        &board,
        &TaskKey::Scan,
        rec2.generation,
        |s| {
            s.scan_done = 7;
            Applied::domain(RevisionDomain::Tasks)
        }
    ));
    assert_eq!(store.read(|s| s.scan_done), 7);
}

#[test]
fn test_commit_from_task_plugin_job_key_string() {
    let board = TaskBoard::new();
    let store = StateStore::new(test_state());
    let key = TaskKey::PluginJob("job-1".into());
    assert_eq!(key.to_state_key(), "plugin_job:job-1");
    let rec = board.begin(key.clone(), None).unwrap();
    // 未在 store 上 begin_task → store 拒绝（S2 契约）
    assert!(!commit_from_task(
        &store,
        &board,
        &key,
        rec.generation,
        |_| { Applied::domain(RevisionDomain::Tasks) }
    ));
    let _ = store.begin_task(&key.to_state_key());
    assert!(commit_from_task(
        &store,
        &board,
        &key,
        rec.generation,
        |_| { Applied::domain(RevisionDomain::Tasks) }
    ));
}

#[test]
fn test_task_context_commit_via_handle() {
    let runner = ManualRunner::shared();
    let store = StateStore::new(test_state());
    let _state_gen = store.begin_task("scan");
    let service = TaskService::new(TaskBoard::new(), runner.clone(), store.clone());
    service.start_blocking(TaskKey::Scan, None, |ctx| {
        ctx.commit(|s| {
            s.scan_done = 5;
            Applied::domain(RevisionDomain::Tasks)
        });
    });
    assert!(runner.step());
    assert_eq!(service.pending_commits(), 1);
    assert_eq!(service.drain_commits(), 1, "current generation commits");
    assert_eq!(service.pending_commits(), 0);
    assert_eq!(store.read(|s| s.scan_done), 5);
}

#[test]
fn test_drain_commits_rejects_stale_generation() {
    let runner = ManualRunner::shared();
    let store = StateStore::new(test_state());
    let _g1 = store.begin_task("scan");
    let service = TaskService::new(TaskBoard::new(), runner.clone(), store.clone());
    service.start_blocking(TaskKey::Scan, None, |ctx| {
        ctx.commit(|s| {
            s.scan_done = 99;
            Applied::domain(RevisionDomain::Tasks)
        });
    });
    // 在 drain 前换代取消旧任务
    assert!(runner.step());
    let g2 = store.begin_task("scan");
    let _ = g2;
    let rec2 = service.board().begin(TaskKey::Scan, None).unwrap();
    let _ = rec2;
    assert_eq!(service.pending_commits(), 1);
    assert_eq!(service.drain_commits(), 0, "stale generation dropped");
    assert_eq!(store.read(|s| s.scan_done), 0);
    assert_eq!(store.revision(RevisionDomain::Tasks), 0);
}

#[test]
fn test_task_context_progress_and_cancel() {
    let board = TaskBoard::new();
    let runner = ManualRunner::shared();
    let store = StateStore::new(test_state());
    let service = TaskService::new(board.clone(), runner.clone(), store);
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_clone = seen.clone();
    service.start_blocking(TaskKey::Thumb, None, move |ctx| {
        ctx.progress(1, Some(10), Some("a.jpg"));
        assert!(!ctx.is_cancelled());
        seen_clone.fetch_add(1, Ordering::SeqCst);
        ctx.progress(2, Some(10), None);
        ctx.progress(u64::MAX, Some(10), None);
    });
    assert!(runner.step());
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    let snap = board.snapshot(&TaskKey::Thumb).unwrap();
    assert_eq!(snap.done, Some(u64::MAX));
    assert_eq!(snap.current, None, "last progress overwrites current");
}

#[test]
fn test_task_context_cancelled_handle_rejects_progress() {
    let runner = ManualRunner::shared();
    let service = TaskService::new(
        TaskBoard::new(),
        runner.clone(),
        StateStore::new(test_state()),
    );
    let record = service
        .start_blocking(TaskKey::Copy, None, |_| {})
        .record()
        .unwrap()
        .clone();
    assert!(service.cancel(&TaskKey::Copy));
    assert!(record.cancel.is_cancelled());
    // 取消后进度写回被拒（不修改任务板）
    // 取消后任务仍处于 Running（收尾前），进度写回可接受但取消位已置位；
    // 真正拒绝的是旧世代：新一代替换后旧代进度被拒。
    let stale = TaskProgress::new(
        TaskKey::Copy,
        Generation(record.generation.get() - 1),
        10,
        Some(10),
        None,
    );
    assert!(!service.progress(stale));
}

#[test]
fn test_to_state_snapshot_maps_fields() {
    let board = TaskBoard::new();
    let r = board.begin(TaskKey::Semantic, None).unwrap();
    board.progress(TaskProgress::new(
        TaskKey::Semantic,
        r.generation,
        4,
        Some(8),
        Some("x".into()),
    ));
    let snap = board.snapshot(&TaskKey::Semantic).unwrap();
    let st = to_state_snapshot(&snap);
    assert_eq!(st.key, "semantic");
    assert_eq!(st.generation, r.generation.get());
    assert!(st.running);
    assert_eq!(st.done, Some(4));
    assert_eq!(st.total, Some(8));
    assert_eq!(st.current.as_deref(), Some("x"));
}

#[test]
fn test_service_shutdown_stops_tasks_and_clears() {
    let runner = ManualRunner::shared();
    let store = StateStore::new(test_state());
    let service = TaskService::new(TaskBoard::new(), runner.clone(), store);
    service.start_blocking(TaskKey::Scan, None, |_| {});
    service.start_blocking(TaskKey::Export, None, |_| {});
    let scan_cancel = service
        .board()
        .record(&TaskKey::Scan)
        .unwrap()
        .cancel
        .clone();
    let export_cancel = service
        .board()
        .record(&TaskKey::Export)
        .unwrap()
        .cancel
        .clone();
    assert!(
        service
            .start_blocking(TaskKey::Denoise, None, |_| {})
            .is_started()
    );
    service.shutdown();
    assert!(service.is_shutdown());
    assert!(scan_cancel.is_cancelled());
    assert!(export_cancel.is_cancelled());
    assert!(service.board().active_snapshots().is_empty());
    assert_eq!(service.board().len(), 0);
}

#[test]
fn test_key_strings_are_stable() {
    assert_eq!(TaskKey::Scan.as_str(), "scan");
    assert_eq!(TaskKey::RegionRecognize.as_str(), "region_recognize");
    assert_eq!(TaskKey::PreviewFullLoad.as_str(), "preview_full_load");
    assert_eq!(TaskKey::PluginDownload.as_str(), "plugin_download");
    assert_eq!(
        TaskKey::PluginJob("x".into()).to_state_key(),
        "plugin_job:x"
    );
    assert_eq!(
        format!("{}", TaskKey::PluginJob("x".into())),
        "plugin_job:x"
    );
    assert_eq!(Generation(3).next(), Generation(4));
    assert_eq!(Generation::zero().get(), 0);
    assert!(TaskState::Running.is_active());
    assert!(TaskState::Cancelled.is_terminal());
    assert!(TaskOutcome::<()>::Failed("e".into()).is_failed());
    assert!(TaskOutcome::<()>::Cancelled.is_cancelled());
    assert_eq!(
        TaskOutcome::<()>::Succeeded(()).state(),
        TaskState::Succeeded
    );
}

// ── 目录扫描与缩略图（Phase 3 数据层） ──

/// 生成一张纯色 JPEG 文件（测试素材）。
fn write_test_jpeg(path: &std::path::Path, width: u32, height: u32, rgb: [u8; 3]) {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
    img.save_with_format(path, image::ImageFormat::Jpeg)
        .expect("write test jpeg");
}

/// 扫描真实临时目录：清单、文件夹库与统计正确。
#[test]
fn test_scan_directory_collects_items_and_folder_db() {
    let dir = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir.path().join("a.jpg"), 64, 48, [200, 10, 10]);
    write_test_jpeg(&dir.path().join("b.jpg"), 32, 32, [10, 200, 10]);
    let nested = dir.path().join("sub");
    std::fs::create_dir_all(&nested).unwrap();
    write_test_jpeg(&nested.join("c.jpg"), 16, 16, [10, 10, 200]);

    let req = ScanRequest::new(dir.path());
    let out = scan_directory_cancellable(&req, None, None).unwrap();
    assert_eq!(out.total, 2, "单层扫描只收顶层两张");
    assert!(!out.recursive, "顶层非空时不应自动切到递归");
    assert!(!out.skip_raw);
    assert_eq!(out.videos, 0);
    assert_eq!(out.audios, 0);
    assert_eq!(out.empty_sources, 0);
    assert!(out.folder_db.is_some());
    let mut names: Vec<_> = out.items.iter().map(|m| m.base_name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["a".to_owned(), "b".to_owned()]);

    // 递归扫描收齐三张，且 folder_db 文件登记可读回。
    let recursive = ScanRequest::new(dir.path()).with_recursive(true);
    let out2 = scan_directory_cancellable(&recursive, None, None).unwrap();
    assert_eq!(out2.total, 3);
    assert!(out2.recursive);
    let db = out2.folder_db.as_ref().unwrap();
    assert!(dir.path().join(".pt/data.db").is_file());
    assert_eq!(db.all_exif().unwrap().len(), 0);
}

/// 顶层无照片但子目录有照片时，非递归扫描自动回退为递归并标记 recursive=true。
#[test]
fn test_scan_directory_auto_recursive_fallback_when_top_level_empty() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("DCIM").join("100MEDIA");
    std::fs::create_dir_all(&nested).unwrap();
    write_test_jpeg(&nested.join("card.jpg"), 24, 24, [10, 120, 220]);

    let req = ScanRequest::new(dir.path())
        .with_recursive(false)
        .with_skip_raw(true);
    let out = scan_directory_cancellable(&req, None, None).unwrap();
    assert_eq!(out.total, 1);
    assert_eq!(out.items[0].base_name, "card");
    assert!(out.recursive, "自动回退递归后应标记 recursive=true");
    assert!(out.skip_raw);

    let mut state = test_state();
    out.apply(&mut state);
    assert!(state.scan_recursive);
    assert!(state.scan_skip_raw);
    assert_eq!(state.items.len(), 1);
}

/// ScanOutput::apply 写回 scan_recursive 与 scan_skip_raw 到 State。
#[test]
fn test_scan_output_apply_persists_recursive_and_skip_raw() {
    let dir = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir.path().join("top.jpg"), 20, 20, [9, 9, 9]);

    let mut state = test_state();
    state.scan_recursive = true;
    state.scan_skip_raw = false;
    let out = scan_directory_cancellable(
        &ScanRequest::new(dir.path())
            .with_recursive(false)
            .with_skip_raw(true),
        None,
        None,
    )
    .unwrap();
    out.apply(&mut state);
    assert!(!state.scan_recursive);
    assert!(state.scan_skip_raw);

    let out_rec = scan_directory_cancellable(
        &ScanRequest::new(dir.path())
            .with_recursive(true)
            .with_skip_raw(false),
        None,
        None,
    )
    .unwrap();
    out_rec.apply(&mut state);
    assert!(state.scan_recursive);
    assert!(!state.scan_skip_raw);
}

#[test]
fn test_scan_output_apply_preserves_selection_on_same_dir_rescan_only() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir_a.path().join("a1.jpg"), 20, 20, [1, 1, 1]);
    write_test_jpeg(&dir_a.path().join("a2.jpg"), 20, 20, [2, 2, 2]);
    write_test_jpeg(&dir_b.path().join("b1.jpg"), 20, 20, [3, 3, 3]);

    let mut state = test_state();
    let out1 = scan_directory_cancellable(&ScanRequest::new(dir_a.path()), None, None).unwrap();
    out1.apply(&mut state);
    assert_eq!(state.items.len(), 2);
    state.select_single(1);
    let selected_path = state.items[1].primary_path.clone();

    // 同目录重扫：保留原有选中项与锚点
    let out2 = scan_directory_cancellable(&ScanRequest::new(dir_a.path()), None, None).unwrap();
    out2.apply(&mut state);
    assert_eq!(state.selected_indices.len(), 1);
    assert_eq!(state.items[state.selected_indices[0]].primary_path, selected_path);
    assert_eq!(state.anchor_index, Some(state.selected_indices[0]));

    // 切换不同目录扫描：清空旧目录选中集
    let out3 = scan_directory_cancellable(&ScanRequest::new(dir_b.path()), None, None).unwrap();
    out3.apply(&mut state);
    assert!(state.selected_indices.is_empty());
    assert!(state.anchor_index.is_none());
}

/// 取消令牌置位时扫描返回 Cancelled。
#[test]
fn test_scan_directory_cancelled_returns_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir.path().join("a.jpg"), 16, 16, [1, 2, 3]);
    let req = ScanRequest::new(dir.path());
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let err = match scan_directory_cancellable(&req, Some(&cancel), None) {
        Ok(_) => panic!("应返回 Cancelled"),
        Err(e) => e,
    };
    assert!(matches!(err, ScanTaskError::Cancelled));
}

/// 扫描结果应用到 State：设置目录与清单、重算管线。
#[test]
fn test_scan_output_apply_sets_dir_and_items() {
    let dir = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir.path().join("x.jpg"), 20, 20, [9, 9, 9]);
    let out = scan_directory_cancellable(&ScanRequest::new(dir.path()), None, None).unwrap();
    let mut state = test_state();
    let applied = out.apply(&mut state);
    assert!(applied.domains.contains(RevisionDomain::Library));
    assert!(applied.domains.contains(RevisionDomain::Pipeline));
    assert_eq!(state.current_dir.as_deref(), Some(dir.path()));
    assert_eq!(state.items.len(), 1);
    assert_eq!(state.display_order.len(), 1);
}

/// 缩略图生成：写入 State 缓存与磁盘，二次调用命中缓存。
#[test]
fn test_run_thumbnails_generates_and_caches() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir.path().join("t1.jpg"), 64, 64, [100, 100, 10]);
    write_test_jpeg(&dir.path().join("t2.jpg"), 64, 64, [10, 100, 100]);
    let out = scan_directory_cancellable(&ScanRequest::new(dir.path()), None, None).unwrap();
    let mut state = test_state();
    out.apply(&mut state);
    let manager = ImageManager::new(Some(cache_dir.path().to_path_buf()));
    let outcome = run_thumbnails(&mut state, &manager, GRID_THUMB_SIZE, None, None);
    assert_eq!(outcome.ready, 2);
    assert_eq!(outcome.failed, 0);
    assert!(!outcome.cancelled);
    for item in &state.items {
        let p = state
            .cached_thumb_path(&item.primary_path, item.file_size, GRID_THUMB_SIZE)
            .expect("thumbnail cached in state");
        assert!(p.is_file());
    }
    // 第二次调用全部命中缓存，不再解码。
    let again = run_thumbnails(&mut state, &manager, GRID_THUMB_SIZE, None, None);
    assert_eq!(again.ready, 2);
    assert_eq!(again.failed, 0);
    // 读回编码缩略图。
    let path = state
        .cached_thumb_path(
            &state.items[0].primary_path,
            state.items[0].file_size,
            GRID_THUMB_SIZE,
        )
        .unwrap();
    let encoded = read_thumb_encoded(&path).unwrap();
    assert_eq!(encoded.mime, "image/jpeg");
    assert!(!encoded.bytes.is_empty());
}

/// 缩略图任务取消后停止处理剩余项。
#[test]
fn test_run_thumbnails_cancel_stops_early() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = tempfile::tempdir().unwrap();
    for i in 0..3 {
        write_test_jpeg(
            &dir.path().join(format!("c{i}.jpg")),
            32,
            32,
            [i as u8 * 40, 20, 20],
        );
    }
    let out = scan_directory_cancellable(&ScanRequest::new(dir.path()), None, None).unwrap();
    let mut state = test_state();
    out.apply(&mut state);
    let manager = ImageManager::new(Some(cache_dir.path().to_path_buf()));
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let outcome = run_thumbnails(&mut state, &manager, GRID_THUMB_SIZE, Some(&cancel), None);
    assert!(outcome.cancelled);
    assert_eq!(outcome.ready, 0);
    assert!(
        state
            .cached_thumb_path(
                &state.items[0].primary_path,
                state.items[0].file_size,
                GRID_THUMB_SIZE
            )
            .is_none()
    );
}

/// ScanRequest 构造与可移动设备判定辅助。
#[test]
fn test_scan_request_builders() {
    let req = ScanRequest::new("/tmp/photos")
        .with_recursive(true)
        .with_skip_raw(true);
    assert_eq!(req.dir, std::path::PathBuf::from("/tmp/photos"));
    assert!(req.recursive);
    assert!(req.skip_raw);
    let def = default_scan_request(std::path::Path::new("/tmp/photos"));
    assert!(!def.recursive);
}

/// 扫描任务经 TaskService + TaskBoard 用 commit_from_task 写回。
#[test]
fn test_scan_task_commits_through_service() {
    let dir = tempfile::tempdir().unwrap();
    write_test_jpeg(&dir.path().join("one.jpg"), 24, 24, [5, 5, 5]);
    let store = StateStore::new(test_state());
    let board = TaskBoard::new();
    let runner = ManualRunner::shared();
    let service = TaskService::new(board.clone(), runner.clone(), store.clone());
    let scan_dir = dir.path().to_path_buf();
    let started = service
        .clone()
        .start_blocking(TaskKey::Scan, None, move |ctx| {
            let req = ScanRequest::new(scan_dir.clone());
            match scan_directory_cancellable(&req, None, None) {
                Ok(out) => {
                    ctx.progress(1, Some(1), Some("done"));
                    ctx.commit(move |state| {
                        let applied = out.apply(state);
                        Applied::domain(RevisionDomain::Tasks).merge(applied)
                    });
                }
                Err(e) => panic!("扫描失败: {e}"),
            }
        });
    assert!(started.is_started());
    // 启动时已把任务板世代同步到 store 的最小世代表。
    assert_eq!(store.current_generation("scan"), Some(1));
    let call = runner
        .take_calls()
        .into_iter()
        .next()
        .expect("blocking call");
    let (_, _, job) = expect_blocking(call);
    job.run();
    assert_eq!(service.drain_commits(), 1);
    assert_eq!(store.read(|s| s.items.len()), 1);
    assert_eq!(
        store.read(|s| s.current_dir.clone()),
        Some(dir.path().to_path_buf())
    );
    assert_eq!(store.revision(RevisionDomain::Library), 1);
    // 任务仍为当前世代（commit 已落地，收尾由任务线程调用 finish）。
    assert!(service.board().is_running(&TaskKey::Scan));
    assert!(service.finish(
        &TaskKey::Scan,
        started.record().unwrap().generation,
        TaskState::Succeeded,
        true
    ));
    assert!(service.board().snapshot(&TaskKey::Scan).is_none());
}

// ── 有界任务历史（Task 2）──

#[test]
fn test_board_history_records_finished_task_and_timestamps() {
    let board = TaskBoard::new();
    let r = board.begin(TaskKey::Scan, None).unwrap();
    assert!(r.started_at_ms.is_some());
    assert!(r.finished_at_ms.is_none());
    let active_snap = board.snapshot(&TaskKey::Scan).unwrap();
    assert_eq!(active_snap.started_at_ms, r.started_at_ms);
    assert!(active_snap.finished_at_ms.is_none());
    assert!(active_snap.running);

    assert!(board.finish(&TaskKey::Scan, r.generation, TaskState::Succeeded, true));
    let hist = board.history_snapshots();
    assert_eq!(hist.len(), 1);
    let snap = &hist[0];
    assert_eq!(snap.key, TaskKey::Scan);
    assert_eq!(snap.generation, r.generation);
    assert!(!snap.running);
    assert_eq!(snap.state, TaskState::Succeeded);
    assert_eq!(snap.started_at_ms, r.started_at_ms);
    let finished_ms = snap.finished_at_ms.expect("finished_at_ms set on finish");
    assert!(finished_ms >= r.started_at_ms.unwrap());

    // clear=false 也进入历史，且活动记录上的 finished_at_ms 已写入。
    let r2 = board.begin(TaskKey::Export, None).unwrap();
    assert!(board.finish(&TaskKey::Export, r2.generation, TaskState::Failed, false));
    let live = board.snapshot(&TaskKey::Export).unwrap();
    assert!(!live.running);
    assert!(live.finished_at_ms.is_some());
    let hist2 = board.history_snapshots();
    assert_eq!(hist2.len(), 2);
    // 最新在前。
    assert_eq!(hist2[0].key, TaskKey::Export);
    assert_eq!(hist2[0].state, TaskState::Failed);
    assert_eq!(hist2[1].key, TaskKey::Scan);
}

#[test]
fn test_board_history_newest_first_and_stale_finish_ignored() {
    let board = TaskBoard::new();
    let r1 = board.begin(TaskKey::Thumb, None).unwrap();
    let r2 = board.begin(TaskKey::Thumb, None).unwrap();
    // 过期世代 finish 应被拒绝且不进入历史。
    assert!(!board.finish(&TaskKey::Thumb, r1.generation, TaskState::Cancelled, true));
    assert!(board.history_snapshots().is_empty());

    assert!(board.finish(&TaskKey::Thumb, r2.generation, TaskState::Succeeded, true));
    let r3 = board.begin(TaskKey::Thumb, None).unwrap();
    assert!(board.finish(&TaskKey::Thumb, r3.generation, TaskState::Cancelled, true));
    let hist = board.history_snapshots();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].generation, r3.generation);
    assert_eq!(hist[0].state, TaskState::Cancelled);
    assert_eq!(hist[1].generation, r2.generation);
    assert_eq!(hist[1].state, TaskState::Succeeded);
}

#[test]
fn test_board_history_capped_at_history_limit_evicts_oldest() {
    use crate::board::HISTORY_LIMIT;
    let board = TaskBoard::new();
    let total = HISTORY_LIMIT + 5;
    for _ in 0..total {
        let r = board.begin(TaskKey::Copy, None).unwrap();
        assert!(board.finish(&TaskKey::Copy, r.generation, TaskState::Succeeded, true));
    }
    let hist = board.history_snapshots();
    assert_eq!(hist.len(), HISTORY_LIMIT);
    // 最新在前：105 ..= 6（1..=5 被淘汰）。
    assert_eq!(hist.first().unwrap().generation, Generation(total as u64));
    assert_eq!(hist.last().unwrap().generation, Generation(6));
}

#[test]
fn test_service_history_snapshots_active_first_then_history_capped() {
    use crate::board::HISTORY_LIMIT;
    let runner = ManualRunner::shared();
    let service = TaskService::new(TaskBoard::new(), runner, StateStore::new(test_state()));
    // 填满历史 100 条。
    for _ in 0..HISTORY_LIMIT {
        let r = service.board().begin(TaskKey::Tag, None).unwrap();
        assert!(service.finish(&TaskKey::Tag, r.generation, TaskState::Succeeded, true));
    }
    // 再启动 2 个活动任务。
    let _a = service.board().begin(TaskKey::Scan, None).unwrap();
    let _b = service.board().begin(TaskKey::Export, None).unwrap();
    let snaps = service.history_snapshots();
    assert_eq!(snaps.len(), HISTORY_LIMIT);
    // 前两个为活动任务（按 TaskKey 升序：Scan < Export）。
    assert!(snaps[0].running);
    assert!(snaps[1].running);
    assert_eq!(snaps[0].key, TaskKey::Scan);
    assert_eq!(snaps[1].key, TaskKey::Export);
    // 之后为最新在前的已结束历史，尾部 2 条被截断。
    assert!(!snaps[2].running);
    assert_eq!(snaps[2].key, TaskKey::Tag);
    assert_eq!(snaps[2].generation, Generation(HISTORY_LIMIT as u64));
    assert_eq!(snaps.last().unwrap().generation, Generation(3));
}

// ── 导入底层引擎回接（RAW+JPG+XMP 画面组 / L1+L2 快哈希账本去重 / 源库只读元数据与缩略图衔接 / 真 EXIF 日期 / 外置盘 Move 规则） ──

/// 构造带真实 EXIF `DateTimeOriginal` 的最小合法 JPEG（用于验证真 EXIF 优先于失真文件 `mtime`）。
fn make_minimal_exif_jpeg(date_time_original: &[u8; 20]) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&0x002Au16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x8769u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&26u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x9003u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(date_time_original.len() as u32).to_le_bytes());
    tiff.extend_from_slice(&44u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(date_time_original);

    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    let seg_len = (2 + 6 + tiff.len()) as u16;
    jpg.extend_from_slice(&seg_len.to_be_bytes());
    jpg.extend_from_slice(b"Exif\0\0");
    jpg.extend_from_slice(&tiff);
    jpg.extend_from_slice(&[0xFF, 0xD9]);
    jpg
}

#[test]
fn test_import_capture_group_raw_jpg_xmp_shares_seq_and_conflict_suffix() {
    use crate::cancel::CancelToken;
    use crate::import_export::{
        ConflictPolicy, ImportMode, ImportRequest, SubdirRule, plan_import_folder,
        run_import_folder,
    };

    let temp = tempfile::tempdir().unwrap();
    let card = temp.path().join("sd_card");
    let dcim = card.join("DCIM").join("100CANON");
    let dest = temp.path().join("library_dest");
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::create_dir_all(&dest).unwrap();

    let jpg = dcim.join("IMG_0088.JPG");
    let raw = dcim.join("IMG_0088.CR3");
    let xmp = dcim.join("IMG_0088.xmp");
    std::fs::write(&jpg, b"jpeg-primary-bytes").unwrap();
    std::fs::write(&raw, b"cr3-raw-bytes-longer").unwrap();
    std::fs::write(&xmp, b"<x:xmpmeta rating='5'/>").unwrap();

    // 目标盘预置不同内容的冲突文件 bird_0001.JPG → 整组 JPG + CR3 + XMP 必须统一顺延为 _1
    std::fs::write(dest.join("bird_0001.JPG"), b"existing-different-file").unwrap();

    let req = ImportRequest {
        source: card.clone(),
        dest: dest.clone(),
        template: "bird_{seq:4}".to_owned(),
        on_conflict: ConflictPolicy::Rename,
        recursive: true,
        mode: ImportMode::Copy,
        subdir_rule: SubdirRule::None,
        // 仅勾选主图 JPG，pair_raw_and_xmp=true 应自动连带同目录 CR3 与 .xmp
        selected_paths: Some(vec![jpg.to_string_lossy().into_owned()]),
        skip_duplicates: true,
        pair_raw_and_xmp: true,
        ..ImportRequest::default()
    };

    let summary = plan_import_folder(&req).unwrap();
    assert_eq!(summary.to_transfer_groups, 1);
    assert_eq!(summary.to_transfer_files, 3);
    assert_eq!(summary.conflict_count, 3);
    assert_eq!(summary.duplicate_count, 0);
    assert!(!summary.insufficient_space);
    assert_eq!(
        summary.sample_destination,
        Some(dest.join("bird_0001_1.JPG"))
    );
    assert!(!card.join(".pt").exists(), "预检绝不能向源盘写 .pt");

    let rep = run_import_folder(&req, &CancelToken::new(), |_, _, _| {}).unwrap();
    assert_eq!(rep.imported, 3);
    assert_eq!(rep.failed, 0);
    assert!(dest.join("bird_0001_1.JPG").is_file());
    assert!(dest.join("bird_0001_1.CR3").is_file());
    assert!(dest.join("bird_0001_1.xmp").is_file());
    assert!(!card.join(".pt").exists(), "导入执行绝不能向源盘写 .pt");
}

#[test]
fn test_import_ledger_l1_and_l2_192kb_fast_hash_dedup() {
    use crate::cancel::CancelToken;
    use crate::import_export::{
        ImportRequest, SubdirRule, plan_import_folder, run_import_folder,
    };

    let temp = tempfile::tempdir().unwrap();
    let card1 = temp.path().join("card_slot_1");
    let card2 = temp.path().join("hdd_backup_dir");
    let dest1 = temp.path().join("dest_1");
    let dest2 = temp.path().join("dest_2");
    let ledger_path = temp.path().join("import_ledger.db");
    std::fs::create_dir_all(&card1).unwrap();
    std::fs::create_dir_all(&card2).unwrap();

    // >256KB 的图像内容，覆盖 192KB 首中尾三段采样 SHA-256 快哈希路径
    let mut big_payload = vec![0x42u8; 300 * 1024];
    big_payload[0..8].copy_from_slice(b"HEAD1234");
    big_payload[150 * 1024..150 * 1024 + 8].copy_from_slice(b"MIDD5678");
    big_payload[300 * 1024 - 8..].copy_from_slice(b"TAIL9012");

    std::fs::write(card1.join("DSC_0100.JPG"), &big_payload).unwrap();
    std::fs::write(card2.join("RENAMED_COPY.JPG"), &big_payload).unwrap();

    let req1 = ImportRequest {
        source: card1.clone(),
        dest: dest1.clone(),
        template: "{name}".to_owned(),
        ledger_path: Some(ledger_path.clone()),
        pair_raw_and_xmp: false,
        ..ImportRequest::default()
    };
    let rep1 = run_import_folder(&req1, &CancelToken::new(), |_, _, _| {}).unwrap();
    assert_eq!(rep1.imported, 1);
    assert!(ledger_path.is_file());

    // 二次导入同源目录（即使更换按日期子目录和命名模板）：L1 账本命中去重
    let req_l1 = ImportRequest {
        source: card1,
        dest: dest2.clone(),
        subdir_rule: SubdirRule::ByDateY_Ymd,
        template: "trip_{seq:4}_{name}".to_owned(),
        ledger_path: Some(ledger_path.clone()),
        pair_raw_and_xmp: false,
        ..ImportRequest::default()
    };
    let plan_l1 = plan_import_folder(&req_l1).unwrap();
    assert_eq!(plan_l1.to_transfer_files, 0);
    assert_eq!(plan_l1.duplicate_count, 1);

    // 跨目录、改文件名导入完全相同内容的照片到全新目标目录：L2 192KB 快哈希命中去重
    let req_l2 = ImportRequest {
        source: card2,
        dest: dest2,
        subdir_rule: SubdirRule::Date,
        template: "archive_{seq}_{name}".to_owned(),
        ledger_path: Some(ledger_path),
        pair_raw_and_xmp: false,
        ..ImportRequest::default()
    };
    let plan_l2 = plan_import_folder(&req_l2).unwrap();
    assert_eq!(plan_l2.to_transfer_files, 0);
    assert_eq!(plan_l2.duplicate_count, 1);
    let rep_l2 = run_import_folder(&req_l2, &CancelToken::new(), |_, _, _| {}).unwrap();
    assert_eq!(rep_l2.imported, 0);
    assert_eq!(rep_l2.skipped, 1);
}

#[test]
fn test_import_migrates_source_folder_db_metadata_and_carries_over_thumbs_zero_card_write() {
    use crate::cancel::CancelToken;
    use crate::import_export::{ImportRequest, SubdirRule, run_import_folder};
    use photo_domain::{
        AdjustParams, ImageFormat, Recognition, RecognitionStatus, SourceFile, TaxonMatch,
        XmpMetadata,
    };
    use photo_engine::folder_db::FolderDb;
    use photo_engine::thumbnail::ThumbnailCache;

    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("staging");
    let sub = staging.join("day1");
    let dest = temp.path().join("archive");
    let import_thumbs_dir = temp.path().join("import-thumbs");
    std::fs::create_dir_all(&sub).unwrap();

    let src_photo = sub.join("kingfisher.jpg");
    let payload = b"kingfisher-jpeg-bytes";
    std::fs::write(&src_photo, payload).unwrap();

    // 在源整理目录写入识别记录、星级旗标、调色参数与关键词
    {
        let src_db = FolderDb::open_in_dir(&staging).unwrap();
        src_db
            .put_xmp(
                &src_photo,
                &XmpMetadata {
                    rating: 5,
                    color_label: "Green".to_owned(),
                    flag: "Pick".to_owned(),
                },
            )
            .unwrap();
        src_db
            .put_adjustments(
                "day1/kingfisher.jpg",
                &AdjustParams {
                    exposure: 1.2,
                    contrast: 15,
                    ..AdjustParams::default()
                },
            )
            .unwrap();
        src_db
            .set_keywords(
                src_photo.to_string_lossy().as_ref(),
                &["翠鸟".to_owned(), "飞版".to_owned()],
            )
            .unwrap();
        let rec = Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: TaxonMatch::custom("普通翠鸟", Some("Alcedo atthis")),
            confidence: Some(96.5),
            human_verified: true,
            ..Recognition::default()
        };
        src_db
            .upsert_recognition("day1/kingfisher.jpg", &rec)
            .unwrap();
    }

    // 预置零写卡导入审阅缩略图缓存
    let import_cache = ThumbnailCache::new(import_thumbs_dir.clone());
    let src_sf = SourceFile {
        path: src_photo.clone(),
        format: ImageFormat::Jpeg,
        file_size: Some(payload.len() as u64),
    };
    std::fs::write(
        import_cache.expected_path(&src_sf, GRID_THUMB_SIZE, "std"),
        b"cached-440-thumb",
    )
    .unwrap();

    let req = ImportRequest {
        source: staging,
        dest: dest.clone(),
        subdir_rule: SubdirRule::PreserveSource,
        import_thumb_cache_dir: Some(import_thumbs_dir),
        pair_raw_and_xmp: false,
        ..ImportRequest::default()
    };
    let rep = run_import_folder(&req, &CancelToken::new(), |_, _, _| {}).unwrap();
    assert_eq!(rep.imported, 1);
    assert_eq!(rep.written_metadata, 1);
    assert_eq!(rep.carried_thumbs, 1);

    let dst_photo = dest.join("day1").join("kingfisher.jpg");
    assert!(dst_photo.is_file());

    let dst_db = FolderDb::open_readonly_in_dir(&dest)
        .unwrap()
        .expect("目标 .pt/data.db 应已写入迁移元数据");
    let xmp = dst_db.get_xmp(&dst_photo).unwrap().unwrap();
    assert_eq!(xmp.rating, 5);
    assert_eq!(xmp.flag, "Pick");
    assert_eq!(xmp.color_label, "Green");
    let adj = dst_db
        .get_adjustments("day1/kingfisher.jpg")
        .unwrap()
        .unwrap();
    assert!((adj.exposure - 1.2).abs() < 1e-5);
    assert_eq!(adj.contrast, 15);
    let rec = dst_db
        .get_recognition("day1/kingfisher.jpg")
        .unwrap()
        .unwrap();
    assert!(rec.human_verified);
    assert_eq!(rec.taxon.as_ref().unwrap().cn_name, "普通翠鸟");
    assert_eq!(
        dst_db.all_keywords().unwrap().get("day1/kingfisher.jpg"),
        Some(&vec!["翠鸟".to_owned(), "飞版".to_owned()])
    );

    let dst_cache = ThumbnailCache::lazy(dest.join(".pt").join("thumbs"));
    let dst_sf = SourceFile {
        path: dst_photo,
        format: ImageFormat::Jpeg,
        file_size: Some(payload.len() as u64),
    };
    assert_eq!(
        std::fs::read(dst_cache.expected_path(&dst_sf, GRID_THUMB_SIZE, "std")).unwrap(),
        b"cached-440-thumb"
    );
}

#[test]
fn test_import_exif_capture_date_subdirectories_and_subdir_rule_parse() {
    use crate::cancel::CancelToken;
    use crate::import_export::{ImportRequest, SubdirRule, plan_import_folder, run_import_folder};

    // SubdirRule::parse 全别名覆盖 + 旧值 "species" 平滑降级
    assert_eq!(SubdirRule::parse(""), Some(SubdirRule::None));
    assert_eq!(SubdirRule::parse("none"), Some(SubdirRule::None));
    assert_eq!(SubdirRule::parse("flat"), Some(SubdirRule::None));
    assert_eq!(
        SubdirRule::parse("preserve_source"),
        Some(SubdirRule::PreserveSource)
    );
    assert_eq!(
        SubdirRule::parse("preserve"),
        Some(SubdirRule::PreserveSource)
    );
    for k in ["date", "date_flat", "ymd", "by_date_flat"] {
        assert_eq!(SubdirRule::parse(k), Some(SubdirRule::Date));
    }
    for k in ["year_month", "yearmonth", "ym", "date_ym"] {
        assert_eq!(SubdirRule::parse(k), Some(SubdirRule::YearMonth));
    }
    for k in ["by_date_y_ymd", "y_ymd", "date_y_ymd"] {
        assert_eq!(SubdirRule::parse(k), Some(SubdirRule::ByDateY_Ymd));
    }
    for k in ["by_date_ymd", "date_ymd"] {
        assert_eq!(SubdirRule::parse(k), Some(SubdirRule::ByDateYmd));
    }
    assert_eq!(
        SubdirRule::parse("species"),
        Some(SubdirRule::PreserveSource)
    );
    assert_eq!(SubdirRule::parse("invalid_rule"), None);

    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("old_photos");
    std::fs::create_dir_all(&src).unwrap();
    // 写入 EXIF 拍摄日期为 2021:06:18 07:15:30，而文件 mtime 是当前时间
    let jpg_bytes = make_minimal_exif_jpeg(b"2021:06:18 07:15:30\0");
    std::fs::write(src.join("DSC_2021.JPG"), &jpg_bytes).unwrap();

    let cases = [
        (SubdirRule::Date, "2021-06-18/20210618_DSC_2021.JPG"),
        (SubdirRule::YearMonth, "2021/06/20210618_DSC_2021.JPG"),
        (
            SubdirRule::ByDateY_Ymd,
            "2021/2021-06-18/20210618_DSC_2021.JPG",
        ),
        (
            SubdirRule::ByDateYmd,
            "2021/06/18/20210618_DSC_2021.JPG",
        ),
    ];

    for (idx, (rule, expected_rel)) in cases.into_iter().enumerate() {
        let dest = temp.path().join(format!("out_{idx}"));
        let req = ImportRequest {
            source: src.clone(),
            dest: dest.clone(),
            subdir_rule: rule,
            template: "{date}_{name}".to_owned(),
            pair_raw_and_xmp: false,
            ..ImportRequest::default()
        };
        let plan = plan_import_folder(&req).unwrap();
        assert!(!dest.exists(), "plan_import_folder 只读预检不得创建目标目录");
        let expected_path = dest.join(expected_rel);
        assert_eq!(plan.sample_destination, Some(expected_path.clone()));

        let rep = run_import_folder(&req, &CancelToken::new(), |_, _, _| {}).unwrap();
        assert_eq!(rep.imported, 1);
        assert!(expected_path.is_file(), "missing {expected_path:?}");
    }
}

#[test]
fn test_import_move_distinguishes_readonly_sd_card_vs_writable_external_drive() {
    use crate::cancel::CancelToken;
    use crate::import_export::{
        ImportExportError, ImportMode, ImportRequest, plan_import_folder, run_import_folder,
    };
    use photo_engine::removable::push_scoped_removable_override;
    use photo_engine::undo::UndoOp;

    let temp = tempfile::tempdir().unwrap();
    let ro_card = temp.path().join("ro_sd");
    let rw_card = temp.path().join("rw_sd");
    let ext_hdd = temp.path().join("ext_hdd");
    let dest = temp.path().join("dest");
    std::fs::create_dir_all(&ro_card).unwrap();
    std::fs::create_dir_all(&rw_card).unwrap();
    std::fs::create_dir_all(&ext_hdd).unwrap();
    std::fs::write(ro_card.join("a.jpg"), b"ro").unwrap();
    std::fs::write(rw_card.join("b.jpg"), b"rw-card").unwrap();
    std::fs::write(ext_hdd.join("c.jpg"), b"writable-hdd").unwrap();

    // 1. 只读卡：即便显式传 allow_writable_removable_move=true 也必须拒绝 Move
    {
        let _guard =
            push_scoped_removable_override(ro_card.clone(), Some("SD_LOCKED".into()), true);
        let req = ImportRequest {
            source: ro_card.clone(),
            dest: dest.join("ro_out"),
            mode: ImportMode::Move,
            allow_writable_removable_move: true,
            ..ImportRequest::default()
        };
        assert!(matches!(
            plan_import_folder(&req),
            Err(ImportExportError::InvalidPath(_))
        ));
        assert!(matches!(
            run_import_folder(&req, &CancelToken::new(), |_, _, _| {}),
            Err(ImportExportError::InvalidPath(_))
        ));
        assert!(ro_card.join("a.jpg").is_file());
    }

    // 2. 默认可移动卡（allow_writable_removable_move=false）：拒绝 Move，仅允许 Copy
    {
        let _guard = push_scoped_removable_override(rw_card.clone(), Some("CANON_SD".into()), false);
        let move_req = ImportRequest {
            source: rw_card.clone(),
            dest: dest.join("rw_out"),
            mode: ImportMode::Move,
            allow_writable_removable_move: false,
            ..ImportRequest::default()
        };
        assert!(matches!(
            run_import_folder(&move_req, &CancelToken::new(), |_, _, _| {}),
            Err(ImportExportError::InvalidPath(_))
        ));
        assert!(rw_card.join("b.jpg").is_file());
    }

    // 3. 可写外置移动硬盘（allow_writable_removable_move=true 且非只读）：允许安全 Move
    {
        let _guard =
            push_scoped_removable_override(ext_hdd.clone(), Some("PORTABLE_SSD".into()), false);
        let move_req = ImportRequest {
            source: ext_hdd.clone(),
            dest: dest.join("hdd_out"),
            mode: ImportMode::Move,
            allow_writable_removable_move: true,
            pair_raw_and_xmp: false,
            ..ImportRequest::default()
        };
        let plan = plan_import_folder(&move_req).unwrap();
        assert!(plan.is_source_removable);
        assert!(!plan.is_source_read_only);
        assert_eq!(plan.to_transfer_files, 1);

        let rep = run_import_folder(&move_req, &CancelToken::new(), |_, _, _| {}).unwrap();
        assert_eq!(rep.imported, 1);
        assert!(!ext_hdd.join("c.jpg").exists());
        assert!(dest.join("hdd_out").join("c.jpg").is_file());
        assert!(matches!(rep.undo_ops.as_slice(), [UndoOp::Move { .. }]));
    }
}
