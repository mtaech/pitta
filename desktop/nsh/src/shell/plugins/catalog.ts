// 插件清单与状态辅助：供 PluginsDialog 与 PluginsView 共享加载、筛选文案、状态徽标与启停逻辑。
import { Extensions } from "nsh/extensions";
import { PluginApi } from "pitta-native";
import type { BadgeTone } from "../../kit";

export type PluginKind = "extension" | "extension_worker" | "process";
export type PluginState = "running" | "disabled" | "process_ready" | "degraded";
export type PluginOrigin = "builtin" | "external_override" | "external" | "process";

export type PluginSummary = {
  id: string;
  legacyId: string;
  extensionId: string | null;
  name: string;
  version: string;
  kind: PluginKind;
  category: string;
  summary: string;
  permissions: string[];
  slots: string[];
  enabled: boolean;
  state: PluginState;
  builtin: boolean;
  origin: PluginOrigin;
  overridden: boolean;
  overriddenOrigin?: string;
  overriddenVersion?: string;
};

export type PluginToggleOutcome = {
  ok: boolean;
  plugin?: PluginSummary;
  restartRequired?: boolean;
  message: string;
};

type PluginApiShape = {
  list?: () => unknown;
  setEnabled?: (id: string, enabled: boolean) => unknown;
};

/** 读取 nsh 扩展运行时状态表（不可用时返回空 Map）。 */
export function readExtensionStates(): Map<string, string> {
  const map = new Map<string, string>();
  try {
    const ext = Extensions as unknown as { list?: () => unknown };
    if (typeof ext.list !== "function") return map;
    const raw = ext.list();
    if (!Array.isArray(raw)) return map;
    for (const item of raw) {
      if (item != null && typeof item === "object") {
        const rec = item as { id?: unknown; state?: unknown };
        if (typeof rec.id === "string" && typeof rec.state === "string") {
          map.set(rec.id, rec.state);
        }
      }
    }
  } catch {
    // 扩展运行时不可用时忽略
  }
  return map;
}

/** 从 PluginApi.list() 读取并规范化插件清单。 */
export function loadPluginsFromBridge(): { ok: boolean; plugins: PluginSummary[]; error?: string } {
  try {
    const api = PluginApi as unknown as PluginApiShape;
    if (typeof api.list !== "function") {
      return { ok: false, plugins: [], error: "当前环境未提供 PluginApi.list。" };
    }
    const raw = api.list() as { plugins?: unknown } | null | undefined;
    if (raw == null || typeof raw !== "object" || !Array.isArray(raw.plugins)) {
      return { ok: false, plugins: [], error: "插件清单返回格式异常。" };
    }
    const list: PluginSummary[] = [];
    for (const item of raw.plugins) {
      if (item == null || typeof item !== "object") continue;
      const p = item as Record<string, unknown>;
      if (typeof p.id !== "string" || typeof p.name !== "string") continue;
      const kind: PluginKind =
        p.kind === "extension" || p.kind === "extension_worker" || p.kind === "process"
          ? p.kind
          : "process";
      const state: PluginState =
        p.state === "running" || p.state === "disabled" || p.state === "process_ready" || p.state === "degraded"
          ? p.state
          : p.enabled === false
            ? "disabled"
            : kind === "process"
              ? "process_ready"
              : "running";
      const origin: PluginOrigin =
        p.origin === "builtin" || p.origin === "external_override" || p.origin === "external" || p.origin === "process"
          ? p.origin
          : kind === "process"
            ? "process"
            : "external";
      const isBuiltin = p.builtin === true || origin === "builtin" || origin === "external_override";
      const overridden = p.overridden === true || origin === "external_override";
      list.push({
        id: p.id,
        legacyId: typeof p.legacyId === "string" ? p.legacyId : p.id,
        extensionId: typeof p.extensionId === "string" ? p.extensionId : null,
        name: p.name,
        version: typeof p.version === "string" ? p.version : "0.0.0",
        kind,
        category: typeof p.category === "string" ? p.category : "",
        summary: typeof p.summary === "string" ? p.summary : "",
        permissions: Array.isArray(p.permissions) ? p.permissions.filter((x): x is string => typeof x === "string") : [],
        slots: Array.isArray(p.slots) ? p.slots.filter((x): x is string => typeof x === "string") : [],
        enabled: p.enabled !== false,
        state,
        builtin: isBuiltin,
        origin,
        overridden,
        overriddenOrigin: typeof p.overriddenOrigin === "string" ? p.overriddenOrigin : undefined,
        overriddenVersion: typeof p.overriddenVersion === "string" ? p.overriddenVersion : undefined,
      });
    }
    return { ok: true, plugins: list };
  } catch (err) {
    return { ok: false, plugins: [], error: err instanceof Error ? err.message : "读取插件清单失败。" };
  }
}

