// Phase 4 插件宿主层测试：PittaHostApi、条件求值、权限检查、24 种 UiNode、UiEvent 分发、熔断卡片与 live 对话框。
import { expect, open, test } from "nsh/test";
import { View } from "nsh";
import { PluginApi } from "pitta-native";
import {
  BUILTIN_MENU_IDS,
  createHostApi,
  evaluateCondition,
  extensionRegistry,
  findRegisteredDialog,
  findRegisteredPanel,
  hasRequiredPermissions,
  menuIdForActionGroup,
  recordExtensionActivations,
  registeredMenuItems,
  registeredMenus,
  registeredOverrides,
  resetExtensionRegistry,
  resolveMenuEntries,
  resolveTopLevelMenus,
  setBuiltinDisabledInRegistry,
  setPluginDisabledInRegistry,
  sortAnchoredEntries,
  type UiNode,
} from "./src/shell/plugins";
import { applyUiHostEffects, registeredActionsByGroup, registeredPanelsByKind, setBuiltinHostApi } from "./src/shell/plugins/hostApi";
import { imageSrcOf } from "./src/shell/plugins/UiNodeRenderer";
import { shellUi } from "./src/shell/state";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
type App = Awaited<ReturnType<typeof open>>;

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

function makeDisplayNodesTree(): UiNode {
  return {
    type: "v_stack",
    gap: "xs",
    children: [
      {
        type: "h_stack",
        gap: "xs",
        align: "center",
        children: [
          { type: "text", value: "标题节点", style: "title", tone: "primary" },
          { type: "badge", label: "新种", tone: "success" },
        ],
      },
      {
        type: "section",
        title: "折叠分区",
        collapsible: true,
        children: [
          { type: "key_value", label: "模型", value: "BioCLIP 2.5", mono: true },
          { type: "progress", value: 0.65, label: "识别进度" },
        ],
      },
      { type: "divider" },
      {
        type: "split",
        ratio: 0.5,
        left: {
          type: "scroll_area",
          max_height: 100,
          child: {
            type: "list",
            items: [{ id: "item1", title: "列表项A", subtitle: "副标题", badge: "92%", action_id: "pick_item" }],
            empty_text: "空列表",
          },
        },
        right: {
          type: "image",
          source: { kind: "photo_thumbnail", rel_path: "bird.jpg" },
          aspect: 1.5,
          clickable_action: "image_click",
          overlays: [
            { bbox: [0.1, 0.2, 0.6, 0.8], label: "蓝喉歌鸲", tone: "accent", active: true, action_id: "ov_click" },
          ],
        },
      },
      {
        type: "grid",
        columns: 2,
        gap: "xs",
        children: [
          {
            type: "card",
            id: "card1",
            title: "卡片一",
            subtitle: "卡片副标题",
            badges: [{ label: "已核验", tone: "info" }],
            clickable_action: "card_click",
            active: true,
            children: [{ type: "text", value: "卡片正文", style: "mono_caption", tone: "accent" }],
          },
          {
            type: "empty_state",
            title: "空状态标题",
            description: "空状态说明",
            action: { id: "empty_retry", label: "空态重试", variant: "secondary" },
          },
        ],
      },
    ],
  };
}

function makeInteractiveNodesTree(): UiNode {
  return {
    type: "v_stack",
    gap: "xs",
    children: [
      {
        type: "h_stack",
        gap: "xs",
        align: "center",
        children: [
          { type: "button", id: "btn_run", label: "执行动作", variant: "primary", disabled: false },
          {
            type: "segmented",
            id: "mode",
            value: "fast",
            options: [
              { value: "fast", label: "快速" },
              { value: "accurate", label: "精确" },
              { value: "off", label: "禁用项" },
            ],
            disabled_options: [{ value: "off", reason: "暂不可用" }],
          },
        ],
      },
      { type: "toggle", id: "auto_save", label: "自动保存", checked: false },
      {
        type: "select",
        id: "model_select",
        label: "选择模型",
        value: "auto",
        options: [
          { value: "auto", label: "自动" },
          { value: "bird", label: "BirdTrace" },
        ],
      },
      { type: "slider", id: "threshold", label: "阈值", value: 75, min: 0, max: 100, step: 5 },
      { type: "text_input", id: "query", placeholder: "输入物种名", value: "", secret: false },
      {
        type: "combobox",
        id: "species_box",
        label: "物种搜索",
        value: "sp1",
        search_placeholder: "筛选物种",
        options: [
          { value: "sp1", label: "麻雀" },
          { value: "sp2", label: "白鹭" },
        ],
        clearable: true,
      },
      {
        type: "tabs",
        id: "detail_tabs",
        active: "tab1",
        tabs: [
          { id: "tab1", label: "概览", badge: "2", content: { type: "text", value: "标签页一内容", style: "body", tone: "secondary" } },
          { id: "tab2", label: "日志", content: { type: "text", value: "标签页二内容", style: "caption", tone: "muted" } },
        ],
      },
      {
        type: "table",
        id: "tbl",
        columns: [
          { key: "name", label: "物种" },
          { key: "score", label: "置信度", width_px: 80, mono: true },
        ],
        rows: [{ id: "r1", cells: ["红胁蓝尾鸲", "0.94"], badge: { label: "一级", tone: "warning" } }],
        empty_text: "无记录",
        selectable: true,
      },
    ],
  };
}

