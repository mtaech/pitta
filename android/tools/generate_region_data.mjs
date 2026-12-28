#!/usr/bin/env node
/**
 * 生成「地区 → 鸟种」「省市区行政树」「月份 → 鸟种」三份资产。
 *
 * 输入：
 *   - 外部目录的 adcode.json       （全国行政区划：省→市→区县三级代码与名称）
 *   - 外部目录的 县级鸟种名录.csv    （精确到区县的观鸟记录汇总，含 鸟种编号/中文名/记录数）
 *   - 外部目录的 鸟种月度名录.csv    （年月 × 种的观鸟记录汇总）
 *
 * 输出（写入 app/src/main/assets/）：
 *   - regions.json        行政区划树（与 adcode 同构：code/name/children）
 *   - species_regions.json  { districts: {区县代码: [名录ID...]}, cities: {...}, provinces: {...} }
 *     记录无法落到区县时逐级上收（区县→市→省）；"未知"等无法归属的行丢弃。
 *   - species_months.json   { "12": [1~12 月记录条数...], ... }，键 = 名录 id，值 = 12 个月；
 *     跨年相加（不区分年份），几月能看到它、哪个月最密全在里面；
 *     月份筛选用的「月 → 种」由 App 加载时从这份剖面汇总，不再单独存一份
 *
 * 名称匹配：CSV 的 鸟种编号 与 App 内置郑光美第四版名录（zheng4_birds.json）的 id 不是同一套，
 * 因此按 中文名 匹配（别名表 ALIAS 处理名录间更名/拆分/合并），未命中且无合理映射的种丢弃。
 */
import fs from 'node:fs';
import path from 'node:path';

const ARGS = process.argv.slice(2);
const SRC_DIR = ARGS[0] || process.env.BIRD_REPORT_IMPORT_DIR || path.resolve(REPO, '../../bird_report_import');
const REPO = path.resolve(import.meta.dirname, '..');
const ZHENG4 = path.join(REPO, 'app/src/main/assets/zheng4_birds.json');
const OUT_REGIONS = path.join(REPO, 'app/src/main/assets/regions.json');
const OUT_SPECIES = path.join(REPO, 'app/src/main/assets/species_regions.json');
const OUT_MONTHS = path.join(REPO, 'app/src/main/assets/species_months.json');

