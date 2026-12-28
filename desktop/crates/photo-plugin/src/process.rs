//! 原生进程插件运行时。
//!
//! 宿主为每个插件创建本地 Socket 并注入 `PITTA_SOCKET`，插件进程连接到该 Socket。
//! 双方在同一个连接上进行双向 JSON-RPC 2.0 通信：宿主调用插件方法，插件调用宿主服务。
//! 帧格式与 RPC 实现见 [`crate::transport`]。宿主不提供沙箱，进程拥有当前用户权限。

use crate::PluginError;
use crate::extension_points::PluginPermission;
use crate::manifest::ProcessDecl;
use crate::transport::{
    RpcConnection, RpcError, SocketListener, accept_handshake, create_private_socket_dir,
    generate_session_token,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 进程插件单次请求的默认超时（高于推理服务 300s 常规请求上限，避免插件先于 broker 超时）。
pub const DEFAULT_PROCESS_TIMEOUT_MS: u64 = 330_000;

/// 原生进程插件协议版本（Socket 双向 JSON-RPC）。
pub const PROCESS_PROTOCOL_VERSION: u32 = 2;

pub const METHOD_INITIALIZE: &str = "initialize";
pub const METHOD_UI_RENDER: &str = "ui.render";
pub const METHOD_UI_EVENT: &str = "ui.event";
pub const METHOD_UI_ACTION_PRESENTATIONS: &str = "ui.action_presentations";
pub const METHOD_DETECT: &str = "detect";
pub const METHOD_CLASSIFY: &str = "classify";
pub const METHOD_EMBED: &str = "embed";
pub const METHOD_EMBED_IMAGE: &str = "embed_image";
pub const METHOD_EMBED_TEXT: &str = "embed_text";
pub const METHOD_TAG: &str = "tag";
pub const METHOD_DENOISE: &str = "denoise";
pub const METHOD_UPSCALE: &str = "upscale";
pub const METHOD_AUDIO_CLASSIFY: &str = "audio.classify";
pub const METHOD_EXPORT: &str = "export";

static SOCKET_SEQ: AtomicU64 = AtomicU64::new(1);

/// 一个已安装插件的常驻原生进程客户端。
#[derive(Debug)]
pub struct ProcessClient {
    plugin_id: String,
    plugin_dir: PathBuf,
    decl: ProcessDecl,
    /// 调用方显式传入的权限快照；`Some` 时启动不再重复读盘解析 `plugin.toml`。
    permissions: Mutex<Option<Vec<PluginPermission>>>,
    inner: Mutex<Inner>,
    /// 串行化启动与握手；shutdown() 不获取此锁。
    start_gate: Mutex<()>,
    /// shutdown 递增该 epoch，使正在进行的启动/握手失效。
    start_epoch: AtomicU64,
}

struct Inner {
    /// 当前已启动插件的 ID（停止时用于通知 broker 释放资源）。
    plugin_id: String,
    /// 当前已启动插件的安装目录（停止时用于驱逐 broker 中该插件的缓存）。
    plugin_dir: PathBuf,
    child: Option<Child>,
    /// 保持 stdin 管道打开，供插件检测宿主退出（读到 EOF）。
    _stdin: Option<ChildStdin>,
    connection: Option<Arc<RpcConnection>>,
    socket_dir: Option<PathBuf>,
    initialized: bool,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessClientInner")
            .field("running", &self.child.is_some())
            .field("initialized", &self.initialized)
            .finish()
    }
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            plugin_dir: PathBuf::new(),
            child: None,
            _stdin: None,
            connection: None,
            socket_dir: None,
            initialized: false,
        }
    }
}

/// 已启动但尚未安装到 Inner 的进程实例。
struct PendingInstance {
    child: Child,
    stdin: Option<ChildStdin>,
    connection: Arc<RpcConnection>,
    socket_dir: PathBuf,
}

impl PendingInstance {
    fn abort(mut self) {
        self.connection.close();
        self.stdin.take();
        let mut child = self.child;
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&self.socket_dir);
    }

    fn install(self, inner: &mut Inner, plugin_id: &str, plugin_dir: &Path) {
        inner.plugin_id = plugin_id.to_string();
        inner.plugin_dir = plugin_dir.to_path_buf();
        inner.child = Some(self.child);
        inner._stdin = self.stdin;
        inner.connection = Some(self.connection);
        inner.socket_dir = Some(self.socket_dir);
        inner.initialized = false;
    }
}

