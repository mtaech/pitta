// 裁切叠加层与直方图测试：覆盖 cropMath 纯函数、normalizeHistogram / downsampleHistogram、
// CropOverlay 手柄/参考线/命令派发，以及 AdjustPanel 直方图空态与有数据态。
import { expect, open, test } from "nsh/test";
import {
  applyBoxMove,
  applyHandleDrag,
  clampCropRect,
  clampStraighten,
  CROP_HANDLES,
  fitCropRectToAspect,
  goldenSpiralSegments,
  guideLinesFor,
  MIN_CROP_SIZE,
  normalizeCropDraft,
  type CropHandle,
} from "./src/shell/views/cropMath";
import { downsampleHistogram, HISTOGRAM_BUCKETS, normalizeHistogram, setHistogramForTest } from "./src/shell/panels/AdjustPanel";

const ZERO_ADJUST = { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 };
const PANEL = { width: 268, height: 600, platform: "linux" as const };
const STAGE = { width: 800, height: 600, platform: "linux" as const };

type Call = Record<string, unknown>;

function makeRampHistogram(len = 256) {
  const r: number[] = [];
  const g: number[] = [];
  const b: number[] = [];
  const luma: number[] = [];
  for (let i = 0; i < len; i++) {
    r.push(i);
    g.push(len - 1 - i);
    b.push(Math.round((len / 2) - Math.abs(i - len / 2)));
    luma.push(i % 2 === 0 ? i : i + 10);
  }
  return { r, g, b, luma };
}

test("cropMath: clampCropRect enforces bounds and MIN_CROP_SIZE", () => {
  expect(clampCropRect({ x: -0.2, y: -0.5, w: 1.5, h: 2 })).toEqual({ x: 0, y: 0, w: 1, h: 1 });
  expect(clampCropRect({ x: 0.99, y: 0.99, w: 0.001, h: 0.001 })).toEqual({
    x: 1 - MIN_CROP_SIZE,
    y: 1 - MIN_CROP_SIZE,
    w: MIN_CROP_SIZE,
    h: MIN_CROP_SIZE,
  });
  expect(clampCropRect({ x: NaN, y: Infinity, w: NaN, h: -1 })).toEqual({
    x: 0,
    y: 0,
    w: 1,
    h: MIN_CROP_SIZE,
  });
});

test("cropMath: applyHandleDrag supports all 8 handles without aspect lock", () => {
  const base = { x: 0.2, y: 0.2, w: 0.6, h: 0.6 };
  const cases: { handle: CropHandle; dx: number; dy: number; expected: { x: number; y: number; w: number; h: number } }[] = [
    { handle: "nw", dx: 0.1, dy: 0.05, expected: { x: 0.3, y: 0.25, w: 0.5, h: 0.55 } },
    { handle: "n", dx: 0.1, dy: -0.1, expected: { x: 0.2, y: 0.1, w: 0.6, h: 0.7 } },
    { handle: "ne", dx: -0.1, dy: 0.1, expected: { x: 0.2, y: 0.3, w: 0.5, h: 0.5 } },
    { handle: "e", dx: 0.1, dy: 0.1, expected: { x: 0.2, y: 0.2, w: 0.7, h: 0.6 } },
    { handle: "se", dx: -0.1, dy: -0.2, expected: { x: 0.2, y: 0.2, w: 0.5, h: 0.4 } },
    { handle: "s", dx: 0.1, dy: 0.1, expected: { x: 0.2, y: 0.2, w: 0.6, h: 0.7 } },
    { handle: "sw", dx: -0.1, dy: -0.1, expected: { x: 0.1, y: 0.2, w: 0.7, h: 0.5 } },
    { handle: "w", dx: 0.1, dy: -0.1, expected: { x: 0.3, y: 0.2, w: 0.5, h: 0.6 } },
  ];
  for (const c of cases) {
    const out = applyHandleDrag(base, c.handle, c.dx, c.dy);
    expect(Math.abs(out.x - c.expected.x)).toBeLessThan(1e-9);
    expect(Math.abs(out.y - c.expected.y)).toBeLessThan(1e-9);
    expect(Math.abs(out.w - c.expected.w)).toBeLessThan(1e-9);
    expect(Math.abs(out.h - c.expected.h)).toBeLessThan(1e-9);
  }
});

