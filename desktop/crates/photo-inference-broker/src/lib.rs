//! 独立推理服务 `photo-inference-broker`。
//!
//! 宿主唯一持有 ORT 的进程：提供原始 ONNX 会话 API 与内置视觉模型的高层接口，
//! 通过本地 Socket（长度前缀 JSON-RPC 2.0）对外提供 `host.inference.*` 服务。

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use image::{DynamicImage, RgbImage};
use ort::session::{Session, SessionInputValue, SessionInputs};
use ort::value::{Tensor, TensorElementType};
use photo_domain::{BBox, RecognitionFailureStage};
use photo_inference::bioclip::{BioClipAssets, BioClipClassifier};
use photo_inference::birdtrace::BirdTraceClassifier;
use photo_inference::detect::{
    DetectorBoxCoords, DetectorClassMap, DetectorOutputLayout, OnnxYoloDetector, YoloDetectorConfig,
};
use photo_inference::enhance_denoise::OnnxTiledRgbDenoiser;
use photo_inference::enhance_upscale::OnnxTiledRgbUpscaler;
use photo_inference::siglip2::{SIGLIP2_EMBED_SPACE, Siglip2Engine};
use photo_inference::{load_cpu_model, load_model};
use photo_plugin::transport::{
    SocketListener, SocketStream, accept_handshake, read_frame, write_frame,
};
use photo_plugin::{ExtensionDecl, ExtensionPointId, PluginManifest};
use photo_plugins::enhance::denoise::ImageDenoiser;
use photo_plugins::enhance::upscale::ImageUpscaler;
use photo_recognize::detect::CLASS_NAMES;
use photo_recognize::{
    Backend, CatalogDb, Classifier, Detector, LetterBoxMeta, StandaloneGuardConfig,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// 最多缓存的原始会话数量。
const MAX_CACHED_SESSIONS: usize = 8;
/// 最多缓存的视觉后端数量。
const MAX_CACHED_VISION: usize = 4;
/// 最多缓存的检测器数量。
const MAX_CACHED_DETECTORS: usize = 4;
/// 最多缓存的轻量多语语义 VLM 引擎数量。
const MAX_CACHED_SEMANTIC: usize = 2;
/// 最多缓存的名录库实例数量。
const MAX_CACHED_CATALOGS: usize = 8;
/// SigLIP 2 默认模型相对路径。
const DEFAULT_SIGLIP2_VISION_FILE: &str = "onnx/vision_model_int8.onnx";
const DEFAULT_SIGLIP2_TEXT_FILE: &str = "onnx/text_model_int8.onnx";
const DEFAULT_SIGLIP2_TOKENIZER_FILE: &str = "tokenizer.json";
/// 通过 `image_path` 读取单张图片文件的体积上限（256 MiB）。
const MAX_IMAGE_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// `session.open` 支持的执行提供者白名单（`cpu` 强制走 CPU，`auto`/`directml` 走默认后端选择）。
const ALLOWED_EPS: [&str; 3] = ["auto", "cpu", "directml"];

enum VisionBackend {
    BioClip(BioClipClassifier),
    BirdTrace(BirdTraceClassifier),
    Denoise(OnnxTiledRgbDenoiser),
    Upscale(OnnxTiledRgbUpscaler),
}

impl VisionBackend {
    fn set_region(&mut self, region: &str) {
        match self {
            VisionBackend::BioClip(clf) => {
                let _ = clf.set_region(region);
            }
            VisionBackend::BirdTrace(clf) => {
                let _ = clf.set_region(region);
            }
            VisionBackend::Denoise(_) | VisionBackend::Upscale(_) => {}
        }
    }
}

struct VisionSlot {
    backend: Arc<Mutex<VisionBackend>>,
    /// 所属插件 ID，用于按插件驱逐缓存。
    plugin_id: String,
    /// 规范化后的插件目录，用于按插件驱逐缓存。
    plugin_dir: String,
    last_used: Instant,
}

struct DetectorSlot {
    detector: Arc<Mutex<OnnxYoloDetector>>,
    /// 所属插件 ID，用于按插件驱逐缓存。
    plugin_id: String,
    /// 规范化后的插件目录，用于按插件驱逐缓存。
    plugin_dir: String,
    last_used: Instant,
}

struct SemanticSlot {
    engine: Arc<Mutex<Siglip2Engine>>,
    /// 所属插件 ID（默认 `pitta.semantic.siglip2`），用于按插件驱逐缓存。
    plugin_id: String,
    /// 规范化后的模型目录，用于按目录驱逐缓存。
    model_dir: String,
    last_used: Instant,
}

struct PhysicalSession {
    session: Session,
    input_names: Vec<String>,
    output_names: Vec<String>,
    backend: Backend,
}

struct SessionCacheEntry {
    physical: Arc<Mutex<PhysicalSession>>,
    /// 规范化后的模型文件路径（按插件目录驱逐空闲会话时使用，不依赖缓存键编码）。
    model_path: String,
    refs: usize,
    last_used: Instant,
}

struct CatalogSlot {
    db: Arc<Mutex<CatalogDb>>,
    last_used: Instant,
}

type Notifier = Arc<dyn Fn(String, Value) + Send + Sync>;

struct BrokerState {
    /// 物理会话：key = 规范化模型路径（强制 CPU 时附加 `|cpu`）。
    sessions: HashMap<String, SessionCacheEntry>,
    /// 插件句柄：(plugin_id, handle_id) -> 物理会话 key。
    handles: HashMap<(String, String), String>,
    next_handle: u64,
    /// 视觉后端缓存：key = plugin_dir|mode，最多 `MAX_CACHED_VISION` 槽。
    vision: HashMap<String, VisionSlot>,
    /// 检测器缓存：key = 规范化 plugin_dir|settings，最多 `MAX_CACHED_DETECTORS` 槽。
    detectors: HashMap<String, DetectorSlot>,
    /// 轻量语义 VLM 缓存：key = 规范化 model_dir|vision|text|tokenizer，最多 `MAX_CACHED_SEMANTIC` 槽。
    semantic: HashMap<String, SemanticSlot>,
}

pub struct Broker {
    state: Mutex<BrokerState>,
    /// 名录库缓存：key = 规范化路径，避免每次 classify 重复开关 SQLite。
    catalogs: Mutex<HashMap<PathBuf, CatalogSlot>>,
    /// 缺少宿主名录库时的内存回退名录库缓存。
    in_memory_catalog: Mutex<Option<Arc<Mutex<CatalogDb>>>>,
    /// 正在执行的推理任务：task_id -> 取消标志。
    tasks: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// 在任务注册前到达的取消请求：task_id -> 到达时间。
    pre_cancelled: Mutex<HashMap<String, Instant>>,
    /// 驱逐/清空缓存的单调计数；锁外加载回写前校验，避免把已驱逐的模型插回缓存。
    evict_epoch: AtomicU64,
    notifier: Mutex<Option<Notifier>>,
}

impl Default for Broker {
    fn default() -> Self {
        Self::new()
    }
}

impl Broker {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(BrokerState {
                sessions: HashMap::new(),
                handles: HashMap::new(),
                next_handle: 0,
                vision: HashMap::new(),
                detectors: HashMap::new(),
                semantic: HashMap::new(),
            }),
            catalogs: Mutex::new(HashMap::new()),
            in_memory_catalog: Mutex::new(None),
            tasks: Mutex::new(HashMap::new()),
            pre_cancelled: Mutex::new(HashMap::new()),
            evict_epoch: AtomicU64::new(0),
            notifier: Mutex::new(None),
        }
    }

    /// 设置通知发送器：用于向宿主推送分块进度等反向通知。
    pub fn set_notifier(&self, notifier: impl Fn(String, Value) + Send + Sync + 'static) {
        *self.notifier.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(notifier));
    }

    fn notify_progress(&self, task_id: &str, current: u64, total: u64) {
        let notifier = self
            .notifier
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notify) = notifier {
            notify(
                "host.inference.task.progress".to_string(),
                json!({"task_id": task_id, "current": current, "total": total}),
            );
        }
    }

    fn begin_task(&self, params: &Value) -> Option<String> {
        let task_id = params
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())?
            .to_string();
        // 取消请求可能早于任务注册到达：命中预取消标记时直接把标志置为已取消。
        let pre_cancelled = self
            .pre_cancelled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&task_id)
            .is_some();
        let flag = Arc::new(AtomicBool::new(pre_cancelled));
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task_id.clone(), flag);
        Some(task_id)
    }

    fn task_cancel_flag(&self, task_id: &str) -> Option<Arc<AtomicBool>> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(task_id)
            .cloned()
    }

    fn end_task(&self, task_id: &str) {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
    }

    fn task_cancel(&self, params: &Value) -> Result<Value, String> {
        let task_id = required_str(params, "task_id")?;
        if let Some(flag) = self.task_cancel_flag(task_id) {
            flag.store(true, Ordering::SeqCst);
        } else {
            let now = Instant::now();
            let mut pending = self.pre_cancelled.lock().unwrap_or_else(|e| e.into_inner());
            // 清理长期未消费的预取消记录，避免表无限增长。
            pending.retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(300));
            pending.insert(task_id.to_string(), now);
        }
        Ok(Value::Null)
    }

    fn bump_evict_epoch(&self) {
        self.evict_epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn evict_epoch(&self) -> u64 {
        self.evict_epoch.load(Ordering::SeqCst)
    }

    pub fn handle(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "host.inference.session.open" => self.session_open(params),
            "host.inference.session.run" => self.session_run(params),
            "host.inference.session.close" => self.session_close(params),
            "host.inference.plugin.release" => self.plugin_release(params, false),
            "host.inference.plugin.evict" => self.plugin_release(params, true),
            "host.inference.cache.clear" => self.cache_clear(),
            "host.inference.task.cancel" => self.task_cancel(params),
            "host.inference.vision.classify"
            | "host.inference.vision.embed"
            | "host.inference.vision.denoise"
            | "host.inference.vision.upscale" => self.vision_request(method, params),
            "host.inference.vision.detect" => self.vision_detect(params),
            "host.inference.semantic.embed_image" => self.semantic_embed_image(params),
            "host.inference.semantic.embed_text" => self.semantic_embed_text(params),
            other => Err(format!("未知方法: {other}")),
        }
    }

    fn session_open(&self, params: &Value) -> Result<Value, String> {
        let plugin_id = required_str(params, "plugin_id")?;
        let plugin_dir_raw = required_str(params, "plugin_dir")?;
        let model_path_raw = required_str(params, "model_path")?;
        let ep = match params.get("ep") {
            None | Some(Value::Null) => "auto".to_string(),
            Some(Value::String(raw)) => raw.trim().to_ascii_lowercase(),
            Some(_) => return Err("ep 必须为字符串".to_string()),
        };
        if !ALLOWED_EPS.contains(&ep.as_str()) {
            return Err(format!("不支持的 ep: {ep}（可选 auto/cpu/directml）"));
        }
        let plugin_dir = Path::new(plugin_dir_raw)
            .canonicalize()
            .map_err(|e| format!("插件目录无效 ({}): {e}", plugin_dir_raw))?;
        let candidate = if Path::new(model_path_raw).is_absolute() {
            PathBuf::from(model_path_raw)
        } else {
            plugin_dir.join(model_path_raw)
        };
        let canonical = strip_windows_verbatim(
            candidate
                .canonicalize()
                .map_err(|e| format!("模型文件不可访问 ({}): {e}", candidate.display()))?,
        );
        let plugin_dir_clean = strip_windows_verbatim(plugin_dir);
        if !canonical.starts_with(&plugin_dir_clean) {
            return Err(format!(
                "模型文件必须位于插件目录内: {}",
                canonical.display()
            ));
        }
        if !canonical.is_file() {
            return Err(format!("模型路径不是文件: {}", canonical.display()));
        }
        if let Some(expected) = params.get("model_sha256").and_then(Value::as_str) {
            let bytes = std::fs::read(&canonical)
                .map_err(|e| format!("读取模型文件失败 ({}): {e}", canonical.display()))?;
            let digest = Sha256::digest(&bytes);
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            if !hex.eq_ignore_ascii_case(expected) {
                return Err(format!("模型 SHA-256 不匹配: 期望 {expected}，实际 {hex}"));
            }
        }
        let canonical_str = canonical.to_string_lossy().to_string();
        let force_cpu = ep == "cpu";
        // auto/directml 走同一套加载路径（Windows 优先 DirectML 回退 CPU），共享缓存键；
        // 显式 cpu 强制走 CPU 会话，使用独立缓存键避免与 DirectML 会话混淆。
        let cache_key = if force_cpu {
            format!("{canonical_str}|cpu")
        } else {
            canonical_str.clone()
        };
        loop {
            let epoch = self.evict_epoch();
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = state.sessions.get_mut(&cache_key) {
                    entry.refs += 1;
                    entry.last_used = Instant::now();
                    let (input_names, output_names, backend) = {
                        let physical = entry.physical.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            physical.input_names.clone(),
                            physical.output_names.clone(),
                            physical.backend,
                        )
                    };
                    let handle_id = alloc_handle(&mut state, plugin_id, &cache_key);
                    return Ok(json!({
                        "handle_id": handle_id,
                        "input_names": input_names,
                        "output_names": output_names,
                        "backend": backend_name(backend),
                    }));
                }
                // 满载且没有可淘汰的空闲会话时提前失败，避免白加载模型。
                if state.sessions.len() >= MAX_CACHED_SESSIONS
                    && !state.sessions.values().any(|entry| entry.refs == 0)
                {
                    return Err("会话数已达上限".to_string());
                }
            }
            // 模型加载在锁外执行，避免长时间阻塞其他请求与控制帧。
            let (session, backend) = if force_cpu {
                let session =
                    load_cpu_model(&canonical).map_err(|e| format!("加载模型失败: {e}"))?;
                (session, Backend::Cpu)
            } else {
                load_model(&canonical).map_err(|e| format!("加载模型失败: {e}"))?
            };
            let input_names: Vec<String> = session
                .inputs()
                .iter()
                .map(|input| input.name().to_string())
                .collect();
            let output_names: Vec<String> = session
                .outputs()
                .iter()
                .map(|output| output.name().to_string())
                .collect();
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = state.sessions.get_mut(&cache_key) {
                // 并发打开同一模型：复用先到者，丢弃本次重复加载的会话。
                entry.refs += 1;
                entry.last_used = Instant::now();
                let (input_names, output_names, backend) = {
                    let physical = entry.physical.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        physical.input_names.clone(),
                        physical.output_names.clone(),
                        physical.backend,
                    )
                };
                let handle_id = alloc_handle(&mut state, plugin_id, &cache_key);
                return Ok(json!({
                    "handle_id": handle_id,
                    "input_names": input_names,
                    "output_names": output_names,
                    "backend": backend_name(backend),
                }));
            }
            if self.evict_epoch() != epoch {
                // 加载期间发生驱逐/清空：丢弃本次结果，按最新缓存状态重试。
                drop(state);
                continue;
            }
            if state.sessions.len() >= MAX_CACHED_SESSIONS {
                let evict_key = state
                    .sessions
                    .iter()
                    .filter(|(_, entry)| entry.refs == 0)
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(key, _)| key.clone())
                    .ok_or_else(|| "会话数已达上限".to_string())?;
                state.sessions.remove(&evict_key);
            }
            state.sessions.insert(
                cache_key.clone(),
                SessionCacheEntry {
                    physical: Arc::new(Mutex::new(PhysicalSession {
                        session,
                        input_names: input_names.clone(),
                        output_names: output_names.clone(),
                        backend,
                    })),
                    model_path: canonical_str.clone(),
                    refs: 1,
                    last_used: Instant::now(),
                },
            );
            let handle_id = alloc_handle(&mut state, plugin_id, &cache_key);
            return Ok(json!({
                "handle_id": handle_id,
                "input_names": input_names,
                "output_names": output_names,
                "backend": backend_name(backend),
            }));
        }
    }

    fn session_run(&self, params: &Value) -> Result<Value, String> {
        let plugin_id = required_str(params, "plugin_id")?;
        let handle_id = required_str(params, "handle_id")?;
        let inputs = params
            .get("inputs")
            .and_then(Value::as_array)
            .ok_or_else(|| "缺少 inputs".to_string())?;
        // 只在锁内解析句柄并取走物理会话的引用；推理本身在锁外执行，允许同一会话并发运行。
        let physical = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let cache_key = state
                .handles
                .get(&(plugin_id.to_string(), handle_id.to_string()))
                .cloned()
                .ok_or_else(|| format!("会话不存在: {handle_id}"))?;
            let entry = state
                .sessions
                .get_mut(&cache_key)
                .ok_or_else(|| format!("会话不存在: {handle_id}"))?;
            entry.last_used = Instant::now();
            Arc::clone(&entry.physical)
        };
        let mut physical = physical.lock().unwrap_or_else(|e| e.into_inner());
        let input_names = physical.input_names.clone();
        let mut values: Vec<(std::borrow::Cow<'_, str>, SessionInputValue<'_>)> = Vec::new();
        for (index, item) in inputs.iter().enumerate() {
            let dtype = item.get("dtype").and_then(Value::as_str).unwrap_or("f32");
            if !matches!(dtype, "f32" | "i64" | "u8") {
                return Err(format!("暂不支持 dtype: {dtype}"));
            }
            let shape: Vec<usize> = serde_json::from_value(
                item.get("shape")
                    .cloned()
                    .ok_or_else(|| "输入缺少 shape".to_string())?,
            )
            .map_err(|e| format!("shape 格式错误: {e}"))?;
            let mut expected: usize = 1;
            for &dim in &shape {
                if dim == 0 {
                    return Err("shape 不能包含 0 维".to_string());
                }
                expected = expected
                    .checked_mul(dim)
                    .ok_or_else(|| "shape 元素乘积溢出".to_string())?;
            }
            let raw = BASE64
                .decode(
                    item.get("data_b64")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "输入缺少 data_b64".to_string())?,
                )
                .map_err(|e| format!("data_b64 解码失败: {e}"))?;
            let input_value = match dtype {
                "f32" => {
                    if raw.len() % 4 != 0 {
                        return Err("f32 数据长度必须为 4 的倍数".into());
                    }
                    let mut data = Vec::with_capacity(raw.len() / 4);
                    for chunk in raw.chunks_exact(4) {
                        data.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                    }
                    if expected != data.len() {
                        return Err(format!(
                            "张量元素数不匹配: shape={shape:?} 期望 {expected}，实际 {}",
                            data.len()
                        ));
                    }
                    let tensor = Tensor::from_array((shape, data))
                        .map_err(|e| format!("构造输入张量失败: {e}"))?;
                    SessionInputValue::from(tensor)
                }
                "i64" => {
                    if raw.len() % 8 != 0 {
                        return Err("i64 数据长度必须为 8 的倍数".into());
                    }
                    let mut data = Vec::with_capacity(raw.len() / 8);
                    for chunk in raw.chunks_exact(8) {
                        data.push(i64::from_le_bytes([
                            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6],
                            chunk[7],
                        ]));
                    }
                    if expected != data.len() {
                        return Err(format!(
                            "张量元素数不匹配: shape={shape:?} 期望 {expected}，实际 {}",
                            data.len()
                        ));
                    }
                    let tensor = Tensor::from_array((shape, data))
                        .map_err(|e| format!("构造输入张量失败: {e}"))?;
                    SessionInputValue::from(tensor)
                }
                "u8" => {
                    if expected != raw.len() {
                        return Err(format!(
                            "张量元素数不匹配: shape={shape:?} 期望 {expected}，实际 {}",
                            raw.len()
                        ));
                    }
                    let tensor = Tensor::from_array((shape, raw))
                        .map_err(|e| format!("构造输入张量失败: {e}"))?;
                    SessionInputValue::from(tensor)
                }
                _ => unreachable!(),
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| input_names.get(index).cloned())
                .ok_or_else(|| format!("输入 {index} 缺少 name 且会话输入数量不足"))?;
            values.push((std::borrow::Cow::Owned(name), input_value));
        }
        let outputs = physical
            .session
            .run(SessionInputs::<'_, '_, 0>::ValueMap(values))
            .map_err(|e| format!("推理失败: {e}"))?;
        let mut out = Vec::new();
        for (name, value) in outputs.iter() {
            let (dims, dtype_str, bytes): (Vec<usize>, &'static str, Vec<u8>) =
                match value.dtype().tensor_type() {
                    Some(TensorElementType::Float32) => {
                        let (shape, data) = value
                            .try_extract_tensor::<f32>()
                            .map_err(|e| format!("提取输出 {name} 失败: {e}"))?;
                        let dims: Vec<usize> = shape.iter().map(|d| (*d).max(0) as usize).collect();
                        let mut bytes = Vec::with_capacity(data.len() * 4);
                        for v in data {
                            bytes.extend_from_slice(&v.to_le_bytes());
                        }
                        (dims, "f32", bytes)
                    }
                    Some(TensorElementType::Int64) => {
                        let (shape, data) = value
                            .try_extract_tensor::<i64>()
                            .map_err(|e| format!("提取输出 {name} 失败: {e}"))?;
                        let dims: Vec<usize> = shape.iter().map(|d| (*d).max(0) as usize).collect();
                        let mut bytes = Vec::with_capacity(data.len() * 8);
                        for v in data {
                            bytes.extend_from_slice(&v.to_le_bytes());
                        }
                        (dims, "i64", bytes)
                    }
                    Some(TensorElementType::Uint8) => {
                        let (shape, data) = value
                            .try_extract_tensor::<u8>()
                            .map_err(|e| format!("提取输出 {name} 失败: {e}"))?;
                        let dims: Vec<usize> = shape.iter().map(|d| (*d).max(0) as usize).collect();
                        (dims, "u8", data.to_vec())
                    }
                    other => {
                        return Err(format!("暂不支持输出 {name} 的张量 dtype: {other:?}"));
                    }
                };
            out.push(json!({
                "name": name,
                "shape": dims,
                "dtype": dtype_str,
                "data_b64": BASE64.encode(&bytes),
            }));
        }
        Ok(json!({ "outputs": out }))
    }

    fn session_close(&self, params: &Value) -> Result<Value, String> {
        let plugin_id = required_str(params, "plugin_id")?;
        let handle_id = required_str(params, "handle_id")?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let cache_key = state
            .handles
            .remove(&(plugin_id.to_string(), handle_id.to_string()))
            .ok_or_else(|| format!("会话不存在: {handle_id}"))?;
        if let Some(entry) = state.sessions.get_mut(&cache_key) {
            entry.refs = entry.refs.saturating_sub(1);
        }
        // refs == 0 的物理会话保留为空闲缓存，交由后续容量淘汰处理。
        Ok(Value::Null)
    }

    fn plugin_release(&self, params: &Value, force_evict_dir: bool) -> Result<Value, String> {
        let plugin_id = required_str(params, "plugin_id")?;
        let plugin_dir = params
            .get("plugin_dir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .map(|raw| {
                Path::new(raw)
                    .canonicalize()
                    .map(strip_windows_verbatim)
                    .unwrap_or_else(|_| PathBuf::from(raw))
            });
        // 先取消该插件仍在执行的推理任务，再从全局状态彻底移除视觉后端、检测器与物理会话，确保 Windows 文件句柄立即释放。
        let prefix = format!("{plugin_id}|");
        for (task_id, flag) in self.tasks.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if task_id.starts_with(&prefix) {
                flag.store(true, Ordering::SeqCst);
            }
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let handles: Vec<(String, String)> = state
                .handles
                .keys()
                .filter(|(owner, _)| owner.as_str() == plugin_id)
                .cloned()
                .collect();
            for handle in handles {
                if let Some(cache_key) = state.handles.remove(&handle) {
                    if let Some(entry) = state.sessions.get_mut(&cache_key) {
                        entry.refs = entry.refs.saturating_sub(1);
                    }
                }
            }
            let dir_path = plugin_dir.as_deref();
            // 无论是否传入 plugin_dir，始终按 plugin_id 驱逐视觉后端与检测器缓存；
            // 传入非空 plugin_dir 时同时按目录强制移除该目录下的物理会话句柄（包括残留引用），防止 Windows 重命名/卸载锁死。
            state.vision.retain(|_, slot| {
                slot.plugin_id != plugin_id && !dir_matches(&slot.plugin_dir, dir_path)
            });
            state.detectors.retain(|_, slot| {
                slot.plugin_id != plugin_id && !dir_matches(&slot.plugin_dir, dir_path)
            });
            state.semantic.retain(|_, slot| {
                slot.plugin_id != plugin_id && !dir_matches(&slot.model_dir, dir_path)
            });
            if let Some(dir_path) = dir_path {
                if force_evict_dir {
                    let evicted_keys: Vec<String> = state
                        .sessions
                        .iter()
                        .filter(|(_, entry)| dir_matches(&entry.model_path, Some(dir_path)))
                        .map(|(k, _)| k.clone())
                        .collect();
                    for key in &evicted_keys {
                        state.sessions.remove(key);
                    }
                    if !evicted_keys.is_empty() {
                        state
                            .handles
                            .retain(|_, cache_key| !evicted_keys.contains(cache_key));
                    }
                } else {
                    state.sessions.retain(|_, entry| {
                        !(entry.refs == 0 && dir_matches(&entry.model_path, Some(dir_path)))
                    });
                }
            }
            self.bump_evict_epoch();
        }
        Ok(Value::Null)
    }

    fn cache_clear(&self) -> Result<Value, String> {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.vision.clear();
            state.detectors.clear();
            state.semantic.clear();
            state.sessions.retain(|_, entry| entry.refs > 0);
            self.bump_evict_epoch();
        }
        self.catalogs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        Ok(Value::Null)
    }

    fn acquire_catalog(&self, path: Option<&str>) -> Result<Arc<Mutex<CatalogDb>>, String> {
        let Some(raw) = path.map(str::trim).filter(|p| !p.is_empty()) else {
            {
                let guard = self
                    .in_memory_catalog
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(db) = guard.as_ref() {
                    return Ok(Arc::clone(db));
                }
            }
            let opened =
                CatalogDb::open_in_memory().map_err(|e| format!("创建内存名录库失败: {e}"))?;
            let mut guard = self
                .in_memory_catalog
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let arc = guard.get_or_insert_with(|| Arc::new(Mutex::new(opened)));
            return Ok(Arc::clone(arc));
        };
        let canonical = strip_windows_verbatim(
            Path::new(raw)
                .canonicalize()
                .map_err(|e| format!("打开宿主名录库失败 ({raw}): {e}"))?,
        );
        {
            let mut catalogs = self.catalogs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = catalogs.get_mut(&canonical) {
                slot.last_used = Instant::now();
                return Ok(Arc::clone(&slot.db));
            }
        }
        let opened =
            CatalogDb::open(&canonical).map_err(|e| format!("打开宿主名录库失败 ({raw}): {e}"))?;
        let mut catalogs = self.catalogs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = catalogs.get_mut(&canonical) {
            slot.last_used = Instant::now();
            return Ok(Arc::clone(&slot.db));
        }
        if catalogs.len() >= MAX_CACHED_CATALOGS
            && let Some(oldest) = catalogs
                .iter()
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(key, _)| key.clone())
        {
            catalogs.remove(&oldest);
        }
        let arc = Arc::new(Mutex::new(opened));
        catalogs.insert(
            canonical,
            CatalogSlot {
                db: Arc::clone(&arc),
                last_used: Instant::now(),
            },
        );
        Ok(arc)
    }

    fn acquire_vision<F>(
        &self,
        key: &str,
        plugin_id: &str,
        plugin_dir: &str,
        loader: F,
    ) -> Result<Arc<Mutex<VisionBackend>>, String>
    where
        F: FnMut() -> Result<VisionBackend, String>,
    {
        let mut loader = loader;
        loop {
            let epoch = self.evict_epoch();
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = state.vision.get_mut(key) {
                    slot.last_used = Instant::now();
                    return Ok(Arc::clone(&slot.backend));
                }
            }
            let backend = loader()?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = state.vision.get_mut(key) {
                slot.last_used = Instant::now();
                return Ok(Arc::clone(&slot.backend));
            }
            if self.evict_epoch() != epoch {
                drop(state);
                continue;
            }
            if state.vision.len() >= MAX_CACHED_VISION {
                if let Some(oldest) = state
                    .vision
                    .iter()
                    .min_by_key(|(_, slot)| slot.last_used)
                    .map(|(key, _)| key.clone())
                {
                    state.vision.remove(&oldest);
                }
            }
            let arc = Arc::new(Mutex::new(backend));
            state.vision.insert(
                key.to_string(),
                VisionSlot {
                    backend: Arc::clone(&arc),
                    plugin_id: plugin_id.to_string(),
                    plugin_dir: plugin_dir.to_string(),
                    last_used: Instant::now(),
                },
            );
            return Ok(arc);
        }
    }

    fn acquire_detector<F>(
        &self,
        key: &str,
        plugin_id: &str,
        plugin_dir: &str,
        loader: F,
    ) -> Result<Arc<Mutex<OnnxYoloDetector>>, String>
    where
        F: FnMut() -> Result<OnnxYoloDetector, String>,
    {
        let mut loader = loader;
        loop {
            let epoch = self.evict_epoch();
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = state.detectors.get_mut(key) {
                    slot.last_used = Instant::now();
                    return Ok(Arc::clone(&slot.detector));
                }
            }
            let detector = loader()?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = state.detectors.get_mut(key) {
                slot.last_used = Instant::now();
                return Ok(Arc::clone(&slot.detector));
            }
            if self.evict_epoch() != epoch {
                drop(state);
                continue;
            }
            if state.detectors.len() >= MAX_CACHED_DETECTORS {
                if let Some(oldest) = state
                    .detectors
                    .iter()
                    .min_by_key(|(_, slot)| slot.last_used)
                    .map(|(key, _)| key.clone())
                {
                    state.detectors.remove(&oldest);
                }
            }
            let arc = Arc::new(Mutex::new(detector));
            state.detectors.insert(
                key.to_string(),
                DetectorSlot {
                    detector: Arc::clone(&arc),
                    plugin_id: plugin_id.to_string(),
                    plugin_dir: plugin_dir.to_string(),
                    last_used: Instant::now(),
                },
            );
            return Ok(arc);
        }
    }

    fn acquire_semantic(&self, params: &Value) -> Result<Arc<Mutex<Siglip2Engine>>, String> {
        let plugin_id = params
            .get("plugin_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("pitta.semantic.siglip2")
            .to_string();
        let model_dir_raw = params
            .get("model_dir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                params
                    .get("plugin_dir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| "缺少 model_dir".to_string())?;
        let canonical_model_dir = strip_windows_verbatim(
            Path::new(model_dir_raw)
                .canonicalize()
                .map_err(|e| format!("模型目录无效 ({model_dir_raw}): {e}"))?,
        );
        if let Some(plugin_dir_raw) = params
            .get("plugin_dir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let canonical_plugin_dir = strip_windows_verbatim(
                Path::new(plugin_dir_raw)
                    .canonicalize()
                    .map_err(|e| format!("插件目录无效 ({plugin_dir_raw}): {e}"))?,
            );
            if !canonical_model_dir.starts_with(&canonical_plugin_dir) {
                return Err(format!(
                    "model_dir 必须位于插件目录内: {}",
                    canonical_model_dir.display()
                ));
            }
        }

        let vision_rel = params
            .get("vision_file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SIGLIP2_VISION_FILE);
        let text_rel = params
            .get("text_file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SIGLIP2_TEXT_FILE);
        let tokenizer_rel = params
            .get("tokenizer_file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SIGLIP2_TOKENIZER_FILE);

        let vision_path = resolve_asset(&canonical_model_dir, vision_rel)?;
        let text_path = resolve_asset(&canonical_model_dir, text_rel)?;
        let tokenizer_path = resolve_asset(&canonical_model_dir, tokenizer_rel)?;

        let cache_key = format!(
            "{}|{}|{}|{}",
            canonical_model_dir.display(),
            vision_path.display(),
            text_path.display(),
            tokenizer_path.display()
        );
        let model_dir_str = canonical_model_dir.to_string_lossy().to_string();

        loop {
            let epoch = self.evict_epoch();
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = state.semantic.get_mut(&cache_key) {
                    slot.last_used = Instant::now();
                    return Ok(Arc::clone(&slot.engine));
                }
            }
            let engine = Siglip2Engine::load(&vision_path, &text_path, &tokenizer_path)?;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = state.semantic.get_mut(&cache_key) {
                slot.last_used = Instant::now();
                return Ok(Arc::clone(&slot.engine));
            }
            if self.evict_epoch() != epoch {
                drop(state);
                continue;
            }
            if state.semantic.len() >= MAX_CACHED_SEMANTIC
                && let Some(oldest) = state
                    .semantic
                    .iter()
                    .min_by_key(|(_, slot)| slot.last_used)
                    .map(|(k, _)| k.clone())
            {
                state.semantic.remove(&oldest);
            }
            let arc = Arc::new(Mutex::new(engine));
            state.semantic.insert(
                cache_key,
                SemanticSlot {
                    engine: Arc::clone(&arc),
                    plugin_id: plugin_id.clone(),
                    model_dir: model_dir_str.clone(),
                    last_used: Instant::now(),
                },
            );
            return Ok(arc);
        }
    }

    fn semantic_embed_image(&self, params: &Value) -> Result<Value, String> {
        let img = decode_image_input(params)?;
        let bbox = parse_optional_semantic_bbox(params)?;
        let engine_arc = self.acquire_semantic(params)?;
        let (vector, bif_margin) = {
            let mut engine = engine_arc.lock().unwrap_or_else(|e| e.into_inner());
            engine.embed_image(&img, bbox)?
        };
        let dim = vector.len();
        Ok(json!({
            "vector": vector,
            "dim": dim,
            "bif_margin": bif_margin,
            "embed_space": SIGLIP2_EMBED_SPACE,
        }))
    }

    fn semantic_embed_text(&self, params: &Value) -> Result<Value, String> {
        let text = required_str(params, "text")?;
        let engine_arc = self.acquire_semantic(params)?;
        let vector = {
            let mut engine = engine_arc.lock().unwrap_or_else(|e| e.into_inner());
            engine.embed_text(text)?
        };
        let dim = vector.len();
        Ok(json!({
            "vector": vector,
            "dim": dim,
            "embed_space": SIGLIP2_EMBED_SPACE,
        }))
    }

    fn vision_detect(&self, params: &Value) -> Result<Value, String> {
        let plugin_id = params
            .get("plugin_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let plugin_dir_raw = required_str(params, "plugin_dir")?;
        let input_size_raw = params
            .get("input_size")
            .and_then(Value::as_u64)
            .ok_or_else(|| "缺少 input_size".to_string())?;
        if input_size_raw == 0 || input_size_raw > 4096 {
            return Err(format!("input_size 非法: {input_size_raw}"));
        }
        let input_size = usize::try_from(input_size_raw)
            .map_err(|_| format!("input_size 非法: {input_size_raw}"))?;
        let score_floor = required_f32(params, "score_floor")?;
        let pad_x = required_f32(params, "pad_x")?;
        let pad_y = required_f32(params, "pad_y")?;
        let scaled_w = required_f32(params, "scaled_w")?;
        let scaled_h = required_f32(params, "scaled_h")?;
        if scaled_w <= 0.0 || scaled_h <= 0.0 {
            return Err("scaled_w/scaled_h 必须大于 0".to_string());
        }
        let data: Vec<f32> = if let Some(encoded) = params.get("data_b64").and_then(Value::as_str) {
            let raw = BASE64
                .decode(encoded)
                .map_err(|e| format!("data_b64 解码失败: {e}"))?;
            if raw.len() % 4 != 0 {
                return Err("data_b64 长度必须为 4 的倍数".to_string());
            }
            raw.chunks_exact(4)
                .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .collect()
        } else {
            let data_value = params
                .get("data")
                .ok_or_else(|| "缺少 data_b64 或 data".to_string())?;
            serde_json::from_value(data_value.clone()).map_err(|e| format!("data 格式错误: {e}"))?
        };
        let expected = 3usize
            .checked_mul(input_size)
            .and_then(|v| v.checked_mul(input_size))
            .ok_or_else(|| "input_size 过大".to_string())?;
        if data.len() != expected {
            return Err(format!(
                "输入张量长度不匹配: 期望 {expected} (3x{input_size}x{input_size})，实际 {}",
                data.len()
            ));
        }
        let dir = strip_windows_verbatim(
            Path::new(plugin_dir_raw)
                .canonicalize()
                .map_err(|e| format!("插件目录无效 ({plugin_dir_raw}): {e}"))?,
        );
        let settings_table = match params.get("plugin_settings_toml").and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => Some(
                toml::from_str::<toml::Table>(text)
                    .map_err(|e| format!("plugin_settings_toml 解析失败: {e}"))?,
            ),
            _ => None,
        };
        let settings_key = settings_table
            .as_ref()
            .map(|table| toml::to_string(table).unwrap_or_default())
            .unwrap_or_default();
        let cache_key = format!("{}|{}", dir.to_string_lossy(), settings_key);
        let dir_key = dir.to_string_lossy().to_string();
        let detector = self.acquire_detector(&cache_key, plugin_id, &dir_key, || {
            let manifest_path = dir.join("plugin.toml");
            if manifest_path.is_file() {
                let manifest = PluginManifest::from_toml_file(&manifest_path)
                    .map_err(|e| format!("读取 plugin.toml 失败: {e}"))?;
                let ext = manifest
                    .extensions
                    .iter()
                    .find(|e| e.point == ExtensionPointId::RecognizeDetector)
                    .ok_or_else(|| "清单缺少 recognize.detector".to_string())?;
                let config = YoloDetectorConfig::from_extension_decl(
                    &manifest.id,
                    ext,
                    settings_table.as_ref(),
                    |_pid, rel| resolve_asset(&dir, rel).ok(),
                )
                .map_err(|e| format!("解析检测器配置失败: {e}"))?;
                let model_rel = ext
                    .model_file()
                    .ok_or_else(|| "缺少 model_file".to_string())?;
                let model_path = resolve_asset(&dir, model_rel)?;
                let (session, backend) =
                    load_model(&model_path).map_err(|e| format!("加载模型失败: {e}"))?;
                Ok(OnnxYoloDetector::from_config(session, config, backend)
                    .with_fallback_model_path(&model_path))
            } else if plugin_id == "pitta.detector.bird" {
                let model_path = resolve_asset(&dir, "bird_det.onnx")?;
                let config = builtin_bird_detector_config(settings_table.as_ref())?;
                let (session, backend) =
                    load_model(&model_path).map_err(|e| format!("加载模型失败: {e}"))?;
                Ok(OnnxYoloDetector::from_config(session, config, backend)
                    .with_fallback_model_path(&model_path))
            } else {
                Err(format!(
                    "读取 plugin.toml 失败: {} 不存在",
                    manifest_path.display()
                ))
            }
        })?;
        let meta = LetterBoxMeta {
            pad_x,
            pad_y,
            scaled_w,
            scaled_h,
        };
        let is_rescue = params
            .get("rescue")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_weak_aerial = params
            .get("include_weak_aerial")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_rescue {
            let rescued = {
                let mut detector = detector.lock().unwrap_or_else(|e| e.into_inner());
                detector
                    .detect_rescue_letterbox(&data, meta, score_floor, include_weak_aerial)
                    .map_err(|e| format!("补救检测失败: {e}"))?
            };
            let mut out = Vec::with_capacity(rescued.len());
            for cand in rescued {
                let x1 = cand.bbox.x1 * scaled_w + pad_x;
                let y1 = cand.bbox.y1 * scaled_h + pad_y;
                let x2 = cand.bbox.x2 * scaled_w + pad_x;
                let y2 = cand.bbox.y2 * scaled_h + pad_y;
                out.push(json!({
                    "bbox": [x1, y1, x2, y2],
                    "score": cand.score,
                    "class": cand.kind.class_name(),
                }));
            }
            return Ok(json!({ "candidates": out }));
        }
        let candidates = {
            let mut detector = detector.lock().unwrap_or_else(|e| e.into_inner());
            detector
                .detect_letterbox(&data, meta, score_floor)
                .map_err(|e| format!("检测失败: {e}"))?
        };
        let mut out = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let x1 = candidate.bbox.x1 * scaled_w + pad_x;
            let y1 = candidate.bbox.y1 * scaled_h + pad_y;
            let x2 = candidate.bbox.x2 * scaled_w + pad_x;
            let y2 = candidate.bbox.y2 * scaled_h + pad_y;
            let class = CLASS_NAMES
                .get(candidate.class_id)
                .copied()
                .unwrap_or("unknown");
            out.push(json!({
                "bbox": [x1, y1, x2, y2],
                "score": candidate.score,
                "class": class,
            }));
        }
        Ok(json!({ "candidates": out }))
    }

    fn vision_request(&self, method: &str, params: &Value) -> Result<Value, String> {
        let plugin_id = params
            .get("plugin_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let plugin_dir_raw = params
            .get("plugin_dir")
            .and_then(Value::as_str)
            .ok_or_else(|| "缺少 plugin_dir".to_string())?;
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .ok_or_else(|| "缺少 mode".to_string())?;
        let kind = match method {
            "host.inference.vision.classify" => "classify",
            "host.inference.vision.embed" => "embed",
            "host.inference.vision.denoise" => "denoise",
            "host.inference.vision.upscale" => "upscale",
            other => return Err(format!("未知方法: {other}")),
        };
        // 任务在入口即注册，并用 RAII 守卫保证任意提前返回/异常都会清理任务表。
        let task_guard = if matches!(kind, "denoise" | "upscale") {
            self.begin_task(params).map(|task_id| TaskGuard {
                broker: self,
                task_id,
            })
        } else {
            None
        };
        let task_id = task_guard.as_ref().map(|guard| guard.task_id.clone());
        let cancel = task_id.as_deref().and_then(|id| self.task_cancel_flag(id));
        if cancel
            .as_deref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            return Err("任务已取消".to_string());
        }
        let dir = strip_windows_verbatim(
            PathBuf::from(plugin_dir_raw)
                .canonicalize()
                .map_err(|e| format!("插件目录无效 ({plugin_dir_raw}): {e}"))?,
        );
        let target_mode = match kind {
            "denoise" => "denoise",
            "upscale" => "upscale",
            "classify" | "embed" => {
                if mode == "birdtrace" {
                    "birdtrace"
                } else {
                    "bioclip"
                }
            }
            _ => mode,
        };
        let host_data_dir_raw = params
            .get("host_data_dir")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.clone());
        let host_data_dir = host_data_dir_raw
            .canonicalize()
            .map(strip_windows_verbatim)
            .unwrap_or(host_data_dir_raw);
        let host_catalog_db = params
            .get("host_catalog_db")
            .and_then(Value::as_str)
            .map(str::to_string);
        let region = params.get("region").and_then(Value::as_str).unwrap_or("");
        let settings_table = match params.get("plugin_settings_toml").and_then(Value::as_str) {
            Some(text) if !text.trim().is_empty() => Some(
                toml::from_str::<toml::Table>(text)
                    .map_err(|e| format!("plugin_settings_toml 解析失败: {e}"))?,
            ),
            _ => None,
        };
        let settings_key = settings_table
            .as_ref()
            .map(|table| toml::to_string(table).unwrap_or_default())
            .unwrap_or_default();
        let model_file_override = params
            .get("model_file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let key = match model_file_override {
            Some(mf) => format!(
                "{}|{}|{}|{}|{}",
                dir.to_string_lossy(),
                target_mode,
                host_data_dir.display(),
                settings_key,
                mf
            ),
            None => format!(
                "{}|{}|{}|{}",
                dir.to_string_lossy(),
                target_mode,
                host_data_dir.display(),
                settings_key
            ),
        };
        let dir_key = dir.to_string_lossy().to_string();
        let loaded = self.acquire_vision(&key, &plugin_id, &dir_key, || {
            load_backend_with_model(
                &plugin_id,
                &dir,
                target_mode,
                &host_data_dir,
                settings_table.as_ref(),
                region,
                model_file_override,
            )
        })?;
        if cancel
            .as_deref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            return Err("任务已取消".to_string());
        }
        match kind {
            "classify" => {
                let (img, bbox) = decode_image(params)?;
                let catalog_arc = self.acquire_catalog(host_catalog_db.as_deref())?;
                let classified = {
                    let mut backend = loaded.lock().unwrap_or_else(|e| e.into_inner());
                    let catalog = catalog_arc.lock().unwrap_or_else(|e| e.into_inner());
                    backend.set_region(region);
                    match &mut *backend {
                        VisionBackend::BioClip(clf) => clf.classify(&catalog, &img, bbox),
                        VisionBackend::BirdTrace(clf) => clf.classify(&catalog, &img, bbox),
                        _ => return Err("当前后端不支持 classify".to_string()),
                    }
                    .map_err(|e| format!("分类失败: {e}"))?
                };
                Ok(json!({
                    "taxon": classified.taxon,
                    "classIndex": classified.class_index,
                    "confidence": classified.confidence,
                    "candidates": classified.candidates,
                    "failure": failure_name(classified.failure),
                }))
            }
            "embed" => {
                let (img, bbox) = decode_image(params)?;
                let vector = {
                    let mut backend = loaded.lock().unwrap_or_else(|e| e.into_inner());
                    backend.set_region(region);
                    match &mut *backend {
                        VisionBackend::BioClip(clf) => clf.embed_region(&img, bbox),
                        VisionBackend::BirdTrace(_) => Ok(None),
                        _ => return Err("当前后端不支持 embed".to_string()),
                    }
                    .map_err(|e| format!("向量提取失败: {e}"))?
                };
                Ok(json!({ "vector": vector }))
            }
            "denoise" => {
                let request = decode_enhance_request(params)?;
                if cancel
                    .as_deref()
                    .is_some_and(|flag| flag.load(Ordering::SeqCst))
                {
                    return Err("任务已取消".to_string());
                }
                let outcome = {
                    let mut backend = loaded.lock().unwrap_or_else(|e| e.into_inner());
                    let VisionBackend::Denoise(denoiser) = &mut *backend else {
                        return Err("当前后端不是降噪器".to_string());
                    };
                    let mut progress = |p: photo_plugins::enhance::denoise::DenoiseProgress| {
                        if let Some(id) = task_id.as_deref() {
                            self.notify_progress(id, p.done_tiles as u64, p.total_tiles as u64);
                        }
                    };
                    denoiser.denoise_rgb8(
                        &request.image,
                        request.strength,
                        cancel.as_deref(),
                        &mut progress,
                    )
                };
                let out = outcome.map_err(|e| e.to_string())?;
                let out_png = encode_rgb_png(&out)?;
                Ok(json!({ "image_png_b64": BASE64.encode(&out_png) }))
            }
            "upscale" => {
                let request = decode_enhance_request(params)?;
                if cancel
                    .as_deref()
                    .is_some_and(|flag| flag.load(Ordering::SeqCst))
                {
                    return Err("任务已取消".to_string());
                }
                let outcome = {
                    let mut backend = loaded.lock().unwrap_or_else(|e| e.into_inner());
                    let VisionBackend::Upscale(upscaler) = &mut *backend else {
                        return Err("当前后端不是超分器".to_string());
                    };
                    let mut progress = |p: photo_plugins::enhance::upscale::UpscaleProgress| {
                        if let Some(id) = task_id.as_deref() {
                            self.notify_progress(id, p.done_tiles as u64, p.total_tiles as u64);
                        }
                    };
                    upscaler.upscale_rgb8(
                        &request.image,
                        request.strength,
                        cancel.as_deref(),
                        &mut progress,
                    )
                };
                let out = outcome.map_err(|e| e.to_string())?;
                let (width, height) = out.dimensions();
                let out_png = encode_rgb_png(&out)?;
                Ok(json!({
                    "image_png_b64": BASE64.encode(&out_png),
                    "width": width,
                    "height": height,
                }))
            }
            _ => unreachable!(),
        }
    }
}

