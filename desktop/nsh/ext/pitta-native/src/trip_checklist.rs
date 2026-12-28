//! 内置可更新插件「单日观鸟行程与地区少见度工作台」（`com.pitta.ext.trip-checklist` / `pitta.bundled.trip-checklist`）。
//!
//! 职责：
//! 1. **开放式地区少见度提供者链（`taxonomy.rarity_provider`）**：
//!    按优先级加载：① 本插件动态热更新覆盖包 → ② 第三方已安装并启用的 `taxonomy.rarity_provider` 插件
//!    （按 `priority` 降序，支持社区自由扩展与更新）→ ③ 内置中国观鸟记录中心县级压缩名录（2,748 区县 × 1,656 鸟种）。
//! 2. **读卡器会话隔离与下卡无损迁移**：
//!    直接打开读卡器识别时零写卡、不写死链到 `global.db`，暂存至本机 AppData 会话缓存；
//!    若用户挑图复制/移动到硬盘，自动将已识别与核对成果迁移到目标目录的 `.pt/data.db` 与 `global.db`。
//! 3. **按日行程汇总 + 三层核对队列**：
//!    - `priority`：国家一级/二级、IUCN 受威胁、县/市/省无记录/罕见/少见、个人生涯新种；
//!    - `low_confidence`：其余低置信度鸟种（轻提示，默认允许直接带出）；
//!    - `common`：高置信度常见种（默认采纳，不强迫逐个核对，导出不写“待确认”）。
//!    默认目击只数按「单张照片同框最大主体数（≥ 1）」估算，避免连拍张数失真。
//! 4. **一键导出行程单（eBird CSV / 观鸟记录中心 XLSX & CSV / 离线 HTML）+ 可选记入观鸟台账**。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use parking_lot::{Mutex, RwLock};
use photo_domain::{Recognition, RecognitionStatus, TaxonMatch};
use photo_engine::global_db::GlobalDb;
use photo_engine::protection::ProtectionIndex;
use photo_engine::species_decisions::{
    canonical_species_key, now_iso_utc, strip_windows_verbatim_path,
};
use photo_plugin::ExtensionPointId;
use photo_recognize::{
    BIRD_COUNTY_RARITY_GZ, RarityAssessment, RarityAssetMeta, RarityLevel, RegionQuery,
    RegionalRarityIndex, normalize_scientific_name,
};
use pitta_builtin_backends::records::export::{
    TripChecklistMeta, TripSpeciesItem, format_trip_birdreport_csv, format_trip_ebird_csv,
    parse_observed_at,
};
use pitta_builtin_backends::records::html_report::{
    HtmlReportObservation, HtmlReportOptions, generate_html_report_to_file,
};
use pitta_builtin_backends::records::species::{
    TaxonomyScheme, get_species_detail, lookup_taxon_order,
};
use pitta_builtin_backends::records::export_trip_birdreport_xlsx_to_file;
use pitta_state::{Applied, Notice, RevisionDomain, State, StateStore};

use crate::builtin_plugins::builtin_data_dir;
use crate::geotag_records::{parse_json_param, read_bool_field};
use crate::state::{cached_thumb_abs_path, with_store};

pub const PLUGIN_ID: &str = "com.pitta.ext.trip-checklist";
pub const LEGACY_ID: &str = "pitta.bundled.trip-checklist";
const OVERRIDE_RARITY_FILE: &str = BIRD_COUNTY_RARITY_GZ;

/// 当前进程内已加载的少见度索引快照（支持热更新后立即失效重建，无需重启）。
struct LoadedRarityState {
    index: Arc<RegionalRarityIndex>,
    active_provider_id: String,
    active_provider_name: String,
    active_origin: String,
    external_rarity_providers: Vec<ExternalProviderSummary>,
    external_record_exporters: Vec<ExternalProviderSummary>,
}

#[derive(Debug, Clone)]
struct ExternalProviderSummary {
    plugin_id: String,
    name: String,
    version: String,
    priority: i32,
    asset_path: Option<String>,
}

fn rarity_cache_slot() -> &'static RwLock<Option<LoadedRarityState>> {
    static CACHE: OnceLock<RwLock<Option<LoadedRarityState>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(None))
}

/// 当次行程中用户按 `(dir_key, date, species_key)` 排除的物种集合（支持撤销，内存态隔离）。
fn excluded_trip_species_slot() -> &'static Mutex<HashMap<(String, String), HashSet<String>>> {
    static EXCLUDED: OnceLock<Mutex<HashMap<(String, String), HashSet<String>>>> = OnceLock::new();
    EXCLUDED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn error_json(msg: impl Into<String>) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(false));
    out.insert("error".into(), JsonValue::from(msg.into()));
    JsonValue::Object(out)
}

fn opt_str_json(v: Option<&str>) -> JsonValue {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => JsonValue::from(s),
        None => JsonValue::Null,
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

fn is_camera_card_folder_name(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return true;
    }
    if matches!(
        upper.as_str(),
        "DCIM" | "MISC" | "PRIVATE" | "AVCHD" | "MP_ROOT"
    ) {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 8
        && bytes[0..3].iter().all(|b| b.is_ascii_digit())
        && bytes[3..8]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

// ---------------------------------------------------------------------------
// 1. 读卡器临时识别会话缓存（零写卡、不脏 global.db，支持下卡复制到硬盘时无损迁移）
// ---------------------------------------------------------------------------

fn removable_sessions_root() -> PathBuf {
    let base = if cfg!(test) {
        std::env::temp_dir().join(format!("pitta-removable-sessions-test-{}", std::process::id()))
    } else {
        photo_config::config_dir().unwrap_or_else(|_| std::env::temp_dir().join("pitta"))
    };
    let dir = base.join("removable-sessions");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn sanitize_session_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
        if out.len() >= 64 {
            break;
        }
    }
    if out.is_empty() {
        "removable_default".to_owned()
    } else {
        out
    }
}

fn session_file_for_path(path: &Path) -> Option<(String, PathBuf)> {
    let drive = photo_engine::removable::drive_of_path(path)?;
    let vol_key = drive
        .volume_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| drive.path.clone());
    let file = removable_sessions_root().join(format!("{}.json", sanitize_session_id(&vol_key)));
    Some((drive.path.clone(), file))
}

fn mount_relative_key(mount_root: &str, abs_path: &Path) -> String {
    let norm_root = normalize_path_cmp(mount_root).trim_end_matches('/').to_owned();
    let norm_abs = normalize_path_cmp(&abs_path.to_string_lossy());
    let prefix = format!("{norm_root}/");
    if let Some(rest) = norm_abs.strip_prefix(&prefix) {
        rest.to_owned()
    } else {
        abs_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(norm_abs)
    }
}

fn removable_session_cache()
-> &'static Mutex<HashMap<PathBuf, (HashMap<String, Recognition>, bool)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (HashMap<String, Recognition>, bool)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn read_session_map(file: &Path) -> HashMap<String, Recognition> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return HashMap::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return HashMap::new();
    };
    let Some(obj) = val.as_object() else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        if let Ok(rec) = serde_json::from_value::<Recognition>(v.clone()) {
            map.insert(k.clone(), rec);
        }
    }
    map
}

fn write_session_map(file: &Path, map: &HashMap<String, Recognition>) {
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut obj = serde_json::Map::with_capacity(map.len());
    for (k, rec) in map {
        if let Ok(v) = serde_json::to_value(rec) {
            obj.insert(k.clone(), v);
        }
    }
    if let Ok(bytes) = serde_json::to_vec(&serde_json::Value::Object(obj)) {
        let _ = std::fs::write(file, bytes);
    }
}

/// 将可移动设备上的单张照片识别/核对结果写入内存会话缓存；`flush_now = true` 时立即落盘。
pub fn save_removable_recognition_buffered(abs_path: &Path, rec: &Recognition, flush_now: bool) {
    let Some((mount_root, session_file)) = session_file_for_path(abs_path) else {
        return;
    };
    let key = mount_relative_key(&mount_root, abs_path);
    let mut cache = removable_session_cache().lock();
    let entry = cache
        .entry(session_file.clone())
        .or_insert_with(|| (read_session_map(&session_file), false));
    entry.0.insert(key, rec.clone());
    entry.1 = true;
    if flush_now {
        write_session_map(&session_file, &entry.0);
        entry.1 = false;
    }
}

/// 将所有脏读卡器会话批量落盘（在批量识别结束或取消时调用）。
pub fn flush_all_removable_sessions() {
    let mut cache = removable_session_cache().lock();
    for (file, (map, dirty)) in cache.iter_mut() {
        if *dirty {
            write_session_map(file, map);
            *dirty = false;
        }
    }
}

/// 将可移动设备上的单张照片识别/核对结果写入本机临时会话缓存（不写 SD 卡、不写 `global.db`）。
pub fn save_removable_recognition(abs_path: &Path, rec: &Recognition) {
    save_removable_recognition_buffered(abs_path, rec, true);
}

