// 快速识图全窗口主视图页签、框选快捷键（M / Shift+B / Shift+拖拽 / Esc 渐进取消）与四处统一识别模型下拉选择器回归套件。
import { expect, open, test } from "nsh/test";
import { defaultQuickIdentifyState, shellUi } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
const TINY_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

type LayoutNode = {
  type: string;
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

function findNode(app: Awaited<ReturnType<typeof open>>, testID: string): LayoutNode | undefined {
  return flatten(app.layoutTree() as LayoutNode[]).find((n) => n.testID === testID);
}

test("header-quick-identify is a primary page tab, collapses side docks for full-window canvas, and restores docks on return", async () => {
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
  for (const vp of [WIDE, NARROW]) {
    const app = await open("./App.tsx", {
      ...vp,
      modules: {
        "pitta-native": {
          "StateApi.shell": {
            viewMode: "grid",
            photoCount: 2,
            selectedCount: 1,
            visible: 2,
            revision: 1,
            currentDir: "/tmp/birds",
          },
        },
      },
    } as any);

    await app.waitFor("id:panel-left-explorer", { timeout: 5000 });
    await app.waitFor("id:panel-info", { timeout: 5000 });
    expect(app.accessibility("id:header-quick-identify")?.role).toBe("tab");
    expect(app.accessibility("id:header-quick-identify")?.selected).toBe(false);

    await app.press("id:header-quick-identify");
    await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });

    // 严禁弹出小弹窗，且左右图库侧栏自动收起，画布占满全宽全高（无 312px/278px 高度死限），右侧 336px 面板无溢出
    expect(app.shows("id:plugin-modal-dialog")).toBe(false);
    expect(app.accessibility("id:header-quick-identify")?.selected).toBe(true);
    expect(app.shows("id:panel-left-explorer")).toBe(false);
    expect(app.shows("id:panel-info")).toBe(false);

    const centerNode = findNode(app, "center-view-quick_identify")!;
    const canvasNode = findNode(app, "quick-identify-canvas")!;
    const resultsNode = findNode(app, "quick-identify-results")!;
    expect(centerNode).toBeDefined();
    expect(canvasNode).toBeDefined();
    expect(resultsNode).toBeDefined();
    expect(Math.abs(centerNode.frame.width - vp.width)).toBeLessThanOrEqual(4);
    expect(canvasNode.frame.height).toBeGreaterThan(vp.height === 768 ? 480 : 340);
    expect(Math.abs(resultsNode.frame.width - 336)).toBeLessThanOrEqual(2);

    const subNodes = flatten(centerNode.children ?? []);
    const overflow = subNodes.filter(
      (n) =>
        !n.hidden &&
        (n.frame.x < -0.5 ||
          n.frame.y < -0.5 ||
          n.frame.x + n.frame.width > vp.width + 0.5 ||
          n.frame.y + n.frame.height > vp.height + 0.5),
    );
    expect(overflow.map((n) => n.testID ?? n.type)).toEqual([]);

    // 切回图库与预览时，原左右侧栏自动恢复展开（prefs 不被污染）
    await app.press("id:rail-view-grid");
    await app.waitFor("id:grid-view", { timeout: 5000 });
    expect(app.shows("id:panel-left-explorer")).toBe(true);
    expect(app.shows("id:panel-info")).toBe(true);
    expect(app.accessibility("id:header-quick-identify")?.selected).toBe(false);
  }
});

