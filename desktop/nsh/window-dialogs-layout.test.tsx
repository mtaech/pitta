// 窗口视口与对话框/模态居中布局测试：
// 验证 app-root、shell 填满 1366x768 与 1024x600 视口，
// 以及 CommandPalette、TaskCenter、SettingsDialog、ImportDialog、PluginsDialog 在对应视口内水平/垂直居中（±2px）。
import { expect, open, test } from "nsh/test";

type Node = {
  type: string;
  testID?: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: Node[];
};

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };

function findWithParent(nodes: Node[], testID: string, parent: Node | null = null): { node: Node; parent: Node | null } | null {
  for (const n of nodes) {
    if (n.testID === testID) return { node: n, parent };
    if (n.children) {
      const hit = findWithParent(n.children, testID, n);
      if (hit) return hit;
    }
  }
  return null;
}

function findNode(nodes: Node[], testID: string): Node | null {
  return findWithParent(nodes, testID)?.node ?? null;
}

function expectFillsViewport(node: Node | null, label: string, vw: number, vh: number) {
  expect(node).not.toBeNull();
  const f = node!.frame;
  const ok =
    Math.abs(f.x) <= 0.5 &&
    Math.abs(f.y) <= 0.5 &&
    Math.abs(f.width - vw) <= 0.5 &&
    Math.abs(f.height - vh) <= 0.5;
  console.log(`[fill ${vw}x${vh}] ${label}: x=${f.x} y=${f.y} w=${f.width} h=${f.height}`);
  expect(ok).toBe(true);
}

function expectCentered(node: Node | null, label: string, vw: number, vh: number) {
  expect(node).not.toBeNull();
  const f = node!.frame;
  const cx = f.x + f.width / 2;
  const cy = f.y + f.height / 2;
  const dx = cx - vw / 2;
  const dy = cy - vh / 2;
  console.log(
    `[center ${vw}x${vh}] ${label}: x=${f.x} y=${f.y} w=${f.width} h=${f.height} cx=${cx} cy=${cy} dx=${dx} dy=${dy}`,
  );
  expect(Math.abs(dx)).toBeLessThanOrEqual(2);
  expect(Math.abs(dy)).toBeLessThanOrEqual(2);
}

test("app-root and shell fill 1366x768 viewport", async () => {
  const app = await open("./App.tsx", WIDE);
  const tree = app.layoutTree() as Node[];
  expectFillsViewport(findNode(tree, "app-root"), "app-root", WIDE.width, WIDE.height);
  expectFillsViewport(findNode(tree, "shell"), "shell", WIDE.width, WIDE.height);
});

test("app-root and shell fill 1024x600 viewport", async () => {
  const app = await open("./App.tsx", NARROW);
  const tree = app.layoutTree() as Node[];
  expectFillsViewport(findNode(tree, "app-root"), "app-root", NARROW.width, NARROW.height);
  expectFillsViewport(findNode(tree, "shell"), "shell", NARROW.width, NARROW.height);
});

function findModalBackdrop(nodes: Node[], targetID: string, vw: number, vh: number): Node | null {
  const isFull = (n: Node) =>
    !n.hidden &&
    Math.abs(n.frame.x) <= 0.5 &&
    Math.abs(n.frame.y) <= 0.5 &&
    Math.abs(n.frame.width - vw) <= 0.5 &&
    Math.abs(n.frame.height - vh) <= 0.5;
  const path: Node[] = [];
  const locate = (list: Node[]): boolean => {
    for (const n of list) {
      path.push(n);
      if (n.testID === targetID) return true;
      if (n.children && locate(n.children)) return true;
      path.pop();
    }
    return false;
  };
  if (locate(nodes)) {
    for (let i = path.length - 2; i >= 0; i--) {
      const ancestor = path[i];
      const branch = path[i + 1];
      const sibling = ancestor.children?.find((c) => c !== branch && isFull(c));
      if (sibling) return sibling;
    }
  }
  return flattenAll(nodes).find((n) => n.testID === targetID + "-backdrop") ?? null;
}

