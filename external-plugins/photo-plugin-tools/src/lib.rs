//! 进程业务插件：近重复检测（dHash + 汉明距离聚类）、Nest 同步、AI 智能初筛与多模态媒体预览。
//!
//! 通过宿主 Socket 双向 JSON-RPC 2.0 通信；图片清单与缩略图来自宿主通用服务
//! `host.library.list` / `host.asset.thumbnail`，插件自身不直接访问图库数据库。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ImageSource, SelectOption, Spacing, TextStyle, Tone, UiEvent,
    UiNode, UiResponse,
};
use serde_json::{Value, json};

mod cull;
mod dhash;
mod nest_sync;
mod quality;

/// Socket 进程插件协议版本（与宿主 `PROCESS_PROTOCOL_VERSION` 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-tools";
const BASE_PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];
const SMART_CULL_METHODS: [&str; 5] = [
    "initialize",
    "ui.render",
    "ui.event",
    "background.run",
    "score_quality",
];
const ACTION_ID: &str = "inspection.find_duplicates";
const DIALOG_SLOT: &str = "duplicates.dialog";
const SETTING_THRESHOLD: &str = "max_hamming_distance";
const NEST_ACTION_ID: &str = "sync.push_now";
const NEST_DIALOG_SLOT: &str = "nest.dialog";
const CULL_ACTION_AUTO: &str = "cull.auto_cull";
const CULL_ACTION_BURST: &str = "cull.burst_best_frame";
const CULL_ACTION_EVALUATE: &str = "cull.evaluate_quality";
const CULL_DIALOG_SLOT: &str = "cull.dialog";
const MM_ACTION_OPEN_AUDIO: &str = "view.open_audio_spectrogram";
const MM_SLOT_INFO: &str = "media_info";
const MM_SLOT_AUDIO: &str = "audio_spectrogram";

/// 点击发出 `StartBackgroundJob` 后等待宿主真正派发 `background.run` 的保护窗口；
/// 超时后自动解除待派发锁定，防止宿主丢弃副作用或派发失败导致按钮永久卡死。
const PENDING_DISPATCH_TIMEOUT: Duration = Duration::from_secs(5);

/// 插件运行模式：同一可执行文件按 `--mode` 分派不同业务插件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PluginMode {
    Duplicates,
    NestSync,
    SmartCull,
    MultimodalMedia,
}

impl PluginMode {
    fn from_args() -> Self {
        let args: Vec<String> = std::env::args().collect();
        let mode = args
            .iter()
            .position(|a| a == "--mode")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .or_else(|| {
                args.iter()
                    .find_map(|a| a.strip_prefix("--mode=").map(str::to_string))
            });
        match mode.as_deref() {
            Some("nest-sync") | Some("nest") => Self::NestSync,
            Some("smart-cull") | Some("cull") => Self::SmartCull,
            Some("multimodal-media") | Some("multimodal") => Self::MultimodalMedia,
            _ => Self::Duplicates,
        }
    }

    fn methods(self) -> &'static [&'static str] {
        match self {
            Self::SmartCull => &SMART_CULL_METHODS,
            Self::Duplicates | Self::NestSync | Self::MultimodalMedia => &BASE_PLUGIN_METHODS,
        }
    }

    fn is_action(self, slot: &str) -> bool {
        match self {
            Self::Duplicates => slot == ACTION_ID,
            Self::NestSync => slot == NEST_ACTION_ID,
            Self::SmartCull => matches!(
                slot,
                CULL_ACTION_AUTO | CULL_ACTION_BURST | CULL_ACTION_EVALUATE
            ),
            Self::MultimodalMedia => slot == MM_ACTION_OPEN_AUDIO,
        }
    }

    fn dialog_slot(self) -> &'static str {
        match self {
            Self::Duplicates => DIALOG_SLOT,
            Self::NestSync => NEST_DIALOG_SLOT,
            Self::SmartCull => CULL_DIALOG_SLOT,
            Self::MultimodalMedia => MM_SLOT_AUDIO,
        }
    }
}

/// 后台任务重入保护状态：区分「UI 已点击待宿主派发」与「后台任务真正在执行」。
#[derive(Debug, Clone, Default)]
struct JobDispatchState {
    pending_since: Option<Instant>,
    running: bool,
}

impl JobDispatchState {
    fn is_busy(&self) -> bool {
        self.running
            || self
                .pending_since
                .is_some_and(|since| since.elapsed() < PENDING_DISPATCH_TIMEOUT)
    }

    fn mark_pending(&mut self) {
        self.pending_since = Some(Instant::now());
    }

    fn clear_pending_if_not_running(&mut self) {
        if !self.running {
            self.pending_since = None;
        }
    }

    fn try_start_running(&mut self) -> bool {
        if self.running {
            return false;
        }
        self.running = true;
        self.pending_since = None;
        true
    }

    fn finish(&mut self) {
        self.running = false;
        self.pending_since = None;
    }
}

/// RAII 守卫：确保后台任务无论正常结束、提前返回错误还是 panic，都会复位 `running`/`pending_since`。
struct JobRunGuard<'a> {
    state: &'a Mutex<PluginState>,
    slot: fn(&mut PluginState) -> &mut JobDispatchState,
}

impl<'a> JobRunGuard<'a> {
    fn try_acquire(
        state: &'a Mutex<PluginState>,
        slot: fn(&mut PluginState) -> &mut JobDispatchState,
    ) -> Option<Self> {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if !slot(&mut guard).try_start_running() {
            return None;
        }
        drop(guard);
        Some(Self { state, slot })
    }
}

impl Drop for JobRunGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (self.slot)(&mut guard).finish();
    }
}

/// Nest 同步插件状态（账号草稿与最近一次操作结果）。
#[derive(Debug, Clone, Default)]
struct NestPluginState {
    server_url: String,
    username: String,
    password: String,
    token: String,
    status: Option<String>,
    loaded: bool,
    job: JobDispatchState,
}

/// 智能初筛插件状态（预设、开关与最近一次操作结果）。
#[derive(Debug, Clone)]
struct CullPluginState {
    preset: String,
    preserve_existing: bool,
    apply_ratings: bool,
    burst_gap_ms: f64,
    dialog_kind: &'static str,
    status: Option<String>,
    storage_loaded: bool,
    job: JobDispatchState,
}

impl Default for CullPluginState {
    fn default() -> Self {
        Self {
            preset: "standard".to_string(),
            preserve_existing: true,
            apply_ratings: true,
            burst_gap_ms: cull::DEFAULT_BURST_GAP_MS as f64,
            dialog_kind: "auto",
            status: None,
            storage_loaded: false,
            job: JobDispatchState::default(),
        }
    }
}

/// 多模态媒体插件状态（按相对路径缓存声纹预测）。
#[derive(Debug, Clone, Default)]
struct MultimodalState {
    predictions: HashMap<String, Vec<Value>>,
    status: Option<String>,
    job: JobDispatchState,
}

impl MultimodalState {
    fn is_busy(&self) -> bool {
        self.job.is_busy()
    }
}

/// 插件进程内存状态（对话框阈值、目录快照归属与最近一次检测结果）。
pub struct PluginState {
    threshold: u32,
    scanned: bool,
    scanned_folder: Option<String>,
    active_folder: Option<String>,
    /// 每次发生目录切换时递增，用于丢弃扫描期间目录已切换的过期结果。
    folder_generation: u64,
    groups: Vec<Vec<String>>,
    /// 同 stem 伴随文件映射：代表路径（如 JPEG）→ 同目录同 stem 的其余路径（如 RAW）。
    companions: HashMap<String, Vec<String>>,
    duplicates_job: JobDispatchState,
    nest: NestPluginState,
    cull: CullPluginState,
    mm: MultimodalState,
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            threshold: dhash::DEFAULT_HASH_THRESHOLD,
            scanned: false,
            scanned_folder: None,
            active_folder: None,
            folder_generation: 0,
            groups: Vec::new(),
            companions: HashMap::new(),
            duplicates_job: JobDispatchState::default(),
            nest: NestPluginState::default(),
            cull: CullPluginState::default(),
            mm: MultimodalState::default(),
        }
    }
}

/// 宿主 RPC 抽象：采用 `&self` 以便全双工并发调用与单测注入假宿主。
trait HostRpc: Sync {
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

fn lock_state(state: &Mutex<PluginState>) -> std::sync::MutexGuard<'_, PluginState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn host_setting<H: HostRpc>(host: &H, key: &str) -> Value {
    host.call("host.settings.get", json!({ "key": key }))
        .ok()
        .and_then(|value| value.get("value").cloned())
        .unwrap_or(Value::Null)
}

fn normalize_folder(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed.trim_end_matches(['/', '\\']);
    if stripped.is_empty() {
        Some(trimmed.to_string())
    } else {
        Some(stripped.to_string())
    }
}

fn ctx_active_folder(ctx: &Value) -> Option<String> {
    ctx.get("activeFolder")
        .and_then(Value::as_str)
        .and_then(normalize_folder)
}

fn plugin_dir() -> std::path::PathBuf {
    std::env::var_os("PITTA_PLUGIN_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
        })
}

fn handle_request<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    mode: PluginMode,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "name": PLUGIN_NAME,
            "methods": mode.methods(),
        })),
        "ui.render" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = render_slot(host, state, mode, slot, &ctx)?;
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
            let resp = handle_event(host, state, mode, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "background.run" => handle_background(host, state, mode, params),
        "score_quality" if mode == PluginMode::SmartCull => handle_score_quality(params),
        "score_quality" => Err("当前插件模式不支持 score_quality 方法".to_string()),
        other => Err(format!("未知方法: {other}")),
    }
}

fn open_dialog_response(mode: PluginMode) -> UiResponse {
    UiResponse {
        tree: None,
        effects: vec![HostEffect::OpenDialog {
            dialog_id: mode.dialog_slot().to_string(),
        }],
    }
}

fn render_slot<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    mode: PluginMode,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if mode.is_action(slot) {
        return Ok(action_response(host, state, mode, slot, ctx));
    }
    match mode {
        PluginMode::Duplicates => {
            let threshold = resolve_threshold(host, ctx);
            let active_folder = ctx_active_folder(ctx);
            let mut st = lock_state(state);
            st.threshold = threshold;
            sync_duplicates_folder(&mut st, active_folder.as_deref());
            let tree = render_tree(&st);
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
        PluginMode::NestSync => {
            load_nest_account(host, state);
            let st = lock_state(state);
            let tree = render_nest_tree(&st);
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
        PluginMode::SmartCull => {
            sync_cull_settings(host, ctx, state);
            let st = lock_state(state);
            let tree = render_cull_tree(&st);
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
        PluginMode::MultimodalMedia => {
            let st = lock_state(state);
            let tree = render_mm_slot(&st, slot, ctx);
            Ok(UiResponse {
                tree: Some(tree),
                effects: Vec::new(),
            })
        }
    }
}

/// 动作点击统一响应：评估画质直接跑后台任务，其余动作打开插件模态窗。
fn action_response<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    mode: PluginMode,
    slot: &str,
    ctx: &Value,
) -> UiResponse {
    if mode == PluginMode::Duplicates {
        let active_folder = ctx_active_folder(ctx);
        let mut st = lock_state(state);
        sync_duplicates_folder(&mut st, active_folder.as_deref());
    }
    if mode == PluginMode::SmartCull {
        sync_cull_settings(host, ctx, state);
        if slot == CULL_ACTION_EVALUATE {
            let mut st = lock_state(state);
            if st.cull.job.is_busy() {
                return UiResponse {
                    tree: None,
                    effects: Vec::new(),
                };
            }
            st.cull.job.mark_pending();
            return UiResponse {
                tree: None,
                effects: vec![HostEffect::StartBackgroundJob {
                    job_id: "cull.evaluate".to_string(),
                    label: "评估画质".to_string(),
                    progress: None,
                    cancellable: true,
                }],
            };
        }
        let mut st = lock_state(state);
        st.cull.dialog_kind = if slot == CULL_ACTION_BURST {
            "burst"
        } else {
            "auto"
        };
    }
    if mode == PluginMode::MultimodalMedia && slot == MM_ACTION_OPEN_AUDIO {
        return UiResponse {
            tree: None,
            effects: vec![HostEffect::OpenToolWindow {
                slot_id: MM_SLOT_AUDIO.to_string(),
                placement: "bottom".to_string(),
            }],
        };
    }
    open_dialog_response(mode)
}

/// 解析 `max_hamming_distance`：同时兼容 JSON 整数与滑块写入的 JSON 浮点，并限制在 `0..=16`。
fn parse_threshold_value(value: &Value) -> Option<u32> {
    let raw = value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|v| v.is_finite())
            .map(|v| v.round().clamp(0.0, u64::MAX as f64) as u64)
    })?;
    Some((raw as u32).clamp(dhash::MIN_HASH_THRESHOLD, dhash::MAX_HASH_THRESHOLD))
}

