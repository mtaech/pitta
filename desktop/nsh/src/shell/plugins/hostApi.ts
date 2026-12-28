// 扩展宿主 API（PittaHostApi v1.0）与扩展注册表。
// 所有注册与回调调用都包在 try/catch 内，防止单个异常扩展拖垮宿主。
import { signal, type Component } from "nsh";
import * as PittaNative from "pitta-native";
import { PluginApi, StateApi } from "pitta-native";
import { shellUi } from "../state";

export type ExtensionSource = "builtin" | "external";

export type PanelKind =
  | "tool_window"
  | "inspector_section"
  | "center_view"
  | "status_widget"
  | "popover"
  | "settings_page";

export type PanelPlacement = "left" | "right" | "bottom" | "center";

export type RegisteredPanel = {
  pluginId: string;
  legacyId?: string;
  slotId: string;
  title: string;
  kind: PanelKind;
  placement?: PanelPlacement;
  order?: number;
  visibleWhen?: string;
  source: ExtensionSource;
  render: Component;
};

export const BUILTIN_MENU_IDS = ["file", "view", "tools"] as const;
export type BuiltinMenuId = (typeof BUILTIN_MENU_IDS)[number];

export type MenuAnchor = "first" | "last" | `before:${string}` | `after:${string}`;

export type RegisteredMenu = {
  pluginId: string;
  id: string;
  label: string;
  anchor?: MenuAnchor | string;
  order?: number;
  visibleWhen?: string;
  source: ExtensionSource;
};

export type RegisteredMenuItem = {
  pluginId: string;
  id: string;
  testID?: string;
  menuId: string;
  label: string;
  icon?: string;
  shortcut?: string;
  anchor?: MenuAnchor | string;
  order?: number;
  separatorBefore?: boolean;
  separatorAfter?: boolean;
  checked?: boolean | (() => boolean);
  disabled?: boolean | (() => boolean);
  visibleWhen?: string;
  enableWhen?: string;
  source: ExtensionSource;
  run: () => void;
};

export type RegisteredAction = {
  pluginId: string;
  id: string;
  label: string;
  group?: string;
  icon?: string;
  shortcut?: string;
  anchor?: MenuAnchor | string;
  priority?: number;
  separatorBefore?: boolean;
  separatorAfter?: boolean;
  visibleWhen?: string;
  enableWhen?: string;
  source: ExtensionSource;
  run: () => void;
};

export type RegisteredDialog = {
  pluginId: string;
  slotId: string;
  title: string;
  selfFramed?: boolean;
  source: ExtensionSource;
  render: Component;
};

export type RegisteredEventHook = {
  pluginId: string;
  event: string;
  description?: string;
  source: ExtensionSource;
  run: (payload: unknown) => void;
};

export type OverrideRecord = {
  kind: "panel" | "dialog" | "action" | "menu" | "menu_item";
  slotOrId: string;
  panelKind?: PanelKind;
  builtinPluginId: string;
  externalPluginId: string;
};

export type HostApiOptions = {
  source?: ExtensionSource;
};

export type PittaHostApi = {
  version: "pitta-host-1.0";
  apiVersion: "1.0";
  snapshot: () => unknown;
  shell: () => unknown;
  dispatch: (command: string) => unknown;
  notify: (message: string, isError?: boolean) => void;
  openCenterView: (viewId: string) => void;
  openToolWindow: (slotId: string, placement?: "left" | "right" | "bottom") => void;
  openDialog: (dialogId: string, pluginId?: string) => void;
  closeDialog: () => void;
  register: (panel: Component) => void;
  registerPanel: (spec: {
    pluginId: string;
    legacyId?: string;
    slotId: string;
    title: string;
    kind: "tool_window" | "inspector_section" | "center_view" | "status_widget" | "popover" | "settings_page";
    placement?: "left" | "right" | "bottom" | "center";
    order?: number;
    visibleWhen?: string;
    render: Component;
  }) => void;
  registerAction: (spec: {
    pluginId: string;
    id: string;
    label: string;
    group?: string;
    icon?: string;
    shortcut?: string;
    anchor?: MenuAnchor | string;
    priority?: number;
    separatorBefore?: boolean;
    separatorAfter?: boolean;
    visibleWhen?: string;
    enableWhen?: string;
    run: () => void;
  }) => void;
  registerDialog: (spec: {
    pluginId: string;
    slotId: string;
    title: string;
    selfFramed?: boolean;
    render: Component;
  }) => void;
  registerMenu: (spec: Omit<RegisteredMenu, "source">) => void;
  registerMenuItem: (spec: Omit<RegisteredMenuItem, "source">) => void;
  registerEventHook?: (spec: Omit<RegisteredEventHook, "source">) => void;
};

export type ConditionContext = {
  hasSelection?: boolean;
  writableDir?: boolean;
  extensions?: readonly string[];
};

/** Wave 3 新增状态命令联合类型。 */
export type Wave3Command =
  | { kind: "RunImageTaggers" }
  | { kind: "ToggleRegionSelect"; enabled?: boolean }
  | { kind: "CenterSubject" }
  | { kind: "FindSimilar" }
  | { kind: "ExtractEmbeddings" }
  | { kind: "ToggleSemanticBar"; open?: boolean }
  | { kind: "StartCopy"; dest?: string }
  | { kind: "CancelCopy" }
  | { kind: "SetSpeciesFilter"; species: string | null }
  | { kind: "SetLocationFilter"; location: string | null }
  | { kind: "SetClientTitleBar"; enabled: boolean };

/** 物种名录增强字段（StateApi.species() 单项）。 */
export type EnrichedSpeciesEntry = {
  name: string;
  count: number;
  latinName?: string | null;
  family?: string | null;
  isLifer?: boolean;
  protection?: string | null;
};

/** 足迹点位增强字段（StateApi.footprint() 单项）。 */
export type EnrichedFootprintEntry = {
  lat: number;
  lng: number;
  count: number;
  locationName?: string | null;
  species?: string[];
};

/** 剪贴板图片复制结果。 */
export type ClipboardCopyResult = {
  ok: boolean;
  path?: string;
  bytes?: number;
  mime?: string;
  error?: string;
};

/** 剪贴板图片读取结果。 */
export type ClipboardReadImageResult = {
  ok: boolean;
  empty?: boolean;
  dataUri?: string;
  base64?: string;
  mime?: string;
  width?: number;
  height?: number;
  bytes?: number;
  path?: string;
  error?: string;
};

/** 扩展市场目录项。 */
export type PluginMarketItem = {
  id: string;
  name: string;
  category?: string;
  summary?: string;
  vendor?: string;
  license?: string;
  commercialOk?: boolean;
  estimatedRamMb?: number;
  latestVersion?: string;
  sizeBytes?: number;
  archive?: string;
};

/** 观鸟套装条目。 */
export type PluginBundleItem = {
  id: string;
  name: string;
  summary?: string;
  plugins: string[];
  approxTotalBytes?: number;
  estimatedRamMb?: number;
  installedCount?: number;
  totalCount?: number;
};

/** 插件文件校验结果项。 */
export type PluginVerifyFile = {
  path: string;
  ok: boolean;
  reason?: string;
};

/** 插件市场刷新结果。 */
export type PluginRefreshRemoteResult = {
  ok: boolean;
  source?: "remote" | "builtin" | "builtin_fallback";
  offline?: boolean;
  updatedAt?: string;
  items?: PluginMarketItem[];
  message?: string;
  error?: string;
};

/** 插件套装列表结果。 */
export type PluginBundlesResult = {
  ok: boolean;
  bundles?: PluginBundleItem[];
  error?: string;
};

/** 本地安装插件结果。 */
export type PluginInstallLocalResult = {
  ok: boolean;
  id?: string;
  name?: string;
  version?: string;
  message?: string;
  error?: string;
};

/** 插件完整性校验结果。 */
export type PluginVerifyResult = {
  ok: boolean;
  id?: string;
  verified?: boolean;
  totalFiles?: number;
  mismatchedFiles?: number;
  files?: PluginVerifyFile[];
  message?: string;
  error?: string;
};

/** 插件回滚结果。 */
export type PluginRollbackResult = {
  ok: boolean;
  id?: string;
  version?: string;
  message?: string;
  error?: string;
};

/** 插件卸载结果。 */
export type PluginUninstallResult = {
  ok: boolean;
  id?: string;
  message?: string;
  error?: string;
};

/** 释放推理内存结果。 */
export type PluginReleaseMemoryResult = {
  ok: boolean;
  released?: boolean;
  hadRecognizer?: boolean;
  hadTagger?: boolean;
  hadDenoiser?: boolean;
  hadUpscaler?: boolean;
  hadAudio?: boolean;
  brokerCleared?: boolean;
  message?: string;
  error?: string;
};

/** 插件市场生命周期通用结果。 */
export type PluginLifecycleResult = {
  ok: boolean;
  error?: string;
  message?: string;
  items?: PluginMarketItem[];
  bundles?: PluginBundleItem[];
  verified?: boolean;
  released?: boolean;
  [key: string]: unknown;
};

function resolveClipboardApi(): Record<string, unknown> | null {
  const ns = PittaNative as unknown as Record<string, unknown>;
  const api = ns.ClipboardApi;
  return api != null && typeof api === "object" ? (api as Record<string, unknown>) : null;
}

function resolvePluginApi(): Record<string, unknown> {
  return PluginApi as unknown as Record<string, unknown>;
}

