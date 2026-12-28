//! 独立轻量多语种语义检索引擎桥（`SemanticVlmApi` 模块）。
//!
//! 管理 `onnx-community/siglip2-base-patch16-224-ONNX` INT8 模型的下载源配置（魔搭 ModelScope /
//! HuggingFace / HF 镜像 / 自定义 URL）、后台分块流式下载（64KB chunk + `.part` 原子重命名 +
//! 魔数校验 + 随时取消）、本地缓存清理，以及通过 `photo-inference-broker` 执行自然语言查询向量编码。

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use parking_lot::Mutex;
use serde_json::json;

use crate::clipboard::strip_windows_verbatim_prefix;
use crate::geotag_records::parse_json_param;
use crate::state::with_store;

/// 内置语义检索 UI 插件主 ID。
pub const SEMANTIC_PLUGIN_ID: &str = "com.pitta.ext.semantic-vlm";
/// 内置语义检索旧清单命名空间 ID。
pub const SEMANTIC_LEGACY_ID: &str = "pitta.bundled.semantic-vlm";
/// 推理服务模型数据与会话归属 ID。
pub const SEMANTIC_BROKER_PLUGIN_ID: &str = "pitta.semantic.siglip2";
/// SigLIP 2 嵌入向量空间标识（与 `photo_inference::siglip2::SIGLIP2_EMBED_SPACE` 一致）。
pub const SIGLIP2_EMBED_SPACE: &str = "siglip2-base-p16-224";
/// SigLIP 2 默认向量维度。
pub const SIGLIP2_DIM: usize = 768;

/// 判断一条 `PhotoEmbedding` 是否为有效的 SigLIP 2 全画幅向量。
/// 旧版本曾按鸟体 `taxon_bbox` 裁切提取向量（`bbox.is_some()`），会把岸边/水面等场景背景裁掉；
/// 此处仅将全画幅（`bbox.is_none()`）视作当前有效索引，旧裁切向量自动归入待刷新集合。
pub fn is_valid_siglip2_full_frame_embedding(emb: &photo_domain::PhotoEmbedding) -> bool {
    emb.is_valid() && emb.model == SIGLIP2_EMBED_SPACE && emb.bbox.is_none()
}

pub const PRESET_MODELSCOPE_URL: &str =
    "https://modelscope.cn/models/onnx-community/siglip2-base-patch16-224-ONNX/resolve/master";
pub const PRESET_HUGGINGFACE_URL: &str =
    "https://huggingface.co/onnx-community/siglip2-base-patch16-224-ONNX/resolve/main";
pub const PRESET_HF_MIRROR_URL: &str =
    "https://hf-mirror.com/onnx-community/siglip2-base-patch16-224-ONNX/resolve/main";

pub const DEFAULT_VISION_FILE: &str = "onnx/vision_model_int8.onnx";
pub const DEFAULT_TEXT_FILE: &str = "onnx/text_model_int8.onnx";
pub const DEFAULT_TOKENIZER_FILE: &str = "tokenizer.json";
pub const OPTIONAL_PREPROCESSOR_FILE: &str = "preprocessor_config.json";

/// 默认 INT8 三件套参考字节数（在尚未拿到后续文件 `Content-Length` 前提供平滑单调的总进度估算）。
const EST_TOKENIZER_BYTES: u64 = 34_363_039;
const EST_VISION_INT8_BYTES: u64 = 94_553_333;
const EST_TEXT_INT8_BYTES: u64 = 283_438_275;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

// ============================================================================
// 1. 目录隔离、配置模型与预设 URL 解析
// ============================================================================

static TEST_DIR_OVERRIDE: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

fn is_test_runtime() -> bool {
    if cfg!(test) {
        return true;
    }
    if std::env::var_os("PITTA_DISABLE_CONFIG_PERSIST")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .is_some_and(|name| name.contains("nsh-app-") && name.contains("-test"))
}

/// 解析 `pitta.semantic.siglip2` 数据根目录（内含 `config.json` 与 `models/`）。
pub fn semantic_data_root() -> PathBuf {
    if let Some(ov) = TEST_DIR_OVERRIDE.lock().clone() {
        return ov;
    }
    if let Some(env_dir) = std::env::var_os("PITTA_SEMANTIC_VLM_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(env_dir);
    }
    if is_test_runtime() {
        return std::env::temp_dir().join(format!(
            "pitta-semantic-vlm-test-{}",
            std::process::id()
        ));
    }
    let cfg_root = photo_config::config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("pitta-config"));
    cfg_root.join("plugin-data").join(SEMANTIC_BROKER_PLUGIN_ID)
}

pub fn semantic_model_dir() -> PathBuf {
    semantic_data_root().join("models")
}

fn semantic_config_path() -> PathBuf {
    semantic_data_root().join("config.json")
}

fn clean_display_path(path: &Path) -> String {
    strip_windows_verbatim_prefix(path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub fn preset_base_url(preset: &str) -> Option<&'static str> {
    match preset {
        "modelscope" => Some(PRESET_MODELSCOPE_URL),
        "huggingface" => Some(PRESET_HUGGINGFACE_URL),
        "hf_mirror" => Some(PRESET_HF_MIRROR_URL),
        _ => None,
    }
}

fn normalize_preset(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "modelscope" => "modelscope",
        "huggingface" | "hf" => "huggingface",
        "hf_mirror" | "hf-mirror" | "hfmirror" => "hf_mirror",
        "custom" => "custom",
        _ => "modelscope",
    }
}

fn normalize_preferred_provider(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "siglip2" | "siglip" => "siglip2",
        "bioclip" | "bioclip25" => "bioclip",
        _ => "auto",
    }
}

fn sanitize_rel_model_file(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().replace('\\', "/");
    let trimmed = trimmed.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("模型相对文件路径不能为空".to_owned());
    }
    let path = Path::new(trimmed);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("模型文件路径不允许绝对路径或 `..`: {raw}"));
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticVlmConfig {
    pub source_preset: String,
    pub base_url: String,
    pub vision_file: String,
    pub text_file: String,
    pub tokenizer_file: String,
    pub preferred_provider: String,
    pub auto_index_on_import: bool,
}

impl Default for SemanticVlmConfig {
    fn default() -> Self {
        Self {
            source_preset: "modelscope".to_owned(),
            base_url: PRESET_MODELSCOPE_URL.to_owned(),
            vision_file: DEFAULT_VISION_FILE.to_owned(),
            text_file: DEFAULT_TEXT_FILE.to_owned(),
            tokenizer_file: DEFAULT_TOKENIZER_FILE.to_owned(),
            preferred_provider: "auto".to_owned(),
            auto_index_on_import: true,
        }
    }
}

impl SemanticVlmConfig {
    pub fn to_json_value(&self) -> JsonValue {
        json!({
            "sourcePreset": self.source_preset,
            "baseUrl": self.base_url,
            "visionFile": self.vision_file,
            "textFile": self.text_file,
            "tokenizerFile": self.tokenizer_file,
            "preferredProvider": self.preferred_provider,
            "autoIndexOnImport": self.auto_index_on_import,
        })
    }

    pub fn from_json_value(val: &JsonValue) -> Self {
        let mut cfg = Self::default();
        if let Some(p) = val.get("sourcePreset").and_then(JsonValue::as_str) {
            cfg.source_preset = normalize_preset(p).to_owned();
            if let Some(default_url) = preset_base_url(&cfg.source_preset) {
                cfg.base_url = default_url.to_owned();
            }
        }
        if let Some(u) = val
            .get("baseUrl")
            .and_then(JsonValue::as_str)
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
        {
            cfg.base_url = u.to_owned();
        }
        if let Some(vf) = val
            .get("visionFile")
            .and_then(JsonValue::as_str)
            .and_then(|s| sanitize_rel_model_file(s).ok())
        {
            cfg.vision_file = vf;
        }
        if let Some(tf) = val
            .get("textFile")
            .and_then(JsonValue::as_str)
            .and_then(|s| sanitize_rel_model_file(s).ok())
        {
            cfg.text_file = tf;
        }
        if let Some(tk) = val
            .get("tokenizerFile")
            .and_then(JsonValue::as_str)
            .and_then(|s| sanitize_rel_model_file(s).ok())
        {
            cfg.tokenizer_file = tk;
        }
        if let Some(pp) = val.get("preferredProvider").and_then(JsonValue::as_str) {
            cfg.preferred_provider = normalize_preferred_provider(pp).to_owned();
        }
        if let Some(auto_idx) = val.get("autoIndexOnImport").and_then(JsonValue::as_bool) {
            cfg.auto_index_on_import = auto_idx;
        }
        cfg
    }