test("cropMath: applyHandleDrag preserves aspect lock ratio and bounds", () => {
  const base = { x: 0.2, y: 0.2, w: 0.4, h: 0.4 };
  const ratio = 2; // 2:1
  const outSe = applyHandleDrag(base, "se", 0.2, 0.05, ratio);
  expect(Math.abs(outSe.w / outSe.h - ratio)).toBeLessThan(1e-9);
  expect(outSe.x + outSe.w).toBeLessThanOrEqual(1 + 1e-9);
  expect(outSe.y + outSe.h).toBeLessThanOrEqual(1 + 1e-9);

  const outNw = applyHandleDrag(base, "nw", -0.5, -0.5, 1);
  expect(Math.abs(outNw.w / outNw.h - 1)).toBeLessThan(1e-9);
  expect(outNw.x).toBeGreaterThanOrEqual(0);
  expect(outNw.y).toBeGreaterThanOrEqual(0);

  const outE = applyHandleDrag(base, "e", 0.1, 0, 1);
  expect(Math.abs(outE.w / outE.h - 1)).toBeLessThan(1e-9);

  const outN = applyHandleDrag(base, "n", 0, -0.05, 1);
  expect(Math.abs(outN.w / outN.h - 1)).toBeLessThan(1e-9);
});

test("cropMath: clampStraighten clamps to [-45, 45]", () => {
  expect(clampStraighten(0)).toBe(0);
  expect(clampStraighten(12.5)).toBe(12.5);
  expect(clampStraighten(90)).toBe(45);
  expect(clampStraighten(-90)).toBe(-45);
  expect(clampStraighten(NaN)).toBe(0);
});

test("cropMath: guideLinesFor supports all guide modes", () => {
  const thirds = guideLinesFor("rule_of_thirds");
  expect(thirds.vertical.length).toBe(2);
  expect(thirds.horizontal.length).toBe(2);
  expect(thirds.diagonals.length).toBe(0);

  const grid = guideLinesFor("grid");
  expect(grid.vertical).toEqual([0.25, 0.5, 0.75]);
  expect(grid.horizontal).toEqual([0.25, 0.5, 0.75]);

  const diag = guideLinesFor("diagonal");
  expect(diag.diagonals.length).toBe(2);

  const golden = guideLinesFor("golden_ratio");
  expect(golden.vertical.length).toBe(2);
  expect(golden.horizontal.length).toBe(2);
  expect(golden.vertical[0] > 0.38 && golden.vertical[0] < 0.39).toBe(true);

  const tri0 = guideLinesFor("triangle", 0);
  const tri1 = guideLinesFor("triangle", 1);
  expect(tri0.diagonals.length).toBe(3);
  expect(tri0.diagonals[0]).not.toEqual(tri1.diagonals[0]);

  const off = guideLinesFor("off");
  expect(off).toEqual({ vertical: [], horizontal: [], diagonals: [] });

  const spiral0 = goldenSpiralSegments(0, 6);
  const spiral2 = goldenSpiralSegments(2, 6);
  expect(spiral0.length).toBeGreaterThan(20);
  expect(spiral0[0]).not.toEqual(spiral2[0]);
  expect(guideLinesFor("golden_spiral", 0).diagonals.length).toBe(spiral0.length);

  expect(applyBoxMove({ x: 0.2, y: 0.2, w: 0.4, h: 0.4 }, 0.8, -0.5)).toEqual({
    x: 0.6,
    y: 0,
    w: 0.4,
    h: 0.4,
  });

  const fitted = fitCropRectToAspect({ x: 0, y: 0, w: 1, h: 1 }, 1, 1600, 1000);
  expect(Math.abs((fitted.w * 1600) / (fitted.h * 1000) - 1)).toBeLessThan(1e-6);

  expect(normalizeCropDraft(null).guide).toBe("rule_of_thirds");
});

