use crate::PluginError;
use crate::extension_points::PluginPermission;
use crate::manifest::PluginManifest;
use crate::manifest::ProcessDecl;
use crate::process::{
    METHOD_UI_ACTION_PRESENTATIONS, METHOD_UI_EVENT, METHOD_UI_RENDER, SharedProcessClient,
    shared_process_client,
};
use crate::ui_ir::{
    ActionPresentation, Align, ButtonVariant, HostEffect, PermissionGuard, SemanticTone, Spacing,
    TextStyle, Tone, UiContextSnapshot, UiEvent, UiNode, UiResponse, load_ui_tree_json,
};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

/// UI 渲染超时熔断阈值（2000ms）。
pub const DEFAULT_UI_RENDER_TIMEOUT: Duration = Duration::from_millis(2000);
/// 后台插件任务超时阈值（30s）。
pub const DEFAULT_BACKGROUND_TIMEOUT: Duration = Duration::from_secs(30);
/// 后台任务执行期间因插件短暂繁忙触发的可自动恢复 UI 超时提示前缀。
const TRANSIENT_BG_BUSY_MARKER: &str = "插件正在执行后台任务，本次 UI 渲染超时";

struct ActiveJobHeartbeat {
    plugin_id: String,
    job_id: String,
    last_activity_ms: Arc<AtomicU64>,
}

fn monotonic_now_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_millis() as u64
}

fn active_job_heartbeats() -> &'static Mutex<HashMap<u64, ActiveJobHeartbeat>> {
    static JOBS: OnceLock<Mutex<HashMap<u64, ActiveJobHeartbeat>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

static HEARTBEAT_SEQ: AtomicU64 = AtomicU64::new(1);

fn register_job_heartbeat(plugin_id: &str, job_id: &str) -> (u64, Arc<AtomicU64>) {
    let id = HEARTBEAT_SEQ.fetch_add(1, Ordering::Relaxed);
    let last_activity_ms = Arc::new(AtomicU64::new(monotonic_now_ms()));
    active_job_heartbeats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            id,
            ActiveJobHeartbeat {
                plugin_id: plugin_id.to_string(),
                job_id: job_id.to_string(),
                last_activity_ms: Arc::clone(&last_activity_ms),
            },
        );
    (id, last_activity_ms)
}

fn unregister_job_heartbeat(id: u64) {
    active_job_heartbeats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

fn find_job_heartbeat_tracker(plugin_id: &str, job_id: &str) -> Option<Arc<AtomicU64>> {
    active_job_heartbeats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, entry)| entry.plugin_id == plugin_id && entry.job_id == job_id)
        .max_by_key(|(id, _)| *id)
        .map(|(_, entry)| Arc::clone(&entry.last_activity_ms))
}

struct ScopedJobHeartbeat(Option<u64>);

impl Drop for ScopedJobHeartbeat {
    fn drop(&mut self) {
        if let Some(id) = self.0.take() {
            unregister_job_heartbeat(id);
        }
    }
}

/// 收到 `host.task.progress` 时续期对应插件活跃后台任务的心跳时间戳。
pub(crate) fn record_background_job_heartbeat(plugin_id: &str, task_id: &str) {
    let now = monotonic_now_ms();
    let jobs = active_job_heartbeats()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut matched_exact = false;
    if !task_id.is_empty() {
        for entry in jobs.values() {
            if entry.plugin_id == plugin_id && entry.job_id == task_id {
                entry.last_activity_ms.store(now, Ordering::Release);
                matched_exact = true;
            }
        }
    }
    if !matched_exact {
        for entry in jobs.values() {
            if entry.plugin_id == plugin_id {
                entry.last_activity_ms.store(now, Ordering::Release);
            }
        }
    }
}

/// 检查指定插件当前是否有正在执行的后台任务票据。
pub fn has_active_background_job(plugin_id: &str) -> bool {
    active_job_heartbeats()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|entry| entry.plugin_id == plugin_id)
}

/// 插件执行器抽象（Phase 1-2 为声明式执行器；Phase 3 接入 wasmtime WIT）。
pub trait PluginExecutor: Send + Sync {
    fn render_slot(
        &self,
        slot_id: &str,
        ctx: &UiContextSnapshot,
        event: Option<&UiEvent>,
    ) -> Result<UiResponse, PluginError>;

    fn run_background(
        &self,
        _job_id: &str,
        _ctx: &UiContextSnapshot,
    ) -> Result<Vec<HostEffect>, PluginError> {
        Ok(Vec::new())
    }

    /// 批量拉取运行时动作展示覆盖（`ui.action_presentations`）；默认返回空切片。
    fn fetch_action_presentations(
        &self,
        _action_ids: &[String],
        _ctx: &UiContextSnapshot,
    ) -> Result<Vec<ActionPresentation>, PluginError> {
        Ok(Vec::new())
    }

    /// 后台任务超时；`None` 表示沿用运行时的默认超时。
    fn background_timeout(&self) -> Option<Duration> {
        None
    }

    /// 是否处于冷启动阶段（例如进程插件尚未拉起与握手）；冷启动不触发 2000ms UI 熔断。
    fn is_cold_start(&self) -> bool {
        false
    }

    /// UI 渲染超时熔断时是否应强制停止执行器。
    /// 进程插件可能正在执行后台任务（插件进程内串行处理请求），此时杀进程会丢掉任务，
    /// 返回 false 仅熔断本次渲染，等后台任务结束后继续服务。
    fn kill_on_ui_timeout(&self) -> bool {
        true
    }

    /// 重置/重启底层进程（用于故障恢复、后台任务超时/取消后继续复用同一执行器）。
    /// 默认回退到 [`Self::shutdown`]。
    fn reset_process(&self) {
        self.shutdown();
    }

    /// 停止执行器并释放其占用的资源（默认无操作）。
    fn shutdown(&self) {}
}

/// 原生进程插件 UI 执行器：通过本地 Socket（Unix Domain Socket / 回环 TCP）双向 JSON-RPC
/// 调用插件进程的 `ui.render` / `ui.event` / `background.run`，并与全局共享进程池共用底层进程。
pub struct ProcessExecutor {
    plugin_id: String,
    timeout_ms: Option<u64>,
    client: SharedProcessClient,
}

impl ProcessExecutor {
    pub fn new(plugin_id: &str, plugin_dir: &Path, decl: ProcessDecl) -> Self {
        let timeout_ms = decl.timeout_ms;
        Self {
            plugin_id: plugin_id.to_string(),
            timeout_ms,
            client: shared_process_client(plugin_id, plugin_dir, decl, None),
        }
    }

    /// 携带显式权限快照构造进程执行器，启动进程时不再重新读盘解析 `plugin.toml`。
    pub fn new_with_permissions(
        plugin_id: &str,
        plugin_dir: &Path,
        decl: ProcessDecl,
        permissions: Vec<PluginPermission>,
    ) -> Self {
        let timeout_ms = decl.timeout_ms;
        Self {
            plugin_id: plugin_id.to_string(),
            timeout_ms,
            client: shared_process_client(plugin_id, plugin_dir, decl, Some(permissions)),
        }
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }
}

impl PluginExecutor for ProcessExecutor {
    fn render_slot(
        &self,
        slot_id: &str,
        ctx: &UiContextSnapshot,
        event: Option<&UiEvent>,
    ) -> Result<UiResponse, PluginError> {
        let method = if event.is_some() {
            METHOD_UI_EVENT
        } else {
            METHOD_UI_RENDER
        };
        let params = serde_json::json!({
            "slotId": slot_id,
            "ctx": ctx,
            "event": event,
        });
        let value = self.client.request(method, params)?;
        serde_json::from_value::<UiResponse>(value).map_err(|e| {
            PluginError::RuntimeFault(format!(
                "插件 '{}' 的 {} 响应格式错误: {e}",
                self.plugin_id, method
            ))
        })
    }

