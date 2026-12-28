// 预览视口状态：缩放、平移与 1:1 开关，由预览视图与键位处理器共用。
// 口径与 pitta-model 的 preview_math 一致：zoom 为相对「适应窗口」的倍率（1 表示适应窗口），
// pan 为相对居中偏移的平移（点）。
import { signal } from "nsh";

/** 缩放下限（相对适应窗口）。 */
export const ZOOM_MIN = 0.1;
/** 缩放上限（相对适应窗口）。 */
export const ZOOM_MAX = 16;
/** 预览舞台四周留白（pt，与 pitta_model::preview_math::preview_fit 一致）。 */
export const PREVIEW_PAD = 16;
/** 工具条一步的缩放倍率。 */
export const ZOOM_STEP = 1.25;
/** 每格滚轮折算的像素（与 preview_math::WHEEL_NOTCH_PX 一致）。 */
export const WHEEL_NOTCH_PX = 150;
/** 滚轮模式（与 nsh WheelEvent.deltaMode 一致）。 */
export type WheelDeltaMode = "lines" | "points";
/** 每次滚轮步进的固定缩放倍率（+20% / -20%）。 */
export const WHEEL_ZOOM_STEP = 1.2;
/** 连续 points 滚轮流累计一档的阈值（与 nsh-core ZOOM_NOTCH 一致）。 */
export const WHEEL_POINTS_STEP_THRESHOLD = 48;
/** 连续 points 滚轮流判定空闲重置的间隔（ms）。 */
export const WHEEL_STREAM_IDLE_MS = 50;
/** 高分辨率 lines 滚轮流判定空闲重置的间隔（ms）。 */
export const WHEEL_LINE_IDLE_MS = 200;

export type Point = { x: number; y: number };
export type Size = { width: number; height: number };

/** 把倍率夹进缩放区间；非有限值回落到 1。 */
export function clampZoom(value: number): number {
  if (!Number.isFinite(value)) return 1;
  return Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, value));
}

/** 滚轮增量（像素）折算的缩放因子：一格 150px = 1.2 倍，零增量为 1。 */
export function wheelZoomFactor(deltaPx: number): number {
  if (!Number.isFinite(deltaPx) || deltaPx === 0) return 1;
  return Math.pow(1.2, deltaPx / WHEEL_NOTCH_PX);
}

/** 固定 20% 滚轮步进器：兼容 lines（离散格与 value120 分数）与 points（触控板流/离散点）。 */
export function createWheelZoomStepper(now: () => number = () => Date.now()) {
  let lineAcc = 0;
  let pointAcc = 0;
  let lastDir = 0;
  let lastLineEventAt = -Infinity;
  let lastPointEventAt = -Infinity;

  return {
    reset() {
      lineAcc = 0;
      pointAcc = 0;
      lastDir = 0;
      lastLineEventAt = -Infinity;
      lastPointEventAt = -Infinity;
    },
    step(deltaY: number, deltaMode?: WheelDeltaMode): number {
      if (!Number.isFinite(deltaY) || deltaY === 0) return 1;
      const signed = -deltaY;
      const dir = signed > 0 ? 1 : -1;
      const factor = dir > 0 ? WHEEL_ZOOM_STEP : 1 / WHEEL_ZOOM_STEP;
      if (dir !== lastDir) {
        lineAcc = 0;
        pointAcc = 0;
        lastDir = dir;
        lastLineEventAt = -Infinity;
        lastPointEventAt = -Infinity;
      }
      const t = now();
      if (deltaMode === "lines") {
        if (t - lastLineEventAt >= WHEEL_LINE_IDLE_MS) lineAcc = 0;
        lastLineEventAt = t;
        if (Math.abs(signed) >= 1) {
          lineAcc = 0;
          return factor;
        }
        lineAcc += signed;
        if (Math.abs(lineAcc) >= 1) {
          lineAcc -= Math.sign(lineAcc);
          return factor;
        }
        return 1;
      }
      const idle = t - lastPointEventAt >= WHEEL_STREAM_IDLE_MS;
      lastPointEventAt = t;
      if (idle) {
        pointAcc = 0;
        return factor;
      }
      pointAcc += signed;
      if (Math.abs(pointAcc) >= WHEEL_POINTS_STEP_THRESHOLD) {
        pointAcc -= Math.sign(pointAcc) * WHEEL_POINTS_STEP_THRESHOLD;
        return factor;
      }
      return 1;
    },
  };
}

