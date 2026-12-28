// 网格视图：按 snapshot.columns 分列渲染 display_order 可见照片清单，只加载可见行的缩略图。
// 选中：单击 SelectSingle、Ctrl/Cmd 单击 ToggleSelect、Shift 单击 SelectRange；支持方向键与自动滚入视口。
// 无目录时显示主题匹配的空态与主按钮「打开目录」；缩略图生成进行中才显示进度条。
import { batch, computed, effect, Image, List, signal, Text, token, untracked, View } from "nsh";
import type { ContextMenuEvent, ListRef, PressEvent, Signal, ViewToken } from "nsh";
import { StateApi, TaskApi } from "pitta-native";
import { Button, EmptyState, Icon } from "../../kit";
import { HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { pickFolderDialog } from "../folderPicker";
import { pickedFolderPath, stripExtendedWindowsPrefix } from "../pathUtils";
import { textStyle, viewingCanvasTokens, type ViewingCanvasTokens } from "../style";
import {
  shellUi,
  type Snapshot,
  type SubjectBbox,
} from "../state";
import { readBusSnapshot, readMergedSnapshot, subscribeStateBus, syncStateBusNow, type StateEventSummary } from "../stateBus";
import { ActionBar, FilterBar } from "../zones";
import { dispatchState, isCommandOk } from "../zones/commands";

/** StateApi.items() 返回的单张照片（已按 display_order 过滤排序并保留规范 index）。 */
export type GridItem = {
  index: number;
  name: string;
  path: string;
  size?: number | null;
  rating?: number;
  flag?: string;
  colorLabel?: string;
  isVideo?: boolean;
  mediaKind?: string | null;
  format?: string | null;
  durationSec?: number | null;
  stackKey?: string;
  stackActive?: boolean;
  stackSize?: number;
  thumb?: string | null;
  thumbPath?: string | null;
  width?: number | null;
  height?: number | null;
  taxonName?: string | null;
  hasAdjustments?: boolean;
  hasCrop?: boolean;
  isLifer?: boolean;
  protection?: string | null;
  qualityScore?: number | null;
  focalLengthMm?: number | null;
  shutterSpeed?: string | null;
  recognitionStatus?: string | null;
  subjectBbox?: SubjectBbox | readonly [number, number, number, number] | null;
};

/** 网格「智能鸟体裁切」前端定位布局（百分比，相对于 3:2 缩略图容器）。 */
export type BirdCropImageLayout = {
  leftPct: string;
  topPct: string;
  widthPct: string;
  heightPct: string;
  zoom: number;
};

const BIRD_CROP_MAX_ZOOM = 4.5;
const GRID_THUMB_ASPECT = 1.5;

function clamp01(v: number): number {
  return Math.max(0, Math.min(1, v));
}

/** 规范化单张照片的主体检测框（兼容对象 { x1, y1, x2, y2 } 与四元数组）；无效返回 null。 */
export function normalizeSubjectBbox(raw: unknown): SubjectBbox | null {
  if (raw == null) return null;
  let x1: unknown;
  let y1: unknown;
  let x2: unknown;
  let y2: unknown;
  if (Array.isArray(raw) && raw.length >= 4) {
    [x1, y1, x2, y2] = raw;
  } else if (typeof raw === "object") {
    const o = raw as Record<string, unknown>;
    x1 = o.x1;
    y1 = o.y1;
    x2 = o.x2;
    y2 = o.y2;
  } else {
    return null;
  }
  if (
    typeof x1 !== "number" ||
    typeof y1 !== "number" ||
    typeof x2 !== "number" ||
    typeof y2 !== "number" ||
    !Number.isFinite(x1) ||
    !Number.isFinite(y1) ||
    !Number.isFinite(x2) ||
    !Number.isFinite(y2)
  ) {
    return null;
  }
  const nx1 = clamp01(Math.min(x1, x2));
  const ny1 = clamp01(Math.min(y1, y2));
  const nx2 = clamp01(Math.max(x1, x2));
  const ny2 = clamp01(Math.max(y1, y2));
  if (nx2 - nx1 < 0.005 || ny2 - ny1 < 0.005) return null;
  return { x1: nx1, y1: ny1, x2: nx2, y2: ny2 };
}

/**
 * 计算纯前端「智能鸟体裁切」图片定位：
 * 以主体检测框为中心适度外扩（头部上方留更多余量、两侧与底部保住全身），
 * 按原图纵横比等比放大并钳制边界避免露黑边；无有效检测框时返回 null 回退完整缩略图。
 */
export function computeBirdCropLayout(
  rawBbox: unknown,
  imgWidth?: number | null,
  imgHeight?: number | null,
  containerAspect = GRID_THUMB_ASPECT,
): BirdCropImageLayout | null {
  const bbox = normalizeSubjectBbox(rawBbox);
  if (bbox == null) return null;
  const bw = bbox.x2 - bbox.x1;
  const bh = bbox.y2 - bbox.y1;
  const padX = Math.max(bw * 0.22, 0.04);
  const padTop = Math.max(bh * 0.28, 0.05);
  const padBottom = Math.max(bh * 0.2, 0.04);
  const px1 = clamp01(bbox.x1 - padX);
  const py1 = clamp01(bbox.y1 - padTop);
  const px2 = clamp01(bbox.x2 + padX);
  const py2 = clamp01(bbox.y2 + padBottom);
  const pw = Math.max(0.05, px2 - px1);
  const ph = Math.max(0.05, py2 - py1);
  const cx = (px1 + px2) * 0.5;
  const cy = (py1 + py2) * 0.5;

  const safeContainerAspect = Number.isFinite(containerAspect) && containerAspect > 0 ? containerAspect : GRID_THUMB_ASPECT;
  const imgAspect =
    typeof imgWidth === "number" &&
    typeof imgHeight === "number" &&
    Number.isFinite(imgWidth) &&
    Number.isFinite(imgHeight) &&
    imgWidth > 0 &&
    imgHeight > 0
      ? imgWidth / imgHeight
      : safeContainerAspect;

  const minHFrac = Math.max(1, safeContainerAspect / imgAspect);
  const hFracFromH = 1 / ph;
  const hFracFromW = (1 / pw) * (safeContainerAspect / imgAspect);
  const desiredHFrac = Math.min(hFracFromH, hFracFromW);
  const hFrac = Math.max(minHFrac, Math.min(minHFrac * BIRD_CROP_MAX_ZOOM, desiredHFrac));
  const wFrac = hFrac * (imgAspect / safeContainerAspect);

  const rawLeft = 0.5 - cx * wFrac;
  const rawTop = 0.5 - cy * hFrac;
  const leftFrac = Math.max(1 - wFrac, Math.min(0, rawLeft));
  const topFrac = Math.max(1 - hFrac, Math.min(0, rawTop));

  const pct = (v: number) => String(Math.round(v * 1000) / 10) + "%";
  return {
    leftPct: pct(leftFrac),
    topPct: pct(topFrac),
    widthPct: pct(wFrac),
    heightPct: pct(hFrac),
    zoom: Math.round((hFrac / minHFrac) * 100) / 100,
  };
}

/** StateApi.items(offset, limit) 的返回体。 */
type ItemsPage = { items?: GridItem[]; total?: number; stackGroupCount?: number };

/** 每页取回的条数。 */
const PAGE_SIZE = 200;

/** 常见 RAW 扩展名（用于在格式徽标中突出显示）。 */
const RAW_EXTS = new Set(["rw2", "arw", "cr2", "cr3", "crw", "nef", "nrw", "dng", "raf", "orf", "pef", "srw", "rwl"]);

/** 常见视频扩展名。 */
const VIDEO_EXTS = new Set(["mp4", "mov", "mkv", "avi", "m4v", "webm", "mts"]);

/** 常见音频扩展名。 */
const AUDIO_EXTS = new Set(["wav", "mp3", "flac", "aac", "ogg", "m4a", "opus", "wma"]);

/** 判断是否为音频项。 */
function isAudioItem(item: GridItem): boolean {
  if (typeof item.mediaKind === "string" && item.mediaKind.toLowerCase() === "audio") return true;
  const dot = item.name.lastIndexOf(".");
  if (dot >= 0 && dot < item.name.length - 1) {
    return AUDIO_EXTS.has(item.name.slice(dot + 1).toLowerCase());
  }
  return false;
}

/** 保护等级简短标签与色值 token。 */
function protectionBadgeOf(raw: string | null | undefined): { label: string; colorToken: string } | null {
  if (typeof raw !== "string") return null;
  const s = raw.trim();
  if (s.length === 0) return null;
  const lower = s.toLowerCase();
  if (lower.includes("1") || s.includes("一级")) return { label: "一级", colorToken: "pitta-danger" };
  if (lower.includes("2") || s.includes("二级")) return { label: "二级", colorToken: "pitta-warning" };
  if (s.includes("三有")) return { label: "三有", colorToken: "chart-3" };
  return { label: s.slice(0, 4), colorToken: "chart-3" };
}

/** 识别状态角标（仅突出待复核与未识别）。 */
function recognitionBadgeOf(raw: string | null | undefined): { label: string; bgToken: string; fgToken: string } | null {
  if (typeof raw !== "string") return null;
  const s = raw.trim().toLowerCase();
  if (s === "needs_review" || s === "needsreview") {
    return { label: "待复核", bgToken: "pitta-warning", fgToken: "primary-foreground" };
  }
  if (s === "unrecognized") {
    return { label: "未识别", bgToken: "zone-a-badge-bg", fgToken: "zone-a-badge-fg" };
  }
  return null;
}

/** 读取最近打开目录（供欢迎页快捷入口）。 */
function readWelcomeRecents(): { name: string; path: string }[] {
  try {
    const api = StateApi as unknown as { directories?: () => unknown };
    if (typeof api.directories !== "function") return [];
    const raw = api.directories();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") return [];
    const recents = (raw as { recents?: unknown }).recents;
    if (!Array.isArray(recents)) return [];
    const out: { name: string; path: string }[] = [];
    for (const item of recents) {
      if (item == null || typeof item !== "object") continue;
      const e = item as { name?: unknown; path?: unknown };
      if (typeof e.path !== "string" || e.path.length === 0) continue;
      out.push({ name: typeof e.name === "string" && e.name.length > 0 ? e.name : e.path, path: e.path });
      if (out.length >= 6) break;
    }
    return out;
  } catch {
    return [];
  }
}

/** 读取照片清单一页；失败返回空数组。 */
export function readItems(offset: number, limit: number): GridItem[] {
  try {
    const page = StateApi.items(offset, limit) as ItemsPage | null;
    return page != null && Array.isArray(page.items) ? page.items : [];
  } catch {
    return [];
  }
}

/** 读取某张照片的缩略图 data URI（向后兼容旧测试或 stub）；未生成时返回 null。 */
export function readThumbnail(index: number): string | null {
  try {
    const uri = StateApi.thumbnail(index);
    return typeof uri === "string" && uri.length > 0 ? uri : null;
  } catch {
    return null;
  }
}

/** O(1) 读取某张照片的缩略图本地绝对路径（零磁盘读、零 Base64、清洗 \\?\ 前缀）；仅当旧桥/stub 缺失 thumbnailPath 时回退。 */
export function readThumbnailPath(index: number): string | null {
  try {
    const api = StateApi as unknown as { thumbnailPath?: (i: number) => unknown };
    if (typeof api.thumbnailPath === "function") {
      const p = api.thumbnailPath(index);
      if (typeof p === "string" && p.length > 0) {
        return stripExtendedWindowsPrefix(p);
      }
      return null;
    }
  } catch {
    return null;
  }
  return readThumbnail(index);
}

/** 按当前可见总数重建整份清单（display_order）。 */
export function loadAllItems(total: number): GridItem[] {
  if (total <= 0) return [];
  const out: GridItem[] = [];
  let offset = 0;
  while (offset < total) {
    const page = readItems(offset, PAGE_SIZE);
    if (page.length === 0) break;
    for (const it of page) out.push(it);
    offset += page.length;
  }
  return out;
}

/** 从 Picker.pickFolder 选中的文件列表里推导所选文件夹路径（全平台统一口径）。 */
export const folderPathOf = pickedFolderPath;

/** 打开目录：优先用系统原生文件夹选择器（降级 Picker.pickFolder），再调 TaskApi.openDirectory 并启动缩略图任务。 */
export async function openDirectoryFlow(): Promise<boolean> {
  const folder = await pickFolderDialog({ title: "打开文件夹" });
  if (folder == null || folder.length === 0) return false;
  let result: unknown;
  try {
    result = TaskApi.openDirectory(JSON.stringify({ path: folder, recursive: true }));
  } catch {
    return false;
  }
  if (!isCommandOk(result)) return false;
  try {
    TaskApi.buildThumbnails();
  } catch {
    // 缩略图任务启动失败不影响目录已打开
  }
  return true;
}

/** 读取第一张选中照片及选中索引集合（StateApi.selectionInfo）。 */
export function readSelectionInfo(): { index?: number; path?: string; selectedIndices?: number[] } | null {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return null;
    const raw = api.selectionInfo();
    return raw != null && typeof raw === "object"
      ? (raw as { index?: number; path?: string; selectedIndices?: number[] })
      : null;
  } catch {
    return null;
  }
}

