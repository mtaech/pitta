// 预览视图测试：视口状态机单测（fit、zoomBy 上下限、toggleOneToOne、光标锚点）、空态、
// 切换照片后 src 变化、1366x768 与 1024x600 不溢出。
// 不读图片字节：FileDialog.openFolder / PluginApi.pickFolder 用测试替身返回目录路径，扫描与缩略图由 Rust 侧完成。
import { expect, open, test } from "nsh/test";
import {
  applyComparePick,
  buildPreviewViewportStateJson,
  computeDisplayedImageRect,
  DEFAULT_PREVIEW_ADJUST,
  DEFAULT_PREVIEW_CROP,
  isBackslashHoldKey,
  normalizePreviewAdjust,
  readVisibleCompareItems,
  resolveInitialComparePair,
  resolvePreviewHudPluginActions,
  stepCompareCandidate,
  swapComparePair,
  viewportStateJson,
} from "./src/shell/views/PreviewView";
import { createHostApi, resetExtensionRegistry } from "./src/shell/plugins";
import {
  cropOutputDimensions,
  formatOverlayConfidence,
  formatSubjectBadgeLabel,
  hitTestSubject,
  isValidRegionBbox,
  projectBboxOrigToCropped,
  projectPointOrigToCropped,
  regionBboxFromDrag,
  regionEscapeAction,
  shouldClearRegionOnShellTransition,
  sortSubjectsForOverlay,
  startsRegionDrag,
  unprojectBboxCroppedToOrig,
  unprojectPointCroppedToOrig,
} from "./src/shell/views/previewCropProj";
import {
  MINIMAP_H,
  MINIMAP_W,
  minimapClickToPan,
  minimapGeometry,
  minimapZoomPercent,
  shouldShowMinimap,
} from "./src/shell/views/previewMinimap";
import {
  clampPanAxis,
  createWheelZoomStepper,
  fitScale,
  panAfterCursorZoom,
  PREVIEW_PAD,
  previewView,
  WHEEL_ZOOM_STEP,
  wheelZoomFactor,
  ZOOM_MAX,
  ZOOM_MIN,
} from "./src/shell/views/previewState";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
const FIXTURE_FOLDER = "../docs/prototypes/open-import-assets";
const FIXTURE_NAMES = ["sample-0.jpg", "sample-1.jpg"];

/** 打开应用：FileDialog.openFolder 与 PluginApi.pickFolder 用测试替身返回样例图目录路径。 */
function openPreviewApp(width = 1366, height = 768) {
  return open("./App.tsx", {
    width,
    height,
    platform: "linux",
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_FOLDER },
      "pitta-native": { "PluginApi.pickFolder": async () => ({ ok: true, cancelled: false, path: FIXTURE_FOLDER, name: "open-import-assets" }) },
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

/** 打开目录并切到预览视图：打开目录按钮走 App 线程（状态桥的 StateStore 按线程隔离）。 */
async function openPreview(app: Awaited<ReturnType<typeof open>>) {
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  await app.press("id:rail-view-preview");
  await app.waitFor("id:preview-view");
}

/** 预览视图的无障碍名称 = 当前照片名（来自 items 的 name）。 */
function previewLabel(app: Awaited<ReturnType<typeof open>>): string {
  const node = app.accessibility("id:preview-view") as { label?: string | null; name?: string } | null;
  return node?.label ?? node?.name ?? "";
}

test("state machine: fit resets zoom, pan and oneToOne", () => {
  previewView.fit();
  previewView.zoomBy(2);
  previewView.panBy(30, -20);
  previewView.toggleOneToOne();
  expect(previewView.oneToOne()).toBe(true);
  previewView.fit();
  expect(previewView.zoom()).toBe(1);
  expect(previewView.pan()).toEqual({ x: 0, y: 0 });
  expect(previewView.oneToOne()).toBe(false);
});

test("state machine: zoomBy clamps to min and max", () => {
  previewView.fit();
  previewView.zoomBy(1000);
  expect(previewView.zoom()).toBe(ZOOM_MAX);
  previewView.zoomBy(1 / 10000);
  expect(previewView.zoom()).toBe(ZOOM_MIN);
  previewView.fit();
});

test("state machine: toggleOneToOne flips the flag and resets pan", () => {
  previewView.fit();
  previewView.zoomBy(2);
  previewView.panBy(10, 10);
  previewView.toggleOneToOne();
  expect(previewView.oneToOne()).toBe(true);
  expect(previewView.pan()).toEqual({ x: 0, y: 0 });
  // 1:1 下继续缩放的相对倍率口径：关掉标志并回中。
  previewView.zoomBy(1.25);
  expect(previewView.oneToOne()).toBe(false);
  previewView.toggleOneToOne();
  previewView.toggleOneToOne();
  expect(previewView.oneToOne()).toBe(false);
  expect(previewView.zoom()).toBe(1);
  previewView.fit();
});

test("state machine: wheel factor is 1.2 per notch and cursor zoom keeps the anchor point", () => {
  expect(wheelZoomFactor(0)).toBe(1);
  expect(Math.abs(wheelZoomFactor(150) - 1.2)).toBeLessThan(1e-9);
  const container = { width: 800, height: 600 };
  const natural = { width: 1600, height: 1200 };
  const fit = fitScale(natural, container);
  const oldDisp = { width: natural.width * fit, height: natural.height * fit };
  const newDisp = { width: natural.width * fit * 2, height: natural.height * fit * 2 };
  const cursor = { x: 200, y: 150 };
  const pan = panAfterCursorZoom(oldDisp, newDisp, container, { x: 0, y: 0 }, cursor);
  // 光标下的图像点缩放前后不变：光标在图片上的归一化坐标保持。
  const before = (cursor.x - ((container.width - oldDisp.width) / 2 + 0)) / oldDisp.width;
  const after = (cursor.x - ((container.width - newDisp.width) / 2 + pan.x)) / newDisp.width;
  expect(Math.abs(before - after)).toBeLessThan(1e-9);
  expect(clampPanAxis(100, 200, 50)).toBe(0);
});

test("wheel stepper: fixed 20% for lines discrete, lines value120, points discrete, points burst, and direction reversal", () => {
  let t = 0;
  const stepper = createWheelZoomStepper(() => t);

  // lines discrete notches
  expect(stepper.step(-1, "lines")).toBe(WHEEL_ZOOM_STEP);
  expect(stepper.step(1, "lines")).toBe(1 / WHEEL_ZOOM_STEP);
  expect(stepper.step(-3, "lines")).toBe(WHEEL_ZOOM_STEP);

  // lines high-res value120 (8 * -0.125 = -1.0)
  stepper.reset();
  t = 0;
  for (let i = 0; i < 7; i++) {
    expect(stepper.step(-0.125, "lines")).toBe(1);
    t += 10;
  }
  expect(stepper.step(-0.125, "lines")).toBe(WHEEL_ZOOM_STEP);

  // points discrete ticks (immediate leading 20%, next after >= 50ms)
  stepper.reset();
  t = 0;
  expect(stepper.step(-10, "points")).toBe(WHEEL_ZOOM_STEP);
  t = 60;
  expect(stepper.step(-10, "points")).toBe(WHEEL_ZOOM_STEP);

  // points rapid burst (leading 20%, throttled until accumulated >= 48)
  stepper.reset();
  t = 0;
  expect(stepper.step(-10, "points")).toBe(WHEEL_ZOOM_STEP);
  t = 16;
  expect(stepper.step(-10, "points")).toBe(1);
  t = 32;
  expect(stepper.step(-10, "points")).toBe(1);
  t = 48;
  expect(stepper.step(-10, "points")).toBe(1);
  t = 64;
  expect(stepper.step(-10, "points")).toBe(1);
  t = 80;
  expect(stepper.step(-10, "points")).toBe(WHEEL_ZOOM_STEP);

  // direction reversal resets accumulator and steps immediately
  expect(stepper.step(10, "points")).toBe(1 / WHEEL_ZOOM_STEP);
});

test("wheel over preview viewport zooms by fixed 20%", async () => {
  previewView.fit();
  const app = await openPreviewApp();
  await openPreview(app);
  const initialFit = app.texts().find((t) => /^适应 \d+%$|^100%$/.test(t));
  expect(initialFit).toBeDefined();
  const initialPct = parseInt((initialFit ?? "100").replace(/\D+/g, ""), 10);
  await app.wheel("id:preview-viewport-wrap", { y: -10 });
  await app.waitUntil(() => {
    const label = app.texts().find((t) => /^\d+%$/.test(t));
    if (!label) return false;
    return parseInt(label, 10) > initialPct;
  }, { timeout: 3000 });
  await app.wheel("id:preview-viewport-wrap", { y: 10 });
  await app.waitUntil(() => app.texts().some((t) => t === initialFit || /^\d+%$/.test(t) && Math.abs(parseInt(t, 10) - initialPct) <= 1), { timeout: 3000 });
  previewView.fit();
});

test("empty directory disables preview rail button and shows preview empty state when opened", async () => {
  const emptyApp = await open("./App.tsx", WIDE);
  await emptyApp.waitFor("id:rail-view-preview");
  expect(emptyApp.enabled("id:rail-view-preview")).toBe(false);

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 0, visible: 0, selected: 0, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 0,
          visible: 0,
          selectedCount: 0,
          revision: 1,
          viewMode: "preview",
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-view");
  expect(app.shows("id:preview-empty-state")).toBe(true);
  expect(app.texts()).toContain("没有可预览的照片");
});

test("preview shows first photo and follows selection", async () => {
  const app = await openPreviewApp();
  await openPreview(app);
  expect(previewLabel(app)).toBe(FIXTURE_NAMES[0]);
  // 网格选第二张：App 线程的 SelectSingle 改变 selectionInfo，预览当前照片跟着变。
  await app.press("id:rail-view-grid");
  await app.waitFor("id:grid-list");
  await app.press("id:grid-cell-1");
  await app.wait(200);
  await app.press("id:rail-view-preview");
  await app.waitFor("id:preview-view");
  await app.waitUntil(() => previewLabel(app) === FIXTURE_NAMES[1], { timeout: 5000 });
  expect(previewLabel(app)).toBe(FIXTURE_NAMES[1]);
});

test("toolbar buttons drive preview state", async () => {
  const app = await openPreviewApp();
  await openPreview(app);
  expect(app.shows("id:preview-toolbar")).toBe(true);
  // Fit mode displays real computed zoom percentage (e.g. "适应 51%"), not hardcoded "100%".
  const fitLabel = app.texts().find((t) => /^适应 \d+%$|^100%$/.test(t));
  expect(fitLabel).toBeDefined();
  const fitPct = parseInt((fitLabel ?? "100").replace(/\D+/g, ""), 10);
  await app.press("id:preview-zoom-in");
  await app.waitUntil(() => {
    const label = app.texts().find((t) => /^\d+%$/.test(t));
    return label != null && parseInt(label, 10) > fitPct;
  }, { timeout: 3000 });
  await app.press("id:preview-zoom-out");
  await app.waitUntil(() => app.texts().some((t) => t === fitLabel || (/^\d+%$/.test(t) && Math.abs(parseInt(t, 10) - fitPct) <= 1)), { timeout: 3000 });
  await app.press("id:preview-one-to-one");
  await app.waitUntil(() => app.texts().includes("100%"), { timeout: 3000 });
  expect(app.texts()).toContain("100%");
  await app.press("id:preview-fit");
  await app.waitUntil(() => app.texts().some((t) => t === fitLabel), { timeout: 3000 });
  // Additional GPUI HUD buttons are present.
  expect(app.shows("id:preview-center-subject")).toBe(true);
  expect(app.shows("id:preview-open-review")).toBe(true);
  expect(app.shows("id:preview-export")).toBe(true);
  expect(app.shows("id:preview-fullscreen")).toBe(true);
});

test("preview toolbar nav buttons return to grid and stay enabled", async () => {
  const app = await openPreviewApp();
  await openPreview(app);
  expect(app.shows("id:preview-back-grid")).toBe(true);
  expect(app.shows("id:preview-prev")).toBe(true);
  expect(app.shows("id:preview-next")).toBe(true);
  expect(app.enabled("id:preview-back-grid")).toBe(true);
  expect(app.enabled("id:preview-prev")).toBe(true);
  expect(app.enabled("id:preview-next")).toBe(true);
  await app.press("id:preview-back-grid");
  await app.waitFor("id:grid-view", { timeout: 5000 });
  expect(app.shows("id:grid-view")).toBe(true);
});

test("preview fits 1366x768 without overflow", async () => {
  const app = await openPreviewApp();
  await openPreview(app);
  const all = flatten(app.layoutTree() as Node[]);
  // PreviewViewport 的尺寸由 pitta-native 固定（640x420），限定检查它不越出窗口边界；
  // 其余节点仍按「不越界且不被裁剪」检查。
  const bad = all.filter((n) => {
    if (n.hidden) return false;
    const out = n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5;
    if (n.testID === "preview-viewport") return out;
    return out || n.clipped;
  });
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);
});

test("preview fits 1024x600 without horizontal overflow", async () => {
  const app = await openPreviewApp(1024, 600);
  await openPreview(app);
  const all = flatten(app.layoutTree() as Node[]);
  const overflow = all.filter((n) => !n.hidden && n.frame.x + n.frame.width > 1024.5);
  expect(overflow.map((n) => n.testID ?? n.type)).toEqual([]);
});

test("viewportStateJson includes adjust, crop and shadow_boost only when non-default", () => {
  const neutral = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, false, {
      adjust: DEFAULT_PREVIEW_ADJUST,
      crop: DEFAULT_PREVIEW_CROP,
      shadowBoost: false,
    }),
  );
  expect(neutral).toEqual({ zoom: 1, pan: { x: 0, y: 0 }, one_to_one: false });

  const normalized = normalizePreviewAdjust({
    exposure: 1.5,
    contrast: 20,
    saturation: -10,
    shadows: 15,
    highlights: -5,
    temperature: 8,
    tint: -2,
    crop: { x: 0.1, y: 0.2, w: 0.6, h: 0.5, rotation: 2.5, quarterTurns: 5, flipH: true, flipV: false },
  });
  expect(normalized.crop.quarterTurns).toBe(1);
  const baked = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, true, {
      adjust: normalized.adjust,
      crop: normalized.crop,
      shadowBoost: true,
    }),
  );
  expect(baked.one_to_one).toBe(true);
  expect(baked.shadow_boost).toBe(true);
  expect(baked.adjust.exposure).toBe(1.5);
  expect(baked.adjust.contrast).toBe(20);
  expect(baked.crop.x).toBe(0.1);
  expect(baked.crop.quarterTurns).toBe(1);
  expect(baked.crop.flipH).toBe(true);
  expect(baked.background).toBeUndefined();

  const withBg = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, false, { background: "#eaeaea" }),
  );
  expect(withBg).toEqual({ zoom: 1, pan: { x: 0, y: 0 }, one_to_one: false, background: "#eaeaea" });

  // 无裁切时传入有效 natural 逻辑自然尺寸，非恒等裁切时省略 natural 避免宽高比错位。
  const withNatural = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, true, {
      crop: DEFAULT_PREVIEW_CROP,
      natural: { width: 6000, height: 4000 },
    }),
  );
  expect(withNatural.natural).toEqual({ width: 6000, height: 4000 });
  expect(withNatural.crop).toBeUndefined();

  const croppedNoNatural = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, false, {
      crop: normalized.crop,
      natural: { width: 6000, height: 4000 },
    }),
  );
  expect(croppedNoNatural.crop).toBeDefined();
  expect(croppedNoNatural.natural).toBeUndefined();
});

