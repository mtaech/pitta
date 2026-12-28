//! 三层观鸟记录核验模型与五维观鸟统计聚合查询。
//!
//! AI 识别结果必须经人工核验才正式计入「已确认生涯名录」（同时保留对既有 `global.db`
//! 数据的完全向后兼容，历史导入观鸟清单默认视为已确认）：
//! - Layer 1 — 物种级决策表 `species_decision`：按规范物种键持久保存 `accepted` / `rejected`，支持 `unreject`；
//! - Layer 2 — 照片级改派表 `photo_reassign`：核验卡片点「改为」时仅改派当前该物种键下的这批照片并绑定原 `orig_species_key`（不锁死原物种键；重识别改变原预测键后自动失效）；
//! - Layer 3 — 记录级纠偏表 `record_override`：按 `(species_key, day, place)` 持久化 `excluded` / `reassigned(target_species_key)`，重扫或补导同日同地照片自动继承；
//! - 评估审计 — 纠错记录表 `species_corrections`：每次改派/修正前自动落盘 `(photo_key, orig_species, corrected_species, confidence, created_at)`。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::global_db::{GlobalDb, GlobalDbError, normalize_date_ymd};
use crate::protection::{ProtectionIndex, ProtectionLevel};

const SPECIES_SEED_JSONL: &str = include_str!("../../../../data/seed/species.jsonl");

struct SeedSpeciesMap {
    latin_by_cn: HashMap<String, String>,
    cn_by_latin_lower: HashMap<String, String>,
    latin_by_latin_lower: HashMap<String, String>,
}

fn seed_species_map() -> &'static SeedSpeciesMap {
    static MAP: OnceLock<SeedSpeciesMap> = OnceLock::new();
    MAP.get_or_init(|| {
        #[derive(Deserialize)]
        struct Row {
            #[serde(default)]
            scientific_name: String,
            #[serde(default)]
            zh_name: String,
        }
        let mut latin_by_cn = HashMap::new();
        let mut cn_by_latin_lower = HashMap::new();
        let mut latin_by_latin_lower = HashMap::new();
        for line in SPECIES_SEED_JSONL.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<Row>(trimmed) else {
                continue;
            };
            let latin = row.scientific_name.trim();
            let zh = row.zh_name.trim();
            if !latin.is_empty() {
                let lower = latin.to_ascii_lowercase();
                latin_by_latin_lower
                    .entry(lower.clone())
                    .or_insert_with(|| latin.to_owned());
                if !zh.is_empty() {
                    cn_by_latin_lower
                        .entry(lower)
                        .or_insert_with(|| zh.to_owned());
                    latin_by_cn
                        .entry(zh.to_owned())
                        .or_insert_with(|| latin.to_owned());
                }
            }
        }
        SeedSpeciesMap {
            latin_by_cn,
            cn_by_latin_lower,
            latin_by_latin_lower,
        }
    })
}

/// 记录级排除写入 `species_corrections.corrected_species` 时的占位标记。
pub const CORRECTION_EXCLUDED_MARKER: &str = "[excluded]";

/// 物种级核验决策枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeciesDecisionKind {
    Accepted,
    Rejected,
}

impl SpeciesDecisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "accepted" => Some(Self::Accepted),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// 记录级纠偏动作枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordOverrideAction {
    Excluded,
    Reassigned,
}

impl RecordOverrideAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Excluded => "excluded",
            Self::Reassigned => "reassigned",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "excluded" => Some(Self::Excluded),
            "reassigned" => Some(Self::Reassigned),
            _ => None,
        }
    }
}

/// 纠错记录表 `species_corrections` 单行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeciesCorrectionRecord {
    pub id: i64,
    pub photo_key: String,
    pub orig_species: String,
    pub corrected_species: String,
    pub confidence: Option<f64>,
    pub created_at: String,
}

/// 物种级/照片级决策变更结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionMutationResult {
    pub action: String,
    pub species_key: String,
    pub affected_photos: usize,
}

/// 记录级纠偏变更结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOverrideMutationResult {
    pub action: String,
    pub species_key: String,
    pub day: String,
    pub place: String,
    pub affected_photos: usize,
}

/// 代表照片样本（待核验卡片 1 主图 + 最多 3 张不同样例图 / 物种详情记录照片）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BirdingPhotoSample {
    pub photo_key: String,
    pub path: String,
    pub date: Option<String>,
    pub place: Option<String>,
    pub confidence: Option<u32>,
}

/// 待核验新鸟种卡片条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingSpeciesCard {
    pub species_key: String,
    pub name: String,
    pub latin_name: Option<String>,
    pub protection: Option<String>,
    pub photo_count: usize,
    pub days: usize,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub confidence: Option<u32>,
    pub places: Vec<String>,
    pub main_sample: Option<BirdingPhotoSample>,
    pub extra_samples: Vec<BirdingPhotoSample>,
}

/// 已排除鸟种折叠列表条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RejectedSpeciesItem {
    pub species_key: String,
    pub name: String,
    pub latin_name: Option<String>,
    pub photo_count: usize,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub rejected_at: String,
    pub main_sample: Option<BirdingPhotoSample>,
}

/// 待核验与已排除列表聚合结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BirdingPendingList {
    pub pending: Vec<PendingSpeciesCard>,
    pub rejected: Vec<RejectedSpeciesItem>,
}

/// 已确认生涯鸟种条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfirmedSpeciesItem {
    pub species_key: String,
    pub name: String,
    pub latin_name: Option<String>,
    pub protection: Option<String>,
    pub photo_count: usize,
    pub imported_count: usize,
    pub record_count: usize,
    pub days: usize,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub places: Vec<String>,
    pub main_sample: Option<BirdingPhotoSample>,
}

/// 单物种详情中的按 `(day, place)` 聚合观鸟记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeciesDayPlaceRecord {
    pub species_key: String,
    pub day: String,
    pub place: String,
    pub province: Option<String>,
    pub country: Option<String>,
    pub photo_count: usize,
    pub imported_count: usize,
    pub max_confidence: Option<u32>,
    pub samples: Vec<BirdingPhotoSample>,
}

/// 单条记录级纠偏摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordOverrideInfo {
    pub species_key: String,
    pub day: String,
    pub place: String,
    pub action: String,
    pub target_species_key: Option<String>,
    pub target_display: Option<String>,
    pub updated_at: String,
}

/// 单物种详情聚合结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeciesDetail {
    pub species_key: String,
    pub name: String,
    pub latin_name: Option<String>,
    pub protection: Option<String>,
    pub photo_count: usize,
    pub imported_count: usize,
    pub days: usize,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub records: Vec<SpeciesDayPlaceRecord>,
    pub overrides: Vec<RecordOverrideInfo>,
}

/// 观鸟总览统计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BirdingOverview {
    pub confirmed_species_count: usize,
    pub pending_species_count: usize,
    pub rejected_species_count: usize,
    pub this_year_new_species_count: usize,
    pub current_year: i32,
    pub total_days: usize,
    pub total_places: usize,
    pub total_photos: usize,
    pub protected_species_count: usize,
    pub class1_count: usize,
    pub class2_count: usize,
    pub available_years: Vec<i32>,
    pub recent_species: Vec<ConfirmedSpeciesItem>,
}

/// 时间统计某月新增个人新种明细。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineNewSpeciesItem {
    pub species_key: String,
    pub name: String,
    pub latin_name: Option<String>,
    pub protection: Option<String>,
    pub first_date: String,
    pub place: Option<String>,
    pub photo_count: usize,
    pub main_sample: Option<BirdingPhotoSample>,
}

/// 时间统计单月桶（1..=12 月）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineMonthBucket {
    pub month: u32,
    pub new_species_count: usize,
    pub species: Vec<TimelineNewSpeciesItem>,
}

/// 按年份聚合的 1-12 月个人新种时间统计。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BirdingTimeline {
    pub year: i32,
    pub available_years: Vec<i32>,
    pub year_total_new_species: usize,
    pub months: Vec<TimelineMonthBucket>,
}

/// 地区统计省级条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionProvinceStat {
    pub province: String,
    pub country: String,
    pub species_count: usize,
    pub photo_count: usize,
    pub record_count: usize,
    pub places: Vec<String>,
}

/// 地区统计国家级条目（含下钻省份）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionCountryStat {
    pub country: String,
    pub species_count: usize,
    pub photo_count: usize,
    pub record_count: usize,
    pub provinces: Vec<RegionProvinceStat>,
}

/// 地区统计下钻结果（国家 -> 省份 -> 鸟种列表）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BirdingRegions {
    pub countries: Vec<RegionCountryStat>,
    pub selected_country: Option<String>,
    pub selected_province: Option<String>,
    pub species: Vec<ConfirmedSpeciesItem>,
}

/// 当前 UTC ISO-8601 时间戳（供 `updated_at` / `created_at` 持久化字段使用）。
pub fn now_iso_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// 当前本地年份（供观鸟总览「今年新增」与时间统计默认年份使用）。
pub fn current_local_year() -> i32 {
    use chrono::Datelike as _;
    chrono::Local::now().year()
}

/// 剥离 Windows `\\?\` 规范化长路径前缀。
pub fn strip_windows_verbatim_path(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            return format!(r"\\{}", &rest[4..]);
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return rest.to_owned();
        }
    }
    raw.to_owned()
}

/// 计算物种规范键：优先映射到小写拉丁学名，简体/繁体中文与学名自动归并。
pub fn canonical_species_key(name: &str, latin: Option<&str>) -> String {
    let seed = seed_species_map();
    let idx = ProtectionIndex::global();
    let latin_opt = latin.map(str::trim).filter(|s| !s.is_empty());
    if let Some(l) = latin_opt {
        return l.to_ascii_lowercase();
    }
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "<未识别>" {
        return String::new();
    }
    if let Some(l) = seed.latin_by_cn.get(trimmed) {
        return l.to_ascii_lowercase();
    }
    let lower = trimmed.to_ascii_lowercase();
    if seed.latin_by_latin_lower.contains_key(&lower) {
        return lower;
    }
    if let Some(key) = idx.canonical_species_key(Some(trimmed), None) {
        return key;
    }
    lower
}

/// 由物种键与可选展示/学名提示解析规范的 `(展示名, Option<拉丁学名>)`。
pub fn resolve_species_names(
    species_key: &str,
    hint_display: Option<&str>,
    hint_latin: Option<&str>,
) -> (String, Option<String>) {
    let seed = seed_species_map();
    let idx = ProtectionIndex::global();
    let cn_from_key = seed
        .cn_by_latin_lower
        .get(species_key)
        .cloned()
        .or_else(|| idx.cn_for_latin(species_key).map(str::to_owned));
    let hint_disp = hint_display
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "<未识别>");
    let hint_lat = hint_latin.map(str::trim).filter(|s| !s.is_empty());

    let display = cn_from_key
        .clone()
        .or_else(|| {
            hint_disp
                .and_then(|d| {
                    seed.cn_by_latin_lower
                        .get(&d.to_ascii_lowercase())
                        .cloned()
                        .or_else(|| idx.cn_for_latin(d).map(str::to_owned))
                })
                .or_else(|| hint_disp.map(str::to_owned))
        })
        .unwrap_or_else(|| species_key.to_owned());

    let latin = hint_lat
        .map(str::to_owned)
        .or_else(|| seed.latin_by_latin_lower.get(species_key).cloned())
        .or_else(|| seed.latin_by_cn.get(&display).cloned())
        .or_else(|| idx.latin_for_cn(&display).map(str::to_owned))
        .or_else(|| {
            cn_from_key
                .as_deref()
                .and_then(|cn| idx.latin_for_cn(cn).map(str::to_owned))
        })
        .or_else(|| hint_disp.and_then(|d| idx.latin_for_cn(d).map(str::to_owned)));

    (display, latin)
}