/// 当用户打开可移动设备目录扫描完成后，自动从本机临时会话回填已识别/已核对结果到内存 `state.items`。
pub fn hydrate_removable_recognitions(state: &mut State) -> usize {
    let Some(cur_dir) = state.current_dir.as_deref() else {
        return 0;
    };
    let Some((mount_root, session_file)) = session_file_for_path(cur_dir) else {
        return 0;
    };
    let map = {
        let mut cache = removable_session_cache().lock();
        if let Some((cached, _)) = cache.get(&session_file) {
            cached.clone()
        } else if session_file.is_file() {
            let loaded = read_session_map(&session_file);
            cache.insert(session_file.clone(), (loaded.clone(), false));
            loaded
        } else {
            return 0;
        }
    };
    if map.is_empty() {
        return 0;
    }
    let mut hydrated = 0usize;
    for meta in &mut state.items {
        let abs = Path::new(&meta.primary_path);
        let key = mount_relative_key(&mount_root, abs);
        if let Some(rec) = map.get(&key) {
            meta.enrich_with_recognition(rec);
            hydrated += 1;
        }
    }
    if hydrated > 0 {
        state.refresh_lifer_highlights();
        state.bump_library_content_revision();
        state.recompute_pipeline();
    }
    hydrated
}

/// 当用户把照片从读卡器复制/移动到本地硬盘目录时，把临时会话中的识别与核对成果迁移到目标目录的 `FolderDb` 和 `GlobalDb`。
pub fn migrate_removable_recognitions_to_dest(
    transferred_pairs: &[(PathBuf, PathBuf)],
    global_db: Option<&GlobalDb>,
) -> usize {
    if transferred_pairs.is_empty() {
        return 0;
    }
    let mut loaded_sessions: HashMap<PathBuf, (String, HashMap<String, Recognition>)> =
        HashMap::new();
    let mut opened_dest_dbs: HashMap<PathBuf, Option<photo_engine::folder_db::FolderDb>> =
        HashMap::new();
    let mut migrated = 0usize;

    for (src, dst) in transferred_pairs {
        let Some((mount_root, session_file)) = session_file_for_path(src) else {
            continue;
        };
        if !session_file.is_file() {
            continue;
        }
        let (root_str, session_map) = loaded_sessions
            .entry(session_file.clone())
            .or_insert_with(|| {
                let mut cache = removable_session_cache().lock();
                if let Some((cached, _)) = cache.get(&session_file) {
                    (mount_root, cached.clone())
                } else {
                    let loaded = read_session_map(&session_file);
                    cache.insert(session_file.clone(), (loaded.clone(), false));
                    (mount_root, loaded)
                }
            });
        let key = mount_relative_key(root_str, src);
        let Some(rec) = session_map.get(&key) else {
            continue;
        };
        let Some(dst_parent) = dst.parent().map(Path::to_path_buf) else {
            continue;
        };
        // 若目标目录也在可移动设备上则跳过写 `.pt`
        if photo_engine::removable::drive_of_path(&dst_parent).is_some() {
            continue;
        }
        let Some(dst_file_name) = dst.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let db_opt = opened_dest_dbs
            .entry(dst_parent.clone())
            .or_insert_with(|| photo_engine::folder_db::FolderDb::open_in_dir(&dst_parent).ok());
        if let Some(fdb) = db_opt.as_ref()
            && fdb.upsert_recognition(dst_file_name, rec).is_ok()
        {
            migrated += 1;
            if let Some(gdb) = global_db {
                let (folder_str, file_rel) =
                    photo_engine::global_db::canonical_photo_key(&dst_parent, dst_file_name);
                let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                    &folder_str,
                    &file_rel,
                    rec,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
                let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
            }
        }
    }
    migrated
}

// ---------------------------------------------------------------------------
// 2. 开放式地区少见度提供者链（内置 + 热更新覆盖 + 第三方插件扩展点）
// ---------------------------------------------------------------------------

fn override_rarity_pack_path() -> PathBuf {
    builtin_data_dir(LEGACY_ID).join(OVERRIDE_RARITY_FILE)
}

fn resolve_builtin_taxon_dir() -> PathBuf {
    if let Some(data_dir) = pitta_tasks::resolve_builtin_data_dir() {
        let cand = data_dir.join("taxon");
        if cand.is_dir() {
            return cand;
        }
    }
    if let Some(root) = photo_config::data_root() {
        let cand = root.join("data").join("taxon");
        if cand.is_dir() {
            return cand;
        }
    }
    // 开发态相对 CARGO_MANIFEST_DIR 回退
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("data")
        .join("taxon");
    if dev.is_dir() {
        return dev;
    }
    PathBuf::from("data/taxon")
}

/// 从已安装并启用的外部插件中发现全部 `taxonomy.rarity_provider` 与 `record.exporter` 扩展提供者。
fn discover_external_extensions(
    plugins_cfg: &photo_config::PluginsConfig,
) -> (Vec<ExternalProviderSummary>, Vec<ExternalProviderSummary>) {
    let mgr = photo_plugin::PluginManager::discover(plugins_cfg, false);
    let mut rarity_providers = Vec::new();
    let mut record_exporters = Vec::new();

    for installed in mgr.registry.all() {
        if !installed.is_enabled() {
            continue;
        }
        let plugin_id = installed.manifest.id.clone();
        let name = installed.manifest.name.clone();
        let version = installed.manifest.version.clone();
        for ext in &installed.manifest.extensions {
            let prio = ext.priority.unwrap_or(0);
            match ext.point {
                ExtensionPointId::TaxonomyRarityProvider => {
                    let asset_rel = ext
                        .params
                        .get("asset")
                        .and_then(|v| v.as_str())
                        .unwrap_or(BIRD_COUNTY_RARITY_GZ);
                    let asset_path = installed
                        .asset_paths
                        .get(asset_rel)
                        .filter(|p| p.is_file())
                        .cloned()
                        .or_else(|| {
                            installed
                                .install_dir
                                .as_ref()
                                .map(|d| d.join(asset_rel))
                                .filter(|p| p.is_file())
                        })
                        .map(|p| p.to_string_lossy().to_string());
                    rarity_providers.push(ExternalProviderSummary {
                        plugin_id: plugin_id.clone(),
                        name: name.clone(),
                        version: version.clone(),
                        priority: prio,
                        asset_path,
                    });
                }
                ExtensionPointId::RecordExporter => {
                    record_exporters.push(ExternalProviderSummary {
                        plugin_id: plugin_id.clone(),
                        name: name.clone(),
                        version: version.clone(),
                        priority: prio,
                        asset_path: None,
                    });
                }
                _ => {}
            }
        }
    }
    rarity_providers.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.plugin_id.cmp(&b.plugin_id)));
    record_exporters.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.plugin_id.cmp(&b.plugin_id)));
    (rarity_providers, record_exporters)
}

fn load_rarity_state_fresh(plugins_cfg: &photo_config::PluginsConfig) -> LoadedRarityState {
    let taxon_dir = resolve_builtin_taxon_dir();
    let override_path = override_rarity_pack_path();
    let (ext_rarity, ext_exporters) = discover_external_extensions(plugins_cfg);

    let (chosen_override, provider_id, provider_name, origin) = if override_path.is_file() {
        (
            Some(override_path),
            PLUGIN_ID.to_owned(),
            "观鸟行程与地区名录（热更新包）".to_owned(),
            "plugin_override".to_owned(),
        )
    } else if let Some(ext) = ext_rarity.iter().find(|p| p.asset_path.is_some()) {
        (
            ext.asset_path.as_deref().map(PathBuf::from),
            ext.plugin_id.clone(),
            ext.name.clone(),
            format!("external_plugin:{}", ext.plugin_id),
        )
    } else {
        (
            None,
            PLUGIN_ID.to_owned(),
            "观鸟行程与地区名录（内置）".to_owned(),
            "builtin".to_owned(),
        )
    };

    let index = Arc::new(RegionalRarityIndex::load_with_override(
        chosen_override.as_deref(),
        &taxon_dir,
    ));

    LoadedRarityState {
        index,
        active_provider_id: provider_id,
        active_provider_name: provider_name,
        active_origin: origin,
        external_rarity_providers: ext_rarity,
        external_record_exporters: ext_exporters,
    }
}

fn current_rarity_index(plugins_cfg: &photo_config::PluginsConfig) -> Arc<RegionalRarityIndex> {
    {
        let guard = rarity_cache_slot().read();
        if let Some(ref loaded) = *guard {
            return Arc::clone(&loaded.index);
        }
    }
    let loaded = load_rarity_state_fresh(plugins_cfg);
    let idx = Arc::clone(&loaded.index);
    *rarity_cache_slot().write() = Some(loaded);
    idx
}

/// 清除少见度缓存（安装/卸载名录包或切换第三方扩展插件后调用，立即热重载）。
pub fn invalidate_rarity_cache() {
    *rarity_cache_slot().write() = None;
}

// ---------------------------------------------------------------------------
// 3. 行程按日聚合 + 三层分级 + 导出
// ---------------------------------------------------------------------------

fn extract_day_and_minute(raw: Option<&str>) -> Option<(String, Option<u32>)> {
    raw.and_then(parse_observed_at)
}

fn format_hm(min: u32) -> String {
    format!("{:02}:{:02}", (min / 60).min(23), min % 60)
}

fn extract_date_from_meta(meta: &photo_domain::CaptureMeta) -> (String, Option<u32>) {
    if let Some((d, m)) = extract_day_and_minute(meta.date_taken.as_deref()) {
        return (d, m);
    }
    // 回退文件修改时间
    if let Ok(md) = std::fs::metadata(&meta.primary_path)
        && let Ok(mod_time) = md.modified()
    {
        let dt: chrono::DateTime<chrono::Local> = mod_time.into();
        let d = dt.format("%Y-%m-%d").to_string();
        let m = dt.format("%H").to_string().parse::<u32>().unwrap_or(0) * 60
            + dt.format("%M").to_string().parse::<u32>().unwrap_or(0);
        return (d, Some(m));
    }
    ("日期未知".to_owned(), None)
}

