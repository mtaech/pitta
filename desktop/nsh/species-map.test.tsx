// 物种名录与足迹地图视图测试：纯函数单测、空态、故事数据渲染、搜索过滤与 1366x768 布局检查。
import { expect, open, test } from "nsh/test";
import {
  filterSpecies,
  groupSpeciesByDate,
  groupSpeciesByLocation,
  normalizeSpecies,
  type SpeciesEntry,
} from "./src/shell/views/SpeciesView";
import {
  computeChinaMapRect,
  computeVectorViewport,
  computeVisibleTiles,
  hitTestRegion,
  isWithinChinaBounds,
  layoutChinaPoints,
  layoutFootprintPoints,
  layoutRegionPoints,
  normalizeFootprint,
  parseSvgPathRings,
  pointInSvgRings,
  projectMercatorToSvg,
  type MapRegionData,
  type ParsedRegion,
} from "./src/shell/views/MapView";
import { StateApi } from "pitta-native";

type ViewNode = {
  type: string;
  testID?: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: ViewNode[];
};

function flatten(nodes: ViewNode[], out: ViewNode[] = []): ViewNode[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children) flatten(n.children, out);
  }
  return out;
}

function findOverflowing(nodes: ViewNode[], maxW: number, maxH: number): string[] {
  const out: string[] = [];
  const walk = (list: ViewNode[], insideHScroll: boolean) => {
    for (const n of list) {
      if (n.hidden) continue;
      const selfOverflow =
        n.frame.x < -0.5 ||
        n.frame.y < -0.5 ||
        n.frame.x + n.frame.width > maxW + 0.5 ||
        n.frame.y + n.frame.height > maxH + 0.5 ||
        n.clipped;
      if (!insideHScroll && selfOverflow) {
        out.push(n.testID ?? n.type);
      }
      const nextInside = insideHScroll || n.testID === "map-cascade-bar";
      if (n.children) walk(n.children, nextInside);
    }
  };
  walk(nodes, false);
  return out;
}

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

test("normalizeSpecies handles invalid inputs, trims names and sorts count desc", () => {
  expect(normalizeSpecies(null)).toEqual({ total: 0, species: [] });
  expect(normalizeSpecies({ species: "bad" })).toEqual({ total: 0, species: [] });
  expect(
    normalizeSpecies({
      species: [
        { name: "  苍鹭  ", count: 2 },
        { name: "", count: 99 },
        { name: "白鹭", count: 5.9 },
        { name: "夜鹭", count: 2 },
        { name: 123, count: 4 },
        { name: "池鹭", count: -3 },
      ],
    }),
  ).toEqual({
    total: 4,
    species: [
      { name: "白鹭", count: 5 },
      { name: "夜鹭", count: 2 },
      { name: "苍鹭", count: 2 },
      { name: "池鹭", count: 0 },
    ],
  });
  expect(normalizeSpecies({ total: 7, species: [{ name: "白鹭", count: 1 }] })).toEqual({
    total: 7,
    species: [{ name: "白鹭", count: 1 }],
  });
});

test("filterSpecies matches case-insensitive substring and preserves order", () => {
  const items: SpeciesEntry[] = [
    { name: "白鹭 Egretta garzetta", count: 12 },
    { name: "苍鹭 Ardea cinerea", count: 5 },
    { name: "普通翠鸟 Alcedo atthis", count: 2 },
  ];
  expect(filterSpecies(items, "")).toEqual(items);
  expect(filterSpecies(items, "   ")).toEqual(items);
  expect(filterSpecies(items, "EGRETTA")).toEqual([items[0]]);
  expect(filterSpecies(items, "鹭")).toEqual([items[0], items[1]]);
  expect(filterSpecies(items, "不存在")).toEqual([]);
});

test("normalizeFootprint filters invalid coordinates and sorts count desc", () => {
  expect(normalizeFootprint(null)).toEqual({ total: 0, points: [] });
  expect(normalizeFootprint({ points: "bad" })).toEqual({ total: 0, points: [] });
  expect(
    normalizeFootprint({
      points: [
        { lat: 31.23, lng: 121.47, count: 3 },
        { lat: NaN, lng: 120, count: 10 },
        { lat: 95, lng: 120, count: 10 },
        { lat: 30, lng: -181, count: 10 },
        { lat: 39.9, lng: 116.4, count: 7 },
        { lat: 23.1, lng: 113.2, count: -1 },
      ],
    }),
  ).toEqual({
    total: 10,
    points: [
      { lat: 39.9, lng: 116.4, count: 7 },
      { lat: 31.23, lng: 121.47, count: 3 },
      { lat: 23.1, lng: 113.2, count: 0 },
    ],
  });
});

test("layoutFootprintPoints handles 0, 1, coincident and spread points safely", () => {
  expect(layoutFootprintPoints([], 400, 300)).toEqual([]);
  expect(layoutFootprintPoints([{ lat: 30, lng: 120, count: 1 }], 0, 300)).toEqual([]);
  expect(layoutFootprintPoints([{ lat: 30, lng: 120, count: 1 }], 400, NaN)).toEqual([]);

  const single = layoutFootprintPoints([{ lat: 30, lng: 120, count: 4 }], 400, 300);
  expect(single.length).toBe(1);
  expect(Number.isFinite(single[0].x)).toBe(true);
  expect(Number.isFinite(single[0].y)).toBe(true);
  expect(Math.abs(single[0].x + single[0].size / 2 - 200)).toBeLessThan(0.01);
  expect(Math.abs(single[0].y + single[0].size / 2 - 150)).toBeLessThan(0.01);

  const coincident = layoutFootprintPoints(
    [
      { lat: 30, lng: 120, count: 5 },
      { lat: 30, lng: 120, count: 1 },
    ],
    400,
    300,
  );
  expect(coincident.length).toBe(2);
  for (const pt of coincident) {
    expect(Number.isFinite(pt.x)).toBe(true);
    expect(Number.isFinite(pt.y)).toBe(true);
    expect(pt.x).toBeGreaterThanOrEqual(0);
    expect(pt.y).toBeGreaterThanOrEqual(0);
    expect(pt.x + pt.size).toBeLessThanOrEqual(400);
    expect(pt.y + pt.size).toBeLessThanOrEqual(300);
  }
  expect(coincident[0].size).toBeGreaterThan(coincident[1].size);

  const spread = layoutFootprintPoints(
    [
      { lat: 40, lng: 116, count: 10 },
      { lat: 20, lng: 121, count: 2 },
    ],
    400,
    300,
    20,
  );
  // 北纬更高的点应位于更小的 y（画布上方），东经更大的点应位于更大的 x（画布右侧）。
  expect(spread[0].y).toBeLessThan(spread[1].y);
  expect(spread[0].x).toBeLessThan(spread[1].x);
  for (const pt of spread) {
    expect(pt.x).toBeGreaterThanOrEqual(0);
    expect(pt.y).toBeGreaterThanOrEqual(0);
    expect(pt.x + pt.size).toBeLessThanOrEqual(400);
    expect(pt.y + pt.size).toBeLessThanOrEqual(300);
  }
});

