//! TaskService：任务启动、进度、完成、取消与 shutdown 的统一编排。
//!
//! 依赖注入：[`TaskBoard`] + [`dyn TaskRunner`] + 共用 `Arc<StateStore>`。
//! 任务只通过 `Arc<TaskHandle>` 回写进度与业务状态（`TaskHandle: Send + Sync`，
//! 不直接捕获 `StateStore` 的 `Arc`，避免与 `State` 的 `Cell/RefCell` 绑定到任务线程）。

use std::sync::Arc;
use std::time::Duration;

use pitta_state::{Applied, State, StateStore};

use crate::board::{Breakdown, HISTORY_LIMIT, TaskBoard, TaskRecord, TaskSnapshot};
use crate::cancel::CancelToken;
use crate::generation::Generation;
use crate::key::{DedupeKey, TaskKey, TaskState};
use crate::progress::{AsyncJob, BlockingJob, TaskFuture, TaskOutcome, TaskProgress};
use crate::progress_queue::{CoalescedProgress, ProgressCoalescer};
use crate::runner::TaskRunner;
use crate::task_context::TaskContext;

/// 跨线程写回通道：任务线程只通过它提交写回请求。
///
/// `State` 含 `Cell/RefCell`，`Arc<StateStore>` 不是 `Sync`；pitta-tasks 不把 store
/// 交给任务线程。任务线程产生 `AppliedFn`（`Send` 闭包），由拥有 `StateStore` 的一侧
/// （当前由 [`TaskService::drain_commits`] 在调用线程 / `TaskRunner::on_engine` 上）执行。
/// 这样当前可直接运行，后续换成引擎线程执行也只需替换 drain 的调用点。
pub struct CommitRequest {
    key: TaskKey,
    generation: Generation,
    unconditional: bool,
    f: AppliedFn,
}

impl CommitRequest {
    /// 发起写回的任务键。
    pub fn key(&self) -> &TaskKey {
        &self.key
    }

    /// 发起写回的世代号。
    pub fn generation(&self) -> Generation {
        self.generation
    }
}

impl std::fmt::Debug for CommitRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommitRequest")
            .field("key", &self.key)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// 可跨线程传递的写回闭包。
pub type AppliedFn = Box<dyn FnOnce(&mut State) -> Applied + Send>;

struct ServiceShared {
    board: Arc<TaskBoard>,
    coalescer: Arc<parking_lot::Mutex<ProgressCoalescer>>,
    commits: parking_lot::Mutex<Vec<CommitRequest>>,
}

/// 任务服务：任务板 + 执行器 + 状态写回。
pub struct TaskService {
    board: Arc<TaskBoard>,
    runner: Arc<dyn TaskRunner>,
    store: Arc<StateStore>,
    shared: Arc<ServiceShared>,
    shutdown: std::sync::atomic::AtomicBool,
}

