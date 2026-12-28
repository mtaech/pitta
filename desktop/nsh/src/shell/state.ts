// 五区壳体的界面状态：宿主状态快照、视图路由、停靠布局与浮层开合。
// 状态真相源留在 Rust 的 StateApi；这里只保存界面侧信号与默认值。
import { signal } from "nsh";
import type { DockAreaLayout, DockPlacement } from "nsh/base";
import { PluginApi, StateApi } from "pitta-native";
import { stripExtendedWindowsPrefix } from "./pathUtils";
import { SHELL_SIZE } from "./style";

export type ViewMode = "grid" | "preview" | "slideshow";
export type ShellView = "grid" | "preview" | "slideshow" | "quick_identify" | "species" | "map" | "plugins" | "ebird" | "birdreport" | (string & {});
export type LeftPanel = "left-explorer" | "left-batch";
export type RightPanel = "info" | "adjust" | "denoise" | "save" | "review";
export type BottomPanel = "console" | "timeline" | "audio_spectrogram";
export type LightsOutMode = "off" | "dim" | "blackout";

/** 单个后台任务的快照（StateApi.shell() 的 tasks.active 项）。 */
export type TaskItem = {
  key?: string;
  generation?: number;
  running?: boolean;
  done?: number | null;
  total?: number | null;
  current?: string | null;
  fraction?: number | null;
  state?: string;
};

/** 壳体视图分片：StateApi.shell() 的字段，字段缺失时取默认值。 */
/** 活动对话框：StateApi.shell() 的 activeDialog 字段。 */
export type ActiveDialog = {
  kind: string;
  op?: string;
  pluginId?: string;
  slotId?: string;
};

/** 右键菜单语义色。 */
export type ContextMenuTone = "default" | "primary" | "success" | "warning" | "danger";

/** 右键菜单单项（StateApi.shell().contextMenu.items）。 */
export type ContextMenuItem = {
  id: string;
  label: string;
  disabled: boolean;
  shortcut?: string;
  divider?: boolean;
  dividerBefore?: boolean;
  danger?: boolean;
  tone?: ContextMenuTone;
  icon?: string;
};

/** 右键菜单状态（StateApi.shell().contextMenu）。 */
export type ContextMenuState = {
  open: boolean;
  x: number;
  y: number;
  selected: number;
  items: ContextMenuItem[];
};

export type CropGuideMode =
  | "rule_of_thirds"
  | "grid"
  | "diagonal"
  | "triangle"
  | "golden_ratio"
  | "golden_spiral"
  | "aspect_ratios"
  | "off";

export type CropOverlayVisibility = "always" | "auto" | "never";

/** 裁切草稿与参考线状态（StateApi.shell().cropDraft）。 */
export type CropDraftState = {
  x: number;
  y: number;
  w: number;
  h: number;
  rotation: number;
  quarterTurns: number;
  flipH: boolean;
  flipV: boolean;
  aspectLocked: boolean;
  guide: CropGuideMode;
  guideOrientation: number;
  overlayVisible: CropOverlayVisibility;
  straighten: boolean;
};

/** 外观与行为设置摘要（StateApi.shell().settings）。 */
export type ShellSettingsState = {
  theme: "dark" | "light" | "system";
  density: "comfortable" | "compact";
  filterGuard: "lock" | "confirm";
  autoAdvanceAfterMark?: boolean;
  rememberBrowsePosition?: boolean;
  accentColor?: string;
  gridColumns?: number;
  stackMode?: "none" | "by_file_name" | "by_time";
  viewingBackground?: "follow_theme" | "black" | "charcoal" | "mid_gray" | "gray18";
  includeSubdirectories?: boolean;
  skipRawOnRemovable?: boolean;
  fontFamily?: string;
  detectionSource?: "yolo" | "focus";
  recognitionClassifierMode?: "auto" | "birds_only" | "all_species";
  recognitionClassifierModel?: string;
  recognitionCountry?: string;
  recognitionRegion?: string;
  tileDetection?: "auto" | "always" | "off";
  recognitionMaxSubjects?: number;
  recognitionReviewThreshold?: number;
  recognizerIdleUnloadMinutes?: number;
  appVersion?: string;
  logDir?: string;
  lastDirectory?: string | null;
};

export type MediaKindFilter = "all" | "image" | "video" | "audio";
export type QuickFilterMode = "all" | "pick" | "review" | "unrecognized";
export type StackMode = "none" | "by_file_name" | "by_time";
export type FocusPeakingMode = "off" | "details" | "edge";
export type FocusPeakingColor = "green" | "red" | "cyan";
export type FocusPeakingSensitivity = "low" | "medium" | "high";

/** 预览对焦峰值状态（对应 StateApi.shell().focusPeaking）。 */
export type FocusPeakingState = {
  mode: FocusPeakingMode;
  color: FocusPeakingColor;
  sensitivity: FocusPeakingSensitivity;
};

export const DEFAULT_FOCUS_PEAKING: FocusPeakingState = {
  mode: "off",
  color: "green",
  sensitivity: "medium",
};

export type Snapshot = {
  items: number;
  viewMode: string;
  selected: number;
  visible: number;
  revision: number;
  hasActiveFilter?: boolean;
  sortBy?: string;
  sortDirection?: string;
  columns?: number;
  lightsOut?: LightsOutMode;
  statusMessage?: string | null;
  tasks?: TaskItem[];
  /** 当前目录；未打开时为 null。 */
  currentDir?: string | null;
  /** 已生成缩略图的照片数。 */
  thumbCount?: number;
  /** 当前活动对话框；无对话框时为 null。 */
  activeDialog?: ActiveDialog | null;
  /** 右键菜单状态；关闭时为 null。 */
  contextMenu?: ContextMenuState | null;
  /** 是否处于裁切模式。 */
  cropMode?: boolean;
  /** 裁切草稿快照；非裁切模式时为 null。 */
  cropDraft?: CropDraftState | null;
  /** 当前外观与行为设置摘要。 */
  settings?: ShellSettingsState;
  /** 媒体类型筛选。 */
  mediaKind?: MediaKindFilter;
  /** 快捷筛选模式。 */
  quickFilter?: QuickFilterMode;
  /** 叠放模式。 */
  stackMode?: StackMode;
  /** 批处理是否允许忽略筛选安全锁作用全目录。 */
  batchIgnoreFilter?: boolean;
  /** 当前搜索关键词。 */
  searchQuery?: string;
  /** 是否存在可返回的浏览历史目录。 */
  canGoBack?: boolean;
  /** 是否可跳转到上级目录。 */
  canGoUp?: boolean;
  /** 是否显示主体识别框叠加层。 */
  showBbox?: boolean;
  /** 是否显示对焦点叠加层。 */
  showFocus?: boolean;
  /** 是否显示高光/阴影溢出警告。 */
  showClipping?: boolean;
  /** 预览对焦峰值状态（模式、颜色与灵敏度）。 */
  focusPeaking?: FocusPeakingState;
  /** 是否开启阴影提亮查看辅助。 */
  shadowBoost?: boolean;
  /** 当前目录是否位于可移动介质。 */
  removableDir?: boolean;
  /** 可移动介质是否跳过 RAW 文件。 */
  skipRawOnRemovable?: boolean;
  /** 是否处于双图对比模式。 */
  compareMode?: boolean;
  /** 最小评分筛选（0..5）。 */
  minRating?: number;
  /** 是否打开语义检索栏。 */
  semanticBarOpen?: boolean;
  /** 是否处于框选识别区域模式。 */
  regionSelectMode?: boolean;
  /** 是否正在执行框选识别。 */
  regionRecognizing?: boolean;
  /** 预览当前选中的主体索引（null 表示未选中）。 */
  selectedSubjectIndex?: number | null;
  /** 插件声明的预览画布标注框列表。 */
  pluginPreviewOverlays?: PluginPreviewOverlayItem[];
  /** 是否启用客户端自绘标题栏。 */
  clientTitleBar?: boolean;
  /** 当前按物种筛选的物种名（null 表示不筛选）。 */
  activeSpeciesFilter?: string | null;
  /** 当前目录未识别照片数量。 */
  unrecognizedCount?: number;
  /** 当前按地点筛选的地点名（null 表示不筛选）。 */
  activeLocationFilter?: string | null;
  /** 预览缩放倍率（与 Rust 双向同步）。 */
  previewZoom?: number;
  /** 预览平移偏移（与 Rust 双向同步）。 */
  previewPan?: [number, number];
  /** 待确认的插件回收站请求。 */
  pendingPluginTrash?: { pluginId: string; pluginName: string; paths: string[] } | null;
  /** 当前选中照片的前 6 个文件名。 */
  selectedFilenames?: string[];
  /** 当前照片是否存在活动降噪预览帧。 */
  hasDenoisedPreview?: boolean;
  /** 是否正在后台执行降噪任务。 */
  denoising?: boolean;
  /** 后台降噪进度（0..1）。 */
  denoiseProgress?: number | null;
};

const CROP_GUIDES: readonly CropGuideMode[] = [
  "rule_of_thirds",
  "grid",
  "diagonal",
  "triangle",
  "golden_ratio",
  "golden_spiral",
  "aspect_ratios",
  "off",
];

function finiteNum(v: unknown, fallback: number): number {
  return typeof v === "number" && Number.isFinite(v) ? v : fallback;
}

function normalizeFocusPeaking(raw: unknown): FocusPeakingState {
  if (raw == null || typeof raw !== "object") return { ...DEFAULT_FOCUS_PEAKING };
  const o = raw as Record<string, unknown>;
  const rawMode = typeof o.mode === "string" ? o.mode.toLowerCase() : "";
  const mode: FocusPeakingMode =
    rawMode === "details" || rawMode === "edge" || rawMode === "off" ? rawMode : "off";
  const rawColor = typeof o.color === "string" ? o.color.toLowerCase() : "";
  const color: FocusPeakingColor =
    rawColor === "green" || rawColor === "red" || rawColor === "cyan" ? rawColor : "green";
  const rawSens = typeof o.sensitivity === "string" ? o.sensitivity.toLowerCase() : "";
  const sensitivity: FocusPeakingSensitivity =
    rawSens === "low" || rawSens === "medium" || rawSens === "high" ? rawSens : "medium";
  return { mode, color, sensitivity };
}

function normalizePluginPreviewOverlays(raw: unknown): PluginPreviewOverlayItem[] {
  if (!Array.isArray(raw)) return [];
  const out: PluginPreviewOverlayItem[] = [];
  for (const entry of raw) {
    if (entry == null || typeof entry !== "object") continue;
    const o = entry as Record<string, unknown>;
    const rawBox = o.bbox;
    if (rawBox == null || typeof rawBox !== "object") continue;
    const b = rawBox as Record<string, unknown>;
    if (
      typeof b.x1 !== "number" ||
      typeof b.y1 !== "number" ||
      typeof b.x2 !== "number" ||
      typeof b.y2 !== "number" ||
      !Number.isFinite(b.x1) ||
      !Number.isFinite(b.y1) ||
      !Number.isFinite(b.x2) ||
      !Number.isFinite(b.y2)
    ) {
      continue;
    }
    const x1 = Math.min(1, Math.max(0, Math.min(b.x1, b.x2)));
    const x2 = Math.min(1, Math.max(0, Math.max(b.x1, b.x2)));
    const y1 = Math.min(1, Math.max(0, Math.min(b.y1, b.y2)));
    const y2 = Math.min(1, Math.max(0, Math.max(b.y1, b.y2)));
    if (x2 - x1 <= 1e-6 || y2 - y1 <= 1e-6) continue;
    out.push({
      bbox: { x1, y1, x2, y2 },
      label: typeof o.label === "string" && o.label.trim().length > 0 ? o.label.trim() : undefined,
      confidence: typeof o.confidence === "number" && Number.isFinite(o.confidence) ? o.confidence : null,
      clickableAction: typeof o.clickableAction === "string" && o.clickableAction.length > 0 ? o.clickableAction : null,
      pluginId: typeof o.pluginId === "string" && o.pluginId.length > 0 ? o.pluginId : undefined,
      slotId: typeof o.slotId === "string" && o.slotId.length > 0 ? o.slotId : undefined,
    });
  }
  return out;
}

