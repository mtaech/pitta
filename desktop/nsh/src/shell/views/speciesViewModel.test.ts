// speciesViewModel 纯函数单元测试：五维模型构建、降级兼容、Windows 路径清洗、键盘导航与窄屏列数计算。
import { expect, test } from "nsh/test";
import {
  buildConfirmedViewModel,
  buildOverviewViewModel,
  buildPendingViewModel,
  buildRegionsViewModel,
  buildSpeciesDetailViewModel,
  buildTimelineViewModel,
  chunkIntoRows,
  cleanDisplayPath,
  columnsForSpeciesWidth,
  computeBarHeightPx,
  computeRegionRatioPct,
  effectiveRecordCountOf,
  filterAndSortRegionSpecies,
  filterConfirmedItems,
  filterPendingCards,
  formatCardStatsLine,
  formatRegionCountryMeta,
  formatRegionProvinceMeta,
  nextFocusIndex,
  nextRegionSort,
  normalizeSpecies,
  regionPlaceBuckets,
  regionQuickFilterCounts,
  regionSortLabelOf,
  resolveDefaultSpeciesTab,
} from "./speciesViewModel";

test("cleanDisplayPath strips Windows extended prefixes and handles null/blank", () => {
  expect(cleanDisplayPath(null)).toBe(null);
  expect(cleanDisplayPath("   ")).toBe(null);
  expect(cleanDisplayPath("\\\\?\\C:\\Photos\\bird.jpg")).toBe("C:\\Photos\\bird.jpg");
  expect(cleanDisplayPath("\\\\?\\UNC\\nas\\birds\\a.jpg")).toBe("\\\\nas\\birds\\a.jpg");
  expect(cleanDisplayPath("/tmp/bird.jpg")).toBe("/tmp/bird.jpg");
});

test("buildOverviewViewModel / Pending / Confirmed derive smoothly from legacy SpeciesData", () => {
  const legacy = normalizeSpecies({
    total: 2,
    photoCount: 9,
    species: [
      {
        name: "朱鹮",
        count: 4,
        latinName: "Nipponia nippon",
        family: "鹮科",
        protection: "国家一级",
        verified: false,
        firstDate: "2026-04-12",
        lastDate: "2026-04-14",
        confidence: 0.94,
        locations: ["洋县"],
        samples: [
          { index: 0, path: "\\\\?\\C:\\p\\0.jpg", thumbPath: "\\\\?\\C:\\t\\0.jpg" },
          { index: 1, path: "\\\\?\\C:\\p\\1.jpg", thumbPath: null },
        ],
      },
      {
        name: "白鹭",
        count: 5,
        latinName: "Egretta garzetta",
        family: "鹭科",
        verified: true,
        firstDate: "2026-03-01",
        lastDate: "2026-03-01",
        locations: ["圆明园"],
      },
    ],
  });

  const ov = buildOverviewViewModel(null, legacy, 2026);
  expect(ov.confirmedSpeciesCount).toBe(1);
  expect(ov.pendingSpeciesCount).toBe(1);
  expect(ov.protectedSpeciesCount).toBe(1);
  expect(ov.class1Count).toBe(1);
  expect(ov.thisYearNewSpeciesCount).toBe(2);
  expect(ov.totalPhotos).toBe(9);

  const pending = buildPendingViewModel(null, legacy);
  expect(pending.fromBackend).toBe(false);
  expect(pending.pendingCount).toBe(1);
  expect(pending.pending[0].name).toBe("朱鹮");
  expect(pending.pending[0].mainSample?.path).toBe("C:\\p\\0.jpg");
  expect(pending.pending[0].mainSample?.thumbPath).toBe("C:\\t\\0.jpg");
  expect(pending.pending[0].extraSamples.length).toBe(1);

  const confirmed = buildConfirmedViewModel(null, legacy);
  expect(confirmed.total).toBe(1);
  expect(confirmed.species[0].name).toBe("白鹭");

  const detail = buildSpeciesDetailViewModel(null, "白鹭", legacy);
  expect(detail?.found).toBe(true);
  expect(detail?.records.length).toBe(1);
  expect(detail?.records[0].place).toBe("圆明园");
});

