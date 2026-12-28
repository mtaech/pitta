// 对话框本地状态桥与任务桥调用：命令分发、状态刷新与命令可用性。
// 提交动作先探测引擎命令是否存在：存在才启用按钮，不做假提交。
import { StateApi, TaskApi } from "pitta-native";
import { dispatchStateWithBus } from "../stateBus";

/** 派发状态命令；返回结果 JSON，失败不抛出。 */
export function dispatchState(command: Record<string, unknown>): unknown {
  return dispatchStateWithBus(command);
}

/** 关闭当前对话框：派发 CloseDialog。 */
export function closeDialog(): void {
  dispatchState({ kind: "CloseDialog" });
}

/** 读取壳体快照（携带 currentDir 与 activeDialog），失败时返回 null。 */
export function readShellState(): Record<string, unknown> | null {
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    const raw = typeof api.shell === "function" ? api.shell() : null;
    return raw != null && typeof raw === "object" ? (raw as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** 主题选项。 */
export type ThemeMode = "dark" | "light" | "system";
/** 网格密度选项。 */
export type DensityMode = "comfortable" | "compact";
/** 批量筛选边界选项。 */
export type FilterGuardMode = "lock" | "confirm";
/** 照片堆叠模式。 */
export type StackMode = "none" | "by_file_name" | "by_time";
/** 画布背景模式。 */
export type ViewingBackground = "follow_theme" | "black" | "charcoal" | "mid_gray" | "gray18";
/** 识别鸟体定位来源。 */
export type DetectionSource = "yolo" | "focus";
/** 识别物种范围。 */
export type RecognitionClassifierMode = "auto" | "birds_only" | "all_species";
/** 群鸟切片检测模式。 */
export type TileDetectionMode = "auto" | "always" | "off";

/** 当前对话框可编辑的设置项。 */
export type DialogSettings = {
  theme: ThemeMode;
  density: DensityMode;
  filterGuard: FilterGuardMode;
  autoAdvanceAfterMark: boolean;
  rememberBrowsePosition: boolean;
  accentColor: string;
  gridColumns: number;
  stackMode: StackMode;
  viewingBackground: ViewingBackground;
  includeSubdirectories: boolean;
  skipRawOnRemovable: boolean;
  fontFamily: string;
  detectionSource: DetectionSource;
  recognitionClassifierMode: RecognitionClassifierMode;
  recognitionCountry: string;
  recognitionRegion: string;
  tileDetection: TileDetectionMode;
  recognitionMaxSubjects: number;
  recognitionReviewThreshold: number;
  recognizerIdleUnloadMinutes: number;
  appVersion: string;
  logDir: string;
};

function clampNum(raw: unknown, fallback: number, min: number, max: number, round: boolean): number {
  const n = typeof raw === "number" && Number.isFinite(raw) ? raw : fallback;
  const clamped = Math.max(min, Math.min(max, n));
  return round ? Math.round(clamped) : clamped;
}

/** 从壳体快照读取当前设置；字段缺失时回落默认值。 */
export function readSettings(): DialogSettings {
  const raw = readShellState()?.settings;
  const obj = raw != null && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const theme: ThemeMode = obj.theme === "light" || obj.theme === "system" ? obj.theme : "dark";
  const density: DensityMode = obj.density === "compact" ? "compact" : "comfortable";
  const filterGuard: FilterGuardMode = obj.filterGuard === "confirm" ? "confirm" : "lock";
  const stackMode: StackMode =
    obj.stackMode === "by_file_name" || obj.stackMode === "by_time" ? obj.stackMode : "none";
  const viewingBackground: ViewingBackground =
    obj.viewingBackground === "black" ||
    obj.viewingBackground === "charcoal" ||
    obj.viewingBackground === "mid_gray" ||
    obj.viewingBackground === "gray18"
      ? obj.viewingBackground
      : "follow_theme";
  const detectionSource: DetectionSource = obj.detectionSource === "focus" ? "focus" : "yolo";
  const recognitionClassifierMode: RecognitionClassifierMode =
    obj.recognitionClassifierMode === "birds_only" || obj.recognitionClassifierMode === "all_species"
      ? obj.recognitionClassifierMode
      : "auto";
  const tileDetection: TileDetectionMode =
    obj.tileDetection === "always" || obj.tileDetection === "off" ? obj.tileDetection : "auto";
  return {
    theme,
    density,
    filterGuard,
    autoAdvanceAfterMark: obj.autoAdvanceAfterMark === true,
    rememberBrowsePosition: obj.rememberBrowsePosition !== false,
    accentColor:
      typeof obj.accentColor === "string" && obj.accentColor.length > 0 && obj.accentColor !== "default"
        ? obj.accentColor
        : "moss",
    gridColumns: clampNum(obj.gridColumns, 4, 2, 5, true),
    stackMode,
    viewingBackground,
    includeSubdirectories: obj.includeSubdirectories === true,
    skipRawOnRemovable: obj.skipRawOnRemovable !== false,
    fontFamily: typeof obj.fontFamily === "string" && obj.fontFamily.length > 0 ? obj.fontFamily : "Noto Sans SC",
    detectionSource,
    recognitionClassifierMode,
    recognitionCountry:
      typeof obj.recognitionCountry === "string" && obj.recognitionCountry.length > 0
        ? obj.recognitionCountry
        : "CN",
    recognitionRegion: typeof obj.recognitionRegion === "string" ? obj.recognitionRegion : "",
    tileDetection,
    recognitionMaxSubjects: clampNum(obj.recognitionMaxSubjects, 8, 1, 64, true),
    recognitionReviewThreshold: clampNum(obj.recognitionReviewThreshold, 50, 0, 100, false),
    recognizerIdleUnloadMinutes: clampNum(obj.recognizerIdleUnloadMinutes, 0, 0, 240, true),
    appVersion: typeof obj.appVersion === "string" && obj.appVersion.length > 0 ? obj.appVersion : "0.1.0",
    logDir: typeof obj.logDir === "string" ? obj.logDir : "",
  };
}

/** 当前目录；未打开时为 null。 */
export function currentDirectory(): string | null {
  const dir = readShellState()?.currentDir;
  return typeof dir === "string" && dir.length > 0 ? dir : null;
}

/** 任务桥是否有可用的目录扫描接口。 */
export function canOpenDirectory(): boolean {
  const api = TaskApi as unknown as { openDirectory?: unknown };
  return typeof api.openDirectory === "function";
}

/** 任务桥是否有可用的目录重扫接口。 */
export function canRescanDirectory(): boolean {
  const api = TaskApi as unknown as { rescan?: unknown };
  return typeof api.rescan === "function";
}

// 命令可用性缓存：探测结果在进程内不变。
const SUPPORTED_ENGINE_COMMANDS = new Set<string>([
  "ImportFolder",
  "IngestInPlace",
  "SaveImportConfig",
  "ExportFolder",
  "RenameFiles",
  "DeleteSelected",
  "BatchCopy",
  "BatchMove",
  "SetSetting",
  "ConfirmPluginTrash",
  "CancelPluginTrash",
  "CloseDialog",
  "OpenDialog",
  "Undo",
]);

const testCommandOverrides = new Map<string, boolean>();

/** 测试辅助：显式覆写指定引擎命令的可用性（传 null 恢复默认判定），全程零 dispatch 副作用。 */
export function setCommandAvailableForTest(kind: string, available: boolean | null): void {
  if (available == null) {
    testCommandOverrides.delete(kind);
  } else {
    testCommandOverrides.set(kind, available);
  }
}

/** 测试辅助：清空全部命令可用性测试覆写。 */
export function resetCommandAvailableForTest(): void {
  testCommandOverrides.clear();
}

/**
 * 只读查询引擎是否支持指定命令（严禁调用 dispatchState 试探，杜绝零参破坏性命令在渲染期误执行）。
 * 优先走原生只读桥 StateApi.hasCommand(kind)，缺失时回退静态支持表。
 */
export function hasCommand(kind: string): boolean {
  const overridden = testCommandOverrides.get(kind);
  if (overridden != null) return overridden;
  try {
    const api = StateApi as unknown as { hasCommand?: (k: string) => unknown };
    if (typeof api.hasCommand === "function") {
      const res = api.hasCommand(kind);
      if (typeof res === "boolean") return res;
    }
  } catch {
    // 桥读取异常时回退静态支持表
  }
  return SUPPORTED_ENGINE_COMMANDS.has(kind);
}

function parseOperationOutcome(result: unknown, fallbackError: string): { ok: boolean; error?: string } {
  if (result != null && typeof result === "object" && (result as { ok?: unknown }).ok === true) {
    return { ok: true };
  }
  const err =
    result != null && typeof result === "object" && typeof (result as { error?: unknown }).error === "string"
      ? (result as { error: string }).error
      : fallbackError;
  return { ok: false, error: err };
}

/** 派发文件操作命令并返回 ok 与错误信息。 */
export function runFileCommand(command: Record<string, unknown>): { ok: boolean; error?: string } {
  const result = dispatchState(command);
  return parseOperationOutcome(result, "操作未启动");
}

/** 派发文件操作命令（同时兼容真实同步桥与 nsh/test 函数替身返回的 Promise）。 */
export function runFileCommandCompat(
  command: Record<string, unknown>,
  onDone: (res: { ok: boolean; error?: string }) => void,
): void {
  const raw = dispatchState(command);
  if (isPromiseLike(raw)) {
    Promise.resolve(raw).then(
      (resolved) => onDone(parseOperationOutcome(resolved, "操作未启动")),
      (err) => onDone({ ok: false, error: err instanceof Error ? err.message : "操作未启动" }),
    );
    return;
  }
  onDone(parseOperationOutcome(raw, "操作未启动"));
}

/** 调 TaskApi.openDirectory；返回 ok 与错误信息。 */
export function openDirectory(path: string, recursive: boolean): { ok: boolean; error?: string } {
  try {
    const result = TaskApi.openDirectory(JSON.stringify({ path, recursive }));
    return parseOperationOutcome(result, "无法打开目录");
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : "无法打开目录" };
  }
}

/** 调 TaskApi.openDirectory（同时兼容真实同步桥与 nsh/test 函数替身返回的 Promise）。 */
export function openDirectoryCompat(
  path: string,
  recursive: boolean,
  onDone: (res: { ok: boolean; error?: string }) => void,
): void {
  try {
    const raw = TaskApi.openDirectory(JSON.stringify({ path, recursive }));
    if (isPromiseLike(raw)) {
      Promise.resolve(raw).then(
        (resolved) => onDone(parseOperationOutcome(resolved, "无法打开目录")),
        (err) => onDone({ ok: false, error: err instanceof Error ? err.message : "无法打开目录" }),
      );
      return;
    }
    onDone(parseOperationOutcome(raw, "无法打开目录"));
  } catch (e) {
    onDone({ ok: false, error: e instanceof Error ? e.message : "无法打开目录" });
  }
}

/** 调 TaskApi.rescan；返回是否成功。 */
export function rescanDirectory(): { ok: boolean; error?: string } {
  try {
    const result = TaskApi.rescan() as { ok?: unknown; error?: unknown } | null | undefined;
    if (result != null && result.ok === true) return { ok: true };
    return { ok: false, error: result != null && typeof result.error === "string" ? result.error : "无法重扫目录" };
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : "无法重扫目录" };
  }
}