test("shell shows empty states for species and map views", async () => {
  const app = await open("./App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.birdingOverview": null,
        "StateApi.birdingPending": null,
        "StateApi.birdingConfirmed": null,
        "StateApi.birdingTimeline": null,
        "StateApi.birdingRegions": null,
      },
    },
  } as any);
  await app.press("id:rail-view-species");
  await app.waitFor("id:species-view");
  expect(app.shows("id:species-empty-state")).toBe(true);
  expect(app.texts()).toContain("暂无物种记录");
  expect(app.texts()).toContain("共 0 种");

  await app.press("id:rail-view-map");
  await app.waitFor("id:map-view");
  expect(app.shows("id:map-empty-state")).toBe(true);
  expect(app.texts()).toContain("暂无足迹数据");
  expect(app.texts()).toContain("共 0 张");
  expect(app.texts()).toContain("0 个点位");
});

test("species story renders populated list and filters by search", async () => {
  const app = await open("./species-story.tsx", { width: 520, height: 360, platform: "linux" as const });
  expect(app.shows("id:species-view")).toBe(true);
  expect(app.shows("id:species-empty-state")).toBe(false);
  expect(app.texts()).toContain("共 3 种");
  expect(app.shows("id:species-row-0")).toBe(true);
  expect(app.shows("id:species-row-1")).toBe(true);
  expect(app.shows("id:species-row-2")).toBe(true);
  expect(app.texts()).toContain("白鹭 Egretta garzetta");
  expect(app.texts()).toContain("12 张");

  await app.type("id:species-search-input", "alcedo");
  await app.waitUntil(() => !app.shows("id:species-row-1"), { timeout: 3000 });
  expect(app.shows("id:species-row-0")).toBe(true);
  expect(app.texts()).toContain("普通翠鸟 Alcedo atthis");
  expect(app.texts()).toContain("匹配 1 种");

  await app.press("id:species-search-clear");
  await app.waitUntil(() => app.shows("id:species-row-2"), { timeout: 3000 });
  expect(app.shows("id:species-no-match-state")).toBe(false);

  await app.type("id:species-search-input", "zzzzzz");
  await app.waitFor("id:species-no-match-state");
  expect(app.texts()).toContain("没有匹配的物种");
});

test("map story renders scatter dots and counts without clipping", async () => {
  const app = await open("./map-story.tsx", { width: 520, height: 360, platform: "linux" as const });
  expect(app.shows("id:map-view")).toBe(true);
  expect(app.shows("id:map-empty-state")).toBe(false);
  expect(app.texts()).toContain("共 10 张");
  expect(app.texts()).toContain("3 个点位");
  expect(app.shows("id:map-canvas")).toBe(true);
  expect(app.shows("id:map-dot-0")).toBe(true);
  expect(app.shows("id:map-dot-1")).toBe(true);
  expect(app.shows("id:map-dot-2")).toBe(true);
  expect(app.shows("id:map-bounds")).toBe(true);
  expect(findOverflowing(app.layoutTree() as ViewNode[], 520, 360)).toEqual([]);
});

test("species and map views fit 1366x768 without overflow", async () => {
  const app = await open("./App.tsx", WIDE);

  await app.press("id:rail-view-species");
  await app.waitFor("id:species-view");
  expect(findOverflowing(app.layoutTree() as ViewNode[], 1366, 768)).toEqual([]);

  await app.press("id:rail-view-map");
  await app.waitFor("id:map-view");
  expect(findOverflowing(app.layoutTree() as ViewNode[], 1366, 768)).toEqual([]);
});

test("normalizeSpecies and filterSpecies support enriched metadata fields", () => {
  const norm = normalizeSpecies({
    species: [
      { name: "朱鹮", count: 3, latinName: "Nipponia nippon", family: "鹮科", isLifer: true, protection: "国家一级" },
      { name: "白鹭", count: 10, latinName: "Egretta garzetta", family: "鹭科" },
    ],
  });
  expect(norm.total).toBe(2);
  expect(norm.species[1]).toEqual({
    name: "朱鹮",
    count: 3,
    latinName: "Nipponia nippon",
    family: "鹮科",
    isLifer: true,
    protection: "国家一级",
  });
  expect(filterSpecies(norm.species, "nipponia").map((s) => s.name)).toEqual(["朱鹮"]);
  expect(filterSpecies(norm.species, "鹭科").map((s) => s.name)).toEqual(["白鹭"]);
  expect(filterSpecies(norm.species, "", "lifer").map((s) => s.name)).toEqual(["朱鹮"]);
  expect(filterSpecies(norm.species, "", "protected").map((s) => s.name)).toEqual(["朱鹮"]);
});

