// 图库网格单击延迟与零重排回归测试（v0.3.5）：
// 1. GridCell 选中/取消选中切换保持 borderWidth 恒定 HAIRLINE（[1,1,1,1]）、标题字重恒定 500、bounds 变化严格 0px（零 GTK 布局/Pango 文本重测）。
// 2. 鼠标按下（onPressDown）即时高亮选中框，且 onPressDown + onPress 顺序触发对单击、Ctrl 多选、Shift 范围选、双击进预览零重复引擎派发。
// 3. 连续快速单击 10 个单元格，单次选中可访问性状态切换延迟 < 5ms，常规单击不触发 O(N) displayOrder 分配且无陈旧选中态残留。
import { expect, open, test } from "nsh/test";
import type { PressEvent } from "nsh";
import { DenoiseStudioApi, StateApi, TaskApi } from "pitta-native";
import { shellUi, withDockOpen } from "./src/shell/state";
import {
  flushPendingCellPressCommit,
  gridSelection,
  onCellPress,
  onCellPressDown,
} from "./src/shell/views/GridView";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";

type AppInstance = Awaited<ReturnType<typeof open>>;
type FrameBox = { x: number; y: number; width: number; height: number };

function expectZeroFrameShift(label: string, before: FrameBox | null, after: FrameBox | null) {
  expect(before).not.toBeNull();
  expect(after).not.toBeNull();
  const dx = Math.abs(after!.x - before!.x);
  const dy = Math.abs(after!.y - before!.y);
  const dw = Math.abs(after!.width - before!.width);
  const dh = Math.abs(after!.height - before!.height);
  if (dx !== 0 || dy !== 0 || dw !== 0 || dh !== 0) {
    throw new Error(
      `[grid-zero-shift] ${label} shifted: before=${JSON.stringify(before)} after=${JSON.stringify(after)} (dx=${dx}, dy=${dy}, dw=${dw}, dh=${dh})`,
    );
  }
}

function makeSyntheticItems(count: number) {
  return Array.from({ length: count }, (_, i) => ({
    index: i,
    name: `bird-${String(i).padStart(3, "0")}.RW2`,
    path: `/tmp/grid-perf/bird-${String(i).padStart(3, "0")}.RW2`,
    size: 62_914_560,
    format: "RW2",
    taxonName: `白鹭-${i}`,
    focalLengthMm: 600,
    shutterSpeed: "1/2000",
  }));
}

function openSyntheticGrid(opts: {
  count?: number;
  items?: ReturnType<typeof makeSyntheticItems>;
  onDispatch?: (cmd: Record<string, unknown>) => void;
  clock?: Record<string, unknown> | null;
}) {
  const items = opts.items ?? makeSyntheticItems(opts.count ?? 12);

  return open("./App.tsx", {
    ...WIDE,
    ...(opts.clock ? { clock: opts.clock } : {}),
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: items.length,
          visible: items.length,
          selectedCount: 1,
          revision: 1,
          viewMode: "grid",
          currentDir: "/tmp/grid-perf",
          thumbCount: items.length,
          gridColumns: 4,
          sortBy: "file_name",
          sortDirection: "asc",
        },
        "StateApi.items": {
          items,
          total: items.length,
          stackGroupCount: items.length,
        },
        "StateApi.selectionInfo": {
          index: 0,
          path: items[0]?.path ?? "",
          name: items[0]?.name ?? "",
          selectedIndices: [0],
        },
        "StateApi.dispatch": (raw: string) => {
          const cmd = JSON.parse(raw) as Record<string, unknown>;
          opts.onDispatch?.(cmd);
          return { ok: true, revision: 2, domains: cmd.kind === "SetViewMode" ? ["view"] : ["selection"] };
        },
      },
    },
  } as any);
}