export type ImportModeChoice = "copy" | "move" | "add";
export type ImportSubdirChoice = "none" | "preserve_source" | "date" | "by_date_y_ymd" | "year_month";

export type ImportConfigSnapshot = {
  lastDestination: string | null;
  recentDestinations: string[];
  mode: ImportModeChoice;
  subdirRule: ImportSubdirChoice;
  nameTemplate: string;
  skipDuplicates: boolean;
  pairRawAndXmp: boolean;
  recursive: boolean;
  autoOpenDestination: boolean;
  autoRecognize: boolean;
  /** 是否存在用户保存或测试显式指定的非出厂默认配置。 */
  hasCustomConfig: boolean;
};

export type ImportPlanSnapshot = {
  toTransferGroups: number;
  toTransferFiles: number;
  duplicateCount: number;
  conflictCount: number;
  totalBytes: number;
  availableBytes: number | null;
  insufficientSpace: boolean;
  sampleDestination: string | null;
  isSourceRemovable: boolean;
  isSourceReadOnly: boolean;
};

function isPromiseLike(v: unknown): v is PromiseLike<unknown> {
  return v != null && (typeof v === "object" || typeof v === "function") && typeof (v as { then?: unknown }).then === "function";
}

/** 归一化子目录规则字符串（兼容 photo-config 与引擎别名）。 */
export function normalizeImportSubdirRule(raw: unknown): ImportSubdirChoice {
  const s = typeof raw === "string" ? raw.trim().toLowerCase() : "";
  switch (s) {
    case "preserve_source":
    case "preserve":
    case "species":
    case "taxon":
      return "preserve_source";
    case "date":
    case "date_flat":
    case "by_date_flat":
    case "ymd":
      return "date";
    case "by_date_y_ymd":
    case "y_ymd":
    case "date_y_ymd":
      return "by_date_y_ymd";
    case "year_month":
    case "yearmonth":
    case "ym":
    case "date_ym":
    case "by_date_ymd":
    case "date_ymd":
      return "year_month";
    default:
      return "none";
  }
}