    fn run_background(
        &self,
        job_id: &str,
        ctx: &UiContextSnapshot,
    ) -> Result<Vec<HostEffect>, PluginError> {
        let timeout_ms = self
            .timeout_ms
            .unwrap_or(crate::process::DEFAULT_PROCESS_TIMEOUT_MS)
            .max(1);
        let (tracker, _scoped_guard) = match find_job_heartbeat_tracker(&self.plugin_id, job_id) {
            Some(existing) => (existing, ScopedJobHeartbeat(None)),
            None => {
                let (id, created) = register_job_heartbeat(&self.plugin_id, job_id);
                (created, ScopedJobHeartbeat(Some(id)))
            }
        };
        let value = self.client.request_with_heartbeat(
            "background.run",
            serde_json::json!({"jobId": job_id, "ctx": ctx}),
            Duration::from_millis(timeout_ms),
            move || {
                let last = tracker.load(Ordering::Acquire);
                Duration::from_millis(monotonic_now_ms().saturating_sub(last))
            },
        )?;
        serde_json::from_value::<Vec<HostEffect>>(value).map_err(|e| {
            PluginError::RuntimeFault(format!(
                "插件 '{}' 的 background.run 响应格式错误: {e}",
                self.plugin_id
            ))
        })
    }

    fn background_timeout(&self) -> Option<Duration> {
        self.timeout_ms.map(Duration::from_millis)
    }

    fn is_cold_start(&self) -> bool {
        !self.client.is_initialized()
    }

    fn kill_on_ui_timeout(&self) -> bool {
        false
    }

    fn reset_process(&self) {
        self.client.restart();
    }

    fn fetch_action_presentations(
        &self,
        action_ids: &[String],
        ctx: &UiContextSnapshot,
    ) -> Result<Vec<ActionPresentation>, PluginError> {
        if action_ids.is_empty() {
            return Ok(Vec::new());
        }
        let params = serde_json::json!({
            "actionIds": action_ids,
            "ctx": ctx,
        });
        let value = self
            .client
            .request(METHOD_UI_ACTION_PRESENTATIONS, params)?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        if let Some(arr) = value.get("presentations") {
            serde_json::from_value::<Vec<ActionPresentation>>(arr.clone()).map_err(|e| {
                PluginError::RuntimeFault(format!(
                    "插件 '{}' 的 {} 响应格式错误: {e}",
                    self.plugin_id, METHOD_UI_ACTION_PRESENTATIONS
                ))
            })
        } else if value.is_array() {
            serde_json::from_value::<Vec<ActionPresentation>>(value).map_err(|e| {
                PluginError::RuntimeFault(format!(
                    "插件 '{}' 的 {} 响应格式错误: {e}",
                    self.plugin_id, METHOD_UI_ACTION_PRESENTATIONS
                ))
            })
        } else {
            Ok(Vec::new())
        }
    }

    fn shutdown(&self) {
        self.client.shutdown();
    }
}

/// 声明式插件执行器：从 `ui_tree.json` 或清单元数据构建声明式 `UiNode` 树。
pub struct DeclarativeExecutor {
    pub manifest: PluginManifest,
    pub static_tree: Option<UiNode>,
}

impl DeclarativeExecutor {
    pub fn new(manifest: PluginManifest, plugin_dir: Option<&Path>) -> Self {
        let static_tree = plugin_dir.and_then(|dir| {
            let candidate = dir.join("ui_tree.json");
            if candidate.is_file() {
                load_ui_tree_json(&candidate).ok()
            } else {
                None
            }
        });
        Self {
            manifest,
            static_tree,
        }
    }
}

impl PluginExecutor for DeclarativeExecutor {
    fn render_slot(
        &self,
        slot_id: &str,
        ctx: &UiContextSnapshot,
        event: Option<&UiEvent>,
    ) -> Result<UiResponse, PluginError> {
        let tree = if let Some(static_tree) = &self.static_tree {
            static_tree.clone()
        } else {
            let mut children = vec![UiNode::Text {
                value: self.manifest.name.clone(),
                style: TextStyle::Title,
                tone: Tone::Primary,
            }];
            if let Some(photo) = &ctx.active_photo {
                children.push(UiNode::KeyValue {
                    label: "当前照片".into(),
                    value: photo.display_name.clone(),
                    mono: false,
                });
            }
            children.push(UiNode::KeyValue {
                label: "扩展点槽位".into(),
                value: slot_id.to_string(),
                mono: true,
            });
            UiNode::VStack {
                gap: Spacing::Sm,
                children,
            }
        };

        let effects = match event {
            Some(UiEvent::Click { id }) => vec![HostEffect::Notify {
                message: format!("插件 {} 已触发动作 {}", self.manifest.name, id),
                is_error: false,
            }],
            _ => Vec::new(),
        };

        Ok(UiResponse {
            tree: Some(tree),
            effects,
        })
    }
}

/// Phase 3 WASM Component ABI 预检器（校验 `\0asm` 魔数头与 `wit_world` 声明）。
pub struct WasmAbiValidator;

impl WasmAbiValidator {
    pub fn validate_component_bytes(
        bytes: &[u8],
        wit_world: Option<&str>,
    ) -> Result<(), PluginError> {
        if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
            return Err(PluginError::RuntimeFault(
                "无效的 WASM 二进制文件头（缺少 \\0asm 魔数）".into(),
            ));
        }
        if let Some(world) = wit_world.map(str::trim).filter(|s| !s.is_empty())
            && !crate::SUPPORTED_WIT_WORLDS.contains(&world)
        {
            return Err(PluginError::Incompatible(format!(
                "不受支持的 wit_world: {world}"
            )));
        }
        Ok(())
    }
}

/// 当插件渲染超时或发生异常时生成的 Slot 降级 UI 树（含「重试 / 禁用插件」动作按钮）。
pub fn build_fault_fallback_node(plugin_id: &str, reason: &str) -> UiNode {
    UiNode::VStack {
        gap: Spacing::Sm,
        children: vec![
            UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Center,
                children: vec![
                    UiNode::Badge {
                        label: "插件异常已熔断".into(),
                        tone: SemanticTone::Danger,
                    },
                    UiNode::Text {
                        value: plugin_id.to_string(),
                        style: TextStyle::MonoCaption,
                        tone: Tone::Muted,
                    },
                ],
            },
            UiNode::Text {
                value: reason.to_string(),
                style: TextStyle::Body,
                tone: Tone::Secondary,
            },
            UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Center,
                children: vec![
                    UiNode::Button {
                        id: format!("__retry:{plugin_id}"),
                        label: "重试".into(),
                        variant: ButtonVariant::Secondary,
                        disabled: false,
                    },
                    UiNode::Button {
                        id: format!("__disable:{plugin_id}"),
                        label: "禁用插件".into(),
                        variant: ButtonVariant::Danger,
                        disabled: false,
                    },
                ],
            },
        ],
    }
}

/// UI 渲染结果（区分正常返回与 2000ms 熔断降级）。
#[derive(Debug, Clone, PartialEq)]
pub enum UiRenderOutcome {
    Ok {
        response: UiResponse,
        elapsed_ms: u64,
    },
    Faulted {
        fallback: UiNode,
        reason: String,
        elapsed_ms: u64,
    },
}

impl UiRenderOutcome {
    /// 是否属于「插件正在执行后台任务导致短暂 UI 超时」的可自动恢复降级（非致命崩溃）。
    pub fn is_transient_busy(&self) -> bool {
        matches!(self, Self::Faulted { reason, .. } if reason.contains(TRANSIENT_BG_BUSY_MARKER))
    }
}

struct RegisteredExecutor {
    permissions: Vec<PluginPermission>,
    executor: Arc<dyn PluginExecutor>,
}

/// 插件沙箱工作线程运行时：执行 2000ms UI 渲染熔断、30s 后台任务超时与权限边界检查。
pub struct PluginRuntime {
    ui_timeout: Duration,
    background_timeout: Duration,
    executors: BTreeMap<String, RegisteredExecutor>,
    faulted_plugins: BTreeMap<String, String>,
}

impl Default for PluginRuntime {
    fn default() -> Self {
        Self::new(DEFAULT_UI_RENDER_TIMEOUT, DEFAULT_BACKGROUND_TIMEOUT)
    }
}

impl PluginRuntime {
    pub fn new(ui_timeout: Duration, background_timeout: Duration) -> Self {
        Self {
            ui_timeout,
            background_timeout,
            executors: BTreeMap::new(),
            faulted_plugins: BTreeMap::new(),
        }
    }