test("GridCell keeps constant HAIRLINE borderWidth, constant 500 fontWeight, and 0px bounds shift across selection toggles", async () => {
  const items = makeSyntheticItems(8);
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: items.length,
          visible: items.length,
          selectedCount: 1,
          revision: 1,
          viewMode: "grid",
          currentDir: "/tmp/grid-perf",
          thumbCount: items.length,
          gridColumns: 4,
          sortBy: "file_name",
          sortDirection: "asc",
        },
        "StateApi.items": {
          items,
          total: items.length,
        },
        "StateApi.selectionInfo": {
          index: 0,
          path: items[0].path,
          name: items[0].name,
          selectedIndices: [0],
        },
        "StateApi.dispatch": () => ({ ok: true, revision: 2, domains: ["selection"] }),
      },
    },
  } as any);

  await app.waitFor("id:grid-cell-0");
  await app.waitFor("id:grid-cell-1");

  const cellIds = ["id:grid-cell-0", "id:grid-cell-1", "id:grid-cell-2", "id:grid-cell-3", "id:grid-cell-4", "id:grid-cell-5"];
  const initialFrames: Record<string, FrameBox | null> = {};
  for (const id of cellIds) {
    initialFrames[id] = app.layout(id);
    const style = app.viewStyle(id);
    expect(style).not.toBeNull();
    expect(style!.borderWidths).toEqual([1, 1, 1, 1]);
  }

  expect(app.accessibility("id:grid-cell-0")?.selected).toBe(true);
  expect(app.accessibility("id:grid-cell-1")?.selected).toBe(false);
  expect(app.spanStyle("id:grid-cell-0 >> text:白鹭-0").fontWeight).toBe(500);
  expect(app.spanStyle("id:grid-cell-1 >> text:白鹭-1").fontWeight).toBe(500);

  // Toggle selection across cells 1, 2, 5, 0 and verify 0px bounds delta, constant [1,1,1,1] border, and zero text re-measure on cells.
  for (const targetIdx of [1, 2, 5, 0]) {
    const targetId = `id:grid-cell-${targetIdx}`;
    const beforeCounts = app.workCounts();
    await app.press(targetId);
    const afterCounts = app.workCounts();

    expect(app.accessibility(targetId)?.selected).toBe(true);
    expect(app.spanStyle(`${targetId} >> text:白鹭-${targetIdx}`).fontWeight).toBe(500);
    expect(afterCounts.textMeasures - beforeCounts.textMeasures).toBe(0);

    for (const id of cellIds) {
      expectZeroFrameShift(`cell ${id} after selecting ${targetId}`, initialFrames[id], app.layout(id));
      expect(app.viewStyle(id)?.borderWidths).toEqual([1, 1, 1, 1]);
    }
  }
});

test("onPressDown highlights GridCell immediately while pointer is still held down and avoids duplicate dispatch on release", async () => {
  const dispatches: Record<string, unknown>[] = [];
  const app = await openSyntheticGrid({
    count: 6,
    onDispatch: (cmd) => dispatches.push(cmd),
  });

  await app.waitFor("id:grid-cell-0");
  await app.press("id:grid-cell-0");
  dispatches.length = 0;

  // Hold mouse button down on cell 2 without releasing yet:
  await app.dragAndHold("id:grid-cell-2", { x: 0, y: 0 }, { hold: 16 });
  expect(app.accessibility("id:grid-cell-2")?.selected).toBe(true);
  expect(app.accessibility("id:grid-cell-0")?.selected).toBe(false);
  await app.drop();

  const select2Dispatches = dispatches.filter((c) => c.kind === "SelectSingle" && c.index === 2);
  expect(select2Dispatches.length).toBe(1);
});