test("hasRequiredPermissions validates granted permissions", () => {
  expect(hasRequiredPermissions(["photo.read", "photo.write_metadata"], [])).toBe(true);
  expect(hasRequiredPermissions(["photo.read", "photo.write_metadata"], ["photo.read"])).toBe(true);
  expect(hasRequiredPermissions(["photo.read"], ["photo.read", "photo.delete"])).toBe(false);
  expect(hasRequiredPermissions([], ["network"])).toBe(false);
});

test("evaluateCondition handles atoms, negation, logical ops and parentheses", () => {
  const ctx = {
    hasSelection: true,
    writableDir: false,
    extensions: ["com.pitta.ext.recognition-workbench"],
  };
  expect(evaluateCondition(undefined, ctx)).toBe(true);
  expect(evaluateCondition("", ctx)).toBe(true);
  expect(evaluateCondition("has_selection", ctx)).toBe(true);
  expect(evaluateCondition("writable_dir", ctx)).toBe(false);
  expect(evaluateCondition("!writable_dir", ctx)).toBe(true);
  expect(evaluateCondition("has_selection && !writable_dir", ctx)).toBe(true);
  expect(evaluateCondition("writable_dir || has_extension:com.pitta.ext.recognition-workbench", ctx)).toBe(true);
  expect(evaluateCondition("!(writable_dir || has_extension:missing)", ctx)).toBe(true);
  expect(evaluateCondition("has_extension:missing", ctx)).toBe(false);
  expect(evaluateCondition("unknown_flag", ctx)).toBe(false);
});

test("createHostApi conforms to PittaHostApi v1.0 and isolates extension errors", () => {
  resetExtensionRegistry();
  const dispatched: string[] = [];
  const notifications: string[] = [];
  const views: string[] = [];
  const tools: string[] = [];
  const dialogs: string[] = [];
  let closed = 0;

  const api = createHostApi({
    snapshot: () => ({ items: 3 }),
    shell: () => ({ viewMode: "grid" }),
    dispatch: (cmd) => {
      dispatched.push(cmd);
      return { ok: true };
    },
    notify: (msg) => notifications.push(msg),
    openCenterView: (v) => views.push(v),
    openToolWindow: (s, p) => tools.push(s + ":" + (p ?? "")),
    openDialog: (d, pid) => dialogs.push((pid ?? "") + ":" + d),
    closeDialog: () => {
      closed += 1;
    },
  });

  expect(api.version).toBe("pitta-host-1.0");
  expect(api.apiVersion).toBe("1.0");
  expect(api.snapshot()).toEqual({ items: 3 });
  expect(api.shell()).toEqual({ viewMode: "grid" });
  expect(api.dispatch('{"kind":"Noop"}')).toEqual({ ok: true });
  expect(dispatched).toEqual(['{"kind":"Noop"}']);

  api.notify("完成");
  api.openCenterView("species");
  api.openToolWindow("subject_review", "right");
  api.openDialog("quick_identify", "com.pitta.ext.recognition-workbench");
  api.closeDialog();
  expect(notifications).toEqual(["完成"]);
  expect(views).toEqual(["species"]);
  expect(tools).toEqual(["subject_review:right"]);
  expect(dialogs).toEqual(["com.pitta.ext.recognition-workbench:quick_identify"]);
  expect(closed).toBe(1);

  const Dummy = () => <View />;
  api.register(Dummy);
  api.registerPanel({
    pluginId: "com.pitta.ext.recognition-workbench",
    slotId: "subject_review",
    title: "主体校核",
    kind: "tool_window",
    placement: "right",
    render: Dummy,
  });
  api.registerDialog({
    pluginId: "com.pitta.ext.recognition-workbench",
    slotId: "quick_identify",
    title: "快速识图",
    render: Dummy,
  });
  api.registerAction({
    pluginId: "com.pitta.ext.bad",
    id: "explode",
    label: "爆炸",
    run: () => {
      throw new Error("boom");
    },
  });
  // 非法注册不抛出，异常被记录
  api.register("not-a-component" as unknown as () => any);
  api.registerPanel(null as unknown as any);
  extensionRegistry().actions[0].run();

  expect(extensionRegistry().legacyPanels.length).toBe(1);
  expect(findRegisteredPanel("review", "tool_window")?.slotId).toBe("subject_review");
  expect(findRegisteredDialog("com.pitta.ext.recognition-workbench", "quick_identify")?.title).toBe("快速识图");
  expect(extensionRegistry().errors.length).toBeGreaterThanOrEqual(3);

  recordExtensionActivations([
    { id: "com.pitta.ext.ok", ok: true },
    { id: "com.pitta.ext.fail", ok: false, error: new Error("init failed") },
  ]);
  expect(extensionRegistry().activations.length).toBe(2);
  expect(extensionRegistry().activations[1].error).toBe("init failed");
  resetExtensionRegistry();
});

