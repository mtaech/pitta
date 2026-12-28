//! 五维观鸟统计、三层核验动作、多维鸟名速查与离线 HTML 报告导出桥接。
//!
//! 暴露给 `StateApi`（详见公告板契约 #8）：
//! - 五维查询：`birding_overview` / `birding_pending` / `birding_confirmed` /
//!   `birding_species_detail` / `birding_timeline` / `birding_regions`
//! - 三层核验与记录级纠偏：`birding_decide_species` / `birding_override_record`
//! - 多维鸟名速查：`bird_lookup_search` / `bird_lookup_detail`
//! - 离线单文件 HTML 行程报告：`export_birding_html_report`

use std::collections::{HashMap, HashSet};
use std::path::Path;

use nsh_core::JsonValue;
use photo_engine::global_db::GlobalDb;
use photo_engine::species_decisions::{
    BirdingOverview, BirdingPendingList, BirdingPhotoSample, BirdingRegions, BirdingTimeline,
    ConfirmedSpeciesItem, PendingSpeciesCard, RejectedSpeciesItem, SpeciesDetail,
    canonical_species_key, current_local_year, now_iso_utc, strip_windows_verbatim_path,
};
use pitta_builtin_backends::records::species::{
    SpeciesDetail as LookupSpeciesDetail, TaxonomyScheme, default_species, get_species_detail,
    lookup_taxon_order, search_species,
};
use pitta_state::{Applied, Notice, RevisionDomain, State, StateStore};

use crate::state::cached_thumb_abs_path;

/// 为当前打开目录构建 `规范路径 -> (item_index, thumb_path)` 速查表。
struct ActiveFolderLookup {
    by_norm_path: HashMap<String, (usize, Option<String>)>,
}

impl ActiveFolderLookup {
    fn from_state(state: &State) -> Self {
        let mut by_norm_path = HashMap::with_capacity(state.items.len());
        for (idx, meta) in state.items.iter().enumerate() {
            let norm = normalize_path_cmp(&meta.primary_path);
            let thumb = cached_thumb_abs_path(state, meta)
                .map(|p| strip_windows_verbatim_path(&p));
            by_norm_path.entry(norm).or_insert((idx, thumb));
        }
        Self { by_norm_path }
    }

    fn resolve(&self, path: &str) -> (Option<usize>, Option<String>) {
        let norm = normalize_path_cmp(path);
        match self.by_norm_path.get(&norm) {
            Some((idx, thumb)) => (Some(*idx), thumb.clone()),
            None => (None, None),
        }
    }
}

fn normalize_path_cmp(raw: &str) -> String {
    let cleaned = strip_windows_verbatim_path(raw).replace('\\', "/");
    #[cfg(windows)]
    {
        cleaned.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        cleaned
    }
}

/// 将前端传入的命名体系字符串映射到 `TaxonomyScheme`。
pub fn parse_taxonomy_scheme(raw: &str) -> TaxonomyScheme {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "default" => TaxonomyScheme::Default,
        "avilist2025" | "avi_list2025" | "avi_list_2025" | "avilist" => {
            TaxonomyScheme::AviList2025
        }
        "clements" | "clements_ebird" | "ebird" => TaxonomyScheme::ClementsEbird,
        "birdlife" | "bird_life" => TaxonomyScheme::BirdLife,
        "scientific" | "scientific_only" | "latin" => TaxonomyScheme::ScientificOnly,
        other => TaxonomyScheme::parse(other),
    }
}

fn lookup_taxonomy_meta(
    name: &str,
    latin: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>, Option<f64>) {
    let key = latin.filter(|s| !s.trim().is_empty()).unwrap_or(name);
    let detail = get_species_detail(key, TaxonomyScheme::Default);
    let en = detail
        .as_ref()
        .map(|d| d.en_name.trim().to_owned())
        .filter(|s| !s.is_empty());
    let order = detail.as_ref().and_then(|d| {
        let o = if !d.order_zh.trim().is_empty() {
            d.order_zh.trim()
        } else {
            d.order_sci.trim()
        };
        (!o.is_empty()).then(|| o.to_owned())
    });
    let family = detail
        .as_ref()
        .and_then(|d| {
            let f = if !d.family_zh.trim().is_empty() {
                d.family_zh.trim()
            } else {
                d.family_sci.trim()
            };
            (!f.is_empty()).then(|| f.to_owned())
        })
        .or_else(|| crate::plugins::lookup_builtin_family(name, latin).map(str::to_owned));
    let taxon_order = lookup_taxon_order(key);
    (en, order, family, taxon_order)
}

fn lookup_en_and_family(name: &str, latin: Option<&str>) -> (Option<String>, Option<String>) {
    let (en, _order, family, _taxon_order) = lookup_taxonomy_meta(name, latin);
    (en, family)
}

