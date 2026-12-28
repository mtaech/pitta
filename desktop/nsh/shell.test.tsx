import { expect, open, test } from "nsh/test";
import {
  clearRecentCommands,
  matchesPinyin,
  pinyinInitials,
  recentCommandIds,
  recordRecentCommand,
} from "./src/shell/zones/CommandPalette";

type ViewNode = { type: string; testID?: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: ViewNode[] };

function flatten(nodes: ViewNode[], out: ViewNode[] = []): ViewNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

test("shell renders streamlined three-column layout with desktop menu bar and fits 1366x768", async () => {
  const app = await open("./App.tsx", WIDE);
  const all = flatten(app.layoutTree() as ViewNode[]);
  const bad = all.filter((n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped));
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);
  const ids = all.map((n) => n.testID).filter(Boolean);
  expect(app.shows("id:titlebar")).toBe(false);
  expect(app.shows("id:activity-rail")).toBe(false);
  expect(app.shows("id:tool-stripe")).toBe(false);
  expect(app.shows("id:header-more")).toBe(false);
  const menuBar = all.find((n) => n.testID === "menu-bar");
  const header = all.find((n) => n.testID === "header");
  expect(menuBar).toBeDefined();
  expect(header).toBeDefined();
  expect(Math.abs(menuBar!.frame.y)).toBeLessThanOrEqual(0.5);
  expect(Math.abs(header!.frame.y - (menuBar!.frame.y + menuBar!.frame.height))).toBeLessThanOrEqual(1);
  for (const id of [
    "menu-bar",
    "menu-file",
    "menu-view",
    "menu-recognize",
    "menu-birding",
    "menu-tools",
    "header",
    "header-view-switcher",
    "dock-area",
    "dock-header-right",
    "filter-bar",
    "action-bar",
    "status-bar",
    "stripe-bottom",
  ]) {
    expect(ids).toContain(id);
  }
  // 校验顶层菜单严格按 文件 < 视图 < 识别 < 观鸟 < 工具 排列
  const menuOrder = ["menu-file", "menu-view", "menu-recognize", "menu-birding", "menu-tools"].map(
    (id) => all.find((n) => n.testID === id)!.frame.x,
  );
  for (let i = 1; i < menuOrder.length; i += 1) {
    expect(menuOrder[i]).toBeGreaterThan(menuOrder[i - 1]);
  }
});

test("shell fits 1024x600 minimum window without horizontal overflow", async () => {
  const app = await open("./App.tsx", { width: 1024, height: 600, platform: "linux" });
  const all = flatten(app.layoutTree() as ViewNode[]);
  const overflow = all.filter((n) => !n.hidden && n.frame.x + n.frame.width > 1024.5);
  expect(overflow.map((n) => n.testID ?? n.type)).toEqual([]);
});

import { layoutForView } from "./src/shell/Shell";
import { defaultLayoutPrefs, layoutFromPrefs } from "./src/shell/state";

test("activity rail switches the view mode through StateApi", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
        },
      },
    },
  } as any);
  await app.press("id:rail-view-preview");
  await app.waitFor("id:preview-view");
  await app.press("id:rail-view-grid");
  await app.waitFor("id:grid-view");
});

test("layoutForView preserves existing dock activeIndex across center view switches", () => {
  const prefs = defaultLayoutPrefs();
  const base = layoutFromPrefs(prefs);
  const custom = {
    ...base,
    left: { ...base.left!, layout: { type: "tabs" as const, panels: ["left-explorer", "left-batch"], activeIndex: 1 } },
    right: { ...base.right!, layout: { type: "tabs" as const, panels: ["info", "adjust", "save", "review"], activeIndex: 2 } },
  };
  const next = layoutForView("preview", prefs, custom);
  expect(next.left?.layout.type === "tabs" ? next.left.layout.activeIndex : -1).toBe(1);
  expect(next.right?.layout.type === "tabs" ? next.right.layout.activeIndex : -1).toBe(2);
  expect(next.center.type === "tabs" ? next.center.panels : []).toEqual(["preview"]);
});

test("Ctrl+K opens the command palette, clearing query keeps it open, and Esc closes it", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "x");
  await app.clear("id:command-palette-command");
  await app.wait(80);
  expect(app.shows("id:command-palette")).toBe(true);
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:command-palette")).toBe(false);
});

test("header back and up invoke TaskApi history navigation when enabled", async () => {
  const navCalls: string[] = [];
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
          currentDir: "/tmp/a/b",
          canGoBack: true,
          canGoUp: true,
          lightsOut: "dim",
        },
        "TaskApi.navigateBack": () => {
          navCalls.push("back");
          return { ok: true };
        },
        "TaskApi.navigateUp": () => {
          navCalls.push("up");
          return { ok: true };
        },
      },
    },
  } as any);
  await app.waitFor("id:shell-chrome-top", { timeout: 5000 });
  await app.press("id:header-back");
  await app.press("id:header-up");
  await app.wait(100);
  expect(navCalls).toEqual(["back", "up"]);
});

