//! 基于中国观鸟记录中心县/市/省级名录（及海外国家级分布）的离线地区少见度评级引擎。
//!
//! 资产优先级：
//! 1. `data/taxon/bird_county_rarity.json.gz`（中国观鸟记录中心 1980~2024 实测：2,748 区县 × 1,656 鸟种）；
//! 2. `data/taxon/bird_regions.json`（省级兜底，补充港澳台等记录）；
//! 3. `data/taxon/bird_countries.json`（海外国家分布）。
//!
//! 查询按 **区县 → 地级市 → 省级 → 国家** 自动平滑降级：
//! 若目标区县历史观测样本稀疏（不足 200 条记录或不足 40 种），自动升至所属地级市或省级，
//! 避免冷门县把常见菜鸟误判为“本地无记录”。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read as _;
use std::path::Path;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

use crate::region::{
    CHINA_COUNTRY_CODE, GLOBAL_COUNTRY_CODE, TaxonSynonymTable, default_bird_synonym_table,
    is_species_in_country_with_table, load_bird_countries, load_bird_regions,
    normalize_china_province_name, normalize_scientific_name,
};

/// 离线县级观鸟记录中心少见度压缩资产文件名（位于 `data/taxon/`）。
pub const BIRD_COUNTY_RARITY_GZ: &str = "bird_county_rarity.json.gz";

const MIN_COUNTY_OBS: u64 = 200;
const MIN_COUNTY_SPECIES: usize = 40;
const MIN_CITY_OBS: u64 = 100;
const MIN_CITY_SPECIES: usize = 25;

/// 地区少见度分级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RarityLevel {
    /// 目标地区历史无记录（迷鸟 / 新记录 / 高危误识别，最高核对优先级）
    NotRecorded,
    /// 目标地区罕见
    Rare,
    /// 目标地区少见
    Uncommon,
    /// 目标地区常见
    Common,
    /// 缺少目标地区或离线名录数据
    Unknown,
}

impl RarityLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRecorded => "not_recorded",
            Self::Rare => "rare",
            Self::Uncommon => "uncommon",
            Self::Common => "common",
            Self::Unknown => "unknown",
        }
    }

    /// 是否属于需要置顶核对的地区少见/罕见/无记录种。
    pub fn needs_priority_review(self) -> bool {
        matches!(self, Self::NotRecorded | Self::Rare | Self::Uncommon)
    }
}

/// 实际命中并用于评级的地理粒度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RarityScopeLevel {
    County,
    City,
    Province,
    Country,
    None,
}

impl RarityScopeLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::County => "county",
            Self::City => "city",
            Self::Province => "province",
            Self::Country => "country",
            Self::None => "none",
        }
    }
}

/// 少见度查询目标地理范围。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegionQuery {
    pub country_code: Option<String>,
    pub province: Option<String>,
    pub city: Option<String>,
    pub district: Option<String>,
    pub county_code: Option<String>,
}

/// 单个物种在目标地区的少见度评估结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RarityAssessment {
    pub level: RarityLevel,
    pub scope_level: RarityScopeLevel,
    pub scope_label: String,
    pub record_count: u32,
    pub total_scope_records: u64,
    pub badge: Option<String>,
}

impl RarityAssessment {
    pub fn unknown() -> Self {
        Self {
            level: RarityLevel::Unknown,
            scope_level: RarityScopeLevel::None,
            scope_label: String::new(),
            record_count: 0,
            total_scope_records: 0,
            badge: None,
        }
    }
}

#[derive(Debug, Clone)]
struct RegionBucket {
    label: String,
    /// `canonical_species_id -> record_count`
    counts: HashMap<usize, u32>,
    total_obs: u64,
    species_count: usize,
    rare_cutoff: u32,
    uncommon_cutoff: u32,
}

