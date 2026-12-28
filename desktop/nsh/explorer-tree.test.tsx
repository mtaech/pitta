// 左栏「当前目录」锚定多级目录树与零位移/零重排回归测试：
// 覆盖：treeRoot 锚定不跳顶、父目录与兄弟目录不消失、独立展开/折叠箭头与叶子文件夹图标区分、
// 点击子目录与点击「最近打开」不污染/不重排 recent_dirs、Header 上级/返回外部导航与 /a/bc 前缀陷阱、行高与边框零几何抖动。
import { afterAll, beforeAll, expect, open, test } from "nsh/test";
import { StateApi, TaskApi } from "pitta-native";
import type { Directories } from "./src/shell/panels/LeftExplorerPanel";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";

type ItemsPage = {
  items: Array<{ index: number; name: string; path: string }>;
  total: number;
};

type ListSubdirsResponse = {
  ok: boolean;
  path?: string;
  subdirs: Array<{ name: string; path: string; hasSubdirs?: boolean }>;
};

const RUN_ID = Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 8);
const TEMP_BASE = "/tmp/pitta-explorer-tree-" + RUN_ID;
const ARCHIVE_DIR = TEMP_BASE + "/Archive";
const BIRD_DIR = ARCHIVE_DIR + "/Bird";
const DIR_1212 = BIRD_DIR + "/2026-12-12";
const DIR_HOME = DIR_1212 + "/home";
const DIR_HIDDEN = DIR_1212 + "/.hidden_cache";
const DIR_1213 = BIRD_DIR + "/2026-12-13";
const BIRD_EXTRA_DIR = ARCHIVE_DIR + "/Bird-extra";
const OTHER_ALBUM = TEMP_BASE + "/OtherAlbum";

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForActiveIdle(timeoutMs = 15000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    TaskApi.drainCommits();
    const tasks = TaskApi.tasks() as { active?: Array<{ running?: boolean }> };
    const running = Array.isArray(tasks.active) && tasks.active.some((t) => t.running);
    if (!running) return;
    await sleep(30);
  }
}

async function waitForFixtureReady(timeoutMs = 15000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    TaskApi.drainCommits();
    const tasks = TaskApi.tasks() as { active?: Array<{ key?: string; running?: boolean }> };
    const scanning = Array.isArray(tasks.active) && tasks.active.some((t) => t.key === "scan" && t.running);
    const page = StateApi.items(0, 20) as ItemsPage;
    if (!scanning && page.total >= 6) return;
    await sleep(30);
  }
}

async function seedPhotoIn(dest: string, template: string, fixtureIndex = 0): Promise<void> {
  const opened = TaskApi.openDirectory(JSON.stringify({ path: FIXTURE_DIR, recursive: false })) as { ok?: boolean };
  expect(opened.ok).toBe(true);
  await waitForFixtureReady();
  StateApi.dispatch(JSON.stringify({ kind: "SelectSingle", index: fixtureIndex }));
  const exported = TaskApi.exportFolder(
    JSON.stringify({ dest, scope: "selected", format: "jpeg", quality: 80, template }),
  ) as { ok?: boolean };
  expect(exported.ok).toBe(true);
  await waitForActiveIdle();
}

beforeAll(async () => {
  await seedPhotoIn(ARCHIVE_DIR, "archive-root", 0);
  await seedPhotoIn(BIRD_DIR, "bird-root", 0);
  await seedPhotoIn(DIR_1212, "day-1212", 1);
  await seedPhotoIn(DIR_HOME, "nested-home", 2);
  await seedPhotoIn(DIR_HIDDEN, "hidden-dot", 3);
  await seedPhotoIn(DIR_1213, "day-1213", 4);
  await seedPhotoIn(BIRD_EXTRA_DIR, "bird-extra", 5);
  await seedPhotoIn(OTHER_ALBUM, "other-album", 0);
  TaskApi.closeDirectory();
}, 45000);

afterAll(() => {
  TaskApi.closeDirectory();
});

