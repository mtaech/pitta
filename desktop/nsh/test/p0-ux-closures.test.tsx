// P0 用户痛点前端交互闭环单测：
// (a) ExportDialog 默认开启两项隐私保护并透传参数；
// (b) MapView 批量赋位置与 GPX 导入调用、地图拾取及无桥平滑降级；
// (c) SpeciesView 记录中心 XLSX、代表照打包与保护种位置模糊开关透传及降级。
import { expect, open, test } from "nsh/test";
import { buildExportFolderPayload } from "../src/shell/dialogs/ExportDialog";
import { projectMercatorToSvg, unprojectSvgToMercator } from "../src/shell/views/MapView";

const WIDE = { width: 1366, height: 768, platform: "linux" as const };

type ViewNode = {
  type: string;
  testID?: string;
  frame: { x: number; y: number; width: number; height: number };
  hidden: boolean;
  clipped: boolean;
  children?: ViewNode[];
};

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

test("buildExportFolderPayload keeps default privacy true concise and explicitly forwards false overrides", () => {
  const defaultPayload = buildExportFolderPayload({
    dest: "/tmp/out",
    scope: "selected",
    format: "jpeg",
    quality: 90,
    longEdge: null,
    template: "{name}",
    stripMetadata: true,
    fuzzSensitiveGps: true,
  });
  expect(defaultPayload).toEqual({
    kind: "ExportFolder",
    dest: "/tmp/out",
    scope: "selected",
    format: "jpeg",
    quality: 90,
    longEdge: null,
    template: "{name}",
  });

  const disabledPayload = buildExportFolderPayload({
    dest: "/tmp/out",
    scope: "all",
    format: "original",
    quality: 90,
    longEdge: null,
    template: "{name}",
    stripMetadata: false,
    fuzzSensitiveGps: false,
  });
  expect(disabledPayload).toEqual({
    kind: "ExportFolder",
    dest: "/tmp/out",
    scope: "all",
    format: "original",
    quality: 90,
    longEdge: null,
    template: "{name}",
    stripMetadata: false,
    fuzzSensitiveGps: false,
  });
});

test("ExportDialog enables both privacy protection switches by default and forwards toggled flags", async () => {
  const calls: Record<string, unknown>[] = [];
  const app = await open("../App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 4,
          selectedCount: 2,
          visible: 4,
          revision: 1,
          activeDialog: { kind: "export" },
          settings: { theme: "dark", density: "comfortable", filterGuard: "lock" },
        },
        "StateApi.dispatch": (raw: string) => {
          calls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, revision: 2, domains: [] };
        },
      },
    },
  } as any);

  await app.waitFor("id:export-dialog", { timeout: 5000 });
  expect(app.shows("id:export-strip-metadata")).toBe(true);
  expect(app.shows("id:export-fuzz-sensitive-gps")).toBe(true);
  expect(app.texts()).toContain("抹除位置与设备元数据");
  expect(app.texts()).toContain("保护物种位置模糊");
  expect(app.accessibility("id:export-strip-metadata")?.checked).toBe("true");
  expect(app.accessibility("id:export-fuzz-sensitive-gps")?.checked).toBe("true");

  // 1366x768 下对话框零溢出零裁切
  const box = app.layout("id:export-dialog");
  expect(box).not.toBeNull();
  expect(
    box!.x >= -0.5 &&
      box!.y >= -0.5 &&
      box!.x + box!.width <= 1366.5 &&
      box!.y + box!.height <= 768.5 &&
      !box!.clipped,
  ).toBe(true);

  await app.type("id:export-dest", "/tmp/privacy-out");
  await app.press("id:export-strip-metadata");
  await app.press("id:export-fuzz-sensitive-gps");
  await app.wait(80);
  expect(app.accessibility("id:export-strip-metadata")?.checked).toBe("false");
  expect(app.accessibility("id:export-fuzz-sensitive-gps")?.checked).toBe("false");

  await app.press("id:export-submit");
  await app.wait(100);
  expect(calls).toContainEqual({
    kind: "ExportFolder",
    dest: "/tmp/privacy-out",
    scope: "selected",
    format: "jpeg",
    quality: 90,
    longEdge: null,
    template: "{name}",
    stripMetadata: false,
    fuzzSensitiveGps: false,
  });
});