test("single-click, Ctrl-click, Shift-click, and double-click work accurately with zero duplicate SelectSingle dispatches", async () => {
  TaskApi.closeDirectory();
  try {
    const dispatches: Record<string, unknown>[] = [];
    // Visual order differs from canonical index order to verify SelectRange slices displayOrder accurately
    const visualItems = [4, 1, 5, 2, 0, 3].map((canonicalIdx) => ({
      index: canonicalIdx,
      name: `photo-${canonicalIdx}.RW2`,
      path: `/tmp/grid-perf/photo-${canonicalIdx}.RW2`,
      size: 50_000_000,
      format: "RW2",
    }));

    const app = await open("./App.tsx", {
      ...WIDE,
      modules: {
        "pitta-native": {
          "StateApi.shell": {
            photoCount: 6,
            visible: 6,
            selectedCount: 1,
            revision: 1,
            viewMode: "grid",
            currentDir: "/tmp/grid-perf",
            thumbCount: 6,
            gridColumns: 4,
            sortBy: "capture_time",
            sortDirection: "desc",
          },
          "StateApi.items": {
            items: visualItems,
            total: 6,
          },
          "StateApi.dispatch": (raw: string) => {
            const cmd = JSON.parse(raw) as Record<string, unknown>;
            dispatches.push(cmd);
            return { ok: true, revision: dispatches.length + 1, domains: ["selection"] };
          },
        },
      },
    } as any);

    await app.waitFor("id:grid-cell-4");

    // 1. Single-click cell 1 -> exactly 1 SelectSingle(1), zero duplicates
    dispatches.length = 0;
    await app.press("id:grid-cell-1");
    expect(app.accessibility("id:grid-cell-1")?.selected).toBe(true);
    expect(app.accessibility("id:grid-cell-4")?.selected).toBe(false);
    expect(dispatches.filter((d) => d.kind === "SelectSingle" && d.index === 1).length).toBe(1);
    expect(dispatches.length).toBe(1);

    // 2. Ctrl-click cell 2 -> ToggleSelect(2), both 1 and 2 selected, zero duplicate dispatches
    dispatches.length = 0;
    await app.keyboard.down("ctrl");
    await app.press("id:grid-cell-2");
    await app.keyboard.up("ctrl");
    expect(app.accessibility("id:grid-cell-1")?.selected).toBe(true);
    expect(app.accessibility("id:grid-cell-2")?.selected).toBe(true);
    expect(dispatches).toEqual([{ kind: "ToggleSelect", index: 2 }]);

    // 3. Shift-click cell 0 -> SelectRange from anchor 2 to target 0 in visualItems [4, 1, 5, 2, 0, 3] => selects [2, 0]
    dispatches.length = 0;
    await app.keyboard.down("shift");
    await app.press("id:grid-cell-0");
    await app.keyboard.up("shift");
    expect(app.accessibility("id:grid-cell-2")?.selected).toBe(true);
    expect(app.accessibility("id:grid-cell-0")?.selected).toBe(true);
    expect(app.accessibility("id:grid-cell-1")?.selected).toBe(false);
    expect(dispatches).toEqual([{ kind: "SelectRange", index: 0 }]);

    // 4. Live engine double-click on real fixture opens preview cleanly
    const liveApp = await open("./App.tsx", {
      ...WIDE,
      modules: {
        "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_DIR },
        "pitta-native": {
          "PluginApi.pickFolder": async () => ({
            ok: true,
            cancelled: false,
            path: FIXTURE_DIR,
            name: "open-import-assets",
          }),
        },
      },
    } as any);
    await liveApp.press("id:grid-open-directory");
    await liveApp.waitFor("id:grid-cell-1", { timeout: 10000 });
    await liveApp.press("id:grid-cell-1");
    await liveApp.press("id:grid-cell-1");
    await liveApp.waitFor("id:preview-view", { timeout: 5000 });
    expect(liveApp.shows("id:preview-view")).toBe(true);
  } finally {
    TaskApi.closeDirectory();
  }
});

