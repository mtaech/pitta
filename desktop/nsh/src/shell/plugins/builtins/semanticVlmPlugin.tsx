// 内置多语轻量语义检索引擎插件（com.pitta.ext.semantic-vlm / pitta.bundled.semantic-vlm）。
// 支持魔搭 ModelScope、HuggingFace、HF 镜像与自定义地址按需下载 SigLIP 2 INT8 模型并管理本地向量索引。
import { cleanup, computed, signal, Text, token, View, type Component } from "nsh";
import * as PittaNative from "pitta-native";
import { TaskApi } from "pitta-native";
import { Badge, Button, type BadgeTone } from "../../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../../kit/tokens";
import { DialogInput, OptionChips } from "../../dialogs/common";
import { DialogFrame } from "../../dialogs/DialogFrame";
import { syncStateBusNow } from "../../stateBus";
import { cardSurface, insetSurface, textStyle } from "../../style";
import { dispatchState } from "../../zones/commands";
import { getBuiltinHostApi, type PittaHostApi } from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.semantic-vlm";
export const LEGACY_ID = "pitta.bundled.semantic-vlm";
export const SEMANTIC_VLM_DIALOG_SLOT = "semantic_vlm_manager";

export type SemanticSourcePreset = "modelscope" | "huggingface" | "hf_mirror" | "custom";
export type SemanticPreferredProvider = "auto" | "siglip2" | "bioclip";

export const SEMANTIC_PRESET_URLS: Record<Exclude<SemanticSourcePreset, "custom">, string> = {
  modelscope: "https://modelscope.cn/models/onnx-community/siglip2-base-patch16-224-ONNX/resolve/master",
  huggingface: "https://huggingface.co/onnx-community/siglip2-base-patch16-224-ONNX/resolve/main",
  hf_mirror: "https://hf-mirror.com/onnx-community/siglip2-base-patch16-224-ONNX/resolve/main",
};

export const DEFAULT_VISION_FILE = "onnx/vision_model_int8.onnx";
export const DEFAULT_TEXT_FILE = "onnx/text_model_int8.onnx";
export const DEFAULT_TOKENIZER_FILE = "tokenizer.json";

export const SEMANTIC_PROVIDER_OPTIONS: { value: SemanticPreferredProvider; label: string }[] = [
  { value: "auto", label: "自动" },
  { value: "siglip2", label: "SigLIP 2 多语轻量" },
  { value: "bioclip", label: "BioCLIP 2.5" },
];

export const SEMANTIC_SOURCE_OPTIONS: { value: SemanticSourcePreset; label: string }[] = [
  { value: "modelscope", label: "魔搭 ModelScope" },
  { value: "huggingface", label: "HuggingFace" },
  { value: "hf_mirror", label: "HF 镜像" },
  { value: "custom", label: "自定义" },
];

export const SEMANTIC_AUTO_INDEX_OPTIONS: { value: "on" | "off"; label: string }[] = [
  { value: "on", label: "开启" },
  { value: "off", label: "关闭" },
];

export type SemanticVlmStatus = {
  ok: boolean;
  pluginEnabled: boolean;
  installed: boolean;
  ready: boolean;
  downloading: boolean;
  progressPct: number;
  downloadedBytes: number;
  totalBytes: number;
  currentFile: string;
  error: string;
  sourcePreset: SemanticSourcePreset;
  baseUrl: string;
  visionFile: string;
  textFile: string;
  tokenizerFile: string;
  preferredProvider: SemanticPreferredProvider;
  autoIndexOnImport: boolean;
  modelDir: string;
  embedSpace: string;
  dim: number;
  hasBioClip: boolean;
  activeProvider: string;
  cachedEmbeddings: number;
  totalPhotos: number;
  indexedPhotos: number;
  unindexedPhotos: number;
  indexing: boolean;
  indexDone: number;
  indexTotal: number;
};

export type SemanticVlmConfigurePatch = Partial<{
  sourcePreset: SemanticSourcePreset;
  baseUrl: string;
  visionFile: string;
  textFile: string;
  tokenizerFile: string;
  preferredProvider: SemanticPreferredProvider;
  autoIndexOnImport: boolean;
}>;

export type SemanticVlmBridge = {
  status?: () => unknown;
  configure?: (request: unknown) => unknown;
  startDownload?: (request?: unknown) => unknown;
  cancelDownload?: () => unknown;
  removeModels?: () => unknown;
  encodeQuery?: (request: unknown) => unknown;
  buildIndex?: (request?: unknown) => unknown;
};

export function presetBaseUrlOf(preset: SemanticSourcePreset, currentUrl = ""): string {
  if (preset === "custom") return currentUrl;
  return SEMANTIC_PRESET_URLS[preset];
}

export function detectPresetFromUrl(url: string): SemanticSourcePreset {
  const trimmed = url.trim().replace(/\/+$/, "");
  for (const key of ["modelscope", "huggingface", "hf_mirror"] as const) {
    if (trimmed === SEMANTIC_PRESET_URLS[key]) return key;
  }
  return "custom";
}

function makeDefaultFallbackStatus(): SemanticVlmStatus {
  return {
    ok: true,
    pluginEnabled: true,
    installed: false,
    ready: false,
    downloading: false,
    progressPct: 0,
    downloadedBytes: 0,
    totalBytes: 0,
    currentFile: "",
    error: "",
    sourcePreset: "modelscope",
    baseUrl: SEMANTIC_PRESET_URLS.modelscope,
    visionFile: DEFAULT_VISION_FILE,
    textFile: DEFAULT_TEXT_FILE,
    tokenizerFile: DEFAULT_TOKENIZER_FILE,
    preferredProvider: "auto",
    autoIndexOnImport: true,
    modelDir: "",
    embedSpace: "siglip2-base-p16-224",
    dim: 768,
    hasBioClip: false,
    activeProvider: "none",
    cachedEmbeddings: 0,
    totalPhotos: 0,
    indexedPhotos: 0,
    unindexedPhotos: 0,
    indexing: false,
    indexDone: 0,
    indexTotal: 0,
  };
}

