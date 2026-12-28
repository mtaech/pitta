// 1:1 审焦导航缩略图（Navigator Minimap）纯几何函数：
// 口径严格对齐 Rust 侧 `pitta_model::preview_math::{should_show_minimap, minimap_geometry, minimap_click_to_pan}`。
import { clampPanAxis, type Point, type Size } from "./previewState";

/** 导航缩略图外框默认尺寸（pt）：宽 136 × 高 96。 */
export const MINIMAP_W = 136;
export const MINIMAP_H = 96;
/** 导航缩略图内边距（pt）。 */
export const MINIMAP_PAD = 4;
/** 触发导航缩略图显示的最小相对缩放倍率。 */
export const MINIMAP_ZOOM_THRESHOLD = 1.05;
/** 窄视口避让底部 HUD 的宽度阈值（pt）：1366 宽屏双栏同时展开时预览画布约 766pt，960pt 以下统一抬高避让工具条。 */
export const MINIMAP_NARROW_VIEWPORT_WIDTH = 960;

const OVERFLOW_EPS = 0.5;

export type MinimapRect = {
  x: number;
  y: number;
  width: number;
  height: number;
};

export type MinimapGeometry = {
  /** 按图片长宽比 fit 居中的缩略图绘制框（相对内框左上角）。 */
  thumbRect: MinimapRect;
  /** 当前可视视口对应的指示矩形（严格钳制在 thumbRect 内）。 */
  viewportRect: MinimapRect;
};

function clamp(v: number, lo: number, hi: number): number {
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

function clamp01(v: number): number {
  return clamp(v, 0, 1);
}

/** 将 zoom（含 0 表示 1:1 哨兵）折算为相对适应窗口的有效倍率。 */
export function effectivePreviewZoom(previewZoom: number, fit: number): number {
  if (previewZoom === 0) {
    return fit > 0 ? 1 / fit : 1;
  }
  return previewZoom;
}

/** 当前缩放与视口下是否应当展示 1:1 导航缩略图（放大 > 1.05× 且确实溢出视口）。 */
export function shouldShowMinimap(
  previewZoom: number,
  fit: number,
  disp: Size,
  container: Size,
): boolean {
  if (
    !Number.isFinite(previewZoom) ||
    !Number.isFinite(fit) ||
    !Number.isFinite(disp.width) ||
    !Number.isFinite(disp.height) ||
    !Number.isFinite(container.width) ||
    !Number.isFinite(container.height) ||
    container.width <= 0 ||
    container.height <= 0
  ) {
    return false;
  }
  return (
    effectivePreviewZoom(previewZoom, fit) > MINIMAP_ZOOM_THRESHOLD &&
    (disp.width > container.width + OVERFLOW_EPS || disp.height > container.height + OVERFLOW_EPS)
  );
}

/** 计算导航缩略图内「缩略图绘制框」与「当前可视视口指示框」的几何坐标。 */
export function minimapGeometry(
  disp: Size,
  container: Size,
  pan: Point,
  boxSize: Size = { width: MINIMAP_W - MINIMAP_PAD * 2, height: MINIMAP_H - MINIMAP_PAD * 2 },
): MinimapGeometry | null {
  if (
    !Number.isFinite(disp.width) ||
    !Number.isFinite(disp.height) ||
    !Number.isFinite(container.width) ||
    !Number.isFinite(container.height) ||
    !Number.isFinite(boxSize.width) ||
    !Number.isFinite(boxSize.height) ||
    disp.width <= 0 ||
    disp.height <= 0 ||
    container.width <= 0 ||
    container.height <= 0 ||
    boxSize.width <= 0 ||
    boxSize.height <= 0
  ) {
    return null;
  }

  const scale = Math.min(boxSize.width / disp.width, boxSize.height / disp.height);
  const tw = Math.max(1, disp.width * scale);
  const th = Math.max(1, disp.height * scale);
  const tx = (boxSize.width - tw) / 2;
  const ty = (boxSize.height - th) / 2;

  const panX = clampPanAxis(disp.width, container.width, Number.isFinite(pan.x) ? pan.x : 0);
  const panY = clampPanAxis(disp.height, container.height, Number.isFinite(pan.y) ? pan.y : 0);
  const offsetX = (container.width - disp.width) / 2 + panX;
  const offsetY = (container.height - disp.height) / 2 + panY;

  const u1 = clamp01(-offsetX / disp.width);
  const u2 = clamp01((container.width - offsetX) / disp.width);
  const v1 = clamp01(-offsetY / disp.height);
  const v2 = clamp01((container.height - offsetY) / disp.height);

  const minVpW = Math.min(tw, 6);
  const minVpH = Math.min(th, 6);
  const vw = clamp((u2 - u1) * tw, minVpW, Math.max(tw, minVpW));
  const vh = clamp((v2 - v1) * th, minVpH, Math.max(th, minVpH));
  const maxVx = tx + Math.max(0, tw - vw);
  const maxVy = ty + Math.max(0, th - vh);
  const vx = clamp(tx + u1 * tw, tx, maxVx);
  const vy = clamp(ty + v1 * th, ty, maxVy);

  return {
    thumbRect: { x: tx, y: ty, width: tw, height: th },
    viewportRect: { x: vx, y: vy, width: vw, height: vh },
  };
}

/** 导航缩略图点击/拖拽局部坐标 → 主视口平移 pan（居中落点并钳制边界）。 */
export function minimapClickToPan(
  clickLocal: Point,
  geom: MinimapGeometry,
  disp: Size,
  container: Size,
): Point {
  const { x: tx, y: ty, width: tw, height: th } = geom.thumbRect;
  if (!(tw > 0 && th > 0)) return { x: 0, y: 0 };
  const u = clamp01((clickLocal.x - tx) / tw);
  const v = clamp01((clickLocal.y - ty) / th);
  const rawPanX = (0.5 - u) * disp.width;
  const rawPanY = (0.5 - v) * disp.height;
  return {
    x: clampPanAxis(disp.width, container.width, rawPanX),
    y: clampPanAxis(disp.height, container.height, rawPanY),
  };
}

/** 计算导航缩略图右下角展示的真实缩放百分比。 */
export function minimapZoomPercent(
  previewZoom: number,
  oneToOne: boolean,
  disp: Size,
  natural: Size,
): number {
  if (oneToOne || previewZoom === 0) return 100;
  if (natural.width > 0 && disp.width > 0) {
    return Math.max(1, Math.round((disp.width / natural.width) * 100));
  }
  return Math.max(1, Math.round(previewZoom * 100));
}