test("buildTimelineViewModel always returns 12 ordered months and computes bar heights", () => {
  const legacy = normalizeSpecies({
    species: [
      { name: "白鹭", count: 3, firstDate: "2026-03-10" },
      { name: "夜鹭", count: 2, firstDate: "2026-03-22" },
      { name: "苍鹭", count: 1, firstDate: "2026-10-05" },
    ],
  });
  const tl = buildTimelineViewModel(null, legacy, 2026);
  expect(tl.year).toBe(2026);
  expect(tl.months.length).toBe(12);
  expect(tl.months[2].month).toBe(3);
  expect(tl.months[2].newSpeciesCount).toBe(2);
  expect(tl.months[9].month).toBe(10);
  expect(tl.months[9].newSpeciesCount).toBe(1);
  expect(tl.maxMonthCount).toBe(2);
  expect(computeBarHeightPx(0, 2, 84)).toBe(2);
  expect(computeBarHeightPx(1, 2, 84)).toBe(42);
  expect(computeBarHeightPx(2, 2, 84)).toBe(84);
});

test("buildRegionsViewModel, filters, keyboard focus and layout helpers behave deterministically", () => {
  const legacy = normalizeSpecies({
    species: [
      { name: "黑领噪鹛", count: 4, latinName: "Pterorhinus pectoralis", locations: ["西双版纳"] },
      { name: "白鹭", count: 2, latinName: "Egretta garzetta", locations: ["扎龙湿地"] },
    ],
  });
  const reg = buildRegionsViewModel(null, legacy, "本地记录", "西双版纳");
  expect(reg.species.map((s) => s.name)).toEqual(["黑领噪鹛"]);

  const pending = buildPendingViewModel(null, legacy);
  expect(filterPendingCards(pending.pending, "pterorhinus").map((c) => c.name)).toEqual(["黑领噪鹛"]);

  const confirmed = buildConfirmedViewModel(null, legacy);
  expect(filterConfirmedItems(confirmed.species, "", "name").map((c) => c.name)).toEqual(["白鹭", "黑领噪鹛"]);

  expect(columnsForSpeciesWidth(828)).toBe(3);
  expect(columnsForSpeciesWidth(1100)).toBe(4);
  expect(columnsForSpeciesWidth(500)).toBe(2);
  expect(resolveDefaultSpeciesTab(3)).toBe("pending");
  expect(resolveDefaultSpeciesTab(0)).toBe("overview");

  expect(nextFocusIndex(0, "ArrowRight", 6, 3)).toBe(1);
  expect(nextFocusIndex(1, "ArrowDown", 6, 3)).toBe(4);
  expect(nextFocusIndex(4, "ArrowUp", 6, 3)).toBe(1);
  expect(nextFocusIndex(0, "ArrowLeft", 6, 3)).toBe(0);
  expect(nextFocusIndex(2, "End", 6, 3)).toBe(5);
  expect(nextFocusIndex(5, "Home", 6, 3)).toBe(0);

  const rows = chunkIntoRows(["a", "b", "c", "d"], 3);
  expect(rows.length).toBe(2);
  expect(rows[1][0].flatIndex).toBe(3);

  const stats = formatCardStatsLine(4, 2, 96, "2026-08-30");
  expect(stats).toBe("4 张 / 2 天 / 2026-08-30 / 96%");
  expect(stats.includes("·")).toBe(false);
});

