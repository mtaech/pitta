// 底栏任务与日志面板测试：空态、任务行内容与排序、活动任务进度、日志区消息。
// nsh test 的 modules 假体不覆盖宿主 native module 成员；任务历史用面板的测试注入接口提供。
import { expect, open, test } from "nsh/test";
import {
  LOG_LIMIT,
  clearConsoleLogs,
  elapsedText,
  handleConsoleEvent,
  normalizeHistory,
  consoleLogs,
  pushConsoleLog,
  readTaskHistory,
  sortTasksActiveFirst,
  type HistoryTask,
} from "./src/shell/panels/ConsolePanel";

const NOW = 1700000000000;

const RUNNING: HistoryTask = { key: "export", generation: 3, running: true, done: 2, total: 5, current: "IMG_0003.jpg", fraction: 0.4, state: "running", startedAt: NOW - 4200 };
const DONE: HistoryTask = { key: "scan", generation: 2, running: false, done: 12, total: 12, current: null, fraction: 1, state: "succeeded", startedAt: NOW - 60000, finishedAt: NOW - 45000 };
const FAILED: HistoryTask = { key: "plugin_job:abc", generation: 1, running: false, done: 5, total: 5, current: "x", fraction: 1, state: "failed" };

test("history helpers normalize, sort and format elapsed", () => {
  expect(normalizeHistory(null)).toEqual([]);
  expect(normalizeHistory({ tasks: [RUNNING] })).toEqual([RUNNING]);
  expect(normalizeHistory({ tasks: "bad" })).toEqual([]);
  // 活动任务排最前，其余保持最近在前
  expect(sortTasksActiveFirst([DONE, RUNNING, FAILED]).map((t) => t.key)).toEqual(["export", "scan", "plugin_job:abc"]);
  expect(sortTasksActiveFirst([DONE, FAILED]).map((t) => t.key)).toEqual(["scan", "plugin_job:abc"]);
  expect(elapsedText(undefined, undefined)).toBeNull();
  expect(elapsedText(NaN as unknown as number, undefined)).toBeNull();
  expect(elapsedText(NOW - 4200, NOW)).toBe("4.2s");
  expect(elapsedText(NOW - 60000, NOW - 45000)).toBe("15.0s");
  expect(elapsedText(NOW - 90000, NOW - 5000)).toBe("1m25s");
  expect(elapsedText(NOW - 1000, NOW - 5000)).toBe("0.0s");
});

test("log helpers keep the most recent LOG_LIMIT entries", () => {
  clearConsoleLogs();
  expect(LOG_LIMIT).toBe(50);
  pushConsoleLog("第一条");
  pushConsoleLog("");
  for (let i = 0; i < LOG_LIMIT; i++) pushConsoleLog("m" + String(i));
  const logs = consoleLogs();
  expect(logs.length).toBe(LOG_LIMIT);
  expect(logs[0]).toBe("m0");
  expect(logs[LOG_LIMIT - 1]).toBe("m" + String(LOG_LIMIT - 1));
});

test("handleConsoleEvent collects status and toast texts", () => {
  clearConsoleLogs();
  handleConsoleEvent(null);
  handleConsoleEvent({ notices: { status: "加载完成", toasts: ["导出完成"] } });
  expect(consoleLogs()).toEqual(["加载完成", "导出完成"]);
  handleConsoleEvent({ notices: { toasts: ["第二张"] } });
  expect(consoleLogs()).toEqual(["加载完成", "导出完成", "第二张"]);
  clearConsoleLogs();
  expect(consoleLogs()).toEqual([]);
});

test("panel shows empty states when history is missing", async () => {
  const app = await open("./console-empty-app.tsx", { width: 360, height: 200, platform: "linux" as const });
  expect(app.shows("id:panel-console")).toBe(true);
  expect(app.shows("id:console-task-empty")).toBe(true);
  expect(app.shows("id:console-log-empty")).toBe(true);
  expect(app.texts()).toContain("暂无任务");
  expect(app.texts()).toContain("暂无日志");
});

test("panel lists history rows with name, state, progress, current and elapsed", async () => {
  const app = await open("./console-story.tsx", { width: 360, height: 260, platform: "linux" as const });
  expect(app.shows("id:panel-console")).toBe(true);
  expect(app.shows("id:console-task-empty")).toBe(false);
  expect(app.shows("id:console-task-export")).toBe(true);
  expect(app.shows("id:console-task-scan")).toBe(true);
  expect(app.shows("id:console-task-plugin_job:abc")).toBe(true);
  expect(app.texts()).toContain("照片导出");
  expect(app.texts()).toContain("目录扫描");
  expect(app.texts()).toContain("插件任务 abc");
  expect(app.texts()).toContain("进行中");
  expect(app.texts()).toContain("已完成");
  expect(app.texts()).toContain("失败");
  expect(app.texts()).toContain("2/5");
  expect(app.texts()).toContain("12/12");
  expect(app.shows("id:console-task-current-export")).toBe(true);
  expect(app.texts()).toContain("IMG_0003.jpg");
  expect(app.texts()).toContain("无当前项");
  expect(app.shows("id:console-task-elapsed-scan")).toBe(true);
});

test("active task shows a progress bar", async () => {
  const app = await open("./console-story.tsx", { width: 360, height: 260, platform: "linux" as const });
  expect(app.shows("id:console-task-bar-export")).toBe(true);
  expect(app.shows("id:console-task-bar-fill-export")).toBe(true);
});

test("log area shows status messages from state events", async () => {
  const app = await open("./console-story.tsx", { width: 360, height: 260, platform: "linux" as const });
  expect(app.shows("id:console-log")).toBe(false);
  await app.press("id:emit-status");
  await app.wait(150);
  expect(app.shows("id:console-log")).toBe(true);
  expect(app.shows("id:console-log-empty")).toBe(false);
  expect(app.texts()).toContain("加载完成");
});

test("readTaskHistory handles live TaskApi.history() cleanly", () => {
  const tasks = readTaskHistory();
  expect(Array.isArray(tasks)).toBe(true);
});