impl ProcessClient {
    /// 创建客户端；进程在第一次请求时惰性启动。
    pub fn new(plugin_id: &str, plugin_dir: &Path, decl: ProcessDecl) -> Self {
        Self::new_with_permissions(plugin_id, plugin_dir, decl, None)
    }

    /// 创建带显式权限快照的客户端；传入 `Some(perms)` 后启动进程时不再重新读取 `plugin.toml`。
    pub fn new_with_permissions(
        plugin_id: &str,
        plugin_dir: &Path,
        decl: ProcessDecl,
        permissions: Option<Vec<PluginPermission>>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.to_string(),
            plugin_dir: plugin_dir.to_path_buf(),
            decl,
            permissions: Mutex::new(permissions),
            inner: Mutex::new(Inner::default()),
            start_gate: Mutex::new(()),
            start_epoch: AtomicU64::new(0),
        }
    }

    fn set_permissions_if_absent(&self, permissions: Option<Vec<PluginPermission>>) {
        if let Some(perms) = permissions {
            let mut slot = self.permissions.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(perms);
            }
        }
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// 进程是否已完成启动与握手；`false` 表示仍处于冷启动阶段。
    pub fn is_initialized(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.initialized
            && inner
                .connection
                .as_ref()
                .is_some_and(|connection| !connection.is_closed())
    }

    /// 发送一次 JSON-RPC 请求并等待结果（使用清单声明的 `timeout_ms` 或默认 330s）。
    pub fn request(&self, method: &str, params: Value) -> Result<Value, PluginError> {
        let timeout_ms = self
            .decl
            .timeout_ms
            .unwrap_or(DEFAULT_PROCESS_TIMEOUT_MS)
            .max(1);
        self.request_with_timeout(method, params, Duration::from_millis(timeout_ms))
    }

    /// 发送一次带显式超时的 JSON-RPC 请求并等待结果。
    pub fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, PluginError> {
        let start = Instant::now();
        self.request_with_heartbeat(method, params, timeout, move || start.elapsed())
    }

    /// 发送一次支持心跳续期的 JSON-RPC 请求（例如 `background.run` 在持续收到 `host.task.progress` 时不误杀进程）。
    pub fn request_with_heartbeat(
        &self,
        method: &str,
        params: Value,
        inactivity_timeout: Duration,
        last_activity_elapsed: impl FnMut() -> Duration,
    ) -> Result<Value, PluginError> {
        let timeout_ms = (inactivity_timeout.as_millis() as u64).max(1);
        let init_timeout_ms = self
            .decl
            .timeout_ms
            .unwrap_or(DEFAULT_PROCESS_TIMEOUT_MS)
            .max(timeout_ms);
        let connection = self.ensure_connection(init_timeout_ms)?;
        match connection.request_with_heartbeat(
            method,
            params,
            Duration::from_millis(timeout_ms),
            last_activity_elapsed,
        ) {
            Ok(value) => Ok(value),
            Err(RpcError::Remote(message)) => Err(PluginError::RuntimeFault(format!(
                "插件 '{}' 进程错误: {message}",
                self.plugin_id
            ))),
            Err(err) => {
                self.stop_if_same(&connection);
                Err(map_rpc_error(&self.plugin_id, err, timeout_ms))
            }
        }
    }

    /// 确保进程已启动、已完成握手；启动与握手不持 inner 锁，shutdown 可随时中断。
    fn ensure_connection(&self, init_timeout_ms: u64) -> Result<Arc<RpcConnection>, PluginError> {
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.initialized {
                if let Some(connection) = inner.connection.as_ref() {
                    if !connection.is_closed() {
                        return Ok(Arc::clone(connection));
                    }
                }
            }
        }
        let _gate = self.start_gate.lock().unwrap_or_else(|e| e.into_inner());
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.initialized {
                if let Some(connection) = inner.connection.as_ref() {
                    if !connection.is_closed() {
                        return Ok(Arc::clone(connection));
                    }
                }
            }
        }
        let epoch = self.start_epoch.load(Ordering::SeqCst);
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stop();
        }
        let timeout_ms = init_timeout_ms.max(1);
        let pending = self.spawn_process(epoch, timeout_ms)?;
        let connection = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if self.start_epoch.load(Ordering::SeqCst) != epoch {
                pending.abort();
                return Err(PluginError::Cancelled);
            }
            pending.install(&mut inner, &self.plugin_id, &self.plugin_dir);
            inner
                .connection
                .as_ref()
                .cloned()
                .expect("pending installed")
        };
        let init_params = json!({
            "protocolVersion": PROCESS_PROTOCOL_VERSION,
            "pluginId": self.plugin_id,
            "pluginDir": self.plugin_dir.to_string_lossy(),
        });
        match connection.request(
            METHOD_INITIALIZE,
            init_params,
            Duration::from_millis(timeout_ms),
        ) {
            Ok(value) => {
                if let Some(version) = value.get("protocolVersion").and_then(Value::as_u64) {
                    if version != u64::from(PROCESS_PROTOCOL_VERSION) {
                        self.stop_if_same(&connection);
                        return Err(PluginError::RuntimeFault(format!(
                            "插件 '{}' 协议版本不兼容: {version}（宿主支持 {}）",
                            self.plugin_id, PROCESS_PROTOCOL_VERSION
                        )));
                    }
                }
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let same = inner
                    .connection
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &connection));
                if !same || self.start_epoch.load(Ordering::SeqCst) != epoch {
                    drop(inner);
                    self.stop_if_same(&connection);
                    return Err(PluginError::Cancelled);
                }
                inner.initialized = true;
                Ok(connection)
            }
            Err(err) => {
                self.stop_if_same(&connection);
                Err(map_rpc_error(&self.plugin_id, err, timeout_ms))
            }
        }
    }

    fn stop_if_same(&self, connection: &Arc<RpcConnection>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner
            .connection
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, connection))
        {
            inner.stop();
        }
    }

    /// 主动停止进程；不等待启动锁，可中断正在进行的启动与握手。
    pub fn shutdown(&self) {
        self.start_epoch.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stop();
    }
}