fn normalize_conf_pct(raw: f32) -> Option<u32> {
    if !raw.is_finite() || raw < 0.0 {
        return None;
    }
    let pct = if raw <= 1.0 { raw * 100.0 } else { raw };
    Some(pct.round().clamp(0.0, 100.0) as u32)
}

fn protection_rank(cn_protection: Option<&str>, iucn: Option<&str>) -> u32 {
    if let Some(p) = cn_protection {
        if p.contains("一级") {
            return 100;
        }
        if p.contains("二级") {
            return 75;
        }
    }
    if let Some(code) = iucn {
        match code.trim().to_ascii_uppercase().as_str() {
            "CR" | "EW" | "EX" => return 95,
            "EN" => return 85,
            "VU" => return 70,
            _ => {}
        }
    }
    0
}

fn rarity_rank(level: RarityLevel) -> u32 {
    match level {
        RarityLevel::NotRecorded => 88,
        RarityLevel::Rare => 65,
        RarityLevel::Uncommon => 45,
        RarityLevel::Common | RarityLevel::Unknown => 0,
    }
}

fn infer_trip_region_from_photos(
    state: &State,
    photo_indices: &[usize],
) -> (Option<String>, Option<String>, Option<String>, Option<String>, Option<(f64, f64)>) {
    let mut prov_votes: HashMap<String, usize> = HashMap::new();
    let mut city_votes: HashMap<String, usize> = HashMap::new();
    let mut dist_votes: HashMap<String, usize> = HashMap::new();
    let mut loc_votes: HashMap<String, usize> = HashMap::new();
    let mut lat_sum = 0.0f64;
    let mut lon_sum = 0.0f64;
    let mut gps_cnt = 0usize;

    for &idx in photo_indices {
        let Some(meta) = state.items.get(idx) else {
            continue;
        };
        if let Some((lat, lon)) = meta
            .gps_lat
            .zip(meta.gps_lon)
            .filter(|&(la, lo)| pitta_model::is_valid_gps_coord(la, lo))
        {
            lat_sum += lat;
            lon_sum += lon;
            gps_cnt += 1;
            let key = photo_engine::geo::cache_key(lat, lon);
            if let Some(Some(place)) = state.gps_place_cache.get(&key) {
                if let Some(p) = place.province.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    *prov_votes.entry(p.to_owned()).or_insert(0) += 1;
                }
                if let Some(c) = place.city.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    *city_votes.entry(c.to_owned()).or_insert(0) += 1;
                }
                if let Some(d) = place.district.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    *dist_votes.entry(d.to_owned()).or_insert(0) += 1;
                }
            } else if let Some(p) = photo_engine::geo::offline_province_for_coord(lat, lon) {
                *prov_votes.entry(p.name.to_owned()).or_insert(0) += 1;
            }
        }
        if let Some(label) = state.location_label_for_item(meta) {
            let trimmed = label.trim();
            if !trimmed.is_empty() && !is_camera_card_folder_name(trimmed) {
                *loc_votes.entry(trimmed.to_owned()).or_insert(0) += 1;
            }
        }
    }

    let top_vote = |map: HashMap<String, usize>| -> Option<String> {
        map.into_iter()
            .max_by_key(|(_, n)| *n)
            .map(|(k, _)| k)
    };

    let province = top_vote(prov_votes).or_else(|| {
        let r = state.app_config.recognition_region.trim();
        (!r.is_empty()).then(|| r.to_owned())
    });
    let city = top_vote(city_votes);
    let district = top_vote(dist_votes);
    let location = top_vote(loc_votes).or_else(|| {
        state
            .current_dir
            .as_deref()
            .and_then(|d| d.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .filter(|n| !is_camera_card_folder_name(n))
    });
    let avg_coord = (gps_cnt > 0).then(|| (lat_sum / gps_cnt as f64, lon_sum / gps_cnt as f64));
    (province, city, district, location, avg_coord)
}

fn dir_exclusion_key(state: &State) -> String {
    state
        .current_dir
        .as_deref()
        .map(|p| normalize_path_cmp(&p.to_string_lossy()))
        .unwrap_or_default()
}

