// 应用入口回归：壳体状态与 StateApi 命令往返。
import { expect, open, test } from "nsh/test";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

test("status bar reflects StateApi counts and selection commands", async () => {
  const app = await open("./App.tsx", WIDE);
  expect(app.texts()).toContain("共 0 项");
  expect(app.texts()).toContain("已选 0");
  expect(app.shows("id:status-counts")).toBe(true);
});

test("rail view switching keeps the grid bar and preview mode", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 2,
          selectedCount: 1,
          visible: 2,
          revision: 1,
        },
      },
    },
  } as any);
  expect(app.shows("id:filter-bar")).toBe(true);
  await app.press("id:rail-view-preview");
  await app.waitFor("id:preview-view");
  expect(app.shows("id:filter-bar")).toBe(false);
  await app.press("id:rail-view-grid");
  await app.waitFor("id:grid-view");
  expect(app.shows("id:filter-bar")).toBe(true);
});

test("preview rail button is disabled when directory is empty", async () => {
  const app = await open("./App.tsx", WIDE);
  expect(app.enabled("id:rail-view-preview")).toBe(false);
});

test("startup auto-scans settings.lastDirectory when currentDir is empty", async () => {
  const opened: string[] = [];
  let thumbsBuilt = 0;
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          currentDir: null,
          settings: {
            theme: "dark",
            density: "comfortable",
            filterGuard: "lock",
            includeSubdirectories: true,
            lastDirectory: "/tmp/pitta-last-dir",
          },
        },
        "TaskApi.openDirectory": (raw: string) => {
          opened.push(raw);
          return { ok: true, generation: 1 };
        },
        "TaskApi.buildThumbnails": () => {
          thumbsBuilt += 1;
          return { ok: true };
        },
      },
    },
  } as any);
  await app.wait(100);
  expect(opened.length).toBe(1);
  expect(JSON.parse(opened[0])).toEqual({ path: "/tmp/pitta-last-dir", recursive: true });
  expect(thumbsBuilt).toBe(1);
});

test("header button toggles the left dock open state", async () => {
  const app = await open("./App.tsx", WIDE);
  expect(app.shows("id:panel-left-explorer")).toBe(true);
  await app.press("id:header-toggle-left");
  await app.wait(60);
  expect(app.shows("id:panel-left-explorer")).toBe(false);
  await app.press("id:header-toggle-left");
  await app.wait(60);
  expect(app.shows("id:panel-left-explorer")).toBe(true);
});

test("task center opens from the status bar and closes with Esc", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:status-tasks");
  await app.waitFor("id:task-center");
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:task-center")).toBe(false);
});