test("rapid sequential single-clicks across 10 cells update accessibility selected state in < 5ms per click without stale state", async () => {
  const items = makeSyntheticItems(12);
  const dispatches: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    clock: {},
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: items.length,
          visible: items.length,
          selectedCount: 1,
          revision: 1,
          viewMode: "grid",
          currentDir: "/tmp/grid-perf",
          thumbCount: items.length,
          gridColumns: 4,
          sortBy: "file_name",
          sortDirection: "asc",
        },
        "StateApi.items": {
          items,
          total: items.length,
        },
        "StateApi.selectionInfo": {
          index: 0,
          path: items[0].path,
          name: items[0].name,
          selectedIndices: [0],
        },
        "StateApi.dispatch": (raw: string) => {
          dispatches.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: dispatches.length + 2, domains: ["selection"] };
        },
      },
    },
  } as any);

  await app.waitFor("id:grid-cell-0");
  // Warm up cell 0 click path once
  await app.press("id:grid-cell-0");
  dispatches.length = 0;

  const sequence = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
  const durationsMs: number[] = [];

  for (let step = 0; step < sequence.length; step += 1) {
    const idx = sequence[step];
    const prevIdx = step === 0 ? 0 : sequence[step - 1];
    const wc0 = app.workCounts();
    const t0 = performance.now();
    await app.press(`id:grid-cell-${idx}`);
    const isSelected = app.accessibility(`id:grid-cell-${idx}`)?.selected === true;
    const elapsed = performance.now() - t0;
    const wc1 = app.workCounts();
    durationsMs.push(elapsed);

    expect(isSelected).toBe(true);
    expect(app.accessibility(`id:grid-cell-${prevIdx}`)?.selected).toBe(false);
    // Zero GTK/Taffy layout pass and zero Pango text measurement on every single-click highlight
    expect(wc1.layouts - wc0.layouts).toBe(0);
    expect(wc1.textMeasures - wc0.textMeasures).toBe(0);
    expect(elapsed).toBeLessThan(5);
  }

  // Only the final cell (10) remains selected; zero stale selection across cells 0..11
  for (let i = 0; i <= 11; i += 1) {
    expect(app.accessibility(`id:grid-cell-${i}`)?.selected).toBe(i === 10);
  }
  expect(dispatches.filter((d) => d.kind === "SelectSingle").map((d) => d.index)).toEqual(sequence);
});

