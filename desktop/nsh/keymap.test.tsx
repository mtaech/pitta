// 键位分发并入应用：上下文切换、SubjectReview 隔离、输入框不触发单键、命令面板检索执行。
import { expect, open, test } from "nsh/test";
import {
  UNHANDLED_ACTIONS,
  HANDLED_ACTIONS,
  STATE_COMMANDS,
  RUNTIME_COMMAND_ACTIONS,
  UI_ACTIONS,
  ACTION_CATALOG,
  keymapDispatcher,
  registerActionHandlers,
  type ActionName,
} from "./src/shell/keymap";
import { createHostApi, resetExtensionRegistry } from "./src/shell/plugins";
import {
  defaultImportGridState,
  defaultQuickIdentifyState,
  shellUi,
} from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

test("默认上下文 PhotoBrowser：按 r 不弹面板，Ctrl+K 打开命令面板", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("r");
  await app.wait(80);
  expect(app.shows("id:command-palette")).toBe(false);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.keyboard.press("escape");
  await app.wait(120);
  expect(app.shows("id:command-palette")).toBe(false);
});

test("命令面板打开后检索框聚焦：打字输入命令名不触发单键动作，面板保持打开", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "1");
  await app.type("id:command-palette-command", "2");
  // 输入的是检索词，面板仍开
  expect(app.shows("id:command-palette")).toBe(true);
  expect(app.value("id:command-palette-command")).toBe("12");
});

test("命令面板检索并执行动作：检索「撤销」后 Enter 执行并关闭面板", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "撤销");
  await app.waitFor("id:command-row-Undo");
  expect(app.texts()).toContain("Undo");
  await app.keyboard.press("enter");
  await app.wait(150);
  expect(app.shows("id:command-palette")).toBe(false);
});

test("命令面板执行界面动作：检索「任务中心」后 Enter 打开任务中心", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "任务中心");
  await app.waitFor("id:command-row-ToggleTaskCenter");
  await app.keyboard.press("enter");
  await app.waitFor("id:task-center");
  expect(app.shows("id:task-center")).toBe(true);
});

test("命令面板有检索词时按 Esc 仍关闭", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "撤销");
  await app.waitFor("id:command-row-Undo");
  await app.keyboard.press("escape");
  await app.wait(150);
  expect(app.shows("id:command-palette")).toBe(false);
});

test("命令面板空态：无匹配命令时显示空态", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.type("id:command-palette-command", "zzzzzz");
  await app.waitFor("id:command-palette-empty");
  expect(app.shows("id:command-palette-empty")).toBe(true);
});

test("命令面板列表显示中文名、英文名与快捷键", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
  await app.waitFor("id:command-row-Rate1");
  expect(app.shows("id:command-row-Rate1")).toBe(true);
  expect(app.texts()).toContain("评一星");
  expect(app.texts()).toContain("Rate 1");
  // 快捷键提示：Rate1 在 PhotoBrowser 下是 1
  expect(app.shows("id:command-shortcut-Rate1")).toBe(true);
  await app.type("id:command-palette-command", "撤销");
  await app.waitFor("id:command-row-Undo");
  expect(app.texts()).toContain("撤销");
  expect(app.texts()).toContain("Undo");
});