function normalizeContextMenu(raw: unknown): ContextMenuState | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.open !== "boolean") return null;
  const rawItems = Array.isArray(obj.items) ? obj.items : [];
  const items: ContextMenuItem[] = [];
  for (const entry of rawItems) {
    if (entry == null || typeof entry !== "object") continue;
    const row = entry as Record<string, unknown>;
    if (typeof row.id !== "string" || typeof row.label !== "string") continue;
    const rawTone = row.tone;
    const tone: ContextMenuTone | undefined =
      rawTone === "default" ||
      rawTone === "primary" ||
      rawTone === "success" ||
      rawTone === "warning" ||
      rawTone === "danger"
        ? rawTone
        : undefined;
    items.push({
      id: row.id,
      label: row.label,
      disabled: row.disabled === true,
      shortcut: typeof row.shortcut === "string" && row.shortcut.length > 0 ? row.shortcut : undefined,
      divider: row.divider === true || row.kind === "divider" || row.id.startsWith("---"),
      dividerBefore: row.dividerBefore === true,
      danger: row.danger === true || row.id === "move_to_trash" || row.id === "delete" || row.id === "trash",
      tone,
      icon: typeof row.icon === "string" && row.icon.length > 0 ? row.icon : undefined,
    });
  }
  const selected = Math.max(0, Math.floor(finiteNum(obj.selected, 0)));
  return {
    open: obj.open,
    x: finiteNum(obj.x, 0),
    y: finiteNum(obj.y, 0),
    selected,
    items,
  };
}

function normalizeCropDraft(raw: unknown): CropDraftState | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const guide =
    typeof obj.guide === "string" && (CROP_GUIDES as readonly string[]).includes(obj.guide)
      ? (obj.guide as CropGuideMode)
      : "rule_of_thirds";
  const overlayVisible: CropOverlayVisibility =
    obj.overlayVisible === "always" || obj.overlayVisible === "auto" || obj.overlayVisible === "never"
      ? obj.overlayVisible
      : "auto";
  return {
    x: finiteNum(obj.x, 0),
    y: finiteNum(obj.y, 0),
    w: finiteNum(obj.w, 1),
    h: finiteNum(obj.h, 1),
    rotation: finiteNum(obj.rotation, 0),
    quarterTurns: Math.max(0, Math.floor(finiteNum(obj.quarterTurns, 0))),
    flipH: obj.flipH === true,
    flipV: obj.flipV === true,
    aspectLocked: obj.aspectLocked === true,
    guide,
    guideOrientation: Math.max(0, Math.floor(finiteNum(obj.guideOrientation, 0))),
    overlayVisible,
    straighten: obj.straighten === true,
  };
}

export type ClassifierModelOption = {
  id: string;
  name: string;
  scopeLabel?: string;
  installed?: boolean;
  enabled?: boolean;
  sizeLabel?: string;
};

export const DEFAULT_CLASSIFIER_MODELS: readonly ClassifierModelOption[] = [
  { id: "auto", name: "自动优选", scopeLabel: "智能优选", installed: true, enabled: true },
  { id: "pitta.classifier.birdtrace", name: "BirdTrace", scopeLabel: "鸟类", installed: true, enabled: true },
  { id: "pitta.classifier.bioclip25", name: "BioCLIP 2.5", scopeLabel: "全物种", installed: true, enabled: true },
];

export function classifierModelForLegacyMode(mode: string | null | undefined): string {
  if (mode === "birds_only") return "pitta.classifier.birdtrace";
  if (mode === "all_species") return "pitta.classifier.bioclip25";
  return "auto";
}

export function legacyModeForClassifierModel(modelId: string | null | undefined): "auto" | "birds_only" | "all_species" {
  if (modelId === "pitta.classifier.birdtrace") return "birds_only";
  if (modelId === "pitta.classifier.bioclip25") return "all_species";
  return "auto";
}

export function normalizeClassifierModels(raw: unknown): ClassifierModelOption[] {
  if (!Array.isArray(raw)) return [...DEFAULT_CLASSIFIER_MODELS];
  const out: ClassifierModelOption[] = [];
  const seen = new Set<string>();
  for (const entry of raw) {
    if (entry == null || typeof entry !== "object") continue;
    const o = entry as Record<string, unknown>;
    const id = typeof o.id === "string" ? o.id.trim() : "";
    const name = typeof o.name === "string" ? o.name.trim() : "";
    if (!id || !name || seen.has(id)) continue;
    seen.add(id);
    out.push({
      id,
      name,
      scopeLabel: typeof o.scopeLabel === "string" && o.scopeLabel.trim().length > 0 ? o.scopeLabel.trim() : undefined,
      installed: typeof o.installed === "boolean" ? o.installed : undefined,
      enabled: typeof o.enabled === "boolean" ? o.enabled : undefined,
      sizeLabel: typeof o.sizeLabel === "string" && o.sizeLabel.trim().length > 0 ? o.sizeLabel.trim() : undefined,
    });
  }
  return out.length > 0 ? out : [...DEFAULT_CLASSIFIER_MODELS];
}

export function resolveSelectedClassifierModel(
  recSelected?: unknown,
  settingsModel?: unknown,
  settingsMode?: unknown,
): string {
  const recId = typeof recSelected === "string" && recSelected.trim().length > 0 ? recSelected.trim() : null;
  const setModelId = typeof settingsModel === "string" && settingsModel.trim().length > 0 ? settingsModel.trim() : null;
  const legacyMapped =
    typeof settingsMode === "string" && settingsMode !== "auto" ? classifierModelForLegacyMode(settingsMode) : null;
  const snapEffective = setModelId && setModelId !== "auto" ? setModelId : (legacyMapped ?? setModelId);
  if (recId != null && recId !== "auto") return recId;
  if (snapEffective != null && snapEffective !== "auto") return snapEffective;
  return recId ?? snapEffective ?? "auto";
}

export function readClassifierModelCatalog(
  snap?: Snapshot | null,
  onAsync?: (res: { models: ClassifierModelOption[]; selectedModel: string }) => void,
): { models: ClassifierModelOption[]; selectedModel: string } {
  const fallbackSelected = () =>
    resolveSelectedClassifierModel(null, snap?.settings?.recognitionClassifierModel, snap?.settings?.recognitionClassifierMode);
  try {
    const fn = (PluginApi as unknown as { recognitionState?: () => unknown }).recognitionState;
    if (typeof fn === "function") {
      const raw = fn();
      if (raw != null && (typeof raw === "object" || typeof raw === "function") && typeof (raw as { then?: unknown }).then === "function") {
        if (onAsync) {
          Promise.resolve(raw).then(
            (resolved) => {
              const o = resolved != null && typeof resolved === "object" ? (resolved as Record<string, unknown>) : null;
              onAsync({
                models: normalizeClassifierModels(o?.classifierModels),
                selectedModel: resolveSelectedClassifierModel(
                  o?.selectedClassifierModel,
                  snap?.settings?.recognitionClassifierModel,
                  snap?.settings?.recognitionClassifierMode,
                ),
              });
            },
            () => {},
          );
        }
        return { models: [...DEFAULT_CLASSIFIER_MODELS], selectedModel: fallbackSelected() };
      }
      if (raw != null && typeof raw === "object") {
        const o = raw as Record<string, unknown>;
        return {
          models: normalizeClassifierModels(o.classifierModels),
          selectedModel: resolveSelectedClassifierModel(
            o.selectedClassifierModel,
            snap?.settings?.recognitionClassifierModel,
            snap?.settings?.recognitionClassifierMode,
          ),
        };
      }
    }
  } catch {
    // 忽略桥未挂载或异常，回退默认列表
  }
  return { models: [...DEFAULT_CLASSIFIER_MODELS], selectedModel: fallbackSelected() };
}

function normalizeSettings(raw: unknown): ShellSettingsState | undefined {
  if (raw == null || typeof raw !== "object") return undefined;
  const obj = raw as Record<string, unknown>;
  const theme: ShellSettingsState["theme"] =
    obj.theme === "dark" || obj.theme === "light" || obj.theme === "system" ? obj.theme : "dark";
  const density: ShellSettingsState["density"] =
    obj.density === "comfortable" || obj.density === "compact" ? obj.density : "comfortable";
  const filterGuard: ShellSettingsState["filterGuard"] =
    obj.filterGuard === "lock" || obj.filterGuard === "confirm" ? obj.filterGuard : "lock";
  const stackMode: ShellSettingsState["stackMode"] =
    obj.stackMode === "none" || obj.stackMode === "by_file_name" || obj.stackMode === "by_time"
      ? obj.stackMode
      : "none";
  const viewingBackground: ShellSettingsState["viewingBackground"] =
    obj.viewingBackground === "follow_theme" ||
    obj.viewingBackground === "black" ||
    obj.viewingBackground === "charcoal" ||
    obj.viewingBackground === "mid_gray" ||
    obj.viewingBackground === "gray18"
      ? obj.viewingBackground
      : "follow_theme";
  const detectionSource: ShellSettingsState["detectionSource"] =
    obj.detectionSource === "focus" ? "focus" : "yolo";
  const recognitionClassifierMode: ShellSettingsState["recognitionClassifierMode"] =
    obj.recognitionClassifierMode === "birds_only" || obj.recognitionClassifierMode === "all_species"
      ? obj.recognitionClassifierMode
      : "auto";
  const rawModel = typeof obj.recognitionClassifierModel === "string" ? obj.recognitionClassifierModel.trim() : "";
  const recognitionClassifierModel =
    rawModel.length > 0 && (rawModel !== "auto" || recognitionClassifierMode === "auto")
      ? rawModel
      : classifierModelForLegacyMode(recognitionClassifierMode);
  const tileDetection: ShellSettingsState["tileDetection"] =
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
    gridColumns: Math.max(2, Math.min(6, Math.round(finiteNum(obj.gridColumns, 4)))),
    stackMode,
    viewingBackground,
    includeSubdirectories: obj.includeSubdirectories === true,
    skipRawOnRemovable: obj.skipRawOnRemovable !== false,
    fontFamily: typeof obj.fontFamily === "string" && obj.fontFamily.length > 0 ? obj.fontFamily : "Noto Sans SC",
    detectionSource,
    recognitionClassifierMode,
    recognitionClassifierModel,
    recognitionCountry: typeof obj.recognitionCountry === "string" && obj.recognitionCountry.length > 0 ? obj.recognitionCountry : "CN",
    recognitionRegion: typeof obj.recognitionRegion === "string" ? obj.recognitionRegion : "",
    tileDetection,
    recognitionMaxSubjects: Math.max(1, Math.min(64, Math.round(finiteNum(obj.recognitionMaxSubjects, 8)))),
    recognitionReviewThreshold: Math.max(0, Math.min(100, finiteNum(obj.recognitionReviewThreshold, 50))),
    recognizerIdleUnloadMinutes: Math.max(0, Math.min(240, Math.round(finiteNum(obj.recognizerIdleUnloadMinutes, 0)))),
    appVersion: typeof obj.appVersion === "string" ? obj.appVersion : "",
    logDir: typeof obj.logDir === "string" ? obj.logDir : "",
    lastDirectory: typeof obj.lastDirectory === "string" && obj.lastDirectory.length > 0 ? obj.lastDirectory : null,
  };
}

