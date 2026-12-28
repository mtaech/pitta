//! 鸟种名录与生涯统计进程插件。
//!
//! 通过宿主 Socket JSON-RPC 2.0 通信；目录观测与全局生涯统计来自宿主通用服务，
//! 插件只负责聚合、筛选排序与声明式 UiNode 输出。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ListItem, SelectOption, SemanticTone, Spacing, TextStyle,
    Tone, UiEvent, UiNode, UiResponse,
};
use serde_json::{Map, Value, json};

mod atlas;
use atlas::{
    AtlasSnapshot, AtlasSortMode, FALLBACK_FAMILY_CN, MONTH_LABELS, ProtectionInfo, SpeciesEntry,
    SpeciesPhoto, distinct_families, filter_entries, format_date_span, format_ymd, group_by_family,
    sort_entries,
};

/// Socket 进程插件协议版本（与宿主 `PROCESS_PROTOCOL_VERSION` 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-atlas";
const PLUGIN_METHODS: [&str; 6] = [
    "initialize",
    "ui.render",
    "ui.event",
    "overlay.badges",
    "smart_filter.evaluate",
    "catalog.lookup",
];
/// 清单动作 `view.open_atlas`（命令面板派发时 slotId = command）。
pub const ACTION_VIEW_OPEN_ATLAS: &str = "view.open_atlas";
/// 鸟种名录中央视图槽位（与清单 `view_id = "species_atlas"` 一致）。
pub const CENTER_SLOT: &str = "species_atlas";
/// 单张照片徽标叠加槽位（UiNode 形态的最小可行叠加层）。
pub const OVERLAY_SLOT: &str = "lifer_protection";
const MAX_PHOTO_ROWS: usize = 200;
const PANE_MAX_HEIGHT: f32 = 480.0;
const MAX_METADATA_CACHE: usize = 512;

/// 插件进程内存状态。
#[derive(Debug, Clone)]
pub struct PluginState {
    snapshot: Option<AtlasSnapshot>,
    snapshot_folder: Option<String>,
    global_stats_supported: Option<bool>,
    selected_species: Option<String>,
    search_query: String,
    sort_mode: AtlasSortMode,
    family_filter: Option<String>,
    selected_photos: Vec<SpeciesPhoto>,
    protection_cache: HashMap<String, Option<ProtectionInfo>>,
    protection_in_flight: HashSet<String>,
    metadata_cache: HashMap<(String, String), Value>,
    metadata_in_flight: HashSet<(String, String)>,
    settings_cache: HashMap<String, bool>,
    last_error: Option<String>,
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            snapshot: None,
            snapshot_folder: None,
            global_stats_supported: None,
            selected_species: None,
            search_query: String::new(),
            sort_mode: AtlasSortMode::default(),
            family_filter: None,
            selected_photos: Vec::new(),
            protection_cache: HashMap::new(),
            protection_in_flight: HashSet::new(),
            metadata_cache: HashMap::new(),
            metadata_in_flight: HashSet::new(),
            settings_cache: HashMap::new(),
            last_error: None,
        }
    }
}

/// 宿主 RPC 抽象：便于单测注入假宿主，并支持异步预取缓存。
trait HostRpc {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
    fn prefetch_metadata(&mut self, _folder: String, _rel_path: String) {}
    fn prefetch_protection(
        &mut self,
        _species_name: String,
        _cn_name: String,
        _latin_name: Option<String>,
    ) {
    }
}

struct LiveHost {
    caller: HostCaller,
    state: Arc<Mutex<PluginState>>,
}

impl LiveHost {
    fn new(caller: HostCaller, state: Arc<Mutex<PluginState>>) -> Self {
        Self { caller, state }
    }
}

fn call_host_caller(caller: &HostCaller, method: &str, params: Value) -> Result<Value, String> {
    match caller.request(method, params) {
        Ok(value) => Ok(value),
        Err(RpcError::Remote(message)) => Err(message),
        Err(err) => Err(format!("宿主服务请求失败: {err}")),
    }
}

impl HostRpc for LiveHost {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        call_host_caller(&self.caller, method, params)
    }

    fn prefetch_metadata(&mut self, folder: String, rel_path: String) {
        let caller = self.caller.clone();
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            let meta = call_host_caller(
                &caller,
                "host.library.metadata",
                json!({ "rel_path": rel_path }),
            )
            .ok();
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let key = (folder, rel_path);
            guard.metadata_in_flight.remove(&key);
            if let Some(meta) = meta {
                if guard.metadata_cache.len() >= MAX_METADATA_CACHE {
                    guard.metadata_cache.clear();
                }
                guard.metadata_cache.insert(key, meta);
            }
        });
    }

    fn prefetch_protection(
        &mut self,
        species_name: String,
        cn_name: String,
        latin_name: Option<String>,
    ) {
        let caller = self.caller.clone();
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            let params = build_protection_params(&cn_name, latin_name.as_deref());
            let info = call_host_caller(&caller, "host.catalog.protection", params)
                .ok()
                .and_then(|value| ProtectionInfo::from_value(&value));
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.protection_in_flight.remove(&species_name);
            guard.protection_cache.insert(species_name, info);
        });
    }
}

fn open_center_view_response() -> UiResponse {
    UiResponse {
        tree: None,
        effects: vec![HostEffect::OpenCenterView {
            slot_id: CENTER_SLOT.to_string(),
        }],
    }
}

fn effective_setting_bool<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    ctx: &Value,
    key: &str,
    default: bool,
) -> bool {
    if let Some(value) = ctx
        .get("settings")
        .and_then(|settings| settings.get(key))
        .and_then(Value::as_bool)
    {
        state.settings_cache.insert(key.to_string(), value);
        return value;
    }
    if let Some(&cached) = state.settings_cache.get(key) {
        return cached;
    }
    let value = host
        .call("host.settings.get", json!({ "key": key }))
        .ok()
        .and_then(|resp| resp.get("value").and_then(Value::as_bool))
        .unwrap_or(default);
    state.settings_cache.insert(key.to_string(), value);
    value
}

fn handle_request<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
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
            let resp = render_slot(host, state, slot, &ctx)?;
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
            let resp = handle_event(host, state, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "overlay.badges" => handle_overlay_badges(host, state, params),
        "smart_filter.evaluate" => handle_smart_filter(host, state, params),
        "catalog.lookup" => handle_catalog_lookup(host, params),
        other => Err(format!("未知方法: {other}")),
    }
}

fn fetch_snapshot_from_host<H: HostRpc>(
    host: &mut H,
    active_folder: Option<&str>,
    mut global_supported: Option<bool>,
) -> (AtlasSnapshot, Option<bool>) {
    let mut loaded: Option<AtlasSnapshot> = None;
    if global_supported != Some(false) {
        match host.call(
            "host.library.global_stats",
            json!({ "folder": active_folder }),
        ) {
            Ok(value) => {
                if let Some(snapshot) = AtlasSnapshot::from_global_stats(&value) {
                    global_supported = Some(true);
                    loaded = Some(snapshot);
                } else {
                    global_supported = Some(false);
                }
            }
            Err(_) => global_supported = Some(false),
        }
    }

    if loaded.as_ref().is_none_or(|s| s.entries.is_empty()) {
        let observations = host
            .call("host.library.observations", json!({}))
            .unwrap_or_else(|_| json!({ "observations": [] }));
        let has_observations = observations
            .get("observations")
            .and_then(Value::as_array)
            .is_some_and(|rows| !rows.is_empty());
        let list = if has_observations {
            None
        } else {
            host.call("host.library.list", json!({})).ok()
        };
        let fallback =
            AtlasSnapshot::from_observations(list.as_ref(), &observations, active_folder);
        if loaded.as_ref().is_none_or(|s| s.entries.is_empty()) {
            loaded = Some(fallback);
        }
    }

    (loaded.unwrap_or_default(), global_supported)
}

fn commit_snapshot(
    state: &mut PluginState,
    active_folder: Option<String>,
    snapshot: AtlasSnapshot,
    global_supported: Option<bool>,
) {
    let folder_changed = state.snapshot_folder != active_folder;
    if folder_changed {
        state.metadata_cache.clear();
        state.metadata_in_flight.clear();
    }
    state.snapshot_folder = active_folder;
    state.global_stats_supported = global_supported;
    if let Some(selected) = state.selected_species.as_deref()
        && snapshot.find(selected).is_none()
    {
        state.selected_species = None;
    }
    state.snapshot = Some(snapshot);
    state.last_error = None;
}