pub fn build_trip_summary_on(state: &State, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let req_date = val
        .get("date")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let req_province = val
        .get("province")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let req_city = val
        .get("city")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let req_district = val
        .get("district")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let req_county_code = val
        .get("countyCode")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let is_removable = state.is_current_dir_removable();
    let current_dir_str = state
        .current_dir
        .as_deref()
        .map(|p| strip_windows_verbatim_path(&p.to_string_lossy()))
        .unwrap_or_default();

    // 1. 扫描当前目录全部照片，按拍摄日期分桶统计总数与已识别数
    let mut date_photo_indices: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut date_recognized_count: HashMap<String, usize> = HashMap::new();
    let mut photo_times: Vec<(String, Option<u32>)> = Vec::with_capacity(state.items.len());
    let mut total_recognized_photos = 0usize;

    for (idx, meta) in state.items.iter().enumerate() {
        let (day, minute) = extract_date_from_meta(meta);
        photo_times.push((day.clone(), minute));
        date_photo_indices.entry(day.clone()).or_default().push(idx);
        let has_species = !meta.subjects.is_empty()
            || meta
                .taxon_name
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty() && s != "<未识别>");
        if has_species && meta.recognition_status != Some(RecognitionStatus::Unrecognized) {
            total_recognized_photos += 1;
            *date_recognized_count.entry(day).or_insert(0) += 1;
        }
    }

    // 日期列表按降序（最新拍摄日在最前，「日期未知」排最后）
    let mut available_dates: Vec<String> = date_photo_indices.keys().cloned().collect();
    available_dates.sort_by(|a, b| {
        if a == "日期未知" {
            std::cmp::Ordering::Greater
        } else if b == "日期未知" {
            std::cmp::Ordering::Less
        } else {
            b.cmp(a)
        }
    });

    let active_date = match req_date {
        Some("all") => "all".to_owned(),
        Some(d) if date_photo_indices.contains_key(d) => d.to_owned(),
        _ => available_dates
            .first()
            .cloned()
            .unwrap_or_else(|| "all".to_owned()),
    };

    let target_indices: Vec<usize> = if active_date == "all" {
        (0..state.items.len()).collect()
    } else {
        date_photo_indices
            .get(&active_date)
            .cloned()
            .unwrap_or_default()
    };

    // 2. 推导本次行程起止时间与地理范围
    let mut min_minute: Option<u32> = None;
    let mut max_minute: Option<u32> = None;
    for &idx in &target_indices {
        if let Some(m) = photo_times[idx].1 {
            min_minute = Some(min_minute.map_or(m, |cur| cur.min(m)));
            max_minute = Some(max_minute.map_or(m, |cur| cur.max(m)));
        }
    }
    let start_time = min_minute.map(format_hm);
    let end_time = max_minute.map(format_hm);
    let duration_min = match (min_minute, max_minute) {
        (Some(s), Some(e)) if e > s => Some(e - s),
        _ => None,
    };

    let (auto_prov, auto_city, auto_dist, auto_loc, avg_coord) =
        infer_trip_region_from_photos(state, &target_indices);
    let eff_province = req_province.or(auto_prov);
    let eff_city = req_city.or(auto_city);
    let eff_district = req_district.or(auto_dist);

    let region_query = RegionQuery {
        country_code: Some(state.app_config.recognition_country.clone()),
        province: eff_province.clone(),
        city: eff_city.clone(),
        district: eff_district.clone(),
        county_code: req_county_code,
    };
    let rarity_idx = current_rarity_index(&state.app_config.plugins);
    let (scope_level, scope_label) = rarity_idx.resolve_effective_scope(&region_query);

    // 3. 查询全局已确认名录（判断是否为个人生涯新种 Lifer）
    let confirmed_keys: HashSet<String> = state
        .global_db
        .as_ref()
        .and_then(|db| db.birding_confirmed().ok())
        .map(|list| list.into_iter().map(|it| it.species_key).collect())
        .unwrap_or_default();

    let dir_key = dir_exclusion_key(state);
    let excluded_set: HashSet<String> = excluded_trip_species_slot()
        .lock()
        .get(&(dir_key, active_date.clone()))
        .cloned()
        .unwrap_or_default();

    // 4. 聚合当日鸟种：同时计算「单张照片内同框最大只数」、置信度、人工核验状态与代表图
    let rt = state.app_config.recognition_review_threshold;
    let rg = state.app_config.recognition_review_gap_threshold;
    let prot_idx = ProtectionIndex::global();

    struct SpeciesAcc {
        species_key: String,
        name: String,
        latin_name: String,
        en_name: String,
        cn_protection: Option<String>,
        iucn: Option<String>,
        taxon_order: f64,
        photo_indices: Vec<usize>,
        max_per_frame: u32,
        max_conf: Option<u32>,
        min_conf: Option<u32>,
        any_needs_review: bool,
        all_human_verified: bool,
        any_human_verified: bool,
        is_lifer: bool,
        samples: Vec<(usize, u32, String, Option<String>)>,
    }

    let mut by_species: HashMap<String, SpeciesAcc> = HashMap::new();

    for &idx in &target_indices {
        let Some(meta) = state.items.get(idx) else {
            continue;
        };
        if meta.recognition_status == Some(RecognitionStatus::Unrecognized) {
            continue;
        }
        let photo_is_lifer = state.lifer_paths.contains(&meta.primary_path);
        let thumb_path = cached_thumb_abs_path(state, meta).map(|p| strip_windows_verbatim_path(&p));
        let clean_path = strip_windows_verbatim_path(&meta.primary_path);

        // 统计本张照片内每个物种同时出现的只数（同框最大只数口径）
        let mut frame_counts: HashMap<String, (u32, String, String, Option<u32>, bool, bool)> =
            HashMap::new();

        if !meta.subjects.is_empty() {
            for s in &meta.subjects {
                let disp = s.display_name.trim();
                let lat = s.latin_name.trim();
                if (disp.is_empty() || disp == "<未识别>") && lat.is_empty() {
                    continue;
                }
                let resolved_lat = if !lat.is_empty() {
                    lat.to_owned()
                } else {
                    prot_idx.latin_for_cn(disp).unwrap_or("").to_owned()
                };
                let key = canonical_species_key(
                    if !disp.is_empty() { disp } else { &resolved_lat },
                    (!resolved_lat.is_empty()).then_some(resolved_lat.as_str()),
                );
                if key.is_empty() {
                    continue;
                }
                let conf = s.confidence.and_then(normalize_conf_pct);
                let nr = s.needs_review(rt, rg);
                let ver = s.verified || meta.human_verified;
                let entry = frame_counts.entry(key).or_insert_with(|| {
                    (
                        0,
                        if !disp.is_empty() {
                            disp.to_owned()
                        } else {
                            resolved_lat.clone()
                        },
                        resolved_lat.clone(),
                        conf,
                        nr,
                        ver,
                    )
                });
                entry.0 += 1;
                if conf > entry.3 {
                    entry.3 = conf;
                }
                if nr {
                    entry.4 = true;
                }
                if ver {
                    entry.5 = true;
                }
            }
        } else if let Some(taxon) = meta
            .taxon_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<未识别>")
        {
            let resolved_lat = prot_idx.latin_for_cn(taxon).unwrap_or("").to_owned();
            let key = canonical_species_key(
                taxon,
                (!resolved_lat.is_empty()).then_some(resolved_lat.as_str()),
            );
            if !key.is_empty() {
                let conf = meta.taxon_confidence.and_then(normalize_conf_pct);
                let nr = meta.recognition_status == Some(RecognitionStatus::NeedsReview);
                let ver = meta.human_verified;
                frame_counts.insert(
                    key,
                    (1, taxon.to_owned(), resolved_lat, conf, nr, ver),
                );
            }
        }

        for (key, (in_frame_cnt, disp, lat, conf, nr, ver)) in frame_counts {
            let acc = by_species.entry(key.clone()).or_insert_with(|| {
                let detail = get_species_detail(
                    if !lat.is_empty() { &lat } else { &disp },
                    TaxonomyScheme::Default,
                );
                let final_name = detail
                    .as_ref()
                    .map(|d| d.zh_name.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&disp)
                    .to_owned();
                let final_latin = detail
                    .as_ref()
                    .map(|d| d.scientific_name.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&lat)
                    .to_owned();
                let en_name = detail
                    .as_ref()
                    .map(|d| d.en_name.clone())
                    .unwrap_or_default();
                let cn_protection = detail.as_ref().and_then(|d| d.cn_protection.clone());
                let iucn = detail.as_ref().and_then(|d| d.iucn.clone());
                let taxon_order = lookup_taxon_order(if !final_latin.is_empty() {
                    &final_latin
                } else {
                    &final_name
                })
                .unwrap_or(f64::MAX);
                let is_lifer = photo_is_lifer
                    || (!confirmed_keys.is_empty() && !confirmed_keys.contains(&key));
                SpeciesAcc {
                    species_key: key.clone(),
                    name: final_name,
                    latin_name: final_latin,
                    en_name,
                    cn_protection,
                    iucn,
                    taxon_order,
                    photo_indices: Vec::new(),
                    max_per_frame: 1,
                    max_conf: None,
                    min_conf: None,
                    any_needs_review: false,
                    all_human_verified: true,
                    any_human_verified: false,
                    is_lifer,
                    samples: Vec::new(),
                }
            });

            acc.photo_indices.push(idx);
            if in_frame_cnt > acc.max_per_frame {
                acc.max_per_frame = in_frame_cnt;
            }
            if let Some(c) = conf {
                acc.max_conf = Some(acc.max_conf.map_or(c, |cur| cur.max(c)));
                acc.min_conf = Some(acc.min_conf.map_or(c, |cur| cur.min(c)));
            }
            if nr && !ver {
                acc.any_needs_review = true;
            }
            if ver {
                acc.any_human_verified = true;
            } else {
                acc.all_human_verified = false;
            }
            if photo_is_lifer {
                acc.is_lifer = true;
            }
            acc.samples
                .push((idx, conf.unwrap_or(0), clean_path.clone(), thumb_path.clone()));
        }
    }

    // 5. 计算每个物种的少见度、核对分级、优先级分数并序列化
    struct BuiltSpecies {
        tier_rank: u8,
        priority_score: u32,
        taxon_order: f64,
        photo_count: usize,
        name: String,
        excluded: bool,
        json: JsonValue,
    }

    let review_threshold_pct = rt.round().clamp(1.0, 99.0) as u32;
    let mut active_items: Vec<BuiltSpecies> = Vec::new();
    let mut excluded_items: Vec<BuiltSpecies> = Vec::new();
    let mut priority_count = 0usize;
    let mut priority_unverified_count = 0usize;
    let mut low_conf_count = 0usize;
    let mut common_count = 0usize;

    for (_, mut acc) in by_species {
        let excluded = excluded_set.contains(&acc.species_key);
        let rarity: RarityAssessment = if !acc.latin_name.is_empty() {
            rarity_idx.assess(&acc.latin_name, &region_query)
        } else {
            RarityAssessment::unknown()
        };

        let prot_score = protection_rank(acc.cn_protection.as_deref(), acc.iucn.as_deref());
        let rare_score = rarity_rank(rarity.level);
        let lifer_score = if acc.is_lifer { 55 } else { 0 };
        let is_high_value =
            prot_score > 0 || rarity.level.needs_priority_review() || acc.is_lifer;
        let is_low_conf = !acc.any_human_verified
            && (acc.any_needs_review
                || acc
                    .max_conf
                    .is_some_and(|c| c < review_threshold_pct));

        let (tier, tier_rank) = if is_high_value {
            ("priority", 0u8)
        } else if is_low_conf {
            ("low_confidence", 1u8)
        } else {
            ("common", 2u8)
        };

        if !excluded {
            match tier {
                "priority" => {
                    priority_count += 1;
                    if !acc.any_human_verified {
                        priority_unverified_count += 1;
                    }
                }
                "low_confidence" => low_conf_count += 1,
                _ => common_count += 1,
            }
        }

        // 代表图按置信度降序取 1 主图 + 最多 3 小图
        acc.samples.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let samples_json: Vec<JsonValue> = acc
            .samples
            .iter()
            .take(4)
            .map(|(item_idx, conf, path, thumb)| {
                let mut s = serde_json::Map::new();
                s.insert("itemIndex".into(), JsonValue::from(*item_idx as u64));
                s.insert("path".into(), JsonValue::from(path.as_str()));
                s.insert("thumbPath".into(), opt_str_json(thumb.as_deref()));
                s.insert("confidence".into(), JsonValue::from(*conf as u64));
                JsonValue::Object(s)
            })
            .collect();

        let mut reasons: Vec<String> = Vec::new();
        if let Some(ref p) = acc.cn_protection {
            reasons.push(p.clone());
        }
        if let Some(ref iu) = acc.iucn
            && matches!(
                iu.trim().to_ascii_uppercase().as_str(),
                "CR" | "EN" | "VU" | "EW" | "EX"
            )
        {
            reasons.push(format!("IUCN {}", iu.trim().to_ascii_uppercase()));
        }
        if let Some(ref rb) = rarity.badge {
            reasons.push(rb.clone());
        }
        if acc.is_lifer {
            reasons.push("新种".to_owned());
        }
        if is_low_conf {
            if let Some(c) = acc.max_conf {
                reasons.push(format!("低置信 {c}%"));
            } else {
                reasons.push("待复核".to_owned());
            }
        }

        let priority_score = prot_score
            .max(rare_score)
            .max(lifer_score)
            + (if prot_score > 0 && rare_score > 0 { 15 } else { 0 })
            + (if acc.any_human_verified { 0 } else { 5 });

        let mut obj = serde_json::Map::new();
        obj.insert("speciesKey".into(), JsonValue::from(acc.species_key.as_str()));
        obj.insert("name".into(), JsonValue::from(acc.name.as_str()));
        obj.insert("latinName".into(), JsonValue::from(acc.latin_name.as_str()));
        obj.insert("enName".into(), JsonValue::from(acc.en_name.as_str()));
        obj.insert("tier".into(), JsonValue::from(tier));
        obj.insert("priorityScore".into(), JsonValue::from(priority_score as u64));
        obj.insert("cnProtection".into(), opt_str_json(acc.cn_protection.as_deref()));
        obj.insert("iucn".into(), opt_str_json(acc.iucn.as_deref()));
        obj.insert("isLifer".into(), JsonValue::from(acc.is_lifer));
        obj.insert("rarityLevel".into(), JsonValue::from(rarity.level.as_str()));
        obj.insert("rarityBadge".into(), opt_str_json(rarity.badge.as_deref()));
        obj.insert("rarityCount".into(), JsonValue::from(rarity.record_count as u64));
        obj.insert(
            "rarityScopeLabel".into(),
            opt_str_json((!rarity.scope_label.is_empty()).then_some(rarity.scope_label.as_str())),
        );
        obj.insert("photoCount".into(), JsonValue::from(acc.photo_indices.len() as u64));
        obj.insert("suggestedCount".into(), JsonValue::from(acc.max_per_frame.max(1) as u64));
        obj.insert(
            "maxConfidence".into(),
            match acc.max_conf {
                Some(c) => JsonValue::from(c as u64),
                None => JsonValue::Null,
            },
        );
        obj.insert("lowConfidence".into(), JsonValue::from(is_low_conf));
        obj.insert("humanVerified".into(), JsonValue::from(acc.any_human_verified));
        obj.insert("defaultIncluded".into(), JsonValue::from(!excluded));
        obj.insert("excluded".into(), JsonValue::from(excluded));
        obj.insert(
            "reasons".into(),
            JsonValue::Array(reasons.into_iter().map(JsonValue::from).collect()),
        );
        obj.insert("samples".into(), JsonValue::Array(samples_json));

        let built = BuiltSpecies {
            tier_rank,
            priority_score,
            taxon_order: acc.taxon_order,
            photo_count: acc.photo_indices.len(),
            name: acc.name,
            excluded,
            json: JsonValue::Object(obj),
        };
        if built.excluded {
            excluded_items.push(built);
        } else {
            active_items.push(built);
        }
    }

    active_items.sort_by(|a, b| {
        a.tier_rank
            .cmp(&b.tier_rank)
            .then_with(|| b.priority_score.cmp(&a.priority_score))
            .then_with(|| {
                if a.tier_rank == 2 {
                    a.taxon_order
                        .partial_cmp(&b.taxon_order)
                        .unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    b.photo_count.cmp(&a.photo_count)
                }
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    excluded_items.sort_by(|a, b| a.name.cmp(&b.name));

    let date_buckets_json: Vec<JsonValue> = available_dates
        .iter()
        .map(|d| {
            let mut b = serde_json::Map::new();
            b.insert("date".into(), JsonValue::from(d.as_str()));
            b.insert(
                "photoCount".into(),
                JsonValue::from(date_photo_indices.get(d).map_or(0, Vec::len) as u64),
            );
            b.insert(
                "recognizedCount".into(),
                JsonValue::from(date_recognized_count.get(d).copied().unwrap_or(0) as u64),
            );
            JsonValue::Object(b)
        })
        .collect();

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("currentDir".into(), opt_str_json((!current_dir_str.is_empty()).then_some(current_dir_str.as_str())));
    out.insert("isRemovable".into(), JsonValue::from(is_removable));
    out.insert("activeDate".into(), JsonValue::from(active_date));
    out.insert("dates".into(), JsonValue::Array(date_buckets_json));
    out.insert("totalPhotos".into(), JsonValue::from(target_indices.len() as u64));
    out.insert("totalRecognizedPhotos".into(), JsonValue::from(total_recognized_photos as u64));
    out.insert("startTime".into(), opt_str_json(start_time.as_deref()));
    out.insert("endTime".into(), opt_str_json(end_time.as_deref()));
    out.insert(
        "durationMin".into(),
        match duration_min {
            Some(d) => JsonValue::from(d as u64),
            None => JsonValue::Null,
        },
    );
    out.insert("province".into(), opt_str_json(eff_province.as_deref()));
    out.insert("city".into(), opt_str_json(eff_city.as_deref()));
    out.insert("district".into(), opt_str_json(eff_district.as_deref()));
    out.insert("locationName".into(), opt_str_json(auto_loc.as_deref()));
    out.insert(
        "lat".into(),
        match avg_coord {
            Some((la, _)) => JsonValue::from(la),
            None => JsonValue::Null,
        },
    );
    out.insert(
        "lng".into(),
        match avg_coord {
            Some((_, lo)) => JsonValue::from(lo),
            None => JsonValue::Null,
        },
    );
    out.insert("rarityScopeLevel".into(), JsonValue::from(scope_level.as_str()));
    out.insert(
        "rarityScopeLabel".into(),
        opt_str_json((!scope_label.is_empty()).then_some(scope_label.as_str())),
    );
    out.insert("priorityCount".into(), JsonValue::from(priority_count as u64));
    out.insert(
        "priorityUnverifiedCount".into(),
        JsonValue::from(priority_unverified_count as u64),
    );
    out.insert("lowConfidenceCount".into(), JsonValue::from(low_conf_count as u64));
    out.insert("commonCount".into(), JsonValue::from(common_count as u64));
    out.insert("excludedCount".into(), JsonValue::from(excluded_items.len() as u64));
    out.insert(
        "species".into(),
        JsonValue::Array(active_items.into_iter().map(|b| b.json).collect()),
    );
    out.insert(
        "excluded".into(),
        JsonValue::Array(excluded_items.into_iter().map(|b| b.json).collect()),
    );
    JsonValue::Object(out)
}

fn meta_matches_key(meta: &photo_domain::CaptureMeta, target_key: &str) -> bool {
    let prot_idx = ProtectionIndex::global();
    if let Some(ref name) = meta.taxon_name {
        let lat = prot_idx.latin_for_cn(name);
        if canonical_species_key(name, lat) == target_key
            || canonical_species_key(name, None) == target_key
        {
            return true;
        }
    }
    meta.subjects.iter().any(|s| {
        let lat = (!s.latin_name.trim().is_empty())
            .then_some(s.latin_name.trim())
            .or_else(|| prot_idx.latin_for_cn(&s.display_name));
        canonical_species_key(&s.display_name, lat) == target_key
            || canonical_species_key(&s.display_name, None) == target_key
    })
}

fn synthesize_recognition_from_meta(meta: &photo_domain::CaptureMeta) -> Recognition {
    let prot_idx = ProtectionIndex::global();
    let subjects: Vec<photo_domain::SubjectRecognition> = meta
        .subjects
        .iter()
        .map(|s| {
            let lat = (!s.latin_name.trim().is_empty())
                .then_some(s.latin_name.trim())
                .or_else(|| prot_idx.latin_for_cn(&s.display_name));
            let taxon = TaxonMatch::custom(&s.display_name, lat);
            photo_domain::SubjectRecognition {
                index: s.index,
                bbox: s.bbox,
                taxon,
                class_index: None,
                confidence: s.confidence,
                candidates: Vec::new(),
                failure: s.failure,
                source: s.source,
                verified: s.verified,
                backend: None,
            }
        })
        .collect();
    let top_taxon = subjects
        .first()
        .and_then(|s| s.taxon.clone())
        .or_else(|| {
            meta.taxon_name.as_deref().and_then(|n| {
                TaxonMatch::custom(n, prot_idx.latin_for_cn(n))
            })
        });
    Recognition {
        status: meta.recognition_status.unwrap_or(RecognitionStatus::Confirmed),
        taxon: top_taxon,
        confidence: meta.taxon_confidence,
        bbox: meta.taxon_bbox,
        failure_stage: photo_domain::RecognitionFailureStage::None,
        recognized_at: now_iso_utc(),
        subjects,
        human_verified: meta.human_verified,
        ..Default::default()
    }
}

/// 行程内物种核对动作：`confirm` / `reassign` / `exclude` / `unexclude`。
pub fn decide_trip_species_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let Some(action) = val.get("action").and_then(JsonValue::as_str) else {
        return error_json("缺少 action 字段");
    };
    let Some(species_key_raw) = val
        .get("speciesKey")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return error_json("缺少 speciesKey 字段");
    };
    let date_filter = val
        .get("date")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all")
        .to_owned();
    let target_key = canonical_species_key(species_key_raw, None);

    match action {
        "exclude" | "unexclude" => {
            let dir_key = store.read(dir_exclusion_key);
            let mut guard = excluded_trip_species_slot().lock();
            let set = guard.entry((dir_key, date_filter)).or_default();
            if action == "exclude" {
                set.insert(target_key.clone());
            } else {
                set.remove(&target_key);
            }
            drop(guard);
            store.apply(|state| {
                state.bump_library_content_revision();
                ((), Applied::domain(RevisionDomain::View))
            });
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(true));
            out.insert("action".into(), JsonValue::from(action));
            out.insert("speciesKey".into(), JsonValue::from(target_key));
            return JsonValue::Object(out);
        }
        "confirm" | "reassign" => {}
        other => return error_json(format!("不支持的行程核对动作: {other}")),
    }

    let reassign_taxon = if action == "reassign" {
        let Some(target_cn) = val
            .get("targetSpecies")
            .or_else(|| val.get("targetCn"))
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return error_json("reassign 缺少 targetSpecies");
        };
        let target_lat = val
            .get("targetLatin")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                ProtectionIndex::global()
                    .latin_for_cn(target_cn)
                    .map(str::to_owned)
            });
        match TaxonMatch::custom(target_cn, target_lat.as_deref()) {
            Some(t) => Some(t),
            None => return error_json("无效目标物种"),
        }
    } else {
        None
    };

    let affected = store.apply(|state| {
        let is_removable = state.is_current_dir_removable();
        let cur_dir = state.current_dir.clone();
        let mut count = 0usize;

        for meta in &mut state.items {
            if date_filter != "all" {
                let (day, _) = extract_date_from_meta(meta);
                if day != date_filter {
                    continue;
                }
            }
            if !meta_matches_key(meta, &target_key) {
                continue;
            }
            let rel_path =
                pitta_state::state::rel_path_for_capture(cur_dir.as_deref(), &meta.primary_path);
            let mut rec = if !is_removable {
                state
                    .folder_db
                    .as_ref()
                    .and_then(|db| db.get_recognition(&rel_path).ok().flatten())
                    .unwrap_or_else(|| synthesize_recognition_from_meta(meta))
            } else {
                synthesize_recognition_from_meta(meta)
            };

            if action == "confirm" {
                for s in &mut rec.subjects {
                    let s_lat = s.taxon.as_ref().map(|t| t.latin_name.as_str());
                    let s_disp = s.taxon.as_ref().map(|t| t.display_name()).unwrap_or_default();
                    if canonical_species_key(&s_disp, s_lat) == target_key
                        || canonical_species_key(&s_disp, None) == target_key
                    {
                        s.verified = true;
                        s.failure = photo_domain::RecognitionFailureStage::None;
                    }
                }
                rec.status = RecognitionStatus::Confirmed;
                rec.failure_stage = photo_domain::RecognitionFailureStage::None;
                rec.human_verified = true;
                rec.recognized_at = now_iso_utc();
            } else if let Some(ref new_taxon) = reassign_taxon {
                let matching_indices: Vec<u32> = rec
                    .subjects
                    .iter()
                    .filter(|s| {
                        let s_lat = s.taxon.as_ref().map(|t| t.latin_name.as_str());
                        let s_disp = s.taxon.as_ref().map(|t| t.display_name()).unwrap_or_default();
                        canonical_species_key(&s_disp, s_lat) == target_key
                            || canonical_species_key(&s_disp, None) == target_key
                    })
                    .map(|s| s.index)
                    .collect();
                if !matching_indices.is_empty() {
                    for sidx in matching_indices {
                        let _ = rec.set_subject_manual_taxon(sidx, new_taxon.clone());
                    }
                } else {
                    let _ = rec.apply_manual_species(None, new_taxon.clone());
                }
                rec.human_verified = true;
                rec.status = RecognitionStatus::Confirmed;
                rec.recognized_at = now_iso_utc();
            }

            meta.enrich_with_recognition(&rec);
            if is_removable {
                save_removable_recognition(Path::new(&meta.primary_path), &rec);
            } else {
                if let Some(fdb) = state.folder_db.as_ref() {
                    let _ = fdb.upsert_recognition(&rel_path, &rec);
                }
                if let (Some(gdb), Some(dir)) = (state.global_db.as_ref(), cur_dir.as_deref()) {
                    let (folder_str, file_rel) =
                        photo_engine::global_db::canonical_photo_key(dir, &rel_path);
                    let rows = photo_engine::global_db::SpeciesRow::from_recognition_with_geo(
                        &folder_str,
                        &file_rel,
                        &rec,
                        meta.date_taken.as_deref(),
                        meta.gps_lat,
                        meta.gps_lon,
                        None,
                        None,
                    );
                    let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
                }
            }
            count += 1;
        }

        if count > 0 {
            // 本地硬盘目录同步更新 species_decision，确保与生涯名录一致
            if !is_removable
                && action == "confirm"
                && let Some(gdb) = state.global_db.as_ref()
            {
                let _ = gdb.accept_species(&target_key, None, &now_iso_utc());
            }
            state.refresh_lifer_highlights();
            state.bump_library_content_revision();
            state.recompute_pipeline();
            crate::host_library::sync_snapshot_from_state(state);
            let msg = if action == "confirm" {
                format!("已核对确认（{count} 张）")
            } else {
                format!(
                    "已改判为 {}（{count} 张）",
                    reassign_taxon
                        .as_ref()
                        .map(|t| t.display_name())
                        .unwrap_or_default()
                )
            };
            state.set_status_message(msg.clone());
            let mut ap = Applied::domain(RevisionDomain::Library);
            ap.insert(RevisionDomain::Pipeline);
            ap.insert(RevisionDomain::Lifer);
            ap.insert(RevisionDomain::View);
            ap.push_notice(Notice::Status { text: msg });
            (count, ap)
        } else {
            (0, Applied::none())
        }
    });

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("action".into(), JsonValue::from(action));
    out.insert("affectedPhotos".into(), JsonValue::from(affected as u64));
    JsonValue::Object(out)
}

