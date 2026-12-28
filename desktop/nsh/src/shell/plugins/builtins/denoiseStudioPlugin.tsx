// 内置 DeepPRIME + ACR 风格观鸟暗房降噪工作台插件（com.pitta.ext.denoise-studio / pitta.bundled.denoise-studio）。
// 支持 1:1 / 2:1 鸟眼与羽丝实时分屏窥镜、主图分屏卷帘前后对比、光学实时 / SCUNet PSNR / SCUNet GAN 三引擎、
// 5 档观鸟高感预设、6 项羽丝/鸟体保护精修滑杆与 HF 国内镜像一键模型管理。
import {
  cleanup,
  computed,
  Image,
  keymap,
  Scroll,
  signal,
  Text,
  token,
  View,
  type Component,
  type MouseEvent,
  type PressEvent,
} from "nsh";
import * as PittaNative from "pitta-native";
import { StateApi, TaskApi } from "pitta-native";
import { Badge, Button, Icon, type BadgeTone } from "../../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../../kit/tokens";
import { DialogInput, OptionChips } from "../../dialogs/common";
import { DialogFrame } from "../../dialogs/DialogFrame";
import { shellUi } from "../../state";
import { subscribeStateBus, syncStateBusNow } from "../../stateBus";
import { cardSurface, insetSurface, shellFocus, textStyle } from "../../style";
import { dispatchState } from "../../zones/commands";
import {
  getBuiltinHostApi,
  isExtensionEnabled,
  registeredMenuItems,
  type PittaHostApi,
} from "../hostApi";

export const PLUGIN_ID = "com.pitta.ext.denoise-studio";
export const LEGACY_ID = "pitta.bundled.denoise-studio";
export const DENOISE_PANEL_SLOT = "denoise";
export const DENOISE_MODEL_DIALOG_SLOT = "denoise_model_manager";
export const DENOISE_SETTINGS_SLOT = "denoise_settings";

export type DenoiseEngineKind = "optical" | "scunet_psnr" | "scunet_gan";
export type DenoisePresetKind =
  | "custom"
  | "balanced"
  | "forest_high_iso"
  | "bif_fast"
  | "waterfowl"
  | "extreme_night";
export type DenoiseCompareMode = "split" | "after" | "before";
export type DenoiseLoupeTarget = "eye_focus" | "plumage" | "background" | "custom";
export type DenoiseModelSourcePreset = "hf_mirror" | "huggingface" | "custom";
export type DenoiseModelVariant = "psnr" | "gan";

export type DenoiseSliderField =
  | "luminance"
  | "featherDetail"
  | "chroma"
  | "subjectMask"
  | "backgroundSmooth"
  | "microSharpen";

export type DenoiseRecipe = {
  engine: DenoiseEngineKind;
  preset: DenoisePresetKind;
  luminance: number;
  featherDetail: number;
  chroma: number;
  subjectMask: number;
  backgroundSmooth: number;
  microSharpen: number;
  compareMode: DenoiseCompareMode;
  splitRatio: number;
};

export type DenoiseLoupeResult = {
  ok: boolean;
  target: DenoiseLoupeTarget;
  zoom: 1 | 2;
  centerX: number;
  centerY: number;
  beforeDataUri: string;
  afterDataUri: string;
  splitDataUri: string;
};

export type DenoiseStudioStatus = {
  ok: boolean;
  hasPhoto: boolean;
  path: string;
  fileName: string;
  isNonImage: boolean;
  width: number;
  height: number;
  iso: number | null;
  shutter: string;
  aperture: string;
  isRaw: boolean;
  subjectCount: number;
  hasFocusPoint: boolean;
  hasActivePreview: boolean;
  hasClipboard: boolean;
  denoising: boolean;
  doneTiles: number;
  totalTiles: number;
  progressPct: number;
  recipe: DenoiseRecipe;
  compareMode: DenoiseCompareMode;
  splitRatio: number;
  psnrReady: boolean;
  ganReady: boolean;
  externalPluginReady: boolean;
  downloading: boolean;
  downloadVariant: DenoiseModelVariant;
  downloadProgressPct: number;
  downloadedBytes: number;
  totalBytes: number;
  currentFile: string;
  downloadError: string;
  sourcePreset: DenoiseModelSourcePreset;
  baseUrl: string;
  modelDir: string;
};

export type DenoiseModelConfigurePatch = Partial<{
  sourcePreset: DenoiseModelSourcePreset;
  baseUrl: string;
  variant: DenoiseModelVariant;
}>;

export type DenoiseStudioBridge = {
  status?: (req?: unknown) => unknown;
  renderLoupe?: (req?: unknown) => unknown;
  setRecipe?: (req: unknown) => unknown;
  autoMatchIso?: (req?: unknown) => unknown;
  applyPreview?: (req?: unknown) => unknown;
  cancelPreview?: () => unknown;
  cancelDenoise?: () => unknown;
  setCompare?: (req: unknown) => unknown;
  clearPreview?: () => unknown;
  saveCopy?: (req?: unknown) => unknown;
  copyRecipe?: () => unknown;
  pasteRecipe?: () => unknown;
  configureModel?: (req: unknown) => unknown;
  startModelDownload?: (req?: unknown) => unknown;
  cancelModelDownload?: () => unknown;
  removeModels?: (req?: unknown) => unknown;
};

export const DENOISE_MODEL_PRESET_URLS: Record<
  Exclude<DenoiseModelSourcePreset, "custom">,
  string
> = {
  hf_mirror: "https://hf-mirror.com/Heliosoph/scunet-onnx/resolve/main",
  huggingface: "https://huggingface.co/Heliosoph/scunet-onnx/resolve/main",
};

export const DENOISE_MODEL_SOURCE_OPTIONS: {
  value: DenoiseModelSourcePreset;
  label: string;
}[] = [
  { value: "hf_mirror", label: "HF 国内镜像 (推荐)" },
  { value: "huggingface", label: "HuggingFace" },
  { value: "custom", label: "自定义" },
];

export const DEFAULT_DENOISE_RECIPE: DenoiseRecipe = {
  engine: "optical",
  preset: "balanced",
  luminance: 55,
  featherDetail: 72,
  chroma: 68,
  subjectMask: 75,
  backgroundSmooth: 40,
  microSharpen: 25,
  compareMode: "split",
  splitRatio: 0.5,
};

export type DenoiseSliderSpec = {
  field: DenoiseSliderField;
  label: string;
  defaultValue: number;
};

export const DENOISE_SLIDER_SPECS: readonly DenoiseSliderSpec[] = [
  { field: "luminance", label: "明度降噪", defaultValue: 55 },
  { field: "featherDetail", label: "羽丝细节", defaultValue: 72 },
  { field: "chroma", label: "彩噪消除", defaultValue: 68 },
  { field: "subjectMask", label: "鸟体保护", defaultValue: 75 },
  { field: "backgroundSmooth", label: "散景柔化", defaultValue: 40 },
  { field: "microSharpen", label: "眼神微锐", defaultValue: 25 },
];

export const DENOISE_PRESET_RECIPES: Record<
  Exclude<DenoisePresetKind, "custom" | "balanced">,
  Pick<
    DenoiseRecipe,
    | "luminance"
    | "featherDetail"
    | "chroma"
    | "subjectMask"
    | "backgroundSmooth"
    | "microSharpen"
  >
> = {
  forest_high_iso: {
    luminance: 68,
    featherDetail: 76,
    chroma: 78,
    subjectMask: 82,
    backgroundSmooth: 55,
    microSharpen: 28,
  },
  bif_fast: {
    luminance: 54,
    featherDetail: 82,
    chroma: 66,
    subjectMask: 80,
    backgroundSmooth: 42,
    microSharpen: 34,
  },
  waterfowl: {
    luminance: 48,
    featherDetail: 78,
    chroma: 64,
    subjectMask: 76,
    backgroundSmooth: 62,
    microSharpen: 24,
  },
  extreme_night: {
    luminance: 86,
    featherDetail: 66,
    chroma: 92,
    subjectMask: 88,
    backgroundSmooth: 72,
    microSharpen: 22,
  },
};

export const DENOISE_SCENE_PRESETS: readonly {
  id: "auto" | "forest_high_iso" | "bif_fast" | "waterfowl" | "extreme_night";
  label: string;
}[] = [
  { id: "auto", label: "ISO自动" },
  { id: "forest_high_iso", label: "林鸟暗光" },
  { id: "bif_fast", label: "飞版高速" },
  { id: "waterfowl", label: "水鸟纯净" },
  { id: "extreme_night", label: "极限高感" },
];

export const DENOISE_ENGINE_OPTIONS: readonly {
  id: DenoiseEngineKind;
  label: string;
}[] = [
  { id: "optical", label: "光学" },
  { id: "scunet_psnr", label: "DeepPRIME" },
  { id: "scunet_gan", label: "XD" },
];

const FALLBACK_TINY_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

const RAW_EXTENSIONS = new Set([
  "nef",
  "nrw",
  "cr2",
  "cr3",
  "arw",
  "srf",
  "sr2",
  "rw2",
  "orf",
  "raf",
  "dng",
  "pef",
  "rwl",
  "3fr",
  "iiq",
]);

const NON_IMAGE_EXTENSIONS = new Set([
  "mp4",
  "mov",
  "mkv",
  "avi",
  "m4v",
  "webm",
  "mts",
  "wav",
  "mp3",
  "flac",
  "aac",
  "ogg",
  "m4a",
  "opus",
  "wma",
]);

function clampNum(v: number, lo: number, hi: number): number {
  if (!Number.isFinite(v)) return lo;
  return Math.max(lo, Math.min(hi, v));
}

function clampSlider(v: unknown, fallback: number): number {
  return typeof v === "number" && Number.isFinite(v)
    ? Math.round(clampNum(v, 0, 100))
    : fallback;
}

function isPromiseLike(v: unknown): v is PromiseLike<unknown> {
  return (
    v != null &&
    (typeof v === "object" || typeof v === "function") &&
    typeof (v as { then?: unknown }).then === "function"
  );
}

function parseMaybeJsonObject(raw: unknown): Record<string, unknown> | null {
  if (raw == null) return null;
  if (typeof raw === "string") {
    try {
      const parsed = JSON.parse(raw);
      return parsed != null && typeof parsed === "object"
        ? (parsed as Record<string, unknown>)
        : null;
    } catch {
      return null;
    }
  }
  return typeof raw === "object" ? (raw as Record<string, unknown>) : null;
}

function extOfFile(nameOrPath: string): string {
  const dot = nameOrPath.lastIndexOf(".");
  return dot >= 0 && dot < nameOrPath.length - 1
    ? nameOrPath.slice(dot + 1).toLowerCase()
    : "";
}

function isRawFileName(nameOrPath: string): boolean {
  return RAW_EXTENSIONS.has(extOfFile(nameOrPath));
}

function isNonImageFileName(nameOrPath: string): boolean {
  return NON_IMAGE_EXTENSIONS.has(extOfFile(nameOrPath));
}

export function denoisePresetBaseUrlOf(
  preset: DenoiseModelSourcePreset,
  currentUrl = "",
): string {
  if (preset === "custom") return currentUrl;
  return DENOISE_MODEL_PRESET_URLS[preset];
}

export function detectDenoisePresetFromUrl(url: string): DenoiseModelSourcePreset {
  const trimmed = url.trim().replace(/\/+$/, "");
  for (const key of ["hf_mirror", "huggingface"] as const) {
    if (trimmed === DENOISE_MODEL_PRESET_URLS[key]) return key;
  }
  return "custom";
}

type SignalLike<T> = (() => T) & { set?: (value: T) => void };

/** 跨 worktree 安全读取 shellUi 可选降噪信号。 */
export function readShellDenoiseField<T>(key: string, fallback: T): T {
  const slot = (shellUi as unknown as Record<string, unknown>)[key];
  if (typeof slot === "function") {
    try {
      const v = (slot as SignalLike<T>)();
      return v !== undefined ? v : fallback;
    } catch {
      return fallback;
    }
  }
  return fallback;
}

/** 跨 worktree 安全写入 shellUi 可选降噪信号（仅在事件回调或异步完成时调用）。 */
export function writeShellDenoiseField<T>(key: string, value: T): void {
  const slot = (shellUi as unknown as Record<string, unknown>)[key];
  if (
    typeof slot === "function" &&
    typeof (slot as SignalLike<T>).set === "function"
  ) {
    try {
      (slot as SignalLike<T>).set!(value);
    } catch {
      // 忽略隔离测试桩异常
    }
  }
}

/** 递增 shellUi.denoisePreviewRevision，驱动 PreviewViewport 立即刷新降噪画布。 */
export function bumpDenoisePreviewRevision(): number {
  const cur = readShellDenoiseField<number>("denoisePreviewRevision", 0);
  const next = (typeof cur === "number" && Number.isFinite(cur) ? cur : 0) + 1;
  writeShellDenoiseField("denoisePreviewRevision", next);
  return next;
}

/** 同步主图对比模式与卷帘比例至 shellUi 可选信号并刷新预览修订号。 */
export function syncShellDenoiseCompare(
  mode: DenoiseCompareMode,
  splitRatio?: number,
  bumpRevision = true,
): void {
  writeShellDenoiseField("denoiseCompareMode", mode);
  if (typeof splitRatio === "number" && Number.isFinite(splitRatio)) {
    writeShellDenoiseField("denoiseSplitRatio", clampNum(splitRatio, 0.05, 0.95));
  }
  if (bumpRevision) {
    bumpDenoisePreviewRevision();
  }
}

function normalizeEngine(raw: unknown, fallback: DenoiseEngineKind): DenoiseEngineKind {
  if (raw === "optical" || raw === "scunet_psnr" || raw === "scunet_gan") return raw;
  return fallback;
}

