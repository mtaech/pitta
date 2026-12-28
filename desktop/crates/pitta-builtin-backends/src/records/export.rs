//! 观鸟记录导出：从宿主 `host.library.observations` 读取当前目录观测，
//! 按（日期, 地点, 物种）聚合并生成 eBird / 中国观鸟记录中心 CSV。
//!
//! eBird Record Format (Extended) 19 列导出规范：
//! - 严格 19 列、无表头；
//! - 字段严禁双引号（逗号/换行/双引号做安全清洗而非加引号包裹）；
//! - **纯学名口径**：鸟种仅填拉丁学名（Genus + Species），Common Name 一律留空，
//!   避免非美区/中文 eBird 账号因 locale 通用名差异报 `unknown species`；
//! - 仅在无有效拉丁学名时才回退英文名并在 Species Comments 注明来源。

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use serde::Deserialize;

use super::geo;
use super::species;

/// 宿主 `host.library.observations` 返回的单条观测。
#[derive(Debug, Clone, Deserialize)]
pub struct Observation {
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub rel_path: String,
    #[serde(default)]
    pub subject_index: Option<u32>,
    #[serde(default)]
    pub sci_name: String,
    #[serde(default)]
    pub zh_name: Option<String>,
    #[serde(default)]
    pub observed_at: Option<String>,
    #[serde(default)]
    pub taken_at: Option<String>,
    #[serde(default)]
    pub modified_at: Option<String>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lng: Option<f64>,
    #[serde(default)]
    pub location_name: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    /// 可选扩展字段：宿主若补充逆地理编码结果，可直接使用。
    #[serde(default)]
    pub province: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub district: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Ebird,
    BirdReport,
}

impl ExportFormat {
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "birdreport" | "bird_report" | "bird-report" => Self::BirdReport,
            _ => Self::Ebird,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ebird => "ebird",
            Self::BirdReport => "birdreport",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ebird => "eBird Record Format CSV",
            Self::BirdReport => "中国观鸟记录中心 CSV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    All,
    Confirmed,
    Located,
}

impl ExportScope {
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "confirmed" => Self::Confirmed,
            "located" => Self::Located,
            _ => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部观测记录",
            Self::Confirmed => "仅已确认记录",
            Self::Located => "仅含经纬度记录",
        }
    }
}

/// 聚合后的导出行。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRow {
    pub species_cn: String,
    pub species_sci: String,
    pub species_en: String,
    pub count: u32,
    pub date: String,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub duration_min: Option<u32>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub location_name: String,
    pub province: String,
    pub city: String,
    pub district: String,
    pub note: Option<String>,
}

struct RawObs {
    sort_key: String,
    species_key: String,
    cn: String,
    sci: String,
    date: String,
    minute: Option<u32>,
    lat: Option<f64>,
    lon: Option<f64>,
    location: String,
    province: String,
    city: String,
    district: String,
    note: Option<String>,
}

/// 按范围过滤并按（日期, 地点, 物种）聚合观测记录（保持兼容，默认不模糊坐标）。
pub fn build_export_rows(observations: &[Observation], scope: ExportScope) -> Vec<ExportRow> {
    build_export_rows_with_options(observations, scope, false)
}