fn default_trip_export_dir(state: &State) -> PathBuf {
    if let Some(cur) = state.current_dir.as_deref()
        && !state.is_current_dir_removable()
        && cur.is_dir()
    {
        return cur.to_path_buf();
    }
    if let Some(desktop) = dirs::desktop_dir() {
        return desktop;
    }
    if let Some(docs) = dirs::document_dir() {
        return docs;
    }
    std::env::temp_dir()
}

/// 一站式导出本次观鸟行程单（eBird CSV / 观鸟记录中心 XLSX & CSV / 离线 HTML）+ 可选写入本地观鸟台账。
pub fn export_trip_checklist_on(store: &StateStore, params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let format = val
        .get("format")
        .and_then(JsonValue::as_str)
        .unwrap_or("ebird_csv")
        .trim()
        .to_ascii_lowercase();
    let date = val
        .get("date")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all" && *s != "日期未知")
        .map(str::to_owned)
        .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
    let start_time = val
        .get("startTime")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let end_time = val
        .get("endTime")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let duration_min = val
        .get("durationMin")
        .and_then(JsonValue::as_u64)
        .map(|n| n.min(u32::MAX as u64) as u32);
    let location_name = val
        .get("locationName")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let province = val
        .get("province")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let city = val
        .get("city")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let district = val
        .get("district")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let lat = val.get("lat").and_then(JsonValue::as_f64);
    let lon = val
        .get("lng")
        .or_else(|| val.get("lon"))
        .and_then(JsonValue::as_f64);
    let protocol = val
        .get("protocol")
        .and_then(JsonValue::as_str)
        .unwrap_or("Stationary")
        .trim()
        .to_owned();
    let observers = val
        .get("observers")
        .and_then(JsonValue::as_u64)
        .unwrap_or(1)
        .max(1) as u32;
    let all_obs_reported = read_bool_field(&val, &["allObsReported", "all_obs_reported"], true);
    let distance_km = val.get("distanceKm").and_then(JsonValue::as_f64);
    let checklist_comments = val
        .get("comments")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let fuzz_sensitive_coords =
        read_bool_field(&val, &["fuzzSensitive", "fuzz_sensitive_coords"], true);
    let record_to_ledger = read_bool_field(&val, &["recordToLedger", "record_to_ledger"], false);

    let Some(raw_items) = val.get("items").and_then(JsonValue::as_array) else {
        return error_json("缺少待导出鸟种明细 items");
    };
    let mut items: Vec<TripSpeciesItem> = Vec::with_capacity(raw_items.len());
    for row in raw_items {
        if row.get("included").and_then(JsonValue::as_bool) == Some(false) {
            continue;
        }
        let cn = row
            .get("name")
            .or_else(|| row.get("speciesCn"))
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let sci = row
            .get("latinName")
            .or_else(|| row.get("speciesSci"))
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let en = row
            .get("enName")
            .or_else(|| row.get("speciesEn"))
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if cn.is_empty() && sci.is_empty() && en.is_empty() {
            continue;
        }
        let count = match row.get("count") {
            Some(JsonValue::String(s)) if s.trim().eq_ignore_ascii_case("x") => None,
            Some(JsonValue::String(s)) => s.trim().parse::<u32>().ok().map(|n| n.max(1)),
            Some(v) => v.as_u64().map(|n| (n.max(1).min(u32::MAX as u64)) as u32),
            None => Some(1),
        };
        let note = row
            .get("note")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        items.push(TripSpeciesItem {
            species_cn: cn,
            species_sci: sci,
            species_en: en,
            count,
            note,
        });
    }
    if items.is_empty() {
        return error_json("没有勾选任何可导出的鸟种");
    }

    let meta = TripChecklistMeta {
        date: date.clone(),
        start_time,
        end_time,
        duration_min,
        location_name: location_name.clone(),
        province: province.clone(),
        city: city.clone(),
        district: district.clone(),
        lat,
        lon,
        protocol,
        observers,
        all_obs_reported,
        distance_km,
        checklist_comments,
        fuzz_sensitive_coords,
    };

    let dest_dir = val
        .get("outputDir")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(strip_windows_verbatim_path(s)))
        .unwrap_or_else(|| store.read(default_trip_export_dir));
    let explicit_path = val
        .get("outputPath")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(strip_windows_verbatim_path(s)));

    let date_compact = date.replace('-', "");
    let (default_file_name, write_res): (String, Result<(PathBuf, usize), String>) =
        match format.as_str() {
            "birdreport_xlsx" | "xlsx" => {
                let name = format!("观鸟行程单_记录中心_{date_compact}.xlsx");
                let dest = explicit_path.unwrap_or_else(|| dest_dir.join(&name));
                let r = export_trip_birdreport_xlsx_to_file(&meta, &items, &dest)
                    .map(|cnt| (dest, cnt));
                (name, r)
            }
            "birdreport_csv" => {
                let name = format!("观鸟行程单_记录中心_{date_compact}.csv");
                let dest = explicit_path.unwrap_or_else(|| dest_dir.join(&name));
                let bytes = format_trip_birdreport_csv(&meta, &items);
                let r = write_bytes_to_file(&dest, &bytes).map(|()| (dest, items.len()));
                (name, r)
            }
            "html_report" | "html" => {
                let name = format!("观鸟行程报告_{date_compact}.html");
                let dest = explicit_path.unwrap_or_else(|| dest_dir.join(&name));
                let obs: Vec<HtmlReportObservation> = items
                    .iter()
                    .map(|it| HtmlReportObservation {
                        sci_name: it.species_sci.clone(),
                        zh_name: Some(it.species_cn.clone()),
                        en_name: (!it.species_en.is_empty()).then(|| it.species_en.clone()),
                        observed_at: Some(meta.date.clone()),
                        location_name: (!meta.location_name.is_empty())
                            .then(|| meta.location_name.clone()),
                        province: (!meta.province.is_empty()).then(|| meta.province.clone()),
                        lat: meta.lat,
                        lng: meta.lon,
                        count: Some(it.count.unwrap_or(1)),
                        notes: it.note.clone(),
                        ..HtmlReportObservation::default()
                    })
                    .collect();
                let opts = HtmlReportOptions {
                    title: Some(if meta.location_name.is_empty() {
                        format!("{} 观鸟行程报告", meta.date)
                    } else {
                        format!("{} {} 观鸟行程报告", meta.date, meta.location_name)
                    }),
                    fuzz_sensitive_coords: meta.fuzz_sensitive_coords,
                    ..HtmlReportOptions::default()
                };
                let r = generate_html_report_to_file(&obs, &opts, &dest)
                    .map(|res| (dest, res.species_count))
                    .map_err(|e| format!("生成离线 HTML 报告失败: {e}"));
                (name, r)
            }
            _ => {
                let name = format!("观鸟行程单_eBird_{date_compact}.csv");
                let dest = explicit_path.unwrap_or_else(|| dest_dir.join(&name));
                let bytes = format_trip_ebird_csv(&meta, &items);
                let r = write_bytes_to_file(&dest, &bytes).map(|()| (dest, items.len()));
                (name, r)
            }
        };

    let (written_path, exported_rows) = match write_res {
        Ok(pair) => pair,
        Err(err) => return error_json(err),
    };

    // 可选：同步记入本地观鸟台账（供直接拔卡不拷原图的用户保留生涯鸟种记录，自动与已有照片去重）
    let mut ledger_inserted = 0usize;
    if record_to_ledger
        && let Some(gdb) = store.read(|s| s.global_db.clone())
    {
        let now = now_iso_utc();
        let loc_label = if !meta.location_name.is_empty() {
            meta.location_name.clone()
        } else {
            let mut parts = Vec::new();
            if !meta.province.is_empty() {
                parts.push(meta.province.as_str());
            }
            if !meta.city.is_empty() && meta.city != meta.province {
                parts.push(meta.city.as_str());
            }
            if !meta.district.is_empty() {
                parts.push(meta.district.as_str());
            }
            parts.join(" ")
        };
        let sightings: Vec<photo_engine::global_db::ImportedSighting> = items
            .iter()
            .map(|it| {
                let sp_key = if !it.species_sci.is_empty() {
                    normalize_scientific_name(&it.species_sci).to_ascii_lowercase()
                } else {
                    it.species_cn.to_lowercase()
                };
                photo_engine::global_db::ImportedSighting {
                    id: 0,
                    source: "pitta_trip".to_owned(),
                    dedup_key: format!(
                        "pitta_trip|{}|{}|{}",
                        sp_key,
                        meta.date,
                        loc_label.to_lowercase()
                    ),
                    species_cn: if !it.species_cn.is_empty() {
                        it.species_cn.clone()
                    } else {
                        it.species_sci.clone()
                    },
                    latin_name: it.species_sci.clone(),
                    en_name: it.species_en.clone(),
                    obs_date: meta.date.clone(),
                    count: it.count.unwrap_or(1).max(1),
                    province: meta.province.clone(),
                    location_name: loc_label.clone(),
                    lat: meta.lat,
                    lon: meta.lon,
                    submission_id: String::new(),
                    note: it.note.clone().unwrap_or_default(),
                    imported_at: now.clone(),
                }
            })
            .collect();
        if let Ok(stats) = gdb.insert_imported_sightings(&sightings, true) {
            ledger_inserted = stats.inserted;
        }
    }

    let path_str = strip_windows_verbatim_path(&written_path.to_string_lossy());
    let msg = if ledger_inserted > 0 {
        format!("已导出 {default_file_name}（{exported_rows} 种，同步入账 {ledger_inserted} 条）")
    } else {
        format!("已导出 {default_file_name}（{exported_rows} 种）")
    };
    store.apply(|state| {
        state.set_status_message(msg.clone());
        let mut ap = Applied::domain(RevisionDomain::View);
        if ledger_inserted > 0 {
            ap.insert(RevisionDomain::Library);
            ap.insert(RevisionDomain::Lifer);
        }
        ap.push_notice(Notice::Status { text: msg.clone() });
        ((), ap)
    });

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("outputPath".into(), JsonValue::from(path_str));
    out.insert("rows".into(), JsonValue::from(exported_rows as u64));
    out.insert("ledgerInserted".into(), JsonValue::from(ledger_inserted as u64));
    JsonValue::Object(out)
}