function normalizePreset(raw: unknown, fallback: DenoisePresetKind): DenoisePresetKind {
  if (
    raw === "custom" ||
    raw === "balanced" ||
    raw === "forest_high_iso" ||
    raw === "bif_fast" ||
    raw === "waterfowl" ||
    raw === "extreme_night"
  ) {
    return raw;
  }
  return fallback;
}

function normalizeCompareMode(
  raw: unknown,
  fallback: DenoiseCompareMode,
): DenoiseCompareMode {
  if (raw === "split" || raw === "after" || raw === "before") return raw;
  return fallback;
}

function normalizeModelSource(
  raw: unknown,
  fallback: DenoiseModelSourcePreset,
): DenoiseModelSourcePreset {
  if (raw === "hf_mirror" || raw === "huggingface" || raw === "custom") return raw;
  return fallback;
}

export function normalizeDenoiseRecipe(
  raw: unknown,
  base: DenoiseRecipe = DEFAULT_DENOISE_RECIPE,
): DenoiseRecipe {
  const o = parseMaybeJsonObject(raw);
  if (o == null) return { ...base };
  return {
    engine: normalizeEngine(o.engine, base.engine),
    preset: normalizePreset(o.preset, base.preset),
    luminance: clampSlider(o.luminance, base.luminance),
    featherDetail: clampSlider(o.featherDetail, base.featherDetail),
    chroma: clampSlider(o.chroma, base.chroma),
    subjectMask: clampSlider(o.subjectMask, base.subjectMask),
    backgroundSmooth: clampSlider(o.backgroundSmooth, base.backgroundSmooth),
    microSharpen: clampSlider(o.microSharpen, base.microSharpen),
    compareMode: normalizeCompareMode(o.compareMode, base.compareMode),
    splitRatio:
      typeof o.splitRatio === "number" && Number.isFinite(o.splitRatio)
        ? clampNum(o.splitRatio, 0.05, 0.95)
        : base.splitRatio,
  };
}

function makeDefaultFallbackStatus(): DenoiseStudioStatus {
  return {
    ok: true,
    hasPhoto: false,
    path: "",
    fileName: "",
    isNonImage: false,
    width: 0,
    height: 0,
    iso: null,
    shutter: "",
    aperture: "",
    isRaw: false,
    subjectCount: 0,
    hasFocusPoint: false,
    hasActivePreview: false,
    hasClipboard: false,
    denoising: false,
    doneTiles: 0,
    totalTiles: 0,
    progressPct: 0,
    recipe: { ...DEFAULT_DENOISE_RECIPE },
    compareMode: "split",
    splitRatio: 0.5,
    psnrReady: false,
    ganReady: false,
    externalPluginReady: false,
    downloading: false,
    downloadVariant: "psnr",
    downloadProgressPct: 0,
    downloadedBytes: 0,
    totalBytes: 0,
    currentFile: "",
    downloadError: "",
    sourcePreset: "hf_mirror",
    baseUrl: DENOISE_MODEL_PRESET_URLS.hf_mirror,
    modelDir: "",
  };
}

function makeDefaultFallbackLoupe(): DenoiseLoupeResult {
  return {
    ok: true,
    target: "eye_focus",
    zoom: 1,
    centerX: 0.5,
    centerY: 0.38,
    beforeDataUri: FALLBACK_TINY_PNG,
    afterDataUri: FALLBACK_TINY_PNG,
    splitDataUri: FALLBACK_TINY_PNG,
  };
}

let fallbackStatus: DenoiseStudioStatus = makeDefaultFallbackStatus();
let fallbackClipboard: DenoiseRecipe | null = null;
let testBridgeOverride: DenoiseStudioBridge | null = null;

/** 读取原生或单测注入的 DenoiseStudioApi 桥；未编译进当前二进制时安全返回 null。 */
export function getDenoiseStudioApi(): DenoiseStudioBridge | null {
  if (testBridgeOverride != null) return testBridgeOverride;
  return (
    (PittaNative as unknown as { DenoiseStudioApi?: DenoiseStudioBridge })
      .DenoiseStudioApi ?? null
  );
}

/** 注入或清除单测专用 DenoiseStudioApi 替身（null 时恢复读取 PittaNative.DenoiseStudioApi）。 */
export function setDenoiseStudioBridgeForTest(
  bridge: DenoiseStudioBridge | null,
): void {
  testBridgeOverride = bridge;
  if (bridge == null) {
    fallbackStatus = makeDefaultFallbackStatus();
    fallbackClipboard = null;
  }
  denoiseLiveStatus.set(readDenoiseStatusSync());
  denoiseLiveLoupe.set(makeDefaultFallbackLoupe());
}

function parseSelectionObject(raw: unknown): Partial<DenoiseStudioStatus> {
  if (raw == null || typeof raw !== "object") return {};
  const o = raw as Record<string, unknown>;
  const name = typeof o.name === "string" ? o.name : "";
  const path = typeof o.path === "string" ? o.path : "";
  if (!name && !path) return {};
  const label = name || path.split(/[\\/]/).pop() || "";
  const nonImg = o.isVideo === true || isNonImageFileName(label);
  return {
    hasPhoto: true,
    fileName: label,
    path: path || label,
    isRaw: isRawFileName(label),
    isNonImage: nonImg,
  };
}

function readHostSelectionFallback(): Partial<DenoiseStudioStatus> {
  try {
    const selFn = (StateApi as unknown as { selectionInfo?: () => unknown })
      .selectionInfo;
    if (typeof selFn !== "function") return {};
    const raw = selFn();
    if (raw == null) return {};
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const patch = parseSelectionObject(resolved);
          if (patch.hasPhoto) {
            fallbackStatus = { ...fallbackStatus, ...patch };
            denoiseLiveStatus.set({ ...denoiseLiveStatus(), ...patch });
          }
        },
        () => {},
      );
      return {};
    }
    return parseSelectionObject(raw);
  } catch {
    return {};
  }
}

export function normalizeDenoiseStatus(
  raw: unknown,
  base: DenoiseStudioStatus = fallbackStatus,
): DenoiseStudioStatus {
  const o = parseMaybeJsonObject(raw);
  if (o == null) return { ...base };
  const recipe =
    o.recipe != null
      ? normalizeDenoiseRecipe(o.recipe, base.recipe)
      : normalizeDenoiseRecipe(o, base.recipe);
  const compareMode = normalizeCompareMode(
    o.compareMode ?? recipe.compareMode,
    base.compareMode,
  );
  const splitRatio =
    typeof o.splitRatio === "number" && Number.isFinite(o.splitRatio)
      ? clampNum(o.splitRatio, 0.05, 0.95)
      : recipe.splitRatio;
  const sourcePreset = normalizeModelSource(o.sourcePreset, base.sourcePreset);
  const defaultUrl =
    sourcePreset === "custom"
      ? base.baseUrl
      : DENOISE_MODEL_PRESET_URLS[sourcePreset];
  const baseUrl =
    typeof o.baseUrl === "string" && o.baseUrl.trim().length > 0
      ? o.baseUrl.trim()
      : defaultUrl;
  const fileName =
    typeof o.fileName === "string"
      ? o.fileName
      : typeof o.name === "string"
        ? o.name
        : base.fileName;
  const path = typeof o.path === "string" ? o.path : base.path;
  const hasPhoto =
    typeof o.hasPhoto === "boolean"
      ? o.hasPhoto
      : fileName.length > 0 || path.length > 0;

  return {
    ok: o.ok !== false,
    hasPhoto,
    path,
    fileName,
    isNonImage: typeof o.isNonImage === "boolean" ? o.isNonImage : base.isNonImage,
    width:
      typeof o.width === "number" && Number.isFinite(o.width)
        ? Math.max(0, Math.floor(o.width))
        : base.width,
    height:
      typeof o.height === "number" && Number.isFinite(o.height)
        ? Math.max(0, Math.floor(o.height))
        : base.height,
    iso:
      typeof o.iso === "number" && Number.isFinite(o.iso) && o.iso > 0
        ? Math.round(o.iso)
        : o.iso === null
          ? null
          : base.iso,
    shutter: typeof o.shutter === "string" ? o.shutter : base.shutter,
    aperture: typeof o.aperture === "string" ? o.aperture : base.aperture,
    isRaw:
      typeof o.isRaw === "boolean"
        ? o.isRaw
        : fileName.length > 0
          ? isRawFileName(fileName)
          : base.isRaw,
    subjectCount:
      typeof o.subjectCount === "number" && Number.isFinite(o.subjectCount)
        ? Math.max(0, Math.floor(o.subjectCount))
        : base.subjectCount,
    hasFocusPoint:
      typeof o.hasFocusPoint === "boolean" ? o.hasFocusPoint : base.hasFocusPoint,
    hasActivePreview:
      typeof o.hasActivePreview === "boolean"
        ? o.hasActivePreview
        : typeof o.hasDenoisedPreview === "boolean"
          ? o.hasDenoisedPreview
          : base.hasActivePreview,
    hasClipboard:
      typeof o.hasClipboard === "boolean"
        ? o.hasClipboard
        : fallbackClipboard != null || base.hasClipboard,
    denoising: typeof o.denoising === "boolean" ? o.denoising : base.denoising,
    doneTiles:
      typeof o.doneTiles === "number" && Number.isFinite(o.doneTiles)
        ? Math.max(0, Math.floor(o.doneTiles))
        : base.doneTiles,
    totalTiles:
      typeof o.totalTiles === "number" && Number.isFinite(o.totalTiles)
        ? Math.max(0, Math.floor(o.totalTiles))
        : base.totalTiles,
    progressPct:
      typeof o.progressPct === "number" && Number.isFinite(o.progressPct)
        ? clampNum(o.progressPct, 0, 100)
        : base.progressPct,
    recipe: { ...recipe, compareMode, splitRatio },
    compareMode,
    splitRatio,
    psnrReady: typeof o.psnrReady === "boolean" ? o.psnrReady : base.psnrReady,
    ganReady: typeof o.ganReady === "boolean" ? o.ganReady : base.ganReady,
    externalPluginReady:
      typeof o.externalPluginReady === "boolean"
        ? o.externalPluginReady
        : base.externalPluginReady,
    downloading: o.downloading === true,
    downloadVariant:
      o.downloadVariant === "gan" || o.downloadVariant === "psnr"
        ? o.downloadVariant
        : base.downloadVariant,
    downloadProgressPct:
      typeof o.downloadProgressPct === "number" &&
      Number.isFinite(o.downloadProgressPct)
        ? clampNum(o.downloadProgressPct, 0, 100)
        : 0,
    downloadedBytes:
      typeof o.downloadedBytes === "number" && Number.isFinite(o.downloadedBytes)
        ? Math.max(0, o.downloadedBytes)
        : 0,
    totalBytes:
      typeof o.totalBytes === "number" && Number.isFinite(o.totalBytes)
        ? Math.max(0, o.totalBytes)
        : 0,
    currentFile: typeof o.currentFile === "string" ? o.currentFile : "",
    downloadError:
      typeof o.downloadError === "string"
        ? o.downloadError
        : typeof o.error === "string" && o.ok === false
          ? o.error
          : "",
    sourcePreset,
    baseUrl,
    modelDir: typeof o.modelDir === "string" ? o.modelDir : base.modelDir,
  };
}

export function normalizeDenoiseLoupe(
  raw: unknown,
  base: DenoiseLoupeResult = makeDefaultFallbackLoupe(),
): DenoiseLoupeResult {
  const outer = parseMaybeJsonObject(raw);
  if (outer == null) return { ...base };
  const o =
    outer.loupe != null && typeof outer.loupe === "object"
      ? (outer.loupe as Record<string, unknown>)
      : outer;
  const target: DenoiseLoupeTarget =
    o.target === "eye_focus" ||
    o.target === "plumage" ||
    o.target === "background" ||
    o.target === "custom"
      ? o.target
      : base.target;
  const zoom: 1 | 2 = o.zoom === 2 ? 2 : o.zoom === 1 ? 1 : base.zoom;
  const splitDataUri =
    typeof o.splitDataUri === "string" && o.splitDataUri.length > 0
      ? o.splitDataUri
      : base.splitDataUri;
  const beforeDataUri =
    typeof o.beforeDataUri === "string" && o.beforeDataUri.length > 0
      ? o.beforeDataUri
      : splitDataUri;
  const afterDataUri =
    typeof o.afterDataUri === "string" && o.afterDataUri.length > 0
      ? o.afterDataUri
      : splitDataUri;
  return {
    ok: o.ok !== false,
    target,
    zoom,
    centerX:
      typeof o.centerX === "number" && Number.isFinite(o.centerX)
        ? clampNum(o.centerX, 0, 1)
        : base.centerX,
    centerY:
      typeof o.centerY === "number" && Number.isFinite(o.centerY)
        ? clampNum(o.centerY, 0, 1)
        : base.centerY,
    beforeDataUri,
    afterDataUri,
    splitDataUri,
  };
}

function mergeHostSelectionIfMissing(
  st: DenoiseStudioStatus,
  rawFromBridge?: unknown,
): DenoiseStudioStatus {
  if (st.hasPhoto) return st;
  const hostPatch = readHostSelectionFallback();
  if (!hostPatch.hasPhoto) return st;
  const rawObj = parseMaybeJsonObject(rawFromBridge);
  if (rawObj != null && rawObj.hasPhoto === false) {
    return {
      ...st,
      ...hostPatch,
      hasActivePreview: fallbackStatus.hasActivePreview,
      recipe: { ...fallbackStatus.recipe },
      compareMode: fallbackStatus.compareMode,
      splitRatio: fallbackStatus.splitRatio,
    };
  }
  return { ...st, ...hostPatch };
}

