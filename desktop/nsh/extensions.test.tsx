// 官方 5 个 nsh 扩展包激活契约与 PluginApi 联动回归测试。
import { expect, test } from "nsh/test";
import { PluginApi } from "pitta-native";
import activateWorkbench, {
  LEGACY_ID as WORKBENCH_LEGACY_ID,
  PLUGIN_ID as WORKBENCH_ID,
  type PittaActionDescriptor,
  type PittaDialogDescriptor,
  type PittaHostApi,
  type PittaPanelDescriptor,
} from "./extensions-src/com.pitta.ext.recognition-workbench/src/index";
import activateMultimodal, {
  LEGACY_ID as MULTIMODAL_LEGACY_ID,
  PLUGIN_ID as MULTIMODAL_ID,
} from "./extensions-src/com.pitta.ext.multimodal-media/src/index";
import activateAtlas, {
  LEGACY_ID as ATLAS_LEGACY_ID,
  PLUGIN_ID as ATLAS_ID,
} from "./extensions-src/com.pitta.ext.birding-atlas/src/index";
import activateFootprint, {
  LEGACY_ID as FOOTPRINT_LEGACY_ID,
  PLUGIN_ID as FOOTPRINT_ID,
} from "./extensions-src/com.pitta.ext.footprint-map/src/index";
import activateWorkers, {
  PROCESS_ONLY_PLUGINS,
  resolveWorkerImageSrc,
  WORKER_EXTENSION_PLUGINS,
} from "./extensions-src/com.pitta.ext.official-workers/src/index";

function createMockHostApi() {
  const panels: PittaPanelDescriptor[] = [];
  const actions: PittaActionDescriptor[] = [];
  const dialogs: PittaDialogDescriptor[] = [];
  const legacyPanels: unknown[] = [];
  const notifications: Array<{ message: string; isError?: boolean }> = [];
  const openedViews: string[] = [];
  const openedToolWindows: Array<{ slotId: string; placement?: string }> = [];
  const openedDialogs: Array<{ dialogId: string; pluginId?: string }> = [];
  let closedDialogs = 0;

  const api: PittaHostApi = {
    version: "pitta-host-1.0",
    apiVersion: "1.0",
    snapshot: () => ({ total: 0, itemCount: 0, selectedCount: 0, revision: 1 }),
    shell: () => ({ view: "grid", total: 0, selected: 0 }),
    dispatch: (commandJson: string) => ({ ok: true, commandJson }),
    notify: (message: string, isError?: boolean) => {
      notifications.push({ message, isError });
    },
    openCenterView: (viewId: string) => {
      openedViews.push(viewId);
    },
    openToolWindow: (slotId: string, placement?: string) => {
      openedToolWindows.push({ slotId, placement });
    },
    openDialog: (dialogId: string, pluginId?: string) => {
      openedDialogs.push({ dialogId, pluginId });
    },
    closeDialog: () => {
      closedDialogs += 1;
    },
    register: (panel) => {
      legacyPanels.push(panel);
    },
    registerPanel: (panel) => {
      panels.push(panel);
    },
    registerAction: (action) => {
      actions.push(action);
    },
    registerDialog: (dialog) => {
      dialogs.push(dialog);
    },
  };

  return {
    api,
    panels,
    actions,
    dialogs,
    legacyPanels,
    notifications,
    openedViews,
    openedToolWindows,
    openedDialogs,
    closedDialogs: () => closedDialogs,
  };
}