test("fitScale and computeDisplayedImageRect align on PREVIEW_PAD and 1:1 zero sentinel", () => {
  expect(PREVIEW_PAD).toBe(16);
  const natural = { width: 4000, height: 2000 };
  const container = { width: 832, height: 632 };
  // 可用宽 800（832 - 32），等比缩到 800x400，fitScale 严格等于 0.2
  expect(Math.abs(fitScale(natural, container) - 0.2)).toBeLessThan(1e-9);
  const rect = computeDisplayedImageRect(natural, container, 1, { x: 0, y: 0 });
  expect(Math.abs(rect.width - 800)).toBeLessThan(1e-6);
  expect(Math.abs(rect.height - 400)).toBeLessThan(1e-6);
  expect(Math.abs(rect.x - 16)).toBeLessThan(1e-6);
  expect(Math.abs(rect.y - 116)).toBeLessThan(1e-6);

  // 1:1 哨兵 zoom=0 严格按自然像素尺寸展示（不受 ZOOM_MAX=16 截断影响）
  const ultraHiRes = { width: 12000, height: 8000 };
  const smallContainer = { width: 432, height: 332 };
  const oneToOneRect = computeDisplayedImageRect(ultraHiRes, smallContainer, 0, { x: 100, y: -50 });
  expect(Math.abs(oneToOneRect.width - 12000)).toBeLessThan(1e-6);
  expect(Math.abs(oneToOneRect.height - 8000)).toBeLessThan(1e-6);
  expect(Math.abs(oneToOneRect.x - ((432 - 12000) / 2 + 100))).toBeLessThan(1e-6);
  expect(Math.abs(oneToOneRect.y - ((332 - 8000) / 2 - 50))).toBeLessThan(1e-6);
});

test("preview bbox overlay renders subjects when showBbox is enabled", async () => {
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          shadowBoost: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [
            { index: 0, displayName: "红隼", verified: true, bbox: { x1: 0.2, y1: 0.1, x2: 0.6, y2: 0.7 } },
            { index: 1, displayName: "未知", verified: false, bbox: { x1: 0.65, y1: 0.2, x2: 0.9, y2: 0.5 } },
          ],
        },
        "StateApi.adjust": {
          exposure: 0,
          contrast: 0,
          saturation: 0,
          shadows: 0,
          highlights: 0,
          temperature: 0,
          tint: 0,
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-bbox-overlay", { timeout: 5000 });
  expect(app.shows("id:preview-bbox-0")).toBe(true);
  expect(app.shows("id:preview-bbox-1")).toBe(true);
  const bboxStyle = app.viewStyle("id:preview-bbox-0") as { borderWidths?: number[] } | null;
  if (bboxStyle?.borderWidths != null) {
    expect(bboxStyle.borderWidths[0]).toBe(3);
  }
  // 切换 1:1 放大后检测框按 zoom=0 哨兵实时放大并由 overlay 裁剪不溢出舞台
  const beforeFrame = flatten(app.layoutTree() as Node[]).find((n) => n.testID === "preview-bbox-0")?.frame;
  await app.press("id:preview-one-to-one");
  await app.waitUntil(() => app.texts().includes("100%"), { timeout: 3000 });
  const afterFrame = flatten(app.layoutTree() as Node[]).find((n) => n.testID === "preview-bbox-0")?.frame;
  expect(beforeFrame).toBeDefined();
  expect(afterFrame).toBeDefined();
  expect(afterFrame!.width).toBeGreaterThan(beforeFrame!.width);
  previewView.fit();
});

test("wheel over preview stage zooms even when bbox overlay is visible", async () => {
  previewView.fit();
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          shadowBoost: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [
            { index: 0, displayName: "红隼", verified: true, bbox: { x1: 0.2, y1: 0.2, x2: 0.8, y2: 0.8 } },
          ],
        },
        "StateApi.adjust": {
          exposure: 0,
          contrast: 0,
          saturation: 0,
          shadows: 0,
          highlights: 0,
          temperature: 0,
          tint: 0,
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-bbox-overlay", { timeout: 5000 });
  expect(app.shows("id:preview-bbox-0")).toBe(true);
  const initialFit = app.texts().find((t) => /^适应 \d+%$|^100%$/.test(t));
  expect(initialFit).toBeDefined();
  const initialPct = parseInt((initialFit ?? "100").replace(/\D+/g, ""), 10);
  await app.wheel("id:preview-stage", { y: -10 });
  await app.waitUntil(() => {
    const label = app.texts().find((t) => /^\d+%$/.test(t));
    if (!label) return false;
    return parseInt(label, 10) > initialPct;
  }, { timeout: 3000 });
  await app.wheel("id:preview-stage", { y: 10 });
  await app.waitUntil(
    () => app.texts().some((t) => t === initialFit || (/^\d+%$/.test(t) && Math.abs(parseInt(t, 10) - initialPct) <= 1)),
    { timeout: 3000 },
  );
  previewView.fit();
});

test("preview right-click dispatches OpenPhotoContextMenu when supported", async () => {
  const app = await openPreviewApp();
  await openPreview(app);
  const target = app.shows("id:preview-viewport-wrap");
  expect(target).toBe(true);
  if (typeof (app as unknown as { contextMenu?: unknown }).contextMenu === "function") {
    await (app as unknown as { contextMenu: (t: string) => Promise<void> }).contextMenu("id:preview-viewport-wrap");
  } else if (typeof (app as unknown as { rightClick?: unknown }).rightClick === "function") {
    await (app as unknown as { rightClick: (t: string) => Promise<void> }).rightClick("id:preview-viewport-wrap");
  }
});

test("filmstrip renders items, flags, adjusted badge, dispatches SelectSingle and stays visible in cropMode", async () => {
  const calls: Record<string, unknown>[] = [];
  const makeApp = (cropMode: boolean) =>
    open("./App.tsx", {
      width: 1366,
      height: 768,
      platform: "linux",
      modules: {
        "pitta-native": {
          "StateApi.snapshot": { items: 2, visible: 2, selected: 1, revision: 1, viewMode: "preview" },
          "StateApi.shell": {
            photoCount: 2,
            visible: 2,
            selectedCount: 1,
            revision: 1,
            viewMode: "preview",
            cropMode,
            cropDraft: cropMode ? { x: 0, y: 0, w: 1, h: 1, rotation: 0, quarterTurns: 0, flipH: false, flipV: false, aspectLocked: false, guide: "rule_of_thirds", guideOrientation: 0, overlayVisible: "always", straighten: false } : null,
          },
          "StateApi.selectionInfo": {
            index: 0,
            name: "sample-0.jpg",
            path: FIXTURE_FOLDER + "/sample-0.jpg",
            width: 1600,
            height: 1200,
          },
          "StateApi.items": {
            total: 2,
            items: [
              { index: 0, name: "sample-0.jpg", path: FIXTURE_FOLDER + "/sample-0.jpg", thumbPath: null, flag: "pick", hasAdjustments: true },
              { index: 1, name: "sample-1.jpg", path: FIXTURE_FOLDER + "/sample-1.jpg", thumbPath: null, flag: "reject", hasAdjustments: false },
            ],
          },
          "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
          "StateApi.dispatch": (raw: string) => {
            calls.push(JSON.parse(raw) as Record<string, unknown>);
            return { ok: true, revision: 2, domains: [] };
          },
        },
      },
    } as any);

  const app = await makeApp(false);
  await app.waitFor("id:preview-filmstrip", { timeout: 5000 });
  expect(app.shows("id:filmstrip-item-0")).toBe(true);
  expect(app.shows("id:filmstrip-item-1")).toBe(true);
  expect(app.shows("id:filmstrip-flag-0")).toBe(true);
  expect(app.shows("id:filmstrip-flag-1")).toBe(true);
  expect(app.shows("id:filmstrip-adjusted-0")).toBe(true);
  expect(app.shows("id:filmstrip-adjusted-1")).toBe(false);

  await app.press("id:filmstrip-item-1");
  await app.wait(100);
  expect(calls.some((c) => c.kind === "SelectSingle" && c.index === 1)).toBe(true);

  if (typeof (app as unknown as { contextMenu?: unknown }).contextMenu === "function") {
    await (app as unknown as { contextMenu: (t: string) => Promise<void> }).contextMenu("id:filmstrip-item-0");
    await app.wait(50);
    expect(calls.some((c) => c.kind === "OpenPhotoContextMenu")).toBe(true);
  }

  const cropApp = await makeApp(true);
  await cropApp.waitFor("id:crop-overlay", { timeout: 5000 });
  // Matches GPUI gpui-06-crop-real.png: filmstrip remains visible during crop mode.
  expect(cropApp.shows("id:preview-filmstrip")).toBe(true);
  expect(cropApp.shows("id:crop-readout")).toBe(true);
  expect(cropApp.shows("id:crop-flip-h")).toBe(true);
  expect(cropApp.shows("id:crop-flip-v")).toBe(true);
  expect(cropApp.shows("id:crop-aspect-1:1")).toBe(true);
});