/// 规范化日期键（`YYYY-MM-DD` / `YYYY-MM` 或空串）。
pub fn normalize_day_key(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t == "日期未知" {
        return String::new();
    }
    normalize_date_ymd(t).unwrap_or_else(|| t.to_owned())
}

/// 规范化地点键（空串表示未记录地点）。
pub fn normalize_place_key(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t == "未记录地点" || t == "未知地点" {
        String::new()
    } else {
        t.to_owned()
    }
}

/// 构造照片稳定键 `folder/rel_path`（正斜杠、清洗 `\\?\` 前缀）。
pub fn make_photo_key(folder: &str, rel_path: &str) -> String {
    let joined = Path::new(folder).join(rel_path);
    strip_windows_verbatim_path(&joined.to_string_lossy()).replace('\\', "/")
}

/// 构造照片磁盘路径（保留平台路径风格、清洗 `\\?\` 前缀）。
pub fn make_photo_path(folder: &str, rel_path: &str) -> String {
    let joined = Path::new(folder).join(rel_path);
    strip_windows_verbatim_path(&joined.to_string_lossy())
}

/// 将置信度归一化为 `0..=100` 整数百分比。
pub fn normalize_confidence_pct(raw: Option<f64>) -> Option<u32> {
    let v = raw?;
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    let pct = if v <= 1.0 {
        (v * 100.0).round()
    } else {
        v.round()
    };
    Some(pct.clamp(0.0, 100.0) as u32)
}

/// 幂等创建三层核验与纠错审计表（不触碰 `global_migrations` 版本号，100% 向后兼容既有 `global.db`）。
pub(crate) fn ensure_species_decisions_schema(
    conn: &rusqlite::Connection,
) -> Result<(), GlobalDbError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS species_decision (
             species_key  TEXT PRIMARY KEY,
             decision     TEXT NOT NULL,
             display_name TEXT NOT NULL DEFAULT '',
             updated_at   TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_species_decision_state
             ON species_decision(decision);

         CREATE TABLE IF NOT EXISTS photo_reassign (
             folder             TEXT NOT NULL,
             rel_path           TEXT NOT NULL,
             subject_index      INTEGER NOT NULL DEFAULT 0,
             orig_species_key   TEXT NOT NULL,
             target_species_key TEXT NOT NULL,
             target_display     TEXT NOT NULL DEFAULT '',
             updated_at         TEXT NOT NULL,
             PRIMARY KEY (folder, rel_path, subject_index)
         );
         CREATE INDEX IF NOT EXISTS idx_photo_reassign_orig
             ON photo_reassign(orig_species_key);
         CREATE INDEX IF NOT EXISTS idx_photo_reassign_target
             ON photo_reassign(target_species_key);

         CREATE TABLE IF NOT EXISTS record_override (
             species_key        TEXT NOT NULL,
             day                TEXT NOT NULL,
             place              TEXT NOT NULL,
             action             TEXT NOT NULL,
             target_species_key TEXT NOT NULL DEFAULT '',
             target_display     TEXT NOT NULL DEFAULT '',
             updated_at         TEXT NOT NULL,
             PRIMARY KEY (species_key, day, place)
         );
         CREATE INDEX IF NOT EXISTS idx_record_override_action
             ON record_override(action);

         CREATE TABLE IF NOT EXISTS species_corrections (
             id                INTEGER PRIMARY KEY AUTOINCREMENT,
             photo_key         TEXT NOT NULL,
             orig_species      TEXT NOT NULL,
             corrected_species TEXT NOT NULL,
             confidence        REAL,
             created_at        TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_species_corrections_photo
             ON species_corrections(photo_key);
         CREATE INDEX IF NOT EXISTS idx_species_corrections_created
             ON species_corrections(created_at);",
    )?;
    Ok(())
}

/// 推断 `(country, province)` 地区归属（无地理信息时均为空串）。
fn infer_country_and_province(
    province_raw: Option<&str>,
    gps_lat: Option<f64>,
    gps_lon: Option<f64>,
) -> (String, String) {
    let valid_gps = gps_lat.zip(gps_lon).filter(|&(lat, lon)| {
        lat.is_finite()
            && lon.is_finite()
            && (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon)
    });

    if let Some(raw) = province_raw.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(cn_prov) = crate::geo::province_by_name_or_code(raw) {
            return ("中国".to_owned(), cn_prov.name.to_owned());
        }
        if raw.starts_with("CN-") || raw.starts_with("cn-") {
            return ("中国".to_owned(), raw.to_owned());
        }
        // 支持 "国家/省份" 或 "Country, Province" 格式
        for sep in ['/', ','] {
            if let Some((left, right)) = raw.split_once(sep) {
                let c = left.trim();
                let p = right.trim();
                if !c.is_empty() && !p.is_empty() {
                    if c == "中国"
                        || c.eq_ignore_ascii_case("China")
                        || c.eq_ignore_ascii_case("CN")
                    {
                        let norm_p = crate::geo::province_by_name_or_code(p)
                            .map(|cp| cp.name.to_owned())
                            .unwrap_or_else(|| p.to_owned());
                        return ("中国".to_owned(), norm_p);
                    }
                    return (c.to_owned(), p.to_owned());
                }
            }
        }
        if let Some((lat, lon)) = valid_gps
            && let Some(cn_prov) = crate::geo::offline_province_for_coord(lat, lon)
        {
            return ("中国".to_owned(), cn_prov.name.to_owned());
        }
        return ("其他地区".to_owned(), raw.to_owned());
    }

    if let Some((lat, lon)) = valid_gps
        && let Some(cn_prov) = crate::geo::offline_province_for_coord(lat, lon)
    {
        return ("中国".to_owned(), cn_prov.name.to_owned());
    }

    (String::new(), String::new())
}

/// 规范化照片或导入记录的观测地点键（用于 `(species_key, day, place)` 聚合与记录级纠偏）。
fn derive_place_key(location_name: Option<&str>, province: &str) -> String {
    if let Some(loc) = location_name
        .map(normalize_place_key)
        .filter(|s| !s.is_empty())
    {
        return loc;
    }
    normalize_place_key(province)
}

#[derive(Debug, Clone)]
struct RawPhotoRow {
    folder: String,
    rel_path: String,
    subject_index: i32,
    species_name: String,
    confidence: Option<f64>,
    date_taken: Option<String>,
    gps_lat: Option<f64>,
    gps_lon: Option<f64>,
    province: Option<String>,
    location_name: Option<String>,
}

#[derive(Debug, Clone)]
struct RawImportedRow {
    species_cn: String,
    latin_name: String,
    obs_date: String,
    province: String,
    location_name: String,
    lat: Option<f64>,
    lon: Option<f64>,
}

#[derive(Debug, Clone)]
struct DecisionRow {
    kind: SpeciesDecisionKind,
    display_name: String,
    updated_at: String,
}

#[derive(Debug, Clone)]
struct PhotoReassignRow {
    orig_species_key: String,
    target_species_key: String,
    target_display: String,
}

#[derive(Debug, Clone)]
struct RecordOverrideRow {
    species_key: String,
    day: String,
    place: String,
    action: RecordOverrideAction,
    target_species_key: String,
    target_display: String,
    updated_at: String,
}

#[derive(Debug, Clone)]
struct EffectivePhotoObs {
    photo_key: String,
    path: String,
    display_hint: String,
    confidence: Option<f64>,
    day: String,
    place: String,
    country: String,
    province: String,
}

#[derive(Debug, Clone)]
struct EffectiveImportedObs {
    display_hint: String,
    latin_hint: Option<String>,
    day: String,
    place: String,
    country: String,
    province: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpeciesBucket {
    Confirmed,
    Pending,
    Rejected,
}

#[inline]
fn immediate_tx(conn: &rusqlite::Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveGlobalPhotoRow {
    pub folder: String,
    pub rel_path: String,
    pub species_key: String,
    pub species_name: String,
    pub date_taken: Option<String>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub province: Option<String>,
    pub location_name: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct EffectiveGlobalImportedRow {
    pub species_key: String,
    pub species_cn: String,
    pub latin_name: String,
    pub obs_date: String,
    pub count: i64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct VerifiedGlobalObservations {
    pub photos: Vec<EffectiveGlobalPhotoRow>,
    pub imported: Vec<EffectiveGlobalImportedRow>,
}

/// 加载经三层核验（`photo_reassign` -> `record_override` -> `species_decision`）过滤/改派后的统一有效观测集：
/// - 剔除 `record_override = 'excluded'` 与 `species_decision = 'rejected'` 的误识记录；
/// - 应用 `photo_reassign` 与 `record_override = 'reassigned'` 的物种改派；
/// - 供 `GlobalDb` 所有统计、Lifer 首见、足迹地图与自动绑图查询共享单一权威口径。
pub(crate) fn load_verified_observations(
    conn: &rusqlite::Connection,
) -> Result<VerifiedGlobalObservations, GlobalDbError> {
    let mut decisions: HashMap<String, DecisionRow> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT species_key, decision, display_name, updated_at FROM species_decision",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (key, dec_str, display_name, updated_at) = row?;
            if let Some(kind) = SpeciesDecisionKind::parse(&dec_str) {
                decisions.insert(
                    key,
                    DecisionRow {
                        kind,
                        display_name,
                        updated_at,
                    },
                );
            }
        }
    }

    let mut photo_reassigns: HashMap<(String, String, i32), PhotoReassignRow> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT folder, rel_path, subject_index, orig_species_key, target_species_key, target_display
             FROM photo_reassign",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i32>(2)?,
                ),
                PhotoReassignRow {
                    orig_species_key: row.get(3)?,
                    target_species_key: row.get(4)?,
                    target_display: row.get(5)?,
                },
            ))
        })?;
        for row in rows {
            let (k, v) = row?;
            photo_reassigns.insert(k, v);
        }
    }

    let mut overrides: Vec<RecordOverrideRow> = Vec::new();
    let mut override_map: HashMap<(String, String, String), usize> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT species_key, day, place, action, target_species_key, target_display, updated_at
             FROM record_override
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (
                species_key,
                day,
                place,
                action_str,
                target_species_key,
                target_display,
                updated_at,
            ) = row?;
            if let Some(action) = RecordOverrideAction::parse(&action_str) {
                let idx = overrides.len();
                override_map.insert((species_key.clone(), day.clone(), place.clone()), idx);
                overrides.push(RecordOverrideRow {
                    species_key,
                    day,
                    place,
                    action,
                    target_species_key,
                    target_display,
                    updated_at,
                });
            }
        }
    }

    let mut photos: Vec<EffectiveGlobalPhotoRow> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT folder, rel_path, subject_index, species_name, confidence, date_taken,
                    gps_lat, gps_lon, province, location_name
             FROM species_index
             ORDER BY folder ASC, rel_path ASC, subject_index ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RawPhotoRow {
                folder: row.get(0)?,
                rel_path: row.get(1)?,
                subject_index: row.get(2)?,
                species_name: row.get(3)?,
                confidence: row.get(4)?,
                date_taken: row.get(5)?,
                gps_lat: row.get(6)?,
                gps_lon: row.get(7)?,
                province: row.get(8)?,
                location_name: row.get(9)?,
            })
        })?;
        for row in rows {
            let p = row?;
            let trimmed = p.species_name.trim();
            if trimmed.is_empty() || trimmed == "<未识别>" {
                continue;
            }
            let orig_key = canonical_species_key(trimmed, None);
            if orig_key.is_empty() {
                continue;
            }
            let day = p
                .date_taken
                .as_deref()
                .and_then(normalize_date_ymd)
                .unwrap_or_default();
            let (_country, prov_inferred) =
                infer_country_and_province(p.province.as_deref(), p.gps_lat, p.gps_lon);
            let place = derive_place_key(p.location_name.as_deref(), &prov_inferred);

            let (mut eff_key, mut eff_name) =
                match photo_reassigns.get(&(p.folder.clone(), p.rel_path.clone(), p.subject_index))
                {
                    Some(re)
                        if re.orig_species_key == orig_key && !re.target_species_key.is_empty() =>
                    {
                        let disp = if !re.target_display.trim().is_empty() {
                            re.target_display.clone()
                        } else {
                            resolve_species_names(&re.target_species_key, None, None).0
                        };
                        (re.target_species_key.clone(), disp)
                    }
                    _ => (orig_key, p.species_name.clone()),
                };

            if let Some(&ov_idx) = override_map.get(&(eff_key.clone(), day.clone(), place.clone()))
            {
                let ov = &overrides[ov_idx];
                match ov.action {
                    RecordOverrideAction::Excluded => continue,
                    RecordOverrideAction::Reassigned => {
                        if !ov.target_species_key.is_empty() {
                            eff_key = ov.target_species_key.clone();
                            eff_name = if !ov.target_display.trim().is_empty() {
                                ov.target_display.clone()
                            } else {
                                resolve_species_names(&eff_key, None, None).0
                            };
                            if let Some(&t_idx) =
                                override_map.get(&(eff_key.clone(), day.clone(), place.clone()))
                                && overrides[t_idx].action == RecordOverrideAction::Excluded
                            {
                                continue;
                            }
                        }
                    }
                }
            }

            if decisions.get(&eff_key).map(|d| d.kind) == Some(SpeciesDecisionKind::Rejected) {
                continue;
            }

            photos.push(EffectiveGlobalPhotoRow {
                folder: p.folder,
                rel_path: p.rel_path,
                species_key: eff_key,
                species_name: eff_name,
                date_taken: p.date_taken,
                gps_lat: p.gps_lat,
                gps_lon: p.gps_lon,
                province: p.province,
                location_name: p.location_name,
            });
        }
    }

    let mut imported: Vec<EffectiveGlobalImportedRow> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT species_cn, latin_name, obs_date, count, province, location_name, lat, lon
             FROM imported_sightings
             ORDER BY obs_date DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<f64>>(6)?,
                row.get::<_, Option<f64>>(7)?,
            ))
        })?;
        for row in rows {
            let (species_cn, latin_name, obs_date, count, province, location_name, lat, lon) = row?;
            let latin_opt = (!latin_name.trim().is_empty()).then_some(latin_name.as_str());
            let cn_trim = species_cn.trim();
            if cn_trim.is_empty() && latin_opt.is_none() {
                continue;
            }
            let mut eff_key = canonical_species_key(cn_trim, latin_opt);
            if eff_key.is_empty() {
                continue;
            }
            let mut eff_cn = species_cn.clone();
            let mut eff_latin = latin_name.clone();
            let day = normalize_day_key(&obs_date);
            let (_country, prov_inferred) = infer_country_and_province(
                (!province.trim().is_empty()).then_some(province.as_str()),
                lat,
                lon,
            );
            let place = derive_place_key(
                (!location_name.trim().is_empty()).then_some(location_name.as_str()),
                &prov_inferred,
            );

            if let Some(&ov_idx) = override_map.get(&(eff_key.clone(), day.clone(), place.clone()))
            {
                let ov = &overrides[ov_idx];
                match ov.action {
                    RecordOverrideAction::Excluded => continue,
                    RecordOverrideAction::Reassigned => {
                        if !ov.target_species_key.is_empty() {
                            eff_key = ov.target_species_key.clone();
                            let (disp, lat_resolved) = resolve_species_names(
                                &eff_key,
                                (!ov.target_display.trim().is_empty())
                                    .then_some(ov.target_display.as_str()),
                                None,
                            );
                            eff_cn = disp;
                            eff_latin = lat_resolved.unwrap_or_default();
                            if let Some(&t_idx) =
                                override_map.get(&(eff_key.clone(), day.clone(), place.clone()))
                                && overrides[t_idx].action == RecordOverrideAction::Excluded
                            {
                                continue;
                            }
                        }
                    }
                }
            }

            if decisions.get(&eff_key).map(|d| d.kind) == Some(SpeciesDecisionKind::Rejected) {
                continue;
            }

            imported.push(EffectiveGlobalImportedRow {
                species_key: eff_key,
                species_cn: eff_cn,
                latin_name: eff_latin,
                obs_date,
                count,
            });
        }
    }

    Ok(VerifiedGlobalObservations { photos, imported })
}

