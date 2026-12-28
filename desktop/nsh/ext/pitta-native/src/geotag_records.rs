//! 无 GPS 照片批量补位、GPX 轨迹导入与观鸟记录中心导出桥接（Contract C）。
//!
//! 暴露给 `StateApi`：
//! - `batch_assign_location`：对选中 / 无位置 / 全部照片非破坏写入 `FolderDb::set_geo_overrides_batch`（`source = "manual"`），
//!   同步内存 `State.items`、`gps_place_cache`、`GlobalDb` 与宿主图库快照，发射多域状态修订事件。
//! - `import_gpx_track`：解析 GPX 1.0/1.1 轨迹并按拍摄时间戳插值补位无 GPS 照片（`source = "gpx"`）。
//! - `export_birding_html_report`：离线 HTML 观鸟报告导出（兼容对象与 JSON 字符串双形态入参，透传 `fuzzSensitive`）。
//! - `export_records_xlsx`：中国观鸟记录中心 `.xlsx` 导出（收集当前目录与全局有效观测，含 `geo_overrides` 生效坐标）。
//! - `export_representative_media_pack`：按 `(日期, 物种)` 代表照缩图零 EXIF 打包导出。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nsh_core::JsonValue;
use photo_engine::protection::ProtectionIndex;
use photo_engine::species_decisions::{
    make_photo_path, now_iso_utc, strip_windows_verbatim_path,
};
use pitta_builtin_backends::records::export::{ExportScope, Observation as RecordObservation};
use pitta_builtin_backends::records::html_report::{
    HtmlReportObservation, HtmlReportOptions, generate_html_report_to_file,
};
use pitta_builtin_backends::records::{
    MediaPackOptions, export_birdreport_xlsx_to_file, export_representative_media_pack,
};
use pitta_state::{Applied, Notice, RevisionDomain, State, StateStore};

/// 兼容前端直接传 JS 对象（`JsonValue::Object`）或 `JSON.stringify(...)` 字符串（`JsonValue::String`）。
pub fn parse_json_param(params: JsonValue) -> Result<JsonValue, String> {
    match params {
        JsonValue::Null => Ok(JsonValue::Object(serde_json::Map::new())),
        JsonValue::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(JsonValue::Object(serde_json::Map::new()))
            } else {
                serde_json::from_str(trimmed)
                    .map_err(|e| format!("请求参数不是有效 JSON: {e}"))
            }
        }
        JsonValue::Object(map) => Ok(JsonValue::Object(map)),
        _ => Err("请求参数须为 JSON 对象或 JSON 字符串".to_owned()),
    }
}

fn error_json(msg: impl Into<String>) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(msg.into()));
    JsonValue::Object(out)
}

fn read_f64_field(val: &JsonValue, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        if let Some(v) = val.get(k) {
            if let Some(n) = v.as_f64() {
                return Some(n);
            }
            if let Some(s) = v.as_str().and_then(|s| s.trim().parse::<f64>().ok()) {
                return Some(s);
            }
        }
    }
    None
}

fn read_i64_field(val: &JsonValue, keys: &[&str]) -> Option<i64> {
    for &k in keys {
        if let Some(v) = val.get(k) {
            if let Some(n) = v.as_i64() {
                return Some(n);
            }
            if let Some(n) = v.as_f64().filter(|f| f.is_finite()) {
                return Some(n.round() as i64);
            }
            if let Some(n) = v.as_str().and_then(|s| s.trim().parse::<i64>().ok()) {
                return Some(n);
            }
        }
    }
    None
}

pub(crate) fn read_bool_field(val: &JsonValue, keys: &[&str], default: bool) -> bool {
    for &k in keys {
        if let Some(b) = val.get(k).and_then(JsonValue::as_bool) {
            return b;
        }
    }
    default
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

fn normalize_conf_01(raw: f32) -> Option<f32> {
    if !raw.is_finite() || raw < 0.0 {
        return None;
    }
    if raw > 1.0 {
        Some((raw / 100.0).clamp(0.0, 1.0))
    } else {
        Some(raw.clamp(0.0, 1.0))
    }
}

fn ymd_stamp() -> String {
    now_iso_utc()
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(8)
        .collect()
}

/// `StateApi.batchAssignLocation(params)`：
/// 入参：`{ scope?: "selected" | "missing_gps" | "all", lat: number, lng: number, locationName?: string }`
/// 返回：`{ ok: true, updated: number, lat: number, lng: number, locationName: string | null }`。
pub fn batch_assign_location_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let Some(lat) = read_f64_field(&val, &["lat", "latitude"]) else {
        return error_json("缺少有效纬度 lat");
    };
    let Some(lng) = read_f64_field(&val, &["lng", "lon", "longitude"]) else {
        return error_json("缺少有效经度 lng");
    };
    if !pitta_model::is_valid_gps_coord(lat, lng) {
        return error_json("经纬度超出合法范围（纬度 -90..90，经度 -180..180）");
    }

    let scope = match val.get("scope").and_then(JsonValue::as_str) {
        Some(raw) => match pitta_model::GeoAssignScope::parse(raw) {
            Some(s) => s,
            None => return error_json(format!("未知补位范围 scope: {raw}")),
        },
        None => pitta_model::GeoAssignScope::MissingGps,
    };
    let loc_opt = val
        .get("locationName")
        .or_else(|| val.get("location_name"))
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let loc_for_apply = loc_opt.clone();
    let apply_res: Result<usize, String> = store.apply(|state| {
        match state.batch_assign_location(scope, lat, lng, loc_for_apply.as_deref()) {
            Ok(updated) => {
                crate::host_library::sync_snapshot_from_state(state);
                let msg = match &loc_for_apply {
                    Some(loc) => format!("已为 {updated} 张照片赋位置 {loc}"),
                    None => format!("已为 {updated} 张照片赋位置 ({lat:.4}, {lng:.4})"),
                };
                state.set_status_message(msg.clone());
                let mut applied = Applied::domain(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Lifer);
                applied.insert(RevisionDomain::View);
                applied.push_notice(Notice::Status { text: msg });
                (Ok(updated), applied)
            }
            Err(err) => (Err(err), Applied::none()),
        }
    });

    match apply_res {
        Ok(updated) => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("updated".into(), JsonValue::from(updated as u64));
            out.insert("lat".into(), JsonValue::from(lat));
            out.insert("lng".into(), JsonValue::from(lng));
            out.insert(
                "locationName".into(),
                match loc_opt {
                    Some(s) => JsonValue::from(s),
                    None => JsonValue::Null,
                },
            );
            JsonValue::Object(out)
        }
        Err(err) => error_json(err),
    }
}