fn load_snapshot<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    ctx: &Value,
    force: bool,
) -> Result<(), String> {
    let active_folder = ctx
        .get("activeFolder")
        .and_then(Value::as_str)
        .map(str::to_string);
    let folder_changed = state.snapshot_folder != active_folder;
    if !force && !folder_changed && state.snapshot.is_some() {
        return Ok(());
    }
    let (snapshot, global_supported) =
        fetch_snapshot_from_host(host, active_folder.as_deref(), state.global_stats_supported);
    commit_snapshot(state, active_folder, snapshot, global_supported);
    Ok(())
}

fn preload_snapshot_unlocked<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    force: bool,
    reset_global_flag: bool,
) {
    let active_folder = ctx
        .get("activeFolder")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (need_load, global_supported) = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let folder_changed = guard.snapshot_folder != active_folder;
        let need = force || folder_changed || guard.snapshot.is_none();
        let supported = if reset_global_flag {
            None
        } else {
            guard.global_stats_supported
        };
        (need, supported)
    };
    if !need_load {
        return;
    }
    let (snapshot, next_supported) =
        fetch_snapshot_from_host(host, active_folder.as_deref(), global_supported);
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if reset_global_flag {
        guard.protection_cache.clear();
        guard.protection_in_flight.clear();
        guard.metadata_cache.clear();
        guard.metadata_in_flight.clear();
        guard.settings_cache.clear();
    }
    commit_snapshot(&mut guard, active_folder, snapshot, next_supported);
}

fn build_protection_params(cn_name: &str, latin_name: Option<&str>) -> Value {
    let mut params = Map::new();
    let cn = cn_name.trim();
    if !cn.is_empty() {
        params.insert("cn_name".to_string(), json!(cn));
    }
    if let Some(latin) = latin_name.map(str::trim).filter(|s| !s.is_empty()) {
        params.insert("latin_name".to_string(), json!(latin));
    }
    Value::Object(params)
}

fn fetch_protection<H: HostRpc>(host: &mut H, state: &mut PluginState, entry: &SpeciesEntry) {
    if state.protection_cache.contains_key(&entry.species_name) {
        return;
    }
    let cn = if !entry.cn_name.trim().is_empty() {
        entry.cn_name.trim()
    } else {
        entry.species_name.trim()
    };
    let params = build_protection_params(cn, entry.latin_name.as_deref());
    let info = host
        .call("host.catalog.protection", params)
        .ok()
        .and_then(|value| ProtectionInfo::from_value(&value));
    state
        .protection_cache
        .insert(entry.species_name.clone(), info);
}

fn schedule_protection_prefetch<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    entry: &SpeciesEntry,
) {
    if entry.cn_level.is_some() || entry.iucn.is_some() {
        return;
    }
    if state.protection_cache.contains_key(&entry.species_name)
        || !state
            .protection_in_flight
            .insert(entry.species_name.clone())
    {
        return;
    }
    let cn = if !entry.cn_name.trim().is_empty() {
        entry.cn_name.trim().to_string()
    } else {
        entry.species_name.trim().to_string()
    };
    host.prefetch_protection(entry.species_name.clone(), cn, entry.latin_name.clone());
}

fn effective_protection(state: &PluginState, entry: &SpeciesEntry) -> Option<ProtectionInfo> {
    let base = ProtectionInfo::from_entry(entry);
    let cached = state
        .protection_cache
        .get(&entry.species_name)
        .cloned()
        .flatten();
    match base {
        Some(base) => Some(base.merged(cached)),
        None => cached,
    }
}

fn sync_selected_photos(state: &mut PluginState) {
    state.selected_photos = state
        .selected_species
        .as_deref()
        .and_then(|selected| {
            state
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.find(selected))
                .map(|entry| entry.photos.clone())
        })
        .unwrap_or_default();
}

fn ensure_selected_protection<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    ctx: &Value,
    allow_sync_rpc: bool,
) {
    if !effective_setting_bool(host, state, ctx, "show_protection_badge", true) {
        return;
    }
    let Some(selected) = state.selected_species.clone() else {
        return;
    };
    let Some(entry) = state
        .snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.find(&selected))
        .cloned()
    else {
        return;
    };
    if entry.cn_level.is_none() && entry.iucn.is_none() {
        if allow_sync_rpc {
            fetch_protection(host, state, &entry);
        } else {
            schedule_protection_prefetch(host, state, &entry);
        }
    }
}

fn render_slot<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_VIEW_OPEN_ATLAS {
        return Ok(open_center_view_response());
    }
    if slot == OVERLAY_SLOT {
        let tree = render_overlay_node(host, state, ctx)?;
        return Ok(UiResponse {
            tree: Some(tree),
            effects: Vec::new(),
        });
    }
    load_snapshot(host, state, ctx, false)?;
    sync_selected_photos(state);
    // ui.render 绝不阻塞在未缓存的保护查询 RPC 上，仅异步预取。
    ensure_selected_protection(host, state, ctx, false);
    let show_protection = effective_setting_bool(host, state, ctx, "show_protection_badge", true);
    Ok(UiResponse {
        tree: Some(render_atlas_tree(state, show_protection)),
        effects: Vec::new(),
    })
}

fn handle_event<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if slot == ACTION_VIEW_OPEN_ATLAS {
        return Ok(open_center_view_response());
    }
    if slot == OVERLAY_SLOT {
        let tree = render_overlay_node(host, state, ctx)?;
        return Ok(UiResponse {
            tree: Some(tree),
            effects: Vec::new(),
        });
    }

    let mut effects: Vec<HostEffect> = Vec::new();
    match event {
        UiEvent::Click { id } if id == ACTION_VIEW_OPEN_ATLAS => {
            return Ok(open_center_view_response());
        }
        UiEvent::Mount => {
            load_snapshot(host, state, ctx, true)?;
        }
        UiEvent::ContextChanged => {
            load_snapshot(host, state, ctx, false)?;
        }
        UiEvent::Click { id } if id == "atlas.refresh" => {
            state.global_stats_supported = None;
            state.protection_cache.clear();
            state.protection_in_flight.clear();
            state.metadata_cache.clear();
            state.metadata_in_flight.clear();
            state.settings_cache.clear();
            load_snapshot(host, state, ctx, true)?;
        }
        UiEvent::Click { id } if id.starts_with("atlas.species:") => {
            load_snapshot(host, state, ctx, false)?;
            let name = id.trim_start_matches("atlas.species:").to_string();
            if state
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.find(&name).is_some())
            {
                state.selected_species = Some(name);
            }
        }
        UiEvent::Click { id } if id.starts_with("atlas.jump:") => {
            load_snapshot(host, state, ctx, false)?;
            sync_selected_photos(state);
            let index = id.trim_start_matches("atlas.jump:").parse::<usize>().ok();
            if let Some(photo) = index.and_then(|idx| state.selected_photos.get(idx).cloned()) {
                let folder = if photo.folder.trim().is_empty() {
                    ctx.get("activeFolder")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                } else {
                    photo.folder.clone()
                };
                if folder.is_empty() {
                    effects.push(HostEffect::Notify {
                        message: "缺少照片所在目录，无法跳转".to_string(),
                        is_error: true,
                    });
                } else {
                    effects.push(HostEffect::JumpToPhoto {
                        folder,
                        rel_path: photo.rel_path.clone(),
                    });
                }
            }
        }
        UiEvent::TextChanged { id, value } if id == "atlas.search" => {
            state.search_query = value;
        }
        UiEvent::TextSubmitted { id, value } if id == "atlas.search" => {
            state.search_query = value;
        }
        UiEvent::SelectChanged { id, value } if id == "atlas.sort" => {
            state.sort_mode = AtlasSortMode::parse(&value);
        }
        UiEvent::SelectChanged { id, value } if id == "atlas.family" => {
            state.family_filter = if value.trim().is_empty() || value == "all" {
                None
            } else {
                Some(value)
            };
        }
        _ => {}
    }

    load_snapshot(host, state, ctx, false)?;
    sync_selected_photos(state);
    ensure_selected_protection(host, state, ctx, true);
    let show_protection = effective_setting_bool(host, state, ctx, "show_protection_badge", true);
    Ok(UiResponse {
        tree: Some(render_atlas_tree(state, show_protection)),
        effects,
    })
}