impl TaskService {
    /// 新建服务；合并窗口跟随任务板默认 16ms。
    pub fn new(
        board: Arc<TaskBoard>,
        runner: Arc<dyn TaskRunner>,
        store: Arc<StateStore>,
    ) -> Arc<Self> {
        let coalescer = Arc::new(parking_lot::Mutex::new(ProgressCoalescer::with_window(
            Duration::from_millis(board.coalesce_window_ms()),
        )));
        Arc::new(Self {
            board: board.clone(),
            runner,
            store,
            shared: Arc::new(ServiceShared {
                board,
                coalescer,
                commits: parking_lot::Mutex::new(Vec::new()),
            }),
            shutdown: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// 任务板。
    pub fn board(&self) -> &Arc<TaskBoard> {
        &self.board
    }

    /// 执行器。
    pub fn runner(&self) -> &Arc<dyn TaskRunner> {
        &self.runner
    }

    /// 状态存储（`commit_from_task` 与业务写回的唯一入口）。
    pub fn store(&self) -> &Arc<StateStore> {
        &self.store
    }

    /// 执行队列中的全部写回请求（在持锁线程或引擎线程调用）。
    ///
    /// - `unconditional == true`（如已落盘文件变更产出的 `UndoOp` 撤销入账）：不随任务取消或换代丢弃，直接应用到 `store`。
    /// - 普通请求：先按任务板校验世代；过期直接丢弃（不触碰 store）。
    pub fn drain_commits(&self) -> usize {
        let requests = std::mem::take(&mut *self.shared.commits.lock());
        let mut n = 0;
        for req in requests {
            if req.unconditional {
                let f = req.f;
                self.store.apply(move |state| {
                    let applied = f(state);
                    ((), applied)
                });
                n += 1;
                continue;
            }
            if !self.board.is_current(&req.key, req.generation) {
                continue;
            }
            if self
                .store
                .commit_from_task(&req.key.to_state_key(), req.generation.get(), req.f)
            {
                n += 1;
            }
        }
        n
    }

    /// 写回请求数量。
    pub fn pending_commits(&self) -> usize {
        self.shared.commits.lock().len()
    }

    /// 是否已 shutdown。
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 调整进度合并窗口（同步到任务板、合并器）。
    pub fn set_coalesce_window(&self, ms: u64) {
        self.board.set_coalesce_window(ms);
        self.shared
            .coalescer
            .lock()
            .set_window(Duration::from_millis(ms));
    }

    /// 当前合并窗口（毫秒）。
    pub fn coalesce_window_ms(&self) -> u64 {
        self.board.coalesce_window_ms()
    }

    /// 启动阻塞任务：同键同去重键的活动任务存在时不重复启动，
    /// 否则旧代取消并替换。
    pub fn start_blocking(
        self: &Arc<Self>,
        key: TaskKey,
        dedupe: Option<DedupeKey>,
        job: impl FnOnce(Arc<TaskHandle>) + Send + 'static,
    ) -> StartResult {
        let Some(record) = self.board.begin(key.clone(), dedupe.clone()) else {
            return StartResult::Deduped;
        };
        // 启动前同步世代：任务线程的 commit_from_task 依赖 store 的当前世代。
        self.sync_generation(&record.key);
        let handle = Arc::new(TaskHandle::new(
            &record,
            self.shared.clone(),
            self.shared.sink(),
        ));
        let runner = self.runner.clone();
        let blocking = BlockingJob::new(move || job(handle)).with_key(record.key.clone(), dedupe);
        runner.run_blocking(record.key.clone(), record.generation, blocking);
        StartResult::Started(record)
    }

    /// 启动异步任务。
    pub fn start_async(
        self: &Arc<Self>,
        key: TaskKey,
        dedupe: Option<DedupeKey>,
        job: impl FnOnce(Arc<TaskHandle>) -> TaskFuture<()> + Send + 'static,
    ) -> StartResult {
        let Some(record) = self.board.begin(key.clone(), dedupe.clone()) else {
            return StartResult::Deduped;
        };
        // 启动前同步世代：任务线程的 commit_from_task 依赖 store 的当前世代。
        self.sync_generation(&record.key);
        let handle = Arc::new(TaskHandle::new(
            &record,
            self.shared.clone(),
            self.shared.sink(),
        ));
        let runner = self.runner.clone();
        let async_job = AsyncJob::new(move || job(handle)).with_key(record.key.clone(), dedupe);
        runner.run_async(record.key.clone(), record.generation, async_job);
        StartResult::Started(record)
    }

    /// 设置一次性定时器（带去重键与世代校验）。
    pub fn set_timeout(
        &self,
        key: TaskKey,
        generation: Generation,
        delay: Duration,
        dedupe: Option<DedupeKey>,
    ) {
        self.runner.set_timeout(key, generation, delay, dedupe);
    }

    /// 设置周期回调。
    pub fn set_interval(&self, key: TaskKey, generation: Generation, period: Duration) {
        self.runner.set_interval(key, generation, period);
    }

    /// 引擎线程写回。
    pub fn on_engine(&self, f: Box<dyn FnOnce() + Send + 'static>) {
        self.runner.on_engine(f);
    }

    /// 回写进度（来自任务线程或插件进度监听）；按 16ms 窗口合并。
    pub fn progress(&self, update: TaskProgress) -> bool {
        let accepted = self.board.progress(update.clone());
        if accepted {
            let progress = self
                .board
                .snapshot(&update.key)
                .map(TaskSnapshot::into_progress)
                .unwrap_or_default();
            self.shared
                .coalescer
                .lock()
                .push(update.key, update.generation, progress, update.at);
        }
        accepted
    }

    /// 取走到期的合并进度（未到期的留在合并器）。
    pub fn drain_due_progress(&self, now: std::time::Instant) -> Vec<CoalescedProgress> {
        self.shared.coalescer.lock().drain_due(now)
    }

    /// 立即取走全部合并进度（shutdown 前 flush 用）。
    pub fn flush_progress(&self) -> Vec<CoalescedProgress> {
        self.shared.coalescer.lock().flush()
    }

    /// 取走任务板的待推送增量。
    pub fn drain_board_pending(&self) -> Vec<Breakdown> {
        self.board.drain_pending()
    }

    /// 把任务板当前世代同步给 store 的最小世代表（每个任务键只需在启动时同步一次）。
    ///
    /// store 侧 `commit_from_task` 只在两处世代一致时接受写回；任务经 `start_blocking` /
    /// `start_async` 启动后调用本方法，让任务线程入队的 commit 能在 drain 时落地。
    pub fn sync_generation(&self, key: &TaskKey) -> Option<Generation> {
        let generation = self.board.record(key)?.generation;
        let state_key = key.to_state_key();
        let mut now = self.store.current_generation(&state_key).unwrap_or(0);
        while now < generation.get() {
            now = self.store.begin_task(&state_key);
        }
        Some(generation)
    }

    /// 在任务线程或引擎线程上收尾：先 drain commit，再把终态写回任务板。
    pub fn finish_task(&self, key: &TaskKey, generation: Generation, state: TaskState) -> bool {
        let _ = self.drain_commits();
        self.board.finish(key, generation, state, true)
    }

    /// 结束当前世代的任务：更新终态并可选清理记录。
    pub fn finish(
        &self,
        key: &TaskKey,
        generation: Generation,
        state: TaskState,
        clear: bool,
    ) -> bool {
        self.board.finish(key, generation, state, clear)
    }

    /// 取消某键当前代。
    pub fn cancel(&self, key: &TaskKey) -> bool {
        self.board.cancel(key)
    }

    /// 任务快照列表：活动任务在前（按 [`TaskKey`] 升序），已结束历史在后（最新在前），
    /// 总数截断至 [`HISTORY_LIMIT`]（100）。
    pub fn history_snapshots(&self) -> Vec<TaskSnapshot> {
        let mut out = self.board.active_snapshots();
        out.extend(self.board.history_snapshots());
        out.truncate(HISTORY_LIMIT);
        out
    }

    /// 取消全部活动任务、清空任务板并停止接收任务（对应 StateSession::shutdown）。
    pub fn shutdown(&self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = self.flush_progress();
        self.board.shutdown();
    }
}

/// 任务侧进度写回通道（不持有 `StateStore`，保证 `Sync`）。
pub(crate) struct ProgressSink {
    board: Arc<TaskBoard>,
    coalescer: Arc<parking_lot::Mutex<ProgressCoalescer>>,
}

impl ProgressSink {
    fn progress(&self, update: TaskProgress) -> bool {
        let accepted = self.board.progress(update.clone());
        if accepted {
            let progress = self
                .board
                .snapshot(&update.key)
                .map(TaskSnapshot::into_progress)
                .unwrap_or_default();
            self.coalescer
                .lock()
                .push(update.key, update.generation, progress, update.at);
        }
        accepted
    }
}

impl ServiceShared {
    fn sink(self: &Arc<Self>) -> Arc<ProgressSink> {
        Arc::new(ProgressSink {
            board: self.board.clone(),
            coalescer: self.coalescer.clone(),
        })
    }
}

/// 启动结果。
#[derive(Debug, Clone)]
pub enum StartResult {
    /// 已启动（返回新任务记录）。
    Started(TaskRecord),
    /// 同键同去重键已在运行，不重复启动。
    Deduped,
}

impl StartResult {
    /// 是否已启动。
    pub fn is_started(&self) -> bool {
        matches!(self, StartResult::Started(_))
    }

    /// 已启动时的记录。
    pub fn record(&self) -> Option<&TaskRecord> {
        match self {
            StartResult::Started(r) => Some(r),
            StartResult::Deduped => None,
        }
    }
}

/// 任务上下文句柄：实现 [`TaskContext`]，任务代码通过它回写进度与结果。
pub struct TaskHandle {
    key: TaskKey,
    generation: Generation,
    cancel: CancelToken,
    board: Arc<TaskBoard>,
    shared: Arc<ServiceShared>,
    sink: Arc<ProgressSink>,
}

impl std::fmt::Debug for TaskHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskHandle")
            .field("key", &self.key)
            .field("generation", &self.generation)
            .field("cancelled", &self.cancel.is_cancelled())
            .finish()
    }
}

impl TaskHandle {
    fn new(record: &TaskRecord, shared: Arc<ServiceShared>, sink: Arc<ProgressSink>) -> Self {
        Self {
            key: record.key.clone(),
            generation: record.generation,
            cancel: record.cancel.clone(),
            board: shared.board.clone(),
            shared,
            sink,
        }
    }

