// 内置观鸟插件激活、外部扩展覆盖优先级、启停隔离、槽位别名与插件 UI 行为测试。
import { afterEach, expect, open, test } from "nsh/test";
import { Text, View } from "nsh";
import {
  activateBuiltinPlugins,
  BUILTIN_BIRDING_PLUGIN_IDS,
  createHostApi,
  extensionRegistry,
  findRegisteredDialog,
  findRegisteredPanel,
  isExtensionEnabled,
  registeredActionsByGroup,
  registeredOverrides,
  registeredPanelsByKind,
  resetExtensionRegistry,
  setBuiltinPluginEnabled,
} from "./src/shell/plugins";
import {
  cancelSemanticVlmDownload,
  configureSemanticVlm,
  encodeSemanticVlmQuery,
  formatSemanticModelButtonLabel,
  normalizeSemanticVlmStatus,
  removeSemanticVlmModels,
  SEMANTIC_PRESET_URLS,
  semanticVlmLiveStatus,
  setSemanticVlmBridgeForTest,
  startSemanticVlmDownload,
} from "./src/shell/plugins/builtins/semanticVlmPlugin";
import {
  autoMatchDenoiseIso,
  cancelDenoiseModelDownload,
  cancelDenoisePreviewTask,
  clearDenoisePreview,
  configureDenoiseModel,
  copyDenoiseRecipe,
  DENOISE_MODEL_PRESET_URLS,
  denoiseLiveLoupe,
  denoiseLiveStatus,
  formatDenoiseModelButtonLabel,
  normalizeDenoiseStatus,
  pasteDenoiseRecipe,
  refreshDenoiseStatus,
  removeDenoiseModels,
  renderDenoiseLoupe,
  saveDenoisedCopy,
  setDenoiseCompare,
  setDenoiseStudioBridgeForTest,
  startDenoiseModelDownload,
  triggerApplyDenoisePreview,
  updateDenoiseRecipe,
} from "./src/shell/plugins/builtins/denoiseStudioPlugin";
import { registeredMenuItems } from "./src/shell/plugins/hostApi";
import { shellUi } from "./src/shell/state";
import { signal } from "nsh";
import { StateApi } from "pitta-native";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const NARROW = { width: 1024, height: 600, platform: "linux" as const };
type App = Awaited<ReturnType<typeof open>>;

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

function makeDeps() {
  const dispatched: string[] = [];
  const notifications: Array<{ msg: string; isError?: boolean }> = [];
  const openedViews: string[] = [];
  const openedToolWindows: Array<{ slotId: string; placement?: string }> = [];
  const openedDialogs: Array<{ dialogId: string; pluginId?: string }> = [];
  return {
    dispatched,
    notifications,
    openedViews,
    openedToolWindows,
    openedDialogs,
    deps: {
      snapshot: () => ({ items: 2, selected: 1 }),
      shell: () => ({ viewMode: "grid", selectedCount: 1, selectedFilenames: ["bird_goose.jpg"] }),
      dispatch: (cmd: string) => {
        dispatched.push(cmd);
        return { ok: true, message: "ok" };
      },
      notify: (msg: string, isError?: boolean) => {
        notifications.push({ msg, isError });
      },
      openCenterView: (v: string) => openedViews.push(v),
      openToolWindow: (s: string, p?: "left" | "right" | "bottom") => openedToolWindows.push({ slotId: s, placement: p }),
      openDialog: (d: string, pid?: string) => openedDialogs.push({ dialogId: d, pluginId: pid }),
      closeDialog: () => {},
    },
  };
}

afterEach(() => {
  resetExtensionRegistry();
  setSemanticVlmBridgeForTest(null);
  setDenoiseStudioBridgeForTest(null);
  try {
    StateApi.dispatch(JSON.stringify({ kind: "ToggleSemanticBar", open: false }));
    StateApi.dispatch(JSON.stringify({ kind: "ClearSearchQuery" }));
    StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  } catch {
    // ignore in isolated mock runs
  }
});

test("all 10 built-in birding plugins activate cleanly with source=builtin and resolve across kinds/aliases", () => {
  const h = makeDeps();
  const hostApi = createHostApi(h.deps, { source: "external" });

  // Even when passed a default external hostApi, activateBuiltinPlugins forces source="builtin"
  activateBuiltinPlugins(hostApi);

  expect(BUILTIN_BIRDING_PLUGIN_IDS.length).toBe(11);
  const reg = extensionRegistry();
  expect(reg.errors).toEqual([]);
  expect(reg.overrides).toEqual([]);

  for (const id of BUILTIN_BIRDING_PLUGIN_IDS) {
    expect(isExtensionEnabled(id)).toBe(true);
  }

  // Center views & aliases
  expect(findRegisteredPanel("species", "center_view")?.pluginId).toBe("com.pitta.ext.birding-atlas");
  expect(findRegisteredPanel("species_atlas", "center_view")?.pluginId).toBe("com.pitta.ext.birding-atlas");
  expect(findRegisteredPanel("species_atlas", "center_view")?.source).toBe("builtin");
  expect(findRegisteredPanel("map", "center_view")?.pluginId).toBe("com.pitta.ext.footprint-map");
  expect(findRegisteredPanel("ebird", "center_view")?.pluginId).toBe("com.pitta.ext.ebird-sync");
  expect(findRegisteredPanel("birdreport", "center_view")?.pluginId).toBe("com.pitta.ext.birdreport-sync");

  // Tool windows & aliases
  expect(findRegisteredPanel("review", "tool_window")?.slotId).toBe("subject_review");
  expect(findRegisteredPanel("subject_review", "tool_window")?.pluginId).toBe("com.pitta.ext.recognition-workbench");
  expect(findRegisteredPanel("timeline", "tool_window")?.slotId).toBe("audio_spectrogram");
  expect(findRegisteredPanel("audio_spectrogram", "tool_window")?.pluginId).toBe("com.pitta.ext.multimodal-media");
  expect(findRegisteredPanel("denoise", "tool_window")?.pluginId).toBe("com.pitta.ext.denoise-studio");
  expect(findRegisteredPanel("denoise", "tool_window")?.placement).toBe("right");

  // Inspector sections, settings pages, status widget, popover
  const inspectorSlots = registeredPanelsByKind("inspector_section").map((p) => p.slotId).sort();
  expect(inspectorSlots).toEqual([
    "birdreport_links",
    "ebird_links",
    "media_info",
    "pose_in_flight",
    "recognition_card",
  ]);
  expect(registeredPanelsByKind("settings_page").map((p) => p.slotId).sort()).toEqual([
    "atlas_settings",
    "denoise_settings",
    "footprint_settings",
    "recognition_settings",
    "settings",
  ]);
  expect(registeredPanelsByKind("status_widget").map((p) => p.slotId)).toEqual(["recognition_status"]);
  expect(registeredPanelsByKind("popover").map((p) => p.slotId)).toEqual(["recognize_options"]);

  // Dialogs (including bird_lookup migrated from DialogHost into birding-atlas, semantic_vlm_manager, and denoise_model_manager)
  for (const [pluginId, slotId] of [
    ["com.pitta.ext.recognition-workbench", "quick_identify"],
    ["com.pitta.ext.recognition-workbench", "species_correct"],
    ["com.pitta.ext.birding-atlas", "bird_lookup"],
    ["com.pitta.ext.birding-records", "records.import.dialog"],
    ["com.pitta.ext.birding-records", "records.export.dialog"],
    ["com.pitta.ext.ebird-sync", "ebird.bind"],
    ["com.pitta.ext.birdreport-sync", "birdreport.bind"],
    ["com.pitta.ext.semantic-vlm", "semantic_vlm_manager"],
    ["com.pitta.ext.denoise-studio", "denoise_model_manager"],
  ] as const) {
    const dlg = findRegisteredDialog(pluginId, slotId);
    expect(dlg).not.toBeNull();
    expect(dlg?.source).toBe("builtin");
  }

  expect(registeredActionsByGroup("CommandPalette").some((a) => a.id === "view.open_semantic_vlm")).toBe(true);
  expect(registeredActionsByGroup("CommandPalette").some((a) => a.label === "打开降噪工作台")).toBe(true);
  expect(registeredActionsByGroup("CommandPalette").some((a) => a.label === "执行当前照片降噪")).toBe(true);
  expect(registeredActionsByGroup("CommandPalette").some((a) => a.label === "管理 AI 降噪模型")).toBe(true);
  expect(registeredActionsByGroup("PreviewBottomHud").some((a) => a.id === "hud_denoise_studio")).toBe(true);
  expect(registeredActionsByGroup("PhotoContextMenu").some((a) => a.id === "ctx_denoise_studio")).toBe(true);
  expect(registeredMenuItems("recognize").some((m) => m.id === "menu-denoise-studio")).toBe(true);
  expect(registeredMenuItems("tools").some((m) => m.id === "menu-denoise-studio")).toBe(true);

  // Recognition workbench registers 12 actions; pose.run_tagger dispatches RunImageTaggers
  const rwActions = reg.actions.filter((a) => a.pluginId === "com.pitta.ext.recognition-workbench");
  expect(rwActions.length).toBe(12);
  const runTagger = reg.actions.find((a) => a.id === "pose.run_tagger");
  expect(runTagger).toBeDefined();
  runTagger!.run();
  expect(h.dispatched.some((cmd) => JSON.parse(cmd).kind === "RunImageTaggers")).toBe(true);
});