impl RegionBucket {
    fn from_counts(label: String, counts: HashMap<usize, u32>) -> Self {
        let species_count = counts.len();
        let total_obs: u64 = counts.values().map(|&c| u64::from(c)).sum();
        let (rare_cutoff, uncommon_cutoff) = compute_cutoffs(&counts, total_obs);
        Self {
            label,
            counts,
            total_obs,
            species_count,
            rare_cutoff,
            uncommon_cutoff,
        }
    }

    fn assess_species_ids(&self, ids: &[usize], scope_level: RarityScopeLevel) -> RarityAssessment {
        let count: u32 = ids
            .iter()
            .filter_map(|id| self.counts.get(id).copied())
            .fold(0u32, u32::saturating_add);
        let level = if count == 0 {
            RarityLevel::NotRecorded
        } else if count <= self.rare_cutoff {
            RarityLevel::Rare
        } else if count <= self.uncommon_cutoff {
            RarityLevel::Uncommon
        } else {
            RarityLevel::Common
        };
        let badge = match level {
            RarityLevel::NotRecorded => Some(format!("{}无记录", self.label)),
            RarityLevel::Rare => Some(format!("{}罕见({count})", self.label)),
            RarityLevel::Uncommon => Some(format!("{}少见({count})", self.label)),
            RarityLevel::Common | RarityLevel::Unknown => None,
        };
        RarityAssessment {
            level,
            scope_level,
            scope_label: self.label.clone(),
            record_count: count,
            total_scope_records: self.total_obs,
            badge,
        }
    }
}

/// 根据区/市/省全部物种的观测频次分布计算自适应分位阈值（P15 为罕见、P35 为少见）。
fn compute_cutoffs(counts: &HashMap<usize, u32>, total_obs: u64) -> (u32, u32) {
    if counts.is_empty() {
        return (0, 0);
    }
    let mut vals: Vec<u32> = counts.values().copied().filter(|&v| v > 0).collect();
    if vals.is_empty() {
        return (0, 0);
    }
    vals.sort_unstable();
    let n = vals.len();
    let p15 = vals[((n - 1) * 15) / 100];
    let p35 = vals[((n - 1) * 35) / 100];
    // 样本量很小的地区用较低保底，大样本地区（如浦东/海淀/全省）允许更高的绝对次数进入罕见/少见
    let scale_floor_rare = if total_obs >= 50_000 {
        5
    } else if total_obs >= 5_000 {
        3
    } else {
        2
    };
    let rare_cutoff = p15.max(scale_floor_rare);
    let scale_floor_uncommon = if total_obs >= 50_000 {
        15
    } else if total_obs >= 5_000 {
        8
    } else {
        5
    };
    let uncommon_cutoff = p35.max(rare_cutoff.saturating_add(1)).max(scale_floor_uncommon);
    (rare_cutoff, uncommon_cutoff)
}

/// 少见度资产元信息（供内置插件展示版本、来源与热更新状态）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RarityAssetMeta {
    pub version: u32,
    pub source: String,
    pub updated_at: String,
    pub origin: String,
    pub file_path: Option<String>,
    pub species_count: usize,
    pub county_count: usize,
    pub city_count: usize,
    pub province_count: usize,
}

#[derive(Deserialize)]
struct RawCountyAsset {
    #[serde(default = "default_asset_version")]
    version: u32,
    #[serde(default)]
    source: String,
    #[serde(default)]
    updated_at: String,
    species: Vec<String>,
    counties: Vec<RawCountyRow>,
}

fn default_asset_version() -> u32 {
    1
}

#[derive(Deserialize)]
struct RawCountyRow {
    p: String,
    #[allow(dead_code)]
    pc: String,
    c: String,
    cc: String,
    d: String,
    dc: String,
    r: Vec<[u32; 2]>,
}

fn norm_admin_key(raw: &str) -> String {
    raw.trim().replace(' ', "")
}

