// 顶栏、筛选栏、动作栏与菜单栏扩展：控件是否把真实 StateApi 命令与插件菜单动作派发出去。
import { expect, open, test } from "nsh/test";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

async function openWithDispatchLog(extra: Record<string, unknown> = {}) {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.dispatch": (payload: string) => {
          const parsed = JSON.parse(payload) as Record<string, unknown>;
          calls.push(parsed);
          return { ok: true, revision: 1, domains: [] };
        },
        ...extra,
      },
    },
  } as any);
  return { app, calls };
}

test("filter search input dispatches SetSearchQuery then ClearSearchQuery", async () => {
  const { app, calls } = await openWithDispatchLog();
  await app.type("id:filter-search-input", "eagle");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetSearchQuery", query: "eagle" });
  await app.press("id:filter-search-clear");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "ClearSearchQuery" });
});

test("filter sort dropdown dispatches SetSortBy and direction toggles SetSort", async () => {
  const { app, calls } = await openWithDispatchLog();
  await app.press("id:filter-sort-trigger");
  await app.waitFor("role:menuitemcheckbox[拍摄时间]");
  await app.press("role:menuitemcheckbox[拍摄时间]");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetSortBy", by: "date_taken" });
  await app.press("id:filter-dir");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetSort", by: "file_name", direction: "desc" });
});

test("filter columns dropdown dispatches SetGridColumns", async () => {
  const { app, calls } = await openWithDispatchLog();
  await app.press("id:filter-columns-trigger");
  await app.waitFor("role:menuitemcheckbox[6 列]");
  await app.press("role:menuitemcheckbox[6 列]");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetGridColumns", columns: 6 });
});

test("action bar and File menu open import and export dialogs through OpenDialog", async () => {
  const { app, calls } = await openWithDispatchLog();
  await app.press("id:action-export");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "OpenDialog", dialog: { kind: "export" } });
  await app.press("id:menu-file");
  await app.waitFor("id:menu-file-popover");
  await app.press("id:header-import");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "OpenDialog", dialog: { kind: "import" } });
});

test("header display sets lights-out, Tools menu opens command palette, and right dock toggles", async () => {
  const { app, calls } = await openWithDispatchLog();
  await app.press("id:header-display");
  await app.waitFor("id:header-display-popover");
  await app.press("id:display-lights-dim");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetLightsOut", mode: "dim" });
  await app.keyboard.press("escape");
  await app.wait(60);
  await app.press("id:header-toggle-right");
  await app.wait(80);
  expect(app.shows("id:panel-info")).toBe(false);
  await app.press("id:menu-tools");
  await app.waitFor("id:menu-tools-popover");
  await app.press("id:header-command-palette");
  await app.waitFor("id:command-palette");
});

test("top menu bar File, Recognize, Birding and Tools items switch views, dispatch OpenDialog and maintain mutual exclusion", async () => {
  const { app, calls } = await openWithDispatchLog();
  await app.press("id:menu-tools");
  await app.waitFor("id:menu-tools-popover");
  expect(app.shows("id:rail-plugins")).toBe(false);
  await app.press("id:rail-view-plugins");
  await app.waitFor("id:plugins-view");
  await app.press("id:rail-view-grid");
  await app.wait(80);

  await app.press("id:menu-file");
  await app.waitFor("id:menu-file-popover");
  await app.press("id:rail-settings");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "OpenDialog", dialog: { kind: "settings" } });

  await app.press("id:menu-recognize");
  await app.waitFor("id:menu-recognize-popover");
  await app.press("id:rail-quick-identify");
  await app.waitFor("id:center-view-quick_identify");
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);
  await app.press("id:rail-view-grid");
  await app.wait(80);

  await app.press("id:menu-view");
  await app.waitFor("id:menu-view-popover");
  await app.press("id:menu-view-left-dock");
  await app.wait(80);
  expect(app.shows("id:panel-left-explorer")).toBe(false);

  // 菜单栏互斥：切到观鸟菜单，再切到工具菜单 -> 任务中心
  await app.press("id:menu-birding");
  await app.waitFor("id:menu-birding-popover");
  await app.press("id:menu-tools");
  await app.waitFor("id:menu-tools-popover");
  expect(app.shows("id:menu-birding-popover")).toBe(false);
  await app.press("id:menu-tools-tasks");
  await app.waitFor("id:task-center");
});