/** CSV 鸟种中文名 → 名录中文名（更名/拆分/合并的手工别名表，来源见仓库内注释与数据核查） */
const ALIAS = {
  // ── 鸡形目
  '雉鸡': '环颈雉',            // 环颈雉旧称
  '雉鹑': '红喉雉鹑',          // 雉鹑 T.obscurus 改名
  '西方松鸡': '松鸡',
  '绿脚山鹧鸪': '绿脚树鹧鸪',
  // ── 雁形目
  '印缅斑嘴鸭': '南亚斑嘴鸭',   // A.poecilorhyncha
  '白秋沙鸭': '斑头秋沙鸭',
  '绒海番鸭': '丝绒海番鸭',
  '美洲绿翅鸭': '绿翅鸭',
  // ── 鹈形目 / 鲣鸟目 / 鹱形目
  '黄苇鳽': '黄斑苇鳽',
  '黑鳽': '黑苇鳽',
  '栗鳽': '栗头鳽',
  '暗绿背鸬鹚': '绿背鸬鹚',
  '大军舰鸟': '黑腹军舰鸟',
  '暴雪鹱': '暴风鹱',
  '日本叉尾海燕': '黑叉尾海燕',
  // ── 鹤形目
  '骨顶鸡': '白骨顶',
  '西方秧鸡': '西秧鸡',
  '红脚苦恶鸟': '红脚田鸡',
  '蓝胸秧鸡': '灰胸秧鸡',
  '白眉田鸡': '白眉苦恶鸟',
  // ── 鸻形目
  '金斑鸻': '金鸻',
  '灰斑鸻': '灰鸻',
  '海鸥': '普通海鸥',
  '蒙古银鸥': '西伯利亚银鸥',  // L.vegae mongolicus 复合体
  '黄脚银鸥': '黄腿银鸥',
  '乌灰银鸥': '小黑背银鸥',    // L.heuglini 常并入 L.fuscus
  '红嘴巨鸥': '红嘴巨燕鸥',
  '须浮鸥': '灰翅浮鸥',
  '饰胸鹬': '黄胸滨鹬',
  '白顶玄鸥': '白顶玄燕鸥',
  '长嘴鹬': '长嘴半蹼鹬',
  '西方滨鹬': '西滨鹬',
  '澳南沙锥': '拉氏沙锥',
  '欧石鸻': '石鸻',
  '麦氏贼鸥': '南极贼鸥',
  '斑海雀': '长嘴斑海雀',
  '黄嘴河燕鸥': '河燕鸥',
  // ── 鹃形目
  '鹰鹃': '大鹰鹃',
  '北方中杜鹃': '东方中杜鹃',  // C.horsfieldi 并入 C.optatus
  '北鹰鹃': '北棕腹鹰鹃',
  '霍氏鹰鹃': '棕腹鹰鹃',
  // ── 雨燕目 / 夜鹰目 / 鸮形目 / 隼形目
  '普通楼燕': '普通雨燕',
  '凤头树燕': '凤头雨燕',
  '戈氏金丝燕': '爪哇金丝燕',  // A.fuciphagus germani
  '毛腿耳夜鹰': '毛腿夜鹰',
  '黑顶蟆口鸱': '黑顶蛙口夜鹰',
  '北鹰鸮': '鹰鸮',
  '日本角鸮': '北领角鸮',
  '琉球角鸮': '优雅角鸮',
  '拟游隼': '游隼',
  // ── 䴕形目
  '茶胸斑啄木鸟': '纹胸啄木鸟',
  '鳞喉绿啄木鸟': '纹喉绿啄木鸟',
  '斑头绿拟啄木鸟': '绿拟啄木鸟',
  '金背三趾啄木鸟': '金背啄木鸟',
  // ── 雀形目（山雀/鸫/鹟/燕/鹨/莺/鹛/鸦雀/朱雀/百灵/伯劳…）
  '远东山雀': '大山雀',        // P.minor
  '苍背山雀': '大山雀',        // P.cinereus 曾作为大山雀亚种
  '川褐头山雀': '四川褐头山雀',
  '怀氏虎鸫': '虎斑地鸫',      // Z.aurea
  '红尾鸫': '红尾斑鸫',
  '黑颈鸫': '黑喉鸫',
  '藏鸫': '藏乌鸫',
  '光背地鸫': '淡背地鸫',
  '喜山光背地鸫': '喜山淡背地鸫',
  '梯氏鸫': '蒂氏鸫',
  '白冠燕尾': '白额燕尾',
  '琉璃蓝鹟': '白腹暗蓝鹟',    // C.cumatilis
  '侏蓝仙鹟': '侏蓝姬鹟',
  '淡色沙燕': '淡色崖沙燕',
  '褐喉沙燕': '灰喉沙燕',
  '白腹毛脚燕': '烟腹毛脚燕',
  '洋斑燕': '洋燕',
  '理氏鹨': '田鹨',            // A.richardi
  '日本树莺': '短翅树莺',      // H.diphone
  '休氏树莺': '喜山黄腹树莺',
  '栗头地莺': '栗头树莺',
  '戈氏岩鹀': '灰眉岩鹀',
  '硫磺鹀': '硫黄鹀',
  '旋木雀': '欧亚旋木雀',
  '饭岛柳莺': '日本冕柳莺',
  '东方叽喳柳莺': '叽喳柳莺',
  '史氏蝗莺': '东亚蝗莺',
  '棕褐短翅莺': '棕褐短翅蝗莺',
  '北短翅莺': '北短翅蝗莺',
  '斑胸短翅莺': '斑胸短翅蝗莺',
  '高山短翅莺': '高山短翅蝗莺',
  '中华短翅莺': '中华短翅蝗莺',
  '四川短翅莺': '四川短翅蝗莺',
  '台湾短翅莺': '台湾短翅蝗莺',
  '巨嘴短翅莺': '巨嘴短翅蝗莺',
  '噪大苇莺': '噪苇莺',
  '芦苇莺': '芦莺',
  '水蒲苇莺': '蒲苇莺',
  '沙白喉林莺': '漠白喉林莺',
  '亚洲漠地林莺': '荒漠林莺',
  '纹胸巨鹛': '纹胸鹛',
  '锈额斑翅鹛': '栗额斑翅鹛',
  '点斑林鸽': '斑林鸽',
  '金头缝叶莺': '金头扇尾莺',  // Cisticola exilis 旧称
  '金翅噪鹛': '红顶噪鹛',
  '赤尾噪鹛': '红尾噪鹛',
  '靛冠噪鹛': '蓝冠噪鹛',
  '玉山噪鹛': '台湾噪鹛',
  '丽色噪鹛': '丽色奇鹛',
  '赤脸薮鹛': '灰头薮鹛',
  '棕臀噪鹛': '棕臀凤鹛',
  '高山雀鹛': '中华雀鹛',
  '橙额鸦雀': '黄额鸦雀',
  '喜山红眉朱雀': '红眉朱雀',
  '玫红眉朱雀': '粉眉朱雀',
  '喜山点翅朱雀': '点翅朱雀',
  '褐头岭雀': '褐头朱雀',      // Leucosticte/Carpodacus sillemi
  '中华鹪鹛': '鳞胸鹪鹛',
  '楔嘴鹩鹛': '楔嘴穗鹛',
  '黑胸楔嘴鹩鹛': '黑胸楔嘴穗鹛',
  '褐山鹪莺': '山鹪莺',
  '黑胸山鹪莺': '黑喉山鹪莺',
  '紫颊直嘴太阳鸟': '紫颊太阳鸟',
  '紫色花蜜鸟': '紫花蜜鸟',
  '白项凤鹛': '白颈凤鹛',
  '黑额凤鹛': '黑颏凤鹛',
  '蓝额长脚地鸲': '蓝额地鸲',
  '印支绿鹊': '黄胸绿鹊',
  '鹊色鹂': '鹊鹂',
  '黑鸣鹃鵙': '暗灰鹃鵙',
  '路德雀鹛': '路氏雀鹛',
  '亚洲短趾百灵': '短趾百灵',
  '二斑百灵': '双斑百灵',
  '白翅百灵': '白翅云雀',
  '日本云雀': '云雀',
  '草原灰伯劳': '西灰伯劳',
  // ── 鹦形目
  '蓝腰短尾鹦鹉': '蓝腰鹦鹉',
};