let fallbackStatus: SemanticVlmStatus = makeDefaultFallbackStatus();
let testBridgeOverride: SemanticVlmBridge | null = null;

/** 注入或清除单测专用 SemanticVlmApi 替身（null 时恢复读取 PittaNative.SemanticVlmApi）。 */
export function setSemanticVlmBridgeForTest(bridge: SemanticVlmBridge | null): void {
  testBridgeOverride = bridge;
  if (bridge == null) {
    fallbackStatus = makeDefaultFallbackStatus();
  }
  semanticVlmLiveStatus.set(readSemanticVlmStatusSync());
}

/** 读取原生或测试注入的 SemanticVlmApi 桥；未编译进当前二进制时返回 null。 */
export function getSemanticVlmApi(): SemanticVlmBridge | null {
  if (testBridgeOverride != null) return testBridgeOverride;
  return (PittaNative as unknown as { SemanticVlmApi?: SemanticVlmBridge }).SemanticVlmApi ?? null;
}

function isPromiseLike(v: unknown): v is PromiseLike<unknown> {
  return v != null && (typeof v === "object" || typeof v === "function") && typeof (v as { then?: unknown }).then === "function";
}

function normalizePreset(raw: unknown, fallback: SemanticSourcePreset): SemanticSourcePreset {
  if (raw === "modelscope" || raw === "huggingface" || raw === "hf_mirror" || raw === "custom") return raw;
  return fallback;
}

function normalizeProvider(raw: unknown, fallback: SemanticPreferredProvider): SemanticPreferredProvider {
  if (raw === "auto" || raw === "siglip2" || raw === "bioclip") return raw;
  return fallback;
}

export function normalizeSemanticVlmStatus(raw: unknown, base: SemanticVlmStatus = fallbackStatus): SemanticVlmStatus {
  if (raw == null || typeof raw !== "object") return { ...base };
  const o = raw as Record<string, unknown>;
  const sourcePreset = normalizePreset(o.sourcePreset, base.sourcePreset);
  const defaultUrl = sourcePreset === "custom" ? base.baseUrl : SEMANTIC_PRESET_URLS[sourcePreset];
  const baseUrl = typeof o.baseUrl === "string" && o.baseUrl.trim().length > 0 ? o.baseUrl.trim() : defaultUrl;
  const ready = typeof o.ready === "boolean" ? o.ready : base.ready;
  const installed = typeof o.installed === "boolean" ? o.installed : (ready || base.installed);
  const hasBioClip = typeof o.hasBioClip === "boolean" ? o.hasBioClip : base.hasBioClip;
  const preferredProvider = normalizeProvider(o.preferredProvider, base.preferredProvider);
  const rawActive = typeof o.activeProvider === "string" && o.activeProvider.length > 0 ? o.activeProvider : "";
  const activeProvider =
    rawActive !== ""
      ? rawActive
      : preferredProvider === "bioclip" && hasBioClip
        ? "bioclip"
        : ready && preferredProvider !== "bioclip"
          ? "siglip2"
          : hasBioClip && preferredProvider === "auto"
            ? "bioclip"
            : "none";

  const totalPhotos =
    typeof o.totalPhotos === "number" && Number.isFinite(o.totalPhotos)
      ? Math.max(0, Math.floor(o.totalPhotos))
      : base.totalPhotos;
  const indexedPhotos =
    typeof o.indexedPhotos === "number" && Number.isFinite(o.indexedPhotos)
      ? Math.max(0, Math.floor(o.indexedPhotos))
      : base.indexedPhotos;
  const unindexedPhotos =
    typeof o.unindexedPhotos === "number" && Number.isFinite(o.unindexedPhotos)
      ? Math.max(0, Math.floor(o.unindexedPhotos))
      : Math.max(0, totalPhotos - indexedPhotos);
  const indexing = typeof o.indexing === "boolean" ? o.indexing : base.indexing;
  const indexDone =
    typeof o.indexDone === "number" && Number.isFinite(o.indexDone)
      ? Math.max(0, Math.floor(o.indexDone))
      : base.indexDone;
  const indexTotal =
    typeof o.indexTotal === "number" && Number.isFinite(o.indexTotal)
      ? Math.max(0, Math.floor(o.indexTotal))
      : base.indexTotal;

  return {
    ok: o.ok !== false,
    pluginEnabled: typeof o.pluginEnabled === "boolean" ? o.pluginEnabled : base.pluginEnabled,
    installed,
    ready,
    downloading: o.downloading === true,
    progressPct: typeof o.progressPct === "number" && Number.isFinite(o.progressPct) ? Math.max(0, Math.min(100, o.progressPct)) : 0,
    downloadedBytes: typeof o.downloadedBytes === "number" && Number.isFinite(o.downloadedBytes) ? Math.max(0, o.downloadedBytes) : 0,
    totalBytes: typeof o.totalBytes === "number" && Number.isFinite(o.totalBytes) ? Math.max(0, o.totalBytes) : 0,
    currentFile: typeof o.currentFile === "string" ? o.currentFile : "",
    error: typeof o.error === "string" ? o.error : "",
    sourcePreset,
    baseUrl,
    visionFile: typeof o.visionFile === "string" && o.visionFile.trim().length > 0 ? o.visionFile.trim() : base.visionFile,
    textFile: typeof o.textFile === "string" && o.textFile.trim().length > 0 ? o.textFile.trim() : base.textFile,
    tokenizerFile: typeof o.tokenizerFile === "string" && o.tokenizerFile.trim().length > 0 ? o.tokenizerFile.trim() : base.tokenizerFile,
    preferredProvider,
    autoIndexOnImport: typeof o.autoIndexOnImport === "boolean" ? o.autoIndexOnImport : base.autoIndexOnImport,
    modelDir: typeof o.modelDir === "string" ? o.modelDir : base.modelDir,
    embedSpace: typeof o.embedSpace === "string" && o.embedSpace.length > 0 ? o.embedSpace : base.embedSpace,
    dim: typeof o.dim === "number" && Number.isFinite(o.dim) && o.dim > 0 ? Math.floor(o.dim) : base.dim,
    hasBioClip,
    activeProvider,
    cachedEmbeddings:
      typeof o.cachedEmbeddings === "number" && Number.isFinite(o.cachedEmbeddings)
        ? Math.max(0, Math.floor(o.cachedEmbeddings))
        : base.cachedEmbeddings,
    totalPhotos,
    indexedPhotos,
    unindexedPhotos,
    indexing,
    indexDone,
    indexTotal,
  };
}