test("recognition-workbench registers 5 UI slots, 2 dialogs, and actions wired to PluginApi", () => {
  const host = createMockHostApi();
  activateWorkbench(host.api);

  expect(WORKBENCH_ID).toBe("com.pitta.ext.recognition-workbench");
  expect(WORKBENCH_LEGACY_ID).toBe("pitta.recognition.workbench");

  const slotIds = host.panels.map((p) => p.slotId).sort();
  expect(slotIds).toEqual([
    "recognition_card",
    "recognition_settings",
    "recognition_status",
    "recognize_options",
    "subject_review",
  ]);
  for (const panel of host.panels) {
    expect(panel.pluginId).toBe(WORKBENCH_ID);
    expect(panel.legacyId).toBe(WORKBENCH_LEGACY_ID);
    expect(panel.visibleWhen).toBe("has_extension:recognize.*");
  }

  expect(host.panels.find((p) => p.slotId === "subject_review")?.kind).toBe("tool_window");
  expect(host.panels.find((p) => p.slotId === "subject_review")?.placement).toBe("right");
  expect(host.panels.find((p) => p.slotId === "recognition_card")?.kind).toBe("inspector_section");
  expect(host.panels.find((p) => p.slotId === "recognition_settings")?.kind).toBe("settings_page");
  expect(host.panels.find((p) => p.slotId === "recognition_status")?.kind).toBe("status_widget");
  expect(host.panels.find((p) => p.slotId === "recognize_options")?.kind).toBe("popover");

  expect(host.dialogs.map((d) => d.slotId).sort()).toEqual(["quick_identify", "species_correct"]);
  expect(host.actions.length).toBeGreaterThanOrEqual(10);

  // Trigger workbench actions to exercise PluginApi.recognitionState / catalogSearch / quickIdentify.
  host.actions.find((a) => a.id === "recognize_main")!.run();
  host.actions.find((a) => a.id === "status_review_queue")!.run();
  host.actions.find((a) => a.id === "cmd_open_review")!.run();
  host.actions.find((a) => a.id === "cmd_quick_identify")!.run();
  host.actions.find((a) => a.id === "cmd_correct_species")!.run();

  expect(host.notifications.length).toBeGreaterThanOrEqual(2);
  expect(host.openedToolWindows).toEqual([{ slotId: "subject_review", placement: "right" }]);
  expect(host.openedDialogs).toEqual([
    { dialogId: "quick_identify", pluginId: WORKBENCH_ID },
    { dialogId: "species_correct", pluginId: WORKBENCH_ID },
  ]);

  // Verify underlying native PluginApi endpoints are callable and return structured results.
  const recState = PluginApi.recognitionState() as { subjectCount?: number; needsReviewCount?: number };
  expect(typeof recState.subjectCount).toBe("number");
  expect(typeof recState.needsReviewCount).toBe("number");

  const catalog = PluginApi.catalogSearch("白鹭", 5) as { items?: Array<{ cnName: string }> };
  expect(Array.isArray(catalog.items)).toBe(true);
  expect(catalog.items!.length).toBeGreaterThan(0);

  const mutated = PluginApi.mutateSubject(JSON.stringify({ action: "confirm", subjectIndex: 0 })) as { action?: string };
  expect(mutated.action).toBe("confirm");

  const quick = PluginApi.quickIdentify(JSON.stringify({ path: "test.jpg" })) as { status?: string };
  expect(typeof quick.status).toBe("string");
});

test("multimodal-media registers media_info, audio_spectrogram, and open action", () => {
  const host = createMockHostApi();
  activateMultimodal(host.api);

  expect(MULTIMODAL_ID).toBe("com.pitta.ext.multimodal-media");
  expect(MULTIMODAL_LEGACY_ID).toBe("pitta.bundled.multimodal-media");
  expect(host.panels.map((p) => p.slotId).sort()).toEqual(["audio_spectrogram", "media_info"]);
  expect(host.panels.find((p) => p.slotId === "media_info")?.kind).toBe("inspector_section");
  expect(host.panels.find((p) => p.slotId === "audio_spectrogram")?.kind).toBe("tool_window");
  expect(host.panels.find((p) => p.slotId === "audio_spectrogram")?.placement).toBe("bottom");

  const openAct = host.actions.find((a) => a.id === "view.open_audio_spectrogram");
  expect(openAct).toBeDefined();
  openAct!.run();
  expect(host.openedToolWindows).toEqual([{ slotId: "audio_spectrogram", placement: "bottom" }]);
});

