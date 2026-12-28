// 重扫回归冒烟（对应 GPUI rescan_smoke.rs）：
// 覆盖：递归扫描记忆、F5 重扫、失踪文件剔除、空顶层子目录自动递归兜底、可移动设备 skipRaw 回归。
// 纯 TS 侧无 fs 模块，使用仓库只读样例目录 + TaskApi.exportFolder 构造真实临时素材目录，不触碰 ~/.config。
import { afterAll, expect, open, test } from "nsh/test";
import { StateApi, TaskApi } from "pitta-native";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";
const FIXTURE_NAMES = [
  "sample-0.jpg",
  "sample-1.jpg",
  "sample-2.jpg",
  "sample-3.jpg",
  "sample-4.jpg",
  "sample-5.jpg",
];

type ItemsPage = {
  items: Array<{ index: number; name: string; path: string; size?: number }>;
  total: number;
  offset: number;
  limit: number;
};

type OpenDirResult = {
  ok: boolean;
  generation?: number;
  recursive?: boolean;
  skipRaw?: boolean;
  error?: string;
};

type RescanResult = {
  ok: boolean;
  generation?: number;
  recursive?: boolean;
  skipRaw?: boolean;
  error?: string;
};

const RUN_ID = Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 8);
const TEMP_ROOT = "/tmp/pitta-smoke-rescan-" + RUN_ID;
const TEMP_SUB = TEMP_ROOT + "/sub";
const TEMP_MOVED_OUT = "/tmp/pitta-smoke-rescan-moved-" + RUN_ID;
const TEMP_EMPTY_TOP = "/tmp/pitta-smoke-rescan-empty-" + RUN_ID;
const TEMP_EMPTY_NESTED = TEMP_EMPTY_TOP + "/DCIM/100_CANON";

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForScanIdleAndItems(predicate: (items: ItemsPage) => boolean, timeoutMs = 15000): Promise<ItemsPage> {
  const deadline = Date.now() + timeoutMs;
  let last = StateApi.items(0, 100) as ItemsPage;
  while (Date.now() < deadline) {
    TaskApi.drainCommits();
    const tasks = TaskApi.tasks() as { active?: Array<{ key?: string; running?: boolean }> };
    const scanning = Array.isArray(tasks.active) && tasks.active.some((t) => t.key === "scan" && t.running);
    last = StateApi.items(0, 100) as ItemsPage;
    if (!scanning && predicate(last)) return last;
    await sleep(40);
  }
  TaskApi.drainCommits();
  return StateApi.items(0, 100) as ItemsPage;
}

async function waitForActiveIdle(timeoutMs = 15000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    TaskApi.drainCommits();
    const tasks = TaskApi.tasks() as { active?: Array<{ running?: boolean }> };
    const running = Array.isArray(tasks.active) && tasks.active.some((t) => t.running);
    if (!running) return;
    await sleep(40);
  }
}

async function openAndWait(
  path: string,
  opts: { recursive?: boolean; skipRaw?: boolean },
  predicate: (page: ItemsPage) => boolean,
): Promise<{ result: OpenDirResult; page: ItemsPage }> {
  const result = TaskApi.openDirectory(JSON.stringify({ path, ...opts })) as OpenDirResult;
  const page = await waitForScanIdleAndItems(predicate);
  return { result, page };
}

async function exportOneFixtureTo(dest: string, template: string, index: number): Promise<void> {
  const opened = await openAndWait(FIXTURE_DIR, { recursive: false }, (p) => p.total === FIXTURE_NAMES.length);
  expect(opened.result.ok).toBe(true);
  StateApi.dispatch(JSON.stringify({ kind: "SelectSingle", index }));
  const exp = TaskApi.exportFolder(
    JSON.stringify({ dest, scope: "selected", format: "jpeg", quality: 80, template }),
  ) as { ok?: boolean; error?: string };
  expect(exp.ok).toBe(true);
  await waitForActiveIdle();
}

function itemNames(page: ItemsPage): string[] {
  return page.items.map((it) => it.name).sort();
}

afterAll(() => {
  TaskApi.closeDirectory();
});

test("rescan setup builds real temp directory with top-level and nested JPEGs", async () => {
  await exportOneFixtureTo(TEMP_ROOT, "top", 0);
  await exportOneFixtureTo(TEMP_SUB, "inner", 1);
  await exportOneFixtureTo(TEMP_EMPTY_NESTED, "card", 2);

  // 非递归：仅顶层 top.jpg
  const single = await openAndWait(TEMP_ROOT, { recursive: false }, (p) => p.total === 1);
  expect(single.result.ok).toBe(true);
  expect(single.result.recursive).toBe(false);
  expect(itemNames(single.page)).toEqual(["top.jpg"]);

  // 显式递归：top.jpg + sub/inner.jpg
  const rec = await openAndWait(TEMP_ROOT, { recursive: true }, (p) => p.total === 2);
  expect(rec.result.ok).toBe(true);
  expect(rec.result.recursive).toBe(true);
  expect(itemNames(rec.page)).toEqual(["inner.jpg", "top.jpg"]);
});