fn backend_name(backend: Backend) -> &'static str {
    match backend {
        Backend::DirectML => "directml",
        Backend::Cpu => "cpu",
    }
}

fn alloc_handle(state: &mut BrokerState, plugin_id: &str, cache_key: &str) -> String {
    state.next_handle += 1;
    let handle_id = format!("h{}", state.next_handle);
    state.handles.insert(
        (plugin_id.to_string(), handle_id.clone()),
        cache_key.to_string(),
    );
    handle_id
}

/// 任务清理守卫：无论正常返回、提前错误还是 panic，都会从任务表移除任务。
struct TaskGuard<'a> {
    broker: &'a Broker,
    task_id: String,
}

impl Drop for TaskGuard<'_> {
    fn drop(&mut self) {
        self.broker.end_task(&self.task_id);
    }
}

/// 判断存储路径是否属于给定插件目录（按路径分量匹配，避免 `/p/foo` 误匹配 `/p/foo2`）。
fn dir_matches(stored: &str, dir: Option<&Path>) -> bool {
    let Some(dir) = dir else {
        return false;
    };
    if stored.is_empty() || dir.as_os_str().is_empty() {
        return false;
    }
    let stored = Path::new(stored);
    stored == dir || stored.starts_with(dir)
}

fn required_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    let value = params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("缺少 {key}"))?;
    if value.trim().is_empty() {
        return Err(format!("缺少 {key}"));
    }
    Ok(value)
}