test("filmstrip renders thumbnail image with src when thumbPath is provided", async () => {
  const thumbFile = FIXTURE_FOLDER + "/sample-0.jpg";
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "sample-0.jpg",
          path: thumbFile,
          width: 1600,
          height: 1200,
        },
        "StateApi.items": {
          total: 1,
          items: [
            { index: 0, name: "sample-0.jpg", path: thumbFile, thumbPath: thumbFile, flag: "none", hasAdjustments: false },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
      },
    },
  } as any);
  await app.waitFor("id:filmstrip-thumb-0", { timeout: 5000 });
  expect(app.shows("id:filmstrip-thumb-0")).toBe(true);
  expect(app.shows("id:filmstrip-placeholder-0")).toBe(false);
});

test("compare mode renders two side-by-side viewports and pick buttons", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 2, visible: 2, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 2,
          visible: 2,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          compareMode: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "sample-0.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 1600,
          height: 1200,
        },
        "StateApi.items": {
          total: 2,
          items: [
            { index: 0, name: "sample-0.jpg", path: FIXTURE_FOLDER + "/sample-0.jpg", flag: "none" },
            { index: 1, name: "sample-1.jpg", path: FIXTURE_FOLDER + "/sample-1.jpg", flag: "none" },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-compare-stage", { timeout: 5000 });
  expect(app.shows("id:preview-compare-left")).toBe(true);
  expect(app.shows("id:preview-compare-right")).toBe(true);
  expect(app.shows("id:preview-compare-pick-left")).toBe(true);
  expect(app.shows("id:preview-compare-pick-right")).toBe(true);
  await app.press("id:preview-compare-pick-right");
  await app.wait(100);
  expect(calls.some((c) => c.kind === "SelectSingle" && c.index === 1)).toBe(true);
  expect(calls.some((c) => c.kind === "SetFlag" && c.flag === "pick")).toBe(true);
});

test("before/after toggle omits adjust/crop and shows pill; quick toolbar buttons dispatch toggles", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          shadowBoost: false,
          compareMode: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "sample-0.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 1600,
          height: 1200,
        },
        "StateApi.adjust": {
          exposure: 1.5,
          contrast: 20,
          saturation: 0,
          shadows: 0,
          highlights: 0,
          temperature: 0,
          tint: 0,
          crop: { x: 0.1, y: 0.1, w: 0.8, h: 0.8, rotation: 0, quarterTurns: 0, flipH: false, flipV: false },
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-before-after", { timeout: 5000 });
  expect(app.shows("id:preview-before-after-pill")).toBe(false);
  await app.press("id:preview-before-after");
  await app.waitFor("id:preview-before-after-pill", { timeout: 3000 });
  expect(app.texts()).toContain("对比原图");
  // 状态 JSON 在 before/after 开启时不传 extras（纯 zoom/pan/one_to_one）。
  const cleanJson = JSON.parse(viewportStateJson(1, { x: 0, y: 0 }, false));
  expect(cleanJson.adjust).toBe(undefined);
  expect(cleanJson.crop).toBe(undefined);
  expect(cleanJson.shadow_boost).toBe(undefined);

  await app.press("id:preview-toggle-bbox");
  await app.press("id:preview-toggle-shadow");
  await app.press("id:preview-compare");
  await app.wait(100);
  expect(calls.some((c) => c.kind === "ToggleBbox")).toBe(true);
  expect(calls.some((c) => c.kind === "ToggleShadowBoost")).toBe(true);
  expect(calls.some((c) => c.kind === "ToggleCompare")).toBe(true);
});

test("compare helpers: multi-select init, active-side filmstrip pick, auto-swap and candidate stepping", () => {
  const list = [
    { index: 0, name: "a.jpg", path: "/p/a.jpg", width: 4000, height: 3000 },
    { index: 1, name: "b.jpg", path: "/p/b.jpg", width: 3000, height: 2000 },
    { index: 2, name: "c.jpg", path: "/p/c.jpg", width: 6000, height: 4000 },
  ];
  // 多选 >= 2 张直取前两张作为参考/候选
  const fromMulti = resolveInitialComparePair(list, [2, 0, 1], list[2]);
  expect(fromMulti.left?.index).toBe(2);
  expect(fromMulti.right?.index).toBe(0);

  // 单选时配对下一张
  const fromSingle = resolveInitialComparePair(list, [1], list[1]);
  expect(fromSingle.left?.index).toBe(1);
  expect(fromSingle.right?.index).toBe(2);

  // 默认激活右图，选新图仅替换右图，左图锁定
  const pickedRight = applyComparePick(fromMulti, "right", list[1]);
  expect(pickedRight.left?.index).toBe(2);
  expect(pickedRight.right?.index).toBe(1);

  // 右图激活时点到左图当前索引自动互换左右
  const autoSwapped = applyComparePick(pickedRight, "right", list[2]);
  expect(autoSwapped.left?.index).toBe(1);
  expect(autoSwapped.right?.index).toBe(2);

  // 切换激活左图后选新图仅替换左图
  const pickedLeft = applyComparePick(autoSwapped, "left", list[0]);
  expect(pickedLeft.left?.index).toBe(0);
  expect(pickedLeft.right?.index).toBe(2);

  // 锁定左图 0，右图步进跳过 0
  expect(stepCompareCandidate(list, list[0], list[2], 1)?.index).toBe(1);
  expect(stepCompareCandidate(list, list[0], list[1], -1)?.index).toBe(2);

  const swapped = swapComparePair(pickedLeft);
  expect(swapped.left?.index).toBe(2);
  expect(swapped.right?.index).toBe(0);
});

test("compare mode supports multi-select entry, filmstrip left/right picking, swap, stepping, reject and 1366x768 layout", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 3, visible: 3, selected: 2, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 3,
          visible: 3,
          selectedCount: 2,
          revision: 1,
          viewMode: "preview",
          compareMode: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 2,
          name: "c.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          selectedIndices: [2, 0],
        },
        "StateApi.items": {
          total: 3,
          items: [
            { index: 0, name: "a.jpg", path: FIXTURE_FOLDER + "/sample-0.jpg", width: 1600, height: 1200, flag: "none" },
            { index: 1, name: "b.jpg", path: FIXTURE_FOLDER + "/sample-1.jpg", width: 1600, height: 1200, flag: "none" },
            { index: 2, name: "c.jpg", path: FIXTURE_FOLDER + "/sample-0.jpg", width: 4000, height: 3000, flag: "none" },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:preview-compare-stage", { timeout: 5000 });
  // 多选 [2, 0] 直进对比：左图参考 c.jpg、右图候选 a.jpg，胶片条同步标出参考/候选
  expect(app.shows("id:filmstrip-compare-left-2")).toBe(true);
  expect(app.shows("id:filmstrip-compare-right-0")).toBe(true);
  expect(app.accessibility("id:preview-compare-right")?.selected).toBe(true);
  expect(app.accessibility("id:preview-compare-left")?.selected).toBe(false);

  // 1366x768 零横向溢出
  const overflow = flatten(app.layoutTree() as Node[]).filter(
    (n) => !n.hidden && (n.frame.x < -0.5 || n.frame.x + n.frame.width > 1366.5),
  );
  expect(overflow.map((n) => n.testID ?? n.type)).toEqual([]);

  // 默认激活右图：点胶片条 b.jpg (index=1) 换右图，左图仍锁定 c.jpg (index=2)
  await app.press("id:filmstrip-item-1");
  await app.waitFor("id:filmstrip-compare-right-1", { timeout: 3000 });
  expect(app.shows("id:filmstrip-compare-left-2")).toBe(true);

  // 点击左图顶栏切换激活侧 -> 点胶片条 a.jpg (index=0) 换左图，右图仍保留 b.jpg (index=1)
  await app.press("id:preview-compare-header-left");
  await app.wait(60);
  expect(app.accessibility("id:preview-compare-left")?.selected).toBe(true);
  await app.press("id:filmstrip-item-0");
  await app.waitFor("id:filmstrip-compare-left-0", { timeout: 3000 });
  expect(app.shows("id:filmstrip-compare-right-1")).toBe(true);

  // 点击互换：左图变 1，右图变 0
  await app.press("id:preview-compare-swap");
  await app.waitFor("id:filmstrip-compare-left-1", { timeout: 3000 });
  expect(app.shows("id:filmstrip-compare-right-0")).toBe(true);

  // 右图顶栏「下一张」跳过左图 1 切到 2
  await app.press("id:preview-compare-next-right");
  await app.waitFor("id:filmstrip-compare-right-2", { timeout: 3000 });
  expect(app.shows("id:filmstrip-compare-left-1")).toBe(true);

  // 右图淘汰按钮派发 SelectSingle(2) + SetFlag("reject")
  await app.press("id:preview-compare-reject-right");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "SelectSingle" && c.index === 2)).toBe(true);
  expect(calls.some((c) => c.kind === "SetFlag" && c.flag === "reject")).toBe(true);
});

test("previewCropProj: project/unproject round-trips under crop, rotation, quarterTurns and flips", () => {
  const cases = [
    { x: 0, y: 0, w: 1, h: 1, rotation: 0, quarterTurns: 0, flipH: false, flipV: false },
    { x: 0.2, y: 0.1, w: 0.5, h: 0.6, rotation: 0, quarterTurns: 0, flipH: false, flipV: false },
    { x: 0.15, y: 0.2, w: 0.6, h: 0.5, rotation: 0, quarterTurns: 1, flipH: false, flipV: false },
    { x: 0.1, y: 0.15, w: 0.7, h: 0.6, rotation: 0, quarterTurns: 2, flipH: true, flipV: false },
    { x: 0.2, y: 0.2, w: 0.5, h: 0.5, rotation: 0, quarterTurns: 3, flipH: false, flipV: true },
    { x: 0.2, y: 0.2, w: 0.6, h: 0.6, rotation: 12, quarterTurns: 0, flipH: false, flipV: false },
    { x: 0.25, y: 0.25, w: 0.5, h: 0.5, rotation: -8.5, quarterTurns: 1, flipH: true, flipV: true },
  ];
  for (const crop of cases) {
    const pt = { u: 0.48, v: 0.52 };
    const projected = projectPointOrigToCropped(pt.u, pt.v, crop, 4000, 3000);
    const back = unprojectPointCroppedToOrig(projected.x, projected.y, crop, 4000, 3000);
    expect(back).not.toBeNull();
    expect(Math.abs(back!.x - pt.u)).toBeLessThan(1e-4);
    expect(Math.abs(back!.y - pt.v)).toBeLessThan(1e-4);
  }

  // 轴对齐子裁切精确投影与出界过滤
  const subCrop = { x: 0.2, y: 0.2, w: 0.5, h: 0.5, rotation: 0, quarterTurns: 0, flipH: false, flipV: false };
  const projBox = projectBboxOrigToCropped({ x1: 0.3, y1: 0.3, x2: 0.6, y2: 0.6 }, subCrop, 4000, 3000);
  expect(projBox).not.toBeNull();
  expect(Math.abs(projBox!.x1 - 0.2)).toBeLessThan(1e-6);
  expect(Math.abs(projBox!.y1 - 0.2)).toBeLessThan(1e-6);
  expect(Math.abs(projBox!.x2 - 0.8)).toBeLessThan(1e-6);
  expect(Math.abs(projBox!.y2 - 0.8)).toBeLessThan(1e-6);
  expect(projectBboxOrigToCropped({ x1: 0.0, y1: 0.0, x2: 0.1, y2: 0.1 }, subCrop, 4000, 3000)).toBeNull();

  // 裁切输出尺寸在 90° 旋转时交换宽高
  const rot90Crop = { x: 0, y: 0, w: 1, h: 1, rotation: 0, quarterTurns: 1, flipH: false, flipV: false };
  expect(cropOutputDimensions(rot90Crop, 4000, 3000)).toEqual({ width: 3000, height: 4000 });
  expect(cropOutputDimensions(subCrop, 4000, 3000)).toEqual({ width: 2000, height: 1500 });

  // 框选反投影回原图归一化坐标
  const unprojBox = unprojectBboxCroppedToOrig({ x1: 0.2, y1: 0.2, x2: 0.8, y2: 0.8 }, subCrop, 4000, 3000);
  expect(Math.abs(unprojBox.x1 - 0.3)).toBeLessThan(1e-5);
  expect(Math.abs(unprojBox.y1 - 0.3)).toBeLessThan(1e-5);
  expect(Math.abs(unprojBox.x2 - 0.6)).toBeLessThan(1e-5);
  expect(Math.abs(unprojBox.y2 - 0.6)).toBeLessThan(1e-5);
});

