// 足迹地图视图：基于离线 DataV SVG 矢量数据，经原生 <Canvas> 绘制全国 -> 省 -> 市 -> 县/区三级
// 级联可点击地图，支持图四色着色与本地磁盘缓存的道路/地形 XYZ 瓦片图层。
// 停靠区会缓存面板内容，props.snapshot 不随状态刷新：复用共享状态总线按域驱动，无轮询定时器。
import { Canvas, computed, effect, Path2D, Scroll, signal, Text, token, View } from "nsh";
import type { CanvasRenderingContext2D, CanvasSize } from "nsh";
import { FileDialog } from "nsh/desktop";
import { Input } from "nsh-longbridge";
import { StateApi } from "pitta-native";
import { Badge, Button, EmptyState } from "../../kit";
import { cardShadow, HAIRLINE, RADIUS, TEXT } from "../../kit/tokens";
import { OptionChips } from "../dialogs/common";
import { fileUriToPath } from "../pathUtils";
import { getBuiltinHostApi } from "../plugins/hostApi";
import {
  batchAssignLocation,
  importGpxTrack,
  type BatchAssignLocationScope,
  type Snapshot,
} from "../state";
import { subscribeStateBus } from "../stateBus";
import { cardSurface, textStyle } from "../style";
import { dispatchState } from "../zones/commands";

/** 单个足迹聚合点位（含可选地点名与物种列表）。 */
export type FootprintPoint = {
  lat: number;
  lng: number;
  count: number;
  locationName?: string | null;
  species?: string[];
};

/** StateApi.footprint() 规范化后的返回结构。 */
export type FootprintData = { total: number; points: FootprintPoint[] };

/** 计算到画布坐标系后的点位：左上角 (x, y) 与边长 size。 */
export type PlottedPoint = FootprintPoint & { x: number; y: number; size: number };

/** 等比 Web Mercator 投影参数（与 `fetch-datav-svgs.py` 输出一致）。 */
export type MercatorParams = { scale: number; tx: number; ty: number };

/** 行政区地理包围盒。 */
export type MapBounds = { lngMin: number; lngMax: number; latMin: number; latMax: number };

/** 面包屑祖先节点。 */
export type MapAncestor = { adcode: string; name: string; level: string };

/** 底图图层模式：四色矢量 / 道路区块 / 地形地貌。 */
export type MapLayerMode = "fourcolor" | "road" | "terrain";

/** 可见 XYZ 瓦片在 SVG 坐标系中的放置矩形。 */
export type TilePlacement = {
  z: number;
  x: number;
  y: number;
  sx: number;
  sy: number;
  sw: number;
  sh: number;
};

/** 单个行政区矢量多边形数据。 */
export type MapRegionFeature = {
  adcode: string;
  name: string;
  level: string;
  hasMap: boolean;
  colorIndex: number;
  center?: [number, number] | null;
  labelPos: [number, number];
  bbox: [number, number, number, number];
  d: string;
};

/** 非交互边界线（如南海十段线）。 */
export type MapBorderFeature = { adcode: string; d: string };

/** `StateApi.mapRegion(adcode)` 返回的完整行政区矢量地图数据。 */
export type MapRegionData = {
  adcode: string;
  name: string;
  level: string;
  parent: string | null;
  ancestors: MapAncestor[];
  width: number;
  height: number;
  mercator: MercatorParams;
  bounds: MapBounds;
  center: [number, number] | null;
  regions: MapRegionFeature[];
  borders: MapBorderFeature[];
};

/** 矢量视口变换结果。 */
export type VectorViewport = {
  x: number;
  y: number;
  width: number;
  height: number;
  scale: number;
};

/** 预解析后的区域（含多边形环与可选原生 Path2D 缓存）。 */
export type ParsedRegion = MapRegionFeature & {
  rings: number[][];
  bboxArea: number;
  path2d: Path2D | null;
};

type ParsedBorder = MapBorderFeature & {
  rings: number[][];
  path2d: Path2D | null;
};

type ParsedMapRegion = MapRegionData & {
  parsedRegions: ParsedRegion[];
  parsedBorders: ParsedBorder[];
  unionRings: number[][];
  unionPath2d: Path2D | null;
};

const EMPTY_FOOTPRINT: FootprintData = { total: 0, points: [] };

/** onLayout 尚未触发时的兜底画布尺寸。 */
const FALLBACK_CANVAS = { width: 320, height: 220 };

const DEFAULT_ADCODE = "100000";
const DOT_MIN_SIZE = 10;
const DOT_MAX_SIZE = 20;
const DOT_HIT_MIN_SIZE = 24;
const MAP_ZOOM_MIN = 1;
const MAP_ZOOM_MAX = 8;
const MAP_ZOOM_STEP = 0.5;
const MAP_PAN_STEP = 48;

/** 旧版 588x347 投影常量，保留以兼容既有单测导出。 */
const CHINA_MAP_IMG_W = 588;
const CHINA_MAP_IMG_H = 347;
const CHINA_MAP_CONTENT_X0 = 124 / CHINA_MAP_IMG_W;
const CHINA_MAP_CONTENT_X1 = 463 / CHINA_MAP_IMG_W;
const CHINA_MAP_CONTENT_Y0 = 7 / CHINA_MAP_IMG_H;
const CHINA_MAP_CONTENT_Y1 = 338 / CHINA_MAP_IMG_H;
const CHINA_LNG_MIN = 73.5;
const CHINA_LNG_MAX = 135.1;
const CHINA_LAT_MIN = 3.8;
const CHINA_LAT_MAX = 53.6;

/** 测试注入数据：设置后视图不再读取 StateApi.footprint()。 */
const footprintOverride = signal<FootprintData | null>(null);

/** 按 adcode 缓存解析后的环与 Path2D 实例。 */
const parsedRegionCache = new Map<string, ParsedMapRegion>();

/** 按 `${layer}/${z}/${x}/${y}` 缓存已拉取的本地瓦片路径。 */
const tileCache = new Map<string, string | "loading" | "failed">();
const tileVersion = signal(0);

/** 测试用：注入固定足迹数据；传 null 恢复读取真实接口。 */
export function setFootprintForTest(data: FootprintData | null): void {
  footprintOverride.set(data);
}

/** 规范化 StateApi.footprint() 返回值：跳过非法坐标，按数量降序排列。 */
export function normalizeFootprint(raw: unknown): FootprintData {
  if (raw == null || typeof raw !== "object") return EMPTY_FOOTPRINT;
  const obj = raw as { total?: unknown; points?: unknown };
  const rawList = Array.isArray(obj.points) ? obj.points : [];
  const points: FootprintPoint[] = [];
  let sumCount = 0;
  for (const row of rawList) {
    if (row == null || typeof row !== "object") continue;
    const item = row as {
      lat?: unknown;
      lng?: unknown;
      count?: unknown;
      locationName?: unknown;
      species?: unknown;
    };
    if (typeof item.lat !== "number" || typeof item.lng !== "number") continue;
    if (!Number.isFinite(item.lat) || !Number.isFinite(item.lng)) continue;
    if (item.lat < -90 || item.lat > 90 || item.lng < -180 || item.lng > 180) continue;
    const count =
      typeof item.count === "number" && Number.isFinite(item.count) && item.count >= 0
        ? Math.floor(item.count)
        : 0;
    sumCount += count;
    const point: FootprintPoint = { lat: item.lat, lng: item.lng, count };
    if (typeof item.locationName === "string" && item.locationName.trim().length > 0) {
      point.locationName = item.locationName.trim();
    }
    if (Array.isArray(item.species)) {
      const species = item.species
        .filter((s): s is string => typeof s === "string" && s.trim().length > 0)
        .map((s) => s.trim());
      if (species.length > 0) point.species = species;
    }
    points.push(point);
  }
  points.sort((a, b) => b.count - a.count || a.lat - b.lat || a.lng - b.lng);
  const total =
    typeof obj.total === "number" && Number.isFinite(obj.total) && obj.total >= 0
      ? Math.floor(obj.total)
      : sumCount;
  return { total, points };
}

/**
 * 把经纬度点位映射到指定画布宽高（内留 padding），保证无 NaN / Infinity 且全部落在边界内。
 * 0 点返回空数组；1 点或重合点居中显示。
 */
export function layoutFootprintPoints(
  points: FootprintPoint[],
  width: number,
  height: number,
  padding = 20,
): PlottedPoint[] {
  if (points.length === 0) return [];
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return [];

  const valid = points.filter(
    (p) => Number.isFinite(p.lat) && Number.isFinite(p.lng) && p.lat >= -90 && p.lat <= 90 && p.lng >= -180 && p.lng <= 180,
  );
  if (valid.length === 0) return [];

  const pad = Math.max(0, Math.min(Number.isFinite(padding) ? padding : 0, Math.min(width, height) / 2));
  const innerW = Math.max(0, width - pad * 2);
  const innerH = Math.max(0, height - pad * 2);

  let minLat = valid[0].lat;
  let maxLat = valid[0].lat;
  let minLng = valid[0].lng;
  let maxLng = valid[0].lng;
  let maxCount = Math.max(0, Number.isFinite(valid[0].count) ? valid[0].count : 0);

  for (let i = 1; i < valid.length; i++) {
    const p = valid[i];
    if (p.lat < minLat) minLat = p.lat;
    if (p.lat > maxLat) maxLat = p.lat;
    if (p.lng < minLng) minLng = p.lng;
    if (p.lng > maxLng) maxLng = p.lng;
    const c = Number.isFinite(p.count) && p.count > 0 ? p.count : 0;
    if (c > maxCount) maxCount = c;
  }

  const latSpan = maxLat - minLat;
  const lngSpan = maxLng - minLng;
  const maxDotAllowed = Math.max(2, Math.floor(Math.min(width, height)));

  return valid.map((p) => {
    const count = Number.isFinite(p.count) && p.count > 0 ? p.count : 0;
    const nx = lngSpan > 0 ? (p.lng - minLng) / lngSpan : 0.5;
    const ny = latSpan > 0 ? (maxLat - p.lat) / latSpan : 0.5;
    const ratio = maxCount > 1 ? Math.min(1, Math.max(0, (count - 1) / (maxCount - 1))) : 0;
    const rawSize = Math.round(6 + ratio * (16 - 6));
    const size = Math.min(rawSize, maxDotAllowed);
    const cx = pad + nx * innerW;
    const cy = pad + ny * innerH;
    const maxX = Math.max(0, width - size);
    const maxY = Math.max(0, height - size);
    const x = Math.min(Math.max(0, cx - size / 2), maxX);
    const y = Math.min(Math.max(0, cy - size / 2), maxY);
    const plotted: PlottedPoint = { lat: p.lat, lng: p.lng, count, x, y, size };
    if (p.locationName) plotted.locationName = p.locationName;
    if (p.species) plotted.species = p.species;
    return plotted;
  });
}