/** 适应窗口的绝对缩放系数：扣除四周 PREVIEW_PAD 后等比缩到视口内，小图不放大。 */
export function fitScale(natural: Size, container: Size): number {
  if (!(natural.width > 0 && natural.height > 0 && container.width > 0 && container.height > 0)) return 1;
  const availW = Math.max(1, container.width - PREVIEW_PAD * 2);
  const availH = Math.max(1, container.height - PREVIEW_PAD * 2);
  return Math.min(availW / natural.width, availH / natural.height, 1);
}

/** 单轴平移夹紧：图片不超过视口时不平移；超过时边缘不能进入视口。 */
export function clampPanAxis(disp: number, container: number, pan: number): number {
  if (disp <= container) return 0;
  const center = (container - disp) / 2;
  const lo = container - disp - center;
  const hi = Math.max(-center, lo);
  return Math.min(hi, Math.max(lo, pan));
}

/** 把平移夹在可用范围内：素材像素 × fit × zoom 为显示尺寸。 */
export function clampPan(natural: Size, container: Size, zoom: number, pan: Point): Point {
  const fit = fitScale(natural, container);
  const dispW = natural.width * fit * zoom;
  const dispH = natural.height * fit * zoom;
  return {
    x: clampPanAxis(dispW, container.width, pan.x),
    y: clampPanAxis(dispH, container.height, pan.y),
  };
}

/** 光标锚点缩放后的新 pan：保持光标下的图像点不动（与 preview_math::pan_after_cursor_zoom 同口径）。 */
export function panAfterCursorZoom(oldDisp: Size, newDisp: Size, container: Size, pan: Point, cursor: Point): Point {
  const axis = (oldD: number, newD: number, c: number, p: number, cur: number): number => {
    const oldOrigin = (c - oldD) / 2 + p;
    const ratio = oldD > 0 ? newD / oldD : 1;
    const newOrigin = cur - (cur - oldOrigin) * ratio;
    return newOrigin - (c - newD) / 2;
  };
  return {
    x: axis(oldDisp.width, newDisp.width, container.width, pan.x, cursor.x),
    y: axis(oldDisp.height, newDisp.height, container.height, pan.y, cursor.y),
  };
}

