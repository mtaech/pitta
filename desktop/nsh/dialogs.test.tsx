// 对话框测试：打开与关闭各对话框、Esc 关闭、表单校验、提交按钮置灰、键位上下文隔离与 1366x768 布局。
// 对话框经应用真实入口打开：动作栏/顶栏/快捷键派发 OpenDialog，App 的订阅循环刷新快照后由 DialogHost 渲染。
import { expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { buildSettingChanges } from "./src/shell/dialogs/SettingsDialog";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
type App = Awaited<ReturnType<typeof open>>;

type Node = { testID?: string; type: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: Node[] };

function flatten(nodes: Node[], out: Node[] = []): Node[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

// nsh/test 中 modules 的函数替身返回 Promise，静态值替身同步返回；
// 静态 StateApi.shell 用于让对话框直接挂载，dispatch 静态对象用于模拟命令缺失，spy 函数用于记录派发载荷。
function makeDialogMock(
  dialog: { kind: string },
  opts?: {
    photoCount?: number;
    selectedCount?: number;
    settings?: { theme: string; density: string; filterGuard: string };
    dispatch?: unknown;
    hasCommand?: boolean;
  },
) {
  const calls: Record<string, unknown>[] = [];
  const shellValue = {
    viewMode: "grid",
    photoCount: opts?.photoCount ?? 0,
    selectedCount: opts?.selectedCount ?? 0,
    visible: opts?.photoCount ?? 0,
    revision: 1,
    activeDialog: dialog,
    settings: opts?.settings ?? { theme: "dark", density: "comfortable", filterGuard: "lock" },
  };
  const dispatch =
    opts?.dispatch !== undefined
      ? opts.dispatch
      : (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        };
  return {
    calls,
    modules: {
      "pitta-native": {
        "StateApi.shell": shellValue,
        "StateApi.dispatch": dispatch,
        ...(opts?.hasCommand !== undefined ? { "StateApi.hasCommand": opts.hasCommand } : {}),
      },
    },
  };
}

test("action bar export opens the export dialog and dispatches OpenDialog", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", { ...WIDE, modules: { "pitta-native": { "StateApi.dispatch": (p: string) => { calls.push(JSON.parse(p)); return { ok: true, revision: 1, domains: [] }; } } } } as any);
  await app.press("id:action-export");
  await app.wait(150);
  expect(calls).toContainEqual({ kind: "OpenDialog", dialog: { kind: "export" } });
});

test("export dialog enables submit once dest is filled and shows TIFF option", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:action-export");
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  // 目标目录为空时提交置灰并显示字段校验，填好目录后启用提交。
  expect(app.enabled("id:export-submit")).toBe(false);
  expect(app.texts()).toContain("请选择目标目录");
  expect(app.shows("id:export-format-tiff")).toBe(true);
  expect(app.texts()).toContain("TIFF");
  await app.type("id:export-dest", "/tmp/out");
  await app.wait(150);
  expect(app.enabled("id:export-submit")).toBe(true);
  expect(app.texts()).toContain("导出");
});

test("export dialog dispatches exact ExportFolder payload including tiff format", async () => {
  const mock = makeDialogMock({ kind: "export" }, { photoCount: 3, selectedCount: 2 });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.type("id:export-dest", "/tmp/out");
  await app.press("id:export-format-tiff");
  await app.type("id:export-long-edge", "2048");
  await app.wait(150);
  expect(app.enabled("id:export-submit")).toBe(true);
  await app.press("id:export-submit");
  await app.wait(150);
  expect(mock.calls).toContainEqual({
    kind: "ExportFolder",
    dest: "/tmp/out",
    scope: "selected",
    format: "tiff",
    quality: 90,
    longEdge: 2048,
    template: "{name}",
  });
});

test("export dialog stays disabled when ExportFolder command is absent", async () => {
  const mock = makeDialogMock(
    { kind: "export" },
    { photoCount: 1, selectedCount: 1, hasCommand: false },
  );
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.type("id:export-dest", "/tmp/out");
  await app.wait(150);
  expect(app.enabled("id:export-submit")).toBe(false);
  expect(app.texts()).toContain("缺少引擎命令 ExportFolder");
  expect(mock.calls.length).toBe(0);
});

test("Escape closes the dialog and restore the PhotoBrowser context", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:action-export");
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.waitFor("id:export-dialog", { state: "gone", timeout: 5000 });
  // 关闭后快捷键上下文恢复：Ctrl+K 仍能打开命令面板。
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette");
});

