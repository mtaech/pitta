//! 取消令牌。仅对同一 TaskKey 的当前代有效。

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 取消令牌。克隆共享同一个原子标志。
///
/// 任务内部通过 [`TaskContext::is_cancelled`](crate::task_context::TaskContext::is_cancelled)
/// 或直接持有 `CancelToken` 查询；令牌由 [`TaskBoard`](crate::board::TaskBoard) 在
/// 启动 / 替换 / 取消时置位。
#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// 新建未取消的令牌。
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// 底层原子标志的共享句柄（供引擎 API 的 `Option<&AtomicBool>` 参数直接使用）。
    pub fn flag(&self) -> &Arc<AtomicBool> {
        &self.0
    }

    /// 取消：之后所有 is_cancelled 返回 true。
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// 是否已取消。
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// 复位令牌（仅测试与重用场景；正常生命周期里每代新建令牌）。
    pub fn reset(&self) {
        self.0.store(false, Ordering::Release);
    }

    /// 是否与另一令牌共享同一个原子标志（等价旧 `Arc::ptr_eq` 检查）。
    pub fn ptr_eq(&self, other: &CancelToken) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CancelToken")
            .field(&self.is_cancelled())
            .finish()
    }
}
