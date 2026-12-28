// 五维观鸟统计与物种核验视图模型（纯函数层，零 UI 依赖，便于单元测试与降级兼容）。
// 优先消费 @stats-core 发布的 StateApi.birding* 五维契约；接口未就绪时由 StateApi.species() 平滑降级。
import { stripExtendedWindowsPrefix } from "../pathUtils";
import type {
  BirdingConfirmedItem,
  BirdingConfirmedResponse,
  BirdingOverview,
  BirdingPendingCard,
  BirdingPendingResponse,
  BirdingPhotoSample,
  BirdingRegionCountry,
  BirdingRegionProvince,
  BirdingRegionsResponse,
  BirdingRejectedItem,
  BirdingSpeciesDetail,
  BirdingSpeciesRecord,
  BirdingTimelineMonth,
  BirdingTimelineResponse,
  BirdingTimelineSpecies,
} from "../state";

/** 物种代表照片样本（兼容旧版 StateApi.species() 形状）。 */
export type SpeciesSample = {
  index: number;
  path: string;
  thumbPath?: string | null;
};

/** 单个物种聚合条目（兼容旧版轻量字段与新版统计/核验/样本字段）。 */
export type SpeciesEntry = {
  name: string;
  count: number;
  latinName?: string | null;
  family?: string | null;
  isLifer?: boolean;
  protection?: string | null;
  days?: number;
  firstDate?: string | null;
  lastDate?: string | null;
  confidence?: number | null;
  verified?: boolean;
  verifiedCount?: number;
  needsReviewCount?: number;
  locations?: string[];
  samples?: SpeciesSample[];
};

/** StateApi.species() 规范化后的返回结构。 */
export type SpeciesData = {
  total: number;
  species: SpeciesEntry[];
  photoCount?: number;
  liferSpeciesCount?: number;
  unverifiedSpeciesCount?: number;
};

export type SpeciesCategoryFilter = "all" | "lifer" | "review" | "protected";
export type SpeciesSortMode = "count" | "name" | "date";
export type SpeciesViewTab = "overview" | "pending" | "lifelist" | "timeline" | "region";
export type RegionSpeciesFilter = "all" | "protected" | "withPhotos";
export type RegionSpeciesSort = "records" | "photos" | "firstDate" | "taxonomy" | "name";

export const EMPTY_SPECIES: SpeciesData = { total: 0, species: [] };

/** 清洗展示路径（去除 Windows \\?\ 前缀）。 */
export function cleanDisplayPath(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const cleaned = stripExtendedWindowsPrefix(raw.trim());
  return cleaned.length > 0 ? cleaned : null;
}

function normalizeConfidence(raw: unknown): number | null {
  if (typeof raw !== "number" || !Number.isFinite(raw) || raw < 0) return null;
  if (raw <= 1) return Math.round(Math.max(0, Math.min(100, raw * 100)));
  return Math.round(Math.max(0, Math.min(100, raw)));
}

function normalizeSamples(raw: unknown): SpeciesSample[] | null {
  if (!Array.isArray(raw)) return null;
  const out: SpeciesSample[] = [];
  for (const row of raw) {
    if (row == null || typeof row !== "object") continue;
    const rec = row as { index?: unknown; path?: unknown; thumbPath?: unknown };
    if (typeof rec.index !== "number" || !Number.isFinite(rec.index) || rec.index < 0) continue;
    const path = cleanDisplayPath(typeof rec.path === "string" ? rec.path : "") ?? "";
    const sample: SpeciesSample = { index: Math.floor(rec.index), path };
    const thumb = cleanDisplayPath(typeof rec.thumbPath === "string" ? rec.thumbPath : null);
    if (thumb != null) {
      sample.thumbPath = thumb;
    } else if (rec.thumbPath === null) {
      sample.thumbPath = null;
    }
    out.push(sample);
  }
  return out;
}

function normalizeLocations(raw: unknown): string[] | null {
  if (!Array.isArray(raw)) return null;
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string") continue;
    const trimmed = item.trim();
    if (trimmed.length > 0 && !out.includes(trimmed)) out.push(trimmed);
  }
  return out;
}

