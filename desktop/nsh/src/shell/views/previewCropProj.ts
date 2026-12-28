// 预览非破坏裁切投影/反投影、手动框选几何与主体框命中测试纯函数。
// 数学口径严格对齐 Rust 侧 `photo_engine::crop`、`pitta_model::preview_math`、
// `pitta_model::region` 与 `pitta_model::subject_review`。
import type { Point } from "./previewState";

/** 归一化检测框（0..1 区间）。 */
export type NormBBox = {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
};

/** 预览舞台内的图片显示矩形（局部点坐标）。 */
export type ImageRect = {
  x: number;
  y: number;
  width: number;
  height: number;
};

/** 非破坏裁切与朝向参数（与 StateApi.adjust().crop 一致）。 */
export type CropGeom = {
  x: number;
  y: number;
  w: number;
  h: number;
  rotation: number;
  quarterTurns: number;
  flipH: boolean;
  flipV: boolean;
};

/** Esc 在预览框选状态下的处置优先级。 */
export type RegionEscapeAction = "cancel_drag" | "clear_box" | "exit_mode" | "none";

/** 框选提交的最小归一化面积阈值（对齐 GPUI preview.rs: 0.0004）。 */
export const MIN_REGION_BBOX_AREA = 0.0004;

/** 检测框角标显示物种名的最小框宽（px）。 */
export const SUBJECT_BADGE_NAME_MIN_WIDTH = 76;

const MIN_CROP_SPAN = 0.01;