    /// 合并前端增量 `configure` 请求：支持切换预设时自动联动 `baseUrl`，手改非预设 URL 自动切 `custom`。
    pub fn apply_patch(&mut self, patch: &JsonValue) -> Result<(), String> {
        let prev_preset = self.source_preset.clone();
        let prev_base_url = self.base_url.clone();

        let requested_preset = patch
            .get("sourcePreset")
            .and_then(JsonValue::as_str)
            .map(normalize_preset);
        let requested_url = patch
            .get("baseUrl")
            .and_then(JsonValue::as_str)
            .map(|s| s.trim().trim_end_matches('/').to_owned());

        match (requested_preset, requested_url) {
            (Some(new_preset), None) => {
                self.source_preset = new_preset.to_owned();
                if let Some(url) = preset_base_url(new_preset) {
                    self.base_url = url.to_owned();
                }
            }
            (Some(new_preset), Some(url)) => {
                if new_preset == "custom" {
                    self.source_preset = "custom".to_owned();
                    if !url.is_empty() {
                        self.base_url = url;
                    }
                } else if new_preset != prev_preset && (url.is_empty() || url == prev_base_url) {
                    // 用户点击了新下载源芯片（UI 可能附带了旧表单 baseUrl），优先切换为新预设 URL
                    self.source_preset = new_preset.to_owned();
                    if let Some(preset_url) = preset_base_url(new_preset) {
                        self.base_url = preset_url.to_owned();
                    }
                } else if let Some(preset_url) = preset_base_url(new_preset) {
                    if url.is_empty() || url == preset_url {
                        self.source_preset = new_preset.to_owned();
                        self.base_url = preset_url.to_owned();
                    } else {
                        // 在预设模式下手动改了自定义镜像地址 -> 自动归入 custom
                        self.source_preset = "custom".to_owned();
                        self.base_url = url;
                    }
                }
            }
            (None, Some(url)) if !url.is_empty() => {
                if url == PRESET_MODELSCOPE_URL {
                    self.source_preset = "modelscope".to_owned();
                } else if url == PRESET_HUGGINGFACE_URL {
                    self.source_preset = "huggingface".to_owned();
                } else if url == PRESET_HF_MIRROR_URL {
                    self.source_preset = "hf_mirror".to_owned();
                } else {
                    self.source_preset = "custom".to_owned();
                }
                self.base_url = url;
            }
            _ => {}
        }

        if let Some(vf) = patch.get("visionFile").and_then(JsonValue::as_str)
            && !vf.trim().is_empty()
        {
            self.vision_file = sanitize_rel_model_file(vf)?;
        }
        if let Some(tf) = patch.get("textFile").and_then(JsonValue::as_str)
            && !tf.trim().is_empty()
        {
            self.text_file = sanitize_rel_model_file(tf)?;
        }
        if let Some(tk) = patch.get("tokenizerFile").and_then(JsonValue::as_str)
            && !tk.trim().is_empty()
        {
            self.tokenizer_file = sanitize_rel_model_file(tk)?;
        }
        if let Some(pp) = patch.get("preferredProvider").and_then(JsonValue::as_str)
            && !pp.trim().is_empty()
        {
            self.preferred_provider = normalize_preferred_provider(pp).to_owned();
        }
        if let Some(auto_idx) = patch.get("autoIndexOnImport").and_then(JsonValue::as_bool) {
            self.auto_index_on_import = auto_idx;
        }
        Ok(())
    }

    pub fn resolve_download_url(&self, rel_file: &str) -> Result<String, String> {
        let base = self.base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://")) {
            return Err(format!("模型 Base URL 须以 http:// 或 https:// 开头: {base}"));
        }
        let clean_rel = sanitize_rel_model_file(rel_file)?;
        Ok(format!("{base}/{clean_rel}"))
    }
}

pub fn load_semantic_config() -> SemanticVlmConfig {
    let path = semantic_config_path();
    let Ok(bytes) = fs::read(&path) else {
        return SemanticVlmConfig::default();
    };
    let Ok(val) = serde_json::from_slice::<JsonValue>(&bytes) else {
        return SemanticVlmConfig::default();
    };
    SemanticVlmConfig::from_json_value(&val)
}

pub fn save_semantic_config(cfg: &SemanticVlmConfig) -> Result<(), String> {
    let root = semantic_data_root();
    fs::create_dir_all(&root).map_err(|e| format!("创建语义配置目录失败: {e}"))?;
    let cfg_path = root.join("config.json");
    let tmp_path = root.join("config.json.tmp");
    let serialized = serde_json::to_vec_pretty(&cfg.to_json_value())
        .map_err(|e| format!("序列化语义配置失败: {e}"))?;
    fs::write(&tmp_path, serialized).map_err(|e| format!("写入语义配置失败: {e}"))?;
    fs::rename(&tmp_path, &cfg_path).map_err(|e| format!("保存语义配置失败: {e}"))?;
    Ok(())
}

// ============================================================================
// 2. 模型就绪检查、插件状态与生效 Provider 仲裁
// ============================================================================

fn validate_tokenizer_file(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|_| format!("缺少分词器文件: {}", path.display()))?;
    if !meta.is_file() || meta.len() < 32 {
        return Err(format!("分词器文件过小或无效: {}", path.display()));
    }
    let bytes = fs::read(path).map_err(|e| format!("读取分词器失败: {e}"))?;
    let parsed: JsonValue =
        serde_json::from_slice(&bytes).map_err(|e| format!("tokenizer.json 不是有效 JSON: {e}"))?;
    if parsed.get("model").and_then(|m| m.get("vocab")).is_none() {
        return Err("tokenizer.json 缺少 model.vocab 字段".to_owned());
    }
    Ok(())
}

fn validate_onnx_file(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|_| format!("缺少 ONNX 模型文件: {}", path.display()))?;
    if !meta.is_file() || meta.len() <= 1024 {
        return Err(format!(
            "ONNX 模型文件无效（需 > 1024 字节，实际 {} 字节）: {}",
            meta.len(),
            path.display()
        ));
    }
    let mut f = File::open(path).map_err(|e| format!("打开 ONNX 文件失败: {e}"))?;
    let mut head = [0u8; 64];
    let n = f.read(&mut head).map_err(|e| format!("读取 ONNX 文件头失败: {e}"))?;
    let trimmed = head[..n]
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .next();
    // 拦截网关返回的 HTML 错误页（`<!DOCTYPE` / `<html>`）或 JSON 报错响应（`{"error":...}`）
    if matches!(trimmed, Some(b'<' | b'{')) {
        return Err(format!("下载内容不是有效 ONNX 二进制文件: {}", path.display()));
    }
    Ok(())
}

pub fn are_siglip2_models_installed(model_dir: &Path, cfg: &SemanticVlmConfig) -> bool {
    let Ok(v_rel) = sanitize_rel_model_file(&cfg.vision_file) else {
        return false;
    };
    let Ok(t_rel) = sanitize_rel_model_file(&cfg.text_file) else {
        return false;
    };
    let Ok(k_rel) = sanitize_rel_model_file(&cfg.tokenizer_file) else {
        return false;
    };
    let v_ok = fs::metadata(model_dir.join(v_rel)).is_ok_and(|m| m.is_file() && m.len() > 1024);
    let t_ok = fs::metadata(model_dir.join(t_rel)).is_ok_and(|m| m.is_file() && m.len() > 1024);
    let k_ok = fs::metadata(model_dir.join(k_rel)).is_ok_and(|m| m.is_file() && m.len() >= 32);
    v_ok && t_ok && k_ok
}

fn is_semantic_plugin_enabled_in_config(plugins_cfg: &photo_config::PluginsConfig) -> bool {
    !plugins_cfg.disabled.contains(SEMANTIC_PLUGIN_ID)
        && !plugins_cfg.disabled.contains(SEMANTIC_LEGACY_ID)
        && !plugins_cfg.disabled.contains(SEMANTIC_BROKER_PLUGIN_ID)
}

/// 在未持有 `StateStore` 锁的外层安全查询语义检索插件是否启用（杜绝锁重入）。
pub fn is_semantic_plugin_enabled() -> bool {
    for id in [SEMANTIC_PLUGIN_ID, SEMANTIC_LEGACY_ID, SEMANTIC_BROKER_PLUGIN_ID] {
        if crate::plugins::find_plugin(id).is_some() {
            return crate::plugins::is_plugin_enabled(id);
        }
    }
    with_store(|store| store.read(|state| is_semantic_plugin_enabled_in_config(&state.config().plugins)))
}

#[derive(Debug, Clone)]
pub(crate) enum ActiveSemanticProvider {
    Siglip2 {
        model_dir: PathBuf,
        vision_file: String,
        text_file: String,
        tokenizer_file: String,
    },
    BioClip,
    None,
}

impl ActiveSemanticProvider {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Siglip2 { .. } => "siglip2",
            Self::BioClip => "bioclip",
            Self::None => "none",
        }
    }
}

fn resolve_provider(
    cfg: &SemanticVlmConfig,
    plugin_enabled: bool,
    siglip2_installed: bool,
    has_bioclip: bool,
    model_dir: &Path,
) -> ActiveSemanticProvider {
    let siglip2_ready = plugin_enabled && siglip2_installed;
    match cfg.preferred_provider.as_str() {
        "siglip2" => {
            if siglip2_ready {
                ActiveSemanticProvider::Siglip2 {
                    model_dir: model_dir.to_path_buf(),
                    vision_file: cfg.vision_file.clone(),
                    text_file: cfg.text_file.clone(),
                    tokenizer_file: cfg.tokenizer_file.clone(),
                }
            } else {
                ActiveSemanticProvider::None
            }
        }
        "bioclip" => {
            if has_bioclip {
                ActiveSemanticProvider::BioClip
            } else {
                ActiveSemanticProvider::None
            }
        }
        _ => {
            if siglip2_ready {
                ActiveSemanticProvider::Siglip2 {
                    model_dir: model_dir.to_path_buf(),
                    vision_file: cfg.vision_file.clone(),
                    text_file: cfg.text_file.clone(),
                    tokenizer_file: cfg.tokenizer_file.clone(),
                }
            } else if has_bioclip {
                ActiveSemanticProvider::BioClip
            } else {
                ActiveSemanticProvider::None
            }
        }
    }
}