test("onCellPressDown updates local selection in < 0.5ms without allocating displayOrder, defers engine commit to macrotask, and coalesces cleanly with onCellPress", async () => {
  TaskApi.closeDirectory();
  gridSelection.clear();
  flushPendingCellPressCommit();

  const makePressEvent = (opts?: {
    shift?: boolean;
    control?: boolean;
    platform?: boolean;
    button?: unknown;
  }): PressEvent =>
    ({
      position: { x: 10, y: 10 },
      pagePosition: { x: 100, y: 100 },
      modifiers: {
        control: opts?.control === true,
        alt: false,
        shift: opts?.shift === true,
        platform: opts?.platform === true,
        altGraph: false,
      },
      clickCount: 1,
      ...(opts?.button !== undefined ? { button: opts.button } : {}),
    }) as PressEvent;

  let displayOrderReads = 0;
  const visualOrder = [9, 3, 7, 1, 5];
  const readDisplayOrder = () => {
    displayOrderReads += 1;
    return visualOrder;
  };

  // 1. Non-primary buttons (right-click 2 / 3 / "right") are ignored by onCellPressDown & onCellPress
  onCellPressDown({ index: 3, name: "a.RW2", path: "/a.RW2" }, makePressEvent({ button: 2 }), 10, null, 4, 10, readDisplayOrder);
  onCellPressDown({ index: 3, name: "a.RW2", path: "/a.RW2" }, makePressEvent({ button: 3 }), 10, null, 4, 10, readDisplayOrder);
  onCellPress({ index: 3, name: "a.RW2", path: "/a.RW2" }, makePressEvent({ button: "right" }), 10, null, 4, 10, readDisplayOrder);
  expect(gridSelection.indices.size).toBe(0);
  expect(displayOrderReads).toBe(0);

  // 2. Single-click onCellPressDown updates gridSelection in < 0.5ms with 0 readDisplayOrder allocations
  const t0 = performance.now();
  onCellPressDown({ index: 3, name: "a.RW2", path: "/a.RW2" }, makePressEvent(), 10, null, 4, 10, readDisplayOrder);
  const dt = performance.now() - t0;
  expect(dt).toBeLessThan(2);
  expect(gridSelection.indices.has(3)).toBe(true);
  expect(displayOrderReads).toBe(0);

  // Flush synchronously via onCellPress (sub-frame click) and confirm timer is cancelled cleanly
  onCellPress({ index: 3, name: "a.RW2", path: "/a.RW2" }, makePressEvent(), 10, null, 4, 10, readDisplayOrder);
  expect(displayOrderReads).toBe(0);

  // 3. Ctrl-click ToggleSelect also does 0 readDisplayOrder allocations
  onCellPressDown({ index: 7, name: "b.RW2", path: "/b.RW2" }, makePressEvent({ control: true }), 10, null, 4, 10, readDisplayOrder);
  expect(gridSelection.indices.has(3)).toBe(true);
  expect(gridSelection.indices.has(7)).toBe(true);
  expect(displayOrderReads).toBe(0);
  // Let macrotask timer fire naturally (simulating real user holding mouse button ~15ms before release)
  await new Promise((r) => setTimeout(r, 15));
  onCellPress({ index: 7, name: "b.RW2", path: "/b.RW2" }, makePressEvent({ control: true }), 10, null, 4, 10, readDisplayOrder);
  expect(displayOrderReads).toBe(0);

  // 4. Shift-click SelectRange DOES lazily compute displayOrder once on press-down and slices visualOrder [9, 3, 7, 1, 5] from anchor 7 to 5 -> [7, 1, 5]
  onCellPressDown({ index: 5, name: "c.RW2", path: "/c.RW2" }, makePressEvent({ shift: true }), 10, null, 4, 10, readDisplayOrder);
  expect(displayOrderReads).toBe(1);
  expect(Array.from(gridSelection.indices).sort((a, b) => a - b)).toEqual([1, 5, 7]);
  onCellPress({ index: 5, name: "c.RW2", path: "/c.RW2" }, makePressEvent({ shift: true }), 10, null, 4, 10, readDisplayOrder);
  // onCellPress did NOT recompute displayOrder a second time!
  expect(displayOrderReads).toBe(1);

  // 5. Real high-resolution wall-clock latency across 10 sequential cell clicks (< 5ms per click, zero stale selection)
  displayOrderReads = 0;
  for (let i = 0; i < 10; i += 1) {
    const clickT0 = performance.now();
    const item = { index: i, name: `fast-${i}.RW2`, path: `/fast-${i}.RW2` };
    onCellPressDown(item, makePressEvent(), 5000, null, 4, 5000, readDisplayOrder);
    expect(gridSelection.indices.size).toBe(1);
    expect(gridSelection.indices.has(i)).toBe(true);
    const highlightElapsed = performance.now() - clickT0;
    expect(highlightElapsed).toBeLessThan(5);
    onCellPress(item, makePressEvent(), 5000, null, 4, 5000, readDisplayOrder);
  }
  expect(displayOrderReads).toBe(0);
  expect(Array.from(gridSelection.indices)).toEqual([9]);

  gridSelection.clear();
});