/** 同步读取当前降噪工作台状态（无原生桥或仅单测替身 selectionInfo 时自动融合当前选中照片信息，异步桥在 resolve 后刷新信号）。 */
export function readDenoiseStatusSync(): DenoiseStudioStatus {
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.status !== "function") {
    const hostPatch = readHostSelectionFallback();
    return { ...fallbackStatus, ...hostPatch };
  }
  try {
    const raw = api.status();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const next = mergeHostSelectionIfMissing(
            normalizeDenoiseStatus(resolved, fallbackStatus),
            resolved,
          );
          fallbackStatus = next;
          denoiseLiveStatus.set(next);
        },
        () => {},
      );
      return mergeHostSelectionIfMissing({ ...fallbackStatus });
    }
    const next = mergeHostSelectionIfMissing(
      normalizeDenoiseStatus(raw, fallbackStatus),
      raw,
    );
    fallbackStatus = next;
    return next;
  } catch {
    return { ...fallbackStatus, ...readHostSelectionFallback() };
  }
}

export const denoiseLiveStatus = signal<DenoiseStudioStatus>(
  readDenoiseStatusSync(),
);
export const denoiseLiveLoupe = signal<DenoiseLoupeResult>(
  makeDefaultFallbackLoupe(),
);

function applyStatusUpdate(
  raw: unknown,
  patchFallback?: Partial<DenoiseStudioStatus>,
): DenoiseStudioStatus {
  if (patchFallback != null) {
    fallbackStatus = {
      ...fallbackStatus,
      ...patchFallback,
      recipe:
        patchFallback.recipe != null
          ? { ...fallbackStatus.recipe, ...patchFallback.recipe }
          : fallbackStatus.recipe,
    };
  }
  const normalized =
    raw != null
      ? normalizeDenoiseStatus(raw, fallbackStatus)
      : { ...fallbackStatus, ...readHostSelectionFallback() };
  const next = mergeHostSelectionIfMissing(normalized, raw);
  fallbackStatus = next;
  denoiseLiveStatus.set(next);
  return next;
}

export function refreshDenoiseStatus(
  onUpdated?: (st: DenoiseStudioStatus) => void,
): DenoiseStudioStatus {
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.status !== "function") {
    const cur = applyStatusUpdate(null);
    onUpdated?.(cur);
    return cur;
  }
  try {
    const raw = api.status();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const next = applyStatusUpdate(resolved);
          onUpdated?.(next);
        },
        () => {},
      );
      return denoiseLiveStatus();
    }
    const next = applyStatusUpdate(raw);
    onUpdated?.(next);
    return next;
  } catch {
    return denoiseLiveStatus();
  }
}

export function renderDenoiseLoupe(request?: {
  target?: DenoiseLoupeTarget;
  centerX?: number;
  centerY?: number;
  zoom?: 1 | 2;
  recipe?: Partial<DenoiseRecipe>;
}): DenoiseLoupeResult {
  const curLoupe = denoiseLiveLoupe();
  const payload = {
    target: request?.target ?? curLoupe.target,
    ...(typeof request?.centerX === "number" ? { centerX: request.centerX } : {}),
    ...(typeof request?.centerY === "number" ? { centerY: request.centerY } : {}),
    zoom: request?.zoom ?? curLoupe.zoom,
    ...(request?.recipe != null ? { recipe: request.recipe } : {}),
  };
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.renderLoupe !== "function") {
    const fallbackNext = normalizeDenoiseLoupe(payload, curLoupe);
    denoiseLiveLoupe.set(fallbackNext);
    return fallbackNext;
  }
  try {
    const raw = api.renderLoupe(payload);
    if (isPromiseLike(raw)) {
      const optimistic = normalizeDenoiseLoupe(payload, curLoupe);
      denoiseLiveLoupe.set(optimistic);
      void raw.then(
        (resolved) => {
          denoiseLiveLoupe.set(normalizeDenoiseLoupe(resolved, denoiseLiveLoupe()));
        },
        () => {},
      );
      return optimistic;
    }
    const next = normalizeDenoiseLoupe(raw, curLoupe);
    denoiseLiveLoupe.set(next);
    return next;
  } catch {
    return curLoupe;
  }
}

export function updateDenoiseRecipe(
  patch: Partial<DenoiseRecipe>,
): DenoiseStudioStatus {
  const mergedRecipe = normalizeDenoiseRecipe(
    { ...denoiseLiveStatus().recipe, ...patch },
    denoiseLiveStatus().recipe,
  );
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.setRecipe !== "function") {
    const st = applyStatusUpdate(null, {
      recipe: mergedRecipe,
      compareMode: mergedRecipe.compareMode,
      splitRatio: mergedRecipe.splitRatio,
    });
    if (st.hasActivePreview) {
      syncShellDenoiseCompare(st.compareMode, st.splitRatio, true);
      syncStateBusNow({ domains: ["preview", "view"] });
    }
    return st;
  }
  try {
    const raw = api.setRecipe(mergedRecipe);
    if (isPromiseLike(raw)) {
      const optimistic = applyStatusUpdate(null, {
        recipe: mergedRecipe,
        compareMode: mergedRecipe.compareMode,
        splitRatio: mergedRecipe.splitRatio,
      });
      void raw.then(
        (resolved) => {
          const obj = parseMaybeJsonObject(resolved);
          const next = applyStatusUpdate(resolved);
          if (obj?.recomposited === true || next.hasActivePreview) {
            syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
            syncStateBusNow({ domains: ["preview", "view"] });
          }
        },
        () => {},
      );
      return optimistic;
    }
    const obj = parseMaybeJsonObject(raw);
    const next = applyStatusUpdate(raw, { recipe: mergedRecipe });
    if (obj?.recomposited === true || next.hasActivePreview) {
      syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
      syncStateBusNow({ domains: ["preview", "view"] });
    }
    return next;
  } catch {
    return applyStatusUpdate(null, { recipe: mergedRecipe });
  }
}

export function computeIsoMatchedRecipe(
  iso: number | null,
  base: DenoiseRecipe,
): DenoiseRecipe {
  const effIso = iso != null && iso > 0 ? iso : 3200;
  if (effIso <= 800) {
    return {
      ...base,
      preset: "balanced",
      luminance: 28,
      featherDetail: 84,
      chroma: 45,
      subjectMask: 70,
      backgroundSmooth: 22,
      microSharpen: 20,
    };
  }
  if (effIso <= 2500) {
    return {
      ...base,
      preset: "balanced",
      luminance: 42,
      featherDetail: 78,
      chroma: 58,
      subjectMask: 74,
      backgroundSmooth: 32,
      microSharpen: 24,
    };
  }
  if (effIso <= 6400) {
    return {
      ...base,
      preset: "forest_high_iso",
      luminance: 62,
      featherDetail: 74,
      chroma: 74,
      subjectMask: 80,
      backgroundSmooth: 48,
      microSharpen: 27,
    };
  }
  if (effIso <= 16000) {
    return {
      ...base,
      preset: "forest_high_iso",
      luminance: 74,
      featherDetail: 70,
      chroma: 84,
      subjectMask: 84,
      backgroundSmooth: 60,
      microSharpen: 28,
    };
  }
  return {
    ...base,
    preset: "extreme_night",
    ...DENOISE_PRESET_RECIPES.extreme_night,
  };
}

export function autoMatchDenoiseIso(): DenoiseStudioStatus {
  const cur = denoiseLiveStatus();
  const fallbackRecipe = computeIsoMatchedRecipe(cur.iso, cur.recipe);
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.autoMatchIso !== "function") {
    const next = applyStatusUpdate(null, { recipe: fallbackRecipe });
    renderDenoiseLoupe({ recipe: next.recipe });
    if (next.hasActivePreview) {
      syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
      syncStateBusNow({ domains: ["preview", "view"] });
    }
    return next;
  }
  try {
    const raw = api.autoMatchIso({});
    if (isPromiseLike(raw)) {
      const optimistic = applyStatusUpdate(null, { recipe: fallbackRecipe });
      void raw.then(
        (resolved) => {
          const obj = parseMaybeJsonObject(resolved);
          const next = applyStatusUpdate(obj?.status ?? resolved);
          if (obj?.loupe != null) {
            denoiseLiveLoupe.set(
              normalizeDenoiseLoupe(obj.loupe, denoiseLiveLoupe()),
            );
          } else {
            renderDenoiseLoupe({ recipe: next.recipe });
          }
          if (obj?.recomposited === true || next.hasActivePreview) {
            syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
            syncStateBusNow({ domains: ["preview", "view"] });
          }
        },
        () => {},
      );
      return optimistic;
    }
    const obj = parseMaybeJsonObject(raw);
    const next = applyStatusUpdate(obj?.status ?? raw, { recipe: fallbackRecipe });
    if (obj?.loupe != null) {
      denoiseLiveLoupe.set(normalizeDenoiseLoupe(obj.loupe, denoiseLiveLoupe()));
    } else {
      renderDenoiseLoupe({ recipe: next.recipe });
    }
    if (obj?.recomposited === true || next.hasActivePreview) {
      syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
      syncStateBusNow({ domains: ["preview", "view"] });
    }
    return next;
  } catch {
    return applyStatusUpdate(null, { recipe: fallbackRecipe });
  }
}

export function setDenoiseCompare(
  compareMode: DenoiseCompareMode,
  splitRatio?: number,
): DenoiseStudioStatus {
  const cur = denoiseLiveStatus();
  const nextRatio =
    typeof splitRatio === "number" && Number.isFinite(splitRatio)
      ? clampNum(splitRatio, 0.05, 0.95)
      : cur.splitRatio;
  const payload = { compareMode, splitRatio: nextRatio };
  const mergedRecipe: DenoiseRecipe = {
    ...cur.recipe,
    compareMode,
    splitRatio: nextRatio,
  };
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.setCompare !== "function") {
    const next = applyStatusUpdate(null, {
      compareMode,
      splitRatio: nextRatio,
      recipe: mergedRecipe,
    });
    syncShellDenoiseCompare(compareMode, nextRatio, true);
    return next;
  }
  try {
    const raw = api.setCompare(payload);
    if (isPromiseLike(raw)) {
      const optimistic = applyStatusUpdate(null, {
        compareMode,
        splitRatio: nextRatio,
        recipe: mergedRecipe,
      });
      syncShellDenoiseCompare(compareMode, nextRatio, true);
      void raw.then(
        (resolved) => {
          applyStatusUpdate(resolved);
          bumpDenoisePreviewRevision();
        },
        () => {},
      );
      return optimistic;
    }
    const next = applyStatusUpdate(raw, {
      compareMode,
      splitRatio: nextRatio,
      recipe: mergedRecipe,
    });
    syncShellDenoiseCompare(compareMode, nextRatio, true);
    if (next.hasActivePreview) {
      syncStateBusNow({ domains: ["preview", "view"] });
    }
    return next;
  } catch {
    const next = applyStatusUpdate(null, {
      compareMode,
      splitRatio: nextRatio,
      recipe: mergedRecipe,
    });
    syncShellDenoiseCompare(compareMode, nextRatio, true);
    return next;
  }
}

export function triggerApplyDenoisePreview(
  recipeOverride?: DenoiseRecipe,
): DenoiseStudioStatus {
  const cur = denoiseLiveStatus();
  const recipe = recipeOverride ?? cur.recipe;
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.applyPreview !== "function") {
    const next = applyStatusUpdate(null, {
      hasActivePreview: cur.hasPhoto && !cur.isNonImage,
      denoising: false,
      recipe,
      compareMode: recipe.compareMode,
      splitRatio: recipe.splitRatio,
    });
    syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
    syncStateBusNow({ domains: ["preview", "view"] });
    return next;
  }
  try {
    const raw = api.applyPreview({ recipe });
    if (isPromiseLike(raw)) {
      const optimistic = applyStatusUpdate(null, {
        denoising: true,
        recipe,
      });
      void raw.then(
        (resolved) => {
          const next = applyStatusUpdate(resolved, { denoising: false });
          syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
          syncStateBusNow({ domains: ["preview", "view", "tasks"] });
        },
        () => {
          applyStatusUpdate(null, { denoising: false });
        },
      );
      return optimistic;
    }
    const rawObj = parseMaybeJsonObject(raw);
    const mockedSelectionOnly =
      rawObj?.ok === false &&
      cur.hasPhoto &&
      !cur.isNonImage &&
      readHostSelectionFallback().hasPhoto === true;
    const next = mockedSelectionOnly
      ? applyStatusUpdate(null, {
          hasActivePreview: true,
          denoising: false,
          recipe,
          compareMode: recipe.compareMode,
          splitRatio: recipe.splitRatio,
        })
      : applyStatusUpdate(raw);
    syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
    syncStateBusNow({ domains: ["preview", "view", "tasks"] });
    return next;
  } catch {
    return applyStatusUpdate(null, { denoising: false });
  }
}

export function cancelDenoisePreviewTask(): DenoiseStudioStatus {
  const api = getDenoiseStudioApi();
  try {
    const cancelFn = api?.cancelPreview ?? api?.cancelDenoise;
    if (api != null && typeof cancelFn === "function") {
      const raw = cancelFn.call(api);
      if (!isPromiseLike(raw) && raw != null) {
        return applyStatusUpdate(raw, { denoising: false });
      }
    }
  } catch {
    // 继续尝试宿主 TaskApi
  }
  try {
    const cancelFn = (TaskApi as unknown as { cancelDenoise?: () => unknown })
      .cancelDenoise;
    if (typeof cancelFn === "function") {
      cancelFn();
    }
  } catch {
    // 忽略无桥环境
  }
  return applyStatusUpdate(null, {
    denoising: false,
    doneTiles: 0,
    totalTiles: 0,
    progressPct: 0,
  });
}

