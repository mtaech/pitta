// 右键上下文菜单测试：normalizeShell 解析、视口钳制、开合/禁用态渲染、点击与键盘交互、1366x768 与 1024x600 无溢出。
import { expect, open, test } from "nsh/test";
import { normalizeShell, type ContextMenuState } from "./src/shell/state";
import { CONTEXT_MENU_MARGIN, CONTEXT_MENU_WIDTH, clampContextMenuPosition } from "./src/shell/zones/ContextMenu";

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

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const MIN = { width: 1024, height: 600, platform: "linux" as const };

function sampleMenu(overrides: Partial<ContextMenuState> = {}): ContextMenuState {
  return {
    open: true,
    x: 120,
    y: 140,
    selected: 0,
    items: [
      { id: "open_preview", label: "在预览中打开", disabled: false },
      { id: "copy_path", label: "复制文件路径", disabled: false },
      { id: "disabled_action", label: "不可用操作", disabled: true },
      { id: "move_to_trash", label: "移至回收站", disabled: false },
    ],
    ...overrides,
  };
}

// nsh/test 中 modules 的函数替身会返回 Promise，静态值替身才会同步返回。
// 因此 StateApi.shell 使用静态对象替身，StateApi.dispatch 使用 spy 函数记录派发命令。
function makeMockModules(menu: ContextMenuState | null) {
  const calls: Record<string, unknown>[] = [];
  const shellValue = {
    photoCount: 1,
    selectedCount: 1,
    visible: 1,
    revision: 1,
    viewMode: "grid",
    contextMenu: menu,
    cropMode: false,
    cropDraft: null,
    settings: { theme: "dark", density: "comfortable", filterGuard: "lock" },
  };
  const dispatch = (raw: string) => {
    calls.push(JSON.parse(raw) as Record<string, unknown>);
    return { ok: true, revision: 2, domains: [] };
  };
  return {
    calls,
    modules: {
      "pitta-native": {
        "StateApi.shell": shellValue,
        "StateApi.dispatch": dispatch,
      },
    },
  };
}

test("normalizeShell parses contextMenu, cropMode, cropDraft, and settings safely", () => {
  const empty = normalizeShell({});
  expect(empty.contextMenu).toBe(null);
  expect(empty.cropMode).toBe(false);
  expect(empty.cropDraft).toBe(null);
  expect(empty.settings).toBe(undefined);

  const nullish = normalizeShell({ contextMenu: null, cropMode: undefined, cropDraft: null, settings: null });
  expect(nullish.contextMenu).toBe(null);
  expect(nullish.cropMode).toBe(false);
  expect(nullish.cropDraft).toBe(null);
  expect(nullish.settings).toBe(undefined);

  const malformed = normalizeShell({ contextMenu: { x: 10, y: 20 } });
  expect(malformed.contextMenu).toBe(null);

  const closed = normalizeShell({ contextMenu: { open: false, x: 10, y: 20, selected: 1, items: [] } });
  expect(closed.contextMenu?.open).toBe(false);

  const full = normalizeShell({
    contextMenu: {
      open: true,
      x: 42,
      y: 84,
      selected: -3,
      items: [
        { id: "open_preview", label: "在预览中打开", disabled: false },
        { id: "bad_row" },
        { id: "disabled_row", label: "禁用项", disabled: true },
      ],
    },
    cropMode: true,
    cropDraft: {
      x: 0.1,
      y: 0.2,
      w: 0.7,
      h: 0.6,
      rotation: 1.5,
      quarterTurns: 1,
      flipH: true,
      flipV: false,
      aspectLocked: true,
      guide: "golden_ratio",
      guideOrientation: 2,
      overlayVisible: "always",
      straighten: true,
    },
    settings: {
      theme: "light",
      density: "compact",
      filterGuard: "confirm",
    },
  });
  expect(full.contextMenu?.open).toBe(true);
  expect(full.contextMenu?.x).toBe(42);
  expect(full.contextMenu?.y).toBe(84);
  expect(full.contextMenu?.selected).toBe(0);
  expect(full.contextMenu?.items.length).toBe(2);
  expect(full.contextMenu?.items[1].disabled).toBe(true);
  expect(full.cropMode).toBe(true);
  expect(full.cropDraft?.guide).toBe("golden_ratio");
  expect(full.cropDraft?.overlayVisible).toBe("always");
  expect(full.cropDraft?.flipH).toBe(true);
  expect(full.cropDraft?.straighten).toBe(true);
  expect(full.settings?.theme).toBe("light");
  expect(full.settings?.density).toBe("compact");
  expect(full.settings?.filterGuard).toBe("confirm");

  const fallback = normalizeShell({
    cropDraft: { guide: "unknown", overlayVisible: "weird" },
    settings: { theme: "sepia", density: "huge", filterGuard: "nope" },
  });
  expect(fallback.cropDraft?.guide).toBe("rule_of_thirds");
  expect(fallback.cropDraft?.overlayVisible).toBe("auto");
  expect(fallback.settings).toMatchObject({ theme: "dark", density: "comfortable", filterGuard: "lock" });
});

