// 网格视图测试：空态、打开真实图片目录、单击选中后计数变化、1366x768 不溢出。
// 不读文件字节（TS 侧无 fs 能力）：FileDialog.openFolder / PluginApi.pickFolder 用测试替身返回目录路径，扫描与缩略图都由 Rust 侧完成。
import { expect, open, test } from "nsh/test";
import { computeBirdCropLayout, gridSelection, normalizeSubjectBbox } from "./src/shell/views/GridView";
import { shellUi } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

/** 仓库内现成图片目录（相对 desktop/nsh 的运行目录）：6 张样例 JPEG。 */
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";
const FIXTURE_NAMES = ["sample-0.jpg", "sample-1.jpg", "sample-2.jpg", "sample-3.jpg", "sample-4.jpg", "sample-5.jpg"];

/** 打开应用：FileDialog.openFolder 与 PluginApi.pickFolder 用测试替身返回仓库图片目录路径。 */
function openGrid(width = 1366, height = 768) {
  return open("./App.tsx", {
    width,
    height,
    platform: "linux",
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_DIR },
      "pitta-native": { "PluginApi.pickFolder": async () => ({ ok: true, cancelled: false, path: FIXTURE_DIR, name: "open-import-assets" }) },
    },
  } as any);
}

type Node = { testID?: string; type: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: Node[] };

function flatten(nodes: Node[], out: Node[] = []): Node[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

/** 打开样例目录并等清单出现。 */
async function openFixture(app: Awaited<ReturnType<typeof open>>) {
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });
}

test("empty state shows open-directory primary button", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.waitFor("id:grid-empty-state");
  expect(app.texts()).toContain("还没有打开目录");
  expect(app.shows("id:grid-open-directory")).toBe(true);
  expect(app.enabled("id:grid-open-directory")).toBe(true);
});

test("open directory picks the repo image folder and shows its photos", async () => {
  const app = await openGrid();
  await openFixture(app);
  // 清单里出现条目（6 张样例图）。
  expect(app.count("id:grid-cell-0")).toBe(1);
  expect(app.texts()).toContain(FIXTURE_DIR);
  expect(app.texts()).toContain("共 6 项");
  // 目录加载时自动选中第一张照片（对齐 GPUI）。
  expect(app.texts()).toContain("已选 1");
  // 缩略图未完成时显示进度条，完成后自动隐藏（不再滞留 6/6）。
  await app.waitFor("id:grid-thumb-0", { timeout: 10000 });
  await app.waitUntil(() => !app.shows("id:grid-progress"), { timeout: 5000 });
  expect(app.shows("id:grid-progress")).toBe(false);
});

test("grid hides stale progress bar when thumbCount >= items and uses visible count for filtered list", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: 16,
          selectedCount: 0,
          visible: 1,
          revision: 1,
          viewMode: "grid",
          currentDir: FIXTURE_DIR,
          thumbCount: 16,
          gridColumns: 4,
          sortBy: "file_name",
          sortDirection: "asc",
          hasActiveFilter: true,
          activeSpeciesFilter: "白鹭",
        },
        "StateApi.items": {
          items: [
            { index: 5, name: "egret.RW2", path: "/tmp/egret.RW2", size: 67738000, taxonName: "白鹭", hasCrop: true, isLifer: true, qualityScore: 88, focalLengthMm: 500, shutterSpeed: "1/250" },
          ],
          total: 1,
          stackGroupCount: 1,
        },
        "StateApi.dispatch": () => ({ ok: true, revision: 2, domains: ["selection"] }),
      },
    },
  } as any);
  await app.waitFor("id:grid-cell-5", { timeout: 5000 });
  expect(app.shows("id:grid-progress")).toBe(false);
  expect(app.shows("id:grid-cell-0")).toBe(false);
  expect(app.shows("id:grid-format-5")).toBe(true);
  expect(app.texts()).toContain("RW2");
  expect(app.shows("id:grid-crop-5")).toBe(true);
  expect(app.shows("id:grid-lifer-5")).toBe(true);
  expect(app.texts()).toContain("新种");
  expect(app.shows("id:grid-score-5")).toBe(true);
  expect(app.texts()).toContain("Q88");
  expect(app.texts()).toContain("64.6M");
  expect(app.texts()).toContain("500 mm  1/250");
});

