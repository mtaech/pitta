// 预览视图：显示当前照片（第一张选中，否则第一张），提供适应窗口、1:1、放大、缩小工具条。
// 图片源取 StateApi.items 的 path，交给 pitta-native 的 PreviewViewport 渲染；视口状态来自 previewView。
// 滚轮以指针为中心缩放；按住拖动平移；没有照片时显示 EmptyState。
// DockArea 会缓存面板内容，props.snapshot 不随状态刷新：这里订阅 StateApi 事件读实时快照。
import {
  cleanup,
  computed,
  effect,
  Image,
  keymap,
  lifecycle,
  signal,
  Text,
  token,
  View,
  type GestureResponderEvent,
  type KeyEvent,
  type MouseEvent,
  type PanEvent,
  type PressEvent,
} from "nsh";
import * as PittaNative from "pitta-native";
import { PluginApi, PreviewViewport, StateApi } from "pitta-native";
import { Button, EmptyState, Hint, Icon } from "../../kit";
import { cardShadow, HAIRLINE, hudShadow, RADIUS, TEXT } from "../../kit/tokens";
import { getBuiltinHostApi } from "../plugins/hostApi";
import { bumpDenoisePreviewRevision } from "../plugins/builtins/denoiseStudioPlugin";
import { suppressNextKeymapDispatchThisTurn } from "../keymap/dispatcher";
import { registeredActionsByGroup, type RegisteredAction } from "../plugins";
import {
  DEFAULT_FOCUS_PEAKING,
  isReviewSuspectSubject,
  resolveReviewHighlightedIndices,
  reviewSubjectSpeciesKey,
  shellUi,
  withDockOpen,
  type FocusPeakingState,
  type PluginPreviewOverlayItem,
  type Snapshot,
} from "../state";
import { readBusSnapshot, readMergedSnapshot, subscribeStateBus, syncStateBusNow } from "../stateBus";
import { shellFocus, textStyle, viewingCanvasTokens } from "../style";
import { MediaPreviewStage, type MediaPreviewItem, type MediaPreviewKind } from "./MediaPreviewStage";
import {
  createWheelZoomStepper,
  fitScale,
  PREVIEW_PAD,
  previewView,
  ZOOM_STEP,
  type Point,
  type Size,
  type WheelDeltaMode,
} from "./previewState";
import {
  cropOutputDimensions,
  formatOverlayConfidence,
  formatSubjectBadgeLabel,
  hitTestSubject,
  isValidRegionBbox,
  projectBboxOrigToCropped,
  projectPointOrigToCropped,
  regionBboxFromDrag,
  regionEscapeAction,
  sanitizeOverlayBbox,
  shouldClearRegionOnShellTransition,
  sortSubjectsForOverlay,
  startsRegionDrag,
  unionNormBboxes,
  unprojectBboxCroppedToOrig,
  unprojectPointCroppedToOrig,
  type NormBBox,
} from "./previewCropProj";
import {
  MINIMAP_H,
  MINIMAP_NARROW_VIEWPORT_WIDTH,
  MINIMAP_PAD,
  MINIMAP_W,
  minimapClickToPan,
  minimapGeometry,
  minimapZoomPercent,
  shouldShowMinimap,
  type MinimapGeometry,
} from "./previewMinimap";
import { CropControlsBar, CropOverlay } from "./CropOverlay";
import { DEFAULT_CROP_DRAFT, normalizeCropDraft, type CropDraft } from "./cropMath";
import { Filmstrip, type FilmstripItem } from "./Filmstrip";

const DOUBLE_CLICK_MS = 350;
const HOST_SYNC_THROTTLE_MS = 16;

/** 全局反斜杠原图对比开关，供 App.tsx 在任意焦点下触发。 */
const globalBeforeAfter = signal<boolean>(false);

/** 切换全局原图对比状态（供 App.tsx 快捷键 \ 调用）。 */
export function toggleGlobalOriginalCompare(): void {
  globalBeforeAfter.set(!globalBeforeAfter());
}

type HostPreviewView = { zoom: number; pan: Point };

/** 从 StateApi.shell() 安全读取 Rust 端 previewZoom / previewPan（兼容未导出旧桥）。 */
function readHostPreviewView(): HostPreviewView | null {
  try {
    const api = StateApi as unknown as { shell?: () => unknown };
    if (typeof api.shell !== "function") return null;
    const raw = api.shell();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return null;
    }
    const obj = raw as Record<string, unknown>;
    const zoom = typeof obj.previewZoom === "number" && Number.isFinite(obj.previewZoom) ? obj.previewZoom : null;
    if (zoom == null) return null;
    let panX = 0;
    let panY = 0;
    const rawPan = obj.previewPan;
    if (Array.isArray(rawPan) && rawPan.length >= 2) {
      panX = typeof rawPan[0] === "number" && Number.isFinite(rawPan[0]) ? rawPan[0] : 0;
      panY = typeof rawPan[1] === "number" && Number.isFinite(rawPan[1]) ? rawPan[1] : 0;
    } else if (rawPan != null && typeof rawPan === "object") {
      const p = rawPan as Record<string, unknown>;
      panX = typeof p.x === "number" && Number.isFinite(p.x) ? p.x : 0;
      panY = typeof p.y === "number" && Number.isFinite(p.y) ? p.y : 0;
    }
    return { zoom, pan: { x: panX, y: panY } };
  } catch {
    return null;
  }
}

/** 计算预览 HUD 的真实缩放百分比文案（适应模式按 fitScale 计算，1:1 显示 100%）。 */
export function formatPreviewZoomLabel(
  zoom: number,
  oneToOne: boolean,
  natural: Size,
  container: Size,
): string {
  if (oneToOne) return "100%";
  const hasDims = natural.width > 0 && natural.height > 0 && container.width > 0 && container.height > 0;
  if (!hasDims) {
    return String(Math.round(zoom * 100)) + "%";
  }
  const fit = fitScale(natural, container);
  const actual = fit * zoom;
  if (Math.abs(zoom - 1) < 0.005 && fit < 0.995) {
    return "适应 " + String(Math.round(actual * 100)) + "%";
  }
  return String(Math.round(actual * 100)) + "%";
}

type CropShellState = { active: boolean; draft: CropDraft; key: string };

/** 高频拖动合并窗口（~60fps），避免指针速率淹没 FFI/GPU 读回。 */
const PAN_THROTTLE_MS = 16;

/** 从合并快照推导裁切状态，避免额外调用 StateApi.shell()。 */
function cropStateFromSnapshot(snap: Snapshot): CropShellState {
  const active = snap.cropMode === true;
  const draft = active ? normalizeCropDraft(snap.cropDraft) : { ...DEFAULT_CROP_DRAFT };
  const key = active ? "1:" + JSON.stringify(draft) : "0";
  return { active, draft, key };
}

function dispatchPreviewCommand(command: Record<string, unknown>): unknown {
  try {
    return StateApi.dispatch(JSON.stringify(command));
  } catch {
    // 桥错误不阻塞界面
    return { ok: false };
  }
}

function isDispatchRejected(result: unknown): boolean {
  if (result == null) return false;
  if (typeof result === "object") {
    return (result as { ok?: unknown }).ok === false;
  }
  if (typeof result === "string") {
    try {
      const parsed = JSON.parse(result) as { ok?: unknown } | null;
      return parsed != null && typeof parsed === "object" && parsed.ok === false;
    } catch {
      return false;
    }
  }
  return false;
}

/** 预览视口调色参数（对应 StateApi.adjust() 7 项色调字段）。 */
export type PreviewAdjustParams = {
  exposure: number;
  contrast: number;
  saturation: number;
  shadows: number;
  highlights: number;
  temperature: number;
  tint: number;
};

/** 预览视口非破坏裁切参数（对应 StateApi.adjust().crop）。 */
export type PreviewCropParams = {
  x: number;
  y: number;
  w: number;
  h: number;
  rotation: number;
  quarterTurns: number;
  flipH: boolean;
  flipV: boolean;
};

export type DenoiseCompareMode = "split" | "after" | "before";

type DenoiseStudioPreviewBridge = {
  status?: (req?: unknown) => unknown;
  setCompare?: (req: unknown) => unknown;
  clearPreview?: () => unknown;
};

function getDenoiseStudioBridge(): DenoiseStudioPreviewBridge | null {
  return (PittaNative as unknown as { DenoiseStudioApi?: DenoiseStudioPreviewBridge }).DenoiseStudioApi ?? null;
}

/** 预览视口渲染附加参数。 */
export type PreviewRenderExtras = {
  adjust?: PreviewAdjustParams | null;
  crop?: PreviewCropParams | null;
  shadowBoost?: boolean;
  clipping?: boolean;
  focusPeaking?: FocusPeakingState | null;
  background?: string;
  natural?: Size | null;
  beforeAfter?: boolean;
  denoiseRevision?: number;
  hasDenoisedPreview?: boolean;
};

/** 相机 AF 对焦点（对应 StateApi.selectionInfo().focusPoint）。 */
export type PreviewFocusPoint = {
  x: number;
  y: number;
  shape: "rect" | "circle";
};

/** 个人新种 / 保护等级 / 生涯首见高亮信息（对应 StateApi.selectionInfo().speciesHighlight）。 */
export type PreviewSpeciesHighlight = {
  isLifer: boolean;
  protectionLevel: string | null;
  protectionLabel: string | null;
  firstSeen: string | null;
};

/** 连拍堆叠单个成员项（对应 StateApi.selectionInfo().stackInfo.members[i]）。 */
export type PreviewStackMember = {
  index: number;
  memberIndex: number;
  label: string;
  isActive: boolean;
};

/** 连拍堆叠成员信息（对应 StateApi.selectionInfo().stackInfo）。 */
export type PreviewStackInfo = {
  groupKey: string;
  memberIndex: number;
  memberCount: number;
  isLeader: boolean;
  members?: PreviewStackMember[];
};

export type PreviewMediaKind = "image" | "video" | "audio" | "other";

/** 主体检测框（对应 StateApi.selectionInfo().subjects）。 */
export type PreviewSubjectBox = {
  index: number;
  displayName?: string;
  latinName?: string;
  confidence?: number | null;
  verified?: boolean;
  needsReview?: boolean;
  unrecognized?: boolean;
  bbox: NormBBox;
};

export const DEFAULT_PREVIEW_ADJUST: PreviewAdjustParams = {
  exposure: 0,
  contrast: 0,
  saturation: 0,
  shadows: 0,
  highlights: 0,
  temperature: 0,
  tint: 0,
};

export const DEFAULT_PREVIEW_CROP: PreviewCropParams = {
  x: 0,
  y: 0,
  w: 1,
  h: 1,
  rotation: 0,
  quarterTurns: 0,
  flipH: false,
  flipV: false,
};

function finiteNum(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

/** 规范化 StateApi.adjust() 返回值中的色调与裁切参数。 */
export function normalizePreviewAdjust(raw: unknown): { adjust: PreviewAdjustParams; crop: PreviewCropParams } {
  const adjust: PreviewAdjustParams = { ...DEFAULT_PREVIEW_ADJUST };
  const crop: PreviewCropParams = { ...DEFAULT_PREVIEW_CROP };
  if (raw == null || typeof raw !== "object") return { adjust, crop };
  const obj = raw as Record<string, unknown>;
  adjust.exposure = finiteNum(obj.exposure, 0);
  adjust.contrast = finiteNum(obj.contrast, 0);
  adjust.saturation = finiteNum(obj.saturation, 0);
  adjust.shadows = finiteNum(obj.shadows, 0);
  adjust.highlights = finiteNum(obj.highlights, 0);
  adjust.temperature = finiteNum(obj.temperature, 0);
  adjust.tint = finiteNum(obj.tint, 0);
  const rawCrop = obj.crop;
  if (rawCrop != null && typeof rawCrop === "object") {
    const c = rawCrop as Record<string, unknown>;
    crop.x = finiteNum(c.x, 0);
    crop.y = finiteNum(c.y, 0);
    crop.w = finiteNum(c.w, 1);
    crop.h = finiteNum(c.h, 1);
    crop.rotation = finiteNum(c.rotation, 0);
    crop.quarterTurns = Math.floor(finiteNum(c.quarterTurns, 0)) & 3;
    crop.flipH = c.flipH === true;
    crop.flipV = c.flipV === true;
  }
  return { adjust, crop };
}

function isNeutralAdjust(a: PreviewAdjustParams): boolean {
  return (
    Math.abs(a.exposure) < 1e-5 &&
    a.contrast === 0 &&
    a.saturation === 0 &&
    a.shadows === 0 &&
    a.highlights === 0 &&
    a.temperature === 0 &&
    a.tint === 0
  );
}

function isIdentityCrop(c: PreviewCropParams): boolean {
  return (
    Math.abs(c.x) < 1e-4 &&
    Math.abs(c.y) < 1e-4 &&
    Math.abs(c.w - 1) < 1e-4 &&
    Math.abs(c.h - 1) < 1e-4 &&
    Math.abs(c.rotation) < 1e-3 &&
    (c.quarterTurns & 3) === 0 &&
    !c.flipH &&
    !c.flipV
  );
}

function sameAdjustParams(a: PreviewAdjustParams, b: PreviewAdjustParams): boolean {
  return (
    a.exposure === b.exposure &&
    a.contrast === b.contrast &&
    a.saturation === b.saturation &&
    a.shadows === b.shadows &&
    a.highlights === b.highlights &&
    a.temperature === b.temperature &&
    a.tint === b.tint
  );
}

function sameCropParams(a: PreviewCropParams, b: PreviewCropParams): boolean {
  return (
    a.x === b.x &&
    a.y === b.y &&
    a.w === b.w &&
    a.h === b.h &&
    a.rotation === b.rotation &&
    a.quarterTurns === b.quarterTurns &&
    a.flipH === b.flipH &&
    a.flipV === b.flipV
  );
}

function normalizeSubjects(raw: unknown): PreviewSubjectBox[] {
  if (!Array.isArray(raw)) return [];
  const out: PreviewSubjectBox[] = [];
  for (const entry of raw) {
    if (entry == null || typeof entry !== "object") continue;
    const rec = entry as Record<string, unknown>;
    const bbox = sanitizeOverlayBbox(rec.bbox);
    if (bbox == null) continue;
    out.push({
      index: typeof rec.index === "number" && Number.isFinite(rec.index) ? Math.floor(rec.index) : out.length,
      displayName: typeof rec.displayName === "string" && rec.displayName.length > 0 ? rec.displayName : undefined,
      latinName: typeof rec.latinName === "string" && rec.latinName.length > 0 ? rec.latinName : undefined,
      confidence: typeof rec.confidence === "number" && Number.isFinite(rec.confidence) ? rec.confidence : null,
      verified: rec.verified === true,
      needsReview: rec.needsReview === true,
      unrecognized: rec.unrecognized === true,
      bbox,
    });
  }
  return out;
}

function sameBbox(a: NormBBox | null | undefined, b: NormBBox | null | undefined): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return a.x1 === b.x1 && a.y1 === b.y1 && a.x2 === b.x2 && a.y2 === b.y2;
}

function sameSubjects(a: PreviewSubjectBox[] | undefined, b: PreviewSubjectBox[] | undefined): boolean {
  const la = a ?? [];
  const lb = b ?? [];
  if (la.length !== lb.length) return false;
  for (let i = 0; i < la.length; i++) {
    const sa = la[i];
    const sb = lb[i];
    if (
      sa.index !== sb.index ||
      sa.displayName !== sb.displayName ||
      sa.latinName !== sb.latinName ||
      sa.confidence !== sb.confidence ||
      sa.verified !== sb.verified ||
      sa.needsReview !== sb.needsReview ||
      sa.unrecognized !== sb.unrecognized ||
      !sameBbox(sa.bbox, sb.bbox)
    ) {
      return false;
    }
  }
  return true;
}

function samePluginOverlays(
  a: readonly PluginPreviewOverlayItem[],
  b: readonly PluginPreviewOverlayItem[],
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const oa = a[i];
    const ob = b[i];
    if (
      oa.label !== ob.label ||
      oa.confidence !== ob.confidence ||
      oa.clickableAction !== ob.clickableAction ||
      oa.pluginId !== ob.pluginId ||
      oa.slotId !== ob.slotId ||
      !sameBbox(oa.bbox, ob.bbox)
    ) {
      return false;
    }
  }
  return true;
}

/** 计算当前图片在预览舞台内的显示矩形（口径对齐 pitta_model::preview_math::preview_fit）。 */
export function computeDisplayedImageRect(
  natural: Size,
  container: Size,
  zoom: number,
  pan: Point,
): { x: number; y: number; width: number; height: number } {
  if (!(container.width > 0 && container.height > 0)) {
    return { x: 0, y: 0, width: 0, height: 0 };
  }
  if (!(natural.width > 0 && natural.height > 0)) {
    return { x: 0, y: 0, width: container.width, height: container.height };
  }
  const availW = Math.max(1, container.width - PREVIEW_PAD * 2);
  const availH = Math.max(1, container.height - PREVIEW_PAD * 2);
  const fit = Math.min(availW / natural.width, availH / natural.height, 1);
  const effZoom = zoom === 0 ? (fit > 0 ? 1 / fit : 1) : zoom;
  const dispW = natural.width * fit * effZoom;
  const dispH = natural.height * fit * effZoom;
  const maxPanX = Math.max(0, (dispW - container.width) / 2);
  const maxPanY = Math.max(0, (dispH - container.height) / 2);
  const clampedX = dispW <= container.width ? 0 : Math.min(maxPanX, Math.max(-maxPanX, pan.x));
  const clampedY = dispH <= container.height ? 0 : Math.min(maxPanY, Math.max(-maxPanY, pan.y));
  return {
    x: (container.width - dispW) / 2 + clampedX,
    y: (container.height - dispH) / 2 + clampedY,
    width: dispW,
    height: dispH,
  };
}

function normalizeFocusPoint(raw: unknown): PreviewFocusPoint | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  if (typeof o.x !== "number" || typeof o.y !== "number" || !Number.isFinite(o.x) || !Number.isFinite(o.y)) {
    return null;
  }
  const shapeRaw = typeof o.shape === "string" ? o.shape.toLowerCase() : "";
  return {
    x: o.x,
    y: o.y,
    shape: shapeRaw === "circle" ? "circle" : "rect",
  };
}

function sameFocusPoint(a: PreviewFocusPoint | null | undefined, b: PreviewFocusPoint | null | undefined): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return a.x === b.x && a.y === b.y && a.shape === b.shape;
}

function sameFocusPeaking(a: FocusPeakingState, b: FocusPeakingState): boolean {
  return a.mode === b.mode && a.color === b.color && a.sensitivity === b.sensitivity;
}

function normalizeSpeciesHighlight(raw: unknown): PreviewSpeciesHighlight | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const isLifer = o.isLifer === true;
  const protectionLevel =
    typeof o.protectionLevel === "string" && o.protectionLevel.trim().length > 0 ? o.protectionLevel.trim() : null;
  const protectionLabel =
    typeof o.protectionLabel === "string" && o.protectionLabel.trim().length > 0 ? o.protectionLabel.trim() : null;
  const firstSeen =
    typeof o.firstSeen === "string" && o.firstSeen.trim().length > 0 ? o.firstSeen.trim() : null;
  if (!isLifer && protectionLabel == null) return null;
  return { isLifer, protectionLevel, protectionLabel, firstSeen };
}

function sameSpeciesHighlight(
  a: PreviewSpeciesHighlight | null | undefined,
  b: PreviewSpeciesHighlight | null | undefined,
): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return (
    a.isLifer === b.isLifer &&
    a.protectionLevel === b.protectionLevel &&
    a.protectionLabel === b.protectionLabel &&
    a.firstSeen === b.firstSeen
  );
}

function normalizeStackInfo(raw: unknown): PreviewStackInfo | null {
  if (raw == null || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const memberCount = typeof o.memberCount === "number" && Number.isFinite(o.memberCount) ? Math.floor(o.memberCount) : 0;
  if (memberCount <= 1) return null;
  const memberIndex =
    typeof o.memberIndex === "number" && Number.isFinite(o.memberIndex)
      ? Math.max(0, Math.min(memberCount - 1, Math.floor(o.memberIndex)))
      : 0;
  let members: PreviewStackMember[] | undefined;
  if (Array.isArray(o.members)) {
    const parsed: PreviewStackMember[] = [];
    for (const entry of o.members) {
      if (entry == null || typeof entry !== "object") continue;
      const m = entry as Record<string, unknown>;
      const mIdx = typeof m.memberIndex === "number" && Number.isFinite(m.memberIndex) ? Math.floor(m.memberIndex) : parsed.length;
      const idx = typeof m.index === "number" && Number.isFinite(m.index) ? Math.floor(m.index) : mIdx;
      const label = typeof m.label === "string" && m.label.trim().length > 0 ? m.label.trim() : String(mIdx + 1);
      parsed.push({
        index: idx,
        memberIndex: mIdx,
        label,
        isActive: m.isActive === true || mIdx === memberIndex,
      });
    }
    if (parsed.length > 1) members = parsed;
  }
  return {
    groupKey: typeof o.groupKey === "string" ? o.groupKey : "",
    memberIndex,
    memberCount,
    isLeader: o.isLeader === true,
    members,
  };
}

function sameStackInfo(a: PreviewStackInfo | null | undefined, b: PreviewStackInfo | null | undefined): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  if (
    a.groupKey !== b.groupKey ||
    a.memberIndex !== b.memberIndex ||
    a.memberCount !== b.memberCount ||
    a.isLeader !== b.isLeader
  ) {
    return false;
  }
  const ma = a.members ?? [];
  const mb = b.members ?? [];
  if (ma.length !== mb.length) return false;
  for (let i = 0; i < ma.length; i++) {
    if (
      ma[i].index !== mb[i].index ||
      ma[i].memberIndex !== mb[i].memberIndex ||
      ma[i].label !== mb[i].label ||
      ma[i].isActive !== mb[i].isActive
    ) {
      return false;
    }
  }
  return true;
}

function normalizeMediaKind(raw: unknown): PreviewMediaKind {
  const s = typeof raw === "string" ? raw.toLowerCase() : "";
  if (s === "video" || s === "audio" || s === "other") return s;
  return "image";
}

function cleanOptionalText(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const s = raw.trim();
  return s.length > 0 ? s : null;
}

/** StateApi.selectionInfo() / StateApi.items() 返回的单张照片（含自然宽高与主体框）。 */
export type PreviewItem = {
  index: number;
  name?: string;
  path?: string;
  width?: number | null;
  height?: number | null;
  subjects?: PreviewSubjectBox[];
  taxonBbox?: NormBBox | null;
  recognitionStatus?: string | null;
  focusPoint?: PreviewFocusPoint | null;
  speciesHighlight?: PreviewSpeciesHighlight | null;
  stackInfo?: PreviewStackInfo | null;
  exifTelemetry?: string | null;
  mediaKind?: PreviewMediaKind;
  mediaSummary?: string | null;
  taxonName?: string | null;
  flag?: string | null;
  mediaPreviewPath?: string | null;
  mediaPreviewLoading?: boolean;
  mediaPreviewFailed?: boolean;
};
type ItemsPage = { items?: PreviewItem[] };

function positiveDim(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
}

function samePreviewItem(a: PreviewItem | null, b: PreviewItem | null): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return (
    a.index === b.index &&
    a.name === b.name &&
    a.path === b.path &&
    a.width === b.width &&
    a.height === b.height &&
    a.recognitionStatus === b.recognitionStatus &&
    a.exifTelemetry === b.exifTelemetry &&
    a.mediaKind === b.mediaKind &&
    a.mediaSummary === b.mediaSummary &&
    a.taxonName === b.taxonName &&
    a.flag === b.flag &&
    a.mediaPreviewPath === b.mediaPreviewPath &&
    a.mediaPreviewLoading === b.mediaPreviewLoading &&
    a.mediaPreviewFailed === b.mediaPreviewFailed &&
    sameBbox(a.taxonBbox, b.taxonBbox) &&
    sameFocusPoint(a.focusPoint, b.focusPoint) &&
    sameSpeciesHighlight(a.speciesHighlight, b.speciesHighlight) &&
    sameStackInfo(a.stackInfo, b.stackInfo) &&
    sameSubjects(a.subjects, b.subjects)
  );
}

function readItemAdjustFromBridge(
  index: number,
  onValue: (next: { adjust: PreviewAdjustParams; crop: PreviewCropParams }) => void,
): void {
  const neutral = () => ({ adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } });
  try {
    const api = StateApi as unknown as { itemAdjust?: (idx: number) => unknown };
    if (typeof api.itemAdjust !== "function") {
      onValue(neutral());
      return;
    }
    const raw = api.itemAdjust(index);
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      (raw as PromiseLike<unknown>).then(
        (v) => onValue(normalizePreviewAdjust(v)),
        () => onValue(neutral()),
      );
      return;
    }
    onValue(normalizePreviewAdjust(raw));
  } catch {
    onValue(neutral());
  }
}