impl Drop for ProcessClient {
    fn drop(&mut self) {
        self.start_epoch.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stop();
    }
}

fn map_rpc_error(plugin_id: &str, err: RpcError, timeout_ms: u64) -> PluginError {
    match err {
        RpcError::Timeout => PluginError::RuntimeTimeout {
            plugin_id: plugin_id.to_string(),
            timeout_ms,
        },
        RpcError::Closed => PluginError::RuntimeFault(format!("插件 '{plugin_id}' 进程已退出")),
        RpcError::Io(message) => {
            PluginError::RuntimeFault(format!("插件 '{plugin_id}' 通信失败: {message}"))
        }
        RpcError::Remote(message) => {
            PluginError::RuntimeFault(format!("插件 '{plugin_id}' 进程错误: {message}"))
        }
    }
}

#[cfg(test)]
fn test_release_counts() -> &'static Mutex<HashMap<String, usize>> {
    static COUNTS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(all(test, unix))]
fn test_release_count(plugin_id: &str) -> usize {
    test_release_counts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(plugin_id)
        .copied()
        .unwrap_or(0)
}

impl Inner {
    fn stop(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.close();
            drop(connection);
        }
        self._stdin.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(dir) = self.socket_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.initialized = false;
        let plugin_id = std::mem::take(&mut self.plugin_id);
        let plugin_dir = std::mem::take(&mut self.plugin_dir);
        if !plugin_id.is_empty() {
            #[cfg(test)]
            {
                *test_release_counts()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(plugin_id.clone())
                    .or_insert(0) += 1;
            }
            let _ = std::thread::Builder::new()
                .name("plugin-release-notify".into())
                .spawn(move || crate::broker::notify_plugin_released(&plugin_id, &plugin_dir));
        }
    }
}

/// 解析插件 `[process].command`：
/// - 相对路径优先按 `<plugin_dir>/<command>` 查找；
/// - Windows 上 `plugin.toml` 通常声明无扩展名的跨平台路径（如 `bin/photo-plugin-vision`），
///   若精确路径不存在，自动尝试追加 `.exe` 后缀（保留已有文件名中的点号）。
fn resolve_plugin_command(plugin_dir: &Path, raw_command: &str) -> PathBuf {
    let raw_path = Path::new(raw_command);
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        plugin_dir.join(raw_path)
    };
    if candidate.is_file() {
        return candidate;
    }
    #[cfg(windows)]
    {
        if !raw_command.to_ascii_lowercase().ends_with(".exe") {
            let mut with_exe = candidate.as_os_str().to_os_string();
            with_exe.push(".exe");
            let exe_candidate = PathBuf::from(with_exe);
            if exe_candidate.is_file() {
                return exe_candidate;
            }
        }
    }
    if candidate.exists() {
        candidate
    } else {
        raw_path.to_path_buf()
    }
}

