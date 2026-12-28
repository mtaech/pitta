//! 进程业务插件：离线足迹地图。
//!
//! 通过宿主 Socket 双向 JSON-RPC 2.0 通信；观测数据来自宿主通用服务
//! `host.library.global_stats`（全局统计）与 `host.library.observations`（当前目录兜底）。
//! 插件自身不直接访问图库数据库。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ImageSource, ListItem, SelectOption, SemanticTone, Spacing,
    TextStyle, Tone, UiEvent, UiNode, UiResponse,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Socket 进程插件协议版本（与宿主 `PROCESS_PROTOCOL_VERSION` 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-footprint";
const PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];
const VIEW_SLOT: &str = "map";
const ACTION_OPEN_MAP: &str = "view.open_map";
const JOB_REFRESH: &str = "footprint.refresh";
const SETTING_CLUSTER: &str = "cluster_nearby_points";
const SETTING_SOURCE_FILTER: &str = "source_filter";
const MAP_ASSET_NAME: &str = "china_map.png";
const MAP_PNG: &[u8] = include_bytes!("../assets/china_map.png");
const EMBEDDED_MAP_LAYER: &str = include_str!("../assets/map_layer.geojson");
const REFRESH_INTERVAL: Duration = Duration::from_secs(10);
const BACKGROUND_WAIT_TIMEOUT: Duration = Duration::from_secs(60);

/// 插件进程内存状态（最近一次足迹快照、筛选条件与异步刷新协调状态）。
pub struct FootprintState {
    snapshot: Option<Arc<Snapshot>>,
    source_filter: String,
    cluster_nearby: bool,
    filter_species: Option<String>,
    status: Option<String>,
    cached_folder: Option<String>,
    last_fetch_source: String,
    last_fetch_at: Option<Instant>,
    hotspots: Option<Arc<Vec<Hotspot>>>,
    settings_bootstrapped: bool,
    last_ctx_cluster: Option<bool>,
    last_ctx_source_filter: Option<String>,
    refresh_in_flight: bool,
    refresh_epoch: u64,
    completed_epoch: u64,
    rendered_jumps: HashMap<String, Option<(String, String)>>,
}

impl Default for FootprintState {
    fn default() -> Self {
        Self {
            snapshot: None,
            source_filter: "all".to_string(),
            cluster_nearby: true,
            filter_species: None,
            status: None,
            cached_folder: None,
            last_fetch_source: "all".to_string(),
            last_fetch_at: None,
            hotspots: None,
            settings_bootstrapped: false,
            last_ctx_cluster: None,
            last_ctx_source_filter: None,
            refresh_in_flight: false,
            refresh_epoch: 0,
            completed_epoch: 0,
            rendered_jumps: HashMap::new(),
        }
    }
}

/// 线程安全共享状态容器（供并发 RPC 与后台刷新线程共享）。
#[derive(Default)]
pub struct FootprintShared {
    state: Mutex<FootprintState>,
    refresh_cv: Condvar,
}

impl FootprintShared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

/// 宿主 RPC 抽象：线程安全、可克隆，便于并发后台刷新与单测注入假宿主。
trait HostRpc: Clone + Send + Sync + 'static {
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match HostCaller::request(self, method, params) {
            Ok(value) => Ok(value),
            Err(RpcError::Remote(message)) => Err(message),
            Err(err) => Err(format!("宿主服务请求失败: {err}")),
        }
    }
}

fn host_setting<H: HostRpc>(host: &H, key: &str) -> Value {
    host.call("host.settings.get", json!({ "key": key }))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .unwrap_or(Value::Null)
}

fn map_png_base64() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| BASE64.encode(MAP_PNG))
}

fn map_image_source_for_dir(plugin_dir: Option<&Path>) -> ImageSource {
    if let Some(dir) = plugin_dir {
        if dir.join(MAP_ASSET_NAME).is_file() {
            return ImageSource::PluginAsset {
                path: MAP_ASSET_NAME.to_string(),
            };
        }
        return ImageSource::Base64Png {
            data: map_png_base64().to_string(),
        };
    }
    ImageSource::PluginAsset {
        path: MAP_ASSET_NAME.to_string(),
    }
}

fn map_image_source() -> ImageSource {
    let plugin_dir = std::env::var_os("PITTA_PLUGIN_DIR").map(PathBuf::from);
    map_image_source_for_dir(plugin_dir.as_deref())
}

fn empty_snapshot() -> &'static Snapshot {
    static EMPTY: OnceLock<Snapshot> = OnceLock::new();
    EMPTY.get_or_init(Snapshot::default)
}

fn pick_f64(obj: &Map<String, Value>, keys: &[&str]) -> f64 {
    for key in keys {
        if let Some(v) = obj.get(*key).and_then(Value::as_f64)
            && v.is_finite()
        {
            return v;
        }
    }
    f64::NAN
}

fn pick_u32(obj: &Map<String, Value>, keys: &[&str]) -> u32 {
    for key in keys {
        if let Some(v) = obj.get(*key).and_then(Value::as_u64) {
            return v.min(u32::MAX as u64) as u32;
        }
    }
    0
}

fn pick_usize(obj: &Map<String, Value>, keys: &[&str]) -> usize {
    for key in keys {
        if let Some(v) = obj.get(*key).and_then(Value::as_u64) {
            return v as usize;
        }
    }
    0
}

fn pick_bool(obj: &Map<String, Value>, keys: &[&str]) -> bool {
    for key in keys {
        if let Some(v) = obj.get(*key).and_then(Value::as_bool) {
            return v;
        }
    }
    false
}

fn pick_opt_str(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = obj
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

fn pick_str(obj: &Map<String, Value>, keys: &[&str]) -> String {
    pick_opt_str(obj, keys).unwrap_or_default()
}

#[derive(Debug, Clone, Default)]
struct RawPoint {
    lat: f64,
    lng: f64,
    count: u32,
    species: String,
    latin_name: String,
    date: Option<String>,
    location_name: Option<String>,
    province: Option<String>,
    folder: Option<String>,
    rel_path: Option<String>,
    source: Option<String>,
}

impl RawPoint {
    /// 按字段优先级从 JSON 对象解析，兼容宿主同时输出主键与别名键（如 `lng`+`lon`、`species`+`species_name`、`date`+`observed_at`）。
    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            lat: pick_f64(obj, &["lat", "latitude"]),
            lng: pick_f64(obj, &["lng", "lon", "longitude"]),
            count: pick_u32(obj, &["count", "individuals"]),
            species: pick_str(obj, &["species", "species_name", "zh_name", "cn_name"]),
            latin_name: pick_str(obj, &["latin_name", "sci_name", "latin", "latinName"]),
            date: pick_opt_str(obj, &["date", "observed_at", "observedAt"]),
            location_name: pick_opt_str(obj, &["location_name", "locationName"]),
            province: pick_opt_str(obj, &["province"]),
            folder: pick_opt_str(obj, &["folder"]),
            rel_path: pick_opt_str(obj, &["rel_path", "relPath"]),
            source: pick_opt_str(obj, &["source"]),
        })
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
struct SpeciesStat {
    zh_name: String,
    sci_name: String,
    count: usize,
    photo_count: usize,
    first_seen: Option<String>,
    last_seen: Option<String>,
    lifer: bool,
}

impl SpeciesStat {
    /// 按字段优先级从 JSON 对象解析，兼容宿主同时输出 `zh_name`+`cn_name`+`species_name`、`sci_name`+`latin_name` 等键。
    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            zh_name: pick_str(
                obj,
                &["zh_name", "cn_name", "species_name", "species", "name"],
            ),
            sci_name: pick_str(obj, &["sci_name", "latin_name", "latin"]),
            count: pick_usize(obj, &["count"]),
            photo_count: pick_usize(obj, &["photo_count"]),
            first_seen: pick_opt_str(obj, &["first_seen", "first_date"]),
            last_seen: pick_opt_str(obj, &["last_seen", "last_date"]),
            lifer: pick_bool(obj, &["lifer"]),
        })
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
struct ProvinceStat {
    code: Option<String>,
    name: String,
    species_count: usize,
    point_count: usize,
    photo_count: usize,
    imported_count: usize,
}

impl ProvinceStat {
    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            code: pick_opt_str(obj, &["code"]),
            name: pick_str(obj, &["name", "province"]),
            species_count: pick_usize(obj, &["species_count"]),
            point_count: pick_usize(obj, &["point_count"]),
            photo_count: pick_usize(obj, &["photo_count"]),
            imported_count: pick_usize(obj, &["imported_count"]),
        })
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
struct Overview {
    total_points: usize,
    total_photos: usize,
    total_imported: usize,
    unique_species: usize,
    covered_provinces: usize,
}