test("external extension replaces built-in panel (including alias), dialog, and action and records overrides", () => {
  const h = makeDeps();
  const builtinApi = createHostApi(h.deps, { source: "builtin" });
  const extApi = createHostApi(h.deps, { source: "external" });

  activateBuiltinPlugins(builtinApi);

  const ExtSpecies = () => <View testID="ext-species"><Text>外部名录</Text></View>;
  const ExtReview = () => <View testID="ext-review"><Text>外部校核</Text></View>;
  const ExtQuickDialog = () => <View testID="ext-quick-dialog"><Text>外部识图</Text></View>;

  // Override via canonical alias "species" (built-in registered "species_atlas")
  extApi.registerPanel({
    pluginId: "com.thirdparty.atlas",
    slotId: "species",
    title: "增强名录",
    kind: "center_view",
    order: 50,
    render: ExtSpecies,
  });
  // Override via canonical alias "review" (built-in registered "subject_review")
  extApi.registerPanel({
    pluginId: "com.thirdparty.review",
    slotId: "review",
    title: "增强校核",
    kind: "tool_window",
    placement: "right",
    render: ExtReview,
  });
  // Override dialog by slotId
  extApi.registerDialog({
    pluginId: "com.thirdparty.identify",
    slotId: "quick_identify",
    title: "增强识图",
    render: ExtQuickDialog,
  });
  // Override action by id
  let extActionRan = false;
  extApi.registerAction({
    pluginId: "com.thirdparty.atlas",
    id: "view.open_atlas",
    label: "打开增强名录",
    group: "CommandPalette",
    priority: 1,
    run: () => {
      extActionRan = true;
    },
  });

  // Lookup returns external override regardless of alias or built-in pluginId
  const atlas = findRegisteredPanel("species_atlas", "center_view");
  expect(atlas?.pluginId).toBe("com.thirdparty.atlas");
  expect(atlas?.source).toBe("external");
  expect(findRegisteredPanel("species", "center_view")?.pluginId).toBe("com.thirdparty.atlas");

  const rev = findRegisteredPanel("subject_review", "tool_window");
  expect(rev?.pluginId).toBe("com.thirdparty.review");
  expect(rev?.source).toBe("external");

  // registeredPanelsByKind deduplicates canonical slot (no duplicate built-in alongside override)
  const centerViews = registeredPanelsByKind("center_view");
  const speciesMatches = centerViews.filter((p) => p.slotId === "species" || p.slotId === "species_atlas");
  expect(speciesMatches.length).toBe(1);
  expect(speciesMatches[0].pluginId).toBe("com.thirdparty.atlas");

  // Dialog override wins even when caller passes the built-in pluginId
  const dlg = findRegisteredDialog("com.pitta.ext.recognition-workbench", "quick_identify");
  expect(dlg?.pluginId).toBe("com.thirdparty.identify");
  expect(dlg?.source).toBe("external");

  // Action override wins
  const openAtlas = registeredActionsByGroup("CommandPalette").find((a) => a.id === "view.open_atlas");
  expect(openAtlas?.pluginId).toBe("com.thirdparty.atlas");
  openAtlas?.run();
  expect(extActionRan).toBe(true);

  // Override entries recorded
  const overrides = registeredOverrides();
  expect(overrides.some((o) => o.kind === "panel" && o.slotOrId === "species_atlas" && o.builtinPluginId === "com.pitta.ext.birding-atlas" && o.externalPluginId === "com.thirdparty.atlas")).toBe(true);
  expect(overrides.some((o) => o.kind === "panel" && o.slotOrId === "subject_review" && o.builtinPluginId === "com.pitta.ext.recognition-workbench" && o.externalPluginId === "com.thirdparty.review")).toBe(true);
  expect(overrides.some((o) => o.kind === "dialog" && o.slotOrId === "quick_identify" && o.externalPluginId === "com.thirdparty.identify")).toBe(true);
  expect(overrides.some((o) => o.kind === "action" && o.slotOrId === "view.open_atlas" && o.externalPluginId === "com.thirdparty.atlas")).toBe(true);
});