/** 同步读取当前状态（异步桥则在回调返回后自动刷新全局信号）。 */
export function readSemanticVlmStatusSync(): SemanticVlmStatus {
  const api = getSemanticVlmApi();
  if (api == null || typeof api.status !== "function") {
    return { ...fallbackStatus };
  }
  try {
    const raw = api.status();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const next = normalizeSemanticVlmStatus(resolved);
          fallbackStatus = next;
          semanticVlmLiveStatus.set(next);
        },
        () => {},
      );
      return { ...fallbackStatus };
    }
    const next = normalizeSemanticVlmStatus(raw);
    fallbackStatus = next;
    return next;
  } catch {
    return { ...fallbackStatus };
  }
}

/** 跨组件共享的实时语义模型状态信号（FilterBar 语义栏、管理弹窗与设置页实时同步）。 */
export const semanticVlmLiveStatus = signal<SemanticVlmStatus>(readSemanticVlmStatusSync());

/** 主动轮询一次 SemanticVlmApi.status() 并同步更新 semanticVlmLiveStatus。 */
export function refreshSemanticVlmStatus(onUpdated?: (st: SemanticVlmStatus) => void): SemanticVlmStatus {
  const api = getSemanticVlmApi();
  if (api == null || typeof api.status !== "function") {
    const cur = { ...fallbackStatus };
    semanticVlmLiveStatus.set(cur);
    onUpdated?.(cur);
    return cur;
  }
  try {
    const raw = api.status();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const next = normalizeSemanticVlmStatus(resolved);
          fallbackStatus = next;
          semanticVlmLiveStatus.set(next);
          onUpdated?.(next);
        },
        () => {},
      );
      return semanticVlmLiveStatus();
    }
    const next = normalizeSemanticVlmStatus(raw);
    fallbackStatus = next;
    semanticVlmLiveStatus.set(next);
    onUpdated?.(next);
    return next;
  } catch {
    return semanticVlmLiveStatus();
  }
}

function applyResultToLiveStatus(raw: unknown, patchFallback?: Partial<SemanticVlmStatus>): SemanticVlmStatus {
  if (patchFallback != null) {
    fallbackStatus = normalizeSemanticVlmStatus({ ...fallbackStatus, ...patchFallback }, fallbackStatus);
  }
  const next = raw != null && typeof raw === "object" ? normalizeSemanticVlmStatus(raw, fallbackStatus) : { ...fallbackStatus };
  fallbackStatus = next;
  semanticVlmLiveStatus.set(next);
  return next;
}

/** 更新并持久化语义模型配置（无原生桥时更新内存回退状态）。 */
export function configureSemanticVlm(patch: SemanticVlmConfigurePatch): SemanticVlmStatus {
  const nextPreset = patch.sourcePreset ?? fallbackStatus.sourcePreset;
  const nextUrl =
    patch.baseUrl !== undefined
      ? patch.baseUrl
      : patch.sourcePreset !== undefined && patch.sourcePreset !== "custom"
        ? SEMANTIC_PRESET_URLS[patch.sourcePreset]
        : fallbackStatus.baseUrl;
  const mergedPatch: Partial<SemanticVlmStatus> = {
    sourcePreset: nextPreset,
    baseUrl: nextUrl,
    visionFile: patch.visionFile ?? fallbackStatus.visionFile,
    textFile: patch.textFile ?? fallbackStatus.textFile,
    tokenizerFile: patch.tokenizerFile ?? fallbackStatus.tokenizerFile,
    preferredProvider: patch.preferredProvider ?? fallbackStatus.preferredProvider,
    autoIndexOnImport: patch.autoIndexOnImport ?? fallbackStatus.autoIndexOnImport,
  };
  const api = getSemanticVlmApi();
  if (api == null || typeof api.configure !== "function") {
    return applyResultToLiveStatus(null, mergedPatch);
  }
  try {
    const raw = api.configure(JSON.stringify(patch));
    if (isPromiseLike(raw)) {
      const optimistic = applyResultToLiveStatus(null, mergedPatch);
      void raw.then(
        (resolved) => applyResultToLiveStatus(resolved),
        () => {},
      );
      return optimistic;
    }
    return applyResultToLiveStatus(raw, mergedPatch);
  } catch (err) {
    return applyResultToLiveStatus(
      { ...fallbackStatus, ...mergedPatch, ok: false, error: err instanceof Error ? err.message : String(err) },
      mergedPatch,
    );
  }
}

/** 启动后台语义模型下载。 */
export function startSemanticVlmDownload(request?: SemanticVlmConfigurePatch): SemanticVlmStatus {
  const api = getSemanticVlmApi();
  if (api == null || typeof api.startDownload !== "function") {
    return applyResultToLiveStatus({
      ...fallbackStatus,
      ...(request ?? {}),
      ok: false,
      downloading: false,
      error: "当前环境未加载 SemanticVlmApi 原生下载模块",
    });
  }
  try {
    const payload = request != null ? JSON.stringify(request) : JSON.stringify({});
    const raw = api.startDownload(payload);
    if (isPromiseLike(raw)) {
      const optimistic = applyResultToLiveStatus({ ...fallbackStatus, ...(request ?? {}), downloading: true, error: "" });
      void raw.then(
        (resolved) => applyResultToLiveStatus(resolved),
        (err) =>
          applyResultToLiveStatus({
            ...fallbackStatus,
            downloading: false,
            error: err instanceof Error ? err.message : "启动下载失败",
          }),
      );
      return optimistic;
    }
    return applyResultToLiveStatus(raw);
  } catch (err) {
    return applyResultToLiveStatus({
      ...fallbackStatus,
      downloading: false,
      error: err instanceof Error ? err.message : "启动下载失败",
    });
  }
}

