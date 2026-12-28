// 冒烟移植：adjust_smoke.rs
// 覆盖初始中性 0、0.3 EV 量化、350ms 去抖 SetAdjustField、单项/全部重置与直方图显示。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import {
  ADJUST_DEBOUNCE_MS,
  ADJUST_FIELDS,
  createAdjustDebouncer,
  downsampleHistogram,
  HISTOGRAM_BUCKETS,
  normalizeHistogram,
  readAdjust,
  setHistogramForTest,
  type PendingAdjust,
} from "./src/shell/panels/AdjustPanel";

const PANEL = { width: 268, height: 600, platform: "linux" as const };
const ZERO = { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 };

type Call = Record<string, unknown>;

function dispatch(cmd: Call): Record<string, unknown> {
  return StateApi.dispatch(JSON.stringify(cmd)) as Record<string, unknown>;
}

function makeRampHistogram(len = 256) {
  const r: number[] = [];
  const g: number[] = [];
  const b: number[] = [];
  const luma: number[] = [];
  for (let i = 0; i < len; i++) {
    r.push(i);
    g.push(len - 1 - i);
    b.push(Math.round(len / 2 - Math.abs(i - len / 2)));
    luma.push(i % 2 === 0 ? i : i + 10);
  }
  return { r, g, b, luma };
}

async function openPanel(adjust: Record<string, number>, calls: Call[], histogram: unknown = null) {
  return open("./adjust-entry.tsx", {
    ...PANEL,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Call);
          return { ok: true, revision: 2, domains: ["preview"] };
        },
        "StateApi.adjust": () => adjust,
        "StateApi.histogram": () => histogram,
      },
    },
  } as any);
}

test("initial adjust values are all neutral zero after ResetAllAdjustments", () => {
  dispatch({ kind: "ResetAllAdjustments" });
  expect(readAdjust()).toEqual(ZERO);
  expect(ADJUST_FIELDS.length).toBe(7);
  expect(ADJUST_DEBOUNCE_MS).toBe(350);
});

test("real StateApi quantizes exposure to 0.3 EV steps and clamps tone fields", () => {
  dispatch({ kind: "ResetAllAdjustments" });

  expect(dispatch({ kind: "SetAdjustField", field: "exposure", raw: 0.37 }).ok).toBe(true);
  expect(Math.abs(readAdjust().exposure - 0.3)).toBeLessThan(1e-6);

  dispatch({ kind: "SetAdjustField", field: "exposure", raw: 1.0 });
  expect(Math.abs(readAdjust().exposure - 0.9)).toBeLessThan(1e-6);

  dispatch({ kind: "SetAdjustField", field: "exposure", raw: -0.46 });
  expect(Math.abs(readAdjust().exposure - -0.6)).toBeLessThan(1e-6);

  dispatch({ kind: "SetAdjustField", field: "exposure", raw: 99 });
  expect(Math.abs(readAdjust().exposure - 3.0)).toBeLessThan(1e-6);

  dispatch({ kind: "SetAdjustField", field: "exposure", raw: -99 });
  expect(Math.abs(readAdjust().exposure - -3.0)).toBeLessThan(1e-6);

  dispatch({ kind: "SetAdjustField", field: "contrast", raw: 150 });
  expect(readAdjust().contrast).toBe(100);

  dispatch({ kind: "SetAdjustField", field: "shadows", raw: -120 });
  expect(readAdjust().shadows).toBe(-100);

  dispatch({ kind: "SetAdjustField", field: "temperature", raw: 42.6 });
  expect(readAdjust().temperature).toBe(43);

  // 单项重置只清对应字段，其余保留
  dispatch({ kind: "ResetAdjustField", field: "contrast" });
  expect(readAdjust().contrast).toBe(0);
  expect(Math.abs(readAdjust().exposure - -3.0)).toBeLessThan(1e-6);

  // 全部重置清零所有七项
  dispatch({ kind: "ResetAllAdjustments" });
  expect(readAdjust()).toEqual(ZERO);
});

