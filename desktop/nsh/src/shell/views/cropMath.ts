// 裁切几何与构图参考线纯函数：无 UI 或宿主依赖，供 CropOverlay 与单元测试共用。

/** 归一化裁切矩形（0..1 区间）。 */
export type CropRect = { x: number; y: number; w: number; h: number };

/** 八个可拖拽裁切手柄。 */
export type CropHandle = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";

export const CROP_HANDLES: CropHandle[] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];

/** 构图参考线模式，与 Rust 端 crop_guide_name 保持一致。 */
export type CropGuide =
  | "rule_of_thirds"
  | "grid"
  | "diagonal"
  | "triangle"
  | "golden_ratio"
  | "golden_spiral"
  | "aspect_ratios"
  | "off";

/** 裁切草稿快照（对应 StateApi.shell().cropDraft）。 */
export type CropDraft = {
  x: number;
  y: number;
  w: number;
  h: number;
  rotation: number;
  quarterTurns: number;
  flipH: boolean;
  flipV: boolean;
  aspectLocked: boolean;
  guide: string;
  guideOrientation: number;
  overlayVisible: string;
  straighten: boolean;
};

/** 归一化最小宽高。 */
export const MIN_CROP_SIZE = 0.05;

/** 拉直旋转角度范围（度）。 */
export const STRAIGHTEN_MIN = -45;
export const STRAIGHTEN_MAX = 45;

export const DEFAULT_CROP_RECT: CropRect = { x: 0, y: 0, w: 1, h: 1 };

export const DEFAULT_CROP_DRAFT: CropDraft = {
  x: 0,
  y: 0,
  w: 1,
  h: 1,
  rotation: 0,
  quarterTurns: 0,
  flipH: false,
  flipV: false,
  aspectLocked: false,
  guide: "rule_of_thirds",
  guideOrientation: 0,
  overlayVisible: "always",
  straighten: false,
};

function finiteOr(v: unknown, fallback: number): number {
  return typeof v === "number" && Number.isFinite(v) ? v : fallback;
}