test("动作处理器清单：122 个全部已接动作，0 个未接动作且无重复", () => {
  expect(ACTION_CATALOG.length).toBe(122);
  expect(STATE_COMMANDS.length).toBe(87);
  expect(RUNTIME_COMMAND_ACTIONS.length).toBe(7);
  expect(UI_ACTIONS.length).toBe(28);
  expect(HANDLED_ACTIONS.length).toBe(122);
  expect(UNHANDLED_ACTIONS.length).toBe(0);
  expect(HANDLED_ACTIONS.length + UNHANDLED_ACTIONS.length).toBe(122);
  const commandNames = new Set<string>(STATE_COMMANDS.map((spec) => spec.action));
  expect(commandNames.size).toBe(STATE_COMMANDS.length);
  const all = new Set<string>([...HANDLED_ACTIONS, ...UNHANDLED_ACTIONS]);
  expect(all.size).toBe(122);
  for (const spec of STATE_COMMANDS) expect(HANDLED_ACTIONS).toContain(spec.action);
  expect(HANDLED_ACTIONS).toContain("OpenCommandPalette");
  expect(HANDLED_ACTIONS).toContain("ToggleTaskCenter");
  expect(HANDLED_ACTIONS).toContain("RecognizeSelected");
  expect(HANDLED_ACTIONS).toContain("RecognizeAllUnrecognized");
  expect(HANDLED_ACTIONS).toContain("ReRecognizeAll");
  expect(HANDLED_ACTIONS).toContain("RefreshRemovableDrives");
  expect(HANDLED_ACTIONS).toContain("FocusSearch");
  expect(HANDLED_ACTIONS).toContain("CopyImage");
  expect(HANDLED_ACTIONS).toContain("ImportSubmit");
  expect(HANDLED_ACTIONS).toContain("PasteQuickIdentify");
  expect(HANDLED_ACTIONS).toContain("ReviewOpenCatalogSearch");
  expect(HANDLED_ACTIONS).toContain("ToggleGridBirdCrop");
  expect(HANDLED_ACTIONS).toContain("OpenBirdLookup");
});

function captureDispatches(actions: readonly ActionName[]): Record<string, Record<string, unknown>> {
  const dispatched: Record<string, Record<string, unknown>> = {};
  let current: ActionName | "" = "";
  const reg = registerActionHandlers({
    dispatch: (command) => {
      if (current) dispatched[current] = command;
      return { ok: true };
    },
    openCommandPalette: () => {},
    toggleTaskCenter: () => {},
    toggleDock: () => {},
    activateRightPanel: () => {},
  });
  try {
    for (const action of actions) {
      current = action;
      keymapDispatcher.runAction(action);
    }
  } finally {
    reg.dispose();
  }
  return dispatched;
}

test("新接线动作派发精确 JSON：导航、评分、旗标、色标、撤销与复制粘贴", () => {
  const expected: Record<string, Record<string, unknown>> = {
    Home: { kind: "NavigateFirst" },
    End: { kind: "NavigateLast" },
    TogglePlay: { kind: "ToggleSlideshowPlay" },
    ToggleCompare: { kind: "ToggleCompare" },
    Rate0: { kind: "SetRating", rating: 0 },
    Rate1: { kind: "SetRating", rating: 1 },
    Rate2: { kind: "SetRating", rating: 2 },
    Rate3: { kind: "SetRating", rating: 3 },
    Rate4: { kind: "SetRating", rating: 4 },
    Rate5: { kind: "SetRating", rating: 5 },
    SetFlagPick: { kind: "SetFlag", flag: "pick" },
    SetFlagReject: { kind: "SetFlag", flag: "reject" },
    ClearFlag: { kind: "SetFlag", flag: null },
    SetColorRed: { kind: "SetColorLabel", label: "red" },
    SetColorYellow: { kind: "SetColorLabel", label: "yellow" },
    SetColorGreen: { kind: "SetColorLabel", label: "green" },
    SetColorBlue: { kind: "SetColorLabel", label: "blue" },
    SetColorPurple: { kind: "SetColorLabel", label: "purple" },
    Undo: { kind: "Undo" },
    CopyAdjustments: { kind: "CopyAdjustments" },
    PasteAdjustments: { kind: "PasteAdjustments" },
    AdjustExposureDown: { kind: "StepAdjustField", field: "exposure", delta: -0.3 },
    AdjustExposureUp: { kind: "StepAdjustField", field: "exposure", delta: 0.3 },
    AdjustExposureDownCoarse: { kind: "StepAdjustField", field: "exposure", delta: -0.9 },
    AdjustExposureUpCoarse: { kind: "StepAdjustField", field: "exposure", delta: 0.9 },
    OpenQuickIdentify: { kind: "OpenDialog", dialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "quick_identify" } },
    OpenSpeciesCorrect: { kind: "OpenDialog", dialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "species_correct" } },
  };
  const got = captureDispatches(Object.keys(expected) as ActionName[]);
  for (const [action, command] of Object.entries(expected)) {
    expect(got[action]).toEqual(command);
  }
});

