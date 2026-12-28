//! TaskContext：任务内部回写进度、查询取消与世代、提交完成结果的通道。
//!
//! 任务代码只面对这个 trait；具体实现由 [`TaskService`](crate::service::TaskService)
//! 或执行器注入。

use crate::generation::Generation;
use crate::key::TaskKey;
use crate::progress::TaskOutcome;

/// 任务上下文。
pub trait TaskContext: Send + Sync + 'static {
    /// 任务键。
    fn key(&self) -> &TaskKey;
    /// 当前世代。
    fn generation(&self) -> Generation;
    /// 是否已取消。
    fn is_cancelled(&self) -> bool;
    /// 回写进度（高频调用；由任务板按 16ms 窗口合并）。
    fn progress(&self, done: u64, total: Option<u64>, current: Option<&str>);
    /// 提交完成结果（世代过期时丢弃）。
    fn finish<T: Send + 'static>(&self, outcome: TaskOutcome<T>);
}