test("unprojectSvgToMercator round-trips with projectMercatorToSvg", () => {
  const mercator = { scale: 620, tx: -1120, ty: 540 };
  const projected = projectMercatorToSvg(33.2251, 107.5423, mercator);
  expect(projected).not.toBeNull();
  const unprojected = unprojectSvgToMercator(projected!.x, projected!.y, mercator);
  expect(unprojected).not.toBeNull();
  expect(unprojected!.lat).toBeCloseTo(33.2251, 4);
  expect(unprojected!.lng).toBeCloseTo(107.5423, 4);
});

test("MapView imports GPX track and batch assigns location with scope toggle, map pick and 1366x768 layout", async () => {
  const gpxCalls: Record<string, unknown>[] = [];
  const assignCalls: Record<string, unknown>[] = [];

  const app = await open("../App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.footprint": {
          total: 6,
          points: [{ lat: 39.999, lng: 116.306, count: 6, locationName: "圆明园" }],
        },
        "StateApi.importGpxTrack": (params: unknown) => {
          const obj = typeof params === "string" ? (JSON.parse(params) as Record<string, unknown>) : (params as Record<string, unknown>);
          gpxCalls.push(obj);
          return { trackPoints: 240, matched: 7, skippedExisting: 3, unmatched: 2 };
        },
        "StateApi.batchAssignLocation": (params: unknown) => {
          const obj = typeof params === "string" ? (JSON.parse(params) as Record<string, unknown>) : (params as Record<string, unknown>);
          assignCalls.push(obj);
          return { updated: 5, lat: obj.lat, lng: obj.lng, locationName: obj.locationName ?? null };
        },
      },
    },
  } as any);

  await app.press("id:rail-view-map");
  await app.waitFor("id:map-view");

  // 1. GPX 轨迹导入与行内匹配张数反馈
  await app.press("id:map-gpx-toggle");
  await app.waitFor("id:map-gpx-bar");
  expect(findOverflowing(app.layoutTree() as ViewNode[], 1366, 768)).toEqual([]);
  await app.type("id:map-gpx-path", "/tmp/qinling-morning.gpx");
  await app.wait(60);
  await app.press("id:map-gpx-submit");
  await app.waitFor("id:map-geotag-status");
  expect(gpxCalls).toContainEqual({
    gpxPath: "/tmp/qinling-morning.gpx",
    onlyMissingGps: true,
  });
  expect(app.texts("id:map-geotag-status")[0]).toContain("已匹配 7 张");

  // 2. 批量赋位置：点击地图拾取坐标 + 范围切换 + 手工填写并提交
  await app.press("id:map-assign-toggle");
  await app.waitFor("id:map-assign-bar");
  expect(findOverflowing(app.layoutTree() as ViewNode[], 1366, 768)).toEqual([]);

  // 点击地图画布自动拾取经纬度与命中的行政区名
  await app.press("id:map-canvas", { position: { x: 240, y: 180 } });
  await app.wait(60);
  expect((app.value("id:map-assign-lat") ?? "").length).toBeGreaterThan(0);
  expect((app.value("id:map-assign-lng") ?? "").length).toBeGreaterThan(0);
  expect((app.value("id:map-assign-location") ?? "").trim().length).toBeGreaterThan(0);

  // 切换范围至「选中照片」并清空覆盖填入确定坐标与地点名提交
  await app.press("id:map-assign-scope-selected");
  await app.clear("id:map-assign-lat");
  await app.type("id:map-assign-lat", "33.225");
  await app.clear("id:map-assign-lng");
  await app.type("id:map-assign-lng", "107.542");
  await app.clear("id:map-assign-location");
  await app.type("id:map-assign-location", "陕西洋县");
  await app.wait(60);
  expect(app.enabled("id:map-assign-submit")).toBe(true);
  await app.press("id:map-assign-submit");
  await app.waitUntil(() => app.texts().some((t) => t.includes("已更新 5 张")), { timeout: 3000 });
  expect(assignCalls).toContainEqual({
    scope: "selected",
    lat: 33.225,
    lng: 107.542,
    locationName: "陕西洋县",
  });
});