fn resolve_threshold<H: HostRpc>(host: &H, ctx: &Value) -> u32 {
    let from_host = host_setting(host, SETTING_THRESHOLD);
    if let Some(t) = parse_threshold_value(&from_host) {
        return t;
    }
    if let Some(from_ctx) = ctx.get("settings").and_then(|s| s.get(SETTING_THRESHOLD))
        && let Some(t) = parse_threshold_value(from_ctx)
    {
        return t;
    }
    dhash::DEFAULT_HASH_THRESHOLD
}

fn clear_duplicates_results(state: &mut PluginState) {
    state.groups.clear();
    state.companions.clear();
    state.scanned = false;
    state.scanned_folder = None;
}

/// 当 `ctx.activeFolder` 与上次扫描目录不一致时自动清空旧结果，杜绝跨目录误删。
fn sync_duplicates_folder(state: &mut PluginState, active_folder: Option<&str>) {
    if let Some(scanned) = state.scanned_folder.as_deref()
        && active_folder != Some(scanned)
    {
        clear_duplicates_results(state);
    }
    if state.active_folder.as_deref() != active_folder {
        state.active_folder = active_folder.map(str::to_string);
        state.folder_generation = state.folder_generation.wrapping_add(1);
    }
}

fn handle_event<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    mode: PluginMode,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if mode.is_action(slot) {
        return Ok(action_response(host, state, mode, slot, ctx));
    }
    match mode {
        PluginMode::Duplicates => handle_duplicates_event(host, state, slot, event, ctx),
        PluginMode::NestSync => handle_nest_event(host, state, slot, event),
        PluginMode::SmartCull => handle_cull_event(host, state, slot, event, ctx),
        PluginMode::MultimodalMedia => handle_mm_event(state, slot, event, ctx),
    }
}

fn handle_duplicates_event<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    let synced_threshold = resolve_threshold(host, ctx);
    let active_folder = ctx_active_folder(ctx);
    if slot != DIALOG_SLOT {
        let mut st = lock_state(state);
        st.threshold = synced_threshold;
        sync_duplicates_folder(&mut st, active_folder.as_deref());
        let tree = render_tree(&st);
        return Ok(UiResponse {
            tree: Some(tree),
            effects: Vec::new(),
        });
    }

    let mut effects: Vec<HostEffect> = Vec::new();
    let mut persist_threshold: Option<u32> = None;
    let tree = {
        let mut st = lock_state(state);
        st.threshold = synced_threshold;

        match event {
            UiEvent::Mount => {
                sync_duplicates_folder(&mut st, active_folder.as_deref());
                st.duplicates_job.clear_pending_if_not_running();
            }
            UiEvent::Click { id } if id == "duplicates.start" => {
                sync_duplicates_folder(&mut st, active_folder.as_deref());
                if !st.duplicates_job.is_busy() {
                    st.duplicates_job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "duplicates.scan".to_string(),
                        label: "近重复照片检测".to_string(),
                        progress: None,
                        cancellable: true,
                    });
                }
            }
            UiEvent::Click { id } if id == "duplicates.close" => {
                sync_duplicates_folder(&mut st, active_folder.as_deref());
                st.duplicates_job.clear_pending_if_not_running();
                effects.push(HostEffect::CloseDialog);
                return Ok(UiResponse {
                    tree: None,
                    effects,
                });
            }
            UiEvent::Click { id } if id.starts_with("duplicates.trash:") => {
                let folder_matches = st.scanned_folder.is_some()
                    && st.scanned_folder.as_deref() == active_folder.as_deref();
                if st.active_folder.as_deref() != active_folder.as_deref() {
                    st.active_folder = active_folder.clone();
                    st.folder_generation = st.folder_generation.wrapping_add(1);
                }
                if !folder_matches {
                    clear_duplicates_results(&mut st);
                    effects.push(notify_effect(
                        "当前目录已切换，已清空旧检测结果，请重新检测当前目录",
                        true,
                    ));
                } else {
                    let wanted = id.trim_start_matches("duplicates.trash:");
                    if let Some(idx) = st
                        .groups
                        .iter()
                        .position(|group| dhash::group_id(group) == wanted)
                    {
                        let group = st.groups.remove(idx);
                        let mut to_trash: Vec<String> = Vec::new();
                        for rel in group.into_iter().skip(1) {
                            if !to_trash.contains(&rel) {
                                to_trash.push(rel.clone());
                            }
                            if let Some(comps) = st.companions.remove(&rel) {
                                for comp in comps {
                                    if !to_trash.contains(&comp) {
                                        to_trash.push(comp);
                                    }
                                }
                            }
                        }
                        if !to_trash.is_empty() {
                            effects.push(HostEffect::TrashPaths {
                                rel_paths: to_trash,
                            });
                        }
                    }
                }
            }
            UiEvent::SelectChanged { id, value } if id == "duplicates.threshold" => {
                sync_duplicates_folder(&mut st, active_folder.as_deref());
                let parsed = value.trim().parse::<u32>().ok().or_else(|| {
                    value
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map(|v| v.round().clamp(0.0, u32::MAX as f64) as u32)
                });
                if let Some(threshold) = parsed {
                    let clamped =
                        threshold.clamp(dhash::MIN_HASH_THRESHOLD, dhash::MAX_HASH_THRESHOLD);
                    st.threshold = clamped;
                    persist_threshold = Some(clamped);
                }
            }
            _ => {
                sync_duplicates_folder(&mut st, active_folder.as_deref());
            }
        }
        render_tree(&st)
    };

    if let Some(threshold) = persist_threshold {
        let _ = host.call(
            "host.settings.set",
            json!({ "key": SETTING_THRESHOLD, "value": threshold }),
        );
    }

    Ok(UiResponse {
        tree: Some(tree),
        effects,
    })
}

fn load_nest_account<H: HostRpc>(host: &H, state: &Mutex<PluginState>) {
    if lock_state(state).nest.loaded {
        return;
    }
    let stored = host
        .call("host.storage.get", json!({ "key": "account" }))
        .ok()
        .and_then(|resp| resp.get("value").cloned());
    let mut st = lock_state(state);
    if st.nest.loaded {
        return;
    }
    if let Some(value) = stored {
        st.nest.server_url = value
            .get("server_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        st.nest.username = value
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        st.nest.token = value
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
    }
    st.nest.loaded = true;
}

fn save_nest_account<H: HostRpc>(host: &H, server_url: &str, username: &str, token: &str) {
    let _ = host.call(
        "host.storage.set",
        json!({ "key": "account", "value": {
            "server_url": server_url,
            "username": username,
            "token": token,
        } }),
    );
}

fn handle_nest_event<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    event: UiEvent,
) -> Result<UiResponse, String> {
    load_nest_account(host, state);
    if slot != NEST_DIALOG_SLOT {
        let st = lock_state(state);
        return Ok(UiResponse {
            tree: Some(render_nest_tree(&st)),
            effects: Vec::new(),
        });
    }
    let mut effects: Vec<HostEffect> = Vec::new();
    let mut save_snapshot: Option<(String, String, String)> = None;
    let tree = {
        let mut st = lock_state(state);
        match event {
            UiEvent::Mount => {
                // 重新挂载模态窗时清空任何残留密码草稿并清理未派发的挂起态。
                st.nest.password.clear();
                st.nest.job.clear_pending_if_not_running();
            }
            UiEvent::TextChanged { id, value } => match id.as_str() {
                "nest.server" => st.nest.server_url = value,
                "nest.username" => st.nest.username = value,
                "nest.password" => st.nest.password = value,
                _ => {}
            },
            UiEvent::TextSubmitted { id, value } => match id.as_str() {
                "nest.server" => st.nest.server_url = value,
                "nest.username" => st.nest.username = value,
                "nest.password" => {
                    st.nest.password = value;
                    if !st.nest.job.is_busy() {
                        st.nest.job.mark_pending();
                        effects.push(HostEffect::StartBackgroundJob {
                            job_id: "nest.login".to_string(),
                            label: "登录 Nest".to_string(),
                            progress: None,
                            cancellable: false,
                        });
                    }
                }
                _ => {}
            },
            UiEvent::Click { id } if id == "nest.login" => {
                if !st.nest.job.is_busy() {
                    st.nest.job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "nest.login".to_string(),
                        label: "登录 Nest".to_string(),
                        progress: None,
                        cancellable: false,
                    });
                }
            }
            UiEvent::Click { id } if id == "nest.login_sync" => {
                if !st.nest.job.is_busy() {
                    st.nest.job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "nest.login_sync".to_string(),
                        label: "登录并同步 Nest".to_string(),
                        progress: None,
                        cancellable: false,
                    });
                }
            }
            UiEvent::Click { id } if id == "nest.sync" => {
                if !st.nest.job.is_busy() {
                    st.nest.job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "nest.sync".to_string(),
                        label: "同步到 Nest".to_string(),
                        progress: None,
                        cancellable: false,
                    });
                }
            }
            UiEvent::Click { id } if id == "nest.logout" => {
                if !st.nest.job.is_busy() {
                    st.nest.token.clear();
                    st.nest.password.clear();
                    st.nest.status = Some("已退出登录".to_string());
                    save_snapshot = Some((
                        st.nest.server_url.clone(),
                        st.nest.username.clone(),
                        st.nest.token.clone(),
                    ));
                }
            }
            UiEvent::Click { id } if id == "nest.close" => {
                st.nest.password.clear();
                st.nest.job.clear_pending_if_not_running();
                return Ok(UiResponse {
                    tree: None,
                    effects: vec![HostEffect::CloseDialog],
                });
            }
            _ => {}
        }
        render_nest_tree(&st)
    };
    if let Some((server_url, username, token)) = save_snapshot {
        save_nest_account(host, &server_url, &username, &token);
    }
    Ok(UiResponse {
        tree: Some(tree),
        effects,
    })
}

fn render_nest_tree(state: &PluginState) -> UiNode {
    let logged_in = !state.nest.token.is_empty();
    let busy = state.nest.job.is_busy();
    let mut children = vec![
        UiNode::Text {
            value: "Nest 个人观鸟记录同步".to_string(),
            style: TextStyle::Title,
            tone: Tone::Primary,
        },
        UiNode::TextInput {
            id: "nest.server".to_string(),
            placeholder: "服务地址，如 http://localhost:8080".to_string(),
            value: state.nest.server_url.clone(),
            secret: false,
        },
        UiNode::TextInput {
            id: "nest.username".to_string(),
            placeholder: "用户名".to_string(),
            value: state.nest.username.clone(),
            secret: false,
        },
        UiNode::TextInput {
            id: "nest.password".to_string(),
            placeholder: "密码".to_string(),
            value: String::new(),
            secret: true,
        },
        UiNode::HStack {
            gap: Spacing::Sm,
            align: Align::Center,
            children: vec![
                UiNode::Button {
                    id: "nest.login".to_string(),
                    label: "登录".to_string(),
                    variant: ButtonVariant::Primary,
                    disabled: busy,
                },
                UiNode::Button {
                    id: "nest.login_sync".to_string(),
                    label: "登录并同步".to_string(),
                    variant: ButtonVariant::Secondary,
                    disabled: busy,
                },
                UiNode::Button {
                    id: "nest.sync".to_string(),
                    label: "同步当前目录".to_string(),
                    variant: ButtonVariant::Primary,
                    disabled: !logged_in || busy,
                },
                UiNode::Button {
                    id: "nest.logout".to_string(),
                    label: "退出登录".to_string(),
                    variant: ButtonVariant::Ghost,
                    disabled: !logged_in || busy,
                },
                UiNode::Button {
                    id: "nest.close".to_string(),
                    label: "关闭".to_string(),
                    variant: ButtonVariant::Ghost,
                    disabled: false,
                },
            ],
        },
        UiNode::Text {
            value: if logged_in {
                format!("已登录：{}", state.nest.username)
            } else {
                "未登录".to_string()
            },
            style: TextStyle::Caption,
            tone: if logged_in {
                Tone::Success
            } else {
                Tone::Muted
            },
        },
    ];
    if let Some(status) = &state.nest.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }
    UiNode::VStack {
        gap: Spacing::Md,
        children,
    }
}

fn handle_background<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    mode: PluginMode,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
    match mode {
        PluginMode::Duplicates => {
            if job_id == "duplicates.scan" {
                let Some(_job_guard) = JobRunGuard::try_acquire(state, |s| &mut s.duplicates_job)
                else {
                    return Ok(json!([]));
                };
                let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
                run_scan(host, state, &ctx)?;
            }
            Ok(json!([]))
        }
        PluginMode::NestSync => handle_nest_job(host, state, job_id, params),
        PluginMode::SmartCull => handle_cull_job(host, state, job_id, params),
        PluginMode::MultimodalMedia => handle_mm_job(host, state, job_id, params),
    }
}

fn notify_effect(message: &str, is_error: bool) -> HostEffect {
    HostEffect::Notify {
        message: message.to_string(),
        is_error,
    }
}

