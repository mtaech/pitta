//! 宿主侧推理服务客户端：惰性启动独立 `photo-inference-broker` 进程并转发 `host.inference.*` 请求。
//!
//! 推理服务持有唯一的 ORT 环境与会话缓存，宿主主进程不再链接 `ort`。

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::transport::{
    RpcConnection, RpcError, SocketStream, client_handshake, create_private_socket_dir,
    generate_session_token,
};

/// 推理服务二进制名。
pub const BROKER_BINARY_NAME: &str = "photo-inference-broker";
const BROKER_BINARY_ENV: &str = "PITTA_INFERENCE_BROKER";
const BROKER_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const BROKER_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
pub const BROKER_LONG_REQUEST_TIMEOUT: Duration = Duration::from_secs(900);
const BROKER_RELEASE_TIMEOUT: Duration = Duration::from_secs(2);
const BROKER_EVICT_TIMEOUT: Duration = Duration::from_secs(10);
/// 推理服务在 stdout 上报监听端点的行前缀（回环 TCP 由服务自行绑定端口）。
const BROKER_ENDPOINT_PREFIX: &str = "PITTA_BROKER_ENDPOINT ";

static BROKER_BINARY_OVERRIDE: RwLock<Option<PathBuf>> = RwLock::new(None);
static BROKER_STATE: OnceLock<Mutex<Option<BrokerState>>> = OnceLock::new();
static BROKER_START_GATE: OnceLock<Mutex<()>> = OnceLock::new();
static BROKER_EPOCH: AtomicU64 = AtomicU64::new(0);
static ACTIVE_INFERENCE_CALLS: AtomicUsize = AtomicUsize::new(0);

struct ActiveInferenceGuard;

