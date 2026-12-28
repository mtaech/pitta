// DeepPRIME 观鸟降噪工作台 v0.3.3 端到端集成测试：
// 1. 右侧检查器 5 页签栏（信息 | 调整 | 降噪 | 保存 | 校核）在 1366x768 与 1024x600 下零裁剪显示 id:stripe-denoise，
//    调整页 id:adjust-denoise-jump（打开降噪页）一键直达，点击 id:stripe-denoise 完整挂载
//    denoise-studio-panel（loupe-card / compare-bar / engine-bar / presets / sliders / actions）且零水平溢出。
// 2. DenoiseStudioApi 原生 Rust 桥在高 ISO 噪点合成鸟片上的全链路验证：
//    renderLoupe（eye_focus / plumage / background）输出有效 splitDataUri；
//    applyPreview 显著降低背景噪点方差并保持鸟体羽丝边缘锐度，设置 hasDenoisedPreview === true；
//    setCompare 在 split / after / before 间即时切换；copyRecipe / pasteRecipe 跨照片同步参数；
//    saveCopy 导出不覆盖原图的 *_denoised.jpg 副本。
// 3. PreviewView 主图实时降噪对比悬浮条（preview-denoise-hud）与 denoise-open-models -> denoise-model-dialog
//    （hf_mirror / huggingface / custom URL 预设与自定义镜像源）端到端联动。
import { afterAll, expect, open, test } from "nsh/test";
import { DenoiseStudioApi, StateApi, TaskApi } from "pitta-native";
import {
  DENOISE_MODEL_PRESET_URLS,
  setDenoiseStudioBridgeForTest,
} from "./src/shell/plugins/builtins/denoiseStudioPlugin";
import { RIGHT_PANELS, shellUi, withDockOpen } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
const FIXTURE_TAG = "v033_e2e";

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

function expectZeroHorizontalOverflow(
  app: App,
  rootTestId: string,
  vw: number,
  vh: number,
  requiredChildIds: string[] = [],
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

  const bad = flattenNodes(root!.children ?? []).filter(
    (n) =>
      !n.hidden &&
      !n.clipped &&
      n.frame.width > 0 &&
      (n.frame.x < rf.x - 1.5 || n.frame.x + n.frame.width > rf.x + rf.width + 1.5),
  );
  if (bad.length > 0) {
    console.log(
      `[denoise-studio overflow ${rootTestId} @ ${vw}x${vh}]`,
      JSON.stringify(bad.map((n) => ({ id: n.testID ?? n.type, frame: n.frame, root: rf }))),
    );
  }
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);

  for (const cid of requiredChildIds) {
    const child = findNode(tree, cid);
    expect(child).not.toBeNull();
    expect(child!.frame.width).toBeGreaterThan(0);
    expect(child!.frame.height).toBeGreaterThan(0);
    expect(child!.frame.x).toBeGreaterThanOrEqual(rf.x - 1.5);
    expect(child!.frame.x + child!.frame.width).toBeLessThanOrEqual(rf.x + rf.width + 1.5);
  }
}

let seededFixtureDir = "";

function resetDenoiseEnvironment(cleanupDir = false) {
  setDenoiseStudioBridgeForTest(null);
  DenoiseStudioApi.configureModel(
    JSON.stringify({
      sourcePreset: "hf_mirror",
      baseUrl: DENOISE_MODEL_PRESET_URLS.hf_mirror,
    }),
  );
  DenoiseStudioApi.clearPreview();
  if (cleanupDir) {
    DenoiseStudioApi.seedSyntheticBirdFixture(
      JSON.stringify({
        tag: FIXTURE_TAG,
        ...(seededFixtureDir ? { dir: seededFixtureDir } : {}),
        cleanup: true,
      }),
    );
  }
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  StateApi.dispatch(JSON.stringify({ kind: "SetViewMode", mode: "grid" }));
  shellUi.rightPanel.set("info");
  shellUi.layout.set(withDockOpen(shellUi.layout(), "right", true));
}