impl ProcessClient {
    fn spawn_process(&self, epoch: u64, timeout_ms: u64) -> Result<PendingInstance, PluginError> {
        let plugin_id = self.plugin_id.as_str();
        let plugin_dir = self.plugin_dir.as_path();
        let decl = &self.decl;
        let raw_command = decl.command.trim();
        let command = resolve_plugin_command(plugin_dir, raw_command);
        let (socket_dir, socket_path) =
            create_private_socket_dir("pitta-plugin", "plugin.sock", &SOCKET_SEQ)
                .map_err(|e| PluginError::RuntimeFault(format!("创建插件 Socket 目录失败: {e}")))?;
        let listener = match SocketListener::bind(&socket_path) {
            Ok(listener) => listener,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&socket_dir);
                return Err(PluginError::RuntimeFault(format!(
                    "创建插件 Socket 监听失败 ({}): {e}",
                    socket_path.display()
                )));
            }
        };
        let endpoint = listener.endpoint();
        let mut cmd = Command::new(&command);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.args(&decl.args);
        if plugin_dir.is_dir() {
            cmd.current_dir(plugin_dir);
        }
        for (key, value) in &decl.env {
            cmd.env(key, value);
        }
        cmd.env("PITTA_PLUGIN_ID", plugin_id);
        cmd.env("PITTA_PLUGIN_DIR", plugin_dir);
        cmd.env("PITTA_SOCKET", &endpoint);
        let handshake_token = endpoint.starts_with("tcp://").then(generate_session_token);
        if let Some(token) = handshake_token.as_deref() {
            cmd.env("PITTA_TOKEN", token);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&socket_dir);
                return Err(PluginError::RuntimeFault(format!(
                    "启动插件进程失败 ({}): {e}",
                    command.display()
                )));
            }
        };
        let stdin = child.stdin.take();
        if let Some(stdout) = child.stdout.take() {
            let out_id = plugin_id.to_string();
            let _ = std::thread::Builder::new()
                .name(format!("plugin-out-{plugin_id}"))
                .spawn(move || {
                    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                        tracing::info!(plugin = %out_id, "{line}");
                    }
                });
        }
        if let Some(stderr) = child.stderr.take() {
            let err_id = plugin_id.to_string();
            let _ = std::thread::Builder::new()
                .name(format!("plugin-err-{plugin_id}"))
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        tracing::info!(plugin = %err_id, "{line}");
                    }
                });
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let stream = loop {
            if self.start_epoch.load(Ordering::SeqCst) != epoch {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_dir_all(&socket_dir);
                return Err(PluginError::Cancelled);
            }
            match listener.accept() {
                Ok(Some(mut stream)) => {
                    if let Some(token) = handshake_token.as_deref() {
                        if let Err(err) = accept_handshake(&mut stream, token) {
                            tracing::warn!(plugin = %plugin_id, "拒绝未通过握手的本地连接: {err}");
                            let _ = stream.shutdown();
                            continue;
                        }
                    }
                    break stream;
                }
                Ok(None) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        let _ = std::fs::remove_dir_all(&socket_dir);
                        return Err(PluginError::RuntimeFault(format!(
                            "插件 '{plugin_id}' 进程启动后退出: {status}"
                        )));
                    }
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = std::fs::remove_dir_all(&socket_dir);
                        return Err(PluginError::RuntimeTimeout {
                            plugin_id: plugin_id.to_string(),
                            timeout_ms,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_dir_all(&socket_dir);
                    return Err(PluginError::RuntimeFault(format!(
                        "接受插件 '{plugin_id}' Socket 连接失败: {e}"
                    )));
                }
            }
        };
        let pid = plugin_id.to_string();
        let pdir = plugin_dir.to_path_buf();
        let explicit_perms = self
            .permissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let permissions = match explicit_perms {
            Some(perms) => Some(perms),
            None => crate::PluginManifest::from_toml_file(&plugin_dir.join("plugin.toml"))
                .ok()
                .map(|manifest| manifest.permissions),
        };
        let connection = match RpcConnection::new(stream, move |method, params| {
            crate::host_services::dispatch_host_service_with_permissions(
                &pid,
                &pdir,
                permissions.as_deref(),
                &method,
                params,
            )
        }) {
            Ok(conn) => conn,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_dir_all(&socket_dir);
                return Err(PluginError::RuntimeFault(format!(
                    "初始化插件 '{plugin_id}' RPC 连接失败: {e}"
                )));
            }
        };
        if self.start_epoch.load(Ordering::SeqCst) != epoch {
            connection.close();
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&socket_dir);
            return Err(PluginError::Cancelled);
        }
        Ok(PendingInstance {
            child,
            stdin,
            connection,
            socket_dir,
        })
    }
}