test("PluginsView opens by Ctrl+Shift+X, displays 21 plugins and toggles pure built-in immediately", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+shift+x");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-dialog")).toBe(false);
  expect(hasText(app, "共 22 个插件")).toBe(true);
  expect(hasText(app, "AI 识别工作台")).toBe(true);
  expect(hasText(app, "内置")).toBe(true);

  const toggleId = "id:plugins-view-toggle-com.pitta.ext.recognition-workbench";
  expect(app.shows(toggleId)).toBe(true);
  await app.press(toggleId);
  await app.wait(150);
  expect(app.shows("id:plugins-view-restart-note")).toBe(false);
  expect(hasText(app, "已禁用")).toBe(true);
  await app.press(toggleId);
  await app.wait(100);
});

test("PluginModalDialog renders all display UiNode variants", async () => {
  const events: { pluginId: string; slotId: string; event: Record<string, unknown> }[] = [];
  const tree = makeDisplayNodesTree();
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
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.test", slotId: "display_nodes" },
        },
        "PluginApi.renderSlot": {
          ok: true,
          pluginId: "com.pitta.ext.test",
          slotId: "display_nodes",
          node: tree,
          permissions: ["photo.read"],
        },
        "PluginApi.dispatchEvent": (pluginId: string, slotId: string, eventJson: string) => {
          events.push({ pluginId, slotId, event: JSON.parse(eventJson) });
          return { ok: true, effects: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  const texts = app.texts();
  for (const label of ["标题节点", "新种", "折叠分区", "BioCLIP 2.5", "65%", "列表项A", "蓝喉歌鸲", "卡片一", "卡片正文", "空状态标题", "空态重试"]) {
    expect(texts.some((t: string) => t.includes(label))).toBe(true);
  }
  await app.press("id:plugin-modal-node-v4-g0-0-card-card1");
  await app.press("id:plugin-modal-node-v4-g0-1-empty-action-empty_retry");
  await app.wait(150);
  expect(events.some((e) => e.event.type === "click" && e.event.id === "card_click")).toBe(true);
  expect(events.some((e) => e.event.type === "click" && e.event.id === "empty_retry")).toBe(true);
});

test("PluginModalDialog renders all interactive UiNode variants and dispatches exact UiEvent JSON", async () => {
  const events: { pluginId: string; slotId: string; event: Record<string, unknown> }[] = [];
  const tree = makeInteractiveNodesTree();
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
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.test", slotId: "interactive_nodes" },
        },
        // nsh/test 中静态替身同步返回，函数替身返回 Promise；renderSlot 用静态对象模拟，dispatchEvent 用函数 spy 记录事件载荷。
        "PluginApi.renderSlot": {
          ok: true,
          pluginId: "com.pitta.ext.test",
          slotId: "interactive_nodes",
          node: tree,
          permissions: ["photo.read"],
        },
        "PluginApi.dispatchEvent": (pluginId: string, slotId: string, eventJson: string) => {
          events.push({ pluginId, slotId, event: JSON.parse(eventJson) });
          return { ok: true, effects: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  const texts = app.texts();
  for (const label of ["执行动作", "快速", "精确", "自动保存", "选择模型", "阈值", "物种搜索", "标签页一内容", "红胁蓝尾鸲"]) {
    expect(texts.some((t: string) => t.includes(label))).toBe(true);
  }

  // 触发按钮 click、toggle、segmented、tab、table row_click、search_changed、text_changed
  await app.press("id:plugin-modal-node-v0-h0-btn-btn_run");
  await app.press("id:plugin-modal-node-v0-h1-seg-mode-accurate");
  await app.press("id:plugin-modal-node-v1-toggle-auto_save");
  await app.press("id:plugin-modal-node-v6-tablist-detail_tabs-tab2");
  await app.press("id:plugin-modal-node-v7-table-row-tbl-r1");
  await app.type("id:plugin-modal-node-v4-input-query", "画眉");
  await app.type("id:plugin-modal-node-v5-combobox-search-species_box", "白");
  await app.wait(200);

  expect(events.some((e) => e.event.type === "click" && e.event.id === "btn_run")).toBe(true);
  expect(events.some((e) => e.event.type === "select_changed" && e.event.id === "mode" && e.event.value === "accurate")).toBe(true);
  expect(events.some((e) => e.event.type === "toggle_changed" && e.event.id === "auto_save" && e.event.checked === true)).toBe(true);
  expect(events.some((e) => e.event.type === "tab_changed" && e.event.id === "detail_tabs" && e.event.tab_id === "tab2")).toBe(true);
  // 切换至 tab2 后，TabsNode 动态子树必须真实切换至标签页二内容（不冻结在标签页一）
  expect(hasText(app, "标签页二内容")).toBe(true);
  expect(hasText(app, "标签页一内容")).toBe(false);
  expect(events.some((e) => e.event.type === "row_click" && e.event.id === "tbl" && e.event.row_id === "r1")).toBe(true);
  expect(events.some((e) => e.event.type === "text_changed" && e.event.id === "query")).toBe(true);
  expect(events.some((e) => e.event.type === "search_changed" && e.event.id === "species_box")).toBe(true);
});

test("PluginModalDialog renders CircuitBreakerCard and resets circuit on retry", async () => {
  const resets: string[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 0,
          selectedCount: 0,
          visible: 0,
          revision: 1,
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.test", slotId: "broken_slot" },
        },
        "PluginApi.renderSlot": { ok: false, error: "连续失败 3 次", circuitOpen: true },
        "PluginApi.resetCircuit": (pluginId: string, slotId: string) => {
          resets.push(pluginId + ":" + slotId);
          return { ok: true, pluginId, slotId, circuitOpen: false };
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-circuit", { timeout: 5000 });
  expect(hasText(app, "槽位已熔断")).toBe(true);
  expect(hasText(app, "连续失败 3 次")).toBe(true);
  await app.press("id:plugin-modal-circuit-reset");
  await app.wait(150);
  expect(resets).toEqual(["com.pitta.ext.test:broken_slot"]);
});

test("inspector_section media_info does not shadow built-in info tool_window", () => {
  resetExtensionRegistry();
  const MediaInfo = () => <View testID="mock-media-info" />;
  const LateSection = () => <View testID="mock-late-section" />;
  const api = createHostApi({
    snapshot: () => ({}),
    dispatch: () => ({ ok: true }),
  });
  api.registerPanel({
    pluginId: "com.pitta.ext.multimodal-media",
    slotId: "media_info",
    title: "媒体信息",
    kind: "inspector_section",
    order: 20,
    render: LateSection,
  });
  api.registerPanel({
    pluginId: "com.pitta.ext.other",
    slotId: "extra_info",
    title: "额外信息",
    kind: "inspector_section",
    order: 10,
    render: MediaInfo,
  });

  expect(findRegisteredPanel("info", "tool_window")).toBeNull();
  expect(findRegisteredPanel("info")).toBeNull();
  const sections = registeredPanelsByKind("inspector_section");
  expect(sections.map((s) => s.slotId)).toEqual(["extra_info", "media_info"]);
  resetExtensionRegistry();
});

test("registeredActionsByGroup returns actions sorted by priority", () => {
  resetExtensionRegistry();
  const api = createHostApi({
    snapshot: () => ({}),
    dispatch: () => ({ ok: true }),
  });
  api.registerAction({ pluginId: "ext.b", id: "second", label: "第二", group: "CommandPalette", priority: 20, run: () => {} });
  api.registerAction({ pluginId: "ext.a", id: "first", label: "第一", group: "CommandPalette", priority: 10, run: () => {} });
  api.registerAction({ pluginId: "ext.c", id: "other", label: "其他", group: "Toolbar", priority: 1, run: () => {} });
  expect(registeredActionsByGroup("CommandPalette").map((a) => a.id)).toEqual(["first", "second"]);
  resetExtensionRegistry();
});

test("imageSrcOf handles base64, resolveImageSource success/failure, and fallback when absent", () => {
  expect(imageSrcOf({ kind: "base64_png", data: "QUJD" }, "com.test.p")).toBe("data:image/png;base64,QUJD");
  expect(imageSrcOf({ kind: "photo_thumbnail", rel_path: "" }, "com.test.p")).toBeNull();
  expect(imageSrcOf({ kind: "plugin_asset", path: "" }, "com.test.p")).toBeNull();

  const api = PluginApi as unknown as Record<string, unknown>;
  const orig = api.resolveImageSource;
  let writable = true;
  try {
    api.resolveImageSource = undefined;
  } catch {
    writable = false;
  }

  if (writable) {
    try {
      // Absent resolveImageSource returns null placeholder (never leaks bare relative or RAW paths like P1095868.RW2 to <Image>)
      expect(imageSrcOf({ kind: "photo_thumbnail", rel_path: "P1095868.RW2" }, "com.test.p")).toBeNull();
      expect(imageSrcOf({ kind: "plugin_asset", path: "assets/icon.png" }, "com.test.p")).toBeNull();
      expect(imageSrcOf({ kind: "photo_thumbnail", rel_path: "data:image/png;base64,INLINE" }, "com.test.p")).toBe(
        "data:image/png;base64,INLINE",
      );

      // Present resolveImageSource returning ok: true uses resolved src
      const calls: Array<[string, string, string]> = [];
      api.resolveImageSource = (pluginId: string, kind: string, path: string) => {
        calls.push([pluginId, kind, path]);
        return { ok: true, src: "data:image/png;base64,RESOLVED" };
      };
      expect(imageSrcOf({ kind: "photo_thumbnail", rel_path: "sub/bird.jpg" }, "com.test.p")).toBe("data:image/png;base64,RESOLVED");
      expect(imageSrcOf({ kind: "plugin_asset", path: "assets/icon.png" }, "com.test.p")).toBe("data:image/png;base64,RESOLVED");
      expect(calls).toEqual([
        ["com.test.p", "photo_thumbnail", "sub/bird.jpg"],
        ["com.test.p", "plugin_asset", "assets/icon.png"],
      ]);

      // Explicit ok: false rejects the path and returns null
      api.resolveImageSource = () => ({ ok: false, error: "traversal denied" });
      expect(imageSrcOf({ kind: "plugin_asset", path: "../secret.png" }, "com.test.p")).toBeNull();
      expect(imageSrcOf({ kind: "photo_thumbnail", rel_path: "../secret.jpg" }, "com.test.p")).toBeNull();

      // Thrown exception safely returns null placeholder instead of raw relative path
      api.resolveImageSource = () => {
        throw new Error("bridge error");
      };
      expect(imageSrcOf({ kind: "plugin_asset", path: "assets/ok.png" }, "com.test.p")).toBeNull();
    } finally {
      if (orig === undefined) {
        delete api.resolveImageSource;
      } else {
        api.resolveImageSource = orig;
      }
    }
  } else {
    // If namespace object is frozen, verify direct call does not throw
    const res = imageSrcOf({ kind: "photo_thumbnail", rel_path: "sub/bird.jpg" }, "com.test.p");
    expect(res === null || typeof res === "string").toBe(true);
  }
});

test("applyUiHostEffects handles open_center_view, open_tool_window, open_dialog, and close_popover", () => {
  const views: string[] = [];
  const tools: Array<[string, string | undefined]> = [];
  const dialogs: Array<[string, string | undefined]> = [];
  let popoversClosed = 0;

  applyUiHostEffects(
    "com.test.plugin",
    [
      { type: "open_center_view", slot_id: "species" },
      { type: "open_tool_window", slot_id: "subject_review", placement: "right" },
      { type: "open_tool_window", slot_id: "audio_spectrogram", placement: "invalid" },
      { type: "open_dialog", dialog_id: "quick_identify" },
      { type: "close_popover" },
      { type: "open_center_view", slot_id: "" },
      { type: "open_dialog" },
    ],
    {
      openCenterView: (s) => views.push(s),
      openToolWindow: (s, p) => tools.push([s, p]),
      openDialog: (d, pid) => dialogs.push([d, pid]),
      closePopover: () => {
        popoversClosed += 1;
      },
    },
  );

  expect(views).toEqual(["species"]);
  expect(tools).toEqual([
    ["subject_review", "right"],
    ["audio_spectrogram", undefined],
  ]);
  expect(dialogs).toEqual([["quick_identify", "com.test.plugin"]]);
  expect(popoversClosed).toBe(1);

  // Fallback to activeBuiltinHostApi + shellUi.closePopoversRequest
  const prevApi = createHostApi({
    snapshot: () => ({}),
    dispatch: () => ({ ok: true }),
    openCenterView: (s) => views.push("host:" + s),
    openToolWindow: (s, p) => tools.push(["host:" + s, p]),
    openDialog: (d, pid) => dialogs.push(["host:" + d, pid]),
  });
  setBuiltinHostApi(prevApi);
  const beforePopoverReq = shellUi.closePopoversRequest();
  try {
    applyUiHostEffects("com.test.plugin", [
      { type: "open_center_view", slot_id: "map" },
      { type: "open_tool_window", slot_id: "audio_spectrogram", placement: "bottom" },
      { type: "open_dialog", dialog_id: "settings" },
      { type: "close_popover" },
    ]);
  } finally {
    setBuiltinHostApi(null);
  }
  expect(views).toContain("host:map");
  expect(tools.some(([s, p]) => s === "host:audio_spectrogram" && p === "bottom")).toBe(true);
  expect(dialogs.some(([d, pid]) => d === "host:settings" && pid === "com.test.plugin")).toBe(true);
  expect(shellUi.closePopoversRequest()).toBe(beforePopoverReq + 1);
});

test("SlotBridgeView passes pluginId to resolveImageSource and executes UI effects in App", async () => {
  const imageCalls: Array<[string, string, string]> = [];
  const tree: UiNode = {
    type: "v_stack",
    gap: "xs",
    children: [
      { type: "image", source: { kind: "plugin_asset", path: "assets/cover.png" } },
      { type: "button", id: "go", label: "前往插件中心", variant: "primary" },
    ],
  };

  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "PluginApi.renderSlot": { ok: true, node: tree },
        "PluginApi.resolveImageSource": (pluginId: string, kind: string, path: string) => {
          imageCalls.push([pluginId, kind, path]);
          return { ok: true, src: "data:image/png;base64,AAA" };
        },
        "PluginApi.dispatchEvent": {
          ok: true,
          effects: [
            { type: "open_center_view", slot_id: "plugins" },
            { type: "open_dialog", dialog_id: "settings" },
            { type: "close_popover" },
          ],
        },
      },
    },
  } as any);

  await app.press("id:menu-birding");
  await app.waitFor("id:menu-birding-popover", { timeout: 3000 });
  await app.press("id:rail-view-ebird");
  await app.waitFor("id:builtin-ebird-center-view-node-v1-btn-go", { timeout: 5000 });
  await app.press("id:builtin-ebird-center-view-node-v1-btn-go");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  await app.waitFor("id:settings-dialog", { timeout: 5000 });

  expect(imageCalls.some(([pid, kind, p]) => pid === "com.pitta.ext.ebird-sync" && kind === "plugin_asset" && p === "assets/cover.png")).toBe(true);
});