test("normalizeFootprint preserves locationName and species and China projection handles zoom", () => {
  const fp = normalizeFootprint({
    points: [
      { lat: 33.2, lng: 107.5, count: 4, locationName: "洋县朱鹮保护区", species: ["朱鹮", "白鹭"] },
      { lat: 39.9, lng: 116.4, count: 8, locationName: "北京圆明园" },
    ],
  });
  expect(fp.points[0].locationName).toBe("北京圆明园");
  expect(fp.points[1].locationName).toBe("洋县朱鹮保护区");
  expect(fp.points[1].species).toEqual(["朱鹮", "白鹭"]);

  const baseRect = computeChinaMapRect(600, 400, 1, 0, 0);
  const zoomedRect = computeChinaMapRect(600, 400, 2, 10, -10);
  expect(Math.abs(zoomedRect.width - baseRect.width * 2)).toBeLessThan(0.1);
  expect(Math.abs(zoomedRect.height - baseRect.height * 2)).toBeLessThan(0.1);

  const pts = layoutChinaPoints(fp.points, 600, 400, 1, 0, 0);
  expect(pts.length).toBe(2);
  // 北京 (39.9N, 116.4E) 应在洋县 (33.2N, 107.5E) 的东北方（更大的 x，更小的 y）。
  expect(pts[0].x).toBeGreaterThan(pts[1].x);
  expect(pts[0].y).toBeLessThan(pts[1].y);

  // 境外坐标不钳制到底图边界。
  expect(isWithinChinaBounds(39.9, 116.4)).toBe(true);
  expect(isWithinChinaBounds(51.5, -0.1)).toBe(false);
  expect(isWithinChinaBounds(35.7, 139.7)).toBe(false);
  const mixed = layoutChinaPoints(
    [
      { lat: 51.5, lng: -0.1, count: 5, locationName: "London" },
      { lat: 39.9, lng: 116.4, count: 2, locationName: "Beijing" },
    ],
    600,
    400,
    1,
    0,
    0,
  );
  expect(mixed.length).toBe(1);
  expect(mixed[0].locationName).toBe("Beijing");
});

test("map story renders vector China canvas, zoom controls and detail card on click", async () => {
  const app = await open("./map-story.tsx", { width: 640, height: 420, platform: "linux" as const });
  await app.waitFor("id:map-vector-canvas", { timeout: 5000 });
  await app.wait(60);
  expect(app.shows("id:map-crumb-100000")).toBe(true);
  expect(app.shows("id:map-zoom-in")).toBe(true);
  expect(app.shows("id:map-zoom-out")).toBe(true);
  expect(app.shows("id:map-zoom-reset")).toBe(true);

  // 校验北京点位 (map-dot-0) 中心与真实 map-canvas 尺寸下的 Web Mercator 投影一致（未卡在 320x220 兜底值）。
  const nodes = flatten(app.layoutTree() as ViewNode[]);
  const canvasNode = nodes.find((n) => n.testID === "map-canvas");
  const dot0Node = nodes.find((n) => n.testID === "map-dot-0");
  expect(canvasNode != null && dot0Node != null).toBe(true);
  const country = StateApi.mapRegion("100000") as {
    ok?: boolean;
    width?: number;
    height?: number;
    mercator?: { scale: number; tx: number; ty: number };
  };
  expect(country?.ok && country.mercator != null).toBe(true);
  const vp = computeVectorViewport(
    canvasNode!.frame.width,
    canvasNode!.frame.height,
    country.width ?? 800,
    country.height ?? 600,
    1,
    0,
    0,
  );
  const bjSvg = projectMercatorToSvg(39.9042, 116.4074, country.mercator!)!;
  const expectedCx = vp.x + bjSvg.x * vp.scale;
  const expectedCy = vp.y + bjSvg.y * vp.scale;
  const actualCx = dot0Node!.frame.x + dot0Node!.frame.width / 2 - canvasNode!.frame.x;
  const actualCy = dot0Node!.frame.y + dot0Node!.frame.height / 2 - canvasNode!.frame.y;
  expect(Math.abs(actualCx - expectedCx)).toBeLessThan(2);
  expect(Math.abs(actualCy - expectedCy)).toBeLessThan(2);

  await app.press("id:map-zoom-in");
  await app.wait(60);
  expect(app.texts()).toContain("150%");
  expect(app.shows("id:map-pan-controls")).toBe(true);

  await app.press("id:map-zoom-reset");
  await app.wait(60);
  expect(app.texts()).toContain("100%");

  await app.press("id:map-dot-0");
  await app.waitFor("id:map-detail-card", { timeout: 3000 });
  expect(app.shows("id:map-open-in-grid")).toBe(true);
  expect(app.shows("id:map-active-filter")).toBe(true);
  await app.press("id:map-clear-filter");
  await app.wait(60);
  expect(app.shows("id:map-active-filter")).toBe(false);
});