fn render_atlas_tree(state: &mut PluginState, show_protection: bool) -> UiNode {
    let snapshot = state.snapshot.clone().unwrap_or_default();
    let families = distinct_families(&snapshot.entries);
    let mut filtered = filter_entries(
        &snapshot.entries,
        &state.search_query,
        state.family_filter.as_deref(),
    );
    sort_entries(&mut filtered, state.sort_mode);
    let selected_entry = state
        .selected_species
        .as_deref()
        .and_then(|name| snapshot.find(name))
        .cloned();
    state.selected_photos = selected_entry
        .as_ref()
        .map(|entry| entry.photos.clone())
        .unwrap_or_default();

    let source_label = if snapshot.global_source {
        "全局生涯统计"
    } else {
        "当前目录观测"
    };
    let mut root_children = vec![UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Text {
                value: "鸟种名录".to_string(),
                style: TextStyle::Title,
                tone: Tone::Primary,
            },
            UiNode::Badge {
                label: format!("{} 种", snapshot.entries.len()),
                tone: SemanticTone::Accent,
            },
            UiNode::Text {
                value: source_label.to_string(),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            },
        ],
    }];

    let mut kpis = vec![
        UiNode::KeyValue {
            label: "记录鸟种".to_string(),
            value: snapshot.entries.len().to_string(),
            mono: true,
        },
        UiNode::KeyValue {
            label: "识别个体".to_string(),
            value: snapshot.total_photos.to_string(),
            mono: true,
        },
        UiNode::KeyValue {
            label: "覆盖目录".to_string(),
            value: snapshot.folder_count.to_string(),
            mono: true,
        },
    ];
    if snapshot.total_imported > 0 {
        kpis.push(UiNode::KeyValue {
            label: "导入记录".to_string(),
            value: snapshot.total_imported.to_string(),
            mono: true,
        });
    }
    root_children.push(UiNode::HStack {
        gap: Spacing::Md,
        align: Align::Center,
        children: kpis,
    });

    let sort_options = AtlasSortMode::all()
        .iter()
        .map(|mode| SelectOption {
            value: mode.as_str().to_string(),
            label: mode.label().to_string(),
        })
        .collect();
    let mut family_options = vec![SelectOption {
        value: "all".to_string(),
        label: "全部科".to_string(),
    }];
    for (family, count) in &families {
        family_options.push(SelectOption {
            value: family.clone(),
            label: format!("{family} {count}"),
        });
    }
    let family_value = state
        .family_filter
        .clone()
        .unwrap_or_else(|| "all".to_string());
    root_children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Select {
                id: "atlas.sort".to_string(),
                label: "排序".to_string(),
                value: state.sort_mode.as_str().to_string(),
                options: sort_options,
            },
            UiNode::Select {
                id: "atlas.family".to_string(),
                label: "科".to_string(),
                value: family_value,
                options: family_options,
            },
            UiNode::Button {
                id: "atlas.refresh".to_string(),
                label: "刷新".to_string(),
                variant: ButtonVariant::Secondary,
                disabled: false,
            },
        ],
    });
    root_children.push(UiNode::TextInput {
        id: "atlas.search".to_string(),
        placeholder: "检索鸟种 / 学名 / 科".to_string(),
        value: state.search_query.clone(),
        secret: false,
    });
    if let Some(error) = &state.last_error {
        root_children.push(UiNode::Text {
            value: error.clone(),
            style: TextStyle::Caption,
            tone: Tone::Danger,
        });
    }
    root_children.push(UiNode::Divider);
    root_children.push(UiNode::Split {
        ratio: 0.4,
        left: Box::new(render_species_pane(&filtered, state.sort_mode)),
        right: Box::new(render_detail_pane(
            state,
            show_protection,
            selected_entry.as_ref(),
            snapshot.global_source,
        )),
    });
    UiNode::VStack {
        gap: Spacing::Md,
        children: root_children,
    }
}

fn render_species_pane(entries: &[SpeciesEntry], sort_mode: AtlasSortMode) -> UiNode {
    if entries.is_empty() {
        return UiNode::ScrollArea {
            max_height: Some(PANE_MAX_HEIGHT),
            child: Box::new(UiNode::List {
                items: Vec::new(),
                empty_text: "没有匹配的鸟种记录".to_string(),
            }),
        };
    }
    if sort_mode == AtlasSortMode::ByFamily {
        let groups = group_by_family(entries);
        let mut children = Vec::new();
        for group in groups {
            let items = group.entries.iter().map(species_list_item).collect();
            let title = match group
                .family_latin
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                Some(latin) => format!("{} {}  {} 种", group.family_cn, latin, group.entries.len()),
                None => format!("{}  {} 种", group.family_cn, group.entries.len()),
            };
            children.push(UiNode::Section {
                title,
                collapsible: true,
                children: vec![UiNode::List {
                    items,
                    empty_text: "该科暂无物种".to_string(),
                }],
            });
        }
        UiNode::ScrollArea {
            max_height: Some(PANE_MAX_HEIGHT),
            child: Box::new(UiNode::VStack {
                gap: Spacing::Sm,
                children,
            }),
        }
    } else {
        let items = entries.iter().map(species_list_item).collect();
        UiNode::ScrollArea {
            max_height: Some(PANE_MAX_HEIGHT),
            child: Box::new(UiNode::List {
                items,
                empty_text: "没有匹配的鸟种记录".to_string(),
            }),
        }
    }
}

fn species_list_item(entry: &SpeciesEntry) -> ListItem {
    let mut parts: Vec<String> = Vec::new();
    if let Some(latin) = entry
        .latin_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(latin.to_string());
    }
    let family = entry.family_display();
    if family != FALLBACK_FAMILY_CN {
        parts.push(family.to_string());
    }
    if let Some(span) = format_date_span(entry.first_date.as_deref(), entry.last_date.as_deref()) {
        parts.push(span);
    }
    let subtitle = (!parts.is_empty()).then(|| parts.join("  "));
    ListItem {
        id: entry.species_name.clone(),
        title: entry.display_name().to_string(),
        subtitle,
        badge: Some(count_summary(entry.photo_count, entry.imported_count)),
        action_id: Some(format!("atlas.species:{}", entry.species_name)),
    }
}

fn count_summary(photo_count: i64, imported_count: i64) -> String {
    match (photo_count.max(0), imported_count.max(0)) {
        (photos, 0) => format!("{photos} 条"),
        (0, imported) => format!("{imported} 记录"),
        (photos, imported) => format!("{photos} 张 / {imported} 记录"),
    }
}

fn render_detail_pane(
    state: &PluginState,
    show_protection: bool,
    selected: Option<&SpeciesEntry>,
    global_source: bool,
) -> UiNode {
    let Some(entry) = selected else {
        return UiNode::ScrollArea {
            max_height: Some(PANE_MAX_HEIGHT),
            child: Box::new(UiNode::Text {
                value: "从左侧选择物种查看标本档案".to_string(),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            }),
        };
    };
    let protection = if show_protection {
        effective_protection(state, entry)
    } else {
        None
    };
    let mut header = vec![UiNode::Text {
        value: entry.display_name().to_string(),
        style: TextStyle::Title,
        tone: Tone::Primary,
    }];
    if let Some(latin) = entry
        .latin_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        header.push(UiNode::Text {
            value: latin.to_string(),
            style: TextStyle::Body,
            tone: Tone::Secondary,
        });
    }
    if let Some(protection) = &protection {
        if let Some(label) = protection.level_label() {
            let tone = if label.contains("一级") || label.contains("二级") {
                SemanticTone::Danger
            } else {
                SemanticTone::Warning
            };
            header.push(UiNode::Badge {
                label: label.to_string(),
                tone,
            });
        }
        if let Some(label) = protection.iucn_label() {
            let code = protection
                .iucn
                .as_deref()
                .map(str::trim)
                .map(str::to_ascii_uppercase);
            let tone = match code.as_deref() {
                Some("CR") | Some("EN") => SemanticTone::Danger,
                Some("VU") | Some("NT") => SemanticTone::Warning,
                _ => SemanticTone::Info,
            };
            header.push(UiNode::Badge { label, tone });
        }
    }

    let mut children = vec![UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: header,
    }];
    let mut kv = vec![UiNode::KeyValue {
        label: "学名".to_string(),
        value: entry
            .latin_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "未知".to_string()),
        mono: false,
    }];
    let family_value = match entry
        .family_latin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(latin) => format!("{} {}", entry.family_display(), latin),
        None => entry.family_display().to_string(),
    };
    kv.push(UiNode::KeyValue {
        label: "科".to_string(),
        value: family_value,
        mono: false,
    });
    if let Some(order) = entry
        .order_cn
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        kv.push(UiNode::KeyValue {
            label: "目".to_string(),
            value: order.to_string(),
            mono: false,
        });
    }
    if let Some(genus) = entry
        .genus_cn
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        kv.push(UiNode::KeyValue {
            label: "属".to_string(),
            value: genus.to_string(),
            mono: false,
        });
    }
    kv.push(UiNode::KeyValue {
        label: "记录".to_string(),
        value: count_summary(entry.photo_count, entry.imported_count),
        mono: true,
    });
    if let Some(span) = format_date_span(entry.first_date.as_deref(), entry.last_date.as_deref()) {
        kv.push(UiNode::KeyValue {
            label: "首末目击".to_string(),
            value: span,
            mono: true,
        });
    }
    children.push(UiNode::VStack {
        gap: Spacing::Xs,
        children: kv,
    });

    if let Some(counts) = entry.monthly_counts {
        let cells = MONTH_LABELS
            .iter()
            .enumerate()
            .map(|(i, label)| UiNode::VStack {
                gap: Spacing::Xs,
                children: vec![
                    UiNode::Text {
                        value: label.to_string(),
                        style: TextStyle::Caption,
                        tone: Tone::Muted,
                    },
                    UiNode::Text {
                        value: counts[i].to_string(),
                        style: TextStyle::MonoCaption,
                        tone: Tone::Primary,
                    },
                ],
            })
            .collect();
        children.push(UiNode::VStack {
            gap: Spacing::Xs,
            children: vec![
                UiNode::Text {
                    value: "全年观测节律".to_string(),
                    style: TextStyle::Caption,
                    tone: Tone::Secondary,
                },
                UiNode::HStack {
                    gap: Spacing::Xs,
                    align: Align::End,
                    children: cells,
                },
            ],
        });
    }

    children.push(UiNode::Divider);
    let mut photo_children = Vec::new();
    if entry.photos.is_empty() {
        photo_children.push(UiNode::Text {
            value: "当前没有该物种的照片记录".to_string(),
            style: TextStyle::Caption,
            tone: Tone::Muted,
        });
    } else {
        let items = entry
            .photos
            .iter()
            .take(MAX_PHOTO_ROWS)
            .enumerate()
            .map(|(index, photo)| photo_list_item(index, photo, global_source))
            .collect();
        photo_children.push(UiNode::List {
            items,
            empty_text: "当前没有该物种的照片记录".to_string(),
        });
        if entry.photos.len() > MAX_PHOTO_ROWS {
            photo_children.push(UiNode::Text {
                value: format!("仅显示前 {MAX_PHOTO_ROWS} 张，共 {} 张", entry.photos.len()),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            });
        }
    }
    children.push(UiNode::Section {
        title: format!("照片 {}", entry.photos.len()),
        collapsible: false,
        children: photo_children,
    });
    UiNode::ScrollArea {
        max_height: Some(PANE_MAX_HEIGHT),
        child: Box::new(UiNode::VStack {
            gap: Spacing::Sm,
            children,
        }),
    }
}