fn strip_admin_suffix(raw: &str) -> String {
    let t = norm_admin_key(raw);
    for suffix in [
        "特别行政区",
        "维吾尔自治区",
        "回族自治区",
        "壮族自治区",
        "自治区",
        "自治州",
        "自治县",
        "自治旗",
        "地区",
        "新区",
        "林区",
        "矿区",
        "市",
        "省",
        "区",
        "县",
        "旗",
        "盟",
    ] {
        if let Some(stem) = t.strip_suffix(suffix)
            && stem.chars().count() >= 2
        {
            return stem.to_owned();
        }
    }
    t
}

/// 县/市/省/国家四级离线地区少见度索引。
#[derive(Debug, Default)]
pub struct RegionalRarityIndex {
    /// 规范化拉丁学名（含同物异名展开）-> 资产中的全部 species_id
    sci_to_ids: HashMap<String, Vec<usize>>,
    /// 县代码 -> 区县桶
    counties_by_code: HashMap<String, RegionBucket>,
    /// `(norm_prov, norm_city, norm_dist)` -> 县代码
    county_code_by_pcd: HashMap<(String, String, String), String>,
    /// `(norm_prov, norm_dist)` -> 县代码（唯一命中时使用）
    county_code_by_pd: HashMap<(String, String), String>,
    /// `(norm_prov, stripped_dist)` -> 县代码（宽松后缀匹配）
    county_code_by_pd_loose: HashMap<(String, String), String>,
    /// 市代码 -> 市级桶
    cities_by_code: HashMap<String, RegionBucket>,
    /// `(norm_prov, norm_city)` -> 市代码
    city_code_by_pc: HashMap<(String, String), String>,
    /// `(norm_prov, stripped_city)` -> 市代码
    city_code_by_pc_loose: HashMap<(String, String), String>,
    /// 规范省名 -> 省级桶（优先由记录中心县级表聚合，缺失省份由 `bird_regions.json` 补齐）
    provinces_by_name: HashMap<String, RegionBucket>,
    /// 省 -> 市 -> 县 行政区划选项树（按名称排序，供前端选择地区）
    admin_tree: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    /// 海外国家级分布（来自 `bird_countries.json`）
    countries: HashMap<String, HashSet<String>>,
    /// `counties_by_code` 非空标记
    has_county_data: bool,
    /// 当前生效的资产元信息
    meta: RarityAssetMeta,
}

impl RegionalRarityIndex {
    /// 从 `taxon_dir` 加载内置离线少见度资产（缺失任一文件时安静跳过并平滑降级）。
    pub fn load_from_taxon_dir(taxon_dir: &Path) -> Self {
        Self::load_with_override(None, taxon_dir)
    }

    /// 优先加载插件可热更新覆盖文件 `override_county_gz`，未提供或读取失败时回退内置 `taxon_dir`。
    pub fn load_with_override(override_county_gz: Option<&Path>, taxon_dir: &Path) -> Self {
        let mut index = Self::default();
        let synonyms = default_bird_synonym_table();

        let mut loaded_override = false;
        if let Some(ov_path) = override_county_gz
            && ov_path.is_file()
            && let Ok(bytes) = std::fs::read(ov_path)
            && index.load_county_gzip_bytes(&bytes, synonyms).is_ok()
        {
            index.meta.origin = "plugin_override".to_owned();
            index.meta.file_path = Some(ov_path.to_string_lossy().to_string());
            loaded_override = true;
        }

        if !loaded_override {
            let county_path = taxon_dir.join(BIRD_COUNTY_RARITY_GZ);
            if county_path.is_file()
                && let Ok(bytes) = std::fs::read(&county_path)
                && index.load_county_gzip_bytes(&bytes, synonyms).is_ok()
            {
                index.meta.origin = "builtin".to_owned();
                index.meta.file_path = Some(county_path.to_string_lossy().to_string());
            }
        }

        // 用 `bird_regions.json` 补充县级表中可能未覆盖到的省份（例如台湾/香港/澳门）
        let prov_fallback = load_bird_regions(taxon_dir);
        if !prov_fallback.is_empty() {
            index.merge_province_fallback(&prov_fallback, synonyms);
        }

        index.countries = load_bird_countries(taxon_dir);
        index.refresh_meta_counts();
        index
    }