/// 供 `tasks::start_extract_embeddings_task` 在已持有 `&pitta_state::State` 时零重入仲裁语义特征提取后端。
pub(crate) fn active_semantic_provider_for_state(
    state: &pitta_state::State,
    plugin_enabled: bool,
) -> ActiveSemanticProvider {
    let cfg = load_semantic_config();
    let model_dir = semantic_model_dir();
    let installed = are_siglip2_models_installed(&model_dir, &cfg);
    let has_bioclip = state
        .plugin_capabilities
        .has_point(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder);
    resolve_provider(&cfg, plugin_enabled, installed, has_bioclip, &model_dir)
}

// ============================================================================
// 3. 后台流式下载状态机（64KB chunk + `.part` 原子重命名 + 随时取消）
// ============================================================================

struct DownloadTracker {
    downloading: AtomicBool,
    cancel: Mutex<Arc<AtomicBool>>,
    downloaded_bytes: AtomicU64,
    total_bytes: AtomicU64,
    current_file: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
}

impl DownloadTracker {
    fn new() -> Self {
        Self {
            downloading: AtomicBool::new(false),
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            downloaded_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            current_file: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }
}

static DOWNLOAD_TRACKER: LazyLock<DownloadTracker> = LazyLock::new(DownloadTracker::new);

fn download_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn estimated_size_for_rel(rel: &str) -> u64 {
    if rel.ends_with("tokenizer.json") {
        EST_TOKENIZER_BYTES
    } else if rel.contains("vision_model") {
        EST_VISION_INT8_BYTES
    } else if rel.contains("text_model") {
        EST_TEXT_INT8_BYTES
    } else {
        0
    }
}

fn cleanup_part_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            cleanup_part_files(&p);
        } else if p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(".part"))
        {
            let _ = fs::remove_file(&p);
        }
    }
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn stream_download_single_file(
    agent: &ureq::Agent,
    url: &str,
    dest_path: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".to_owned());
    }
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建模型子目录失败: {e}"))?;
    }

    let mut resp = agent
        .get(url)
        .header("User-Agent", "Pitta/0.3.2 (SemanticVlm)")
        .call()
        .map_err(|e| format!("请求失败 ({url}): {e}"))?;

    let content_len = resp.body().content_length();
    on_progress(0, content_len);

    let part_path = part_path_for(dest_path);
    let mut out_file =
        File::create(&part_path).map_err(|e| format!("创建临时下载文件失败: {e}"))?;

    let mut reader = resp.body_mut().as_reader();
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut written = 0u64;

    loop {
        if cancel.load(Ordering::Acquire) {
            drop(out_file);
            let _ = fs::remove_file(&part_path);
            return Err("CANCELLED".to_owned());
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(out_file);
                let _ = fs::remove_file(&part_path);
                return Err(format!("下载流读取中断: {e}"));
            }
        };
        if let Err(e) = out_file.write_all(&buf[..n]) {
            drop(out_file);
            let _ = fs::remove_file(&part_path);
            return Err(format!("写入磁盘失败: {e}"));
        }
        written += n as u64;
        on_progress(written, content_len);
    }

    if let Err(e) = out_file.flush() {
        drop(out_file);
        let _ = fs::remove_file(&part_path);
        return Err(format!("刷新下载缓冲失败: {e}"));
    }
    drop(out_file);

    Ok(written)
}

fn run_background_download(cfg: SemanticVlmConfig, model_dir: PathBuf, cancel: Arc<AtomicBool>) {
    let agent = download_http_agent();
    let required_files = [
        (cfg.tokenizer_file.clone(), true),
        (cfg.vision_file.clone(), false),
        (cfg.text_file.clone(), false),
    ];

    let mut sizes: [u64; 3] = [
        estimated_size_for_rel(&required_files[0].0),
        estimated_size_for_rel(&required_files[1].0),
        estimated_size_for_rel(&required_files[2].0),
    ];
    let initial_total: u64 = sizes.iter().sum();
    DOWNLOAD_TRACKER
        .total_bytes
        .store(initial_total, Ordering::Release);
    DOWNLOAD_TRACKER.downloaded_bytes.store(0, Ordering::Release);

    let mut completed_bytes = 0u64;

    // 最佳努力拉取可选 preprocessor_config.json（404 或失败不阻断主流程）
    if !cancel.load(Ordering::Acquire)
        && let Ok(pp_url) = cfg.resolve_download_url(OPTIONAL_PREPROCESSOR_FILE)
    {
        *DOWNLOAD_TRACKER.current_file.lock() = Some(OPTIONAL_PREPROCESSOR_FILE.to_owned());
        let pp_dest = model_dir.join(OPTIONAL_PREPROCESSOR_FILE);
        let pp_part = part_path_for(&pp_dest);
        if stream_download_single_file(&agent, &pp_url, &pp_dest, &cancel, |_, _| {}).is_ok() {
            if let Ok(raw) = fs::read(&pp_part)
                && serde_json::from_slice::<JsonValue>(&raw).is_ok()
            {
                let _ = fs::rename(&pp_part, &pp_dest);
            } else {
                let _ = fs::remove_file(&pp_part);
            }
        } else {
            let _ = fs::remove_file(&pp_part);
        }
    }

    for (idx, (rel_file, is_tokenizer)) in required_files.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            cleanup_part_files(&model_dir);
            *DOWNLOAD_TRACKER.current_file.lock() = None;
            DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
            return;
        }

        *DOWNLOAD_TRACKER.current_file.lock() = Some(rel_file.clone());
        let url = match cfg.resolve_download_url(rel_file) {
            Ok(u) => u,
            Err(err) => {
                *DOWNLOAD_TRACKER.last_error.lock() = Some(err);
                *DOWNLOAD_TRACKER.current_file.lock() = None;
                DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
                return;
            }
        };

        let dest_path = model_dir.join(rel_file);
        let part_path = part_path_for(&dest_path);

        let dl_res = stream_download_single_file(
            &agent,
            &url,
            &dest_path,
            &cancel,
            |file_written, content_len| {
                if let Some(cl) = content_len.filter(|&c| c > 0) {
                    sizes[idx] = cl.max(file_written);
                } else if file_written > sizes[idx] {
                    sizes[idx] = file_written;
                }
                let sum_total: u64 = sizes.iter().sum();
                let sum_done = completed_bytes + file_written;
                DOWNLOAD_TRACKER
                    .downloaded_bytes
                    .store(sum_done, Ordering::Release);
                DOWNLOAD_TRACKER
                    .total_bytes
                    .store(sum_total.max(sum_done), Ordering::Release);
            },
        );

        let written = match dl_res {
            Ok(w) => w,
            Err(msg) if msg == "CANCELLED" => {
                cleanup_part_files(&model_dir);
                *DOWNLOAD_TRACKER.current_file.lock() = None;
                DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
                return;
            }
            Err(err) => {
                let _ = fs::remove_file(&part_path);
                *DOWNLOAD_TRACKER.last_error.lock() = Some(format!("{rel_file}: {err}"));
                *DOWNLOAD_TRACKER.current_file.lock() = None;
                DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
                return;
            }
        };

        // 魔数与结构完整性校验通过后再执行 `.part` -> 正式路径原子重命名
        let valid_res = if *is_tokenizer {
            validate_tokenizer_file(&part_path)
        } else {
            validate_onnx_file(&part_path)
        };
        if let Err(v_err) = valid_res {
            let _ = fs::remove_file(&part_path);
            *DOWNLOAD_TRACKER.last_error.lock() = Some(v_err);
            *DOWNLOAD_TRACKER.current_file.lock() = None;
            DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
            return;
        }

        if let Err(e) = fs::rename(&part_path, &dest_path) {
            let _ = fs::remove_file(&part_path);
            *DOWNLOAD_TRACKER.last_error.lock() =
                Some(format!("原子落盘 {rel_file} 失败: {e}"));
            *DOWNLOAD_TRACKER.current_file.lock() = None;
            DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
            return;
        }

        sizes[idx] = written;
        completed_bytes += written;
        let sum_total: u64 = sizes.iter().sum();
        DOWNLOAD_TRACKER
            .downloaded_bytes
            .store(completed_bytes, Ordering::Release);
        DOWNLOAD_TRACKER
            .total_bytes
            .store(sum_total.max(completed_bytes), Ordering::Release);
    }

    // 释放可能残留的旧 broker 缓存句柄，确保新下载的模型立即生效
    photo_plugin::broker::notify_plugin_released(SEMANTIC_BROKER_PLUGIN_ID, &model_dir);
    *DOWNLOAD_TRACKER.last_error.lock() = None;
    *DOWNLOAD_TRACKER.current_file.lock() = None;
    DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
}

// ============================================================================
// 4. `SemanticVlmApi` 核心实现与图像/文本 Broker RPC 封装
// ============================================================================

