// 点击零位移回归测试（v0.3.4）：
// 验证 SegmentedControl、IconButton、Button、Header 视图分段标签、Shell 左右停靠栏标签、
// FilterBar 快捷筛选/色标/语义/星级芯片、InfoPanel 旗标三段切换、PreviewView 堆叠与降噪 HUD 芯片及对比分屏
// 在点击/选中态切换前后 x/y/width/height 变化严格为 0px，borderWidth 恒定为 HAIRLINE（解析为 1pt），
// 且右栏 5 页签（信息 | 调整 | 降噪 | 保存 | 校核）在 1366x768 与 1024x600 下零裁剪、零溢出。
import { expect, open, test } from "nsh/test";
import { DenoiseStudioApi, TaskApi } from "pitta-native";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
const FIXTURE_FOLDER = "../docs/prototypes/open-import-assets";

type AppInstance = Awaited<ReturnType<typeof open>>;

type LayoutNode = {
  type: string;
  testID?: string | null;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: LayoutNode[];
};

type FrameBox = { x: number; y: number; width: number; height: number };

function flatten(nodes: LayoutNode[], out: LayoutNode[] = []): LayoutNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

function findNode(nodes: LayoutNode[], testID: string): LayoutNode | null {
  for (const n of nodes) {
    if (!n.hidden && n.testID === testID) return n;
    if (n.children) {
      const hit = findNode(n.children, testID);
      if (hit) return hit;
    }
  }
  return null;
}

function expectZeroFrameShift(label: string, before: FrameBox | null, after: FrameBox | null) {
  expect(before).not.toBeNull();
  expect(after).not.toBeNull();
  const dx = Math.abs(after!.x - before!.x);
  const dy = Math.abs(after!.y - before!.y);
  const dw = Math.abs(after!.width - before!.width);
  const dh = Math.abs(after!.height - before!.height);
  if (dx !== 0 || dy !== 0 || dw !== 0 || dh !== 0) {
    throw new Error(
      `[zero-shift] ${label} shifted: before=${JSON.stringify(before)} after=${JSON.stringify(after)} (dx=${dx}, dy=${dy}, dw=${dw}, dh=${dh})`,
    );
  }
}

function expectConstantHairlineBorder(app: AppInstance, selector: string) {
  const style = app.viewStyle(selector);
  expect(style).not.toBeNull();
  expect(style!.borderWidths).toEqual([1, 1, 1, 1]);
}

function openAppWithFixtures(vp: { width: number; height: number; platform: "linux" }) {
  return open("./App.tsx", {
    ...vp,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => FIXTURE_FOLDER },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({
          ok: true,
          cancelled: false,
          path: FIXTURE_FOLDER,
          name: "open-import-assets",
        }),
      },
    },
  } as any);
}

test("right dock 5 tabs keep 0px frame shift on click and stay unclipped at 1366x768 and 1024x600", async () => {
  for (const vp of [WIDE, NARROW]) {
    const app = await open("./App.tsx", {
      ...vp,
      modules: {
        "pitta-native": {
          "StateApi.shell": {
            viewMode: "preview",
            photoCount: 2,
            selectedCount: 1,
            visible: 2,
            revision: 1,
            currentDir: "../docs/prototypes/open-import-assets",
          },
        },
      },
    } as any);
    await app.waitFor("id:stripe-denoise", { timeout: 5000 });
    const tabIds = [
      "id:stripe-info",
      "id:stripe-adjust",
      "id:stripe-denoise",
      "id:stripe-save",
      "id:stripe-review",
    ];
    for (const id of tabIds) {
      expect(app.shows(id)).toBe(true);
      expectConstantHairlineBorder(app, id);
    }

    const initialFrames = Object.fromEntries(tabIds.map((id) => [id, app.layout(id)]));
    const dockHeader = app.layout("id:dock-header-right");
    expect(dockHeader).not.toBeNull();

    for (const clickId of ["id:stripe-adjust", "id:stripe-denoise", "id:stripe-save", "id:stripe-review", "id:stripe-info"]) {
      await app.press(clickId);
      await app.wait(40);
      expect(app.accessibility(clickId)?.selected).toBe(true);

      const headerSubtree = findNode(app.layoutTree() as LayoutNode[], "dock-header-right");
      expect(headerSubtree).not.toBeNull();
      const clippedInsideHeader = flatten([headerSubtree!]).filter((n) => !n.hidden && n.clipped);
      expect(clippedInsideHeader.map((n) => n.testID ?? n.type)).toEqual([]);

      for (const id of tabIds) {
        const cur = app.layout(id);
        expect(cur).not.toBeNull();
        expect(cur!.clipped).toBe(false);
        expect(cur!.x).toBeGreaterThanOrEqual(dockHeader!.x - 0.5);
        expect(cur!.x + cur!.width).toBeLessThanOrEqual(dockHeader!.x + dockHeader!.width + 0.5);
        expectZeroFrameShift(`${vp.width}x${vp.height} ${id} after pressing ${clickId}`, initialFrames[id], cur);
        expectConstantHairlineBorder(app, id);
      }
    }
  }
});