function callNativeRecord(
  target: Record<string, unknown> | null,
  method: string,
  args: unknown[],
  missingMessage: string,
): Record<string, unknown> {
  const fn = target?.[method];
  if (typeof fn !== "function") {
    return { ok: false, error: missingMessage };
  }
  try {
    const raw = (fn as (...a: unknown[]) => unknown)(...args);
    if (raw != null && typeof raw === "object") {
      return raw as Record<string, unknown>;
    }
    return { ok: Boolean(raw) };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** 剪贴板图像桥封装（ClipboardApi.{copySelectedImage,readImage}），无原生实现或无头环境安全降级。 */
export const clipboardHostApi = {
  available(): boolean {
    const api = resolveClipboardApi();
    return api != null && (typeof api.copySelectedImage === "function" || typeof api.readImage === "function");
  },
  copySelectedImage(): ClipboardCopyResult {
    const raw = callNativeRecord(resolveClipboardApi(), "copySelectedImage", [], "当前环境未提供 ClipboardApi.copySelectedImage");
    return {
      ok: raw.ok === true,
      path: typeof raw.path === "string" ? raw.path : undefined,
      bytes: typeof raw.bytes === "number" && Number.isFinite(raw.bytes) ? raw.bytes : undefined,
      mime: typeof raw.mime === "string" ? raw.mime : undefined,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  copyText(text: string): { ok: boolean; error?: string } {
    const raw = callNativeRecord(resolveClipboardApi(), "copyText", [text], "当前环境未提供 ClipboardApi.copyText");
    return {
      ok: raw.ok === true,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  readImage(): ClipboardReadImageResult {
    const raw = callNativeRecord(resolveClipboardApi(), "readImage", [], "当前环境未提供 ClipboardApi.readImage");
    return {
      ok: raw.ok === true,
      empty: raw.empty === true,
      dataUri: typeof raw.dataUri === "string" ? raw.dataUri : undefined,
      base64: typeof raw.base64 === "string" ? raw.base64 : undefined,
      mime: typeof raw.mime === "string" ? raw.mime : undefined,
      width: typeof raw.width === "number" && Number.isFinite(raw.width) ? raw.width : undefined,
      height: typeof raw.height === "number" && Number.isFinite(raw.height) ? raw.height : undefined,
      bytes: typeof raw.bytes === "number" && Number.isFinite(raw.bytes) ? raw.bytes : undefined,
      path: typeof raw.path === "string" ? raw.path : undefined,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
};

/** 插件市场扩展详情类型。 */
export type PluginSettingSchemaField = {
  key: string;
  label: string;
  kind: "toggle" | "slider" | "select" | "text" | "number";
  defaultValue?: unknown;
  description?: string | null;
  min?: number | null;
  max?: number | null;
  step?: number | null;
  secret?: boolean;
  placeholder?: string | null;
  options?: { value: string; label: string }[];
};

export type PluginDetailResult = {
  ok: boolean;
  id?: string;
  name?: string;
  version?: string;
  license?: string;
  commercialOk?: boolean;
  estimatedRamMb?: number | null;
  installDir?: string | null;
  dependencies?: { requires: string[]; recommends: string[]; enhances: string[] };
  extensions?: { point: string; driver?: string | null }[];
  permissions?: string[];
  settingsSchema?: PluginSettingSchemaField[];
  settingsValues?: Record<string, unknown>;
  error?: string;
};

export type PluginInstallProgressJob = {
  id: string;
  version: string;
  phase: "downloading" | "installing" | "done" | "error" | "cancelled";
  downloadedBytes: number;
  totalBytes: number;
  progress: number;
  error?: string | null;
  message?: string | null;
};

export type PluginUpdateEntry = {
  id: string;
  name: string;
  currentVersion: string;
  latestVersion: string;
  sizeBytes?: number;
  archive?: string;
};

/** 插件市场生命周期桥封装（PluginApi.*）。 */
export const pluginMarketHostApi = {
  refreshRemote(): PluginRefreshRemoteResult {
    const raw = callNativeRecord(resolvePluginApi(), "refreshRemote", [], "当前环境未提供 PluginApi.refreshRemote");
    return { ...(raw as PluginRefreshRemoteResult), ok: raw.ok === true };
  },
  refreshRemoteWithUrl(url: string): PluginRefreshRemoteResult {
    const api = resolvePluginApi();
    if (typeof api.refreshRemoteWithUrl === "function") {
      const raw = callNativeRecord(api, "refreshRemoteWithUrl", [url], "当前环境未提供 PluginApi.refreshRemoteWithUrl");
      return { ...(raw as PluginRefreshRemoteResult), ok: raw.ok === true };
    }
    return this.refreshRemote();
  },
  registryUrlGet(): { ok: boolean; url?: string; customUrl?: string; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "registryUrlGet", [], "当前环境未提供 PluginApi.registryUrlGet");
    return {
      ok: raw.ok === true,
      url: typeof raw.url === "string" ? raw.url : "",
      customUrl: typeof raw.customUrl === "string" ? raw.customUrl : "",
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  registryUrlSet(url: string): { ok: boolean; url?: string; message?: string; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "registryUrlSet", [url], "当前环境未提供 PluginApi.registryUrlSet");
    return {
      ok: raw.ok === true,
      url: typeof raw.url === "string" ? raw.url : "",
      message: typeof raw.message === "string" ? raw.message : undefined,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  installRemote(pluginId: string): { ok: boolean; started?: boolean; id?: string; version?: string; message?: string; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "installRemote", [pluginId], "当前环境未提供 PluginApi.installRemote");
    return { ...(raw as Record<string, unknown>), ok: raw.ok === true } as { ok: boolean; started?: boolean; id?: string; version?: string; message?: string; error?: string };
  },
  installProgress(pluginId = ""): { ok: boolean; jobs: PluginInstallProgressJob[]; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "installProgress", [pluginId], "当前环境未提供 PluginApi.installProgress");
    return {
      ok: raw.ok === true,
      jobs: Array.isArray(raw.jobs) ? (raw.jobs as PluginInstallProgressJob[]) : [],
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  cancelInstall(pluginId: string): { ok: boolean; cancelled?: boolean; message?: string; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "cancelInstall", [pluginId], "当前环境未提供 PluginApi.cancelInstall");
    return {
      ok: raw.ok === true,
      cancelled: raw.cancelled === true,
      message: typeof raw.message === "string" ? raw.message : undefined,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  checkUpdates(): { ok: boolean; count: number; updates: PluginUpdateEntry[]; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "checkUpdates", [], "当前环境未提供 PluginApi.checkUpdates");
    const updates = Array.isArray(raw.updates) ? (raw.updates as PluginUpdateEntry[]) : [];
    return {
      ok: raw.ok === true,
      count: typeof raw.count === "number" ? raw.count : updates.length,
      updates,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  updateAll(): { ok: boolean; count: number; started: string[]; message?: string; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "updateAll", [], "当前环境未提供 PluginApi.updateAll");
    const started = Array.isArray(raw.started) ? (raw.started as string[]) : [];
    return {
      ok: raw.ok === true,
      count: typeof raw.count === "number" ? raw.count : started.length,
      started,
      message: typeof raw.message === "string" ? raw.message : undefined,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  pluginDetail(pluginId: string): PluginDetailResult {
    const raw = callNativeRecord(resolvePluginApi(), "pluginDetail", [pluginId], "当前环境未提供 PluginApi.pluginDetail");
    return { ...(raw as PluginDetailResult), ok: raw.ok === true };
  },
  exportVerifyReport(pluginId: string): { ok: boolean; path?: string; reportJson?: string; message?: string; error?: string } {
    const raw = callNativeRecord(resolvePluginApi(), "exportVerifyReport", [pluginId], "当前环境未提供 PluginApi.exportVerifyReport");
    return {
      ok: raw.ok === true,
      path: typeof raw.path === "string" ? raw.path : undefined,
      reportJson: typeof raw.reportJson === "string" ? raw.reportJson : undefined,
      message: typeof raw.message === "string" ? raw.message : undefined,
      error: typeof raw.error === "string" ? raw.error : undefined,
    };
  },
  bundles(): PluginBundlesResult {
    const raw = callNativeRecord(resolvePluginApi(), "bundles", [], "当前环境未提供 PluginApi.bundles");
    return { ...(raw as PluginBundlesResult), ok: raw.ok === true };
  },
  installLocal(pathOrJson: string): PluginInstallLocalResult {
    const raw = callNativeRecord(resolvePluginApi(), "installLocal", [pathOrJson], "当前环境未提供 PluginApi.installLocal");
    return { ...(raw as PluginInstallLocalResult), ok: raw.ok === true };
  },
  verify(pluginId: string): PluginVerifyResult {
    const raw = callNativeRecord(resolvePluginApi(), "verify", [pluginId], "当前环境未提供 PluginApi.verify");
    return { ...(raw as PluginVerifyResult), ok: raw.ok === true };
  },
  rollback(pluginId: string): PluginRollbackResult {
    const raw = callNativeRecord(resolvePluginApi(), "rollback", [pluginId], "当前环境未提供 PluginApi.rollback");
    return { ...(raw as PluginRollbackResult), ok: raw.ok === true };
  },
  uninstall(pluginId: string): PluginUninstallResult {
    const raw = callNativeRecord(resolvePluginApi(), "uninstall", [pluginId], "当前环境未提供 PluginApi.uninstall");
    return { ...(raw as PluginUninstallResult), ok: raw.ok === true };
  },
  releaseInferenceMemory(): PluginReleaseMemoryResult {
    const raw = callNativeRecord(resolvePluginApi(), "releaseInferenceMemory", [], "当前环境未提供 PluginApi.releaseInferenceMemory");
    return { ...(raw as PluginReleaseMemoryResult), ok: raw.ok === true };
  },
};

export type ExtensionActivationRecord = {
  id: string;
  ok: boolean;
  error?: string;
};

export type ExtensionRegistryState = {
  legacyPanels: Component[];
  panels: RegisteredPanel[];
  actions: RegisteredAction[];
  dialogs: RegisteredDialog[];
  menus: RegisteredMenu[];
  menuItems: RegisteredMenuItem[];
  eventHooks: RegisteredEventHook[];
  overrides: OverrideRecord[];
  disabledBuiltins: string[];
  activations: ExtensionActivationRecord[];
  errors: string[];
  version: number;
};

const PANEL_SLOT_ALIASES: Record<string, readonly string[]> = {
  species: ["species", "species_atlas"],
  species_atlas: ["species_atlas", "species"],
  review: ["review", "subject_review"],
  subject_review: ["subject_review", "review"],
  timeline: ["timeline", "audio_spectrogram"],
  audio_spectrogram: ["audio_spectrogram", "timeline"],
};

const CANONICAL_PANEL_SLOTS: Record<string, string> = {
  species: "species_atlas",
  review: "subject_review",
  timeline: "audio_spectrogram",
};

function canonicalPanelSlot(slotId: string): string {
  return CANONICAL_PANEL_SLOTS[slotId] ?? slotId;
}

function canonicalPanelKey(kind: PanelKind, slotId: string): string {
  return kind + ":" + canonicalPanelSlot(slotId);
}

const KNOWN_PLUGIN_ID_PAIRS: ReadonlyArray<readonly [string, string]> = [
  ["com.pitta.ext.recognition-workbench", "pitta.recognition.workbench"],
  ["com.pitta.ext.birding-atlas", "pitta.bundled.birding-atlas"],
  ["com.pitta.ext.footprint-map", "pitta.bundled.footprint-map"],
  ["com.pitta.ext.multimodal-media", "pitta.bundled.multimodal-media"],
  ["com.pitta.ext.birding-records", "pitta.bundled.birding-records"],
  ["com.pitta.ext.ebird-sync", "pitta.bundled.ebird-sync"],
  ["com.pitta.ext.birdreport-sync", "pitta.bundled.birdreport-sync"],
  ["com.pitta.ext.bird-pose-tagger", "pitta.bundled.bird-pose-tagger"],
  ["com.pitta.ext.archive-ingest", "pitta.bundled.archive-ingest"],
  ["com.pitta.ext.export-studio", "pitta.bundled.export-studio"],
  ["com.pitta.ext.xmp-interop", "pitta.bundled.xmp-interop"],
  ["com.pitta.ext.duplicates", "pitta.bundled.duplicates"],
  ["com.pitta.ext.nest-sync", "pitta.bundled.nest-sync"],
  ["com.pitta.ext.smart-cull", "pitta.bundled.smart-cull"],
];

function expandPluginIdAliases(pluginId: string, legacyId?: string): string[] {
  const out = new Set<string>();
  const addOne = (raw: string | undefined) => {
    if (!raw || raw.length === 0) return;
    out.add(raw);
    for (const [extId, legId] of KNOWN_PLUGIN_ID_PAIRS) {
      if (raw === extId) out.add(legId);
      else if (raw === legId) out.add(extId);
    }
    if (raw.startsWith("com.pitta.ext.")) {
      const slug = raw.slice("com.pitta.ext.".length);
      if (slug.length > 0) out.add("pitta.bundled." + slug);
    } else if (raw.startsWith("pitta.bundled.")) {
      const slug = raw.slice("pitta.bundled.".length);
      if (slug.length > 0) out.add("com.pitta.ext." + slug);
    }
  };
  addOne(pluginId);
  addOne(legacyId);
  return Array.from(out);
}

let rawBuiltinPanels: RegisteredPanel[] = [];
let rawExternalPanels: RegisteredPanel[] = [];
let rawBuiltinActions: RegisteredAction[] = [];
let rawExternalActions: RegisteredAction[] = [];
let rawBuiltinDialogs: RegisteredDialog[] = [];
let rawExternalDialogs: RegisteredDialog[] = [];
let rawBuiltinMenus: RegisteredMenu[] = [];
let rawExternalMenus: RegisteredMenu[] = [];
let rawBuiltinMenuItems: RegisteredMenuItem[] = [];
let rawExternalMenuItems: RegisteredMenuItem[] = [];
let rawBuiltinEventHooks: RegisteredEventHook[] = [];
let rawExternalEventHooks: RegisteredEventHook[] = [];
const disabledBuiltinIds = new Set<string>();
const disabledPluginIds = new Set<string>();
let registryRecomputeDepth = 0;
let registryRecomputeDirty = false;
const hostApiDepsMap = new WeakMap<PittaHostApi, HostApiDeps>();
let activeBuiltinHostApi: PittaHostApi | null = null;

function isExternalPluginDisabled(pluginId: string, legacyId?: string): boolean {
  if (disabledPluginIds.size === 0) return false;
  for (const candidate of expandPluginIdAliases(pluginId, legacyId)) {
    if (disabledPluginIds.has(candidate)) return true;
  }
  return false;
}

function isBuiltinPluginDisabled(pluginId: string, legacyId?: string): boolean {
  if (disabledBuiltinIds.has(pluginId)) return true;
  if (legacyId != null && disabledBuiltinIds.has(legacyId)) return true;
  return isExternalPluginDisabled(pluginId, legacyId);
}

/** 合并批量注册操作，仅在最外层结束时执行一次 recomputeRegistry()。 */
export function batchRegistryUpdates(fn: () => void): void {
  registryRecomputeDepth += 1;
  try {
    fn();
  } finally {
    registryRecomputeDepth -= 1;
    if (registryRecomputeDepth === 0 && registryRecomputeDirty) {
      registryRecomputeDirty = false;
      recomputeRegistry();
    }
  }
}

/** 记录宿主创建的内置 PittaHostApi，供插件管理界面与槽位桥复用运行时回调。 */
export function setBuiltinHostApi(api: PittaHostApi | null): void {
  activeBuiltinHostApi = api;
}

/** 获取宿主创建的内置 PittaHostApi（无宿主或测试隔离时返回 null）。 */
export function getBuiltinHostApi(): PittaHostApi | null {
  return activeBuiltinHostApi;
}

/** UI 导航副作用回调接口；缺省回退内置 hostApi 与 shellUi。 */
export type HostEffectHandlers = {
  openCenterView?: (slotId: string) => void;
  openToolWindow?: (slotId: string, placement?: "left" | "right" | "bottom") => void;
  openDialog?: (dialogId: string, pluginId?: string) => void;
  closeDialog?: () => void;
  closePopover?: () => void;
  notify?: (message: string, isError?: boolean) => void;
};

/** 执行插件 dispatchEvent 返回的 HostEffect（导航、弹窗、通知、动作白名单）。 */
export function applyUiHostEffects(
  pluginId: string,
  effects: readonly unknown[],
  handlers?: HostEffectHandlers,
): void {
  const api = activeBuiltinHostApi;
  for (const raw of effects) {
    if (raw == null || typeof raw !== "object") continue;
    const eff = raw as Record<string, unknown>;
    const type = eff.type;
    if (type === "open_center_view") {
      const slotId = typeof eff.slot_id === "string" && eff.slot_id.length > 0 ? eff.slot_id : "";
      if (!slotId) continue;
      if (typeof handlers?.openCenterView === "function") {
        handlers.openCenterView(slotId);
      } else {
        api?.openCenterView(slotId);
      }
    } else if (type === "open_tool_window") {
      const slotId = typeof eff.slot_id === "string" && eff.slot_id.length > 0 ? eff.slot_id : "";
      if (!slotId) continue;
      const p = eff.placement;
      const placement: "left" | "right" | "bottom" | undefined =
        p === "left" || p === "right" || p === "bottom" ? p : undefined;
      if (typeof handlers?.openToolWindow === "function") {
        handlers.openToolWindow(slotId, placement);
      } else {
        api?.openToolWindow(slotId, placement);
      }
    } else if (type === "open_dialog") {
      const dialogId = typeof eff.dialog_id === "string" && eff.dialog_id.length > 0 ? eff.dialog_id : "";
      if (!dialogId) continue;
      if (typeof handlers?.openDialog === "function") {
        handlers.openDialog(dialogId, pluginId);
      } else {
        api?.openDialog(dialogId, pluginId);
      }
    } else if (type === "close_dialog") {
      if (typeof handlers?.closeDialog === "function") {
        handlers.closeDialog();
      } else {
        api?.closeDialog();
      }
    } else if (type === "close_popover") {
      if (typeof handlers?.closePopover === "function") {
        handlers.closePopover();
      } else {
        shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
      }
    } else if (type === "notify") {
      const message = typeof eff.message === "string" ? eff.message : "";
      if (!message) continue;
      if (typeof handlers?.notify === "function") {
        handlers.notify(message, eff.is_error === true);
      } else {
        api?.notify(message, eff.is_error === true);
      }
    } else if (type === "run_host_action") {
      const actionId = typeof eff.action_id === "string" ? eff.action_id : "";
      const args = eff.args != null && typeof eff.args === "object" ? (eff.args as Record<string, unknown>) : {};
      if (actionId === "clipboard.copy_text" && typeof args.text === "string") {
        const res = clipboardHostApi.copyText(args.text);
        if (typeof handlers?.notify === "function") {
          handlers.notify(res.ok ? "已复制到剪贴板" : (res.error || "复制失败"), !res.ok);
        } else {
          api?.notify(res.ok ? "已复制到剪贴板" : (res.error || "复制失败"), !res.ok);
        }
      } else if (actionId === "recognition.toggle_bbox") {
        api?.dispatch(JSON.stringify({ kind: "ToggleBbox" }));
      } else if (actionId === "recognition.toggle_region_select") {
        api?.dispatch(
          JSON.stringify({
            kind: "ToggleRegionSelect",
            enabled: typeof args.enabled === "boolean" ? args.enabled : undefined,
          }),
        );
      } else if (actionId === "recognition.find_similar") {
        api?.dispatch(JSON.stringify({ kind: "FindSimilar" }));
      } else if (actionId === "recognition.select_subject") {
        if (typeof args.subject_index === "number") {
          api?.dispatch(JSON.stringify({ kind: "SelectSubject", index: args.subject_index }));
        }
        if (args.open_review === true) {
          api?.openToolWindow("subject_review", "right");
        }
      } else if (actionId === "pipeline.recognize") {
        const scope = typeof args.scope === "string" ? args.scope : "unrecognized";
        if (scope === "selected") {
          api?.dispatch(JSON.stringify({ kind: "RecognizeSelected" }));
        } else if (scope === "all") {
          api?.dispatch(JSON.stringify({ kind: "ReRecognizeAll", force: true }));
        } else {
          api?.dispatch(JSON.stringify({ kind: "RecognizeAllUnrecognized" }));
        }
      } else if (actionId === "filter.set") {
        if (args.reset === true) {
          api?.dispatch(JSON.stringify({ kind: "ClearAllFilters" }));
        } else if (typeof args.query === "string") {
          api?.dispatch(JSON.stringify({ kind: "SetSearchQuery", query: args.query }));
        } else if (args.toggle_needs_review === true || args.recognition_filter === "needs_review") {
          api?.dispatch(JSON.stringify({ kind: "SetQuickFilter", filter: "review" }));
        } else if (args.recognition_filter === "unrecognized") {
          api?.dispatch(JSON.stringify({ kind: "SetQuickFilter", filter: "unrecognized" }));
        } else if (args.flag === "pick") {
          api?.dispatch(JSON.stringify({ kind: "SetQuickFilter", filter: "pick" }));
        }
      }
    }
  }
}

function emptyRegistry(): ExtensionRegistryState {
  return {
    legacyPanels: [],
    panels: [],
    actions: [],
    dialogs: [],
    menus: [],
    menuItems: [],
    eventHooks: [],
    overrides: [],
    disabledBuiltins: [],
    activations: [],
    errors: [],
    version: 0,
  };
}

/** 宿主扩展注册表信号。 */
export const extensionRegistry = signal<ExtensionRegistryState>(emptyRegistry());

function recomputeRegistry(): void {
  if (registryRecomputeDepth > 0) {
    registryRecomputeDirty = true;
    return;
  }
  const current = extensionRegistry();
  const overrides: OverrideRecord[] = [];

  // Panels: key by canonical (kind, slotId). External ALWAYS overrides built-in unless disabled.
  const builtinPanelByKey = new Map<string, RegisteredPanel>();
  for (const p of rawBuiltinPanels) {
    builtinPanelByKey.set(canonicalPanelKey(p.kind, p.slotId), p);
  }
  const effectivePanelByKey = new Map<string, RegisteredPanel>();
  for (const p of rawBuiltinPanels) {
    if (isBuiltinPluginDisabled(p.pluginId, p.legacyId)) continue;
    effectivePanelByKey.set(canonicalPanelKey(p.kind, p.slotId), p);
  }
  for (const p of rawExternalPanels) {
    if (isExternalPluginDisabled(p.pluginId, p.legacyId)) continue;
    const key = canonicalPanelKey(p.kind, p.slotId);
    const shadowed = builtinPanelByKey.get(key);
    if (shadowed != null) {
      overrides.push({
        kind: "panel",
        slotOrId: canonicalPanelSlot(p.slotId),
        panelKind: p.kind,
        builtinPluginId: shadowed.pluginId,
        externalPluginId: p.pluginId,
      });
    }
    effectivePanelByKey.set(key, p);
  }

  // Dialogs: key by slotId. External ALWAYS overrides built-in unless disabled.
  const builtinDialogBySlot = new Map<string, RegisteredDialog>();
  for (const d of rawBuiltinDialogs) {
    builtinDialogBySlot.set(d.slotId, d);
  }
  const effectiveDialogBySlot = new Map<string, RegisteredDialog>();
  for (const d of rawBuiltinDialogs) {
    if (isBuiltinPluginDisabled(d.pluginId)) continue;
    effectiveDialogBySlot.set(d.slotId, d);
  }
  for (const d of rawExternalDialogs) {
    if (isExternalPluginDisabled(d.pluginId)) continue;
    const shadowed = builtinDialogBySlot.get(d.slotId);
    if (shadowed != null) {
      overrides.push({
        kind: "dialog",
        slotOrId: d.slotId,
        builtinPluginId: shadowed.pluginId,
        externalPluginId: d.pluginId,
      });
    }
    effectiveDialogBySlot.set(d.slotId, d);
  }

  // Actions: key by action id. External ALWAYS overrides built-in unless disabled.
  const builtinActionById = new Map<string, RegisteredAction>();
  for (const a of rawBuiltinActions) {
    builtinActionById.set(a.id, a);
  }
  const effectiveActionById = new Map<string, RegisteredAction>();
  for (const a of rawBuiltinActions) {
    if (isBuiltinPluginDisabled(a.pluginId)) continue;
    effectiveActionById.set(a.id, a);
  }
  for (const a of rawExternalActions) {
    if (isExternalPluginDisabled(a.pluginId)) continue;
    const shadowed = builtinActionById.get(a.id);
    if (shadowed != null) {
      overrides.push({
        kind: "action",
        slotOrId: a.id,
        builtinPluginId: shadowed.pluginId,
        externalPluginId: a.pluginId,
      });
    }
    effectiveActionById.set(a.id, a);
  }

  // Menus: key by menu id. External ALWAYS overrides built-in unless disabled.
  const builtinMenuById = new Map<string, RegisteredMenu>();
  for (const m of rawBuiltinMenus) {
    builtinMenuById.set(m.id, m);
  }
  const effectiveMenuById = new Map<string, RegisteredMenu>();
  for (const m of rawBuiltinMenus) {
    if (isBuiltinPluginDisabled(m.pluginId)) continue;
    effectiveMenuById.set(m.id, m);
  }
  for (const m of rawExternalMenus) {
    if (isExternalPluginDisabled(m.pluginId)) continue;
    const shadowed = builtinMenuById.get(m.id);
    if (shadowed != null) {
      overrides.push({
        kind: "menu",
        slotOrId: m.id,
        builtinPluginId: shadowed.pluginId,
        externalPluginId: m.pluginId,
      });
    }
    effectiveMenuById.set(m.id, m);
  }

  // Menu items: key by (menuId, id). External ALWAYS overrides built-in unless disabled.
  const menuItemKey = (item: Pick<RegisteredMenuItem, "menuId" | "id">) => item.menuId + ":" + item.id;
  const builtinItemByKey = new Map<string, RegisteredMenuItem>();
  for (const it of rawBuiltinMenuItems) {
    builtinItemByKey.set(menuItemKey(it), it);
  }
  const effectiveItemByKey = new Map<string, RegisteredMenuItem>();
  for (const it of rawBuiltinMenuItems) {
    if (isBuiltinPluginDisabled(it.pluginId)) continue;
    effectiveItemByKey.set(menuItemKey(it), it);
  }
  for (const it of rawExternalMenuItems) {
    if (isExternalPluginDisabled(it.pluginId)) continue;
    const key = menuItemKey(it);
    const shadowed = builtinItemByKey.get(key);
    if (shadowed != null) {
      overrides.push({
        kind: "menu_item",
        slotOrId: key,
        builtinPluginId: shadowed.pluginId,
        externalPluginId: it.pluginId,
      });
    }
    effectiveItemByKey.set(key, it);
  }

  const eventHookKey = (h: Pick<RegisteredEventHook, "pluginId" | "event">) => h.pluginId + ":" + h.event;
  const effectiveHookByKey = new Map<string, RegisteredEventHook>();
  for (const h of rawBuiltinEventHooks) {
    if (isBuiltinPluginDisabled(h.pluginId)) continue;
    effectiveHookByKey.set(eventHookKey(h), h);
  }
  for (const h of rawExternalEventHooks) {
    if (isExternalPluginDisabled(h.pluginId)) continue;
    effectiveHookByKey.set(eventHookKey(h), h);
  }

  const combinedDisabled = new Set<string>(disabledBuiltinIds);
  for (const id of disabledPluginIds) combinedDisabled.add(id);

  extensionRegistry.set({
    ...current,
    panels: Array.from(effectivePanelByKey.values()),
    actions: Array.from(effectiveActionById.values()),
    dialogs: Array.from(effectiveDialogBySlot.values()),
    menus: Array.from(effectiveMenuById.values()),
    menuItems: Array.from(effectiveItemByKey.values()),
    eventHooks: Array.from(effectiveHookByKey.values()),
    overrides,
    disabledBuiltins: Array.from(combinedDisabled).sort(),
    version: current.version + 1,
  });
}

/** 更新任意内置/外部扩展或协同插件在注册表中的启用状态（同时匹配 com.pitta.ext.* 与 pitta.* 双 ID）。 */
export function setPluginDisabledInRegistry(pluginId: string, enabled: boolean, legacyId?: string): void {
  const aliases = expandPluginIdAliases(pluginId, legacyId);
  let changed = false;
  for (const id of aliases) {
    if (enabled) {
      if (disabledPluginIds.delete(id)) changed = true;
      if (disabledBuiltinIds.delete(id)) changed = true;
    } else if (!disabledPluginIds.has(id)) {
      disabledPluginIds.add(id);
      changed = true;
    }
  }
  if (changed) {
    recomputeRegistry();
  }
}

/** 批量同步禁用插件 ID 集合（同时匹配 com.pitta.ext.* 与 pitta.* 双 ID，立即过滤 rawExternal* 与内置项）。 */
export function syncDisabledPluginsInRegistry(
  disabledEntries: Iterable<{ id: string; legacyId?: string } | string>,
): void {
  disabledPluginIds.clear();
  for (const entry of disabledEntries) {
    const id = typeof entry === "string" ? entry : entry.id;
    const legacyId = typeof entry === "string" ? undefined : entry.legacyId;
    for (const alias of expandPluginIdAliases(id, legacyId)) {
      disabledPluginIds.add(alias);
    }
  }
  recomputeRegistry();
}

/** 更新某个内置插件在注册表中的启用状态（不影响外部覆盖项）。 */
export function setBuiltinDisabledInRegistry(pluginId: string, enabled: boolean): void {
  const changed = enabled ? disabledBuiltinIds.delete(pluginId) : !disabledBuiltinIds.has(pluginId);
  if (!enabled) disabledBuiltinIds.add(pluginId);
  if (changed) {
    recomputeRegistry();
  }
}

/** 批量同步内置插件启停状态集合。 */
export function syncBuiltinDisabledInRegistry(
  enabledIds: ReadonlySet<string>,
  allBuiltinIds: readonly string[],
): void {
  for (const id of allBuiltinIds) {
    if (enabledIds.has(id)) {
      disabledBuiltinIds.delete(id);
    } else {
      disabledBuiltinIds.add(id);
    }
  }
  recomputeRegistry();
}

/** 判断指定扩展/内置插件当前是否处于启用状态。 */
export function isExtensionEnabled(pluginId: string): boolean {
  if (isBuiltinPluginDisabled(pluginId)) return false;
  const act = extensionRegistry().activations.find((a) => a.id === pluginId);
  if (act != null && !act.ok) return false;
  return true;
}

/** 返回指定插件是否已在内置注册表中有过注册。 */
export function hasBuiltinRegistration(pluginId: string): boolean {
  return (
    rawBuiltinPanels.some((p) => p.pluginId === pluginId) ||
    rawBuiltinActions.some((a) => a.pluginId === pluginId) ||
    rawBuiltinDialogs.some((d) => d.pluginId === pluginId) ||
    rawBuiltinMenus.some((m) => m.pluginId === pluginId) ||
    rawBuiltinMenuItems.some((it) => it.pluginId === pluginId) ||
    rawBuiltinEventHooks.some((h) => h.pluginId === pluginId)
  );
}

/** 向前端已注册且未禁用的插件事件钩子派发生命周期事件（例如 `import.completed`）。 */
export function emitPluginEventHook(event: string, payload: unknown): number {
  const hooks = extensionRegistry().eventHooks.filter((h) => h.event === event);
  let invoked = 0;
  for (const hook of hooks) {
    invoked += 1;
    hook.run(payload);
  }
  return invoked;
}

/** 返回外部扩展覆盖内置插件的记录快照。 */
export function registeredOverrides(): OverrideRecord[] {
  return extensionRegistry().overrides.slice();
}

/** 将由 createHostApi 创建的宿主 API 派生为 source="builtin" 版本；自定义 mock 原样返回。 */
export function asBuiltinHostApi(api: PittaHostApi): PittaHostApi {
  const deps = hostApiDepsMap.get(api);
  if (deps == null) return api;
  return createHostApi(deps, { source: "builtin" });
}

/** 清空扩展注册表（主要用于单元测试隔离）。 */
export function resetExtensionRegistry(): void {
  rawBuiltinPanels = [];
  rawExternalPanels = [];
  rawBuiltinActions = [];
  rawExternalActions = [];
  rawBuiltinDialogs = [];
  rawExternalDialogs = [];
  rawBuiltinMenus = [];
  rawExternalMenus = [];
  rawBuiltinMenuItems = [];
  rawExternalMenuItems = [];
  rawBuiltinEventHooks = [];
  rawExternalEventHooks = [];
  disabledBuiltinIds.clear();
  disabledPluginIds.clear();
  registryRecomputeDepth = 0;
  registryRecomputeDirty = false;
  nativeMenuAsyncVersion = -1;
  nativeMenuAsyncInFlight = false;
  nativeMenuCache.set({ menus: [], items: [] });
  extensionRegistry.set(emptyRegistry());
}

function recordError(context: string, err: unknown): void {
  const detail = err instanceof Error ? err.message : String(err);
  const message = context + ": " + detail;
  const current = extensionRegistry();
  extensionRegistry.set({
    ...current,
    errors: [...current.errors, message],
  });
}

/** 记录 Extensions.activate 返回的激活结果。 */
export function recordExtensionActivations(results: readonly { id: string; ok: boolean; error?: unknown }[]): void {
  const activations: ExtensionActivationRecord[] = results.map((r) => ({
    id: r.id,
    ok: r.ok === true,
    error: r.ok === true ? undefined : r.error instanceof Error ? r.error.message : r.error != null ? String(r.error) : "activation failed",
  }));
  const current = extensionRegistry();
  extensionRegistry.set({
    ...current,
    activations,
  });
}

/** 检查已授予权限是否满足所需权限列表。 */
export function hasRequiredPermissions(granted: readonly string[], required: readonly string[]): boolean {
  if (required.length === 0) return true;
  const set = new Set(granted);
  for (const perm of required) {
    if (!set.has(perm)) return false;
  }
  return true;
}

/** 解析并求值声明式条件表达式（支持 has_selection、writable_dir、has_extension:*、!、&&、|| 与括号）。 */
export function evaluateCondition(expr: string | undefined | null, ctx: ConditionContext): boolean {
  if (expr == null) return true;
  const trimmed = expr.trim();
  if (trimmed.length === 0) return true;

  let pos = 0;

  const skipSpaces = () => {
    while (pos < trimmed.length && /\s/.test(trimmed[pos])) pos++;
  };

  const parseOr = (): boolean => {
    let left = parseAnd();
    while (true) {
      skipSpaces();
      if (trimmed.startsWith("||", pos)) {
        pos += 2;
        const right = parseAnd();
        left = left || right;
      } else {
        break;
      }
    }
    return left;
  };

  const parseAnd = (): boolean => {
    let left = parseUnary();
    while (true) {
      skipSpaces();
      if (trimmed.startsWith("&&", pos)) {
        pos += 2;
        const right = parseUnary();
        left = left && right;
      } else {
        break;
      }
    }
    return left;
  };

  const parseUnary = (): boolean => {
    skipSpaces();
    if (trimmed[pos] === "!") {
      pos += 1;
      return !parseUnary();
    }
    return parsePrimary();
  };

  const parsePrimary = (): boolean => {
    skipSpaces();
    if (trimmed[pos] === "(") {
      pos += 1;
      const val = parseOr();
      skipSpaces();
      if (trimmed[pos] === ")") pos += 1;
      return val;
    }
    const start = pos;
    while (pos < trimmed.length && !/[\s()&|!]/.test(trimmed[pos])) pos++;
    const atom = trimmed.slice(start, pos);
    if (atom === "" || atom === "false") return false;
    if (atom === "true") return true;
    if (atom === "has_selection") return ctx.hasSelection === true;
    if (atom === "writable_dir") return ctx.writableDir === true;
    if (atom.startsWith("has_extension:")) {
      const target = atom.slice("has_extension:".length);
      return Array.isArray(ctx.extensions) && ctx.extensions.includes(target);
    }
    return false;
  };

  try {
    return parseOr();
  } catch {
    return false;
  }
}

/** 按面板 kind 返回已注册的扩展面板列表（外部覆盖内置，按 order 升序）。 */
export function registeredPanelsByKind(kind: PanelKind): RegisteredPanel[] {
  return extensionRegistry()
    .panels.filter((panel) => panel.kind === kind)
    .slice()
    .sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
}

/** 按 group 返回已注册的扩展动作列表（按 priority 升序）。 */
export function registeredActionsByGroup(group: string): RegisteredAction[] {
  return extensionRegistry()
    .actions.filter((action) => action.group === group)
    .slice()
    .sort((a, b) => (a.priority ?? 0) - (b.priority ?? 0));
}

const ACTION_GROUP_TO_MENU_ID: Record<string, string> = {
  MenuBarFile: "file",
  menu_bar_file: "file",
  MenuBarView: "view",
  menu_bar_view: "view",
  MenuBarRecognize: "recognize",
  menu_bar_recognize: "recognize",
  MenuBarBirding: "birding",
  menu_bar_birding: "birding",
  MenuBarTools: "tools",
  menu_bar_tools: "tools",
};

/** 将 ActionGroupId（MenuBar* / menu_bar_*）映射为对应顶层菜单 ID（含内置与插件菜单向后兼容映射）。 */
export function menuIdForActionGroup(group: string | undefined | null): string | null {
  if (typeof group !== "string" || group.length === 0) return null;
  return ACTION_GROUP_TO_MENU_ID[group] ?? null;
}

export type AnchorableEntry = {
  id: string;
  anchor?: string | null;
  order?: number;
};

/**
 * 纯函数锚点排序（与 Rust photo-plugin anchor 语义一致）：
 * - base 保持原有相对顺序；
 * - extras 按 anchor 分类：first / before:<id> / after:<id> / 无锚点或未知锚点（落到末尾）/ last；
 * - 同锚点内按 order 升序 + 注册顺序稳定排序；支持链式锚点（before/after 其他扩展项）。
 */
export function sortAnchoredEntries<T extends AnchorableEntry>(base: readonly T[], extras: readonly T[]): T[] {
  const indexed = extras.map((item, idx) => ({ item, idx }));
  const cmp = (a: { item: T; idx: number }, b: { item: T; idx: number }) => {
    const diff = (a.item.order ?? 0) - (b.item.order ?? 0);
    return diff !== 0 ? diff : a.idx - b.idx;
  };

  const firstBucket: Array<{ item: T; idx: number }> = [];
  const lastBucket: Array<{ item: T; idx: number }> = [];
  const defaultBucket: Array<{ item: T; idx: number }> = [];
  const anchoredBucket: Array<{ item: T; idx: number; dir: "before" | "after"; target: string }> = [];

  for (const entry of indexed) {
    const raw = typeof entry.item.anchor === "string" ? entry.item.anchor.trim() : "";
    if (raw === "first") {
      firstBucket.push(entry);
    } else if (raw === "last") {
      lastBucket.push(entry);
    } else if (raw.startsWith("before:") && raw.length > "before:".length) {
      anchoredBucket.push({ ...entry, dir: "before", target: raw.slice("before:".length) });
    } else if (raw.startsWith("after:") && raw.length > "after:".length) {
      anchoredBucket.push({ ...entry, dir: "after", target: raw.slice("after:".length) });
    } else {
      defaultBucket.push(entry);
    }
  }

  firstBucket.sort(cmp);
  defaultBucket.sort(cmp);
  lastBucket.sort(cmp);
  anchoredBucket.sort(cmp);

  const result: T[] = [];
  const seen = new Set<string>();
  const pushUnique = (item: T) => {
    if (seen.has(item.id)) return;
    seen.add(item.id);
    result.push(item);
  };

  for (const e of firstBucket) pushUnique(e.item);
  for (const b of base) pushUnique(b);

  // 多轮尝试解析 before:<id> / after:<id>，支持锚定到前序扩展项；无法解析的锚点安全落至末尾。
  let pending = anchoredBucket.slice();
  while (pending.length > 0) {
    let progressed = false;
    const nextPending: typeof pending = [];
    for (const entry of pending) {
      if (seen.has(entry.item.id)) {
        progressed = true;
        continue;
      }
      const pos = result.findIndex((x) => x.id === entry.target);
      if (pos < 0) {
        nextPending.push(entry);
        continue;
      }
      if (entry.dir === "before") {
        result.splice(pos, 0, entry.item);
      } else {
        // 连续 after 同一 target 时按 order 依次紧随其后
        let insertPos = pos + 1;
        while (
          insertPos < result.length &&
          anchoredBucket.some(
            (other) => other.dir === "after" && other.target === entry.target && other.item.id === result[insertPos].id,
          )
        ) {
          insertPos += 1;
        }
        result.splice(insertPos, 0, entry.item);
      }
      seen.add(entry.item.id);
      progressed = true;
    }
    if (!progressed) {
      for (const unresolved of nextPending) pushUnique(unresolved.item);
      break;
    }
    pending = nextPending;
  }

  for (const e of defaultBucket) pushUnique(e.item);
  for (const e of lastBucket) pushUnique(e.item);
  return result;
}

type NativeMenuContributions = {
  menus: RegisteredMenu[];
  items: RegisteredMenuItem[];
};

function invokeNativeMenuAction(
  pluginId: string,
  actionId: string,
  opts?: { command?: string; popoverSlot?: string },
): void {
  try {
    if (opts?.popoverSlot && opts.popoverSlot.length > 0 && activeBuiltinHostApi) {
      activeBuiltinHostApi.openDialog(opts.popoverSlot, pluginId);
      return;
    }
    if (opts?.command && opts.command.length > 0 && activeBuiltinHostApi) {
      const payload = opts.command.trim().startsWith("{")
        ? opts.command
        : JSON.stringify({ kind: opts.command });
      activeBuiltinHostApi.dispatch(payload);
      return;
    }
    const api = resolvePluginApi();
    const dispatchFn = api.dispatchEvent;
    if (typeof dispatchFn !== "function") return;
    const raw = (dispatchFn as (pid: string, slot: string, ev: string) => unknown)(
      pluginId,
      actionId,
      JSON.stringify({ type: "click", id: actionId }),
    ) as { effects?: unknown[] } | null;
    if (raw != null && Array.isArray(raw.effects) && raw.effects.length > 0) {
      applyUiHostEffects(pluginId, raw.effects);
    }
  } catch (err) {
    recordError("native_menu_action:" + pluginId + ":" + actionId, err);
  }
}

function readOptionalString(obj: Record<string, unknown>, ...keys: string[]): string | undefined {
  for (const k of keys) {
    const v = obj[k];
    if (typeof v === "string" && v.length > 0) return v;
  }
  return undefined;
}

function readOptionalNumber(obj: Record<string, unknown>, ...keys: string[]): number | undefined {
  for (const k of keys) {
    const v = obj[k];
    if (typeof v === "number" && Number.isFinite(v)) return v;
  }
  return undefined;
}

function readOptionalBool(obj: Record<string, unknown>, ...keys: string[]): boolean {
  for (const k of keys) {
    if (obj[k] === true) return true;
  }
  return false;
}

const nativeMenuCache = signal<NativeMenuContributions>({ menus: [], items: [] });
let nativeMenuAsyncVersion = -1;
let nativeMenuAsyncInFlight = false;

function parseNativeMenuPayload(raw: unknown): NativeMenuContributions {
  if (raw == null || typeof raw !== "object") return { menus: [], items: [] };
  const obj = raw as Record<string, unknown>;
  const rawMenus = Array.isArray(obj.menus) ? obj.menus : [];
  const rawItems = Array.isArray(obj.items) ? obj.items : [];

  const menus: RegisteredMenu[] = [];
  for (const m of rawMenus) {
    if (m == null || typeof m !== "object") continue;
    const rec = m as Record<string, unknown>;
    const pluginId = readOptionalString(rec, "pluginId", "plugin_id");
    const id = readOptionalString(rec, "id");
    const label = readOptionalString(rec, "label");
    if (!pluginId || !id || !label) continue;
    if (isBuiltinPluginDisabled(pluginId)) continue;
    menus.push({
      pluginId,
      id,
      label,
      anchor: readOptionalString(rec, "anchor"),
      order: readOptionalNumber(rec, "order"),
      visibleWhen: readOptionalString(rec, "visibleWhen", "visible_when", "when"),
      source: "external",
    });
  }

  const items: RegisteredMenuItem[] = [];
  for (const it of rawItems) {
    if (it == null || typeof it !== "object") continue;
    const rec = it as Record<string, unknown>;
    const pluginId = readOptionalString(rec, "pluginId", "plugin_id");
    const id = readOptionalString(rec, "id");
    const label = readOptionalString(rec, "label");
    const explicitMenuId = readOptionalString(rec, "menuId", "menu_id", "addToMenu", "add_to_menu");
    const groupMenuId = menuIdForActionGroup(readOptionalString(rec, "group"));
    const menuId = explicitMenuId ?? groupMenuId ?? "";
    if (!pluginId || !id || !label || !menuId) continue;
    if (isBuiltinPluginDisabled(pluginId)) continue;
    const command = readOptionalString(rec, "command");
    const popoverSlot = readOptionalString(rec, "popoverSlot", "popover_slot");
    items.push({
      pluginId,
      id,
      menuId,
      label,
      icon: readOptionalString(rec, "icon"),
      shortcut: readOptionalString(rec, "shortcut"),
      anchor: readOptionalString(rec, "anchor"),
      order: readOptionalNumber(rec, "order", "priority"),
      separatorBefore: readOptionalBool(rec, "separatorBefore", "separator_before"),
      separatorAfter: readOptionalBool(rec, "separatorAfter", "separator_after"),
      visibleWhen: readOptionalString(rec, "visibleWhen", "visible_when", "when"),
      enableWhen: readOptionalString(rec, "enableWhen", "enable_when"),
      source: "external",
      run: () => invokeNativeMenuAction(pluginId, id, { command, popoverSlot }),
    });
  }

  return { menus, items };
}

/** 安全读取原生侧声明式插件菜单贡献（PluginApi.menuContributions），兼容同步返回与异步测试桩。 */
export function readNativeMenuContributions(): NativeMenuContributions {
  const api = resolvePluginApi();
  const fn = api.menuContributions;
  if (typeof fn !== "function") {
    return { menus: [], items: [] };
  }
  try {
    const raw = (fn as () => unknown)();
    if (raw != null && typeof (raw as PromiseLike<unknown>).then === "function") {
      const ver = extensionRegistry().version;
      if (!nativeMenuAsyncInFlight && nativeMenuAsyncVersion !== ver) {
        nativeMenuAsyncInFlight = true;
        Promise.resolve(raw)
          .then((resolved) => {
            nativeMenuAsyncVersion = ver;
            nativeMenuAsyncInFlight = false;
            nativeMenuCache.set(parseNativeMenuPayload(resolved));
          })
          .catch(() => {
            nativeMenuAsyncInFlight = false;
          });
      }
      return nativeMenuCache();
    }
    return parseNativeMenuPayload(raw);
  } catch (err) {
    recordError("PluginApi.menuContributions", err);
    return { menus: [], items: [] };
  }
}

/** 返回已注册的全部顶层插件菜单（合并 JS 注册表与原生声明式菜单，按 id 去重，JS 优先）。 */
export function registeredMenus(): RegisteredMenu[] {
  const reg = extensionRegistry();
  const byId = new Map<string, RegisteredMenu>();
  for (const m of reg.menus) {
    byId.set(m.id, m);
  }
  const native = readNativeMenuContributions();
  for (const m of native.menus) {
    if (!byId.has(m.id)) byId.set(m.id, m);
  }
  return Array.from(byId.values());
}

/** 返回指定 menuId 下的全部插件菜单项（合并 registerMenuItem、MenuBar* 动作与原生声明式项）。 */
export function registeredMenuItems(menuId: string): RegisteredMenuItem[] {
  const reg = extensionRegistry();
  const byId = new Map<string, RegisteredMenuItem>();

  for (const it of reg.menuItems) {
    if (it.menuId === menuId) byId.set(it.id, it);
  }

  for (const act of reg.actions) {
    if (menuIdForActionGroup(act.group) !== menuId) continue;
    if (byId.has(act.id)) continue;
    byId.set(act.id, {
      pluginId: act.pluginId,
      id: act.id,
      menuId,
      label: act.label,
      icon: act.icon,
      shortcut: act.shortcut,
      anchor: act.anchor,
      order: act.priority,
      separatorBefore: act.separatorBefore,
      separatorAfter: act.separatorAfter,
      visibleWhen: act.visibleWhen,
      enableWhen: act.enableWhen,
      source: act.source,
      run: act.run,
    });
  }

  const native = readNativeMenuContributions();
  for (const it of native.items) {
    if (it.menuId !== menuId) continue;
    if (!byId.has(it.id)) byId.set(it.id, it);
  }

  return Array.from(byId.values());
}

export type TopLevelMenuSpec = {
  id: string;
  label: string;
  anchor?: string;
  order?: number;
  visibleWhen?: string;
  isBuiltin?: boolean;
  pluginId?: string;
};

/** 合并内置顶层菜单与插件新建顶层菜单，按 visibleWhen 过滤并依 anchor + order 排序。 */
export function resolveTopLevelMenus<T extends TopLevelMenuSpec>(
  builtinMenus: readonly T[],
  ctx: ConditionContext = {},
): TopLevelMenuSpec[] {
  const base: TopLevelMenuSpec[] = builtinMenus.map((m) => ({ ...m, isBuiltin: true }));
  const extras: TopLevelMenuSpec[] = registeredMenus()
    .filter((m) => evaluateCondition(m.visibleWhen, ctx))
    .map((m) => ({
      id: m.id,
      label: m.label,
      anchor: m.anchor,
      order: m.order,
      visibleWhen: m.visibleWhen,
      isBuiltin: false,
      pluginId: m.pluginId,
    }));
  return sortAnchoredEntries(base, extras);
}

export type ResolvedMenuEntry = {
  id: string;
  testID?: string;
  label: string;
  icon?: string;
  shortcut?: string;
  anchor?: string;
  order?: number;
  separatorBefore?: boolean;
  separatorAfter?: boolean;
  checked?: boolean;
  disabled?: boolean;
  pluginId?: string;
  run: () => void;
};

/** 合并内置菜单条目与插件插入条目，按 visibleWhen 过滤、求值 checked/disabled/enableWhen 并依 anchor + order 排序。 */
export function resolveMenuEntries(
  menuId: string,
  builtinItems: readonly ResolvedMenuEntry[],
  ctx: ConditionContext = {},
): ResolvedMenuEntry[] {
  const extras: ResolvedMenuEntry[] = registeredMenuItems(menuId)
    .filter((item) => evaluateCondition(item.visibleWhen, ctx))
    .map((item) => {
      let checked = false;
      try {
        checked = typeof item.checked === "function" ? item.checked() === true : item.checked === true;
      } catch {
        checked = false;
      }
      let explicitDisabled = false;
      try {
        explicitDisabled = typeof item.disabled === "function" ? item.disabled() === true : item.disabled === true;
      } catch {
        explicitDisabled = false;
      }
      const condEnabled = item.enableWhen == null ? true : evaluateCondition(item.enableWhen, ctx);
      return {
        id: item.id,
        testID: item.testID ?? ("menu-item-" + item.id),
        label: item.label,
        icon: item.icon,
        shortcut: item.shortcut,
        anchor: item.anchor,
        order: item.order,
        separatorBefore: item.separatorBefore === true,
        separatorAfter: item.separatorAfter === true,
        checked,
        disabled: explicitDisabled || !condEnabled,
        pluginId: item.pluginId,
        run: item.run,
      };
    });
  return sortAnchoredEntries(builtinItems, extras);
}

/** 按面板 id 查找已注册的扩展面板（支持别名；若存在外部覆盖则优先返回外部实现）。 */
export function findRegisteredPanel(id: string, kind?: PanelKind): RegisteredPanel | null {
  const candidates = PANEL_SLOT_ALIASES[id] ?? [id];
  const panels = extensionRegistry().panels;
  let builtinMatch: RegisteredPanel | null = null;
  for (const panel of panels) {
    if (kind != null && panel.kind !== kind) continue;
    const matches =
      candidates.includes(panel.slotId) ||
      candidates.includes(panel.legacyId ?? "") ||
      panel.pluginId === id;
    if (!matches) continue;
    if (panel.source === "external") return panel;
    if (builtinMatch == null) builtinMatch = panel;
  }
  return builtinMatch;
}

/** 按 pluginId / slotId 查找已注册的扩展对话框（若存在外部覆盖则优先返回外部实现）。 */
export function findRegisteredDialog(pluginId?: string, slotId?: string): RegisteredDialog | null {
  const dialogs = extensionRegistry().dialogs;
  const targetPlugin = pluginId ?? "";
  const targetSlot = slotId ?? "";
  if (targetSlot === "" && targetPlugin === "") return null;

  if (targetPlugin !== "" && targetSlot !== "") {
    const exactExt = dialogs.find(
      (d) => d.source === "external" && d.pluginId === targetPlugin && d.slotId === targetSlot,
    );
    if (exactExt != null) return exactExt;
    const slotExt = dialogs.find((d) => d.source === "external" && d.slotId === targetSlot);
    if (slotExt != null) return slotExt;
    const exactAny = dialogs.find((d) => d.pluginId === targetPlugin && d.slotId === targetSlot);
    if (exactAny != null) return exactAny;
    const slotAny = dialogs.find((d) => d.slotId === targetSlot);
    if (slotAny != null) return slotAny;
    return null;
  }

  if (targetSlot !== "") {
    const slotExt = dialogs.find((d) => d.source === "external" && d.slotId === targetSlot);
    if (slotExt != null) return slotExt;
    return dialogs.find((d) => d.slotId === targetSlot) ?? null;
  }

  const pluginExt = dialogs.find((d) => d.source === "external" && d.pluginId === targetPlugin);
  if (pluginExt != null) return pluginExt;
  return dialogs.find((d) => d.pluginId === targetPlugin) ?? null;
}

/** 按槽位 ID 打开已注册的插件弹窗（支持外部覆盖；对应插件被禁用且无覆盖时安全跳过并返回 false）。 */
export function openPluginDialogBySlot(slotId: string): boolean {
  const dlg = findRegisteredDialog(undefined, slotId);
  if (dlg == null) return false;
  shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
  if (activeBuiltinHostApi != null) {
    activeBuiltinHostApi.openDialog(dlg.slotId, dlg.pluginId);
    return true;
  }
  try {
    StateApi.dispatch(
      JSON.stringify({
        kind: "OpenDialog",
        dialog: { kind: "pluginModal", pluginId: dlg.pluginId, slotId: dlg.slotId },
      }),
    );
    return true;
  } catch {
    return false;
  }
}

export type HostApiDeps = {
  snapshot: () => unknown;
  shell?: () => unknown;
  dispatch: (command: string) => unknown;
  notify?: (message: string, isError?: boolean) => void;
  openCenterView?: (viewId: string) => void;
  openToolWindow?: (slotId: string, placement?: "left" | "right" | "bottom") => void;
  openDialog?: (dialogId: string, pluginId?: string) => void;
  closeDialog?: () => void;
};

const BUILTIN_DIALOG_KINDS = new Set([
  "settings",
  "import",
  "export",
  "rename",
  "deleteConfirm",
  "plugins",
  "commandPalette",
  "pluginTrashConfirm",
]);

/** 构造传递给每个扩展包的 PittaHostApi v1.0 实例。 */
export function createHostApi(deps: HostApiDeps, options?: HostApiOptions): PittaHostApi {
  const source: ExtensionSource = options?.source === "builtin" ? "builtin" : "external";
  const safeCall = <T,>(label: string, fn: () => T, fallback: T): T => {
    try {
      return fn();
    } catch (err) {
      recordError(label, err);
      return fallback;
    }
  };

  const dispatch = (command: string): unknown => {
    return safeCall("dispatch", () => deps.dispatch(command), { ok: false, error: "dispatch failed" });
  };

  const notify = (message: string, isError?: boolean): void => {
    safeCall(
      "notify",
      () => {
        if (typeof deps.notify === "function") {
          deps.notify(message, isError);
        } else {
          deps.dispatch(JSON.stringify({ kind: "SetStatusMessage", text: message }));
        }
      },
      undefined,
    );
  };

  const openCenterView = (viewId: string): void => {
    safeCall("openCenterView", () => deps.openCenterView?.(viewId), undefined);
  };

  const openToolWindow = (slotId: string, placement?: "left" | "right" | "bottom"): void => {
    safeCall("openToolWindow", () => deps.openToolWindow?.(slotId, placement), undefined);
  };

  const openDialog = (dialogId: string, pluginId?: string): void => {
    safeCall(
      "openDialog",
      () => {
        if (typeof deps.openDialog === "function") {
          deps.openDialog(dialogId, pluginId);
          return;
        }
        const dialog = BUILTIN_DIALOG_KINDS.has(dialogId)
          ? { kind: dialogId }
          : { kind: "pluginModal", pluginId: pluginId ?? "", slotId: dialogId };
        deps.dispatch(JSON.stringify({ kind: "OpenDialog", dialog }));
      },
      undefined,
    );
  };

  const closeDialog = (): void => {
    safeCall(
      "closeDialog",
      () => {
        if (typeof deps.closeDialog === "function") {
          deps.closeDialog();
        } else {
          deps.dispatch(JSON.stringify({ kind: "CloseDialog" }));
        }
      },
      undefined,
    );
  };

  const register = (panel: Component): void => {
    safeCall(
      "register",
      () => {
        if (typeof panel !== "function") {
          throw new Error("panel must be a component function");
        }
        const current = extensionRegistry();
        extensionRegistry.set({
          ...current,
          legacyPanels: [...current.legacyPanels, panel],
        });
      },
      undefined,
    );
  };

  const registerPanel = (spec: Omit<RegisteredPanel, "source">): void => {
    safeCall(
      "registerPanel",
      () => {
        if (spec == null || typeof spec.pluginId !== "string" || typeof spec.slotId !== "string" || typeof spec.render !== "function") {
          throw new Error("invalid panel spec");
        }
        const entry: RegisteredPanel = { ...spec, source };
        if (source === "builtin") {
          rawBuiltinPanels = [
            ...rawBuiltinPanels.filter(
              (p) => !(p.pluginId === entry.pluginId && canonicalPanelKey(p.kind, p.slotId) === canonicalPanelKey(entry.kind, entry.slotId)),
            ),
            entry,
          ];
        } else {
          rawExternalPanels = [
            ...rawExternalPanels.filter(
              (p) => !(p.pluginId === entry.pluginId && canonicalPanelKey(p.kind, p.slotId) === canonicalPanelKey(entry.kind, entry.slotId)),
            ),
            entry,
          ];
        }
        recomputeRegistry();
      },
      undefined,
    );
  };

  const registerAction = (spec: Omit<RegisteredAction, "source">): void => {
    safeCall(
      "registerAction",
      () => {
        if (spec == null || typeof spec.pluginId !== "string" || typeof spec.id !== "string" || typeof spec.run !== "function") {
          throw new Error("invalid action spec");
        }
        const wrapped: RegisteredAction = {
          ...spec,
          source,
          run: () => {
            safeCall("action:" + spec.pluginId + ":" + spec.id, () => spec.run(), undefined);
          },
        };
        if (source === "builtin") {
          rawBuiltinActions = [
            ...rawBuiltinActions.filter((a) => !(a.pluginId === wrapped.pluginId && a.id === wrapped.id)),
            wrapped,
          ];
        } else {
          rawExternalActions = [
            ...rawExternalActions.filter((a) => !(a.pluginId === wrapped.pluginId && a.id === wrapped.id)),
            wrapped,
          ];
        }
        recomputeRegistry();
      },
      undefined,
    );
  };

  const registerDialog = (spec: Omit<RegisteredDialog, "source">): void => {
    safeCall(
      "registerDialog",
      () => {
        if (spec == null || typeof spec.pluginId !== "string" || typeof spec.slotId !== "string" || typeof spec.render !== "function") {
          throw new Error("invalid dialog spec");
        }
        const entry: RegisteredDialog = { ...spec, source };
        if (source === "builtin") {
          rawBuiltinDialogs = [
            ...rawBuiltinDialogs.filter((d) => !(d.pluginId === entry.pluginId && d.slotId === entry.slotId)),
            entry,
          ];
        } else {
          rawExternalDialogs = [
            ...rawExternalDialogs.filter((d) => !(d.pluginId === entry.pluginId && d.slotId === entry.slotId)),
            entry,
          ];
        }
        recomputeRegistry();
      },
      undefined,
    );
  };

  const registerMenu = (spec: Omit<RegisteredMenu, "source">): void => {
    safeCall(
      "registerMenu",
      () => {
        if (spec == null || typeof spec.pluginId !== "string" || typeof spec.id !== "string" || spec.id.trim().length === 0 || typeof spec.label !== "string" || spec.label.trim().length === 0) {
          throw new Error("invalid menu spec");
        }
        const entry: RegisteredMenu = { ...spec, source };
        if (source === "builtin") {
          rawBuiltinMenus = [
            ...rawBuiltinMenus.filter((m) => !(m.pluginId === entry.pluginId && m.id === entry.id)),
            entry,
          ];
        } else {
          rawExternalMenus = [
            ...rawExternalMenus.filter((m) => !(m.pluginId === entry.pluginId && m.id === entry.id)),
            entry,
          ];
        }
        recomputeRegistry();
      },
      undefined,
    );
  };

  const registerMenuItem = (spec: Omit<RegisteredMenuItem, "source">): void => {
    safeCall(
      "registerMenuItem",
      () => {
        if (
          spec == null ||
          typeof spec.pluginId !== "string" ||
          typeof spec.id !== "string" ||
          spec.id.trim().length === 0 ||
          typeof spec.menuId !== "string" ||
          spec.menuId.trim().length === 0 ||
          typeof spec.label !== "string" ||
          spec.label.trim().length === 0 ||
          typeof spec.run !== "function"
        ) {
          throw new Error("invalid menu item spec");
        }
        const wrapped: RegisteredMenuItem = {
          ...spec,
          source,
          run: () => {
            safeCall("menu_item:" + spec.pluginId + ":" + spec.id, () => spec.run(), undefined);
          },
        };
        if (source === "builtin") {
          rawBuiltinMenuItems = [
            ...rawBuiltinMenuItems.filter(
              (it) => !(it.pluginId === wrapped.pluginId && it.menuId === wrapped.menuId && it.id === wrapped.id),
            ),
            wrapped,
          ];
        } else {
          rawExternalMenuItems = [
            ...rawExternalMenuItems.filter(
              (it) => !(it.pluginId === wrapped.pluginId && it.menuId === wrapped.menuId && it.id === wrapped.id),
            ),
            wrapped,
          ];
        }
        recomputeRegistry();
      },
      undefined,
    );
  };

  const registerEventHook = (spec: Omit<RegisteredEventHook, "source">): void => {
    safeCall(
      "registerEventHook",
      () => {
        if (
          spec == null ||
          typeof spec.pluginId !== "string" ||
          spec.pluginId.trim().length === 0 ||
          typeof spec.event !== "string" ||
          spec.event.trim().length === 0 ||
          typeof spec.run !== "function"
        ) {
          throw new Error("invalid event hook spec");
        }
        const wrapped: RegisteredEventHook = {
          ...spec,
          source,
          run: (payload: unknown) => {
            safeCall("event_hook:" + spec.pluginId + ":" + spec.event, () => spec.run(payload), undefined);
          },
        };
        if (source === "builtin") {
          rawBuiltinEventHooks = [
            ...rawBuiltinEventHooks.filter(
              (h) => !(h.pluginId === wrapped.pluginId && h.event === wrapped.event),
            ),
            wrapped,
          ];
        } else {
          rawExternalEventHooks = [
            ...rawExternalEventHooks.filter(
              (h) => !(h.pluginId === wrapped.pluginId && h.event === wrapped.event),
            ),
            wrapped,
          ];
        }
        recomputeRegistry();
      },
      undefined,
    );
  };

  const api: PittaHostApi = {
    version: "pitta-host-1.0",
    apiVersion: "1.0",
    snapshot: () => safeCall("snapshot", () => deps.snapshot(), null),
    shell: () => safeCall("shell", () => (typeof deps.shell === "function" ? deps.shell() : null), null),
    dispatch,
    notify,
    openCenterView,
    openToolWindow,
    openDialog,
    closeDialog,
    register,
    registerPanel,
    registerAction,
    registerDialog,
    registerMenu,
    registerMenuItem,
    registerEventHook,
  };
  hostApiDepsMap.set(api, deps);
  return api;
}