fn handle_nest_job<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    job_id: &str,
    params: &Value,
) -> Result<Value, String> {
    if !matches!(job_id, "nest.login" | "nest.login_sync" | "nest.sync") {
        return Ok(json!([]));
    }
    let Some(_job_guard) = JobRunGuard::try_acquire(state, |s| &mut s.nest.job) else {
        return Ok(json!([]));
    };

    load_nest_account(host, state);
    let mut effects: Vec<HostEffect> = Vec::new();
    let logging_in = job_id == "nest.login" || job_id == "nest.login_sync";

    let (server_url, username, mut token, password) = {
        let mut st = lock_state(state);
        // 密码只在登录请求期间短暂使用，进入后台任务时立即从共享状态移出并清零。
        let pwd = if logging_in {
            std::mem::take(&mut st.nest.password)
        } else {
            String::new()
        };
        (
            st.nest.server_url.clone(),
            st.nest.username.clone(),
            st.nest.token.clone(),
            pwd,
        )
    };

    if logging_in {
        let login_res = nest_sync::login(&server_url, &username, &password);
        drop(password);
        match login_res {
            Ok(resp) => {
                let effective_username = if !resp.username.is_empty() {
                    resp.username
                } else {
                    username
                };
                token = resp.session_token;
                let msg = format!("已登录：{effective_username}");
                {
                    let mut st = lock_state(state);
                    st.nest.token = token.clone();
                    st.nest.username = effective_username.clone();
                    st.nest.status = Some(msg.clone());
                }
                save_nest_account(host, &server_url, &effective_username, &token);
            }
            Err(err) => {
                let message = format!("登录失败：{err}");
                lock_state(state).nest.status = Some(message.clone());
                effects.push(notify_effect(&message, true));
                return serde_json::to_value(effects).map_err(|e| e.to_string());
            }
        }
    }
    if logging_in && job_id == "nest.login" {
        let message = lock_state(state)
            .nest
            .status
            .clone()
            .unwrap_or_else(|| "已登录".to_string());
        effects.push(notify_effect(&message, false));
        return serde_json::to_value(effects).map_err(|e| e.to_string());
    }
    if token.is_empty() {
        let message = "尚未登录 Nest 账号".to_string();
        lock_state(state).nest.status = Some(message.clone());
        effects.push(notify_effect(&message, true));
        return serde_json::to_value(effects).map_err(|e| e.to_string());
    }
    let observations = match host.call("host.library.observations", json!({})) {
        Ok(value) => value
            .get("observations")
            .cloned()
            .and_then(|v| serde_json::from_value::<Vec<nest_sync::NestObservationInput>>(v).ok())
            .unwrap_or_default(),
        Err(err) => {
            let message = format!("读取观鸟记录失败：{err}");
            lock_state(state).nest.status = Some(message.clone());
            effects.push(notify_effect(&message, true));
            return serde_json::to_value(effects).map_err(|e| e.to_string());
        }
    };
    let folder = params
        .get("ctx")
        .and_then(|c| c.get("activeFolder"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let label = std::path::Path::new(folder)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let mut thumb = |rel_path: &str| -> Option<Vec<u8>> {
        let value = host
            .call(
                "host.asset.thumbnail",
                json!({ "rel_path": rel_path, "max_side": 1024 }),
            )
            .ok()?;
        let b64 = value.get("image_png_b64").and_then(Value::as_str)?;
        BASE64.decode(b64).ok()
    };
    match nest_sync::push_observations(&server_url, &token, &observations, label, &mut thumb) {
        Ok(agg) => {
            let message = format!(
                "同步完成：行程 +{}（跳过 {}），目击 +{}（跳过 {}），上传照片 {}",
                agg.accepted_trips,
                agg.skipped_trips,
                agg.accepted_observations,
                agg.skipped_observations,
                agg.uploaded_photos
            );
            lock_state(state).nest.status = Some(message.clone());
            effects.push(notify_effect(&message, false));
        }
        Err(err) => {
            let message = format!("同步失败：{err}");
            lock_state(state).nest.status = Some(message.clone());
            effects.push(notify_effect(&message, true));
        }
    }
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn mm_kind_label(kind: &str) -> &'static str {
    match kind {
        "video" => "视频",
        "audio" => "音频",
        "image" => "图片",
        _ => "媒体",
    }
}

fn mm_meta_summary(info: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ms) = info.get("durationMs").and_then(Value::as_u64) {
        parts.push(format!("{:.1}s", ms as f64 / 1000.0));
    }
    if let (Some(w), Some(h)) = (
        info.get("width").and_then(Value::as_u64),
        info.get("height").and_then(Value::as_u64),
    ) {
        parts.push(format!("{w} × {h}"));
    }
    if let Some(sr) = info.get("sampleRate").and_then(Value::as_u64) {
        parts.push(format!("{:.1}kHz", sr as f64 / 1000.0));
    }
    if let Some(ch) = info.get("channels").and_then(Value::as_u64) {
        parts.push(if ch == 1 {
            "单声道".to_string()
        } else {
            format!("{ch}ch")
        });
    }
    if let Some(codec) = info.get("codec").and_then(Value::as_str) {
        parts.push(codec.to_string());
    }
    parts.join("  ")
}

fn render_mm_slot(state: &PluginState, slot: &str, ctx: &Value) -> UiNode {
    if slot == MM_SLOT_INFO {
        return render_mm_info(ctx);
    }
    render_mm_audio(state, ctx)
}

fn render_mm_info(ctx: &Value) -> UiNode {
    let photo = ctx.get("activePhoto").cloned().unwrap_or(Value::Null);
    let kind = photo
        .get("mediaKind")
        .and_then(Value::as_str)
        .unwrap_or("other");
    let mut rows = vec![UiNode::KeyValue {
        label: "类型".to_string(),
        value: mm_kind_label(kind).to_string(),
        mono: false,
    }];
    if let Some(info) = photo.get("mediaInfo").filter(|v| v.is_object()) {
        if let Some(ms) = info.get("durationMs").and_then(Value::as_u64) {
            rows.push(UiNode::KeyValue {
                label: "时长".to_string(),
                value: format!("{:.1}s", ms as f64 / 1000.0),
                mono: true,
            });
        }
        if kind == "video"
            && let (Some(w), Some(h)) = (
                info.get("width").and_then(Value::as_u64),
                info.get("height").and_then(Value::as_u64),
            )
        {
            rows.push(UiNode::KeyValue {
                label: "分辨率".to_string(),
                value: format!("{w} × {h}"),
                mono: true,
            });
        }
        if let Some(sr) = info.get("sampleRate").and_then(Value::as_u64) {
            rows.push(UiNode::KeyValue {
                label: "采样率".to_string(),
                value: format!("{:.1}kHz", sr as f64 / 1000.0),
                mono: true,
            });
        }
        if let Some(ch) = info.get("channels").and_then(Value::as_u64) {
            rows.push(UiNode::KeyValue {
                label: "声道".to_string(),
                value: if ch == 1 {
                    "单声道".to_string()
                } else {
                    format!("{ch}ch")
                },
                mono: false,
            });
        }
        if let Some(bd) = info
            .get("bitDepth")
            .and_then(Value::as_u64)
            .filter(|&b| b > 0)
        {
            rows.push(UiNode::KeyValue {
                label: "位深".to_string(),
                value: format!("{bd}-bit"),
                mono: true,
            });
        }
        if let Some(codec) = info
            .get("codec")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            rows.push(UiNode::KeyValue {
                label: "编码".to_string(),
                value: codec.to_string(),
                mono: true,
            });
        }
        if let Some(br) = info
            .get("bitrateKbps")
            .and_then(Value::as_u64)
            .filter(|&b| b > 0)
        {
            rows.push(UiNode::KeyValue {
                label: "码率".to_string(),
                value: format!("{br} kbps"),
                mono: true,
            });
        }
    }
    if let Some(size) = photo.get("fileSize").and_then(Value::as_u64) {
        rows.push(UiNode::KeyValue {
            label: "体积".to_string(),
            value: format!("{:.2} MB", size as f64 / (1024.0 * 1024.0)),
            mono: true,
        });
    }
    UiNode::VStack {
        gap: Spacing::Xs,
        children: rows,
    }
}