struct ResolvedState {
    decisions: HashMap<String, DecisionRow>,
    overrides: Vec<RecordOverrideRow>,
    photos_by_species: HashMap<String, Vec<EffectivePhotoObs>>,
    imported_by_species: HashMap<String, Vec<EffectiveImportedObs>>,
    species_bucket: HashMap<String, SpeciesBucket>,
}

fn load_resolved_state(conn: &rusqlite::Connection) -> Result<ResolvedState, GlobalDbError> {
    // 1. 加载物种级决策
    let mut decisions: HashMap<String, DecisionRow> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT species_key, decision, display_name, updated_at FROM species_decision",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (key, dec_str, display_name, updated_at) = row?;
            if let Some(kind) = SpeciesDecisionKind::parse(&dec_str) {
                decisions.insert(
                    key,
                    DecisionRow {
                        kind,
                        display_name,
                        updated_at,
                    },
                );
            }
        }
    }

    // 2. 加载照片级改派
    let mut photo_reassigns: HashMap<(String, String, i32), PhotoReassignRow> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT folder, rel_path, subject_index, orig_species_key, target_species_key, target_display
             FROM photo_reassign",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                (
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i32>(2)?,
                ),
                PhotoReassignRow {
                    orig_species_key: row.get(3)?,
                    target_species_key: row.get(4)?,
                    target_display: row.get(5)?,
                },
            ))
        })?;
        for row in rows {
            let (k, v) = row?;
            photo_reassigns.insert(k, v);
        }
    }

    // 3. 加载记录级纠偏
    let mut overrides: Vec<RecordOverrideRow> = Vec::new();
    let mut override_map: HashMap<(String, String, String), usize> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT species_key, day, place, action, target_species_key, target_display, updated_at
             FROM record_override
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (
                species_key,
                day,
                place,
                action_str,
                target_species_key,
                target_display,
                updated_at,
            ) = row?;
            if let Some(action) = RecordOverrideAction::parse(&action_str) {
                let idx = overrides.len();
                override_map.insert((species_key.clone(), day.clone(), place.clone()), idx);
                overrides.push(RecordOverrideRow {
                    species_key,
                    day,
                    place,
                    action,
                    target_species_key,
                    target_display,
                    updated_at,
                });
            }
        }
    }

    // 4. 加载照片识别行
    let mut raw_photos: Vec<RawPhotoRow> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT folder, rel_path, subject_index, species_name, confidence, date_taken,
                    gps_lat, gps_lon, province, location_name
             FROM species_index
             ORDER BY folder ASC, rel_path ASC, subject_index ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RawPhotoRow {
                folder: row.get(0)?,
                rel_path: row.get(1)?,
                subject_index: row.get(2)?,
                species_name: row.get(3)?,
                confidence: row.get(4)?,
                date_taken: row.get(5)?,
                gps_lat: row.get(6)?,
                gps_lon: row.get(7)?,
                province: row.get(8)?,
                location_name: row.get(9)?,
            })
        })?;
        for row in rows {
            raw_photos.push(row?);
        }
    }

    // 5. 加载历史导入观鸟记录
    let mut raw_imported: Vec<RawImportedRow> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT species_cn, latin_name, obs_date, province, location_name, lat, lon
             FROM imported_sightings
             ORDER BY obs_date DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RawImportedRow {
                species_cn: row.get(0)?,
                latin_name: row.get(1)?,
                obs_date: row.get(2)?,
                province: row.get(3)?,
                location_name: row.get(4)?,
                lat: row.get(5)?,
                lon: row.get(6)?,
            })
        })?;
        for row in rows {
            raw_imported.push(row?);
        }
    }

    // 6. 逐条执行三层解析：photo_reassign -> record_override -> 汇总
    let mut photos_by_species: HashMap<String, Vec<EffectivePhotoObs>> = HashMap::new();
    let mut imported_by_species: HashMap<String, Vec<EffectiveImportedObs>> = HashMap::new();
    let mut species_with_imported: HashSet<String> = HashSet::new();

    for p in raw_photos {
        let trimmed = p.species_name.trim();
        if trimmed.is_empty() || trimmed == "<未识别>" {
            continue;
        }
        let orig_key = canonical_species_key(trimmed, None);
        if orig_key.is_empty() {
            continue;
        }
        let day = p
            .date_taken
            .as_deref()
            .and_then(normalize_date_ymd)
            .unwrap_or_default();
        let (country, province) =
            infer_country_and_province(p.province.as_deref(), p.gps_lat, p.gps_lon);
        let place = derive_place_key(p.location_name.as_deref(), &province);

        // Layer 2: 照片级改派（严格绑定 orig_species_key，重识别改变预测后自动失效）
        let (mut eff_key, mut eff_display) =
            match photo_reassigns.get(&(p.folder.clone(), p.rel_path.clone(), p.subject_index)) {
                Some(re)
                    if re.orig_species_key == orig_key && !re.target_species_key.is_empty() =>
                {
                    let disp = if !re.target_display.trim().is_empty() {
                        re.target_display.clone()
                    } else {
                        re.target_species_key.clone()
                    };
                    (re.target_species_key.clone(), disp)
                }
                _ => (orig_key, trimmed.to_owned()),
            };

        // Layer 3: 记录级纠偏 (species_key, day, place)
        if let Some(&ov_idx) = override_map.get(&(eff_key.clone(), day.clone(), place.clone())) {
            let ov = &overrides[ov_idx];
            match ov.action {
                RecordOverrideAction::Excluded => continue,
                RecordOverrideAction::Reassigned => {
                    if !ov.target_species_key.is_empty() {
                        eff_key = ov.target_species_key.clone();
                        if !ov.target_display.trim().is_empty() {
                            eff_display = ov.target_display.clone();
                        }
                        // 若目标记录本身又被排除，尊重排除
                        if let Some(&t_idx) =
                            override_map.get(&(eff_key.clone(), day.clone(), place.clone()))
                            && overrides[t_idx].action == RecordOverrideAction::Excluded
                        {
                            continue;
                        }
                    }
                }
            }
        }

        let obs = EffectivePhotoObs {
            photo_key: make_photo_key(&p.folder, &p.rel_path),
            path: make_photo_path(&p.folder, &p.rel_path),
            display_hint: eff_display,
            confidence: p.confidence,
            day,
            place,
            country,
            province,
        };
        photos_by_species.entry(eff_key).or_default().push(obs);
    }

    for imp in raw_imported {
        let latin_opt = (!imp.latin_name.trim().is_empty()).then_some(imp.latin_name.as_str());
        let cn_trim = imp.species_cn.trim();
        if cn_trim.is_empty() && latin_opt.is_none() {
            continue;
        }
        let mut eff_key = canonical_species_key(cn_trim, latin_opt);
        if eff_key.is_empty() {
            continue;
        }
        let mut eff_display = if !cn_trim.is_empty() {
            cn_trim.to_owned()
        } else {
            imp.latin_name.trim().to_owned()
        };
        let mut eff_latin = latin_opt.map(str::to_owned);
        let day = normalize_day_key(&imp.obs_date);
        let (country, province) = infer_country_and_province(
            (!imp.province.trim().is_empty()).then_some(imp.province.as_str()),
            imp.lat,
            imp.lon,
        );
        let place = derive_place_key(
            (!imp.location_name.trim().is_empty()).then_some(imp.location_name.as_str()),
            &province,
        );

        // Layer 3: 记录级纠偏同样作用于历史导入记录
        if let Some(&ov_idx) = override_map.get(&(eff_key.clone(), day.clone(), place.clone())) {
            let ov = &overrides[ov_idx];
            match ov.action {
                RecordOverrideAction::Excluded => continue,
                RecordOverrideAction::Reassigned => {
                    if !ov.target_species_key.is_empty() {
                        eff_key = ov.target_species_key.clone();
                        if !ov.target_display.trim().is_empty() {
                            eff_display = ov.target_display.clone();
                        }
                        eff_latin = None;
                        if let Some(&t_idx) =
                            override_map.get(&(eff_key.clone(), day.clone(), place.clone()))
                            && overrides[t_idx].action == RecordOverrideAction::Excluded
                        {
                            continue;
                        }
                    }
                }
            }
        }

        species_with_imported.insert(eff_key.clone());
        imported_by_species
            .entry(eff_key)
            .or_default()
            .push(EffectiveImportedObs {
                display_hint: eff_display,
                latin_hint: eff_latin,
                day,
                place,
                country,
                province,
            });
    }

    // 7. Layer 1: 按物种级决策归桶（Confirmed / Pending / Rejected）
    let mut all_species: HashSet<String> = HashSet::new();
    all_species.extend(photos_by_species.keys().cloned());
    all_species.extend(imported_by_species.keys().cloned());
    for (k, d) in &decisions {
        if d.kind == SpeciesDecisionKind::Rejected {
            all_species.insert(k.clone());
        }
    }

    let mut species_bucket: HashMap<String, SpeciesBucket> = HashMap::new();
    for key in all_species {
        let bucket = match decisions.get(&key).map(|d| d.kind) {
            Some(SpeciesDecisionKind::Accepted) => SpeciesBucket::Confirmed,
            Some(SpeciesDecisionKind::Rejected) => SpeciesBucket::Rejected,
            None => {
                // 历史导入清单的鸟种向后兼容视为已确认
                if species_with_imported.contains(&key) {
                    SpeciesBucket::Confirmed
                } else {
                    SpeciesBucket::Pending
                }
            }
        };
        species_bucket.insert(key, bucket);
    }

    Ok(ResolvedState {
        decisions,
        overrides,
        photos_by_species,
        imported_by_species,
        species_bucket,
    })
}