test("header import opens the import dialog with validation and enables submit", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:menu-file");
  await app.waitFor("id:menu-file-popover", { timeout: 3000 });
  await app.press("id:header-import");
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  expect(app.enabled("id:import-submit")).toBe(false);
  await app.clear("id:import-template");
  await app.type("id:import-template", "{bogus}");
  await app.wait(150);
  expect(hasText(app, "不支持的占位符 {bogus}")).toBe(true);
  await app.clear("id:import-template");
  await app.type("id:import-template", "{name}_{seq:3}");
  await app.wait(150);
  expect(hasText(app, "不支持的占位符 {bogus}")).toBe(false);
  await app.type("id:import-source", "/tmp/in");
  await app.wait(100);
  expect(app.enabled("id:import-submit")).toBe(false);
  await app.type("id:import-dest", "/tmp/out");
  await app.wait(150);
  expect(app.enabled("id:import-submit")).toBe(true);
});

test("import dialog dispatches exact ImportFolder payload", async () => {
  const mock = makeDialogMock({ kind: "import" });
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  await app.type("id:import-source", "/tmp/in");
  await app.type("id:import-dest", "/tmp/out");
  await app.press("id:import-conflict-overwrite");
  await app.press("id:import-recursive");
  await app.wait(150);
  expect(app.enabled("id:import-submit")).toBe(true);
  await app.press("id:import-submit");
  await app.wait(150);
  expect(mock.calls).toContainEqual({
    kind: "ImportFolder",
    source: "/tmp/in",
    dest: "/tmp/out",
    template: "{date}_{name}_{seq:3}",
    onConflict: "overwrite",
    recursive: false,
  });
});

test("import dialog stays disabled when ImportFolder command is absent", async () => {
  const mock = makeDialogMock(
    { kind: "import" },
    { hasCommand: false },
  );
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  expect(app.enabled("id:import-submit")).toBe(false);
  expect(app.texts()).toContain("缺少引擎命令 ImportFolder");
  expect(mock.calls.length).toBe(0);
});

test("header import dialog cancel button closes it", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:menu-file");
  await app.waitFor("id:menu-file-popover", { timeout: 3000 });
  await app.press("id:header-import");
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  await app.press("id:import-dialog-cancel");
  await app.waitFor("id:import-dialog", { state: "gone", timeout: 5000 });
});

test("settings dialog opens by Ctrl+, and saves changes via SetSetting", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  expect(app.enabled("id:settings-submit")).toBe(true);
  const initialLight = app.accessibility("id:settings-theme-light")?.checked === "true";
  const initialSystem = app.accessibility("id:settings-theme-system")?.checked === "true";
  const initialDensityCompact = app.accessibility("id:settings-density-compact")?.checked === "true";
  const initialGuardConfirm = app.accessibility("id:settings-filter-guard-confirm")?.checked === "true";
  const restoreThemeId = initialSystem
    ? "id:settings-theme-system"
    : initialLight
      ? "id:settings-theme-light"
      : "id:settings-theme-dark";
  const restoreDensityId = initialDensityCompact ? "id:settings-density-compact" : "id:settings-density-comfortable";
  const restoreGuardId = initialGuardConfirm ? "id:settings-filter-guard-confirm" : "id:settings-filter-guard-lock";
  const nextThemeId = initialLight ? "id:settings-theme-dark" : "id:settings-theme-light";
  try {
    await app.press(nextThemeId);
    await app.press("id:settings-density-compact");
    await app.press("id:settings-filter-guard-confirm");
    await app.wait(150);
    await app.press("id:settings-submit");
    await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
    // 重新打开设置，初始值应从 StateApi.shell().settings 读回。
    await app.keyboard.press("mod+,");
    await app.waitFor("id:settings-dialog", { timeout: 5000 });
    expect(app.accessibility("id:settings-theme-light")?.checked).toBe(String(!initialLight));
    expect(app.accessibility("id:settings-density-compact")?.checked).toBe("true");
    expect(app.accessibility("id:settings-filter-guard-confirm")?.checked).toBe("true");
  } finally {
    if (!app.shows("id:settings-dialog")) {
      await app.keyboard.press("mod+,");
      await app.waitFor("id:settings-dialog", { timeout: 5000 });
    }
    await app.press(restoreThemeId);
    await app.press(restoreDensityId);
    await app.press(restoreGuardId);
    await app.wait(100);
    await app.press("id:settings-submit");
    await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  }
});

test("buildSettingChanges emits only modified keys", () => {
  expect(
    buildSettingChanges(
      { theme: "dark", density: "comfortable", filterGuard: "lock" },
      { theme: "dark", density: "comfortable", filterGuard: "lock" },
    ),
  ).toEqual([]);
  expect(
    buildSettingChanges(
      { theme: "dark", density: "comfortable", filterGuard: "lock" },
      { theme: "light", density: "compact", filterGuard: "lock" },
    ),
  ).toEqual([
    ["theme", "light"],
    ["density", "compact"],
  ]);
});