test("region BirdReport-style list helpers sort, filter, aggregate places and format stats cleanly", () => {
  const species = [
    {
      speciesKey: "anser_anser",
      name: "灰雁",
      latinName: "Anser anser",
      enName: "Graylag Goose",
      order: "雁形目",
      family: "鸭科",
      taxonOrder: 240,
      protection: null,
      photoCount: 141,
      importedCount: 4,
      recordCount: 6,
      days: 4,
      firstDate: "2024-11-12",
      lastDate: "2026-01-10",
      places: ["鄱阳湖", "南矶湿地"],
      mainSample: null,
    },
    {
      speciesKey: "spilopelia_chinensis",
      name: "珠颈斑鸠",
      latinName: "Spilopelia chinensis",
      enName: "Spotted Dove",
      order: "鸽形目",
      family: "鸠鸽科",
      taxonOrder: 1800,
      protection: null,
      photoCount: 0,
      importedCount: 18,
      recordCount: 18,
      days: 15,
      firstDate: "2023-05-01",
      lastDate: "2026-03-02",
      places: ["象山森林公园", "鄱阳湖"],
      mainSample: null,
    },
    {
      speciesKey: "ciconia_boyciana",
      name: "东方白鹳",
      latinName: "Ciconia boyciana",
      enName: "Oriental Stork",
      order: "鹳形目",
      family: "鹳科",
      taxonOrder: 3200,
      protection: "国家一级",
      photoCount: 36,
      importedCount: 2,
      recordCount: 3,
      days: 2,
      firstDate: "2025-12-01",
      lastDate: "2025-12-05",
      places: ["鄱阳湖"],
      mainSample: null,
    },
  ];

  // 导入记录无照片时有效记录数不为 0
  expect(effectiveRecordCountOf(species[1])).toBe(18);
  expect(species[1].photoCount).toBe(0);

  // 默认按观鸟中心记录次数降序
  expect(filterAndSortRegionSpecies(species, { sort: "records" }).map((s) => s.name)).toEqual([
    "珠颈斑鸠",
    "灰雁",
    "东方白鹳",
  ]);
  // 按分类顺序（taxonOrder 升序）
  expect(filterAndSortRegionSpecies(species, { sort: "taxonomy" }).map((s) => s.name)).toEqual([
    "灰雁",
    "珠颈斑鸠",
    "东方白鹳",
  ]);
  // 按首见日期降序（最新加新在前）
  expect(filterAndSortRegionSpecies(species, { sort: "firstDate" }).map((s) => s.name)).toEqual([
    "东方白鹳",
    "灰雁",
    "珠颈斑鸠",
  ]);
  // 按照片数降序
  expect(filterAndSortRegionSpecies(species, { sort: "photos" }).map((s) => s.name)).toEqual([
    "灰雁",
    "东方白鹳",
    "珠颈斑鸠",
  ]);
  // 筛选保护种 / 有照片 / 地点 / 科名搜索
  expect(filterAndSortRegionSpecies(species, { filter: "protected" }).map((s) => s.name)).toEqual(["东方白鹳"]);
  expect(filterAndSortRegionSpecies(species, { filter: "withPhotos" }).map((s) => s.name)).toEqual(["灰雁", "东方白鹳"]);
  expect(filterAndSortRegionSpecies(species, { place: "象山森林公园" }).map((s) => s.name)).toEqual(["珠颈斑鸠"]);
  expect(filterAndSortRegionSpecies(species, { query: "鹳科" }).map((s) => s.name)).toEqual(["东方白鹳"]);

  // 地点聚合桶按种数降序
  expect(regionPlaceBuckets(species)).toEqual([
    { place: "鄱阳湖", speciesCount: 3 },
    { place: "南矶湿地", speciesCount: 1 },
    { place: "象山森林公园", speciesCount: 1 },
  ]);

  expect(regionQuickFilterCounts(species)).toEqual({ all: 3, protectedCount: 1, withPhotosCount: 2 });
  expect(regionSortLabelOf("taxonomy")).toBe("按分类");
  expect(nextRegionSort("records")).toBe("taxonomy");

  // 地区次级统计：未记录地区不展示虚高「1 省州」，禁用中点
  expect(
    formatRegionCountryMeta({
      country: "未记录地区",
      speciesCount: 67,
      photoCount: 366,
      recordCount: 95,
      provinces: [{ province: "未记录省份", country: "未记录地区", speciesCount: 67, photoCount: 366, recordCount: 95, places: [] }],
    }),
  ).toBe("95 条 / 366 张");
  expect(
    formatRegionCountryMeta({
      country: "中国",
      speciesCount: 286,
      photoCount: 56,
      recordCount: 412,
      provinces: [
        { province: "江西省", country: "中国", speciesCount: 200, photoCount: 50, recordCount: 300, places: ["鄱阳湖"] },
        { province: "江苏省", country: "中国", speciesCount: 86, photoCount: 6, recordCount: 112, places: ["玄武湖"] },
      ],
    }),
  ).toBe("2 省州 / 412 条 / 56 张");
  expect(
    formatRegionProvinceMeta({
      province: "江西省",
      country: "中国",
      speciesCount: 200,
      photoCount: 50,
      recordCount: 300,
      places: ["鄱阳湖", "南矶湿地"],
    }),
  ).toBe("2 地点 / 300 条 / 50 张");
  expect(computeRegionRatioPct(50, 200)).toBe(25);
  expect(computeRegionRatioPct(1, 500)).toBe(3);
  expect(computeRegionRatioPct(0, 200)).toBe(0);
});