function readItemAdjustSync(index: number): { adjust: PreviewAdjustParams; crop: PreviewCropParams } {
  try {
    const api = StateApi as unknown as { itemAdjust?: (idx: number) => unknown };
    if (typeof api.itemAdjust !== "function") {
      return { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } };
    }
    const raw = api.itemAdjust(index);
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      return { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } };
    }
    return normalizePreviewAdjust(raw);
  } catch {
    return { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } };
  }
}

function readAdjustFromBridge(onValue: (next: { adjust: PreviewAdjustParams; crop: PreviewCropParams }) => void): void {
  try {
    const api = StateApi as unknown as { adjust?: () => unknown };
    if (typeof api.adjust !== "function") return;
    const raw = api.adjust();
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      (raw as PromiseLike<unknown>).then((v) => onValue(normalizePreviewAdjust(v)), () => {});
      return;
    }
    onValue(normalizePreviewAdjust(raw));
  } catch {
    // 桥错误不阻塞界面
  }
}

function readInitialAdjustSync(): { adjust: PreviewAdjustParams; crop: PreviewCropParams } {
  try {
    const api = StateApi as unknown as { adjust?: () => unknown };
    if (typeof api.adjust !== "function") return { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } };
    const raw = api.adjust();
    if (raw != null && typeof raw === "object" && typeof (raw as { then?: unknown }).then === "function") {
      return { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } };
    }
    return normalizePreviewAdjust(raw);
  } catch {
    return { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } };
  }
}

/** 读取当前照片：优先 O(1) 读 selectionInfo，无选中时仅取首条 StateApi.items(0, 1)；目录为空返回 null。 */
export function readCurrentPhoto(snapshot: Snapshot): PreviewItem | null {
  const total = snapshot.items ?? 0;
  if (total <= 0) return null;
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    const info = typeof api.selectionInfo === "function" ? api.selectionInfo() : null;
    if (info != null && typeof info === "object") {
      const rec = info as {
        index?: unknown;
        name?: unknown;
        path?: unknown;
        width?: unknown;
        height?: unknown;
        subjects?: unknown;
        taxonBbox?: unknown;
        recognitionStatus?: unknown;
        focusPoint?: unknown;
        speciesHighlight?: unknown;
        stackInfo?: unknown;
        exifTelemetry?: unknown;
        mediaKind?: unknown;
        mediaSummary?: unknown;
        taxonName?: unknown;
        mediaPreviewPath?: unknown;
        mediaPreviewLoading?: unknown;
        mediaPreviewFailed?: unknown;
      };
      if (typeof rec.path === "string" && rec.path.length > 0 && typeof rec.index === "number") {
        const subjects = normalizeSubjects(rec.subjects);
        const taxonBbox = sanitizeOverlayBbox(rec.taxonBbox);
        const recognitionStatus = cleanOptionalText(rec.recognitionStatus);
        const focusPoint = normalizeFocusPoint(rec.focusPoint);
        const speciesHighlight = normalizeSpeciesHighlight(rec.speciesHighlight);
        const stackInfo = normalizeStackInfo(rec.stackInfo);
        return {
          index: rec.index,
          name: typeof rec.name === "string" ? rec.name : undefined,
          path: rec.path,
          width: positiveDim(rec.width),
          height: positiveDim(rec.height),
          subjects: subjects.length > 0 ? subjects : undefined,
          taxonBbox,
          recognitionStatus,
          focusPoint,
          speciesHighlight,
          stackInfo,
          exifTelemetry: cleanOptionalText(rec.exifTelemetry),
          mediaKind: normalizeMediaKind(rec.mediaKind),
          mediaSummary: cleanOptionalText(rec.mediaSummary),
          taxonName: cleanOptionalText(rec.taxonName),
          mediaPreviewPath: cleanOptionalText(rec.mediaPreviewPath),
          mediaPreviewLoading: rec.mediaPreviewLoading === true,
          mediaPreviewFailed: rec.mediaPreviewFailed === true,
        };
      }
    }
  } catch {
    // 忽略 selectionInfo 读取失败，回落至首条
  }
  try {
    const page = StateApi.items(0, 1) as ItemsPage | null;
    const items = page != null && Array.isArray(page.items) ? page.items : [];
    if (items.length === 0) return null;
    const first = items[0];
    return {
      index: first.index,
      name: first.name,
      path: first.path,
      width: positiveDim(first.width),
      height: positiveDim(first.height),
    };
  } catch {
    return null;
  }
}

/** 图片源：取清单项的 path；缺失时空串（不显示）。 */
export function photoSrc(item: PreviewItem | null): string {
  if (item == null) return "";
  return typeof item.path === "string" ? item.path : "";
}

/** 暗房悬浮 HUD 胶囊按钮：紧凑 24px 图标/短文控件，随 zone-a-hud-* 适配明暗主题。 */
function HudButton(props: {
  testID: string;
  label: string;
  icon?: string;
  shortText?: string;
  active?: () => boolean;
  onPress: () => void;
}) {
  const isActive = () => (props.active ? props.active() : false);
  const fg = () => (isActive() ? token("primary") : token("zone-a-ink"));
  return (
    <View
      testID={props.testID}
      accessible
      role="button"
      focusable
      accessibilityLabel={props.label}
      accessibilityState={{ selected: isActive() }}
      tooltip={<Hint label={props.label} />}
      onPress={props.onPress}
      style={{
        height: 24,
        minWidth: 24,
        paddingHorizontal: props.shortText != null ? 5 : 4,
        borderRadius: 4,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        backgroundColor: isActive() ? token("selection") : "transparent",
      }}
      hoverStyle={{ backgroundColor: token("accent") }}
      focusStyle={shellFocus()}
    >
      <If when={props.icon != null}>
        <Icon name={props.icon ?? ""} size={14} color={fg()} />
      </If>
      <If when={props.shortText != null}>
        <Text
          style={{
            fontSize: TEXT.caption,
            fontWeight: isActive() ? "600" : "500",
            color: fg(),
          }}
        >
          {props.shortText}
        </Text>
      </If>
    </View>
  );
}

function HudDivider() {
  return (
    <View
      accessible={false}
      style={{
        width: HAIRLINE,
        height: 14,
        marginHorizontal: 2,
        backgroundColor: token("zone-a-hud-border"),
      }}
    />
  );
}

const BUILTIN_PREVIEW_HUD_ACTION_IDS = new Set([
  "preview_review",
  "toggle_bbox",
  "toggle_region",
  "toggle_focus",
  "toggle_clipping",
  "toggle_peaking",
  "toggle_shadow",
  "toggle_crop",
  "toggle_compare",
]);

function readBridgePreviewHudActions(): RegisteredAction[] {
  try {
    const api = PluginApi as unknown as {
      previewHudActions?: () => unknown;
      groupActions?: (group: string) => unknown;
      dispatchEvent?: (pluginId: string, slotId: string, eventJson: string) => unknown;
    };
    const raw =
      typeof api.previewHudActions === "function"
        ? api.previewHudActions()
        : typeof api.groupActions === "function"
          ? api.groupActions("PreviewBottomHud")
          : null;
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return [];
    }
    const items = (raw as { items?: unknown }).items;
    if (!Array.isArray(items)) return [];
    const out: RegisteredAction[] = [];
    for (const entry of items) {
      if (entry == null || typeof entry !== "object") continue;
      const o = entry as Record<string, unknown>;
      const pluginId = typeof o.pluginId === "string" ? o.pluginId : "";
      const id = typeof o.id === "string" ? o.id : "";
      const label = typeof o.label === "string" ? o.label.trim() : "";
      if (!pluginId || !id || !label) continue;
      const command = typeof o.command === "string" && o.command.length > 0 ? o.command : null;
      const popoverSlot = typeof o.popoverSlot === "string" && o.popoverSlot.length > 0 ? o.popoverSlot : null;
      out.push({
        pluginId,
        id,
        label,
        group: "PreviewBottomHud",
        icon: typeof o.icon === "string" && o.icon.length > 0 ? o.icon : undefined,
        shortcut: typeof o.shortcut === "string" && o.shortcut.length > 0 ? o.shortcut : undefined,
        priority: typeof o.priority === "number" && Number.isFinite(o.priority) ? o.priority : 0,
        visibleWhen: typeof o.visibleWhen === "string" ? o.visibleWhen : undefined,
        enableWhen: typeof o.enableWhen === "string" ? o.enableWhen : undefined,
        source: o.source === "external" ? "external" : "builtin",
        run: () => {
          if (popoverSlot != null) {
            dispatchPreviewCommand({
              kind: "OpenDialog",
              dialog: { kind: "pluginModal", pluginId, slotId: popoverSlot },
            });
            return;
          }
          if (command != null) {
            dispatchPreviewCommand({ kind: command });
            return;
          }
          if (typeof api.dispatchEvent === "function") {
            api.dispatchEvent(pluginId, "preview_bottom_hud", JSON.stringify({ type: "click", id }));
          }
        },
      });
    }
    return out;
  } catch {
    return [];
  }
}

/** 收集并过滤预览底部 HUD 插件扩展动作（合并宿主注册与桥接动作，去重内建冲突项，按 priority 升序）。 */
export function resolvePreviewHudPluginActions(hasPhoto: boolean): RegisteredAction[] {
  const combined = [
    ...registeredActionsByGroup("PreviewBottomHud"),
    ...registeredActionsByGroup("preview_bottom_hud"),
    ...readBridgePreviewHudActions(),
  ];
  const seen = new Set<string>();
  const out: RegisteredAction[] = [];
  for (const act of combined) {
    if (BUILTIN_PREVIEW_HUD_ACTION_IDS.has(act.id)) continue;
    const key = act.pluginId + ":" + act.id;
    if (seen.has(key)) continue;
    seen.add(key);
    if (act.enableWhen === "has_items" && !hasPhoto) continue;
    if (act.enableWhen === "has_selection" && !hasPhoto) continue;
    out.push(act);
  }
  out.sort((a, b) => (a.priority ?? 0) - (b.priority ?? 0));
  return out;
}

/** 判定反斜杠瞬时原图对比按键（忽略组合修饰键）。 */
export function isBackslashHoldKey(e: {
  key?: string;
  code?: string;
  modifiers?: { control?: boolean; alt?: boolean; platform?: boolean };
}): boolean {
  if (e.modifiers?.control || e.modifiers?.alt || e.modifiers?.platform) return false;
  return e.key === "\\" || e.code === "Backslash";
}

/** 预览居中悬浮暗房 HUD 胶囊：置于 preview-stage 底部中央，lightsOut 时渐隐并在悬停时恢复不透明。 */
function PreviewToolbar(props: {
  cropMode: () => boolean;
  compareMode: () => boolean;
  beforeAfter: () => boolean;
  showBbox: () => boolean;
  regionSelectMode: () => boolean;
  showFocus: () => boolean;
  showClipping: () => boolean;
  focusPeakingActive: () => boolean;
  shadowBoost: () => boolean;
  lightsOut: () => string;
  zoomLabel: () => string;
  hasSubjects: () => boolean;
  stackInfo: () => PreviewStackInfo | null;
  pluginActions: () => RegisteredAction[];
  onZoomOut: () => void;
  onZoomIn: () => void;
  onFit: () => void;
  onToggleOneToOne: () => void;
  onCenterSubject: () => void;
  onToggleBeforeAfter: () => void;
  onOpenReview: () => void;
  onExport: () => void;
  onFullscreen: () => void;
}) {
  const oneToOne = () => previewView.oneToOne();
  const overflowOpen = signal(false);
  const inlinePlugins = () => props.pluginActions().slice(0, 4);
  const overflowPlugins = () => props.pluginActions().slice(4);
  return (
    <View
      testID="preview-toolbar"
      style={{
        position: "absolute",
        bottom: 12,
        alignSelf: "center",
        maxWidth: "96%",
        flexDirection: "row",
        flexWrap: "wrap",
        alignItems: "center",
        justifyContent: "center",
        gap: 3,
        paddingHorizontal: 8,
        paddingVertical: 5,
        borderRadius: RADIUS.outer,
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("zone-a-hud-border"),
        backgroundColor: token("zone-a-hud-bg"),
        boxShadow: hudShadow(),
        opacity: props.lightsOut() === "blackout" ? 0 : props.lightsOut() === "dim" ? 0.2 : 1,
      }}
      hoverStyle={{ opacity: 1 }}
    >
      <HudButton
        testID="preview-back-grid"
        label="返回图库"
        icon="grid"
        onPress={() => dispatchPreviewCommand({ kind: "SetViewMode", mode: "grid" })}
      />
      <HudButton
        testID="preview-prev"
        label="上一张"
        icon="chevronLeft"
        onPress={() => dispatchPreviewCommand({ kind: "NavigateStackGroup", delta: -1 })}
      />
      <HudButton
        testID="preview-next"
        label="下一张"
        icon="chevronRight"
        onPress={() => dispatchPreviewCommand({ kind: "NavigateStackGroup", delta: 1 })}
      />
      <HudDivider />
      <HudButton
        testID="preview-zoom-out"
        label="缩小"
        icon="minus"
        onPress={props.onZoomOut}
      />
      <View
        style={{
          minWidth: 42,
          height: 24,
          paddingHorizontal: 3,
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <Text
          testID="preview-zoom-value"
          style={{ fontSize: TEXT.caption, color: token("zone-a-ink-muted"), fontVariant: ["tabular-nums"] }}
        >
          {props.zoomLabel()}
        </Text>
      </View>
      <HudButton
        testID="preview-zoom-in"
        label="放大"
        icon="plus"
        onPress={props.onZoomIn}
      />
      <HudButton
        testID="preview-fit"
        label="适应窗口"
        shortText="适应"
        onPress={props.onFit}
      />
      <HudButton
        testID="preview-one-to-one"
        label="1:1"
        shortText="1:1"
        active={oneToOne}
        onPress={props.onToggleOneToOne}
      />
      <HudButton
        testID="preview-center-subject"
        label="主体居中"
        shortText="主体"
        active={props.hasSubjects}
        onPress={props.onCenterSubject}
      />
      <If when={props.stackInfo() != null && props.stackInfo()!.memberCount > 1}>
        {() => {
          const info = () => props.stackInfo()!;
          const pillMembers = () => {
            const list = info().members;
            return list != null && list.length >= 2 && list.length <= 3 ? list : null;
          };
          return (
            <View
              testID="preview-stack-switcher"
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 2,
                paddingHorizontal: 3,
                height: 24,
                borderRadius: 4,
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: token("zone-a-hud-border"),
                backgroundColor: token("tabs-list"),
              }}
            >
              <If
                when={pillMembers() != null}
                else={
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
                    <View
                      testID="preview-stack-prev"
                      accessible
                      role="button"
                      accessibilityLabel="堆叠上一张"
                      onPress={() => dispatchPreviewCommand({ kind: "NavigateIntraStack", delta: -1 })}
                      style={{ width: 18, height: 20, borderRadius: 3, alignItems: "center", justifyContent: "center" }}
                      hoverStyle={{ backgroundColor: token("accent") }}
                    >
                      <Icon name="chevronLeft" size={12} color={token("zone-a-ink")} />
                    </View>
                    <Text
                      testID="preview-stack-counter"
                      style={{
                        fontSize: TEXT.caption,
                        color: token("zone-a-ink"),
                        fontVariant: ["tabular-nums"],
                        paddingHorizontal: 2,
                      }}
                    >
                      {String(info().memberIndex + 1) + "/" + String(info().memberCount)}
                    </Text>
                    <View
                      testID="preview-stack-next"
                      accessible
                      role="button"
                      accessibilityLabel="堆叠下一张"
                      onPress={() => dispatchPreviewCommand({ kind: "NavigateIntraStack", delta: 1 })}
                      style={{ width: 18, height: 20, borderRadius: 3, alignItems: "center", justifyContent: "center" }}
                      hoverStyle={{ backgroundColor: token("accent") }}
                    >
                      <Icon name="chevronRight" size={12} color={token("zone-a-ink")} />
                    </View>
                  </View>
                }
              >
                {() => (
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
                    <Each of={pillMembers() ?? []} key={(m) => m.memberIndex}>
                      {(m) => (
                        <View
                          testID={"preview-stack-member-" + String(m().memberIndex)}
                          accessible
                          role="button"
                          accessibilityLabel={"堆叠成员 " + m().label}
                          accessibilityState={{ selected: m().isActive }}
                          onPress={() =>
                            dispatchPreviewCommand({ kind: "SelectStackMember", memberIndex: m().memberIndex })
                          }
                          style={{
                            height: 20,
                            paddingHorizontal: 5,
                            borderRadius: 3,
                            borderWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: m().isActive ? token("primary") : "transparent",
                            backgroundColor: m().isActive ? token("selection") : "transparent",
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                          hoverStyle={{ backgroundColor: token("accent") }}
                        >
                          <Text
                            style={{
                              fontSize: TEXT.caption,
                              fontWeight: "500",
                              color: m().isActive ? token("primary") : token("zone-a-ink-muted"),
                              fontVariant: ["tabular-nums"],
                            }}
                          >
                            {m().label}
                          </Text>
                        </View>
                      )}
                    </Each>
                  </View>
                )}
              </If>
              <If when={!info().isLeader}>
                {() => (
                  <View
                    testID="preview-stack-promote"
                    accessible
                    role="button"
                    accessibilityLabel="设为主图"
                    onPress={() => dispatchPreviewCommand({ kind: "PromoteStackLeader" })}
                    style={{
                      height: 20,
                      paddingHorizontal: 4,
                      borderRadius: 3,
                      alignItems: "center",
                      justifyContent: "center",
                    }}
                    hoverStyle={{ backgroundColor: token("accent") }}
                  >
                    <Text style={{ fontSize: TEXT.caption, color: token("primary"), fontWeight: "500" }}>{"主图"}</Text>
                  </View>
                )}
              </If>
            </View>
          );
        }}
      </If>
      <HudDivider />
      <HudButton
        testID="preview-compare"
        label="对比"
        icon="layers"
        active={props.compareMode}
        onPress={() => dispatchPreviewCommand({ kind: "ToggleCompare" })}
      />
      <HudButton
        testID="preview-before-after"
        label="原图"
        icon="eye"
        active={props.beforeAfter}
        onPress={props.onToggleBeforeAfter}
      />
      <HudButton
        testID="preview-toggle-bbox"
        label="检测框"
        icon="scan"
        active={props.showBbox}
        onPress={() => dispatchPreviewCommand({ kind: "ToggleBbox" })}
      />
      <HudButton
        testID="preview-toggle-region"
        label="框选 (M / Shift+拖拽)"
        shortText="框选"
        active={props.regionSelectMode}
        onPress={() => dispatchPreviewCommand({ kind: "ToggleRegionSelect" })}
      />
      <HudButton
        testID="preview-toggle-focus"
        label="对焦点"
        icon="dot"
        active={props.showFocus}
        onPress={() => dispatchPreviewCommand({ kind: "ToggleFocus" })}
      />
      <HudButton
        testID="preview-toggle-clipping"
        label="溢出警告"
        shortText="溢出"
        active={props.showClipping}
        onPress={() => dispatchPreviewCommand({ kind: "ToggleClipping" })}
      />
      <HudButton
        testID="preview-toggle-peaking"
        label="对焦峰值"
        shortText="峰值"
        active={props.focusPeakingActive}
        onPress={() => dispatchPreviewCommand({ kind: "CycleFocusPeaking" })}
      />
      <HudButton
        testID="preview-toggle-shadow"
        label="暗部"
        icon="moon"
        active={props.shadowBoost}
        onPress={() => dispatchPreviewCommand({ kind: "ToggleShadowBoost" })}
      />
      <HudButton
        testID="preview-crop-toggle"
        label="裁切"
        icon="crop"
        active={props.cropMode}
        onPress={() => dispatchPreviewCommand({ kind: props.cropMode() ? "CancelCrop" : "EnterCropMode" })}
      />
      <HudDivider />
      <HudButton
        testID="preview-open-review"
        label="主体校核"
        icon="check"
        onPress={props.onOpenReview}
      />
      <If when={inlinePlugins().length > 0}>
        {() => (
          <View style={{ flexDirection: "row", alignItems: "center", gap: 3, position: "relative" }}>
            <Each of={inlinePlugins()} key={(a) => a.pluginId + ":" + a.id}>
              {(act) => (
                <HudButton
                  testID={"preview-hud-plugin-" + act().id}
                  label={act().label}
                  icon={act().icon}
                  shortText={act().label}
                  onPress={() => {
                    overflowOpen.set(false);
                    try {
                      act().run();
                    } catch {
                      // 扩展动作异常不阻塞界面
                    }
                  }}
                />
              )}
            </Each>
            <If when={overflowPlugins().length > 0}>
              {() => (
                <View style={{ position: "relative" }}>
                  <HudButton
                    testID="preview-hud-plugin-more"
                    label="更多扩展"
                    icon="moreHorizontal"
                    active={overflowOpen}
                    onPress={() => overflowOpen.set(!overflowOpen())}
                  />
                  <If when={overflowOpen()}>
                    {() => (
                      <View
                        testID="preview-hud-plugin-overflow-menu"
                        style={{
                          position: "absolute",
                          bottom: 30,
                          right: 0,
                          minWidth: 120,
                          padding: 4,
                          gap: 2,
                          borderRadius: RADIUS.inner,
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                          backgroundColor: token("popover"),
                          boxShadow: hudShadow(),
                        }}
                      >
                        <Each of={overflowPlugins()} key={(a) => a.pluginId + ":" + a.id}>
                          {(act) => (
                            <View
                              testID={"preview-hud-plugin-" + act().id}
                              accessible
                              role="button"
                              accessibilityLabel={act().label}
                              onPress={() => {
                                overflowOpen.set(false);
                                try {
                                  act().run();
                                } catch {
                                  // 扩展动作异常不阻塞界面
                                }
                              }}
                              style={{
                                height: 24,
                                paddingHorizontal: 8,
                                borderRadius: 3,
                                justifyContent: "center",
                              }}
                              hoverStyle={{ backgroundColor: token("accent") }}
                            >
                              <Text style={textStyle("caption", "foreground")}>{act().label}</Text>
                            </View>
                          )}
                        </Each>
                      </View>
                    )}
                  </If>
                </View>
              )}
            </If>
          </View>
        )}
      </If>
      <HudButton
        testID="preview-export"
        label="导出"
        icon="upload"
        onPress={props.onExport}
      />
      <HudButton
        testID="preview-fullscreen"
        label="全屏放映"
        icon="maximize"
        onPress={props.onFullscreen}
      />
    </View>
  );
}

/** 预览视口状态 JSON：zoom、pan、1:1 标志，以及非中性的 adjust、crop、shadow_boost、background 与无裁切时的逻辑 natural 尺寸。 */
export function viewportStateJson(
  zoom: number,
  pan: Point,
  oneToOne: boolean,
  extras?: PreviewRenderExtras,
): string {
  const payload: Record<string, unknown> = {
    zoom,
    pan: { x: pan.x, y: pan.y },
    one_to_one: oneToOne,
  };
  if (extras?.adjust != null && !isNeutralAdjust(extras.adjust)) {
    payload.adjust = extras.adjust;
  }
  const hasCrop = extras?.crop != null && !isIdentityCrop(extras.crop);
  if (hasCrop) {
    payload.crop = extras.crop;
  }
  if (extras?.shadowBoost === true) {
    payload.shadow_boost = true;
  }
  if (extras?.clipping === true) {
    payload.clipping = true;
  }
  if (extras?.focusPeaking != null && extras.focusPeaking.mode !== "off") {
    payload.focus_peaking = {
      mode: extras.focusPeaking.mode,
      color: extras.focusPeaking.color,
      sensitivity: extras.focusPeaking.sensitivity,
    };
  }
  if (typeof extras?.background === "string" && extras.background.length > 0) {
    payload.background = extras.background;
  }
  if (extras?.beforeAfter === true) {
    payload.beforeAfter = true;
  }
  if (extras?.hasDenoisedPreview === true) {
    payload.hasDenoisedPreview = true;
  }
  if (
    typeof extras?.denoiseRevision === "number" &&
    Number.isFinite(extras.denoiseRevision) &&
    (extras.denoiseRevision > 0 || extras.hasDenoisedPreview === true)
  ) {
    payload.denoiseRevision = Math.max(0, Math.floor(extras.denoiseRevision));
  }
  if (
    !hasCrop &&
    extras?.natural != null &&
    Number.isFinite(extras.natural.width) &&
    Number.isFinite(extras.natural.height) &&
    extras.natural.width > 0 &&
    extras.natural.height > 0
  ) {
    payload.natural = { width: extras.natural.width, height: extras.natural.height };
  }
  return JSON.stringify(payload);
}

/** 根据预览视图完整状态构造传给 PreviewViewport 的 JSON（beforeAfter 开启时屏蔽调色/裁切/光学叠加）。 */
export function buildPreviewViewportStateJson(opts: {
  zoom: number;
  pan: Point;
  oneToOne: boolean;
  beforeAfter: boolean;
  background: string;
  natural: Size | null;
  adjust: PreviewAdjustParams;
  crop: PreviewCropParams;
  shadowBoost: boolean;
  showClipping: boolean;
  focusPeaking: FocusPeakingState;
  denoiseRevision?: number;
  hasDenoisedPreview?: boolean;
}): string {
  const naturalOpt =
    opts.natural != null && opts.natural.width > 0 && opts.natural.height > 0 ? opts.natural : null;
  const denoiseRev =
    typeof opts.denoiseRevision === "number" && Number.isFinite(opts.denoiseRevision)
      ? opts.denoiseRevision
      : shellUi.denoisePreviewRevision();
  const hasDenoised = opts.hasDenoisedPreview === true;
  if (opts.beforeAfter) {
    return viewportStateJson(opts.zoom, opts.pan, opts.oneToOne, {
      background: opts.background,
      natural: naturalOpt,
      beforeAfter: true,
      denoiseRevision: denoiseRev,
      hasDenoisedPreview: hasDenoised,
    });
  }
  return viewportStateJson(opts.zoom, opts.pan, opts.oneToOne, {
    adjust: opts.adjust,
    crop: opts.crop,
    shadowBoost: opts.shadowBoost,
    clipping: opts.showClipping,
    focusPeaking: opts.focusPeaking,
    background: opts.background,
    natural: isIdentityCrop(opts.crop) ? naturalOpt : null,
    denoiseRevision: denoiseRev,
    hasDenoisedPreview: hasDenoised,
  });
}

/** 触发插件预览叠加框动作（经 StateApi.dispatch 派发 PluginOverlayAction）。 */
function dispatchPluginOverlayClick(item: PluginPreviewOverlayItem): void {
  if (!item.clickableAction || !item.pluginId) return;
  const cmd: Record<string, unknown> = {
    kind: "PluginOverlayAction",
    pluginId: item.pluginId,
    actionId: item.clickableAction,
  };
  if (item.slotId) cmd.slotId = item.slotId;
  dispatchPreviewCommand(cmd);
}

/** 语义化多主体检测框叠加层：线宽保持 3px，根容器 pointerEvents="none" 绝不阻断滚轮与平移。 */
function SubjectBboxOverlay(props: {
  subjects: () => PreviewSubjectBox[];
  selectedSubjectIndex: () => number | null;
  highlightedIndices?: () => ReadonlySet<number> | null;
  groupFocusMode?: () => boolean;
  reviewFocused?: () => boolean;
  taxonBbox: () => NormBBox | null;
  recognitionStatus: () => string | null;
  activeCrop: () => PreviewCropParams | null;
  origNatural: () => Size;
  imageRect: () => { x: number; y: number; width: number; height: number };
  onSelectSubject: (index: number) => void;
  onDeleteSubject: (index: number) => void;
  onContextMenuSubject?: (subjectIndex: number, e: { pagePosition?: { x?: number; y?: number } }) => void;
  pointerPassthrough?: () => boolean;
  onInteractivePressDown: () => void;
  onInteractivePressUp: () => void;
}) {
  const orderedSubjects = computed(() =>
    sortSubjectsForOverlay(
      props.subjects(),
      props.groupFocusMode?.() === true ? null : props.selectedSubjectIndex(),
      props.highlightedIndices?.() ?? null,
    ),
  );
  const origDims = () => {
    const n = props.origNatural();
    return {
      width: n.width > 0 ? n.width : 4000,
      height: n.height > 0 ? n.height : 3000,
    };
  };
  const projectBox = (bbox: NormBBox): NormBBox | null => {
    const crop = props.activeCrop();
    if (crop == null) return bbox;
    const d = origDims();
    return projectBboxOrigToCropped(bbox, crop, d.width, d.height);
  };
  const fallbackBox = computed<NormBBox | null>(() => {
    if (props.subjects().length > 0) return null;
    const raw = props.taxonBbox();
    if (raw == null) return null;
    return projectBox(raw);
  });
  const fallbackColor = () => {
    const status = (props.recognitionStatus() ?? "").toLowerCase();
    if (status === "needs_review" || status === "needsreview") return token("pitta-warning");
    if (status === "confirmed") return token("pitta-success");
    return token("primary");
  };

  return (
    <View
      testID="preview-bbox-overlay"
      accessible={false}
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        bottom: 0,
        overflow: "hidden",
        pointerEvents: "none",
      }}
    >
      <Each of={orderedSubjects()} key={(s) => s.index}>
        {(subj) => {
          const projected = () => projectBox(subj().bbox);
          const rect = () => props.imageRect();
          const left = () => {
            const p = projected();
            return p != null ? rect().x + p.x1 * rect().width : 0;
          };
          const top = () => {
            const p = projected();
            return p != null ? rect().y + p.y1 * rect().height : 0;
          };
          const width = () => {
            const p = projected();
            return p != null ? Math.max(2, (p.x2 - p.x1) * rect().width) : 0;
          };
          const height = () => {
            const p = projected();
            return p != null ? Math.max(2, (p.y2 - p.y1) * rect().height) : 0;
          };
          const groupSet = () => props.highlightedIndices?.() ?? null;
          const groupFocusOnly = () => props.groupFocusMode?.() === true;
          const isSelected = () => !groupFocusOnly() && props.selectedSubjectIndex() === subj().index;
          const isGroupHighlighted = () => {
            const set = groupSet();
            return set != null && set.has(subj().index);
          };
          const isHighlighted = () => isSelected() || isGroupHighlighted();
          const isDimmed = () => {
            const set = groupSet();
            if (set != null) return !set.has(subj().index);
            if (groupFocusOnly()) return false;
            return (
              props.reviewFocused?.() === true &&
              props.selectedSubjectIndex() != null &&
              !isSelected()
            );
          };
          const isVerified = () => subj().verified === true;
          const isNeedsReview = () => subj().needsReview === true;
          const isUnrecognized = () => {
            const s = subj();
            const name = (s.displayName ?? "").trim();
            return s.unrecognized === true || name.length === 0 || name === "<未识别>";
          };
          const accent = () => {
            if (isSelected()) return token("primary");
            if (isGroupHighlighted()) {
              return isNeedsReview() || isUnrecognized() ? token("pitta-warning") : token("primary");
            }
            if (isVerified()) return token("pitta-success");
            if (isNeedsReview()) return token("pitta-warning");
            if (isUnrecognized()) return token("muted-foreground");
            return token("foreground");
          };
          const fillOpacity = () => {
            if (isSelected()) return 0.05;
            return 0;
          };
          const badgeLabel = () =>
            formatSubjectBadgeLabel(
              subj().index,
              subj().displayName,
              isHighlighted() ? Math.max(width(), 80) : width(),
            );
          const badgeTextColor = () => {
            if (isSelected()) return token("primary-foreground");
            if (isGroupHighlighted()) {
              return isNeedsReview() || isUnrecognized() ? token("pitta-warning") : token("primary");
            }
            if (isNeedsReview()) return token("pitta-warning");
            if (isUnrecognized()) return token("muted-foreground");
            return token("foreground");
          };
          const badgeRightReserve = () => {
            if (isSelected()) return isVerified() ? 44 : 24;
            return isVerified() ? 24 : 6;
          };
          const deleteInside = () => width() >= 44 && height() >= 24;
          const passthrough = () => props.pointerPassthrough?.() === true;
          return (
            <If when={projected() != null}>
              {() => (
                <View
                  testID={"preview-bbox-" + String(subj().index)}
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: left(),
                    top: top(),
                    width: width(),
                    height: height(),
                    borderWidth: isDimmed() ? 1 : isSelected() ? 3.5 : 3,
                    borderStyle: "solid",
                    borderColor: accent(),
                    opacity: isDimmed() ? 0.18 : 1,
                    pointerEvents: "none",
                  }}
                >
                  <If when={fillOpacity() > 0}>
                    {() => (
                      <View
                        accessible={false}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          right: 0,
                          bottom: 0,
                          backgroundColor: accent(),
                          opacity: fillOpacity(),
                          pointerEvents: "none",
                        }}
                      />
                    )}
                  </If>
                  <View
                    testID={"preview-bbox-badge-" + String(subj().index)}
                    accessible={!passthrough()}
                    role={passthrough() ? undefined : "button"}
                    accessibilityLabel={badgeLabel()}
                    accessibilityState={{ selected: isHighlighted() }}
                    onPressDown={passthrough() ? undefined : props.onInteractivePressDown}
                    onPressUp={passthrough() ? undefined : props.onInteractivePressUp}
                    onPress={passthrough() ? undefined : () => props.onSelectSubject(subj().index)}
                    onContextMenu={passthrough() ? undefined : (e) => props.onContextMenuSubject?.(subj().index, e)}
                    style={{
                      position: "absolute",
                      top: 2,
                      left: 2,
                      maxWidth: Math.max(isHighlighted() ? 116 : 24, width() - badgeRightReserve()),
                      paddingHorizontal: 5,
                      paddingVertical: 1,
                      borderRadius: 2,
                      backgroundColor: isSelected() ? token("primary") : token("popover"),
                      borderWidth: isSelected() ? 0 : isGroupHighlighted() ? 1.5 : HAIRLINE,
                      borderStyle: "solid",
                      borderColor: isSelected() ? "transparent" : accent(),
                      pointerEvents: passthrough() ? "none" : "auto",
                    }}
                  >
                    <Text
                      style={{
                        fontSize: TEXT.caption,
                        fontWeight: "600",
                        color: badgeTextColor(),
                        numberOfLines: 1,
                        textOverflow: "ellipsis",
                      }}
                    >
                      {badgeLabel()}
                    </Text>
                  </View>
                  <If when={isVerified()}>
                    {() => (
                      <View
                        testID={"preview-subject-verified-" + String(subj().index)}
                        accessible={false}
                        style={{
                          position: "absolute",
                          top: 2,
                          right: 2,
                          width: 18,
                          height: 18,
                          borderRadius: 2,
                          backgroundColor: token("popover"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("pitta-success"),
                          alignItems: "center",
                          justifyContent: "center",
                          pointerEvents: "none",
                        }}
                      >
                        <Icon name="check" size={12} color={token("pitta-success")} />
                      </View>
                    )}
                  </If>
                  <If when={isSelected()}>
                    {() => (
                      <View
                        testID={"preview-subject-delete-" + String(subj().index)}
                        accessible={!passthrough()}
                        role={passthrough() ? undefined : "button"}
                        accessibilityLabel={"删除主体 " + String(subj().index + 1)}
                        onPressDown={passthrough() ? undefined : props.onInteractivePressDown}
                        onPressUp={passthrough() ? undefined : props.onInteractivePressUp}
                        onPress={passthrough() ? undefined : () => props.onDeleteSubject(subj().index)}
                        style={{
                          position: "absolute",
                          top: deleteInside() ? 2 : -20,
                          right: !deleteInside() ? 0 : isVerified() ? 22 : 2,
                          width: 18,
                          height: 18,
                          borderRadius: 2,
                          backgroundColor: token("popover"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("pitta-danger"),
                          alignItems: "center",
                          justifyContent: "center",
                          pointerEvents: passthrough() ? "none" : "auto",
                        }}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Icon name="close" size={12} color={token("pitta-danger")} />
                      </View>
                    )}
                  </If>
                </View>
              )}
            </If>
          );
        }}
      </Each>
      <If when={fallbackBox() != null}>
        {() => {
          const rect = () => props.imageRect();
          const p = () => fallbackBox()!;
          const left = () => rect().x + p().x1 * rect().width;
          const top = () => rect().y + p().y1 * rect().height;
          const width = () => Math.max(2, (p().x2 - p().x1) * rect().width);
          const height = () => Math.max(2, (p().y2 - p().y1) * rect().height);
          const col = () => fallbackColor();
          return (
            <View
              testID="preview-bbox-fallback"
              accessible={false}
              style={{
                position: "absolute",
                left: left(),
                top: top(),
                width: width(),
                height: height(),
                borderWidth: 3,
                borderStyle: "solid",
                borderColor: col(),
                pointerEvents: "none",
              }}
            >
              <View
                accessible={false}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  right: 0,
                  bottom: 0,
                  backgroundColor: col(),
                  opacity: 0.1,
                  pointerEvents: "none",
                }}
              />
              <View
                testID="preview-bbox-fallback-badge"
                accessible={false}
                style={{
                  position: "absolute",
                  top: 2,
                  left: 2,
                  paddingHorizontal: 4,
                  paddingVertical: 1,
                  borderRadius: 2,
                  backgroundColor: token("popover"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: col(),
                  pointerEvents: "none",
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("foreground") }}>{"#1"}</Text>
              </View>
            </View>
          );
        }}
      </If>
    </View>
  );
}