    /// 校验一份县级名录 `.json.gz` 字节流是否合法并返回解析后的资产摘要（供插件热更新前校验）。
    pub fn validate_county_gzip_bytes(gz_bytes: &[u8]) -> Result<RarityAssetMeta, String> {
        let mut tmp = Self::default();
        tmp.load_county_gzip_bytes(gz_bytes, default_bird_synonym_table())?;
        if tmp.counties_by_code.is_empty() {
            return Err("名录包中未包含有效区县数据".to_owned());
        }
        tmp.refresh_meta_counts();
        Ok(tmp.meta)
    }

    fn refresh_meta_counts(&mut self) {
        self.meta.county_count = self.counties_by_code.len();
        self.meta.city_count = self.cities_by_code.len();
        self.meta.province_count = self.provinces_by_name.len();
    }

    pub fn meta(&self) -> &RarityAssetMeta {
        &self.meta
    }

    /// 从 gzip 字节流加载县级鸟种名录并自动聚合市级与省级桶。
    pub fn load_county_gzip_bytes(
        &mut self,
        gz_bytes: &[u8],
        synonyms: &TaxonSynonymTable,
    ) -> Result<(), String> {
        let mut dec = GzDecoder::new(gz_bytes);
        let mut json_text = String::new();
        dec.read_to_string(&mut json_text)
            .map_err(|e| format!("解压县级名录失败: {e}"))?;
        let raw: RawCountyAsset =
            serde_json::from_str(&json_text).map_err(|e| format!("解析县级名录失败: {e}"))?;
        self.ingest_raw_asset(raw, synonyms);
        Ok(())
    }

    fn register_species_name(&mut self, sci: &str, sid: usize, synonyms: &TaxonSynonymTable) {
        let norm = normalize_scientific_name(sci);
        if norm.is_empty() {
            return;
        }
        let mut keys = synonyms.synonyms_of(&norm);
        if !keys.contains(&norm) {
            keys.push(norm);
        }
        for k in keys {
            let entry = self.sci_to_ids.entry(k).or_default();
            if !entry.contains(&sid) {
                entry.push(sid);
            }
        }
    }