test("birding-atlas registers species_atlas center view, settings panel, and action", () => {
  const host = createMockHostApi();
  activateAtlas(host.api);

  expect(ATLAS_ID).toBe("com.pitta.ext.birding-atlas");
  expect(ATLAS_LEGACY_ID).toBe("pitta.bundled.birding-atlas");
  expect(host.panels.map((p) => p.slotId).sort()).toEqual(["atlas_settings", "species_atlas"]);
  expect(host.panels.find((p) => p.slotId === "species_atlas")?.kind).toBe("center_view");
  expect(host.panels.find((p) => p.slotId === "atlas_settings")?.kind).toBe("settings_page");

  host.actions.find((a) => a.id === "view.open_atlas")!.run();
  expect(host.openedViews).toEqual(["species_atlas"]);
});

test("footprint-map registers map center view, settings panel, and action", () => {
  const host = createMockHostApi();
  activateFootprint(host.api);

  expect(FOOTPRINT_ID).toBe("com.pitta.ext.footprint-map");
  expect(FOOTPRINT_LEGACY_ID).toBe("pitta.bundled.footprint-map");
  expect(host.panels.map((p) => p.slotId).sort()).toEqual(["footprint_settings", "map"]);
  expect(host.panels.find((p) => p.slotId === "map")?.kind).toBe("center_view");
  expect(host.panels.find((p) => p.slotId === "footprint_settings")?.kind).toBe("settings_page");

  host.actions.find((a) => a.id === "view.open_map")!.run();
  expect(host.openedViews).toEqual(["map"]);
});

test("official-workers covers 6 general worker plugins and lists 5 process-only plugins", () => {
  const host = createMockHostApi();
  activateWorkers(host.api);

  expect(WORKER_EXTENSION_PLUGINS.length).toBe(6);
  expect(WORKER_EXTENSION_PLUGINS.map((w) => w.pluginId)).toEqual([
    "com.pitta.ext.archive-ingest",
    "com.pitta.ext.export-studio",
    "com.pitta.ext.xmp-interop",
    "com.pitta.ext.duplicates",
    "com.pitta.ext.nest-sync",
    "com.pitta.ext.smart-cull",
  ]);
  expect(PROCESS_ONLY_PLUGINS).toEqual([
    "pitta.detector.general",
    "pitta.detector.bird",
    "pitta.classifier.bioclip25",
    "pitta.classifier.birdtrace",
    "pitta.enhance.scunet-psnr",
  ]);

  const registeredPlugins = new Set([
    ...host.panels.map((p) => p.pluginId),
    ...host.dialogs.map((d) => d.pluginId),
    ...host.actions.map((a) => a.pluginId),
  ]);
  for (const w of WORKER_EXTENSION_PLUGINS) {
    expect(registeredPlugins.has(w.pluginId)).toBe(true);
  }
  expect(registeredPlugins.has("com.pitta.ext.birding-records")).toBe(false);
  expect(registeredPlugins.has("com.pitta.ext.ebird-sync")).toBe(false);
  expect(registeredPlugins.has("com.pitta.ext.birdreport-sync")).toBe(false);
  expect(registeredPlugins.has("com.pitta.ext.bird-pose-tagger")).toBe(false);

  // RAW 缩略图与插件静态资源一律经 PluginApi.resolveImageSource 解析，失败或未解析时返回 null 占位，绝不透传裸路径
  expect(
    resolveWorkerImageSrc(
      { kind: "photo_thumbnail", rel_path: "2026/P1095868.RW2" },
      "com.pitta.ext.duplicates",
      () => ({ ok: false }),
    ),
  ).toBeNull();
  expect(
    resolveWorkerImageSrc(
      { kind: "photo_thumbnail", rel_path: "2026/P1095868.RW2" },
      "com.pitta.ext.duplicates",
      (_pid, kind, rel) => ({ ok: true, src: "/cache/thumb/" + kind + ":" + rel + ".jpg" }),
    ),
  ).toBe("/cache/thumb/photo_thumbnail:2026/P1095868.RW2.jpg");
});