/** 插件预览标注叠加层（3px 边框 + label/置信度百分比，支持裁切投影且不拦截滚轮缩放）。 */
function PluginPreviewOverlay(props: {
  overlays: () => PluginPreviewOverlayItem[];
  activeCrop: () => PreviewCropParams | null;
  origNatural: () => Size;
  imageRect: () => { x: number; y: number; width: number; height: number };
  onClickOverlay: (item: PluginPreviewOverlayItem) => void;
  pointerPassthrough?: () => boolean;
  onInteractivePressDown: () => void;
  onInteractivePressUp: () => void;
}) {
  const indexed = computed(() => props.overlays().map((item, idx) => ({ idx, item })));
  const origDims = () => {
    const n = props.origNatural();
    return {
      width: n.width > 0 ? n.width : 4000,
      height: n.height > 0 ? n.height : 3000,
    };
  };
  const projectBox = (bbox: NormBBox): NormBBox | null => {
    const crop = props.activeCrop();
    if (crop == null) return bbox;
    const d = origDims();
    return projectBboxOrigToCropped(bbox, crop, d.width, d.height);
  };

  return (
    <View
      testID="preview-plugin-overlay"
      accessible={false}
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        bottom: 0,
        overflow: "hidden",
        pointerEvents: "none",
      }}
    >
      <Each of={indexed()} key={(entry) => entry.idx}>
        {(entry) => {
          const projected = () => projectBox(entry().item.bbox);
          const rect = () => props.imageRect();
          const left = () => {
            const p = projected();
            return p != null ? rect().x + p.x1 * rect().width : 0;
          };
          const top = () => {
            const p = projected();
            return p != null ? rect().y + p.y1 * rect().height : 0;
          };
          const width = () => {
            const p = projected();
            return p != null ? Math.max(2, (p.x2 - p.x1) * rect().width) : 0;
          };
          const height = () => {
            const p = projected();
            return p != null ? Math.max(2, (p.y2 - p.y1) * rect().height) : 0;
          };
          const labelText = () => (entry().item.label ?? "").trim();
          const confText = () => formatOverlayConfidence(entry().item.confidence);
          const hasCaption = () => labelText().length > 0 || confText() != null;
          const clickable = () =>
            Boolean(entry().item.clickableAction && entry().item.pluginId);
          const passthrough = () => props.pointerPassthrough?.() === true;
          const interactive = () => clickable() && !passthrough();
          return (
            <If when={projected() != null}>
              {() => (
                <View
                  testID={"preview-plugin-overlay-" + String(entry().idx)}
                  accessible={false}
                  style={{
                    position: "absolute",
                    left: left(),
                    top: top(),
                    width: width(),
                    height: height(),
                    borderWidth: 3,
                    borderStyle: "solid",
                    borderColor: token("primary"),
                    pointerEvents: "none",
                  }}
                >
                  <View
                    accessible={false}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      right: 0,
                      bottom: 0,
                      backgroundColor: token("primary"),
                      opacity: 0.08,
                      pointerEvents: "none",
                    }}
                  />
                  <If when={hasCaption()}>
                    {() => (
                      <View
                        testID={"preview-plugin-overlay-badge-" + String(entry().idx)}
                        accessible={interactive()}
                        role={interactive() ? "button" : undefined}
                        accessibilityLabel={labelText() || confText() || undefined}
                        onPressDown={interactive() ? props.onInteractivePressDown : undefined}
                        onPressUp={interactive() ? props.onInteractivePressUp : undefined}
                        onPress={interactive() ? () => props.onClickOverlay(entry().item) : undefined}
                        style={{
                          position: "absolute",
                          top: height() >= 24 ? 2 : -22,
                          left: 2,
                          maxWidth: Math.max(96, width() - 4),
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 4,
                          paddingHorizontal: 5,
                          paddingVertical: 1,
                          borderRadius: 2,
                          backgroundColor: token("popover"),
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("primary"),
                          pointerEvents: interactive() ? "auto" : "none",
                        }}
                      >
                        <If when={labelText().length > 0}>
                          <Text
                            style={{
                              fontSize: TEXT.caption,
                              fontWeight: "500",
                              color: token("foreground"),
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {labelText()}
                          </Text>
                        </If>
                        <If when={confText() != null}>
                          <Text
                            style={{
                              fontSize: TEXT.caption,
                              color: token("muted-foreground"),
                              fontVariant: ["tabular-nums"],
                            }}
                          >
                            {confText() ?? ""}
                          </Text>
                        </If>
                      </View>
                    )}
                  </If>
                </View>
              )}
            </If>
          );
        }}
      </Each>
    </View>
  );
}

/** 手动框选矩形叠加层（3px 边框 + 半透明底色，松手后右上角带一键取消按钮）。 */
function RegionSelectOverlay(props: {
  bbox: () => NormBBox | null;
  dragging: () => boolean;
  activeCrop: () => PreviewCropParams | null;
  origNatural: () => Size;
  imageRect: () => { x: number; y: number; width: number; height: number };
  onCancel: () => void;
  onInteractivePressDown: () => void;
  onInteractivePressUp: () => void;
}) {
  const projected = computed<NormBBox | null>(() => {
    const raw = props.bbox();
    if (raw == null) return null;
    const crop = props.activeCrop();
    if (crop == null) return raw;
    const n = props.origNatural();
    return projectBboxOrigToCropped(raw, crop, n.width > 0 ? n.width : 4000, n.height > 0 ? n.height : 3000);
  });

  return (
    <If when={projected() != null}>
      {() => {
        const rect = () => props.imageRect();
        const p = () => projected()!;
        const left = () => rect().x + p().x1 * rect().width;
        const top = () => rect().y + p().y1 * rect().height;
        const width = () => Math.max(2, (p().x2 - p().x1) * rect().width);
        const height = () => Math.max(2, (p().y2 - p().y1) * rect().height);
        const inside = () => width() >= 28 && height() >= 24;
        return (
          <View
            testID="preview-region-overlay"
            accessible={false}
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              overflow: "hidden",
              pointerEvents: "none",
            }}
          >
            <View
              testID="preview-region-bbox"
              accessible={false}
              style={{
                position: "absolute",
                left: left(),
                top: top(),
                width: width(),
                height: height(),
                borderWidth: 3,
                borderStyle: "solid",
                borderColor: token("pitta-warning"),
                pointerEvents: "none",
              }}
            >
              <View
                accessible={false}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  right: 0,
                  bottom: 0,
                  backgroundColor: token("pitta-warning"),
                  opacity: 0.12,
                  pointerEvents: "none",
                }}
              />
              <If when={!props.dragging()}>
                {() => (
                  <View
                    testID="preview-region-bbox-cancel"
                    accessible
                    role="button"
                    accessibilityLabel="取消框选"
                    onPressDown={props.onInteractivePressDown}
                    onPressUp={props.onInteractivePressUp}
                    onPress={props.onCancel}
                    style={{
                      position: "absolute",
                      top: inside() ? 2 : -22,
                      right: inside() ? 2 : 0,
                      width: 20,
                      height: 20,
                      borderRadius: 3,
                      backgroundColor: token("popover"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("pitta-warning"),
                      alignItems: "center",
                      justifyContent: "center",
                      pointerEvents: "auto",
                    }}
                    hoverStyle={{ backgroundColor: token("accent") }}
                  >
                    <Icon name="close" size={12} color={token("pitta-warning")} />
                  </View>
                )}
              </If>
            </View>
          </View>
        );
      }}
    </If>
  );
}

/** 相机 AF 对焦点光学准星叠加层（28×28 中空准星，中心 6px 净空不遮鸟眼，支持裁切投影且不拦截指针）。 */
function AfReticleOverlay(props: {
  focusPoint: () => PreviewFocusPoint | null;
  activeCrop: () => PreviewCropParams | null;
  origNatural: () => Size;
  imageRect: () => { x: number; y: number; width: number; height: number };
}) {
  const projected = computed<Point | null>(() => {
    const fp = props.focusPoint();
    if (fp == null) return null;
    const crop = props.activeCrop();
    const n = props.origNatural();
    const pt =
      crop != null
        ? projectPointOrigToCropped(fp.x, fp.y, crop, n.width > 0 ? n.width : 4000, n.height > 0 ? n.height : 3000)
        : { x: fp.x, y: fp.y };
    if (pt.x < 0 || pt.x > 1 || pt.y < 0 || pt.y > 1) return null;
    return pt;
  });

  const BOX = 28;
  const HALF = 14;
  const CORNER = 6;
  const STROKE = HAIRLINE;

  return (
    <If when={projected() != null}>
      {() => {
        const rect = () => props.imageRect();
        const pt = () => projected()!;
        const isCircle = () => props.focusPoint()?.shape === "circle";
        const left = () => rect().x + pt().x * rect().width - HALF;
        const top = () => rect().y + pt().y * rect().height - HALF;
        const col = () => token("color-focus");
        return (
          <View
            testID="preview-af-overlay"
            accessible={false}
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              overflow: "hidden",
              pointerEvents: "none",
            }}
          >
            <View
              testID="preview-af-reticle"
              accessible={false}
              style={{
                position: "absolute",
                left: left(),
                top: top(),
                width: BOX,
                height: BOX,
                borderRadius: isCircle() ? HALF : 0,
                borderWidth: isCircle() ? STROKE : 0,
                borderStyle: "solid",
                borderColor: isCircle() ? col() : "transparent",
                pointerEvents: "none",
              }}
            >
              <If when={!isCircle()}>
                {() => (
                  <View
                    testID="preview-af-reticle-corners"
                    accessible={false}
                    style={{ position: "absolute", top: 0, left: 0, right: 0, bottom: 0, pointerEvents: "none" }}
                  >
                    <View style={{ position: "absolute", top: 0, left: 0, width: CORNER, height: STROKE, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", top: 0, left: 0, width: STROKE, height: CORNER, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", top: 0, right: 0, width: CORNER, height: STROKE, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", top: 0, right: 0, width: STROKE, height: CORNER, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", bottom: 0, left: 0, width: CORNER, height: STROKE, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", bottom: 0, left: 0, width: STROKE, height: CORNER, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", bottom: 0, right: 0, width: CORNER, height: STROKE, backgroundColor: col(), pointerEvents: "none" }} />
                    <View style={{ position: "absolute", bottom: 0, right: 0, width: STROKE, height: CORNER, backgroundColor: col(), pointerEvents: "none" }} />
                  </View>
                )}
              </If>
              <View style={{ position: "absolute", top: 13.25, left: 5, width: 5, height: STROKE, backgroundColor: col(), pointerEvents: "none" }} />
              <View style={{ position: "absolute", top: 13.25, right: 5, width: 5, height: STROKE, backgroundColor: col(), pointerEvents: "none" }} />
              <View style={{ position: "absolute", top: 5, left: 13.25, width: STROKE, height: 5, backgroundColor: col(), pointerEvents: "none" }} />
              <View style={{ position: "absolute", bottom: 5, left: 13.25, width: STROKE, height: 5, backgroundColor: col(), pointerEvents: "none" }} />
            </View>
          </View>
        );
      }}
    </If>
  );
}