pub fn status_json() -> JsonValue {
    let cfg = load_semantic_config();
    let model_dir = semantic_model_dir();
    let plugin_enabled = is_semantic_plugin_enabled();
    let downloading = DOWNLOAD_TRACKER.downloading.load(Ordering::Acquire);
    let installed = !downloading && are_siglip2_models_installed(&model_dir, &cfg);
    let ready = plugin_enabled && installed;

    let (
        has_bioclip,
        cached_embeddings,
        provider,
        total_photos,
        indexed_photos,
        unindexed_photos,
        indexing,
        index_done,
        index_total,
    ) = with_store(|store| {
        store.read(|state| {
            let bioclip = state
                .plugin_capabilities
                .has_point(photo_plugin::ExtensionPointId::RecognizeVisualEmbedder);
            let cached = state.photo_embeddings.len();
            let provider = resolve_provider(&cfg, plugin_enabled, installed, bioclip, &model_dir);
            let target_space: String = match &provider {
                ActiveSemanticProvider::Siglip2 { .. } => SIGLIP2_EMBED_SPACE.to_owned(),
                ActiveSemanticProvider::BioClip => state
                    .active_embed_space()
                    .unwrap_or_else(|| photo_domain::BIOCLIP_25_MODEL_ID.to_owned()),
                ActiveSemanticProvider::None => {
                    if cfg.preferred_provider == "bioclip" {
                        state
                            .active_embed_space()
                            .unwrap_or_else(|| photo_domain::BIOCLIP_25_MODEL_ID.to_owned())
                    } else {
                        SIGLIP2_EMBED_SPACE.to_owned()
                    }
                }
            };

            let dir = state.current_dir.as_deref();
            let mut total_photos: usize = 0;
            let mut indexed_photos: usize = 0;
            for meta in &state.items {
                if meta.primary_path.is_empty()
                    || meta.is_empty_source()
                    || meta.is_non_image()
                    || meta.primary_format == "OTHER"
                {
                    continue;
                }
                total_photos += 1;
                let rel = pitta_state::state::rel_path_for_capture(dir, &meta.primary_path);
                if let Some(emb) = state.photo_embeddings.get(&rel) {
                    let valid_for_space = if target_space == SIGLIP2_EMBED_SPACE {
                        is_valid_siglip2_full_frame_embedding(emb)
                    } else {
                        emb.is_valid() && emb.model == target_space
                    };
                    if valid_for_space {
                        indexed_photos += 1;
                    }
                }
            }
            let unindexed_photos = total_photos.saturating_sub(indexed_photos);
            (
                bioclip,
                cached,
                provider,
                total_photos,
                indexed_photos,
                unindexed_photos,
                state.is_extracting_embeddings,
                state.embed_extract_done,
                state.embed_extract_total,
            )
        })
    });

    let dl_bytes = DOWNLOAD_TRACKER.downloaded_bytes.load(Ordering::Acquire);
    let tot_bytes = DOWNLOAD_TRACKER.total_bytes.load(Ordering::Acquire);
    let progress_pct = if downloading {
        if tot_bytes > 0 {
            ((dl_bytes as f64 / tot_bytes as f64) * 100.0).clamp(0.0, 99.9)
        } else {
            0.0
        }
    } else if installed {
        100.0
    } else {
        0.0
    };

    let current_file = if downloading {
        DOWNLOAD_TRACKER.current_file.lock().clone()
    } else {
        None
    };
    let error = DOWNLOAD_TRACKER.last_error.lock().clone();

    json!({
        "ok": true,
        "pluginEnabled": plugin_enabled,
        "installed": installed,
        "ready": ready,
        "downloading": downloading,
        "progressPct": (progress_pct * 10.0).round() / 10.0,
        "downloadedBytes": dl_bytes,
        "totalBytes": tot_bytes,
        "currentFile": current_file,
        "error": error,
        "sourcePreset": cfg.source_preset,
        "baseUrl": cfg.base_url,
        "visionFile": cfg.vision_file,
        "textFile": cfg.text_file,
        "tokenizerFile": cfg.tokenizer_file,
        "preferredProvider": cfg.preferred_provider,
        "autoIndexOnImport": cfg.auto_index_on_import,
        "modelDir": clean_display_path(&model_dir),
        "embedSpace": SIGLIP2_EMBED_SPACE,
        "dim": SIGLIP2_DIM,
        "hasBioClip": has_bioclip,
        "activeProvider": provider.as_str(),
        "cachedEmbeddings": cached_embeddings,
        "totalPhotos": total_photos,
        "indexedPhotos": indexed_photos,
        "unindexedPhotos": unindexed_photos,
        "indexing": indexing,
        "indexDone": index_done,
        "indexTotal": index_total,
    })
}

pub fn build_index_json(request: Option<JsonValue>) -> JsonValue {
    let mut force = false;
    if let Some(req) = request.filter(|v| !v.is_null()) {
        let is_empty_str = req.as_str().is_some_and(|s| s.trim().is_empty());
        if !is_empty_str {
            match parse_json_param(req) {
                Ok(parsed) => {
                    force = parsed
                        .get("force")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false);
                }
                Err(msg) => return json!({ "ok": false, "error": msg }),
            }
        }
    }
    let only_missing = !force;
    let start_res = crate::tasks::start_extract_embeddings_task(only_missing, None);
    let mut merged = status_json();
    if let (Some(dst), Some(src)) = (merged.as_object_mut(), start_res.as_object()) {
        let start_ok = src.get("ok").and_then(JsonValue::as_bool).unwrap_or(false);
        if start_ok {
            for (k, v) in src {
                if k != "error" {
                    dst.insert(k.clone(), v.clone());
                }
            }
        } else {
            let total_photos = dst.get("totalPhotos").and_then(JsonValue::as_u64).unwrap_or(0);
            let unindexed = dst
                .get("unindexedPhotos")
                .and_then(JsonValue::as_u64)
                .unwrap_or(0);
            let is_indexing = dst
                .get("indexing")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            if (only_missing && total_photos > 0 && unindexed == 0) || is_indexing {
                dst.insert("ok".into(), JsonValue::from(true));
                dst.insert("started".into(), JsonValue::from(false));
                if let Some(err_msg) = src.get("error") {
                    dst.insert("message".into(), err_msg.clone());
                }
            } else {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
                dst.entry("started".to_owned())
                    .or_insert_with(|| JsonValue::from(false));
            }
        }
    }
    merged
}

pub fn configure_json(request: JsonValue) -> JsonValue {
    let parsed = match parse_json_param(request) {
        Ok(v) => v,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let mut cfg = load_semantic_config();
    if let Err(msg) = cfg.apply_patch(&parsed) {
        return json!({ "ok": false, "error": msg });
    }
    if let Err(msg) = save_semantic_config(&cfg) {
        return json!({ "ok": false, "error": msg });
    }
    status_json()
}

pub fn start_download_json(request: Option<JsonValue>) -> JsonValue {
    if let Some(req) = request.filter(|v| !v.is_null()) {
        match parse_json_param(req) {
            Ok(parsed) if parsed.as_object().is_some_and(|m| !m.is_empty()) => {
                let mut cfg = load_semantic_config();
                if let Err(msg) = cfg.apply_patch(&parsed) {
                    return json!({ "ok": false, "error": msg });
                }
                if let Err(msg) = save_semantic_config(&cfg) {
                    return json!({ "ok": false, "error": msg });
                }
            }
            Ok(_) => {}
            Err(msg) => return json!({ "ok": false, "error": msg }),
        }
    }

    let cfg = load_semantic_config();
    if let Err(msg) = cfg.resolve_download_url(&cfg.tokenizer_file) {
        *DOWNLOAD_TRACKER.last_error.lock() = Some(msg.clone());
        return json!({ "ok": false, "error": msg });
    }

    if DOWNLOAD_TRACKER
        .downloading
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return status_json();
    }

    let cancel = Arc::new(AtomicBool::new(false));
    *DOWNLOAD_TRACKER.cancel.lock() = Arc::clone(&cancel);
    *DOWNLOAD_TRACKER.last_error.lock() = None;
    *DOWNLOAD_TRACKER.current_file.lock() = Some(cfg.tokenizer_file.clone());
    DOWNLOAD_TRACKER.downloaded_bytes.store(0, Ordering::Release);
    DOWNLOAD_TRACKER.total_bytes.store(
        estimated_size_for_rel(&cfg.tokenizer_file)
            + estimated_size_for_rel(&cfg.vision_file)
            + estimated_size_for_rel(&cfg.text_file),
        Ordering::Release,
    );

    let model_dir = semantic_model_dir();
    if let Err(e) = std::thread::Builder::new()
        .name("pitta-siglip2-dl".into())
        .spawn(move || run_background_download(cfg, model_dir, cancel))
    {
        DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
        *DOWNLOAD_TRACKER.current_file.lock() = None;
        let msg = format!("启动后台下载线程失败: {e}");
        *DOWNLOAD_TRACKER.last_error.lock() = Some(msg.clone());
        return json!({ "ok": false, "error": msg });
    }

    status_json()
}

pub fn cancel_download_json() -> JsonValue {
    DOWNLOAD_TRACKER
        .cancel
        .lock()
        .store(true, Ordering::Release);
    DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
    *DOWNLOAD_TRACKER.current_file.lock() = None;
    cleanup_part_files(&semantic_model_dir());
    status_json()
}

pub fn remove_models_json() -> JsonValue {
    DOWNLOAD_TRACKER
        .cancel
        .lock()
        .store(true, Ordering::Release);
    DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
    *DOWNLOAD_TRACKER.current_file.lock() = None;

    let model_dir = semantic_model_dir();
    let _ = photo_plugin::broker::evict_plugin(SEMANTIC_BROKER_PLUGIN_ID, &model_dir);

    if model_dir.exists() {
        let _ = fs::remove_dir_all(&model_dir);
    }
    let _ = fs::create_dir_all(&model_dir);

    DOWNLOAD_TRACKER.downloaded_bytes.store(0, Ordering::Release);
    DOWNLOAD_TRACKER.total_bytes.store(0, Ordering::Release);
    *DOWNLOAD_TRACKER.last_error.lock() = None;
    status_json()
}