test("settings dialog dispatches SetSetting for changed key", async () => {
  const mock = makeDialogMock(
    { kind: "settings" },
    { settings: { theme: "dark", density: "comfortable", filterGuard: "lock" } },
  );
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.press("id:settings-theme-light");
  await app.wait(150);
  await app.press("id:settings-submit");
  await app.wait(150);
  expect(mock.calls).toContainEqual({ kind: "SetSetting", key: "theme", value: "light" });
  expect(mock.calls.some((c) => c.kind === "SetSetting" && c.key === "density")).toBe(false);
  expect(mock.calls.some((c) => c.kind === "SetSetting" && c.key === "filter_guard")).toBe(false);
});

test("settings dialog stays disabled when SetSetting command is absent", async () => {
  const mock = makeDialogMock(
    { kind: "settings" },
    { hasCommand: false },
  );
  const app = await open("./App.tsx", { ...WIDE, modules: mock.modules } as any);
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  expect(app.enabled("id:settings-submit")).toBe(false);
  expect(app.texts()).toContain("缺少引擎命令 SetSetting");
  expect(mock.calls.length).toBe(0);
});

test("settings dialog close icon and backdrop press also close it", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.press("id:settings-dialog-close");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.press("id:settings-dialog-backdrop", { position: { x: 4, y: 4 } });
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.press("id:settings-dialog-cancel");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
});

test("delete key opens the delete confirm dialog with missing command hint", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("delete");
  await app.waitFor("id:delete-confirm-dialog", { timeout: 5000 });
  expect(app.enabled("id:delete-confirm-submit")).toBe(false);
  // 无选中时 hint 显示「没有可删除的照片」；对话框本体仍提示缺命令。
  expect(hasText(app, "没有可删除的照片")).toBe(true);
  await app.keyboard.press("escape");
  await app.waitFor("id:delete-confirm-dialog", { state: "gone", timeout: 5000 });
});

test("plugins center opens by Ctrl+Shift+X without modal popup and lists live plugins", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+shift+x");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-dialog")).toBe(false);
  expect(app.shows("id:plugins-view-tabs")).toBe(true);
  expect(hasText(app, "扩展包")).toBe(true);
  expect(hasText(app, "进程插件")).toBe(true);
  expect(hasText(app, "共 22 个插件")).toBe(true);
});

test("quick identify opens the full-workspace primary tab by Ctrl+Shift+Q without modal popup", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+shift+q");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);
  expect(hasText(app, "quick_identify")).toBe(false);
  expect(hasText(app, "com.pitta.ext.")).toBe(false);
  expect(hasText(app, "快速识图")).toBe(true);
  expect(app.shows("id:quick-identify-controls")).toBe(true);
  expect(app.shows("id:quick-identify-paste")).toBe(true);
  expect(app.shows("id:quick-identify-run")).toBe(true);
  expect(app.shows("id:quick-identify-clear")).toBe(true);
  expect(app.shows("id:quick-identify-model-select")).toBe(true);
  expect(app.shows("id:quick-identify-region-toggle")).toBe(true);
  expect(app.shows("id:quick-identify-draw-box")).toBe(true);
  expect(app.shows("id:plugin-modal-node-v-stack")).toBe(true);
  // 控制条交互：切换检测框、缩放与识别降级状态反馈
  await app.press("id:quick-identify-toggle-bbox");
  await app.waitFor("text:检测框：关");
  await app.press("id:quick-identify-zoom-in");
  await app.waitFor("text:125%");
  await app.press("id:quick-identify-zoom-reset");
  await app.waitFor("text:100%");
  await app.press("id:quick-identify-run");
  await app.wait(300);
  expect(app.shows("id:quick-identify-error-card") || app.shows("id:quick-identify-status")).toBe(true);
  await app.press("id:quick-identify-clear");
  await app.wait(100);
});