test("createAdjustDebouncer emits only the latest value after delay and supports flush/cancel", async () => {
  const sent: PendingAdjust[] = [];
  const debouncer = createAdjustDebouncer((p) => sent.push(p), 30);
  debouncer.push("exposure", 0.3);
  debouncer.push("exposure", 0.6);
  debouncer.push("exposure", 0.9);
  expect(debouncer.hasPending("exposure")).toBe(true);
  expect(sent.length).toBe(0);

  debouncer.flush("exposure");
  expect(sent).toEqual([{ field: "exposure", raw: 0.9 }]);
  expect(debouncer.hasPending("exposure")).toBe(false);

  debouncer.push("contrast", 25);
  debouncer.cancel("contrast");
  expect(debouncer.hasPending("contrast")).toBe(false);
  debouncer.cancelAll();
  expect(sent.length).toBe(1);
});

test("slider drag debounces 350ms and dispatches SetAdjustField once", async () => {
  setHistogramForTest(undefined);
  const calls: Call[] = [];
  const app = await openPanel(ZERO, calls);
  await app.drag("label:曝光", { x: 30, y: 0 });
  await app.wait(30);
  expect(calls.length).toBe(0);

  await app.drag("label:曝光", { x: -10, y: 0 });
  await app.wait(30);
  expect(calls.length).toBe(0);

  await app.clock!.runFor(200);
  expect(calls.length).toBe(0);

  await app.clock!.runFor(200);
  expect(calls.length).toBe(1);
  expect(calls[0].kind).toBe("SetAdjustField");
  expect(calls[0].field).toBe("exposure");
  expect(typeof calls[0].raw).toBe("number");
});

test("single reset and reset-all buttons dispatch ResetAdjustField / ResetAllAdjustments and restore 0", async () => {
  setHistogramForTest(undefined);
  const calls: Call[] = [];
  const app = await openPanel({ ...ZERO, exposure: 0.6, contrast: 20 }, calls);
  await app.waitFor("text:+20");
  expect(app.enabled("id:adjust-reset-exposure")).toBe(true);
  expect(app.enabled("id:adjust-reset-contrast")).toBe(true);
  expect(app.enabled("id:adjust-reset-saturation")).toBe(false);
  expect(app.enabled("id:adjust-reset-all")).toBe(true);

  await app.press("id:adjust-reset-contrast");
  expect(calls[calls.length - 1]).toEqual({ kind: "ResetAdjustField", field: "contrast" });
  expect(app.enabled("id:adjust-reset-contrast")).toBe(false);
  expect(app.texts()).toContain("+0.60 EV");

  await app.press("id:adjust-reset-all");
  expect(calls[calls.length - 1]).toEqual({ kind: "ResetAllAdjustments" });
  expect(app.enabled("id:adjust-reset-all")).toBe(false);
  expect(app.texts()).toContain("0.00 EV");
});

test("histogram renders empty state when null and vertical bars when populated", async () => {
  expect(normalizeHistogram(null)).toBeNull();
  const ds = downsampleHistogram([10, 30, 40, 80], 2);
  expect(ds.length).toBe(2);
  expect(ds[1]).toBe(1);

  setHistogramForTest(undefined);
  const emptyApp = await openPanel(ZERO, [], null);
  await emptyApp.waitFor("id:adjust-histogram");
  expect(emptyApp.shows("id:adjust-histogram-empty")).toBe(true);
  expect(emptyApp.shows("id:adjust-histogram-chart")).toBe(false);

  setHistogramForTest(undefined);
  const ramp = makeRampHistogram(256);
  const fullApp = await openPanel(ZERO, [], ramp);
  await fullApp.waitFor("id:adjust-histogram-chart");
  expect(fullApp.shows("id:adjust-histogram-empty")).toBe(false);
  expect(fullApp.shows("id:adjust-histogram-bar-0")).toBe(true);
  expect(fullApp.shows("id:adjust-histogram-bar-" + String(HISTOGRAM_BUCKETS - 1))).toBe(true);
});