impl ActiveInferenceGuard {
    fn acquire() -> Self {
        ACTIVE_INFERENCE_CALLS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for ActiveInferenceGuard {
    fn drop(&mut self) {
        ACTIVE_INFERENCE_CALLS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 推理任务进度通知（分块完成数 / 总块数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskProgress {
    pub current: u64,
    pub total: u64,
}

type TaskListener = Sender<TaskProgress>;

static TASK_LISTENERS: OnceLock<Mutex<HashMap<String, TaskListener>>> = OnceLock::new();
static TASK_SEQ: AtomicU64 = AtomicU64::new(1);

fn task_listeners() -> &'static Mutex<HashMap<String, TaskListener>> {
    TASK_LISTENERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 宿主侧推理任务句柄：生成任务标识、接收分块进度并支持取消。
///
/// 任务标识带 `plugin_id|` 前缀，宿主转发时校验归属；句柄销毁时注销监听。
pub struct InferenceTask {
    task_id: String,
}

impl InferenceTask {
    pub fn new(plugin_id: &str, progress: Sender<TaskProgress>) -> Self {
        let task_id = format!(
            "{plugin_id}|{}-{}",
            std::process::id(),
            TASK_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        task_listeners()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task_id.clone(), progress);
        Self { task_id }
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// 请求推理服务取消该任务；当前没有存活 broker 时忽略。
    pub fn cancel(&self) {
        let connection = live_broker_connection();
        let Some(connection) = connection else {
            return;
        };
        let _ = connection.request(
            "host.inference.task.cancel",
            json!({ "task_id": self.task_id }),
            BROKER_RELEASE_TIMEOUT,
        );
    }
}

impl Drop for InferenceTask {
    fn drop(&mut self) {
        task_listeners()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.task_id);
    }
}

fn handle_broker_reverse(method: &str, params: Value) -> Result<Value, String> {
    match method {
        "host.inference.task.progress" => {
            let task_id = params.get("task_id").and_then(Value::as_str).unwrap_or("");
            let current = params.get("current").and_then(Value::as_u64).unwrap_or(0);
            let total = params.get("total").and_then(Value::as_u64).unwrap_or(0);
            let listener = task_listeners()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(task_id)
                .cloned();
            if let Some(tx) = listener {
                let _ = tx.send(TaskProgress { current, total });
            }
            Ok(Value::Null)
        }
        other => Err(format!("推理服务不支持反向方法 {other}")),
    }
}

struct BrokerState {
    child: Child,
    _stdin: Option<ChildStdin>,
    socket_dir: PathBuf,
    connection: Arc<RpcConnection>,
}

impl Drop for BrokerState {
    fn drop(&mut self) {
        self.connection.close();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.socket_dir);
    }
}

/// 显式指定推理服务二进制路径（测试与开发环境使用）。
pub fn set_broker_binary(path: PathBuf) {
    *BROKER_BINARY_OVERRIDE
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(path);
    // 二进制换了，旧进程不能再复用。
    discard_broker();
}

/// 取出并销毁当前 broker 状态；`BrokerState::drop` 负责结束子进程并清理 Socket 目录。
fn discard_broker() {
    BROKER_EPOCH.fetch_add(1, Ordering::SeqCst);
    let state = {
        let mut guard = state_slot().lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    drop(state);
}

/// 清空宿主侧 broker 状态并结束其进程，使下一次推理请求重新启动推理服务。
pub fn shutdown_broker() {
    discard_broker();
}

/// 当前是否有正在执行的推理服务请求或长耗时分块任务。
pub fn has_active_inference() -> bool {
    if ACTIVE_INFERENCE_CALLS.load(Ordering::Acquire) > 0 {
        return true;
    }
    !task_listeners()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

/// 当前宿主是否持有存活的 `photo-inference-broker` 子进程。
pub fn is_broker_running() -> bool {
    live_broker_connection().is_some()
}

fn live_broker_connection() -> Option<Arc<RpcConnection>> {
    let mut guard = state_slot().lock().unwrap_or_else(|e| e.into_inner());
    live_connection(&mut guard)
}

/// 当前 broker 存活时返回其连接，不启动新进程。
fn live_connection(guard: &mut Option<BrokerState>) -> Option<Arc<RpcConnection>> {
    let alive = match guard.as_mut() {
        Some(state) => {
            let exited = state.child.try_wait().ok().flatten().is_some();
            !state.connection.is_closed() && !exited
        }
        None => return None,
    };
    if alive {
        guard.as_ref().map(|state| Arc::clone(&state.connection))
    } else {
        let _ = guard.take();
        None
    }
}

fn release_params(plugin_id: &str, plugin_dir: &Path) -> Value {
    json!({
        "plugin_id": plugin_id,
        "plugin_dir": plugin_dir.to_string_lossy().to_string(),
    })
}

/// 通知推理服务释放某插件的全部会话句柄并驱逐其缓存；当前没有存活 broker 时什么也不做。
pub fn notify_plugin_released(plugin_id: &str, plugin_dir: &Path) {
    let Some(connection) = live_broker_connection() else {
        return;
    };
    let _ = connection.request(
        "host.inference.plugin.release",
        release_params(plugin_id, plugin_dir),
        BROKER_RELEASE_TIMEOUT,
    );
}

/// 同步驱逐某插件在推理服务中的模型缓存与空闲会话（卸载/禁用/更新前调用）。
pub fn evict_plugin(plugin_id: &str, plugin_dir: &Path) -> Result<(), String> {
    let Some(connection) = live_broker_connection() else {
        return Ok(());
    };
    match connection.request(
        "host.inference.plugin.evict",
        release_params(plugin_id, plugin_dir),
        BROKER_EVICT_TIMEOUT,
    ) {
        Ok(_) => Ok(()),
        Err(err) => {
            if matches!(err, RpcError::Timeout | RpcError::Closed | RpcError::Io(_)) {
                stop_broker_if_same(&connection);
            }
            Err(match err {
                RpcError::Timeout => "推理服务驱逐超时".to_string(),
                RpcError::Closed => "推理服务连接已关闭".to_string(),
                RpcError::Remote(message) => message,
                RpcError::Io(message) => format!("推理服务通信失败: {message}"),
            })
        }
    }
}

/// 同步清空推理服务中的全部模型缓存与空闲会话。
pub fn clear_inference_cache() -> Result<(), String> {
    let Some(connection) = live_broker_connection() else {
        return Ok(());
    };
    match connection.request(
        "host.inference.cache.clear",
        json!({}),
        BROKER_EVICT_TIMEOUT,
    ) {
        Ok(_) => Ok(()),
        Err(err) => {
            if matches!(err, RpcError::Timeout | RpcError::Closed | RpcError::Io(_)) {
                stop_broker_if_same(&connection);
            }
            Err(match err {
                RpcError::Timeout => "推理服务清空缓存超时".to_string(),
                RpcError::Closed => "推理服务连接已关闭".to_string(),
                RpcError::Remote(message) => message,
                RpcError::Io(message) => format!("推理服务通信失败: {message}"),
            })
        }
    }
}

fn state_slot() -> &'static Mutex<Option<BrokerState>> {
    BROKER_STATE.get_or_init(|| Mutex::new(None))
}

fn start_gate() -> &'static Mutex<()> {
    BROKER_START_GATE.get_or_init(|| Mutex::new(()))
}

/// 只有当当前 broker 连接仍是 `connection` 时才销毁它，避免误杀并发重建的新实例。
fn stop_broker_if_same(connection: &Arc<RpcConnection>) {
    let removed = {
        let mut guard = state_slot().lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .as_ref()
            .is_some_and(|state| Arc::ptr_eq(&state.connection, connection))
        {
            BROKER_EPOCH.fetch_add(1, Ordering::SeqCst);
            guard.take()
        } else {
            None
        }
    };
    drop(removed);
}

pub(crate) fn resolve_broker_binary() -> Option<PathBuf> {
    if let Some(path) = BROKER_BINARY_OVERRIDE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return Some(path);
    }
    if let Some(raw) = std::env::var_os(BROKER_BINARY_ENV) {
        let path = PathBuf::from(raw);
        if !path.as_os_str().is_empty() {
            return Some(path);
        }
    }
    let bin_name = format!("{BROKER_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(&bin_name));
    }
    if let Some(root) = photo_config::data_root() {
        candidates.push(root.join(&bin_name));
        candidates.push(root.join("target").join("release").join(&bin_name));
        candidates.push(root.join("target").join("debug").join(&bin_name));
        if let Some(parent) = root.parent() {
            candidates.push(parent.join("target").join("release").join(&bin_name));
            candidates.push(parent.join("target").join("debug").join(&bin_name));
        }
    }
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        starts.push(PathBuf::from(manifest));
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    for start in starts {
        let mut dir = Some(start);
        for _ in 0..6 {
            let Some(d) = dir else { break };
            candidates.push(d.join("target").join("release").join(&bin_name));
            candidates.push(d.join("target").join("debug").join(&bin_name));
            candidates.push(
                d.join("desktop")
                    .join("target")
                    .join("release")
                    .join(&bin_name),
            );
            candidates.push(
                d.join("desktop")
                    .join("target")
                    .join("debug")
                    .join(&bin_name),
            );
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn cleanup_spawn(child: &mut Child, socket_dir: &Path) {
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(socket_dir);
}

fn spawn_broker(binary: &Path, epoch: u64) -> Result<BrokerState, String> {
    if !binary.is_file() {
        return Err(format!(
            "推理服务二进制不存在: {}（可用 {BROKER_BINARY_ENV} 指定路径）",
            binary.display()
        ));
    }
    let (socket_dir, broker_sock_path) =
        create_private_socket_dir("pitta-broker", "broker.sock", &SOCKET_SEQ)
            .map_err(|e| format!("创建推理服务 Socket 目录失败: {e}"))?;

    // Unix 使用目录内 Socket；其他平台让服务自行绑定 127.0.0.1:0 并回报实际端点，
    // 消除宿主先绑后放导致的端口抢占窗口，同时用一次性令牌校验首帧。
    let (endpoint_arg, handshake_token) = if cfg!(unix) {
        (broker_sock_path.to_string_lossy().into_owned(), None)
    } else {
        (
            "tcp://127.0.0.1:0".to_string(),
            Some(generate_session_token()),
        )
    };

    let mut cmd = Command::new(binary);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.arg("--socket").arg(&endpoint_arg);
    if let Some(token) = handshake_token.as_deref() {
        // 令牌经环境变量传递，避免同机进程从命令行参数读取密钥。
        cmd.env("PITTA_BROKER_TOKEN", token);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        let _ = std::fs::remove_dir_all(&socket_dir);
        format!("启动推理服务失败 ({}): {e}", binary.display())
    })?;
    let stdin = child.stdin.take();

    let (endpoint_tx, endpoint_rx) = mpsc::channel::<String>();
    if let Some(stdout) = child.stdout.take() {
        let _ = std::thread::Builder::new()
            .name("broker-out".into())
            .spawn(move || {
                let mut sent = false;
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if !sent && let Some(rest) = line.trim().strip_prefix(BROKER_ENDPOINT_PREFIX) {
                        let _ = endpoint_tx.send(rest.trim().to_string());
                        sent = true;
                        continue;
                    }
                    tracing::info!(target: "inference_broker", "{line}");
                }
            });
    }
    if let Some(stderr) = child.stderr.take() {
        let _ = std::thread::Builder::new()
            .name("broker-err".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    tracing::info!(target: "inference_broker", "{line}");
                }
            });
    }

    let deadline = Instant::now() + BROKER_CONNECT_TIMEOUT;
    let endpoint = if cfg!(unix) {
        endpoint_arg
    } else {
        loop {
            if BROKER_EPOCH.load(Ordering::SeqCst) != epoch {
                cleanup_spawn(&mut child, &socket_dir);
                return Err("推理服务启动期间已被关闭".to_string());
            }
            match endpoint_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(endpoint) => break endpoint,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        let _ = std::fs::remove_dir_all(&socket_dir);
                        return Err(format!("推理服务启动后退出: {status}"));
                    }
                    if Instant::now() >= deadline {
                        cleanup_spawn(&mut child, &socket_dir);
                        return Err("等待推理服务监听端点超时".to_string());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let status = child.try_wait().ok().flatten();
                    let detail = status
                        .map(|status| format!(": {status}"))
                        .unwrap_or_default();
                    cleanup_spawn(&mut child, &socket_dir);
                    return Err(format!("推理服务未上报监听端点即退出{detail}"));
                }
            }
        }
    };

    let stream = loop {
        if BROKER_EPOCH.load(Ordering::SeqCst) != epoch {
            cleanup_spawn(&mut child, &socket_dir);
            return Err("推理服务启动期间已被关闭".to_string());
        }
        match SocketStream::connect(&endpoint) {
            Ok(mut stream) => {
                if let Some(token) = handshake_token.as_deref()
                    && let Err(err) = client_handshake(&mut stream, token)
                {
                    cleanup_spawn(&mut child, &socket_dir);
                    return Err(format!("推理服务握手失败: {err}"));
                }
                break stream;
            }
            Err(err) => {
                if let Ok(Some(status)) = child.try_wait() {
                    let _ = std::fs::remove_dir_all(&socket_dir);
                    return Err(format!("推理服务启动后退出: {status}"));
                }
                if Instant::now() >= deadline {
                    cleanup_spawn(&mut child, &socket_dir);
                    return Err(format!("连接推理服务超时: {err}"));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    let connection = RpcConnection::new(stream, |method, params| {
        handle_broker_reverse(&method, params)
    })
    .map_err(|e| {
        cleanup_spawn(&mut child, &socket_dir);
        format!("初始化推理服务连接失败: {e}")
    })?;

    Ok(BrokerState {
        child,
        _stdin: stdin,
        socket_dir,
        connection,
    })
}

fn ensure_broker() -> Result<Arc<RpcConnection>, String> {
    {
        let mut guard = state_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = live_connection(&mut guard) {
            return Ok(connection);
        }
    }
    let _gate = start_gate().lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut guard = state_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = live_connection(&mut guard) {
            return Ok(connection);
        }
    }
    let binary = resolve_broker_binary().ok_or_else(|| {
        format!("未找到推理服务二进制 {BROKER_BINARY_NAME}（可用 {BROKER_BINARY_ENV} 指定路径）")
    })?;
    let epoch = BROKER_EPOCH.load(Ordering::SeqCst);
    let state = spawn_broker(&binary, epoch)?;
    let connection = Arc::clone(&state.connection);
    let epoch_changed = {
        let mut guard = state_slot().lock().unwrap_or_else(|e| e.into_inner());
        if BROKER_EPOCH.load(Ordering::SeqCst) != epoch {
            true
        } else {
            *guard = Some(state);
            false
        }
    };
    if epoch_changed {
        return Err("推理服务启动期间已被关闭".to_string());
    }
    Ok(connection)
}

fn strip_windows_verbatim_display(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(rest) = raw
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    raw.into_owned()
}

fn validate_model_path(plugin_dir: &Path, model_path: &str) -> Result<(), String> {
    let raw = Path::new(model_path);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        plugin_dir.join(raw)
    };
    let canonical_plugin_dir = plugin_dir
        .canonicalize()
        .map_err(|e| format!("插件目录无效 ({}): {e}", plugin_dir.display()))?;
    let canonical_model = candidate
        .canonicalize()
        .map_err(|e| format!("模型文件不可访问 ({}): {e}", candidate.display()))?;
    if !canonical_model.starts_with(&canonical_plugin_dir) {
        return Err(format!(
            "模型文件必须位于插件目录内: {}",
            strip_windows_verbatim_display(&canonical_model)
        ));
    }
    if !canonical_model.is_file() {
        return Err(format!(
            "模型路径不是文件: {}",
            strip_windows_verbatim_display(&canonical_model)
        ));
    }
    Ok(())
}

/// 仅宿主内部调用的推理服务方法，插件不能直接转发。
const HOST_ONLY_METHODS: [&str; 4] = [
    "host.inference.plugin.release",
    "host.inference.plugin.evict",
    "host.inference.cache.clear",
    "host.inference.task.cancel",
];

/// 处理 `host.inference.*` 请求：校验后转发给独立推理服务。
pub fn handle_inference(
    plugin_id: &str,
    plugin_dir: &Path,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    if !method.starts_with("host.inference.") {
        return Err(format!("不是推理服务方法: {method}"));
    }
    if HOST_ONLY_METHODS.contains(&method) {
        return Err(format!("{method} 仅由宿主内部调用"));
    }
    let mut forwarded: Map<String, Value> = match params {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        _ => return Err("params 必须为对象".into()),
    };
    forwarded.insert("plugin_id".into(), json!(plugin_id));
    forwarded.insert(
        "plugin_dir".into(),
        json!(plugin_dir.to_string_lossy().to_string()),
    );
    if method.starts_with("host.inference.vision.") {
        // 宿主识别上下文只能由宿主注入，先清掉插件可能伪造的同名字段。
        for key in ["host_data_dir", "host_catalog_db", "plugin_settings_toml"] {
            forwarded.remove(key);
        }
        let context = crate::host_services::recognition_host_context();
        if let Some(dir) = context.builtin_data_dir {
            forwarded.insert(
                "host_data_dir".into(),
                json!(dir.to_string_lossy().to_string()),
            );
        }
        if let Some(catalog) = context.catalog_db {
            forwarded.insert(
                "host_catalog_db".into(),
                json!(catalog.to_string_lossy().to_string()),
            );
        }
        if let Some(table) = context.plugin_settings.get(plugin_id) {
            if let Ok(text) = toml::to_string(table) {
                forwarded.insert("plugin_settings_toml".into(), json!(text));
            }
        }
        // 任务标识必须归属当前插件，防止伪造其他插件的任务。
        if let Some(task_id) = forwarded.get("task_id").and_then(Value::as_str) {
            let prefix = format!("{plugin_id}|");
            if !task_id.starts_with(&prefix) {
                return Err("task_id 不属于当前插件".to_string());
            }
        }
    }
    if method == "host.inference.session.open" {
        let model_path = forwarded
            .get("model_path")
            .and_then(Value::as_str)
            .ok_or_else(|| "host.inference.session.open 缺少 model_path".to_string())?;
        validate_model_path(plugin_dir, model_path)?;
    }
    let _active_guard = ActiveInferenceGuard::acquire();
    let connection = ensure_broker()?;
    let timeout = if matches!(
        method,
        "host.inference.vision.denoise" | "host.inference.vision.upscale"
    ) {
        BROKER_LONG_REQUEST_TIMEOUT
    } else {
        BROKER_REQUEST_TIMEOUT
    };
    let result = connection.request(method, Value::Object(forwarded), timeout);
    match result {
        Ok(value) => Ok(value),
        Err(err) => {
            // 连接关闭或 I/O 失败说明 broker 已不可靠：杀死并清空状态，下次请求重新拉起。
            // 单次请求超时不再杀死整个 broker，避免一个长任务拖垮其他在途插件请求。
            if matches!(err, RpcError::Closed | RpcError::Io(_)) {
                stop_broker_if_same(&connection);
            }
            Err(match err {
                RpcError::Timeout => "推理服务请求超时".to_string(),
                RpcError::Closed => "推理服务连接已关闭".to_string(),
                RpcError::Remote(message) => message,
                RpcError::Io(message) => format!("推理服务通信失败: {message}"),
            })
        }
    }
}

static SOCKET_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
