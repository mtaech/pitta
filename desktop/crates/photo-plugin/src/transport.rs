//! 原生插件传输层：本地 Socket 上的长度前缀 JSON-RPC 2.0 帧。
//!
//! - 帧格式：4 字节大端长度 + UTF-8 JSON 数据。
//! - Unix 平台使用 Unix Domain Socket；其他平台回退到本机回环 TCP。
//! - 宿主与插件、宿主与推理服务共用同一套帧格式。

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// 单帧最大字节数（256 MiB）。
pub const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;
/// 回环 TCP 连接首帧握手方法名。
pub const HANDSHAKE_METHOD: &str = "pitta.handshake";
/// 回环 TCP 首帧握手读取/写入超时。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// 插件侧 `HostClient` 缓存的对端请求上限。
const MAX_DEFERRED_HOST_REQUESTS: usize = 64;
/// 单个连接上同时执行的对端请求上限（含通知）。
const MAX_HOST_REQUEST_CONCURRENCY: usize = 16;
/// 单帧写入默认超时，防止对端停读导致写锁永久阻塞。
const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// 插件侧 [`HostCaller::request`] 的默认超时（高于推理服务 900s 长任务上限）。
pub const DEFAULT_HOST_CALL_TIMEOUT: Duration = Duration::from_secs(960);
/// Unix Domain Socket 路径保守字节上限（macOS 104 / Linux 108 含 NUL）。
#[cfg(unix)]
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;
/// 小帧合并写入阈值（64 KiB 以内合并帧头与帧体，减少系统调用）。
const SMALL_FRAME_COALESCE_BYTES: usize = 64 * 1024;

/// 传输层错误。
#[derive(Debug)]
pub enum RpcError {
    Timeout,
    Closed,
    Remote(String),
    Io(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => write!(f, "请求超时"),
            Self::Closed => write!(f, "连接已关闭"),
            Self::Remote(msg) => write!(f, "{msg}"),
            Self::Io(msg) => write!(f, "IO 错误: {msg}"),
        }
    }
}

impl std::error::Error for RpcError {}

/// 写入一个长度前缀 JSON 帧。
pub fn write_frame<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("帧超过最大限制: {} > {MAX_FRAME_BYTES}", bytes.len()),
        ));
    }
    let header = (bytes.len() as u32).to_be_bytes();
    if bytes.len() <= SMALL_FRAME_COALESCE_BYTES {
        let mut framed = Vec::with_capacity(4 + bytes.len());
        framed.extend_from_slice(&header);
        framed.extend_from_slice(&bytes);
        writer.write_all(&framed)?;
    } else {
        writer.write_all(&header)?;
        writer.write_all(&bytes)?;
    }
    writer.flush()
}

/// 读取一个长度前缀 JSON 帧；流结束时返回 `Ok(None)`。
pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut len_buf = [0u8; 4];
    let mut filled = 0usize;
    while filled < 4 {
        match reader.read(&mut len_buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "帧头被截断"));
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("非法帧长度: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let value = serde_json::from_slice(&buf).map_err(io::Error::other)?;
    Ok(Some(value))
}

/// 生成一次性回环连接令牌（32 字节随机数的十六进制编码）。
pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes);
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn fill_random(out: &mut [u8]) {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        if let Ok(mut file) = std::fs::File::open("/dev/urandom")
            && file.read_exact(out).is_ok()
        {
            return;
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            #[link_name = "SystemFunction036"]
            fn rtl_gen_random(buffer: *mut u8, len: u32) -> u8;
        }
        // SAFETY: 调用系统随机源填充调用方提供的缓冲区。
        if unsafe { rtl_gen_random(out.as_mut_ptr(), out.len() as u32) } != 0 {
            return;
        }
    }
    // 兜底：混合时间、进程与计数哈希，避免无随机源时返回固定值。
    static FALLBACK_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = FALLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
    let seed = format!(
        "{}:{}:{seq}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    );
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let digest = hasher.finalize();
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = digest[i % digest.len()];
    }
}

/// 本地 Socket 数据流。
#[derive(Debug)]
pub enum SocketStream {
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    Tcp(TcpStream),
}

impl SocketStream {
    /// 连接端点。Unix 为 socket 路径；其他平台为 `tcp://ip:port`。
    pub fn connect(endpoint: &str) -> io::Result<Self> {
        if let Some(rest) = endpoint.strip_prefix("tcp://") {
            let addr: SocketAddr = rest.parse().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("非法 TCP 端点 {rest}: {e}"),
                )
            })?;
            let stream = TcpStream::connect(addr)?;
            let _ = stream.set_nodelay(true);
            return Ok(Self::Tcp(stream));
        }
        #[cfg(unix)]
        {
            let stream = std::os::unix::net::UnixStream::connect(endpoint)?;
            Ok(Self::Unix(stream))
        }
        #[cfg(not(unix))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "非 Unix 平台仅支持 tcp:// 端点",
            ))
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => Ok(Self::Unix(stream.try_clone()?)),
            Self::Tcp(stream) => Ok(Self::Tcp(stream.try_clone()?)),
        }
    }

    /// 设置读取超时；握手阶段限制对端发送首帧的时间。
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout),
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
        }
    }

    /// 设置写入超时；防止对端停止读取导致写线程永久挂起。
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_write_timeout(timeout),
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
        }
    }

    /// 关闭双向连接：使阻塞中的读取与写入立即返回错误。
    pub fn shutdown(&self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.shutdown(Shutdown::Both),
            Self::Tcp(stream) => stream.shutdown(Shutdown::Both),
        }
    }
}

impl Read for SocketStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buf),
            Self::Tcp(stream) => stream.read(buf),
        }
    }
}

impl Write for SocketStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buf),
            Self::Tcp(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
        }
    }
}

/// 宿主和推理服务使用的本地 Socket 监听器。
pub enum SocketListener {
    #[cfg(unix)]
    Unix {
        path: PathBuf,
        listener: std::os::unix::net::UnixListener,
    },
    Tcp {
        listener: TcpListener,
    },
}

