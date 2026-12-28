// 插件中心视图与活动轨系统按钮集成测试。
import { afterAll, expect, open, test } from "nsh/test";
import { PluginApi } from "pitta-native";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const COMPACT = { width: 1024, height: 600, platform: "linux" as const };

type App = Awaited<ReturnType<typeof open>>;
type LayoutNode = {
  testID?: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: LayoutNode[];
};

function flatten(nodes: LayoutNode[], out: LayoutNode[] = []): LayoutNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

function countItems(app: App): number {
  const all = flatten(app.layoutTree() as LayoutNode[]);
  return all.filter((n) => typeof n.testID === "string" && n.testID.startsWith("plugins-view-item-")).length;
}

afterAll(() => {
  PluginApi.setEnabled("com.pitta.ext.recognition-workbench", true);
  PluginApi.setEnabled("com.pitta.ext.footprint-map", true);
});

function collectOutsideScrolls(
  nodes: LayoutNode[],
  scrollIds: Set<string>,
  out: LayoutNode[] = [],
  inScroll = false,
): LayoutNode[] {
  for (const n of nodes) {
    const isScroll = typeof n.testID === "string" && scrollIds.has(n.testID);
    if (!inScroll) out.push(n);
    if (n.children && !isScroll) collectOutsideScrolls(n.children, scrollIds, out, false);
  }
  return out;
}

function findNode(nodes: LayoutNode[], testID: string): LayoutNode | undefined {
  for (const n of nodes) {
    if (n.testID === testID) return n;
    if (n.children) {
      const hit = findNode(n.children, testID);
      if (hit) return hit;
    }
  }
  return undefined;
}

async function pressMenu(app: Awaited<ReturnType<typeof open>>, menu: "file" | "tools", testID: string) {
  await app.press("id:menu-" + menu);
  await app.waitFor("id:menu-" + menu + "-popover", { timeout: 3000 });
  await app.press("id:" + testID);
}