    pub fn register(
        &mut self,
        plugin_id: impl Into<String>,
        permissions: Vec<PluginPermission>,
        executor: Arc<dyn PluginExecutor>,
    ) {
        let id = plugin_id.into();
        self.faulted_plugins.remove(&id);
        if let Some(prev) = self.executors.insert(
            id,
            RegisteredExecutor {
                permissions,
                executor,
            },
        ) {
            // 覆盖注册时显式停止旧执行器，避免在途线程持有 Arc 导致子进程滞留。
            prev.executor.shutdown();
        }
    }

    pub fn unregister(&mut self, plugin_id: &str) {
        if let Some(removed) = self.executors.remove(plugin_id) {
            removed.executor.shutdown();
        }
        self.faulted_plugins.remove(plugin_id);
    }

    /// 停止全部已注册执行器并清空注册表（安装/更新覆盖前释放插件进程与目录占用）。
    pub fn shutdown_all(&mut self) {
        let executors = std::mem::take(&mut self.executors);
        for (_, entry) in executors {
            entry.executor.shutdown();
        }
        self.faulted_plugins.clear();
    }

    /// 记录异步渲染票据返回的熔断原因，供后续渲染直接走降级卡；
    /// 若属于后台任务期间短暂繁忙超时且执行器允许保活，则不永久锁死为故障态。
    pub fn note_render_fault(&mut self, plugin_id: &str, reason: &str) {
        let is_transient = reason.contains(TRANSIENT_BG_BUSY_MARKER)
            && self
                .executors
                .get(plugin_id)
                .is_some_and(|e| !e.executor.kill_on_ui_timeout());
        if !is_transient {
            self.faulted_plugins
                .insert(plugin_id.to_string(), reason.to_string());
        }
    }

    /// 根据异步渲染结果统一更新插件熔断状态：`Ok` 自动清故障，短暂后台繁忙不锁死，致命错误记入熔断表。
    pub fn note_render_outcome(&mut self, plugin_id: &str, outcome: &UiRenderOutcome) {
        match outcome {
            UiRenderOutcome::Ok { .. } => {
                self.faulted_plugins.remove(plugin_id);
            }
            UiRenderOutcome::Faulted { reason, .. } => {
                if !outcome.is_transient_busy() {
                    self.note_render_fault(plugin_id, reason);
                }
            }
        }
    }

    pub fn clear_fault(&mut self, plugin_id: &str) {
        self.faulted_plugins.remove(plugin_id);
    }

    /// 恢复已熔断插件：清除熔断记录，若当前无活跃后台任务则重启底层进程（不永久释放句柄）以便下次冷启动重建。
    pub fn recover_plugin(&mut self, plugin_id: &str) {
        self.faulted_plugins.remove(plugin_id);
        if !has_active_background_job(plugin_id)
            && let Some(entry) = self.executors.get(plugin_id)
        {
            entry.executor.reset_process();
        }
    }

    pub fn is_faulted(&self, plugin_id: &str) -> bool {
        self.faulted_plugins.contains_key(plugin_id)
    }

    pub fn has_active_background_job(&self, plugin_id: &str) -> bool {
        has_active_background_job(plugin_id)
    }

    pub fn faulted_reason(&self, plugin_id: &str) -> Option<&str> {
        self.faulted_plugins.get(plugin_id).map(String::as_str)
    }

    fn render_timeout_for(&self, executor: &Arc<dyn PluginExecutor>) -> Duration {
        if executor.is_cold_start() {
            executor
                .background_timeout()
                .unwrap_or(self.background_timeout)
        } else {
            self.ui_timeout
        }
    }

    /// 在独立工作线程中渲染指定插件 Slot，超时（默认 2000ms）自动熔断并置入 `faulted_plugins`。
    pub fn render_slot(
        &mut self,
        plugin_id: &str,
        slot_id: &str,
        ctx: UiContextSnapshot,
        event: Option<UiEvent>,
    ) -> UiRenderOutcome {
        if let Some(prev_reason) = self.faulted_plugins.get(plugin_id) {
            return UiRenderOutcome::Faulted {
                fallback: build_fault_fallback_node(plugin_id, prev_reason),
                reason: prev_reason.clone(),
                elapsed_ms: 0,
            };
        }

        let Some(entry) = self.executors.get(plugin_id) else {
            let reason = format!("插件 '{plugin_id}' 未注册执行器");
            return UiRenderOutcome::Faulted {
                fallback: build_fault_fallback_node(plugin_id, &reason),
                reason,
                elapsed_ms: 0,
            };
        };

        let executor = Arc::clone(&entry.executor);
        let timeout_executor = Arc::clone(&entry.executor);
        let ui_timeout = self.render_timeout_for(&entry.executor);
        let permissions = entry.permissions.clone();
        let slot = slot_id.to_string();
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();

        std::thread::spawn(move || {
            let res = executor.render_slot(&slot, &ctx, event.as_ref());
            let _ = tx.send(res);
        });

        match rx.recv_timeout(ui_timeout) {
            Ok(Ok(response)) => {
                let elapsed_ms = start.elapsed().as_millis() as u64;
                if let Err(err) =
                    PermissionGuard::validate_effects(plugin_id, &permissions, &response.effects)
                {
                    let reason = err.to_string();
                    self.faulted_plugins
                        .insert(plugin_id.to_string(), reason.clone());
                    return UiRenderOutcome::Faulted {
                        fallback: build_fault_fallback_node(plugin_id, &reason),
                        reason,
                        elapsed_ms,
                    };
                }
                UiRenderOutcome::Ok {
                    response,
                    elapsed_ms,
                }
            }
            Ok(Err(err)) => {
                let elapsed_ms = start.elapsed().as_millis() as u64;
                let reason = err.to_string();
                self.faulted_plugins
                    .insert(plugin_id.to_string(), reason.clone());
                UiRenderOutcome::Faulted {
                    fallback: build_fault_fallback_node(plugin_id, &reason),
                    reason,
                    elapsed_ms,
                }
            }
            Err(_) => {
                let elapsed_ms = start.elapsed().as_millis() as u64;
                let kill_on_timeout = timeout_executor.kill_on_ui_timeout();
                let busy_background = !kill_on_timeout && has_active_background_job(plugin_id);
                if kill_on_timeout {
                    // 仅对允许超时终止的执行器执行 shutdown，绝不误杀共享/后台进程。
                    timeout_executor.shutdown();
                }
                let reason = if busy_background {
                    format!(
                        "{TRANSIENT_BG_BUSY_MARKER}（{}ms，任务完成后自动恢复）",
                        ui_timeout.as_millis()
                    )
                } else {
                    format!(
                        "插件 UI 渲染超过 {}ms 超时阈值已熔断",
                        ui_timeout.as_millis()
                    )
                };
                tracing::warn!(plugin_id, elapsed_ms, busy_background, "{reason}");
                if !busy_background {
                    self.faulted_plugins
                        .insert(plugin_id.to_string(), reason.clone());
                }
                UiRenderOutcome::Faulted {
                    fallback: build_fault_fallback_node(plugin_id, &reason),
                    reason,
                    elapsed_ms,
                }
            }
        }
    }

    /// 启动一次异步 UI 渲染：插件执行器在独立线程运行，主线程通过 [`RenderTicket::poll`]
    /// 非阻塞取结果，绝不冻结渲染帧。
    pub fn start_render_slot(
        &self,
        plugin_id: &str,
        slot_id: &str,
        ctx: UiContextSnapshot,
        event: Option<UiEvent>,
    ) -> RenderTicket {
        if let Some(prev_reason) = self.faulted_plugins.get(plugin_id) {
            return RenderTicket::immediate_fault(plugin_id, prev_reason.clone(), self.ui_timeout);
        }
        let Some(entry) = self.executors.get(plugin_id) else {
            let reason = format!("插件 '{plugin_id}' 未注册执行器");
            return RenderTicket::immediate_fault(plugin_id, reason, self.ui_timeout);
        };
        let timeout = self.render_timeout_for(&entry.executor);
        let executor = Arc::clone(&entry.executor);
        let permissions = entry.permissions.clone();
        let slot = slot_id.to_string();
        let (tx, rx) = mpsc::channel();
        let worker = Arc::clone(&executor);
        let spawn_res = std::thread::Builder::new()
            .name(format!("plugin-ui-{plugin_id}"))
            .spawn(move || {
                let res = worker.render_slot(&slot, &ctx, event.as_ref());
                let _ = tx.send(res);
            });
        match spawn_res {
            Ok(_) => RenderTicket {
                plugin_id: plugin_id.to_string(),
                permissions,
                executor: Some(executor),
                timeout,
                start: Instant::now(),
                rx: Some(rx),
                immediate: None,
                finished: false,
            },
            Err(err) => {
                let reason = format!("启动插件 UI 渲染线程失败: {err}");
                RenderTicket::immediate_fault(plugin_id, reason, timeout)
            }
        }
    }

