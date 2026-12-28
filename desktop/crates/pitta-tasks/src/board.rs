//! TaskBoard：任务记录、状态、进度、取消令牌、世代号与 started_at。
//!
//! 规则（设计稿 §3.5）：
//! 1. 每个 TaskKey 最多租留一个活动记录；同键再次 begin：旧 token 置位取消，generation 加一，替换记录。
//! 2. 同键已有 Running 记录且去重键相同 → begin 返回 None（沿用「同图同参数去重」语义）。
//! 3. 任务写回必须携带 (TaskKey, Generation)，由 [`TaskBoard::is_current`] 校验。
//! 4. shutdown 取消全部活动任务并清空。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;

use crate::cancel::CancelToken;
use crate::generation::Generation;
use crate::key::{DedupeKey, TaskKey, TaskState};
use crate::progress::{Progress, TaskProgress};

/// 一条任务记录。
#[derive(Debug, Clone)]
pub struct TaskRecord {
    /// 任务键。
    pub key: TaskKey,
    /// 当前世代号。
    pub generation: Generation,
    /// 任务状态。
    pub state: TaskState,
    /// 进度。
    pub progress: Progress,
    /// 取消令牌（仅对本代有效）。
    pub cancel: CancelToken,
    /// 开始时间。
    pub started_at: Instant,
    /// 开始时间（Unix epoch 毫秒）。
    pub started_at_ms: Option<u64>,
    /// 结束时间（Unix epoch 毫秒；运行中为 None）。
    pub finished_at_ms: Option<u64>,
    /// 去重键（同键同去重键不重复启动）。
    pub dedupe: Option<DedupeKey>,
}

impl TaskRecord {
    /// 是否活动（Running）。
    pub fn is_running(&self) -> bool {
        self.state.is_active()
    }
}

/// 任务快照（不可变，供订阅者与状态栏展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSnapshot {
    pub key: TaskKey,
    pub generation: Generation,
    pub running: bool,
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub current: Option<String>,
    pub started_at: Option<Instant>,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub state: TaskState,
}

impl TaskSnapshot {
    fn from_record(rec: &TaskRecord) -> Self {
        Self {
            key: rec.key.clone(),
            generation: rec.generation,
            running: rec.is_running(),
            done: Some(rec.progress.done),
            total: rec.progress.total,
            current: rec.progress.current.clone(),
            started_at: rec.progress.started_at,
            started_at_ms: rec.started_at_ms,
            finished_at_ms: rec.finished_at_ms,
            state: rec.state,
        }
    }

    /// 进度完成比例（0.0..=1.0，总量未知时为 None）。
    pub fn fraction(&self) -> Option<f64> {
        let total = self.total?;
        if total == 0 {
            return None;
        }
        Some((self.done.unwrap_or(0) as f64 / total as f64).clamp(0.0, 1.0))
    }
}

/// 批量进度增量（一次刷新里合并同一任务的多条更新）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breakdown {
    /// 任务键。
    pub key: TaskKey,
    /// 世代号。
    pub generation: Generation,
    /// 最新进度。
    pub progress: Progress,
    /// 合并的更新条数。
    pub merged: usize,
}

struct BoardInner {
    records: HashMap<TaskKey, TaskRecord>,
    generations: HashMap<TaskKey, Generation>,
    pending: Vec<Breakdown>,
    history: VecDeque<TaskSnapshot>,
    coalesce_window_ms: u64,
}

impl Default for BoardInner {
    fn default() -> Self {
        Self {
            records: HashMap::new(),
            generations: HashMap::new(),
            pending: Vec::new(),
            history: VecDeque::new(),
            coalesce_window_ms: DEFAULT_COALESCE_WINDOW_MS,
        }
    }
}

/// 默认进度合并窗口（16ms）。
pub const DEFAULT_COALESCE_WINDOW_MS: u64 = 16;

/// 已完成任务历史保留上限（超出时淘汰最旧记录）。
pub const HISTORY_LIMIT: usize = 100;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 任务板：任务记录、状态、进度、取消令牌、世代号与 started_at。
#[derive(Default)]
pub struct TaskBoard {
    inner: RwLock<BoardInner>,
}

