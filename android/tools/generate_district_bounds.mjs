#!/usr/bin/env node
/**
 * 生成离线「区县边界」资产 district_bounds.json(.gz)。
 *
 * 用途：不接任何地图/逆地理服务，用本地点在多边形判断把 WGS-84 坐标落到
 * 省 / 市 / 区县（adcode 与 assets/regions.json 同源，可直接喂 RegionLibrary）。
 *
 * 数据源：阿里 DataV.GeoAtlas（https://geo.datav.aliyun.com/areas_v3/bound/{adcode}_full.json），
 * 免 Key。抓取结果缓存在 build/geojson-cache/，重跑不会重复下载（删掉缓存即可强制刷新）。
 *
 * 处理：
 *   1. 抓 100000_full（省）→ 每个省的 full（市/区县）→ 每个市的 full（区县）
 *   2. 按 regions.json 里的 adcode 归类每一级；只保留：
 *        区县（全部） / 省（全部） / 没有区县的市（东莞、中山、嘉峪关…… 用市界兜底）
 *   3. Douglas-Peucker 抽稀（默认 0.004°，约 400m）+ 坐标量化到 4 位小数
 *   4. 输出紧凑文本（制表符分列、环内坐标以空格分隔），Kotlin 端顺序解析，
 *      不走 org.json（5.6MB JSON 会装箱出十几 MB 垃圾，低端机上很卡）。
 *      注意别用 .gz：AGP 打包时会自动解压并改名成 .txt，运行时按原名打开会直接失败。
 *
 * 资产格式（纯文本，UTF-8）：
 *   首行  PICABOUNDS <version> <tolerance>
 *   其后每行一个区域，制表符分列：
 *     adcode  level  minLng,minLat,maxLng,maxLat  ring1  ring2 ...
 *   每个 ring 是 "lng lat lng lat ..."（闭合，首尾点相同）
 *
 * 用法：
 *   node tools/generate_district_bounds.mjs            # 抓取 + 生成 + 覆盖率报告
 *   node tools/generate_district_bounds.mjs --verify   # 只跑已知坐标自检
 *   TOL=0.002 node tools/generate_district_bounds.mjs  # 更精细（体积更大）
 */
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const REPO = path.resolve(import.meta.dirname, '..');
const ASSETS = path.join(REPO, 'app/src/main/assets');
const CACHE = path.join(REPO, 'build/geojson-cache');
const REGIONS_FILE = path.join(ASSETS, 'regions.json');
const OUT_FILE = path.join(ASSETS, 'district_bounds.txt');
const BASE = 'https://geo.datav.aliyun.com/areas_v3/bound';
const CONCURRENCY = 12;
const TOL = Number(process.env.TOL || 0.004);
/** 小于该对角线的环直接丢弃（约 330m，只为定位用的碎岛没有必要保留） */
const MIN_RING_DIAG = 0.003;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------- 行政区划索引

const regions = JSON.parse(fs.readFileSync(REGIONS_FILE, 'utf8'));
const provinceCodes = new Set();
const cityCodes = new Set();
const districtCodes = new Set();
const cityHasDistricts = new Map();
/** "省码|区县名" → 区县码，用于边界文件的 adcode 与官方行政区划码不一致时按名称兜底 */
const districtByName = new Map();
for (const p of regions) {
  provinceCodes.add(p.code);
  for (const c of p.cities || []) {
    cityCodes.add(c.code);
    cityHasDistricts.set(c.code, (c.districts || []).length > 0);
    for (const d of c.districts || []) {
      districtCodes.add(d.code);
      const key = p.code + '|' + d.name;
      if (!districtByName.has(key)) districtByName.set(key, d.code);
    }
  }
}

// ---------------------------------------------------------------- 抓取