fn extract_query_param(request: JsonValue) -> Result<String, String> {
    match request {
        JsonValue::Null => Ok(String::new()),
        JsonValue::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(String::new());
            }
            if trimmed.starts_with('{') {
                let obj: JsonValue = serde_json::from_str(trimmed)
                    .map_err(|e| format!("查询参数 JSON 解析失败: {e}"))?;
                Ok(obj
                    .get("query")
                    .or_else(|| obj.get("text"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned())
            } else {
                Ok(trimmed.to_owned())
            }
        }
        JsonValue::Object(map) => Ok(map
            .get("query")
            .or_else(|| map.get("text"))
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()),
        _ => Err("查询参数须为对象或 JSON 字符串".to_owned()),
    }
}

pub fn encode_query_json(request: JsonValue) -> JsonValue {
    let query = match extract_query_param(request) {
        Ok(q) => q,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };

    if query.is_empty() {
        let visible = with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                if let Some((prev_q, _)) = state.semantic_text_query_vec.take()
                    && state.criteria.search_query.trim() == prev_q.trim()
                {
                    state.criteria.search_query.clear();
                }
                state.recompute_pipeline();
                let mut ap = pitta_state::Applied::domain(pitta_state::RevisionDomain::Pipeline);
                ap.insert(pitta_state::RevisionDomain::View);
                (state.display_order.len(), ap)
            })
        });
        return json!({
            "ok": true,
            "cleared": true,
            "query": "",
            "matchedCount": visible,
        });
    }

    let cfg = load_semantic_config();
    let model_dir = semantic_model_dir();
    let plugin_enabled = is_semantic_plugin_enabled();
    if !plugin_enabled || !are_siglip2_models_installed(&model_dir, &cfg) {
        return json!({
            "ok": false,
            "ready": false,
            "query": query,
            "error": "轻量语义检索模型尚未下载就绪",
        });
    }

    let rpc_params = json!({
        "model_dir": clean_display_path(&model_dir),
        "vision_file": cfg.vision_file,
        "text_file": cfg.text_file,
        "tokenizer_file": cfg.tokenizer_file,
        "text": query,
    });
    let rpc_res = match photo_plugin::broker::handle_inference(
        SEMANTIC_BROKER_PLUGIN_ID,
        &model_dir,
        "host.inference.semantic.embed_text",
        rpc_params,
    ) {
        Ok(val) => val,
        Err(err) => {
            return json!({
                "ok": false,
                "ready": true,
                "query": query,
                "error": err,
            });
        }
    };

    let Some(arr) = rpc_res.get("vector").and_then(JsonValue::as_array) else {
        return json!({
            "ok": false,
            "query": query,
            "error": "推理服务未返回有效的文本向量",
        });
    };
    let vec: Vec<f32> = arr
        .iter()
        .filter_map(JsonValue::as_f64)
        .map(|v| v as f32)
        .collect();
    if vec.is_empty() {
        return json!({
            "ok": false,
            "query": query,
            "error": "文本语义向量为空",
        });
    }

    let q_clone = query.clone();
    let dim = vec.len();
    let (matched_count, indexed_siglip2, unindexed_siglip2, can_auto_index) =
        with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
                let dir = state.current_dir.as_deref();
                let mut indexed_siglip2: usize = 0;
                let mut unindexed_siglip2: usize = 0;
                for meta in &state.items {
                    if meta.primary_path.is_empty()
                        || meta.is_empty_source()
                        || meta.is_non_image()
                        || meta.primary_format == "OTHER"
                    {
                        continue;
                    }
                    let rel = pitta_state::state::rel_path_for_capture(dir, &meta.primary_path);
                    let is_indexed = state
                        .photo_embeddings
                        .get(&rel)
                        .is_some_and(is_valid_siglip2_full_frame_embedding);
                    if is_indexed {
                        indexed_siglip2 += 1;
                    } else {
                        unindexed_siglip2 += 1;
                    }
                }
                let can_auto_index =
                    unindexed_siglip2 > 0 && !state.is_extracting_embeddings && !state.is_scanning;

                state.criteria.search_query = q_clone.clone();
                state.semantic_text_query_vec = Some((q_clone.clone(), vec));
                state.recompute_pipeline();

                let mut ap = pitta_state::Applied::domain(pitta_state::RevisionDomain::Pipeline);
                ap.insert(pitta_state::RevisionDomain::View);
                if indexed_siglip2 == 0 && unindexed_siglip2 > 0 {
                    let msg = format!(
                        "正在为当前目录建立语义索引（共 {unindexed_siglip2} 张），索引期间将自动刷新匹配结果…"
                    );
                    state.set_status_message(msg.clone());
                    ap.push_notice(pitta_state::Notice::Status { text: msg.clone() });
                    if can_auto_index {
                        ap.push_notice(pitta_state::Notice::Toast {
                            kind: pitta_state::ToastKind::Info,
                            text: msg,
                            ttl_ms: 4500,
                        });
                    }
                }
                (
                    (
                        state.display_order.len(),
                        indexed_siglip2,
                        unindexed_siglip2,
                        can_auto_index,
                    ),
                    ap,
                )
            })
        });

    if can_auto_index {
        let _ = crate::tasks::start_extract_embeddings_task(true, None);
    }

    json!({
        "ok": true,
        "ready": true,
        "query": query,
        "dim": dim,
        "embedSpace": SIGLIP2_EMBED_SPACE,
        "matchedCount": matched_count,
        "autoIndexingStarted": can_auto_index,
        "indexedPhotos": indexed_siglip2,
        "unindexedPhotos": unindexed_siglip2,
    })
}

fn now_rfc3339_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let hh = rem / 3_600;
    let mm = (rem % 3_600) / 60;
    let ss = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    format!("{year:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

fn is_direct_broker_raster(format: &photo_domain::ImageFormat, path: &Path) -> bool {
    if matches!(
        format,
        photo_domain::ImageFormat::Raw(_)
            | photo_domain::ImageFormat::Heif
            | photo_domain::ImageFormat::Other
    ) {
        return false;
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "tif" | "tiff" | "gif"
    )
}

fn bake_cropped_224_png_b64(
    capture: &photo_domain::Capture,
    bbox: Option<photo_domain::BBox>,
) -> Result<String, String> {
    let img = photo_recognize::resolve_input(photo_recognize::RecognizeInput::Capture(capture))
        .map_err(|(_, msg)| format!("解码预览图像失败: {msg}"))?;
    let (orig_w, orig_h) = (img.width(), img.height());
    let resized = match bbox {
        Some(b) if orig_w > 0 && orig_h > 0 => {
            let x1 = b.x1.clamp(0.0, 1.0);
            let y1 = b.y1.clamp(0.0, 1.0);
            let x2 = b.x2.clamp(0.0, 1.0);
            let y2 = b.y2.clamp(0.0, 1.0);
            let is_full = x1 <= 1e-4 && y1 <= 1e-4 && x2 >= 1.0 - 1e-4 && y2 >= 1.0 - 1e-4;
            if is_full || x2 <= x1 || y2 <= y1 {
                image::imageops::resize(&img.to_rgb8(), 224, 224, image::imageops::FilterType::Triangle)
            } else {
                let cx1 = ((x1 * orig_w as f32).floor() as u32).min(orig_w.saturating_sub(1));
                let cy1 = ((y1 * orig_h as f32).floor() as u32).min(orig_h.saturating_sub(1));
                let cx2 = ((x2 * orig_w as f32).ceil() as u32).max(cx1 + 1).min(orig_w);
                let cy2 = ((y2 * orig_h as f32).ceil() as u32).max(cy1 + 1).min(orig_h);
                let cropped = img.crop_imm(cx1, cy1, (cx2 - cx1).max(1), (cy2 - cy1).max(1)).to_rgb8();
                image::imageops::resize(&cropped, 224, 224, image::imageops::FilterType::Triangle)
            }
        }
        _ => image::imageops::resize(&img.to_rgb8(), 224, 224, image::imageops::FilterType::Triangle),
    };

    let mut png_bytes = Vec::with_capacity(64 * 1024);
    let mut cursor = std::io::Cursor::new(&mut png_bytes);
    image::DynamicImage::ImageRgb8(resized)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("编码 224x224 PNG 失败: {e}"))?;
    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &png_bytes,
    ))
}