function parseImportConfigObject(raw: unknown): ImportConfigSnapshot | null {
  if (raw == null || typeof raw !== "object" || isPromiseLike(raw)) return null;
  const o = raw as Record<string, unknown>;
  const lastDestination =
    typeof o.lastDestination === "string" && o.lastDestination.trim().length > 0 ? o.lastDestination.trim() : null;
  const recentDestinations: string[] = [];
  if (Array.isArray(o.recentDestinations)) {
    for (const item of o.recentDestinations) {
      if (typeof item === "string" && item.trim().length > 0) {
        recentDestinations.push(item.trim());
      }
    }
  }
  const rawMode = typeof o.mode === "string" ? o.mode.trim().toLowerCase() : "copy";
  const mode: ImportModeChoice = rawMode === "move" || rawMode === "add" ? rawMode : "copy";
  const rawSubdir = typeof o.subdirRule === "string" ? o.subdirRule.trim() : "preserve_source";
  const subdirRule = normalizeImportSubdirRule(rawSubdir);
  const nameTemplate = typeof o.nameTemplate === "string" && o.nameTemplate.trim().length > 0 ? o.nameTemplate.trim() : "{name}";
  const skipDuplicates = o.skipDuplicates !== false;
  const pairRawAndXmp = o.pairRawAndXmp !== false;
  const recursive = o.recursive !== false;
  const autoOpenDestination = o.autoOpenDestination !== false;
  const autoRecognize = o.autoRecognize === true;
  const isFactoryDefault =
    lastDestination == null &&
    recentDestinations.length === 0 &&
    mode === "copy" &&
    rawSubdir === "preserve_source" &&
    nameTemplate === "{name}" &&
    skipDuplicates === true &&
    pairRawAndXmp === true &&
    recursive === true &&
    autoOpenDestination === true &&
    autoRecognize === false;
  return {
    lastDestination,
    recentDestinations,
    mode,
    subdirRule,
    nameTemplate,
    skipDuplicates,
    pairRawAndXmp,
    recursive,
    autoOpenDestination,
    autoRecognize,
    hasCustomConfig: !isFactoryDefault,
  };
}