function clamp(v: number, lo: number, hi: number): number {
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

function clamp01(v: number): number {
  return clamp(v, 0, 1);
}

type SanitizedCrop = {
  left: number;
  top: number;
  right: number;
  bottom: number;
  angle: number;
  quarterTurns: number;
  flipH: boolean;
  flipV: boolean;
};

function sanitizeCropGeom(crop: CropGeom): SanitizedCrop {
  let angle = Number.isFinite(crop.rotation) ? clamp(crop.rotation, -45, 45) : 0;
  if (Math.abs(angle) < 1e-4) angle = 0;
  const lo = angle === 0 ? 0 : -2;
  const hi = angle === 0 ? 1 : 3;

  const clampSpan = (a: number, b: number, da: number, db: number): [number, number] => {
    let x1 = Number.isFinite(a) ? clamp(a, lo, hi) : da;
    let x2 = Number.isFinite(b) ? clamp(b, lo, hi) : db;
    if (x1 > x2) {
      const t = x1;
      x1 = x2;
      x2 = t;
    }
    if (x2 - x1 < MIN_CROP_SPAN) {
      const mid = clamp((x1 + x2) * 0.5, lo + MIN_CROP_SPAN * 0.5, hi - MIN_CROP_SPAN * 0.5);
      x1 = Math.max(lo, mid - MIN_CROP_SPAN * 0.5);
      x2 = Math.min(hi, x1 + MIN_CROP_SPAN);
      x1 = Math.max(lo, x2 - MIN_CROP_SPAN);
    }
    return [x1, x2];
  };

  const [left, right] = clampSpan(crop.x, crop.x + crop.w, 0, 1);
  const [top, bottom] = clampSpan(crop.y, crop.y + crop.h, 0, 1);
  const qtRaw = Number.isFinite(crop.quarterTurns) ? Math.round(crop.quarterTurns) : 0;
  const quarterTurns = ((qtRaw % 4) + 4) % 4;
  return {
    left,
    top,
    right,
    bottom,
    angle,
    quarterTurns,
    flipH: crop.flipH === true,
    flipV: crop.flipV === true,
  };
}

function isSanitizedIdentity(s: SanitizedCrop): boolean {
  return (
    Math.abs(s.left) < 1e-4 &&
    Math.abs(s.top) < 1e-4 &&
    Math.abs(s.right - 1) < 1e-4 &&
    Math.abs(s.bottom - 1) < 1e-4 &&
    Math.abs(s.angle) < 1e-3 &&
    (s.quarterTurns & 3) === 0 &&
    !s.flipH &&
    !s.flipV
  );
}

/** 是否为恒等裁切（全图、0° 拉直、无 90° 旋转、无翻转）。 */
export function isIdentityCropGeom(crop: CropGeom | null | undefined): boolean {
  if (crop == null) return true;
  return isSanitizedIdentity(sanitizeCropGeom(crop));
}

function orientedDimensions(s: SanitizedCrop, srcW: number, srcH: number): { width: number; height: number } {
  const w = Math.max(1, Number.isFinite(srcW) ? Math.round(srcW) : 1);
  const h = Math.max(1, Number.isFinite(srcH) ? Math.round(srcH) : 1);
  return (s.quarterTurns & 1) === 1 ? { width: h, height: w } : { width: w, height: h };
}

/** 计算应用非破坏裁切/90° 旋转后的输出自然尺寸（至少 1×1）。 */
export function cropOutputDimensions(
  crop: CropGeom | null | undefined,
  srcW: number,
  srcH: number,
): { width: number; height: number } {
  const safeW = Number.isFinite(srcW) && srcW > 0 ? srcW : 0;
  const safeH = Number.isFinite(srcH) && srcH > 0 ? srcH : 0;
  if (crop == null || !(safeW > 0 && safeH > 0)) {
    return { width: safeW, height: safeH };
  }
  const s = sanitizeCropGeom(crop);
  const { width: ow, height: oh } = orientedDimensions(s, safeW, safeH);
  if (isSanitizedIdentity(s)) {
    return { width: ow, height: oh };
  }
  return {
    width: Math.max(1, Math.round((s.right - s.left) * ow)),
    height: Math.max(1, Math.round((s.bottom - s.top) * oh)),
  };
}

type ScreenBox = {
  ow: number;
  oh: number;
  cx: number;
  cy: number;
  hw: number;
  hh: number;
  cosT: number;
  sinT: number;
};

function screenBoxFromSanitized(s: SanitizedCrop, srcW: number, srcH: number): ScreenBox {
  const { width: ow, height: oh } = orientedDimensions(s, srcW, srcH);
  const sx1 = (s.left - 0.5) * ow;
  const sx2 = (s.right - 0.5) * ow;
  const sy1 = (s.top - 0.5) * oh;
  const sy2 = (s.bottom - 0.5) * oh;
  const theta = (s.angle * Math.PI) / 180;
  return {
    ow,
    oh,
    cx: (sx1 + sx2) * 0.5,
    cy: (sy1 + sy2) * 0.5,
    hw: Math.max(0.5, (sx2 - sx1) * 0.5),
    hh: Math.max(0.5, (sy2 - sy1) * 0.5),
    cosT: Math.cos(theta),
    sinT: Math.sin(theta),
  };
}

/** 原图归一化点 `(u, v) ∈ [0, 1]²` 映射到裁切后画面的归一化坐标 `(cu, cv)`。 */
export function projectPointOrigToCropped(
  u: number,
  v: number,
  crop: CropGeom | null | undefined,
  srcW: number,
  srcH: number,
): Point {
  if (crop == null) return { x: u, y: v };
  const s = sanitizeCropGeom(crop);
  if (isSanitizedIdentity(s)) return { x: u, y: v };

  let ou: number;
  let ov: number;
  switch (s.quarterTurns) {
    case 0:
      ou = u;
      ov = v;
      break;
    case 1:
      ou = 1 - v;
      ov = u;
      break;
    case 2:
      ou = 1 - u;
      ov = 1 - v;
      break;
    default:
      ou = v;
      ov = 1 - u;
      break;
  }
  if (s.flipH) ou = 1 - ou;
  if (s.flipV) ov = 1 - ov;

  const b = screenBoxFromSanitized(s, srcW, srcH);
  const ix = (ou - 0.5) * b.ow;
  const iy = (ov - 0.5) * b.oh;
  const sx = ix * b.cosT - iy * b.sinT;
  const sy = ix * b.sinT + iy * b.cosT;
  const sx1 = b.cx - b.hw;
  const sy1 = b.cy - b.hh;
  return {
    x: (sx - sx1) / (b.hw * 2),
    y: (sy - sy1) / (b.hh * 2),
  };
}

/** 原图归一化检测框映射到裁切后画面的外接矩形；若完全落在裁切区域之外则返回 `null`。 */
export function projectBboxOrigToCropped(
  bbox: NormBBox,
  crop: CropGeom | null | undefined,
  srcW: number,
  srcH: number,
): NormBBox | null {
  if (crop == null || isIdentityCropGeom(crop)) {
    return bbox;
  }
  const corners: readonly [number, number][] = [
    [bbox.x1, bbox.y1],
    [bbox.x2, bbox.y1],
    [bbox.x2, bbox.y2],
    [bbox.x1, bbox.y2],
  ];
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const [u, v] of corners) {
    const p = projectPointOrigToCropped(u, v, crop, srcW, srcH);
    if (p.x < minX) minX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.x > maxX) maxX = p.x;
    if (p.y > maxY) maxY = p.y;
  }
  const x1 = clamp01(minX);
  const y1 = clamp01(minY);
  const x2 = clamp01(maxX);
  const y2 = clamp01(maxY);
  if ((x2 - x1) * (y2 - y1) < 1e-4) {
    return null;
  }
  return { x1, y1, x2, y2 };
}