fn required_f32(params: &Value, key: &str) -> Result<f32, String> {
    let value = params
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("缺少 {key}"))?;
    if !value.is_finite() {
        return Err(format!("{key} 必须为有限数值"));
    }
    Ok(value as f32)
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == flag {
            args.get(i + 1).cloned()
        } else {
            arg.strip_prefix(&format!("{flag}=")).map(str::to_string)
        }
    })
}

fn resolve_asset(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("资产路径非法（不允许绝对路径或 ..）: {rel}"));
    }
    let canonical_dir = dir
        .canonicalize()
        .map_err(|e| format!("插件目录无效 ({}): {e}", dir.display()))?;
    let path = dir.join(rel_path);
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("缺少插件资产 ({}): {e}", path.display()))?;
    if !canonical.starts_with(&canonical_dir) {
        return Err(format!("资产路径必须位于插件目录内: {rel}"));
    }
    if !canonical.is_file() {
        return Err(format!("资产路径不是文件: {rel}"));
    }
    Ok(strip_windows_verbatim(canonical))
}

/// Windows 下剥离 `canonicalize()` 附加的 `\\?\` 扩展前缀（避免 ONNX Runtime / SQLite
/// 路径解析异常或错误提示泄露内部前缀）；长路径（>= 260 UTF-16 单元）保留原前缀。
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let Some(raw) = path.to_str() else {
            return path;
        };
        if let Some(rest) = raw
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        {
            let unc = format!(r"\\{rest}");
            if unc.encode_utf16().count() < 260 {
                return PathBuf::from(unc);
            }
            return path;
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/')
                && rest.encode_utf16().count() < 260
            {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

fn settings_map(
    plugin_settings: Option<&toml::Table>,
    plugin_id: &str,
) -> Option<BTreeMap<String, toml::Table>> {
    plugin_settings.map(|table| {
        let mut map = BTreeMap::new();
        map.insert(plugin_id.to_string(), table.clone());
        map
    })
}

fn toml_f32(value: &toml::Value) -> Option<f32> {
    match value {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

fn routing_or_setting_f32(
    decl: &ExtensionDecl,
    plugin_settings: Option<&toml::Table>,
    key: &str,
) -> Option<f32> {
    plugin_settings
        .and_then(|table| {
            table.get(key).and_then(toml_f32).or_else(|| {
                table
                    .get("routing")
                    .and_then(toml::Value::as_table)
                    .and_then(|rt| rt.get(key))
                    .and_then(toml_f32)
            })
        })
        .or_else(|| {
            decl.get_table("routing")
                .and_then(|rt| rt.get(key))
                .and_then(toml_f32)
        })
        .or_else(|| decl.get_f32(key))
}

fn routing_or_setting_bool(
    decl: &ExtensionDecl,
    plugin_settings: Option<&toml::Table>,
    key: &str,
) -> Option<bool> {
    plugin_settings
        .and_then(|table| {
            table.get(key).and_then(toml::Value::as_bool).or_else(|| {
                table
                    .get("routing")
                    .and_then(toml::Value::as_table)
                    .and_then(|rt| rt.get(key))
                    .and_then(toml::Value::as_bool)
            })
        })
        .or_else(|| {
            decl.get_table("routing")
                .and_then(|rt| rt.get(key))
                .and_then(toml::Value::as_bool)
        })
        .or_else(|| decl.get_bool(key))
}

/// 从 `[extensions.routing]` 与用户 `plugin_settings` 解析 Standalone 防误检守卫配置（用户设置优先）。
fn parse_standalone_guard(
    decl: &ExtensionDecl,
    plugin_settings: Option<&toml::Table>,
) -> StandaloneGuardConfig {
    let mut guard = StandaloneGuardConfig::default();
    if let Some(v) = routing_or_setting_f32(decl, plugin_settings, "standalone_min_det_score")
        && v.is_finite()
    {
        guard.min_det_score = v.clamp(0.05, 0.99);
    }
    if let Some(v) = routing_or_setting_f32(decl, plugin_settings, "standalone_min_confidence")
        && v.is_finite()
    {
        guard.min_confidence = v.clamp(0.0, 100.0);
    }
    if let Some(v) = routing_or_setting_bool(decl, plugin_settings, "standalone_allow_whole_image")
    {
        guard.allow_whole_image_fallback = v;
    }
    guard
}

/// 构造内置 YOLO11s 鸟类/哺乳类检测器配置（与 `pitta.detector.bird/class_map.json` 对齐：
/// COCO 80 类中 14=bird、15..=23=mammal）。
fn builtin_bird_detector_config(
    plugin_settings: Option<&toml::Table>,
) -> Result<YoloDetectorConfig, String> {
    let mut pairs = Vec::with_capacity(10);
    pairs.push((14usize, 1usize)); // bird
    for raw_id in 15usize..=23usize {
        pairs.push((raw_id, 2usize)); // mammal
    }
    let class_map = DetectorClassMap::from_pairs(pairs, Some(80))
        .map_err(|e| format!("构造内置鸟类检测器映射表失败: {e}"))?
        .with_weak_aerial_pairs([(4, "airplane"), (33, "kite")]);
    let setting_num = |key: &str| {
        plugin_settings
            .and_then(|t| t.get(key))
            .and_then(toml_f32)
            .filter(|v| v.is_finite())
    };
    Ok(YoloDetectorConfig {
        plugin_id: "pitta.detector.bird".to_string(),
        input_size: 640,
        pad_value: photo_recognize::detect::LETTERBOX_PAD_VAL,
        output_layout: DetectorOutputLayout::UltralyticsTransposed,
        box_coords: DetectorBoxCoords::Pixel,
        score_threshold: setting_num("score_threshold")
            .unwrap_or(0.25)
            .clamp(0.01, 0.99),
        standalone_min_score: setting_num("standalone_min_score")
            .unwrap_or(0.45)
            .clamp(0.05, 0.99),
        nms_iou: setting_num("nms_iou").unwrap_or(0.45).clamp(0.05, 0.95),
        apply_nms: None,
        non_bio_suppress_ratio: Some(1.15),
        plant_over_bird_suppress_ratio: None,
        collapse_plant_hierarchy: false,
        collapse_animal_hierarchy: false,
        clean_plant_overlap_iou: None,
        is_bird_specialist: true,
        provided_classes: vec!["bird".to_string(), "mammal".to_string()].into(),
        class_map,
    })
}

fn load_builtin_birdtrace_backend(
    dir: &Path,
    builtin_data_dir: &Path,
    plugin_settings: Option<&toml::Table>,
    region: &str,
) -> Result<VisionBackend, String> {
    let model_path = resolve_asset(dir, "birdtrace.onnx")?;
    let map_path = [
        dir.join("birdtrace_map.json"),
        builtin_data_dir.join("taxon").join("birdtrace_map.json"),
        builtin_data_dir.join("birdtrace_map.json"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or_else(|| {
        format!(
            "缺少内置 BirdTrace 映射表 birdtrace_map.json（已查 {} 与 {}）",
            dir.display(),
            builtin_data_dir.display()
        )
    })?;
    let (session, backend) = load_model(&model_path).map_err(|e| format!("加载模型失败: {e}"))?;
    let setting_num = |key: &str| {
        plugin_settings
            .and_then(|t| t.get(key))
            .and_then(toml_f32)
            .filter(|v| v.is_finite())
    };
    let guard = StandaloneGuardConfig {
        min_det_score: setting_num("standalone_min_det_score")
            .unwrap_or(0.45)
            .clamp(0.05, 0.99),
        min_confidence: setting_num("standalone_min_confidence")
            .unwrap_or(55.0)
            .clamp(0.0, 100.0),
        allow_whole_image_fallback: plugin_settings
            .and_then(|t| t.get("standalone_allow_whole_image"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
    };
    let direct_min_det_score = setting_num("direct_min_det_score")
        .unwrap_or(0.60)
        .clamp(0.0, 1.0);
    let verify_below_confidence = setting_num("verify_below_confidence")
        .unwrap_or(85.0)
        .clamp(0.0, 100.0);
    let clf = BirdTraceClassifier::with_region_and_fallback(
        session,
        &map_path,
        dir,
        builtin_data_dir,
        region,
        "pitta.classifier.birdtrace".to_string(),
        guard,
    )
    .map_err(|e| format!("装配 BirdTrace 失败: {e}"))?
    .with_fallback_model_path(&model_path, backend)
    .with_extension_overrides(
        vec!["Aves".to_string()],
        vec!["bird".to_string()],
        100,
        direct_min_det_score,
        verify_below_confidence,
    );
    Ok(VisionBackend::BirdTrace(clf))
}

fn load_builtin_denoise_studio_backend(
    requested_plugin_id: &str,
    dir: &Path,
    plugin_settings: Option<&toml::Table>,
    model_file_override: Option<&str>,
) -> Result<VisionBackend, String> {
    let model_rel = model_file_override.unwrap_or("scunet_color_real_psnr.onnx");
    resolve_asset(dir, model_rel)?;
    if !matches!(
        model_rel,
        "scunet_color_real_psnr.onnx" | "scunet_color_real_gan.onnx"
    ) {
        return Err(format!("不支持的内置降噪模型文件: {model_rel}"));
    }
    let mut decl_params = toml::Table::new();
    decl_params.insert(
        "model_file".to_string(),
        toml::Value::String(model_rel.to_string()),
    );
    decl_params.insert("tile_size".to_string(), toml::Value::Integer(512));
    decl_params.insert("overlap".to_string(), toml::Value::Integer(64));
    decl_params.insert("align_multiple".to_string(), toml::Value::Integer(64));
    decl_params.insert(
        "input_name".to_string(),
        toml::Value::String("image".to_string()),
    );
    decl_params.insert(
        "output_name".to_string(),
        toml::Value::String("denoised".to_string()),
    );
    let decl = ExtensionDecl {
        point: ExtensionPointId::EnhanceDenoiser,
        driver: Some("onnx_tiled_rgb".to_string()),
        priority: Some(100),
        params: decl_params,
    };
    let plugin_name = if model_rel == "scunet_color_real_gan.onnx" {
        "DeepPRIME XD 羽丝 (SCUNet GAN)"
    } else {
        "DeepPRIME 均衡 (SCUNet PSNR)"
    };
    let denoiser = OnnxTiledRgbDenoiser::from_install_dir(
        requested_plugin_id,
        plugin_name,
        dir,
        &decl,
        settings_map(plugin_settings, requested_plugin_id).as_ref(),
    )
    .map_err(|e| format!("装配降噪器失败: {e}"))?;
    Ok(VisionBackend::Denoise(denoiser))
}

#[cfg(test)]
fn load_backend(
    requested_plugin_id: &str,
    dir: &Path,
    mode: &str,
    builtin_data_dir: &Path,
    plugin_settings: Option<&toml::Table>,
    region: &str,
) -> Result<VisionBackend, String> {
    load_backend_with_model(
        requested_plugin_id,
        dir,
        mode,
        builtin_data_dir,
        plugin_settings,
        region,
        None,
    )
}

fn load_backend_with_model(
    requested_plugin_id: &str,
    dir: &Path,
    mode: &str,
    builtin_data_dir: &Path,
    plugin_settings: Option<&toml::Table>,
    region: &str,
    model_file_override: Option<&str>,
) -> Result<VisionBackend, String> {
    let manifest_path = dir.join("plugin.toml");
    if !manifest_path.is_file() {
        if mode == "birdtrace" && requested_plugin_id == "pitta.classifier.birdtrace" {
            return load_builtin_birdtrace_backend(dir, builtin_data_dir, plugin_settings, region);
        }
        if mode == "denoise" && requested_plugin_id == "pitta.bundled.denoise-studio" {
            return load_builtin_denoise_studio_backend(
                requested_plugin_id,
                dir,
                plugin_settings,
                model_file_override,
            );
        }
        return Err(format!(
            "读取 plugin.toml 失败: {} 不存在",
            manifest_path.display()
        ));
    }
    let manifest = PluginManifest::from_toml_file(&manifest_path)
        .map_err(|e| format!("读取 plugin.toml 失败: {e}"))?;
    let plugin_id = manifest.id.clone();
    match mode {
        "bioclip" => {
            let ext = manifest
                .extensions
                .iter()
                .find(|e| e.point == ExtensionPointId::RecognizeTaxonIndex)
                .ok_or_else(|| "清单缺少 recognize.taxon_index".to_string())?;
            let visual = manifest
                .extensions
                .iter()
                .find(|e| e.point == ExtensionPointId::RecognizeVisualEmbedder);
            let model_rel = visual
                .and_then(|v| v.model_file())
                .or_else(|| ext.model_file())
                .ok_or_else(|| "缺少 model_file".to_string())?;
            let npy_rel = ext.emb_npy().ok_or_else(|| "缺少 emb_npy".to_string())?;
            let labels_rel = ext
                .labels_json()
                .ok_or_else(|| "缺少 labels_json".to_string())?;
            let model_path = resolve_asset(dir, model_rel)?;
            let npy_path = resolve_asset(dir, npy_rel)?;
            let labels_path = resolve_asset(dir, labels_rel)?;
            let assets = BioClipAssets::load_with_files_and_fallback(
                &npy_path,
                &labels_path,
                dir,
                builtin_data_dir,
            )
            .map_err(|e| format!("加载 BioCLIP 资产失败: {e}"))?;
            let (session, backend) =
                load_model(&model_path).map_err(|e| format!("加载模型失败: {e}"))?;
            let clf =
                BioClipClassifier::from_assets_and_session(session, assets, region, plugin_id)
                    .with_fallback_model_path(&model_path, backend);
            Ok(VisionBackend::BioClip(clf))
        }
        "birdtrace" => {
            let ext = manifest
                .extensions
                .iter()
                .find(|e| e.point == ExtensionPointId::RecognizeSpecialist)
                .ok_or_else(|| "清单缺少 recognize.specialist".to_string())?;
            let model_rel = ext
                .model_file()
                .ok_or_else(|| "缺少 model_file".to_string())?;
            let map_rel = ext.map_file().ok_or_else(|| "缺少 map_file".to_string())?;
            let model_path = resolve_asset(dir, model_rel)?;
            let map_path = resolve_asset(dir, map_rel)?;
            let (session, backend) =
                load_model(&model_path).map_err(|e| format!("加载模型失败: {e}"))?;
            let guard = parse_standalone_guard(ext, plugin_settings);
            let direct_min_det_score =
                routing_or_setting_f32(ext, plugin_settings, "direct_min_det_score")
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 1.0))
                    .unwrap_or(0.60);
            let verify_below_confidence =
                routing_or_setting_f32(ext, plugin_settings, "verify_below_confidence")
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 100.0))
                    .unwrap_or(85.0);
            let clf = BirdTraceClassifier::with_region_and_fallback(
                session,
                &map_path,
                dir,
                builtin_data_dir,
                region,
                plugin_id,
                guard,
            )
            .map_err(|e| format!("装配 BirdTrace 失败: {e}"))?
            .with_fallback_model_path(&model_path, backend)
            .with_extension_overrides(
                ext.domains(),
                ext.trigger_classes(),
                ext.priority.unwrap_or(100),
                direct_min_det_score,
                verify_below_confidence,
            );
            Ok(VisionBackend::BirdTrace(clf))
        }
        "denoise" => {
            let decl = manifest
                .extensions
                .iter()
                .find(|e| e.point == ExtensionPointId::EnhanceDenoiser)
                .ok_or_else(|| "清单缺少 enhance.denoiser".to_string())?;
            let model_rel = decl
                .model_file()
                .ok_or_else(|| "缺少 model_file".to_string())?;
            resolve_asset(dir, model_rel)?;
            let denoiser = OnnxTiledRgbDenoiser::from_install_dir(
                &manifest.id,
                &manifest.name,
                dir,
                decl,
                settings_map(plugin_settings, &manifest.id).as_ref(),
            )
            .map_err(|e| format!("装配降噪器失败: {e}"))?;
            Ok(VisionBackend::Denoise(denoiser))
        }
        "upscale" => {
            let decl = manifest
                .extensions
                .iter()
                .find(|e| e.point == ExtensionPointId::EnhanceUpscaler)
                .ok_or_else(|| "清单缺少 enhance.upscaler".to_string())?;
            let model_rel = decl
                .model_file()
                .ok_or_else(|| "缺少 model_file".to_string())?;
            resolve_asset(dir, model_rel)?;
            let upscaler = OnnxTiledRgbUpscaler::from_install_dir(
                &manifest.id,
                &manifest.name,
                dir,
                decl,
                settings_map(plugin_settings, &manifest.id).as_ref(),
            )
            .map_err(|e| format!("装配超分器失败: {e}"))?;
            Ok(VisionBackend::Upscale(upscaler))
        }
        other => Err(format!("未知模式: {other}")),
    }
}

fn failure_name(failure: RecognitionFailureStage) -> &'static str {
    match failure {
        RecognitionFailureStage::None => "none",
        RecognitionFailureStage::Detection => "detection",
        RecognitionFailureStage::Classification => "classification",
        RecognitionFailureStage::Mapping => "mapping",
        RecognitionFailureStage::Assets => "assets",
    }
}

fn parse_optional_semantic_bbox(params: &Value) -> Result<Option<BBox>, String> {
    match params.get("bbox") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(_)) => {
            let arr: [f32; 4] = serde_json::from_value(params["bbox"].clone())
                .map_err(|e| format!("bbox 格式错误: {e}"))?;
            if !arr.iter().all(|v| v.is_finite()) {
                return Err("bbox 必须为有限数值".to_string());
            }
            Ok(Some(BBox::new(arr[0], arr[1], arr[2], arr[3])))
        }
        Some(Value::Object(obj)) => {
            let read_coord = |key: &str| -> Result<f32, String> {
                let n = obj
                    .get(key)
                    .and_then(Value::as_f64)
                    .ok_or_else(|| format!("bbox 缺少 {key}"))?;
                if !n.is_finite() {
                    return Err(format!("bbox.{key} 必须为有限数值"));
                }
                Ok(n as f32)
            };
            Ok(Some(BBox::new(
                read_coord("x1")?,
                read_coord("y1")?,
                read_coord("x2")?,
                read_coord("y2")?,
            )))
        }
        Some(_) => Err("bbox 格式错误".to_string()),
    }
}

fn decode_png_b64(params: &Value) -> Result<Vec<u8>, String> {
    let encoded = params
        .get("image_png_b64")
        .and_then(Value::as_str)
        .ok_or_else(|| "缺少 image_png_b64 或 image_path".to_string())?;
    BASE64
        .decode(encoded)
        .map_err(|e| format!("image_png_b64 解码失败: {e}"))
}

fn decode_image_from_path(raw: &str) -> Result<DynamicImage, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("image_path 不能为空或包含空字符".to_string());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!(
            "image_path 非法（必须为不含 .. 的绝对路径）: {raw}"
        ));
    }
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("image_path 不可访问 ({raw}): {e}"))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| format!("读取 image_path 元数据失败 ({raw}): {e}"))?;
    if !meta.is_file() {
        return Err(format!("image_path 不是普通文件: {raw}"));
    }
    if meta.len() == 0 || meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(format!(
            "image_path 文件体积超出允许范围 ({} 字节): {raw}",
            meta.len()
        ));
    }
    let bytes =
        std::fs::read(&canonical).map_err(|e| format!("读取 image_path 失败 ({raw}): {e}"))?;
    image::load_from_memory(&bytes).map_err(|e| format!("解码图片失败: {e}"))
}

