//! 世代号。单调递增；跨代结果丢弃。

use std::fmt;

/// 世代号。同一 TaskKey 每次 begin 递增；跨代的结果（写回、进度、定时回调）一律丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Generation(pub u64);

impl Generation {
    /// 第 0 代（尚未有任何任务启动）。
    pub fn zero() -> Self {
        Generation(0)
    }

    /// 原始数值。
    pub fn get(self) -> u64 {
        self.0
    }

    /// 下一代（wrapping add，避免溢出扑空）。
    pub fn next(self) -> Self {
        Generation(self.0.wrapping_add(1))
    }
}

impl From<u64> for Generation {
    fn from(v: u64) -> Self {
        Generation(v)
    }
}

impl From<Generation> for u64 {
    fn from(g: Generation) -> Self {
        g.0
    }
}

impl fmt::Display for Generation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "gen{}", self.0)
    }
}