test("built-in never replaces an already-registered external extension", () => {
  const h = makeDeps();
  const extApi = createHostApi(h.deps, { source: "external" });
  const builtinApi = createHostApi(h.deps, { source: "builtin" });

  extApi.registerPanel({
    pluginId: "com.thirdparty.map",
    slotId: "map",
    title: "第三方地图",
    kind: "center_view",
    render: () => <View />,
  });

  // Activate built-ins AFTER external registration
  activateBuiltinPlugins(builtinApi);

  const mapPanel = findRegisteredPanel("map", "center_view");
  expect(mapPanel?.pluginId).toBe("com.thirdparty.map");
  expect(mapPanel?.source).toBe("external");
  expect(
    registeredOverrides().some(
      (o) => o.kind === "panel" && o.slotOrId === "map" && o.externalPluginId === "com.thirdparty.map",
    ),
  ).toBe(true);
});

test("disabling a built-in hides its UI entries without killing external overrides, and re-enabling restores them", () => {
  const h = makeDeps();
  const builtinApi = createHostApi(h.deps, { source: "builtin" });
  const extApi = createHostApi(h.deps, { source: "external" });

  activateBuiltinPlugins(builtinApi);
  extApi.registerPanel({
    pluginId: "com.thirdparty.atlas",
    slotId: "species_atlas",
    title: "外部名录",
    kind: "center_view",
    render: () => <View />,
  });

  // Disable birding-atlas (which has an external override on species_atlas, but NOT on atlas_settings / view.open_atlas)
  setBuiltinPluginEnabled("com.pitta.ext.birding-atlas", false);
  expect(isExtensionEnabled("com.pitta.ext.birding-atlas")).toBe(false);
  expect(findRegisteredPanel("atlas_settings", "settings_page")).toBeNull();
  expect(registeredActionsByGroup("CommandPalette").some((a) => a.id === "view.open_atlas")).toBe(false);
  // External override stays alive!
  expect(findRegisteredPanel("species_atlas", "center_view")?.pluginId).toBe("com.thirdparty.atlas");

  // Re-enable restores non-overridden built-in entries while keeping external override
  setBuiltinPluginEnabled("com.pitta.ext.birding-atlas", true);
  expect(isExtensionEnabled("com.pitta.ext.birding-atlas")).toBe(true);
  expect(findRegisteredPanel("atlas_settings", "settings_page")?.pluginId).toBe("com.pitta.ext.birding-atlas");
  expect(registeredActionsByGroup("CommandPalette").some((a) => a.id === "view.open_atlas")).toBe(true);
  expect(findRegisteredPanel("species_atlas", "center_view")?.pluginId).toBe("com.thirdparty.atlas");
});

test("new external slot, dialog, and action extend alongside built-ins", () => {
  const h = makeDeps();
  const builtinApi = createHostApi(h.deps, { source: "builtin" });
  const extApi = createHostApi(h.deps, { source: "external" });

  activateBuiltinPlugins(builtinApi);
  extApi.registerPanel({
    pluginId: "com.thirdparty.weather",
    slotId: "weather_card",
    title: "观鸟天气",
    kind: "inspector_section",
    order: 200,
    render: () => <View />,
  });
  extApi.registerAction({
    pluginId: "com.thirdparty.weather",
    id: "weather.refresh",
    label: "刷新观鸟天气",
    group: "CommandPalette",
    priority: 200,
    run: () => {},
  });

  const inspectorSlots = registeredPanelsByKind("inspector_section").map((p) => p.slotId);
  expect(inspectorSlots).toContain("recognition_card");
  expect(inspectorSlots).toContain("weather_card");
  expect(registeredActionsByGroup("CommandPalette").some((a) => a.id === "weather.refresh")).toBe(true);
  expect(registeredOverrides()).toEqual([]);
});

test("PluginsView shows origin badges, inline uninstall confirmation, and market/bundle install actions", async () => {
  const uninstallCalls: string[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "PluginApi.uninstall": (id: string) => {
          uninstallCalls.push(id);
          return { ok: false, error: "模拟取消" };
        },
        "PluginApi.refreshRemote": {
          ok: true,
          source: "builtin",
          items: [{ id: "com.example.weather", name: "观鸟天气", latestVersion: "1.2.0", summary: "天气与风速" }],
        },
        "PluginApi.bundles": {
          ok: true,
          bundles: [{ id: "starter", name: "入门观鸟套装", summary: "核心插件集合", plugins: ["com.pitta.ext.birding-atlas"], installedCount: 1, totalCount: 1 }],
        },
      },
    },
  } as any);

  await app.press("id:menu-tools");
  await app.waitFor("id:menu-tools-popover", { timeout: 3000 });
  await app.press("id:rail-view-plugins");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(hasText(app, "内置")).toBe(true);

  // Clicking uninstall opens confirmation box instead of immediately calling PluginApi.uninstall
  await app.press("id:plugins-view-uninstall");
  await app.waitFor("id:plugins-view-uninstall-confirm", { timeout: 3000 });
  expect(uninstallCalls).toEqual([]);
  await app.press("id:plugins-view-uninstall-confirm-no");
  await app.wait(60);
  expect(app.shows("id:plugins-view-uninstall-confirm")).toBe(false);
  expect(uninstallCalls).toEqual([]);

  // Market tab shows install button
  await app.press("id:plugins-view-tabs-market");
  await app.waitFor("id:plugins-view-market", { timeout: 3000 });
  await app.press("id:plugins-market-refresh");
  await app.waitFor("id:plugins-market-install-com.example.weather", { timeout: 3000 });

  // Bundles tab shows install bundle button
  await app.press("id:plugins-view-tabs-bundles");
  await app.waitFor("id:plugins-view-bundles", { timeout: 3000 });
  await app.waitFor("id:plugins-bundle-install-starter", { timeout: 3000 });
});