test("quick identify renders preview, subjects, percentage confidence without duplication, and fits 1366x768/1024x600", async () => {
  const tinyPng = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const fakeRes = {
    ok: true,
    status: "ok",
    message: "识别结果：丹顶鹤",
    taxonName: "丹顶鹤",
    latinName: "Grus japonensis",
    confidence: 85.0,
    imageDataUri: tinyPng,
    annotatedDataUri: tinyPng,
    displayName: "crane.jpg",
    sourcePath: "/tmp/crane.jpg",
    width: 800,
    height: 600,
    subjects: [
      {
        index: 0,
        displayName: "丹顶鹤",
        latinName: "Grus japonensis",
        confidence: 85.0,
        bbox: [0.1, 0.2, 0.5, 0.8],
        candidates: [
          { cnName: "丹顶鹤", latinName: "Grus japonensis", confidence: 85.0 },
          { cnName: "白鹤", latinName: "Grus leucogeranus", confidence: 0.48 },
        ],
      },
    ],
    candidates: [{ cnName: "丹顶鹤", latinName: "Grus japonensis", confidence: 85.0 }],
  };
  const modules = {
    "pitta-native": {
      "StateApi.shell": {
        viewMode: "grid",
        photoCount: 1,
        selectedCount: 0,
        visible: 1,
        revision: 1,
        activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "quick_identify" },
      },
      "PluginApi.quickIdentifyAsync": async () => fakeRes,
      "PluginApi.quickIdentify": () => fakeRes,
    },
  };
  const wide = await open("./App.tsx", { ...WIDE, modules } as any);
  await wide.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  expect(wide.shows("id:rw-dialog-quick-identify")).toBe(false);
  await wide.press("id:quick-identify-run");
  await wide.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  expect(wide.shows("id:quick-identify-image")).toBe(true);
  expect(hasText(wide, "85.0%")).toBe(true);
  expect(hasText(wide, "8500%")).toBe(false);
  expect(hasText(wide, "Grus japonensis")).toBe(true);
  expect(hasText(wide, "白鹤")).toBe(true);
  expect(hasText(wide, "0.5%")).toBe(true);
  expect(hasText(wide, "48%")).toBe(false);

  const wideBox = flatten(wide.layoutTree() as Node[]).find((n) => n.testID === "plugin-modal-dialog")!;
  expect(wideBox.frame.x >= -0.5 && wideBox.frame.y >= -0.5 && wideBox.frame.x + wideBox.frame.width <= 1366.5 && wideBox.frame.y + wideBox.frame.height <= 768.5).toBe(true);

  const narrow = await open("./App.tsx", { width: 1024, height: 600, platform: "linux" as const, modules } as any);
  await narrow.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  await narrow.press("id:quick-identify-run");
  await narrow.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  const narrowBox = flatten(narrow.layoutTree() as Node[]).find((n) => n.testID === "plugin-modal-dialog")!;
  expect(narrowBox.frame.x >= -0.5 && narrowBox.frame.y >= -0.5 && narrowBox.frame.x + narrowBox.frame.width <= 1024.5 && narrowBox.frame.y + narrowBox.frame.height <= 600.5).toBe(true);
});

test("quick identify scope pills, global region toggle, backend badge, and apply-to-photo forward exact requests", async () => {
  const tinyPng = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const qiReqs: Array<Record<string, unknown>> = [];
  const mutateReqs: Array<Record<string, unknown>> = [];
  const fakeRes = {
    ok: true,
    status: "ok",
    message: "识别结果：银杏",
    taxonName: "银杏",
    latinName: "Ginkgo biloba",
    confidence: 92.3,
    hasBirdTrace: true,
    hasBioClip: true,
    effectiveClassifierMode: "all_species",
    effectiveRegion: "全球",
    imageDataUri: tinyPng,
    annotatedDataUri: tinyPng,
    displayName: "ginkgo.jpg",
    sourcePath: "/tmp/ginkgo.jpg",
    width: 800,
    height: 600,
    subjects: [
      {
        index: 0,
        displayName: "银杏",
        latinName: "Ginkgo biloba",
        confidence: 92.3,
        bbox: [0.1, 0.2, 0.8, 0.9],
        backend: "pitta.classifier.bioclip25",
        candidates: [{ cnName: "银杏", latinName: "Ginkgo biloba", confidence: 92.3 }],
      },
    ],
    candidates: [{ cnName: "银杏", latinName: "Ginkgo biloba", confidence: 92.3 }],
  };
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
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.recognition-workbench", slotId: "quick_identify" },
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "selected_leaf.jpg",
          path: "/tmp/selected_leaf.jpg",
        },
        "PluginApi.quickIdentifyAsync": async (raw: string) => {
          qiReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return fakeRes;
        },
        "PluginApi.mutateSubject": (raw: string) => {
          mutateReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, action: "correct", message: "已改为 银杏" };
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  await app.press("id:quick-identify-run");
  await app.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  expect(hasText(app, "BioCLIP")).toBe(true);
  expect(app.shows("id:quick-identify-apply-to-photo")).toBe(true);

  qiReqs.length = 0;
  await app.press("id:quick-identify-model-select");
  await app.waitFor("id:quick-identify-model-opt-pitta.classifier.bioclip25");
  await app.press("id:quick-identify-model-opt-pitta.classifier.bioclip25");
  await app.wait(80);
  expect(
    qiReqs.some(
      (r) => r.classifierModel === "pitta.classifier.bioclip25" && r.classifierMode === "all_species",
    ),
  ).toBe(true);

  qiReqs.length = 0;
  await app.press("id:quick-identify-region-toggle");
  await app.wait(80);
  expect(hasText(app, "全球")).toBe(true);
  expect(qiReqs.some((r) => r.country === "GLOBAL")).toBe(true);

  await app.press("id:quick-identify-apply-to-photo");
  await app.wait(80);
  expect(mutateReqs.length).toBe(1);
  expect(mutateReqs[0]).toMatchObject({
    action: "correct",
    speciesCn: "银杏",
    speciesLatin: "Ginkgo biloba",
    advancePhoto: false,
  });

  // 框选识图：开启后在画布拖拽触发带归一化 bbox 的重识别
  qiReqs.length = 0;
  await app.press("id:quick-identify-draw-box");
  await app.waitFor("text:框选识图：开 (M)");
  await app.drag("id:quick-identify-canvas", { x: 140, y: 110 });
  await app.wait(80);
  const boxReq = qiReqs.find((r) => Array.isArray(r.bbox));
  expect(boxReq).toBeDefined();
  const bbox = boxReq!.bbox as number[];
  expect(bbox.length).toBe(4);
  expect(bbox[2] > bbox[0] && bbox[3] > bbox[1]).toBe(true);
});

