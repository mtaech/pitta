// 轻量语义检索与统一多域物种工作台 v0.3.2 端到端集成测试：
// 1. 完整 App / GridView 内点击「语义」(filter-semantic) 实时展开/收起 filter-semantic-bar（GridView gridDisplayChanged 回归保护），
//    并在未安装 BioCLIP 情况下经 filter-semantic-model 打开 semantic-vlm-dialog 切换魔搭 ModelScope / HuggingFace / 自定义 Base URL。
// 2. SemanticVlmApi 原生 Rust 桥生命周期（status / configure 预设与自定义 URL 双向切换 / encodeQuery 编码与清空契约）。
// 3. PluginApi.catalogSearch 跨界全物种搜索（昆虫「蜻蜓」「天牛」、植物「荷花」「兰」、鱼类「蝴蝶鱼」「鲟」与鸟类「苍鹭」）。
// 4. 统一快速识图（自动/仅鸟类/全物种、当前地区/全球、框选识图）与校核栏（框选识图、重认本图）在 1366x768 与 1024x600 下零溢出验证。
import { afterAll, expect, open, test } from "nsh/test";
import { PluginApi, SemanticVlmApi, StateApi, TaskApi } from "pitta-native";
import {
  SEMANTIC_PRESET_URLS,
  setSemanticVlmBridgeForTest,
} from "./src/shell/plugins/builtins/semanticVlmPlugin";
import { shellUi, withDockOpen } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";

type App = Awaited<ReturnType<typeof open>>;
type LayoutNode = {
  testID?: string;
  type: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: LayoutNode[];
};

function flattenNodes(nodes: LayoutNode[], out: LayoutNode[] = []): LayoutNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flattenNodes(n.children, out);
  }
  return out;
}

function findNode(nodes: LayoutNode[], testID: string): LayoutNode | null {
  return flattenNodes(nodes).find((n) => !n.hidden && n.testID === testID) ?? null;
}

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

function expectInsideFrame(
  node: LayoutNode | null,
  container: { x: number; y: number; width: number; height: number },
  vw: number,
  vh: number,
) {
  expect(node).not.toBeNull();
  const f = node!.frame;
  expect(f.width).toBeGreaterThan(0);
  expect(f.height).toBeGreaterThan(0);
  expect(f.x).toBeGreaterThanOrEqual(container.x - 1.5);
  expect(f.x + f.width).toBeLessThanOrEqual(container.x + container.width + 1.5);
  expect(f.x + f.width).toBeLessThanOrEqual(vw + 1.5);
  expect(f.y + f.height).toBeLessThanOrEqual(vh + 1.5);
}

function expectZeroOverflow(
  app: App,
  rootTestId: string,
  vw: number,
  vh: number,
  controlIds: string[] = [],
) {
  const tree = app.layoutTree() as LayoutNode[];
  const root = findNode(tree, rootTestId);
  expect(root).not.toBeNull();
  expect(root!.clipped).toBe(false);
  const rf = root!.frame;
  expect(rf.width).toBeGreaterThan(0);
  expect(rf.height).toBeGreaterThan(0);
  expect(rf.x).toBeGreaterThanOrEqual(-1);
  expect(rf.y).toBeGreaterThanOrEqual(-1);
  expect(rf.x + rf.width).toBeLessThanOrEqual(vw + 1.5);
  expect(rf.y + rf.height).toBeLessThanOrEqual(vh + 1.5);

  // 排除 overflow:hidden / Scroll 容器内已被裁剪的子节点（如主体头像 bbox 局部放大 <Image>，其 clipped === true）
  const horizontalOverflows = flattenNodes(root!.children ?? []).filter(
    (n) =>
      !n.hidden &&
      !n.clipped &&
      n.frame.width > 0 &&
      (n.frame.x < rf.x - 1.5 || n.frame.x + n.frame.width > rf.x + rf.width + 1.5),
  );
  if (horizontalOverflows.length > 0) {
    console.log(
      `[semantic-workbench overflow ${rootTestId} @ ${vw}x${vh}]`,
      JSON.stringify(horizontalOverflows.map((n) => ({ id: n.testID ?? n.type, frame: n.frame, root: rf }))),
    );
  }
  expect(horizontalOverflows.map((n) => n.testID ?? n.type)).toEqual([]);

  for (const cid of controlIds) {
    expectInsideFrame(findNode(tree, cid), rf, vw, vh);
  }
}