test("App startup syncs disabled built-in plugins from PluginApi.list", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "PluginApi.list": {
          plugins: [
            {
              id: "com.pitta.ext.birding-atlas",
              legacyId: "pitta.bundled.birding-atlas",
              name: "鸟种名录",
              version: "0.1.0",
              kind: "extension",
              category: "view",
              summary: "",
              permissions: [],
              slots: ["species_atlas", "atlas_settings"],
              enabled: false,
              state: "disabled",
              builtin: true,
              origin: "builtin",
            },
            {
              id: "com.pitta.ext.footprint-map",
              legacyId: "pitta.bundled.footprint-map",
              name: "离线足迹地图",
              version: "0.1.0",
              kind: "extension",
              category: "view",
              summary: "",
              permissions: [],
              slots: ["map", "footprint_settings"],
              enabled: true,
              state: "running",
              builtin: true,
              origin: "builtin",
            },
            {
              id: "com.pitta.ext.ebird-sync",
              legacyId: "pitta.bundled.ebird-sync",
              name: "eBird 观鸟记录",
              version: "0.1.0",
              kind: "extension",
              category: "sync",
              summary: "",
              permissions: [],
              slots: ["ebird"],
              enabled: true,
              state: "running",
              builtin: true,
              origin: "builtin",
            },
            {
              id: "com.pitta.ext.birdreport-sync",
              legacyId: "pitta.bundled.birdreport-sync",
              name: "观鸟记录中心",
              version: "0.1.0",
              kind: "extension",
              category: "sync",
              summary: "",
              permissions: [],
              slots: ["birdreport"],
              enabled: false,
              state: "disabled",
              builtin: true,
              origin: "builtin",
            },
          ],
        },
      },
    },
  } as any);

  await app.waitFor("id:app-root", { timeout: 5000 });
  expect(app.shows("id:rail-view-species")).toBe(false);
  expect(app.shows("id:rail-view-map")).toBe(true);
  // birding-atlas 被禁用时，其注册的「观鸟」顶层菜单与 bird_lookup 弹窗同步下线
  expect(app.shows("id:menu-birding")).toBe(false);
  await app.keyboard.press("mod+shift+d");
  await app.wait(80);
  expect(app.shows("id:bird-lookup-dialog")).toBe(false);
  // 启用的 ebird 与禁用的 birdreport 在宿主「视图」菜单中准确同步
  await app.press("id:menu-view");
  await app.waitFor("id:menu-view-popover", { timeout: 3000 });
  expect(app.shows("id:menu-view-ebird")).toBe(true);
  expect(app.shows("id:menu-view-birdreport")).toBe(false);
});

test("disabling recognition-workbench removes Recognize top-level menu while preserving remaining menu order", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "PluginApi.list": {
          plugins: [
            {
              id: "com.pitta.ext.recognition-workbench",
              legacyId: "pitta.recognition.workbench",
              name: "AI 识别工作台",
              version: "0.1.0",
              kind: "extension",
              category: "ai",
              summary: "",
              permissions: [],
              slots: ["subject_review", "quick_identify"],
              enabled: false,
              state: "disabled",
              builtin: true,
              origin: "builtin",
            },
            {
              id: "com.pitta.ext.birding-atlas",
              legacyId: "pitta.bundled.birding-atlas",
              name: "鸟种名录",
              version: "0.1.0",
              kind: "extension",
              category: "view",
              summary: "",
              permissions: [],
              slots: ["species_atlas", "atlas_settings"],
              enabled: true,
              state: "running",
              builtin: true,
              origin: "builtin",
            },
          ],
        },
      },
    },
  } as any);

  await app.waitFor("id:app-root", { timeout: 5000 });
  expect(app.shows("id:menu-file")).toBe(true);
  expect(app.shows("id:menu-view")).toBe(true);
  expect(app.shows("id:menu-recognize")).toBe(false);
  expect(app.shows("id:menu-birding")).toBe(true);
  expect(app.shows("id:menu-tools")).toBe(true);
});

test("external plugin overrides bird_lookup dialog and birding menu item and survives built-in disable", () => {
  const h = makeDeps();
  const builtinApi = createHostApi(h.deps, { source: "builtin" });
  const extApi = createHostApi(h.deps, { source: "external" });

  activateBuiltinPlugins(builtinApi);

  const ExtBirdLookup = () => <View testID="ext-bird-lookup"><Text>外部鸟名词典</Text></View>;
  extApi.registerDialog({
    pluginId: "com.thirdparty.dict",
    slotId: "bird_lookup",
    title: "外部鸟名词典",
    render: ExtBirdLookup,
  });
  extApi.registerMenuItem({
    pluginId: "com.thirdparty.dict",
    id: "header-bird-lookup",
    testID: "header-bird-lookup",
    menuId: "birding",
    label: "外部鸟名速查",
    run: () => extApi.openDialog("bird_lookup", "com.thirdparty.dict"),
  });

  expect(findRegisteredDialog(undefined, "bird_lookup")?.pluginId).toBe("com.thirdparty.dict");
  expect(
    registeredOverrides().some(
      (o) => o.kind === "dialog" && o.slotOrId === "bird_lookup" && o.externalPluginId === "com.thirdparty.dict",
    ),
  ).toBe(true);
  expect(
    registeredOverrides().some(
      (o) => o.kind === "menu_item" && o.slotOrId === "birding:header-bird-lookup" && o.externalPluginId === "com.thirdparty.dict",
    ),
  ).toBe(true);

  setBuiltinPluginEnabled("com.pitta.ext.birding-atlas", false);
  expect(findRegisteredDialog(undefined, "bird_lookup")?.pluginId).toBe("com.thirdparty.dict");
});

type LayoutNode = {
  testID?: string;
  type: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: LayoutNode[];
};

function flattenLayout(nodes: LayoutNode[], out: LayoutNode[] = []): LayoutNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flattenLayout(n.children, out);
  }
  return out;
}

function findLayoutNode(nodes: LayoutNode[], testID: string): LayoutNode | null {
  return flattenLayout(nodes).find((n) => !n.hidden && n.testID === testID) ?? null;
}

function expectDialogFitsViewport(app: App, dialogId: string, vw: number, vh: number) {
  const tree = app.layoutTree() as LayoutNode[];
  const dlg = findLayoutNode(tree, dialogId);
  expect(dlg).not.toBeNull();
  const f = dlg!.frame;
  expect(f.x >= -0.5 && f.y >= -0.5 && f.x + f.width <= vw + 0.5 && f.y + f.height <= vh + 0.5).toBe(true);
  const bad = flattenLayout(dlg!.children ?? []).filter(
    (n) => !n.hidden && (n.frame.x < f.x - 0.5 || n.frame.x + n.frame.width > f.x + f.width + 0.5),
  );
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);
}

test("formatSemanticModelButtonLabel covers all 4 factual model states", () => {
  expect(
    formatSemanticModelButtonLabel(
      normalizeSemanticVlmStatus({ ready: false, downloading: false, activeProvider: "none" }),
    ),
  ).toBe("下载语义模型");
  expect(
    formatSemanticModelButtonLabel(
      normalizeSemanticVlmStatus({ ready: false, downloading: false, activeProvider: "bioclip" }),
    ),
  ).toBe("语义模型: BioCLIP");
  expect(
    formatSemanticModelButtonLabel(
      normalizeSemanticVlmStatus({ ready: false, downloading: true, progressPct: 42.4, activeProvider: "none" }),
    ),
  ).toBe("下载模型 42%");
  expect(
    formatSemanticModelButtonLabel(
      normalizeSemanticVlmStatus({ ready: true, downloading: false, activeProvider: "siglip2" }),
    ),
  ).toBe("语义模型: SigLIP2 就绪");
});