impl SocketListener {
    /// 按端点字符串绑定：`tcp://ip:port` 或 Unix socket 路径。
    pub fn bind_endpoint(endpoint: &str) -> io::Result<Self> {
        if let Some(rest) = endpoint.strip_prefix("tcp://") {
            let addr: SocketAddr = rest.parse().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("非法 TCP 端点 {rest}: {e}"),
                )
            })?;
            let listener = TcpListener::bind(addr)?;
            listener.set_nonblocking(true)?;
            return Ok(Self::Tcp { listener });
        }
        Self::bind(Path::new(endpoint))
    }

    /// 绑定监听器。Unix 使用传入路径（最大约 100 字节）；其他平台自动绑定回环端口。
    pub fn bind(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            if path.exists() {
                let _ = std::fs::remove_file(path);
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let listener = std::os::unix::net::UnixListener::bind(path)?;
            listener.set_nonblocking(true)?;
            Ok(Self::Unix {
                path: path.to_path_buf(),
                listener,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            let listener = TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            Ok(Self::Tcp { listener })
        }
    }

    pub fn endpoint(&self) -> String {
        match self {
            #[cfg(unix)]
            Self::Unix { path, .. } => path.to_string_lossy().into_owned(),
            Self::Tcp { listener } => listener
                .local_addr()
                .map(|addr| format!("tcp://{addr}"))
                .unwrap_or_default(),
        }
    }

    /// 非阻塞接受一个连接；暂无连接时返回 `Ok(None)`。
    pub fn accept(&self) -> io::Result<Option<SocketStream>> {
        match self {
            #[cfg(unix)]
            Self::Unix { listener, .. } => match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    Ok(Some(SocketStream::Unix(stream)))
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            },
            Self::Tcp { listener } => match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    let _ = stream.set_nodelay(true);
                    Ok(Some(SocketStream::Tcp(stream)))
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            },
        }
    }
}

/// 插件侧宿主服务客户端：全双工多路复用 Socket，支持并发 `host.*` 请求/通知与无头阻塞接收宿主插件调用。
#[derive(Debug)]
pub struct HostClient {
    writer: Arc<Mutex<SocketStream>>,
    shutdown_stream: SocketStream,
    pending: Arc<Mutex<ConnState>>,
    incoming: Arc<(Mutex<HostIncomingState>, Condvar)>,
    next_id: AtomicU64,
}

#[derive(Debug)]
struct HostIncomingState {
    queue: VecDeque<Value>,
    closed: bool,
}

impl Drop for HostClient {
    fn drop(&mut self) {
        self.close();
    }
}

impl HostClient {
    /// 从 `PITTA_SOCKET` 环境变量读取端点并连接。
    pub fn from_env() -> io::Result<Self> {
        let endpoint = std::env::var("PITTA_SOCKET")
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "缺少 PITTA_SOCKET 环境变量"))?;
        let token = std::env::var("PITTA_TOKEN").ok();
        Self::connect_with_token(&endpoint, token.as_deref())
    }

    pub fn connect(endpoint: &str) -> io::Result<Self> {
        Self::connect_with_token(endpoint, None)
    }

    /// 连接宿主端点；`token` 非空时先发送首帧握手鉴权（回环 TCP 使用）。
    pub fn connect_with_token(endpoint: &str, token: Option<&str>) -> io::Result<Self> {
        let mut stream = SocketStream::connect(endpoint)?;
        if let Some(token) = token {
            client_handshake(&mut stream, token)?;
        }
        Self::from_stream(stream)
    }

    /// 基于已连接的 [`SocketStream`] 初始化全双工客户端并启动后台读取循环。
    pub fn from_stream(stream: SocketStream) -> io::Result<Self> {
        let _ = stream.set_write_timeout(Some(DEFAULT_WRITE_TIMEOUT));
        let mut reader = stream.try_clone()?;
        let shutdown_stream = stream.try_clone()?;
        let writer = Arc::new(Mutex::new(stream));
        let pending = Arc::new(Mutex::new(ConnState {
            pending: HashMap::new(),
            closed: false,
        }));
        let incoming = Arc::new((
            Mutex::new(HostIncomingState {
                queue: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));

        let r_writer = Arc::clone(&writer);
        let r_pending = Arc::clone(&pending);
        let r_incoming = Arc::clone(&incoming);
        thread::Builder::new()
            .name("plugin-host-client-reader".into())
            .spawn(move || {
                loop {
                    let message = match read_frame(&mut reader) {
                        Ok(Some(value)) => value,
                        Ok(None) | Err(_) => break,
                    };
                    if message.get("method").is_some() {
                        let mut dropped_responses = Vec::new();
                        {
                            let (lock, cv) = &*r_incoming;
                            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                            st.queue.push_back(message);
                            while st.queue.len() > MAX_DEFERRED_HOST_REQUESTS {
                                if let Some(dropped) = st.queue.pop_front()
                                    && let Some(dropped_id) = dropped.get("id").cloned()
                                {
                                    dropped_responses.push(json!({
                                        "jsonrpc": "2.0",
                                        "id": dropped_id,
                                        "error": {"code": -32001, "message": "宿主请求队列溢出"},
                                    }));
                                }
                            }
                            cv.notify_one();
                        }
                        if !dropped_responses.is_empty() {
                            let mut guard = r_writer.lock().unwrap_or_else(|e| e.into_inner());
                            for resp in dropped_responses {
                                let _ = write_frame(&mut *guard, &resp);
                            }
                        }
                        continue;
                    }
                    let Some(id) = message.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    let sender = r_pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .pending
                        .remove(&id);
                    if let Some(sender) = sender {
                        let result = if let Some(error) = message.get("error") {
                            let text = error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("宿主服务返回错误")
                                .to_string();
                            Err(RpcError::Remote(text))
                        } else {
                            Ok(message.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = sender.send(result);
                    }
                }
                let drained = {
                    let mut st = r_pending.lock().unwrap_or_else(|e| e.into_inner());
                    st.closed = true;
                    std::mem::take(&mut st.pending)
                };
                for (_, tx) in drained {
                    let _ = tx.send(Err(RpcError::Closed));
                }
                let (lock, cv) = &*r_incoming;
                lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                cv.notify_all();
            })
            .map_err(|e| io::Error::other(format!("启动 HostClient 读取线程失败: {e}")))?;

        Ok(Self {
            writer,
            shutdown_stream,
            pending,
            incoming,
            next_id: AtomicU64::new(1),
        })
    }

    pub fn close(&self) {
        let drained = {
            let mut st = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            std::mem::take(&mut st.pending)
        };
        for (_, tx) in drained {
            let _ = tx.send(Err(RpcError::Closed));
        }
        {
            let (lock, cv) = &*self.incoming;
            lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
            cv.notify_all();
        }
        let _ = self.shutdown_stream.shutdown();
    }

    /// 获取下一个宿主发来的请求（带 `method`）。连接关闭且队列排空时返回 `Ok(None)`。
    pub fn next_request(&self) -> io::Result<Option<Value>> {
        let (lock, cv) = &*self.incoming;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(value) = st.queue.pop_front() {
                if value.get("method").is_some() {
                    return Ok(Some(value));
                }
                continue;
            }
            if st.closed {
                return Ok(None);
            }
            st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// 非阻塞尝试获取下一个宿主请求。
    pub fn try_next_request(&self) -> Option<Value> {
        let (lock, _) = &*self.incoming;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(value) = st.queue.pop_front() {
            if value.get("method").is_some() {
                return Some(value);
            }
        }
        None
    }

    /// 向宿主服务发起请求并等待响应（不阻塞并行进入的对端请求接收）。
    pub fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.request_with_timeout(method, params, DEFAULT_HOST_CALL_TIMEOUT)
    }

    /// 向宿主服务发起带显式超时的请求。
    pub fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst).max(1);
        let (tx, rx) = mpsc::channel();
        {
            let mut st = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return Err(RpcError::Closed);
            }
            st.pending.insert(id, tx);
        }
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let write_res = {
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            write_frame(&mut *guard, &request)
        };
        if let Err(e) = write_res {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .remove(&id);
            self.close();
            return Err(RpcError::Io(e.to_string()));
        }
        match rx.recv_timeout(timeout.max(Duration::from_millis(1))) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending
                    .remove(&id);
                Err(RpcError::Timeout)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(RpcError::Closed),
        }
    }

    /// 发送通知（无响应）。
    pub fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        let message = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *guard, &message).map_err(|e| RpcError::Io(e.to_string()))
    }

    /// 回应宿主请求。
    pub fn respond(&self, id: &Value, result: Result<Value, String>) -> io::Result<()> {
        let message = match result {
            Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
            Err(text) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32000, "message": text},
            }),
        };
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *guard, &message)
    }

    /// 推送动作动态展示更新（`host.ui.update_actions`）。
    pub fn update_actions(
        &self,
        presentations: &[crate::ActionPresentation],
    ) -> Result<(), RpcError> {
        self.request(
            "host.ui.update_actions",
            json!({ "presentations": presentations }),
        )
        .map(|_| ())
    }

    /// 主动通知宿主使某个 UI 槽位缓存失效（`host.ui.invalidate_slot`）。
    pub fn invalidate_slot(&self, slot_id: Option<&str>) -> Result<(), RpcError> {
        self.request("host.ui.invalidate_slot", json!({ "slotId": slot_id }))
            .map(|_| ())
    }
}

