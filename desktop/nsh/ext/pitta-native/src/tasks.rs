//! 任务板桥：在引擎线程持有唯一的 `TaskService`，向 TSX 暴露任务快照、commit 队列 drain 与目录扫描驱动。
//! 只使用 pitta-tasks 的公开接口：`TaskBoard`、`TaskService`、`TaskRunner`、`TaskKey` 与 scan 模块。
//!
//! # 默认执行器 `NshRunner`
//!
//! 用 nsh 的任务设施实现 `TaskRunner`：
//! - `run_blocking` → `nsh_core::prelude::blocking`（阻塞线程池），执行 `BlockingJob`；
//! - `run_async` → `nsh_core::prelude::background`（异步运行时线程），驱动 `AsyncJob` 的 future；
//! - `set_timeout` / `set_interval` → `nsh_core::prelude::set_timeout` / `set_interval`；
//! - `on_engine` → `nsh_core::prelude::spawn`（引擎线程）；已在引擎线程（`engine_id()` 有值）时直接执行。
//!
//! # 世代同步
//!
//! pitta-state 的 `StateStore::commit_from_task` 只接受其最小世代表上的当前世代。
//! 任务启动后用 `TaskService::sync_generation` 把任务板世代同步给 store，
//! 任务线程入队的 commit 在引擎线程 drain 时落地。
//!
//! # 任务桥方法（`TaskApi`）
//!
//! - `tasks()` → `{ active: [...] }`。
//! - `history()` → `{ tasks: [...] }`（活动任务在前，已完成任务按完成时间倒序，上限 100 条）。
//! - `drainCommits()` → `{ drained, pending }`：引擎线程 drain commit 并执行收尾队列。
//! - `openDirectory({ path, recursive?, skipRaw? })` → `{ ok, generation, recursive, skipRaw }`。
//! - `rescan()` → `{ ok, generation }`；未打开目录返回 `{ ok: false, error }`。
//! - `closeDirectory()` → `{ ok: true }`。
//! - `buildThumbnails()` → `{ ok, generation }`。
//! - `cancel(key)` → `{ ok: true, cancelled }`。
//! - `deleteSelected()` → `{ ok, generation, count }`：选中照片移至回收站并登记撤销日志。
//! - `copySelected({ dest, onConflict? })` 与 `moveSelected({ dest, onConflict? })` → `{ ok, generation, count }`。
//! - `renameSelected({ template })` → `{ ok, generation, count }`。
//! - `scanImportSource(dir, recursive)` → 无 500 截断只读预览扫描（RAW+JPG+XMP 成组、真 EXIF 拍摄日期分桶、L1 账本判重、零写卡缓存缩略图命中）。
//! - `importThumbs({ paths })` → `<config_dir>/import-thumbs` 零写卡缩略图生成与读取。
//! - `planImport({ source, dest?, mode?, subdirRule?, template?, skipDuplicates?, pairRawAndXmp?, selectedPaths?, recursive? })` → 导入前空间/冲突/去重预检。
//! - `importFolder({ source, dest?, template?, onConflict?, recursive?, mode?, subdirRule?, selectedPaths?, skipDuplicates?, pairRawAndXmp?, autoOpenDestination?, autoRecognize? })` → `{ ok, generation, source, dest, recursive, onConflict }`。
//! - `ingestInPlace({ dirs, recursive?, addToFavorites?, autoRecognize? })` → 本地硬盘单/多目录原片不搬家原地入库并同步 `global.db`。
//! - `exportFolder({ dest, scope?, format?, quality?, longEdge?, template? })` → `{ ok, generation, count, scope, format }`。
//!
//! 文件操作结果（成功与失败）都经 commit 队列写回：状态栏消息、失败 toast 与需要重算的域。

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use pitta_tasks::scan::{
    GRID_THUMB_SIZE, ScanRequest, ScanTaskError, default_thumb_cache_dir,
    scan_directory_cancellable,
};
use pitta_tasks::{
    AsyncJob, BlockingJob, DedupeKey, Generation, TaskBoard, TaskKey, TaskRunner, TaskService,
    TaskContext as _, TaskSnapshot,
};
use pitta_state::{Applied, RevisionDomain, ToastKind};

use crate::state::{
    EngineWakeHub, clear_dimension_cache, clear_histogram_cache, current_wake_hub,
    ensure_absolute_path, invalidate_thumb_count_cache, with_store,
};

/// 宿主内真实任务执行器：阻塞线程、异步运行时与定时器全部走 nsh 任务设施。
pub struct NshRunner;

impl NshRunner {
    /// 把闭包送到引擎线程：已在引擎线程直接执行，否则交给 `spawn`。
    fn dispatch_engine(f: Box<dyn FnOnce() + Send + 'static>) {
        if nsh_core::element::engine_id().is_some() {
            f();
        } else {
            // 非引擎线程（如单元测试线程）没有 nsh 响应式运行时，直接执行。
            f();
        }
    }

    /// nsh 响应式运行时可用时（引擎线程带 executor）才走 nsh 定时器；
    /// 否则（测试线程或已经脱离运行时的场景）退化为直接丢弃定时回调。
    fn safe_timer(delay: Duration, f: impl FnOnce() + 'static) {
        if nsh_core::element::engine_id().is_some() {
            let _ = nsh_core::prelude::set_timeout(delay, f);
        }
    }
}

impl TaskRunner for NshRunner {
    fn run_blocking(&self, _key: TaskKey, _generation: Generation, job: BlockingJob) {
        if nsh_core::element::engine_id().is_some() {
            // 阻塞线程池：扫描、缩略图等 CPU/IO 重活。
            let _ = nsh_core::prelude::blocking(move || {
                job.run();
            });
        } else {
            // 非引擎线程没有 nsh 运行时：退化为操作系统线程。
            let _ = std::thread::Builder::new()
                .name("pitta-blocking".to_owned())
                .spawn(move || job.run());
        }
    }

    fn run_async(&self, _key: TaskKey, _generation: Generation, job: AsyncJob) {
        if nsh_core::element::engine_id().is_some() {
            // 异步运行时线程：驱动 AsyncJob 的 future 到结束。
            let _ = nsh_core::prelude::background(async move {
                let _ = job.into_future().await;
            });
        } else {
            // 非引擎线程没有 nsh 运行时：用标准线程轮询驱动 future。
            let _ = std::thread::Builder::new()
                .name("pitta-async".to_owned())
                .spawn(move || {
                    poll_async_job(job);
                });
        }
    }

    fn set_timeout(
        &self,
        _key: TaskKey,
        _generation: Generation,
        delay: Duration,
        _dedupe: Option<DedupeKey>,
    ) {
        // 去抖延迟由调用方按 key/generation 在 StateStore 侧校验；定时器本身走 nsh。
        Self::safe_timer(delay, || {});
    }

    fn set_interval(&self, _key: TaskKey, _generation: Generation, period: Duration) {
        // 周期回调由调用方按 key/generation 在 StateStore 侧校验；定时器本身走 nsh。
        if nsh_core::element::engine_id().is_some() {
            let _ = nsh_core::prelude::set_interval(period, || {});
        }
    }

    fn on_engine(&self, f: Box<dyn FnOnce() + Send + 'static>) {
        Self::dispatch_engine(f);
    }
}

type FinishQueue = Arc<parking_lot::Mutex<Vec<FinishRequest>>>;

/// 当前活动缩略图调度器槽位：供 `TaskApi.prioritizeThumbRange` 向运行中的 `ThumbnailScheduler` 推送视口高优队列。
struct ActiveThumbScheduler {
    generation: Generation,
    scheduler: Option<photo_engine::thumbnail_scheduler::ThumbnailScheduler>,
    pending_viewport: Option<Vec<photo_domain::SourceFile>>,
}

type ThumbSchedulerSlot = Arc<parking_lot::Mutex<Option<ActiveThumbScheduler>>>;

thread_local! {
    /// 宿主进程内唯一的 TaskService，绑定在引擎线程（与 STORE 同线程）。
    static SERVICE: RefCell<Option<Arc<TaskService>>> = const { RefCell::new(None) };
    /// 与当前引擎线程 TaskService 配对的收尾队列，避免多线程测试间串队误结束任务。
    static FINISH_QUEUE: RefCell<Option<FinishQueue>> = const { RefCell::new(None) };
    /// 与当前引擎线程配对的活动缩略图调度器槽位。
    static THUMB_SCHEDULER: RefCell<Option<ThumbSchedulerSlot>> = const { RefCell::new(None) };
    /// 当前引擎线程在可移动/相机卡介质上执行高优读取（如批量 AI 识别）的活跃计数。
    static REMOVABLE_IO_BUSY: RefCell<Option<Arc<std::sync::atomic::AtomicUsize>>> =
        const { RefCell::new(None) };
    /// 当前后台增量 EXIF 提取与全局索引同步任务的取消令牌。
    static EXIF_CANCEL: RefCell<Arc<std::sync::atomic::AtomicBool>> =
        RefCell::new(Arc::new(std::sync::atomic::AtomicBool::new(false)));
    /// 导入或原地入库触发目标目录扫描后，待紧随其后的 `TaskKey::Scan` 成功时自动拉起批量鸟种识别的目标目录挂钩。
    static PENDING_AUTO_RECOGNIZE_DIR: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
    /// 导入或原地入库触发目标目录扫描后，待 `TaskKey::Scan` 成功时派发的 `import.completed` 事件钩子载荷。
    static PENDING_IMPORT_COMPLETED_EVENT: RefCell<Option<crate::plugins::ImportCompletedPayload>> =
        const { RefCell::new(None) };
}

fn set_pending_auto_recognize_dir(dir: Option<std::path::PathBuf>) {
    PENDING_AUTO_RECOGNIZE_DIR.with(|slot| {
        *slot.borrow_mut() = dir;
    });
}

fn take_pending_auto_recognize_for_current_dir() -> bool {
    let pending = PENDING_AUTO_RECOGNIZE_DIR.with(|slot| slot.borrow_mut().take());
    let Some(expected) = pending else {
        return false;
    };
    with_store(|store| {
        store.read(|s| {
            s.current_dir
                .as_deref()
                .is_some_and(|cur| is_same_dir_path(cur, &expected))
        })
    })
}

fn set_pending_import_completed_event(payload: Option<crate::plugins::ImportCompletedPayload>) {
    PENDING_IMPORT_COMPLETED_EVENT.with(|slot| {
        *slot.borrow_mut() = payload;
    });
}

fn take_pending_import_completed_event() -> Option<crate::plugins::ImportCompletedPayload> {
    PENDING_IMPORT_COMPLETED_EVENT.with(|slot| slot.borrow_mut().take())
}

/// 解析导入账本（`import_ledger.db`）与零写卡缩略图缓存（`import-thumbs`）所在的配置目录：
/// 优先跟随 `State::config_path_override`（测试隔离），次选 `PHOTO_CONFIG_DIR` / `XDG_CONFIG_HOME` 或生产 `photo_config::config_dir()`。
fn resolve_import_config_dir() -> Option<std::path::PathBuf> {
    if let Some(override_dir) = with_store(|store| {
        store.read(|s| {
            s.config_path_override
                .as_ref()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        })
    }) {
        return Some(override_dir);
    }
    let has_env_override = std::env::var_os("PHOTO_CONFIG_DIR").is_some_and(|v| !v.is_empty())
        || std::env::var_os("XDG_CONFIG_HOME").is_some_and(|v| !v.is_empty());
    if cfg!(test) && !has_env_override {
        return Some(
            std::env::temp_dir()
                .join(format!("pitta-native-test-import-cfg-{}", std::process::id())),
        );
    }
    photo_config::config_dir().ok()
}

const EXIF_TASK_KEY_NAME: &str = "exif_enrich";

fn exif_task_key() -> TaskKey {
    TaskKey::PluginJob(EXIF_TASK_KEY_NAME.to_owned())
}

fn reset_exif_cancel() -> Arc<std::sync::atomic::AtomicBool> {
    let next = Arc::new(std::sync::atomic::AtomicBool::new(false));
    EXIF_CANCEL.with(|slot| {
        let prev = std::mem::replace(&mut *slot.borrow_mut(), Arc::clone(&next));
        prev.store(true, std::sync::atomic::Ordering::Release);
    });
    next
}

fn cancel_exif_task() {
    EXIF_CANCEL.with(|slot| {
        slot.borrow().store(true, std::sync::atomic::Ordering::Release);
    });
}

fn current_thumb_scheduler_slot() -> ThumbSchedulerSlot {
    THUMB_SCHEDULER.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Arc::new(parking_lot::Mutex::new(None)))
            .clone()
    })
}

fn clear_thumb_scheduler_slot() {
    *current_thumb_scheduler_slot().lock() = None;
}

fn current_removable_io_busy() -> Arc<std::sync::atomic::AtomicUsize> {
    REMOVABLE_IO_BUSY.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Arc::new(std::sync::atomic::AtomicUsize::new(0)))
            .clone()
    })
}

/// 可移动/相机卡介质上的高优 I/O 守卫（例如批量 AI 识别）：
/// 进入时暂停后台低优先级缩略图队列并递增活跃计数，退出且计数归零时自动恢复。
struct RemovableIoPriorityGuard {
    active: bool,
    busy: Arc<std::sync::atomic::AtomicUsize>,
    scheduler_slot: ThumbSchedulerSlot,
}

impl RemovableIoPriorityGuard {
    fn enter(
        is_removable: bool,
        busy: Arc<std::sync::atomic::AtomicUsize>,
        scheduler_slot: ThumbSchedulerSlot,
    ) -> Self {
        if !is_removable {
            return Self {
                active: false,
                busy,
                scheduler_slot,
            };
        }
        busy.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Some(sched) = scheduler_slot
            .lock()
            .as_ref()
            .and_then(|active| active.scheduler.as_ref())
        {
            sched.set_background_paused(true);
        }
        Self {
            active: true,
            busy,
            scheduler_slot,
        }
    }
}

impl Drop for RemovableIoPriorityGuard {
    fn drop(&mut self) {
        if self.active && self.busy.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1
            && let Some(sched) = self
                .scheduler_slot
                .lock()
                .as_ref()
                .and_then(|active| active.scheduler.as_ref())
        {
            sched.set_background_paused(false);
        }
    }
}

/// 在无 nsh 运行时时用一个标准线程轮询驱动异步任务（测试与独立调用用）。
fn poll_async_job(job: AsyncJob) {
    use std::task::{Context, Poll, Waker};
    let mut fut = job.into_future();
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(()) => break,
            Poll::Pending => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}


/// 在引擎线程上借用宿主 TaskService，首次调用时创建并绑定到同一个 StateStore。
pub fn with_service<R>(f: impl FnOnce(&Arc<TaskService>) -> R) -> R {
    // 先克隆出 Arc 并释放 RefCell 借用，允许 f 内部再次调用 with_service。
    let service = SERVICE.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| {
                let board = TaskBoard::new();
                with_store(|store| TaskService::new(board, Arc::new(NshRunner), store.clone()))
            })
            .clone()
    });
    f(&service)
}


/// 导入或原地入库成功完成后的引擎线程后续动作（自动打开/重扫目标目录 + 可选扫描后自动识鸟 + 派发 `import.completed` 钩子）。
#[derive(Debug, Clone)]
struct PostImportAction {
    source: &'static str,
    dest: std::path::PathBuf,
    auto_open_destination: bool,
    auto_recognize: bool,
    open_recursive: bool,
    imported_paths: Vec<std::path::PathBuf>,
}

/// 任务线程登记、引擎线程执行的收尾请求（先 drain commit，再把任务置终态）。
#[derive(Debug, Clone)]
struct FinishRequest {
    key: TaskKey,
    generation: Generation,
    state: pitta_tasks::TaskState,
    needs_rescan: bool,
    force_rescan: bool,
    post_import: Option<PostImportAction>,
}

impl FinishRequest {
    fn from(ctx: &Arc<pitta_tasks::TaskHandle>, state: pitta_tasks::TaskState) -> Self {
        Self {
            key: ctx.task_key().clone(),
            generation: ctx.generation_value(),
            state,
            needs_rescan: false,
            force_rescan: false,
            post_import: None,
        }
    }

    fn with_rescan(mut self, needs_rescan: bool) -> Self {
        self.needs_rescan = needs_rescan;
        self
    }

    fn with_force_rescan(mut self, force_rescan: bool) -> Self {
        self.force_rescan = force_rescan;
        self
    }

    fn with_post_import(mut self, action: Option<PostImportAction>) -> Self {
        self.post_import = action;
        self
    }
}

/// 当前引擎线程 TaskService 对应的收尾请求队列。
fn current_finish_queue() -> FinishQueue {
    FINISH_QUEUE.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Arc::new(parking_lot::Mutex::new(Vec::new())))
            .clone()
    })
}

/// 任务线程入队一条 commit 并立即唤醒当前引擎线程上的 `StateSubscription`。
fn commit_and_wake(
    wake_hub: &EngineWakeHub,
    ctx: &pitta_tasks::TaskHandle,
    f: impl FnOnce(&mut pitta_state::State) -> Applied + Send + 'static,
) {
    ctx.commit(f);
    wake_hub.notify_commits();
}

/// 任务线程入队一条不随任务取消或换代丢弃的 commit（专用于已落盘文件变更的 `UndoOp` 入账）并唤醒引擎线程。
fn commit_unconditional_and_wake(
    wake_hub: &EngineWakeHub,
    ctx: &pitta_tasks::TaskHandle,
    f: impl FnOnce(&mut pitta_state::State) -> Applied + Send + 'static,
) {
    ctx.commit_unconditional(f);
    wake_hub.notify_commits();
}

/// 统一取消所有与当前打开目录绑定的后台任务（切换目录、重扫、关闭目录时共用）。
fn cancel_directory_bound_tasks(service: &Arc<TaskService>, cancel_scan: bool) -> bool {
    let mut cancelled_any = false;
    if cancel_scan {
        cancelled_any |= service.cancel(&TaskKey::Scan);
    }
    for key in [
        TaskKey::Thumb,
        exif_task_key(),
        TaskKey::Recognize,
        TaskKey::RegionRecognize,
        TaskKey::Semantic,
        TaskKey::Denoise,
        TaskKey::Tag,
        TaskKey::MediaPreview,
    ] {
        cancelled_any |= service.cancel(&key);
    }
    cancelled_any
}

/// 任务线程向所属引擎线程登记收尾请求并立即唤醒引擎线程执行 drain 与收尾。
fn finish_on_engine(queue: &FinishQueue, wake_hub: &EngineWakeHub, request: FinishRequest) {
    queue.lock().push(request);
    wake_hub.notify_commits();
}

/// 在引擎线程上发射 `Tasks` 域事件，驱动活动任务计数与状态栏即时刷新（无需 100ms 轮询）。
fn notify_tasks_domain() {
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::System, |_| {
            ((), Applied::domain(RevisionDomain::Tasks))
        });
    });
}

/// 引擎线程便捷入口：供 `StateSubscription` 被 commit 唤醒时立即执行一轮 drain 与收尾。
pub(crate) fn drain_on_engine() -> usize {
    with_service(process_engine_turn)
}

/// 在引擎线程（或测试线程）执行一轮：先快照已登记的收尾请求，再 drain commit，最后把快照中的任务置终态。
///
/// 顺序不变式（happens-before）：后台线程总是先 `ctx.commit(...)` 再 `finish_on_engine(...)`。
/// 因此在 `drain_commits()` 之前先取出 `FINISH_QUEUE` 快照，可保证快照内每个 `FinishRequest`
/// 之前入队的全部 `CommitRequest` 一定先于 `service.finish(..., clear=true)` 落盘，
/// 绝不会因在 `drain_commits()` 之后才落队的 `FinishRequest` 提前清掉任务世代而丢弃 commit。
fn process_engine_turn(service: &Arc<TaskService>) -> usize {
    let requests = std::mem::take(&mut *current_finish_queue().lock());
    let drained = service.drain_commits();
    let host_drained = with_store(|store| crate::host_library::drain_pending_host_actions(store));
    let drained = drained + host_drained;
    let mut scan_succeeded = false;
    let mut any_finished = false;
    let mut rescan_after_finish = false;
    let mut post_import_action: Option<PostImportAction> = None;
    for req in requests {
        if req.force_rescan && req.needs_rescan {
            rescan_after_finish = true;
        }
        if service.board().is_current(&req.key, req.generation) {
            let finished = service.finish(&req.key, req.generation, req.state, true);
            if finished {
                any_finished = true;
                if req.key == TaskKey::Scan
                    && req.state == pitta_tasks::TaskState::Succeeded
                {
                    scan_succeeded = true;
                } else if req.state == pitta_tasks::TaskState::Succeeded {
                    if let Some(action) = req.post_import {
                        post_import_action = Some(action);
                    } else if req.needs_rescan {
                        rescan_after_finish = true;
                    }
                }
            }
        }
    }
    let mut thumb_started = false;
    if scan_succeeded {
        let has_items = with_store(|store| store.read(|s| !s.items.is_empty()));
        if has_items {
            thumb_started = start_thumb_task(service).is_some();
        }
        start_exif_and_global_sync_task(service);
        if take_pending_auto_recognize_for_current_dir() && has_items {
            let _ = TaskApi::recognize_all(false);
        }
        if let Some(import_event) = take_pending_import_completed_event() {
            let _ = crate::plugins::dispatch_import_completed(&import_event);
        }
    }
    if let Some(action) = post_import_action {
        let import_event = crate::plugins::ImportCompletedPayload {
            source: action.source.to_owned(),
            destination_dir: action.dest.to_string_lossy().to_string(),
            imported_count: action.imported_paths.len(),
            imported_paths: action
                .imported_paths
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect(),
        };
        let (current_dir, cur_recursive) =
            with_store(|store| store.read(|s| (s.current_dir.clone(), s.scan_recursive)));
        let same_as_current = current_dir
            .as_deref()
            .is_some_and(|cur| is_same_dir_path(cur, &action.dest));
        let dest_in_current = current_dir
            .as_deref()
            .is_some_and(|cur| is_dest_inside_source(cur, &action.dest));
        if action.auto_open_destination {
            set_pending_import_completed_event(Some(import_event));
            if !same_as_current {
                set_pending_auto_recognize_dir(
                    action.auto_recognize.then(|| action.dest.clone()),
                );
                let _ = start_scan(
                    action.dest.to_string_lossy().to_string(),
                    action.open_recursive,
                    None,
                );
                thumb_started = true;
            } else {
                set_pending_auto_recognize_dir(
                    action.auto_recognize.then(|| action.dest.clone()),
                );
                if action.open_recursive && !cur_recursive {
                    let _ = start_scan(action.dest.to_string_lossy().to_string(), true, None);
                } else {
                    let _ = TaskApi::rescan();
                }
                thumb_started = true;
            }
        } else if dest_in_current {
            set_pending_import_completed_event(Some(import_event));
            set_pending_auto_recognize_dir(action.auto_recognize.then_some(current_dir).flatten());
            let _ = TaskApi::rescan();
            thumb_started = true;
        } else {
            // 未触发目录重扫（例如未勾选自动打开目标目录）：直接派发 `import.completed` 钩子，
            // 让订阅插件（如 SigLIP 2）立即在后台对新导入文件做增量全图索引。
            let _ = crate::plugins::dispatch_import_completed(&import_event);
        }
    } else if !scan_succeeded
        && rescan_after_finish
        && with_store(|store| store.read(|s| s.current_dir.is_some()))
    {
        let _ = TaskApi::rescan();
        thumb_started = true;
    }
    // 任一任务落终态后（且未由 start_thumb_task 另发 Tasks 事件），通知订阅者活动任务数已更新。
    if any_finished && !thumb_started {
        notify_tasks_domain();
    }
    drained
}

/// 宿主任务板桥。
///
/// 读取任务板的活动任务快照，在引擎线程执行 commit 队列的 drain，并驱动目录扫描与缩略图任务。
#[module]
pub struct TaskApi;

#[module]
impl TaskApi {
    /// 读取活动任务快照：`{ active: [ { key, generation, running, done, total, current, fraction, state, startedAt?, finishedAt? } ] }`。
    pub fn tasks() -> JsonValue {
        with_service(|service| tasks_json(&service.board().active_snapshots()))
    }

    /// 读取任务历史快照：`{ tasks: [...] }`（活动任务在前，已完成任务倒序，上限 100 条）。
    pub fn history() -> JsonValue {
        with_service(|service| tasks_history_json(&service.history_snapshots()))
    }

    /// 在引擎线程上执行 commit 队列的 drain，返回本次执行的写回条数与剩余条数。
    /// pitta-tasks 的 `TaskHandle::commit` 只入队，真正写入状态必须由本方法在引擎线程触发。
    pub fn drain_commits() -> JsonValue {
        with_service(|service| {
            let drained = process_engine_turn(service);
            let mut out = serde_json::Map::new();
            out.insert("drained".into(), JsonValue::from(drained as u64));
            out.insert("pending".into(), JsonValue::from(service.pending_commits() as u64));
            JsonValue::Object(out)
        })
    }

    /// 打开并扫描目录（真实任务）：`{ path, recursive?, skipRaw?, recordRecent? }` → `{ ok, generation, recursive, skipRaw }`。
    /// 扫描在 nsh 阻塞线程池执行；结果经 `commit_from_task` 写回 items 与 folder_db。
    pub fn open_directory(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let Some(path) = parsed.get("path").and_then(JsonValue::as_str) else {
            return error_json("缺少 path".to_owned());
        };
        let recursive = parsed
            .get("recursive")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let skip_raw = parsed.get("skipRaw").and_then(JsonValue::as_bool);
        let record_recent = parsed
            .get("recordRecent")
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        start_scan_internal(path.to_owned(), recursive, skip_raw, true, record_recent, false)
    }

    /// 重扫当前目录（真实任务）：`{}` → `{ ok, generation }`。
    /// 未打开目录时返回 `{ ok: false, error }`。同目录重扫期间保留当前清单与选中态，扫描落地时按 `primary_path` 映射保留选中照片。
    pub fn rescan() -> JsonValue {
        let dir = with_store(|store| store.read(|s| s.current_dir.clone()));
        let Some(dir) = dir else {
            return error_json("未打开目录".to_owned());
        };
        clear_histogram_cache();
        clear_dimension_cache();
        let recursive = with_store(|store| store.read(|s| s.scan_recursive));
        let skip_raw = with_store(|store| store.read(|s| s.scan_skip_raw));
        start_scan_internal(
            dir.to_string_lossy().to_string(),
            recursive,
            Some(skip_raw),
            false,
            false,
            true,
        )
    }

    /// 关闭目录：取消活动扫描、缩略图、识别、语义向量、降噪、打标与 EXIF 提取等全部目录绑定任务，清空当前目录与清单。
    pub fn close_directory() -> JsonValue {
        set_pending_auto_recognize_dir(None);
        set_pending_import_completed_event(None);
        clear_thumb_scheduler_slot();
        cancel_exif_task();
        let cancelled_any = with_service(|service| {
            let cancelled = cancel_directory_bound_tasks(service, true);
            let _ = service.drain_commits();
            cancelled
        });
        photo_engine::exif::shutdown_provider();
        invalidate_thumb_count_cache();
        with_store(|store| {
            store.apply_command(pitta_state::Command::CloseDirectory);
        });
        if cancelled_any {
            notify_tasks_domain();
        }
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        JsonValue::Object(out)
    }

    /// 把选中照片移至回收站（真实任务）：`{}` → `{ ok, generation, count }`。
    /// 撤销日志随之登记，Ctrl+Z 可恢复。没有选中时返回 `{ ok: false, error }`。
    pub fn delete_selected() -> JsonValue {
        delete_selected_with_request("{}")
    }

    /// 把待确认的插件回收站请求（仅 `pending_plugin_trash.paths`）移至回收站。
    /// 绝不读取或删除网格当前选中项。
    pub fn trash_pending_plugin_paths() -> JsonValue {
        let (pending, folder_db, global_db) = with_store(|store| {
            store.apply(|state| {
                let taken = state.take_pending_plugin_trash();
                let applied = if taken.is_some() {
                    pitta_state::Applied::domain(RevisionDomain::View)
                } else {
                    pitta_state::Applied::none()
                };
                (
                    (taken, state.folder_db.clone(), state.global_db.clone()),
                    applied,
                )
            })
        });
        let Some(pending) = pending else {
            return error_json("没有待确认的插件回收站请求".to_owned());
        };
        let paths: Vec<String> = pending
            .paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if paths.is_empty() {
            return error_json("插件回收站请求路径为空".to_owned());
        }
        let count = paths.len();
        let finish_queue = current_finish_queue();
        let wake_hub = current_wake_hub();
        with_service(|service| {
            let started = service.start_blocking(
                TaskKey::PluginTrash,
                Some("plugin_trash".to_owned().into()),
                move |ctx| {
                    let cancel = ctx.cancel_token();
                    let result = pitta_tasks::delete_to_trash_with_dbs(
                        None,
                        &paths,
                        folder_db.as_ref(),
                        global_db.as_ref(),
                        cancel.flag(),
                    );
                    run_file_op_finish(&finish_queue, &wake_hub, ctx, result, "插件移至回收站", true);
                },
            );
            match started.record() {
                Some(record) => {
                    service.sync_generation(&TaskKey::PluginTrash);
                    notify_tasks_domain();
                    let mut out = serde_json::Map::new();
                    out.insert("ok".into(), JsonValue::from(true));
                    out.insert("generation".into(), JsonValue::from(record.generation.get()));
                    out.insert("count".into(), JsonValue::from(count as u64));
                    out.insert("pluginId".into(), JsonValue::from(pending.plugin_id.as_str()));
                    JsonValue::Object(out)
                }
                None => error_json("插件回收站任务未启动".to_owned()),
            }
        })
    }

    /// 异步扫描任意导入源目录（SD 卡/外置目录）并返回无截断分组预览列表，绝不向源目录写 `.pt/`，也不修改宿主 `currentDir`。
    pub async fn scan_import_source(dir: String, recursive: bool) -> JsonValue {
        let cfg_dir = resolve_import_config_dir();
        crate::quick_identify::run_off_thread(move || {
            scan_import_source_impl(dir, recursive, cfg_dir)
        })
        .await
    }

    /// 异步零写卡生成或读取导入预览缩略图：`{ paths: string[] }` → `{ ok: true, thumbs: { "<path>": "<thumb_uri>" | null } }`。
    /// 缓存统一落入 `<config_dir>/import-thumbs`，绝不向源盘创建 `.pt/`；视频或不支持格式安全跳过返回 `null`。
    pub async fn import_thumbs(request: String) -> JsonValue {
        let cfg_dir = resolve_import_config_dir();
        crate::quick_identify::run_off_thread(move || import_thumbs_impl(request, cfg_dir)).await
    }

    /// 异步导入前只读预检：`{ source, dest?, mode?, subdirRule?, template?, skipDuplicates?, pairRawAndXmp?, selectedPaths?, recursive? }`。
    /// 不创建目标目录，不向源卡写 `.pt/`，实时返回待传输组数/文件数、去重数、冲突数、磁盘空间与目标路径示例。
    pub async fn plan_import(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let req = match build_import_request_from_json(&parsed) {
            Ok((req, _meta)) => req,
            Err(err) => return error_json(err),
        };
        crate::quick_identify::run_off_thread(move || plan_import_from_req(req)).await
    }

    /// 对选中照片运行内置进程内 `bird-pose-tagger`（`photo-plugin-vision --mode tagger`）。
    pub fn run_pose_tagger_selected() -> JsonValue {
        if !crate::plugins::is_plugin_enabled("pitta.bundled.bird-pose-tagger") {
            return error_json("鸟类姿态标签插件已禁用".to_owned());
        }
        let (scan_gen, targets): (u64, Vec<(usize, String, bool, Option<[f32; 4]>)>) =
            with_store(|store| {
                store.read(|s| {
                    let list = s
                        .selected_indices
                        .iter()
                        .filter_map(|&idx| {
                            let meta = s.items.get(idx)?;
                            if meta.is_non_image() {
                                return None;
                            }
                            let is_bird = meta.taxon_name.is_some() || !meta.subjects.is_empty();
                            let bbox = meta
                                .subjects
                                .first()
                                .map(|sub| [sub.bbox.x1, sub.bbox.y1, sub.bbox.x2, sub.bbox.y2])
                                .or_else(|| meta.taxon_bbox.map(|b| [b.x1, b.y1, b.x2, b.y2]));
                            Some((idx, meta.primary_path.clone(), is_bird, bbox))
                        })
                        .collect();
                    (s.scan_generation, list)
                })
            });
        if targets.is_empty() {
            return error_json("请先选择需要打标签的照片".to_owned());
        }
        let count = targets.len();
        let finish_queue = current_finish_queue();
        let wake_hub = current_wake_hub();
        with_service(|service| {
            let started = service.start_blocking(
                TaskKey::Tag,
                Some("pose_tag".to_owned().into()),
                move |ctx| {
                    let cancel = ctx.cancel_token();
                    let mut updates: Vec<(String, Vec<photo_domain::PhotoTag>)> = Vec::new();
                    let mut tagged_count = 0usize;
                    let mut first_err: Option<String> = None;
                    for (_idx, path, is_bird, bbox) in &targets {
                        if cancel.is_cancelled() {
                            break;
                        }
                        match crate::builtin_plugins::run_builtin_pose_tagger_on_path(
                            std::path::Path::new(path),
                            *is_bird,
                            *bbox,
                        ) {
                            Ok(val) => {
                                if let Some(arr) = val.get("tags").and_then(JsonValue::as_array) {
                                    let tags: Vec<photo_domain::PhotoTag> = arr
                                        .iter()
                                        .filter_map(|t| serde_json::from_value(t.clone()).ok())
                                        .collect();
                                    if !tags.is_empty() {
                                        tagged_count += 1;
                                        updates.push((path.clone(), tags));
                                    }
                                }
                            }
                            Err(err) => {
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    let err_msg = first_err.clone();
                    commit_and_wake(&wake_hub, &ctx, move |state| {
                        if state.scan_generation != scan_gen {
                            return pitta_state::Applied::none();
                        }
                        for (path, tags) in &updates {
                            if let Some(meta) =
                                state.items.iter_mut().find(|m| m.primary_path == *path)
                            {
                                meta.auto_tags = tags.clone();
                            }
                        }
                        let msg = if let Some(err) = err_msg.as_deref() {
                            format!("姿态打标完成（命中 {tagged_count}/{count}），部分失败：{err}")
                        } else {
                            format!("姿态打标完成：命中 {tagged_count}/{count} 张")
                        };
                        state.set_status_message(msg.clone());
                        let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
                        applied.insert(RevisionDomain::Library);
                        applied.push_notice(pitta_state::Notice::Status { text: msg });
                        applied
                    });
                    finish_on_engine(
                        &finish_queue,
                        &wake_hub,
                        FinishRequest::from(&ctx, pitta_tasks::TaskState::Succeeded),
                    );
                },
            );
            match started.record() {
                Some(record) => {
                    service.sync_generation(&TaskKey::Tag);
                    notify_tasks_domain();
                    let mut out = serde_json::Map::new();
                    out.insert("ok".into(), JsonValue::from(true));
                    out.insert("generation".into(), JsonValue::from(record.generation.get()));
                    out.insert("count".into(), JsonValue::from(count as u64));
                    JsonValue::Object(out)
                }
                None => error_json("姿态打标任务未启动".to_owned()),
            }
        })
    }

    /// 批量复制（真实任务）：`{ dest, onConflict?, scope?, pairRaw? }` → `{ ok, generation, count }`。
    /// onConflict 为 skip、rename 或 overwrite，缺省 rename；scope 为 selected 或 visible，缺省 selected。
    pub fn copy_selected(request: String) -> JsonValue {
        batch_copy_move(request, false)
    }

    /// 批量移动（真实任务）：`{ dest, onConflict? }` → `{ ok, generation, count }`。
    pub fn move_selected(request: String) -> JsonValue {
        batch_copy_move(request, true)
    }

    /// 按模板批量重命名选中或可见照片（真实任务）：`{ template, scope? }` → `{ ok, generation, count }`。
    pub fn rename_selected(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let Some(template) = parsed.get("template").and_then(JsonValue::as_str) else {
            return error_json("缺少 template".to_owned());
        };
        if template.trim().is_empty() {
            return error_json("命名模板不能为空".to_owned());
        }
        let scope = parsed
            .get("scope")
            .and_then(JsonValue::as_str)
            .unwrap_or("selected");
        let (items, folder_db, global_db) = with_store(|store| {
            store.read(|s| {
                let indices: Vec<usize> = match scope {
                    "visible" | "filtered" => s.display_order.clone(),
                    _ => s.selected_indices.clone(),
                };
                let list: Vec<pitta_tasks::file_ops::RenameItem> = indices
                    .into_iter()
                    .filter_map(|i| s.items.get(i))
                    .map(|meta| pitta_tasks::file_ops::RenameItem {
                        capture: pitta_tasks::capture_of(meta),
                        species: meta.taxon_name.clone(),
                        camera: format_camera_string(
                            meta.camera_make.as_deref(),
                            meta.camera_model.as_deref(),
                        ),
                        date_taken: meta.date_taken.clone(),
                    })
                    .collect();
                (list, s.folder_db.clone(), s.global_db.clone())
            })
        });
        if items.is_empty() {
            let msg = if matches!(scope, "visible" | "filtered") {
                "当前可见范围内没有照片"
            } else {
                "没有选中的照片"
            };
            return error_json(msg.to_owned());
        }
        let count = items.len();
        let template = template.to_owned();
        let finish_queue = current_finish_queue();
        let wake_hub = current_wake_hub();
        with_service(|service| {
            let started = service.start_blocking(TaskKey::Rename, Some("rename".to_owned().into()), move |ctx| {
                let cancel = ctx.cancel_token();
                let result = pitta_tasks::file_ops::rename_by_template_with_meta_and_dbs(
                    &items,
                    &template,
                    folder_db.as_ref(),
                    global_db.as_ref(),
                    cancel.flag(),
                );
                run_file_op_finish(&finish_queue, &wake_hub, ctx, result, "重命名", true);
            });
            match started.record() {
                Some(record) => {
                    service.sync_generation(&TaskKey::Rename);
                    notify_tasks_domain();
                    let mut out = serde_json::Map::new();
                    out.insert("ok".into(), JsonValue::from(true));
                    out.insert("generation".into(), JsonValue::from(record.generation.get()));
                    out.insert("count".into(), JsonValue::from(count as u64));
                    JsonValue::Object(out)
                }
                None => error_json("重命名任务未启动".to_owned()),
            }
        })
    }

    /// 文件夹导入（真实任务）：`{ source, dest?, template?, onConflict?, recursive?, mode?, subdirRule?, selectedPaths?, skipDuplicates?, pairRawAndXmp?, autoOpenDestination?, autoRecognize? }`。
    /// `dest` 缺省使用当前打开的目录；两者均无时返回 `{ ok: false, error }`。
    pub fn import_folder(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let (req, meta) = match build_import_request_from_json(&parsed) {
            Ok(pair) => pair,
            Err(err) => return error_json(err),
        };
        let conflict_name = conflict_policy_name(req.on_conflict);
        let source_out = req.source.to_string_lossy().to_string();
        let dest_out = req.dest.to_string_lossy().to_string();
        let dest_for_finish = req.dest.clone();
        let recursive = req.recursive;
        let mode_for_cfg = req.mode;
        let subdir_for_cfg = req.subdir_rule;
        let template_for_cfg = req.template.clone();
        let skip_dup_for_cfg = req.skip_duplicates;
        let pair_raw_for_cfg = req.pair_raw_and_xmp;
        let auto_open_destination = meta.auto_open_destination;
        let auto_recognize = meta.auto_recognize;
        let finish_queue = current_finish_queue();
        let wake_hub = current_wake_hub();
        let global_db_for_migrate = with_store(|store| store.read(|s| s.global_db.clone()));
        with_service(|service| {
            let started = service.start_blocking(
                TaskKey::ImportRun,
                Some("import_folder".to_owned().into()),
                move |ctx| {
                    let cancel = ctx.cancel_token();
                    let ctx_prog = ctx.clone();
                    let outcome = pitta_tasks::run_import_folder(&req, &cancel, move |done, total, current| {
                        ctx_prog.progress(done, Some(total), Some(current));
                    });
                    match outcome {
                        Ok(report) => {
                            if !report.transferred_pairs.is_empty() {
                                let _ = crate::trip_checklist::migrate_removable_recognitions_to_dest(
                                    &report.transferred_pairs,
                                    global_db_for_migrate.as_ref(),
                                );
                            }
                            let summary = import_summary(&report);
                            let task_state = if report.cancelled {
                                pitta_tasks::TaskState::Cancelled
                            } else if report.failed > 0 && report.imported == 0 {
                                pitta_tasks::TaskState::Failed
                            } else {
                                pitta_tasks::TaskState::Succeeded
                            };
                            let first_err = report.errors.first().cloned();
                            let imported = report.imported;
                            let failed = report.failed;
                            let cancelled = report.cancelled;
                            let undo_ops = report.undo_ops;
                            let imported_paths = report.outputs;
                            let post_import = (task_state == pitta_tasks::TaskState::Succeeded
                                && imported > 0)
                                .then(|| PostImportAction {
                                    source: "import_folder",
                                    dest: dest_for_finish.clone(),
                                    auto_open_destination,
                                    auto_recognize,
                                    open_recursive: true,
                                    imported_paths,
                                });
                            if !undo_ops.is_empty() {
                                commit_unconditional_and_wake(&wake_hub, &ctx, move |state| {
                                    state.op_journal.record(undo_ops);
                                    Applied::none()
                                });
                            }
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                state.set_status_message(summary.clone());
                                let mut applied = Applied::domain(RevisionDomain::View);
                                applied.insert(RevisionDomain::Tasks);
                                if imported > 0 {
                                    applied.insert(RevisionDomain::Library);
                                }
                                applied.push_notice(pitta_state::Notice::Status {
                                    text: summary.clone(),
                                });
                                let toast = if failed > 0 {
                                    let text = match &first_err {
                                        Some(err) => format!("{summary}：{err}"),
                                        None => summary.clone(),
                                    };
                                    (ToastKind::Error, text, 4000)
                                } else if cancelled {
                                    (ToastKind::Warning, summary.clone(), 3000)
                                } else {
                                    (ToastKind::Success, summary.clone(), 3000)
                                };
                                applied.push_notice(pitta_state::Notice::Toast {
                                    kind: toast.0,
                                    text: toast.1,
                                    ttl_ms: toast.2,
                                });
                                applied
                            });
                            finish_on_engine(
                                &finish_queue,
                                &wake_hub,
                                FinishRequest::from(&ctx, task_state).with_post_import(post_import),
                            );
                        }
                        Err(err) => {
                            let is_cancelled = matches!(err, pitta_tasks::ImportExportError::Cancelled);
                            let msg = format!("导入失败：{err}");
                            let msg_commit = msg.clone();
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                state.set_status_message(msg_commit.clone());
                                let mut applied = Applied::domain(RevisionDomain::View);
                                applied.insert(RevisionDomain::Tasks);
                                applied.push_notice(pitta_state::Notice::Status {
                                    text: msg_commit.clone(),
                                });
                                applied.push_notice(pitta_state::Notice::Toast {
                                    kind: if is_cancelled { ToastKind::Warning } else { ToastKind::Error },
                                    text: msg_commit,
                                    ttl_ms: 4000,
                                });
                                applied
                            });
                            let task_state = if is_cancelled {
                                pitta_tasks::TaskState::Cancelled
                            } else {
                                pitta_tasks::TaskState::Failed
                            };
                            finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, task_state));
                        }
                    }
                },
            );
            match started.record() {
                Some(record) => {
                    service.sync_generation(&TaskKey::ImportRun);
                    with_store(|store| {
                        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                            state.app_config.import.record_destination(&dest_out);
                            state.app_config.import.mode = match mode_for_cfg {
                                pitta_tasks::import_export::ImportMode::Copy => {
                                    photo_config::ImportModeConfig::Copy
                                }
                                pitta_tasks::import_export::ImportMode::Move => {
                                    photo_config::ImportModeConfig::Move
                                }
                            };
                            if meta.has_explicit_subdir_rule {
                                state.app_config.import.subdir_rule =
                                    subdir_rule_to_import_config(subdir_for_cfg);
                            }
                            if meta.has_explicit_template && !template_for_cfg.trim().is_empty() {
                                state.app_config.import.name_template = template_for_cfg;
                            }
                            if meta.has_explicit_recursive {
                                state.app_config.import.recursive = recursive;
                            }
                            if meta.has_explicit_skip_duplicates {
                                state.app_config.import.skip_duplicates = skip_dup_for_cfg;
                            }
                            if meta.has_explicit_pair_raw {
                                state.app_config.import.pair_raw_and_xmp = pair_raw_for_cfg;
                            }
                            if meta.has_explicit_auto_open {
                                state.app_config.import.auto_open_destination =
                                    auto_open_destination;
                            }
                            if meta.has_explicit_auto_recognize {
                                state.app_config.import.auto_recognize = auto_recognize;
                            }
                            state.app_config.import = state.app_config.import.clone().clamped();
                            state.save_config();
                            ((), Applied::none())
                        });
                    });
                    notify_tasks_domain();
                    let mut out = serde_json::Map::new();
                    out.insert("ok".into(), JsonValue::from(true));
                    out.insert("generation".into(), JsonValue::from(record.generation.get()));
                    out.insert("source".into(), JsonValue::from(source_out.as_str()));
                    out.insert("dest".into(), JsonValue::from(dest_out.as_str()));
                    out.insert("recursive".into(), JsonValue::from(recursive));
                    out.insert("onConflict".into(), JsonValue::from(conflict_name));
                    JsonValue::Object(out)
                }
                None => error_json("导入任务未启动".to_owned()),
            }
        })
    }

    /// 本地硬盘单/多目录「原片不搬家」原地入库：`{ dirs: string[], recursive?, addToFavorites?, autoRecognize? }`。
    /// 零拷贝顺序扫描全部目录（可读可写打开 `.pt/data.db`、增量提取 EXIF、同步已有识别记录至 `global_db`），
    /// 自动加入收藏目录并打开首目录构建缩略图，可选自动拉起鸟种识别流水线。
    pub fn ingest_in_place(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let raw_dirs: Vec<String> = match parsed.get("dirs") {
            Some(JsonValue::Array(arr)) => arr
                .iter()
                .filter_map(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            Some(_) => return error_json("命令 IngestInPlace 的 dirs 必须为字符串数组".to_owned()),
            None => match parsed
                .get("dir")
                .or_else(|| parsed.get("source"))
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(single) => vec![single.to_owned()],
                None => return error_json("命令 IngestInPlace 缺少 dirs".to_owned()),
            },
        };
        if raw_dirs.is_empty() {
            return error_json("命令 IngestInPlace 的 dirs 不能为空".to_owned());
        }

        let mut dirs: Vec<std::path::PathBuf> = Vec::with_capacity(raw_dirs.len());
        for raw in raw_dirs {
            let p = std::path::PathBuf::from(&raw);
            if !p.is_dir() {
                return error_json(format!("目录不存在或不是文件夹：{raw}"));
            }
            if !dirs.iter().any(|existing| is_same_dir_path(existing, &p)) {
                dirs.push(p);
            }
        }

        let has_explicit_recursive = parsed.get("recursive").and_then(JsonValue::as_bool).is_some();
        let has_explicit_auto_recognize = parsed
            .get("autoRecognize")
            .and_then(JsonValue::as_bool)
            .is_some();
        let default_recursive = with_store(|s| s.read(|st| st.config().import.recursive));
        let recursive = parsed
            .get("recursive")
            .and_then(JsonValue::as_bool)
            .unwrap_or(default_recursive);
        let add_to_favorites = parsed
            .get("addToFavorites")
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        let auto_recognize = parsed
            .get("autoRecognize")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);

        let (global_db, config_snap, shared_recognizer, recognizer_resident) = with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                let mut fav_changed = false;
                if add_to_favorites {
                    for dir in dirs.iter().rev() {
                        if !state
                            .favorite_dirs
                            .iter()
                            .any(|existing| is_same_dir_path(existing, dir))
                        {
                            state.favorite_dirs.insert(0, dir.clone());
                            fav_changed = true;
                        }
                    }
                    if fav_changed {
                        state.app_config.favorite_dirs = state
                            .favorite_dirs
                            .iter()
                            .map(|p| p.to_string_lossy().to_string())
                            .collect();
                    }
                }
                state.app_config.import.mode = photo_config::ImportModeConfig::Add;
                if has_explicit_recursive {
                    state.app_config.import.recursive = recursive;
                }
                if has_explicit_auto_recognize {
                    state.app_config.import.auto_recognize = auto_recognize;
                }
                state.app_config.import = state.app_config.import.clone().clamped();
                state.save_config();

                let ap = if fav_changed {
                    let mut ap = Applied::domain(RevisionDomain::View);
                    ap.insert(RevisionDomain::Library);
                    ap
                } else {
                    Applied::none()
                };
                (
                    (
                        state.global_db.clone(),
                        state.config().clone(),
                        Arc::clone(&state.recognizer),
                        Arc::clone(&state.recognizer_resident),
                    ),
                    ap,
                )
            })
        });

        let dir_count = dirs.len();
        let primary_open_dir = dirs[0].clone();
        let primary_open_str = primary_open_dir.to_string_lossy().to_string();
        let finish_queue = current_finish_queue();
        let wake_hub = current_wake_hub();

        with_service(|service| {
            let started = service.start_blocking(
                TaskKey::ImportRun,
                Some("ingest_in_place".to_owned().into()),
                move |ctx| {
                    let cancel = ctx.cancel_token();
                    let total_dirs = dirs.len() as u64;
                    let mut total_items: usize = 0;
                    let mut scanned_dirs: usize = 0;
                    let mut errors: Vec<String> = Vec::new();
                    let mut ingested_paths: Vec<std::path::PathBuf> = Vec::new();
                    let has_global_history = global_db.is_some();

                    for (idx, dir) in dirs.iter().enumerate() {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let label = dir
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| dir.to_string_lossy().to_string());
                        ctx.progress(idx as u64, Some(total_dirs), Some(&label));

                        let scan_req = ScanRequest::new(dir).with_recursive(recursive);
                        match scan_directory_cancellable(&scan_req, Some(cancel.flag()), None) {
                            Ok(mut output) => {
                                scanned_dirs += 1;
                                total_items += output.items.len();
                                for meta in &output.items {
                                    if !meta.primary_path.is_empty()
                                        && !meta.is_empty_source()
                                        && !meta.is_non_image()
                                        && meta.primary_format != "OTHER"
                                    {
                                        ingested_paths.push(std::path::PathBuf::from(&meta.primary_path));
                                    }
                                }

                                // 增量提取 EXIF 并写回各自 folder_db（含 64KB 头部拍摄时间兜底，零 exiftool 环境亦可补齐拍摄日）。
                                enrich_items_exif_and_persist(
                                    dir,
                                    &mut output.items,
                                    output.folder_db.as_ref(),
                                    cancel.flag(),
                                );

                                // 同步已有识别记录到 global_db（按直接父目录 replace_folder）。
                                if let (Some(fdb), Some(gdb)) =
                                    (output.folder_db.as_ref(), global_db.as_ref())
                                {
                                    sync_folder_recognitions_to_global_db(
                                        dir,
                                        &output.items,
                                        fdb,
                                        gdb,
                                        cancel.flag(),
                                    );
                                }

                                // 多目录原地入库且开启自动识鸟时，对非首目录在后台顺带完成未识别鸟片推理并落入 folder_db / global_db；
                                // 首目录将在打开为 currentDir 扫描完成后由引擎挂钩统一触发 recognize_all(false)。
                                if idx > 0
                                    && auto_recognize
                                    && !cancel.is_cancelled()
                                    && pitta_tasks::has_installed_recognition_plugin(
                                        &config_snap,
                                        has_global_history,
                                    )
                                    && photo_plugin::resolve_inference_broker_binary()
                                        .is_some_and(|p| p.is_file())
                                {
                                    run_background_folder_recognition(
                                        dir,
                                        &output.items,
                                        &config_snap,
                                        has_global_history,
                                        global_db.as_ref(),
                                        &shared_recognizer,
                                        &recognizer_resident,
                                        cancel.flag(),
                                    );
                                }
                            }
                            Err(ScanTaskError::Cancelled) => break,
                            Err(e) => errors.push(format!("{}: {e}", dir.display())),
                        }
                        ctx.progress((idx + 1) as u64, Some(total_dirs), Some(&label));
                    }

                    let cancelled = cancel.is_cancelled();
                    let task_state = if cancelled {
                        pitta_tasks::TaskState::Cancelled
                    } else if scanned_dirs == 0 && !errors.is_empty() {
                        pitta_tasks::TaskState::Failed
                    } else {
                        pitta_tasks::TaskState::Succeeded
                    };

                    let summary = if cancelled {
                        format!("原地入库已取消（已完成 {scanned_dirs}/{dir_count} 个目录）")
                    } else if !errors.is_empty() {
                        format!(
                            "原地入库完成：{scanned_dirs}/{dir_count} 个目录（共 {total_items} 项，{} 个目录失败）",
                            errors.len()
                        )
                    } else if dir_count > 1 {
                        format!("原地入库完成：{dir_count} 个目录，共 {total_items} 项")
                    } else {
                        format!("原地入库完成：共 {total_items} 项")
                    };
                    let first_err = errors.first().cloned();
                    let has_err = !errors.is_empty();

                    commit_and_wake(&wake_hub, &ctx, move |state| {
                        state.set_status_message(summary.clone());
                        let mut applied = Applied::domain(RevisionDomain::View);
                        applied.insert(RevisionDomain::Tasks);
                        applied.insert(RevisionDomain::Library);
                        applied.insert(RevisionDomain::Lifer);
                        applied.push_notice(pitta_state::Notice::Status {
                            text: summary.clone(),
                        });
                        let toast = if has_err && scanned_dirs == 0 {
                            let text = match &first_err {
                                Some(e) => format!("{summary}：{e}"),
                                None => summary,
                            };
                            (ToastKind::Error, text, 4000)
                        } else if cancelled || has_err {
                            (ToastKind::Warning, summary, 3500)
                        } else {
                            (ToastKind::Success, summary, 3000)
                        };
                        applied.push_notice(pitta_state::Notice::Toast {
                            kind: toast.0,
                            text: toast.1,
                            ttl_ms: toast.2,
                        });
                        applied
                    });

                    let post_import = (task_state == pitta_tasks::TaskState::Succeeded).then(|| {
                        PostImportAction {
                            source: "ingest_in_place",
                            dest: primary_open_dir,
                            auto_open_destination: true,
                            auto_recognize,
                            open_recursive: recursive,
                            imported_paths: ingested_paths,
                        }
                    });
                    finish_on_engine(
                        &finish_queue,
                        &wake_hub,
                        FinishRequest::from(&ctx, task_state).with_post_import(post_import),
                    );
                },
            );
            match started.record() {
                Some(record) => {
                    service.sync_generation(&TaskKey::ImportRun);
                    notify_tasks_domain();
                    let mut out = serde_json::Map::new();
                    out.insert("ok".into(), JsonValue::from(true));
                    out.insert("generation".into(), JsonValue::from(record.generation.get()));
                    out.insert("count".into(), JsonValue::from(dir_count as u64));
                    out.insert("openDir".into(), JsonValue::from(primary_open_str.as_str()));
                    out.insert("recursive".into(), JsonValue::from(recursive));
                    JsonValue::Object(out)
                }
                None => error_json("原地入库任务未启动".to_owned()),
            }
        })
    }

    /// 批量导出（真实任务）：`{ dest, scope?, format?, quality?, longEdge?, template? }`。
    pub fn export_folder(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let Some(dest) = parsed
            .get("dest")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return error_json("命令 ExportFolder 缺少 dest".to_owned());
        };
        let scope = match parsed.get("scope").and_then(JsonValue::as_str) {
            Some(raw) if !raw.trim().is_empty() => match pitta_tasks::ExportScope::parse(raw) {
                Some(s) => s,
                None => return error_json(format!("未知 scope: {raw}")),
            },
            _ => pitta_tasks::ExportScope::Selected,
        };
        let format = match parsed.get("format").and_then(JsonValue::as_str) {
            Some(raw) if !raw.trim().is_empty() => match pitta_tasks::ExportFormat::parse(raw) {
                Some(f) => f,
                None => return error_json(format!("未知 format: {raw}")),
            },
            _ => pitta_tasks::ExportFormat::Jpeg,
        };
        let quality = parsed
            .get("quality")
            .and_then(JsonValue::as_u64)
            .map(|q| q.clamp(1, 100) as u8)
            .unwrap_or(90);
        let long_edge = match parsed.get("longEdge") {
            Some(JsonValue::Number(n)) => n.as_u64().filter(|&v| v > 0).map(|v| v as u32),
            _ => None,
        };
        let template = parsed
            .get("template")
            .and_then(JsonValue::as_str)
            .unwrap_or("{name}")
            .to_owned();
        let ai_denoise = parsed
            .get("aiDenoise")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let ai_upscale = parsed
            .get("aiUpscale")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let strip_metadata = parsed
            .get("stripMetadata")
            .or_else(|| parsed.get("strip_metadata"))
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        let fuzz_sensitive_gps = parsed
            .get("fuzzSensitiveGps")
            .or_else(|| parsed.get("fuzz_sensitive_gps"))
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        let privacy_opts = photo_engine::convert::ExportPrivacyOptions {
            strip_metadata,
            fuzz_sensitive_gps,
        };
        with_store(|store| {
            store.apply(|state| {
                state.export.strip_metadata = privacy_opts.strip_metadata;
                state.export.fuzz_sensitive_gps = privacy_opts.fuzz_sensitive_gps;
                ((), Applied::none())
            });
        });
        let items = collect_export_items(scope);
        if items.is_empty() {
            return error_json("没有可导出的照片".to_owned());
        }
        let count = items.len();
        let scope_out = export_scope_name(scope);
        let format_out = export_format_name(format);
        let req = pitta_tasks::ExportRequest {
            dest: std::path::PathBuf::from(dest),
            format,
            quality,
            long_edge,
            template,
            items,
            ai_denoise,
            ai_upscale,
        };
        let finish_queue = current_finish_queue();
        let wake_hub = current_wake_hub();
        with_service(|service| {
            let started = service.start_blocking(
                TaskKey::Export,
                Some("export_folder".to_owned().into()),
                move |ctx| {
                    let cancel = ctx.cancel_token();
                    let ctx_prog = ctx.clone();
                    let outcome = pitta_tasks::run_export_folder(&req, &cancel, move |done, total, current| {
                        ctx_prog.progress(done, Some(total), Some(current));
                    });
                    match outcome {
                        Ok(report) => {
                            if req.format == pitta_tasks::ExportFormat::Original
                                && privacy_opts.strip_metadata
                                && !cancel.is_cancelled()
                            {
                                for out_path in &report.outputs {
                                    if cancel.is_cancelled() {
                                        break;
                                    }
                                    if let Ok(bytes) = std::fs::read(out_path)
                                        && bytes.starts_with(&[0xFF, 0xD8])
                                    {
                                        let stripped =
                                            photo_engine::convert::strip_jpeg_exif_app1(&bytes);
                                        if stripped.len() != bytes.len() || stripped != bytes {
                                            let _ = std::fs::write(out_path, &stripped);
                                        }
                                    }
                                }
                            }
                            let summary = export_summary(&report);
                            let task_state = if report.cancelled {
                                pitta_tasks::TaskState::Cancelled
                            } else if report.failed > 0 && report.exported == 0 {
                                pitta_tasks::TaskState::Failed
                            } else {
                                pitta_tasks::TaskState::Succeeded
                            };
                            let first_err = report.errors.first().cloned();
                            let failed = report.failed;
                            let cancelled = report.cancelled;
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                state.set_status_message(summary.clone());
                                let mut applied = Applied::domain(RevisionDomain::View);
                                applied.insert(RevisionDomain::Tasks);
                                applied.push_notice(pitta_state::Notice::Status {
                                    text: summary.clone(),
                                });
                                let toast = if failed > 0 {
                                    let text = match &first_err {
                                        Some(err) => format!("{summary}：{err}"),
                                        None => summary.clone(),
                                    };
                                    (ToastKind::Error, text, 4000)
                                } else if cancelled {
                                    (ToastKind::Warning, summary.clone(), 3000)
                                } else {
                                    (ToastKind::Success, summary.clone(), 3000)
                                };
                                applied.push_notice(pitta_state::Notice::Toast {
                                    kind: toast.0,
                                    text: toast.1,
                                    ttl_ms: toast.2,
                                });
                                applied
                            });
                            finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, task_state));
                        }
                        Err(err) => {
                            let is_cancelled = matches!(err, pitta_tasks::ImportExportError::Cancelled);
                            let msg = format!("导出失败：{err:?}");
                            let msg_commit = msg.clone();
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                state.set_status_message(msg_commit.clone());
                                let mut applied = Applied::domain(RevisionDomain::View);
                                applied.insert(RevisionDomain::Tasks);
                                applied.push_notice(pitta_state::Notice::Status {
                                    text: msg_commit.clone(),
                                });
                                applied.push_notice(pitta_state::Notice::Toast {
                                    kind: if is_cancelled { ToastKind::Warning } else { ToastKind::Error },
                                    text: msg_commit,
                                    ttl_ms: 4000,
                                });
                                applied
                            });
                            let task_state = if is_cancelled {
                                pitta_tasks::TaskState::Cancelled
                            } else {
                                pitta_tasks::TaskState::Failed
                            };
                            finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, task_state));
                        }
                    }
                },
            );
            match started.record() {
                Some(record) => {
                    service.sync_generation(&TaskKey::Export);
                    notify_tasks_domain();
                    let mut out = serde_json::Map::new();
                    out.insert("ok".into(), JsonValue::from(true));
                    out.insert("generation".into(), JsonValue::from(record.generation.get()));
                    out.insert("count".into(), JsonValue::from(count as u64));
                    out.insert("scope".into(), JsonValue::from(scope_out));
                    out.insert("format".into(), JsonValue::from(format_out));
                    out.insert(
                        "stripMetadata".into(),
                        JsonValue::from(privacy_opts.strip_metadata),
                    );
                    out.insert(
                        "fuzzSensitiveGps".into(),
                        JsonValue::from(privacy_opts.fuzz_sensitive_gps),
                    );
                    JsonValue::Object(out)
                }
                None => error_json("导出任务未启动".to_owned()),
            }
        })
    }

    /// 为当前目录生成缩略图（真实任务）：`{}` → `{ ok, generation }`。
    /// 任务在 nsh 阻塞线程池执行，可经 `TaskApi.cancel({ key: "thumb" })` 取消。
    pub fn build_thumbnails() -> JsonValue {
        let count = with_store(|store| store.read(|s| s.items.len()));
        if count == 0 {
            return error_json("当前目录没有照片".to_owned());
        }
        with_service(|service| match start_thumb_task(service) {
            Some(generation) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(generation.get()));
                JsonValue::Object(out)
            }
            None => error_json("缩略图任务未启动".to_owned()),
        })
    }

    /// 视口优先调度：`[start, end)`（半开区间，按 `StateApi.items()` 下标）优先生成缩略图。
    /// 无活动缩略图调度器或空区间时安全返回 `{ ok: true, queued: 0 }`。
    pub fn prioritize_thumb_range(start: f64, end: f64) -> JsonValue {
        let lo = if start.is_finite() && start > 0.0 {
            start.floor() as usize
        } else {
            0
        };
        let hi = if end.is_finite() && end > 0.0 {
            end.floor() as usize
        } else {
            0
        };
        let sources: Vec<photo_domain::SourceFile> = with_store(|store| {
            store.read(|s| {
                let len = s.items.len();
                let lo = lo.min(len);
                let hi = hi.min(len);
                if hi <= lo {
                    return Vec::new();
                }
                s.items[lo..hi]
                    .iter()
                    .filter(|m| !m.is_video() && !m.is_audio() && !m.is_empty_source())
                    .filter_map(|m| pitta_tasks::source_file_of_path(&m.primary_path, m.file_size))
                    .take(64)
                    .collect()
            })
        });
        let queued = if sources.is_empty() {
            0
        } else {
            let count = sources.len();
            let slot = current_thumb_scheduler_slot();
            let sched_opt = {
                let mut guard = slot.lock();
                match guard.as_mut() {
                    Some(active) => match &active.scheduler {
                        Some(sched) => Some(sched.clone()),
                        None => {
                            active.pending_viewport = Some(sources);
                            return serde_json::json!({ "ok": true, "queued": count });
                        }
                    },
                    None => return serde_json::json!({ "ok": true, "queued": 0 }),
                }
            };
            if let Some(sched) = sched_opt {
                sched.prioritize_viewport(sources);
                count
            } else {
                0
            }
        };
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert("queued".into(), JsonValue::from(queued as u64));
        JsonValue::Object(out)
    }

    /// 取消某任务键的当前代：`cancel(key)` → `{ ok, cancelled, key }`。
    /// key 支持 `scan`、`thumb`、`delete`、`copy`、`move`、`rename`、`import`、`export`、`region_recognize` 等稳定键。
    pub fn cancel(key: String) -> JsonValue {
        let task_key = parse_task_key(&key);
        if task_key == TaskKey::Thumb {
            clear_thumb_scheduler_slot();
        }
        let cancelled = with_service(|service| cancel_by_alias(service, &key, &task_key));
        if task_key == TaskKey::RegionRecognize {
            with_store(|store| {
                store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                    let was = state.clear_region_box();
                    if was || cancelled {
                        let text = "已取消框选识别".to_owned();
                        state.set_status_message(text.clone());
                        let mut applied = Applied::domain(RevisionDomain::View);
                        applied.insert(RevisionDomain::Preview);
                        applied.insert(RevisionDomain::Tasks);
                        applied.push_notice(pitta_state::Notice::Status { text });
                        ((), applied)
                    } else {
                        ((), Applied::none())
                    }
                });
            });
        } else if cancelled {
            notify_tasks_domain();
        }
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert("cancelled".into(), JsonValue::from(cancelled));
        out.insert("key".into(), JsonValue::from(key.as_str()));
        JsonValue::Object(out)
    }

    /// 返回上一个浏览历史目录并启动扫描：`navigateBack()` → `{ ok, path? }`。
    pub fn navigate_back() -> JsonValue {
        let (prev, recursive, skip_raw) = with_store(|store| {
            let mut prev_out = None;
            let mut rec = false;
            let mut skip = false;
            store.apply(|state| {
                prev_out = state.pop_dir_history();
                rec = state.scan_recursive;
                skip = state.scan_skip_raw;
                ((), Applied::none())
            });
            (prev_out, rec, skip)
        });
        let Some(prev) = prev else {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(false));
            return JsonValue::Object(out);
        };
        let path_str = prev.to_string_lossy().to_string();
        let mut res = start_scan_internal(
            path_str.clone(),
            recursive,
            Some(skip_raw),
            false,
            false,
            false,
        );
        if let JsonValue::Object(map) = &mut res {
            map.insert("path".into(), JsonValue::from(path_str.as_str()));
        }
        res
    }

    /// 扫描当前目录的上级目录：`navigateUp()` → `{ ok, path? }`。
    pub fn navigate_up() -> JsonValue {
        let (parent, recursive, skip_raw) = with_store(|store| {
            store.read(|state| (state.parent_dir(), state.scan_recursive, state.scan_skip_raw))
        });
        let Some(parent) = parent else {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(false));
            return JsonValue::Object(out);
        };
        let path_str = parent.to_string_lossy().to_string();
        let mut res = start_scan_internal(
            path_str.clone(),
            recursive,
            Some(skip_raw),
            true,
            false,
            false,
        );
        if let JsonValue::Object(map) = &mut res {
            map.insert("path".into(), JsonValue::from(path_str.as_str()));
        }
        res
    }

    /// 刷新可移动存储设备列表：`refreshRemovableDrives()` → `{ ok, count }`。
    pub fn refresh_removable_drives() -> JsonValue {
        let drives = photo_engine::removable::detect_removable_drives();
        let count = drives.len();
        with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::System, |state| {
                state.removable_drives = drives;
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Library);
                ((), applied)
            });
        });
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert("count".into(), JsonValue::from(count as u64));
        JsonValue::Object(out)
    }

    /// 对当前选中照片执行物种识别：`recognizeSelected()` → `{ ok, started, status?, generation?, count?, message }`。
    pub fn recognize_selected() -> JsonValue {
        let indices: Vec<usize> = with_store(|store| {
            store.read(|s| {
                let selected: Vec<usize> = s
                    .selected_indices
                    .iter()
                    .copied()
                    .filter(|&i| s.items.get(i).is_some_and(|m| m.is_image()))
                    .collect();
                if !selected.is_empty() {
                    return selected;
                }
                if s.view_mode == pitta_state::ViewMode::Preview {
                    if let Some(primary) = s
                        .primary_selected_index()
                        .filter(|&i| s.items.get(i).is_some_and(|m| m.is_image()))
                    {
                        return vec![primary];
                    }
                    if let Some(first) = s
                        .display_order
                        .iter()
                        .copied()
                        .find(|&i| s.items.get(i).is_some_and(|m| m.is_image()))
                    {
                        return vec![first];
                    }
                }
                Vec::new()
            })
        });
        if indices.is_empty() {
            return notify_recognize_status(false, "empty_selection", "请先选择要识别的照片");
        }
        start_recognize_task(indices, true)
    }

    /// 对当前目录执行物种识别：`recognizeAll(force)` → `{ ok, started, status?, generation?, count?, message }`。
    pub fn recognize_all(force: bool) -> JsonValue {
        let indices: Vec<usize> = with_store(|store| {
            store.read(|s| {
                s.items
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.is_image())
                    .map(|(i, _)| i)
                    .collect()
            })
        });
        if indices.is_empty() {
            return notify_recognize_status(false, "empty_directory", "当前目录没有可识别的照片");
        }
        start_recognize_task(indices, force)
    }

    /// 对当前选中照片执行手动区域框选识别：`recognizeRegion(requestJson)`。
    pub fn recognize_region(request: String) -> JsonValue {
        let parsed: JsonValue = match serde_json::from_str(&request) {
            Ok(v) => v,
            Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
        };
        let model_override = parse_request_classifier_model(&parsed);
        match parse_region_bbox(&parsed) {
            Ok(bbox) => start_region_recognize_with_model(bbox, model_override.as_deref()),
            Err(err) => error_json(err),
        }
    }

    /// 取消当前手动区域框选识别并复位 `region_recognizing`。
    pub fn cancel_region_recognize() -> JsonValue {
        cancel_region_recognize()
    }

    /// 请求异步生成视频海报或鸟声波形+STFT 频谱高分辨率主预览 PNG（1200×680）。
    pub fn request_media_preview(request: String) -> JsonValue {
        let parsed = serde_json::from_str::<JsonValue>(&request).unwrap_or(JsonValue::Null);
        let index = parsed
            .get("index")
            .and_then(JsonValue::as_u64)
            .map(|i| i as usize);
        let path = parsed
            .get("path")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        request_media_preview(index, path)
    }

    /// 对当前焦点照片执行 AI 降噪预览（长边上限 2560px，不修改原图）。
    pub fn denoise_current() -> JsonValue {
        start_denoise_current_task()
    }

    /// 取消当前 AI 降噪任务。
    pub fn cancel_denoise() -> JsonValue {
        cancel_denoise_task()
    }

    /// 将当前生效的 AI 降噪结果另存为原图同目录下的 `{stem}_denoised.jpg`。
    pub fn save_denoised_current() -> JsonValue {
        save_denoised_current_file()
    }

    /// 清除当前 AI 降噪预览回到常规渲染。
    pub fn clear_denoised_preview() -> JsonValue {
        clear_denoised_preview_state()
    }

    /// 后台为当前目录缺失语义向量的照片批量提取 BioCLIP 2.5 视觉向量。
    pub fn extract_embeddings() -> JsonValue {
        start_extract_embeddings_task(true, None)
    }

    /// 取消当前语义向量提取任务。
    pub fn cancel_extract_embeddings() -> JsonValue {
        cancel_extract_embeddings_task()
    }

    /// 检查常驻识别器是否达到空闲卸载阈值（`recognizer_idle_unload_minutes`），达到则在后台释放内存。
    pub fn check_recognizer_idle() -> JsonValue {
        check_recognizer_idle_impl()
    }
}

/// 生成不覆盖既有文件的输出路径（如 `stem_denoised.jpg` / `stem_denoised_1.jpg`）。
fn unique_denoised_output_path(dir: &std::path::Path, stem: &str, ext: &str) -> std::path::PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 1..10_000u32 {
        let cand = dir.join(format!("{stem}_{n}.{ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}_{}.{ext}", std::process::id()))
}

/// 发起当前焦点照片的 AI 降噪后台任务。
pub(crate) fn start_denoise_current_task() -> JsonValue {
    const PREVIEW_DENOISE_MAX_EDGE: u32 = 2560;

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);

    let prepared = with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            if state.is_denoising {
                return (Err("AI 降噪任务正在进行中".to_owned()), Applied::none());
            }
            let has_denoiser = state.plugin_capabilities.has_image_denoisers
                || state
                    .plugin_capabilities
                    .has_point(photo_plugin::ExtensionPointId::EnhanceDenoiser);
            if !has_denoiser {
                let msg = "未启用任何 AI 降噪插件，请在「插件管理」中安装启用".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                return (Err(msg), ap);
            }
            let Some(meta) = state.primary_selected_meta().cloned() else {
                let msg = "请先选择一张照片".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                return (Err(msg), ap);
            };
            if meta.is_non_image() {
                let msg = "视频与录音暂不支持 AI 图像降噪".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                return (Err(msg), ap);
            }
            let Some(source) =
                pitta_tasks::source_file_of_path(&meta.primary_path, meta.file_size)
            else {
                let msg = "无法定位照片文件，无法降噪".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                return (Err(msg), ap);
            };
            if source.format.is_other() {
                let msg = "当前文件格式不支持 AI 降噪".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                return (Err(msg), ap);
            }
            let path = meta.primary_path.clone();
            let rel = pitta_state::state::rel_path_for_capture(
                state.current_dir.as_deref(),
                &path,
            );
            let params = if state.adjust_path.as_deref() == Some(path.as_str()) {
                state.adjust
            } else {
                state
                    .folder_db
                    .as_ref()
                    .and_then(|db| {
                        db.get_adjustments(&rel)
                            .ok()
                            .flatten()
                            .or_else(|| db.get_adjustments(&path).ok().flatten())
                    })
                    .unwrap_or_default()
            };
            state.is_denoising = true;
            state.denoise_done_tiles = 0;
            state.denoise_total_tiles = 0;
            state.denoise_cancel = Arc::clone(&cancel);
            state.denoise_compare_original = false;
            let text = "正在准备 AI 降噪".to_owned();
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap.push_notice(pitta_state::Notice::Status { text });
            (
                Ok((
                    path,
                    source,
                    params,
                    Arc::clone(&state.image_denoiser),
                    state.config().clone(),
                    state.global_db.is_some(),
                )),
                ap,
            )
        })
    });

    let (path, source, params, _shared_denoiser, config, has_global_history) = match prepared {
        Ok(v) => v,
        Err(msg) => return error_json(msg),
    };

    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    with_service(|service| {
        let started = service.clone().start_blocking(TaskKey::Denoise, None, move |ctx| {
            let started_at = std::time::Instant::now();
            let task_cancel = ctx.cancel_token();
            let is_cancelled = || {
                task_cancel.is_cancelled()
                    || cancel_worker.load(std::sync::atomic::Ordering::Acquire)
            };
            let result = (|| -> Result<pitta_state::state::DenoisedPreview, String> {
                let baked = photo_engine::convert::bake_rgb8_for_denoise(
                    &source,
                    &params,
                    Some(PREVIEW_DENOISE_MAX_EDGE),
                    Some(Arc::clone(&cancel_worker)),
                )
                .map_err(|e| match e {
                    photo_engine::convert::ConvertError::Cancelled => "CANCELLED".to_owned(),
                    other => format!("解码图像失败：{other}"),
                })?;
                if is_cancelled() {
                    return Err("CANCELLED".to_owned());
                }
                let manager =
                    photo_plugin::PluginManager::discover(&config.plugins, has_global_history);
                let (denoised_rgb, plugin_id, plugin_name) =
                    run_process_denoiser_from_registry(
                        &manager.registry,
                        &config.plugins,
                        &baked.image,
                        &cancel_worker,
                        &ctx,
                        &wake_hub,
                    )?;
                if is_cancelled() {
                    return Err("CANCELLED".to_owned());
                }
                let (w, h) = denoised_rgb.dimensions();
                let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
                for px in denoised_rgb.as_raw().chunks_exact(3) {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                let frame = pitta_imaging::RgbaFrame {
                    width: w,
                    height: h,
                    data: Arc::new(rgba),
                };
                Ok(pitta_state::state::DenoisedPreview {
                    path: path.clone(),
                    plugin_id,
                    plugin_name,
                    frame,
                    cropped_dims: baked.cropped_dims,
                    output_dims: (w, h),
                    elapsed_ms: started_at.elapsed().as_millis() as u64,
                })
            })();

            let final_state = match &result {
                Ok(_) => pitta_tasks::TaskState::Succeeded,
                Err(msg) if msg == "CANCELLED" => pitta_tasks::TaskState::Cancelled,
                Err(_) => pitta_tasks::TaskState::Failed,
            };
            let cancel_chk = Arc::clone(&cancel_worker);
            commit_and_wake(&wake_hub, &ctx, move |state| {
                if !Arc::ptr_eq(&state.denoise_cancel, &cancel_chk) {
                    return Applied::none();
                }
                state.is_denoising = false;
                state.denoise_done_tiles = 0;
                state.denoise_total_tiles = 0;
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Tasks);
                match result {
                    Ok(preview) => {
                        let secs = preview.elapsed_ms as f32 / 1000.0;
                        let (w, h) = preview.output_dims;
                        let msg = format!("AI 降噪完成：{w}×{h}（{secs:.1}s）");
                        state.denoised_preview = Some(preview);
                        state.denoise_compare_original = false;
                        state.set_status_message(msg.clone());
                        ap.insert(RevisionDomain::Preview);
                        ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                        ap.push_notice(pitta_state::Notice::Toast {
                            kind: ToastKind::Success,
                            text: msg,
                            ttl_ms: 3000,
                        });
                    }
                    Err(msg) if msg == "CANCELLED" => {
                        let text = "已取消 AI 降噪".to_owned();
                        state.set_status_message(text.clone());
                        ap.push_notice(pitta_state::Notice::Status { text });
                    }
                    Err(err) => {
                        let text = format!("AI 降噪失败：{err}");
                        state.set_status_message(text.clone());
                        ap.push_notice(pitta_state::Notice::Status { text: text.clone() });
                        ap.push_notice(pitta_state::Notice::Toast {
                            kind: ToastKind::Error,
                            text,
                            ttl_ms: 4500,
                        });
                    }
                }
                ap
            });
            finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, final_state));
        });
        match started.record() {
            Some(record) => {
                service.sync_generation(&TaskKey::Denoise);
                notify_tasks_domain();
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(record.generation.get()));
                JsonValue::Object(out)
            }
            None => {
                with_store(|store| {
                    store.apply(|state| {
                        state.is_denoising = false;
                        ((), Applied::domain(RevisionDomain::View))
                    });
                });
                error_json("AI 降噪任务已在运行".to_owned())
            }
        }
    })
}

/// 通过 `photo_plugin` 共享进程客户端调用已启用的 `enhance.denoiser`（`process` 驱动）插件。
fn run_process_denoiser_from_registry(
    registry: &photo_plugin::PluginRegistry,
    plugin_config: &photo_config::PluginsConfig,
    img: &image::RgbImage,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
    ctx: &Arc<pitta_tasks::TaskHandle>,
    wake_hub: &EngineWakeHub,
) -> Result<(image::RgbImage, String, String), String> {
    use base64::Engine as _;
    use std::sync::mpsc::RecvTimeoutError;

    let bindings = registry.capabilities.image_denoiser_bindings();
    if bindings.is_empty() {
        return Err("未启用任何 AI 图像降噪插件".to_owned());
    }
    let mut last_err: Option<String> = None;
    let mut selected: Option<(
        photo_plugin::SharedProcessClient,
        String,
        String,
        f32,
    )> = None;
    for binding in bindings {
        let Some(driver) = photo_recognize::resolve_decl_driver(
            photo_plugin::ExtensionPointId::EnhanceDenoiser,
            &binding.plugin_id,
            &binding.decl,
        ) else {
            continue;
        };
        if driver != "process" {
            last_err = Some(format!("不支持的降噪驱动: {driver}"));
            continue;
        }
        let Some(dir) = binding.install_dir.as_ref() else {
            last_err = Some(format!("进程降噪插件 {} 缺少安装目录", binding.plugin_id));
            continue;
        };
        let Some(mut decl) = binding.process.clone() else {
            last_err = Some(format!("进程降噪插件 {} 缺少 [process] 配置", binding.plugin_id));
            continue;
        };
        decl.timeout_ms.get_or_insert(
            photo_plugin::broker::BROKER_LONG_REQUEST_TIMEOUT.as_secs() * 1000 + 30_000,
        );
        if let Some(table) = plugin_config.settings.get(&binding.plugin_id) {
            let mut seed = std::collections::BTreeMap::new();
            seed.insert(binding.plugin_id.clone(), table.clone());
            photo_plugin::merge_missing_plugin_settings(seed);
        }
        let strength = binding
            .decl
            .get_f64("default_strength")
            .map(|v| (v as f32).clamp(0.0, 1.0))
            .unwrap_or(1.0);
        let client = photo_plugin::shared_process_client(
            &binding.plugin_id,
            dir,
            decl,
            registry
                .capabilities
                .permissions_for(&binding.plugin_id)
                .map(|list| list.to_vec()),
        );
        selected = Some((
            client,
            binding.plugin_id.clone(),
            binding.plugin_name.clone(),
            strength,
        ));
        break;
    }
    let Some((client, plugin_id, plugin_name, strength)) = selected else {
        return Err(last_err.unwrap_or_else(|| "未启用任何 AI 图像降噪插件".to_owned()));
    };

    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("图像宽高不能为 0".to_owned());
    }
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("CANCELLED".to_owned());
    }
    if strength <= 1e-4 {
        return Ok((img.clone(), plugin_id, plugin_name));
    }

    let mut png_bytes = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut png_bytes);
        image::DynamicImage::ImageRgb8(img.clone())
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| format!("编码输入图像失败: {e}"))?;
    }
    let image_png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let report_progress = |done: u32, total: u32| {
        let total_safe = total.max(1);
        ctx.progress(done as u64, Some(total_safe as u64), None);
        let c_ref = Arc::clone(cancel);
        commit_and_wake(wake_hub, ctx, move |state| {
            if !Arc::ptr_eq(&state.denoise_cancel, &c_ref) {
                return Applied::none();
            }
            state.denoise_done_tiles = done;
            state.denoise_total_tiles = total_safe;
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap
        });
    };
    report_progress(0, 1);

    let (tx, rx) = std::sync::mpsc::channel();
    let task = photo_plugin::broker::InferenceTask::new(&plugin_id, tx);
    let params = serde_json::json!({
        "image_png_b64": image_png_b64,
        "width": w,
        "height": h,
        "strength": strength,
        "task_id": task.task_id(),
    });
    let mut cancel_sent = false;
    let mut last_progress: Option<(u32, u32)> = None;
    let rpc_result = std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            client.request(photo_plugin::process::METHOD_DENOISE, params)
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(progress) => {
                    let done = progress.current as u32;
                    let total = progress.total.max(1) as u32;
                    last_progress = Some((done, total));
                    report_progress(done, total);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            if cancel.load(std::sync::atomic::Ordering::Acquire) && !cancel_sent {
                task.cancel();
                cancel_sent = true;
            }
            if handle.is_finished() {
                while let Ok(progress) = rx.try_recv() {
                    let done = progress.current as u32;
                    let total = progress.total.max(1) as u32;
                    last_progress = Some((done, total));
                    report_progress(done, total);
                }
                break;
            }
        }
        match handle.join() {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(err)) => Err(err.to_string()),
            Err(_) => Err("进程降噪请求线程异常退出".to_owned()),
        }
    });
    let result = match rpc_result {
        Ok(val) => val,
        Err(msg) => {
            if cancel_sent
                || cancel.load(std::sync::atomic::Ordering::Acquire)
                || msg.to_ascii_lowercase().contains("cancel")
                || msg.contains("取消")
            {
                return Err("CANCELLED".to_owned());
            }
            return Err(msg);
        }
    };
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("CANCELLED".to_owned());
    }
    let out_bytes: Vec<u8> = match result.get("image_png_b64").and_then(JsonValue::as_str) {
        Some(encoded) => base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|e| format!("进程降噪器返回 image_png_b64 解码失败: {e}"))?,
        None => serde_json::from_value(
            result.get("image_png").cloned().unwrap_or(JsonValue::Null),
        )
        .map_err(|e| format!("进程降噪器返回缺少有效 image_png_b64: {e}"))?,
    };
    if out_bytes.is_empty() {
        return Err("进程降噪器返回空的 image_png".to_owned());
    }
    let decoded = image::load_from_memory(&out_bytes)
        .map_err(|e| format!("进程降噪结果解码失败: {e}"))?
        .to_rgb8();
    if decoded.dimensions() != (w, h) {
        return Err(format!(
            "进程降噪输出尺寸不一致: 期望 {w}x{h}，实际 {}x{}",
            decoded.width(),
            decoded.height()
        ));
    }
    let final_total = last_progress.map(|(_, t)| t.max(1)).unwrap_or(1);
    if last_progress != Some((final_total, final_total)) {
        report_progress(final_total, final_total);
    }
    Ok((decoded, plugin_id, plugin_name))
}

/// 取消当前进行中的 AI 降噪任务。
pub(crate) fn cancel_denoise_task() -> JsonValue {
    let task_cancelled = with_service(|service| service.cancel(&TaskKey::Denoise));
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state
                .denoise_cancel
                .store(true, std::sync::atomic::Ordering::Release);
            let was = state.is_denoising;
            state.is_denoising = false;
            state.denoise_done_tiles = 0;
            state.denoise_total_tiles = 0;
            let text = if was || task_cancelled {
                "已取消 AI 降噪"
            } else {
                "当前没有进行中的 AI 降噪任务"
            }
            .to_owned();
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap.push_notice(pitta_state::Notice::Status { text });
            ((), ap)
        });
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("cancelled".into(), JsonValue::from(task_cancelled));
    JsonValue::Object(out)
}

/// 清除当前照片的 AI 降噪预览结果。
pub(crate) fn clear_denoised_preview_state() -> JsonValue {
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.denoised_preview = None;
            state.denoise_compare_original = false;
            let text = "已还原常规预览".to_owned();
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::Preview);
            ap.insert(RevisionDomain::View);
            ap.push_notice(pitta_state::Notice::Status { text });
            ((), ap)
        });
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    JsonValue::Object(out)
}

/// 将当前生效的 AI 降噪结果另存为原图同目录下的 `{stem}_denoised.jpg`（绝不覆盖原文件）。
pub(crate) fn save_denoised_current_file() -> JsonValue {
    let payload = with_store(|store| {
        store.read(|state| {
            let preview = state.denoised_preview.as_ref()?;
            let src = std::path::PathBuf::from(&preview.path);
            let parent = src.parent()?.to_path_buf();
            let stem = src
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("photo")
                .to_owned();
            let output = unique_denoised_output_path(&parent, &format!("{stem}_denoised"), "jpg");
            Some((preview.frame.clone(), output))
        })
    });
    let Some((frame, output)) = payload else {
        return error_json("当前没有可保存的降噪结果".to_owned());
    };
    let (w, h) = (frame.width, frame.height);
    let mut rgb_raw = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in frame.data.chunks_exact(4) {
        rgb_raw.extend_from_slice(&[px[0], px[1], px[2]]);
    }
    let Some(rgb) = image::RgbImage::from_raw(w, h, rgb_raw) else {
        return error_json("降噪帧数据无效".to_owned());
    };
    match photo_engine::convert::encode_rgb8_jpeg_to_file(&rgb, 95, &output) {
        Ok(saved) => {
            let name = saved
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| saved.display().to_string());
            let msg = format!("已保存降噪图：{name}");
            with_store(|store| {
                store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                    state.set_status_message(msg.clone());
                    let mut ap = Applied::domain(RevisionDomain::View);
                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                    ap.push_notice(pitta_state::Notice::Toast {
                        kind: ToastKind::Success,
                        text: msg,
                        ttl_ms: 3000,
                    });
                    ((), ap)
                });
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("path".into(), JsonValue::from(saved.to_string_lossy().as_ref()));
            JsonValue::Object(out)
        }
        Err(e) => error_json(format!("保存降噪图失败：{e}")),
    }
}

/// 在状态中激活指定参考图的相似画面检索。
pub(crate) fn activate_similarity_for_path(state: &mut pitta_state::State, primary_path: &str) -> bool {
    let Some(meta) = state.items.iter().find(|m| m.primary_path == primary_path).cloned() else {
        return false;
    };
    let rel = pitta_state::state::rel_path_for_capture(state.current_dir.as_deref(), primary_path);
    let Some(emb) = state.photo_embeddings.get(&rel).cloned() else {
        return false;
    };
    let threshold = state
        .similarity_target
        .as_ref()
        .map(|t| t.threshold)
        .unwrap_or(photo_engine::semantic_search::DEFAULT_SIMILARITY_THRESHOLD);
    let ref_vec = if !emb.vector.is_empty() {
        emb.vector.clone()
    } else if let Some(ff) = emb.full_frame_vector.clone() {
        ff
    } else {
        return false;
    };
    let display = meta.base_name.clone();
    state.similarity_target = Some(pitta_state::state::SimilarityTarget {
        primary_path: meta.primary_path.clone(),
        rel_path: rel,
        display_name: display.clone(),
        reference_vector: ref_vec,
        reference_full_frame: emb.full_frame_vector,
        threshold,
    });
    state.semantic_bar_expanded = true;
    state.view_mode = pitta_state::ViewMode::Grid;
    state.recompute_pipeline();
    state.set_status_message(format!("已按 {display} 检索相似画面"));
    true
}

/// 发起语义向量提取后台任务（优先使用轻量多语 SigLIP 2，按配置兼容 BioCLIP 2.5）；可选完成后自动激活某参考图的相似画面检索。
pub(crate) fn start_extract_embeddings_task(
    only_missing: bool,
    after_find_similar_for: Option<String>,
) -> JsonValue {
    const EMBED_PERSIST_BATCH_SIZE: usize = 8;

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    let semantic_plugin_enabled = crate::semantic_vlm::is_semantic_plugin_enabled();

    let prepared = with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            if state.is_extracting_embeddings || state.is_scanning {
                return (
                    Err("语义向量提取或扫描正在进行中".to_owned()),
                    Applied::none(),
                );
            }
            let provider =
                crate::semantic_vlm::active_semantic_provider_for_state(state, semantic_plugin_enabled);
            let active_embed_space: Option<String> = match &provider {
                crate::semantic_vlm::ActiveSemanticProvider::Siglip2 { .. } => {
                    Some(crate::semantic_vlm::SIGLIP2_EMBED_SPACE.to_owned())
                }
                crate::semantic_vlm::ActiveSemanticProvider::BioClip => Some(
                    state
                        .active_embed_space()
                        .unwrap_or_else(|| photo_domain::BIOCLIP_25_MODEL_ID.to_owned()),
                ),
                crate::semantic_vlm::ActiveSemanticProvider::None => None,
            };

            let dir = state.current_dir.as_deref();
            let is_removable = dir.is_some_and(|d| {
                photo_engine::removable::drive_of_path(d).is_some()
            });
            let is_siglip2 = matches!(
                provider,
                crate::semantic_vlm::ActiveSemanticProvider::Siglip2 { .. }
            );
            let mut jobs: Vec<(String, photo_domain::Capture, Option<photo_domain::BBox>)> =
                Vec::new();
            for meta in &state.items {
                if meta.is_empty_source()
                    || meta.is_non_image()
                    || meta.primary_format == "OTHER"
                {
                    continue;
                }
                let rel = pitta_state::state::rel_path_for_capture(dir, &meta.primary_path);
                if only_missing
                    && let Some(existing) = state.photo_embeddings.get(&rel)
                {
                    let up_to_date = if is_siglip2 {
                        crate::semantic_vlm::is_valid_siglip2_full_frame_embedding(existing)
                    } else {
                        existing.is_valid()
                            && active_embed_space
                                .as_deref()
                                .is_none_or(|space| existing.model == space)
                    };
                    if up_to_date {
                        continue;
                    }
                }
                // SigLIP 2 专注全画幅场景/姿态语义，固定不按鸟体小框裁切；BioCLIP 沿用主体框。
                let job_bbox = if is_siglip2 { None } else { meta.taxon_bbox };
                jobs.push((rel, pitta_tasks::capture_of(meta), job_bbox));
            }
            if jobs.is_empty() {
                if let Some(ref target_path) = after_find_similar_for
                    && activate_similarity_for_path(state, target_path)
                {
                    let mut ap = Applied::domain(RevisionDomain::Pipeline);
                    ap.insert(RevisionDomain::View);
                    return (Err("ALREADY_READY".to_owned()), ap);
                }
                let msg = "当前目录所有照片均已缓存语义向量".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                return (Err(msg), ap);
            }
            if matches!(provider, crate::semantic_vlm::ActiveSemanticProvider::None) {
                let msg = "尚未下载轻量语义检索模型，请点击语义栏「语义模型」一键下载（约 360 MB，无需安装 BioCLIP）".to_owned();
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                ap.push_notice(pitta_state::Notice::Toast {
                    kind: ToastKind::Warning,
                    text: msg.clone(),
                    ttl_ms: 4500,
                });
                return (Err(msg), ap);
            }
            state.is_extracting_embeddings = true;
            state.touch_recognizer_used();
            let rec_job_guard = state.begin_recognizer_job();
            state.embed_extract_done = 0;
            state.embed_extract_total = jobs.len() as u32;
            state.embed_extract_cancel = Arc::clone(&cancel);
            let text = format!("正在提取语义向量 0/{}", jobs.len());
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap.push_notice(pitta_state::Notice::Status { text });
            (
                Ok((
                    jobs,
                    provider,
                    Arc::clone(&state.recognizer),
                    state.config().clone(),
                    state.global_db.is_some(),
                    state.folder_db.clone(),
                    is_removable,
                    state.scan_generation,
                    rec_job_guard,
                )),
                ap,
            )
        })
    });

    let (
        jobs,
        provider,
        shared_recognizer,
        config,
        has_global_history,
        folder_db,
        is_removable,
        scan_gen,
        rec_job_guard,
    ) = match prepared {
        Ok(v) => v,
        Err(msg) if msg == "ALREADY_READY" => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("started".into(), JsonValue::from(false));
            out.insert("activated".into(), JsonValue::from(true));
            return JsonValue::Object(out);
        }
        Err(msg) => return error_json(msg),
    };

    let total = jobs.len();
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    with_service(|service| {
        let started = service.clone().start_blocking(TaskKey::Semantic, None, move |ctx| {
            let job_guard = rec_job_guard;
            job_guard.touch();
            let task_cancel = ctx.cancel_token();
            let is_cancelled = || {
                task_cancel.is_cancelled()
                    || cancel_worker.load(std::sync::atomic::Ordering::Acquire)
            };

            let mut done = 0u32;
            let mut pending: Vec<(String, photo_domain::PhotoEmbedding)> = Vec::new();
            let mut last_err: Option<String> = None;
            let mut extracted_any = false;

            match provider {
                crate::semantic_vlm::ActiveSemanticProvider::Siglip2 {
                    model_dir,
                    vision_file,
                    text_file,
                    tokenizer_file,
                } => {
                    for (rel, capture, bbox) in &jobs {
                        if is_cancelled() {
                            break;
                        }
                        match crate::semantic_vlm::extract_siglip2_photo_embedding(
                            &model_dir,
                            &vision_file,
                            &text_file,
                            &tokenizer_file,
                            capture,
                            *bbox,
                        ) {
                            Ok(emb) => {
                                extracted_any = true;
                                pending.push((rel.clone(), emb));
                            }
                            Err(e) => {
                                last_err = Some(e);
                            }
                        }
                        done += 1;
                        ctx.progress(done as u64, Some(total as u64), None);

                        if pending.len() >= EMBED_PERSIST_BATCH_SIZE || done as usize == total {
                            let batch = std::mem::take(&mut pending);
                            if !is_removable
                                && !batch.is_empty()
                                && let Some(db) = folder_db.as_ref()
                            {
                                let refs: Vec<(&str, &photo_domain::PhotoEmbedding)> =
                                    batch.iter().map(|(k, v)| (k.as_str(), v)).collect();
                                let _ = db.upsert_embeddings_batch(&refs);
                            }
                            let cancel_chk = Arc::clone(&cancel_worker);
                            let done_now = done;
                            job_guard.touch();
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                if state.scan_generation != scan_gen
                                    || !Arc::ptr_eq(&state.embed_extract_cancel, &cancel_chk)
                                {
                                    return Applied::none();
                                }
                                let had_batch = !batch.is_empty();
                                for (k, v) in batch {
                                    state.photo_embeddings.insert(k, v);
                                }
                                if had_batch
                                    && (state.has_active_semantic_or_filter()
                                        || !state.criteria.search_query.trim().is_empty()
                                        || !state.semantic_chips.is_empty()
                                        || state.semantic_text_query_vec.is_some())
                                {
                                    state.recompute_pipeline();
                                }
                                state.embed_extract_done = done_now;
                                state.touch_recognizer_used();
                                let mut ap = Applied::domain(RevisionDomain::View);
                                ap.insert(RevisionDomain::Pipeline);
                                ap.insert(RevisionDomain::Tasks);
                                ap
                            });
                        }
                    }
                }
                crate::semantic_vlm::ActiveSemanticProvider::BioClip => {
                    let builtin_data_dir = photo_config::data_root().map(|r| r.join("data"));
                    let manager =
                        photo_plugin::PluginManager::discover(&config.plugins, has_global_history);
                    let reuse_recognizer = shared_recognizer
                        .lock()
                        .as_ref()
                        .is_some_and(|r| r.has_general_classifier());
                    let mut standalone = if reuse_recognizer {
                        None
                    } else {
                        match photo_recognize::BioClipVisualEncoder::from_registry(
                            &manager.registry,
                            builtin_data_dir.as_deref(),
                        ) {
                            Ok(enc) => Some(enc),
                            Err(e) => {
                                let msg = format!("提取语义向量失败：{e}");
                                let cancel_chk = Arc::clone(&cancel_worker);
                                commit_and_wake(&wake_hub, &ctx, move |state| {
                                    if !Arc::ptr_eq(&state.embed_extract_cancel, &cancel_chk) {
                                        return Applied::none();
                                    }
                                    state.is_extracting_embeddings = false;
                                    state.embed_extract_done = 0;
                                    state.embed_extract_total = 0;
                                    state.set_status_message(msg.clone());
                                    let mut ap = Applied::domain(RevisionDomain::View);
                                    ap.insert(RevisionDomain::Tasks);
                                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                                    ap.push_notice(pitta_state::Notice::Toast {
                                        kind: ToastKind::Error,
                                        text: msg,
                                        ttl_ms: 4500,
                                    });
                                    ap
                                });
                                finish_on_engine(
                                    &finish_queue,
                                    &wake_hub,
                                    FinishRequest::from(&ctx, pitta_tasks::TaskState::Failed),
                                );
                                return;
                            }
                        }
                    };

                    for (rel, capture, bbox) in &jobs {
                        if is_cancelled() {
                            break;
                        }
                        let emb_res = if let Some(enc) = standalone.as_mut() {
                            enc.embed_input(photo_recognize::RecognizeInput::Capture(capture), *bbox)
                                .map(Some)
                        } else {
                            let mut guard = shared_recognizer.lock();
                            if let Some(rec) = guard.as_mut() {
                                rec.extract_embedding(
                                    photo_recognize::RecognizeInput::Capture(capture),
                                    *bbox,
                                )
                            } else {
                                drop(guard);
                                match photo_recognize::BioClipVisualEncoder::from_registry(
                                    &manager.registry,
                                    builtin_data_dir.as_deref(),
                                ) {
                                    Ok(enc) => {
                                        let e = standalone.insert(enc);
                                        e.embed_input(
                                            photo_recognize::RecognizeInput::Capture(capture),
                                            *bbox,
                                        )
                                        .map(Some)
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                        };
                        match emb_res {
                            Ok(Some(emb)) => {
                                extracted_any = true;
                                pending.push((rel.clone(), emb));
                            }
                            Ok(None) => {}
                            Err(e) => {
                                last_err = Some(e.to_string());
                            }
                        }
                        done += 1;
                        ctx.progress(done as u64, Some(total as u64), None);

                        if pending.len() >= EMBED_PERSIST_BATCH_SIZE || done as usize == total {
                            let batch = std::mem::take(&mut pending);
                            if !is_removable
                                && !batch.is_empty()
                                && let Some(db) = folder_db.as_ref()
                            {
                                let refs: Vec<(&str, &photo_domain::PhotoEmbedding)> =
                                    batch.iter().map(|(k, v)| (k.as_str(), v)).collect();
                                let _ = db.upsert_embeddings_batch(&refs);
                            }
                            let cancel_chk = Arc::clone(&cancel_worker);
                            let done_now = done;
                            job_guard.touch();
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                if state.scan_generation != scan_gen
                                    || !Arc::ptr_eq(&state.embed_extract_cancel, &cancel_chk)
                                {
                                    return Applied::none();
                                }
                                let had_batch = !batch.is_empty();
                                for (k, v) in batch {
                                    state.photo_embeddings.insert(k, v);
                                }
                                if had_batch
                                    && (state.has_active_semantic_or_filter()
                                        || !state.criteria.search_query.trim().is_empty()
                                        || !state.semantic_chips.is_empty()
                                        || state.semantic_text_query_vec.is_some())
                                {
                                    state.recompute_pipeline();
                                }
                                state.embed_extract_done = done_now;
                                state.touch_recognizer_used();
                                let mut ap = Applied::domain(RevisionDomain::View);
                                ap.insert(RevisionDomain::Pipeline);
                                ap.insert(RevisionDomain::Tasks);
                                ap
                            });
                        }
                    }
                }
                crate::semantic_vlm::ActiveSemanticProvider::None => {}
            }

            let cancelled = is_cancelled();
            let all_failed = !cancelled && !extracted_any && last_err.is_some();
            let cancel_chk = Arc::clone(&cancel_worker);
            let after_target = after_find_similar_for.clone();
            drop(job_guard);
            commit_and_wake(&wake_hub, &ctx, move |state| {
                if !Arc::ptr_eq(&state.embed_extract_cancel, &cancel_chk) {
                    return Applied::none();
                }
                state.is_extracting_embeddings = false;
                state.touch_recognizer_used();
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Tasks);
                ap.insert(RevisionDomain::Pipeline);
                if state.has_active_semantic_or_filter()
                    || !state.criteria.search_query.trim().is_empty()
                    || !state.semantic_chips.is_empty()
                    || state.semantic_text_query_vec.is_some()
                {
                    state.recompute_pipeline();
                }
                if !cancelled
                    && !all_failed
                    && let Some(ref target_path) = after_target
                    && activate_similarity_for_path(state, target_path)
                {
                    return ap;
                }
                if all_failed {
                    let msg = format!(
                        "提取语义向量失败：{}",
                        last_err.unwrap_or_else(|| "未知错误".to_owned())
                    );
                    state.set_status_message(msg.clone());
                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                    ap.push_notice(pitta_state::Notice::Toast {
                        kind: ToastKind::Error,
                        text: msg,
                        ttl_ms: 4500,
                    });
                    return ap;
                }
                let msg = if cancelled {
                    format!("已取消语义向量提取（已完成 {done}/{total}）")
                } else {
                    format!("语义向量提取完成：{} 张", state.photo_embeddings.len())
                };
                state.set_status_message(msg.clone());
                ap.push_notice(pitta_state::Notice::Status { text: msg });
                ap
            });
            let final_state = if cancelled {
                pitta_tasks::TaskState::Cancelled
            } else if all_failed {
                pitta_tasks::TaskState::Failed
            } else {
                pitta_tasks::TaskState::Succeeded
            };
            finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, final_state));
        });
        match started.record() {
            Some(record) => {
                service.sync_generation(&TaskKey::Semantic);
                notify_tasks_domain();
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("started".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(record.generation.get()));
                out.insert("count".into(), JsonValue::from(total as u64));
                JsonValue::Object(out)
            }
            None => {
                with_store(|store| {
                    store.apply(|state| {
                        state.is_extracting_embeddings = false;
                        ((), Applied::domain(RevisionDomain::View))
                    });
                });
                error_json("语义向量提取任务已在运行".to_owned())
            }
        }
    })
}

fn capture_from_image_path(path: &std::path::Path) -> Option<photo_domain::Capture> {
    let ext = path.extension()?.to_str()?;
    let format = photo_domain::ImageFormat::from_extension(ext)?;
    if matches!(format, photo_domain::ImageFormat::Other) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let base_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    Some(photo_domain::Capture {
        base_name,
        source_files: vec![photo_domain::SourceFile {
            path: path.to_path_buf(),
            format,
            file_size: Some(meta.len()),
        }],
        primary_index: 0,
    })
}

/// 由 `import.completed` 事件钩子触发的 SigLIP 2 增量全画幅索引任务：
/// 仅针对本次新导入/入库的图片文件，跳过已拥有有效全图向量的条目，按所属目录持久化写入 `.pt/data.db`，
/// 若命中当前打开目录则同步刷新内存向量与活动语义查询结果。
pub(crate) fn start_incremental_siglip2_index_for_paths(
    dest_dir: Option<std::path::PathBuf>,
    paths: Vec<std::path::PathBuf>,
) -> JsonValue {
    const EMBED_PERSIST_BATCH_SIZE: usize = 8;

    let cfg = crate::semantic_vlm::load_semantic_config();
    let model_dir = crate::semantic_vlm::semantic_model_dir();
    if !crate::semantic_vlm::is_semantic_plugin_enabled()
        || !crate::semantic_vlm::are_siglip2_models_installed(&model_dir, &cfg)
    {
        return serde_json::json!({
            "ok": true,
            "started": false,
            "skippedReason": "model_not_ready",
        });
    }

    if paths.is_empty() {
        let same_as_current = dest_dir.as_deref().is_some_and(|d| {
            with_store(|store| {
                store.read(|s| {
                    s.current_dir
                        .as_deref()
                        .is_some_and(|cur| is_same_dir_path(cur, d))
                })
            })
        });
        if same_as_current {
            return start_extract_embeddings_task(true, None);
        }
        return serde_json::json!({
            "ok": true,
            "started": false,
            "skippedReason": "no_imported_images",
        });
    }

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);

    struct IncrementalJob {
        db_dir: std::path::PathBuf,
        rel_path: String,
        abs_path: std::path::PathBuf,
        capture: photo_domain::Capture,
        in_current_dir: bool,
    }

    let prepared = with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            if state.is_extracting_embeddings {
                return (Err("already_extracting".to_owned()), Applied::none());
            }
            let current_dir = state.current_dir.clone();
            let mut item_by_path: std::collections::HashMap<String, usize> =
                std::collections::HashMap::with_capacity(state.items.len());
            for (idx, meta) in state.items.iter().enumerate() {
                if !meta.primary_path.is_empty() {
                    item_by_path.insert(meta.primary_path.replace('\\', "/"), idx);
                }
            }

            let mut seen_keys: std::collections::HashSet<(std::path::PathBuf, String)> =
                std::collections::HashSet::new();
            let mut jobs: Vec<IncrementalJob> = Vec::new();

            for raw_path in &paths {
                let abs_path = crate::state::ensure_absolute_path(raw_path.clone());
                let norm_str = abs_path.to_string_lossy().replace('\\', "/");

                let in_current = current_dir
                    .as_deref()
                    .is_some_and(|cur| is_dest_inside_source(cur, &abs_path));

                if in_current
                    && let Some(cur_dir) = current_dir.as_deref()
                    && let Some(&item_idx) = item_by_path.get(&norm_str)
                {
                    let meta = &state.items[item_idx];
                    if meta.is_empty_source()
                        || meta.is_non_image()
                        || meta.primary_format == "OTHER"
                    {
                        continue;
                    }
                    let rel = pitta_state::state::rel_path_for_capture(Some(cur_dir), &meta.primary_path);
                    if !seen_keys.insert((cur_dir.to_path_buf(), rel.clone())) {
                        continue;
                    }
                    if state
                        .photo_embeddings
                        .get(&rel)
                        .is_some_and(crate::semantic_vlm::is_valid_siglip2_full_frame_embedding)
                    {
                        continue;
                    }
                    jobs.push(IncrementalJob {
                        db_dir: cur_dir.to_path_buf(),
                        rel_path: rel,
                        abs_path: std::path::PathBuf::from(&meta.primary_path),
                        capture: pitta_tasks::capture_of(meta),
                        in_current_dir: true,
                    });
                    continue;
                }

                let Some(capture) = capture_from_image_path(&abs_path) else {
                    continue;
                };
                let (db_dir, rel) = if in_current
                    && let Some(cur_dir) = current_dir.as_deref()
                {
                    let rel = pitta_state::state::rel_path_for_capture(
                        Some(cur_dir),
                        &abs_path.to_string_lossy(),
                    );
                    (cur_dir.to_path_buf(), rel)
                } else {
                    let Some(parent) = abs_path.parent() else {
                        continue;
                    };
                    let rel = abs_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if rel.is_empty() {
                        continue;
                    }
                    (parent.to_path_buf(), rel)
                };
                if !seen_keys.insert((db_dir.clone(), rel.clone())) {
                    continue;
                }
                if in_current
                    && state
                        .photo_embeddings
                        .get(&rel)
                        .is_some_and(crate::semantic_vlm::is_valid_siglip2_full_frame_embedding)
                {
                    continue;
                }
                jobs.push(IncrementalJob {
                    db_dir,
                    rel_path: rel,
                    abs_path,
                    capture,
                    in_current_dir: in_current,
                });
            }

            if jobs.is_empty() {
                return (Err("already_indexed".to_owned()), Applied::none());
            }

            state.is_extracting_embeddings = true;
            state.touch_recognizer_used();
            let rec_job_guard = state.begin_recognizer_job();
            state.embed_extract_done = 0;
            state.embed_extract_total = jobs.len() as u32;
            state.embed_extract_cancel = Arc::clone(&cancel);
            let text = format!("导入后增量建立语义索引 0/{}", jobs.len());
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap.push_notice(pitta_state::Notice::Status { text });
            (
                Ok((
                    jobs,
                    current_dir,
                    state.folder_db.clone(),
                    state.scan_generation,
                    rec_job_guard,
                )),
                ap,
            )
        })
    });

    let (jobs, current_dir_snap, current_folder_db, scan_gen, rec_job_guard) = match prepared {
        Ok(v) => v,
        Err(reason) => {
            return serde_json::json!({
                "ok": true,
                "started": false,
                "skippedReason": reason,
            });
        }
    };

    let total = jobs.len();
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    let vision_file = cfg.vision_file;
    let text_file = cfg.text_file;
    let tokenizer_file = cfg.tokenizer_file;

    with_service(|service| {
        let started = service.clone().start_blocking(
            TaskKey::Semantic,
            Some("import_hook_siglip2".to_owned().into()),
            move |ctx| {
                let job_guard = rec_job_guard;
                job_guard.touch();
                let task_cancel = ctx.cancel_token();
                let is_cancelled = || {
                    task_cancel.is_cancelled()
                        || cancel_worker.load(std::sync::atomic::Ordering::Acquire)
                };

                let mut opened_dbs: std::collections::HashMap<
                    std::path::PathBuf,
                    Option<photo_engine::folder_db::FolderDb>,
                > = std::collections::HashMap::new();
                if let (Some(cur_dir), Some(cur_db)) =
                    (current_dir_snap.as_ref(), current_folder_db.as_ref())
                {
                    opened_dbs.insert(cur_dir.clone(), Some(cur_db.clone()));
                }

                let mut done = 0u32;
                let mut indexed_count = 0usize;
                let mut pending_mem: Vec<(std::path::PathBuf, String, photo_domain::PhotoEmbedding)> =
                    Vec::new();
                let mut pending_disk: std::collections::HashMap<
                    std::path::PathBuf,
                    Vec<(String, photo_domain::PhotoEmbedding)>,
                > = std::collections::HashMap::new();
                let mut last_err: Option<String> = None;

                for job in &jobs {
                    if is_cancelled() {
                        break;
                    }
                    let is_removable =
                        photo_engine::removable::drive_of_path(&job.db_dir).is_some();
                    let db_opt = if is_removable {
                        None
                    } else {
                        opened_dbs
                            .entry(job.db_dir.clone())
                            .or_insert_with(|| {
                                photo_engine::folder_db::FolderDb::open_in_dir(&job.db_dir).ok()
                            })
                            .clone()
                    };

                    let already_valid_on_disk = !job.in_current_dir
                        && db_opt.as_ref().is_some_and(|db| {
                            db.get_embedding(&job.rel_path)
                                .ok()
                                .flatten()
                                .is_some_and(|e| {
                                    crate::semantic_vlm::is_valid_siglip2_full_frame_embedding(&e)
                                })
                        });
                    if already_valid_on_disk {
                        done += 1;
                        ctx.progress(done as u64, Some(total as u64), None);
                        continue;
                    }

                    match crate::semantic_vlm::extract_siglip2_photo_embedding(
                        &model_dir,
                        &vision_file,
                        &text_file,
                        &tokenizer_file,
                        &job.capture,
                        None,
                    ) {
                        Ok(emb) => {
                            indexed_count += 1;
                            if db_opt.is_some() {
                                pending_disk
                                    .entry(job.db_dir.clone())
                                    .or_default()
                                    .push((job.rel_path.clone(), emb.clone()));
                            }
                            pending_mem.push((job.abs_path.clone(), job.rel_path.clone(), emb));
                        }
                        Err(e) => {
                            last_err = Some(e);
                        }
                    }

                    done += 1;
                    ctx.progress(done as u64, Some(total as u64), None);

                    if pending_mem.len() >= EMBED_PERSIST_BATCH_SIZE || done as usize == total {
                        for (dir_key, batch) in pending_disk.drain() {
                            if let Some(Some(db)) = opened_dbs.get(&dir_key) {
                                let refs: Vec<(&str, &photo_domain::PhotoEmbedding)> =
                                    batch.iter().map(|(k, v)| (k.as_str(), v)).collect();
                                let _ = db.upsert_embeddings_batch(&refs);
                            }
                        }
                        let mem_batch = std::mem::take(&mut pending_mem);
                        let cancel_chk = Arc::clone(&cancel_worker);
                        let done_now = done;
                        job_guard.touch();
                        commit_and_wake(&wake_hub, &ctx, move |state| {
                            if !Arc::ptr_eq(&state.embed_extract_cancel, &cancel_chk) {
                                return Applied::none();
                            }
                            let mut inserted_any = false;
                            if let Some(cur_dir) = state.current_dir.as_deref() {
                                for (abs_p, _rel_hint, emb) in mem_batch {
                                    if is_dest_inside_source(cur_dir, &abs_p) {
                                        let rel = pitta_state::state::rel_path_for_capture(
                                            Some(cur_dir),
                                            &abs_p.to_string_lossy(),
                                        );
                                        state.photo_embeddings.insert(rel, emb);
                                        inserted_any = true;
                                    }
                                }
                            }
                            if inserted_any
                                && state.scan_generation == scan_gen
                                && (state.has_active_semantic_or_filter()
                                    || !state.criteria.search_query.trim().is_empty()
                                    || !state.semantic_chips.is_empty()
                                    || state.semantic_text_query_vec.is_some())
                            {
                                state.recompute_pipeline();
                            }
                            state.embed_extract_done = done_now;
                            state.touch_recognizer_used();
                            let mut ap = Applied::domain(RevisionDomain::View);
                            ap.insert(RevisionDomain::Pipeline);
                            ap.insert(RevisionDomain::Tasks);
                            ap
                        });
                    }
                }

                let cancelled = is_cancelled();
                let all_failed = !cancelled && indexed_count == 0 && last_err.is_some();
                let cancel_chk = Arc::clone(&cancel_worker);
                drop(job_guard);
                commit_and_wake(&wake_hub, &ctx, move |state| {
                    if !Arc::ptr_eq(&state.embed_extract_cancel, &cancel_chk) {
                        return Applied::none();
                    }
                    state.is_extracting_embeddings = false;
                    state.touch_recognizer_used();
                    let mut ap = Applied::domain(RevisionDomain::View);
                    ap.insert(RevisionDomain::Tasks);
                    ap.insert(RevisionDomain::Pipeline);
                    let msg = if all_failed {
                        format!(
                            "导入后增量语义索引失败：{}",
                            last_err.unwrap_or_else(|| "未知错误".to_owned())
                        )
                    } else if cancelled {
                        format!("已取消导入后增量语义索引（已完成 {done}/{total}）")
                    } else {
                        format!("导入后增量语义索引完成：新增 {indexed_count} 张")
                    };
                    state.set_status_message(msg.clone());
                    ap.push_notice(pitta_state::Notice::Status { text: msg });
                    ap
                });
                let final_state = if cancelled {
                    pitta_tasks::TaskState::Cancelled
                } else if all_failed {
                    pitta_tasks::TaskState::Failed
                } else {
                    pitta_tasks::TaskState::Succeeded
                };
                finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, final_state));
            },
        );

        match started.record() {
            Some(record) => {
                service.sync_generation(&TaskKey::Semantic);
                notify_tasks_domain();
                serde_json::json!({
                    "ok": true,
                    "started": true,
                    "generation": record.generation.get(),
                    "count": total as u64,
                })
            }
            None => {
                with_store(|store| {
                    store.apply(|state| {
                        state.is_extracting_embeddings = false;
                        ((), Applied::domain(RevisionDomain::View))
                    });
                });
                serde_json::json!({
                    "ok": false,
                    "started": false,
                    "error": "语义向量提取任务已在运行",
                })
            }
        }
    })
}

/// 取消当前进行中的语义向量提取任务。
pub(crate) fn cancel_extract_embeddings_task() -> JsonValue {
    let task_cancelled = with_service(|service| service.cancel(&TaskKey::Semantic));
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state
                .embed_extract_cancel
                .store(true, std::sync::atomic::Ordering::Release);
            let was = state.is_extracting_embeddings;
            state.is_extracting_embeddings = false;
            let text = if was || task_cancelled {
                "已取消语义向量提取"
            } else {
                "当前没有进行中的语义向量提取任务"
            }
            .to_owned();
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap.push_notice(pitta_state::Notice::Status { text });
            ((), ap)
        });
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("cancelled".into(), JsonValue::from(task_cancelled));
    JsonValue::Object(out)
}

/// 检查常驻识别器是否达到空闲阈值，达到则在后台线程释放内存。
/// 严禁在 `StateStore` 写锁内对 `state.recognizer` 执行阻塞 `.lock()`，必须使用 `try_lock()` 防止后台推理长持锁时冻结引擎线程。
fn check_recognizer_idle_impl() -> JsonValue {
    let board_busy = with_service(|service| {
        let board = service.board();
        board.is_running(&TaskKey::Recognize)
            || board.is_running(&TaskKey::RegionRecognize)
            || board.is_running(&TaskKey::Semantic)
    });
    let taken = with_store(|store| {
        store.apply(|state| {
            let minutes = state.config().recognizer_idle_unload_minutes;
            let busy = board_busy || state.is_recognizer_busy();
            if busy {
                state.touch_recognizer_used();
            }
            let assembled = state
                .recognizer_resident
                .load(std::sync::atomic::Ordering::Acquire);
            let idle = state.recognizer_idle_elapsed();
            if minutes == 0
                || !assembled
                || busy
                || idle < Duration::from_secs(u64::from(minutes) * 60)
            {
                return (None, Applied::none());
            }
            let Some(mut rec_guard) = state.recognizer.try_lock() else {
                // 后台推理线程正持有锁，视为活跃使用，绝不在 store 写锁内阻塞等待
                state.touch_recognizer_used();
                return (None, Applied::none());
            };
            let taken = rec_guard.take();
            drop(rec_guard);
            state
                .recognizer_resident
                .store(false, std::sync::atomic::Ordering::Release);
            let Some(rec) = taken else {
                return (None, Applied::none());
            };
            let msg = format!("识别器已空闲 {minutes} 分钟，自动释放常驻内存");
            state.set_status_message(msg.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.push_notice(pitta_state::Notice::Status { text: msg });
            (Some((rec, minutes)), ap)
        })
    });
    if let Some((rec, minutes)) = taken {
        let _ = std::thread::Builder::new()
            .name("pitta-rec-unload".to_owned())
            .spawn(move || drop(rec));
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert("unloaded".into(), JsonValue::from(true));
        out.insert("minutes".into(), JsonValue::from(minutes as u64));
        return JsonValue::Object(out);
    }
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("unloaded".into(), JsonValue::from(false));
    JsonValue::Object(out)
}

/// 为当前状态解析集中媒体预览缓存目录（不写盘）。
pub(crate) fn media_preview_cache_for_state(
    state: &pitta_state::State,
) -> photo_engine::media_preview::MediaPreviewCache {
    state
        .image_manager
        .thumbnail_cache()
        .map(|tc| tc.media_preview_cache())
        .unwrap_or_else(|| {
            let fallback = photo_config::thumb_cache_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("pt-thumbs"))
                .join("media");
            photo_engine::media_preview::MediaPreviewCache::new(fallback)
        })
}

/// 异步生成视频海报或鸟声波形+STFT 频谱主预览 PNG（1200×680），同路径去重且失败不无限重试。
pub(crate) fn request_media_preview(index: Option<usize>, explicit_path: Option<String>) -> JsonValue {
    enum ResolveOutcome {
        Err(String),
        Cached(String),
        Skipped { loading: bool, failed: bool },
        Launch {
            path: String,
            kind: photo_domain::MediaKind,
            file_size: Option<u64>,
            known_info: Option<photo_domain::MediaInfo>,
            cache: photo_engine::media_preview::MediaPreviewCache,
            folder_db: Option<photo_engine::folder_db::FolderDb>,
            current_dir: Option<std::path::PathBuf>,
            cancel: Arc<std::sync::atomic::AtomicBool>,
        },
    }

    let outcome = with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            let meta_opt = if let Some(idx) = index {
                state.items.get(idx)
            } else if let Some(ref p) = explicit_path {
                state.items.iter().find(|m| m.primary_path == *p)
            } else {
                state
                    .primary_selected_index()
                    .or_else(|| state.selected_indices.first().copied())
                    .and_then(|idx| state.items.get(idx))
            };
            let Some(meta) = meta_opt.cloned() else {
                return (
                    ResolveOutcome::Err("未找到目标媒体文件".to_owned()),
                    Applied::none(),
                );
            };
            let kind = meta.effective_media_kind();
            if !kind.is_non_image() {
                return (
                    ResolveOutcome::Err("当前文件不是视频或音频".to_owned()),
                    Applied::none(),
                );
            }
            if meta.is_empty_source() {
                return (
                    ResolveOutcome::Err("媒体文件为空或不可读".to_owned()),
                    Applied::none(),
                );
            }
            let primary_path = meta.primary_path.clone();
            if let Some((_, png_path, _)) = state
                .media_preview_path
                .as_ref()
                .filter(|(p, _, _)| p == &primary_path)
            {
                let abs = ensure_absolute_path(png_path.clone())
                    .to_string_lossy()
                    .to_string();
                return (ResolveOutcome::Cached(abs), Applied::none());
            }

            let cache = media_preview_cache_for_state(state);
            if let Some(hit) = cache.get_cached_path(
                std::path::Path::new(&primary_path),
                meta.file_size,
                "preview",
                photo_engine::media_preview::MEDIA_PREVIEW_WIDTH,
                photo_engine::media_preview::MEDIA_PREVIEW_HEIGHT,
            ) {
                let dims = photo_engine::thumbnail::read_image_dimensions(&hit).unwrap_or((
                    photo_engine::media_preview::MEDIA_PREVIEW_WIDTH,
                    photo_engine::media_preview::MEDIA_PREVIEW_HEIGHT,
                ));
                let abs = ensure_absolute_path(hit.clone())
                    .to_string_lossy()
                    .to_string();
                state.media_preview_path = Some((primary_path.clone(), hit, dims));
                if state.media_preview_request.as_deref() == Some(primary_path.as_str()) {
                    state.media_preview_request = None;
                }
                if state.media_preview_failed.as_deref() == Some(primary_path.as_str()) {
                    state.media_preview_failed = None;
                }
                let mut applied = Applied::domain(RevisionDomain::Preview);
                applied.insert(RevisionDomain::Selection);
                return (ResolveOutcome::Cached(abs), applied);
            }

            if !state.should_request_media_preview(&primary_path, meta.is_empty_source()) {
                let loading = state.media_preview_request.as_deref() == Some(primary_path.as_str());
                let failed = state.media_preview_failed.as_deref() == Some(primary_path.as_str());
                return (
                    ResolveOutcome::Skipped { loading, failed },
                    Applied::none(),
                );
            }

            let cancel = state.begin_media_preview_load(primary_path.clone());
            let mut applied = Applied::domain(RevisionDomain::Preview);
            applied.insert(RevisionDomain::Selection);
            (
                ResolveOutcome::Launch {
                    path: primary_path,
                    kind,
                    file_size: meta.file_size,
                    known_info: meta.media_info.clone(),
                    cache,
                    folder_db: state.folder_db.clone(),
                    current_dir: state.current_dir.clone(),
                    cancel,
                },
                applied,
            )
        })
    });

    match outcome {
        ResolveOutcome::Err(msg) => error_json(msg),
        ResolveOutcome::Cached(png_path) => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("cached".into(), JsonValue::from(true));
            out.insert("started".into(), JsonValue::from(false));
            out.insert("path".into(), JsonValue::from(png_path));
            JsonValue::Object(out)
        }
        ResolveOutcome::Skipped { loading, failed } => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("cached".into(), JsonValue::from(false));
            out.insert("started".into(), JsonValue::from(false));
            out.insert("loading".into(), JsonValue::from(loading));
            out.insert("failed".into(), JsonValue::from(failed));
            JsonValue::Object(out)
        }
        ResolveOutcome::Launch {
            path,
            kind,
            file_size,
            known_info,
            cache,
            folder_db,
            current_dir,
            cancel,
        } => {
            let finish_queue = current_finish_queue();
            let wake_hub = current_wake_hub();
            with_service(|service| {
                let started = service.clone().start_blocking(
                    TaskKey::MediaPreview,
                    None,
                    move |ctx| {
                        let task_cancel = ctx.cancel_token();
                        if task_cancel.is_cancelled()
                            || cancel.load(std::sync::atomic::Ordering::Acquire)
                        {
                            finish_on_engine(
                                &finish_queue,
                                &wake_hub,
                                FinishRequest::from(&ctx, pitta_tasks::TaskState::Cancelled),
                            );
                            return;
                        }
                        let p = std::path::Path::new(&path);
                        let res = cache.get_or_generate(
                            p,
                            kind,
                            file_size,
                            "preview",
                            photo_engine::media_preview::MEDIA_PREVIEW_WIDTH,
                            photo_engine::media_preview::MEDIA_PREVIEW_HEIGHT,
                            known_info.as_ref(),
                        );
                        if task_cancel.is_cancelled()
                            || cancel.load(std::sync::atomic::Ordering::Acquire)
                        {
                            finish_on_engine(
                                &finish_queue,
                                &wake_hub,
                                FinishRequest::from(&ctx, pitta_tasks::TaskState::Cancelled),
                            );
                            return;
                        }
                        match res {
                            Ok((png_path, info_opt)) => {
                                let dims = photo_engine::thumbnail::read_image_dimensions(&png_path)
                                    .unwrap_or((
                                        photo_engine::media_preview::MEDIA_PREVIEW_WIDTH,
                                        photo_engine::media_preview::MEDIA_PREVIEW_HEIGHT,
                                    ));
                                if known_info.is_none()
                                    && let (Some(info), Some(db)) =
                                        (info_opt.as_ref(), folder_db.as_ref())
                                {
                                    let is_removable = current_dir.as_deref().is_some_and(|d| {
                                        photo_engine::removable::drive_of_path(d).is_some()
                                    });
                                    if !is_removable {
                                        let _ = db.put_media_info(p, kind, info);
                                    }
                                }
                                let cancel_chk = Arc::clone(&cancel);
                                let path_c = path.clone();
                                commit_and_wake(&wake_hub, &ctx, move |state| {
                                    if cancel_chk.load(std::sync::atomic::Ordering::Acquire)
                                        || !Arc::ptr_eq(&state.media_preview_cancel, &cancel_chk)
                                    {
                                        return Applied::none();
                                    }
                                    if state.media_preview_request.as_deref()
                                        == Some(path_c.as_str())
                                    {
                                        state.media_preview_request = None;
                                    }
                                    if state.media_preview_failed.as_deref()
                                        == Some(path_c.as_str())
                                    {
                                        state.media_preview_failed = None;
                                    }
                                    state.media_preview_path =
                                        Some((path_c.clone(), png_path, dims));
                                    if let Some(info) = info_opt
                                        && let Some(meta) = state
                                            .items
                                            .iter_mut()
                                            .find(|m| m.primary_path == path_c)
                                    {
                                        meta.enrich_with_media_info(&info);
                                    }
                                    let mut applied = Applied::domain(RevisionDomain::Preview);
                                    applied.insert(RevisionDomain::Selection);
                                    applied
                                });
                                finish_on_engine(
                                    &finish_queue,
                                    &wake_hub,
                                    FinishRequest::from(&ctx, pitta_tasks::TaskState::Succeeded),
                                );
                            }
                            Err(_) => {
                                let cancel_chk = Arc::clone(&cancel);
                                let path_c = path.clone();
                                commit_and_wake(&wake_hub, &ctx, move |state| {
                                    if cancel_chk.load(std::sync::atomic::Ordering::Acquire)
                                        || !Arc::ptr_eq(&state.media_preview_cancel, &cancel_chk)
                                    {
                                        return Applied::none();
                                    }
                                    if state.media_preview_request.as_deref()
                                        == Some(path_c.as_str())
                                    {
                                        state.media_preview_request = None;
                                    }
                                    state.media_preview_failed = Some(path_c);
                                    let mut applied = Applied::domain(RevisionDomain::Preview);
                                    applied.insert(RevisionDomain::Selection);
                                    applied
                                });
                                finish_on_engine(
                                    &finish_queue,
                                    &wake_hub,
                                    FinishRequest::from(&ctx, pitta_tasks::TaskState::Failed),
                                );
                            }
                        }
                    },
                );
                match started.record() {
                    Some(record) => {
                        service.sync_generation(&TaskKey::MediaPreview);
                        let mut out = serde_json::Map::new();
                        out.insert("ok".into(), JsonValue::from(true));
                        out.insert("cached".into(), JsonValue::from(false));
                        out.insert("started".into(), JsonValue::from(true));
                        out.insert("generation".into(), JsonValue::from(record.generation.get()));
                        JsonValue::Object(out)
                    }
                    None => {
                        let mut out = serde_json::Map::new();
                        out.insert("ok".into(), JsonValue::from(true));
                        out.insert("cached".into(), JsonValue::from(false));
                        out.insert("started".into(), JsonValue::from(false));
                        JsonValue::Object(out)
                    }
                }
            })
        }
    }
}

/// 规划系统默认外部播放器启动参数（纯数据校验，供单测零副作用验证）。
pub(crate) fn plan_external_media_launch(
    state: &pitta_state::State,
    explicit_path: Option<&str>,
) -> Result<(std::path::PathBuf, photo_engine::media_preview::PlaybackCommand), String> {
    let raw = explicit_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            state
                .primary_selected_index()
                .or_else(|| state.selected_indices.first().copied())
                .and_then(|idx| state.items.get(idx))
                .map(|m| m.primary_path.clone())
        })
        .ok_or_else(|| "未指定可打开的媒体文件".to_owned())?;
    let normalized = crate::clipboard::resolve_local_path_str(&raw);
    let path = std::path::PathBuf::from(&normalized);
    if !path.exists() {
        return Err(format!("文件不存在：{normalized}"));
    }
    let cmd = photo_engine::media_preview::plan_native_playback_command(
        &path,
        photo_engine::media_preview::TargetOs::current(),
    );
    Ok((path, cmd))
}

/// 使用操作系统默认播放器打开当前选中或指定路径的媒体文件（`OpenMediaExternal` / `OpenExternal`）。
pub(crate) fn open_media_external(explicit_path: Option<String>) -> JsonValue {
    let planned =
        with_store(|store| store.read(|s| plan_external_media_launch(s, explicit_path.as_deref())));
    let (path, _cmd) = match planned {
        Ok(v) => v,
        Err(msg) => {
            with_store(|store| {
                store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                    state.set_status_message(msg.clone());
                    let mut ap = Applied::domain(RevisionDomain::View);
                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                    ((), ap)
                });
            });
            return error_json(msg);
        }
    };
    let file_label = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string());
    match photo_engine::media_preview::open_with_native_player(&path) {
        Ok(()) => {
            let msg = format!("已调用系统默认播放器打开：{file_label}");
            let revision = with_store(|store| {
                store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                    state.set_status_message(msg.clone());
                    let mut ap = Applied::domain(RevisionDomain::View);
                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                    ((), ap)
                });
                store.commit_revision()
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("path".into(), JsonValue::from(path.to_string_lossy().as_ref()));
            out.insert("revision".into(), JsonValue::from(revision));
            JsonValue::Object(out)
        }
        Err(err) => {
            let msg = format!("外部播放失败：{err}");
            with_store(|store| {
                store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                    state.set_status_message(msg.clone());
                    let mut ap = Applied::domain(RevisionDomain::View);
                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                    ((), ap)
                });
            });
            error_json(msg)
        }
    }
}

/// 从识别请求 JSON 提取可选分类模型覆盖（优先 `classifierModel` / `classifierPluginId`，回退兼容 `classifierMode`）。
pub(crate) fn parse_request_classifier_model(value: &JsonValue) -> Option<String> {
    value
        .get("classifierModel")
        .or_else(|| value.get("classifierPluginId"))
        .or_else(|| value.get("classifierMode"))
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(photo_config::normalize_classifier_model_id)
}

/// 解析 `RecognizeRegion` 的归一化框选坐标 `{ bbox: { x1, y1, x2, y2 } }`（0..1）。
pub(crate) fn parse_region_bbox(value: &JsonValue) -> Result<photo_domain::BBox, String> {
    let raw = value
        .get("bbox")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| "命令 RecognizeRegion 缺少 bbox".to_owned())?;
    let coord = |key: &str| -> Result<f32, String> {
        let v = raw
            .get(key)
            .and_then(JsonValue::as_f64)
            .ok_or_else(|| format!("命令 RecognizeRegion 的 bbox 缺少 {key}"))?;
        if !v.is_finite() {
            return Err(format!("命令 RecognizeRegion 的 bbox.{key} 必须为有限数值"));
        }
        Ok(v as f32)
    };
    let rx1 = coord("x1")?;
    let ry1 = coord("y1")?;
    let rx2 = coord("x2")?;
    let ry2 = coord("y2")?;
    let x1 = rx1.min(rx2).clamp(0.0, 1.0);
    let y1 = ry1.min(ry2).clamp(0.0, 1.0);
    let x2 = rx1.max(rx2).clamp(0.0, 1.0);
    let y2 = ry1.max(ry2).clamp(0.0, 1.0);
    if (x2 - x1) < 1e-4 || (y2 - y1) < 1e-4 {
        return Err("框选区域过小或无效".to_owned());
    }
    Ok(photo_domain::BBox::new(x1, y1, x2, y2))
}

/// 当 `folder_db` 缺失或尚未落库时，从内存 `CaptureMeta` 合成轻量 `Recognition`，确保多主体合并不会丢失已有主体。
fn synthesize_recognition_from_meta(meta: &photo_domain::CaptureMeta) -> Option<photo_domain::Recognition> {
    if meta.subjects.is_empty() && meta.taxon_name.is_none() {
        return None;
    }
    let subjects: Vec<photo_domain::SubjectRecognition> = meta
        .subjects
        .iter()
        .map(|s| {
            let trimmed = s.display_name.trim();
            let taxon = (!trimmed.is_empty() && trimmed != "<未识别>").then(|| {
                let latin = (!s.latin_name.trim().is_empty()).then_some(s.latin_name.as_str());
                photo_domain::TaxonMatch::custom(trimmed, latin)
            }).flatten();
            photo_domain::SubjectRecognition {
                index: s.index,
                bbox: s.bbox,
                taxon,
                class_index: None,
                confidence: s.confidence,
                candidates: Vec::new(),
                failure: s.failure,
                source: s.source,
                verified: s.verified,
                backend: None,
            }
        })
        .collect();
    let taxon = meta
        .taxon_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "<未识别>")
        .and_then(|name| {
            let latin = meta
                .subjects
                .first()
                .map(|s| s.latin_name.trim())
                .filter(|l| !l.is_empty());
            photo_domain::TaxonMatch::custom(name, latin)
        });
    Some(photo_domain::Recognition {
        status: meta
            .recognition_status
            .unwrap_or(photo_domain::RecognitionStatus::Confirmed),
        taxon,
        class_index: None,
        confidence: meta.subjects.first().and_then(|s| s.confidence),
        bbox: meta.taxon_bbox.or_else(|| meta.subjects.first().map(|s| s.bbox)),
        candidates: Vec::new(),
        failure_stage: photo_domain::RecognitionFailureStage::None,
        recognized_at: String::new(),
        subjects,
        ..Default::default()
    })
}

/// 把手动框选识别结果合并写回状态与数据库（引擎线程调用；过期世代直接丢弃）。
pub(crate) fn apply_region_recognition_to_state(
    state: &mut pitta_state::State,
    primary_path: &str,
    bbox: photo_domain::BBox,
    scan_gen: u64,
    region_gen: u64,
    region_rec: photo_domain::Recognition,
    region_emb: Option<photo_domain::PhotoEmbedding>,
) -> Applied {
    if !pitta_model::region::is_region_result_current(
        scan_gen,
        state.scan_generation,
        region_gen,
        state.region_recog_gen,
    ) {
        return Applied::none();
    }
    state.region_recognizing = false;
    state.region_bbox = None;

    let first_subj_taxon = region_rec
        .subjects
        .first()
        .and_then(|s| s.taxon.as_ref());
    let has_taxon = first_subj_taxon.is_some() || region_rec.taxon.is_some();
    if !has_taxon {
        let failure_msg = region_rec
            .subjects
            .first()
            .map(|s| s.failure.user_message())
            .unwrap_or_else(|| region_rec.failure_stage.user_message());
        let text = if failure_msg.is_empty() {
            "框选识别未得到物种结论".to_owned()
        } else {
            format!("框选识别未得到物种结论（{failure_msg}）")
        };
        state.set_status_message(text.clone());
        let mut applied = Applied::domain(RevisionDomain::View);
        applied.insert(RevisionDomain::Preview);
        applied.insert(RevisionDomain::Tasks);
        applied.push_notice(pitta_state::Notice::Status { text });
        return applied;
    }

    let Some(item_idx) = state
        .items
        .iter()
        .position(|m| m.primary_path == primary_path)
    else {
        let mut applied = Applied::domain(RevisionDomain::View);
        applied.insert(RevisionDomain::Preview);
        applied.insert(RevisionDomain::Tasks);
        return applied;
    };

    let rel_path =
        pitta_state::state::rel_path_for_capture(state.current_dir.as_deref(), primary_path);
    let existing = state
        .folder_db
        .as_ref()
        .and_then(|db| db.get_recognition(&rel_path).ok().flatten())
        .or_else(|| synthesize_recognition_from_meta(&state.items[item_idx]));

    let (merged, new_subject_idx) =
        pitta_model::quick_identify::merge_manual_subject(existing.as_ref(), region_rec, bbox);

    let display = merged
        .subjects
        .iter()
        .find(|s| s.index == new_subject_idx)
        .and_then(|s| s.taxon.as_ref())
        .map(|t| t.display_name())
        .or_else(|| merged.taxon.as_ref().map(|t| t.display_name()))
        .unwrap_or_default();

    let (date_taken, gps_lat, gps_lon) = {
        let meta = &mut state.items[item_idx];
        meta.enrich_with_recognition(&merged);
        (meta.date_taken.clone(), meta.gps_lat, meta.gps_lon)
    };

    if let Some(db) = state.folder_db.as_ref() {
        let _ = db.upsert_recognition(&rel_path, &merged);
        if let Some(emb) = region_emb.as_ref()
            && !state.photo_embeddings.contains_key(&rel_path)
        {
            state.photo_embeddings.insert(rel_path.clone(), emb.clone());
            let _ = db.upsert_embeddings_batch(&[(rel_path.as_str(), emb)]);
        }
        state
            .op_journal
            .record(vec![photo_engine::undo::UndoOp::Recognition {
                rel_path: rel_path.clone(),
                before: existing,
                after: Some(merged.clone()),
            }]);
    } else if let Some(emb) = region_emb
        && !state.photo_embeddings.contains_key(&rel_path)
    {
        state.photo_embeddings.insert(rel_path.clone(), emb);
    }

    if let (Some(gdb), Some(dir)) = (state.global_db.as_ref(), state.current_dir.as_ref()) {
        let (folder_str, file_rel) = photo_engine::global_db::canonical_photo_key(dir, &rel_path);
        let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
            &folder_str,
            &file_rel,
            &merged,
            date_taken.as_deref(),
            gps_lat,
            gps_lon,
            None,
            None,
        );
        let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
    }

    state.show_bbox = true;
    if state
        .primary_selected_meta()
        .is_some_and(|m| m.primary_path == primary_path)
    {
        state.selected_subject_index = Some(new_subject_idx);
        state.subject_delete_confirm = None;
    }

    state.bump_library_content_revision();
    state.recompute_pipeline();
    crate::host_library::sync_snapshot_from_state(state);

    let subject_count = merged.subjects.len();
    let text = format!("框选识别：{display}（共 {subject_count} 个主体）");
    state.set_status_message(text.clone());

    let mut applied = Applied::domain(RevisionDomain::Library);
    applied.insert(RevisionDomain::Pipeline);
    applied.insert(RevisionDomain::Selection);
    applied.insert(RevisionDomain::Preview);
    applied.insert(RevisionDomain::View);
    applied.insert(RevisionDomain::Tasks);
    applied.push_notice(pitta_state::Notice::Status { text });
    applied
}

/// 发起针对当前选中照片的区域框选识别后台任务（复用 `TaskKey::RegionRecognize` 与 `RecognizeMode::Region(bbox)`）。
#[allow(dead_code)]
pub(crate) fn start_region_recognize(bbox: photo_domain::BBox) -> JsonValue {
    start_region_recognize_with_model(bbox, None)
}

/// 发起带可选目标分类模型覆盖的区域框选识别后台任务。
pub(crate) fn start_region_recognize_with_model(
    bbox: photo_domain::BBox,
    classifier_model_override: Option<&str>,
) -> JsonValue {
    let target_snapshot = with_store(|store| {
        store.read(|s| {
            let idx = s
                .primary_selected_index()
                .or_else(|| s.selected_indices.first().copied())?;
            let meta = s.items.get(idx)?;
            Some((
                idx,
                meta.primary_path.clone(),
                meta.is_non_image(),
                s.is_scanning,
                s.scan_generation,
                pitta_tasks::capture_of(meta),
                s.config().clone(),
                s.global_db.is_some(),
                Arc::clone(&s.recognizer),
                Arc::clone(&s.recognizer_resident),
            ))
        })
    });
    let Some((
        _item_idx,
        primary_path,
        is_non_image,
        is_scanning,
        scan_gen,
        capture,
        config,
        has_global_history,
        shared_recognizer,
        recognizer_resident,
    )) = target_snapshot
    else {
        return error_json("未选中照片".to_owned());
    };
    let effective_model = classifier_model_override
        .map(photo_config::normalize_classifier_model_id)
        .unwrap_or_else(|| config.effective_classifier_model().to_owned());
    if is_non_image {
        let msg = "视频与录音暂不支持画面框选识别";
        with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                state.region_bbox = None;
                state.set_status_message(msg);
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                applied.push_notice(pitta_state::Notice::Status {
                    text: msg.to_owned(),
                });
                ((), applied)
            });
        });
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("started".into(), JsonValue::from(false));
        out.insert("status".into(), JsonValue::from("unsupported_media"));
        out.insert(
            "effectiveClassifierModel".into(),
            JsonValue::from(effective_model.as_str()),
        );
        out.insert("error".into(), JsonValue::from(msg));
        return JsonValue::Object(out);
    }
    if is_scanning {
        return error_json("目录扫描中，请稍后再试".to_owned());
    }

    crate::host_library::ensure_registered();
    let has_resident_recognizer = recognizer_resident.load(std::sync::atomic::Ordering::Acquire)
        || shared_recognizer.try_lock().is_some_and(|g| g.is_some());
    if !has_resident_recognizer {
        if !pitta_tasks::has_installed_recognition_plugin(&config, has_global_history) {
            let mut res = notify_recognize_status(
                false,
                "no_model",
                "未检测到已启用的识别模型插件（检测器/分类器），请先在插件中心安装并启用识别插件",
            );
            if let Some(obj) = res.as_object_mut() {
                obj.insert(
                    "effectiveClassifierModel".into(),
                    JsonValue::from(effective_model.as_str()),
                );
            }
            return res;
        }
        if !photo_plugin::resolve_inference_broker_binary().is_some_and(|p| p.is_file()) {
            let mut res = notify_recognize_status(
                false,
                "no_broker",
                "未找到推理服务 photo-inference-broker，请检查安装包或设置 PITTA_INFERENCE_BROKER",
            );
            if let Some(obj) = res.as_object_mut() {
                obj.insert(
                    "effectiveClassifierModel".into(),
                    JsonValue::from(effective_model.as_str()),
                );
            }
            return res;
        }
    }

    let (region_gen, rec_job_guard) = with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.region_recognizing = true;
            state.touch_recognizer_used();
            let guard = state.begin_recognizer_job();
            state.region_recog_gen = state.region_recog_gen.wrapping_add(1);
            state.region_bbox = Some(bbox);
            let text = "框选识别中".to_owned();
            state.set_status_message(text.clone());
            let mut applied = Applied::domain(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::Tasks);
            applied.push_notice(pitta_state::Notice::Status { text });
            ((state.region_recog_gen, guard), applied)
        })
    });

    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    let effective_model_for_job = effective_model.clone();
    with_service(|service| {
        let started = service
            .clone()
            .start_blocking(TaskKey::RegionRecognize, None, move |ctx| {
                let job_guard = rec_job_guard;
                job_guard.touch();
                let cancel = ctx.cancel_token();
                ctx.progress(0, Some(1), Some("框选识别中"));
                if cancel.is_cancelled() {
                    commit_and_wake(&wake_hub, &ctx, move |state| {
                        if pitta_model::region::is_region_result_current(
                            scan_gen,
                            state.scan_generation,
                            region_gen,
                            state.region_recog_gen,
                        ) {
                            state.region_recognizing = false;
                            state.region_bbox = None;
                            let mut applied = Applied::domain(RevisionDomain::View);
                            applied.insert(RevisionDomain::Preview);
                            applied.insert(RevisionDomain::Tasks);
                            applied
                        } else {
                            Applied::none()
                        }
                    });
                    finish_on_engine(
                        &finish_queue,
                        &wake_hub,
                        FinishRequest::from(&ctx, pitta_tasks::TaskState::Cancelled),
                    );
                    return;
                }

                let mut guard = shared_recognizer.lock();
                if guard.is_none() {
                    match pitta_tasks::try_build_recognizer(&config, has_global_history) {
                        Ok(rec) => {
                            recognizer_resident.store(true, std::sync::atomic::Ordering::Release);
                            *guard = Some(rec);
                        }
                        Err(msg) => {
                            drop(guard);
                            commit_and_wake(&wake_hub, &ctx, move |state| {
                                if !pitta_model::region::is_region_result_current(
                                    scan_gen,
                                    state.scan_generation,
                                    region_gen,
                                    state.region_recog_gen,
                                ) {
                                    return Applied::none();
                                }
                                state.region_recognizing = false;
                                state.region_bbox = None;
                                state.set_status_message(msg.clone());
                                let mut applied = Applied::domain(RevisionDomain::View);
                                applied.insert(RevisionDomain::Preview);
                                applied.insert(RevisionDomain::Tasks);
                                applied.push_notice(pitta_state::Notice::Status {
                                    text: msg.clone(),
                                });
                                applied.push_notice(pitta_state::Notice::Toast {
                                    kind: ToastKind::Error,
                                    text: msg,
                                    ttl_ms: 5000,
                                });
                                applied
                            });
                            finish_on_engine(
                                &finish_queue,
                                &wake_hub,
                                FinishRequest::from(&ctx, pitta_tasks::TaskState::Failed),
                            );
                            return;
                        }
                    }
                }
                let recognizer = guard.as_mut().expect("recognizer initialized");
                let region_spec = photo_recognize::format_region_spec(
                    &config.recognition_country,
                    &config.recognition_region,
                );
                recognizer.set_region(&region_spec);
                let options = pitta_tasks::recognize_options_from_config(&config);
                let result = recognizer.recognize_input_with_embedding_and_model(
                    photo_recognize::RecognizeInput::Capture(&capture),
                    photo_recognize::RecognizeMode::Region(bbox),
                    options,
                    Some(effective_model_for_job.as_str()),
                    None,
                );
                drop(guard);
                drop(job_guard);

                if cancel.is_cancelled() {
                    commit_and_wake(&wake_hub, &ctx, move |state| {
                        if pitta_model::region::is_region_result_current(
                            scan_gen,
                            state.scan_generation,
                            region_gen,
                            state.region_recog_gen,
                        ) {
                            state.region_recognizing = false;
                            state.region_bbox = None;
                            let mut applied = Applied::domain(RevisionDomain::View);
                            applied.insert(RevisionDomain::Preview);
                            applied.insert(RevisionDomain::Tasks);
                            applied
                        } else {
                            Applied::none()
                        }
                    });
                    finish_on_engine(
                        &finish_queue,
                        &wake_hub,
                        FinishRequest::from(&ctx, pitta_tasks::TaskState::Cancelled),
                    );
                    return;
                }

                match result {
                    Ok(out) => {
                        ctx.progress(1, Some(1), None);
                        commit_and_wake(&wake_hub, &ctx, move |state| {
                            apply_region_recognition_to_state(
                                state,
                                &primary_path,
                                bbox,
                                scan_gen,
                                region_gen,
                                out.recognition,
                                out.embedding,
                            )
                        });
                        finish_on_engine(
                            &finish_queue,
                            &wake_hub,
                            FinishRequest::from(&ctx, pitta_tasks::TaskState::Succeeded),
                        );
                    }
                    Err(err) => {
                        let msg = format!("框选识别失败：{err}");
                        commit_and_wake(&wake_hub, &ctx, move |state| {
                            if !pitta_model::region::is_region_result_current(
                                scan_gen,
                                state.scan_generation,
                                region_gen,
                                state.region_recog_gen,
                            ) {
                                return Applied::none();
                            }
                            state.region_recognizing = false;
                            state.region_bbox = None;
                            state.set_status_message(msg.clone());
                            let mut applied = Applied::domain(RevisionDomain::View);
                            applied.insert(RevisionDomain::Preview);
                            applied.insert(RevisionDomain::Tasks);
                            applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                            applied.push_notice(pitta_state::Notice::Toast {
                                kind: ToastKind::Error,
                                text: msg,
                                ttl_ms: 4000,
                            });
                            applied
                        });
                        finish_on_engine(
                            &finish_queue,
                            &wake_hub,
                            FinishRequest::from(&ctx, pitta_tasks::TaskState::Failed),
                        );
                    }
                }
            });
        match started.record() {
            Some(record) => {
                service.sync_generation(&TaskKey::RegionRecognize);
                notify_tasks_domain();
                let revision = with_store(|store| store.commit_revision());
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("started".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(record.generation.get()));
                out.insert(
                    "effectiveClassifierModel".into(),
                    JsonValue::from(effective_model.as_str()),
                );
                out.insert("revision".into(), JsonValue::from(revision));
                out.insert(
                    "domains".into(),
                    JsonValue::Array(vec![
                        JsonValue::from("view"),
                        JsonValue::from("preview"),
                        JsonValue::from("tasks"),
                    ]),
                );
                JsonValue::Object(out)
            }
            None => {
                with_store(|store| {
                    store.apply_with_origin(pitta_state::ChangeOrigin::System, |state| {
                        state.region_recognizing = false;
                        state.region_bbox = None;
                        ((), Applied::domain(RevisionDomain::Preview))
                    });
                });
                notify_recognize_status(false, "deduped", "框选识别任务已在运行")
            }
        }
    })
}

/// 取消当前手动区域框选识别任务并复位 `region_recognizing`。
pub(crate) fn cancel_region_recognize() -> JsonValue {
    let task_cancelled = with_service(|service| service.cancel(&TaskKey::RegionRecognize));
    let (was_recognizing, applied, revision) = with_store(|store| {
        let mut out_applied = Applied::none();
        let was = store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            let had_box = state.region_bbox.is_some() || state.region_drag_start.is_some();
            let was = state.clear_region_box();
            let mut ap = Applied::none();
            if was || task_cancelled {
                let text = "已取消框选识别".to_owned();
                state.set_status_message(text.clone());
                ap.insert(RevisionDomain::View);
                ap.insert(RevisionDomain::Preview);
                ap.insert(RevisionDomain::Tasks);
                ap.push_notice(pitta_state::Notice::Status { text });
            } else if had_box {
                ap.insert(RevisionDomain::View);
                ap.insert(RevisionDomain::Preview);
            }
            out_applied = ap.clone();
            (was, ap)
        });
        (was, out_applied, store.commit_revision())
    });
    let mut domains = Vec::new();
    for d in applied.domains.iter() {
        domains.push(JsonValue::from(d.name()));
    }
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("cancelled".into(), JsonValue::from(task_cancelled || was_recognizing));
    out.insert("revision".into(), JsonValue::from(revision));
    out.insert("domains".into(), JsonValue::Array(domains));
    JsonValue::Object(out)
}

fn notify_recognize_status(started: bool, status: &str, message: &str) -> JsonValue {
    let msg = message.to_owned();
    let toast_kind = if status == "no_broker" {
        Some((ToastKind::Error, 5000))
    } else if !started {
        Some((ToastKind::Warning, 4000))
    } else {
        None
    };
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::System, |state| {
            state.set_status_message(msg.clone());
            let mut applied = Applied::domain(RevisionDomain::View);
            applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
            if let Some((kind, ttl_ms)) = toast_kind {
                applied.push_notice(pitta_state::Notice::Toast {
                    kind,
                    text: msg.clone(),
                    ttl_ms,
                });
            }
            ((), applied)
        });
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("started".into(), JsonValue::from(started));
    out.insert("status".into(), JsonValue::from(status));
    out.insert("message".into(), JsonValue::from(message));
    JsonValue::Object(out)
}

fn collect_recognize_targets(
    state: &pitta_state::State,
    indices: Vec<usize>,
) -> (
    Vec<pitta_tasks::RecognizeTarget>,
    std::collections::HashMap<usize, (String, String, Option<String>, Option<f64>, Option<f64>)>,
) {
    let dir = state.current_dir.as_deref();
    let use_focus = state.config().detection_source == photo_config::DetectionSource::Focus;
    let mut targets = Vec::with_capacity(indices.len());
    let mut target_meta = std::collections::HashMap::with_capacity(indices.len());
    for idx in indices {
        let Some(meta) = state.items.get(idx) else {
            continue;
        };
        let rel_path = pitta_state::state::rel_path_for_capture(dir, &meta.primary_path);
        let capture = pitta_tasks::capture_of(meta);
        target_meta.insert(
            idx,
            (
                meta.primary_path.clone(),
                rel_path.clone(),
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
            ),
        );
        targets.push(pitta_tasks::RecognizeTarget {
            index: idx,
            rel_path,
            capture,
            already_recognized: meta.recognition_status.is_some(),
            human_verified: meta.human_verified,
            focus_point: if use_focus { meta.focus_point } else { None },
        });
    }
    (targets, target_meta)
}

fn start_recognize_task(indices: Vec<usize>, force: bool) -> JsonValue {
    if with_service(|service| service.board().is_running(&TaskKey::Recognize)) {
        return notify_recognize_status(false, "deduped", "识别任务已在运行");
    }
    let (
        config,
        global_db,
        has_global_history,
        current_dir,
        scan_gen,
        targets,
        target_meta,
        shared_recognizer,
        recognizer_resident,
    ) = with_store(|store| {
        store.read(|s| {
            let dir = s.current_dir.clone();
            let (targets, target_meta) = collect_recognize_targets(s, indices);
            (
                s.config().clone(),
                s.global_db.clone(),
                s.global_db.is_some(),
                dir,
                s.scan_generation,
                targets,
                target_meta,
                Arc::clone(&s.recognizer),
                Arc::clone(&s.recognizer_resident),
            )
        })
    });
    if targets.is_empty() {
        return notify_recognize_status(false, "empty_targets", "没有可识别的照片");
    }
    let effective_model = config.effective_classifier_model().to_owned();
    crate::host_library::ensure_registered();
    // 绝不在引擎/UI 线程阻塞 `.lock()`：后台推理期间长持 `shared_recognizer` 锁，此处仅用原子标志 + try_lock 探测
    let has_resident_recognizer = recognizer_resident.load(std::sync::atomic::Ordering::Acquire)
        || shared_recognizer.try_lock().is_some_and(|g| g.is_some());
    if !has_resident_recognizer {
        if !pitta_tasks::has_installed_recognition_plugin(&config, has_global_history) {
            return notify_recognize_status(
                false,
                "no_model",
                "未检测到已启用的识别模型插件（检测器/分类器），请先在插件中心安装并启用识别插件",
            );
        }
        if !photo_plugin::resolve_inference_broker_binary().is_some_and(|p| p.is_file()) {
            return notify_recognize_status(
                false,
                "no_broker",
                "未找到推理服务 photo-inference-broker，请检查安装包或设置 PITTA_INFERENCE_BROKER",
            );
        }
    }
    let rec_job_guard = with_store(|store| {
        store.apply(|s| {
            s.touch_recognizer_used();
            (s.begin_recognizer_job(), Applied::none())
        })
    });
    let count = targets.len();
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    let removable_io_busy = current_removable_io_busy();
    let thumb_scheduler_slot = current_thumb_scheduler_slot();
    let effective_model_for_job = effective_model.clone();
    with_service(|service| {
        let started = service.clone().start_blocking(TaskKey::Recognize, None, move |ctx| {
            let job_guard = rec_job_guard;
            job_guard.touch();
            let cancel = ctx.cancel_token();
            ctx.progress(0, Some(count as u64), Some("初始化模型…"));
            let mut guard = shared_recognizer.lock();
            if guard.is_none() {
                match pitta_tasks::try_build_recognizer(&config, has_global_history) {
                    Ok(rec) => {
                        recognizer_resident.store(true, std::sync::atomic::Ordering::Release);
                        *guard = Some(rec);
                    }
                    Err(msg) => {
                        commit_and_wake(&wake_hub, &ctx, move |state| {
                            state.set_status_message(msg.clone());
                            let mut applied = Applied::domain(RevisionDomain::View);
                            applied.insert(RevisionDomain::Tasks);
                            applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                            applied.push_notice(pitta_state::Notice::Toast {
                                kind: ToastKind::Error,
                                text: msg,
                                ttl_ms: 5000,
                            });
                            applied
                        });
                        finish_on_engine(
                            &finish_queue,
                            &wake_hub,
                            FinishRequest::from(&ctx, pitta_tasks::TaskState::Failed),
                        );
                        return;
                    }
                }
            }
            let recognizer = guard.as_mut().expect("recognizer initialized");
            let region_spec = photo_recognize::format_region_spec(
                &config.recognition_country,
                &config.recognition_region,
            );
            recognizer.set_region(&region_spec);
            recognizer.set_target_classifier(Some(effective_model_for_job.as_str()));
            let options = pitta_tasks::recognize_options_from_config(&config);
            let ctx_res = ctx.clone();
            let wake_res = wake_hub.clone();
            let ctx_prog = ctx.clone();
            let gdb_res = global_db.clone();
            let dir_res = current_dir.clone();
            let is_removable_dir = current_dir
                .as_deref()
                .is_some_and(|d| photo_engine::removable::drive_of_path(d).is_some());
            let _removable_io_guard = RemovableIoPriorityGuard::enter(
                is_removable_dir,
                removable_io_busy,
                thumb_scheduler_slot,
            );
            let folder_db_dir = (!is_removable_dir).then_some(current_dir.as_deref()).flatten();
            let cancel_res = cancel.clone();
            let job_guard_res = &job_guard;
            // 节流批量提交：避免 500+ 张连续识别时每张都触发全库 SQLite 扫表、全量快照克隆与 UI 重绘风暴
            const RECOGNIZE_COMMIT_BATCH: usize = 12;
            const RECOGNIZE_COMMIT_INTERVAL: Duration = Duration::from_millis(1000);
            let pending_ui_batch: std::cell::RefCell<
                Vec<(usize, String, photo_domain::Recognition)>,
            > = std::cell::RefCell::new(Vec::with_capacity(RECOGNIZE_COMMIT_BATCH));
            let last_flush_at = std::cell::Cell::new(std::time::Instant::now());
            let flush_ui_batch = |force_flush: bool| {
                let mut batch = pending_ui_batch.borrow_mut();
                if batch.is_empty() {
                    return;
                }
                if !force_flush
                    && batch.len() < RECOGNIZE_COMMIT_BATCH
                    && last_flush_at.get().elapsed() < RECOGNIZE_COMMIT_INTERVAL
                {
                    return;
                }
                let drained: Vec<(usize, String, photo_domain::Recognition)> =
                    std::mem::take(&mut *batch);
                last_flush_at.set(std::time::Instant::now());
                let dir_expect = dir_res.clone();
                commit_and_wake(&wake_res, &ctx_res, move |state| {
                    state.touch_recognizer_used();
                    if state.scan_generation != scan_gen {
                        return Applied::none();
                    }
                    if let Some(ref exp_dir) = dir_expect
                        && state.current_dir.as_ref() != Some(exp_dir)
                    {
                        return Applied::none();
                    }
                    let mut updated_any = false;
                    for (item_idx, expected_path, rec) in drained {
                        let Some(meta) = state.items.get_mut(item_idx) else {
                            continue;
                        };
                        if meta.primary_path != expected_path {
                            continue;
                        }
                        meta.enrich_with_recognition(&rec);
                        updated_any = true;
                    }
                    if !updated_any {
                        return Applied::none();
                    }
                    state.bump_library_content_revision();
                    state.recompute_pipeline();
                    let mut applied = Applied::domain(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Tasks);
                    applied
                });
            };
            let summary = pitta_tasks::run_recognition_batch_with_options(
                recognizer,
                &targets,
                force,
                options,
                folder_db_dir,
                cancel.flag(),
                |item_idx, rec| {
                    job_guard_res.touch();
                    if cancel_res.is_cancelled() {
                        return;
                    }
                    let Some((expected_path, rel_path, date_taken, lat, lon)) =
                        target_meta.get(&item_idx).cloned()
                    else {
                        return;
                    };
                    if is_removable_dir {
                        // 读卡器直看识别：零写卡、不向 global.db 写失效盘符死链，写入内存会话缓存
                        crate::trip_checklist::save_removable_recognition_buffered(
                            std::path::Path::new(&expected_path),
                            &rec,
                            false,
                        );
                    } else if let (Some(gdb), Some(dir)) = (gdb_res.as_ref(), dir_res.as_deref()) {
                        let (folder_str, file_rel) =
                            photo_engine::global_db::canonical_photo_key(dir, &rel_path);
                        let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                            &folder_str,
                            &file_rel,
                            &rec,
                            date_taken.as_deref(),
                            lat,
                            lon,
                            None,
                            None,
                        );
                        if let Err(err) = gdb.replace_photo_rows(&folder_str, &file_rel, &rows) {
                            eprintln!("同步 global.db 识别索引失败 {}: {err}", rel_path);
                        }
                    }
                    pending_ui_batch
                        .borrow_mut()
                        .push((item_idx, expected_path, rec));
                    flush_ui_batch(false);
                },
                move |done, total, current| {
                    ctx_prog.progress(done, Some(total), (!current.is_empty()).then_some(current));
                },
            );
            flush_ui_batch(true);
            if is_removable_dir {
                crate::trip_checklist::flush_all_removable_sessions();
            }
            recognizer.set_target_classifier(None);
            drop(_removable_io_guard);
            drop(guard);
            drop(job_guard);
            let msg = summary.message.clone();
            let (toast_kind, toast_ttl_ms) = if summary.failed > 0 && summary.recognized == 0 {
                (ToastKind::Error, 5000)
            } else if summary.cancelled || (summary.recognized == 0 && summary.skipped > 0) {
                (ToastKind::Warning, 4000)
            } else {
                (ToastKind::Success, 3500)
            };
            let finish_dir = current_dir.clone();
            commit_and_wake(&wake_hub, &ctx, move |state| {
                state.touch_recognizer_used();
                if state.scan_generation != scan_gen
                    || (finish_dir.is_some() && state.current_dir != finish_dir)
                {
                    return Applied::none();
                }
                state.refresh_lifer_highlights();
                state.set_status_message(msg.clone());
                crate::host_library::sync_snapshot_from_state(state);
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Tasks);
                applied.insert(RevisionDomain::Lifer);
                applied.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                applied.push_notice(pitta_state::Notice::Toast {
                    kind: toast_kind,
                    text: msg,
                    ttl_ms: toast_ttl_ms,
                });
                applied
            });
            let task_state = if summary.cancelled {
                pitta_tasks::TaskState::Cancelled
            } else if summary.failed > 0 && summary.recognized == 0 {
                pitta_tasks::TaskState::Failed
            } else {
                pitta_tasks::TaskState::Succeeded
            };
            finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, task_state));
        });
        match started.record() {
            Some(record) => {
                service.sync_generation(&TaskKey::Recognize);
                with_store(|store| {
                    store.apply_with_origin(pitta_state::ChangeOrigin::System, |state| {
                        let text = "已启动物种识别任务".to_owned();
                        state.set_status_message(text.clone());
                        let mut applied = Applied::domain(RevisionDomain::View);
                        applied.push_notice(pitta_state::Notice::Status { text });
                        ((), applied)
                    });
                });
                notify_tasks_domain();
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("started".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(record.generation.get()));
                out.insert("count".into(), JsonValue::from(count as u64));
                out.insert(
                    "effectiveClassifierModel".into(),
                    JsonValue::from(effective_model.as_str()),
                );
                out.insert("message".into(), JsonValue::from("已启动物种识别任务"));
                JsonValue::Object(out)
            }
            None => notify_recognize_status(false, "deduped", "识别任务已在运行"),
        }
    })
}

/// 按任务键与去重别名取消活动任务，避免 `delete`/`rename`/`import` 或 `copy`/`move` 相互误取消。
fn cancel_by_alias(service: &Arc<TaskService>, raw_key: &str, task_key: &TaskKey) -> bool {
    let matches_alias = |allowed: &[&str]| -> bool {
        let Some(rec) = service.board().record(task_key) else {
            return false;
        };
        if !rec.is_running() {
            return false;
        }
        match rec.dedupe.as_ref().map(|d| d.as_str()) {
            None => true,
            Some(d) => allowed.contains(&d),
        }
    };
    let should_cancel = match raw_key {
        "delete" => matches_alias(&["delete"]),
        "rename" => matches_alias(&["rename"]),
        "import" => matches_alias(&["import", "import_folder", "ingest_in_place"]),
        "copy" => matches_alias(&["copy"]),
        "move" => matches_alias(&["move"]),
        _ => true,
    };
    if should_cancel {
        service.cancel(task_key)
    } else {
        false
    }
}

/// 读取选中照片的路径清单与当前目录。
#[allow(dead_code)]
fn selection_paths() -> (Option<std::path::PathBuf>, Vec<String>) {
    batch_target_paths("selected", false)
}

/// 合成相机名称（避免重复前缀），供重命名/导出命名模板复用。
fn format_camera_string(make: Option<&str>, model: Option<&str>) -> Option<String> {
    let make = make.map(str::trim).filter(|s| !s.is_empty());
    let model = model.map(str::trim).filter(|s| !s.is_empty());
    match (make, model) {
        (Some(mk), Some(md)) => {
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) {
                Some(md.to_owned())
            } else {
                Some(format!("{mk} {md}"))
            }
        }
        (None, Some(md)) => Some(md.to_owned()),
        (Some(mk), None) => Some(mk.to_owned()),
        (None, None) => None,
    }
}

/// 按 scope（`selected` / `visible`）执行删除至回收站任务。
pub(crate) fn delete_selected_with_request(request: &str) -> JsonValue {
    let parsed = serde_json::from_str::<JsonValue>(request).unwrap_or(JsonValue::Null);
    let scope = parsed
        .get("scope")
        .and_then(JsonValue::as_str)
        .unwrap_or("selected");
    let (current, paths) = batch_target_paths(scope, false);
    if paths.is_empty() {
        let msg = if matches!(scope, "visible" | "filtered") {
            "当前可见范围内没有照片"
        } else {
            "没有选中的照片"
        };
        return error_json(msg.to_owned());
    }
    let (folder_db, global_db) =
        with_store(|store| store.read(|s| (s.folder_db.clone(), s.global_db.clone())));
    let count = paths.len();
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    with_service(|service| {
        let started = service.start_blocking(
            TaskKey::Delete,
            Some("delete".to_owned().into()),
            move |ctx| {
                let cancel = ctx.cancel_token();
                let result = pitta_tasks::delete_to_trash_with_dbs(
                    current.as_deref(),
                    &paths,
                    folder_db.as_ref(),
                    global_db.as_ref(),
                    cancel.flag(),
                );
                run_file_op_finish(&finish_queue, &wake_hub, ctx, result, "删除", true);
            },
        );
        match started.record() {
            Some(record) => {
                service.sync_generation(&TaskKey::Delete);
                notify_tasks_domain();
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(record.generation.get()));
                out.insert("count".into(), JsonValue::from(count as u64));
                JsonValue::Object(out)
            }
            None => error_json("删除任务未启动".to_owned()),
        }
    })
}

/// 按 scope（`selected` / `visible`）与 `pairRaw` 收集待复制/移动路径与当前目录。
fn batch_target_paths(
    scope: &str,
    pair_raw: bool,
) -> (Option<std::path::PathBuf>, Vec<String>) {
    with_store(|store| {
        store.read(|s| {
            let indices: Vec<usize> = match scope {
                "visible" | "filtered" => s.display_order.clone(),
                _ => s.selected_indices.clone(),
            };
            let mut seen = std::collections::HashSet::new();
            let mut paths = Vec::new();
            for idx in indices {
                let Some(meta) = s.items.get(idx) else {
                    continue;
                };
                if seen.insert(meta.primary_path.clone()) {
                    paths.push(meta.primary_path.clone());
                }
                if pair_raw {
                    let primary = std::path::Path::new(&meta.primary_path);
                    let stem = primary.file_stem();
                    let parent = primary.parent();
                    if let (Some(parent), Some(stem)) = (parent, stem) {
                        for ext in &meta.extensions {
                            let is_raw = photo_domain::ImageFormat::is_raw_extension(ext);
                            if !is_raw {
                                continue;
                            }
                            let candidate = parent.join(format!("{}.{ext}", stem.to_string_lossy()));
                            let cand_str = candidate.to_string_lossy().to_string();
                            if candidate.is_file() && seen.insert(cand_str.clone()) {
                                paths.push(cand_str);
                            }
                        }
                    }
                }
            }
            (s.current_dir.clone(), paths)
        })
    })
}

/// 判断两个目录路径是否指向同一位置（兼容 Windows `\\?\` 前缀与大小写不敏感）。
fn is_same_dir_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| -> std::path::PathBuf {
        let abs = std::fs::canonicalize(p)
            .or_else(|_| std::path::absolute(p))
            .unwrap_or_else(|_| p.to_path_buf());
        let stripped = crate::clipboard::strip_windows_verbatim_prefix(abs);
        let mut out = std::path::PathBuf::new();
        for comp in stripped.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    };
    let na = norm(a);
    let nb = norm(b);
    #[cfg(windows)]
    {
        na.to_string_lossy()
            .eq_ignore_ascii_case(&nb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

/// 纯线程安全实现：扫描任意导入源目录（SD 卡/外置目录），绝不触碰线程局部 `STORE` 或向源目录写 `.pt/`。
fn scan_import_source_impl(
    dir: String,
    recursive: bool,
    cfg_dir: Option<std::path::PathBuf>,
) -> JsonValue {
    use photo_engine::exif::CaptureDateSource;
    use std::collections::{BTreeMap, HashMap, HashSet};

    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return error_json("源目录路径不能为空".to_owned());
    }
    let source_path = std::path::PathBuf::from(trimmed);
    if !source_path.is_dir() {
        return error_json(format!("源目录不存在或不是目录：{trimmed}"));
    }

    let source_canon = std::fs::canonicalize(&source_path).unwrap_or_else(|_| source_path.clone());
    let drive_info = photo_engine::removable::drive_of_path(&source_canon)
        .or_else(|| photo_engine::removable::drive_of_path(&source_path));
    let is_removable = drive_info.is_some();
    let is_read_only = drive_info.as_ref().is_some_and(|d| d.is_read_only)
        || std::fs::metadata(&source_path)
            .ok()
            .is_some_and(|m| m.permissions().readonly());
    let dcim_path = drive_info
        .as_ref()
        .and_then(|d| d.dcim_path.clone())
        .or_else(|| photo_engine::removable::find_dcim_path(&source_path))
        .map(|p| {
            crate::clipboard::strip_windows_verbatim_prefix(p)
                .to_string_lossy()
                .to_string()
        });
    let source_volume_id = drive_info
        .and_then(|d| d.volume_id)
        .or_else(|| photo_engine::removable::volume_id_of_path(&source_canon))
        .unwrap_or_else(|| format!("path:{}", source_canon.to_string_lossy()));

    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut raw_files: Vec<photo_engine::scanner::ScannedImportFile> = Vec::new();
    if let Err(e) = photo_engine::scanner::scan_import_streaming(
        &source_path,
        recursive,
        &cancel,
        256,
        |batch| raw_files.extend(batch),
    ) {
        return error_json(format!("扫描导入源目录失败：{e}"));
    }

    // 过滤符号链接与隐藏文件/隐藏子目录（如 macOS `._IMG_*.JPG`、`.Trashes`、`.pt`），并按相对路径稳定排序。
    let mut valid_files: Vec<(String, String, photo_engine::scanner::ScannedImportFile)> =
        Vec::with_capacity(raw_files.len());
    for f in raw_files {
        if f.is_symlink || f.file_name.starts_with('.') {
            continue;
        }
        let rel = f
            .path
            .strip_prefix(&source_path)
            .unwrap_or(f.path.as_path());
        let has_hidden = rel.components().any(|c| {
            c.as_os_str()
                .to_str()
                .is_some_and(|s| s.starts_with('.'))
        });
        if has_hidden {
            continue;
        }
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        let rel_dir = rel
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        valid_files.push((rel_norm, rel_dir, f));
    }
    valid_files.sort_by(|a, b| a.0.cmp(&b.0));

    // 按 (rel_dir, stem_lower) 聚合画面组：非图像媒体（视频/录音）独立成项；同目录同 stem 的栅格主图与配对 RAW 折叠为一组。
    struct PreviewGroup {
        rel_path: String,
        primary: photo_engine::scanner::ScannedImportFile,
        paired_raws: Vec<photo_engine::scanner::ScannedImportFile>,
    }
    struct StemBucket {
        rasters: Vec<(String, photo_engine::scanner::ScannedImportFile)>,
        raws: Vec<(String, photo_engine::scanner::ScannedImportFile)>,
    }
    enum OrderedSlot {
        Standalone(PreviewGroup),
        ImageBucket(usize),
    }

    let mut slots: Vec<OrderedSlot> = Vec::new();
    let mut buckets: Vec<StemBucket> = Vec::new();
    let mut bucket_index: HashMap<(String, String), usize> = HashMap::new();

    for (rel_norm, rel_dir, f) in valid_files {
        if f.format.is_other() {
            slots.push(OrderedSlot::Standalone(PreviewGroup {
                rel_path: rel_norm,
                primary: f,
                paired_raws: Vec::new(),
            }));
            continue;
        }
        let rel_dir_key = if cfg!(windows) {
            rel_dir.to_ascii_lowercase()
        } else {
            rel_dir
        };
        let stem_lower = f
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let key = (rel_dir_key, stem_lower);
        let idx = match bucket_index.get(&key).copied() {
            Some(i) => i,
            None => {
                let i = buckets.len();
                bucket_index.insert(key, i);
                buckets.push(StemBucket {
                    rasters: Vec::new(),
                    raws: Vec::new(),
                });
                slots.push(OrderedSlot::ImageBucket(i));
                i
            }
        };
        if matches!(f.format, photo_domain::ImageFormat::Raw(_)) {
            buckets[idx].raws.push((rel_norm, f));
        } else {
            buckets[idx].rasters.push((rel_norm, f));
        }
    }

    let raster_priority = |fmt: &photo_domain::ImageFormat| -> u8 {
        match fmt {
            photo_domain::ImageFormat::Jpeg => 0,
            photo_domain::ImageFormat::Heif => 1,
            photo_domain::ImageFormat::Png => 2,
            photo_domain::ImageFormat::Tiff => 3,
            photo_domain::ImageFormat::WebP => 4,
            photo_domain::ImageFormat::Bmp => 5,
            photo_domain::ImageFormat::Gif => 6,
            _ => 7,
        }
    };

    let mut groups: Vec<PreviewGroup> = Vec::with_capacity(slots.len());
    let mut bucket_opts: Vec<Option<StemBucket>> = buckets.into_iter().map(Some).collect();
    for slot in slots {
        match slot {
            OrderedSlot::Standalone(g) => groups.push(g),
            OrderedSlot::ImageBucket(i) => {
                let Some(mut b) = bucket_opts[i].take() else {
                    continue;
                };
                b.rasters
                    .sort_by_key(|(_, f)| raster_priority(&f.format));
                if !b.rasters.is_empty() && !b.raws.is_empty() {
                    let (primary_rel, primary_file) = b.rasters.remove(0);
                    let paired_raws = b.raws.into_iter().map(|(_, r)| r).collect();
                    groups.push(PreviewGroup {
                        rel_path: primary_rel,
                        primary: primary_file,
                        paired_raws,
                    });
                    for (extra_rel, extra_raster) in b.rasters {
                        groups.push(PreviewGroup {
                            rel_path: extra_rel,
                            primary: extra_raster,
                            paired_raws: Vec::new(),
                        });
                    }
                } else {
                    for (rel_p, raster) in b.rasters {
                        groups.push(PreviewGroup {
                            rel_path: rel_p,
                            primary: raster,
                            paired_raws: Vec::new(),
                        });
                    }
                    for (rel_p, raw) in b.raws {
                        groups.push(PreviewGroup {
                            rel_path: rel_p,
                            primary: raw,
                            paired_raws: Vec::new(),
                        });
                    }
                }
            }
        }
    }

    // 只读加载跨会话导入账本 L1 索引与零写卡缩略图缓存键（缓存文件/目录不存在时不创建任何新文件）。
    let l1_map = cfg_dir
        .as_ref()
        .map(|d| d.join("import_ledger.db"))
        .filter(|p| p.is_file())
        .and_then(|p| photo_engine::import_ledger::ImportLedger::open(&p).ok())
        .and_then(|ledger| ledger.load_volume_l1_map(&source_volume_id).ok())
        .unwrap_or_default();

    let import_thumb_cache = cfg_dir
        .as_ref()
        .map(|d| d.join("import-thumbs"))
        .filter(|d| d.is_dir())
        .map(photo_engine::thumbnail::ThumbnailCache::lazy);
    let existing_thumb_keys: HashSet<String> = import_thumb_cache
        .as_ref()
        .map(photo_engine::thumbnail::ThumbnailCache::scan_existing_keys)
        .unwrap_or_default();

    let mut total_files: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut date_buckets_map: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut items_json: Vec<JsonValue> = Vec::with_capacity(groups.len());

    for g in &groups {
        let mut xmp_seen: HashSet<String> = HashSet::new();
        let mut xmp_bytes: u64 = 0;
        for sidecar in g
            .primary
            .xmp_sidecar
            .iter()
            .chain(g.paired_raws.iter().filter_map(|r| r.xmp_sidecar.as_ref()))
        {
            let key = if cfg!(windows) {
                sidecar.to_string_lossy().to_ascii_lowercase()
            } else {
                sidecar.to_string_lossy().to_string()
            };
            if xmp_seen.insert(key) {
                let sz = std::fs::symlink_metadata(sidecar)
                    .ok()
                    .filter(|m| m.file_type().is_file())
                    .map(|m| m.len())
                    .unwrap_or(0);
                xmp_bytes = xmp_bytes.saturating_add(sz);
            }
        }
        let has_xmp = !xmp_seen.is_empty();
        let raw_bytes: u64 = g.paired_raws.iter().map(|r| r.size).sum();
        let group_bytes = g
            .primary
            .size
            .saturating_add(raw_bytes)
            .saturating_add(xmp_bytes);
        let group_files = 1 + g.paired_raws.len() + xmp_seen.len();
        total_files += group_files;
        total_bytes = total_bytes.saturating_add(group_bytes);

        // 拍摄日期：优先组内真 EXIF（ExifOriginal > CreateDate），全组无真 EXIF 再回退 FileMtime。
        let mut exif_orig: Option<&photo_engine::exif::CaptureDate> = None;
        let mut exif_create: Option<&photo_engine::exif::CaptureDate> = None;
        let mut mtime_fallback: Option<&photo_engine::exif::CaptureDate> = None;
        for member in std::iter::once(&g.primary).chain(g.paired_raws.iter()) {
            if let Some(ref cd) = member.capture_date {
                match cd.source {
                    CaptureDateSource::ExifOriginal => {
                        exif_orig = Some(cd);
                        break;
                    }
                    CaptureDateSource::CreateDate => {
                        if exif_create.is_none() {
                            exif_create = Some(cd);
                        }
                    }
                    CaptureDateSource::FileMtime => {
                        if mtime_fallback.is_none() {
                            mtime_fallback = Some(cd);
                        }
                    }
                }
            }
        }
        let chosen_date = exif_orig.or(exif_create).or(mtime_fallback);
        let date_taken = chosen_date.map(|d| d.date_time.as_str());
        let date_bucket = chosen_date.map(|d| d.date_ymd.as_str());

        // L1 零读卡账本判重
        let is_l1_dup = if l1_map.is_empty() {
            false
        } else if l1_map.contains_key(&(
            g.rel_path.clone(),
            g.primary.size,
            g.primary.mtime_secs,
        )) {
            true
        } else if let Ok(canon_file) = std::fs::canonicalize(&g.primary.path)
            && let Ok(canon_rel) = canon_file.strip_prefix(&source_canon)
        {
            let canon_rel_norm = canon_rel.to_string_lossy().replace('\\', "/");
            l1_map.contains_key(&(canon_rel_norm, g.primary.size, g.primary.mtime_secs))
        } else {
            false
        };

        if let Some(ymd) = date_bucket {
            let entry = date_buckets_map
                .entry(ymd.to_owned())
                .or_insert((0usize, 0usize));
            entry.0 += 1;
            if !is_l1_dup {
                entry.1 += 1;
            }
        }

        let is_video = photo_domain::MediaKind::from_path(&g.primary.path).is_video();
        let thumb_uri: Option<String> = if !is_video
            && !g.primary.format.is_other()
            && !existing_thumb_keys.is_empty()
            && let Some(ref cache) = import_thumb_cache
        {
            let src_raw = photo_domain::SourceFile {
                path: g.primary.path.clone(),
                format: g.primary.format.clone(),
                file_size: Some(g.primary.size),
            };
            let key_raw = cache.cache_key(&src_raw, GRID_THUMB_SIZE, "std");
            if existing_thumb_keys.contains(&key_raw) {
                Some(
                    ensure_absolute_path(cache.path_for_key(&key_raw))
                        .to_string_lossy()
                        .to_string(),
                )
            } else {
                let abs_p = ensure_absolute_path(g.primary.path.clone());
                let src_abs = photo_domain::SourceFile {
                    path: abs_p,
                    format: g.primary.format.clone(),
                    file_size: Some(g.primary.size),
                };
                let key_abs = cache.cache_key(&src_abs, GRID_THUMB_SIZE, "std");
                existing_thumb_keys.contains(&key_abs).then(|| {
                    ensure_absolute_path(cache.path_for_key(&key_abs))
                        .to_string_lossy()
                        .to_string()
                })
            }
        } else {
            None
        };

        let format_str = match &g.primary.format {
            photo_domain::ImageFormat::Jpeg => "JPG".to_owned(),
            photo_domain::ImageFormat::Raw(r) => r.clone(),
            photo_domain::ImageFormat::Other => g
                .primary
                .path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "OTHER".to_owned()),
            other => other.to_string(),
        };
        let primary_path_str = g.primary.path.to_string_lossy().to_string();
        let paired_raw_str = g
            .paired_raws
            .first()
            .map(|r| r.path.to_string_lossy().to_string());

        let mut row = serde_json::Map::new();
        row.insert("path".into(), JsonValue::from(primary_path_str.as_str()));
        row.insert("name".into(), JsonValue::from(g.primary.file_name.as_str()));
        row.insert("format".into(), JsonValue::from(format_str.as_str()));
        row.insert("size".into(), JsonValue::from(group_bytes));
        row.insert("isVideo".into(), JsonValue::from(is_video));
        row.insert(
            "dateTaken".into(),
            match date_taken {
                Some(d) => JsonValue::from(d),
                None => JsonValue::Null,
            },
        );
        row.insert(
            "dateBucket".into(),
            match date_bucket {
                Some(d) => JsonValue::from(d),
                None => JsonValue::Null,
            },
        );
        row.insert(
            "pairedRawPath".into(),
            match paired_raw_str.as_deref() {
                Some(p) => JsonValue::from(p),
                None => JsonValue::Null,
            },
        );
        row.insert("hasXmp".into(), JsonValue::from(has_xmp));
        row.insert("isDuplicate".into(), JsonValue::from(is_l1_dup));
        row.insert(
            "duplicateReason".into(),
            if is_l1_dup {
                JsonValue::from("ledger_l1")
            } else {
                JsonValue::Null
            },
        );
        row.insert(
            "thumb".into(),
            match thumb_uri.as_deref() {
                Some(t) => JsonValue::from(t),
                None => JsonValue::Null,
            },
        );
        items_json.push(JsonValue::Object(row));
    }

    // dateBuckets 按日期倒序排列（最新拍摄日期在前）。
    let date_buckets: Vec<JsonValue> = date_buckets_map
        .into_iter()
        .rev()
        .map(|(date, (count, new_count))| {
            let mut b = serde_json::Map::new();
            b.insert("date".into(), JsonValue::from(date));
            b.insert("count".into(), JsonValue::from(count as u64));
            b.insert("newCount".into(), JsonValue::from(new_count as u64));
            JsonValue::Object(b)
        })
        .collect();

    let total = items_json.len();
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("dir".into(), JsonValue::from(trimmed));
    out.insert("recursive".into(), JsonValue::from(recursive));
    out.insert("isRemovable".into(), JsonValue::from(is_removable));
    out.insert("isReadOnly".into(), JsonValue::from(is_read_only));
    out.insert(
        "dcimPath".into(),
        match dcim_path.as_deref() {
            Some(p) => JsonValue::from(p),
            None => JsonValue::Null,
        },
    );
    out.insert("total".into(), JsonValue::from(total as u64));
    out.insert("totalFiles".into(), JsonValue::from(total_files as u64));
    out.insert("totalBytes".into(), JsonValue::from(total_bytes));
    out.insert("dateBuckets".into(), JsonValue::Array(date_buckets));
    out.insert("items".into(), JsonValue::Array(items_json));
    JsonValue::Object(out)
}

/// 纯线程安全实现：零写卡生成或读取导入预览缩略图。
fn import_thumbs_impl(request: String, cfg_dir: Option<std::path::PathBuf>) -> JsonValue {
    const MAX_IMPORT_THUMB_BATCH: usize = 64;

    let parsed: JsonValue = match serde_json::from_str(&request) {
        Ok(v) => v,
        Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
    };
    let Some(paths_arr) = parsed.get("paths").and_then(JsonValue::as_array) else {
        return error_json("命令 importThumbs 缺少 paths 数组".to_owned());
    };
    let Some(cfg_dir) = cfg_dir else {
        return error_json("无法定位导入缩略图缓存目录".to_owned());
    };
    let cache = photo_engine::thumbnail::ThumbnailCache::lazy(cfg_dir.join("import-thumbs"));
    let mut thumbs = serde_json::Map::new();

    for item in paths_arr.iter().take(MAX_IMPORT_THUMB_BATCH) {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let src_path = std::path::PathBuf::from(trimmed);
        let Ok(lmeta) = std::fs::symlink_metadata(&src_path) else {
            thumbs.insert(raw.to_owned(), JsonValue::Null);
            continue;
        };
        if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() || lmeta.len() == 0 {
            thumbs.insert(raw.to_owned(), JsonValue::Null);
            continue;
        }
        let Some(ext) = src_path.extension().and_then(|e| e.to_str()) else {
            thumbs.insert(raw.to_owned(), JsonValue::Null);
            continue;
        };
        let Some(fmt) = photo_domain::ImageFormat::from_extension(ext) else {
            thumbs.insert(raw.to_owned(), JsonValue::Null);
            continue;
        };
        if fmt.is_other() {
            thumbs.insert(raw.to_owned(), JsonValue::Null);
            continue;
        }
        let source = photo_domain::SourceFile {
            path: src_path,
            format: fmt,
            file_size: Some(lmeta.len()),
        };
        let expected = cache.expected_path(&source, GRID_THUMB_SIZE, "std");
        let ready = if expected
            .metadata()
            .ok()
            .is_some_and(|m| m.is_file() && m.len() > 0)
        {
            true
        } else {
            cache
                .get_or_generate_fast_thumb(&source, GRID_THUMB_SIZE, None)
                .is_ok()
                && expected
                    .metadata()
                    .ok()
                    .is_some_and(|m| m.is_file() && m.len() > 0)
        };
        if ready {
            let uri = ensure_absolute_path(expected).to_string_lossy().to_string();
            thumbs.insert(raw.to_owned(), JsonValue::from(uri));
        } else {
            thumbs.insert(raw.to_owned(), JsonValue::Null);
        }
    }

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("thumbs".into(), JsonValue::Object(thumbs));
    JsonValue::Object(out)
}

/// 纯线程安全实现：根据预解析的 `ImportRequest` 执行只读导入预检。
fn plan_import_from_req(req: pitta_tasks::ImportRequest) -> JsonValue {
    match pitta_tasks::plan_import_folder(&req) {
        Ok(summary) => {
            let sample_dest = summary.sample_destination.map(|p| {
                crate::clipboard::strip_windows_verbatim_prefix(p)
                    .to_string_lossy()
                    .to_string()
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert(
                "toTransferGroups".into(),
                JsonValue::from(summary.to_transfer_groups as u64),
            );
            out.insert(
                "toTransferFiles".into(),
                JsonValue::from(summary.to_transfer_files as u64),
            );
            out.insert(
                "duplicateCount".into(),
                JsonValue::from(summary.duplicate_count as u64),
            );
            out.insert(
                "conflictCount".into(),
                JsonValue::from(summary.conflict_count as u64),
            );
            out.insert("totalBytes".into(), JsonValue::from(summary.total_bytes));
            out.insert("availableBytes".into(), opt_u64(summary.available_bytes));
            out.insert(
                "insufficientSpace".into(),
                JsonValue::from(summary.insufficient_space),
            );
            out.insert(
                "sampleDestination".into(),
                match sample_dest.as_deref() {
                    Some(s) => JsonValue::from(s),
                    None => JsonValue::Null,
                },
            );
            out.insert(
                "isSourceRemovable".into(),
                JsonValue::from(summary.is_source_removable),
            );
            out.insert(
                "isSourceReadOnly".into(),
                JsonValue::from(summary.is_source_read_only),
            );
            JsonValue::Object(out)
        }
        Err(err) => error_json(err.to_string()),
    }
}

#[cfg(test)]
fn scan_import_source_sync(dir: String, recursive: bool) -> JsonValue {
    let cfg_dir = resolve_import_config_dir();
    scan_import_source_impl(dir, recursive, cfg_dir)
}

#[cfg(test)]
fn import_thumbs_sync(request: String) -> JsonValue {
    let cfg_dir = resolve_import_config_dir();
    import_thumbs_impl(request, cfg_dir)
}

#[cfg(test)]
fn plan_import_sync(request: String) -> JsonValue {
    let parsed: JsonValue = match serde_json::from_str(&request) {
        Ok(v) => v,
        Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
    };
    let req = match build_import_request_from_json(&parsed) {
        Ok((req, _meta)) => req,
        Err(err) => return error_json(err),
    };
    plan_import_from_req(req)
}

/// 解析 `ImportFolder` 与 `planImport` 共用的请求参数及显式标记。
struct ParsedImportRequestMeta {
    auto_open_destination: bool,
    auto_recognize: bool,
    has_explicit_subdir_rule: bool,
    has_explicit_template: bool,
    has_explicit_recursive: bool,
    has_explicit_skip_duplicates: bool,
    has_explicit_pair_raw: bool,
    has_explicit_auto_open: bool,
    has_explicit_auto_recognize: bool,
}

fn subdir_rule_to_import_config(
    rule: pitta_tasks::import_export::SubdirRule,
) -> photo_config::ImportSubdirRule {
    use pitta_tasks::import_export::SubdirRule as R;
    match rule {
        R::None => photo_config::ImportSubdirRule::Flat,
        R::PreserveSource => photo_config::ImportSubdirRule::PreserveSource,
        R::Date => photo_config::ImportSubdirRule::ByDateFlat,
        R::YearMonth | R::ByDateYmd => photo_config::ImportSubdirRule::ByDateYmd,
        R::ByDateY_Ymd => photo_config::ImportSubdirRule::ByDateY_Ymd,
    }
}

fn build_import_request_from_json(
    parsed: &JsonValue,
) -> Result<(pitta_tasks::ImportRequest, ParsedImportRequestMeta), String> {
    let Some(source) = parsed
        .get("source")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err("命令 ImportFolder 缺少 source".to_owned());
    };

    let (current_dir, import_cfg, dest_thumb_cache_dir) = with_store(|store| {
        store.read(|s| {
            (
                s.current_dir.clone(),
                s.config().import.clone(),
                s.image_manager
                    .thumbnail_cache_dir()
                    .map(std::path::Path::to_path_buf),
            )
        })
    });

    let explicit_dest = parsed
        .get("dest")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    let dest = match explicit_dest
        .or(current_dir)
        .or_else(|| {
            import_cfg
                .last_destination
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from)
        }) {
        Some(d) => d,
        None => return Err("命令 ImportFolder 缺少 dest（且当前未打开目录）".to_owned()),
    };

    let raw_tpl = parsed
        .get("template")
        .or_else(|| parsed.get("nameTemplate"))
        .and_then(JsonValue::as_str);
    let has_explicit_template = raw_tpl.is_some();
    let template = raw_tpl.unwrap_or("{name}").to_owned();

    let on_conflict = match parsed.get("onConflict").and_then(JsonValue::as_str) {
        Some(raw) if !raw.trim().is_empty() => match pitta_tasks::ConflictPolicy::parse(raw) {
            Some(policy) => policy,
            None => return Err(format!("未知 onConflict: {raw}")),
        },
        _ => pitta_tasks::ConflictPolicy::Rename,
    };

    let has_explicit_recursive = parsed.get("recursive").and_then(JsonValue::as_bool).is_some();
    let recursive = parsed
        .get("recursive")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);

    let mode = match parsed.get("mode").and_then(JsonValue::as_str) {
        Some(raw) if !raw.trim().is_empty() => {
            match pitta_tasks::import_export::ImportMode::parse(raw) {
                Some(m) => m,
                None => return Err(format!("未知 mode: {raw}")),
            }
        }
        _ => pitta_tasks::import_export::ImportMode::Copy,
    };

    let raw_rule = parsed
        .get("subdirRule")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty());
    let has_explicit_subdir_rule = raw_rule.is_some();
    let subdir_rule = match raw_rule {
        Some(raw) => match pitta_tasks::import_export::SubdirRule::parse(raw) {
            Some(r) => r,
            None => return Err(format!("未知 subdirRule: {raw}")),
        },
        None => pitta_tasks::import_export::SubdirRule::None,
    };

    let selected_paths = parsed
        .get("selectedPaths")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());

    let explicit_skip_dup = parsed.get("skipDuplicates").and_then(JsonValue::as_bool);
    let has_explicit_skip_duplicates = explicit_skip_dup.is_some();
    let skip_duplicates = match explicit_skip_dup {
        Some(b) => b,
        None if on_conflict == pitta_tasks::ConflictPolicy::Overwrite => false,
        None => import_cfg.skip_duplicates,
    };

    let explicit_pair_raw = parsed.get("pairRawAndXmp").and_then(JsonValue::as_bool);
    let has_explicit_pair_raw = explicit_pair_raw.is_some();
    let pair_raw_and_xmp = explicit_pair_raw.unwrap_or(import_cfg.pair_raw_and_xmp);

    let allow_writable_removable_move = parsed
        .get("allowWritableRemovableMove")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);

    let explicit_auto_open = parsed
        .get("autoOpenDestination")
        .and_then(JsonValue::as_bool);
    let has_explicit_auto_open = explicit_auto_open.is_some();
    let auto_open_destination = explicit_auto_open.unwrap_or(import_cfg.auto_open_destination);

    let explicit_auto_rec = parsed.get("autoRecognize").and_then(JsonValue::as_bool);
    let has_explicit_auto_recognize = explicit_auto_rec.is_some();
    let auto_recognize = explicit_auto_rec.unwrap_or(false);

    let cfg_dir = resolve_import_config_dir();
    let ledger_path = cfg_dir.as_ref().map(|d| d.join("import_ledger.db"));
    let import_thumb_cache_dir = cfg_dir.as_ref().map(|d| d.join("import-thumbs"));

    let req = pitta_tasks::ImportRequest {
        source: std::path::PathBuf::from(source),
        dest,
        template,
        on_conflict,
        recursive,
        mode,
        subdir_rule,
        selected_paths,
        skip_duplicates,
        pair_raw_and_xmp,
        allow_writable_removable_move,
        ledger_path,
        import_thumb_cache_dir,
        dest_thumb_cache_dir,
    };
    let meta = ParsedImportRequestMeta {
        auto_open_destination,
        auto_recognize,
        has_explicit_subdir_rule,
        has_explicit_template,
        has_explicit_recursive,
        has_explicit_skip_duplicates,
        has_explicit_pair_raw,
        has_explicit_auto_open,
        has_explicit_auto_recognize,
    };
    Ok((req, meta))
}

/// 将指定目录（含路由子目录）的 `folder_db` 识别记录按直接父目录规范键同步至 `global_db`。
fn sync_folder_recognitions_to_global_db(
    dir: &std::path::Path,
    items: &[photo_domain::CaptureMeta],
    folder_db: &photo_engine::folder_db::FolderDb,
    global_db: &photo_engine::global_db::GlobalDb,
    cancel: &std::sync::atomic::AtomicBool,
) {
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::Ordering;

    if cancel.load(Ordering::Acquire) {
        return;
    }
    let geo_overrides = folder_db.get_geo_overrides().unwrap_or_default();
    let mut item_geo: HashMap<String, (Option<String>, Option<f64>, Option<f64>, Option<String>)> =
        HashMap::with_capacity(items.len());
    let mut sub_dirs: HashSet<std::path::PathBuf> = HashSet::new();
    for meta in items {
        let p = std::path::Path::new(&meta.primary_path);
        if let Some(parent) = p.parent()
            && parent != dir
            && parent.starts_with(dir)
        {
            sub_dirs.insert(parent.to_path_buf());
        }
        let rel = pitta_state::state::rel_path_for_capture(Some(dir), &meta.primary_path);
        let ov = geo_overrides
            .get(&rel)
            .or_else(|| geo_overrides.get(&meta.primary_path));
        let (lat, lon, loc) = match ov {
            Some(o) if pitta_model::is_valid_gps_coord(o.lat, o.lon) => (
                Some(o.lat),
                Some(o.lon),
                o.location_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            ),
            _ => (meta.gps_lat, meta.gps_lon, None),
        };
        item_geo.insert(rel, (meta.date_taken.clone(), lat, lon, loc));
    }

    let mut rows_by_folder: HashMap<String, Vec<photo_engine::global_db::SpeciesRow>> =
        HashMap::new();
    let mut stale_by_folder: HashMap<String, Vec<String>> = HashMap::new();
    rows_by_folder
        .entry(dir.to_string_lossy().to_string())
        .or_default();
    for sub in &sub_dirs {
        rows_by_folder
            .entry(sub.to_string_lossy().to_string())
            .or_default();
    }

    let mut recs = folder_db.all_recognitions().unwrap_or_default();
    for sub in &sub_dirs {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let Ok(prefix) = sub.strip_prefix(dir) else {
            continue;
        };
        let prefix_norm = prefix.to_string_lossy().replace('\\', "/");
        if let Some(sub_db) = folder_db.open_routed_dir(sub)
            && let Ok(sub_recs) = sub_db.all_recognitions()
        {
            for (rel, rec) in sub_recs {
                recs.push((format!("{prefix_norm}/{rel}"), rec));
            }
        }
    }

    if cancel.load(Ordering::Acquire) {
        return;
    }
    for (rel, rec) in &recs {
        let norm_rel = rel.replace('\\', "/");
        let (folder_str, file_rel) =
            photo_engine::global_db::canonical_photo_key(dir, &norm_rel);
        let (date, lat, lon, loc) = item_geo
            .get(&norm_rel)
            .cloned()
            .unwrap_or((None, None, None, None));
        let new_rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
            &folder_str,
            &file_rel,
            rec,
            date.as_deref(),
            lat,
            lon,
            None,
            loc.as_deref(),
        );
        if new_rows.is_empty() {
            stale_by_folder
                .entry(folder_str)
                .or_default()
                .push(file_rel);
        } else {
            rows_by_folder
                .entry(folder_str)
                .or_default()
                .extend(new_rows);
        }
    }
    for (folder_str, rows) in &rows_by_folder {
        let _ = global_db.replace_folder(folder_str, rows);
    }
    for (folder_str, stale) in &stale_by_folder {
        if !stale.is_empty() {
            let _ = global_db.delete_rows(folder_str, stale);
        }
    }
}

/// 原地入库后台对单个本地目录提取增量 EXIF 并落入 `folder_db`（无 exiftool 时回退 64KB 头部快读拍摄时间）。
fn enrich_items_exif_and_persist(
    dir: &std::path::Path,
    items: &mut [photo_domain::CaptureMeta],
    folder_db: Option<&photo_engine::folder_db::FolderDb>,
    cancel: &std::sync::atomic::AtomicBool,
) {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;

    const EXIF_BATCH_SIZE: usize = 32;
    let is_removable = photo_engine::removable::drive_of_path(dir).is_some();

    let mut candidates: Vec<(usize, PathBuf, photo_domain::ImageFormat)> = Vec::new();
    for (idx, meta) in items.iter().enumerate() {
        if !meta.is_image() || (meta.camera_make.is_some() && meta.date_taken.is_some()) {
            continue;
        }
        let p = Path::new(&meta.primary_path);
        if let Some(ext) = p.extension().and_then(|e| e.to_str())
            && let Some(fmt) = photo_domain::ImageFormat::from_extension(ext)
            && !fmt.is_other()
        {
            candidates.push((idx, p.to_path_buf(), fmt));
        }
    }
    if candidates.is_empty() {
        return;
    }

    let _exif_guard = EXIF_TASK_LOCK.lock();
    if let Some(db) = folder_db {
        let cached = db.all_exif().unwrap_or_default();
        candidates.retain(|(_, path, _)| {
            let Ok(meta) = std::fs::metadata(path) else {
                return false;
            };
            let size = meta.len() as i64;
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);
            let rel = pitta_state::state::rel_path_for_capture(Some(dir), &path.to_string_lossy());
            let key_abs = path.to_string_lossy().to_string();
            let hit = cached.get(&rel).or_else(|| cached.get(&key_abs));
            !matches!(hit, Some(row) if row.file_size == size && row.mtime_ns == mtime_ns)
        });
    }
    if candidates.is_empty() {
        return;
    }

    let mut shutdown_guard = ExifShutdownGuard {
        should_shutdown: false,
    };
    for chunk in candidates.chunks(EXIF_BATCH_SIZE) {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let files: Vec<(PathBuf, photo_domain::ImageFormat)> = chunk
            .iter()
            .map(|(_, p, f)| (p.clone(), f.clone()))
            .collect();
        shutdown_guard.should_shutdown = true;
        let results = photo_engine::exif::extract_batch(&files);
        let mut batch: Vec<(usize, PathBuf, photo_domain::ExifMetadata)> =
            Vec::with_capacity(chunk.len());
        for ((idx, path, fmt), (_, res)) in chunk.iter().zip(results.into_iter()) {
            match res {
                Ok(meta) => batch.push((*idx, path.clone(), meta)),
                Err(_) => {
                    if items[*idx].date_taken.is_none()
                        && let Some(cd) = photo_engine::exif::read_capture_date_fast(path, fmt)
                    {
                        items[*idx].date_taken = Some(cd.date_time);
                    }
                }
            }
        }
        if cancel.load(Ordering::Acquire) {
            break;
        }
        if !batch.is_empty() {
            if !is_removable && let Some(db) = folder_db {
                let refs: Vec<(&Path, &photo_domain::ExifMetadata)> =
                    batch.iter().map(|(_, p, m)| (p.as_path(), m)).collect();
                let _ = db.put_exif_batch(&refs);
            }
            for (idx, _, exif) in batch {
                items[idx].enrich_with_exif(&exif);
            }
            if let Some(db) = folder_db
                && let Ok(geo_ov) = db.get_geo_overrides()
                && !geo_ov.is_empty()
            {
                for item in items.iter_mut() {
                    let rel = pitta_state::state::rel_path_for_capture(Some(dir), &item.primary_path);
                    if let Some(ov) = geo_ov.get(&rel).or_else(|| geo_ov.get(&item.primary_path))
                        && pitta_model::is_valid_gps_coord(ov.lat, ov.lon)
                    {
                        item.gps_lat = Some(ov.lat);
                        item.gps_lon = Some(ov.lon);
                    }
                }
            }
        }
    }
    drop(shutdown_guard);
}

/// 多目录原地入库时为非首目录执行后台批量识别并直接落入该目录 `folder_db` 与 `global_db`。
#[allow(clippy::too_many_arguments)]
fn run_background_folder_recognition(
    dir: &std::path::Path,
    items: &[photo_domain::CaptureMeta],
    config: &photo_config::AppConfig,
    has_global_history: bool,
    global_db: Option<&photo_engine::global_db::GlobalDb>,
    shared_recognizer: &pitta_state::SharedRecognizer,
    recognizer_resident: &Arc<std::sync::atomic::AtomicBool>,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
) {
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;

    let use_focus = config.detection_source == photo_config::DetectionSource::Focus;
    let mut targets = Vec::new();
    let mut target_meta: HashMap<usize, (String, Option<String>, Option<f64>, Option<f64>)> =
        HashMap::new();
    for (idx, meta) in items.iter().enumerate() {
        if !meta.is_image() {
            continue;
        }
        let rel_path =
            pitta_state::state::rel_path_for_capture(Some(dir), &meta.primary_path);
        target_meta.insert(
            idx,
            (
                rel_path.clone(),
                meta.date_taken.clone(),
                meta.gps_lat,
                meta.gps_lon,
            ),
        );
        targets.push(pitta_tasks::RecognizeTarget {
            index: idx,
            rel_path,
            capture: pitta_tasks::capture_of(meta),
            already_recognized: meta.recognition_status.is_some(),
            human_verified: meta.human_verified,
            focus_point: if use_focus { meta.focus_point } else { None },
        });
    }
    if targets.is_empty() {
        return;
    }

    let mut guard = shared_recognizer.lock();
    if guard.is_none() {
        match pitta_tasks::try_build_recognizer(config, has_global_history) {
            Ok(rec) => {
                recognizer_resident.store(true, Ordering::Release);
                *guard = Some(rec);
            }
            Err(_) => return,
        }
    }
    let Some(recognizer) = guard.as_mut() else {
        return;
    };
    let region_spec = photo_recognize::format_region_spec(
        &config.recognition_country,
        &config.recognition_region,
    );
    recognizer.set_region(&region_spec);
    let options = pitta_tasks::recognize_options_from_config(config);
    let _ = pitta_tasks::run_recognition_batch_with_options(
        recognizer,
        &targets,
        false,
        options,
        Some(dir),
        cancel,
        |item_idx, rec| {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            if let (Some(gdb), Some((rel_path, date_taken, lat, lon))) =
                (global_db, target_meta.get(&item_idx))
            {
                let (folder_str, file_rel) =
                    photo_engine::global_db::canonical_photo_key(dir, rel_path);
                let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                    &folder_str,
                    &file_rel,
                    &rec,
                    date_taken.as_deref(),
                    *lat,
                    *lon,
                    None,
                    None,
                );
                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
            }
        },
        |_, _, _| {},
    );
}

/// 检查目标目录是否与源目录相同或位于源目录内部（兼容 Windows `\\?\` 前缀、不存在的未来子目录及大小写不敏感）。
fn is_dest_inside_source(src: &std::path::Path, dest: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| -> std::path::PathBuf {
        let abs = std::fs::canonicalize(p)
            .or_else(|_| std::path::absolute(p))
            .unwrap_or_else(|_| p.to_path_buf());
        let stripped = crate::clipboard::strip_windows_verbatim_prefix(abs);
        let mut out = std::path::PathBuf::new();
        for comp in stripped.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    };
    let s = norm(src);
    let d = norm(dest);
    #[cfg(windows)]
    {
        let s_parts: Vec<String> = s
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        let d_parts: Vec<String> = d
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        d_parts.len() >= s_parts.len() && d_parts[..s_parts.len()] == s_parts[..]
    }
    #[cfg(not(windows))]
    {
        d == s || d.starts_with(&s)
    }
}

/// 批量复制或移动的共用入口。
fn batch_copy_move(request: String, is_move: bool) -> JsonValue {
    let parsed: JsonValue = match serde_json::from_str(&request) {
        Ok(v) => v,
        Err(e) => return error_json(format!("请求不是有效 JSON: {e}")),
    };
    let Some(dest_str) = parsed.get("dest").and_then(JsonValue::as_str).map(str::trim) else {
        return error_json("缺少 dest".to_owned());
    };
    if dest_str.is_empty() {
        return error_json("目标目录不能为空".to_owned());
    }
    let on_conflict = parsed
        .get("onConflict")
        .and_then(JsonValue::as_str)
        .and_then(pitta_tasks::OnConflict::parse)
        .unwrap_or(pitta_tasks::OnConflict::Rename);
    let scope = parsed
        .get("scope")
        .and_then(JsonValue::as_str)
        .unwrap_or("selected");
    let pair_raw = parsed
        .get("pairRaw")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let (current, paths) = batch_target_paths(scope, pair_raw);
    if paths.is_empty() {
        let msg = if matches!(scope, "visible" | "filtered") {
            "当前可见范围内没有照片"
        } else {
            "没有选中的照片"
        };
        return error_json(msg.to_owned());
    }
    let dest = std::path::PathBuf::from(dest_str);
    if let Some(src_dir) = current.as_deref() {
        if is_dest_inside_source(src_dir, &dest) {
            return error_json("目标目录不能与当前目录相同或位于当前目录内部".to_owned());
        }
    }
    let (folder_db, global_db) =
        with_store(|store| store.read(|s| (s.folder_db.clone(), s.global_db.clone())));
    let count = paths.len();
    let verb = if is_move { "移动" } else { "复制" };
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    let task_key = if is_move { TaskKey::Move } else { TaskKey::Copy };
    with_service(|service| {
        let started = service.start_blocking(task_key.clone(), Some(if is_move { "move" } else { "copy" }.to_owned().into()), move |ctx| {
            let cancel = ctx.cancel_token();
            let result = if is_move {
                pitta_tasks::move_files_with_dbs(
                    &paths,
                    &dest,
                    on_conflict,
                    folder_db.as_ref(),
                    global_db.as_ref(),
                    cancel.flag(),
                )
            } else {
                pitta_tasks::copy_files_with_dbs(
                    current.as_deref(),
                    &paths,
                    &dest,
                    on_conflict,
                    folder_db.as_ref(),
                    global_db.as_ref(),
                    cancel.flag(),
                )
            };
            let result = match result {
                Ok(r) => r,
                Err(e) => pitta_tasks::FileOpResult {
                    outcome: pitta_tasks::FileOpOutcome { done: 0, failed: count, unundoable: 0, first_error: Some(e.to_string()) },
                    undo_ops: Vec::new(),
                },
            };
            run_file_op_finish(&finish_queue, &wake_hub, ctx, result, verb, is_move);
        });
        match started.record() {
            Some(record) => {
                service.sync_generation(&task_key);
                notify_tasks_domain();
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("generation".into(), JsonValue::from(record.generation.get()));
                out.insert("count".into(), JsonValue::from(count as u64));
                JsonValue::Object(out)
            }
            None => error_json(format!("{verb}任务未启动")),
        }
    })
}

/// 文件操作任务的收尾：已落盘产生的 `UndoOp` 经不随世代丢弃的无条件通道记入 `op_journal`，
/// 状态栏消息与重扫请求随后写回引擎线程。
fn run_file_op_finish(
    finish_queue: &FinishQueue,
    wake_hub: &EngineWakeHub,
    ctx: Arc<pitta_tasks::TaskHandle>,
    mut result: pitta_tasks::FileOpResult,
    verb: &'static str,
    needs_rescan: bool,
) {
    let succeeded = result.outcome.is_ok();
    let has_disk_changes = needs_rescan && result.outcome.done > 0;
    let should_rescan = has_disk_changes;
    let undo_ops = std::mem::take(&mut result.undo_ops);
    if !undo_ops.is_empty() {
        commit_unconditional_and_wake(wake_hub, &ctx, move |state| {
            state.op_journal.record(undo_ops);
            Applied::none()
        });
    }
    commit_and_wake(wake_hub, &ctx, move |state| {
        pitta_tasks::apply_outcome(state, verb, &result, needs_rescan)
    });
    let state = if succeeded {
        pitta_tasks::TaskState::Succeeded
    } else {
        pitta_tasks::TaskState::Failed
    };
    finish_on_engine(
        finish_queue,
        wake_hub,
        FinishRequest::from(&ctx, state)
            .with_rescan(should_rescan)
            .with_force_rescan(has_disk_changes),
    );
}

/// 把稳定的任务键字符串解析回 TaskKey（与 `TaskKey::to_state_key` 对应）。
pub fn parse_task_key(key: &str) -> TaskKey {
    if let Some(id) = key.strip_prefix("plugin_job:") {
        return TaskKey::PluginJob(id.to_owned());
    }
    match key {
        "scan" => TaskKey::Scan,
        "thumb" => TaskKey::Thumb,
        "recognize" => TaskKey::Recognize,
        "region_recognize" => TaskKey::RegionRecognize,
        "tag" => TaskKey::Tag,
        "denoise" => TaskKey::Denoise,
        "export" => TaskKey::Export,
        "copy" => TaskKey::Copy,
        "move" => TaskKey::Move,
        "delete" => TaskKey::Delete,
        "plugin_trash" => TaskKey::PluginTrash,
        "rename" => TaskKey::Rename,
        "semantic" => TaskKey::Semantic,
        "preview_load" => TaskKey::PreviewLoad,
        "preview_full_load" => TaskKey::PreviewFullLoad,
        "raw16_load" => TaskKey::Raw16Load,
        "compare_secondary" => TaskKey::CompareSecondary,
        "adjust_preview" => TaskKey::AdjustPreview,
        "adjust_full" => TaskKey::AdjustFull,
        "crop_canvas" => TaskKey::CropCanvas,
        "import_scan" => TaskKey::ImportScan,
        "import_plan" => TaskKey::ImportPlan,
        "import_run" | "import" => TaskKey::ImportRun,
        "media_preview" => TaskKey::MediaPreview,
        "plugin_download" => TaskKey::PluginDownload,
        other => TaskKey::PluginJob(other.to_owned()),
    }
}

/// 按导出范围从状态中收集待导出条目与当前调整参数（相对路径查 `folder_db`，兼容旧绝对路径）。
fn collect_export_items(scope: pitta_tasks::ExportScope) -> Vec<pitta_tasks::ExportItem> {
    with_store(|store| {
        store.read(|state| {
            let indices: Vec<usize> = match scope {
                pitta_tasks::ExportScope::Selected => state.selected_indices.clone(),
                pitta_tasks::ExportScope::Filtered => state.display_order.clone(),
                pitta_tasks::ExportScope::All => (0..state.items.len()).collect(),
            };
            indices
                .into_iter()
                .filter_map(|idx| state.items.get(idx))
                .map(|meta| {
                    let path = meta.primary_path.clone();
                    let rel_path = pitta_state::state::rel_path_for_capture(
                        state.current_dir.as_deref(),
                        &path,
                    );
                    let adjust = if state.adjust_path.as_deref() == Some(path.as_str()) {
                        state.adjust
                    } else {
                        state
                            .folder_db
                            .as_ref()
                            .and_then(|db| {
                                db.get_adjustments(&rel_path)
                                    .ok()
                                    .flatten()
                                    .or_else(|| db.get_adjustments(&path).ok().flatten())
                            })
                            .unwrap_or_default()
                    };
                    pitta_tasks::ExportItem {
                        path: std::path::PathBuf::from(path),
                        name: meta.base_name.clone(),
                        adjust,
                        species: meta.taxon_name.clone(),
                        camera: format_camera_string(
                            meta.camera_make.as_deref(),
                            meta.camera_model.as_deref(),
                        ),
                        date_taken: meta.date_taken.clone(),
                    }
                })
                .collect()
        })
    })
}

/// 冲突策略转稳定字符串。
fn conflict_policy_name(policy: pitta_tasks::ConflictPolicy) -> &'static str {
    match policy {
        pitta_tasks::ConflictPolicy::Skip => "skip",
        pitta_tasks::ConflictPolicy::Rename => "rename",
        pitta_tasks::ConflictPolicy::Overwrite => "overwrite",
    }
}

/// 导出范围转稳定字符串。
fn export_scope_name(scope: pitta_tasks::ExportScope) -> &'static str {
    match scope {
        pitta_tasks::ExportScope::Selected => "selected",
        pitta_tasks::ExportScope::Filtered => "filtered",
        pitta_tasks::ExportScope::All => "all",
    }
}

/// 导出格式转稳定字符串。
fn export_format_name(format: pitta_tasks::ExportFormat) -> &'static str {
    match format {
        pitta_tasks::ExportFormat::Jpeg => "jpeg",
        pitta_tasks::ExportFormat::Png => "png",
        pitta_tasks::ExportFormat::Tiff => "tiff",
        pitta_tasks::ExportFormat::Original => "original",
    }
}

/// 导入报告的状态栏摘要。
fn import_summary(report: &pitta_tasks::ImportReport) -> String {
    if report.cancelled {
        format!(
            "导入已取消（已完成 {} 张，跳过 {} 张，失败 {} 张）",
            report.imported, report.skipped, report.failed
        )
    } else if report.failed > 0 || report.skipped > 0 {
        format!(
            "导入完成：成功 {} 张，跳过 {} 张，失败 {} 张",
            report.imported, report.skipped, report.failed
        )
    } else {
        format!("导入完成：共 {} 张", report.imported)
    }
}

/// 导出报告的状态栏摘要。
fn export_summary(report: &pitta_tasks::ExportReport) -> String {
    let base = if report.cancelled {
        format!(
            "导出已取消（已完成 {} 张，跳过 {} 张，失败 {} 张）",
            report.exported, report.skipped, report.failed
        )
    } else if report.failed > 0 || report.skipped > 0 {
        format!(
            "导出完成：成功 {} 张，跳过 {} 张，失败 {} 张",
            report.exported, report.skipped, report.failed
        )
    } else {
        format!("导出完成：共 {} 张", report.exported)
    };
    if report.notes.is_empty() {
        base
    } else {
        format!("{base}（{}）", report.notes.join("；"))
    }
}

/// 构造错误 JSON：`{ ok: false, error }`。
fn error_json(error: String) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(error.as_str()));
    JsonValue::Object(out)
}

/// 扫描结果的状态栏摘要。
fn scan_summary(output: &pitta_tasks::ScanOutput) -> String {
    let mut kinds = Vec::new();
    if output.videos > 0 {
        kinds.push(format!("视频 {}", output.videos));
    }
    if output.audios > 0 {
        kinds.push(format!("录音 {}", output.audios));
    }
    if kinds.is_empty() {
        format!("扫描完成，共 {} 张照片", output.total)
    } else {
        format!("扫描完成，共 {} 项（{}）", output.total, kinds.join("，"))
    }
}

/// 发起一次真实扫描任务：先切换目录，再提交阻塞任务扫描。
fn start_scan(dir: String, recursive: bool, skip_raw: Option<bool>) -> JsonValue {
    start_scan_internal(dir, recursive, skip_raw, true, true, false)
}

/// 内部扫描入口：
/// - `record_history = false` 时不把旧 `current_dir` 压入历史（供 `navigateBack` 与 `rescan` 使用）；
/// - `record_recent = false` 时不修改 `recent_dirs`（供目录树内子目录跳转、点击最近列表与历史/上级导航使用）；
/// - `preserve_same_dir = true` 且目标目录即当前目录时，重扫期间不清空既有 `items` 与 `selected_indices`，交由 `ScanOutput::apply` 原子替换并按 `primary_path` 映射保留选中态。
fn start_scan_internal(
    dir: String,
    recursive: bool,
    skip_raw: Option<bool>,
    record_history: bool,
    record_recent: bool,
    preserve_same_dir: bool,
) -> JsonValue {
    let request = {
        let base = ScanRequest::new(&dir).with_recursive(recursive);
        match skip_raw {
            Some(skip) => base.with_skip_raw(skip),
            None => base.with_removable_awareness(),
        }
    };
    // 若挂钩指向另一个目录，切目录时立即清理，避免误在非目标目录触发自动识鸟。
    PENDING_AUTO_RECOGNIZE_DIR.with(|slot| {
        let keep = slot
            .borrow()
            .as_deref()
            .is_some_and(|expected| is_same_dir_path(expected, std::path::Path::new(&dir)));
        if !keep {
            *slot.borrow_mut() = None;
        }
    });
    // 切换/重扫目录前统一取消旧目录的全部目录绑定任务（缩略图、识别、语义、降噪、打标、EXIF 等），避免旧目录结果写回新目录状态。
    clear_thumb_scheduler_slot();
    cancel_exif_task();
    with_service(|service| {
        let _ = cancel_directory_bound_tasks(service, true);
    });
    with_store(|store| {
        let same_dir = preserve_same_dir
            && store.read(|s| {
                s.current_dir
                    .as_deref()
                    .is_some_and(|cur| is_same_dir_path(cur, std::path::Path::new(&dir)))
            });
        if same_dir {
            store.apply(|state| {
                state.scan_recursive = request.recursive;
                state.scan_skip_raw = request.skip_raw;
                state.thumbs.clear();
                let text = format!("正在刷新目录：{dir}");
                state.set_status_message(text.clone());
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.push_notice(pitta_state::Notice::Status { text });
                ((), applied)
            });
        } else {
            // 切换到新目录：清空旧清单、旧缩略图缓存、把 current_dir 设为目标目录，并立即持久化扫描模式供 rescan 沿用。
            store.apply(|state| {
                state.open_directory_with_options(
                    std::path::PathBuf::from(dir.clone()),
                    record_history,
                    record_recent,
                );
                let mut applied = Applied::domain(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::View);
                applied.push_notice(pitta_state::Notice::Status {
                    text: format!("正在打开目录：{dir}"),
                });
                ((), applied)
            });
            store.apply(|state| {
                state.scan_recursive = request.recursive;
                state.scan_skip_raw = request.skip_raw;
                state.thumbs.clear();
                ((), Applied::none())
            });
        }
    });
    invalidate_thumb_count_cache();
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    with_service(|service| {
        let req = request.clone();
        let started = service.clone().start_blocking(TaskKey::Scan, None, move |ctx| {
            let cancel = ctx.cancel_token();
            let ctx_scan = ctx.clone();
            let progress: pitta_tasks::ScanProgress = Arc::new(move |done, total, current| {
                ctx_scan.progress(done, total, current);
            });
            let outcome = scan_directory_cancellable(&req, Some(cancel.flag()), Some(&progress));
            match outcome {
                Ok(output) => {
                    let summary = scan_summary(&output);
                    commit_and_wake(&wake_hub, &ctx, move |state| {
                        let mut applied = output.apply(state);
                        if state.is_current_dir_removable() {
                            let hydrated = crate::trip_checklist::hydrate_removable_recognitions(state);
                            if hydrated > 0 {
                                applied.insert(RevisionDomain::Library);
                                applied.insert(RevisionDomain::Pipeline);
                                applied.insert(RevisionDomain::Lifer);
                            }
                        }
                        state.sync_geo_overrides_from_folder_db();
                        crate::host_library::sync_snapshot_from_state(state);
                        applied.insert(RevisionDomain::Tasks);
                        applied.push_notice(pitta_state::Notice::Status { text: summary.clone() });
                        applied
                    });
                    // 收尾交给引擎线程：先入队 commit，再登记收尾请求并唤醒引擎线程 drain。
                    finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, pitta_tasks::TaskState::Succeeded));
                }
                Err(ScanTaskError::Cancelled) => {
                    finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, pitta_tasks::TaskState::Cancelled));
                }
                Err(e) => {
                    let msg = format!("扫描失败：{e}");
                    let msg_for_commit = msg.clone();
                    commit_and_wake(&wake_hub, &ctx, move |state| {
                        state.set_status_message(msg_for_commit.clone());
                        let mut applied = Applied::domain(RevisionDomain::View);
                        applied.push_notice(pitta_state::Notice::Toast {
                            kind: ToastKind::Error,
                            text: msg_for_commit.clone(),
                            ttl_ms: 4000,
                        });
                        applied
                    });
                    finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, pitta_tasks::TaskState::Failed));
                }
            }
        });
        if let Some(record) = started.record() {
            service.sync_generation(&TaskKey::Scan);
            notify_tasks_domain();
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("generation".into(), JsonValue::from(record.generation.get()));
            out.insert("recursive".into(), JsonValue::from(request.recursive));
            out.insert("skipRaw".into(), JsonValue::from(request.skip_raw));
            JsonValue::Object(out)
        } else {
            error_json("扫描任务被去重".to_owned())
        }
    })
}

/// 发起一次缩略图任务：使用多 worker `ThumbnailScheduler` + `ThumbReadyIndex` 并发生成缩略图（可取消、支持视口抢占）。
///
/// 1. 后台单次 `read_dir` 只读预热已有 `<dir>/.pt/thumbs`（不创建目录，不解码已有缓存）；
/// 2. 其余条目交由 `ThumbnailScheduler`（`hydrate_from_disk` 单次 `read_dir` + `recommended_workers` 2..=4 并发 worker）；
/// 3. 水合命中与视口高优完成即时批提交，低优完成平滑分批经 `commit_and_wake` 写回 `State`。
fn start_thumb_task(service: &Arc<TaskService>) -> Option<Generation> {
    use photo_engine::thumbnail::ThumbnailCache;
    use photo_engine::thumbnail_scheduler::{
        ThumbReadyIndex, ThumbScheduleConfig, ThumbnailScheduler, recommended_workers,
    };
    use std::collections::{HashMap, HashSet};

    const FIRST_THUMB_COMMIT_BATCH: usize = 4;
    const THUMB_COMMIT_BATCH: usize = 16;
    const FLUSH_INTERVAL: Duration = Duration::from_millis(80);

    let (current_dir, cache_opt, ready_index_opt, items): (
        Option<std::path::PathBuf>,
        Option<ThumbnailCache>,
        Option<ThumbReadyIndex>,
        Vec<(String, Option<u64>, photo_domain::SourceFile)>,
    ) = with_store(|store| {
        store.read(|s| {
            let items = s
                .items
                .iter()
                .filter(|m| !m.is_video() && !m.is_audio() && !m.is_empty_source())
                .filter_map(|m| {
                    let source = pitta_tasks::source_file_of_path(&m.primary_path, m.file_size)?;
                    Some((m.primary_path.clone(), m.file_size, source))
                })
                .collect();
            (
                s.current_dir.clone(),
                s.image_manager.thumbnail_cache().cloned(),
                s.image_manager.ready_index(),
                items,
            )
        })
    });
    let cache = cache_opt.or_else(|| default_thumb_cache_dir().map(ThumbnailCache::new));
    let Some(cache) = cache else {
        return None;
    };
    let ready_index =
        ready_index_opt.unwrap_or_else(|| ThumbReadyIndex::new(cache.cache_dir().to_path_buf()));
    let is_removable = current_dir
        .as_deref()
        .is_some_and(|d| photo_engine::removable::drive_of_path(d).is_some());
    let workers = recommended_workers(is_removable);
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    let scheduler_slot = current_thumb_scheduler_slot();
    let removable_io_busy = current_removable_io_busy();

    let started = service.clone().start_blocking(TaskKey::Thumb, None, move |ctx| {
        let cancel = ctx.cancel_token();
        let generation = ctx.generation_value();
        let total = items.len();

        // 登记活动调度槽（先占位承接预热窗口内到达的 prioritizeThumbRange 调用）。
        {
            let mut slot = scheduler_slot.lock();
            *slot = Some(ActiveThumbScheduler {
                generation,
                scheduler: None,
                pending_viewport: None,
            });
        }

        let flush_chunk = |chunk: Vec<(String, Option<u64>, std::path::PathBuf)>| {
            if chunk.is_empty() {
                return;
            }
            commit_and_wake(&wake_hub, &ctx, move |state| {
                let mut changed = false;
                for (path, file_size, thumb) in chunk {
                    state.remember_thumb_path(&path, file_size, GRID_THUMB_SIZE, thumb);
                    changed = true;
                }
                if changed {
                    Applied::domain(RevisionDomain::Library)
                } else {
                    Applied::none()
                }
            });
        };

        // ── 阶段 1：单次 read_dir 只读预热已存在的 `.pt/thumbs`（不创建目录，不解码 RAW）──
        let mut pt_dirs: Vec<std::path::PathBuf> = Vec::new();
        let mut push_pt_dir = |dir: std::path::PathBuf| {
            if dir.is_dir() && !pt_dirs.iter().any(|existing| existing == &dir) {
                pt_dirs.push(dir);
            }
        };
        if let Some(dir) = current_dir.as_deref() {
            push_pt_dir(dir.join(".pt").join("thumbs"));
        }
        for (_, _, source) in &items {
            if let Some(parent) = source.path.parent() {
                push_pt_dir(parent.join(".pt").join("thumbs"));
            }
        }
        let pt_caches: Vec<(ThumbnailCache, HashSet<String>)> = pt_dirs
            .into_iter()
            .map(|dir| {
                let c = ThumbnailCache::new(dir);
                let keys = c.scan_existing_keys();
                (c, keys)
            })
            .filter(|(_, keys)| !keys.is_empty())
            .collect();

        let mut pt_hits: Vec<(String, Option<u64>, std::path::PathBuf)> = Vec::new();
        let mut remaining_sources: Vec<photo_domain::SourceFile> = Vec::with_capacity(items.len());
        let mut key_to_meta: HashMap<String, (String, Option<u64>)> =
            HashMap::with_capacity(items.len());

        for (path, file_size, source) in items {
            if cancel.is_cancelled() {
                break;
            }
            let mut hit_path = None;
            for (pt_cache, existing_keys) in &pt_caches {
                let pt_key = pt_cache.cache_key(&source, GRID_THUMB_SIZE, "std");
                if existing_keys.contains(&pt_key) {
                    hit_path = Some(ensure_absolute_path(pt_cache.path_for_key(&pt_key)));
                    break;
                }
            }
            if let Some(thumb) = hit_path {
                pt_hits.push((path, file_size, thumb));
            } else {
                let key = cache.cache_key(&source, GRID_THUMB_SIZE, "std");
                key_to_meta.entry(key).or_insert((path, file_size));
                remaining_sources.push(source);
            }
        }

        let mut committed_total = pt_hits.len() as u64;
        if !pt_hits.is_empty() && !cancel.is_cancelled() {
            flush_chunk(pt_hits);
            ctx.progress(committed_total, Some(total as u64), None);
        }

        // ── 阶段 2：多 worker `ThumbnailScheduler`（集中缓存单次 read_dir 水合 + 2..=4 并发 worker）──
        if !remaining_sources.is_empty() && !cancel.is_cancelled() {
            let scheduler = ThumbnailScheduler::start(
                cache,
                ready_index.clone(),
                remaining_sources,
                Arc::clone(cancel.flag()),
                ThumbScheduleConfig {
                    thumb_size: GRID_THUMB_SIZE,
                    workers,
                    read_dimensions: false,
                },
            );
            if is_removable && removable_io_busy.load(std::sync::atomic::Ordering::Acquire) > 0 {
                scheduler.set_background_paused(true);
            }
            let pending_vp = {
                let mut slot = scheduler_slot.lock();
                if let Some(active) = slot.as_mut()
                    && active.generation == generation
                {
                    active.scheduler = Some(scheduler.clone());
                    active.pending_viewport.take()
                } else {
                    None
                }
            };
            if let Some(vp) = pending_vp {
                scheduler.prioritize_viewport(vp);
            }

            let mut committed_keys: HashSet<String> = HashSet::with_capacity(key_to_meta.len());
            let mut pending_batch: Vec<(String, Option<u64>, std::path::PathBuf)> =
                Vec::with_capacity(THUMB_COMMIT_BATCH);
            let mut hydrated = false;
            let mut first_batch_flushed = committed_total > 0;
            let mut last_flush = std::time::Instant::now();

            loop {
                let (snap, completions) = scheduler.take_progress();
                if snap.index_hydrated && !hydrated {
                    hydrated = true;
                    // 水合刚完成：纯内存扫一遍已命中集中缓存的键并整批提交。
                    let mut hydrated_batch = Vec::new();
                    for (key, (path, file_size)) in &key_to_meta {
                        if let Some(entry) = ready_index.get_ready(key)
                            && committed_keys.insert(key.clone())
                        {
                            hydrated_batch.push((
                                path.clone(),
                                *file_size,
                                ensure_absolute_path(entry.path),
                            ));
                        }
                    }
                    if !hydrated_batch.is_empty() {
                        committed_total += hydrated_batch.len() as u64;
                        flush_chunk(hydrated_batch);
                        first_batch_flushed = true;
                        last_flush = std::time::Instant::now();
                        ctx.progress(committed_total, Some(total as u64), None);
                    }
                }

                for comp in completions {
                    if committed_keys.insert(comp.key.clone())
                        && let Some((path, file_size)) = key_to_meta.get(&comp.key)
                    {
                        pending_batch.push((
                            path.clone(),
                            *file_size,
                            ensure_absolute_path(comp.path),
                        ));
                    }
                }

                let limit = if first_batch_flushed {
                    THUMB_COMMIT_BATCH
                } else {
                    FIRST_THUMB_COMMIT_BATCH
                };
                let should_flush = !pending_batch.is_empty()
                    && (snap.finished
                        || snap.high_dirty
                        || pending_batch.len() >= limit
                        || last_flush.elapsed() >= FLUSH_INTERVAL);
                if should_flush {
                    committed_total += pending_batch.len() as u64;
                    let chunk = std::mem::take(&mut pending_batch);
                    flush_chunk(chunk);
                    first_batch_flushed = true;
                    last_flush = std::time::Instant::now();
                    ctx.progress(committed_total, Some(total as u64), None);
                }

                if snap.finished || cancel.is_cancelled() {
                    break;
                }
                let sleep_ms = if scheduler.is_background_paused() && !snap.high_dirty {
                    100
                } else if !hydrated || snap.high_dirty {
                    15
                } else {
                    30
                };
                std::thread::sleep(Duration::from_millis(sleep_ms));
            }
            if !pending_batch.is_empty() && !cancel.is_cancelled() {
                committed_total += pending_batch.len() as u64;
                flush_chunk(pending_batch);
                ctx.progress(committed_total, Some(total as u64), None);
            }
        }

        // 仅当槽位仍属于本代次时清理，避免误清已启动的新一代调度器。
        {
            let mut slot = scheduler_slot.lock();
            if slot.as_ref().is_some_and(|a| a.generation == generation) {
                *slot = None;
            }
        }

        let state = if cancel.is_cancelled() {
            pitta_tasks::TaskState::Cancelled
        } else {
            pitta_tasks::TaskState::Succeeded
        };
        finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, state));
    });
    service.sync_generation(&TaskKey::Thumb);
    let generation = started.record().map(|r| r.generation);
    if generation.is_some() {
        notify_tasks_domain();
    }
    generation
}

/// 串行化后台 EXIF 提取任务，防止连续切换目录时旧 worker 的 `shutdown_provider()` 与新 worker 并发冲突。
static EXIF_TASK_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

struct ExifShutdownGuard {
    should_shutdown: bool,
}

impl Drop for ExifShutdownGuard {
    fn drop(&mut self) {
        if self.should_shutdown {
            photo_engine::exif::shutdown_provider();
        }
    }
}

/// 扫描完成后启动后台可取消任务：
/// 1. 将 `folder_db` 识别记录按照片直接父目录同步至 `global_db.replace_folder`（并清理空结果陈旧行）；
/// 2. 对缺少 EXIF 的图片分批调用 `photo_engine::exif::extract_batch`，写入 `folder_db.put_exif_batch`
///    并经 `commit_and_wake` 回填 `state.items` + 重算管线；
/// 3. 任务退出时回收长驻 `exiftool` 子进程，防止 Windows 上残留 `perl.exe` 挂住宿主退出或测试管道。
fn start_exif_and_global_sync_task(service: &Arc<TaskService>) -> Option<Generation> {
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;

    const EXIF_BATCH_SIZE: usize = 32;

    let (
        scan_gen,
        current_dir,
        folder_db,
        global_db,
        is_removable,
        to_enrich,
        item_geo,
        sub_dirs,
    ) = with_store(|store| {
        store.read(|state| {
            let dir = state.current_dir.clone();
            let is_removable = dir
                .as_deref()
                .is_some_and(|d| photo_engine::removable::drive_of_path(d).is_some());
            let mut to_enrich: Vec<(usize, PathBuf, photo_domain::ImageFormat)> = Vec::new();
            let mut item_geo: HashMap<
                String,
                (Option<String>, Option<f64>, Option<f64>, Option<String>),
            > = HashMap::new();
            let mut sub_dirs: HashSet<PathBuf> = HashSet::new();
            for (idx, meta) in state.items.iter().enumerate() {
                let p = Path::new(&meta.primary_path);
                if let (Some(base), Some(parent)) = (dir.as_deref(), p.parent())
                    && parent != base
                    && parent.starts_with(base)
                {
                    sub_dirs.insert(parent.to_path_buf());
                }
                if dir.is_some() {
                    let rel = pitta_state::state::rel_path_for_capture(
                        dir.as_deref(),
                        &meta.primary_path,
                    );
                    item_geo.insert(
                        rel,
                        (
                            meta.date_taken.clone(),
                            meta.gps_lat,
                            meta.gps_lon,
                            state.location_label_for_item(meta),
                        ),
                    );
                }
                if meta.is_image() && meta.camera_make.is_none() && meta.date_taken.is_none()
                    && let Some(ext) = p.extension().and_then(|e| e.to_str())
                    && let Some(fmt) = photo_domain::ImageFormat::from_extension(ext)
                    && !fmt.is_other()
                {
                    to_enrich.push((idx, p.to_path_buf(), fmt));
                }
            }
            (
                state.scan_generation,
                dir,
                state.folder_db.clone(),
                state.global_db.clone(),
                is_removable,
                to_enrich,
                item_geo,
                sub_dirs,
            )
        })
    });

    if to_enrich.is_empty() && (folder_db.is_none() || global_db.is_none() || current_dir.is_none())
    {
        return None;
    }

    let local_cancel = reset_exif_cancel();
    let finish_queue = current_finish_queue();
    let wake_hub = current_wake_hub();
    let removable_io_busy = current_removable_io_busy();
    let key = exif_task_key();

    let started = service.clone().start_blocking(key.clone(), None, move |ctx| {
        let task_cancel = ctx.cancel_token();
        let is_cancelled = || {
            task_cancel.is_cancelled() || local_cancel.load(Ordering::Acquire)
        };

        // 1. 同步 folder_db 识别记录到 global_db.replace_folder（按直接父目录分桶，避免递归双份统计）。
        if !is_cancelled()
            && let (Some(db), Some(gdb), Some(dir)) =
                (folder_db.as_ref(), global_db.as_ref(), current_dir.as_deref())
        {
            let mut rows_by_folder: HashMap<String, Vec<photo_engine::global_db::SpeciesRow>> =
                HashMap::new();
            let mut stale_by_folder: HashMap<String, Vec<String>> = HashMap::new();
            rows_by_folder
                .entry(dir.to_string_lossy().to_string())
                .or_default();
            for sub in &sub_dirs {
                rows_by_folder
                    .entry(sub.to_string_lossy().to_string())
                    .or_default();
            }
            let mut recs = db.all_recognitions().unwrap_or_default();
            for sub in &sub_dirs {
                if is_cancelled() {
                    break;
                }
                let Ok(prefix) = sub.strip_prefix(dir) else {
                    continue;
                };
                let prefix_norm = prefix.to_string_lossy().replace('\\', "/");
                if let Some(sub_db) = db.open_routed_dir(sub)
                    && let Ok(sub_recs) = sub_db.all_recognitions()
                {
                    for (rel, rec) in sub_recs {
                        recs.push((format!("{prefix_norm}/{rel}"), rec));
                    }
                }
            }
            if !is_cancelled() {
                for (rel, rec) in &recs {
                    let norm_rel = rel.replace('\\', "/");
                    let (folder_str, file_rel) =
                        photo_engine::global_db::canonical_photo_key(dir, &norm_rel);
                    let (date, lat, lon, loc) = item_geo
                        .get(&norm_rel)
                        .cloned()
                        .unwrap_or((None, None, None, None));
                    let new_rows =
                        photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                            &folder_str,
                            &file_rel,
                            rec,
                            date.as_deref(),
                            lat,
                            lon,
                            None,
                            loc.as_deref(),
                        );
                    if new_rows.is_empty() {
                        stale_by_folder
                            .entry(folder_str)
                            .or_default()
                            .push(file_rel);
                    } else {
                        rows_by_folder
                            .entry(folder_str)
                            .or_default()
                            .extend(new_rows);
                    }
                }
                for (folder_str, rows) in &rows_by_folder {
                    let _ = gdb.replace_folder(folder_str, rows);
                }
                for (folder_str, stale) in &stale_by_folder {
                    if !stale.is_empty() {
                        let _ = gdb.delete_rows(folder_str, stale);
                    }
                }
                commit_and_wake(&wake_hub, &ctx, move |state| {
                    if state.scan_generation != scan_gen {
                        return Applied::none();
                    }
                    state.refresh_lifer_highlights();
                    state.recompute_pipeline();
                    crate::host_library::sync_snapshot_from_state(state);
                    let mut applied = Applied::domain(RevisionDomain::Lifer);
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied
                });
            }
        }

        // 2. 串行锁保护：等待前一轮 EXIF 批次落库后再按指纹过滤，避免连续扫描对同一批文件重复起 exiftool。
        let _exif_guard = EXIF_TASK_LOCK.lock();
        let to_enrich: Vec<(usize, PathBuf, photo_domain::ImageFormat)> = if let (
            Some(db),
            Some(dir),
        ) =
            (folder_db.as_ref(), current_dir.as_deref())
        {
            let cached = db.all_exif().unwrap_or_default();
            to_enrich
                .into_iter()
                .filter(|(_, path, _)| {
                    let Ok(meta) = std::fs::metadata(path) else {
                        return false;
                    };
                    let size = meta.len() as i64;
                    let mtime_ns = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as i64)
                        .unwrap_or(0);
                    let rel = pitta_state::state::rel_path_for_capture(
                        Some(dir),
                        &path.to_string_lossy(),
                    );
                    let key_abs = path.to_string_lossy().to_string();
                    let hit = cached.get(&rel).or_else(|| cached.get(&key_abs));
                    !matches!(hit, Some(row) if row.file_size == size && row.mtime_ns == mtime_ns)
                })
                .collect()
        } else {
            to_enrich
        };

        // 3. 分批增量提取缺失的 EXIF -> folder_db.put_exif_batch -> commit 回填 state.items + 重算管线。
        let mut shutdown_guard = ExifShutdownGuard {
            should_shutdown: false,
        };
        let total = to_enrich.len() as u64;
        let mut done = 0u64;
        let batch_size = if is_removable { 8 } else { EXIF_BATCH_SIZE };
        for chunk in to_enrich.chunks(batch_size) {
            if is_removable {
                while !is_cancelled()
                    && removable_io_busy.load(Ordering::Acquire) > 0
                {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            if is_cancelled() {
                break;
            }
            let files: Vec<(PathBuf, photo_domain::ImageFormat)> = chunk
                .iter()
                .map(|(_, path, fmt)| (path.clone(), fmt.clone()))
                .collect();
            shutdown_guard.should_shutdown = true;
            let results = photo_engine::exif::extract_batch(&files);
            let mut batch: Vec<(usize, PathBuf, photo_domain::ExifMetadata)> =
                Vec::with_capacity(chunk.len());
            for ((idx, path, _), (_, res)) in chunk.iter().zip(results.into_iter()) {
                if let Ok(meta) = res {
                    batch.push((*idx, path.clone(), meta));
                }
                done += 1;
            }
            if is_cancelled() {
                break;
            }
            if !batch.is_empty() {
                if !is_removable && let Some(db) = folder_db.as_ref() {
                    let refs: Vec<(&Path, &photo_domain::ExifMetadata)> =
                        batch.iter().map(|(_, p, m)| (p.as_path(), m)).collect();
                    let _ = db.put_exif_batch(&refs);
                    if let (Some(gdb), Some(dir)) = (global_db.as_ref(), current_dir.as_deref()) {
                        let geo_ov_map = db.get_geo_overrides().unwrap_or_default();
                        for (_, path, exif) in &batch {
                            if exif.date_time_original.is_none() {
                                continue;
                            }
                            let rel = pitta_state::state::rel_path_for_capture(
                                Some(dir),
                                &path.to_string_lossy(),
                            );
                            if let Ok(Some(rec)) = db.get_recognition(&rel) {
                                let (folder_str, file_rel) =
                                    photo_engine::global_db::canonical_photo_key(dir, &rel);
                                let ov = geo_ov_map.get(&rel);
                                let (gps_lat, gps_lon, loc_name) = match ov {
                                    Some(o) if pitta_model::is_valid_gps_coord(o.lat, o.lon) => (
                                        Some(o.lat),
                                        Some(o.lon),
                                        o.location_name.as_deref(),
                                    ),
                                    _ => (
                                        exif.gps
                                            .latitude
                                            .map(|(d, m, s)| photo_domain::dms_to_decimal(d, m, s)),
                                        exif.gps
                                            .longitude
                                            .map(|(d, m, s)| photo_domain::dms_to_decimal(d, m, s)),
                                        None,
                                    ),
                                };
                                let rows =
                                    photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                                        &folder_str,
                                        &file_rel,
                                        &rec,
                                        exif.date_time_original.as_deref(),
                                        gps_lat,
                                        gps_lon,
                                        None,
                                        loc_name,
                                    );
                                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
                            }
                        }
                    }
                }
                let commit_batch = batch;
                commit_and_wake(&wake_hub, &ctx, move |state| {
                    if state.scan_generation != scan_gen {
                        return Applied::none();
                    }
                    let mut changed = false;
                    for (idx, path, exif) in commit_batch {
                        if let Some(item) = state.items.get_mut(idx)
                            && Path::new(&item.primary_path) == path
                        {
                            item.enrich_with_exif(&exif);
                            changed = true;
                        }
                    }
                    if changed {
                        state.sync_geo_overrides_from_folder_db();
                        state.refresh_lifer_highlights();
                        state.bump_library_content_revision();
                        state.recompute_pipeline();
                        crate::host_library::sync_snapshot_from_state(state);
                        let mut applied = Applied::domain(RevisionDomain::Library);
                        applied.insert(RevisionDomain::Pipeline);
                        applied.insert(RevisionDomain::Selection);
                        applied.insert(RevisionDomain::Lifer);
                        applied
                    } else {
                        Applied::none()
                    }
                });
            }
            if total > 0 {
                ctx.progress(done, Some(total), None);
            }
        }

        // 在持 EXIF_TASK_LOCK 期间回收长驻 exiftool 子进程，避免 Windows 残留 perl.exe 且不与新一代 worker 竞态。
        drop(shutdown_guard);
        drop(_exif_guard);
        let final_state = if is_cancelled() {
            pitta_tasks::TaskState::Cancelled
        } else {
            pitta_tasks::TaskState::Succeeded
        };
        finish_on_engine(&finish_queue, &wake_hub, FinishRequest::from(&ctx, final_state));
    });
    service.sync_generation(&key);
    started.record().map(|r| r.generation)
}
/// 任务状态转稳定名称：`running`、`succeeded`、`failed` 或 `cancelled`。
pub fn task_state_name(state: pitta_tasks::TaskState) -> &'static str {
    match state {
        pitta_tasks::TaskState::Running => "running",
        pitta_tasks::TaskState::Succeeded => "succeeded",
        pitta_tasks::TaskState::Failed => "failed",
        pitta_tasks::TaskState::Cancelled => "cancelled",
    }
}

/// 单个任务快照转 JSON：`key` 是稳定字符串键（如 `scan`、`plugin_job:abc`）。
pub fn task_json(snap: &TaskSnapshot) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert(
        "key".into(),
        JsonValue::from(snap.key.to_state_key().as_str()),
    );
    out.insert("generation".into(), JsonValue::from(snap.generation.get()));
    out.insert("running".into(), JsonValue::from(snap.running));
    out.insert("done".into(), opt_u64(snap.done));
    out.insert("total".into(), opt_u64(snap.total));
    out.insert(
        "current".into(),
        match &snap.current {
            Some(text) => JsonValue::from(text.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "fraction".into(),
        match snap.fraction() {
            Some(v) => JsonValue::from(v),
            None => JsonValue::Null,
        },
    );
    out.insert("state".into(), JsonValue::from(task_state_name(snap.state)));
    if let Some(ms) = snap.started_at_ms {
        out.insert("startedAt".into(), JsonValue::from(ms));
    }
    if let Some(ms) = snap.finished_at_ms {
        out.insert("finishedAt".into(), JsonValue::from(ms));
    }
    JsonValue::Object(out)
}

/// 可空计数字段转 JSON：`None` 为 `null`。
fn opt_u64(v: Option<u64>) -> JsonValue {
    match v {
        Some(n) => JsonValue::from(n),
        None => JsonValue::Null,
    }
}

/// 任务快照列表转 JSON：`{ active: [...] }`。
pub fn tasks_json(snaps: &[TaskSnapshot]) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert(
        "active".into(),
        JsonValue::Array(snaps.iter().map(task_json).collect()),
    );
    JsonValue::Object(out)
}

/// 任务历史列表转 JSON：`{ tasks: [...] }`。
pub fn tasks_history_json(snaps: &[TaskSnapshot]) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert(
        "tasks".into(),
        JsonValue::Array(snaps.iter().map(task_json).collect()),
    );
    JsonValue::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{items_json, thumbnail_json};
    use pitta_tasks::{
        TaskBoard, TaskKey, TaskProgress, TaskService, TaskState,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn test_tasks_json_empty_board_has_empty_active_list() {
        let board = TaskBoard::new();
        let json = tasks_json(&board.active_snapshots());
        assert_eq!(json, serde_json::json!({ "active": [] }));
    }

    #[test]
    fn test_tasks_json_reports_running_task_fields() {
        let board = TaskBoard::new();
        let record = board.begin(TaskKey::Scan, None).unwrap();
        board.progress(TaskProgress::new(
            TaskKey::Scan,
            record.generation,
            3,
            Some(10),
            Some("a.jpg".to_owned()),
        ));
        let json = tasks_json(&board.active_snapshots());
        let task = &json.get("active").unwrap()[0];
        assert_eq!(task.get("key").unwrap().as_str(), Some("scan"));
        assert_eq!(task.get("generation").unwrap().as_u64(), Some(1));
        assert_eq!(task.get("running").unwrap().as_bool(), Some(true));
        assert_eq!(task.get("done").unwrap().as_u64(), Some(3));
        assert_eq!(task.get("total").unwrap().as_u64(), Some(10));
        assert_eq!(task.get("current").unwrap().as_str(), Some("a.jpg"));
        assert_eq!(task.get("fraction").unwrap().as_f64(), Some(0.3));
        assert_eq!(task.get("state").unwrap().as_str(), Some("running"));
    }

    #[test]
    fn test_tasks_json_allows_unknown_total() {
        let board = TaskBoard::new();
        let record = board.begin(TaskKey::Thumb, None).unwrap();
        board.progress(TaskProgress::new(
            TaskKey::Thumb,
            record.generation,
            0,
            None,
            None,
        ));
        let json = tasks_json(&board.active_snapshots());
        let task = &json.get("active").unwrap()[0];
        assert_eq!(task.get("total"), Some(&JsonValue::Null));
        assert_eq!(task.get("fraction"), Some(&JsonValue::Null));
    }

    #[test]
    fn test_task_state_names_cover_all_variants() {
        assert_eq!(task_state_name(TaskState::Running), "running");
        assert_eq!(task_state_name(TaskState::Succeeded), "succeeded");
        assert_eq!(task_state_name(TaskState::Failed), "failed");
        assert_eq!(task_state_name(TaskState::Cancelled), "cancelled");
    }

    #[test]
    fn test_task_json_allows_absent_fields() {
        let snap = pitta_tasks::TaskSnapshot {
            key: TaskKey::Scan,
            generation: pitta_tasks::Generation::zero(),
            running: false,
            done: None,
            total: None,
            current: None,
            started_at: None,
            started_at_ms: None,
            finished_at_ms: None,
            state: TaskState::Succeeded,
        };
        let json = task_json(&snap);
        assert_eq!(json.get("done"), Some(&JsonValue::Null));
        assert_eq!(json.get("current"), Some(&JsonValue::Null));
        assert_eq!(json.get("fraction"), Some(&JsonValue::Null));
        assert!(json.get("startedAt").is_none());
        assert!(json.get("finishedAt").is_none());
    }

    #[test]
    fn test_task_json_includes_timestamps_and_history_shape() {
        let snap = pitta_tasks::TaskSnapshot {
            key: TaskKey::Export,
            generation: pitta_tasks::Generation::zero(),
            running: false,
            done: Some(2),
            total: Some(2),
            current: Some("out.jpg".to_owned()),
            started_at: None,
            started_at_ms: Some(1_700_000_000_000),
            finished_at_ms: Some(1_700_000_001_500),
            state: TaskState::Succeeded,
        };
        let json = task_json(&snap);
        assert_eq!(json.get("startedAt").and_then(JsonValue::as_u64), Some(1_700_000_000_000));
        assert_eq!(json.get("finishedAt").and_then(JsonValue::as_u64), Some(1_700_000_001_500));

        let hist = tasks_history_json(&[snap]);
        let tasks = hist.get("tasks").and_then(JsonValue::as_array).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].get("key").and_then(JsonValue::as_str), Some("export"));
    }

    fn test_state() -> pitta_state::State {
        let mut s = pitta_state::State::new();
        s.persist_config = false;
        s.global_db = None;
        s
    }

    #[test]
    fn test_task_api_history_returns_active_first_and_finished_newest_first() {
        let board = TaskBoard::new();
        let store = pitta_state::StateStore::new(test_state());
        let runner = Arc::new(CaptureRunner {
            jobs: std::sync::Mutex::new(Vec::new()),
        });
        let service = TaskService::new(board.clone(), runner, store);
        let r1 = board.begin(TaskKey::Scan, None).unwrap();
        assert!(board.finish(&TaskKey::Scan, r1.generation, TaskState::Succeeded, true));
        let _r2 = board.begin(TaskKey::Thumb, None).unwrap();

        let hist = tasks_history_json(&service.history_snapshots());
        let tasks = hist.get("tasks").and_then(JsonValue::as_array).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].get("key").and_then(JsonValue::as_str), Some("thumb"));
        assert_eq!(tasks[0].get("running").and_then(JsonValue::as_bool), Some(true));
        assert!(tasks[0].get("startedAt").and_then(JsonValue::as_u64).is_some());
        assert!(tasks[0].get("finishedAt").is_none());
        assert_eq!(tasks[1].get("key").and_then(JsonValue::as_str), Some("scan"));
        assert_eq!(tasks[1].get("running").and_then(JsonValue::as_bool), Some(false));
        assert!(tasks[1].get("startedAt").and_then(JsonValue::as_u64).is_some());
        assert!(tasks[1].get("finishedAt").and_then(JsonValue::as_u64).is_some());

        // TaskApi.history() returns `{ tasks: [...] }`.
        let api_hist = TaskApi::history();
        assert!(api_hist.get("tasks").and_then(JsonValue::as_array).is_some());
    }

    #[test]
    fn test_import_and_export_validation_probes_distinct_from_unknown() {
        let imp = TaskApi::import_folder(r#"{"kind":"ImportFolder"}"#.to_owned());
        assert_eq!(imp.get("ok").and_then(JsonValue::as_bool), Some(false));
        let imp_err = imp.get("error").and_then(JsonValue::as_str).unwrap();
        assert!(!imp_err.starts_with("未支持的命令"), "got {imp_err}");

        let exp = TaskApi::export_folder(r#"{"kind":"ExportFolder"}"#.to_owned());
        assert_eq!(exp.get("ok").and_then(JsonValue::as_bool), Some(false));
        let exp_err = exp.get("error").and_then(JsonValue::as_str).unwrap();
        assert!(!exp_err.starts_with("未支持的命令"), "got {exp_err}");
    }

    #[test]
    fn test_import_and_export_folder_end_to_end() {
        let base = std::env::temp_dir().join(format!("pitta-native-io-{}", std::process::id()));
        let src = base.join("src");
        let dst = base.join("dst");
        let out = base.join("out");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let img = image::RgbImage::from_pixel(16, 12, image::Rgb([40, 120, 220]));
        img.save_with_format(src.join("bird.png"), image::ImageFormat::Png)
            .unwrap();

        let imp_req = serde_json::json!({
            "kind": "ImportFolder",
            "source": src.to_string_lossy(),
            "dest": dst.to_string_lossy(),
            "template": "{name}",
            "onConflict": "rename",
            "recursive": false
        });
        let imp = TaskApi::import_folder(imp_req.to_string());
        assert_eq!(imp.get("ok").and_then(JsonValue::as_bool), Some(true), "{imp}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            if dst.join("bird.png").is_file() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(dst.join("bird.png").is_file(), "导入文件应落地到 dst");

        // 将导入的文件放入 store 以测试 ExportFolder（scope = all）。
        with_store(|store| {
            store.apply_command(pitta_state::Command::OpenDirectory(dst.to_string_lossy().to_string()));
            store.apply(|state| {
                state.items = vec![photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: "bird".to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: dst.join("bird.png"),
                            format: photo_domain::ImageFormat::Png,
                            file_size: std::fs::metadata(dst.join("bird.png")).ok().map(|m| m.len()),
                        }],
                        primary_index: 0,
                    },
                    0,
                )];
                state.recompute_pipeline();
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let exp_req = serde_json::json!({
            "kind": "ExportFolder",
            "dest": out.to_string_lossy(),
            "scope": "all",
            "format": "jpeg",
            "quality": 85,
            "template": "{name}_exp"
        });
        let exp = TaskApi::export_folder(exp_req.to_string());
        assert_eq!(exp.get("ok").and_then(JsonValue::as_bool), Some(true), "{exp}");
        assert_eq!(exp.get("count").and_then(JsonValue::as_u64), Some(1));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            if out.join("bird_exp.jpg").is_file() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(out.join("bird_exp.jpg").is_file(), "导出文件应落地到 out");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_parse_task_key_roundtrip() {
        for key in [
            TaskKey::Scan,
            TaskKey::Thumb,
            TaskKey::Recognize,
            TaskKey::Export,
            TaskKey::PluginJob("abc".to_owned()),
        ] {
            assert_eq!(parse_task_key(&key.to_state_key()), key);
        }
    }

    /// 用记录型执行器捕获阻塞任务，手动执行以模拟任务线程入队 commit。
    struct CaptureRunner {
        jobs: std::sync::Mutex<Vec<pitta_tasks::BlockingJob>>,
    }

    impl TaskRunner for CaptureRunner {
        fn run_blocking(
            &self,
            _key: TaskKey,
            _generation: Generation,
            job: pitta_tasks::BlockingJob,
        ) {
            self.jobs.lock().unwrap().push(job);
        }

        fn run_async(&self, _key: TaskKey, _generation: Generation, _job: pitta_tasks::AsyncJob) {}

        fn set_timeout(
            &self,
            _key: TaskKey,
            _generation: Generation,
            _delay: std::time::Duration,
            _dedupe: Option<DedupeKey>,
        ) {
        }

        fn set_interval(
            &self,
            _key: TaskKey,
            _generation: Generation,
            _period: std::time::Duration,
        ) {
        }

        fn on_engine(&self, f: Box<dyn FnOnce() + Send + 'static>) {
            f();
        }
    }

    /// 任务线程入队一条 commit，drain 在引擎线程执行它并写入状态。
    #[test]
    fn test_drain_commits_runs_queued_commit() {
        let board = TaskBoard::new();
        let store = pitta_state::StateStore::new(test_state());
        let runner = Arc::new(CaptureRunner {
            jobs: std::sync::Mutex::new(Vec::new()),
        });
        let service = TaskService::new(board.clone(), runner.clone(), store.clone());
        let started = service.clone().start_blocking(TaskKey::Scan, None, |ctx| {
            ctx.commit(|state| {
                state.set_status_message("done");
                let mut applied = pitta_state::Applied::domain(pitta_state::RevisionDomain::View);
                applied.push_notice(pitta_state::Notice::Status {
                    text: "done".to_owned(),
                });
                applied
            });
        });
        assert!(started.is_started());
        // 启动时已同步任务板世代到 store 的最小世代表，commit 能落地。
        assert_eq!(store.current_generation("scan"), Some(1));
        // 模拟任务线程：执行捕获的阻塞任务，commit 入队而不落库。
        let job = runner.jobs.lock().unwrap().pop().expect("blocking job captured");
        job.run();
        assert!(store.read(|state| state.status_message.is_none()));
        // 在任务仍为当前世代时执行 drain，写回才有效。
        assert_eq!(service.drain_commits(), 1);
        assert_eq!(service.pending_commits(), 0);
        assert_eq!(
            store.read(|state| state.status_message.clone().map(|(text, _)| text)),
            Some("done".to_owned())
        );
    }

    /// 任务换代后，旧世代入队的 commit 在 drain 时被丢弃，不写入状态。
    #[test]
    fn test_drain_commits_drops_stale_generation() {
        let board = TaskBoard::new();
        let store = pitta_state::StateStore::new(test_state());
        let runner = Arc::new(CaptureRunner {
            jobs: std::sync::Mutex::new(Vec::new()),
        });
        let service = TaskService::new(board.clone(), runner.clone(), store.clone());
        let started = service.clone().start_blocking(TaskKey::Scan, None, |ctx| {
            ctx.commit(|state| {
                state.set_status_message("stale");
                pitta_state::Applied::domain(pitta_state::RevisionDomain::View)
            });
        });
        assert!(started.is_started());
        assert_eq!(store.current_generation("scan"), Some(1));
        let job = runner.jobs.lock().unwrap().pop().expect("blocking job captured");
        job.run();
        // 开新一代（同一键）让旧世代过期，再执行 drain。
        let _ = service.clone().start_blocking(TaskKey::Scan, None, |_| {});
        assert_eq!(store.current_generation("scan"), Some(2));
        assert_eq!(service.drain_commits(), 0);
        assert_eq!(service.pending_commits(), 0);
        assert!(store.read(|state| state.status_message.is_none()));
    }

    /// NshRunner 的阻塞任务真的在另一个线程上执行。
    #[test]
    fn test_nsh_runner_runs_blocking_on_another_thread() {
        let runner = Arc::new(NshRunner);
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let job = BlockingJob::new(move || {
            flag.store(true, Ordering::Release);
            let _ = tx.send(std::thread::current().id());
        });
        runner.run_blocking(TaskKey::Scan, Generation::zero(), job);
        let worker = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("blocking job should run");
        assert!(done.load(Ordering::Acquire));
        assert_ne!(worker, std::thread::current().id());
    }

    /// NshRunner::on_engine 在测试线程（非引擎线程）上仍执行闭包。
    #[test]
    fn test_nsh_runner_on_engine_runs_in_tests() {
        let runner = NshRunner;
        let flag = Arc::new(AtomicBool::new(false));
        let f = flag.clone();
        runner.on_engine(Box::new(move || {
            f.store(true, Ordering::Release);
        }));
        assert!(flag.load(Ordering::Acquire));
    }

    /// 真实目录：open_directory 在 NshRunner 上跑完，结果写入 StateStore（items/current_dir）。
    #[test]
    fn test_open_directory_scans_real_dir_and_commits() {
        let dir = std::env::temp_dir().join(format!("pitta-native-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::RgbImage::from_pixel(32, 32, image::Rgb([120, 30, 200]));
        img.save_with_format(dir.join("sample.jpg"), image::ImageFormat::Jpeg)
            .unwrap();
        let request = serde_json::json!({ "path": dir.to_string_lossy(), "recursive": false });
        let result = TaskApi::open_directory(request.to_string());
        assert_eq!(result.get("ok").unwrap().as_bool(), Some(true));
        // 等待阻塞线程完成扫描并 drain commit。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut committed = false;
        while std::time::Instant::now() < deadline {
            // 模拟引擎线程的一轮：drain commit 并按收尾队列写终态。
            TaskApi::drain_commits();
            let items = with_store(|store| store.read(|s| s.items.len()));
            if items > 0 {
                committed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(committed, "扫描结果未写回 State");
        with_store(|store| {
            let dir_stored = store.read(|s| s.current_dir.clone());
            assert_eq!(dir_stored, Some(dir.clone()));
            let page = store.read(|s| s.item_page(0, 10).len());
            assert_eq!(page, 1);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rename_selected_rejects_blank_template() {
        for raw in [r#"{"template":""}"#, r#"{"template":"   \t\n  "}"#] {
            let res = TaskApi::rename_selected(raw.to_owned());
            assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(false), "{res}");
            assert_eq!(
                res.get("error").and_then(JsonValue::as_str),
                Some("命名模板不能为空"),
                "{res}"
            );
        }
    }

    #[test]
    fn test_rescan_preserves_recursive_and_skip_raw() {
        let base = std::env::temp_dir().join(format!("pitta-native-rescan-{}", std::process::id()));
        let sub = base.join("sub");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&sub).unwrap();
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([10, 180, 90]));
        img.save_with_format(sub.join("card.jpg"), image::ImageFormat::Jpeg)
            .unwrap();

        let open_res = TaskApi::open_directory(
            serde_json::json!({
                "path": base.to_string_lossy(),
                "recursive": true,
                "skipRaw": true
            })
            .to_string(),
        );
        assert_eq!(open_res.get("ok").and_then(JsonValue::as_bool), Some(true), "{open_res}");
        assert_eq!(open_res.get("recursive").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(open_res.get("skipRaw").and_then(JsonValue::as_bool), Some(true));

        let rescan_immediate = TaskApi::rescan();
        assert_eq!(
            rescan_immediate.get("ok").and_then(JsonValue::as_bool),
            Some(true),
            "{rescan_immediate}"
        );
        assert_eq!(rescan_immediate.get("recursive").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(rescan_immediate.get("skipRaw").and_then(JsonValue::as_bool), Some(true));

        let wait_scan = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while std::time::Instant::now() < deadline {
                TaskApi::drain_commits();
                let running = with_service(|service| service.board().is_running(&TaskKey::Scan));
                if !running {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            TaskApi::drain_commits();
        };
        wait_scan();
        assert_eq!(
            with_store(|store| store.read(|s| (s.scan_recursive, s.scan_skip_raw, s.items.len()))),
            (true, true, 1)
        );

        // 非递归打开只有子目录照片的目录：自动回退到递归后，rescan 仍保持 recursive=true 与 skipRaw=true。
        let fallback_open = TaskApi::open_directory(
            serde_json::json!({
                "path": base.to_string_lossy(),
                "recursive": false,
                "skipRaw": true
            })
            .to_string(),
        );
        assert_eq!(fallback_open.get("ok").and_then(JsonValue::as_bool), Some(true));
        wait_scan();
        assert_eq!(
            with_store(|store| store.read(|s| (s.scan_recursive, s.scan_skip_raw, s.items.len()))),
            (true, true, 1)
        );
        let rescan_after_fallback = TaskApi::rescan();
        assert_eq!(rescan_after_fallback.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(rescan_after_fallback.get("recursive").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(rescan_after_fallback.get("skipRaw").and_then(JsonValue::as_bool), Some(true));
        wait_scan();

        let _ = std::fs::remove_dir_all(&base);
    }

    /// openDirectory 扫描完成后自动启动 Thumb 任务并分批流式写入缩略图；再次打开目录会清空旧 thumbs。
    #[test]
    fn test_open_directory_auto_starts_thumbnails_and_streams_batches() {
        let dir = std::env::temp_dir().join(format!("pitta-native-autothumb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 写入 10 张小图（超过首批 4 张，验证增量批提交 + 尾部 flush）。
        for i in 0..10 {
            let img = image::RgbImage::from_pixel(24, 24, image::Rgb([(i * 20) as u8, 80, 160]));
            img.save_with_format(dir.join(format!("img_{i:02}.jpg")), image::ImageFormat::Jpeg)
                .unwrap();
        }
        // 预先塞入一条旧目录缩略图缓存，确认 openDirectory 会清空。
        with_store(|store| {
            store.apply(|s| {
                s.remember_thumb_path(
                    "/stale/old.jpg",
                    Some(1),
                    GRID_THUMB_SIZE,
                    std::path::PathBuf::from("/tmp/old.jpg"),
                );
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let open_res = TaskApi::open_directory(
            serde_json::json!({
                "path": dir.to_string_lossy(),
                "recursive": false
            })
            .to_string(),
        );
        assert_eq!(open_res.get("ok").and_then(JsonValue::as_bool), Some(true), "{open_res}");
        assert!(
            with_store(|store| store.read(|s| s.cached_thumb_path("/stale/old.jpg", Some(1), GRID_THUMB_SIZE).is_none())),
            "open_directory 应清空旧 thumbs 缓存"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut saw_thumb_started = false;
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let (items, cached, thumb_running) = with_store(|store| {
                let running = with_service(|service| service.board().is_running(&TaskKey::Thumb));
                store.read(|s| {
                    let cached = s
                        .items
                        .iter()
                        .filter(|m| {
                            s.cached_thumb_path(&m.primary_path, m.file_size, GRID_THUMB_SIZE)
                                .is_some()
                        })
                        .count();
                    (s.items.len(), cached, running)
                })
            });
            if thumb_running || cached > 0 {
                saw_thumb_started = true;
            }
            if items == 10 && cached == 10 && !thumb_running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(saw_thumb_started, "扫描完成后应自动启动 Thumb 任务");
        let (items, cached) = with_store(|store| {
            store.read(|s| {
                let cached = s
                    .items
                    .iter()
                    .filter(|m| {
                        s.cached_thumb_path(&m.primary_path, m.file_size, GRID_THUMB_SIZE)
                            .is_some()
                    })
                    .count();
                (s.items.len(), cached)
            })
        });
        assert_eq!(items, 10);
        assert_eq!(cached, 10);
        assert_eq!(with_store(|store| crate::state::shell_of(store).thumb_count), 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 已有 `.pt/thumbs` 缓存的 RAW 文件应直接复用缓存路径，不触发 RAW 解码。
    #[test]
    fn test_start_thumb_task_reuses_existing_pt_thumbs_cache() {
        let root = std::env::temp_dir().join(format!("pitta-native-ptreuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs = root.join(".pt").join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let raw_path = root.join("bird.RW2");
        std::fs::write(&raw_path, b"NOT_REAL_RAW_BYTES").unwrap();
        let file_size = std::fs::metadata(&raw_path).unwrap().len();
        let source = pitta_tasks::source_file_of_path(&raw_path.to_string_lossy(), Some(file_size)).unwrap();
        let mgr = pitta_imaging::ImageManager::new_lazy(Some(thumbs));
        let cached_path = mgr
            .thumbnail_cache()
            .unwrap()
            .expected_path(&source, GRID_THUMB_SIZE, "std");
        std::fs::write(&cached_path, b"\xff\xd8cached").unwrap();

        with_store(|store| {
            store.apply_command(pitta_state::Command::OpenDirectory(root.to_string_lossy().to_string()));
            store.apply(|state| {
                state.items = vec![photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: "bird".to_owned(),
                        source_files: vec![source.clone()],
                        primary_index: 0,
                    },
                    0,
                )];
                state.recompute_pipeline();
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let started = TaskApi::build_thumbnails();
        assert_eq!(started.get("ok").and_then(JsonValue::as_bool), Some(true), "{started}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let hit = with_store(|store| {
                store.read(|s| {
                    s.cached_thumb_path(&raw_path.to_string_lossy(), Some(file_size), GRID_THUMB_SIZE)
                })
            });
            if hit.is_some() {
                assert_eq!(hit.unwrap(), cached_path);
                let _ = std::fs::remove_dir_all(&root);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&root);
        panic!("start_thumb_task 应直接复用 .pt/thumbs 中的已有 RAW 缩略图缓存");
    }

    /// 后台任务入队 commit 与收尾后，无需任何 100ms 定时轮询 `TaskApi.drainCommits()`，
    /// `StateSubscription::next()` 自动唤醒并 drain 落地（扫描 + 缩略图 + 任务归零全链路）。
    #[test]
    fn test_commit_wake_auto_drains_via_state_subscription_without_polling() {
        struct UnparkWake(std::thread::Thread);
        impl std::task::Wake for UnparkWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "pitta-commit-wake-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::RgbImage::from_pixel(24, 24, image::Rgb([40, 140, 220]));
        img.save_with_format(dir.join("wake.jpg"), image::ImageFormat::Jpeg)
            .unwrap();

        let sub = crate::state::StateSubscription::new();
        let open_res = TaskApi::open_directory(
            serde_json::json!({
                "path": dir.to_string_lossy(),
                "recursive": false
            })
            .to_string(),
        );
        assert_eq!(open_res.get("ok").and_then(JsonValue::as_bool), Some(true), "{open_res}");

        let wake = Arc::new(UnparkWake(std::thread::current()));
        let waker = std::task::Waker::from(wake);
        let mut cx = std::task::Context::from_waker(&waker);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);

        let mut saw_items = false;
        let mut saw_thumb = false;
        let mut saw_idle_after_thumb = false;

        // 全程不调用 TaskApi::drain_commits()，只驱动 StateSubscription::next()！
        while std::time::Instant::now() < deadline {
            let mut fut = std::pin::pin!(sub.next_future());
            let ev = loop {
                if let std::task::Poll::Ready(ev) = fut.as_mut().poll(&mut cx) {
                    break ev;
                }
                let now = std::time::Instant::now();
                assert!(now < deadline, "commit wake timed out");
                std::thread::park_timeout(deadline.saturating_duration_since(now));
            };
            assert!(ev.is_some(), "subscription unexpectedly stopped");
            let shell = with_store(|store| crate::state::shell_of(store));
            if shell.photo_count == 1 {
                saw_items = true;
            }
            if shell.thumb_count == 1 {
                saw_thumb = true;
            }
            if saw_items && saw_thumb && shell.task_count == 0 {
                saw_idle_after_thumb = true;
                break;
            }
        }
        assert!(saw_items, "扫描结果应通过 commit-wake 自动落地");
        assert!(saw_thumb, "缩略图应通过 commit-wake 自动落地");
        assert!(saw_idle_after_thumb, "任务结束后应通过 Tasks 事件归零 task_count");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归测试：高频连续 open_directory 绝不因 FinishRequest 抢跑而丢弃 Scan commit。
    #[test]
    fn test_process_engine_turn_never_drops_scan_commit_before_finish() {
        struct UnparkWake(std::thread::Thread);
        impl std::task::Wake for UnparkWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "pitta-finish-race-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..3 {
            let img = image::RgbImage::from_pixel(16, 16, image::Rgb([(i * 60) as u8, 120, 180]));
            img.save_with_format(dir.join(format!("p{i}.jpg")), image::ImageFormat::Jpeg)
                .unwrap();
        }

        let sub = crate::state::StateSubscription::new();
        let wake = Arc::new(UnparkWake(std::thread::current()));
        let waker = std::task::Waker::from(wake);
        let mut cx = std::task::Context::from_waker(&waker);

        for round in 0..20 {
            let res = TaskApi::open_directory(
                serde_json::json!({
                    "path": dir.to_string_lossy(),
                    "recursive": false
                })
                .to_string(),
            );
            assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true), "round {round}: {res}");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let (items, scan_running) = with_store(|store| {
                    let running = with_service(|svc| svc.board().is_running(&TaskKey::Scan));
                    (store.read(|s| s.items.len()), running)
                });
                if items == 3 && !scan_running {
                    break;
                }
                assert!(
                    !(items == 0 && !scan_running && with_service(|svc| svc.pending_commits() == 0)
                        && current_finish_queue().lock().is_empty()),
                    "round {round}: Scan finished with 0 items — scan commit was dropped!"
                );
                let mut fut = std::pin::pin!(sub.next_future());
                let _ = loop {
                    if let std::task::Poll::Ready(ev) = fut.as_mut().poll(&mut cx) {
                        break ev;
                    }
                    let now = std::time::Instant::now();
                    assert!(now < deadline, "round {round} timed out (items={items}, scan_running={scan_running})");
                    std::thread::park_timeout(deadline.saturating_duration_since(now));
                };
            }
        }
        let _ = TaskApi::close_directory();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Wave 2 (P1-3b)：验证 `TaskApi.prioritizeThumbRange` 边界钳制、无活动调度器安全空操作、
    /// 以及多 worker `ThumbnailScheduler` 启动期间的视口抢占与干净取消。
    #[test]
    fn test_prioritize_thumb_range_clamps_and_preempts_scheduler() {
        // 无活动调度器时安全返回 ok=true, queued=0。
        let idle = TaskApi::prioritize_thumb_range(0.0, 20.0);
        assert_eq!(idle.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(idle.get("queued").and_then(JsonValue::as_u64), Some(0));

        let dir = std::env::temp_dir().join(format!(
            "pitta-prioritize-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sources = Vec::new();
        for i in 0..12 {
            let p = dir.join(format!("img_{i:02}.jpg"));
            let img = image::RgbImage::from_pixel(64, 48, image::Rgb([(i * 20) as u8, 100, 180]));
            img.save_with_format(&p, image::ImageFormat::Jpeg).unwrap();
            let size = std::fs::metadata(&p).unwrap().len();
            sources.push(photo_domain::SourceFile {
                path: p,
                format: photo_domain::ImageFormat::Jpeg,
                file_size: Some(size),
            });
        }

        with_store(|store| {
            store.apply_command(pitta_state::Command::OpenDirectory(
                dir.to_string_lossy().to_string(),
            ));
            store.apply(|s| {
                s.items = sources
                    .iter()
                    .enumerate()
                    .map(|(i, src)| {
                        photo_domain::CaptureMeta::from_capture(
                            &photo_domain::Capture {
                                base_name: format!("img_{i:02}"),
                                source_files: vec![src.clone()],
                                primary_index: 0,
                            },
                            i,
                        )
                    })
                    .collect();
                s.recompute_pipeline();
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        let started = TaskApi::build_thumbnails();
        assert_eq!(started.get("ok").and_then(JsonValue::as_bool), Some(true), "{started}");

        // 合法半开区间 [8, 12) 返回 queued=4（或若任务极快已完成则为 0），越界区间 [10, 999) 安全钳制。
        let res = TaskApi::prioritize_thumb_range(8.0, 12.0);
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true));
        let q = res.get("queued").and_then(JsonValue::as_u64).unwrap();
        assert!(q == 4 || q == 0, "unexpected queued={q}");
        let empty_range = TaskApi::prioritize_thumb_range(5.0, 5.0);
        assert_eq!(empty_range.get("queued").and_then(JsonValue::as_u64), Some(0));

        // 等全部 12 张通过多 worker 调度器完成并写入 State（且路径全部为绝对路径）。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let shell = with_store(|store| crate::state::shell_of(store));
            if shell.thumb_count == 12 && shell.task_count == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(with_store(|store| crate::state::shell_of(store).thumb_count), 12);
        for i in 0..12 {
            let p = with_store(|store| store.read(|s| crate::state::thumbnail_path_json(s, i)));
            let p_str = p.as_str().expect("thumb path should be ready");
            assert!(std::path::Path::new(p_str).is_absolute(), "thumb path must be absolute: {p_str}");
        }

        let _ = TaskApi::close_directory();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cancel_returns_key_and_respects_dedupe_aliases() {
        let idle = TaskApi::cancel("scan".to_owned());
        assert_eq!(idle["ok"].as_bool(), Some(true));
        assert_eq!(idle["cancelled"].as_bool(), Some(false));
        assert_eq!(idle["key"].as_str(), Some("scan"));

        let board = TaskBoard::new();
        let store = pitta_state::StateStore::new(test_state());
        let runner = Arc::new(CaptureRunner {
            jobs: std::sync::Mutex::new(Vec::new()),
        });
        let service = TaskService::new(board.clone(), runner, store);

        let rec = board.begin(TaskKey::ImportRun, Some("import_folder".into())).unwrap();
        let rec_del = board.begin(TaskKey::Delete, Some("delete".into())).unwrap();
        assert!(!rec.cancel.is_cancelled(), "正交拆分后启动 Delete 不应误取消正在运行的 ImportRun");
        assert!(!cancel_by_alias(&service, "delete", &parse_task_key("import")));
        assert!(cancel_by_alias(&service, "delete", &parse_task_key("delete")));
        assert!(rec_del.cancel.is_cancelled());
        assert!(!rec.cancel.is_cancelled());
        assert!(cancel_by_alias(&service, "import", &parse_task_key("import")));
        assert!(rec.cancel.is_cancelled());

        let rec_copy = board.begin(TaskKey::Copy, Some("copy".into())).unwrap();
        let rec_move = board.begin(TaskKey::Move, Some("move".into())).unwrap();
        assert!(!rec_copy.cancel.is_cancelled(), "正交拆分后启动 Move 不应误取消正在运行的 Copy");
        assert!(cancel_by_alias(&service, "move", &parse_task_key("move")));
        assert!(rec_move.cancel.is_cancelled());
        assert!(!rec_copy.cancel.is_cancelled());
        assert!(cancel_by_alias(&service, "copy", &parse_task_key("copy")));
        assert!(rec_copy.cancel.is_cancelled());

        let rec_export = board.begin(TaskKey::Export, None).unwrap();
        assert!(cancel_by_alias(&service, "export", &TaskKey::Export));
        assert!(rec_export.cancel.is_cancelled());
    }

    #[test]
    fn test_navigate_back_and_up_manage_history() {
        let base = std::env::temp_dir().join(format!(
            "pitta-nav-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let child = base.join("child");
        std::fs::create_dir_all(&child).unwrap();

        let _ = TaskApi::close_directory();
        assert_eq!(TaskApi::navigate_back()["ok"].as_bool(), Some(false));
        assert_eq!(TaskApi::navigate_up()["ok"].as_bool(), Some(false));

        let open_base = TaskApi::open_directory(
            serde_json::json!({ "path": base.to_string_lossy(), "recursive": false }).to_string(),
        );
        assert_eq!(open_base["ok"].as_bool(), Some(true));
        let open_child = TaskApi::open_directory(
            serde_json::json!({ "path": child.to_string_lossy(), "recursive": false }).to_string(),
        );
        assert_eq!(open_child["ok"].as_bool(), Some(true));
        assert!(with_store(|s| s.read(|st| st.can_go_back())));
        assert!(with_store(|s| s.read(|st| st.can_go_up())));

        let back = TaskApi::navigate_back();
        assert_eq!(back["ok"].as_bool(), Some(true), "{back}");
        assert_eq!(back["path"].as_str(), Some(base.to_string_lossy().as_ref()));
        assert!(!with_store(|s| s.read(|st| st.can_go_back())));

        // Navigate back into child, then navigateUp back to base (which pushes child onto history).
        let _ = TaskApi::open_directory(
            serde_json::json!({ "path": child.to_string_lossy(), "recursive": false }).to_string(),
        );
        let up = TaskApi::navigate_up();
        assert_eq!(up["ok"].as_bool(), Some(true), "{up}");
        assert_eq!(up["path"].as_str(), Some(base.to_string_lossy().as_ref()));
        assert!(with_store(|s| s.read(|st| st.can_go_back())));

        let _ = TaskApi::close_directory();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_refresh_removable_drives_and_recognize_fallback() {
        let drives = TaskApi::refresh_removable_drives();
        assert_eq!(drives["ok"].as_bool(), Some(true));
        assert!(drives["count"].as_u64().is_some());

        let _ = TaskApi::close_directory();
        let empty = TaskApi::recognize_selected();
        assert_eq!(empty["ok"].as_bool(), Some(true));
        assert_eq!(empty["started"].as_bool(), Some(false));
        let empty_all = TaskApi::recognize_all(false);
        assert_eq!(empty_all["ok"].as_bool(), Some(true));
        assert_eq!(empty_all["started"].as_bool(), Some(false));
    }

    #[test]
    fn test_collect_recognize_targets_respects_detection_source() {
        let mut state = test_state();
        state.persist_config = false;
        let path = std::env::temp_dir().join("pitta-focus-test.jpg");
        let mut meta = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "pitta-focus-test".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path,
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(128),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.focus_point = Some(photo_domain::FocusPoint {
            x: 0.5,
            y: 0.5,
            shape: photo_domain::FocusShape::Point,
            width: 0.0,
            height: 0.0,
        });
        state.items = vec![meta];

        state.app_config.detection_source = photo_config::DetectionSource::Yolo;
        let (targets_yolo, _) = collect_recognize_targets(&state, vec![0]);
        assert_eq!(targets_yolo.len(), 1);
        assert!(targets_yolo[0].focus_point.is_none());

        state.app_config.detection_source = photo_config::DetectionSource::Focus;
        let (targets_focus, _) = collect_recognize_targets(&state, vec![0]);
        assert_eq!(targets_focus.len(), 1);
        assert!(targets_focus[0].focus_point.is_some());
    }

    #[test]
    fn test_notify_recognize_status_emits_toast_for_failures() {
        let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let _sub = with_store(|store| {
            store.subscribe(Arc::new(move |ev: &pitta_state::StateEvent| {
                sink.lock().push(ev.clone());
            }))
        });
        let res = notify_recognize_status(false, "no_broker", "未找到推理服务");
        assert_eq!(res["started"].as_bool(), Some(false));
        assert_eq!(res["status"].as_str(), Some("no_broker"));
        let captured = events.lock();
        let has_error_toast = captured.iter().any(|ev| {
            ev.notices.iter().any(|n| {
                matches!(
                    n,
                    pitta_state::Notice::Toast {
                        kind: ToastKind::Error,
                        text,
                        ..
                    } if text == "未找到推理服务"
                )
            })
        });
        assert!(has_error_toast, "no_broker must emit error toast");
    }

    /// 真实目录扫描验证（设置 PITTA_SCAN_DIR 时运行）：扫描、生成缩略图并打印摘要。
    #[test]
    fn test_scan_real_directory_when_env_set() {
        let Some(dir) = std::env::var_os("PITTA_SCAN_DIR") else {
            return;
        };
        let request = serde_json::json!({ "path": dir.to_string_lossy(), "recursive": true });
        let result = TaskApi::open_directory(request.to_string());
        assert_eq!(result.get("ok").unwrap().as_bool(), Some(true));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let items = with_store(|store| store.read(|s| s.items.len()));
            if items > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // 生成缩略图并等待完成。
        let started = TaskApi::build_thumbnails();
        assert_eq!(started.get("ok").unwrap().as_bool(), Some(true));
        loop {
            TaskApi::drain_commits();
            let done = with_service(|service| {
                service.board().active_snapshots().iter().all(|s| s.key != TaskKey::Thumb)
            });
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        TaskApi::drain_commits();
        with_store(|store| {
            store.read(|s| {
                let page = items_json(s, 0, 3);
                let first = &page.get("items").unwrap().as_array().unwrap()[0];
                eprintln!(
                    "REAL_SCAN total={} page_total={} first={} thumb0_is_data_uri={} thumb_count={} video={} audio={}",
                    s.items.len(),
                    page.get("total").unwrap().as_u64().unwrap(),
                    first.get("name").unwrap().as_str().unwrap(),
                    thumbnail_json(s, 0).as_str().is_some_and(|u| u.starts_with("data:image/jpeg;base64,")),
                    s.thumbs.len(),
                    s.items.iter().filter(|m| m.is_video()).count(),
                    s.items.iter().filter(|m| m.is_audio()).count(),
                );
            })
        });
    }

    #[test]
    fn test_drain_commits_consumes_pending_host_actions() {
        use photo_plugin::HostLibraryBackend as _;
        let _guard = crate::host_library::test_snapshot_lock();
        crate::host_library::ensure_registered();
        with_store(|store| {
            store.read(|s| crate::host_library::sync_snapshot_from_state(s));
        });
        let backend = crate::host_library::NativeLibraryBackend;
        let _ = backend
            .recognition_set_config(&serde_json::json!({ "recognition_country": "KR" }))
            .expect("queue recognition config");
        let res = TaskApi::drain_commits();
        assert!(
            res["drained"].as_u64().unwrap_or(0) >= 1,
            "expected drain_commits to consume pending host action: {res}"
        );
        with_store(|store| {
            store.read(|s| {
                assert_eq!(s.app_config.recognition_country, "KR");
            });
        });
    }

    #[test]
    fn test_batch_copy_rejects_dest_inside_source_and_honors_scope_and_pair_raw() {
        let tmp = std::env::temp_dir().join(format!("pitta-tasks-batch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        let sub = src.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let jpg = src.join("bird.jpg");
        let raw = src.join("bird.ARW");
        std::fs::write(&jpg, b"jpg").unwrap();
        std::fs::write(&raw, b"raw").unwrap();

        assert!(is_dest_inside_source(&src, &src));
        assert!(is_dest_inside_source(&src, &sub));
        assert!(is_dest_inside_source(&src, &src.join("nonexistent_nested_sub")));
        assert!(!is_dest_inside_source(&src, &tmp.join("dest")));
        #[cfg(windows)]
        {
            let upper_sub = std::path::PathBuf::from(sub.to_string_lossy().to_ascii_uppercase());
            assert!(is_dest_inside_source(&src, &upper_sub));
        }

        let mut meta = photo_domain::CaptureMeta::default();
        meta.primary_path = jpg.to_string_lossy().to_string();
        meta.base_name = "bird".to_owned();
        meta.primary_format = "JPG".to_owned();
        meta.extensions = vec!["JPG".to_owned(), "ARW".to_owned()];

        with_store(|store| {
            store.apply(|s| {
                s.current_dir = Some(src.clone());
                s.items = vec![meta];
                s.selected_indices.clear();
                s.recompute_pipeline();
                ((), pitta_state::Applied::none())
            });
        });

        let (_, paths_sel) = batch_target_paths("selected", false);
        assert!(paths_sel.is_empty());
        let (_, paths_vis) = batch_target_paths("visible", true);
        assert_eq!(paths_vis.len(), 2);

        let rejected_same = batch_copy_move(
            serde_json::json!({ "dest": src.to_string_lossy(), "scope": "visible" }).to_string(),
            false,
        );
        assert_eq!(rejected_same["ok"].as_bool(), Some(false));
        assert!(
            rejected_same["error"]
                .as_str()
                .is_some_and(|e| e.contains("目标目录不能与当前目录相同或位于当前目录内部")),
            "{rejected_same}"
        );
        let rejected_sub = batch_copy_move(
            serde_json::json!({ "dest": sub.to_string_lossy(), "scope": "visible" }).to_string(),
            false,
        );
        assert_eq!(rejected_sub["ok"].as_bool(), Some(false));
        assert!(
            rejected_sub["error"]
                .as_str()
                .is_some_and(|e| e.contains("目标目录不能与当前目录相同或位于当前目录内部")),
            "{rejected_sub}"
        );

        // scan_import_source works on arbitrary folder without mutating current_dir.
        let other = tmp.join("card");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("card_01.jpg"), b"img").unwrap();
        let scanned = scan_import_source_sync(other.to_string_lossy().to_string(), false);
        assert_eq!(scanned["ok"].as_bool(), Some(true));
        assert_eq!(scanned["total"].as_u64(), Some(1));
        assert_eq!(
            with_store(|store| store.read(|s| s.current_dir.clone())),
            Some(src)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_region_recognition_merge_persist_and_cancel_flow() {
        // 1. parse_region_bbox validation & coordinate normalization
        let ok_bbox = parse_region_bbox(&serde_json::json!({
            "kind": "RecognizeRegion",
            "bbox": { "x1": 0.8, "y1": 0.6, "x2": 0.2, "y2": -0.1 }
        }))
        .expect("swapped/clamped bbox should normalize");
        assert!((ok_bbox.x1 - 0.2).abs() < 1e-5);
        assert!((ok_bbox.x2 - 0.8).abs() < 1e-5);
        assert!((ok_bbox.y1 - 0.0).abs() < 1e-5);
        assert!((ok_bbox.y2 - 0.6).abs() < 1e-5);

        assert!(parse_region_bbox(&serde_json::json!({ "kind": "RecognizeRegion" })).is_err());
        assert!(
            parse_region_bbox(&serde_json::json!({
                "kind": "RecognizeRegion",
                "bbox": { "x1": 0.3, "y1": 0.3, "x2": 0.3, "y2": 0.5 }
            }))
            .is_err()
        );

        // 2. Merge manual subject with existing folder_db record, persist, select new subject, emit domains
        let tmp = std::env::temp_dir().join(format!(
            "pitta-tasks-region-rec-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let photo_path = tmp.join("kingfisher.jpg");
        std::fs::write(&photo_path, b"dummy").unwrap();
        let db = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();

        let existing_taxon =
            photo_domain::TaxonMatch::custom("白鹭", Some("Egretta garzetta")).unwrap();
        let existing_rec = photo_domain::Recognition {
            status: photo_domain::RecognitionStatus::Confirmed,
            taxon: Some(existing_taxon.clone()),
            confidence: Some(92.0),
            bbox: Some(photo_domain::BBox::new(0.05, 0.1, 0.4, 0.6)),
            subjects: vec![photo_domain::SubjectRecognition {
                index: 0,
                bbox: photo_domain::BBox::new(0.05, 0.1, 0.4, 0.6),
                taxon: Some(existing_taxon),
                class_index: Some(1),
                confidence: Some(92.0),
                candidates: Vec::new(),
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            }],
            ..Default::default()
        };
        db.upsert_recognition("kingfisher.jpg", &existing_rec).unwrap();

        let mut meta = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "kingfisher".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: photo_path.clone(),
                    format: photo_domain::ImageFormat::Jpeg,
                    file_size: Some(1024),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.enrich_with_recognition(&existing_rec);

        let mut state = test_state();
        state.current_dir = Some(tmp.clone());
        state.folder_db = Some(db);
        state.items = vec![meta];
        state.recompute_pipeline();
        state.select_single(0);
        state.show_bbox = false;
        state.region_recognizing = true;
        state.region_recog_gen = 7;
        let scan_gen = state.scan_generation;

        let target_bbox = photo_domain::BBox::new(0.55, 0.25, 0.85, 0.75);
        let manual_taxon =
            photo_domain::TaxonMatch::custom("普通翠鸟", Some("Alcedo atthis")).unwrap();
        let region_rec = photo_domain::Recognition {
            status: photo_domain::RecognitionStatus::Confirmed,
            taxon: Some(manual_taxon.clone()),
            confidence: Some(88.5),
            bbox: Some(target_bbox),
            subjects: vec![photo_domain::SubjectRecognition {
                index: 0,
                bbox: target_bbox,
                taxon: Some(manual_taxon),
                class_index: Some(2),
                confidence: Some(88.5),
                candidates: Vec::new(),
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            }],
            ..Default::default()
        };
        let region_emb = photo_domain::PhotoEmbedding {
            model: "bioclip25".to_owned(),
            dim: 3,
            vector: vec![0.1, 0.2, 0.3],
            full_frame_vector: None,
            bbox: Some(target_bbox),
            bif_margin: None,
            computed_at: "2026-12-24T00:00:00Z".to_owned(),
        };

        let applied = apply_region_recognition_to_state(
            &mut state,
            &photo_path.to_string_lossy(),
            target_bbox,
            scan_gen,
            7,
            region_rec.clone(),
            Some(region_emb),
        );
        assert!(applied.domains.contains(RevisionDomain::Pipeline));
        assert!(applied.domains.contains(RevisionDomain::Selection));
        assert!(applied.domains.contains(RevisionDomain::Preview));
        assert!(applied.domains.contains(RevisionDomain::Library));
        assert!(!state.region_recognizing);
        assert!(state.region_bbox.is_none());
        assert!(state.show_bbox);
        assert_eq!(state.selected_subject_index, Some(1));
        assert_eq!(state.items[0].subjects.len(), 2);
        assert_eq!(state.items[0].subjects[1].display_name, "普通翠鸟");
        assert_eq!(
            state.items[0].subjects[1].source,
            photo_domain::SubjectSource::ManualRegion
        );
        assert_eq!(state.items[0].subjects[1].bbox, target_bbox);

        // Verify persisted to folder_db
        let persisted = state
            .folder_db
            .as_ref()
            .unwrap()
            .get_recognition("kingfisher.jpg")
            .unwrap()
            .expect("recognition persisted");
        assert_eq!(persisted.subjects.len(), 2);
        assert_eq!(
            persisted.subjects[1].source,
            photo_domain::SubjectSource::ManualRegion
        );
        assert!(state.photo_embeddings.contains_key("kingfisher.jpg"));

        // 3. Stale generation after cancel is discarded without touching state
        state.region_recognizing = true;
        state.region_recog_gen = 8;
        let was_rec = state.clear_region_box();
        assert!(was_rec);
        assert!(!state.region_recognizing);
        assert_eq!(state.region_recog_gen, 9);
        let stale_applied = apply_region_recognition_to_state(
            &mut state,
            &photo_path.to_string_lossy(),
            target_bbox,
            scan_gen,
            8,
            region_rec,
            None,
        );
        assert!(stale_applied.domains.is_empty());
        assert_eq!(state.items[0].subjects.len(), 2);

        // 4. Unrecognized region result clears region_recognizing without adding an empty subject
        state.region_recognizing = true;
        state.region_recog_gen = 10;
        let empty_rec = photo_domain::Recognition {
            status: photo_domain::RecognitionStatus::Unrecognized,
            failure_stage: photo_domain::RecognitionFailureStage::Classification,
            ..Default::default()
        };
        let empty_applied = apply_region_recognition_to_state(
            &mut state,
            &photo_path.to_string_lossy(),
            target_bbox,
            scan_gen,
            10,
            empty_rec,
            None,
        );
        assert!(empty_applied.domains.contains(RevisionDomain::Preview));
        assert!(!state.region_recognizing);
        assert_eq!(state.items[0].subjects.len(), 2);

        drop(state);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_request_media_preview_wav_generation_cache_hit_and_external_plan() {
        let tmp = std::env::temp_dir().join(format!(
            "pitta-tasks-media-prev-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // 构造一个最小的 16-bit 8kHz 单声道 PCM WAV 文件（0.25s 正弦波，纯 Rust 解码不依赖 ffmpeg）
        let wav_path = tmp.join("bird_song.wav");
        let sample_rate: u32 = 8000;
        let num_samples: usize = 2000;
        let data_bytes: u32 = (num_samples * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let sample = ((t * 2400.0 * std::f32::consts::TAU).sin() * 16000.0) as i16;
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&wav_path, &wav).unwrap();
        let file_size = std::fs::metadata(&wav_path).unwrap().len();

        let cache_dir = tmp.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let mut meta = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "bird_song".to_owned(),
                source_files: vec![photo_domain::SourceFile {
                    path: wav_path.clone(),
                    format: photo_domain::ImageFormat::Other,
                    file_size: Some(file_size),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.media_kind = photo_domain::MediaKind::Audio;
        meta.primary_format = "WAV".to_owned();

        with_store(|store| {
            store.apply(|s| {
                s.current_dir = Some(tmp.clone());
                s.image_manager = pitta_imaging::ImageManager::new(Some(cache_dir.clone()));
                s.items = vec![meta];
                s.media_preview_path = None;
                s.media_preview_request = None;
                s.media_preview_failed = None;
                s.recompute_pipeline();
                s.select_single(0);
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        // 1. 首次请求启动后台生成
        let req1 = request_media_preview(Some(0), None);
        assert_eq!(req1["ok"].as_bool(), Some(true), "{req1}");
        assert_eq!(req1["started"].as_bool(), Some(true), "{req1}");

        // 2. 等待后台生成完成并 drain
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let generated_path = loop {
            TaskApi::drain_commits();
            let got = with_store(|store| {
                store.read(|s| {
                    s.media_preview_path
                        .as_ref()
                        .map(|(_, png, _)| png.clone())
                })
            });
            if let Some(p) = got {
                break p;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for WAV media preview generation"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(generated_path.is_file(), "generated PNG must exist on disk");

        // 3. 再次请求直接命中缓存
        let req2 = request_media_preview(Some(0), None);
        assert_eq!(req2["ok"].as_bool(), Some(true));
        assert_eq!(req2["cached"].as_bool(), Some(true));
        assert_eq!(req2["started"].as_bool(), Some(false));

        // 4. 清空内存状态后，selection_info 仍能从磁盘缓存只读命中 mediaPreviewPath
        with_store(|store| {
            store.apply(|s| {
                s.media_preview_path = None;
                ((), Applied::none())
            });
        });
        let info = crate::state::StateApi::selection_info();
        assert_eq!(info["mediaKind"].as_str(), Some("audio"));
        assert!(
            info["mediaSummary"]
                .as_str()
                .is_some_and(|s| s.contains("WAV") && !s.contains('·')),
            "unexpected mediaSummary: {info}"
        );
        assert!(
            info["mediaPreviewPath"].as_str().is_some_and(|p| p.ends_with(".png")),
            "expected disk cache hit for mediaPreviewPath: {info}"
        );

        // 5. 外部播放规划（不派生外部进程）+ 缺文件校验
        with_store(|store| {
            store.read(|s| {
                let (planned_path, cmd) = plan_external_media_launch(s, None).unwrap();
                assert_eq!(planned_path, wav_path);
                assert!(!cmd.program.is_empty());
                assert!(!cmd.args.is_empty());
                assert!(plan_external_media_launch(s, Some("/nonexistent/bird_missing.wav")).is_err());
            });
        });

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_check_recognizer_idle_never_blocks_when_recognizer_mutex_held_or_job_active() {
        let recognizer_mutex = with_store(|store| {
            store.apply(|s| {
                s.app_config.recognizer_idle_unload_minutes = 1;
                s.recognizer_resident
                    .store(true, std::sync::atomic::Ordering::Release);
                // 模拟早已超过 1 分钟空闲阈值
                s.recognizer_last_used = std::time::Instant::now() - Duration::from_secs(600);
                s.recognizer_last_used_ms
                    .store(0, std::sync::atomic::Ordering::Release);
                (Arc::clone(&s.recognizer), Applied::none())
            })
        });

        // 场景 A：后台线程长持 recognizer.lock()，引擎线程调用 check_recognizer_idle_impl 必须立即 try_lock 返回不阻塞
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let rec_bg = Arc::clone(&recognizer_mutex);
        let worker = std::thread::spawn(move || {
            let _guard = rec_bg.lock();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();

        let t0 = std::time::Instant::now();
        let res = check_recognizer_idle_impl();
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "check_recognizer_idle_impl 不得在 StateStore 锁内阻塞等待 recognizer.lock()"
        );
        assert_eq!(res["ok"].as_bool(), Some(true));
        assert_eq!(res["unloaded"].as_bool(), Some(false));
        assert!(with_store(|store| store.read(|s| {
            s.recognizer_resident.load(std::sync::atomic::Ordering::Acquire)
        })));

        release_tx.send(()).unwrap();
        worker.join().unwrap();

        // 场景 B：有活跃 RecognizerJobGuard 时即使未持互斥锁且旧 Instant 过期，也不得误卸载
        let job_guard = with_store(|store| {
            store.apply(|s| {
                let g = s.begin_recognizer_job();
                s.recognizer_last_used = std::time::Instant::now() - Duration::from_secs(600);
                (g, Applied::none())
            })
        });
        let res_busy = check_recognizer_idle_impl();
        assert_eq!(res_busy["unloaded"].as_bool(), Some(false));
        drop(job_guard);

        // 恢复默认配置
        with_store(|store| {
            store.apply(|s| {
                s.app_config.recognizer_idle_unload_minutes = 0;
                s.recognizer_resident
                    .store(false, std::sync::atomic::Ordering::Release);
                ((), Applied::none())
            });
        });
    }

    #[test]
    fn test_start_recognize_task_does_not_block_when_recognizer_locked() {
        let recognizer_mutex = with_store(|store| {
            store.apply(|s| {
                s.open_directory(std::path::PathBuf::from("/tmp/rec_lock_test"));
                let mut m = photo_domain::CaptureMeta::default();
                m.base_name = "bird01".to_owned();
                m.primary_path = "/tmp/rec_lock_test/bird01.jpg".to_owned();
                s.items = vec![m];
                s.recognizer_resident
                    .store(false, std::sync::atomic::Ordering::Release);
                (Arc::clone(&s.recognizer), Applied::none())
            })
        });

        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let rec_bg = Arc::clone(&recognizer_mutex);
        let worker = std::thread::spawn(move || {
            let _guard = rec_bg.lock();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();

        let t0 = std::time::Instant::now();
        let res = TaskApi::recognize_all(false);
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "TaskApi::recognize_all 不得在 UI 线程阻塞等待 recognizer.lock()"
        );
        assert_eq!(res["ok"].as_bool(), Some(true));

        let _ = TaskApi::cancel("recognize".to_owned());
        release_tx.send(()).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn test_removable_io_priority_guard_pauses_and_resumes_scheduler() {
        let base = std::env::temp_dir().join(format!(
            "pitta-removable-io-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let dir = base.join("src");
        let cache_dir = base.join("cache");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([12, 34, 56]));
        let img_path = dir.join("sample.jpg");
        img.save(&img_path).unwrap();
        let source = photo_domain::SourceFile {
            path: img_path,
            format: photo_domain::ImageFormat::Jpeg,
            file_size: None,
        };
        let cache = photo_engine::thumbnail::ThumbnailCache::new(cache_dir.clone());
        let ready = photo_engine::thumbnail_scheduler::ThumbReadyIndex::new(cache_dir);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let scheduler = photo_engine::thumbnail_scheduler::ThumbnailScheduler::start(
            cache,
            ready,
            vec![source],
            Arc::clone(&cancel),
            photo_engine::thumbnail_scheduler::ThumbScheduleConfig {
                thumb_size: GRID_THUMB_SIZE,
                workers: 1,
                read_dimensions: false,
            },
        );
        scheduler.set_background_paused(false);

        let busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slot: ThumbSchedulerSlot = Arc::new(parking_lot::Mutex::new(Some(
            ActiveThumbScheduler {
                generation: Generation::zero().next(),
                scheduler: Some(scheduler.clone()),
                pending_viewport: None,
            },
        )));

        // 非可移动盘为 no-op
        let noop = RemovableIoPriorityGuard::enter(false, Arc::clone(&busy), Arc::clone(&slot));
        assert_eq!(busy.load(std::sync::atomic::Ordering::Acquire), 0);
        assert!(!scheduler.is_background_paused());
        drop(noop);

        // 嵌套进入可移动盘高优守卫：外层退出前保持暂停，全部退出后自动恢复
        let g1 = RemovableIoPriorityGuard::enter(true, Arc::clone(&busy), Arc::clone(&slot));
        assert_eq!(busy.load(std::sync::atomic::Ordering::Acquire), 1);
        assert!(scheduler.is_background_paused());

        let g2 = RemovableIoPriorityGuard::enter(true, Arc::clone(&busy), Arc::clone(&slot));
        assert_eq!(busy.load(std::sync::atomic::Ordering::Acquire), 2);
        assert!(scheduler.is_background_paused());

        drop(g1);
        assert_eq!(busy.load(std::sync::atomic::Ordering::Acquire), 1);
        assert!(scheduler.is_background_paused());

        drop(g2);
        assert_eq!(busy.load(std::sync::atomic::Ordering::Acquire), 0);
        assert!(!scheduler.is_background_paused());

        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_directory_session_fence_cancels_recognize_and_blocks_stale_commit_pollution() {
        use std::path::PathBuf;
        let board = TaskBoard::new();
        let store = pitta_state::StateStore::new(test_state());
        let runner = Arc::new(CaptureRunner {
            jobs: std::sync::Mutex::new(Vec::new()),
        });
        let service = TaskService::new(board.clone(), runner, store.clone());

        // 初始化旧目录 A（1 张照片 a.jpg）
        let gen_a = store.apply(|s| {
            s.open_directory(PathBuf::from("/dir_a"));
            let mut m = photo_domain::CaptureMeta::default();
            m.base_name = "a".to_owned();
            m.primary_path = "/dir_a/a.jpg".to_owned();
            s.items = vec![m];
            (s.scan_generation, Applied::none())
        });
        assert!(gen_a >= 1, "open_directory 必须递增 scan_generation");

        let started = service.clone().start_blocking(TaskKey::Recognize, None, |_| {});
        let rec_record = started.record().unwrap().clone();
        service.sync_generation(&TaskKey::Recognize);
        assert!(board.is_running(&TaskKey::Recognize));

        // 切换至新目录 B：cancel_directory_bound_tasks 必须取消 Recognize，且 scan_generation 递增
        let cancelled = cancel_directory_bound_tasks(&service, true);
        assert!(cancelled);
        assert!(rec_record.cancel.is_cancelled(), "切目录时必须置位 Recognize 取消令牌");

        let gen_b = store.apply(|s| {
            s.open_directory(PathBuf::from("/dir_b"));
            let mut m = photo_domain::CaptureMeta::default();
            m.base_name = "b".to_owned();
            m.primary_path = "/dir_b/b.jpg".to_owned();
            s.items = vec![m];
            (s.scan_generation, Applied::none())
        });
        assert!(gen_b > gen_a, "切换目录必须推进 scan_generation");

        // 即便旧线程在换代前已入队按 item_idx=0 的回写闭包，scan_generation 与 expected_path 双重栅栏也必须拦截污染
        store.apply(|state| {
            let stale_expected = "/dir_a/a.jpg";
            if state.scan_generation == gen_a {
                if let Some(meta) = state.items.get_mut(0)
                    && meta.primary_path == stale_expected
                {
                    meta.taxon_name = Some("错误污染鸟种".to_owned());
                }
            }
            ((), Applied::none())
        });
        assert_eq!(store.read(|s| s.items[0].taxon_name.clone()), None);
    }

    #[test]
    fn test_unconditional_commit_preserves_undo_ops_across_cancel_or_generation_replacement() {
        use std::path::PathBuf;
        let board = TaskBoard::new();
        let store = pitta_state::StateStore::new(test_state());
        let handles: Arc<std::sync::Mutex<Vec<Arc<pitta_tasks::TaskHandle>>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let runner = Arc::new(CaptureRunner {
            jobs: std::sync::Mutex::new(Vec::new()),
        });
        let service = TaskService::new(board.clone(), runner.clone(), store.clone());

        let h_slot = Arc::clone(&handles);
        let _s1 = service
            .clone()
            .start_blocking(TaskKey::Rename, Some("rename_1".into()), move |ctx| {
                h_slot.lock().unwrap().push(ctx);
            });
        // 执行捕获到的 job 拿到第一代 TaskHandle
        let job1 = runner.jobs.lock().unwrap().pop().unwrap();
        job1.run();
        let ctx1 = handles.lock().unwrap().pop().unwrap();

        // 模拟第一代任务在落盘改名后被取消并开启第二代任务（世代更替）
        let _s2 = service
            .clone()
            .start_blocking(TaskKey::Rename, Some("rename_2".into()), |_| {});
        assert!(!board.is_current(ctx1.task_key(), ctx1.generation_value()));

        // 普通 commit 因世代过期被丢弃，但 commit_unconditional 仍把已落盘的 UndoOp 安全入账
        ctx1.commit(|state| {
            state.set_status_message("过期状态不应写入");
            Applied::domain(RevisionDomain::View)
        });
        ctx1.commit_unconditional(|state| {
            state.op_journal.record(vec![photo_engine::undo::UndoOp::Rename {
                from: PathBuf::from("/tmp/old.jpg"),
                to: PathBuf::from("/tmp/new.jpg"),
            }]);
            Applied::none()
        });

        let drained = service.drain_commits();
        assert_eq!(drained, 1);
        assert!(
            store.read(|s| s.op_journal.has_pending()),
            "已落盘文件变更的 UndoOp 不得随任务取消或世代更替丢失"
        );
        assert_ne!(
            store.read(|s| s.status_message.as_ref().map(|(t, _)| t.clone())),
            Some("过期状态不应写入".to_owned())
        );
    }

    fn write_minimal_exif_jpeg(path: &std::path::Path, exif_date: &str) {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&0x002Au16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        // IFD0: 1 entry (ExifIFDPointer 0x8769 -> 26)
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x8769u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&26u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        // ExifIFD at 26: DateTimeOriginal (0x9003) -> offset 44
        let mut date_bytes = exif_date.as_bytes().to_vec();
        date_bytes.push(0);
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x9003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(date_bytes.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&44u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(&date_bytes);

        let img = image::RgbImage::from_pixel(12, 12, image::Rgb([30, 140, 210]));
        let mut raw_jpg = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut raw_jpg);
        img.write_to(&mut cursor, image::ImageFormat::Jpeg).unwrap();

        let mut out = Vec::with_capacity(raw_jpg.len() + tiff.len() + 12);
        out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        let seg_len = (2 + 6 + tiff.len()) as u16;
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&raw_jpg[2..]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn test_scan_import_source_no_500_truncation_raw_jpg_xmp_grouping_ledger_l1_and_zero_card_write() {
        let base = std::env::temp_dir().join(format!(
            "pitta-scan-import-520-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg_dir = base.join("cfg");
        let card_dir = base.join("card").join("DCIM").join("100BIRDS");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&card_dir).unwrap();

        let prev_override = with_store(|store| {
            store.apply(|s| {
                let prev = s.config_path_override.clone();
                s.set_config_path_override(Some(cfg_dir.join("config.toml")));
                (prev, Applied::none())
            })
        });

        // 构造 518 张独立 JPEG + 1 组 RAW+JPG+XMP + 1 个视频 = 520 个画面组（522 个文件）
        write_minimal_exif_jpeg(&card_dir.join("img_0001.jpg"), "2026:05:10 06:30:00");
        for i in 2..=518 {
            write_minimal_exif_jpeg(
                &card_dir.join(format!("img_{i:04}.jpg")),
                "2026:06:18 08:00:00",
            );
        }
        let burst_jpg = card_dir.join("burst_01.jpg");
        let burst_raw = card_dir.join("burst_01.nef");
        let burst_xmp = card_dir.join("burst_01.xmp");
        write_minimal_exif_jpeg(&burst_jpg, "2026:06:20 07:15:00");
        std::fs::write(&burst_raw, b"FAKE_NEF_RAW_PAYLOAD").unwrap();
        std::fs::write(&burst_xmp, b"<x:xmpmeta/>").unwrap();
        let clip_mp4 = card_dir.join("clip_01.mp4");
        std::fs::write(&clip_mp4, b"FAKE_MP4_STREAM").unwrap();

        // 预写入 L1 账本记录（标记 burst_01.jpg 已导入）
        let card_root = base.join("card");
        let card_canon = std::fs::canonicalize(&card_root).unwrap();
        let vol_id = photo_engine::removable::drive_of_path(&card_canon)
            .and_then(|d| d.volume_id)
            .or_else(|| photo_engine::removable::volume_id_of_path(&card_canon))
            .unwrap_or_else(|| format!("path:{}", card_canon.to_string_lossy()));
        let jpg_meta = std::fs::metadata(&burst_jpg).unwrap();
        let jpg_mtime = jpg_meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let ledger =
            photo_engine::import_ledger::ImportLedger::open(&cfg_dir.join("import_ledger.db"))
                .unwrap();
        ledger
            .record_batch(&[photo_engine::import_ledger::LedgerEntry {
                volume_id: vol_id,
                src_rel_path: "DCIM/100BIRDS/burst_01.jpg".to_owned(),
                file_size: jpg_meta.len(),
                mtime_secs: jpg_mtime,
                fast_hash: None,
                dest_path: "/archive/burst_01.jpg".to_owned(),
            }])
            .unwrap();

        // 调用 import_thumbs 为 burst_01.jpg 生成零写卡缩略图，同时验证视频安全返回 null
        let thumbs_res = import_thumbs_sync(
            serde_json::json!({
                "paths": [
                    burst_jpg.to_string_lossy(),
                    clip_mp4.to_string_lossy()
                ]
            })
            .to_string(),
        );
        assert_eq!(thumbs_res["ok"].as_bool(), Some(true), "{thumbs_res}");
        let burst_key = burst_jpg.to_string_lossy().to_string();
        let clip_key = clip_mp4.to_string_lossy().to_string();
        let thumb_uri = thumbs_res["thumbs"][&burst_key]
            .as_str()
            .expect("JPEG 缩略图应生成在 import-thumbs 中");
        assert!(std::path::Path::new(thumb_uri).is_file());
        assert!(thumb_uri.contains("import-thumbs"));
        assert!(thumbs_res["thumbs"][&clip_key].is_null(), "视频应安全跳过返回 null");
        assert!(!card_root.join(".pt").exists(), "import_thumbs 严禁在源目录创建 .pt/");
        assert!(!card_dir.join(".pt").exists(), "import_thumbs 严禁在子目录创建 .pt/");

        // 扫描整个 card_root（递归），验证无 500 截断、RAW+JPG+XMP 折叠、L1 判重、缓存缩略图回填与日期倒序分桶
        let scan_res = scan_import_source_sync(card_root.to_string_lossy().to_string(), true);
        assert_eq!(scan_res["ok"].as_bool(), Some(true), "{scan_res}");
        assert_eq!(scan_res["total"].as_u64(), Some(520), "必须完整返回 520 组而非截断到 500");
        assert_eq!(scan_res["totalFiles"].as_u64(), Some(522));
        assert!(scan_res["dcimPath"].as_str().is_some_and(|p| p.ends_with("DCIM")));
        assert!(!card_root.join(".pt").exists(), "scan_import_source 严禁在源目录创建 .pt/");
        assert!(!card_dir.join(".pt").exists(), "scan_import_source 严禁在子目录创建 .pt/");

        let items = scan_res["items"].as_array().unwrap();
        assert_eq!(items.len(), 520);
        let burst_item = items
            .iter()
            .find(|it| it["name"].as_str() == Some("burst_01.jpg"))
            .expect("应包含 burst_01.jpg 主图组");
        assert!(
            burst_item["pairedRawPath"]
                .as_str()
                .is_some_and(|p| p.ends_with("burst_01.nef"))
        );
        assert_eq!(burst_item["hasXmp"].as_bool(), Some(true));
        assert_eq!(burst_item["isDuplicate"].as_bool(), Some(true));
        assert_eq!(burst_item["duplicateReason"].as_str(), Some("ledger_l1"));
        assert_eq!(burst_item["dateBucket"].as_str(), Some("2026-06-20"));
        assert_eq!(burst_item["thumb"].as_str(), Some(thumb_uri));

        let buckets = scan_res["dateBuckets"].as_array().unwrap();
        assert!(buckets.len() >= 3);
        let b0 = buckets[0]["date"].as_str().unwrap();
        let b1 = buckets[1]["date"].as_str().unwrap();
        assert!(b0 > b1, "dateBuckets 必须按拍摄日期倒序排列: {b0} vs {b1}");
        let top_bucket = buckets
            .iter()
            .find(|b| b["date"].as_str() == Some("2026-06-20"))
            .unwrap();
        assert_eq!(top_bucket["count"].as_u64(), Some(1));
        assert_eq!(top_bucket["newCount"].as_u64(), Some(0), "已导入组不应计入 newCount");

        with_store(|store| {
            store.apply(|s| {
                s.set_config_path_override(prev_override);
                ((), Applied::none())
            });
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_plan_import_and_import_folder_persists_config_and_auto_opens_destination() {
        let base = std::env::temp_dir().join(format!(
            "pitta-plan-and-autoopen-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg_dir = base.join("cfg");
        let src_dir = base.join("src_card");
        let dst_dir = base.join("library_2026");
        let other_dir = base.join("other_open");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();

        write_minimal_exif_jpeg(&src_dir.join("heron.jpg"), "2026:04:15 09:20:00");
        std::fs::write(src_dir.join("heron.nef"), b"FAKE_HERON_RAW").unwrap();
        std::fs::write(src_dir.join("heron.xmp"), b"<x:xmpmeta/>").unwrap();

        let cfg_file = cfg_dir.join("config.toml");
        let prev_override = with_store(|store| {
            store.apply(|s| {
                let prev = s.config_path_override.clone();
                s.set_config_path_override(Some(cfg_file.clone()));
                s.current_dir = Some(other_dir.clone());
                (prev, Applied::none())
            })
        });

        // 1. 导入前只读预检：不建目标目录、不写源卡 .pt/
        let plan_res = plan_import_sync(
            serde_json::json!({
                "source": src_dir.to_string_lossy(),
                "dest": dst_dir.to_string_lossy(),
                "mode": "copy",
                "subdirRule": "by_date_y_ymd",
                "template": "{date}_{name}_{seq:3}",
                "skipDuplicates": true,
                "pairRawAndXmp": true,
                "recursive": true
            })
            .to_string(),
        );
        assert_eq!(plan_res["ok"].as_bool(), Some(true), "{plan_res}");
        assert_eq!(plan_res["toTransferGroups"].as_u64(), Some(1));
        assert_eq!(plan_res["toTransferFiles"].as_u64(), Some(3));
        assert_eq!(plan_res["duplicateCount"].as_u64(), Some(0));
        assert_eq!(plan_res["insufficientSpace"].as_bool(), Some(false));
        assert!(
            plan_res["sampleDestination"]
                .as_str()
                .is_some_and(|s| s.contains("2026") && s.contains("2026-04-15"))
        );
        assert!(!dst_dir.exists(), "plan_import 不得提前创建目标目录");
        assert!(!src_dir.join(".pt").exists(), "plan_import 不得在源目录创建 .pt/");

        // 2. 启动 ImportFolder（autoOpenDestination = true）：立即记录最近目标目录并落盘配置，完成后自动打开并扫描目标目录
        let imp_res = TaskApi::import_folder(
            serde_json::json!({
                "kind": "ImportFolder",
                "source": src_dir.to_string_lossy(),
                "dest": dst_dir.to_string_lossy(),
                "mode": "copy",
                "subdirRule": "by_date_y_ymd",
                "template": "{name}_{seq:2}",
                "skipDuplicates": true,
                "pairRawAndXmp": true,
                "recursive": true,
                "autoOpenDestination": true,
                "autoRecognize": false
            })
            .to_string(),
        );
        assert_eq!(imp_res["ok"].as_bool(), Some(true), "{imp_res}");

        let loaded_cfg = photo_config::load_config(&cfg_file).unwrap();
        assert_eq!(
            loaded_cfg.import.last_destination.as_deref(),
            Some(dst_dir.to_string_lossy().as_ref())
        );
        assert_eq!(loaded_cfg.import.recent_destinations.len(), 1);
        assert_eq!(
            loaded_cfg.import.subdir_rule,
            photo_config::ImportSubdirRule::ByDateY_Ymd
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let (import_running, scan_running) = with_service(|svc| {
                (
                    svc.board().is_running(&TaskKey::ImportRun),
                    svc.board().is_running(&TaskKey::Scan),
                )
            });
            let opened_target = with_store(|store| {
                store.read(|s| {
                    s.current_dir
                        .as_deref()
                        .is_some_and(|cur| is_same_dir_path(cur, &dst_dir))
                        && !s.items.is_empty()
                })
            });
            if !import_running && !scan_running && opened_target {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        TaskApi::drain_commits();

        let target_sub = dst_dir.join("2026").join("2026-04-15");
        assert!(target_sub.join("heron_01.jpg").is_file());
        assert!(target_sub.join("heron_01.nef").is_file());
        assert!(target_sub.join("heron_01.xmp").is_file());
        assert!(!src_dir.join(".pt").exists(), "导入全程严禁在源目录创建 .pt/");
        assert!(
            with_store(|store| {
                store.read(|s| {
                    s.current_dir
                        .as_deref()
                        .is_some_and(|cur| is_same_dir_path(cur, &dst_dir))
                        && !s.items.is_empty()
                })
            }),
            "导入完成后应自动切换并扫描目标目录"
        );

        // 3. 再次预检同一批源目录：跨会话账本命中去重
        let plan_again = plan_import_sync(
            serde_json::json!({
                "source": src_dir.to_string_lossy(),
                "dest": dst_dir.to_string_lossy(),
                "mode": "copy",
                "subdirRule": "by_date_y_ymd",
                "template": "{name}_{seq:2}",
                "skipDuplicates": true,
                "pairRawAndXmp": true,
                "recursive": true
            })
            .to_string(),
        );
        assert_eq!(plan_again["ok"].as_bool(), Some(true), "{plan_again}");
        assert_eq!(plan_again["toTransferFiles"].as_u64(), Some(0));
        assert!(plan_again["duplicateCount"].as_u64().unwrap_or(0) >= 2);

        let _ = TaskApi::close_directory();
        with_store(|store| {
            store.apply(|s| {
                s.set_config_path_override(prev_override);
                ((), Applied::none())
            });
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_ingest_in_place_multi_dirs_favorites_and_global_db_sync() {
        let base = std::env::temp_dir().join(format!(
            "pitta-ingest-inplace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg_dir = base.join("cfg");
        let disk_a = base.join("archive_a");
        let disk_b = base.join("archive_b");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&disk_a).unwrap();
        std::fs::create_dir_all(&disk_b).unwrap();

        write_minimal_exif_jpeg(&disk_a.join("egret.jpg"), "2025:10:02 07:00:00");
        write_minimal_exif_jpeg(&disk_b.join("crane.jpg"), "2025:11:18 16:10:00");

        // 两个存量硬盘目录各自已有历史识别记录
        let seed_recognition = |dir: &std::path::Path, rel: &str, cn: &str, latin: &str| {
            let db = photo_engine::folder_db::FolderDb::open_in_dir(dir).unwrap();
            let taxon = photo_domain::TaxonMatch::custom(cn, Some(latin)).unwrap();
            let rec = photo_domain::Recognition {
                status: photo_domain::RecognitionStatus::Confirmed,
                taxon: Some(taxon.clone()),
                confidence: Some(95.0),
                subjects: vec![photo_domain::SubjectRecognition {
                    index: 0,
                    bbox: photo_domain::BBox::new(0.1, 0.1, 0.8, 0.8),
                    taxon: Some(taxon),
                    class_index: Some(1),
                    confidence: Some(95.0),
                    candidates: Vec::new(),
                    failure: photo_domain::RecognitionFailureStage::None,
                    source: photo_domain::SubjectSource::Auto,
                    verified: true,
                    backend: None,
                }],
                recognized_at: "2026-12-25T00:00:00Z".to_owned(),
                ..Default::default()
            };
            db.upsert_recognition(rel, &rec).unwrap();
        };
        seed_recognition(&disk_a, "egret.jpg", "白鹭", "Egretta garzetta");
        seed_recognition(&disk_b, "crane.jpg", "丹顶鹤", "Grus japonensis");

        let gdb = photo_engine::global_db::GlobalDb::open(&cfg_dir).unwrap();
        let cfg_file = cfg_dir.join("config.toml");
        let (prev_override, prev_gdb, prev_favs) = with_store(|store| {
            store.apply(|s| {
                let prev_ov = s.config_path_override.clone();
                let prev_g = s.global_db.clone();
                let prev_f = s.favorite_dirs.clone();
                s.set_config_path_override(Some(cfg_file.clone()));
                s.global_db = Some(gdb.clone());
                s.favorite_dirs.clear();
                ((prev_ov, prev_g, prev_f), Applied::none())
            })
        });

        let res = crate::state::StateApi::dispatch(
            serde_json::json!({
                "kind": "IngestInPlace",
                "dirs": [disk_a.to_string_lossy(), disk_b.to_string_lossy()],
                "recursive": true,
                "addToFavorites": true,
                "autoRecognize": false
            })
            .to_string(),
        );
        assert_eq!(res["ok"].as_bool(), Some(true), "{res}");
        assert_eq!(res["count"].as_u64(), Some(2));

        // 两个目录均加入收藏并落盘
        let dirs_snap = crate::state::StateApi::directories();
        let favs = dirs_snap["favorites"].as_array().unwrap();
        assert!(
            favs.iter()
                .any(|f| f["path"].as_str() == Some(disk_a.to_string_lossy().as_ref()))
        );
        assert!(
            favs.iter()
                .any(|f| f["path"].as_str() == Some(disk_b.to_string_lossy().as_ref()))
        );
        let saved_cfg = photo_config::load_config(&cfg_file).unwrap();
        assert_eq!(saved_cfg.favorite_dirs.len(), 2);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let (import_running, scan_running) = with_service(|svc| {
                (
                    svc.board().is_running(&TaskKey::ImportRun),
                    svc.board().is_running(&TaskKey::Scan),
                )
            });
            let opened_a = with_store(|store| {
                store.read(|s| {
                    s.current_dir
                        .as_deref()
                        .is_some_and(|cur| is_same_dir_path(cur, &disk_a))
                        && s.items.len() == 1
                })
            });
            if !import_running && !scan_running && opened_a {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        TaskApi::drain_commits();

        // 验证多目录识别记录均已零拷贝同步汇总进 global.db
        let stats = gdb.species_stats().unwrap();
        assert!(stats.iter().any(|st| st.species_name == "白鹭" && st.photo_count == 1));
        assert!(stats.iter().any(|st| st.species_name == "丹顶鹤" && st.photo_count == 1));
        assert_eq!(gdb.distinct_folder_count().unwrap(), 2);

        let _ = TaskApi::close_directory();
        with_store(|store| {
            store.apply(|s| {
                s.set_config_path_override(prev_override);
                s.global_db = prev_gdb;
                s.favorite_dirs = prev_favs;
                ((), Applied::none())
            });
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rescan_preserves_selected_indices_by_primary_path() {
        use image::{ImageBuffer, Rgb};

        let _snap_guard = crate::host_library::test_snapshot_lock();

        let base = std::env::temp_dir().join(format!(
            "pitta-rescan-keep-sel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&base).unwrap();
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_pixel(4, 4, Rgb([40, 90, 140]));
        let p1 = base.join("01_first.jpg");
        let p2 = base.join("02_second.jpg");
        img.save(&p1).unwrap();
        img.save(&p2).unwrap();

        let open_res = TaskApi::open_directory(
            serde_json::json!({ "path": base.to_string_lossy(), "recursive": false }).to_string(),
        );
        assert_eq!(open_res["ok"].as_bool(), Some(true), "{open_res}");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            TaskApi::drain_commits();
            let ready = with_store(|store| store.read(|s| s.items.len() == 2));
            let running = with_service(|svc| svc.board().is_running(&TaskKey::Scan));
            if ready && !running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        TaskApi::drain_commits();

        // 选中第 2 张（02_second.jpg），并在目录里新增 00_added.jpg 使其下标在重扫后右移
        with_store(|store| {
            store.apply_command(pitta_state::Command::SelectSingle(1));
        });
        let p0 = base.join("00_added.jpg");
        img.save(&p0).unwrap();

        let rescan_res = TaskApi::rescan();
        assert_eq!(rescan_res["ok"].as_bool(), Some(true), "{rescan_res}");
        // 重扫启动瞬间也不应把选中态清零
        let immediate_sel = with_store(|store| store.read(|s| s.selected_indices.len()));
        assert_eq!(immediate_sel, 1, "rescan should keep selection while scanning");

        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline2 {
            TaskApi::drain_commits();
            let ready = with_store(|store| store.read(|s| s.items.len() == 3));
            let running = with_service(|svc| svc.board().is_running(&TaskKey::Scan));
            if ready && !running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        TaskApi::drain_commits();

        let selected_paths: Vec<String> = with_store(|store| {
            store.read(|s| {
                s.selected_indices
                    .iter()
                    .filter_map(|&idx| s.items.get(idx).map(|m| m.primary_path.clone()))
                    .collect()
            })
        });
        assert_eq!(selected_paths.len(), 1);
        assert!(
            selected_paths[0].ends_with("02_second.jpg"),
            "expected 02_second.jpg to stay selected after rescan, got {selected_paths:?}"
        );

        let _ = TaskApi::close_directory();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_open_directory_record_recent_false_preserves_recent_order() {
        let base = std::env::temp_dir().join(format!(
            "pitta-open-recent-opt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let dir_a = base.join("AlbumA");
        let dir_b = base.join("AlbumB");
        let dir_sub = dir_b.join("2026-12-12");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_sub).unwrap();

        let _ = TaskApi::close_directory();
        with_store(|store| {
            store.apply(|s| {
                s.recent_dirs.clear();
                ((), Applied::none())
            });
        });

        let r1 = TaskApi::open_directory(
            serde_json::json!({ "path": dir_a.to_string_lossy(), "recursive": false }).to_string(),
        );
        assert_eq!(r1["ok"].as_bool(), Some(true));
        let r2 = TaskApi::open_directory(
            serde_json::json!({ "path": dir_b.to_string_lossy(), "recursive": false }).to_string(),
        );
        assert_eq!(r2["ok"].as_bool(), Some(true));
        assert_eq!(
            with_store(|s| s.read(|st| st.recent_dirs.clone())),
            vec![dir_b.clone(), dir_a.clone()]
        );

        let r_child = TaskApi::open_directory(
            serde_json::json!({
                "path": dir_sub.to_string_lossy(),
                "recursive": false,
                "recordRecent": false
            })
            .to_string(),
        );
        assert_eq!(r_child["ok"].as_bool(), Some(true));
        assert_eq!(
            with_store(|s| s.read(|st| st.current_dir.clone())),
            Some(dir_sub.clone())
        );
        assert_eq!(
            with_store(|s| s.read(|st| st.recent_dirs.clone())),
            vec![dir_b.clone(), dir_a.clone()]
        );

        let r_existing = TaskApi::open_directory(
            serde_json::json!({
                "path": dir_a.to_string_lossy(),
                "recursive": false,
                "recordRecent": false
            })
            .to_string(),
        );
        assert_eq!(r_existing["ok"].as_bool(), Some(true));
        assert_eq!(
            with_store(|s| s.read(|st| st.current_dir.clone())),
            Some(dir_a.clone())
        );
        assert_eq!(
            with_store(|s| s.read(|st| st.recent_dirs.clone())),
            vec![dir_b.clone(), dir_a.clone()]
        );

        let _ = TaskApi::close_directory();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_recognize_region_parses_explicit_classifier_model_and_echoes_effective_model() {
        assert_eq!(
            parse_request_classifier_model(
                &serde_json::json!({ "classifierModel": " org.example.insect-net " })
            ),
            Some("org.example.insect-net".to_owned())
        );
        assert_eq!(
            parse_request_classifier_model(
                &serde_json::json!({ "classifierPluginId": "pitta.classifier.birdtrace" })
            ),
            Some("pitta.classifier.birdtrace".to_owned())
        );
        assert_eq!(
            parse_request_classifier_model(&serde_json::json!({ "classifierMode": "all_species" })),
            Some("pitta.classifier.bioclip25".to_owned())
        );
        assert_eq!(
            parse_request_classifier_model(&serde_json::json!({ "classifierModel": "auto" })),
            Some("auto".to_owned())
        );
    }
}