test("StateApi.listSubdirs exposes hasSubdirs skipping dot-folders and TaskApi.openDirectory honors recordRecent:false", async () => {
  const api = StateApi as unknown as {
    listSubdirs?: (path: string) => ListSubdirsResponse;
    directories: () => Directories;
  };
  expect(typeof api.listSubdirs).toBe("function");

  const birdList = api.listSubdirs!(BIRD_DIR);
  expect(birdList.ok).toBe(true);
  expect(birdList.path).toBe(BIRD_DIR);
  expect(birdList.subdirs).toEqual([
    { name: "2026-12-12", path: DIR_1212, hasSubdirs: true },
    { name: "2026-12-13", path: DIR_1213, hasSubdirs: false },
  ]);

  // .hidden_cache 必须被跳过，仅返回可见子目录 home（叶子 hasSubdirs: false）
  const sub1212 = api.listSubdirs!(DIR_1212);
  expect(sub1212.ok).toBe(true);
  expect(sub1212.subdirs).toEqual([{ name: "home", path: DIR_HOME, hasSubdirs: false }]);

  const leaf1213 = api.listSubdirs!(DIR_1213);
  expect(leaf1213.ok).toBe(true);
  expect(leaf1213.subdirs).toEqual([]);

  const missing = api.listSubdirs!(TEMP_BASE + "/does-not-exist");
  expect(missing.ok).toBe(false);
  expect(missing.subdirs).toEqual([]);

  // 验证 recordRecent 默认 true 与显式 false
  TaskApi.openDirectory(JSON.stringify({ path: OTHER_ALBUM, recursive: false }));
  await waitForActiveIdle();
  TaskApi.openDirectory(JSON.stringify({ path: BIRD_DIR, recursive: false }));
  await waitForActiveIdle();

  const beforeDirs = api.directories();
  expect(beforeDirs.subdirs).toEqual([
    { name: "2026-12-12", path: DIR_1212, hasSubdirs: true },
    { name: "2026-12-13", path: DIR_1213, hasSubdirs: false },
  ]);
  const recentsBefore = beforeDirs.recents.map((r) => r.path);
  const birdIdx = recentsBefore.indexOf(BIRD_DIR);
  const otherIdx = recentsBefore.indexOf(OTHER_ALBUM);
  expect(birdIdx).toBe(0);
  expect(otherIdx).toBeGreaterThan(birdIdx);

  // 打开子目录且 recordRecent: false —— currentDir 更新，但 recent_dirs 绝不插入子目录也不打乱顺序
  TaskApi.openDirectory(JSON.stringify({ path: DIR_1212, recursive: false, recordRecent: false }));
  await waitForActiveIdle();
  const afterChild = api.directories();
  expect(afterChild.currentDir).toBe(DIR_1212);
  expect(afterChild.recents.map((r) => r.path)).toEqual(recentsBefore);

  // 点击已有最近记录且 recordRecent: false —— currentDir 切换到 OTHER_ALBUM，但顺序保持原位不跳到第 0 行
  TaskApi.openDirectory(JSON.stringify({ path: OTHER_ALBUM, recursive: false, recordRecent: false }));
  await waitForActiveIdle();
  const afterRecentClick = api.directories();
  expect(afterRecentClick.currentDir).toBe(OTHER_ALBUM);
  expect(afterRecentClick.recents.map((r) => r.path)).toEqual(recentsBefore);
});