/// 在临时目录下原子创建仅当前用户可访问的私有 Socket 目录（Unix `0o700`），
/// 并在 Unix 路径超过 `sun_path` 保守上限（96 字节）时自动回退到更短路径（`/tmp`）。
pub(crate) fn create_private_socket_dir(
    prefix: &str,
    sock_name: &str,
    seq: &AtomicU64,
) -> io::Result<(PathBuf, PathBuf)> {
    create_private_socket_dir_in(&std::env::temp_dir(), prefix, sock_name, seq)
}

pub(crate) fn create_private_socket_dir_in(
    preferred_base: &Path,
    prefix: &str,
    sock_name: &str,
    seq: &AtomicU64,
) -> io::Result<(PathBuf, PathBuf)> {
    let pid = std::process::id();
    for _ in 0..32 {
        let id = seq.fetch_add(1, Ordering::Relaxed);
        let dir_name = format!("{prefix}-{pid}-{id}");
        let (base_dir, chosen_name) =
            choose_socket_base(preferred_base, &dir_name, sock_name, pid, id);
        let socket_dir = base_dir.join(chosen_name);
        let create_res = create_exclusive_private_dir(&socket_dir);
        match create_res {
            Ok(()) => {
                let socket_path = socket_dir.join(sock_name);
                return Ok((socket_dir, socket_path));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "无法分配唯一的插件 Socket 目录",
    ))
}

fn choose_socket_base(
    preferred_base: &Path,
    dir_name: &str,
    sock_name: &str,
    pid: u32,
    id: u64,
) -> (PathBuf, String) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let full = preferred_base.join(dir_name).join(sock_name);
        if full.as_os_str().as_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
            return (preferred_base.to_path_buf(), dir_name.to_string());
        }
        let short_name = format!("pt-{pid}-{id}");
        let short_in_preferred = preferred_base.join(&short_name).join(sock_name);
        if short_in_preferred.as_os_str().as_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
            return (preferred_base.to_path_buf(), short_name);
        }
        (PathBuf::from("/tmp"), short_name)
    }
    #[cfg(not(unix))]
    {
        let _ = (sock_name, pid, id);
        (preferred_base.to_path_buf(), dir_name.to_string())
    }
}

fn create_exclusive_private_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new().mode(0o700).create(dir)?;
        // 即使进程 umask 异常也保证权限精确为 0o700。
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::DirBuilder::new().create(dir)
    }
}

/// 客户端发送首帧握手并校验响应（回环 TCP 使用）。
pub fn client_handshake(stream: &mut SocketStream, token: &str) -> io::Result<()> {
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
    let result = (|| -> io::Result<()> {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": HANDSHAKE_METHOD,
            "params": { "token": token },
        });
        write_frame(stream, &request)?;
        let response = read_frame(stream)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "握手连接已关闭"))?;
        if let Some(error) = response.get("error") {
            let text = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("对端拒绝握手");
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                text.to_string(),
            ));
        }
        Ok(())
    })();
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    result
}