/** 计算等比容纳的中国底图在画布内的显示矩形（含缩放与平移）。 */
export function computeChinaMapRect(
  canvasW: number,
  canvasH: number,
  zoom: number,
  panX: number,
  panY: number,
): { x: number; y: number; width: number; height: number } {
  if (!(canvasW > 0 && canvasH > 0)) return { x: 0, y: 0, width: 0, height: 0 };
  const aspect = CHINA_MAP_IMG_W / CHINA_MAP_IMG_H;
  const baseW = canvasW / canvasH > aspect ? canvasH * aspect : canvasW;
  const baseH = baseW / aspect;
  const safeZoom = Math.min(MAP_ZOOM_MAX, Math.max(MAP_ZOOM_MIN, Number.isFinite(zoom) ? zoom : 1));
  const width = baseW * safeZoom;
  const height = baseH * safeZoom;
  return {
    x: (canvasW - width) / 2 + (Number.isFinite(panX) ? panX : 0),
    y: (canvasH - height) / 2 + (Number.isFinite(panY) ? panY : 0),
    width,
    height,
  };
}

/** 判断经纬度是否落在中国离线底图有效投影范围内（避免境外坐标钳制到边界）。 */
export function isWithinChinaBounds(lat: number, lng: number): boolean {
  return (
    Number.isFinite(lat) &&
    Number.isFinite(lng) &&
    lng >= CHINA_LNG_MIN &&
    lng <= CHINA_LNG_MAX &&
    lat >= CHINA_LAT_MIN &&
    lat <= CHINA_LAT_MAX
  );
}

/** 把中国范围内的点位投影到离线中国底图的显示矩形中（兼容旧单测导出）。 */
export function layoutChinaPoints(
  points: FootprintPoint[],
  canvasW: number,
  canvasH: number,
  zoom: number,
  panX: number,
  panY: number,
): PlottedPoint[] {
  if (points.length === 0 || !(canvasW > 0 && canvasH > 0)) return [];
  const inBounds = points.filter((p) => isWithinChinaBounds(p.lat, p.lng));
  if (inBounds.length === 0) return [];
  const mapRect = computeChinaMapRect(canvasW, canvasH, zoom, panX, panY);
  let maxCount = 0;
  for (const p of inBounds) {
    if (Number.isFinite(p.count) && p.count > maxCount) maxCount = p.count;
  }
  const contentX0 = mapRect.x + CHINA_MAP_CONTENT_X0 * mapRect.width;
  const contentW = (CHINA_MAP_CONTENT_X1 - CHINA_MAP_CONTENT_X0) * mapRect.width;
  const contentY0 = mapRect.y + CHINA_MAP_CONTENT_Y0 * mapRect.height;
  const contentH = (CHINA_MAP_CONTENT_Y1 - CHINA_MAP_CONTENT_Y0) * mapRect.height;

  return inBounds.map((p) => {
    const u = (p.lng - CHINA_LNG_MIN) / (CHINA_LNG_MAX - CHINA_LNG_MIN);
    const v = (CHINA_LAT_MAX - p.lat) / (CHINA_LAT_MAX - CHINA_LAT_MIN);
    const count = Number.isFinite(p.count) && p.count > 0 ? p.count : 0;
    const ratio = maxCount > 1 ? Math.min(1, Math.max(0, (count - 1) / (maxCount - 1))) : 0;
    const size = Math.round(8 + ratio * (18 - 8));
    const cx = contentX0 + u * contentW;
    const cy = contentY0 + v * contentH;
    const plotted: PlottedPoint = { lat: p.lat, lng: p.lng, count, x: cx - size / 2, y: cy - size / 2, size };
    if (p.locationName) plotted.locationName = p.locationName;
    if (p.species) plotted.species = p.species;
    return plotted;
  });
}

/** 将经纬度按各向同性 Web Mercator 参数投影到 SVG 坐标空间。 */
export function projectMercatorToSvg(
  lat: number,
  lng: number,
  mercator: MercatorParams,
): { x: number; y: number } | null {
  if (!Number.isFinite(lat) || !Number.isFinite(lng)) return null;
  if (!Number.isFinite(mercator.scale) || !Number.isFinite(mercator.tx) || !Number.isFinite(mercator.ty)) {
    return null;
  }
  const mx = (lng * Math.PI) / 180;
  const latC = Math.max(-85, Math.min(85, lat));
  const my = Math.log(Math.tan(Math.PI / 4 + (latC * Math.PI) / 360));
  return {
    x: mx * mercator.scale + mercator.tx,
    y: mercator.ty - my * mercator.scale,
  };
}

/** 将 SVG 坐标空间的点反投影回经纬度（与 projectMercatorToSvg 互逆）。 */
export function unprojectSvgToMercator(
  svgX: number,
  svgY: number,
  mercator: MercatorParams,
): { lat: number; lng: number } | null {
  if (!Number.isFinite(svgX) || !Number.isFinite(svgY)) return null;
  if (
    !Number.isFinite(mercator.scale) ||
    mercator.scale <= 0 ||
    !Number.isFinite(mercator.tx) ||
    !Number.isFinite(mercator.ty)
  ) {
    return null;
  }
  const mx = (svgX - mercator.tx) / mercator.scale;
  const my = (mercator.ty - svgY) / mercator.scale;
  const lng = (mx * 180) / Math.PI;
  const lat = ((Math.atan(Math.exp(my)) - Math.PI / 4) * 360) / Math.PI;
  if (!Number.isFinite(lat) || !Number.isFinite(lng) || lat < -90 || lat > 90 || lng < -180 || lng > 180) {
    return null;
  }
  return { lat, lng };
}

/** 计算矢量地图等比适配画布后的视口矩形与统一缩放比。 */
export function computeVectorViewport(
  canvasW: number,
  canvasH: number,
  svgW: number,
  svgH: number,
  zoom: number,
  panX: number,
  panY: number,
): VectorViewport {
  if (!(canvasW > 0 && canvasH > 0 && svgW > 0 && svgH > 0)) {
    return { x: 0, y: 0, width: 0, height: 0, scale: 1 };
  }
  const aspect = svgW / svgH;
  const baseW = canvasW / canvasH > aspect ? canvasH * aspect : canvasW;
  const baseH = baseW / aspect;
  const safeZoom = Math.min(MAP_ZOOM_MAX, Math.max(MAP_ZOOM_MIN, Number.isFinite(zoom) ? zoom : 1));
  const width = baseW * safeZoom;
  const height = baseH * safeZoom;
  return {
    x: (canvasW - width) / 2 + (Number.isFinite(panX) ? panX : 0),
    y: (canvasH - height) / 2 + (Number.isFinite(panY) ? panY : 0),
    width,
    height,
    scale: width / svgW,
  };
}

/** 计算当前视口下需要显示的 XYZ 瓦片网格及 SVG 空间放置矩形（总量上限 36）。 */
export function computeVisibleTiles(
  region: MapRegionData,
  vp: VectorViewport,
  canvasW: number,
  canvasH: number,
  layer: MapLayerMode,
): TilePlacement[] {
  if (layer === "fourcolor") return [];
  if (!(vp.scale > 0 && canvasW > 0 && canvasH > 0 && region.mercator.scale > 0)) return [];
  const maxZ = layer === "road" ? 15 : 13;
  const minZ = 3;
  const rawZ = Math.round(Math.log2((2 * Math.PI * region.mercator.scale * vp.scale) / 256));
  let z = Math.min(maxZ, Math.max(minZ, Number.isFinite(rawZ) ? rawZ : minZ));

  const svgLeft = Math.max(0, (0 - vp.x) / vp.scale);
  const svgTop = Math.max(0, (0 - vp.y) / vp.scale);
  const svgRight = Math.min(region.width, (canvasW - vp.x) / vp.scale);
  const svgBottom = Math.min(region.height, (canvasH - vp.y) / vp.scale);
  if (!(svgRight > svgLeft && svgBottom > svgTop)) return [];

  const { scale, tx, ty } = region.mercator;
  const mxMin = (svgLeft - tx) / scale;
  const mxMax = (svgRight - tx) / scale;
  const myMax = (ty - svgTop) / scale;
  const myMin = (ty - svgBottom) / scale;

  const toRange = (curZ: number) => {
    const n = 2 ** curZ;
    const x0 = Math.max(0, Math.min(n - 1, Math.floor(((mxMin + Math.PI) / (2 * Math.PI)) * n)));
    const x1 = Math.max(0, Math.min(n - 1, Math.floor(((mxMax + Math.PI) / (2 * Math.PI)) * n)));
    const y0 = Math.max(0, Math.min(n - 1, Math.floor(((Math.PI - myMax) / (2 * Math.PI)) * n)));
    const y1 = Math.max(0, Math.min(n - 1, Math.floor(((Math.PI - myMin) / (2 * Math.PI)) * n)));
    return { n, x0, x1, y0, y1, count: (x1 - x0 + 1) * (y1 - y0 + 1) };
  };

  let r = toRange(z);
  while (r.count > 36 && z > minZ) {
    z -= 1;
    r = toRange(z);
  }
  const out: TilePlacement[] = [];
  for (let tyIdx = r.y0; tyIdx <= r.y1; tyIdx++) {
    const myTop = Math.PI - (2 * Math.PI * tyIdx) / r.n;
    const myBot = Math.PI - (2 * Math.PI * (tyIdx + 1)) / r.n;
    const sy = ty - myTop * scale;
    const sh = (myTop - myBot) * scale;
    for (let txIdx = r.x0; txIdx <= r.x1; txIdx++) {
      const mx0 = -Math.PI + (2 * Math.PI * txIdx) / r.n;
      const mx1 = -Math.PI + (2 * Math.PI * (txIdx + 1)) / r.n;
      const sx = mx0 * scale + tx;
      const sw = (mx1 - mx0) * scale;
      out.push({ z, x: txIdx, y: tyIdx, sx, sy, sw, sh });
    }
  }
  return out;
}

/** 将 `M...L...Z` 形式的 SVG path d 字符串解析为扁平坐标环列表 `[x0, y0, x1, y1, ...]`。 */
export function parseSvgPathRings(d: string): number[][] {
  if (!d) return [];
  const rings: number[][] = [];
  const segments = d.split("M");
  for (let i = 1; i < segments.length; i++) {
    const seg = segments[i].replace(/Z/gi, " ");
    const matches = seg.match(/-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g);
    if (!matches || matches.length < 4) continue;
    const nums: number[] = [];
    const pairCount = Math.floor(matches.length / 2) * 2;
    for (let j = 0; j < pairCount; j++) {
      const n = Number(matches[j]);
      if (Number.isFinite(n)) nums.push(n);
    }
    if (nums.length >= 4) rings.push(nums);
  }
  return rings;
}