    fn ingest_raw_asset(&mut self, raw: RawCountyAsset, synonyms: &TaxonSynonymTable) {
        self.meta.version = raw.version;
        self.meta.source = if raw.source.trim().is_empty() {
            "birdreport".to_owned()
        } else {
            raw.source.trim().to_owned()
        };
        self.meta.updated_at = raw.updated_at.trim().to_owned();
        self.meta.species_count = raw.species.len();

        for (sid, sci) in raw.species.iter().enumerate() {
            self.register_species_name(sci, sid, synonyms);
        }

        let mut city_acc: HashMap<String, (String, String, HashMap<usize, u32>)> = HashMap::new();
        let mut prov_acc: HashMap<String, HashMap<usize, u32>> = HashMap::new();
        let mut pd_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut pd_loose_counts: HashMap<(String, String), usize> = HashMap::new();

        for row in raw.counties {
            let prov_norm = normalize_china_province_name(&row.p)
                .map(str::to_owned)
                .unwrap_or_else(|| norm_admin_key(&row.p));
            let city_norm = norm_admin_key(&row.c);
            let dist_norm = norm_admin_key(&row.d);
            if prov_norm.is_empty() || dist_norm.is_empty() || row.dc.is_empty() {
                continue;
            }

            let mut counts: HashMap<usize, u32> = HashMap::with_capacity(row.r.len());
            for [sid_u32, cnt] in row.r {
                if cnt == 0 {
                    continue;
                }
                let sid = sid_u32 as usize;
                *counts.entry(sid).or_insert(0) =
                    counts.get(&sid).copied().unwrap_or(0).saturating_add(cnt);
            }

            // 聚合进市级与省级
            if !row.cc.is_empty() && !city_norm.is_empty() {
                let city_entry = city_acc.entry(row.cc.clone()).or_insert_with(|| {
                    (prov_norm.clone(), city_norm.clone(), HashMap::new())
                });
                for (&sid, &cnt) in &counts {
                    *city_entry.2.entry(sid).or_insert(0) =
                        city_entry.2.get(&sid).copied().unwrap_or(0).saturating_add(cnt);
                }
            }
            let prov_entry = prov_acc.entry(prov_norm.clone()).or_default();
            for (&sid, &cnt) in &counts {
                *prov_entry.entry(sid).or_insert(0) =
                    prov_entry.get(&sid).copied().unwrap_or(0).saturating_add(cnt);
            }

            // 写入行政区划选项树
            self.admin_tree
                .entry(prov_norm.clone())
                .or_default()
                .entry(if city_norm.is_empty() {
                    prov_norm.clone()
                } else {
                    city_norm.clone()
                })
                .or_default()
                .insert(dist_norm.clone());

            let bucket = RegionBucket::from_counts(dist_norm.clone(), counts);
            self.counties_by_code.insert(row.dc.clone(), bucket);

            if !city_norm.is_empty() {
                self.county_code_by_pcd
                    .insert((prov_norm.clone(), city_norm.clone(), dist_norm.clone()), row.dc.clone());
            }
            let pd_key = (prov_norm.clone(), dist_norm.clone());
            *pd_counts.entry(pd_key.clone()).or_insert(0) += 1;
            self.county_code_by_pd.entry(pd_key).or_insert_with(|| row.dc.clone());

            let pd_loose = (prov_norm, strip_admin_suffix(&dist_norm));
            *pd_loose_counts.entry(pd_loose.clone()).or_insert(0) += 1;
            self.county_code_by_pd_loose
                .entry(pd_loose)
                .or_insert_with(|| row.dc.clone());
        }

        // 剔除省内重名的区县宽松键，避免误配（例如同省两个“城区”/“郊区”）
        for (k, n) in pd_counts {
            if n > 1 {
                self.county_code_by_pd.remove(&k);
            }
        }
        for (k, n) in pd_loose_counts {
            if n > 1 {
                self.county_code_by_pd_loose.remove(&k);
            }
        }

        for (cc, (prov_norm, city_norm, counts)) in city_acc {
            let bucket = RegionBucket::from_counts(city_norm.clone(), counts);
            self.cities_by_code.insert(cc.clone(), bucket);
            self.city_code_by_pc
                .insert((prov_norm.clone(), city_norm.clone()), cc.clone());
            self.city_code_by_pc_loose
                .entry((prov_norm, strip_admin_suffix(&city_norm)))
                .or_insert(cc);
        }

        for (prov_norm, counts) in prov_acc {
            let bucket = RegionBucket::from_counts(prov_norm.clone(), counts);
            self.provinces_by_name.insert(prov_norm, bucket);
        }

        self.has_county_data = !self.counties_by_code.is_empty();
    }