async function fetchFull(code) {
  const file = path.join(CACHE, code + '.json');
  if (fs.existsSync(file)) {
    const text = fs.readFileSync(file, 'utf8');
    return text ? JSON.parse(text) : null;
  }
  const url = BASE + '/' + code + '_full.json';
  for (let attempt = 1; attempt <= 3; attempt++) {
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(30000) });
      if (res.status === 404) {
        fs.writeFileSync(file, '');
        return null;
      }
      if (!res.ok) throw new Error('HTTP ' + res.status);
      const text = await res.text();
      JSON.parse(text); // 校验
      fs.writeFileSync(file, text);
      return JSON.parse(text);
    } catch (e) {
      if (attempt === 3) {
        console.warn('  ! 抓取失败 ' + code + ': ' + e.message);
        return null;
      }
      await sleep(400 * attempt);
    }
  }
  return null;
}

async function pool(items, worker, limit) {
  const results = new Array(items.length);
  let next = 0;
  let done = 0;
  const runners = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (true) {
      const i = next++;
      if (i >= items.length) return;
      results[i] = await worker(items[i], i);
      done++;
      if (done % 50 === 0) process.stdout.write('  ...' + done + '/' + items.length + '\r');
    }
  });
  await Promise.all(runners);
  process.stdout.write('  ...' + done + '/' + items.length + ' 完成\n');
  return results;
}

// ---------------------------------------------------------------- 几何

function ringsOf(geometry) {
  if (!geometry) return [];
  if (geometry.type === 'Polygon') return [geometry.coordinates];
  if (geometry.type === 'MultiPolygon') return geometry.coordinates;
  return [];
}

function perpDistance(p, a, b) {
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  if (dx === 0 && dy === 0) return Math.hypot(p[0] - a[0], p[1] - a[1]);
  const t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy);
  const cx = a[0] + Math.max(0, Math.min(1, t)) * dx;
  const cy = a[1] + Math.max(0, Math.min(1, t)) * dy;
  return Math.hypot(p[0] - cx, p[1] - cy);
}

/** 闭合环抽稀，返回闭合环（首尾相同） */
function simplifyRing(ring, tol) {
  const pts = ring.slice();
  if (pts.length > 1 && pts[0][0] === pts[pts.length - 1][0] && pts[0][1] === pts[pts.length - 1][1]) {
    pts.pop();
  }
  if (pts.length <= 4) return pts.concat([pts[0]]);
  const closed = pts.concat([pts[0]]);
  const keep = new Uint8Array(closed.length);
  keep[0] = 1;
  keep[closed.length - 1] = 1;
  const stack = [[0, closed.length - 1]];
  while (stack.length) {
    const [s, e] = stack.pop();
    let maxD = -1;
    let idx = -1;
    for (let i = s + 1; i < e; i++) {
      const d = perpDistance(closed[i], closed[s], closed[e]);
      if (d > maxD) {
        maxD = d;
        idx = i;
      }
    }
    if (maxD > tol && idx > 0) {
      keep[idx] = 1;
      stack.push([s, idx], [idx, e]);
    }
  }
  const out = [];
  for (let i = 0; i < closed.length; i++) if (keep[i]) out.push(closed[i]);
  return out;
}

const q = (v) => Math.round(v * 10000) / 10000;

/** GeoJSON feature → { rings: [[x,y,...]], bbox: [minLng,minLat,maxLng,maxLat] } */
function toRings(feature) {
  const rings = [];
  let minLng = Infinity;
  let minLat = Infinity;
  let maxLng = -Infinity;
  let maxLat = -Infinity;
  for (const polygon of ringsOf(feature.geometry)) {
    for (const raw of polygon) {
      const simple = simplifyRing(raw, TOL);
      if (simple.length < 4) continue;
      let rMinLng = Infinity;
      let rMinLat = Infinity;
      let rMaxLng = -Infinity;
      let rMaxLat = -Infinity;
      const flat = [];
      for (const [lng, lat] of simple) {
        if (!Number.isFinite(lng) || !Number.isFinite(lat)) continue;
        flat.push(q(lng), q(lat));
        rMinLng = Math.min(rMinLng, lng);
        rMinLat = Math.min(rMinLat, lat);
        rMaxLng = Math.max(rMaxLng, lng);
        rMaxLat = Math.max(rMaxLat, lat);
      }
      if (flat.length < 8) continue;
      if (Math.max(rMaxLng - rMinLng, rMaxLat - rMinLat) < MIN_RING_DIAG) continue;
      rings.push(flat);
      minLng = Math.min(minLng, rMinLng);
      minLat = Math.min(minLat, rMinLat);
      maxLng = Math.max(maxLng, rMaxLng);
      maxLat = Math.max(maxLat, rMaxLat);
    }
  }
  if (!rings.length) return null;
  return { rings, bbox: [q(minLng), q(minLat), q(maxLng), q(maxLat)] };
}