/** 取消正在进行的模型下载。 */
export function cancelSemanticVlmDownload(): SemanticVlmStatus {
  const api = getSemanticVlmApi();
  if (api == null || typeof api.cancelDownload !== "function") {
    return applyResultToLiveStatus({ ...fallbackStatus, downloading: false });
  }
  try {
    const raw = api.cancelDownload();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => applyResultToLiveStatus(resolved, { downloading: false }),
        () => applyResultToLiveStatus(null, { downloading: false }),
      );
      return applyResultToLiveStatus(null, { downloading: false });
    }
    return applyResultToLiveStatus(raw, { downloading: false });
  } catch {
    return applyResultToLiveStatus(null, { downloading: false });
  }
}

/** 清理已下载的本地语义模型缓存文件（保留配置）。 */
export function removeSemanticVlmModels(): SemanticVlmStatus {
  const api = getSemanticVlmApi();
  if (api == null || typeof api.removeModels !== "function") {
    return applyResultToLiveStatus(null, { installed: false, ready: false, downloading: false, progressPct: 0 });
  }
  try {
    const raw = api.removeModels();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => applyResultToLiveStatus(resolved, { installed: false, ready: false }),
        () => {},
      );
      return applyResultToLiveStatus(null, { installed: false, ready: false });
    }
    return applyResultToLiveStatus(raw, { installed: false, ready: false });
  } catch (err) {
    return applyResultToLiveStatus({
      ...fallbackStatus,
      error: err instanceof Error ? err.message : "清理模型缓存失败",
    });
  }
}

/** 调用 SigLIP 2 文本塔编码自然语言查询，未索引目录将自动触发后台语义索引并刷新状态总线。 */
export function encodeSemanticVlmQuery(query: string): boolean {
  const api = getSemanticVlmApi();
  if (api == null || typeof api.encodeQuery !== "function") return false;
  try {
    const raw = api.encodeQuery(JSON.stringify({ query }));
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          if (resolved == null || (typeof resolved === "object" && (resolved as { ok?: unknown }).ok !== false)) {
            const autoStarted =
              resolved != null &&
              typeof resolved === "object" &&
              (resolved as { autoIndexingStarted?: unknown }).autoIndexingStarted === true;
            if (autoStarted) {
              refreshSemanticVlmStatus();
            }
            syncStateBusNow({ domains: autoStarted ? ["pipeline", "tasks", "view"] : ["pipeline", "view"] });
          }
        },
        () => {},
      );
      return true;
    }
    if (raw == null || (typeof raw === "object" && (raw as { ok?: unknown }).ok !== false)) {
      const autoStarted =
        raw != null &&
        typeof raw === "object" &&
        (raw as { autoIndexingStarted?: unknown }).autoIndexingStarted === true;
      if (autoStarted) {
        refreshSemanticVlmStatus();
      }
      syncStateBusNow({ domains: autoStarted ? ["pipeline", "tasks", "view"] : ["pipeline", "view"] });
      return true;
    }
    return false;
  } catch {
    return false;
  }
}

/** 建立或重建当前目录语义向量索引（优先走 SemanticVlmApi.buildIndex，回退 triggerExtractEmbeddings）。 */
export function buildSemanticVlmIndex(force = false): SemanticVlmStatus {
  const api = getSemanticVlmApi();
  if (api != null && typeof api.buildIndex === "function") {
    try {
      const raw = api.buildIndex(JSON.stringify({ force }));
      if (isPromiseLike(raw)) {
        void raw.then(
          (resolved) => {
            applyResultToLiveStatus(resolved);
            syncStateBusNow({ domains: ["tasks", "pipeline", "view"] });
          },
          () => {},
        );
        return semanticVlmLiveStatus();
      }
      const next = applyResultToLiveStatus(raw);
      syncStateBusNow({ domains: ["tasks", "pipeline", "view"] });
      return next;
    } catch {
      // 回退 TaskApi
    }
  }
  triggerExtractEmbeddings();
  return refreshSemanticVlmStatus();
}

/** 取消当前正在进行的目录语义向量提取任务。 */
export function cancelSemanticVlmIndex(): SemanticVlmStatus {
  try {
    const fn = (TaskApi as unknown as { cancelExtractEmbeddings?: () => unknown }).cancelExtractEmbeddings;
    if (typeof fn === "function") {
      fn();
    }
  } catch {
    // 忽略无任务桥环境
  }
  syncStateBusNow({ domains: ["tasks", "view"] });
  return refreshSemanticVlmStatus();
}

/** 打开语义检索引擎管理弹窗（优先复用内置宿主 API，同步刷新 DialogHost）。 */
export function openSemanticVlmManagerDialog(): void {
  const host = getBuiltinHostApi();
  if (host != null) {
    host.openDialog(SEMANTIC_VLM_DIALOG_SLOT, PLUGIN_ID);
    return;
  }
  dispatchState({
    kind: "OpenDialog",
    dialog: { kind: "pluginModal", pluginId: PLUGIN_ID, slotId: SEMANTIC_VLM_DIALOG_SLOT },
  });
}

/** 触发当前目录照片语义向量提取任务。 */
export function triggerExtractEmbeddings(): void {
  try {
    const fn = (TaskApi as unknown as { extractEmbeddings?: () => unknown }).extractEmbeddings;
    if (typeof fn === "function") {
      fn();
      syncStateBusNow({ domains: ["tasks", "view"] });
      return;
    }
  } catch {
    // 回退状态命令
  }
  dispatchState({ kind: "ExtractEmbeddings" });
}

/** 筛选栏「语义模型」按钮精简状态文案。 */
export function formatSemanticModelButtonLabel(st: SemanticVlmStatus, fallbackHasBioClip = false): string {
  if (st.downloading) {
    const pct = Number.isFinite(st.progressPct) ? Math.max(0, Math.min(100, Math.round(st.progressPct))) : 0;
    return "下载模型 " + String(pct) + "%";
  }
  if (st.ready && st.activeProvider === "siglip2") {
    return "语义模型: SigLIP2 就绪";
  }
  if (st.activeProvider === "bioclip" || (!st.ready && (st.hasBioClip || fallbackHasBioClip) && st.preferredProvider !== "siglip2")) {
    return "语义模型: BioCLIP";
  }
  if (st.ready) {
    return "语义模型: SigLIP2 就绪";
  }
  return "下载语义模型";
}