/** 活动任务数：tasks 为 StateApi.shell() 的 active 列表。 */
export function activeTaskCount(snapshot: Snapshot): number {
  return Array.isArray(snapshot.tasks) ? snapshot.tasks.length : 0;
}

export const RIGHT_PANELS: { id: RightPanel; label: string }[] = [
  { id: "info", label: "信息" },
  { id: "adjust", label: "调整" },
  { id: "denoise", label: "降噪" },
  { id: "save", label: "保存" },
  { id: "review", label: "校核" },
];

/** 规范化右栏面板标识，未知值回落到 info。 */
export function normalizeRightPanel(raw: unknown): RightPanel {
  return raw === "info" || raw === "adjust" || raw === "denoise" || raw === "save" || raw === "review"
    ? raw
    : "info";
}

export const DEFAULT_SNAPSHOT: Snapshot = { items: 0, viewMode: "grid", selected: 0, visible: 0, revision: 0 };

/** 规范化 StateApi.shell() 的原始 JSON；StateApi.snapshot() 的字段作为计数回落。 */
export function normalizeShell(raw: Partial<Record<string, unknown>> | null | undefined): Snapshot {
  const base = { ...DEFAULT_SNAPSHOT };
  if (raw == null) return base;
  const num = (v: unknown, fallback: number) => (typeof v === "number" && Number.isFinite(v) ? v : fallback);
  const str = (v: unknown, fallback: string) => (typeof v === "string" ? v : fallback);
  const rawTasks = raw.tasks;
  const taskList = Array.isArray(rawTasks)
    ? (rawTasks as TaskItem[])
    : rawTasks != null && Array.isArray((rawTasks as { active?: unknown }).active)
      ? ((rawTasks as { active: TaskItem[] }).active)
      : [];
  const lightsOut = raw.lightsOut === "dim" || raw.lightsOut === "blackout" || raw.lightsOut === "off" ? raw.lightsOut : "off";
  const rawDialog = raw.activeDialog;
  const activeDialog: ActiveDialog | null =
    rawDialog != null && typeof rawDialog === "object" && typeof (rawDialog as { kind?: unknown }).kind === "string"
      ? {
          kind: (rawDialog as { kind: string }).kind,
          op: typeof (rawDialog as { op?: unknown }).op === "string" ? (rawDialog as { op: string }).op : undefined,
          pluginId: typeof (rawDialog as { pluginId?: unknown }).pluginId === "string" ? (rawDialog as { pluginId: string }).pluginId : undefined,
          slotId: typeof (rawDialog as { slotId?: unknown }).slotId === "string" ? (rawDialog as { slotId: string }).slotId : undefined,
        }
      : null;
  const mediaKind: MediaKindFilter =
    raw.mediaKind === "image" || raw.mediaKind === "video" || raw.mediaKind === "audio" || raw.mediaKind === "all"
      ? raw.mediaKind
      : "all";
  const quickFilter: QuickFilterMode =
    raw.quickFilter === "pick" || raw.quickFilter === "review" || raw.quickFilter === "unrecognized" || raw.quickFilter === "all"
      ? raw.quickFilter
      : "all";
  const stackMode: StackMode =
    raw.stackMode === "by_file_name" || raw.stackMode === "by_time" || raw.stackMode === "none"
      ? raw.stackMode
      : "none";
  return {
    ...base,
    items: num(raw.photoCount, num(raw.items, base.items)),
    viewMode: str(raw.viewMode, base.viewMode),
    selected: num(raw.selectedCount, num(raw.selected, base.selected)),
    unrecognizedCount: num(raw.unrecognizedCount, 0),
    visible: num(raw.visible, base.visible),
    revision: num(raw.revision, base.revision),
    hasActiveFilter: raw.hasActiveFilter === true,
    sortBy: typeof raw.sortBy === "string" ? raw.sortBy : undefined,
    sortDirection: typeof raw.sortDirection === "string" ? raw.sortDirection : undefined,
    columns: typeof raw.gridColumns === "number" ? raw.gridColumns : typeof raw.columns === "number" ? raw.columns : 4,
    lightsOut,
    statusMessage: typeof raw.statusMessage === "string" ? raw.statusMessage : null,
    tasks: taskList,
    currentDir: typeof raw.currentDir === "string" ? raw.currentDir : null,
    thumbCount: num(raw.thumbCount, 0),
    activeDialog,
    contextMenu: normalizeContextMenu(raw.contextMenu),
    cropMode: raw.cropMode === true,
    cropDraft: normalizeCropDraft(raw.cropDraft),
    settings: normalizeSettings(raw.settings),
    mediaKind,
    quickFilter,
    stackMode,
    batchIgnoreFilter: raw.batchIgnoreFilter === true,
    searchQuery: typeof raw.searchQuery === "string" ? raw.searchQuery : "",
    canGoBack: raw.canGoBack === true,
    canGoUp: raw.canGoUp === true,
    showBbox: raw.showBbox === true,
    showFocus: raw.showFocus === true,
    showClipping: raw.showClipping === true,
    focusPeaking: normalizeFocusPeaking(raw.focusPeaking),
    shadowBoost: raw.shadowBoost === true,
    removableDir: raw.removableDir === true,
    skipRawOnRemovable: raw.skipRawOnRemovable === true,
    compareMode: raw.compareMode === true,
    minRating: Math.max(0, Math.min(5, Math.floor(num(raw.minRating, 0)))),
    semanticBarOpen: raw.semanticBarOpen === true,
    regionSelectMode: raw.regionSelectMode === true,
    regionRecognizing: raw.regionRecognizing === true,
    selectedSubjectIndex:
      typeof raw.selectedSubjectIndex === "number" && Number.isFinite(raw.selectedSubjectIndex)
        ? Math.floor(raw.selectedSubjectIndex)
        : null,
    pluginPreviewOverlays: normalizePluginPreviewOverlays(raw.pluginPreviewOverlays),
    clientTitleBar: raw.clientTitleBar === true,
    activeSpeciesFilter:
      typeof raw.activeSpeciesFilter === "string" && raw.activeSpeciesFilter.length > 0
        ? raw.activeSpeciesFilter
        : null,
    activeLocationFilter:
      typeof raw.activeLocationFilter === "string" && raw.activeLocationFilter.length > 0
        ? raw.activeLocationFilter
        : null,
    previewZoom: typeof raw.previewZoom === "number" && Number.isFinite(raw.previewZoom) ? raw.previewZoom : undefined,
    previewPan:
      Array.isArray(raw.previewPan) &&
      raw.previewPan.length >= 2 &&
      typeof raw.previewPan[0] === "number" &&
      typeof raw.previewPan[1] === "number"
        ? [raw.previewPan[0], raw.previewPan[1]]
        : undefined,
    pendingPluginTrash:
      raw.pendingPluginTrash != null &&
      typeof raw.pendingPluginTrash === "object" &&
      typeof (raw.pendingPluginTrash as { pluginId?: unknown }).pluginId === "string" &&
      Array.isArray((raw.pendingPluginTrash as { paths?: unknown }).paths)
        ? {
            pluginId: (raw.pendingPluginTrash as { pluginId: string }).pluginId,
            pluginName:
              typeof (raw.pendingPluginTrash as { pluginName?: unknown }).pluginName === "string"
                ? (raw.pendingPluginTrash as { pluginName: string }).pluginName
                : (raw.pendingPluginTrash as { pluginId: string }).pluginId,
            paths: ((raw.pendingPluginTrash as { paths: unknown[] }).paths).filter(
              (p): p is string => typeof p === "string",
            ),
          }
        : null,
    selectedFilenames: Array.isArray(raw.selectedFilenames)
      ? (raw.selectedFilenames as unknown[]).filter((p): p is string => typeof p === "string")
      : [],
    hasDenoisedPreview: raw.hasDenoisedPreview === true,
    denoising: raw.denoising === true,
    denoiseProgress:
      typeof raw.denoiseProgress === "number" && Number.isFinite(raw.denoiseProgress)
        ? Math.max(0, Math.min(1, raw.denoiseProgress))
        : null,
  };
}

/** 规范化为默认快照；接受 snapshot() 或 shell() 形状。 */
export function normalizeSnapshot(raw: Partial<Snapshot> | null | undefined): Snapshot {
  return normalizeShell(raw as Partial<Record<string, unknown>> | null | undefined);
}

/** 合并 snapshot() 的计数与 shell() 的壳体字段：shell 优先，缺失用 snapshot。 */
export function mergeSnapshots(base: Snapshot, shell: Partial<Record<string, unknown>> | null | undefined): Snapshot {
  const merged = normalizeShell(shell);
  const count = (a: number, b: number) => (a > 0 || b === 0 ? a : b);
  return {
    ...merged,
    items: merged.items > 0 || base.items === 0 ? merged.items : base.items,
    selected: merged.selected > 0 || base.selected === 0 ? merged.selected : base.selected,
    visible: merged.visible > 0 || base.visible === 0 ? merged.visible : base.visible,
    revision: Math.max(merged.revision, base.revision),
    viewMode: merged.viewMode !== "grid" || base.viewMode === "grid" ? merged.viewMode : base.viewMode,
  };
}

/** 视图模式名转 ViewMode，未知值回落到 grid。 */
export function viewModeOf(name: string): ViewMode {
  return name === "preview" || name === "slideshow" ? name : "grid";
}

/** 停靠布局偏好：左 200、右 268、底 200 默认收起；由应用持有并经 Storage 持久化。 */
export type ShellLayoutPrefs = {
  leftWidth: number;
  rightWidth: number;
  leftOpen: boolean;
  rightOpen: boolean;
  bottomOpen: boolean;
  bottomHeight: number;
  rightPanel?: RightPanel;
};

export const LAYOUT_STORAGE_KEY = "pitta.shell.layout";

export function defaultLayoutPrefs(): ShellLayoutPrefs {
  return {
    leftWidth: SHELL_SIZE.leftDock,
    rightWidth: SHELL_SIZE.rightDock,
    leftOpen: true,
    rightOpen: true,
    bottomOpen: false,
    bottomHeight: SHELL_SIZE.bottomDock,
  };
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v));
}

/** 把外部 JSON 归一成布局偏好，越界尺寸钳回各自区间。 */
export function sanitizeLayoutPrefs(raw: Partial<ShellLayoutPrefs> | null | undefined): ShellLayoutPrefs {
  const def = defaultLayoutPrefs();
  if (raw == null) return def;
  return {
    leftWidth: clamp(typeof raw.leftWidth === "number" ? raw.leftWidth : def.leftWidth, 200, 480),
    rightWidth: clamp(typeof raw.rightWidth === "number" ? raw.rightWidth : def.rightWidth, 240, 480),
    leftOpen: raw.leftOpen ?? def.leftOpen,
    rightOpen: raw.rightOpen ?? def.rightOpen,
    bottomOpen: raw.bottomOpen ?? def.bottomOpen,
    bottomHeight: clamp(typeof raw.bottomHeight === "number" ? raw.bottomHeight : def.bottomHeight, 160, 320),
    ...(raw.rightPanel !== undefined ? { rightPanel: normalizeRightPanel(raw.rightPanel) } : {}),
  };
}