/// 通过 `photo-inference-broker` 为单张照片（支持标准光栅文件与 RAW 预览回退）提取 SigLIP 2 全画幅 768 维向量。
///
/// 鸟种识别由专业识别模型落库并走数据库文字检索；SigLIP 2 固定按全画幅（`bbox = None`）提取向量，
/// 以完整保留岸边、水面、芦苇、光线与全局构图等场景语义。
pub(crate) fn extract_siglip2_photo_embedding(
    model_dir: &Path,
    vision_file: &str,
    text_file: &str,
    tokenizer_file: &str,
    capture: &photo_domain::Capture,
    _bbox: Option<photo_domain::BBox>,
) -> Result<photo_domain::PhotoEmbedding, String> {
    let bbox: Option<photo_domain::BBox> = None;
    let primary = capture
        .primary_source()
        .ok_or_else(|| "照片缺少主源文件".to_owned())?;
    let abs_path = crate::state::ensure_absolute_path(primary.path.clone());
    let model_dir_str = clean_display_path(model_dir);
    let bbox_val = bbox
        .map(|b| json!([b.x1, b.y1, b.x2, b.y2]))
        .unwrap_or(JsonValue::Null);

    let rpc_val = if is_direct_broker_raster(&primary.format, &abs_path) {
        let direct_params = json!({
            "model_dir": model_dir_str,
            "vision_file": vision_file,
            "text_file": text_file,
            "tokenizer_file": tokenizer_file,
            "image_path": abs_path.to_string_lossy(),
            "bbox": bbox_val,
        });
        match photo_plugin::broker::handle_inference(
            SEMANTIC_BROKER_PLUGIN_ID,
            model_dir,
            "host.inference.semantic.embed_image",
            direct_params,
        ) {
            Ok(res) => res,
            Err(_) => {
                let png_b64 = bake_cropped_224_png_b64(capture, bbox)?;
                photo_plugin::broker::handle_inference(
                    SEMANTIC_BROKER_PLUGIN_ID,
                    model_dir,
                    "host.inference.semantic.embed_image",
                    json!({
                        "model_dir": model_dir_str,
                        "vision_file": vision_file,
                        "text_file": text_file,
                        "tokenizer_file": tokenizer_file,
                        "image_png_b64": png_b64,
                    }),
                )?
            }
        }
    } else {
        let png_b64 = bake_cropped_224_png_b64(capture, bbox)?;
        photo_plugin::broker::handle_inference(
            SEMANTIC_BROKER_PLUGIN_ID,
            model_dir,
            "host.inference.semantic.embed_image",
            json!({
                "model_dir": model_dir_str,
                "vision_file": vision_file,
                "text_file": text_file,
                "tokenizer_file": tokenizer_file,
                "image_png_b64": png_b64,
            }),
        )?
    };

    let arr = rpc_val
        .get("vector")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "推理服务未返回图像向量".to_owned())?;
    let raw_vec: Vec<f32> = arr
        .iter()
        .filter_map(JsonValue::as_f64)
        .map(|v| v as f32)
        .collect();
    if raw_vec.is_empty() {
        return Err("SigLIP 2 图像特征向量为空".to_owned());
    }
    let unit = photo_domain::l2_normalize_vec(&raw_vec);
    let dim = unit.len() as u32;
    let bif_margin = rpc_val
        .get("bif_margin")
        .and_then(JsonValue::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite());

    Ok(photo_domain::PhotoEmbedding {
        model: SIGLIP2_EMBED_SPACE.to_owned(),
        dim,
        vector: unit,
        full_frame_vector: None,
        bbox,
        bif_margin,
        computed_at: now_rfc3339_utc(),
    })
}

// ============================================================================
// 5. `#[module]` 导出桥（`SemanticVlmApi`）
// ============================================================================

/// 轻量多语语义检索引擎管理与自然语言查询编码桥。
#[module]
pub struct SemanticVlmApi;

#[module]
impl SemanticVlmApi {
    /// 读取轻量语义检索引擎状态、模型就绪态、下载实时进度与当前激活引擎。
    pub fn status() -> JsonValue {
        status_json()
    }

    /// 更新并持久化下载源预设（`modelscope` / `huggingface` / `hf_mirror` / `custom`）、Base URL 与首选引擎配置。
    pub fn configure(request: JsonValue) -> JsonValue {
        configure_json(request)
    }

    /// 异步启动后台模型流式下载（支持可选覆盖配置参数）。
    pub fn start_download(request: Option<JsonValue>) -> JsonValue {
        start_download_json(request)
    }

    /// 取消当前正在进行的模型下载并清理 `.part` 临时文件。
    pub fn cancel_download() -> JsonValue {
        cancel_download_json()
    }

    /// 清理本地已下载的 ONNX 与分词器模型缓存文件（保留 `config.json`）并驱逐推理进程缓存。
    pub fn remove_models() -> JsonValue {
        remove_models_json()
    }

    /// 将自然语言查询通过 SigLIP 2 文本塔编码为语义向量，更新 `State.semantic_text_query_vec` 并重算筛选排序管线。
    pub fn encode_query(request: JsonValue) -> JsonValue {
        encode_query_json(request)
    }

    /// 为当前打开目录建立或强制重建语义向量索引（`{ "force"?: bool }`），返回最新索引状态与任务启动结果。
    pub fn build_index(request: Option<JsonValue>) -> JsonValue {
        build_index_json(request)
    }
}

/// `import.completed` 事件钩子处理器：当 SigLIP 2 插件已启用、模型已就绪且允许导入后自动索引时，
/// 仅对新导入的照片在后台发起全画幅增量向量提取。
pub fn on_import_completed_hook(payload: &JsonValue) -> JsonValue {
    if !is_semantic_plugin_enabled() {
        return json!({
            "pluginId": SEMANTIC_PLUGIN_ID,
            "handled": false,
            "started": false,
            "skippedReason": "plugin_disabled",
        });
    }
    let cfg = load_semantic_config();
    if !cfg.auto_index_on_import {
        return json!({
            "pluginId": SEMANTIC_PLUGIN_ID,
            "handled": false,
            "started": false,
            "skippedReason": "auto_index_disabled",
        });
    }
    if cfg.preferred_provider == "bioclip" {
        return json!({
            "pluginId": SEMANTIC_PLUGIN_ID,
            "handled": false,
            "started": false,
            "skippedReason": "preferred_provider_bioclip",
        });
    }
    let model_dir = semantic_model_dir();
    if DOWNLOAD_TRACKER.downloading.load(Ordering::Acquire)
        || !are_siglip2_models_installed(&model_dir, &cfg)
    {
        return json!({
            "pluginId": SEMANTIC_PLUGIN_ID,
            "handled": false,
            "started": false,
            "skippedReason": "model_not_ready",
        });
    }

    let dest_dir = payload
        .get("destinationDir")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let imported_paths: Vec<PathBuf> = payload
        .get("importedPaths")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();

    let mut res = crate::tasks::start_incremental_siglip2_index_for_paths(dest_dir, imported_paths);
    if let Some(obj) = res.as_object_mut() {
        obj.insert("pluginId".into(), JsonValue::from(SEMANTIC_PLUGIN_ID));
        let started = obj.get("started").and_then(JsonValue::as_bool).unwrap_or(false);
        let ok = obj.get("ok").and_then(JsonValue::as_bool).unwrap_or(false);
        obj.insert("handled".into(), JsonValue::from(ok && started));
    }
    res
}