test("clicking a cell selects it and updates selected count", async () => {
  const app = await openGrid();
  await openFixture(app);
  await app.press("id:grid-cell-0");
  await app.wait(200);
  expect(app.texts()).toContain("已选 1");
  expect(app.accessibility("id:grid-cell-0")?.selected).toBe(true);
  const cell = app.viewStyle("id:grid-cell-0");
  expect(cell?.borderWidths).toEqual([1, 1, 1, 1]);
  // InfoPanel reactively updates to show the selected photo
  await app.waitFor("id:info-list", { timeout: 5000 });
  expect(app.texts()).toContain("sample-0.jpg");
  // 图库视图下右侧仅保留「信息 | 校核」，不显示「调整/降噪/保存」；切到预览后再显示并启用调整滑块
  expect(app.shows("id:stripe-info")).toBe(true);
  expect(app.shows("id:stripe-review")).toBe(true);
  expect(app.shows("id:stripe-adjust")).toBe(false);
  expect(app.shows("id:stripe-denoise")).toBe(false);
  expect(app.shows("id:stripe-save")).toBe(false);
  await app.press("id:rail-view-preview");
  await app.waitFor("id:stripe-adjust", { timeout: 5000 });
  await app.press("id:stripe-adjust");
  await app.waitFor("id:panel-adjust", { timeout: 5000 });
  expect(app.shows("id:adjust-empty")).toBe(false);
  expect(app.shows("id:adjust-slider-exposure")).toBe(true);
});

test("opening fixture directory auto-builds and renders thumbnails", async () => {
  const app = await openGrid();
  await openFixture(app);
  await app.waitFor("id:grid-thumb-0", { timeout: 10000 });
  expect(app.shows("id:grid-thumb-0")).toBe(true);
});

test("ctrl click toggles selection and shift click selects a range", async () => {
  const app = await openGrid();
  await openFixture(app);
  await app.press("id:grid-cell-0");
  await app.wait(150);
  await app.keyboard.down("ctrl");
  await app.press("id:grid-cell-2");
  await app.keyboard.up("ctrl");
  await app.wait(150);
  expect(app.texts()).toContain("已选 2");
  // Shift 单击：从锚点（上一次切换选中的 2）到目标 3 的范围选中，共 2 张。
  await app.keyboard.down("shift");
  await app.press("id:grid-cell-3");
  await app.keyboard.up("shift");
  await app.wait(150);
  expect(app.texts()).toContain("已选 2");
});

test("header refresh button rescans the current directory", async () => {
  const app = await openGrid();
  await openFixture(app);
  expect(app.enabled("id:header-refresh")).toBe(true);
  await app.press("id:header-refresh");
  await app.wait(400);
  // 重扫后清单仍回来。
  await app.waitFor("id:grid-list", { timeout: 10000 });
  expect(app.texts()).toContain("共 6 项");
});

test("back stays disabled without history and up enables when directory has parent", async () => {
  const app = await openGrid();
  await openFixture(app);
  expect(app.enabled("id:header-back")).toBe(false);
  expect(app.enabled("id:header-up")).toBe(true);
});

test("grid thumbnails use contain fit to avoid cropping photos", async () => {
  const app = await openGrid();
  await openFixture(app);
  await app.waitFor("id:grid-thumb-0", { timeout: 10000 });
  const style = app.viewStyle("id:grid-thumb-0") as { objectFit?: string } | null;
  if (style?.objectFit != null) {
    expect(style.objectFit).toBe("contain");
  }
});

test("right clicking an unselected cell selects it and opens photo context menu", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_DIR },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({ ok: true, cancelled: false, path: FIXTURE_DIR, name: "open-import-assets" }),
        "StateApi.shell": {
          photoCount: 2,
          selectedCount: 0,
          visible: 2,
          revision: 1,
          viewMode: "grid",
          currentDir: FIXTURE_DIR,
          thumbCount: 0,
          gridColumns: 4,
          sortBy: "file_name",
          sortDirection: "asc",
        },
        "StateApi.items": {
          items: [
            { index: 0, name: "a.jpg", path: "/tmp/a.jpg", taxonName: "红隼", colorLabel: "red", stackSize: 3, hasAdjustments: true },
            { index: 1, name: "b.jpg", path: "/tmp/b.jpg", colorLabel: "none", stackSize: 1, hasAdjustments: false },
          ],
          total: 2,
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:grid-cell-0", { timeout: 5000 });
  // Enriched cell overlays: taxonName, color dot, stack badge, adjusted indicator
  expect(app.texts()).toContain("红隼");
  expect(app.texts()).toContain("b.jpg");
  expect(app.shows("id:grid-color-0")).toBe(true);
  expect(app.shows("id:grid-color-1")).toBe(false);
  expect(app.shows("id:grid-stack-0")).toBe(true);
  expect(app.texts()).toContain("×3");
  expect(app.shows("id:grid-stack-1")).toBe(false);
  expect(app.shows("id:grid-adjusted-0")).toBe(true);
  expect(app.texts()).toContain("已调");
  expect(app.shows("id:grid-adjusted-1")).toBe(false);

  await app.rightClick("id:grid-cell-0");
  await app.wait(80);
  expect(calls.some((c) => c.kind === "SelectSingle" && c.index === 0)).toBe(true);
  const ctx = calls.find((c) => c.kind === "OpenPhotoContextMenu");
  expect(ctx).toBeDefined();
  expect(ctx?.target).toBe("/tmp/a.jpg");
  expect(typeof ctx?.x).toBe("number");
  expect(typeof ctx?.y).toBe("number");
});