#[derive(Debug, Clone, Default)]
struct Snapshot {
    points: Vec<RawPoint>,
    species: Vec<SpeciesStat>,
    lifer: Vec<SpeciesStat>,
    provinces: Vec<ProvinceStat>,
    overview: Overview,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct GeoLayer {
    #[serde(default)]
    #[allow(dead_code)]
    name: Option<String>,
    #[serde(default)]
    features: Vec<GeoFeature>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct GeoFeature {
    #[serde(default)]
    properties: Value,
    #[serde(default)]
    geometry: Value,
}

#[derive(Debug, Clone, PartialEq)]
struct Hotspot {
    name: String,
    level: Option<String>,
    lat: f64,
    lng: f64,
}

fn parse_hotspots_json(raw: &str) -> Vec<Hotspot> {
    let Ok(layer) = serde_json::from_str::<GeoLayer>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for feature in layer.features {
        let name = feature
            .properties
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("观鸟热点")
            .to_string();
        let level = feature
            .properties
            .get("level")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let kind = feature
            .geometry
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let coordinates = feature.geometry.get("coordinates");
        let mut points: Vec<(f64, f64)> = Vec::new();
        let coord_pair = |value: &Value| -> Option<(f64, f64)> {
            let arr = value.as_array()?;
            let lon = arr.first().and_then(Value::as_f64)?;
            let lat = arr.get(1).and_then(Value::as_f64)?;
            (lat.is_finite() && lon.is_finite()).then_some((lat, lon))
        };
        match kind {
            "Point" => {
                if let Some(value) = coordinates
                    && let Some(pair) = coord_pair(value)
                {
                    points.push(pair);
                }
            }
            "MultiPoint" => {
                if let Some(arr) = coordinates.and_then(Value::as_array) {
                    for point in arr {
                        if let Some(pair) = coord_pair(point) {
                            points.push(pair);
                        }
                    }
                }
            }
            "Polygon" => {
                if let Some(outer) = coordinates
                    .and_then(Value::as_array)
                    .and_then(|rings| rings.first())
                    .and_then(Value::as_array)
                {
                    let mut sum_lat = 0.0_f64;
                    let mut sum_lon = 0.0_f64;
                    let mut count = 0usize;
                    for point in outer {
                        if let Some((lat, lon)) = coord_pair(point) {
                            sum_lat += lat;
                            sum_lon += lon;
                            count += 1;
                        }
                    }
                    if count > 0 {
                        points.push((sum_lat / count as f64, sum_lon / count as f64));
                    }
                }
            }
            _ => {}
        }
        for (lat, lng) in points {
            out.push(Hotspot {
                name: name.clone(),
                level: level.clone(),
                lat,
                lng,
            });
        }
    }
    out
}

fn load_hotspots() -> Vec<Hotspot> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("PITTA_PLUGIN_DIR") {
        candidates.push(PathBuf::from(dir).join("map_layer.geojson"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        if bin_dir.file_name().is_some_and(|n| n == "bin")
            && let Some(root) = bin_dir.parent()
        {
            candidates.push(root.join("map_layer.geojson"));
        }
        candidates.push(bin_dir.join("map_layer.geojson"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("map_layer.geojson"));
    }
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(path) {
            let hotspots = parse_hotspots_json(&text);
            if !hotspots.is_empty() {
                return hotspots;
            }
        }
    }
    parse_hotspots_json(EMBEDDED_MAP_LAYER)
}

fn ensure_hotspots(state: &mut FootprintState) -> Arc<Vec<Hotspot>> {
    if let Some(existing) = state.hotspots.as_ref() {
        return Arc::clone(existing);
    }
    let loaded = Arc::new(load_hotspots());
    state.hotspots = Some(Arc::clone(&loaded));
    loaded
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ObservationsResponse {
    #[serde(default)]
    observations: Vec<RawObservation>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default, Deserialize)]
struct RawObservation {
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    rel_path: Option<String>,
    #[serde(default)]
    subject_index: Option<u32>,
    #[serde(default)]
    sci_name: Option<String>,
    #[serde(default)]
    zh_name: Option<String>,
    #[serde(default)]
    observed_at: Option<String>,
    #[serde(default)]
    lat: Option<f64>,
    #[serde(default)]
    lng: Option<f64>,
    #[serde(default)]
    location_name: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

/// 聚类后的一个点位分组（同一邻近坐标或单条观测记录）。
#[derive(Debug, Clone)]
struct Group {
    key: String,
    lat: f64,
    lng: f64,
    label: String,
    has_label: bool,
    species: Vec<String>,
    count: usize,
    photos: Vec<(String, String)>,
    imported: usize,
    has_current_folder: bool,
}

fn handle_request<H: HostRpc>(
    host: &H,
    shared: &Arc<FootprintShared>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "name": PLUGIN_NAME,
            "methods": PLUGIN_METHODS,
        })),
        "ui.render" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = render_slot(host, shared, slot, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "ui.event" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let event = params
                .get("event")
                .cloned()
                .and_then(|v| serde_json::from_value::<UiEvent>(v).ok())
                .unwrap_or(UiEvent::Mount);
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = handle_event(host, shared, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "background.run" => handle_background(host, shared, params),
        other => Err(format!("未知方法: {other}")),
    }
}

fn is_action_slot(slot: &str) -> bool {
    slot == ACTION_OPEN_MAP
}

fn action_response() -> UiResponse {
    UiResponse {
        tree: None,
        effects: vec![HostEffect::OpenCenterView {
            slot_id: VIEW_SLOT.to_string(),
        }],
    }
}

/// 优先从 `ctx.settings` 同步设置（零 RPC）；仅在首次启动且 `ctx.settings` 缺失键时回退一次 `host.settings.get`。
fn sync_settings<H: HostRpc>(host: &H, shared: &Arc<FootprintShared>, ctx: &Value) {
    let ctx_settings = ctx.get("settings");
    let ctx_cluster = ctx_settings
        .and_then(|s| s.get(SETTING_CLUSTER))
        .and_then(Value::as_bool);
    let ctx_source = ctx_settings
        .and_then(|s| s.get(SETTING_SOURCE_FILTER))
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "all" | "photos" | "imported"))
        .map(str::to_string);

    let (need_cluster_rpc, need_source_rpc) = {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cluster) = ctx_cluster
            && state.last_ctx_cluster != Some(cluster)
        {
            state.cluster_nearby = cluster;
            state.last_ctx_cluster = Some(cluster);
        }
        if let Some(ref source) = ctx_source
            && state.last_ctx_source_filter.as_deref() != Some(source.as_str())
        {
            state.source_filter = source.clone();
            state.last_ctx_source_filter = Some(source.clone());
        }
        let first_boot = !state.settings_bootstrapped;
        state.settings_bootstrapped = true;
        (
            first_boot && ctx_cluster.is_none(),
            first_boot && ctx_source.is_none(),
        )
    };

    if need_cluster_rpc || need_source_rpc {
        let fetched_cluster = if need_cluster_rpc {
            host_setting(host, SETTING_CLUSTER).as_bool()
        } else {
            None
        };
        let fetched_source = if need_source_rpc {
            host_setting(host, SETTING_SOURCE_FILTER)
                .as_str()
                .filter(|v| matches!(*v, "all" | "photos" | "imported"))
                .map(str::to_string)
        } else {
            None
        };
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cluster) = fetched_cluster
            && state.last_ctx_cluster.is_none()
        {
            state.cluster_nearby = cluster;
        }
        if let Some(source) = fetched_source
            && state.last_ctx_source_filter.is_none()
        {
            state.source_filter = source;
        }
    }
}

/// 若缓存快照为空或过期，则派发后台刷新线程更新内存 `Arc<Snapshot>`，永不阻塞 `ui.render` / `ui.event`。
fn trigger_background_refresh_if_needed<H: HostRpc>(
    host: &H,
    shared: &Arc<FootprintShared>,
    ctx: &Value,
    force: bool,
) -> Option<HostEffect> {
    let folder = ctx
        .get("activeFolder")
        .and_then(Value::as_str)
        .map(str::to_string);

    let (epoch, source_filter, emit_job) = {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let target_changed =
            state.last_fetch_source != state.source_filter || state.cached_folder != folder;
        let ttl_expired = state
            .last_fetch_at
            .is_none_or(|at| at.elapsed() >= REFRESH_INTERVAL);
        let needs_refresh = force || state.snapshot.is_none() || target_changed || ttl_expired;
        if !needs_refresh {
            return None;
        }
        if state.refresh_in_flight && !force && !target_changed {
            return None;
        }
        let emit_job = state.snapshot.is_none() || force || target_changed;
        state.refresh_in_flight = true;
        state.refresh_epoch = state.refresh_epoch.wrapping_add(1);
        state.last_fetch_source = state.source_filter.clone();
        state.cached_folder = folder;
        (state.refresh_epoch, state.source_filter.clone(), emit_job)
    };

    let host_bg = host.clone();
    let shared_bg = Arc::clone(shared);
    std::thread::spawn(move || {
        let (snapshot, status) = fetch_snapshot_data(&host_bg, &source_filter);
        let mut state = shared_bg.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.refresh_epoch == epoch {
            state.snapshot = Some(Arc::new(snapshot));
            state.status = status;
            state.last_fetch_at = Some(Instant::now());
            state.refresh_in_flight = false;
            state.completed_epoch = epoch;
            shared_bg.refresh_cv.notify_all();
        }
    });

    emit_job.then(|| HostEffect::StartBackgroundJob {
        job_id: JOB_REFRESH.to_string(),
        label: "刷新足迹数据".to_string(),
        progress: None,
        cancellable: false,
    })
}