/// 服务端校验对端首帧握手（回环 TCP 使用）；成功后连接进入常规 JSON-RPC 通信。
pub fn accept_handshake(stream: &mut SocketStream, expected_token: &str) -> io::Result<()> {
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
    let result = (|| -> io::Result<()> {
        let message = read_frame(stream)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "握手连接已关闭"))?;
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let token = message
            .get("params")
            .and_then(|params| params.get("token"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let id = message.get("id").cloned();
        if method != HANDSHAKE_METHOD
            || !constant_time_eq(token.as_bytes(), expected_token.as_bytes())
        {
            if let Some(id) = id {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32001, "message": "握手鉴权失败"},
                });
                let _ = write_frame(stream, &response);
            }
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "握手鉴权失败",
            ));
        }
        if let Some(id) = id {
            let response = json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}});
            write_frame(stream, &response)?;
        }
        Ok(())
    })();
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    result
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 连接共享状态：待响应请求表与关闭标志在同一把锁内变更，消除关闭与发请求的竞态。
#[derive(Debug)]
struct ConnState {
    pending: HashMap<u64, Sender<Result<Value, RpcError>>>,
    closed: bool,
}

/// 插件侧线程安全全双工宿主调用句柄：可在并发处理线程中随时发起 `host.*` 请求与通知。
#[derive(Clone, Debug)]
pub struct HostCaller {
    connection: Arc<RpcConnection>,
    default_timeout: Duration,
}

impl HostCaller {
    pub fn new(connection: Arc<RpcConnection>) -> Self {
        Self {
            connection,
            default_timeout: DEFAULT_HOST_CALL_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    /// 向宿主发起 JSON-RPC 请求并等待响应（默认超时 [`DEFAULT_HOST_CALL_TIMEOUT`]）。
    pub fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.connection
            .request(method, params, self.default_timeout)
    }

    /// 向宿主发起带显式超时的 JSON-RPC 请求。
    pub fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        self.connection.request(method, params, timeout)
    }

    /// 向宿主发送 JSON-RPC 通知（无响应）。
    pub fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        self.connection.notify(method, params)
    }

    /// 推送动作动态展示更新（`host.ui.update_actions`）。
    pub fn update_actions(
        &self,
        presentations: &[crate::ActionPresentation],
    ) -> Result<(), RpcError> {
        self.request(
            "host.ui.update_actions",
            json!({ "presentations": presentations }),
        )
        .map(|_| ())
    }

    /// 主动通知宿主使某个 UI 槽位缓存失效（`host.ui.invalidate_slot`）。
    pub fn invalidate_slot(&self, slot_id: Option<&str>) -> Result<(), RpcError> {
        self.request("host.ui.invalidate_slot", json!({ "slotId": slot_id }))
            .map(|_| ())
    }

    pub fn is_closed(&self) -> bool {
        self.connection.is_closed()
    }
}

/// 双向 JSON-RPC 连接：既用于宿主侧（[`RpcConnection::new`]），也用于插件侧全双工服务端（[`RpcConnection::serve_from_env`]）。
pub struct RpcConnection {
    writer: Arc<Mutex<SocketStream>>,
    /// 与 `writer` 共享同一底层连接的独立句柄，仅用于主动 shutdown，避免等待写锁。
    shutdown_stream: SocketStream,
    state: Mutex<ConnState>,
    next_id: AtomicU64,
}