export function clearDenoisePreview(): DenoiseStudioStatus {
  const api = getDenoiseStudioApi();
  if (api != null && typeof api.clearPreview === "function") {
    try {
      const raw = api.clearPreview();
      if (isPromiseLike(raw)) {
        void raw.then(
          (resolved) => {
            applyStatusUpdate(resolved, { hasActivePreview: false });
            bumpDenoisePreviewRevision();
            syncStateBusNow({ domains: ["preview", "view"] });
          },
          () => {},
        );
      } else {
        const next = applyStatusUpdate(raw, { hasActivePreview: false });
        bumpDenoisePreviewRevision();
        syncStateBusNow({ domains: ["preview", "view"] });
        return next;
      }
    } catch {
      // 回退清理本地状态
    }
  }
  const next = applyStatusUpdate(null, { hasActivePreview: false, denoising: false });
  bumpDenoisePreviewRevision();
  syncStateBusNow({ domains: ["preview", "view"] });
  return next;
}

export const applyDenoiseStudioPreview = triggerApplyDenoisePreview;

const SAVE_COPY_SYNC_DOMAINS = [
  "library",
  "pipeline",
  "selection",
  "preview",
  "view",
];

function schedulePostSaveCopyRefresh(): void {
  syncStateBusNow({ domains: SAVE_COPY_SYNC_DOMAINS });
  setTimeout(() => {
    try {
      const drainFn = (TaskApi as unknown as { drainCommits?: () => unknown })
        .drainCommits;
      if (typeof drainFn === "function") {
        drainFn();
      }
    } catch {
      // 忽略无任务桥环境
    }
    syncStateBusNow({ domains: SAVE_COPY_SYNC_DOMAINS });
  }, 250);
}

export function saveDenoisedCopy(): {
  ok: boolean;
  path?: string;
  fileName?: string;
  error?: string;
} {
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.saveCopy !== "function") {
    const cur = denoiseLiveStatus();
    if (!cur.hasPhoto) {
      return { ok: false, error: "未选择照片" };
    }
    const stem = (cur.fileName || "photo").replace(/\.[^.]+$/, "");
    schedulePostSaveCopyRefresh();
    return { ok: true, fileName: `${stem}_denoised.jpg` };
  }
  try {
    const raw = api.saveCopy({});
    if (isPromiseLike(raw)) {
      void raw.then(
        () => schedulePostSaveCopyRefresh(),
        () => {},
      );
      return { ok: true };
    }
    const obj = parseMaybeJsonObject(raw);
    if (obj == null) {
      const ok = Boolean(raw);
      if (ok) schedulePostSaveCopyRefresh();
      return { ok };
    }
    if (obj.ok !== false) {
      schedulePostSaveCopyRefresh();
    }
    return {
      ok: obj.ok !== false,
      path: typeof obj.path === "string" ? obj.path : undefined,
      fileName: typeof obj.fileName === "string" ? obj.fileName : undefined,
      error: typeof obj.error === "string" ? obj.error : undefined,
    };
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export const saveDenoiseStudioCopy = saveDenoisedCopy;

export function copyDenoiseRecipe(): boolean {
  const cur = denoiseLiveStatus();
  fallbackClipboard = { ...cur.recipe };
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.copyRecipe !== "function") {
    applyStatusUpdate(null, { hasClipboard: true });
    return true;
  }
  try {
    const raw = api.copyRecipe();
    if (!isPromiseLike(raw)) {
      const obj = parseMaybeJsonObject(raw);
      applyStatusUpdate(obj?.status ?? null, { hasClipboard: true });
      return obj == null || obj.ok !== false;
    }
    applyStatusUpdate(null, { hasClipboard: true });
    return true;
  } catch {
    return false;
  }
}

export function pasteDenoiseRecipe(): boolean {
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.pasteRecipe !== "function") {
    if (fallbackClipboard == null) return false;
    const next = applyStatusUpdate(null, {
      recipe: { ...fallbackClipboard },
      compareMode: fallbackClipboard.compareMode,
      splitRatio: fallbackClipboard.splitRatio,
    });
    renderDenoiseLoupe({ recipe: next.recipe });
    if (next.hasActivePreview) bumpDenoisePreviewRevision();
    return true;
  }
  try {
    const raw = api.pasteRecipe();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => {
          const obj = parseMaybeJsonObject(resolved);
          const next = applyStatusUpdate(obj?.status ?? resolved);
          renderDenoiseLoupe({ recipe: next.recipe });
          bumpDenoisePreviewRevision();
        },
        () => {},
      );
      return true;
    }
    const obj = parseMaybeJsonObject(raw);
    if (obj != null && obj.ok === false) return false;
    const next = applyStatusUpdate(
      obj?.status ?? raw,
      fallbackClipboard != null ? { recipe: { ...fallbackClipboard } } : undefined,
    );
    renderDenoiseLoupe({ recipe: next.recipe });
    if (next.hasActivePreview) {
      syncShellDenoiseCompare(next.compareMode, next.splitRatio, true);
      syncStateBusNow({ domains: ["preview", "view"] });
    } else {
      bumpDenoisePreviewRevision();
    }
    return true;
  } catch {
    return false;
  }
}

export function configureDenoiseModel(
  patch: DenoiseModelConfigurePatch,
): DenoiseStudioStatus {
  const cur = denoiseLiveStatus();
  const nextPreset = patch.sourcePreset ?? cur.sourcePreset;
  const nextUrl =
    patch.baseUrl !== undefined
      ? patch.baseUrl
      : patch.sourcePreset !== undefined && patch.sourcePreset !== "custom"
        ? DENOISE_MODEL_PRESET_URLS[patch.sourcePreset]
        : cur.baseUrl;
  const mergedPatch: Partial<DenoiseStudioStatus> = {
    sourcePreset: nextPreset,
    baseUrl: nextUrl,
    ...(patch.variant != null ? { downloadVariant: patch.variant } : {}),
  };
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.configureModel !== "function") {
    return applyStatusUpdate(null, mergedPatch);
  }
  try {
    const raw = api.configureModel(patch);
    if (isPromiseLike(raw)) {
      const optimistic = applyStatusUpdate(null, mergedPatch);
      void raw.then(
        (resolved) => applyStatusUpdate(resolved),
        () => {},
      );
      return optimistic;
    }
    return applyStatusUpdate(raw, mergedPatch);
  } catch (err) {
    return applyStatusUpdate(null, {
      ...mergedPatch,
      ok: false,
      downloadError: err instanceof Error ? err.message : String(err),
    });
  }
}

export function startDenoiseModelDownload(
  request?: DenoiseModelConfigurePatch,
): DenoiseStudioStatus {
  const cur = denoiseLiveStatus();
  const variant: DenoiseModelVariant = request?.variant ?? "psnr";
  const payload = {
    variant,
    sourcePreset: request?.sourcePreset ?? cur.sourcePreset,
    baseUrl: request?.baseUrl ?? cur.baseUrl,
  };
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.startModelDownload !== "function") {
    return applyStatusUpdate(null, {
      downloadVariant: variant,
      sourcePreset: payload.sourcePreset,
      baseUrl: payload.baseUrl,
      downloading: false,
      downloadError: "当前环境未加载 DenoiseStudioApi 原生下载模块",
    });
  }
  try {
    const raw = api.startModelDownload(payload);
    if (isPromiseLike(raw)) {
      const optimistic = applyStatusUpdate(null, {
        downloading: true,
        downloadVariant: variant,
        downloadError: "",
      });
      void raw.then(
        (resolved) => applyStatusUpdate(resolved),
        (err) =>
          applyStatusUpdate(null, {
            downloading: false,
            downloadError: err instanceof Error ? err.message : "下载失败",
          }),
      );
      return optimistic;
    }
    return applyStatusUpdate(raw);
  } catch (err) {
    return applyStatusUpdate(null, {
      downloading: false,
      downloadError: err instanceof Error ? err.message : "下载失败",
    });
  }
}

export function cancelDenoiseModelDownload(): DenoiseStudioStatus {
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.cancelModelDownload !== "function") {
    return applyStatusUpdate(null, {
      downloading: false,
      downloadProgressPct: 0,
      currentFile: "",
    });
  }
  try {
    const raw = api.cancelModelDownload();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) => applyStatusUpdate(resolved, { downloading: false }),
        () => applyStatusUpdate(null, { downloading: false }),
      );
      return applyStatusUpdate(null, { downloading: false });
    }
    return applyStatusUpdate(raw, { downloading: false });
  } catch {
    return applyStatusUpdate(null, { downloading: false });
  }
}

export function removeDenoiseModels(): DenoiseStudioStatus {
  const api = getDenoiseStudioApi();
  if (api == null || typeof api.removeModels !== "function") {
    return applyStatusUpdate(null, {
      psnrReady: false,
      ganReady: false,
      downloading: false,
      downloadProgressPct: 0,
    });
  }
  try {
    const raw = api.removeModels();
    if (isPromiseLike(raw)) {
      void raw.then(
        (resolved) =>
          applyStatusUpdate(resolved, { psnrReady: false, ganReady: false }),
        () => {},
      );
      return applyStatusUpdate(null, { psnrReady: false, ganReady: false });
    }
    return applyStatusUpdate(raw, { psnrReady: false, ganReady: false });
  } catch (err) {
    return applyStatusUpdate(null, {
      downloadError: err instanceof Error ? err.message : "清理缓存失败",
    });
  }
}

export function openDenoiseModelManagerDialog(hostApi?: PittaHostApi): void {
  const host = hostApi ?? getBuiltinHostApi();
  if (host != null) {
    host.openDialog(DENOISE_MODEL_DIALOG_SLOT, PLUGIN_ID);
    return;
  }
  dispatchState({
    kind: "OpenDialog",
    dialog: {
      kind: "pluginModal",
      pluginId: PLUGIN_ID,
      slotId: DENOISE_MODEL_DIALOG_SLOT,
    },
  });
}

export function formatDenoiseModelButtonLabel(st: DenoiseStudioStatus): string {
  if (st.downloading) {
    const pct = Math.round(clampNum(st.downloadProgressPct, 0, 100));
    return `下载中 ${pct}%`;
  }
  if (st.psnrReady || st.ganReady || st.externalPluginReady) {
    return "AI 就绪";
  }
  return "下载 AI 模型";
}

export function formatDenoiseExifPill(st: DenoiseStudioStatus): string {
  const fmt = st.isRaw ? "RAW" : "JPG";
  const isoStr = st.iso != null && st.iso > 0 ? `ISO ${st.iso}` : "ISO 自动";
  return `${isoStr} · ${fmt}`;
}

