// 偏好设置中心集成测试：5 页导航、全局搜索过滤、扩展设置项读写回、插件管理跳转、居中与无水平溢出。
import { afterAll, expect, open, test } from "nsh/test";
import { StateApi } from "pitta-native";
import { buildSettingChanges, normalizeProvinceValue } from "./src/shell/dialogs/SettingsDialog";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };

type App = Awaited<ReturnType<typeof open>>;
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

function findNode(nodes: LayoutNode[], testID: string): LayoutNode | null {
  for (const n of nodes) {
    if (n.testID === testID) return n;
    if (n.children) {
      const hit = findNode(n.children, testID);
      if (hit) return hit;
    }
  }
  return null;
}

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

function readLiveSettings(): Record<string, unknown> {
  const raw = StateApi.shell() as { settings?: Record<string, unknown> } | null | undefined;
  return raw?.settings != null && typeof raw.settings === "object" ? raw.settings : {};
}

const initialSettings = readLiveSettings();

afterAll(() => {
  const restore: [string, string][] = [
    ["grid_columns", String(initialSettings.gridColumns ?? 4)],
    ["stack_mode", String(initialSettings.stackMode ?? "none")],
    ["viewing_background", String(initialSettings.viewingBackground ?? "follow_theme")],
    ["auto_advance_after_mark", initialSettings.autoAdvanceAfterMark === true ? "true" : "false"],
    ["include_subdirectories", initialSettings.includeSubdirectories === true ? "true" : "false"],
    ["detection_source", String(initialSettings.detectionSource ?? "yolo")],
    ["recognition_country", String(initialSettings.recognitionCountry ?? "CN")],
    ["recognition_region", String(initialSettings.recognitionRegion ?? "")],
    ["tile_detection", String(initialSettings.tileDetection ?? "auto")],
  ];
  for (const [key, value] of restore) {
    StateApi.dispatch(JSON.stringify({ kind: "SetSetting", key, value }));
  }
});

function expectCenteredAndNoHorizontalOverflow(app: App, vw: number, vh: number) {
  const tree = app.layoutTree() as LayoutNode[];
  const dialog = findNode(tree, "settings-dialog");
  expect(dialog).not.toBeNull();
  const f = dialog!.frame;
  const cx = f.x + f.width / 2;
  const cy = f.y + f.height / 2;
  const dx = cx - vw / 2;
  const dy = cy - vh / 2;
  console.log(
    `[settings-center ${vw}x${vh}] x=${f.x} y=${f.y} w=${f.width} h=${f.height} cx=${cx} cy=${cy} dx=${dx} dy=${dy}`,
  );
  expect(Math.abs(dx)).toBeLessThanOrEqual(2);
  expect(Math.abs(dy)).toBeLessThanOrEqual(2);
  expect(f.x >= -0.5 && f.y >= -0.5 && f.x + f.width <= vw + 0.5 && f.y + f.height <= vh + 0.5).toBe(true);
  expect(dialog!.clipped).toBe(false);

  const overflow = flatten(dialog!.children ?? []).filter(
    (n) => !n.hidden && (n.frame.x < f.x - 0.5 || n.frame.x + n.frame.width > f.x + f.width + 0.5),
  );
  if (overflow.length > 0) {
    console.log(
      `[settings-center overflow ${vw}x${vh}]`,
      JSON.stringify(overflow.map((n) => ({ id: n.testID ?? n.type, frame: n.frame }))),
    );
  }
  expect(overflow.map((n) => n.testID ?? n.type)).toEqual([]);
}

test("buildSettingChanges handles partial legacy and extended keys", () => {
  expect(
    buildSettingChanges(
      { theme: "dark", density: "comfortable", filterGuard: "lock" },
      { theme: "light", density: "comfortable", filterGuard: "confirm" },
    ),
  ).toEqual([
    ["theme", "light"],
    ["filter_guard", "confirm"],
  ]);

  expect(
    buildSettingChanges(
      {
        gridColumns: 4,
        stackMode: "none",
        viewingBackground: "follow_theme",
        autoAdvanceAfterMark: false,
        includeSubdirectories: false,
        detectionSource: "yolo",
        tileDetection: "auto",
      },
      {
        gridColumns: 3,
        stackMode: "by_time",
        viewingBackground: "gray18",
        autoAdvanceAfterMark: true,
        includeSubdirectories: true,
        detectionSource: "focus",
        tileDetection: "always",
      },
    ),
  ).toEqual([
    ["auto_advance_after_mark", "true"],
    ["grid_columns", "3"],
    ["stack_mode", "by_time"],
    ["viewing_background", "gray18"],
    ["include_subdirectories", "true"],
    ["detection_source", "focus"],
    ["tile_detection", "always"],
  ]);
});