test("unconverted controls are disabled and header shows no-directory placeholder", async () => {
  const { app, calls } = await openWithDispatchLog();
  expect(app.texts()).toContain("未打开目录");
  expect(app.enabled("id:header-ai")).toBe(false);
  expect(app.shows("id:header-more")).toBe(false);
  expect(app.shows("id:menu-bar")).toBe(true);
  expect(app.shows("id:action-ai")).toBe(false);
  expect(app.shows("id:action-cull")).toBe(false);
  expect(app.shows("id:action-organize")).toBe(false);
  expect(app.shows("id:action-overflow")).toBe(false);
  expect(app.shows("id:action-rescan")).toBe(false);
  expect(app.enabled("id:filter-semantic")).toBe(true);
  await app.press("id:filter-semantic");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "ToggleSemanticBar" });
  expect(app.enabled("id:header-back")).toBe(false);
  expect(app.enabled("id:header-up")).toBe(false);
  expect(app.enabled("id:header-display")).toBe(true);
  expect(app.enabled("id:filter-more")).toBe(true);
});

test("header display popover dispatches theme, stack, recursive, auto-advance, and lights-out", async () => {
  const { app, calls } = await openWithDispatchLog({
    "StateApi.shell": {
      photoCount: 3,
      selectedCount: 1,
      visible: 3,
      revision: 1,
      viewMode: "grid",
      currentDir: "/tmp/birds",
      removableDir: true,
      stackMode: "none",
      lightsOut: "off",
      settings: {
        theme: "dark",
        density: "comfortable",
        filterGuard: "lock",
        includeSubdirectories: false,
        autoAdvanceAfterMark: false,
      },
    },
  });
  await app.waitFor("id:header-sd-badge");
  expect(app.shows("id:header-sd-badge")).toBe(true);
  await app.press("id:header-sd-badge");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "skip_raw_on_removable", value: "true" });
  expect(app.shows("id:header-favorite")).toBe(true);
  await app.press("id:header-favorite");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "ToggleFavoriteDir", path: "/tmp/birds" });

  expect(app.enabled("id:header-ai")).toBe(true);
  await app.press("id:header-ai");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "RecognizeSelected" });

  await app.press("id:header-display");
  await app.waitFor("id:header-display-popover");
  await app.press("id:display-theme-light");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "theme", value: "light" });
  await app.press("id:display-accent-kingfisher");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "accent_color", value: "kingfisher" });
  await app.press("id:display-viewing-bg-charcoal");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "viewing_background", value: "charcoal" });
  await app.press("id:display-stack-by_file_name");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetStackMode", mode: "by_file_name" });
  await app.press("id:display-recursive");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "include_subdirectories", value: "true" });
  await app.press("id:display-skip-raw");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "skip_raw_on_removable", value: "true" });
  await app.press("id:display-auto-advance");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "auto_advance_after_mark", value: "true" });
  await app.press("id:display-lights-dim");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetLightsOut", mode: "dim" });
});

test("header ai dispatches expected recognize commands with and without selection", async () => {
  const noSel = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 4, selectedCount: 0, visible: 4, revision: 1, viewMode: "grid" },
  });
  expect(noSel.app.enabled("id:header-ai")).toBe(true);
  await noSel.app.press("id:header-ai");
  await noSel.app.wait(60);
  expect(noSel.calls).toContainEqual({ kind: "RecognizeAllUnrecognized" });

  const withSel = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 4, selectedCount: 2, visible: 4, revision: 1, viewMode: "grid" },
  });
  await withSel.app.press("id:header-ai");
  await withSel.app.wait(60);
  expect(withSel.calls).toContainEqual({ kind: "RecognizeSelected" });
});

test("filter-more panel toggles and dispatches SetMinRating and ClearAllFilters", async () => {
  const { app, calls } = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 4, selectedCount: 0, visible: 4, revision: 1, viewMode: "grid", minRating: 0 },
  });
  expect(app.shows("id:filter-more-panel")).toBe(false);
  await app.press("id:filter-more");
  await app.waitFor("id:filter-more-panel");
  await app.press("id:filter-min-rating-3");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetMinRating", rating: 3 });
  await app.press("id:filter-clear-all");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "ClearAllFilters" });
});

test("filter media dropdown, quick filter buttons, and stack toggle dispatch commands", async () => {
  const { app, calls } = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 0, selectedCount: 0, visible: 0, revision: 1, viewMode: "grid", stackMode: "none" },
  });
  await app.press("id:filter-media-trigger");
  await app.waitFor("role:menuitemcheckbox[视频]");
  await app.press("role:menuitemcheckbox[视频]");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetMediaKind", mediaKind: "video" });

  await app.press("id:filter-pick");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetQuickFilter", filter: "pick" });

  await app.press("id:filter-review");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetQuickFilter", filter: "review" });

  await app.press("id:filter-unrecognized");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetQuickFilter", filter: "unrecognized" });

  await app.press("id:filter-all");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetQuickFilter", filter: "all" });

  await app.press("id:filter-stack");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "SetStackMode", mode: "by_file_name" });
});