// ---------------------------------------------------------------- 主流程

async function generate() {
  fs.mkdirSync(CACHE, { recursive: true });

  console.log('抓取省级边界 ...');
  const country = await fetchFull('100000');
  if (!country) throw new Error('无法获取 100000_full.json');
  const provinceFeatures = country.features || [];
  console.log('  省级 feature: ' + provinceFeatures.length);

  console.log('抓取市 / 区县边界 ...');
  // 每个省的下一级：普通省拿到的是市，直辖市/特别行政区直接就是区县
  // 每个市的下一级：区县（没有区县的市会在这一步 404，回落到省文件里的市界）
  const childCodes = new Set([...provinceCodes, ...cityCodes]);
  const cityFiles = await pool([...childCodes], (code) => fetchFull(code), CONCURRENCY);
  const fileByCode = new Map();
  [...childCodes].forEach((code, i) => fileByCode.set(code, cityFiles[i]));

  // 归类
  const byCode = new Map();
  /** provinceCode 为 feature 所在文件的行政上下文，仅用于名称兜底匹配 */
  const addFeature = (f, provinceCode) => {
    let code = String((f.properties && f.properties.adcode) || '');
    let level = null;
    if (/^\d{6}$/.test(code)) {
      level = provinceCodes.has(code)
        ? 'province'
        : districtCodes.has(code)
          ? 'district'
          : cityCodes.has(code)
            ? 'city'
            : null;
    }
    if (!level) {
      // 官方边界文件与统计局代码偶有不一致（如香港：文件里是 810001 中西区，名录里是 810101），
      // 退化成「所在省 + 区县名」再匹配一次
      const alt = districtByName.get(provinceCode + '|' + ((f.properties && f.properties.name) || ''));
      if (!alt) return;
      code = alt;
      level = 'district';
    }
    if (level === 'city' && cityHasDistricts.get(code)) return; // 有区县的市，市界是冗余的
    if (byCode.has(code)) return;
    const geo = toRings(f);
    if (!geo) return;
    byCode.set(code, { code, level, bbox: geo.bbox, rings: geo.rings });
  };

  for (const f of provinceFeatures) addFeature(f, String((f.properties && f.properties.adcode) || ''));
  for (const [code, json] of fileByCode) {
    if (!json) continue;
    for (const f of json.features || []) addFeature(f, code);
  }

  const list = [...byCode.values()].sort((a, b) => a.code.localeCompare(b.code));

  // 覆盖率报告
  const missingDistricts = [...districtCodes].filter((c) => !byCode.has(c));
  const districtLessCities = [...cityHasDistricts.entries()].filter(([, has]) => !has).map(([c]) => c);
  const missingCities = districtLessCities.filter((c) => !byCode.has(c));
  const missingProvinces = [...provinceCodes].filter((c) => !byCode.has(c));
  console.log('区县边界: ' + list.filter((r) => r.level === 'district').length + '/' + districtCodes.size +
    '，市级兜底: ' + list.filter((r) => r.level === 'city').length + '/' + districtLessCities.length +
    '，省: ' + list.filter((r) => r.level === 'province').length + '/' + provinceCodes.size);
  if (missingDistricts.length) console.log('  缺区县(' + missingDistricts.length + '): ' + missingDistricts.slice(0, 20).join(','));
  if (missingCities.length) console.log('  缺市级兜底(' + missingCities.length + '): ' + missingCities.join(','));
  if (missingProvinces.length) console.log('  缺省: ' + missingProvinces.join(','));

  const lines = ['PICABOUNDS\t1\t' + TOL];
  for (const r of list) {
    lines.push([r.code, r.level, r.bbox.join(','), ...r.rings.map((ring) => ring.join(' '))].join('\t'));
  }
  const text = lines.join('\n') + '\n';
  fs.writeFileSync(OUT_FILE, text);
  const rawMb = (Buffer.byteLength(text) / 1048576).toFixed(2);
  const deflated = zlib.deflateRawSync(text, { level: 9 }).length;
  console.log('顶点总数: ' + list.reduce((n, r) => n + r.rings.reduce((m, ring) => m + ring.length / 2, 0), 0));
  console.log('输出 district_bounds.txt: ' + rawMb + ' MiB（打进 APK deflate 后约 ' + (deflated / 1048576).toFixed(2) + ' MiB）');
  return list;
}