test("新接线动作派发精确 JSON：叠加层、主题、裁切与校核台", () => {
  const expected: Record<string, Record<string, unknown>> = {
    ToggleBbox: { kind: "ToggleBbox" },
    ToggleFocus: { kind: "ToggleFocus" },
    ToggleClipping: { kind: "ToggleClipping" },
    CycleFocusPeaking: { kind: "CycleFocusPeaking" },
    ToggleShadowBoost: { kind: "ToggleShadowBoost" },
    ToggleThemeMode: { kind: "ToggleThemeMode" },
    ToggleCropOverlay: { kind: "EnterCropMode" },
    ConfirmCrop: { kind: "CommitCrop" },
    CancelCrop: { kind: "CancelCrop" },
    ResetCrop: { kind: "ResetCrop" },
    CycleCropGuide: { kind: "CycleCropGuide" },
    FlipCropGuideOrientation: { kind: "FlipCropGuideOrientation" },
    FlipCropOrientation: { kind: "FlipCropOrientation" },
    ToggleCropAspectLock: { kind: "ToggleCropAspectLock" },
    CycleCropOverlayVisibility: { kind: "CycleCropOverlayVisibility" },
    ToggleCropStraighten: { kind: "ToggleCropStraighten" },
    Rotate90Cw: { kind: "Rotate90Cw" },
    Rotate90Ccw: { kind: "Rotate90Ccw" },
    FlipHorizontal: { kind: "FlipHorizontal" },
    FlipVertical: { kind: "FlipVertical" },
    ReviewPrevSubject: { kind: "ReviewPrevSubject" },
    ReviewNextSubject: { kind: "ReviewNextSubject" },
    ReviewPickCandidate1: { kind: "ReviewPickCandidate", index: 0 },
    ReviewPickCandidate2: { kind: "ReviewPickCandidate", index: 1 },
    ReviewPickCandidate3: { kind: "ReviewPickCandidate", index: 2 },
    ReviewPickCandidate4: { kind: "ReviewPickCandidate", index: 3 },
    ReviewPickCandidate5: { kind: "ReviewPickCandidate", index: 4 },
    ReviewConfirmSubject: { kind: "ReviewConfirmSubject" },
    ReviewConfirmAllSubjects: { kind: "ReviewConfirmAllSubjects" },
    ReviewSkipSubject: { kind: "ReviewSkipSubject" },
    ReviewDeleteSubject: { kind: "ReviewDeleteSubject" },
    ReviewExit: { kind: "ReviewExit" },
    ReviewNextPhoto: { kind: "ReviewNextPhoto" },
    ReviewPrevPhoto: { kind: "ReviewPrevPhoto" },
  };
  const got = captureDispatches(Object.keys(expected) as ActionName[]);
  for (const [action, command] of Object.entries(expected)) {
    expect(got[action]).toEqual(command);
  }
});

test("SubjectReview context prevents keys 1-5 from dispatching photo SetRating", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "subject_review" },
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);
  await app.wait(120);
  await app.keyboard.press("1");
  await app.wait(120);
  expect(calls.some((c) => c.kind === "SetRating")).toBe(false);
  expect(calls.some((c) => c.kind === "ReviewPickCandidate" && c.index === 0)).toBe(true);
});

test("opening right review dock tab alone does NOT hijack PhotoBrowser keybindings", async () => {
  const calls: Record<string, unknown>[] = [];
  shellUi.subjectReviewFocus.set(false);
  shellUi.rightPanel.set("review");
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);
  await app.wait(120);
  await app.keyboard.press("1");
  await app.wait(120);
  expect(calls.some((c) => c.kind === "SetRating" && c.rating === 1)).toBe(true);
  expect(calls.some((c) => c.kind === "ReviewPickCandidate")).toBe(false);
  shellUi.rightPanel.set("info");
});