/** 按单格解耦的选中态信号表：点击单张照片只通知选中状态实际反转的 1-2 个单元格，避免整视口重算。 */
const cellSelectedSignals = new Map<number, Signal<boolean>>();

/** 读取单个索引的选中态（仅订阅该索引自己的信号）。 */
function isCellSelected(idx: number): boolean {
  let sig = cellSelectedSignals.get(idx);
  if (sig == null) {
    sig = signal(gridSelection.indices.has(idx));
    cellSelectedSignals.set(idx, sig);
  }
  return sig();
}

/** 按集合差异更新选中态信号表：单选/切换 O(Δ)，全选 O(已挂载单元格数)。 */
function commitSelectedSet(next: Set<number>): void {
  const prev = gridSelection.indices;
  gridSelection.indices = next;
  batch(() => {
    if (next.size + prev.size <= cellSelectedSignals.size) {
      for (const idx of prev) {
        if (!next.has(idx)) {
          const sig = cellSelectedSignals.get(idx);
          if (sig != null) sig.set(false);
        }
      }
      for (const idx of next) {
        if (!prev.has(idx)) {
          const sig = cellSelectedSignals.get(idx);
          if (sig != null) sig.set(true);
        }
      }
    } else {
      for (const [idx, sig] of cellSelectedSignals) {
        sig.set(next.has(idx));
      }
    }
  });
}

/** 网格选中态：StateApi 只给选中计数与主选信息，这里按本地交互记录选中下标。 */
export const gridSelection = {
  indices: new Set<number>(),
  anchor: null as number | null,
  revision: -1,
  /** 按最近的选中命令更新本地集合（SelectRange 优先按当前视觉 display_order 切片）；返回新的集合。 */
  apply(
    kind: "SelectSingle" | "ToggleSelect" | "SelectRange",
    index: number,
    total: number,
    displayOrder?: readonly number[],
  ): Set<number> {
    const next = new Set<number>();
    if (kind === "SelectSingle") {
      next.add(index);
      this.anchor = index;
    } else if (kind === "ToggleSelect") {
      for (const i of this.indices) next.add(i);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      this.anchor = index;
    } else {
      const anchorIdx = this.anchor ?? index;
      const anchorPos = displayOrder != null && displayOrder.length > 0 ? displayOrder.indexOf(anchorIdx) : -1;
      const targetPos = displayOrder != null && displayOrder.length > 0 ? displayOrder.indexOf(index) : -1;
      if (anchorPos >= 0 && targetPos >= 0 && displayOrder != null) {
        const lo = Math.min(anchorPos, targetPos);
        const hi = Math.max(anchorPos, targetPos);
        for (let p = lo; p <= hi; p += 1) {
          next.add(displayOrder[p]);
        }
      } else {
        const start = Math.max(0, Math.min(anchorIdx, index));
        const end = Math.min(Math.max(0, total - 1), Math.max(anchorIdx, index));
        for (let i = start; i <= end; i += 1) next.add(i);
      }
      if (this.anchor == null) this.anchor = index;
    }
    commitSelectedSet(next);
    return next;
  },
  /** 全选当前结果。 */
  selectAll(total: number): Set<number> {
    const next = new Set<number>();
    for (let i = 0; i < total; i += 1) next.add(i);
    if (this.anchor == null && total > 0) this.anchor = 0;
    commitSelectedSet(next);
    return next;
  },
  /** 清空选中。 */
  clear(): Set<number> {
    this.anchor = null;
    commitSelectedSet(new Set<number>());
    return this.indices;
  },
};

/** 列表项：保留规范索引。 */
type Row = { key: string; item: GridItem };

/** 按目录缓存缩略图绝对路径（严禁存 Base64）及按 thumbCount 去重的未就绪负缓存；切目录时清空。 */
let thumbCacheDir: string | null = null;
const thumbPathCache = new Map<string, string>();
const thumbMissAtCount = new Map<string, number>();

/** 视口缩略图优先调度去重窗口（半开区间 [start, end)）。 */
let lastPriorityDir: string | null = null;
let lastPriorityStart = -1;
let lastPriorityEnd = -1;

function resetThumbCachesForDir(dir: string | null): void {
  if (dir === thumbCacheDir) return;
  thumbPathCache.clear();
  thumbMissAtCount.clear();
  if (cellSelectedSignals.size > 0) {
    cellSelectedSignals.clear();
  }
  cancelPendingCellPress();
  thumbCacheDir = dir;
  lastPriorityDir = null;
  lastPriorityStart = -1;
  lastPriorityEnd = -1;
}