/** 读取持久化导入偏好（兼容同步桥、异步测试桩与未实现桥降级）。 */
export function readImportConfig(onAsync?: (cfg: ImportConfigSnapshot | null) => void): ImportConfigSnapshot | null {
  try {
    const api = StateApi as unknown as { importConfig?: () => unknown };
    if (typeof api.importConfig !== "function") return null;
    const raw = api.importConfig();
    if (isPromiseLike(raw)) {
      if (onAsync) {
        Promise.resolve(raw).then(
          (resolved) => onAsync(parseImportConfigObject(resolved)),
          () => onAsync(null),
        );
      }
      return null;
    }
    return parseImportConfigObject(raw);
  } catch {
    return null;
  }
}

function parseImportPlanObject(raw: unknown): ImportPlanSnapshot | null {
  if (raw == null || typeof raw !== "object" || isPromiseLike(raw)) return null;
  const o = raw as Record<string, unknown>;
  if (o.ok === false) return null;
  const nonNeg = (v: unknown) => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? Math.floor(v) : 0);
  const toTransferFiles = nonNeg(o.toTransferFiles);
  const toTransferGroups = typeof o.toTransferGroups === "number" && Number.isFinite(o.toTransferGroups)
    ? Math.max(0, Math.floor(o.toTransferGroups))
    : toTransferFiles;
  return {
    toTransferGroups,
    toTransferFiles,
    duplicateCount: nonNeg(o.duplicateCount),
    conflictCount: nonNeg(o.conflictCount),
    totalBytes: nonNeg(o.totalBytes),
    availableBytes: typeof o.availableBytes === "number" && Number.isFinite(o.availableBytes) && o.availableBytes >= 0
      ? Math.floor(o.availableBytes)
      : null,
    insufficientSpace: o.insufficientSpace === true,
    sampleDestination: typeof o.sampleDestination === "string" && o.sampleDestination.trim().length > 0
      ? o.sampleDestination.trim()
      : null,
    isSourceRemovable: o.isSourceRemovable === true,
    isSourceReadOnly: o.isSourceReadOnly === true,
  };
}

