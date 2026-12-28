//! 帧计时统计：渲染线程每帧追加，主线程读取。
//!
//! 只统计能从渲染器内部看到的量：相邻两次 `render` 的间隔（nsh 只在状态、尺寸或缩放变化时
//! 调用 `render`）与 `render` 内编码命令的 CPU 耗时。GPU 真正执行本帧的时间无法通过 nsh-gpu
//! 读出（见 [crate::renderer] 的已知限制）。

use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;

use crate::state::{PreviewState, Viewport};

/// 一帧记录。
#[derive(Clone, Debug)]
pub struct FrameRecord {
    /// 与上一帧的间隔（ns）；首帧为 None。
    pub frame_ns: Option<u64>,
    /// `render` 内编码命令的 CPU 耗时（ns）。
    pub encode_ns: u64,
    /// 目标像素尺寸。
    pub width: u32,
    pub height: u32,
    /// 渲染时使用的视口（规范化后）。
    pub viewport: Viewport,
    /// 渲染时的属性状态。
    pub state: PreviewState,
}

/// 汇总统计（一个快照）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatsSummary {
    /// 总帧数。
    pub frames: usize,
    /// 帧间隔（排除首帧）：mean、p50、p95、max，单位毫秒。
    pub frame_mean_ms: f64,
    pub frame_p50_ms: f64,
    pub frame_p95_ms: f64,
    pub frame_max_ms: f64,
    /// 编码耗时：mean、p95，单位毫秒。
    pub encode_mean_ms: f64,
    pub encode_p95_ms: f64,
}

impl StatsSummary {
    /// 一行可读文本（示例程序打印用）。
    pub fn line(&self) -> String {
        format!(
            "frames={} mean={:.2}ms p50={:.2}ms p95={:.2}ms max={:.2}ms encode_mean={:.3}ms encode_p95={:.3}ms",
            self.frames,
            self.frame_mean_ms,
            self.frame_p50_ms,
            self.frame_p95_ms,
            self.frame_max_ms,
            self.encode_mean_ms,
            self.encode_p95_ms
        )
    }
}

/// 分位数（nearest-rank，输入会被排序的副本上计算）。
pub fn percentile(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let p = p.clamp(0.0, 1.0);
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64
}

/// 由原始记录汇总。
pub fn summarize(records: &[FrameRecord]) -> StatsSummary {
    let mut frame: Vec<u64> = records.iter().filter_map(|r| r.frame_ns).collect();
    let mut encode: Vec<u64> = records.iter().map(|r| r.encode_ns).collect();
    frame.sort_unstable();
    encode.sort_unstable();
    let mean = |v: &[u64]| {
        if v.is_empty() {
            0.0
        } else {
            v.iter().sum::<u64>() as f64 / v.len() as f64 / 1e6
        }
    };
    StatsSummary {
        frames: records.len(),
        frame_mean_ms: mean(&frame),
        frame_p50_ms: percentile(&frame, 0.5) / 1e6,
        frame_p95_ms: percentile(&frame, 0.95) / 1e6,
        frame_max_ms: frame.last().map_or(0.0, |v| *v as f64 / 1e6),
        encode_mean_ms: mean(&encode),
        encode_p95_ms: percentile(&encode, 0.95) / 1e6,
    }
}

/// 共享的统计收集器（渲染线程写，主线程读）。
#[derive(Clone, Default)]
pub struct SharedStats {
    inner: Arc<Mutex<StatsInner>>,
}

#[derive(Default)]
struct StatsInner {
    records: Vec<FrameRecord>,
    started: Option<Instant>,
}

impl std::fmt::Debug for SharedStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.inner.lock().records.len();
        f.debug_struct("SharedStats").field("frames", &n).finish()
    }
}

impl SharedStats {
    /// 新建空收集器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一帧；首帧时间用于相对时间戳。
    pub fn record(&self, record: FrameRecord) {
        let mut inner = self.inner.lock();
        if inner.started.is_none() {
            inner.started = Some(Instant::now());
        }
        inner.records.push(record);
    }

    /// 帧数。
    pub fn frames(&self) -> usize {
        self.inner.lock().records.len()
    }

    /// 最近一帧之后经过的毫秒数（首帧前为 0）。
    pub fn since_started_ms(&self) -> f64 {
        self.inner
            .lock()
            .started
            .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0)
    }

    /// 原始记录副本。
    pub fn snapshot(&self) -> Vec<FrameRecord> {
        self.inner.lock().records.clone()
    }

    /// 汇总。
    pub fn summary(&self) -> StatsSummary {
        summarize(&self.inner.lock().records)
    }

    /// 取走并清空记录（返回汇总）。
    pub fn take(&self) -> StatsSummary {
        let mut inner = self.inner.lock();
        let out = summarize(&inner.records);
        inner.records.clear();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(frame_ns: Option<u64>, encode_ns: u64) -> FrameRecord {
        FrameRecord {
            frame_ns,
            encode_ns,
            width: 100,
            height: 100,
            viewport: Viewport::default(),
            state: PreviewState::default(),
        }
    }

    #[test]
    fn empty_stats_are_zero() {
        let s = summarize(&[]);
        assert_eq!(s.frames, 0);
        assert_eq!(s.frame_p50_ms, 0.0);
        assert!(s.line().starts_with("frames=0 "));
    }

    #[test]
    fn summary_uses_frame_intervals_without_first_frame() {
        let records = vec![
            rec(None, 10_000),
            rec(Some(16_000_000), 12_000),
            rec(Some(17_000_000), 11_000),
            rec(Some(18_000_000), 13_000),
        ];
        let s = summarize(&records);
        assert_eq!(s.frames, 4);
        assert!((s.frame_mean_ms - 17.0).abs() < 1e-9);
        assert!((s.frame_p50_ms - 17.0).abs() < 1e-9);
        assert!((s.frame_p95_ms - 18.0).abs() < 1e-9);
        assert!((s.frame_max_ms - 18.0).abs() < 1e-9);
        assert!((s.encode_mean_ms - 0.0115).abs() < 1e-9);
    }

    #[test]
    fn shared_stats_records_and_takes() {
        let stats = SharedStats::new();
        assert_eq!(stats.frames(), 0);
        stats.record(rec(None, 1_000));
        stats.record(rec(Some(20_000_000), 2_000));
        assert_eq!(stats.frames(), 2);
        let s = stats.take();
        assert_eq!(s.frames, 2);
        assert!((s.frame_p50_ms - 20.0).abs() < 1e-9);
        assert_eq!(stats.frames(), 0);
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let sorted = [1u64, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&sorted, 0.5), 6.0);
        assert_eq!(percentile(&sorted, 1.0), 10.0);
        assert_eq!(percentile(&sorted, 0.0), 1.0);
    }
}
