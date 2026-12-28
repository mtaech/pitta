//! TaskRunner trait（对接 nsh 的 blocking / background / timer）与 ManualRunner（测试用）。

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use parking_lot::Mutex;

use crate::generation::Generation;
use crate::key::{DedupeKey, TaskKey};
use crate::progress::{AsyncJob, BlockingJob};

/// 任务执行器抽象。
///
/// 唯一对接 nsh 的 `blocking` / `background` / `spawn` / `set_timeout` / `set_interval` 的点；
/// 由 pitta-app 注入实现（NshRunner）。pitta-tasks 不依赖 nsh。
pub trait TaskRunner: Send + Sync + 'static {
    /// 阻塞 CPU/IO 任务：在线程池运行。
    fn run_blocking(&self, key: TaskKey, generation: Generation, job: BlockingJob);
    /// 异步 IO 任务（网络下载、插件 RPC、等待信号）：在线程池运行。
    fn run_async(&self, key: TaskKey, generation: Generation, job: AsyncJob);
    /// 去抖：延迟 delay 后触发一次回调（同键同世代同 dedupe 的旧定时被丢弃）。
    fn set_timeout(
        &self,
        key: TaskKey,
        generation: Generation,
        delay: Duration,
        dedupe: Option<DedupeKey>,
    );
    /// 轮询：每 period 触发一次回调（同键同世代）。
    fn set_interval(&self, key: TaskKey, generation: Generation, period: Duration);
    /// 引擎线程上的写回：写 signal 或触发 UI。
    fn on_engine(&self, f: Box<dyn FnOnce() + Send + 'static>);
}

/// ManualRunner 记录的一次调用。
pub enum ManualCall {
    Blocking {
        key: TaskKey,
        generation: Generation,
        job: BlockingJob,
    },
    Async {
        key: TaskKey,
        generation: Generation,
        job: AsyncJob,
    },
    Timeout {
        key: TaskKey,
        generation: Generation,
        delay: Duration,
        dedupe: Option<DedupeKey>,
    },
    Interval {
        key: TaskKey,
        generation: Generation,
        period: Duration,
    },
    OnEngine {
        f: Box<dyn FnOnce() + Send + 'static>,
    },
}

impl std::fmt::Debug for ManualCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManualCall::Blocking {
                key, generation, ..
            } => f
                .debug_struct("Blocking")
                .field("key", key)
                .field("generation", generation)
                .finish_non_exhaustive(),
            ManualCall::Async {
                key, generation, ..
            } => f
                .debug_struct("Async")
                .field("key", key)
                .field("generation", generation)
                .finish_non_exhaustive(),
            ManualCall::Timeout {
                key,
                generation,
                delay,
                dedupe,
            } => f
                .debug_struct("Timeout")
                .field("key", key)
                .field("generation", generation)
                .field("delay", delay)
                .field("dedupe", dedupe)
                .finish(),
            ManualCall::Interval {
                key,
                generation,
                period,
            } => f
                .debug_struct("Interval")
                .field("key", key)
                .field("generation", generation)
                .field("period", period)
                .finish(),
            ManualCall::OnEngine { .. } => f.write_str("OnEngine"),
        }
    }
}

impl ManualCall {
    /// 调用对应的任务键。
    pub fn key(&self) -> &TaskKey {
        match self {
            ManualCall::Blocking { key, .. }
            | ManualCall::Async { key, .. }
            | ManualCall::Timeout { key, .. }
            | ManualCall::Interval { key, .. } => key,
            ManualCall::OnEngine { .. } => unreachable!("on_engine 不带任务键"),
        }
    }

    /// 调用对应的世代号。
    pub fn generation(&self) -> Option<Generation> {
        match self {
            ManualCall::Blocking { generation, .. }
            | ManualCall::Async { generation, .. }
            | ManualCall::Timeout { generation, .. }
            | ManualCall::Interval { generation, .. } => Some(*generation),
            ManualCall::OnEngine { .. } => None,
        }
    }
}

/// 测试用执行器：记录调用并手动推进，不启动线程也不依赖 nsh。
///
/// - [`ManualRunner::step`] 执行队列中的下一个调用（阻塞任务在当前线程同步跑完）。
/// - [`ManualRunner::run_blocking`] 可直接取出阻塞任务负载同步执行（对应 nsh blocking 线程）。
/// - 异步任务经 [`ManualRunner::take_async`] 取出，用 [`ManualRunner::run_async_now`] 轮询到完成。
#[derive(Default)]
pub struct ManualRunner {
    calls: Mutex<Vec<ManualCall>>,
    async_jobs: Mutex<Vec<(TaskKey, Generation, AsyncJob)>>,
    blocking_runs: AtomicU64,
    async_runs: AtomicU64,
}

impl ManualRunner {
    /// 新建并包成 `Arc<ManualRunner>`。
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 已记录的调用数。
    pub fn call_count(&self) -> usize {
        self.calls.lock().len()
    }

