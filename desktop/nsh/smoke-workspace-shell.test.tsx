// 冒烟移植：workspace_shell_smoke.rs
// 覆盖 1366x768 双栏全开零水平溢出、左/右/底停靠区开合保持兄弟尺寸、命令面板检索执行、任务中心与关灯模式循环。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { toggleDock } from "./src/shell/Shell";
import {
  defaultLayoutPrefs,
  isDockOpen,
  layoutFromPrefs,
  normalizeShell,
  prefsFromLayout,
  withDockOpen,
} from "./src/shell/state";

type ViewNode = {
  type: string;
  testID?: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: ViewNode[];
};

function flatten(nodes: ViewNode[], out: ViewNode[] = []): ViewNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

function dispatch(cmd: Record<string, unknown>): Record<string, unknown> {
  return StateApi.dispatch(JSON.stringify(cmd)) as Record<string, unknown>;
}

function readShell() {
  return normalizeShell(StateApi.shell() as Partial<Record<string, unknown>>);
}

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

test("default layout prefs match left 200px, right 268px open and bottom collapsed", () => {
  const prefs = defaultLayoutPrefs();
  expect(prefs.leftWidth).toBe(200);
  expect(prefs.rightWidth).toBe(268);
  expect(prefs.leftOpen).toBe(true);
  expect(prefs.rightOpen).toBe(true);
  expect(prefs.bottomOpen).toBe(false);

  const layout = layoutFromPrefs(prefs);
  expect(isDockOpen(layout, "left")).toBe(true);
  expect(isDockOpen(layout, "right")).toBe(true);
  expect(isDockOpen(layout, "bottom")).toBe(false);
  expect(layout.left?.size).toBe(200);
  expect(layout.right?.size).toBe(268);
});

test("1366x768 shell renders five zones with zero horizontal overflow and both docks open", async () => {
  const app = await open("./App.tsx", WIDE);
  const all = flatten(app.layoutTree() as ViewNode[]);
  const bad = all.filter(
    (n) =>
      !n.hidden &&
      (n.frame.x < -0.5 ||
        n.frame.y < -0.5 ||
        n.frame.x + n.frame.width > 1366.5 ||
        n.frame.y + n.frame.height > 768.5 ||
        n.clipped),
  );
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);

  const byId = new Map<string, ViewNode>();
  for (const n of all) {
    if (n.testID) byId.set(n.testID, n);
  }
  expect(app.shows("id:titlebar")).toBe(false);
  const menuBar = byId.get("menu-bar");
  const header = byId.get("header");
  expect(menuBar).toBeDefined();
  expect(header).toBeDefined();
  expect(Math.abs(menuBar!.frame.y)).toBeLessThanOrEqual(0.5);
  expect(Math.abs(header!.frame.y - (menuBar!.frame.y + menuBar!.frame.height))).toBeLessThanOrEqual(1);
  expect(byId.has("activity-rail")).toBe(false);
  expect(byId.has("tool-stripe")).toBe(false);
  expect(byId.has("header-more")).toBe(false);
  for (const id of [
    "menu-bar",
    "header",
    "header-view-switcher",
    "dock-area",
    "dock-header-right",
    "filter-bar",
    "action-bar",
    "status-bar",
    "stripe-bottom",
    "panel-left-explorer",
    "panel-info",
  ]) {
    expect(byId.has(id)).toBe(true);
  }
  // 校验左右栏默认宽度接近 200px / 268px（允许分隔线与边框 2px 误差）
  const leftW = byId.get("panel-left-explorer")!.frame.width;
  const rightW = byId.get("panel-info")!.frame.width;
  expect(Math.abs(leftW - 200)).toBeLessThanOrEqual(4);
  expect(Math.abs(rightW - 268)).toBeLessThanOrEqual(4);
});

test("toggleDock preserves sibling dock sizes and open states", () => {
  const basePrefs = defaultLayoutPrefs();
  const base = layoutFromPrefs(basePrefs);

  const afterBottomOpen = toggleDock(base, "bottom");
  expect(isDockOpen(afterBottomOpen, "bottom")).toBe(true);
  expect(isDockOpen(afterBottomOpen, "left")).toBe(true);
  expect(isDockOpen(afterBottomOpen, "right")).toBe(true);
  expect(afterBottomOpen.left?.size).toBe(base.left?.size);
  expect(afterBottomOpen.right?.size).toBe(base.right?.size);

  const afterBottomClose = toggleDock(afterBottomOpen, "bottom");
  expect(isDockOpen(afterBottomClose, "bottom")).toBe(false);
  expect(afterBottomClose.left?.size).toBe(base.left?.size);
  expect(afterBottomClose.right?.size).toBe(base.right?.size);

  const afterLeftClose = toggleDock(base, "left");
  expect(isDockOpen(afterLeftClose, "left")).toBe(false);
  expect(isDockOpen(afterLeftClose, "right")).toBe(true);
  expect(afterLeftClose.right?.size).toBe(base.right?.size);
  expect(afterLeftClose.bottom?.size).toBe(base.bottom?.size);

  const afterRightClose = withDockOpen(base, "right", false);
  expect(isDockOpen(afterRightClose, "right")).toBe(false);
  expect(prefsFromLayout(afterRightClose, basePrefs).leftWidth).toBe(200);
  expect(prefsFromLayout(afterRightClose, basePrefs).bottomHeight).toBe(basePrefs.bottomHeight);
});