function clamp(v: number, lo: number, hi: number): number {
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

/** 限制裁切矩形在 [0, 1] 内且宽高不小于 MIN_CROP_SIZE。 */
export function clampCropRect(rect: CropRect): CropRect {
  const rawW = finiteOr(rect.w, 1);
  const rawH = finiteOr(rect.h, 1);
  const w = clamp(rawW, MIN_CROP_SIZE, 1);
  const h = clamp(rawH, MIN_CROP_SIZE, 1);
  const rawX = finiteOr(rect.x, 0);
  const rawY = finiteOr(rect.y, 0);
  const x = clamp(rawX, 0, 1 - w);
  const y = clamp(rawY, 0, 1 - h);
  return { x, y, w, h };
}

/** 限制拉直角度在 [-45, 45] 度。 */
export function clampStraighten(deg: number): number {
  if (typeof deg !== "number" || !Number.isFinite(deg)) return 0;
  return clamp(deg, STRAIGHTEN_MIN, STRAIGHTEN_MAX);
}

/** 把 StateApi.shell().cropDraft 的原始值规范化为 CropDraft。 */
export function normalizeCropDraft(raw: unknown): CropDraft {
  if (raw == null || typeof raw !== "object") return { ...DEFAULT_CROP_DRAFT };
  const obj = raw as Record<string, unknown>;
  const rect = clampCropRect({
    x: finiteOr(obj.x, 0),
    y: finiteOr(obj.y, 0),
    w: finiteOr(obj.w, 1),
    h: finiteOr(obj.h, 1),
  });
  return {
    ...rect,
    rotation: clampStraighten(finiteOr(obj.rotation, 0)),
    quarterTurns: Math.floor(finiteOr(obj.quarterTurns, 0)) & 3,
    flipH: obj.flipH === true,
    flipV: obj.flipV === true,
    aspectLocked: obj.aspectLocked === true,
    guide: typeof obj.guide === "string" && obj.guide.length > 0 ? obj.guide : "rule_of_thirds",
    guideOrientation: Math.floor(finiteOr(obj.guideOrientation, 0)) & 3,
    overlayVisible: typeof obj.overlayVisible === "string" ? obj.overlayVisible : "always",
    straighten: obj.straighten === true,
  };
}

/**
 * 对裁切矩形应用手柄拖拽位移 (dx, dy)（归一化坐标系）。
 * 若传入正数 aspectLockRatio（w / h），则保持纵横比并限制在 [0, 1] 内。
 */
export function applyHandleDrag(
  rect: CropRect,
  handle: CropHandle,
  dx: number,
  dy: number,
  aspectLockRatio?: number,
): CropRect {
  const base = clampCropRect(rect);
  const deltaX = finiteOr(dx, 0);
  const deltaY = finiteOr(dy, 0);

  const movesLeft = handle === "nw" || handle === "w" || handle === "sw";
  const movesRight = handle === "ne" || handle === "e" || handle === "se";
  const movesTop = handle === "nw" || handle === "n" || handle === "ne";
  const movesBottom = handle === "sw" || handle === "s" || handle === "se";

  let left = base.x;
  let top = base.y;
  let right = base.x + base.w;
  let bottom = base.y + base.h;

  if (movesLeft) left += deltaX;
  if (movesRight) right += deltaX;
  if (movesTop) top += deltaY;
  if (movesBottom) bottom += deltaY;

  const hasRatio = typeof aspectLockRatio === "number" && Number.isFinite(aspectLockRatio) && aspectLockRatio > 0;
  if (!hasRatio) {
    if (movesLeft) left = clamp(left, 0, right - MIN_CROP_SIZE);
    if (movesRight) right = clamp(right, left + MIN_CROP_SIZE, 1);
    if (movesTop) top = clamp(top, 0, bottom - MIN_CROP_SIZE);
    if (movesBottom) bottom = clamp(bottom, top + MIN_CROP_SIZE, 1);
    return clampCropRect({ x: left, y: top, w: right - left, h: bottom - top });
  }

  const ratio = aspectLockRatio as number;
  const anchorX = movesLeft ? base.x + base.w : base.x;
  const anchorY = movesTop ? base.y + base.h : base.y;
  const minW = Math.max(MIN_CROP_SIZE, MIN_CROP_SIZE * ratio);
  const minH = Math.max(MIN_CROP_SIZE, MIN_CROP_SIZE / ratio);

  // 水平边手柄（n / s）：保持水平中心对称缩放。
  if (!movesLeft && !movesRight) {
    const cx = base.x + base.w / 2;
    const maxH = movesTop ? anchorY : 1 - anchorY;
    const maxW = 2 * Math.min(cx, 1 - cx);
    const upperH = Math.min(maxH, maxW / ratio);
    const targetH = movesTop ? anchorY - top : bottom - anchorY;
    const h = upperH < minH ? Math.min(maxH, Math.max(MIN_CROP_SIZE, targetH)) : clamp(targetH, minH, upperH);
    const w = clamp(h * ratio, MIN_CROP_SIZE, Math.max(MIN_CROP_SIZE, maxW));
    const nh = w / ratio;
    const nl = cx - w / 2;
    const nt = movesTop ? anchorY - nh : anchorY;
    return clampCropRect({ x: nl, y: nt, w, h: nh });
  }

  // 垂直边手柄（w / e）：保持垂直中心对称缩放。
  if (!movesTop && !movesBottom) {
    const cy = base.y + base.h / 2;
    const maxW = movesLeft ? anchorX : 1 - anchorX;
    const maxH = 2 * Math.min(cy, 1 - cy);
    const upperW = Math.min(maxW, maxH * ratio);
    const targetW = movesLeft ? anchorX - left : right - anchorX;
    const w = upperW < minW ? Math.min(maxW, Math.max(MIN_CROP_SIZE, targetW)) : clamp(targetW, minW, upperW);
    const h = clamp(w / ratio, MIN_CROP_SIZE, Math.max(MIN_CROP_SIZE, maxH));
    const nw = h * ratio;
    const nl = movesLeft ? anchorX - nw : anchorX;
    const nt = cy - h / 2;
    return clampCropRect({ x: nl, y: nt, w: nw, h });
  }

  // 角手柄（nw / ne / sw / se）：锚定对角点，按相对变化较大的轴驱动比例。
  const maxW = movesLeft ? anchorX : 1 - anchorX;
  const maxH = movesTop ? anchorY : 1 - anchorY;
  const upperW = Math.min(maxW, maxH * ratio);
  const rawW = movesLeft ? anchorX - left : right - anchorX;
  const rawH = movesTop ? anchorY - top : bottom - anchorY;
  const driveByWidth = Math.abs(deltaX) >= Math.abs(deltaY) * ratio;
  const desiredW = driveByWidth ? rawW : rawH * ratio;
  const w = upperW >= minW ? clamp(desiredW, minW, upperW) : Math.max(MIN_CROP_SIZE, Math.min(maxW, desiredW));
  const h = w / ratio;
  const nl = movesLeft ? anchorX - w : anchorX;
  const nt = movesTop ? anchorY - h : anchorY;
  return clampCropRect({ x: nl, y: nt, w, h });
}

/** 归一化斜线段（0..1 裁切框内部坐标）。 */
export type DiagonalLine = { x1: number; y1: number; x2: number; y2: number };

/** 构图参考线集合。 */
export type GuideLines = {
  vertical: number[];
  horizontal: number[];
  diagonals: DiagonalLine[];
};

/** 裁切预设纵横比选项（ratio 为 null 表示原图或自由）。 */
export type CropAspectPreset = {
  id: string;
  label: string;
  ratio: number | null;
  locked: boolean;
};

export const CROP_ASPECT_PRESETS: readonly CropAspectPreset[] = [
  { id: "original", label: "原图", ratio: null, locked: true },
  { id: "free", label: "自由", ratio: null, locked: false },
  { id: "1:1", label: "1:1", ratio: 1, locked: true },
  { id: "4:5", label: "4:5", ratio: 4 / 5, locked: true },
  { id: "2:3", label: "2:3", ratio: 2 / 3, locked: true },
  { id: "4:3", label: "4:3", ratio: 4 / 3, locked: true },
  { id: "16:9", label: "16:9", ratio: 16 / 9, locked: true },
];

/** 把裁切框按目标归一化宽高比居中裁切（不超出 [0, 1]）。 */
export function fitCropRectToAspect(
  current: CropRect,
  targetRatio: number,
  imageWidth = 1,
  imageHeight = 1,
): CropRect {
  const base = clampCropRect(current);
  if (!(Number.isFinite(targetRatio) && targetRatio > 0)) return base;
  const imgAspect =
    Number.isFinite(imageWidth) && Number.isFinite(imageHeight) && imageWidth > 0 && imageHeight > 0
      ? imageWidth / imageHeight
      : 1;
  // targetRatio = (w * imageWidth) / (h * imageHeight) => normRatio = targetRatio / imgAspect
  const normRatio = targetRatio / imgAspect;
  if (!(Number.isFinite(normRatio) && normRatio > 0)) return base;
  const cx = base.x + base.w / 2;
  const cy = base.y + base.h / 2;
  let w = base.w;
  let h = w / normRatio;
  if (h > 1) {
    h = 1;
    w = h * normRatio;
  }
  if (w > 1) {
    w = 1;
    h = w / normRatio;
  }
  w = clamp(w, MIN_CROP_SIZE, 1);
  h = clamp(h, MIN_CROP_SIZE, 1);
  return clampCropRect({ x: cx - w / 2, y: cy - h / 2, w, h });
}

/** 整体平移裁切框（保持宽高不变并钳制在 [0, 1]）。 */
export function applyBoxMove(rect: CropRect, dx: number, dy: number): CropRect {
  const base = clampCropRect(rect);
  const nx = clamp(base.x + finiteOr(dx, 0), 0, 1 - base.w);
  const ny = clamp(base.y + finiteOr(dy, 0), 0, 1 - base.h);
  return { x: nx, y: ny, w: base.w, h: base.h };
}

/**
 * 生成黄金螺旋折线段（0..1 裁切框内部坐标）：按黄金比例逐级细分矩形并绘制 6 段光滑四分之一椭圆弧。
 */
export function goldenSpiralSegments(orientation: number = 0, stepsPerArc: number = 8): DiagonalLine[] {
  const orient = Math.floor(finiteOr(orientation, 0)) & 3;
  const flipX = orient === 1 || orient === 2;
  const flipY = orient === 2 || orient === 3;
  const invPhi = 1 / 1.618033988749895;

  let left = 0;
  let top = 0;
  let right = 1;
  let bottom = 1;

  const segs: DiagonalLine[] = [];
  const mapPt = (x: number, y: number) => ({
    x: flipX ? 1 - x : x,
    y: flipY ? 1 - y : y,
  });

  for (let iter = 0; iter < 6; iter += 1) {
    const w = right - left;
    const h = bottom - top;
    if (w <= 1e-4 || h <= 1e-4) break;
    const dir = iter % 4;
    let cx = 0;
    let cy = 0;
    let rx = 0;
    let ry = 0;
    let startAngle = 0;
    let endAngle = 0;
    if (dir === 0) {
      rx = w * (1 - invPhi);
      ry = h;
      cx = left + rx;
      cy = top + ry;
      startAngle = Math.PI;
      endAngle = Math.PI * 1.5;
      left += rx;
    } else if (dir === 1) {
      rx = w;
      ry = h * (1 - invPhi);
      cx = right - rx;
      cy = top + ry;
      startAngle = -Math.PI * 0.5;
      endAngle = 0;
      top += ry;
    } else if (dir === 2) {
      rx = w * (1 - invPhi);
      ry = h;
      cx = right - rx;
      cy = bottom - ry;
      startAngle = 0;
      endAngle = Math.PI * 0.5;
      right -= rx;
    } else {
      rx = w;
      ry = h * (1 - invPhi);
      cx = left + rx;
      cy = bottom - ry;
      startAngle = Math.PI * 0.5;
      endAngle = Math.PI;
      bottom -= ry;
    }
    const count = Math.max(4, Math.floor(stepsPerArc));
    for (let k = 0; k < count; k += 1) {
      const a0 = startAngle + ((endAngle - startAngle) * k) / count;
      const a1 = startAngle + ((endAngle - startAngle) * (k + 1)) / count;
      const p0 = mapPt(cx + rx * Math.cos(a0), cy + ry * Math.sin(a0));
      const p1 = mapPt(cx + rx * Math.cos(a1), cy + ry * Math.sin(a1));
      segs.push({ x1: clamp(p0.x, 0, 1), y1: clamp(p0.y, 0, 1), x2: clamp(p1.x, 0, 1), y2: clamp(p1.y, 0, 1) });
    }
  }
  return segs;
}

const GOLDEN_RATIO = 1 / 1.618033988749895;

/** 返回某构图参考线在裁切框内的归一化坐标（0..1）。 */
export function guideLinesFor(guide: string, orientation: number = 0): GuideLines {
  const orient = Math.floor(finiteOr(orientation, 0)) & 3;
  switch (guide) {
    case "rule_of_thirds":
      return { vertical: [1 / 3, 2 / 3], horizontal: [1 / 3, 2 / 3], diagonals: [] };
    case "grid":
      return { vertical: [0.25, 0.5, 0.75], horizontal: [0.25, 0.5, 0.75], diagonals: [] };
    case "golden_ratio": {
      const a = 1 - GOLDEN_RATIO;
      const b = GOLDEN_RATIO;
      return { vertical: [a, b], horizontal: [a, b], diagonals: [] };
    }
    case "diagonal":
      return {
        vertical: [],
        horizontal: [],
        diagonals: [
          { x1: 0, y1: 0, x2: 1, y2: 1 },
          { x1: 1, y1: 0, x2: 0, y2: 1 },
        ],
      };
    case "triangle":
      if (orient % 2 === 0) {
        return {
          vertical: [],
          horizontal: [],
          diagonals: [
            { x1: 0, y1: 1, x2: 1, y2: 0 },
            { x1: 0, y1: 0, x2: 0.5, y2: 0.5 },
            { x1: 0.5, y1: 0.5, x2: 1, y2: 1 },
          ],
        };
      }
      return {
        vertical: [],
        horizontal: [],
        diagonals: [
          { x1: 0, y1: 0, x2: 1, y2: 1 },
          { x1: 1, y1: 0, x2: 0.5, y2: 0.5 },
          { x1: 0.5, y1: 0.5, x2: 0, y2: 1 },
        ],
      };
    case "golden_spiral": {
      const flipX = orient === 1 || orient === 2;
      const flipY = orient === 2 || orient === 3;
      const vx = flipX ? 1 - GOLDEN_RATIO : GOLDEN_RATIO;
      const hy = flipY ? 1 - GOLDEN_RATIO : GOLDEN_RATIO;
      return { vertical: [vx], horizontal: [hy], diagonals: goldenSpiralSegments(orient, 6) };
    }
    case "aspect_ratios":
      return { vertical: [0.1, 0.9], horizontal: [0.1, 0.9], diagonals: [] };
    case "off":
    default:
      return { vertical: [], horizontal: [], diagonals: [] };
  }
}

/** 构图参考线的中文短标签。 */
export function guideLabel(guide: string): string {
  switch (guide) {
    case "rule_of_thirds":
      return "三分法";
    case "grid":
      return "网格";
    case "diagonal":
      return "对角线";
    case "triangle":
      return "黄金三角";
    case "golden_ratio":
      return "黄金比例";
    case "golden_spiral":
      return "黄金螺旋";
    case "aspect_ratios":
      return "画幅";
    case "off":
      return "无参考线";
    default:
      return "参考线";
  }
}
