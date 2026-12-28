// Worker 协同插件与多模态媒体冒烟（对应 GPUI duplicates_smoke.rs + smart_cull_smoke.rs + multimodal_smoke.rs）：
// 覆盖：official-workers 与 multimodal-media 激活、5 个 PROCESS_ONLY_PLUGINS 清单、
// duplicates / smart-cull / media_info / audio_spectrogram 槽位渲染、
// Notify / OpenDialog / CloseDialog / SetMarks 宿主副作用与权限守卫。
import { afterAll, expect, open, test } from "nsh/test";
import { PluginApi, StateApi, TaskApi } from "pitta-native";
import activateWorkers, {
  PROCESS_ONLY_PLUGINS,
  SUITE_EXTENSION_ID,
  WORKER_EXTENSION_PLUGINS,
} from "./extensions-src/com.pitta.ext.official-workers/src/index";
import activateMultimodal, {
  LEGACY_ID as MULTIMODAL_LEGACY_ID,
  PLUGIN_ID as MULTIMODAL_ID,
} from "./extensions-src/com.pitta.ext.multimodal-media/src/index";
import {
  activateBuiltinPlugins,
  createHostApi,
  extensionRegistry,
  resetExtensionRegistry,
} from "./src/shell/plugins";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
const FIXTURE_DIR = "../docs/prototypes/open-import-assets";

afterAll(() => {
  resetExtensionRegistry();
  StateApi.dispatch(JSON.stringify({ kind: "CloseDialog" }));
  TaskApi.closeDirectory();
  PluginApi.resetCircuit("com.pitta.ext.ebird-sync", "ebird");
  PluginApi.resetCircuit("com.pitta.ext.birdreport-sync", "birdreport");
  PluginApi.resetCircuit("com.pitta.ext.bird-pose-tagger", "pose_in_flight");
});

test("official-workers and multimodal-media activate cleanly with 5 PROCESS_ONLY_PLUGINS", () => {
  resetExtensionRegistry();
  const openedViews: string[] = [];
  const openedToolWindows: Array<{ slotId: string; placement?: string }> = [];
  const openedDialogs: Array<{ dialogId: string; pluginId?: string }> = [];
  const notifications: string[] = [];

  const api = createHostApi({
    snapshot: () => StateApi.snapshot(),
    shell: () => StateApi.shell(),
    dispatch: (cmd) => StateApi.dispatch(cmd),
    notify: (msg) => notifications.push(msg),
    openCenterView: (v) => openedViews.push(v),
    openToolWindow: (s, p) => openedToolWindows.push({ slotId: s, placement: p }),
    openDialog: (d, pid) => openedDialogs.push({ dialogId: d, pluginId: pid }),
    closeDialog: () => {},
  });

  activateWorkers(api);
  activateMultimodal(api);

  expect(SUITE_EXTENSION_ID).toBe("com.pitta.ext.official-workers");
  expect(WORKER_EXTENSION_PLUGINS.length).toBe(6);
  expect(PROCESS_ONLY_PLUGINS).toEqual([
    "pitta.detector.general",
    "pitta.detector.bird",
    "pitta.classifier.bioclip25",
    "pitta.classifier.birdtrace",
    "pitta.enhance.scunet-psnr",
  ]);
  expect(MULTIMODAL_ID).toBe("com.pitta.ext.multimodal-media");
  expect(MULTIMODAL_LEGACY_ID).toBe("pitta.bundled.multimodal-media");

  const reg = extensionRegistry();
  expect(reg.errors).toEqual([]);

  // 确认关键协同对话框与多模态面板均已注册
  expect(reg.dialogs.some((d) => d.pluginId === "com.pitta.ext.duplicates" && d.slotId === "duplicates.dialog")).toBe(true);
  expect(reg.dialogs.some((d) => d.pluginId === "com.pitta.ext.smart-cull" && d.slotId === "cull.dialog")).toBe(true);
  expect(reg.panels.some((p) => p.pluginId === MULTIMODAL_ID && p.slotId === "media_info" && p.kind === "inspector_section")).toBe(true);
  expect(reg.panels.some((p) => p.pluginId === MULTIMODAL_ID && p.slotId === "audio_spectrogram" && p.placement === "bottom")).toBe(true);

  // 触发动作验证宿主回调
  reg.actions.find((a) => a.id === "inspection.find_duplicates")!.run();
  reg.actions.find((a) => a.id === "cull.auto_cull")!.run();
  reg.actions.find((a) => a.id === "view.open_audio_spectrogram")!.run();
  expect(openedDialogs).toEqual([
    { dialogId: "duplicates.dialog", pluginId: "com.pitta.ext.duplicates" },
    { dialogId: "cull.dialog", pluginId: "com.pitta.ext.smart-cull" },
  ]);
  expect(openedToolWindows).toEqual([{ slotId: "audio_spectrogram", placement: "bottom" }]);
});

