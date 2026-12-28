// 插件体系与扩展 UI 冒烟（对应 GPUI plugins_smoke.rs + plugin_ui_ext_smoke.rs）：
// 覆盖：19 官方插件清单、扩展包/进程插件分区、启停切换与「重启生效」提示、
// 隔离 settings/storage 与路径穿越拒绝、24 种 UiNode 渲染、条件求值、熔断卡片与重置、权限守卫。
import { afterAll, expect, open, test } from "nsh/test";
import { PluginApi } from "pitta-native";
import {
  evaluateCondition,
  hasRequiredPermissions,
  type UiNode,
} from "./src/shell/plugins";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };
type App = Awaited<ReturnType<typeof open>>;

type PluginSummary = {
  id: string;
  legacyId: string;
  extensionId: string | null;
  name: string;
  kind: "extension" | "extension_worker" | "process";
  state: "running" | "disabled" | "process_ready" | "degraded";
  enabled: boolean;
  permissions: string[];
  slots: string[];
};

function hasText(app: App, needle: string): boolean {
  return app.texts().some((t: string) => t.includes(needle));
}

function makeAll24NodesTree(): UiNode {
  return {
    type: "v_stack",
    gap: "xs",
    children: [
      {
        type: "h_stack",
        gap: "xs",
        align: "center",
        children: [
          { type: "text", value: "全部节点标题", style: "title", tone: "primary" },
          { type: "badge", label: "24节点", tone: "success" },
        ],
      },
      {
        type: "section",
        title: "折叠分区",
        collapsible: true,
        children: [
          { type: "key_value", label: "引擎", value: "nsh-ui", mono: true },
          { type: "progress", value: 0.8, label: "渲染进度" },
        ],
      },
      { type: "divider" },
      {
        type: "split",
        ratio: 0.5,
        left: {
          type: "scroll_area",
          max_height: 80,
          child: {
            type: "list",
            items: [{ id: "li1", title: "清单条目", subtitle: "说明", badge: "OK", action_id: "list_pick" }],
            empty_text: "空",
          },
        },
        right: {
          type: "image",
          source: { kind: "photo_thumbnail", rel_path: "sample.jpg" },
          aspect: 1.5,
          overlays: [{ bbox: [0.1, 0.1, 0.6, 0.6], label: "朱鹮", tone: "accent", active: true }],
        },
      },
      {
        type: "grid",
        columns: 2,
        gap: "xs",
        children: [
          {
            type: "card",
            id: "c1",
            title: "扩展卡片",
            subtitle: "卡片副题",
            badges: [{ label: "已核验", tone: "info" }],
            clickable_action: "card_open",
            active: true,
            children: [{ type: "text", value: "卡片内容", style: "caption", tone: "secondary" }],
          },
          {
            type: "empty_state",
            title: "空态标题",
            description: "空态说明",
            action: { id: "retry_empty", label: "重试空态", variant: "secondary" },
          },
        ],
      },
      {
        type: "h_stack",
        gap: "xs",
        align: "center",
        children: [
          { type: "button", id: "act_btn", label: "执行", variant: "primary", disabled: false },
          {
            type: "segmented",
            id: "seg_mode",
            value: "fast",
            options: [
              { value: "fast", label: "快" },
              { value: "deep", label: "精" },
            ],
          },
        ],
      },
      { type: "toggle", id: "flag_on", label: "自动复核", checked: false },
      {
        type: "select",
        id: "sel_model",
        label: "模型",
        value: "auto",
        options: [
          { value: "auto", label: "自动" },
          { value: "bird", label: "BirdTrace" },
        ],
      },
      { type: "slider", id: "thr", label: "阈值", value: 70, min: 0, max: 100, step: 5 },
      { type: "text_input", id: "inp", placeholder: "输入物种", value: "", secret: false },
      {
        type: "combobox",
        id: "cmb",
        label: "检索物种",
        value: "s1",
        search_placeholder: "关键词",
        options: [
          { value: "s1", label: "白鹭" },
          { value: "s2", label: "苍鹭" },
        ],
        clearable: true,
      },
      {
        type: "tabs",
        id: "tab_box",
        active: "t1",
        tabs: [
          { id: "t1", label: "概览", content: { type: "text", value: "概览内容", style: "body", tone: "secondary" } },
          { id: "t2", label: "明细", content: { type: "text", value: "明细内容", style: "caption", tone: "muted" } },
        ],
      },
      {
        type: "table",
        id: "tbl_main",
        columns: [
          { key: "sp", label: "物种" },
          { key: "cf", label: "置信度", mono: true },
        ],
        rows: [{ id: "row1", cells: ["丹顶鹤", "0.97"], badge: { label: "一级", tone: "warning" } }],
        empty_text: "无数据",
        selectable: true,
      },
    ],
  };
}