function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1024 * 1024) return (bytes / (1024 * 1024)).toFixed(1) + " MB";
  if (bytes >= 1024) return Math.round(bytes / 1024) + " KB";
  return Math.round(bytes) + " B";
}

function statusBadgeSpecOf(st: SemanticVlmStatus): { label: string; tone: BadgeTone } {
  if (st.downloading) {
    return { label: "下载中", tone: "warning" };
  }
  if (st.ready) {
    return { label: "SigLIP 2 已就绪", tone: "success" };
  }
  return { label: "未下载 · 约 360 MB INT8", tone: "neutral" };
}

function activeProviderBadgeLabelOf(st: SemanticVlmStatus): string {
  if (st.activeProvider === "siglip2" || (st.ready && st.preferredProvider !== "bioclip")) {
    return "当前: SigLIP 2";
  }
  if (st.activeProvider === "bioclip") {
    return "当前: BioCLIP 2.5";
  }
  return "当前: 未就绪";
}

/** 挂载期无副作用状态同步与 250ms 下载/索引进度轮询器。 */
function attachSemanticStatusPoller(onStatusSync?: (st: SemanticVlmStatus) => void): void {
  queueMicrotask(() => {
    const latest = refreshSemanticVlmStatus();
    onStatusSync?.(latest);
  });
  const timer = setInterval(() => {
    const cur = semanticVlmLiveStatus();
    if (cur.downloading || cur.indexing) {
      const latest = refreshSemanticVlmStatus();
      onStatusSync?.(latest);
    }
  }, 250);
  cleanup(() => clearInterval(timer));
}

function FieldRow(props: { label: string; children: unknown }) {
  return (
    <View style={{ flexDirection: "column", gap: 4, minWidth: 0 }}>
      <Text style={textStyle("caption", "muted-foreground", "600")}>{props.label}</Text>
      {props.children as any}
    </View>
  );
}

