// 插件中心中央视图：已安装 / 扩展市场 / 观鸟套装三页签，搜索、筛选、主从详情与生命周期操作。
import { cleanup, Picker, Scroll, signal, Text, token, View } from "nsh";
import { FileDialog } from "nsh/desktop";
import { PluginApi } from "pitta-native";
import { Badge, Button, CompositeInput, EmptyState, KeyValueRow, Tabs, ToggleRow } from "../../kit";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import {
  categoryLabel,
  loadPluginsFromBridge,
  originBadge,
  originDetailText,
  permissionsSummary,
  readExtensionStates,
  stateBadge,
  togglePluginEnabled,
  type PluginKind,
  type PluginSummary,
} from "../plugins/catalog";
import { BUILTIN_BIRDING_PLUGIN_IDS, setBuiltinPluginEnabled } from "../plugins/builtins";
import {
  getBuiltinHostApi,
  pluginMarketHostApi,
  setPluginDisabledInRegistry,
  type PluginDetailResult,
  type PluginInstallProgressJob,
  type PluginLifecycleResult,
  type PluginUpdateEntry,
  type PluginVerifyFile,
} from "../plugins/hostApi";
import type { Snapshot } from "../state";
import { cardSurface, textStyle } from "../style";
import { dispatchState } from "../zones/commands";

type KindFilter = "all" | PluginKind;
export type PluginsTab = "installed" | "market" | "bundles";

type DetailTab = "overview" | "extensions" | "settings" | "verify";

type MarketItem = {
  id: string;
  name: string;
  version: string;
  summary: string;
  hasUpdate?: boolean;
};

type BundleItem = {
  id: string;
  name: string;
  description: string;
  plugins: string[];
  installedCount?: number;
  totalCount?: number;
};

const KIND_FILTERS: readonly { id: KindFilter; label: string }[] = [
  { id: "all", label: "全部" },
  { id: "extension", label: "扩展包" },
  { id: "extension_worker", label: "协同插件" },
  { id: "process", label: "进程插件" },
];

const MODAL_SLOT_ORDER: readonly string[] = [
  "quick_identify",
  "species_correct",
  "subject_review",
  "recognition_settings",
  "recognize_options",
];

const MODAL_SLOT_LABELS: Record<string, string> = {
  quick_identify: "打开快速识图",
  species_correct: "打开物种修正",
  subject_review: "打开主体校核",
  recognition_settings: "打开识别设置",
  recognize_options: "打开识别选项",
};

function findQuickOpenSlot(plugin: PluginSummary): { slotId: string; label: string } | null {
  if (plugin.kind === "process") return null;
  for (const preferred of MODAL_SLOT_ORDER) {
    if (plugin.slots.includes(preferred)) {
      return { slotId: preferred, label: MODAL_SLOT_LABELS[preferred] };
    }
  }
  const dialogSlot = plugin.slots.find((s) => s.endsWith(".dialog"));
  if (dialogSlot != null) {
    return { slotId: dialogSlot, label: "打开窗口" };
  }
  return null;
}

function matchesFilter(
  plugin: PluginSummary,
  query: string,
  kindFilter: KindFilter,
  categoryFilter: string,
): boolean {
  if (kindFilter !== "all" && plugin.kind !== kindFilter) return false;
  if (categoryFilter !== "all" && plugin.category !== categoryFilter) return false;
  const q = query.trim().toLowerCase();
  if (q === "") return true;
  return (
    plugin.name.toLowerCase().includes(q) ||
    plugin.summary.toLowerCase().includes(q) ||
    plugin.id.toLowerCase().includes(q) ||
    plugin.legacyId.toLowerCase().includes(q)
  );
}

function extractMarketItems(res: PluginLifecycleResult): MarketItem[] {
  const raw = Array.isArray(res.items) ? res.items : Array.isArray(res.plugins) ? (res.plugins as unknown[]) : [];
  const out: MarketItem[] = [];
  for (const row of raw) {
    if (row == null || typeof row !== "object") continue;
    const rec = row as Record<string, unknown>;
    const id = typeof rec.id === "string" ? rec.id : "";
    if (!id) continue;
    out.push({
      id,
      name: typeof rec.name === "string" && rec.name.length > 0 ? rec.name : id,
      version:
        typeof rec.latestVersion === "string" && rec.latestVersion.length > 0
          ? rec.latestVersion
          : typeof rec.version === "string"
            ? rec.version
            : "0.0.0",
      summary: typeof rec.summary === "string" ? rec.summary : typeof rec.description === "string" ? rec.description : "",
      hasUpdate: rec.hasUpdate === true,
    });
  }
  return out;
}

function extractBundles(res: PluginLifecycleResult): BundleItem[] {
  const raw = Array.isArray(res.bundles) ? res.bundles : Array.isArray(res.items) ? res.items : [];
  const out: BundleItem[] = [];
  for (const row of raw) {
    if (row == null || typeof row !== "object") continue;
    const rec = row as Record<string, unknown>;
    const id = typeof rec.id === "string" ? rec.id : "";
    if (!id) continue;
    const plugins = Array.isArray(rec.plugins)
      ? rec.plugins.filter((x): x is string => typeof x === "string")
      : Array.isArray(rec.pluginIds)
        ? rec.pluginIds.filter((x): x is string => typeof x === "string")
        : [];
    out.push({
      id,
      name: typeof rec.name === "string" && rec.name.length > 0 ? rec.name : id,
      description: typeof rec.description === "string" ? rec.description : typeof rec.summary === "string" ? rec.summary : "",
      plugins,
      installedCount: typeof rec.installedCount === "number" ? rec.installedCount : undefined,
      totalCount: typeof rec.totalCount === "number" ? rec.totalCount : undefined,
    });
  }
  return out;
}