test("settings center navigates all 5 pages cleanly", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });

  // Page 1: 通用设置（默认激活）
  expect(app.shows("id:settings-section-culling")).toBe(true);
  expect(app.shows("id:settings-section-appearance")).toBe(true);
  expect(app.shows("id:settings-section-grid")).toBe(true);
  expect(app.shows("id:settings-section-scan")).toBe(true);
  expect(app.shows("id:settings-section-batch")).toBe(true);
  expect(app.shows("id:settings-theme-dark")).toBe(true);
  expect(app.shows("id:settings-theme-light")).toBe(true);
  expect(app.shows("id:settings-accent-moss")).toBe(true);
  expect(app.shows("id:settings-grid-columns-4")).toBe(true);
  expect(app.shows("id:settings-stack-mode-by_file_name")).toBe(true);
  expect(app.shows("id:settings-viewing-bg-gray18")).toBe(true);

  // Page 2: 界面字体
  await app.press("id:settings-nav-typography");
  await app.waitFor("id:settings-font-preview", { timeout: 3000 });
  expect(app.shows("id:settings-font-presets")).toBe(true);
  expect(app.shows("id:settings-font-input")).toBe(true);
  expect(hasText(app, "Noto Sans SC")).toBe(true);
  expect(hasText(app, "600mm")).toBe(true);

  // Page 3: 识别与插件
  await app.press("id:settings-nav-recognition");
  await app.waitFor("id:settings-section-recognition", { timeout: 3000 });
  expect(app.shows("id:settings-detection-source")).toBe(true);
  expect(app.shows("id:settings-classifier-mode")).toBe(true);
  expect(app.shows("id:settings-recognition-country")).toBe(true);
  expect(app.shows("id:settings-recognition-region")).toBe(true);
  expect(app.shows("id:settings-recognition-region-all")).toBe(true);
  expect(app.shows("id:settings-recognition-region-江西省")).toBe(true);
  expect(app.shows("id:settings-tile-detection")).toBe(true);
  expect(app.shows("id:settings-max-subjects")).toBe(true);
  expect(app.shows("id:settings-review-threshold")).toBe(true);
  expect(app.shows("id:settings-idle-unload")).toBe(true);
  expect(hasText(app, "com.pitta.ext.recognition-workbench")).toBe(true);
  expect(hasText(app, "com.pitta.ext.birding-atlas")).toBe(true);
  expect(hasText(app, "com.pitta.ext.footprint-map")).toBe(true);

  // Page 4: 快捷键指南
  await app.press("id:settings-nav-shortcuts");
  await app.waitFor("id:settings-shortcuts-browse", { timeout: 3000 });
  expect(app.shows("id:settings-shortcuts-mark")).toBe(true);
  expect(app.shows("id:settings-shortcuts-crop")).toBe(true);
  expect(app.shows("id:settings-shortcuts-global")).toBe(true);
  expect(app.shows("id:settings-shortcuts-import")).toBe(true);
  expect(app.shows("id:settings-shortcuts-review")).toBe(true);
  expect(hasText(app, "Ctrl+K")).toBe(true);

  // Page 5: 关于与诊断
  await app.press("id:settings-nav-about");
  await app.waitFor("id:settings-section-about-version", { timeout: 3000 });
  expect(app.shows("id:settings-app-version")).toBe(true);
  expect(hasText(app, "v0.3.6")).toBe(true);
  expect(app.shows("id:settings-section-about-arch")).toBe(true);
  expect(app.shows("id:settings-section-about-diag")).toBe(true);
  expect(hasText(app, "nsh 0.11.1")).toBe(true);
  expect(hasText(app, "pitta-native")).toBe(true);
  expect(hasText(app, "photo-engine")).toBe(true);
  expect(hasText(app, "ONNX Runtime")).toBe(true);
  expect(hasText(app, "ExifTool + FlashRaw")).toBe(true);
  expect(app.shows("id:settings-log-dir")).toBe(true);
});