/** 名录中完全没有对应物种、无法合理归并的 CSV 种名（多为偶见/迷鸟或名录未收录） */
const DROPPED = new Set([
  '冠麻鸭', '丛林鸦', '剑嘴鹛', '大草莺', '黄喉噪鹛', '乌雕鸮', '岛鸫', '旅鸫', '大斑鹡鸰', '杂色地鸫',
]);

/**
 * 旧行政区划代码 → 新代码（民政部区划调整，观鸟记录中心数据仍用旧码）。
 * 目标码须存在于 adcode.json；无法对应到具体区县的旧码归到市本级（cities）。
 */
const COUNTY_REMAP = {
  '410306': '410308', // 河南洛阳 吉利区 → 孟津区
  '350681': '350604', // 福建漳州 龙海市 → 龙海区
  '350625': '350605', // 福建漳州 长泰县 → 长泰区
  '350427': '350405', // 福建三明 沙县 → 沙县区
  '350403': '350404', // 福建三明 三元区(旧) → 三元区(新)
  '654223': '654203', // 新疆塔城 沙湾县 → 沙湾市
  '320602': '320613', // 江苏南通 崇川区(旧) → 崇川区(新)
  '320684': '320614', // 江苏南通 海门市 → 海门区
  '421023': '421024', // 湖北荆州 江陵县(旧码) → 江陵县
  '520522': '520581', // 贵州毕节 黔西县 → 黔西市
  '520221': '520204', // 贵州六盘水 水城县 → 水城区
  '532331': '532302', // 云南楚雄 禄丰县 → 禄丰市
  '450127': '450181', // 广西南宁 横县 → 横州市
  '610322': '610305', // 陕西宝鸡 凤翔县 → 凤翔区
  '610928': '610981', // 陕西安康 旬阳县 → 旬阳市
  '431121': '431181', // 湖南永州 祁阳县 → 祁阳市
  '513425': '513402', // 四川凉山 会理县 → 会理市
  '460301': '460300', // 海南三沙市(旧码) → 三沙市(市本级)
  '659010': '659200', // 新疆 胡杨河市(旧码) → 胡杨河市
  '340211': '340200', // 安徽芜湖（旧伪码，无法确认子区）→ 市本级
  '632825': '632800', // 青海海西（直辖行委旧码）→ 州本级
  '232718': '232700', // 黑龙江大兴安岭（旧伪码）→ 地区本级
  '410312': '410300', // 河南洛阳（旧伪码）→ 市本级
};