fn render_mm_audio(state: &PluginState, ctx: &Value) -> UiNode {
    let photo = ctx.get("activePhoto").cloned().unwrap_or(Value::Null);
    let rel_path = photo
        .get("relPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let is_audio = photo.get("mediaKind").and_then(Value::as_str) == Some("audio");
    let display_name = photo
        .get("displayName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let species = photo
        .get("speciesCn")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("未识别鸟声")
        .to_string();
    let info = photo.get("mediaInfo").cloned().unwrap_or(Value::Null);
    let summary = mm_meta_summary(&info);
    let preds: Vec<Value> = state
        .mm
        .predictions
        .get(&rel_path)
        .cloned()
        .unwrap_or_default();
    let busy = state.mm.is_busy();

    let mut children = vec![UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Text {
                value: format!("{display_name}  {species}"),
                style: TextStyle::Body,
                tone: Tone::Primary,
            },
            UiNode::Text {
                value: summary,
                style: TextStyle::Caption,
                tone: Tone::Muted,
            },
            UiNode::Button {
                id: "audio.recognize".to_string(),
                label: if busy {
                    "声纹识别中…".to_string()
                } else {
                    "声纹识别".to_string()
                },
                variant: ButtonVariant::Primary,
                disabled: !is_audio || busy,
            },
            UiNode::Button {
                id: "audio.close".to_string(),
                label: "关闭".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
        ],
    }];

    if !is_audio {
        children.push(UiNode::Text {
            value: "选中鸟声录音文件后，可在此查看声纹频谱时间轴与 BirdNET 3.0s 标注段".to_string(),
            style: TextStyle::Body,
            tone: Tone::Muted,
        });
    } else if !preds.is_empty() {
        let mut lines = Vec::new();
        for pred in preds.iter().take(8) {
            let start = pred
                .get("segment")
                .and_then(|s| s.get("startMs"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let end = pred
                .get("segment")
                .and_then(|s| s.get("endMs"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let name = pred
                .get("speciesCn")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| pred.get("latinName").and_then(Value::as_str))
                .unwrap_or("");
            let conf = pred
                .get("confidence")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            lines.push(UiNode::Text {
                value: format!(
                    "{:.1}s-{:.1}s {} {:.0}%",
                    start as f64 / 1000.0,
                    end as f64 / 1000.0,
                    name,
                    conf * 100.0
                ),
                style: TextStyle::Caption,
                tone: Tone::Secondary,
            });
        }
        children.push(UiNode::VStack {
            gap: Spacing::Xs,
            children: lines,
        });
    } else {
        children.push(UiNode::Text {
            value: "BirdNET 3.0s 滑窗时间轴就绪，点击「声纹识别」开始检测".to_string(),
            style: TextStyle::Body,
            tone: Tone::Muted,
        });
    }
    if let Some(status) = &state.mm.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }
    UiNode::VStack {
        gap: Spacing::Sm,
        children,
    }
}

fn handle_mm_event(
    state: &Mutex<PluginState>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    let mut effects: Vec<HostEffect> = Vec::new();
    let mut st = lock_state(state);
    match event {
        UiEvent::Mount => {
            st.mm.job.clear_pending_if_not_running();
        }
        UiEvent::Click { id } if id == "audio.recognize" => {
            let has_audio = ctx
                .get("activePhoto")
                .and_then(|p| p.get("mediaKind"))
                .and_then(Value::as_str)
                == Some("audio");
            if has_audio && !st.mm.is_busy() {
                st.mm.job.mark_pending();
                effects.push(HostEffect::StartBackgroundJob {
                    job_id: "audio.recognize".to_string(),
                    label: "声纹识别".to_string(),
                    progress: None,
                    cancellable: false,
                });
            }
        }
        UiEvent::Click { id } if id == "audio.close" => {
            st.mm.job.clear_pending_if_not_running();
            effects.push(HostEffect::OpenToolWindow {
                slot_id: MM_SLOT_AUDIO.to_string(),
                placement: "bottom".to_string(),
            });
        }
        _ => {}
    }
    let tree = render_mm_slot(&st, slot, ctx);
    Ok(UiResponse {
        tree: Some(tree),
        effects,
    })
}

fn handle_mm_job<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    job_id: &str,
    params: &Value,
) -> Result<Value, String> {
    if job_id != "audio.recognize" {
        return Ok(json!([]));
    }
    let Some(_job_guard) = JobRunGuard::try_acquire(state, |s| &mut s.mm.job) else {
        return Ok(json!([]));
    };

    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    let rel_path = ctx
        .get("activePhoto")
        .and_then(|p| p.get("relPath"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if rel_path.is_empty() {
        let msg = "请先选中一个音频文件".to_string();
        lock_state(state).mm.status = Some(msg.clone());
        return Ok(json!([notify_effect(&msg, true)]));
    }
    match host.call("host.audio.recognize", json!({ "rel_path": rel_path })) {
        Ok(value) => {
            let preds = value
                .get("predictions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let count = preds.len();
            let top_name = preds
                .first()
                .and_then(|p| {
                    p.get("speciesCn")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| p.get("latinName").and_then(Value::as_str))
                })
                .unwrap_or("")
                .to_string();
            let msg = if count > 0 {
                format!(
                    "声纹识别完成：检出 {count} 段{}",
                    if top_name.is_empty() {
                        String::new()
                    } else {
                        format!("（Top: {top_name}）")
                    }
                )
            } else {
                "声纹识别完成：未检出高于置信度阈值的鸟声".to_string()
            };
            {
                let mut st = lock_state(state);
                st.mm.status = Some(msg.clone());
                st.mm.predictions.insert(rel_path.clone(), preds);
            }
            let mut effects = vec![notify_effect(&msg, false)];
            if let Some(rec_json) = value.get("recognition").filter(|v| !v.is_null())
                && let Ok(recognition) =
                    serde_json::from_value::<photo_domain::Recognition>(rec_json.clone())
            {
                effects.push(HostEffect::ApplyRecognition {
                    rel_path,
                    recognition,
                });
            }
            serde_json::to_value(effects).map_err(|e| e.to_string())
        }
        Err(err) => {
            let msg = format!("声纹识别失败：{err}");
            lock_state(state).mm.status = Some(msg.clone());
            Ok(json!([notify_effect(&msg, true)]))
        }
    }
}

fn handle_score_quality(params: &Value) -> Result<Value, String> {
    let b64 = params
        .get("image_png_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| "score_quality 缺少 image_png_b64".to_string())?;
    let bytes = BASE64
        .decode(b64)
        .map_err(|e| format!("image_png_b64 解码失败: {e}"))?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("图像解码失败: {e}"))?;
    let subject_bbox = params
        .get("subject_bbox")
        .and_then(|v| v.as_array())
        .and_then(|a| {
            if a.len() == 4 {
                Some(photo_domain::BBox::new(
                    a[0].as_f64()? as f32,
                    a[1].as_f64()? as f32,
                    a[2].as_f64()? as f32,
                    a[3].as_f64()? as f32,
                ))
            } else {
                None
            }
        });
    let input = quality::QualityInput {
        subject_bbox,
        is_bird: params
            .get("is_bird")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        bif_embedding_margin: params
            .get("bif_embedding_margin")
            .and_then(Value::as_f64)
            .map(|v| v as f32),
    };
    let report = quality::evaluate_image_quality_without_bif(&img, &input);
    let m = report.to_metrics_without_bif();
    Ok(json!({
        "subject_sharpness": m.subject_sharpness,
        "head_sharpness": m.head_sharpness,
        "aesthetic_score": m.aesthetic_score,
        "quality_score": m.quality_score,
        "is_in_flight": m.is_in_flight,
    }))
}

fn resolve_cull_burst_gap_ms<H: HostRpc>(host: &H, ctx: &Value) -> f64 {
    if let Some(v) = ctx
        .get("settings")
        .and_then(|s| s.get("burst_gap_seconds"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
    {
        return (v * 1000.0).max(0.0);
    }
    if let Some(v) = host_setting(host, "burst_gap_seconds")
        .as_f64()
        .filter(|v| v.is_finite())
    {
        return (v * 1000.0).max(0.0);
    }
    cull::DEFAULT_BURST_GAP_MS as f64
}

/// 加载持久化选项（仅首次读盘）并热更新 `burst_gap_seconds`（每次从 `ctx.settings` / `host.settings.get` 同步）。
fn sync_cull_settings<H: HostRpc>(host: &H, ctx: &Value, state: &Mutex<PluginState>) {
    let need_storage = !lock_state(state).cull.storage_loaded;
    let stored = if need_storage {
        host.call("host.storage.get", json!({ "key": "settings" }))
            .ok()
            .and_then(|resp| resp.get("value").cloned())
    } else {
        None
    };
    let burst_gap_ms = resolve_cull_burst_gap_ms(host, ctx);

    let mut st = lock_state(state);
    if !st.cull.storage_loaded {
        if let Some(value) = stored {
            if let Some(preset) = value.get("preset").and_then(Value::as_str) {
                st.cull.preset = preset.to_string();
            }
            if let Some(v) = value.get("preserve_existing").and_then(Value::as_bool) {
                st.cull.preserve_existing = v;
            }
            if let Some(v) = value.get("apply_ratings").and_then(Value::as_bool) {
                st.cull.apply_ratings = v;
            }
        }
        st.cull.storage_loaded = true;
    }
    st.cull.burst_gap_ms = burst_gap_ms;
}

fn save_cull_settings<H: HostRpc>(
    host: &H,
    preset: &str,
    preserve_existing: bool,
    apply_ratings: bool,
) {
    let _ = host.call(
        "host.storage.set",
        json!({ "key": "settings", "value": {
            "preset": preset,
            "preserve_existing": preserve_existing,
            "apply_ratings": apply_ratings,
        } }),
    );
}

fn cull_preset_label(preset: &str) -> &'static str {
    match preset {
        "relaxed" => "宽松",
        "strict" => "严格",
        _ => "标准",
    }
}

fn handle_cull_event<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    sync_cull_settings(host, ctx, state);
    if slot != CULL_DIALOG_SLOT {
        let st = lock_state(state);
        return Ok(UiResponse {
            tree: Some(render_cull_tree(&st)),
            effects: Vec::new(),
        });
    }
    let mut effects: Vec<HostEffect> = Vec::new();
    let mut save_snapshot: Option<(String, bool, bool)> = None;
    let tree = {
        let mut st = lock_state(state);
        match event {
            UiEvent::Mount => {
                st.cull.job.clear_pending_if_not_running();
            }
            UiEvent::SelectChanged { id, value } if id == "cull.preset" => {
                st.cull.preset = value;
                save_snapshot = Some((
                    st.cull.preset.clone(),
                    st.cull.preserve_existing,
                    st.cull.apply_ratings,
                ));
            }
            UiEvent::ToggleChanged { id, checked } if id == "cull.preserve_existing" => {
                st.cull.preserve_existing = checked;
                save_snapshot = Some((
                    st.cull.preset.clone(),
                    st.cull.preserve_existing,
                    st.cull.apply_ratings,
                ));
            }
            UiEvent::ToggleChanged { id, checked } if id == "cull.apply_ratings" => {
                st.cull.apply_ratings = checked;
                save_snapshot = Some((
                    st.cull.preset.clone(),
                    st.cull.preserve_existing,
                    st.cull.apply_ratings,
                ));
            }
            UiEvent::Click { id } if id == "cull.run" => {
                if !st.cull.job.is_busy() {
                    st.cull.job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "cull.apply".to_string(),
                        label: format!("智能初筛（{}）", cull_preset_label(&st.cull.preset)),
                        progress: None,
                        cancellable: true,
                    });
                }
            }
            UiEvent::Click { id } if id == "cull.burst" => {
                if !st.cull.job.is_busy() {
                    st.cull.job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "cull.burst".to_string(),
                        label: "连拍选优".to_string(),
                        progress: None,
                        cancellable: true,
                    });
                }
            }
            UiEvent::Click { id } if id == "cull.evaluate" => {
                if !st.cull.job.is_busy() {
                    st.cull.job.mark_pending();
                    effects.push(HostEffect::StartBackgroundJob {
                        job_id: "cull.evaluate".to_string(),
                        label: "评估画质".to_string(),
                        progress: None,
                        cancellable: true,
                    });
                }
            }
            UiEvent::Click { id } if id == "cull.close" => {
                st.cull.job.clear_pending_if_not_running();
                return Ok(UiResponse {
                    tree: None,
                    effects: vec![HostEffect::CloseDialog],
                });
            }
            _ => {}
        }
        render_cull_tree(&st)
    };
    if let Some((preset, preserve_existing, apply_ratings)) = save_snapshot {
        save_cull_settings(host, &preset, preserve_existing, apply_ratings);
    }
    Ok(UiResponse {
        tree: Some(tree),
        effects,
    })
}

fn render_cull_tree(state: &PluginState) -> UiNode {
    let burst = state.cull.dialog_kind == "burst";
    let busy = state.cull.job.is_busy();
    let mut children = vec![
        UiNode::Text {
            value: if burst {
                "连拍选优"
            } else {
                "智能初筛"
            }
            .to_string(),
            style: TextStyle::Title,
            tone: Tone::Primary,
        },
        UiNode::Select {
            id: "cull.preset".to_string(),
            label: "初筛严格度".to_string(),
            value: state.cull.preset.clone(),
            options: vec![
                SelectOption {
                    value: "relaxed".to_string(),
                    label: "宽松".to_string(),
                },
                SelectOption {
                    value: "standard".to_string(),
                    label: "标准".to_string(),
                },
                SelectOption {
                    value: "strict".to_string(),
                    label: "严格".to_string(),
                },
            ],
        },
        UiNode::Toggle {
            id: "cull.preserve_existing".to_string(),
            label: "跳过已有手动标记的照片".to_string(),
            checked: state.cull.preserve_existing,
        },
        UiNode::Toggle {
            id: "cull.apply_ratings".to_string(),
            label: "同时写入 1 到 3 星建议".to_string(),
            checked: state.cull.apply_ratings,
        },
    ];
    let buttons = vec![
        UiNode::Button {
            id: if burst { "cull.burst" } else { "cull.run" }.to_string(),
            label: if burst {
                "淘汰非最优帧"
            } else {
                "应用初筛"
            }
            .to_string(),
            variant: ButtonVariant::Primary,
            disabled: busy,
        },
        UiNode::Button {
            id: "cull.evaluate".to_string(),
            label: "评估画质".to_string(),
            variant: ButtonVariant::Secondary,
            disabled: busy,
        },
        UiNode::Button {
            id: "cull.close".to_string(),
            label: "关闭".to_string(),
            variant: ButtonVariant::Ghost,
            disabled: false,
        },
    ];
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: buttons,
    });
    if let Some(status) = &state.cull.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }
    UiNode::VStack {
        gap: Spacing::Md,
        children,
    }
}

fn load_cull_items<H: HostRpc>(host: &H) -> Result<Vec<(Value, cull::CullItem)>, String> {
    let list = host.call("host.library.list", json!({}))?;
    let photos = list
        .get("photos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for photo in photos {
        if !photo
            .get("is_image")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        if let Some(item) = cull::CullItem::from_json(&photo) {
            out.push((photo, item));
        }
    }
    Ok(out)
}

fn lookup_protection<H: HostRpc>(
    host: &H,
    item: &cull::CullItem,
    cache: &mut HashMap<(String, String), Option<(cull::ProtectionLevel, String)>>,
) -> Option<(cull::ProtectionLevel, String)> {
    let mut best: Option<(cull::ProtectionLevel, String)> = None;
    let mut consider = |level: Option<cull::ProtectionLevel>, label: String| {
        let Some(lv) = level else { return };
        let replace = match &best {
            None => true,
            Some((cur, _)) => lv < *cur,
        };
        if replace {
            best = Some((lv, label));
        }
    };
    let mut pairs: Vec<(String, String)> = item
        .subjects
        .iter()
        .filter(|(cn, latin)| !cn.trim().is_empty() || !latin.trim().is_empty())
        .cloned()
        .collect();
    if let Some(taxon) = item.taxon_name.as_deref().filter(|s| !s.trim().is_empty()) {
        pairs.push((taxon.to_string(), String::new()));
    }
    for (cn, latin) in pairs {
        let key = (cn.clone(), latin.clone());
        let lookup = if let Some(cached) = cache.get(&key) {
            cached.clone()
        } else {
            let value = host
                .call(
                    "host.catalog.protection",
                    json!({
                        "cn_name": if cn.trim().is_empty() { Value::Null } else { Value::String(cn.clone()) },
                        "latin_name": if latin.trim().is_empty() { Value::Null } else { Value::String(latin.clone()) },
                    }),
                )
                .ok()
                .and_then(|v| {
                    v.get("cn_level")
                        .and_then(Value::as_str)
                        .and_then(cull::ProtectionLevel::parse)
                });
            let result = value.map(|lv| {
                let label = if !cn.trim().is_empty() {
                    cn.clone()
                } else {
                    latin.clone()
                };
                (lv, label)
            });
            cache.insert(key, result.clone());
            result
        };
        if let Some((lv, label)) = lookup {
            consider(Some(lv), label);
        }
    }
    best
}

struct MarkChange {
    rel_path: String,
    /// `None` 表示不修改旗标；`Some(None)` 清空旗标；`Some(Some(f))` 设置为指定旗标。
    flag: Option<Option<photo_domain::Flag>>,
    /// `None` 表示不修改星级；`Some(r)` 设置为指定星级。
    rating: Option<photo_domain::Rating>,
}