test("previewCropProj: region drag, escape priority, hit-test, sort order and badge formatting", () => {
  expect(startsRegionDrag(false, false)).toBe(false);
  expect(startsRegionDrag(true, false)).toBe(true);
  expect(startsRegionDrag(false, true)).toBe(true);

  expect(regionEscapeAction(true, true, true)).toBe("cancel_drag");
  expect(regionEscapeAction(false, true, true)).toBe("clear_box");
  expect(regionEscapeAction(false, false, true)).toBe("exit_mode");
  expect(regionEscapeAction(false, false, false)).toBe("none");

  // 框选坐标归一化与越界夹紧
  const rect = { x: 100, y: 50, width: 400, height: 200 };
  const dragged = regionBboxFromDrag({ x: 300, y: 150 }, { x: 50, y: 300 }, rect);
  expect(dragged).toEqual({ x1: 0, y1: 0.5, x2: 0.5, y2: 1 });
  expect(isValidRegionBbox(dragged)).toBe(true);
  expect(isValidRegionBbox({ x1: 0.5, y1: 0.5, x2: 0.505, y2: 0.505 })).toBe(false);
  expect(regionBboxFromDrag({ x: 0, y: 0 }, { x: 10, y: 10 }, { x: 0, y: 0, width: 0, height: 0 })).toBeNull();

  // 小框优先命中与绘制顺序（大框在下、小框在上、选中框最上）
  const subjects = [
    { index: 0, bbox: { x1: 0.1, y1: 0.1, x2: 0.9, y2: 0.9 } },
    { index: 1, bbox: { x1: 0.3, y1: 0.3, x2: 0.5, y2: 0.5 } },
    { index: 2, bbox: { x1: 0.6, y1: 0.6, x2: 0.85, y2: 0.85 } },
  ];
  expect(hitTestSubject(subjects, 0.4, 0.4)).toBe(1);
  expect(hitTestSubject(subjects, 0.15, 0.15)).toBe(0);
  expect(hitTestSubject(subjects, 0.05, 0.05)).toBeNull();
  expect(sortSubjectsForOverlay(subjects, 0).map((s) => s.index)).toEqual([2, 1, 0]);
  expect(sortSubjectsForOverlay(subjects, null).map((s) => s.index)).toEqual([0, 2, 1]);

  // 角标格式与置信度格式
  expect(formatSubjectBadgeLabel(0, "普通翠鸟", 120)).toBe("#1 普通翠鸟");
  expect(formatSubjectBadgeLabel(0, "普通翠鸟", 75)).toBe("#1");
  expect(formatSubjectBadgeLabel(1, "<未识别>", 200)).toBe("#2");
  expect(formatSubjectBadgeLabel(2, "", 200)).toBe("#3");
  expect(formatOverlayConfidence(0.942)).toBe("94%");
  expect(formatOverlayConfidence(88.4)).toBe("88%");
  expect(formatOverlayConfidence(null)).toBeNull();
});

test("Shift+drag triggers RecognizeRegion, renders 3px box with cancel button, and cancel dispatches CancelRegionRecognize", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionSelectMode: false,
          regionRecognizing: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-viewport-wrap", { timeout: 5000 });
  // 常态无模式胶囊
  expect(app.shows("id:preview-active-mode-pill")).toBe(false);

  // Shift + 拖拽框选触发 RecognizeRegion
  await app.keyboard.down("shift");
  await app.drag("id:preview-viewport-wrap", { x: 140, y: 110 });
  await app.keyboard.up("shift");
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });

  const recogCmd = calls.find((c) => c.kind === "RecognizeRegion") as
    | { kind: string; bbox?: { x1: number; y1: number; x2: number; y2: number } }
    | undefined;
  expect(recogCmd).toBeDefined();
  expect(recogCmd!.bbox).toBeDefined();
  expect(recogCmd!.bbox!.x2).toBeGreaterThan(recogCmd!.bbox!.x1);
  expect(recogCmd!.bbox!.y2).toBeGreaterThan(recogCmd!.bbox!.y1);
  expect(recogCmd!.bbox!.x1).toBeGreaterThanOrEqual(0);
  expect(recogCmd!.bbox!.x2).toBeLessThanOrEqual(1);

  const regionStyle = app.viewStyle("id:preview-region-bbox") as { borderWidths?: number[] } | null;
  if (regionStyle?.borderWidths != null) {
    expect(regionStyle.borderWidths[0]).toBe(3);
  }
  expect(app.shows("id:preview-region-bbox-cancel")).toBe(true);
  expect(app.shows("id:preview-active-mode-pill")).toBe(true);
  expect(app.texts()).toContain("已框选");

  // 点击框右上角 × 清除框选并取消识别
  await app.press("id:preview-region-bbox-cancel");
  await app.wait(80);
  expect(app.shows("id:preview-region-bbox")).toBe(false);
  expect(calls.some((c) => c.kind === "CancelRegionRecognize")).toBe(true);
});

test("regionSelectMode drag, right-click cancel (no context menu), Esc priority and HUD toggle", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionSelectMode: true,
          regionRecognizing: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-active-mode-pill", { timeout: 5000 });
  expect(app.shows("id:preview-toggle-region")).toBe(true);
  expect(app.texts()).toContain("框选模式");

  // 框选模式下直接左键拖拽画框
  await app.drag("id:preview-viewport-wrap", { x: 120, y: 100 });
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);

  // 右键取消并清除选框，且不弹照片右键菜单
  await app.rightClick("id:preview-viewport-wrap");
  await app.wait(80);
  expect(app.shows("id:preview-region-bbox")).toBe(false);
  expect(calls.some((c) => c.kind === "CancelRegionRecognize")).toBe(true);
  expect(calls.some((c) => c.kind === "OpenPhotoContextMenu")).toBe(false);

  // 再次画框后按 Esc 分两步取消：第 1 次清框，第 2 次退出框选模式
  calls.length = 0;
  await app.drag("id:preview-viewport-wrap", { x: 120, y: 90 });
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });
  await app.keyboard.press("escape");
  await app.wait(80);
  expect(app.shows("id:preview-region-bbox")).toBe(false);
  expect(calls.some((c) => c.kind === "CancelRegionRecognize")).toBe(true);
  expect(calls.some((c) => c.kind === "ToggleRegionSelect")).toBe(false);

  await app.keyboard.press("escape");
  await app.wait(80);
  expect(calls.some((c) => c.kind === "ToggleRegionSelect" && c.enabled === false)).toBe(true);
  expect(app.shows("id:preview-active-mode-pill")).toBe(false);

  // 底部 HUD 框选按钮触发 ToggleRegionSelect
  calls.length = 0;
  await app.press("id:preview-toggle-region");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "ToggleRegionSelect")).toBe(true);
});

test("SubjectBboxOverlay renders #index species badge, narrow-box #index fallback, verified check, select and delete", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          selectedSubjectIndex: 0,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "birds.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [
            { index: 0, displayName: "普通翠鸟", verified: true, bbox: { x1: 0.1, y1: 0.15, x2: 0.5, y2: 0.7 } },
            { index: 1, displayName: "白鹭", needsReview: true, bbox: { x1: 0.58, y1: 0.2, x2: 0.64, y2: 0.45 } },
            { index: 2, displayName: "<未识别>", unrecognized: true, bbox: { x1: 0.7, y1: 0.2, x2: 0.95, y2: 0.55 } },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-bbox-overlay", { timeout: 5000 });
  const texts = app.texts();
  // 宽框显示 #1 普通翠鸟，窄框 (< 76px) 退化为 #2，未识别退化为 #3
  expect(texts).toContain("#1 普通翠鸟");
  expect(texts).toContain("#2");
  expect(texts.includes("#2 白鹭")).toBe(false);
  expect(texts).toContain("#3");
  expect(app.shows("id:preview-subject-verified-0")).toBe(true);
  expect(app.shows("id:preview-subject-verified-1")).toBe(false);
  expect(app.shows("id:preview-subject-delete-0")).toBe(true);
  expect(app.shows("id:preview-subject-delete-1")).toBe(false);

  // 所有主体检测框保持 3px 线宽
  for (const id of ["id:preview-bbox-0", "id:preview-bbox-1", "id:preview-bbox-2"]) {
    const st = app.viewStyle(id) as { borderWidths?: number[] } | null;
    if (st?.borderWidths != null) {
      expect(st.borderWidths[0]).toBe(3);
    }
  }

  // 点击未选中主体角标派发 SelectSubject
  await app.press("id:preview-bbox-badge-2");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "SelectSubject" && c.index === 2)).toBe(true);
  expect(app.shows("id:preview-subject-delete-2")).toBe(true);

  // 点击选中框右上角删除 × 派发 DeleteSubject
  await app.press("id:preview-subject-delete-2");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "DeleteSubject" && c.index === 2)).toBe(true);
});

test("SubjectBboxOverlay falls back to taxonBbox with #1 badge when subjects is empty", async () => {
  previewView.fit();
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "legacy.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
          taxonBbox: { x1: 0.25, y1: 0.2, x2: 0.75, y2: 0.8 },
          recognitionStatus: "needs_review",
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
      },
    },
  } as any);
  await app.waitFor("id:preview-bbox-fallback", { timeout: 5000 });
  expect(app.shows("id:preview-bbox-fallback-badge")).toBe(true);
  expect(app.texts()).toContain("#1");
  const st = app.viewStyle("id:preview-bbox-fallback") as { borderWidths?: number[] } | null;
  if (st?.borderWidths != null) {
    expect(st.borderWidths[0]).toBe(3);
  }
});