/** 裁切后画面归一化坐标 `(cu, cv)` 逆映射回原图归一化坐标 `(u, v)`；落在原图外返回 `null`。 */
export function unprojectPointCroppedToOrig(
  cu: number,
  cv: number,
  crop: CropGeom | null | undefined,
  srcW: number,
  srcH: number,
): Point | null {
  if (crop == null) {
    return cu >= 0 && cu <= 1 && cv >= 0 && cv <= 1 ? { x: cu, y: cv } : null;
  }
  const s = sanitizeCropGeom(crop);
  if (isSanitizedIdentity(s)) {
    return cu >= 0 && cu <= 1 && cv >= 0 && cv <= 1 ? { x: cu, y: cv } : null;
  }
  const b = screenBoxFromSanitized(s, srcW, srcH);
  const sx = b.cx - b.hw + cu * (b.hw * 2);
  const sy = b.cy - b.hh + cv * (b.hh * 2);
  const ix = sx * b.cosT + sy * b.sinT;
  const iy = -sx * b.sinT + sy * b.cosT;
  let ou = ix / b.ow + 0.5;
  let ov = iy / b.oh + 0.5;
  if (ou < -1e-3 || ou > 1.001 || ov < -1e-3 || ov > 1.001) {
    return null;
  }
  ou = clamp01(ou);
  ov = clamp01(ov);
  if (s.flipV) ov = 1 - ov;
  if (s.flipH) ou = 1 - ou;

  switch (s.quarterTurns) {
    case 0:
      return { x: ou, y: ov };
    case 1:
      return { x: ov, y: 1 - ou };
    case 2:
      return { x: 1 - ou, y: 1 - ov };
    default:
      return { x: 1 - ov, y: ou };
  }
}

/** 将裁切后画布上的归一化矩形反投影回原图归一化外接矩形。 */
export function unprojectBboxCroppedToOrig(
  bbox: NormBBox,
  crop: CropGeom | null | undefined,
  srcW: number,
  srcH: number,
): NormBBox {
  if (crop == null || isIdentityCropGeom(crop)) {
    return bbox;
  }
  const corners: readonly [number, number][] = [
    [bbox.x1, bbox.y1],
    [bbox.x2, bbox.y1],
    [bbox.x1, bbox.y2],
    [bbox.x2, bbox.y2],
  ];
  let minX = 1;
  let minY = 1;
  let maxX = 0;
  let maxY = 0;
  let mappedAny = false;
  for (const [cx, cy] of corners) {
    const p = unprojectPointCroppedToOrig(cx, cy, crop, srcW, srcH);
    if (p != null) {
      if (p.x < minX) minX = p.x;
      if (p.y < minY) minY = p.y;
      if (p.x > maxX) maxX = p.x;
      if (p.y > maxY) maxY = p.y;
      mappedAny = true;
    }
  }
  if (!mappedAny) return bbox;
  return {
    x1: clamp01(minX),
    y1: clamp01(minY),
    x2: clamp01(maxX),
    y2: clamp01(maxY),
  };
}