fn write_bytes_to_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建导出目录失败 ({}): {e}", parent.display()))?;
    }
    std::fs::write(dest, bytes).map_err(|e| format!("写入文件失败 ({}): {e}", dest.display()))
}

// ---------------------------------------------------------------------------
// 4. 插件状态与名录包热更新（支持本地导入 / URL 在线更新 / 恢复内置）
// ---------------------------------------------------------------------------

fn status_json_for(plugins_cfg: &photo_config::PluginsConfig) -> JsonValue {
    let mut guard = rarity_cache_slot().write();
    if guard.is_none() {
        *guard = Some(load_rarity_state_fresh(plugins_cfg));
    }
    let loaded = guard.as_ref().expect("rarity state initialized");
    let meta: &RarityAssetMeta = loaded.index.meta();
    let has_override = override_rarity_pack_path().is_file();

    let ext_rarity: Vec<JsonValue> = loaded
        .external_rarity_providers
        .iter()
        .map(|p| {
            let mut o = serde_json::Map::new();
            o.insert("pluginId".into(), JsonValue::from(p.plugin_id.as_str()));
            o.insert("name".into(), JsonValue::from(p.name.as_str()));
            o.insert("version".into(), JsonValue::from(p.version.as_str()));
            o.insert("priority".into(), JsonValue::from(p.priority as i64));
            o.insert("hasAsset".into(), JsonValue::from(p.asset_path.is_some()));
            JsonValue::Object(o)
        })
        .collect();
    let ext_exporters: Vec<JsonValue> = loaded
        .external_record_exporters
        .iter()
        .map(|p| {
            let mut o = serde_json::Map::new();
            o.insert("pluginId".into(), JsonValue::from(p.plugin_id.as_str()));
            o.insert("name".into(), JsonValue::from(p.name.as_str()));
            o.insert("version".into(), JsonValue::from(p.version.as_str()));
            o.insert("priority".into(), JsonValue::from(p.priority as i64));
            JsonValue::Object(o)
        })
        .collect();

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(PLUGIN_ID));
    out.insert("activeProviderId".into(), JsonValue::from(loaded.active_provider_id.as_str()));
    out.insert("activeProviderName".into(), JsonValue::from(loaded.active_provider_name.as_str()));
    out.insert("activeOrigin".into(), JsonValue::from(loaded.active_origin.as_str()));
    out.insert("hasOverridePack".into(), JsonValue::from(has_override));
    out.insert("assetVersion".into(), JsonValue::from(meta.version as u64));
    out.insert("assetSource".into(), JsonValue::from(meta.source.as_str()));
    out.insert("assetUpdatedAt".into(), JsonValue::from(meta.updated_at.as_str()));
    out.insert("speciesCount".into(), JsonValue::from(meta.species_count as u64));
    out.insert("countyCount".into(), JsonValue::from(meta.county_count as u64));
    out.insert("cityCount".into(), JsonValue::from(meta.city_count as u64));
    out.insert("provinceCount".into(), JsonValue::from(meta.province_count as u64));
    out.insert("extensionPoint".into(), JsonValue::from("taxonomy.rarity_provider"));
    out.insert("externalRarityProviders".into(), JsonValue::Array(ext_rarity));
    out.insert("externalRecordExporters".into(), JsonValue::Array(ext_exporters));
    JsonValue::Object(out)
}