/// 按范围过滤并按（日期, 地点, 物种）聚合观测记录；开启 `fuzz_sensitive_coords` 时对敏感物种自动按 `0.1°` 网格模糊经纬度并脱敏细粒度小地名。
pub fn build_export_rows_with_options(
    observations: &[Observation],
    scope: ExportScope,
    fuzz_sensitive_coords: bool,
) -> Vec<ExportRow> {
    let idx = species::index();
    let mut raw: Vec<RawObs> = Vec::new();

    for obs in observations {
        let raw_cn = obs.zh_name.as_deref().unwrap_or("").trim();
        let raw_sci = obs.sci_name.trim();
        if raw_sci.is_empty() && raw_cn.is_empty() {
            continue;
        }
        let needs_review = obs
            .notes
            .as_deref()
            .map(|n| n.trim() == "待确认")
            .unwrap_or(false);
        match scope {
            ExportScope::Confirmed => {
                if needs_review {
                    continue;
                }
            }
            ExportScope::Located => {
                if obs.lat.is_none() || obs.lng.is_none() {
                    continue;
                }
            }
            ExportScope::All => {}
        }

        // 仅在缺失拉丁学名或中文名时用离线名录补齐，保留用户已有中文名口径
        let (norm_cn, norm_sci, _norm_en, matched) = idx.normalize(raw_cn, raw_sci, "");
        let cn = if !raw_cn.is_empty() {
            raw_cn.to_string()
        } else if matched {
            norm_cn
        } else {
            String::new()
        };
        let sci = if !raw_sci.is_empty() {
            raw_sci.to_string()
        } else if matched {
            norm_sci
        } else {
            String::new()
        };
        let species_key = if !sci.is_empty() {
            let (g, s) = split_binomial(&sci);
            if !g.is_empty() && !s.is_empty() {
                format!("{} {}", g.to_ascii_lowercase(), s.to_ascii_lowercase())
            } else {
                sci.to_ascii_lowercase()
            }
        } else {
            cn.clone()
        };

        let folder = obs.folder.as_deref().unwrap_or("");
        let (date, minute) = obs
            .observed_at
            .as_deref()
            .and_then(parse_observed_at)
            .or_else(|| obs.taken_at.as_deref().and_then(parse_observed_at))
            .or_else(|| obs.modified_at.as_deref().and_then(parse_observed_at))
            .unwrap_or_else(|| (mtime_date(folder, &obs.rel_path), None));

        let base_location = obs
            .location_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| folder_basename(folder));
        let province = obs
            .province
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| geo::detect_province_in_text(&base_location).map(|p| p.name.to_string()))
            .unwrap_or_default();
        let raw_city = obs.city.clone().unwrap_or_default().trim().to_string();
        let raw_district = obs.district.clone().unwrap_or_default().trim().to_string();

        let is_sensitive = fuzz_sensitive_coords && idx.is_sensitive(&cn, &sci, "", None);
        let (lat, lon, location, city, district) = if is_sensitive {
            let fuzzed_lat = obs.lat.map(geo::fuzz_coord_01);
            let fuzzed_lon = obs.lng.map(geo::fuzz_coord_01);
            let admin = geo::parse_admin_location(
                Some(&base_location),
                Some(&province),
                if raw_city.is_empty() {
                    None
                } else {
                    Some(raw_city.as_str())
                },
            );
            let resolved_city = if !raw_city.is_empty() {
                raw_city
            } else {
                admin.city.clone().unwrap_or_default()
            };
            let coarsened_loc = if admin.has_finer_spot {
                admin.admin_label().unwrap_or(base_location)
            } else {
                base_location
            };
            (
                fuzzed_lat,
                fuzzed_lon,
                coarsened_loc,
                resolved_city,
                String::new(),
            )
        } else {
            (obs.lat, obs.lng, base_location, raw_city, raw_district)
        };

        let note = obs
            .notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        raw.push(RawObs {
            sort_key: format!(
                "{}|{}|{:05}",
                folder,
                obs.rel_path,
                obs.subject_index.unwrap_or(0)
            ),
            species_key,
            cn,
            sci,
            date,
            minute,
            lat,
            lon,
            location,
            province,
            city,
            district,
            note,
        });
    }

    raw.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));

    #[derive(Default)]
    struct Agg {
        cn: String,
        sci: String,
        count: u32,
        min_minute: Option<u32>,
        max_minute: Option<u32>,
        lat: Option<f64>,
        lon: Option<f64>,
        location: String,
        province: String,
        city: String,
        district: String,
        note: Option<String>,
    }
    let mut map: BTreeMap<(String, String, String), Agg> = BTreeMap::new();
    for r in raw {
        let agg = map
            .entry((r.date, r.location.clone(), r.species_key))
            .or_default();
        if agg.cn.is_empty() && !r.cn.is_empty() {
            agg.cn = r.cn;
        }
        if agg.sci.is_empty() && !r.sci.is_empty() {
            agg.sci = r.sci;
        }
        agg.count += 1;
        if let Some(m) = r.minute {
            agg.min_minute = Some(agg.min_minute.map_or(m, |cur| cur.min(m)));
            agg.max_minute = Some(agg.max_minute.map_or(m, |cur| cur.max(m)));
        }
        if agg.lat.is_none() {
            agg.lat = r.lat;
        }
        if agg.lon.is_none() {
            agg.lon = r.lon;
        }
        if agg.location.is_empty() {
            agg.location = r.location;
        }
        if agg.province.is_empty() {
            agg.province = r.province;
        }
        if agg.city.is_empty() {
            agg.city = r.city;
        }
        if agg.district.is_empty() {
            agg.district = r.district;
        }
        if agg.note.is_none() {
            agg.note = r.note;
        }
    }

    let mut out = Vec::with_capacity(map.len());
    for ((date, _location, _species_key), agg) in map {
        let (min_m, max_m) = (agg.min_minute, agg.max_minute);
        let start_time = min_m.map(|m| format!("{:02}:{:02}", m / 60, m % 60));
        let end_time = max_m.map(|m| format!("{:02}:{:02}", m / 60, m % 60));
        let duration_min = match (min_m, max_m) {
            (Some(s), Some(e)) if e > s => Some(e - s),
            _ => None,
        };
        let species_en = idx.english_name(&agg.cn, &agg.sci);
        out.push(ExportRow {
            species_cn: agg.cn,
            species_sci: agg.sci,
            species_en,
            count: agg.count,
            date,
            start_time,
            end_time,
            duration_min,
            lat: agg.lat,
            lon: agg.lon,
            location_name: if agg.location.is_empty() {
                "观鸟地点".to_string()
            } else {
                agg.location
            },
            province: agg.province,
            city: agg.city,
            district: agg.district,
            note: agg.note,
        });
    }
    out
}

fn is_camera_card_folder_name(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return true;
    }
    if matches!(upper.as_str(), "DCIM" | "MISC" | "PRIVATE" | "AVCHD" | "MP_ROOT") {
        return true;
    }
    // 标准 DCF 相机子目录（如 100MSDCF / 100CANON / 101ND850 / 100_FUJI / 100OLYMP）
    let bytes = upper.as_bytes();
    bytes.len() == 8
        && bytes[0..3].iter().all(|b| b.is_ascii_digit())
        && bytes[3..8]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

fn folder_basename(folder: &str) -> String {
    Path::new(folder)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty() && !is_camera_card_folder_name(s))
        .unwrap_or_else(|| "观鸟地点".to_string())
}

fn is_safe_relative_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\0') {
        return false;
    }
    let norm = rel.replace('\\', "/");
    if norm.starts_with('/') {
        return false;
    }
    // 拒绝 Windows 盘符前缀（如 C:foo 或 C:/foo）
    let bytes = norm.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    let p = Path::new(&norm);
    if p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        match comp {
            std::path::Component::Normal(_) | std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return false,
        }
    }
    true
}

fn mtime_date(folder: &str, rel_path: &str) -> String {
    if folder.is_empty() || !is_safe_relative_path(rel_path) {
        return "1970-01-01".to_string();
    }
    let Ok(canon_folder) = std::fs::canonicalize(folder) else {
        return "1970-01-01".to_string();
    };
    let candidate = canon_folder.join(rel_path);
    let Ok(canon_file) = std::fs::canonicalize(&candidate) else {
        return "1970-01-01".to_string();
    };
    if !canon_file.starts_with(&canon_folder) {
        return "1970-01-01".to_string();
    }
    std::fs::metadata(&canon_file)
        .ok()
        .filter(|meta| meta.is_file())
        .and_then(|meta| meta.modified().ok())
        .map(|t| {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day())
        })
        .unwrap_or_else(|| "1970-01-01".to_string())
}