/** 左键按下时是否进入框选画框而不是平移。 */
export function startsRegionDrag(regionSelect: boolean, shiftHeld: boolean): boolean {
  return regionSelect || shiftHeld;
}

/** Esc 取消优先级：进行中的拖拽 > 已画框或识别中 > 框选模式开关。 */
export function regionEscapeAction(
  dragging: boolean,
  hasBoxOrRecognizing: boolean,
  regionSelect: boolean,
): RegionEscapeAction {
  if (dragging) return "cancel_drag";
  if (hasBoxOrRecognizing) return "clear_box";
  if (regionSelect) return "exit_mode";
  return "none";
}

/** 宿主状态跃迁时是否应自动清除前端临时框选矩形：识别由进行中结束，或非识别态外部退出框选模式。 */
export function shouldClearRegionOnShellTransition(
  prev: { regionRecognizing: boolean; regionSelectMode: boolean },
  next: { regionRecognizing: boolean; regionSelectMode: boolean },
): boolean {
  if (prev.regionRecognizing && !next.regionRecognizing) return true;
  if (prev.regionSelectMode && !next.regionSelectMode && !next.regionRecognizing) return true;
  return false;
}

/** 框选拖拽起点/终点 → 当前显示图片矩形内的归一化 bbox（自动夹紧在 0..1）。 */
export function regionBboxFromDrag(start: Point, end: Point, imageRect: ImageRect): NormBBox | null {
  if (!(imageRect.width > 0 && imageRect.height > 0)) return null;
  const norm = (v: number, off: number, d: number) => clamp01((v - off) / d);
  const ax = norm(start.x, imageRect.x, imageRect.width);
  const bx = norm(end.x, imageRect.x, imageRect.width);
  const ay = norm(start.y, imageRect.y, imageRect.height);
  const by = norm(end.y, imageRect.y, imageRect.height);
  return {
    x1: Math.min(ax, bx),
    y1: Math.min(ay, by),
    x2: Math.max(ax, bx),
    y2: Math.max(ay, by),
  };
}

/** 判断框选区域是否有效（非误点、宽高达标）。 */
export function isValidRegionBbox(bbox: NormBBox | null | undefined): bbox is NormBBox {
  if (bbox == null) return false;
  const w = bbox.x2 - bbox.x1;
  const h = bbox.y2 - bbox.y1;
  return Number.isFinite(w) && Number.isFinite(h) && w > 1e-3 && h > 1e-3 && w * h >= MIN_REGION_BBOX_AREA;
}

/** 规范化任意外部传入的 bbox（过滤 NaN/退化框并夹紧 0..1）。 */
export function sanitizeOverlayBbox(raw: unknown): NormBBox | null {
  if (raw == null || typeof raw !== "object") return null;
  const b = raw as Record<string, unknown>;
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
    return null;
  }
  const x1 = clamp01(Math.min(b.x1, b.x2));
  const x2 = clamp01(Math.max(b.x1, b.x2));
  const y1 = clamp01(Math.min(b.y1, b.y2));
  const y2 = clamp01(Math.max(b.y1, b.y2));
  if (x2 - x1 <= 1e-6 || y2 - y1 <= 1e-6) return null;
  return { x1, y1, x2, y2 };
}