test("anchored tree keeps Bird and siblings stationary on child/grandchild clicks, separates chevron toggle from openDirectory, and has zero geometry jitter", async () => {
  let nextPick = OTHER_ALBUM;
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => nextPick },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({
          ok: true,
          cancelled: false,
          path: nextPick,
          name: nextPick.split("/").pop() ?? "folder",
        }),
      },
    },
  } as any);

  await app.waitFor("id:left-open-folder");
  // 先打开 OtherAlbum，再打开 Bird，使「最近打开」包含 [Bird, OtherAlbum]
  await app.press("id:left-open-folder");
  await app.waitFor("id:left-current-dir");
  nextPick = BIRD_DIR;
  await app.press("id:left-open-folder");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("").includes("Bird"));

  // 1. 初始锚定树：Bird 为根，2026-12-12 有独立展开箭头，叶子 2026-12-13 无假箭头
  expect(app.accessibility("id:left-current-dir")?.selected).toBe(true);
  expect(app.shows("id:left-tree-toggle-" + BIRD_DIR)).toBe(true);
  expect(app.shows("id:left-subdir-" + DIR_1212)).toBe(true);
  expect(app.shows("id:left-tree-toggle-" + DIR_1212)).toBe(true);
  expect(app.shows("id:left-subdir-" + DIR_1213)).toBe(true);
  expect(app.shows("id:left-tree-toggle-" + DIR_1213)).toBe(false);

  const rootBefore = app.layout("id:left-current-dir")!;
  const sub1212Before = app.layout("id:left-subdir-" + DIR_1212)!;
  const sub1213Before = app.layout("id:left-subdir-" + DIR_1213)!;
  expect(rootBefore).not.toBeNull();
  expect(sub1212Before).not.toBeNull();
  expect(sub1213Before).not.toBeNull();

  // 2. 仅点击 2026-12-12 的展开箭头：原地展开出 home，绝不改变 currentDir（Bird 保持选中）
  await app.press("id:left-tree-toggle-" + DIR_1212);
  await app.waitFor("id:left-subdir-" + DIR_HOME);
  expect(app.accessibility("id:left-current-dir")?.selected).toBe(true);
  expect(app.accessibility("id:left-subdir-" + DIR_1212)?.selected).toBe(false);
  expect(app.shows("id:left-tree-toggle-" + DIR_HOME)).toBe(false);
  const homeLayout = app.layout("id:left-subdir-" + DIR_HOME)!;
  expect(homeLayout.x).toBeGreaterThan(sub1212Before.x);

  // 再点一次箭头原地收起，Bird 与兄弟 2026-12-13 纹丝不动
  await app.press("id:left-tree-toggle-" + DIR_1212);
  await app.waitUntil(() => !app.shows("id:left-subdir-" + DIR_HOME));
  expect(app.accessibility("id:left-current-dir")?.selected).toBe(true);
  expect(app.layout("id:left-current-dir")!.y).toBe(rootBefore.y);
  expect(app.layout("id:left-subdir-" + DIR_1212)!.y).toBe(sub1212Before.y);
  expect(app.layout("id:left-subdir-" + DIR_1213)!.y).toBe(sub1213Before.y);

  // 3. 点击子文件夹 2026-12-12：Bird 绝不消失、不跳顶，兄弟 2026-12-13 仍在，最近打开不新增子目录
  await app.press("id:left-subdir-" + DIR_1212);
  await app.waitUntil(() => app.accessibility("id:left-subdir-" + DIR_1212)?.selected === true);
  expect(app.texts("id:left-current-dir").join("")).toContain("Bird");
  expect(app.accessibility("id:left-current-dir")?.selected).toBe(false);
  expect(app.shows("id:left-subdir-" + DIR_1213)).toBe(true);
  expect(app.shows("id:left-subdir-" + DIR_HOME)).toBe(true);
  expect(app.shows("id:left-recent-" + DIR_1212)).toBe(false);

  // 几何零抖动校验：点击选中前后，Bird 与 2026-12-12 的 y 坐标与高度 0px 偏移
  const rootAfterClick = app.layout("id:left-current-dir")!;
  const sub1212AfterClick = app.layout("id:left-subdir-" + DIR_1212)!;
  expect(rootAfterClick.y).toBe(rootBefore.y);
  expect(rootAfterClick.height).toBe(rootBefore.height);
  expect(sub1212AfterClick.y).toBe(sub1212Before.y);
  expect(sub1212AfterClick.height).toBe(sub1212Before.height);

  // 4. 继续点击孙级叶子文件夹 home：Bird、2026-12-12、home、2026-12-13 全部保持原位，扫描产生 .pt 后叶子仍无假箭头
  await app.press("id:left-subdir-" + DIR_HOME);
  await app.waitUntil(() => app.accessibility("id:left-subdir-" + DIR_HOME)?.selected === true);
  expect(app.texts("id:left-current-dir").join("")).toContain("Bird");
  expect(app.shows("id:left-subdir-" + DIR_1212)).toBe(true);
  expect(app.shows("id:left-subdir-" + DIR_1213)).toBe(true);
  expect(app.accessibility("id:left-subdir-" + DIR_1212)?.selected).toBe(false);
  await app.wait(150);
  expect(app.shows("id:left-tree-toggle-" + DIR_HOME)).toBe(false);
  expect(app.shows("id:left-recent-" + DIR_HOME)).toBe(false);
});