/// 从一组照片中挑选 1 张主代表图 + 最多 3 张不同样例图（按 `photo_key` 严格去重，优先不同日期/目录多样性）。
fn select_distinct_samples(
    photos: &[EffectivePhotoObs],
    max_total: usize,
) -> Vec<BirdingPhotoSample> {
    if photos.is_empty() || max_total == 0 {
        return Vec::new();
    }
    // 按 photo_key 去重，保留最高置信度的一条
    let mut dedup: HashMap<&str, &EffectivePhotoObs> = HashMap::new();
    for p in photos {
        dedup
            .entry(p.photo_key.as_str())
            .and_modify(|cur| {
                let c_new = p.confidence.unwrap_or(-1.0);
                let c_cur = cur.confidence.unwrap_or(-1.0);
                if c_new > c_cur {
                    *cur = p;
                }
            })
            .or_insert(p);
    }
    let mut candidates: Vec<&EffectivePhotoObs> = dedup.into_values().collect();
    candidates.sort_by(|a, b| {
        let ca = a.confidence.unwrap_or(-1.0);
        let cb = b.confidence.unwrap_or(-1.0);
        cb.total_cmp(&ca)
            .then_with(|| b.day.cmp(&a.day))
            .then_with(|| a.photo_key.cmp(&b.photo_key))
    });

    let mut selected: Vec<&EffectivePhotoObs> = Vec::with_capacity(max_total.min(candidates.len()));
    let mut used_keys: HashSet<&str> = HashSet::new();
    let mut used_days: HashSet<&str> = HashSet::new();

    // 第一张主图：最高置信度
    if let Some(&first) = candidates.first() {
        selected.push(first);
        used_keys.insert(first.photo_key.as_str());
        if !first.day.is_empty() {
            used_days.insert(first.day.as_str());
        }
    }

    // 优先补入不同日期的样例图，提升卡片辨识信息量
    for &cand in candidates.iter().skip(1) {
        if selected.len() >= max_total {
            break;
        }
        if !cand.day.is_empty()
            && !used_days.contains(cand.day.as_str())
            && used_keys.insert(cand.photo_key.as_str())
        {
            used_days.insert(cand.day.as_str());
            selected.push(cand);
        }
    }

    // 若不足 max_total，再补入其余不同照片
    for &cand in candidates.iter().skip(1) {
        if selected.len() >= max_total {
            break;
        }
        if used_keys.insert(cand.photo_key.as_str()) {
            selected.push(cand);
        }
    }

    selected
        .into_iter()
        .map(|p| BirdingPhotoSample {
            photo_key: p.photo_key.clone(),
            path: p.path.clone(),
            date: (!p.day.is_empty()).then(|| p.day.clone()),
            place: (!p.place.is_empty()).then(|| p.place.clone()),
            confidence: normalize_confidence_pct(p.confidence),
        })
        .collect()
}

fn protection_badge(display: &str, latin: Option<&str>) -> Option<String> {
    let idx = ProtectionIndex::global();
    let detail = idx.lookup_detail(Some(display), latin);
    detail
        .cn_level
        .map(|lv| lv.short_badge().to_owned())
        .or_else(|| {
            detail
                .iucn
                .filter(|c| c.is_threatened())
                .map(|c| c.code().to_owned())
        })
}

fn parse_year_month(day: &str) -> Option<(i32, u32)> {
    let bytes = day.as_bytes();
    if bytes.len() < 7 || bytes[4] != b'-' {
        return None;
    }
    let y: i32 = day.get(0..4)?.parse().ok()?;
    let m: u32 = day.get(5..7)?.parse().ok()?;
    if !(1000..=9999).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    Some((y, m))
}

fn build_confirmed_item(
    key: &str,
    photos: &[EffectivePhotoObs],
    imported: &[EffectiveImportedObs],
    decision: Option<&DecisionRow>,
) -> Option<ConfirmedSpeciesItem> {
    if photos.is_empty() && imported.is_empty() {
        return None;
    }
    let hint_disp = decision
        .map(|d| d.display_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| photos.first().map(|p| p.display_hint.as_str()))
        .or_else(|| imported.first().map(|i| i.display_hint.as_str()));
    let hint_latin = imported.iter().find_map(|i| i.latin_hint.as_deref());
    let (name, latin_name) = resolve_species_names(key, hint_disp, hint_latin);
    let protection = protection_badge(&name, latin_name.as_deref());

    let mut photo_keys: HashSet<&str> = HashSet::new();
    let mut days: BTreeSet<&str> = BTreeSet::new();
    let mut places: BTreeSet<&str> = BTreeSet::new();
    let mut record_keys: HashSet<(&str, &str)> = HashSet::new();

    for p in photos {
        photo_keys.insert(p.photo_key.as_str());
        if !p.day.is_empty() {
            days.insert(p.day.as_str());
        }
        if !p.place.is_empty() {
            places.insert(p.place.as_str());
        }
        record_keys.insert((p.day.as_str(), p.place.as_str()));
    }
    for imp in imported {
        if !imp.day.is_empty() {
            days.insert(imp.day.as_str());
        }
        if !imp.place.is_empty() {
            places.insert(imp.place.as_str());
        }
        record_keys.insert((imp.day.as_str(), imp.place.as_str()));
    }

    let first_date = days.iter().next().map(|s| (*s).to_owned());
    let last_date = days.iter().next_back().map(|s| (*s).to_owned());
    let main_sample = select_distinct_samples(photos, 1).into_iter().next();

    Some(ConfirmedSpeciesItem {
        species_key: key.to_owned(),
        name,
        latin_name,
        protection,
        photo_count: photo_keys.len(),
        imported_count: imported.len(),
        record_count: record_keys.len(),
        days: days.len(),
        first_date,
        last_date,
        places: places.into_iter().map(str::to_owned).collect(),
        main_sample,
    })
}

impl GlobalDb {
    /// Layer 1：接受某物种进入「已确认生涯名录」（全局持久）。
    pub fn accept_species(
        &self,
        species_or_key: &str,
        display_hint: Option<&str>,
        now_iso: &str,
    ) -> Result<DecisionMutationResult, GlobalDbError> {
        let key = canonical_species_key(species_or_key, None);
        if key.is_empty() {
            return Err(GlobalDbError::Sqlite(
                rusqlite::Error::InvalidParameterName("species_key 不能为空".to_owned()),
            ));
        }
        let (display, _) = resolve_species_names(&key, display_hint.or(Some(species_or_key)), None);
        let conn = self.conn_lock();
        conn.execute(
            "INSERT INTO species_decision (species_key, decision, display_name, updated_at)
             VALUES (?1, 'accepted', ?2, ?3)
             ON CONFLICT(species_key) DO UPDATE SET
                 decision     = 'accepted',
                 display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE species_decision.display_name END,
                 updated_at   = excluded.updated_at",
            rusqlite::params![key, display, now_iso],
        )?;
        let resolved = load_resolved_state(&conn)?;
        let affected_photos = resolved
            .photos_by_species
            .get(&key)
            .map(|v| {
                v.iter()
                    .map(|p| p.photo_key.as_str())
                    .collect::<HashSet<_>>()
                    .len()
            })
            .unwrap_or(0);
        Ok(DecisionMutationResult {
            action: "accept".to_owned(),
            species_key: key,
            affected_photos,
        })
    }

    /// Layer 1：排除某物种（移入已排除折叠列表，可随时 `unreject`）。
    pub fn reject_species(
        &self,
        species_or_key: &str,
        display_hint: Option<&str>,
        now_iso: &str,
    ) -> Result<DecisionMutationResult, GlobalDbError> {
        let key = canonical_species_key(species_or_key, None);
        if key.is_empty() {
            return Err(GlobalDbError::Sqlite(
                rusqlite::Error::InvalidParameterName("species_key 不能为空".to_owned()),
            ));
        }
        let (display, _) = resolve_species_names(&key, display_hint.or(Some(species_or_key)), None);
        let conn = self.conn_lock();
        let resolved_before = load_resolved_state(&conn)?;
        let affected_photos = resolved_before
            .photos_by_species
            .get(&key)
            .map(|v| {
                v.iter()
                    .map(|p| p.photo_key.as_str())
                    .collect::<HashSet<_>>()
                    .len()
            })
            .unwrap_or(0);
        conn.execute(
            "INSERT INTO species_decision (species_key, decision, display_name, updated_at)
             VALUES (?1, 'rejected', ?2, ?3)
             ON CONFLICT(species_key) DO UPDATE SET
                 decision     = 'rejected',
                 display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE species_decision.display_name END,
                 updated_at   = excluded.updated_at",
            rusqlite::params![key, display, now_iso],
        )?;
        Ok(DecisionMutationResult {
            action: "reject".to_owned(),
            species_key: key,
            affected_photos,
        })
    }

    /// Layer 1：撤销对某物种的排除，使其回到待核验状态（或若含历史记录则回到已确认）。
    pub fn unreject_species(
        &self,
        species_or_key: &str,
    ) -> Result<DecisionMutationResult, GlobalDbError> {
        let key = canonical_species_key(species_or_key, None);
        if key.is_empty() {
            return Err(GlobalDbError::Sqlite(
                rusqlite::Error::InvalidParameterName("species_key 不能为空".to_owned()),
            ));
        }
        let conn = self.conn_lock();
        conn.execute(
            "DELETE FROM species_decision WHERE species_key = ?1 AND decision = 'rejected'",
            rusqlite::params![key],
        )?;
        let resolved = load_resolved_state(&conn)?;
        let affected_photos = resolved
            .photos_by_species
            .get(&key)
            .map(|v| {
                v.iter()
                    .map(|p| p.photo_key.as_str())
                    .collect::<HashSet<_>>()
                    .len()
            })
            .unwrap_or(0);
        Ok(DecisionMutationResult {
            action: "unreject".to_owned(),
            species_key: key,
            affected_photos,
        })
    }