/** 解析持久化的布局 JSON。 */
export function parseLayoutPrefs(raw: string | null | undefined): ShellLayoutPrefs {
  if (!raw) return defaultLayoutPrefs();
  try {
    return sanitizeLayoutPrefs(JSON.parse(raw) as Partial<ShellLayoutPrefs>);
  } catch {
    return defaultLayoutPrefs();
  }
}

export const LEFT_PANEL_KEY = "left-explorer";
export const RIGHT_PANEL_KEY = "info";
export const BOTTOM_PANEL_KEY = "console";
export const CENTER_VIEW_KEY = "grid";

/** 从布局偏好生成受控 DockAreaLayout：中心为工作区，左/右/底各一个停靠区。 */
export function layoutFromPrefs(prefs: ShellLayoutPrefs): DockAreaLayout {
  return {
    center: { type: "tabs", panels: [CENTER_VIEW_KEY], activeIndex: 0 },
    left: { layout: { type: "tabs", panels: [LEFT_PANEL_KEY], activeIndex: 0 }, size: prefs.leftWidth, open: prefs.leftOpen, collapsible: false },
    right: { layout: { type: "tabs", panels: [RIGHT_PANEL_KEY], activeIndex: 0 }, size: prefs.rightWidth, open: prefs.rightOpen, collapsible: false },
    bottom: { layout: { type: "tabs", panels: [BOTTOM_PANEL_KEY], activeIndex: 0 }, size: prefs.bottomHeight, open: prefs.bottomOpen, collapsible: false },
  };
}

/** 停靠事件回传到布局偏好：记录宽度与开合，便于持久化。 */
export function prefsFromLayout(layout: DockAreaLayout, prev: ShellLayoutPrefs): ShellLayoutPrefs {
  const next = { ...prev };
  if (layout.left) {
    next.leftOpen = layout.left.open !== false;
    if (typeof layout.left.size === "number") next.leftWidth = clamp(layout.left.size, 200, 480);
  }
  if (layout.right) {
    next.rightOpen = layout.right.open !== false;
    if (typeof layout.right.size === "number") next.rightWidth = clamp(layout.right.size, 240, 480);
  }
  if (layout.bottom) {
    next.bottomOpen = layout.bottom.open === true;
    if (typeof layout.bottom.size === "number") next.bottomHeight = clamp(layout.bottom.size, 160, 320);
  }
  return next;
}

/** 快速识图交互状态（由 shellUi.quickIdentify 持有）。 */
export type QuickIdentifyUiState = {
  open: boolean;
  imagePath: string | null;
  imageDataUri: string | null;
  annotatedDataUri: string | null;
  displayName: string | null;
  imageWidth: number | null;
  imageHeight: number | null;
  selectedSubjectIndex: number;
  showBbox: boolean;
  zoom: number;
  centerRequest: number;
  pickFileRequest: number;
  pasteRequest: number;
  status: string;
  busy: boolean;
  lastResult: unknown | null;
};

export function defaultQuickIdentifyState(): QuickIdentifyUiState {
  return {
    open: false,
    imagePath: null,
    imageDataUri: null,
    annotatedDataUri: null,
    displayName: null,
    imageWidth: null,
    imageHeight: null,
    selectedSubjectIndex: 0,
    showBbox: true,
    zoom: 1,
    centerRequest: 0,
    pickFileRequest: 0,
    pasteRequest: 0,
    status: "",
    busy: false,
    lastResult: null,
  };
}

/** 导入预览网格项。 */
export type ImportGridItem = {
  path: string;
  name: string;
  thumb?: string | null;
  isVideo?: boolean;
  format?: string | null;
  size?: number | null;
  dateTaken?: string | null;
  dateBucket?: string | null;
  pairedRawPath?: string | null;
  hasXmp?: boolean;
  isDuplicate?: boolean;
  duplicateReason?: string | null;
};

/** 导入源预览网格状态（由 shellUi.importGrid 持有）。 */
export type ImportGridUiState = {
  previewOpen: boolean;
  items: ImportGridItem[];
  selectedPaths: string[];
  focusIndex: number;
  anchorIndex?: number | null;
  columns: number;
  submitRequest: number;
};

export function defaultImportGridState(): ImportGridUiState {
  return {
    previewOpen: false,
    items: [],
    selectedPaths: [],
    focusIndex: 0,
    anchorIndex: null,
    columns: 4,
    submitRequest: 0,
  };
}

/** 归一化主体检测框（0..1 区间）。 */
export type SubjectBbox = {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
};

/** 插件预览标注叠加框（对应 StateApi.shell().pluginPreviewOverlays 项）。 */
export type PluginPreviewOverlayItem = {
  bbox: SubjectBbox;
  label?: string;
  confidence?: number | null;
  clickableAction?: string | null;
  pluginId?: string;
  slotId?: string;
};

/** 观鸟统计与核验样本照片（StateApi.birding* 契约）。 */
export type BirdingPhotoSample = {
  photoKey: string;
  path: string;
  thumbPath: string | null;
  date: string | null;
  place: string | null;
  confidence: number | null;
  itemIndex: number | null;
};

/** 待核验新鸟种卡片（StateApi.birdingPending().pending 项）。 */
export type BirdingPendingCard = {
  speciesKey: string;
  name: string;
  latinName: string | null;
  enName: string | null;
  family: string | null;
  protection: string | null;
  photoCount: number;
  days: number;
  firstDate: string | null;
  lastDate: string | null;
  confidence: number | null;
  places: string[];
  mainSample: BirdingPhotoSample | null;
  extraSamples: BirdingPhotoSample[];
  samples: BirdingPhotoSample[];
};

/** 已排除待恢复物种项（StateApi.birdingPending().rejected 项）。 */
export type BirdingRejectedItem = {
  speciesKey: string;
  name: string;
  latinName: string | null;
  photoCount: number;
  firstDate: string | null;
  lastDate: string | null;
  rejectedAt: string;
  mainSample: BirdingPhotoSample | null;
};

/** 已确认生涯鸟种项（StateApi.birdingConfirmed / Overview / Regions 共用）。 */
export type BirdingConfirmedItem = {
  speciesKey: string;
  name: string;
  latinName: string | null;
  enName: string | null;
  order?: string | null;
  family: string | null;
  taxonOrder?: number | null;
  protection: string | null;
  photoCount: number;
  importedCount: number;
  recordCount: number;
  days: number;
  firstDate: string | null;
  lastDate: string | null;
  places: string[];
  mainSample: BirdingPhotoSample | null;
};

/** 总览统计（StateApi.birdingOverview() 返回体）。 */
export type BirdingOverview = {
  confirmedSpeciesCount: number;
  pendingSpeciesCount: number;
  rejectedSpeciesCount: number;
  thisYearNewSpeciesCount: number;
  currentYear: number;
  totalDays: number;
  totalPlaces: number;
  totalPhotos: number;
  protectedSpeciesCount: number;
  class1Count: number;
  class2Count: number;
  availableYears: number[];
  recentSpecies: BirdingConfirmedItem[];
};

/** 待核验新鸟种查询返回体（StateApi.birdingPending()）。 */
export type BirdingPendingResponse = {
  pendingCount: number;
  rejectedCount: number;
  pending: BirdingPendingCard[];
  rejected: BirdingRejectedItem[];
};

/** 已确认生涯鸟种查询返回体（StateApi.birdingConfirmed()）。 */
export type BirdingConfirmedResponse = {
  total: number;
  species: BirdingConfirmedItem[];
};

/** 单物种按日期+地点聚合的观鸟记录项。 */
export type BirdingSpeciesRecord = {
  speciesKey: string;
  day: string;
  place: string;
  province: string | null;
  country: string | null;
  photoCount: number;
  importedCount: number;
  maxConfidence: number | null;
  samples: BirdingPhotoSample[];
};

/** 单物种记录级纠偏条目。 */
export type BirdingRecordOverride = {
  speciesKey: string;
  day: string;
  place: string;
  action: "excluded" | "reassigned";
  targetSpeciesKey: string | null;
  targetDisplay: string | null;
  updatedAt: string;
};

/** 单物种详情（StateApi.birdingSpeciesDetail(speciesKey)）。 */
export type BirdingSpeciesDetail = {
  found: boolean;
  speciesKey: string;
  name: string;
  latinName: string | null;
  enName: string | null;
  family: string | null;
  protection: string | null;
  photoCount: number;
  importedCount: number;
  days: number;
  firstDate: string | null;
  lastDate: string | null;
  records: BirdingSpeciesRecord[];
  overrides: BirdingRecordOverride[];
};

/** 时间维度月度新增个人新种条目。 */
export type BirdingTimelineSpecies = {
  speciesKey: string;
  name: string;
  latinName: string | null;
  protection: string | null;
  firstDate: string | null;
  place: string | null;
  photoCount: number;
  mainSample: BirdingPhotoSample | null;
};

/** 时间维度单月桶（1..12）。 */
export type BirdingTimelineMonth = {
  month: number;
  newSpeciesCount: number;
  species: BirdingTimelineSpecies[];
};

/** 时间统计返回体（StateApi.birdingTimeline(year)）。 */
export type BirdingTimelineResponse = {
  year: number;
  availableYears: number[];
  yearTotalNewSpecies: number;
  months: BirdingTimelineMonth[];
};

/** 地区维度省份项。 */
export type BirdingRegionProvince = {
  province: string;
  country: string;
  speciesCount: number;
  photoCount: number;
  recordCount: number;
  places: string[];
};

/** 地区维度国家项。 */
export type BirdingRegionCountry = {
  country: string;
  speciesCount: number;
  photoCount: number;
  recordCount: number;
  provinces: BirdingRegionProvince[];
};

/** 地区统计返回体（StateApi.birdingRegions(country, province)）。 */
export type BirdingRegionsResponse = {
  countries: BirdingRegionCountry[];
  selectedCountry: string | null;
  selectedProvince: string | null;
  species: BirdingConfirmedItem[];
};

/** 物种级核验决策请求。 */
export type BirdingDecideSpeciesRequest =
  | { action: "accept" | "reject" | "unreject"; speciesKey: string }
  | { action: "reassign"; speciesKey: string; targetSpecies: string; targetLatin?: string };

/** 物种级核验决策返回。 */
export type BirdingDecisionResult = {
  ok: boolean;
  action?: string;
  speciesKey?: string;
  affectedPhotos?: number;
  revision?: number;
  error?: string;
};

/** 记录级纠偏请求。 */
export type BirdingOverrideRecordRequest =
  | { action: "exclude" | "clear"; speciesKey: string; day: string; place: string }
  | { action: "reassign"; speciesKey: string; day: string; place: string; targetSpecies: string; targetLatin?: string };

/** 记录级纠偏返回。 */
export type BirdingOverrideResult = {
  ok: boolean;
  action?: string;
  speciesKey?: string;
  day?: string;
  place?: string;
  affectedPhotos?: number;
  revision?: number;
  error?: string;
};

/** 鸟名速查命名体系。 */
export type BirdTaxonomySystem = "default" | "avilist2025" | "clements" | "birdlife" | "scientific";