    /// 任务键。
    pub fn task_key(&self) -> &TaskKey {
        &self.key
    }

    /// 世代号。
    pub fn generation_value(&self) -> Generation {
        self.generation
    }

    /// 取消令牌。
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// 业务写回：调用 pitta-state `commit_from_task`；世代过期返回 false。
    /// 写回请求入队：实际写入由 [`TaskService::drain_commits`] 在持 store 的线程执行。
    pub fn commit(&self, f: impl FnOnce(&mut State) -> Applied + Send + 'static) {
        self.shared.commits.lock().push(CommitRequest {
            key: self.key.clone(),
            generation: self.generation,
            unconditional: false,
            f: Box::new(f),
        });
    }

    /// 无条件写回（不因任务已取消或世代更替而丢弃）：
    /// 专用于已经落盘生效的破坏性文件变更撤销日志（`UndoOp`）入账，确保磁盘副作用始终可经 `Ctrl+Z` 恢复。
    pub fn commit_unconditional(&self, f: impl FnOnce(&mut State) -> Applied + Send + 'static) {
        self.shared.commits.lock().push(CommitRequest {
            key: self.key.clone(),
            generation: self.generation,
            unconditional: true,
            f: Box::new(f),
        });
    }

    /// 读取当前任务快照。
    pub fn snapshot(&self) -> Option<TaskSnapshot> {
        self.board.snapshot(&self.key)
    }
}

impl TaskContext for TaskHandle {
    fn key(&self) -> &TaskKey {
        &self.key
    }

    fn generation(&self) -> Generation {
        self.generation
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn progress(&self, done: u64, total: Option<u64>, current: Option<&str>) {
        if self.cancel.is_cancelled() {
            return;
        }
        self.sink.progress(TaskProgress::new(
            self.key.clone(),
            self.generation,
            done,
            total,
            current.map(str::to_string),
        ));
    }

    fn finish<T: Send + 'static>(&self, outcome: TaskOutcome<T>) {
        self.board
            .finish(&self.key, self.generation, outcome.state(), true);
    }
}

impl TaskSnapshot {
    /// 快照转进度（合并器用）。
    pub(crate) fn into_progress(self) -> crate::progress::Progress {
        crate::progress::Progress {
            done: self.done.unwrap_or(0),
            total: self.total,
            current: self.current,
            started_at: self.started_at,
            eta: None,
        }
    }
}