test("header dock toggles open and close left and right docks and inspector tabs switch panels", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.waitFor("id:panel-left-explorer", { timeout: 5000 });
  await app.press("id:header-toggle-left");
  await app.wait(100);
  expect(app.shows("id:panel-left-explorer")).toBe(false);
  await app.press("id:header-toggle-left");
  await app.waitFor("id:panel-left-explorer", { timeout: 5000 });

  await app.waitFor("id:panel-info", { timeout: 5000 });
  // 图库下右侧栏仅显示「信息 | 校核」，不显示「调整/降噪/保存」
  expect(app.shows("id:stripe-info")).toBe(true);
  expect(app.shows("id:stripe-review")).toBe(true);
  expect(app.shows("id:stripe-adjust")).toBe(false);
  expect(app.shows("id:stripe-denoise")).toBe(false);
  expect(app.shows("id:stripe-save")).toBe(false);

  await app.press("id:stripe-review");
  await app.waitFor("id:panel-review", { timeout: 5000 });
  await app.press("id:stripe-info");
  await app.waitFor("id:panel-info", { timeout: 5000 });
  await app.press("id:header-toggle-right");
  await app.wait(100);
  expect(app.shows("id:panel-info")).toBe(false);
  await app.press("id:header-toggle-right");
  await app.waitFor("id:panel-info", { timeout: 5000 });

  // 切到名录 / 足迹时自动收起左右侧栏，切回图库自动恢复
  await app.press("id:rail-view-species");
  await app.wait(100);
  expect(app.shows("id:panel-left-explorer")).toBe(false);
  expect(app.shows("id:panel-info")).toBe(false);
  expect(app.shows("id:stripe-adjust")).toBe(false);

  await app.press("id:rail-view-map");
  await app.wait(100);
  expect(app.shows("id:panel-left-explorer")).toBe(false);
  expect(app.shows("id:panel-info")).toBe(false);

  await app.press("id:rail-view-grid");
  await app.waitFor("id:panel-left-explorer", { timeout: 5000 });
  await app.waitFor("id:panel-info", { timeout: 5000 });
  expect(app.shows("id:stripe-adjust")).toBe(false);
});

test("Shell conditionally renders TitleBar when clientTitleBar is true", async () => {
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
          clientTitleBar: true,
        },
      },
    },
  } as any);
  await app.waitFor("id:titlebar", { timeout: 5000 });
  expect(app.shows("id:titlebar-title")).toBe(true);
  expect(app.shows("id:titlebar-toggle-left")).toBe(true);
  expect(app.shows("id:titlebar-toggle-right")).toBe(true);
  expect(app.shows("id:titlebar-toggle-client")).toBe(true);
  expect(app.shows("id:titlebar-minimize")).toBe(true);
  expect(app.shows("id:titlebar-maximize")).toBe(true);
  expect(app.shows("id:titlebar-close")).toBe(true);
});

test("CommandPalette pinyin initials matching and recent command pinning", () => {
  expect(pinyinInitials("任务中心")).toBe("rwzx");
  expect(pinyinInitials("幻灯片放映")).toBe("hdpfy");
  expect(matchesPinyin("任务中心", "rwzx")).toBe(true);
  expect(matchesPinyin("任务中心", "任务")).toBe(true);
  expect(matchesPinyin("任务中心", "xyz")).toBe(false);

  clearRecentCommands();
  recordRecentCommand("OpenSettings");
  recordRecentCommand("ToggleTaskCenter");
  recordRecentCommand("OpenSettings");
  expect(recentCommandIds()).toEqual(["OpenSettings", "ToggleTaskCenter"]);
  clearRecentCommands();
});

test("shell chrome reacts to dark/light colorScheme switch", async () => {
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
          settings: {
            theme: "system",
            density: "comfortable",
            filterGuard: "lock",
          },
        },
      },
    },
  } as any);
  const ids = ["header", "action-bar", "dock-header-right", "status-bar"];

  await app.setColorScheme("dark");
  await app.wait(60);
  const darkColors = Object.fromEntries(ids.map((id) => [id, app.viewStyle("id:" + id)?.backgroundColor]));

  await app.setColorScheme("light");
  await app.wait(60);
  const lightColors = Object.fromEntries(ids.map((id) => [id, app.viewStyle("id:" + id)?.backgroundColor]));

  for (const id of ids) {
    expect(darkColors[id]).toBeDefined();
    expect(lightColors[id]).toBeDefined();
    expect(lightColors[id]).not.toBe(darkColors[id]);
  }
});