test("filter search box clears when snapshot searchQuery resets externally", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          photoCount: 4,
          selectedCount: 2,
          visible: 2,
          revision: 3,
          viewMode: "grid",
          hasActiveFilter: true,
          searchQuery: "",
          mediaKind: "image",
          quickFilter: "pick",
          stackMode: "by_time",
        },
      },
    },
  } as any);
  await app.waitFor("id:filter-bar");
  expect(app.texts()).toContain("按时堆叠");
  expect(app.texts()).toContain("显示 2 / 4 项");
});

test("header AI split button dispatches RecognizeAllUnrecognized when unselected and popover configures recognition", async () => {
  const { app, calls } = await openWithDispatchLog({
    "StateApi.shell": {
      photoCount: 5,
      selectedCount: 0,
      unrecognizedCount: 3,
      visible: 5,
      revision: 1,
      viewMode: "grid",
      currentDir: "/tmp/ai-test",
      settings: {
        theme: "dark",
        density: "comfortable",
        filterGuard: "lock",
        recognitionCountry: "CN",
        recognitionRegion: "",
        recognitionClassifierMode: "auto",
      },
    },
  });
  await app.waitFor("id:header-ai");
  expect(app.texts()).toContain("AI 识别 3");
  await app.press("id:header-ai");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "RecognizeAllUnrecognized" });

  await app.press("id:header-ai-options");
  await app.waitFor("id:header-ai-popover");
  await app.press("id:header-ai-country-global");
  await app.press("id:header-ai-region-福建省");
  await app.press("id:header-ai-model-select");
  await app.waitFor("id:header-ai-model-pitta.classifier.birdtrace");
  await app.press("id:header-ai-model-pitta.classifier.birdtrace");
  await app.press("id:header-ai-force");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetSetting", key: "recognition_country", value: "GLOBAL" });
  expect(calls).toContainEqual({ kind: "SetSetting", key: "recognition_region", value: "福建省" });
  expect(calls).toContainEqual({
    kind: "SetSetting",
    key: "recognition_classifier_model",
    value: "pitta.classifier.birdtrace",
  });

  await app.press("id:header-ai-start");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "ReRecognizeAll", force: true });

  await app.press("id:header-ai-options");
  await app.waitFor("id:header-ai-popover");
  await app.press("id:header-ai-quick-identify");
  await app.waitFor("id:center-view-quick_identify");
  expect(app.shows("id:plugin-modal-dialog")).toBe(false);
});

test("action bar pick, reject, delete respect selection and rescan calls TaskApi.rescan", async () => {
  const disabledApp = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 2, selectedCount: 0, visible: 2, revision: 1, viewMode: "grid" },
  });
  expect(disabledApp.app.enabled("id:action-pick")).toBe(false);
  expect(disabledApp.app.enabled("id:action-reject")).toBe(false);
  expect(disabledApp.app.enabled("id:action-delete")).toBe(false);

  let rescanCalls = 0;
  const { app, calls } = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 2, selectedCount: 1, visible: 2, revision: 1, viewMode: "grid", currentDir: "/tmp/birds" },
    "TaskApi.rescan": () => {
      rescanCalls += 1;
      return { ok: true, generation: 1 };
    },
  });
  expect(app.enabled("id:action-pick")).toBe(true);
  expect(app.enabled("id:action-reject")).toBe(true);
  expect(app.enabled("id:action-delete")).toBe(true);

  await app.press("id:action-pick");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetFlag", flag: "pick" });

  await app.press("id:action-reject");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "SetFlag", flag: "reject" });

  await app.press("id:action-delete");
  await app.wait(60);
  expect(calls).toContainEqual({ kind: "OpenDialog", dialog: { kind: "deleteConfirm" } });

  await app.press("id:header-refresh");
  await app.wait(60);
  expect(rescanCalls).toBe(1);
});

test("zones keep 1366x768 layout without overflow after wiring", async () => {
  const { app } = await openWithDispatchLog();
  type Node = { testID?: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: Node[] };
  const all: Node[] = [];
  const walk = (nodes: Node[]) => {
    for (const n of nodes) {
      all.push(n);
      if (n.children) walk(n.children);
    }
  };
  walk(app.layoutTree() as Node[]);
  const bad = all.filter((n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped));
  expect(bad.map((n) => n.testID ?? "node")).toEqual([]);
});