test("MapView geotagging degrades gracefully without crashing when StateApi methods are absent", async () => {
  const app = await open("../App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.footprint": { total: 0, points: [] },
        "StateApi.importGpxTrack": null,
        "StateApi.batchAssignLocation": null,
      },
    },
  } as any);

  await app.press("id:rail-view-map");
  await app.waitFor("id:map-view");

  await app.press("id:map-gpx-toggle");
  await app.waitFor("id:map-gpx-bar");
  await app.type("id:map-gpx-path", "/tmp/missing-bridge.gpx");
  await app.press("id:map-gpx-submit");
  await app.waitUntil(() => app.texts().some((t) => t.includes("当前环境未支持 GPX 导入")), { timeout: 3000 });

  await app.press("id:map-assign-toggle");
  await app.waitFor("id:map-assign-bar");
  await app.type("id:map-assign-lat", "31.23");
  await app.type("id:map-assign-lng", "121.47");
  await app.press("id:map-assign-submit");
  await app.waitUntil(() => app.texts().some((t) => t.includes("当前环境未支持批量赋位置")), { timeout: 3000 });
});

test("SpeciesView exports BirdReport XLSX, representative media pack and HTML report controlled by fuzzSensitive toggle", async () => {
  const htmlCalls: Record<string, unknown>[] = [];
  const xlsxCalls: Record<string, unknown>[] = [];
  const packCalls: Record<string, unknown>[] = [];

  const app = await open("../App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.shell": {
          viewMode: "grid",
          photoCount: 12,
          selectedCount: 0,
          visible: 12,
          revision: 1,
          currentDir: "/photos/qinling",
        },
        "StateApi.birdingOverview": {
          confirmedSpeciesCount: 6,
          pendingSpeciesCount: 0,
          rejectedSpeciesCount: 0,
          thisYearNewSpeciesCount: 6,
          currentYear: 2026,
          totalDays: 3,
          totalPlaces: 2,
          totalPhotos: 42,
          protectedSpeciesCount: 2,
          class1Count: 1,
          class2Count: 1,
          availableYears: [2026],
          recentSpecies: [],
        },
        "StateApi.birdingPending": { pendingCount: 0, rejectedCount: 0, pending: [], rejected: [] },
        "StateApi.birdingConfirmed": { total: 6, species: [] },
        "StateApi.birdingTimeline": { year: 2026, availableYears: [2026], yearTotalNewSpecies: 6, months: [] },
        "StateApi.birdingRegions": { countries: [], selectedCountry: null, selectedProvince: null, species: [] },
        "StateApi.exportBirdingHtmlReport": (raw: string) => {
          htmlCalls.push(JSON.parse(raw) as Record<string, unknown>);
          return { ok: true, speciesCount: 6, photoCount: 18 };
        },
        "StateApi.exportRecordsXlsx": (params: unknown) => {
          const obj = typeof params === "string" ? (JSON.parse(params) as Record<string, unknown>) : (params as Record<string, unknown>);
          xlsxCalls.push(obj);
          return { destPath: obj.destPath, rows: 14 };
        },
        "StateApi.exportRepresentativeMediaPack": (params: unknown) => {
          const obj = typeof params === "string" ? (JSON.parse(params) as Record<string, unknown>) : (params as Record<string, unknown>);
          packCalls.push(obj);
          return { destDir: obj.destDir, exportedFiles: 9, speciesCount: 6 };
        },
      },
    },
  } as any);

  await app.press("id:rail-view-species");
  await app.waitFor("id:species-overview-panel");
  expect(findOverflowing(app.layoutTree() as ViewNode[], 1366, 768)).toEqual([]);

  // 默认开启「保护种位置模糊」
  expect(app.shows("id:overview-fuzz-sensitive")).toBe(true);
  expect(app.accessibility("id:overview-fuzz-sensitive")?.checked).toBe("true");

  await app.press("id:overview-export-html");
  await app.waitUntil(() => app.texts().some((t) => t.includes("已导出 6 种")), { timeout: 3000 });
  expect(htmlCalls[0]).toMatchObject({ scope: "confirmed", fuzzSensitive: true });

  await app.press("id:overview-export-xlsx");
  await app.waitUntil(() => app.texts().some((t) => t.includes("已导出 14 条记录")), { timeout: 3000 });
  expect(xlsxCalls[0]).toMatchObject({ scope: "confirmed", fuzzSensitive: true });
  expect(String(xlsxCalls[0].destPath)).toContain("/photos/qinling/pitta-birdreport-");
  expect(String(xlsxCalls[0].destPath).endsWith(".xlsx")).toBe(true);

  await app.press("id:overview-export-media-pack");
  await app.waitUntil(() => app.texts().some((t) => t.includes("已打包 9 张 / 6 种")), { timeout: 3000 });
  expect(packCalls[0]).toMatchObject({ fuzzSensitive: true });
  expect(String(packCalls[0].destDir)).toContain("/photos/qinling/pitta-media-pack-");

  // 关闭「保护种位置模糊」后再次触发三类导出，均透传 fuzzSensitive: false
  await app.press("id:overview-fuzz-sensitive");
  await app.wait(60);
  expect(app.accessibility("id:overview-fuzz-sensitive")?.checked).toBe("false");

  await app.press("id:overview-export-html");
  await app.waitUntil(() => htmlCalls.length >= 2, { timeout: 3000 });
  expect(htmlCalls[1]).toMatchObject({ scope: "confirmed", fuzzSensitive: false });

  await app.press("id:overview-export-xlsx");
  await app.waitUntil(() => xlsxCalls.length >= 2, { timeout: 3000 });
  expect(xlsxCalls[1]).toMatchObject({ scope: "confirmed", fuzzSensitive: false });

  await app.press("id:overview-export-media-pack");
  await app.waitUntil(() => packCalls.length >= 2, { timeout: 3000 });
  expect(packCalls[1]).toMatchObject({ fuzzSensitive: false });
});