/** 通知后台缩略图调度器优先处理可见区间 [start, end)（半开区间，自动钳制与去重）。 */
function requestPriorityThumbRange(dir: string | null, start: number, end: number, total: number): void {
  if (dir == null || total <= 0) return;
  const lo = Math.max(0, Math.min(total, Math.floor(start)));
  const hi = Math.max(lo, Math.min(total, Math.ceil(end)));
  if (hi <= lo) return;
  if (dir === lastPriorityDir && lo === lastPriorityStart && hi === lastPriorityEnd) return;
  lastPriorityDir = dir;
  lastPriorityStart = lo;
  lastPriorityEnd = hi;
  try {
    const api = TaskApi as unknown as { prioritizeThumbRange?: (s: number, e: number) => unknown };
    if (typeof api.prioritizeThumbRange === "function") {
      api.prioritizeThumbRange(lo, hi);
    }
  } catch {
    // 调度器未启动或 stub 缺失时忽略
  }
}

/** 解析某张照片的缩略图路径：正缓存 -> item.thumbPath -> 按 thumbCount 负缓存 -> StateApi.thumbnailPath；清洗 Windows \\?\ 前缀。 */
function resolveThumbnail(item: GridItem, dir: string | null, thumbCount: number): string | null {
  resetThumbCachesForDir(dir);
  const key = item.path && item.path.length > 0 ? stripExtendedWindowsPrefix(item.path) : String(item.index);
  const cached = thumbPathCache.get(key);
  if (cached != null) return cached;
  const rawInline =
    typeof item.thumbPath === "string" && item.thumbPath.length > 0
      ? item.thumbPath
      : typeof item.thumb === "string" && item.thumb.length > 0
        ? item.thumb
        : null;
  const inlinePath = rawInline != null ? (rawInline.startsWith("data:") ? rawInline : stripExtendedWindowsPrefix(rawInline)) : null;
  if (inlinePath != null) {
    if (!inlinePath.startsWith("data:")) {
      thumbPathCache.set(key, inlinePath);
    }
    thumbMissAtCount.delete(key);
    return inlinePath;
  }
  if (thumbMissAtCount.get(key) === thumbCount) return null;
  const uri = readThumbnailPath(item.index);
  if (uri != null) {
    if (!uri.startsWith("data:")) {
      thumbPathCache.set(key, uri);
    }
    thumbMissAtCount.delete(key);
    return uri;
  }
  thumbMissAtCount.set(key, thumbCount);
  return null;
}

/** 色标圆点主题令牌（只用 theme.json 令牌，不写字面色）。 */
function colorLabelToken(label: string | undefined): string | null {
  switch (label) {
    case "red":
      return token("chart-5");
    case "yellow":
      return token("chart-1");
    case "green":
      return token("chart-2");
    case "blue":
      return token("chart-3");
    case "purple":
      return token("chart-4");
    default:
      return null;
  }
}

/** 提取顶部格式或时长角标文案（如 RW2 / ARW / 01:23 / 音频）。 */
function formatPillOf(item: GridItem): string | null {
  const isAudio = isAudioItem(item);
  if ((item.isVideo || isAudio) && typeof item.durationSec === "number" && Number.isFinite(item.durationSec) && item.durationSec > 0) {
    const secs = Math.floor(item.durationSec);
    const m = Math.floor(secs / 60);
    const s = secs % 60;
    return String(m).padStart(2, "0") + ":" + String(s).padStart(2, "0");
  }
  if (isAudio) return "音频";
  if (typeof item.format === "string" && item.format.trim().length > 0) {
    return item.format.trim().toUpperCase();
  }
  const dot = item.name.lastIndexOf(".");
  if (dot >= 0 && dot < item.name.length - 1) {
    const ext = item.name.slice(dot + 1).toLowerCase();
    if (RAW_EXTS.has(ext) || VIDEO_EXTS.has(ext)) {
      return ext.toUpperCase();
    }
  }
  return null;
}

/** 紧凑文件大小（如 64.6M / 261K）。 */
function formatSizeCompact(size: number | null | undefined): string | null {
  if (typeof size !== "number" || !Number.isFinite(size) || size < 0) return null;
  if (size === 0) return "0B";
  if (size >= 1024 * 1024) return (size / (1024 * 1024)).toFixed(1) + "M";
  if (size >= 1024) return String(Math.round(size / 1024)) + "K";
  return String(Math.round(size)) + "B";
}

/** 光学参数注脚行（如 500 mm 1/250）。 */
function telemetryLineOf(item: GridItem): string | null {
  const parts: string[] = [];
  if (typeof item.focalLengthMm === "number" && Number.isFinite(item.focalLengthMm) && item.focalLengthMm > 0) {
    parts.push(item.focalLengthMm.toFixed(0) + " mm");
  }
  if (typeof item.shutterSpeed === "string" && item.shutterSpeed.trim().length > 0) {
    parts.push(item.shutterSpeed.trim());
  }
  return parts.length > 0 ? parts.join("  ") : null;
}

/**
 * 网格画布配色：避免 `gray18`/`mid_gray` 平铺中灰冲淡深/浅主题对比度（#9 #7），
 * 仅在关灯模式或用户显式选择 black/charcoal 时使用对应暗房背景。
 */
function gridCanvasTokens(snap: Snapshot): ViewingCanvasTokens {
  const lightsOut = snap.lightsOut ?? "off";
  const bgPref = snap.settings?.viewingBackground ?? "follow_theme";
  if (lightsOut !== "off" || bgPref === "black" || bgPref === "charcoal") {
    return viewingCanvasTokens(bgPref, lightsOut);
  }
  return viewingCanvasTokens("follow_theme", "off");
}