test("vector map helpers project Mercator coords, parse rings and prefer nested regions", () => {
  const merc = { scale: 400, tx: -350, ty: 450 };
  const bj = projectMercatorToSvg(39.9042, 116.4074, merc);
  const sh = projectMercatorToSvg(31.2304, 121.4737, merc);
  expect(bj != null && sh != null).toBe(true);
  expect(bj!.x).toBeLessThan(sh!.x);
  expect(bj!.y).toBeLessThan(sh!.y);
  expect(projectMercatorToSvg(NaN, 120, merc)).toBe(null);

  const rings = parseSvgPathRings("M0,0L100,0L100,100L0,100Z M20,20L40,20L40,40L20,40Z");
  expect(rings.length).toBe(2);
  // Outside hole -> inside; inside hole -> even-odd false.
  expect(pointInSvgRings(10, 10, rings, [0, 0, 100, 100])).toBe(true);
  expect(pointInSvgRings(30, 30, rings, [0, 0, 100, 100])).toBe(false);
  expect(pointInSvgRings(150, 50, rings, [0, 0, 100, 100])).toBe(false);

  const outer: ParsedRegion = {
    adcode: "130000",
    name: "河北省",
    level: "province",
    hasMap: true,
    colorIndex: 0,
    labelPos: [50, 50],
    bbox: [0, 0, 100, 100],
    d: "M0,0L100,0L100,100L0,100Z",
    rings: parseSvgPathRings("M0,0L100,0L100,100L0,100Z"),
    bboxArea: 10000,
    path2d: null,
  };
  const inner: ParsedRegion = {
    adcode: "110000",
    name: "北京市",
    level: "province",
    hasMap: true,
    colorIndex: 1,
    labelPos: [30, 30],
    bbox: [20, 20, 40, 40],
    d: "M20,20L40,20L40,40L20,40Z",
    rings: parseSvgPathRings("M20,20L40,20L40,40L20,40Z"),
    bboxArea: 400,
    path2d: null,
  };
  expect(hitTestRegion(30, 30, [outer, inner])?.adcode).toBe("110000");
  expect(hitTestRegion(10, 10, [outer, inner])?.adcode).toBe("130000");
  expect(hitTestRegion(120, 120, [outer, inner])).toBe(null);

  const fakeRegion: MapRegionData = {
    adcode: "100000",
    name: "全国",
    level: "country",
    parent: null,
    ancestors: [{ adcode: "100000", name: "全国", level: "country" }],
    width: 800,
    height: 600,
    mercator: merc,
    bounds: { lngMin: 73.5, lngMax: 135.1, latMin: 3.8, latMax: 53.6 },
    center: [104, 35],
    regions: [],
    borders: [],
  };
  const plotted = layoutRegionPoints(
    [
      { lat: 39.9, lng: 116.4, count: 8 },
      { lat: 23.1, lng: 113.2, count: 2 },
      { lat: 51.5, lng: -0.1, count: 5 },
    ],
    fakeRegion,
    800,
    600,
    1,
    0,
    0,
  );
  expect(plotted.length).toBe(2);
  expect(plotted[0].x).toBeGreaterThan(plotted[1].x);
  expect(plotted[0].y).toBeLessThan(plotted[1].y);

  // Tile grid math: fourcolor returns empty; road/terrain return valid bounded tile ranges <= 36.
  const vp = computeVectorViewport(800, 600, 800, 600, 1, 0, 0);
  expect(computeVisibleTiles(fakeRegion, vp, 800, 600, "fourcolor")).toEqual([]);
  const roadTiles = computeVisibleTiles(fakeRegion, vp, 800, 600, "road");
  expect(roadTiles.length).toBeGreaterThan(0);
  expect(roadTiles.length).toBeLessThanOrEqual(36);
  for (const t of roadTiles) {
    const limit = 2 ** t.z;
    expect(t.z).toBeGreaterThanOrEqual(3);
    expect(t.x).toBeGreaterThanOrEqual(0);
    expect(t.x).toBeLessThan(limit);
    expect(t.y).toBeGreaterThanOrEqual(0);
    expect(t.y).toBeLessThan(limit);
    expect(t.sw).toBeGreaterThan(0);
    expect(t.sh).toBeGreaterThan(0);
  }
  const terrainTiles = computeVisibleTiles(fakeRegion, vp, 800, 600, "terrain");
  expect(terrainTiles.length).toBeGreaterThan(0);
  expect(terrainTiles.length).toBeLessThanOrEqual(36);
});

test("vector map supports 3-level cascade (province -> city -> district) and layer switcher", async () => {
  const app = await open("./map-story.tsx", { width: 640, height: 420, platform: "linux" as const });
  await app.waitFor("id:map-vector-canvas", { timeout: 5000 });
  await app.waitFor("id:map-cascade-bar", { timeout: 3000 });
  expect(app.shows("id:map-layer-fourcolor")).toBe(true);
  expect(app.shows("id:map-layer-road")).toBe(true);
  expect(app.shows("id:map-layer-terrain")).toBe(true);

  // Level 1 -> Level 2: click Jiangsu (320000) directly on canvas.
  const canvasNode = flatten(app.layoutTree() as ViewNode[]).find((n) => n.testID === "map-canvas");
  expect(canvasNode != null).toBe(true);
  const country = StateApi.mapRegion("100000") as {
    ok?: boolean;
    width?: number;
    height?: number;
    regions?: { adcode?: string; name?: string; labelPos?: [number, number] }[];
  };
  expect(country?.ok).toBe(true);
  const js = country.regions?.find((r) => r.adcode === "320000");
  expect(js?.labelPos != null).toBe(true);
  const vp = computeVectorViewport(
    canvasNode!.frame.width,
    canvasNode!.frame.height,
    country.width ?? 800,
    country.height ?? 600,
    1,
    0,
    0,
  );
  await app.press("id:map-canvas", {
    position: {
      x: vp.x + js!.labelPos![0] * vp.scale,
      y: vp.y + js!.labelPos![1] * vp.scale,
    },
  });
  await app.waitFor("id:map-crumb-320000", { timeout: 3000 });
  expect(app.shows("id:map-drill-up")).toBe(true);
  expect(app.shows("id:map-child-320100")).toBe(true);

  // Level 2 -> Level 3: click Nanjing chip (320100).
  await app.press("id:map-child-320100");
  await app.waitFor("id:map-crumb-320100", { timeout: 3000 });
  await app.waitFor("id:map-child-320102", { timeout: 3000 });

  // Level 3 leaf: click Xuanwu District chip (320102).
  await app.press("id:map-child-320102");
  await app.waitFor("id:map-region-card", { timeout: 3000 });
  expect(app.texts()).toContain("玄武区");

  // Switch basemap layers without errors.
  await app.press("id:map-layer-road");
  await app.wait(60);
  await app.press("id:map-layer-terrain");
  await app.wait(60);
  await app.press("id:map-layer-fourcolor");
  await app.wait(60);

  expect(findOverflowing(app.layoutTree() as ViewNode[], 640, 420)).toEqual([]);

  // Return straight to national level via breadcrumb.
  await app.press("id:map-crumb-100000");
  await app.waitUntil(() => !app.shows("id:map-drill-up"), { timeout: 3000 });
  expect(app.shows("id:map-crumb-100000")).toBe(true);
});