test("filter-semantic button toggles semantic bar in GridView and opens SemanticVlmDialog without overflow at 1366x768 and 1024x600", async () => {
  for (const vp of [WIDE, NARROW]) {
    StateApi.dispatch(JSON.stringify({ kind: "ToggleSemanticBar", open: false }));
    StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));

    const app = await open("./App.tsx", vp);
    await app.waitFor("id:filter-semantic", { timeout: 5000 });
    expect(app.shows("id:filter-semantic-bar")).toBe(false);

    // Pressing "语义" immediately expands filter-semantic-bar inside GridView
    await app.press("id:filter-semantic");
    await app.waitFor("id:filter-semantic-bar", { timeout: 3000 });

    // All 8 semantic chips + find-similar + extract-embeddings + semantic-model + inline VLM query are mounted
    for (const chipKey of [
      "in_flight",
      "flock",
      "sharp_focus",
      "telephoto_close_up",
      "wide_habitat",
      "backlit",
      "feeding_nesting",
      "water_wetland",
    ]) {
      expect(app.shows("id:filter-semantic-chip-" + chipKey)).toBe(true);
    }
    expect(app.shows("id:filter-find-similar")).toBe(true);
    expect(app.shows("id:filter-extract-embeddings")).toBe(true);
    expect(app.shows("id:filter-semantic-model")).toBe(true);
    expect(app.shows("id:filter-semantic-query")).toBe(true);
    expect(app.shows("id:filter-semantic-search-btn")).toBe(true);

    // Check filter-semantic-bar fits inside viewport
    const barNode = findLayoutNode(app.layoutTree() as LayoutNode[], "filter-semantic-bar");
    expect(barNode).not.toBeNull();
    expect(barNode!.frame.x >= -0.5 && barNode!.frame.x + barNode!.frame.width <= vp.width + 0.5).toBe(true);

    // Pressing filter-semantic-model opens semantic-vlm-dialog
    await app.press("id:filter-semantic-model");
    await app.waitFor("id:semantic-vlm-dialog", { timeout: 3000 });
    expectDialogFitsViewport(app, "semantic-vlm-dialog", vp.width, vp.height);

    // Preset chips switch base URL cleanly and manual edit switches to custom
    expect(app.shows("id:semantic-source-modelscope")).toBe(true);
    expect(app.shows("id:semantic-source-huggingface")).toBe(true);
    expect(app.shows("id:semantic-source-hf_mirror")).toBe(true);
    expect(app.shows("id:semantic-source-custom")).toBe(true);
    expect(app.shows("id:semantic-base-url")).toBe(true);
    expect(app.shows("id:semantic-btn-download")).toBe(true);
    expect(app.shows("id:semantic-btn-extract")).toBe(true);
    expect(app.shows("id:semantic-btn-remove")).toBe(true);

    await app.press("id:semantic-source-huggingface");
    await app.wait(60);
    expect(app.accessibility("id:semantic-source-huggingface")?.checked).toBe("true");

    await app.clear("id:semantic-base-url");
    await app.type("id:semantic-base-url", "https://mirror.example.org/siglip2");
    await app.wait(60);
    expect(app.accessibility("id:semantic-source-custom")?.checked).toBe("true");
    expect(SEMANTIC_PRESET_URLS.modelscope).toContain("modelscope.cn");

    // Close dialog, then toggle semantic bar closed
    await app.press("id:semantic-vlm-dialog-close");
    await app.waitFor("id:semantic-vlm-dialog", { state: "gone", timeout: 3000 });
    await app.press("id:filter-semantic");
    await app.waitUntil(() => !app.shows("id:filter-semantic-bar"), { timeout: 3000 });
  }
});

test("Tools menu opens semantic-vlm-dialog and Settings center renders semantic-vlm settings_page", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.waitFor("id:app-root", { timeout: 5000 });

  await app.press("id:menu-tools");
  await app.waitFor("id:menu-tools-popover", { timeout: 3000 });
  expect(app.shows("id:menu-tools-semantic-vlm")).toBe(true);
  await app.press("id:menu-tools-semantic-vlm");
  await app.waitFor("id:semantic-vlm-dialog", { timeout: 3000 });
  await app.press("id:semantic-vlm-dialog-close");
  await app.waitFor("id:semantic-vlm-dialog", { state: "gone", timeout: 3000 });

  await app.keyboard.press("mod+,");
  await app.waitFor("id:settings-dialog", { timeout: 5000 });
  await app.press("id:settings-nav-recognition");
  await app.waitFor("id:settings-plugin-page-com.pitta.ext.semantic-vlm", { timeout: 3000 });
  expect(app.shows("id:semantic-vlm-settings")).toBe(true);
});

test("SemanticVlmApi bridgehelpers drive configure, download progress, cancel, remove, and encodeQuery", () => {
  const configured: Record<string, unknown>[] = [];
  const encoded: string[] = [];
  let state = {
    ok: true,
    installed: false,
    ready: false,
    downloading: false,
    progressPct: 0,
    downloadedBytes: 0,
    totalBytes: 360_000_000,
    currentFile: "",
    error: "",
    sourcePreset: "modelscope",
    baseUrl: SEMANTIC_PRESET_URLS.modelscope,
    visionFile: "onnx/vision_model_int8.onnx",
    textFile: "onnx/text_model_int8.onnx",
    tokenizerFile: "tokenizer.json",
    preferredProvider: "auto",
    modelDir: "/tmp/pitta.semantic.siglip2/models",
    embedSpace: "siglip2-base-p16-224",
    dim: 768,
    hasBioClip: false,
    activeProvider: "none",
    cachedEmbeddings: 12,
  };

  setSemanticVlmBridgeForTest({
    status: () => ({ ...state }),
    configure: (req: unknown) => {
      const parsed = typeof req === "string" ? (JSON.parse(req) as Record<string, unknown>) : (req as Record<string, unknown>);
      configured.push(parsed);
      state = { ...state, ...(parsed as any) };
      return { ...state };
    },
    startDownload: () => {
      state = { ...state, downloading: true, progressPct: 35, downloadedBytes: 126_000_000, currentFile: "onnx/vision_model_int8.onnx" };
      return { ...state };
    },
    cancelDownload: () => {
      state = { ...state, downloading: false, progressPct: 0, currentFile: "" };
      return { ...state };
    },
    removeModels: () => {
      state = { ...state, installed: false, ready: false, activeProvider: "none" };
      return { ...state };
    },
    encodeQuery: (req: unknown) => {
      const parsed = typeof req === "string" ? (JSON.parse(req) as { query?: string }) : (req as { query?: string });
      encoded.push(parsed.query ?? "");
      return { ok: true };
    },
  });

  const h = makeDeps();
  const hostApi = createHostApi(h.deps, { source: "builtin" });
  activateBuiltinPlugins(hostApi);

  const openCmd = registeredActionsByGroup("CommandPalette").find((a) => a.id === "view.open_semantic_vlm");
  expect(openCmd).toBeDefined();
  openCmd!.run();
  expect(h.openedDialogs).toContainEqual({ dialogId: "semantic_vlm_manager", pluginId: "com.pitta.ext.semantic-vlm" });

  configureSemanticVlm({ sourcePreset: "hf_mirror", baseUrl: SEMANTIC_PRESET_URLS.hf_mirror, preferredProvider: "siglip2" });
  expect(configured.length).toBe(1);
  expect(semanticVlmLiveStatus().sourcePreset).toBe("hf_mirror");
  expect(semanticVlmLiveStatus().preferredProvider).toBe("siglip2");

  const dl = startSemanticVlmDownload();
  expect(dl.downloading).toBe(true);
  expect(formatSemanticModelButtonLabel(dl)).toBe("下载模型 35%");

  const cancelled = cancelSemanticVlmDownload();
  expect(cancelled.downloading).toBe(false);

  expect(encodeSemanticVlmQuery("海边")).toBe(true);
  expect(encoded).toEqual(["海边"]);

  const removed = removeSemanticVlmModels();
  expect(removed.installed).toBe(false);
  expect(removed.ready).toBe(false);
});