/// `StateApi.importGpxTrack(params)`：
/// 入参：`{ gpxPath: string, onlyMissingGps?: boolean, maxGapSecs?: number, tzOffsetMinutes?: number }`
/// 返回：`{ ok: true, trackPoints: number, matched: number, skippedExisting: number, unmatched: number }`。
pub fn import_gpx_track_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let Some(gpx_path) = val
        .get("gpxPath")
        .or_else(|| val.get("gpx_path"))
        .or_else(|| val.get("path"))
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_json("缺少 GPX 文件路径 gpxPath");
    };

    let only_missing_gps =
        read_bool_field(&val, &["onlyMissingGps", "only_missing_gps"], true);
    // 观鸟蹲守掩体/水塘常有数小时静止未打点间隔，缺省容差设为 4 小时（14400 秒）；显式传参时严格按入参执行。
    let max_gap_secs = read_i64_field(&val, &["maxGapSecs", "max_gap_secs"])
        .unwrap_or(14_400)
        .max(0);
    let tz_offset_minutes = read_i64_field(&val, &["tzOffsetMinutes", "tz_offset_minutes"])
        .unwrap_or(480)
        .clamp(-1440, 1440) as i32;

    let clean_gpx_path = strip_windows_verbatim_path(gpx_path);
    let points = match photo_engine::gpx::parse_gpx_file(Path::new(&clean_gpx_path)) {
        Ok(pts) => pts,
        Err(err) => return error_json(err),
    };
    let track_points = points.len();

    let apply_res = store.apply(|state| {
        match state.import_gpx_track_points(
            &points,
            only_missing_gps,
            max_gap_secs,
            tz_offset_minutes,
        ) {
            Ok((matched, skipped_existing, unmatched)) => {
                crate::host_library::sync_snapshot_from_state(state);
                let msg = format!(
                    "GPX 补位完成：匹配 {matched} 张，跳过已有位置 {skipped_existing} 张，未匹配 {unmatched} 张"
                );
                state.set_status_message(msg.clone());
                let mut applied = Applied::domain(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Lifer);
                applied.insert(RevisionDomain::View);
                applied.push_notice(Notice::Status { text: msg });
                (Ok((matched, skipped_existing, unmatched)), applied)
            }
            Err(err) => (Err(err), Applied::none()),
        }
    });

    match apply_res {
        Ok((matched, skipped_existing, unmatched)) => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("trackPoints".into(), JsonValue::from(track_points as u64));
            out.insert("matched".into(), JsonValue::from(matched as u64));
            out.insert(
                "skippedExisting".into(),
                JsonValue::from(skipped_existing as u64),
            );
            out.insert("unmatched".into(), JsonValue::from(unmatched as u64));
            JsonValue::Object(out)
        }
        Err(err) => error_json(err),
    }
}

/// 跨目录与内存态地理信息快照（内存当前目录 `geo_overrides` 优先覆盖 `GlobalDb`）。
struct MergedGeoLookup {
    by_norm_path: HashMap<String, (Option<f64>, Option<f64>, Option<String>, Option<String>)>,
}

impl MergedGeoLookup {
    fn from_state(state: &State) -> Self {
        let mut by_norm_path = HashMap::new();
        if let Some(db) = state.global_db.as_ref()
            && let Ok(geo_rows) = db.all_geo_photo_records()
        {
            for g in geo_rows {
                let full = make_photo_path(&g.folder, &g.rel_path);
                let norm = normalize_path_cmp(&full);
                let prov = g.province.or_else(|| {
                    photo_engine::geo::offline_province_for_coord(g.gps_lat, g.gps_lon)
                        .map(|p| p.name.to_owned())
                });
                by_norm_path.insert(norm, (Some(g.gps_lat), Some(g.gps_lon), prov, g.location_name));
            }
        }
        for meta in &state.items {
            let norm = normalize_path_cmp(&meta.primary_path);
            let coords = meta
                .gps_lat
                .zip(meta.gps_lon)
                .filter(|&(la, lo)| pitta_model::is_valid_gps_coord(la, lo));
            let loc = state.location_label_for_item(meta);
            let prov = coords.and_then(|(la, lo)| {
                let key = photo_engine::geo::cache_key(la, lo);
                state
                    .gps_place_cache
                    .get(&key)
                    .and_then(|opt| opt.as_ref())
                    .and_then(|p| p.province.clone())
                    .or_else(|| {
                        photo_engine::geo::offline_province_for_coord(la, lo)
                            .map(|p| p.name.to_owned())
                    })
            });
            if coords.is_some() || loc.is_some() {
                by_norm_path.insert(norm, (coords.map(|c| c.0), coords.map(|c| c.1), prov, loc));
            }
        }
        Self { by_norm_path }
    }

    fn get(
        &self,
        path: &str,
    ) -> Option<&(Option<f64>, Option<f64>, Option<String>, Option<String>)> {
        self.by_norm_path.get(&normalize_path_cmp(path))
    }
}