test("settings search filters settings and shortcuts across pages", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });

  await app.type("id:settings-search-input", "YOLO");
  await app.wait(150);
  expect(app.shows("id:settings-section-recognition")).toBe(true);
  expect(app.shows("id:settings-section-batch")).toBe(false);

  await app.clear("id:settings-search-input");
  await app.type("id:settings-search-input", "Ctrl+K");
  await app.wait(150);
  expect(app.shows("id:settings-shortcuts-global")).toBe(true);
  expect(hasText(app, "打开命令面板")).toBe(true);

  await app.clear("id:settings-search-input");
  await app.type("id:settings-search-input", "zzz-nonexistent-setting");
  await app.wait(150);
  expect(app.shows("id:settings-search-empty")).toBe(true);

  await app.clear("id:settings-search-input");
  await app.wait(150);
  expect(app.shows("id:settings-section-appearance")).toBe(true);
});

test("settings center modifies and persists new settings across reopen", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });

  const initialAutoAdvance = app.accessibility("id:settings-auto-advance")?.checked === "true";
  const initialRecursiveScan = app.accessibility("id:settings-recursive-scan")?.checked === "true";

  await app.press("id:settings-auto-advance");
  await app.press("id:settings-grid-columns-3");
  await app.press("id:settings-stack-mode-by_time");
  await app.press("id:settings-viewing-bg-gray18");
  await app.press("id:settings-recursive-scan");

  await app.press("id:settings-nav-recognition");
  await app.waitFor("id:settings-detection-source-focus", { timeout: 3000 });
  await app.press("id:settings-detection-source-focus");
  await app.press("id:settings-tile-detection-always");
  await app.wait(150);

  await app.press("id:settings-submit");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });

  // 重新打开后读回
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  expect(app.accessibility("id:settings-grid-columns-3")?.checked).toBe("true");
  expect(app.accessibility("id:settings-stack-mode-by_time")?.checked).toBe("true");
  expect(app.accessibility("id:settings-viewing-bg-gray18")?.checked).toBe("true");
  expect(app.accessibility("id:settings-auto-advance")?.checked).toBe(String(!initialAutoAdvance));
  expect(app.accessibility("id:settings-recursive-scan")?.checked).toBe(String(!initialRecursiveScan));

  await app.press("id:settings-nav-recognition");
  await app.waitFor("id:settings-detection-source-focus", { timeout: 3000 });
  expect(app.accessibility("id:settings-detection-source-focus")?.checked).toBe("true");
  expect(app.accessibility("id:settings-tile-detection-always")?.checked).toBe("true");
});

test("settings open plugins button closes settings and switches to unified PluginsView", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.press("id:settings-open-plugins");
  await app.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-view-tabs")).toBe(true);
});

test("normalizeProvinceValue maps legacy short names and canonical full names", () => {
  expect(normalizeProvinceValue("")).toBe("");
  expect(normalizeProvinceValue("  ")).toBe("");
  expect(normalizeProvinceValue("全国")).toBe("");
  expect(normalizeProvinceValue("江西")).toBe("江西省");
  expect(normalizeProvinceValue("江西省")).toBe("江西省");
  expect(normalizeProvinceValue("浙江")).toBe("浙江省");
  expect(normalizeProvinceValue("内蒙古")).toBe("内蒙古自治区");
  expect(normalizeProvinceValue("广西")).toBe("广西壮族自治区");
  expect(normalizeProvinceValue("新疆")).toBe("新疆维吾尔自治区");
  expect(normalizeProvinceValue("香港")).toBe("香港特别行政区");
  expect(normalizeProvinceValue("澳门")).toBe("澳门特别行政区");
  expect(normalizeProvinceValue("台湾")).toBe("台湾省");
});