test("ImportGrid context routes navigation, SelectAll, DeselectAll, and Space to importGrid helpers", () => {
  const dispatched: Record<string, unknown>[] = [];
  shellUi.importGrid.set({
    ...defaultImportGridState(),
    previewOpen: true,
    columns: 2,
    items: [
      { path: "/i/1.jpg", name: "1.jpg" },
      { path: "/i/2.jpg", name: "2.jpg" },
      { path: "/i/3.jpg", name: "3.jpg" },
      { path: "/i/4.jpg", name: "4.jpg" },
    ],
  });
  const reg = registerActionHandlers({
    dispatch: (cmd) => {
      dispatched.push(cmd);
      return { ok: true };
    },
    openCommandPalette: () => {},
    toggleTaskCenter: () => {},
    toggleDock: () => {},
    activateRightPanel: () => {},
  });
  keymapDispatcher.reset();
  keymapDispatcher.push("ImportDialog");
  keymapDispatcher.push("ImportGrid");
  try {
    keymapDispatcher.dispatch("right");
    expect(shellUi.importGrid().focusIndex).toBe(1);
    keymapDispatcher.dispatch("down");
    expect(shellUi.importGrid().focusIndex).toBe(3);
    keymapDispatcher.dispatch("home");
    expect(shellUi.importGrid().focusIndex).toBe(0);
    keymapDispatcher.dispatch("end");
    expect(shellUi.importGrid().focusIndex).toBe(3);
    keymapDispatcher.dispatch("left");
    expect(shellUi.importGrid().focusIndex).toBe(2);
    keymapDispatcher.dispatch("up");
    expect(shellUi.importGrid().focusIndex).toBe(0);
    keymapDispatcher.dispatch("space");
    expect(shellUi.importGrid().selectedPaths).toEqual(["/i/1.jpg"]);
    keymapDispatcher.dispatch("ctrl+a");
    expect(shellUi.importGrid().selectedPaths.length).toBe(4);
    keymapDispatcher.dispatch("ctrl+d");
    expect(shellUi.importGrid().selectedPaths).toEqual([]);
    expect(dispatched).toEqual([]);
  } finally {
    keymapDispatcher.reset();
    reg.dispose();
    shellUi.importGrid.set(defaultImportGridState());
  }
});

test("CropOverlay context activates when cropMode is true", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "preview",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          cropMode: true,
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);
  await app.wait(120);
  await app.keyboard.press("1");
  await app.keyboard.press("o");
  await app.wait(120);
  expect(calls.some((c) => c.kind === "SetRating")).toBe(false);
  expect(calls.some((c) => c.kind === "CycleCropGuide")).toBe(true);
});

