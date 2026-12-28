// 插件管理对话框：已安装 / 扩展市场 / 观鸟套装三页签，支持启停切换与生命周期操作。
// 由 PluginApi.list() 驱动，并可选叠加 Extensions.list() 状态；启停调用 PluginApi.setEnabled。
import { cleanup, Picker, Scroll, signal, Text, token, View } from "nsh";
import { FileDialog } from "nsh/desktop";
import { PluginApi } from "pitta-native";
import { Badge, Button, CompositeInput, EmptyState, Tabs } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import {
  loadPluginsFromBridge,
  originBadge,
  permissionsSummary,
  readExtensionStates,
  stateBadge,
  togglePluginEnabled,
  type PluginKind,
  type PluginState,
  type PluginSummary,
} from "../plugins/catalog";
import { BUILTIN_BIRDING_PLUGIN_IDS, setBuiltinPluginEnabled } from "../plugins/builtins";
import {
  getBuiltinHostApi,
  pluginMarketHostApi,
  setPluginDisabledInRegistry,
  type PluginInstallProgressJob,
  type PluginLifecycleResult,
  type PluginUpdateEntry,
} from "../plugins/hostApi";
import { cardSurface, textStyle } from "../style";
import { BodyText, DialogFrame } from "./DialogFrame";

export type { PluginKind, PluginState, PluginSummary };
type DialogTab = "installed" | "market" | "bundles";

function lifecycleMsg(res: PluginLifecycleResult, okText: string, errText: string): string {
  if (res.ok) return typeof res.message === "string" && res.message.length > 0 ? res.message : okText;
  if (typeof res.error === "string" && res.error.length > 0) return res.error;
  if (typeof res.message === "string" && res.message.length > 0) return res.message;
  return errText;
}

function PluginRow(props: {
  plugin: PluginSummary;
  extState?: string;
  confirmingUninstall: boolean;
  onToggle: (plugin: PluginSummary) => void;
  onRetry: (plugin: PluginSummary) => void;
  onVerify: (id: string) => void;
  onRollback: (id: string) => void;
  onRequestUninstall: (id: string) => void;
  onConfirmUninstall: (id: string) => void;
  onCancelUninstall: () => void;
}) {
  const badge = () => stateBadge(props.plugin.state);
  const origin = () => originBadge(props.plugin);
  return (
    <View
      testID={"plugins-row-" + props.plugin.id}
      style={{
        flexDirection: "column",
        gap: 6,
        paddingHorizontal: 10,
        paddingVertical: 8,
        borderRadius: RADIUS.inner,
        backgroundColor: token("pitta-list"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("pitta-row-border"),
      }}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          minWidth: 0,
        }}
      >
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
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
              {props.plugin.name}
            </Text>
            <Text style={{ flexShrink: 0, fontSize: TEXT.caption, color: token("muted-foreground"), fontVariant: ["tabular-nums"] }}>
              {"v" + props.plugin.version}
            </Text>
            <View style={{ flexShrink: 0 }}>
              <Badge label={origin().label} tone={origin().tone} />
            </View>
            <View style={{ flexShrink: 0 }}>
              <Badge label={badge().label} tone={badge().tone} />
            </View>
            <If when={props.extState === "failed"}>
              <View style={{ flexShrink: 0 }}>
                <Badge label="扩展异常" tone="danger" />
              </View>
            </If>
          </View>
          <Text
            style={{
              fontSize: TEXT.caption,
              color: token("muted-foreground"),
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {permissionsSummary(props.plugin.permissions)}
          </Text>
        </View>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 4, flexShrink: 0 }}>
          <If when={props.plugin.state === "degraded" || props.extState === "failed"}>
            <Button
              testID={"plugins-retry-" + props.plugin.id}
              label="重试"
              variant="secondary"
              size="sm"
              onPress={() => props.onRetry(props.plugin)}
            />
          </If>
          <Button
            testID={"plugins-verify-" + props.plugin.id}
            label="校验"
            variant="ghost"
            size="sm"
            onPress={() => props.onVerify(props.plugin.id)}
          />
          <Button
            testID={"plugins-rollback-" + props.plugin.id}
            label="回滚"
            variant="ghost"
            size="sm"
            onPress={() => props.onRollback(props.plugin.id)}
          />
          <Button
            testID={"plugins-uninstall-" + props.plugin.id}
            label="卸载"
            variant="ghost"
            size="sm"
            onPress={() => props.onRequestUninstall(props.plugin.id)}
          />
          <Button
            testID={"plugins-toggle-" + props.plugin.id}
            label={props.plugin.enabled ? "禁用" : "启用"}
            variant={props.plugin.enabled ? "secondary" : "primary"}
            size="sm"
            onPress={() => props.onToggle(props.plugin)}
          />
        </View>
      </View>
      <If when={props.confirmingUninstall}>
        <View
          testID={"plugins-uninstall-confirm-" + props.plugin.id}
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "flex-end",
            gap: 6,
            paddingTop: 4,
            borderTopWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
          }}
        >
          <Text style={[{ flex: 1, minWidth: 0 }, textStyle("caption", "foreground")]}>
            {"确认卸载 " + props.plugin.name + "？"}
          </Text>
          <Button
            testID={"plugins-uninstall-confirm-yes-" + props.plugin.id}
            label="确认卸载"
            variant="danger"
            size="sm"
            onPress={() => props.onConfirmUninstall(props.plugin.id)}
          />
          <Button
            testID={"plugins-uninstall-confirm-no-" + props.plugin.id}
            label="取消"
            variant="ghost"
            size="sm"
            onPress={() => props.onCancelUninstall()}
          />
        </View>
      </If>
    </View>
  );
}