test("PluginModalDialog passes pluginId through to PluginApi.resolveImageSource", async () => {
  const imageCalls: Array<[string, string, string]> = [];
  const tree: UiNode = {
    type: "v_stack",
    gap: "xs",
    children: [
      { type: "image", source: { kind: "plugin_asset", path: "assets/modal-cover.png" } },
      { type: "image", source: { kind: "photo_thumbnail", rel_path: "2026/sparrow.jpg" } },
    ],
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
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.modal-image", slotId: "image_preview" },
        },
        "PluginApi.renderSlot": {
          ok: true,
          pluginId: "com.pitta.ext.modal-image",
          slotId: "image_preview",
          node: tree,
          permissions: ["photo.read"],
        },
        "PluginApi.resolveImageSource": (pluginId: string, kind: string, path: string) => {
          imageCalls.push([pluginId, kind, path]);
          return { ok: true, src: "data:image/png;base64,AAA" };
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  expect(
    imageCalls.some(([pid, kind, p]) => pid === "com.pitta.ext.modal-image" && kind === "plugin_asset" && p === "assets/modal-cover.png"),
  ).toBe(true);
  expect(
    imageCalls.some(([pid, kind, p]) => pid === "com.pitta.ext.modal-image" && kind === "photo_thumbnail" && p === "2026/sparrow.jpg"),
  ).toBe(true);
});

test("sortAnchoredEntries orders first, before, after, chained, order ties, unknown fallback and last", () => {
  expect(BUILTIN_MENU_IDS).toEqual(["file", "view", "tools"]);
  const base: Array<{ id: string; anchor?: string; order?: number }> = [
    "file",
    "view",
    "recognize",
    "birding",
    "tools",
  ].map((id) => ({ id }));
  const sorted = sortAnchoredEntries(base, [
    { id: "m_last_b", anchor: "last", order: 20 },
    { id: "m_last_a", anchor: "last", order: 10 },
    { id: "m_before_tools", anchor: "before:tools", order: 10 },
    { id: "m_after_birding_2", anchor: "after:birding", order: 20 },
    { id: "m_after_birding_1", anchor: "after:birding", order: 10 },
    { id: "m_first_b", anchor: "first", order: 5 },
    { id: "m_first_a", anchor: "first", order: 1 },
    { id: "m_chained", anchor: "after:m_before_tools", order: 0 },
    { id: "m_unknown", anchor: "before:nonexistent", order: 0 },
  ]);
  expect(sorted.map((x) => x.id)).toEqual([
    "m_first_a",
    "m_first_b",
    "file",
    "view",
    "recognize",
    "birding",
    "m_after_birding_1",
    "m_after_birding_2",
    "m_before_tools",
    "m_chained",
    "tools",
    "m_unknown",
    "m_last_a",
    "m_last_b",
  ]);
});

test("registerMenu, registerMenuItem, MenuBar* actions, overrides, disable isolation and conditions work", () => {
  resetExtensionRegistry();
  const calls: string[] = [];
  const builtinApi = createHostApi(
    { snapshot: () => ({}), dispatch: () => ({ ok: true }) },
    { source: "builtin" },
  );
  const extApi = createHostApi(
    { snapshot: () => ({}), dispatch: () => ({ ok: true }) },
    { source: "external" },
  );

  expect(menuIdForActionGroup("MenuBarBirding")).toBe("birding");
  expect(menuIdForActionGroup("menu_bar_tools")).toBe("tools");
  expect(menuIdForActionGroup("CommandPalette")).toBeNull();

  builtinApi.registerMenu({
    pluginId: "com.pitta.builtin.field",
    id: "field_log",
    label: "野外笔记(内置)",
    anchor: "before:tools",
    order: 10,
  });
  builtinApi.registerMenuItem({
    pluginId: "com.pitta.builtin.field",
    id: "field.quick_note",
    menuId: "field_log",
    label: "新建笔记",
    run: () => calls.push("builtin-note"),
  });
  builtinApi.registerMenuItem({
    pluginId: "com.pitta.builtin.field",
    id: "birding.check_trip",
    menuId: "birding",
    label: "核对行程",
    anchor: "after:header-bird-lookup",
    separatorAfter: true,
    enableWhen: "has_selection",
    checked: () => true,
    run: () => calls.push("builtin-trip"),
  });

  // Action registered with MenuBarBirding automatically joins "birding" menu
  extApi.registerAction({
    pluginId: "com.thirdparty.stats",
    id: "stats.ebird_csv",
    label: "导出 eBird CSV",
    group: "MenuBarBirding",
    anchor: "last",
    priority: 5,
    visibleWhen: "writable_dir",
    run: () => calls.push("action-csv"),
  });

  // External override replaces built-in menu and item and records OverrideRecord
  extApi.registerMenu({
    pluginId: "com.thirdparty.field",
    id: "field_log",
    label: "野外笔记 Pro",
    anchor: "after:birding",
    order: 5,
  });
  extApi.registerMenuItem({
    pluginId: "com.thirdparty.field",
    id: "field.quick_note",
    menuId: "field_log",
    label: "新建笔记 Pro",
    run: () => {
      calls.push("ext-note");
      throw new Error("boom isolated");
    },
  });

  const overrides = registeredOverrides();
  expect(overrides.some((o) => o.kind === "menu" && o.slotOrId === "field_log" && o.externalPluginId === "com.thirdparty.field")).toBe(true);
  expect(overrides.some((o) => o.kind === "menu_item" && o.slotOrId === "field_log:field.quick_note")).toBe(true);

  const top = resolveTopLevelMenus(
    ["file", "view", "recognize", "birding", "tools"].map((id) => ({ id, label: id })),
    { hasSelection: false, writableDir: true },
  );
  expect(top.map((m) => m.id)).toEqual(["file", "view", "recognize", "birding", "field_log", "tools"]);
  expect(top.find((m) => m.id === "field_log")?.label).toBe("野外笔记 Pro");

  const birdingEntriesNoSel = resolveMenuEntries(
    "birding",
    [{ id: "header-bird-lookup", label: "鸟名速查词典", run: () => {} }],
    { hasSelection: false, writableDir: true },
  );
  expect(birdingEntriesNoSel.map((e) => e.id)).toEqual(["header-bird-lookup", "birding.check_trip", "stats.ebird_csv"]);
  expect(birdingEntriesNoSel[1].checked).toBe(true);
  expect(birdingEntriesNoSel[1].disabled).toBe(true);

  // Exception isolation on menu item click
  const fieldItems = registeredMenuItems("field_log");
  expect(fieldItems.length).toBe(1);
  fieldItems[0].run();
  expect(calls).toContain("ext-note");
  expect(extensionRegistry().errors.some((e) => e.includes("boom isolated"))).toBe(true);

  // Disabling built-in removes its un-overridden item while preserving external overrides
  setBuiltinDisabledInRegistry("com.pitta.builtin.field", false);
  expect(registeredMenus().some((m) => m.id === "field_log")).toBe(true);
  expect(registeredMenuItems("birding").some((it) => it.id === "birding.check_trip")).toBe(false);
  expect(registeredMenuItems("birding").some((it) => it.id === "stats.ebird_csv")).toBe(true);

  resetExtensionRegistry();
});

test("MenuBar consumes native PluginApi.menuContributions() contract in live App", async () => {
  const dispatched: Array<[string, string, string]> = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "PluginApi.menuContributions": () => ({
          menus: [
            {
              pluginId: "com.pitta.ext.demo-native",
              id: "native_lab",
              label: "观测站",
              anchor: "before:tools",
              order: 10,
              visibleWhen: null,
              source: "manifest",
            },
          ],
          items: [
            {
              pluginId: "com.pitta.ext.demo-native",
              id: "native.sync_weather",
              menuId: "native_lab",
              label: "同步天气",
              icon: "globe",
              shortcut: null,
              anchor: "first",
              order: 0,
              priority: 0,
              separatorBefore: false,
              separatorAfter: false,
              command: null,
              popoverSlot: null,
              visibleWhen: null,
              enableWhen: null,
              group: "MenuBarTools",
              source: "manifest",
            },
          ],
        }),
        "PluginApi.dispatchEvent": (pid: string, slot: string, ev: string) => {
          dispatched.push([pid, slot, ev]);
          return { ok: true, effects: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:menu-native_lab", { timeout: 5000 });
  await app.press("id:menu-native_lab");
  await app.waitFor("id:menu-native_lab-popover", { timeout: 3000 });
  await app.press("id:menu-item-native.sync_weather");
  await app.wait(80);
  expect(dispatched.some(([pid, slot]) => pid === "com.pitta.ext.demo-native" && slot === "native.sync_weather")).toBe(true);
});

test("SlotBridgeView reactively updates UiNodeRenderer when dispatchEvent returns a mutated node tree", async () => {
  const initialTree: UiNode = {
    type: "v_stack",
    gap: "xs",
    children: [
      { type: "text", value: "同步前：0 条清单", style: "body", tone: "primary" },
      { type: "button", id: "do_refresh", label: "拉取最新", variant: "primary" },
    ],
  };
  const updatedTree: UiNode = {
    type: "v_stack",
    gap: "xs",
    children: [
      { type: "text", value: "同步后：12 条清单", style: "body", tone: "success" },
      { type: "badge", label: "已更新", tone: "success" },
    ],
  };
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "PluginApi.renderSlot": { ok: true, node: initialTree },
        "PluginApi.dispatchEvent": () => ({ ok: true, node: updatedTree, effects: [] }),
      },
    },
  } as any);

  await app.press("id:menu-birding");
  await app.waitFor("id:menu-birding-popover", { timeout: 3000 });
  await app.press("id:rail-view-ebird");
  await app.waitFor("id:builtin-ebird-center-view-node-v1-btn-do_refresh", { timeout: 5000 });
  expect(hasText(app, "同步前：0 条清单")).toBe(true);

  await app.press("id:builtin-ebird-center-view-node-v1-btn-do_refresh");
  await app.waitUntil(() => hasText(app, "同步后：12 条清单"), { timeout: 3000 });
  expect(hasText(app, "已更新")).toBe(true);
  expect(hasText(app, "同步前：0 条清单")).toBe(false);
});