/// 解码图像输入：支持可选 `image_path`（校验后的绝对路径），向后兼容 `image_png_b64`。
fn decode_image_input(params: &Value) -> Result<DynamicImage, String> {
    match params.get("image_path") {
        Some(Value::String(raw)) => decode_image_from_path(raw),
        Some(Value::Null) | None => {
            let bytes = decode_png_b64(params)?;
            image::load_from_memory(&bytes).map_err(|e| format!("解码图片失败: {e}"))
        }
        Some(_) => Err("image_path 必须为字符串".to_string()),
    }
}

fn decode_image(params: &Value) -> Result<(DynamicImage, BBox), String> {
    let mut img = decode_image_input(params)?;
    let has_roi = match params.get("roi") {
        Some(Value::Null) | None => false,
        Some(val) => {
            let roi: [u32; 4] =
                serde_json::from_value(val.clone()).map_err(|e| format!("roi 格式错误: {e}"))?;
            let [x, y, w, h] = roi;
            if w == 0
                || h == 0
                || x.checked_add(w).is_none_or(|end| end > img.width())
                || y.checked_add(h).is_none_or(|end| end > img.height())
            {
                return Err(format!(
                    "roi 越界或尺寸非法: [{x}, {y}, {w}, {h}]（原图 {}x{}）",
                    img.width(),
                    img.height()
                ));
            }
            img = img.crop_imm(x, y, w, h);
            true
        }
    };
    let pre_cropped = params
        .get("pre_cropped")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let bbox = match params.get("bbox") {
        Some(Value::Null) | None if pre_cropped || has_roi => BBox::full(),
        Some(val) if !val.is_null() => {
            let bbox_arr: [f32; 4] =
                serde_json::from_value(val.clone()).map_err(|e| format!("bbox 格式错误: {e}"))?;
            if !bbox_arr.iter().all(|v| v.is_finite()) {
                return Err("bbox 必须为有限数值".to_string());
            }
            BBox::new(bbox_arr[0], bbox_arr[1], bbox_arr[2], bbox_arr[3])
        }
        _ => return Err("缺少 bbox".to_string()),
    };
    Ok((img, bbox))
}