test("SubjectBboxOverlay projects subject bbox through active non-destructive crop", async () => {
  previewView.fit();
  const makeCroppedApp = (crop: Record<string, unknown> | null) =>
    open("./App.tsx", {
      width: 1366,
      height: 768,
      platform: "linux",
      modules: {
        "pitta-native": {
          "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
          "StateApi.shell": {
            photoCount: 1,
            visible: 1,
            selectedCount: 1,
            revision: 1,
            viewMode: "preview",
            showBbox: true,
            cropMode: false,
            cropDraft: null,
          },
          "StateApi.selectionInfo": {
            index: 0,
            name: "cropped.jpg",
            path: FIXTURE_FOLDER + "/sample-0.jpg",
            width: 4000,
            height: 3000,
            subjects: [
              { index: 0, displayName: "普通翠鸟", verified: true, bbox: { x1: 0.3, y1: 0.3, x2: 0.6, y2: 0.6 } },
            ],
          },
          "StateApi.adjust": {
            exposure: 0,
            contrast: 0,
            saturation: 0,
            shadows: 0,
            highlights: 0,
            temperature: 0,
            tint: 0,
            ...(crop != null ? { crop } : {}),
          },
        },
      },
    } as any);

  const uncropped = await makeCroppedApp(null);
  await uncropped.waitFor("id:preview-bbox-0", { timeout: 5000 });
  const uncroppedBox = flatten(uncropped.layoutTree() as Node[]).find((n) => n.testID === "preview-bbox-0")?.frame;

  const cropped = await makeCroppedApp({
    x: 0.2,
    y: 0.2,
    w: 0.5,
    h: 0.5,
    rotation: 0,
    quarterTurns: 0,
    flipH: false,
    flipV: false,
  });
  await cropped.waitFor("id:preview-bbox-0", { timeout: 5000 });
  const croppedBox = flatten(cropped.layoutTree() as Node[]).find((n) => n.testID === "preview-bbox-0")?.frame;

  expect(uncroppedBox).toBeDefined();
  expect(croppedBox).toBeDefined();
  // 原图占宽 30%，裁切至 50% 画面后应投影占宽 60%（宽度约翻倍）
  expect(croppedBox!.width).toBeGreaterThan(uncroppedBox!.width * 1.8);
});

test("PluginPreviewOverlay renders 3px boxes with label/confidence, dispatches clickable action, and never blocks wheel zoom", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          selectedSubjectIndex: 0,
          pluginPreviewOverlays: [
            {
              bbox: { x1: 0.15, y1: 0.15, x2: 0.85, y2: 0.85 },
              label: "姿态检测",
              confidence: 0.94,
              clickableAction: "inspect_pose",
              pluginId: "com.pitta.pose",
              slotId: "preview",
            },
          ],
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [
            { index: 0, displayName: "普通翠鸟", verified: true, bbox: { x1: 0.2, y1: 0.2, x2: 0.8, y2: 0.8 } },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-plugin-overlay-0", { timeout: 5000 });
  expect(app.shows("id:preview-plugin-overlay-badge-0")).toBe(true);
  const texts = app.texts();
  expect(texts).toContain("姿态检测");
  expect(texts).toContain("94%");
  const st = app.viewStyle("id:preview-plugin-overlay-0") as { borderWidths?: number[] } | null;
  if (st?.borderWidths != null) {
    expect(st.borderWidths[0]).toBe(3);
  }

  await app.press("id:preview-plugin-overlay-badge-0");
  await app.wait(60);
  expect(
    calls.some(
      (c) =>
        c.kind === "PluginOverlayAction" &&
        c.pluginId === "com.pitta.pose" &&
        c.slotId === "preview" &&
        c.actionId === "inspect_pose",
    ),
  ).toBe(true);

  // 叠加主体框 + 插件标注框同时显示时，舞台滚轮缩放绝不被拦截
  const initialFit = texts.find((t) => /^适应 \d+%$|^100%$/.test(t));
  expect(initialFit).toBeDefined();
  const initialPct = parseInt((initialFit ?? "100").replace(/\D+/g, ""), 10);
  await app.wheel("id:preview-stage", { y: -10 });
  await app.waitUntil(() => {
    const label = app.texts().find((t) => /^\d+%$/.test(t));
    return label != null && parseInt(label, 10) > initialPct;
  }, { timeout: 3000 });
  previewView.fit();
});

test("clicking inside overlapping subject bbox body selects smaller box, and recognizing pill cancels cleanly", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionRecognizing: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "overlap.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [
            { index: 0, displayName: "苍鹭", bbox: { x1: 0.1, y1: 0.1, x2: 0.9, y2: 0.9 } },
            { index: 1, displayName: "普通翠鸟", bbox: { x1: 0.35, y1: 0.35, x2: 0.65, y2: 0.65 } },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-bbox-overlay", { timeout: 5000 });
  // 识别中胶囊展示「框选识别中」与「取消」按钮
  expect(app.shows("id:preview-active-mode-pill")).toBe(true);
  expect(app.texts()).toContain("框选识别中");
  expect(app.shows("id:preview-region-cancel")).toBe(true);
  await app.press("id:preview-region-cancel");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "CancelRegionRecognize")).toBe(true);

  // 点击重叠中心（不点角标，直接点舞台中心 = 小框 #1 内部）：命中面积更小的 index=1
  calls.length = 0;
  await app.press("id:preview-viewport-wrap");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "SelectSubject" && c.index === 1)).toBe(true);
});

test("Shift+drag under active crop unprojects region bbox back into original image coordinates", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "cropped-drag.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": {
          exposure: 0,
          contrast: 0,
          saturation: 0,
          shadows: 0,
          highlights: 0,
          temperature: 0,
          tint: 0,
          crop: { x: 0.2, y: 0.2, w: 0.5, h: 0.5, rotation: 0, quarterTurns: 0, flipH: false, flipV: false },
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-viewport-wrap", { timeout: 5000 });
  await app.keyboard.down("shift");
  await app.drag("id:preview-viewport-wrap", { x: 100, y: 80 });
  await app.keyboard.up("shift");
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });

  const recogCmd = calls.find((c) => c.kind === "RecognizeRegion") as
    | { kind: string; bbox?: { x1: number; y1: number; x2: number; y2: number } }
    | undefined;
  expect(recogCmd).toBeDefined();
  const b = recogCmd!.bbox!;
  // 裁切区间为 [0.2, 0.7] × [0.2, 0.7]，画布中心往右下拖动应严格反投影落在该子区间内
  expect(b.x1).toBeGreaterThanOrEqual(0.2);
  expect(b.y1).toBeGreaterThanOrEqual(0.2);
  expect(b.x2).toBeLessThanOrEqual(0.7001);
  expect(b.y2).toBeLessThanOrEqual(0.7001);
  expect(b.x2).toBeGreaterThan(b.x1);
  expect(b.y2).toBeGreaterThan(b.y1);
});

test("regionRecognizing true->false and external regionSelectMode exit auto-clear region bbox", async () => {
  // 纯跃迁逻辑单测
  expect(
    shouldClearRegionOnShellTransition(
      { regionRecognizing: true, regionSelectMode: false },
      { regionRecognizing: false, regionSelectMode: false },
    ),
  ).toBe(true);
  expect(
    shouldClearRegionOnShellTransition(
      { regionRecognizing: false, regionSelectMode: true },
      { regionRecognizing: false, regionSelectMode: false },
    ),
  ).toBe(true);
  expect(
    shouldClearRegionOnShellTransition(
      { regionRecognizing: false, regionSelectMode: false },
      { regionRecognizing: true, regionSelectMode: false },
    ),
  ).toBe(false);
  expect(
    shouldClearRegionOnShellTransition(
      { regionRecognizing: true, regionSelectMode: true },
      { regionRecognizing: true, regionSelectMode: false },
    ),
  ).toBe(false);

  // 真实 pitta-native 闭环：打开框选模式 → 拖拽框选 → 识别结束（regionRecognizing true->false）后自动清框；
  // 退出框选模式（ToggleRegionSelect）胶囊同步隐藏。
  previewView.fit();
  const app = await openPreviewApp();
  await openPreview(app);
  await app.press("id:preview-toggle-region");
  await app.waitFor("id:preview-active-mode-pill", { timeout: 3000 });
  expect(app.texts()).toContain("框选模式");

  await app.drag("id:preview-viewport-wrap", { x: 120, y: 90 });
  // 无论识别快速成功或因无模型权重快速结束，最终 regionRecognizing 回到 false 时临时框选矩形必须自动收起
  await app.waitUntil(() => !app.shows("id:preview-region-bbox"), { timeout: 5000 });
  expect(app.shows("id:preview-region-bbox")).toBe(false);

  // 点击 HUD 框选按钮再次切换关闭框选模式，胶囊随之消失
  await app.press("id:preview-toggle-region");
  await app.waitUntil(() => !app.shows("id:preview-active-mode-pill"), { timeout: 3000 });
  expect(app.shows("id:preview-active-mode-pill")).toBe(false);
});

test("pressing plugin overlay badge or mode pill never locks subsequent canvas drags", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  // 1. 非框选态下点击插件角标后，再做 Shift+拖拽框选，不应被 suppressViewportPointer 卡死
  const badgeApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionSelectMode: false,
          regionRecognizing: false,
          pluginPreviewOverlays: [
            {
              bbox: { x1: 0.1, y1: 0.1, x2: 0.4, y2: 0.4 },
              label: "标注动作",
              confidence: 0.9,
              clickableAction: "run_action",
              pluginId: "com.pitta.pose",
              slotId: "preview",
            },
          ],
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await badgeApp.waitFor("id:preview-plugin-overlay-badge-0", { timeout: 5000 });
  await badgeApp.press("id:preview-plugin-overlay-badge-0");
  await badgeApp.wait(60);
  expect(calls.some((c) => c.kind === "PluginOverlayAction" && c.actionId === "run_action")).toBe(true);

  await badgeApp.keyboard.down("shift");
  await badgeApp.drag("id:preview-viewport-wrap", { x: 120, y: 90 });
  await badgeApp.keyboard.up("shift");
  await badgeApp.waitFor("id:preview-region-bbox", { timeout: 3000 });
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);

  // 2. 点击模式胶囊「清除」按钮后，再立即做下一次框选拖拽仍正常生效
  calls.length = 0;
  await badgeApp.press("id:preview-region-clear");
  await badgeApp.wait(60);
  expect(badgeApp.shows("id:preview-region-bbox")).toBe(false);

  // 3. 在框选态模式胶囊本体位置点按（非按钮区）后，再做画布框选拖拽仍正常生效
  const modeCalls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionSelectMode: true,
          regionRecognizing: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          modeCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-active-mode-pill", { timeout: 5000 });
  await app.drag("id:preview-active-mode-pill", { x: 0, y: 0 });
  await app.wait(40);
  await app.drag("id:preview-viewport-wrap", { x: 110, y: 80 });
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });
  expect(modeCalls.some((c) => c.kind === "RecognizeRegion")).toBe(true);
});