function lifecycleFeedback(res: PluginLifecycleResult, okFallback: string, errFallback: string): string {
  if (res.ok) {
    return typeof res.message === "string" && res.message.length > 0 ? res.message : okFallback;
  }
  if (typeof res.error === "string" && res.error.length > 0) return res.error;
  if (typeof res.message === "string" && res.message.length > 0) return res.message;
  return errFallback;
}

/** 插件中心主视图。 */
export function PluginsView(_props: { snapshot: Snapshot }) {
  const initial = loadPluginsFromBridge();
  const initialReg = pluginMarketHostApi.registryUrlGet();
  const activeTab = signal<PluginsTab>("installed");
  const detailTab = signal<DetailTab>("overview");
  const plugins = signal<PluginSummary[]>(initial.plugins);
  const loadError = signal<string>(initial.ok ? "" : (initial.error ?? "插件桥不可用"));
  const extStates = signal<Map<string, string>>(readExtensionStates());
  const query = signal("");
  const kindFilter = signal<KindFilter>("all");
  const categoryFilter = signal("all");
  const selectedId = signal<string>(initial.plugins.length > 0 ? initial.plugins[0].id : "");
  const restartRequired = signal(false);
  const feedback = signal("");
  const localPath = signal("");
  const registryUrl = signal(initialReg.customUrl ?? initialReg.url ?? "");
  const marketBusy = signal(false);
  const marketItems = signal<MarketItem[]>([]);
  const marketMessage = signal("");
  const updates = signal<PluginUpdateEntry[]>([]);
  const jobs = signal<PluginInstallProgressJob[]>([]);
  const detailCache = signal<PluginDetailResult | null>(null);
  const verifyFiles = signal<PluginVerifyFile[]>([]);
  const verifySummary = signal("");
  const bundlesBusy = signal(false);
  const bundleItems = signal<BundleItem[]>([]);
  const bundlesMessage = signal("");
  const confirmUninstallId = signal<string | null>(null);

  let pollTimer: ReturnType<typeof setInterval> | null = null;
  const stopPolling = () => {
    if (pollTimer != null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };
  cleanup(stopPolling);

  const ensurePolling = () => {
    if (pollTimer != null) return;
    pollTimer = setInterval(() => {
      const res = pluginMarketHostApi.installProgress();
      jobs.set(res.jobs);
      const active = res.jobs.some((j) => j.phase === "downloading" || j.phase === "installing");
      const done = res.jobs.find((j) => j.phase === "done");
      if (done != null) {
        feedback.set(done.message || "已安装 " + done.id);
        handleRefresh();
      }
      if (!active) stopPolling();
    }, 300);
  };

  const jobFor = (id: string) => jobs().find((j) => j.id === id) ?? null;

  const loadDetailFor = (id: string) => {
    if (!id) {
      detailCache.set(null);
      return;
    }
    detailCache.set(pluginMarketHostApi.pluginDetail(id));
  };

  const categories = () => {
    const seen = new Set<string>();
    const list: string[] = [];
    for (const p of plugins()) {
      if (p.category !== "" && !seen.has(p.category)) {
        seen.add(p.category);
        list.push(p.category);
      }
    }
    return list;
  };

  const filtered = () =>
    plugins().filter((p) => matchesFilter(p, query(), kindFilter(), categoryFilter()));

  const selected = () => {
    const id = selectedId();
    const list = plugins();
    if (list.length === 0) return null;
    return list.find((p) => p.id === id) ?? list[0];
  };

  const enabledCount = () => plugins().filter((p) => p.enabled).length;

  const handleRefresh = () => {
    const next = loadPluginsFromBridge();
    plugins.set(next.plugins);
    loadError.set(next.ok ? "" : (next.error ?? "插件桥不可用"));
    extStates.set(readExtensionStates());
    if (next.plugins.length > 0 && !next.plugins.some((p) => p.id === selectedId())) {
      selectedId.set(next.plugins[0].id);
    }
    feedback.set(next.ok ? "已刷新插件清单" : "");
  };

  const handleToggle = (plugin: PluginSummary) => {
    const outcome = togglePluginEnabled(plugin);
    if (!outcome.ok || outcome.plugin == null) {
      feedback.set(outcome.message);
      return;
    }
    const updated = outcome.plugin;
    const builtinApi = getBuiltinHostApi() ?? undefined;
    const matchedBuiltinId = BUILTIN_BIRDING_PLUGIN_IDS.includes(plugin.id)
      ? plugin.id
      : BUILTIN_BIRDING_PLUGIN_IDS.includes(plugin.legacyId)
        ? plugin.legacyId
        : null;
    if (matchedBuiltinId != null) {
      setBuiltinPluginEnabled(matchedBuiltinId, updated.enabled, builtinApi);
    } else if (plugin.builtin) {
      setBuiltinPluginEnabled(plugin.id, updated.enabled, builtinApi);
    }
    setPluginDisabledInRegistry(plugin.id, updated.enabled, plugin.legacyId);
    plugins.set(plugins().map((item) => (item.id === plugin.id ? updated : item)));
    if (outcome.restartRequired === true) {
      restartRequired.set(true);
    }
    feedback.set(outcome.message);
  };

  const handleRefreshRemote = () => {
    marketBusy.set(true);
    const url = registryUrl().trim();
    const res = url !== "" ? pluginMarketHostApi.refreshRemoteWithUrl(url) : pluginMarketHostApi.refreshRemote();
    const list = extractMarketItems(res);
    marketItems.set(list);
    updates.set(pluginMarketHostApi.checkUpdates().updates);
    const msg = lifecycleFeedback(res, list.length > 0 ? "已加载 " + String(list.length) + " 个扩展" : "远程市场暂无可用扩展", "远程市场暂不可用");
    marketMessage.set(msg);
    feedback.set(msg);
    marketBusy.set(false);
  };

  const handleSaveRegistryUrl = () => {
    const res = pluginMarketHostApi.registryUrlSet(registryUrl().trim());
    feedback.set(res.message || res.error || "已更新仓库源");
    if (res.ok) handleRefreshRemote();
  };

  const handleCheckUpdates = () => {
    const res = pluginMarketHostApi.checkUpdates();
    updates.set(res.updates);
    feedback.set(res.count > 0 ? "发现 " + String(res.count) + " 个更新" : "全部已是最新");
  };

  const handleUpdateAll = () => {
    const res = pluginMarketHostApi.updateAll();
    feedback.set(res.message || res.error || "已触发更新");
    if (res.count > 0) ensurePolling();
  };

  const handleCancelInstall = (id: string) => {
    const res = pluginMarketHostApi.cancelInstall(id);
    feedback.set(res.message || "已取消");
    jobs.set(pluginMarketHostApi.installProgress().jobs);
  };

  const handlePickPackageFile = async () => {
    try {
      if (typeof FileDialog?.openFile === "function") {
        const chosen = await FileDialog.openFile({ title: "选择插件包" });
        if (typeof chosen === "string" && chosen.length > 0) {
          localPath.set(chosen);
          const res = pluginMarketHostApi.installLocal(chosen);
          feedback.set(lifecycleFeedback(res, "已安装本地插件包", "本地安装失败"));
          if (res.ok) {
            localPath.set("");
            handleRefresh();
          }
          return;
        }
      }
      const pickerApi = Picker as unknown as { pickFile?: () => Promise<unknown>; pickFiles?: () => Promise<unknown> };
      const fn = typeof pickerApi.pickFiles === "function" ? pickerApi.pickFiles : pickerApi.pickFile;
      if (typeof fn === "function") {
        const picked = await fn();
        const first = Array.isArray(picked) ? picked[0] : picked;
        const p = first != null && typeof first === "object" ? (first as { path?: unknown }).path : undefined;
        if (typeof p === "string" && p.length > 0) {
          localPath.set(p);
          const res = pluginMarketHostApi.installLocal(p);
          feedback.set(lifecycleFeedback(res, "已安装本地插件包", "本地安装失败"));
          if (res.ok) {
            localPath.set("");
            handleRefresh();
          }
          return;
        }
      }
      const folderFn = (PluginApi as unknown as { pickFolder?: (j: string) => Promise<unknown> }).pickFolder;
      if (typeof folderFn === "function") {
        const res = (await folderFn(JSON.stringify({ title: "选择插件目录" }))) as { ok?: boolean; path?: string } | null;
        if (res?.ok && typeof res.path === "string" && res.path.length > 0) {
          localPath.set(res.path);
          const inst = pluginMarketHostApi.installLocal(res.path);
          feedback.set(lifecycleFeedback(inst, "已安装本地插件", "安装失败"));
          if (inst.ok) {
            localPath.set("");
            handleRefresh();
          }
        }
      }
    } catch (err) {
      feedback.set(err instanceof Error ? err.message : "选择文件失败");
    }
  };

  const handleRetryPlugin = (plugin: PluginSummary) => {
    try {
      const resetFn = (PluginApi as unknown as { resetCircuit?: (p: string, s: string) => unknown }).resetCircuit;
      if (typeof resetFn === "function") {
        for (const slot of plugin.slots) resetFn(plugin.id, slot);
      }
    } catch {
      // 忽略重置错误
    }
    handleRefresh();
    feedback.set("已重试: " + plugin.name);
  };

  const handleSavePluginSetting = (pluginId: string, key: string, value: unknown) => {
    try {
      const fn = (PluginApi as unknown as { settingsSet?: (p: string, k: string, v: unknown) => unknown }).settingsSet;
      if (typeof fn === "function") fn(pluginId, key, value);
      loadDetailFor(pluginId);
      feedback.set("已保存设置: " + key);
    } catch {
      feedback.set("保存设置失败");
    }
  };

  const handleLoadBundles = () => {
    bundlesBusy.set(true);
    const res = pluginMarketHostApi.bundles();
    const list = extractBundles(res);
    bundleItems.set(list);
    const msg = lifecycleFeedback(res, list.length > 0 ? "已加载 " + String(list.length) + " 个套装" : "暂无观鸟套装数据", "观鸟套装接口暂不可用");
    bundlesMessage.set(msg);
    feedback.set(msg);
    bundlesBusy.set(false);
  };

  const handleInstallLocal = () => {
    const path = localPath().trim();
    if (path.length === 0) {
      feedback.set("请先输入本地插件包路径");
      return;
    }
    const res = pluginMarketHostApi.installLocal(path);
    feedback.set(lifecycleFeedback(res, "已安装本地插件包", "本地安装失败"));
    if (res.ok) {
      localPath.set("");
      handleRefresh();
    }
  };

  const handleVerify = (pluginId: string) => {
    const res = pluginMarketHostApi.verify(pluginId);
    verifyFiles.set(Array.isArray(res.files) ? res.files : []);
    const msg = lifecycleFeedback(res, "校验通过: " + pluginId, "校验失败");
    verifySummary.set(msg);
    feedback.set(msg);
  };

  const handleExportReport = (pluginId: string) => {
    const res = pluginMarketHostApi.exportVerifyReport(pluginId);
    feedback.set(lifecycleFeedback(res, "已导出校验报告", "导出失败"));
  };

  const handleRollback = (pluginId: string) => {
    const res = pluginMarketHostApi.rollback(pluginId);
    feedback.set(lifecycleFeedback(res, "已回滚: " + pluginId, "回滚失败"));
    if (res.ok) handleRefresh();
  };

  const handleUninstall = (pluginId: string) => {
    confirmUninstallId.set(null);
    const res = pluginMarketHostApi.uninstall(pluginId);
    feedback.set(lifecycleFeedback(res, "已卸载: " + pluginId, "卸载失败"));
    if (res.ok) handleRefresh();
  };

  const handleInstallMarketItem = (item: MarketItem) => {
    const res = pluginMarketHostApi.installRemote(item.id);
    if (res.ok) {
      feedback.set(res.message || "已开始下载 " + item.name);
      ensurePolling();
    } else {
      feedback.set(res.error || "下载启动失败");
    }
  };

  const handleInstallBundle = (bundle: BundleItem) => {
    const path = localPath().trim();
    if (path.length === 0) {
      feedback.set("当前为离线安装模式，请先在「扩展市场」输入 " + bundle.name + " 离线包路径后安装");
      return;
    }
    const res = pluginMarketHostApi.installLocal(path);
    feedback.set(lifecycleFeedback(res, "已安装套装: " + bundle.name, "套装安装失败"));
    if (res.ok) {
      localPath.set("");
      handleRefresh();
    }
  };

  const handleReleaseMemory = () => {
    const res = pluginMarketHostApi.releaseInferenceMemory();
    feedback.set(lifecycleFeedback(res, "已释放推理内存", "释放推理内存失败"));
  };

  const handleTabChange = (next: PluginsTab) => {
    activeTab.set(next);
    if (next === "bundles" && bundleItems().length === 0 && bundlesMessage() === "") {
      handleLoadBundles();
    }
  };

  return (
    <View
      testID="plugins-view"
      accessible
      accessibilityLabel="插件中心"
      style={{
        flex: 1,
        minHeight: 0,
        minWidth: 0,
        flexDirection: "column",
        backgroundColor: token("background"),
      }}
    >
      <View
        testID="plugins-view-header"
        style={{
          minHeight: 40,
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          gap: 8,
          paddingHorizontal: 12,
          paddingVertical: 6,
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
        }}
      >
        <Text style={[{ flexShrink: 0 }, textStyle("body", "foreground", "600")]}>插件中心</Text>
        <Text
          testID="plugins-view-count"
          style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground", "500")]}
        >
          {"共 " + String(plugins().length) + " 个插件"}
        </Text>
        <Text
          testID="plugins-view-enabled-count"
          style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}
        >
          {"已启用 " + String(enabledCount())}
        </Text>
        <View style={{ flex: 1, minWidth: 0 }} />
        <If when={feedback() !== "" && !restartRequired()}>
          <Text
            testID="plugins-view-feedback"
            style={[{ flexShrink: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "primary")]}
          >
            {feedback()}
          </Text>
        </If>
        <Button
          testID="plugins-view-release-mem"
          label="释放内存"
          variant="ghost"
          size="sm"
          onPress={handleReleaseMemory}
        />
        <Button
          testID="plugins-view-refresh"
          icon="refresh"
          label="刷新"
          variant="secondary"
          size="sm"
          onPress={handleRefresh}
        />
      </View>

      <View
        testID="plugins-view-tabs-bar"
        style={{
          paddingHorizontal: 12,
          backgroundColor: token("background"),
        }}
      >
        <Tabs<PluginsTab>
          testID="plugins-view-tabs"
          ariaLabel="插件中心页签"
          value={activeTab()}
          onChange={handleTabChange}
          items={[
            { value: "installed", label: "已安装", count: plugins().length },
            { value: "market", label: "扩展市场" },
            { value: "bundles", label: "观鸟套装" },
          ]}
        />
      </View>

      <If when={restartRequired()}>
        <View
          testID="plugins-view-restart-note"
          style={{
            paddingHorizontal: 12,
            paddingVertical: 6,
            backgroundColor: token("selection"),
            borderBottomWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("primary"),
          }}
        >
          <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary") }}>
            {"重启生效"}
          </Text>
        </View>
      </If>

      <If when={activeTab() === "installed"}>
        <View style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column" }}>
          <View
            testID="plugins-view-filters"
            style={{
              minHeight: 36,
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 6,
              paddingHorizontal: 12,
              paddingVertical: 6,
              borderBottomWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
            }}
          >
            <CompositeInput
              testID="plugins-view-search"
              width={160}
              value={query()}
              placeholder="搜索插件"
              label="搜索插件"
              onChange={(v) => query.set(v)}
            />
            <Each of={KIND_FILTERS} key={(item) => item.id}>
              {(item) => (
                <Button
                  testID={"plugins-view-kind-" + item().id}
                  label={item().label}
                  size="sm"
                  variant={kindFilter() === item().id ? "primary" : "secondary"}
                  onPress={() => kindFilter.set(item().id)}
                />
              )}
            </Each>
            <If when={categories().length > 0}>
              <Button
                testID="plugins-view-category-all"
                label="全部类别"
                size="sm"
                variant={categoryFilter() === "all" ? "primary" : "ghost"}
                onPress={() => categoryFilter.set("all")}
              />
              <Each of={categories()} key={(cat) => cat}>
                {(cat) => (
                  <Button
                    testID={"plugins-view-category-" + cat()}
                    label={categoryLabel(cat())}
                    size="sm"
                    variant={categoryFilter() === cat() ? "primary" : "ghost"}
                    onPress={() => categoryFilter.set(cat())}
                  />
                )}
              </Each>
            </If>
          </View>

          <View style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "row" }}>
            <View
              testID="plugins-view-list-pane"
              style={{
                flex: 1,
                minWidth: 200,
                minHeight: 0,
                borderRightWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
              }}
            >
              <If
                when={loadError() === ""}
                else={
                  <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                    <EmptyState
                      testID="plugins-view-empty"
                      icon="puzzle"
                      title="插件清单暂不可用"
                      description={loadError()}
                    />
                  </View>
                }
              >
                <If
                  when={filtered().length > 0}
                  else={
                    <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                      <EmptyState testID="plugins-view-no-match" icon="puzzle" title="没有匹配的插件" />
                    </View>
                  }
                >
                  <Scroll
                    testID="plugins-view-list"
                    style={{ flex: 1, minHeight: 0 }}
                    contentStyle={{ flexDirection: "column", gap: 6, padding: 10 }}
                  >
                    <Each of={filtered()} key={(p) => p.id}>
                      {(p) => (
                        <View
                          testID={"plugins-view-item-" + p().id}
                          accessible
                          role="button"
                          accessibilityLabel={p().name}
                          focusable
                          onPress={() => {
                            selectedId.set(p().id);
                            verifyFiles.set([]);
                            verifySummary.set("");
                            loadDetailFor(p().id);
                          }}
                          style={[
                            cardSurface({ padding: 10, gap: 8 }),
                            {
                              flexDirection: "row",
                              alignItems: "center",
                              justifyContent: "space-between",
                              paddingVertical: 8,
                              backgroundColor: selected()?.id === p().id ? token("selection") : token("card"),
                              borderColor: selected()?.id === p().id ? token("primary") : token("border"),
                              boxShadow: cardShadow(),
                            },
                          ]}
                        >
                          <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                            <View style={{ flexDirection: "row", flexWrap: "nowrap", alignItems: "center", gap: 6, minWidth: 0 }}>
                              <Text
                                style={{
                                  flexShrink: 1,
                                  minWidth: 0,
                                  fontSize: TEXT.label,
                                  fontWeight: "600",
                                  color: token("foreground"),
                                  numberOfLines: 1,
                                  textOverflow: "ellipsis",
                                }}
                              >
                                {p().name}
                              </Text>
                              <Text style={{ flexShrink: 0, fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                                {"v" + p().version}
                              </Text>
                              <View style={{ flexShrink: 0 }}>
                                <Badge label={originBadge(p()).label} tone={originBadge(p()).tone} />
                              </View>
                              <View style={{ flexShrink: 0 }}>
                                <Badge label={stateBadge(p().state).label} tone={stateBadge(p().state).tone} />
                              </View>
                            </View>
                            <Text
                              style={{
                                fontSize: TEXT.caption,
                                color: token("muted-foreground"),
                                numberOfLines: 1,
                                textOverflow: "ellipsis",
                              }}
                            >
                              {p().summary !== "" ? p().summary : p().id}
                            </Text>
                          </View>
                          <Button
                            testID={"plugins-view-toggle-" + p().id}
                            label={p().enabled ? "禁用" : "启用"}
                            variant={p().enabled ? "secondary" : "primary"}
                            size="sm"
                            onPress={() => handleToggle(p())}
                          />
                        </View>
                      )}
                    </Each>
                  </Scroll>
                </If>
              </If>
            </View>

            <View
              testID="plugins-view-detail-pane"
              style={{ width: 220, flexShrink: 0, minHeight: 0, backgroundColor: token("background") }}
            >
              <If
                when={selected() != null}
                else={
                  <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                    <EmptyState icon="puzzle" title="选择插件查看详情" />
                  </View>
                }
              >
                <Scroll
                  testID="plugins-view-detail"
                  style={{ flex: 1, minHeight: 0 }}
                  contentStyle={{ flexDirection: "column", gap: 10, padding: 12 }}
                >
                  <View style={{ flexDirection: "column", gap: 4 }}>
                    <Text
                      testID="plugins-view-detail-name"
                      style={{ fontSize: TEXT.body, fontWeight: "600", color: token("foreground") }}
                    >
                      {selected()!.name}
                    </Text>
                    <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
                      {"v" + selected()!.version}
                    </Text>
                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4, marginTop: 2 }}>
                      <Badge label={originBadge(selected()!).label} tone={originBadge(selected()!).tone} />
                      <Badge label={stateBadge(selected()!.state).label} tone={stateBadge(selected()!.state).tone} />
                      <If
                        when={
                          selected()!.extensionId != null &&
                          extStates().get(selected()!.extensionId!) === "failed"
                        }
                      >
                        <Badge label="扩展异常" tone="danger" />
                      </If>
                    </View>
                  </View>

                  <If when={selected()!.summary !== ""}>
                    <Text
                      testID="plugins-view-detail-summary"
                      style={{ fontSize: TEXT.label, color: token("muted-foreground") }}
                    >
                      {selected()!.summary}
                    </Text>
                  </If>

                  <Tabs<DetailTab>
                    testID="plugins-view-detail-tabs"
                    ariaLabel="插件详情页签"
                    value={detailTab()}
                    onChange={(next) => {
                      detailTab.set(next);
                      if ((next === "overview" || next === "extensions" || next === "settings") && detailCache()?.id !== selected()!.id) {
                        loadDetailFor(selected()!.id);
                      }
                      if (next === "verify" && verifyFiles().length === 0) {
                        handleVerify(selected()!.id);
                      }
                    }}
                    items={[
                      { value: "overview", label: "概览" },
                      { value: "extensions", label: "扩展" },
                      { value: "settings", label: "设置" },
                      { value: "verify", label: "校验" },
                    ]}
                  />

                  <If when={detailTab() === "overview"}>
                    <View style={{ flexDirection: "column", gap: 8 }}>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6 }}>
                        <Button
                          testID="plugins-view-detail-toggle"
                          label={selected()!.enabled ? "禁用" : "启用"}
                          variant={selected()!.enabled ? "secondary" : "primary"}
                          size="sm"
                          onPress={() => handleToggle(selected()!)}
                        />
                        <If when={selected()!.state === "degraded" || (selected()!.extensionId != null && extStates().get(selected()!.extensionId!) === "failed")}>
                          <Button
                            testID="plugins-view-retry"
                            label="重试"
                            variant="secondary"
                            size="sm"
                            onPress={() => handleRetryPlugin(selected()!)}
                          />
                        </If>
                        <If when={findQuickOpenSlot(selected()!) != null}>
                          <Button
                            testID="plugins-view-detail-open"
                            label={findQuickOpenSlot(selected()!)!.label}
                            variant="secondary"
                            size="sm"
                            onPress={() => {
                              const target = findQuickOpenSlot(selected()!);
                              if (target != null) {
                                dispatchState({
                                  kind: "OpenDialog",
                                  dialog: { kind: "pluginModal", pluginId: selected()!.id, slotId: target.slotId },
                                });
                              }
                            }}
                          />
                        </If>
                      </View>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                        <Button testID="plugins-view-rollback" label="回滚" variant="secondary" size="sm" onPress={() => handleRollback(selected()!.id)} />
                        <Button testID="plugins-view-uninstall" label="卸载" variant="ghost" size="sm" onPress={() => confirmUninstallId.set(selected()!.id)} />
                      </View>
                      <If when={confirmUninstallId() === selected()!.id}>
                        <View
                          testID="plugins-view-uninstall-confirm"
                          style={{
                            flexDirection: "row",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 6,
                            paddingHorizontal: 8,
                            paddingVertical: 6,
                            borderRadius: RADIUS.inner,
                            backgroundColor: token("muted"),
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("pitta-danger"),
                          }}
                        >
                          <Text style={[{ flex: 1, minWidth: 0 }, textStyle("caption", "foreground")]}>确认卸载此插件？</Text>
                          <Button testID="plugins-view-uninstall-confirm-yes" label="确认卸载" variant="danger" size="sm" onPress={() => handleUninstall(selected()!.id)} />
                          <Button testID="plugins-view-uninstall-confirm-no" label="取消" variant="ghost" size="sm" onPress={() => confirmUninstallId.set(null)} />
                        </View>
                      </If>
                      <View style={cardSurface({ padding: 4, gap: 0 })}>
                        <KeyValueRow testID="plugins-view-meta-id" label="插件 ID" value={selected()!.id} />
                        <KeyValueRow testID="plugins-view-meta-legacy" label="兼容 ID" value={selected()!.legacyId} />
                        <KeyValueRow testID="plugins-view-meta-origin" label="来源" value={originDetailText(selected()!)} />
                        <KeyValueRow testID="plugins-view-meta-category" label="分类" value={categoryLabel(selected()!.category)} />
                        <KeyValueRow testID="plugins-view-meta-state" label="状态" value={stateBadge(selected()!.state).label} />
                      </View>
                      <If when={(detailCache()?.dependencies?.requires?.length ?? 0) > 0 || (detailCache()?.dependencies?.recommends?.length ?? 0) > 0}>
                        <View style={{ gap: 4 }}>
                          <Text style={textStyle("caption", "muted-foreground", "600")}>依赖</Text>
                          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                            <Each of={detailCache()?.dependencies?.requires ?? []} key={(d) => "req:" + d}>
                              {(d) => <Badge label={d()} tone="warning" />}
                            </Each>
                            <Each of={detailCache()?.dependencies?.recommends ?? []} key={(d) => "rec:" + d}>
                              {(d) => <Badge label={d()} tone="neutral" />}
                            </Each>
                          </View>
                        </View>
                      </If>
                    </View>
                  </If>

                  <If when={detailTab() === "extensions"}>
                    <View style={{ flexDirection: "column", gap: 8 }}>
                      <View style={{ flexDirection: "column", gap: 4 }}>
                        <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("muted-foreground") }}>
                          {permissionsSummary(selected()!.permissions)}
                        </Text>
                        <If when={selected()!.permissions.length > 0}>
                          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                            <Each of={selected()!.permissions} key={(perm) => perm}>
                              {(perm) => <Badge label={perm()} tone="neutral" />}
                            </Each>
                          </View>
                        </If>
                      </View>
                      <View style={{ flexDirection: "column", gap: 4 }}>
                        <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("muted-foreground") }}>
                          {selected()!.slots.length > 0 ? "声明槽位" : "声明槽位: 无"}
                        </Text>
                        <If when={selected()!.slots.length > 0}>
                          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                            <Each of={selected()!.slots} key={(slot) => slot}>
                              {(slot) => <Badge label={slot()} tone="info" />}
                            </Each>
                          </View>
                        </If>
                      </View>
                      <If when={(detailCache()?.extensions?.length ?? 0) > 0}>
                        <View style={{ flexDirection: "column", gap: 4 }}>
                          <Text style={textStyle("caption", "muted-foreground", "600")}>扩展点</Text>
                          <Each of={detailCache()?.extensions ?? []} key={(e, idx) => e.point + ":" + String(idx)}>
                            {(e) => <KeyValueRow label={e().point} value={e().driver ?? "-"} />}
                          </Each>
                        </View>
                      </If>
                    </View>
                  </If>

                  <If when={detailTab() === "settings"}>
                    <View testID="plugins-view-settings-schema" style={{ flexDirection: "column", gap: 8 }}>
                      <If
                        when={(detailCache()?.settingsSchema?.length ?? 0) > 0}
                        else={<Text style={textStyle("caption", "muted-foreground")}>无声明式设置项</Text>}
                      >
                        <Each of={detailCache()?.settingsSchema ?? []} key={(f) => f.key}>
                          {(f) => {
                            const curVal = () => detailCache()?.settingsValues?.[f().key] ?? f().defaultValue;
                            return (
                              <View style={{ gap: 4 }}>
                                <If when={f().kind === "toggle"}>
                                  <ToggleRow
                                    label={f().label}
                                    checked={curVal() === true}
                                    onChange={(checked) => handleSavePluginSetting(selected()!.id, f().key, checked)}
                                  />
                                </If>
                                <If when={f().kind === "select"}>
                                  <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                                    <Each of={f().options ?? []} key={(o) => o.value}>
                                      {(o) => (
                                        <Button
                                          label={o().label}
                                          size="sm"
                                          variant={curVal() === o().value ? "primary" : "secondary"}
                                          onPress={() => handleSavePluginSetting(selected()!.id, f().key, o().value)}
                                        />
                                      )}
                                    </Each>
                                  </View>
                                </If>
                                <If when={f().kind === "text" || f().kind === "number" || f().kind === "slider"}>
                                  <CompositeInput
                                    label={f().label}
                                    value={curVal() != null ? String(curVal()) : ""}
                                    placeholder={f().placeholder ?? f().label}
                                    onChange={(v) => handleSavePluginSetting(selected()!.id, f().key, f().kind === "text" ? v : Number(v))}
                                  />
                                </If>
                              </View>
                            );
                          }}
                        </Each>
                      </If>
                    </View>
                  </If>

                  <If when={detailTab() === "verify"}>
                    <View testID="plugins-view-verify-panel" style={{ flexDirection: "column", gap: 6 }}>
                      <View style={{ flexDirection: "row", gap: 6 }}>
                        <Button testID="plugins-view-verify" label="重新校验" variant="secondary" size="sm" onPress={() => handleVerify(selected()!.id)} />
                        <Button testID="plugins-view-export-report" label="导出报告" variant="secondary" size="sm" onPress={() => handleExportReport(selected()!.id)} />
                      </View>
                      <If when={verifySummary() !== ""}>
                        <Text style={textStyle("caption", "muted-foreground")}>{verifySummary()}</Text>
                      </If>
                      <Each of={verifyFiles()} key={(f) => f.path}>
                        {(f) => (
                          <View
                            style={{
                              padding: 6,
                              gap: 2,
                              borderRadius: RADIUS.inner,
                              borderWidth: HAIRLINE,
                              borderStyle: "solid",
                              borderColor: token(f().ok ? "border" : "destructive"),
                              backgroundColor: token("card"),
                            }}
                          >
                            <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 4 }}>
                              <Text style={[{ flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "foreground")]}>
                                {f().path}
                              </Text>
                              <Badge label={f().ok ? "通过" : "异常"} tone={f().ok ? "success" : "danger"} />
                            </View>
                            <If when={f().reason != null && f().reason !== ""}>
                              <Text style={textStyle("caption", "danger")}>{f().reason ?? ""}</Text>
                            </If>
                          </View>
                        )}
                      </Each>
                    </View>
                  </If>
                </Scroll>
              </If>
            </View>
          </View>
        </View>
      </If>

      <If when={activeTab() === "market"}>
        <View testID="plugins-view-market" style={{ flex: 1, minHeight: 0, flexDirection: "column", padding: 12, gap: 10 }}>
          <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 }}>
            <CompositeInput
              testID="plugins-registry-url"
              width={240}
              value={registryUrl()}
              placeholder="仓库源 URL"
              label="仓库源 URL"
              onChange={(v) => registryUrl.set(v)}
            />
            <Button
              testID="plugins-registry-save"
              label="保存源"
              variant="secondary"
              size="sm"
              onPress={handleSaveRegistryUrl}
            />
            <Button
              testID="plugins-market-refresh"
              icon="refresh"
              label={marketBusy() ? "刷新中..." : "刷新远程"}
              variant="primary"
              size="sm"
              disabled={marketBusy()}
              onPress={handleRefreshRemote}
            />
            <Button
              testID="plugins-check-updates"
              label="检查更新"
              variant="secondary"
              size="sm"
              onPress={handleCheckUpdates}
            />
            <If when={updates().length > 0}>
              <Button
                testID="plugins-update-all"
                label={"全部更新 " + String(updates().length)}
                variant="primary"
                size="sm"
                onPress={handleUpdateAll}
              />
            </If>
            <Button
              testID="plugins-install-local-btn"
              icon="download"
              label="选择本地包安装"
              variant="secondary"
              size="sm"
              onPress={() => {
                if (localPath().trim() !== "") handleInstallLocal();
                else void handlePickPackageFile();
              }}
            />
          </View>
          <If
            when={marketItems().length > 0}
            else={
              <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                <EmptyState
                  testID="plugins-market-empty"
                  icon="puzzle"
                  title="扩展市场"
                  description={marketMessage() || undefined}
                  action={<Button label="刷新远程" variant="secondary" size="sm" onPress={handleRefreshRemote} />}
                />
              </View>
            }
          >
            <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ flexDirection: "column", gap: 6 }}>
              <Each of={marketItems()} key={(item) => item.id}>
                {(item) => {
                  const activeJob = () => jobFor(item().id);
                  const isDownloading = () => {
                    const j = activeJob();
                    return j != null && (j.phase === "downloading" || j.phase === "installing");
                  };
                  return (
                    <View
                      testID={"plugins-market-item-" + item().id}
                      style={cardSurface({ padding: 10, gap: 6 })}
                    >
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                            <Text style={textStyle("label", "foreground", "600")}>{item().name}</Text>
                            <Text style={textStyle("caption", "muted-foreground")}>{"v" + item().version}</Text>
                            <If when={item().hasUpdate === true}>
                              <Badge label="可更新" tone="warning" />
                            </If>
                          </View>
                          <Text style={textStyle("caption", "muted-foreground")}>{item().summary || item().id}</Text>
                        </View>
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 0 }}>
                          <If
                            when={isDownloading()}
                            else={
                              <Button
                                testID={"plugins-market-install-" + item().id}
                                label={item().hasUpdate ? "更新" : "安装"}
                                variant="primary"
                                size="sm"
                                onPress={() => handleInstallMarketItem(item())}
                              />
                            }
                          >
                            <Button
                              testID={"plugins-market-cancel-" + item().id}
                              label="取消"
                              variant="danger"
                              size="sm"
                              onPress={() => handleCancelInstall(item().id)}
                            />
                          </If>
                          <Button
                            testID={"plugins-market-verify-" + item().id}
                            label="校验"
                            variant="secondary"
                            size="sm"
                            onPress={() => handleVerify(item().id)}
                          />
                        </View>
                      </View>
                      <If when={activeJob() != null}>
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                          <View style={{ flex: 1, height: 4, borderRadius: 2, backgroundColor: token("muted"), overflow: "hidden" }}>
                            <View
                              style={{
                                height: 4,
                                width: `${Math.round((activeJob()?.progress ?? 0) * 100)}%`,
                                backgroundColor: token("primary"),
                              }}
                            />
                          </View>
                          <Text style={textStyle("caption", "muted-foreground")}>
                            {activeJob()?.message || String(Math.round((activeJob()?.progress ?? 0) * 100)) + "%"}
                          </Text>
                        </View>
                      </If>
                    </View>
                  );
                }}
              </Each>
            </Scroll>
          </If>
        </View>
      </If>

      <If when={activeTab() === "bundles"}>
        <View testID="plugins-view-bundles" style={{ flex: 1, minHeight: 0, flexDirection: "column", padding: 12, gap: 10 }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <Button
              testID="plugins-bundles-refresh"
              icon="refresh"
              label={bundlesBusy() ? "加载中..." : "刷新套装"}
              variant="secondary"
              size="sm"
              disabled={bundlesBusy()}
              onPress={handleLoadBundles}
            />
            <Text style={textStyle("caption", "muted-foreground")}>
              {bundlesMessage()}
            </Text>
          </View>
          <If
            when={bundleItems().length > 0}
            else={
              <View style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
                <EmptyState
                  testID="plugins-bundles-empty"
                  icon="layers"
                  title="观鸟套装"
                  description={bundlesMessage() || undefined}
                />
              </View>
            }
          >
            <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ flexDirection: "column", gap: 6 }}>
              <Each of={bundleItems()} key={(b) => b.id}>
                {(bundle) => (
                  <View
                    testID={"plugins-bundle-item-" + bundle().id}
                    style={cardSurface({ padding: 10, gap: 4 })}
                  >
                    <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                      <Text style={textStyle("label", "foreground", "600")}>{bundle().name}</Text>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 0 }}>
                        <If when={bundle().totalCount != null}>
                          <Text style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
                            {"已装 " + String(bundle().installedCount ?? 0) + "/" + String(bundle().totalCount ?? 0)}
                          </Text>
                        </If>
                        <Button
                          testID={"plugins-bundle-install-" + bundle().id}
                          label="安装套装"
                          variant="primary"
                          size="sm"
                          onPress={() => handleInstallBundle(bundle())}
                        />
                      </View>
                    </View>
                    <If when={bundle().description !== ""}>
                      <Text style={textStyle("caption", "muted-foreground")}>{bundle().description}</Text>
                    </If>
                    <If when={bundle().plugins.length > 0}>
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                        <Each of={bundle().plugins} key={(pid) => pid}>
                          {(pid) => <Badge label={pid()} tone="info" />}
                        </Each>
                      </View>
                    </If>
                  </View>
                )}
              </Each>
            </Scroll>
          </If>
        </View>
      </If>
    </View>
  );
}
