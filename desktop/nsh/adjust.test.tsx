// 右栏调整面板测试：滑杆值来自 adjust()、拖动去抖 350ms 后只派发一次 SetAdjustField、重置派发 ResetAdjustField / ResetAllAdjustments、无选中时置灰。
import { expect, open, test } from "nsh/test";
import { ADJUST_DEBOUNCE_MS, ADJUST_FIELDS, formatExposure, formatTone, normalizeAdjust, readAdjust } from "./src/shell/panels/AdjustPanel";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const PANEL = { width: 268, height: 600, platform: "linux" as const };
const ZERO = { exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 };

type Call = Record<string, unknown>;

/** 打开测试入口：StateApi.adjust 用 stub（测试里模块 stub 的返回值走异步 Promise），StateApi.dispatch 记录命令。 */
async function openPanel(adjust: Record<string, number>, calls: Call[]) {
  const app = await open("./adjust-entry.tsx", {
    ...PANEL,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Call);
          return { ok: true, revision: 2, domains: ["adjust"] };
        },
        "StateApi.adjust": () => adjust,
      },
    },
  } as any);
  return app;
}

test("format helpers and normalization", () => {
  expect(formatExposure(0)).toBe("0.00 EV");
  expect(formatExposure(1.2)).toBe("+1.20 EV");
  expect(formatExposure(-0.6)).toBe("-0.60 EV");
  expect(formatTone(0)).toBe("0");
  expect(formatTone(15)).toBe("+15");
  expect(formatTone(-40)).toBe("-40");
  expect(ADJUST_FIELDS.length).toBe(7);
  expect(normalizeAdjust({ exposure: 1, contrast: 5, tint: "bad" })).toEqual({ ...ZERO, exposure: 1, contrast: 5 });
  expect(ADJUST_DEBOUNCE_MS).toBe(350);
});

test("real StateApi.adjust() is available and neutral by default", () => {
  expect(readAdjust()).toEqual(ZERO);
});

test("panel renders seven sliders with values from StateApi.adjust()", async () => {
  const calls: Call[] = [];
  const app = await openPanel({ exposure: 0.6, contrast: 15, saturation: -20, shadows: 10, highlights: -5, temperature: 30, tint: -12 }, calls);
  expect(app.shows("id:panel-adjust")).toBe(true);
  for (const spec of ADJUST_FIELDS) {
    expect(app.shows("id:adjust-row-" + spec.field)).toBe(true);
  }
  await app.waitFor("text:+0.60 EV");
  expect(app.texts()).toContain("曝光");
  expect(app.texts()).toContain("+15");
  expect(app.texts()).toContain("-20");
  expect(app.texts()).toContain("-12");
  expect(app.accessibility("label:对比度")?.value).toBe("15");
  expect(app.accessibility("label:色温")?.value).toBe("30");
  expect(app.enabled("id:adjust-reset-exposure")).toBe(true);
  expect(app.enabled("id:adjust-reset-tint")).toBe(true);
  expect(app.enabled("id:adjust-reset-all")).toBe(true);
  expect(calls.length).toBe(0);
});

test("neutral field keeps its reset button disabled and all-reset enabled only when non-neutral", async () => {
  const calls: Call[] = [];
  const app = await openPanel({ ...ZERO, exposure: 0, contrast: 0, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 }, calls);
  await app.wait(30);
  for (const spec of ADJUST_FIELDS) {
    expect(app.enabled("id:adjust-reset-" + spec.field)).toBe(false);
  }
  expect(app.enabled("id:adjust-reset-all")).toBe(false);
  expect(calls.length).toBe(0);
});

test("no selection disables sliders and shows a hint", async () => {
  const calls: Call[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "preview",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
        },
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Call);
          return { ok: true, revision: 1, domains: [] };
        },
      },
    },
  } as any);
  await app.press("id:stripe-adjust");
  await app.waitFor("id:panel-adjust");
  expect(app.shows("id:adjust-empty")).toBe(true);
  expect(app.texts()).toContain("未选中照片");
  expect(app.shows("id:adjust-slider-exposure")).toBe(false);
  expect(app.enabled("id:adjust-reset-all")).toBe(false);
  expect(calls.length).toBe(0);
});