test("rail-view-plugins renders PluginsView with 21 plugins, hides filter-bar, and fits 1366x768 without clipping", async () => {
  const app = await open("./App.tsx", WIDE);
  await pressMenu(app, "tools", "rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });

  expect(app.shows("id:filter-bar")).toBe(false);
  expect(hasText(app, "插件中心")).toBe(true);
  expect(hasText(app, "共 22 个插件")).toBe(true);
  expect(countItems(app)).toBe(22);

  const tree = app.layoutTree() as LayoutNode[];
  const outside = collectOutsideScrolls(tree, new Set(["plugins-view-list", "plugins-view-detail"]));
  const badOutside = outside.filter(
    (n) =>
      !n.hidden &&
      (n.frame.x < -0.5 ||
        n.frame.y < -0.5 ||
        n.frame.x + n.frame.width > 1366.5 ||
        n.frame.y + n.frame.height > 768.5 ||
        n.clipped),
  );
  expect(badOutside.map((n) => n.testID ?? "node")).toEqual([]);

  // Check horizontal containment inside both Scroll panes as well
  for (const scrollId of ["plugins-view-list", "plugins-view-detail"]) {
    const scrollNode = findNode(tree, scrollId);
    expect(scrollNode).toBeDefined();
    const minX = scrollNode!.frame.x - 0.5;
    const maxX = scrollNode!.frame.x + scrollNode!.frame.width + 0.5;
    const children = scrollNode!.children ? flatten(scrollNode!.children) : [];
    const hOverflow = children.filter(
      (n) => !n.hidden && (n.frame.x < minX || n.frame.x + n.frame.width > maxX),
    );
    expect(hOverflow.map((n) => `${scrollId}:${n.testID ?? "node"}`)).toEqual([]);
  }
});

test("PluginsView fits 1024x600 without horizontal overflow", async () => {
  const app = await open("./App.tsx", COMPACT);
  await pressMenu(app, "tools", "rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });

  const all = flatten(app.layoutTree() as LayoutNode[]);
  const bad = all.filter(
    (n) =>
      !n.hidden &&
      (n.frame.x < -0.5 || n.frame.x + n.frame.width > 1024.5),
  );
  expect(bad.map((n) => n.testID ?? "node")).toEqual([]);
});

test("PluginsView filters by kind and search query", async () => {
  const app = await open("./App.tsx", WIDE);
  await pressMenu(app, "tools", "rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });

  await app.press("id:plugins-view-kind-extension");
  await app.wait(80);
  expect(countItems(app)).toBe(7);

  await app.press("id:plugins-view-kind-extension_worker");
  await app.wait(80);
  expect(countItems(app)).toBe(10);

  await app.press("id:plugins-view-kind-process");
  await app.wait(80);
  expect(countItems(app)).toBe(5);

  await app.press("id:plugins-view-kind-all");
  await app.wait(80);
  expect(countItems(app)).toBe(22);

  await app.type("id:plugins-view-search-input", "足迹");
  await app.wait(80);
  expect(countItems(app)).toBe(1);
  expect(hasText(app, "离线足迹地图")).toBe(true);
});

test("selecting a plugin updates the detail pane metadata, permissions, and slots", async () => {
  const app = await open("./App.tsx", WIDE);
  await pressMenu(app, "tools", "rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });

  await app.press("id:plugins-view-item-com.pitta.ext.footprint-map");
  await app.wait(80);
  expect(hasText(app, "pitta.bundled.footprint-map")).toBe(true);
  expect(hasText(app, "离线省界底图")).toBe(true);

  await app.press("id:plugins-view-detail-tabs-extensions");
  await app.wait(80);
  expect(hasText(app, "ui.panel")).toBe(true);
  expect(hasText(app, "map")).toBe(true);
});

test("toggling a pure built-in plugin updates state immediately without restart banner", async () => {
  const app = await open("./App.tsx", WIDE);
  await pressMenu(app, "tools", "rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });

  await app.press("id:plugins-view-toggle-com.pitta.ext.recognition-workbench");
  await app.wait(120);
  expect(app.shows("id:plugins-view-restart-note")).toBe(false);
  expect(hasText(app, "已禁用")).toBe(true);
  expect(hasText(app, "已启用 21")).toBe(true);

  await app.press("id:plugins-view-toggle-com.pitta.ext.recognition-workbench");
  await app.wait(120);
  expect(hasText(app, "已启用 22")).toBe(true);
});

test("tools menu exposes unified rail-view-plugins (no duplicate rail-plugins) and file menu opens settings-dialog", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:menu-tools");
  await app.waitFor("id:menu-tools-popover", { timeout: 3000 });
  expect(app.shows("id:rail-view-plugins")).toBe(true);
  expect(app.shows("id:rail-plugins")).toBe(false);
  await app.press("id:rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });

  await pressMenu(app, "file", "rail-settings");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
});

test("PluginsView switches between installed, market and bundles tabs with lifecycle controls", async () => {
  const app = await open("./App.tsx", WIDE);
  await pressMenu(app, "tools", "rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-view-tabs")).toBe(true);
  expect(app.shows("id:plugins-view-release-mem")).toBe(true);
  expect(app.shows("id:plugins-view-rollback")).toBe(true);
  expect(app.shows("id:plugins-view-uninstall")).toBe(true);

  await app.press("id:plugins-view-detail-tabs-verify");
  await app.waitFor("id:plugins-view-verify-panel", { timeout: 3000 });
  expect(app.shows("id:plugins-view-verify")).toBe(true);
  expect(app.shows("id:plugins-view-export-report")).toBe(true);
  await app.press("id:plugins-view-verify");
  await app.wait(80);

  await app.press("id:plugins-view-tabs-market");
  await app.waitFor("id:plugins-view-market", { timeout: 3000 });
  expect(app.shows("id:plugins-market-refresh")).toBe(true);
  expect(app.shows("id:plugins-install-local-btn")).toBe(true);

  await app.press("id:plugins-view-tabs-bundles");
  await app.waitFor("id:plugins-view-bundles", { timeout: 3000 });
  expect(app.shows("id:plugins-bundles-refresh")).toBe(true);

  await app.press("id:plugins-view-tabs-installed");
  await app.waitFor("id:plugins-view-list", { timeout: 3000 });
});