afterAll(() => {
  resetDenoiseEnvironment(true);
  TaskApi.closeDirectory();
});

test("Right-panel 5-tab bar (信息 | 调整 | 降噪 | 保存 | 校核) shows stripe-denoise with 0 clipping at 1366x768 & 1024x600 and mounts DenoiseStudioPanel", async () => {
  expect(RIGHT_PANELS.map((p) => `${p.id}:${p.label}`)).toEqual([
    "info:信息",
    "adjust:调整",
    "denoise:降噪",
    "save:保存",
    "review:校核",
  ]);

  const seeded = DenoiseStudioApi.seedSyntheticBirdFixture(
    JSON.stringify({ tag: FIXTURE_TAG }),
  ) as Record<string, unknown>;
  expect(seeded.ok).toBe(true);
  seededFixtureDir = String(seeded.dir ?? "");

  for (const vp of [WIDE, NARROW]) {
    resetDenoiseEnvironment(false);
    DenoiseStudioApi.seedSyntheticBirdFixture(JSON.stringify({ tag: FIXTURE_TAG }));

    const app = await open("./App.tsx", {
      ...vp,
      modules: {
        "nsh/desktop": { "FileDialog.openFolder": async () => seededFixtureDir },
        "pitta-native": {
          "PluginApi.pickFolder": async () => ({
            ok: true,
            cancelled: false,
            path: seededFixtureDir,
            name: "denoise-birds",
          }),
        },
      },
    } as any);
    // 图库模式下不显示「调整/降噪/保存」，打开样本目录并切到预览模式后完整显示 5 个页签
    await app.waitFor("id:stripe-info", { timeout: 5000 });
    expect(app.shows("id:stripe-denoise")).toBe(false);
    await app.waitFor("id:grid-open-directory", { timeout: 5000 });
    await app.press("id:grid-open-directory");
    await app.waitFor("id:grid-list", { timeout: 10000 });
    await app.press("id:rail-view-preview");
    await app.waitFor("id:stripe-denoise", { timeout: 5000 });

    const stripeIds = [
      "stripe-info",
      "stripe-adjust",
      "stripe-denoise",
      "stripe-save",
      "stripe-review",
    ];
    for (const id of stripeIds) {
      expect(app.shows("id:" + id)).toBe(true);
    }
    for (const label of ["信息", "调整", "降噪", "保存", "校核"]) {
      expect(hasText(app, label)).toBe(true);
    }

    // 校验 5 个顶部页签在 1366x768 与 1024x600 下严格单行从左到右排列、宽度充足且 0 裁剪
    const tree0 = app.layoutTree() as LayoutNode[];
    let prevRight = -1;
    for (const id of stripeIds) {
      const node = findNode(tree0, id);
      expect(node).not.toBeNull();
      expect(node!.clipped).toBe(false);
      expect(node!.frame.width).toBeGreaterThanOrEqual(36);
      expect(node!.frame.height).toBeGreaterThanOrEqual(18);
      expect(node!.frame.x).toBeGreaterThanOrEqual(prevRight - 0.5);
      expect(node!.frame.x + node!.frame.width).toBeLessThanOrEqual(vp.width + 0.5);
      prevRight = node!.frame.x + node!.frame.width;

      // 页签内每个可见子节点均零裁剪且严格位于页签边框内
      for (const child of flattenNodes(node!.children ?? [])) {
        if (child.hidden) continue;
        expect(child.clipped).toBe(false);
        expect(child.frame.x).toBeGreaterThanOrEqual(node!.frame.x - 1);
        expect(child.frame.x + child.frame.width).toBeLessThanOrEqual(
          node!.frame.x + node!.frame.width + 1,
        );
      }
    }

    // 验证「调整」页直达卡片（打开降噪页）存在且可一键跳转，随后切回通过 id:stripe-denoise 直接点击进入
    await app.press("id:stripe-adjust");
    await app.waitFor("id:adjust-denoise-jump", { timeout: 3000 });
    expect(app.shows("id:adjust-open-denoise-tab")).toBe(true);
    expect(hasText(app, "打开降噪页")).toBe(true);

    await app.press("id:stripe-denoise");
    await app.waitFor("id:denoise-studio-panel", { timeout: 3000 });
    await app.wait(60);

    const requiredSections = [
      "denoise-open-models",
      "denoise-loupe-card",
      "denoise-compare-bar",
      "denoise-engine-bar",
      "denoise-presets",
      "denoise-sliders",
      "denoise-actions",
    ];
    for (const sec of requiredSections) {
      expect(app.shows("id:" + sec)).toBe(true);
    }

    expectZeroHorizontalOverflow(
      app,
      "denoise-studio-panel",
      vp.width,
      vp.height,
      requiredSections,
    );
  }
});