/** 独立模态窗：已就绪时置顶当前目录语义索引卡片，未就绪或异常时自动展开模型源与缓存设置。 */
function SemanticVlmManagerModal(props: { onClose: () => void }) {
  const boot = readSemanticVlmStatusSync();
  const preferredProvider = signal<SemanticPreferredProvider>(boot.preferredProvider);
  const sourcePreset = signal<SemanticSourcePreset>(boot.sourcePreset);
  const baseUrl = signal<string>(boot.baseUrl);
  const visionFile = signal<string>(boot.visionFile);
  const textFile = signal<string>(boot.textFile);
  const tokenizerFile = signal<string>(boot.tokenizerFile);
  const dirtyInputs = signal<boolean>(false);
  const manualSourceOpen = signal<boolean>(false);

  attachSemanticStatusPoller((st) => {
    if (!dirtyInputs()) {
      preferredProvider.set(st.preferredProvider);
      sourcePreset.set(st.sourcePreset);
      baseUrl.set(st.baseUrl);
      visionFile.set(st.visionFile);
      textFile.set(st.textFile);
      tokenizerFile.set(st.tokenizerFile);
    }
  });

  const st = () => semanticVlmLiveStatus();
  const badgeSpec = computed(() => statusBadgeSpecOf(st()));
  const progressPct = computed(() => {
    const p = st().progressPct;
    return Number.isFinite(p) ? Math.max(0, Math.min(100, Math.round(p))) : 0;
  });
  const indexProgressPct = computed(() => {
    const cur = st();
    if (cur.indexing && cur.indexTotal > 0) {
      return Math.max(0, Math.min(100, Math.round((cur.indexDone / cur.indexTotal) * 100)));
    }
    if (cur.totalPhotos > 0) {
      return Math.max(0, Math.min(100, Math.round((cur.indexedPhotos / cur.totalPhotos) * 100)));
    }
    return 0;
  });
  const indexCountLabel = computed(() => {
    const cur = st();
    if (cur.totalPhotos > 0) {
      return `已索引 ${cur.indexedPhotos} / ${cur.totalPhotos} 张`;
    }
    if (cur.cachedEmbeddings > 0) {
      return `已索引 ${cur.cachedEmbeddings} / ${cur.cachedEmbeddings} 张`;
    }
    return "已索引 0 / 0 张";
  });
  const forceExpandSource = computed(() => {
    const cur = st();
    return !cur.ready || cur.downloading || Boolean(cur.error);
  });
  const sourceSectionOpen = computed(() => forceExpandSource() || manualSourceOpen());

  const selectProvider = (next: SemanticPreferredProvider) => {
    preferredProvider.set(next);
    configureSemanticVlm({ preferredProvider: next });
  };

  const selectPreset = (next: SemanticSourcePreset) => {
    sourcePreset.set(next);
    const nextUrl = presetBaseUrlOf(next, baseUrl());
    baseUrl.set(nextUrl);
    dirtyInputs.set(false);
    configureSemanticVlm({ sourcePreset: next, baseUrl: nextUrl });
  };

  const updateBaseUrl = (nextUrl: string) => {
    dirtyInputs.set(true);
    baseUrl.set(nextUrl);
    const matched = detectPresetFromUrl(nextUrl);
    sourcePreset.set(matched);
    configureSemanticVlm({ sourcePreset: matched, baseUrl: nextUrl.trim() });
  };

  const updateVisionFile = (val: string) => {
    dirtyInputs.set(true);
    visionFile.set(val);
    if (val.trim().length > 0) {
      configureSemanticVlm({ visionFile: val.trim() });
    }
  };

  const updateTextFile = (val: string) => {
    dirtyInputs.set(true);
    textFile.set(val);
    if (val.trim().length > 0) {
      configureSemanticVlm({ textFile: val.trim() });
    }
  };

  const updateTokenizerFile = (val: string) => {
    dirtyInputs.set(true);
    tokenizerFile.set(val);
    if (val.trim().length > 0) {
      configureSemanticVlm({ tokenizerFile: val.trim() });
    }
  };

  const handleDownload = () => {
    const patch: SemanticVlmConfigurePatch = {
      preferredProvider: preferredProvider(),
      sourcePreset: sourcePreset(),
      baseUrl: baseUrl().trim() || SEMANTIC_PRESET_URLS.modelscope,
      visionFile: visionFile().trim() || DEFAULT_VISION_FILE,
      textFile: textFile().trim() || DEFAULT_TEXT_FILE,
      tokenizerFile: tokenizerFile().trim() || DEFAULT_TOKENIZER_FILE,
    };
    dirtyInputs.set(false);
    configureSemanticVlm(patch);
    startSemanticVlmDownload(patch);
  };

  const handleBuildMissing = () => {
    buildSemanticVlmIndex(false);
  };

  const handleRebuildAll = () => {
    buildSemanticVlmIndex(true);
  };

  const handleRemove = () => {
    removeSemanticVlmModels();
  };

  const renderDownloadProgressAndError = () => (
    <>
      <If when={st().downloading}>
        {() => (
          <View testID="semantic-download-progress" style={{ flexDirection: "column", gap: 4, minWidth: 0 }}>
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
              <Text
                testID="semantic-download-file"
                style={[
                  textStyle("caption", "primary", "600"),
                  { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" },
                ]}
              >
                {st().currentFile !== "" ? st().currentFile : "准备下载"}
              </Text>
              <Text
                testID="semantic-download-bytes"
                style={[
                  textStyle("caption", "muted-foreground"),
                  { flexShrink: 0, fontVariant: ["tabular-nums"] },
                ]}
              >
                {formatBytesCompact(st().downloadedBytes) +
                  (st().totalBytes > 0 ? " / " + formatBytesCompact(st().totalBytes) : "") +
                  " · " +
                  String(progressPct()) +
                  "%"}
              </Text>
            </View>
            <View style={{ height: 5, borderRadius: 2.5, backgroundColor: token("muted"), overflow: "hidden" }}>
              <View
                testID="semantic-download-bar-fill"
                style={{
                  width: `${progressPct()}%`,
                  height: 5,
                  borderRadius: 2.5,
                  backgroundColor: token("primary"),
                }}
              />
            </View>
          </View>
        )}
      </If>

      <If when={st().error !== ""}>
        {() => (
          <Text
            testID="semantic-error"
            style={{ fontSize: TEXT.caption, color: token("pitta-danger"), fontWeight: "500" }}
          >
            {st().error}
          </Text>
        )}
      </If>
    </>
  );

  return (
    <DialogFrame
      testID="semantic-vlm-dialog"
      title="语义检索引擎"
      size="xl"
      cancelLabel="关闭"
      onClose={props.onClose}
    >
      <View style={{ flexDirection: "column", gap: 8, minWidth: 0 }}>
        {/* 1. 主状态卡：模型已就绪时优先置顶「当前目录语义索引」，未下载时引导一键下载 */}
        <If
          when={st().ready}
          else={
            <View
              testID="semantic-status-card"
              style={[cardSurface({ padding: 10, gap: 6 }), { minWidth: 0 }]}
            >
              <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, minWidth: 0 }}>
                  <Badge
                    testID="semantic-status-badge"
                    tone={badgeSpec().tone}
                    label={badgeSpec().label}
                  />
                  <Badge
                    testID="semantic-active-provider-badge"
                    tone={st().activeProvider === "bioclip" ? "primary" : "neutral"}
                    label={activeProviderBadgeLabelOf(st())}
                  />
                  <If when={st().totalPhotos > 0 || st().cachedEmbeddings > 0}>
                    {() => (
                      <Badge
                        tone="neutral"
                        label={indexCountLabel()}
                      />
                    )}
                  </If>
                </View>
                <Text style={[textStyle("caption", "muted-foreground"), { fontVariant: ["tabular-nums"] }]}>
                  {st().embedSpace}
                </Text>
              </View>

              <View style={{ flexDirection: "row", alignItems: "center", gap: 6, minWidth: 0 }}>
                <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"存储路径"}</Text>
                <Text
                  testID="semantic-model-dir"
                  style={[
                    textStyle("caption", "foreground"),
                    { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis", fontVariant: ["tabular-nums"] },
                  ]}
                >
                  {st().modelDir !== "" ? st().modelDir : "plugin-data/pitta.semantic.siglip2/models"}
                </Text>
              </View>

              {renderDownloadProgressAndError()}

              <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, paddingTop: 2 }}>
                <If
                  when={!st().downloading}
                  else={
                    <Button
                      testID="semantic-btn-cancel-download"
                      size="sm"
                      variant="danger"
                      label="取消下载"
                      onPress={() => cancelSemanticVlmDownload()}
                    />
                  }
                >
                  <Button
                    testID="semantic-btn-download"
                    size="sm"
                    variant="primary"
                    icon="download"
                    label="下载模型"
                    onPress={handleDownload}
                  />
                </If>
                <Button
                  testID="semantic-btn-extract"
                  size="sm"
                  variant="secondary"
                  icon="sparkles"
                  label="建立语义索引"
                  onPress={handleBuildMissing}
                />
                <Button
                  testID="semantic-btn-remove"
                  size="sm"
                  variant="ghost"
                  icon="trash"
                  label="清理本地模型"
                  disabled={!st().installed || st().downloading}
                  onPress={handleRemove}
                />
              </View>
            </View>
          }
        >
          {() => (
            <View
              testID="semantic-status-card"
              style={[cardSurface({ padding: 10, gap: 6 }), { minWidth: 0 }]}
            >
              <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, minWidth: 0 }}>
                  <Text style={textStyle("label", "foreground", "600")}>{"当前目录语义索引"}</Text>
                  <Badge
                    testID="semantic-status-badge"
                    tone="success"
                    label="SigLIP 2 已就绪"
                  />
                  <Badge
                    testID="semantic-active-provider-badge"
                    tone="primary"
                    label={activeProviderBadgeLabelOf(st())}
                  />
                </View>
                <Text
                  testID="semantic-index-count"
                  style={[
                    textStyle("label", st().unindexedPhotos === 0 && st().totalPhotos > 0 ? "primary" : "foreground", "600"),
                    { fontVariant: ["tabular-nums"] },
                  ]}
                >
                  {indexCountLabel()}
                </Text>
              </View>

              <If
                when={st().indexing}
                else={
                  <If when={st().totalPhotos > 0}>
                    {() => (
                      <View style={{ height: 4, borderRadius: 2, backgroundColor: token("muted"), overflow: "hidden" }}>
                        <View
                          style={{
                            width: `${indexProgressPct()}%`,
                            height: 4,
                            borderRadius: 2,
                            backgroundColor: st().unindexedPhotos === 0 ? token("pitta-success") : token("primary"),
                          }}
                        />
                      </View>
                    )}
                  </If>
                }
              >
                {() => (
                  <View testID="semantic-index-progress" style={{ flexDirection: "column", gap: 4, minWidth: 0 }}>
                    <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                      <Text
                        style={[
                          textStyle("caption", "primary", "600"),
                          { flex: 1, minWidth: 0, fontVariant: ["tabular-nums"] },
                        ]}
                      >
                        {`正在建立索引 ${st().indexDone} / ${st().indexTotal > 0 ? st().indexTotal : st().totalPhotos}`}
                      </Text>
                      <Button
                        testID="semantic-btn-cancel-index"
                        size="sm"
                        variant="ghost"
                        label="取消"
                        onPress={() => cancelSemanticVlmIndex()}
                      />
                    </View>
                    <View style={{ height: 5, borderRadius: 2.5, backgroundColor: token("muted"), overflow: "hidden" }}>
                      <View
                        testID="semantic-index-bar-fill"
                        style={{
                          width: `${indexProgressPct()}%`,
                          height: 5,
                          borderRadius: 2.5,
                          backgroundColor: token("primary"),
                        }}
                      />
                    </View>
                  </View>
                )}
              </If>

              {renderDownloadProgressAndError()}

              <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 6, paddingTop: 2 }}>
                <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 }}>
                  <If when={!st().indexing && st().unindexedPhotos > 0}>
                    {() => (
                      <Button
                        testID="semantic-btn-extract"
                        size="sm"
                        variant="primary"
                        icon="sparkles"
                        label="建立语义索引"
                        onPress={handleBuildMissing}
                      />
                    )}
                  </If>
                  <If when={!st().indexing}>
                    {() => (
                      <Button
                        testID={st().unindexedPhotos > 0 ? "semantic-btn-reindex" : "semantic-btn-extract"}
                        size="sm"
                        variant={st().unindexedPhotos === 0 ? "secondary" : "ghost"}
                        icon="refresh"
                        label="重新索引"
                        onPress={handleRebuildAll}
                      />
                    )}
                  </If>
                </View>

                <If when={!forceExpandSource()}>
                  {() => (
                    <Button
                      testID="semantic-toggle-source-settings"
                      size="sm"
                      variant="ghost"
                      icon={sourceSectionOpen() ? "chevronDown" : "chevronRight"}
                      label="模型源与缓存设置"
                      onPress={() => manualSourceOpen.set(!sourceSectionOpen())}
                    />
                  )}
                </If>
              </View>
            </View>
          )}
        </If>

        {/* 2. 模型源与缓存设置（已就绪且无下载/报错时默认折叠，未下载或点击开关时展开） */}
        <If when={sourceSectionOpen()}>
          {() => (
            <View style={[insetSurface({ padding: 10, gap: 8 }), { minWidth: 0 }]}>
              <If when={st().ready}>
                {() => (
                  <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                    <View style={{ flexDirection: "row", alignItems: "center", gap: 6, flex: 1, minWidth: 180 }}>
                      <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"存储路径"}</Text>
                      <Text
                        testID="semantic-model-dir"
                        style={[
                          textStyle("caption", "foreground"),
                          { flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis", fontVariant: ["tabular-nums"] },
                        ]}
                      >
                        {st().modelDir !== "" ? st().modelDir : "plugin-data/pitta.semantic.siglip2/models"}
                      </Text>
                    </View>
                    <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 }}>
                      <If
                        when={!st().downloading}
                        else={
                          <Button
                            testID="semantic-btn-cancel-download"
                            size="sm"
                            variant="danger"
                            label="取消下载"
                            onPress={() => cancelSemanticVlmDownload()}
                          />
                        }
                      >
                        <Button
                          testID="semantic-btn-download"
                          size="sm"
                          variant="secondary"
                          icon="download"
                          label="重新下载"
                          onPress={handleDownload}
                        />
                      </If>
                      <Button
                        testID="semantic-btn-remove"
                        size="sm"
                        variant="ghost"
                        icon="trash"
                        label="清理本地模型"
                        disabled={!st().installed || st().downloading}
                        onPress={handleRemove}
                      />
                    </View>
                  </View>
                )}
              </If>

              <FieldRow label="检索引擎">
                <OptionChips
                  testID="semantic-provider"
                  value={preferredProvider()}
                  options={SEMANTIC_PROVIDER_OPTIONS}
                  ariaLabel="检索引擎"
                  onChange={selectProvider}
                />
              </FieldRow>

              <FieldRow label="导入后自动索引">
                <OptionChips
                  testID="semantic-auto-index-on-import"
                  value={st().autoIndexOnImport ? "on" : "off"}
                  options={SEMANTIC_AUTO_INDEX_OPTIONS}
                  ariaLabel="导入后自动索引"
                  onChange={(next) => configureSemanticVlm({ autoIndexOnImport: next === "on" })}
                />
              </FieldRow>

              <FieldRow label="下载源">
                <OptionChips
                  testID="semantic-source"
                  value={sourcePreset()}
                  options={SEMANTIC_SOURCE_OPTIONS}
                  ariaLabel="下载源"
                  onChange={selectPreset}
                />
              </FieldRow>

              <FieldRow label="模型地址">
                <DialogInput
                  testID="semantic-base-url"
                  value={baseUrl()}
                  placeholder={SEMANTIC_PRESET_URLS.modelscope}
                  label="模型地址"
                  onChange={updateBaseUrl}
                />
              </FieldRow>

              <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 6, minWidth: 0 }}>
                <View style={{ flex: 1, minWidth: 160, flexDirection: "column", gap: 3 }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{"视觉模型文件"}</Text>
                  <DialogInput
                    testID="semantic-vision-file"
                    value={visionFile()}
                    placeholder={DEFAULT_VISION_FILE}
                    label="视觉模型文件"
                    onChange={updateVisionFile}
                  />
                </View>
                <View style={{ flex: 1, minWidth: 160, flexDirection: "column", gap: 3 }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{"文本模型文件"}</Text>
                  <DialogInput
                    testID="semantic-text-file"
                    value={textFile()}
                    placeholder={DEFAULT_TEXT_FILE}
                    label="文本模型文件"
                    onChange={updateTextFile}
                  />
                </View>
                <View style={{ flex: 1, minWidth: 132, flexDirection: "column", gap: 3 }}>
                  <Text style={textStyle("caption", "muted-foreground")}>{"分词器文件"}</Text>
                  <DialogInput
                    testID="semantic-tokenizer-file"
                    value={tokenizerFile()}
                    placeholder={DEFAULT_TOKENIZER_FILE}
                    label="分词器文件"
                    onChange={updateTokenizerFile}
                  />
                </View>
              </View>
            </View>
          )}
        </If>
      </View>
    </DialogFrame>
  );
}