/** 使用 even-odd 射线法判断 SVG 坐标 `(x, y)` 是否位于多边形环集合内部。 */
export function pointInSvgRings(
  x: number,
  y: number,
  rings: number[][],
  bbox?: [number, number, number, number],
): boolean {
  if (!Number.isFinite(x) || !Number.isFinite(y) || rings.length === 0) return false;
  if (bbox != null) {
    if (x < bbox[0] || x > bbox[2] || y < bbox[1] || y > bbox[3]) return false;
  }
  let inside = false;
  for (let r = 0; r < rings.length; r++) {
    const ring = rings[r];
    const len = ring.length;
    if (len < 6) continue;
    let j = len - 2;
    for (let i = 0; i < len; i += 2) {
      const xi = ring[i];
      const yi = ring[i + 1];
      const xj = ring[j];
      const yj = ring[j + 1];
      const intersects = yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi;
      if (intersects) inside = !inside;
      j = i;
    }
  }
  return inside;
}

/** 命中测试：在 SVG 坐标处查找命中的行政区，嵌套飞地（如河北内的北京/天津）优先取包围盒面积最小者。 */
export function hitTestRegion(
  svgX: number,
  svgY: number,
  regions: ParsedRegion[],
): ParsedRegion | null {
  let best: ParsedRegion | null = null;
  for (let i = 0; i < regions.length; i++) {
    const r = regions[i];
    if (pointInSvgRings(svgX, svgY, r.rings, r.bbox)) {
      if (best == null || r.bboxArea < best.bboxArea) {
        best = r;
      }
    }
  }
  return best;
}

/** 将足迹点位投影到当前矢量行政区视口坐标中。 */
export function layoutRegionPoints(
  points: FootprintPoint[],
  region: MapRegionData,
  canvasW: number,
  canvasH: number,
  zoom: number,
  panX: number,
  panY: number,
): PlottedPoint[] {
  if (points.length === 0 || !(canvasW > 0 && canvasH > 0)) return [];
  const vp = computeVectorViewport(canvasW, canvasH, region.width, region.height, zoom, panX, panY);
  const projected: { point: FootprintPoint; sx: number; sy: number }[] = [];
  let maxCount = 0;
  for (const p of points) {
    if (region.adcode === DEFAULT_ADCODE && !isWithinChinaBounds(p.lat, p.lng)) continue;
    const svgPt = projectMercatorToSvg(p.lat, p.lng, region.mercator);
    if (svgPt == null) continue;
    if (region.adcode !== DEFAULT_ADCODE) {
      if (svgPt.x < -24 || svgPt.x > region.width + 24 || svgPt.y < -24 || svgPt.y > region.height + 24) {
        continue;
      }
    }
    if (Number.isFinite(p.count) && p.count > maxCount) maxCount = p.count;
    projected.push({ point: p, sx: svgPt.x, sy: svgPt.y });
  }
  return projected.map(({ point: p, sx, sy }) => {
    const count = Number.isFinite(p.count) && p.count > 0 ? p.count : 0;
    const ratio = maxCount > 1 ? Math.min(1, Math.max(0, (count - 1) / (maxCount - 1))) : 0;
    const size = Math.round(DOT_MIN_SIZE + ratio * (DOT_MAX_SIZE - DOT_MIN_SIZE));
    const cx = vp.x + sx * vp.scale;
    const cy = vp.y + sy * vp.scale;
    const plotted: PlottedPoint = {
      lat: p.lat,
      lng: p.lng,
      count,
      x: cx - size / 2,
      y: cy - size / 2,
      size,
    };
    if (p.locationName) plotted.locationName = p.locationName;
    if (p.species) plotted.species = p.species;
    return plotted;
  });
}

function buildPath2D(d: string): Path2D | null {
  try {
    if (typeof Path2D !== "function") return null;
    return new Path2D(d);
  } catch {
    return null;
  }
}

function parseMapRegionData(raw: unknown): ParsedMapRegion | null {
  if (raw == null || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (obj.ok !== true) return null;
  const adcode = typeof obj.adcode === "string" ? obj.adcode : "";
  if (!adcode) return null;
  const width = typeof obj.width === "number" && obj.width > 0 ? obj.width : 800;
  const height = typeof obj.height === "number" && obj.height > 0 ? obj.height : 600;
  const mRaw = (obj.mercator ?? {}) as Record<string, unknown>;
  const mercator: MercatorParams = {
    scale: typeof mRaw.scale === "number" ? mRaw.scale : 1,
    tx: typeof mRaw.tx === "number" ? mRaw.tx : 0,
    ty: typeof mRaw.ty === "number" ? mRaw.ty : 0,
  };
  const bRaw = (obj.bounds ?? {}) as Record<string, unknown>;
  const bounds: MapBounds = {
    lngMin: typeof bRaw.lngMin === "number" ? bRaw.lngMin : CHINA_LNG_MIN,
    lngMax: typeof bRaw.lngMax === "number" ? bRaw.lngMax : CHINA_LNG_MAX,
    latMin: typeof bRaw.latMin === "number" ? bRaw.latMin : CHINA_LAT_MIN,
    latMax: typeof bRaw.latMax === "number" ? bRaw.latMax : CHINA_LAT_MAX,
  };
  const ancestors: MapAncestor[] = [];
  if (Array.isArray(obj.ancestors)) {
    for (const a of obj.ancestors) {
      if (a != null && typeof a === "object") {
        const ao = a as Record<string, unknown>;
        if (typeof ao.adcode === "string" && typeof ao.name === "string") {
          ancestors.push({
            adcode: ao.adcode,
            name: ao.name,
            level: typeof ao.level === "string" ? ao.level : "",
          });
        }
      }
    }
  }
  const parsedRegions: ParsedRegion[] = [];
  const unionParts: string[] = [];
  const unionRings: number[][] = [];
  const rawRegions = Array.isArray(obj.regions) ? obj.regions : [];
  for (let idx = 0; idx < rawRegions.length; idx++) {
    const r = rawRegions[idx];
    if (r == null || typeof r !== "object") continue;
    const ro = r as Record<string, unknown>;
    const d = typeof ro.d === "string" ? ro.d : "";
    if (!d) continue;
    const bb = Array.isArray(ro.bbox) && ro.bbox.length >= 4
      ? [Number(ro.bbox[0]), Number(ro.bbox[1]), Number(ro.bbox[2]), Number(ro.bbox[3])] as [number, number, number, number]
      : [0, 0, width, height] as [number, number, number, number];
    const lp = Array.isArray(ro.labelPos) && ro.labelPos.length >= 2
      ? [Number(ro.labelPos[0]), Number(ro.labelPos[1])] as [number, number]
      : [(bb[0] + bb[2]) / 2, (bb[1] + bb[3]) / 2] as [number, number];
    const center = Array.isArray(ro.center) && ro.center.length >= 2
      ? [Number(ro.center[0]), Number(ro.center[1])] as [number, number]
      : null;
    const bboxArea = Math.max(0, bb[2] - bb[0]) * Math.max(0, bb[3] - bb[1]);
    const colorIndex =
      typeof ro.colorIndex === "number" && Number.isFinite(ro.colorIndex)
        ? Math.abs(Math.floor(ro.colorIndex)) % 4
        : idx % 4;
    const rings = parseSvgPathRings(d);
    unionParts.push(d);
    for (let k = 0; k < rings.length; k++) unionRings.push(rings[k]);
    parsedRegions.push({
      adcode: typeof ro.adcode === "string" ? ro.adcode : "",
      name: typeof ro.name === "string" ? ro.name : "",
      level: typeof ro.level === "string" ? ro.level : "",
      hasMap: ro.hasMap === true,
      colorIndex,
      center,
      labelPos: lp,
      bbox: bb,
      d,
      rings,
      bboxArea,
      path2d: buildPath2D(d),
    });
  }
  const parsedBorders: ParsedBorder[] = [];
  const rawBorders = Array.isArray(obj.borders) ? obj.borders : [];
  for (const b of rawBorders) {
    if (b == null || typeof b !== "object") continue;
    const bo = b as Record<string, unknown>;
    const d = typeof bo.d === "string" ? bo.d : "";
    if (!d) continue;
    parsedBorders.push({
      adcode: typeof bo.adcode === "string" ? bo.adcode : "",
      d,
      rings: parseSvgPathRings(d),
      path2d: buildPath2D(d),
    });
  }
  const center = Array.isArray(obj.center) && obj.center.length >= 2
    ? [Number(obj.center[0]), Number(obj.center[1])] as [number, number]
    : null;
  const unionPath2d = unionParts.length > 0 ? buildPath2D(unionParts.join(" ")) : null;
  return {
    adcode,
    name: typeof obj.name === "string" ? obj.name : adcode,
    level: typeof obj.level === "string" ? obj.level : "",
    parent: typeof obj.parent === "string" ? obj.parent : null,
    ancestors,
    width,
    height,
    mercator,
    bounds,
    center,
    regions: parsedRegions,
    borders: parsedBorders,
    parsedRegions,
    parsedBorders,
    unionRings,
    unionPath2d,
  };
}

function readMapRegion(adcode: string): ParsedMapRegion | null {
  const code = adcode.trim() || DEFAULT_ADCODE;
  const cached = parsedRegionCache.get(code);
  if (cached != null) return cached;
  try {
    const api = StateApi as unknown as { mapRegion?: (code: string) => unknown };
    if (typeof api.mapRegion !== "function") return null;
    const parsed = parseMapRegionData(api.mapRegion(code));
    if (parsed != null) {
      parsedRegionCache.set(code, parsed);
    }
    return parsed;
  } catch {
    return null;
  }
}

function traceRings(cx: CanvasRenderingContext2D, rings: number[][]): void {
  cx.beginPath();
  for (let r = 0; r < rings.length; r++) {
    const ring = rings[r];
    if (ring.length < 4) continue;
    cx.moveTo(ring[0], ring[1]);
    for (let i = 2; i < ring.length; i += 2) {
      cx.lineTo(ring[i], ring[i + 1]);
    }
    cx.closePath();
  }
}

function traceOpenRings(cx: CanvasRenderingContext2D, rings: number[][]): void {
  cx.beginPath();
  for (let r = 0; r < rings.length; r++) {
    const ring = rings[r];
    if (ring.length < 4) continue;
    cx.moveTo(ring[0], ring[1]);
    for (let i = 2; i < ring.length; i += 2) {
      cx.lineTo(ring[i], ring[i + 1]);
    }
  }
}

function fillFeature(cx: CanvasRenderingContext2D, f: { rings: number[][]; path2d: Path2D | null }): void {
  if (f.path2d != null) {
    cx.fill(f.path2d, "evenodd");
  } else {
    traceRings(cx, f.rings);
    cx.fill("evenodd");
  }
}

function strokeFeature(cx: CanvasRenderingContext2D, f: { rings: number[][]; path2d: Path2D | null }, closed = true): void {
  if (f.path2d != null) {
    cx.stroke(f.path2d);
  } else {
    if (closed) traceRings(cx, f.rings);
    else traceOpenRings(cx, f.rings);
    cx.stroke();
  }
}

function requestTile(layer: MapLayerMode, z: number, x: number, y: number): void {
  if (layer === "fourcolor") return;
  const key = layer + "/" + z + "/" + x + "/" + y;
  if (tileCache.has(key)) return;
  const api = StateApi as unknown as {
    mapTile?: (l: string, z: number, x: number, y: number) => Promise<unknown>;
  };
  if (typeof api.mapTile !== "function") return;
  tileCache.set(key, "loading");
  api
    .mapTile(layer, z, x, y)
    .then((raw) => {
      const res = raw as { ok?: boolean; path?: string } | null;
      if (res?.ok && typeof res.path === "string" && res.path.length > 0) {
        tileCache.set(key, res.path);
        tileVersion.update((v) => v + 1);
      } else {
        tileCache.set(key, "failed");
      }
    })
    .catch(() => {
      tileCache.set(key, "failed");
    });
}

/** 读取足迹数据：接口缺失、抛错或返回异常时回落为空。 */
export function readFootprint(): FootprintData {
  const overridden = footprintOverride();
  if (overridden != null) return overridden;
  try {
    const api = StateApi as unknown as { footprint?: () => unknown };
    if (typeof api.footprint !== "function") return EMPTY_FOOTPRINT;
    return normalizeFootprint(api.footprint());
  } catch {
    return EMPTY_FOOTPRINT;
  }
}

function sameFootprint(a: FootprintPoint[], b: FootprintPoint[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (
      a[i].lat !== b[i].lat ||
      a[i].lng !== b[i].lng ||
      a[i].count !== b[i].count ||
      a[i].locationName !== b[i].locationName
    ) {
      return false;
    }
    const sa = a[i].species ?? [];
    const sb = b[i].species ?? [];
    if (sa.length !== sb.length) return false;
    for (let j = 0; j < sa.length; j++) {
      if (sa[j] !== sb[j]) return false;
    }
  }
  return true;
}

function shortRegionLabel(name: string, level: string): string {
  const trimmed = name.trim();
  if (level !== "province" || trimmed.length <= 2) return trimmed;
  return trimmed.replace(/(维吾尔自治区|壮族自治区|回族自治区|自治区|特别行政区|省|市)$/, "") || trimmed;
}

function rectsOverlap(
  a: [number, number, number, number],
  b: [number, number, number, number],
): boolean {
  return a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1];
}