test("Wave 3 动作派发精确 JSON 与 shellUi 信号响应", () => {
  const wave3Expected: Record<string, Record<string, unknown>> = {
    RunImageTaggers: { kind: "RunImageTaggers" },
    ToggleRegionSelect: { kind: "ToggleRegionSelect" },
    CenterSubject: { kind: "CenterSubject" },
    FindSimilar: { kind: "FindSimilar" },
    ExtractEmbeddings: { kind: "ExtractEmbeddings" },
    ToggleSemanticBar: { kind: "ToggleSemanticBar" },
    StartCopy: { kind: "StartCopy" },
    CancelCopy: { kind: "CancelCopy" },
  };
  const got = captureDispatches(Object.keys(wave3Expected) as ActionName[]);
  for (const [action, command] of Object.entries(wave3Expected)) {
    expect(got[action]).toEqual(command);
  }

  // 验证 UI / Runtime 动作更新 shellUi 与剪贴板回调
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
  shellUi.importGrid.set({
    ...defaultImportGridState(),
    columns: 2,
    items: [
      { path: "/a/1.jpg", name: "1.jpg" },
      { path: "/a/2.jpg", name: "2.jpg" },
      { path: "/a/3.jpg", name: "3.jpg" },
      { path: "/a/4.jpg", name: "4.jpg" },
    ],
  });
  let copied = 0;
  let pasted = 0;
  let catalogOpened = 0;
  const reg = registerActionHandlers({
    dispatch: () => ({ ok: true }),
    openCommandPalette: () => {},
    toggleTaskCenter: () => {},
    toggleDock: () => {},
    activateRightPanel: () => {},
    copyImage: () => {
      copied += 1;
      return { ok: true };
    },
    pasteQuickIdentify: () => {
      pasted += 1;
      return { ok: true };
    },
    openReviewCatalogSearch: () => {
      catalogOpened += 1;
    },
  });
  try {
    keymapDispatcher.runAction("CopyImage");
    keymapDispatcher.runAction("PasteQuickIdentify");
    keymapDispatcher.runAction("QuickIdentifyPickFile");
    keymapDispatcher.runAction("QuickIdentifyToggleBbox");
    keymapDispatcher.runAction("QuickIdentifyZoomIn");
    keymapDispatcher.runAction("QuickIdentifyZoomOut");
    keymapDispatcher.runAction("QuickIdentifyZoomReset");
    keymapDispatcher.runAction("QuickIdentifyCenterSubject");
    keymapDispatcher.runAction("ImportTogglePreview");
    keymapDispatcher.runAction("ImportSelectNext");
    keymapDispatcher.runAction("ImportSelectDown");
    keymapDispatcher.runAction("ImportInvertSelection");
    keymapDispatcher.runAction("ImportSubmit");
    keymapDispatcher.runAction("ReviewOpenCatalogSearch");

    expect(copied).toBe(1);
    expect(pasted).toBe(1);
    expect(catalogOpened).toBe(1);
    expect(shellUi.quickIdentify().pickFileRequest).toBe(1);
    expect(shellUi.quickIdentify().showBbox).toBe(false);
    expect(shellUi.quickIdentify().zoom).toBe(1);
    expect(shellUi.quickIdentify().centerRequest).toBe(1);
    expect(shellUi.importGrid().previewOpen).toBe(true);
    expect(shellUi.importGrid().submitRequest).toBe(1);
    expect(shellUi.importGrid().focusIndex).toBe(3);
  } finally {
    reg.dispose();
    shellUi.quickIdentify.set(defaultQuickIdentifyState());
    shellUi.importGrid.set(defaultImportGridState());
  }
});