fn emit_mark_effects(effects: &mut Vec<HostEffect>, changes: &[MarkChange]) {
    let mut groups: HashMap<(Option<&'static str>, Option<u8>), Vec<String>> = HashMap::new();
    for change in changes {
        let flag_key = change.flag.map(|f| match f {
            Some(photo_domain::Flag::Pick) => "pick",
            Some(photo_domain::Flag::Reject) => "reject",
            None => "none",
        });
        let rating_key = change.rating.map(|r| match r {
            photo_domain::Rating::None => 0,
            photo_domain::Rating::One => 1,
            photo_domain::Rating::Two => 2,
            photo_domain::Rating::Three => 3,
            photo_domain::Rating::Four => 4,
            photo_domain::Rating::Five => 5,
        });
        if flag_key.is_none() && rating_key.is_none() {
            continue;
        }
        groups
            .entry((flag_key, rating_key))
            .or_default()
            .push(change.rel_path.clone());
    }
    for ((flag, rating), rel_paths) in groups {
        effects.push(HostEffect::SetMarks {
            rel_paths,
            rating,
            flag: flag.map(str::to_string),
            color_label: None,
        });
    }
}

fn handle_cull_job<H: HostRpc>(
    host: &H,
    state: &Mutex<PluginState>,
    job_id: &str,
    params: &Value,
) -> Result<Value, String> {
    if !matches!(job_id, "cull.evaluate" | "cull.apply" | "cull.burst") {
        return Ok(json!([]));
    }
    let Some(_job_guard) = JobRunGuard::try_acquire(state, |s| &mut s.cull.job) else {
        return Ok(json!([]));
    };

    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    sync_cull_settings(host, &ctx, state);

    let (preset_name, preserve_existing, apply_ratings, burst_gap_ms) = {
        let st = lock_state(state);
        (
            st.cull.preset.clone(),
            st.cull.preserve_existing,
            st.cull.apply_ratings,
            st.cull.burst_gap_ms,
        )
    };

    let mut effects: Vec<HostEffect> = Vec::new();
    match job_id {
        "cull.evaluate" => {
            let items = match load_cull_items(host) {
                Ok(items) => items,
                Err(err) => {
                    let msg = format!("读取照片清单失败：{err}");
                    lock_state(state).cull.status = Some(msg.clone());
                    return Ok(json!([notify_effect(&msg, true)]));
                }
            };
            let total = items.len() as u64;
            let mut entries: Vec<photo_plugin::QualityEntry> = Vec::new();
            for (idx, (photo, _)) in items.iter().enumerate() {
                let rel = photo.get("rel_path").and_then(Value::as_str).unwrap_or("");
                if let Ok(value) = host.call(
                    "host.asset.thumbnail",
                    json!({ "rel_path": rel, "max_side": 1024 }),
                ) && let Some(b64) = value.get("image_png_b64").and_then(Value::as_str)
                    && let Ok(bytes) = BASE64.decode(b64)
                    && let Ok(img) = image::load_from_memory(&bytes)
                {
                    let subject_bbox =
                        photo
                            .get("taxon_bbox")
                            .and_then(Value::as_array)
                            .and_then(|a| {
                                if a.len() == 4 {
                                    Some(photo_domain::BBox::new(
                                        a[0].as_f64()? as f32,
                                        a[1].as_f64()? as f32,
                                        a[2].as_f64()? as f32,
                                        a[3].as_f64()? as f32,
                                    ))
                                } else {
                                    None
                                }
                            });
                    let input = quality::QualityInput {
                        subject_bbox,
                        is_bird: photo
                            .get("is_bird")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        bif_embedding_margin: None,
                    };
                    let report = quality::evaluate_image_quality_without_bif(&img, &input);
                    let m = report.to_metrics_without_bif();
                    entries.push(photo_plugin::QualityEntry {
                        rel_path: rel.to_string(),
                        subject_sharpness: m.subject_sharpness,
                        head_sharpness: m.head_sharpness,
                        aesthetic_score: m.aesthetic_score,
                        quality_score: m.quality_score,
                    });
                }
                let _ = host.call(
                    "host.task.progress",
                    json!({ "task_id": "cull.evaluate", "current": idx as u64 + 1, "total": total }),
                );
            }
            let count = entries.len();
            effects.push(HostEffect::SetQuality { entries });
            let msg = format!("已评估 {count} 张照片的画质");
            lock_state(state).cull.status = Some(msg.clone());
            effects.push(notify_effect(&msg, false));
        }
        "cull.apply" => {
            let items = match load_cull_items(host) {
                Ok(items) => items,
                Err(err) => {
                    let msg = format!("读取照片清单失败：{err}");
                    lock_state(state).cull.status = Some(msg.clone());
                    return Ok(json!([notify_effect(&msg, true)]));
                }
            };
            let cull_items: Vec<cull::CullItem> =
                items.iter().map(|(_, item)| item.clone()).collect();
            let preset = cull::AutoCullPreset::parse(&preset_name);
            let options = cull::AutoCullOptions {
                preset,
                preserve_existing_marks: preserve_existing,
                apply_ratings,
                burst_gap_ms: burst_gap_ms as i64,
            };
            let mut cache = HashMap::new();
            let plan = cull::plan_auto_cull(&cull_items, options, |item| {
                lookup_protection(host, item, &mut cache)
            });
            if plan.proposals.is_empty() {
                let msg =
                    "没有可应用的初筛建议（请先评估画质或关闭「跳过已有手动标记」）".to_string();
                lock_state(state).cull.status = Some(msg.clone());
                effects.push(notify_effect(&msg, true));
                return serde_json::to_value(effects).map_err(|e| e.to_string());
            }
            let mut changes = Vec::new();
            for prop in &plan.proposals {
                let Some(item) = cull_items.iter().find(|it| it.rel_path == prop.rel_path) else {
                    continue;
                };
                let flag_changed = prop.proposed_flag != item.flag;
                let rating_changed = apply_ratings && prop.proposed_rating != item.rating;
                if !flag_changed && !rating_changed {
                    continue;
                }
                changes.push(MarkChange {
                    rel_path: prop.rel_path.clone(),
                    flag: if flag_changed {
                        Some(prop.proposed_flag)
                    } else {
                        None
                    },
                    rating: if apply_ratings && rating_changed {
                        Some(prop.proposed_rating)
                    } else {
                        None
                    },
                });
            }
            let applied = changes.len();
            emit_mark_effects(&mut effects, &changes);
            let s = &plan.summary;
            let msg = if s.protected_exempt_count > 0 {
                format!(
                    "智能初筛（{}）：已更新 {applied} 张（入选 {} / 淘汰 {} / 保护豁免 {}）",
                    cull_preset_label(&preset_name),
                    s.pick_count,
                    s.reject_count,
                    s.protected_exempt_count,
                )
            } else {
                format!(
                    "智能初筛（{}）：已更新 {applied} 张（入选 {} / 淘汰 {}）",
                    cull_preset_label(&preset_name),
                    s.pick_count,
                    s.reject_count,
                )
            };
            lock_state(state).cull.status = Some(msg.clone());
            effects.push(notify_effect(&msg, false));
        }
        "cull.burst" => {
            let items = match load_cull_items(host) {
                Ok(items) => items,
                Err(err) => {
                    let msg = format!("读取照片清单失败：{err}");
                    lock_state(state).cull.status = Some(msg.clone());
                    return Ok(json!([notify_effect(&msg, true)]));
                }
            };
            let cull_items: Vec<cull::CullItem> =
                items.iter().map(|(_, item)| item.clone()).collect();
            let options = cull::AutoCullOptions {
                preserve_existing_marks: preserve_existing,
                burst_gap_ms: burst_gap_ms as i64,
                ..cull::AutoCullOptions::default()
            };
            let mut cache = HashMap::new();
            let plan = cull::plan_burst_cull(&cull_items, options, |item| {
                lookup_protection(host, item, &mut cache)
            });
            let mut changes = Vec::new();
            for prop in &plan.proposals {
                if cull_items.iter().any(|it| it.rel_path == prop.rel_path) {
                    changes.push(MarkChange {
                        rel_path: prop.rel_path.clone(),
                        flag: Some(Some(photo_domain::Flag::Reject)),
                        rating: None,
                    });
                }
            }
            let count = changes.len();
            emit_mark_effects(&mut effects, &changes);
            let s = &plan.summary;
            let extra = if s.protected_exempt_count > 0 || s.skipped_existing_count > 0 {
                format!(
                    "（保护豁免 {} / 跳过已有标记 {}）",
                    s.protected_exempt_count, s.skipped_existing_count
                )
            } else {
                String::new()
            };
            let msg = if s.group_count == 0 {
                "没有检测到连拍分组".to_string()
            } else if count > 0 {
                format!(
                    "连拍选优：{} 组，已把 {} 张非最优帧标为淘汰{}",
                    s.group_count, count, extra
                )
            } else {
                format!(
                    "连拍选优：{} 组，没有需要淘汰的非最优帧{}",
                    s.group_count, extra
                )
            };
            lock_state(state).cull.status = Some(msg.clone());
            effects.push(notify_effect(&msg, false));
        }
        _ => {}
    }
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn run_scan<H: HostRpc>(host: &H, state: &Mutex<PluginState>, ctx: &Value) -> Result<(), String> {
    let threshold = resolve_threshold(host, ctx);
    lock_state(state).threshold = threshold;

    let list = host.call("host.library.list", json!({}))?;
    let scanned_folder = list
        .get("folder")
        .and_then(Value::as_str)
        .and_then(normalize_folder)
        .or_else(|| ctx_active_folder(ctx));
    let start_gen = {
        let mut st = lock_state(state);
        if st.active_folder != scanned_folder {
            st.active_folder = scanned_folder.clone();
            st.folder_generation = st.folder_generation.wrapping_add(1);
        }
        st.folder_generation
    };
    let photos = list
        .get("photos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (scope, companions) = duplicate_scan_scope_with_companions(&photos);
    let total = scope.len() as u64;
    let mut pairs: Vec<(String, u64)> = Vec::new();
    for (i, rel) in scope.iter().enumerate() {
        match host.call(
            "host.asset.thumbnail",
            json!({ "rel_path": rel, "max_side": 128 }),
        ) {
            Ok(value) => {
                if let Some(b64) = value.get("image_png_b64").and_then(Value::as_str) {
                    match BASE64.decode(b64) {
                        Ok(bytes) => match dhash::dhash_bytes(&bytes) {
                            Ok(hash) => {
                                pairs.push((rel.clone(), hash));
                            }
                            Err(err) => {
                                let _ = host.call(
                                    "host.log.write",
                                    json!({ "level": "warn", "message": format!("dHash 失败 {rel}: {err}") }),
                                );
                            }
                        },
                        Err(err) => {
                            let _ = host.call(
                                "host.log.write",
                                json!({ "level": "warn", "message": format!("缩略图 base64 解码失败 {rel}: {err}") }),
                            );
                        }
                    }
                }
            }
            Err(err) => {
                let _ = host.call(
                    "host.log.write",
                    json!({ "level": "warn", "message": format!("取缩略图失败 {rel}: {err}") }),
                );
            }
        }
        let _ = host.call(
            "host.task.progress",
            json!({ "task_id": "duplicates.scan", "current": i as u64 + 1, "total": total }),
        );
    }
    let groups = dhash::group_duplicates(pairs, threshold);
    let mut st = lock_state(state);
    // 若扫描期间用户已切到其它目录，丢弃过期扫描结果而不污染当前目录状态。
    if st.folder_generation != start_gen {
        return Ok(());
    }
    st.groups = groups;
    st.companions = companions;
    st.scanned = true;
    st.scanned_folder = scanned_folder;
    Ok(())
}

/// 近重复检测范围：同一目录下同 stem 的多格式文件（如 RAW + JPEG）保留一个代表（JPEG 优先），
/// 并记录该代表的其余同 stem 伴随文件，避免清理多余代表时静默遗留孤立 RAW 文件。
fn duplicate_scan_scope_with_companions(
    photos: &[Value],
) -> (Vec<String>, HashMap<String, Vec<String>>) {
    let mut by_stem: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
    for photo in photos {
        if !photo
            .get("is_image")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(rel) = photo.get("rel_path").and_then(Value::as_str) else {
            continue;
        };
        let parent = std::path::Path::new(rel)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .replace('\\', "/")
            .to_lowercase();
        let stem = photo
            .get("base_name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| {
                std::path::Path::new(rel)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(rel)
                    .to_lowercase()
            });
        let ext = std::path::Path::new(rel)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        by_stem
            .entry((parent, stem))
            .or_default()
            .push((rel.to_string(), ext));
    }
    let mut scope: Vec<String> = Vec::new();
    let mut companions: HashMap<String, Vec<String>> = HashMap::new();
    for (_, mut candidates) in by_stem {
        candidates.sort_by(|a, b| {
            let a_jpeg = matches!(a.1.as_str(), "jpg" | "jpeg");
            let b_jpeg = matches!(b.1.as_str(), "jpg" | "jpeg");
            b_jpeg.cmp(&a_jpeg).then_with(|| a.0.cmp(&b.0))
        });
        let mut iter = candidates.into_iter();
        if let Some((rep, _)) = iter.next() {
            let rest: Vec<String> = iter.map(|(rel, _)| rel).filter(|rel| rel != &rep).collect();
            if !rest.is_empty() {
                companions.insert(rep.clone(), rest);
            }
            scope.push(rep);
        }
    }
    scope.sort();
    scope.dedup();
    (scope, companions)
}

#[cfg(test)]
fn duplicate_scan_scope(photos: &[Value]) -> Vec<String> {
    duplicate_scan_scope_with_companions(photos).0
}

fn render_tree(state: &PluginState) -> UiNode {
    let busy = state.duplicates_job.is_busy();
    let mut threshold_options: Vec<u32> = dhash::THRESHOLD_OPTIONS.to_vec();
    if !threshold_options.contains(&state.threshold) {
        threshold_options.push(state.threshold);
        threshold_options.sort_unstable();
        threshold_options.dedup();
    }
    let mut children: Vec<UiNode> = Vec::new();
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Select {
                id: "duplicates.threshold".to_string(),
                label: "汉明距离阈值".to_string(),
                value: state.threshold.to_string(),
                options: threshold_options
                    .into_iter()
                    .map(|v| SelectOption {
                        value: v.to_string(),
                        label: v.to_string(),
                    })
                    .collect(),
            },
            UiNode::Button {
                id: "duplicates.start".to_string(),
                label: if busy {
                    "正在检测…".to_string()
                } else {
                    "开始检测当前目录".to_string()
                },
                variant: ButtonVariant::Primary,
                disabled: busy,
            },
        ],
    });
    if state.groups.is_empty() {
        children.push(UiNode::Text {
            value: if state.scanned {
                "未发现近重复照片".to_string()
            } else {
                "尚未检测：基于 dHash 感知哈希与汉明距离聚类找出内容重复或高度相似的照片"
                    .to_string()
            },
            style: TextStyle::Caption,
            tone: Tone::Muted,
        });
    } else {
        let extras: usize = state.groups.iter().map(|g| g.len().saturating_sub(1)).sum();
        children.push(UiNode::Text {
            value: format!(
                "{} 组 / {} 张多余 / 阈值 {}",
                state.groups.len(),
                extras,
                state.threshold
            ),
            style: TextStyle::Caption,
            tone: Tone::Muted,
        });
        for (gi, group) in state.groups.iter().enumerate() {
            let mut images: Vec<UiNode> = Vec::new();
            for (mi, rel) in group.iter().enumerate() {
                let mut col: Vec<UiNode> = Vec::new();
                col.push(UiNode::Image {
                    source: ImageSource::PhotoThumbnail {
                        rel_path: rel.clone(),
                    },
                    aspect: Some(1.5),
                    clickable_action: None,
                    overlays: Vec::new(),
                });
                let companion_suffix = state
                    .companions
                    .get(rel)
                    .filter(|c| !c.is_empty())
                    .map(|c| format!("（含同名文件: {}）", c.join(", ")))
                    .unwrap_or_default();
                col.push(UiNode::Text {
                    value: format!(
                        "{}{}{}",
                        if mi == 0 { "保留: " } else { "" },
                        rel,
                        companion_suffix
                    ),
                    style: TextStyle::Caption,
                    tone: Tone::Secondary,
                });
                images.push(UiNode::VStack {
                    gap: Spacing::Xs,
                    children: col,
                });
            }
            let mut section_children = vec![UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Start,
                children: images,
            }];
            if group.len() > 1 {
                let extra_count = group.len() - 1;
                let companion_count: usize = group
                    .iter()
                    .skip(1)
                    .filter_map(|rel| state.companions.get(rel))
                    .map(Vec::len)
                    .sum();
                let trash_label = if companion_count > 0 {
                    format!(
                        "保留首张，其余 {extra_count} 张（含 {companion_count} 个同名 RAW/伴随文件）移入回收站"
                    )
                } else {
                    format!("保留首张，其余 {extra_count} 张移入回收站")
                };
                section_children.push(UiNode::Button {
                    id: format!("duplicates.trash:{}", dhash::group_id(group)),
                    label: trash_label,
                    variant: ButtonVariant::Danger,
                    disabled: false,
                });
            }
            children.push(UiNode::Section {
                title: format!("组 {}", gi + 1),
                collapsible: false,
                children: section_children,
            });
        }
    }
    UiNode::VStack {
        gap: Spacing::Md,
        children,
    }
}