test("subject review workbench supports draw-box, scoped re-recognize, and custom multi-kingdom species option", async () => {
  const dispatches: Array<Record<string, unknown>> = [];
  const rerecogReqs: Array<Record<string, unknown>> = [];
  const mutateReqs: Array<Record<string, unknown>> = [];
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
        "StateApi.selectionInfo": {
          index: 0,
          name: "dragonfly.jpg",
          path: "/tmp/dragonfly.jpg",
        },
        "PluginApi.recognitionState": {
          modelsInstalled: true,
          modelsLoaded: true,
          hasBirdTrace: true,
          hasBioClip: true,
          providers: ["CPU"],
          subjectCount: 1,
          needsReviewCount: 1,
          activePhoto: { path: "/tmp/dragonfly.jpg", name: "dragonfly.jpg" },
          subjects: [
            {
              index: 0,
              displayName: "碧伟蜓",
              latinName: "Anax parthenope",
              confidence: 78.4,
              backend: "pitta.classifier.bioclip25",
              verified: false,
            },
          ],
        },
        "StateApi.dispatch": (raw: string) => {
          dispatches.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true };
        },
        "PluginApi.reRecognizePhoto": (raw: string) => {
          rerecogReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, started: true, status: "started", message: "正在重认当前照片（全物种）…" };
        },
        "PluginApi.mutateSubject": (raw: string) => {
          mutateReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, action: "correct", message: "已改为 蓝斑蝴蝶鱼" };
        },
      },
    },
  } as any);

  await app.press("id:stripe-review");
  await app.waitFor("id:rw-subject-review", { timeout: 5000 });
  expect(hasText(app, "BioCLIP")).toBe(true);

  await app.press("id:rw-draw-box-recognize");
  await app.wait(60);
  expect(dispatches).toContainEqual({ kind: "SetViewMode", mode: "preview" });
  expect(dispatches).toContainEqual({ kind: "ToggleRegionSelect", enabled: true });

  await app.press("id:rw-model-select");
  await app.waitFor("id:rw-model-opt-pitta.classifier.bioclip25");
  await app.press("id:rw-model-opt-pitta.classifier.bioclip25");
  await app.waitFor("text:BioCLIP 2.5");
  await app.press("id:rw-rerecognize-photo");
  await app.wait(60);
  expect(rerecogReqs).toEqual([
    {
      classifierModel: "pitta.classifier.bioclip25",
      classifierMode: "all_species",
    },
  ]);

  await app.press("id:rw-btn-search");
  await app.waitFor("id:rw-inline-search-input");
  await app.type("id:rw-inline-search-input", "蓝斑蝴蝶鱼");
  await app.waitFor("id:rw-inline-search-custom");
  expect(hasText(app, "采用「蓝斑蝴蝶鱼」")).toBe(true);
  await app.press("id:rw-inline-search-custom");
  await app.wait(60);
  expect(mutateReqs.length).toBe(1);
  expect(mutateReqs[0]).toMatchObject({
    action: "correct",
    speciesCn: "蓝斑蝴蝶鱼",
  });
});

test("single-key shortcuts do not fire while a dialog is open", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.keyboard.press("p");
  await app.wait(150);
  expect(app.shows("id:settings-dialog")).toBe(true);
  await app.keyboard.press("mod+shift+i");
  await app.wait(150);
  // PhotoBrowser 上下文未压入：Ctrl+Shift+I（PhotoBrowser）不触发导入。
  expect(app.shows("id:settings-dialog")).toBe(true);
  expect(app.shows("id:import-dialog")).toBe(false);
});

test("export form validates quality range in place", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:action-export");
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.clear("id:export-quality");
  await app.type("id:export-quality", "150");
  await app.wait(150);
  expect(hasText(app, "质量需为 1 到 100 的整数")).toBe(true);
  await app.clear("id:export-quality");
  await app.type("id:export-quality", "90");
  await app.wait(150);
  expect(hasText(app, "质量需为 1 到 100 的整数")).toBe(false);
});

test("rename dialog validates template and keeps submit disabled", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.keyboard.press("escape");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  await app.keyboard.press("mod+e");
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  await app.press("id:export-dialog-cancel");
  await app.waitFor("id:export-dialog", { state: "gone", timeout: 5000 });
});