/// 收集供 HTML 离线行程报告与代表照缩图打包使用的观测列表（融合当前目录 `geo_overrides` 与 `GlobalDb`）。
pub(crate) fn collect_html_and_media_observations(
    state: &State,
    scope: &str,
) -> Vec<HtmlReportObservation> {
    let prot_idx = ProtectionIndex::global();
    let geo_lookup = MergedGeoLookup::from_state(state);
    let mut out: Vec<HtmlReportObservation> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    let append_from_global_confirmed =
        |out: &mut Vec<HtmlReportObservation>, seen_paths: &mut HashSet<String>| {
            let Some(db) = state.global_db.as_ref() else {
                return;
            };
            let Ok(confirmed) = db.birding_confirmed() else {
                return;
            };
            for sp in confirmed {
                let Ok(Some(detail)) = db.birding_species_detail(&sp.species_key) else {
                    continue;
                };
                for rec in detail.records {
                    if rec.samples.is_empty() {
                        out.push(HtmlReportObservation {
                            photo_path: None,
                            rel_path: String::new(),
                            sci_name: detail
                                .latin_name
                                .clone()
                                .unwrap_or_else(|| detail.name.clone()),
                            zh_name: Some(detail.name.clone()),
                            en_name: None,
                            observed_at: (!rec.day.is_empty()).then(|| rec.day.clone()),
                            location_name: (!rec.place.is_empty()).then(|| rec.place.clone()),
                            province: rec.province.clone(),
                            cn_protection: detail.protection.clone(),
                            count: Some(rec.imported_count.max(1) as u32),
                            ..HtmlReportObservation::default()
                        });
                    } else {
                        for sample in rec.samples {
                            let clean = strip_windows_verbatim_path(&sample.path);
                            let norm = normalize_path_cmp(&clean);
                            if !seen_paths.insert(norm) {
                                continue;
                            }
                            let rel = Path::new(&clean)
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| clean.clone());
                            let geo = geo_lookup.get(&clean);
                            let lat = geo.and_then(|g| g.0);
                            let lng = geo.and_then(|g| g.1);
                            let province = geo
                                .and_then(|g| g.2.clone())
                                .or_else(|| rec.province.clone());
                            let location_name = geo
                                .and_then(|g| g.3.clone())
                                .or_else(|| sample.place.clone())
                                .or_else(|| (!rec.place.is_empty()).then(|| rec.place.clone()));
                            out.push(HtmlReportObservation {
                                photo_path: Some(clean),
                                rel_path: rel,
                                sci_name: detail
                                    .latin_name
                                    .clone()
                                    .unwrap_or_else(|| detail.name.clone()),
                                zh_name: Some(detail.name.clone()),
                                en_name: None,
                                observed_at: sample
                                    .date
                                    .clone()
                                    .or_else(|| (!rec.day.is_empty()).then(|| rec.day.clone())),
                                location_name,
                                province,
                                lat,
                                lng,
                                cn_protection: detail.protection.clone(),
                                confidence: sample
                                    .confidence
                                    .and_then(|c| normalize_conf_01(c as f32)),
                                ..HtmlReportObservation::default()
                            });
                        }
                    }
                }
            }
        };

    if scope == "confirmed" {
        append_from_global_confirmed(&mut out, &mut seen_paths);
    }

    let selected_set: HashSet<usize> = state.selected_indices.iter().copied().collect();
    for (idx, meta) in state.items.iter().enumerate() {
        if scope == "selected" && !selected_set.contains(&idx) {
            continue;
        }
        if meta.recognition_status == Some(photo_domain::RecognitionStatus::Unrecognized) {
            continue;
        }
        if scope == "confirmed" {
            let is_confirmed = meta.recognition_status
                == Some(photo_domain::RecognitionStatus::Confirmed)
                || meta.human_verified
                || meta.subjects.iter().any(|s| s.verified);
            if !is_confirmed {
                continue;
            }
        }
        let Some(name) = meta
            .taxon_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<未识别>")
        else {
            continue;
        };
        let clean_path = strip_windows_verbatim_path(&meta.primary_path);
        let norm = normalize_path_cmp(&clean_path);
        if !seen_paths.insert(norm) {
            continue;
        }
        let latin = meta
            .subjects
            .iter()
            .map(|s| s.latin_name.trim())
            .find(|l| !l.is_empty())
            .map(str::to_owned)
            .or_else(|| prot_idx.latin_for_cn(name).map(str::to_owned))
            .unwrap_or_else(|| name.to_owned());
        let prot = prot_idx
            .lookup(Some(name), Some(&latin))
            .map(|lv| lv.label().to_owned());
        let conf = meta
            .subjects
            .iter()
            .filter_map(|s| s.confidence)
            .chain(meta.taxon_confidence)
            .filter_map(normalize_conf_01)
            .reduce(f32::max);
        let rel_path = Path::new(&clean_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| meta.base_name.clone());
        let coords = meta
            .gps_lat
            .zip(meta.gps_lon)
            .filter(|&(la, lo)| pitta_model::is_valid_gps_coord(la, lo));
        let location = state.location_label_for_item(meta);
        let province = coords.and_then(|(la, lo)| {
            photo_engine::geo::offline_province_for_coord(la, lo).map(|p| p.name.to_owned())
        });
        out.push(HtmlReportObservation {
            photo_path: Some(clean_path),
            rel_path,
            sci_name: latin,
            zh_name: Some(name.to_owned()),
            en_name: None,
            observed_at: meta.date_taken.clone(),
            captured_ms: None,
            burst_group_id: None,
            location_name: location,
            province,
            lat: coords.map(|c| c.0),
            lng: coords.map(|c| c.1),
            count: Some(1),
            is_lifer: state.lifer_paths.contains(&meta.primary_path),
            cn_protection: prot,
            confidence: conf,
            notes: None,
            ..HtmlReportObservation::default()
        });
    }

    if (scope == "all" || (scope == "current_dir" && state.items.is_empty()))
        && state.global_db.is_some()
    {
        append_from_global_confirmed(&mut out, &mut seen_paths);
    }

    out
}