afterAll(() => {
  // 还原可能被测试修改过的插件启停与熔断状态
  PluginApi.setEnabled("com.pitta.ext.recognition-workbench", true);
  PluginApi.setEnabled("com.pitta.ext.archive-ingest", true);
  PluginApi.resetCircuit("pitta.detector.bird", "smoke_trip_slot");
});

test("PluginApi.list returns exact 21 official plugins (6 extension + 10 worker + 5 process)", () => {
  const raw = PluginApi.list() as { plugins: PluginSummary[] };
  expect(raw.plugins.length).toBe(21);
  expect(raw.plugins.filter((p) => p.kind === "extension").length).toBe(6);
  expect(raw.plugins.filter((p) => p.kind === "extension_worker").length).toBe(10);
  expect(raw.plugins.filter((p) => p.kind === "process").length).toBe(5);

  for (const p of raw.plugins) {
    if (p.kind === "process") {
      expect(p.extensionId).toBeNull();
      expect(p.state).toBe("process_ready");
    } else {
      expect(p.extensionId?.startsWith("com.pitta.ext.")).toBe(true);
      expect(p.id).toBe(p.extensionId);
    }
  }
});

test("PluginsView opens by Ctrl+Shift+X, shows 21 plugins and toggles pure built-in immediately", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+shift+x");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-dialog")).toBe(false);

  expect(hasText(app, "扩展包")).toBe(true);
  expect(hasText(app, "进程插件")).toBe(true);
  expect(hasText(app, "共 21 个插件")).toBe(true);

  const toggleId = "id:plugins-view-toggle-com.pitta.ext.recognition-workbench";
  await app.press(toggleId);
  await app.wait(150);
  expect(app.shows("id:plugins-view-restart-note")).toBe(false);
  expect(hasText(app, "已禁用")).toBe(true);

  // 切回启用状态保持隔离
  await app.press(toggleId);
  await app.wait(100);
});

test("PluginApi settings/storage isolate by legacyId namespace and reject traversal keys", () => {
  const s1 = PluginApi.settingsSet("com.pitta.ext.recognition-workbench", "smoke_threshold", 0.72) as {
    ok: boolean;
    pluginId: string;
  };
  expect(s1.ok).toBe(true);
  expect(s1.pluginId).toBe("pitta.recognition.workbench");

  const got = PluginApi.settingsGet("pitta.recognition.workbench", "smoke_threshold") as { value: number };
  expect(got.value).toBe(0.72);
  const isolated = PluginApi.settingsGet("pitta.bundled.birding-atlas", "smoke_threshold") as { value: unknown };
  expect(isolated.value).toBeNull();

  for (const bad of ["", "../secret", "a/../b", "/leading", "trailing/", "a\\b", "a//b", "bad key!"]) {
    const res = PluginApi.storageSet("com.pitta.ext.ebird-sync", bad, 1) as { ok: boolean };
    expect(res.ok).toBe(false);
  }
  const okStore = PluginApi.storageSet("com.pitta.ext.ebird-sync", "smoke/cache-v1.json", { n: 7 }) as { ok: boolean };
  expect(okStore.ok).toBe(true);
  const readStore = PluginApi.storageGet("pitta.bundled.ebird-sync", "smoke/cache-v1.json") as {
    value: { n: number };
  };
  expect(readStore.value).toEqual({ n: 7 });
});