function PluginSection(props: {
  testID: string;
  title: string;
  plugins: PluginSummary[];
  extStates: Map<string, string>;
  confirmUninstallId: string | null;
  onToggle: (plugin: PluginSummary) => void;
  onRetry: (plugin: PluginSummary) => void;
  onVerify: (id: string) => void;
  onRollback: (id: string) => void;
  onRequestUninstall: (id: string) => void;
  onConfirmUninstall: (id: string) => void;
  onCancelUninstall: () => void;
}) {
  return (
    <View
      testID={props.testID}
      style={cardSurface({ padding: 10, gap: 6 })}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <Text style={textStyle("body", "foreground", "600")}>{props.title}</Text>
        <Text style={textStyle("caption", "muted-foreground")}>{String(props.plugins.length) + " 项"}</Text>
      </View>
      <If
        when={props.plugins.length > 0}
        else={<BodyText>{"暂无该类型插件。"}</BodyText>}
      >
        <View style={{ flexDirection: "column", gap: 4 }}>
          <Each of={props.plugins} key={(p) => p.id}>
            {(p) => (
              <PluginRow
                plugin={p()}
                extState={p().extensionId != null ? props.extStates.get(p().extensionId!) : undefined}
                confirmingUninstall={props.confirmUninstallId === p().id}
                onToggle={props.onToggle}
                onRetry={props.onRetry}
                onVerify={props.onVerify}
                onRollback={props.onRollback}
                onRequestUninstall={props.onRequestUninstall}
                onConfirmUninstall={props.onConfirmUninstall}
                onCancelUninstall={props.onCancelUninstall}
              />
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

export function PluginsDialog(props: { onClose: () => void }) {
  const initial = loadPluginsFromBridge();
  const initialReg = pluginMarketHostApi.registryUrlGet();
  const activeTab = signal<DialogTab>("installed");
  const plugins = signal<PluginSummary[]>(initial.plugins);
  const loadError = signal<string>(initial.ok ? "" : (initial.error ?? "插件桥不可用"));
  const restartRequired = signal(false);
  const feedback = signal("");
  const localPath = signal("");
  const registryUrl = signal(initialReg.customUrl ?? initialReg.url ?? "");
  const marketItems = signal<Array<{ id: string; name: string; version: string; summary: string; hasUpdate?: boolean }>>([]);
  const updates = signal<PluginUpdateEntry[]>([]);
  const jobs = signal<PluginInstallProgressJob[]>([]);
  const bundleItems = signal<Array<{ id: string; name: string; summary: string; installedCount?: number; totalCount?: number }>>([]);
  const marketMsg = signal("");
  const bundlesMsg = signal("");
  const extStates = signal<Map<string, string>>(readExtensionStates());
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
      const finished = res.jobs.find((j) => j.phase === "done");
      if (finished != null) {
        feedback.set(finished.message || "已安装 " + finished.id);
        reload();
      }
      if (!active) {
        stopPolling();
      }
    }, 300);
  };

  const jobFor = (id: string) => jobs().find((j) => j.id === id) ?? null;

  const extensionsList = () => plugins().filter((p) => p.kind === "extension" || p.kind === "extension_worker");
  const processList = () => plugins().filter((p) => p.kind === "process");

  const reload = () => {
    const next = loadPluginsFromBridge();
    plugins.set(next.plugins);
    loadError.set(next.ok ? "" : (next.error ?? "插件桥不可用"));
    extStates.set(readExtensionStates());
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

  const handleRetry = (plugin: PluginSummary) => {
    try {
      const resetFn = (PluginApi as unknown as { resetCircuit?: (p: string, s: string) => unknown }).resetCircuit;
      if (typeof resetFn === "function") {
        for (const slot of plugin.slots) {
          resetFn(plugin.id, slot);
        }
      }
    } catch {
      // 忽略重置错误
    }
    reload();
    feedback.set("已重试: " + plugin.name);
  };

  const handleVerify = (id: string) => {
    const res = pluginMarketHostApi.verify(id);
    feedback.set(lifecycleMsg(res, "校验通过: " + id, "校验失败"));
  };

  const handleExportReport = (id: string) => {
    const res = pluginMarketHostApi.exportVerifyReport(id);
    feedback.set(lifecycleMsg(res, "已导出校验报告", "导出失败"));
  };

  const handleRollback = (id: string) => {
    const res = pluginMarketHostApi.rollback(id);
    feedback.set(lifecycleMsg(res, "已回滚: " + id, "回滚失败"));
    if (res.ok) reload();
  };

  const handleUninstall = (id: string) => {
    confirmUninstallId.set(null);
    const res = pluginMarketHostApi.uninstall(id);
    feedback.set(lifecycleMsg(res, "已卸载: " + id, "卸载失败"));
    if (res.ok) reload();
  };

  const handleInstallMarketItem = (item: { id: string; name: string }) => {
    const res = pluginMarketHostApi.installRemote(item.id);
    if (res.ok) {
      feedback.set(res.message || "已开始下载 " + item.name);
      ensurePolling();
    } else {
      feedback.set(res.error || "下载启动失败");
    }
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
          feedback.set(lifecycleMsg(res, "已安装本地插件包", "本地安装失败"));
          if (res.ok) {
            localPath.set("");
            reload();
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
          feedback.set(lifecycleMsg(res, "已安装本地插件包", "本地安装失败"));
          if (res.ok) {
            localPath.set("");
            reload();
          }
          return;
        }
      }
      const folderFn = (PluginApi as unknown as { pickFolder?: (j: string) => Promise<unknown> }).pickFolder;
      if (typeof folderFn === "function") {
        const res = (await folderFn(JSON.stringify({ title: "选择插件目录" }))) as { ok?: boolean; path?: string; cancelled?: boolean } | null;
        if (res?.ok && typeof res.path === "string" && res.path.length > 0) {
          localPath.set(res.path);
          const inst = pluginMarketHostApi.installLocal(res.path);
          feedback.set(lifecycleMsg(inst, "已安装本地插件", "安装失败"));
          if (inst.ok) {
            localPath.set("");
            reload();
          }
        }
      }
    } catch (err) {
      feedback.set(err instanceof Error ? err.message : "选择文件失败");
    }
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

  const handleInstallBundle = (bundle: { id: string; name: string }) => {
    const p = localPath().trim();
    if (!p) {
      feedback.set("当前为离线安装模式，请先在「扩展市场」输入 " + bundle.name + " 离线包路径");
      return;
    }
    const res = pluginMarketHostApi.installLocal(p);
    feedback.set(lifecycleMsg(res, "已安装套装: " + bundle.name, "套装安装失败"));
    if (res.ok) {
      localPath.set("");
      reload();
    }
  };

  const handleRefreshRemote = () => {
    const url = registryUrl().trim();
    const res = url !== "" ? pluginMarketHostApi.refreshRemoteWithUrl(url) : pluginMarketHostApi.refreshRemote();
    const rawItems: unknown[] = Array.isArray(res.items) ? res.items : [];
    const list = rawItems
      .filter((x): x is Record<string, unknown> => x != null && typeof x === "object" && typeof (x as Record<string, unknown>).id === "string")
      .map((rec) => ({
        id: String(rec.id),
        name: typeof rec.name === "string" && rec.name.length > 0 ? rec.name : String(rec.id),
        version: typeof rec.latestVersion === "string" ? rec.latestVersion : typeof rec.version === "string" ? rec.version : "0.0.0",
        summary: typeof rec.summary === "string" ? rec.summary : "",
        hasUpdate: rec.hasUpdate === true,
      }));
    marketItems.set(list);
    updates.set(pluginMarketHostApi.checkUpdates().updates);
    const msg = lifecycleMsg(res, list.length > 0 ? "已加载 " + String(list.length) + " 个扩展" : "远程市场暂无可用扩展", "远程市场暂不可用");
    marketMsg.set(msg);
    feedback.set(msg);
  };

  const handleBundles = () => {
    const res = pluginMarketHostApi.bundles();
    const rawBundles: unknown[] = Array.isArray(res.bundles) ? res.bundles : [];
    const list = rawBundles
      .filter((x): x is Record<string, unknown> => x != null && typeof x === "object" && typeof (x as Record<string, unknown>).id === "string")
      .map((rec) => ({
        id: String(rec.id),
        name: typeof rec.name === "string" && rec.name.length > 0 ? rec.name : String(rec.id),
        plugins: Array.isArray(rec.plugins) ? (rec.plugins.filter((p): p is string => typeof p === "string")) : [],
        summary: typeof rec.summary === "string" ? rec.summary : "",
        installedCount: typeof rec.installedCount === "number" ? rec.installedCount : undefined,
        totalCount: typeof rec.totalCount === "number" ? rec.totalCount : undefined,
      }));
    bundleItems.set(list);
    const msg = lifecycleMsg(res, list.length > 0 ? "已加载 " + String(list.length) + " 个套装" : "暂无观鸟套装数据", "观鸟套装接口暂不可用");
    bundlesMsg.set(msg);
    feedback.set(msg);
  };

  const handleInstallLocal = () => {
    const p = localPath().trim();
    if (!p) {
      feedback.set("请先输入本地插件包路径");
      return;
    }
    const res = pluginMarketHostApi.installLocal(p);
    feedback.set(lifecycleMsg(res, "已安装本地插件包", "本地安装失败"));
    if (res.ok) {
      localPath.set("");
      reload();
    }
  };

  const handleReleaseMemory = () => {
    const res = pluginMarketHostApi.releaseInferenceMemory();
    feedback.set(lifecycleMsg(res, "已释放推理内存", "释放推理内存失败"));
  };

  const footerHint = () => {
    if (restartRequired()) return "重启生效";
    if (feedback() !== "") return feedback();
    return "共 " + String(plugins().length) + " 个插件";
  };

  return (
    <DialogFrame
      testID="plugins-dialog"
      title="插件"
      size="lg"
      hint={footerHint()}
      cancelLabel="关闭"
      onClose={() => props.onClose()}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <Tabs<DialogTab>
          testID="plugins-dialog-tabs"
          ariaLabel="插件管理页签"
          value={activeTab()}
          onChange={(next) => {
            activeTab.set(next);
            if (next === "bundles" && bundlesMsg() === "") handleBundles();
          }}
          items={[
            { value: "installed", label: "已安装", count: plugins().length },
            { value: "market", label: "扩展市场" },
            { value: "bundles", label: "观鸟套装" },
          ]}
        />
        <Button
          testID="plugins-dialog-release-mem"
          label="释放推理内存"
          variant="ghost"
          size="sm"
          onPress={handleReleaseMemory}
        />
      </View>

      <If when={restartRequired()}>
        <View
          testID="plugins-restart-note"
          style={{
            paddingHorizontal: 10,
            paddingVertical: 6,
            borderRadius: RADIUS.inner,
            backgroundColor: token("selection"),
            borderWidth: HAIRLINE,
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
        <If
          when={loadError() === ""}
          else={
            <EmptyState
              testID="plugins-empty"
              icon="dot"
              title="插件清单暂不可用"
              description={loadError()}
            />
          }
        >
          <View testID="plugins-count" style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <Text style={textStyle("caption", "muted-foreground")}>
              {"共 " + String(plugins().length) + " 个插件（扩展包 " + String(extensionsList().length) + " / 进程插件 " + String(processList().length) + "）"}
            </Text>
            <If when={feedback() !== "" && !restartRequired()}>
              <Text testID="plugins-feedback" style={textStyle("caption", "primary")}>{feedback()}</Text>
            </If>
          </View>
          <Scroll style={{ maxHeight: 420, flexShrink: 1, minHeight: 0 }}>
            <View style={{ flexDirection: "column", gap: 10 }}>
              <PluginSection
                testID="plugins-section-extensions"
                title="扩展包"
                plugins={extensionsList()}
                extStates={extStates()}
                confirmUninstallId={confirmUninstallId()}
                onToggle={handleToggle}
                onRetry={handleRetry}
                onVerify={handleVerify}
                onRollback={handleRollback}
                onRequestUninstall={(id) => confirmUninstallId.set(id)}
                onConfirmUninstall={handleUninstall}
                onCancelUninstall={() => confirmUninstallId.set(null)}
              />
              <PluginSection
                testID="plugins-section-process"
                title="进程插件"
                plugins={processList()}
                extStates={extStates()}
                confirmUninstallId={confirmUninstallId()}
                onToggle={handleToggle}
                onRetry={handleRetry}
                onVerify={handleVerify}
                onRollback={handleRollback}
                onRequestUninstall={(id) => confirmUninstallId.set(id)}
                onConfirmUninstall={handleUninstall}
                onCancelUninstall={() => confirmUninstallId.set(null)}
              />
            </View>
          </Scroll>
        </If>
      </If>

      <If when={activeTab() === "market"}>
        <View testID="plugins-dialog-market" style={{ flexDirection: "column", gap: 10 }}>
          <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 }}>
            <CompositeInput
              testID="plugins-dialog-registry-url"
              width={240}
              value={registryUrl()}
              placeholder="仓库源 URL"
              label="仓库源 URL"
              onChange={(v) => registryUrl.set(v)}
            />
            <Button
              testID="plugins-dialog-registry-save"
              label="保存源"
              variant="secondary"
              size="sm"
              onPress={handleSaveRegistryUrl}
            />
            <Button
              testID="plugins-dialog-refresh-remote"
              icon="refresh"
              label="刷新远程"
              variant="primary"
              size="sm"
              onPress={handleRefreshRemote}
            />
            <Button
              testID="plugins-dialog-check-updates"
              label="检查更新"
              variant="secondary"
              size="sm"
              onPress={handleCheckUpdates}
            />
            <If when={updates().length > 0}>
              <Button
                testID="plugins-dialog-update-all"
                label={"全部更新 " + String(updates().length)}
                variant="primary"
                size="sm"
                onPress={handleUpdateAll}
              />
            </If>
            <Button
              testID="plugins-dialog-install-local"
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
          <If when={localPath().trim() !== ""}>
            <Text style={textStyle("caption", "muted-foreground")}>{localPath()}</Text>
          </If>
          <If
            when={marketItems().length > 0}
            else={
              <EmptyState
                testID="plugins-dialog-market-empty"
                icon="puzzle"
                title="扩展市场"
                description={marketMsg() || undefined}
                action={<Button label="刷新远程" variant="secondary" size="sm" onPress={handleRefreshRemote} />}
              />
            }
          >
            <Scroll style={{ maxHeight: 320, flexShrink: 1, minHeight: 0 }}>
              <View style={{ flexDirection: "column", gap: 6 }}>
                <Each of={marketItems()} key={(item) => item.id}>
                  {(item) => {
                    const activeJob = () => jobFor(item().id);
                    const isDownloading = () => {
                      const j = activeJob();
                      return j != null && (j.phase === "downloading" || j.phase === "installing");
                    };
                    return (
                      <View
                        style={{
                          flexDirection: "column",
                          gap: 4,
                          paddingHorizontal: 10,
                          paddingVertical: 8,
                          borderRadius: RADIUS.inner,
                          backgroundColor: token("pitta-list"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("pitta-row-border"),
                        }}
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
                                  label={item().hasUpdate ? "更新" : "安装"}
                                  variant="primary"
                                  size="sm"
                                  onPress={() => handleInstallMarketItem(item())}
                                />
                              }
                            >
                              <Button
                                label="取消"
                                variant="danger"
                                size="sm"
                                onPress={() => handleCancelInstall(item().id)}
                              />
                            </If>
                            <Button label="校验" variant="secondary" size="sm" onPress={() => handleVerify(item().id)} />
                            <Button label="报告" variant="ghost" size="sm" onPress={() => handleExportReport(item().id)} />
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
              </View>
            </Scroll>
          </If>
        </View>
      </If>

      <If when={activeTab() === "bundles"}>
        <View testID="plugins-dialog-bundles" style={{ flexDirection: "column", gap: 10 }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <Button
              testID="plugins-dialog-refresh-bundles"
              icon="refresh"
              label="刷新套装"
              variant="secondary"
              size="sm"
              onPress={handleBundles}
            />
          </View>
          <If
            when={bundleItems().length > 0}
            else={
              <EmptyState
                testID="plugins-dialog-bundles-empty"
                icon="layers"
                title="观鸟套装"
                description={bundlesMsg() || undefined}
              />
            }
          >
            <Scroll style={{ maxHeight: 320, flexShrink: 1, minHeight: 0 }}>
              <View style={{ flexDirection: "column", gap: 6 }}>
                <Each of={bundleItems()} key={(b) => b.id}>
                  {(bundle) => (
                    <View
                      style={{
                        flexDirection: "column",
                        gap: 2,
                        paddingHorizontal: 10,
                        paddingVertical: 8,
                        borderRadius: RADIUS.inner,
                        backgroundColor: token("pitta-list"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("pitta-row-border"),
                      }}
                    >
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <Text style={textStyle("label", "foreground", "600")}>{bundle().name}</Text>
                        <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 0 }}>
                          <If when={bundle().totalCount != null}>
                            <Text style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
                              {"已装 " + String(bundle().installedCount ?? 0) + "/" + String(bundle().totalCount ?? 0)}
                            </Text>
                          </If>
                          <Button label="安装套装" variant="primary" size="sm" onPress={() => handleInstallBundle(bundle())} />
                        </View>
                      </View>
                      <If when={bundle().summary !== ""}>
                        <Text style={textStyle("caption", "muted-foreground")}>{bundle().summary}</Text>
                      </If>
                    </View>
                  )}
                </Each>
              </View>
            </Scroll>
          </If>
        </View>
      </If>
    </DialogFrame>
  );
}