/// 解析 EXIF 时间或 ISO 时间，返回 (`YYYY-MM-DD`, 当日分钟数)。
pub fn parse_observed_at(raw: &str) -> Option<(String, Option<u32>)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    for fmt in [
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some((
                format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
                Some(dt.hour() * 60 + dt.minute()),
            ));
        }
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        let local = dt.with_timezone(&chrono::Local);
        return Some((
            format!(
                "{:04}-{:02}-{:02}",
                local.year(),
                local.month(),
                local.day()
            ),
            Some(local.hour() * 60 + local.minute()),
        ));
    }
    for fmt in ["%Y:%m:%d", "%Y-%m-%d", "%Y/%m/%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(raw, fmt) {
            return Some((
                format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()),
                None,
            ));
        }
    }
    // 截取日期部分再试（ISO 带毫秒/时区后缀）
    let date_part = raw.split([' ', 'T', 't']).next().unwrap_or(raw).trim();
    if date_part != raw {
        for fmt in ["%Y-%m-%d", "%Y/%m/%d", "%Y:%m:%d"] {
            if let Ok(d) = NaiveDate::parse_from_str(date_part, fmt) {
                return Some((
                    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()),
                    None,
                ));
            }
        }
    }
    None
}

fn format_ebird_date(ymd: &str) -> String {
    let parts: Vec<&str> = ymd.split('-').collect();
    if parts.len() == 3 {
        format!("{}/{}/{}", parts[1], parts[2], parts[0])
    } else {
        ymd.to_string()
    }
}

fn split_binomial(sci: &str) -> (&str, &str) {
    let trimmed = sci.trim();
    let cleaned = trimmed
        .split('[')
        .next()
        .unwrap_or(trimmed)
        .split('(')
        .next()
        .unwrap_or(trimmed)
        .trim();
    let mut parts = cleaned.split_whitespace();
    let genus = parts.next().unwrap_or("");
    let species = parts.next().unwrap_or("");
    (genus, species)
}

fn append_comment(base: Option<&str>, extra: &str) -> String {
    match base.map(str::trim).filter(|s| !s.is_empty()) {
        Some(existing) => format!("{existing}; {extra}"),
        None => extra.to_string(),
    }
}

/// 生成 eBird Record Format (Extended) 19 列 CSV（无表头、无双引号、纯学名口径）。
///
/// - 只要存在有效拉丁双名（Genus + Species），**Common Name（第 1 列）一律留空**，
///   仅填第 2 列 Genus 与第 3 列 Species，避免中文/非美区 eBird 账号因通用名 locale 差异报 unknown species；
/// - 仅在无拉丁学名时才回退到英文名并在第 5 列 Species Comments 注明来源；
/// - 字段严禁出现双引号 `"`，逗号/换行清洗为安全分隔符以保证严格 19 列。
pub fn format_ebird_csv(rows: &[ExportRow]) -> Vec<u8> {
    let idx = species::index();
    let mut out = String::new();
    for r in rows {
        let (genus, species) = split_binomial(&r.species_sci);
        let has_scientific = !genus.is_empty() && !species.is_empty();

        let (common_name, out_genus, out_species, species_comments) = if has_scientific {
            (
                String::new(),
                genus.to_string(),
                species.to_string(),
                r.note.clone().unwrap_or_default(),
            )
        } else {
            let en_fallback = if !r.species_en.trim().is_empty() {
                r.species_en.trim().to_string()
            } else {
                idx.english_name(&r.species_cn, &r.species_sci)
            };
            if !en_fallback.is_empty() {
                let provenance = if !r.species_cn.trim().is_empty() {
                    format!(
                        "Fallback to English name (no scientific name; source: {})",
                        r.species_cn.trim()
                    )
                } else {
                    "Fallback to English name (no scientific name; source: English name)"
                        .to_string()
                };
                (
                    en_fallback,
                    String::new(),
                    String::new(),
                    append_comment(r.note.as_deref(), &provenance),
                )
            } else {
                let provenance = if !r.species_cn.trim().is_empty() {
                    format!(
                        "Missing scientific and English name (source: {})",
                        r.species_cn.trim()
                    )
                } else {
                    "Missing scientific and English name".to_string()
                };
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    append_comment(r.note.as_deref(), &provenance),
                )
            }
        };

        let state_code = geo::ebird_state_code(&r.province).unwrap_or("");
        let country_code = if !state_code.is_empty() { "CN" } else { "" };
        let protocol = if r.duration_min.is_some() {
            "Stationary"
        } else {
            "Incidental"
        };
        let line = [
            ebird_csv_field(&common_name),
            ebird_csv_field(&out_genus),
            ebird_csv_field(&out_species),
            ebird_csv_field(&r.count.to_string()),
            ebird_csv_field(&species_comments),
            ebird_csv_field(&r.location_name),
            ebird_csv_field(&r.lat.map(fmt_coord).unwrap_or_default()),
            ebird_csv_field(&r.lon.map(fmt_coord).unwrap_or_default()),
            ebird_csv_field(&format_ebird_date(&r.date)),
            ebird_csv_field(r.start_time.as_deref().unwrap_or("")),
            ebird_csv_field(state_code),
            ebird_csv_field(country_code),
            ebird_csv_field(protocol),
            ebird_csv_field("1"),
            ebird_csv_field(&r.duration_min.map(|d| d.to_string()).unwrap_or_default()),
            ebird_csv_field("N"),
            ebird_csv_field(""),
            ebird_csv_field(""),
            ebird_csv_field(""),
        ]
        .join(",");
        out.push_str(&line);
        out.push('\n');
    }
    out.into_bytes()
}

/// 生成中国观鸟记录中心 CSV（UTF-8 BOM，含省市区县与观测起止时间）。
pub fn format_birdreport_csv(rows: &[ExportRow]) -> Vec<u8> {
    let mut out = String::new();
    out.push('\u{feff}');
    out.push_str("观测日期,观测开始时间,观测结束时间,中文名,拉丁名,鸟种数量,省,市,区/县,观测点名称,纬度,经度,备注\n");
    for r in rows {
        let start_dt = r
            .start_time
            .as_deref()
            .map(|t| format!("{} {}", r.date, t))
            .unwrap_or_else(|| r.date.clone());
        let end_dt = r
            .end_time
            .as_deref()
            .map(|t| format!("{} {}", r.date, t))
            .unwrap_or_else(|| start_dt.clone());
        let line = [
            csv_field(&r.date),
            csv_field(&start_dt),
            csv_field(&end_dt),
            csv_field(&r.species_cn),
            csv_field(&r.species_sci),
            csv_field(&r.count.to_string()),
            csv_field(&r.province),
            csv_field(&r.city),
            csv_field(&r.district),
            csv_field(&r.location_name),
            csv_field(&r.lat.map(fmt_coord).unwrap_or_default()),
            csv_field(&r.lon.map(fmt_coord).unwrap_or_default()),
            csv_field(r.note.as_deref().unwrap_or("")),
        ]
        .join(",");
        out.push_str(&line);
        out.push('\n');
    }
    out.into_bytes()
}