fn sample_json(sample: &BirdingPhotoSample, folder: &ActiveFolderLookup) -> JsonValue {
    let clean_path = strip_windows_verbatim_path(&sample.path);
    let (item_index, thumb_path) = folder.resolve(&clean_path);
    let mut out = serde_json::Map::new();
    out.insert("photoKey".into(), JsonValue::from(sample.photo_key.as_str()));
    out.insert("path".into(), JsonValue::from(clean_path));
    out.insert(
        "thumbPath".into(),
        match thumb_path {
            Some(tp) if !tp.is_empty() => JsonValue::from(tp),
            _ => JsonValue::Null,
        },
    );
    out.insert(
        "date".into(),
        match &sample.date {
            Some(d) => JsonValue::from(d.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "place".into(),
        match &sample.place {
            Some(p) => JsonValue::from(p.as_str()),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "confidence".into(),
        match sample.confidence {
            Some(c) => JsonValue::from(c as u64),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "itemIndex".into(),
        match item_index {
            Some(i) => JsonValue::from(i as u64),
            None => JsonValue::Null,
        },
    );
    JsonValue::Object(out)
}

fn confirmed_item_json(item: &ConfirmedSpeciesItem, folder: &ActiveFolderLookup) -> JsonValue {
    let (en_name, order, family, taxon_order) =
        lookup_taxonomy_meta(&item.name, item.latin_name.as_deref());
    let mut out = serde_json::Map::new();
    out.insert("speciesKey".into(), JsonValue::from(item.species_key.as_str()));
    out.insert("name".into(), JsonValue::from(item.name.as_str()));
    out.insert(
        "latinName".into(),
        opt_str_json(item.latin_name.as_deref()),
    );
    out.insert("enName".into(), opt_str_json(en_name.as_deref()));
    out.insert("order".into(), opt_str_json(order.as_deref()));
    out.insert("family".into(), opt_str_json(family.as_deref()));
    out.insert(
        "taxonOrder".into(),
        match taxon_order {
            Some(v) => JsonValue::from(v),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "protection".into(),
        opt_str_json(item.protection.as_deref()),
    );
    out.insert("photoCount".into(), JsonValue::from(item.photo_count as u64));
    out.insert(
        "importedCount".into(),
        JsonValue::from(item.imported_count as u64),
    );
    out.insert(
        "recordCount".into(),
        JsonValue::from(item.record_count as u64),
    );
    out.insert("days".into(), JsonValue::from(item.days as u64));
    out.insert("firstDate".into(), opt_str_json(item.first_date.as_deref()));
    out.insert("lastDate".into(), opt_str_json(item.last_date.as_deref()));
    out.insert(
        "places".into(),
        JsonValue::Array(item.places.iter().map(|p| JsonValue::from(p.as_str())).collect()),
    );
    out.insert(
        "mainSample".into(),
        match &item.main_sample {
            Some(s) => sample_json(s, folder),
            None => JsonValue::Null,
        },
    );
    JsonValue::Object(out)
}

fn pending_card_json(card: &PendingSpeciesCard, folder: &ActiveFolderLookup) -> JsonValue {
    let (en_name, family) = lookup_en_and_family(&card.name, card.latin_name.as_deref());
    let main_val = card.main_sample.as_ref().map(|s| sample_json(s, folder));
    let extra_vals: Vec<JsonValue> = card
        .extra_samples
        .iter()
        .map(|s| sample_json(s, folder))
        .collect();
    let mut merged_samples = Vec::with_capacity(1 + extra_vals.len());
    if let Some(m) = &main_val {
        merged_samples.push(m.clone());
    }
    merged_samples.extend(extra_vals.iter().cloned());

    let mut out = serde_json::Map::new();
    out.insert("speciesKey".into(), JsonValue::from(card.species_key.as_str()));
    out.insert("name".into(), JsonValue::from(card.name.as_str()));
    out.insert(
        "latinName".into(),
        opt_str_json(card.latin_name.as_deref()),
    );
    out.insert("enName".into(), opt_str_json(en_name.as_deref()));
    out.insert("family".into(), opt_str_json(family.as_deref()));
    out.insert(
        "protection".into(),
        opt_str_json(card.protection.as_deref()),
    );
    out.insert("photoCount".into(), JsonValue::from(card.photo_count as u64));
    out.insert("days".into(), JsonValue::from(card.days as u64));
    out.insert("firstDate".into(), opt_str_json(card.first_date.as_deref()));
    out.insert("lastDate".into(), opt_str_json(card.last_date.as_deref()));
    out.insert(
        "confidence".into(),
        match card.confidence {
            Some(c) => JsonValue::from(c as u64),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "places".into(),
        JsonValue::Array(card.places.iter().map(|p| JsonValue::from(p.as_str())).collect()),
    );
    out.insert("mainSample".into(), main_val.unwrap_or(JsonValue::Null));
    out.insert("extraSamples".into(), JsonValue::Array(extra_vals));
    out.insert("samples".into(), JsonValue::Array(merged_samples));
    JsonValue::Object(out)
}

fn rejected_item_json(item: &RejectedSpeciesItem, folder: &ActiveFolderLookup) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("speciesKey".into(), JsonValue::from(item.species_key.as_str()));
    out.insert("name".into(), JsonValue::from(item.name.as_str()));
    out.insert(
        "latinName".into(),
        opt_str_json(item.latin_name.as_deref()),
    );
    out.insert("photoCount".into(), JsonValue::from(item.photo_count as u64));
    out.insert("firstDate".into(), opt_str_json(item.first_date.as_deref()));
    out.insert("lastDate".into(), opt_str_json(item.last_date.as_deref()));
    out.insert("rejectedAt".into(), JsonValue::from(item.rejected_at.as_str()));
    out.insert(
        "mainSample".into(),
        match &item.main_sample {
            Some(s) => sample_json(s, folder),
            None => JsonValue::Null,
        },
    );
    JsonValue::Object(out)
}

fn opt_str_json(v: Option<&str>) -> JsonValue {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => JsonValue::from(s),
        None => JsonValue::Null,
    }
}

fn error_json(msg: impl Into<String>) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(msg.into()));
    JsonValue::Object(out)
}

/// 将 `BirdingOverview` 序列化为契约 JSON。
pub fn overview_to_json(ov: &BirdingOverview, state: &State) -> JsonValue {
    let folder = ActiveFolderLookup::from_state(state);
    let mut out = serde_json::Map::new();
    out.insert(
        "confirmedSpeciesCount".into(),
        JsonValue::from(ov.confirmed_species_count as u64),
    );
    out.insert(
        "pendingSpeciesCount".into(),
        JsonValue::from(ov.pending_species_count as u64),
    );
    out.insert(
        "rejectedSpeciesCount".into(),
        JsonValue::from(ov.rejected_species_count as u64),
    );
    out.insert(
        "thisYearNewSpeciesCount".into(),
        JsonValue::from(ov.this_year_new_species_count as u64),
    );
    out.insert("currentYear".into(), JsonValue::from(ov.current_year as i64));
    out.insert("totalDays".into(), JsonValue::from(ov.total_days as u64));
    out.insert("totalPlaces".into(), JsonValue::from(ov.total_places as u64));
    out.insert("totalPhotos".into(), JsonValue::from(ov.total_photos as u64));
    out.insert(
        "protectedSpeciesCount".into(),
        JsonValue::from(ov.protected_species_count as u64),
    );
    out.insert("class1Count".into(), JsonValue::from(ov.class1_count as u64));
    out.insert("class2Count".into(), JsonValue::from(ov.class2_count as u64));
    out.insert(
        "availableYears".into(),
        JsonValue::Array(
            ov.available_years
                .iter()
                .map(|&y| JsonValue::from(y as i64))
                .collect(),
        ),
    );
    out.insert(
        "recentSpecies".into(),
        JsonValue::Array(
            ov.recent_species
                .iter()
                .map(|item| confirmed_item_json(item, &folder))
                .collect(),
        ),
    );
    JsonValue::Object(out)
}

/// 五维 1：观鸟总览。
pub fn birding_overview_json(state: &State) -> JsonValue {
    let year = current_local_year();
    match state.global_db.as_ref().and_then(|db| db.birding_overview(year).ok()) {
        Some(ov) => overview_to_json(&ov, state),
        None => overview_to_json(
            &BirdingOverview {
                confirmed_species_count: 0,
                pending_species_count: 0,
                rejected_species_count: 0,
                this_year_new_species_count: 0,
                current_year: year,
                total_days: 0,
                total_places: 0,
                total_photos: 0,
                protected_species_count: 0,
                class1_count: 0,
                class2_count: 0,
                available_years: Vec::new(),
                recent_species: Vec::new(),
            },
            state,
        ),
    }
}

/// 五维 2：待核验新鸟种卡片列表 + 已排除折叠列表。
pub fn birding_pending_json(state: &State) -> JsonValue {
    let folder = ActiveFolderLookup::from_state(state);
    let data = state
        .global_db
        .as_ref()
        .and_then(|db| db.birding_pending().ok())
        .unwrap_or(BirdingPendingList {
            pending: Vec::new(),
            rejected: Vec::new(),
        });
    let mut out = serde_json::Map::new();
    out.insert("pendingCount".into(), JsonValue::from(data.pending.len() as u64));
    out.insert(
        "rejectedCount".into(),
        JsonValue::from(data.rejected.len() as u64),
    );
    out.insert(
        "pending".into(),
        JsonValue::Array(
            data.pending
                .iter()
                .map(|c| pending_card_json(c, &folder))
                .collect(),
        ),
    );
    out.insert(
        "rejected".into(),
        JsonValue::Array(
            data.rejected
                .iter()
                .map(|r| rejected_item_json(r, &folder))
                .collect(),
        ),
    );
    JsonValue::Object(out)
}

/// 五维 3a：已确认生涯鸟种列表。
pub fn birding_confirmed_json(state: &State) -> JsonValue {
    let folder = ActiveFolderLookup::from_state(state);
    let list = state
        .global_db
        .as_ref()
        .and_then(|db| db.birding_confirmed().ok())
        .unwrap_or_default();
    let mut out = serde_json::Map::new();
    out.insert("total".into(), JsonValue::from(list.len() as u64));
    out.insert(
        "species".into(),
        JsonValue::Array(
            list.iter()
                .map(|item| confirmed_item_json(item, &folder))
                .collect(),
        ),
    );
    JsonValue::Object(out)
}

/// 将 `SpeciesDetail` 序列化为契约 JSON。
fn species_detail_to_json(detail: &SpeciesDetail, folder: &ActiveFolderLookup) -> JsonValue {
    let (en_name, family) = lookup_en_and_family(&detail.name, detail.latin_name.as_deref());
    let records: Vec<JsonValue> = detail
        .records
        .iter()
        .map(|rec| {
            let mut r = serde_json::Map::new();
            r.insert("speciesKey".into(), JsonValue::from(rec.species_key.as_str()));
            r.insert("day".into(), JsonValue::from(rec.day.as_str()));
            r.insert("place".into(), JsonValue::from(rec.place.as_str()));
            r.insert("province".into(), opt_str_json(rec.province.as_deref()));
            r.insert("country".into(), opt_str_json(rec.country.as_deref()));
            r.insert("photoCount".into(), JsonValue::from(rec.photo_count as u64));
            r.insert(
                "importedCount".into(),
                JsonValue::from(rec.imported_count as u64),
            );
            r.insert(
                "maxConfidence".into(),
                match rec.max_confidence {
                    Some(c) => JsonValue::from(c as u64),
                    None => JsonValue::Null,
                },
            );
            r.insert(
                "samples".into(),
                JsonValue::Array(rec.samples.iter().map(|s| sample_json(s, folder)).collect()),
            );
            JsonValue::Object(r)
        })
        .collect();
    let overrides: Vec<JsonValue> = detail
        .overrides
        .iter()
        .map(|ov| {
            let mut o = serde_json::Map::new();
            o.insert("speciesKey".into(), JsonValue::from(ov.species_key.as_str()));
            o.insert("day".into(), JsonValue::from(ov.day.as_str()));
            o.insert("place".into(), JsonValue::from(ov.place.as_str()));
            o.insert("action".into(), JsonValue::from(ov.action.as_str()));
            o.insert(
                "targetSpeciesKey".into(),
                opt_str_json(ov.target_species_key.as_deref()),
            );
            o.insert(
                "targetDisplay".into(),
                opt_str_json(ov.target_display.as_deref()),
            );
            o.insert("updatedAt".into(), JsonValue::from(ov.updated_at.as_str()));
            JsonValue::Object(o)
        })
        .collect();

    let mut out = serde_json::Map::new();
    out.insert("found".into(), JsonValue::from(true));
    out.insert("speciesKey".into(), JsonValue::from(detail.species_key.as_str()));
    out.insert("name".into(), JsonValue::from(detail.name.as_str()));
    out.insert(
        "latinName".into(),
        opt_str_json(detail.latin_name.as_deref()),
    );
    out.insert("enName".into(), opt_str_json(en_name.as_deref()));
    out.insert("family".into(), opt_str_json(family.as_deref()));
    out.insert(
        "protection".into(),
        opt_str_json(detail.protection.as_deref()),
    );
    out.insert("photoCount".into(), JsonValue::from(detail.photo_count as u64));
    out.insert(
        "importedCount".into(),
        JsonValue::from(detail.imported_count as u64),
    );
    out.insert("days".into(), JsonValue::from(detail.days as u64));
    out.insert("firstDate".into(), opt_str_json(detail.first_date.as_deref()));
    out.insert("lastDate".into(), opt_str_json(detail.last_date.as_deref()));
    out.insert("records".into(), JsonValue::Array(records));
    out.insert("overrides".into(), JsonValue::Array(overrides));
    JsonValue::Object(out)
}

/// 五维 3b：单物种详情（按 `(day, place)` 聚合）。
pub fn birding_species_detail_json(state: &State, species_key: &str) -> JsonValue {
    let folder = ActiveFolderLookup::from_state(state);
    if let Some(detail) = state
        .global_db
        .as_ref()
        .and_then(|db| db.birding_species_detail(species_key).ok())
        .flatten()
    {
        return species_detail_to_json(&detail, &folder);
    }
    let key = canonical_species_key(species_key, None);
    let mut out = serde_json::Map::new();
    out.insert("found".into(), JsonValue::from(false));
    out.insert("speciesKey".into(), JsonValue::from(key));
    out.insert("name".into(), JsonValue::from(species_key.trim()));
    out.insert("latinName".into(), JsonValue::Null);
    out.insert("enName".into(), JsonValue::Null);
    out.insert("family".into(), JsonValue::Null);
    out.insert("protection".into(), JsonValue::Null);
    out.insert("photoCount".into(), JsonValue::from(0u64));
    out.insert("importedCount".into(), JsonValue::from(0u64));
    out.insert("days".into(), JsonValue::from(0u64));
    out.insert("firstDate".into(), JsonValue::Null);
    out.insert("lastDate".into(), JsonValue::Null);
    out.insert("records".into(), JsonValue::Array(Vec::new()));
    out.insert("overrides".into(), JsonValue::Array(Vec::new()));
    JsonValue::Object(out)
}

/// 五维 4：时间统计（1-12 月个人新种柱状图与当月新种明细）。
pub fn birding_timeline_json(state: &State, year: i32) -> JsonValue {
    let folder = ActiveFolderLookup::from_state(state);
    let fallback_year = current_local_year();
    let req_year = (year > 0).then_some(year);
    let tl = state
        .global_db
        .as_ref()
        .and_then(|db| db.birding_timeline(req_year, fallback_year).ok())
        .unwrap_or_else(|| BirdingTimeline {
            year: req_year.unwrap_or(fallback_year),
            available_years: Vec::new(),
            year_total_new_species: 0,
            months: (1..=12)
                .map(|m| photo_engine::species_decisions::TimelineMonthBucket {
                    month: m,
                    new_species_count: 0,
                    species: Vec::new(),
                })
                .collect(),
        });

    let months: Vec<JsonValue> = tl
        .months
        .iter()
        .map(|b| {
            let species: Vec<JsonValue> = b
                .species
                .iter()
                .map(|s| {
                    let mut row = serde_json::Map::new();
                    row.insert("speciesKey".into(), JsonValue::from(s.species_key.as_str()));
                    row.insert("name".into(), JsonValue::from(s.name.as_str()));
                    row.insert("latinName".into(), opt_str_json(s.latin_name.as_deref()));
                    row.insert("protection".into(), opt_str_json(s.protection.as_deref()));
                    row.insert("firstDate".into(), JsonValue::from(s.first_date.as_str()));
                    row.insert("place".into(), opt_str_json(s.place.as_deref()));
                    row.insert("photoCount".into(), JsonValue::from(s.photo_count as u64));
                    row.insert(
                        "mainSample".into(),
                        match &s.main_sample {
                            Some(ms) => sample_json(ms, &folder),
                            None => JsonValue::Null,
                        },
                    );
                    JsonValue::Object(row)
                })
                .collect();
            let mut m = serde_json::Map::new();
            m.insert("month".into(), JsonValue::from(b.month as u64));
            m.insert(
                "newSpeciesCount".into(),
                JsonValue::from(b.new_species_count as u64),
            );
            m.insert("species".into(), JsonValue::Array(species));
            JsonValue::Object(m)
        })
        .collect();

    let mut out = serde_json::Map::new();
    out.insert("year".into(), JsonValue::from(tl.year as i64));
    out.insert(
        "availableYears".into(),
        JsonValue::Array(
            tl.available_years
                .iter()
                .map(|&y| JsonValue::from(y as i64))
                .collect(),
        ),
    );
    out.insert(
        "yearTotalNewSpecies".into(),
        JsonValue::from(tl.year_total_new_species as u64),
    );
    out.insert("months".into(), JsonValue::Array(months));
    JsonValue::Object(out)
}

/// 五维 5：地区统计（国家 -> 省份下钻与该地所见鸟种列表）。
pub fn birding_regions_json(state: &State, country: &str, province: &str) -> JsonValue {
    let folder = ActiveFolderLookup::from_state(state);
    let c_opt = (!country.trim().is_empty()).then_some(country.trim());
    let p_opt = (!province.trim().is_empty()).then_some(province.trim());
    let regions = state
        .global_db
        .as_ref()
        .and_then(|db| db.birding_regions(c_opt, p_opt).ok())
        .unwrap_or_else(|| BirdingRegions {
            countries: Vec::new(),
            selected_country: c_opt.map(str::to_owned),
            selected_province: p_opt.map(str::to_owned),
            species: Vec::new(),
        });

    let countries: Vec<JsonValue> = regions
        .countries
        .iter()
        .map(|c| {
            let provinces: Vec<JsonValue> = c
                .provinces
                .iter()
                .map(|p| {
                    let mut po = serde_json::Map::new();
                    po.insert("province".into(), JsonValue::from(p.province.as_str()));
                    po.insert("country".into(), JsonValue::from(p.country.as_str()));
                    po.insert("speciesCount".into(), JsonValue::from(p.species_count as u64));
                    po.insert("photoCount".into(), JsonValue::from(p.photo_count as u64));
                    po.insert("recordCount".into(), JsonValue::from(p.record_count as u64));
                    po.insert(
                        "places".into(),
                        JsonValue::Array(
                            p.places.iter().map(|s| JsonValue::from(s.as_str())).collect(),
                        ),
                    );
                    JsonValue::Object(po)
                })
                .collect();
            let mut co = serde_json::Map::new();
            co.insert("country".into(), JsonValue::from(c.country.as_str()));
            co.insert("speciesCount".into(), JsonValue::from(c.species_count as u64));
            co.insert("photoCount".into(), JsonValue::from(c.photo_count as u64));
            co.insert("recordCount".into(), JsonValue::from(c.record_count as u64));
            co.insert("provinces".into(), JsonValue::Array(provinces));
            JsonValue::Object(co)
        })
        .collect();

    let mut out = serde_json::Map::new();
    out.insert("countries".into(), JsonValue::Array(countries));
    out.insert(
        "selectedCountry".into(),
        opt_str_json(regions.selected_country.as_deref()),
    );
    out.insert(
        "selectedProvince".into(),
        opt_str_json(regions.selected_province.as_deref()),
    );
    out.insert(
        "species".into(),
        JsonValue::Array(
            regions
                .species
                .iter()
                .map(|s| confirmed_item_json(s, &folder))
                .collect(),
        ),
    );
    JsonValue::Object(out)
}

/// 判断一个 `TaxonMatch` 是否命中目标规范物种键 `species_key`。
fn taxon_matches_species_key(taxon: Option<&photo_domain::TaxonMatch>, target_key: &str) -> bool {
    let Some(t) = taxon else {
        return false;
    };
    let latin = (!t.latin_name.trim().is_empty()).then_some(t.latin_name.trim());
    let disp = t.display_name();
    if !disp.is_empty() && canonical_species_key(&disp, latin) == target_key {
        return true;
    }
    if !t.cn_name.trim().is_empty() && canonical_species_key(t.cn_name.trim(), None) == target_key {
        return true;
    }
    if let Some(lat) = latin
        && canonical_species_key(lat, Some(lat)) == target_key
    {
        return true;
    }
    false
}

/// 判断内存 `CaptureMeta` 是否包含匹配 `target_key` 的顶层物种或主体。
fn meta_matches_species_key(meta: &photo_domain::CaptureMeta, target_key: &str) -> bool {
    if let Some(ref name) = meta.taxon_name
        && canonical_species_key(name, None) == target_key
    {
        return true;
    }
    meta.subjects.iter().any(|s| {
        let latin = (!s.latin_name.trim().is_empty()).then_some(s.latin_name.trim());
        canonical_species_key(&s.display_name, latin) == target_key
            || canonical_species_key(&s.display_name, None) == target_key
    })
}

/// 按核验动作变换一条 `Recognition`，返回是否发生持久化变更。
fn apply_species_decision_to_recognition(
    rec: &mut photo_domain::Recognition,
    orig_key: &str,
    action: &str,
    reassign_taxon: Option<&photo_domain::TaxonMatch>,
) -> bool {
    match action {
        "accept" => {
            let mut matched = false;
            if rec.subjects.is_empty() && taxon_matches_species_key(rec.taxon.as_ref(), orig_key) {
                if let Some(taxon) = rec.taxon.clone() {
                    let bbox = rec.bbox;
                    *rec = photo_domain::Recognition::manual(taxon, bbox);
                    return true;
                }
            }
            let matching_indices: Vec<u32> = rec
                .subjects
                .iter()
                .filter(|s| taxon_matches_species_key(s.taxon.as_ref(), orig_key))
                .map(|s| s.index)
                .collect();
            for idx in matching_indices {
                if let Some(subj) = rec.subjects.iter_mut().find(|s| s.index == idx) {
                    subj.verified = true;
                    subj.failure = photo_domain::RecognitionFailureStage::None;
                    matched = true;
                }
                let _ = rec.set_subject_verified(idx, true);
            }
            if matched || taxon_matches_species_key(rec.taxon.as_ref(), orig_key) {
                rec.status = photo_domain::RecognitionStatus::Confirmed;
                rec.failure_stage = photo_domain::RecognitionFailureStage::None;
                rec.human_verified = true;
                rec.recognized_at = now_iso_utc();
                return true;
            }
            false
        }
        "reassign" => {
            let Some(new_taxon) = reassign_taxon else {
                return false;
            };
            let matching_indices: Vec<u32> = rec
                .subjects
                .iter()
                .filter(|s| taxon_matches_species_key(s.taxon.as_ref(), orig_key))
                .map(|s| s.index)
                .collect();
            if !matching_indices.is_empty() {
                for idx in matching_indices {
                    let _ = rec.set_subject_manual_taxon(idx, new_taxon.clone());
                }
                rec.human_verified = true;
                return true;
            }
            if taxon_matches_species_key(rec.taxon.as_ref(), orig_key) {
                let _ = rec.apply_manual_species(None, new_taxon.clone());
                rec.human_verified = true;
                return true;
            }
            false
        }
        "reject" => {
            // 保留底层识别候选以支持后续 unreject 撤销排除，同时置 human_verified = true 防止自动重认覆盖人工决策
            let mut matched = taxon_matches_species_key(rec.taxon.as_ref(), orig_key);
            for subj in &mut rec.subjects {
                if taxon_matches_species_key(subj.taxon.as_ref(), orig_key) {
                    subj.verified = false;
                    matched = true;
                }
            }
            if matched {
                rec.human_verified = true;
                rec.recognized_at = now_iso_utc();
                return true;
            }
            false
        }
        "unreject" => {
            let mut matched = taxon_matches_species_key(rec.taxon.as_ref(), orig_key);
            for subj in &mut rec.subjects {
                if taxon_matches_species_key(subj.taxon.as_ref(), orig_key) {
                    subj.verified = false;
                    matched = true;
                }
            }
            if matched {
                rec.human_verified = false;
                rec.recognized_at = now_iso_utc();
                return true;
            }
            false
        }
        _ => false,
    }
}

/// 从 `GlobalDb::species_index_photo_candidates` 收集归属 `orig_key` 的 `(folder, rel_path)` 列表。
fn collect_candidate_photos_for_species(db: &GlobalDb, orig_key: &str) -> HashMap<String, HashSet<String>> {
    let mut by_folder: HashMap<String, HashSet<String>> = HashMap::new();
    if orig_key.is_empty() {
        return by_folder;
    }
    if let Ok(candidates) = db.species_index_photo_candidates() {
        for cand in candidates {
            if cand
                .species_names
                .iter()
                .any(|sp| canonical_species_key(sp, None) == orig_key)
            {
                by_folder
                    .entry(cand.folder)
                    .or_default()
                    .insert(cand.rel_path);
            }
        }
    }
    by_folder
}

/// 三层核验动作入口：`accept` / `reject` / `unreject` / `reassign`。
pub fn decide_species_on(store: &StateStore, request_json: &str) -> JsonValue {
    let val: JsonValue = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return error_json(format!("核验请求不是有效 JSON: {e}")),
    };
    let Some(action) = val.get("action").and_then(JsonValue::as_str) else {
        return error_json("缺少 action 字段");
    };
    let species_raw = val
        .get("speciesKey")
        .or_else(|| val.get("species"))
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(species_key_in) = species_raw else {
        return error_json("缺少 speciesKey 字段");
    };

    let db_opt: Option<GlobalDb> = store.read(|s| s.global_db.clone());
    let Some(db) = db_opt else {
        return error_json("全局观鸟索引库不可用");
    };

    let orig_key = canonical_species_key(species_key_in, None);
    let mut affected_by_folder = collect_candidate_photos_for_species(&db, &orig_key);

    let now = now_iso_utc();
    let mut reassign_target_info: Option<(String, Option<String>, Option<photo_domain::TaxonMatch>)> =
        None;
    let mutation = match action {
        "accept" => db.accept_species(species_key_in, None, &now),
        "reject" => db.reject_species(species_key_in, None, &now),
        "unreject" => db.unreject_species(species_key_in),
        "reassign" => {
            let Some(target) = val
                .get("targetSpecies")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return error_json("reassign 操作缺少 targetSpecies");
            };
            let target_latin = val
                .get("targetLatin")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let target_key = canonical_species_key(target, target_latin);
            let (target_display, resolved_latin) =
                photo_engine::species_decisions::resolve_species_names(
                    &target_key,
                    Some(target),
                    target_latin,
                );
            let taxon = photo_domain::TaxonMatch::custom(
                &target_display,
                resolved_latin.as_deref(),
            );
            reassign_target_info = Some((target_display, resolved_latin, taxon));
            db.reassign_species_photos(species_key_in, target, target_latin, &now)
        }
        other => return error_json(format!("不支持的核验动作: {other}")),
    };

    match mutation {
        Ok(res) => {
            if action == "unreject" {
                for (folder, rels) in collect_candidate_photos_for_species(&db, &orig_key) {
                    affected_by_folder.entry(folder).or_default().extend(rels);
                }
            }

            let reassign_taxon = reassign_target_info
                .as_ref()
                .and_then(|(_, _, t)| t.clone());

            // 1. 先回写非当前打开目录的离线 FolderDb（当前打开目录统一在下方 store.apply 中复用 state.folder_db 同事务同步）
            let open_dir_norm = store.read(|s| {
                s.current_dir
                    .as_ref()
                    .map(|d| normalize_path_cmp(&d.to_string_lossy()))
            });
            for (folder, rels) in &affected_by_folder {
                let is_open_dir = open_dir_norm
                    .as_deref()
                    .is_some_and(|cur| cur == normalize_path_cmp(folder));
                if is_open_dir {
                    continue;
                }
                let folder_path = Path::new(folder);
                if !folder_path.join(".pt").join("data.db").is_file() {
                    continue;
                }
                if let Ok(fdb) = photo_engine::folder_db::FolderDb::open_in_dir(folder_path)
                    .map(|db| db.with_subdir_routing())
                {
                    for rel in rels {
                        if let Ok(Some(mut rec)) = fdb.get_recognition(rel)
                            && apply_species_decision_to_recognition(
                                &mut rec,
                                &orig_key,
                                action,
                                reassign_taxon.as_ref(),
                            )
                        {
                            let _ = fdb.upsert_recognition(rel, &rec);
                            if action == "reassign" {
                                let (folder_str, file_rel) =
                                    photo_engine::global_db::canonical_photo_key(folder_path, rel);
                                let rows =
                                    photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                                        &folder_str,
                                        &file_rel,
                                        &rec,
                                        None,
                                        None,
                                        None,
                                        None,
                                        None,
                                    );
                                let _ = db.replace_photo_rows(&folder_str, &file_rel, &rows);
                            }
                        }
                    }
                }
            }

            let status_msg = match res.action.as_str() {
                "accept" => format!("已确认鸟种（{} 张）", res.affected_photos),
                "reject" => format!("已排除鸟种（{} 张）", res.affected_photos),
                "unreject" => "已撤销排除".to_owned(),
                "reassign" => format!("已改派 {} 张照片", res.affected_photos),
                _ => "已更新核验状态".to_owned(),
            };

            // 2. 同事务同步当前已打开目录的 FolderDb::recognition、内存 state.items、筛选管线与 host_library 快照
            store.apply(|state| {
                let mut touched_current = false;
                if let Some(cur_dir) = state.current_dir.clone() {
                    let cur_norm = normalize_path_cmp(&cur_dir.to_string_lossy());
                    let mut target_rels: HashSet<String> = affected_by_folder
                        .iter()
                        .filter(|(folder, _)| normalize_path_cmp(folder) == cur_norm)
                        .flat_map(|(_, rels)| rels.iter().cloned())
                        .collect();

                    for meta in &state.items {
                        if meta_matches_species_key(meta, &orig_key) {
                            let rel = pitta_state::state::rel_path_for_capture(
                                Some(cur_dir.as_path()),
                                &meta.primary_path,
                            );
                            target_rels.insert(rel);
                        }
                    }

                    let mut updated_recs: HashMap<String, photo_domain::Recognition> =
                        HashMap::new();
                    if let Some(fdb) = state.folder_db.as_ref() {
                        for rel in &target_rels {
                            if let Ok(Some(mut rec)) = fdb.get_recognition(rel) {
                                if apply_species_decision_to_recognition(
                                    &mut rec,
                                    &orig_key,
                                    action,
                                    reassign_taxon.as_ref(),
                                ) {
                                    let _ = fdb.upsert_recognition(rel, &rec);
                                    touched_current = true;
                                }
                                updated_recs.insert(rel.replace('\\', "/"), rec);
                            } else if let Some(ref new_taxon) = reassign_taxon
                                && action == "reassign"
                            {
                                let rec = photo_domain::Recognition::manual(new_taxon.clone(), None);
                                let _ = fdb.upsert_recognition(rel, &rec);
                                updated_recs.insert(rel.replace('\\', "/"), rec);
                                touched_current = true;
                            }
                        }
                    }

                    for meta in &mut state.items {
                        let rel = pitta_state::state::rel_path_for_capture(
                            Some(cur_dir.as_path()),
                            &meta.primary_path,
                        )
                        .replace('\\', "/");
                        let in_target =
                            target_rels.contains(&rel) || meta_matches_species_key(meta, &orig_key);
                        if !in_target {
                            continue;
                        }
                        match action {
                            "accept" => {
                                if let Some(rec) = updated_recs.get(&rel) {
                                    meta.enrich_with_recognition(rec);
                                } else {
                                    for subj in &mut meta.subjects {
                                        let lat = (!subj.latin_name.trim().is_empty())
                                            .then_some(subj.latin_name.trim());
                                        if canonical_species_key(&subj.display_name, lat)
                                            == orig_key
                                            || canonical_species_key(&subj.display_name, None)
                                                == orig_key
                                        {
                                            subj.verified = true;
                                            subj.failure =
                                                photo_domain::RecognitionFailureStage::None;
                                        }
                                    }
                                    meta.recognition_status =
                                        Some(photo_domain::RecognitionStatus::Confirmed);
                                    meta.human_verified = true;
                                }
                                touched_current = true;
                            }
                            "reassign" => {
                                if let Some(rec) = updated_recs.get(&rel) {
                                    meta.enrich_with_recognition(rec);
                                    if let Some(ref gdb) = state.global_db {
                                        let (folder_str, file_rel) =
                                            photo_engine::global_db::canonical_photo_key(
                                                &cur_dir, &rel,
                                            );
                                        let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                                            &folder_str,
                                            &file_rel,
                                            rec,
                                            meta.date_taken.as_deref(),
                                            meta.gps_lat,
                                            meta.gps_lon,
                                            None,
                                            None,
                                        );
                                        let _ =
                                            gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
                                    }
                                } else if let Some((ref disp, ref lat, _)) = reassign_target_info {
                                    let latin_str = lat.clone().unwrap_or_default();
                                    meta.taxon_name = Some(disp.clone());
                                    meta.recognition_status =
                                        Some(photo_domain::RecognitionStatus::Confirmed);
                                    meta.human_verified = true;
                                    let mut updated_subj = false;
                                    for subj in &mut meta.subjects {
                                        let s_lat = (!subj.latin_name.trim().is_empty())
                                            .then_some(subj.latin_name.trim());
                                        if canonical_species_key(&subj.display_name, s_lat)
                                            == orig_key
                                            || canonical_species_key(&subj.display_name, None)
                                                == orig_key
                                        {
                                            subj.display_name = disp.clone();
                                            subj.latin_name = latin_str.clone();
                                            subj.source = photo_domain::SubjectSource::Manual;
                                            subj.verified = true;
                                            subj.failure =
                                                photo_domain::RecognitionFailureStage::None;
                                            updated_subj = true;
                                        }
                                    }
                                    if !updated_subj
                                        && let Some(first) = meta.subjects.first_mut()
                                    {
                                        first.display_name = disp.clone();
                                        first.latin_name = latin_str;
                                        first.source = photo_domain::SubjectSource::Manual;
                                        first.verified = true;
                                        first.failure =
                                            photo_domain::RecognitionFailureStage::None;
                                    }
                                }
                                touched_current = true;
                            }
                            "reject" => {
                                meta.subjects.retain(|s| {
                                    let s_lat = (!s.latin_name.trim().is_empty())
                                        .then_some(s.latin_name.trim());
                                    canonical_species_key(&s.display_name, s_lat) != orig_key
                                        && canonical_species_key(&s.display_name, None) != orig_key
                                });
                                if let Some(first) = meta.subjects.first() {
                                    let next_name = first.display_name.trim();
                                    meta.taxon_name =
                                        (!next_name.is_empty()).then(|| next_name.to_owned());
                                    if meta.taxon_name.is_none() {
                                        meta.recognition_status =
                                            Some(photo_domain::RecognitionStatus::Unrecognized);
                                    }
                                } else {
                                    meta.taxon_name = None;
                                    meta.recognition_status =
                                        Some(photo_domain::RecognitionStatus::Unrecognized);
                                }
                                meta.human_verified = true;
                                state.lifer_paths.remove(&meta.primary_path);
                                touched_current = true;
                            }
                            "unreject" => {
                                if let Some(rec) = updated_recs.get(&rel) {
                                    meta.enrich_with_recognition(rec);
                                    touched_current = true;
                                }
                            }
                            _ => {}
                        }
                    }

                    if let Some(active_sp) = state
                        .active_species_filter()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        && canonical_species_key(&active_sp, None) == orig_key
                    {
                        match action {
                            "reject" => {
                                state.set_species_filter(None);
                                touched_current = true;
                            }
                            "reassign" => {
                                if let Some((ref disp, _, _)) = reassign_target_info {
                                    state.set_species_filter(Some(disp.clone()));
                                    touched_current = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }

                state.refresh_lifer_highlights();
                state.bump_library_content_revision();
                let mut applied = Applied::domain(RevisionDomain::Library);
                applied.insert(RevisionDomain::Lifer);
                applied.insert(RevisionDomain::View);
                if touched_current {
                    state.recompute_pipeline();
                    crate::host_library::sync_snapshot_from_state(state);
                    applied.insert(RevisionDomain::Pipeline);
                } else {
                    crate::host_library::sync_snapshot_from_state(state);
                }
                state.set_status_message(status_msg.clone());
                applied.push_notice(Notice::Status { text: status_msg });
                ((), applied)
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("action".into(), JsonValue::from(res.action));
            out.insert("speciesKey".into(), JsonValue::from(res.species_key));
            out.insert(
                "affectedPhotos".into(),
                JsonValue::from(res.affected_photos as u64),
            );
            out.insert("revision".into(), JsonValue::from(store.commit_revision()));
            JsonValue::Object(out)
        }
        Err(err) => error_json(format!("写入核验决策失败: {err}")),
    }
}

/// 记录级纠偏入口：`exclude` / `reassign` / `clear`。
pub fn override_record_on(store: &StateStore, request_json: &str) -> JsonValue {
    let val: JsonValue = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return error_json(format!("记录纠偏请求不是有效 JSON: {e}")),
    };
    let Some(action) = val.get("action").and_then(JsonValue::as_str) else {
        return error_json("缺少 action 字段");
    };
    let Some(species_key_in) = val
        .get("speciesKey")
        .or_else(|| val.get("species"))
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_json("缺少 speciesKey 字段");
    };
    let day = val.get("day").and_then(JsonValue::as_str).unwrap_or("");
    let place = val.get("place").and_then(JsonValue::as_str).unwrap_or("");

    let db_opt: Option<GlobalDb> = store.read(|s| s.global_db.clone());
    let Some(db) = db_opt else {
        return error_json("全局观鸟索引库不可用");
    };
    let now = now_iso_utc();

    match action {
        "exclude" => match db.override_record_exclude(species_key_in, day, place, &now) {
            Ok(res) => {
                notify_record_override(store, format!("已排除该日该地记录（{} 张）", res.affected_photos));
                record_override_ok_json(
                    "exclude",
                    &res.species_key,
                    &res.day,
                    &res.place,
                    res.affected_photos,
                    store.commit_revision(),
                )
            }
            Err(e) => error_json(format!("排除记录失败: {e}")),
        },
        "reassign" => {
            let Some(target) = val
                .get("targetSpecies")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return error_json("reassign 操作缺少 targetSpecies");
            };
            let target_latin = val
                .get("targetLatin")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match db.override_record_reassign(species_key_in, day, place, target, target_latin, &now)
            {
                Ok(res) => {
                    notify_record_override(
                        store,
                        format!("已改派该日该地记录至 {target}（{} 张）", res.affected_photos),
                    );
                    record_override_ok_json(
                        "reassign",
                        &res.species_key,
                        &res.day,
                        &res.place,
                        res.affected_photos,
                        store.commit_revision(),
                    )
                }
                Err(e) => error_json(format!("改派记录失败: {e}")),
            }
        }
        "clear" => match db.clear_record_override(species_key_in, day, place) {
            Ok(cleared) => {
                if cleared {
                    notify_record_override(store, "已恢复该日该地观鸟记录".to_owned());
                }
                let key = canonical_species_key(species_key_in, None);
                record_override_ok_json(
                    "clear",
                    &key,
                    &photo_engine::species_decisions::normalize_day_key(day),
                    &photo_engine::species_decisions::normalize_place_key(place),
                    0,
                    store.commit_revision(),
                )
            }
            Err(e) => error_json(format!("清除记录纠偏失败: {e}")),
        },
        other => error_json(format!("不支持的记录纠偏动作: {other}")),
    }
}

fn notify_record_override(store: &StateStore, msg: String) {
    store.apply(|state| {
        state.bump_library_content_revision();
        state.set_status_message(msg.clone());
        let mut applied = Applied::domain(RevisionDomain::Library);
        applied.insert(RevisionDomain::Lifer);
        applied.insert(RevisionDomain::View);
        applied.push_notice(Notice::Status { text: msg });
        ((), applied)
    });
}

fn record_override_ok_json(
    action: &str,
    species_key: &str,
    day: &str,
    place: &str,
    affected_photos: usize,
    revision: u64,
) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("action".into(), JsonValue::from(action));
    out.insert("speciesKey".into(), JsonValue::from(species_key));
    out.insert("day".into(), JsonValue::from(day));
    out.insert("place".into(), JsonValue::from(place));
    out.insert("affectedPhotos".into(), JsonValue::from(affected_photos as u64));
    out.insert("revision".into(), JsonValue::from(revision));
    JsonValue::Object(out)
}