/// 收集供中国观鸟记录中心 `.xlsx` 导出的有效观测列表（融合当前目录 `geo_overrides`、`gps_place_cache` 与 `GlobalDb`）。
pub(crate) fn collect_records_export_observations(
    state: &State,
    scope: ExportScope,
) -> Vec<RecordObservation> {
    let prot_idx = ProtectionIndex::global();
    let mut out: Vec<RecordObservation> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    let cur_folder_str = state
        .current_dir
        .as_ref()
        .map(|p| strip_windows_verbatim_path(&p.to_string_lossy()))
        .unwrap_or_default();
    let cur_folder_norm = (!cur_folder_str.is_empty()).then(|| normalize_path_cmp(&cur_folder_str));

    // 1. 优先收集当前打开目录内存态（携带最新 geo_overrides 与 gps_place_cache 地点细分）
    for meta in &state.items {
        if meta.recognition_status == Some(photo_domain::RecognitionStatus::Unrecognized) {
            continue;
        }
        let clean_primary = strip_windows_verbatim_path(&meta.primary_path);
        seen_paths.insert(normalize_path_cmp(&clean_primary));

        let is_confirmed = meta.recognition_status
            == Some(photo_domain::RecognitionStatus::Confirmed)
            || meta.human_verified
            || meta.subjects.iter().any(|s| s.verified);
        let needs_review =
            meta.recognition_status == Some(photo_domain::RecognitionStatus::NeedsReview)
                && !is_confirmed;
        let coords = meta
            .gps_lat
            .zip(meta.gps_lon)
            .filter(|&(la, lo)| pitta_model::is_valid_gps_coord(la, lo));
        let (province, city, district) = match coords {
            Some((la, lo)) => {
                let key = photo_engine::geo::cache_key(la, lo);
                let cached = state.gps_place_cache.get(&key).and_then(|o| o.as_ref());
                let prov = cached
                    .and_then(|p| p.province.clone())
                    .or_else(|| {
                        photo_engine::geo::offline_province_for_coord(la, lo)
                            .map(|p| p.name.to_owned())
                    });
                let c = cached.and_then(|p| p.city.clone());
                let d = cached.and_then(|p| p.district.clone());
                (prov, c, d)
            }
            None => (None, None, None),
        };
        let location_name = state.location_label_for_item(meta);
        let rel_path = pitta_state::state::rel_path_for_capture(
            state.current_dir.as_deref(),
            &meta.primary_path,
        );
        let note = if needs_review {
            Some("待确认".to_owned())
        } else {
            None
        };

        let mut pushed_subject = false;
        for s in &meta.subjects {
            let zh = s.display_name.trim();
            let sci = s.latin_name.trim();
            if (zh.is_empty() || zh == "<未识别>") && sci.is_empty() {
                continue;
            }
            let resolved_sci = if !sci.is_empty() {
                sci.to_owned()
            } else {
                prot_idx.latin_for_cn(zh).unwrap_or("").to_owned()
            };
            let subj_note = if s.verified || is_confirmed {
                None
            } else {
                note.clone()
            };
            out.push(RecordObservation {
                folder: (!cur_folder_str.is_empty()).then(|| cur_folder_str.clone()),
                rel_path: rel_path.clone(),
                subject_index: Some(s.index),
                sci_name: resolved_sci,
                zh_name: (!zh.is_empty() && zh != "<未识别>").then(|| zh.to_owned()),
                observed_at: meta.date_taken.clone(),
                taken_at: meta.date_taken.clone(),
                modified_at: None,
                lat: coords.map(|c| c.0),
                lng: coords.map(|c| c.1),
                location_name: location_name.clone(),
                notes: subj_note,
                province: province.clone(),
                city: city.clone(),
                district: district.clone(),
            });
            pushed_subject = true;
        }
        if !pushed_subject
            && let Some(taxon) = meta
                .taxon_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "<未识别>")
        {
            let sci = prot_idx.latin_for_cn(taxon).unwrap_or("").to_owned();
            out.push(RecordObservation {
                folder: (!cur_folder_str.is_empty()).then(|| cur_folder_str.clone()),
                rel_path,
                subject_index: Some(0),
                sci_name: sci,
                zh_name: Some(taxon.to_owned()),
                observed_at: meta.date_taken.clone(),
                taken_at: meta.date_taken.clone(),
                modified_at: None,
                lat: coords.map(|c| c.0),
                lng: coords.map(|c| c.1),
                location_name,
                notes: note,
                province,
                city,
                district,
            });
        }
    }

    // 2. 合并 GlobalDb 中跨文件夹的有效观鸟记录（跳过当前已打开目录，避免双份累加）
    if let Some(db) = state.global_db.as_ref() {
        let geo_lookup = MergedGeoLookup::from_state(state);
        let is_in_current_dir = |clean_path: &str, seen: &HashSet<String>| -> bool {
            let norm = normalize_path_cmp(clean_path);
            if seen.contains(&norm) {
                return true;
            }
            if let Some(ref cur) = cur_folder_norm {
                let prefix = format!("{}/", cur.trim_end_matches('/'));
                if norm.starts_with(&prefix) {
                    return true;
                }
            }
            false
        };

        if let Ok(confirmed) = db.birding_confirmed() {
            for sp in confirmed {
                let Ok(Some(detail)) = db.birding_species_detail(&sp.species_key) else {
                    continue;
                };
                let sci = detail
                    .latin_name
                    .clone()
                    .or_else(|| prot_idx.latin_for_cn(&detail.name).map(str::to_owned))
                    .unwrap_or_default();
                for rec in detail.records {
                    if rec.samples.is_empty() {
                        let count = rec.imported_count.max(1);
                        for seq in 0..count {
                            out.push(RecordObservation {
                                folder: None,
                                rel_path: format!("imported_{}_{}_{}", sp.species_key, rec.day, seq),
                                subject_index: Some(seq as u32),
                                sci_name: sci.clone(),
                                zh_name: Some(detail.name.clone()),
                                observed_at: (!rec.day.is_empty()).then(|| rec.day.clone()),
                                taken_at: None,
                                modified_at: None,
                                lat: None,
                                lng: None,
                                location_name: (!rec.place.is_empty()).then(|| rec.place.clone()),
                                notes: None,
                                province: rec.province.clone(),
                                city: None,
                                district: None,
                            });
                        }
                    } else {
                        for sample in rec.samples {
                            let clean = strip_windows_verbatim_path(&sample.path);
                            if is_in_current_dir(&clean, &seen_paths) {
                                continue;
                            }
                            seen_paths.insert(normalize_path_cmp(&clean));
                            let p = Path::new(&clean);
                            let folder = p.parent().map(|d| d.to_string_lossy().to_string());
                            let rel = p
                                .file_name()
                                .map(|f| f.to_string_lossy().to_string())
                                .unwrap_or_else(|| clean.clone());
                            let geo = geo_lookup.get(&clean);
                            let lat = geo.and_then(|g| g.0);
                            let lng = geo.and_then(|g| g.1);
                            let province = geo
                                .and_then(|g| g.2.clone())
                                .or_else(|| rec.province.clone());
                            let location_name = geo
                                .and_then(|g| g.3.clone())
                                .or_else(|| sample.place.clone())
                                .or_else(|| (!rec.place.is_empty()).then(|| rec.place.clone()));
                            out.push(RecordObservation {
                                folder,
                                rel_path: rel,
                                subject_index: Some(0),
                                sci_name: sci.clone(),
                                zh_name: Some(detail.name.clone()),
                                observed_at: sample
                                    .date
                                    .clone()
                                    .or_else(|| (!rec.day.is_empty()).then(|| rec.day.clone())),
                                taken_at: None,
                                modified_at: None,
                                lat,
                                lng,
                                location_name,
                                notes: None,
                                province,
                                city: None,
                                district: None,
                            });
                        }
                    }
                }
            }
        }

        if scope != ExportScope::Confirmed
            && let Ok(pending_list) = db.birding_pending()
        {
            for card in pending_list.pending {
                let sci = card
                    .latin_name
                    .clone()
                    .or_else(|| prot_idx.latin_for_cn(&card.name).map(str::to_owned))
                    .unwrap_or_default();
                let all_samples = card
                    .main_sample
                    .iter()
                    .chain(card.extra_samples.iter());
                for sample in all_samples {
                    let clean = strip_windows_verbatim_path(&sample.path);
                    if is_in_current_dir(&clean, &seen_paths) {
                        continue;
                    }
                    seen_paths.insert(normalize_path_cmp(&clean));
                    let p = Path::new(&clean);
                    let folder = p.parent().map(|d| d.to_string_lossy().to_string());
                    let rel = p
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                        .unwrap_or_else(|| clean.clone());
                    let geo = geo_lookup.get(&clean);
                    let lat = geo.and_then(|g| g.0);
                    let lng = geo.and_then(|g| g.1);
                    let province = geo.and_then(|g| g.2.clone());
                    let location_name = geo
                        .and_then(|g| g.3.clone())
                        .or_else(|| sample.place.clone());
                    out.push(RecordObservation {
                        folder,
                        rel_path: rel,
                        subject_index: Some(0),
                        sci_name: sci.clone(),
                        zh_name: Some(card.name.clone()),
                        observed_at: sample.date.clone(),
                        taken_at: None,
                        modified_at: None,
                        lat,
                        lng,
                        location_name,
                        notes: Some("待确认".to_owned()),
                        province,
                        city: None,
                        district: None,
                    });
                }
            }
        }
    }

    out
}