    /// Layer 2：核验卡片点击「改为」时，仅改派当前该物种键下的这批照片并绑定 `orig_species_key`。
    ///
    /// - 不锁死 `orig_species_key`（不写 `species_decision` 排除原物种），将来真拍到原物种仍作为新鸟种弹出；
    /// - 改派前自动落盘 `species_corrections(photo_key, orig_species, corrected_species, confidence, created_at)`；
    /// - 将 `target_species_key` 记为 `accepted` 进入已确认生涯名录；
    /// - 若未来重识别改变了该照片的原预测物种键，则本改派自动失效。
    pub fn reassign_species_photos(
        &self,
        orig_species_or_key: &str,
        target_species_or_key: &str,
        target_latin: Option<&str>,
        now_iso: &str,
    ) -> Result<DecisionMutationResult, GlobalDbError> {
        let orig_key = canonical_species_key(orig_species_or_key, None);
        let target_key = canonical_species_key(target_species_or_key, target_latin);
        if orig_key.is_empty() || target_key.is_empty() {
            return Err(GlobalDbError::Sqlite(
                rusqlite::Error::InvalidParameterName("原物种键与目标物种键均不能为空".to_owned()),
            ));
        }
        let (target_display, _) =
            resolve_species_names(&target_key, Some(target_species_or_key), target_latin);

        let conn = self.conn_lock();
        let tx = immediate_tx(&conn)?;

        // 读取当前所有 species_index 行及已有 photo_reassign，筛出当前归属 orig_key 的照片主体行
        let existing_reassigns: HashMap<(String, String, i32), (String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT folder, rel_path, subject_index, orig_species_key, target_species_key
                 FROM photo_reassign",
            )?;
            let iter = stmt.query_map([], |row| {
                Ok((
                    (
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i32>(2)?,
                    ),
                    (row.get::<_, String>(3)?, row.get::<_, String>(4)?),
                ))
            })?;
            iter.filter_map(|r| r.ok()).collect()
        };

        let matching_rows: Vec<(String, String, i32, String, String, Option<f64>)> = {
            let mut stmt = tx.prepare(
                "SELECT folder, rel_path, subject_index, species_name, confidence
                 FROM species_index",
            )?;
            let iter = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i32>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<f64>>(4)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in iter {
                let (folder, rel_path, subject_index, raw_name, confidence) = row?;
                let raw_key = canonical_species_key(&raw_name, None);
                if raw_key.is_empty() {
                    continue;
                }
                let eff_key = match existing_reassigns.get(&(
                    folder.clone(),
                    rel_path.clone(),
                    subject_index,
                )) {
                    Some((bound_orig, bound_target)) if *bound_orig == raw_key => {
                        bound_target.as_str()
                    }
                    _ => raw_key.as_str(),
                };
                if eff_key == orig_key {
                    out.push((
                        folder,
                        rel_path,
                        subject_index,
                        raw_key,
                        raw_name,
                        confidence,
                    ));
                }
            }
            out
        };