fn install_rarity_pack_impl(params: JsonValue) -> JsonValue {
    let val = match parse_json_param(params) {
        Ok(v) => v,
        Err(e) => return error_json(e),
    };
    let bytes = if let Some(url) = val
        .get("url")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return error_json("名录更新地址须以 http:// 或 https:// 开头");
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        let mut resp = match agent.get(url).call() {
            Ok(r) => r,
            Err(e) => return error_json(format!("下载名录包失败: {e}")),
        };
        let mut buf = Vec::new();
        if let Err(e) = std::io::Read::take(resp.body_mut().as_reader(), 32 * 1024 * 1024)
            .read_to_end(&mut buf)
        {
            return error_json(format!("读取名录包响应失败: {e}"));
        }
        buf
    } else if let Some(path) = val
        .get("path")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let clean = strip_windows_verbatim_path(path);
        match std::fs::read(&clean) {
            Ok(b) => b,
            Err(e) => return error_json(format!("读取本地名录包失败: {e}")),
        }
    } else {
        return error_json("请提供本地路径 path 或远端地址 url");
    };

    let meta = match RegionalRarityIndex::validate_county_gzip_bytes(&bytes) {
        Ok(m) => m,
        Err(e) => return error_json(format!("名录包校验未通过: {e}")),
    };

    let dst = override_rarity_pack_path();
    if let Err(e) = write_bytes_to_file(&dst, &bytes) {
        return error_json(e);
    }
    invalidate_rarity_cache();

    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("speciesCount".into(), JsonValue::from(meta.species_count as u64));
    out.insert("countyCount".into(), JsonValue::from(meta.county_count as u64));
    out.insert("updatedAt".into(), JsonValue::from(meta.updated_at));
    JsonValue::Object(out)
}