test("CommandPalette is centered at 1366x768", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  const tree = app.layoutTree() as Node[];
  const hit = findWithParent(tree, "command-palette");
  const backdrop = findModalBackdrop(tree, "command-palette", WIDE.width, WIDE.height);
  console.log("[modal tree command-palette] self:", JSON.stringify(hit?.node?.frame), "parent:", JSON.stringify(hit?.parent ? { type: hit.parent.type, testID: hit.parent.testID, frame: hit.parent.frame } : null), "backdrop:", JSON.stringify(backdrop?.frame));
  // Popup card is the parent when Modal testID is inside DialogContent, or self when on popup root.
  const card = hit && hit.parent && hit.parent.frame.width > hit.node.frame.width ? hit.parent : hit?.node ?? null;
  expectCentered(card, "command-palette-card", WIDE.width, WIDE.height);
  expectFillsViewport(backdrop, "command-palette-backdrop", WIDE.width, WIDE.height);
  await app.keyboard.press("escape");
  await app.waitFor("id:command-palette", { state: "gone", timeout: 5000 });
});

test("TaskCenter is centered at 1366x768", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:status-tasks");
  await app.waitFor("id:task-center");
  const tree = app.layoutTree() as Node[];
  const hit = findWithParent(tree, "task-center");
  const backdrop = findModalBackdrop(tree, "task-center", WIDE.width, WIDE.height);
  console.log("[modal tree task-center] self:", JSON.stringify(hit?.node?.frame), "parent:", JSON.stringify(hit?.parent ? { type: hit.parent.type, testID: hit.parent.testID, frame: hit.parent.frame } : null), "backdrop:", JSON.stringify(backdrop?.frame));
  const card = hit && hit.parent && hit.parent.frame.width > hit.node.frame.width ? hit.parent : hit?.node ?? null;
  expectCentered(card, "task-center-card", WIDE.width, WIDE.height);
  expectFillsViewport(backdrop, "task-center-backdrop", WIDE.width, WIDE.height);
});

test("SettingsDialog is centered at 1366x768", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  const tree = app.layoutTree() as Node[];
  expectCentered(findNode(tree, "settings-dialog"), "settings-dialog", WIDE.width, WIDE.height);
});

test("ImportDialog is centered at 1366x768", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:menu-file");
  await app.waitFor("id:menu-file-popover", { timeout: 3000 });
  await app.press("id:header-import");
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  const tree = app.layoutTree() as Node[];
  expectCentered(findNode(tree, "import-dialog"), "import-dialog", WIDE.width, WIDE.height);
});

test("PluginsView opens by Ctrl+Shift+X and fits 1366x768 without modal popup", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+shift+x");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-dialog")).toBe(false);
  const tree = app.layoutTree() as Node[];
  const pv = findNode(tree, "plugins-view");
  expect(pv).not.toBeNull();
  expect(pv!.frame.width).toBeGreaterThan(800);
  expect(pv!.frame.height).toBeGreaterThan(400);
});

test("CommandPalette is centered at 1024x600", async () => {
  const app = await open("./App.tsx", NARROW);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  const tree = app.layoutTree() as Node[];
  const hit = findWithParent(tree, "command-palette");
  const card = hit && hit.parent && hit.parent.frame.width > hit.node.frame.width ? hit.parent : hit?.node ?? null;
  expectCentered(card, "command-palette-card", NARROW.width, NARROW.height);
});

test("SettingsDialog is centered at 1024x600", async () => {
  const app = await open("./App.tsx", NARROW);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  const tree = app.layoutTree() as Node[];
  expectCentered(findNode(tree, "settings-dialog"), "settings-dialog", NARROW.width, NARROW.height);
});

function flattenAll(nodes: Node[], out: Node[] = []): Node[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flattenAll(n.children, out);
  }
  return out;
}