test("inline VLM natural-language query in FilterBar dispatches SetSearchQuery and ClearSearchQuery cleanly", async () => {
  const dispatched: Record<string, unknown>[] = [];

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 4,
          selectedCount: 1,
          visible: 4,
          revision: 1,
          currentDir: "/tmp/birds",
          semanticBarOpen: true,
          searchQuery: "",
          embeddingCount: 4,
          hasEmbedderPlugin: true,
        },
        "StateApi.dispatch": (raw: string) => {
          const cmd = JSON.parse(raw) as Record<string, unknown>;
          dispatched.push(cmd);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:filter-semantic-bar", { timeout: 5000 });
  expect(hasText(app, "语义模型: BioCLIP")).toBe(true);
  expect(hasText(app, "提取语义向量 (4)")).toBe(true);

  await app.type("id:filter-semantic-query-input", "海边");
  await app.press("id:filter-semantic-search-btn");
  await app.wait(80);
  expect(dispatched).toContainEqual({ kind: "SetSearchQuery", query: "海边" });

  await app.press("id:filter-semantic-query-clear");
  await app.wait(80);
  expect(dispatched).toContainEqual({ kind: "ClearSearchQuery" });
});

test("formatDenoiseModelButtonLabel covers unloaded, downloading, and ready states", () => {
  expect(
    formatDenoiseModelButtonLabel(
      normalizeDenoiseStatus({ psnrReady: false, ganReady: false, downloading: false }),
    ),
  ).toBe("下载 AI 模型");
  expect(
    formatDenoiseModelButtonLabel(
      normalizeDenoiseStatus({ psnrReady: false, ganReady: false, downloading: true, downloadProgressPct: 63.7 }),
    ),
  ).toBe("下载中 64%");
  expect(
    formatDenoiseModelButtonLabel(
      normalizeDenoiseStatus({ psnrReady: true, ganReady: false, downloading: false }),
    ),
  ).toBe("AI 就绪");
});