/** GPUI 标定网格卡片：3:2 容器、鸟体裁切视图、淘汰全不透明角标、2px 选中外框与 1-2 行注脚。 */
function GridCell(props: {
  row: () => Row;
  canvas: () => ViewingCanvasTokens;
  birdCrop: () => boolean;
  readThumbDir: () => string | null;
  readThumbCount: () => number;
  onPressDown: (item: GridItem, e: PressEvent) => void;
  onPress: (item: GridItem, e: PressEvent) => void;
  onContextMenu: (item: GridItem, e: ContextMenuEvent) => void;
}) {
  const item = () => props.row().item;
  const selected = computed(() => isCellSelected(props.row().item.index));
  const thumbUri = computed<string | null>(() =>
    resolveThumbnail(props.row().item, props.readThumbDir(), props.readThumbCount()),
  );
  const birdCropLayout = computed<BirdCropImageLayout | null>(() => {
    if (!props.birdCrop()) return null;
    const cur = props.row().item;
    return computeBirdCropLayout(cur.subjectBbox, cur.width, cur.height, GRID_THUMB_ASPECT);
  });
  const isPicked = computed(() => props.row().item.flag === "pick");
  const isRejected = computed(() => props.row().item.flag === "reject");
  const isAudio = computed(() => isAudioItem(props.row().item));
  const protectionBadge = computed(() => protectionBadgeOf(props.row().item.protection));
  const recogBadge = computed(() => recognitionBadgeOf(props.row().item.recognitionStatus));
  const colorDot = computed(() => colorLabelToken(props.row().item.colorLabel));
  const formatPill = computed(() => formatPillOf(props.row().item));
  const sizeText = computed(() => formatSizeCompact(props.row().item.size));
  const telemetry = computed(() => telemetryLineOf(props.row().item));
  const displayName = computed(() => {
    const cur = props.row().item;
    return typeof cur.taxonName === "string" && cur.taxonName.length > 0 ? cur.taxonName : cur.name;
  });
  const secondaryText = computed(() => {
    const tel = telemetry();
    if (tel != null) return tel;
    const cur = props.row().item;
    return displayName() !== cur.name ? cur.name : "";
  });
  const stackCount = computed(() => {
    const n = props.row().item.stackSize;
    return typeof n === "number" && Number.isFinite(n) && n > 1 ? Math.floor(n) : 0;
  });
  const adjusted = computed(() => props.row().item.hasAdjustments === true);
  const cropped = computed(() => props.row().item.hasCrop === true);
  const isZeroByte = computed(() => props.row().item.size === 0);
  const scoreText = computed(() => {
    const q = props.row().item.qualityScore;
    return typeof q === "number" && Number.isFinite(q) && q > 0 ? "Q" + String(Math.round(q)) : null;
  });
  const ratingNum = computed(() => {
    const r = props.row().item.rating;
    return typeof r === "number" && Number.isFinite(r) && r > 0 ? Math.floor(r) : 0;
  });

  return (
    <View
      testID={"grid-cell-" + String(item().index)}
      accessible
      role="button"
      accessibilityLabel={item().name}
      accessibilityState={{ selected: selected() }}
      onPressDown={(e) => props.onPressDown(item(), e)}
      onPress={(e) => props.onPress(item(), e)}
      onContextMenu={(e) => props.onContextMenu(item(), e)}
      style={{
        width: "100%",
        minWidth: 0,
        minHeight: 0,
        flexDirection: "column",
        gap: 5,
        padding: 5,
        borderRadius: RADIUS.inner,
        backgroundColor: props.canvas().isFixedDark ? props.canvas().well : token("card"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: selected() ? token("primary") : token("border"),
        outlineWidth: selected() ? 2 : 0,
        outlineColor: selected() ? token("primary") : "transparent",
        outlineStyle: "solid",
        outlineOffset: -2,
      }}
      hoverStyle={{ borderColor: selected() ? token("primary") : token("zone-a-hover-border") }}
    >
      <View
        accessible={false}
        style={{
          position: "relative",
          width: "100%",
          aspectRatio: 1.5,
          minHeight: 0,
          alignItems: "center",
          justifyContent: "center",
          overflow: "hidden",
          borderRadius: RADIUS.inner,
          backgroundColor: props.canvas().well,
        }}
      >
        <If
          when={thumbUri() != null}
          else={
            <View style={{ alignItems: "center", justifyContent: "center", opacity: isRejected() ? 0.48 : 1 }}>
              <Icon name={isAudio() ? "dot" : "image"} size={20} color={props.canvas().inkMuted} />
            </View>
          }
        >
          {() => {
            const crop = birdCropLayout();
            return (
              <Image
                testID={"grid-thumb-" + String(item().index)}
                src={thumbUri() ?? ""}
                style={
                  crop != null
                    ? {
                        position: "absolute",
                        left: crop.leftPct as `${number}%`,
                        top: crop.topPct as `${number}%`,
                        width: crop.widthPct as `${number}%`,
                        height: crop.heightPct as `${number}%`,
                        objectFit: "fill",
                        opacity: isRejected() ? 0.48 : 1,
                      }
                    : {
                        position: "absolute",
                        top: 0,
                        left: 0,
                        right: 0,
                        bottom: 0,
                        objectFit: "contain",
                        opacity: isRejected() ? 0.48 : 1,
                      }
                }
              />
            );
          }}
        </If>
        <View
          accessible={false}
          style={{
            position: "absolute",
            top: 5,
            left: 5,
            right: 5,
            overflow: "hidden",
            flexDirection: "row",
            alignItems: "center",
            gap: 3,
          }}
        >
          <If when={formatPill() != null}>
            {() => (
              <View
                testID={"grid-format-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("zone-a-badge-bg"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>
                  {formatPill() ?? ""}
                </Text>
              </View>
            )}
          </If>
          <If when={adjusted()}>
            {() => (
              <View
                testID={"grid-adjusted-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("zone-a-badge-bg"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>{"已调"}</Text>
              </View>
            )}
          </If>
          <If when={cropped()}>
            {() => (
              <View
                testID={"grid-crop-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("zone-a-badge-bg"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>{"裁"}</Text>
              </View>
            )}
          </If>
          <If when={birdCropLayout() != null}>
            {() => (
              <View
                testID={"grid-bird-focused-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("primary"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary-foreground") }}>{"鸟体"}</Text>
              </View>
            )}
          </If>
          <If when={isAudio()}>
            {() => (
              <View
                testID={"grid-audio-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("primary"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary-foreground") }}>{"音频"}</Text>
              </View>
            )}
          </If>
          <If when={recogBadge() != null}>
            {() => (
              <View
                testID={"grid-recog-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: String(token(recogBadge()!.bgToken as Parameters<typeof token>[0])),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: String(token(recogBadge()!.fgToken as Parameters<typeof token>[0])) }}>
                  {recogBadge()!.label}
                </Text>
              </View>
            )}
          </If>
        </View>
        <View
          accessible={false}
          style={{
            position: "absolute",
            top: 5,
            right: 5,
            flexDirection: "row",
            alignItems: "center",
            gap: 3,
          }}
        >
          <If when={protectionBadge() != null}>
            {() => (
              <View
                testID={"grid-protection-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: String(token(protectionBadge()!.colorToken as Parameters<typeof token>[0])),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary-foreground") }}>
                  {protectionBadge()!.label}
                </Text>
              </View>
            )}
          </If>
          <If when={item().isLifer === true}>
            {() => (
              <View
                testID={"grid-lifer-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("pitta-success"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary-foreground") }}>{"新种"}</Text>
              </View>
            )}
          </If>
          <If when={scoreText() != null}>
            {() => (
              <View
                testID={"grid-score-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("zone-a-badge-bg"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>{scoreText() ?? ""}</Text>
              </View>
            )}
          </If>
          <If when={isZeroByte()}>
            {() => (
              <View
                testID={"grid-empty-file-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("pitta-danger"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("pitta-danger-foreground") }}>{"空文件"}</Text>
              </View>
            )}
          </If>
          <If when={stackCount() > 1}>
            {() => (
              <View
                testID={"grid-stack-" + String(item().index)}
                style={{
                  paddingHorizontal: 4,
                  height: 17,
                  justifyContent: "center",
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("zone-a-badge-bg"),
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("zone-a-badge-fg") }}>{"×" + String(stackCount())}</Text>
              </View>
            )}
          </If>
        </View>
        <If when={isRejected()}>
          {() => (
            <View
              testID={"grid-reject-" + String(item().index)}
              accessible={false}
              style={{
                position: "absolute",
                bottom: 6,
                right: 6,
                width: 20,
                height: 20,
                borderRadius: 10,
                alignItems: "center",
                justifyContent: "center",
                backgroundColor: token("pitta-danger"),
              }}
            >
              <Icon name="close" size={12} strokeWidth={2.4} color={token("pitta-danger-foreground")} />
            </View>
          )}
        </If>
      </View>
      <View style={{ width: "100%", paddingHorizontal: 2, flexDirection: "column", gap: 2 }}>
        <View style={{ width: "100%", minHeight: 18, flexDirection: "row", alignItems: "center", gap: 4 }}>
          <If when={colorDot() != null}>
            {() => (
              <View
                testID={"grid-color-" + String(item().index)}
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  flexShrink: 0,
                  backgroundColor: colorDot() ?? "transparent",
                }}
              />
            )}
          </If>
          <Text
            style={{
              flex: 1,
              minWidth: 0,
              numberOfLines: 1,
              textOverflow: "ellipsis",
              fontSize: TEXT.caption,
              fontWeight: "500",
              color: props.canvas().isFixedDark ? props.canvas().ink : token("foreground"),
            }}
          >
            {displayName()}
          </Text>
          <If when={isPicked() || ratingNum() > 0}>
            {() => (
              <View style={{ flexShrink: 0, flexDirection: "row", alignItems: "center", gap: 5 }}>
                <If when={isPicked()}>
                  {() => (
                    <View
                      testID={"grid-pick-" + String(item().index)}
                      accessible={false}
                      style={{ alignItems: "center", justifyContent: "center" }}
                    >
                      <Icon name="flag" size={12} strokeWidth={2} color={token("color-pick")} />
                    </View>
                  )}
                </If>
                <If when={ratingNum() > 0}>
                  {() => (
                    <View
                      testID={"grid-rating-" + String(item().index)}
                      accessible={false}
                      style={{ flexDirection: "row", alignItems: "center", gap: 2 }}
                    >
                      <Icon name="star" size={12} strokeWidth={2} color={token("color-rating")} />
                      <Text
                        style={{
                          fontSize: TEXT.caption,
                          fontWeight: "600",
                          color: token("color-rating"),
                          fontVariant: ["tabular-nums"],
                        }}
                      >
                        {String(ratingNum())}
                      </Text>
                    </View>
                  )}
                </If>
              </View>
            )}
          </If>
        </View>
        <View style={{ width: "100%", minHeight: 16, flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 4 }}>
          <Text
            style={{
              flex: 1,
              minWidth: 0,
              numberOfLines: 1,
              textOverflow: "ellipsis",
              fontSize: TEXT.caption,
              color: props.canvas().isFixedDark ? props.canvas().inkMuted : token("muted-foreground"),
              fontVariant: ["tabular-nums"],
            }}
          >
            {secondaryText()}
          </Text>
          <If when={sizeText() != null}>
            {() => (
              <Text
                style={{
                  flexShrink: 0,
                  fontSize: TEXT.caption,
                  color: props.canvas().isFixedDark ? props.canvas().inkMuted : token("muted-foreground"),
                  fontVariant: ["tabular-nums"],
                }}
              >
                {sizeText() ?? ""}
              </Text>
            )}
          </If>
        </View>
      </View>
    </View>
  );
}