    /// 启动后台插件任务并立即返回票据：执行在独立线程进行，调用方通过 [`BackgroundJobTicket::poll`]
    /// 非阻塞轮询，绝不阻塞 UI/GPUI 主线程。
    pub fn start_background_job(
        &self,
        plugin_id: &str,
        job_id: &str,
        ctx: UiContextSnapshot,
    ) -> Result<BackgroundJobTicket, PluginError> {
        let entry = self
            .executors
            .get(plugin_id)
            .ok_or_else(|| PluginError::PluginNotFound(plugin_id.to_string()))?;

        let executor = Arc::clone(&entry.executor);
        let permissions = entry.permissions.clone();
        let timeout = entry
            .executor
            .background_timeout()
            .unwrap_or(self.background_timeout);
        let job = job_id.to_string();
        let (tx, rx) = mpsc::channel();
        let worker = Arc::clone(&executor);
        let (heartbeat_id, last_activity_ms) = register_job_heartbeat(plugin_id, job_id);

        if let Err(err) = std::thread::Builder::new()
            .name(format!("plugin-bg-{plugin_id}"))
            .spawn(move || {
                let res = worker.run_background(&job, &ctx);
                let _ = tx.send(res);
            })
        {
            unregister_job_heartbeat(heartbeat_id);
            return Err(PluginError::RuntimeFault(format!(
                "启动插件后台任务线程失败: {err}"
            )));
        }

        Ok(BackgroundJobTicket {
            plugin_id: plugin_id.to_string(),
            job_id: job_id.to_string(),
            permissions,
            executor,
            timeout,
            heartbeat_id,
            last_activity_ms,
            rx: Some(rx),
            finished: false,
            cancelled: false,
        })
    }

    /// 同步执行后台插件任务（遵循执行器声明的超时，默认 30s）并校验返回的副作用权限；
    /// 仅保留给非 UI 调用方与测试，UI 必须使用 [`Self::start_background_job`]。
    pub fn run_background_job(
        &self,
        plugin_id: &str,
        job_id: &str,
        ctx: UiContextSnapshot,
    ) -> Result<Vec<HostEffect>, PluginError> {
        let mut ticket = self.start_background_job(plugin_id, job_id, ctx)?;
        ticket.wait()
    }

    /// 异步非阻塞拉取动作动态展示覆盖（`ui.action_presentations`）；不触发插件故障熔断。
    pub fn start_action_presentations(
        &self,
        plugin_id: &str,
        action_ids: Vec<String>,
        ctx: UiContextSnapshot,
    ) -> ActionPresentationsTicket {
        if action_ids.is_empty() || self.faulted_plugins.contains_key(plugin_id) {
            return ActionPresentationsTicket::immediate_ok(Vec::new());
        }
        let Some(entry) = self.executors.get(plugin_id) else {
            return ActionPresentationsTicket::immediate_ok(Vec::new());
        };
        let timeout = self.render_timeout_for(&entry.executor);
        let executor = Arc::clone(&entry.executor);
        let (tx, rx) = mpsc::channel();
        let pid = plugin_id.to_string();
        match std::thread::Builder::new()
            .name(format!("plugin-act-pres-{pid}"))
            .spawn(move || {
                let res = executor.fetch_action_presentations(&action_ids, &ctx);
                let _ = tx.send(res);
            }) {
            Ok(_) => ActionPresentationsTicket {
                timeout,
                start: Instant::now(),
                rx: Some(rx),
                immediate: None,
                finished: false,
            },
            Err(err) => {
                tracing::debug!(plugin = %pid, "启动动态动作拉取线程失败: {err}");
                ActionPresentationsTicket::immediate_ok(Vec::new())
            }
        }
    }
}

/// 异步动作展示拉取票据：主线程非阻塞轮询，不触发 UI 故障熔断。
pub struct ActionPresentationsTicket {
    timeout: Duration,
    start: Instant,
    rx: Option<mpsc::Receiver<Result<Vec<ActionPresentation>, PluginError>>>,
    immediate: Option<Result<Vec<ActionPresentation>, String>>,
    finished: bool,
}

impl ActionPresentationsTicket {
    fn immediate_ok(list: Vec<ActionPresentation>) -> Self {
        Self {
            timeout: DEFAULT_UI_RENDER_TIMEOUT,
            start: Instant::now(),
            rx: None,
            immediate: Some(Ok(list)),
            finished: false,
        }
    }