fn photo_list_item(index: usize, photo: &SpeciesPhoto, include_folder: bool) -> ListItem {
    let mut parts: Vec<String> = Vec::new();
    if let Some(date) = photo.observed_at.as_deref() {
        parts.push(date.to_string());
    }
    if let Some(location) = photo
        .location_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(location.to_string());
    }
    if include_folder && !photo.folder.trim().is_empty() {
        parts.push(photo.folder.clone());
    }
    let subtitle = (!parts.is_empty()).then(|| parts.join("  "));
    ListItem {
        id: format!("photo:{}", photo.rel_path),
        title: photo.display_name().to_string(),
        subtitle,
        badge: None,
        action_id: Some(format!("atlas.jump:{index}")),
    }
}

fn is_unrecognized_species_placeholder(s: &str) -> bool {
    matches!(s.trim(), "" | "<未识别>" | "未识别")
}

fn photo_species_keys(photo: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    // 注意：顶层 display_name / displayName 在 PhotoContextSummary 中是文件名，绝不能当作物种名。
    for key in [
        "species_cn",
        "speciesCn",
        "cn_name",
        "cnName",
        "taxon_name",
        "taxonName",
        "species_latin",
        "speciesLatin",
        "latin_name",
        "latinName",
    ] {
        if let Some(value) = photo
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !is_unrecognized_species_placeholder(s))
        {
            keys.push(value.to_string());
        }
    }
    if let Some(subjects) = photo.get("subjects").and_then(Value::as_array) {
        for subject in subjects {
            for key in ["display_name", "latin_name", "displayName", "latinName"] {
                if let Some(value) = subject
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !is_unrecognized_species_placeholder(s))
                {
                    keys.push(value.to_string());
                }
            }
        }
    }
    keys
}

fn normalize_folder_for_match(raw: &str) -> String {
    let mut norm = raw.trim().replace('\\', "/");
    if let Some(rest) = norm
        .strip_prefix("//?/UNC/")
        .or_else(|| norm.strip_prefix("//?/unc/"))
    {
        norm = format!("//{rest}");
    } else if let Some(rest) = norm.strip_prefix("//?/") {
        norm = rest.to_string();
    }
    let trimmed = norm.trim_end_matches('/');
    let out = if trimmed.is_empty() && norm.starts_with('/') {
        "/".to_string()
    } else if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && norm.ends_with('/')
    {
        format!("{trimmed}/")
    } else {
        trimmed.to_string()
    };
    #[cfg(windows)]
    {
        out.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        out
    }
}

fn find_entry_by_photo_path<'a>(
    snapshot: &'a AtlasSnapshot,
    folder: &str,
    rel_path: &str,
) -> Option<&'a SpeciesEntry> {
    let norm_rel = rel_path.replace('\\', "/");
    let norm_folder = normalize_folder_for_match(folder);
    snapshot.entries.iter().find(|entry| {
        entry.photos.iter().any(|p| {
            let p_rel = p.rel_path.replace('\\', "/");
            if p_rel != norm_rel {
                return false;
            }
            if norm_folder.is_empty() || p.folder.trim().is_empty() {
                true
            } else {
                normalize_folder_for_match(&p.folder) == norm_folder
            }
        })
    })
}

fn find_entry_for_photo<'a>(
    snapshot: &'a AtlasSnapshot,
    photo: &Value,
) -> Option<&'a SpeciesEntry> {
    let keys = photo_species_keys(photo);
    if keys.is_empty() {
        return None;
    }
    snapshot.entries.iter().find(|entry| {
        [
            Some(entry.species_name.as_str()),
            Some(entry.cn_name.as_str()),
            entry.latin_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|candidate| !candidate.is_empty())
        .any(|candidate| keys.iter().any(|key| key.eq_ignore_ascii_case(candidate)))
    })
}

fn build_species_index(snapshot: &AtlasSnapshot) -> HashMap<String, usize> {
    let mut index: HashMap<String, usize> = HashMap::with_capacity(snapshot.entries.len() * 2);
    for (i, entry) in snapshot.entries.iter().enumerate() {
        for key in [
            Some(entry.species_name.as_str()),
            Some(entry.cn_name.as_str()),
            entry.latin_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        {
            index.entry(key.to_lowercase()).or_insert(i);
        }
    }
    index
}

fn find_entry_indexed<'a>(
    snapshot: &'a AtlasSnapshot,
    index: &HashMap<String, usize>,
    photo: &Value,
) -> Option<&'a SpeciesEntry> {
    photo_species_keys(photo).into_iter().find_map(|key| {
        index
            .get(&key.to_lowercase())
            .and_then(|&i| snapshot.entries.get(i))
    })
}