test("ctrl+o opens the directory through the keymap action", async () => {
  const app = await openGrid();
  await app.waitFor("id:grid-empty-state");
  await app.keyboard.press("ctrl+o");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  expect(app.count("id:grid-cell-0")).toBe(1);
  expect(app.texts()).toContain("共 6 项");
});

test("f5 rescans the current directory through the keymap action", async () => {
  const app = await openGrid();
  await openFixture(app);
  await app.keyboard.press("f5");
  await app.wait(600);
  await app.waitFor("id:grid-list", { timeout: 10000 });
  expect(app.texts()).toContain("共 6 项");
});

test("double clicking a cell opens preview showing that photo", async () => {
  const app = await openGrid();
  await openFixture(app);
  await app.press("id:grid-cell-0");
  await app.press("id:grid-cell-0");
  await app.waitFor("id:preview-view", { timeout: 5000 });
  const node = app.accessibility("id:preview-view") as { label?: string | null; name?: string } | null;
  expect(node?.label ?? node?.name ?? "").toBe("sample-0.jpg");
});

test("grid fits 1366x768 without overflow", async () => {
  const app = await openGrid();
  await openFixture(app);
  const all = flatten(app.layoutTree() as Node[]);
  const bad = all.filter((n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped));
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);
});

test("computeBirdCropLayout focuses on bird bbox, clamps edges and falls back safely", () => {
  expect(normalizeSubjectBbox(null)).toBe(null);
  expect(normalizeSubjectBbox({ x1: 0.5, y1: 0.5, x2: 0.5, y2: 0.5 })).toBe(null);
  expect(computeBirdCropLayout(null)).toBe(null);

  const centered = computeBirdCropLayout({ x1: 0.4, y1: 0.3, x2: 0.6, y2: 0.5 }, 1500, 1000, 1.5);
  expect(centered).not.toBe(null);
  expect(centered!.zoom).toBeGreaterThan(2);
  expect(centered!.zoom).toBeLessThanOrEqual(4.5);
  expect(parseFloat(centered!.widthPct)).toBeGreaterThan(200);
  expect(parseFloat(centered!.leftPct)).toBeLessThan(0);

  const edge = computeBirdCropLayout([0.01, 0.01, 0.2, 0.2], 1500, 1000, 1.5);
  expect(edge).not.toBe(null);
  expect(parseFloat(edge!.leftPct)).toBeLessThanOrEqual(0);
  expect(parseFloat(edge!.topPct)).toBeLessThanOrEqual(0);

  const tiny = computeBirdCropLayout({ x1: 0.49, y1: 0.49, x2: 0.51, y2: 0.51 }, 1500, 1000, 1.5);
  expect(tiny).not.toBe(null);
  expect(tiny!.zoom).toBeLessThanOrEqual(4.5);
});