function resetHostState() {
  setSemanticVlmBridgeForTest(null);
  SemanticVlmApi.configure(
    JSON.stringify({
      sourcePreset: "modelscope",
      baseUrl: SEMANTIC_PRESET_URLS.modelscope,
      visionFile: "onnx/vision_model_int8.onnx",
      textFile: "onnx/text_model_int8.onnx",
      tokenizerFile: "tokenizer.json",
      preferredProvider: "auto",
    }),
  );
  SemanticVlmApi.encodeQuery(JSON.stringify({ query: "" }));
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  const shell = StateApi.shell() as { semanticBarOpen?: boolean; regionSelectMode?: boolean } | null;
  if (shell?.semanticBarOpen === true) {
    StateApi.dispatch(JSON.stringify({ kind: "ToggleSemanticBar" }));
  }
  if (shell?.regionSelectMode === true) {
    StateApi.dispatch(JSON.stringify({ kind: "ToggleRegionSelect", enabled: false }));
  }
  StateApi.dispatch(JSON.stringify({ kind: "ClearAllFilters" }));
  StateApi.dispatch(JSON.stringify({ kind: "SetViewMode", mode: "grid" }));
  shellUi.layout.set(withDockOpen(shellUi.layout(), "right", true));
}

afterAll(() => {
  resetHostState();
  TaskApi.closeDirectory();
});

test("GridView filter-semantic immediately toggles filter-semantic-bar and opens semantic-vlm-dialog without BioCLIP", async () => {
  resetHostState();

  // 确认当前纯净测试环境下 BioCLIP 未安装（hasBioClip === false），验证语义栏与语义检索引擎弹窗完全零依赖 BioCLIP
  const bootStatus = SemanticVlmApi.status() as Record<string, unknown>;
  expect(bootStatus.ok).toBe(true);
  expect(bootStatus.hasBioClip).toBe(false);
  expect(bootStatus.sourcePreset).toBe("modelscope");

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
      },
    },
  } as any);

  await app.waitFor("id:grid-open-directory", { timeout: 5000 });
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });

  // 初始语义栏处于收起态
  expect(app.shows("id:filter-semantic")).toBe(true);
  expect(app.shows("id:filter-semantic-bar")).toBe(false);

  // 第一次点击「语义」：GridView 立即响应并展开 filter-semantic-bar（回归保护）
  await app.press("id:filter-semantic");
  await app.waitFor("id:filter-semantic-bar", { timeout: 2500 });
  expect(app.shows("id:filter-semantic-bar")).toBe(true);
  expect(app.shows("id:filter-semantic-chip-in_flight")).toBe(true);
  expect(app.shows("id:filter-semantic-model")).toBe(true);
  expect(app.shows("id:filter-semantic-query")).toBe(true);
  expect(hasText(app, "下载语义模型")).toBe(true);

  // 第二次点击「语义」：GridView 立即收起 filter-semantic-bar
  await app.press("id:filter-semantic");
  await app.waitFor("id:filter-semantic-bar", { state: "gone", timeout: 2500 });
  expect(app.shows("id:filter-semantic-bar")).toBe(false);

  // 第三次点击「语义」重新展开，并点击 filter-semantic-model 打开语义检索引擎管理窗
  await app.press("id:filter-semantic");
  await app.waitFor("id:filter-semantic-model", { timeout: 2500 });
  await app.press("id:filter-semantic-model");
  await app.waitFor("id:semantic-vlm-dialog", { timeout: 3000 });

  expect(hasText(app, "语义检索引擎")).toBe(true);
  expect(hasText(app, "SigLIP 2 多语轻量")).toBe(true);
  expect(app.shows("id:semantic-source-modelscope")).toBe(true);
  expect(app.shows("id:semantic-source-huggingface")).toBe(true);
  expect(app.shows("id:semantic-source-hf_mirror")).toBe(true);
  expect(app.shows("id:semantic-source-custom")).toBe(true);
  expect(app.shows("id:semantic-base-url")).toBe(true);
  expect(app.accessibility("id:semantic-source-modelscope")?.checked).toBe("true");

  // 切换至 HuggingFace 预设 -> Base URL 与原生 SemanticVlmApi 配置同步更新
  await app.press("id:semantic-source-huggingface");
  await app.wait(80);
  expect(app.accessibility("id:semantic-source-huggingface")?.checked).toBe("true");
  const hfStatus = SemanticVlmApi.status() as Record<string, unknown>;
  expect(hfStatus.sourcePreset).toBe("huggingface");
  expect(hfStatus.baseUrl).toBe(SEMANTIC_PRESET_URLS.huggingface);

  // 手动编辑自定义 Base URL -> 自动切至「自定义」预设并持久化至原生桥
  await app.clear("id:semantic-base-url");
  await app.type("id:semantic-base-url", "https://intranet.example.com/onnx/siglip2");
  await app.wait(80);
  expect(app.accessibility("id:semantic-source-custom")?.checked).toBe("true");
  const customStatus = SemanticVlmApi.status() as Record<string, unknown>;
  expect(customStatus.sourcePreset).toBe("custom");
  expect(customStatus.baseUrl).toBe("https://intranet.example.com/onnx/siglip2");
});