fn merge_cached_metadata<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    folder: &str,
    photo: &Value,
) -> Value {
    let mut merged = photo.clone();
    let Some(rel_path) = ["rel_path", "relPath"]
        .iter()
        .find_map(|key| photo.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return merged;
    };
    let key = (folder.to_string(), rel_path.clone());
    if let Some(meta) = state.metadata_cache.get(&key) {
        if let (Some(meta_obj), Some(obj)) = (meta.as_object(), merged.as_object_mut()) {
            for (k, v) in meta_obj {
                if obj.get(k).is_none_or(Value::is_null) {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
        return merged;
    }
    // 缺失物种或日期时仅触发异步预取，不在 ui.render 中执行同步 metadata RPC。
    let needs_meta = photo_species_keys(photo).is_empty() || photo_capture_date(photo).is_none();
    if needs_meta && state.metadata_in_flight.insert(key) {
        host.prefetch_metadata(folder.to_string(), rel_path);
    }
    merged
}

fn photo_capture_date(photo: &Value) -> Option<String> {
    [
        "date_taken",
        "dateTaken",
        "taken_at",
        "takenAt",
        "observed_at",
        "observedAt",
    ]
    .iter()
    .find_map(|key| photo.get(*key).and_then(Value::as_str))
    .and_then(format_ymd)
}

fn species_lifer_flag(snapshot: &AtlasSnapshot, entry: &SpeciesEntry) -> Option<bool> {
    if !snapshot.lifer_names.is_empty() {
        let in_list = [
            Some(entry.species_name.as_str()),
            Some(entry.cn_name.as_str()),
            entry.latin_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(|name| name.trim().to_lowercase())
        .any(|name| snapshot.lifer_names.contains(&name));
        return Some(in_list);
    }
    entry.lifer
}

fn is_lifer_photo(snapshot: &AtlasSnapshot, entry: &SpeciesEntry, photo: &Value) -> bool {
    if let Some(flag) = photo.get("is_lifer").and_then(Value::as_bool) {
        return flag;
    }
    if species_lifer_flag(snapshot, entry) == Some(false) {
        return false;
    }
    let mut date = photo_capture_date(photo);
    if date.is_none() {
        if let Some(rel_path) = ["rel_path", "relPath"]
            .iter()
            .find_map(|key| photo.get(*key).and_then(Value::as_str))
        {
            date = entry
                .photos
                .iter()
                .find(|candidate| candidate.rel_path == rel_path)
                .and_then(|candidate| candidate.observed_at.clone());
        }
    }
    if let (Some(first_date), Some(date)) = (entry.first_date.as_deref(), date.as_deref()) {
        return date == first_date;
    }
    if entry.first_date.is_some() {
        return false;
    }
    let rel_path = ["rel_path", "relPath"]
        .iter()
        .find_map(|key| photo.get(*key).and_then(Value::as_str));
    let Some(rel_path) = rel_path else {
        return false;
    };
    match entry
        .photos
        .iter()
        .filter(|candidate| candidate.observed_at.is_some())
        .min_by(|a, b| a.observed_at.cmp(&b.observed_at))
        .or_else(|| entry.photos.first())
    {
        Some(first) => first.rel_path == rel_path,
        None => false,
    }
}

fn badge_label_tone(label: &str) -> SemanticTone {
    if label.contains("一级") || label.contains("二级") {
        SemanticTone::Danger
    } else {
        SemanticTone::Warning
    }
}

fn badge_tone_str(tone: SemanticTone) -> &'static str {
    match tone {
        SemanticTone::Neutral => "neutral",
        SemanticTone::Accent => "accent",
        SemanticTone::Success => "success",
        SemanticTone::Warning => "warning",
        SemanticTone::Danger => "danger",
        SemanticTone::Info => "info",
    }
}

fn render_overlay_node<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    ctx: &Value,
) -> Result<UiNode, String> {
    load_snapshot(host, state, ctx, false)?;
    let show_lifer = effective_setting_bool(host, state, ctx, "show_lifer_badge", true);
    let show_protection = effective_setting_bool(host, state, ctx, "show_protection_badge", true);
    let folder = ctx
        .get("activeFolder")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let active_photo = ctx.get("activePhoto").cloned().unwrap_or(Value::Null);
    let photo = merge_cached_metadata(host, state, &folder, &active_photo);
    let snapshot = state.snapshot.clone().unwrap_or_default();
    let matched_entry = find_entry_for_photo(&snapshot, &photo)
        .or_else(|| {
            let rel_path = ["rel_path", "relPath"]
                .iter()
                .find_map(|key| photo.get(*key).and_then(Value::as_str))?;
            find_entry_by_photo_path(&snapshot, &folder, rel_path)
        })
        .cloned();
    let mut children = Vec::new();
    if let Some(entry) = matched_entry {
        if show_lifer && is_lifer_photo(&snapshot, &entry, &photo) {
            children.push(UiNode::Badge {
                label: "新种".to_string(),
                tone: SemanticTone::Accent,
            });
        }
        if show_protection {
            // 不在 ui.render 同步请求 host.catalog.protection，仅读缓存并异步预取。
            schedule_protection_prefetch(host, state, &entry);
            if let Some(protection) = effective_protection(state, &entry) {
                if protection.is_national_key()
                    && let Some(label) = protection.level_label()
                {
                    children.push(UiNode::Badge {
                        label: label.to_string(),
                        tone: badge_label_tone(label),
                    });
                }
                if let Some(label) = protection.iucn_label() {
                    children.push(UiNode::Badge {
                        label,
                        tone: SemanticTone::Info,
                    });
                }
            }
        }
    }
    Ok(UiNode::HStack {
        gap: Spacing::Xs,
        align: Align::Center,
        children,
    })
}

/// 批量徽标叠加查询（供宿主通用画布覆盖层在一次调用中获取当前目录照片徽标）。
fn handle_overlay_badges<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    params: &Value,
) -> Result<Value, String> {
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    load_snapshot(host, state, &ctx, false)?;
    let show_lifer = effective_setting_bool(host, state, &ctx, "show_lifer_badge", true);
    let show_protection = effective_setting_bool(host, state, &ctx, "show_protection_badge", true);
    let photos: Vec<Value> = match params.get("photos").and_then(Value::as_array) {
        Some(photos) => photos.clone(),
        None => host
            .call("host.library.list", json!({}))
            .ok()
            .and_then(|value| value.get("photos").and_then(Value::as_array).cloned())
            .unwrap_or_default(),
    };
    let snapshot = state.snapshot.clone().unwrap_or_default();
    let species_index = build_species_index(&snapshot);
    let mut out = Vec::with_capacity(photos.len());
    for photo in &photos {
        let Some(rel_path) = ["rel_path", "relPath"]
            .iter()
            .find_map(|key| photo.get(*key).and_then(Value::as_str))
            .map(str::to_string)
        else {
            continue;
        };
        let mut badges: Vec<Value> = Vec::new();
        if let Some(entry) = find_entry_indexed(&snapshot, &species_index, photo).cloned() {
            if show_lifer && is_lifer_photo(&snapshot, &entry, photo) {
                badges.push(json!({
                    "label": "新种",
                    "tone": badge_tone_str(SemanticTone::Accent),
                }));
            }
            if show_protection {
                if entry.cn_level.is_none() && entry.iucn.is_none() {
                    fetch_protection(host, state, &entry);
                }
                if let Some(protection) = effective_protection(state, &entry)
                    && protection.is_national_key()
                    && let Some(label) = protection.level_label()
                {
                    badges.push(json!({
                        "label": label,
                        "tone": badge_tone_str(badge_label_tone(label)),
                    }));
                }
            }
        }
        out.push(json!({ "rel_path": rel_path, "badges": badges }));
    }
    Ok(json!({ "badges": out }))
}

/// 快捷视图筛选求值（供宿主通用 `ui.smart_filter` 能力获取 lifer/protected 命中路径）。
fn handle_smart_filter<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    params: &Value,
) -> Result<Value, String> {
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    load_snapshot(host, state, &ctx, false)?;
    let photos: Vec<Value> = host
        .call("host.library.list", json!({}))
        .ok()
        .and_then(|value| value.get("photos").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let snapshot = state.snapshot.clone().unwrap_or_default();
    let species_index = build_species_index(&snapshot);
    let mut lifer_paths: Vec<String> = Vec::new();
    let mut protected_paths: Vec<String> = Vec::new();
    let mut lifer_seen: HashSet<String> = HashSet::new();
    let mut protected_seen: HashSet<String> = HashSet::new();
    for photo in &photos {
        let Some(rel_path) = ["rel_path", "relPath"]
            .iter()
            .find_map(|key| photo.get(*key).and_then(Value::as_str))
            .map(str::to_string)
        else {
            continue;
        };
        let Some(entry) = find_entry_indexed(&snapshot, &species_index, photo).cloned() else {
            continue;
        };
        if is_lifer_photo(&snapshot, &entry, photo) && lifer_seen.insert(rel_path.clone()) {
            lifer_paths.push(rel_path.clone());
        }
        if entry.cn_level.is_none() && entry.iucn.is_none() {
            fetch_protection(host, state, &entry);
        }
        if effective_protection(state, &entry).is_some_and(|info| info.is_national_key())
            && protected_seen.insert(rel_path.clone())
        {
            protected_paths.push(rel_path);
        }
    }
    let filters = vec![
        json!({
            "id": "lifer",
            "title": "个人新种",
            "count": lifer_paths.len(),
            "rel_paths": lifer_paths,
        }),
        json!({
            "id": "protected",
            "title": "重点保护",
            "count": protected_paths.len(),
            "rel_paths": protected_paths,
        }),
    ];
    Ok(json!({ "filters": filters }))
}

/// 名录查询（`taxonomy.catalog_provider` 进程化提案的插件侧实现）。
fn handle_catalog_lookup<H: HostRpc>(host: &mut H, params: &Value) -> Result<Value, String> {
    let mut request = Map::new();
    for key in ["cn_name", "latin_name"] {
        if let Some(value) = params
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            request.insert(key.to_string(), json!(value));
        }
    }
    if request.is_empty() {
        return Ok(json!({ "taxon": Value::Null }));
    }
    let request_value = Value::Object(request);
    match host.call("host.catalog.protection", request_value) {
        Ok(value) => {
            let Some(info) = ProtectionInfo::from_value(&value) else {
                return Ok(json!({ "taxon": Value::Null }));
            };
            let mut taxon = Map::new();
            if let Some(cn) = params.get("cn_name").and_then(Value::as_str) {
                taxon.insert("cn_name".to_string(), json!(cn));
            }
            if let Some(latin) = info.latin_name {
                taxon.insert("latin_name".to_string(), json!(latin));
            }
            if let Some(level) = info.cn_level {
                taxon.insert("cn_level".to_string(), json!(level));
            }
            if let Some(iucn) = info.iucn {
                taxon.insert("iucn".to_string(), json!(iucn));
            }
            if taxon.is_empty() {
                Ok(json!({ "taxon": Value::Null }))
            } else {
                Ok(json!({ "taxon": Value::Object(taxon) }))
            }
        }
        Err(_) => Ok(json!({ "taxon": Value::Null })),
    }
}