/// `StateApi.exportBirdingHtmlReport(params)`（兼容对象与 JSON 字符串双形态入参，透传 `fuzzSensitive`）。
pub fn export_birding_html_report_v2_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let scope = val
        .get("scope")
        .and_then(JsonValue::as_str)
        .unwrap_or("current_dir");
    let title = val
        .get("title")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let max_edge = read_i64_field(&val, &["maxPhotoEdge", "max_photo_edge", "maxImageEdge"])
        .map(|v| (v.max(320) as u32).clamp(320, 2048))
        .unwrap_or(960);
    let scheme = crate::birding_stats::parse_taxonomy_scheme(
        val.get("taxonomy")
            .and_then(JsonValue::as_str)
            .unwrap_or("default"),
    );
    let fuzz_sensitive = read_bool_field(
        &val,
        &[
            "fuzzSensitive",
            "fuzz_sensitive",
            "fuzzSensitiveCoords",
            "fuzz_sensitive_coords",
        ],
        true,
    );

    let (observations, default_dir) = store.read(|state| {
        let obs = collect_html_and_media_observations(state, scope);
        let dir = state.current_dir.clone().unwrap_or_else(std::env::temp_dir);
        (obs, dir)
    });

    if observations.is_empty() {
        return error_json("没有可导出的观鸟记录");
    }

    let output_path: PathBuf = match val
        .get("outputPath")
        .or_else(|| val.get("output_path"))
        .or_else(|| val.get("destPath"))
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PathBuf::from(strip_windows_verbatim_path(p)),
        None => default_dir.join(format!("pitta-birding-report-{}.html", ymd_stamp())),
    };

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    let mut options = HtmlReportOptions::default();
    options.title = title;
    options.scheme = scheme;
    options.max_image_edge = max_edge;
    options.fuzz_sensitive_coords = fuzz_sensitive;

    match generate_html_report_to_file(&observations, &options, &output_path) {
        Ok(summary) => {
            let bytes = std::fs::metadata(&output_path).map(|m| m.len()).unwrap_or(0);
            let clean_path = strip_windows_verbatim_path(&output_path.to_string_lossy());
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("path".into(), JsonValue::from(clean_path));
            out.insert(
                "speciesCount".into(),
                JsonValue::from(summary.species_count as u64),
            );
            out.insert(
                "photoCount".into(),
                JsonValue::from(summary.embedded_photo_count as u64),
            );
            out.insert("bytes".into(), JsonValue::from(bytes));
            out.insert("fuzzSensitive".into(), JsonValue::from(fuzz_sensitive));
            JsonValue::Object(out)
        }
        Err(err) => error_json(format!("导出离线 HTML 报告失败: {err}")),
    }
}

/// 解析 `exportRecordsXlsx` 的目标文件路径（兼容省略时回落到当前目录默认文件名，传已存在目录时自动拼文件名）。
pub(crate) fn resolve_xlsx_dest_path(
    val: &JsonValue,
    default_dir: &Path,
) -> Result<PathBuf, String> {
    let raw_field = val
        .get("destPath")
        .or_else(|| val.get("dest_path"))
        .or_else(|| val.get("outputPath"))
        .or_else(|| val.get("path"));
    match raw_field {
        Some(JsonValue::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("缺少导出文件路径 destPath".to_owned());
            }
            let p = PathBuf::from(strip_windows_verbatim_path(trimmed));
            if p.is_dir() {
                Ok(p.join(format!("pitta-birdreport-{}.xlsx", ymd_stamp())))
            } else {
                Ok(p)
            }
        }
        None | Some(JsonValue::Null) => {
            Ok(default_dir.join(format!("pitta-birdreport-{}.xlsx", ymd_stamp())))
        }
        _ => Err("destPath 须为字符串路径".to_owned()),
    }
}

/// 解析 `exportRepresentativeMediaPack` 的目标目录路径。
pub(crate) fn resolve_media_pack_dest_dir(
    val: &JsonValue,
    default_dir: &Path,
) -> Result<PathBuf, String> {
    let raw_field = val
        .get("destDir")
        .or_else(|| val.get("dest_dir"))
        .or_else(|| val.get("outputDir"));
    match raw_field {
        Some(JsonValue::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("缺少导出目录路径 destDir".to_owned());
            }
            Ok(PathBuf::from(strip_windows_verbatim_path(trimmed)))
        }
        None | Some(JsonValue::Null) => {
            Ok(default_dir.join(format!("pitta-media-pack-{}", ymd_stamp())))
        }
        _ => Err("destDir 须为字符串路径".to_owned()),
    }
}