function pointLabel(p: FootprintPoint): string {
  if (p.locationName && p.locationName.length > 0) return p.locationName;
  return p.lat.toFixed(2) + ", " + p.lng.toFixed(2);
}

function boundsSummary(points: FootprintPoint[]): string {
  if (points.length === 0) return "";
  let minLat = points[0].lat;
  let maxLat = points[0].lat;
  let minLng = points[0].lng;
  let maxLng = points[0].lng;
  for (let i = 1; i < points.length; i++) {
    const p = points[i];
    if (p.lat < minLat) minLat = p.lat;
    if (p.lat > maxLat) maxLat = p.lat;
    if (p.lng < minLng) minLng = p.lng;
    if (p.lng > maxLng) maxLng = p.lng;
  }
  return (
    "纬度 " +
    minLat.toFixed(2) +
    " 至 " +
    maxLat.toFixed(2) +
    "  经度 " +
    minLng.toFixed(2) +
    " 至 " +
    maxLng.toFixed(2)
  );
}

function fourColorTokens(): [string, string, string, string] {
  return [token("chart-1"), token("chart-2"), token("chart-3"), token("chart-4")];
}

type GeotagPanelMode = "gpx" | "assign" | null;

const ASSIGN_SCOPE_OPTIONS: { value: BatchAssignLocationScope; label: string }[] = [
  { value: "missing_gps", label: "无位置照片" },
  { value: "selected", label: "选中照片" },
];

function unprojectChinaFallback(
  px: number,
  py: number,
  canvasW: number,
  canvasH: number,
  zoomVal: number,
  panX: number,
  panY: number,
): { lat: number; lng: number } | null {
  const rect = computeChinaMapRect(canvasW, canvasH, zoomVal, panX, panY);
  if (!(rect.width > 0 && rect.height > 0)) return null;
  const contentX0 = rect.x + CHINA_MAP_CONTENT_X0 * rect.width;
  const contentW = (CHINA_MAP_CONTENT_X1 - CHINA_MAP_CONTENT_X0) * rect.width;
  const contentY0 = rect.y + CHINA_MAP_CONTENT_Y0 * rect.height;
  const contentH = (CHINA_MAP_CONTENT_Y1 - CHINA_MAP_CONTENT_Y0) * rect.height;
  if (!(contentW > 0 && contentH > 0)) return null;
  const u = Math.min(1, Math.max(0, (px - contentX0) / contentW));
  const v = Math.min(1, Math.max(0, (py - contentY0) / contentH));
  const lng = CHINA_LNG_MIN + u * (CHINA_LNG_MAX - CHINA_LNG_MIN);
  const lat = CHINA_LAT_MAX - v * (CHINA_LAT_MAX - CHINA_LAT_MIN);
  return { lat, lng };
}

function composeRegionLocationName(reg: ParsedMapRegion | null, hit: ParsedRegion | null): string {
  const parts: string[] = [];
  if (reg != null) {
    for (const a of reg.ancestors) {
      const name = a.name.trim();
      if (a.adcode !== DEFAULT_ADCODE && name.length > 0 && !parts.includes(name)) {
        parts.push(name);
      }
    }
    const selfName = reg.name.trim();
    if (reg.adcode !== DEFAULT_ADCODE && selfName.length > 0 && !parts.includes(selfName)) {
      parts.push(selfName);
    }
  }
  if (hit != null) {
    const hitName = hit.name.trim();
    if (hitName.length > 0 && !parts.includes(hitName)) {
      parts.push(hitName);
    }
  }
  return parts.join("");
}

/** 地图工具条内紧凑单行输入框（26px 高度、0.5px 边框、12px 字号）。 */
function MapToolbarInput(props: {
  testID: string;
  value: string;
  placeholder: string;
  label: string;
  width?: number;
  flex?: number;
  minWidth?: number;
  invalid?: boolean;
  onChange: (value: string) => void;
  onSubmit?: () => void;
}) {
  return (
    <View
      testID={props.testID + "-box"}
      style={{
        flexDirection: "row",
        alignItems: "center",
        height: 26,
        width: props.width,
        flex: props.flex,
        minWidth: props.minWidth,
        paddingHorizontal: 8,
        borderRadius: RADIUS.inner,
        backgroundColor: token("pitta-button"),
        borderWidth: HAIRLINE,
        borderStyle: "solid",
        borderColor: props.invalid ? token("destructive") : token("pitta-input"),
      }}
      focusWithinStyle={{ borderColor: token("ring") }}
    >
      <Input
        testID={props.testID}
        inputTestID={props.testID + "-native"}
        variant="unstyled"
        value={props.value}
        placeholder={props.placeholder}
        accessibilityLabel={props.label}
        invalid={props.invalid}
        autoCapitalize="none"
        autoCorrect={false}
        onChange={(e) => props.onChange(e.value)}
        onKeyPress={(e) => {
          if (e.key === "Enter" && props.onSubmit) props.onSubmit();
        }}
        style={{ flex: 1, minWidth: 0, height: 24 }}
        inputStyle={{
          fontSize: TEXT.caption,
          color: token("foreground"),
          placeholderColor: token("muted-foreground"),
        }}
      />
    </View>
  );
}