// ---------------------------------------------------------------- 自检

const KNOWN = [
  [116.3975, 39.9087, '110101', '北京故宫→东城区'],
  [114.3055, 30.5928, '420102', '武汉江汉路→江岸区'],
  [114.36, 30.53, '420111', '武汉珞喻路→洪山区'],
  [113.75, 23.02, '441900', '东莞市中心→东莞市(市级兜底)'],
  [121.4737, 31.2304, '310101', '上海人民广场→黄浦区'],
  [113.2644, 23.1291, '440104', '广州越秀→越秀区'],
  [104.081, 30.657, '510104', '成都春熙路→锦江区'],
  [104.0657, 30.657, '510105', '成都天府广场→青羊区'],
  [104.0665, 30.5723, '510107', '成都桐梓林→武侯区'],
  [87.6168, 43.7928, '650102', '乌鲁木齐天山→天山区'],
  [114.0623, 22.5446, '440304', '深圳市民中心→福田区'],
  [106.5505, 29.5647, '500103', '重庆解放碑→渝中区'],
  [91.1322, 29.6604, '540102', '拉萨布达拉宫→城关区'],
  [113.5439, 22.1987, '820002', '澳门半岛→澳门某堂区'],
  [114.1577, 22.3193, '810109', '香港旺角→油尖旺区'],
  [114.1588, 22.2820, '810101', '香港中环→中西区'],
];

function locate(list, lng, lat) {
  let best = null;
  for (const r of list) {
    const [minLng, minLat, maxLng, maxLat] = r.bbox;
    if (lng < minLng || lng > maxLng || lat < minLat || lat > maxLat) continue;
    for (const ring of r.rings) {
      if (pointInRing(lng, lat, ring) && (!best || levelRank(r.level) > levelRank(best.level))) best = r;
    }
  }
  return best;
}

const levelRank = (l) => (l === 'district' ? 3 : l === 'city' ? 2 : 1);

function pointInRing(x, y, flat) {
  let inside = false;
  const n = flat.length / 2;
  for (let i = 0, j = n - 1; i < n; j = i++) {
    const xi = flat[i * 2];
    const yi = flat[i * 2 + 1];
    const xj = flat[j * 2];
    const yj = flat[j * 2 + 1];
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

function loadBounds() {
  const text = fs.readFileSync(OUT_FILE, 'utf8');
  const lines = text.split('\n');
  const regions = [];
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (!line) continue;
    const cols = line.split('\t');
    regions.push({
      code: cols[0],
      level: cols[1],
      bbox: cols[2].split(',').map(Number),
      rings: cols.slice(3).map((ring) => ring.split(' ').map(Number)),
    });
  }
  return { regions };
}

function verify() {
  const data = loadBounds();
  let fail = 0;
  for (const [lng, lat, expect, label] of KNOWN) {
    const hit = locate(data.regions, lng, lat);
    const ok = hit && hit.code === expect;
    if (!ok) fail++;
    console.log((ok ? '✓' : '✗') + ' ' + label + ' → ' + (hit ? hit.code + '(' + hit.level + ')' : '无结果') + (ok ? '' : '，期望 ' + expect));
  }
  console.log(fail ? fail + ' 个自检失败' : '全部 ' + KNOWN.length + ' 个自检通过');
  process.exit(fail ? 1 : 0);
}

if (process.argv.includes('--verify')) {
  verify();
} else {
  await generate();
  verify();
}