test("SemanticVlmApi native Rust bridge: status, configure preset/custom roundtrip, and encodeQuery lifecycle", () => {
  resetHostState();

  const initial = SemanticVlmApi.status() as Record<string, unknown>;
  expect(initial.ok).toBe(true);
  expect(initial.embedSpace).toBe("siglip2-base-p16-224");
  expect(initial.dim).toBe(768);
  expect(initial.sourcePreset).toBe("modelscope");
  expect(initial.baseUrl).toBe(SEMANTIC_PRESET_URLS.modelscope);
  expect(initial.visionFile).toBe("onnx/vision_model_int8.onnx");
  expect(initial.textFile).toBe("onnx/text_model_int8.onnx");
  expect(initial.tokenizerFile).toBe("tokenizer.json");
  expect(initial.preferredProvider).toBe("auto");
  expect(initial.autoIndexOnImport).toBe(true);

  // 1. 切换至 HuggingFace 预设并关闭「导入后自动索引」
  const hf = SemanticVlmApi.configure(
    JSON.stringify({ sourcePreset: "huggingface", autoIndexOnImport: false }),
  ) as Record<string, unknown>;
  expect(hf.ok).toBe(true);
  expect(hf.sourcePreset).toBe("huggingface");
  expect(hf.baseUrl).toBe(SEMANTIC_PRESET_URLS.huggingface);
  expect(hf.autoIndexOnImport).toBe(false);

  // 1b. 验证 import.completed 钩子注册与关闭开关后的跳过行为
  const hooks = (PluginApi as unknown as {
    registeredEventHooks?: () => { ok: boolean; hooks: Array<{ pluginId: string; event: string }> };
    dispatchEventHook?: (event: string, payload: unknown) => Record<string, unknown>;
  }).registeredEventHooks?.();
  if (hooks != null) {
    expect(hooks.ok).toBe(true);
    expect(
      hooks.hooks.some(
        (h) => h.pluginId === "com.pitta.ext.semantic-vlm" && h.event === "import.completed",
      ),
    ).toBe(true);
  }
  const hookOff = (PluginApi as unknown as {
    dispatchEventHook?: (event: string, payload: unknown) => {
      ok: boolean;
      results: Array<{ pluginId?: string; skippedReason?: string }>;
    };
  }).dispatchEventHook?.("import.completed", {
    source: "import_folder",
    destinationDir: "/tmp/no-such-dir",
    importedPaths: [],
    importedCount: 0,
  });
  if (hookOff != null) {
    expect(hookOff.ok).toBe(true);
    expect(hookOff.results.some((r) => r.skippedReason === "auto_index_disabled")).toBe(true);
  }

  // 2. 切换至自定义私有镜像地址 + 首选 siglip2 + 重新开启自动索引
  const custom = SemanticVlmApi.configure(
    JSON.stringify({
      sourcePreset: "custom",
      baseUrl: "https://models.internal.local/siglip2-int8/",
      preferredProvider: "siglip2",
      autoIndexOnImport: true,
    }),
  ) as Record<string, unknown>;
  expect(custom.ok).toBe(true);
  expect(custom.sourcePreset).toBe("custom");
  expect(custom.baseUrl).toBe("https://models.internal.local/siglip2-int8");
  expect(custom.preferredProvider).toBe("siglip2");
  expect(custom.autoIndexOnImport).toBe(true);

  // 3. 切回魔搭 ModelScope 默认源
  const ms = SemanticVlmApi.configure(
    JSON.stringify({ sourcePreset: "modelscope", preferredProvider: "auto" }),
  ) as Record<string, unknown>;
  expect(ms.ok).toBe(true);
  expect(ms.sourcePreset).toBe("modelscope");
  expect(ms.baseUrl).toBe(SEMANTIC_PRESET_URLS.modelscope);
  expect(ms.preferredProvider).toBe("auto");

  // 4. encodeQuery 查询与清空生命周期
  const cleared = SemanticVlmApi.encodeQuery(JSON.stringify({ query: "   " })) as Record<string, unknown>;
  expect(cleared.ok).toBe(true);
  expect(cleared.cleared).toBe(true);
  expect(cleared.query).toBe("");

  const queryRes = SemanticVlmApi.encodeQuery(JSON.stringify({ query: "海边逆光飞版水鸟" })) as Record<string, unknown>;
  if (ms.ready === true) {
    expect(queryRes.ok).toBe(true);
    expect(queryRes.dim).toBe(768);
  } else {
    expect(queryRes.ok).toBe(false);
    expect(queryRes.ready).toBe(false);
    expect(queryRes.query).toBe("海边逆光飞版水鸟");
    expect(typeof queryRes.error).toBe("string");
  }

  const afterStatus = SemanticVlmApi.status() as Record<string, unknown>;
  expect(afterStatus.ok).toBe(true);
  expect(afterStatus.sourcePreset).toBe("modelscope");
});