    /// 全部调用快照（丢弃不可克隆的负载，只保留可观测的元信息）。
    pub fn calls_meta(&self) -> Vec<(Option<TaskKey>, Option<Generation>)> {
        self.calls
            .lock()
            .iter()
            .map(|c| {
                let key = match c {
                    ManualCall::OnEngine { .. } => None,
                    other => Some(other.key().clone()),
                };
                (key, c.generation())
            })
            .collect()
    }

    /// 取出全部记录（清空缓冲）。
    pub fn take_calls(&self) -> Vec<ManualCall> {
        std::mem::take(&mut *self.calls.lock())
    }

    /// 同步执行队列中的下一个调用；队列空时返回 false。
    ///
    /// 阻塞任务在当前线程跑完；on_engine 回调立即执行（模拟引擎线程）；
    /// 异步任务转入异步队列，可用 [`ManualRunner::take_async`] 取出。
    pub fn step(&self) -> bool {
        let mut calls = self.calls.lock();
        if calls.is_empty() {
            return false;
        }
        let call = calls.remove(0);
        drop(calls);
        match call {
            ManualCall::Blocking {
                key,
                generation,
                job,
            } => {
                self.blocking_runs.fetch_add(1, Ordering::AcqRel);
                job.run();
                let _ = (key, generation);
            }
            ManualCall::Async {
                key,
                generation,
                job,
            } => {
                self.async_jobs.lock().push((key, generation, job));
            }
            ManualCall::Timeout { .. } | ManualCall::Interval { .. } => {}
            ManualCall::OnEngine { f } => f(),
        }
        true
    }

    /// 执行队列中全部调用，直到队列为空（异步任务仍转入异步队列）。
    pub fn step_all(&self) -> usize {
        let mut n = 0;
        while self.step() {
            n += 1;
        }
        n
    }

    /// 取出一个异步任务负载（按入队顺序）。
    pub fn take_async(&self) -> Option<(TaskKey, Generation, AsyncJob)> {
        self.async_jobs.lock().pop()
    }

    /// 取出并同步驱动一个就绪的异步任务到完成；返回是否完成。
    ///
    /// 仅适用于首次 poll 即 Ready 的 future（测试内 `async { ... }`，不含真实 IO）。
    pub fn run_async_now(&self) -> bool {
        let Some((_key, _generation, job)) = self.take_async() else {
            return false;
        };
        let done = poll_future(job.into_future()).is_some();
        if done {
            self.async_runs.fetch_add(1, Ordering::AcqRel);
        }
        done
    }

    /// 阻塞任务被执行的次数（step 触发）。
    pub fn blocking_runs(&self) -> u64 {
        self.blocking_runs.load(Ordering::Acquire)
    }

    /// 异步任务被驱动的次数。
    pub fn async_runs(&self) -> u64 {
        self.async_runs.load(Ordering::Acquire)
    }

    /// 排队等待取出的异步任务数。
    pub fn pending_async(&self) -> usize {
        self.async_jobs.lock().len()
    }
}

/// 无操作 waker（测试用最小执行器）。
pub(crate) fn noop_waker() -> Waker {
    use std::task::{RawWaker, RawWakerVTable, Waker};
    fn clone(_: *const ()) -> RawWaker {
        RawWaker::new(std::ptr::null(), &VTABLE)
    }
    unsafe fn wake(_: *const ()) {}
    unsafe fn wake_by_ref(_: *const ()) {}
    unsafe fn drop(_: *const ()) {}
    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);
    // SAFETY: 空指针 waker 的 vtable 不访问数据。
    unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
}

/// 单次 poll 一个 future（首次 Pending 即放弃）。
pub(crate) fn poll_future<F: Future>(future: F) -> Option<F::Output> {
    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    match std::future::Future::poll(future.as_mut(), &mut cx) {
        Poll::Ready(out) => Some(out),
        Poll::Pending => None,
    }
}

impl TaskRunner for ManualRunner {
    fn run_blocking(&self, key: TaskKey, generation: Generation, job: BlockingJob) {
        self.calls.lock().push(ManualCall::Blocking {
            key,
            generation,
            job,
        });
    }

    fn run_async(&self, key: TaskKey, generation: Generation, job: AsyncJob) {
        self.calls.lock().push(ManualCall::Async {
            key,
            generation,
            job,
        });
    }

    fn set_timeout(
        &self,
        key: TaskKey,
        generation: Generation,
        delay: Duration,
        dedupe: Option<DedupeKey>,
    ) {
        self.calls.lock().push(ManualCall::Timeout {
            key,
            generation,
            delay,
            dedupe,
        });
    }

    fn set_interval(&self, key: TaskKey, generation: Generation, period: Duration) {
        self.calls.lock().push(ManualCall::Interval {
            key,
            generation,
            period,
        });
    }

    fn on_engine(&self, f: Box<dyn FnOnce() + Send + 'static>) {
        self.calls.lock().push(ManualCall::OnEngine { f });
    }
}