    fn merge_province_fallback(
        &mut self,
        bird_regions: &HashMap<String, HashMap<String, u32>>,
        synonyms: &TaxonSynonymTable,
    ) {
        let mut next_sid = self
            .sci_to_ids
            .values()
            .flatten()
            .copied()
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let mut per_prov: HashMap<String, HashMap<usize, u32>> = HashMap::new();

        for (sci, prov_map) in bird_regions {
            let norm_sci = normalize_scientific_name(sci);
            if norm_sci.is_empty() {
                continue;
            }
            let sid = if let Some(existing) = self.sci_to_ids.get(&norm_sci).and_then(|v| v.first())
            {
                *existing
            } else {
                let id = next_sid;
                next_sid += 1;
                self.register_species_name(&norm_sci, id, synonyms);
                id
            };
            for (prov_raw, &cnt) in prov_map {
                if cnt == 0 {
                    continue;
                }
                let prov_norm = normalize_china_province_name(prov_raw)
                    .map(str::to_owned)
                    .unwrap_or_else(|| norm_admin_key(prov_raw));
                if self.provinces_by_name.contains_key(&prov_norm) {
                    continue;
                }
                let entry = per_prov.entry(prov_norm).or_default();
                let cur = entry.entry(sid).or_insert(0);
                *cur = (*cur).max(cnt);
            }
        }

        for (prov_norm, counts) in per_prov {
            self.admin_tree.entry(prov_norm.clone()).or_default();
            self.provinces_by_name
                .insert(prov_norm.clone(), RegionBucket::from_counts(prov_norm, counts));
        }
    }

    pub fn has_county_data(&self) -> bool {
        self.has_county_data
    }

    pub fn county_count(&self) -> usize {
        self.counties_by_code.len()
    }

    pub fn city_count(&self) -> usize {
        self.cities_by_code.len()
    }

    pub fn province_count(&self) -> usize {
        self.provinces_by_name.len()
    }

    /// 列出全部有数据的省级名称。
    pub fn list_provinces(&self) -> Vec<String> {
        self.admin_tree.keys().cloned().collect()
    }