/// 单次观鸟行程（Checklist）共享元数据。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TripChecklistMeta {
    /// 观测日期 `YYYY-MM-DD`
    pub date: String,
    /// 行程开始时间 `HH:MM`
    pub start_time: Option<String>,
    /// 行程结束时间 `HH:MM`
    pub end_time: Option<String>,
    /// 行程总时长（分钟）；为空时尝试按 `start_time..end_time` 推导
    pub duration_min: Option<u32>,
    /// 观测地点名称
    pub location_name: String,
    pub province: String,
    pub city: String,
    pub district: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// eBird 观测协议：`"Stationary"` | `"Traveling"` | `"Incidental"`
    pub protocol: String,
    /// 观测人数（至少为 1）
    pub observers: u32,
    /// 是否记录了所见全部鸟种（eBird Complete Checklist: `Y`/`N`）
    pub all_obs_reported: bool,
    /// 样线行进距离（公里，仅 `Traveling` 使用）
    pub distance_km: Option<f64>,
    /// 行程级备注
    pub checklist_comments: Option<String>,
    /// 是否对国家一/二级及 IUCN 受威胁物种启用 0.1° 坐标与小地名脱敏
    pub fuzz_sensitive_coords: bool,
}

/// 单次行程单中的单个鸟种条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TripSpeciesItem {
    pub species_cn: String,
    pub species_sci: String,
    pub species_en: String,
    /// 目击只数；`None` 在 eBird CSV 中导出为 `X`，在记录中心中回退为 `1`
    pub count: Option<u32>,
    pub note: Option<String>,
}

/// 归一化后的行程单导出行（附带 `count_display` 以支持 eBird `X`）。
#[derive(Debug, Clone, PartialEq)]
pub struct TripExportRow {
    pub row: ExportRow,
    pub count_display: String,
    pub protocol: String,
    pub observers: u32,
    pub all_obs_reported: bool,
    pub distance_km: Option<f64>,
    pub checklist_comments: String,
}

fn parse_hm_minutes(raw: &str) -> Option<u32> {
    let mut parts = raw.trim().split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

fn resolve_trip_duration(meta: &TripChecklistMeta) -> Option<u32> {
    if let Some(d) = meta.duration_min
        && d > 0
    {
        return Some(d);
    }
    let s = meta.start_time.as_deref().and_then(parse_hm_minutes)?;
    let e = meta.end_time.as_deref().and_then(parse_hm_minutes)?;
    if e > s { Some(e - s) } else { None }
}

fn normalize_ebird_protocol(raw: &str, duration_min: Option<u32>, distance_km: Option<f64>) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "traveling" | "travelling" | "transect" => "Traveling".to_owned(),
        "stationary" => "Stationary".to_owned(),
        "incidental" => "Incidental".to_owned(),
        _ => {
            if distance_km.is_some_and(|d| d > 0.0) {
                "Traveling".to_owned()
            } else if duration_min.is_some() {
                "Stationary".to_owned()
            } else {
                "Incidental".to_owned()
            }
        }
    }
}

/// 根据单次行程元数据和已勾选物种列表构建统一行程导出行（整份行程共用日期/起止时间/时长/协议）。
pub fn build_trip_export_rows(
    meta: &TripChecklistMeta,
    items: &[TripSpeciesItem],
) -> Vec<TripExportRow> {
    let idx = species::index();
    let duration_min = resolve_trip_duration(meta);
    let protocol = normalize_ebird_protocol(&meta.protocol, duration_min, meta.distance_km);
    let observers = meta.observers.max(1);
    let base_loc = {
        let trimmed = meta.location_name.trim();
        if trimmed.is_empty() || is_camera_card_folder_name(trimmed) {
            let mut parts = Vec::new();
            if !meta.province.trim().is_empty() {
                parts.push(meta.province.trim());
            }
            if !meta.city.trim().is_empty() && meta.city.trim() != meta.province.trim() {
                parts.push(meta.city.trim());
            }
            if !meta.district.trim().is_empty() {
                parts.push(meta.district.trim());
            }
            if parts.is_empty() {
                "观鸟地点".to_owned()
            } else {
                parts.join(" ")
            }
        } else {
            trimmed.to_owned()
        }
    };
    let checklist_comments = meta
        .checklist_comments
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let raw_cn = item.species_cn.trim();
        let raw_sci = item.species_sci.trim();
        let raw_en = item.species_en.trim();
        if raw_cn.is_empty() && raw_sci.is_empty() && raw_en.is_empty() {
            continue;
        }
        let (norm_cn, norm_sci, norm_en, matched) = idx.normalize(raw_cn, raw_sci, raw_en);
        let cn = if !raw_cn.is_empty() {
            raw_cn.to_owned()
        } else if matched {
            norm_cn
        } else {
            String::new()
        };
        let sci = if !raw_sci.is_empty() {
            raw_sci.to_owned()
        } else if matched {
            norm_sci
        } else {
            String::new()
        };
        let en = if !raw_en.is_empty() {
            raw_en.to_owned()
        } else if !norm_en.is_empty() {
            norm_en
        } else {
            idx.english_name(&cn, &sci)
        };

        let is_sensitive = meta.fuzz_sensitive_coords && idx.is_sensitive(&cn, &sci, &en, None);
        let (lat, lon, location_name, city, district) = if is_sensitive {
            let fuzzed_lat = meta.lat.map(geo::fuzz_coord_01);
            let fuzzed_lon = meta.lon.map(geo::fuzz_coord_01);
            let admin = geo::parse_admin_location(
                Some(&base_loc),
                (!meta.province.trim().is_empty()).then_some(meta.province.trim()),
                (!meta.city.trim().is_empty()).then_some(meta.city.trim()),
            );
            let resolved_city = if !meta.city.trim().is_empty() {
                meta.city.trim().to_owned()
            } else {
                admin.city.clone().unwrap_or_default()
            };
            let coarsened = if !meta.province.trim().is_empty() && !resolved_city.is_empty() {
                if resolved_city == meta.province.trim() {
                    meta.province.trim().to_owned()
                } else {
                    format!("{} {}", meta.province.trim(), resolved_city)
                }
            } else if admin.has_finer_spot {
                admin.admin_label().unwrap_or_else(|| base_loc.clone())
            } else {
                base_loc.clone()
            };
            (fuzzed_lat, fuzzed_lon, coarsened, resolved_city, String::new())
        } else {
            (
                meta.lat,
                meta.lon,
                base_loc.clone(),
                meta.city.trim().to_owned(),
                meta.district.trim().to_owned(),
            )
        };

        let count_num = item.count.map(|c| c.max(1));
        let count_display = match count_num {
            Some(n) => n.to_string(),
            None => "X".to_owned(),
        };

        out.push(TripExportRow {
            row: ExportRow {
                species_cn: cn,
                species_sci: sci,
                species_en: en,
                count: count_num.unwrap_or(1),
                date: meta.date.trim().to_owned(),
                start_time: meta
                    .start_time
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                end_time: meta
                    .end_time
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                duration_min,
                lat,
                lon,
                location_name,
                province: meta.province.trim().to_owned(),
                city,
                district,
                note: item
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            },
            count_display,
            protocol: protocol.clone(),
            observers,
            all_obs_reported: meta.all_obs_reported,
            distance_km: (protocol == "Traveling").then_some(meta.distance_km).flatten(),
            checklist_comments: checklist_comments.clone(),
        });
    }
    out
}