/** 缩略图生成进度条：仅在未完成且任务未停止时显示（#9 #15）。 */
function shouldShowThumbProgress(snap: Snapshot, done: number, total: number): boolean {
  if (total <= 0) return false;
  if (done >= total) return false;
  const thumbTask = Array.isArray(snap.tasks) ? snap.tasks.find((t) => t.key === "thumb") : undefined;
  if (thumbTask != null && thumbTask.running === false) return false;
  return true;
}

function ThumbProgress(props: { done: number; total: number }) {
  const done = Math.max(0, Math.min(props.done, props.total));
  const percent = props.total > 0 ? Math.round((done / props.total) * 100) : 100;
  return (
    <View testID="grid-progress" style={{ flexDirection: "row", alignItems: "center", gap: 8, paddingHorizontal: 10, paddingVertical: 4, backgroundColor: token("background"), borderBottomWidth: HAIRLINE, borderStyle: "solid", borderColor: token("border") }}>
      <Text testID="grid-progress-text" style={textStyle("caption", "muted-foreground")}>
        {"缩略图 " + String(done) + "/" + String(props.total)}
      </Text>
      <View style={{ flex: 1, height: 3, borderRadius: 1.5, backgroundColor: token("muted"), overflow: "hidden" }}>
        <View testID="grid-progress-fill" style={{ width: `${percent}%`, height: 3, borderRadius: 1.5, backgroundColor: token("primary") }} />
      </View>
    </View>
  );
}

/** 计算影响行列表重建的快照键（包含全部筛选、排序与叠放条件）。 */
function rowsKeyOf(snap: Snapshot): string {
  return [
    snap.currentDir ?? "",
    snap.items,
    visibleCountOf(snap),
    snap.sortBy ?? "",
    snap.sortDirection ?? "",
    snap.hasActiveFilter ? "1" : "0",
    snap.mediaKind ?? "",
    snap.quickFilter ?? "",
    snap.stackMode ?? "",
    snap.batchIgnoreFilter ? "1" : "0",
    snap.searchQuery ?? "",
    snap.minRating ?? 0,
    snap.activeSpeciesFilter ?? "",
    snap.activeLocationFilter ?? "",
  ].join("|");
}

/** 判断状态事件是否触及管线域（缩略图流式提交只碰 library，不重建整表）。 */
function shouldForceReloadRows(ev: StateEventSummary | null | undefined): boolean {
  const domains = ev?.domains;
  if (!Array.isArray(domains)) return false;
  return domains.includes("pipeline");
}

/** 判断后台任务进度/运行态是否变更（供语义向量提取进度条实时刷新）。 */
function tasksChanged(prevTasks: Snapshot["tasks"], nextTasks: Snapshot["tasks"]): boolean {
  const a = Array.isArray(prevTasks) ? prevTasks : [];
  const b = Array.isArray(nextTasks) ? nextTasks : [];
  if (a.length !== b.length) return true;
  for (let i = 0; i < a.length; i += 1) {
    const ta = a[i];
    const tb = b[i];
    if (
      ta?.key !== tb?.key ||
      ta?.running !== tb?.running ||
      ta?.done !== tb?.done ||
      ta?.total !== tb?.total ||
      ta?.state !== tb?.state
    ) {
      return true;
    }
  }
  return false;
}

/** 判断网格外框/筛选栏/列表结构依赖的快照字段是否变更。 */
function gridDisplayChanged(prev: Snapshot, next: Snapshot): boolean {
  return (
    prev.revision !== next.revision ||
    prev.semanticBarOpen !== next.semanticBarOpen ||
    prev.selected !== next.selected ||
    prev.currentDir !== next.currentDir ||
    prev.items !== next.items ||
    visibleCountOf(prev) !== visibleCountOf(next) ||
    prev.columns !== next.columns ||
    prev.sortBy !== next.sortBy ||
    prev.sortDirection !== next.sortDirection ||
    prev.hasActiveFilter !== next.hasActiveFilter ||
    prev.mediaKind !== next.mediaKind ||
    prev.quickFilter !== next.quickFilter ||
    prev.stackMode !== next.stackMode ||
    prev.batchIgnoreFilter !== next.batchIgnoreFilter ||
    prev.searchQuery !== next.searchQuery ||
    prev.minRating !== next.minRating ||
    prev.activeSpeciesFilter !== next.activeSpeciesFilter ||
    prev.activeLocationFilter !== next.activeLocationFilter ||
    prev.removableDir !== next.removableDir ||
    prev.skipRawOnRemovable !== next.skipRawOnRemovable ||
    prev.lightsOut !== next.lightsOut ||
    prev.settings?.viewingBackground !== next.settings?.viewingBackground ||
    tasksChanged(prev.tasks, next.tasks)
  );
}

/** 网格视图外壳：复用共享状态总线，零冗余 StateApi.shell() 读取。 */
export function GridView(props: { snapshot: Snapshot }) {
  const initialSnap = readBusSnapshot() ?? readMergedSnapshot();
  const initialDir = typeof initialSnap.currentDir === "string" && initialSnap.currentDir.length > 0 ? initialSnap.currentDir : null;
  resetThumbCachesForDir(initialDir);
  syncSelectionFromSnapshot(initialSnap);
  let lastRowsKey = rowsKeyOf(initialSnap);
  let autoThumbKey = "";
  let lastAutoSelectDir: string | null = null;
  const initialVisible = visibleCountOf(initialSnap);
  const initialRows: Row[] =
    hasDirectory(initialSnap) && initialVisible > 0
      ? loadAllItems(initialVisible).map((item) => ({ key: String(item.index), item }))
      : [];

  const live = signal<Snapshot>(initialSnap);
  const rows = signal<Row[]>(initialRows);
  const thumbDirSig = signal<string | null>(initialDir);
  const thumbCountSig = signal<number>(initialSnap.thumbCount ?? 0);
  const scrollRequestSig = signal<{ pos: number; seq: number } | null>(null);
  let scrollSeq = 0;
  let lastPointerAnchor: number | null = null;
  let lastObservedAnchor: number | null = gridSelection.anchor;
  const requestScrollTo = (pos: number) => {
    if (pos < 0) return;
    scrollSeq += 1;
    scrollRequestSig.set({ pos, seq: scrollSeq });
  };

  const maybeAutoSelectFirst = (snap: Snapshot, dir: string | null, currentRows: Row[]) => {
    if (dir == null || currentRows.length === 0) {
      if (dir == null) lastAutoSelectDir = null;
      return;
    }
    if (lastAutoSelectDir === dir) return;
    lastAutoSelectDir = dir;
    if ((snap.selected ?? 0) === 0) {
      const firstIndex = currentRows[0].item.index;
      gridSelection.apply("SelectSingle", firstIndex, currentRows.length);
      lastPointerAnchor = null;
      lastObservedAnchor = firstIndex;
      requestScrollTo(0);
      const result = dispatchState({ kind: "SelectSingle", index: firstIndex }) as { ok?: unknown; revision?: unknown } | null;
      if (result != null && typeof result.revision === "number" && Number.isFinite(result.revision)) {
        gridSelection.revision = result.revision;
      }
      if (result != null && result.ok === true) {
        syncStateBusNow({ domains: ["selection", "view"] });
      }
    }
  };

  const maybeAutoThumb = (snap: Snapshot, dir: string | null) => {
    if (!hasDirectory(snap)) {
      autoThumbKey = "";
      return;
    }
    if (snap.items > 0 && (snap.thumbCount ?? 0) === 0) {
      const activeThumb = Array.isArray(snap.tasks) && snap.tasks.some((t) => t.key === "thumb" && t.running);
      const fallbackKey = (dir ?? "") + "|" + String(snap.items);
      if (!activeThumb && autoThumbKey !== fallbackKey) {
        autoThumbKey = fallbackKey;
        try {
          TaskApi.buildThumbnails();
        } catch {
          // 兜底触发缩略图任务失败不影响当前网格展示
        }
      }
    }
  };

  maybeAutoThumb(initialSnap, initialDir);
  if (initialDir != null && initialRows.length > 0 && (initialSnap.selected ?? 0) === 0) {
    queueMicrotask(() => {
      maybeAutoSelectFirst(initialSnap, initialDir, rows());
    });
  }
  if (initialDir != null && initialSnap.items > 0 && (initialSnap.thumbCount ?? 0) < initialSnap.items) {
    requestPriorityThumbRange(initialDir, 0, columnsOf(initialSnap) * 6, initialSnap.items);
  }

  const applySnapshot = (snap: Snapshot, forceRows: boolean) => {
    const dir = typeof snap.currentDir === "string" && snap.currentDir.length > 0 ? snap.currentDir : null;
    resetThumbCachesForDir(dir);
    if (!hasDirectory(snap) && cellSelectedSignals.size > 0) {
      cellSelectedSignals.clear();
    }
    syncSelectionFromSnapshot(snap);
    const key = rowsKeyOf(snap);
    const rowsReloaded = forceRows || key !== lastRowsKey;
    const vis = visibleCountOf(snap);
    if (rowsReloaded) {
      lastPointerAnchor = null;
      lastRowsKey = key;
      const nextRows = hasDirectory(snap) && vis > 0 ? loadAllItems(vis).map((item) => ({ key: String(item.index), item })) : [];
      rows.set(nextRows);
      maybeAutoSelectFirst(snap, dir, nextRows);
    }
    if (gridSelection.anchor !== lastObservedAnchor) {
      const nextAnchor = gridSelection.anchor;
      lastObservedAnchor = nextAnchor;
      if (nextAnchor != null && nextAnchor === lastPointerAnchor) {
        lastPointerAnchor = null;
      } else {
        lastPointerAnchor = null;
        if (nextAnchor != null) {
          const pos = rows().findIndex((r) => r.item.index === nextAnchor);
          if (pos >= 0) {
            requestScrollTo(pos);
          }
        }
      }
    }
    maybeAutoThumb(snap, dir);
    const nextThumbCount = snap.thumbCount ?? 0;
    if (rowsReloaded && nextThumbCount === 0) {
      thumbMissAtCount.clear();
      lastPriorityStart = -1;
      lastPriorityEnd = -1;
    }
    if (thumbDirSig() !== dir) thumbDirSig.set(dir);
    if (thumbCountSig() !== nextThumbCount) thumbCountSig.set(nextThumbCount);
    if (gridDisplayChanged(live(), snap)) {
      live.set(snap);
    }
    if (dir != null && snap.items > 0 && nextThumbCount < snap.items) {
      const cols = columnsOf(snap);
      if (rowsReloaded) {
        requestPriorityThumbRange(dir, 0, cols * 6, snap.items);
      } else if (gridSelection.anchor != null) {
        const focus = gridSelection.anchor;
        if (focus < lastPriorityStart || focus >= lastPriorityEnd) {
          requestPriorityThumbRange(dir, focus - cols, focus + cols * 3, snap.items);
        }
      }
    }
  };

  effect(() => {
    const stop = subscribeStateBus(
      (ev, snap) => {
        applySnapshot(snap, shouldForceReloadRows(ev));
      },
      { domains: ["library", "pipeline", "selection", "view", "tasks", "config"] },
    );
    return () => {
      flushPendingCellPressCommit();
      stop?.();
    };
  });

  return (
    <GridBody
      readSnapshot={live}
      readRows={rows}
      readThumbDir={thumbDirSig}
      readThumbCount={thumbCountSig}
      readScrollRequest={scrollRequestSig}
      onRequestScroll={(pos) => {
        lastPointerAnchor = null;
        requestScrollTo(pos);
      }}
      onPointerSelect={(itemIndex) => {
        lastPointerAnchor = itemIndex;
        lastObservedAnchor = itemIndex;
      }}
    />
  );
}