test("left toggle, right tool stripe and bottom drawer toggles preserve sibling sizes in live shell", async () => {
  const app = await open("./App.tsx", WIDE);
  const frameOf = (id: string) => {
    const all = flatten(app.layoutTree() as ViewNode[]);
    return all.find((n) => n.testID === id)?.frame ?? null;
  };

  const leftBefore = frameOf("panel-left-explorer");
  const rightBefore = frameOf("panel-info");
  expect(leftBefore).not.toBeNull();
  expect(rightBefore).not.toBeNull();

  // 左栏折叠并重开
  await app.press("id:header-toggle-left");
  await app.wait(80);
  expect(app.shows("id:panel-left-explorer")).toBe(false);
  expect(Math.abs(frameOf("panel-info")!.width - rightBefore!.width)).toBeLessThanOrEqual(2);
  await app.press("id:header-toggle-left");
  await app.waitFor("id:panel-left-explorer");

  // 图库下右工具轨仅保留信息与校核，切换信息 -> 校核 -> 信息
  await app.press("id:stripe-review");
  await app.waitFor("id:panel-review");
  await app.press("id:stripe-info");
  await app.waitFor("id:panel-info");

  // 底部抽屉开关不影响左右栏宽度
  await app.press("id:stripe-bottom");
  await app.waitFor("id:panel-console");
  expect(Math.abs(frameOf("panel-left-explorer")!.width - leftBefore!.width)).toBeLessThanOrEqual(2);
  expect(Math.abs(frameOf("panel-info")!.width - rightBefore!.width)).toBeLessThanOrEqual(2);
  await app.press("id:stripe-bottom");
  await app.wait(80);
  expect(app.shows("id:panel-console")).toBe(false);
  expect(Math.abs(frameOf("panel-left-explorer")!.width - leftBefore!.width)).toBeLessThanOrEqual(2);
  expect(Math.abs(frameOf("panel-info")!.width - rightBefore!.width)).toBeLessThanOrEqual(2);
});

test("command palette opens, filters, executes action and closes", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "任务中心");
  await app.waitFor("id:command-row-ToggleTaskCenter");
  await app.keyboard.press("enter");
  await app.waitFor("id:task-center");
  expect(app.shows("id:command-palette")).toBe(false);
  expect(app.shows("id:task-center")).toBe(true);
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:task-center")).toBe(false);
});

test("task center displays concurrent tasks, progress and cancel availability", async () => {
  const app = await open("./status-task-app.tsx", WIDE);
  expect(app.texts()).toContain("活动任务 3");
  await app.press("id:status-tasks");
  await app.waitFor("id:task-center");
  expect(app.shows("id:task-row-scan")).toBe(true);
  expect(app.shows("id:task-row-thumb")).toBe(true);
  expect(app.texts()).toContain("目录扫描");
  expect(app.texts()).toContain("缩略图");
  expect(app.texts()).toContain("3/10");
  expect(app.texts()).toContain("当前项 a.jpg");
  expect(app.enabled("id:task-cancel-scan")).toBe(true);
  expect(app.enabled("id:task-cancel-plugin_job:abc")).toBe(false);
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:task-center")).toBe(false);
});

test("lights out cycles off -> dim -> blackout -> off via real StateApi and header button", async () => {
  dispatch({ kind: "SetLightsOut", mode: "off" });
  expect(readShell().lightsOut).toBe("off");

  expect(dispatch({ kind: "CycleLightsOut" }).ok).toBe(true);
  expect(readShell().lightsOut).toBe("dim");

  expect(dispatch({ kind: "CycleLightsOut" }).ok).toBe(true);
  expect(readShell().lightsOut).toBe("blackout");

  expect(dispatch({ kind: "CycleLightsOut" }).ok).toBe(true);
  expect(readShell().lightsOut).toBe("off");

  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: ["view"] };
        },
      },
    },
  } as any);
  await app.press("id:header-display");
  await app.waitFor("id:header-display-popover");
  await app.press("id:display-lights-dim");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetLightsOut", mode: "dim" });
});

test("command palette matches pinyin initials and console switches to spectrogram tab", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "rwzx");
  await app.waitFor("id:command-row-ToggleTaskCenter", { timeout: 3000 });
  await app.keyboard.press("escape");
  await app.wait(100);

  await app.press("id:stripe-bottom");
  await app.waitFor("id:panel-console", { timeout: 3000 });
  expect(app.shows("id:console-tabs")).toBe(true);
  await app.press("id:console-tabs-audio_spectrogram");
  await app.waitFor("id:console-spectrogram-pane", { timeout: 3000 });
  expect(app.shows("id:console-spectrogram-pane")).toBe(true);
  expect(app.texts()).toContain("声纹与媒体");
});
