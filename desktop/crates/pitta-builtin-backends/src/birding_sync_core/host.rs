//! 宿主 JSON-RPC 调用封装：设置、插件存储、路径上下文、照片索引、物种追加反写与图谱导入。

use std::collections::HashMap;

use photo_domain::{CnLevel, TaxonMatch};
use photo_plugin::HostEffect;
use photo_plugin::transport::{HostCaller, RpcError};
use serde_json::{Value, json};

use super::model::{
    IndexedPhoto, Settings, StoredRecord, extract_ymd, normalize_folder, normalize_rel,
    subject_matches_species,
};

/// 宿主 RPC 抽象：便于单测注入假宿主。
pub trait HostRpc {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match HostCaller::request(self, method, params) {
            Ok(value) => Ok(value),
            Err(RpcError::Remote(message)) => Err(message),
            Err(err) => Err(format!("宿主服务请求失败: {err}")),
        }
    }
}

pub fn host_setting<H: HostRpc>(host: &mut H, key: &str) -> Value {
    host.call("host.settings.get", json!({ "key": key }))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .unwrap_or(Value::Null)
}

pub fn ctx_setting(ctx: &Value, key: &str) -> Option<Value> {
    ctx.get("settings")
        .and_then(|s| s.get(key))
        .filter(|v| !v.is_null())
        .cloned()
}

pub fn parse_setting_bool(val: Value, default: bool) -> bool {
    match val {
        Value::Bool(b) => b,
        Value::Number(n) => n.as_i64().map(|x| x != 0).unwrap_or(default),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => default,
        },
        _ => default,
    }
}

pub fn parse_setting_u32(val: Value, default: u32) -> u32 {
    match val {
        Value::Number(n) => n.as_f64().unwrap_or(default as f64).round() as u32,
        Value::String(s) => s.trim().parse::<u32>().unwrap_or(default),
        _ => default,
    }
}

pub fn setting_bool<H: HostRpc>(host: &mut H, key: &str, default: bool) -> bool {
    parse_setting_bool(host_setting(host, key), default)
}

pub fn setting_u32<H: HostRpc>(host: &mut H, key: &str, default: u32) -> u32 {
    parse_setting_u32(host_setting(host, key), default)
}

pub fn load_settings<H: HostRpc>(host: &mut H) -> Settings {
    let time_tolerance_minutes = setting_u32(host, "time_tolerance_minutes", 30).min(240);
    let auto_writeback_species = setting_bool(host, "auto_writeback_species", true);
    let sync_to_atlas = setting_bool(host, "sync_to_atlas", true);
    Settings {
        time_tolerance_minutes,
        auto_writeback_species,
        sync_to_atlas,
    }
}

pub fn load_settings_from_ctx_or_host<H: HostRpc>(host: &mut H, ctx: &Value) -> Settings {
    let time_tolerance_minutes = ctx_setting(ctx, "time_tolerance_minutes")
        .map(|v| parse_setting_u32(v, 30))
        .unwrap_or_else(|| setting_u32(host, "time_tolerance_minutes", 30))
        .min(240);
    let auto_writeback_species = ctx_setting(ctx, "auto_writeback_species")
        .map(|v| parse_setting_bool(v, true))
        .unwrap_or_else(|| setting_bool(host, "auto_writeback_species", true));
    let sync_to_atlas = ctx_setting(ctx, "sync_to_atlas")
        .map(|v| parse_setting_bool(v, true))
        .unwrap_or_else(|| setting_bool(host, "sync_to_atlas", true));
    Settings {
        time_tolerance_minutes,
        auto_writeback_species,
        sync_to_atlas,
    }
}

pub fn storage_get<H: HostRpc>(host: &mut H, key: &str) -> Option<Value> {
    host.call("host.storage.get", json!({ "key": key }))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .filter(|value| !value.is_null())
}

pub fn storage_set<H: HostRpc>(host: &mut H, key: &str, value: &Value) -> Result<(), String> {
    host.call("host.storage.set", json!({ "key": key, "value": value }))
        .map(|_| ())
        .map_err(|err| format!("写入插件存储失败 ({key}): {err}"))
}