fn handle_background<H: HostRpc>(
    host: &H,
    shared: &Arc<FootprintShared>,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
    if job_id != JOB_REFRESH {
        return Ok(json!([]));
    }
    let pending = {
        let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.refresh_in_flight {
            Some(state.refresh_epoch)
        } else {
            None
        }
    };
    if let Some(target_epoch) = pending {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + BACKGROUND_WAIT_TIMEOUT;
        while state.refresh_in_flight && state.completed_epoch < target_epoch {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (guard, timeout) = shared
                .refresh_cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
            if timeout.timed_out() {
                break;
            }
        }
        return Ok(json!([]));
    }

    // 若后台刷新线程已在 background.run 到达前完成了本次新鲜快照，直接返回即可（避免重复拉取）。
    {
        let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.snapshot.is_some()
            && state.last_fetch_source == state.source_filter
            && state
                .last_fetch_at
                .is_some_and(|at| at.elapsed() < REFRESH_INTERVAL)
        {
            return Ok(json!([]));
        }
    }

    // 若宿主直接触发后台刷新且当前无在途任务，在无锁状态下执行一次拉取。
    let (epoch, source_filter) = {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_in_flight = true;
        state.refresh_epoch = state.refresh_epoch.wrapping_add(1);
        state.last_fetch_source = state.source_filter.clone();
        (state.refresh_epoch, state.source_filter.clone())
    };
    let (snapshot, status) = fetch_snapshot_data(host, &source_filter);
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.refresh_epoch == epoch {
        state.snapshot = Some(Arc::new(snapshot));
        state.status = status;
        state.last_fetch_at = Some(Instant::now());
        state.refresh_in_flight = false;
        state.completed_epoch = epoch;
        shared.refresh_cv.notify_all();
    }
    Ok(json!([]))
}

fn render_slot<H: HostRpc>(
    host: &H,
    shared: &Arc<FootprintShared>,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if is_action_slot(slot) {
        return Ok(action_response());
    }
    sync_settings(host, shared, ctx);
    let refresh_effect = trigger_background_refresh_if_needed(host, shared, ctx, false);
    let tree = render_tree_locked(shared, ctx);
    Ok(UiResponse {
        tree: Some(tree),
        effects: refresh_effect.into_iter().collect(),
    })
}

fn handle_event<H: HostRpc>(
    host: &H,
    shared: &Arc<FootprintShared>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if is_action_slot(slot) {
        return Ok(action_response());
    }
    sync_settings(host, shared, ctx);
    let effects = match event {
        UiEvent::Click { id } => handle_click(host, shared, &id, ctx),
        UiEvent::ToggleChanged { id, checked } if id == SETTING_CLUSTER => {
            {
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                state.cluster_nearby = checked;
                state.last_ctx_cluster = Some(checked);
            }
            let _ = host.call(
                "host.settings.set",
                json!({ "key": SETTING_CLUSTER, "value": checked }),
            );
            Vec::new()
        }
        UiEvent::SelectChanged { id, value } if id == "source_filter" => {
            if matches!(value.as_str(), "all" | "photos" | "imported") {
                {
                    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.source_filter = value.clone();
                    state.last_ctx_source_filter = Some(value.clone());
                }
                let _ = host.call(
                    "host.settings.set",
                    json!({ "key": SETTING_SOURCE_FILTER, "value": value }),
                );
                trigger_background_refresh_if_needed(host, shared, ctx, true)
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            }
        }
        UiEvent::Mount | UiEvent::ContextChanged => {
            trigger_background_refresh_if_needed(host, shared, ctx, false)
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    };
    let tree = render_tree_locked(shared, ctx);
    Ok(UiResponse {
        tree: Some(tree),
        effects,
    })
}

fn handle_click<H: HostRpc>(
    host: &H,
    shared: &Arc<FootprintShared>,
    id: &str,
    ctx: &Value,
) -> Vec<HostEffect> {
    if id == "refresh" {
        return trigger_background_refresh_if_needed(host, shared, ctx, true)
            .into_iter()
            .collect();
    }
    if id == "clear_filter" {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.filter_species = None;
        return Vec::new();
    }
    if let Some(name) = id.strip_prefix("filter_species:") {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.filter_species.as_deref() == Some(name) {
            state.filter_species = None;
        } else {
            state.filter_species = Some(name.to_string());
        }
        return Vec::new();
    }
    if let Some(target_key) = id.strip_prefix("jump:") {
        let folder = ctx.get("activeFolder").and_then(Value::as_str);
        let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rendered_target) = state.rendered_jumps.get(target_key) {
            if let Some((folder, rel_path)) = rendered_target.clone() {
                return vec![HostEffect::JumpToPhoto { folder, rel_path }];
            }
            return vec![HostEffect::Notify {
                message: "该点位没有可跳转的照片".to_string(),
                is_error: false,
            }];
        }
        let snapshot: &Snapshot = match state.snapshot.as_deref() {
            Some(s) => s,
            None => empty_snapshot(),
        };
        let groups = build_groups(
            snapshot,
            state.filter_species.as_deref(),
            state.cluster_nearby,
            folder,
        );
        let matched = groups.iter().find(|g| g.key == target_key).or_else(|| {
            target_key
                .parse::<usize>()
                .ok()
                .and_then(|idx| groups.get(idx))
        });
        if let Some(group) = matched
            && let Some((folder, rel_path)) = choose_primary_photo(group, folder)
        {
            return vec![HostEffect::JumpToPhoto { folder, rel_path }];
        }
        return vec![HostEffect::Notify {
            message: "该点位没有可跳转的照片".to_string(),
            is_error: false,
        }];
    }
    if id == ACTION_OPEN_MAP {
        return vec![HostEffect::OpenCenterView {
            slot_id: VIEW_SLOT.to_string(),
        }];
    }
    Vec::new()
}

fn fetch_snapshot_data<H: HostRpc>(host: &H, source_filter: &str) -> (Snapshot, Option<String>) {
    let result = host.call(
        "host.library.global_stats",
        json!({ "source_filter": source_filter }),
    );
    match result {
        Ok(value) => match parse_global_stats(value) {
            Ok(snapshot) => (snapshot, None),
            Err(err) => fallback_observations_data(host, source_filter, Some(err)),
        },
        Err(err) => fallback_observations_data(host, source_filter, Some(err)),
    }
}

fn fallback_observations_data<H: HostRpc>(
    host: &H,
    source_filter: &str,
    reason: Option<String>,
) -> (Snapshot, Option<String>) {
    if let Some(reason) = reason.as_deref() {
        let _ = host.call(
            "host.log.write",
            json!({
                "level": "warn",
                "message": format!("host.library.global_stats 不可用，回退到当前目录观测：{reason}"),
            }),
        );
    }
    match host.call("host.library.observations", json!({})) {
        Ok(value) => {
            let points = if source_filter == "imported" {
                Vec::new()
            } else {
                parse_observations(value)
            };
            let species = derive_species(&points);
            let lifer = species.iter().filter(|s| s.lifer).cloned().collect();
            let provinces = derive_provinces(&points);
            let mut overview = compute_overview(&points);
            overview.covered_provinces = provinces.len();
            (
                Snapshot {
                    points,
                    species,
                    lifer,
                    provinces,
                    overview,
                },
                Some("仅显示当前目录的观测记录".to_string()),
            )
        }
        Err(err) => (
            Snapshot::default(),
            Some(format!("读取足迹数据失败：{}", truncate(&err, 80))),
        ),
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn parse_global_stats(value: Value) -> Result<Snapshot, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "响应格式无效：期望 JSON 对象".to_string())?;
    if !obj.contains_key("points") && !obj.contains_key("species") && !obj.contains_key("provinces")
    {
        return Err("响应缺少 points 字段".to_string());
    }
    let raw_points: Vec<RawPoint> = obj
        .get("points")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(RawPoint::from_value).collect())
        .unwrap_or_default();
    let raw_species: Vec<SpeciesStat> = obj
        .get("species")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(SpeciesStat::from_value).collect())
        .unwrap_or_default();
    let raw_lifer: Vec<SpeciesStat> = obj
        .get("lifer")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(SpeciesStat::from_value).collect())
        .unwrap_or_default();
    let raw_provinces: Vec<ProvinceStat> = obj
        .get("provinces")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(ProvinceStat::from_value).collect())
        .unwrap_or_default();

    let points: Vec<RawPoint> = raw_points.into_iter().filter_map(normalize_point).collect();
    let mut species: Vec<SpeciesStat> = if raw_species.is_empty() {
        derive_species(&points)
    } else {
        raw_species
            .into_iter()
            .map(normalize_species)
            .filter(|s| !is_unrecognized_species(&s.zh_name))
            .collect()
    };
    sort_species(&mut species);

    let lifer_names: HashSet<String> = raw_lifer
        .iter()
        .map(|s| s.zh_name.trim().to_string())
        .filter(|s| !is_unrecognized_species(s))
        .collect();
    if !lifer_names.is_empty() {
        for s in &mut species {
            s.lifer = lifer_names.contains(s.zh_name.trim());
        }
    }
    let mut lifer: Vec<SpeciesStat> = if raw_lifer.is_empty() {
        species.iter().filter(|s| s.lifer).cloned().collect()
    } else {
        raw_lifer
            .into_iter()
            .map(normalize_species)
            .filter(|s| !is_unrecognized_species(&s.zh_name))
            .collect()
    };
    sort_species(&mut lifer);

    let provinces: Vec<ProvinceStat> = if raw_provinces.is_empty() {
        derive_provinces(&points)
    } else {
        let mut list: Vec<ProvinceStat> = raw_provinces
            .into_iter()
            .filter(|p| !is_invalid_province(&p.name))
            .map(|mut p| {
                p.name = p.name.trim().to_string();
                p
            })
            .collect();
        list.sort_by(|a, b| {
            b.species_count
                .cmp(&a.species_count)
                .then_with(|| b.point_count.cmp(&a.point_count))
                .then_with(|| a.name.cmp(&b.name))
        });
        list
    };

    let mut overview = compute_overview(&points);
    overview.covered_provinces = provinces.len();
    overview.unique_species = overview.unique_species.max(species.len());
    Ok(Snapshot {
        points,
        species,
        lifer,
        provinces,
        overview,
    })
}