test("previewMinimap: show threshold, geometry clamping and click-to-pan", () => {
  const container = { width: 900, height: 600 };
  const natural = { width: 4000, height: 3000 };
  const fit = fitScale(natural, container);
  const fitDisp = { width: natural.width * fit, height: natural.height * fit };

  expect(shouldShowMinimap(1, fit, fitDisp, container)).toBe(false);
  expect(shouldShowMinimap(1.04, fit, { width: fitDisp.width * 1.04, height: fitDisp.height * 1.04 }, container)).toBe(false);
  expect(shouldShowMinimap(2, fit, { width: fitDisp.width * 2, height: fitDisp.height * 2 }, container)).toBe(true);
  expect(shouldShowMinimap(0, fit, natural, container)).toBe(true);

  // 小图 1:1 仍完整可见时不显示导航缩略图
  const small = { width: 400, height: 300 };
  expect(shouldShowMinimap(0, fitScale(small, container), small, container)).toBe(false);

  // 横图几何与极端平移钳制
  const disp = { width: 2000, height: 1000 };
  const vp = { width: 1000, height: 500 };
  const g = minimapGeometry(disp, vp, { x: 0, y: 0 });
  expect(g).not.toBeNull();
  expect(Math.abs(g!.thumbRect.width - 128)).toBeLessThan(1e-6);
  expect(Math.abs(g!.thumbRect.height - 64)).toBeLessThan(1e-6);
  expect(Math.abs(g!.viewportRect.width - 64)).toBeLessThan(1e-6);
  expect(Math.abs(g!.viewportRect.height - 32)).toBeLessThan(1e-6);

  const gTl = minimapGeometry(disp, vp, { x: 9999, y: 9999 })!;
  expect(Math.abs(gTl.viewportRect.x - gTl.thumbRect.x)).toBeLessThan(1e-6);
  expect(Math.abs(gTl.viewportRect.y - gTl.thumbRect.y)).toBeLessThan(1e-6);

  const gBr = minimapGeometry(disp, vp, { x: -9999, y: -9999 })!;
  expect(Math.abs(gBr.viewportRect.x + gBr.viewportRect.width - (gBr.thumbRect.x + gBr.thumbRect.width))).toBeLessThan(1e-6);
  expect(Math.abs(gBr.viewportRect.y + gBr.viewportRect.height - (gBr.thumbRect.y + gBr.thumbRect.height))).toBeLessThan(1e-6);

  // 点击中心归零，点击左上角/右下角钳制到视口边缘
  const centerPan = minimapClickToPan(
    { x: g!.thumbRect.x + g!.thumbRect.width * 0.5, y: g!.thumbRect.y + g!.thumbRect.height * 0.5 },
    g!,
    disp,
    vp,
  );
  expect(Math.abs(centerPan.x)).toBeLessThan(1e-6);
  expect(Math.abs(centerPan.y)).toBeLessThan(1e-6);

  const tlPan = minimapClickToPan({ x: g!.thumbRect.x, y: g!.thumbRect.y }, g!, disp, vp);
  expect(Math.abs(tlPan.x - 500)).toBeLessThan(1e-6);
  expect(Math.abs(tlPan.y - 250)).toBeLessThan(1e-6);

  expect(minimapGeometry({ width: 0, height: 100 }, vp, { x: 0, y: 0 })).toBeNull();
  expect(minimapZoomPercent(0, true, disp, natural)).toBe(100);
  expect(MINIMAP_W).toBe(136);
  expect(MINIMAP_H).toBe(96);
});

test("viewportStateJson passes clipping and focus_peaking when active and omits when off or beforeAfter", async () => {
  const offJson = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, false, {
      clipping: false,
      focusPeaking: { mode: "off", color: "green", sensitivity: "medium" },
    }),
  );
  expect(offJson.clipping).toBeUndefined();
  expect(offJson.focus_peaking).toBeUndefined();

  const onJson = JSON.parse(
    viewportStateJson(1, { x: 0, y: 0 }, false, {
      clipping: true,
      focusPeaking: { mode: "details", color: "cyan", sensitivity: "high" },
    }),
  );
  expect(onJson.clipping).toBe(true);
  expect(onJson.focus_peaking).toEqual({ mode: "details", color: "cyan", sensitivity: "high" });

  // buildPreviewViewportStateJson：正常态透传 clipping/focus_peaking/shadow_boost，原图对比态 beforeAfter 全部屏蔽
  const activePayload = JSON.parse(
    buildPreviewViewportStateJson({
      zoom: 1,
      pan: { x: 0, y: 0 },
      oneToOne: false,
      beforeAfter: false,
      background: "",
      natural: { width: 4000, height: 3000 },
      adjust: DEFAULT_PREVIEW_ADJUST,
      crop: DEFAULT_PREVIEW_CROP,
      shadowBoost: true,
      showClipping: true,
      focusPeaking: { mode: "edge", color: "red", sensitivity: "low" },
    }),
  );
  expect(activePayload.clipping).toBe(true);
  expect(activePayload.shadow_boost).toBe(true);
  expect(activePayload.focus_peaking).toEqual({ mode: "edge", color: "red", sensitivity: "low" });

  const originalPayload = JSON.parse(
    buildPreviewViewportStateJson({
      zoom: 1,
      pan: { x: 0, y: 0 },
      oneToOne: false,
      beforeAfter: true,
      background: "",
      natural: { width: 4000, height: 3000 },
      adjust: { ...DEFAULT_PREVIEW_ADJUST, exposure: 1.2 },
      crop: { x: 0.1, y: 0.1, w: 0.8, h: 0.8, rotation: 0, quarterTurns: 0, flipH: false, flipV: false },
      shadowBoost: true,
      showClipping: true,
      focusPeaking: { mode: "edge", color: "red", sensitivity: "low" },
    }),
  );
  expect(originalPayload.clipping).toBeUndefined();
  expect(originalPayload.focus_peaking).toBeUndefined();
  expect(originalPayload.shadow_boost).toBeUndefined();
  expect(originalPayload.adjust).toBeUndefined();
  expect(originalPayload.crop).toBeUndefined();

  // 集成验证：开启溢出警告与对焦峰值时按钮高亮并显示浮标，点击原图对比切换正常
  previewView.fit();
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showClipping: true,
          focusPeaking: { mode: "edge", color: "red", sensitivity: "low" },
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
      },
    },
  } as any);
  await app.waitFor("id:preview-peaking-badge", { timeout: 5000 });
  expect(app.accessibility("id:preview-toggle-clipping")?.selected).toBe(true);
  expect(app.accessibility("id:preview-toggle-peaking")?.selected).toBe(true);
  expect(app.texts()).toContain("峰值 边缘");
  await app.press("id:preview-before-after");
  await app.waitFor("id:preview-before-after-pill", { timeout: 3000 });
});

test("AfReticleOverlay renders rect and circle shapes, projects through crop, and never blocks wheel zoom", async () => {
  previewView.fit();
  const makeAfApp = (focusPoint: { x: number; y: number; shape: "rect" | "rectangle" | "circle" }, crop?: Record<string, unknown>) =>
    open("./App.tsx", {
      width: 1366,
      height: 768,
      platform: "linux",
      modules: {
        "pitta-native": {
          "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
          "StateApi.shell": {
            photoCount: 1,
            visible: 1,
            selectedCount: 1,
            revision: 1,
            viewMode: "preview",
            showFocus: true,
            cropMode: false,
            cropDraft: null,
          },
          "StateApi.selectionInfo": {
            index: 0,
            name: "af.jpg",
            path: FIXTURE_FOLDER + "/sample-0.jpg",
            width: 4000,
            height: 3000,
            focusPoint,
          },
          "StateApi.adjust": {
            exposure: 0,
            contrast: 0,
            saturation: 0,
            shadows: 0,
            highlights: 0,
            temperature: 0,
            tint: 0,
            ...(crop ? { crop } : {}),
          },
        },
      },
    } as any);

  // 矩形断角准星（兼容后端 "rectangle" 枚举）+ 滚轮缩放不被阻断
  const rectApp = await makeAfApp({ x: 0.5, y: 0.5, shape: "rectangle" });
  await rectApp.waitFor("id:preview-af-reticle", { timeout: 5000 });
  expect(rectApp.shows("id:preview-af-reticle-corners")).toBe(true);
  const rectFrame = flatten(rectApp.layoutTree() as Node[]).find((n) => n.testID === "preview-af-reticle")?.frame;
  expect(rectFrame?.width).toBe(28);
  expect(rectFrame?.height).toBe(28);

  const initialFit = rectApp.texts().find((t) => /^适应 \d+%$|^100%$/.test(t));
  const initialPct = parseInt((initialFit ?? "100").replace(/\D+/g, ""), 10);
  await rectApp.wheel("id:preview-stage", { y: -10 });
  await rectApp.waitUntil(() => {
    const label = rectApp.texts().find((t) => /^\d+%$/.test(t));
    return label != null && parseInt(label, 10) > initialPct;
  }, { timeout: 3000 });
  previewView.fit();

  // 圆形准星 + 裁切外隐藏
  const circleApp = await makeAfApp({ x: 0.5, y: 0.5, shape: "circle" });
  await circleApp.waitFor("id:preview-af-reticle", { timeout: 5000 });
  expect(circleApp.shows("id:preview-af-reticle-corners")).toBe(false);
  const circleStyle = circleApp.viewStyle("id:preview-af-reticle") as { cornerRadii?: number[] } | null;
  if (circleStyle?.cornerRadii != null) {
    expect(circleStyle.cornerRadii[0]).toBe(14);
  }

  // 对焦点在裁切区域之外时不渲染
  const outCropApp = await makeAfApp(
    { x: 0.05, y: 0.05, shape: "rect" },
    { x: 0.2, y: 0.2, w: 0.6, h: 0.6, rotation: 0, quarterTurns: 0, flipH: false, flipV: false },
  );
  await outCropApp.waitFor("id:preview-viewport-wrap", { timeout: 5000 });
  expect(outCropApp.shows("id:preview-af-reticle")).toBe(false);
});

test("PreviewInspectBadges and HUD optical toggles dispatch focus/clipping/peaking/shadow commands cleanly", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showFocus: false,
          showClipping: false,
          shadowBoost: true,
          focusPeaking: { mode: "details", color: "cyan", sensitivity: "high" },
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:preview-inspect-badges", { timeout: 5000 });
  const texts = app.texts();
  expect(texts).toContain("暗部提亮 仅预览");
  expect(texts).toContain("峰值 细节");
  expect(texts).toContain("青");
  expect(texts).toContain("灵敏度 高");

  // 浮标交互按钮
  await app.press("id:preview-peaking-mode-btn");
  await app.press("id:preview-peaking-color-btn");
  await app.press("id:preview-peaking-sens-btn");
  await app.press("id:preview-peaking-close");
  await app.press("id:preview-shadow-boost-close");
  // HUD 光学叠加开关按钮
  await app.press("id:preview-toggle-focus");
  await app.press("id:preview-toggle-clipping");
  await app.press("id:preview-toggle-peaking");
  await app.wait(80);

  expect(calls.some((c) => c.kind === "CycleFocusPeaking")).toBe(true);
  expect(calls.some((c) => c.kind === "CycleFocusPeakingColor")).toBe(true);
  expect(calls.some((c) => c.kind === "CycleFocusPeakingSensitivity")).toBe(true);
  expect(calls.some((c) => c.kind === "SetFocusPeakingMode" && c.mode === "off")).toBe(true);
  expect(calls.some((c) => c.kind === "ToggleShadowBoost")).toBe(true);
  expect(calls.some((c) => c.kind === "ToggleFocus")).toBe(true);
  expect(calls.some((c) => c.kind === "ToggleClipping")).toBe(true);

  // 点击右上角浮标后，下一次画布 Shift+拖拽仍畅通无阻
  calls.length = 0;
  await app.keyboard.down("shift");
  await app.drag("id:preview-viewport-wrap", { x: 100, y: 80 });
  await app.keyboard.up("shift");
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);
});

test("PreviewMinimap appears at 1:1 zoom, pans viewport on click/drag, and stays isolated from canvas", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "hi-res.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:preview-one-to-one", { timeout: 5000 });
  // 适应模式下不显示 Minimap
  expect(app.shows("id:preview-minimap")).toBe(false);

  // 切换到 1:1 后显现 136×96 Minimap 及视口指示框
  await app.press("id:preview-one-to-one");
  await app.waitFor("id:preview-minimap", { timeout: 3000 });
  expect(app.shows("id:preview-minimap-viewport")).toBe(true);
  expect(app.shows("id:preview-minimap-zoom")).toBe(true);
  const mmFrame = flatten(app.layoutTree() as Node[]).find((n) => n.testID === "preview-minimap")?.frame;
  expect(mmFrame?.width).toBe(136);
  expect(mmFrame?.height).toBe(96);

  // 点击缩略图左上角瞬移平移并同步宿主 SetPreviewView
  calls.length = 0;
  await app.press("id:preview-minimap-inner", { position: { x: 8, y: 8 } });
  await app.wait(80);
  const panCmd = calls.find((c) => c.kind === "SetPreviewView") as { kind: string; pan?: [number, number] } | undefined;
  expect(panCmd).toBeDefined();
  expect(panCmd!.pan![0]).toBeGreaterThan(0);
  expect(panCmd!.pan![1]).toBeGreaterThan(0);

  // 拖拽缩略图向右下移动应改变 pan（向右下方看 → pan 变小/为负）
  calls.length = 0;
  await app.drag("id:preview-minimap-inner", { x: 40, y: 30 });
  await app.wait(80);
  const dragCmd = [...calls].reverse().find((c) => c.kind === "SetPreviewView") as { kind: string; pan?: [number, number] } | undefined;
  expect(dragCmd).toBeDefined();
  expect(dragCmd!.pan![0]).toBeLessThan(panCmd!.pan![0]);

  previewView.fit();
});