    pub fn poll(&mut self) -> Option<Result<Vec<ActionPresentation>, String>> {
        if self.finished {
            return None;
        }
        if let Some(imm) = self.immediate.take() {
            self.finished = true;
            return Some(imm);
        }
        let recv = self.rx.as_ref().map(|rx| rx.try_recv());
        match recv {
            Some(Ok(Ok(list))) => {
                self.finished = true;
                Some(Ok(list))
            }
            Some(Ok(Err(err))) => {
                self.finished = true;
                Some(Err(err.to_string()))
            }
            Some(Err(mpsc::TryRecvError::Empty)) => {
                if self.start.elapsed() >= self.timeout {
                    self.finished = true;
                    Some(Err("ui.action_presentations 超时".to_string()))
                } else {
                    None
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.finished = true;
                Some(Err("ui.action_presentations 线程断开".to_string()))
            }
            None => {
                self.finished = true;
                None
            }
        }
    }
}

/// 异步 UI 渲染票据：后台线程执行 `PluginExecutor::render_slot`，调用方非阻塞轮询结果。
pub struct RenderTicket {
    plugin_id: String,
    permissions: Vec<PluginPermission>,
    executor: Option<Arc<dyn PluginExecutor>>,
    timeout: Duration,
    start: Instant,
    rx: Option<mpsc::Receiver<Result<UiResponse, PluginError>>>,
    immediate: Option<UiRenderOutcome>,
    finished: bool,
}

impl RenderTicket {
    fn immediate_fault(plugin_id: &str, reason: String, timeout: Duration) -> Self {
        Self {
            plugin_id: plugin_id.to_string(),
            permissions: Vec::new(),
            executor: None,
            timeout,
            start: Instant::now(),
            rx: None,
            immediate: Some(UiRenderOutcome::Faulted {
                fallback: build_fault_fallback_node(plugin_id, &reason),
                reason,
                elapsed_ms: 0,
            }),
            finished: false,
        }
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// 非阻塞轮询：`None` 表示仍在渲染，`Some` 为最终结果（含超时/权限熔断）。
    pub fn poll(&mut self) -> Option<UiRenderOutcome> {
        if self.finished {
            return None;
        }
        if let Some(outcome) = self.immediate.take() {
            self.finished = true;
            return Some(outcome);
        }
        let recv = self.rx.as_ref().map(|rx| rx.try_recv());
        match recv {
            Some(Ok(res)) => {
                self.finished = true;
                let elapsed_ms = self.start.elapsed().as_millis() as u64;
                Some(self.finish_result(res, elapsed_ms))
            }
            Some(Err(mpsc::TryRecvError::Empty)) => {
                if self.start.elapsed() >= self.timeout {
                    let kill_on_timeout = self
                        .executor
                        .as_ref()
                        .is_none_or(|executor| executor.kill_on_ui_timeout());
                    let busy_background =
                        !kill_on_timeout && has_active_background_job(&self.plugin_id);
                    if let Some(executor) = self.executor.as_ref()
                        && executor.kill_on_ui_timeout()
                    {
                        executor.shutdown();
                    }
                    self.finished = true;
                    let elapsed_ms = self.start.elapsed().as_millis() as u64;
                    let reason = if busy_background {
                        format!(
                            "{TRANSIENT_BG_BUSY_MARKER}（{}ms，任务完成后自动恢复）",
                            self.timeout.as_millis()
                        )
                    } else {
                        format!(
                            "插件 UI 渲染超过 {}ms 超时阈值已熔断",
                            self.timeout.as_millis()
                        )
                    };
                    tracing::warn!(
                        plugin_id = %self.plugin_id,
                        elapsed_ms,
                        busy_background,
                        "{reason}"
                    );
                    Some(UiRenderOutcome::Faulted {
                        fallback: build_fault_fallback_node(&self.plugin_id, &reason),
                        reason,
                        elapsed_ms,
                    })
                } else {
                    None
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.finished = true;
                let elapsed_ms = self.start.elapsed().as_millis() as u64;
                let reason = format!("插件 '{}' UI 渲染线程异常退出", self.plugin_id);
                Some(UiRenderOutcome::Faulted {
                    fallback: build_fault_fallback_node(&self.plugin_id, &reason),
                    reason,
                    elapsed_ms,
                })
            }
            None => {
                self.finished = true;
                None
            }
        }
    }

    /// 取消本次渲染票据；遵循 `executor.kill_on_ui_timeout()`，绝不误杀共享进程执行器。
    /// 之后 `poll` 返回 `None`。
    pub fn cancel(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(executor) = self.executor.as_ref()
            && executor.kill_on_ui_timeout()
        {
            executor.shutdown();
        }
    }

    fn finish_result(
        &self,
        res: Result<UiResponse, PluginError>,
        elapsed_ms: u64,
    ) -> UiRenderOutcome {
        match res {
            Ok(response) => {
                if let Err(err) = PermissionGuard::validate_effects(
                    &self.plugin_id,
                    &self.permissions,
                    &response.effects,
                ) {
                    let reason = err.to_string();
                    return UiRenderOutcome::Faulted {
                        fallback: build_fault_fallback_node(&self.plugin_id, &reason),
                        reason,
                        elapsed_ms,
                    };
                }
                UiRenderOutcome::Ok {
                    response,
                    elapsed_ms,
                }
            }
            Err(err) => {
                let reason = err.to_string();
                UiRenderOutcome::Faulted {
                    fallback: build_fault_fallback_node(&self.plugin_id, &reason),
                    reason,
                    elapsed_ms,
                }
            }
        }
    }
}

/// 后台任务票据：主线程/异步任务通过 `poll()` 非阻塞轮询任务完成状态。
/// 插件持续上报 `host.task.progress` 时会自动续期心跳，防止长任务被误判超时。
pub struct BackgroundJobTicket {
    plugin_id: String,
    job_id: String,
    permissions: Vec<PluginPermission>,
    executor: Arc<dyn PluginExecutor>,
    timeout: Duration,
    heartbeat_id: u64,
    last_activity_ms: Arc<AtomicU64>,
    rx: Option<mpsc::Receiver<Result<Vec<HostEffect>, PluginError>>>,
    finished: bool,
    cancelled: bool,
}

impl Drop for BackgroundJobTicket {
    fn drop(&mut self) {
        unregister_job_heartbeat(self.heartbeat_id);
    }
}

impl BackgroundJobTicket {
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// 手动续期任务心跳（`host.task.progress` 也会自动调用）。
    pub fn renew_heartbeat(&self) {
        self.last_activity_ms
            .store(monotonic_now_ms(), Ordering::Release);
    }

    fn inactive_elapsed(&self) -> Duration {
        let last = self.last_activity_ms.load(Ordering::Acquire);
        Duration::from_millis(monotonic_now_ms().saturating_sub(last))
    }

    fn mark_finished(&mut self) {
        self.finished = true;
        unregister_job_heartbeat(self.heartbeat_id);
    }

    /// 非阻塞轮询：`None` 表示任务仍在执行，`Some` 为最终结果。
    /// 无心跳超期时会主动 `shutdown` 执行器并返回 `RuntimeTimeout`；完成时校验副作用权限。
    pub fn poll(&mut self) -> Option<Result<Vec<HostEffect>, PluginError>> {
        if self.finished {
            return None;
        }
        if self.cancelled {
            self.mark_finished();
            return Some(Err(PluginError::Cancelled));
        }
        let recv = self.rx.as_ref().map(|rx| rx.try_recv());
        match recv {
            Some(Ok(res)) => {
                self.mark_finished();
                Some(self.finish_result(res))
            }
            Some(Err(mpsc::TryRecvError::Empty)) => {
                if self.inactive_elapsed() >= self.timeout {
                    self.executor.reset_process();
                    self.mark_finished();
                    Some(Err(PluginError::RuntimeTimeout {
                        plugin_id: self.plugin_id.clone(),
                        timeout_ms: self.timeout.as_millis() as u64,
                    }))
                } else {
                    None
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.mark_finished();
                Some(Err(PluginError::RuntimeFault(format!(
                    "插件 '{}' 后台任务线程异常退出",
                    self.plugin_id
                ))))
            }
            None => {
                self.mark_finished();
                None
            }
        }
    }

    /// 请求取消任务并重置底层进程；下一次 `poll` 返回 `Cancelled`，且插件后续仍可冷启动恢复。
    pub fn cancel(&mut self) {
        if self.finished || self.cancelled {
            return;
        }
        self.cancelled = true;
        unregister_job_heartbeat(self.heartbeat_id);
        // 重置底层进程以终止滞留任务，但不永久释放共享句柄。
        self.executor.reset_process();
    }

    /// 阻塞等待任务结果（仅用于 `run_background_job` 旧同步入口）；期间响应 `host.task.progress` 心跳续期。
    pub fn wait(&mut self) -> Result<Vec<HostEffect>, PluginError> {
        if self.finished {
            return Err(PluginError::Cancelled);
        }
        if self.cancelled {
            self.mark_finished();
            return Err(PluginError::Cancelled);
        }
        loop {
            let remaining = self.timeout.saturating_sub(self.inactive_elapsed());
            if remaining.is_zero() {
                self.executor.reset_process();
                self.mark_finished();
                return Err(PluginError::RuntimeTimeout {
                    plugin_id: self.plugin_id.clone(),
                    timeout_ms: self.timeout.as_millis() as u64,
                });
            }
            let Some(rx) = self.rx.as_ref() else {
                self.mark_finished();
                return Err(PluginError::Cancelled);
            };
            match rx.recv_timeout(remaining) {
                Ok(res) => {
                    self.mark_finished();
                    return self.finish_result(res);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // 若等待期间收到 host.task.progress 心跳续期，继续等待剩余窗口。
                    if self.inactive_elapsed() >= self.timeout {
                        self.executor.reset_process();
                        self.mark_finished();
                        return Err(PluginError::RuntimeTimeout {
                            plugin_id: self.plugin_id.clone(),
                            timeout_ms: self.timeout.as_millis() as u64,
                        });
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.mark_finished();
                    return Err(PluginError::RuntimeFault(format!(
                        "插件 '{}' 后台任务线程异常退出",
                        self.plugin_id
                    )));
                }
            }
        }
    }

    fn finish_result(
        &self,
        res: Result<Vec<HostEffect>, PluginError>,
    ) -> Result<Vec<HostEffect>, PluginError> {
        match res {
            Ok(effects) => {
                PermissionGuard::validate_effects(&self.plugin_id, &self.permissions, &effects)?;
                Ok(effects)
            }
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    struct SlowExecutor {
        sleep: Duration,
    }

    impl PluginExecutor for SlowExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            thread::sleep(self.sleep);
            Ok(UiResponse::default())
        }
    }

    struct UnauthorizedWriterExecutor;

    impl PluginExecutor for UnauthorizedWriterExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            Ok(UiResponse {
                tree: Some(UiNode::Divider),
                effects: vec![HostEffect::SetMarks {
                    rel_paths: vec!["a.jpg".into()],
                    rating: Some(5),
                    flag: None,
                    color_label: None,
                }],
            })
        }
    }

    #[test]
    fn test_2000ms_ui_render_circuit_breaker_and_recovery() {
        assert_eq!(DEFAULT_UI_RENDER_TIMEOUT, Duration::from_millis(2000));
        let mut rt = PluginRuntime::new(Duration::from_millis(120), DEFAULT_BACKGROUND_TIMEOUT);
        rt.register(
            "pitta.slow.ui",
            vec![PluginPermission::UiPanel],
            Arc::new(SlowExecutor {
                sleep: Duration::from_millis(200),
            }),
        );

        let outcome = rt.render_slot(
            "pitta.slow.ui",
            "right_panel",
            UiContextSnapshot::default(),
            Some(UiEvent::Mount),
        );
        match outcome {
            UiRenderOutcome::Faulted {
                fallback, reason, ..
            } => {
                assert!(reason.contains("120ms"));
                match fallback {
                    UiNode::VStack { children, .. } => assert_eq!(children.len(), 3),
                    _ => panic!("expected VStack fallback"),
                }
            }
            UiRenderOutcome::Ok { .. } => panic!("expected timeout circuit breaker"),
        }
        assert!(rt.faulted_reason("pitta.slow.ui").is_some());

        // 替换正常执行器后恢复
        rt.register(
            "pitta.slow.ui",
            vec![PluginPermission::UiPanel],
            Arc::new(SlowExecutor {
                sleep: Duration::from_millis(5),
            }),
        );
        let recovered = rt.render_slot(
            "pitta.slow.ui",
            "right_panel",
            UiContextSnapshot::default(),
            None,
        );
        assert!(matches!(recovered, UiRenderOutcome::Ok { .. }));
    }

    #[test]
    fn test_runtime_blocks_unauthorized_host_effect_and_validates_wasm_header() {
        let mut rt = PluginRuntime::default();
        rt.register(
            "pitta.unauth.plugin",
            vec![PluginPermission::UiPanel],
            Arc::new(UnauthorizedWriterExecutor),
        );

        let outcome = rt.render_slot(
            "pitta.unauth.plugin",
            "slot",
            UiContextSnapshot::default(),
            None,
        );
        assert!(matches!(outcome, UiRenderOutcome::Faulted { .. }));

        assert!(
            WasmAbiValidator::validate_component_bytes(
                b"\0asm\x01\0\0\0",
                Some("pitta:plugin@0.1.0")
            )
            .is_ok()
        );
        assert!(WasmAbiValidator::validate_component_bytes(b"not-wasm", None).is_err());
        assert!(
            WasmAbiValidator::validate_component_bytes(
                b"\0asm\x01\0\0\0",
                Some("pitta:plugin@9.0.0")
            )
            .is_err()
        );
    }

    struct ShutdownRecordingExecutor {
        sleep: Duration,
        shutdown_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl PluginExecutor for ShutdownRecordingExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            thread::sleep(self.sleep);
            Ok(UiResponse::default())
        }

        fn shutdown(&self) {
            self.shutdown_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn test_ui_render_timeout_calls_executor_shutdown() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), DEFAULT_BACKGROUND_TIMEOUT);
        rt.register(
            "pitta.slow.shutdown",
            vec![PluginPermission::UiPanel],
            Arc::new(ShutdownRecordingExecutor {
                sleep: Duration::from_millis(200),
                shutdown_calls: Arc::clone(&calls),
            }),
        );
        let outcome = rt.render_slot(
            "pitta.slow.shutdown",
            "right_panel",
            UiContextSnapshot::default(),
            None,
        );
        assert!(matches!(outcome, UiRenderOutcome::Faulted { .. }));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn test_register_overwrite_and_unregister_call_old_executor_shutdown() {
        let first_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let second_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::default();
        rt.register(
            "pitta.replace",
            vec![PluginPermission::UiPanel],
            Arc::new(ShutdownRecordingExecutor {
                sleep: Duration::from_millis(0),
                shutdown_calls: Arc::clone(&first_calls),
            }),
        );
        // 覆盖注册必须停止旧执行器，避免旧插件进程滞留
        rt.register(
            "pitta.replace",
            vec![PluginPermission::UiPanel],
            Arc::new(ShutdownRecordingExecutor {
                sleep: Duration::from_millis(0),
                shutdown_calls: Arc::clone(&second_calls),
            }),
        );
        assert_eq!(first_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(second_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        rt.unregister("pitta.replace");
        assert_eq!(second_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    struct BackgroundRecordingExecutor {
        sleep: Duration,
        effects: Vec<HostEffect>,
        shutdown_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl PluginExecutor for BackgroundRecordingExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            Ok(UiResponse::default())
        }

        fn run_background(
            &self,
            _job_id: &str,
            _ctx: &UiContextSnapshot,
        ) -> Result<Vec<HostEffect>, PluginError> {
            thread::sleep(self.sleep);
            Ok(self.effects.clone())
        }

        fn shutdown(&self) {
            self.shutdown_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn test_background_ticket_is_non_blocking_and_validates_permissions() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), Duration::from_millis(500));
        rt.register(
            "pitta.bg",
            vec![PluginPermission::UiPanel],
            Arc::new(BackgroundRecordingExecutor {
                sleep: Duration::from_millis(60),
                effects: vec![HostEffect::Notify {
                    message: "done".into(),
                    is_error: false,
                }],
                shutdown_calls: Arc::clone(&calls),
            }),
        );
        let mut ticket = rt
            .start_background_job("pitta.bg", "job", UiContextSnapshot::default())
            .unwrap();
        // 启动后立即轮询不得阻塞主线程
        assert!(ticket.poll().is_none());
        let started = Instant::now();
        let effects = loop {
            if let Some(res) = ticket.poll() {
                break res.unwrap();
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(effects.len(), 1);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn test_background_ticket_timeout_and_cancel_shutdown_executor() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), Duration::from_millis(50));
        rt.register(
            "pitta.bg.slow",
            vec![PluginPermission::UiPanel],
            Arc::new(BackgroundRecordingExecutor {
                sleep: Duration::from_millis(200),
                effects: Vec::new(),
                shutdown_calls: Arc::clone(&calls),
            }),
        );
        let mut ticket = rt
            .start_background_job("pitta.bg.slow", "job", UiContextSnapshot::default())
            .unwrap();
        let res = loop {
            if let Some(res) = ticket.poll() {
                break res;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(res, Err(PluginError::RuntimeTimeout { .. })));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        let cancel_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        rt.register(
            "pitta.bg.slow",
            vec![PluginPermission::UiPanel],
            Arc::new(BackgroundRecordingExecutor {
                sleep: Duration::from_millis(200),
                effects: Vec::new(),
                shutdown_calls: Arc::clone(&cancel_calls),
            }),
        );
        let mut ticket = rt
            .start_background_job("pitta.bg.slow", "job2", UiContextSnapshot::default())
            .unwrap();
        ticket.cancel();
        assert!(matches!(ticket.poll(), Some(Err(PluginError::Cancelled))));
        assert_eq!(cancel_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn test_render_ticket_polls_without_blocking_and_times_out() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), DEFAULT_BACKGROUND_TIMEOUT);
        rt.register(
            "pitta.slow.ticket",
            vec![PluginPermission::UiPanel],
            Arc::new(ShutdownRecordingExecutor {
                sleep: Duration::from_millis(200),
                shutdown_calls: Arc::clone(&calls),
            }),
        );
        let mut ticket = rt.start_render_slot(
            "pitta.slow.ticket",
            "right_panel",
            UiContextSnapshot::default(),
            Some(UiEvent::Mount),
        );
        let started = Instant::now();
        assert!(ticket.poll().is_none());
        assert!(started.elapsed() < Duration::from_millis(50));
        let outcome = loop {
            if let Some(outcome) = ticket.poll() {
                break outcome;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(outcome, UiRenderOutcome::Faulted { .. }));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    struct ColdStartExecutor {
        sleep: Duration,
        cold: Arc<std::sync::atomic::AtomicBool>,
        background_timeout: Option<Duration>,
    }

    impl PluginExecutor for ColdStartExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            thread::sleep(self.sleep);
            Ok(UiResponse::default())
        }

        fn background_timeout(&self) -> Option<Duration> {
            self.background_timeout
        }

        fn is_cold_start(&self) -> bool {
            self.cold.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[test]
    fn test_cold_start_skips_ui_render_breaker_then_warm_enforces_it() {
        let cold = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), Duration::from_millis(50));
        rt.register(
            "pitta.cold",
            vec![PluginPermission::UiPanel],
            Arc::new(ColdStartExecutor {
                sleep: Duration::from_millis(150),
                cold: Arc::clone(&cold),
                background_timeout: Some(Duration::from_millis(500)),
            }),
        );
        // 冷启动阶段使用执行器超时（500ms），不触发 50ms(相当于 200ms) UI 熔断
        let outcome = rt.render_slot(
            "pitta.cold",
            "right_panel",
            UiContextSnapshot::default(),
            Some(UiEvent::Mount),
        );
        assert!(matches!(outcome, UiRenderOutcome::Ok { .. }));
        assert!(rt.faulted_reason("pitta.cold").is_none());

        // 预热后按 UI 渲染超时熔断
        cold.store(false, std::sync::atomic::Ordering::SeqCst);
        let outcome = rt.render_slot(
            "pitta.cold",
            "right_panel",
            UiContextSnapshot::default(),
            None,
        );
        assert!(matches!(outcome, UiRenderOutcome::Faulted { .. }));

        // 异步票据同样遵守冷启动宽限
        let cold_async = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), Duration::from_millis(50));
        rt.register(
            "pitta.cold.ticket",
            vec![PluginPermission::UiPanel],
            Arc::new(ColdStartExecutor {
                sleep: Duration::from_millis(150),
                cold: cold_async,
                background_timeout: Some(Duration::from_millis(500)),
            }),
        );
        let mut ticket = rt.start_render_slot(
            "pitta.cold.ticket",
            "right_panel",
            UiContextSnapshot::default(),
            None,
        );
        let outcome = loop {
            if let Some(outcome) = ticket.poll() {
                break outcome;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(outcome, UiRenderOutcome::Ok { .. }));
    }

    struct TimedBackgroundExecutor {
        sleep: Duration,
        timeout: Option<Duration>,
        shutdown_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl PluginExecutor for TimedBackgroundExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            Ok(UiResponse::default())
        }

        fn run_background(
            &self,
            _job_id: &str,
            _ctx: &UiContextSnapshot,
        ) -> Result<Vec<HostEffect>, PluginError> {
            thread::sleep(self.sleep);
            Ok(Vec::new())
        }

        fn background_timeout(&self) -> Option<Duration> {
            self.timeout
        }

        fn shutdown(&self) {
            self.shutdown_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn test_background_job_respects_executor_timeout_override() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::new(Duration::from_millis(50), Duration::from_millis(5000));
        rt.register(
            "pitta.bg.timed",
            vec![PluginPermission::UiPanel],
            Arc::new(TimedBackgroundExecutor {
                sleep: Duration::from_millis(200),
                timeout: Some(Duration::from_millis(40)),
                shutdown_calls: Arc::clone(&calls),
            }),
        );
        let mut ticket = rt
            .start_background_job("pitta.bg.timed", "job", UiContextSnapshot::default())
            .unwrap();
        let res = loop {
            if let Some(res) = ticket.poll() {
                break res;
            }
            thread::sleep(Duration::from_millis(5));
        };
        match res {
            Err(PluginError::RuntimeTimeout { timeout_ms, .. }) => assert_eq!(timeout_ms, 40),
            other => panic!("期望执行器声明的 40ms 超时，实际: {other:?}"),
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 运行时默认超时更短时，执行器声明的更长超时优先
        let mut rt = PluginRuntime::new(Duration::from_millis(50), Duration::from_millis(40));
        rt.register(
            "pitta.bg.longer",
            vec![PluginPermission::UiPanel],
            Arc::new(TimedBackgroundExecutor {
                sleep: Duration::from_millis(120),
                timeout: Some(Duration::from_millis(1000)),
                shutdown_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }),
        );
        let effects = rt
            .run_background_job("pitta.bg.longer", "job", UiContextSnapshot::default())
            .unwrap();
        assert!(effects.is_empty());
    }

    struct NonKillingSharedExecutor {
        ui_sleep: Duration,
        bg_steps: usize,
        bg_step_sleep: Duration,
        plugin_id: String,
        shutdown_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl PluginExecutor for NonKillingSharedExecutor {
        fn render_slot(
            &self,
            _slot_id: &str,
            _ctx: &UiContextSnapshot,
            _event: Option<&UiEvent>,
        ) -> Result<UiResponse, PluginError> {
            thread::sleep(self.ui_sleep);
            Ok(UiResponse::default())
        }

        fn run_background(
            &self,
            job_id: &str,
            _ctx: &UiContextSnapshot,
        ) -> Result<Vec<HostEffect>, PluginError> {
            for i in 0..self.bg_steps {
                thread::sleep(self.bg_step_sleep);
                let _ = crate::host_services::dispatch_host_service(
                    &self.plugin_id,
                    Path::new("/tmp"),
                    "host.task.progress",
                    serde_json::json!({
                        "task_id": job_id,
                        "current": i + 1,
                        "total": self.bg_steps,
                    }),
                );
            }
            Ok(vec![HostEffect::Notify {
                message: "bg-complete".into(),
                is_error: false,
            }])
        }

        fn kill_on_ui_timeout(&self) -> bool {
            false
        }

        fn shutdown(&self) {
            self.shutdown_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn test_sync_render_and_render_ticket_cancel_respect_kill_on_ui_timeout() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut rt = PluginRuntime::new(Duration::from_millis(40), Duration::from_millis(500));
        rt.register(
            "pitta.shared.nokill",
            vec![PluginPermission::UiPanel],
            Arc::new(NonKillingSharedExecutor {
                ui_sleep: Duration::from_millis(120),
                bg_steps: 0,
                bg_step_sleep: Duration::ZERO,
                plugin_id: "pitta.shared.nokill".into(),
                shutdown_calls: Arc::clone(&calls),
            }),
        );

        // 同步 render_slot 超时不得杀掉 kill_on_ui_timeout()==false 的执行器
        let outcome = rt.render_slot(
            "pitta.shared.nokill",
            "main",
            UiContextSnapshot::default(),
            None,
        );
        assert!(matches!(outcome, UiRenderOutcome::Faulted { .. }));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(rt.is_faulted("pitta.shared.nokill"));

        rt.clear_fault("pitta.shared.nokill");
        // RenderTicket::cancel 同样不得杀掉共享进程执行器
        let mut ticket = rt.start_render_slot(
            "pitta.shared.nokill",
            "main",
            UiContextSnapshot::default(),
            None,
        );
        ticket.cancel();
        assert!(ticket.poll().is_none());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn test_background_heartbeat_renews_timeout_and_transient_ui_busy_does_not_fault() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // 后台无心跳超时 80ms，而任务总时长约 180ms（每 35ms 上报一次 host.task.progress 续期）
        let mut rt = PluginRuntime::new(Duration::from_millis(30), Duration::from_millis(80));
        rt.register(
            "pitta.bg.heartbeat",
            vec![PluginPermission::UiPanel],
            Arc::new(NonKillingSharedExecutor {
                ui_sleep: Duration::from_millis(90),
                bg_steps: 5,
                bg_step_sleep: Duration::from_millis(35),
                plugin_id: "pitta.bg.heartbeat".into(),
                shutdown_calls: Arc::clone(&calls),
            }),
        );

        let mut bg = rt
            .start_background_job("pitta.bg.heartbeat", "job-hb", UiContextSnapshot::default())
            .unwrap();
        assert!(rt.has_active_background_job("pitta.bg.heartbeat"));

        // 后台任务运行期间触发短暂 UI 超时：不得杀死进程，也不得永久锁死为故障态
        let ui_outcome = rt.render_slot(
            "pitta.bg.heartbeat",
            "main",
            UiContextSnapshot::default(),
            None,
        );
        assert!(
            ui_outcome.is_transient_busy(),
            "应识别为短暂繁忙: {ui_outcome:?}"
        );
        assert!(!rt.is_faulted("pitta.bg.heartbeat"));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let effects = loop {
            if let Some(res) = bg.poll() {
                break res.expect("持续上报 host.task.progress 时后台任务不应超时");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(effects.len(), 1);
        assert!(!rt.has_active_background_job("pitta.bg.heartbeat"));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[cfg(all(test, unix))]
mod process_executor_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn test_process_executor_ui_render_over_json_rpc() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
import socket, struct, json, os
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
for req in iter(read_msg, None):
    if req.get('method') in ('ui.render', 'ui.event'):
        result = {'tree': None, 'effects': [{'type': 'notify', 'message': 'ok', 'is_error': False}]}
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': req.get('id'), 'result': result})
"#;
        let path = tmp.path().join("plugin.py");
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        let exec = ProcessExecutor::new(
            "org.example.ui",
            tmp.path(),
            ProcessDecl {
                command: "plugin.py".into(),
                timeout_ms: Some(2000),
                ..Default::default()
            },
        );
        let ctx = UiContextSnapshot::default();
        let resp = exec.render_slot("main.panel", &ctx, None).unwrap();
        assert!(resp.tree.is_none());
        assert_eq!(
            resp.effects,
            vec![HostEffect::Notify {
                message: "ok".into(),
                is_error: false
            }]
        );
        assert!(!exec.is_cold_start(), "渲染成功后进程应已完成初始化");
    }

    #[test]
    fn test_process_executor_reports_manifest_background_timeout() {
        let tmp = tempfile::TempDir::new().unwrap();
        let exec = ProcessExecutor::new(
            "org.example.ui",
            tmp.path(),
            ProcessDecl {
                command: "plugin.py".into(),
                timeout_ms: Some(1234),
                ..Default::default()
            },
        );
        assert_eq!(exec.background_timeout(), Some(Duration::from_millis(1234)));
        assert!(exec.is_cold_start());

        let no_timeout = ProcessExecutor::new(
            "org.example.ui",
            tmp.path(),
            ProcessDecl {
                command: "plugin.py".into(),
                timeout_ms: None,
                ..Default::default()
            },
        );
        assert_eq!(no_timeout.background_timeout(), None);
    }

    #[test]
    fn test_process_executor_recovers_after_recover_plugin_and_background_cancel() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
import socket, struct, json, os, time
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
for req in iter(read_msg, None):
    m = req.get('method')
    rid = req.get('id')
    if m == 'initialize':
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
    elif m in ('ui.render', 'ui.event'):
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {
            'tree': None,
            'effects': [{'type': 'notify', 'message': str(os.getpid()), 'is_error': False}],
        }})
    elif m == 'background.run':
        time.sleep(30)
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': []})
    else:
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
"#;
        let path = tmp.path().join("recover_plugin.py");
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();

        let plugin_id = "org.example.proc.recover";
        let exec = Arc::new(ProcessExecutor::new_with_permissions(
            plugin_id,
            tmp.path(),
            ProcessDecl {
                command: "recover_plugin.py".into(),
                timeout_ms: Some(3000),
                ..Default::default()
            },
            vec![PluginPermission::UiPanel],
        ));
        let mut rt = PluginRuntime::new(Duration::from_secs(2), Duration::from_secs(3));
        rt.register(plugin_id, vec![PluginPermission::UiPanel], exec);

        let pid_from = |outcome: UiRenderOutcome| -> String {
            match outcome {
                UiRenderOutcome::Ok { response, .. } => match response.effects.as_slice() {
                    [HostEffect::Notify { message, .. }] => message.clone(),
                    other => panic!("unexpected effects: {other:?}"),
                },
                other => panic!("expected Ok render outcome, got {other:?}"),
            }
        };

        let pid1 = pid_from(rt.render_slot(plugin_id, "main", UiContextSnapshot::default(), None));

        // 1. recover_plugin 重启进程但不释放句柄，后续 render_slot 必须以新 PID 恢复成功
        rt.note_render_fault(plugin_id, "模拟故障");
        rt.recover_plugin(plugin_id);
        assert!(!rt.is_faulted(plugin_id));
        let pid2 = pid_from(rt.render_slot(plugin_id, "main", UiContextSnapshot::default(), None));
        assert_ne!(pid1, pid2, "recover_plugin 应冷启动新进程");

        // 2. BackgroundJobTicket::cancel 重置进程但不永久砖化句柄，后续 render_slot 必须成功
        let mut ticket = rt
            .start_background_job(plugin_id, "stuck-job", UiContextSnapshot::default())
            .unwrap();
        std::thread::sleep(Duration::from_millis(40));
        ticket.cancel();
        assert!(matches!(ticket.poll(), Some(Err(PluginError::Cancelled))));
        let pid3 = pid_from(rt.render_slot(plugin_id, "main", UiContextSnapshot::default(), None));
        assert_ne!(pid2, pid3, "取消后台任务后应冷启动新进程继续服务");
    }

    #[test]
    fn test_process_executor_background_job_renews_timeout_on_host_task_progress() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
import socket, struct, json, os, time
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
next_id = 1
def call_host(method, params):
    global next_id
    rid = next_id
    next_id += 1
    write_msg({'jsonrpc': '2.0', 'id': rid, 'method': method, 'params': params})
    while True:
        msg = read_msg()
        if msg is None:
            raise RuntimeError('closed')
        if msg.get('id') == rid:
            return msg.get('result')
for req in iter(read_msg, None):
    m = req.get('method')
    rid = req.get('id')
    if m == 'initialize':
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
    elif m == 'background.run':
        job_id = req.get('params', {}).get('jobId', 'job')
        for i in range(6):
            time.sleep(0.08)
            call_host('host.task.progress', {'task_id': job_id, 'current': i + 1, 'total': 6})
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': [
            {'type': 'notify', 'message': 'heartbeat-finished', 'is_error': False}
        ]})
    else:
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
"#;
        let path = tmp.path().join("hb_plugin.py");
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();

        let plugin_id = "org.example.proc.heartbeat";
        // timeout_ms = 250ms，但后台任务总计 ~480ms（每 80ms 发一次 host.task.progress 心跳）。
        let exec = Arc::new(ProcessExecutor::new_with_permissions(
            plugin_id,
            tmp.path(),
            ProcessDecl {
                command: "hb_plugin.py".into(),
                timeout_ms: Some(250),
                ..Default::default()
            },
            vec![PluginPermission::UiPanel],
        ));
        let mut rt = PluginRuntime::new(Duration::from_millis(200), Duration::from_millis(250));
        rt.register(plugin_id, vec![PluginPermission::UiPanel], exec);

        // 先预热进程，避免冷启动耗时干扰 250ms 窗口测量
        let _ = rt.render_slot(plugin_id, "main", UiContextSnapshot::default(), None);

        let mut ticket = rt
            .start_background_job(plugin_id, "hb.job", UiContextSnapshot::default())
            .unwrap();
        let effects = loop {
            if let Some(res) = ticket.poll() {
                break res.expect(
                    "持续上报 host.task.progress 时真实进程后台任务不应被 timeout_ms 杀掉",
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            effects,
            vec![HostEffect::Notify {
                message: "heartbeat-finished".into(),
                is_error: false,
            }]
        );
    }

    #[test]
    fn test_process_executor_fetch_action_presentations_over_json_rpc() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
import os, socket, struct, json
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b.decode())
def write_msg(obj):
    data = json.dumps(obj).encode()
    s.sendall(struct.pack('>I', len(data)) + data)
for req in iter(read_msg, None):
    m = req.get('method')
    rid = req.get('id')
    if m == 'initialize':
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {'protocolVersion': 2}})
    elif m == 'ui.action_presentations':
        ids = req.get('params', {}).get('actionIds', [])
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {'presentations': [
            {'actionId': aid, 'label': f'动态:{aid}', 'badgeText': '7'} for aid in ids
        ]}})
    else:
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
"#;
        let path = tmp.path().join("pres_plugin.py");
        std::fs::write(&path, script).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();

        let plugin_id = "org.example.proc.pres";
        let exec = Arc::new(ProcessExecutor::new_with_permissions(
            plugin_id,
            tmp.path(),
            ProcessDecl {
                command: "pres_plugin.py".into(),
                timeout_ms: Some(3000),
                ..Default::default()
            },
            vec![PluginPermission::UiPanel],
        ));
        let mut rt = PluginRuntime::new(Duration::from_millis(500), Duration::from_secs(3));
        rt.register(plugin_id, vec![PluginPermission::UiPanel], exec);

        let mut ticket = rt.start_action_presentations(
            plugin_id,
            vec!["rec.run".into()],
            UiContextSnapshot::default(),
        );
        let pres = loop {
            if let Some(res) = ticket.poll() {
                break res.expect("fetch_action_presentations 应成功");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(pres.len(), 1);
        assert_eq!(pres[0].action_id, "rec.run");
        assert_eq!(pres[0].label.as_deref(), Some("动态:rec.run"));
        assert_eq!(pres[0].badge_text.as_deref(), Some("7"));
    }
}