test("SpeciesView export buttons degrade gracefully when StateApi export methods are absent", async () => {
  const app = await open("../App.tsx", {
    ...WIDE,
    modules: {
      "pitta-native": {
        "StateApi.birdingOverview": {
          confirmedSpeciesCount: 2,
          pendingSpeciesCount: 0,
          rejectedSpeciesCount: 0,
          thisYearNewSpeciesCount: 2,
          currentYear: 2026,
          totalDays: 1,
          totalPlaces: 1,
          totalPhotos: 5,
          protectedSpeciesCount: 0,
          class1Count: 0,
          class2Count: 0,
          availableYears: [2026],
          recentSpecies: [],
        },
        "StateApi.birdingPending": { pendingCount: 0, rejectedCount: 0, pending: [], rejected: [] },
        "StateApi.birdingConfirmed": { total: 2, species: [] },
        "StateApi.birdingTimeline": { year: 2026, availableYears: [2026], yearTotalNewSpecies: 2, months: [] },
        "StateApi.birdingRegions": { countries: [], selectedCountry: null, selectedProvince: null, species: [] },
        "StateApi.exportRecordsXlsx": null,
        "StateApi.exportRepresentativeMediaPack": null,
      },
    },
  } as any);

  await app.press("id:rail-view-species");
  await app.waitFor("id:species-overview-panel");

  await app.press("id:overview-export-xlsx");
  await app.waitUntil(() => app.texts().some((t) => t.includes("当前环境未就绪")), { timeout: 3000 });

  await app.press("id:overview-export-media-pack");
  await app.waitUntil(() => app.texts().some((t) => t.includes("当前环境未就绪")), { timeout: 3000 });
});