impl std::fmt::Debug for RpcConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcConnection")
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl RpcConnection {
    fn from_stream(
        stream: SocketStream,
    ) -> io::Result<(Arc<Self>, SocketStream, Arc<Mutex<SocketStream>>)> {
        let _ = stream.set_write_timeout(Some(DEFAULT_WRITE_TIMEOUT));
        let reader = stream.try_clone()?;
        let shutdown_stream = stream.try_clone()?;
        let writer = Arc::new(Mutex::new(stream));
        let connection = Arc::new(Self {
            writer: Arc::clone(&writer),
            shutdown_stream,
            state: Mutex::new(ConnState {
                pending: HashMap::new(),
                closed: false,
            }),
            next_id: AtomicU64::new(1),
        });
        Ok((connection, reader, writer))
    }

    /// 宿主侧创建连接并启动后台读取线程；`handler` 处理对端发来的请求（如 `host.*`）。
    pub fn new<F>(stream: SocketStream, handler: F) -> io::Result<Arc<Self>>
    where
        F: Fn(String, Value) -> Result<Value, String> + Send + Sync + 'static,
    {
        let (connection, reader, writer) = Self::from_stream(stream)?;
        let thread_connection = Arc::clone(&connection);
        let wrapped: Arc<dyn Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync> =
            Arc::new(move |_caller, method, params| handler(method, params));
        let thread_writer = Arc::clone(&writer);
        thread::Builder::new()
            .name("plugin-rpc-reader".into())
            .spawn(move || {
                reader_loop(
                    reader,
                    thread_connection,
                    thread_writer,
                    wrapped,
                    "plugin-rpc-worker",
                );
            })
            .map_err(|e| io::Error::other(format!("启动 RPC 读取线程失败: {e}")))?;
        Ok(connection)
    }

    /// 插件侧全双工并发服务端入口：
    /// 1. 读取 `PITTA_SOCKET` 与可选 `PITTA_TOKEN` 环境变量并连接宿主（必要时完成首帧握手）；
    /// 2. 启动后台 stdin EOF 看门狗线程（宿主退出后自动 `std::process::exit(0)`）；
    /// 3. 运行全双工读取与有界并发工作线程池，保证 `ui.render`/`ui.event` 不被 `background.run` 阻塞；
    /// 4. 阻塞直到连接关闭。
    pub fn serve_from_env<F>(handler: F) -> io::Result<()>
    where
        F: Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync + 'static,
    {
        let endpoint = std::env::var("PITTA_SOCKET")
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "缺少 PITTA_SOCKET 环境变量"))?;
        let token = std::env::var("PITTA_TOKEN").ok();
        let mut stream = SocketStream::connect(&endpoint)?;
        if let Some(token) = token.as_deref() {
            client_handshake(&mut stream, token)?;
        }
        spawn_stdin_eof_watchdog();
        Self::serve_stream(stream, handler)
    }

    /// 连接指定端点并运行全双工并发服务端循环，直到连接关闭（不启动 stdin 看门狗，便于测试）。
    pub fn connect_and_serve<F>(endpoint: &str, token: Option<&str>, handler: F) -> io::Result<()>
    where
        F: Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync + 'static,
    {
        let mut stream = SocketStream::connect(endpoint)?;
        if let Some(token) = token {
            client_handshake(&mut stream, token)?;
        }
        Self::serve_stream(stream, handler)
    }

    /// 在已有连接上运行全双工并发服务端循环，阻塞直到对端关闭连接。
    pub fn serve_stream<F>(stream: SocketStream, handler: F) -> io::Result<()>
    where
        F: Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync + 'static,
    {
        let (connection, reader, writer) = Self::from_stream(stream)?;
        let handler: Arc<dyn Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync> =
            Arc::new(handler);
        reader_loop(reader, connection, writer, handler, "plugin-srv-worker");
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    /// 主动关闭连接：置关闭标志、唤醒全部等待请求，并关闭双向数据流使读取线程退出。
    pub fn close(&self) {
        let pending = self.take_pending_and_mark_closed();
        for (_, sender) in pending {
            let _ = sender.send(Err(RpcError::Closed));
        }
        let _ = self.shutdown_stream.shutdown();
    }

    /// 发送请求并等待响应。
    pub fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let start = std::time::Instant::now();
        self.request_with_heartbeat(method, params, timeout, move || start.elapsed())
    }

    /// 发送请求并按心跳无活动窗口等待响应：每次到达等待边界前调用 `last_activity_elapsed()`，
    /// 若最近收到心跳（如 `host.task.progress`）距今仍小于 `inactivity_timeout` 则继续等待。
    pub fn request_with_heartbeat(
        &self,
        method: &str,
        params: Value,
        inactivity_timeout: Duration,
        mut last_activity_elapsed: impl FnMut() -> Duration,
    ) -> Result<Value, RpcError> {
        let inactivity_timeout = inactivity_timeout.max(Duration::from_millis(1));
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err(RpcError::Closed);
            }
            state.pending.insert(id, tx);
        }
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let write_timeout = inactivity_timeout
            .min(DEFAULT_WRITE_TIMEOUT)
            .max(Duration::from_millis(1));
        let write_res = {
            let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writer.set_write_timeout(Some(write_timeout));
            let res = write_frame(&mut *writer, &request);
            let _ = writer.set_write_timeout(Some(DEFAULT_WRITE_TIMEOUT));
            res
        };
        if let Err(e) = write_res {
            let is_timeout = matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            );
            let was_closed = self.is_closed();
            // 写入失败或中途超时可能破坏长度前缀帧边界，立即关闭连接避免帧错位。
            self.close();
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .remove(&id);
            if was_closed {
                return Err(RpcError::Closed);
            }
            if is_timeout {
                return Err(RpcError::Timeout);
            }
            return Err(RpcError::Io(e.to_string()));
        }
        loop {
            let remaining = inactivity_timeout.saturating_sub(last_activity_elapsed());
            if remaining.is_zero() {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending
                    .remove(&id);
                return Err(RpcError::Timeout);
            }
            match rx.recv_timeout(remaining) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if last_activity_elapsed() >= inactivity_timeout {
                        self.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pending
                            .remove(&id);
                        return Err(RpcError::Timeout);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(RpcError::Closed),
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        if self.is_closed() {
            return Err(RpcError::Closed);
        }
        let message = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let res = {
            let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            write_frame(&mut *writer, &message)
        };
        if let Err(e) = res {
            let is_timeout = matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            );
            let was_closed = self.is_closed();
            self.close();
            if was_closed {
                return Err(RpcError::Closed);
            }
            if is_timeout {
                return Err(RpcError::Timeout);
            }
            return Err(RpcError::Io(e.to_string()));
        }
        Ok(())
    }

    /// 在同一把锁内置关闭标志并取走待响应请求表。
    fn take_pending_and_mark_closed(&self) -> HashMap<u64, Sender<Result<Value, RpcError>>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        std::mem::take(&mut state.pending)
    }

    fn mark_closed(&self) {
        let pending = self.take_pending_and_mark_closed();
        for (_, sender) in pending {
            let _ = sender.send(Err(RpcError::Closed));
        }
    }
}

fn spawn_stdin_eof_watchdog() {
    let _ = thread::Builder::new()
        .name("plugin-stdin-watchdog".into())
        .spawn(|| {
            let mut stdin = io::stdin();
            let mut buf = [0u8; 256];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            std::process::exit(0);
        });
}

type PoolJob = Box<dyn FnOnce() + Send + 'static>;

enum DispatchError {
    Overloaded,
    Closed,
    SpawnFailed(io::Error),
}

struct PoolState {
    queue: VecDeque<PoolJob>,
    live_workers: usize,
    idle_workers: usize,
    inflight: usize,
    closed: bool,
}

/// 有界可复用工作线程池：按需惰性扩容至 `max_workers`，连接关闭时全部工作线程有序退出。
struct WorkerPool {
    state: Mutex<PoolState>,
    cv: Condvar,
    max_workers: usize,
    thread_name: &'static str,
}

struct PoolInflightGuard {
    pool: Arc<WorkerPool>,
}

impl Drop for PoolInflightGuard {
    fn drop(&mut self) {
        let mut state = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
        state.inflight = state.inflight.saturating_sub(1);
    }
}

impl WorkerPool {
    fn new(max_workers: usize, thread_name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PoolState {
                queue: VecDeque::new(),
                live_workers: 0,
                idle_workers: 0,
                inflight: 0,
                closed: false,
            }),
            cv: Condvar::new(),
            max_workers: max_workers.max(1),
            thread_name,
        })
    }

    fn try_dispatch(self: &Arc<Self>, job: PoolJob) -> Result<(), DispatchError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(DispatchError::Closed);
        }
        if state.inflight >= self.max_workers {
            return Err(DispatchError::Overloaded);
        }
        state.inflight += 1;
        state.queue.push_back(job);
        if state.idle_workers == 0 && state.live_workers < self.max_workers {
            state.live_workers += 1;
            let pool = Arc::clone(self);
            if let Err(err) = thread::Builder::new()
                .name(self.thread_name.into())
                .spawn(move || worker_main(pool))
            {
                state.live_workers -= 1;
                state.inflight -= 1;
                state.queue.pop_back();
                return Err(DispatchError::SpawnFailed(err));
            }
        }
        self.cv.notify_one();
        Ok(())
    }

    fn shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        self.cv.notify_all();
    }
}