test("top view switcher tabs, left dock tabs, and header toggle IconButtons keep 0px frame shift at 1366x768 and 1024x600", async () => {
  for (const vp of [WIDE, NARROW]) {
    TaskApi.closeDirectory();
    const app = await openAppWithFixtures(vp);
    await app.press("id:left-open-folder");
    await app.waitFor("id:grid-list", { timeout: 10000 });
    await app.press("id:grid-cell-0");
    await app.wait(80);

    const viewSelectors = [
      "id:rail-view-grid",
      "id:rail-view-preview",
      "id:header-quick-identify",
      "id:rail-view-species",
      "id:rail-view-map",
    ].filter((s) => app.shows(s));
    expect(viewSelectors.length).toBeGreaterThanOrEqual(3);
    const viewBefore = Object.fromEntries(viewSelectors.map((s) => [s, app.layout(s)]));
    for (const s of viewSelectors) expectConstantHairlineBorder(app, s);

    for (const target of ["id:rail-view-preview", "id:rail-view-species", "id:rail-view-map", "id:rail-view-grid"].filter((s) =>
      viewSelectors.includes(s),
    )) {
      await app.press(target);
      await app.wait(50);
      expect(app.accessibility(target)?.selected).toBe(true);
      for (const s of viewSelectors) {
        expectZeroFrameShift(`${vp.width}x${vp.height} ${s} after pressing ${target}`, viewBefore[s], app.layout(s));
        expectConstantHairlineBorder(app, s);
      }
    }

    // Press header-quick-identify (switches to full-window tab, then roundtrips back to grid)
    await app.press("id:header-quick-identify");
    await app.wait(60);
    expect(app.accessibility("id:header-quick-identify")?.selected).toBe(true);
    for (const s of viewSelectors) {
      expectZeroFrameShift(`${vp.width}x${vp.height} ${s} while quick-identify selected`, viewBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
    await app.press("id:rail-view-grid");
    await app.wait(60);
    for (const s of viewSelectors) {
      expectZeroFrameShift(`${vp.width}x${vp.height} ${s} after quick-identify roundtrip`, viewBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }

    // Left dock tabs (dock-tab-left-explorer, dock-tab-left-batch)
    const leftSelectors = ["id:dock-tab-left-explorer", "id:dock-tab-left-batch"];
    for (const s of leftSelectors) {
      expect(app.shows(s)).toBe(true);
      expectConstantHairlineBorder(app, s);
    }
    const leftBefore = Object.fromEntries(leftSelectors.map((s) => [s, app.layout(s)]));
    for (const target of ["id:dock-tab-left-batch", "id:dock-tab-left-explorer"]) {
      await app.press(target);
      await app.wait(40);
      expect(app.accessibility(target)?.selected).toBe(true);
      for (const s of leftSelectors) {
        expectZeroFrameShift(`${vp.width}x${vp.height} ${s} after pressing ${target}`, leftBefore[s], app.layout(s));
        expectConstantHairlineBorder(app, s);
      }
    }

    // Header toggle IconButtons (id:header-toggle-left, id:header-toggle-right)
    for (const toggleSel of ["id:header-toggle-left", "id:header-toggle-right"]) {
      const before = app.layout(toggleSel);
      expectConstantHairlineBorder(app, toggleSel);
      await app.press(toggleSel);
      await app.wait(40);
      expectZeroFrameShift(`${vp.width}x${vp.height} ${toggleSel} toggled off`, before, app.layout(toggleSel));
      expectConstantHairlineBorder(app, toggleSel);
      await app.press(toggleSel);
      await app.wait(40);
      expectZeroFrameShift(`${vp.width}x${vp.height} ${toggleSel} toggled on`, before, app.layout(toggleSel));
      expectConstantHairlineBorder(app, toggleSel);
    }
  }
  TaskApi.closeDirectory();
});

test("Button, IconButton, SegmentedControl (block & inline), FilterBar chips, and InfoPanel flag segments keep 0px shift", async () => {
  TaskApi.closeDirectory();
  const app = await openAppWithFixtures(WIDE);
  await app.press("id:left-open-folder");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  await app.press("id:grid-cell-0");
  await app.waitFor("id:info-flag-segment-pick", { timeout: 5000 });

  // 1. Header AI options IconButton + Popover Buttons (ghost <-> secondary & secondary <-> primary)
  const aiOptBefore = app.layout("id:header-ai-options");
  expectConstantHairlineBorder(app, "id:header-ai-options");
  await app.press("id:header-ai-options");
  await app.waitFor("id:header-ai-popover");
  expectZeroFrameShift("IconButton id:header-ai-options open", aiOptBefore, app.layout("id:header-ai-options"));
  expectConstantHairlineBorder(app, "id:header-ai-options");

  const modelSelectBefore = app.layout("id:header-ai-model-select");
  expectConstantHairlineBorder(app, "id:header-ai-model-select");
  for (const target of [
    "id:header-ai-model-pitta.classifier.birdtrace",
    "id:header-ai-model-pitta.classifier.bioclip25",
    "id:header-ai-model-auto",
  ]) {
    await app.press("id:header-ai-model-select");
    await app.waitFor(target);
    await app.press(target);
    await app.wait(50);
    expectZeroFrameShift(`ModelSelect id:header-ai-model-select after ${target}`, modelSelectBefore, app.layout("id:header-ai-model-select"));
    expectConstantHairlineBorder(app, "id:header-ai-model-select");
  }

  const forceBefore = app.layout("id:header-ai-force");
  expectConstantHairlineBorder(app, "id:header-ai-force");
  await app.press("id:header-ai-force");
  await app.wait(40);
  expectZeroFrameShift("Button secondary->primary id:header-ai-force", forceBefore, app.layout("id:header-ai-force"));
  expectConstantHairlineBorder(app, "id:header-ai-force");
  await app.press("id:header-ai-force");
  await app.wait(40);
  expectZeroFrameShift("Button primary->secondary id:header-ai-force", forceBefore, app.layout("id:header-ai-force"));
  await app.keyboard.press("escape");
  await app.wait(50);

  // 2. FilterBar triage ToggleGroupItems + bird crop IconButton
  const triageIds = [
    "id:filter-all",
    "id:filter-pick",
    "id:filter-review",
    "id:filter-unrecognized",
    "id:grid-bird-crop-toggle",
  ];
  const triageBefore = Object.fromEntries(triageIds.map((s) => [s, app.layout(s)]));
  for (const s of triageIds) expectConstantHairlineBorder(app, s);
  for (const target of [
    "id:filter-pick",
    "id:filter-review",
    "id:filter-unrecognized",
    "id:filter-all",
    "id:grid-bird-crop-toggle",
    "id:grid-bird-crop-toggle",
  ]) {
    await app.press(target);
    await app.wait(50);
    for (const s of triageIds) {
      expectZeroFrameShift(`FilterBar triage ${s} after ${target}`, triageBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }

  // 3. FilterBar more panel rating Buttons & color chips (filter-color-*)
  const moreBtnBefore = app.layout("id:filter-more");
  expectConstantHairlineBorder(app, "id:filter-more");
  await app.press("id:filter-more");
  await app.waitFor("id:filter-more-panel");
  expectZeroFrameShift("FilterBar id:filter-more after opening panel", moreBtnBefore, app.layout("id:filter-more"));
  expectConstantHairlineBorder(app, "id:filter-more");

  // Activate minRating=1 first so filter-active-chips row is already mounted above filter-more-panel,
  // then verify toggling rating buttons & color chips keeps exact x, y, width, height with 0px shift!
  await app.press("id:filter-min-rating-1");
  await app.waitFor("id:filter-active-chips");

  const ratingIds = ["id:filter-min-rating-1", "id:filter-min-rating-2", "id:filter-min-rating-3"];
  const ratingBefore = Object.fromEntries(ratingIds.map((s) => [s, app.layout(s)]));
  for (const target of ["id:filter-min-rating-3", "id:filter-min-rating-2", "id:filter-min-rating-1"]) {
    await app.press(target);
    await app.wait(50);
    for (const s of ratingIds) {
      expectZeroFrameShift(`FilterBar rating ${s} after ${target}`, ratingBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }

  const colorIds = ["id:filter-color-red", "id:filter-color-yellow", "id:filter-color-green"];
  const colorBefore = Object.fromEntries(colorIds.map((s) => [s, app.layout(s)]));
  for (const s of colorIds) expectConstantHairlineBorder(app, s);
  for (const target of ["id:filter-color-red", "id:filter-color-green", "id:filter-color-green"]) {
    await app.press(target);
    await app.wait(50);
    for (const s of colorIds) {
      expectZeroFrameShift(`FilterBar color ${s} after ${target}`, colorBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }
  await app.press("id:filter-clear-all");
  await app.wait(50);
  await app.press("id:filter-more");
  await app.wait(40);

  // 4. FilterBar semantic chips (ghost <-> primary Button)
  await app.press("id:filter-semantic");
  await app.waitFor("id:filter-semantic-bar");
  const semIds = ["id:filter-semantic-chip-in_flight", "id:filter-semantic-chip-flock"];
  const semBefore = Object.fromEntries(semIds.map((s) => [s, app.layout(s)]));
  for (const s of semIds) expectConstantHairlineBorder(app, s);
  for (let i = 0; i < 2; i += 1) {
    await app.press("id:filter-semantic-chip-in_flight");
    await app.wait(50);
    for (const s of semIds) {
      expectZeroFrameShift(`FilterBar semantic chip ${s} toggle #${i}`, semBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }
  await app.press("id:filter-semantic");
  await app.wait(40);

  // 5. InfoPanel CompactFlagSegmented
  await app.press("id:grid-cell-0");
  await app.waitFor("id:info-flag-segment-pick");
  const flagIds = ["id:info-flag-segment-pick", "id:info-flag-segment-reject", "id:info-flag-segment-none"];
  const flagBefore = Object.fromEntries(flagIds.map((s) => [s, app.layout(s)]));
  for (const s of flagIds) expectConstantHairlineBorder(app, s);
  for (const target of ["id:info-flag-segment-pick", "id:info-flag-segment-reject", "id:info-flag-segment-none"]) {
    await app.press(target);
    await app.wait(50);
    expect(app.accessibility(target)?.selected).toBe(true);
    for (const s of flagIds) {
      expectZeroFrameShift(`InfoPanel flag ${s} after ${target}`, flagBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }

  // 6. Block SegmentedControl in SavePanel (save-scope & save-conflict, preview mode)
  await app.press("id:rail-view-preview");
  await app.waitFor("id:stripe-save", { timeout: 5000 });
  await app.press("id:stripe-save");
  await app.waitFor("id:panel-save");
  const conflictIds = ["id:save-conflict-rename", "id:save-conflict-skip", "id:save-conflict-overwrite"];
  const conflictBefore = Object.fromEntries(conflictIds.map((s) => [s, app.layout(s)]));
  for (const s of conflictIds) expectConstantHairlineBorder(app, s);
  for (const target of ["id:save-conflict-skip", "id:save-conflict-overwrite", "id:save-conflict-rename"]) {
    await app.press(target);
    await app.wait(40);
    for (const s of conflictIds) {
      expectZeroFrameShift(`SavePanel conflict ${s} after ${target}`, conflictBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }

  // 7. Inline SegmentedControl in AudioRecorderDialog (recorder-mode-switch)
  await app.press("id:menu-recognize");
  await app.waitFor("id:menu-recognize-popover", { timeout: 3000 });
  await app.press("id:menu-audio-recorder");
  await app.waitFor("id:recorder-mode-switch", { timeout: 5000 });
  const recSegIds = ["id:recorder-mode-switch-standalone", "id:recorder-mode-switch-photo_memo"];
  const recSegBefore = Object.fromEntries(recSegIds.map((s) => [s, app.layout(s)]));
  for (const s of recSegIds) expectConstantHairlineBorder(app, s);
  for (const target of ["id:recorder-mode-switch-photo_memo", "id:recorder-mode-switch-standalone"]) {
    await app.press(target);
    await app.wait(40);
    for (const s of recSegIds) {
      expectZeroFrameShift(`SegmentedControl inline ${s} after ${target}`, recSegBefore[s], app.layout(s));
      expectConstantHairlineBorder(app, s);
    }
  }
  await app.keyboard.press("escape");
  await app.wait(40);
  TaskApi.closeDirectory();
});

test("PreviewView stack member chips, denoise HUD chips, and compare panes keep 0px shift and constant HAIRLINE border", async () => {
  try {
    // 1. Stack member chips (JPG vs ARW active state)
    const makeStackPreviewApp = (activeMemberIndex: number) =>
      open("./App.tsx", {
        ...WIDE,
        modules: {
          "pitta-native": {
            "StateApi.snapshot": { items: 2, visible: 2, selected: 1, revision: activeMemberIndex + 1, viewMode: "preview" },
            "StateApi.shell": {
              photoCount: 2,
              visible: 2,
              selectedCount: 1,
              revision: activeMemberIndex + 1,
              viewMode: "preview",
              cropMode: false,
              cropDraft: null,
            },
            "StateApi.selectionInfo": {
              index: activeMemberIndex,
              name: "pair.jpg",
              path: FIXTURE_FOLDER + "/sample-0.jpg",
              width: 4000,
              height: 3000,
              stackInfo: {
                groupKey: "pair-1",
                memberIndex: activeMemberIndex,
                memberCount: 2,
                isLeader: true,
                members: [
                  { index: 0, memberIndex: 0, label: "JPG", isActive: activeMemberIndex === 0 },
                  { index: 1, memberIndex: 1, label: "ARW", isActive: activeMemberIndex === 1 },
                ],
              },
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

    const app0 = await makeStackPreviewApp(0);
    await app0.waitFor("id:preview-stack-member-0");
    const stackIds = ["id:preview-stack-member-0", "id:preview-stack-member-1"];
    for (const s of stackIds) expectConstantHairlineBorder(app0, s);
    expect(app0.accessibility("id:preview-stack-member-0")?.selected).toBe(true);
    expect(app0.accessibility("id:preview-stack-member-1")?.selected).toBe(false);
    const stackFramesMember0 = Object.fromEntries(stackIds.map((s) => [s, app0.layout(s)]));

    const app1 = await makeStackPreviewApp(1);
    await app1.waitFor("id:preview-stack-member-1");
    expect(app1.accessibility("id:preview-stack-member-0")?.selected).toBe(false);
    expect(app1.accessibility("id:preview-stack-member-1")?.selected).toBe(true);
    for (const s of stackIds) {
      expectConstantHairlineBorder(app1, s);
      expectZeroFrameShift(`PreviewView stack ${s} active=0 vs active=1`, stackFramesMember0[s], app1.layout(s));
    }

    // 2. Live PreviewDenoiseHud chips (split -> after -> before -> split) & Compare panes
    TaskApi.closeDirectory();
    DenoiseStudioApi.clearPreview();
    const liveApp = await openAppWithFixtures(WIDE);
    await liveApp.press("id:left-open-folder");
    await liveApp.waitFor("id:grid-list", { timeout: 10000 });
    await liveApp.press("id:rail-view-preview");
    await liveApp.waitFor("id:preview-view");
    await liveApp.press("id:stripe-denoise");
    await liveApp.waitFor("id:denoise-studio-panel", { timeout: 5000 });
    await liveApp.press("id:denoise-btn-apply");
    await liveApp.waitFor("id:preview-denoise-hud", { timeout: 10000 });

    const denoiseHudIds = [
      "id:preview-denoise-compare-split",
      "id:preview-denoise-compare-after",
      "id:preview-denoise-compare-before",
    ];
    const denoiseBefore = Object.fromEntries(denoiseHudIds.map((s) => [s, liveApp.layout(s)]));
    for (const s of denoiseHudIds) expectConstantHairlineBorder(liveApp, s);

    for (const target of [
      "id:preview-denoise-compare-after",
      "id:preview-denoise-compare-before",
      "id:preview-denoise-compare-split",
    ]) {
      await liveApp.press(target);
      await liveApp.wait(50);
      expect(liveApp.accessibility(target)?.selected).toBe(true);
      for (const s of denoiseHudIds) {
        expectZeroFrameShift(`PreviewDenoiseHud ${s} after ${target}`, denoiseBefore[s], liveApp.layout(s));
        expectConstantHairlineBorder(liveApp, s);
      }
    }

    await liveApp.press("id:preview-denoise-exit");
    await liveApp.wait(50);

    // 3. Compare panes (preview-compare-left <-> preview-compare-right active toggle)
    await liveApp.keyboard.press("c");
    await liveApp.waitFor("id:preview-compare-left", { timeout: 5000 });
    const compareIds = [
      "id:preview-compare-left",
      "id:preview-compare-right",
      "id:preview-compare-header-left",
      "id:preview-compare-header-right",
    ];
    const compareBefore = Object.fromEntries(compareIds.map((s) => [s, liveApp.layout(s)]));
    expectConstantHairlineBorder(liveApp, "id:preview-compare-left");
    expectConstantHairlineBorder(liveApp, "id:preview-compare-right");

    for (const target of ["id:preview-compare-header-left", "id:preview-compare-header-right"]) {
      await liveApp.press(target);
      await liveApp.wait(40);
      for (const s of compareIds) {
        expectZeroFrameShift(`PreviewView compare ${s} after ${target}`, compareBefore[s], liveApp.layout(s));
      }
      expectConstantHairlineBorder(liveApp, "id:preview-compare-left");
      expectConstantHairlineBorder(liveApp, "id:preview-compare-right");
    }
  } finally {
    DenoiseStudioApi.clearPreview();
    TaskApi.closeDirectory();
  }
});
