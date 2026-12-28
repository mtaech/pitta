//! 可扩展工作区壳体类型契约、单帧宽度预算与溢出分配算法（对应 ADR 0013）。
//!
//! 框架无关适配点：
//! - 原先 `compute_center_stage_width(state, window, cx)` 读取 GPUI 的 `Window::viewport_size`、
//!   `App` 的全局状态与 `DockPlacement` 的停靠面板。现在拆成 [`compute_center_stage_width`]
//!   与 [`compute_center_stage_width_with`]：由宿主采集 [`DockLayoutSnapshot`]（左右栏是否打开、
//!   宽度）与视口宽度后传入。
//! - 原先 `SharedString` 字段改为 `String`；`ToolWindowPlacement` 的名称口径与
//!   `gpui_kit::component::dock::DockPlacement` 一一对应，宿主按需转换。

use std::time::Instant;

/// 左侧活动轨（Left Activity Rail）固定宽度（px）。
pub const ACTIVITY_RAIL_WIDTH: f32 = 38.0;
/// 右侧工具边条（Right Tool Stripe）固定宽度（px）。
pub const TOOL_STRIPE_WIDTH: f32 = 32.0;
/// 底部工具抽屉（Bottom Dock）最小高度（px）。
pub const BOTTOM_PANEL_MIN_HEIGHT: f32 = 160.0;
/// 底部工具抽屉（Bottom Dock）最大高度（px）。
pub const BOTTOM_PANEL_MAX_HEIGHT: f32 = 320.0;
/// 底部工具抽屉（Bottom Dock）默认高度（px）。
pub const BOTTOM_PANEL_DEFAULT_HEIGHT: f32 = 200.0;

/// 停靠工具面板挂载方位（对应 `gpui_kit::component::dock::DockPlacement` 的 Left/Right/Bottom）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolWindowPlacement {
    Left,
    Right,
    Bottom,
}

/// 左栏「快捷视图」与插件智能筛选标识。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmartViewId {
    All,
    Pick,
    Lifer,
    Protected,
    BirdsInFlight,
    Media(photo_domain::MediaKind),
    PluginFilter {
        plugin_id: String,
        filter_id: String,
    },
}

/// 后台任务来源（微内核宿主 vs 插件）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskSource {
    HostCore,
    Plugin {
        plugin_id: String,
        plugin_name: String,
    },
}

/// 状态栏并行任务中心快照（只读聚合视图）。
#[derive(Debug, Clone)]
pub struct BackgroundTaskSnapshot {
    pub id: String,
    pub title: String,
    pub source: TaskSource,
    pub done: u64,
    pub total: Option<u64>,
    pub current_item: Option<String>,
    pub started_at: Instant,
    pub cancellable: bool,
    pub cancelling: bool,
}

/// 动作栏可溢出动作条目规格（单帧确定性预算分配输入）。
#[derive(Debug, Clone)]
pub struct ActionBarItemSpec {
    pub id: String,
    pub label: String,
    pub priority: i32,
    pub est_width: f32,
}

/// 宿主采集的停靠区状态（替换原 `cx` 中 `dock_area` 的读取）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockLayoutSnapshot {
    pub left_open: bool,
    pub left_w: f32,
    pub right_open: bool,
    pub right_w: f32,
}

impl DockLayoutSnapshot {
    /// 没有停靠区时的默认：左右全开，宽度取面板配置宽度。
    pub fn default_open(left_w: f32, right_w: f32) -> Self {
        Self {
            left_open: true,
            left_w,
            right_open: true,
            right_w,
        }
    }
}

/// 纯函数计算中央主工作区净宽（用于 `1366×768` 双栏全开 `828px` 基准单测与单帧预算）。
pub fn compute_center_stage_width_from(
    viewport_w: f32,
    left_open: bool,
    left_w: f32,
    right_open: bool,
    right_w: f32,
) -> f32 {
    let lw = if left_open { left_w.max(0.0) } else { 0.0 };
    let rw = if right_open { right_w.max(0.0) } else { 0.0 };
    (viewport_w - ACTIVITY_RAIL_WIDTH - TOOL_STRIPE_WIDTH - lw - rw).max(320.0)
}