test("normalizeSpecies, filterSpecies and grouping helpers handle stats, review, date and locations", () => {
  const norm = normalizeSpecies({
    total: 2,
    photoCount: 7,
    liferSpeciesCount: 1,
    unverifiedSpeciesCount: 1,
    species: [
      {
        name: "红胁蓝尾鸲",
        count: 5,
        latinName: "Tarsiger cyanurus",
        family: "鹟科",
        isLifer: true,
        days: 3,
        firstDate: "2026-10-20",
        lastDate: "2026-10-24",
        confidence: 0.92,
        verified: false,
        verifiedCount: 2,
        needsReviewCount: 3,
        locations: ["扎龙湿地", "圆明园"],
        samples: [
          { index: 0, path: "/p/0.jpg", thumbPath: null },
          { index: 1, path: "/p/1.jpg", thumbPath: null },
          { index: 2, path: "/p/2.jpg", thumbPath: null },
          { index: 3, path: "/p/3.jpg", thumbPath: null },
        ],
      },
      {
        name: "黄腰柳莺",
        count: 2,
        latinName: "Phylloscopus proregulus",
        family: "柳莺科",
        days: 1,
        firstDate: "2026-11-01",
        lastDate: "2026-11-01",
        confidence: 95,
        verified: true,
        verifiedCount: 2,
        needsReviewCount: 0,
        locations: ["圆明园"],
        samples: [{ index: 4, path: "/p/4.jpg", thumbPath: null }],
      },
    ],
  });
  expect(norm.photoCount).toBe(7);
  expect(norm.liferSpeciesCount).toBe(1);
  expect(norm.unverifiedSpeciesCount).toBe(1);
  expect(norm.species[0].confidence).toBe(92);
  expect(norm.species[1].confidence).toBe(95);
  expect(norm.species[0].samples?.length).toBe(4);
  expect(filterSpecies(norm.species, "", "review").map((s) => s.name)).toEqual(["红胁蓝尾鸲"]);
  expect(filterSpecies(norm.species, "", "all", null, "date").map((s) => s.name)).toEqual(["黄腰柳莺", "红胁蓝尾鸲"]);
  expect(filterSpecies(norm.species, "扎龙").map((s) => s.name)).toEqual(["红胁蓝尾鸲"]);

  const dateGroups = groupSpeciesByDate(norm.species);
  expect(dateGroups.map((g) => g.key)).toEqual(["2026-11-01", "2026-10-24"]);

  const locGroups = groupSpeciesByLocation(norm.species);
  expect(locGroups[0].key).toBe("圆明园");
  expect(locGroups[0].species.length).toBe(2);
  expect(locGroups[1].key).toBe("扎龙湿地");
});

test("populated species card wall renders 1+3 thumbs, dispatches confirm/rename/exclude, switches tabs and fits 1366x768", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux" as const,
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 6, visible: 6, selected: 0, revision: 1, viewMode: "grid" },
        "StateApi.shell": {
          photoCount: 6,
          visible: 6,
          selectedCount: 0,
          revision: 1,
          viewMode: "grid",
        },
        "StateApi.birdingOverview": null,
        "StateApi.birdingPending": null,
        "StateApi.birdingConfirmed": null,
        "StateApi.birdingTimeline": null,
        "StateApi.birdingRegions": null,
        "StateApi.species": {
          total: 2,
          photoCount: 6,
          liferSpeciesCount: 1,
          unverifiedSpeciesCount: 1,
          species: [
            {
              name: "黑领噪鹛",
              count: 4,
              latinName: "Pterorhinus pectoralis",
              family: "噪鹛科",
              isLifer: true,
              days: 2,
              firstDate: "2026-08-30",
              lastDate: "2026-09-01",
              confidence: 96,
              verified: false,
              verifiedCount: 1,
              needsReviewCount: 3,
              locations: ["西双版纳"],
              samples: [
                { index: 0, path: "/p/0.jpg", thumbPath: null },
                { index: 1, path: "/p/1.jpg", thumbPath: null },
                { index: 2, path: "/p/2.jpg", thumbPath: null },
                { index: 3, path: "/p/3.jpg", thumbPath: null },
              ],
            },
            {
              name: "白鹭",
              count: 2,
              latinName: "Egretta garzetta",
              family: "鹭科",
              days: 1,
              firstDate: "2026-08-15",
              lastDate: "2026-08-15",
              confidence: 99,
              verified: true,
              verifiedCount: 2,
              needsReviewCount: 0,
              locations: ["扎龙湿地"],
              samples: [{ index: 4, path: "/p/4.jpg", thumbPath: null }],
            },
          ],
        },
        "PluginApi.catalogSearch": {
          query: "",
          limit: 12,
          source: "builtin",
          items: [
            { cnName: "小黑领噪鹛", latinName: "Garrulax monileger", family: "噪鹛科", protection: null },
          ],
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, affected: 1, revision: 2, domains: ["library", "pipeline", "view"] };
        },
      },
    },
  } as any);

  await app.press("id:rail-view-species");
  await app.waitFor("id:species-list");

  expect(app.shows("id:species-cover-0")).toBe(true);
  expect(app.shows("id:species-sub-0-0")).toBe(true);
  expect(app.shows("id:species-sub-0-1")).toBe(true);
  expect(app.shows("id:species-sub-0-2")).toBe(true);
  expect(app.shows("id:species-shortcut-bar")).toBe(true);

  const bad = flatten(app.layoutTree() as ViewNode[]).filter(
    (n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped),
  );
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);

  await app.press("id:species-confirm-0");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "ConfirmSpecies" && c.species === "黑领噪鹛")).toBe(true);

  await app.press("id:species-rename-0");
  await app.waitFor("id:species-rename-modal");
  await app.press("id:species-rename-cand-0");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "RenameSpecies" && c.species === "黑领噪鹛" && c.targetSpecies === "小黑领噪鹛")).toBe(true);

  await app.press("id:species-exclude-0");
  await app.wait(60);
  expect(calls.some((c) => c.kind === "ExcludeSpecies" && c.species === "黑领噪鹛")).toBe(true);

  await app.press("id:species-tab-timeline");
  await app.waitFor("id:species-timeline-list");
  expect(app.texts()).toContain("2026-09-01");

  await app.press("id:species-tab-region");
  await app.waitFor("id:species-region-list");
  expect(app.texts()).toContain("西双版纳");
});