/** 右上角降噪预览实时对比悬浮条（活动降噪预览时显露：分屏 / 降噪后 / 原片 + 退出降噪）。 */
function PreviewDenoiseHud(props: {
  compareMode: () => DenoiseCompareMode;
  lightsOut: () => string;
  onSelectCompare: (mode: DenoiseCompareMode) => void;
  onExit: () => void;
}) {
  const modes: readonly { id: DenoiseCompareMode; testID: string; label: string }[] = [
    { id: "split", testID: "preview-denoise-compare-split", label: "分屏" },
    { id: "after", testID: "preview-denoise-compare-after", label: "降噪后" },
    { id: "before", testID: "preview-denoise-compare-before", label: "原片" },
  ];
  return (
    <View
      testID="preview-denoise-hud"
      style={{
        position: "absolute",
        top: 10,
        right: 10,
        flexDirection: "row",
        alignItems: "center",
        gap: 3,
        paddingHorizontal: 6,
        paddingVertical: 3,
        borderRadius: RADIUS.inner,
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: token("zone-a-hud-border"),
        backgroundColor: token("zone-a-hud-bg"),
        boxShadow: hudShadow(),
        opacity: props.lightsOut() === "blackout" ? 0 : props.lightsOut() === "dim" ? 0.25 : 1,
        pointerEvents: "auto",
      }}
      hoverStyle={{ opacity: 1 }}
    >
      <Icon name="sparkles" size={12} color={token("primary")} />
      <Each of={modes} key={(m) => m.id}>
        {(m) => {
          const active = () => props.compareMode() === m().id;
          return (
            <View
              testID={m().testID}
              accessible
              role="button"
              focusable
              accessibilityLabel={m().label}
              accessibilityState={{ selected: active() }}
              onPress={() => props.onSelectCompare(m().id)}
              style={{
                height: 20,
                paddingHorizontal: 6,
                borderRadius: 3,
                borderWidth: HAIRLINE,
                borderStyle: "solid",
                borderColor: active() ? token("primary") : "transparent",
                backgroundColor: active() ? token("selection") : "transparent",
                alignItems: "center",
                justifyContent: "center",
              }}
              hoverStyle={{ backgroundColor: active() ? token("selection") : token("accent") }}
              focusStyle={shellFocus()}
            >
              <Text
                style={{
                  fontSize: TEXT.caption,
                  fontWeight: "500",
                  color: active() ? token("primary") : token("zone-a-ink"),
                }}
              >
                {m().label}
              </Text>
            </View>
          );
        }}
      </Each>
      <View style={{ width: HAIRLINE, height: 12, marginHorizontal: 1, backgroundColor: token("zone-a-hud-border") }} />
      <View
        testID="preview-denoise-exit"
        accessible
        role="button"
        focusable
        accessibilityLabel="退出降噪"
        onPress={props.onExit}
        style={{
          height: 20,
          paddingHorizontal: 6,
          borderRadius: 3,
          alignItems: "center",
          justifyContent: "center",
        }}
        hoverStyle={{ backgroundColor: token("accent") }}
        focusStyle={shellFocus()}
      >
        <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("zone-a-ink-muted") }}>
          {"退出降噪"}
        </Text>
      </View>
    </View>
  );
}

const DENOISE_SPLIT_MIN = 0.05;
const DENOISE_SPLIT_MAX = 0.95;
const DENOISE_SPLIT_THROTTLE_MS = 16;

function clampDenoiseSplitRatio(value: number): number {
  if (!Number.isFinite(value)) return 0.5;
  return Math.max(DENOISE_SPLIT_MIN, Math.min(DENOISE_SPLIT_MAX, value));
}

/** 主画布降噪分屏卷帘叠加层：沿实际显示图片矩形渲染垂直分割线与 `< | >` 拖拽握把，支持平滑左右拖拽实时对比原片与降噪效果。 */
function PreviewDenoiseSplitOverlay(props: {
  imageRect: () => { x: number; y: number; width: number; height: number };
  splitRatio: () => number;
  onDragRatio: (nextRatio: number, commitImmediate: boolean) => void;
  onDragStateChange: (dragging: boolean) => void;
}) {
  const dragging = signal(false);
  let startCoordX = 0;
  let startRatio = 0.5;
  let usedPageCoords = false;

  const readCoord = (e?: {
    pagePosition?: { x?: number; y?: number };
    position?: { x?: number; y?: number };
  }): { x: number; isPage: boolean } | null => {
    if (typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x)) {
      return { x: e.pagePosition.x, isPage: true };
    }
    if (typeof e?.position?.x === "number" && Number.isFinite(e.position.x)) {
      return { x: e.position.x, isPage: false };
    }
    return null;
  };

  const ratioFromStageX = (stageX: number): number => {
    const rect = props.imageRect();
    const w = rect.width > 0 ? rect.width : 1;
    return clampDenoiseSplitRatio((stageX - rect.x) / w);
  };

  const ratioFromMove = (e?: {
    pagePosition?: { x?: number; y?: number };
    position?: { x?: number; y?: number };
  }): number | null => {
    const rect = props.imageRect();
    const w = rect.width > 0 ? rect.width : 1;
    if (usedPageCoords && typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x)) {
      return clampDenoiseSplitRatio(startRatio + (e.pagePosition.x - startCoordX) / w);
    }
    if (typeof e?.position?.x === "number" && Number.isFinite(e.position.x)) {
      return ratioFromStageX(e.position.x);
    }
    return null;
  };

  const beginDrag = (
    e?: {
      pagePosition?: { x?: number; y?: number };
      position?: { x?: number; y?: number };
    },
    jumpToStagePosition = false,
  ) => {
    let baseRatio = clampDenoiseSplitRatio(props.splitRatio());
    if (jumpToStagePosition && typeof e?.position?.x === "number" && Number.isFinite(e.position.x)) {
      baseRatio = ratioFromStageX(e.position.x);
      props.onDragRatio(baseRatio, false);
    }
    const c = readCoord(e);
    startCoordX = c ? c.x : 0;
    usedPageCoords = Boolean(c?.isPage);
    startRatio = baseRatio;
    if (!dragging()) {
      dragging.set(true);
      props.onDragStateChange(true);
    }
  };

  const endDrag = (finalRatio?: number | null) => {
    if (!dragging()) return;
    dragging.set(false);
    props.onDragStateChange(false);
    const committed = finalRatio != null ? clampDenoiseSplitRatio(finalRatio) : clampDenoiseSplitRatio(props.splitRatio());
    props.onDragRatio(committed, true);
  };

  cleanup(() => {
    if (dragging()) {
      dragging.set(false);
      props.onDragStateChange(false);
    }
  });

  const lineX = () => {
    const rect = props.imageRect();
    return rect.x + clampDenoiseSplitRatio(props.splitRatio()) * Math.max(0, rect.width);
  };
  const topY = () => props.imageRect().y;
  const spanH = () => Math.max(0, props.imageRect().height);
  const handleCenterY = () => topY() + spanH() / 2;

  return (
    <View
      testID="preview-denoise-split-curtain"
      accessible={false}
      onMouseMove={(e: Partial<MouseEvent>) => {
        if (!dragging()) return;
        if (e?.pressedButton == null) {
          endDrag(ratioFromMove(e));
          return;
        }
        const next = ratioFromMove(e);
        if (next != null) {
          props.onDragRatio(next, false);
        }
      }}
      onMouseUp={(e?: Partial<MouseEvent>) => {
        if (!dragging()) return;
        endDrag(ratioFromMove(e));
      }}
      onMouseLeave={() => {
        if (dragging()) {
          endDrag(null);
        }
      }}
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        right: 0,
        bottom: 0,
        pointerEvents: dragging() ? "auto" : "box-none",
        cursor: dragging() ? "ew-resize" : "default",
      }}
    >
      {/* 16px 隐形热区，覆盖整条垂直分割线便于随处按住拖动 */}
      <View
        testID="preview-denoise-split-line-hit"
        accessible={false}
        onPressDown={(e: Partial<PressEvent>) => beginDrag(e, false)}
        onPanStart={(e: Partial<PanEvent>) => {
          if (!dragging()) {
            startCoordX = e?.origin?.x ?? 0;
            usedPageCoords = true;
            startRatio = clampDenoiseSplitRatio(props.splitRatio());
            dragging.set(true);
            props.onDragStateChange(true);
          }
        }}
        onPanEnd={(e: Partial<PanEvent>) => {
          if (!dragging()) return;
          const rect = props.imageRect();
          const w = rect.width > 0 ? rect.width : 1;
          const dx = e?.translation?.x ?? 0;
          const next = e?.cancelled ? startRatio : clampDenoiseSplitRatio(startRatio + dx / w);
          endDrag(next);
        }}
        style={{
          position: "absolute",
          left: lineX() - 8,
          top: topY(),
          width: 16,
          height: spanH(),
          alignItems: "center",
          pointerEvents: "auto",
          cursor: "ew-resize",
        }}
      >
        <View
          testID="preview-denoise-split-line"
          accessible={false}
          style={{
            width: 2,
            height: spanH(),
            backgroundColor: token("primary"),
            boxShadow: hudShadow(),
            pointerEvents: "none",
          }}
        />
      </View>

      {/* 中央 `< | >` 卷帘拖拽胶囊握把 */}
      <View
        testID="preview-denoise-split-handle"
        accessible
        role="button"
        accessibilityLabel="拖动降噪对比卷帘"
        onPressDown={(e: Partial<PressEvent>) => beginDrag(e, false)}
        onPanStart={(e: Partial<PanEvent>) => {
          if (!dragging()) {
            startCoordX = e?.origin?.x ?? 0;
            usedPageCoords = true;
            startRatio = clampDenoiseSplitRatio(props.splitRatio());
            dragging.set(true);
            props.onDragStateChange(true);
          }
        }}
        onPanEnd={(e: Partial<PanEvent>) => {
          if (!dragging()) return;
          const rect = props.imageRect();
          const w = rect.width > 0 ? rect.width : 1;
          const dx = e?.translation?.x ?? 0;
          const next = e?.cancelled ? startRatio : clampDenoiseSplitRatio(startRatio + dx / w);
          endDrag(next);
        }}
        style={{
          position: "absolute",
          left: lineX() - 22,
          top: handleCenterY() - 13,
          width: 44,
          height: 26,
          borderRadius: 999,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
          gap: 3,
          borderWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("primary"),
          backgroundColor: token("zone-a-hud-bg"),
          boxShadow: hudShadow(),
          pointerEvents: "auto",
          cursor: "ew-resize",
        }}
        hoverStyle={{ backgroundColor: token("selection") }}
      >
        <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("primary") }}>
          {"< | >"}
        </Text>
      </View>
    </View>
  );
}

/** 右上角审片浮标（暗部提亮仅预览标识 / 对焦峰值模式、颜色与灵敏度调节，常态隐藏）。 */
function PreviewInspectBadges(props: {
  shadowBoost: () => boolean;
  focusPeaking: () => FocusPeakingState;
  belowDenoiseHud?: () => boolean;
}) {
  const peakingOn = () => props.focusPeaking().mode !== "off";
  const peakingModeLabel = () => (props.focusPeaking().mode === "details" ? "峰值 细节" : "峰值 边缘");
  const peakingColorLabel = () => {
    const c = props.focusPeaking().color;
    if (c === "red") return "红";
    if (c === "cyan") return "青";
    return "绿";
  };
  const peakingSwatchColor = () => {
    const c = props.focusPeaking().color;
    if (c === "red") return token("pitta-danger");
    if (c === "cyan") return token("chart-3");
    return token("pitta-success");
  };
  const peakingSensLabel = () => {
    const s = props.focusPeaking().sensitivity;
    if (s === "low") return "灵敏度 低";
    if (s === "high") return "灵敏度 高";
    return "灵敏度 中";
  };

  return (
    <If when={props.shadowBoost() || peakingOn()}>
      {() => (
        <View
          testID="preview-inspect-badges"
          style={{
            position: "absolute",
            top: props.belowDenoiseHud?.() ? 42 : 10,
            right: 10,
            flexDirection: "row",
            alignItems: "center",
            gap: 6,
            pointerEvents: "box-none",
          }}
        >
          <If when={props.shadowBoost()}>
            {() => (
              <View
                testID="preview-shadow-boost-badge"
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 6,
                  paddingHorizontal: 8,
                  paddingVertical: 3,
                  borderRadius: RADIUS.inner,
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("pitta-warning"),
                  backgroundColor: token("popover"),
                  pointerEvents: "auto",
                }}
              >
                <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("pitta-warning") }}>
                  {"暗部提亮 仅预览"}
                </Text>
                <View
                  testID="preview-shadow-boost-close"
                  accessible
                  role="button"
                  accessibilityLabel="关闭暗部提亮"
                  onPress={() => dispatchPreviewCommand({ kind: "ToggleShadowBoost" })}
                  style={{
                    width: 16,
                    height: 16,
                    borderRadius: 3,
                    alignItems: "center",
                    justifyContent: "center",
                  }}
                  hoverStyle={{ backgroundColor: token("accent") }}
                >
                  <Icon name="close" size={11} color={token("muted-foreground")} />
                </View>
              </View>
            )}
          </If>
          <If when={peakingOn()}>
            {() => (
              <View
                testID="preview-peaking-badge"
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 4,
                  paddingHorizontal: 8,
                  paddingVertical: 3,
                  borderRadius: RADIUS.inner,
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("border"),
                  backgroundColor: token("popover"),
                  pointerEvents: "auto",
                }}
              >
                <View
                  testID="preview-peaking-mode-btn"
                  accessible
                  role="button"
                  accessibilityLabel="切换对焦峰值模式"
                  onPress={() => dispatchPreviewCommand({ kind: "CycleFocusPeaking" })}
                  style={{ paddingHorizontal: 4, paddingVertical: 1, borderRadius: 3 }}
                  hoverStyle={{ backgroundColor: token("accent") }}
                >
                  <Text style={textStyle("caption", "foreground", "500")}>{peakingModeLabel()}</Text>
                </View>
                <View style={{ width: HAIRLINE, height: 12, backgroundColor: token("border") }} />
                <View
                  testID="preview-peaking-color-btn"
                  accessible
                  role="button"
                  accessibilityLabel="切换对焦峰值颜色"
                  onPress={() => dispatchPreviewCommand({ kind: "CycleFocusPeakingColor" })}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 4,
                    paddingHorizontal: 4,
                    paddingVertical: 1,
                    borderRadius: 3,
                  }}
                  hoverStyle={{ backgroundColor: token("accent") }}
                >
                  <View
                    testID="preview-peaking-color-swatch"
                    accessible={false}
                    style={{
                      width: 8,
                      height: 8,
                      borderRadius: 999,
                      backgroundColor: peakingSwatchColor(),
                    }}
                  />
                  <Text style={textStyle("caption", "muted-foreground")}>{peakingColorLabel()}</Text>
                </View>
                <View style={{ width: HAIRLINE, height: 12, backgroundColor: token("border") }} />
                <View
                  testID="preview-peaking-sens-btn"
                  accessible
                  role="button"
                  accessibilityLabel="切换对焦峰值灵敏度"
                  onPress={() => dispatchPreviewCommand({ kind: "CycleFocusPeakingSensitivity" })}
                  style={{ paddingHorizontal: 4, paddingVertical: 1, borderRadius: 3 }}
                  hoverStyle={{ backgroundColor: token("accent") }}
                >
                  <Text style={textStyle("caption", "muted-foreground")}>{peakingSensLabel()}</Text>
                </View>
                <View
                  testID="preview-peaking-close"
                  accessible
                  role="button"
                  accessibilityLabel="关闭对焦峰值"
                  onPress={() => dispatchPreviewCommand({ kind: "SetFocusPeakingMode", mode: "off" })}
                  style={{
                    width: 16,
                    height: 16,
                    borderRadius: 3,
                    alignItems: "center",
                    justifyContent: "center",
                  }}
                  hoverStyle={{ backgroundColor: token("accent") }}
                >
                  <Icon name="close" size={11} color={token("muted-foreground")} />
                </View>
              </View>
            )}
          </If>
        </View>
      )}
    </If>
  );
}

/** 右下角 1:1 审焦导航缩略图（136×96pt，放大溢出时显露，支持点击/拖拽瞬移主视口）。 */
function PreviewMinimap(props: {
  geom: () => MinimapGeometry | null;
  thumbSrc: () => string;
  zoomPct: () => number;
  viewportWidth: () => number;
  wellBg: () => string;
  onNavigate: (pos: Point, forceSync: boolean) => void;
  onCommit: () => void;
}) {
  let dragging = false;
  return (
    <If when={props.geom() != null}>
      {() => {
        const g = () => props.geom()!;
        const bottomOffset = () => (props.viewportWidth() < MINIMAP_NARROW_VIEWPORT_WIDTH ? 56 : 12);
        return (
          <View
            testID="preview-minimap"
            style={{
              position: "absolute",
              right: 12,
              bottom: bottomOffset(),
              width: MINIMAP_W,
              height: MINIMAP_H,
              padding: MINIMAP_PAD,
              borderRadius: RADIUS.inner,
              backgroundColor: props.wellBg(),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              boxShadow: hudShadow(),
            }}
          >
            <View
              testID="preview-minimap-inner"
              focusable={false}
              onPress={(e: Partial<PressEvent>) => {
                if (e?.position != null) props.onNavigate(e.position, true);
              }}
              onPressDown={(e: Partial<PressEvent>) => {
                dragging = true;
                if (e?.position != null) props.onNavigate(e.position, false);
              }}
              onMouseMove={(e: Partial<MouseEvent>) => {
                if (!dragging) return;
                if (e?.pressedButton == null) {
                  dragging = false;
                  props.onCommit();
                  return;
                }
                if (e?.position != null) props.onNavigate(e.position, false);
              }}
              onMouseUp={() => {
                if (dragging) {
                  dragging = false;
                  props.onCommit();
                }
              }}
              onTouchMove={(e: Partial<GestureResponderEvent>) => {
                if (!dragging) return;
                if (typeof e?.locationX === "number" && typeof e?.locationY === "number") {
                  props.onNavigate({ x: e.locationX, y: e.locationY }, false);
                }
              }}
              onTouchEnd={(e: Partial<GestureResponderEvent>) => {
                if (!dragging) return;
                if (typeof e?.locationX === "number" && typeof e?.locationY === "number") {
                  props.onNavigate({ x: e.locationX, y: e.locationY }, false);
                }
                dragging = false;
                props.onCommit();
              }}
              onMouseLeave={() => {
                if (dragging) {
                  dragging = false;
                  props.onCommit();
                }
              }}
              style={{
                flex: 1,
                position: "relative",
                overflow: "hidden",
                cursor: "pointer",
              }}
            >
              <If when={props.thumbSrc().length > 0}>
                {() => (
                  <Image
                    testID="preview-minimap-thumb"
                    src={props.thumbSrc()}
                    accessible={false}
                    style={{
                      position: "absolute",
                      left: g().thumbRect.x,
                      top: g().thumbRect.y,
                      width: g().thumbRect.width,
                      height: g().thumbRect.height,
                      objectFit: "fill",
                      pointerEvents: "none",
                    }}
                  />
                )}
              </If>
              <View
                testID="preview-minimap-viewport"
                accessible={false}
                style={{
                  position: "absolute",
                  left: g().viewportRect.x,
                  top: g().viewportRect.y,
                  width: g().viewportRect.width,
                  height: g().viewportRect.height,
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("primary"),
                  outlineWidth: 1,
                  outlineStyle: "solid",
                  outlineColor: token("primary"),
                  pointerEvents: "none",
                }}
              >
                <View
                  accessible={false}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    right: 0,
                    bottom: 0,
                    backgroundColor: token("primary"),
                    opacity: 0.14,
                    pointerEvents: "none",
                  }}
                />
              </View>
              <View
                testID="preview-minimap-zoom"
                accessible={false}
                style={{
                  position: "absolute",
                  right: 2,
                  bottom: 2,
                  paddingHorizontal: 4,
                  borderRadius: 2,
                  backgroundColor: token("popover"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("border"),
                  pointerEvents: "none",
                }}
              >
                <Text
                  style={{
                    fontSize: TEXT.caption,
                    color: token("foreground"),
                    fontVariant: ["tabular-nums"],
                  }}
                >
                  {String(props.zoomPct()) + "%"}
                </Text>
              </View>
            </View>
          </View>
        );
      }}
    </If>
  );
}

/** 左上角个人新种 / 保护等级 / 生涯首见轻量 HUD（常态无数据时隐藏，pointerEvents="none"）。 */
function SpeciesHighlightHud(props: {
  highlight: () => PreviewSpeciesHighlight | null;
  belowModePill: () => boolean;
  lightsOut: () => string;
}) {
  const protColor = (level: string | null) => {
    const k = (level ?? "").toLowerCase();
    if (k === "class2") return token("pitta-warning");
    if (k === "sanyou") return token("chart-3");
    return token("pitta-danger");
  };
  const opacity = () => (props.lightsOut() === "blackout" ? 0 : props.lightsOut() === "dim" ? 0.2 : 1);

  return (
    <If when={props.highlight() != null && (props.highlight()!.isLifer || props.highlight()!.protectionLabel != null)}>
      {() => {
        const hl = () => props.highlight()!;
        return (
          <View
            testID="preview-species-highlight-hud"
            accessible={false}
            style={{
              position: "absolute",
              top: props.belowModePill() ? 44 : 10,
              left: 10,
              flexDirection: "row",
              alignItems: "center",
              gap: 6,
              paddingHorizontal: 8,
              paddingVertical: 4,
              borderRadius: RADIUS.inner,
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              backgroundColor: token("popover"),
              opacity: opacity(),
              pointerEvents: "none",
            }}
          >
            <If when={hl().isLifer}>
              {() => (
                <View
                  testID="preview-highlight-lifer"
                  accessible={false}
                  style={{
                    position: "relative",
                    flexDirection: "row",
                    alignItems: "center",
                    gap: 4,
                    paddingHorizontal: 6,
                    paddingVertical: 1,
                    borderRadius: 3,
                    borderWidth: HAIRLINE,
                    borderStyle: "solid",
                    borderColor: token("pitta-warning"),
                    overflow: "hidden",
                    pointerEvents: "none",
                  }}
                >
                  <View
                    accessible={false}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      right: 0,
                      bottom: 0,
                      backgroundColor: token("pitta-warning"),
                      opacity: 0.16,
                      pointerEvents: "none",
                    }}
                  />
                  <Icon name="sparkles" size={11} color={token("pitta-warning")} />
                  <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: token("pitta-warning") }}>
                    {"个人新种"}
                  </Text>
                </View>
              )}
            </If>
            <If when={hl().protectionLabel != null}>
              {() => {
                const col = () => protColor(hl().protectionLevel);
                return (
                  <View
                    testID="preview-highlight-protection"
                    accessible={false}
                    style={{
                      position: "relative",
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 4,
                      paddingHorizontal: 6,
                      paddingVertical: 1,
                      borderRadius: 3,
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: col(),
                      overflow: "hidden",
                      pointerEvents: "none",
                    }}
                  >
                    <View
                      accessible={false}
                      style={{
                        position: "absolute",
                        top: 0,
                        left: 0,
                        right: 0,
                        bottom: 0,
                        backgroundColor: col(),
                        opacity: 0.16,
                        pointerEvents: "none",
                      }}
                    />
                    <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: col() }}>
                      {hl().protectionLabel ?? ""}
                    </Text>
                  </View>
                );
              }}
            </If>
            <If when={hl().firstSeen != null}>
              {() => (
                <Text
                  testID="preview-highlight-first-seen"
                  style={{
                    fontSize: TEXT.caption,
                    color: token("muted-foreground"),
                    fontVariant: ["tabular-nums"],
                  }}
                >
                  {"首见 " + (hl().firstSeen ?? "")}
                </Text>
              )}
            </If>
          </View>
        );
      }}
    </If>
  );
}

/** 对比模式当前激活侧（左图=参考，右图=候选）。 */
export type CompareSide = "left" | "right";

/** 对比模式左右配对。 */
export type ComparePair = {
  left: PreviewItem | null;
  right: PreviewItem | null;
};

const COMPARE_VIDEO_EXTS = new Set(["mp4", "mov", "mkv", "avi", "m4v", "webm", "mts"]);
const COMPARE_AUDIO_EXTS = new Set(["wav", "mp3", "flac", "aac", "ogg", "m4a", "opus", "wma"]);

function isCompareImageRow(row: Record<string, unknown>, path: string): boolean {
  if (row.isVideo === true) return false;
  const mk = typeof row.mediaKind === "string" ? row.mediaKind.toLowerCase() : "";
  if (mk === "video" || mk === "audio") return false;
  const target = typeof row.name === "string" && row.name.length > 0 ? row.name : path;
  const dot = target.lastIndexOf(".");
  if (dot >= 0 && dot < target.length - 1) {
    const ext = target.slice(dot + 1).toLowerCase();
    if (COMPARE_VIDEO_EXTS.has(ext) || COMPARE_AUDIO_EXTS.has(ext)) return false;
  }
  return true;
}

const COMPARE_WINDOW_SIZE = 200;

function parseCompareItemsPage(raw: unknown): PreviewItem[] {
  if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
    return [];
  }
  const page = raw as ItemsPage;
  const rawItems = Array.isArray(page.items) ? page.items : [];
  const list: PreviewItem[] = [];
  for (const row of rawItems) {
    if (row == null || typeof row.index !== "number") continue;
    if (typeof row.path !== "string" || row.path.length === 0) continue;
    const rec = row as unknown as Record<string, unknown>;
    if (!isCompareImageRow(rec, row.path)) continue;
    list.push({
      index: row.index,
      name: typeof row.name === "string" ? row.name : undefined,
      path: row.path,
      width: positiveDim(row.width),
      height: positiveDim(row.height),
      flag: typeof rec.flag === "string" && rec.flag.length > 0 ? rec.flag : null,
      exifTelemetry: cleanOptionalText(rec.exifTelemetry),
    });
  }
  return list;
}