#[derive(Debug)]
struct EnhanceRequest {
    image: RgbImage,
    strength: Option<f32>,
}

fn decode_enhance_request(params: &Value) -> Result<EnhanceRequest, String> {
    let image = decode_image_input(params)?.to_rgb8();
    if let Some(width) = params.get("width").and_then(Value::as_u64) {
        if width != u64::from(image.width()) {
            return Err(format!(
                "width 与图像不一致: 声明 {width}，实际 {}",
                image.width()
            ));
        }
    }
    if let Some(height) = params.get("height").and_then(Value::as_u64) {
        if height != u64::from(image.height()) {
            return Err(format!(
                "height 与图像不一致: 声明 {height}，实际 {}",
                image.height()
            ));
        }
    }
    let strength = match params.get("strength") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_f64()
                .ok_or_else(|| "strength 必须为数值".to_string())? as f32,
        ),
    };
    Ok(EnhanceRequest { image, strength })
}

fn encode_rgb_png(img: &RgbImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("编码图片失败: {e}"))?;
    Ok(out)
}

/// 单个连接上允许同时在途的请求上限，超出立即回错误而不是无限创建线程。
const MAX_BROKER_CONCURRENCY: usize = 64;

struct BrokerInflight(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for BrokerInflight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn handle_connection(stream: SocketStream, broker: Arc<Broker>) {
    let writer = match stream.try_clone() {
        Ok(clone) => Arc::new(Mutex::new(clone)),
        Err(err) => {
            eprintln!("[broker] 初始化连接失败: {err}");
            return;
        }
    };
    let shutdown_stream = match stream.try_clone() {
        Ok(clone) => clone,
        Err(err) => {
            eprintln!("[broker] 初始化关闭句柄失败: {err}");
            return;
        }
    };
    {
        let notify_writer = Arc::clone(&writer);
        broker.set_notifier(move |method, params| {
            let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
            let mut guard = notify_writer.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(err) = write_frame(&mut *guard, &message) {
                eprintln!("[broker] 写入通知失败: {err}");
            }
        });
    }
    let inflight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut read_stream = stream;
    loop {
        let message = match read_frame(&mut read_stream) {
            Ok(Some(value)) => value,
            Ok(None) => break,
            Err(err) => {
                eprintln!("[broker] 读取请求失败: {err}");
                break;
            }
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let id = message.get("id").cloned();
        if id.is_none() {
            // 通知：处理但不回复。当前宿主只发送轻量控制通知，直接在读循环内处理，避免无界线程。
            let _ = broker.handle(&method, &params);
            continue;
        }
        if inflight.load(Ordering::Acquire) >= MAX_BROKER_CONCURRENCY {
            let response = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32001, "message": "推理服务并发超限"},
            });
            let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = write_frame(&mut *guard, &response);
            continue;
        }
        inflight.fetch_add(1, Ordering::AcqRel);
        let guard = BrokerInflight(Arc::clone(&inflight));
        let broker = Arc::clone(&broker);
        let reply_writer = Arc::clone(&writer);
        let shutdown_stream = shutdown_stream.try_clone().ok();
        let id_for_reply = id.clone();
        let spawn_result = std::thread::Builder::new()
            .name("broker-request".into())
            .spawn(move || {
                let _guard = guard;
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    broker.handle(&method, &params)
                }));
                let response = match outcome {
                    Ok(Ok(result)) => {
                        json!({"jsonrpc": "2.0", "id": id_for_reply, "result": result})
                    }
                    Ok(Err(message)) => {
                        let code = if message.starts_with("未知方法") {
                            -32601
                        } else {
                            -32000
                        };
                        json!({"jsonrpc": "2.0", "id": id_for_reply, "error": {"code": code, "message": message}})
                    }
                    Err(_) => json!({
                        "jsonrpc": "2.0",
                        "id": id_for_reply,
                        "error": {"code": -32000, "message": "推理服务处理异常"}
                    }),
                };
                let mut reply_writer = reply_writer.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(err) = write_frame(&mut *reply_writer, &response) {
                    eprintln!("[broker] 写入响应失败: {err}");
                    if let Some(stream) = shutdown_stream.as_ref() {
                        let _ = stream.shutdown();
                    }
                }
            });
        if spawn_result.is_err() {
            // 线程创建失败时关闭 guard 之前先回退计数：guard 已随闭包移交失败返回；这里手动补偿。
            // 说明：spawn 失败时闭包被丢弃，guard 的 Drop 在这里已经执行，无需额外处理。
            let response = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32000, "message": "推理服务工作线程启动失败"},
            });
            let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
            let _ = write_frame(&mut *guard, &response);
        }
    }
}