/// `StateApi.exportRecordsXlsx(params)`：
/// 入参：`{ destPath: string, scope?: "all" | "confirmed" | "located", fuzzSensitive?: boolean }`
/// 返回：`{ ok: true, destPath: string, rows: number }`。
pub fn export_records_xlsx_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let scope = val
        .get("scope")
        .and_then(JsonValue::as_str)
        .map(ExportScope::parse)
        .unwrap_or(ExportScope::All);
    let fuzz_sensitive = read_bool_field(
        &val,
        &[
            "fuzzSensitive",
            "fuzz_sensitive",
            "fuzzSensitiveCoords",
            "fuzz_sensitive_coords",
        ],
        true,
    );

    let (observations, default_dir) = store.read(|state| {
        let obs = collect_records_export_observations(state, scope);
        let dir = state.current_dir.clone().unwrap_or_else(std::env::temp_dir);
        (obs, dir)
    });

    if observations.is_empty() {
        return error_json("没有可导出的观鸟记录");
    }

    let dest_path = match resolve_xlsx_dest_path(&val, &default_dir) {
        Ok(p) => p,
        Err(e) => return error_json(e),
    };
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    match export_birdreport_xlsx_to_file(&observations, scope, fuzz_sensitive, &dest_path) {
        Ok(rows) => {
            let clean_dest = strip_windows_verbatim_path(&dest_path.to_string_lossy());
            let msg = format!("已导出记录中心 XLSX（{rows} 条记录）");
            store.apply(|state| {
                state.set_status_message(msg.clone());
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.push_notice(Notice::Status { text: msg });
                ((), applied)
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("destPath".into(), JsonValue::from(clean_dest));
            out.insert("rows".into(), JsonValue::from(rows as u64));
            JsonValue::Object(out)
        }
        Err(err) => error_json(format!("导出记录中心 XLSX 失败: {err}")),
    }
}

/// `StateApi.exportRepresentativeMediaPack(params)`：
/// 入参：`{ destDir: string, maxImageEdge?: number, jpegQuality?: number, fuzzSensitive?: boolean }`
/// 返回：`{ ok: true, destDir: string, exportedFiles: number, speciesCount: number }`。
pub fn export_representative_media_pack_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let scope = val
        .get("scope")
        .and_then(JsonValue::as_str)
        .unwrap_or("all");
    let max_image_edge = read_i64_field(&val, &["maxImageEdge", "max_image_edge", "maxPhotoEdge"])
        .map(|v| (v.max(240) as u32).clamp(240, 4096))
        .unwrap_or(1600);
    let jpeg_quality = read_i64_field(&val, &["jpegQuality", "jpeg_quality", "quality"])
        .map(|v| v.clamp(1, 100) as u8)
        .unwrap_or(85);
    let fuzz_sensitive = read_bool_field(
        &val,
        &[
            "fuzzSensitive",
            "fuzz_sensitive",
            "fuzzSensitiveCoords",
            "fuzz_sensitive_coords",
        ],
        true,
    );

    let (observations, default_dir) = store.read(|state| {
        let obs = collect_html_and_media_observations(state, scope);
        let dir = state.current_dir.clone().unwrap_or_else(std::env::temp_dir);
        (obs, dir)
    });

    if observations.is_empty() {
        return error_json("没有可打包的代表照观测记录");
    }

    let dest_dir = match resolve_media_pack_dest_dir(&val, &default_dir) {
        Ok(d) => d,
        Err(e) => return error_json(e),
    };

    let opts = MediaPackOptions {
        max_image_edge,
        jpeg_quality,
        fuzz_sensitive_coords: fuzz_sensitive,
    };

    match export_representative_media_pack(&observations, &opts, &dest_dir) {
        Ok(summary) => {
            let clean_dir = strip_windows_verbatim_path(&summary.dest_dir);
            let msg = format!(
                "已打包代表照 {} 张（共 {} 种）",
                summary.exported_files, summary.species_count
            );
            store.apply(|state| {
                state.set_status_message(msg.clone());
                let mut applied = Applied::domain(RevisionDomain::View);
                applied.push_notice(Notice::Status { text: msg });
                ((), applied)
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("destDir".into(), JsonValue::from(clean_dir));
            out.insert(
                "exportedFiles".into(),
                JsonValue::from(summary.exported_files as u64),
            );
            out.insert(
                "speciesCount".into(),
                JsonValue::from(summary.species_count as u64),
            );
            JsonValue::Object(out)
        }
        Err(err) => error_json(format!("打包代表照失败: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_engine::folder_db::FolderDb;
    use photo_engine::global_db::GlobalDb;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pitta-native-geotag-{tag}-{}-{n}",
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

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_isolated_store(dir: &Path, gdb_dir: &Path) -> std::sync::Arc<StateStore> {
        let gdb = GlobalDb::open(gdb_dir).unwrap();
        let fdb = FolderDb::open_in_dir(dir).unwrap().with_subdir_routing();
        let mut st = State::with_config(
            photo_config::AppConfig::default(),
            Some(gdb),
            0,
            pitta_state::PluginsDialogState::default(),
        );
        st.persist_config = false;
        st.config_path_override = Some(gdb_dir.join("config.toml"));
        st.current_dir = Some(dir.to_path_buf());
        st.folder_db = Some(fdb);
        StateStore::new(st)
    }

    fn write_test_jpeg(path: &Path, rgb: [u8; 3]) {
        let img = image::RgbImage::from_pixel(32, 24, image::Rgb(rgb));
        img.save_with_format(path, image::ImageFormat::Jpeg)
            .unwrap();
    }

    fn inject_fake_exif_app1(jpeg_bytes: &[u8]) -> Vec<u8> {
        assert!(jpeg_bytes.starts_with(&[0xFF, 0xD8]));
        let payload = b"Exif\0\0FAKE_GPS_SECRET_32.0603_118.7969";
        let seg_len = (payload.len() + 2) as u16;
        let mut out = Vec::with_capacity(jpeg_bytes.len() + payload.len() + 4);
        out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(&jpeg_bytes[2..]);
        out
    }

    #[test]
    fn test_batch_assign_location_and_gpx_import_and_scan_fusion() {
        let _snap_guard = crate::host_library::test_snapshot_lock();
        let tmp = TempDirGuard::new("batch-gpx");
        let photo_dir = tmp.path().join("photos");
        let gdb_dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&photo_dir).unwrap();
        std::fs::create_dir_all(&gdb_dir).unwrap();

        let p0 = photo_dir.join("a_gpx.jpg");
        let p1 = photo_dir.join("b_has_gps.jpg");
        let p2 = photo_dir.join("c_manual.jpg");
        write_test_jpeg(&p0, [40, 100, 180]);
        write_test_jpeg(&p1, [60, 140, 90]);
        write_test_jpeg(&p2, [180, 90, 50]);

        let store = make_isolated_store(&photo_dir, &gdb_dir);
        store.apply(|s| {
            let mk = |base: &str, path: &Path, idx: usize| {
                photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: base.to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: path.to_path_buf(),
                            format: photo_domain::ImageFormat::Jpeg,
                            file_size: std::fs::metadata(path).ok().map(|m| m.len()),
                        }],
                        primary_index: 0,
                    },
                    idx,
                )
            };
            let mut m0 = mk("a_gpx", &p0, 0);
            m0.date_taken = Some("2026:05:01 08:15:00".to_owned());
            m0.taxon_name = Some("普通翠鸟".to_owned());
            m0.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);

            let mut m1 = mk("b_has_gps", &p1, 1);
            m1.date_taken = Some("2026:05:01 08:15:00".to_owned());
            m1.gps_lat = Some(31.2304);
            m1.gps_lon = Some(121.4737);

            let mut m2 = mk("c_manual", &p2, 2);
            m2.date_taken = Some("2026:05:01 14:00:00".to_owned());
            m2.taxon_name = Some("仙八色鸫".to_owned());
            m2.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);

            s.items = vec![m0, m1, m2];
            s.select_single(2);
            s.recompute_pipeline();
            ((), Applied::none())
        });

        // 1. GPX 轨迹导入（传对象形态 JsonValue）：m0 命中插值，m1 已有 GPS 跳过，m2 超时未命中
        let gpx_file = tmp.path().join("track.gpx");
        std::fs::write(
            &gpx_file,
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <gpx version="1.1"><trk><trkseg>
              <trkpt lat="32.0000" lon="118.7000"><ele>15</ele><time>2026-05-01T00:00:00Z</time></trkpt>
              <trkpt lat="32.1000" lon="118.8000"><ele>35</ele><time>2026-05-01T00:30:00Z</time></trkpt>
            </trkseg></trk></gpx>"#,
        )
        .unwrap();

        let gpx_res = import_gpx_track_on(
            &store,
            serde_json::json!({
                "gpxPath": gpx_file.to_string_lossy(),
                "onlyMissingGps": true,
                "maxGapSecs": 1800,
                "tzOffsetMinutes": 480
            }),
        );
        assert_eq!(gpx_res["ok"].as_bool(), Some(true), "{gpx_res}");
        assert_eq!(gpx_res["trackPoints"].as_u64(), Some(2));
        assert_eq!(gpx_res["matched"].as_u64(), Some(1));
        assert_eq!(gpx_res["skippedExisting"].as_u64(), Some(1));
        assert_eq!(gpx_res["unmatched"].as_u64(), Some(1));

        // 2. 批量赋位置（传 JSON 字符串形态 JsonValue，补剩余 missing_gps 的 m2）
        let assign_res = batch_assign_location_on(
            &store,
            JsonValue::from(
                serde_json::json!({
                    "scope": "missing_gps",
                    "lat": 32.0603,
                    "lng": 118.7969,
                    "locationName": "南京紫金山林区"
                })
                .to_string(),
            ),
        );
        assert_eq!(assign_res["ok"].as_bool(), Some(true), "{assign_res}");
        assert_eq!(assign_res["updated"].as_u64(), Some(1));
        assert_eq!(assign_res["lat"].as_f64(), Some(32.0603));
        assert_eq!(assign_res["lng"].as_f64(), Some(118.7969));
        assert_eq!(
            assign_res["locationName"].as_str(),
            Some("南京紫金山林区")
        );

        // 3. 验证 items_json、selection_info_json、footprint_json 与 FolderDb 持久化全部生效
        store.read(|s| {
            let fp = crate::state::footprint_json(s);
            assert_eq!(fp["total"].as_u64(), Some(3));
            assert_eq!(fp["missingGpsCount"].as_u64(), Some(0));

            let page = crate::state::items_json(s, 0, 10);
            let items = page["items"].as_array().unwrap();
            assert_eq!(items[0]["hasGps"].as_bool(), Some(true));
            assert_eq!(items[2]["hasGps"].as_bool(), Some(true));
            assert_eq!(
                items[2]["locationName"].as_str(),
                Some("南京紫金山林区")
            );

            let sel = crate::state::selection_info_json(s);
            assert_eq!(sel["hasGps"].as_bool(), Some(true));
            assert_eq!(sel["gpsLat"].as_f64(), Some(32.0603));
            assert_eq!(sel["locationName"].as_str(), Some("南京紫金山林区"));

            let ov_map = s.folder_db.as_ref().unwrap().get_geo_overrides().unwrap();
            assert_eq!(ov_map.get("a_gpx.jpg").unwrap().source, "gpx");
            assert_eq!(ov_map.get("c_manual.jpg").unwrap().source, "manual");
            assert_eq!(
                ov_map.get("c_manual.jpg").unwrap().location_name.as_deref(),
                Some("南京紫金山林区")
            );
        });

        // 4. 模拟重新扫描目录：ScanOutput::apply + sync_geo_overrides_from_folder_db 自动恢复全部补位坐标（a_gpx 与 c_manual 共 2 张覆写恢复）
        let scan_out = pitta_tasks::scan::scan_directory_cancellable(
            &pitta_tasks::scan::ScanRequest::new(&photo_dir),
            None,
            None,
        )
        .unwrap();
        store.apply(|s| {
            let ap = scan_out.apply(s);
            s.sync_geo_overrides_from_folder_db();
            ((), ap)
        });
        store.read(|s| {
            assert_eq!(crate::state::footprint_json(s)["total"].as_u64(), Some(2));
            let a_item = s.items.iter().find(|m| m.base_name == "a_gpx").unwrap();
            assert!((a_item.gps_lat.unwrap() - 32.05).abs() < 1e-6);
            let c_item = s
                .items
                .iter()
                .find(|m| m.base_name == "c_manual")
                .unwrap();
            assert_eq!(c_item.gps_lat, Some(32.0603));
            assert_eq!(
                s.location_label_for_item(c_item).as_deref(),
                Some("南京紫金山林区")
            );
        });
    }

    #[test]
    fn test_records_xlsx_media_pack_and_html_report_fuzz_bridge() {
        let _snap_guard = crate::host_library::test_snapshot_lock();
        let tmp = TempDirGuard::new("records-pack-html");
        let photo_dir = tmp.path().join("photos");
        let gdb_dir = tmp.path().join("cfg");
        std::fs::create_dir_all(&photo_dir).unwrap();
        std::fs::create_dir_all(&gdb_dir).unwrap();

        // 构造带伪造 EXIF APP1 段的敏感种照片（仙八色鸫：国家二级重点保护 + IUCN VU）连拍两张，以及普通翠鸟一张
        let p_pitta_low = photo_dir.join("pitta_1.jpg");
        let p_pitta_high = photo_dir.join("pitta_2.jpg");
        let p_kf = photo_dir.join("kingfisher.jpg");
        write_test_jpeg(&p_pitta_low, [200, 80, 60]);
        write_test_jpeg(&p_pitta_high, [220, 90, 70]);
        let raw_jpeg = std::fs::read(&p_pitta_high).unwrap();
        std::fs::write(&p_pitta_high, inject_fake_exif_app1(&raw_jpeg)).unwrap();
        write_test_jpeg(&p_kf, [30, 140, 210]);

        let store = make_isolated_store(&photo_dir, &gdb_dir);
        store.apply(|s| {
            let mk_item = |base: &str,
                           path: &Path,
                           idx: usize,
                           cn: &str,
                           latin: &str,
                           conf: f32| {
                let mut m = photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: base.to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: path.to_path_buf(),
                            format: photo_domain::ImageFormat::Jpeg,
                            file_size: std::fs::metadata(path).ok().map(|md| md.len()),
                        }],
                        primary_index: 0,
                    },
                    idx,
                );
                m.date_taken = Some("2026-05-02 07:30:00".to_owned());
                m.taxon_name = Some(cn.to_owned());
                m.taxon_confidence = Some(conf);
                m.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);
                m.human_verified = true;
                m.subjects = vec![photo_domain::SubjectSummary {
                    index: 0,
                    display_name: cn.to_owned(),
                    latin_name: latin.to_owned(),
                    confidence: Some(conf),
                    verified: true,
                    ..photo_domain::SubjectSummary::default()
                }];
                m
            };
            s.items = vec![
                mk_item("pitta_1", &p_pitta_low, 0, "仙八色鸫", "Pitta nympha", 72.0),
                mk_item("pitta_2", &p_pitta_high, 1, "仙八色鸫", "Pitta nympha", 96.0),
                mk_item("kingfisher", &p_kf, 2, "普通翠鸟", "Alcedo atthis", 91.0),
            ];
            s.recompute_pipeline();
            ((), Applied::none())
        });

        // 先通过 batchAssignLocation 给全部无 GPS 照片赋精确林区位置（32.0647, 118.8523）
        let assign = batch_assign_location_on(
            &store,
            serde_json::json!({
                "scope": "all",
                "lat": 32.0647,
                "lng": 118.8523,
                "locationName": "紫金山灵谷寺密林点"
            }),
        );
        assert_eq!(assign["updated"].as_u64(), Some(3));

        // 1. exportRecordsXlsx（默认 fuzzSensitive = true）：写出有效 .xlsx，聚合为 2 行（仙八色鸫 count=2 + 普通翠鸟 count=1）
        let xlsx_fuzzed = tmp.path().join("records_fuzzed.xlsx");
        let res_xlsx = export_records_xlsx_on(
            &store,
            serde_json::json!({
                "destPath": xlsx_fuzzed.to_string_lossy(),
                "scope": "located"
            }),
        );
        assert_eq!(res_xlsx["ok"].as_bool(), Some(true), "{res_xlsx}");
        assert_eq!(res_xlsx["rows"].as_u64(), Some(2));
        assert!(xlsx_fuzzed.is_file());

        // 2. exportBirdingHtmlReport：fuzzSensitive=true 时不泄露敏感种精确坐标 32.0647；fuzzSensitive=false 时保留
        let html_fuzzed = tmp.path().join("report_fuzzed.html");
        let res_html_fuzz = export_birding_html_report_v2_on(
            &store,
            serde_json::json!({
                "outputPath": html_fuzzed.to_string_lossy(),
                "scope": "all",
                "fuzzSensitive": true
            }),
        );
        assert_eq!(res_html_fuzz["ok"].as_bool(), Some(true), "{res_html_fuzz}");
        let html_text_fuzz = std::fs::read_to_string(&html_fuzzed).unwrap();
        assert!(
            !html_text_fuzz.contains("32.0647"),
            "开启脱敏时敏感种精确纬度不应出现在 HTML 中"
        );
        assert!(!html_text_fuzz.contains('·'), "HTML 报告不应包含中点字符");

        // 3. exportRepresentativeMediaPack：连拍 2 张仙八色鸫去重为 1 张，总共导出 2 张纯净零 EXIF JPEG
        let pack_dir = tmp.path().join("media_pack");
        let res_pack = export_representative_media_pack_on(
            &store,
            serde_json::json!({
                "destDir": pack_dir.to_string_lossy(),
                "maxImageEdge": 800,
                "jpegQuality": 85,
                "fuzzSensitive": true
            }),
        );
        assert_eq!(res_pack["ok"].as_bool(), Some(true), "{res_pack}");
        assert_eq!(res_pack["speciesCount"].as_u64(), Some(2));
        assert_eq!(res_pack["exportedFiles"].as_u64(), Some(2));

        let mut jpg_files = Vec::new();
        for entry in std::fs::read_dir(&pack_dir).unwrap() {
            let sub = entry.unwrap().path();
            if sub.is_dir() {
                for f in std::fs::read_dir(&sub).unwrap() {
                    let p = f.unwrap().path();
                    if p.extension().and_then(|e| e.to_str()) == Some("jpg") {
                        jpg_files.push(p);
                    }
                }
            }
        }
        assert_eq!(jpg_files.len(), 2);
        for jpg in &jpg_files {
            let bytes = std::fs::read(jpg).unwrap();
            assert!(
                !bytes.windows(4).any(|w| w == b"Exif"),
                "代表照打包输出必须零原始 Exif 段: {}",
                jpg.display()
            );
        }
    }

    #[test]
    fn test_export_folder_original_jpeg_strips_metadata_by_default_and_preserves_when_disabled() {
        let _snap_guard = crate::host_library::test_snapshot_lock();
        let tmp = TempDirGuard::new("export-strip");
        let src_dir = tmp.path().join("src");
        let out_stripped = tmp.path().join("out_stripped");
        let out_kept = tmp.path().join("out_kept");
        std::fs::create_dir_all(&src_dir).unwrap();

        let src_jpg = src_dir.join("shot.jpg");
        write_test_jpeg(&src_jpg, [90, 150, 210]);
        let with_exif = inject_fake_exif_app1(&std::fs::read(&src_jpg).unwrap());
        assert!(with_exif.windows(4).any(|w| w == b"Exif"));
        std::fs::write(&src_jpg, &with_exif).unwrap();

        crate::state::with_store(|store| {
            store.apply(|s| {
                s.persist_config = false;
                s.current_dir = Some(src_dir.clone());
                s.items = vec![photo_domain::CaptureMeta::from_capture(
                    &photo_domain::Capture {
                        base_name: "shot".to_owned(),
                        source_files: vec![photo_domain::SourceFile {
                            path: src_jpg.clone(),
                            format: photo_domain::ImageFormat::Jpeg,
                            file_size: Some(with_exif.len() as u64),
                        }],
                        primary_index: 0,
                    },
                    0,
                )];
                s.select_single(0);
                s.recompute_pipeline();
                ((), Applied::domain(RevisionDomain::Library))
            });
        });

        // 1. 默认未传 stripMetadata（默认 true）：original 格式拷贝自动剥离 APP1 Exif/GPS 段，且原片纹丝不动
        let req1 = serde_json::json!({
            "kind": "ExportFolder",
            "dest": out_stripped.to_string_lossy(),
            "scope": "all",
            "format": "original",
            "template": "{name}"
        });
        let exp1 = crate::tasks::TaskApi::export_folder(req1.to_string());
        assert_eq!(exp1["ok"].as_bool(), Some(true), "{exp1}");
        assert_eq!(exp1["stripMetadata"].as_bool(), Some(true));
        assert_eq!(exp1["fuzzSensitiveGps"].as_bool(), Some(true));

        let dst1 = out_stripped.join("shot.jpg");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            crate::tasks::TaskApi::drain_commits();
            if dst1.is_file() {
                let active = crate::tasks::TaskApi::tasks();
                let running = active["active"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|t| t["key"].as_str() == Some("export")));
                if !running {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(dst1.is_file());
        let out_bytes_1 = std::fs::read(&dst1).unwrap();
        assert!(
            !out_bytes_1.windows(4).any(|w| w == b"Exif"),
            "stripMetadata=true 时原格式导出 JPEG 必须剥离 APP1 Exif/GPS"
        );
        assert!(
            image::load_from_memory_with_format(&out_bytes_1, image::ImageFormat::Jpeg).is_ok(),
            "剥离 APP1 后图像仍可正常解码"
        );
        assert_eq!(
            std::fs::read(&src_jpg).unwrap(),
            with_exif,
            "源目录原文件绝不可被修改"
        );

        // 2. 显式传 stripMetadata: false：保留原始 APP1 段
        let req2 = serde_json::json!({
            "kind": "ExportFolder",
            "dest": out_kept.to_string_lossy(),
            "scope": "all",
            "format": "original",
            "template": "{name}",
            "stripMetadata": false,
            "fuzzSensitiveGps": false
        });
        let exp2 = crate::tasks::TaskApi::export_folder(req2.to_string());
        assert_eq!(exp2["ok"].as_bool(), Some(true), "{exp2}");
        assert_eq!(exp2["stripMetadata"].as_bool(), Some(false));
        assert_eq!(exp2["fuzzSensitiveGps"].as_bool(), Some(false));

        let dst2 = out_kept.join("shot.jpg");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            crate::tasks::TaskApi::drain_commits();
            if dst2.is_file() {
                let active = crate::tasks::TaskApi::tasks();
                let running = active["active"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|t| t["key"].as_str() == Some("export")));
                if !running {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(dst2.is_file());
        let out_bytes_2 = std::fs::read(&dst2).unwrap();
        assert!(
            out_bytes_2.windows(4).any(|w| w == b"Exif"),
            "stripMetadata=false 时应保留原始 APP1 段"
        );
    }
}