/** 嵌入「设置 -> 识别与插件 -> 插件设置页面」的紧凑配置区（确保 1024x600 零横向溢出）。 */
function SemanticVlmSettingsPanel(props: { onOpenManager: () => void }) {
  attachSemanticStatusPoller();
  const st = () => semanticVlmLiveStatus();
  const badgeSpec = computed(() => statusBadgeSpecOf(st()));

  return (
    <View testID="semantic-vlm-settings" style={{ flexDirection: "column", gap: 6, minWidth: 0 }}>
      <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
        <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, minWidth: 0 }}>
          <Badge tone={badgeSpec().tone} label={badgeSpec().label} />
          <Badge
            tone={st().ready || st().activeProvider === "bioclip" ? "primary" : "neutral"}
            label={activeProviderBadgeLabelOf(st())}
          />
        </View>
        <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
          <If
            when={!st().downloading}
            else={
              <Button
                testID="semantic-settings-cancel-download"
                size="sm"
                variant="danger"
                label={"取消 " + String(Math.round(st().progressPct)) + "%"}
                onPress={() => cancelSemanticVlmDownload()}
              />
            }
          >
            <Button
              testID="semantic-settings-download"
              size="sm"
              variant={st().ready ? "secondary" : "primary"}
              label="下载模型"
              onPress={() => startSemanticVlmDownload()}
            />
          </If>
          <Button
            testID="semantic-settings-open-manager"
            size="sm"
            variant="secondary"
            label="模型源与缓存"
            onPress={props.onOpenManager}
          />
        </View>
      </View>

      <View
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          gap: 6,
          paddingTop: 4,
          borderTopWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("pitta-row-border"),
          minWidth: 0,
        }}
      >
        <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"检索引擎"}</Text>
        <OptionChips
          testID="semantic-settings-provider"
          value={st().preferredProvider}
          options={SEMANTIC_PROVIDER_OPTIONS}
          ariaLabel="检索引擎"
          onChange={(next) => configureSemanticVlm({ preferredProvider: next })}
        />
      </View>

      <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, minWidth: 0 }}>
        <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"下载源"}</Text>
        <OptionChips
          testID="semantic-settings-source"
          value={st().sourcePreset}
          options={SEMANTIC_SOURCE_OPTIONS}
          ariaLabel="下载源"
          onChange={(next) =>
            configureSemanticVlm({
              sourcePreset: next,
              baseUrl: presetBaseUrlOf(next, st().baseUrl),
            })
          }
        />
      </View>

      <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6, minWidth: 0 }}>
        <Text style={[textStyle("caption", "muted-foreground", "600"), { flexShrink: 0 }]}>{"导入后自动索引"}</Text>
        <OptionChips
          testID="semantic-settings-auto-index"
          value={st().autoIndexOnImport ? "on" : "off"}
          options={SEMANTIC_AUTO_INDEX_OPTIONS}
          ariaLabel="导入后自动索引"
          onChange={(next) => configureSemanticVlm({ autoIndexOnImport: next === "on" })}
        />
      </View>
    </View>
  );
}