test("App wires ImportDialog, ImportGrid, QuickIdentifyModal and QuickIdentifyDialog context stack", async () => {
  const importCalls: Record<string, unknown>[] = [];
  const importApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 2,
          selectedCount: 0,
          visible: 2,
          revision: 1,
          currentDir: "/tmp/ctx-import",
          activeDialog: { kind: "import" },
        },
        "TaskApi.scanImportSource": {
          ok: true,
          dir: "/tmp/ctx-import",
          recursive: true,
          total: 2,
          items: [
            { path: "/tmp/ctx-import/a.jpg", name: "a.jpg", isVideo: false },
            { path: "/tmp/ctx-import/b.jpg", name: "b.jpg", isVideo: false },
          ],
        },
        "StateApi.items": {
          total: 2,
          offset: 0,
          limit: 60,
          items: [
            { index: 0, name: "a.jpg", path: "/tmp/ctx-import/a.jpg", isVideo: false, thumb: null },
            { index: 1, name: "b.jpg", path: "/tmp/ctx-import/b.jpg", isVideo: false, thumb: null },
          ],
        },
        "StateApi.dispatch": (raw: string) => {
          importCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);
  await importApp.waitFor("id:import-dialog", { timeout: 5000 });
  // 单键 p 在 ImportDialog 上下文中不应触发 PhotoBrowser 的 SetFlagPick（仅输入到自动聚焦的来源目录框）
  await importApp.keyboard.press("p");
  await importApp.wait(100);
  expect(importCalls.some((c) => c.kind === "SetFlag")).toBe(false);
  // 清空来源框以匹配 currentDir，然后展开预览网格进入 ImportGrid 上下文
  await importApp.clear("id:import-source");
  await importApp.press("id:import-grid-toggle");
  await importApp.waitFor("id:import-grid-item-0", { timeout: 5000 });
  await importApp.press("id:import-grid-item-0");
  await importApp.waitFor("text:已选 1 / 2 项");
  // Ctrl+I 反选（ImportGrid）
  await importApp.keyboard.press("mod+i");
  await importApp.waitFor("text:已选 1 / 2 项");
  expect(importApp.accessibility("id:import-grid-item-1")?.checked).toBe("true");
  expect(importApp.accessibility("id:import-grid-item-0")?.checked).toBe("false");
  // QuickIdentifyModal + QuickIdentifyDialog 上下文：= / - / 0 / v 控制缩放与框选，不触发 PhotoBrowser 的评分/识别
  const qiCalls: Record<string, unknown>[] = [];
  const qiApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 1,
          selectedCount: 1,
          visible: 1,
          revision: 1,
          activeDialog: { kind: "pluginModal", pluginId: "quick_identify", slotId: "quick_identify" },
        },
        "StateApi.dispatch": (raw: string) => {
          qiCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
      },
    },
  } as any);
  await qiApp.waitFor("id:quick-identify-controls", { timeout: 5000 });
  await qiApp.keyboard.press("1");
  await qiApp.keyboard.press("v");
  await qiApp.keyboard.press("=");
  await qiApp.wait(150);
  expect(qiCalls.some((c) => c.kind === "SetRating")).toBe(false);
  expect(qiCalls.some((c) => c.kind === "ToggleBbox")).toBe(false);
  expect(qiApp.texts()).toContain("检测框：关");
  expect(qiApp.texts()).toContain("125%");
});

test("grid view routes Z to bird-crop toggle while preview view dispatches CenterSubject, and OpenBirdLookup opens plugin dialog", () => {
  shellUi.gridBirdCrop.set(false);
  resetExtensionRegistry();
  let mode = "grid";
  const dispatched: Record<string, unknown>[] = [];
  const reg = registerActionHandlers(
    {
      dispatch: (cmd) => {
        dispatched.push(cmd);
        return { ok: true };
      },
      openCommandPalette: () => {},
      toggleTaskCenter: () => {},
      toggleDock: () => {},
      activateRightPanel: () => {},
    },
    { readViewMode: () => mode },
  );
  try {
    keymapDispatcher.runAction("CenterSubject");
    expect(shellUi.gridBirdCrop()).toBe(true);
    expect(dispatched.length).toBe(0);

    keymapDispatcher.runAction("ToggleGridBirdCrop");
    expect(shellUi.gridBirdCrop()).toBe(false);

    mode = "preview";
    keymapDispatcher.runAction("CenterSubject");
    expect(dispatched).toContainEqual({ kind: "CenterSubject" });

    // 未注册 bird_lookup 弹窗时，OpenBirdLookup 安全跳过不派发无效弹窗
    const beforeDisabled = dispatched.length;
    keymapDispatcher.runAction("OpenBirdLookup");
    expect(dispatched.length).toBe(beforeDisabled);

    // 注册 bird_lookup 弹窗后，OpenBirdLookup 通过统一 pluginModal 派发打开（支持外部覆盖）
    const extApi = createHostApi(
      { snapshot: () => ({}), dispatch: () => ({ ok: true }) },
      { source: "external" },
    );
    extApi.registerDialog({
      pluginId: "com.thirdparty.bird-dict",
      slotId: "bird_lookup",
      title: "外部鸟名词典",
      render: () => null as any,
    });
    keymapDispatcher.runAction("OpenBirdLookup");
    expect(dispatched).toContainEqual({
      kind: "OpenDialog",
      dialog: { kind: "pluginModal", pluginId: "com.thirdparty.bird-dict", slotId: "bird_lookup" },
    });
  } finally {
    reg.dispose();
    resetExtensionRegistry();
    shellUi.gridBirdCrop.set(false);
  }
});