        // 1. 改派前先落盘 species_corrections 审计记录
        {
            let mut corr_stmt = tx.prepare_cached(
                "INSERT INTO species_corrections
                 (photo_key, orig_species, corrected_species, confidence, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut reassign_stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO photo_reassign
                 (folder, rel_path, subject_index, orig_species_key, target_species_key, target_display, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (folder, rel_path, subject_index, raw_key, raw_name, confidence) in &matching_rows {
                let photo_key = make_photo_key(folder, rel_path);
                corr_stmt.execute(rusqlite::params![
                    photo_key,
                    raw_name,
                    target_display,
                    confidence,
                    now_iso,
                ])?;
                reassign_stmt.execute(rusqlite::params![
                    folder,
                    rel_path,
                    subject_index,
                    raw_key,
                    target_key,
                    target_display,
                    now_iso,
                ])?;
            }
        }

        // 2. 目标物种进入已确认生涯名录（原物种键刻意不写入 species_decision）
        tx.execute(
            "INSERT INTO species_decision (species_key, decision, display_name, updated_at)
             VALUES (?1, 'accepted', ?2, ?3)
             ON CONFLICT(species_key) DO UPDATE SET
                 decision     = 'accepted',
                 display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE species_decision.display_name END,
                 updated_at   = excluded.updated_at",
            rusqlite::params![target_key, target_display, now_iso],
        )?;

        tx.commit()?;

        let affected_photos = matching_rows
            .iter()
            .map(|(f, r, ..)| (f.as_str(), r.as_str()))
            .collect::<HashSet<_>>()
            .len();

        Ok(DecisionMutationResult {
            action: "reassign".to_owned(),
            species_key: orig_key,
            affected_photos,
        })
    }

    /// Layer 3：按 `(species_key, day, place)` 持久化排除该条观鸟记录；
    /// 修正前自动写入 `species_corrections`，后续重扫或补导同日同地照片自动继承。
    pub fn override_record_exclude(
        &self,
        species_or_key: &str,
        day: &str,
        place: &str,
        now_iso: &str,
    ) -> Result<RecordOverrideMutationResult, GlobalDbError> {
        let species_key = canonical_species_key(species_or_key, None);
        if species_key.is_empty() {
            return Err(GlobalDbError::Sqlite(
                rusqlite::Error::InvalidParameterName("species_key 不能为空".to_owned()),
            ));
        }
        let day_key = normalize_day_key(day);
        let place_key = normalize_place_key(place);

        let conn = self.conn_lock();
        let resolved_before = load_resolved_state(&conn)?;
        let matching_photos: Vec<EffectivePhotoObs> = resolved_before
            .photos_by_species
            .get(&species_key)
            .map(|list| {
                list.iter()
                    .filter(|p| p.day == day_key && p.place == place_key)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let tx = immediate_tx(&conn)?;
        {
            let mut corr_stmt = tx.prepare_cached(
                "INSERT INTO species_corrections
                 (photo_key, orig_species, corrected_species, confidence, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for p in &matching_photos {
                corr_stmt.execute(rusqlite::params![
                    p.photo_key,
                    p.display_hint,
                    CORRECTION_EXCLUDED_MARKER,
                    p.confidence,
                    now_iso,
                ])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO record_override
             (species_key, day, place, action, target_species_key, target_display, updated_at)
             VALUES (?1, ?2, ?3, 'excluded', '', '', ?4)",
            rusqlite::params![species_key, day_key, place_key, now_iso],
        )?;
        tx.commit()?;

        let affected_photos = matching_photos
            .iter()
            .map(|p| p.photo_key.as_str())
            .collect::<HashSet<_>>()
            .len();

        Ok(RecordOverrideMutationResult {
            action: "exclude".to_owned(),
            species_key,
            day: day_key,
            place: place_key,
            affected_photos,
        })
    }

    /// Layer 3：按 `(species_key, day, place)` 将整条观鸟记录改派到目标物种；
    /// 修正前自动写入 `species_corrections`，后续重扫或补导同日同地照片自动继承。
    pub fn override_record_reassign(
        &self,
        species_or_key: &str,
        day: &str,
        place: &str,
        target_species_or_key: &str,
        target_latin: Option<&str>,
        now_iso: &str,
    ) -> Result<RecordOverrideMutationResult, GlobalDbError> {
        let species_key = canonical_species_key(species_or_key, None);
        let target_key = canonical_species_key(target_species_or_key, target_latin);
        if species_key.is_empty() || target_key.is_empty() {
            return Err(GlobalDbError::Sqlite(
                rusqlite::Error::InvalidParameterName("原物种键与目标物种键均不能为空".to_owned()),
            ));
        }
        let day_key = normalize_day_key(day);
        let place_key = normalize_place_key(place);
        let (target_display, _) =
            resolve_species_names(&target_key, Some(target_species_or_key), target_latin);

        let conn = self.conn_lock();
        let resolved_before = load_resolved_state(&conn)?;
        let matching_photos: Vec<EffectivePhotoObs> = resolved_before
            .photos_by_species
            .get(&species_key)
            .map(|list| {
                list.iter()
                    .filter(|p| p.day == day_key && p.place == place_key)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let tx = immediate_tx(&conn)?;
        {
            let mut corr_stmt = tx.prepare_cached(
                "INSERT INTO species_corrections
                 (photo_key, orig_species, corrected_species, confidence, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for p in &matching_photos {
                corr_stmt.execute(rusqlite::params![
                    p.photo_key,
                    p.display_hint,
                    target_display,
                    p.confidence,
                    now_iso,
                ])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO record_override
             (species_key, day, place, action, target_species_key, target_display, updated_at)
             VALUES (?1, ?2, ?3, 'reassigned', ?4, ?5, ?6)",
            rusqlite::params![
                species_key,
                day_key,
                place_key,
                target_key,
                target_display,
                now_iso
            ],
        )?;
        tx.execute(
            "INSERT INTO species_decision (species_key, decision, display_name, updated_at)
             VALUES (?1, 'accepted', ?2, ?3)
             ON CONFLICT(species_key) DO UPDATE SET
                 decision     = 'accepted',
                 display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE species_decision.display_name END,
                 updated_at   = excluded.updated_at",
            rusqlite::params![target_key, target_display, now_iso],
        )?;
        tx.commit()?;

        let affected_photos = matching_photos
            .iter()
            .map(|p| p.photo_key.as_str())
            .collect::<HashSet<_>>()
            .len();

        Ok(RecordOverrideMutationResult {
            action: "reassign".to_owned(),
            species_key,
            day: day_key,
            place: place_key,
            affected_photos,
        })
    }

    /// 清除某条 `(species_key, day, place)` 记录级纠偏。
    pub fn clear_record_override(
        &self,
        species_or_key: &str,
        day: &str,
        place: &str,
    ) -> Result<bool, GlobalDbError> {
        let species_key = canonical_species_key(species_or_key, None);
        if species_key.is_empty() {
            return Ok(false);
        }
        let day_key = normalize_day_key(day);
        let place_key = normalize_place_key(place);
        let conn = self.conn_lock();
        let changed = conn.execute(
            "DELETE FROM record_override WHERE species_key = ?1 AND day = ?2 AND place = ?3",
            rusqlite::params![species_key, day_key, place_key],
        )?;
        Ok(changed > 0)
    }

    /// 读取最近落盘的纠错审计记录（按时间与 id 倒序）。
    pub fn list_species_corrections(
        &self,
        limit: usize,
    ) -> Result<Vec<SpeciesCorrectionRecord>, GlobalDbError> {
        let conn = self.conn_lock();
        let cap = limit.clamp(1, 5000) as i64;
        let mut stmt = conn.prepare_cached(
            "SELECT id, photo_key, orig_species, corrected_species, confidence, created_at
             FROM species_corrections
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(rusqlite::params![cap], |row| {
            Ok(SpeciesCorrectionRecord {
                id: row.get(0)?,
                photo_key: row.get(1)?,
                orig_species: row.get(2)?,
                corrected_species: row.get(3)?,
                confidence: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 五维统计 1：总览（已确认生涯种数、待核验新鸟种数、今年新增、总记录天数/地点数等）。
    pub fn birding_overview(&self, current_year: i32) -> Result<BirdingOverview, GlobalDbError> {
        let conn = self.conn_lock();
        let resolved = load_resolved_state(&conn)?;
        let prot_idx = ProtectionIndex::global();

        let mut confirmed_items: Vec<ConfirmedSpeciesItem> = Vec::new();
        let mut pending_species_count = 0usize;
        let mut rejected_species_count = 0usize;
        let mut total_days: HashSet<String> = HashSet::new();
        let mut total_places: HashSet<String> = HashSet::new();
        let mut total_photo_keys: HashSet<String> = HashSet::new();
        let mut available_years: BTreeSet<i32> = BTreeSet::new();
        let mut this_year_new_species_count = 0usize;
        let mut protected_species_count = 0usize;
        let mut class1_count = 0usize;
        let mut class2_count = 0usize;

        for (key, &bucket) in &resolved.species_bucket {
            let photos = resolved
                .photos_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let imported = resolved
                .imported_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            match bucket {
                SpeciesBucket::Confirmed => {
                    let Some(item) =
                        build_confirmed_item(key, photos, imported, resolved.decisions.get(key))
                    else {
                        continue;
                    };
                    for p in photos {
                        total_photo_keys.insert(p.photo_key.clone());
                        if !p.day.is_empty() {
                            total_days.insert(p.day.clone());
                            if let Some((y, _)) = parse_year_month(&p.day) {
                                available_years.insert(y);
                            }
                        }
                        if !p.place.is_empty() {
                            total_places.insert(p.place.clone());
                        }
                    }
                    for imp in imported {
                        if !imp.day.is_empty() {
                            total_days.insert(imp.day.clone());
                            if let Some((y, _)) = parse_year_month(&imp.day) {
                                available_years.insert(y);
                            }
                        }
                        if !imp.place.is_empty() {
                            total_places.insert(imp.place.clone());
                        }
                    }
                    if let Some(first) = item.first_date.as_deref()
                        && let Some((y, _)) = parse_year_month(first)
                    {
                        available_years.insert(y);
                        if y == current_year {
                            this_year_new_species_count += 1;
                        }
                    }
                    let detail =
                        prot_idx.lookup_detail(Some(&item.name), item.latin_name.as_deref());
                    if detail.cn_level.is_some() || detail.iucn.is_some_and(|c| c.is_threatened()) {
                        protected_species_count += 1;
                    }
                    match detail.cn_level {
                        Some(ProtectionLevel::Class1) => class1_count += 1,
                        Some(ProtectionLevel::Class2) => class2_count += 1,
                        _ => {}
                    }
                    confirmed_items.push(item);
                }
                SpeciesBucket::Pending => {
                    if !photos.is_empty() {
                        pending_species_count += 1;
                    }
                }
                SpeciesBucket::Rejected => {
                    rejected_species_count += 1;
                }
            }
        }

        confirmed_items.sort_by(|a, b| {
            b.first_date
                .cmp(&a.first_date)
                .then_with(|| b.photo_count.cmp(&a.photo_count))
                .then_with(|| a.name.cmp(&b.name))
        });
        let recent_species: Vec<ConfirmedSpeciesItem> =
            confirmed_items.iter().take(8).cloned().collect();
        let years_desc: Vec<i32> = available_years.into_iter().rev().collect();

        Ok(BirdingOverview {
            confirmed_species_count: confirmed_items.len(),
            pending_species_count,
            rejected_species_count,
            this_year_new_species_count,
            current_year,
            total_days: total_days.len(),
            total_places: total_places.len(),
            total_photos: total_photo_keys.len(),
            protected_species_count,
            class1_count,
            class2_count,
            available_years: years_desc,
            recent_species,
        })
    }

    /// 五维统计 2：待核验新鸟种卡片列表（1 主代表图 + 最多 3 张不同样例图）+ 已排除折叠列表。
    pub fn birding_pending(&self) -> Result<BirdingPendingList, GlobalDbError> {
        let conn = self.conn_lock();
        let resolved = load_resolved_state(&conn)?;

        let mut pending: Vec<PendingSpeciesCard> = Vec::new();
        let mut rejected: Vec<RejectedSpeciesItem> = Vec::new();

        for (key, &bucket) in &resolved.species_bucket {
            let photos = resolved
                .photos_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            match bucket {
                SpeciesBucket::Pending => {
                    if photos.is_empty() {
                        continue;
                    }
                    let hint_disp = photos.first().map(|p| p.display_hint.as_str());
                    let (name, latin_name) = resolve_species_names(key, hint_disp, None);
                    let protection = protection_badge(&name, latin_name.as_deref());
                    let photo_count = photos
                        .iter()
                        .map(|p| p.photo_key.as_str())
                        .collect::<HashSet<_>>()
                        .len();
                    let days: BTreeSet<&str> = photos
                        .iter()
                        .filter(|p| !p.day.is_empty())
                        .map(|p| p.day.as_str())
                        .collect();
                    let places: BTreeSet<&str> = photos
                        .iter()
                        .filter(|p| !p.place.is_empty())
                        .map(|p| p.place.as_str())
                        .collect();
                    let confidence = photos
                        .iter()
                        .filter_map(|p| normalize_confidence_pct(p.confidence))
                        .max();
                    let mut samples = select_distinct_samples(photos, 4);
                    let main_sample = if samples.is_empty() {
                        None
                    } else {
                        Some(samples.remove(0))
                    };
                    pending.push(PendingSpeciesCard {
                        species_key: key.clone(),
                        name,
                        latin_name,
                        protection,
                        photo_count,
                        days: days.len(),
                        first_date: days.iter().next().map(|s| (*s).to_owned()),
                        last_date: days.iter().next_back().map(|s| (*s).to_owned()),
                        confidence,
                        places: places.into_iter().map(str::to_owned).collect(),
                        main_sample,
                        extra_samples: samples,
                    });
                }
                SpeciesBucket::Rejected => {
                    let dec = resolved.decisions.get(key);
                    let hint_disp = dec
                        .map(|d| d.display_name.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| photos.first().map(|p| p.display_hint.as_str()));
                    let (name, latin_name) = resolve_species_names(key, hint_disp, None);
                    let photo_count = photos
                        .iter()
                        .map(|p| p.photo_key.as_str())
                        .collect::<HashSet<_>>()
                        .len();
                    let days: BTreeSet<&str> = photos
                        .iter()
                        .filter(|p| !p.day.is_empty())
                        .map(|p| p.day.as_str())
                        .collect();
                    let main_sample = select_distinct_samples(photos, 1).into_iter().next();
                    rejected.push(RejectedSpeciesItem {
                        species_key: key.clone(),
                        name,
                        latin_name,
                        photo_count,
                        first_date: days.iter().next().map(|s| (*s).to_owned()),
                        last_date: days.iter().next_back().map(|s| (*s).to_owned()),
                        rejected_at: dec.map(|d| d.updated_at.clone()).unwrap_or_default(),
                        main_sample,
                    });
                }
                SpeciesBucket::Confirmed => {}
            }
        }

        // 待核验按照片数降序、最高置信度降序、中文名升序稳定排序
        pending.sort_by(|a, b| {
            b.photo_count
                .cmp(&a.photo_count)
                .then_with(|| b.confidence.cmp(&a.confidence))
                .then_with(|| a.name.cmp(&b.name))
        });
        rejected.sort_by(|a, b| {
            b.rejected_at
                .cmp(&a.rejected_at)
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(BirdingPendingList { pending, rejected })
    }

    /// 五维统计 3a：已确认生涯鸟种列表（按照片数降序、记录数降序、名称升序）。
    pub fn birding_confirmed(&self) -> Result<Vec<ConfirmedSpeciesItem>, GlobalDbError> {
        let conn = self.conn_lock();
        let resolved = load_resolved_state(&conn)?;
        let mut items: Vec<ConfirmedSpeciesItem> = Vec::new();
        for (key, &bucket) in &resolved.species_bucket {
            if bucket != SpeciesBucket::Confirmed {
                continue;
            }
            let photos = resolved
                .photos_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let imported = resolved
                .imported_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if let Some(item) =
                build_confirmed_item(key, photos, imported, resolved.decisions.get(key))
            {
                items.push(item);
            }
        }
        items.sort_by(|a, b| {
            (b.photo_count + b.imported_count)
                .cmp(&(a.photo_count + a.imported_count))
                .then_with(|| b.photo_count.cmp(&a.photo_count))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(items)
    }

    /// 五维统计 3b：单物种详情（按 `(day, place)` 聚合的观鸟记录列表 + 生效中的记录级纠偏）。
    pub fn birding_species_detail(
        &self,
        species_or_key: &str,
    ) -> Result<Option<SpeciesDetail>, GlobalDbError> {
        let key = canonical_species_key(species_or_key, None);
        if key.is_empty() {
            return Ok(None);
        }
        let conn = self.conn_lock();
        let resolved = load_resolved_state(&conn)?;
        let photos = resolved
            .photos_by_species
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let imported = resolved
            .imported_by_species
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let overrides: Vec<RecordOverrideInfo> = resolved
            .overrides
            .iter()
            .filter(|ov| ov.species_key == key)
            .map(|ov| RecordOverrideInfo {
                species_key: ov.species_key.clone(),
                day: ov.day.clone(),
                place: ov.place.clone(),
                action: ov.action.as_str().to_owned(),
                target_species_key: (!ov.target_species_key.is_empty())
                    .then(|| ov.target_species_key.clone()),
                target_display: (!ov.target_display.is_empty()).then(|| ov.target_display.clone()),
                updated_at: ov.updated_at.clone(),
            })
            .collect();

        if photos.is_empty() && imported.is_empty() && overrides.is_empty() {
            return Ok(None);
        }

        let hint_disp = resolved
            .decisions
            .get(&key)
            .map(|d| d.display_name.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| photos.first().map(|p| p.display_hint.as_str()))
            .or_else(|| imported.first().map(|i| i.display_hint.as_str()))
            .or(Some(species_or_key));
        let hint_latin = imported.iter().find_map(|i| i.latin_hint.as_deref());
        let (name, latin_name) = resolve_species_names(&key, hint_disp, hint_latin);
        let protection = protection_badge(&name, latin_name.as_deref());

        struct GroupAcc<'a> {
            photos: Vec<&'a EffectivePhotoObs>,
            imported_count: usize,
            province: Option<String>,
            country: Option<String>,
        }
        let mut groups: BTreeMap<(String, String), GroupAcc<'_>> = BTreeMap::new();
        let mut all_days: BTreeSet<&str> = BTreeSet::new();
        let mut all_photo_keys: HashSet<&str> = HashSet::new();

        for p in photos {
            all_photo_keys.insert(p.photo_key.as_str());
            if !p.day.is_empty() {
                all_days.insert(p.day.as_str());
            }
            let entry = groups
                .entry((p.day.clone(), p.place.clone()))
                .or_insert(GroupAcc {
                    photos: Vec::new(),
                    imported_count: 0,
                    province: None,
                    country: None,
                });
            if entry.province.is_none() && !p.province.is_empty() {
                entry.province = Some(p.province.clone());
            }
            if entry.country.is_none() && !p.country.is_empty() {
                entry.country = Some(p.country.clone());
            }
            entry.photos.push(p);
        }
        for imp in imported {
            if !imp.day.is_empty() {
                all_days.insert(imp.day.as_str());
            }
            let entry = groups
                .entry((imp.day.clone(), imp.place.clone()))
                .or_insert(GroupAcc {
                    photos: Vec::new(),
                    imported_count: 0,
                    province: None,
                    country: None,
                });
            entry.imported_count += 1;
            if entry.province.is_none() && !imp.province.is_empty() {
                entry.province = Some(imp.province.clone());
            }
            if entry.country.is_none() && !imp.country.is_empty() {
                entry.country = Some(imp.country.clone());
            }
        }

        let mut records: Vec<SpeciesDayPlaceRecord> = groups
            .into_iter()
            .map(|((day, place), acc)| {
                let cloned: Vec<EffectivePhotoObs> =
                    acc.photos.iter().map(|p| (*p).clone()).collect();
                let photo_count = cloned
                    .iter()
                    .map(|p| p.photo_key.as_str())
                    .collect::<HashSet<_>>()
                    .len();
                let max_confidence = cloned
                    .iter()
                    .filter_map(|p| normalize_confidence_pct(p.confidence))
                    .max();
                let samples = select_distinct_samples(&cloned, 4);
                SpeciesDayPlaceRecord {
                    species_key: key.clone(),
                    day,
                    place,
                    province: acc.province,
                    country: acc.country,
                    photo_count,
                    imported_count: acc.imported_count,
                    max_confidence,
                    samples,
                }
            })
            .collect();

        // 日期降序（空日期排在最后），同日按地点升序
        records.sort_by(|a, b| match (a.day.is_empty(), b.day.is_empty()) {
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => b.day.cmp(&a.day).then_with(|| a.place.cmp(&b.place)),
        });

        Ok(Some(SpeciesDetail {
            species_key: key,
            name,
            latin_name,
            protection,
            photo_count: all_photo_keys.len(),
            imported_count: imported.len(),
            days: all_days.len(),
            first_date: all_days.iter().next().map(|s| (*s).to_owned()),
            last_date: all_days.iter().next_back().map(|s| (*s).to_owned()),
            records,
            overrides,
        }))
    }

    /// 五维统计 4：时间统计（按年份返回 1-12 月每月新增个人新种数及当月新种明细）。
    pub fn birding_timeline(
        &self,
        requested_year: Option<i32>,
        fallback_current_year: i32,
    ) -> Result<BirdingTimeline, GlobalDbError> {
        let conn = self.conn_lock();
        let resolved = load_resolved_state(&conn)?;

        struct FirstSeenEntry {
            year: i32,
            month: u32,
            item: TimelineNewSpeciesItem,
        }

        let mut available_years: BTreeSet<i32> = BTreeSet::new();
        let mut lifers: Vec<FirstSeenEntry> = Vec::new();

        for (key, &bucket) in &resolved.species_bucket {
            if bucket != SpeciesBucket::Confirmed {
                continue;
            }
            let photos = resolved
                .photos_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let imported = resolved
                .imported_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let Some(conf) =
                build_confirmed_item(key, photos, imported, resolved.decisions.get(key))
            else {
                continue;
            };
            // 收集全部已确认记录年份
            for p in photos {
                if let Some((y, _)) = parse_year_month(&p.day) {
                    available_years.insert(y);
                }
            }
            for imp in imported {
                if let Some((y, _)) = parse_year_month(&imp.day) {
                    available_years.insert(y);
                }
            }
            let Some(first_date) = conf.first_date.clone() else {
                continue;
            };
            let Some((y, m)) = parse_year_month(&first_date) else {
                continue;
            };
            available_years.insert(y);
            let first_place = photos
                .iter()
                .filter(|p| p.day == first_date && !p.place.is_empty())
                .map(|p| p.place.clone())
                .next()
                .or_else(|| {
                    imported
                        .iter()
                        .filter(|i| i.day == first_date && !i.place.is_empty())
                        .map(|i| i.place.clone())
                        .next()
                });
            lifers.push(FirstSeenEntry {
                year: y,
                month: m,
                item: TimelineNewSpeciesItem {
                    species_key: conf.species_key,
                    name: conf.name,
                    latin_name: conf.latin_name,
                    protection: conf.protection,
                    first_date,
                    place: first_place,
                    photo_count: conf.photo_count,
                    main_sample: conf.main_sample,
                },
            });
        }

        let years_desc: Vec<i32> = available_years.into_iter().rev().collect();
        let target_year = match requested_year.filter(|&y| (1000..=9999).contains(&y)) {
            Some(y) => y,
            None => {
                if years_desc.contains(&fallback_current_year) {
                    fallback_current_year
                } else {
                    years_desc.first().copied().unwrap_or(fallback_current_year)
                }
            }
        };

        let mut month_lists: Vec<Vec<TimelineNewSpeciesItem>> =
            (0..12).map(|_| Vec::new()).collect();
        for entry in lifers {
            if entry.year == target_year && (1..=12).contains(&entry.month) {
                month_lists[(entry.month - 1) as usize].push(entry.item);
            }
        }

        let mut year_total = 0usize;
        let months: Vec<TimelineMonthBucket> = month_lists
            .into_iter()
            .enumerate()
            .map(|(i, mut list)| {
                list.sort_by(|a, b| {
                    a.first_date
                        .cmp(&b.first_date)
                        .then_with(|| a.name.cmp(&b.name))
                });
                let cnt = list.len();
                year_total += cnt;
                TimelineMonthBucket {
                    month: (i + 1) as u32,
                    new_species_count: cnt,
                    species: list,
                }
            })
            .collect();

        Ok(BirdingTimeline {
            year: target_year,
            available_years: years_desc,
            year_total_new_species: year_total,
            months,
        })
    }

    /// 五维统计 5：地区统计（国家 -> 省份下钻及该地所见已确认鸟种列表）。
    pub fn birding_regions(
        &self,
        selected_country: Option<&str>,
        selected_province: Option<&str>,
    ) -> Result<BirdingRegions, GlobalDbError> {
        let conn = self.conn_lock();
        let resolved = load_resolved_state(&conn)?;

        let sel_country = selected_country
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sel_province = selected_province
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        const UNKNOWN_COUNTRY: &str = "未记录地区";
        const UNKNOWN_PROVINCE: &str = "未记录省份";

        #[derive(Default)]
        struct ProvAcc {
            species: HashSet<String>,
            photos: HashSet<String>,
            records: HashSet<(String, String, String)>,
            places: BTreeSet<String>,
        }
        #[derive(Default)]
        struct CountryAcc {
            species: HashSet<String>,
            photos: HashSet<String>,
            records: HashSet<(String, String, String)>,
            provinces: HashMap<String, ProvAcc>,
        }

        let mut country_map: HashMap<String, CountryAcc> = HashMap::new();
        let mut filtered_species_items: Vec<ConfirmedSpeciesItem> = Vec::new();

        for (key, &bucket) in &resolved.species_bucket {
            if bucket != SpeciesBucket::Confirmed {
                continue;
            }
            let photos = resolved
                .photos_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let imported = resolved
                .imported_by_species
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if photos.is_empty() && imported.is_empty() {
                continue;
            }

            let mut matched_photos: Vec<EffectivePhotoObs> = Vec::new();
            let mut matched_imported: Vec<EffectiveImportedObs> = Vec::new();

            for p in photos {
                let c = if p.country.is_empty() {
                    UNKNOWN_COUNTRY
                } else {
                    p.country.as_str()
                };
                let pr = if p.province.is_empty() {
                    UNKNOWN_PROVINCE
                } else {
                    p.province.as_str()
                };
                let c_acc = country_map.entry(c.to_owned()).or_default();
                c_acc.species.insert(key.clone());
                c_acc.photos.insert(p.photo_key.clone());
                c_acc
                    .records
                    .insert((key.clone(), p.day.clone(), p.place.clone()));
                let p_acc = c_acc.provinces.entry(pr.to_owned()).or_default();
                p_acc.species.insert(key.clone());
                p_acc.photos.insert(p.photo_key.clone());
                p_acc
                    .records
                    .insert((key.clone(), p.day.clone(), p.place.clone()));
                if !p.place.is_empty() {
                    p_acc.places.insert(p.place.clone());
                }

                let country_ok = sel_country.as_deref().is_none_or(|sc| sc == c);
                let prov_ok = sel_province.as_deref().is_none_or(|sp| sp == pr);
                if country_ok && prov_ok {
                    matched_photos.push(p.clone());
                }
            }

            for imp in imported {
                let c = if imp.country.is_empty() {
                    UNKNOWN_COUNTRY
                } else {
                    imp.country.as_str()
                };
                let pr = if imp.province.is_empty() {
                    UNKNOWN_PROVINCE
                } else {
                    imp.province.as_str()
                };
                let c_acc = country_map.entry(c.to_owned()).or_default();
                c_acc.species.insert(key.clone());
                c_acc
                    .records
                    .insert((key.clone(), imp.day.clone(), imp.place.clone()));
                let p_acc = c_acc.provinces.entry(pr.to_owned()).or_default();
                p_acc.species.insert(key.clone());
                p_acc
                    .records
                    .insert((key.clone(), imp.day.clone(), imp.place.clone()));
                if !imp.place.is_empty() {
                    p_acc.places.insert(imp.place.clone());
                }

                let country_ok = sel_country.as_deref().is_none_or(|sc| sc == c);
                let prov_ok = sel_province.as_deref().is_none_or(|sp| sp == pr);
                if country_ok && prov_ok {
                    matched_imported.push(imp.clone());
                }
            }

            if let Some(item) = build_confirmed_item(
                key,
                &matched_photos,
                &matched_imported,
                resolved.decisions.get(key),
            ) {
                filtered_species_items.push(item);
            }
        }

        let mut countries: Vec<RegionCountryStat> = country_map
            .into_iter()
            .map(|(country, acc)| {
                let mut provinces: Vec<RegionProvinceStat> = acc
                    .provinces
                    .into_iter()
                    .map(|(province, pacc)| RegionProvinceStat {
                        province,
                        country: country.clone(),
                        species_count: pacc.species.len(),
                        photo_count: pacc.photos.len(),
                        record_count: pacc.records.len(),
                        places: pacc.places.into_iter().collect(),
                    })
                    .collect();
                provinces.sort_by(|a, b| {
                    let a_unk = a.province == UNKNOWN_PROVINCE;
                    let b_unk = b.province == UNKNOWN_PROVINCE;
                    a_unk
                        .cmp(&b_unk)
                        .then_with(|| b.species_count.cmp(&a.species_count))
                        .then_with(|| a.province.cmp(&b.province))
                });
                RegionCountryStat {
                    country,
                    species_count: acc.species.len(),
                    photo_count: acc.photos.len(),
                    record_count: acc.records.len(),
                    provinces,
                }
            })
            .collect();

        countries.sort_by(|a, b| {
            let a_unk = a.country == UNKNOWN_COUNTRY;
            let b_unk = b.country == UNKNOWN_COUNTRY;
            a_unk
                .cmp(&b_unk)
                .then_with(|| b.species_count.cmp(&a.species_count))
                .then_with(|| a.country.cmp(&b.country))
        });

        filtered_species_items.sort_by(|a, b| {
            (b.photo_count + b.imported_count)
                .cmp(&(a.photo_count + a.imported_count))
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(BirdingRegions {
            countries,
            selected_country: sel_country,
            selected_province: sel_province,
            species: filtered_species_items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_db::{ImportedSighting, SpeciesRow};
    use tempfile::TempDir;

    fn photo_row(
        folder: &str,
        rel: &str,
        species: &str,
        conf: Option<f64>,
        date: Option<&str>,
        province: Option<&str>,
        location: Option<&str>,
    ) -> SpeciesRow {
        SpeciesRow {
            folder: folder.to_owned(),
            rel_path: rel.to_owned(),
            subject_index: 0,
            species_name: species.to_owned(),
            confidence: conf,
            status: "confirmed".to_owned(),
            date_taken: date.map(str::to_owned),
            updated_at: "2026-05-01T10:00:00Z".to_owned(),
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            gps_lat: None,
            gps_lon: None,
            province: province.map(str::to_owned),
            location_name: location.map(str::to_owned),
        }
    }

    #[test]
    fn test_species_decision_accept_reject_unreject_flow() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        db.upsert_rows(&[
            photo_row(
                "E:/Trips/JS",
                "1.jpg",
                "普通翠鸟",
                Some(96.0),
                Some("2026-05-01"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/Trips/JS",
                "2.jpg",
                "普通翠鸟",
                Some(92.0),
                Some("2026-05-02"),
                Some("江苏省"),
                Some("紫金山"),
            ),
            photo_row(
                "E:/Trips/JS",
                "3.jpg",
                "普通翠鸟",
                Some(90.0),
                Some("2026-05-03"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/Trips/JS",
                "4.jpg",
                "普通翠鸟",
                Some(88.0),
                Some("2026-05-04"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/Trips/JS",
                "5.jpg",
                "普通翠鸟",
                Some(85.0),
                Some("2026-05-05"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/Trips/JS",
                "6.jpg",
                "红隼",
                Some(78.0),
                Some("2026-05-01"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
        ])
        .unwrap();

        // AI 识别结果默认全部进入待核验，不直接计入已确认生涯名录
        let ov0 = db.birding_overview(2026).unwrap();
        assert_eq!(ov0.confirmed_species_count, 0);
        assert_eq!(ov0.pending_species_count, 2);
        assert_eq!(ov0.rejected_species_count, 0);

        // 待核验卡片：1 主代表图 + 最多 3 张不同样例图（共 4 张且 photo_key 严格去重）
        let pend0 = db.birding_pending().unwrap();
        assert_eq!(pend0.pending.len(), 2);
        let kf = pend0.pending.iter().find(|c| c.name == "普通翠鸟").unwrap();
        assert_eq!(kf.photo_count, 5);
        assert_eq!(kf.days, 5);
        assert_eq!(kf.first_date.as_deref(), Some("2026-05-01"));
        assert_eq!(kf.confidence, Some(96));
        assert!(kf.main_sample.is_some());
        assert_eq!(kf.extra_samples.len(), 3);
        let mut keys = HashSet::new();
        keys.insert(kf.main_sample.as_ref().unwrap().photo_key.clone());
        for s in &kf.extra_samples {
            assert!(keys.insert(s.photo_key.clone()), "样例图不得重复");
        }

        // 确认普通翠鸟 -> 进入已确认生涯名录
        let acc = db
            .accept_species("普通翠鸟", None, "2026-05-06T08:00:00Z")
            .unwrap();
        assert_eq!(acc.affected_photos, 5);
        let ov1 = db.birding_overview(2026).unwrap();
        assert_eq!(ov1.confirmed_species_count, 1);
        assert_eq!(ov1.pending_species_count, 1);
        assert_eq!(ov1.this_year_new_species_count, 1);
        assert_eq!(ov1.total_days, 5);
        assert_eq!(ov1.total_places, 2);

        // 排除红隼 -> 进入已排除折叠列表
        db.reject_species("红隼", None, "2026-05-06T08:01:00Z")
            .unwrap();
        let pend1 = db.birding_pending().unwrap();
        assert!(pend1.pending.is_empty());
        assert_eq!(pend1.rejected.len(), 1);
        assert_eq!(pend1.rejected[0].name, "红隼");

        // 撤销排除 -> 回到待核验
        db.unreject_species("红隼").unwrap();
        let pend2 = db.birding_pending().unwrap();
        assert_eq!(pend2.pending.len(), 1);
        assert_eq!(pend2.pending[0].name, "红隼");
        assert!(pend2.rejected.is_empty());
    }

    #[test]
    fn test_photo_reassign_does_not_lock_orig_species_and_expires_on_rerecognition() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        db.upsert_rows(&[
            photo_row(
                "E:/A",
                "p1.jpg",
                "大山雀",
                Some(82.0),
                Some("2026-03-10"),
                Some("浙江省"),
                Some("西湖"),
            ),
            photo_row(
                "E:/A",
                "p2.jpg",
                "大山雀",
                Some(76.0),
                Some("2026-03-10"),
                Some("浙江省"),
                Some("西湖"),
            ),
        ])
        .unwrap();

        // 点「改为」将当前这批「大山雀」改派为「黄腹山雀」
        let res = db
            .reassign_species_photos("大山雀", "黄腹山雀", None, "2026-03-11T09:00:00Z")
            .unwrap();
        assert_eq!(res.affected_photos, 2);

        // 纠错表自动落盘 2 条审计记录
        let corrs = db.list_species_corrections(20).unwrap();
        assert_eq!(corrs.len(), 2);
        assert!(
            corrs
                .iter()
                .all(|c| c.orig_species == "大山雀" && c.corrected_species == "黄腹山雀")
        );

        // 待核验清空，黄腹山雀已确认
        assert!(db.birding_pending().unwrap().pending.is_empty());
        let confirmed = db.birding_confirmed().unwrap();
        assert_eq!(confirmed.len(), 1);
        assert_eq!(confirmed[0].name, "黄腹山雀");
        assert_eq!(confirmed[0].photo_count, 2);

        // 关键特性 1：不锁死原物种键 —— 将来真拍到「大山雀」仍作为新鸟种弹出！
        db.upsert_rows(&[photo_row(
            "E:/B",
            "real.jpg",
            "大山雀",
            Some(95.0),
            Some("2026-04-01"),
            Some("浙江省"),
            Some("天目山"),
        )])
        .unwrap();
        let pend = db.birding_pending().unwrap();
        assert_eq!(pend.pending.len(), 1);
        assert_eq!(pend.pending[0].name, "大山雀");
        assert_eq!(pend.pending[0].photo_count, 1);

        // 关键特性 2：若重识别改变了 p1.jpg 的原预测键（改为白头鹎），该改派自动失效！
        db.upsert_rows(&[photo_row(
            "E:/A",
            "p1.jpg",
            "白头鹎",
            Some(91.0),
            Some("2026-03-10"),
            Some("浙江省"),
            Some("西湖"),
        )])
        .unwrap();
        let confirmed_after = db.birding_confirmed().unwrap();
        assert_eq!(confirmed_after[0].name, "黄腹山雀");
        assert_eq!(
            confirmed_after[0].photo_count, 1,
            "仅剩未重识别的 p2.jpg 维持改派"
        );
        let pend_after = db.birding_pending().unwrap();
        let names: HashSet<&str> = pend_after.pending.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains("白头鹎"), "重识别后的新预测应弹出待核验");
        assert!(names.contains("大山雀"));
    }

    #[test]
    fn test_record_override_exclude_and_reassign_inherited_by_future_photos() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();
        db.upsert_rows(&[
            photo_row(
                "E:/Trips",
                "d1_a.jpg",
                "普通翠鸟",
                Some(94.0),
                Some("2026-05-10"),
                Some("江苏省"),
                Some("紫金山"),
            ),
            photo_row(
                "E:/Trips",
                "d2_a.jpg",
                "普通翠鸟",
                Some(91.0),
                Some("2026-05-12"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/Trips",
                "d3_a.jpg",
                "普通翠鸟",
                Some(89.0),
                Some("2026-05-15"),
                Some("江苏省"),
                Some("莫愁湖"),
            ),
        ])
        .unwrap();
        db.accept_species("普通翠鸟", None, "2026-05-16T00:00:00Z")
            .unwrap();

        let detail0 = db.birding_species_detail("普通翠鸟").unwrap().unwrap();
        assert_eq!(detail0.records.len(), 3);

        // 记录级排除 2026-05-12 玄武湖
        let exc = db
            .override_record_exclude("普通翠鸟", "2026-05-12", "玄武湖", "2026-05-16T01:00:00Z")
            .unwrap();
        assert_eq!(exc.affected_photos, 1);

        // 记录级改派 2026-05-15 莫愁湖 -> 白胸翡翠
        let re = db
            .override_record_reassign(
                "普通翠鸟",
                "2026-05-15",
                "莫愁湖",
                "白胸翡翠",
                None,
                "2026-05-16T02:00:00Z",
            )
            .unwrap();
        assert_eq!(re.affected_photos, 1);

        // 纠错表自动记录 2 条（1 排除 + 1 改派）
        let corrs = db.list_species_corrections(10).unwrap();
        assert_eq!(corrs.len(), 2);

        // 补导同日同地新照片，必须自动继承排除与改派！
        db.upsert_rows(&[
            photo_row(
                "E:/Trips",
                "d2_new.jpg",
                "普通翠鸟",
                Some(93.0),
                Some("2026-05-12"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/Trips",
                "d3_new.jpg",
                "普通翠鸟",
                Some(92.0),
                Some("2026-05-15"),
                Some("江苏省"),
                Some("莫愁湖"),
            ),
        ])
        .unwrap();

        let kf_detail = db.birding_species_detail("普通翠鸟").unwrap().unwrap();
        assert_eq!(kf_detail.records.len(), 1);
        assert_eq!(kf_detail.records[0].day, "2026-05-10");
        assert_eq!(kf_detail.records[0].place, "紫金山");
        assert_eq!(kf_detail.overrides.len(), 2);

        let wtk_detail = db.birding_species_detail("白胸翡翠").unwrap().unwrap();
        assert_eq!(wtk_detail.records.len(), 1);
        assert_eq!(wtk_detail.records[0].day, "2026-05-15");
        assert_eq!(
            wtk_detail.records[0].photo_count, 2,
            "原照片与补导照片均自动归入白胸翡翠"
        );
    }

    #[test]
    fn test_timeline_and_regions_five_dimensions_and_imported_compat() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        // 历史导入记录（2025 年已见过白头鹤 -> 自动视为已确认，且 2026 年再拍不重复算 2026 新种）
        db.insert_imported_sightings(
            &[ImportedSighting {
                id: 0,
                source: "ebird".to_owned(),
                dedup_key: "k-crane-2025".to_owned(),
                species_cn: "白头鹤".to_owned(),
                latin_name: "Grus monacha".to_owned(),
                en_name: "Hooded Crane".to_owned(),
                obs_date: "2025-11-20".to_owned(),
                count: 3,
                province: "江西省".to_owned(),
                location_name: "鄱阳湖".to_owned(),
                lat: None,
                lon: None,
                submission_id: "S1".to_owned(),
                note: String::new(),
                imported_at: "2025-11-21T00:00:00Z".to_owned(),
            }],
            false,
        )
        .unwrap();

        db.upsert_rows(&[
            photo_row(
                "E:/2026",
                "1.jpg",
                "白头鹤",
                Some(95.0),
                Some("2026-01-10"),
                Some("江西省"),
                Some("鄱阳湖"),
            ),
            photo_row(
                "E:/2026",
                "2.jpg",
                "普通翠鸟",
                Some(96.0),
                Some("2026-03-08"),
                Some("江苏省"),
                Some("玄武湖"),
            ),
            photo_row(
                "E:/2026",
                "3.jpg",
                "普通翠鸟",
                Some(94.0),
                Some("2026-06-12"),
                Some("云南省"),
                Some("百花岭"),
            ),
            photo_row(
                "E:/2026",
                "4.jpg",
                "蓝翅八色鸫",
                Some(92.0),
                Some("2026-06-15"),
                Some("云南省"),
                Some("百花岭"),
            ),
        ])
        .unwrap();
        db.accept_species("普通翠鸟", None, "2026-06-16T00:00:00Z")
            .unwrap();
        db.accept_species("蓝翅八色鸫", None, "2026-06-16T00:00:00Z")
            .unwrap();

        // 时间统计 2026：仅 3 月（普通翠鸟）与 6 月（蓝翅八色鸫）各 +1；白头鹤首见在 2025-11
        let tl2026 = db.birding_timeline(Some(2026), 2026).unwrap();
        assert_eq!(tl2026.year, 2026);
        assert_eq!(tl2026.year_total_new_species, 2);
        assert_eq!(tl2026.months.len(), 12);
        assert_eq!(tl2026.months[2].month, 3);
        assert_eq!(tl2026.months[2].new_species_count, 1);
        assert_eq!(tl2026.months[2].species[0].name, "普通翠鸟");
        assert_eq!(tl2026.months[5].month, 6);
        assert_eq!(tl2026.months[5].new_species_count, 1);
        assert_eq!(tl2026.months[5].species[0].name, "蓝翅八色鸫");

        let tl2025 = db.birding_timeline(Some(2025), 2026).unwrap();
        assert_eq!(tl2025.year_total_new_species, 1);
        assert_eq!(tl2025.months[10].new_species_count, 1);
        assert_eq!(tl2025.months[10].species[0].name, "白头鹤");

        // 地区统计下钻：中国 -> 云南省
        let reg_yn = db.birding_regions(Some("中国"), Some("云南省")).unwrap();
        assert_eq!(reg_yn.countries.len(), 1);
        assert_eq!(reg_yn.countries[0].country, "中国");
        assert_eq!(reg_yn.countries[0].species_count, 3);
        assert_eq!(reg_yn.countries[0].provinces.len(), 3);
        assert_eq!(reg_yn.species.len(), 2);
        let yn_names: HashSet<&str> = reg_yn.species.iter().map(|s| s.name.as_str()).collect();
        assert!(yn_names.contains("普通翠鸟"));
        assert!(yn_names.contains("蓝翅八色鸫"));
    }
}