fn make_handler(
    mode: PluginMode,
) -> impl Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync + 'static {
    let state = Arc::new(Mutex::new(PluginState::default()));
    move |host: HostCaller, method: String, params: Value| {
        handle_request(&host, &state, mode, &method, &params)
    }
}

/// 启动 Socket 全双工并发 JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let _dir = plugin_dir();
    let mode = PluginMode::from_args();
    if let Err(err) = RpcConnection::serve_from_env(make_handler(mode)) {
        eprintln!("photo-plugin-tools Socket RPC 服务退出失败: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeHostInner {
        calls: Vec<(String, Value)>,
        settings: HashMap<String, Value>,
        storage: HashMap<String, Value>,
        folder: String,
        photos: Vec<Value>,
        protections: HashMap<String, String>,
        audio_error: bool,
        thumb_png: Vec<u8>,
    }

    struct FakeHost {
        inner: Mutex<FakeHostInner>,
        audio_delay: Duration,
        thumb_delay: Duration,
        audio_calls: AtomicUsize,
    }

    fn make_solid_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(w, h, image::Rgb(rgb)))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    fn make_textured_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            let v = if ((x + y) / 2) % 2 == 0 { 205 } else { 55 };
            image::Rgb([v, (v as f32 * 0.88) as u8, (v as f32 * 0.72) as u8])
        });
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                inner: Mutex::new(FakeHostInner {
                    calls: Vec::new(),
                    settings: HashMap::new(),
                    storage: HashMap::new(),
                    folder: "/photos".to_string(),
                    photos: Vec::new(),
                    protections: HashMap::new(),
                    audio_error: false,
                    thumb_png: make_solid_png(16, 16, [120, 130, 140]),
                }),
                audio_delay: Duration::ZERO,
                thumb_delay: Duration::ZERO,
                audio_calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> Vec<(String, Value)> {
            self.inner.lock().unwrap().calls.clone()
        }
    }

    impl HostRpc for FakeHost {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            {
                let mut g = self.inner.lock().unwrap();
                g.calls.push((method.to_string(), params.clone()));
            }
            match method {
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    let val = self
                        .inner
                        .lock()
                        .unwrap()
                        .settings
                        .get(key)
                        .cloned()
                        .unwrap_or(Value::Null);
                    Ok(json!({ "value": val }))
                }
                "host.settings.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.inner.lock().unwrap().settings.insert(key, value);
                    Ok(Value::Null)
                }
                "host.storage.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    let val = self
                        .inner
                        .lock()
                        .unwrap()
                        .storage
                        .get(key)
                        .cloned()
                        .unwrap_or(Value::Null);
                    Ok(json!({ "value": val }))
                }
                "host.storage.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.inner.lock().unwrap().storage.insert(key, value);
                    Ok(Value::Null)
                }
                "host.library.list" => {
                    let g = self.inner.lock().unwrap();
                    Ok(json!({ "folder": g.folder, "photos": g.photos }))
                }
                "host.asset.thumbnail" => {
                    if !self.thumb_delay.is_zero() {
                        std::thread::sleep(self.thumb_delay);
                    }
                    let png = self.inner.lock().unwrap().thumb_png.clone();
                    Ok(json!({ "image_png_b64": BASE64.encode(&png), "width": 16, "height": 16 }))
                }
                "host.catalog.protection" => {
                    let cn = params.get("cn_name").and_then(Value::as_str).unwrap_or("");
                    let latin = params
                        .get("latin_name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let g = self.inner.lock().unwrap();
                    let level = g
                        .protections
                        .get(cn)
                        .or_else(|| g.protections.get(latin))
                        .cloned();
                    Ok(json!({ "cn_level": level }))
                }
                "host.audio.recognize" => {
                    self.audio_calls.fetch_add(1, Ordering::SeqCst);
                    if !self.audio_delay.is_zero() {
                        std::thread::sleep(self.audio_delay);
                    }
                    let err = self.inner.lock().unwrap().audio_error;
                    if err {
                        Err("识别服务不可用".to_string())
                    } else {
                        Ok(Value::Null)
                    }
                }
                _ => Ok(Value::Null),
            }
        }
    }

    fn empty_host() -> FakeHost {
        FakeHost::new()
    }

    fn input_value(value: &Value, id: &str) -> Option<String> {
        match value {
            Value::Object(map) => {
                if map.get("id").and_then(Value::as_str) == Some(id) {
                    return map.get("value").and_then(Value::as_str).map(str::to_string);
                }
                map.values().find_map(|v| input_value(v, id))
            }
            Value::Array(items) => items.iter().find_map(|v| input_value(v, id)),
            _ => None,
        }
    }

    #[test]
    fn test_action_opens_dialog_and_start_runs_background() {
        let host = empty_host();
        let state = Mutex::new(PluginState::default());
        let init = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "initialize",
            &json!({}),
        )
        .unwrap();
        assert_eq!(init.get("protocolVersion").and_then(Value::as_u64), Some(2));
        let resp = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.event",
            &json!({
                "slotId": ACTION_ID,
                "event": { "type": "click", "id": ACTION_ID }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: DIALOG_SLOT.into()
            }]
        );

        let resp = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "click", "id": "duplicates.start" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &parsed.effects[0],
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == "duplicates.scan"
        ));

        // 重入保护：未完成前再次点击不会重复发起后台扫描任务
        let resp2 = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "click", "id": "duplicates.start" }
            }),
        )
        .unwrap();
        let parsed2: UiResponse = serde_json::from_value(resp2).unwrap();
        assert!(parsed2.effects.is_empty());
    }

    #[test]
    fn test_scan_keeps_jpeg_representative_for_same_stem_formats_and_requests_128px_thumbs() {
        let host = empty_host();
        host.inner.lock().unwrap().photos = vec![
            json!({ "rel_path": "a.jpg", "base_name": "dup", "is_image": true }),
            json!({ "rel_path": "b.jpg", "base_name": "other", "is_image": true }),
            json!({ "rel_path": "a.rw2", "base_name": "dup", "is_image": true }),
        ];
        let state = Mutex::new(PluginState::default());
        run_scan(&host, &state, &json!({})).unwrap();
        let st = lock_state(&state);
        // 同 stem 组只保留 JPEG 代表 a.jpg（a.rw2 记录为伴随文件），与 b.jpg 聚为一组
        assert_eq!(st.groups.len(), 1);
        assert_eq!(st.groups[0], vec!["a.jpg".to_string(), "b.jpg".to_string()]);
        assert_eq!(st.companions.get("a.jpg"), Some(&vec!["a.rw2".to_string()]));
        assert!(st.scanned);
        assert_eq!(st.scanned_folder.as_deref(), Some("/photos"));

        // 缩略图请求应使用 max_side = 128（而非 440）
        let thumb_sides: Vec<u64> = host
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "host.asset.thumbnail")
            .filter_map(|(_, p)| p.get("max_side").and_then(Value::as_u64))
            .collect();
        assert_eq!(thumb_sides, vec![128, 128]);
    }

    #[test]
    fn test_duplicate_scope_never_empty_for_raw_jpeg_only_directory() {
        let photos = vec![
            json!({ "rel_path": "a.rw2", "base_name": "a", "is_image": true }),
            json!({ "rel_path": "a.jpg", "base_name": "a", "is_image": true }),
            json!({ "rel_path": "b.nef", "base_name": "b", "is_image": true }),
            json!({ "rel_path": "c.jpg", "base_name": "c", "is_image": true }),
        ];
        let scope = duplicate_scan_scope(&photos);
        assert_eq!(
            scope,
            vec![
                "a.jpg".to_string(),
                "b.nef".to_string(),
                "c.jpg".to_string()
            ]
        );
    }

    #[test]
    fn test_trash_uses_stable_group_id_and_includes_redundant_companions() {
        let host = empty_host();
        host.inner.lock().unwrap().photos = vec![
            json!({ "rel_path": "a.jpg", "base_name": "a", "is_image": true }),
            json!({ "rel_path": "a.rw2", "base_name": "a", "is_image": true }),
            json!({ "rel_path": "b.jpg", "base_name": "b", "is_image": true }),
            json!({ "rel_path": "b.rw2", "base_name": "b", "is_image": true }),
        ];
        let state = Mutex::new(PluginState::default());
        run_scan(&host, &state, &json!({ "activeFolder": "/photos" })).unwrap();
        let group_id = {
            let st = lock_state(&state);
            assert_eq!(st.groups.len(), 1);
            let tree_json = serde_json::to_value(render_tree(&st)).unwrap().to_string();
            assert!(tree_json.contains("b.rw2"), "UI 应清晰提示同名伴随文件");
            assert!(tree_json.contains("同名 RAW/伴随文件"));
            dhash::group_id(&st.groups[0])
        };

        let resp = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "click", "id": format!("duplicates.trash:{group_id}") },
                "ctx": { "activeFolder": "/photos" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::TrashPaths {
                rel_paths: vec!["b.jpg".to_string(), "b.rw2".to_string()]
            }]
        );
        assert!(lock_state(&state).groups.is_empty());

        // 再次扫描后同一组得到相同 id（不随下标变化）
        run_scan(&host, &state, &json!({ "activeFolder": "/photos" })).unwrap();
        assert_eq!(dhash::group_id(&lock_state(&state).groups[0]), group_id);
    }

    #[test]
    fn test_duplicates_folder_change_invalidates_and_blocks_cross_folder_trash() {
        let host = empty_host();
        {
            let mut g = host.inner.lock().unwrap();
            g.folder = "/photos/folder_a".to_string();
            g.photos = vec![
                json!({ "rel_path": "IMG_0001.JPG", "base_name": "IMG_0001", "is_image": true }),
                json!({ "rel_path": "IMG_0002.JPG", "base_name": "IMG_0002", "is_image": true }),
            ];
        }
        let state = Mutex::new(PluginState::default());
        run_scan(
            &host,
            &state,
            &json!({ "activeFolder": "/photos/folder_a" }),
        )
        .unwrap();
        let group_id = dhash::group_id(&lock_state(&state).groups[0]);

        // 1) 直接在目录 B（或无目录）触发旧 group_id 的删除：必须拒绝 TrashPaths 并清空旧结果
        let resp = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.event",
            &json!({
                "slotId": DIALOG_SLOT,
                "event": { "type": "click", "id": format!("duplicates.trash:{group_id}") },
                "ctx": { "activeFolder": "/photos/folder_b" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(
            !parsed
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::TrashPaths { .. })),
            "跨目录绝不允许发出 TrashPaths"
        );
        assert!(matches!(
            parsed.effects.first(),
            Some(HostEffect::Notify { is_error: true, .. })
        ));
        assert!(lock_state(&state).groups.is_empty());
        assert!(!lock_state(&state).scanned);
        assert!(lock_state(&state).scanned_folder.is_none());

        // 2) 重新在目录 A 扫描后，ui.render 收到目录 B 的 activeFolder 时必须自动清空 groups/scanned
        run_scan(
            &host,
            &state,
            &json!({ "activeFolder": "/photos/folder_a" }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).groups.len(), 1);
        assert!(lock_state(&state).scanned);
        let _ = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.render",
            &json!({
                "slotId": DIALOG_SLOT,
                "ctx": { "activeFolder": "/photos/folder_b" }
            }),
        )
        .unwrap();
        let st = lock_state(&state);
        assert!(st.groups.is_empty());
        assert!(!st.scanned);
        assert!(st.scanned_folder.is_none());
    }

    #[test]
    fn test_duplicates_threshold_parses_json_float_and_clamps_0_to_16() {
        let host = empty_host();
        let state = Mutex::new(PluginState::default());

        // JSON Float 12.0（滑块设置写入格式）
        host.inner
            .lock()
            .unwrap()
            .settings
            .insert(SETTING_THRESHOLD.to_string(), json!(12.0));
        let _ = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": {} }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).threshold, 12);

        // JSON Float 0.0（允许精确匹配 0）
        host.inner
            .lock()
            .unwrap()
            .settings
            .insert(SETTING_THRESHOLD.to_string(), json!(0.0));
        let _ = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": {} }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).threshold, 0);

        // JSON Float 超出上限（28.6 → 钳制到 16）
        host.inner
            .lock()
            .unwrap()
            .settings
            .insert(SETTING_THRESHOLD.to_string(), json!(28.6));
        let _ = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": {} }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).threshold, 16);

        // 仅通过 ctx.settings 传入浮点（6.6 → 7）
        host.inner.lock().unwrap().settings.clear();
        let _ = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.render",
            &json!({
                "slotId": DIALOG_SLOT,
                "ctx": { "settings": { "max_hamming_distance": 6.6 } }
            }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).threshold, 7);

        // 恢复默认（两端皆无）→ 回到 DEFAULT_HASH_THRESHOLD (8)
        let _ = handle_request(
            &host,
            &state,
            PluginMode::Duplicates,
            "ui.render",
            &json!({ "slotId": DIALOG_SLOT, "ctx": { "settings": {} } }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).threshold, dhash::DEFAULT_HASH_THRESHOLD);
    }

    #[test]
    fn test_cull_burst_respects_protection_and_existing_marks_and_leaves_rating_none() {
        let host = empty_host();
        {
            let mut g = host.inner.lock().unwrap();
            g.photos = vec![
                json!({
                    "rel_path": "a.jpg", "base_name": "a", "is_image": true,
                    "date_taken": "2026:12:11 08:00:00", "quality_score": 70.0,
                    "subjects": [{ "display_name": "朱鹮", "latin_name": "Nipponia nippon" }]
                }),
                json!({
                    "rel_path": "b.jpg", "base_name": "b", "is_image": true,
                    "date_taken": "2026:12:11 08:00:01", "quality_score": 50.0,
                    "subjects": [{ "display_name": "朱鹮", "latin_name": "Nipponia nippon" }]
                }),
                json!({
                    "rel_path": "c.jpg", "base_name": "c", "is_image": true,
                    "date_taken": "2026:12:11 09:00:00", "quality_score": 60.0,
                    "subjects": [{ "display_name": "树麻雀", "latin_name": "Passer montanus" }]
                }),
                json!({
                    "rel_path": "d.jpg", "base_name": "d", "is_image": true,
                    "date_taken": "2026:12:11 09:00:01", "quality_score": 40.0,
                    "flag": "pick",
                    "subjects": [{ "display_name": "树麻雀", "latin_name": "Passer montanus" }]
                }),
                json!({
                    "rel_path": "e.jpg", "base_name": "e", "is_image": true,
                    "date_taken": "2026:12:11 10:00:00", "quality_score": 65.0,
                    "subjects": [{ "display_name": "树麻雀", "latin_name": "Passer montanus" }]
                }),
                json!({
                    "rel_path": "f.jpg", "base_name": "f", "is_image": true,
                    "date_taken": "2026:12:11 10:00:01", "quality_score": 45.0,
                    "subjects": [{ "display_name": "树麻雀", "latin_name": "Passer montanus" }]
                }),
            ];
            g.protections
                .insert("朱鹮".to_string(), "class1".to_string());
        }
        let state = Mutex::new(PluginState::default());
        let resp = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "background.run",
            &json!({
                "jobId": "cull.burst",
                "ctx": {}
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        let mark_effects: Vec<(&Vec<String>, Option<u8>, Option<&str>)> = effects
            .iter()
            .filter_map(|e| match e {
                HostEffect::SetMarks {
                    rel_paths,
                    rating,
                    flag,
                    ..
                } => Some((rel_paths, *rating, flag.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(mark_effects.len(), 1);
        assert_eq!(mark_effects[0].0, &vec!["f.jpg".to_string()]);
        assert_eq!(
            mark_effects[0].1, None,
            "连拍选优不修改星级时 rating 必须为 None"
        );
        assert_eq!(mark_effects[0].2, Some("reject"));
        assert!(
            host.calls()
                .iter()
                .any(|(m, _)| m == "host.catalog.protection")
        );
    }

    #[test]
    fn test_smart_cull_hot_reloads_burst_gap_seconds() {
        let host = empty_host();
        {
            let mut g = host.inner.lock().unwrap();
            // 两张间隔 4 秒的照片：默认 2.0s 不算连拍，热更新到 5.0s 后应聚成一组并淘汰较差帧
            g.photos = vec![
                json!({
                    "rel_path": "x1.jpg", "base_name": "x1", "is_image": true,
                    "date_taken": "2026:12:11 10:00:00", "quality_score": 80.0
                }),
                json!({
                    "rel_path": "x2.jpg", "base_name": "x2", "is_image": true,
                    "date_taken": "2026:12:11 10:00:04", "quality_score": 40.0
                }),
            ];
        }
        let state = Mutex::new(PluginState::default());

        // 首次渲染：默认 2.0s
        let _ = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "ui.render",
            &json!({ "slotId": CULL_DIALOG_SLOT, "ctx": {} }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).cull.burst_gap_ms, 2000.0);

        // 热更新 ctx.settings.burst_gap_seconds = 5.0：不再被 loaded 锁死
        let resp = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "background.run",
            &json!({
                "jobId": "cull.burst",
                "ctx": { "settings": { "burst_gap_seconds": 5.0 } }
            }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).cull.burst_gap_ms, 5000.0);
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::SetMarks { rel_paths, flag, rating: None, .. }
            if rel_paths == &vec!["x2.jpg".to_string()] && flag.as_deref() == Some("reject")
        )));

        // 再热更新 host.settings.get -> 1.0s：恢复为不构成连拍
        host.inner
            .lock()
            .unwrap()
            .settings
            .insert("burst_gap_seconds".to_string(), json!(1.0));
        let resp2 = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "background.run",
            &json!({ "jobId": "cull.burst", "ctx": {} }),
        )
        .unwrap();
        assert_eq!(lock_state(&state).cull.burst_gap_ms, 1000.0);
        let effects2: Vec<HostEffect> = serde_json::from_value(resp2).unwrap();
        assert!(
            !effects2
                .iter()
                .any(|e| matches!(e, HostEffect::SetMarks { .. }))
        );
    }

    #[test]
    fn test_smart_cull_evaluate_uses_round1_parity_and_1024px_thumb() {
        let host = empty_host();
        let png = make_textured_png(240, 180);
        {
            let mut g = host.inner.lock().unwrap();
            g.thumb_png = png.clone();
            g.photos = vec![json!({
                "rel_path": "bird.jpg", "base_name": "bird", "is_image": true, "is_bird": true
            })];
        }
        let state = Mutex::new(PluginState::default());

        let direct = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "score_quality",
            &json!({ "image_png_b64": BASE64.encode(&png), "is_bird": true }),
        )
        .unwrap();

        let eval_resp = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "background.run",
            &json!({ "jobId": "cull.evaluate", "ctx": {} }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(eval_resp).unwrap();
        let entry = effects
            .iter()
            .find_map(|e| match e {
                HostEffect::SetQuality { entries } => entries.first().cloned(),
                _ => None,
            })
            .expect("应返回 SetQuality");

        assert_eq!(
            entry.quality_score,
            direct
                .get("quality_score")
                .and_then(Value::as_f64)
                .map(|v| v as f32)
        );
        assert_eq!(
            entry.subject_sharpness,
            direct
                .get("subject_sharpness")
                .and_then(Value::as_f64)
                .map(|v| v as f32)
        );
        assert_eq!(
            entry.head_sharpness,
            direct
                .get("head_sharpness")
                .and_then(Value::as_f64)
                .map(|v| v as f32)
        );
        assert_eq!(
            entry.aesthetic_score,
            direct
                .get("aesthetic_score")
                .and_then(Value::as_f64)
                .map(|v| v as f32)
        );

        let thumb_max_side = host
            .calls()
            .into_iter()
            .find(|(m, _)| m == "host.asset.thumbnail")
            .and_then(|(_, p)| p.get("max_side").and_then(Value::as_u64));
        assert_eq!(thumb_max_side, Some(1024));
    }

    #[test]
    fn test_score_quality_restricted_strictly_to_smart_cull_mode() {
        let host = empty_host();
        let state = Mutex::new(PluginState::default());
        let b64 = BASE64.encode(make_solid_png(32, 32, [100, 100, 100]));
        let params = json!({ "image_png_b64": b64, "is_bird": false });

        assert!(
            handle_request(
                &host,
                &state,
                PluginMode::SmartCull,
                "score_quality",
                &params
            )
            .is_ok()
        );
        let init_cull = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "initialize",
            &json!({}),
        )
        .unwrap();
        assert!(
            init_cull["methods"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m.as_str() == Some("score_quality"))
        );

        for other_mode in [
            PluginMode::Duplicates,
            PluginMode::NestSync,
            PluginMode::MultimodalMedia,
        ] {
            assert!(
                handle_request(&host, &state, other_mode, "score_quality", &params).is_err(),
                "{other_mode:?} 不应处理 score_quality"
            );
            let init = handle_request(&host, &state, other_mode, "initialize", &json!({})).unwrap();
            assert!(
                !init["methods"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m.as_str() == Some("score_quality")),
                "{other_mode:?} 的 initialize 不应声明 score_quality"
            );
        }
    }

    #[test]
    fn test_cull_apply_without_ratings_passes_rating_none() {
        let host = empty_host();
        host.inner.lock().unwrap().photos = vec![
            json!({
                "rel_path": "hi.jpg", "base_name": "hi", "is_image": true,
                "date_taken": "2026:12:11 08:00:00", "quality_score": 88.0, "subject_sharpness": 85.0
            }),
            json!({
                "rel_path": "lo.jpg", "base_name": "lo", "is_image": true,
                "date_taken": "2026:12:11 09:00:00", "quality_score": 25.0, "subject_sharpness": 20.0
            }),
        ];
        let state = Mutex::new(PluginState::default());
        {
            let mut st = lock_state(&state);
            st.cull.apply_ratings = false;
            st.cull.storage_loaded = true;
        }
        let resp = handle_request(
            &host,
            &state,
            PluginMode::SmartCull,
            "background.run",
            &json!({ "jobId": "cull.apply", "ctx": {} }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        let marks: Vec<&HostEffect> = effects
            .iter()
            .filter(|e| matches!(e, HostEffect::SetMarks { .. }))
            .collect();
        assert!(!marks.is_empty());
        for eff in marks {
            if let HostEffect::SetMarks { rating, .. } = eff {
                assert_eq!(*rating, None, "关闭星级建议时 rating 必须为 None");
            }
        }
    }

    #[test]
    fn test_nest_password_cleared_and_not_echoed_and_enter_submits_login() {
        let host = empty_host();
        let state = Mutex::new(PluginState::default());
        lock_state(&state).nest.password = "secret".to_string();
        let tree_json = serde_json::to_value(render_nest_tree(&lock_state(&state))).unwrap();
        assert_eq!(
            input_value(&tree_json, "nest.password").as_deref(),
            Some(""),
            "UI 不应回传密码"
        );

        // TextSubmitted（回车登录）捕获密码并触发 nest.login，且受重入保护
        let resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_DIALOG_SLOT,
                "event": { "type": "text_submitted", "id": "nest.password", "value": "enter-pwd" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            parsed.effects.first(),
            Some(HostEffect::StartBackgroundJob { job_id, .. }) if job_id == "nest.login"
        ));
        // 重入保护：待派发期间重复点击 nest.login / nest.sync 不应再派发任务
        let dup_resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_DIALOG_SLOT,
                "event": { "type": "click", "id": "nest.login" }
            }),
        )
        .unwrap();
        let dup_parsed: UiResponse = serde_json::from_value(dup_resp).unwrap();
        assert!(dup_parsed.effects.is_empty());

        let resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "background.run",
            &json!({
                "jobId": "nest.login",
                "ctx": {}
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &effects[0],
            HostEffect::Notify { is_error: true, .. }
        ));
        assert!(
            lock_state(&state).nest.password.is_empty(),
            "登录失败后密码也必须清空"
        );

        // Mount / nest.close 都必须清空残留密码
        lock_state(&state).nest.password = "leftover".to_string();
        let _ = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_DIALOG_SLOT,
                "event": { "type": "mount" }
            }),
        )
        .unwrap();
        assert!(lock_state(&state).nest.password.is_empty());

        lock_state(&state).nest.password = "leftover-close".to_string();
        let close_resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_DIALOG_SLOT,
                "event": { "type": "click", "id": "nest.close" }
            }),
        )
        .unwrap();
        let close_parsed: UiResponse = serde_json::from_value(close_resp).unwrap();
        assert_eq!(close_parsed.effects, vec![HostEffect::CloseDialog]);
        assert!(lock_state(&state).nest.password.is_empty());

        lock_state(&state).nest.token = "tok".to_string();
        lock_state(&state).nest.password = "secret2".to_string();
        let _ = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_DIALOG_SLOT,
                "event": { "type": "click", "id": "nest.logout" }
            }),
        )
        .unwrap();
        assert!(lock_state(&state).nest.token.is_empty());
        assert!(lock_state(&state).nest.password.is_empty());
        assert!(
            host.calls()
                .iter()
                .all(|(_, p)| !p.to_string().contains("secret"))
        );
    }

    #[test]
    fn test_multimodal_click_gated_and_busy_reset_including_failed_dispatch() {
        let host = empty_host();
        let state = Mutex::new(PluginState::default());
        let audio_ctx = json!({
            "activePhoto": { "mediaKind": "audio", "relPath": "a.wav", "displayName": "a.wav" }
        });
        let click = |ctx: &Value| {
            let resp = handle_request(
                &host,
                &state,
                PluginMode::MultimodalMedia,
                "ui.event",
                &json!({
                    "slotId": MM_SLOT_AUDIO,
                    "event": { "type": "click", "id": "audio.recognize" },
                    "ctx": ctx.clone()
                }),
            )
            .unwrap();
            serde_json::from_value::<UiResponse>(resp).unwrap()
        };
        // 非音频：不产生后台任务
        let image_ctx = json!({ "activePhoto": { "mediaKind": "image", "relPath": "a.jpg" } });
        let resp = click(&image_ctx);
        assert!(resp.effects.is_empty());
        assert!(!lock_state(&state).mm.is_busy());
        // 音频且空闲：产生一次任务并置 busy
        let resp = click(&audio_ctx);
        assert!(matches!(
            &resp.effects[0],
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == "audio.recognize"
        ));
        assert!(lock_state(&state).mm.is_busy());
        // busy 时再点：不重复产生任务
        let resp = click(&audio_ctx);
        assert!(resp.effects.is_empty());
        // 模拟宿主派发失败（background.run 未启动），重新 Mount 时应复位 busy
        let _ = handle_request(
            &host,
            &state,
            PluginMode::MultimodalMedia,
            "ui.event",
            &json!({
                "slotId": MM_SLOT_AUDIO,
                "event": { "type": "mount" },
                "ctx": audio_ctx.clone()
            }),
        )
        .unwrap();
        assert!(!lock_state(&state).mm.is_busy());

        // 任务结束（成功/空路径/错误）都必须复位 busy
        let _ = click(&audio_ctx);
        let resp = handle_request(
            &host,
            &state,
            PluginMode::MultimodalMedia,
            "background.run",
            &json!({
                "jobId": "audio.recognize",
                "ctx": audio_ctx
            }),
        )
        .unwrap();
        let _: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        assert!(!lock_state(&state).mm.is_busy());

        lock_state(&state).mm.job.mark_pending();
        let resp = handle_request(
            &host,
            &state,
            PluginMode::MultimodalMedia,
            "background.run",
            &json!({
                "jobId": "audio.recognize",
                "ctx": {}
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &effects[0],
            HostEffect::Notify { is_error: true, .. }
        ));
        assert!(!lock_state(&state).mm.is_busy());

        lock_state(&state).mm.job.mark_pending();
        host.inner.lock().unwrap().audio_error = true;
        let resp = handle_request(
            &host,
            &state,
            PluginMode::MultimodalMedia,
            "background.run",
            &json!({
                "jobId": "audio.recognize",
                "ctx": audio_ctx
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &effects[0],
            HostEffect::Notify { is_error: true, .. }
        ));
        assert!(!lock_state(&state).mm.is_busy());
    }

    #[test]
    fn test_concurrent_background_does_not_block_ui_and_dedups_audio_jobs() {
        let mut host = FakeHost::new();
        host.audio_delay = Duration::from_millis(200);
        let host = Arc::new(host);
        let state = Arc::new(Mutex::new(PluginState::default()));
        let audio_ctx = json!({
            "activePhoto": { "mediaKind": "audio", "relPath": "a.wav", "displayName": "a.wav" }
        });

        let h1 = Arc::clone(&host);
        let s1 = Arc::clone(&state);
        let ctx1 = audio_ctx.clone();
        let job1 = std::thread::spawn(move || {
            handle_request(
                h1.as_ref(),
                s1.as_ref(),
                PluginMode::MultimodalMedia,
                "background.run",
                &json!({ "jobId": "audio.recognize", "ctx": ctx1 }),
            )
            .unwrap()
        });

        // 等 job1 进入执行
        let wait_start = Instant::now();
        while !lock_state(&state).mm.job.running {
            assert!(wait_start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }

        // 1) 在后台任务执行期间，ui.render 必须立即返回（不能被 200ms 后台任务阻塞）
        let t0 = Instant::now();
        let render_val = handle_request(
            host.as_ref(),
            state.as_ref(),
            PluginMode::MultimodalMedia,
            "ui.render",
            &json!({ "slotId": MM_SLOT_AUDIO, "ctx": audio_ctx.clone() }),
        )
        .unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(80),
            "ui.render 不应被 background.run 阻塞，耗时 {:?}",
            t0.elapsed()
        );
        assert!(render_val.to_string().contains("声纹识别中"));

        // 2) 并发重复触发第二个 background.run 必须被去重，不能调用第二次 host.audio.recognize
        let dup_job = handle_request(
            host.as_ref(),
            state.as_ref(),
            PluginMode::MultimodalMedia,
            "background.run",
            &json!({ "jobId": "audio.recognize", "ctx": audio_ctx }),
        )
        .unwrap();
        assert_eq!(dup_job, json!([]));

        job1.join().unwrap();
        assert_eq!(host.audio_calls.load(Ordering::SeqCst), 1);
        assert!(!lock_state(&state).mm.is_busy());
    }

    #[test]
    fn test_full_duplex_rpc_background_scan_never_blocks_ui_render() {
        use photo_plugin::transport::{SocketListener, accept_handshake};
        use std::sync::mpsc;

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let token = "duplex-test-token";

        let ep_bg = endpoint.clone();
        let plugin_thread = std::thread::spawn(move || {
            RpcConnection::connect_and_serve(
                &ep_bg,
                Some(token),
                make_handler(PluginMode::Duplicates),
            )
            .unwrap();
        });

        let accept_start = Instant::now();
        let mut stream = loop {
            if let Some(s) = listener.accept().unwrap() {
                break s;
            }
            assert!(
                accept_start.elapsed() < Duration::from_secs(5),
                "等待插件连接超时"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        accept_handshake(&mut stream, token).unwrap();

        let (thumb_entered_tx, thumb_entered_rx) = mpsc::channel::<()>();
        let thumb_entered_tx = Mutex::new(Some(thumb_entered_tx));
        let png_b64 = BASE64.encode(make_solid_png(16, 16, [120, 130, 140]));

        let conn = RpcConnection::new(stream, move |method, _params| match method.as_str() {
            "host.settings.get" => Ok(json!({ "value": 8.0 })),
            "host.library.list" => Ok(json!({
                "folder": "/photos/duplex",
                "photos": [
                    { "rel_path": "a.jpg", "base_name": "a", "is_image": true },
                    { "rel_path": "b.jpg", "base_name": "b", "is_image": true }
                ]
            })),
            "host.asset.thumbnail" => {
                if let Some(tx) = thumb_entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                std::thread::sleep(Duration::from_millis(180));
                Ok(json!({ "image_png_b64": png_b64, "width": 16, "height": 16 }))
            }
            _ => Ok(Value::Null),
        })
        .unwrap();

        // 在后台线程发 background.run（duplicates.scan）
        let conn_bg = Arc::clone(&conn);
        let bg_handle = std::thread::spawn(move || {
            conn_bg
                .request(
                    "background.run",
                    json!({
                        "jobId": "duplicates.scan",
                        "ctx": { "activeFolder": "/photos/duplex" }
                    }),
                    Duration::from_secs(5),
                )
                .unwrap()
        });

        // 等待后台扫描进入耗时的缩略图 RPC
        thumb_entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("后台扫描应发起缩略图请求");

        // 同时经同一全双工连接发 ui.render：必须立即返回，不能被后台扫描阻塞
        let t0 = Instant::now();
        let render_resp = conn
            .request(
                "ui.render",
                json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": { "activeFolder": "/photos/duplex" }
                }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(120),
            "全双工连接上 ui.render 被 background.run 阻塞，耗时 {:?}",
            t0.elapsed()
        );
        assert!(render_resp.to_string().contains("正在检测"));

        bg_handle.join().unwrap();

        // 扫描完成后再次 ui.render，应展示聚出的近重复分组
        let after_resp = conn
            .request(
                "ui.render",
                json!({
                    "slotId": DIALOG_SLOT,
                    "ctx": { "activeFolder": "/photos/duplex" }
                }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert!(after_resp.to_string().contains("1 组 / 1 张多余"));

        conn.close();
        plugin_thread.join().unwrap();
    }

    #[test]
    fn test_nest_action_and_login_failure_effect() {
        let host = empty_host();
        let state = Mutex::new(PluginState::default());
        let resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_ACTION_ID,
                "event": { "type": "click", "id": NEST_ACTION_ID }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: NEST_DIALOG_SLOT.into()
            }]
        );
        let resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "ui.event",
            &json!({
                "slotId": NEST_DIALOG_SLOT,
                "event": { "type": "click", "id": "nest.login" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &parsed.effects[0],
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == "nest.login"
        ));
        let resp = handle_request(
            &host,
            &state,
            PluginMode::NestSync,
            "background.run",
            &json!({
                "jobId": "nest.login",
                "ctx": { "activeFolder": "/photos/demo" }
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(resp).unwrap();
        assert!(matches!(
            &effects[0],
            HostEffect::Notify { is_error: true, .. }
        ));
    }
}