/** 香港 8100xx / 999077 旧区码 → 香港市本级（adcode 城市 810000） */
const HONG_KONG_CITY = '810000';
const HK_RE = /^810\d{3}$/;

function main() {
  // 1. 名录
  const birds = JSON.parse(fs.readFileSync(ZHENG4, 'utf8'));
  const nameToId = new Map(birds.map((b) => [b.chineseName, b.id]));
  const idSet = new Set(birds.map((b) => b.id));
  if (nameToId.size !== birds.length) throw new Error('名录中文名有重复');

  // 2. 行政区划索引
  const adcode = JSON.parse(fs.readFileSync(path.join(SRC_DIR, 'adcode.json'), 'utf8'));
  const districtOf = new Map(); // code -> {name, cityCode, cityName, provCode, provName}
  const cityOf = new Map();     // code -> {name, provCode, provName, hasDistricts}
  const provOf = new Map();
  for (const p of adcode) {
    provOf.set(p.code, p.name);
    for (const c of p.cities) {
      cityOf.set(c.code, { name: c.name, provCode: p.code, provName: p.name, districts: c.districts.length });
      for (const d of c.districts) {
        districtOf.set(d.code, { name: d.name, cityCode: c.code, cityName: c.name, provCode: p.code, provName: p.name });
      }
    }
  }

  // 3. 读 CSV
  const csv = fs.readFileSync(path.join(SRC_DIR, '县级鸟种名录.csv'), 'utf8').replace(/^\uFEFF/, '');
  const lines = csv.split(/\r?\n/).filter((l) => l.trim().length > 0);
  const header = lines[0].split(',');
  console.log('CSV header:', header.join('|'));

  // 4. 逐行归属：speciesId → regionCode（区县/市/省三级分开收）
  const districts = new Map(); // countyCode -> Set<id>
  const cities = new Map();    // cityCode -> Set<id>
  const provinces = new Map(); // provCode -> Set<id>

  let rows = 0, rowsMapped = 0, rowsSpeciesDropped = 0, rowsCountyDropped = 0;
  const speciesMiss = new Map(); // name -> rows
  const countyMiss = new Map();  // code -> rows

  for (let i = 1; i < lines.length; i++) {
    const parts = lines[i].split(',');
    if (parts.length < 12) continue;
    rows++;
    const name = parts[7].trim();
    const countyCode = parts[5].trim();
    const recs = Number(parts[11]) || 0;

    // 4a. 种名 → 名录 id
    let id = nameToId.get(name);
    if (id === undefined && ALIAS[name]) id = nameToId.get(ALIAS[name]);
    if (id === undefined) {
      if (!DROPPED.has(name)) speciesMiss.set(name, (speciesMiss.get(name) || 0) + recs);
      rowsSpeciesDropped += recs;
      continue;
    }

    // 4b. 区县代码 → 区域代码（区县 → 市 → 省 逐级上收）
    let regionCode = resolveCounty(countyCode, { districtOf, cityOf, provOf });
    if (regionCode == null) {
      countyMiss.set(countyCode + ':' + (parts[0] + '/' + parts[2]), (countyMiss.get(countyCode + ':' + (parts[0] + '/' + parts[2])) || 0) + recs);
      rowsCountyDropped += recs;
      continue;
    }

    rowsMapped += recs;
    const level = regionLevel(regionCode, { districtOf, cityOf, provOf });
    const target = level === 'province' ? provinces : level === 'city' ? cities : districts;
    if (!target.has(regionCode)) target.set(regionCode, new Set());
    target.get(regionCode).add(id);
  }

  // 5. 输出
  const toSortedArray = (set) => [...set].sort((a, b) => a - b);
  const speciesRegions = {
    districts: Object.fromEntries([...districts.entries()].sort().map(([k, v]) => [k, toSortedArray(v)])),
    cities: Object.fromEntries([...cities.entries()].sort().map(([k, v]) => [k, toSortedArray(v)])),
    provinces: Object.fromEntries([...provinces.entries()].sort().map(([k, v]) => [k, toSortedArray(v)])),
  };

  fs.writeFileSync(OUT_REGIONS, JSON.stringify(adcode, null, 0));
  fs.writeFileSync(OUT_SPECIES, JSON.stringify(speciesRegions));
  console.log('\n写出:', OUT_REGIONS, '(', fs.statSync(OUT_REGIONS).size, 'bytes )');
  console.log('写出:', OUT_SPECIES, '(', fs.statSync(OUT_SPECIES).size, 'bytes )');

  // 6. 统计
  console.log('\n=== 汇总 ===');
  console.log('CSV 数据行(区县×种):', rows.toLocaleString());
  const totalRecs = rowsMapped + rowsSpeciesDropped + rowsCountyDropped;
  console.log('记录数合计:', totalRecs.toLocaleString());
  console.log('成功归属记录数:', rowsMapped.toLocaleString(), '(' + (rowsMapped / totalRecs * 100).toFixed(2) + '%)');
  console.log('种名未映射丢弃:', rowsSpeciesDropped.toLocaleString(), '区县无法归属丢弃:', rowsCountyDropped.toLocaleString());
  console.log('区县级区域数:', districts.size, '市级(本级)区域数:', cities.size, '省级(本级)区域数:', provinces.size);

  const pairCount = districts.size * 0 + [...districts.values()].reduce((s, v) => s + v.size, 0)
    + [...cities.values()].reduce((s, v) => s + v.size, 0)
    + [...provinces.values()].reduce((s, v) => s + v.size, 0);
  console.log('(区域, 鸟种) 对总数:', pairCount.toLocaleString());

  if (speciesMiss.size) {
    console.log('\n=== 种名未命中（未在别名表/丢弃表中）===');
    for (const [k, v] of [...speciesMiss.entries()].sort((a, b) => b[1] - a[1])) console.log(' ', k, v, 'recs');
  }
  if (countyMiss.size) {
    console.log('\n=== 区县无法归属 ===');
    for (const [k, v] of [...countyMiss.entries()].sort((a, b) => b[1] - a[1])) console.log(' ', k, v, 'recs');
  }

  // 7. 鸟种 × 月份：读 鸟种月度名录.csv，算出每个种的 12 个月记录条数
  //    （跨年相加；月份筛选用的「月→种」由它汇总而来，不再单独存一份）
  const monthCsv = fs.readFileSync(path.join(SRC_DIR, '鸟种月度名录.csv'), 'utf8').replace(/^\uFEFF/, '');
  const mLines = monthCsv.split(/\r?\n/).filter((l) => l.trim().length > 0);
  const mHeader = mLines[0].split(',');
  const col = (name) => {
    const i = mHeader.indexOf(name);
    if (i < 0) throw new Error('鸟种月度名录.csv 缺少列: ' + name);
    return i;
  };
  const cMonth = col('月'), cName = col('鸟种中文名'), cRecs = col('记录数');

  const monthRecs = new Map();   // 源表记录条数（含未映射的种，用于与分布表对账）
  const monthKept = new Map();   // 只算映射到名录的种
  const bySpecies = new Map();   // 名录 id -> Int[12]，索引 0 = 1月
  const monthMiss = new Map();
  let mRows = 0, mDropped = 0;
  for (let i = 1; i < mLines.length; i++) {
    const parts = mLines[i].split(',');
    if (parts.length < mHeader.length) continue;
    mRows++;
    const month = parts[cMonth].trim();
    if (!/^(0[1-9]|1[0-2])$/.test(month)) throw new Error('非法月份: ' + month);
    const recs = Number(parts[cRecs]) || 0;
    monthRecs.set(month, (monthRecs.get(month) || 0) + recs);

    const name = parts[cName].trim();
    let id = nameToId.get(name);
    if (id === undefined && ALIAS[name]) id = nameToId.get(ALIAS[name]);
    if (id === undefined) {
      if (!DROPPED.has(name)) monthMiss.set(name, (monthMiss.get(name) || 0) + recs);
      mDropped += recs;
      continue;
    }
    if (!bySpecies.has(id)) bySpecies.set(id, new Array(12).fill(0));
    bySpecies.get(id)[Number(month) - 1] += recs;
    monthKept.set(month, (monthKept.get(month) || 0) + recs);
  }

  // 从 per-species 剖面汇总出「月 -> 种 / 条数」，用于 stdout 报告
  const months = new Map();
  for (const [id, profile] of bySpecies) {
    profile.forEach((v, m) => {
      if (v <= 0) return;
      const key = String(m + 1).padStart(2, '0');
      if (!months.has(key)) months.set(key, new Set());
      months.get(key).add(id);
    });
  }

  const speciesMonths = Object.fromEntries(
    [...bySpecies.entries()].sort((a, b) => a[0] - b[0]).map(([id, profile]) => [id, profile])
  );
  fs.writeFileSync(OUT_MONTHS, JSON.stringify(speciesMonths));
  console.log('写出:', OUT_MONTHS, '(', (fs.statSync(OUT_MONTHS).size / 1024).toFixed(0), 'KB,', bySpecies.size, '种 )');

  console.log('\n=== 月度（' + mRows.toLocaleString() + ' 行） ===');
  const distPath = path.join(SRC_DIR, '鸟种月度分布_按月.csv');
  const dist = fs.existsSync(distPath) ? readMonthDist(distPath) : null;
  for (const month of [...monthRecs.keys()].sort()) {
    const line = '  ' + month + ' 月: 名录 ' + months.get(month).size + ' 种 / ' + monthKept.get(month).toLocaleString() + ' 条';
    console.log(dist && dist.has(month)
      ? line + '  | 分布表 ' + dist.get(month).species + ' 种 / ' + dist.get(month).recs.toLocaleString() + ' 条'
      : line);
  }
  console.log('种名未映射丢弃记录数:', mDropped.toLocaleString());
  if (monthMiss.size) {
    console.log('=== 月度种名未命中 ===');
    for (const [k, v] of [...monthMiss.entries()].sort((a, b) => b[1] - a[1])) console.log(' ', k, v, 'recs');
  }

  // 8. 校验
  let badIds = 0;
  for (const map of [districts, cities, provinces]) {
    for (const [code, set] of map) {
      if (!/^\d{4,6}$/.test(code)) { console.error('非法区域码:', code); badIds++; }
      for (const id of set) if (!idSet.has(id)) { console.error('非法鸟种 id:', id, 'in', code); badIds++; }
    }
  }
  // 同口径校验：月度记录条数必须与 鸟种月度分布_按月.csv 对得上
  if (dist) {
    for (const [month, v] of dist) {
      if (monthRecs.get(month) !== v.recs) {
        throw new Error('月度记录条数不一致 ' + month + ': ' + monthRecs.get(month) + ' vs ' + v.recs);
      }
    }
  }
  for (const [code, set] of months) {
    if (!/^(0[1-9]|1[0-2])$/.test(code)) { console.error('非法月份:', code); badIds++; }
    for (const id of set) if (!idSet.has(id)) { console.error('非法鸟种 id:', id, 'in month', code); badIds++; }
  }
  for (const [id, profile] of bySpecies) {
    if (!idSet.has(id)) { console.error('非法鸟种 id:', id, 'in monthly profile'); badIds++; }
    if (profile.length !== 12) { console.error('月度剖面长度不对:', id, profile.length); badIds++; }
    if (profile.some((v) => !Number.isFinite(v) || v < 0)) { console.error('月度剖面有非法值:', id, profile); badIds++; }
  }
  console.log(badIds === 0 ? '\n校验通过：所有区域码、鸟种 id 与月份均合法' : '\n校验失败: ' + badIds);
}

/** 读 鸟种月度分布_按月.csv → Map<月, {species, recs}> */
function readMonthDist(file) {
  const out = new Map();
  const lines = fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/);
  for (let i = 1; i < lines.length; i++) {
    if (!lines[i].trim()) continue;
    const p = lines[i].split(',');
    out.set(p[0].trim(), { species: Number(p[1]), recs: Number(p[2]) });
  }
  return out;
}

function resolveCounty(countyCode, { districtOf, cityOf, provOf }) {
  if (countyCode === '未知' || !/^\d+$/.test(countyCode)) return null;
  if (districtOf.has(countyCode)) return countyCode;
  if (cityOf.has(countyCode)) return countyCode;
  if (provOf.has(countyCode)) return countyCode;
  const remapped = COUNTY_REMAP[countyCode];
  if (remapped) return remapped;
  if (HK_RE.test(countyCode) || countyCode === '999077') return HONG_KONG_CITY;
  return null;
}

function regionLevel(code, { districtOf, cityOf, provOf }) {
  if (provOf.has(code) && !cityOf.has(code) && !districtOf.has(code)) return 'province';
  if (cityOf.has(code) && !districtOf.has(code)) return 'city';
  return 'district';
}

main();