test("PluginApi.renderSlot serves duplicates, smart-cull, media_info and audio_spectrogram trees", () => {
  const cases: Array<{ pluginId: string; slotId: string; expectedType: string }> = [
    { pluginId: "com.pitta.ext.duplicates", slotId: "duplicates.dialog", expectedType: "card" },
    { pluginId: "com.pitta.ext.smart-cull", slotId: "cull.dialog", expectedType: "card" },
    { pluginId: "com.pitta.ext.multimodal-media", slotId: "media_info", expectedType: "section" },
    { pluginId: "com.pitta.ext.multimodal-media", slotId: "audio_spectrogram", expectedType: "v_stack" },
  ];
  for (const c of cases) {
    const res = PluginApi.renderSlot(c.pluginId, c.slotId) as {
      ok: boolean;
      node?: { type: string };
      permissions?: string[];
    };
    expect(res.ok).toBe(true);
    expect(res.node?.type).toBe(c.expectedType);
    expect(Array.isArray(res.permissions)).toBe(true);
  }
});

test("PluginModalDialog renders worker duplicates.dialog and multimodal audio_spectrogram slots", async () => {
  const dupApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.duplicates", slotId: "duplicates.dialog" },
        },
      },
    },
  } as any);
  await dupApp.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  expect(dupApp.texts().some((t: string) => t.includes("近重复照片检测"))).toBe(true);

  const audioApp = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.multimodal-media", slotId: "audio_spectrogram" },
        },
      },
    },
  } as any);
  await audioApp.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  expect(audioApp.texts().some((t: string) => t.includes("声纹与媒体"))).toBe(true);
  expect(audioApp.texts().some((t: string) => t.includes("识别鸟鸣"))).toBe(true);
});