test("clampContextMenuPosition keeps menus inside 1366x768 and 1024x600", () => {
  const inside = clampContextMenuPosition(100, 120, 4, 1366, 768);
  expect(inside).toEqual({ x: 100, y: 120 });

  const wideClamp = clampContextMenuPosition(1350, 750, 6, 1366, 768);
  expect(wideClamp.x).toBeLessThanOrEqual(1366 - CONTEXT_MENU_WIDTH - CONTEXT_MENU_MARGIN);
  expect(wideClamp.y).toBeLessThan(750);

  const minClamp = clampContextMenuPosition(1010, 590, 8, 1024, 600);
  expect(minClamp.x).toBeLessThanOrEqual(1024 - CONTEXT_MENU_WIDTH - CONTEXT_MENU_MARGIN);
  expect(minClamp.y).toBeLessThan(590);

  const negClamp = clampContextMenuPosition(-20, -10, 3, 1024, 600);
  expect(negClamp).toEqual({ x: CONTEXT_MENU_MARGIN, y: CONTEXT_MENU_MARGIN });

  const tallClamp = clampContextMenuPosition(100, 500, 40, 1024, 600);
  expect(tallClamp.y).toBe(CONTEXT_MENU_MARGIN);
});

test("context menu renders divider, shortcut, and danger items", async () => {
  const mock = makeMockModules(
    sampleMenu({
      items: [
        { id: "open_preview", label: "在预览中打开", disabled: false, shortcut: "G" },
        { id: "---sep1", label: "", disabled: true, divider: true },
        { id: "move_to_trash", label: "移至回收站", disabled: false, danger: true, shortcut: "Del" },
      ],
    }),
  );
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:context-menu");
  expect(app.shows("id:context-menu-divider----sep1")).toBe(true);
  expect(app.texts()).toContain("G");
  expect(app.texts()).toContain("Del");
});

test("context menu is hidden when contextMenu is null or open is false", async () => {
  const nullMock = makeMockModules(null);
  const app = await open("./App.tsx", { ...WIDE, modules: nullMock.modules } as any);
  await app.wait(80);
  expect(app.shows("id:context-menu")).toBe(false);

  const closedMock = makeMockModules(sampleMenu({ open: false }));
  const app2 = await open("./App.tsx", { ...WIDE, modules: closedMock.modules } as any);
  await app2.wait(80);
  expect(app2.shows("id:context-menu")).toBe(false);
});

test("context menu renders selected/disabled states, ignores disabled click, and runs enabled click", async () => {
  const mock = makeMockModules(sampleMenu({ selected: 0 }));
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:context-menu");
  expect(app.accessibility("id:context-menu-item-open_preview")?.selected).toBe(true);
  expect(app.accessibility("id:context-menu-item-disabled_action")?.disabled).toBe(true);
  expect(app.enabled("id:context-menu-item-disabled_action")).toBe(false);
  expect(app.accessibility("id:context-menu-item-copy_path")?.disabled).toBe(false);
  expect(app.enabled("id:context-menu-item-copy_path")).toBe(true);

  await app.press("id:context-menu-item-copy_path");
  await app.wait(80);
  expect(mock.calls).toContainEqual({ kind: "RunContextMenuItem", id: "copy_path" });
});

test("context menu backdrop click dispatches CloseContextMenu", async () => {
  const mock = makeMockModules(sampleMenu());
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:context-menu");
  await app.press("id:context-menu-backdrop", { position: { x: 4, y: 4 } });
  await app.wait(80);
  expect(mock.calls).toContainEqual({ kind: "CloseContextMenu" });
});

test("context menu keyboard navigation blocks PhotoBrowser shortcuts and handles Up/Down/Enter/Escape", async () => {
  const mock = makeMockModules(sampleMenu({ selected: 1 }));
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:context-menu");

  // PhotoBrowser shortcut must not fire while context menu is open.
  await app.keyboard.press("1");
  await app.wait(80);
  expect(mock.calls.filter((c) => c.kind === "SetRating")).toEqual([]);

  await app.keyboard.press("down");
  await app.wait(80);
  expect(mock.calls).toContainEqual({ kind: "MoveContextMenuSelection", delta: 1 });

  await app.keyboard.press("up");
  await app.wait(80);
  expect(mock.calls).toContainEqual({ kind: "MoveContextMenuSelection", delta: -1 });

  await app.keyboard.press("enter");
  await app.wait(80);
  expect(mock.calls).toContainEqual({ kind: "RunContextMenuItem", id: "copy_path" });

  await app.keyboard.press("escape");
  await app.wait(80);
  expect(mock.calls).toContainEqual({ kind: "CloseContextMenu" });

  // Enter on disabled selected item must not dispatch RunContextMenuItem.
  const disabledMock = makeMockModules(sampleMenu({ selected: 2 }));
  const app2 = await open("./App.tsx", { ...WIDE, modules: disabledMock.modules } as any);
  await app2.waitFor("id:context-menu");
  await app2.keyboard.press("enter");
  await app2.wait(80);
  expect(disabledMock.calls.filter((c) => c.kind === "RunContextMenuItem")).toEqual([]);
});

test("context menu clamps cleanly inside 1366x768 and 1024x600 without overflow", async () => {
  const wideMock = makeMockModules(sampleMenu({ x: 1350, y: 750 }));
  const wideApp = await open("./App.tsx", { ...WIDE, modules: wideMock.modules } as any);
  await wideApp.waitFor("id:context-menu");
  const wideNodes = flatten(wideApp.layoutTree() as ViewNode[]);
  const wideBad = wideNodes.filter(
    (n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped),
  );
  expect(wideBad.map((n) => n.testID ?? n.type)).toEqual([]);

  const minMock = makeMockModules(sampleMenu({ x: 1010, y: 590 }));
  const minApp = await open("./App.tsx", { ...MIN, modules: minMock.modules } as any);
  await minApp.waitFor("id:context-menu");
  const minNodes = flatten(minApp.layoutTree() as ViewNode[]);
  const minBad = minNodes.filter(
    (n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1024.5 || n.frame.y + n.frame.height > 600.5 || n.clipped),
  );
  expect(minBad.map((n) => n.testID ?? n.type)).toEqual([]);
});