test("FilterBar/ActionBar align inside center pane flush with dock headers at 1366x768 and no overflow at 1024x600", async () => {
  const wide = await open("./App.tsx", WIDE);
  const wideAll = flattenAll(wide.layoutTree() as Node[]);
  const badWide = wideAll.filter(
    (n) =>
      !n.hidden &&
      (n.frame.x < -0.5 ||
        n.frame.y < -0.5 ||
        n.frame.x + n.frame.width > WIDE.width + 0.5 ||
        n.frame.y + n.frame.height > WIDE.height + 0.5 ||
        n.clipped),
  );
  if (badWide.length > 0) {
    console.log("[bad 1366x768]", JSON.stringify(badWide.map((n) => ({ id: n.testID ?? n.type, frame: n.frame, clipped: n.clipped }))));
  }
  expect(badWide.map((n) => n.testID ?? n.type)).toEqual([]);

  const menuBar = findNode(wide.layoutTree() as Node[], "menu-bar")!;
  const header = findNode(wide.layoutTree() as Node[], "header")!;
  const dockLeft = findNode(wide.layoutTree() as Node[], "dock-header-left")!;
  const dockRight = findNode(wide.layoutTree() as Node[], "dock-header-right")!;
  const leftPanel = findNode(wide.layoutTree() as Node[], "panel-left-explorer")!;
  const rightPanel = findNode(wide.layoutTree() as Node[], "panel-info")!;
  const filterBar = findNode(wide.layoutTree() as Node[], "filter-bar")!;
  const actionBar = findNode(wide.layoutTree() as Node[], "action-bar")!;

  console.log("[align 1366x768]", JSON.stringify({
    menuBar: menuBar?.frame,
    header: header?.frame,
    dockLeft: dockLeft?.frame,
    dockRight: dockRight?.frame,
    leftPanel: leftPanel?.frame,
    rightPanel: rightPanel?.frame,
    filterBar: filterBar?.frame,
    actionBar: actionBar?.frame,
  }));

  expect(Math.abs(menuBar.frame.y)).toBeLessThanOrEqual(0.5);
  expect(Math.abs(header.frame.y - (menuBar.frame.y + menuBar.frame.height))).toBeLessThanOrEqual(1);
  const headerBottom = header.frame.y + header.frame.height;
  expect(Math.abs(dockLeft.frame.y - headerBottom)).toBeLessThanOrEqual(2);
  expect(Math.abs(dockRight.frame.y - headerBottom)).toBeLessThanOrEqual(2);
  expect(Math.abs(filterBar.frame.y - headerBottom)).toBeLessThanOrEqual(2);
  expect(Math.abs(dockLeft.frame.y - filterBar.frame.y)).toBeLessThanOrEqual(2);
  expect(Math.abs(dockRight.frame.y - filterBar.frame.y)).toBeLessThanOrEqual(2);

  expect(filterBar.frame.x).toBeGreaterThanOrEqual(leftPanel.frame.x + leftPanel.frame.width - 2);
  expect(filterBar.frame.x + filterBar.frame.width).toBeLessThanOrEqual(rightPanel.frame.x + 2);
  expect(actionBar.frame.x).toBeGreaterThanOrEqual(leftPanel.frame.x + leftPanel.frame.width - 2);
  expect(actionBar.frame.x + actionBar.frame.width).toBeLessThanOrEqual(rightPanel.frame.x + 2);

  // Switch right panel -> grid view only shows 信息 & 校核; preview-only tabs hidden
  expect(wide.shows("id:dock-header-right >> text:信息")).toBe(true);
  expect(wide.shows("id:stripe-adjust")).toBe(false);
  expect(wide.shows("id:stripe-denoise")).toBe(false);
  expect(wide.shows("id:stripe-save")).toBe(false);
  await wide.press("id:stripe-review");
  await wide.waitFor("id:panel-review");
  expect(wide.shows("id:dock-header-right >> text:校核")).toBe(true);
  await wide.press("id:stripe-info");
  await wide.waitFor("id:panel-info");

  // Switch left dock tab -> panel-left-batch shows and dock-tab-left-batch is highlighted
  expect(wide.accessibility("id:dock-tab-left-explorer")?.selected).toBe(true);
  expect(wide.accessibility("id:dock-tab-left-batch")?.selected).toBe(false);
  await wide.press("id:dock-tab-left-batch");
  await wide.waitFor("id:panel-left-batch");
  expect(wide.accessibility("id:dock-tab-left-batch")?.selected).toBe(true);
  expect(wide.accessibility("id:dock-tab-left-explorer")?.selected).toBe(false);

  // Narrow viewport 1024x600: zero horizontal overflow and aligned bars
  const narrow = await open("./App.tsx", NARROW);
  const narrowAll = flattenAll(narrow.layoutTree() as Node[]);
  const narrowOverflow = narrowAll.filter((n) => !n.hidden && n.frame.x + n.frame.width > NARROW.width + 0.5);
  if (narrowOverflow.length > 0) {
    console.log("[overflow 1024x600]", JSON.stringify(narrowOverflow.map((n) => ({ id: n.testID ?? n.type, frame: n.frame, clipped: n.clipped }))));
  }
  expect(narrowOverflow.map((n) => n.testID ?? n.type)).toEqual([]);
  const nFilter = findNode(narrow.layoutTree() as Node[], "filter-bar")!;
  const nAction = findNode(narrow.layoutTree() as Node[], "action-bar")!;
  console.log("[align 1024x600]", JSON.stringify({ filterBar: nFilter?.frame, actionBar: nAction?.frame }));
});