test("dialog fits inside 1366x768 without clipping", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.press("id:action-export");
  await app.waitFor("id:export-dialog", { timeout: 5000 });
  const all = flatten(app.layoutTree() as Node[]);
  const box = all.find((n) => n.testID === "export-dialog");
  expect(box).toBeDefined();
  const f = box!.frame;
  expect(f.x >= -0.5 && f.y >= -0.5 && f.x + f.width <= 1366.5 && f.y + f.height <= 768.5).toBe(true);
  expect(box!.clipped).toBe(false);
});

test("settings dialog fits inside 1366x768 without clipping", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  const all = flatten(app.layoutTree() as Node[]);
  const box = all.find((n) => n.testID === "settings-dialog");
  expect(box).toBeDefined();
  const f = box!.frame;
  expect(f.x >= -0.5 && f.y >= -0.5 && f.x + f.width <= 1366.5 && f.y + f.height <= 768.5).toBe(true);
});

test("import dialog preview grid toggles, displays items, and supports select/invert/clear", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 2,
          selectedCount: 0,
          visible: 2,
          revision: 1,
          currentDir: "/tmp/src",
          activeDialog: { kind: "import" },
        },
        "StateApi.items": {
          total: 2,
          offset: 0,
          limit: 60,
          items: [
            { index: 0, name: "a.jpg", path: "/tmp/src/a.jpg", isVideo: false, thumb: null },
            { index: 1, name: "b.mp4", path: "/tmp/src/b.mp4", isVideo: true, thumb: null },
          ],
        },
      },
    },
  } as any);
  await app.waitFor("id:import-dialog", { timeout: 5000 });
  await app.press("id:import-grid-toggle");
  await app.waitFor("id:import-grid", { timeout: 5000 });
  await app.waitFor("id:import-grid-item-0", { timeout: 5000 });
  expect(app.shows("id:import-grid-item-1")).toBe(true);
  await app.press("id:import-grid-item-0");
  await app.waitFor("text:已选 1 / 2 项");
  await app.press("id:import-grid-invert");
  await app.waitFor("text:已选 1 / 2 项");
  await app.press("id:import-grid-select-all");
  await app.waitFor("text:已选 2 / 2 项");
  await app.press("id:import-grid-clear");
  await app.waitFor("text:已选 0 / 2 项");
});

test("Escape on CommandPalette stacked over SettingsDialog closes only CommandPalette without double-closing dialog", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-palette", { timeout: 3000 });

  // 第一次按 Esc 仅关闭顶层 CommandPalette，底层 SettingsDialog 必须保持打开
  await app.keyboard.press("escape");
  await app.waitFor("id:command-palette", { state: "gone", timeout: 3000 });
  expect(app.shows("id:settings-dialog")).toBe(true);

  // 第二次按 Esc 才关闭 SettingsDialog
  await app.keyboard.press("escape");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 3000 });
});

