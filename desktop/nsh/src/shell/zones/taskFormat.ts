// 任务显示格式：任务键与状态的中文名、主任务选择、进度文本与百分比。
// 供 StatusBar 与 TaskCenter 共用；不依赖界面组件。
import type { Snapshot, TaskItem } from "../state";

/** 状态栏无消息时显示的文案。 */
export const STATUS_READY = "就绪";

/** 活动任务键的显示名：TaskKey 的稳定字符串键转中文。 */
const TASK_LABELS: Record<string, string> = {
  scan: "目录扫描",
  thumb: "缩略图",
  recognize: "物种识别",
  region_recognize: "框选识别",
  tag: "标签处理",
  denoise: "降噪",
  export: "照片导出",
  copy: "文件复制",
  semantic: "语义向量",
  preview_load: "预览加载",
  preview_full_load: "全分辨率预览",
  raw16_load: "RAW 16 位加载",
  compare_secondary: "对比副图加载",
  adjust_preview: "调整预览",
  adjust_full: "调整渲染",
  crop_canvas: "裁切画布",
  import_scan: "导入扫描",
  import_plan: "导入计划",
  import_run: "导入执行",
  media_preview: "媒体预览",
  plugin_download: "插件下载",
  plugin_job: "插件任务",
};

/** 任务键转显示名：已知键转中文，插件任务带 id，未知键原样显示。 */
export function taskLabel(key: string | null | undefined): string {
  if (key == null || key.length === 0) return "任务";
  const known = TASK_LABELS[key];
  if (known != null) return known;
  if (key.startsWith("plugin_job:")) return "插件任务 " + key.slice("plugin_job:".length);
  return key;
}

/** 任务状态转显示名：running、succeeded、failed、cancelled；未知状态原样显示。 */
export function taskStateLabel(state: string | null | undefined): string {
  switch (state) {
    case "running":
      return "进行中";
    case "succeeded":
      return "已完成";
    case "failed":
      return "失败";
    case "cancelled":
      return "已取消";
    default:
      return state != null && state.length > 0 ? state : "未知";
  }
}

/** 主任务：列表第一项；没有任务时为 null。 */
export function primaryTask(snapshot: Snapshot): TaskItem | null {
  const tasks = Array.isArray(snapshot.tasks) ? snapshot.tasks : [];
  return tasks.length > 0 ? tasks[0] : null;
}

/** 主任务进度文本：已知 total 时显示 done/total，未知 total 时只显示 done；没有计数时为 null。 */
export function taskProgressText(task: TaskItem): string | null {
  const done = typeof task.done === "number" && Number.isFinite(task.done) ? task.done : null;
  const total = typeof task.total === "number" && Number.isFinite(task.total) ? task.total : null;
  if (done == null && total == null) return null;
  if (total != null) return String(done ?? 0) + "/" + String(total);
  return String(done);
}

/** 任务进度百分比（0..100）；fraction 缺失时按 done/total 计算，都没有时为 null。 */
export function taskPercent(task: TaskItem): number | null {
  const fraction = typeof task.fraction === "number" && Number.isFinite(task.fraction) ? task.fraction : null;
  if (fraction != null) return Math.max(0, Math.min(100, Math.round(fraction * 100)));
  const done = typeof task.done === "number" && Number.isFinite(task.done) ? task.done : null;
  const total = typeof task.total === "number" && Number.isFinite(task.total) && task.total > 0 ? task.total : null;
  if (done == null || total == null) return null;
  return Math.max(0, Math.min(100, Math.round((done / total) * 100)));
}

/** 进度条填充宽度：有百分比时为百分比字符串，未知进度时为 "0%"。 */
export function taskFractionText(task: TaskItem): string {
  const percent = taskPercent(task);
  return String(percent ?? 0) + "%";
}