test("five-dimensional birding stats contract: overview, pending 1+3 wall with focused primary button, lifelist detail, timeline chart, region drilldown and 1366x768 layout", async () => {
  const decideCalls: Record<string, unknown>[] = [];
  const overrideCalls: Record<string, unknown>[] = [];
  const regionQueries: [string, string][] = [];

  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux" as const,
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 8, visible: 8, selected: 0, revision: 1, viewMode: "grid" },
        "StateApi.shell": {
          photoCount: 8,
          visible: 8,
          selectedCount: 0,
          revision: 1,
          viewMode: "grid",
        },
        "StateApi.birdingOverview": {
          confirmedSpeciesCount: 12,
          pendingSpeciesCount: 2,
          rejectedSpeciesCount: 1,
          thisYearNewSpeciesCount: 5,
          currentYear: 2026,
          totalDays: 14,
          totalPlaces: 6,
          totalPhotos: 120,
          protectedSpeciesCount: 3,
          class1Count: 1,
          class2Count: 2,
          availableYears: [2026, 2025],
          recentSpecies: [
            {
              speciesKey: "alcedo_atthis",
              name: "普通翠鸟",
              latinName: "Alcedo atthis",
              enName: "Common Kingfisher",
              family: "翠鸟科",
              protection: null,
              photoCount: 18,
              importedCount: 0,
              recordCount: 3,
              days: 3,
              firstDate: "2026-03-02",
              lastDate: "2026-04-10",
              places: ["圆明园"],
              mainSample: null,
            },
          ],
        },
        "StateApi.birdingPending": {
          pendingCount: 2,
          rejectedCount: 1,
          pending: [
            {
              speciesKey: "nipponia_nippon",
              name: "朱鹮",
              latinName: "Nipponia nippon",
              enName: "Crested Ibis",
              family: "鹮科",
              protection: "国家一级",
              photoCount: 5,
              days: 2,
              firstDate: "2026-04-01",
              lastDate: "2026-04-02",
              confidence: 97,
              places: ["洋县"],
              mainSample: { photoKey: "p0", path: "/p/0.jpg", thumbPath: null, date: "2026-04-01", place: "洋县", confidence: 97, itemIndex: 0 },
              extraSamples: [
                { photoKey: "p1", path: "/p/1.jpg", thumbPath: null, date: "2026-04-01", place: "洋县", confidence: 95, itemIndex: 1 },
                { photoKey: "p2", path: "/p/2.jpg", thumbPath: null, date: "2026-04-02", place: "洋县", confidence: 93, itemIndex: 2 },
                { photoKey: "p3", path: "/p/3.jpg", thumbPath: null, date: "2026-04-02", place: "洋县", confidence: 91, itemIndex: 3 },
              ],
              samples: [],
            },
            {
              speciesKey: "tarsiger_cyanurus",
              name: "红胁蓝尾鸲",
              latinName: "Tarsiger cyanurus",
              enName: "Red-flanked Bluetail",
              family: "鹟科",
              protection: null,
              photoCount: 2,
              days: 1,
              firstDate: "2026-04-05",
              lastDate: "2026-04-05",
              confidence: 90,
              places: ["圆明园"],
              mainSample: { photoKey: "p4", path: "/p/4.jpg", thumbPath: null, date: "2026-04-05", place: "圆明园", confidence: 90, itemIndex: 4 },
              extraSamples: [],
              samples: [],
            },
          ],
          rejected: [
            {
              speciesKey: "passer_montanus",
              name: "树麻雀",
              latinName: "Passer montanus",
              photoCount: 3,
              firstDate: "2026-03-20",
              lastDate: "2026-03-20",
              rejectedAt: "2026-04-01T10:00:00Z",
              mainSample: null,
            },
          ],
        },
        "StateApi.birdingConfirmed": {
          total: 1,
          species: [
            {
              speciesKey: "alcedo_atthis",
              name: "普通翠鸟",
              latinName: "Alcedo atthis",
              enName: "Common Kingfisher",
              family: "翠鸟科",
              protection: null,
              photoCount: 18,
              importedCount: 0,
              recordCount: 2,
              days: 2,
              firstDate: "2026-03-02",
              lastDate: "2026-04-10",
              places: ["圆明园", "奥森"],
              mainSample: null,
            },
          ],
        },
        "StateApi.birdingSpeciesDetail": {
          found: true,
          speciesKey: "alcedo_atthis",
          name: "普通翠鸟",
          latinName: "Alcedo atthis",
          enName: "Common Kingfisher",
          family: "翠鸟科",
          protection: null,
          photoCount: 18,
          importedCount: 0,
          days: 2,
          firstDate: "2026-03-02",
          lastDate: "2026-04-10",
          records: [
            { speciesKey: "alcedo_atthis", day: "2026-04-10", place: "圆明园", province: "北京市", country: "中国", photoCount: 10, importedCount: 0, maxConfidence: 98, samples: [] },
            { speciesKey: "alcedo_atthis", day: "2026-03-02", place: "奥森", province: "北京市", country: "中国", photoCount: 8, importedCount: 0, maxConfidence: 95, samples: [] },
          ],
          overrides: [
            { speciesKey: "alcedo_atthis", day: "2026-02-01", place: "玉渊潭", action: "excluded", targetSpeciesKey: null, targetDisplay: null, updatedAt: "2026-02-02" },
          ],
        },
        "StateApi.birdingTimeline": {
          year: 2026,
          availableYears: [2026, 2025],
          yearTotalNewSpecies: 2,
          months: [
            {
              month: 4,
              newSpeciesCount: 2,
              species: [
                { speciesKey: "nipponia_nippon", name: "朱鹮", latinName: "Nipponia nippon", protection: "国家一级", firstDate: "2026-04-01", place: "洋县", photoCount: 5, mainSample: null },
              ],
            },
          ],
        },
        "StateApi.birdingRegions": (country: string, province: string) => {
          regionQueries.push([country, province]);
          return {
            countries: [
              {
                country: "中国",
                speciesCount: 12,
                photoCount: 120,
                recordCount: 20,
                provinces: [
                  { province: "陕西省", country: "中国", speciesCount: 4, photoCount: 30, recordCount: 5, places: ["洋县"] },
                ],
              },
            ],
            selectedCountry: country || null,
            selectedProvince: province || null,
            species: [
              {
                speciesKey: "nipponia_nippon",
                name: "朱鹮",
                latinName: "Nipponia nippon",
                enName: "Crested Ibis",
                order: "鹈形目",
                family: "鹮科",
                taxonOrder: 2100,
                protection: "国家一级",
                photoCount: 5,
                importedCount: 0,
                recordCount: 2,
                days: 2,
                firstDate: "2026-04-01",
                lastDate: "2026-04-02",
                places: ["洋县"],
                mainSample: null,
              },
              {
                speciesKey: "spilopelia_chinensis",
                name: "珠颈斑鸠",
                latinName: "Spilopelia chinensis",
                enName: "Spotted Dove",
                order: "鸽形目",
                family: "鸠鸽科",
                taxonOrder: 1200,
                protection: null,
                photoCount: 0,
                importedCount: 11,
                recordCount: 11,
                days: 9,
                firstDate: "2025-03-10",
                lastDate: "2026-04-01",
                places: ["洋县"],
                mainSample: null,
              },
            ],
          };
        },
        "StateApi.birdingDecideSpecies": (raw: string) => {
          const parsed = JSON.parse(raw) as Record<string, unknown>;
          decideCalls.push(parsed);
          return { ok: true, action: parsed.action, speciesKey: parsed.speciesKey, affectedPhotos: 5, revision: 2 };
        },
        "StateApi.birdingOverrideRecord": (raw: string) => {
          const parsed = JSON.parse(raw) as Record<string, unknown>;
          overrideCalls.push(parsed);
          return { ok: true, action: parsed.action, speciesKey: parsed.speciesKey, day: parsed.day, place: parsed.place, affectedPhotos: 10, revision: 3 };
        },
      },
    },
  } as any);

  await app.press("id:rail-view-species");
  await app.waitFor("id:species-list");

  // 1. 新鸟种(2) 卡片墙与已排除折叠区，仅当前聚焦卡高亮主色「是」按钮
  expect(app.texts()).toContain("新鸟种(2)");
  expect(app.shows("id:species-cover-0")).toBe(true);
  expect(app.shows("id:species-sub-0-0")).toBe(true);
  expect(app.shows("id:species-sub-0-1")).toBe(true);
  expect(app.shows("id:species-sub-0-2")).toBe(true);
  expect(app.shows("id:species-rejected-section")).toBe(true);
  const confirm0Style = app.viewStyle("id:species-confirm-0") as { backgroundColor?: unknown } | null;
  const confirm1Style = app.viewStyle("id:species-confirm-1") as { backgroundColor?: unknown } | null;
  if (confirm0Style?.backgroundColor != null && confirm1Style?.backgroundColor != null) {
    expect(confirm0Style.backgroundColor).not.toEqual(confirm1Style.backgroundColor);
  }

  await app.press("id:species-confirm-0");
  await app.wait(60);
  expect(decideCalls.some((c) => c.action === "accept" && c.speciesKey === "nipponia_nippon")).toBe(true);

  await app.press("id:species-rejected-toggle");
  await app.waitFor("id:species-unreject-0");
  await app.press("id:species-unreject-0");
  await app.wait(60);
  expect(decideCalls.some((c) => c.action === "unreject" && c.speciesKey === "passer_montanus")).toBe(true);

  // 2. 总览 Tab
  await app.press("id:species-tab-overview");
  await app.waitFor("id:species-overview-panel");
  expect(app.texts()).toContain("已确认生涯鸟种");
  expect(app.texts()).toContain("一级 1 / 二级 2");

  // 3. 生涯鸟种 -> 单物种观鸟记录详情 -> 单条排除/恢复
  await app.press("id:species-tab-lifelist");
  await app.waitFor("id:species-lifelist-row-0");
  await app.press("id:species-lifelist-row-0");
  await app.waitFor("id:species-detail-view");
  expect(app.texts()).toContain("2026-04-10 / 圆明园");
  await app.press("id:species-record-exclude-0");
  await app.wait(60);
  expect(overrideCalls.some((c) => c.action === "exclude" && c.speciesKey === "alcedo_atthis" && c.day === "2026-04-10")).toBe(true);
  await app.press("id:species-override-clear-0");
  await app.wait(60);
  expect(overrideCalls.some((c) => c.action === "clear" && c.speciesKey === "alcedo_atthis" && c.day === "2026-02-01")).toBe(true);

  // 4. 时间 Tab 1-12 月柱状图与月份下钻
  await app.press("id:species-tab-timeline");
  await app.waitFor("id:species-timeline-chart");
  await app.press("id:species-month-bar-4");
  await app.waitFor("id:species-month-drilldown");
  expect(app.texts()).toContain("朱鹮");

  // 5. 地区 Tab 国家 -> 省州 -> 地点 -> 仿观鸟记录中心结构化鸟种列表
  await app.press("id:species-tab-region");
  await app.waitFor("id:species-country-0");
  await app.press("id:species-country-0");
  await app.waitFor("id:species-province-0");
  await app.press("id:species-province-0");
  await app.waitFor("id:species-region-species");
  await app.waitFor("id:species-region-table-header");
  await app.waitFor("id:species-region-sp-0");
  const regionTexts = app.texts();
  expect(regionTexts).toContain("朱鹮");
  expect(regionTexts).toContain("珠颈斑鸠");
  expect(regionTexts).toContain("11 次");
  expect(regionTexts).toContain("5 张");
  expect(regionTexts).toContain("鹮科");
  expect(regionTexts).toContain("2026-04-01");
  expect(regionTexts).toContain("洋县");

  // 保护种筛选与恢复「全部」
  await app.press("id:species-region-filter-protected");
  await app.wait(40);
  expect(app.texts()).toContain("所见鸟种 (1 / 2)");
  await app.press("id:species-region-filter-all");
  await app.wait(40);

  // 点击地区列表行进入单物种详情，返回后回到「地区」Tab
  await app.press("id:species-region-sp-0");
  await app.waitFor("id:species-detail-view");
  expect(app.texts()).toContain("返回地区");
  await app.press("id:species-detail-back");
  await app.waitFor("id:species-region-species");

  // 1366x768 零溢出验证
  const bad = flatten(app.layoutTree() as ViewNode[]).filter(
    (n) => !n.hidden && (n.frame.x < -0.5 || n.frame.y < -0.5 || n.frame.x + n.frame.width > 1366.5 || n.frame.y + n.frame.height > 768.5 || n.clipped),
  );
  expect(bad.map((n) => n.testID ?? n.type)).toEqual([]);
});