test("Native DenoiseStudioApi E2E on synthetic high-ISO noisy bird photo: Loupe, applyPreview noise variance & feather retention, compare modes, copy/paste across photos, and saveCopy", () => {
  resetDenoiseEnvironment(false);
  const seeded = DenoiseStudioApi.seedSyntheticBirdFixture(
    JSON.stringify({ tag: FIXTURE_TAG }),
  ) as {
    ok: boolean;
    dir: string;
    primaryPath: string;
    secondaryPath: string;
  };
  expect(seeded.ok).toBe(true);
  seededFixtureDir = seeded.dir;

  const st0 = DenoiseStudioApi.status() as Record<string, unknown>;
  expect(st0.ok).toBe(true);
  expect(st0.hasPhoto).toBe(true);
  expect(st0.fileName).toBe("robin_iso6400.jpg");
  expect(st0.iso).toBe(6400);
  expect(st0.subjectCount).toBe(1);
  expect(st0.hasFocusPoint).toBe(true);
  expect(st0.hasDenoisedPreview).toBe(false);

  // 1. renderLoupe: eye_focus / plumage / background 全部返回有效 splitDataUri
  const centers: Record<string, { x: number; y: number }> = {};
  for (const target of ["eye_focus", "plumage", "background"] as const) {
    const loupe = DenoiseStudioApi.renderLoupe(
      JSON.stringify({ target, zoom: target === "background" ? 2 : 1 }),
    ) as Record<string, unknown>;
    expect(loupe.ok).toBe(true);
    expect(loupe.target).toBe(target);
    expect(loupe.width).toBe(240);
    expect(loupe.height).toBe(152);
    const splitUri = String(loupe.splitDataUri ?? "");
    const beforeUri = String(loupe.beforeDataUri ?? "");
    const afterUri = String(loupe.afterDataUri ?? "");
    expect(splitUri.startsWith("data:image/jpeg;base64,")).toBe(true);
    expect(beforeUri.startsWith("data:image/jpeg;base64,")).toBe(true);
    expect(afterUri.startsWith("data:image/jpeg;base64,")).toBe(true);
    expect(splitUri.length).toBeGreaterThan(800);
    expect(splitUri).not.toBe(beforeUri);
    centers[target] = {
      x: Number(loupe.centerX),
      y: Number(loupe.centerY),
    };
  }
  // 鸟眼焦点 (0.50, 0.34) 与胸羽中心、散景背景采样位置互不相同
  expect(Math.abs(centers.eye_focus.y - centers.plumage.y)).toBeGreaterThan(0.05);

  // 2. applyPreview（林鸟暗光预设）：显著降低背景噪点方差，保留鸟体羽丝边缘，并将 hasDenoisedPreview 置为 true
  DenoiseStudioApi.setRecipe(
    JSON.stringify({
      engine: "optical",
      preset: "forest_high_iso",
      compareMode: "split",
      splitRatio: 0.5,
    }),
  );
  const applied = DenoiseStudioApi.applyPreview() as Record<string, unknown>;
  expect(applied.ok).toBe(true);
  expect(applied.hasDenoisedPreview).toBe(true);
  expect(applied.hasActivePreview).toBe(true);

  const beforeSigma = Number(applied.beforeBgSigma);
  const afterSigma = Number(applied.afterBgSigma);
  const beforeVariance = beforeSigma * beforeSigma;
  const afterVariance = afterSigma * afterSigma;
  const noiseReductionPct = Number(applied.noiseReductionPct);
  const edgeRetentionPct = Number(applied.edgeRetentionPct);

  expect(beforeSigma).toBeGreaterThan(4);
  expect(afterVariance).toBeLessThan(beforeVariance * 0.45);
  expect(noiseReductionPct).toBeGreaterThan(35);
  expect(edgeRetentionPct).toBeGreaterThan(80);

  const shellAfterApply = StateApi.shell() as { hasDenoisedPreview?: boolean };
  expect(shellAfterApply.hasDenoisedPreview).toBe(true);

  // 3. setCompare：在 split / after / before 三种对比模式间零重算切换
  const cmpSplit = DenoiseStudioApi.setCompare(
    JSON.stringify({ compareMode: "split", splitRatio: 0.3 }),
  ) as Record<string, unknown>;
  expect(cmpSplit.ok).toBe(true);
  expect(cmpSplit.compareMode).toBe("split");
  expect(Math.abs(Number(cmpSplit.splitRatio) - 0.3)).toBeLessThan(0.005);

  const cmpAfter = DenoiseStudioApi.setCompare(
    JSON.stringify({ compareMode: "after" }),
  ) as Record<string, unknown>;
  expect(cmpAfter.ok).toBe(true);
  expect(cmpAfter.compareMode).toBe("after");

  const cmpBefore = DenoiseStudioApi.setCompare(
    JSON.stringify({ compareMode: "before" }),
  ) as Record<string, unknown>;
  expect(cmpBefore.ok).toBe(true);
  expect(cmpBefore.compareMode).toBe("before");

  // 4. copyRecipe / pasteRecipe：跨照片批量同步降噪配方
  DenoiseStudioApi.setRecipe(
    JSON.stringify({
      luminance: 79,
      featherDetail: 83,
      chroma: 85,
      subjectMask: 88,
      backgroundSmooth: 58,
      microSharpen: 31,
      compareMode: "split",
      splitRatio: 0.45,
    }),
  );
  const copyRes = DenoiseStudioApi.copyRecipe() as Record<string, unknown>;
  expect(copyRes.ok).toBe(true);
  expect(copyRes.hasClipboard).toBe(true);

  StateApi.dispatch(JSON.stringify({ kind: "SelectAll" }));
  const pasteRes = DenoiseStudioApi.pasteRecipe() as Record<string, unknown>;
  expect(pasteRes.ok).toBe(true);
  expect(pasteRes.pastedCount).toBe(2);

  // 切换选中第 2 张照片 heron_iso1600.jpg，核验粘贴后的参数完全一致
  StateApi.dispatch(JSON.stringify({ kind: "SelectSingle", index: 1 }));
  const stPhoto2 = DenoiseStudioApi.status() as {
    ok: boolean;
    fileName: string;
    recipe: Record<string, unknown>;
  };
  expect(stPhoto2.ok).toBe(true);
  expect(stPhoto2.fileName).toBe("heron_iso1600.jpg");
  expect(stPhoto2.recipe.luminance).toBe(79);
  expect(stPhoto2.recipe.featherDetail).toBe(83);
  expect(stPhoto2.recipe.chroma).toBe(85);
  expect(stPhoto2.recipe.subjectMask).toBe(88);
  expect(stPhoto2.recipe.backgroundSmooth).toBe(58);
  expect(stPhoto2.recipe.microSharpen).toBe(31);

  // 5. 切回第 1 张照片执行 saveCopy：写出非覆盖 *_denoised.jpg 并落盘校验字节数
  StateApi.dispatch(JSON.stringify({ kind: "SelectSingle", index: 0 }));
  const saved1 = DenoiseStudioApi.saveCopy() as {
    ok: boolean;
    path: string;
    fileName: string;
    width: number;
    height: number;
  };
  expect(saved1.ok).toBe(true);
  expect(saved1.fileName).toBe("robin_iso6400_denoised.jpg");
  expect(saved1.width).toBe(360);
  expect(saved1.height).toBe(240);

  const check1 = DenoiseStudioApi.seedSyntheticBirdFixture(
    JSON.stringify({ checkPath: saved1.path }),
  ) as { ok: boolean; exists: boolean; bytes: number };
  expect(check1.ok).toBe(true);
  expect(check1.exists).toBe(true);
  expect(check1.bytes).toBeGreaterThan(2000);

  const saved2 = DenoiseStudioApi.saveCopy() as {
    ok: boolean;
    path: string;
    fileName: string;
  };
  expect(saved2.ok).toBe(true);
  expect(saved2.fileName).toBe("robin_iso6400_denoised_1.jpg");

  // 清理预览恢复原始状态
  const cleared = DenoiseStudioApi.clearPreview() as Record<string, unknown>;
  expect(cleared.hasDenoisedPreview).toBe(false);
  expect((StateApi.shell() as { hasDenoisedPreview?: boolean }).hasDenoisedPreview).toBe(false);
});