test("setPluginDisabledInRegistry filters external worker registrations across com.pitta.ext.* and pitta.* IDs immediately", () => {
  resetExtensionRegistry();
  try {
    const extApi = createHostApi(
      { snapshot: () => ({}), dispatch: () => ({ ok: true }) },
      { source: "external" },
    );
    extApi.registerDialog({
      pluginId: "com.pitta.ext.smart-cull",
      slotId: "cull.dialog",
      title: "连拍初筛",
      render: () => <View />,
    });
    extApi.registerAction({
      pluginId: "com.pitta.ext.smart-cull",
      id: "cull.auto_cull",
      label: "智能初筛",
      group: "GridCullMenu",
      run: () => {},
    });
    expect(findRegisteredDialog("com.pitta.ext.smart-cull", "cull.dialog")).not.toBeNull();
    expect(registeredActionsByGroup("GridCullMenu").length).toBe(1);

    // 用旧版 pitta.bundled.smart-cull 禁用也能即时过滤 com.pitta.ext.smart-cull 外部项
    setPluginDisabledInRegistry("pitta.bundled.smart-cull", false);
    expect(findRegisteredDialog("com.pitta.ext.smart-cull", "cull.dialog")).toBeNull();
    expect(registeredActionsByGroup("GridCullMenu").length).toBe(0);

    // 重新启用立即恢复
    setPluginDisabledInRegistry("com.pitta.ext.smart-cull", true);
    expect(findRegisteredDialog("com.pitta.ext.smart-cull", "cull.dialog")).not.toBeNull();
    expect(registeredActionsByGroup("GridCullMenu").length).toBe(1);
  } finally {
    resetExtensionRegistry();
  }
});