test("DenoiseStudioPanel opens via Tools menu at 1366x768 and 1024x600 with zero overflow and drives UI controls, DenoiseModelManagerDialog, and Settings page", async () => {
  for (const vp of [WIDE, NARROW]) {
    StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
    const app = await open("./App.tsx", {
      ...vp,
      modules: {
        "pitta-native": {
          "StateApi.selectionInfo": {
            index: 0,
            name: "kingfisher_iso6400.NEF",
            path: "/tmp/birds/kingfisher_iso6400.NEF",
            size: 24_000_000,
            rating: 4,
            flag: "pick",
            colorLabel: "none",
            isVideo: false,
          },
        },
      },
    } as any);
    await app.waitFor("id:app-root", { timeout: 5000 });

    // Open DenoiseStudioPanel via Tools -> AI 降噪工作台
    await app.press("id:menu-tools");
    await app.waitFor("id:menu-tools-popover", { timeout: 3000 });
    expect(app.shows("id:menu-denoise-studio")).toBe(true);
    await app.press("id:menu-denoise-studio");
    await app.waitFor("id:denoise-studio-panel", { timeout: 3000 });
    await app.wait(60);

    // Verify all 7 sections and required testIDs are mounted
    for (const id of [
      "denoise-open-models",
      "denoise-loupe-card",
      "denoise-loupe-zoom",
      "denoise-target-eye",
      "denoise-target-plumage",
      "denoise-target-bg",
      "denoise-compare-bar",
      "denoise-compare-split",
      "denoise-compare-after",
      "denoise-compare-before",
      "denoise-split-slider",
      "denoise-engine-bar",
      "denoise-engine-optical",
      "denoise-engine-scunet_psnr",
      "denoise-engine-scunet_gan",
      "denoise-presets",
      "denoise-preset-auto",
      "denoise-preset-forest_high_iso",
      "denoise-preset-bif_fast",
      "denoise-preset-waterfowl",
      "denoise-preset-extreme_night",
      "denoise-sliders",
      "denoise-slider-luminance",
      "denoise-slider-featherDetail",
      "denoise-slider-chroma",
      "denoise-slider-subjectMask",
      "denoise-slider-backgroundSmooth",
      "denoise-slider-microSharpen",
      "denoise-actions",
      "denoise-btn-apply",
      "denoise-btn-save-copy",
      "denoise-btn-clear",
      "denoise-btn-copy",
      "denoise-btn-paste",
      "denoise-btn-reset",
    ]) {
      expect(app.shows("id:" + id)).toBe(true);
    }

    expect(hasText(app, "kingfisher_iso6400.NEF")).toBe(true);
    expect(hasText(app, "RAW")).toBe(true);

    // Zero horizontal overflow inside right-dock panel at both 1366x768 and 1024x600
    const panelTree = app.layoutTree() as LayoutNode[];
    const panelNode = findLayoutNode(panelTree, "denoise-studio-panel");
    expect(panelNode).not.toBeNull();
    const pf = panelNode!.frame;
    expect(pf.x >= -0.5 && pf.x + pf.width <= vp.width + 0.5).toBe(true);
    const badPanelNodes = flattenLayout(panelNode!.children ?? []).filter(
      (n) =>
        !n.hidden &&
        !n.clipped &&
        n.frame.width > 0 &&
        (n.frame.x < pf.x - 1 || n.frame.x + n.frame.width > pf.x + pf.width + 1),
    );
    expect(badPanelNodes.map((n) => n.testID ?? n.type)).toEqual([]);

    // Loupe target & zoom toggle
    expect(hasText(app, "100%")).toBe(true);
    await app.press("id:denoise-target-plumage");
    await app.press("id:denoise-loupe-zoom");
    await app.wait(40);
    expect(hasText(app, "200%")).toBe(true);

    // Selecting DeepPRIME when PSNR model is not downloaded reveals inline download bar
    await app.press("id:denoise-engine-scunet_psnr");
    await app.waitFor("id:denoise-inline-download", { timeout: 2000 });
    expect(hasText(app, "未下载该 AI 模型 (77 MB)")).toBe(true);

    // Presets & 30ms debounced precision slider adjustment
    await app.press("id:denoise-preset-forest_high_iso");
    await app.wait(40);
    expect(hasText(app, "68")).toBe(true);

    await app.press("id:denoise-slider-luminance-plus");
    await app.wait(70);
    expect(hasText(app, "73")).toBe(true);

    // Compare bar split tick & mode switch
    await app.press("id:denoise-split-tick-25");
    await app.wait(40);
    expect(hasText(app, "卷帘位置 25%")).toBe(true);
    await app.press("id:denoise-compare-after");
    await app.wait(40);
    expect(app.shows("id:denoise-split-slider")).toBe(false);
    await app.press("id:denoise-compare-split");
    await app.wait(40);
    expect(app.shows("id:denoise-split-slider")).toBe(true);

    // Apply switches button label to 重新 AI 降噪, Clear restores 应用到主图
    await app.press("id:denoise-btn-apply");
    await app.wait(50);
    expect(hasText(app, "重新 AI 降噪")).toBe(true);
    await app.press("id:denoise-btn-clear");
    await app.wait(50);
    expect(hasText(app, "应用到主图")).toBe(true);

    // Open DenoiseModelManagerDialog & verify zero overflow at 1366x768 and 1024x600
    await app.press("id:denoise-open-models");
    await app.waitFor("id:denoise-model-dialog", { timeout: 3000 });
    expectDialogFitsViewport(app, "denoise-model-dialog", vp.width, vp.height);

    expect(hasText(app, "DeepPRIME 均衡 (SCUNet PSNR · 77 MB)")).toBe(true);
    expect(hasText(app, "DeepPRIME XD 羽丝 (SCUNet GAN · 77 MB)")).toBe(true);
    expect(app.shows("id:denoise-model-source-hf_mirror")).toBe(true);
    expect(app.shows("id:denoise-model-source-huggingface")).toBe(true);
    expect(app.shows("id:denoise-model-source-custom")).toBe(true);
    expect(app.shows("id:denoise-model-base-url")).toBe(true);
    expect(app.shows("id:denoise-download-psnr")).toBe(true);
    expect(app.shows("id:denoise-download-gan")).toBe(true);
    expect(app.shows("id:denoise-cancel-download")).toBe(true);
    expect(app.shows("id:denoise-remove-models")).toBe(true);

    await app.press("id:denoise-model-source-huggingface");
    await app.wait(50);
    expect(app.accessibility("id:denoise-model-source-huggingface")?.checked).toBe("true");

    await app.clear("id:denoise-model-base-url");
    await app.type("id:denoise-model-base-url", "https://mirror.example.org/scunet");
    await app.wait(50);
    expect(app.accessibility("id:denoise-model-source-custom")?.checked).toBe("true");

    await app.press("id:denoise-model-dialog-close");
    await app.waitFor("id:denoise-model-dialog", { state: "gone", timeout: 3000 });

    // Settings center renders both semantic-vlm and denoise-studio settings pages cleanly
    await app.keyboard.press("mod+,");
    await app.waitFor("id:settings-dialog", { timeout: 5000 });
    await app.press("id:settings-nav-recognition");
    await app.waitFor("id:settings-plugin-page-com.pitta.ext.denoise-studio", { timeout: 3000 });
    expect(app.shows("id:denoise-studio-settings")).toBe(true);
    expect(app.shows("id:semantic-vlm-settings")).toBe(true);
    await app.press("id:settings-dialog-close");
    await app.waitFor("id:settings-dialog", { state: "gone", timeout: 3000 });
  }
});