/// 生成单次行程 eBird Record Format (Extended) 19 列 CSV（统一行程起止时间与协议，支持数量 `X`）。
pub fn format_trip_ebird_csv(
    meta: &TripChecklistMeta,
    items: &[TripSpeciesItem],
) -> Vec<u8> {
    let idx = species::index();
    let rows = build_trip_export_rows(meta, items);
    let mut out = String::new();
    for tr in &rows {
        let r = &tr.row;
        let (genus, species) = split_binomial(&r.species_sci);
        let has_scientific = !genus.is_empty() && !species.is_empty();

        let (common_name, out_genus, out_species, species_comments) = if has_scientific {
            (
                String::new(),
                genus.to_string(),
                species.to_string(),
                r.note.clone().unwrap_or_default(),
            )
        } else {
            let en_fallback = if !r.species_en.trim().is_empty() {
                r.species_en.trim().to_string()
            } else {
                idx.english_name(&r.species_cn, &r.species_sci)
            };
            if !en_fallback.is_empty() {
                let provenance = if !r.species_cn.trim().is_empty() {
                    format!(
                        "Fallback to English name (no scientific name; source: {})",
                        r.species_cn.trim()
                    )
                } else {
                    "Fallback to English name (no scientific name; source: English name)".to_string()
                };
                (
                    en_fallback,
                    String::new(),
                    String::new(),
                    append_comment(r.note.as_deref(), &provenance),
                )
            } else {
                let provenance = if !r.species_cn.trim().is_empty() {
                    format!(
                        "Missing scientific and English name (source: {})",
                        r.species_cn.trim()
                    )
                } else {
                    "Missing scientific and English name".to_string()
                };
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    append_comment(r.note.as_deref(), &provenance),
                )
            }
        };

        let state_code = geo::ebird_state_code(&r.province).unwrap_or("");
        let country_code = if !state_code.is_empty() { "CN" } else { "" };
        let dist_miles = tr
            .distance_km
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|km| format!("{:.2}", km * 0.621_371));
        let line = [
            ebird_csv_field(&common_name),
            ebird_csv_field(&out_genus),
            ebird_csv_field(&out_species),
            ebird_csv_field(&tr.count_display),
            ebird_csv_field(&species_comments),
            ebird_csv_field(&r.location_name),
            ebird_csv_field(&r.lat.map(fmt_coord).unwrap_or_default()),
            ebird_csv_field(&r.lon.map(fmt_coord).unwrap_or_default()),
            ebird_csv_field(&format_ebird_date(&r.date)),
            ebird_csv_field(r.start_time.as_deref().unwrap_or("")),
            ebird_csv_field(state_code),
            ebird_csv_field(country_code),
            ebird_csv_field(&tr.protocol),
            ebird_csv_field(&tr.observers.to_string()),
            ebird_csv_field(&r.duration_min.map(|d| d.to_string()).unwrap_or_default()),
            ebird_csv_field(if tr.all_obs_reported { "Y" } else { "N" }),
            ebird_csv_field(dist_miles.as_deref().unwrap_or("")),
            ebird_csv_field(""),
            ebird_csv_field(&tr.checklist_comments),
        ]
        .join(",");
        out.push_str(&line);
        out.push('\n');
    }
    out.into_bytes()
}

/// 生成单次行程中国观鸟记录中心 CSV（UTF-8 BOM，统一行程起止时间与省市区县）。
pub fn format_trip_birdreport_csv(
    meta: &TripChecklistMeta,
    items: &[TripSpeciesItem],
) -> Vec<u8> {
    let rows: Vec<ExportRow> = build_trip_export_rows(meta, items)
        .into_iter()
        .map(|tr| tr.row)
        .collect();
    format_birdreport_csv(&rows)
}

pub fn export_file_name(format: ExportFormat, today_ymd: &str) -> String {
    format!("观鸟记录_{}_{}.csv", format.as_str(), today_ymd)
}

fn is_plain_numeric(s: &str) -> bool {
    let rest = s.strip_prefix('-').unwrap_or(s);
    if rest.is_empty() {
        return false;
    }
    let mut dots = 0usize;
    let mut digits = 0usize;
    for b in rest.bytes() {
        if b.is_ascii_digit() {
            digits += 1;
        } else if b == b'.' {
            dots += 1;
            if dots > 1 {
                return false;
            }
        } else {
            return false;
        }
    }
    digits > 0 && !rest.starts_with('.') && !rest.ends_with('.')
}