test("PluginApi.dispatchEvent applies Notify, OpenDialog, CloseDialog and SetMarks effects under PermissionGuard", () => {
  // Notify
  const notifyRes = PluginApi.dispatchEvent(
    "com.pitta.ext.multimodal-media",
    "audio_spectrogram",
    JSON.stringify({ type: "click", id: "audio_recognize" }),
  ) as { ok: boolean; effects: Array<{ type: string; message?: string }> };
  expect(notifyRes.ok).toBe(true);
  expect(notifyRes.effects.some((e) => e.type === "notify")).toBe(true);
  const afterNotify = StateApi.shell() as { statusMessage?: string | null };
  expect(afterNotify.statusMessage).toContain("鸟鸣声纹分析");

  // OpenDialog -> settings（使用走内置 effects_for_event 的通用协同插件验证权限守卫与宿主副作用）
  const openRes = PluginApi.dispatchEvent(
    "com.pitta.ext.smart-cull",
    "cull.dialog",
    JSON.stringify({ type: "click", id: "open_settings" }),
  ) as { ok: boolean; effects: Array<{ type: string; dialog_id?: string }> };
  expect(openRes.ok).toBe(true);
  expect(openRes.effects.some((e) => e.type === "open_dialog" && e.dialog_id === "settings")).toBe(true);
  expect((StateApi.shell() as { activeDialog?: { kind?: string } | null }).activeDialog?.kind).toBe("settings");

  // CloseDialog
  const closeRes = PluginApi.dispatchEvent(
    "com.pitta.ext.smart-cull",
    "cull.dialog",
    JSON.stringify({ type: "click", id: "close" }),
  ) as { ok: boolean; effects: Array<{ type: string }> };
  expect(closeRes.ok).toBe(true);
  expect(closeRes.effects.some((e) => e.type === "close_dialog")).toBe(true);
  expect((StateApi.shell() as { activeDialog?: unknown }).activeDialog).toBeNull();

  // SetMarks 允许：smart-cull 拥有 photo.write_metadata
  const markOk = PluginApi.dispatchEvent(
    "com.pitta.ext.smart-cull",
    "cull.dialog",
    JSON.stringify({ type: "click", id: "mark_pick" }),
  ) as { ok: boolean; effects: Array<{ type: string; flag?: string }> };
  expect(markOk.ok).toBe(true);
  expect(markOk.effects.some((e) => e.type === "set_marks" && e.flag === "pick")).toBe(true);

  const rateOk = PluginApi.dispatchEvent(
    "com.pitta.ext.smart-cull",
    "cull.dialog",
    JSON.stringify({ type: "click", id: "rate_five" }),
  ) as { ok: boolean; effects: Array<{ type: string; rating?: number }> };
  expect(rateOk.ok).toBe(true);
  expect(rateOk.effects.some((e) => e.type === "set_marks" && e.rating === 5)).toBe(true);

  // SetMarks 拒绝：duplicates 只有 photo.read + photo.delete，没有 photo.write_metadata
  const markDenied = PluginApi.dispatchEvent(
    "com.pitta.ext.duplicates",
    "duplicates.dialog",
    JSON.stringify({ type: "click", id: "mark_pick" }),
  ) as { ok: boolean; permissionDenied?: boolean };
  expect(markDenied.ok).toBe(false);
  expect(markDenied.permissionDenied).toBe(true);

  // TrashPaths 允许：duplicates 拥有 photo.delete（需先打开只读目录以通过 P0-2 current_dir 校验）；smart-cull 无 photo.delete 必须拒绝
  const opened = TaskApi.openDirectory(JSON.stringify({ path: FIXTURE_DIR, recursive: false })) as { ok?: boolean };
  expect(opened.ok).toBe(true);
  const trashOk = PluginApi.dispatchEvent(
    "com.pitta.ext.duplicates",
    "duplicates.dialog",
    JSON.stringify({ type: "click", id: "trash_selected" }),
  ) as { ok: boolean; effects: Array<{ type: string }> };
  expect(trashOk.ok).toBe(true);
  expect(trashOk.effects.some((e) => e.type === "trash_paths")).toBe(true);
  TaskApi.closeDirectory();

  const trashDenied = PluginApi.dispatchEvent(
    "com.pitta.ext.smart-cull",
    "cull.dialog",
    JSON.stringify({ type: "click", id: "trash_selected" }),
  ) as { ok: boolean; permissionDenied?: boolean };
  expect(trashDenied.ok).toBe(false);
  expect(trashDenied.permissionDenied).toBe(true);
});

test("builtin birding plugins dispatchEvent actions emit valid native UiEvent payloads without tripping circuit", () => {
  resetExtensionRegistry();
  const notifications: string[] = [];
  const api = createHostApi({
    snapshot: () => StateApi.snapshot(),
    shell: () => StateApi.shell(),
    dispatch: (cmd) => StateApi.dispatch(cmd),
    notify: (msg) => notifications.push(msg),
    openCenterView: () => {},
    openToolWindow: () => {},
    openDialog: () => {},
    closeDialog: () => {},
  });
  activateBuiltinPlugins(api);

  const reg = extensionRegistry();
  // 连续触发 3 次，确认不会因 UiEvent 反序列化失败而触发熔断器
  for (let i = 0; i < 3; i++) {
    reg.actions.find((a) => a.id === "ebird.sync_now")!.run();
    reg.actions.find((a) => a.id === "birdreport.sync_now")!.run();
    reg.actions.find((a) => a.id === "pose.filter_in_flight")!.run();
  }
  expect(reg.errors).toEqual([]);
  expect(notifications.length).toBe(9);

  // 确认三个槽位仍可正常渲染且未进入熔断态
  for (const [pluginId, slotId] of [
    ["com.pitta.ext.ebird-sync", "ebird"],
    ["com.pitta.ext.birdreport-sync", "birdreport"],
    ["com.pitta.ext.bird-pose-tagger", "pose_in_flight"],
  ] as const) {
    const rendered = PluginApi.renderSlot(pluginId, slotId) as { ok: boolean; circuitOpen?: boolean };
    expect(rendered.ok).toBe(true);
    expect(rendered.circuitOpen ?? false).toBe(false);
  }
});