fn dispatch_rpc(
    caller: HostCaller,
    state: &Arc<Mutex<PluginState>>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    if method == "initialize" {
        return Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "name": PLUGIN_NAME,
            "methods": PLUGIN_METHODS,
        }));
    }
    if method == "catalog.lookup" {
        let mut live = LiveHost::new(caller, Arc::clone(state));
        return handle_catalog_lookup(&mut live, params);
    }
    let mut live = LiveHost::new(caller, Arc::clone(state));
    // 不持状态锁执行耗时快照拉取 RPC，避免刷新或冷启动阻塞并发 ui.render。
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    match method {
        "ui.render" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            if slot != ACTION_VIEW_OPEN_ATLAS {
                preload_snapshot_unlocked(&mut live, state, &ctx, false, false);
            }
        }
        "ui.event" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            if slot != ACTION_VIEW_OPEN_ATLAS {
                let event = params
                    .get("event")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<UiEvent>(v).ok())
                    .unwrap_or(UiEvent::Mount);
                if slot == CENTER_SLOT {
                    if matches!(&event, UiEvent::Click { id } if id == "atlas.refresh") {
                        preload_snapshot_unlocked(&mut live, state, &ctx, true, true);
                        // 刷新已完成，直接渲染最新快照避免二次加载。
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        sync_selected_photos(&mut guard);
                        ensure_selected_protection(&mut live, &mut guard, &ctx, false);
                        let show_protection = effective_setting_bool(
                            &mut live,
                            &mut guard,
                            &ctx,
                            "show_protection_badge",
                            true,
                        );
                        let resp = UiResponse {
                            tree: Some(render_atlas_tree(&mut guard, show_protection)),
                            effects: Vec::new(),
                        };
                        return serde_json::to_value(resp).map_err(|e| e.to_string());
                    } else if matches!(event, UiEvent::Mount) {
                        preload_snapshot_unlocked(&mut live, state, &ctx, true, false);
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        sync_selected_photos(&mut guard);
                        ensure_selected_protection(&mut live, &mut guard, &ctx, false);
                        let show_protection = effective_setting_bool(
                            &mut live,
                            &mut guard,
                            &ctx,
                            "show_protection_badge",
                            true,
                        );
                        let resp = UiResponse {
                            tree: Some(render_atlas_tree(&mut guard, show_protection)),
                            effects: Vec::new(),
                        };
                        return serde_json::to_value(resp).map_err(|e| e.to_string());
                    }
                }
                preload_snapshot_unlocked(&mut live, state, &ctx, false, false);
            }
        }
        "overlay.badges" | "smart_filter.evaluate" => {
            preload_snapshot_unlocked(&mut live, state, &ctx, false, false);
        }
        _ => {}
    }
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    handle_request(&mut live, &mut guard, method, params)
}