function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${Math.round(bytes)} B`;
}

function readLayoutSize(
  e:
    | {
        bounds?: {
          width?: number;
          height?: number;
          size?: { width?: number; height?: number };
        };
      }
    | null
    | undefined,
): { width: number; height: number } {
  const w = e?.bounds?.size?.width ?? e?.bounds?.width ?? 0;
  const h = e?.bounds?.size?.height ?? e?.bounds?.height ?? 0;
  return {
    width: typeof w === "number" && Number.isFinite(w) && w > 0 ? w : 0,
    height: typeof h === "number" && Number.isFinite(h) && h > 0 ? h : 0,
  };
}

/** 挂载期无同步信号副作用的下载/降噪进度轮询器。 */
function attachDenoisePoller(
  onStatusSync?: (st: DenoiseStudioStatus) => void,
): void {
  let alive = true;
  queueMicrotask(() => {
    if (!alive) return;
    const latest = refreshDenoiseStatus();
    onStatusSync?.(latest);
  });
  const timer = setInterval(() => {
    if (!alive) return;
    const cur = denoiseLiveStatus();
    if (cur.downloading || cur.denoising) {
      const latest = refreshDenoiseStatus();
      onStatusSync?.(latest);
    }
  }, 200);
  cleanup(() => {
    alive = false;
    clearInterval(timer);
  });
}

/** 暗房紧凑胶囊按钮（零外部最小宽度溢出，适配 240–300px 右栏）。 */
function DarkroomPill(props: {
  testID: string;
  label: string;
  active?: boolean;
  disabled?: boolean;
  flex?: number;
  height?: number;
  paddingHorizontal?: number;
  variant?: "pill" | "primary" | "secondary" | "ghost" | "danger";
  dotTone?: "ready" | "none";
  onPress: () => void;
}) {
  const isDisabled = () => props.disabled === true;
  const isActive = () => props.active === true;
  const variant = () => props.variant ?? "pill";

  const bg = () => {
    if (isDisabled()) {
      return variant() === "ghost" ? "transparent" : token("muted");
    }
    const v = variant();
    if (v === "primary") return token("primary");
    if (v === "danger") return token("pitta-danger");
    if (v === "ghost") return "transparent";
    if (isActive()) return token("selection");
    return token("pitta-button");
  };

  const fg = () => {
    if (isDisabled()) return token("muted-foreground");
    const v = variant();
    if (v === "primary") return token("primary-foreground");
    if (v === "danger") return token("pitta-danger-foreground");
    if (isActive()) return token("primary");
    return token("foreground");
  };

  const borderCol = () => {
    const v = variant();
    if (v === "ghost" || v === "primary" || v === "danger") return "transparent";
    return isActive() ? token("primary") : token("border");
  };

  const hoverBg = () => {
    const v = variant();
    if (v === "primary") return token("pitta-primary-hover");
    if (v === "danger") return token("pitta-danger");
    if (isActive()) return token("selection");
    return token("accent");
  };

  return (
    <View
      testID={props.testID}
      accessible
      role="button"
      focusable={!isDisabled()}
      accessibilityLabel={props.label}
      accessibilityState={{ selected: isActive(), disabled: isDisabled() }}
      onPress={() => {
        if (!isDisabled()) props.onPress();
      }}
      style={{
        ...(props.flex != null ? { flex: props.flex, minWidth: 0 } : { flexShrink: 0 }),
        height: props.height ?? 24,
        paddingHorizontal: props.paddingHorizontal ?? 7,
        borderRadius: RADIUS.inner,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        gap: 4,
        opacity: isDisabled() ? 0.55 : 1,
        backgroundColor: bg(),
        borderWidth:
          variant() === "ghost" || variant() === "primary" || variant() === "danger"
            ? 0
            : HAIRLINE,
        borderStyle: "solid",
        borderColor: borderCol(),
        cursor: isDisabled() ? "default" : "pointer",
      }}
      hoverStyle={isDisabled() ? undefined : { backgroundColor: hoverBg() }}
      focusStyle={shellFocus()}
    >
      <If when={props.dotTone === "ready"}>
        {() => (
          <View
            accessible={false}
            style={{
              width: 5,
              height: 5,
              borderRadius: 999,
              backgroundColor: token("pitta-success"),
              flexShrink: 0,
            }}
          />
        )}
      </If>
      <Text
        style={{
          fontSize: TEXT.caption,
          fontWeight:
            variant() === "primary" || variant() === "danger" || isActive()
              ? "600"
              : "500",
          color: fg(),
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

/** 暗房精修滑杆行：支持横向轨道点击/拖拽、`-`/`+` 微调步进、双击标签归位与 `0..100` 等宽数值。 */
function DenoiseSliderRow(props: {
  testID: string;
  label: string;
  value: number;
  defaultValue: number;
  disabled?: boolean;
  onChange: (next: number) => void;
}) {
  let trackWidth = 160;
  let dragging = false;
  let lastLabelPressAt = 0;

  const isDisabled = () => props.disabled === true;
  const clamped = () => Math.round(clampNum(props.value, 0, 100));
  const isModified = () => clamped() !== props.defaultValue;

  const applyFromLocalX = (localX: number | undefined) => {
    if (isDisabled()) return;
    if (typeof localX === "number" && Number.isFinite(localX) && trackWidth > 0) {
      const next = Math.round(clampNum(localX / trackWidth, 0, 1) * 100);
      props.onChange(next);
      return;
    }
    const stepped = clamped() >= 95 ? 50 : Math.min(100, clamped() + 10);
    props.onChange(stepped);
  };

  const handleLabelPress = () => {
    if (isDisabled()) return;
    const now = Date.now();
    if (now - lastLabelPressAt <= 350 && isModified()) {
      props.onChange(props.defaultValue);
    }
    lastLabelPressAt = now;
  };

  const stepBy = (delta: number) => {
    if (isDisabled()) return;
    props.onChange(Math.round(clampNum(clamped() + delta, 0, 100)));
  };

  return (
    <View
      testID={props.testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 4,
        height: 18,
        minWidth: 0,
      }}
    >
      <View
        accessible
        role="button"
        accessibilityLabel={props.label}
        onPress={handleLabelPress}
        style={{ flexShrink: 0 }}
      >
        <Text
          style={{
            fontSize: 11,
            fontWeight: "500",
            color: token("foreground"),
            numberOfLines: 1,
          }}
        >
          {props.label}
        </Text>
      </View>

      <View
        testID={props.testID + "-minus"}
        accessible
        role="button"
        focusable={!isDisabled()}
        accessibilityLabel={"减小" + props.label}
        accessibilityState={{ disabled: isDisabled() }}
        onPress={() => stepBy(-5)}
        style={{
          width: 15,
          height: 15,
          borderRadius: RADIUS.inner,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: token("pitta-button"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          opacity: isDisabled() ? 0.45 : 1,
          flexShrink: 0,
        }}
        hoverStyle={isDisabled() ? undefined : { backgroundColor: token("accent") }}
        focusStyle={shellFocus()}
      >
        <Text
          style={{
            fontSize: TEXT.caption,
            fontWeight: "600",
            color: token("foreground"),
            numberOfLines: 1,
          }}
        >
          {"-"}
        </Text>
      </View>

      <View
        testID={props.testID + "-track"}
        accessible
        role="button"
        focusable={!isDisabled()}
        accessibilityLabel={props.label + "滑杆"}
        onLayout={(e) => {
          const sz = readLayoutSize(e);
          if (sz.width > 0) trackWidth = sz.width;
        }}
        onPress={(e: Partial<PressEvent>) => {
          applyFromLocalX(e?.position?.x);
        }}
        onPressDown={(e: Partial<PressEvent>) => {
          if (isDisabled()) return;
          dragging = true;
          if (typeof e?.position?.x === "number") {
            applyFromLocalX(e.position.x);
          }
        }}
        onMouseMove={(e: Partial<MouseEvent>) => {
          if (!dragging || isDisabled() || e?.pressedButton == null) {
            dragging = false;
            return;
          }
          if (typeof e?.position?.x === "number") {
            applyFromLocalX(e.position.x);
          }
        }}
        onMouseUp={() => {
          dragging = false;
        }}
        onMouseLeave={() => {
          dragging = false;
        }}
        style={{
          flex: 1,
          minWidth: 36,
          height: 16,
          justifyContent: "center",
          cursor: isDisabled() ? "default" : "pointer",
          opacity: isDisabled() ? 0.45 : 1,
        }}
        focusStyle={shellFocus()}
      >
        <View
          accessible={false}
          style={{
            width: "100%",
            height: 5,
            borderRadius: 2.5,
            backgroundColor: token("slider-track"),
            overflow: "hidden",
            pointerEvents: "none",
          }}
        >
          <View
            accessible={false}
            style={{
              width: `${clamped()}%`,
              height: 5,
              borderRadius: 2.5,
              backgroundColor: token("primary"),
            }}
          />
        </View>
      </View>

      <View
        testID={props.testID + "-plus"}
        accessible
        role="button"
        focusable={!isDisabled()}
        accessibilityLabel={"增大" + props.label}
        accessibilityState={{ disabled: isDisabled() }}
        onPress={() => stepBy(5)}
        style={{
          width: 15,
          height: 15,
          borderRadius: RADIUS.inner,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: token("pitta-button"),
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          opacity: isDisabled() ? 0.45 : 1,
          flexShrink: 0,
        }}
        hoverStyle={isDisabled() ? undefined : { backgroundColor: token("accent") }}
        focusStyle={shellFocus()}
      >
        <Text
          style={{
            fontSize: TEXT.caption,
            fontWeight: "600",
            color: token("foreground"),
            numberOfLines: 1,
          }}
        >
          {"+"}
        </Text>
      </View>

      <Text
        testID={props.testID + "-value"}
        style={{
          width: 24,
          textAlign: "right",
          fontSize: TEXT.caption,
          fontWeight: isModified() ? "600" : "400",
          color: isModified() ? token("primary") : token("muted-foreground"),
          fontVariant: ["tabular-nums"],
          numberOfLines: 1,
          flexShrink: 0,
        }}
      >
        {String(clamped())}
      </Text>
    </View>
  );
}

/** 右栏可滚动暗房降噪主面板（testID="denoise-studio-panel"）。 */
export function DenoiseStudioPanelView(props: { hostApi: PittaHostApi }) {
  const boot = readDenoiseStatusSync();
  const draftRecipe = signal<DenoiseRecipe>({ ...boot.recipe });
  const draftDirty = signal<boolean>(false);
  const loupeTarget = signal<DenoiseLoupeTarget>("eye_focus");
  const loupeZoom = signal<1 | 2>(1);
  const customCenter = signal<{ x: number; y: number }>({ x: 0.5, y: 0.38 });
  const holdingBefore = signal<boolean>(false);
  const loupeCycleMode = signal<"split" | "after" | "before">("split");

  let alive = true;
  let loupeViewportWidth = 236;
  let loupeViewportHeight = 148;
  let splitTrackWidth = 216;
  let splitDragging = false;
  let lastPhotoKey = `${boot.path}|${boot.fileName}`;
  let recipeDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  let loupeSelectionTimer: ReturnType<typeof setTimeout> | null = null;

  const clearLoupeSelectionTimer = () => {
    if (loupeSelectionTimer != null) {
      clearTimeout(loupeSelectionTimer);
      loupeSelectionTimer = null;
    }
  };

  const scheduleSelectionLoupeRefresh = (nextRecipe: DenoiseRecipe) => {
    clearLoupeSelectionTimer();
    loupeSelectionTimer = setTimeout(() => {
      loupeSelectionTimer = null;
      if (!alive) return;
      const center = customCenter();
      renderDenoiseLoupe({
        target: loupeTarget(),
        ...(loupeTarget() === "custom"
          ? { centerX: center.x, centerY: center.y }
          : {}),
        zoom: loupeZoom(),
        recipe: draftDirty() ? draftRecipe() : nextRecipe,
      });
    }, 16);
  };

  const flushDebouncedRecipe = () => {
    clearLoupeSelectionTimer();
    if (recipeDebounceTimer != null) {
      clearTimeout(recipeDebounceTimer);
      recipeDebounceTimer = null;
    }
    if (!draftDirty()) return;
    const nextRecipe = draftRecipe();
    draftDirty.set(false);
    updateDenoiseRecipe(nextRecipe);
    const center = customCenter();
    renderDenoiseLoupe({
      target: loupeTarget(),
      ...(loupeTarget() === "custom"
        ? { centerX: center.x, centerY: center.y }
        : {}),
      zoom: loupeZoom(),
      recipe: nextRecipe,
    });
  };

  const scheduleRecipeSync = (nextRecipe: DenoiseRecipe) => {
    clearLoupeSelectionTimer();
    draftRecipe.set(nextRecipe);
    draftDirty.set(true);
    if (recipeDebounceTimer != null) {
      clearTimeout(recipeDebounceTimer);
    }
    recipeDebounceTimer = setTimeout(() => {
      recipeDebounceTimer = null;
      if (!alive) return;
      draftDirty.set(false);
      updateDenoiseRecipe(nextRecipe);
      const center = customCenter();
      renderDenoiseLoupe({
        target: loupeTarget(),
        ...(loupeTarget() === "custom"
          ? { centerX: center.x, centerY: center.y }
          : {}),
        zoom: loupeZoom(),
        recipe: nextRecipe,
      });
    }, 30);
  };

  attachDenoisePoller((latest) => {
    if (!alive) return;
    const nextKey = `${latest.path}|${latest.fileName}`;
    if (nextKey !== lastPhotoKey) {
      lastPhotoKey = nextKey;
      draftDirty.set(false);
      draftRecipe.set({ ...latest.recipe });
      scheduleSelectionLoupeRefresh(latest.recipe);
    } else if (!draftDirty()) {
      draftRecipe.set({ ...latest.recipe });
    }
  });

  queueMicrotask(() => {
    if (!alive) return;
    const latest = refreshDenoiseStatus();
    lastPhotoKey = `${latest.path}|${latest.fileName}`;
    if (!draftDirty()) {
      draftRecipe.set({ ...latest.recipe });
    }
    renderDenoiseLoupe({
      target: loupeTarget(),
      zoom: loupeZoom(),
      recipe: draftRecipe(),
    });
  });

  const stopBus = subscribeStateBus(
    () => {
      if (!alive) return;
      const prevKey = lastPhotoKey;
      const latest = refreshDenoiseStatus();
      const nextKey = `${latest.path}|${latest.fileName}`;
      if (nextKey !== prevKey) {
        if (recipeDebounceTimer != null) {
          clearTimeout(recipeDebounceTimer);
          recipeDebounceTimer = null;
        }
        lastPhotoKey = nextKey;
        draftDirty.set(false);
        draftRecipe.set({ ...latest.recipe });
        scheduleSelectionLoupeRefresh(latest.recipe);
      } else if (!draftDirty()) {
        draftRecipe.set({ ...latest.recipe });
      }
    },
    { domains: ["selection", "preview", "library", "tasks"] },
  );

  cleanup(() => {
    alive = false;
    stopBus?.();
    if (recipeDebounceTimer != null) {
      clearTimeout(recipeDebounceTimer);
      recipeDebounceTimer = null;
    }
    clearLoupeSelectionTimer();
  });

  const st = () => denoiseLiveStatus();
  const loupe = () => denoiseLiveLoupe();
  const recipe = () => (draftDirty() ? draftRecipe() : st().recipe);
  const controlsDisabled = () => st().isNonImage;

  const activeLoupeUri = computed(() => {
    const l = loupe();
    if (holdingBefore() || loupeCycleMode() === "before") {
      return l.beforeDataUri || l.splitDataUri;
    }
    if (loupeCycleMode() === "after") {
      return l.afterDataUri || l.splitDataUri;
    }
    return l.splitDataUri || l.afterDataUri || l.beforeDataUri;
  });

  const showLoupeSplitLine = computed(
    () => !holdingBefore() && loupeCycleMode() === "split",
  );

  const needsInlineModelDownload = computed(() => {
    const cur = st();
    const eng = recipe().engine;
    if (eng === "scunet_psnr") {
      return !cur.psnrReady && !cur.externalPluginReady;
    }
    if (eng === "scunet_gan") {
      return !cur.ganReady;
    }
    return false;
  });

  const selectLoupeTarget = (target: "eye_focus" | "plumage" | "background") => {
    clearLoupeSelectionTimer();
    loupeTarget.set(target);
    loupeCycleMode.set("split");
    renderDenoiseLoupe({
      target,
      zoom: loupeZoom(),
      recipe: recipe(),
    });
  };

  const toggleLoupeZoom = () => {
    clearLoupeSelectionTimer();
    const nextZoom: 1 | 2 = loupeZoom() === 1 ? 2 : 1;
    loupeZoom.set(nextZoom);
    const center = customCenter();
    renderDenoiseLoupe({
      target: loupeTarget(),
      ...(loupeTarget() === "custom"
        ? { centerX: center.x, centerY: center.y }
        : {}),
      zoom: nextZoom,
      recipe: recipe(),
    });
  };

  const handleLoupeViewportPress = (e: Partial<PressEvent>) => {
    const px = e?.position?.x;
    const py = e?.position?.y;
    if (
      typeof px === "number" &&
      typeof py === "number" &&
      Number.isFinite(px) &&
      Number.isFinite(py) &&
      loupeViewportWidth > 0 &&
      loupeViewportHeight > 0
    ) {
      clearLoupeSelectionTimer();
      const nx = clampNum(px / loupeViewportWidth, 0.05, 0.95);
      const ny = clampNum(py / loupeViewportHeight, 0.05, 0.95);
      customCenter.set({ x: nx, y: ny });
      loupeTarget.set("custom");
      loupeCycleMode.set("split");
      renderDenoiseLoupe({
        target: "custom",
        centerX: nx,
        centerY: ny,
        zoom: loupeZoom(),
        recipe: recipe(),
      });
      return;
    }
    const curMode = loupeCycleMode();
    const nextMode =
      curMode === "split" ? "after" : curMode === "after" ? "before" : "split";
    loupeCycleMode.set(nextMode);
  };

  const applySplitRatioFromX = (localX: number | undefined) => {
    let nextRatio: number;
    if (
      typeof localX === "number" &&
      Number.isFinite(localX) &&
      splitTrackWidth > 0
    ) {
      nextRatio = Math.round(clampNum(localX / splitTrackWidth, 0.05, 0.95) * 100) / 100;
    } else {
      const cur = st().splitRatio;
      nextRatio = cur < 0.4 ? 0.5 : cur < 0.65 ? 0.75 : 0.25;
    }
    const nextRecipe = { ...recipe(), compareMode: "split" as const, splitRatio: nextRatio };
    draftRecipe.set(nextRecipe);
    setDenoiseCompare("split", nextRatio);
  };

  const selectCompareMode = (mode: DenoiseCompareMode) => {
    const curRatio = st().splitRatio;
    draftRecipe.set({ ...recipe(), compareMode: mode, splitRatio: curRatio });
    setDenoiseCompare(mode, curRatio);
  };

  const selectEngine = (engine: DenoiseEngineKind) => {
    clearLoupeSelectionTimer();
    const nextRecipe: DenoiseRecipe = { ...recipe(), engine };
    draftRecipe.set(nextRecipe);
    draftDirty.set(false);
    updateDenoiseRecipe(nextRecipe);
    renderDenoiseLoupe({
      target: loupeTarget(),
      zoom: loupeZoom(),
      recipe: nextRecipe,
    });
  };

  const selectScenePreset = (
    presetId: "auto" | "forest_high_iso" | "bif_fast" | "waterfowl" | "extreme_night",
  ) => {
    clearLoupeSelectionTimer();
    if (recipeDebounceTimer != null) {
      clearTimeout(recipeDebounceTimer);
      recipeDebounceTimer = null;
    }
    draftDirty.set(false);
    if (presetId === "auto") {
      const updated = autoMatchDenoiseIso();
      draftRecipe.set({ ...updated.recipe });
      if (
        updated.recipe.engine === "optical" &&
        updated.hasPhoto &&
        !updated.isNonImage
      ) {
        applyDenoiseStudioPreview(updated.recipe);
      }
      return;
    }
    const presetValues = DENOISE_PRESET_RECIPES[presetId];
    const nextRecipe: DenoiseRecipe = {
      ...recipe(),
      preset: presetId,
      ...presetValues,
    };
    draftRecipe.set(nextRecipe);
    const updated = updateDenoiseRecipe(nextRecipe);
    renderDenoiseLoupe({
      target: loupeTarget(),
      zoom: loupeZoom(),
      recipe: nextRecipe,
    });
    if (
      nextRecipe.engine === "optical" &&
      updated.hasPhoto &&
      !updated.isNonImage
    ) {
      applyDenoiseStudioPreview(nextRecipe);
    }
  };

  const handleSliderChange = (field: DenoiseSliderField, value: number) => {
    const nextRecipe: DenoiseRecipe = {
      ...recipe(),
      preset: "custom",
      [field]: clampSlider(value, recipe()[field]),
    };
    scheduleRecipeSync(nextRecipe);
  };

  const handleApplyMain = () => {
    flushDebouncedRecipe();
    triggerApplyDenoisePreview(draftRecipe());
  };

  const handleSaveCopy = () => {
    flushDebouncedRecipe();
    const res = saveDenoisedCopy();
    if (res.ok) {
      props.hostApi.notify(
        res.fileName ? `已导出纯净副本 ${res.fileName}` : "已导出纯净副本",
      );
    } else {
      props.hostApi.notify(res.error || "导出副本失败", true);
    }
  };

  const handleClearPreview = () => {
    clearDenoisePreview();
  };

  const handleCopyRecipe = () => {
    flushDebouncedRecipe();
    const ok = copyDenoiseRecipe();
    props.hostApi.notify(ok ? "已复制降噪参数" : "复制参数失败", !ok);
  };

  const handlePasteRecipe = () => {
    const ok = pasteDenoiseRecipe();
    if (ok) {
      draftDirty.set(false);
      draftRecipe.set({ ...denoiseLiveStatus().recipe });
      props.hostApi.notify("已粘贴降噪参数到选中照片");
    } else {
      props.hostApi.notify("剪贴板暂无降噪参数", true);
    }
  };

  const handleResetRecipe = () => {
    clearLoupeSelectionTimer();
    if (recipeDebounceTimer != null) {
      clearTimeout(recipeDebounceTimer);
      recipeDebounceTimer = null;
    }
    draftDirty.set(false);
    const nextRecipe: DenoiseRecipe = {
      ...DEFAULT_DENOISE_RECIPE,
      engine: recipe().engine,
      compareMode: st().compareMode,
      splitRatio: st().splitRatio,
    };
    draftRecipe.set(nextRecipe);
    updateDenoiseRecipe(nextRecipe);
    renderDenoiseLoupe({
      target: loupeTarget(),
      zoom: loupeZoom(),
      recipe: nextRecipe,
    });
  };

  const splitPct = computed(() => Math.round(clampNum(st().splitRatio, 0.05, 0.95) * 100));
  const tileProgressPct = computed(() => {
    const cur = st();
    if (cur.totalTiles > 0) {
      return Math.round(clampNum((cur.doneTiles / cur.totalTiles) * 100, 0, 100));
    }
    return Math.round(clampNum(cur.progressPct, 0, 100));
  });

  return (
    <View
      testID="denoise-studio-panel"
      style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column" }}
    >
      <Scroll
        testID="denoise-studio-scroll"
        style={{ flex: 1, minHeight: 0, minWidth: 0 }}
        contentStyle={{
          flexDirection: "column",
          paddingHorizontal: 6,
          paddingVertical: 5,
          gap: 4,
          minWidth: 0,
        }}
      >
        {/* 1. Header & EXIF Telemetry Strip */}
        <View
          testID="denoise-header-card"
          style={[cardSurface({ padding: 6, gap: 3 }), { minWidth: 0 }]}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 6,
              minWidth: 0,
            }}
          >
            <Text
              testID="denoise-photo-name"
              style={[
                textStyle(
                  "caption",
                  st().hasPhoto ? "foreground" : "muted-foreground",
                  "600",
                ),
                {
                  flex: 1,
                  minWidth: 0,
                  numberOfLines: 1,
                  textOverflow: "ellipsis",
                },
              ]}
            >
              {st().fileName !== "" ? st().fileName : "未选择照片"}
            </Text>
            <DarkroomPill
              testID="denoise-open-models"
              label={formatDenoiseModelButtonLabel(st())}
              height={22}
              paddingHorizontal={7}
              dotTone={
                st().psnrReady || st().ganReady || st().externalPluginReady
                  ? "ready"
                  : "none"
              }
              active={st().downloading}
              onPress={() => openDenoiseModelManagerDialog(props.hostApi)}
            />
          </View>

          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 4,
              minWidth: 0,
            }}
          >
            <Badge
              testID="denoise-exif-pill"
              tone="neutral"
              label={formatDenoiseExifPill(st())}
            />
            <If when={st().subjectCount > 0}>
              {() => (
                <Badge
                  testID="denoise-subject-badge"
                  tone="primary"
                  label={`鸟体 ×${st().subjectCount}`}
                />
              )}
            </If>
            <If when={st().hasActivePreview}>
              {() => (
                <Badge
                  testID="denoise-preview-active-badge"
                  tone="success"
                  label="主图生效"
                />
              )}
            </If>
          </View>
        </View>

        {/* 2. DxO Signature 1:1 / 2:1 Bird-Eye & Feather Split Loupe */}
        <View
          testID="denoise-loupe-card"
          style={[cardSurface({ padding: 6, gap: 4 }), { minWidth: 0 }]}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 4,
              minWidth: 0,
            }}
          >
            <Text style={textStyle("caption", "foreground", "600")}>
              {"1:1 窥镜"}
            </Text>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 3 }}>
              <View
                testID="denoise-loupe-hold-before"
                accessible
                role="button"
                focusable
                accessibilityLabel="按住原片"
                accessibilityState={{ selected: holdingBefore() }}
                onPressDown={() => holdingBefore.set(true)}
                onMouseUp={() => holdingBefore.set(false)}
                onMouseLeave={() => {
                  if (holdingBefore()) holdingBefore.set(false);
                }}
                onPress={() => {
                  if (!holdingBefore()) {
                    loupeCycleMode.set(
                      loupeCycleMode() === "before" ? "split" : "before",
                    );
                  }
                }}
                style={{
                  height: 19,
                  paddingHorizontal: 5,
                  borderRadius: RADIUS.inner,
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor:
                    holdingBefore() || loupeCycleMode() === "before"
                      ? token("selection")
                      : token("pitta-button"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor:
                    holdingBefore() || loupeCycleMode() === "before"
                      ? token("primary")
                      : token("border"),
                  cursor: "pointer",
                }}
                hoverStyle={{ backgroundColor: token("accent") }}
                focusStyle={shellFocus()}
              >
                <Text
                  style={{
                    fontSize: TEXT.caption,
                    fontWeight:
                      holdingBefore() || loupeCycleMode() === "before"
                        ? "600"
                        : "400",
                    color:
                      holdingBefore() || loupeCycleMode() === "before"
                        ? token("primary")
                        : token("muted-foreground"),
                  }}
                >
                  {"原片"}
                </Text>
              </View>
              <DarkroomPill
                testID="denoise-loupe-zoom"
                label={loupeZoom() === 2 ? "200%" : "100%"}
                active={loupeZoom() === 2}
                height={19}
                paddingHorizontal={5}
                onPress={toggleLoupeZoom}
              />
            </View>
          </View>

          <View
            testID="denoise-loupe-viewport"
            accessible
            role="button"
            focusable
            accessibilityLabel="羽丝分屏对比视口"
            onLayout={(e) => {
              const sz = readLayoutSize(e);
              if (sz.width > 0) loupeViewportWidth = sz.width;
              if (sz.height > 0) loupeViewportHeight = sz.height;
            }}
            onPress={handleLoupeViewportPress}
            style={{
              width: "100%",
              height: 98,
              borderRadius: RADIUS.inner,
              backgroundColor: token("zone-a-bg-charcoal"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              overflow: "hidden",
              position: "relative",
              cursor: "crosshair",
            }}
            focusStyle={shellFocus()}
          >
            <Image
              testID="denoise-loupe-image"
              src={activeLoupeUri()}
              accessible={false}
              style={{
                width: "100%",
                height: "100%",
                objectFit: "cover",
                pointerEvents: "none",
              }}
            />

            <If when={showLoupeSplitLine()}>
              {() => (
                <View
                  testID="denoise-loupe-divider"
                  accessible={false}
                  style={{
                    position: "absolute",
                    top: 0,
                    bottom: 0,
                    left: "50%",
                    width: 1.5,
                    backgroundColor: token("primary"),
                    pointerEvents: "none",
                  }}
                />
              )}
            </If>

            <View
              accessible={false}
              style={{
                position: "absolute",
                top: 6,
                left: 6,
                paddingHorizontal: 5,
                paddingVertical: 1.5,
                borderRadius: RADIUS.inner,
                backgroundColor: token("popover"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("border"),
                pointerEvents: "none",
              }}
            >
              <Text style={{ fontSize: TEXT.caption, color: token("muted-foreground") }}>
                {"原片"}
              </Text>
            </View>

            <View
              accessible={false}
              style={{
                position: "absolute",
                top: 6,
                right: 6,
                paddingHorizontal: 5,
                paddingVertical: 1.5,
                borderRadius: RADIUS.inner,
                backgroundColor: token("popover"),
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("primary"),
                pointerEvents: "none",
              }}
            >
              <Text
                style={{
                  fontSize: TEXT.caption,
                  fontWeight: "600",
                  color: token("primary"),
                }}
              >
                {holdingBefore() || loupeCycleMode() === "before" ? "原片" : "降噪"}
              </Text>
            </View>
          </View>

          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 4,
              minWidth: 0,
            }}
          >
            <DarkroomPill
              testID="denoise-target-eye"
              label="鸟眼"
              flex={1}
              height={20}
              paddingHorizontal={2}
              active={loupeTarget() === "eye_focus"}
              onPress={() => selectLoupeTarget("eye_focus")}
            />
            <DarkroomPill
              testID="denoise-target-plumage"
              label="胸羽"
              flex={1}
              height={20}
              paddingHorizontal={2}
              active={loupeTarget() === "plumage"}
              onPress={() => selectLoupeTarget("plumage")}
            />
            <DarkroomPill
              testID="denoise-target-bg"
              label="散景"
              flex={1}
              height={20}
              paddingHorizontal={2}
              active={loupeTarget() === "background"}
              onPress={() => selectLoupeTarget("background")}
            />
          </View>
        </View>

        {/* 3. 主图前后对比栏 */}
        <View
          testID="denoise-compare-bar"
          style={[cardSurface({ padding: 6, gap: 4 }), { minWidth: 0 }]}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 3,
              minWidth: 0,
            }}
          >
            <DarkroomPill
              testID="denoise-compare-split"
              label="分屏"
              flex={1}
              height={21}
              paddingHorizontal={2}
              active={st().compareMode === "split"}
              onPress={() => selectCompareMode("split")}
            />
            <DarkroomPill
              testID="denoise-compare-after"
              label="降噪后"
              flex={1}
              height={21}
              paddingHorizontal={2}
              active={st().compareMode === "after"}
              onPress={() => selectCompareMode("after")}
            />
            <DarkroomPill
              testID="denoise-compare-before"
              label="原片"
              flex={1}
              height={21}
              paddingHorizontal={2}
              active={st().compareMode === "before"}
              onPress={() => selectCompareMode("before")}
            />
          </View>

          <If when={st().compareMode === "split"}>
            {() => (
              <View style={{ flexDirection: "column", gap: 3, minWidth: 0 }}>
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 2,
                    minWidth: 0,
                  }}
                >
                  <Text
                    style={{
                      fontSize: 10,
                      color: token("muted-foreground"),
                      fontWeight: "500",
                      fontVariant: ["tabular-nums"],
                      numberOfLines: 1,
                      flexShrink: 0,
                    }}
                  >
                    {`卷帘位置 ${splitPct()}%`}
                  </Text>
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 1.5, flexShrink: 0 }}>
                    <Each of={[25, 50, 75] as const} key={(pct) => String(pct)}>
                      {(pct) => (
                        <View
                          testID={`denoise-split-tick-${pct()}`}
                          accessible
                          role="button"
                          focusable
                          accessibilityLabel={`${pct()}%`}
                          accessibilityState={{ selected: Math.abs(splitPct() - pct()) <= 2 }}
                          onPress={() => setDenoiseCompare("split", pct() / 100)}
                          style={{
                            height: 16,
                            paddingHorizontal: 3,
                            borderRadius: RADIUS.inner,
                            alignItems: "center",
                            justifyContent: "center",
                            backgroundColor:
                              Math.abs(splitPct() - pct()) <= 2
                                ? token("selection")
                                : token("pitta-button"),
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor:
                              Math.abs(splitPct() - pct()) <= 2
                                ? token("primary")
                                : token("border"),
                          }}
                        >
                          <Text
                            style={{
                              fontSize: 10,
                              fontWeight: Math.abs(splitPct() - pct()) <= 2 ? "600" : "400",
                              color:
                                Math.abs(splitPct() - pct()) <= 2
                                  ? token("primary")
                                  : token("foreground"),
                              numberOfLines: 1,
                            }}
                          >
                            {`${pct()}%`}
                          </Text>
                        </View>
                      )}
                    </Each>
                  </View>
                </View>

                <View
                  testID="denoise-split-slider"
                  accessible
                  role="button"
                  focusable
                  accessibilityLabel="卷帘位置"
                  onLayout={(e) => {
                    const sz = readLayoutSize(e);
                    if (sz.width > 0) splitTrackWidth = sz.width;
                  }}
                  onPress={(e: Partial<PressEvent>) => {
                    applySplitRatioFromX(e?.position?.x);
                  }}
                  onPressDown={(e: Partial<PressEvent>) => {
                    splitDragging = true;
                    if (typeof e?.position?.x === "number") {
                      applySplitRatioFromX(e.position.x);
                    }
                  }}
                  onMouseMove={(e: Partial<MouseEvent>) => {
                    if (!splitDragging || e?.pressedButton == null) {
                      splitDragging = false;
                      return;
                    }
                    if (typeof e?.position?.x === "number") {
                      applySplitRatioFromX(e.position.x);
                    }
                  }}
                  onMouseUp={() => {
                    splitDragging = false;
                  }}
                  onMouseLeave={() => {
                    splitDragging = false;
                  }}
                  style={{
                    width: "100%",
                    height: 11,
                    justifyContent: "center",
                    cursor: "pointer",
                  }}
                  focusStyle={shellFocus()}
                >
                  <View
                    accessible={false}
                    style={{
                      width: "100%",
                      height: 5,
                      borderRadius: 2.5,
                      backgroundColor: token("slider-track"),
                      overflow: "hidden",
                      position: "relative",
                      pointerEvents: "none",
                    }}
                  >
                    <View
                      accessible={false}
                      style={{
                        width: `${splitPct()}%`,
                        height: 5,
                        backgroundColor: token("primary"),
                      }}
                    />
                  </View>
                </View>
              </View>
            )}
          </If>
        </View>

        {/* 4. 降噪引擎 */}
        <View
          testID="denoise-engine-bar"
          style={[cardSurface({ padding: 6, gap: 4 }), { minWidth: 0 }]}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 3,
              minWidth: 0,
            }}
          >
            <Each of={DENOISE_ENGINE_OPTIONS} key={(opt) => opt.id}>
              {(opt) => {
                const readyDot = () => {
                  const id = opt().id;
                  if (id === "scunet_psnr") {
                    return st().psnrReady || st().externalPluginReady
                      ? "ready"
                      : "none";
                  }
                  if (id === "scunet_gan") {
                    return st().ganReady ? "ready" : "none";
                  }
                  return "none";
                };
                return (
                  <DarkroomPill
                    testID={`denoise-engine-${opt().id}`}
                    label={opt().label}
                    height={21}
                    paddingHorizontal={6}
                    active={recipe().engine === opt().id}
                    dotTone={readyDot()}
                    onPress={() => selectEngine(opt().id)}
                  />
                );
              }}
            </Each>
          </View>

          <If when={needsInlineModelDownload()}>
            {() => (
              <View
                testID="denoise-inline-model-bar"
                style={{
                  flexDirection: "row",
                  flexWrap: "wrap",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 6,
                  paddingHorizontal: 7,
                  paddingVertical: 5,
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("background"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("primary"),
                  minWidth: 0,
                }}
              >
                <Text
                  style={[
                    textStyle("caption", "muted-foreground"),
                    { flexShrink: 1, minWidth: 0 },
                  ]}
                >
                  {st().downloading
                    ? `下载中 ${Math.round(st().downloadProgressPct)}%`
                    : "未下载该 AI 模型 (77 MB)"}
                </Text>
                <If
                  when={!st().downloading}
                  else={
                    <DarkroomPill
                      testID="denoise-inline-cancel-download"
                      label="取消"
                      variant="danger"
                      height={22}
                      paddingHorizontal={8}
                      onPress={() => cancelDenoiseModelDownload()}
                    />
                  }
                >
                  <DarkroomPill
                    testID="denoise-inline-download"
                    label="一键下载"
                    variant="primary"
                    height={22}
                    paddingHorizontal={8}
                    onPress={() =>
                      startDenoiseModelDownload({
                        variant: recipe().engine === "scunet_gan" ? "gan" : "psnr",
                      })
                    }
                  />
                </If>
              </View>
            )}
          </If>
        </View>

        {/* 5. 观鸟场景预设 */}
        <View
          testID="denoise-presets"
          style={[cardSurface({ padding: 6, gap: 3 }), { minWidth: 0 }]}
        >
          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 3,
              minWidth: 0,
            }}
          >
            <Each of={DENOISE_SCENE_PRESETS} key={(p) => p.id}>
              {(p) => (
                <DarkroomPill
                  testID={`denoise-preset-${p().id}`}
                  label={p().label}
                  height={20}
                  paddingHorizontal={5}
                  active={
                    p().id === "auto"
                      ? recipe().preset === "balanced"
                      : recipe().preset === p().id
                  }
                  disabled={controlsDisabled()}
                  onPress={() => selectScenePreset(p().id)}
                />
              )}
            </Each>
          </View>
        </View>

        {/* 6. 6 Birding Precision Sliders */}
        <View
          testID="denoise-sliders"
          style={[cardSurface({ padding: 6, gap: 3 }), { minWidth: 0 }]}
        >
          <Each of={DENOISE_SLIDER_SPECS} key={(s) => s.field}>
            {(s) => {
              const spec = s();
              return (
                <DenoiseSliderRow
                  testID={`denoise-slider-${spec.field}`}
                  label={spec.label}
                  value={recipe()[spec.field]}
                  defaultValue={spec.defaultValue}
                  disabled={controlsDisabled()}
                  onChange={(val) => handleSliderChange(spec.field, val)}
                />
              );
            }}
          </Each>
        </View>

        {/* 7. 执行、参数复用与导出栏 */}
        <View
          testID="denoise-actions"
          style={[cardSurface({ padding: 6, gap: 4 }), { minWidth: 0 }]}
        >
          <If
            when={!st().denoising}
            else={
              <View style={{ flexDirection: "column", gap: 5, minWidth: 0 }}>
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 6,
                    minWidth: 0,
                  }}
                >
                  <Text
                    testID="denoise-tile-progress"
                    style={[
                      textStyle("caption", "primary", "600"),
                      {
                        flex: 1,
                        minWidth: 0,
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                        fontVariant: ["tabular-nums"],
                      },
                    ]}
                  >
                    {st().totalTiles > 0
                      ? `正在降噪 ${st().doneTiles}/${st().totalTiles} 块`
                      : `正在降噪 ${tileProgressPct()}%`}
                  </Text>
                  <DarkroomPill
                    testID="denoise-btn-cancel"
                    label="取消"
                    variant="danger"
                    height={22}
                    paddingHorizontal={8}
                    onPress={() => cancelDenoisePreviewTask()}
                  />
                </View>
                <View
                  style={{
                    height: 5,
                    borderRadius: 2.5,
                    backgroundColor: token("muted"),
                    overflow: "hidden",
                  }}
                >
                  <View
                    style={{
                      width: `${tileProgressPct()}%`,
                      height: 5,
                      borderRadius: 2.5,
                      backgroundColor: token("primary"),
                    }}
                  />
                </View>
              </View>
            }
          >
            <View style={{ flexDirection: "row", minWidth: 0 }}>
              <DarkroomPill
                testID="denoise-btn-apply"
                label={st().hasActivePreview ? "重新 AI 降噪" : "应用到主图"}
                variant="primary"
                flex={1}
                height={28}
                disabled={controlsDisabled()}
                onPress={handleApplyMain}
              />
            </View>
          </If>

          <View style={{ flexDirection: "row", gap: 4, minWidth: 0 }}>
            <DarkroomPill
              testID="denoise-btn-save-copy"
              label="导出纯净副本"
              flex={1}
              height={25}
              paddingHorizontal={4}
              disabled={controlsDisabled()}
              onPress={handleSaveCopy}
            />
            <DarkroomPill
              testID="denoise-btn-clear"
              label="还原主图"
              flex={1}
              height={25}
              paddingHorizontal={4}
              disabled={!st().hasActivePreview}
              onPress={handleClearPreview}
            />
          </View>

          <View style={{ flexDirection: "row", gap: 4, minWidth: 0 }}>
            <DarkroomPill
              testID="denoise-btn-copy"
              label="复制参数"
              flex={1}
              height={24}
              paddingHorizontal={4}
              disabled={controlsDisabled()}
              onPress={handleCopyRecipe}
            />
            <DarkroomPill
              testID="denoise-btn-paste"
              label="粘贴到选中"
              flex={1}
              height={24}
              paddingHorizontal={4}
              disabled={controlsDisabled()}
              onPress={handlePasteRecipe}
            />
            <DarkroomPill
              testID="denoise-btn-reset"
              label="重置"
              variant="ghost"
              flex={1}
              height={24}
              paddingHorizontal={4}
              disabled={controlsDisabled()}
              onPress={handleResetRecipe}
            />
          </View>
        </View>
      </Scroll>
    </View>
  );
}

/** 独立模态窗：DeepPRIME (SCUNet PSNR / GAN) 模型源配置、流式下载与缓存管理。 */
export function DenoiseModelManagerModal(props: { onClose: () => void }) {
  const boot = readDenoiseStatusSync();
  const sourcePreset = signal<DenoiseModelSourcePreset>(boot.sourcePreset);
  const baseUrl = signal<string>(boot.baseUrl);
  const dirtyUrl = signal<boolean>(false);

  attachDenoisePoller((st) => {
    if (!dirtyUrl()) {
      sourcePreset.set(st.sourcePreset);
      baseUrl.set(st.baseUrl);
    }
  });

  const st = () => denoiseLiveStatus();
  const progressPct = computed(() =>
    Math.round(clampNum(st().downloadProgressPct, 0, 100)),
  );

  const psnrBadge = computed<{ label: string; tone: BadgeTone }>(() => {
    const cur = st();
    if (cur.downloading && cur.downloadVariant === "psnr") {
      return { label: `下载中 ${progressPct()}%`, tone: "warning" };
    }
    if (cur.psnrReady) return { label: "已就绪", tone: "success" };
    return { label: "未下载", tone: "neutral" };
  });

  const ganBadge = computed<{ label: string; tone: BadgeTone }>(() => {
    const cur = st();
    if (cur.downloading && cur.downloadVariant === "gan") {
      return { label: `下载中 ${progressPct()}%`, tone: "warning" };
    }
    if (cur.ganReady) return { label: "已就绪", tone: "success" };
    return { label: "未下载", tone: "neutral" };
  });

  const selectSourcePreset = (next: DenoiseModelSourcePreset) => {
    sourcePreset.set(next);
    const nextUrl = denoisePresetBaseUrlOf(next, baseUrl());
    baseUrl.set(nextUrl);
    dirtyUrl.set(false);
    configureDenoiseModel({ sourcePreset: next, baseUrl: nextUrl });
  };

  const updateBaseUrl = (nextUrl: string) => {
    dirtyUrl.set(true);
    baseUrl.set(nextUrl);
    const matched = detectDenoisePresetFromUrl(nextUrl);
    sourcePreset.set(matched);
    configureDenoiseModel({ sourcePreset: matched, baseUrl: nextUrl.trim() });
  };

  const handleDownload = (variant: DenoiseModelVariant) => {
    const url = baseUrl().trim() || DENOISE_MODEL_PRESET_URLS.hf_mirror;
    dirtyUrl.set(false);
    configureDenoiseModel({ sourcePreset: sourcePreset(), baseUrl: url });
    startDenoiseModelDownload({
      variant,
      sourcePreset: sourcePreset(),
      baseUrl: url,
    });
  };

  return (
    <DialogFrame
      testID="denoise-model-dialog"
      title="AI 降噪模型管理"
      size="xl"
      cancelLabel="关闭"
      onClose={props.onClose}
    >
      <View style={{ flexDirection: "column", gap: 8, minWidth: 0 }}>
        {/* 双引擎模型状态卡片 */}
        <View
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            gap: 8,
            minWidth: 0,
          }}
        >
          <View
            testID="denoise-model-card-psnr"
            style={[
              cardSurface({ padding: 10, gap: 6 }),
              { flex: 1, minWidth: 240 },
            ]}
          >
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 6,
                minWidth: 0,
              }}
            >
              <Text
                style={[
                  textStyle("label", "foreground", "600"),
                  { flex: 1, minWidth: 0 },
                ]}
              >
                {"DeepPRIME 均衡 (SCUNet PSNR · 77 MB)"}
              </Text>
              <Badge
                testID="denoise-psnr-status"
                tone={psnrBadge().tone}
                label={psnrBadge().label}
              />
            </View>
            <Text style={textStyle("caption", "muted-foreground")}>
              {"scunet_color_real_psnr.onnx · 高感明度与彩噪均衡保真"}
            </Text>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
              <Button
                testID="denoise-download-psnr"
                size="sm"
                variant={st().psnrReady ? "secondary" : "primary"}
                icon="download"
                label="下载 PSNR"
                disabled={st().downloading}
                onPress={() => handleDownload("psnr")}
              />
            </View>
          </View>

          <View
            testID="denoise-model-card-gan"
            style={[
              cardSurface({ padding: 10, gap: 6 }),
              { flex: 1, minWidth: 240 },
            ]}
          >
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 6,
                minWidth: 0,
              }}
            >
              <Text
                style={[
                  textStyle("label", "foreground", "600"),
                  { flex: 1, minWidth: 0 },
                ]}
              >
                {"DeepPRIME XD 羽丝 (SCUNet GAN · 77 MB)"}
              </Text>
              <Badge
                testID="denoise-gan-status"
                tone={ganBadge().tone}
                label={ganBadge().label}
              />
            </View>
            <Text style={textStyle("caption", "muted-foreground")}>
              {"scunet_color_real_gan.onnx · 极限暗光羽丝微纹理增强"}
            </Text>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
              <Button
                testID="denoise-download-gan"
                size="sm"
                variant={st().ganReady ? "secondary" : "primary"}
                icon="download"
                label="下载 GAN"
                disabled={st().downloading}
                onPress={() => handleDownload("gan")}
              />
            </View>
          </View>
        </View>

        {/* 下载进度与缓存操作 */}
        <View
          testID="denoise-model-transfer-card"
          style={[cardSurface({ padding: 10, gap: 6 }), { minWidth: 0 }]}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 6,
              minWidth: 0,
            }}
          >
            <Text
              style={[
                textStyle("caption", "muted-foreground", "600"),
                { flexShrink: 0 },
              ]}
            >
              {"存储路径"}
            </Text>
            <Text
              testID="denoise-model-dir"
              style={[
                textStyle("caption", "foreground"),
                {
                  flex: 1,
                  minWidth: 0,
                  numberOfLines: 1,
                  textOverflow: "ellipsis",
                  fontVariant: ["tabular-nums"],
                },
              ]}
            >
              {st().modelDir !== ""
                ? st().modelDir
                : "plugin-data/pitta.bundled.denoise-studio/models"}
            </Text>
          </View>

          <If when={st().downloading}>
            {() => (
              <View
                testID="denoise-model-progress"
                style={{ flexDirection: "column", gap: 4, minWidth: 0 }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 6,
                    minWidth: 0,
                  }}
                >
                  <Text
                    style={[
                      textStyle("caption", "primary", "600"),
                      {
                        flex: 1,
                        minWidth: 0,
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      },
                    ]}
                  >
                    {st().currentFile !== "" ? st().currentFile : "正在下载模型权重"}
                  </Text>
                  <Text
                    style={[
                      textStyle("caption", "muted-foreground"),
                      { flexShrink: 0, fontVariant: ["tabular-nums"] },
                    ]}
                  >
                    {formatBytesCompact(st().downloadedBytes) +
                      (st().totalBytes > 0
                        ? " / " + formatBytesCompact(st().totalBytes)
                        : "") +
                      ` · ${progressPct()}%`}
                  </Text>
                </View>
                <View
                  style={{
                    height: 5,
                    borderRadius: 2.5,
                    backgroundColor: token("muted"),
                    overflow: "hidden",
                  }}
                >
                  <View
                    testID="denoise-model-progress-fill"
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

          <If when={st().downloadError !== ""}>
            {() => (
              <Text
                testID="denoise-model-error"
                style={{
                  fontSize: TEXT.caption,
                  color: token("pitta-danger"),
                  fontWeight: "500",
                }}
              >
                {st().downloadError}
              </Text>
            )}
          </If>

          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              alignItems: "center",
              gap: 6,
            }}
          >
            <Button
              testID="denoise-cancel-download"
              size="sm"
              variant="danger"
              label="取消下载"
              disabled={!st().downloading}
              onPress={() => cancelDenoiseModelDownload()}
            />
            <Button
              testID="denoise-remove-models"
              size="sm"
              variant="ghost"
              icon="trash"
              label="清理缓存"
              disabled={(!st().psnrReady && !st().ganReady) || st().downloading}
              onPress={() => removeDenoiseModels()}
            />
          </View>
        </View>

        {/* 下载源与 Base URL 配置 */}
        <View style={[insetSurface({ padding: 10, gap: 8 }), { minWidth: 0 }]}>
          <View style={{ flexDirection: "column", gap: 4, minWidth: 0 }}>
            <Text style={textStyle("caption", "muted-foreground", "600")}>
              {"下载源"}
            </Text>
            <OptionChips
              testID="denoise-model-source"
              value={sourcePreset()}
              options={DENOISE_MODEL_SOURCE_OPTIONS}
              ariaLabel="下载源"
              onChange={selectSourcePreset}
            />
          </View>

          <View style={{ flexDirection: "column", gap: 4, minWidth: 0 }}>
            <Text style={textStyle("caption", "muted-foreground", "600")}>
              {"Base URL"}
            </Text>
            <DialogInput
              testID="denoise-model-base-url"
              value={baseUrl()}
              placeholder={DENOISE_MODEL_PRESET_URLS.hf_mirror}
              label="Base URL"
              onChange={updateBaseUrl}
            />
          </View>
        </View>
      </View>
    </DialogFrame>
  );
}

/** 嵌入「设置 -> 识别与插件 -> 插件设置页面」的紧凑降噪工作台配置区。 */
function DenoiseSettingsPanel(props: {
  onOpenModels: () => void;
  onOpenPanel: () => void;
}) {
  attachDenoisePoller();
  const st = () => denoiseLiveStatus();

  return (
    <View
      testID="denoise-studio-settings"
      style={{ flexDirection: "column", gap: 6, minWidth: 0 }}
    >
      <View
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 6,
          minWidth: 0,
        }}
      >
        <View
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 6,
            minWidth: 0,
          }}
        >
          <Badge
            tone={st().psnrReady ? "success" : "neutral"}
            label={st().psnrReady ? "DeepPRIME: 已就绪" : "DeepPRIME: 未下载"}
          />
          <Badge
            tone={st().ganReady ? "success" : "neutral"}
            label={
              st().ganReady ? "DeepPRIME XD: 已就绪" : "DeepPRIME XD: 未下载"
            }
          />
        </View>
        <View
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 4,
          }}
        >
          <Button
            testID="denoise-settings-open-panel"
            size="sm"
            variant="secondary"
            icon="sparkles"
            label="打开工作台"
            onPress={props.onOpenPanel}
          />
          <Button
            testID="denoise-settings-open-models"
            size="sm"
            variant="primary"
            label="管理 AI 降噪模型"
            onPress={props.onOpenModels}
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
        <Text
          style={[
            textStyle("caption", "muted-foreground", "600"),
            { flexShrink: 0 },
          ]}
        >
          {"下载源"}
        </Text>
        <OptionChips
          testID="denoise-settings-source"
          value={st().sourcePreset}
          options={DENOISE_MODEL_SOURCE_OPTIONS}
          ariaLabel="下载源"
          onChange={(next) =>
            configureDenoiseModel({
              sourcePreset: next,
              baseUrl: denoisePresetBaseUrlOf(next, st().baseUrl),
            })
          }
        />
      </View>
    </View>
  );
}

let activeShortcutUnbind: (() => void) | null = null;
let activeDenoiseHostApi: PittaHostApi | null = null;

function bindGlobalDenoiseShortcut(): void {
  if (activeShortcutUnbind != null) {
    try {
      activeShortcutUnbind();
    } catch {
      // ignore
    }
    activeShortcutUnbind = null;
  }
  try {
    activeShortcutUnbind = keymap.bind("alt+d", () => {
      if (!isExtensionEnabled(PLUGIN_ID)) return;
      const customTools = registeredMenuItems("tools").find(
        (m) => m.id === "menu-denoise-studio",
      );
      if (customTools != null && customTools.pluginId !== PLUGIN_ID) {
        customTools.run();
        return;
      }
      activeDenoiseHostApi?.openToolWindow(DENOISE_PANEL_SLOT, "right");
    });
  } catch {
    // 无事件循环的纯单测环境下静默忽略
  }
}

export function activateDenoiseStudio(api: PittaHostApi): void {
  activeDenoiseHostApi = api;
  const openStudio = () => api.openToolWindow(DENOISE_PANEL_SLOT, "right");
  const openModels = () => api.openDialog(DENOISE_MODEL_DIALOG_SLOT, PLUGIN_ID);

  const DenoiseStudioPanel: Component = () => (
    <DenoiseStudioPanelView hostApi={api} />
  );

  const DenoiseModelManagerDialog: Component = () => (
    <DenoiseModelManagerModal onClose={() => api.closeDialog()} />
  );

  const DenoiseSettingsSection: Component = () => (
    <DenoiseSettingsPanel onOpenModels={openModels} onOpenPanel={openStudio} />
  );

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: DENOISE_PANEL_SLOT,
    title: "降噪",
    kind: "tool_window",
    placement: "right",
    order: 28,
    render: DenoiseStudioPanel,
  });

  api.registerDialog({
    pluginId: PLUGIN_ID,
    slotId: DENOISE_MODEL_DIALOG_SLOT,
    title: "AI 降噪模型管理",
    selfFramed: true,
    render: DenoiseModelManagerDialog,
  });

  api.registerPanel({
    pluginId: PLUGIN_ID,
    legacyId: LEGACY_ID,
    slotId: DENOISE_SETTINGS_SLOT,
    title: "AI 降噪工作台",
    kind: "settings_page",
    order: 36,
    render: DenoiseSettingsSection,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "hud_denoise_studio",
    label: "降噪",
    icon: "sparkles",
    group: "PreviewBottomHud",
    priority: 28,
    run: openStudio,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "ctx_denoise_studio",
    label: "AI 降噪与羽丝精修",
    group: "PhotoContextMenu",
    shortcut: "Alt+D",
    enableWhen: "has_selection",
    run: openStudio,
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-denoise-studio",
    testID: "menu-denoise-studio",
    menuId: "recognize",
    icon: "sparkles",
    label: "AI 降噪工作台",
    shortcut: "Alt+D",
    order: 55,
    run: openStudio,
  });

  api.registerMenuItem({
    pluginId: PLUGIN_ID,
    id: "menu-denoise-studio",
    testID: "menu-denoise-studio",
    menuId: "tools",
    icon: "sparkles",
    label: "AI 降噪工作台",
    shortcut: "Alt+D",
    anchor: "before:header-command-palette",
    run: openStudio,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_denoise_studio",
    label: "打开降噪工作台",
    group: "CommandPalette",
    shortcut: "Alt+D",
    priority: 35,
    run: openStudio,
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "denoise.apply_current",
    label: "执行当前照片降噪",
    group: "CommandPalette",
    priority: 36,
    enableWhen: "has_selection",
    run: () => {
      openStudio();
      triggerApplyDenoisePreview();
    },
  });

  api.registerAction({
    pluginId: PLUGIN_ID,
    id: "view.open_denoise_models",
    label: "管理 AI 降噪模型",
    group: "CommandPalette",
    priority: 37,
    run: openModels,
  });

  bindGlobalDenoiseShortcut();
}