test("Header 上级/返回 keeps treeRoot inside subtree, updates cleanly outside, and avoids /a/bc prefix collision", async () => {
  let nextPick = BIRD_EXTRA_DIR;
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => nextPick },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({
          ok: true,
          cancelled: false,
          path: nextPick,
          name: nextPick.split("/").pop() ?? "folder",
        }),
      },
    },
  } as any);

  await app.waitFor("id:left-open-folder");
  // 先打开 Bird-extra，再打开 Bird（测试 /Archive/Bird vs /Archive/Bird-extra 严格路径段前缀判断）
  await app.press("id:left-open-folder");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("").includes("Bird-extra"));
  nextPick = BIRD_DIR;
  await app.press("id:left-open-folder");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "Bird");

  // 用 Header「返回」退回 Bird-extra：尽管字符串以 Bird 开头，但不是 Bird 的子目录，treeRoot 必须切换为 Bird-extra
  await app.press("id:header-back");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("").includes("Bird-extra"));

  // 重新打开 Bird，下钻到 2026-12-12 -> home
  await app.press("id:left-open-folder");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "Bird");
  await app.press("id:left-subdir-" + DIR_1212);
  await app.waitFor("id:left-subdir-" + DIR_HOME);
  await app.press("id:left-subdir-" + DIR_HOME);
  await app.waitUntil(() => app.accessibility("id:left-subdir-" + DIR_HOME)?.selected === true);

  // Header「上级」从 home -> 2026-12-12：仍在 Bird 内部，treeRoot 保持 Bird 不变
  await app.press("id:header-up");
  await app.waitUntil(() => app.accessibility("id:left-subdir-" + DIR_1212)?.selected === true);
  expect(app.texts("id:left-current-dir").join("")).toBe("Bird");

  // Header「上级」从 2026-12-12 -> Bird：等于 treeRoot，treeRoot 保持 Bird 不变且高亮根行
  await app.press("id:header-up");
  await app.waitUntil(() => app.accessibility("id:left-current-dir")?.selected === true);
  expect(app.texts("id:left-current-dir").join("")).toBe("Bird");

  // Header「上级」从 Bird -> Archive：移出 treeRoot，treeRoot 更新为 Archive，且原根 Bird 作为直接子目录保持展开
  await app.press("id:header-up");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "Archive");
  expect(app.shows("id:left-subdir-" + BIRD_DIR)).toBe(true);
  expect(app.shows("id:left-subdir-" + DIR_1212)).toBe(true);
});

test("clicking 最近打开 highlights row in-place without jumping to top, while 收藏目录 re-anchors treeRoot", async () => {
  let nextPick = OTHER_ALBUM;
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => nextPick },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({
          ok: true,
          cancelled: false,
          path: nextPick,
          name: nextPick.split("/").pop() ?? "folder",
        }),
      },
    },
  } as any);

  await app.waitFor("id:left-open-folder");
  await app.press("id:left-open-folder");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "OtherAlbum");
  nextPick = BIRD_DIR;
  await app.press("id:left-open-folder");
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "Bird");

  // 收藏 2026-12-13
  await app.press("id:left-fav-toggle-" + DIR_1213);
  await app.waitFor("id:left-favorite-" + DIR_1213);

  const recentBirdBefore = app.layout("id:left-recent-" + BIRD_DIR)!;
  const recentOtherBefore = app.layout("id:left-recent-" + OTHER_ALBUM)!;
  expect(recentBirdBefore.y).toBeLessThan(recentOtherBefore.y);

  // 点击「最近打开」第 2 行 OtherAlbum：原地高亮且绝不跳到第 1 行，同时当前目录树根更新为 OtherAlbum
  await app.press("id:left-recent-" + OTHER_ALBUM);
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "OtherAlbum");
  expect(app.accessibility("id:left-recent-" + OTHER_ALBUM)?.selected).toBe(true);
  const recentBirdAfter = app.layout("id:left-recent-" + BIRD_DIR)!;
  const recentOtherAfter = app.layout("id:left-recent-" + OTHER_ALBUM)!;
  expect(recentBirdAfter.y).toBeLessThan(recentOtherAfter.y);

  // 点击「收藏目录」中的 2026-12-13：当前目录树根切换为 2026-12-13 并记入最近打开
  await app.press("id:left-favorite-" + DIR_1213);
  await app.waitUntil(() => app.texts("id:left-current-dir").join("") === "2026-12-13");
  expect(app.accessibility("id:left-favorite-" + DIR_1213)?.selected).toBe(true);
  expect(app.shows("id:left-recent-" + DIR_1213)).toBe(true);
});

test("clicking already-selected folder does not trigger redundant TaskApi.openDirectory rescan", async () => {
  let openCalls = 0;
  const app = await open("./panels-entry.tsx", {
    width: 460,
    height: 600,
    platform: "linux" as const,
    modules: {
      "pitta-native": {
        "StateApi.directories": {
          currentDir: "/tmp/bird-static",
          subdirs: [{ name: "2026-12-12", path: "/tmp/bird-static/2026-12-12", hasSubdirs: false }],
          favorites: [],
          recents: [],
          removableDrives: [],
          smartCounts: { all: 0, pick: 0, review: 0, unrecognized: 0, lifer: 0, protected: 0, inFlight: 0 },
        },
        "TaskApi.openDirectory": () => {
          openCalls += 1;
          return { ok: true };
        },
      },
    },
  } as any);

  await app.waitFor("id:left-current-dir");
  await app.press("id:left-current-dir");
  await app.wait(60);
  expect(openCalls).toBe(0);

  await app.press("id:left-subdir-/tmp/bird-static/2026-12-12");
  await app.wait(60);
  expect(openCalls).toBe(1);
});