/// 将 `pitta_builtin_backends::records::species::SpeciesDetail` 转为契约 JSON。
fn lookup_item_json(detail: &LookupSpeciesDetail) -> JsonValue {
    let sci_display = if !detail.scheme_scientific_name.trim().is_empty() {
        detail.scheme_scientific_name.trim()
    } else {
        detail.scientific_name.trim()
    };
    let order_name = if !detail.order_zh.trim().is_empty() {
        detail.order_zh.trim()
    } else {
        detail.order_sci.trim()
    };
    let family_name = if !detail.family_zh.trim().is_empty() {
        detail.family_zh.trim()
    } else {
        detail.family_sci.trim()
    };
    let mut out = serde_json::Map::new();
    out.insert(
        "speciesKey".into(),
        JsonValue::from(detail.scientific_name.trim().to_ascii_lowercase()),
    );
    out.insert("cnName".into(), JsonValue::from(detail.zh_name.as_str()));
    out.insert("enName".into(), JsonValue::from(detail.en_name.as_str()));
    out.insert(
        "displayName".into(),
        JsonValue::from(detail.display_name.as_str()),
    );
    out.insert("scientificName".into(), JsonValue::from(sci_display));
    out.insert(
        "pinyin".into(),
        JsonValue::from(detail.pinyin_initials.as_str()),
    );
    out.insert(
        "pinyinInitials".into(),
        JsonValue::from(detail.pinyin_initials.as_str()),
    );
    out.insert(
        "ebirdCode6".into(),
        JsonValue::from(detail.ebird_code.as_deref().unwrap_or("")),
    );
    out.insert(
        "bandingCode4".into(),
        JsonValue::from(detail.alpha4_code.as_deref().unwrap_or("")),
    );
    out.insert("orderName".into(), JsonValue::from(order_name));
    out.insert("familyName".into(), JsonValue::from(family_name));
    out.insert(
        "protection".into(),
        opt_str_json(detail.cn_protection.as_deref()),
    );
    out.insert("iucn".into(), opt_str_json(detail.iucn.as_deref()));
    out.insert(
        "summary".into(),
        JsonValue::from(detail.intro.as_deref().unwrap_or("")),
    );
    JsonValue::Object(out)
}