fn normalize_species(mut s: SpeciesStat) -> SpeciesStat {
    s.zh_name = s.zh_name.trim().to_string();
    s.sci_name = s.sci_name.trim().to_string();
    s
}

fn is_unrecognized_species(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty() || trimmed == "未识别" || trimmed == "<未识别>"
}

fn is_invalid_province(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed == "未知"
        || trimmed == "未识别"
        || trimmed == "<未识别>"
        || trimmed == "未知省份"
}

fn sort_species(species: &mut [SpeciesStat]) {
    species.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.photo_count.cmp(&a.photo_count))
            .then_with(|| a.zh_name.cmp(&b.zh_name))
    });
}

fn normalize_point(mut p: RawPoint) -> Option<RawPoint> {
    if !p.lat.is_finite() || !p.lng.is_finite() {
        return None;
    }
    if !(-90.0..=90.0).contains(&p.lat) || !(-180.0..=180.0).contains(&p.lng) {
        return None;
    }
    p.count = p.count.max(1);
    p.species = p.species.trim().to_string();
    p.latin_name = p.latin_name.trim().to_string();
    p.date = non_empty(p.date);
    p.location_name = non_empty(p.location_name);
    p.province = non_empty(p.province).filter(|v| !is_invalid_province(v));
    p.folder = non_empty(p.folder);
    p.rel_path = non_empty(p.rel_path);
    p.source = non_empty(p.source);
    Some(p)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_observations(value: Value) -> Vec<RawPoint> {
    let resp: ObservationsResponse = serde_json::from_value(value).unwrap_or_default();
    resp.observations
        .into_iter()
        .filter_map(|o| {
            let lat = o.lat?;
            let lng = o.lng?;
            let zh = o.zh_name.unwrap_or_default().trim().to_string();
            let sci = o.sci_name.unwrap_or_default().trim().to_string();
            let species = if zh.is_empty() { sci.clone() } else { zh };
            normalize_point(RawPoint {
                lat,
                lng,
                count: 1,
                species,
                latin_name: sci,
                date: o.observed_at,
                location_name: o.location_name,
                province: None,
                folder: o.folder,
                rel_path: o.rel_path,
                source: Some("photo".to_string()),
            })
        })
        .collect()
}

fn derive_species(points: &[RawPoint]) -> Vec<SpeciesStat> {
    struct Agg {
        sci: String,
        count: usize,
        photos: HashSet<(String, String)>,
        first: Option<String>,
        last: Option<String>,
    }
    let mut map: HashMap<String, Agg> = HashMap::new();
    for p in points {
        let zh = p.species.trim();
        if is_unrecognized_species(zh) {
            continue;
        }
        let entry = map.entry(zh.to_string()).or_insert_with(|| Agg {
            sci: String::new(),
            count: 0,
            photos: HashSet::new(),
            first: None,
            last: None,
        });
        if entry.sci.is_empty() && !p.latin_name.trim().is_empty() {
            entry.sci = p.latin_name.trim().to_string();
        }
        entry.count += p.count.max(1) as usize;
        if let (Some(folder), Some(rel)) = (p.folder.as_deref(), p.rel_path.as_deref()) {
            entry.photos.insert((folder.to_string(), rel.to_string()));
        }
        if let Some(date) = p.date.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            if entry.first.as_deref().is_none_or(|first| date < first) {
                entry.first = Some(date.to_string());
            }
            if entry.last.as_deref().is_none_or(|last| date > last) {
                entry.last = Some(date.to_string());
            }
        }
    }
    let mut out: Vec<SpeciesStat> = map
        .into_iter()
        .map(|(zh, agg)| SpeciesStat {
            zh_name: zh,
            sci_name: agg.sci,
            count: agg.count,
            photo_count: agg.photos.len(),
            first_seen: agg.first,
            last_seen: agg.last,
            lifer: false,
        })
        .collect();
    out.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.zh_name.cmp(&b.zh_name))
    });
    out
}

