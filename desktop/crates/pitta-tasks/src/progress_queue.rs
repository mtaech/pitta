//! 进度合并器：同一任务在 16ms 窗口内的多次 progress 合并为一次通知。
//!
//! 纯数据结构，可单测（测试用明确时间戳，不依赖真实时钟）。

use std::time::{Duration, Instant};

use crate::generation::Generation;
use crate::key::TaskKey;
use crate::progress::Progress;

/// 合并窗口默认值（16ms）。
pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(16);

/// 一次合并后的进度通知。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedProgress {
    /// 任务键。
    pub key: TaskKey,
    /// 世代号。
    pub generation: Generation,
    /// 合并后的最新进度。
    pub progress: Progress,
    /// 本次窗口内合并的更新条数。
    pub merged: usize,
    /// 合并窗口的截止时间（到达即可刷新）。
    pub due: Instant,
}

/// 进度合并器。
#[derive(Debug)]
pub struct ProgressCoalescer {
    window: Duration,
    pending: Vec<Pending>,
}

#[derive(Debug)]
struct Pending {
    key: TaskKey,
    generation: Generation,
    progress: Progress,
    merged: usize,
    due: Instant,
}

impl ProgressCoalescer {
    /// 新建合并器，窗口默认 16ms。
    pub fn new() -> Self {
        Self {
            window: DEFAULT_COALESCE_WINDOW,
            pending: Vec::new(),
        }
    }

    /// 指定窗口。
    pub fn with_window(window: Duration) -> Self {
        Self {
            window,
            pending: Vec::new(),
        }
    }

    /// 修改窗口（新摄入的更新按新窗口计算）。
    pub fn set_window(&mut self, window: Duration) {
        self.window = window;
    }

    /// 当前窗口。
    pub fn window(&self) -> Duration {
        self.window
    }

    /// 摄入一条进度。同任务同世代的待推送项直接合并（覆盖进度、条数累加）。
    pub fn push(&mut self, key: TaskKey, generation: Generation, progress: Progress, now: Instant) {
        if let Some(p) = self
            .pending
            .iter_mut()
            .find(|p| p.key == key && p.generation == generation)
        {
            p.progress = progress;
            p.merged += 1;
            return;
        }
        self.pending.push(Pending {
            key,
            generation,
            progress,
            merged: 1,
            due: now + self.window,
        });
    }

    /// 取走已到期的合并通知。
    pub fn drain_due(&mut self, now: Instant) -> Vec<CoalescedProgress> {
        let mut out = Vec::new();
        self.pending.retain(|p| {
            if p.due <= now {
                out.push(CoalescedProgress {
                    key: p.key.clone(),
                    generation: p.generation,
                    progress: p.progress.clone(),
                    merged: p.merged,
                    due: p.due,
                });
                false
            } else {
                true
            }
        });
        out
    }

    /// 立即取走全部待推送项（忽略窗口；shutdown 或强制刷新用）。
    pub fn flush(&mut self) -> Vec<CoalescedProgress> {
        let mut out = Vec::new();
        for p in self.pending.drain(..) {
            out.push(CoalescedProgress {
                key: p.key,
                generation: p.generation,
                progress: p.progress,
                merged: p.merged,
                due: p.due,
            });
        }
        out
    }

    /// 待推送项数量。
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

impl Default for ProgressCoalescer {
    fn default() -> Self {
        Self::new()
    }
}