/** 打开目录失败提示（模块级信号，重渲染间保留）。 */
const gridOpenError = signal("");

/** 网格视图本体：无目录显示空态，有目录显示可滚动网格。 */
function GridBody(props: {
  readSnapshot: () => Snapshot;
  readRows: () => Row[];
  readThumbDir: () => string | null;
  readThumbCount: () => number;
  readScrollRequest: () => { pos: number; seq: number } | null;
  onRequestScroll: (pos: number) => void;
  onPointerSelect: (itemIndex: number) => void;
}) {
  const read = props.readSnapshot;
  const canvas = () => gridCanvasTokens(read());
  const birdCrop = () => shellUi.gridBirdCrop();
  let listRef: ListRef | null = null;
  let viewablePosSet = new Set<number>();
  let viewableMinPos = 0;
  let viewableMaxPos = -1;

  // 仅在显式非鼠标导航/外部切图请求时滚动，且已在视口内时不跳动。
  effect(() => {
    const req = props.readScrollRequest();
    if (req == null) return;
    const pos = req.pos;
    const len = untracked(() => props.readRows().length);
    if (pos < 0 || pos >= len || listRef == null) return;
    if (viewablePosSet.size > 0 && viewablePosSet.has(pos)) return;
    const viewPosition =
      viewablePosSet.size > 0 && pos < viewableMinPos
        ? 0
        : viewablePosSet.size > 0 && pos > viewableMaxPos
          ? 1
          : 0.5;
    listRef.scrollToIndex({ index: pos, animated: false, viewPosition });
  });

  const onViewableItemsChange = (info: { viewableItems: ViewToken<Row>[] }) => {
    const list = info?.viewableItems;
    const nextSet = new Set<number>();
    let minPos = Number.POSITIVE_INFINITY;
    let maxPos = -1;
    if (Array.isArray(list)) {
      for (const entry of list) {
        if (typeof entry.index === "number" && Number.isFinite(entry.index)) {
          nextSet.add(entry.index);
          if (entry.index < minPos) minPos = entry.index;
          if (entry.index > maxPos) maxPos = entry.index;
        }
      }
    }
    viewablePosSet = nextSet;
    viewableMinPos = Number.isFinite(minPos) ? minPos : 0;
    viewableMaxPos = maxPos;

    const total = totalOf(read());
    const dir = props.readThumbDir();
    if (dir == null || total <= 0 || props.readThumbCount() >= total) return;
    if (!Array.isArray(list) || list.length === 0) return;
    let minIdx = total;
    let maxIdx = -1;
    for (const entry of list) {
      const idx = entry.item?.item?.index ?? entry.index;
      if (typeof idx === "number" && Number.isFinite(idx)) {
        if (idx < minIdx) minIdx = idx;
        if (idx > maxIdx) maxIdx = idx;
      }
    }
    if (maxIdx >= minIdx) {
      const cols = columnsOf(read());
      requestPriorityThumbRange(dir, minIdx, maxIdx + 1 + cols * 2, total);
    }
  };

  const onPrefetch = (e: { first: number; last: number }) => {
    const total = totalOf(read());
    const dir = props.readThumbDir();
    if (dir == null || total <= 0 || props.readThumbCount() >= total) return;
    if (typeof e?.first === "number" && typeof e?.last === "number" && e.last >= e.first) {
      requestPriorityThumbRange(dir, e.first, e.last + 1, total);
    }
  };

  const onKeyDown = (e: { key: string; modifiers?: { control?: boolean; platform?: boolean } }) => {
    flushPendingCellPressCommit();
    if (e.key === "Escape") {
      clearGridSelection();
      return;
    }
    const list = props.readRows();
    if (list.length === 0) return;
    if ((e.key === "a" || e.key === "A") && (e.modifiers?.control === true || e.modifiers?.platform === true)) {
      lastPressIndex = null;
      lastPressAt = 0;
      const next = new Set<number>();
      for (const r of list) next.add(r.item.index);
      if (gridSelection.anchor == null && list.length > 0) gridSelection.anchor = list[0].item.index;
      commitSelectedSet(next);
      const result = dispatchState({ kind: "SelectAll" }) as { revision?: unknown } | null;
      if (result != null && typeof result.revision === "number" && Number.isFinite(result.revision)) {
        gridSelection.revision = result.revision;
      }
      return;
    }
    const cols = columnsOf(read());
    const curPos = (() => {
      if (gridSelection.anchor != null) {
        const found = list.findIndex((r) => r.item.index === gridSelection.anchor);
        if (found >= 0) return found;
      }
      return 0;
    })();
    let nextPos = curPos;
    if (e.key === "ArrowRight") nextPos = Math.min(list.length - 1, curPos + 1);
    else if (e.key === "ArrowLeft") nextPos = Math.max(0, curPos - 1);
    else if (e.key === "ArrowDown") nextPos = Math.min(list.length - 1, curPos + cols);
    else if (e.key === "ArrowUp") nextPos = Math.max(0, curPos - cols);
    else if (e.key === "Home") nextPos = 0;
    else if (e.key === "End") nextPos = list.length - 1;
    else return;
    if (nextPos === curPos) return;
    lastPressIndex = null;
    lastPressAt = 0;
    const target = list[nextPos].item;
    gridSelection.apply("SelectSingle", target.index, list.length);
    props.onRequestScroll(nextPos);
    const result = dispatchState({ kind: "SelectSingle", index: target.index }) as { revision?: unknown } | null;
    if (result != null && typeof result.revision === "number" && Number.isFinite(result.revision)) {
      gridSelection.revision = result.revision;
    }
  };

  return (
    <View
      testID="grid-view"
      onKeyDown={onKeyDown}
      style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: canvas().bg }}
    >
      <FilterBar snapshot={read()} />
      <ActionBar snapshot={read()} />
      <If when={!hasDirectory(read())}>
        <View testID="grid-empty" style={{ flex: 1, alignItems: "center", justifyContent: "center", gap: 10, paddingHorizontal: 20, backgroundColor: token("background") }}>
          <EmptyState
            testID="grid-empty-state"
            icon="image"
            title="还没有打开目录"
            action={<Button testID="grid-open-directory" label="打开目录" variant="primary" onPress={onOpenDirectory} />}
          />
          <If when={readWelcomeRecents().length > 0}>
            {() => (
              <View testID="grid-welcome-recents" style={{ width: 320, maxWidth: "100%", flexDirection: "column", gap: 4 }}>
                <Text style={textStyle("caption", "muted-foreground", "600")}>{"最近打开"}</Text>
                <Each of={readWelcomeRecents()} key={(d) => d.path}>
                  {(d, idx) => (
                    <View
                      testID={"grid-welcome-recent-" + String(idx())}
                      accessible
                      role="button"
                      focusable
                      accessibilityLabel={d().name}
                      onPress={() => {
                        try {
                          const res = TaskApi.openDirectory(JSON.stringify({ path: d().path, recursive: true }));
                          if (isCommandOk(res)) {
                            TaskApi.buildThumbnails();
                          } else {
                            gridOpenError.set("打开目录失败");
                          }
                        } catch {
                          gridOpenError.set("打开目录失败");
                        }
                      }}
                      style={{
                        minHeight: 28,
                        paddingHorizontal: 10,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 6,
                        borderRadius: RADIUS.inner,
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("border"),
                        backgroundColor: token("card"),
                      }}
                      hoverStyle={{ backgroundColor: token("accent") }}
                    >
                      <Icon name="folder" size={12} color={token("muted-foreground")} />
                      <Text style={[{ flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: "ellipsis" }, textStyle("caption", "foreground")]}>
                        {d().name}
                      </Text>
                    </View>
                  )}
                </Each>
              </View>
            )}
          </If>
          <If when={gridOpenError().length > 0}>
            <Text testID="grid-open-error" style={textStyle("caption", "muted-foreground")}>
              {gridOpenError()}
            </Text>
          </If>
        </View>
      </If>
      <If when={hasDirectory(read()) && totalOf(read()) === 0}>
        <View testID="grid-no-photos" style={{ flex: 1, alignItems: "center", justifyContent: "center", backgroundColor: token("background") }}>
          <EmptyState testID="grid-no-photos-state" icon="image" title="目录里没有照片" />
        </View>
      </If>
      <If when={hasDirectory(read()) && totalOf(read()) > 0 && visibleCountOf(read()) === 0}>
        <View testID="grid-filtered-empty" style={{ flex: 1, alignItems: "center", justifyContent: "center", backgroundColor: token("background") }}>
          <EmptyState
            testID="grid-filtered-empty-state"
            icon="search"
            title="没有符合筛选条件的照片"
            action={<Button testID="grid-filtered-clear" label="清空筛选" variant="secondary" size="sm" onPress={() => dispatchState({ kind: "ClearAllFilters" })} />}
          />
        </View>
      </If>
      <If when={hasDirectory(read()) && visibleCountOf(read()) > 0}>
        <View
          testID="grid-content"
          focusable={false}
          onPress={(e) => clearGridSelectionFromBackground(e)}
          style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: canvas().bg }}
        >
          <If when={shouldShowThumbProgress(read(), props.readThumbCount(), totalOf(read()))}>
            <ThumbProgress done={props.readThumbCount()} total={totalOf(read())} />
          </If>
          <List
            ref={(el: ListRef | null) => {
              listRef = el;
            }}
            testID="grid-list"
            each={props.readRows()}
            numColumns={columnsOf(read())}
            estimatedItemSize={168}
            keyExtractor={(row: Row) => row.key}
            onViewableItemsChange={onViewableItemsChange}
            onPrefetch={onPrefetch}
            style={{ flex: 1, minHeight: 0, minWidth: 0, backgroundColor: canvas().bg }}
            contentStyle={{ padding: 14, rowGap: 12, columnGap: 12 }}
          >
            {(row) => {
              const readDisplayOrder = () => props.readRows().map((r) => r.item.index);
              return (
                <GridCell
                  row={row}
                  canvas={canvas}
                  birdCrop={birdCrop}
                  readThumbDir={props.readThumbDir}
                  readThumbCount={props.readThumbCount}
                  onPressDown={(item, e) => {
                    onCellPressDown(
                      item,
                      e,
                      totalOf(read()),
                      props.readThumbDir(),
                      columnsOf(read()),
                      props.readThumbCount(),
                      readDisplayOrder,
                      props.onPointerSelect,
                    );
                  }}
                  onPress={(item, e) => {
                    onCellPress(
                      item,
                      e,
                      totalOf(read()),
                      props.readThumbDir(),
                      columnsOf(read()),
                      props.readThumbCount(),
                      readDisplayOrder,
                      props.onPointerSelect,
                    );
                  }}
                  onContextMenu={(item, e) => onCellContextMenu(item, e, totalOf(read()))}
                />
              );
            }}
          </List>
        </View>
      </If>
    </View>
  );
}