fn derive_provinces(points: &[RawPoint]) -> Vec<ProvinceStat> {
    struct Agg {
        species: HashSet<String>,
        points: usize,
        photos: HashSet<(String, String)>,
        imported: usize,
    }
    let mut map: HashMap<String, Agg> = HashMap::new();
    for p in points {
        let Some(name) = p
            .province
            .as_deref()
            .map(str::trim)
            .filter(|n| !is_invalid_province(n))
        else {
            continue;
        };
        let entry = map.entry(name.to_string()).or_insert_with(|| Agg {
            species: HashSet::new(),
            points: 0,
            photos: HashSet::new(),
            imported: 0,
        });
        if !is_unrecognized_species(&p.species) {
            entry.species.insert(p.species.trim().to_string());
        }
        entry.points += 1;
        if let (Some(folder), Some(rel)) = (p.folder.as_deref(), p.rel_path.as_deref()) {
            entry.photos.insert((folder.to_string(), rel.to_string()));
        }
        if p.source.as_deref().is_some_and(|s| s != "photo") {
            entry.imported += 1;
        }
    }
    let mut out: Vec<ProvinceStat> = map
        .into_iter()
        .map(|(name, agg)| ProvinceStat {
            code: None,
            name,
            species_count: agg.species.len(),
            point_count: agg.points,
            photo_count: agg.photos.len(),
            imported_count: agg.imported,
        })
        .collect();
    out.sort_by(|a, b| {
        b.species_count
            .cmp(&a.species_count)
            .then_with(|| b.point_count.cmp(&a.point_count))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

fn compute_overview(points: &[RawPoint]) -> Overview {
    let mut photos: HashSet<(String, String)> = HashSet::new();
    let mut species: HashSet<&str> = HashSet::new();
    let mut provinces: HashSet<&str> = HashSet::new();
    let mut imported = 0usize;
    for p in points {
        if let (Some(folder), Some(rel)) = (p.folder.as_deref(), p.rel_path.as_deref()) {
            photos.insert((folder.to_string(), rel.to_string()));
        }
        if p.source.as_deref().is_some_and(|s| s != "photo") {
            imported += 1;
        }
        let sp = p.species.trim();
        if !is_unrecognized_species(sp) {
            species.insert(sp);
        }
        if let Some(prov) = p
            .province
            .as_deref()
            .map(str::trim)
            .filter(|v| !is_invalid_province(v))
        {
            provinces.insert(prov);
        }
    }
    Overview {
        total_points: points.len(),
        total_photos: photos.len(),
        total_imported: imported,
        unique_species: species.len(),
        covered_provinces: provinces.len(),
    }
}

fn point_label(point: &RawPoint) -> (String, bool) {
    if let Some(loc) = point
        .location_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return (loc.to_string(), true);
    }
    if let Some(prov) = point
        .province
        .as_deref()
        .map(str::trim)
        .filter(|s| !is_invalid_province(s))
    {
        return (prov.to_string(), true);
    }
    (format!("{:.2}° {:.2}°", point.lat, point.lng), false)
}

fn build_groups(
    snapshot: &Snapshot,
    filter_species: Option<&str>,
    cluster_nearby: bool,
    current_folder: Option<&str>,
) -> Vec<Group> {
    struct GroupAccum {
        key: String,
        lat_sum: f64,
        lng_sum: f64,
        point_count: usize,
        label: String,
        has_label: bool,
        species: HashSet<String>,
        count: usize,
        photos: HashSet<(String, String)>,
        imported: usize,
        has_current_folder: bool,
    }

    let mut accums: Vec<GroupAccum> = Vec::new();
    let mut cluster_index: HashMap<(i64, i64), usize> = HashMap::new();
    let mut unclustered_key_counts: HashMap<String, usize> = HashMap::new();

    for p in &snapshot.points {
        if !p.lat.is_finite() || !p.lng.is_finite() {
            continue;
        }
        if !(-90.0..=90.0).contains(&p.lat) || !(-180.0..=180.0).contains(&p.lng) {
            continue;
        }
        let sp = p.species.trim();
        if let Some(filter) = filter_species
            && sp != filter
        {
            continue;
        }
        let count = p.count.max(1) as usize;
        let grid_key = (
            (p.lat * 100.0).round() as i64,
            (p.lng * 100.0).round() as i64,
        );
        let existing = if cluster_nearby {
            if let Some(&idx) = cluster_index.get(&grid_key) {
                Some(idx)
            } else {
                cluster_index.insert(grid_key, accums.len());
                None
            }
        } else {
            None
        };
        let idx = match existing {
            Some(idx) => idx,
            None => {
                let (label, has_label) = point_label(p);
                let stable_key = if cluster_nearby {
                    format!("c:{}:{}", grid_key.0, grid_key.1)
                } else {
                    let base = match (p.folder.as_deref(), p.rel_path.as_deref()) {
                        (Some(f), Some(r)) => format!("p:{:.5}:{:.5}:{f}/{r}", p.lat, p.lng),
                        _ => format!("u:{:.5}:{:.5}:{}", p.lat, p.lng, sp),
                    };
                    let seq = unclustered_key_counts.entry(base.clone()).or_insert(0);
                    let k = if *seq == 0 {
                        base
                    } else {
                        format!("{base}#{}", *seq)
                    };
                    *seq += 1;
                    k
                };
                accums.push(GroupAccum {
                    key: stable_key,
                    lat_sum: 0.0,
                    lng_sum: 0.0,
                    point_count: 0,
                    label,
                    has_label,
                    species: HashSet::new(),
                    count: 0,
                    photos: HashSet::new(),
                    imported: 0,
                    has_current_folder: false,
                });
                accums.len() - 1
            }
        };
        let group = &mut accums[idx];
        group.lat_sum += p.lat;
        group.lng_sum += p.lng;
        group.point_count += 1;
        if !group.has_label {
            let (label, has_label) = point_label(p);
            if has_label {
                group.label = label;
                group.has_label = true;
            }
        }
        if !is_unrecognized_species(sp) {
            group.species.insert(sp.to_string());
        }
        group.count += count;
        if let (Some(folder), Some(rel)) = (p.folder.as_deref(), p.rel_path.as_deref()) {
            if current_folder == Some(folder) {
                group.has_current_folder = true;
            }
            group.photos.insert((folder.to_string(), rel.to_string()));
        }
        if p.source.as_deref().is_some_and(|s| s != "photo") {
            group.imported += 1;
        }
    }

    let mut groups: Vec<Group> = accums
        .into_iter()
        .map(|acc| {
            let lat = if acc.point_count > 0 {
                acc.lat_sum / acc.point_count as f64
            } else {
                0.0
            };
            let lng = if acc.point_count > 0 {
                acc.lng_sum / acc.point_count as f64
            } else {
                0.0
            };
            let mut species: Vec<String> = acc.species.into_iter().collect();
            species.sort();
            let mut photos: Vec<(String, String)> = acc.photos.into_iter().collect();
            photos.sort();
            Group {
                key: acc.key,
                lat,
                lng,
                label: acc.label,
                has_label: acc.has_label,
                species,
                count: acc.count,
                photos,
                imported: acc.imported,
                has_current_folder: acc.has_current_folder,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        b.has_current_folder
            .cmp(&a.has_current_folder)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.key.cmp(&b.key))
    });
    groups
}

fn choose_primary_photo(group: &Group, current_folder: Option<&str>) -> Option<(String, String)> {
    if let Some(folder) = current_folder
        && let Some(hit) = group.photos.iter().find(|(f, _)| f == folder)
    {
        return Some(hit.clone());
    }
    group.photos.first().cloned()
}

fn text_node(value: impl Into<String>, style: TextStyle, tone: Tone) -> UiNode {
    UiNode::Text {
        value: value.into(),
        style,
        tone,
    }
}

fn badge_node(label: impl Into<String>, tone: SemanticTone) -> UiNode {
    UiNode::Badge {
        label: label.into(),
        tone,
    }
}

fn kpi_node(label: &str, value: String) -> UiNode {
    UiNode::VStack {
        gap: Spacing::Xs,
        children: vec![
            text_node(label, TextStyle::Caption, Tone::Muted),
            text_node(value, TextStyle::Title, Tone::Primary),
        ],
    }
}

fn scroll_list(items: Vec<ListItem>, empty_text: &str, max_height: f32) -> UiNode {
    UiNode::ScrollArea {
        max_height: Some(max_height),
        child: Box::new(UiNode::List {
            items,
            empty_text: empty_text.to_string(),
        }),
    }
}

fn render_tree_locked(shared: &Arc<FootprintShared>, ctx: &Value) -> UiNode {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    let hotspots = ensure_hotspots(&mut state);
    let current_folder = ctx.get("activeFolder").and_then(Value::as_str);
    let snapshot_arc = state.snapshot.clone();
    let snapshot: &Snapshot = match snapshot_arc.as_deref() {
        Some(s) => s,
        None => empty_snapshot(),
    };
    let groups = build_groups(
        snapshot,
        state.filter_species.as_deref(),
        state.cluster_nearby,
        current_folder,
    );

    let mut rendered_jumps: HashMap<String, Option<(String, String)>> =
        HashMap::with_capacity(groups.len().min(80));
    let group_items: Vec<ListItem> = groups
        .iter()
        .take(80)
        .map(|group| {
            rendered_jumps.insert(
                group.key.clone(),
                choose_primary_photo(group, current_folder),
            );
            let mut parts: Vec<String> = Vec::new();
            if !group.species.is_empty() {
                parts.push(format!("{} 物种", group.species.len()));
            }
            if !group.photos.is_empty() {
                parts.push(format!("{} 张照片", group.photos.len()));
            }
            if group.imported > 0 {
                parts.push(format!("{} 条导入", group.imported));
            }
            if group.has_label {
                parts.push(format!("{:.2}° {:.2}°", group.lat, group.lng));
            }
            ListItem {
                id: format!("loc:{}", group.key),
                title: group.label.clone(),
                subtitle: if parts.is_empty() {
                    None
                } else {
                    Some(parts.join(" / "))
                },
                badge: Some(group.count.to_string()),
                action_id: Some(format!("jump:{}", group.key)),
            }
        })
        .collect();
    state.rendered_jumps = rendered_jumps;

    let overview = &snapshot.overview;
    let header = UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            text_node("足迹地图", TextStyle::Title, Tone::Primary),
            badge_node(format!("{} 个点位", groups.len()), SemanticTone::Neutral),
        ],
    };

    let kpis = UiNode::HStack {
        gap: Spacing::Lg,
        align: Align::Start,
        children: vec![
            kpi_node("鸟种", overview.unique_species.to_string()),
            kpi_node("点位", overview.total_points.to_string()),
            kpi_node("照片", overview.total_photos.to_string()),
            kpi_node("省份", overview.covered_provinces.to_string()),
        ],
    };

    let mut controls: Vec<UiNode> = vec![
        UiNode::Select {
            id: "source_filter".to_string(),
            label: "数据来源".to_string(),
            value: state.source_filter.clone(),
            options: vec![
                SelectOption {
                    value: "all".to_string(),
                    label: "全部足迹".to_string(),
                },
                SelectOption {
                    value: "photos".to_string(),
                    label: "仅照片".to_string(),
                },
                SelectOption {
                    value: "imported".to_string(),
                    label: "仅导入记录".to_string(),
                },
            ],
        },
        UiNode::Toggle {
            id: SETTING_CLUSTER.to_string(),
            label: "聚合邻近拍摄点".to_string(),
            checked: state.cluster_nearby,
        },
        UiNode::Button {
            id: "refresh".to_string(),
            label: "刷新".to_string(),
            variant: ButtonVariant::Secondary,
            disabled: false,
        },
    ];
    if let Some(species) = &state.filter_species {
        controls.push(UiNode::Button {
            id: "clear_filter".to_string(),
            label: "清除物种筛选".to_string(),
            variant: ButtonVariant::Ghost,
            disabled: false,
        });
        controls.push(badge_node(species.clone(), SemanticTone::Accent));
    }

    let mut children: Vec<UiNode> = vec![
        header,
        kpis,
        UiNode::HStack {
            gap: Spacing::Sm,
            align: Align::Center,
            children: controls,
        },
        UiNode::Image {
            source: map_image_source(),
            aspect: Some(588.0 / 347.0),
            clickable_action: None,
            overlays: Vec::new(),
        },
    ];

    if let Some(status) = &state.status {
        children.push(text_node(status.clone(), TextStyle::Caption, Tone::Muted));
    } else if state.snapshot.is_none() && state.refresh_in_flight {
        children.push(text_node(
            "正在加载足迹数据…",
            TextStyle::Caption,
            Tone::Muted,
        ));
    }

    children.push(UiNode::Divider);

    let species_items: Vec<ListItem> = snapshot
        .species
        .iter()
        .take(60)
        .map(|species| ListItem {
            id: format!("sp:{}", species.zh_name),
            title: species.zh_name.clone(),
            subtitle: if species.sci_name.trim().is_empty() {
                None
            } else {
                Some(species.sci_name.clone())
            },
            badge: Some(species.count.max(1).to_string()),
            action_id: Some(format!("filter_species:{}", species.zh_name)),
        })
        .collect();

    let lifer_items: Vec<ListItem> = snapshot
        .lifer
        .iter()
        .take(40)
        .map(|species| ListItem {
            id: format!("lifer:{}", species.zh_name),
            title: species.zh_name.clone(),
            subtitle: if species.sci_name.trim().is_empty() {
                None
            } else {
                Some(species.sci_name.clone())
            },
            badge: Some("新种".to_string()),
            action_id: Some(format!("filter_species:{}", species.zh_name)),
        })
        .collect();

    let province_items: Vec<ListItem> = snapshot
        .provinces
        .iter()
        .take(40)
        .map(|province| ListItem {
            id: format!("prov:{}", province.name),
            title: province.name.clone(),
            subtitle: Some(format!(
                "{} 物种 / {} 个点位",
                province.species_count, province.point_count
            )),
            badge: Some(province.species_count.to_string()),
            action_id: None,
        })
        .collect();

    let left = UiNode::Section {
        title: "观测点位".to_string(),
        collapsible: false,
        children: vec![scroll_list(
            group_items,
            if state.snapshot.is_none() && state.refresh_in_flight {
                "正在加载观测记录…"
            } else {
                "当前目录暂无带 GPS 的观测记录"
            },
            360.0,
        )],
    };

    let mut right_children = vec![UiNode::Section {
        title: "鸟种排行".to_string(),
        collapsible: false,
        children: vec![scroll_list(species_items, "暂无识别鸟种", 240.0)],
    }];
    if !lifer_items.is_empty() {
        right_children.push(UiNode::Section {
            title: "个人新种".to_string(),
            collapsible: false,
            children: vec![scroll_list(lifer_items, "暂无个人新种", 160.0)],
        });
    }
    right_children.push(UiNode::Section {
        title: "省级足迹".to_string(),
        collapsible: false,
        children: vec![scroll_list(province_items, "暂无省级统计", 200.0)],
    });
    if !hotspots.is_empty() {
        let hotspot_items: Vec<ListItem> = hotspots
            .iter()
            .take(40)
            .map(|hotspot| ListItem {
                id: format!(
                    "hotspot:{}:{:.4}:{:.4}",
                    hotspot.name, hotspot.lat, hotspot.lng
                ),
                title: hotspot.name.clone(),
                subtitle: Some(match hotspot.level.as_deref() {
                    Some(level) => format!("{level}  {:.2}° {:.2}°", hotspot.lat, hotspot.lng),
                    None => format!("{:.2}° {:.2}°", hotspot.lat, hotspot.lng),
                }),
                badge: None,
                action_id: None,
            })
            .collect();
        right_children.push(UiNode::Section {
            title: "观鸟热点".to_string(),
            collapsible: false,
            children: vec![scroll_list(hotspot_items, "暂无观鸟热点", 160.0)],
        });
    }
    let right = UiNode::VStack {
        gap: Spacing::Md,
        children: right_children,
    };

    children.push(UiNode::Split {
        ratio: 0.55,
        left: Box::new(left),
        right: Box::new(right),
    });

    UiNode::ScrollArea {
        max_height: None,
        child: Box::new(UiNode::VStack {
            gap: Spacing::Md,
            children,
        }),
    }
}