/// 进程池键：按 `(plugin_id, plugin_dir, command, args)` 复用同一个常驻插件 OS 进程。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessPoolKey {
    pub plugin_id: String,
    pub plugin_dir: PathBuf,
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug)]
struct PoolEntry {
    client: Arc<ProcessClient>,
    handles: usize,
}

/// 引用计数的共享进程池：让同一插件的多个扩展点（UI / 识别 / 画质 / 增强）共用一个 OS 进程，
/// 仅当最后一个句柄释放或显式关闭插件时才停止子进程并通知 broker 释放资源。
#[derive(Debug, Clone, Default)]
pub struct ProcessPool {
    entries: Arc<Mutex<HashMap<ProcessPoolKey, PoolEntry>>>,
}

impl ProcessPool {
    pub fn new() -> Self {
        Self::default()
    }

    /// 获取共享进程句柄；相同 `(plugin_id, plugin_dir, command, args)` 复用同一底层 [`ProcessClient`]。
    pub fn acquire(
        &self,
        plugin_id: &str,
        plugin_dir: &Path,
        decl: ProcessDecl,
        permissions: Option<Vec<PluginPermission>>,
    ) -> SharedProcessClient {
        let key = ProcessPoolKey {
            plugin_id: plugin_id.to_string(),
            plugin_dir: plugin_dir.to_path_buf(),
            command: decl.command.clone(),
            args: decl.args.clone(),
        };
        let timeout_ms = decl.timeout_ms;
        let client = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.get_mut(&key) {
                entry.handles += 1;
                entry.client.set_permissions_if_absent(permissions);
                Arc::clone(&entry.client)
            } else {
                let client = Arc::new(ProcessClient::new_with_permissions(
                    plugin_id,
                    plugin_dir,
                    decl,
                    permissions,
                ));
                entries.insert(
                    key.clone(),
                    PoolEntry {
                        client: Arc::clone(&client),
                        handles: 1,
                    },
                );
                client
            }
        };
        SharedProcessClient {
            pool: self.clone(),
            key,
            client,
            timeout_ms,
            released: AtomicBool::new(false),
        }
    }

    /// 强制关闭并移除指定插件在池中的所有共享进程实例（禁用/卸载/更新前调用）。
    pub fn shutdown_plugin(&self, plugin_id: &str) {
        self.shutdown_plugin_or_dir(plugin_id, None);
    }

    /// 强制关闭并移除匹配 `plugin_id` 或安装目录 `plugin_dir` 的全部共享进程实例，同步等待子进程退出释放文件句柄。
    pub fn shutdown_plugin_or_dir(&self, plugin_id: &str, plugin_dir: Option<&Path>) {
        let canon_target = plugin_dir.and_then(|d| d.canonicalize().ok());
        let removed: Vec<Arc<ProcessClient>> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<ProcessPoolKey> = entries
                .keys()
                .filter(|k| {
                    if !plugin_id.is_empty() && k.plugin_id == plugin_id {
                        return true;
                    }
                    if let Some(dir) = plugin_dir {
                        if k.plugin_dir == dir {
                            return true;
                        }
                        if let (Some(ct), Ok(ck)) =
                            (canon_target.as_ref(), k.plugin_dir.canonicalize())
                            && &ck == ct
                        {
                            return true;
                        }
                    }
                    false
                })
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| entries.remove(&k).map(|e| e.client))
                .collect()
        };
        for client in removed {
            client.shutdown();
        }
    }

    /// 强制关闭并清空池中全部共享进程实例。
    pub fn shutdown_all(&self) {
        let removed: Vec<Arc<ProcessClient>> = {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *entries)
                .into_values()
                .map(|e| e.client)
                .collect()
        };
        for client in removed {
            client.shutdown();
        }
    }

    /// 返回指定插件当前活跃句柄总数（用于观测与测试）。
    pub fn handle_count(&self, plugin_id: &str) -> usize {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries
            .iter()
            .filter(|(k, _)| k.plugin_id == plugin_id)
            .map(|(_, e)| e.handles)
            .sum()
    }

    /// 返回池中当前登记的进程条目数（用于观测与测试）。
    pub fn active_process_count(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// 指向 [`ProcessPool`] 内共享进程的引用计数句柄。
///
/// 释放或 `Drop` 时递减引用计数；仅当计数归零时停止底层 OS 进程并触发 `broker::notify_plugin_released`。
#[derive(Debug)]
pub struct SharedProcessClient {
    pool: ProcessPool,
    key: ProcessPoolKey,
    client: Arc<ProcessClient>,
    timeout_ms: Option<u64>,
    released: AtomicBool,
}

impl Clone for SharedProcessClient {
    fn clone(&self) -> Self {
        let mut incremented = false;
        if !self.released.load(Ordering::Acquire) {
            let mut entries = self.pool.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.get_mut(&self.key)
                && Arc::ptr_eq(&entry.client, &self.client)
            {
                entry.handles += 1;
                incremented = true;
            }
        }
        Self {
            pool: self.pool.clone(),
            key: self.key.clone(),
            client: Arc::clone(&self.client),
            timeout_ms: self.timeout_ms,
            released: AtomicBool::new(!incremented),
        }
    }
}

impl SharedProcessClient {
    pub fn plugin_id(&self) -> &str {
        self.client.plugin_id()
    }

    pub fn is_initialized(&self) -> bool {
        !self.released.load(Ordering::Acquire) && self.client.is_initialized()
    }

    /// 发送 JSON-RPC 请求（优先使用本句柄 `ProcessDecl.timeout_ms`，缺省为 [`DEFAULT_PROCESS_TIMEOUT_MS`]）。
    pub fn request(&self, method: &str, params: Value) -> Result<Value, PluginError> {
        let timeout_ms = self.timeout_ms.unwrap_or(DEFAULT_PROCESS_TIMEOUT_MS).max(1);
        self.request_with_timeout(method, params, Duration::from_millis(timeout_ms))
    }

    /// 发送带显式超时的 JSON-RPC 请求。
    pub fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, PluginError> {
        if self.released.load(Ordering::Acquire) {
            return Err(PluginError::Cancelled);
        }
        self.client.request_with_timeout(method, params, timeout)
    }

    /// 发送支持心跳续期的 JSON-RPC 请求（供 `background.run` 在 `host.task.progress` 到达时续期）。
    pub fn request_with_heartbeat(
        &self,
        method: &str,
        params: Value,
        inactivity_timeout: Duration,
        last_activity_elapsed: impl FnMut() -> Duration,
    ) -> Result<Value, PluginError> {
        if self.released.load(Ordering::Acquire) {
            return Err(PluginError::Cancelled);
        }
        self.client.request_with_heartbeat(
            method,
            params,
            inactivity_timeout,
            last_activity_elapsed,
        )
    }

    /// 停止底层 OS 进程以便下一次请求冷启动重建，但保留本句柄在进程池中的引用计数（供故障恢复 / 后台任务取消复用）。
    /// 若本句柄已释放（`shutdown`），则无操作。
    pub fn restart(&self) {
        if self.released.load(Ordering::Acquire) {
            return;
        }
        self.client.shutdown();
    }

    /// 释放当前句柄引用；仅当本句柄是该共享进程的最后一个持有者时停止进程并通知 broker。
    pub fn shutdown(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let to_shutdown = {
            let mut entries = self.pool.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.get_mut(&self.key)
                && Arc::ptr_eq(&entry.client, &self.client)
            {
                entry.handles = entry.handles.saturating_sub(1);
                if entry.handles == 0 {
                    entries.remove(&self.key).map(|e| e.client)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(client) = to_shutdown {
            client.shutdown();
        }
    }
}

impl Drop for SharedProcessClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 全局共享进程池。
pub fn global_process_pool() -> &'static ProcessPool {
    static POOL: OnceLock<ProcessPool> = OnceLock::new();
    POOL.get_or_init(ProcessPool::new)
}

/// 从全局共享进程池获取插件进程句柄（按 `(plugin_id, plugin_dir, command, args)` 复用同一进程）。
pub fn shared_process_client(
    plugin_id: &str,
    plugin_dir: &Path,
    decl: ProcessDecl,
    permissions: Option<Vec<PluginPermission>>,
) -> SharedProcessClient {
    global_process_pool().acquire(plugin_id, plugin_dir, decl, permissions)
}

/// 强制关闭全局共享进程池中指定插件的全部进程实例。
pub fn shutdown_plugin(plugin_id: &str) {
    global_process_pool().shutdown_plugin(plugin_id);
}

/// 强制关闭全局共享进程池中匹配 `plugin_id` 或 `plugin_dir` 的全部进程实例并等待退出。
pub fn shutdown_plugin_or_dir(plugin_id: &str, plugin_dir: Option<&Path>) {
    global_process_pool().shutdown_plugin_or_dir(plugin_id, plugin_dir);
}

/// 强制关闭全局共享进程池中的全部进程实例。
pub fn shutdown_all() {
    global_process_pool().shutdown_all();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    const SOCKET_HELPER: &str = r#"#!/usr/bin/env python3
import socket, struct, json, os, sys, time
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c:
            return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c:
            return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
"#;

    #[test]
    fn test_process_client_request_response_and_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = format!(
            "{SOCKET_HELPER}count = 0
for req in iter(read_msg, None):
    rid = req.get('id')
    method = req.get('method')
    if method == 'initialize':
        write_msg({{'jsonrpc': '2.0', 'id': rid, 'result': {{}}}})
        continue
    count += 1
    if count == 1:
        write_msg({{'jsonrpc': '2.0', 'id': rid, 'result': {{'ok': True}}}})
    else:
        write_msg({{'jsonrpc': '2.0', 'id': rid, 'error': {{'message': 'boom'}}}})
"
        );
        write_script(tmp.path(), "plugin.py", &script);
        let client = ProcessClient::new(
            "org.example.process",
            tmp.path(),
            ProcessDecl {
                command: "plugin.py".into(),
                timeout_ms: Some(5000),
                ..Default::default()
            },
        );
        let result = client.request("ping", json!({"n": 1})).unwrap();
        assert_eq!(result.get("ok").and_then(Value::as_bool), Some(true));
        let err = client.request("ping", json!({"n": 2})).unwrap_err();
        assert!(matches!(err, PluginError::RuntimeFault(_)));
        client.shutdown();
    }

    #[test]
    fn test_process_client_timeout_kills_process() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = format!(
            "{SOCKET_HELPER}time.sleep(30)
"
        );
        write_script(tmp.path(), "slow.py", &script);
        let client = ProcessClient::new(
            "org.example.slow",
            tmp.path(),
            ProcessDecl {
                command: "slow.py".into(),
                timeout_ms: Some(200),
                ..Default::default()
            },
        );
        let err = client.request("ping", json!({})).unwrap_err();
        assert!(matches!(err, PluginError::RuntimeTimeout { .. }));
    }

    #[test]
    fn test_shutdown_interrupts_blocked_initialize() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = format!("{SOCKET_HELPER}time.sleep(30)\n");
        write_script(tmp.path(), "slow_init.py", &script);
        let client = Arc::new(ProcessClient::new(
            "org.example.init",
            tmp.path(),
            ProcessDecl {
                command: "slow_init.py".into(),
                timeout_ms: Some(30_000),
                ..Default::default()
            },
        ));
        let worker = Arc::clone(&client);
        let handle = std::thread::spawn(move || worker.request("ping", json!({})));
        std::thread::sleep(Duration::from_millis(150));
        let start = Instant::now();
        client.shutdown();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "shutdown 被启动/握手阻塞: {:?}",
            start.elapsed()
        );
        let result = handle.join().unwrap();
        assert!(result.is_err(), "关闭后请求应失败: {result:?}");
    }

    #[test]
    fn test_shutdown_cancels_process_startup_accept() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_script(
            tmp.path(),
            "never_connect.py",
            "#!/usr/bin/env python3\nimport time\ntime.sleep(30)\n",
        );
        let client = Arc::new(ProcessClient::new(
            "org.example.noconnect",
            tmp.path(),
            ProcessDecl {
                command: "never_connect.py".into(),
                timeout_ms: Some(30_000),
                ..Default::default()
            },
        ));
        let worker = Arc::clone(&client);
        let handle = std::thread::spawn(move || worker.request("ping", json!({})));
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        client.shutdown();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "shutdown 被 accept 阻塞: {:?}",
            start.elapsed()
        );
        let result = handle.join().unwrap();
        assert!(result.is_err(), "取消后请求应失败: {result:?}");
    }

    #[test]
    fn test_process_pool_shares_single_process_refcounts_and_uses_explicit_permissions() {
        let tmp = tempfile::TempDir::new().unwrap();
        // 注意：故意不写 plugin.toml，验证显式传入 permissions 生效且无需重读清单。
        let script = format!(
            "{SOCKET_HELPER}next_id = 1
def call_host(method, params):
    global next_id
    rid = next_id
    next_id += 1
    write_msg({{'jsonrpc': '2.0', 'id': rid, 'method': method, 'params': params}})
    while True:
        msg = read_msg()
        if msg is None:
            raise RuntimeError('closed')
        if msg.get('id') == rid:
            return msg
for req in iter(read_msg, None):
    rid = req.get('id')
    method = req.get('method')
    if method == 'initialize':
        write_msg({{'jsonrpc': '2.0', 'id': rid, 'result': {{}}}})
    elif method == 'whoami':
        write_msg({{'jsonrpc': '2.0', 'id': rid, 'result': {{'pid': os.getpid(), 'argv': sys.argv[1:]}}}})
    elif method == 'check_perm':
        resp = call_host('host.library.list', {{}})
        write_msg({{'jsonrpc': '2.0', 'id': rid, 'result': {{'error': resp.get('error')}}}})
"
        );
        write_script(tmp.path(), "pool_plugin.py", &script);

        let pool = ProcessPool::new();
        let plugin_id = "org.example.pool.shared";
        let decl = ProcessDecl {
            command: "pool_plugin.py".into(),
            args: vec!["--mode".into(), "shared".into()],
            timeout_ms: Some(5000),
            ..Default::default()
        };

        let h1 = pool.acquire(plugin_id, tmp.path(), decl.clone(), Some(vec![]));
        let h2 = pool.acquire(plugin_id, tmp.path(), decl.clone(), Some(vec![]));
        assert_eq!(pool.active_process_count(), 1);
        assert_eq!(pool.handle_count(plugin_id), 2);

        let r1 = h1.request("whoami", json!({})).unwrap();
        let r2 = h2.request("whoami", json!({})).unwrap();
        assert_eq!(r1["pid"], r2["pid"], "同一插件多句柄必须共享同一 OS 进程");

        // 显式传入空权限应直接拒绝需要 photo.read 的 host.library.list（无需 plugin.toml）。
        let perm_res = h1.request("check_perm", json!({})).unwrap();
        let err_msg = perm_res["error"]["message"].as_str().unwrap_or("");
        assert!(
            err_msg.contains("未声明权限"),
            "显式权限快照未生效: {perm_res:?}"
        );

        let before = test_release_count(plugin_id);
        drop(h1);
        assert_eq!(pool.handle_count(plugin_id), 1);
        assert_eq!(pool.active_process_count(), 1);
        assert_eq!(
            test_release_count(plugin_id),
            before,
            "首个句柄释放时不得触发 broker release"
        );
        let r2_after = h2.request("whoami", json!({})).unwrap();
        assert_eq!(r2_after["pid"], r1["pid"], "剩余句柄必须继续复用原进程");

        drop(h2);
        assert_eq!(pool.handle_count(plugin_id), 0);
        assert_eq!(pool.active_process_count(), 0);
        assert_eq!(
            test_release_count(plugin_id),
            before + 1,
            "最后一个句柄释放时必须触发一次 broker release"
        );

        // 不同 args 应隔离为不同进程，shutdown_plugin 一次回收同 plugin_id 全部实例。
        let ha = pool.acquire(
            plugin_id,
            tmp.path(),
            ProcessDecl {
                command: "pool_plugin.py".into(),
                args: vec!["--mode".into(), "a".into()],
                timeout_ms: Some(5000),
                ..Default::default()
            },
            Some(vec![]),
        );
        let hb = pool.acquire(
            plugin_id,
            tmp.path(),
            ProcessDecl {
                command: "pool_plugin.py".into(),
                args: vec!["--mode".into(), "b".into()],
                timeout_ms: Some(5000),
                ..Default::default()
            },
            Some(vec![]),
        );
        assert_eq!(pool.active_process_count(), 2);
        assert_ne!(
            ha.request("whoami", json!({})).unwrap()["pid"],
            hb.request("whoami", json!({})).unwrap()["pid"]
        );
        pool.shutdown_plugin(plugin_id);
        assert_eq!(pool.active_process_count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn test_resolve_plugin_command_appends_exe_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("photo-plugin-vision.exe");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(
            resolve_plugin_command(tmp.path(), "bin/photo-plugin-vision"),
            exe
        );
        // 文件名含点号时不截断扩展名，追加 .exe
        let dotted = bin_dir.join("tool.v1.exe");
        std::fs::write(&dotted, b"").unwrap();
        assert_eq!(resolve_plugin_command(tmp.path(), "bin/tool.v1"), dotted);
    }
}