/** 点击命中主体检测框：在包含 (normX, normY) 的所有框中按面积升序（小框优先）、同面积按 index 升序返回。 */
export function hitTestSubject(
  subjects: ReadonlyArray<{ index: number; bbox: NormBBox }>,
  normX: number,
  normY: number,
): number | null {
  if (!(normX >= 0 && normX <= 1 && normY >= 0 && normY <= 1)) return null;
  let bestArea = Infinity;
  let bestIdx: number | null = null;
  for (const subj of subjects) {
    const b = subj.bbox;
    const w = b.x2 - b.x1;
    const h = b.y2 - b.y1;
    if (!(w > 0 && h > 0)) continue;
    if (normX >= b.x1 && normX <= b.x2 && normY >= b.y1 && normY <= b.y2) {
      const area = w * h;
      if (
        bestIdx == null ||
        area < bestArea - 1e-7 ||
        (Math.abs(area - bestArea) <= 1e-7 && subj.index < bestIdx)
      ) {
        bestArea = area;
        bestIdx = subj.index;
      }
    }
  }
  return bestIdx;
}

/** 计算一组归一化检测框的最小外接并集框；为空时返回 null。 */
export function unionNormBboxes(boxes: readonly NormBBox[]): NormBBox | null {
  if (boxes.length === 0) return null;
  let x1 = 1;
  let y1 = 1;
  let x2 = 0;
  let y2 = 0;
  let count = 0;
  for (const b of boxes) {
    if (b.x2 <= b.x1 || b.y2 <= b.y1) continue;
    x1 = Math.min(x1, b.x1);
    y1 = Math.min(y1, b.y1);
    x2 = Math.max(x2, b.x2);
    y2 = Math.max(y2, b.y2);
    count += 1;
  }
  if (count === 0 || x2 <= x1 || y2 <= y1) return null;
  return { x1: clamp01(x1), y1: clamp01(y1), x2: clamp01(x2), y2: clamp01(y2) };
}

/** 叠加层绘制顺序：非高亮/大框先画（在下），成组高亮框居中，当前单只焦点框压在最上层。 */
export function sortSubjectsForOverlay<T extends { index: number; bbox: NormBBox }>(
  subjects: readonly T[],
  selectedIndex: number | null,
  highlightedIndices?: ReadonlySet<number> | null,
): T[] {
  return [...subjects].sort((a, b) => {
    const tierOf = (idx: number): number => {
      if (selectedIndex != null && idx === selectedIndex) return 2;
      if (highlightedIndices != null && highlightedIndices.has(idx)) return 1;
      return 0;
    };
    const tierA = tierOf(a.index);
    const tierB = tierOf(b.index);
    if (tierA !== tierB) return tierA - tierB;
    const areaA = Math.max(0, a.bbox.x2 - a.bbox.x1) * Math.max(0, a.bbox.y2 - a.bbox.y1);
    const areaB = Math.max(0, b.bbox.x2 - b.bbox.x1) * Math.max(0, b.bbox.y2 - b.bbox.y1);
    if (Math.abs(areaB - areaA) > 1e-7) return areaB - areaA;
    return a.index - b.index;
  });
}

/** 格式化主体检测框左上角角标：`#序号 鸟种名`；无鸟种名、`<未识别>` 或框宽 < 76px 时仅显示 `#序号`。 */
export function formatSubjectBadgeLabel(
  index: number,
  displayName: string | undefined,
  boxWidthPx: number,
): string {
  const num = "#" + String(index + 1);
  const trimmed = typeof displayName === "string" ? displayName.trim() : "";
  if (boxWidthPx >= SUBJECT_BADGE_NAME_MIN_WIDTH && trimmed.length > 0 && trimmed !== "<未识别>") {
    return num + " " + trimmed;
  }
  return num;
}

/** 格式化插件叠加框置信度百分比（0..1 或 0..100 均兼容）。 */
export function formatOverlayConfidence(confidence: number | null | undefined): string | null {
  if (typeof confidence !== "number" || !Number.isFinite(confidence) || confidence < 0) return null;
  const pct = confidence <= 1 ? confidence * 100 : clamp(confidence, 0, 100);
  return String(Math.round(pct)) + "%";
}