/** 是否有当前目录。 */
function hasDirectory(snap: Snapshot): boolean {
  return typeof snap.currentDir === "string" && snap.currentDir.length > 0;
}

/** 网格列数（至少 1 列）。 */
function columnsOf(snap: Snapshot): number {
  return Math.max(1, Math.floor(snap.columns ?? 4));
}

/** 照片总数（目录全部照片）。 */
function totalOf(snap: Snapshot): number {
  return snap.items;
}

/** 可见照片总数（display_order 筛选后；缺失时回落到 items）。 */
function visibleCountOf(snap: Snapshot): number {
  return typeof snap.visible === "number" && Number.isFinite(snap.visible) ? Math.max(0, Math.floor(snap.visible)) : snap.items;
}

/** 按当前快照修订号同步选中集合。 */
function syncSelectionFromSnapshot(snap: Snapshot): void {
  // 若本地 onPressDown 已乐观高亮但 setTimeout(0) 尚未向引擎提交，忽略期间无关后台事件对选中集的回滚。
  if (hasUncommittedCellPress() && hasDirectory(snap)) return;
  const total = snap.items;
  const revision = snap.revision;
  const selectedCount = snap.selected ?? 0;
  if (gridSelection.revision === revision) return;
  gridSelection.revision = revision;
  if (selectedCount === 0) {
    gridSelection.anchor = null;
    if (gridSelection.indices.size > 0) commitSelectedSet(new Set<number>());
    return;
  }
  const info = readSelectionInfo();
  if (info != null && Array.isArray(info.selectedIndices) && info.selectedIndices.length > 0) {
    const valid = info.selectedIndices.filter((i): i is number => typeof i === "number" && Number.isFinite(i));
    if (valid.length > 0) {
      gridSelection.anchor = typeof info.index === "number" ? info.index : valid[0];
      const next = new Set<number>(valid);
      if (next.size !== gridSelection.indices.size || valid.some((i) => !gridSelection.indices.has(i))) {
        commitSelectedSet(next);
      }
      return;
    }
  }
  if (info != null && typeof info.index === "number" && selectedCount === 1) {
    gridSelection.anchor = info.index;
    if (gridSelection.indices.size !== 1 || !gridSelection.indices.has(info.index)) {
      commitSelectedSet(new Set<number>([info.index]));
    }
  } else if (selectedCount > 1 && visibleCountOf(snap) > 0 && selectedCount >= visibleCountOf(snap)) {
    const next = new Set<number>();
    const vis = loadAllItems(visibleCountOf(snap));
    for (const it of vis) next.add(it.index);
    if (next.size > 0) commitSelectedSet(next);
  } else if (gridSelection.indices.size > total) {
    commitSelectedSet(new Set<number>());
  }
}

type SelectionCommandKind = "SelectSingle" | "ToggleSelect" | "SelectRange";

type PendingCellPress = {
  index: number;
  kind: SelectionCommandKind;
  total: number;
  dir: string | null;
  cols: number;
  thumbCount: number;
  at: number;
  committed: boolean;
  timer: ReturnType<typeof setTimeout> | null;
};

let activeCellPress: PendingCellPress | null = null;
let lastPressIndex: number | null = null;
let lastPressAt = 0;
let cellPressInProgress = false;
const DOUBLE_CLICK_MS = 350;

/** 取消图库全部高亮选中状态并同步派发 DeselectAll。 */
export function clearGridSelection(): void {
  cancelPendingCellPress();
  lastPressIndex = null;
  lastPressAt = 0;
  const snap = readMergedSnapshot();
  if (gridSelection.indices.size === 0 && (snap.selected ?? 0) === 0) return;
  gridSelection.clear();
  const result = dispatchState({ kind: "DeselectAll" }) as { revision?: unknown } | null;
  if (result != null && typeof result.revision === "number" && Number.isFinite(result.revision)) {
    gridSelection.revision = result.revision;
  } else {
    gridSelection.revision = readMergedSnapshot().revision;
  }
}