    /// 列出指定省份下的地级市名称。
    pub fn list_cities(&self, province: &str) -> Vec<String> {
        let Some(prov) = normalize_china_province_name(province)
            .map(str::to_owned)
            .or_else(|| {
                let t = norm_admin_key(province);
                (!t.is_empty()).then_some(t)
            })
        else {
            return Vec::new();
        };
        self.admin_tree
            .get(&prov)
            .map(|cities| cities.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// 列出指定省、市下的区县名称。
    pub fn list_counties(&self, province: &str, city: &str) -> Vec<String> {
        let Some(prov) = normalize_china_province_name(province)
            .map(str::to_owned)
            .or_else(|| {
                let t = norm_admin_key(province);
                (!t.is_empty()).then_some(t)
            })
        else {
            return Vec::new();
        };
        let Some(cities) = self.admin_tree.get(&prov) else {
            return Vec::new();
        };
        let city_t = norm_admin_key(city);
        if let Some(dists) = cities.get(&city_t) {
            return dists.iter().cloned().collect();
        }
        let stripped = strip_admin_suffix(&city_t);
        for (k, dists) in cities {
            if strip_admin_suffix(k) == stripped {
                return dists.iter().cloned().collect();
            }
        }
        Vec::new()
    }

    fn resolve_county_bucket(&self, query: &RegionQuery) -> Option<&RegionBucket> {
        if let Some(code) = query.county_code.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Some(b) = self.counties_by_code.get(code)
        {
            return Some(b);
        }
        let prov = query
            .province
            .as_deref()
            .and_then(normalize_china_province_name)
            .map(str::to_owned)?;
        let dist_raw = query.district.as_deref().map(norm_admin_key).filter(|s| !s.is_empty())?;
        if let Some(city_raw) = query.city.as_deref().map(norm_admin_key).filter(|s| !s.is_empty())
            && let Some(code) = self
                .county_code_by_pcd
                .get(&(prov.clone(), city_raw, dist_raw.clone()))
            && let Some(b) = self.counties_by_code.get(code)
        {
            return Some(b);
        }
        if let Some(code) = self.county_code_by_pd.get(&(prov.clone(), dist_raw.clone()))
            && let Some(b) = self.counties_by_code.get(code)
        {
            return Some(b);
        }
        let dist_loose = strip_admin_suffix(&dist_raw);
        if let Some(code) = self.county_code_by_pd_loose.get(&(prov, dist_loose))
            && let Some(b) = self.counties_by_code.get(code)
        {
            return Some(b);
        }
        None
    }

    fn resolve_city_bucket(&self, query: &RegionQuery) -> Option<&RegionBucket> {
        let prov = query
            .province
            .as_deref()
            .and_then(normalize_china_province_name)
            .map(str::to_owned)?;
        let city_raw = query.city.as_deref().map(norm_admin_key).filter(|s| !s.is_empty())?;
        if let Some(code) = self.city_code_by_pc.get(&(prov.clone(), city_raw.clone()))
            && let Some(b) = self.cities_by_code.get(code)
        {
            return Some(b);
        }
        let city_loose = strip_admin_suffix(&city_raw);
        if let Some(code) = self.city_code_by_pc_loose.get(&(prov, city_loose))
            && let Some(b) = self.cities_by_code.get(code)
        {
            return Some(b);
        }
        None
    }

    fn resolve_province_bucket(&self, query: &RegionQuery) -> Option<&RegionBucket> {
        let prov = query
            .province
            .as_deref()
            .and_then(normalize_china_province_name)?;
        self.provinces_by_name.get(prov)
    }

    /// 评估指定目标地区的实际生效粒度与标签（供 UI 展示“参考名录：新建区”）。
    pub fn resolve_effective_scope(&self, query: &RegionQuery) -> (RarityScopeLevel, String) {
        if let Some(b) = self.resolve_county_bucket(query)
            && b.total_obs >= MIN_COUNTY_OBS
            && b.species_count >= MIN_COUNTY_SPECIES
        {
            return (RarityScopeLevel::County, b.label.clone());
        }
        if let Some(b) = self.resolve_city_bucket(query)
            && b.total_obs >= MIN_CITY_OBS
            && b.species_count >= MIN_CITY_SPECIES
        {
            return (RarityScopeLevel::City, b.label.clone());
        }
        if let Some(b) = self.resolve_province_bucket(query)
            && b.species_count > 0
        {
            return (RarityScopeLevel::Province, b.label.clone());
        }
        if let Some(cc) = query
            .country_code
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty() && s != GLOBAL_COUNTRY_CODE && s != CHINA_COUNTRY_CODE)
            && !self.countries.is_empty()
        {
            let label = crate::region::country_display_name(&cc);
            return (RarityScopeLevel::Country, label);
        }
        (RarityScopeLevel::None, String::new())
    }

    /// 评估单个物种在目标地理范围的地区少见度（按县 → 市 → 省 → 国家自动降级）。
    pub fn assess(&self, sci_name: &str, query: &RegionQuery) -> RarityAssessment {
        let norm_sci = normalize_scientific_name(sci_name);
        if norm_sci.is_empty() {
            return RarityAssessment::unknown();
        }
        let ids: &[usize] = self
            .sci_to_ids
            .get(&norm_sci)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        // 1. 区县级（样本充足时采信）
        if let Some(b) = self.resolve_county_bucket(query)
            && b.total_obs >= MIN_COUNTY_OBS
            && b.species_count >= MIN_COUNTY_SPECIES
        {
            return b.assess_species_ids(ids, RarityScopeLevel::County);
        }
        // 2. 市级（样本充足时采信）
        if let Some(b) = self.resolve_city_bucket(query)
            && b.total_obs >= MIN_CITY_OBS
            && b.species_count >= MIN_CITY_SPECIES
        {
            return b.assess_species_ids(ids, RarityScopeLevel::City);
        }
        // 3. 省级
        if let Some(b) = self.resolve_province_bucket(query)
            && b.species_count > 0
        {
            return b.assess_species_ids(ids, RarityScopeLevel::Province);
        }
        // 4. 海外国家级回退
        if let Some(cc) = query
            .country_code
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty() && s != GLOBAL_COUNTRY_CODE)
            && !self.countries.is_empty()
        {
            let label = crate::region::country_display_name(&cc);
            let in_country = is_species_in_country_with_table(
                &self.countries,
                &norm_sci,
                None,
                &cc,
                default_bird_synonym_table(),
            );
            return match in_country {
                Some(true) => RarityAssessment {
                    level: RarityLevel::Common,
                    scope_level: RarityScopeLevel::Country,
                    scope_label: label,
                    record_count: 1,
                    total_scope_records: 0,
                    badge: None,
                },
                Some(false) => RarityAssessment {
                    level: RarityLevel::NotRecorded,
                    scope_level: RarityScopeLevel::Country,
                    scope_label: label.clone(),
                    record_count: 0,
                    total_scope_records: 0,
                    badge: Some(format!("{label}无记录")),
                },
                None => RarityAssessment::unknown(),
            };
        }

        RarityAssessment::unknown()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn repo_taxon_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("data")
            .join("taxon")
    }