/** 鸟名速查词典条目（StateApi.birdLookupSearch / birdLookupDetail）。 */
export type BirdLookupItem = {
  speciesKey: string;
  cnName: string;
  enName: string;
  displayName: string;
  scientificName: string;
  pinyin: string;
  pinyinInitials: string;
  ebirdCode6: string;
  bandingCode4: string;
  orderName: string;
  familyName: string;
  protection: string | null;
  iucn: string | null;
  summary: string;
};

/** 鸟名速查检索返回体。 */
export type BirdLookupSearchResponse = {
  query: string;
  taxonomy: BirdTaxonomySystem;
  total: number;
  items: BirdLookupItem[];
};

/** 鸟名速查详情返回体。 */
export type BirdLookupDetailResponse = {
  found: boolean;
  item: BirdLookupItem | null;
};

/** 离线 HTML 行程报告导出请求。 */
export type BirdingHtmlReportRequest = {
  outputPath?: string;
  title?: string;
  scope?: "current_dir" | "selected" | "confirmed";
  maxPhotoEdge?: number;
  fuzzSensitive?: boolean;
};

/** 离线 HTML 行程报告导出结果。 */
export type BirdingHtmlReportResult = {
  ok: boolean;
  path?: string;
  speciesCount?: number;
  photoCount?: number;
  bytes?: number;
  error?: string;
};

/** 批量赋位置目标范围。 */
export type BatchAssignLocationScope = "missing_gps" | "selected" | "all";

/** 批量赋位置请求（StateApi.batchAssignLocation）。 */
export type BatchAssignLocationRequest = {
  scope?: BatchAssignLocationScope;
  lat: number;
  lng: number;
  locationName?: string;
};

/** 批量赋位置结果。 */
export type BatchAssignLocationResult = {
  ok: boolean;
  updated: number;
  lat: number;
  lng: number;
  locationName: string | null;
  error?: string;
};

/** GPX 轨迹导入请求（StateApi.importGpxTrack）。 */
export type ImportGpxTrackRequest = {
  gpxPath: string;
  onlyMissingGps?: boolean;
  maxGapSecs?: number;
  tzOffsetMinutes?: number;
};

/** GPX 轨迹导入结果。 */
export type ImportGpxTrackResult = {
  ok: boolean;
  trackPoints: number;
  matched: number;
  skippedExisting: number;
  unmatched: number;
  error?: string;
};

/** 记录中心 XLSX 导出请求（StateApi.exportRecordsXlsx）。 */
export type ExportRecordsXlsxRequest = {
  destPath: string;
  scope?: "all" | "confirmed" | "located";
  fuzzSensitive?: boolean;
};

/** 记录中心 XLSX 导出结果。 */
export type ExportRecordsXlsxResult = {
  ok: boolean;
  destPath?: string;
  rows: number;
  error?: string;
};

/** 平台配图代表照打包请求（StateApi.exportRepresentativeMediaPack）。 */
export type ExportRepresentativeMediaPackRequest = {
  destDir: string;
  maxImageEdge?: number;
  jpegQuality?: number;
  fuzzSensitive?: boolean;
};

/** 平台配图代表照打包结果。 */
export type ExportRepresentativeMediaPackResult = {
  ok: boolean;
  destDir?: string;
  exportedFiles: number;
  speciesCount: number;
  error?: string;
};

function cleanNullablePath(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const trimmed = stripExtendedWindowsPrefix(v.trim());
  return trimmed.length > 0 ? trimmed : null;
}

function cleanStr(v: unknown): string {
  return typeof v === "string" ? v.trim() : "";
}

function cleanNullableStr(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const s = v.trim();
  return s.length > 0 ? s : null;
}

function cleanNonNegInt(v: unknown, fallback = 0): number {
  return typeof v === "number" && Number.isFinite(v) && v >= 0 ? Math.floor(v) : fallback;
}

function cleanNullableConfidence(v: unknown): number | null {
  if (typeof v !== "number" || !Number.isFinite(v) || v < 0) return null;
  if (v <= 1) return Math.round(Math.max(0, Math.min(100, v * 100)));
  return Math.round(Math.max(0, Math.min(100, v)));
}

function cleanStringList(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string") continue;
    const s = item.trim();
    if (s.length > 0 && !out.includes(s)) out.push(s);
  }
  return out;
}

function normalizePhotoSample(raw: unknown): BirdingPhotoSample | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const path = cleanNullablePath(o.path) ?? "";
  const photoKey = cleanStr(o.photoKey) || path;
  if (photoKey.length === 0 && path.length === 0) return null;
  return {
    photoKey,
    path,
    thumbPath: cleanNullablePath(o.thumbPath),
    date: cleanNullableStr(o.date),
    place: cleanNullableStr(o.place),
    confidence: cleanNullableConfidence(o.confidence),
    itemIndex: typeof o.itemIndex === "number" && Number.isFinite(o.itemIndex) && o.itemIndex >= 0 ? Math.floor(o.itemIndex) : null,
  };
}

function normalizeSampleList(raw: unknown): BirdingPhotoSample[] {
  if (!Array.isArray(raw)) return [];
  const out: BirdingPhotoSample[] = [];
  for (const item of raw) {
    const sample = normalizePhotoSample(item);
    if (sample != null) out.push(sample);
  }
  return out;
}

function normalizeConfirmedItem(raw: unknown): BirdingConfirmedItem | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const name = cleanStr(o.name);
  const speciesKey = cleanStr(o.speciesKey) || name;
  if (speciesKey.length === 0) return null;
  const rawOrder = o.taxonOrder;
  const taxonOrder =
    typeof rawOrder === "number" && Number.isFinite(rawOrder) && rawOrder >= 0
      ? rawOrder
      : null;
  return {
    speciesKey,
    name: name || speciesKey,
    latinName: cleanNullableStr(o.latinName),
    enName: cleanNullableStr(o.enName),
    order: cleanNullableStr(o.order),
    family: cleanNullableStr(o.family),
    taxonOrder,
    protection: cleanNullableStr(o.protection),
    photoCount: cleanNonNegInt(o.photoCount),
    importedCount: cleanNonNegInt(o.importedCount),
    recordCount: cleanNonNegInt(o.recordCount),
    days: cleanNonNegInt(o.days),
    firstDate: cleanNullableStr(o.firstDate),
    lastDate: cleanNullableStr(o.lastDate),
    places: cleanStringList(o.places),
    mainSample: normalizePhotoSample(o.mainSample),
  };
}

function normalizePendingCard(raw: unknown): BirdingPendingCard | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const name = cleanStr(o.name);
  const speciesKey = cleanStr(o.speciesKey) || name;
  if (speciesKey.length === 0) return null;
  const samples = normalizeSampleList(o.samples);
  const mainSample = normalizePhotoSample(o.mainSample) ?? samples[0] ?? null;
  const extraRaw = normalizeSampleList(o.extraSamples);
  const extraSamples = extraRaw.length > 0 ? extraRaw.slice(0, 3) : samples.slice(1, 4);
  const rawOrder = o.taxonOrder;
  const taxonOrder =
    typeof rawOrder === "number" && Number.isFinite(rawOrder) && rawOrder >= 0
      ? rawOrder
      : null;
  return {
    speciesKey,
    name: name || speciesKey,
    latinName: cleanNullableStr(o.latinName),
    enName: cleanNullableStr(o.enName),
    order: cleanNullableStr(o.order),
    family: cleanNullableStr(o.family),
    taxonOrder,
    protection: cleanNullableStr(o.protection),
    photoCount: cleanNonNegInt(o.photoCount),
    days: cleanNonNegInt(o.days),
    firstDate: cleanNullableStr(o.firstDate),
    lastDate: cleanNullableStr(o.lastDate),
    confidence: cleanNullableConfidence(o.confidence),
    places: cleanStringList(o.places),
    mainSample,
    extraSamples,
    samples: samples.length > 0 ? samples : [mainSample, ...extraSamples].filter((s): s is BirdingPhotoSample => s != null),
  };
}

function normalizeRejectedItem(raw: unknown): BirdingRejectedItem | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const name = cleanStr(o.name);
  const speciesKey = cleanStr(o.speciesKey) || name;
  if (speciesKey.length === 0) return null;
  return {
    speciesKey,
    name: name || speciesKey,
    latinName: cleanNullableStr(o.latinName),
    photoCount: cleanNonNegInt(o.photoCount),
    firstDate: cleanNullableStr(o.firstDate),
    lastDate: cleanNullableStr(o.lastDate),
    rejectedAt: cleanStr(o.rejectedAt),
    mainSample: normalizePhotoSample(o.mainSample),
  };
}

function normalizeBirdLookupItem(raw: unknown): BirdLookupItem | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const cnName = cleanStr(o.cnName);
  const enName = cleanStr(o.enName);
  const scientificName = cleanStr(o.scientificName);
  const displayName = cleanStr(o.displayName) || cnName || enName || scientificName;
  const speciesKey = cleanStr(o.speciesKey) || scientificName || cnName || enName;
  if (speciesKey.length === 0 && displayName.length === 0) return null;
  return {
    speciesKey,
    cnName,
    enName,
    displayName,
    scientificName,
    pinyin: cleanStr(o.pinyin),
    pinyinInitials: cleanStr(o.pinyinInitials),
    ebirdCode6: cleanStr(o.ebirdCode6),
    bandingCode4: cleanStr(o.bandingCode4),
    orderName: cleanStr(o.orderName),
    familyName: cleanStr(o.familyName),
    protection: cleanNullableStr(o.protection),
    iucn: cleanNullableStr(o.iucn),
    summary: cleanStr(o.summary),
  };
}

function readStateApiMethod(name: string): ((...args: unknown[]) => unknown) | null {
  const api = StateApi as unknown as Record<string, unknown>;
  const fn = api[name];
  return typeof fn === "function" ? (fn as (...args: unknown[]) => unknown) : null;
}

/** 读取五维观鸟统计总览（StateApi.birdingOverview）；接口未就绪时返回 null。 */
export function readBirdingOverview(): BirdingOverview | null {
  const fn = readStateApiMethod("birdingOverview");
  if (!fn) return null;
  try {
    const raw = fn();
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    const availableYears = Array.isArray(o.availableYears)
      ? (o.availableYears as unknown[])
          .filter((y): y is number => typeof y === "number" && Number.isFinite(y))
          .map((y) => Math.floor(y))
      : [];
    const recentSpecies = Array.isArray(o.recentSpecies)
      ? (o.recentSpecies as unknown[]).map(normalizeConfirmedItem).filter((x): x is BirdingConfirmedItem => x != null)
      : [];
    return {
      confirmedSpeciesCount: cleanNonNegInt(o.confirmedSpeciesCount),
      pendingSpeciesCount: cleanNonNegInt(o.pendingSpeciesCount),
      rejectedSpeciesCount: cleanNonNegInt(o.rejectedSpeciesCount),
      thisYearNewSpeciesCount: cleanNonNegInt(o.thisYearNewSpeciesCount),
      currentYear: cleanNonNegInt(o.currentYear, new Date().getFullYear()),
      totalDays: cleanNonNegInt(o.totalDays),
      totalPlaces: cleanNonNegInt(o.totalPlaces),
      totalPhotos: cleanNonNegInt(o.totalPhotos),
      protectedSpeciesCount: cleanNonNegInt(o.protectedSpeciesCount),
      class1Count: cleanNonNegInt(o.class1Count),
      class2Count: cleanNonNegInt(o.class2Count),
      availableYears,
      recentSpecies,
    };
  } catch {
    return null;
  }
}