/// 按视口宽度与停靠区快照计算中央主工作区的净宽（px）。
pub fn compute_center_stage_width(viewport_w: f32, layout: &DockLayoutSnapshot) -> f32 {
    compute_center_stage_width_from(
        viewport_w,
        layout.left_open,
        layout.left_w,
        layout.right_open,
        layout.right_w,
    )
}

/// 按 `priority` 降序分配可用水平预算，超出预算的项切入溢出桶 `⋯`。
///
/// 返回 `(visible_indices, overflow_indices)`，两段下标均保留原始相对顺序，
/// 实现单帧零抖动布局。
pub fn partition_overflow_items(
    budget: f32,
    items: &[ActionBarItemSpec],
) -> (Vec<usize>, Vec<usize>) {
    let mut ranked: Vec<usize> = (0..items.len()).collect();
    ranked.sort_by(|&a, &b| {
        items[b]
            .priority
            .cmp(&items[a].priority)
            .then_with(|| a.cmp(&b))
    });

    let mut visible = Vec::new();
    let mut overflow = Vec::new();
    let mut used = 0.0_f32;
    let effective_budget = budget.max(0.0);

    for idx in ranked {
        let w = items[idx].est_width.max(0.0);
        if used + w <= effective_budget {
            used += w;
            visible.push(idx);
        } else {
            overflow.push(idx);
        }
    }

    visible.sort_unstable();
    overflow.sort_unstable();
    (visible, overflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_center_stage_width_1366_benchmark() {
        // 1366 - 38 (activity rail) - 32 (tool stripe) - 200 (left) - 268 (right) = 828.0
        let w = compute_center_stage_width_from(1366.0, true, 200.0, true, 268.0);
        assert!((w - 828.0).abs() < f32::EPSILON, "got {w}");

        // 收起左栏：1366 - 38 - 32 - 268 = 1028.0
        let w_no_left = compute_center_stage_width_from(1366.0, false, 200.0, true, 268.0);
        assert!((w_no_left - 1028.0).abs() < f32::EPSILON);

        // 双栏全收：1366 - 38 - 32 = 1296.0
        let w_all_closed = compute_center_stage_width_from(1366.0, false, 200.0, false, 268.0);
        assert!((w_all_closed - 1296.0).abs() < f32::EPSILON);

        // 极窄视口兜底不低于 320.0
        let w_min = compute_center_stage_width_from(400.0, true, 200.0, true, 268.0);
        assert!((w_min - 320.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_compute_center_stage_width_accepts_snapshot() {
        let snap = DockLayoutSnapshot {
            left_open: true,
            left_w: 200.0,
            right_open: true,
            right_w: 268.0,
        };
        assert!((compute_center_stage_width(1366.0, &snap) - 828.0).abs() < f32::EPSILON);
        let closed = DockLayoutSnapshot::default_open(200.0, 268.0);
        assert!((compute_center_stage_width(1366.0, &closed) - 828.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_partition_overflow_items_by_priority_and_budget() {
        let items = vec![
            ActionBarItemSpec {
                id: "low".into(),
                label: "低优".into(),
                priority: 1,
                est_width: 80.0,
            },
            ActionBarItemSpec {
                id: "high".into(),
                label: "高优".into(),
                priority: 10,
                est_width: 60.0,
            },
            ActionBarItemSpec {
                id: "mid".into(),
                label: "中优".into(),
                priority: 5,
                est_width: 50.0,
            },
        ];

        // 预算 115：先给 high(60) 再给 mid(50) = 110 <= 115；low(80) 溢出
        let (vis, ovf) = partition_overflow_items(115.0, &items);
        assert_eq!(vis, vec![1, 2]);
        assert_eq!(ovf, vec![0]);

        // 预算 0：全部进入溢出桶，保持原序
        let (vis_zero, ovf_zero) = partition_overflow_items(0.0, &items);
        assert!(vis_zero.is_empty());
        assert_eq!(ovf_zero, vec![0, 1, 2]);
    }
}