/// 多维鸟名速查搜索入口（空查询返回按分类学顺序排列的前 `cap` 条默认鸟种，打开弹窗即可浏览点选）。
pub fn bird_lookup_search_json(query: &str, taxonomy: &str, limit: f64) -> JsonValue {
    let scheme = parse_taxonomy_scheme(taxonomy);
    let cap = if limit.is_finite() && limit > 0.0 {
        (limit.round() as usize).clamp(1, 50)
    } else {
        20
    };
    let hits = if query.trim().is_empty() {
        default_species(scheme, cap)
    } else {
        search_species(query, scheme, cap)
    };
    let items: Vec<JsonValue> = hits.iter().map(|h| lookup_item_json(&h.detail)).collect();
    let mut out = serde_json::Map::new();
    out.insert("query".into(), JsonValue::from(query));
    out.insert("taxonomy".into(), JsonValue::from(scheme.as_str()));
    out.insert("total".into(), JsonValue::from(items.len() as u64));
    out.insert("items".into(), JsonValue::Array(items));
    JsonValue::Object(out)
}

/// 单个鸟种词典详情查询入口。
pub fn bird_lookup_detail_json(species_key: &str, taxonomy: &str) -> JsonValue {
    let scheme = parse_taxonomy_scheme(taxonomy);
    let mut out = serde_json::Map::new();
    match get_species_detail(species_key, scheme) {
        Some(detail) => {
            out.insert("found".into(), JsonValue::from(true));
            out.insert("item".into(), lookup_item_json(&detail));
        }
        None => {
            out.insert("found".into(), JsonValue::from(false));
            out.insert("item".into(), JsonValue::Null);
        }
    }
    JsonValue::Object(out)
}