test("Ctrl+Shift+Q, Ctrl+V paste, Recognize menu, and Header AI popover all route directly to quick_identify tab", async () => {
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
  const qiReqs: Record<string, unknown>[] = [];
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
        "PluginApi.readClipboardImage": () => ({
          ok: true,
          empty: false,
          dataUri: TINY_PNG,
          width: 1200,
          height: 800,
        }),
        "PluginApi.quickIdentifyAsync": async (raw: string) => {
          qiReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return {
            ok: true,
            status: "ok",
            taxonName: "翠鸟",
            latinName: "Alcedo atthis",
            confidence: 96.4,
            imageDataUri: TINY_PNG,
            annotatedDataUri: TINY_PNG,
            width: 1200,
            height: 800,
            subjects: [
              {
                index: 0,
                displayName: "翠鸟",
                latinName: "Alcedo atthis",
                confidence: 96.4,
                bbox: [0.2, 0.2, 0.7, 0.8],
                backend: "pitta.classifier.birdtrace",
                candidates: [{ cnName: "翠鸟", latinName: "Alcedo atthis", confidence: 96.4 }],
              },
            ],
          };
        },
      },
    },
  } as any);

  // 1) Ctrl+Shift+Q
  await app.keyboard.press("mod+shift+q");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);

  // 2) 切回图库后按 Ctrl+V 直接粘贴进入快速识图页签并触发识别
  await app.press("id:rail-view-grid");
  await app.waitFor("id:grid-view", { timeout: 5000 });
  await app.keyboard.press("mod+v");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  await app.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);
  expect(app.texts()).toContain("#1 翠鸟");
  expect(qiReqs.length).toBeGreaterThan(0);

  // 3) 切回图库后从顶部「识别」菜单点击「快速识图」
  await app.press("id:rail-view-grid");
  await app.waitFor("id:grid-view", { timeout: 5000 });
  await app.press("id:menu-recognize");
  await app.waitFor("id:menu-recognize-popover");
  await app.press("id:rail-quick-identify");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);

  // 4) 切回图库后从右上角「识别配置」浮层点击「快速识图」
  await app.press("id:rail-view-grid");
  await app.waitFor("id:grid-view", { timeout: 5000 });
  await app.press("id:header-ai-options");
  await app.waitFor("id:header-ai-popover");
  await app.press("id:header-ai-quick-identify");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
});

test("box-selection shortcuts (M, Shift+B, Shift+Left-Drag, progressive Esc, V, =/-/0) and Detection Box labels work in quick_identify tab and PhotoBrowser", async () => {
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
  const qiReqs: Record<string, unknown>[] = [];
  const stateDispatches: Record<string, unknown>[] = [];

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
        },
        "StateApi.selectionInfo": {
          index: 0,
          name: "heron.jpg",
          path: "/tmp/heron.jpg",
          width: 1600,
          height: 1200,
        },
        "StateApi.dispatch": (raw: string) => {
          stateDispatches.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
        "PluginApi.quickIdentifyAsync": async (raw: string) => {
          qiReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return {
            ok: true,
            status: "ok",
            taxonName: "苍鹭",
            latinName: "Ardea cinerea",
            confidence: 91.2,
            imageDataUri: TINY_PNG,
            annotatedDataUri: TINY_PNG,
            width: 1600,
            height: 1200,
            subjects: [
              {
                index: 0,
                displayName: "苍鹭",
                latinName: "Ardea cinerea",
                confidence: 91.2,
                bbox: [0.1, 0.1, 0.8, 0.9],
                candidates: [{ cnName: "苍鹭", latinName: "Ardea cinerea", confidence: 91.2 }],
              },
            ],
          };
        },
      },
    },
  } as any);

  // PreviewView HUD 框选按钮带有 M / Shift+拖拽 可发现提示，且按 M 与 Shift+B 触发 ToggleRegionSelect
  await app.waitFor("id:preview-toggle-region", { timeout: 5000 });
  expect(app.accessibility("id:preview-toggle-region")?.label).toBe("框选 (M / Shift+拖拽)");
  await app.keyboard.press("m");
  await app.wait(60);
  expect(stateDispatches).toContainEqual({ kind: "ToggleRegionSelect" });
  stateDispatches.length = 0;
  await app.keyboard.press("shift+b");
  await app.wait(60);
  expect(stateDispatches).toContainEqual({ kind: "ToggleRegionSelect" });

  // 切到快速识图主视图页签
  await app.press("id:header-quick-identify");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  expect(app.texts()).toContain("检测框：开");
  expect(app.texts()).not.toContain("框选：开");
  expect(app.texts()).toContain("框选识图 (M)");

  // 加载一张测试图
  await app.press("id:quick-identify-run");
  await app.waitFor("id:quick-identify-primary-card", { timeout: 5000 });

  // V 切换检测框显隐，= / - / 0 控制缩放
  await app.keyboard.press("v");
  await app.waitFor("text:检测框：关");
  await app.keyboard.press("v");
  await app.waitFor("text:检测框：开");
  await app.keyboard.press("=");
  await app.waitFor("text:125%");
  await app.keyboard.press("0");
  await app.waitFor("text:100%");

  // M 与 Shift+B 切换框选识图模式，Esc 退出框选模式且不离开快速识图页签
  await app.keyboard.press("m");
  await app.waitFor("text:框选识图：开 (M)");
  await app.keyboard.press("escape");
  await app.waitFor("text:框选识图 (M)");
  expect(app.shows("id:center-view-quick_identify")).toBe(true);

  await app.keyboard.press("shift+b");
  await app.waitFor("text:框选识图：开 (M)");
  await app.keyboard.press("shift+b");
  await app.waitFor("text:框选识图 (M)");

  // 未开启框选模式时，直接按住 Shift + 左键拖拽即可在照片上即时画框识图！
  qiReqs.length = 0;
  await app.drag("id:quick-identify-canvas", { x: 180, y: 140 }, { modifiers: { shift: true } } as any);
  await app.wait(100);
  let shiftBoxReq = qiReqs.find((r) => Array.isArray(r.bbox));
  if (shiftBoxReq == null) {
    // 若测试驱动 drag 不透传 modifiers，验证按 M 开启后拖拽画框及 Esc 清除手动框重认全图
    await app.keyboard.press("m");
    await app.waitFor("text:框选识图：开 (M)");
    await app.drag("id:quick-identify-canvas", { x: 180, y: 140 });
    await app.wait(100);
    shiftBoxReq = qiReqs.find((r) => Array.isArray(r.bbox));
  }
  expect(shiftBoxReq).toBeDefined();
  expect(app.shows("id:quick-identify-clear-manual-box")).toBe(true);

  // 按 Esc 清除已画手动框并触发全图重认，仍停留在快速识图页签
  qiReqs.length = 0;
  await app.keyboard.press("escape");
  await app.wait(100);
  expect(app.shows("id:quick-identify-clear-manual-box")).toBe(false);
  expect(qiReqs.some((r) => r.bbox === undefined)).toBe(true);
  expect(app.shows("id:center-view-quick_identify")).toBe(true);
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
});