async function waitForTasksIdle(timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    TaskApi.drainCommits();
    const snap = TaskApi.tasks() as { active?: Array<{ running?: boolean }> } | null;
    const busy = Array.isArray(snap?.active) && snap!.active.some((t) => t.running);
    if (!busy) return;
    await new Promise((r) => setTimeout(r, 25));
  }
}

test("PreviewView live preview-denoise-hud & denoise-open-models -> denoise-model-dialog hf_mirror / huggingface / custom URLs", async () => {
  await waitForTasksIdle();
  resetDenoiseEnvironment(false);
  const seeded = DenoiseStudioApi.seedSyntheticBirdFixture(
    JSON.stringify({ tag: FIXTURE_TAG }),
  ) as { ok: boolean; dir: string };
  expect(seeded.ok).toBe(true);
  seededFixtureDir = seeded.dir;
  TaskApi.closeDirectory();

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => seeded.dir },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({
          ok: true,
          cancelled: false,
          path: seeded.dir,
          name: "denoise-birds",
        }),
      },
    },
  } as any);

  await app.waitFor("id:grid-open-directory", { timeout: 5000 });
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  await app.press("id:rail-view-preview");
  await app.waitFor("id:stripe-denoise", { timeout: 5000 });
  await app.press("id:stripe-denoise");
  await app.waitFor("id:denoise-studio-panel", { timeout: 3000 });
  await app.wait(80);

  // 在降噪工作台中点击「林鸟暗光」+「应用到主图」-> 主画布右上角自动浮现 preview-denoise-hud
  await app.press("id:denoise-preset-forest_high_iso");
  await app.press("id:denoise-btn-apply");
  await app.waitFor("id:preview-denoise-hud", { timeout: 3000 });
  expect(app.shows("id:preview-denoise-compare-split")).toBe(true);
  expect(app.shows("id:preview-denoise-compare-after")).toBe(true);
  expect(app.shows("id:preview-denoise-compare-before")).toBe(true);
  expect(hasText(app, "主图生效")).toBe(true);
  expect(hasText(app, "重新 AI 降噪")).toBe(true);

  await app.press("id:preview-denoise-compare-after");
  await app.wait(60);
  expect(app.accessibility("id:preview-denoise-compare-after")?.selected).toBe(true);
  expect(app.shows("id:denoise-split-slider")).toBe(false);

  await app.press("id:preview-denoise-compare-split");
  await app.wait(60);
  expect(app.accessibility("id:preview-denoise-compare-split")?.selected).toBe(true);
  expect(app.shows("id:denoise-split-slider")).toBe(true);

  // 点击 denoise-open-models 打开 id:denoise-model-dialog，验证 hf_mirror / huggingface / custom URL 联动与零溢出
  await app.press("id:denoise-open-models");
  await app.waitFor("id:denoise-model-dialog", { timeout: 3000 });
  expectZeroHorizontalOverflow(app, "denoise-model-dialog", WIDE.width, WIDE.height, [
    "denoise-model-source-hf_mirror",
    "denoise-model-source-huggingface",
    "denoise-model-source-custom",
    "denoise-model-base-url",
  ]);

  expect(hasText(app, "DeepPRIME 均衡 (SCUNet PSNR · 77 MB)")).toBe(true);
  expect(hasText(app, "DeepPRIME XD 羽丝 (SCUNet GAN · 77 MB)")).toBe(true);

  // 默认 hf_mirror
  expect(app.accessibility("id:denoise-model-source-hf_mirror")?.checked).toBe("true");
  const mirrorSt = DenoiseStudioApi.status() as { sourcePreset?: string; baseUrl?: string };
  expect(mirrorSt.sourcePreset).toBe("hf_mirror");
  expect(mirrorSt.baseUrl).toBe(DENOISE_MODEL_PRESET_URLS.hf_mirror);

  // 切换至 huggingface
  await app.press("id:denoise-model-source-huggingface");
  await app.wait(80);
  expect(app.accessibility("id:denoise-model-source-huggingface")?.checked).toBe("true");
  const hfSt = DenoiseStudioApi.status() as { sourcePreset?: string; baseUrl?: string };
  expect(hfSt.sourcePreset).toBe("huggingface");
  expect(hfSt.baseUrl).toBe(DENOISE_MODEL_PRESET_URLS.huggingface);

  // 输入自定义私有源 URL -> 自动切至 custom 并同步原生配置
  await app.clear("id:denoise-model-base-url");
  await app.type("id:denoise-model-base-url", "https://models.birding.local/scunet-onnx");
  await app.wait(80);
  expect(app.accessibility("id:denoise-model-source-custom")?.checked).toBe("true");
  const customSt = DenoiseStudioApi.status() as { sourcePreset?: string; baseUrl?: string };
  expect(customSt.sourcePreset).toBe("custom");
  expect(customSt.baseUrl).toBe("https://models.birding.local/scunet-onnx");

  // 切回 hf_mirror 默认源并关闭弹窗
  await app.press("id:denoise-model-source-hf_mirror");
  await app.wait(60);
  expect((DenoiseStudioApi.status() as { sourcePreset?: string }).sourcePreset).toBe("hf_mirror");
  await app.press("id:denoise-model-dialog-close");
  await app.waitFor("id:denoise-model-dialog", { state: "gone", timeout: 3000 });
});