    #[test]
    fn test_production_county_rarity_asset_levels_and_synonyms() {
        let dir = repo_taxon_dir();
        if !dir.join(BIRD_COUNTY_RARITY_GZ).is_file() {
            return;
        }
        let idx = RegionalRarityIndex::load_from_taxon_dir(&dir);
        assert!(idx.has_county_data());
        assert!(idx.county_count() >= 2500);
        assert!(idx.city_count() >= 300);
        assert!(idx.province_count() >= 31);

        // 新建区（鄱阳湖区域）：白头鹎应为常见，栗苇鳽（用新学名 Botaurus cinnamomeus 查旧名 Ixobrychus cinnamomeus）应被识别
        let xinjian = RegionQuery {
            country_code: Some("CN".into()),
            province: Some("江西省".into()),
            city: Some("南昌市".into()),
            district: Some("新建区".into()),
            county_code: None,
        };
        let bulbul = idx.assess("Pycnonotus sinensis", &xinjian);
        assert_eq!(bulbul.scope_level, RarityScopeLevel::County);
        assert_eq!(bulbul.scope_label, "新建区");
        assert_eq!(bulbul.level, RarityLevel::Common);
        assert!(bulbul.record_count > 100);

        let flamingo = idx.assess("Phoenicopterus roseus", &xinjian);
        assert_eq!(flamingo.scope_level, RarityScopeLevel::County);
        assert_eq!(flamingo.level, RarityLevel::NotRecorded);
        assert_eq!(flamingo.badge.as_deref(), Some("新建区无记录"));

        // 永修县：验证同物异名 Botaurus cinnamomeus <-> Ixobrychus cinnamomeus
        let yongxiu = RegionQuery {
            country_code: Some("CN".into()),
            province: Some("江西省".into()),
            city: Some("九江市".into()),
            district: Some("永修".into()), // 省略“县”字宽松匹配
            county_code: None,
        };
        let bittern = idx.assess("Botaurus cinnamomeus", &yongxiu);
        assert_eq!(bittern.scope_level, RarityScopeLevel::County);
        assert_eq!(bittern.scope_label, "永修县");
        assert!(bittern.record_count >= 1);
        assert!(bittern.level.needs_priority_review());

        // 仅传地级市：命中市级
        let nanchang = RegionQuery {
            country_code: Some("CN".into()),
            province: Some("江西省".into()),
            city: Some("南昌市".into()),
            district: None,
            county_code: None,
        };
        let nc_common = idx.assess("Spilopelia chinensis", &nanchang);
        assert_eq!(nc_common.scope_level, RarityScopeLevel::City);
        assert_eq!(nc_common.level, RarityLevel::Common);

        // 仅传省份：命中省级
        let jiangxi = RegionQuery {
            country_code: Some("CN".into()),
            province: Some("江西省".into()),
            city: None,
            district: None,
            county_code: None,
        };
        let jx_common = idx.assess("Passer montanus", &jiangxi);
        assert_eq!(jx_common.scope_level, RarityScopeLevel::Province);
        assert_eq!(jx_common.level, RarityLevel::Common);
    }
}