test("histogram: normalizeHistogram and downsampleHistogram", () => {
  expect(normalizeHistogram(null)).toBeNull();
  expect(normalizeHistogram({})).toBeNull();
  expect(normalizeHistogram({ r: [], g: [], b: [], luma: [] })).toBeNull();

  const norm = normalizeHistogram({ r: [1, -5, NaN, 4], g: [2, 3], b: undefined, luma: [10, 20, 30, 40] });
  expect(norm).not.toBeNull();
  expect(norm!.r).toEqual([1, 0, 0, 4]);
  expect(norm!.g).toEqual([2, 3, 0, 0]);
  expect(norm!.b).toEqual([0, 0, 0, 0]);
  expect(norm!.luma).toEqual([10, 20, 30, 40]);

  expect(downsampleHistogram([], 16)).toEqual([]);
  expect(downsampleHistogram([1, 2, 3], 0)).toEqual([]);
  expect(downsampleHistogram([0, 0, 0, 0], 2)).toEqual([0, 0]);

  const ds = downsampleHistogram([10, 30, 40, 80], 2);
  expect(ds.length).toBe(2);
  expect(Math.abs(ds[0] - 20 / 60)).toBeLessThan(1e-9);
  expect(ds[1]).toBe(1);
});

test("CropOverlay renders 8 handles, guide lines, and dispatches controls", async () => {
  const calls: Call[] = [];
  const app = await open("./crop-story.tsx", {
    ...STAGE,
    modules: {
      "pitta-native": {
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Call);
          return { ok: true, revision: 2, domains: ["crop"] };
        },
      },
    },
  } as any);

  expect(app.shows("id:crop-overlay")).toBe(true);
  for (const h of CROP_HANDLES) {
    expect(app.shows("id:crop-handle-" + h)).toBe(true);
  }
  expect(app.shows("id:crop-guide-v-0")).toBe(true);
  expect(app.shows("id:crop-guide-v-1")).toBe(true);
  expect(app.shows("id:crop-guide-h-0")).toBe(true);
  expect(app.shows("id:crop-guide-h-1")).toBe(true);

  await app.press("id:crop-guide-cycle");
  expect(calls[calls.length - 1]).toEqual({ kind: "CycleCropGuide" });

  await app.press("id:crop-aspect-lock");
  expect(calls[calls.length - 1]).toEqual({ kind: "ToggleCropAspectLock" });

  await app.press("id:crop-rotate-ccw");
  expect(calls[calls.length - 1]).toEqual({ kind: "Rotate90Ccw" });

  await app.press("id:crop-rotate-cw");
  expect(calls[calls.length - 1]).toEqual({ kind: "Rotate90Cw" });

  await app.press("id:crop-reset");
  expect(calls[calls.length - 1]).toEqual({ kind: "ResetCrop" });

  await app.press("id:crop-cancel");
  expect(calls[calls.length - 1]).toEqual({ kind: "CancelCrop" });

  await app.press("id:crop-confirm");
  expect(calls[calls.length - 1]).toEqual({ kind: "CommitCrop" });
});

test("AdjustPanel shows empty state when histogram is null", async () => {
  setHistogramForTest(undefined);
  const app = await open("./adjust-entry.tsx", {
    ...PANEL,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.dispatch": () => ({ ok: true, revision: 1, domains: [] }),
        "StateApi.adjust": () => ZERO_ADJUST,
        "StateApi.histogram": () => null,
      },
    },
  } as any);
  await app.waitFor("id:adjust-histogram");
  expect(app.shows("id:adjust-histogram-empty")).toBe(true);
  expect(app.texts()).toContain("暂无直方图");
  expect(app.shows("id:adjust-histogram-chart")).toBe(false);
});

test("AdjustPanel renders vertical bar histogram when populated", async () => {
  setHistogramForTest(undefined);
  const data = makeRampHistogram(256);
  const app = await open("./adjust-entry.tsx", {
    ...PANEL,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.dispatch": () => ({ ok: true, revision: 1, domains: [] }),
        "StateApi.adjust": () => ZERO_ADJUST,
        "StateApi.histogram": () => data,
      },
    },
  } as any);
  await app.waitFor("id:adjust-histogram-chart");
  expect(app.shows("id:adjust-histogram-empty")).toBe(false);
  expect(app.shows("id:adjust-histogram-bar-0")).toBe(true);
  expect(app.shows("id:adjust-histogram-bar-" + String(HISTOGRAM_BUCKETS - 1))).toBe(true);
});