test("SpeciesView pending tab isolates X/R/Enter/Arrows from PhotoBrowser so background selected photos are never mutated", async () => {
  const stateCalls: Record<string, unknown>[] = [];
  const decideCalls: Record<string, unknown>[] = [];

  const app = await open("./App.tsx", {
    width: 1366,
    height: 768,
    platform: "linux" as const,
    modules: {
      "pitta-native": {
        "StateApi.snapshot": { items: 4, visible: 4, selected: 1, revision: 1, viewMode: "grid" },
        "StateApi.shell": {
          photoCount: 4,
          visible: 4,
          selectedCount: 1,
          revision: 1,
          viewMode: "grid",
        },
        "StateApi.birdingOverview": {
          confirmedSpeciesCount: 0,
          pendingSpeciesCount: 2,
          rejectedSpeciesCount: 0,
          thisYearNewSpeciesCount: 2,
          currentYear: 2026,
          totalDays: 1,
          totalPlaces: 1,
          totalPhotos: 4,
          protectedSpeciesCount: 1,
          class1Count: 1,
          class2Count: 0,
          availableYears: [2026],
          recentSpecies: [],
        },
        "StateApi.birdingPending": {
          pendingCount: 2,
          rejectedCount: 0,
          pending: [
            {
              speciesKey: "nipponia_nippon",
              name: "朱鹮",
              latinName: "Nipponia nippon",
              enName: "Crested Ibis",
              family: "鹮科",
              protection: "国家一级",
              photoCount: 2,
              days: 1,
              firstDate: "2026-04-01",
              lastDate: "2026-04-01",
              confidence: 96,
              places: ["洋县"],
              mainSample: null,
              extraSamples: [],
              samples: [],
            },
            {
              speciesKey: "tarsiger_cyanurus",
              name: "红胁蓝尾鸲",
              latinName: "Tarsiger cyanurus",
              enName: "Red-flanked Bluetail",
              family: "鹟科",
              protection: null,
              photoCount: 2,
              days: 1,
              firstDate: "2026-04-02",
              lastDate: "2026-04-02",
              confidence: 91,
              places: ["圆明园"],
              mainSample: null,
              extraSamples: [],
              samples: [],
            },
          ],
          rejected: [],
        },
        "StateApi.birdingConfirmed": { total: 0, species: [] },
        "StateApi.birdingTimeline": { year: 2026, availableYears: [2026], yearTotalNewSpecies: 0, months: [] },
        "StateApi.birdingRegions": { countries: [], selectedCountry: null, selectedProvince: null, species: [] },
        "StateApi.birdingDecideSpecies": (raw: string) => {
          const parsed = JSON.parse(raw) as Record<string, unknown>;
          decideCalls.push(parsed);
          return { ok: true, action: parsed.action, speciesKey: parsed.speciesKey, affectedPhotos: 2, revision: 2 };
        },
        "StateApi.dispatch": (raw: string) => {
          stateCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.press("id:rail-view-species");
  await app.waitFor("id:species-list", { timeout: 5000 });
  stateCalls.length = 0;

  // 按 X 排除第 0 张待核验卡，严禁触发后台 PhotoBrowser 的 SetFlag(reject)
  await app.keyboard.press("x");
  await app.wait(80);
  expect(decideCalls).toContainEqual({ action: "reject", speciesKey: "nipponia_nippon" });
  expect(stateCalls.some((c) => c.kind === "SetFlag")).toBe(false);

  // 按右方向键切到第 1 张待核验卡并按 Enter 确认，严禁跳出物种页或触发 NavigateStackGroup
  await app.keyboard.press("right");
  await app.keyboard.press("enter");
  await app.wait(80);
  expect(decideCalls).toContainEqual({ action: "accept", speciesKey: "tarsiger_cyanurus" });
  expect(stateCalls.some((c) => c.kind === "NavigateStackGroup")).toBe(false);
  expect(stateCalls.some((c) => c.kind === "SetViewMode")).toBe(false);
  expect(app.shows("id:species-view")).toBe(true);

  // 按 R 打开就地改派弹窗，按 Esc 仅关闭改派弹窗且不穿透
  await app.keyboard.press("r");
  await app.waitFor("id:species-rename-modal", { timeout: 3000 });
  expect(stateCalls.some((c) => c.kind === "RecognizeSelected")).toBe(false);
  await app.keyboard.press("escape");
  await app.waitFor("id:species-rename-modal", { state: "gone", timeout: 3000 });
  expect(app.shows("id:species-view")).toBe(true);
});