/**
 * 读取以当前锚点图（或首个选中索引）为中心的对比候选滑动窗口（取代固定 items(0, 200) 硬截断）：
 * 大目录（>200 张）下围绕 centerIndex 取窗；若当前页按 display_order 排序使 centerIndex 不在估算偏移页内，
 * 自动回退分块扫描定位该图所在窗口，确保第 1500+ 张进入对比也能精确配对相邻图并前后连续步进。
 */
export function readVisibleCompareItems(
  total: number,
  centerIndex?: number | null,
  fetchPage: (offset: number, limit: number) => unknown = (offset, limit) => StateApi.items(offset, limit),
): PreviewItem[] {
  if (total <= 0) return [];
  const limit = Math.min(Math.max(total, 2), COMPARE_WINDOW_SIZE);
  try {
    const startOffset =
      centerIndex != null && centerIndex >= 0 && total > COMPARE_WINDOW_SIZE
        ? Math.max(0, Math.min(total - COMPARE_WINDOW_SIZE, Math.floor(centerIndex) - Math.floor(COMPARE_WINDOW_SIZE / 2)))
        : 0;
    const firstTry = parseCompareItemsPage(fetchPage(startOffset, limit));
    if (
      centerIndex == null ||
      centerIndex < 0 ||
      total <= COMPARE_WINDOW_SIZE ||
      firstTry.some((it) => it.index === centerIndex)
    ) {
      return firstTry;
    }
    // 非默认排序下 display_order 偏移与原始 index 不同：分页定位包含 centerIndex 的真实视觉窗口。
    for (let offset = 0; offset < total; offset += COMPARE_WINDOW_SIZE) {
      if (offset === startOffset) continue;
      const chunk = parseCompareItemsPage(fetchPage(offset, Math.min(COMPARE_WINDOW_SIZE, total - offset)));
      if (chunk.some((it) => it.index === centerIndex)) {
        return chunk;
      }
    }
    return firstTry;
  } catch {
    return [];
  }
}

/** 从 StateApi.selectionInfo() 读取全部选中索引（兼容旧桥缺失 selectedIndices 字段）。 */
function readSelectedIndices(): number[] {
  try {
    const api = StateApi as unknown as { selectionInfo?: () => unknown };
    if (typeof api.selectionInfo !== "function") return [];
    const raw = api.selectionInfo();
    if (raw == null || typeof raw !== "object" || typeof (raw as { then?: unknown }).then === "function") {
      return [];
    }
    const indices = (raw as { selectedIndices?: unknown }).selectedIndices;
    if (!Array.isArray(indices)) return [];
    const out: number[] = [];
    for (const v of indices) {
      if (typeof v === "number" && Number.isFinite(v) && v >= 0) {
        const idx = Math.floor(v);
        if (!out.includes(idx)) out.push(idx);
      }
    }
    return out;
  } catch {
    return [];
  }
}

/** 计算进入对比模式时的初始左右图：多选 >= 2 张时直取前两张，单选时配对可见列表下一张。 */
export function resolveInitialComparePair(
  list: readonly PreviewItem[],
  selectedIndices: readonly number[],
  primary: PreviewItem | null,
): ComparePair {
  if (list.length < 2) {
    return { left: primary ?? list[0] ?? null, right: null };
  }
  const byIndex = new Map<number, PreviewItem>();
  for (const item of list) byIndex.set(item.index, item);
  if (primary != null && !byIndex.has(primary.index)) {
    byIndex.set(primary.index, primary);
  }
  const picked: PreviewItem[] = [];
  for (const idx of selectedIndices) {
    const hit = byIndex.get(idx);
    if (hit != null && !picked.some((p) => p.index === hit.index)) {
      picked.push(hit);
      if (picked.length === 2) break;
    }
  }
  if (picked.length === 2) {
    return { left: picked[0], right: picked[1] };
  }
  const left = primary != null ? (byIndex.get(primary.index) ?? primary) : list[0];
  const pos = list.findIndex((item) => item.index === left.index);
  const right =
    pos >= 0
      ? list[(pos + 1) % list.length]
      : (list.find((item) => item.index !== left.index) ?? null);
  return { left, right: right != null && right.index !== left.index ? right : null };
}

/** 对比模式下点击胶片条选图：将选中图放入当前激活侧；若点到另一侧当前图则自动互换左右。 */
export function applyComparePick(
  pair: ComparePair,
  activeSide: CompareSide,
  picked: PreviewItem,
): ComparePair {
  if (activeSide === "right") {
    if (pair.left != null && pair.left.index === picked.index) {
      return pair.right != null ? { left: pair.right, right: pair.left } : { left: pair.left, right: picked };
    }
    return { left: pair.left, right: picked };
  }
  if (pair.right != null && pair.right.index === picked.index) {
    return pair.left != null ? { left: pair.right, right: pair.left } : { left: picked, right: pair.right };
  }
  return { left: picked, right: pair.right };
}

/** 锁定左图参考，按步进方向切换右图候选（自动跳过左图当前索引）。 */
export function stepCompareCandidate(
  list: readonly PreviewItem[],
  left: PreviewItem | null,
  right: PreviewItem | null,
  delta: -1 | 1,
): PreviewItem | null {
  if (list.length < 2) return right;
  const startPos = right != null ? list.findIndex((it) => it.index === right.index) : -1;
  let pos = startPos >= 0 ? startPos : 0;
  for (let step = 0; step < list.length; step += 1) {
    pos = (pos + delta + list.length) % list.length;
    const cand = list[pos];
    if (left == null || cand.index !== left.index) {
      return cand;
    }
  }
  return right;
}

/** 互换对比模式左右两图。 */
export function swapComparePair(pair: ComparePair): ComparePair {
  return { left: pair.right, right: pair.left };
}

function previewItemFromFilmstrip(item: FilmstripItem): PreviewItem {
  return {
    index: item.index,
    name: item.name,
    path: item.path,
    width: positiveDim(item.width),
    height: positiveDim(item.height),
  };
}