fn reset_rarity_pack_impl() -> JsonValue {
    let dst = override_rarity_pack_path();
    if dst.is_file()
        && let Err(e) = std::fs::remove_file(&dst)
    {
        return error_json(format!("恢复内置名录失败: {e}"));
    }
    invalidate_rarity_cache();
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    JsonValue::Object(out)
}

/// TSX 侧调用的单日观鸟行程与地区少见度插件桥接模块。
#[module]
pub struct TripChecklistApi;

#[module]
impl TripChecklistApi {
    /// 获取内置插件与地区少见度提供者状态（含已发现的第三方 `taxonomy.rarity_provider` 插件）。
    pub fn status() -> JsonValue {
        let plugins_cfg = with_store(|store| store.read(|s| s.app_config.plugins.clone()));
        status_json_for(&plugins_cfg)
    }

    /// 汇总当前目录指定日期（默认最新一天）的鸟种清单、三层分级、县级少见度与行程元数据。
    pub fn summary(params: JsonValue) -> JsonValue {
        with_store(|store| store.read(|state| build_trip_summary_on(state, params)))
    }

    /// 查询省 / 市 / 区县三级行政区划选项（离线 2,748 区县名录直供）。
    pub fn admin_options(params: JsonValue) -> JsonValue {
        let val = match parse_json_param(params) {
            Ok(v) => v,
            Err(e) => return error_json(e),
        };
        let province = val
            .get("province")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let city = val
            .get("city")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let plugins_cfg = with_store(|store| store.read(|s| s.app_config.plugins.clone()));
        let idx = current_rarity_index(&plugins_cfg);
        let provinces = idx.list_provinces();
        let cities = province.map(|p| idx.list_cities(p)).unwrap_or_default();
        let counties = match (province, city) {
            (Some(p), Some(c)) => idx.list_counties(p, c),
            _ => Vec::new(),
        };
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert(
            "provinces".into(),
            JsonValue::Array(provinces.into_iter().map(JsonValue::from).collect()),
        );
        out.insert(
            "cities".into(),
            JsonValue::Array(cities.into_iter().map(JsonValue::from).collect()),
        );
        out.insert(
            "counties".into(),
            JsonValue::Array(counties.into_iter().map(JsonValue::from).collect()),
        );
        JsonValue::Object(out)
    }

    /// 对当前行程的指定物种执行核对动作（`confirm` / `reassign` / `exclude` / `unexclude`）。
    pub fn decide_species(params: JsonValue) -> JsonValue {
        with_store(|store| decide_trip_species_on(store, params))
    }

    /// 一站式导出观鸟行程单（`ebird_csv` / `birdreport_xlsx` / `birdreport_csv` / `html_report`）。
    pub fn export_checklist(params: JsonValue) -> JsonValue {
        with_store(|store| export_trip_checklist_on(store, params))
    }

    /// 热更新地区少见度名录包（支持本地 `.json.gz` 路径或远端 HTTP(S) URL，校验通过后即时生效）。
    pub fn install_rarity_pack(params: JsonValue) -> JsonValue {
        install_rarity_pack_impl(params)
    }

    /// 移除热更新覆盖包并恢复默认（第三方扩展插件或内置县级名录）。
    pub fn reset_rarity_pack() -> JsonValue {
        reset_rarity_pack_impl()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{
        BBox, Capture, CaptureMeta, ImageFormat, SourceFile, SubjectSource, SubjectSummary,
    };

    fn make_bird_photo(
        path: &Path,
        date_taken: &str,
        subjects: Vec<(&str, &str, f32, bool)>,
    ) -> CaptureMeta {
        let mut meta = CaptureMeta::from_capture(
            &Capture {
                base_name: path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("img")
                    .to_owned(),
                source_files: vec![SourceFile {
                    path: path.to_path_buf(),
                    format: ImageFormat::Jpeg,
                    file_size: Some(128),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.date_taken = Some(date_taken.to_owned());
        meta.recognition_status = Some(RecognitionStatus::Confirmed);
        if let Some((first_cn, _, first_conf, first_ver)) = subjects.first() {
            meta.taxon_name = Some((*first_cn).to_owned());
            meta.taxon_confidence = Some(*first_conf);
            meta.human_verified = *first_ver;
        }
        meta.subjects = subjects
            .into_iter()
            .enumerate()
            .map(|(i, (cn, lat, conf, ver))| SubjectSummary {
                index: i as u32,
                display_name: cn.to_owned(),
                latin_name: lat.to_owned(),
                confidence: Some(conf),
                bbox: BBox {
                    x1: 0.1,
                    y1: 0.1,
                    x2: 0.5,
                    y2: 0.5,
                },
                source: SubjectSource::Auto,
                verified: ver,
                failure: photo_domain::RecognitionFailureStage::None,
                gap_to_runner_up: Some(18.0),
                candidates: Vec::new(),
            })
            .collect();
        meta
    }

    #[test]
    fn test_trip_summary_tiers_county_rarity_and_max_per_frame_count() {
        let tmp = std::env::temp_dir().join(format!("pitta-trip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let mut st = State::new();
        st.persist_config = false;
        st.global_db = None;
        st.current_dir = Some(tmp.clone());
        st.app_config.recognition_country = "CN".to_owned();
        st.app_config.recognition_region = "江西省".to_owned();
        st.app_config.recognition_review_threshold = 60.0;

        // 1. 国家一级保护东方白鹳（1 张图同框 3 只）-> priority
        let p1 = make_bird_photo(
            &tmp.join("stork.jpg"),
            "2026:12:28 07:10:00",
            vec![
                ("东方白鹳", "Ciconia boyciana", 95.0, false),
                ("东方白鹳", "Ciconia boyciana", 91.0, false),
                ("东方白鹳", "Ciconia boyciana", 88.0, false),
            ],
        );
        // 2. 常见菜鸟白头鹎连拍 3 张（每张 1 只，高置信）-> common，suggestedCount 应为 1 而非 3！
        let p2 = make_bird_photo(
            &tmp.join("bulbul_1.jpg"),
            "2026:12:28 07:30:00",
            vec![("白头鹎", "Pycnonotus sinensis", 96.0, false)],
        );
        let p3 = make_bird_photo(
            &tmp.join("bulbul_2.jpg"),
            "2026:12:28 07:30:01",
            vec![("白头鹎", "Pycnonotus sinensis", 95.0, false)],
        );
        let p4 = make_bird_photo(
            &tmp.join("bulbul_3.jpg"),
            "2026:12:28 07:30:02",
            vec![("白头鹎", "Pycnonotus sinensis", 97.0, false)],
        );
        // 3. 低置信度常见种（棕背伯劳，置信 42% < 60%）-> low_confidence（轻提示，默认带出）
        let p5 = make_bird_photo(
            &tmp.join("shrike.jpg"),
            "2026:12:28 09:40:00",
            vec![("棕背伯劳", "Lanius schach", 42.0, false)],
        );
        // 4. 新建区无记录的稀罕迷鸟（大红鹳）-> priority
        let p6 = make_bird_photo(
            &tmp.join("flamingo.jpg"),
            "2026:12:28 10:15:00",
            vec![("大红鹳", "Phoenicopterus roseus", 90.0, false)],
        );
        st.items = vec![p1, p2, p3, p4, p5, p6];

        let summary = build_trip_summary_on(
            &st,
            serde_json::json!({
                "date": "2026-12-28",
                "province": "江西省",
                "city": "南昌市",
                "district": "新建区"
            }),
        );
        assert_eq!(summary["ok"].as_bool(), Some(true));
        assert_eq!(summary["startTime"].as_str(), Some("07:10"));
        assert_eq!(summary["endTime"].as_str(), Some("10:15"));
        assert_eq!(summary["durationMin"].as_u64(), Some(185));
        assert_eq!(summary["rarityScopeLevel"].as_str(), Some("county"));
        assert_eq!(summary["rarityScopeLabel"].as_str(), Some("新建区"));

        let list = summary["species"].as_array().unwrap();
        assert_eq!(list.len(), 4);

        let find = |cn: &str| list.iter().find(|r| r["name"].as_str() == Some(cn)).unwrap();
        let stork = find("东方白鹳");
        assert_eq!(stork["tier"].as_str(), Some("priority"));
        assert_eq!(stork["suggestedCount"].as_u64(), Some(3), "单张同框 3 只应估算为 3");

        let flamingo = find("大红鹳");
        assert_eq!(flamingo["tier"].as_str(), Some("priority"));
        assert_eq!(flamingo["rarityLevel"].as_str(), Some("not_recorded"));
        assert_eq!(flamingo["rarityBadge"].as_str(), Some("新建区无记录"));

        let shrike = find("棕背伯劳");
        assert_eq!(shrike["tier"].as_str(), Some("low_confidence"));
        assert_eq!(shrike["defaultIncluded"].as_bool(), Some(true));

        let bulbul = find("白头鹎");
        assert_eq!(bulbul["tier"].as_str(), Some("common"));
        assert_eq!(bulbul["photoCount"].as_u64(), Some(3));
        assert_eq!(bulbul["suggestedCount"].as_u64(), Some(1), "连拍 3 张单只白头鹎只数应为 1");
        assert_eq!(bulbul["defaultIncluded"].as_bool(), Some(true));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