test("DenoiseStudioApi bridge helpers drive Loupe, recipe, ISO match, compare + shellUi signals, apply/cancel, copy/paste, saveCopy, and model download lifecycle", () => {
  const TINY_PNG =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const loupeCalls: Record<string, unknown>[] = [];
  const recipeCalls: Record<string, unknown>[] = [];
  const compareCalls: Record<string, unknown>[] = [];
  const downloadCalls: Record<string, unknown>[] = [];
  let savedCopies = 0;
  let copiedCount = 0;
  let pastedCount = 0;

  // Attach temporary shellUi optional signals to verify cross-worktree signal sync
  const shellBag = shellUi as unknown as Record<string, unknown>;
  const prevRev = shellBag.denoisePreviewRevision;
  const prevMode = shellBag.denoiseCompareMode;
  const prevSplit = shellBag.denoiseSplitRatio;
  const revSig = signal(0);
  const modeSig = signal<"split" | "after" | "before">("split");
  const splitSig = signal(0.5);
  shellBag.denoisePreviewRevision = revSig;
  shellBag.denoiseCompareMode = modeSig;
  shellBag.denoiseSplitRatio = splitSig;

  try {
    let mockState = {
      ok: true,
      hasPhoto: true,
      path: "/tmp/birds/owl_iso12800.NEF",
      fileName: "owl_iso12800.NEF",
      isNonImage: false,
      width: 6000,
      height: 4000,
      iso: 12800,
      shutter: "1/1000s",
      aperture: "f/4",
      isRaw: true,
      subjectCount: 1,
      hasFocusPoint: true,
      hasActivePreview: false,
      denoising: false,
      doneTiles: 0,
      totalTiles: 0,
      progressPct: 0,
      recipe: {
        engine: "optical",
        preset: "balanced",
        luminance: 55,
        featherDetail: 72,
        chroma: 68,
        subjectMask: 75,
        backgroundSmooth: 40,
        microSharpen: 25,
        compareMode: "split",
        splitRatio: 0.5,
      },
      compareMode: "split",
      splitRatio: 0.5,
      psnrReady: false,
      ganReady: false,
      externalPluginReady: false,
      downloading: false,
      downloadVariant: "psnr",
      downloadProgressPct: 0,
      downloadedBytes: 0,
      totalBytes: 76_900_000,
      currentFile: "",
      downloadError: "",
      sourcePreset: "hf_mirror",
      baseUrl: DENOISE_MODEL_PRESET_URLS.hf_mirror,
      modelDir: "/tmp/pitta.bundled.denoise-studio/models",
    };

    setDenoiseStudioBridgeForTest({
      status: () => ({ ...mockState, recipe: { ...mockState.recipe } }),
      renderLoupe: (req: unknown) => {
        const parsed = (typeof req === "string" ? JSON.parse(req) : req) as Record<string, unknown>;
        loupeCalls.push(parsed);
        return {
          ok: true,
          target: parsed.target ?? "eye_focus",
          zoom: parsed.zoom ?? 1,
          centerX: parsed.centerX ?? 0.5,
          centerY: parsed.centerY ?? 0.38,
          beforeDataUri: TINY_PNG,
          afterDataUri: TINY_PNG,
          splitDataUri: TINY_PNG,
        };
      },
      setRecipe: (req: unknown) => {
        const parsed = (typeof req === "string" ? JSON.parse(req) : req) as Record<string, unknown>;
        recipeCalls.push(parsed);
        mockState = { ...mockState, recipe: { ...mockState.recipe, ...(parsed as any) } };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      autoMatchIso: () => {
        mockState = {
          ...mockState,
          recipe: { ...mockState.recipe, preset: "forest_high_iso", luminance: 74, chroma: 84 },
        };
        return {
          status: { ...mockState, recipe: { ...mockState.recipe } },
          loupe: { ok: true, target: "eye_focus", zoom: 1, splitDataUri: TINY_PNG },
        };
      },
      applyPreview: () => {
        mockState = {
          ...mockState,
          hasActivePreview: true,
          denoising: true,
          doneTiles: 3,
          totalTiles: 12,
          progressPct: 25,
        };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      cancelDenoise: () => {
        mockState = { ...mockState, denoising: false, doneTiles: 0, totalTiles: 0 };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      setCompare: (req: unknown) => {
        const parsed = (typeof req === "string" ? JSON.parse(req) : req) as {
          compareMode?: string;
          splitRatio?: number;
        };
        compareCalls.push(parsed as Record<string, unknown>);
        mockState = {
          ...mockState,
          compareMode: (parsed.compareMode as any) ?? mockState.compareMode,
          splitRatio: typeof parsed.splitRatio === "number" ? parsed.splitRatio : mockState.splitRatio,
        };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      clearPreview: () => {
        mockState = { ...mockState, hasActivePreview: false };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      saveCopy: () => {
        savedCopies += 1;
        return { ok: true, path: "/tmp/birds/owl_iso12800_denoised.jpg", fileName: "owl_iso12800_denoised.jpg" };
      },
      copyRecipe: () => {
        copiedCount += 1;
        return { ok: true };
      },
      pasteRecipe: () => {
        pastedCount += 1;
        return { ok: true, status: { ...mockState, recipe: { ...mockState.recipe } } };
      },
      configureModel: (req: unknown) => {
        const parsed = (typeof req === "string" ? JSON.parse(req) : req) as Record<string, unknown>;
        const preset = (parsed.sourcePreset as string) ?? mockState.sourcePreset;
        const url =
          typeof parsed.baseUrl === "string"
            ? parsed.baseUrl
            : preset === "huggingface"
              ? DENOISE_MODEL_PRESET_URLS.huggingface
              : DENOISE_MODEL_PRESET_URLS.hf_mirror;
        mockState = { ...mockState, sourcePreset: preset, baseUrl: url };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      startModelDownload: (req: unknown) => {
        const parsed = (typeof req === "string" ? JSON.parse(req) : req) as Record<string, unknown>;
        downloadCalls.push(parsed);
        mockState = {
          ...mockState,
          downloading: true,
          downloadVariant: (parsed.variant as string) === "gan" ? "gan" : "psnr",
          downloadProgressPct: 50,
        };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      cancelModelDownload: () => {
        mockState = { ...mockState, downloading: false, downloadProgressPct: 0 };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
      removeModels: () => {
        mockState = { ...mockState, psnrReady: false, ganReady: false };
        return { ...mockState, recipe: { ...mockState.recipe } };
      },
    });

    const st0 = refreshDenoiseStatus();
    expect(st0.fileName).toBe("owl_iso12800.NEF");
    expect(st0.iso).toBe(12800);

    const loupeRes = renderDenoiseLoupe({ target: "background", zoom: 2 });
    expect(loupeRes.target).toBe("background");
    expect(loupeRes.zoom).toBe(2);
    expect(loupeCalls.length).toBe(1);

    updateDenoiseRecipe({ luminance: 80, featherDetail: 85 });
    expect(denoiseLiveStatus().recipe.luminance).toBe(80);
    expect(recipeCalls.length).toBe(1);

    autoMatchDenoiseIso();
    expect(denoiseLiveStatus().recipe.luminance).toBe(74);

    setDenoiseCompare("split", 0.75);
    expect(compareCalls).toContainEqual({ compareMode: "split", splitRatio: 0.75 });
    expect(modeSig()).toBe("split");
    expect(splitSig()).toBe(0.75);
    expect(revSig()).toBeGreaterThan(0);

    const revBeforeApply = revSig();
    const applied = triggerApplyDenoisePreview();
    expect(applied.denoising).toBe(true);
    expect(applied.doneTiles).toBe(3);
    expect(applied.totalTiles).toBe(12);
    expect(revSig()).toBeGreaterThan(revBeforeApply);

    const cancelledApply = cancelDenoisePreviewTask();
    expect(cancelledApply.denoising).toBe(false);

    expect(copyDenoiseRecipe()).toBe(true);
    expect(pasteDenoiseRecipe()).toBe(true);
    expect(copiedCount).toBe(1);
    expect(pastedCount).toBe(1);

    const saved = saveDenoisedCopy();
    expect(saved.ok).toBe(true);
    expect(saved.fileName).toBe("owl_iso12800_denoised.jpg");
    expect(savedCopies).toBe(1);

    const cleared = clearDenoisePreview();
    expect(cleared.hasActivePreview).toBe(false);

    configureDenoiseModel({ sourcePreset: "huggingface" });
    expect(denoiseLiveStatus().sourcePreset).toBe("huggingface");
    expect(denoiseLiveStatus().baseUrl).toBe(DENOISE_MODEL_PRESET_URLS.huggingface);

    const dl = startDenoiseModelDownload({ variant: "gan" });
    expect(dl.downloading).toBe(true);
    expect(dl.downloadVariant).toBe("gan");
    expect(downloadCalls.length).toBe(1);
    expect(formatDenoiseModelButtonLabel(dl)).toBe("下载中 50%");

    expect(cancelDenoiseModelDownload().downloading).toBe(false);
    expect(removeDenoiseModels().psnrReady).toBe(false);
  } finally {
    shellBag.denoisePreviewRevision = prevRev;
    shellBag.denoiseCompareMode = prevMode;
    shellBag.denoiseSplitRatio = prevSplit;
  }
});