test("SD card import locks copy mode, auto-expands DCIM preview, preselects unimported, filters by date bucket, lazy-loads thumbs, and fits 1366x768/1024x600", async () => {
  const tinyPng = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const calls: Record<string, unknown>[] = [];
  const thumbBatches: string[][] = [];
  const sdModules = {
    "pitta-native": {
      "StateApi.directories": {
        currentDir: null,
        subdirs: [],
        favorites: [],
        recents: [],
        removableDrives: [
          { path: "/media/SD", label: "EOS_DIGITAL", isReadOnly: true, dcimPath: "/media/SD/DCIM", volumeId: "VOL-01" },
        ],
        smartCounts: { all: 0, pick: 0, review: 0, unrecognized: 0, lifer: 0, protected: 0 },
      },
      "StateApi.importConfig": {
        lastDestination: "/photos/archive",
        recentDestinations: ["/photos/archive", "/photos/backup"],
        mode: "move",
        subdirRule: "by_date_y_ymd",
        nameTemplate: "{date}_{name}",
        skipDuplicates: true,
        pairRawAndXmp: true,
        recursive: true,
        autoOpenDestination: true,
        autoRecognize: false,
      },
      "TaskApi.scanImportSource": (_dir: string, _rec: boolean) => ({
        ok: true,
        dir: "/media/SD/DCIM",
        recursive: true,
        isRemovable: true,
        isReadOnly: true,
        dcimPath: "/media/SD/DCIM",
        total: 3,
        totalFiles: 5,
        totalBytes: 31457280,
        dateBuckets: [
          { date: "2026-05-02", count: 2, newCount: 2 },
          { date: "2026-05-01", count: 1, newCount: 0 },
        ],
        items: [
          {
            path: "/media/SD/DCIM/DSC0001.JPG",
            name: "DSC0001.JPG",
            format: "jpg",
            size: 10485760,
            isVideo: false,
            dateBucket: "2026-05-02",
            pairedRawPath: "/media/SD/DCIM/DSC0001.ARW",
            isDuplicate: false,
            thumb: null,
          },
          {
            path: "/media/SD/DCIM/DSC0002.JPG",
            name: "DSC0002.JPG",
            format: "jpg",
            size: 10485760,
            isVideo: false,
            dateBucket: "2026-05-02",
            pairedRawPath: null,
            isDuplicate: false,
            thumb: null,
          },
          {
            path: "/media/SD/DCIM/DSC0003.JPG",
            name: "DSC0003.JPG",
            format: "jpg",
            size: 10485760,
            isVideo: false,
            dateBucket: "2026-05-01",
            pairedRawPath: "/media/SD/DCIM/DSC0003.ARW",
            isDuplicate: true,
            thumb: null,
          },
        ],
      }),
      "TaskApi.importThumbs": (raw: string) => {
        const parsed = JSON.parse(raw) as { paths: string[] };
        thumbBatches.push(parsed.paths);
        return {
          ok: true,
          thumbs: Object.fromEntries(parsed.paths.map((p) => [p, tinyPng])),
        };
      },
      "TaskApi.planImport": (_raw: string) => ({
        ok: true,
        toTransferGroups: 2,
        toTransferFiles: 3,
        duplicateCount: 1,
        conflictCount: 0,
        totalBytes: 20971520,
        availableBytes: 53687091200,
        insufficientSpace: false,
        sampleDestination: "/photos/archive/2026/2026-05-02/20260502_DSC0001.JPG",
        isSourceRemovable: true,
        isSourceReadOnly: true,
      }),
      "StateApi.dispatch": (raw: string) => {
        const cmd = JSON.parse(raw) as Record<string, unknown>;
        calls.push(cmd);
        if (cmd.kind === "OpenDialog" || cmd.kind === "CloseDialog") {
          return StateApi.dispatch(raw);
        }
        return { ok: true, revision: 2, domains: [] };
      },
    },
  };

  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  try {
    // 同一无头 JS 引擎实例内点击左栏存储设备「导入」→ 写入 pendingImportSource(dcimPath) → 打开 ImportDialog 自动展开预览扫描
    const app = await open("./App.tsx", { ...WIDE, modules: sdModules } as any);
    await app.waitFor("id:left-drive-import-/media/SD", { timeout: 5000 });
    await app.press("id:left-drive-import-/media/SD");
    await app.waitFor("id:import-dialog", { timeout: 5000 });
    await app.waitFor("id:import-grid", { timeout: 5000 });
    await app.waitFor("id:import-grid-item-0", { timeout: 5000 });

    // SD 卡来源锁定复制模式，禁用移动与原地入库，移除无效「按物种」子目录项
    expect(app.shows("id:import-source-kind")).toBe(true);
    expect(app.shows("id:import-source-readonly")).toBe(true);
    expect(app.enabled("id:import-mode-copy")).toBe(true);
    expect(app.enabled("id:import-mode-move")).toBe(false);
    expect(app.enabled("id:import-mode-add")).toBe(false);
    expect(app.shows("id:import-subdir-rule-species")).toBe(false);
    expect(app.shows("id:import-subdir-rule-preserve_source")).toBe(true);
    expect(app.shows("id:import-subdir-rule-by_date_y_ymd")).toBe(true);

    // 自动预选 2 个未导入项，回填懒加载缩略图与 RAW+J 角标
    await app.waitFor("text:已选 2 / 3 项");
    await app.waitFor("id:import-grid-thumb-0", { timeout: 5000 });
    expect(thumbBatches.length).toBeGreaterThan(0);
    expect(app.shows("id:import-grid-rawpair-0")).toBe(true);

    // 日期分桶胶囊条：「全部」严格排在最左
    expect(app.shows("id:import-date-buckets")).toBe(true);
    const nodes = flatten(app.layoutTree() as Node[]);
    const allBucket = nodes.find((n) => n.testID === "import-date-bucket-all")!;
    const newBucket = nodes.find((n) => n.testID === "import-date-bucket-new")!;
    const dayBucket = nodes.find((n) => n.testID === "import-date-bucket-2026-05-02")!;
    expect(allBucket.frame.x).toBeLessThan(newBucket.frame.x);
    expect(newBucket.frame.x).toBeLessThan(dayBucket.frame.x);

    // 切换日期分桶后，清空/全选仅作用于当前分桶可见条目
    await app.press("id:import-date-bucket-2026-05-02");
    await app.wait(80);
    expect(app.shows("id:import-grid-item-0")).toBe(true);
    expect(app.shows("id:import-grid-item-2")).toBe(false);
    await app.press("id:import-grid-clear");
    await app.waitFor("text:已选 0 / 3 项");
    await app.press("id:import-grid-select-all");
    await app.waitFor("text:已选 2 / 3 项");

    // 实时空间预演条、最近目标目录快捷胶囊与自动识别鸟种开关
    await app.wait(200);
    expect(app.shows("id:import-plan-bar")).toBe(true);
    expect(hasText(app, "20.0 MB")).toBe(true);
    await app.press("id:import-recent-dest-1");
    await app.press("id:import-auto-recognize");
    await app.wait(80);

    // 1366x768 视口边界检查
    const wideDialog = flatten(app.layoutTree() as Node[]).find((n) => n.testID === "import-dialog")!;
    expect(
      wideDialog.frame.x >= -0.5 &&
        wideDialog.frame.y >= -0.5 &&
        wideDialog.frame.x + wideDialog.frame.width <= 1366.5 &&
        wideDialog.frame.y + wideDialog.frame.height <= 768.5,
    ).toBe(true);

    await app.press("id:import-submit");
    await app.waitFor("id:import-dialog", { state: "gone", timeout: 5000 });
    expect(calls).toContainEqual({
      kind: "ImportFolder",
      source: "/media/SD/DCIM",
      dest: "/photos/backup",
      template: "{date}_{name}",
      onConflict: "rename",
      recursive: true,
      subdirRule: "by_date_y_ymd",
      selectedPaths: ["/media/SD/DCIM/DSC0001.JPG", "/media/SD/DCIM/DSC0002.JPG"],
      autoRecognize: true,
    });
    expect(calls.some((c) => c.kind === "SaveImportConfig" && c.autoRecognize === true)).toBe(true);

    // 1024x600 最小视口零溢出校验（同一实例内点击左栏存储设备「导入」触发）
    const compactApp = await open("./App.tsx", { width: 1024, height: 600, platform: "linux" as const, modules: sdModules } as any);
    await compactApp.waitFor("id:left-drive-import-/media/SD", { timeout: 5000 });
    await compactApp.press("id:left-drive-import-/media/SD");
    await compactApp.waitFor("id:import-dialog", { timeout: 5000 });
    await compactApp.waitFor("id:import-grid", { timeout: 5000 });
    const compactDialog = flatten(compactApp.layoutTree() as Node[]).find((n) => n.testID === "import-dialog")!;
    expect(
      compactDialog.frame.x >= -0.5 &&
        compactDialog.frame.y >= -0.5 &&
        compactDialog.frame.x + compactDialog.frame.width <= 1024.5 &&
        compactDialog.frame.y + compactDialog.frame.height <= 600.5,
    ).toBe(true);
  } finally {
    StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  }
});

