//! 进度、任务结果与任务负载类型。

use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use crate::generation::Generation;
use crate::key::{DedupeKey, TaskKey, TaskState};

/// 任务进度快照（纯数据，可跨线程复制）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    /// 已完成数量。
    pub done: u64,
    /// 总量（未知为 None）。
    pub total: Option<u64>,
    /// 当前处理的条目（例如文件名）。
    pub current: Option<String>,
    /// 开始时间。
    pub started_at: Option<Instant>,
    /// 预计剩余时间。
    pub eta: Option<std::time::Duration>,
}

impl Progress {
    /// 空进度。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录开始时间（若尚未设置）。
    pub fn with_started_at(mut self, started_at: Instant) -> Self {
        self.started_at = Some(started_at);
        self
    }

    /// 构建快照。
    pub fn snapshot(&self) -> Progress {
        self.clone()
    }
}

/// 任务线程回写进度时使用的进度载荷。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskProgress {
    /// 任务键。
    pub key: TaskKey,
    /// 世代号。
    pub generation: Generation,
    /// 已完成数量。
    pub done: u64,
    /// 总量（未知为 None）。
    pub total: Option<u64>,
    /// 当前条目。
    pub current: Option<String>,
    /// 时间戳（收到该进度时记录）。
    pub at: Instant,
}

impl TaskProgress {
    /// 用当前时间戳构造。
    pub fn new(
        key: TaskKey,
        generation: Generation,
        done: u64,
        total: Option<u64>,
        current: Option<String>,
    ) -> Self {
        Self {
            key,
            generation,
            done,
            total,
            current,
            at: Instant::now(),
        }
    }
}

/// 任务完成结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskOutcome<T> {
    /// 成功并携带结果。
    Succeeded(T),
    /// 失败。
    Failed(String),
    /// 被取消（通常不携带业务结果）。
    Cancelled,
}

impl<T> TaskOutcome<T> {
    /// 是否成功。
    pub fn is_success(&self) -> bool {
        matches!(self, TaskOutcome::Succeeded(_))
    }

    /// 是否失败。
    pub fn is_failed(&self) -> bool {
        matches!(self, TaskOutcome::Failed(_))
    }

    /// 是否取消。
    pub fn is_cancelled(&self) -> bool {
        matches!(self, TaskOutcome::Cancelled)
    }

    /// 转换为任务状态。
    pub fn state(&self) -> TaskState {
        match self {
            TaskOutcome::Succeeded(_) => TaskState::Succeeded,
            TaskOutcome::Failed(_) => TaskState::Failed,
            TaskOutcome::Cancelled => TaskState::Cancelled,
        }
    }
}

/// 阻塞 CPU/IO 任务：在线程池运行，必须 Send。
pub struct BlockingJob {
    key: TaskKey,
    dedupe: Option<DedupeKey>,
    run: Box<dyn FnOnce() + Send + 'static>,
}

impl BlockingJob {
    /// 构造阻塞任务。
    pub fn new(run: impl FnOnce() + Send + 'static) -> Self {
        Self {
            key: TaskKey::Scan,
            dedupe: None,
            run: Box::new(run),
        }
    }

    /// 绑定任务键与去重键。
    pub fn with_key(mut self, key: TaskKey, dedupe: Option<DedupeKey>) -> Self {
        self.key = key;
        self.dedupe = dedupe;
        self
    }

    /// 任务键。
    pub fn key(&self) -> &TaskKey {
        &self.key
    }

    /// 去重键。
    pub fn dedupe(&self) -> Option<&DedupeKey> {
        self.dedupe.as_ref()
    }

    /// 在阻塞线程执行。
    pub fn run(self) {
        (self.run)();
    }
}

impl std::fmt::Debug for BlockingJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockingJob")
            .field("key", &self.key)
            .field("dedupe", &self.dedupe)
            .finish_non_exhaustive()
    }
}

/// 异步任务返回的 future 类型。
pub type TaskFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// 异步 IO 任务（网络下载、插件 RPC、等待信号）：在线程池运行。
pub struct AsyncJob {
    key: TaskKey,
    dedupe: Option<DedupeKey>,
    run: Box<dyn FnOnce() -> TaskFuture<()> + Send + 'static>,
}

impl AsyncJob {
    /// 构造异步任务。
    pub fn new(run: impl FnOnce() -> TaskFuture<()> + Send + 'static) -> Self {
        Self {
            key: TaskKey::Scan,
            dedupe: None,
            run: Box::new(run),
        }
    }

    /// 绑定任务键与去重键。
    pub fn with_key(mut self, key: TaskKey, dedupe: Option<DedupeKey>) -> Self {
        self.key = key;
        self.dedupe = dedupe;
        self
    }

    /// 任务键。
    pub fn key(&self) -> &TaskKey {
        &self.key
    }

    /// 去重键。
    pub fn dedupe(&self) -> Option<&DedupeKey> {
        self.dedupe.as_ref()
    }

    /// 生成 future（由执行器调度）。
    pub fn into_future(self) -> TaskFuture<()> {
        (self.run)()
    }
}

impl std::fmt::Debug for AsyncJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncJob")
            .field("key", &self.key)
            .field("dedupe", &self.dedupe)
            .finish_non_exhaustive()
    }
}
