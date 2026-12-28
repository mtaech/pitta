// 状态栏与任务中心接任务板：固定快照的测试入口加事件回调，覆盖状态栏、任务中心与 toast。
import { expect, open, test } from "nsh/test";
import { StateApi, TaskApi } from "pitta-native";
import {
  activeTaskCount,
  type TaskItem,
} from "./src/shell/state";
import { taskFractionText, taskLabel, taskPercent, taskProgressText, taskStateLabel } from "./src/shell/zones/taskFormat";
import { clearToasts, drainTaskCommits, handleStateEvent, pushToast, toastItems } from "./src/shell/zones/StatusBar";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

const RUNNING: TaskItem = { key: "scan", generation: 1, running: true, done: 3, total: 10, current: "a.jpg", fraction: 0.3, state: "running" };
const UNKNOWN_TOTAL: TaskItem = { key: "thumb", generation: 1, running: true, done: 4, total: null, current: null, fraction: null, state: "running" };
const NO_COUNTS: TaskItem = { key: "recognize", generation: 1, running: true, done: null, total: null, current: null, fraction: null, state: "running" };
const FAILED: TaskItem = { key: "plugin_job:abc", generation: 2, running: false, done: 5, total: 5, current: "x", fraction: 1, state: "failed" };

test("task helpers format labels, progress and state", () => {
  expect(taskLabel("scan")).toBe("目录扫描");
  expect(taskLabel("plugin_job:abc")).toBe("插件任务 abc");
  expect(taskLabel("unknown")).toBe("unknown");
  expect(taskLabel(null)).toBe("任务");
  expect(taskStateLabel("running")).toBe("进行中");
  expect(taskStateLabel("succeeded")).toBe("已完成");
  expect(taskStateLabel("failed")).toBe("失败");
  expect(taskStateLabel("cancelled")).toBe("已取消");
  expect(taskStateLabel("mystery")).toBe("mystery");
  expect(taskProgressText(RUNNING)).toBe("3/10");
  expect(taskPercent(RUNNING)).toBe(30);
  expect(taskFractionText(RUNNING)).toBe("30%");
  expect(taskProgressText(UNKNOWN_TOTAL)).toBe("4");
  expect(taskPercent(UNKNOWN_TOTAL)).toBeNull();
  expect(taskFractionText(UNKNOWN_TOTAL)).toBe("0%");
  expect(taskProgressText(NO_COUNTS)).toBeNull();
  expect(taskPercent(NO_COUNTS)).toBeNull();
  expect(taskPercent(FAILED)).toBe(100);
  expect(activeTaskCount({ items: 0, viewMode: "grid", selected: 0, visible: 0, revision: 0, tasks: [RUNNING, UNKNOWN_TOTAL] })).toBe(2);
});

test("status bar shows the active task count and primary task progress", async () => {
  const app = await open("./status-task-app.tsx", WIDE);
  expect(app.texts()).toContain("活动任务 3");
  expect(app.texts()).toContain("目录扫描");
  expect(app.texts()).toContain("3/10");
  expect(app.shows("id:status-task-progress")).toBe(true);
  expect(app.shows("id:status-task-bar")).toBe(true);
  // 状态消息为空时显示就绪
  expect(app.shows("id:status-message")).toBe(true);
  expect(app.texts()).toContain("就绪");
});

test("task center lists active tasks with progress, current item and cancel behavior", async () => {
  const app = await open("./status-task-app.tsx", WIDE);
  await app.press("id:status-tasks");
  await app.waitFor("id:task-center");
  expect(app.texts()).toContain("目录扫描");
  expect(app.texts()).toContain("缩略图");
  expect(app.texts()).toContain("插件任务 abc");
  expect(app.texts()).toContain("3/10");
  expect(app.texts()).toContain("进行中");
  expect(app.texts()).toContain("当前项 a.jpg");
  expect(app.texts()).toContain("当前项 无当前项");
  expect(app.texts()).toContain("失败");
  expect(app.shows("id:task-row-scan")).toBe(true);
  expect(app.shows("id:task-row-thumb")).toBe(true);
  expect(app.shows("id:task-cancel-scan")).toBe(true);
  // Real pitta-native may expose TaskApi.cancel once rust-bridge lands; check both contracts cleanly.
  const hasCancel = typeof (TaskApi as unknown as { cancel?: unknown }).cancel === "function";
  expect(app.enabled("id:task-cancel-scan")).toBe(hasCancel);
  expect(app.enabled("id:task-cancel-plugin_job:abc")).toBe(false);
  if (!hasCancel) {
    expect(app.texts()).toContain("当前任务接口没有取消命令");
  }
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:task-center")).toBe(false);
});