test("PreviewDenoiseSplitOverlay draggable split curtain, Filmstrip persistent PreviewViewport & StackMode::None _denoised derivative stacking", async () => {
  await waitForTasksIdle();
  resetDenoiseEnvironment(false);
  StateApi.dispatch(JSON.stringify({ kind: "SetSetting", key: "stack_mode", value: "none" }));

  const seeded = DenoiseStudioApi.seedSyntheticBirdFixture(
    JSON.stringify({ tag: FIXTURE_TAG + "_split_stack" }),
  ) as { ok: boolean; dir: string };
  expect(seeded.ok).toBe(true);
  seededFixtureDir = seeded.dir;
  TaskApi.closeDirectory();

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "nsh/desktop": { "FileDialog.openFolder": async () => seeded.dir },
      "pitta-native": {
        "PluginApi.pickFolder": async () => ({
          ok: true,
          cancelled: false,
          path: seeded.dir,
          name: "denoise-split-birds",
        }),
      },
    },
  } as any);

  await app.waitFor("id:grid-open-directory", { timeout: 5000 });
  await app.press("id:grid-open-directory");
  await app.waitFor("id:grid-list", { timeout: 10000 });
  await waitForTasksIdle();

  await app.press("id:rail-view-preview");
  await app.waitFor("id:preview-viewport", { timeout: 5000 });
  await app.waitFor("id:preview-filmstrip", { timeout: 5000 });

  // 1) Filmstrip 切图保持单个挂载的 preview-viewport 节点（无 <Each> 销毁重建闪烁）
  await app.waitFor("id:filmstrip-item-0", { timeout: 5000 });
  await app.waitFor("id:filmstrip-item-1", { timeout: 5000 });
  expect(app.accessibility("id:filmstrip-item-0")?.selected).toBe(true);
  await app.press("id:filmstrip-item-1");
  await app.waitUntil(() => app.accessibility("id:filmstrip-item-1")?.selected === true, { timeout: 3000 });
  expect(app.shows("id:preview-viewport")).toBe(true);
  await app.press("id:filmstrip-item-0");
  await app.waitUntil(() => app.accessibility("id:filmstrip-item-0")?.selected === true, { timeout: 3000 });
  expect(app.shows("id:preview-viewport")).toBe(true);

  // 2) 打开降噪页签，点击光学实时场景预设「林鸟暗光」自动应用主图预览并浮现可拖拽分屏卷帘
  await app.press("id:stripe-denoise");
  await app.waitFor("id:denoise-studio-panel", { timeout: 3000 });
  await app.press("id:denoise-preset-forest_high_iso");
  await app.waitFor("id:preview-denoise-split-curtain", { timeout: 5000 });
  expect(app.shows("id:preview-denoise-split-handle")).toBe(true);
  expect(app.shows("id:preview-denoise-split-line")).toBe(true);
  expect(hasText(app, "< | >")).toBe(true);

  const beforeHandle = findNode(app.layoutTree() as LayoutNode[], "preview-denoise-split-handle");
  expect(beforeHandle).not.toBeNull();
  expect(hasText(app, "卷帘位置 50%")).toBe(true);

  // 向右拖拽 `< | >` 卷帘握把 120px（360px 宽图 +33% -> 83%）-> 握把 X 坐标右移并同步至原生 DenoiseStudioApi 与右侧面板读数
  await app.drag("id:preview-denoise-split-handle", { x: 120, y: 0 });
  await app.waitUntil(() => !hasText(app, "卷帘位置 50%"), { timeout: 3000 });

  const afterHandle = findNode(app.layoutTree() as LayoutNode[], "preview-denoise-split-handle");
  expect(afterHandle).not.toBeNull();
  expect(afterHandle!.frame.x).toBeGreaterThan(beforeHandle!.frame.x + 80);
  expect(app.texts().some((t: string) => /^卷帘位置 (8[0-9]|7[5-9])%$/.test(t))).toBe(true);

  // 切换至「降噪后」隐藏卷帘，切回「分屏」保留方才拖拽后的卷帘位置
  await app.press("id:preview-denoise-compare-after");
  await app.wait(60);
  expect(app.shows("id:preview-denoise-split-curtain")).toBe(false);
  await app.press("id:preview-denoise-compare-split");
  await app.wait(60);
  expect(app.shows("id:preview-denoise-split-curtain")).toBe(true);
  const restoredHandle = findNode(app.layoutTree() as LayoutNode[], "preview-denoise-split-handle");
  expect(restoredHandle).not.toBeNull();
  expect(Math.abs(restoredHandle!.frame.x - afterHandle!.frame.x)).toBeLessThanOrEqual(2);

  // 3) 默认不堆叠（StackMode::None）下另存降噪副本 -> 自动与原片堆叠成组并以 *_denoised.jpg 作为当前主图
  await app.press("id:denoise-btn-save-copy");
  await app.waitUntil(
    () =>
      hasText(app, "_denoised.jpg") &&
      flattenNodes(app.layoutTree() as LayoutNode[]).some(
        (n) => !n.hidden && typeof n.testID === "string" && n.testID.startsWith("filmstrip-stack-"),
      ),
    { timeout: 6000 },
  );
  expect(hasText(app, "_denoised.jpg")).toBe(true);
});