/** 规范化 StateApi.species() 返回值：异常值回落为空结构，按数量降序、名称升序排列。 */
export function normalizeSpecies(raw: unknown): SpeciesData {
  if (raw == null || typeof raw !== "object") return EMPTY_SPECIES;
  const obj = raw as {
    total?: unknown;
    species?: unknown;
    photoCount?: unknown;
    liferSpeciesCount?: unknown;
    unverifiedSpeciesCount?: unknown;
  };
  const rawList = Array.isArray(obj.species) ? obj.species : [];
  const species: SpeciesEntry[] = [];
  for (const row of rawList) {
    if (row == null || typeof row !== "object") continue;
    const item = row as Record<string, unknown>;
    if (typeof item.name !== "string") continue;
    const name = item.name.trim();
    if (name.length === 0) continue;
    const count =
      typeof item.count === "number" && Number.isFinite(item.count) && item.count >= 0
        ? Math.floor(item.count)
        : 0;
    const entry: SpeciesEntry = { name, count };
    if (typeof item.latinName === "string" && item.latinName.trim().length > 0) {
      entry.latinName = item.latinName.trim();
    }
    if (typeof item.family === "string" && item.family.trim().length > 0) {
      entry.family = item.family.trim();
    }
    if (item.isLifer === true) {
      entry.isLifer = true;
    }
    if (typeof item.protection === "string" && item.protection.trim().length > 0) {
      entry.protection = item.protection.trim();
    }
    if (typeof item.days === "number" && Number.isFinite(item.days) && item.days >= 0) {
      entry.days = Math.floor(item.days);
    }
    if (typeof item.firstDate === "string" && item.firstDate.trim().length > 0) {
      entry.firstDate = item.firstDate.trim();
    }
    if (typeof item.lastDate === "string" && item.lastDate.trim().length > 0) {
      entry.lastDate = item.lastDate.trim();
    }
    const conf = normalizeConfidence(item.confidence);
    if (conf !== null) {
      entry.confidence = conf;
    }
    if (typeof item.verified === "boolean") {
      entry.verified = item.verified;
    }
    if (typeof item.verifiedCount === "number" && Number.isFinite(item.verifiedCount) && item.verifiedCount >= 0) {
      entry.verifiedCount = Math.floor(item.verifiedCount);
    }
    if (typeof item.needsReviewCount === "number" && Number.isFinite(item.needsReviewCount) && item.needsReviewCount >= 0) {
      entry.needsReviewCount = Math.floor(item.needsReviewCount);
    }
    const locs = normalizeLocations(item.locations);
    if (locs !== null) {
      entry.locations = locs;
    }
    const samples = normalizeSamples(item.samples);
    if (samples !== null) {
      entry.samples = samples;
    }
    species.push(entry);
  }
  species.sort((a, b) => b.count - a.count || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const total =
    typeof obj.total === "number" && Number.isFinite(obj.total) && obj.total >= 0
      ? Math.floor(obj.total)
      : species.length;
  const result: SpeciesData = { total, species };
  if (typeof obj.photoCount === "number" && Number.isFinite(obj.photoCount) && obj.photoCount >= 0) {
    result.photoCount = Math.floor(obj.photoCount);
  }
  if (typeof obj.liferSpeciesCount === "number" && Number.isFinite(obj.liferSpeciesCount) && obj.liferSpeciesCount >= 0) {
    result.liferSpeciesCount = Math.floor(obj.liferSpeciesCount);
  }
  if (typeof obj.unverifiedSpeciesCount === "number" && Number.isFinite(obj.unverifiedSpeciesCount) && obj.unverifiedSpeciesCount >= 0) {
    result.unverifiedSpeciesCount = Math.floor(obj.unverifiedSpeciesCount);
  }
  return result;
}

/** 按物种名、拉丁名、科名、保护级别、地点子串过滤，可选叠加分类筛选、科筛选与排序。 */
export function filterSpecies(
  items: SpeciesEntry[],
  query: string,
  category: SpeciesCategoryFilter = "all",
  familyFilter: string | null = null,
  sortMode: SpeciesSortMode = "count",
): SpeciesEntry[] {
  const q = query.trim().toLowerCase();
  const fam = familyFilter && familyFilter.trim().length > 0 ? familyFilter.trim() : null;
  const out = items.filter((item) => {
    if (category === "lifer" && item.isLifer !== true) return false;
    if (category === "review" && item.verified === true) return false;
    if (category === "protected" && !(item.protection && item.protection.length > 0)) return false;
    if (fam != null && item.family !== fam) return false;
    if (q.length === 0) return true;
    if (item.name.toLowerCase().includes(q)) return true;
    if (item.latinName && item.latinName.toLowerCase().includes(q)) return true;
    if (item.family && item.family.toLowerCase().includes(q)) return true;
    if (item.protection && item.protection.toLowerCase().includes(q)) return true;
    if (item.locations && item.locations.some((loc) => loc.toLowerCase().includes(q))) return true;
    return false;
  });
  if (sortMode === "name") {
    return out.slice().sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : b.count - a.count));
  }
  if (sortMode === "date") {
    return out.slice().sort((a, b) => {
      const da = a.lastDate ?? a.firstDate ?? "";
      const db = b.lastDate ?? b.firstDate ?? "";
      if (da !== db) return da > db ? -1 : 1;
      return b.count - a.count || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
    });
  }
  return out.slice().sort((a, b) => b.count - a.count || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

/** 按拍摄日期（优先 lastDate，回落 firstDate 或「日期未知」）分组，日期降序。 */
export function groupSpeciesByDate(items: SpeciesEntry[]): { key: string; species: SpeciesEntry[]; photoCount: number }[] {
  const map = new Map<string, SpeciesEntry[]>();
  for (const item of items) {
    const key = (item.lastDate && item.lastDate.length > 0)
      ? item.lastDate
      : (item.firstDate && item.firstDate.length > 0)
        ? item.firstDate
        : "日期未知";
    const bucket = map.get(key);
    if (bucket != null) bucket.push(item);
    else map.set(key, [item]);
  }
  return Array.from(map.entries())
    .sort((a, b) => {
      if (a[0] === "日期未知") return 1;
      if (b[0] === "日期未知") return -1;
      return a[0] > b[0] ? -1 : a[0] < b[0] ? 1 : 0;
    })
    .map(([key, list]) => ({
      key,
      species: list.slice().sort((a, b) => b.count - a.count || (a.name < b.name ? -1 : 1)),
      photoCount: list.reduce((sum, s) => sum + s.count, 0),
    }));
}

/** 按拍摄地点分组（无地点归入「未记录地点」），物种数降序。 */
export function groupSpeciesByLocation(items: SpeciesEntry[]): { key: string; species: SpeciesEntry[]; photoCount: number }[] {
  const map = new Map<string, SpeciesEntry[]>();
  for (const item of items) {
    const locs = item.locations && item.locations.length > 0 ? item.locations : ["未记录地点"];
    for (const loc of locs) {
      const bucket = map.get(loc);
      if (bucket != null) bucket.push(item);
      else map.set(loc, [item]);
    }
  }
  return Array.from(map.entries())
    .sort((a, b) => {
      if (a[0] === "未记录地点") return 1;
      if (b[0] === "未记录地点") return -1;
      if (b[1].length !== a[1].length) return b[1].length - a[1].length;
      return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
    })
    .map(([key, list]) => ({
      key,
      species: list.slice().sort((a, b) => b.count - a.count || (a.name < b.name ? -1 : 1)),
      photoCount: list.reduce((sum, s) => sum + s.count, 0),
    }));
}

/** 将旧版 SpeciesSample 映射为统一 BirdingPhotoSample。 */
function legacySampleToPhotoSample(sample: SpeciesSample, entry: SpeciesEntry): BirdingPhotoSample {
  const path = cleanDisplayPath(sample.path) ?? "";
  return {
    photoKey: path || String(sample.index),
    path,
    thumbPath: cleanDisplayPath(sample.thumbPath),
    date: entry.firstDate ?? entry.lastDate ?? null,
    place: entry.locations?.[0] ?? null,
    confidence: entry.confidence ?? null,
    itemIndex: sample.index,
  };
}

function legacyEntryToPendingCard(entry: SpeciesEntry): BirdingPendingCard {
  const samples = (entry.samples ?? []).map((s) => legacySampleToPhotoSample(s, entry));
  return {
    speciesKey: entry.name,
    name: entry.name,
    latinName: entry.latinName ?? null,
    enName: null,
    family: entry.family ?? null,
    protection: entry.protection ?? null,
    photoCount: entry.count,
    days: entry.days ?? (entry.firstDate || entry.lastDate ? 1 : 0),
    firstDate: entry.firstDate ?? null,
    lastDate: entry.lastDate ?? null,
    confidence: entry.confidence ?? null,
    places: entry.locations ?? [],
    mainSample: samples[0] ?? null,
    extraSamples: samples.slice(1, 4),
    samples,
  };
}

function legacyEntryToConfirmedItem(entry: SpeciesEntry): BirdingConfirmedItem {
  const samples = (entry.samples ?? []).map((s) => legacySampleToPhotoSample(s, entry));
  return {
    speciesKey: entry.name,
    name: entry.name,
    latinName: entry.latinName ?? null,
    enName: null,
    family: entry.family ?? null,
    protection: entry.protection ?? null,
    photoCount: entry.count,
    importedCount: 0,
    recordCount: Math.max(1, entry.days ?? 1),
    days: entry.days ?? (entry.firstDate || entry.lastDate ? 1 : 0),
    firstDate: entry.firstDate ?? null,
    lastDate: entry.lastDate ?? null,
    places: entry.locations ?? [],
    mainSample: samples[0] ?? null,
  };
}

function parseYearMonth(dateStr: string | null | undefined): { year: number; month: number } | null {
  if (!dateStr) return null;
  const match = /^(\d{4})-(\d{2})/.exec(dateStr.trim());
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  if (!Number.isFinite(year) || !Number.isFinite(month) || month < 1 || month > 12) return null;
  return { year, month };
}

function isClass1Protection(level: string | null | undefined): boolean {
  if (!level) return false;
  return level.includes("一级") || level === "I" || level.includes("CR");
}

function isClass2Protection(level: string | null | undefined): boolean {
  if (!level) return false;
  return level.includes("二级") || level === "II" || level.includes("EN") || level.includes("VU");
}

/** 判断后端五维统计是否已包含任意有效记录（全空且旧版 StateApi.species 有数据时自动回退旧版）。 */
export function hasBackendBirdingData(
  overview: BirdingOverview | null,
  pending: BirdingPendingResponse | null,
  confirmed: BirdingConfirmedResponse | null,
): boolean {
  if (
    overview != null &&
    (overview.confirmedSpeciesCount > 0 ||
      overview.pendingSpeciesCount > 0 ||
      overview.rejectedSpeciesCount > 0)
  ) {
    return true;
  }
  if (pending != null && (pending.pending.length > 0 || pending.rejected.length > 0)) {
    return true;
  }
  if (confirmed != null && confirmed.species.length > 0) {
    return true;
  }
  return false;
}

/** 构造总览模型：后端五维接口优先，缺失时从 legacy SpeciesData 派生。 */
export function buildOverviewViewModel(
  backend: BirdingOverview | null,
  legacy: SpeciesData,
  currentYear = new Date().getFullYear(),
): BirdingOverview {
  if (backend != null) return backend;
  const list = legacy.species;
  const hasExplicitVerified = list.some((s) => typeof s.verified === "boolean");
  const confirmedList = hasExplicitVerified ? list.filter((s) => s.verified === true) : [];
  const pendingList = hasExplicitVerified ? list.filter((s) => s.verified !== true) : list;
  const dates = new Set<string>();
  const places = new Set<string>();
  const years = new Set<number>();
  let totalPhotos = 0;
  let protectedCount = 0;
  let class1Count = 0;
  let class2Count = 0;
  let thisYearNew = 0;
  for (const s of list) {
    totalPhotos += s.count;
    if (s.firstDate) dates.add(s.firstDate);
    if (s.lastDate) dates.add(s.lastDate);
    const ym = parseYearMonth(s.firstDate ?? s.lastDate);
    if (ym) {
      years.add(ym.year);
      if (ym.year === currentYear) thisYearNew += 1;
    }
    for (const p of s.locations ?? []) places.add(p);
    if (s.protection && s.protection.length > 0) {
      protectedCount += 1;
      if (isClass1Protection(s.protection)) class1Count += 1;
      else if (isClass2Protection(s.protection)) class2Count += 1;
    }
  }
  const availableYears = Array.from(years).sort((a, b) => b - a);
  const recentSource = confirmedList.length > 0 ? confirmedList : list;
  const recentSpecies = recentSource
    .slice()
    .sort((a, b) => (b.lastDate ?? b.firstDate ?? "").localeCompare(a.lastDate ?? a.firstDate ?? "") || b.count - a.count)
    .slice(0, 6)
    .map(legacyEntryToConfirmedItem);
  return {
    confirmedSpeciesCount: confirmedList.length,
    pendingSpeciesCount: pendingList.length,
    rejectedSpeciesCount: 0,
    thisYearNewSpeciesCount: thisYearNew,
    currentYear: availableYears[0] ?? currentYear,
    totalDays: dates.size,
    totalPlaces: places.size,
    totalPhotos: typeof legacy.photoCount === "number" ? legacy.photoCount : totalPhotos,
    protectedSpeciesCount: protectedCount,
    class1Count,
    class2Count,
    availableYears,
    recentSpecies,
  };
}

export type PendingViewModel = BirdingPendingResponse & {
  fromBackend: boolean;
};

/** 构造待核验新鸟种卡片墙模型：优先使用后端三层核验数据，缺失时平滑回退到旧版未确认物种。 */
export function buildPendingViewModel(
  backend: BirdingPendingResponse | null,
  legacy: SpeciesData,
): PendingViewModel {
  if (backend != null) {
    return { ...backend, fromBackend: true };
  }
  const list = legacy.species;
  const hasExplicitVerified = list.some((s) => typeof s.verified === "boolean");
  const pendingEntries = hasExplicitVerified ? list.filter((s) => s.verified !== true) : list;
  const pending = pendingEntries.map(legacyEntryToPendingCard);
  return {
    pendingCount: pending.length,
    rejectedCount: 0,
    pending,
    rejected: [],
    fromBackend: false,
  };
}

export type ConfirmedViewModel = BirdingConfirmedResponse & {
  fromBackend: boolean;
};

/** 构造生涯鸟种列表模型：后端数据优先，缺失时回退到旧版已确认（或全部）物种。 */
export function buildConfirmedViewModel(
  backend: BirdingConfirmedResponse | null,
  legacy: SpeciesData,
): ConfirmedViewModel {
  if (backend != null) {
    return { ...backend, fromBackend: true };
  }
  const list = legacy.species;
  const hasExplicitVerified = list.some((s) => typeof s.verified === "boolean");
  const confirmedEntries = hasExplicitVerified ? list.filter((s) => s.verified === true) : list;
  const species = confirmedEntries.map(legacyEntryToConfirmedItem);
  return {
    total: species.length,
    species,
    fromBackend: false,
  };
}

/** 构造单物种详情模型（按日期+地点聚合的观鸟记录列表）。 */
export function buildSpeciesDetailViewModel(
  backend: BirdingSpeciesDetail | null,
  speciesKey: string,
  legacy: SpeciesData,
): BirdingSpeciesDetail | null {
  if (backend != null && backend.found) return backend;
  const hit = legacy.species.find((s) => s.name === speciesKey);
  if (!hit) return backend;
  const samples = (hit.samples ?? []).map((s) => legacySampleToPhotoSample(s, hit));
  const places = hit.locations && hit.locations.length > 0 ? hit.locations : ["未记录地点"];
  const day = hit.lastDate ?? hit.firstDate ?? "日期未知";
  const records: BirdingSpeciesRecord[] = places.map((place, idx) => ({
    speciesKey: hit.name,
    day,
    place,
    province: null,
    country: null,
    photoCount: idx === 0 ? hit.count : 0,
    importedCount: 0,
    maxConfidence: hit.confidence ?? null,
    samples: idx === 0 ? samples : [],
  }));
  return {
    found: true,
    speciesKey: hit.name,
    name: hit.name,
    latinName: hit.latinName ?? null,
    enName: null,
    family: hit.family ?? null,
    protection: hit.protection ?? null,
    photoCount: hit.count,
    importedCount: 0,
    days: hit.days ?? (hit.firstDate || hit.lastDate ? 1 : 0),
    firstDate: hit.firstDate ?? null,
    lastDate: hit.lastDate ?? null,
    records,
    overrides: [],
  };
}

export type TimelineViewModel = BirdingTimelineResponse & {
  maxMonthCount: number;
  fromBackend: boolean;
};

/** 构造 1-12 月时间统计视图模型（保证 12 个月桶完整有序）。 */
export function buildTimelineViewModel(
  backend: BirdingTimelineResponse | null,
  legacy: SpeciesData,
  requestedYear = 0,
): TimelineViewModel {
  if (backend != null) {
    const byMonth = new Map<number, BirdingTimelineMonth>();
    for (const m of backend.months) byMonth.set(m.month, m);
    const months: BirdingTimelineMonth[] = [];
    let maxMonthCount = 0;
    for (let m = 1; m <= 12; m += 1) {
      const bucket = byMonth.get(m) ?? { month: m, newSpeciesCount: 0, species: [] };
      if (bucket.newSpeciesCount > maxMonthCount) maxMonthCount = bucket.newSpeciesCount;
      months.push(bucket);
    }
    return {
      ...backend,
      months,
      maxMonthCount,
      fromBackend: true,
    };
  }

  const yearsSet = new Set<number>();
  for (const s of legacy.species) {
    const ym = parseYearMonth(s.firstDate ?? s.lastDate);
    if (ym) yearsSet.add(ym.year);
  }
  const availableYears = Array.from(yearsSet).sort((a, b) => b - a);
  const year = requestedYear > 0 ? requestedYear : (availableYears[0] ?? new Date().getFullYear());
  const buckets = new Map<number, BirdingTimelineSpecies[]>();
  for (let m = 1; m <= 12; m += 1) buckets.set(m, []);
  let yearTotalNewSpecies = 0;
  for (const s of legacy.species) {
    const ym = parseYearMonth(s.firstDate ?? s.lastDate);
    if (!ym || ym.year !== year) continue;
    yearTotalNewSpecies += 1;
    const sample = s.samples?.[0] ? legacySampleToPhotoSample(s.samples[0], s) : null;
    buckets.get(ym.month)!.push({
      speciesKey: s.name,
      name: s.name,
      latinName: s.latinName ?? null,
      protection: s.protection ?? null,
      firstDate: s.firstDate ?? s.lastDate ?? null,
      place: s.locations?.[0] ?? null,
      photoCount: s.count,
      mainSample: sample,
    });
  }
  let maxMonthCount = 0;
  const months: BirdingTimelineMonth[] = [];
  for (let m = 1; m <= 12; m += 1) {
    const list = buckets.get(m)!;
    if (list.length > maxMonthCount) maxMonthCount = list.length;
    months.push({ month: m, newSpeciesCount: list.length, species: list });
  }
  return {
    year,
    availableYears,
    yearTotalNewSpecies,
    months,
    maxMonthCount,
    fromBackend: false,
  };
}

export type RegionsViewModel = BirdingRegionsResponse & {
  fromBackend: boolean;
};

/** 构造国家→省州→鸟种下钻地区模型。 */
export function buildRegionsViewModel(
  backend: BirdingRegionsResponse | null,
  legacy: SpeciesData,
  selectedCountry = "",
  selectedProvince = "",
): RegionsViewModel {
  if (backend != null) {
    return { ...backend, fromBackend: true };
  }
  const locGroups = groupSpeciesByLocation(legacy.species);
  const countries: BirdingRegionCountry[] = [];
  if (locGroups.length > 0) {
    const provinces = locGroups.map((g) => ({
      province: g.key,
      country: "本地记录",
      speciesCount: g.species.length,
      photoCount: g.photoCount,
      recordCount: g.species.length,
      places: [g.key],
    }));
    countries.push({
      country: "本地记录",
      speciesCount: legacy.species.length,
      photoCount: legacy.species.reduce((sum, s) => sum + s.count, 0),
      recordCount: legacy.species.length,
      provinces,
    });
  }
  const normCountry = selectedCountry.trim() || null;
  const normProvince = selectedProvince.trim() || null;
  let speciesList = legacy.species;
  if (normProvince != null) {
    speciesList = legacy.species.filter((s) => {
      const locs = s.locations && s.locations.length > 0 ? s.locations : ["未记录地点"];
      return locs.includes(normProvince);
    });
  }
  return {
    countries,
    selectedCountry: normCountry,
    selectedProvince: normProvince,
    species: speciesList.map(legacyEntryToConfirmedItem),
    fromBackend: false,
  };
}

/** 过滤待核验新鸟种卡片（按中/拉丁/英文名、科名、保护级别、地点匹配）。 */
export function filterPendingCards(cards: readonly BirdingPendingCard[], query: string): BirdingPendingCard[] {
  const q = query.trim().toLowerCase();
  if (q.length === 0) return cards.slice();
  return cards.filter((c) => {
    if (c.name.toLowerCase().includes(q)) return true;
    if (c.latinName && c.latinName.toLowerCase().includes(q)) return true;
    if (c.enName && c.enName.toLowerCase().includes(q)) return true;
    if (c.family && c.family.toLowerCase().includes(q)) return true;
    if (c.protection && c.protection.toLowerCase().includes(q)) return true;
    if (c.places.some((p) => p.toLowerCase().includes(q))) return true;
    return false;
  });
}

/** 过滤并排序已确认生涯鸟种。 */
export function filterConfirmedItems(
  items: readonly BirdingConfirmedItem[],
  query: string,
  sortMode: SpeciesSortMode = "count",
): BirdingConfirmedItem[] {
  const q = query.trim().toLowerCase();
  const filtered = q.length === 0
    ? items.slice()
    : items.filter((item) => {
        if (item.name.toLowerCase().includes(q)) return true;
        if (item.latinName && item.latinName.toLowerCase().includes(q)) return true;
        if (item.enName && item.enName.toLowerCase().includes(q)) return true;
        if (item.family && item.family.toLowerCase().includes(q)) return true;
        if (item.protection && item.protection.toLowerCase().includes(q)) return true;
        if (item.places.some((p) => p.toLowerCase().includes(q))) return true;
        return false;
      });
  if (sortMode === "name") {
    return filtered.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : b.photoCount - a.photoCount));
  }
  if (sortMode === "date") {
    return filtered.sort((a, b) => {
      const da = a.lastDate ?? a.firstDate ?? "";
      const db = b.lastDate ?? b.firstDate ?? "";
      if (da !== db) return da > db ? -1 : 1;
      return b.photoCount - a.photoCount || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0);
    });
  }
  return filtered.sort((a, b) => b.photoCount - a.photoCount || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

/** 根据容器宽度决定卡片墙列数：1366x768 带侧栏（约 820px 中央区）下 3 列，宽屏 4 列，避免横向溢出。 */
export function columnsForSpeciesWidth(width: number): number {
  if (width >= 1060) return 4;
  if (width >= 700) return 3;
  if (width >= 460) return 2;
  return 1;
}

/** 计算柱状图柱高（像素，保证非零值至少有清晰可见高度）。 */
export function computeBarHeightPx(count: number, maxCount: number, maxHeightPx = 96): number {
  if (count <= 0 || maxCount <= 0 || maxHeightPx <= 0) return 2;
  const scaled = Math.round((count / maxCount) * maxHeightPx);
  return Math.max(8, Math.min(maxHeightPx, scaled));
}

/** 计算卡片墙键盘导航下一焦点下标。 */
export function nextFocusIndex(current: number, key: string, total: number, cols: number): number {
  if (total <= 0) return 0;
  const safeCols = Math.max(1, cols);
  const clamped = Math.max(0, Math.min(total - 1, current));
  if (key === "ArrowRight") return Math.min(total - 1, clamped + 1);
  if (key === "ArrowLeft") return Math.max(0, clamped - 1);
  if (key === "ArrowDown") return Math.min(total - 1, clamped + safeCols);
  if (key === "ArrowUp") return Math.max(0, clamped - safeCols);
  if (key === "Home") return 0;
  if (key === "End") return total - 1;
  return clamped;
}

/** 根据当前待核验数量选择默认首屏 Tab：有待核验新鸟种时直入「新鸟种」，否则展示「总览」。 */
export function resolveDefaultSpeciesTab(pendingCount: number): SpeciesViewTab {
  return pendingCount > 0 ? "pending" : "overview";
}

/** 将数组按列切分为行，并保留全局线性下标。 */
export function chunkIntoRows<T>(items: readonly T[], cols: number): { item: T; flatIndex: number }[][] {
  const safeCols = Math.max(1, cols);
  const rows: { item: T; flatIndex: number }[][] = [];
  for (let i = 0; i < items.length; i += safeCols) {
    const row: { item: T; flatIndex: number }[] = [];
    for (let j = 0; j < safeCols && i + j < items.length; j += 1) {
      row.push({ item: items[i + j], flatIndex: i + j });
    }
    rows.push(row);
  }
  return rows;
}

/** 补齐最后一行空位，保证窄屏与宽屏下每张卡片宽度严格一致。 */
export function emptySpacerKeys(rowLen: number, cols: number): number[] {
  const missing = Math.max(0, cols - rowLen);
  const out: number[] = [];
  for (let i = 0; i < missing; i += 1) out.push(i);
  return out;
}

/** 格式化卡片单行统计摘要（用 / 分隔，禁用中点）。 */
export function formatCardStatsLine(photoCount: number, days: number, confidence: number | null, dateText: string | null): string {
  const parts: string[] = [String(photoCount) + " 张"];
  if (days > 0) parts.push(String(days) + " 天");
  if (dateText && dateText.length > 0) parts.push(dateText);
  if (typeof confidence === "number") parts.push(String(confidence) + "%");
  return parts.join(" / ");
}

/** 保护级别色阶语义。 */
export function protectionTone(level: string): "danger" | "warning" | "info" {
  if (level.includes("一级") || level === "I" || level.includes("CR") || level.includes("EN")) {
    return "danger";
  }
  if (level.includes("二级") || level === "II" || level.includes("VU")) {
    return "warning";
  }
  return "info";
}

export function sortLabelOf(mode: SpeciesSortMode): string {
  if (mode === "name") return "按名称";
  if (mode === "date") return "按日期";
  return "按数量";
}

export function nextSortMode(mode: SpeciesSortMode): SpeciesSortMode {
  if (mode === "count") return "name";
  if (mode === "name") return "date";
  return "count";
}

/** 有效观鸟记录条数：优先取合并去重后的 recordCount，其次导入条数，最后按照片兜底，避免导入记录显示 0。 */
export function effectiveRecordCountOf(item: BirdingConfirmedItem): number {
  if (item.recordCount > 0) return item.recordCount;
  if (item.importedCount > 0) return item.importedCount;
  return item.photoCount > 0 ? 1 : 0;
}

/** 地区下观测地点聚合桶（按所见鸟种数降序，未记录地点排最后）。 */
export type RegionPlaceBucket = {
  place: string;
  speciesCount: number;
};

export function regionPlaceBuckets(
  species: readonly BirdingConfirmedItem[],
  declaredPlaces: readonly string[] = [],
): RegionPlaceBucket[] {
  const counts = new Map<string, number>();
  for (const sp of species) {
    const seen = new Set<string>();
    for (const raw of sp.places) {
      const p = raw.trim();
      if (p.length === 0 || seen.has(p)) continue;
      seen.add(p);
      counts.set(p, (counts.get(p) ?? 0) + 1);
    }
  }
  for (const raw of declaredPlaces) {
    const p = raw.trim();
    if (p.length > 0 && !counts.has(p)) {
      // 仅保留在当前鸟种列表中有实际命中的地点，避免出现 0 种空筛选项
      continue;
    }
  }
  return Array.from(counts.entries())
    .map(([place, speciesCount]) => ({ place, speciesCount }))
    .sort((a, b) => {
      const aUnk = a.place === "未记录地点";
      const bUnk = b.place === "未记录地点";
      if (aUnk !== bUnk) return aUnk ? 1 : -1;
      if (b.speciesCount !== a.speciesCount) return b.speciesCount - a.speciesCount;
      return a.place < b.place ? -1 : a.place > b.place ? 1 : 0;
    });
}

/** 仿照中国观鸟记录中心个人鸟种列表口径过滤与排序地区所见鸟种。 */
export function filterAndSortRegionSpecies(
  items: readonly BirdingConfirmedItem[],
  options: {
    query?: string;
    place?: string | null;
    filter?: RegionSpeciesFilter;
    sort?: RegionSpeciesSort;
  } = {},
): BirdingConfirmedItem[] {
  const q = (options.query ?? "").trim().toLowerCase();
  const place = (options.place ?? "").trim();
  const filter = options.filter ?? "all";
  const sort = options.sort ?? "records";

  const out = items.filter((item) => {
    if (place.length > 0 && !item.places.some((p) => p.trim() === place)) {
      return false;
    }
    if (filter === "protected" && !(item.protection && item.protection.trim().length > 0)) {
      return false;
    }
    if (filter === "withPhotos" && item.photoCount <= 0) {
      return false;
    }
    if (q.length === 0) return true;
    if (item.name.toLowerCase().includes(q)) return true;
    if (item.latinName && item.latinName.toLowerCase().includes(q)) return true;
    if (item.enName && item.enName.toLowerCase().includes(q)) return true;
    if (item.order && item.order.toLowerCase().includes(q)) return true;
    if (item.family && item.family.toLowerCase().includes(q)) return true;
    if (item.protection && item.protection.toLowerCase().includes(q)) return true;
    if (item.places.some((p) => p.toLowerCase().includes(q))) return true;
    return false;
  });

  const cmpName = (a: BirdingConfirmedItem, b: BirdingConfirmedItem): number =>
    a.name < b.name ? -1 : a.name > b.name ? 1 : 0;

  return out.sort((a, b) => {
    if (sort === "photos") {
      if (b.photoCount !== a.photoCount) return b.photoCount - a.photoCount;
      const recDiff = effectiveRecordCountOf(b) - effectiveRecordCountOf(a);
      if (recDiff !== 0) return recDiff;
      return cmpName(a, b);
    }
    if (sort === "firstDate") {
      const da = a.firstDate ?? a.lastDate ?? "";
      const db = b.firstDate ?? b.lastDate ?? "";
      if (da !== db) {
        if (da.length === 0) return 1;
        if (db.length === 0) return -1;
        return db > da ? 1 : -1;
      }
      const recDiff = effectiveRecordCountOf(b) - effectiveRecordCountOf(a);
      if (recDiff !== 0) return recDiff;
      return cmpName(a, b);
    }
    if (sort === "taxonomy") {
      const oa = typeof a.taxonOrder === "number" && Number.isFinite(a.taxonOrder) ? a.taxonOrder : Number.POSITIVE_INFINITY;
      const ob = typeof b.taxonOrder === "number" && Number.isFinite(b.taxonOrder) ? b.taxonOrder : Number.POSITIVE_INFINITY;
      if (oa !== ob) return oa - ob;
      const ordA = a.order ?? "";
      const ordB = b.order ?? "";
      if (ordA !== ordB) {
        if (ordA.length === 0) return 1;
        if (ordB.length === 0) return -1;
        return ordA < ordB ? -1 : 1;
      }
      const famA = a.family ?? "";
      const famB = b.family ?? "";
      if (famA !== famB) {
        if (famA.length === 0) return 1;
        if (famB.length === 0) return -1;
        return famA < famB ? -1 : 1;
      }
      return cmpName(a, b);
    }
    if (sort === "name") {
      return cmpName(a, b) || effectiveRecordCountOf(b) - effectiveRecordCountOf(a);
    }
    // 默认按记录次数降序，同记录数按照片降序、首见日期升序、名称升序（复刻观鸟记录中心个人鸟种口径）
    const recDiff = effectiveRecordCountOf(b) - effectiveRecordCountOf(a);
    if (recDiff !== 0) return recDiff;
    if (b.photoCount !== a.photoCount) return b.photoCount - a.photoCount;
    const da = a.firstDate ?? "9999";
    const db = b.firstDate ?? "9999";
    if (da !== db) return da < db ? -1 : 1;
    return cmpName(a, b);
  });
}

export function regionSortLabelOf(sort: RegionSpeciesSort): string {
  if (sort === "photos") return "按照片";
  if (sort === "firstDate") return "按首见";
  if (sort === "taxonomy") return "按分类";
  if (sort === "name") return "按名称";
  return "按记录";
}

export function nextRegionSort(sort: RegionSpeciesSort): RegionSpeciesSort {
  if (sort === "records") return "taxonomy";
  if (sort === "taxonomy") return "firstDate";
  if (sort === "firstDate") return "photos";
  if (sort === "photos") return "name";
  return "records";
}

/** 计算当前地区统计区快速筛选各分类计数（不包含快速筛选自身，随地区与地点切换联动）。 */
export function regionQuickFilterCounts(
  items: readonly BirdingConfirmedItem[],
  place: string | null = null,
): { all: number; protectedCount: number; withPhotosCount: number } {
  const p = (place ?? "").trim();
  let all = 0;
  let protectedCount = 0;
  let withPhotosCount = 0;
  for (const it of items) {
    if (p.length > 0 && !it.places.some((x) => x.trim() === p)) continue;
    all += 1;
    if (it.protection && it.protection.trim().length > 0) protectedCount += 1;
    if (it.photoCount > 0) withPhotosCount += 1;
  }
  return { all, protectedCount, withPhotosCount };
}

/** 格式化国家行次级统计摘要（过滤「未记录省份」虚计数，补充记录条数，禁用中点）。 */
export function formatRegionCountryMeta(country: BirdingRegionCountry): string {
  const parts: string[] = [];
  const hasRealProvinces =
    country.provinces.length > 0 &&
    !(country.provinces.length === 1 && country.provinces[0].province === "未记录省份");
  if (hasRealProvinces) {
    parts.push(String(country.provinces.length) + " 省州");
  }
  if (country.recordCount > 0) {
    parts.push(String(country.recordCount) + " 条");
  }
  if (country.photoCount > 0) {
    parts.push(String(country.photoCount) + " 张");
  }
  return parts.join(" / ");
}

/** 格式化省份行次级统计摘要（展示地点数、记录条数与照片数，禁用中点）。 */
export function formatRegionProvinceMeta(prov: BirdingRegionProvince): string {
  const parts: string[] = [];
  if (prov.places.length > 0) {
    parts.push(String(prov.places.length) + " 地点");
  }
  if (prov.recordCount > 0) {
    parts.push(String(prov.recordCount) + " 条");
  }
  if (prov.photoCount > 0) {
    parts.push(String(prov.photoCount) + " 张");
  }
  return parts.join(" / ");
}

/** 计算地区列表行占比条百分比（0..100，非零保底 3%）。 */
export function computeRegionRatioPct(count: number, maxCount: number): number {
  if (count <= 0 || maxCount <= 0) return 0;
  return Math.max(3, Math.min(100, Math.round((count / maxCount) * 100)));
}