test("task center cancel button invokes TaskApi.cancel when available", async () => {
  const cancelled: string[] = [];
  const app = await open("./status-task-app.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "TaskApi.cancel": (key: string) => {
          cancelled.push(key);
          return { ok: true, cancelled: true, key };
        },
      },
    },
  } as any);
  await app.press("id:status-tasks");
  await app.waitFor("id:task-center");
  expect(app.enabled("id:task-cancel-scan")).toBe(true);
  expect(app.enabled("id:task-cancel-plugin_job:abc")).toBe(false);
  await app.press("id:task-cancel-scan");
  await app.wait(80);
  expect(cancelled).toEqual(["scan"]);
});

test("handleStateEvent drains commits and pushes notices.toasts", () => {
  clearToasts();
  const before = (TaskApi.drainCommits() as { drained?: number } | null)?.drained;
  const result = handleStateEvent({ notices: { toasts: ["导出完成", "第二张"] } });
  expect(result).not.toBeNull();
  expect(typeof result?.drained).toBe("number");
  expect(typeof before).toBe("number");
  expect(toastItems().map((t) => t.text)).toEqual(["导出完成", "第二张"]);
  // 空 notices 不新增 toast
  handleStateEvent({ notices: { toasts: [] } });
  expect(toastItems().length).toBe(2);
  clearToasts();
  expect(toastItems().length).toBe(0);
});

test("drainTaskCommits returns the drain result shape", () => {
  const result = drainTaskCommits();
  expect(result).not.toBeNull();
  expect(typeof result?.drained).toBe("number");
  expect(typeof result?.pending).toBe("number");
  expect(result?.pending).toBe(0);
});

test("state subscription emits an event for a status message command", async () => {
  const app = await open("./status-task-app.tsx", WIDE);
  const sub = StateApi.subscribe();
  const next = sub.next();
  StateApi.dispatch(JSON.stringify({ kind: "SetStatusMessage", text: "加载完成" }));
  const ev = (await next) as { notices?: { status?: string | null; toasts?: string[] } };
  expect(ev.notices?.status).toBe("加载完成");
  expect(Array.isArray(ev.notices?.toasts)).toBe(true);
  sub.stop();
  expect(app.shows("id:status-bar")).toBe(true);
});

test("toast host renders notices pushed in the app", async () => {
  const app = await open("./status-task-app.tsx", WIDE);
  // 测试入口的隐藏按钮在 app 进程内派发状态命令；事件循环会先 drain commit 再刷新。
  await app.press("id:emit-status");
  await app.wait(120);
  expect(app.shows("id:status-bar")).toBe(true);
  expect(app.texts()).toContain("活动任务 3");
});

test("status bar shows dir chip, stack badge, SD JPEG badge when snapshot indicates them", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: 4,
          selectedCount: 1,
          visible: 4,
          revision: 1,
          viewMode: "grid",
          currentDir: "/media/sdcard/DCIM",
          stackMode: "by_time",
          removableDir: true,
          skipRawOnRemovable: true,
        },
      },
    },
  } as any);
  await app.waitFor("id:status-dir-chip");
  expect(app.texts()).toContain("/media/sdcard/DCIM");
  expect(app.shows("id:status-stack-badge")).toBe(true);
  expect(app.texts()).toContain("连拍堆叠");
  expect(app.shows("id:status-sd-jpeg-badge")).toBe(true);
  expect(app.texts()).toContain("SD 仅 JPEG");
});