test("SpeciesHighlightHud displays lifer, protection level and firstSeen, and shifts down below top-left mode pill", async () => {
  previewView.fit();
  const makeApp = (regionSelectMode: boolean) =>
    open("./App.tsx", {
      width: 1366,
      height: 768,
      platform: "linux",
      modules: {
        "pitta-native": {
          "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
          "StateApi.shell": {
            photoCount: 1,
            visible: 1,
            selectedCount: 1,
            revision: 1,
            viewMode: "preview",
            regionSelectMode,
            cropMode: false,
            cropDraft: null,
          },
          "StateApi.selectionInfo": {
            index: 0,
            name: "rare-bird.jpg",
            path: FIXTURE_FOLDER + "/sample-0.jpg",
            width: 4000,
            height: 3000,
            speciesHighlight: {
              isLifer: true,
              protectionLevel: "class1",
              protectionLabel: "国家一级",
              firstSeen: "2025-05-01",
            },
          },
          "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        },
      },
    } as any);

  const normalApp = await makeApp(false);
  await normalApp.waitFor("id:preview-species-highlight-hud", { timeout: 5000 });
  const texts = normalApp.texts();
  expect(texts).toContain("个人新种");
  expect(texts).toContain("国家一级");
  expect(texts).toContain("首见 2025-05-01");
  expect(normalApp.shows("id:preview-highlight-lifer")).toBe(true);
  expect(normalApp.shows("id:preview-highlight-protection")).toBe(true);
  const topNormal = flatten(normalApp.layoutTree() as Node[]).find((n) => n.testID === "preview-species-highlight-hud")?.frame.y;

  const pillApp = await makeApp(true);
  await pillApp.waitFor("id:preview-species-highlight-hud", { timeout: 5000 });
  expect(pillApp.shows("id:preview-active-mode-pill")).toBe(true);
  const topWithPill = flatten(pillApp.layoutTree() as Node[]).find((n) => n.testID === "preview-species-highlight-hud")?.frame.y;

  expect(topNormal).toBeDefined();
  expect(topWithPill).toBeDefined();
  // 模式胶囊显现时新种 HUD 自动下移 34px 避让
  expect(topWithPill! - topNormal!).toBeGreaterThanOrEqual(30);
});

test("HUD inline stack switcher dispatches stack commands and PreviewBottomHud plugin slot deduplicates & overflows past 4", async () => {
  // 纯函数校验 PreviewBottomHud 插件扩展槽位去重与排序
  resetExtensionRegistry();
  try {
    const api = createHostApi(
      {
        snapshot: () => ({}),
        shell: () => ({}),
        dispatch: () => ({ ok: true }),
        notify: () => {},
        openCenterView: () => {},
        openToolWindow: () => {},
        openDialog: () => {},
        closeDialog: () => {},
      },
      { source: "external" },
    );
    const ran: string[] = [];
    // 与内建冲突的 preview_review 应被自动过滤
    api.registerAction({ pluginId: "ext.a", id: "preview_review", label: "校核", group: "PreviewBottomHud", run: () => ran.push("dup") });
    for (let i = 1; i <= 5; i += 1) {
      api.registerAction({
        pluginId: "ext.a",
        id: "hud_ext_" + String(i),
        label: "扩展" + String(i),
        group: "PreviewBottomHud",
        priority: i * 10,
        run: () => ran.push("ext" + String(i)),
      });
    }
    const actions = resolvePreviewHudPluginActions(true);
    expect(actions.map((a) => a.id)).toEqual(["hud_ext_1", "hud_ext_2", "hud_ext_3", "hud_ext_4", "hud_ext_5"]);
    actions[0].run();
    expect(ran).toEqual(["ext1"]);
  } finally {
    resetExtensionRegistry();
  }

  // 集成校验：底部 HUD 堆叠内联切换器（上一成员 / 计数 / 下一成员 / 设为主图）
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 4, visible: 4, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 4,
          visible: 4,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 1,
          name: "burst-2.jpg",
          path: FIXTURE_FOLDER + "/sample-1.jpg",
          width: 4000,
          height: 3000,
          stackInfo: {
            groupKey: "grp-1",
            memberIndex: 1,
            memberCount: 4,
            isLeader: false,
          },
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await app.waitFor("id:preview-stack-switcher", { timeout: 5000 });
  expect(app.texts()).toContain("2/4");
  expect(app.shows("id:preview-stack-promote")).toBe(true);
  await app.press("id:preview-stack-prev");
  await app.press("id:preview-stack-next");
  await app.press("id:preview-stack-promote");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "NavigateIntraStack" && c.delta === -1)).toBe(true);
  expect(calls.some((c) => c.kind === "NavigateIntraStack" && c.delta === 1)).toBe(true);
  expect(calls.some((c) => c.kind === "PromoteStackLeader")).toBe(true);

  // <= 3 成员（JPG/ARW）直接展示成员标签按钮并派发 SelectStackMember，同时校验桥接 PluginApi.previewHudActions 溢出折入 ⋯
  const pillCalls: Record<string, unknown>[] = [];
  const pillApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 2, visible: 2, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 2,
          visible: 2,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "pair.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          stackInfo: {
            groupKey: "pair-1",
            memberIndex: 0,
            memberCount: 2,
            isLeader: true,
            members: [
              { index: 0, memberIndex: 0, label: "JPG", isActive: true },
              { index: 1, memberIndex: 1, label: "ARW", isActive: false },
            ],
          },
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "PluginApi.previewHudActions": {
          ok: true,
          group: "PreviewBottomHud",
          items: [
            { pluginId: "ext.demo", id: "act_1", label: "找相似", priority: 10, command: "FindSimilar" },
            { pluginId: "ext.demo", id: "act_2", label: "动作2", priority: 20, command: "ToggleBbox" },
            { pluginId: "ext.demo", id: "act_3", label: "动作3", priority: 30, command: "ToggleFocus" },
            { pluginId: "ext.demo", id: "act_4", label: "动作4", priority: 40, command: "ToggleClipping" },
            { pluginId: "ext.demo", id: "act_5", label: "更多项", priority: 50, command: "ToggleShadowBoost" },
          ],
        },
        "StateApi.dispatch": (raw: string) => {
          pillCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await pillApp.waitFor("id:preview-stack-member-1", { timeout: 5000 });
  expect(pillApp.texts()).toContain("JPG");
  expect(pillApp.texts()).toContain("ARW");
  expect(pillApp.shows("id:preview-hud-plugin-act_1")).toBe(true);
  expect(pillApp.shows("id:preview-hud-plugin-more")).toBe(true);
  await pillApp.press("id:preview-stack-member-1");
  await pillApp.press("id:preview-hud-plugin-act_1");
  await pillApp.press("id:preview-hud-plugin-more");
  await pillApp.waitFor("id:preview-hud-plugin-overflow-menu", { timeout: 3000 });
  await pillApp.press("id:preview-hud-plugin-act_5");
  await pillApp.wait(60);
  expect(pillCalls.some((c) => c.kind === "SelectStackMember" && c.memberIndex === 1)).toBe(true);
  expect(pillCalls.some((c) => c.kind === "FindSimilar")).toBe(true);
  expect(pillCalls.some((c) => c.kind === "ToggleShadowBoost")).toBe(true);
});

test("backslash momentary before/after key predicate and original payload stripping", () => {
  expect(isBackslashHoldKey({ key: "\\", code: "Backslash", modifiers: {} })).toBe(true);
  expect(isBackslashHoldKey({ key: "\\", code: "", modifiers: {} })).toBe(true);
  expect(isBackslashHoldKey({ key: "", code: "Backslash", modifiers: {} })).toBe(true);
  expect(isBackslashHoldKey({ key: "\\", code: "Backslash", modifiers: { control: true } })).toBe(false);
  expect(isBackslashHoldKey({ key: "\\", code: "Backslash", modifiers: { alt: true } })).toBe(false);
  expect(isBackslashHoldKey({ key: "a", code: "KeyA", modifiers: {} })).toBe(false);
});

test("compare mode displays per-side EXIF telemetry and reads independent itemAdjust per index", async () => {
  previewView.fit();
  const requestedAdjustIndices: number[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 2, visible: 2, selected: 2, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 2,
          visible: 2,
          selectedCount: 2,
          revision: 1,
          viewMode: "preview",
          compareMode: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "ref.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          selectedIndices: [0, 1],
          exifTelemetry: "600mm  f/4.0  1/2000s  ISO 800",
        },
        "StateApi.items": {
          total: 2,
          items: [
            {
              index: 0,
              name: "ref.jpg",
              path: FIXTURE_FOLDER + "/sample-0.jpg",
              width: 4000,
              height: 3000,
              exifTelemetry: "600mm  f/4.0  1/2000s  ISO 800",
            },
            {
              index: 1,
              name: "cand.jpg",
              path: FIXTURE_FOLDER + "/sample-1.jpg",
              width: 4000,
              height: 3000,
              exifTelemetry: "600mm  f/5.6  1/3200s  ISO 1600",
            },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.itemAdjust": (idx: number) => {
          requestedAdjustIndices.push(idx);
          return idx === 0
            ? { exposure: 0.6, contrast: 10, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 }
            : { exposure: -0.3, contrast: 0, saturation: 15, shadows: 0, highlights: 0, temperature: 0, tint: 0 };
        },
      },
    },
  } as any);

  await app.waitFor("id:preview-compare-stage", { timeout: 5000 });
  expect(app.shows("id:preview-compare-exif-left")).toBe(true);
  expect(app.shows("id:preview-compare-exif-right")).toBe(true);
  const texts = app.texts();
  expect(texts).toContain("600mm  f/4.0  1/2000s  ISO 800");
  expect(texts).toContain("600mm  f/5.6  1/3200s  ISO 1600");
  await app.waitUntil(() => requestedAdjustIndices.includes(0) && requestedAdjustIndices.includes(1), { timeout: 3000 });
});