pub fn ctx_active_folder(ctx: &Value) -> Option<String> {
    ctx.get("activeFolder")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn ctx_active_photo_rel(ctx: &Value) -> Option<String> {
    ctx.pointer("/activePhoto/relPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_rel)
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

pub fn selected_rel_paths(ctx: &Value) -> Vec<String> {
    let folder = ctx_active_folder(ctx).unwrap_or_default();
    let folder_norm = normalize_folder(&folder);
    let mut out: Vec<String> = Vec::new();
    if let Some(arr) = ctx.get("selectedPaths").and_then(Value::as_array) {
        for value in arr {
            let Some(raw) = value.as_str() else { continue };
            if raw.trim().is_empty() {
                continue;
            }
            let normalized = normalize_rel(raw);
            let rel =
                if !folder_norm.is_empty() && normalized.starts_with(&format!("{folder_norm}/")) {
                    normalized[folder_norm.len() + 1..].to_string()
                } else if normalized.starts_with('/') || has_windows_drive_prefix(&normalized) {
                    std::path::Path::new(&normalized)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or(normalized)
                } else {
                    normalized
                };
            if !rel.trim().is_empty() && !out.contains(&rel) {
                out.push(rel);
            }
        }
    }
    out
}

/// 查询当前打开目录的已索引照片列表，返回 `(folder, Vec<IndexedPhoto>)`。
pub fn fetch_library_photo_index<H: HostRpc>(host: &mut H) -> Option<(String, Vec<IndexedPhoto>)> {
    let value = host.call("host.library.list", json!({})).ok()?;
    let folder = value
        .get("folder")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let mut entries: Vec<IndexedPhoto> = Vec::new();
    if let Some(photos) = value.get("photos").and_then(Value::as_array) {
        for photo in photos {
            let Some(rel) = photo
                .get("rel_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let date_taken = photo
                .get("date_taken")
                .and_then(Value::as_str)
                .map(|s| s.to_string());
            let mut names: Vec<String> = Vec::new();
            if let Some(subjects) = photo.get("subjects").and_then(Value::as_array) {
                for subject in subjects {
                    for key in ["display_name", "latin_name"] {
                        if let Some(name) = subject
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if !names.iter().any(|existing| existing == name) {
                                names.push(name.to_string());
                            }
                        }
                    }
                }
            }
            if let Some(top) = photo
                .get("taxon_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !names.iter().any(|existing| existing == top) {
                    names.push(top.to_string());
                }
            }
            entries.push(IndexedPhoto {
                folder: folder.clone(),
                rel_path: normalize_rel(rel),
                date_taken,
                species_names: names,
            });
        }
    }
    Some((folder, entries))
}

pub fn fetch_obs_max<H: HostRpc>(host: &mut H) -> HashMap<String, u32> {
    let mut map: HashMap<String, u32> = HashMap::new();
    if let Ok(value) = host.call("host.library.observations", json!({})) {
        if let Some(arr) = value.get("observations").and_then(Value::as_array) {
            for obs in arr {
                let Some(rel) = obs
                    .get("rel_path")
                    .and_then(Value::as_str)
                    .map(normalize_rel)
                else {
                    continue;
                };
                let idx = obs
                    .get("subject_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                map.entry(rel)
                    .and_modify(|current| {
                        if idx > *current {
                            *current = idx;
                        }
                    })
                    .or_insert(idx);
            }
        }
    }
    map
}

#[derive(Default, Debug)]
pub struct WritebackCounters {
    pub first: usize,
    pub appended: usize,
    pub already: usize,
    pub skipped_folder: usize,
    pub metadata_failed: usize,
}

#[derive(Default)]
pub struct PhotoWriteState {
    next_index: u32,
    existing: Vec<(String, String)>,
}

pub fn writeback_species<H: HostRpc>(
    host: &mut H,
    active_folder_norm: &str,
    folder: &str,
    rel: &str,
    species_cn: &str,
    latin_name: &str,
    cache: &mut HashMap<String, PhotoWriteState>,
    obs_max: &HashMap<String, u32>,
    effects: &mut Vec<HostEffect>,
    counters: &mut WritebackCounters,
) -> Result<(), String> {
    if normalize_folder(folder) != active_folder_norm {
        counters.skipped_folder += 1;
        return Ok(());
    }
    if !cache.contains_key(rel) {
        let meta = host.call("host.library.metadata", json!({ "rel_path": rel }));
        match meta {
            Ok(meta) => {
                let mut subjects: Vec<(String, String)> = Vec::new();
                if let Some(arr) = meta.get("subjects").and_then(Value::as_array) {
                    for subject in arr {
                        let cn = subject
                            .get("display_name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let lat = subject
                            .get("latin_name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        subjects.push((cn, lat));
                    }
                }
                if subjects.is_empty() {
                    if let Some(top) = meta
                        .get("taxon_name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let latin = meta
                            .get("species_latin")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        subjects.push((top.to_string(), latin));
                    }
                }
                let count = subjects.len() as u32;
                let obs_next = obs_max
                    .get(rel)
                    .map(|max| max.saturating_add(1))
                    .unwrap_or(0);
                cache.insert(
                    rel.to_string(),
                    PhotoWriteState {
                        next_index: count.max(obs_next),
                        existing: subjects,
                    },
                );
            }
            Err(_) => {
                counters.metadata_failed += 1;
                return Ok(());
            }
        }
    }
    let state = cache.get_mut(rel).expect("cache initialized");
    let already = state
        .existing
        .iter()
        .any(|(cn, lat)| subject_matches_species(cn, lat, species_cn, latin_name));
    if already {
        counters.already += 1;
        return Ok(());
    }
    let had_species = state.existing.iter().any(|(cn, lat)| {
        (!cn.trim().is_empty() && cn.trim() != "<未识别>") || !lat.trim().is_empty()
    });
    let index = state.next_index;
    state.next_index = state.next_index.saturating_add(1);
    let cn_trimmed = species_cn.trim();
    let lat_trimmed = latin_name.trim();
    state
        .existing
        .push((cn_trimmed.to_string(), lat_trimmed.to_string()));
    let taxon = TaxonMatch {
        taxon_id: None,
        cn_name: cn_trimmed.to_string(),
        latin_name: lat_trimmed.to_string(),
        cn_level: CnLevel::Species,
        ranks: Vec::new(),
    };
    // 使用全新主体序号追加，保留既有主体；宿主 ApplyTaxon 的人工核实守卫是按照片级判断，
    // 这里显式置 overwrite_verified 以便既有多主体记录继续追加（不会命中既有序号）。
    effects.push(HostEffect::ApplyTaxon {
        rel_path: rel.to_string(),
        subject_index: index,
        taxon,
        confidence: Some(100.0),
        mark_verified: true,
        overwrite_verified: true,
    });
    if had_species {
        counters.appended += 1;
    } else {
        counters.first += 1;
    }
    Ok(())
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasImportSummary {
    pub total: usize,
    pub imported: usize,
}

pub fn atlas_import_payload(records: &[StoredRecord], source_str: &str) -> Vec<Value> {
    let mut out = Vec::with_capacity(records.len());
    for r in records {
        let zh = if !r.species_cn.trim().is_empty() {
            r.species_cn.trim()
        } else if !r.raw_taxon_name.trim().is_empty() {
            r.raw_taxon_name.trim()
        } else if !r.en_name.trim().is_empty() {
            r.en_name.trim()
        } else {
            r.latin_name.trim()
        };
        let obs_date = if r.obs_date.trim().is_empty() {
            extract_ymd(&r.start_time).unwrap_or_default()
        } else {
            r.obs_date.trim().to_string()
        };
        if zh.is_empty() || obs_date.is_empty() {
            continue;
        }
        let location = if !r.point_name.trim().is_empty() {
            r.point_name.trim().to_string()
        } else {
            [r.city.trim(), r.district.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut obj = json!({
            "sci_name": r.latin_name.trim(),
            "zh_name": zh,
            "en_name": r.en_name.trim(),
            "count": r.taxon_count.max(1),
            "observed_at": obs_date,
            "location_name": location,
            "province": r.province.trim(),
            "notes": r.comments.trim(),
            "source": source_str,
            "dedup_key": format!("{source_str}|{}", r.record_uid),
            "submission_id": r.report_key,
        });
        if let (Some(lat), Some(lon)) = (r.lat, r.lon)
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("lat".to_string(), json!(lat));
            map.insert("lng".to_string(), json!(lon));
        }
        out.push(obj);
    }
    out
}

pub fn import_atlas_records<H: HostRpc>(
    host: &mut H,
    records: &[StoredRecord],
    source_str: &str,
) -> Result<AtlasImportSummary, String> {
    let payload = atlas_import_payload(records, source_str);
    if payload.is_empty() {
        return Ok(AtlasImportSummary::default());
    }
    let total = payload.len();
    let value = host.call(
        "host.records.import",
        json!({
            "records": payload,
            "deduplicate_against_photos": false,
            "dry_run": false,
        }),
    )?;
    let imported = value.get("imported").and_then(Value::as_u64).unwrap_or(0) as usize;
    Ok(AtlasImportSummary { total, imported })
}