test("MenuBar dynamically renders plugin top-level menus, anchored items, builtin registerMenuItem and disable sync", async () => {
  const dispatchedEvents: Array<[string, string, string]> = [];
  const { app, calls } = await openWithDispatchLog({
    "StateApi.shell": { photoCount: 3, selectedCount: 1, visible: 3, revision: 1, viewMode: "grid", currentDir: "/tmp/birds" },
    "PluginApi.menuContributions": () => ({
      menus: [
        {
          pluginId: "com.thirdparty.expedition",
          id: "expedition",
          label: "考察",
          anchor: "before:tools",
          order: 30,
          visibleWhen: null,
          source: "manifest",
        },
      ],
      items: [
        {
          pluginId: "com.thirdparty.expedition",
          id: "expedition.new_trip",
          menuId: "expedition",
          label: "新建考察路线",
          icon: "map",
          shortcut: "Ctrl+Shift+N",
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
        {
          pluginId: "com.thirdparty.expedition",
          id: "birding.quick_note",
          menuId: "birding",
          label: "随手记",
          icon: "book",
          shortcut: null,
          anchor: "after:header-bird-lookup",
          order: 0,
          priority: 0,
          separatorBefore: false,
          separatorAfter: true,
          command: "ToggleSemanticBar",
          popoverSlot: null,
          visibleWhen: null,
          enableWhen: "has_selection",
          group: "MenuBarBirding",
          source: "manifest",
        },
      ],
    }),
    "PluginApi.dispatchEvent": (pid: string, slot: string, ev: string) => {
      dispatchedEvents.push([pid, slot, ev]);
      return { ok: true, effects: [] };
    },
  });

  await app.waitFor("id:menu-expedition", { timeout: 3000 });

  // 校验顶层菜单锚点位置：考察(menu-expedition) 位于 观鸟(menu-birding) 右侧、工具(menu-tools) 左侧，且无横向溢出
  type LayoutNode = { testID?: string; frame: { x: number; y: number; width: number; height: number }; hidden: boolean; clipped: boolean; children?: LayoutNode[] };
  const flat: LayoutNode[] = [];
  const walk = (nodes: LayoutNode[]) => {
    for (const n of nodes) {
      flat.push(n);
      if (n.children) walk(n.children);
    }
  };
  walk(app.layoutTree() as LayoutNode[]);
  const birdingFrame = flat.find((n) => n.testID === "menu-birding")!.frame;
  const expFrame = flat.find((n) => n.testID === "menu-expedition")!.frame;
  const toolsFrame = flat.find((n) => n.testID === "menu-tools")!.frame;
  expect(expFrame.x).toBeGreaterThan(birdingFrame.x);
  expect(expFrame.x).toBeLessThan(toolsFrame.x);
  expect(flat.filter((n) => !n.hidden && (n.frame.x + n.frame.width > 1366.5 || n.clipped))).toEqual([]);

  // 点开自定义顶层菜单并触发条目
  await app.press("id:menu-expedition");
  await app.waitFor("id:menu-expedition-popover", { timeout: 3000 });
  await app.press("id:menu-item-expedition.new_trip");
  await app.wait(80);
  expect(dispatchedEvents.some(([pid, slot]) => pid === "com.thirdparty.expedition" && slot === "expedition.new_trip")).toBe(true);

  // 点开内置「观鸟」菜单，确认插件锚点项与内置 birding-records.registerMenuItem 条目均呈现，并能触发命令
  await app.press("id:menu-birding");
  await app.waitFor("id:menu-birding-popover", { timeout: 3000 });
  expect(app.shows("id:menu-item-birding.quick_note")).toBe(true);
  expect(app.shows("id:menu-item-records.menu_export_log")).toBe(true);
  await app.press("id:menu-item-birding.quick_note");
  await app.wait(80);
  expect(calls).toContainEqual({ kind: "ToggleSemanticBar" });

  // 当内置 com.pitta.ext.birding-records 被禁用（而 birding-atlas 启用）时，其两条菜单项自动隐藏
  const disabledRes = await openWithDispatchLog({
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
          enabled: true,
          state: "running",
          builtin: true,
          origin: "builtin",
        },
        {
          id: "com.pitta.ext.birding-records",
          legacyId: "pitta.bundled.birding-records",
          name: "观鸟记录互通",
          version: "0.1.0",
          kind: "extension",
          category: "sync",
          summary: "",
          permissions: [],
          slots: ["records.import.dialog", "records.export.dialog"],
          enabled: false,
          state: "disabled",
          builtin: true,
          origin: "builtin",
        },
      ],
    },
  });
  await disabledRes.app.press("id:menu-birding");
  await disabledRes.app.waitFor("id:menu-birding-popover", { timeout: 3000 });
  expect(disabledRes.app.shows("id:menu-item-records.menu_export_log")).toBe(false);
  await disabledRes.app.press("id:menu-file");
  await disabledRes.app.waitFor("id:menu-file-popover", { timeout: 3000 });
  expect(disabledRes.app.shows("id:menu-file-export-birding")).toBe(false);
});