/** 足迹地图视图。 */
export function MapView(props: { snapshot: Snapshot; active?: () => boolean }) {
  const isActive = () => (props.active ? props.active() : true);
  const liveData = signal<FootprintData>(readFootprint());
  const data = () => footprintOverride() ?? liveData();
  const canvasSize = signal<{ width: number; height: number }>(FALLBACK_CANVAS);
  const currentAdcode = signal<string>(DEFAULT_ADCODE);
  const layerMode = signal<MapLayerMode>("fourcolor");
  const hoveredAdcode = signal<string | null>(null);
  const selectedRegionAdcode = signal<string | null>(null);
  const zoom = signal<number>(1);
  const pan = signal<{ x: number; y: number }>({ x: 0, y: 0 });
  const selectedKey = signal<string | null>(null);
  const activeLocation = signal<string | null>(props.snapshot.activeLocationFilter ?? null);
  const geotagPanel = signal<GeotagPanelMode>(null);
  const gpxPath = signal<string>("");
  const gpxBusy = signal<boolean>(false);
  const assignScope = signal<BatchAssignLocationScope>("missing_gps");
  const assignLat = signal<string>("");
  const assignLng = signal<string>("");
  const assignLocationName = signal<string>("");
  const assignBusy = signal<boolean>(false);
  const geotagStatus = signal<string>("");
  let dirtyWhileHidden = false;

  const syncLiveFootprint = () => {
    const next = readFootprint();
    const prev = liveData();
    if (prev.total !== next.total || !sameFootprint(prev.points, next.points)) {
      liveData.set(next);
    }
  };

  effect(() => {
    if (isActive() && dirtyWhileHidden) {
      dirtyWhileHidden = false;
      syncLiveFootprint();
    }
  });

  effect(() => {
    const stop = subscribeStateBus(
      (_ev, nextSnap) => {
        const nextLoc = nextSnap.activeLocationFilter ?? null;
        if (activeLocation() !== nextLoc) {
          activeLocation.set(nextLoc);
        }
        if (!isActive()) {
          dirtyWhileHidden = true;
          return;
        }
        dirtyWhileHidden = false;
        syncLiveFootprint();
      },
      { domains: ["library", "pipeline"] },
    );
    return stop ?? undefined;
  });

  const regionData = () => readMapRegion(currentAdcode());

  // 视口或图层变化时后台拉取并缓存可见 XYZ 瓦片（绝不在 draw 回调内发起异步；非激活态暂停）。
  effect(() => {
    if (!isActive()) return;
    const mode = layerMode();
    const reg = regionData();
    const sz = canvasSize();
    const curZoom = zoom();
    const curPan = pan();
    if (mode === "fourcolor" || reg == null || !(sz.width > 0 && sz.height > 0)) return;
    const vp = computeVectorViewport(sz.width, sz.height, reg.width, reg.height, curZoom, curPan.x, curPan.y);
    const tiles = computeVisibleTiles(reg, vp, sz.width, sz.height, mode);
    for (let i = 0; i < tiles.length; i++) {
      const t = tiles[i];
      requestTile(mode, t.z, t.x, t.y);
    }
  });

  let pendingSizeSync: { w: number; h: number } | null = null;
  let sizeSyncScheduled = false;

  const syncCanvasSize = (w: number, h: number) => {
    if (Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0) {
      const prev = canvasSize();
      if (Math.abs(prev.width - w) > 0.5 || Math.abs(prev.height - h) > 0.5) {
        canvasSize.set({ width: w, height: h });
      }
    }
  };

  const scheduleCanvasSizeSync = (w: number, h: number) => {
    if (!(Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0)) return;
    const prev = canvasSize();
    if (Math.abs(prev.width - w) <= 0.5 && Math.abs(prev.height - h) <= 0.5) return;
    pendingSizeSync = { w, h };
    if (sizeSyncScheduled) return;
    sizeSyncScheduled = true;
    setTimeout(() => {
      sizeSyncScheduled = false;
      const next = pendingSizeSync;
      pendingSizeSync = null;
      if (next != null) syncCanvasSize(next.w, next.h);
    }, 0);
  };

  const onLayout = (e: { bounds?: { size?: { width?: number; height?: number }; width?: number; height?: number } }) => {
    const w = e?.bounds?.size?.width ?? e?.bounds?.width ?? 0;
    const h = e?.bounds?.size?.height ?? e?.bounds?.height ?? 0;
    syncCanvasSize(w, h);
  };

  const regionCountsMemo = computed<Record<string, number>>(() => {
    const reg = regionData();
    const counts: Record<string, number> = {};
    if (reg == null) return counts;
    for (const pt of data().points) {
      if (reg.adcode === DEFAULT_ADCODE && !isWithinChinaBounds(pt.lat, pt.lng)) continue;
      const svgPt = projectMercatorToSvg(pt.lat, pt.lng, reg.mercator);
      if (svgPt == null) continue;
      const hit = hitTestRegion(svgPt.x, svgPt.y, reg.parsedRegions);
      if (hit != null) {
        counts[hit.adcode] = (counts[hit.adcode] ?? 0) + Math.max(0, pt.count);
      }
    }
    return counts;
  });
  const regionCounts = (): Record<string, number> => regionCountsMemo();

  const sortedChildRegions = (): ParsedRegion[] => {
    const reg = regionData();
    if (reg == null) return [];
    const counts = regionCounts();
    return [...reg.parsedRegions].sort((a, b) => {
      const ca = counts[a.adcode] ?? 0;
      const cb = counts[b.adcode] ?? 0;
      const va = ca > 0 ? 0 : 1;
      const vb = cb > 0 ? 0 : 1;
      if (va !== vb) return va - vb;
      if (cb !== ca) return cb - ca;
      return a.adcode.localeCompare(b.adcode);
    });
  };

  const plotted = (): PlottedPoint[] => {
    const reg = regionData();
    const sz = canvasSize();
    if (reg != null) {
      return layoutRegionPoints(data().points, reg, sz.width, sz.height, zoom(), pan().x, pan().y);
    }
    return layoutChinaPoints(data().points, sz.width, sz.height, zoom(), pan().x, pan().y);
  };

  const outOfBoundsCount = () => {
    const reg = regionData();
    if (reg != null && reg.adcode !== DEFAULT_ADCODE) return 0;
    return data().points.filter((p) => !isWithinChinaBounds(p.lat, p.lng)).length;
  };

  const navigateToAdcode = (adcode: string) => {
    const next = adcode.trim() || DEFAULT_ADCODE;
    if (readMapRegion(next) == null) return;
    currentAdcode.set(next);
    zoom.set(1);
    pan.set({ x: 0, y: 0 });
    hoveredAdcode.set(null);
    selectedRegionAdcode.set(null);
    selectedKey.set(null);
  };

  const hoveredRegion = (): ParsedRegion | null => {
    const code = hoveredAdcode();
    const reg = regionData();
    if (!code || reg == null) return null;
    return reg.parsedRegions.find((r) => r.adcode === code) ?? null;
  };

  const selectedRegion = (): ParsedRegion | null => {
    const code = selectedRegionAdcode();
    const reg = regionData();
    if (!code || reg == null) return null;
    return reg.parsedRegions.find((r) => r.adcode === code) ?? null;
  };

  const screenToSvg = (px: number, py: number): { x: number; y: number } | null => {
    const reg = regionData();
    if (reg == null) return null;
    const sz = canvasSize();
    const vp = computeVectorViewport(sz.width, sz.height, reg.width, reg.height, zoom(), pan().x, pan().y);
    if (!(vp.scale > 0)) return null;
    return { x: (px - vp.x) / vp.scale, y: (py - vp.y) / vp.scale };
  };

  let dragActive = false;
  let dragMoved = false;
  let dotPressedGuard = false;
  let pressStart = { x: 0, y: 0 };
  let dragLast = { x: 0, y: 0 };

  const applyZoomAt = (nextZoom: number, cursorX?: number, cursorY?: number) => {
    const clamped = Math.min(MAP_ZOOM_MAX, Math.max(MAP_ZOOM_MIN, nextZoom));
    if (clamped <= 1) {
      zoom.set(1);
      pan.set({ x: 0, y: 0 });
      return;
    }
    const reg = regionData();
    const sz = canvasSize();
    if (reg != null && cursorX != null && cursorY != null && Number.isFinite(cursorX) && Number.isFinite(cursorY)) {
      const vp0 = computeVectorViewport(sz.width, sz.height, reg.width, reg.height, zoom(), pan().x, pan().y);
      if (vp0.scale > 0) {
        const sx = (cursorX - vp0.x) / vp0.scale;
        const sy = (cursorY - vp0.y) / vp0.scale;
        const aspect = reg.width / reg.height;
        const baseW = sz.width / sz.height > aspect ? sz.height * aspect : sz.width;
        const nextW = baseW * clamped;
        const nextH = nextW / aspect;
        const nextScale = nextW / reg.width;
        const baseX = (sz.width - nextW) / 2;
        const baseY = (sz.height - nextH) / 2;
        zoom.set(clamped);
        pan.set({
          x: cursorX - sx * nextScale - baseX,
          y: cursorY - sy * nextScale - baseY,
        });
        return;
      }
    }
    zoom.set(clamped);
  };

  const onCanvasWheel = (e: { position?: { x?: number; y?: number }; delta?: { y?: number } }) => {
    const dy = e?.delta?.y ?? 0;
    if (!Number.isFinite(dy) || dy === 0) return;
    const next = dy < 0 ? zoom() + MAP_ZOOM_STEP : zoom() - MAP_ZOOM_STEP;
    applyZoomAt(next, e?.position?.x, e?.position?.y);
  };

  const onCanvasPressDown = (e: { position?: { x?: number; y?: number } }) => {
    const px = e?.position?.x ?? 0;
    const py = e?.position?.y ?? 0;
    pressStart = { x: px, y: py };
    dragLast = { x: px, y: py };
    dragMoved = false;
    dragActive = zoom() > 1;
  };

  const onCanvasMouseMove = (e: { position?: { x?: number; y?: number }; pressedButton?: string | null }) => {
    const nx = e?.position?.x ?? dragLast.x;
    const ny = e?.position?.y ?? dragLast.y;
    if (dragActive) {
      if (e?.pressedButton == null) {
        dragActive = false;
      } else {
        const dx = nx - dragLast.x;
        const dy = ny - dragLast.y;
        dragLast = { x: nx, y: ny };
        if (Math.hypot(nx - pressStart.x, ny - pressStart.y) > 4) {
          dragMoved = true;
        }
        if (dx !== 0 || dy !== 0) {
          handlePan(dx, dy);
        }
        return;
      }
    }
    const reg = regionData();
    if (reg == null) return;
    const svgPt = screenToSvg(nx, ny);
    if (svgPt == null) return;
    const hit = hitTestRegion(svgPt.x, svgPt.y, reg.parsedRegions);
    const nextHover = hit?.adcode ?? null;
    if (hoveredAdcode() !== nextHover) {
      hoveredAdcode.set(nextHover);
    }
  };

  const onCanvasMouseUp = () => {
    dragActive = false;
  };

  const onCanvasMouseLeave = () => {
    dragActive = false;
    if (hoveredAdcode() != null) {
      hoveredAdcode.set(null);
    }
  };

  const applyPickedLocation = (lat: number, lng: number, locName: string) => {
    assignLat.set(lat.toFixed(5));
    assignLng.set(lng.toFixed(5));
    if (locName.length > 0) {
      assignLocationName.set(locName);
      geotagStatus.set("已拾取 " + locName);
    } else {
      geotagStatus.set("已拾取坐标");
    }
  };

  const onCanvasPress = (e: { position?: { x?: number; y?: number } }) => {
    if (dotPressedGuard) {
      dotPressedGuard = false;
      return;
    }
    if (dragMoved) {
      dragMoved = false;
      return;
    }
    const px = e?.position?.x;
    const py = e?.position?.y;
    const reg = regionData();
    if (geotagPanel() === "assign" && px != null && py != null) {
      if (reg != null) {
        const svgPt = screenToSvg(px, py);
        const hit = svgPt != null ? hitTestRegion(svgPt.x, svgPt.y, reg.parsedRegions) : null;
        const unproj = svgPt != null ? unprojectSvgToMercator(svgPt.x, svgPt.y, reg.mercator) : null;
        const coords =
          unproj ??
          (hit?.center != null ? { lat: hit.center[1], lng: hit.center[0] } : null) ??
          (reg.center != null ? { lat: reg.center[1], lng: reg.center[0] } : null);
        if (coords != null) {
          const locName = composeRegionLocationName(reg, hit);
          applyPickedLocation(coords.lat, coords.lng, locName);
        }
        if (hit != null && !hit.hasMap) {
          selectedRegionAdcode.set(hit.adcode);
        }
        return;
      }
      const sz = canvasSize();
      const fallback = unprojectChinaFallback(px, py, sz.width, sz.height, zoom(), pan().x, pan().y);
      if (fallback != null) {
        applyPickedLocation(fallback.lat, fallback.lng, "");
      }
      return;
    }
    if (reg == null) return;
    if (px == null || py == null) return;
    const svgPt = screenToSvg(px, py);
    if (svgPt == null) return;
    const hit = hitTestRegion(svgPt.x, svgPt.y, reg.parsedRegions);
    if (hit == null) {
      selectedRegionAdcode.set(null);
      selectedKey.set(null);
      return;
    }
    if (hit.hasMap) {
      navigateToAdcode(hit.adcode);
      return;
    }
    selectedKey.set(null);
    selectedRegionAdcode.set(selectedRegionAdcode() === hit.adcode ? null : hit.adcode);
  };

  const handleDrillUp = () => {
    const reg = regionData();
    if (reg?.parent) navigateToAdcode(reg.parent);
    else navigateToAdcode(DEFAULT_ADCODE);
  };

  const onCanvasContextMenu = () => {
    if (currentAdcode() !== DEFAULT_ADCODE) {
      handleDrillUp();
    }
  };

  const drawVectorMap = (cx: CanvasRenderingContext2D, size: CanvasSize) => {
    scheduleCanvasSizeSync(size.width, size.height);
    const _tileTick = tileVersion();
    void _tileTick;
    const mode = layerMode();
    const reg = regionData();
    const bgCard = token("card");
    const bgLand = token("background");
    const borderColor = token("muted-foreground");
    const primaryColor = token("primary");
    const fgColor = token("foreground");
    const mutedFgColor = token("muted-foreground");
    const palette = fourColorTokens();
    const hoverCode = hoveredAdcode();
    const selCode = selectedRegionAdcode();
    const counts = regionCounts();
    const curZoom = zoom();
    const curPan = pan();

    cx.clearRect(0, 0, size.width, size.height);
    cx.fillStyle = bgCard;
    cx.fillRect(0, 0, size.width, size.height);

    if (reg == null) return;
    const vp = computeVectorViewport(size.width, size.height, reg.width, reg.height, curZoom, curPan.x, curPan.y);
    if (!(vp.scale > 0)) return;

    let currentTileZ = 0;

    // A. 道路/地形底图瓦片，裁剪到当前行政区轮廓内。
    if (mode !== "fourcolor") {
      const tiles = computeVisibleTiles(reg, vp, size.width, size.height, mode);
      if (tiles.length > 0) currentTileZ = tiles[0].z;
      cx.save();
      cx.translate(vp.x, vp.y);
      cx.scale(vp.scale, vp.scale);
      if (reg.unionPath2d != null) {
        cx.clip(reg.unionPath2d, "evenodd");
      } else if (reg.unionRings.length > 0) {
        traceRings(cx, reg.unionRings);
        cx.clip("evenodd");
      }
      cx.fillStyle = bgLand;
      cx.globalAlpha = 1;
      cx.fillRect(0, 0, reg.width, reg.height);
      for (let i = 0; i < tiles.length; i++) {
        const t = tiles[i];
        const key = mode + "/" + t.z + "/" + t.x + "/" + t.y;
        const cached = tileCache.get(key);
        if (cached != null && cached !== "loading" && cached !== "failed") {
          cx.globalAlpha = 1;
          cx.drawImage(cached, t.sx, t.sy, t.sw + 0.5, t.sh + 0.5);
        }
      }
      cx.restore();
    }

    // B. 四色行政区着色与边界线。
    cx.save();
    cx.translate(vp.x, vp.y);
    cx.scale(vp.scale, vp.scale);
    cx.lineJoin = "round";
    cx.lineCap = "round";

    for (let i = 0; i < reg.parsedRegions.length; i++) {
      const r = reg.parsedRegions[i];
      const visited = (counts[r.adcode] ?? 0) > 0;
      const isHovered = r.adcode === hoverCode;
      const isSel = r.adcode === selCode;
      if (mode === "fourcolor") {
        cx.fillStyle = bgLand;
        cx.globalAlpha = 1;
        fillFeature(cx, r);
        cx.fillStyle = palette[r.colorIndex % 4];
        cx.globalAlpha = isSel ? 0.44 : isHovered ? 0.36 : visited ? 0.3 : 0.18;
        fillFeature(cx, r);
      } else {
        cx.fillStyle = palette[r.colorIndex % 4];
        cx.globalAlpha = isSel ? 0.3 : isHovered ? 0.24 : visited ? 0.18 : 0.08;
        fillFeature(cx, r);
      }
      cx.strokeStyle = borderColor;
      cx.lineWidth = Math.max(0.45, 0.9 / vp.scale);
      cx.globalAlpha = mode === "fourcolor" ? 0.55 : 0.78;
      strokeFeature(cx, r, true);
    }

    if (reg.parsedBorders.length > 0) {
      cx.strokeStyle = borderColor;
      cx.lineWidth = Math.max(0.5, 1.0 / vp.scale);
      cx.globalAlpha = 0.75;
      for (let i = 0; i < reg.parsedBorders.length; i++) {
        strokeFeature(cx, reg.parsedBorders[i], false);
      }
    }

    for (let i = 0; i < reg.parsedRegions.length; i++) {
      const r = reg.parsedRegions[i];
      if (r.adcode !== hoverCode && r.adcode !== selCode) continue;
      cx.strokeStyle = primaryColor;
      cx.lineWidth = Math.max(0.9, 1.8 / vp.scale);
      cx.globalAlpha = 1;
      strokeFeature(cx, r, true);
    }
    cx.restore();

    // C. 防重叠简称标签（道路图高倍率下仅突出悬停/选中/有足迹区域，减少与路网注记冲突）。
    cx.font = "12px sans-serif";
    cx.textAlign = "center";
    cx.textBaseline = "middle";
    cx.globalAlpha = 1;
    const sparseForRoad = mode === "road" && currentTileZ >= 9;
    type LabelCandidate = {
      text: string;
      lx: number;
      ly: number;
      rect: [number, number, number, number];
      priority: number;
      area: number;
      force: boolean;
      highlight: boolean;
    };
    const candidates: LabelCandidate[] = [];
    for (let i = 0; i < reg.parsedRegions.length; i++) {
      const r = reg.parsedRegions[i];
      if (!r.name) continue;
      const isHovered = r.adcode === hoverCode;
      const isSel = r.adcode === selCode;
      const visited = (counts[r.adcode] ?? 0) > 0;
      if (sparseForRoad && !isHovered && !isSel && !visited) continue;
      const bw = (r.bbox[2] - r.bbox[0]) * vp.scale;
      const bh = (r.bbox[3] - r.bbox[1]) * vp.scale;
      if (!isHovered && !isSel && (bw < 34 || bh < 16)) continue;
      const lx = vp.x + r.labelPos[0] * vp.scale;
      const ly = vp.y + r.labelPos[1] * vp.scale;
      if (lx < -20 || lx > size.width + 20 || ly < -12 || ly > size.height + 12) continue;
      const text = shortRegionLabel(r.name, r.level);
      const rectW = Math.max(text.length * 12, 24) + 6;
      const rectH = 14;
      candidates.push({
        text,
        lx,
        ly,
        rect: [lx - rectW / 2, ly - rectH / 2, lx + rectW / 2, ly + rectH / 2],
        priority: isSel ? 3 : isHovered ? 2 : visited ? 1 : 0,
        area: r.bboxArea,
        force: isHovered || isSel,
        highlight: isHovered || isSel || visited,
      });
    }
    candidates.sort((a, b) => b.priority - a.priority || b.area - a.area);
    const placed: [number, number, number, number][] = [];
    for (let i = 0; i < candidates.length; i++) {
      const c = candidates[i];
      if (!c.force && placed.some((p) => rectsOverlap(p, c.rect))) continue;
      placed.push(c.rect);
      cx.fillStyle = c.highlight ? fgColor : mutedFgColor;
      cx.fillText(c.text, c.lx, c.ly);
    }
  };

  const pointKey = (pt: FootprintPoint) => pt.lat.toFixed(6) + "," + pt.lng.toFixed(6) + "|" + (pt.locationName ?? "");

  const selectedPoint = (): FootprintPoint | null => {
    const key = selectedKey();
    if (key == null) return null;
    return data().points.find((p) => pointKey(p) === key) ?? null;
  };

  const handleZoomIn = () => applyZoomAt(zoom() + MAP_ZOOM_STEP);
  const handleZoomOut = () => applyZoomAt(zoom() - MAP_ZOOM_STEP);
  const handleReset = () => {
    zoom.set(1);
    pan.set({ x: 0, y: 0 });
  };
  const handlePan = (dx: number, dy: number) => {
    pan.set({ x: pan().x + dx, y: pan().y + dy });
  };

  const handleSelectPoint = (_idx: number, pt: FootprintPoint) => {
    selectedRegionAdcode.set(null);
    selectedKey.set(pointKey(pt));
    const loc = pointLabel(pt);
    if (geotagPanel() === "assign") {
      applyPickedLocation(pt.lat, pt.lng, pt.locationName ?? "");
    }
    activeLocation.set(loc);
    dispatchState({ kind: "SetLocationFilter", location: loc });
  };

  const handleOpenInGrid = (loc: string) => {
    activeLocation.set(loc);
    dispatchState({ kind: "SetLocationFilter", location: loc });
    const host = getBuiltinHostApi();
    if (host != null) host.openCenterView("grid");
    else dispatchState({ kind: "SetViewMode", mode: "grid" });
  };

  const handleClearFilter = () => {
    activeLocation.set(null);
    dispatchState({ kind: "SetLocationFilter", location: null });
  };

  const handleChipPress = (r: ParsedRegion) => {
    if (geotagPanel() === "assign" && r.center != null) {
      applyPickedLocation(r.center[1], r.center[0], composeRegionLocationName(regionData(), r));
    }
    if (r.hasMap) {
      navigateToAdcode(r.adcode);
      return;
    }
    selectedKey.set(null);
    selectedRegionAdcode.set(selectedRegionAdcode() === r.adcode ? null : r.adcode);
  };

  const toggleGpxPanel = () => {
    const next: GeotagPanelMode = geotagPanel() === "gpx" ? null : "gpx";
    geotagPanel.set(next);
    geotagStatus.set("");
  };

  const toggleAssignPanel = () => {
    const next: GeotagPanelMode = geotagPanel() === "assign" ? null : "assign";
    geotagPanel.set(next);
    geotagStatus.set("");
  };

  const runImportGpx = async (overridePath?: string) => {
    const targetPath = (overridePath ?? gpxPath()).trim();
    if (targetPath.length === 0 || gpxBusy()) return;
    gpxBusy.set(true);
    geotagStatus.set("");
    try {
      const res = await importGpxTrack({ gpxPath: targetPath, onlyMissingGps: true });
      if (res == null) {
        geotagStatus.set("当前环境未支持 GPX 导入");
      } else if (res.ok) {
        geotagStatus.set(
          res.unmatched > 0
            ? "已匹配 " + String(res.matched) + " 张 / 未匹配 " + String(res.unmatched) + " 张"
            : "已匹配 " + String(res.matched) + " 张",
        );
        syncLiveFootprint();
      } else {
        geotagStatus.set(res.error ?? "GPX 导入失败");
      }
    } finally {
      gpxBusy.set(false);
    }
  };

  const handlePickGpxFile = async () => {
    try {
      if (typeof FileDialog?.openFile !== "function") {
        geotagStatus.set("请填写 GPX 文件路径");
        return;
      }
      const picked = await FileDialog.openFile({
        title: "选择 GPX 轨迹",
        filters: [{ name: "GPX", extensions: ["gpx"] }],
      });
      if (typeof picked === "string" && picked.trim().length > 0) {
        const normalized = fileUriToPath(picked) ?? picked.trim();
        gpxPath.set(normalized);
        await runImportGpx(normalized);
      }
    } catch {
      geotagStatus.set("请填写 GPX 文件路径");
    }
  };

  const parseAssignCoords = (): { lat: number; lng: number } | null => {
    const latText = assignLat().trim();
    const lngText = assignLng().trim();
    if (latText.length === 0 || lngText.length === 0) return null;
    const lat = Number(latText);
    const lng = Number(lngText);
    if (!Number.isFinite(lat) || !Number.isFinite(lng)) return null;
    if (lat < -90 || lat > 90 || lng < -180 || lng > 180) return null;
    return { lat, lng };
  };

  const assignLatInvalid = () => {
    const t = assignLat().trim();
    if (t.length === 0) return false;
    const v = Number(t);
    return !Number.isFinite(v) || v < -90 || v > 90;
  };

  const assignLngInvalid = () => {
    const t = assignLng().trim();
    if (t.length === 0) return false;
    const v = Number(t);
    return !Number.isFinite(v) || v < -180 || v > 180;
  };

  const canPickActiveRegion = () => {
    if (selectedPoint() != null) return true;
    const sr = selectedRegion();
    if (sr?.center != null) return true;
    const reg = regionData();
    return reg?.center != null;
  };

  const handlePickCurrentRegion = () => {
    const pt = selectedPoint();
    if (pt != null) {
      applyPickedLocation(pt.lat, pt.lng, pt.locationName ?? "");
      return;
    }
    const reg = regionData();
    const sr = selectedRegion();
    if (sr?.center != null) {
      applyPickedLocation(sr.center[1], sr.center[0], composeRegionLocationName(reg, sr));
      return;
    }
    if (reg?.center != null) {
      const fallbackName = reg.adcode === DEFAULT_ADCODE ? "" : composeRegionLocationName(reg, null);
      applyPickedLocation(reg.center[1], reg.center[0], fallbackName);
    }
  };

  const handleBatchAssign = async () => {
    if (assignBusy()) return;
    const coords = parseAssignCoords();
    if (coords == null) {
      geotagStatus.set("请填写有效经纬度或点击地图拾取");
      return;
    }
    assignBusy.set(true);
    geotagStatus.set("");
    try {
      const loc = assignLocationName().trim();
      const res = await batchAssignLocation({
        scope: assignScope(),
        lat: coords.lat,
        lng: coords.lng,
        ...(loc.length > 0 ? { locationName: loc } : {}),
      });
      if (res == null) {
        geotagStatus.set("当前环境未支持批量赋位置");
      } else if (res.ok) {
        geotagStatus.set("已更新 " + String(res.updated) + " 张");
        syncLiveFootprint();
      } else {
        geotagStatus.set(res.error ?? "批量赋位置失败");
      }
    } finally {
      assignBusy.set(false);
    }
  };

  const breadcrumbs = (): MapAncestor[] => {
    const reg = regionData();
    if (reg != null && reg.ancestors.length > 0) return reg.ancestors;
    return [{ adcode: DEFAULT_ADCODE, name: "全国", level: "country" }];
  };

  const cursorStyle = () => {
    if (hoveredRegion()?.hasMap) return "pointer";
    if (zoom() > 1) return "grab";
    return "default";
  };

  const layers: { id: MapLayerMode; label: string }[] = [
    { id: "fourcolor", label: "四色" },
    { id: "road", label: "道路" },
    { id: "terrain", label: "地形" },
  ];

  return (
    <View
      testID="map-view"
      accessible
      accessibilityLabel="足迹地图"
      style={{ flex: 1, minHeight: 0, minWidth: 0, flexDirection: "column", backgroundColor: token("background") }}
    >
      <View
        testID="map-header"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          gap: 8,
          paddingHorizontal: 12,
          paddingVertical: 8,
          borderBottomWidth: HAIRLINE,
          borderStyle: "solid",
          borderColor: token("border"),
          backgroundColor: token("background"),
        }}
      >
        <Text style={[{ flexShrink: 0 }, textStyle("body", "foreground", "600")]}>足迹地图</Text>
        <View testID="map-breadcrumbs" style={{ flexDirection: "row", alignItems: "center", gap: 2, flexWrap: "wrap" }}>
          <Each of={breadcrumbs()} key={(a) => a.adcode}>
            {(a, idx) => {
              const isCurrent = () => idx() === breadcrumbs().length - 1 && selectedRegion() == null;
              return (
                <View style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
                  <If when={idx() > 0}>
                    <Text style={textStyle("caption", "muted-foreground")}>/</Text>
                  </If>
                  <Button
                    testID={"map-crumb-" + a().adcode}
                    label={a().name}
                    size="sm"
                    variant={isCurrent() ? "secondary" : "ghost"}
                    onPress={() => navigateToAdcode(a().adcode)}
                  />
                </View>
              );
            }}
          </Each>
          <If when={selectedRegion() != null}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
              <Text style={textStyle("caption", "muted-foreground")}>/</Text>
              <Button
                testID="map-crumb-leaf"
                label={selectedRegion()!.name}
                size="sm"
                variant="secondary"
                onPress={() => selectedRegionAdcode.set(null)}
              />
            </View>
          </If>
        </View>
        <If when={currentAdcode() !== DEFAULT_ADCODE}>
          <Button
            testID="map-drill-up"
            label="返回上级"
            size="sm"
            variant="ghost"
            onPress={handleDrillUp}
          />
        </If>
        <Text testID="map-total" style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground", "500")]}>
          {"共 " + String(data().total) + " 张"}
        </Text>
        <Text testID="map-point-count" style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
          {String(data().points.length) + " 个点位"}
        </Text>
        <If when={outOfBoundsCount() > 0}>
          <Badge testID="map-oob-badge" label={"底图外 " + String(outOfBoundsCount())} tone="neutral" />
        </If>
        <If when={activeLocation() != null && activeLocation() !== ""}>
          <View
            testID="map-active-filter"
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 4,
              paddingHorizontal: 6,
              paddingVertical: 2,
              borderRadius: RADIUS.pill,
              backgroundColor: token("selection"),
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("primary"),
            }}
          >
            <Text style={textStyle("caption", "primary", "600")}>
              {"地点: " + (activeLocation() ?? "")}
            </Text>
            <Button
              testID="map-clear-filter"
              label="清除"
              size="sm"
              variant="ghost"
              onPress={handleClearFilter}
            />
          </View>
        </If>
        <View style={{ flex: 1, minWidth: 0 }} />
        <View testID="map-geotag-actions" style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
          <Button
            testID="map-gpx-toggle"
            label="导入 GPX"
            size="sm"
            variant={geotagPanel() === "gpx" ? "primary" : "secondary"}
            onPress={toggleGpxPanel}
          />
          <Button
            testID="map-assign-toggle"
            label="批量赋位置"
            size="sm"
            variant={geotagPanel() === "assign" ? "primary" : "secondary"}
            onPress={toggleAssignPanel}
          />
        </View>
        <View testID="map-layer-switcher" style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
          <Each of={layers} key={(l) => l.id}>
            {(l) => (
              <Button
                testID={"map-layer-" + l().id}
                label={l().label}
                size="sm"
                variant={layerMode() === l().id ? "secondary" : "ghost"}
                onPress={() => layerMode.set(l().id)}
              />
            )}
          </Each>
        </View>
        <If when={data().points.length > 0}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
            <Button testID="map-zoom-out" label="-" size="sm" variant="secondary" disabled={zoom() <= MAP_ZOOM_MIN} onPress={handleZoomOut} />
            <Text testID="map-zoom-label" style={[{ fontVariant: ["tabular-nums"], minWidth: 36, textAlign: "center" }, textStyle("caption", "muted-foreground")]}>
              {String(Math.round(zoom() * 100)) + "%"}
            </Text>
            <Button testID="map-zoom-in" label="+" size="sm" variant="secondary" disabled={zoom() >= MAP_ZOOM_MAX} onPress={handleZoomIn} />
            <Button testID="map-zoom-reset" label="重置" size="sm" variant="ghost" onPress={handleReset} />
          </View>
        </If>
      </View>

      <If when={geotagPanel() === "gpx"}>
        <View
          testID="map-gpx-bar"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 6,
            paddingHorizontal: 12,
            paddingVertical: 6,
            borderBottomWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("pitta-list"),
          }}
        >
          <MapToolbarInput
            testID="map-gpx-path"
            label="GPX 路径"
            value={gpxPath()}
            placeholder="输入或选择 .gpx 轨迹路径"
            flex={1}
            minWidth={140}
            onChange={(v) => {
              gpxPath.set(v);
              if (geotagStatus() !== "") geotagStatus.set("");
            }}
            onSubmit={() => {
              runImportGpx().catch(() => {});
            }}
          />
          <Button
            testID="map-gpx-pick"
            label="选择"
            size="sm"
            variant="secondary"
            disabled={gpxBusy()}
            onPress={() => {
              handlePickGpxFile().catch(() => {});
            }}
          />
          <Button
            testID="map-gpx-submit"
            label="匹配轨迹"
            size="sm"
            variant="primary"
            busy={gpxBusy()}
            disabled={gpxBusy() || gpxPath().trim().length === 0}
            onPress={() => {
              runImportGpx().catch(() => {});
            }}
          />
          <If when={geotagStatus() !== ""}>
            <Text testID="map-geotag-status" style={[textStyle("caption", "foreground", "500"), { fontVariant: ["tabular-nums"] }]}>
              {geotagStatus()}
            </Text>
          </If>
        </View>
      </If>

      <If when={geotagPanel() === "assign"}>
        <View
          testID="map-assign-bar"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 6,
            paddingHorizontal: 12,
            paddingVertical: 6,
            borderBottomWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("pitta-list"),
          }}
        >
          <OptionChips
            testID="map-assign-scope"
            value={assignScope()}
            options={ASSIGN_SCOPE_OPTIONS}
            ariaLabel="赋位置范围"
            onChange={(v) => {
              assignScope.set(v);
              if (geotagStatus() !== "") geotagStatus.set("");
            }}
          />
          <MapToolbarInput
            testID="map-assign-lat"
            label="纬度"
            value={assignLat()}
            placeholder="纬度"
            width={88}
            invalid={assignLatInvalid()}
            onChange={(v) => {
              assignLat.set(v);
              if (geotagStatus() !== "") geotagStatus.set("");
            }}
            onSubmit={() => {
              handleBatchAssign().catch(() => {});
            }}
          />
          <MapToolbarInput
            testID="map-assign-lng"
            label="经度"
            value={assignLng()}
            placeholder="经度"
            width={96}
            invalid={assignLngInvalid()}
            onChange={(v) => {
              assignLng.set(v);
              if (geotagStatus() !== "") geotagStatus.set("");
            }}
            onSubmit={() => {
              handleBatchAssign().catch(() => {});
            }}
          />
          <MapToolbarInput
            testID="map-assign-location"
            label="地点名"
            value={assignLocationName()}
            placeholder="地点名称"
            flex={1}
            minWidth={110}
            onChange={(v) => {
              assignLocationName.set(v);
              if (geotagStatus() !== "") geotagStatus.set("");
            }}
            onSubmit={() => {
              handleBatchAssign().catch(() => {});
            }}
          />
          <If when={canPickActiveRegion()}>
            <Button
              testID="map-assign-pick-region"
              label="拾取当前区"
              size="sm"
              variant="secondary"
              onPress={handlePickCurrentRegion}
            />
          </If>
          <Button
            testID="map-assign-submit"
            label="应用位置"
            size="sm"
            variant="primary"
            busy={assignBusy()}
            disabled={assignBusy() || parseAssignCoords() == null}
            onPress={() => {
              handleBatchAssign().catch(() => {});
            }}
          />
          <If when={geotagStatus() !== ""}>
            <Text testID="map-geotag-status" style={[textStyle("caption", "foreground", "500"), { fontVariant: ["tabular-nums"] }]}>
              {geotagStatus()}
            </Text>
          </If>
        </View>
      </If>

      <If when={(data().points.length > 0 || geotagPanel() != null) && sortedChildRegions().length > 0}>
        <View
          testID="map-cascade-bar"
          style={{
            flexShrink: 0,
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 4,
            paddingHorizontal: 12,
            paddingVertical: 6,
            borderBottomWidth: HAIRLINE,
            borderStyle: "solid",
            borderColor: token("border"),
            backgroundColor: token("background"),
          }}
        >
            <Each of={sortedChildRegions()} key={(r) => r.adcode}>
              {(r) => {
                const count = () => regionCounts()[r().adcode] ?? 0;
                const active = () => selectedRegionAdcode() === r().adcode || hoveredAdcode() === r().adcode;
                const dotColor = () => fourColorTokens()[r().colorIndex % 4];
                const label = () => {
                  const base = shortRegionLabel(r().name, r().level);
                  const c = count();
                  return c > 0 ? base + " " + String(c) : base;
                };
                return (
                  <View
                    testID={"map-child-" + r().adcode}
                    accessible
                    role="button"
                    focusable
                    accessibilityLabel={r().name}
                    onMouseEnter={() => hoveredAdcode.set(r().adcode)}
                    onMouseLeave={() => {
                      if (hoveredAdcode() === r().adcode) hoveredAdcode.set(null);
                    }}
                    onPress={() => handleChipPress(r())}
                    style={{
                      flexShrink: 0,
                      height: 22,
                      paddingHorizontal: 7,
                      borderRadius: RADIUS.pill,
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 5,
                      backgroundColor: active() ? token("selection") : token("card"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: active() ? token("primary") : token("border"),
                      cursor: "pointer",
                    }}
                  >
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: RADIUS.pill,
                        backgroundColor: dotColor(),
                      }}
                    />
                    <Text style={[{ flexShrink: 0, fontVariant: ["tabular-nums"] }, textStyle("caption", count() > 0 || active() ? "foreground" : "muted-foreground", count() > 0 ? "600" : "400")]}>
                      {label()}
                    </Text>
                  </View>
                );
              }}
            </Each>
        </View>
      </If>

      <If
        when={data().points.length > 0 || geotagPanel() != null}
        else={
          <View testID="map-empty" style={{ flex: 1, minHeight: 0, alignItems: "center", justifyContent: "center" }}>
            <EmptyState testID="map-empty-state" icon="map" title="暂无足迹数据" />
          </View>
        }
      >
        <View style={{ flex: 1, minHeight: 0, minWidth: 0, padding: 12, gap: 8, flexDirection: "column" }}>
          <View
            testID="map-canvas"
            onLayout={onLayout}
            onWheel={onCanvasWheel}
            onPressDown={onCanvasPressDown}
            onMouseMove={onCanvasMouseMove}
            onMouseUp={onCanvasMouseUp}
            onMouseLeave={onCanvasMouseLeave}
            onPress={onCanvasPress}
            onContextMenu={onCanvasContextMenu}
            style={{
              flex: 1,
              minHeight: 0,
              minWidth: 0,
              position: "relative",
              overflow: "hidden",
              borderRadius: RADIUS.outer,
              borderWidth: HAIRLINE,
              borderStyle: "solid",
              borderColor: token("border"),
              backgroundColor: token("card"),
              boxShadow: cardShadow(),
              cursor: cursorStyle(),
            }}
          >
            <Canvas
              testID="map-vector-canvas"
              draw={drawVectorMap}
              style={{
                position: "absolute",
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
              }}
            />

            <If when={hoveredRegion() != null}>
              {() => {
                const hr = hoveredRegion()!;
                const count = regionCounts()[hr.adcode] ?? 0;
                return (
                  <View
                    testID="map-hover-pill"
                    style={{
                      position: "absolute",
                      left: 10,
                      top: 10,
                      flexDirection: "row",
                      alignItems: "center",
                      gap: 6,
                      paddingHorizontal: 8,
                      paddingVertical: 4,
                      borderRadius: RADIUS.pill,
                      backgroundColor: token("popover"),
                      borderWidth: HAIRLINE,
                      borderStyle: "solid",
                      borderColor: token("border"),
                      zIndex: 8,
                    }}
                  >
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: RADIUS.pill,
                        backgroundColor: fourColorTokens()[hr.colorIndex % 4],
                      }}
                    />
                    <Text style={textStyle("caption", "foreground", "600")}>{hr.name}</Text>
                    <If when={count > 0}>
                      <Text style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "primary", "600")]}>
                        {String(count) + " 张"}
                      </Text>
                    </If>
                  </View>
                );
              }}
            </If>

            <Each of={plotted()} key="index">
              {(pt, index) => {
                const isSelected = () => selectedKey() === pointKey(pt());
                const hitSize = () => Math.max(pt().size + 12, DOT_HIT_MIN_SIZE);
                const centerX = () => pt().x + pt().size / 2;
                const centerY = () => pt().y + pt().size / 2;
                return (
                  <View
                    testID={"map-dot-" + String(index())}
                    accessible
                    role="button"
                    focusable
                    accessibilityState={{ selected: isSelected() }}
                    accessibilityLabel={
                      pointLabel(pt()) + " 照片 " + String(pt().count) + " 张"
                    }
                    onPress={() => {
                      dotPressedGuard = true;
                      setTimeout(() => {
                        dotPressedGuard = false;
                      }, 0);
                      handleSelectPoint(index(), pt());
                    }}
                    style={{
                      position: "absolute",
                      left: centerX() - hitSize() / 2,
                      top: centerY() - hitSize() / 2,
                      width: hitSize(),
                      height: hitSize(),
                      alignItems: "center",
                      justifyContent: "center",
                      cursor: "pointer",
                      zIndex: 10,
                    }}
                  >
                    <View
                      style={{
                        padding: 2,
                        borderRadius: RADIUS.pill,
                        backgroundColor: token("card"),
                        borderWidth: HAIRLINE,
                        borderStyle: "solid",
                        borderColor: isSelected() ? token("pitta-warning") : token("primary"),
                      }}
                    >
                      <View
                        style={{
                          width: pt().size,
                          height: pt().size,
                          borderRadius: RADIUS.pill,
                          backgroundColor: isSelected() ? token("pitta-warning") : token("primary"),
                        }}
                      />
                    </View>
                  </View>
                );
              }}
            </Each>

            <If when={zoom() > 1}>
              <View
                testID="map-pan-controls"
                style={{
                  position: "absolute",
                  right: 8,
                  bottom: 8,
                  flexDirection: "row",
                  gap: 2,
                  padding: 2,
                  borderRadius: RADIUS.inner,
                  backgroundColor: token("background"),
                  borderWidth: HAIRLINE,
                  borderStyle: "solid",
                  borderColor: token("border"),
                  zIndex: 12,
                }}
              >
                <Button testID="map-pan-left" label="左" size="sm" variant="ghost" onPress={() => handlePan(MAP_PAN_STEP, 0)} />
                <Button testID="map-pan-up" label="上" size="sm" variant="ghost" onPress={() => handlePan(0, MAP_PAN_STEP)} />
                <Button testID="map-pan-down" label="下" size="sm" variant="ghost" onPress={() => handlePan(0, -MAP_PAN_STEP)} />
                <Button testID="map-pan-right" label="右" size="sm" variant="ghost" onPress={() => handlePan(-MAP_PAN_STEP, 0)} />
              </View>
            </If>
          </View>

          <If when={selectedPoint() != null}>
            {() => {
              const pt = selectedPoint()!;
              const label = pointLabel(pt);
              const isFiltered = activeLocation() === label;
              return (
                <View
                  testID="map-detail-card"
                  style={[cardSurface({ padding: 10, gap: 4 }), { borderColor: token("primary") }]}
                >
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <Text testID="map-detail-title" style={textStyle("label", "foreground", "600")}>
                      {label}
                    </Text>
                    <Text style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
                      {String(pt.count) + " 张"}
                    </Text>
                    <Text style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
                      {pt.lat.toFixed(4) + ", " + pt.lng.toFixed(4)}
                    </Text>
                    <View style={{ flex: 1, minWidth: 0 }} />
                    <Button
                      testID="map-open-in-grid"
                      label="在图库查看"
                      size="sm"
                      variant="primary"
                      onPress={() => handleOpenInGrid(label)}
                    />
                    <Button
                      testID="map-filter-location"
                      label={isFiltered ? "取消筛选" : "筛选此地点"}
                      size="sm"
                      variant="secondary"
                      onPress={() => {
                        if (isFiltered) handleClearFilter();
                        else {
                          activeLocation.set(label);
                          dispatchState({ kind: "SetLocationFilter", location: label });
                        }
                      }}
                    />
                    <Button
                      testID="map-detail-close"
                      label="关闭"
                      size="sm"
                      variant="ghost"
                      onPress={() => selectedKey.set(null)}
                    />
                  </View>
                  <If when={pt.species != null && pt.species.length > 0}>
                    <View testID="map-detail-species" style={{ flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
                      <Each of={pt.species ?? []} key={(s) => s}>
                        {(s) => <Badge label={s()} tone="info" />}
                      </Each>
                    </View>
                  </If>
                </View>
              );
            }}
          </If>

          <If when={selectedPoint() == null && selectedRegion() != null}>
            {() => {
              const sr = selectedRegion()!;
              const count = regionCounts()[sr.adcode] ?? 0;
              return (
                <View
                  testID="map-region-card"
                  style={[cardSurface({ padding: 10, gap: 4 }), { borderColor: token("border") }]}
                >
                  <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                    <Text testID="map-region-title" style={textStyle("label", "foreground", "600")}>
                      {sr.name}
                    </Text>
                    <Text style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
                      {String(count) + " 张"}
                    </Text>
                    <View style={{ flex: 1, minWidth: 0 }} />
                    <Button
                      testID="map-region-close"
                      label="关闭"
                      size="sm"
                      variant="ghost"
                      onPress={() => selectedRegionAdcode.set(null)}
                    />
                  </View>
                </View>
              );
            }}
          </If>

          <Text testID="map-bounds" style={[{ fontVariant: ["tabular-nums"] }, textStyle("caption", "muted-foreground")]}>
            {boundsSummary(data().points)}
          </Text>
        </View>
      </If>
    </View>
  );
}