/** 读取待核验新鸟种与已排除列表（StateApi.birdingPending）；接口未就绪时返回 null。 */
export function readBirdingPending(): BirdingPendingResponse | null {
  const fn = readStateApiMethod("birdingPending");
  if (!fn) return null;
  try {
    const raw = fn();
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    const pending = Array.isArray(o.pending)
      ? (o.pending as unknown[]).map(normalizePendingCard).filter((x): x is BirdingPendingCard => x != null)
      : [];
    const rejected = Array.isArray(o.rejected)
      ? (o.rejected as unknown[]).map(normalizeRejectedItem).filter((x): x is BirdingRejectedItem => x != null)
      : [];
    return {
      pendingCount: cleanNonNegInt(o.pendingCount, pending.length),
      rejectedCount: cleanNonNegInt(o.rejectedCount, rejected.length),
      pending,
      rejected,
    };
  } catch {
    return null;
  }
}

/** 读取已确认生涯鸟种列表（StateApi.birdingConfirmed）；接口未就绪时返回 null。 */
export function readBirdingConfirmed(): BirdingConfirmedResponse | null {
  const fn = readStateApiMethod("birdingConfirmed");
  if (!fn) return null;
  try {
    const raw = fn();
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    const species = Array.isArray(o.species)
      ? (o.species as unknown[]).map(normalizeConfirmedItem).filter((x): x is BirdingConfirmedItem => x != null)
      : [];
    return {
      total: cleanNonNegInt(o.total, species.length),
      species,
    };
  } catch {
    return null;
  }
}

/** 读取单物种详情与按日期+地点聚合记录（StateApi.birdingSpeciesDetail）；接口未就绪时返回 null。 */
export function readBirdingSpeciesDetail(speciesKey: string): BirdingSpeciesDetail | null {
  const fn = readStateApiMethod("birdingSpeciesDetail");
  if (!fn || speciesKey.trim().length === 0) return null;
  try {
    const raw = fn(speciesKey);
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    const records: BirdingSpeciesRecord[] = [];
    if (Array.isArray(o.records)) {
      for (const item of o.records) {
        if (item == null || typeof item !== "object") continue;
        const r = item as Record<string, unknown>;
        records.push({
          speciesKey: cleanStr(r.speciesKey) || speciesKey,
          day: cleanStr(r.day),
          place: cleanStr(r.place),
          province: cleanNullableStr(r.province),
          country: cleanNullableStr(r.country),
          photoCount: cleanNonNegInt(r.photoCount),
          importedCount: cleanNonNegInt(r.importedCount),
          maxConfidence: cleanNullableConfidence(r.maxConfidence),
          samples: normalizeSampleList(r.samples),
        });
      }
    }
    const overrides: BirdingRecordOverride[] = [];
    if (Array.isArray(o.overrides)) {
      for (const item of o.overrides) {
        if (item == null || typeof item !== "object") continue;
        const ov = item as Record<string, unknown>;
        const action = ov.action === "reassigned" ? "reassigned" : "excluded";
        overrides.push({
          speciesKey: cleanStr(ov.speciesKey) || speciesKey,
          day: cleanStr(ov.day),
          place: cleanStr(ov.place),
          action,
          targetSpeciesKey: cleanNullableStr(ov.targetSpeciesKey),
          targetDisplay: cleanNullableStr(ov.targetDisplay),
          updatedAt: cleanStr(ov.updatedAt),
        });
      }
    }
    return {
      found: o.found === true,
      speciesKey: cleanStr(o.speciesKey) || speciesKey,
      name: cleanStr(o.name) || speciesKey,
      latinName: cleanNullableStr(o.latinName),
      enName: cleanNullableStr(o.enName),
      family: cleanNullableStr(o.family),
      protection: cleanNullableStr(o.protection),
      photoCount: cleanNonNegInt(o.photoCount),
      importedCount: cleanNonNegInt(o.importedCount),
      days: cleanNonNegInt(o.days),
      firstDate: cleanNullableStr(o.firstDate),
      lastDate: cleanNullableStr(o.lastDate),
      records,
      overrides,
    };
  } catch {
    return null;
  }
}

/** 读取时间维度统计（StateApi.birdingTimeline(year)）；year=0 表示当前年或最新有数据年。 */
export function readBirdingTimeline(year = 0): BirdingTimelineResponse | null {
  const fn = readStateApiMethod("birdingTimeline");
  if (!fn) return null;
  try {
    const raw = fn(Math.max(0, Math.floor(year)));
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    const availableYears = Array.isArray(o.availableYears)
      ? (o.availableYears as unknown[])
          .filter((y): y is number => typeof y === "number" && Number.isFinite(y))
          .map((y) => Math.floor(y))
      : [];
    const months: BirdingTimelineMonth[] = [];
    if (Array.isArray(o.months)) {
      for (const m of o.months) {
        if (m == null || typeof m !== "object") continue;
        const mo = m as Record<string, unknown>;
        const monthNum = cleanNonNegInt(mo.month);
        if (monthNum < 1 || monthNum > 12) continue;
        const species: BirdingTimelineSpecies[] = [];
        if (Array.isArray(mo.species)) {
          for (const sp of mo.species) {
            if (sp == null || typeof sp !== "object") continue;
            const s = sp as Record<string, unknown>;
            const name = cleanStr(s.name);
            const speciesKey = cleanStr(s.speciesKey) || name;
            if (speciesKey.length === 0) continue;
            species.push({
              speciesKey,
              name: name || speciesKey,
              latinName: cleanNullableStr(s.latinName),
              protection: cleanNullableStr(s.protection),
              firstDate: cleanNullableStr(s.firstDate),
              place: cleanNullableStr(s.place),
              photoCount: cleanNonNegInt(s.photoCount),
              mainSample: normalizePhotoSample(s.mainSample),
            });
          }
        }
        months.push({
          month: monthNum,
          newSpeciesCount: cleanNonNegInt(mo.newSpeciesCount, species.length),
          species,
        });
      }
    }
    return {
      year: cleanNonNegInt(o.year, year > 0 ? year : new Date().getFullYear()),
      availableYears,
      yearTotalNewSpecies: cleanNonNegInt(o.yearTotalNewSpecies),
      months,
    };
  } catch {
    return null;
  }
}

function isThenable(v: unknown): v is PromiseLike<unknown> {
  return v != null && (typeof v === "object" || typeof v === "function") && typeof (v as { then?: unknown }).then === "function";
}

function normalizeRegionsPayload(raw: unknown): BirdingRegionsResponse | null {
  if (raw == null || typeof raw !== "object" || isThenable(raw)) return null;
  const o = raw as Record<string, unknown>;
  const countries: BirdingRegionCountry[] = [];
  if (Array.isArray(o.countries)) {
    for (const c of o.countries) {
      if (c == null || typeof c !== "object") continue;
      const co = c as Record<string, unknown>;
      const countryName = cleanStr(co.country);
      if (countryName.length === 0) continue;
      const provinces: BirdingRegionProvince[] = [];
      if (Array.isArray(co.provinces)) {
        for (const p of co.provinces) {
          if (p == null || typeof p !== "object") continue;
          const po = p as Record<string, unknown>;
          const provName = cleanStr(po.province);
          if (provName.length === 0) continue;
          provinces.push({
            province: provName,
            country: cleanStr(po.country) || countryName,
            speciesCount: cleanNonNegInt(po.speciesCount),
            photoCount: cleanNonNegInt(po.photoCount),
            recordCount: cleanNonNegInt(po.recordCount),
            places: cleanStringList(po.places),
          });
        }
      }
      countries.push({
        country: countryName,
        speciesCount: cleanNonNegInt(co.speciesCount),
        photoCount: cleanNonNegInt(co.photoCount),
        recordCount: cleanNonNegInt(co.recordCount),
        provinces,
      });
    }
  }
  const species = Array.isArray(o.species)
    ? (o.species as unknown[]).map(normalizeConfirmedItem).filter((x): x is BirdingConfirmedItem => x != null)
    : [];
  return {
    countries,
    selectedCountry: cleanNullableStr(o.selectedCountry),
    selectedProvince: cleanNullableStr(o.selectedProvince),
    species,
  };
}

/** 读取地区维度下钻统计（StateApi.birdingRegions(country, province)）。 */
export function readBirdingRegions(
  country = "",
  province = "",
  onAsync?: (resolved: BirdingRegionsResponse | null) => void,
): BirdingRegionsResponse | null {
  const fn = readStateApiMethod("birdingRegions");
  if (!fn) return null;
  try {
    const raw = fn(country, province);
    if (isThenable(raw)) {
      if (onAsync) {
        Promise.resolve(raw).then((v) => onAsync(normalizeRegionsPayload(v)), () => onAsync(null));
      }
      return null;
    }
    return normalizeRegionsPayload(raw);
  } catch {
    return null;
  }
}