test("settings recognition province chip dispatches SetSetting recognition_region=江西省 and displays v0.3.6", async () => {
  const calls: Record<string, unknown>[] = [];
  const mocked = await open("./App.tsx", {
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
            recognitionCountry: "CN",
            recognitionRegion: "江西",
            appVersion: "0.3.6",
          },
        },
        "StateApi.hasCommand": true,
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await mocked.waitFor("id:settings-dialog", { timeout: 5000 });
  await mocked.press("id:settings-nav-about");
  await mocked.waitFor("id:settings-app-version", { timeout: 3000 });
  expect(hasText(mocked, "v0.3.6")).toBe(true);

  await mocked.press("id:settings-nav-recognition");
  await mocked.waitFor("id:settings-recognition-region", { timeout: 3000 });
  expect(mocked.shows("id:settings-recognition-region")).toBe(true);
  expect(mocked.enabled("id:settings-recognition-region-江西省")).toBe(true);

  // GLOBAL 模式禁用省份胶囊但保持容器挂载，切回 CN 恢复可点
  await mocked.press("id:settings-recognition-country-GLOBAL");
  await mocked.wait(80);
  expect(mocked.shows("id:settings-recognition-region")).toBe(true);
  expect(mocked.enabled("id:settings-recognition-region-江西省")).toBe(false);
  await mocked.press("id:settings-recognition-country-CN");
  await mocked.wait(80);
  expect(mocked.enabled("id:settings-recognition-region-江西省")).toBe(true);

  await mocked.press("id:settings-recognition-region-江西省");
  await mocked.wait(100);
  await mocked.press("id:settings-submit");
  await mocked.wait(150);

  expect(calls).toContainEqual({
    kind: "SetSetting",
    key: "recognition_region",
    value: "江西省",
  });

  // 真实桥验证：默认桥版本为 v0.3.6，点击江西芯片保存后状态机持久化标准全称「江西省」且支持切回「全国」
  const live = await open("./App.tsx", WIDE);
  await live.keyboard.press("mod+,");
  await live.waitFor("id:settings-dialog", { timeout: 5000 });
  await live.press("id:settings-nav-about");
  await live.waitFor("id:settings-app-version", { timeout: 3000 });
  expect(hasText(live, "v0.3.6")).toBe(true);

  await live.press("id:settings-nav-recognition");
  await live.waitFor("id:settings-recognition-region-江西省", { timeout: 3000 });
  await live.press("id:settings-recognition-region-江西省");
  await live.wait(80);
  await live.press("id:settings-submit");
  await live.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  expect(hasText(live, "已设置识别省份：江西省")).toBe(true);

  await live.keyboard.press("mod+,");
  await live.waitFor("id:settings-dialog", { timeout: 5000 });
  await live.press("id:settings-nav-recognition");
  await live.waitFor("id:settings-recognition-region-all", { timeout: 3000 });
  await live.press("id:settings-recognition-region-all");
  await live.wait(80);
  await live.press("id:settings-submit");
  await live.waitFor("id:settings-dialog", { state: "gone", timeout: 5000 });
  expect(hasText(live, "已设置识别省份：全国")).toBe(true);
});

test("settings center is centered without horizontal overflow at 1366x768 and 1024x600", async () => {
  const wide = await open("./App.tsx", WIDE);
  await wide.keyboard.press("mod+,");
  await wide.waitFor("id:settings-dialog", { timeout: 5000 });
  expectCenteredAndNoHorizontalOverflow(wide, WIDE.width, WIDE.height);
  await wide.press("id:settings-nav-recognition");
  await wide.waitFor("id:settings-recognition-region", { timeout: 3000 });
  expectCenteredAndNoHorizontalOverflow(wide, WIDE.width, WIDE.height);

  const narrow = await open("./App.tsx", NARROW);
  await narrow.keyboard.press("mod+,");
  await narrow.waitFor("id:settings-dialog", { timeout: 5000 });
  expectCenteredAndNoHorizontalOverflow(narrow, NARROW.width, NARROW.height);
  await narrow.press("id:settings-nav-recognition");
  await narrow.waitFor("id:settings-recognition-region", { timeout: 3000 });
  expectCenteredAndNoHorizontalOverflow(narrow, NARROW.width, NARROW.height);
});