/// 启动全双工并发 Socket JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let shared = FootprintShared::new();
    if let Err(err) = RpcConnection::serve_from_env(move |host, method, params| {
        handle_request(&host, &shared, &method, &params)
    }) {
        eprintln!("photo-plugin-footprint 服务循环退出失败: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[derive(Default)]
    struct FakeHostInner {
        calls: Vec<(String, Value)>,
        settings: HashMap<String, Value>,
        global_stats: Option<Value>,
        observations: Value,
        block_global_stats_rx: Option<mpsc::Receiver<()>>,
        entered_global_stats_tx: Option<mpsc::Sender<()>>,
    }

    #[derive(Clone, Default)]
    struct FakeHost(Arc<Mutex<FakeHostInner>>);

    impl FakeHost {
        fn with_global_stats(value: Value) -> Self {
            Self(Arc::new(Mutex::new(FakeHostInner {
                global_stats: Some(value),
                ..Default::default()
            })))
        }

        fn calls(&self) -> Vec<(String, Value)> {
            self.0.lock().unwrap().calls.clone()
        }

        fn setting(&self, key: &str) -> Option<Value> {
            self.0.lock().unwrap().settings.get(key).cloned()
        }
    }

    impl HostRpc for FakeHost {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            let (entered_tx, block_rx) = {
                let mut inner = self.0.lock().unwrap();
                inner.calls.push((method.to_string(), params.clone()));
                if method == "host.library.global_stats" {
                    (
                        inner.entered_global_stats_tx.take(),
                        inner.block_global_stats_rx.take(),
                    )
                } else {
                    (None, None)
                }
            };
            if let Some(tx) = entered_tx {
                let _ = tx.send(());
            }
            if let Some(rx) = block_rx {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            let mut inner = self.0.lock().unwrap();
            match method {
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(json!({ "value": inner.settings.get(key).cloned().unwrap_or(Value::Null) }))
                }
                "host.settings.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    inner.settings.insert(key, value);
                    Ok(Value::Null)
                }
                "host.library.global_stats" => match inner.global_stats.clone() {
                    Some(value) => Ok(value),
                    None => Err("未支持的宿主服务方法: host.library.global_stats".to_string()),
                },
                "host.library.observations" => Ok(inner.observations.clone()),
                "host.log.write" => Ok(Value::Null),
                _ => Ok(Value::Null),
            }
        }
    }

    fn wait_for_refresh(shared: &FootprintShared) {
        let mut guard = shared.state.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while guard.refresh_in_flight {
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(!rem.is_zero(), "timed out waiting for background refresh");
            let (g, _) = shared.refresh_cv.wait_timeout(guard, rem).unwrap();
            guard = g;
        }
    }

    fn ctx(folder: &str) -> Value {
        json!({ "slotId": "map", "activeFolder": folder, "selectedPaths": [], "settings": {} })
    }

    fn ctx_with_settings(folder: &str, settings: Value) -> Value {
        json!({ "slotId": "map", "activeFolder": folder, "selectedPaths": [], "settings": settings })
    }

    fn find_first_jump_actions(node: &Value) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(v: &Value, out: &mut Vec<String>) {
            if let Some(obj) = v.as_object() {
                if let Some(action) = obj.get("action_id").and_then(Value::as_str)
                    && action.starts_with("jump:")
                {
                    out.push(action.to_string());
                }
                for child in obj.values() {
                    walk(child, out);
                }
            } else if let Some(arr) = v.as_array() {
                for item in arr {
                    walk(item, out);
                }
            }
        }
        walk(node, &mut out);
        out
    }

    fn sample_stats() -> Value {
        json!({
            "points": [
                {
                    "lat": 32.06, "lng": 118.84, "count": 2, "species": "普通翠鸟",
                    "latin_name": "Alcedo atthis", "date": "2026-05-02",
                    "location_name": "紫金山", "province": "江苏省",
                    "folder": "/photos/nj", "rel_path": "a.jpg", "source": "photo"
                },
                {
                    "lat": 32.061, "lng": 118.841, "count": 1, "species": "麻雀",
                    "latin_name": "Passer montanus", "date": "2026-05-03",
                    "location_name": "紫金山", "province": "江苏省",
                    "folder": "/photos/nj", "rel_path": "b.jpg", "source": "photo"
                },
                {
                    "lat": 40.42, "lng": 115.87, "count": 3, "species": "大白鹭",
                    "latin_name": "Ardea alba", "date": "2025-06-01",
                    "location_name": "野鸭湖", "province": "北京市",
                    "folder": null, "rel_path": null, "source": "ebird"
                }
            ],
            "species": [
                { "zh_name": "大白鹭", "sci_name": "Ardea alba", "count": 3, "photo_count": 0, "lifer": true },
                { "zh_name": "普通翠鸟", "sci_name": "Alcedo atthis", "count": 2, "photo_count": 1, "lifer": false }
            ],
            "lifer": [
                { "zh_name": "大白鹭", "sci_name": "Ardea alba", "count": 3, "photo_count": 0, "lifer": true }
            ],
            "provinces": [
                { "code": "CN-32", "name": "江苏省", "species_count": 2, "point_count": 2 },
                { "code": "CN-11", "name": "北京市", "species_count": 1, "point_count": 1 }
            ]
        })
    }

    /// 契约测试：宿主 `plugin_library.rs:537-552, 575-590, 1189-1208` 同时输出主键与全部别名键的真实 JSON。
    #[test]
    fn test_real_host_multi_alias_global_stats_contract() {
        let host_payload = json!({
            "total_photos": 2,
            "total_imported": 2,
            "folder_count": 1,
            "points": [
                {
                    "lat": 32.06,
                    "lng": 118.84,
                    "lon": 118.84,
                    "count": 1,
                    "species": "普通翠鸟",
                    "species_name": "普通翠鸟",
                    "latin_name": "Alcedo atthis",
                    "date": "2026-05-02 07:30:00",
                    "observed_at": "2026-05-02 07:30:00",
                    "location_name": "紫金山",
                    "province": "江苏省",
                    "folder": "/photos/nj",
                    "rel_path": "a.jpg",
                    "source": "photo"
                },
                {
                    "lat": 40.42,
                    "lng": 115.87,
                    "lon": 115.87,
                    "count": 3,
                    "species": "大白鹭",
                    "species_name": "大白鹭",
                    "latin_name": "Ardea alba",
                    "date": "2025-06-01",
                    "observed_at": "2025-06-01",
                    "location_name": "野鸭湖",
                    "province": "北京市",
                    "folder": null,
                    "rel_path": null,
                    "source": "imported"
                },
                {
                    "lat": null,
                    "lng": null,
                    "lon": null,
                    "count": 1,
                    "species": "白头鹎",
                    "species_name": "白头鹎",
                    "latin_name": "Pycnonotus sinensis",
                    "date": "2025-06-02",
                    "observed_at": "2025-06-02",
                    "location_name": null,
                    "province": "未知",
                    "folder": null,
                    "rel_path": null,
                    "source": "imported"
                }
            ],
            "species": [
                {
                    "zh_name": "普通翠鸟",
                    "cn_name": "普通翠鸟",
                    "species_name": "普通翠鸟",
                    "sci_name": "Alcedo atthis",
                    "latin_name": "Alcedo atthis",
                    "photo_count": 1,
                    "imported_count": 0,
                    "count": 1,
                    "first_seen": "2026-05-02",
                    "last_seen": "2026-05-02",
                    "first_date": "2026-05-02",
                    "last_date": "2026-05-02",
                    "monthly_counts": [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
                    "cn_level": null,
                    "cn_level_label": null,
                    "iucn": "LC",
                    "lifer": true,
                    "photos": []
                },
                {
                    "zh_name": "<未识别>",
                    "cn_name": "<未识别>",
                    "species_name": "<未识别>",
                    "sci_name": "",
                    "latin_name": "",
                    "photo_count": 5,
                    "imported_count": 0,
                    "count": 5,
                    "first_seen": null,
                    "last_seen": null,
                    "first_date": null,
                    "last_date": null,
                    "monthly_counts": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                    "cn_level": null,
                    "cn_level_label": null,
                    "iucn": null,
                    "lifer": false,
                    "photos": []
                }
            ],
            "lifer": [
                {
                    "zh_name": "普通翠鸟",
                    "cn_name": "普通翠鸟",
                    "species_name": "普通翠鸟",
                    "sci_name": "Alcedo atthis",
                    "latin_name": "Alcedo atthis",
                    "photo_count": 1,
                    "imported_count": 0,
                    "count": 1,
                    "first_seen": "2026-05-02",
                    "last_seen": "2026-05-02",
                    "first_date": "2026-05-02",
                    "last_date": "2026-05-02",
                    "monthly_counts": [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
                    "cn_level": null,
                    "cn_level_label": null,
                    "iucn": "LC",
                    "lifer": true,
                    "photos": []
                }
            ],
            "provinces": [
                { "code": "", "name": "江苏省", "species_count": 1, "point_count": 1, "photo_count": 1, "imported_count": 0 },
                { "code": "", "name": "北京市", "species_count": 1, "point_count": 1, "photo_count": 0, "imported_count": 1 },
                { "code": "", "name": "未知", "species_count": 1, "point_count": 1, "photo_count": 0, "imported_count": 1 },
                { "code": "", "name": "未识别", "species_count": 1, "point_count": 1, "photo_count": 0, "imported_count": 1 },
                { "code": "", "name": "<未识别>", "species_count": 1, "point_count": 1, "photo_count": 0, "imported_count": 1 }
            ]
        });

        let snapshot = parse_global_stats(host_payload)
            .expect("must deserialize exact multi-alias JSON emitted by host plugin_library.rs");
        assert_eq!(
            snapshot.points.len(),
            2,
            "null lat/lng imported point must be dropped"
        );
        assert_eq!(snapshot.points[0].lng, 118.84);
        assert_eq!(snapshot.points[0].species, "普通翠鸟");
        assert_eq!(
            snapshot.points[0].date.as_deref(),
            Some("2026-05-02 07:30:00")
        );
        assert_eq!(snapshot.species.len(), 1);
        assert_eq!(snapshot.species[0].zh_name, "普通翠鸟");
        assert_eq!(snapshot.species[0].sci_name, "Alcedo atthis");
        assert!(snapshot.species[0].lifer);
        assert_eq!(snapshot.lifer.len(), 1);
        let prov_names: Vec<&str> = snapshot.provinces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(prov_names, vec!["北京市", "江苏省"]);
        assert_eq!(snapshot.overview.covered_provinces, 2);
    }

    #[test]
    fn test_ui_render_does_not_block_on_slow_global_stats() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (unblock_tx, unblock_rx) = mpsc::channel();
        let host = FakeHost(Arc::new(Mutex::new(FakeHostInner {
            global_stats: Some(sample_stats()),
            entered_global_stats_tx: Some(entered_tx),
            block_global_stats_rx: Some(unblock_rx),
            ..Default::default()
        })));
        let shared = FootprintShared::new();
        let settings_ctx = ctx_with_settings(
            "/photos/nj",
            json!({ "cluster_nearby_points": true, "source_filter": "all" }),
        );

        let t0 = Instant::now();
        let resp = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": settings_ctx, "event": null }),
        )
        .unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "ui.render must return immediately while global_stats is blocked"
        );
        let tree_str = serde_json::to_string(&resp["tree"]).unwrap();
        assert!(tree_str.contains("正在加载足迹数据"));
        assert_eq!(resp["effects"][0]["type"], json!("start_background_job"));
        assert_eq!(resp["effects"][0]["job_id"], json!(JOB_REFRESH));
        assert_eq!(resp["effects"][0]["cancellable"], json!(false));

        // 确认后台线程已进入 global_stats 且释放后下一次 ui.render 立即命中内存快照
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let _ = unblock_tx.send(());
        wait_for_refresh(&shared);

        let resp2 = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": settings_ctx, "event": null }),
        )
        .unwrap();
        let tree_str2 = serde_json::to_string(&resp2["tree"]).unwrap();
        assert!(tree_str2.contains("紫金山"));
        assert!(resp2["effects"].as_array().unwrap().is_empty());

        // 通过 ctx.settings 同步后，不应触发任何 host.settings.get RPC
        assert!(
            host.calls().iter().all(|(m, _)| m != "host.settings.get"),
            "must read settings from ctx.settings without host.settings.get RPCs"
        );
    }

    #[test]
    fn test_initialize_advertises_methods() {
        let host = FakeHost::default();
        let shared = FootprintShared::new();
        let result = handle_request(&host, &shared, "initialize", &json!({})).unwrap();
        assert_eq!(result["protocolVersion"], json!(2));
        assert_eq!(result["name"], json!(PLUGIN_NAME));
        let methods: Vec<String> = result["methods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert!(methods.contains(&"ui.render".to_string()));
        assert!(methods.contains(&"ui.event".to_string()));
    }

    #[test]
    fn test_action_opens_center_view_map() {
        let host = FakeHost::default();
        let shared = FootprintShared::new();
        let value = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "view.open_map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        assert!(value["tree"].is_null());
        assert_eq!(value["effects"][0]["type"], json!("open_center_view"));
        assert_eq!(value["effects"][0]["slot_id"], json!("map"));
    }

    #[test]
    fn test_render_map_with_global_stats_and_stable_jump_photo() {
        let host = FakeHost::with_global_stats(sample_stats());
        let shared = FootprintShared::new();
        let _ = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        wait_for_refresh(&shared);

        let value = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        assert_eq!(value["tree"]["type"], json!("scroll_area"));
        let serialized = serde_json::to_string(&value["tree"]).unwrap();
        assert!(serialized.contains("足迹地图"));
        assert!(serialized.contains("紫金山"));
        assert!(serialized.contains("鸟种排行"));
        assert!(serialized.contains("个人新种"));
        assert!(serialized.contains("\"type\":\"image\""));

        let actions = find_first_jump_actions(&value["tree"]);
        assert_eq!(actions.len(), 2);
        assert!(actions[0].starts_with("jump:c:"));

        // 即使后台快照在点击前发生了变化/重排，已渲染的稳定 jump key 依然准确跳到原照片。
        {
            let mut st = shared.state.lock().unwrap();
            st.snapshot = Some(Arc::new(Snapshot::default()));
        }
        let click = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "click", "id": actions[0] }
            }),
        )
        .unwrap();
        assert_eq!(click["effects"][0]["type"], json!("jump_to_photo"));
        assert_eq!(click["effects"][0]["folder"], json!("/photos/nj"));
        assert_eq!(click["effects"][0]["rel_path"], json!("a.jpg"));

        // 导入点位没有照片，点击后返回提示。
        let click_imported = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "click", "id": actions[1] }
            }),
        )
        .unwrap();
        assert_eq!(click_imported["effects"][0]["type"], json!("notify"));
    }

    #[test]
    fn test_jump_photo_prefers_current_folder() {
        let host = FakeHost::with_global_stats(json!({
            "points": [
                {
                    "lat": 32.0, "lng": 118.8, "count": 1, "species": "麻雀",
                    "location_name": "紫金山", "province": "江苏省",
                    "folder": "/other", "rel_path": "x.jpg", "source": "photo"
                }
            ]
        }));
        let shared = FootprintShared::new();
        shared.state.lock().unwrap().cluster_nearby = false;
        let _ = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        wait_for_refresh(&shared);
        let rendered = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        let actions = find_first_jump_actions(&rendered["tree"]);
        assert_eq!(actions.len(), 1);
        let click = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "click", "id": actions[0] }
            }),
        )
        .unwrap();
        assert_eq!(click["effects"][0]["type"], json!("jump_to_photo"));
        assert_eq!(click["effects"][0]["folder"], json!("/other"));
        assert_eq!(click["effects"][0]["rel_path"], json!("x.jpg"));
    }

    #[test]
    fn test_fallback_to_observations_when_global_stats_unsupported() {
        let host = FakeHost(Arc::new(Mutex::new(FakeHostInner {
            global_stats: None,
            observations: json!({
                "observations": [
                    {
                        "folder": "/photos/nj", "rel_path": "a.jpg", "subject_index": 0,
                        "sci_name": "Alcedo atthis", "zh_name": "普通翠鸟",
                        "observed_at": "2026:05:12 08:00:00", "lat": 32.06, "lng": 118.84,
                        "location_name": null, "notes": null
                    },
                    {
                        "folder": "/photos/nj", "rel_path": "no-gps.jpg", "subject_index": 0,
                        "sci_name": "Passer montanus", "zh_name": "麻雀",
                        "observed_at": null, "lat": null, "lng": null,
                        "location_name": null, "notes": null
                    }
                ]
            }),
            ..Default::default()
        })));
        let shared = FootprintShared::new();
        let _ = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        wait_for_refresh(&shared);

        let value = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        let serialized = serde_json::to_string(&value["tree"]).unwrap();
        assert!(serialized.contains("仅显示当前目录的观测记录"));
        assert!(serialized.contains("普通翠鸟"));
        assert!(
            host.calls()
                .iter()
                .any(|(m, _)| m == "host.library.observations")
        );
        let actions = find_first_jump_actions(&value["tree"]);
        let click = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "click", "id": actions[0] }
            }),
        )
        .unwrap();
        assert_eq!(click["effects"][0]["type"], json!("jump_to_photo"));
        assert_eq!(click["effects"][0]["rel_path"], json!("a.jpg"));
        assert_eq!(click["effects"][0]["folder"], json!("/photos/nj"));
    }

    #[test]
    fn test_toggle_and_source_filter_events() {
        let host = FakeHost(Arc::new(Mutex::new(FakeHostInner {
            global_stats: Some(sample_stats()),
            settings: HashMap::from([(SETTING_CLUSTER.to_string(), json!(true))]),
            ..Default::default()
        })));
        let shared = FootprintShared::new();
        let _ = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        wait_for_refresh(&shared);
        assert!(shared.state.lock().unwrap().cluster_nearby);

        let _ = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "toggle_changed", "id": SETTING_CLUSTER, "checked": false }
            }),
        )
        .unwrap();
        assert!(!shared.state.lock().unwrap().cluster_nearby);
        assert_eq!(host.setting(SETTING_CLUSTER), Some(json!(false)));
        {
            let st = shared.state.lock().unwrap();
            let snap = st.snapshot.as_deref().unwrap();
            assert_eq!(build_groups(snap, None, st.cluster_nearby, None).len(), 3);
        }

        let _ = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "select_changed", "id": "source_filter", "value": "photos" }
            }),
        )
        .unwrap();
        wait_for_refresh(&shared);
        assert_eq!(shared.state.lock().unwrap().source_filter, "photos");
        assert_eq!(host.setting(SETTING_SOURCE_FILTER), Some(json!("photos")));
        assert!(host.calls().iter().any(|(m, p)| {
            m == "host.library.global_stats" && p.get("source_filter") == Some(&json!("photos"))
        }));
    }

    #[test]
    fn test_species_filter_click_updates_tree() {
        let host = FakeHost::with_global_stats(sample_stats());
        let shared = FootprintShared::new();
        let _ = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        wait_for_refresh(&shared);

        let value = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "click", "id": "filter_species:普通翠鸟" }
            }),
        )
        .unwrap();
        assert_eq!(
            shared.state.lock().unwrap().filter_species.as_deref(),
            Some("普通翠鸟")
        );
        let serialized = serde_json::to_string(&value["tree"]).unwrap();
        assert!(serialized.contains("清除物种筛选"));
        let _ = handle_request(
            &host,
            &shared,
            "ui.event",
            &json!({
                "slotId": "map",
                "ctx": ctx("/photos/nj"),
                "event": { "type": "click", "id": "clear_filter" }
            }),
        )
        .unwrap();
        assert!(shared.state.lock().unwrap().filter_species.is_none());
    }

    #[test]
    fn test_map_image_uses_plugin_asset_and_fallback() {
        assert_eq!(
            map_image_source_for_dir(None),
            ImageSource::PluginAsset {
                path: MAP_ASSET_NAME.to_string(),
            }
        );
        let bundle_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        assert_eq!(
            map_image_source_for_dir(Some(&bundle_dir)),
            ImageSource::PluginAsset {
                path: MAP_ASSET_NAME.to_string(),
            }
        );
        let missing_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert!(matches!(
            map_image_source_for_dir(Some(&missing_dir)),
            ImageSource::Base64Png { .. }
        ));
    }

    #[test]
    fn test_species_ranking_filters_unrecognized_and_sorts_desc() {
        let snapshot = parse_global_stats(json!({
            "points": [],
            "species": [
                { "zh_name": "未识别", "count": 99, "photo_count": 99 },
                { "zh_name": "<未识别>", "count": 88, "photo_count": 88 },
                { "zh_name": "麻雀", "count": 2, "photo_count": 2 },
                { "zh_name": "普通翠鸟", "count": 5, "photo_count": 4 },
                { "zh_name": "", "count": 1 }
            ],
            "lifer": [
                { "zh_name": "未识别", "count": 3 },
                { "zh_name": "<未识别>", "count": 2 },
                { "zh_name": "麻雀", "count": 1 }
            ],
            "provinces": []
        }))
        .unwrap();
        let names: Vec<&str> = snapshot
            .species
            .iter()
            .map(|s| s.zh_name.as_str())
            .collect();
        assert_eq!(names, vec!["普通翠鸟", "麻雀"]);
        let lifer_names: Vec<&str> = snapshot.lifer.iter().map(|s| s.zh_name.as_str()).collect();
        assert_eq!(lifer_names, vec!["麻雀"]);
    }

    #[test]
    fn test_map_layer_geojson_hotspots_are_consumed() {
        let hotspots = parse_hotspots_json(EMBEDDED_MAP_LAYER);
        assert!(!hotspots.is_empty());
        assert!(hotspots.iter().any(|h| h.name.contains("紫金山")));
        let host = FakeHost::with_global_stats(sample_stats());
        let shared = FootprintShared::new();
        let value = handle_request(
            &host,
            &shared,
            "ui.render",
            &json!({ "slotId": "map", "ctx": ctx("/photos/nj"), "event": null }),
        )
        .unwrap();
        wait_for_refresh(&shared);
        let serialized = serde_json::to_string(&value["tree"]).unwrap();
        assert!(serialized.contains("观鸟热点"));
        assert!(serialized.contains("江苏南京紫金山"));
    }

    #[test]
    fn test_bundled_manifest_declares_settings_schema() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../external-plugins/pitta.bundled.footprint-map/plugin.toml");
        let manifest = photo_plugin::PluginManifest::from_toml_file(&manifest_path)
            .expect("footprint plugin.toml must parse cleanly");
        let keys: Vec<&str> = manifest
            .settings_schema
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert!(keys.contains(&SETTING_CLUSTER));
        assert!(keys.contains(&SETTING_SOURCE_FILTER));
    }
}

// ── 进程内宿主直调适配器（append-only，不影响独立进程入口）──

#[derive(Clone)]
struct InProcessHost(Arc<dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync>);

impl HostRpc for InProcessHost {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        (self.0)(method, params)
    }
}

/// 进程内会话状态（包装插件自身 `FootprintShared`）。
pub struct InProcessSession(Arc<FootprintShared>);

impl Default for InProcessSession {
    fn default() -> Self {
        Self(FootprintShared::new())
    }
}

/// 进程内直调入口：与独立进程 JSON-RPC 服务共用完全一致的 `handle_request`。
pub fn handle_in_process_request(
    session: &InProcessSession,
    host_call: Arc<dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let host = InProcessHost(host_call);
    handle_request(&host, &session.0, method, params)
}
