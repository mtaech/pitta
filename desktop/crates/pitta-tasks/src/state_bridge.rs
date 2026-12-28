//! 对接 pitta-state 的 `commit_from_task`（key: &str, generation: u64）。
//!
//! pitta-state（S2）目前是 `StateStore::commit_from_task(&self, key: &str, generation: u64, f)`，
//! 并自带最小世代表（`begin_task` / `finish_task` / `current_generation`）。
//! pitta-tasks 的 TaskBoard 持有完整任务记录；本模块提供两向接线：
//!
//! - [`commit_from_task`]：用 TaskBoard 的 (TaskKey, Generation) 先校验 `is_current`，
//!   再以 `TaskKey::to_state_key()` 字符串与 `generation.get()` 调 `StateStore::commit_from_task`。
//! - [`commit_from_task_fn`]：无 TaskBoard 时直接按 (TaskKey, Generation) 调 pitta-state。

use std::sync::Arc;

use pitta_state::{Applied, State, StateStore};

use crate::board::TaskBoard;
use crate::generation::Generation;
use crate::key::TaskKey;

/// 用 TaskBoard 做世代校验后调用 `StateStore::commit_from_task`。
///
/// 1. [`TaskBoard::is_current`] 为 false（已换代、已 canceled、已 finish）→ 直接返回 false，
///    不触碰 store。
/// 2. 通过后转成 pitta-state 的字符串键 + u64 世代，调 `StateStore::commit_from_task`。
///    若 store 侧的最小世代表未对应该键/世代（例如任务未在 store 上 `begin_task`），
///    调用会返回 false（S2 契约；待 pitta-state 的 TaskStore 接入后统一）。
pub fn commit_from_task(
    store: &Arc<StateStore>,
    board: &Arc<TaskBoard>,
    key: &TaskKey,
    generation: Generation,
    f: impl FnOnce(&mut State) -> Applied,
) -> bool {
    if !board.is_current(key, generation) {
        return false;
    }
    store.commit_from_task(&key.to_state_key(), generation.get(), f)
}

/// 直接按 (TaskKey, Generation) 调 pitta-state 的 `commit_from_task`（无 TaskBoard 场景）。
pub fn commit_from_task_fn(
    store: &Arc<StateStore>,
    key: &TaskKey,
    generation: Generation,
    f: impl FnOnce(&mut State) -> Applied,
) -> bool {
    store.commit_from_task(&key.to_state_key(), generation.get(), f)
}

/// 把 TaskBoard 的活动任务快照转成 pitta-state 的 `TaskSnapshot`（S2 占位类型，
/// 字段为 `key: String, generation: u64, running: bool, done/total/current`）。
pub fn to_state_snapshot(snapshot: &crate::board::TaskSnapshot) -> pitta_state::TaskSnapshot {
    pitta_state::TaskSnapshot {
        key: snapshot.key.to_state_key(),
        generation: snapshot.generation.get(),
        running: snapshot.running,
        done: snapshot.done,
        total: snapshot.total,
        current: snapshot.current.clone(),
    }
}

/// 以 TaskBoard 世代校验后对 pitta-state 的 `commit_from_task` 写回。
pub fn commit_with_task_key(
    store: &Arc<StateStore>,
    board: &Arc<TaskBoard>,
    key: &TaskKey,
    generation: Generation,
    f: Box<dyn FnOnce(&mut State) -> Applied + Send>,
) -> bool {
    commit_from_task(store, board, key, generation, f)
}