impl TaskBoard {
    /// 新建空任务板。
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 调整进度合并窗口（毫秒）；缩略图场景可设为 80。
    pub fn set_coalesce_window(&self, ms: u64) {
        self.inner.write().coalesce_window_ms = ms;
    }

    /// 当前合并窗口（毫秒）。
    pub fn coalesce_window_ms(&self) -> u64 {
        self.inner.read().coalesce_window_ms
    }

    /// 开始一个任务代。
    ///
    /// - 同键已有活动记录且 dedupe 相同 → 返回 None（不重复启动，沿用原记录）。
    /// - 否则旧 token 置 cancel，generation 加一，插入新的 Running 记录并返回该记录。
    pub fn begin(&self, key: TaskKey, dedupe: Option<DedupeKey>) -> Option<TaskRecord> {
        let mut inner = self.inner.write();
        if let Some(existing) = inner.records.get(&key) {
            // 仅当有去重键且同键同去重键仍在运行才去重；无去重键时总是开启新一代
            // （区分类任务如 Scan/Recognize 重启即换代，旧代取消）。
            let same_dedupe = match &dedupe {
                Some(d) => existing.dedupe.as_ref() == Some(d),
                None => false,
            };
            if existing.is_running() && same_dedupe {
                return None;
            }
            existing.cancel.cancel();
        }
        let generation = inner
            .generations
            .get(&key)
            .copied()
            .unwrap_or_default()
            .next();
        inner.generations.insert(key.clone(), generation);
        let now = Instant::now();
        let started_ms = now_epoch_ms();
        let record = TaskRecord {
            key: key.clone(),
            generation,
            state: TaskState::Running,
            progress: Progress::new().with_started_at(now),
            cancel: CancelToken::new(),
            started_at: now,
            started_at_ms: Some(started_ms),
            finished_at_ms: None,
            dedupe,
        };
        inner.records.insert(key, record.clone());
        Some(record)
    }

    /// 当前某键的世代号（尚未启动时为零代）。
    pub fn generation(&self, key: &TaskKey) -> Generation {
        self.inner
            .read()
            .generations
            .get(key)
            .copied()
            .unwrap_or_else(Generation::zero)
    }

    /// 当前某键是否仍处于传入的世代（任务写回校验用）。
    pub fn current_generation(&self, key: &TaskKey) -> Option<Generation> {
        self.inner.read().records.get(key).map(|r| r.generation)
    }

    /// 当前世代是否等于传入世代且处于 Running。
    pub fn is_current(&self, key: &TaskKey, generation: Generation) -> bool {
        self.inner
            .read()
            .records
            .get(key)
            .is_some_and(|r| r.generation == generation && r.is_running())
    }

    /// 任务记录（不存在或已被清理时为 None）。
    pub fn record(&self, key: &TaskKey) -> Option<TaskRecord> {
        self.inner.read().records.get(key).cloned()
    }

    /// 任务快照。
    pub fn snapshot(&self, key: &TaskKey) -> Option<TaskSnapshot> {
        self.inner
            .read()
            .records
            .get(key)
            .map(TaskSnapshot::from_record)
    }

    /// 某键是否正在运行。
    pub fn is_running(&self, key: &TaskKey) -> bool {
        self.inner
            .read()
            .records
            .get(key)
            .is_some_and(|r| r.is_running())
    }

    /// 全部活动任务快照（状态栏并行任务中心用）。
    pub fn active_snapshots(&self) -> Vec<TaskSnapshot> {
        let inner = self.inner.read();
        let mut out: Vec<TaskSnapshot> = inner
            .records
            .values()
            .filter(|r| r.is_running())
            .map(TaskSnapshot::from_record)
            .collect();
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }

    /// 全部记录快照（含终态）。
    pub fn all_snapshots(&self) -> Vec<TaskSnapshot> {
        let inner = self.inner.read();
        let mut out: Vec<TaskSnapshot> = inner
            .records
            .values()
            .map(TaskSnapshot::from_record)
            .collect();
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }

    /// 已结束任务的历史快照（最新在前，上限 [`HISTORY_LIMIT`]）。
    pub fn history_snapshots(&self) -> Vec<TaskSnapshot> {
        self.inner.read().history.iter().cloned().collect()
    }

    /// 推进进度：只接受当前世代的更新。
    ///
    /// 同代更新直接写记录；同时把待推送的进度合并进 `pending`（按 key+generation 聚合，
    /// 由 [`TaskBoard::drain_pending`] 按 16ms 窗口吐出）。
    pub fn progress(&self, update: TaskProgress) -> bool {
        let mut inner = self.inner.write();
        let Some(rec) = inner.records.get_mut(&update.key) else {
            return false;
        };
        if rec.generation != update.generation || !rec.is_running() {
            return false;
        }
        rec.progress.done = update.done;
        if update.total.is_some() {
            rec.progress.total = update.total;
        }
        rec.progress.current = update.current;
        let merged_progress = rec.progress.clone();
        let key = update.key.clone();
        let generation = update.generation;
        if let Some(entry) = inner
            .pending
            .iter_mut()
            .find(|p| p.key == key && p.generation == generation)
        {
            entry.progress = merged_progress;
            entry.merged += 1;
        } else {
            inner.pending.push(Breakdown {
                key,
                generation,
                progress: merged_progress,
                merged: 1,
            });
        }
        true
    }

    /// 取走待推送的合并进度。
    pub fn drain_pending(&self) -> Vec<Breakdown> {
        let mut inner = self.inner.write();
        std::mem::take(&mut inner.pending)
    }

    /// 是否有待推送的进度。
    pub fn has_pending(&self) -> bool {
        !self.inner.read().pending.is_empty()
    }

    /// 结束一个任务代：只接受当前世代的结束。
    ///
    /// 成功/失败/取消分别置终态并记录到有界历史（最新在前，上限 [`HISTORY_LIMIT`]）；
    /// `clear` 为 true 时从活动记录中移除。
    pub fn finish(
        &self,
        key: &TaskKey,
        generation: Generation,
        state: TaskState,
        clear: bool,
    ) -> bool {
        let mut inner = self.inner.write();
        let finished_ms = now_epoch_ms();
        let terminal_snap = {
            let Some(rec) = inner.records.get_mut(key) else {
                return false;
            };
            if rec.generation != generation || !rec.is_running() {
                return false;
            }
            rec.state = state;
            rec.finished_at_ms = Some(finished_ms);
            let mut snap = TaskSnapshot::from_record(rec);
            snap.running = false;
            snap.finished_at_ms = Some(finished_ms);
            snap
        };
        inner.history.push_front(terminal_snap);
        inner.history.truncate(HISTORY_LIMIT);
        if clear {
            inner.records.remove(key);
        }
        true
    }

    /// 取消某键的当前代：置位取消令牌，不立即移除记录（由任务自行收尾 finish）。
    pub fn cancel(&self, key: &TaskKey) -> bool {
        let inner = self.inner.read();
        match inner.records.get(key) {
            Some(rec) if rec.is_running() => {
                rec.cancel.cancel();
                true
            }
            _ => false,
        }
    }

    /// 取消全部活动任务并清空记录（对应 StateSession::shutdown 与 Drop 清理）。
    pub fn shutdown(&self) {
        let mut inner = self.inner.write();
        for rec in inner.records.values() {
            rec.cancel.cancel();
        }
        inner.records.clear();
        inner.pending.clear();
    }

    /// 当前记录数（含终态）。
    pub fn len(&self) -> usize {
        self.inner.read().records.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.inner.read().records.is_empty()
    }
}

impl std::fmt::Debug for TaskBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.read();
        f.debug_struct("TaskBoard")
            .field("records", &inner.records.len())
            .field("pending", &inner.pending.len())
            .field("coalesce_window_ms", &inner.coalesce_window_ms)
            .finish()
    }
}