export function activateSemanticVlm(api: PittaHostApi): void {
  const openManager = () => api.openDialog(SEMANTIC_VLM_DIALOG_SLOT, PLUGIN_ID);

  const SemanticVlmDialog: Component = () => (
    <SemanticVlmManagerModal onClose={() => api.closeDialog()} />
  );

  const SemanticVlmSettingsSection: Component = () => (
    <SemanticVlmSettingsPanel onOpenManager={openManager} />
  );

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: SEMANTIC_VLM_DIALOG_SLOT,
    title: "语义检索引擎",
    selfFramed: true,
    render: SemanticVlmDialog,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: "settings",
    title: "语义检索引擎",
    kind: "settings_page",
    order: 35,
    render: SemanticVlmSettingsSection,
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-tools-semantic-vlm",
    testID: "menu-tools-semantic-vlm",
    menuId: "tools",
    icon: "sparkles",
    label: "语义检索引擎",
    anchor: "before:header-command-palette",
    run: openManager,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_semantic_vlm",
    label: "打开语义检索引擎",
    group: "CommandPalette",
    priority: 38,
    run: openManager,
  });

  api.registerEventHook?.({
    pluginId: PLUGIN_ID,
    event: "import.completed",
    description: "图片导入完成后自动增量建立 SigLIP 2 全画幅语义索引",
    run: () => {
      refreshSemanticVlmStatus();
    },
  });
}