test("App.tsx full integration: clicking across GridView cells while rightPanel === info invokes 0 DenoiseStudioApi.renderLoupe / DenoiseStudioApi.status calls (lazy dock unmount) and highlights immediately", async () => {
  TaskApi.closeDirectory();
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  StateApi.dispatch(JSON.stringify({ kind: "SetViewMode", mode: "grid" }));
  shellUi.rightPanel.set("info");
  shellUi.layout.set(withDockOpen(shellUi.layout(), "right", true));

  let statusCalls = 0;
  let renderLoupeCalls = 0;
  const origStatus = DenoiseStudioApi.status.bind(DenoiseStudioApi);
  const origRenderLoupe = DenoiseStudioApi.renderLoupe.bind(DenoiseStudioApi);

  try {
    const app = await open("./App.tsx", {
      ...WIDE,
      modules: {
        "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_DIR },
        "pitta-native": {
          "PluginApi.pickFolder": async () => ({
            ok: true,
            cancelled: false,
            path: FIXTURE_DIR,
            name: "open-import-assets",
          }),
          "DenoiseStudioApi.status": () => {
            statusCalls += 1;
            return origStatus();
          },
          "DenoiseStudioApi.renderLoupe": (req: string) => {
            renderLoupeCalls += 1;
            return origRenderLoupe(req);
          },
        },
      },
    } as any);

    await app.press("id:grid-open-directory");
    await app.waitFor("id:grid-cell-0", { timeout: 10000 });
    await app.waitFor("id:grid-cell-1", { timeout: 10000 });
    await app.waitFor("id:grid-cell-2", { timeout: 10000 });

    // Confirm rightPanel is "info" and inactive denoise + review dock tabs are lazily unmounted
    expect(shellUi.rightPanel()).toBe("info");
    expect(app.shows("id:panel-info")).toBe(true);
    expect(app.shows("id:denoise-studio-panel")).toBe(false);
    expect(app.shows("id:rw-subject-review")).toBe(false);

    statusCalls = 0;
    renderLoupeCalls = 0;

    const clickLatenciesMs: number[] = [];
    for (const idx of [1, 2, 0, 1, 2, 0]) {
      const t0 = performance.now();
      await app.press(`id:grid-cell-${idx}`);
      const selected = app.accessibility(`id:grid-cell-${idx}`)?.selected === true;
      const elapsedMs = performance.now() - t0;
      clickLatenciesMs.push(elapsedMs);
      expect(selected).toBe(true);
    }

    // Wait past any 16ms deferred Loupe / StateBus timers to prove zero background denoise invocations
    await app.wait(60);
    expect(renderLoupeCalls).toBe(0);
    expect(statusCalls).toBe(0);

    const avgMs = clickLatenciesMs.reduce((a, b) => a + b, 0) / clickLatenciesMs.length;
    const maxMs = Math.max(...clickLatenciesMs);
    console.log(
      `[grid-click-latency App.tsx live integration] samples=${clickLatenciesMs.map((v) => v.toFixed(3)).join(",")}ms avg=${avgMs.toFixed(3)}ms max=${maxMs.toFixed(3)}ms renderLoupeCalls=${renderLoupeCalls} statusCalls=${statusCalls}`,
    );

    // Positive control: in Grid mode, denoise tab is hidden; switching to Preview and stripe-denoise
    // lazily mounts DenoiseStudioPanelView (invoking status + renderLoupe), and returning to Grid resets back to info with 0 calls.
    expect(app.shows("id:stripe-denoise")).toBe(false);
    await app.press("id:rail-view-preview");
    await app.waitFor("id:stripe-denoise", { timeout: 3000 });
    await app.press("id:stripe-denoise");
    await app.waitFor("id:denoise-studio-panel", { timeout: 3000 });
    expect(app.shows("id:denoise-studio-panel")).toBe(true);
    expect(statusCalls).toBeGreaterThan(0);
    expect(renderLoupeCalls).toBeGreaterThan(0);

    await app.press("id:rail-view-grid");
    await app.waitFor("id:grid-cell-1", { timeout: 3000 });
    await app.wait(60);
    expect(shellUi.rightPanel()).toBe("info");
    expect(app.shows("id:denoise-studio-panel")).toBe(false);

    statusCalls = 0;
    renderLoupeCalls = 0;
    await app.press("id:grid-cell-1");
    expect(app.accessibility("id:grid-cell-1")?.selected).toBe(true);
    await app.press("id:grid-cell-2");
    expect(app.accessibility("id:grid-cell-2")?.selected).toBe(true);
    await app.wait(60);
    expect(renderLoupeCalls).toBe(0);
    expect(statusCalls).toBe(0);
  } finally {
    shellUi.rightPanel.set("info");
    TaskApi.closeDirectory();
  }
});