/// 启动全双工 Socket JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let state = Arc::new(Mutex::new(PluginState::default()));
    let state_for_handler = Arc::clone(&state);
    if let Err(err) = RpcConnection::serve_from_env(move |caller, method, params| {
        dispatch_rpc(caller, &state_for_handler, &method, &params)
    }) {
        eprintln!("photo-plugin-atlas 服务循环异常退出: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeHost {
        calls: Vec<(String, Value)>,
        global_stats: Option<Value>,
        observations: Value,
        photos: Vec<Value>,
        protection: HashMap<String, Value>,
        settings: HashMap<String, Value>,
        metadata: HashMap<String, Value>,
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                calls: Vec::new(),
                global_stats: None,
                observations: json!([]),
                photos: Vec::new(),
                protection: HashMap::new(),
                settings: HashMap::new(),
                metadata: HashMap::new(),
            }
        }
    }

    impl HostRpc for FakeHost {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            self.calls.push((method.to_string(), params.clone()));
            match method {
                "host.library.global_stats" => self
                    .global_stats
                    .clone()
                    .ok_or_else(|| "未支持的宿主服务方法: host.library.global_stats".to_string()),
                "host.library.observations" => {
                    Ok(json!({ "observations": self.observations.clone() }))
                }
                "host.library.list" => {
                    Ok(json!({ "folder": "/photos", "photos": self.photos.clone() }))
                }
                "host.library.metadata" => {
                    let rel = params.get("rel_path").and_then(Value::as_str).unwrap_or("");
                    self.metadata
                        .get(rel)
                        .cloned()
                        .ok_or_else(|| format!("当前目录未找到照片：{rel}"))
                }
                "host.catalog.protection" => {
                    let cn = params.get("cn_name").and_then(Value::as_str).unwrap_or("");
                    let latin = params
                        .get("latin_name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(value) = self
                        .protection
                        .get(cn)
                        .or_else(|| self.protection.get(latin))
                    {
                        Ok(value.clone())
                    } else {
                        let latin_value = if latin.is_empty() {
                            Value::Null
                        } else {
                            json!(latin)
                        };
                        Ok(json!({ "cn_level": null, "iucn": null, "latin_name": latin_value }))
                    }
                }
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(json!({ "value": self.settings.get(key).cloned().unwrap_or(Value::Null) }))
                }
                "host.catalog.lookup" => {
                    Err("未支持的宿主服务方法: host.catalog.lookup".to_string())
                }
                _ => Ok(Value::Null),
            }
        }
    }

    fn sample_global_stats() -> Value {
        json!({
            "total_photos": 9,
            "total_imported": 0,
            "folder_count": 2,
            "species": [
                {
                    "species_name": "普通翠鸟",
                    "latin_name": "Alcedo atthis",
                    "family_cn": "翠鸟科",
                    "family_latin": "Alcedinidae",
                    "order_cn": "佛法僧目",
                    "genus_cn": "翠鸟属",
                    "photo_count": 5,
                    "first_date": "2026-01-02",
                    "last_date": "2026-03-04",
                    "monthly_counts": [0,1,2,0,0,0,0,0,0,0,0,0],
                    "photos": [
                        { "folder": "/photos", "rel_path": "a.jpg", "base_name": "a.jpg", "observed_at": "2026-01-02" },
                        { "folder": "/photos", "rel_path": "c.jpg", "base_name": "c.jpg", "observed_at": "2026-03-04" }
                    ]
                },
                {
                    "species_name": "苍鹭",
                    "latin_name": "Ardea cinerea",
                    "family_cn": "鹭科",
                    "family_latin": "Ardeidae",
                    "photo_count": 4,
                    "first_date": "2026-02-01",
                    "last_date": "2026-02-01",
                    "photos": [
                        { "folder": "/photos", "rel_path": "b.jpg", "base_name": "b.jpg", "observed_at": "2026-02-01" }
                    ]
                }
            ]
        })
    }

    fn ctx() -> Value {
        json!({
            "activeFolder": "/photos",
            "settings": { "show_lifer_badge": true, "show_protection_badge": true }
        })
    }

    fn request<H: HostRpc>(
        host: &mut H,
        state: &mut PluginState,
        method: &str,
        params: Value,
    ) -> Value {
        handle_request(host, state, method, &params).unwrap()
    }

    #[test]
    fn test_initialize_and_action_open_center_view() {
        let mut host = FakeHost::new();
        let mut state = PluginState::default();
        let init = request(&mut host, &mut state, "initialize", json!({}));
        assert_eq!(init.get("protocolVersion").and_then(Value::as_u64), Some(2));
        let methods = init.get("methods").and_then(Value::as_array).unwrap();
        assert!(methods.iter().any(|m| m == "ui.render"));
        assert!(methods.iter().any(|m| m == "smart_filter.evaluate"));

        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({
                "slotId": ACTION_VIEW_OPEN_ATLAS,
                "event": { "type": "click", "id": ACTION_VIEW_OPEN_ATLAS }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenCenterView {
                slot_id: CENTER_SLOT.to_string()
            }]
        );
        let resp = request(
            &mut host,
            &mut state,
            "ui.render",
            json!({ "slotId": ACTION_VIEW_OPEN_ATLAS, "ctx": ctx() }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(
            matches!(&parsed.effects[0], HostEffect::OpenCenterView { slot_id } if slot_id == CENTER_SLOT)
        );
    }

    #[test]
    fn test_center_view_renders_global_stats_selects_species_and_jumps() {
        let mut host = FakeHost::new();
        host.global_stats = Some(sample_global_stats());
        host.protection.insert(
            "普通翠鸟".to_string(),
            json!({ "cn_level": "class2", "iucn": "LC", "latin_name": "Alcedo atthis" }),
        );
        let mut state = PluginState::default();
        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({ "slotId": CENTER_SLOT, "ctx": ctx(), "event": { "type": "mount" } }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(tree_json.contains("记录鸟种"));
        assert!(tree_json.contains("普通翠鸟"));
        assert!(tree_json.contains("苍鹭"));
        assert!(tree_json.contains("全局生涯统计"));
        assert!(!tree_json.contains('·'));

        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({
                "slotId": CENTER_SLOT,
                "ctx": ctx(),
                "event": { "type": "click", "id": "atlas.species:普通翠鸟" }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(tree_json.contains("国家二级保护"));
        assert!(tree_json.contains("全年观测节律"));
        assert!(tree_json.contains("a.jpg"));

        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({
                "slotId": CENTER_SLOT,
                "ctx": ctx(),
                "event": { "type": "click", "id": "atlas.jump:0" }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::JumpToPhoto {
                folder: "/photos".to_string(),
                rel_path: "a.jpg".to_string(),
            }]
        );
    }

    #[test]
    fn test_fallback_uses_observations_when_global_stats_unavailable() {
        let mut host = FakeHost::new();
        host.observations = json!([
            { "folder": "/photos", "rel_path": "a.jpg", "sci_name": "Alcedo atthis", "zh_name": "普通翠鸟", "observed_at": "2026-01-02" }
        ]);
        let mut state = PluginState::default();
        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({ "slotId": CENTER_SLOT, "ctx": ctx(), "event": { "type": "mount" } }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(tree_json.contains("当前目录观测"));
        assert!(tree_json.contains("普通翠鸟"));
        assert!(
            host.calls
                .iter()
                .any(|(m, _)| m == "host.library.observations")
        );
    }

    #[test]
    fn test_search_and_sort_events_reuse_cached_snapshot() {
        let mut host = FakeHost::new();
        host.global_stats = Some(sample_global_stats());
        let mut state = PluginState::default();
        request(
            &mut host,
            &mut state,
            "ui.event",
            json!({ "slotId": CENTER_SLOT, "ctx": ctx(), "event": { "type": "mount" } }),
        );
        let loads = host
            .calls
            .iter()
            .filter(|(m, _)| m == "host.library.global_stats")
            .count();
        assert_eq!(loads, 1);
        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({
                "slotId": CENTER_SLOT,
                "ctx": ctx(),
                "event": { "type": "text_changed", "id": "atlas.search", "value": "苍" }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(tree_json.contains("苍鹭"));
        assert!(!tree_json.contains("普通翠鸟"));
        let loads = host
            .calls
            .iter()
            .filter(|(m, _)| m == "host.library.global_stats")
            .count();
        assert_eq!(loads, 1);

        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({
                "slotId": CENTER_SLOT,
                "ctx": ctx(),
                "event": { "type": "select_changed", "id": "atlas.sort", "value": "by_family" }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(tree_json.contains("按科分组"));
        assert!(tree_json.contains("翠鸟科"));
    }

    #[test]
    fn test_overlay_badges_and_smart_filter_paths() {
        let mut host = FakeHost::new();
        host.global_stats = Some(sample_global_stats());
        host.photos = vec![
            json!({ "rel_path": "a.jpg", "species_cn": "普通翠鸟", "date_taken": "2026-01-02" }),
            json!({ "rel_path": "b.jpg", "species_cn": "苍鹭", "date_taken": "2026-02-01" }),
            json!({ "rel_path": "c.jpg", "species_cn": "普通翠鸟", "date_taken": "2026-03-04" }),
        ];
        host.protection.insert(
            "普通翠鸟".to_string(),
            json!({ "cn_level": "class2", "iucn": "LC", "latin_name": "Alcedo atthis" }),
        );
        let mut state = PluginState::default();
        let result = handle_request(
            &mut host,
            &mut state,
            "overlay.badges",
            &json!({ "ctx": ctx() }),
        )
        .unwrap();
        let badges = result.get("badges").and_then(Value::as_array).unwrap();
        assert_eq!(badges.len(), 3);
        let a_labels: Vec<&str> = badges[0]
            .get("badges")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b.get("label").and_then(Value::as_str))
            .collect();
        assert!(a_labels.contains(&"新种"));
        assert!(a_labels.contains(&"国家二级保护"));
        let c_labels: Vec<&str> = badges[2]
            .get("badges")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b.get("label").and_then(Value::as_str))
            .collect();
        assert!(!c_labels.contains(&"新种"));

        let filters = handle_request(
            &mut host,
            &mut state,
            "smart_filter.evaluate",
            &json!({ "ctx": ctx() }),
        )
        .unwrap();
        let list = filters.get("filters").and_then(Value::as_array).unwrap();
        let lifer = list
            .iter()
            .find(|f| f.get("id").and_then(Value::as_str) == Some("lifer"))
            .unwrap();
        let lifer_paths = lifer.get("rel_paths").and_then(Value::as_array).unwrap();
        assert!(lifer_paths.iter().any(|p| p == "a.jpg"));
        assert!(lifer_paths.iter().any(|p| p == "b.jpg"));
        assert!(!lifer_paths.iter().any(|p| p == "c.jpg"));
        let protected = list
            .iter()
            .find(|f| f.get("id").and_then(Value::as_str) == Some("protected"))
            .unwrap();
        let protected_paths = protected
            .get("rel_paths")
            .and_then(Value::as_array)
            .unwrap();
        assert!(protected_paths.iter().any(|p| p == "a.jpg"));
        assert!(!protected_paths.iter().any(|p| p == "b.jpg"));
    }

    #[test]
    fn test_catalog_lookup_falls_back_to_protection() {
        let mut host = FakeHost::new();
        host.protection.insert(
            "普通翠鸟".to_string(),
            json!({ "cn_level": "class2", "iucn": "LC", "latin_name": "Alcedo atthis" }),
        );
        let mut state = PluginState::default();
        let result = handle_request(
            &mut host,
            &mut state,
            "catalog.lookup",
            &json!({ "cn_name": "普通翠鸟" }),
        )
        .unwrap();
        let taxon = result.get("taxon").unwrap();
        assert_eq!(
            taxon.get("cn_name").and_then(Value::as_str),
            Some("普通翠鸟")
        );
        assert_eq!(
            taxon.get("latin_name").and_then(Value::as_str),
            Some("Alcedo atthis")
        );
        assert_eq!(
            taxon.get("cn_level").and_then(Value::as_str),
            Some("class2")
        );
        assert_eq!(taxon.get("iucn").and_then(Value::as_str), Some("LC"));
    }

    #[test]
    fn test_overlay_uses_active_photo_metadata_date_for_lifer() {
        let mut host = FakeHost::new();
        host.global_stats = Some(sample_global_stats());
        host.metadata.insert(
            "a.jpg".to_string(),
            json!({
                "rel_path": "a.jpg",
                "date_taken": "2026-01-02 08:00:00",
                "species_cn": "普通翠鸟",
                "subjects": [{ "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" }]
            }),
        );
        let mut state = PluginState::default();
        let resp = request(
            &mut host,
            &mut state,
            "ui.render",
            json!({
                "slotId": OVERLAY_SLOT,
                "ctx": {
                    "activeFolder": "/photos",
                    "activePhoto": { "relPath": "a.jpg" },
                    "settings": { "show_lifer_badge": true, "show_protection_badge": false }
                }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(
            tree_json.contains("新种"),
            "应通过快照/缓存元数据判定个人新种"
        );
        assert!(
            !host
                .calls
                .iter()
                .any(|(method, _)| method == "host.library.metadata"),
            "ui.render 不得同步触发未缓存的 host.library.metadata RPC"
        );
        assert!(
            !host
                .calls
                .iter()
                .any(|(method, _)| method == "host.catalog.protection"),
            "ui.render 不得同步触发未缓存的 host.catalog.protection RPC"
        );
    }

    #[test]
    fn test_species_keys_ignore_filename_display_name_and_unrecognized() {
        let photo = json!({
            "relPath": "普通翠鸟.jpg",
            "displayName": "普通翠鸟",
            "display_name": "普通翠鸟",
            "taxon_name": "<未识别>",
            "species_cn": "未识别"
        });
        assert!(
            photo_species_keys(&photo).is_empty(),
            "顶层 displayName 文件名与未识别占位符不应被当作物种名"
        );
        let photo_with_subject = json!({
            "relPath": "IMG_001.jpg",
            "displayName": "IMG_001.jpg",
            "subjects": [{ "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" }]
        });
        let keys = photo_species_keys(&photo_with_subject);
        assert!(keys.contains(&"普通翠鸟".to_string()));
        assert!(keys.contains(&"Alcedo atthis".to_string()));
        assert!(!keys.contains(&"IMG_001.jpg".to_string()));
    }

    #[test]
    fn test_overlay_intercepts_all_events_and_refresh_resets_global_stats_flag() {
        let mut host = FakeHost::new();
        host.observations = json!([
            { "folder": "/photos", "rel_path": "a.jpg", "sci_name": "Alcedo atthis", "zh_name": "普通翠鸟", "observed_at": "2026-01-02" }
        ]);
        let mut state = PluginState::default();
        // 首次 global_stats 不可用 -> global_stats_supported = Some(false)
        request(
            &mut host,
            &mut state,
            "ui.event",
            json!({ "slotId": CENTER_SLOT, "ctx": ctx(), "event": { "type": "mount" } }),
        );
        assert_eq!(state.global_stats_supported, Some(false));

        // 宿主 global_stats 恢复后点击 atlas.refresh，应重置标记并重新拉取
        host.global_stats = Some(sample_global_stats());
        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({ "slotId": CENTER_SLOT, "ctx": ctx(), "event": { "type": "click", "id": "atlas.refresh" } }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert_eq!(state.global_stats_supported, Some(true));
        assert!(tree_json.contains("全局生涯统计"));

        // OVERLAY_SLOT 收到 Click 等任意事件也必须被拦截，不得渲染主视图
        let resp = request(
            &mut host,
            &mut state,
            "ui.event",
            json!({
                "slotId": OVERLAY_SLOT,
                "ctx": { "activeFolder": "/photos", "activePhoto": { "relPath": "a.jpg" }, "settings": { "show_lifer_badge": true, "show_protection_badge": false } },
                "event": { "type": "click", "id": "atlas.refresh" }
            }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(!tree_json.contains("鸟种名录"));
    }

    #[test]
    fn test_catalog_lookup_skips_nonexistent_rpc_and_smart_filter_uses_national_key() {
        let mut host = FakeHost::new();
        host.protection.insert(
            "麻雀".to_string(),
            json!({ "cn_level": "sanyou", "iucn": "LC", "latin_name": "Passer montanus" }),
        );
        let mut state = PluginState::default();
        let _ = handle_request(
            &mut host,
            &mut state,
            "catalog.lookup",
            &json!({ "cn_name": "麻雀" }),
        )
        .unwrap();
        assert!(
            !host.calls.iter().any(|(m, _)| m == "host.catalog.lookup"),
            "不得再调用不存在的 host.catalog.lookup"
        );

        // 三有保护不应混入「重点保护（国家一级/二级）」过滤集合
        host.global_stats = Some(json!({
            "total_photos": 2,
            "folder_count": 1,
            "species": [
                { "species_name": "麻雀", "latin_name": "Passer montanus", "photo_count": 1, "first_date": "2026-01-01", "photos": [{ "folder": "/photos", "rel_path": "s.jpg", "observed_at": "2026-01-01" }] },
                { "species_name": "普通翠鸟", "latin_name": "Alcedo atthis", "photo_count": 1, "first_date": "2026-01-01", "cn_level": "class2", "photos": [{ "folder": "/photos", "rel_path": "k.jpg", "observed_at": "2026-01-01" }] }
            ]
        }));
        host.photos = vec![
            json!({ "rel_path": "s.jpg", "species_cn": "麻雀", "date_taken": "2026-01-01" }),
            json!({ "rel_path": "k.jpg", "species_cn": "普通翠鸟", "date_taken": "2026-01-01" }),
        ];
        let filters = handle_request(
            &mut host,
            &mut state,
            "smart_filter.evaluate",
            &json!({ "ctx": ctx() }),
        )
        .unwrap();
        let protected = filters["filters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == "protected")
            .unwrap();
        let paths = protected["rel_paths"].as_array().unwrap();
        assert!(paths.iter().any(|p| p == "k.jpg"));
        assert!(
            !paths.iter().any(|p| p == "s.jpg"),
            "三有物种不应命中重点保护筛选"
        );
    }

    #[test]
    fn test_families_dropdown_not_truncated_and_settings_fallback_works() {
        let mut host = FakeHost::new();
        let mut species = Vec::new();
        for i in 0..30 {
            species.push(json!({
                "species_name": format!("鸟种{i}"),
                "family_cn": format!("科{i:02}"),
                "photo_count": 1,
                "first_date": "2026-01-01"
            }));
        }
        host.global_stats =
            Some(json!({ "total_photos": 30, "folder_count": 1, "species": species }));
        host.settings
            .insert("show_protection_badge".to_string(), json!(false));
        let mut state = PluginState::default();
        let resp = request(
            &mut host,
            &mut state,
            "ui.render",
            json!({ "slotId": CENTER_SLOT, "ctx": { "activeFolder": "/photos" } }),
        );
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        let tree_json = serde_json::to_string(&parsed.tree.unwrap()).unwrap();
        assert!(tree_json.contains("科29"), "科下拉列表不应被截断在 24 项");
        assert!(
            host.calls.iter().any(|(m, _)| m == "host.settings.get"),
            "ctx.settings 缺失键时应回退 host.settings.get"
        );
    }

    #[test]
    fn test_duplex_refresh_does_not_block_concurrent_ui_render() {
        use photo_plugin::transport::{SocketListener, read_frame, write_frame};
        use std::time::Duration;

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let mut init_state = PluginState::default();
        init_state.snapshot = AtlasSnapshot::from_global_stats(&sample_global_stats());
        init_state.snapshot_folder = Some("/photos".to_string());
        let state = Arc::new(Mutex::new(init_state));
        let state_srv = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            RpcConnection::connect_and_serve(&endpoint, None, move |caller, method, params| {
                dispatch_rpc(caller, &state_srv, &method, &params)
            })
            .unwrap();
        });
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(s) => break s,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };

        // 1. 触发 atlas.refresh（向宿主请求 host.library.global_stats 并阻塞等待）
        write_frame(
            &mut stream,
            &json!({
                "jsonrpc": "2.0",
                "id": 300,
                "method": "ui.event",
                "params": {
                    "slotId": CENTER_SLOT,
                    "ctx": ctx(),
                    "event": { "type": "click", "id": "atlas.refresh" }
                }
            }),
        )
        .unwrap();
        let stats_req = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(stats_req["method"], "host.library.global_stats");
        let stats_req_id = stats_req["id"].clone();

        // 2. 在宿主尚未回复 host.library.global_stats 之前并发发送 ui.render，应立即返回！
        write_frame(
            &mut stream,
            &json!({
                "jsonrpc": "2.0",
                "id": 301,
                "method": "ui.render",
                "params": { "slotId": CENTER_SLOT, "ctx": ctx() }
            }),
        )
        .unwrap();
        let render_reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(render_reply["id"], 301);
        assert!(render_reply.get("result").is_some());

        // 3. 回复 host.library.global_stats 完成刷新
        write_frame(
            &mut stream,
            &json!({ "jsonrpc": "2.0", "id": stats_req_id, "result": sample_global_stats() }),
        )
        .unwrap();
        let refresh_reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(refresh_reply["id"], 300);
        assert!(refresh_reply.get("result").is_some());

        drop(stream);
        handle.join().unwrap();
    }

    #[test]
    fn test_chinese_protection_label_is_recognized_in_overlay() {
        let mut host = FakeHost::new();
        host.global_stats = Some(sample_global_stats());
        host.photos = vec![json!({
            "rel_path": "a.jpg", "species_cn": "普通翠鸟", "date_taken": "2026-03-04"
        })];
        host.protection.insert(
            "普通翠鸟".to_string(),
            json!({ "cn_level": "国家二级保护", "iucn": "LC" }),
        );
        let mut state = PluginState::default();
        let result = handle_request(
            &mut host,
            &mut state,
            "overlay.badges",
            &json!({ "ctx": ctx() }),
        )
        .unwrap();
        let labels: Vec<&str> = result["badges"][0]["badges"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b.get("label").and_then(Value::as_str))
            .collect();
        assert!(labels.contains(&"国家二级保护"));
    }
}

// ── 进程内宿主直调适配器（append-only，不影响独立进程入口）──

struct InProcessHost<'a>(&'a mut dyn FnMut(&str, Value) -> Result<Value, String>);

impl HostRpc for InProcessHost<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        (self.0)(method, params)
    }
}

/// 进程内会话状态（包装插件自身 `PluginState`）。
#[derive(Default)]
pub struct InProcessSession(Mutex<PluginState>);

/// 进程内直调入口：与独立进程 JSON-RPC 服务共用完全一致的 `handle_request`。
pub fn handle_in_process_request(
    session: &InProcessSession,
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let mut host = InProcessHost(host_call);
    let mut state = session.0.lock().unwrap_or_else(|e| e.into_inner());
    handle_request(&mut host, &mut state, method, params)
}