/** 安全调用 PluginApi.setEnabled 切换插件启停，返回统一结果对象。 */
export function togglePluginEnabled(plugin: PluginSummary): PluginToggleOutcome {
  try {
    const api = PluginApi as unknown as PluginApiShape;
    if (typeof api.setEnabled !== "function") {
      return { ok: false, message: "当前环境未提供 PluginApi.setEnabled。" };
    }
    const nextEnabled = !plugin.enabled;
    const result = api.setEnabled(plugin.id, nextEnabled) as {
      ok?: unknown;
      enabled?: unknown;
      restartRequired?: unknown;
      state?: unknown;
      error?: unknown;
    } | null | undefined;
    if (result == null || result.ok !== true) {
      return {
        ok: false,
        message: result != null && typeof result.error === "string" ? result.error : "切换插件状态失败。",
      };
    }
    const updatedState: PluginState =
      result.state === "running" || result.state === "disabled" || result.state === "process_ready" || result.state === "degraded"
        ? result.state
        : nextEnabled
          ? plugin.kind === "process"
            ? "process_ready"
            : "running"
          : "disabled";
    const updated: PluginSummary = {
      ...plugin,
      enabled: result.enabled === true,
      state: updatedState,
    };
    const isPureBuiltin = plugin.builtin && !plugin.overridden;
    const restartRequired = isPureBuiltin
      ? false
      : result.restartRequired === true || plugin.kind === "extension";
    return {
      ok: true,
      plugin: updated,
      restartRequired,
      message: restartRequired
        ? "已更新 " + plugin.name + "，重启生效"
        : "已" + (nextEnabled ? "启用 " : "禁用 ") + plugin.name,
    };
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : "切换插件状态失败。",
    };
  }
}

/** 插件来源徽标（内置 / 已被外部覆盖 / 外部 / 进程）。 */
export function originBadge(plugin: PluginSummary): { label: string; tone: BadgeTone } {
  if (plugin.overridden || plugin.origin === "external_override") {
    return { label: "已被外部覆盖", tone: "warning" };
  }
  if (plugin.builtin || plugin.origin === "builtin") {
    return { label: "内置", tone: "info" };
  }
  if (plugin.kind === "process" || plugin.origin === "process") {
    return { label: "进程", tone: "neutral" };
  }
  return { label: "外部", tone: "neutral" };
}

/** 插件来源简短说明（用于详情页）。 */
export function originDetailText(plugin: PluginSummary): string {
  if (plugin.overridden || plugin.origin === "external_override") {
    const parts = ["已被外部覆盖"];
    if (plugin.overriddenOrigin) parts.push(plugin.overriddenOrigin);
    if (plugin.overriddenVersion) parts.push("v" + plugin.overriddenVersion);
    return parts.join(" ");
  }
  if (plugin.builtin || plugin.origin === "builtin") return "应用内置";
  if (plugin.kind === "process" || plugin.origin === "process") return "本地进程";
  return "外部扩展";
}

/** 插件形态短标签。 */
export function kindLabel(kind: PluginKind): string {
  if (kind === "extension") return "扩展";
  if (kind === "extension_worker") return "协同";
  return "进程";
}

/** 插件分类中文标签。 */
export function categoryLabel(cat: string): string {
  switch (cat) {
    case "recognition":
      return "识别";
    case "view":
      return "视图";
    case "interop":
      return "互通";
    case "studio":
      return "工坊";
    case "culling":
      return "选片";
    case "sync":
      return "同步";
    case "tagging":
      return "标注";
    case "enhance":
      return "增强";
    default:
      return cat !== "" ? cat : "其他";
  }
}

/** 插件运行状态徽标。 */
export function stateBadge(state: PluginState): { label: string; tone: BadgeTone } {
  switch (state) {
    case "running":
      return { label: "运行中", tone: "success" };
    case "process_ready":
      return { label: "就绪", tone: "info" };
    case "degraded":
      return { label: "降级", tone: "warning" };
    default:
      return { label: "已禁用", tone: "neutral" };
  }
}

/** 权限列表摘要文本。 */
export function permissionsSummary(permissions: readonly string[]): string {
  if (permissions.length === 0) return "权限: 无";
  return "权限: " + permissions.join(", ");
}