fn worker_main(pool: Arc<WorkerPool>) {
    loop {
        let job = {
            let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = state.queue.pop_front() {
                    break Some(job);
                }
                if state.closed {
                    state.live_workers = state.live_workers.saturating_sub(1);
                    break None;
                }
                state.idle_workers += 1;
                state = pool.cv.wait(state).unwrap_or_else(|e| e.into_inner());
                state.idle_workers = state.idle_workers.saturating_sub(1);
            }
        };
        let Some(job) = job else {
            break;
        };
        let _guard = PoolInflightGuard {
            pool: Arc::clone(&pool),
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
}

fn send_response_frame(connection: &RpcConnection, writer: &Mutex<SocketStream>, frame: &Value) {
    let res = {
        let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *guard, frame)
    };
    if let Err(err) = res {
        tracing::debug!("写入 RPC 响应帧失败，关闭连接: {err}");
        connection.close();
    }
}

fn reader_loop(
    mut reader: SocketStream,
    connection: Arc<RpcConnection>,
    writer: Arc<Mutex<SocketStream>>,
    handler: Arc<dyn Fn(HostCaller, String, Value) -> Result<Value, String> + Send + Sync>,
    worker_thread_name: &'static str,
) {
    let pool = WorkerPool::new(MAX_HOST_REQUEST_CONCURRENCY, worker_thread_name);
    let caller = HostCaller::new(Arc::clone(&connection));
    loop {
        let message = match read_frame(&mut reader) {
            Ok(Some(value)) => value,
            Ok(None) => break,
            Err(err) => {
                tracing::debug!("RPC 读取结束: {err}");
                break;
            }
        };
        if message.get("method").is_some() {
            let method = message
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let id = message.get("id").cloned();
            let handler = Arc::clone(&handler);
            let thread_writer = Arc::clone(&writer);
            let thread_conn = Arc::clone(&connection);
            let thread_caller = caller.clone();
            let request_id = id.clone();
            let dispatch_result = pool.try_dispatch(Box::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    handler(thread_caller, method, params)
                }))
                .unwrap_or_else(|_| Err("宿主服务处理异常".to_string()));
                if let Some(id) = id {
                    let response = match result {
                        Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
                        Err(text) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32000, "message": text},
                        }),
                    };
                    send_response_frame(&thread_conn, &thread_writer, &response);
                }
            }));
            if let Err(err) = dispatch_result {
                if let Some(id) = request_id {
                    let (code, msg) = match err {
                        DispatchError::Overloaded => (-32001, "宿主服务并发超限".to_string()),
                        DispatchError::Closed => (-32001, "连接已关闭".to_string()),
                        DispatchError::SpawnFailed(e) => {
                            (-32000, format!("宿主服务线程启动失败: {e}"))
                        }
                    };
                    let response = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": code, "message": msg},
                    });
                    send_response_frame(&connection, &writer, &response);
                }
            }
            continue;
        }
        let Some(id) = message.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let sender = connection
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .remove(&id);
        let Some(sender) = sender else {
            continue;
        };
        let result = if let Some(error) = message.get("error") {
            let text = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("对端返回错误")
                .to_string();
            Err(RpcError::Remote(text))
        } else {
            Ok(message.get("result").cloned().unwrap_or(Value::Null))
        };
        let _ = sender.send(result);
    }
    pool.shutdown();
    connection.mark_closed();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    #[test]
    fn test_rpc_connection_close_wakes_pending_requests() {
        let (host_end, _peer_end) = UnixStream::pair().unwrap();
        let connection =
            RpcConnection::new(SocketStream::Unix(host_end), |_, _| Ok(Value::Null)).unwrap();
        let (tx, rx) = mpsc::channel();
        let requester = {
            let connection = Arc::clone(&connection);
            thread::spawn(move || {
                let _ =
                    tx.send(connection.request("host.slow", Value::Null, Duration::from_secs(30)));
            })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while connection
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .is_empty()
        {
            assert!(Instant::now() < deadline, "请求未进入待响应表");
            thread::sleep(Duration::from_millis(5));
        }
        connection.close();
        let result = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("close 未唤醒等待中的请求");
        assert!(matches!(result, Err(RpcError::Closed)));
        assert!(connection.is_closed());
        assert!(matches!(
            connection.request("host.after", Value::Null, Duration::from_millis(50)),
            Err(RpcError::Closed)
        ));
        requester.join().unwrap();
    }

    #[test]
    fn test_rpc_connection_limits_concurrent_requests() {
        let (host_end, peer_end) = UnixStream::pair().unwrap();
        peer_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut peer_write = SocketStream::Unix(peer_end.try_clone().unwrap());
        let mut peer_read = SocketStream::Unix(peer_end);
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let handler_started = Arc::clone(&started);
        let handler_release = Arc::clone(&release);
        let connection =
            RpcConnection::new(SocketStream::Unix(host_end), move |_method, _params| {
                handler_started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (lock, condvar) = &*handler_release;
                let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*released {
                    released = condvar.wait(released).unwrap_or_else(|e| e.into_inner());
                }
                Ok(json!({"ok": true}))
            })
            .unwrap();
        for id in 1..=17u64 {
            write_frame(
                &mut peer_write,
                &json!({"jsonrpc": "2.0", "id": id, "method": "host.slow", "params": {}}),
            )
            .unwrap();
        }
        // 第 17 个请求越限，应立即收到并发超限错误。
        let response = read_frame(&mut peer_read).unwrap().unwrap();
        assert_eq!(response["id"], json!(17));
        assert_eq!(response["error"]["code"], json!(-32001));
        assert_eq!(response["error"]["message"], json!("宿主服务并发超限"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while started.load(std::sync::atomic::Ordering::SeqCst) < 16 {
            assert!(Instant::now() < deadline, "并发上限内的请求未全部启动");
            thread::sleep(Duration::from_millis(5));
        }
        {
            let (lock, condvar) = &*release;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            condvar.notify_all();
        }
        let mut ids = Vec::new();
        for _ in 0..16 {
            let response = read_frame(&mut peer_read).unwrap().unwrap();
            ids.push(response["id"].as_u64().unwrap());
        }
        ids.sort_unstable();
        assert_eq!(ids, (1..=16).collect::<Vec<u64>>());
        connection.close();
    }

    #[test]
    fn test_host_client_deferred_queue_keeps_latest_64_requests() {
        let (client_end, peer_end) = UnixStream::pair().unwrap();
        peer_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut peer_write = SocketStream::Unix(peer_end.try_clone().unwrap());
        let mut peer_read = SocketStream::Unix(peer_end);
        let host = thread::spawn(move || {
            let request = read_frame(&mut peer_read).unwrap().unwrap();
            for i in 0..70u64 {
                let id = 1001 + i;
                write_frame(
                    &mut peer_write,
                    &json!({"jsonrpc": "2.0", "id": id, "method": "host.ping", "params": {}}),
                )
                .unwrap();
            }
            let id = request.get("id").cloned().unwrap();
            write_frame(
                &mut peer_write,
                &json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}}),
            )
            .unwrap();
        });
        let client = HostClient::from_stream(SocketStream::Unix(client_end)).unwrap();
        let result = client.request("host.call", Value::Null).unwrap();
        assert_eq!(result["ok"], json!(true));
        host.join().unwrap();
        let mut ids = Vec::new();
        for _ in 0..MAX_DEFERRED_HOST_REQUESTS {
            let request = client.next_request().unwrap().unwrap();
            ids.push(request["id"].as_u64().unwrap());
        }
        assert_eq!(ids.len(), 64);
        assert_eq!(ids.first().copied(), Some(1007));
        assert_eq!(ids.last().copied(), Some(1070));
    }

    #[test]
    fn test_host_client_full_duplex_concurrent_request_and_incoming_serve() {
        let (client_end, peer_end) = UnixStream::pair().unwrap();
        let mut peer_write = SocketStream::Unix(peer_end.try_clone().unwrap());
        let mut peer_read = SocketStream::Unix(peer_end);
        let client = Arc::new(HostClient::from_stream(SocketStream::Unix(client_end)).unwrap());

        // 模拟插件线程并发向宿主发起长请求的同时，宿主下发 ui.render 并立即期待回应。
        let peer_thread = thread::spawn(move || {
            let first_req = read_frame(&mut peer_read).unwrap().unwrap();
            assert_eq!(first_req["method"], json!("host.slow"));
            write_frame(
                &mut peer_write,
                &json!({"jsonrpc": "2.0", "id": 99, "method": "ui.render", "params": {"slotId": "pop"}}),
            )
            .unwrap();
            let ui_resp = read_frame(&mut peer_read).unwrap().unwrap();
            assert_eq!(ui_resp["id"], json!(99));
            assert_eq!(ui_resp["result"]["ok"], json!(true));
            write_frame(
                &mut peer_write,
                &json!({"jsonrpc": "2.0", "id": first_req["id"], "result": {"done": 42}}),
            )
            .unwrap();
        });

        let c_req = Arc::clone(&client);
        let slow_call = thread::spawn(move || {
            c_req
                .request_with_timeout("host.slow", json!({}), Duration::from_secs(3))
                .unwrap()
        });
        let incoming = client.next_request().unwrap().unwrap();
        assert_eq!(incoming["method"], json!("ui.render"));
        client
            .respond(&incoming["id"], Ok(json!({"ok": true})))
            .unwrap();

        let res = slow_call.join().unwrap();
        assert_eq!(res["done"], json!(42));
        peer_thread.join().unwrap();
    }

    #[test]
    fn test_tcp_handshake_accepts_valid_token_and_rejects_wrong() {
        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let server = thread::spawn(move || {
            let mut results = Vec::new();
            while results.len() < 2 {
                match listener.accept() {
                    Ok(Some(mut stream)) => {
                        results.push(accept_handshake(&mut stream, "secret-token").is_ok());
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(err) => panic!("accept 失败: {err}"),
                }
            }
            results
        });
        let bad = HostClient::connect_with_token(&endpoint, Some("wrong-token"));
        assert!(bad.is_err(), "错误令牌不应通过握手");
        let good = HostClient::connect_with_token(&endpoint, Some("secret-token")).unwrap();
        let results = server.join().unwrap();
        assert_eq!(results, vec![false, true]);
        drop(good);
    }

    #[test]
    fn test_serve_stream_full_duplex_concurrent_ui_not_blocked_by_background() {
        let (host_end, plugin_end) = UnixStream::pair().unwrap();
        let host_progress_seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let host_progress_ref = Arc::clone(&host_progress_seen);
        let host_conn = RpcConnection::new(SocketStream::Unix(host_end), move |method, params| {
            if method == "host.task.progress" {
                let task = params
                    .get("task_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                host_progress_ref.lock().unwrap().push(task);
                return Ok(json!({"acked": true}));
            }
            Ok(Value::Null)
        })
        .unwrap();

        let bg_started = Arc::new((Mutex::new(false), Condvar::new()));
        let bg_release = Arc::new((Mutex::new(false), Condvar::new()));
        let bg_started_srv = Arc::clone(&bg_started);
        let bg_release_srv = Arc::clone(&bg_release);

        let server = thread::spawn(move || {
            RpcConnection::serve_stream(
                SocketStream::Unix(plugin_end),
                move |caller, method, _params| match method.as_str() {
                    "background.run" => {
                        let ack = caller
                            .request("host.task.progress", json!({"task_id": "job-1"}))
                            .map_err(|e| e.to_string())?;
                        assert_eq!(ack["acked"], json!(true));
                        {
                            let (lock, cv) = &*bg_started_srv;
                            *lock.lock().unwrap() = true;
                            cv.notify_all();
                        }
                        let (lock, cv) = &*bg_release_srv;
                        let mut released = lock.lock().unwrap();
                        while !*released {
                            released = cv.wait(released).unwrap();
                        }
                        Ok(json!([{"type": "notify", "message": "bg-done", "is_error": false}]))
                    }
                    "ui.render" => Ok(json!({"tree": null, "effects": []})),
                    other => Err(format!("未知方法: {other}")),
                },
            )
            .unwrap();
        });

        let bg_host = Arc::clone(&host_conn);
        let bg_handle = thread::spawn(move || {
            bg_host.request(
                "background.run",
                json!({"jobId": "job-1"}),
                Duration::from_secs(5),
            )
        });

        // 等待后台任务确实进入阻塞态后再发起 ui.render。
        {
            let (lock, cv) = &*bg_started;
            let mut started = lock.lock().unwrap();
            while !*started {
                let (next, res) = cv.wait_timeout(started, Duration::from_secs(2)).unwrap();
                assert!(!res.timed_out(), "background.run 未启动");
                started = next;
            }
        }

        let ui_start = Instant::now();
        let ui_resp = host_conn
            .request(
                "ui.render",
                json!({"slotId": "main"}),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(
            ui_start.elapsed() < Duration::from_millis(500),
            "ui.render 被 background.run 阻塞: {:?}",
            ui_start.elapsed()
        );
        assert_eq!(ui_resp["effects"], json!([]));

        {
            let (lock, cv) = &*bg_release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let bg_resp = bg_handle.join().unwrap().unwrap();
        assert_eq!(bg_resp[0]["message"], json!("bg-done"));
        assert_eq!(
            *host_progress_seen.lock().unwrap(),
            vec!["job-1".to_string()]
        );

        host_conn.close();
        server.join().unwrap();
    }

    #[test]
    fn test_serve_from_env_subprocess_helper() {
        if std::env::var("PITTA_TEST_SERVE_FROM_ENV").ok().as_deref() != Some("1") {
            return;
        }
        RpcConnection::serve_from_env(|caller, method, params| match method.as_str() {
            "background.hold" => {
                let echo = caller
                    .request("host.ping", json!({"from": "bg"}))
                    .map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(250));
                Ok(json!({"echo": echo, "params": params}))
            }
            "ui.render" => Ok(json!({"fast": true})),
            _ => Ok(Value::Null),
        })
        .unwrap();
    }

    #[test]
    fn test_serve_from_env_duplex_and_stdin_eof_exit() {
        use std::process::{Command, Stdio};

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let token = generate_session_token();
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(exe)
            .arg("--exact")
            .arg("transport::tests::test_serve_from_env_subprocess_helper")
            .arg("--nocapture")
            .env("PITTA_TEST_SERVE_FROM_ENV", "1")
            .env("PITTA_SOCKET", &endpoint)
            .env("PITTA_TOKEN", &token)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let child_stdin = child.stdin.take().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(s) => break s,
                None => {
                    assert!(Instant::now() < deadline, "子进程未在超时内连接");
                    thread::sleep(Duration::from_millis(10));
                }
            }
        };
        accept_handshake(&mut stream, &token).unwrap();
        let conn = RpcConnection::new(stream, |method, params| {
            Ok(json!({"method": method, "params": params}))
        })
        .unwrap();

        let bg_conn = Arc::clone(&conn);
        let bg_handle = thread::spawn(move || {
            bg_conn
                .request("background.hold", json!({"k": 1}), Duration::from_secs(5))
                .unwrap()
        });
        thread::sleep(Duration::from_millis(30));
        let ui_start = Instant::now();
        let ui_res = conn
            .request("ui.render", json!({}), Duration::from_secs(2))
            .unwrap();
        assert_eq!(ui_res["fast"], json!(true));
        assert!(ui_start.elapsed() < Duration::from_millis(200));

        let bg_res = bg_handle.join().unwrap();
        assert_eq!(bg_res["echo"]["method"], json!("host.ping"));

        // 关闭子进程 stdin（模拟宿主退出），验证 stdin-EOF 看门狗令子进程自动以 0 退出。
        drop(child_stdin);
        let exit_deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= exit_deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("stdin EOF 后子进程未在超时内退出");
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "stdin EOF 退出码应为 0，实际: {status}");
        conn.close();
    }

    #[test]
    fn test_create_private_socket_dir_mode_and_short_path_fallback() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;

        let seq = AtomicU64::new(1);
        let tmp = tempfile::TempDir::new().unwrap();
        let deep_base = tmp.path().join("a".repeat(60)).join("b".repeat(60));
        std::fs::create_dir_all(&deep_base).unwrap();

        let (dir, sock) =
            create_private_socket_dir_in(&deep_base, "pitta-plugin", "plugin.sock", &seq).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "Socket 目录必须为 0o700 私有权限");
        assert!(
            sock.as_os_str().as_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES,
            "长临时目录应回退短路径，实际长度 {}: {}",
            sock.as_os_str().as_bytes().len(),
            sock.display()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hanging_write_times_out_and_closes_connection() {
        let (host_end, _stalled_peer) = UnixStream::pair().unwrap();
        let conn =
            RpcConnection::new(SocketStream::Unix(host_end), |_, _| Ok(Value::Null)).unwrap();
        // 构造足够大（4 MiB）的负载填满本地 Socket 发送缓冲，对端无人读取时会触发写超时而非永久卡死。
        let payload = "x".repeat(4 * 1024 * 1024);
        let start = Instant::now();
        let mut timed_out = false;
        for _ in 0..8 {
            match conn.request(
                "host.big",
                json!({"data": payload}),
                Duration::from_millis(80),
            ) {
                Err(RpcError::Timeout) | Err(RpcError::Closed) => {
                    timed_out = true;
                    break;
                }
                Err(RpcError::Io(_)) => {
                    timed_out = true;
                    break;
                }
                Ok(_) | Err(RpcError::Remote(_)) => {}
            }
        }
        assert!(timed_out, "对端停读时写操作必须超时退出");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "写超时守卫生效过慢: {:?}",
            start.elapsed()
        );
        conn.close();
    }
}