test("grid bird-crop mode toggles via Z and button, keeps rejected thumbnails opaque and strips extended Windows prefix", async () => {
  shellUi.gridBirdCrop.set(false);
  const tinyPng = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: 2,
          selectedCount: 0,
          visible: 2,
          revision: 1,
          viewMode: "grid",
          currentDir: FIXTURE_DIR,
          thumbCount: 2,
          gridColumns: 4,
          sortBy: "file_name",
          sortDirection: "asc",
        },
        "StateApi.items": {
          items: [
            {
              index: 0,
              name: "kingfisher.jpg",
              path: "\\\\?\\C:\\Photos\\kingfisher.jpg",
              thumbPath: tinyPng,
              width: 1500,
              height: 1000,
              flag: "pick",
              rating: 2,
              size: 62180556,
              taxonName: "普通翠鸟",
              subjectBbox: { x1: 0.35, y1: 0.25, x2: 0.65, y2: 0.55 },
            },
            {
              index: 1,
              name: "blur.jpg",
              path: "\\\\?\\C:\\Photos\\blur.jpg",
              thumbPath: tinyPng,
              width: 1500,
              height: 1000,
              flag: "reject",
              subjectBbox: null,
            },
          ],
          total: 2,
        },
        "StateApi.dispatch": () => ({ ok: true, revision: 2, domains: ["selection"] }),
      },
    },
  } as any);

  try {
    await app.waitFor("id:grid-cell-0", { timeout: 5000 });
    expect(app.shows("id:grid-birding-bar")).toBe(false);
    expect(app.shows("id:grid-bird-crop-toggle")).toBe(true);
    expect(app.shows("id:grid-bird-focused-0")).toBe(false);
    // 入选、星级与淘汰均使用矢量图标，绝不渲染裸字母 P / X 或 ★
    expect(app.shows("id:grid-pick-0")).toBe(true);
    expect(app.shows("id:grid-rating-0")).toBe(true);
    expect(app.shows("id:grid-reject-1")).toBe(true);
    const texts = app.texts();
    expect(texts).toContain("普通翠鸟");
    expect(texts).toContain("kingfisher.jpg");
    expect(texts).toContain("59.3M");
    expect(texts).toContain("2");
    expect(texts).not.toContain("P");
    expect(texts).not.toContain("X");
    expect(texts.some((t: string) => t.includes("2★"))).toBe(false);
    // 淘汰照片变暗至 0.48 并配合右下角图标徽标区分
    const rejThumbStyle = app.viewStyle("id:grid-thumb-1") as { opacity?: number } | null;
    if (rejThumbStyle?.opacity != null) {
      expect(Math.abs(rejThumbStyle.opacity - 0.48) < 0.01).toBe(true);
    }

    // 快捷键 Z 开启鸟体裁切视图
    await app.keyboard.press("z");
    await app.waitFor("id:grid-bird-focused-0", { timeout: 3000 });
    expect(app.shows("id:grid-bird-focused-1")).toBe(false);
    expect(app.accessibility("id:grid-bird-crop-toggle")?.selected).toBe(true);

    // 按钮关闭鸟体裁切视图
    await app.press("id:grid-bird-crop-toggle");
    await app.waitUntil(() => !app.shows("id:grid-bird-focused-0"), { timeout: 3000 });
  } finally {
    shellUi.gridBirdCrop.set(false);
  }
});

test("gridSelection SelectRange slices visual display_order instead of raw canonical index span", () => {
  gridSelection.clear();
  try {
    const visualOrder = [8, 2, 14, 5];
    gridSelection.apply("SelectSingle", 2, 20, visualOrder);
    const selected = gridSelection.apply("SelectRange", 5, 20, visualOrder);
    expect(Array.from(selected).sort((a, b) => a - b)).toEqual([2, 5, 14]);
  } finally {
    gridSelection.clear();
  }
});

test("clicking empty grid canvas or outside grid clears selection while preserving right-panel inspection and AI popover deselect", async () => {
  const app = await openGrid();
  await openFixture(app);

  // 1. 选中第一张图片
  await app.press("id:grid-cell-0");
  await app.waitUntil(() => app.accessibility("id:grid-cell-0")?.selected === true, { timeout: 3000 });
  expect(app.texts()).toContain("已选 1");

  // 2. 点击图库画布空白处 -> 自动取消选中
  await app.press("id:grid-content");
  await app.waitUntil(() => app.accessibility("id:grid-cell-0")?.selected !== true, { timeout: 3000 });
  expect(app.texts()).toContain("已选 0");

  // 3. 重新选中后点击图库外区域（底部状态栏 / 左侧资源面板 / 顶栏空白）-> 自动取消选中
  await app.press("id:grid-cell-1");
  await app.waitUntil(() => app.accessibility("id:grid-cell-1")?.selected === true, { timeout: 3000 });
  await app.press("id:shell-chrome-bottom");
  await app.waitUntil(() => app.accessibility("id:grid-cell-1")?.selected !== true, { timeout: 3000 });
  expect(app.texts()).toContain("已选 0");

  await app.press("id:grid-cell-2");
  await app.waitUntil(() => app.accessibility("id:grid-cell-2")?.selected === true, { timeout: 3000 });
  await app.press("id:dock-panel-wrap-left-explorer");
  await app.waitUntil(() => app.accessibility("id:grid-cell-2")?.selected !== true, { timeout: 3000 });
  expect(app.texts()).toContain("已选 0");

  // 4. 选中后点击右侧检查器控件（信息面板标记按钮）-> 保留选中状态
  await app.press("id:grid-cell-0");
  await app.waitUntil(() => app.accessibility("id:grid-cell-0")?.selected === true, { timeout: 3000 });
  await app.press("id:info-flag-segment-pick");
  await app.wait(120);
  expect(app.accessibility("id:grid-cell-0")?.selected).toBe(true);
  expect(app.texts()).toContain("已选 1");

  // 5. 右上角 AI 识别弹窗内可直接「取消选中」切回全目录识别
  await app.press("id:header-ai-options");
  await app.waitFor("id:header-ai-deselect", { timeout: 3000 });
  await app.press("id:header-ai-deselect");
  await app.waitUntil(() => app.accessibility("id:grid-cell-0")?.selected !== true, { timeout: 3000 });
  expect(app.texts()).toContain("已选 0");
});