/** 仅在预览/幻灯片视图激活时挂载的主体：切回图库后完整卸载 PreviewViewport 与总线监听。 */
function PreviewViewActive(_props: { snapshot: Snapshot }) {
  let alive = true;
  let photoToken = 1;
  let lastViewportSyncAt = 0;
  let viewportSyncTimer: ReturnType<typeof setTimeout> | null = null;
  let lastSentZoom = previewView.zoom();
  let lastSentPan: Point = { ...previewView.pan() };

  const initialSnap = readBusSnapshot() ?? readMergedSnapshot();
  const initialPhoto = readCurrentPhoto(initialSnap);
  let lastActivePath = photoSrc(initialPhoto);
  const photo = signal<PreviewItem | null>(initialPhoto, { equals: samePreviewItem });
  const thumbBackdrop = computed<string | null>(() => {
    const cur = photo();
    if (cur == null) return null;
    try {
      const api = StateApi as unknown as { thumbnailPath?: (i: number) => unknown };
      if (typeof api.thumbnailPath === "function") {
        const p = api.thumbnailPath(cur.index);
        if (typeof p === "string" && p.length > 0) return p;
      }
    } catch {
      // 忽略缩略图回落读取异常
    }
    return null;
  });
  const initialComparePair: ComparePair =
    initialSnap.compareMode === true
      ? resolveInitialComparePair(
          readVisibleCompareItems(initialSnap.items ?? 0, initialPhoto?.index ?? null),
          readSelectedIndices(),
          initialPhoto,
        )
      : { left: null, right: null };
  const compareLeft = signal<PreviewItem | null>(initialComparePair.left, { equals: samePreviewItem });
  const compareRight = signal<PreviewItem | null>(initialComparePair.right, { equals: samePreviewItem });
  const compareActiveSide = signal<CompareSide>("right");
  const latestTotalItems = signal<number>(initialSnap.items ?? 0);
  const cropState = signal<CropShellState>(cropStateFromSnapshot(initialSnap));
  const adjustState = signal<{ adjust: PreviewAdjustParams; crop: PreviewCropParams }>(readInitialAdjustSync(), {
    equals: (a, b) => sameAdjustParams(a.adjust, b.adjust) && sameCropParams(a.crop, b.crop),
  });
  const showBbox = signal<boolean>(initialSnap.showBbox === true);
  const showFocus = signal<boolean>(initialSnap.showFocus === true);
  const showClipping = signal<boolean>(initialSnap.showClipping === true);
  const focusPeaking = signal<FocusPeakingState>(initialSnap.focusPeaking ?? { ...DEFAULT_FOCUS_PEAKING }, {
    equals: sameFocusPeaking,
  });
  const regionSelectMode = signal<boolean>(initialSnap.regionSelectMode === true);
  const regionRecognizing = signal<boolean>(initialSnap.regionRecognizing === true);
  const selectedSubjectIndex = signal<number | null>(initialSnap.selectedSubjectIndex ?? null);
  const pluginPreviewOverlays = signal<PluginPreviewOverlayItem[]>(initialSnap.pluginPreviewOverlays ?? [], {
    equals: samePluginOverlays,
  });
  const overlayBusy = signal<boolean>(
    initialSnap.contextMenu?.open === true || initialSnap.activeDialog != null,
  );
  const regionDragStart = signal<Point | null>(null);
  const regionBbox = signal<NormBBox | null>(null);
  const shiftHeld = signal<boolean>(false);
  const shadowBoost = signal<boolean>(initialSnap.shadowBoost === true);
  const hasDenoisedPreview = signal<boolean>(initialSnap.hasDenoisedPreview === true);
  const denoiseBusTick = signal<number>(0);
  let clearedDenoiseAtRevision: number | null = null;
  const compareMode = signal<boolean>(initialSnap.compareMode === true);
  const beforeAfter = signal<boolean>(false);
  const holdingOriginal = signal<boolean>(false);
  const compareAdjustTick = signal<number>(0);
  const leftCompareAdjust = signal<{ adjust: PreviewAdjustParams; crop: PreviewCropParams }>(
    initialComparePair.left != null
      ? readItemAdjustSync(initialComparePair.left.index)
      : { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } },
    { equals: (a, b) => sameAdjustParams(a.adjust, b.adjust) && sameCropParams(a.crop, b.crop) },
  );
  const rightCompareAdjust = signal<{ adjust: PreviewAdjustParams; crop: PreviewCropParams }>(
    initialComparePair.right != null
      ? readItemAdjustSync(initialComparePair.right.index)
      : { adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } },
    { equals: (a, b) => sameAdjustParams(a.adjust, b.adjust) && sameCropParams(a.crop, b.crop) },
  );
  const viewingBackground = signal<string>(initialSnap.settings?.viewingBackground ?? "follow_theme");
  const lightsOut = signal<string>(initialSnap.lightsOut ?? "off");
  let pendingRegionRecognize = false;
  let lastRegionDragPos: Point | null = null;
  let suppressViewportPointer = false;
  let suppressNextViewportClick = false;

  // 初始化时对齐宿主 previewZoom/previewPan（放入微任务执行，严禁在组件体或 effect 内同步写模块级信号）。
  const initialHostView = readHostPreviewView();
  let previewMounted = true;
  cleanup(() => {
    previewMounted = false;
  });
  if (initialHostView != null) {
    lastSentZoom = initialHostView.zoom;
    lastSentPan = { ...initialHostView.pan };
    queueMicrotask(() => {
      if (!previewMounted) return;
      previewView.syncFromHost(initialHostView.zoom, initialHostView.pan);
    });
  }

  const sendPreviewViewToHost = (force = false) => {
    if (viewportSyncTimer != null) {
      clearTimeout(viewportSyncTimer);
      viewportSyncTimer = null;
    }
    const z = previewView.zoom();
    const p = previewView.pan();
    if (Math.abs(z - lastSentZoom) < 1e-4 && Math.abs(p.x - lastSentPan.x) < 0.25 && Math.abs(p.y - lastSentPan.y) < 0.25) {
      return;
    }
    const now = Date.now();
    if (!force && now - lastViewportSyncAt < HOST_SYNC_THROTTLE_MS) {
      viewportSyncTimer = setTimeout(() => sendPreviewViewToHost(true), HOST_SYNC_THROTTLE_MS - (now - lastViewportSyncAt));
      return;
    }
    lastViewportSyncAt = now;
    lastSentZoom = z;
    lastSentPan = { x: p.x, y: p.y };
    dispatchPreviewCommand({ kind: "SetPreviewView", zoom: z, pan: [p.x, p.y] });
  };

  const loadAdjustForToken = (tokenId: number) => {
    readAdjustFromBridge((nextAdj) => {
      if (!alive || tokenId !== photoToken) return;
      adjustState.set(nextAdj);
    });
  };

  // 处理测试 stub 返回 Promise 的首次 adjust 读取，避免在 effect 内同步写信号。
  queueMicrotask(() => {
    if (!alive) return;
    loadAdjustForToken(photoToken);
  });

  effect(() => {
    const stop = subscribeStateBus(
      (ev, next) => {
        if (!alive) return;
        const photoRelevant =
          !Array.isArray(ev.domains) ||
          ev.domains.some((d) => d === "selection" || d === "preview" || d === "library" || d === "pipeline");
        let pathSwitched = false;
        if (photoRelevant) {
          const nextPhoto = readCurrentPhoto(next);
          const nextPath = photoSrc(nextPhoto);
          if (nextPath !== lastActivePath) {
            lastActivePath = nextPath;
            pathSwitched = true;
            photoToken += 1;
            // 切图立即清空旧图调色/原图对比态/手动框选并递增 viewport key，杜绝残影与旧框闪现。
            adjustState.set({ adjust: { ...DEFAULT_PREVIEW_ADJUST }, crop: { ...DEFAULT_PREVIEW_CROP } });
            beforeAfter.set(false);
            holdingOriginal.set(false);
            globalBeforeAfter.set(false);
            regionDragStart.set(null);
            lastRegionDragPos = null;
            regionBbox.set(null);
            pendingRegionRecognize = false;
            clearedDenoiseAtRevision = null;
            photo.set(nextPhoto);
          } else if (!samePreviewItem(photo(), nextPhoto)) {
            photo.set(nextPhoto);
          }
        }
        const adjustRelevant =
          pathSwitched ||
          !Array.isArray(ev.domains) ||
          ev.domains.some((d) => d === "selection" || d === "preview");
        if (adjustRelevant) {
          loadAdjustForToken(photoToken);
          compareAdjustTick.set(compareAdjustTick() + 1);
        }
        // 从宿主反向同步 zoom/pan（如快捷键 +/-/0 或 CenterSubject），避免回环覆盖本地拖拽。
        if (!Array.isArray(ev.domains) || ev.domains.includes("preview") || ev.domains.includes("view")) {
          const hostView = readHostPreviewView();
          if (hostView != null) {
            const changedFromLastSent =
              Math.abs(hostView.zoom - lastSentZoom) > 1e-3 ||
              Math.abs(hostView.pan.x - lastSentPan.x) > 0.5 ||
              Math.abs(hostView.pan.y - lastSentPan.y) > 0.5;
            if (changedFromLastSent) {
              lastSentZoom = hostView.zoom;
              lastSentPan = { ...hostView.pan };
              previewView.syncFromHost(hostView.zoom, hostView.pan);
            }
          }
        }
        const nextCrop = cropStateFromSnapshot(next);
        if (nextCrop.key !== cropState().key) {
          cropState.set(nextCrop);
          if (nextCrop.active) {
            regionDragStart.set(null);
            lastRegionDragPos = null;
            regionBbox.set(null);
          }
        }
        const nextShowBbox = next.showBbox === true;
        if (nextShowBbox !== showBbox()) {
          showBbox.set(nextShowBbox);
        }
        const nextShowFocus = next.showFocus === true;
        if (nextShowFocus !== showFocus()) {
          showFocus.set(nextShowFocus);
        }
        const nextShowClipping = next.showClipping === true;
        if (nextShowClipping !== showClipping()) {
          showClipping.set(nextShowClipping);
        }
        const nextFocusPeaking = next.focusPeaking ?? DEFAULT_FOCUS_PEAKING;
        if (!sameFocusPeaking(nextFocusPeaking, focusPeaking())) {
          focusPeaking.set(nextFocusPeaking);
        }
        const prevRegionSelect = regionSelectMode();
        const nextRegionSelect = next.regionSelectMode === true;
        if (nextRegionSelect !== prevRegionSelect) {
          regionSelectMode.set(nextRegionSelect);
        }
        const prevRegionRecog = regionRecognizing();
        const nextRegionRecog = next.regionRecognizing === true;
        if (nextRegionRecog !== prevRegionRecog) {
          regionRecognizing.set(nextRegionRecog);
        }
        if (
          shouldClearRegionOnShellTransition(
            { regionRecognizing: prevRegionRecog, regionSelectMode: prevRegionSelect },
            { regionRecognizing: nextRegionRecog, regionSelectMode: nextRegionSelect },
          )
        ) {
          pendingRegionRecognize = false;
          regionDragStart.set(null);
          lastRegionDragPos = null;
          regionBbox.set(null);
        }
        const nextSelectedSubject = next.selectedSubjectIndex ?? null;
        if (nextSelectedSubject !== selectedSubjectIndex()) {
          selectedSubjectIndex.set(nextSelectedSubject);
        }
        const nextPluginOverlays = next.pluginPreviewOverlays ?? [];
        if (!samePluginOverlays(nextPluginOverlays, pluginPreviewOverlays())) {
          pluginPreviewOverlays.set(nextPluginOverlays);
        }
        const nextOverlayBusy = next.contextMenu?.open === true || next.activeDialog != null;
        if (nextOverlayBusy !== overlayBusy()) {
          overlayBusy.set(nextOverlayBusy);
        }
        const nextShadowBoost = next.shadowBoost === true;
        if (nextShadowBoost !== shadowBoost()) {
          shadowBoost.set(nextShadowBoost);
        }
        if (clearedDenoiseAtRevision != null && (!next.hasDenoisedPreview || next.revision > clearedDenoiseAtRevision)) {
          clearedDenoiseAtRevision = null;
        }
        const nextHasDenoised = next.hasDenoisedPreview === true && clearedDenoiseAtRevision == null;
        const prevHasDenoised = hasDenoisedPreview();
        if (nextHasDenoised !== prevHasDenoised) {
          hasDenoisedPreview.set(nextHasDenoised);
          denoiseBusTick.set(denoiseBusTick() + 1);
        } else if (nextHasDenoised && (!Array.isArray(ev.domains) || ev.domains.includes("preview"))) {
          denoiseBusTick.set(denoiseBusTick() + 1);
        }
        const nextCompare = next.compareMode === true;
        const compareChanged = nextCompare !== compareMode();
        if (next.items !== latestTotalItems()) {
          latestTotalItems.set(next.items);
        }
        if (compareChanged) {
          compareMode.set(nextCompare);
          if (nextCompare) {
            regionDragStart.set(null);
            lastRegionDragPos = null;
            regionBbox.set(null);
            const pair = resolveInitialComparePair(
              readVisibleCompareItems(next.items ?? 0, photo()?.index ?? null),
              readSelectedIndices(),
              photo(),
            );
            compareLeft.set(pair.left);
            compareRight.set(pair.right);
            compareActiveSide.set("right");
          } else {
            compareLeft.set(null);
            compareRight.set(null);
          }
        } else if (nextCompare && (compareLeft() == null || compareRight() == null) && photoRelevant) {
          const pair = resolveInitialComparePair(
            readVisibleCompareItems(next.items ?? 0, photo()?.index ?? null),
            readSelectedIndices(),
            photo(),
          );
          if (compareLeft() == null && pair.left != null) compareLeft.set(pair.left);
          if (compareRight() == null && pair.right != null) compareRight.set(pair.right);
        }
        const nextBg = next.settings?.viewingBackground ?? "follow_theme";
        if (nextBg !== viewingBackground()) {
          viewingBackground.set(nextBg);
        }
        const nextLightsOut = next.lightsOut ?? "off";
        if (nextLightsOut !== lightsOut()) {
          lightsOut.set(nextLightsOut);
        }
      },
      { domains: ["selection", "preview", "library", "pipeline", "view", "config", "plugins"] },
    );
    return stop ?? undefined;
  });

  // 稳定派生信号：无关快照变更（tasks/thumbCount/纯维度异步回填）不会触发 PreviewViewport 重传 src/state。
  const src = computed(() => photoSrc(photo()));
  const activeIndex = computed<number | null>(() => {
    const cur = photo();
    return cur != null ? cur.index : null;
  });
  const hasPhoto = computed(() => src().length > 0);
  const cropMode = computed(() => cropState().active);
  const cropDraft = computed(() => cropState().draft);
  const effectiveCompareLeft = computed<PreviewItem | null>(() => compareLeft() ?? photo());
  const effectiveCompareRight = computed<PreviewItem | null>(() => compareRight());
  const leftCompareSrc = computed(() => photoSrc(effectiveCompareLeft()));
  const rightCompareSrc = computed(() => photoSrc(effectiveCompareRight()));
  const isComparing = computed(() => compareMode() && !cropMode() && leftCompareSrc().length > 0 && rightCompareSrc().length > 0);
  const compareInsufficient = computed(() => compareMode() && !cropMode() && (leftCompareSrc().length === 0 || rightCompareSrc().length === 0));
  const isMediaItem = computed(() => {
    const k = photo()?.mediaKind;
    return k === "video" || k === "audio";
  });
  const showMediaStage = computed(() => hasPhoto() && isMediaItem() && !cropMode() && !isComparing() && !compareInsufficient());
  const effectiveBeforeAfter = computed(() => beforeAfter() || holdingOriginal() || globalBeforeAfter());
  const subjects = computed<PreviewSubjectBox[]>(() => photo()?.subjects ?? []);
  const taxonBbox = computed<NormBBox | null>(() => photo()?.taxonBbox ?? null);
  const recognitionStatus = computed<string | null>(() => photo()?.recognitionStatus ?? null);
  const focusPoint = computed<PreviewFocusPoint | null>(() => photo()?.focusPoint ?? null);
  const speciesHighlight = computed<PreviewSpeciesHighlight | null>(() => photo()?.speciesHighlight ?? null);
  const stackInfo = computed<PreviewStackInfo | null>(() => photo()?.stackInfo ?? null);
  const hudPluginActions = computed<RegisteredAction[]>(() => resolvePreviewHudPluginActions(hasPhoto()));
  const activeCrop = computed<PreviewCropParams | null>(() => {
    if (effectiveBeforeAfter() || cropMode()) return null;
    const c = adjustState().crop;
    return isIdentityCrop(c) ? null : c;
  });
  const shouldShowBbox = computed(
    () => showBbox() && !cropMode() && !isComparing() && !showMediaStage() && (subjects().length > 0 || taxonBbox() != null),
  );
  const shouldShowPluginOverlay = computed(
    () => showBbox() && !cropMode() && !isComparing() && !showMediaStage() && pluginPreviewOverlays().length > 0,
  );
  const shouldShowRegionOverlay = computed(() => !cropMode() && !isComparing() && !showMediaStage() && regionBbox() != null);
  const shouldShowFocus = computed(
    () => showFocus() && !cropMode() && !isComparing() && !showMediaStage() && focusPoint() != null,
  );
  const regionPillKind = computed<"none" | "dragging" | "recognizing" | "has_box" | "mode" | "shift">(() => {
    if (cropMode() || isComparing() || showMediaStage()) return "none";
    if (regionDragStart() != null) return "dragging";
    if (regionRecognizing()) return "recognizing";
    if (regionBbox() != null) return "has_box";
    if (regionSelectMode()) return "mode";
    if (shiftHeld()) return "shift";
    return "none";
  });
  const hasTopLeftPill = computed(() => regionPillKind() !== "none" || effectiveBeforeAfter());
  const previewName = computed(() => {
    const cur = photo();
    return cur != null && typeof cur.name === "string" && cur.name.length > 0 ? cur.name : "预览";
  });
  const leftCompareName = computed(() => {
    const cur = effectiveCompareLeft();
    return cur != null && typeof cur.name === "string" && cur.name.length > 0 ? cur.name : "参考";
  });
  const rightCompareName = computed(() => {
    const cur = effectiveCompareRight();
    return cur != null && typeof cur.name === "string" && cur.name.length > 0 ? cur.name : "候选";
  });
  const natural = computed<Size>(
    () => {
      const cur = photo();
      return {
        width: cur?.width != null && cur.width > 0 ? cur.width : 0,
        height: cur?.height != null && cur.height > 0 ? cur.height : 0,
      };
    },
    { equals: (a, b) => a.width === b.width && a.height === b.height },
  );
  const effectiveNatural = computed<Size>(
    () => {
      const n = natural();
      const c = activeCrop();
      if (c != null && n.width > 0 && n.height > 0) {
        return cropOutputDimensions(c, n.width, n.height);
      }
      return n;
    },
    { equals: (a, b) => a.width === b.width && a.height === b.height },
  );
  const leftCompareNatural = computed<Size>(
    () => {
      const cur = effectiveCompareLeft();
      return {
        width: cur?.width != null && cur.width > 0 ? cur.width : 0,
        height: cur?.height != null && cur.height > 0 ? cur.height : 0,
      };
    },
    { equals: (a, b) => a.width === b.width && a.height === b.height },
  );
  const rightCompareNatural = computed<Size>(
    () => {
      const cur = effectiveCompareRight();
      return {
        width: cur?.width != null && cur.width > 0 ? cur.width : 0,
        height: cur?.height != null && cur.height > 0 ? cur.height : 0,
      };
    },
    { equals: (a, b) => a.width === b.width && a.height === b.height },
  );
  const canvas = computed(() => viewingCanvasTokens(viewingBackground(), lightsOut()));
  const leftCompareExif = computed(() => effectiveCompareLeft()?.exifTelemetry ?? null);
  const rightCompareExif = computed(() => effectiveCompareRight()?.exifTelemetry ?? null);

  // 对比模式激活时异步读取左右两图各自的独立调色与裁切参数。
  let compareAdjustGen = 0;
  effect(() => {
    const active = isComparing();
    const leftIdx = effectiveCompareLeft()?.index ?? null;
    const rightIdx = effectiveCompareRight()?.index ?? null;
    void compareAdjustTick();
    if (!active) return;
    const gen = ++compareAdjustGen;
    queueMicrotask(() => {
      if (!alive || gen !== compareAdjustGen) return;
      if (leftIdx != null) {
        readItemAdjustFromBridge(leftIdx, (adj) => {
          if (!alive || gen !== compareAdjustGen) return;
          leftCompareAdjust.set(adj);
        });
      }
      if (rightIdx != null) {
        readItemAdjustFromBridge(rightIdx, (adj) => {
          if (!alive || gen !== compareAdjustGen) return;
          rightCompareAdjust.set(adj);
        });
      }
    });
  });

  // 与原生 DenoiseStudioApi 同步当前照片的活动降噪预览态、分屏模式与比例（微任务执行，零 effect 内同步信号写入）。
  let denoiseSyncGen = 0;
  let denoiseSplitDragging = false;
  let pendingSplitRatio: number | null = null;
  let lastSplitSyncAt = 0;
  let splitSyncTimer: ReturnType<typeof setTimeout> | null = null;

  const flushDenoiseSplitSync = (force = false) => {
    if (splitSyncTimer != null) {
      clearTimeout(splitSyncTimer);
      splitSyncTimer = null;
    }
    const nextRatio = pendingSplitRatio;
    if (nextRatio == null) return;
    if (!force) {
      const now = Date.now();
      const wait = DENOISE_SPLIT_THROTTLE_MS - (now - lastSplitSyncAt);
      if (wait > 0) {
        splitSyncTimer = setTimeout(() => flushDenoiseSplitSync(true), wait);
        return;
      }
    }
    pendingSplitRatio = null;
    lastSplitSyncAt = Date.now();
    const bump = () => {
      bumpDenoisePreviewRevision();
    };
    try {
      const bridge = getDenoiseStudioBridge();
      if (bridge && typeof bridge.setCompare === "function") {
        const res = bridge.setCompare({
          compareMode: "split",
          splitRatio: nextRatio,
        });
        if (res != null && typeof (res as { then?: unknown }).then === "function") {
          void (res as PromiseLike<unknown>).then(bump, bump);
          return;
        }
      }
    } catch {
      // 忽略桥异常
    }
    bump();
  };

  const handleDenoiseSplitDragRatio = (nextRatio: number, commitImmediate: boolean) => {
    const clamped = clampDenoiseSplitRatio(nextRatio);
    if (Math.abs(clamped - shellUi.denoiseSplitRatio()) > 1e-5) {
      shellUi.denoiseSplitRatio.set(clamped);
    }
    pendingSplitRatio = clamped;
    if (commitImmediate) {
      flushDenoiseSplitSync(true);
    } else {
      flushDenoiseSplitSync(false);
    }
  };

  const handleDenoiseSplitDragStateChange = (isDragging: boolean) => {
    denoiseSplitDragging = isDragging;
    if (isDragging) {
      markInteractivePressDown();
    } else {
      releaseInteractivePressGuard();
    }
  };

  cleanup(() => {
    if (splitSyncTimer != null) {
      clearTimeout(splitSyncTimer);
      splitSyncTimer = null;
    }
    pendingSplitRatio = null;
    denoiseSplitDragging = false;
  });

  effect(() => {
    void src();
    void shellUi.denoisePreviewRevision();
    void denoiseBusTick();
    const gen = ++denoiseSyncGen;
    queueMicrotask(() => {
      if (!alive || gen !== denoiseSyncGen) return;
      const bridge = getDenoiseStudioBridge();
      if (!bridge || typeof bridge.status !== "function") return;
      try {
        const applyStatus = (raw: unknown) => {
          if (!alive || gen !== denoiseSyncGen || raw == null || typeof raw !== "object") return;
          const st = raw as Record<string, unknown>;
          if (typeof st.hasActivePreview === "boolean") {
            if (st.hasActivePreview) clearedDenoiseAtRevision = null;
            if (st.hasActivePreview !== hasDenoisedPreview()) {
              hasDenoisedPreview.set(st.hasActivePreview);
            }
          }
          const cm = st.compareMode;
          if ((cm === "split" || cm === "after" || cm === "before") && cm !== shellUi.denoiseCompareMode()) {
            shellUi.denoiseCompareMode.set(cm);
          }
          if (
            !denoiseSplitDragging &&
            pendingSplitRatio == null &&
            typeof st.splitRatio === "number" &&
            Number.isFinite(st.splitRatio) &&
            Math.abs(st.splitRatio - shellUi.denoiseSplitRatio()) > 1e-4
          ) {
            shellUi.denoiseSplitRatio.set(Math.max(0.05, Math.min(0.95, st.splitRatio)));
          }
        };
        const res = bridge.status();
        if (res != null && typeof (res as { then?: unknown }).then === "function") {
          void (res as PromiseLike<unknown>).then(applyStatus, () => {});
        } else {
          applyStatus(res);
        }
      } catch {
        // 桥未就绪时忽略
      }
    });
  });

  const handleSelectDenoiseCompare = (mode: DenoiseCompareMode) => {
    shellUi.denoiseCompareMode.set(mode);
    const bump = () => {
      shellUi.denoisePreviewRevision.set(shellUi.denoisePreviewRevision() + 1);
      syncStateBusNow();
    };
    try {
      const bridge = getDenoiseStudioBridge();
      if (bridge && typeof bridge.setCompare === "function") {
        const res = bridge.setCompare({
          compareMode: mode,
          splitRatio: shellUi.denoiseSplitRatio(),
        });
        if (res != null && typeof (res as { then?: unknown }).then === "function") {
          void (res as PromiseLike<unknown>).then(bump, bump);
          return;
        }
      }
    } catch {
      // 忽略桥异常
    }
    bump();
  };

  const handleExitDenoisePreview = () => {
    clearedDenoiseAtRevision = readBusSnapshot()?.revision ?? initialSnap.revision;
    hasDenoisedPreview.set(false);
    shellUi.denoiseCompareMode.set("split");
    const bump = () => {
      shellUi.denoisePreviewRevision.set(shellUi.denoisePreviewRevision() + 1);
      syncStateBusNow();
    };
    try {
      const bridge = getDenoiseStudioBridge();
      if (bridge && typeof bridge.clearPreview === "function") {
        const res = bridge.clearPreview();
        if (res != null && typeof (res as { then?: unknown }).then === "function") {
          void (res as PromiseLike<unknown>).then(bump, bump);
          return;
        }
      } else {
        const taskApi = PittaNative.TaskApi as unknown as { clearDenoisedPreview?: () => unknown };
        if (typeof taskApi?.clearDenoisedPreview === "function") {
          const res = taskApi.clearDenoisedPreview();
          if (res != null && typeof (res as { then?: unknown }).then === "function") {
            void (res as PromiseLike<unknown>).then(bump, bump);
            return;
          }
        }
      }
    } catch {
      // 忽略桥异常
    }
    bump();
  };

  const buildCompareStateJson = (
    n: Size,
    adj: { adjust: PreviewAdjustParams; crop: PreviewCropParams },
  ) =>
    buildPreviewViewportStateJson({
      zoom: previewView.zoom(),
      pan: previewView.pan(),
      oneToOne: previewView.oneToOne(),
      beforeAfter: effectiveBeforeAfter(),
      background: canvas().bg,
      natural: n.width > 0 && n.height > 0 ? n : null,
      adjust: adj.adjust,
      crop: adj.crop,
      shadowBoost: shadowBoost(),
      showClipping: false,
      focusPeaking: DEFAULT_FOCUS_PEAKING,
      denoiseRevision: shellUi.denoisePreviewRevision() + denoiseBusTick(),
      hasDenoisedPreview: hasDenoisedPreview(),
    });
  const leftCompareStateJson = computed(() => buildCompareStateJson(leftCompareNatural(), leftCompareAdjust()));
  const rightCompareStateJson = computed(() => buildCompareStateJson(rightCompareNatural(), rightCompareAdjust()));
  const stateJson = computed(() => {
    const adj = adjustState();
    // 裁切模式下 PreviewViewport 仅应用旋转/翻转，裁切框重置为恒等矩形，避免双重裁切。
    const cropForViewport: PreviewCropParams = cropMode()
      ? { ...adj.crop, x: 0, y: 0, w: 1, h: 1 }
      : adj.crop;
    return buildPreviewViewportStateJson({
      zoom: previewView.zoom(),
      pan: previewView.pan(),
      oneToOne: previewView.oneToOne(),
      beforeAfter: effectiveBeforeAfter(),
      background: canvas().bg,
      natural: natural(),
      adjust: adj.adjust,
      crop: cropForViewport,
      shadowBoost: shadowBoost(),
      showClipping: showClipping(),
      focusPeaking: focusPeaking(),
      denoiseRevision: shellUi.denoisePreviewRevision() + denoiseBusTick(),
      hasDenoisedPreview: hasDenoisedPreview(),
    });
  });

  // 窗口失焦、进入裁切或弹出浮层/菜单时自动复位按住反斜杠瞬时原图对比态。
  effect(() => {
    const blocked =
      lifecycle() !== "active" ||
      cropMode() ||
      overlayBusy() ||
      shellUi.commandPaletteOpen() ||
      shellUi.taskCenterOpen() ||
      shellUi.subjectReviewFocus();
    if (blocked && holdingOriginal()) {
      holdingOriginal.set(false);
    }
  });

  const handleCompareFilmstripPick = (item: FilmstripItem) => {
    const list = readVisibleCompareItems(latestTotalItems(), item.index);
    const fromList = list.find((it) => it.index === item.index);
    const picked = fromList ?? previewItemFromFilmstrip(item);
    const nextPair = applyComparePick(
      { left: effectiveCompareLeft(), right: effectiveCompareRight() },
      compareActiveSide(),
      picked,
    );
    compareLeft.set(nextPair.left);
    compareRight.set(nextPair.right);
  };

  const handleCompareStepRight = (delta: -1 | 1) => {
    const anchorIdx = effectiveCompareRight()?.index ?? effectiveCompareLeft()?.index ?? photo()?.index ?? null;
    const list = readVisibleCompareItems(latestTotalItems(), anchorIdx);
    const nextRight = stepCompareCandidate(list, effectiveCompareLeft(), effectiveCompareRight(), delta);
    if (nextRight != null) {
      compareRight.set(nextRight);
      compareActiveSide.set("right");
    }
  };

  const applyMarkToActiveCompareSide = (kind: "flag" | "rating", value: "pick" | "reject" | null | number) => {
    const target = compareActiveSide() === "left" ? effectiveCompareLeft() : effectiveCompareRight();
    const idx = target?.index;
    if (typeof idx !== "number") return;
    // 先锁定 compareLeft，避免 SelectSingle 更新 photo() 时改变未显式落槽的 effectiveCompareLeft。
    if (compareLeft() == null && effectiveCompareLeft() != null) {
      compareLeft.set(effectiveCompareLeft());
    }
    dispatchPreviewCommand({ kind: "SelectSingle", index: idx });
    if (kind === "flag") {
      const flag = value as "pick" | "reject" | null;
      dispatchPreviewCommand({ kind: "SetFlag", flag });
      if (compareLeft()?.index === idx) compareLeft.set({ ...compareLeft()!, flag });
      if (compareRight()?.index === idx) compareRight.set({ ...compareRight()!, flag });
    } else if (typeof value === "number") {
      dispatchPreviewCommand({ kind: "SetRating", rating: value });
    }
  };

  // 双图对比模式下将 P/X/U/0..5 与左右方向键精确路由至当前激活对比侧，防止误改非激活侧参考图。
  const isCompareKeyActive = () =>
    isComparing() &&
    !overlayBusy() &&
    !shellUi.commandPaletteOpen() &&
    !shellUi.taskCenterOpen() &&
    !shellUi.birdLookupOpen() &&
    !shellUi.subjectReviewFocus();

  const runCompareKey = (fn: () => void) => () => {
    if (!isCompareKeyActive()) return;
    suppressNextKeymapDispatchThisTurn();
    fn();
  };

  cleanup(
    keymap.bind(
      {
        p: runCompareKey(() => applyMarkToActiveCompareSide("flag", "pick")),
        x: runCompareKey(() => applyMarkToActiveCompareSide("flag", "reject")),
        u: runCompareKey(() => applyMarkToActiveCompareSide("flag", null)),
        "0": runCompareKey(() => applyMarkToActiveCompareSide("rating", 0)),
        "1": runCompareKey(() => applyMarkToActiveCompareSide("rating", 1)),
        "2": runCompareKey(() => applyMarkToActiveCompareSide("rating", 2)),
        "3": runCompareKey(() => applyMarkToActiveCompareSide("rating", 3)),
        "4": runCompareKey(() => applyMarkToActiveCompareSide("rating", 4)),
        "5": runCompareKey(() => applyMarkToActiveCompareSide("rating", 5)),
        left: runCompareKey(() => handleCompareStepRight(-1)),
        right: runCompareKey(() => handleCompareStepRight(1)),
      },
      { when: "notEditing", passThrough: true },
    ),
  );

  const handleCompareSwap = () => {
    const swapped = swapComparePair({ left: effectiveCompareLeft(), right: effectiveCompareRight() });
    compareLeft.set(swapped.left);
    compareRight.set(swapped.right);
  };

  const handleFilmstripSelect = (item: FilmstripItem) => {
    if (isComparing()) {
      handleCompareFilmstripPick(item);
      return;
    }
    dispatchPreviewCommand({ kind: "SelectSingle", index: item.index });
  };

  const viewport = signal<Size>({ width: 0, height: 0 });
  /** 对比模式下按单栏宽度计算平移与缩放边界（两侧各 padding 8 + 中间 gap 8）。 */
  const effectivePanViewport = computed<Size>(() => {
    const v = viewport();
    if (!isComparing()) return v;
    return {
      width: Math.max(1, (v.width - 24) / 2),
      height: Math.max(1, v.height - 16),
    };
  });
  const displayedImageRect = computed(() =>
    computeDisplayedImageRect(
      effectiveNatural(),
      viewport(),
      previewView.oneToOne() ? 0 : previewView.zoom(),
      previewView.pan(),
    ),
  );
  const minimapGeom = computed<MinimapGeometry | null>(() => {
    if (cropMode() || isComparing() || !hasPhoto()) return null;
    const v = viewport();
    const n = effectiveNatural();
    if (!(v.width > 0 && v.height > 0 && n.width > 0 && n.height > 0)) return null;
    const rect = displayedImageRect();
    const disp: Size = { width: rect.width, height: rect.height };
    const zoomSentinel = previewView.oneToOne() ? 0 : previewView.zoom();
    const fit = fitScale(n, v);
    if (!shouldShowMinimap(zoomSentinel, fit, disp, v)) return null;
    return minimapGeometry(disp, v, previewView.pan());
  });
  const minimapZoomPct = computed(() => {
    const rect = displayedImageRect();
    const zoomSentinel = previewView.oneToOne() ? 0 : previewView.zoom();
    return minimapZoomPercent(
      zoomSentinel,
      previewView.oneToOne(),
      { width: rect.width, height: rect.height },
      effectiveNatural(),
    );
  });
  const minimapThumbSrc = computed(() => thumbBackdrop() ?? src());
  const handleMinimapNavigate = (pos: Point, forceSync: boolean) => {
    const g = minimapGeom();
    if (g == null) return;
    const rect = displayedImageRect();
    const nextPan = minimapClickToPan(pos, g, { width: rect.width, height: rect.height }, viewport());
    previewView.pan.set(nextPan);
    sendPreviewViewToHost(forceSync);
  };
  const handleMinimapCommit = () => {
    sendPreviewViewToHost(true);
  };
  const drag = {
    active: false,
    last: { x: 0, y: 0 } as Point,
    pendingDx: 0,
    pendingDy: 0,
    lastFlushAt: 0,
    timer: null as ReturnType<typeof setTimeout> | null,
  };

  const flushPendingPan = () => {
    if (drag.timer != null) {
      clearTimeout(drag.timer);
      drag.timer = null;
    }
    const dx = drag.pendingDx;
    const dy = drag.pendingDy;
    drag.pendingDx = 0;
    drag.pendingDy = 0;
    if (dx === 0 && dy === 0) return;
    drag.lastFlushAt = Date.now();
    const n = effectiveNatural();
    const v = effectivePanViewport();
    if (n.width > 0 && n.height > 0 && v.width > 0 && v.height > 0) {
      previewView.panBy(dx, dy, n, v);
    } else {
      previewView.panBy(dx, dy);
    }
    sendPreviewViewToHost(false);
  };

  const wheelStepper = createWheelZoomStepper();
  let lastViewportPressAt = 0;

  const markInteractivePressDown = () => {
    suppressViewportPointer = true;
    suppressNextViewportClick = true;
    drag.active = false;
  };

  const releaseInteractivePressGuard = () => {
    queueMicrotask(() => {
      suppressViewportPointer = false;
    });
  };

  const clearRegionBox = () => {
    const shouldCancel = regionRecognizing() || pendingRegionRecognize;
    regionDragStart.set(null);
    lastRegionDragPos = null;
    regionBbox.set(null);
    pendingRegionRecognize = false;
    if (shouldCancel) {
      regionRecognizing.set(false);
      dispatchPreviewCommand({ kind: "CancelRegionRecognize" });
    }
    releaseInteractivePressGuard();
  };

  const exitRegionMode = () => {
    clearRegionBox();
    regionSelectMode.set(false);
    dispatchPreviewCommand({ kind: "ToggleRegionSelect", enabled: false });
    releaseInteractivePressGuard();
  };

  const handleRegionEscape = () => {
    const action = regionEscapeAction(
      regionDragStart() != null,
      regionBbox() != null || regionRecognizing() || pendingRegionRecognize,
      regionSelectMode(),
    );
    if (action === "cancel_drag") {
      regionDragStart.set(null);
      lastRegionDragPos = null;
      regionBbox.set(null);
    } else if (action === "clear_box") {
      clearRegionBox();
    } else if (action === "exit_mode") {
      regionSelectMode.set(false);
      dispatchPreviewCommand({ kind: "ToggleRegionSelect", enabled: false });
    }
  };

  // 按优先级拦截 Esc：取消拖拽 -> 清除框/取消识别 -> 退出框选模式；浮层或弹窗打开时不拦截让壳体接管。
  cleanup(
    keymap.bind(
      "escape",
      () => {
        const active =
          !cropMode() &&
          !isComparing() &&
          !overlayBusy() &&
          !shellUi.commandPaletteOpen() &&
          !shellUi.taskCenterOpen() &&
          !shellUi.subjectReviewFocus() &&
          (regionDragStart() != null ||
            regionBbox() != null ||
            regionRecognizing() ||
            regionSelectMode());
        if (!active) return;
        suppressNextKeymapDispatchThisTurn();
        handleRegionEscape();
      },
      { when: "notEditing", passThrough: true },
    ),
  );

  cleanup(() => {
    alive = false;
    holdingOriginal.set(false);
    globalBeforeAfter.set(false);
    wheelStepper.reset();
    drag.active = false;
    drag.pendingDx = 0;
    drag.pendingDy = 0;
    if (drag.timer != null) {
      clearTimeout(drag.timer);
      drag.timer = null;
    }
    if (viewportSyncTimer != null) {
      clearTimeout(viewportSyncTimer);
      viewportSyncTimer = null;
    }
  });

  const handleToggleOneToOne = () => {
    previewView.toggleOneToOne(effectiveNatural(), effectivePanViewport());
    sendPreviewViewToHost(true);
  };

  const handleZoomOut = () => {
    previewView.zoomBy(1 / ZOOM_STEP);
    sendPreviewViewToHost(true);
  };

  const handleZoomIn = () => {
    previewView.zoomBy(ZOOM_STEP);
    sendPreviewViewToHost(true);
  };

  const handleFit = () => {
    previewView.fit();
    sendPreviewViewToHost(true);
  };

  const handleCenterSubject = () => {
    const list = subjects();
    const selIdx = selectedSubjectIndex();
    const chosen = (selIdx != null ? list.find((s) => s.index === selIdx) : undefined) ?? list[0];
    const rawBox = chosen?.bbox ?? taxonBbox();
    if (rawBox != null) {
      const n = natural();
      const c = activeCrop();
      const box =
        c != null
          ? projectBboxOrigToCropped(rawBox, c, n.width > 0 ? n.width : 4000, n.height > 0 ? n.height : 3000) ?? rawBox
          : rawBox;
      previewView.centerSubject(box, effectiveNatural(), viewport());
      sendPreviewViewToHost(true);
    }
    dispatchPreviewCommand({ kind: "CenterSubject" });
  };

  const reviewActive = computed(
    () => shellUi.subjectReviewFocus() || shellUi.rightPanel() === "review",
  );
  const highlightedSubjectSet = computed<ReadonlySet<number> | null>(() => {
    if (!reviewActive()) return null;
    return resolveReviewHighlightedIndices(subjects(), {
      checkedIndices: shellUi.reviewCheckedIndices(),
      clusterSpecies: shellUi.reviewClusterSpecies(),
      needsReviewOnly: shellUi.reviewNeedsReviewOnly(),
    });
  });

  const handleSelectSubject = (index: number) => {
    shellUi.reviewGroupFocusMode.set(false);
    const list = subjects();
    const hit = list.find((s) => s.index === index);
    if (hit != null && reviewActive()) {
      const cluster = shellUi.reviewClusterSpecies();
      if (cluster != null && cluster !== "" && reviewSubjectSpeciesKey(hit) !== cluster) {
        shellUi.reviewClusterSpecies.set(null);
        shellUi.reviewCheckedIndices.set([]);
      } else if (shellUi.reviewNeedsReviewOnly() && !isReviewSuspectSubject(hit)) {
        shellUi.reviewNeedsReviewOnly.set(false);
        shellUi.reviewCheckedIndices.set([]);
      }
    }
    selectedSubjectIndex.set(index);
    dispatchPreviewCommand({ kind: "SelectSubject", index });
    releaseInteractivePressGuard();
  };

  // 校核态「跟随主体 / 分组聚焦」：点物种/疑似分组时框住整组所有高亮框（跨度大时适应整图），点单只时聚焦单只框。
  let lastFollowedKey = "";
  let lastFollowedPhotoPath = "";
  effect(() => {
    const focused = reviewActive();
    const follow = shellUi.reviewFollowSubject();
    const groupMode = shellUi.reviewGroupFocusMode();
    const groupSet = highlightedSubjectSet();
    const curPhoto = photo();
    const curPath = curPhoto?.path ?? "";
    const list = subjects();
    const selIdx = selectedSubjectIndex();
    const v = viewport();
    const effNat = effectiveNatural();
    if (!focused || !follow || cropMode() || isComparing() || curPath === "") {
      lastFollowedKey = "";
      lastFollowedPhotoPath = curPath;
      return;
    }
    if (v.width <= 0 || v.height <= 0) return;
    if (list.length === 0) {
      if (lastFollowedPhotoPath !== curPath) {
        lastFollowedPhotoPath = curPath;
        lastFollowedKey = "";
        previewView.fit();
        sendPreviewViewToHost(false);
      }
      return;
    }
    const n = natural();
    const c = activeCrop();
    const proj = (raw: NormBBox): NormBBox =>
      c != null
        ? projectBboxOrigToCropped(raw, c, n.width > 0 ? n.width : 4000, n.height > 0 ? n.height : 3000) ?? raw
        : raw;

    if (groupMode) {
      const targetList =
        groupSet != null ? list.filter((s) => groupSet.has(s.index)) : list;
      const groupKey =
        curPath +
        ":grp:" +
        (groupSet != null ? Array.from(groupSet).sort((a, b) => a - b).join(",") : "all");
      if (groupKey === lastFollowedKey) return;
      lastFollowedKey = groupKey;
      lastFollowedPhotoPath = curPath;
      if (groupSet == null || targetList.length === 0) {
        previewView.fit();
        sendPreviewViewToHost(false);
        return;
      }
      if (targetList.length === 1) {
        previewView.centerSubject(proj(targetList[0].bbox), effNat, v);
        sendPreviewViewToHost(false);
        return;
      }
      const union = unionNormBboxes(targetList.map((s) => proj(s.bbox)));
      if (union == null || union.x2 - union.x1 > 0.62 || union.y2 - union.y1 > 0.62) {
        previewView.fit();
      } else {
        previewView.centerSubject(union, effNat, v);
      }
      sendPreviewViewToHost(false);
      return;
    }

    const chosen = (selIdx != null ? list.find((s) => s.index === selIdx) : undefined) ?? list[0];
    if (chosen == null) return;
    const key = curPath + ":" + String(chosen.index);
    if (key === lastFollowedKey) return;
    lastFollowedKey = key;
    lastFollowedPhotoPath = curPath;
    previewView.centerSubject(proj(chosen.bbox), effNat, v);
    sendPreviewViewToHost(false);
  });

  const handleDeleteSubject = (index: number) => {
    if (selectedSubjectIndex() === index) {
      selectedSubjectIndex.set(null);
    }
    dispatchPreviewCommand({ kind: "DeleteSubject", index });
    releaseInteractivePressGuard();
  };

  const handlePluginOverlayClick = (item: PluginPreviewOverlayItem) => {
    dispatchPluginOverlayClick(item);
    releaseInteractivePressGuard();
  };

  const handleOpenReview = () => {
    const host = getBuiltinHostApi();
    if (host != null) {
      host.openToolWindow("review", "right");
    } else {
      shellUi.rightPanel.set("review");
      shellUi.layout.set(withDockOpen(shellUi.layout(), "right", true));
    }
  };

  const handleExport = () => {
    dispatchPreviewCommand({ kind: "OpenDialog", dialog: "export" });
  };

  const handleFullscreen = () => {
    dispatchPreviewCommand({ kind: "SetViewMode", mode: "slideshow" });
  };

  const zoomLabel = computed(() =>
    formatPreviewZoomLabel(previewView.zoom(), previewView.oneToOne(), effectiveNatural(), viewport()),
  );

  const origDimsForProj = () => {
    const n = natural();
    return { width: n.width > 0 ? n.width : 4000, height: n.height > 0 ? n.height : 3000 };
  };

  const finishRegionDrag = (endPos: Point) => {
    const start = regionDragStart();
    if (start == null) return;
    regionDragStart.set(null);
    lastRegionDragPos = null;
    const rawBox = regionBboxFromDrag(start, endPos, displayedImageRect());
    const dims = origDimsForProj();
    const origBox =
      rawBox != null ? unprojectBboxCroppedToOrig(rawBox, activeCrop(), dims.width, dims.height) : null;
    if (isValidRegionBbox(origBox)) {
      regionBbox.set(origBox);
      pendingRegionRecognize = true;
      const res = dispatchPreviewCommand({ kind: "RecognizeRegion", bbox: origBox });
      if (isDispatchRejected(res)) {
        pendingRegionRecognize = false;
        regionBbox.set(null);
      } else if (res != null && typeof res === "object" && typeof (res as { then?: unknown }).then === "function") {
        void (res as Promise<unknown>).then(
          (resolved) => {
            if (isDispatchRejected(resolved) && pendingRegionRecognize && regionBbox() === origBox) {
              pendingRegionRecognize = false;
              regionBbox.set(null);
            }
          },
          () => {},
        );
      }
    } else {
      regionBbox.set(null);
    }
  };

  const onContextMenu = (e: { pagePosition?: { x?: number; y?: number }; position?: Point }) => {
    drag.active = false;
    // 正在框选 / 已有选框 / 识别中时：右键取消并清除选框，不弹照片右键菜单。
    if (regionDragStart() != null || regionBbox() != null || regionRecognizing() || pendingRegionRecognize) {
      clearRegionBox();
      return;
    }
    const target = src();
    if (!target) return;
    const x = typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x) ? e.pagePosition.x : 0;
    const y = typeof e?.pagePosition?.y === "number" && Number.isFinite(e.pagePosition.y) ? e.pagePosition.y : 0;
    let hitSubjectIndex: number | null = null;
    if (!isComparing() && !cropMode() && shouldShowBbox() && subjects().length > 0 && e?.position != null) {
      const rect = displayedImageRect();
      if (rect.width > 0 && rect.height > 0) {
        const rawNx = (e.position.x - rect.x) / rect.width;
        const rawNy = (e.position.y - rect.y) / rect.height;
        if (rawNx >= 0 && rawNx <= 1 && rawNy >= 0 && rawNy <= 1) {
          const dims = origDimsForProj();
          const unproj = unprojectPointCroppedToOrig(rawNx, rawNy, activeCrop(), dims.width, dims.height);
          const normX = unproj != null ? unproj.x : rawNx;
          const normY = unproj != null ? unproj.y : rawNy;
          hitSubjectIndex = hitTestSubject(subjects(), normX, normY);
        }
      }
    }
    if (hitSubjectIndex != null) {
      handleSelectSubject(hitSubjectIndex);
      dispatchPreviewCommand({ kind: "OpenPhotoContextMenu", x, y, target, hitSubjectIndex });
      return;
    }
    dispatchPreviewCommand({ kind: "OpenPhotoContextMenu", x, y, target });
  };

  const pointerPageCoords = (e: { pagePosition?: { x?: number; y?: number }; position?: Point }): Point => {
    const px =
      typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x)
        ? e.pagePosition.x
        : (e?.position?.x ?? 0);
    const py =
      typeof e?.pagePosition?.y === "number" && Number.isFinite(e.pagePosition.y)
        ? e.pagePosition.y
        : (e?.position?.y ?? 0);
    return { x: px, y: py };
  };

  const onComparePaneWheel = (
    side: CompareSide,
    e: {
      delta: { x: number; y: number };
      deltaMode?: WheelDeltaMode;
      position: Point;
      modifiers?: { shift?: boolean; control?: boolean; alt?: boolean; platform?: boolean };
    },
  ) => {
    const d = e.delta;
    if (d == null) return;
    const n = side === "left" ? leftCompareNatural() : rightCompareNatural();
    const v = effectivePanViewport();
    const shiftPan = e.modifiers?.shift === true;
    const horizontalPan = Math.abs(d.x) > 0 && Math.abs(d.x) >= Math.abs(d.y);
    if (shiftPan || horizontalPan) {
      const scale = e.deltaMode === "lines" ? 36 : 1;
      const panDx = shiftPan && Math.abs(d.x) < Math.abs(d.y) ? -d.y * scale : -d.x * scale;
      const panDy = shiftPan && Math.abs(d.x) < Math.abs(d.y) ? 0 : -d.y * scale;
      if (panDx !== 0 || panDy !== 0) {
        if (n.width > 0 && n.height > 0 && v.width > 0 && v.height > 0) {
          previewView.panBy(panDx, panDy, n, v);
        } else {
          previewView.panBy(panDx, panDy);
        }
        sendPreviewViewToHost(false);
      }
      return;
    }
    if (d.y === 0) return;
    const factor = wheelStepper.step(d.y, e.deltaMode);
    if (factor === 1) return;
    if (!(n.width > 0 && n.height > 0 && v.width > 0 && v.height > 0)) {
      previewView.zoomBy(factor);
      sendPreviewViewToHost(false);
      return;
    }
    previewView.zoomAt(factor, e.position, n, v);
    sendPreviewViewToHost(false);
  };

  const onComparePanePressDown = (side: CompareSide, e: Partial<PressEvent> & { position: Point }) => {
    compareActiveSide.set(side);
    const now = Date.now();
    if (now - lastViewportPressAt <= DOUBLE_CLICK_MS) {
      lastViewportPressAt = 0;
      suppressNextViewportClick = true;
      drag.active = false;
      const n = side === "left" ? leftCompareNatural() : rightCompareNatural();
      previewView.toggleOneToOne(n, effectivePanViewport());
      sendPreviewViewToHost(true);
      return;
    }
    lastViewportPressAt = now;
    drag.active = true;
    drag.last = pointerPageCoords(e);
    drag.pendingDx = 0;
    drag.pendingDy = 0;
    drag.lastFlushAt = 0;
  };

  const onCompareStageMouseMove = (e: Partial<MouseEvent> & { position: Point; pressedButton: string | null }) => {
    if (!drag.active || e.pressedButton == null) {
      drag.active = false;
      flushPendingPan();
      return;
    }
    const curPt = pointerPageCoords(e);
    const dx = curPt.x - drag.last.x;
    const dy = curPt.y - drag.last.y;
    drag.last = curPt;
    if (dx === 0 && dy === 0) return;
    drag.pendingDx += dx;
    drag.pendingDy += dy;
    const now = Date.now();
    if (now - drag.lastFlushAt >= PAN_THROTTLE_MS) {
      flushPendingPan();
    } else if (drag.timer == null) {
      drag.timer = setTimeout(flushPendingPan, PAN_THROTTLE_MS - (now - drag.lastFlushAt));
    }
  };

  const onWheel = (e: {
    delta: { x: number; y: number };
    deltaMode?: WheelDeltaMode;
    position: Point;
    modifiers?: { shift?: boolean; control?: boolean; alt?: boolean; platform?: boolean };
  }) => {
    if (!hasPhoto()) return;
    const d = e.delta;
    if (d == null) return;
    const n = effectiveNatural();
    const v = effectivePanViewport();
    const shiftPan = e.modifiers?.shift === true;
    const horizontalPan = Math.abs(d.x) > 0 && Math.abs(d.x) >= Math.abs(d.y);
    if (shiftPan || horizontalPan) {
      const scale = e.deltaMode === "lines" ? 36 : 1;
      const panDx = shiftPan && Math.abs(d.x) < Math.abs(d.y) ? -d.y * scale : -d.x * scale;
      const panDy = shiftPan && Math.abs(d.x) < Math.abs(d.y) ? 0 : -d.y * scale;
      if (panDx !== 0 || panDy !== 0) {
        if (n.width > 0 && n.height > 0 && v.width > 0 && v.height > 0) {
          previewView.panBy(panDx, panDy, n, v);
        } else {
          previewView.panBy(panDx, panDy);
        }
        sendPreviewViewToHost(false);
      }
      return;
    }
    if (d.y === 0) return;
    const factor = wheelStepper.step(d.y, e.deltaMode);
    if (factor === 1) return;
    if (!(n.width > 0 && n.height > 0 && v.width > 0 && v.height > 0)) {
      previewView.zoomBy(factor);
      sendPreviewViewToHost(false);
      return;
    }
    previewView.zoomAt(factor, e.position, n, v);
    sendPreviewViewToHost(false);
  };

  const onPressDown = (e: Partial<PressEvent> & { position: Point }) => {
    if (!hasPhoto()) return;
    if (suppressViewportPointer) {
      drag.active = false;
      return;
    }
    suppressNextViewportClick = false;
    const shiftFromEvent = e.modifiers?.shift === true;
    if (typeof e.modifiers?.shift === "boolean" && e.modifiers.shift !== shiftHeld()) {
      shiftHeld.set(e.modifiers.shift);
    }
    const shiftNow = shiftFromEvent || shiftHeld();
    if (!isComparing() && !cropMode() && startsRegionDrag(regionSelectMode(), shiftNow)) {
      lastViewportPressAt = 0;
      suppressNextViewportClick = true;
      drag.active = false;
      if (regionBbox() != null || regionRecognizing() || pendingRegionRecognize) {
        clearRegionBox();
      }
      regionDragStart.set(e.position);
      lastRegionDragPos = e.position;
      regionBbox.set(null);
      return;
    }
    const now = Date.now();
    if (now - lastViewportPressAt <= DOUBLE_CLICK_MS) {
      lastViewportPressAt = 0;
      suppressNextViewportClick = true;
      drag.active = false;
      handleToggleOneToOne();
      return;
    }
    lastViewportPressAt = now;
    drag.active = true;
    drag.last = e.position;
    drag.pendingDx = 0;
    drag.pendingDy = 0;
    drag.lastFlushAt = 0;
  };
  const onViewportPress = (e: Partial<PressEvent> & { position?: Point }) => {
    if (suppressViewportPointer || suppressNextViewportClick) {
      suppressViewportPointer = false;
      suppressNextViewportClick = false;
      return;
    }
    const pos = e?.position;
    if (pos == null || isComparing() || cropMode() || !shouldShowBbox() || subjects().length === 0) return;
    if (startsRegionDrag(regionSelectMode(), e?.modifiers?.shift === true || shiftHeld())) return;
    const rect = displayedImageRect();
    if (!(rect.width > 0 && rect.height > 0)) return;
    const rawNx = (pos.x - rect.x) / rect.width;
    const rawNy = (pos.y - rect.y) / rect.height;
    if (!(rawNx >= 0 && rawNx <= 1 && rawNy >= 0 && rawNy <= 1)) return;
    const dims = origDimsForProj();
    const unproj = unprojectPointCroppedToOrig(rawNx, rawNy, activeCrop(), dims.width, dims.height);
    const normX = unproj != null ? unproj.x : rawNx;
    const normY = unproj != null ? unproj.y : rawNy;
    const hitIdx = hitTestSubject(subjects(), normX, normY);
    if (hitIdx != null) {
      handleSelectSubject(hitIdx);
    }
  };
  const updateRegionDragAt = (pos: Point) => {
    const start = regionDragStart();
    if (start == null) return;
    lastRegionDragPos = pos;
    const rawBox = regionBboxFromDrag(start, pos, displayedImageRect());
    if (rawBox != null) {
      const dims = origDimsForProj();
      regionBbox.set(unprojectBboxCroppedToOrig(rawBox, activeCrop(), dims.width, dims.height));
    }
  };
  const onMouseMove = (e: Partial<MouseEvent> & { position: Point; pressedButton: string | null }) => {
    if (typeof e.modifiers?.shift === "boolean" && e.modifiers.shift !== shiftHeld()) {
      shiftHeld.set(e.modifiers.shift);
    }
    const start = regionDragStart();
    if (start != null) {
      if (e.pressedButton == null) {
        finishRegionDrag(lastRegionDragPos ?? e.position);
        return;
      }
      updateRegionDragAt(e.position);
      return;
    }
    if (!drag.active || e.pressedButton == null) {
      drag.active = false;
      flushPendingPan();
      return;
    }
    const dx = e.position.x - drag.last.x;
    const dy = e.position.y - drag.last.y;
    drag.last = e.position;
    if (dx === 0 && dy === 0) return;
    if (Math.hypot(dx, dy) > 2) {
      suppressNextViewportClick = true;
    }
    drag.pendingDx += dx;
    drag.pendingDy += dy;
    const now = Date.now();
    if (now - drag.lastFlushAt >= PAN_THROTTLE_MS) {
      flushPendingPan();
    } else if (drag.timer == null) {
      drag.timer = setTimeout(flushPendingPan, PAN_THROTTLE_MS - (now - drag.lastFlushAt));
    }
  };
  const onMouseUp = (e?: Partial<MouseEvent>) => {
    if (suppressViewportPointer) {
      suppressViewportPointer = false;
      drag.active = false;
      return;
    }
    if (e?.button === "right") {
      drag.active = false;
      return;
    }
    if (regionDragStart() != null) {
      if (e?.position != null) {
        finishRegionDrag(e.position);
      } else if (lastRegionDragPos != null) {
        finishRegionDrag(lastRegionDragPos);
      } else {
        regionDragStart.set(null);
        lastRegionDragPos = null;
      }
      return;
    }
    drag.active = false;
    flushPendingPan();
  };
  const touchLocalPoint = (e?: Partial<GestureResponderEvent>): Point | null => {
    const x = e?.locationX;
    const y = e?.locationY;
    if (typeof x === "number" && Number.isFinite(x) && typeof y === "number" && Number.isFinite(y)) {
      return { x, y };
    }
    return null;
  };
  const onTouchMove = (e: Partial<GestureResponderEvent>) => {
    if (regionDragStart() == null) return;
    const pos = touchLocalPoint(e);
    if (pos != null) {
      updateRegionDragAt(pos);
    }
  };
  const onTouchEnd = (e: Partial<GestureResponderEvent>) => {
    if (regionDragStart() == null) return;
    const pos = touchLocalPoint(e) ?? lastRegionDragPos;
    if (pos != null) {
      finishRegionDrag(pos);
    } else {
      regionDragStart.set(null);
      lastRegionDragPos = null;
    }
  };
  const onTouchCancel = () => {
    if (regionDragStart() == null) return;
    regionDragStart.set(null);
    lastRegionDragPos = null;
    regionBbox.set(null);
  };
  const onPanEnd = (e: Partial<PanEvent>) => {
    const start = regionDragStart();
    if (start == null) return;
    if (e?.cancelled === true) {
      regionDragStart.set(null);
      lastRegionDragPos = null;
      regionBbox.set(null);
      return;
    }
    const tr = e?.translation;
    if (tr != null && Number.isFinite(tr.x) && Number.isFinite(tr.y)) {
      finishRegionDrag({ x: start.x + tr.x, y: start.y + tr.y });
    } else if (lastRegionDragPos != null) {
      finishRegionDrag(lastRegionDragPos);
    } else {
      regionDragStart.set(null);
      lastRegionDragPos = null;
    }
  };
  const onMouseLeave = () => {
    suppressViewportPointer = false;
    if (regionDragStart() == null && shiftHeld()) {
      shiftHeld.set(false);
    }
  };
  const onKeyDown = (e: KeyEvent) => {
    if (e.key === "Shift" || e.modifiers?.shift === true) {
      if (!shiftHeld()) shiftHeld.set(true);
    }
    if (
      isBackslashHoldKey(e) &&
      !cropMode() &&
      !showMediaStage() &&
      !overlayBusy() &&
      !shellUi.commandPaletteOpen() &&
      !shellUi.taskCenterOpen() &&
      !shellUi.subjectReviewFocus()
    ) {
      if (!holdingOriginal()) holdingOriginal.set(true);
    }
  };
  const onKeyUp = (e: KeyEvent) => {
    if (e.key === "Shift" || e.modifiers?.shift === false) {
      if (shiftHeld()) shiftHeld.set(false);
    }
    if (e.key === "\\" || e.code === "Backslash") {
      if (holdingOriginal()) holdingOriginal.set(false);
    }
  };
  const onViewBlur = () => {
    if (holdingOriginal()) holdingOriginal.set(false);
  };
  const handleRequestMediaPreview = (item: MediaPreviewItem) => {
    dispatchPreviewCommand({
      kind: "RequestMediaPreview",
      index: item.index,
      ...(item.path ? { path: item.path } : {}),
    });
  };
  const handlePlayMediaExternal = (item: MediaPreviewItem) => {
    dispatchPreviewCommand({
      kind: "OpenMediaExternal",
      ...(item.path ? { path: item.path } : {}),
    });
  };
  const handleOpenSpeciesCorrect = () => {
    dispatchPreviewCommand({
      kind: "OpenDialog",
      dialog: {
        kind: "pluginModal",
        pluginId: "com.pitta.ext.recognition-workbench",
        slotId: "species_correct",
      },
    });
  };
  const onLayout = (e: { bounds?: { width?: number; height?: number; size?: { width?: number; height?: number } } }) => {
    const w = e?.bounds?.size?.width ?? e?.bounds?.width ?? 0;
    const h = e?.bounds?.size?.height ?? e?.bounds?.height ?? 0;
    if (w > 0 && h > 0) {
      const cur = viewport();
      if (cur.width !== w || cur.height !== h) {
        viewport.set({ width: w, height: h });
      }
    }
  };

  const regionPointerPassthrough = () =>
    regionSelectMode() || shiftHeld() || regionDragStart() != null;

  const stageCursor = () => {
    if (regionPointerPassthrough()) return "crosshair" as const;
    return "default" as const;
  };

  return (
    <View
      testID="preview-view"
      accessible
      focusable
      accessibilityLabel={previewName()}
      onKeyDown={onKeyDown}
      onKeyUp={onKeyUp}
      onBlur={onViewBlur}
      style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: canvas().bg }}
    >
      <If
        when={hasPhoto()}
        else={
          <View testID="preview-empty" style={{ flex: 1, alignItems: "center", justifyContent: "center" }}>
            <EmptyState testID="preview-empty-state" icon="image" title="没有可预览的照片" />
          </View>
        }
      >
        <View testID="preview-stage" style={{ flex: 1, minHeight: 0, minWidth: 0, position: "relative" }}>
          <If
            when={showMediaStage()}
            else={
              <If
                when={compareInsufficient()}
                else={
                  <If
                    when={isComparing()}
                    else={
                  <View
                    testID="preview-viewport-wrap"
                    focusable={false}
                    onWheel={onWheel}
                    onPress={onViewportPress}
                    onPressDown={onPressDown}
                    onMouseMove={onMouseMove}
                    onMouseUp={onMouseUp}
                    onTouchMove={onTouchMove}
                    onTouchEnd={onTouchEnd}
                    onTouchCancel={onTouchCancel}
                    onPanEnd={onPanEnd}
                    onMouseLeave={onMouseLeave}
                    onContextMenu={onContextMenu}
                    onLayout={onLayout}
                    style={{
                      flex: 1,
                      minHeight: 0,
                      minWidth: 0,
                      position: "relative",
                      overflow: "hidden",
                      alignItems: "center",
                      justifyContent: "center",
                      cursor: stageCursor(),
                    }}
                  >
                    <If when={thumbBackdrop() != null && !effectiveBeforeAfter()}>
                  {() => (
                    <Image
                      testID="preview-backdrop-thumb"
                      src={thumbBackdrop() ?? ""}
                      accessible={false}
                      style={{
                        position: "absolute",
                        left: displayedImageRect().x,
                        top: displayedImageRect().y,
                        width: Math.max(0, displayedImageRect().width),
                        height: Math.max(0, displayedImageRect().height),
                        objectFit: "contain",
                        pointerEvents: "none",
                      }}
                    />
                  )}
                </If>
                <PreviewViewport testID="preview-viewport" src={src()} state={stateJson()} />
                <If when={shouldShowBbox()}>
                  {() => (
                    <SubjectBboxOverlay
                      subjects={subjects}
                      selectedSubjectIndex={selectedSubjectIndex}
                      highlightedIndices={highlightedSubjectSet}
                      groupFocusMode={() => shellUi.reviewGroupFocusMode()}
                      reviewFocused={reviewActive}
                      taxonBbox={taxonBbox}
                      recognitionStatus={recognitionStatus}
                      activeCrop={activeCrop}
                      origNatural={natural}
                      imageRect={displayedImageRect}
                      onSelectSubject={handleSelectSubject}
                      onDeleteSubject={handleDeleteSubject}
                      onContextMenuSubject={(subjIdx, e) => {
                        drag.active = false;
                        if (regionDragStart() != null || regionBbox() != null || regionRecognizing() || pendingRegionRecognize) {
                          clearRegionBox();
                          return;
                        }
                        const target = src();
                        if (!target) return;
                        const x = typeof e?.pagePosition?.x === "number" && Number.isFinite(e.pagePosition.x) ? e.pagePosition.x : 0;
                        const y = typeof e?.pagePosition?.y === "number" && Number.isFinite(e.pagePosition.y) ? e.pagePosition.y : 0;
                        handleSelectSubject(subjIdx);
                        dispatchPreviewCommand({ kind: "OpenPhotoContextMenu", x, y, target, hitSubjectIndex: subjIdx });
                      }}
                      pointerPassthrough={regionPointerPassthrough}
                      onInteractivePressDown={markInteractivePressDown}
                      onInteractivePressUp={releaseInteractivePressGuard}
                    />
                  )}
                </If>
                <If when={shouldShowPluginOverlay()}>
                  {() => (
                    <PluginPreviewOverlay
                      overlays={pluginPreviewOverlays}
                      activeCrop={activeCrop}
                      origNatural={natural}
                      imageRect={displayedImageRect}
                      onClickOverlay={handlePluginOverlayClick}
                      pointerPassthrough={regionPointerPassthrough}
                      onInteractivePressDown={markInteractivePressDown}
                      onInteractivePressUp={releaseInteractivePressGuard}
                    />
                  )}
                </If>
                <If when={shouldShowRegionOverlay()}>
                  {() => (
                    <RegionSelectOverlay
                      bbox={regionBbox}
                      dragging={() => regionDragStart() != null}
                      activeCrop={activeCrop}
                      origNatural={natural}
                      imageRect={displayedImageRect}
                      onCancel={clearRegionBox}
                      onInteractivePressDown={markInteractivePressDown}
                      onInteractivePressUp={releaseInteractivePressGuard}
                    />
                  )}
                </If>
                <If when={shouldShowFocus()}>
                  {() => (
                    <AfReticleOverlay
                      focusPoint={focusPoint}
                      activeCrop={activeCrop}
                      origNatural={natural}
                      imageRect={displayedImageRect}
                    />
                  )}
                </If>
              </View>
            }
          >
            {() => {
              const leftActive = () => compareActiveSide() === "left";
              const rightActive = () => compareActiveSide() === "right";
              const compareBtnStyle = (danger = false) => ({
                height: 22,
                paddingHorizontal: 5,
                flexShrink: 0,
                alignItems: "center" as const,
                justifyContent: "center" as const,
                borderRadius: RADIUS.inner,
                borderWidth: HAIRLINE,
                borderStyle: "solid" as const,
                borderColor: token("border"),
                backgroundColor: token("pitta-button-secondary"),
                ...(danger ? {} : {}),
              });
              const markSide = (item: PreviewItem | null, flag: "pick" | "reject") => {
                const idx = item?.index;
                if (typeof idx === "number") {
                  dispatchPreviewCommand({ kind: "SelectSingle", index: idx });
                  dispatchPreviewCommand({ kind: "SetFlag", flag });
                  if (compareLeft()?.index === idx) compareLeft.set({ ...compareLeft()!, flag });
                  if (compareRight()?.index === idx) compareRight.set({ ...compareRight()!, flag });
                }
              };
              const keepSide = (keep: PreviewItem | null, reject: PreviewItem | null) => {
                if (typeof reject?.index === "number") {
                  dispatchPreviewCommand({ kind: "SelectSingle", index: reject.index });
                  dispatchPreviewCommand({ kind: "SetFlag", flag: "reject" });
                  if (compareLeft()?.index === reject.index) compareLeft.set({ ...compareLeft()!, flag: "reject" });
                  if (compareRight()?.index === reject.index) compareRight.set({ ...compareRight()!, flag: "reject" });
                }
                if (typeof keep?.index === "number") {
                  dispatchPreviewCommand({ kind: "SelectSingle", index: keep.index });
                  dispatchPreviewCommand({ kind: "SetFlag", flag: "pick" });
                  if (compareLeft()?.index === keep.index) compareLeft.set({ ...compareLeft()!, flag: "pick" });
                  if (compareRight()?.index === keep.index) compareRight.set({ ...compareRight()!, flag: "pick" });
                }
              };
              const flagLabelOf = (item: PreviewItem | null) => {
                if (item?.flag === "pick") return { label: "入选", bg: token("pitta-success"), fg: token("primary-foreground") };
                if (item?.flag === "reject") return { label: "淘汰", bg: token("pitta-danger"), fg: token("pitta-danger-foreground") };
                return null;
              };
              return (
                <View
                  testID="preview-compare-stage"
                  onMouseMove={onCompareStageMouseMove}
                  onMouseUp={onMouseUp}
                  onLayout={onLayout}
                  style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "row", padding: 8, gap: 8 }}
                >
                  <View
                    testID="preview-compare-left"
                    accessibilityState={{ selected: leftActive() }}
                    style={{
                      flex: 1,
                      minHeight: 0,
                      minWidth: 0,
                      flexDirection: "column",
                      borderRadius: RADIUS.inner,
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: leftActive() ? "transparent" : token("border"),
                      outlineWidth: leftActive() ? 2 : 0,
                      outlineColor: leftActive() ? token("primary") : "transparent",
                      outlineStyle: "solid",
                      outlineOffset: -2,
                      backgroundColor: token("card"),
                      overflow: "hidden",
                    }}
                  >
                    <View
                      testID="preview-compare-header-left"
                      accessible
                      role="button"
                      accessibilityLabel="激活参考图"
                      onPress={() => compareActiveSide.set("left")}
                      style={{
                        height: 32,
                        flexShrink: 0,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 4,
                        paddingHorizontal: 8,
                        borderBottomWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("border"),
                        backgroundColor: token("card"),
                      }}
                    >
                      <View
                        testID="preview-compare-role-left"
                        style={{
                          height: 18,
                          paddingHorizontal: 5,
                          flexShrink: 0,
                          justifyContent: "center",
                          borderRadius: RADIUS.inner,
                          backgroundColor: leftActive() ? token("primary") : token("muted"),
                        }}
                      >
                        <Text
                          style={{
                            fontSize: TEXT.caption,
                            fontWeight: "600",
                            color: leftActive() ? token("primary-foreground") : token("muted-foreground"),
                          }}
                        >
                          {"参考"}
                        </Text>
                      </View>
                      <Text
                        testID="preview-compare-name-left"
                        style={{
                          flex: 1,
                          minWidth: 0,
                          fontSize: TEXT.caption,
                          fontWeight: "500",
                          color: token("foreground"),
                          numberOfLines: 1,
                          textOverflow: "ellipsis-middle",
                        }}
                      >
                        {leftCompareName()}
                      </Text>
                      <If when={flagLabelOf(effectiveCompareLeft()) != null}>
                        {() => {
                          const fl = () => flagLabelOf(effectiveCompareLeft())!;
                          return (
                            <View
                              testID="preview-compare-flag-left"
                              style={{
                                height: 18,
                                paddingHorizontal: 5,
                                flexShrink: 0,
                                justifyContent: "center",
                                borderRadius: RADIUS.inner,
                                backgroundColor: fl().bg,
                              }}
                            >
                              <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: fl().fg }}>
                                {fl().label}
                              </Text>
                            </View>
                          );
                        }}
                      </If>
                      <View
                        testID="preview-compare-keep-left"
                        accessible
                        role="button"
                        accessibilityLabel="保留参考图"
                        onPress={() => keepSide(effectiveCompareLeft(), effectiveCompareRight())}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("selection") }}
                      >
                        <Text style={textStyle("caption", "primary", "600")}>{"保留此图"}</Text>
                      </View>
                      <View
                        testID="preview-compare-pick-left"
                        accessible
                        role="button"
                        accessibilityLabel="参考图入选"
                        onPress={() => markSide(effectiveCompareLeft(), "pick")}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("selection") }}
                      >
                        <Text style={textStyle("caption", "foreground", "500")}>{"入选"}</Text>
                      </View>
                      <View
                        testID="preview-compare-reject-left"
                        accessible
                        role="button"
                        accessibilityLabel="参考图淘汰"
                        onPress={() => markSide(effectiveCompareLeft(), "reject")}
                        style={compareBtnStyle(true)}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("pitta-danger") }}>{"淘汰"}</Text>
                      </View>
                    </View>
                    <If when={leftCompareExif() != null}>
                      {() => (
                        <View
                          testID="preview-compare-exif-left"
                          style={{
                            height: 22,
                            flexShrink: 0,
                            paddingHorizontal: 8,
                            justifyContent: "center",
                            borderBottomWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                            backgroundColor: token("card"),
                          }}
                        >
                          <Text
                            style={{
                              fontSize: TEXT.caption,
                              color: token("muted-foreground"),
                              fontVariant: ["tabular-nums"],
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {leftCompareExif() ?? ""}
                          </Text>
                        </View>
                      )}
                    </If>
                    <View
                      testID="preview-compare-pane-left"
                      onWheel={(e) => onComparePaneWheel("left", e)}
                      onPressDown={(e) => onComparePanePressDown("left", e)}
                      style={{ flex: 1, minHeight: 0, minWidth: 0, overflow: "hidden", backgroundColor: canvas().well }}
                    >
                      <PreviewViewport testID="preview-viewport-left" src={leftCompareSrc()} state={leftCompareStateJson()} />
                    </View>
                  </View>

                  <View
                    testID="preview-compare-right"
                    accessibilityState={{ selected: rightActive() }}
                    style={{
                      flex: 1,
                      minHeight: 0,
                      minWidth: 0,
                      flexDirection: "column",
                      borderRadius: RADIUS.inner,
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: rightActive() ? "transparent" : token("border"),
                      outlineWidth: rightActive() ? 2 : 0,
                      outlineColor: rightActive() ? token("primary") : "transparent",
                      outlineStyle: "solid",
                      outlineOffset: -2,
                      backgroundColor: token("card"),
                      overflow: "hidden",
                    }}
                  >
                    <View
                      testID="preview-compare-header-right"
                      accessible
                      role="button"
                      accessibilityLabel="激活候选图"
                      onPress={() => compareActiveSide.set("right")}
                      style={{
                        height: 32,
                        flexShrink: 0,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 3,
                        paddingHorizontal: 8,
                        borderBottomWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("border"),
                        backgroundColor: token("card"),
                      }}
                    >
                      <View
                        testID="preview-compare-role-right"
                        style={{
                          height: 18,
                          paddingHorizontal: 5,
                          flexShrink: 0,
                          justifyContent: "center",
                          borderRadius: RADIUS.inner,
                          backgroundColor: rightActive() ? token("primary") : token("muted"),
                        }}
                      >
                        <Text
                          style={{
                            fontSize: TEXT.caption,
                            fontWeight: "600",
                            color: rightActive() ? token("primary-foreground") : token("muted-foreground"),
                          }}
                        >
                          {"候选"}
                        </Text>
                      </View>
                      <Text
                        testID="preview-compare-name-right"
                        style={{
                          flex: 1,
                          minWidth: 0,
                          fontSize: TEXT.caption,
                          fontWeight: "500",
                          color: token("foreground"),
                          numberOfLines: 1,
                          textOverflow: "ellipsis-middle",
                        }}
                      >
                        {rightCompareName()}
                      </Text>
                      <If when={flagLabelOf(effectiveCompareRight()) != null}>
                        {() => {
                          const fl = () => flagLabelOf(effectiveCompareRight())!;
                          return (
                            <View
                              testID="preview-compare-flag-right"
                              style={{
                                height: 18,
                                paddingHorizontal: 5,
                                flexShrink: 0,
                                justifyContent: "center",
                                borderRadius: RADIUS.inner,
                                backgroundColor: fl().bg,
                              }}
                            >
                              <Text style={{ fontSize: TEXT.caption, fontWeight: "600", color: fl().fg }}>
                                {fl().label}
                              </Text>
                            </View>
                          );
                        }}
                      </If>
                      <View
                        testID="preview-compare-keep-right"
                        accessible
                        role="button"
                        accessibilityLabel="保留候选图"
                        onPress={() => keepSide(effectiveCompareRight(), effectiveCompareLeft())}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("selection") }}
                      >
                        <Text style={textStyle("caption", "primary", "600")}>{"保留此图"}</Text>
                      </View>
                      <View
                        testID="preview-compare-prev-right"
                        accessible
                        role="button"
                        accessibilityLabel="候选上一张"
                        onPress={() => handleCompareStepRight(-1)}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Text style={textStyle("caption", "foreground", "500")}>{"上一张"}</Text>
                      </View>
                      <View
                        testID="preview-compare-next-right"
                        accessible
                        role="button"
                        accessibilityLabel="候选下一张"
                        onPress={() => handleCompareStepRight(1)}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Text style={textStyle("caption", "foreground", "500")}>{"下一张"}</Text>
                      </View>
                      <View
                        testID="preview-compare-swap"
                        accessible
                        role="button"
                        accessibilityLabel="互换左右"
                        onPress={handleCompareSwap}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Text style={textStyle("caption", "foreground", "500")}>{"互换"}</Text>
                      </View>
                      <View
                        testID="preview-compare-pick-right"
                        accessible
                        role="button"
                        accessibilityLabel="候选图入选"
                        onPress={() => markSide(effectiveCompareRight(), "pick")}
                        style={compareBtnStyle()}
                        hoverStyle={{ backgroundColor: token("selection") }}
                      >
                        <Text style={textStyle("caption", "foreground", "500")}>{"入选"}</Text>
                      </View>
                      <View
                        testID="preview-compare-reject-right"
                        accessible
                        role="button"
                        accessibilityLabel="候选图淘汰"
                        onPress={() => markSide(effectiveCompareRight(), "reject")}
                        style={compareBtnStyle(true)}
                        hoverStyle={{ backgroundColor: token("accent") }}
                      >
                        <Text style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("pitta-danger") }}>{"淘汰"}</Text>
                      </View>
                    </View>
                    <If when={rightCompareExif() != null}>
                      {() => (
                        <View
                          testID="preview-compare-exif-right"
                          style={{
                            height: 22,
                            flexShrink: 0,
                            paddingHorizontal: 8,
                            justifyContent: "center",
                            borderBottomWidth: HAIRLINE,
                            borderStyle: "solid",
                            borderColor: token("border"),
                            backgroundColor: token("card"),
                          }}
                        >
                          <Text
                            style={{
                              fontSize: TEXT.caption,
                              color: token("muted-foreground"),
                              fontVariant: ["tabular-nums"],
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {rightCompareExif() ?? ""}
                          </Text>
                        </View>
                      )}
                    </If>
                    <View
                      testID="preview-compare-pane-right"
                      onWheel={(e) => onComparePaneWheel("right", e)}
                      onPressDown={(e) => onComparePanePressDown("right", e)}
                      style={{ flex: 1, minHeight: 0, minWidth: 0, overflow: "hidden", backgroundColor: canvas().well }}
                    >
                      <PreviewViewport testID="preview-viewport-right" src={rightCompareSrc()} state={rightCompareStateJson()} />
                    </View>
                  </View>
                </View>
              );
            }}
          </If>
                }
              >
                <View testID="preview-compare-empty" style={{ flex: 1, alignItems: "center", justifyContent: "center" }}>
                  <EmptyState
                    icon="layers"
                    title="至少需要 2 张图片"
                    action={
                      <Button
                        testID="preview-compare-exit"
                        label="退出对比 (C)"
                        variant="secondary"
                        size="sm"
                        onPress={() => dispatchPreviewCommand({ kind: "ToggleCompare" })}
                      />
                    }
                  />
                </View>
              </If>
            }
          >
            {() => (
              <MediaPreviewStage
                item={() => {
                  const cur = photo()!;
                  return {
                    index: cur.index,
                    name: cur.name,
                    path: cur.path,
                    mediaKind: (cur.mediaKind === "audio" ? "audio" : "video") as MediaPreviewKind,
                    mediaSummary: cur.mediaSummary,
                    taxonName: cur.taxonName,
                    mediaPreviewPath: cur.mediaPreviewPath,
                    mediaPreviewLoading: cur.mediaPreviewLoading,
                    mediaPreviewFailed: cur.mediaPreviewFailed,
                  };
                }}
                thumbBackdrop={thumbBackdrop}
                canvas={canvas}
                lightsOut={lightsOut}
                onRequestMediaPreview={handleRequestMediaPreview}
                onPlayExternal={handlePlayMediaExternal}
                onOpenSpeciesCorrect={handleOpenSpeciesCorrect}
                onBackGrid={() => dispatchPreviewCommand({ kind: "SetViewMode", mode: "grid" })}
                onPrev={() => dispatchPreviewCommand({ kind: "NavigateStackGroup", delta: -1 })}
                onNext={() => dispatchPreviewCommand({ kind: "NavigateStackGroup", delta: 1 })}
                onContextMenu={onContextMenu}
              />
            )}
          </If>
          <If when={!showMediaStage() && (regionPillKind() !== "none" || effectiveBeforeAfter())}>
            {() => {
              const pillLabel = () => {
                switch (regionPillKind()) {
                  case "dragging":
                    return "框选区域";
                  case "recognizing":
                    return "框选识别中";
                  case "has_box":
                    return "已框选";
                  case "mode":
                  case "shift":
                    return "框选模式";
                  default:
                    return "";
                }
              };
              const pillBtnStyle = (accentBorder: boolean) => ({
                height: 20,
                paddingHorizontal: 6,
                borderRadius: 3,
                borderWidth: HAIRLINE,
                borderStyle: "solid" as const,
                borderColor: accentBorder ? token("pitta-warning") : token("border"),
                backgroundColor: "transparent",
                alignItems: "center" as const,
                justifyContent: "center" as const,
              });
              return (
                <View
                  accessible={false}
                  style={{
                    position: "absolute",
                    top: 8,
                    left: 8,
                    flexDirection: "column",
                    alignItems: "flex-start",
                    gap: 4,
                    pointerEvents: "box-none",
                  }}
                >
                  <If when={regionPillKind() !== "none"}>
                    {() => (
                      <View
                        testID="preview-active-mode-pill"
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          gap: 6,
                          paddingHorizontal: 8,
                          paddingVertical: 3,
                          borderRadius: RADIUS.inner,
                          borderWidth: HAIRLINE,
                          borderStyle: "solid",
                          borderColor: token("border"),
                          backgroundColor: token("popover"),
                          pointerEvents: "auto",
                        }}
                      >
                        <Text
                          testID="preview-active-mode-label"
                          style={{ fontSize: TEXT.caption, fontWeight: "500", color: token("pitta-warning") }}
                        >
                          {pillLabel()}
                        </Text>
                        <If when={regionPillKind() === "recognizing"}>
                          {() => (
                            <View
                              testID="preview-region-cancel"
                              accessible
                              role="button"
                              accessibilityLabel="取消框选识别"
                              onPress={clearRegionBox}
                              style={pillBtnStyle(true)}
                              hoverStyle={{ backgroundColor: token("accent") }}
                            >
                              <Text style={{ fontSize: TEXT.caption, color: token("pitta-warning") }}>{"取消"}</Text>
                            </View>
                          )}
                        </If>
                        <If when={regionPillKind() === "has_box"}>
                          {() => (
                            <View
                              testID="preview-region-clear"
                              accessible
                              role="button"
                              accessibilityLabel="清除框选"
                              onPress={clearRegionBox}
                              style={pillBtnStyle(true)}
                              hoverStyle={{ backgroundColor: token("accent") }}
                            >
                              <Text style={{ fontSize: TEXT.caption, color: token("pitta-warning") }}>{"清除"}</Text>
                            </View>
                          )}
                        </If>
                        <If
                          when={
                            regionPillKind() === "mode" ||
                            (regionPillKind() === "has_box" && regionSelectMode())
                          }
                        >
                          {() => (
                            <View
                              testID="preview-region-exit"
                              accessible
                              role="button"
                              accessibilityLabel="退出框选模式"
                              onPress={exitRegionMode}
                              style={pillBtnStyle(false)}
                              hoverStyle={{ backgroundColor: token("accent") }}
                            >
                              <Text style={textStyle("caption", "muted-foreground")}>{"退出"}</Text>
                            </View>
                          )}
                        </If>
                      </View>
                    )}
                  </If>
                  <If when={effectiveBeforeAfter()}>
                    <View
                      testID="preview-before-after-pill"
                      accessible={false}
                      style={{
                        paddingHorizontal: 8,
                        paddingVertical: 2,
                        borderRadius: 999,
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: token("primary"),
                        backgroundColor: token("pitta-overlay"),
                        pointerEvents: "none",
                      }}
                    >
                      <Text style={textStyle("caption", "primary")}>对比原图</Text>
                    </View>
                  </If>
                </View>
              );
            }}
          </If>
          <If when={!cropMode() && !isComparing() && !showMediaStage()}>
            {() => (
              <SpeciesHighlightHud
                highlight={speciesHighlight}
                belowModePill={hasTopLeftPill}
                lightsOut={lightsOut}
              />
            )}
          </If>
          <If
            when={
              !cropMode() &&
              !isComparing() &&
              !showMediaStage() &&
              hasDenoisedPreview() &&
              shellUi.denoiseCompareMode() === "split"
            }
          >
            {() => (
              <PreviewDenoiseSplitOverlay
                imageRect={displayedImageRect}
                splitRatio={() => shellUi.denoiseSplitRatio()}
                onDragRatio={handleDenoiseSplitDragRatio}
                onDragStateChange={handleDenoiseSplitDragStateChange}
              />
            )}
          </If>
          <If
            when={
              !cropMode() &&
              !isComparing() &&
              !showMediaStage() &&
              hasDenoisedPreview() &&
              shellUi.denoiseCompareMode() === "split"
            }
          >
            {() => (
              <View
                testID="preview-denoise-split-badge"
                style={{
                  position: "absolute",
                  top: 10,
                  left: 12,
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 6,
                  paddingHorizontal: 8,
                  paddingVertical: 3,
                  borderRadius: RADIUS.inner,
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("primary"),
                  backgroundColor: token("zone-a-hud-bg"),
                  boxShadow: hudShadow(),
                  pointerEvents: "none",
                }}
              >
                <Text style={textStyle("caption", "muted-foreground", "500")}>{"原片"}</Text>
                <Text style={textStyle("caption", "primary", "600")}>{"|"}</Text>
                <Text style={textStyle("caption", "primary", "600")}>{"降噪后"}</Text>
              </View>
            )}
          </If>
          <If when={!cropMode() && !isComparing() && !showMediaStage() && hasDenoisedPreview()}>
            {() => (
              <PreviewDenoiseHud
                compareMode={() => shellUi.denoiseCompareMode()}
                lightsOut={lightsOut}
                onSelectCompare={handleSelectDenoiseCompare}
                onExit={handleExitDenoisePreview}
              />
            )}
          </If>
          <If when={!cropMode() && !isComparing() && !showMediaStage()}>
            {() => (
              <PreviewInspectBadges
                shadowBoost={shadowBoost}
                focusPeaking={focusPeaking}
                belowDenoiseHud={hasDenoisedPreview}
              />
            )}
          </If>
          <If when={!cropMode() && !isComparing() && !showMediaStage()}>
            {() => (
              <PreviewMinimap
                geom={minimapGeom}
                thumbSrc={minimapThumbSrc}
                zoomPct={minimapZoomPct}
                viewportWidth={() => viewport().width}
                wellBg={() => canvas().well}
                onNavigate={handleMinimapNavigate}
                onCommit={handleMinimapCommit}
              />
            )}
          </If>
          <If when={!cropMode() && !showMediaStage()}>
            {() => (
              <PreviewToolbar
                cropMode={cropMode}
                compareMode={compareMode}
                beforeAfter={effectiveBeforeAfter}
                showBbox={showBbox}
                regionSelectMode={regionSelectMode}
                showFocus={showFocus}
                showClipping={showClipping}
                focusPeakingActive={() => focusPeaking().mode !== "off"}
                shadowBoost={shadowBoost}
                lightsOut={lightsOut}
                zoomLabel={zoomLabel}
                hasSubjects={() => subjects().length > 0 || taxonBbox() != null}
                stackInfo={stackInfo}
                pluginActions={hudPluginActions}
                onZoomOut={handleZoomOut}
                onZoomIn={handleZoomIn}
                onFit={handleFit}
                onToggleOneToOne={handleToggleOneToOne}
                onCenterSubject={handleCenterSubject}
                onToggleBeforeAfter={() => beforeAfter.set(!beforeAfter())}
                onOpenReview={handleOpenReview}
                onExport={handleExport}
                onFullscreen={handleFullscreen}
              />
            )}
          </If>
          <If when={cropMode()}>
            {() => (
              <CropOverlay
                draft={cropDraft()}
                imageRect={displayedImageRect()}
                naturalSize={natural()}
                controlsPlacement="none"
              />
            )}
          </If>
        </View>
        <If when={cropMode()}>
          {() => <CropControlsBar draft={cropDraft()} naturalSize={natural()} />}
        </If>
        <View
          testID="preview-filmstrip-wrap"
          style={{
            width: "100%",
            minWidth: 0,
            flexDirection: "column",
            flexShrink: 0,
            opacity: lightsOut() === "blackout" ? 0.15 : lightsOut() === "dim" ? 0.45 : 1,
          }}
          hoverStyle={{ opacity: 1 }}
        >
          <Filmstrip
            snapshot={initialSnap}
            activeIndex={activeIndex}
            onSelectItem={handleFilmstripSelect}
            compareLeftIndex={() => (isComparing() ? (effectiveCompareLeft()?.index ?? null) : null)}
            compareRightIndex={() => (isComparing() ? (effectiveCompareRight()?.index ?? null) : null)}
          />
        </View>
      </If>
    </View>
  );
}

/** 预览视图：默认激活（兼容独立入口），在壳体内由 active() 门控，离开预览时释放 PreviewViewport。 */
export function PreviewView(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  return (
    <If when={isActive()}>
      {() => <PreviewViewActive snapshot={props.snapshot} />}
    </If>
  );
}