/// 推理服务入口：绑定端点并处理宿主连接。
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let endpoint = arg_value(&args, "--socket")
        .or_else(|| std::env::var("PITTA_BROKER_SOCKET").ok())
        .unwrap_or_else(|| {
            eprintln!("用法: photo-inference-broker --socket <path|tcp://ip:port>");
            std::process::exit(2);
        });

    // 宿主退出时 stdin 管道关闭，本进程随之退出（父死子亡）。
    std::thread::spawn(|| {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 64];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(_) => {}
            }
        }
    });

    let listener = SocketListener::bind_endpoint(&endpoint).unwrap_or_else(|e| {
        eprintln!("[broker] 绑定 Socket 失败 ({endpoint}): {e}");
        std::process::exit(1);
    });
    let token = arg_value(&args, "--token").or_else(|| std::env::var("PITTA_BROKER_TOKEN").ok());
    let broker = Arc::new(Broker::new());
    // 先把实际监听端点回报宿主（回环 TCP 由服务自行绑定端口，消除端口抢占窗口）。
    println!("PITTA_BROKER_ENDPOINT {}", listener.endpoint());
    let _ = std::io::stdout().flush();
    loop {
        match listener.accept() {
            Ok(Some(mut stream)) => {
                if let Some(token) = token.as_deref()
                    && let Err(err) = accept_handshake(&mut stream, token)
                {
                    eprintln!("[broker] 拒绝未通过握手的连接: {err}");
                    let _ = stream.shutdown();
                    continue;
                }
                handle_connection(stream, Arc::clone(&broker));
                // 单宿主连接：宿主断开后退出。
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(err) => {
                eprintln!("[broker] accept 失败: {err}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    fn push_tag(field: u32, wire: u32, out: &mut Vec<u8>) {
        push_varint(u64::from((field << 3) | wire), out);
    }

    fn push_varint_field(field: u32, value: u64, out: &mut Vec<u8>) {
        push_tag(field, 0, out);
        push_varint(value, out);
    }

    fn push_bytes_field(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
        push_tag(field, 2, out);
        push_varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn push_str_field(field: u32, value: &str, out: &mut Vec<u8>) {
        push_bytes_field(field, value.as_bytes(), out);
    }

    fn tensor_value_info_with_type(name: &str, elem_type: u64, dims: &[i64]) -> Vec<u8> {
        let mut shape = Vec::new();
        for &dim in dims {
            let mut dim_proto = Vec::new();
            push_varint_field(1, dim as u64, &mut dim_proto);
            push_bytes_field(1, &dim_proto, &mut shape);
        }
        let mut tensor_type = Vec::new();
        push_varint_field(1, elem_type, &mut tensor_type);
        push_bytes_field(2, &shape, &mut tensor_type);
        let mut type_proto = Vec::new();
        push_bytes_field(1, &tensor_type, &mut type_proto);
        let mut info = Vec::new();
        push_str_field(1, name, &mut info);
        push_bytes_field(2, &type_proto, &mut info);
        info
    }

    fn tensor_value_info(name: &str, dims: &[i64]) -> Vec<u8> {
        tensor_value_info_with_type(name, 1, dims) // FLOAT
    }

    fn wrap_onnx_model(graph: &[u8]) -> Vec<u8> {
        let mut model = Vec::new();
        push_varint_field(1, 8, &mut model); // ir_version
        push_str_field(2, "photo-inference-broker-tests", &mut model);
        push_bytes_field(7, graph, &mut model);
        let mut opset = Vec::new();
        push_varint_field(2, 13, &mut opset);
        push_bytes_field(8, &opset, &mut model);
        model
    }

    /// 构造极小的 ONNX Identity 模型（指定元素类型）：输入 `input_name [1, width]` → 输出 `output_name [1, width]`。
    fn tiny_identity_onnx_with_type(
        input_name: &str,
        output_name: &str,
        elem_type: u64,
        width: i64,
    ) -> Vec<u8> {
        let mut node = Vec::new();
        push_str_field(1, input_name, &mut node);
        push_str_field(2, output_name, &mut node);
        push_str_field(3, "identity", &mut node);
        push_str_field(4, "Identity", &mut node);
        let mut graph = Vec::new();
        push_bytes_field(1, &node, &mut graph);
        push_str_field(2, "tiny_graph", &mut graph);
        push_bytes_field(
            11,
            &tensor_value_info_with_type(input_name, elem_type, &[1, width]),
            &mut graph,
        );
        push_bytes_field(
            12,
            &tensor_value_info_with_type(output_name, elem_type, &[1, width]),
            &mut graph,
        );
        wrap_onnx_model(&graph)
    }

    /// 构造极小的 ONNX Identity 模型：输入 `input_name [1, width]` → 输出 `output_name [1, width]`。
    fn tiny_identity_onnx(input_name: &str, output_name: &str, width: i64) -> Vec<u8> {
        tiny_identity_onnx_with_type(input_name, output_name, 1, width)
    }

    /// 构造极小的 End2End YOLO 模型：输入 x `[1,3,32,32]`，输出固定检测行 `[1, N, 6]`。
    fn tiny_detector_onnx(rows: &[[f32; 6]]) -> Vec<u8> {
        let mut tensor = Vec::new();
        push_varint_field(1, 1, &mut tensor);
        push_varint_field(1, rows.len() as u64, &mut tensor);
        push_varint_field(1, 6, &mut tensor);
        push_varint_field(2, 1, &mut tensor); // FLOAT
        let mut raw = Vec::new();
        for row in rows {
            for value in row {
                raw.extend_from_slice(&value.to_le_bytes());
            }
        }
        push_bytes_field(9, &raw, &mut tensor);
        let mut attr = Vec::new();
        push_str_field(1, "value", &mut attr);
        push_bytes_field(5, &tensor, &mut attr);
        push_varint_field(20, 4, &mut attr); // AttributeType::TENSOR
        let mut node = Vec::new();
        push_str_field(2, "y", &mut node);
        push_str_field(3, "const", &mut node);
        push_str_field(4, "Constant", &mut node);
        push_bytes_field(5, &attr, &mut node);
        let mut graph = Vec::new();
        push_bytes_field(1, &node, &mut graph);
        push_str_field(2, "detector_graph", &mut graph);
        push_bytes_field(11, &tensor_value_info("x", &[1, 3, 32, 32]), &mut graph);
        push_bytes_field(
            12,
            &tensor_value_info("y", &[1, rows.len() as i64, 6]),
            &mut graph,
        );
        wrap_onnx_model(&graph)
    }

    fn write_tiny_model(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), tiny_identity_onnx("x", "y", 4)).unwrap();
    }

    fn write_manifest(dir: &Path, body: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("plugin.toml"), body).unwrap();
    }

    fn open_params(plugin_id: &str, plugin_dir: &Path, model_path: &str) -> Value {
        json!({
            "plugin_id": plugin_id,
            "plugin_dir": plugin_dir.to_string_lossy(),
            "model_path": model_path,
        })
    }

    fn open_session(broker: &mut Broker, plugin_id: &str, dir: &Path, model: &str) -> Value {
        broker
            .handle(
                "host.inference.session.open",
                &open_params(plugin_id, dir, model),
            )
            .unwrap()
    }

    fn canonical_key(dir: &Path, model: &str) -> String {
        strip_windows_verbatim(dir.join(model).canonicalize().unwrap())
            .to_string_lossy()
            .to_string()
    }

    #[test]
    fn test_session_open_rejects_model_outside_plugin_dir() {
        let tmp = tempfile::TempDir::new().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let broker = Broker::new();
        let params = json!({
            "plugin_id": "org.example",
            "plugin_dir": tmp.path().to_string_lossy(),
            "model_path": outside.path().to_string_lossy(),
        });
        let err = broker
            .handle("host.inference.session.open", &params)
            .unwrap_err();
        assert!(err.contains("插件目录内"), "实际错误: {err}");
    }

    #[test]
    fn test_unknown_method_returns_error() {
        let broker = Broker::new();
        let err = broker
            .handle("host.inference.unknown", &json!({}))
            .unwrap_err();
        assert!(err.contains("未知方法"));
    }

    #[test]
    fn test_session_close_unknown_returns_error() {
        let broker = Broker::new();
        let err = broker
            .handle(
                "host.inference.session.close",
                &json!({"plugin_id": "org.example", "handle_id": "nope"}),
            )
            .unwrap_err();
        assert!(err.contains("会话不存在"));
    }

    #[test]
    fn test_session_pool_reuses_cached_session_and_isolates_plugins() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_tiny_model(tmp.path(), "tiny.onnx");
        let mut broker = Broker::new();
        let key = canonical_key(tmp.path(), "tiny.onnx");

        let r1 = open_session(&mut broker, "plugin.a", tmp.path(), "tiny.onnx");
        assert_eq!(r1["handle_id"], "h1");
        assert_eq!(r1["input_names"], json!(["x"]));
        assert_eq!(r1["output_names"], json!(["y"]));
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 1);
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 1);

        let mut p2 = open_params("plugin.b", tmp.path(), "tiny.onnx");
        p2["ep"] = json!("directml");
        let r2 = broker.handle("host.inference.session.open", &p2).unwrap();
        assert_eq!(r2["handle_id"], "h2");
        assert_eq!(
            broker.state.lock().unwrap().sessions.len(),
            1,
            "同一模型只保留一个物理会话"
        );
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 2);

        let mut p1b = open_params("plugin.a", tmp.path(), "tiny.onnx");
        p1b["ep"] = json!("auto");
        let r3 = broker.handle("host.inference.session.open", &p1b).unwrap();
        assert_eq!(r3["handle_id"], "h3");
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 1);
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 3);

        let raw: Vec<u8> = [1.0f32, 2.0, 3.0, 4.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let run = |plugin_id: &str, handle_id: &str| {
            json!({
                "plugin_id": plugin_id,
                "handle_id": handle_id,
                "inputs": [{"name": "x", "shape": [1, 4], "dtype": "f32", "data_b64": BASE64.encode(&raw)}],
            })
        };
        // 归属隔离：plugin.b 不能使用 plugin.a 的句柄。
        let err = broker
            .handle("host.inference.session.run", &run("plugin.b", "h1"))
            .unwrap_err();
        assert!(err.contains("会话不存在"), "实际错误: {err}");
        let ok = broker
            .handle("host.inference.session.run", &run("plugin.a", "h1"))
            .unwrap();
        let output = &ok["outputs"][0];
        assert_eq!(output["name"], "y");
        assert_eq!(output["shape"], json!([1, 4]));
        let bytes = BASE64.decode(output["data_b64"].as_str().unwrap()).unwrap();
        let values: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        assert_eq!(values, vec![1.0, 2.0, 3.0, 4.0]);

        let close = |plugin_id: &str, handle_id: &str| json!({"plugin_id": plugin_id, "handle_id": handle_id});
        let err = broker
            .handle("host.inference.session.close", &close("plugin.b", "h1"))
            .unwrap_err();
        assert!(err.contains("会话不存在"), "实际错误: {err}");
        assert_eq!(
            broker
                .handle("host.inference.session.close", &close("plugin.a", "h1"))
                .unwrap(),
            Value::Null
        );
        assert_eq!(
            broker.state.lock().unwrap().sessions.len(),
            1,
            "空闲物理会话必须保留"
        );
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 2);
        assert_eq!(
            broker
                .handle("host.inference.session.close", &close("plugin.a", "h3"))
                .unwrap(),
            Value::Null
        );
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 1);

        assert_eq!(
            broker
                .handle(
                    "host.inference.plugin.release",
                    &json!({"plugin_id": "plugin.b"})
                )
                .unwrap(),
            Value::Null
        );
        assert!(
            broker
                .state
                .lock()
                .unwrap()
                .handles
                .keys()
                .all(|(owner, _)| owner != "plugin.b")
        );
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 1);
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 0);
        let err = broker
            .handle("host.inference.session.close", &close("plugin.b", "h2"))
            .unwrap_err();
        assert!(err.contains("会话不存在"), "release 后句柄必须失效");

        // 释放后重开：物理会话复用，句柄号继续递增。
        let r4 = open_session(&mut broker, "plugin.a", tmp.path(), "tiny.onnx");
        assert_eq!(r4["handle_id"], "h4");
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 1);
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 1);

        let mut bad = open_params("plugin.a", tmp.path(), "tiny.onnx");
        bad["ep"] = json!("cuda");
        let err = broker
            .handle("host.inference.session.open", &bad)
            .unwrap_err();
        assert!(err.contains("ep"), "实际错误: {err}");
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 1);
        assert_eq!(broker.state.lock().unwrap().sessions[&key].refs, 1);
    }

    #[test]
    fn test_session_pool_capacity_evicts_oldest_idle_only() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut broker = Broker::new();
        let mut handles = Vec::new();
        let mut keys = Vec::new();
        for index in 1..=8 {
            let name = format!("m{index}.onnx");
            write_tiny_model(tmp.path(), &name);
            let opened = open_session(&mut broker, "plugin.a", tmp.path(), &name);
            handles.push(opened["handle_id"].as_str().unwrap().to_string());
            keys.push(canonical_key(tmp.path(), &name));
        }
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 8);
        write_tiny_model(tmp.path(), "m9.onnx");
        let err = broker
            .handle(
                "host.inference.session.open",
                &open_params("plugin.a", tmp.path(), "m9.onnx"),
            )
            .unwrap_err();
        assert_eq!(err, "会话数已达上限");

        let close = |handle_id: &str| json!({"plugin_id": "plugin.a", "handle_id": handle_id});
        broker
            .handle("host.inference.session.close", &close(&handles[0]))
            .unwrap();
        broker
            .handle("host.inference.session.close", &close(&handles[1]))
            .unwrap();
        let now = Instant::now();
        broker
            .state
            .lock()
            .unwrap()
            .sessions
            .get_mut(&keys[0])
            .unwrap()
            .last_used = now - Duration::from_secs(300);
        broker
            .state
            .lock()
            .unwrap()
            .sessions
            .get_mut(&keys[1])
            .unwrap()
            .last_used = now - Duration::from_secs(100);

        let opened9 = open_session(&mut broker, "plugin.a", tmp.path(), "m9.onnx");
        assert_eq!(opened9["handle_id"], "h9");
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 8);
        assert!(
            !broker.state.lock().unwrap().sessions.contains_key(&keys[0]),
            "应淘汰最久未用的空闲会话"
        );
        assert!(broker.state.lock().unwrap().sessions.contains_key(&keys[1]));
        let key9 = canonical_key(tmp.path(), "m9.onnx");
        assert!(broker.state.lock().unwrap().sessions.contains_key(&key9));

        write_tiny_model(tmp.path(), "m10.onnx");
        let opened10 = open_session(&mut broker, "plugin.a", tmp.path(), "m10.onnx");
        assert_eq!(opened10["handle_id"], "h10");
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 8);
        assert!(!broker.state.lock().unwrap().sessions.contains_key(&keys[1]));
        assert!(
            broker
                .state
                .lock()
                .unwrap()
                .sessions
                .contains_key(&canonical_key(tmp.path(), "m10.onnx"))
        );

        // 其余 8 个会话都有引用时，无法再淘汰。
        write_tiny_model(tmp.path(), "m11.onnx");
        let err = broker
            .handle(
                "host.inference.session.open",
                &open_params("plugin.a", tmp.path(), "m11.onnx"),
            )
            .unwrap_err();
        assert_eq!(err, "会话数已达上限");
        assert_eq!(broker.state.lock().unwrap().sessions.len(), 8);
    }

    #[test]
    fn test_session_run_rejects_zero_dim_and_overflowing_shape() {
        let tmp = tempfile::TempDir::new().unwrap();
        write_tiny_model(tmp.path(), "tiny.onnx");
        let mut broker = Broker::new();
        let opened = open_session(&mut broker, "plugin.a", tmp.path(), "tiny.onnx");
        let handle = opened["handle_id"].as_str().unwrap().to_string();
        let run = |shape: Value, dtype: &str| {
            json!({
                "plugin_id": "plugin.a",
                "handle_id": handle,
                "inputs": [{"name": "x", "shape": shape, "dtype": dtype, "data_b64": ""}],
            })
        };
        let err = broker
            .handle("host.inference.session.run", &run(json!([0, 4]), "f32"))
            .unwrap_err();
        assert!(err.contains("0 维"), "实际错误: {err}");
        let err = broker
            .handle(
                "host.inference.session.run",
                &run(json!([u64::MAX, 2]), "f32"),
            )
            .unwrap_err();
        assert!(err.contains("溢出"), "实际错误: {err}");
        let err = broker
            .handle("host.inference.session.run", &run(json!([1, 4]), "f64"))
            .unwrap_err();
        assert!(err.contains("dtype"), "实际错误: {err}");
    }

    #[test]
    fn test_resolve_asset_rejects_traversal_and_non_files() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("plugin");
        std::fs::create_dir_all(plugin_dir.join("sub")).unwrap();
        let inside = plugin_dir.join("sub").join("inside.bin");
        std::fs::write(&inside, b"data").unwrap();
        let outside = tmp.path().join("outside.bin");
        std::fs::write(&outside, b"secret").unwrap();

        let resolved = resolve_asset(&plugin_dir, "sub/inside.bin").unwrap();
        assert_eq!(
            resolved,
            strip_windows_verbatim(inside.canonicalize().unwrap())
        );

        for bad in [
            outside.to_string_lossy().to_string(),
            "../outside.bin".to_string(),
            "sub/../outside.bin".to_string(),
        ] {
            let err = resolve_asset(&plugin_dir, &bad).unwrap_err();
            assert!(
                err.contains("非法") || err.contains("插件目录内"),
                "路径 {bad} 错误: {err}"
            );
        }
        let err = resolve_asset(&plugin_dir, "missing.bin").unwrap_err();
        assert!(err.contains("缺少插件资产"), "实际错误: {err}");
        let err = resolve_asset(&plugin_dir, "sub").unwrap_err();
        assert!(err.contains("不是文件"), "实际错误: {err}");

        #[cfg(unix)]
        {
            let link = plugin_dir.join("link.bin");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let err = resolve_asset(&plugin_dir, "link.bin").unwrap_err();
            assert!(err.contains("插件目录内"), "实际错误: {err}");
        }
    }

    #[test]
    fn test_vision_load_backend_rejects_manifest_asset_traversal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("plugin");
        write_manifest(
            &plugin_dir,
            r#"schema = 1
id = "org.example.bioclip"
name = "Traversal Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "recognize.taxon_index"
driver = "onnx_clip_visual"
model_file = "tiny.onnx"
emb_npy = "../outside.npy"
labels_json = "labels.json"
"#,
        );
        write_tiny_model(&plugin_dir, "tiny.onnx");
        std::fs::write(plugin_dir.join("labels.json"), b"[]").unwrap();
        std::fs::write(tmp.path().join("outside.npy"), b"x").unwrap();
        let err = load_backend(
            "org.example.bioclip",
            &plugin_dir,
            "bioclip",
            &plugin_dir,
            None,
            "",
        )
        .err()
        .expect("路径穿越必须被拒绝");
        assert!(
            err.contains("非法") || err.contains("插件目录内"),
            "实际错误: {err}"
        );
    }

    #[test]
    fn test_vision_detect_rejects_traversal_model_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("plugin");
        write_manifest(
            &plugin_dir,
            r#"schema = 1
id = "org.example.detector"
name = "Detector Traversal"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "recognize.detector"
driver = "onnx_yolo"
output_layout = "end2end"
model_file = "../outside.onnx"
input_size = 32
"#,
        );
        std::fs::write(tmp.path().join("outside.onnx"), b"not-a-model").unwrap();
        let params = json!({
            "plugin_id": "org.example.detector",
            "plugin_dir": plugin_dir.to_string_lossy(),
            "input_size": 32,
            "data": vec![0.0f32; 3 * 32 * 32],
            "score_floor": 0.25,
            "pad_x": 0.0,
            "pad_y": 0.0,
            "scaled_w": 32.0,
            "scaled_h": 32.0,
        });
        let err = Broker::new()
            .handle("host.inference.vision.detect", &params)
            .unwrap_err();
        assert!(
            err.contains("非法") || err.contains("插件目录内"),
            "实际错误: {err}"
        );
    }

    fn write_denoise_plugin(dir: &Path) {
        write_manifest(
            dir,
            r#"schema = 1
id = "org.example.denoise"
name = "Denoise Test"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "enhance.denoiser"
driver = "onnx_tiled_rgb"
model_file = "tiny.onnx"
"#,
        );
        std::fs::write(
            dir.join("tiny.onnx"),
            tiny_identity_onnx("image", "denoised", 4),
        )
        .unwrap();
    }

    #[test]
    fn test_vision_detect_maps_bbox_to_letterbox_pixels_and_class_name() {
        let tmp = tempfile::TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("detector");
        write_manifest(
            &plugin_dir,
            r#"schema = 1
id = "org.example.detector"
name = "Detector Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "recognize.detector"
driver = "onnx_yolo"
output_layout = "end2end"
box_coords = "pixel"
model_file = "det.onnx"
input_size = 32
"#,
        );
        // 行格式 [x1, y1, x2, y2, score, cls]，坐标是 32×32 LetterBox 像素空间。
        std::fs::write(
            plugin_dir.join("det.onnx"),
            tiny_detector_onnx(&[[10.0, 12.0, 26.0, 30.0, 0.9, 1.0]]),
        )
        .unwrap();
        let params = json!({
            "plugin_id": "org.example.detector",
            "plugin_dir": plugin_dir.to_string_lossy(),
            "input_size": 32,
            "data": vec![0.0f32; 3 * 32 * 32],
            "score_floor": 0.25,
            "pad_x": 4.0,
            "pad_y": 0.0,
            "scaled_w": 24.0,
            "scaled_h": 32.0,
        });
        let broker = Broker::new();
        let result = broker
            .handle("host.inference.vision.detect", &params)
            .unwrap();
        let candidates = result["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate["class"], "bird");
        let bbox = candidate["bbox"].as_array().unwrap();
        assert!((bbox[0].as_f64().unwrap() - 10.0).abs() < 1e-4);
        assert!((bbox[1].as_f64().unwrap() - 12.0).abs() < 1e-4);
        assert!((bbox[2].as_f64().unwrap() - 26.0).abs() < 1e-4);
        assert!((bbox[3].as_f64().unwrap() - 30.0).abs() < 1e-4);
        assert!((candidate["score"].as_f64().unwrap() - 0.9).abs() < 1e-5);
        assert_eq!(
            broker.state.lock().unwrap().detectors.len(),
            1,
            "检测器应按 plugin_dir 缓存"
        );

        let again = broker
            .handle("host.inference.vision.detect", &params)
            .unwrap();
        assert_eq!(again, result);
        assert_eq!(broker.state.lock().unwrap().detectors.len(), 1);
    }

    #[test]
    fn test_vision_cache_is_multi_slot_lru() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut dirs = Vec::new();
        for index in 1..=6 {
            let dir = tmp.path().join(format!("p{index}"));
            write_denoise_plugin(&dir);
            dirs.push(dir);
        }
        let mut broker = Broker::new();
        let call = |broker: &mut Broker, dir: &Path| {
            let params = json!({
                "plugin_id": "org.example.denoise",
                "plugin_dir": dir.to_string_lossy(),
                "mode": "denoise",
                "image_png_b64": "",
            });
            broker.handle("host.inference.vision.denoise", &params)
        };
        let key = |dir: &Path| {
            let text = dir.to_string_lossy();
            format!("{}|denoise|{}|", text, text)
        };

        for dir in &dirs[..4] {
            let err = call(&mut broker, dir).unwrap_err();
            assert!(err.contains("解码图片失败"), "实际错误: {err}");
        }
        assert_eq!(broker.state.lock().unwrap().vision.len(), 4);
        for dir in &dirs[..4] {
            assert!(broker.state.lock().unwrap().vision.contains_key(&key(dir)));
        }

        let base = Instant::now();
        broker
            .state
            .lock()
            .unwrap()
            .vision
            .get_mut(&key(&dirs[0]))
            .unwrap()
            .last_used = base - Duration::from_secs(400);
        broker
            .state
            .lock()
            .unwrap()
            .vision
            .get_mut(&key(&dirs[1]))
            .unwrap()
            .last_used = base - Duration::from_secs(300);
        broker
            .state
            .lock()
            .unwrap()
            .vision
            .get_mut(&key(&dirs[2]))
            .unwrap()
            .last_used = base - Duration::from_secs(200);
        broker
            .state
            .lock()
            .unwrap()
            .vision
            .get_mut(&key(&dirs[3]))
            .unwrap()
            .last_used = base - Duration::from_secs(100);
        // 命中 dirs[1] 刷新最近使用时间。
        let _ = call(&mut broker, &dirs[1]);
        // 新增 dirs[4] 应淘汰最久未用的 dirs[0]。
        let _ = call(&mut broker, &dirs[4]);
        assert_eq!(broker.state.lock().unwrap().vision.len(), 4);
        assert!(
            !broker
                .state
                .lock()
                .unwrap()
                .vision
                .contains_key(&key(&dirs[0]))
        );
        assert!(
            broker
                .state
                .lock()
                .unwrap()
                .vision
                .contains_key(&key(&dirs[1]))
        );
        assert!(
            broker
                .state
                .lock()
                .unwrap()
                .vision
                .contains_key(&key(&dirs[4]))
        );
        // 再新增 dirs[5] 应淘汰 dirs[2]。
        let _ = call(&mut broker, &dirs[5]);
        assert_eq!(broker.state.lock().unwrap().vision.len(), 4);
        assert!(
            !broker
                .state
                .lock()
                .unwrap()
                .vision
                .contains_key(&key(&dirs[2]))
        );
        assert!(
            broker
                .state
                .lock()
                .unwrap()
                .vision
                .contains_key(&key(&dirs[3]))
        );
        assert!(
            broker
                .state
                .lock()
                .unwrap()
                .vision
                .contains_key(&key(&dirs[5]))
        );
    }

    #[test]
    fn test_task_cancel_sets_flag_and_plugin_release_evicts_vision_cache() {
        let broker = Broker::new();
        let task_id = "plugin.x|1-1";
        assert!(broker.begin_task(&json!({"task_id": task_id})).is_some());
        broker
            .handle("host.inference.task.cancel", &json!({"task_id": task_id}))
            .unwrap();
        assert!(
            broker
                .task_cancel_flag(task_id)
                .unwrap()
                .load(Ordering::SeqCst)
        );
        broker.end_task(task_id);
        assert!(broker.task_cancel_flag(task_id).is_none());

        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("p1");
        write_denoise_plugin(&dir);
        let params = json!({
            "plugin_id": "org.example.denoise",
            "plugin_dir": dir.to_string_lossy(),
            "mode": "denoise",
            "image_png_b64": "",
        });
        let _ = broker.handle("host.inference.vision.denoise", &params);
        assert_eq!(broker.state.lock().unwrap().vision.len(), 1);
        broker
            .handle(
                "host.inference.plugin.release",
                &json!({
                    "plugin_id": "org.example.denoise",
                    "plugin_dir": dir.to_string_lossy(),
                }),
            )
            .unwrap();
        assert!(broker.state.lock().unwrap().vision.is_empty());
    }

    #[test]
    fn test_task_pre_cancel_and_dir_prefix_matching() {
        let broker = Broker::new();
        broker
            .handle(
                "host.inference.task.cancel",
                &json!({"task_id": "plugin.x|early"}),
            )
            .unwrap();
        let task_id = broker
            .begin_task(&json!({"task_id": "plugin.x|early"}))
            .unwrap();
        assert!(
            broker
                .task_cancel_flag(&task_id)
                .unwrap()
                .load(Ordering::SeqCst),
            "注册前到达的取消请求必须保留"
        );
        broker.end_task(&task_id);
        assert!(
            dir_matches("/p/foo/model.onnx", Some(Path::new("/p/foo"))),
            "同目录模型应匹配"
        );
        assert!(
            dir_matches("/p/foo", Some(Path::new("/p/foo"))),
            "完全相同目录应匹配"
        );
        assert!(
            !dir_matches("/p/foo2/model.onnx", Some(Path::new("/p/foo"))),
            "前缀相同的其他目录不应误删"
        );
        assert!(
            !dir_matches("/p/foo", Some(Path::new("/p/foo/sub"))),
            "父目录不得被子目录反向匹配"
        );
        assert!(
            !dir_matches("/p", Some(Path::new("/p/foo"))),
            "祖先目录不得被反向匹配"
        );
        assert!(!dir_matches("", Some(Path::new("/p/foo"))));
        assert!(!dir_matches("/p/foo/model.onnx", Some(Path::new(""))));
        assert!(!dir_matches("/p/foo/model.onnx", None));
    }

    fn write_detector_plugin(dir: &Path, plugin_id: &str) {
        write_manifest(
            dir,
            &format!(
                r#"schema = 1
id = "{plugin_id}"
name = "Detector Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "recognize.detector"
driver = "onnx_yolo"
output_layout = "end2end"
box_coords = "pixel"
model_file = "det.onnx"
input_size = 32
"#
            ),
        );
        std::fs::write(
            dir.join("det.onnx"),
            tiny_detector_onnx(&[[10.0, 12.0, 26.0, 30.0, 0.9, 1.0]]),
        )
        .unwrap();
    }

    #[test]
    fn test_plugin_release_without_plugin_dir_evicts_vision_and_detectors() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir_a = tmp.path().join("plugin_a");
        let dir_b = tmp.path().join("plugin_b");
        let dir_c = tmp.path().join("plugin_c");
        write_denoise_plugin(&dir_a);
        write_denoise_plugin(&dir_b);
        write_denoise_plugin(&dir_c);
        let det_a = tmp.path().join("det_a");
        let det_b = tmp.path().join("det_b");
        write_detector_plugin(&det_a, "plugin.a");
        write_detector_plugin(&det_b, "plugin.b");

        let broker = Broker::new();
        for (pid, dir) in [
            ("plugin.a", &dir_a),
            ("plugin.b", &dir_b),
            ("plugin.c", &dir_c),
        ] {
            let _ = broker.handle(
                "host.inference.vision.denoise",
                &json!({
                    "plugin_id": pid,
                    "plugin_dir": dir.to_string_lossy(),
                    "mode": "denoise",
                    "image_png_b64": "",
                }),
            );
        }
        for (pid, dir) in [("plugin.a", &det_a), ("plugin.b", &det_b)] {
            broker
                .handle(
                    "host.inference.vision.detect",
                    &json!({
                        "plugin_id": pid,
                        "plugin_dir": dir.to_string_lossy(),
                        "input_size": 32,
                        "data": vec![0.0f32; 3 * 32 * 32],
                        "score_floor": 0.25,
                        "pad_x": 0.0,
                        "pad_y": 0.0,
                        "scaled_w": 32.0,
                        "scaled_h": 32.0,
                    }),
                )
                .unwrap();
        }
        assert_eq!(broker.state.lock().unwrap().vision.len(), 3);
        assert_eq!(broker.state.lock().unwrap().detectors.len(), 2);

        // plugin_dir 为 None：仍必须驱逐 plugin.a 的 vision 与 detectors，保留 plugin.b / plugin.c。
        broker
            .handle(
                "host.inference.plugin.release",
                &json!({ "plugin_id": "plugin.a" }),
            )
            .unwrap();
        {
            let state = broker.state.lock().unwrap();
            assert_eq!(state.vision.len(), 2);
            assert!(state.vision.values().all(|s| s.plugin_id != "plugin.a"));
            assert_eq!(state.detectors.len(), 1);
            assert!(state.detectors.values().all(|s| s.plugin_id != "plugin.a"));
        }

        // plugin_dir 为空字符串：驱逐 plugin.b，绝不能误删 plugin.c。
        broker
            .handle(
                "host.inference.plugin.release",
                &json!({ "plugin_id": "plugin.b", "plugin_dir": "   " }),
            )
            .unwrap();
        {
            let state = broker.state.lock().unwrap();
            assert_eq!(state.vision.len(), 1);
            assert!(state.vision.values().all(|s| s.plugin_id == "plugin.c"));
            assert!(state.detectors.is_empty());
        }
    }

    #[test]
    fn test_session_ep_distinct_key_and_i64_u8_tensor_roundtrip() {
        let tmp = tempfile::TempDir::new().unwrap();
        // ONNX TensorProto.DataType: UINT8 = 2, INT64 = 7
        std::fs::write(
            tmp.path().join("id_i64.onnx"),
            tiny_identity_onnx_with_type("ids", "out_ids", 7, 4),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("id_u8.onnx"),
            tiny_identity_onnx_with_type("pix", "out_pix", 2, 4),
        )
        .unwrap();

        let broker = Broker::new();
        // ep = "auto" 与 ep = "cpu" 独立建键（强制 CPU 与默认加载分离）。
        let mut open_auto = open_params("plugin.clip", tmp.path(), "id_i64.onnx");
        open_auto["ep"] = json!("auto");
        let r_auto = broker
            .handle("host.inference.session.open", &open_auto)
            .unwrap();
        let mut open_cpu = open_params("plugin.clip", tmp.path(), "id_i64.onnx");
        open_cpu["ep"] = json!("cpu");
        let r_cpu = broker
            .handle("host.inference.session.open", &open_cpu)
            .unwrap();
        assert_eq!(
            broker.state.lock().unwrap().sessions.len(),
            2,
            "ep=cpu 应与 ep=auto 区分物理会话缓存槽"
        );
        let cpu_key = format!("{}|cpu", canonical_key(tmp.path(), "id_i64.onnx"));
        assert_eq!(
            broker.state.lock().unwrap().sessions[&cpu_key]
                .physical
                .lock()
                .unwrap()
                .backend,
            Backend::Cpu
        );

        // i64 张量往返（如 CLIP 文本 token ID）。
        let input_ids = [49406i64, 1629, 49407, 0];
        let raw_i64: Vec<u8> = input_ids.iter().flat_map(|v| v.to_le_bytes()).collect();
        let out_i64 = broker
            .handle(
                "host.inference.session.run",
                &json!({
                    "plugin_id": "plugin.clip",
                    "handle_id": r_cpu["handle_id"],
                    "inputs": [{
                        "name": "ids",
                        "shape": [1, 4],
                        "dtype": "i64",
                        "data_b64": BASE64.encode(&raw_i64),
                    }],
                }),
            )
            .unwrap();
        let o0 = &out_i64["outputs"][0];
        assert_eq!(o0["name"], "out_ids");
        assert_eq!(o0["dtype"], "i64");
        assert_eq!(o0["shape"], json!([1, 4]));
        let decoded_i64_bytes = BASE64.decode(o0["data_b64"].as_str().unwrap()).unwrap();
        let decoded_i64: Vec<i64> = decoded_i64_bytes
            .chunks_exact(8)
            .map(|c| i64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(decoded_i64, input_ids);

        // 非 8 字节倍数的 i64 输入报错。
        let bad_i64 = broker
            .handle(
                "host.inference.session.run",
                &json!({
                    "plugin_id": "plugin.clip",
                    "handle_id": r_cpu["handle_id"],
                    "inputs": [{
                        "name": "ids",
                        "shape": [1, 4],
                        "dtype": "i64",
                        "data_b64": BASE64.encode([1u8, 2, 3]),
                    }],
                }),
            )
            .unwrap_err();
        assert!(bad_i64.contains("8 的倍数"), "实际错误: {bad_i64}");

        // u8 张量往返（量化模型输入/输出）。
        let r_u8 = broker
            .handle(
                "host.inference.session.open",
                &open_params("plugin.quant", tmp.path(), "id_u8.onnx"),
            )
            .unwrap();
        let input_u8 = [0u8, 42, 128, 255];
        let out_u8 = broker
            .handle(
                "host.inference.session.run",
                &json!({
                    "plugin_id": "plugin.quant",
                    "handle_id": r_u8["handle_id"],
                    "inputs": [{
                        "name": "pix",
                        "shape": [1, 4],
                        "dtype": "u8",
                        "data_b64": BASE64.encode(input_u8),
                    }],
                }),
            )
            .unwrap();
        let u0 = &out_u8["outputs"][0];
        assert_eq!(u0["name"], "out_pix");
        assert_eq!(u0["dtype"], "u8");
        assert_eq!(u0["shape"], json!([1, 4]));
        let decoded_u8 = BASE64.decode(u0["data_b64"].as_str().unwrap()).unwrap();
        assert_eq!(decoded_u8, input_u8);

        // release 带 plugin_dir 应按 model_path 同时回收 auto 与 cpu 空闲物理会话。
        let _ = r_auto;
        broker
            .handle(
                "host.inference.plugin.release",
                &json!({
                    "plugin_id": "plugin.clip",
                    "plugin_dir": tmp.path().to_string_lossy(),
                }),
            )
            .unwrap();
        let sessions = broker.state.lock().unwrap();
        assert!(
            !sessions.sessions.contains_key(&cpu_key),
            "plugin_dir 驱逐应命中带 |cpu 后缀的空闲会话"
        );
        assert!(
            !sessions
                .sessions
                .contains_key(&canonical_key(tmp.path(), "id_i64.onnx")),
            "plugin_dir 驱逐应命中 auto 空闲会话"
        );
        // plugin.quant 仍有引用，必须保留。
        assert_eq!(sessions.sessions.len(), 1);
    }

    #[test]
    fn test_catalog_db_cache_reuses_canonical_instance() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db_path = tmp.path().join("bird_catalog.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE animal_info (id INTEGER PRIMARY KEY, latin_name TEXT, cn_name TEXT)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO animal_info (id, latin_name, cn_name) VALUES (1, 'Pitta nympha', '仙八色鸫')",
                [],
            )
            .unwrap();
        }
        let broker = Broker::new();
        let raw_a = db_path.to_string_lossy().to_string();
        let raw_b = tmp
            .path()
            .join(".")
            .join("bird_catalog.db")
            .to_string_lossy()
            .to_string();
        let c1 = broker.acquire_catalog(Some(&raw_a)).unwrap();
        let c2 = broker.acquire_catalog(Some(&raw_b)).unwrap();
        assert!(
            Arc::ptr_eq(&c1, &c2),
            "等价路径应复用同一个缓存 CatalogDb 实例"
        );
        assert_eq!(broker.catalogs.lock().unwrap().len(), 1);
        let resolved = c1
            .lock()
            .unwrap()
            .resolve_latin("Pitta nympha")
            .expect("应查到名录物种");
        assert_eq!(resolved.cn_name, "仙八色鸫");

        let mem1 = broker.acquire_catalog(None).unwrap();
        let mem2 = broker.acquire_catalog(None).unwrap();
        assert!(Arc::ptr_eq(&mem1, &mem2), "内存名录库也应复用");

        broker
            .handle("host.inference.cache.clear", &json!({}))
            .unwrap();
        assert!(broker.catalogs.lock().unwrap().is_empty());
    }

    #[test]
    fn test_parse_standalone_guard_from_routing_and_plugin_settings() {
        let manifest = PluginManifest::from_toml_str(
            r#"
schema = 1
id = "org.example.birdtrace"
name = "BirdTrace Guard Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "recognize.specialist"
driver = "process"
domains = ["Aves"]
trigger_classes = ["bird"]
priority = 100
model_file = "birdtrace.onnx"
map_file = "birdtrace_map.json"

[extensions.routing]
direct_min_det_score = 0.55
verify_below_confidence = 78.0
standalone_min_det_score = 0.52
standalone_min_confidence = 62.5
standalone_allow_whole_image = true
"#,
        )
        .unwrap();
        let ext = &manifest.extensions[0];
        let from_manifest = parse_standalone_guard(ext, None);
        assert!((from_manifest.min_det_score - 0.52).abs() < 1e-5);
        assert!((from_manifest.min_confidence - 62.5).abs() < 1e-5);
        assert!(from_manifest.allow_whole_image_fallback);

        let settings: toml::Table = toml::from_str(
            r#"
standalone_min_det_score = 0.68
standalone_allow_whole_image = false
"#,
        )
        .unwrap();
        let from_settings = parse_standalone_guard(ext, Some(&settings));
        assert!((from_settings.min_det_score - 0.68).abs() < 1e-5);
        assert!((from_settings.min_confidence - 62.5).abs() < 1e-5);
        assert!(!from_settings.allow_whole_image_fallback);

        // 验证 load_backend("birdtrace") 将解析后的 StandaloneGuardConfig 与 routing 注入 BirdTraceClassifier。
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("bt");
        write_manifest(
            &dir,
            r#"schema = 1
id = "org.example.birdtrace"
name = "BirdTrace Guard Test"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"

[[extensions]]
point = "recognize.specialist"
driver = "process"
domains = ["Aves"]
trigger_classes = ["bird"]
priority = 90
model_file = "birdtrace.onnx"
map_file = "birdtrace_map.json"

[extensions.routing]
direct_min_det_score = 0.58
verify_below_confidence = 81.0
standalone_min_det_score = 0.52
standalone_min_confidence = 62.5
standalone_allow_whole_image = true
"#,
        );
        write_tiny_model(&dir, "birdtrace.onnx");
        std::fs::write(
            dir.join("birdtrace_map.json"),
            r#"{"schema":1,"model":"test","num_classes":1,"entries":[{"latin":"Pitta nympha","cn":"仙八色鸫","in_china":true}]}"#,
        )
        .unwrap();
        let backend = load_backend(
            "pitta.classifier.birdtrace",
            &dir,
            "birdtrace",
            &dir,
            Some(&settings),
            "",
        )
        .unwrap();
        match backend {
            VisionBackend::BirdTrace(clf) => {
                let caps = clf.capabilities();
                assert!((caps.guard.min_det_score - 0.68).abs() < 1e-5);
                assert!((caps.guard.min_confidence - 62.5).abs() < 1e-5);
                assert!(!caps.guard.allow_whole_image_fallback);
                assert!((clf.direct_min_det_score() - 0.58).abs() < 1e-5);
                assert!((clf.verify_below_confidence() - 81.0).abs() < 1e-5);
            }
            _ => panic!("期望 BirdTrace 后端"),
        }
    }

    #[test]
    fn test_decode_image_and_enhance_request_support_image_path_and_roi() {
        let tmp = tempfile::TempDir::new().unwrap();
        let img_path = tmp.path().join("sample.png");
        let rgb = RgbImage::from_pixel(16, 12, image::Rgb([30, 60, 90]));
        let png_bytes = encode_rgb_png(&rgb).unwrap();
        std::fs::write(&img_path, &png_bytes).unwrap();

        // image_path + bbox
        let (img, bbox) = decode_image(&json!({
            "image_path": img_path.to_string_lossy(),
            "bbox": [0.1, 0.2, 0.8, 0.9],
        }))
        .unwrap();
        assert_eq!((img.width(), img.height()), (16, 12));
        assert!((bbox.x1 - 0.1).abs() < 1e-5);

        // image_path + roi（无需传 bbox，默认 BBox::full）
        let (roi_img, roi_bbox) = decode_image(&json!({
            "image_path": img_path.to_string_lossy(),
            "roi": [2, 3, 6, 5],
        }))
        .unwrap();
        assert_eq!((roi_img.width(), roi_img.height()), (6, 5));
        assert_eq!(roi_bbox, BBox::full());

        // pre_cropped + image_png_b64（无需传 bbox，默认 BBox::full）
        let (pre_img, pre_bbox) = decode_image(&json!({
            "image_png_b64": BASE64.encode(&png_bytes),
            "pre_cropped": true,
        }))
        .unwrap();
        assert_eq!((pre_img.width(), pre_img.height()), (16, 12));
        assert_eq!(pre_bbox, BBox::full());

        // enhance request via image_path
        let req = decode_enhance_request(&json!({
            "image_path": img_path.to_string_lossy(),
            "width": 16,
            "height": 12,
            "strength": 0.75,
        }))
        .unwrap();
        assert_eq!(req.image.dimensions(), (16, 12));
        assert!((req.strength.unwrap() - 0.75).abs() < 1e-5);

        // 拒绝相对路径、.. 路径穿越与越界 roi
        assert!(
            decode_image(&json!({"image_path": "relative.png", "bbox": [0, 0, 1, 1]})).is_err()
        );
        assert!(
            decode_image(&json!({
                "image_path": format!("{}/../sample.png", tmp.path().display()),
                "bbox": [0, 0, 1, 1],
            }))
            .is_err()
        );
        assert!(
            decode_image(&json!({
                "image_path": img_path.to_string_lossy(),
                "roi": [10, 0, 10, 4],
            }))
            .is_err()
        );
    }

    #[test]
    fn test_builtin_bird_detector_and_birdtrace_flat_dir_fallback() {
        let mut settings = toml::Table::new();
        settings.insert("score_threshold".into(), toml::Value::Float(0.35));
        settings.insert("nms_iou".into(), toml::Value::Float(0.50));
        let cfg = builtin_bird_detector_config(Some(&settings)).unwrap();
        assert_eq!(cfg.plugin_id, "pitta.detector.bird");
        assert!(cfg.is_bird_specialist);
        assert_eq!(cfg.input_size, 640);
        assert!((cfg.score_threshold - 0.35).abs() < 1e-6);
        assert!((cfg.nms_iou - 0.50).abs() < 1e-6);
        assert_eq!(cfg.class_map.resolve_coarse_id(14), Some(1)); // bird
        assert_eq!(cfg.class_map.resolve_coarse_id(15), Some(2)); // mammal
        assert_eq!(cfg.class_map.resolve_coarse_id(0), None); // person unmapped

        // 无 plugin.toml 时，非内置插件明确报错；内置 birdtrace 缺少模型文件时精准报缺少资产而非缺少 plugin.toml
        let tmp = tempfile::TempDir::new().unwrap();
        let err_unknown =
            load_backend("org.unknown", tmp.path(), "birdtrace", tmp.path(), None, "")
                .err()
                .unwrap();
        assert!(
            err_unknown.contains("plugin.toml"),
            "实际错误: {err_unknown}"
        );
        let err_bt = load_backend(
            "pitta.classifier.birdtrace",
            tmp.path(),
            "birdtrace",
            tmp.path(),
            None,
            "",
        )
        .err()
        .unwrap();
        assert!(err_bt.contains("birdtrace.onnx"), "实际错误: {err_bt}");
    }

    fn write_tiny_siglip2_bundle(dir: &Path) {
        let onnx_dir = dir.join("onnx");
        std::fs::create_dir_all(&onnx_dir).unwrap();

        // 微型视觉 ONNX：pixel_values [1, 3, 4, 4] -> Reshape -> pooler_output [1, 48]
        let mut shape_init = Vec::new();
        push_varint_field(1, 2, &mut shape_init);
        push_varint_field(2, 7, &mut shape_init); // INT64
        push_str_field(8, "target_shape", &mut shape_init);
        let mut raw_shape = Vec::new();
        raw_shape.extend_from_slice(&1i64.to_le_bytes());
        raw_shape.extend_from_slice(&48i64.to_le_bytes());
        push_bytes_field(9, &raw_shape, &mut shape_init);

        let mut v_node = Vec::new();
        push_str_field(1, "pixel_values", &mut v_node);
        push_str_field(1, "target_shape", &mut v_node);
        push_str_field(2, "pooler_output", &mut v_node);
        push_str_field(3, "reshape_vis", &mut v_node);
        push_str_field(4, "Reshape", &mut v_node);

        let mut v_graph = Vec::new();
        push_bytes_field(1, &v_node, &mut v_graph);
        push_str_field(2, "tiny_siglip2_vision", &mut v_graph);
        push_bytes_field(5, &shape_init, &mut v_graph);
        push_bytes_field(11, &tensor_value_info("pixel_values", &[1, 3, 4, 4]), &mut v_graph);
        push_bytes_field(12, &tensor_value_info("pooler_output", &[1, 48]), &mut v_graph);
        std::fs::write(onnx_dir.join("vision_model_int8.onnx"), wrap_onnx_model(&v_graph)).unwrap();

        // 微型文本 ONNX：input_ids [1, 48] (INT64=7) -> Cast(to=FLOAT) -> pooler_output [1, 48]
        let mut attr_to = Vec::new();
        push_str_field(1, "to", &mut attr_to);
        push_varint_field(3, 1, &mut attr_to);
        push_varint_field(20, 2, &mut attr_to);

        let mut t_node = Vec::new();
        push_str_field(1, "input_ids", &mut t_node);
        push_str_field(2, "pooler_output", &mut t_node);
        push_str_field(3, "cast_txt", &mut t_node);
        push_str_field(4, "Cast", &mut t_node);
        push_bytes_field(5, &attr_to, &mut t_node);

        let mut t_graph = Vec::new();
        push_bytes_field(1, &t_node, &mut t_graph);
        push_str_field(2, "tiny_siglip2_text", &mut t_graph);
        push_bytes_field(
            11,
            &tensor_value_info_with_type("input_ids", 7, &[1, 48]),
            &mut t_graph,
        );
        push_bytes_field(12, &tensor_value_info("pooler_output", &[1, 48]), &mut t_graph);
        std::fs::write(onnx_dir.join("text_model_int8.onnx"), wrap_onnx_model(&t_graph)).unwrap();

        let tok_json = json!({
            "normalizer": {
                "type": "Replace",
                "pattern": { "String": " " },
                "content": "▁"
            },
            "post_processor": {
                "type": "TemplateProcessing",
                "single": [
                    { "Sequence": { "id": "A", "type_id": 0 } },
                    { "SpecialToken": { "id": "<eos>", "type_id": 0 } }
                ],
                "special_tokens": {
                    "<eos>": { "id": "<eos>", "ids": [1], "tokens": ["<eos>"] }
                }
            },
            "padding": { "strategy": { "Fixed": 48 }, "pad_id": 0 },
            "model": {
                "type": "BPE",
                "unk_token": "<unk>",
                "byte_fallback": false,
                "vocab": {
                    "<pad>": 0,
                    "<eos>": 1,
                    "<unk>": 3,
                    "▁": 4,
                    "海": 10,
                    "边": 11,
                    "飞": 12,
                    "版": 13,
                    "水": 14,
                    "鸟": 15,
                    "海边": 16
                },
                "merges": [["海", "边"]]
            }
        });
        std::fs::write(dir.join("tokenizer.json"), tok_json.to_string()).unwrap();
    }

    #[test]
    fn test_semantic_rpcs_validation_lru_cache_and_cache_clear() {
        let broker = Broker::new();
        let tmp = tempfile::TempDir::new().unwrap();

        // 参数校验：缺少 model_dir、缺少 text、路径穿越、非法 bbox
        assert!(broker.handle("host.inference.semantic.embed_text", &json!({"text": "海边"})).is_err());
        let m1 = tmp.path().join("m1");
        let m2 = tmp.path().join("m2");
        let m3 = tmp.path().join("m3");
        write_tiny_siglip2_bundle(&m1);
        write_tiny_siglip2_bundle(&m2);
        write_tiny_siglip2_bundle(&m3);

        assert!(
            broker
                .handle(
                    "host.inference.semantic.embed_text",
                    &json!({ "model_dir": m1.to_string_lossy(), "text": "   " }),
                )
                .is_err()
        );
        assert!(
            broker
                .handle(
                    "host.inference.semantic.embed_text",
                    &json!({
                        "model_dir": m1.to_string_lossy(),
                        "tokenizer_file": "../outside.json",
                        "text": "海边",
                    }),
                )
                .is_err()
        );
        // plugin_dir 与 model_dir 同时提供时拒绝越出 plugin_dir
        assert!(
            broker
                .handle(
                    "host.inference.semantic.embed_text",
                    &json!({
                        "plugin_dir": m1.to_string_lossy(),
                        "model_dir": m2.to_string_lossy(),
                        "text": "海边",
                    }),
                )
                .is_err()
        );

        let txt_res = broker
            .handle(
                "host.inference.semantic.embed_text",
                &json!({
                    "model_dir": m1.to_string_lossy(),
                    "text": "海边飞版水鸟",
                }),
            )
            .expect("semantic.embed_text");
        assert_eq!(txt_res["embed_space"], SIGLIP2_EMBED_SPACE);
        assert_eq!(txt_res["dim"], 48);
        assert_eq!(txt_res["vector"].as_array().map(Vec::len), Some(48));

        let img_path = tmp.path().join("seabird.png");
        let rgb = RgbImage::from_pixel(16, 16, image::Rgb([40, 120, 210]));
        let png_bytes = encode_rgb_png(&rgb).unwrap();
        std::fs::write(&img_path, &png_bytes).unwrap();

        assert!(
            broker
                .handle(
                    "host.inference.semantic.embed_image",
                    &json!({
                        "model_dir": m1.to_string_lossy(),
                        "image_path": img_path.to_string_lossy(),
                        "bbox": "bad-bbox",
                    }),
                )
                .is_err()
        );

        let img_res = broker
            .handle(
                "host.inference.semantic.embed_image",
                &json!({
                    "model_dir": m1.to_string_lossy(),
                    "image_path": img_path.to_string_lossy(),
                    "bbox": [0.1, 0.1, 0.8, 0.9],
                }),
            )
            .expect("semantic.embed_image");
        assert_eq!(img_res["embed_space"], SIGLIP2_EMBED_SPACE);
        assert_eq!(img_res["dim"], 48);
        assert_eq!(img_res["vector"].as_array().map(Vec::len), Some(48));
        assert!(img_res["bif_margin"].as_f64().is_some());

        // 验证最多缓存 2 个 Siglip2Engine 实例（加载 m2、m3 后淘汰最旧的 m1）
        broker
            .handle(
                "host.inference.semantic.embed_text",
                &json!({ "model_dir": m2.to_string_lossy(), "text": "水鸟" }),
            )
            .unwrap();
        assert_eq!(broker.state.lock().unwrap().semantic.len(), 2);

        broker
            .handle(
                "host.inference.semantic.embed_text",
                &json!({ "model_dir": m3.to_string_lossy(), "text": "飞版" }),
            )
            .unwrap();
        assert_eq!(broker.state.lock().unwrap().semantic.len(), 2);

        // plugin.evict 按目录驱逐 m2，cache.clear 清空剩余缓存
        broker
            .handle(
                "host.inference.plugin.evict",
                &json!({
                    "plugin_id": "other.id",
                    "plugin_dir": m2.to_string_lossy(),
                }),
            )
            .unwrap();
        assert_eq!(broker.state.lock().unwrap().semantic.len(), 1);

        broker.handle("host.inference.cache.clear", &json!({})).unwrap();
        assert_eq!(broker.state.lock().unwrap().semantic.len(), 0);
    }

    #[test]
    fn test_semantic_rpcs_work_with_handle_inference_injected_plugin_dir() {
        // 验证 photo_plugin::broker::handle_inference 注入的 { plugin_id, plugin_dir } 载荷
        // 在无需改动 photo-plugin 的前提下可直接驱动 semantic.embed_text / semantic.embed_image
        let broker = Broker::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let model_dir = tmp.path().join("models");
        write_tiny_siglip2_bundle(&model_dir);

        let rgb = RgbImage::from_pixel(12, 12, image::Rgb([80, 160, 200]));
        let png_b64 = BASE64.encode(encode_rgb_png(&rgb).unwrap());

        let text_forwarded = json!({
            "plugin_id": "pitta.semantic.siglip2",
            "plugin_dir": model_dir.to_string_lossy(),
            "text": "海边",
        });
        let text_out = broker
            .handle("host.inference.semantic.embed_text", &text_forwarded)
            .expect("forwarded embed_text");
        assert_eq!(text_out["dim"], 48);

        let img_forwarded = json!({
            "plugin_id": "pitta.semantic.siglip2",
            "plugin_dir": model_dir.to_string_lossy(),
            "image_png_b64": png_b64,
            "bbox": { "x1": 0.0, "y1": 0.0, "x2": 1.0, "y2": 1.0 },
        });
        let img_out = broker
            .handle("host.inference.semantic.embed_image", &img_forwarded)
            .expect("forwarded embed_image");
        assert_eq!(img_out["dim"], 48);
        assert_eq!(img_out["embed_space"], SIGLIP2_EMBED_SPACE);
    }

    #[test]
    fn test_builtin_denoise_studio_psnr_and_gan_cache_isolation_and_traversal_guard() {
        let broker = Broker::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let model_dir = tmp.path().join("denoise_models");
        std::fs::create_dir_all(&model_dir).unwrap();

        let make_4d_identity = |in_name: &str, out_name: &str| -> Vec<u8> {
            let mut node = Vec::new();
            push_str_field(1, in_name, &mut node);
            push_str_field(2, out_name, &mut node);
            push_str_field(3, "scunet_id", &mut node);
            push_str_field(4, "Identity", &mut node);
            let mut graph = Vec::new();
            push_bytes_field(1, &node, &mut graph);
            push_str_field(2, "scunet_test_graph", &mut graph);
            push_bytes_field(
                11,
                &tensor_value_info(in_name, &[1, 3, 64, 64]),
                &mut graph,
            );
            push_bytes_field(
                12,
                &tensor_value_info(out_name, &[1, 3, 64, 64]),
                &mut graph,
            );
            wrap_onnx_model(&graph)
        };

        std::fs::write(
            model_dir.join("scunet_color_real_psnr.onnx"),
            make_4d_identity("image", "denoised"),
        )
        .unwrap();
        std::fs::write(
            model_dir.join("scunet_color_real_gan.onnx"),
            make_4d_identity("image", "denoised"),
        )
        .unwrap();

        let rgb = RgbImage::from_pixel(64, 64, image::Rgb([90, 140, 210]));
        let png_b64 = BASE64.encode(encode_rgb_png(&rgb).unwrap());

        // 1. Traversal model_file rejected by resolve_asset
        let trav = broker.handle(
            "host.inference.vision.denoise",
            &json!({
                "plugin_id": "pitta.bundled.denoise-studio",
                "plugin_dir": model_dir.to_string_lossy(),
                "mode": "denoise",
                "model_file": "../scunet_color_real_psnr.onnx",
                "image_png_b64": png_b64,
            }),
        );
        assert!(trav.is_err(), "expected traversal rejection, got {trav:?}");

        // 2. PSNR standalone load without plugin.toml succeeds
        let psnr_res = broker
            .handle(
                "host.inference.vision.denoise",
                &json!({
                    "plugin_id": "pitta.bundled.denoise-studio",
                    "plugin_dir": model_dir.to_string_lossy(),
                    "mode": "denoise",
                    "model_file": "scunet_color_real_psnr.onnx",
                    "image_png_b64": png_b64,
                }),
            )
            .expect("standalone PSNR denoise");
        let psnr_bytes = BASE64
            .decode(psnr_res["image_png_b64"].as_str().unwrap())
            .unwrap();
        let psnr_img = image::load_from_memory(&psnr_bytes).unwrap().to_rgb8();
        assert_eq!(psnr_img.dimensions(), (64, 64));
        assert_eq!(psnr_img.get_pixel(10, 10).0, [90, 140, 210]);

        // 3. GAN standalone load uses distinct vision cache slot (no collision with PSNR)
        let gan_res = broker
            .handle(
                "host.inference.vision.denoise",
                &json!({
                    "plugin_id": "pitta.bundled.denoise-studio",
                    "plugin_dir": model_dir.to_string_lossy(),
                    "mode": "denoise",
                    "model_file": "scunet_color_real_gan.onnx",
                    "image_png_b64": png_b64,
                }),
            )
            .expect("standalone GAN denoise");
        assert!(gan_res["image_png_b64"].as_str().is_some());
        assert_eq!(
            broker.state.lock().unwrap().vision.len(),
            2,
            "PSNR and GAN must not collide in BrokerState.vision"
        );
    }
}