// ============================================================================
// 6. 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    static TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct ScopedSemanticDir(PathBuf);

    impl ScopedSemanticDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "pitta_sem_vlm_unit_{tag}_{}_{nanos}",
                std::process::id()
            ));
            let _ = fs::create_dir_all(&dir);
            *TEST_DIR_OVERRIDE.lock() = Some(dir.clone());
            DOWNLOAD_TRACKER.downloading.store(false, Ordering::Release);
            DOWNLOAD_TRACKER.downloaded_bytes.store(0, Ordering::Release);
            DOWNLOAD_TRACKER.total_bytes.store(0, Ordering::Release);
            *DOWNLOAD_TRACKER.current_file.lock() = None;
            *DOWNLOAD_TRACKER.last_error.lock() = None;
            Self(dir)
        }
    }

    impl Drop for ScopedSemanticDir {
        fn drop(&mut self) {
            *TEST_DIR_OVERRIDE.lock() = None;
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_semantic_vlm_presets_configure_persistence_and_path_validation() {
        let _lock = TEST_SERIAL.lock();
        let _scope = ScopedSemanticDir::new("config_presets");

        // 1. 默认状态：魔搭 ModelScope 源，未下载
        let st0 = SemanticVlmApi::status();
        assert_eq!(st0["ok"], true);
        assert_eq!(st0["sourcePreset"], "modelscope");
        assert_eq!(st0["baseUrl"], PRESET_MODELSCOPE_URL);
        assert_eq!(st0["visionFile"], DEFAULT_VISION_FILE);
        assert_eq!(st0["textFile"], DEFAULT_TEXT_FILE);
        assert_eq!(st0["tokenizerFile"], DEFAULT_TOKENIZER_FILE);
        assert_eq!(st0["preferredProvider"], "auto");
        assert_eq!(st0["embedSpace"], SIGLIP2_EMBED_SPACE);
        assert_eq!(st0["dim"], 768);
        assert_eq!(st0["installed"], false);
        assert_eq!(st0["ready"], false);

        // 2. 切换至 HuggingFace（即便 UI 附带旧 baseUrl 也能自动切换）
        let st_hf = SemanticVlmApi::configure(json!({
            "sourcePreset": "huggingface",
            "baseUrl": PRESET_MODELSCOPE_URL,
            "preferredProvider": "siglip2",
        }));
        assert_eq!(st_hf["sourcePreset"], "huggingface");
        assert_eq!(st_hf["baseUrl"], PRESET_HUGGINGFACE_URL);
        assert_eq!(st_hf["preferredProvider"], "siglip2");

        // 3. 切换至 HF 镜像（传 JSON 字符串兼容）
        let st_mir = SemanticVlmApi::configure(JsonValue::String(
            json!({ "sourcePreset": "hf_mirror" }).to_string(),
        ));
        assert_eq!(st_mir["sourcePreset"], "hf_mirror");
        assert_eq!(st_mir["baseUrl"], PRESET_HF_MIRROR_URL);

        // 4. 手动修改非预设 URL -> 自动归为 custom 并落盘持久化
        let st_custom = SemanticVlmApi::configure(json!({
            "baseUrl": "https://mirror.internal.example/siglip2/",
        }));
        assert_eq!(st_custom["sourcePreset"], "custom");
        assert_eq!(st_custom["baseUrl"], "https://mirror.internal.example/siglip2");
        let reloaded = load_semantic_config();
        assert_eq!(reloaded.source_preset, "custom");
        assert_eq!(reloaded.base_url, "https://mirror.internal.example/siglip2");

        // 5. 拒绝 `..` 路径穿越
        let bad = SemanticVlmApi::configure(json!({
            "visionFile": "../escape.onnx",
        }));
        assert_eq!(bad["ok"], false);

        // 6. 空查询安全清空，未下载时非空查询优雅提示
        let clear_res = SemanticVlmApi::encode_query(json!({ "query": "   " }));
        assert_eq!(clear_res["ok"], true);
        assert_eq!(clear_res["cleared"], true);

        let not_ready_res = SemanticVlmApi::encode_query(json!({ "query": "海边飞版水鸟" }));
        assert_eq!(not_ready_res["ok"], false);
        assert_eq!(not_ready_res["ready"], false);
    }

    #[test]
    fn test_streaming_download_atomic_rename_and_remove_models() {
        let _lock = TEST_SERIAL.lock();
        let _scope = ScopedSemanticDir::new("download_lifecycle");

        // 启动本地极简 HTTP 服务，模拟真实分块下载 tokenizer.json + vision + text ONNX
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let tok_body = br#"{"model":{"type":"BPE","vocab":{"<pad>":0,"<eos>":1,"<unk>":3},"merges":[]}}"#.to_vec();
        let mut fake_onnx = vec![0x08, 0x07, 0x12, 0x04];
        fake_onnx.resize(2048, 0x01);

        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut req_buf = [0u8; 1024];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req_line = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req_line.lines().next().unwrap_or("");
                if first_line.contains("preprocessor_config.json") {
                    let resp = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp);
                } else if first_line.contains("tokenizer.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        tok_body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&tok_body);
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        fake_onnx.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&fake_onnx);
                }
            }
        });

        let base_url = format!("http://127.0.0.1:{port}");
        let start_st = SemanticVlmApi::start_download(Some(json!({
            "sourcePreset": "custom",
            "baseUrl": base_url,
        })));
        assert_eq!(start_st["ok"], true);

        for _ in 0..100 {
            if !SemanticVlmApi::status()["downloading"]
                .as_bool()
                .unwrap_or(false)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = server.join();

        let ready_st = SemanticVlmApi::status();
        assert_eq!(ready_st["error"], JsonValue::Null, "download err: {ready_st}");
        assert_eq!(ready_st["installed"], true);
        assert_eq!(ready_st["ready"], true);
        assert_eq!(ready_st["activeProvider"], "siglip2");
        assert_eq!(ready_st["progressPct"], 100.0);

        // 清理模型缓存：删除 models/ 内文件但保留 config.json
        let removed_st = SemanticVlmApi::remove_models();
        assert_eq!(removed_st["installed"], false);
        assert_eq!(removed_st["ready"], false);
        assert_eq!(removed_st["sourcePreset"], "custom");
        assert!(semantic_config_path().is_file());
    }

    #[test]
    fn test_extract_embeddings_without_model_emits_clear_siglip2_download_guidance() {
        let _lock = TEST_SERIAL.lock();
        let _scope = ScopedSemanticDir::new("missing_model_toast");

        with_store(|store| {
            store.apply(|state| {
                let mut item = photo_domain::CaptureMeta::default();
                item.base_name = "egret_01".into();
                item.primary_path = "/tmp/egret_01.jpg".into();
                item.primary_format = "JPEG".into();
                state.current_dir = Some(PathBuf::from("/tmp"));
                state.items = vec![item];
                state.photo_embeddings.clear();
                state.plugin_capabilities = Default::default();
                ((), pitta_state::Applied::none())
            });
        });

        let res = crate::tasks::start_extract_embeddings_task(true, None);
        assert_eq!(res["ok"], false);
        let err_msg = res["error"].as_str().unwrap_or("");
        assert!(
            err_msg.contains("尚未下载轻量语义检索模型"),
            "unexpected error msg: {err_msg}"
        );

        with_store(|store| {
            store.apply(|state| {
                state.items.clear();
                state.photo_embeddings.clear();
                ((), pitta_state::Applied::none())
            });
        });
    }

    #[test]
    fn test_status_json_counts_total_indexed_and_unindexed_photos() {
        let _lock = TEST_SERIAL.lock();
        let _scope = ScopedSemanticDir::new("index_counts");

        with_store(|store| {
            store.apply(|state| {
                state.current_dir = Some(PathBuf::from("/tmp/pitta_sem_idx"));
                state.is_extracting_embeddings = false;
                state.embed_extract_done = 0;
                state.embed_extract_total = 0;

                let mut img1 = photo_domain::CaptureMeta::default();
                img1.base_name = "plover_01".into();
                img1.primary_path = "/tmp/pitta_sem_idx/plover_01.jpg".into();
                img1.primary_format = "JPEG".into();

                let mut img2 = photo_domain::CaptureMeta::default();
                img2.base_name = "egret_02".into();
                img2.primary_path = "/tmp/pitta_sem_idx/egret_02.nef".into();
                img2.primary_format = "RAW".into();

                let mut img3 = photo_domain::CaptureMeta::default();
                img3.base_name = "heron_03".into();
                img3.primary_path = "/tmp/pitta_sem_idx/heron_03.png".into();
                img3.primary_format = "PNG".into();

                let mut video = photo_domain::CaptureMeta::default();
                video.base_name = "clip_04".into();
                video.primary_path = "/tmp/pitta_sem_idx/clip_04.mp4".into();
                video.primary_format = "OTHER".into();

                let mut empty_item = photo_domain::CaptureMeta::default();
                empty_item.base_name = "zero_byte_05".into();
                empty_item.primary_path = "/tmp/pitta_sem_idx/zero_byte_05.jpg".into();
                empty_item.primary_format = "JPEG".into();
                empty_item.file_size = Some(0);

                state.items = vec![img1, img2, img3, video, empty_item];
                state.photo_embeddings.clear();
                ((), pitta_state::Applied::none())
            });
        });

        let st_empty = status_json();
        assert_eq!(st_empty["totalPhotos"], 3);
        assert_eq!(st_empty["indexedPhotos"], 0);
        assert_eq!(st_empty["unindexedPhotos"], 3);
        assert_eq!(st_empty["indexing"], false);
        assert_eq!(st_empty["indexDone"], 0);
        assert_eq!(st_empty["indexTotal"], 0);

        with_store(|store| {
            store.apply(|state| {
                // plover_01.jpg: 有效 SigLIP 2 嵌入
                state.photo_embeddings.insert(
                    "plover_01.jpg".into(),
                    photo_domain::PhotoEmbedding {
                        model: SIGLIP2_EMBED_SPACE.to_owned(),
                        dim: 768,
                        vector: vec![1.0; 768],
                        full_frame_vector: None,
                        bbox: None,
                        bif_margin: Some(0.05),
                        computed_at: "2026-12-27T00:00:00Z".into(),
                    },
                );
                // egret_02.nef: 旧 BioCLIP 空间嵌入（不计入当前 SigLIP 2 空间 indexedPhotos）
                state.photo_embeddings.insert(
                    "egret_02.nef".into(),
                    photo_domain::PhotoEmbedding {
                        model: photo_domain::BIOCLIP_25_MODEL_ID.to_owned(),
                        dim: 768,
                        vector: vec![0.5; 768],
                        full_frame_vector: None,
                        bbox: None,
                        bif_margin: None,
                        computed_at: "2026-12-27T00:00:00Z".into(),
                    },
                );
                // heron_03.png: 空向量无效条目
                state.photo_embeddings.insert(
                    "heron_03.png".into(),
                    photo_domain::PhotoEmbedding {
                        model: SIGLIP2_EMBED_SPACE.to_owned(),
                        dim: 0,
                        vector: Vec::new(),
                        full_frame_vector: None,
                        bbox: None,
                        bif_margin: None,
                        computed_at: "2026-12-27T00:00:00Z".into(),
                    },
                );
                state.is_extracting_embeddings = true;
                state.embed_extract_done = 1;
                state.embed_extract_total = 2;
                ((), pitta_state::Applied::none())
            });
        });

        let st_partial = status_json();
        assert_eq!(st_partial["totalPhotos"], 3);
        assert_eq!(st_partial["indexedPhotos"], 1);
        assert_eq!(st_partial["unindexedPhotos"], 2);
        assert_eq!(st_partial["cachedEmbeddings"], 3);
        assert_eq!(st_partial["indexing"], true);
        assert_eq!(st_partial["indexDone"], 1);
        assert_eq!(st_partial["indexTotal"], 2);

        // 验证 build_index 合并最新 status 字段与启动结果：索引进行中幂等返回 ok=true, started=false
        let build_while_busy = SemanticVlmApi::build_index(Some(json!({ "force": false })));
        assert_eq!(build_while_busy["ok"], true);
        assert_eq!(build_while_busy["started"], false);
        assert_eq!(build_while_busy["totalPhotos"], 3);
        assert_eq!(build_while_busy["indexedPhotos"], 1);
        assert_eq!(build_while_busy["unindexedPhotos"], 2);

        with_store(|store| {
            store.apply(|state| {
                state.items.clear();
                state.photo_embeddings.clear();
                state.is_extracting_embeddings = false;
                state.embed_extract_done = 0;
                state.embed_extract_total = 0;
                ((), pitta_state::Applied::none())
            });
        });
    }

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

    fn tensor_value_info(name: &str, elem_type: u64, dims: &[i64]) -> Vec<u8> {
        let mut shape = Vec::new();
        for &d in dims {
            let mut dim_proto = Vec::new();
            push_varint_field(1, d as u64, &mut dim_proto);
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

    fn wrap_padded_onnx(graph: &[u8]) -> Vec<u8> {
        let mut model = Vec::new();
        push_varint_field(1, 8, &mut model);
        // 填充 producer_name 使合成 ONNX 体积 > 1024 字节，以通过真实魔数/体积校验
        let pad_producer = "pitta-siglip2-e2e-test-".to_owned() + &"x".repeat(1100);
        push_str_field(2, &pad_producer, &mut model);
        push_bytes_field(7, graph, &mut model);
        let mut opset = Vec::new();
        push_varint_field(2, 13, &mut opset);
        push_bytes_field(8, &opset, &mut model);
        model
    }

    #[test]
    fn test_encode_query_and_extract_embedding_via_real_broker_process_when_built() {
        let _lock = TEST_SERIAL.lock();
        let scope = ScopedSemanticDir::new("broker_ipc_e2e");

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let broker_bin = manifest_dir
            .join("../../../target/debug/photo-inference-broker")
            .canonicalize();
        let Ok(broker_bin) = broker_bin else {
            return;
        };
        photo_plugin::broker::set_broker_binary(broker_bin);

        let model_dir = scope.0.join("models");
        let onnx_dir = model_dir.join("onnx");
        fs::create_dir_all(&onnx_dir).unwrap();

        // 1. 写入 >1024B 的真实可推理微型视觉 ONNX (pixel_values [1,3,4,4] -> pooler_output [1,48])
        let mut shape_init = Vec::new();
        push_varint_field(1, 2, &mut shape_init);
        push_varint_field(2, 7, &mut shape_init);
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
        push_str_field(2, "tiny_vis", &mut v_graph);
        push_bytes_field(5, &shape_init, &mut v_graph);
        push_bytes_field(11, &tensor_value_info("pixel_values", 1, &[1, 3, 4, 4]), &mut v_graph);
        push_bytes_field(12, &tensor_value_info("pooler_output", 1, &[1, 48]), &mut v_graph);
        fs::write(onnx_dir.join("vision_model_int8.onnx"), wrap_padded_onnx(&v_graph)).unwrap();

        // 2. 写入 >1024B 的真实可推理微型文本 ONNX (input_ids [1,48] -> Cast -> pooler_output [1,48])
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
        push_str_field(2, "tiny_txt", &mut t_graph);
        push_bytes_field(11, &tensor_value_info("input_ids", 7, &[1, 48]), &mut t_graph);
        push_bytes_field(12, &tensor_value_info("pooler_output", 1, &[1, 48]), &mut t_graph);
        fs::write(onnx_dir.join("text_model_int8.onnx"), wrap_padded_onnx(&t_graph)).unwrap();

        // 3. 写入 tokenizer.json
        fs::write(
            model_dir.join("tokenizer.json"),
            json!({
                "normalizer": { "type": "Replace", "pattern": { "String": " " }, "content": "▁" },
                "padding": { "strategy": { "Fixed": 48 }, "pad_id": 0 },
                "model": {
                    "type": "BPE",
                    "unk_token": "<unk>",
                    "vocab": { "<pad>": 0, "<eos>": 1, "<unk>": 3, "▁": 4, "海": 10, "边": 11, "海边": 12 },
                    "merges": [["海", "边"]]
                }
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(SemanticVlmApi::status()["ready"], true);

        with_store(|store| {
            store.apply(|state| {
                state.items.clear();
                state.photo_embeddings.clear();
                state.is_extracting_embeddings = false;
                state.is_scanning = false;
                ((), pitta_state::Applied::none())
            });
        });

        // 4. 验证 SemanticVlmApi::encode_query 通过 photo_plugin::broker::handle_inference 跨进程编码文本并写回 State
        let enc_res = SemanticVlmApi::encode_query(json!({ "query": "海边" }));
        assert_eq!(enc_res["ok"], true, "encode_query failed: {enc_res}");
        assert_eq!(enc_res["dim"], 48);
        assert_eq!(enc_res["embedSpace"], SIGLIP2_EMBED_SPACE);
        assert_eq!(enc_res["indexedPhotos"], 0);
        assert_eq!(enc_res["unindexedPhotos"], 0);
        assert_eq!(enc_res["autoIndexingStarted"], false);

        let stored_len = with_store(|store| {
            store.read(|s| {
                s.semantic_text_query_vec
                    .as_ref()
                    .filter(|(q, _)| q == "海边")
                    .map(|(_, v)| v.len())
            })
        });
        assert_eq!(stored_len, Some(48));

        // 5. 验证 extract_siglip2_photo_embedding 跨进程图像嵌入提取
        let img_path = scope.0.join("seaside_bird.png");
        let rgb = image::RgbImage::from_pixel(16, 16, image::Rgb([30, 140, 220]));
        image::DynamicImage::ImageRgb8(rgb)
            .save_with_format(&img_path, image::ImageFormat::Png)
            .unwrap();
        let cap = photo_domain::Capture {
            base_name: "seaside_bird".into(),
            source_files: vec![photo_domain::SourceFile {
                path: img_path,
                format: photo_domain::ImageFormat::Png,
                file_size: Some(256),
            }],
            primary_index: 0,
        };
        let emb = extract_siglip2_photo_embedding(
            &model_dir,
            DEFAULT_VISION_FILE,
            DEFAULT_TEXT_FILE,
            DEFAULT_TOKENIZER_FILE,
            &cap,
            None,
        )
        .expect("extract siglip2 image embedding via broker");
        assert_eq!(emb.model, SIGLIP2_EMBED_SPACE);
        assert_eq!(emb.dim, 48);
        assert!(emb.is_valid());
        assert!(emb.bbox.is_none(), "SigLIP 2 embedding must always be full-frame (bbox=None)");
        assert!(emb.bif_margin.is_some());

        // 6. 验证 import.completed 事件钩子：默认开启自动索引，关闭后跳过；旧裁切缓存不计为有效全图索引
        let legacy_cropped = photo_domain::PhotoEmbedding {
            bbox: Some(photo_domain::BBox::new(0.4, 0.4, 0.5, 0.5)),
            ..emb.clone()
        };
        assert!(is_valid_siglip2_full_frame_embedding(&emb));
        assert!(!is_valid_siglip2_full_frame_embedding(&legacy_cropped));

        let hooks = crate::plugins::registered_event_hooks_json();
        assert!(
            hooks["hooks"].as_array().is_some_and(|arr| arr.iter().any(|h| {
                h["pluginId"] == SEMANTIC_PLUGIN_ID
                    && h["event"] == crate::plugins::EVENT_IMPORT_COMPLETED
            })),
            "semantic-vlm must subscribe to import.completed hook"
        );

        let st_off = SemanticVlmApi::configure(json!({ "autoIndexOnImport": false }));
        assert_eq!(st_off["autoIndexOnImport"], false);
        let skipped = crate::plugins::dispatch_import_completed(
            &crate::plugins::ImportCompletedPayload {
                source: "import_folder".into(),
                destination_dir: scope.0.to_string_lossy().into_owned(),
                imported_paths: vec![],
                imported_count: 0,
            },
        );
        assert_eq!(skipped["results"][0]["skippedReason"], "auto_index_disabled");

        let st_on = SemanticVlmApi::configure(json!({ "autoIndexOnImport": true }));
        assert_eq!(st_on["autoIndexOnImport"], true);

        // 7. 验证 import.completed 钩子端到端增量索引新导入文件到目标目录 .pt/data.db（全画幅）
        let import_dir = scope.0.join("imported_batch");
        fs::create_dir_all(&import_dir).unwrap();
        let new_img = import_dir.join("shore_egret.png");
        let rgb2 = image::RgbImage::from_pixel(16, 16, image::Rgb([80, 160, 210]));
        image::DynamicImage::ImageRgb8(rgb2)
            .save_with_format(&new_img, image::ImageFormat::Png)
            .unwrap();

        let hook_res = crate::plugins::dispatch_import_completed(
            &crate::plugins::ImportCompletedPayload {
                source: "import_folder".into(),
                destination_dir: import_dir.to_string_lossy().into_owned(),
                imported_paths: vec![new_img.to_string_lossy().into_owned()],
                imported_count: 1,
            },
        );
        assert_eq!(hook_res["ok"], true);
        assert_eq!(hook_res["handledCount"], 1, "hook_res={hook_res}");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut persisted_emb = None;
        while std::time::Instant::now() < deadline {
            crate::tasks::TaskApi::drain_commits();
            if let Ok(db) = photo_engine::folder_db::FolderDb::open_in_dir(&import_dir)
                && let Ok(Some(found)) = db.get_embedding("shore_egret.png")
            {
                persisted_emb = Some(found);
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let persisted = persisted_emb.expect("import.completed hook must persist full-frame embedding");
        assert!(is_valid_siglip2_full_frame_embedding(&persisted));
        assert_eq!(persisted.dim, 48);

        photo_plugin::broker::shutdown_broker();
    }
}