/** 调用 TaskApi.planImport 实时预演导入规模、可用空间与路径示例；桥缺失时回调 null 走本地兜底。 */
export function requestImportPlan(
  request: Record<string, unknown>,
  onResult: (plan: ImportPlanSnapshot | null) => void,
): void {
  try {
    const api = TaskApi as unknown as { planImport?: (json: string) => unknown };
    if (typeof api.planImport !== "function") {
      onResult(null);
      return;
    }
    const raw = api.planImport(JSON.stringify(request));
    if (isPromiseLike(raw)) {
      Promise.resolve(raw).then(
        (resolved) => onResult(parseImportPlanObject(resolved)),
        () => onResult(null),
      );
      return;
    }
    onResult(parseImportPlanObject(raw));
  } catch {
    onResult(null);
  }
}

function parseImportThumbsObject(raw: unknown): Record<string, string | null> | null {
  if (raw == null || typeof raw !== "object" || isPromiseLike(raw)) return null;
  const o = raw as Record<string, unknown>;
  if (o.ok === false || o.thumbs == null || typeof o.thumbs !== "object") return null;
  const map = o.thumbs as Record<string, unknown>;
  const out: Record<string, string | null> = {};
  for (const [k, v] of Object.entries(map)) {
    out[k] = typeof v === "string" && v.length > 0 ? v : null;
  }
  return out;
}

/** 批量懒加载导入源零写卡缩略图（兼容同步桥、异步测试桩与无桥降级）。 */
export function requestImportThumbs(
  paths: readonly string[],
  onResult: (thumbs: Record<string, string | null> | null) => void,
): void {
  if (paths.length === 0) {
    onResult(null);
    return;
  }
  try {
    const api = TaskApi as unknown as { importThumbs?: (json: string) => unknown };
    if (typeof api.importThumbs !== "function") {
      onResult(null);
      return;
    }
    const raw = api.importThumbs(JSON.stringify({ paths }));
    if (isPromiseLike(raw)) {
      Promise.resolve(raw).then(
        (resolved) => onResult(parseImportThumbsObject(resolved)),
        () => onResult(null),
      );
      return;
    }
    onResult(parseImportThumbsObject(raw));
  } catch {
    onResult(null);
  }
}