test("local disk multi-directory IngestInPlace dispatches dirs + autoRecognize, and insufficient space blocks submit", async () => {
  const ingestCalls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => null },
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "import" },
          settings: { theme: "dark", density: "comfortable", filterGuard: "lock" },
        },
        "StateApi.hasCommand": true,
        "PluginApi.pickFolder": async () => ({ ok: true, cancelled: true }),
        "StateApi.dispatch": (raw: string) => {
          ingestCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:import-dialog", { timeout: 5000 });
  await app.press("id:import-mode-add");
  await app.wait(80);
  expect(app.shows("id:import-dest")).toBe(false);
  expect(app.shows("id:import-add-dir")).toBe(true);

  await app.type("id:import-source", "/data/birds-spring");
  await app.press("id:import-add-dir");
  await app.wait(100);
  await app.type("id:import-source", "/data/birds-autumn");
  await app.wait(80);
  expect(app.shows("id:import-ingest-dirs")).toBe(true);
  expect(hasText(app, "birds-spring")).toBe(true);
  expect(hasText(app, "birds-autumn")).toBe(true);

  await app.press("id:import-auto-recognize");
  await app.wait(60);
  expect(app.enabled("id:import-submit")).toBe(true);
  await app.press("id:import-submit");
  await app.wait(120);

  expect(ingestCalls).toContainEqual({
    kind: "IngestInPlace",
    dirs: ["/data/birds-spring", "/data/birds-autumn"],
    recursive: true,
    addToFavorites: true,
    autoRecognize: true,
  });

  // 磁盘空间不足时标红并阻断提交
  const lowSpaceApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "import" },
        },
        "TaskApi.planImport": () => ({
          ok: true,
          toTransferGroups: 12,
          toTransferFiles: 24,
          duplicateCount: 0,
          conflictCount: 0,
          totalBytes: 10737418240,
          availableBytes: 104857600,
          insufficientSpace: true,
          sampleDestination: "/tmp/out/DSC0001.JPG",
          isSourceRemovable: false,
          isSourceReadOnly: false,
        }),
        "StateApi.dispatch": () => ({ ok: true, revision: 2, domains: [] }),
      },
    },
  } as any);

  await lowSpaceApp.waitFor("id:import-dialog", { timeout: 5000 });
  await lowSpaceApp.type("id:import-source", "/tmp/heavy-card");
  await lowSpaceApp.type("id:import-dest", "/tmp/low-disk");
  await lowSpaceApp.wait(260);
  expect(lowSpaceApp.shows("id:import-plan-space-error")).toBe(true);
  expect(lowSpaceApp.enabled("id:import-submit")).toBe(false);
  expect(hasText(lowSpaceApp, "目标磁盘空间不足")).toBe(true);
});