/// 单文件离线 HTML 观鸟行程报告导出入口（支持 `fuzzSensitive` 默认 `true` 与 `geo_overrides` 融合坐标）。
#[allow(dead_code)]
pub fn export_birding_html_report_on(store: &StateStore, request_json: &str) -> JsonValue {
    crate::geotag_records::export_birding_html_report_v2_on(
        store,
        JsonValue::from(request_json),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use super::*;
    use photo_engine::global_db::SpeciesRow;

    fn make_row(folder: &str, rel: &str, sp: &str, date: &str, prov: &str, loc: &str) -> SpeciesRow {
        SpeciesRow {
            folder: folder.to_owned(),
            rel_path: rel.to_owned(),
            subject_index: 0,
            species_name: sp.to_owned(),
            confidence: Some(92.0),
            status: "confirmed".to_owned(),
            date_taken: Some(date.to_owned()),
            updated_at: "2026-05-01T10:00:00Z".to_owned(),
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            gps_lat: None,
            gps_lon: None,
            province: Some(prov.to_owned()),
            location_name: Some(loc.to_owned()),
        }
    }

    struct TempTestDir(PathBuf);

    impl TempTestDir {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pitta-birding-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn store_with_temp_db(tag: &str) -> (TempTestDir, std::sync::Arc<StateStore>) {
        let tmp = TempTestDir::new(tag);
        let db = GlobalDb::open(tmp.path()).unwrap();
        let mut st = State::new();
        st.persist_config = false;
        st.global_db = Some(db);
        (tmp, StateStore::new(st))
    }

    #[test]
    fn test_birding_stats_five_dimensions_and_decisions_bridge() {
        let (_tmp, store) = store_with_temp_db("five-dims");
        store.read(|s| {
            let db = s.global_db.as_ref().unwrap();
            db.upsert_rows(&[
                make_row("E:/Birds", "1.jpg", "普通翠鸟", "2026-04-10", "江苏省", "玄武湖"),
                make_row("E:/Birds", "2.jpg", "普通翠鸟", "2026-04-12", "江苏省", "紫金山"),
                make_row("E:/Birds", "3.jpg", "红隼", "2026-04-10", "江苏省", "玄武湖"),
            ])
            .unwrap();
        });

        // 1. 初始总览：0 已确认，2 待核验
        let ov0 = store.read(birding_overview_json);
        assert_eq!(ov0.get("confirmedSpeciesCount").and_then(JsonValue::as_u64), Some(0));
        assert_eq!(ov0.get("pendingSpeciesCount").and_then(JsonValue::as_u64), Some(2));

        // 2. 接受普通翠鸟
        let acc = decide_species_on(&store, r#"{"action":"accept","speciesKey":"普通翠鸟"}"#);
        assert_eq!(acc.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(acc.get("affectedPhotos").and_then(JsonValue::as_u64), Some(2));

        // 3. 排除红隼再撤销
        let rej = decide_species_on(&store, r#"{"action":"reject","speciesKey":"红隼"}"#);
        assert_eq!(rej.get("ok").and_then(JsonValue::as_bool), Some(true));
        let pend1 = store.read(birding_pending_json);
        assert_eq!(pend1.get("pendingCount").and_then(JsonValue::as_u64), Some(0));
        assert_eq!(pend1.get("rejectedCount").and_then(JsonValue::as_u64), Some(1));

        let unrej = decide_species_on(&store, r#"{"action":"unreject","speciesKey":"红隼"}"#);
        assert_eq!(unrej.get("ok").and_then(JsonValue::as_bool), Some(true));
        let pend2 = store.read(birding_pending_json);
        assert_eq!(pend2.get("pendingCount").and_then(JsonValue::as_u64), Some(1));

        // 4. 详情 + 记录级排除
        let detail0 = store.read(|s| birding_species_detail_json(s, "普通翠鸟"));
        assert_eq!(detail0.get("found").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(detail0.get("records").and_then(JsonValue::as_array).unwrap().len(), 2);

        let ov_exc = override_record_on(
            &store,
            r#"{"action":"exclude","speciesKey":"普通翠鸟","day":"2026-04-12","place":"紫金山"}"#,
        );
        assert_eq!(ov_exc.get("ok").and_then(JsonValue::as_bool), Some(true));
        let detail1 = store.read(|s| birding_species_detail_json(s, "普通翠鸟"));
        assert_eq!(detail1.get("records").and_then(JsonValue::as_array).unwrap().len(), 1);

        // 5. 时间统计 + 地区下钻
        let tl = store.read(|s| birding_timeline_json(s, 2026));
        assert_eq!(tl.get("yearTotalNewSpecies").and_then(JsonValue::as_u64), Some(1));
        assert_eq!(tl.get("months").and_then(JsonValue::as_array).unwrap().len(), 12);

        let reg = store.read(|s| birding_regions_json(s, "中国", "江苏省"));
        assert_eq!(reg.get("species").and_then(JsonValue::as_array).unwrap().len(), 1);
    }

    #[test]
    fn test_bird_lookup_search_and_detail() {
        let res = bird_lookup_search_json("普通翠鸟", "default", 10.0);
        let items = res.get("items").and_then(JsonValue::as_array).unwrap();
        assert!(!items.is_empty());
        let key = items[0].get("speciesKey").and_then(JsonValue::as_str).unwrap();
        let detail = bird_lookup_detail_json(key, "avilist2025");
        assert_eq!(detail.get("found").and_then(JsonValue::as_bool), Some(true));
        assert!(detail.get("item").and_then(|i| i.get("scientificName")).is_some());
    }

    #[test]
    fn test_export_birding_html_report_bridge() {
        let (tmp, store) = store_with_temp_db("html-report");
        let img_path = tmp.path().join("kf.jpg");
        let img = image::RgbImage::from_pixel(16, 12, image::Rgb([30, 120, 180]));
        img.save_with_format(&img_path, image::ImageFormat::Jpeg).unwrap();

        store.apply(|s| {
            let mut m = photo_domain::CaptureMeta::from_capture(
                &photo_domain::Capture {
                    base_name: "kf".to_owned(),
                    source_files: vec![photo_domain::SourceFile {
                        path: img_path.clone(),
                        format: photo_domain::ImageFormat::Jpeg,
                        file_size: std::fs::metadata(&img_path).ok().map(|md| md.len()),
                    }],
                    primary_index: 0,
                },
                0,
            );
            m.taxon_name = Some("普通翠鸟".to_owned());
            m.date_taken = Some("2026-05-01".to_owned());
            s.current_dir = Some(tmp.path().to_path_buf());
            s.items = vec![m];
            s.recompute_pipeline();
            ((), Applied::none())
        });

        let out_file = tmp.path().join("trip.html");
        let req = serde_json::json!({
            "outputPath": out_file.to_string_lossy(),
            "title": "春日玄武湖观鸟",
            "scope": "current_dir",
            "maxPhotoEdge": 640
        })
        .to_string();
        let res = export_birding_html_report_on(&store, &req);
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true), "{res}");
        assert_eq!(res.get("speciesCount").and_then(JsonValue::as_u64), Some(1));
        assert!(out_file.is_file());
        let html = std::fs::read_to_string(&out_file).unwrap();
        assert!(html.contains("data:image/jpeg;base64,"));
    }

    #[test]
    fn test_decide_species_on_syncs_online_folder_db_and_state_items() {
        let (tmp, store) = store_with_temp_db("sync-online-dir");
        let dir = tmp.path().join("Birds2026");
        std::fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("1.jpg");
        let p2 = dir.join("2.jpg");
        std::fs::write(&p1, b"1").unwrap();
        std::fs::write(&p2, b"2").unwrap();

        let fdb = photo_engine::folder_db::FolderDb::open_in_dir(&dir).unwrap();
        let mk_auto_rec = |cn: &str, latin: &str| {
            let taxon = photo_domain::TaxonMatch::custom(cn, Some(latin)).unwrap();
            photo_domain::Recognition {
                status: photo_domain::RecognitionStatus::NeedsReview,
                taxon: Some(taxon.clone()),
                confidence: Some(0.61),
                bbox: Some(photo_domain::BBox::full()),
                failure_stage: photo_domain::RecognitionFailureStage::None,
                recognized_at: "2026-05-01T10:00:00Z".to_owned(),
                subjects: vec![photo_domain::SubjectRecognition {
                    index: 0,
                    bbox: photo_domain::BBox::full(),
                    taxon: Some(taxon),
                    class_index: None,
                    confidence: Some(0.61),
                    candidates: Vec::new(),
                    failure: photo_domain::RecognitionFailureStage::None,
                    source: photo_domain::SubjectSource::Auto,
                    verified: false,
                    backend: None,
                }],
                human_verified: false,
                ..Default::default()
            }
        };
        let rec1 = mk_auto_rec("普通翠鸟", "Alcedo atthis");
        let rec2 = mk_auto_rec("红隼", "Falco tinnunculus");
        fdb.upsert_recognition("1.jpg", &rec1).unwrap();
        fdb.upsert_recognition("2.jpg", &rec2).unwrap();

        let (folder_str, _) = photo_engine::global_db::canonical_photo_key(&dir, "1.jpg");
        store.apply(|s| {
            let gdb = s.global_db.as_ref().unwrap();
            gdb.upsert_rows(&[
                make_row(&folder_str, "1.jpg", "普通翠鸟", "2026-05-01", "江苏省", "玄武湖"),
                make_row(&folder_str, "2.jpg", "红隼", "2026-05-01", "江苏省", "玄武湖"),
            ])
            .unwrap();
            let mk_item = |base: &str, path: &Path, rec: &photo_domain::Recognition| {
                let mut m = photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: base.to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: path.to_path_buf(),
                            format: photo_domain::ImageFormat::Jpeg,
                            file_size: Some(1),
                        }],
                        primary_index: 0,
                    },
                    0,
                );
                m.enrich_with_recognition(rec);
                m
            };
            s.current_dir = Some(dir.clone());
            s.folder_db = Some(fdb);
            s.items = vec![mk_item("1", &p1, &rec1), mk_item("2", &p2, &rec2)];
            s.recompute_pipeline();
            ((), Applied::none())
        });

        // 1. accept 普通翠鸟（传入规范学名键验证跨名称/学名匹配）：FolderDb 与 state.items 同步置 human_verified=true & verified=true
        let acc = decide_species_on(&store, r#"{"action":"accept","speciesKey":"alcedo atthis"}"#);
        assert_eq!(acc["ok"].as_bool(), Some(true), "{acc}");
        store.read(|s| {
            assert!(s.items[0].human_verified);
            assert_eq!(
                s.items[0].recognition_status,
                Some(photo_domain::RecognitionStatus::Confirmed)
            );
            assert!(s.items[0].subjects[0].verified);
            let db_rec = s
                .folder_db
                .as_ref()
                .unwrap()
                .get_recognition("1.jpg")
                .unwrap()
                .unwrap();
            assert!(db_rec.human_verified);
            assert!(db_rec.subjects[0].verified);
        });

        // 2. reassign 红隼 -> 游隼：内存 state.items、FolderDb::recognition 与 GlobalDb 同步更新为游隼且 human_verified=true
        let reas = decide_species_on(
            &store,
            r#"{"action":"reassign","speciesKey":"falco tinnunculus","targetSpecies":"游隼","targetLatin":"Falco peregrinus"}"#,
        );
        assert_eq!(reas["ok"].as_bool(), Some(true), "{reas}");
        store.read(|s| {
            assert_eq!(s.items[1].taxon_name.as_deref(), Some("游隼"));
            assert_eq!(s.items[1].subjects[0].display_name, "游隼");
            assert!(s.items[1].human_verified);
            assert!(s.items[1].subjects[0].verified);
            let db_rec = s
                .folder_db
                .as_ref()
                .unwrap()
                .get_recognition("2.jpg")
                .unwrap()
                .unwrap();
            assert!(db_rec.human_verified);
            assert_eq!(db_rec.taxon.as_ref().unwrap().display_name(), "游隼");
        });

        // 3. reject 普通翠鸟 -> 内存网格清除旧物种但保留 FolderDb 可恢复记录；随后 unreject 完整恢复
        let rej = decide_species_on(&store, r#"{"action":"reject","speciesKey":"alcedo atthis"}"#);
        assert_eq!(rej["ok"].as_bool(), Some(true), "{rej}");
        store.read(|s| {
            assert_eq!(s.items[0].taxon_name, None, "reject 后当前目录网格不应残留已排除鸟种");
            let db_rec = s
                .folder_db
                .as_ref()
                .unwrap()
                .get_recognition("1.jpg")
                .unwrap()
                .unwrap();
            assert!(db_rec.human_verified);
        });

        let unrej =
            decide_species_on(&store, r#"{"action":"unreject","speciesKey":"alcedo atthis"}"#);
        assert_eq!(unrej["ok"].as_bool(), Some(true), "{unrej}");
        store.read(|s| {
            assert_eq!(s.items[0].taxon_name.as_deref(), Some("普通翠鸟"));
        });
    }
}