test("Multi-kingdom PluginApi.catalogSearch returns insects, plants, fish, and birds from zh_names + bird_catalog", () => {
  const queries: Array<{ q: string; kingdom: string }> = [
    { q: "蜻蜓", kingdom: "insect" },
    { q: "天牛", kingdom: "insect" },
    { q: "荷花", kingdom: "plant" },
    { q: "兰", kingdom: "plant" },
    { q: "蝴蝶鱼", kingdom: "fish" },
    { q: "鲟", kingdom: "fish" },
    { q: "苍鹭", kingdom: "bird" },
  ];

  for (const { q, kingdom } of queries) {
    const res = PluginApi.catalogSearch(q, 12) as {
      items?: Array<{ cnName: string; latinName: string; family?: string }>;
    };
    const items = Array.isArray(res?.items) ? res.items : [];
    expect(items.length).toBeGreaterThan(0);
    const matched = items.find((it) => it.cnName.includes(q));
    expect(matched != null).toBe(true);
    expect((matched?.latinName ?? "").trim().length).toBeGreaterThan(0);
    if (kingdom === "bird" && q === "苍鹭") {
      expect(items.some((it) => it.latinName === "Ardea cinerea")).toBe(true);
    }
  }
});

test("Unified QuickIdentify, SemanticVlmDialog, FilterBar, and SubjectReviewPanel have zero layout overflow at 1366x768 and 1024x600", async () => {
  for (const vp of [WIDE, NARROW]) {
    resetHostState();
    const app = await open("./App.tsx", {
      ...vp,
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

    await app.waitFor("id:grid-open-directory", { timeout: 5000 });
    await app.press("id:grid-open-directory");
    await app.waitFor("id:grid-list", { timeout: 10000 });

    // 1. 语义检索栏在当前视口下展开零溢出
    await app.press("id:filter-semantic");
    await app.waitFor("id:filter-semantic-bar", { timeout: 2500 });
    expectZeroOverflow(app, "filter-semantic-bar", vp.width, vp.height, [
      "filter-semantic-model",
      "filter-semantic-query",
      "filter-semantic-search-btn",
    ]);

    // 2. 语义检索引擎管理弹窗在当前视口下零溢出
    await app.press("id:filter-semantic-model");
    await app.waitFor("id:semantic-vlm-dialog", { timeout: 3000 });
    expectZeroOverflow(app, "semantic-vlm-dialog", vp.width, vp.height, [
      "semantic-status-card",
      "semantic-source-modelscope",
      "semantic-source-huggingface",
      "semantic-base-url",
    ]);
    await app.keyboard.press("escape");
    await app.waitFor("id:semantic-vlm-dialog", { state: "gone", timeout: 3000 });

    // 3. 统一快速识图主视图页签（识别模型下拉、当前地区/全球、框选识图）交互与零溢出
    await app.press("id:header-quick-identify");
    await app.waitFor("id:center-view-quick_identify", { timeout: 3000 });
    expect(app.shows("id:plugin-modal-dialog")).toBe(false);
    expect(app.shows("id:quick-identify-model-select")).toBe(true);
    expect(app.shows("id:quick-identify-region-toggle")).toBe(true);
    expect(app.shows("id:quick-identify-draw-box")).toBe(true);

    await app.press("id:quick-identify-model-select");
    await app.waitFor("id:quick-identify-model-opt-pitta.classifier.birdtrace", { timeout: 3000 });
    await app.press("id:quick-identify-model-opt-pitta.classifier.birdtrace");
    await app.press("id:quick-identify-model-select");
    await app.waitFor("id:quick-identify-model-opt-pitta.classifier.bioclip25", { timeout: 3000 });
    await app.press("id:quick-identify-model-opt-pitta.classifier.bioclip25");
    await app.press("id:quick-identify-model-select");
    await app.waitFor("id:quick-identify-model-opt-auto", { timeout: 3000 });
    await app.press("id:quick-identify-model-opt-auto");
    await app.press("id:quick-identify-region-toggle");
    await app.wait(60);
    expect(hasText(app, "全球")).toBe(true);
    await app.press("id:quick-identify-draw-box");
    await app.wait(60);
    expect(hasText(app, "框选识图：开 (M)")).toBe(true);
    expectZeroOverflow(app, "center-view-quick_identify", vp.width, vp.height, [
      "quick-identify-controls",
      "quick-identify-model-select",
      "quick-identify-region-toggle",
      "quick-identify-draw-box",
      "quick-identify-preview",
      "quick-identify-results",
    ]);

    await app.press("id:rail-view-grid");
    await app.waitFor("id:grid-view", { timeout: 3000 });

    // 4. 右侧主体校核栏（框选识图 rw-draw-box-recognize + 识别模型 rw-model-select + 重认本图 rw-rerecognize-photo）零溢出
    await app.press("id:stripe-review");
    await app.waitFor("id:rw-subject-review", { timeout: 3000 });
    expect(app.shows("id:rw-draw-box-recognize")).toBe(true);
    expect(app.shows("id:rw-model-select")).toBe(true);
    expect(app.shows("id:rw-rerecognize-photo")).toBe(true);
    expectZeroOverflow(app, "rw-subject-review", vp.width, vp.height, [
      "rw-draw-box-recognize",
      "rw-model-select",
      "rw-rerecognize-photo",
    ]);

    await app.press("id:rw-model-select");
    await app.waitFor("id:rw-model-opt-pitta.classifier.bioclip25", { timeout: 3000 });
    await app.press("id:rw-model-opt-pitta.classifier.bioclip25");
    await app.wait(50);
    expect(hasText(app, "BioCLIP 2.5")).toBe(true);
    await app.press("id:rw-rerecognize-photo");
    await app.wait(80);
    await app.press("id:rw-draw-box-recognize");
    await app.wait(80);
    expect(hasText(app, "框选模式")).toBe(true);
    expect(hasText(app, "已进入预览框选识图")).toBe(true);
  }
});