/// eBird Record Format 专用无双引号字段清洗：
/// - 严禁出现 `"`（双引号替换为 `'`，避免 eBird 导入器报错）；
/// - 严禁出现 `,`、`\r`、`\n`（逗号转为 `;`，换行/制表符转为空格），确保每行严格 19 列；
/// - 保留防电子表格公式注入（对非纯数字且以 `= + - @` 开头的字段加前置 `'`），同时保留负经纬度。
fn ebird_csv_field(f: &str) -> String {
    let mut cleaned = String::with_capacity(f.len());
    for ch in f.chars() {
        match ch {
            '"' => cleaned.push('\''),
            ',' => cleaned.push(';'),
            '\r' | '\n' | '\t' => cleaned.push(' '),
            other => cleaned.push(other),
        }
    }
    let trimmed = cleaned.trim();
    if matches!(trimmed.as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@'))
        && !is_plain_numeric(trimmed)
    {
        format!("'{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// RFC 4180 字段转义 + 防电子表格公式注入（供中国观鸟记录中心 CSV 使用）。
fn csv_field(f: &str) -> String {
    let neutralized: std::borrow::Cow<'_, str> = if matches!(
        f.as_bytes().first(),
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r')
    ) && !is_plain_numeric(f)
    {
        std::borrow::Cow::Owned(format!("'{f}"))
    } else {
        std::borrow::Cow::Borrowed(f)
    };
    if neutralized.contains(',')
        || neutralized.contains('"')
        || neutralized.contains('\n')
        || neutralized.contains('\r')
    {
        format!("\"{}\"", neutralized.replace('"', "\"\""))
    } else {
        neutralized.into_owned()
    }
}

fn fmt_coord(v: f64) -> String {
    let mut s = format!("{:.6}", v);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".to_string();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(cn: &str, sci: &str, date: &str) -> Observation {
        Observation {
            folder: Some("/photos/nanjing".to_string()),
            rel_path: "a.jpg".to_string(),
            subject_index: Some(0),
            sci_name: sci.to_string(),
            zh_name: Some(cn.to_string()),
            observed_at: Some(date.to_string()),
            taken_at: None,
            modified_at: None,
            lat: Some(32.06),
            lng: Some(118.79),
            location_name: Some("江苏省 南京市 玄武区 紫金山".to_string()),
            notes: None,
            province: None,
            city: None,
            district: None,
        }
    }

    #[test]
    fn test_aggregate_same_species_same_day() {
        let mut a = obs("乌鸫", "Turdus merula", "2024:05:06 07:08:09");
        a.rel_path = "a.jpg".into();
        let mut b = obs("乌鸫", "Turdus merula", "2024:05:06 08:09:10");
        b.rel_path = "b.jpg".into();
        let rows = build_export_rows(&[a, b], ExportScope::All);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[0].date, "2024-05-06");
        assert_eq!(rows[0].start_time.as_deref(), Some("07:08"));
        assert_eq!(rows[0].end_time.as_deref(), Some("08:09"));
        assert_eq!(rows[0].province, "江苏省");
    }

    #[test]
    fn test_scope_filters() {
        let mut a = obs("乌鸫", "Turdus merula", "2024:05:06 07:08:09");
        a.notes = Some("待确认".into());
        let mut b = obs("麻雀", "Passer montanus", "2024:05:06 07:08:09");
        b.lat = None;
        b.lng = None;
        let all = build_export_rows(&[a.clone(), b.clone()], ExportScope::All);
        assert_eq!(all.len(), 2);
        let confirmed = build_export_rows(&[a.clone(), b.clone()], ExportScope::Confirmed);
        assert_eq!(confirmed.len(), 1);
        assert_eq!(confirmed[0].species_cn, "麻雀");
        let located = build_export_rows(&[a, b], ExportScope::Located);
        assert_eq!(located.len(), 1);
        assert_eq!(located[0].species_cn, "乌鸫");
    }

    #[test]
    fn test_ebird_csv_pure_scientific_name_and_19_columns() {
        let rows = build_export_rows(
            &[obs(
                "白头硬尾鸭",
                "Oxyura leucocephala",
                "2026:12:14 07:30:00",
            )],
            ExportScope::All,
        );
        let csv = String::from_utf8(format_ebird_csv(&rows)).unwrap();
        assert!(!csv.contains('"'), "eBird CSV 不得包含双引号");
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 1, "eBird CSV 不含表头，仅 1 行数据");
        let cols: Vec<&str> = lines[0].split(',').collect();
        assert_eq!(cols.len(), 19);
        assert_eq!(cols[0], "", "存在拉丁学名时 Common Name 必须留空");
        assert_eq!(cols[1], "Oxyura");
        assert_eq!(cols[2], "leucocephala");
        assert_eq!(cols[3], "1");
        assert_eq!(cols[8], "12/14/2026");
        assert_eq!(cols[10], "CN-32");
        assert_eq!(cols[11], "CN");
    }

    #[test]
    fn test_ebird_csv_fallback_to_english_only_when_no_scientific_name() {
        let row = ExportRow {
            species_cn: "神秘鸭".into(),
            species_sci: String::new(),
            species_en: "Mystery Duck".into(),
            count: 3,
            date: "2026-12-15".into(),
            start_time: Some("08:15".into()),
            end_time: Some("08:45".into()),
            duration_min: Some(30),
            lat: Some(32.06),
            lon: Some(118.79),
            location_name: "玄武湖, 东岸".into(),
            province: "江苏省".into(),
            city: String::new(),
            district: String::new(),
            note: Some("逆光 \"远景\"".into()),
        };
        let csv = String::from_utf8(format_ebird_csv(&[row])).unwrap();
        assert!(!csv.contains('"'), "eBird CSV 严禁双引号");
        let cols: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
        assert_eq!(cols.len(), 19, "含逗号地点与备注仍须严格保持 19 列");
        assert_eq!(cols[0], "Mystery Duck");
        assert_eq!(cols[1], "");
        assert_eq!(cols[2], "");
        assert!(cols[4].contains("Fallback to English name"));
        assert!(cols[4].contains("神秘鸭"));
        assert!(cols[4].contains("逆光"));
        assert_eq!(cols[5], "玄武湖; 东岸");
        assert_eq!(cols[12], "Stationary");
        assert_eq!(cols[14], "30");
    }

    #[test]
    fn test_ebird_csv_backfills_scientific_from_zh_name_and_keeps_common_empty() {
        let mut only_zh = obs("普通翠鸟", "", "2026:12:14 07:30:00");
        only_zh.rel_path = "kf1.jpg".into();
        let mut only_sci = obs("", "Alcedo atthis", "2026:12:14 07:45:00");
        only_sci.rel_path = "kf2.jpg".into();
        let rows = build_export_rows(&[only_zh, only_sci], ExportScope::All);
        assert_eq!(
            rows.len(),
            1,
            "同日同地同种（一条仅中文、一条仅学名）应合并"
        );
        assert_eq!(rows[0].count, 2);
        let csv = String::from_utf8(format_ebird_csv(&rows)).unwrap();
        let cols: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
        assert_eq!(cols.len(), 19);
        assert_eq!(cols[0], "", "自动补全学名后 Common Name 仍须留空");
        assert_eq!(cols[1], "Alcedo");
        assert_eq!(cols[2], "atthis");
        assert_eq!(cols[3], "2");
    }

    #[test]
    fn test_ebird_csv_no_sci_and_no_en_does_not_leak_zh_into_common_name() {
        let row = ExportRow {
            species_cn: "未知林鸟".into(),
            species_sci: String::new(),
            species_en: String::new(),
            count: 1,
            date: "2026-12-15".into(),
            start_time: None,
            end_time: None,
            duration_min: None,
            lat: None,
            lon: None,
            location_name: "紫金山".into(),
            province: String::new(),
            city: String::new(),
            district: String::new(),
            note: None,
        };
        let csv = String::from_utf8(format_ebird_csv(&[row])).unwrap();
        assert!(!csv.contains('"'));
        let cols: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
        assert_eq!(cols.len(), 19);
        assert_eq!(cols[0], "");
        assert_eq!(cols[1], "");
        assert_eq!(cols[2], "");
        assert!(cols[4].contains("未知林鸟"));
    }

    #[test]
    fn test_birdreport_csv_bom_and_header() {
        let rows = build_export_rows(
            &[obs("乌鸫", "Turdus merula", "2026:12:14 07:30:00")],
            ExportScope::All,
        );
        let bytes = format_birdreport_csv(&rows);
        assert!(bytes.starts_with(b"\xef\xbb\xbf"));
        let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
        assert!(text.starts_with(
            "观测日期,观测开始时间,观测结束时间,中文名,拉丁名,鸟种数量,省,市,区/县,观测点名称,纬度,经度,备注"
        ));
        assert!(text.contains(
            "2026-12-14,2026-12-14 07:30,2026-12-14 07:30,乌鸫,Turdus merula,1,江苏省,,,江苏省 南京市 玄武区 紫金山,32.06,118.79,"
        ));
    }

    #[test]
    fn test_parse_observed_at_variants() {
        assert_eq!(
            parse_observed_at("2024:05:06 07:08:09"),
            Some(("2024-05-06".into(), Some(7 * 60 + 8)))
        );
        assert_eq!(
            parse_observed_at("2024-05-06"),
            Some(("2024-05-06".into(), None))
        );
        assert_eq!(parse_observed_at("bad"), None);
    }

    #[test]
    fn test_export_groups_rows_by_location() {
        let mut a = obs("乌鸫", "Turdus merula", "2026:12:14 07:00:00");
        a.location_name = Some("紫金山".to_string());
        a.rel_path = "a.jpg".to_string();
        let mut b = obs("乌鸫", "Turdus merula", "2026:12:14 08:00:00");
        b.location_name = Some("玄武湖".to_string());
        b.rel_path = "b.jpg".to_string();
        let rows = build_export_rows(&[a, b], ExportScope::All);
        assert_eq!(rows.len(), 2, "同一天同一鸟种在不同地点应分组导出");
        let zijin = rows.iter().find(|r| r.location_name == "紫金山").unwrap();
        let xuanwu = rows.iter().find(|r| r.location_name == "玄武湖").unwrap();
        assert_eq!(zijin.count, 1);
        assert_eq!(xuanwu.count, 1);
        assert_eq!(zijin.start_time.as_deref(), Some("07:00"));
        assert_eq!(xuanwu.start_time.as_deref(), Some("08:00"));
    }

    #[test]
    fn test_csv_formula_injection_neutralized_and_negative_coords_preserved() {
        assert_eq!(csv_field("=cmd|' /C calc'!A0"), "'=cmd|' /C calc'!A0");
        assert_eq!(csv_field("+SUM(1,2)"), "\"'+SUM(1,2)\"");
        assert_eq!(csv_field("-1+1"), "'-1+1");
        assert_eq!(
            csv_field("@HYPERLINK(\"http://x\")"),
            "\"'@HYPERLINK(\"\"http://x\"\")\""
        );
        assert_eq!(csv_field("\t=1+1"), "'\t=1+1");
        assert_eq!(csv_field("\r=1+1"), "\"'\r=1+1\"");
        // 纯数值（含负经纬度）不得被污染
        assert_eq!(csv_field("-33.8688"), "-33.8688");
        assert_eq!(csv_field("-122.4194"), "-122.4194");
        assert_eq!(csv_field("42"), "42");

        let mut bad = obs("乌鸫", "Turdus merula", "2026:12:14 07:30:00");
        bad.lat = Some(-33.8688);
        bad.lng = Some(-122.4194);
        bad.location_name = Some("=HYPERLINK(\"http://evil\")".into());
        bad.notes = Some("+1+1".into());
        let rows = build_export_rows(&[bad], ExportScope::All);
        let csv = String::from_utf8(format_ebird_csv(&rows)).unwrap();
        assert!(!csv.contains('"'), "eBird CSV 不应包含双引号");
        assert!(!csv.contains("'-33.8688"));
        assert!(csv.contains(",-33.8688,-122.4194,"));
        assert!(csv.contains("'=HYPERLINK('http://evil')"));
        assert!(csv.contains("'+1+1"));
        assert_eq!(csv.lines().next().unwrap().split(',').count(), 19);
    }

    #[test]
    fn test_mtime_date_rejects_traversal_and_absolute_paths() {
        assert!(!is_safe_relative_path("../etc/passwd"));
        assert!(!is_safe_relative_path("/etc/passwd"));
        assert!(!is_safe_relative_path("C:secret.txt"));
        assert!(!is_safe_relative_path("C:\\secret.txt"));
        assert!(is_safe_relative_path("sub/photo.jpg"));
        assert_eq!(mtime_date("/tmp", "../../etc/passwd"), "1970-01-01");
        assert_eq!(mtime_date("/tmp", "/etc/passwd"), "1970-01-01");
    }

    #[test]
    fn test_fuzz_sensitive_coords_for_protected_and_iucn_species() {
        let mut class1 = obs("黑脸琵鹭", "Platalea minor", "2026:12:14 07:30:00");
        class1.lat = Some(32.0618);
        class1.lng = Some(118.8524);
        class1.district = Some("玄武区".into());

        let mut iucn_vu = obs("长尾鸭", "Clangula hyemalis", "2026:12:14 08:00:00");
        iucn_vu.lat = Some(39.9482);
        iucn_vu.lng = Some(116.3821);
        iucn_vu.location_name = Some("北京市海淀区翠湖国家城市湿地公园".into());

        let mut common = obs("乌鸫", "Turdus merula", "2026:12:14 08:30:00");
        common.lat = Some(32.0618);
        common.lng = Some(118.8524);
        common.district = Some("玄武区".into());

        let fuzzed = build_export_rows_with_options(
            &[class1.clone(), iucn_vu.clone(), common.clone()],
            ExportScope::All,
            true,
        );
        assert_eq!(fuzzed.len(), 3);

        let r_c1 = fuzzed.iter().find(|r| r.species_cn == "黑脸琵鹭").unwrap();
        assert_eq!(r_c1.lat, Some(32.1));
        assert_eq!(r_c1.lon, Some(118.9));
        assert_eq!(r_c1.location_name, "江苏省 南京市");
        assert_eq!(r_c1.district, "");

        let r_vu = fuzzed.iter().find(|r| r.species_cn == "长尾鸭").unwrap();
        assert_eq!(r_vu.lat, Some(39.9));
        assert_eq!(r_vu.lon, Some(116.4));
        assert_eq!(r_vu.location_name, "北京市");

        let r_common = fuzzed.iter().find(|r| r.species_cn == "乌鸫").unwrap();
        assert_eq!(r_common.lat, Some(32.0618));
        assert_eq!(r_common.lon, Some(118.8524));
        assert_eq!(r_common.location_name, "江苏省 南京市 玄武区 紫金山");
        assert_eq!(r_common.district, "玄武区");

        // 关闭脱敏时应保留精确经纬度与小地名
        let raw_rows =
            build_export_rows_with_options(&[class1, iucn_vu, common], ExportScope::All, false);
        let raw_c1 = raw_rows
            .iter()
            .find(|r| r.species_cn == "黑脸琵鹭")
            .unwrap();
        assert_eq!(raw_c1.lat, Some(32.0618));
        assert_eq!(raw_c1.lon, Some(118.8524));
        assert_eq!(raw_c1.location_name, "江苏省 南京市 玄武区 紫金山");
    }

    #[test]
    fn test_trip_checklist_unified_time_x_count_and_camera_folder_guard() {
        let meta = TripChecklistMeta {
            date: "2026-12-28".into(),
            start_time: Some("06:40".into()),
            end_time: Some("10:10".into()),
            duration_min: None,
            location_name: "100MSDCF".into(),
            province: "江西省".into(),
            city: "南昌市".into(),
            district: "新建区".into(),
            lat: Some(28.9123),
            lon: Some(116.1234),
            protocol: "Traveling".into(),
            observers: 2,
            all_obs_reported: true,
            distance_km: Some(3.2),
            checklist_comments: Some("鄱阳湖冬候鸟调查".into()),
            fuzz_sensitive_coords: true,
        };
        let items = vec![
            TripSpeciesItem {
                species_cn: "东方白鹳".into(),
                species_sci: "Ciconia boyciana".into(),
                species_en: String::new(),
                count: Some(4),
                note: None,
            },
            TripSpeciesItem {
                species_cn: "白头鹎".into(),
                species_sci: "Pycnonotus sinensis".into(),
                species_en: String::new(),
                count: None, // eBird 输出 X
                note: Some("群飞".into()),
            },
        ];

        let csv = String::from_utf8(format_trip_ebird_csv(&meta, &items)).unwrap();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 2);
        let c0: Vec<&str> = lines[0].split(',').collect();
        let c1: Vec<&str> = lines[1].split(',').collect();
        assert_eq!(c0.len(), 19);
        assert_eq!(c1.len(), 19);

        // 统一行程起止时间、时长（210 分钟）、协议、人数、完整清单标志
        assert_eq!(c0[9], "06:40");
        assert_eq!(c1[9], "06:40");
        assert_eq!(c0[12], "Traveling");
        assert_eq!(c1[12], "Traveling");
        assert_eq!(c0[13], "2");
        assert_eq!(c0[14], "210");
        assert_eq!(c1[14], "210");
        assert_eq!(c0[15], "Y");
        assert_eq!(c1[15], "Y");
        assert_eq!(c0[18], "鄱阳湖冬候鸟调查");

        // 东方白鹳为国家一级：经纬度模糊，地点降级到省市，不泄漏 100MSDCF
        assert_eq!(c0[3], "4");
        assert_eq!(c0[5], "江西省 南昌市");
        assert_eq!(c0[6], "28.9");
        assert_eq!(c0[7], "116.1");

        // 白头鹎为常见种：不出现 100MSDCF，回落省市区，count 为 X
        assert_eq!(c1[3], "X");
        assert_eq!(c1[5], "江西省 南昌市 新建区");
        assert_eq!(c1[6], "28.9123");
        assert_eq!(c1[7], "116.1234");
    }
}