test("rescan prunes file removed from scanned directory and restores when returned", async () => {
  const rec = await openAndWait(TEMP_ROOT, { recursive: true }, (p) => p.total === 2);
  expect(itemNames(rec.page)).toEqual(["inner.jpg", "top.jpg"]);

  const topIdx = rec.page.items.findIndex((it) => it.name === "top.jpg");
  expect(topIdx).toBeGreaterThanOrEqual(0);
  StateApi.dispatch(JSON.stringify({ kind: "SelectSingle", index: topIdx }));

  // 用 moveSelected 将 top.jpg 移出根目录（避免污染系统回收站）
  const moved = TaskApi.moveSelected(JSON.stringify({ dest: TEMP_MOVED_OUT, onConflict: "overwrite" })) as {
    ok?: boolean;
  };
  expect(moved.ok).toBe(true);
  await waitForActiveIdle();

  // 重新递归扫描：失踪的 top.jpg 被剔除，只剩 sub/inner.jpg
  const afterRemove = await openAndWait(TEMP_ROOT, { recursive: true }, (p) => p.total === 1);
  expect(itemNames(afterRemove.page)).toEqual(["inner.jpg"]);

  // 将 top.jpg 移回原目录并重扫确认恢复
  const backOpen = await openAndWait(TEMP_MOVED_OUT, { recursive: false }, (p) => p.total === 1);
  expect(itemNames(backOpen.page)).toEqual(["top.jpg"]);
  StateApi.dispatch(JSON.stringify({ kind: "SelectSingle", index: 0 }));
  const movedBack = TaskApi.moveSelected(JSON.stringify({ dest: TEMP_ROOT, onConflict: "overwrite" })) as {
    ok?: boolean;
  };
  expect(movedBack.ok).toBe(true);
  await waitForActiveIdle();

  const restored = await openAndWait(TEMP_ROOT, { recursive: true }, (p) => p.total === 2);
  expect(itemNames(restored.page)).toEqual(["inner.jpg", "top.jpg"]);
});

test("TaskApi.rescan preserves recursive mode from openDirectory", async () => {
  const single = await openAndWait(TEMP_ROOT, { recursive: false }, (p) => p.total === 1);
  expect(single.result.recursive).toBe(false);
  expect(itemNames(single.page)).toEqual(["top.jpg"]);

  const singleRescan = TaskApi.rescan() as RescanResult;
  expect(singleRescan.ok).toBe(true);
  // 回归断言：rescan 必须记忆 openDirectory 时的 recursive=false
  expect(singleRescan.recursive).toBe(false);
  const afterSingleRescan = await waitForScanIdleAndItems((p) => p.total === 1, 5000);
  expect(itemNames(afterSingleRescan)).toEqual(["top.jpg"]);

  const rec = await openAndWait(TEMP_ROOT, { recursive: true }, (p) => p.total === 2);
  expect(rec.result.recursive).toBe(true);
  expect(itemNames(rec.page)).toEqual(["inner.jpg", "top.jpg"]);

  const rescanRes = TaskApi.rescan() as RescanResult;
  expect(rescanRes.ok).toBe(true);
  // 回归断言：rescan 必须记忆 openDirectory 时的 recursive=true，不能退回单层
  expect(rescanRes.recursive).toBe(true);
  const afterRescan = await waitForScanIdleAndItems((p) => p.total === 2, 5000);
  expect(itemNames(afterRescan)).toEqual(["inner.jpg", "top.jpg"]);
});

test("opening directory with empty top-level auto-falls back to recursive scan", async () => {
  const opened = await openAndWait(TEMP_EMPTY_TOP, { recursive: false }, (p) => p.total >= 1);
  expect(opened.result.ok).toBe(true);
  // 回归断言：顶层无照片但子目录 DCIM/100_CANON/card.jpg 存在时应自动递归加载
  expect(itemNames(opened.page)).toContain("card.jpg");
});

test("removable media skipRaw: true is honored and preserved across TaskApi.rescan", async () => {
  const opened = await openAndWait(TEMP_ROOT, { recursive: true, skipRaw: true }, (p) => p.total === 2);
  expect(opened.result.ok).toBe(true);
  expect(opened.result.skipRaw).toBe(true);

  const rescanRes = TaskApi.rescan() as RescanResult;
  expect(rescanRes.ok).toBe(true);
  // 回归断言：rescan 必须保持可移动设备的 skipRaw=true 语义
  expect(rescanRes.skipRaw).toBe(true);
  await waitForActiveIdle();
});

test("F5 rescan in app UI reloads current directory cleanly", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_DIR },
      "pitta-native": { "PluginApi.pickFolder": async () => ({ ok: true, cancelled: false, path: FIXTURE_DIR, name: "open-import-assets" }) },
    },
  } as any);
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  expect(app.texts()).toContain("共 6 项");
  await app.keyboard.press("f5");
  await app.wait(400);
  await app.waitFor("id:grid-list", { timeout: 10000 });
  expect(app.texts()).toContain("共 6 项");
});