test("dragging a slider debounces 350ms and dispatches SetAdjustField once", async () => {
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
  // 去抖后的显示与滑杆值来自最新拖动
  expect(app.accessibility("label:曝光")?.value).toBe(String(calls[0].raw));
});

test("reset button dispatches ResetAdjustField for that field, reset all dispatches ResetAllAdjustments", async () => {
  const calls: Call[] = [];
  const app = await openPanel({ exposure: 0.3, contrast: 20, saturation: 0, shadows: 0, highlights: 0, temperature: 0, tint: 0 }, calls);
  await app.waitFor("text:+20");
  await app.press("id:adjust-reset-contrast");
  expect(calls[calls.length - 1]).toEqual({ kind: "ResetAdjustField", field: "contrast" });
  // 重置后字段回到中性并置灰重置按钮
  await app.waitFor("text:0");
  expect(app.enabled("id:adjust-reset-contrast")).toBe(false);
  await app.press("id:adjust-reset-all");
  expect(calls[calls.length - 1]).toEqual({ kind: "ResetAllAdjustments" });
  expect(calls.filter((c) => c.kind === "SetAdjustField").length).toBe(0);
});

test("panel fits 1366x768 without overflow", async () => {
  type Node = { testID?: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: Node[] };
  const app = await open("./App.tsx", {
    ...WIDE,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "preview",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
        },
        "StateApi.dispatch": () => ({ ok: true, revision: 1, domains: [] }),
      },
    },
  } as any);
  await app.press("id:stripe-adjust");
  await app.waitFor("id:panel-adjust");
  const all: Node[] = [];
  const walk = (nodes: Node[]) => {
    for (const n of nodes) {
      all.push(n);
      if (n.children) walk(n.children);
    }
  };
  walk(app.layoutTree() as Node[]);
  const bad = all.filter((n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped));
  expect(bad.map((n) => n.testID ?? "node")).toEqual([]);
});

test("panel groups sliders into basic/light/color and wires reuse and crop quick bars", async () => {
  const calls: Call[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "preview",
          photoCount: 3,
          selectedCount: 2,
          visible: 3,
          revision: 1,
        },
        "StateApi.adjust": () => ({
          ...ZERO,
          hasClipboard: true,
          hasPrevious: true,
        }),
        "StateApi.dispatch": (payload: string) => {
          calls.push(JSON.parse(payload) as Call);
          return { ok: true, revision: 2, domains: ["adjust"] };
        },
      },
    },
  } as any);
  await app.press("id:stripe-adjust");
  await app.waitFor("id:adjust-group-basic", { timeout: 5000 });
  expect(app.shows("id:adjust-group-light")).toBe(true);
  expect(app.shows("id:adjust-group-color")).toBe(true);
  expect(app.shows("id:adjust-reuse-bar")).toBe(true);
  expect(app.shows("id:adjust-crop-bar")).toBe(true);
  expect(app.shows("id:adjust-apply-selection")).toBe(true);
  await app.wait(60);
  expect(app.enabled("id:adjust-paste")).toBe(true);
  expect(app.enabled("id:adjust-reuse-previous")).toBe(true);

  await app.press("id:adjust-copy");
  await app.press("id:adjust-paste");
  await app.press("id:adjust-reuse-previous");
  await app.press("id:adjust-apply-selection");
  await app.press("id:adjust-crop-enter");
  await app.press("id:adjust-rotate-ccw");
  await app.press("id:adjust-rotate-cw");
  await app.press("id:adjust-flip-h");
  await app.wait(60);

  expect(calls).toContainEqual({ kind: "CopyAdjustments" });
  expect(calls).toContainEqual({ kind: "PasteAdjustments" });
  expect(calls).toContainEqual({ kind: "ReusePreviousAdjustments" });
  expect(calls).toContainEqual({ kind: "ApplyAdjustmentsToSelection" });
  expect(calls).toContainEqual({ kind: "EnterCropMode" });
  expect(calls).toContainEqual({ kind: "Rotate90Ccw" });
  expect(calls).toContainEqual({ kind: "Rotate90Cw" });
  expect(calls).toContainEqual({ kind: "FlipHorizontal" });
});