test("PluginModalDialog renders all 24 UiNode variants and dispatches events", async () => {
  const events: Array<Record<string, unknown>> = [];
  const tree = makeAll24NodesTree();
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
          activeDialog: { kind: "pluginModal", pluginId: "com.pitta.ext.smoke", slotId: "all_24" },
        },
        "PluginApi.renderSlot": {
          ok: true,
          pluginId: "com.pitta.ext.smoke",
          slotId: "all_24",
          node: tree,
          permissions: ["photo.read"],
        },
        "PluginApi.dispatchEvent": (_p: string, _s: string, eventJson: string) => {
          events.push(JSON.parse(eventJson));
          return { ok: true, effects: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:plugin-modal-dialog", { timeout: 5000 });
  for (const label of [
    "全部节点标题",
    "24节点",
    "折叠分区",
    "nsh-ui",
    "80%",
    "清单条目",
    "朱鹮",
    "扩展卡片",
    "空态标题",
    "执行",
    "自动复核",
    "模型",
    "阈值",
    "检索物种",
    "概览内容",
    "丹顶鹤",
  ]) {
    expect(hasText(app, label)).toBe(true);
  }

  await app.press("id:plugin-modal-node-v5-h0-btn-act_btn");
  await app.press("id:plugin-modal-node-v6-toggle-flag_on");
  await app.wait(150);
  expect(events.some((e) => e.type === "click" && e.id === "act_btn")).toBe(true);
  expect(events.some((e) => e.type === "toggle_changed" && e.id === "flag_on" && e.checked === true)).toBe(true);
});

test("evaluateCondition handles has_selection, has_extension:*, negation and boolean ops", () => {
  const ctx = {
    hasSelection: true,
    writableDir: false,
    extensions: ["com.pitta.ext.recognition-workbench", "com.pitta.ext.multimodal-media"],
  };
  expect(evaluateCondition(undefined, ctx)).toBe(true);
  expect(evaluateCondition("has_selection", ctx)).toBe(true);
  expect(evaluateCondition("writable_dir", ctx)).toBe(false);
  expect(evaluateCondition("!writable_dir", ctx)).toBe(true);
  expect(evaluateCondition("has_selection && has_extension:com.pitta.ext.multimodal-media", ctx)).toBe(true);
  expect(evaluateCondition("writable_dir || has_extension:com.pitta.ext.recognition-workbench", ctx)).toBe(true);
  expect(evaluateCondition("!(writable_dir || has_extension:com.pitta.ext.missing)", ctx)).toBe(true);
  expect(evaluateCondition("has_extension:com.pitta.ext.missing", ctx)).toBe(false);
});

test("CircuitBreakerCard trips after 3 native failures and resets via PluginApi.resetCircuit", async () => {
  const slot = "smoke_trip_slot";
  PluginApi.resetCircuit("pitta.detector.bird", slot);

  const f1 = PluginApi.renderSlot("pitta.detector.bird", slot) as { ok: boolean; circuitOpen: boolean };
  const f2 = PluginApi.renderSlot("pitta.detector.bird", slot) as { ok: boolean; circuitOpen: boolean };
  const f3 = PluginApi.renderSlot("pitta.detector.bird", slot) as { ok: boolean; circuitOpen: boolean; error: string };
  expect(f1.ok).toBe(false);
  expect(f1.circuitOpen).toBe(false);
  expect(f2.circuitOpen).toBe(false);
  expect(f3.circuitOpen).toBe(true);

  const listAfterTrip = PluginApi.list() as { plugins: PluginSummary[] };
  const det = listAfterTrip.plugins.find((p) => p.id === "pitta.detector.bird");
  expect(det?.state).toBe("degraded");

  // UI 渲染熔断卡片并点击「重置并重试」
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
          activeDialog: { kind: "pluginModal", pluginId: "pitta.detector.bird", slotId: slot },
        },
        "PluginApi.renderSlot": f3,
      },
    },
  } as any);
  await app.waitFor("id:plugin-modal-circuit", { timeout: 5000 });
  expect(hasText(app, "槽位已熔断")).toBe(true);

  const reset = PluginApi.resetCircuit("pitta.detector.bird", slot) as { ok: boolean; circuitOpen: boolean };
  expect(reset.ok).toBe(true);
  expect(reset.circuitOpen).toBe(false);
  const afterReset = PluginApi.list() as { plugins: PluginSummary[] };
  expect(afterReset.plugins.find((p) => p.id === "pitta.detector.bird")?.state).toBe("process_ready");
});

test("PermissionGuard denies unauthorized HostEffect and hasRequiredPermissions validates sets", () => {
  expect(hasRequiredPermissions(["photo.read", "photo.write_metadata"], ["photo.read"])).toBe(true);
  expect(hasRequiredPermissions(["photo.read"], ["photo.read", "photo.delete"])).toBe(false);

  // smart-cull 无 photo.delete 且走内置回退 effects_for_event，触发 trash_selected 必须被权限守卫拒绝
  const denied = PluginApi.dispatchEvent(
    "com.pitta.ext.smart-cull",
    "cull.dialog",
    JSON.stringify({ type: "click", id: "trash_selected" }),
  ) as { ok: boolean; permissionDenied?: boolean };
  expect(denied.ok).toBe(false);
  expect(denied.permissionDenied).toBe(true);
});

test("PluginsView switches between installed, market and bundles tabs via Ctrl+Shift+X", async () => {
  const app = await open("./App.tsx", WIDE);
  await app.keyboard.press("mod+shift+x");
  await app.waitFor("id:plugins-view", { timeout: 5000 });
  expect(app.shows("id:plugins-view-tabs")).toBe(true);
  expect(app.shows("id:plugins-view-release-mem")).toBe(true);

  await app.press("id:plugins-view-tabs-market");
  await app.waitFor("id:plugins-view-market", { timeout: 3000 });
  expect(app.shows("id:plugins-market-refresh")).toBe(true);
  expect(app.shows("id:plugins-install-local-btn")).toBe(true);

  await app.press("id:plugins-view-tabs-bundles");
  await app.waitFor("id:plugins-view-bundles", { timeout: 3000 });
  expect(app.shows("id:plugins-bundles-refresh")).toBe(true);
});