/** 预览视口状态。zoom 为 1 表示适应窗口。 */
export const previewView = {
  zoom: signal(1),
  pan: signal<Point>({ x: 0, y: 0 }),
  oneToOne: signal(false),
  /** 回到适应窗口。 */
  fit() {
    if (this.zoom() !== 1) this.zoom.set(1);
    const curPan = this.pan();
    if (curPan.x !== 0 || curPan.y !== 0) this.pan.set({ x: 0, y: 0 });
    if (this.oneToOne()) this.oneToOne.set(false);
  },
  /** 按倍率缩放一步，结果夹在上下限内；不再 1:1 时清掉 1:1 标志并回中。 */
  zoomBy(factor: number) {
    const prev = this.zoom();
    const next = clampZoom(prev * factor);
    if (next !== prev) this.zoom.set(next);
    if (this.oneToOne()) {
      this.oneToOne.set(false);
      const curPan = this.pan();
      if (curPan.x !== 0 || curPan.y !== 0) this.pan.set({ x: 0, y: 0 });
    }
  },
  /** 以视口内某点为锚点缩放：保持锚点下的图像位置不动，并按新尺寸夹紧平移。 */
  zoomAt(factor: number, cursor: Point, natural: Size, container: Size) {
    const prev = this.zoom();
    const next = clampZoom(prev * factor);
    if (next !== prev) this.zoom.set(next);
    if (this.oneToOne()) this.oneToOne.set(false);
    if (next === prev) return;
    const fit = fitScale(natural, container);
    const oldDisp = { width: natural.width * fit * prev, height: natural.height * fit * prev };
    const newDisp = { width: natural.width * fit * next, height: natural.height * fit * next };
    const prevPan = this.pan();
    const raw = panAfterCursorZoom(oldDisp, newDisp, container, prevPan, cursor);
    const clamped = clampPan(natural, container, next, raw);
    if (clamped.x !== prevPan.x || clamped.y !== prevPan.y) {
      this.pan.set(clamped);
    }
  },
  /** 平移指定增量；素材与视口尺寸已知时按可用范围夹紧（1:1 模式按真实自然像素口径夹紧）。 */
  panBy(dx: number, dy: number, natural?: Size, container?: Size) {
    if (dx === 0 && dy === 0) return;
    const zoom =
      this.oneToOne() && natural != null && container != null
        ? (() => {
            const fit = fitScale(natural, container);
            return fit > 0 ? 1 / fit : 1;
          })()
        : this.zoom();
    const prevPan = this.pan();
    const raw = { x: prevPan.x + dx, y: prevPan.y + dy };
    const next = natural != null && container != null ? clampPan(natural, container, zoom, raw) : raw;
    if (next.x !== prevPan.x || next.y !== prevPan.y) {
      this.pan.set(next);
    }
  },
  /** 切换 1:1：打开时回到原图口径的视口倍率，关闭时回到适应窗口。 */
  toggleOneToOne(natural?: Size, container?: Size) {
    const next = !this.oneToOne();
    this.oneToOne.set(next);
    const curPan = this.pan();
    if (curPan.x !== 0 || curPan.y !== 0) this.pan.set({ x: 0, y: 0 });
    const targetZoom = next
      ? (() => {
          const fit = natural != null && container != null ? fitScale(natural, container) : 1;
          return fit > 0 ? clampZoom(1 / fit) : 1;
        })()
      : 1;
    if (this.zoom() !== targetZoom) this.zoom.set(targetZoom);
  },
  /** 从宿主状态（StateApi.shell()）同步 zoom/pan，避免双源撕裂。 */
  syncFromHost(zoom: number, pan: Point) {
    const nextZoom = clampZoom(zoom);
    if (Math.abs(this.zoom() - nextZoom) > 1e-4) {
      this.zoom.set(nextZoom);
    }
    const curPan = this.pan();
    const px = Number.isFinite(pan.x) ? pan.x : 0;
    const py = Number.isFinite(pan.y) ? pan.y : 0;
    if (Math.abs(curPan.x - px) > 0.25 || Math.abs(curPan.y - py) > 0.25) {
      this.pan.set({ x: px, y: py });
    }
  },
  /** 主体居中：根据主体归一化框居中并适度放大。 */
  centerSubject(
    bbox?: { x1: number; y1: number; x2: number; y2: number } | null,
    natural?: Size,
    container?: Size,
  ) {
    if (bbox == null || natural == null || container == null) return;
    if (!(natural.width > 0 && natural.height > 0 && container.width > 0 && container.height > 0)) return;
    const bw = Math.max(0.05, bbox.x2 - bbox.x1);
    const bh = Math.max(0.05, bbox.y2 - bbox.y1);
    const targetZoom = clampZoom(Math.min(4, 0.55 / Math.max(bw, bh)));
    const cx = (bbox.x1 + bbox.x2) / 2;
    const cy = (bbox.y1 + bbox.y2) / 2;
    const fit = fitScale(natural, container);
    const dispW = natural.width * fit * targetZoom;
    const dispH = natural.height * fit * targetZoom;
    const rawPan = {
      x: (0.5 - cx) * dispW,
      y: (0.5 - cy) * dispH,
    };
    const clamped = clampPan(natural, container, targetZoom, rawPan);
    this.oneToOne.set(false);
    this.zoom.set(targetZoom);
    this.pan.set(clamped);
  },
};

export type PreviewViewState = typeof previewView;