test("MediaPreviewStage renders video and audio previews, requests media preview, plays externally and tags species", async () => {
  previewView.fit();
  const videoCalls: Record<string, unknown>[] = [];
  const videoApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "flight.mp4",
          path: FIXTURE_FOLDER + "/flight.mp4",
          mediaKind: "video",
          mediaSummary: "MP4 视频  00:12  1920x1080  18.4 MB",
          taxonName: null,
          mediaPreviewPath: null,
          mediaPreviewLoading: false,
          mediaPreviewFailed: false,
        },
        "StateApi.items": {
          total: 1,
          items: [{ index: 0, name: "flight.mp4", path: FIXTURE_FOLDER + "/flight.mp4", isVideo: true }],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          videoCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await videoApp.waitFor("id:preview-media-stage", { timeout: 5000 });
  expect(videoApp.shows("id:preview-toolbar")).toBe(false);
  expect(videoApp.shows("id:preview-media-hud")).toBe(true);
  expect(videoApp.shows("id:preview-filmstrip")).toBe(true);
  expect(videoApp.shows("id:media-preview-loading")).toBe(true);
  const vTexts = videoApp.texts();
  expect(vTexts).toContain("flight.mp4");
  expect(vTexts).toContain("MP4 视频  00:12  1920x1080  18.4 MB");
  expect(vTexts).toContain("标注物种");
  await videoApp.waitUntil(() => videoCalls.some((c) => c.kind === "RequestMediaPreview"), { timeout: 3000 });

  await videoApp.press("id:media-preview-external-play");
  await videoApp.press("id:media-preview-tag-species");
  await videoApp.wait(60);
  expect(videoCalls.some((c) => c.kind === "OpenMediaExternal")).toBe(true);
  expect(
    videoCalls.some(
      (c) =>
        c.kind === "OpenDialog" &&
        typeof c.dialog === "object" &&
        (c.dialog as { slotId?: string }).slotId === "species_correct",
    ),
  ).toBe(true);

  // 音频预览：已有频谱 PNG 与物种标注时展示图像、物种芯片与「修正物种」
  const audioCalls: Record<string, unknown>[] = [];
  const audioApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "song.wav",
          path: FIXTURE_FOLDER + "/song.wav",
          mediaKind: "audio",
          mediaSummary: "WAV 音频  00:08  48 kHz  1.5 MB",
          taxonName: "红胁蓝尾鸲",
          mediaPreviewPath: FIXTURE_FOLDER + "/sample-0.jpg",
          mediaPreviewLoading: false,
          mediaPreviewFailed: false,
        },
        "StateApi.items": {
          total: 1,
          items: [{ index: 0, name: "song.wav", path: FIXTURE_FOLDER + "/song.wav" }],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          audioCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await audioApp.waitFor("id:preview-media-stage", { timeout: 5000 });
  expect(audioApp.shows("id:media-preview-image")).toBe(true);
  expect(audioApp.shows("id:media-preview-loading")).toBe(false);
  expect(audioApp.shows("id:media-preview-species-chip")).toBe(true);
  const aTexts = audioApp.texts();
  expect(aTexts).toContain("音频");
  expect(aTexts).toContain("红胁蓝尾鸲");
  expect(aTexts).toContain("修正物种");
  expect(audioCalls.some((c) => c.kind === "RequestMediaPreview")).toBe(false);

  // 点击物种芯片同样触发 OpenSpeciesCorrect
  await audioApp.press("id:media-preview-species-chip");
  await audioApp.wait(60);
  expect(
    audioCalls.some(
      (c) =>
        c.kind === "OpenDialog" &&
        typeof c.dialog === "object" &&
        (c.dialog as { slotId?: string }).slotId === "species_correct",
    ),
  ).toBe(true);
});

test("compare mode routes P/X/1-5 to active right candidate instead of left reference, and sliding window handles index > 200", async () => {
  // 1) 验证大目录（2000 张）下 readVisibleCompareItems 围绕 centerIndex=1500 取窗而非 items(0, 200) 硬截断
  const requestedWindows: Array<[number, number]> = [];
  const winItems = readVisibleCompareItems(2000, 1500, (offset, limit) => {
    requestedWindows.push([offset, limit]);
    const rows = [];
    for (let i = offset; i < Math.min(2000, offset + limit); i += 1) {
      rows.push({
        index: i,
        name: "burst-" + String(i) + ".jpg",
        path: FIXTURE_FOLDER + "/sample-" + String(i % 2) + ".jpg",
        width: 4000,
        height: 3000,
      });
    }
    return { total: 2000, offset, limit, items: rows };
  });
  expect(requestedWindows).toEqual([[1400, 200]]);
  expect(winItems.length).toBe(200);
  const pair1500 = resolveInitialComparePair(winItems, [1500], winItems.find((it) => it.index === 1500) ?? null);
  expect(pair1500.left?.index).toBe(1500);
  expect(pair1500.right?.index).toBe(1501);

  // 非默认排序（display_order 逆序）时自动回退分块扫描找到包含 index=1500 的真实窗口
  const reverseWindows: Array<[number, number]> = [];
  const revItems = readVisibleCompareItems(600, 520, (offset, limit) => {
    reverseWindows.push([offset, limit]);
    const rows = [];
    for (let pos = offset; pos < Math.min(600, offset + limit); pos += 1) {
      const idx = 599 - pos;
      rows.push({
        index: idx,
        name: "rev-" + String(idx) + ".jpg",
        path: FIXTURE_FOLDER + "/sample-0.jpg",
      });
    }
    return { total: 600, offset, limit, items: rows };
  });
  expect(revItems.some((it) => it.index === 520)).toBe(true);
  expect(reverseWindows.length).toBe(2);

  // 2) 验证双图对比下 P/X/1-5 路由到当前激活侧（默认右侧候选图），不误伤左侧参考图
  previewView.fit();
  const syncCalls: Record<string, unknown>[] = [];
  const syncApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 2000, visible: 2000, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 2000,
          visible: 2000,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          compareMode: true,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 1500,
          name: "burst-1500.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          selectedIndices: [1500],
        },
        "StateApi.items": {
          total: 2000,
          offset: 1400,
          limit: 200,
          items: [
            { index: 1500, name: "burst-1500.jpg", path: FIXTURE_FOLDER + "/sample-0.jpg", width: 4000, height: 3000 },
            { index: 1501, name: "burst-1501.jpg", path: FIXTURE_FOLDER + "/sample-1.jpg", width: 4000, height: 3000 },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          syncCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await syncApp.waitFor("id:preview-compare-stage", { timeout: 5000 });
  expect(syncApp.texts()).toContain("burst-1500.jpg");
  expect(syncApp.texts()).toContain("burst-1501.jpg");

  // 默认激活右侧候选图 (1501)：按 X 应选中并淘汰 1501 而非左侧参考图 1500
  syncCalls.length = 0;
  await syncApp.keyboard.press("x");
  await syncApp.wait(80);
  expect(syncCalls).toContainEqual({ kind: "SelectSingle", index: 1501 });
  expect(syncCalls).toContainEqual({ kind: "SetFlag", flag: "reject" });
  expect(syncCalls.some((c) => c.kind === "SelectSingle" && c.index === 1500)).toBe(false);

  // 点击左侧参考图顶条激活左侧后，按 P 应选中并入选 1500
  syncCalls.length = 0;
  await syncApp.press("id:preview-compare-header-left");
  await syncApp.keyboard.press("p");
  await syncApp.wait(80);
  expect(syncCalls).toContainEqual({ kind: "SelectSingle", index: 1500 });
  expect(syncCalls).toContainEqual({ kind: "SetFlag", flag: "pick" });
});

test("region recognize clears regionBbox automatically when StateApi.dispatch returns ok:false", async () => {
  previewView.fit();
  // 1) 同步返回值（与 Rust StateApi.dispatch 真桥一致）返回 { ok: false } 时立即清框不滞留
  const syncRejectApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionSelectMode: true,
          regionRecognizing: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": { ok: false, reason: "no_model" },
      },
    },
  } as any);
  await syncRejectApp.waitFor("id:preview-viewport-wrap", { timeout: 5000 });
  await syncRejectApp.dragAndHold("id:preview-viewport-wrap", { x: 140, y: 110 });
  await syncRejectApp.waitFor("id:preview-region-bbox", { timeout: 3000 });
  await syncRejectApp.drop();
  await syncRejectApp.wait(80);
  expect(syncRejectApp.shows("id:preview-region-bbox")).toBe(false);
  expect(syncRejectApp.texts()).not.toContain("已框选");

  // 2) 函数替身返回 { ok: false } 时同样确认已派发 RecognizeRegion 且选框被清除
  const calls: Record<string, unknown>[] = [];
  const fnRejectApp = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          regionSelectMode: true,
          regionRecognizing: false,
          cropMode: false,
          cropDraft: null,
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: false, reason: "no_broker" };
        },
      },
    },
  } as any);
  await fnRejectApp.waitFor("id:preview-viewport-wrap", { timeout: 5000 });
  await fnRejectApp.drag("id:preview-viewport-wrap", { x: 140, y: 110 });
  await fnRejectApp.wait(100);
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);
  expect(fnRejectApp.shows("id:preview-region-bbox")).toBe(false);
});

test("regionSelectMode passes pointer through overlay badges and completes drags via onMouseUp without press-slop cutoff", async () => {
  previewView.fit();
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux",
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 1, visible: 1, selected: 1, revision: 1, viewMode: "preview" },
        "StateApi.shell": {
          photoCount: 1,
          visible: 1,
          selectedCount: 1,
          revision: 1,
          viewMode: "preview",
          showBbox: true,
          selectedSubjectIndex: 0,
          regionSelectMode: true,
          regionRecognizing: false,
          cropMode: false,
          cropDraft: null,
          pluginPreviewOverlays: [
            {
              bbox: { x1: 0.25, y1: 0.25, x2: 0.75, y2: 0.75 },
              label: "红隼候选",
              confidence: 0.92,
              clickableAction: "inspect_candidate",
              pluginId: "com.pitta.ext.recognition-workbench",
            },
          ],
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "bird.jpg",
          path: FIXTURE_FOLDER + "/sample-0.jpg",
          width: 4000,
          height: 3000,
          subjects: [
            { index: 0, displayName: "红隼", verified: true, bbox: { x1: 0.2, y1: 0.2, x2: 0.8, y2: 0.8 } },
          ],
        },
        "StateApi.adjust": { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:preview-bbox-badge-0", { timeout: 5000 });
  expect(app.shows("id:preview-subject-delete-0")).toBe(true);
  expect(app.shows("id:preview-plugin-overlay-badge-0")).toBe(true);

  // 1) 在已有主体角标上起手拖拽 >10px：不吞指针、不触发 SelectSubject，且拖拽中途（松手前）不提前派发 RecognizeRegion
  calls.length = 0;
  await app.dragAndHold("id:preview-bbox-badge-0", { x: 140, y: 110 });
  await app.waitFor("id:preview-region-bbox", { timeout: 3000 });
  expect(app.shows("id:preview-region-bbox-cancel")).toBe(false);
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(false);
  expect(calls.some((c) => c.kind === "SelectSubject")).toBe(false);

  // 松手（onMouseUp）才正式派发 RecognizeRegion 并显示取消按钮
  await app.drop();
  await app.waitFor("id:preview-region-bbox-cancel", { timeout: 3000 });
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);
  expect(calls.some((c) => c.kind === "SelectSubject")).toBe(false);

  // 2) 在主体删除按钮上起手拖拽：不误删主体，正常完成框选
  calls.length = 0;
  await app.drag("id:preview-subject-delete-0", { x: -120, y: 100 });
  await app.waitFor("id:preview-region-bbox-cancel", { timeout: 3000 });
  expect(calls.some((c) => c.kind === "DeleteSubject")).toBe(false);
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);

  // 3) 在可点击插件叠加角标上起手拖拽：不触发插件点击动作，正常完成框选
  calls.length = 0;
  await app.drag("id:preview-plugin-overlay-badge-0", { x: 120, y: 100 });
  await app.waitFor("id:preview-region-bbox-cancel", { timeout: 3000 });
  expect(calls.some((c) => c.kind === "PluginOverlayAction")).toBe(false);
  expect(calls.some((c) => c.kind === "RecognizeRegion")).toBe(true);

  // 4) 1:1 放大后小地图拖拽 >10px 在 onMouseUp 正常完成并提交 SetPreviewView
  await app.press("id:preview-one-to-one");
  await app.waitFor("id:preview-minimap-inner", { timeout: 3000 });
  calls.length = 0;
  await app.dragAndHold("id:preview-minimap-inner", { x: 35, y: 25 });
  await app.drop();
  await app.wait(80);
  expect(calls.some((c) => c.kind === "SetPreviewView")).toBe(true);
  previewView.fit();
});