/** 执行物种级核验决策（accept / reassign / reject / unreject）。 */
export function decideBirdingSpecies(payload: BirdingDecideSpeciesRequest): BirdingDecisionResult | null {
  const fn = readStateApiMethod("birdingDecideSpecies");
  if (!fn) return null;
  try {
    const raw = fn(JSON.stringify(payload));
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    return {
      ok: o.ok === true,
      action: typeof o.action === "string" ? o.action : undefined,
      speciesKey: typeof o.speciesKey === "string" ? o.speciesKey : undefined,
      affectedPhotos: typeof o.affectedPhotos === "number" ? Math.floor(o.affectedPhotos) : undefined,
      revision: typeof o.revision === "number" ? Math.floor(o.revision) : undefined,
      error: typeof o.error === "string" ? o.error : undefined,
    };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** 执行记录级纠偏（exclude / reassign / clear）。 */
export function overrideBirdingRecord(payload: BirdingOverrideRecordRequest): BirdingOverrideResult | null {
  const fn = readStateApiMethod("birdingOverrideRecord");
  if (!fn) return null;
  try {
    const raw = fn(JSON.stringify(payload));
    if (raw == null || typeof raw !== "object") return null;
    const o = raw as Record<string, unknown>;
    return {
      ok: o.ok === true,
      action: typeof o.action === "string" ? o.action : undefined,
      speciesKey: typeof o.speciesKey === "string" ? o.speciesKey : undefined,
      day: typeof o.day === "string" ? o.day : undefined,
      place: typeof o.place === "string" ? o.place : undefined,
      affectedPhotos: typeof o.affectedPhotos === "number" ? Math.floor(o.affectedPhotos) : undefined,
      revision: typeof o.revision === "number" ? Math.floor(o.revision) : undefined,
      error: typeof o.error === "string" ? o.error : undefined,
    };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

function normalizeBirdLookupSearchPayload(
  raw: unknown,
  query: string,
  taxonomy: BirdTaxonomySystem,
): BirdLookupSearchResponse | null {
  if (raw == null || typeof raw !== "object" || isThenable(raw)) return null;
  const o = raw as Record<string, unknown>;
  const items = Array.isArray(o.items)
    ? (o.items as unknown[]).map(normalizeBirdLookupItem).filter((x): x is BirdLookupItem => x != null)
    : [];
  const tax: BirdTaxonomySystem =
    o.taxonomy === "avilist2025" ||
    o.taxonomy === "clements" ||
    o.taxonomy === "birdlife" ||
    o.taxonomy === "scientific"
      ? o.taxonomy
      : taxonomy;
  return {
    query: typeof o.query === "string" ? o.query : query,
    taxonomy: tax,
    total: cleanNonNegInt(o.total, items.length),
    items,
  };
}

function normalizeBirdLookupDetailPayload(raw: unknown): BirdLookupDetailResponse | null {
  if (raw == null || typeof raw !== "object" || isThenable(raw)) return null;
  const o = raw as Record<string, unknown>;
  return {
    found: o.found === true,
    item: normalizeBirdLookupItem(o.item),
  };
}

/** 鸟名速查多维检索（StateApi.birdLookupSearch）。返回 "pending" 表示异步桩正在解析。 */
export function searchBirdLookup(
  query: string,
  taxonomy: BirdTaxonomySystem = "default",
  limit = 30,
  onAsync?: (resolved: BirdLookupSearchResponse | null) => void,
): BirdLookupSearchResponse | "pending" | null {
  const fn = readStateApiMethod("birdLookupSearch");
  if (!fn) return null;
  try {
    const raw = fn(query, taxonomy, Math.max(1, Math.min(100, Math.floor(limit))));
    if (isThenable(raw)) {
      if (onAsync) {
        Promise.resolve(raw).then(
          (v) => onAsync(normalizeBirdLookupSearchPayload(v, query, taxonomy)),
          () => onAsync(null),
        );
      }
      return "pending";
    }
    return normalizeBirdLookupSearchPayload(raw, query, taxonomy);
  } catch {
    return null;
  }
}

/** 鸟名速查详情（StateApi.birdLookupDetail）。 */
export function readBirdLookupDetail(
  speciesKey: string,
  taxonomy: BirdTaxonomySystem = "default",
  onAsync?: (resolved: BirdLookupDetailResponse | null) => void,
): BirdLookupDetailResponse | null {
  const fn = readStateApiMethod("birdLookupDetail");
  if (!fn || speciesKey.trim().length === 0) return null;
  try {
    const raw = fn(speciesKey, taxonomy);
    if (isThenable(raw)) {
      if (onAsync) {
        Promise.resolve(raw).then(
          (v) => onAsync(normalizeBirdLookupDetailPayload(v)),
          () => onAsync(null),
        );
      }
      return null;
    }
    return normalizeBirdLookupDetailPayload(raw);
  } catch {
    return null;
  }
}

function extractBridgeError(o: Record<string, unknown>): string | null {
  if (o.ok === false) {
    return typeof o.error === "string" && o.error.trim().length > 0 ? o.error.trim() : "操作失败";
  }
  if (o.ok !== true && typeof o.error === "string" && o.error.trim().length > 0) {
    return o.error.trim();
  }
  return null;
}

function normalizeBirdingHtmlReportResult(raw: unknown): BirdingHtmlReportResult | null {
  if (raw == null || typeof raw !== "object" || isThenable(raw)) return null;
  const o = raw as Record<string, unknown>;
  const err = extractBridgeError(o);
  return {
    ok: err == null,
    path: cleanNullablePath(o.path) ?? undefined,
    speciesCount: typeof o.speciesCount === "number" ? Math.floor(o.speciesCount) : undefined,
    photoCount: typeof o.photoCount === "number" ? Math.floor(o.photoCount) : undefined,
    bytes: typeof o.bytes === "number" ? Math.floor(o.bytes) : undefined,
    error: err ?? (typeof o.error === "string" ? o.error : undefined),
  };
}

/** 导出单文件离线 HTML 观鸟行程报告（StateApi.exportBirdingHtmlReport）。 */
export function exportBirdingHtmlReport(payload: BirdingHtmlReportRequest = {}): BirdingHtmlReportResult | null {
  const fn = readStateApiMethod("exportBirdingHtmlReport");
  if (!fn) return null;
  try {
    const raw = fn(JSON.stringify(payload));
    return normalizeBirdingHtmlReportResult(raw);
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** 导出单文件离线 HTML 观鸟行程报告（兼容同步桥与 nsh/test 异步函数桩）。 */
export async function exportBirdingHtmlReportAsync(
  payload: BirdingHtmlReportRequest = {},
): Promise<BirdingHtmlReportResult | null> {
  const fn = readStateApiMethod("exportBirdingHtmlReport");
  if (!fn) return null;
  try {
    const resolved = await Promise.resolve(fn(JSON.stringify(payload)));
    return normalizeBirdingHtmlReportResult(resolved);
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/** 批量为照片赋位置（StateApi.batchAssignLocation）；桥未挂载时返回 null。 */
export async function batchAssignLocation(
  payload: BatchAssignLocationRequest,
): Promise<BatchAssignLocationResult | null> {
  const fn = readStateApiMethod("batchAssignLocation");
  if (!fn) return null;
  try {
    const resolved = await Promise.resolve(fn(payload));
    if (resolved == null || typeof resolved !== "object") return null;
    const o = resolved as Record<string, unknown>;
    const err = extractBridgeError(o);
    return {
      ok: err == null,
      updated: cleanNonNegInt(o.updated),
      lat: finiteNum(o.lat, payload.lat),
      lng: finiteNum(o.lng, payload.lng),
      locationName: cleanNullableStr(o.locationName) ?? (payload.locationName?.trim() || null),
      error: err ?? undefined,
    };
  } catch (err) {
    return {
      ok: false,
      updated: 0,
      lat: payload.lat,
      lng: payload.lng,
      locationName: payload.locationName?.trim() || null,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

/** 导入 GPX 轨迹按时间戳补位（StateApi.importGpxTrack）；桥未挂载时返回 null。 */
export async function importGpxTrack(
  payload: ImportGpxTrackRequest,
): Promise<ImportGpxTrackResult | null> {
  const fn = readStateApiMethod("importGpxTrack");
  if (!fn) return null;
  try {
    const resolved = await Promise.resolve(fn(payload));
    if (resolved == null || typeof resolved !== "object") return null;
    const o = resolved as Record<string, unknown>;
    const err = extractBridgeError(o);
    return {
      ok: err == null,
      trackPoints: cleanNonNegInt(o.trackPoints),
      matched: cleanNonNegInt(o.matched),
      skippedExisting: cleanNonNegInt(o.skippedExisting),
      unmatched: cleanNonNegInt(o.unmatched),
      error: err ?? undefined,
    };
  } catch (err) {
    return {
      ok: false,
      trackPoints: 0,
      matched: 0,
      skippedExisting: 0,
      unmatched: 0,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

/** 导出中国观鸟记录中心原生 XLSX（StateApi.exportRecordsXlsx）；桥未挂载时返回 null。 */
export async function exportRecordsXlsx(
  payload: ExportRecordsXlsxRequest,
): Promise<ExportRecordsXlsxResult | null> {
  const fn = readStateApiMethod("exportRecordsXlsx");
  if (!fn) return null;
  try {
    const resolved = await Promise.resolve(fn(payload));
    if (resolved == null || typeof resolved !== "object") return null;
    const o = resolved as Record<string, unknown>;
    const err = extractBridgeError(o);
    return {
      ok: err == null,
      destPath: cleanNullablePath(o.destPath) ?? cleanNullablePath(payload.destPath) ?? undefined,
      rows: cleanNonNegInt(o.rows),
      error: err ?? undefined,
    };
  } catch (err) {
    return {
      ok: false,
      rows: 0,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

/** 导出平台配图代表照压缩包目录（StateApi.exportRepresentativeMediaPack）；桥未挂载时返回 null。 */
export async function exportRepresentativeMediaPack(
  payload: ExportRepresentativeMediaPackRequest,
): Promise<ExportRepresentativeMediaPackResult | null> {
  const fn = readStateApiMethod("exportRepresentativeMediaPack");
  if (!fn) return null;
  try {
    const resolved = await Promise.resolve(fn(payload));
    if (resolved == null || typeof resolved !== "object") return null;
    const o = resolved as Record<string, unknown>;
    const err = extractBridgeError(o);
    return {
      ok: err == null,
      destDir: cleanNullablePath(o.destDir) ?? cleanNullablePath(payload.destDir) ?? undefined,
      exportedFiles: cleanNonNegInt(o.exportedFiles),
      speciesCount: cleanNonNegInt(o.speciesCount),
      error: err ?? undefined,
    };
  } catch (err) {
    return {
      ok: false,
      exportedFiles: 0,
      speciesCount: 0,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export interface ReviewSubjectLike {
  index: number;
  displayName?: string | null;
  needsReview?: boolean;
  unrecognized?: boolean;
  verified?: boolean;
  confidence?: number | null;
}

/** 归一主体物种分组键（空串或未识别统一归入 `<未识别>`）。 */
export function reviewSubjectSpeciesKey(subj: ReviewSubjectLike): string {
  const name = (subj.displayName ?? "").trim();
  return name.length > 0 && name !== "<未识别>" ? name : "<未识别>";
}

/** 判定主体是否属于「疑似 / 待复核」（低置信度、亚军差过近、失败或未识别）。 */
export function isReviewSuspectSubject(subj: ReviewSubjectLike): boolean {
  const name = (subj.displayName ?? "").trim();
  return (
    subj.needsReview === true ||
    subj.unrecognized === true ||
    name.length === 0 ||
    name === "<未识别>"
  );
}

/** 根据当前校核筛选（勾选子集 / 某物种 / 疑似）解析主图应当成组高亮的主体 index 集合；无分组筛选时返回 null。 */
export function resolveReviewHighlightedIndices(
  subjects: readonly ReviewSubjectLike[],
  opts: {
    checkedIndices: readonly number[];
    clusterSpecies: string | null;
    needsReviewOnly: boolean;
  },
): Set<number> | null {
  if (subjects.length === 0) return null;
  if (opts.checkedIndices.length > 0) {
    const valid = new Set<number>();
    const existing = new Set(subjects.map((s) => s.index));
    for (const idx of opts.checkedIndices) {
      if (existing.has(idx)) valid.add(idx);
    }
    if (valid.size > 0) return valid;
  }
  if (opts.clusterSpecies != null) {
    let targetSpecies = opts.clusterSpecies;
    if (targetSpecies === "") {
      const counts = new Map<string, { count: number; minConf: number }>();
      for (const s of subjects) {
        const key = reviewSubjectSpeciesKey(s);
        const cur = counts.get(key);
        const conf =
          typeof s.confidence === "number" && Number.isFinite(s.confidence)
            ? s.confidence
            : Number.POSITIVE_INFINITY;
        if (cur) {
          cur.count += 1;
          cur.minConf = Math.min(cur.minConf, conf);
        } else {
          counts.set(key, { count: 1, minConf: conf });
        }
      }
      const ranked = Array.from(counts.entries()).sort((a, b) => {
        if (b[1].count !== a[1].count) return b[1].count - a[1].count;
        if (a[1].minConf !== b[1].minConf) return a[1].minConf - b[1].minConf;
        return a[0].localeCompare(b[0]);
      });
      targetSpecies = ranked[0]?.[0] ?? "";
    }
    const matched = new Set<number>();
    for (const s of subjects) {
      if (reviewSubjectSpeciesKey(s) === targetSpecies) {
        matched.add(s.index);
      }
    }
    return matched;
  }
  if (opts.needsReviewOnly) {
    const matched = new Set<number>();
    for (const s of subjects) {
      if (isReviewSuspectSubject(s)) {
        matched.add(s.index);
      }
    }
    return matched;
  }
  return null;
}

/** 壳体浮层与面板开合信号（模块级单例，与 App 生命周期一致）。 */
export const shellUi = {
  view: signal<ShellView>("grid"),
  leftPanel: signal<LeftPanel>("left-explorer"),
  rightPanel: signal<RightPanel>("info"),
  bottomPanel: signal<BottomPanel>("console"),
  commandPaletteOpen: signal(false),
  taskCenterOpen: signal(false),
  birdLookupOpen: signal(false),
  gridBirdCrop: signal(false),
  focusSearchRequest: signal(0),
  closePopoversRequest: signal(0),
  subjectReviewFocus: signal(false),
  reviewFollowSubject: signal(true),
  reviewNeedsReviewOnly: signal(false),
  reviewInlineSearchOpen: signal(false),
  reviewClusterSpecies: signal<string | null>(null),
  reviewCheckedIndices: signal<number[]>([]),
  reviewGroupFocusMode: signal(false),
  reviewRecentSpecies: signal<Array<{ cnName: string; latinName: string }>>([]),
  speciesPendingActive: signal(false),
  speciesModalOpen: signal(false),
  catalogSearchRequest: signal(0),
  denoisePreviewRevision: signal(0),
  denoiseCompareMode: signal<"split" | "after" | "before">("split"),
  denoiseSplitRatio: signal(0.5),
  quickIdentify: signal<QuickIdentifyUiState>(defaultQuickIdentifyState()),
  importGrid: signal<ImportGridUiState>(defaultImportGridState()),
  layout: signal<DockAreaLayout>(layoutFromPrefs(defaultLayoutPrefs())),
  prefs: signal<ShellLayoutPrefs>(defaultLayoutPrefs()),
};

/** 切换网格「智能鸟体裁切」纯展示模式。 */
export function toggleGridBirdCrop(): boolean {
  const next = !shellUi.gridBirdCrop();
  shellUi.gridBirdCrop.set(next);
  return next;
}

/** 打开独立鸟名速查词典弹窗。 */
export function openBirdLookup(): void {
  shellUi.closePopoversRequest.set(shellUi.closePopoversRequest() + 1);
  shellUi.birdLookupOpen.set(true);
}

/** 关闭独立鸟名速查词典弹窗。 */
export function closeBirdLookup(): void {
  shellUi.birdLookupOpen.set(false);
}

/** 快速识图信号辅助函数。 */
export function updateQuickIdentify(patch: Partial<QuickIdentifyUiState>): QuickIdentifyUiState {
  const next = { ...shellUi.quickIdentify(), ...patch };
  shellUi.quickIdentify.set(next);
  return next;
}

export function openQuickIdentify(): QuickIdentifyUiState {
  return updateQuickIdentify({ open: true });
}

export function closeQuickIdentify(): QuickIdentifyUiState {
  return updateQuickIdentify({ open: false, busy: false });
}

export function toggleQuickIdentify(): QuickIdentifyUiState {
  const cur = shellUi.quickIdentify();
  return updateQuickIdentify({ open: !cur.open });
}

export function resetQuickIdentifyImage(): QuickIdentifyUiState {
  return updateQuickIdentify({
    imagePath: null,
    imageDataUri: null,
    annotatedDataUri: null,
    displayName: null,
    imageWidth: null,
    imageHeight: null,
    selectedSubjectIndex: 0,
    status: "",
    busy: false,
    lastResult: null,
  });
}

export function zoomQuickIdentify(factor: number | "reset"): QuickIdentifyUiState {
  const cur = shellUi.quickIdentify();
  const nextZoom = factor === "reset" ? 1 : clamp(cur.zoom * factor, 0.25, 8);
  return updateQuickIdentify({ zoom: Math.round(nextZoom * 100) / 100 });
}

let activeImportVisiblePaths: string[] | null = null;

/** 同步当前导入预览网格的筛选可见路径集合（无筛选时传 null 表示全量）。 */
export function setImportVisiblePathsFilter(paths: readonly string[] | null): void {
  activeImportVisiblePaths = paths == null ? null : [...paths];
}

/** 导入预览网格信号辅助函数。 */
export function updateImportGrid(patch: Partial<ImportGridUiState>): ImportGridUiState {
  const next = { ...shellUi.importGrid(), ...patch };
  shellUi.importGrid.set(next);
  return next;
}

export function openImportGridPreview(): ImportGridUiState {
  return updateImportGrid({ previewOpen: true });
}

export function closeImportGridPreview(): ImportGridUiState {
  activeImportVisiblePaths = null;
  return updateImportGrid({ previewOpen: false, anchorIndex: null });
}

export function toggleImportGridPreview(): ImportGridUiState {
  const cur = shellUi.importGrid();
  if (cur.previewOpen) activeImportVisiblePaths = null;
  return updateImportGrid({ previewOpen: !cur.previewOpen });
}

export function setImportGridItems(items: ImportGridItem[], initialSelectedPaths?: readonly string[]): ImportGridUiState {
  const valid = new Set(items.map((it) => it.path));
  const cur = shellUi.importGrid();
  const baseSelected = initialSelectedPaths != null ? [...initialSelectedPaths] : cur.selectedPaths;
  const selectedPaths = Array.from(new Set(baseSelected.filter((p) => valid.has(p))));
  const focusIndex = items.length === 0 ? 0 : clamp(cur.focusIndex, 0, items.length - 1);
  const anchorIndex = cur.anchorIndex != null && cur.anchorIndex >= 0 && cur.anchorIndex < items.length ? cur.anchorIndex : null;
  return updateImportGrid({ items, selectedPaths, focusIndex, anchorIndex });
}

/** 增量回填导入预览缩略图，保持当前选中态与焦点不变。 */
export function patchImportGridThumbs(thumbs: Record<string, string | null | undefined>): ImportGridUiState {
  const cur = shellUi.importGrid();
  if (cur.items.length === 0) return cur;
  let changed = false;
  const nextItems = cur.items.map((item) => {
    const raw = thumbs[item.path];
    if (typeof raw !== "string" || raw.length === 0) return item;
    const cleaned = raw.startsWith("data:") ? raw : stripExtendedWindowsPrefix(raw);
    if (cleaned === item.thumb) return item;
    changed = true;
    return { ...item, thumb: cleaned };
  });
  if (!changed) return cur;
  return updateImportGrid({ items: nextItems });
}

export function toggleImportGridSelectionAt(
  index: number,
  opts?: { shift?: boolean; visibleIndices?: readonly number[] },
): ImportGridUiState {
  const cur = shellUi.importGrid();
  const item = cur.items[index];
  if (!item) return cur;
  if (opts?.shift === true) {
    const anchor = cur.anchorIndex != null && cur.anchorIndex >= 0 && cur.anchorIndex < cur.items.length
      ? cur.anchorIndex
      : clamp(cur.focusIndex, 0, Math.max(0, cur.items.length - 1));
    const vis = opts.visibleIndices;
    let rangeIndices: number[] = [];
    if (Array.isArray(vis) && vis.length > 0) {
      const aPos = vis.indexOf(anchor);
      const bPos = vis.indexOf(index);
      if (aPos >= 0 && bPos >= 0) {
        const lo = Math.min(aPos, bPos);
        const hi = Math.max(aPos, bPos);
        rangeIndices = vis.slice(lo, hi + 1);
      }
    }
    if (rangeIndices.length === 0) {
      const lo = Math.min(anchor, index);
      const hi = Math.max(anchor, index);
      for (let i = lo; i <= hi; i += 1) rangeIndices.push(i);
    }
    const set = new Set(cur.selectedPaths);
    for (const idx of rangeIndices) {
      const target = cur.items[idx];
      if (target) set.add(target.path);
    }
    return updateImportGrid({
      selectedPaths: Array.from(set),
      focusIndex: index,
      anchorIndex: anchor,
    });
  }
  const exists = cur.selectedPaths.includes(item.path);
  const selectedPaths = exists
    ? cur.selectedPaths.filter((p) => p !== item.path)
    : [...cur.selectedPaths, item.path];
  return updateImportGrid({ selectedPaths, focusIndex: index, anchorIndex: index });
}

export function selectAllImportGrid(scopePaths?: readonly string[]): ImportGridUiState {
  const cur = shellUi.importGrid();
  const scope = scopePaths ?? activeImportVisiblePaths;
  if (scope == null) {
    return updateImportGrid({ selectedPaths: cur.items.map((it) => it.path) });
  }
  const valid = new Set(cur.items.map((it) => it.path));
  const merged = new Set(cur.selectedPaths.filter((p) => valid.has(p)));
  for (const p of scope) {
    if (valid.has(p)) merged.add(p);
  }
  return updateImportGrid({ selectedPaths: Array.from(merged) });
}

export function clearImportGridSelection(scopePaths?: readonly string[]): ImportGridUiState {
  const cur = shellUi.importGrid();
  const scope = scopePaths ?? activeImportVisiblePaths;
  if (scope == null) {
    return updateImportGrid({ selectedPaths: [] });
  }
  const removeSet = new Set(scope);
  return updateImportGrid({
    selectedPaths: cur.selectedPaths.filter((p) => !removeSet.has(p)),
  });
}

export function invertImportGridSelection(scopePaths?: readonly string[]): ImportGridUiState {
  const cur = shellUi.importGrid();
  const scope = scopePaths ?? activeImportVisiblePaths;
  if (scope == null) {
    const selectedSet = new Set(cur.selectedPaths);
    const next = cur.items.filter((it) => !selectedSet.has(it.path)).map((it) => it.path);
    return updateImportGrid({ selectedPaths: next });
  }
  const scopeSet = new Set(scope);
  const selectedSet = new Set(cur.selectedPaths);
  for (const p of scopeSet) {
    if (selectedSet.has(p)) selectedSet.delete(p);
    else selectedSet.add(p);
  }
  const valid = new Set(cur.items.map((it) => it.path));
  const ordered = cur.items.filter((it) => valid.has(it.path) && selectedSet.has(it.path)).map((it) => it.path);
  return updateImportGrid({ selectedPaths: ordered });
}

export function moveImportGridFocus(delta: number, extendSelection = false): ImportGridUiState {
  const cur = shellUi.importGrid();
  if (cur.items.length === 0) return cur;
  const nextIndex = clamp(cur.focusIndex + delta, 0, cur.items.length - 1);
  let selectedPaths = cur.selectedPaths;
  if (extendSelection) {
    const start = Math.min(cur.focusIndex, nextIndex);
    const end = Math.max(cur.focusIndex, nextIndex);
    const set = new Set(selectedPaths);
    for (let i = start; i <= end; i += 1) {
      const item = cur.items[i];
      if (item) set.add(item.path);
    }
    selectedPaths = Array.from(set);
  }
  return updateImportGrid({ focusIndex: nextIndex, selectedPaths });
}

export function requestImportSubmit(): ImportGridUiState {
  const cur = shellUi.importGrid();
  return updateImportGrid({ submitRequest: cur.submitRequest + 1 });
}

/** 读取停靠区是否打开（按布局快照）。 */
export function isDockOpen(layout: DockAreaLayout, placement: Exclude<DockPlacement, "center">): boolean {
  const region = layout[placement];
  return region != null && region.open !== false;
}

/** 生成带开合状态的停靠区布局。 */
export function withDockOpen(layout: DockAreaLayout, placement: Exclude<DockPlacement, "center">, open: boolean): DockAreaLayout {
  const region = layout[placement];
  if (!region) return layout;
  return { ...layout, [placement]: { ...region, open } };
}