/** 点图库空白画布或图库外非操作区域时取消选中（忽略右键与 Ctrl/Shift 修饰键，并防与单元格按下冲突）。 */
export function clearGridSelectionFromBackground(e?: Partial<PressEvent> | null): void {
  if (cellPressInProgress) return;
  if (isNonPrimaryPress(e as PressEvent | null | undefined)) return;
  const mod = e?.modifiers;
  if (mod != null && (mod.control || mod.platform || mod.shift)) return;
  clearGridSelection();
}

/** 过滤非主鼠标按键（右键/中键由 onContextMenu / onAuxClick 处理，避免破坏右键菜单）。 */
function isNonPrimaryPress(e: PressEvent | null | undefined): boolean {
  const btn = (e as (PressEvent & { button?: unknown }) | null | undefined)?.button;
  if (btn == null) return false;
  if (typeof btn === "number") return btn >= 2;
  if (typeof btn === "string") return btn !== "left" && btn !== "primary";
  return false;
}

/** 按修饰键推导选中命令种类。 */
function selectionKindOf(e: PressEvent | null | undefined): SelectionCommandKind {
  const mod = e?.modifiers;
  if (mod != null && mod.shift) return "SelectRange";
  if (mod != null && (mod.control || mod.platform)) return "ToggleSelect";
  return "SelectSingle";
}

function hasUncommittedCellPress(): boolean {
  return activeCellPress != null && !activeCellPress.committed;
}

function cancelPendingCellPress(): void {
  if (activeCellPress?.timer != null) {
    clearTimeout(activeCellPress.timer);
  }
  activeCellPress = null;
}

/** 向底层状态机提交选中命令并同步修订号。 */
function commitCellSelectionToEngine(
  kind: SelectionCommandKind,
  index: number,
  total: number,
  dir: string | null,
  cols: number,
  thumbCount: number,
): void {
  if (dir != null && total > 0 && thumbCount < total && (index < lastPriorityStart || index >= lastPriorityEnd)) {
    requestPriorityThumbRange(dir, index - cols, index + cols * 3, total);
  }
  const result = dispatchState({ kind, index }) as { revision?: unknown } | null;
  if (kind === "SelectRange") {
    const info = readSelectionInfo();
    if (info != null && Array.isArray(info.selectedIndices) && info.selectedIndices.length > 0) {
      const valid = info.selectedIndices.filter((i): i is number => typeof i === "number" && Number.isFinite(i));
      if (valid.length > 0) {
        commitSelectedSet(new Set<number>(valid));
      }
    }
  }
  if (result != null && typeof result.revision === "number" && Number.isFinite(result.revision)) {
    gridSelection.revision = result.revision;
  } else {
    gridSelection.revision = readMergedSnapshot().revision;
  }
}

/** 立即冲刷尚未执行的延迟选中提交（供 onPress / 键盘导航 / 右键菜单 / 卸载清理同步收敛）。 */
export function flushPendingCellPressCommit(): void {
  const pending = activeCellPress;
  if (pending == null || pending.committed) return;
  if (pending.timer != null) {
    clearTimeout(pending.timer);
    pending.timer = null;
  }
  pending.committed = true;
  commitCellSelectionToEngine(
    pending.kind,
    pending.index,
    pending.total,
    pending.dir,
    pending.cols,
    pending.thumbCount,
  );
}

/**
 * 单元格鼠标按下（onPressDown）：
 * 1. 同步更新本地 cellSelectedSignals（< 0.5ms，零 FFI，仅在 Shift 范围选时惰性计算 displayOrder）；
 * 2. 通过 setTimeout(..., 0) 将 dispatchState 让出到下一事件循环宏任务，使 GTK4 主循环优先绘制 2px 选中外框后再唤醒右侧面板订阅者。
 */
export function onCellPressDown(
  item: GridItem,
  e: PressEvent,
  total: number,
  dir: string | null,
  cols: number,
  thumbCount: number,
  readDisplayOrder?: () => readonly number[],
  onPointerSelect?: (itemIndex: number) => void,
): void {
  if (isNonPrimaryPress(e)) return;
  cellPressInProgress = true;
  queueMicrotask(() => {
    cellPressInProgress = false;
  });
  const kind = selectionKindOf(e);
  const index = item.index;

  if (activeCellPress != null && !activeCellPress.committed) {
    if (activeCellPress.kind === "SelectSingle" && kind === "SelectSingle") {
      if (activeCellPress.timer != null) {
        clearTimeout(activeCellPress.timer);
      }
      activeCellPress = null;
    } else {
      flushPendingCellPressCommit();
    }
  }

  onPointerSelect?.(index);
  const displayOrder = kind === "SelectRange" ? readDisplayOrder?.() : undefined;
  gridSelection.apply(kind, index, total, displayOrder);

  const entry: PendingCellPress = {
    index,
    kind,
    total,
    dir,
    cols,
    thumbCount,
    at: Date.now(),
    committed: false,
    timer: null,
  };
  activeCellPress = entry;
  entry.timer = setTimeout(() => {
    if (activeCellPress !== entry || entry.committed) return;
    entry.timer = null;
    entry.committed = true;
    commitCellSelectionToEngine(entry.kind, entry.index, entry.total, entry.dir, entry.cols, entry.thumbCount);
  }, 0);
}

/**
 * 单元格点击完成（onPress）：
 * - 若由之前 onPressDown 发起且定时器尚未触发，立即同步冲刷 dispatchState 并清除定时器（兼容 headless nsh test app.press 同步断言）；
 * - 若定时器在按住期间已提交，跳过重复派发；
 * - 若未经过 onPressDown（如键盘激活或无按下事件的测试路径），同步完成选中与引擎提交；
 * - 350ms 内无修饰双击同一单元进入预览。
 */
export function onCellPress(
  item: GridItem,
  e: PressEvent,
  total: number,
  dir: string | null,
  cols: number,
  thumbCount: number,
  readDisplayOrder?: () => readonly number[],
  onPointerSelect?: (itemIndex: number) => void,
): void {
  if (isNonPrimaryPress(e)) return;
  cellPressInProgress = true;
  queueMicrotask(() => {
    cellPressInProgress = false;
  });
  const kind = selectionKindOf(e);
  const index = item.index;
  const now = Date.now();

  const matched =
    activeCellPress != null &&
    activeCellPress.index === index &&
    activeCellPress.kind === kind &&
    now >= activeCellPress.at &&
    now - activeCellPress.at <= 1000
      ? activeCellPress
      : null;

  if (matched != null) {
    if (!matched.committed) {
      if (matched.timer != null) {
        clearTimeout(matched.timer);
        matched.timer = null;
      }
      matched.committed = true;
      commitCellSelectionToEngine(kind, index, total, dir, cols, thumbCount);
    }
    activeCellPress = null;
  } else {
    flushPendingCellPressCommit();
    onPointerSelect?.(index);
    const displayOrder = kind === "SelectRange" ? readDisplayOrder?.() : undefined;
    gridSelection.apply(kind, index, total, displayOrder);
    commitCellSelectionToEngine(kind, index, total, dir, cols, thumbCount);
  }

  if (kind === "SelectSingle") {
    if (lastPressIndex === index && now - lastPressAt <= DOUBLE_CLICK_MS) {
      lastPressIndex = null;
      lastPressAt = 0;
      dispatchState({ kind: "SetViewMode", mode: "preview" });
    } else {
      lastPressIndex = index;
      lastPressAt = now;
    }
  } else {
    lastPressIndex = null;
    lastPressAt = 0;
  }
}

/** 单元格右键菜单：不在选中集内时先单选该项，否则保留多选，再派发 OpenPhotoContextMenu。 */
function onCellContextMenu(item: GridItem, e: ContextMenuEvent, total: number): void {
  flushPendingCellPressCommit();
  const index = item.index;
  if (!gridSelection.indices.has(index)) {
    gridSelection.apply("SelectSingle", index, total);
    const result = dispatchState({ kind: "SelectSingle", index }) as { revision?: unknown } | null;
    if (result != null && typeof result.revision === "number" && Number.isFinite(result.revision)) {
      gridSelection.revision = result.revision;
    } else {
      gridSelection.revision = readMergedSnapshot().revision;
    }
  }
  const x = typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x) ? e.pagePosition.x : 0;
  const y = typeof e?.pagePosition?.y === "number" && Number.isFinite(e.pagePosition.y) ? e.pagePosition.y : 0;
  dispatchState({ kind: "OpenPhotoContextMenu", x, y, target: item.path });
}

/** 打开目录按钮：Picker.pickFolder → openDirectory → buildThumbnails。 */
function onOpenDirectory(): void {
  gridOpenError.set("");
  openDirectoryFlow().then((ok) => {
    if (!ok) gridOpenError.set("打开目录失败");
  });
}