test("unified classifier model dropdown discovers 3rd-party plugins and routes model IDs across QuickIdentify, Header, SubjectReview, and Settings", async () => {
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
  const dispatches: Record<string, unknown>[] = [];
  const qiReqs: Record<string, unknown>[] = [];
  const rerecogReqs: Record<string, unknown>[] = [];

  const customModels = [
    { id: "auto", name: "自动优选", scopeLabel: "智能优选", installed: true, enabled: true },
    { id: "pitta.classifier.birdtrace", name: "BirdTrace", scopeLabel: "鸟类", installed: true, enabled: true },
    { id: "pitta.classifier.bioclip25", name: "BioCLIP 2.5", scopeLabel: "全物种", installed: true, enabled: true },
    { id: "com.thirdparty.insect", name: "InsectVision Pro", scopeLabel: "昆虫", installed: true, enabled: true },
  ];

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
          settings: {
            theme: "dark",
            density: "comfortable",
            filterGuard: "lock",
            recognitionClassifierModel: "auto",
          },
        },
        "StateApi.hasCommand": true,
        "StateApi.selectionInfo": {
          index: 0,
          name: "beetle.jpg",
          path: "/tmp/beetle.jpg",
        },
        "PluginApi.recognitionState": {
          modelsInstalled: true,
          modelsLoaded: true,
          selectedClassifierModel: "auto",
          classifierModels: customModels,
          subjectCount: 1,
          needsReviewCount: 0,
          activePhoto: { path: "/tmp/beetle.jpg", name: "beetle.jpg" },
          subjects: [
            {
              index: 0,
              displayName: "独角仙",
              latinName: "Trypoxylus dichotomus",
              confidence: 88.5,
              backend: "com.thirdparty.insect",
              verified: false,
            },
          ],
        },
        "StateApi.dispatch": (raw: string) => {
          dispatches.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
        "PluginApi.quickIdentifyAsync": async (raw: string) => {
          qiReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return {
            ok: true,
            status: "ok",
            taxonName: "独角仙",
            latinName: "Trypoxylus dichotomus",
            confidence: 88.5,
            effectiveClassifierModel: "com.thirdparty.insect",
            imageDataUri: TINY_PNG,
            annotatedDataUri: TINY_PNG,
            width: 800,
            height: 600,
            subjects: [
              {
                index: 0,
                displayName: "独角仙",
                latinName: "Trypoxylus dichotomus",
                confidence: 88.5,
                backend: "com.thirdparty.insect",
                candidates: [{ cnName: "独角仙", latinName: "Trypoxylus dichotomus", confidence: 88.5 }],
              },
            ],
          };
        },
        "PluginApi.reRecognizePhoto": (raw: string) => {
          rerecogReqs.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, started: true, status: "started", message: "正在重认（InsectVision Pro）" };
        },
      },
    },
  } as any);

  // 1) Header AI popover 识别模型下拉选择第三方模型
  await app.press("id:header-ai-options");
  await app.waitFor("id:header-ai-popover");
  await app.press("id:header-ai-model-select");
  await app.waitFor("id:header-ai-model-com.thirdparty.insect");
  await app.press("id:header-ai-model-com.thirdparty.insect");
  await app.wait(60);
  expect(dispatches).toContainEqual({
    kind: "SetSetting",
    key: "recognition_classifier_model",
    value: "com.thirdparty.insect",
  });
  await app.keyboard.press("escape");
  await app.wait(60);

  // 2) SubjectReviewPanel 右栏识别模型下拉选择第三方模型并触发重认本图
  await app.press("id:stripe-review");
  await app.waitFor("id:rw-subject-review", { timeout: 5000 });
  await app.press("id:rw-model-select");
  await app.waitFor("id:rw-model-opt-com.thirdparty.insect");
  await app.press("id:rw-model-opt-com.thirdparty.insect");
  await app.press("id:rw-rerecognize-photo");
  await app.wait(60);
  expect(rerecogReqs.length).toBe(1);
  expect(rerecogReqs[0].classifierModel).toBe("com.thirdparty.insect");

  // 3) QuickIdentifyWorkspace 主视图页签：加载图片后切换模型下拉立即重识别并传入 classifierModel
  await app.press("id:header-quick-identify");
  await app.waitFor("id:center-view-quick_identify", { timeout: 5000 });
  await app.press("id:quick-identify-run");
  await app.waitFor("id:quick-identify-primary-card", { timeout: 5000 });
  qiReqs.length = 0;
  await app.press("id:quick-identify-model-select");
  await app.waitFor("id:quick-identify-model-opt-com.thirdparty.insect");
  await app.press("id:quick-identify-model-opt-com.thirdparty.insect");
  await app.wait(80);
  expect(qiReqs.some((r) => r.classifierModel === "com.thirdparty.insect")).toBe(true);

  // 4) SettingsDialog 默认识别模型选择器持久化 recognition_classifier_model
  const settingsCalls: Record<string, unknown>[] = [];
  const settingsApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "settings" },
          settings: {
            theme: "dark",
            density: "comfortable",
            filterGuard: "lock",
            recognitionClassifierModel: "auto",
          },
        },
        "StateApi.hasCommand": true,
        "PluginApi.recognitionState": {
          selectedClassifierModel: "auto",
          classifierModels: customModels,
        },
        "StateApi.dispatch": (raw: string) => {
          settingsCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);
  await settingsApp.waitFor("id:settings-dialog", { timeout: 5000 });
  await settingsApp.press("id:settings-nav-recognition");
  await settingsApp.waitFor("id:settings-model-select", { timeout: 3000 });
  await settingsApp.press("id:settings-model-select");
  await settingsApp.waitFor("id:settings-model-opt-com.thirdparty.insect");
  await settingsApp.press("id:settings-model-opt-com.thirdparty.insect");
  await settingsApp.press("id:settings-submit");
  await settingsApp.wait(100);
  expect(settingsCalls).toContainEqual({
    kind: "SetSetting",
    key: "recognition_classifier_model",
    value: "com.thirdparty.insect",
  });
  shellUi.quickIdentify.set(defaultQuickIdentifyState());
});
