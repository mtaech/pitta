//! 观鸟计算摄影与 SCUNet 神经网络双引擎降噪工作台桥（`DenoiseStudioApi` 模块）。
//!
//! 提供：
//! - 每张照片非破坏降噪配方 `DenoiseRecipe`（可写目录持久化至 `<photo_dir>/.pt/denoise_recipes.json`，只读介质自动内存回退，支持跨照片复制/粘贴）；
//! - 观鸟专用多尺度计算摄影管线 `denoise_birding_rgb`（YCbCr 平面分离、亮度引导双级 a-trous 彩噪抑制、
//!   基于检测主体 `bbox` + 鸟头上三分之一 + `focusPoint` 的平滑羽化保护蒙版、羽丝梯度自适应双边滤波、
//!   散景背景二次柔化、SCUNet 神经网络残差融合与鸟体内部眼神微锐化，多线程行级并行）；
//! - 1:1 / 2:1 实时鸟眼与羽丝分屏放大镜 `renderLoupe`（单图解码缓存，`< 25 ms` 输出 `beforeDataUri` / `afterDataUri` / `splitDataUri`）；
//! - 2560px 主画布预览合成与 `< 15 ms` 零重算分屏卷帘 `applyPreview` / `setCompare` / `clearPreview`；
//! - 95 质量无损另存副本 `{stem}_denoised.jpg`（`saveCopy`）；
//! - SCUNet PSNR / GAN 模型按需流式下载管理（默认 `hf_mirror` 国内直连镜像，64KB 分块 + `.part` 原子落盘 + 随时取消）。

use std::collections::HashMap;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use nsh_core::JsonValue;
use nsh_core::prelude::*;
use parking_lot::Mutex;
use photo_domain::{AdjustParams, BBox, CaptureMeta, CropParams, FocusPoint, FocusShape, ImageFormat};
use pitta_imaging::RgbaFrame;
use pitta_state::{Applied, Notice, RevisionDomain, State, ToastKind};
use pitta_tasks::{TaskContext as _, TaskKey, TaskState};
use serde_json::json;

use crate::clipboard::strip_windows_verbatim_prefix;
use crate::geotag_records::parse_json_param;
use crate::preview::{bump_denoise_frame_revision, denoise_frame_revision};
use crate::state::{current_wake_hub, with_store};
use crate::tasks::with_service;

/// 内置降噪工作台旧清单 / 推理服务归属 ID。
pub const DENOISE_LEGACY_ID: &str = "pitta.bundled.denoise-studio";

pub const PRESET_HF_MIRROR_URL: &str =
    "https://hf-mirror.com/Heliosoph/scunet-onnx/resolve/main";
pub const PRESET_HUGGINGFACE_URL: &str =
    "https://huggingface.co/Heliosoph/scunet-onnx/resolve/main";

pub const SCUNET_PSNR_ONNX_FILE: &str = "scunet_color_real_psnr.onnx";
pub const SCUNET_PSNR_DATA_FILE: &str = "scunet_color_real_psnr.onnx.data";
pub const SCUNET_GAN_ONNX_FILE: &str = "scunet_color_real_gan.onnx";
pub const SCUNET_GAN_DATA_FILE: &str = "scunet_color_real_gan.onnx.data";

const EST_SCUNET_ONNX_BYTES: u64 = 196_000;
const EST_SCUNET_DATA_BYTES: u64 = 75_300_000;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const PREVIEW_DENOISE_MAX_EDGE: u32 = 2560;
const LOUPE_OUT_W: u32 = 240;
const LOUPE_OUT_H: u32 = 152;
const MIN_PIXELS_FOR_PAR_THREADS: usize = 96_000;

// ============================================================================
// 1. 目录隔离、模型源配置与就绪检查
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

/// 解析 `pitta.bundled.denoise-studio` 数据根目录（内含 `config.json` 与 `models/`）。
pub fn denoise_data_root() -> PathBuf {
    if let Some(ov) = TEST_DIR_OVERRIDE.lock().clone() {
        return ov;
    }
    if let Some(env_dir) = std::env::var_os("PITTA_DENOISE_STUDIO_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(env_dir);
    }
    if is_test_runtime() {
        return std::env::temp_dir().join(format!(
            "pitta-denoise-studio-test-{}",
            std::process::id()
        ));
    }
    let cfg_root = photo_config::config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("pitta-config"));
    cfg_root.join("plugin-data").join(DENOISE_LEGACY_ID)
}

pub fn denoise_model_dir() -> PathBuf {
    denoise_data_root().join("models")
}

fn denoise_config_path() -> PathBuf {
    denoise_data_root().join("config.json")
}

fn clean_display_path(path: &Path) -> String {
    strip_windows_verbatim_prefix(path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub fn preset_base_url(preset: &str) -> Option<&'static str> {
    match preset {
        "hf_mirror" => Some(PRESET_HF_MIRROR_URL),
        "huggingface" => Some(PRESET_HUGGINGFACE_URL),
        _ => None,
    }
}

fn normalize_source_preset(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "hf_mirror" | "hf-mirror" | "hfmirror" | "mirror" => "hf_mirror",
        "huggingface" | "hf" => "huggingface",
        "custom" => "custom",
        _ => "hf_mirror",
    }
}

fn sanitize_rel_file(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().replace('\\', "/");
    let trimmed = trimmed.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("模型文件名不能为空".to_owned());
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
pub struct DenoiseModelConfig {
    pub source_preset: String,
    pub base_url: String,
}

impl Default for DenoiseModelConfig {
    fn default() -> Self {
        Self {
            source_preset: "hf_mirror".to_owned(),
            base_url: PRESET_HF_MIRROR_URL.to_owned(),
        }
    }
}

impl DenoiseModelConfig {
    pub fn to_json_value(&self) -> JsonValue {
        json!({
            "sourcePreset": self.source_preset,
            "baseUrl": self.base_url,
        })
    }

    pub fn from_json_value(val: &JsonValue) -> Self {
        let mut cfg = Self::default();
        if let Some(p) = val.get("sourcePreset").and_then(JsonValue::as_str) {
            cfg.source_preset = normalize_source_preset(p).to_owned();
            if let Some(url) = preset_base_url(&cfg.source_preset) {
                cfg.base_url = url.to_owned();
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
        cfg
    }

    pub fn apply_patch(&mut self, patch: &JsonValue) -> Result<(), String> {
        let prev_preset = self.source_preset.clone();
        let prev_base_url = self.base_url.clone();

        let requested_preset = patch
            .get("sourcePreset")
            .and_then(JsonValue::as_str)
            .map(normalize_source_preset);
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
                    self.source_preset = new_preset.to_owned();
                    if let Some(preset_url) = preset_base_url(new_preset) {
                        self.base_url = preset_url.to_owned();
                    }
                } else if let Some(preset_url) = preset_base_url(new_preset) {
                    if url.is_empty() || url == preset_url {
                        self.source_preset = new_preset.to_owned();
                        self.base_url = preset_url.to_owned();
                    } else {
                        self.source_preset = "custom".to_owned();
                        self.base_url = url;
                    }
                }
            }
            (None, Some(url)) if !url.is_empty() => {
                if url == PRESET_HF_MIRROR_URL {
                    self.source_preset = "hf_mirror".to_owned();
                } else if url == PRESET_HUGGINGFACE_URL {
                    self.source_preset = "huggingface".to_owned();
                } else {
                    self.source_preset = "custom".to_owned();
                }
                self.base_url = url;
            }
            _ => {}
        }

        let base = self.base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://")) {
            return Err(format!("模型 Base URL 须以 http:// 或 https:// 开头: {base}"));
        }
        Ok(())
    }

    pub fn resolve_download_url(&self, rel_file: &str) -> Result<String, String> {
        let base = self.base_url.trim().trim_end_matches('/');
        if !(base.starts_with("https://") || base.starts_with("http://")) {
            return Err(format!("模型 Base URL 须以 http:// 或 https:// 开头: {base}"));
        }
        let clean_rel = sanitize_rel_file(rel_file)?;
        Ok(format!("{base}/{clean_rel}"))
    }
}

pub fn load_model_config() -> DenoiseModelConfig {
    let path = denoise_config_path();
    let Ok(bytes) = fs::read(&path) else {
        return DenoiseModelConfig::default();
    };
    let Ok(val) = serde_json::from_slice::<JsonValue>(&bytes) else {
        return DenoiseModelConfig::default();
    };
    DenoiseModelConfig::from_json_value(&val)
}

pub fn save_model_config(cfg: &DenoiseModelConfig) -> Result<(), String> {
    let root = denoise_data_root();
    fs::create_dir_all(&root).map_err(|e| format!("创建降噪配置目录失败: {e}"))?;
    let cfg_path = root.join("config.json");
    let tmp_path = root.join("config.json.tmp");
    let serialized = serde_json::to_vec_pretty(&cfg.to_json_value())
        .map_err(|e| format!("序列化降噪配置失败: {e}"))?;
    fs::write(&tmp_path, serialized).map_err(|e| format!("写入降噪配置失败: {e}"))?;
    fs::rename(&tmp_path, &cfg_path).map_err(|e| format!("保存降噪配置失败: {e}"))?;
    Ok(())
}

fn validate_binary_model_file(path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|_| format!("缺少模型文件: {}", path.display()))?;
    if !meta.is_file() || meta.len() < min_bytes {
        return Err(format!(
            "模型文件过小或无效（实际 {} 字节）: {}",
            meta.len(),
            path.display()
        ));
    }
    let mut f = File::open(path).map_err(|e| format!("打开模型文件失败: {e}"))?;
    let mut head = [0u8; 64];
    let n = f.read(&mut head).map_err(|e| format!("读取模型文件头失败: {e}"))?;
    let first_non_ws = head[..n]
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace());
    if matches!(first_non_ws, Some(b'<' | b'{')) {
        return Err(format!("下载内容不是有效二进制模型文件: {}", path.display()));
    }
    Ok(())
}

pub fn is_scunet_variant_installed(model_dir: &Path, variant: &str) -> bool {
    let (onnx_name, data_name) = match variant {
        "gan" => (SCUNET_GAN_ONNX_FILE, SCUNET_GAN_DATA_FILE),
        _ => (SCUNET_PSNR_ONNX_FILE, SCUNET_PSNR_DATA_FILE),
    };
    let onnx_path = model_dir.join(onnx_name);
    let data_path = model_dir.join(data_name);
    if validate_binary_model_file(&onnx_path, 32).is_err() {
        return false;
    }
    let onnx_len = fs::metadata(&onnx_path).map(|m| m.len()).unwrap_or(0);
    if onnx_len > 4 * 1024 * 1024 {
        return true;
    }
    validate_binary_model_file(&data_path, 16).is_ok()
}

// ============================================================================
// 2. DenoiseRecipe 数据结构、预设、剪贴板与非破坏持久化
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct DenoiseRecipe {
    pub engine: String,
    pub preset: String,
    pub luminance: f32,
    pub feather_detail: f32,
    pub chroma: f32,
    pub subject_mask: f32,
    pub background_smooth: f32,
    pub micro_sharpen: f32,
    pub compare_mode: String,
    pub split_ratio: f32,
}

impl Default for DenoiseRecipe {
    fn default() -> Self {
        Self {
            engine: "optical".to_owned(),
            preset: "balanced".to_owned(),
            luminance: 55.0,
            feather_detail: 72.0,
            chroma: 68.0,
            subject_mask: 75.0,
            background_smooth: 40.0,
            micro_sharpen: 25.0,
            compare_mode: "split".to_owned(),
            split_ratio: 0.50,
        }
    }
}

fn normalize_engine(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "scunet_psnr" | "psnr" | "deepprime" => "scunet_psnr",
        "scunet_gan" | "gan" | "deepprime_xd" => "scunet_gan",
        _ => "optical",
    }
}

fn normalize_preset_name(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "balanced" => "balanced",
        "forest_high_iso" | "forest" => "forest_high_iso",
        "bif_fast" | "bif" => "bif_fast",
        "waterfowl" => "waterfowl",
        "extreme_night" | "night" => "extreme_night",
        _ => "custom",
    }
}

fn normalize_compare_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "after" | "denoised" => "after",
        "before" | "original" => "before",
        _ => "split",
    }
}

fn clamp_pct(v: f32) -> f32 {
    if v.is_finite() {
        (v.clamp(0.0, 100.0) * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn clamp_split_ratio(v: f32) -> f32 {
    if v.is_finite() {
        (v.clamp(0.05, 0.95) * 1000.0).round() / 1000.0
    } else {
        0.50
    }
}

impl DenoiseRecipe {
    pub fn default_for_env(psnr_ready: bool) -> Self {
        let mut r = Self::default();
        if psnr_ready {
            r.engine = "scunet_psnr".to_owned();
        }
        r
    }

    pub fn sanitized(mut self) -> Self {
        self.engine = normalize_engine(&self.engine).to_owned();
        self.preset = normalize_preset_name(&self.preset).to_owned();
        self.luminance = clamp_pct(self.luminance);
        self.feather_detail = clamp_pct(self.feather_detail);
        self.chroma = clamp_pct(self.chroma);
        self.subject_mask = clamp_pct(self.subject_mask);
        self.background_smooth = clamp_pct(self.background_smooth);
        self.micro_sharpen = clamp_pct(self.micro_sharpen);
        self.compare_mode = normalize_compare_mode(&self.compare_mode).to_owned();
        self.split_ratio = clamp_split_ratio(self.split_ratio);
        self
    }

    pub fn apply_scene_preset(&mut self, preset_name: &str) {
        match preset_name {
            "balanced" => {
                self.preset = "balanced".to_owned();
                self.luminance = 55.0;
                self.feather_detail = 72.0;
                self.chroma = 68.0;
                self.subject_mask = 75.0;
                self.background_smooth = 40.0;
                self.micro_sharpen = 25.0;
            }
            "forest_high_iso" => {
                self.preset = "forest_high_iso".to_owned();
                self.luminance = 74.0;
                self.feather_detail = 78.0;
                self.chroma = 84.0;
                self.subject_mask = 82.0;
                self.background_smooth = 62.0;
                self.micro_sharpen = 30.0;
            }
            "bif_fast" => {
                self.preset = "bif_fast".to_owned();
                self.luminance = 62.0;
                self.feather_detail = 82.0;
                self.chroma = 72.0;
                self.subject_mask = 85.0;
                self.background_smooth = 68.0;
                self.micro_sharpen = 36.0;
            }
            "waterfowl" => {
                self.preset = "waterfowl".to_owned();
                self.luminance = 50.0;
                self.feather_detail = 78.0;
                self.chroma = 66.0;
                self.subject_mask = 74.0;
                self.background_smooth = 56.0;
                self.micro_sharpen = 24.0;
            }
            "extreme_night" => {
                self.preset = "extreme_night".to_owned();
                self.luminance = 88.0;
                self.feather_detail = 68.0;
                self.chroma = 94.0;
                self.subject_mask = 80.0;
                self.background_smooth = 78.0;
                self.micro_sharpen = 22.0;
            }
            _ => {
                self.preset = "custom".to_owned();
            }
        }
    }

    pub fn apply_iso_auto(&mut self, iso: u32) {
        if iso <= 800 {
            self.preset = "waterfowl".to_owned();
            self.luminance = 34.0;
            self.feather_detail = 84.0;
            self.chroma = 48.0;
            self.subject_mask = 70.0;
            self.background_smooth = 28.0;
            self.micro_sharpen = 28.0;
        } else if iso <= 2500 {
            self.preset = "balanced".to_owned();
            self.luminance = 52.0;
            self.feather_detail = 78.0;
            self.chroma = 64.0;
            self.subject_mask = 75.0;
            self.background_smooth = 40.0;
            self.micro_sharpen = 26.0;
        } else if iso <= 6400 {
            self.preset = "forest_high_iso".to_owned();
            self.luminance = 70.0;
            self.feather_detail = 76.0;
            self.chroma = 82.0;
            self.subject_mask = 80.0;
            self.background_smooth = 58.0;
            self.micro_sharpen = 28.0;
        } else if iso <= 16000 {
            self.preset = "forest_high_iso".to_owned();
            self.luminance = 82.0;
            self.feather_detail = 72.0;
            self.chroma = 89.0;
            self.subject_mask = 82.0;
            self.background_smooth = 70.0;
            self.micro_sharpen = 25.0;
        } else {
            self.preset = "extreme_night".to_owned();
            self.luminance = 90.0;
            self.feather_detail = 68.0;
            self.chroma = 95.0;
            self.subject_mask = 80.0;
            self.background_smooth = 80.0;
            self.micro_sharpen = 20.0;
        }
    }

    pub fn apply_patch(&mut self, raw_patch: &JsonValue, current_iso: Option<u32>) {
        let patch = raw_patch.get("recipe").unwrap_or(raw_patch);
        let Some(obj) = patch.as_object() else {
            return;
        };

        if let Some(eng) = obj.get("engine").and_then(JsonValue::as_str) {
            self.engine = normalize_engine(eng).to_owned();
        }
        if let Some(cm) = obj.get("compareMode").and_then(JsonValue::as_str) {
            self.compare_mode = normalize_compare_mode(cm).to_owned();
        }
        if let Some(sr) = read_num(obj, "splitRatio") {
            self.split_ratio = clamp_split_ratio(sr);
        }

        let explicit_preset = obj.get("preset").and_then(JsonValue::as_str);
        if let Some(p_raw) = explicit_preset {
            if p_raw.trim().eq_ignore_ascii_case("auto") {
                self.apply_iso_auto(current_iso.unwrap_or(3200));
            } else {
                let norm_p = normalize_preset_name(p_raw);
                if norm_p != "custom" {
                    self.apply_scene_preset(norm_p);
                } else {
                    self.preset = "custom".to_owned();
                }
            }
        }

        let mut slider_touched = false;
        if let Some(v) = read_num(obj, "luminance") {
            self.luminance = clamp_pct(v);
            slider_touched = true;
        }
        if let Some(v) = read_num(obj, "featherDetail") {
            self.feather_detail = clamp_pct(v);
            slider_touched = true;
        }
        if let Some(v) = read_num(obj, "chroma") {
            self.chroma = clamp_pct(v);
            slider_touched = true;
        }
        if let Some(v) = read_num(obj, "subjectMask") {
            self.subject_mask = clamp_pct(v);
            slider_touched = true;
        }
        if let Some(v) = read_num(obj, "backgroundSmooth") {
            self.background_smooth = clamp_pct(v);
            slider_touched = true;
        }
        if let Some(v) = read_num(obj, "microSharpen") {
            self.micro_sharpen = clamp_pct(v);
            slider_touched = true;
        }
        if slider_touched && explicit_preset.is_none() {
            self.preset = "custom".to_owned();
        }
    }

    pub fn to_json_value(&self) -> JsonValue {
        json!({
            "engine": self.engine,
            "preset": self.preset,
            "luminance": self.luminance,
            "featherDetail": self.feather_detail,
            "chroma": self.chroma,
            "subjectMask": self.subject_mask,
            "backgroundSmooth": self.background_smooth,
            "microSharpen": self.micro_sharpen,
            "compareMode": self.compare_mode,
            "splitRatio": self.split_ratio,
        })
    }

    pub fn from_json_value(val: &JsonValue) -> Option<Self> {
        let obj = val.as_object()?;
        let mut r = Self::default();
        if let Some(v) = obj.get("engine").and_then(JsonValue::as_str) {
            r.engine = normalize_engine(v).to_owned();
        }
        if let Some(v) = obj.get("preset").and_then(JsonValue::as_str) {
            r.preset = normalize_preset_name(v).to_owned();
        }
        if let Some(v) = read_num(obj, "luminance") {
            r.luminance = v;
        }
        if let Some(v) = read_num(obj, "featherDetail") {
            r.feather_detail = v;
        }
        if let Some(v) = read_num(obj, "chroma") {
            r.chroma = v;
        }
        if let Some(v) = read_num(obj, "subjectMask") {
            r.subject_mask = v;
        }
        if let Some(v) = read_num(obj, "backgroundSmooth") {
            r.background_smooth = v;
        }
        if let Some(v) = read_num(obj, "microSharpen") {
            r.micro_sharpen = v;
        }
        if let Some(v) = obj.get("compareMode").and_then(JsonValue::as_str) {
            r.compare_mode = normalize_compare_mode(v).to_owned();
        }
        if let Some(v) = read_num(obj, "splitRatio") {
            r.split_ratio = v;
        }
        Some(r.sanitized())
    }

    /// 影响像素降噪结果的参数指纹（不含 `compareMode` 与 `splitRatio`）。
    pub fn dsp_signature(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.engine.hash(&mut h);
        (self.luminance.to_bits()).hash(&mut h);
        (self.feather_detail.to_bits()).hash(&mut h);
        (self.chroma.to_bits()).hash(&mut h);
        (self.subject_mask.to_bits()).hash(&mut h);
        (self.background_smooth.to_bits()).hash(&mut h);
        (self.micro_sharpen.to_bits()).hash(&mut h);
        h.finish()
    }
}

fn read_num(obj: &serde_json::Map<String, JsonValue>, key: &str) -> Option<f32> {
    let val = obj.get(key)?;
    if let Some(n) = val.as_f64()
        && n.is_finite()
    {
        return Some(n as f32);
    }
    val.as_str()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|n| n.is_finite())
}

static MEMORY_RECIPES: LazyLock<Mutex<HashMap<String, DenoiseRecipe>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RECIPE_CLIPBOARD: LazyLock<Mutex<Option<DenoiseRecipe>>> =
    LazyLock::new(|| Mutex::new(None));

fn normalize_photo_key(path: &str) -> String {
    strip_windows_verbatim_prefix(PathBuf::from(path))
        .to_string_lossy()
        .replace('\\', "/")
}

fn recipes_sidecar_file(photo_path: &Path) -> Option<(PathBuf, String)> {
    let parent = photo_path.parent()?;
    let file_name = photo_path.file_name()?.to_string_lossy().into_owned();
    if file_name.is_empty() {
        return None;
    }
    Some((parent.join(".pt").join("denoise_recipes.json"), file_name))
}

fn can_persist_recipes_to_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    // 避免在假路径（如 `/tmp/egret.jpg`）直接在系统根 `/tmp/.pt` 下创建跨测试残留目录
    if dir == std::env::temp_dir() {
        return false;
    }
    if fs::metadata(dir)
        .ok()
        .is_some_and(|m| m.permissions().readonly())
    {
        return false;
    }
    if photo_engine::removable::drive_of_path(dir).is_some_and(|d| d.is_read_only) {
        return false;
    }
    true
}

pub fn load_recipe_for_photo(photo_path: &str, psnr_ready: bool) -> DenoiseRecipe {
    let key = normalize_photo_key(photo_path);
    if let Some(cached) = MEMORY_RECIPES.lock().get(&key).cloned() {
        return cached;
    }
    let path_obj = Path::new(photo_path);
    if let Some((json_path, file_name)) = recipes_sidecar_file(path_obj)
        && let Ok(bytes) = fs::read(&json_path)
        && let Ok(root) = serde_json::from_slice::<JsonValue>(&bytes)
        && let Some(rec_val) = root
            .get("recipes")
            .and_then(|r| r.get(&file_name).or_else(|| r.get(photo_path)))
        && let Some(parsed) = DenoiseRecipe::from_json_value(rec_val)
    {
        let clean = parsed.sanitized();
        MEMORY_RECIPES.lock().insert(key, clean.clone());
        return clean;
    }
    DenoiseRecipe::default_for_env(psnr_ready)
}

pub fn persist_recipe_for_photo(photo_path: &str, recipe: &DenoiseRecipe) {
    let clean = recipe.clone().sanitized();
    let key = normalize_photo_key(photo_path);
    MEMORY_RECIPES.lock().insert(key, clean.clone());

    let path_obj = Path::new(photo_path);
    let Some(parent) = path_obj.parent() else {
        return;
    };
    if !can_persist_recipes_to_dir(parent) {
        return;
    }
    let Some((json_path, file_name)) = recipes_sidecar_file(path_obj) else {
        return;
    };
    let pt_dir = parent.join(".pt");
    if fs::create_dir_all(&pt_dir).is_err() {
        return;
    }
    let mut recipes_map = fs::read(&json_path)
        .ok()
        .and_then(|b| serde_json::from_slice::<JsonValue>(&b).ok())
        .and_then(|v| v.get("recipes").and_then(JsonValue::as_object).cloned())
        .unwrap_or_default();
    recipes_map.insert(file_name, clean.to_json_value());
    let payload = json!({
        "version": 1,
        "recipes": JsonValue::Object(recipes_map),
    });
    let Ok(serialized) = serde_json::to_vec_pretty(&payload) else {
        return;
    };
    let tmp_path = pt_dir.join("denoise_recipes.json.tmp");
    if fs::write(&tmp_path, serialized).is_ok() {
        let _ = fs::rename(&tmp_path, &json_path);
    }
}

// ============================================================================
// 3. 观鸟计算摄影 DSP 引擎 (`denoise_birding_rgb`)
// ============================================================================

/// 当前处理图像块在整幅裁切后照片中的归一化视口范围（整图预览为 `0, 0, 1, 1`；放大镜为局部子框）。
#[derive(Debug, Clone, Copy)]
pub struct NormalizedViewport {
    pub x0: f32,
    pub y0: f32,
    pub w: f32,
    pub h: f32,
}

impl NormalizedViewport {
    pub const FULL: Self = Self {
        x0: 0.0,
        y0: 0.0,
        w: 1.0,
        h: 1.0,
    };
}

#[inline(always)]
fn fast_neg_exp(u: f32) -> f32 {
    let u = u.max(0.0);
    1.0 / (1.0 + u * (1.0 + u * (0.5 + 0.166_666_67 * u)))
}

#[inline(always)]
fn smoothstep_up(e0: f32, e1: f32, x: f32) -> f32 {
    if x <= e0 {
        0.0
    } else if x >= e1 {
        1.0
    } else {
        let t = (x - e0) / (e1 - e0).max(1e-5);
        t * t * (3.0 - 2.0 * t)
    }
}

#[inline(always)]
fn smoothstep_falloff(r: f32, inner: f32, outer: f32) -> f32 {
    1.0 - smoothstep_up(inner, outer, r)
}

#[inline(always)]
fn clamp_idx(i: isize, len: usize) -> usize {
    if i <= 0 {
        0
    } else if i as usize >= len {
        len - 1
    } else {
        i as usize
    }
}

/// 按行分块并行执行：放大镜小图零线程创建开销，2560px 大图自动铺满多核。
fn par_rows_mut<T: Send>(
    buf: &mut [T],
    row_elems: usize,
    total_pixels: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    if row_elems == 0 || buf.is_empty() {
        return;
    }
    let total_rows = buf.len() / row_elems;
    if total_rows <= 1 || total_pixels < MIN_PIXELS_FOR_PAR_THREADS {
        f(0, buf);
        return;
    }
    let n_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16)
        .min(total_rows);
    if n_threads <= 1 {
        f(0, buf);
        return;
    }
    let rows_per_chunk = total_rows.div_ceil(n_threads);
    let chunk_elems = rows_per_chunk * row_elems;
    std::thread::scope(|scope| {
        for (chunk_idx, slice) in buf.chunks_mut(chunk_elems).enumerate() {
            let y_start = chunk_idx * rows_per_chunk;
            let f_ref = &f;
            scope.spawn(move || {
                f_ref(y_start, slice);
            });
        }
    });
}

/// 计算单像素 `(nx, ny)` 的鸟体主体羽化保护权重 `0.0..=1.0`。
/// 无检测主体时恒为 `0.0`（走全局均匀降噪 + `featherDetail` 边缘保护）。
#[inline]
pub fn compute_bird_subject_weight(
    nx: f32,
    ny: f32,
    subjects: &[BBox],
    focus_point: Option<(f32, f32)>,
) -> f32 {
    if subjects.is_empty() {
        return 0.0;
    }
    let mut best = 0.0f32;
    for b in subjects {
        let bw = (b.x2 - b.x1).abs();
        let bh = (b.y2 - b.y1).abs();
        if bw < 1e-4 || bh < 1e-4 {
            continue;
        }
        let cx = 0.5 * (b.x1 + b.x2);
        let cy = 0.5 * (b.y1 + b.y2);
        let rx = (0.5 * bw).max(0.02);
        let ry = (0.5 * bh).max(0.02);

        // 1. 椭圆主体躯干羽化核
        let dx = (nx - cx) / rx;
        let dy = (ny - cy) / ry;
        let r_body = (dx * dx + dy * dy).sqrt();
        let w_body = smoothstep_falloff(r_body, 0.68, 1.24);

        // 2. 上三分之一鸟头/眼周高锐度核心
        let hx = cx;
        let hy = b.y1 + 0.25 * bh;
        let hrx = (0.48 * rx).max(0.015);
        let hry = (0.38 * ry).max(0.015);
        let r_head = (((nx - hx) / hrx).powi(2) + ((ny - hy) / hry).powi(2)).sqrt();
        let w_head = smoothstep_falloff(r_head, 0.75, 1.32);

        // 3. 相机对焦点核心增强
        let w_focus = if let Some((fx, fy)) = focus_point {
            let fr = (0.36 * rx.min(ry)).clamp(0.025, 0.16);
            let rf = (((nx - fx) / fr).powi(2) + ((ny - fy) / fr).powi(2)).sqrt();
            smoothstep_falloff(rf, 0.70, 1.35)
        } else {
            0.0
        };

        best = best.max(w_body).max(w_head).max(w_focus);
    }
    best.clamp(0.0, 1.0)
}

fn rgb_to_ycbcr_planes(img: &RgbImage) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let (w, h) = img.dimensions();
    let n = (w as usize) * (h as usize);
    let raw = img.as_raw();
    let mut y_plane = vec![0.0f32; n];
    let mut cb_plane = vec![128.0f32; n];
    let mut cr_plane = vec![128.0f32; n];
    let w_usize = w as usize;

    let mut packed = vec![[0.0f32; 3]; n];
    par_rows_mut(&mut packed, w_usize, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w_usize).enumerate() {
            let src_off = (y0 + dy) * w_usize * 3;
            let src_row = &raw[src_off..src_off + w_usize * 3];
            for (x, dst) in row.iter_mut().enumerate() {
                let r = src_row[x * 3] as f32;
                let g = src_row[x * 3 + 1] as f32;
                let b = src_row[x * 3 + 2] as f32;
                let yv = 0.299 * r + 0.587 * g + 0.114 * b;
                let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b + 128.0;
                let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b + 128.0;
                *dst = [yv, cb, cr];
            }
        }
    });
    for (i, &[yv, cb, cr]) in packed.iter().enumerate() {
        y_plane[i] = yv;
        cb_plane[i] = cb;
        cr_plane[i] = cr;
    }
    (y_plane, cb_plane, cr_plane)
}

fn box_binomial_3x3(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    let n = w * h;
    let mut tmp = vec![0.0f32; n];
    par_rows_mut(&mut tmp, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let srow = &src[(y0 + dy) * w..(y0 + dy + 1) * w];
            if w == 1 {
                row[0] = srow[0];
                continue;
            }
            row[0] = 0.75 * srow[0] + 0.25 * srow[1];
            for x in 1..(w - 1) {
                row[x] = 0.25 * srow[x - 1] + 0.5 * srow[x] + 0.25 * srow[x + 1];
            }
            row[w - 1] = 0.25 * srow[w - 2] + 0.75 * srow[w - 1];
        }
    });
    let mut out = vec![0.0f32; n];
    par_rows_mut(&mut out, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + dy;
            let ym = y.saturating_sub(1);
            let yp = (y + 1).min(h - 1);
            let r0 = &tmp[ym * w..(ym + 1) * w];
            let r1 = &tmp[y * w..(y + 1) * w];
            let r2 = &tmp[yp * w..(yp + 1) * w];
            for x in 0..w {
                row[x] = 0.25 * r0[x] + 0.5 * r1[x] + 0.25 * r2[x];
            }
        }
    });
    out
}

/// 可分离亮度引导 a-trous 双边色度滤波（同时平滑 Cb 与 Cr，杜绝暗部红绿彩斑且不跨树枝/鸟羽边缘溢色）。
fn bilateral_chroma_atrous(
    cb: &[f32],
    cr: &[f32],
    y_guide: &[f32],
    w: usize,
    h: usize,
    step: isize,
    sigma_y: f32,
    sigma_c: f32,
) -> (Vec<f32>, Vec<f32>) {
    const TAPS: [isize; 5] = [-2, -1, 0, 1, 2];
    const KERNEL: [f32; 5] = [1.0, 4.0, 6.0, 4.0, 1.0];
    let n = w * h;
    let inv_2sy2 = 0.5 / (sigma_y * sigma_y).max(1.0);
    let inv_2sc2 = 0.5 / (sigma_c * sigma_c).max(1.0);

    let mut tmp = vec![[128.0f32; 2]; n];
    par_rows_mut(&mut tmp, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + dy;
            let off = y * w;
            let yg_row = &y_guide[off..off + w];
            let cb_row = &cb[off..off + w];
            let cr_row = &cr[off..off + w];
            for x in 0..w {
                let yc = yg_row[x];
                let cbc = cb_row[x];
                let crc = cr_row[x];
                let mut sum_cb = cbc * 6.0;
                let mut sum_cr = crc * 6.0;
                let mut sum_w = 6.0f32;
                for ti in [0usize, 1, 3, 4] {
                    let sx = clamp_idx(x as isize + TAPS[ti] * step, w);
                    let dy_v = yg_row[sx] - yc;
                    let dcb = cb_row[sx] - cbc;
                    let dcr = cr_row[sx] - crc;
                    let u = dy_v * dy_v * inv_2sy2 + (dcb * dcb + dcr * dcr) * inv_2sc2;
                    let wt = KERNEL[ti] * fast_neg_exp(u);
                    sum_cb += cb_row[sx] * wt;
                    sum_cr += cr_row[sx] * wt;
                    sum_w += wt;
                }
                let inv = 1.0 / sum_w;
                row[x] = [sum_cb * inv, sum_cr * inv];
            }
        }
    });

    let mut out_cb = vec![128.0f32; n];
    let mut out_cr = vec![128.0f32; n];
    let mut out_packed = vec![[128.0f32; 2]; n];
    par_rows_mut(&mut out_packed, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + dy;
            let off = y * w;
            for x in 0..w {
                let yc = y_guide[off + x];
                let [cbc, crc] = tmp[off + x];
                let mut sum_cb = cbc * 6.0;
                let mut sum_cr = crc * 6.0;
                let mut sum_w = 6.0f32;
                for ti in [0usize, 1, 3, 4] {
                    let sy = clamp_idx(y as isize + TAPS[ti] * step, h);
                    let idx = sy * w + x;
                    let dy_v = y_guide[idx] - yc;
                    let [scb, scr] = tmp[idx];
                    let dcb = scb - cbc;
                    let dcr = scr - crc;
                    let u = dy_v * dy_v * inv_2sy2 + (dcb * dcb + dcr * dcr) * inv_2sc2;
                    let wt = KERNEL[ti] * fast_neg_exp(u);
                    sum_cb += scb * wt;
                    sum_cr += scr * wt;
                    sum_w += wt;
                }
                let inv = 1.0 / sum_w;
                row[x] = [sum_cb * inv, sum_cr * inv];
            }
        }
    });
    for (i, &[b_val, r_val]) in out_packed.iter().enumerate() {
        out_cb[i] = b_val;
        out_cr[i] = r_val;
    }
    (out_cb, out_cr)
}

/// 可分离联合双边亮度 a-trous 滤波：每像素自适应 `sigma_r_map[i]`，
/// 鸟羽高梯度边缘收紧光度阈值保住羽小枝，散景背景放宽光度阈值彻底抹平高 ISO 颗粒。
fn bilateral_luma_atrous(
    y_in: &[f32],
    y_guide: &[f32],
    sigma_r_map: &[f32],
    w: usize,
    h: usize,
    step: isize,
) -> Vec<f32> {
    const TAPS: [isize; 5] = [-2, -1, 0, 1, 2];
    const KERNEL: [f32; 5] = [1.0, 4.0, 6.0, 4.0, 1.0];
    let n = w * h;
    let mut tmp = vec![0.0f32; n];

    par_rows_mut(&mut tmp, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + dy;
            let off = y * w;
            let yin_row = &y_in[off..off + w];
            let yg_row = &y_guide[off..off + w];
            let sr_row = &sigma_r_map[off..off + w];
            for x in 0..w {
                let sr = sr_row[x];
                if sr <= 0.5 {
                    row[x] = yin_row[x];
                    continue;
                }
                let inv_2sr2 = 0.5 / (sr * sr);
                let yc = yg_row[x];
                let mut sum_y = yin_row[x] * 6.0;
                let mut sum_w = 6.0f32;
                for ti in [0usize, 1, 3, 4] {
                    let sx = clamp_idx(x as isize + TAPS[ti] * step, w);
                    let dg = yg_row[sx] - yc;
                    let dr = (yin_row[sx] - yc) * 0.35;
                    let u = (dg * dg + dr * dr) * inv_2sr2;
                    let wt = KERNEL[ti] * fast_neg_exp(u);
                    sum_y += yin_row[sx] * wt;
                    sum_w += wt;
                }
                row[x] = sum_y / sum_w;
            }
        }
    });

    let mut out = vec![0.0f32; n];
    par_rows_mut(&mut out, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + dy;
            let off = y * w;
            for x in 0..w {
                let sr = sigma_r_map[off + x];
                if sr <= 0.5 {
                    row[x] = tmp[off + x];
                    continue;
                }
                let inv_2sr2 = 0.5 / (sr * sr);
                let yc = y_guide[off + x];
                let mut sum_y = tmp[off + x] * 6.0;
                let mut sum_w = 6.0f32;
                for ti in [0usize, 1, 3, 4] {
                    let sy = clamp_idx(y as isize + TAPS[ti] * step, h);
                    let idx = sy * w + x;
                    let dg = y_guide[idx] - yc;
                    let dr = (tmp[idx] - yc) * 0.35;
                    let u = (dg * dg + dr * dr) * inv_2sr2;
                    let wt = KERNEL[ti] * fast_neg_exp(u);
                    sum_y += tmp[idx] * wt;
                    sum_w += wt;
                }
                row[x] = sum_y / sum_w;
            }
        }
    });
    out
}

/// 观鸟专用多尺度计算摄影 + SCUNet 混合降噪主函数。
pub fn denoise_birding_rgb(
    orig_rgb: &RgbImage,
    neural_base_rgb: Option<&RgbImage>,
    recipe: &DenoiseRecipe,
    subjects: &[BBox],
    focus_point: Option<(f32, f32)>,
    viewport: NormalizedViewport,
) -> RgbImage {
    let (w_u32, h_u32) = orig_rgb.dimensions();
    if w_u32 == 0 || h_u32 == 0 {
        return orig_rgb.clone();
    }
    let w = w_u32 as usize;
    let h = h_u32 as usize;
    let n = w * h;
    let res_scale = ((w.max(h) as f32) / 960.0).round().clamp(1.0, 3.0) as usize;
    let step1 = res_scale as isize;
    let step2 = (2 * res_scale) as isize;

    let luma_norm = (recipe.luminance / 100.0).clamp(0.0, 1.0);
    let detail_norm = (recipe.feather_detail / 100.0).clamp(0.0, 1.0);
    let chroma_norm = (recipe.chroma / 100.0).clamp(0.0, 1.0);
    let subj_norm = (recipe.subject_mask / 100.0).clamp(0.0, 1.0);
    let bg_norm = (recipe.background_smooth / 100.0).clamp(0.0, 1.0);
    let sharp_norm = (recipe.micro_sharpen / 100.0).clamp(0.0, 1.0);

    if luma_norm <= 1e-4 && chroma_norm <= 1e-4 && bg_norm <= 1e-4 && sharp_norm <= 1e-4 {
        return orig_rgb.clone();
    }

    let (y_orig, mut cb_plane, mut cr_plane) = rgb_to_ycbcr_planes(orig_rgb);
    let y_pre = box_binomial_3x3(&y_orig, w, h);

    // 1. 计算鸟体羽化保护权重 `bird_weights` 与抗噪边缘能量 `edge_masks`
    let edge_lo = 26.0 - 16.0 * detail_norm;
    let edge_hi = 56.0 - 25.0 * detail_norm;
    let mut mask_pairs = vec![[0.0f32; 2]; n];
    let inv_w = 1.0 / (w as f32).max(1.0);
    let inv_h = 1.0 / (h as f32).max(1.0);

    par_rows_mut(&mut mask_pairs, w, n, |y0, rows| {
        for (dy, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + dy;
            let ny = viewport.y0 + ((y as f32 + 0.5) * inv_h) * viewport.h;
            let ym = y.saturating_sub(1);
            let yp = (y + 1).min(h - 1);
            let row_m = &y_pre[ym * w..(ym + 1) * w];
            let row_c = &y_pre[y * w..(y + 1) * w];
            let row_p = &y_pre[yp * w..(yp + 1) * w];
            for (x, slot) in row.iter_mut().enumerate() {
                let nx = viewport.x0 + ((x as f32 + 0.5) * inv_w) * viewport.w;
                let bw = compute_bird_subject_weight(nx, ny, subjects, focus_point);
                let xm = x.saturating_sub(1);
                let xp = (x + 1).min(w - 1);
                let gx = 0.5 * (row_c[xp] - row_c[xm]);
                let gy = 0.5 * (row_p[x] - row_m[x]);
                let grad = (gx * gx + gy * gy).sqrt();
                let em = smoothstep_up(edge_lo, edge_hi, grad);
                *slot = [bw, em];
            }
        }
    });

    // 2. 双级可分离边缘引导色度降噪（Chroma > 0）
    let valid_neural = neural_base_rgb.filter(|nb| nb.dimensions() == (w_u32, h_u32));
    if let Some(neural_img) = valid_neural {
        let (y_neural, cb_neural, cr_neural) = rgb_to_ycbcr_planes(neural_img);
        if chroma_norm > 0.005 {
            let c_mix = (0.35 + 0.65 * chroma_norm).clamp(0.0, 1.0);
            for i in 0..n {
                cb_plane[i] = cb_plane[i] * (1.0 - c_mix) + cb_neural[i] * c_mix;
                cr_plane[i] = cr_plane[i] * (1.0 - c_mix) + cr_neural[i] * c_mix;
            }
            if chroma_norm > 0.45 {
                let sigma_y = 14.0 + 24.0 * chroma_norm;
                let sigma_c = 18.0 + 42.0 * chroma_norm;
                let (cb2, cr2) =
                    bilateral_chroma_atrous(&cb_plane, &cr_plane, &y_pre, w, h, step2, sigma_y, sigma_c);
                let extra = ((chroma_norm - 0.45) / 0.55).clamp(0.0, 0.75);
                for i in 0..n {
                    cb_plane[i] = cb_plane[i] * (1.0 - extra) + cb2[i] * extra;
                    cr_plane[i] = cr_plane[i] * (1.0 - extra) + cr2[i] * extra;
                }
            }
        }

        // 3A. SCUNet 神经网络亮度融合 + 羽丝高频残差恢复 + 背景散景柔化
        let base_alpha = 1.0 - (1.0 - luma_norm) * (1.0 - luma_norm);
        let mut y_work = vec![0.0f32; n];
        for i in 0..n {
            let [bw, em] = mask_pairs[i];
            let alpha_bird =
                (base_alpha * (1.0 - 0.45 * subj_norm * bw)).clamp(0.15 * luma_norm, 1.0);
            let alpha_bg = (base_alpha + 0.30 * bg_norm).clamp(0.0, 1.0);
            let alpha = alpha_bg * (1.0 - bw) + alpha_bird * bw;
            let blended = y_orig[i] * (1.0 - alpha) + y_neural[i] * alpha;
            let hf_orig = (y_orig[i] - y_pre[i]).clamp(-28.0, 28.0);
            let recover_w = 0.55 * detail_norm * bw.max(0.25) * em;
            y_work[i] = blended + hf_orig * recover_w;
        }
        if bg_norm > 0.05 {
            let mut sr_bg = vec![0.0f32; n];
            let base_sr = 12.0 + 36.0 * bg_norm;
            for i in 0..n {
                let [bw, em] = mask_pairs[i];
                sr_bg[i] = base_sr * (1.0 - bw) * (1.0 - 0.80 * em);
            }
            let y_bokeh = bilateral_luma_atrous(&y_work, &y_pre, &sr_bg, w, h, step2);
            for i in 0..n {
                let [bw, em] = mask_pairs[i];
                let w_bg = 0.55 * bg_norm * (1.0 - bw) * (1.0 - 0.75 * em);
                y_work[i] = y_work[i] * (1.0 - w_bg) + y_bokeh[i] * w_bg;
            }
        }
        finalize_sharpen_and_rgb(y_work, &cb_plane, &cr_plane, &mask_pairs, sharp_norm, w_u32, h_u32)
    } else {
        if chroma_norm > 0.005 {
            let sigma_y = 14.0 + 26.0 * chroma_norm;
            let sigma_c = 18.0 + 48.0 * chroma_norm;
            let (cb1, cr1) =
                bilateral_chroma_atrous(&cb_plane, &cr_plane, &y_pre, w, h, step1, sigma_y, sigma_c);
            let (cb2, cr2) = bilateral_chroma_atrous(
                &cb1,
                &cr1,
                &y_pre,
                w,
                h,
                step2,
                sigma_y,
                sigma_c * 1.15,
            );
            let c_mix = (0.35 + 0.65 * chroma_norm).clamp(0.0, 1.0);
            for i in 0..n {
                cb_plane[i] = cb_plane[i] * (1.0 - c_mix) + cb2[i] * c_mix;
                cr_plane[i] = cr_plane[i] * (1.0 - c_mix) + cr2[i] * c_mix;
            }
        }

        // 3B. 观鸟光学双尺度 a-trous 边缘引导双边亮度管线
        let mut y_work = y_orig.clone();
        if luma_norm > 0.005 || bg_norm > 0.005 {
            let base_sr1 = 8.0 + 48.0 * luma_norm + 14.0 * bg_norm;
            let mut sr_map1 = vec![0.0f32; n];
            for i in 0..n {
                let [bw, em] = mask_pairs[i];
                let bird_scale = 1.0 - 0.65 * subj_norm * bw;
                let edge_scale = (1.0 - 0.80 * detail_norm * em).max(0.10);
                sr_map1[i] = base_sr1 * bird_scale * edge_scale;
            }
            let y_pass1 = bilateral_luma_atrous(&y_orig, &y_pre, &sr_map1, w, h, step1);
            let y_guide2 = box_binomial_3x3(&y_pass1, w, h);

            let base_sr2 = base_sr1 * (0.78 + 0.85 * bg_norm);
            let mut sr_map2 = vec![0.0f32; n];
            for i in 0..n {
                let [bw, em] = mask_pairs[i];
                let bird_scale = (1.0 - 0.82 * subj_norm * bw) * (1.0 - 0.45 * bw);
                let edge_scale = (1.0 - 0.88 * detail_norm.max(0.5) * em).max(0.06);
                sr_map2[i] = base_sr2 * bird_scale * edge_scale;
            }
            let y_pass2 = bilateral_luma_atrous(&y_pass1, &y_guide2, &sr_map2, w, h, step2);

            let base_alpha = 1.0 - (1.0 - luma_norm) * (1.0 - luma_norm);
            for i in 0..n {
                let [bw, em] = mask_pairs[i];
                let bird_atten = 1.0 - 0.65 * subj_norm * bw;
                let edge_atten = 1.0 - 0.70 * detail_norm * em;
                let a1 = ((base_alpha * bird_atten + 0.30 * bg_norm * (1.0 - bw)) * edge_atten)
                    .clamp(0.0, 0.98);
                let mid = y_orig[i] * (1.0 - a1) + y_pass1[i] * a1;

                let a2_bg = (0.50 * base_alpha + 0.50 * bg_norm).clamp(0.0, 0.96);
                let a2_bird = 0.22 * luma_norm * (1.0 - 0.80 * subj_norm);
                let a2 = (a2_bg * (1.0 - bw) + a2_bird * bw) * (1.0 - 0.85 * em);
                y_work[i] = mid * (1.0 - a2) + y_pass2[i] * a2;
            }
        }

        finalize_sharpen_and_rgb(y_work, &cb_plane, &cr_plane, &mask_pairs, sharp_norm, w_u32, h_u32)
    }
}

fn finalize_sharpen_and_rgb(
    mut y_plane: Vec<f32>,
    cb_plane: &[f32],
    cr_plane: &[f32],
    mask_pairs: &[[f32; 2]],
    sharp_norm: f32,
    w_u32: u32,
    h_u32: u32,
) -> RgbImage {
    let w = w_u32 as usize;
    let h = h_u32 as usize;
    let n = w * h;

    // 4. 严格限定在鸟体蒙版内部的眼神/羽丝微锐化（背景零噪点放大）
    if sharp_norm > 0.005 {
        let y_blur = box_binomial_3x3(&y_plane, w, h);
        let gain = 1.25 * sharp_norm;
        for i in 0..n {
            let [bw, em] = mask_pairs[i];
            if bw > 0.01 && em > 0.02 {
                let detail = (y_plane[i] - y_blur[i]).clamp(-32.0, 32.0);
                y_plane[i] += detail * gain * bw * (0.25 + 0.75 * em);
            }
        }
    }

    // 5. YCbCr -> RGB8 并行重建
    let mut out_raw = vec![0u8; n * 3];
    let row_bytes = w * 3;
    par_rows_mut(&mut out_raw, row_bytes, n, |y0, rows| {
        for (dy, dst_row) in rows.chunks_exact_mut(row_bytes).enumerate() {
            let off = (y0 + dy) * w;
            let yr = &y_plane[off..off + w];
            let cbr = &cb_plane[off..off + w];
            let crr = &cr_plane[off..off + w];
            for x in 0..w {
                let yv = yr[x];
                let cb = cbr[x] - 128.0;
                let cr = crr[x] - 128.0;
                let r = (yv + 1.402 * cr + 0.5).clamp(0.0, 255.0) as u8;
                let g = (yv - 0.344_136 * cb - 0.714_136 * cr + 0.5).clamp(0.0, 255.0) as u8;
                let b = (yv + 1.772 * cb + 0.5).clamp(0.0, 255.0) as u8;
                dst_row[x * 3] = r;
                dst_row[x * 3 + 1] = g;
                dst_row[x * 3 + 2] = b;
            }
        }
    });
    RgbImage::from_raw(w_u32, h_u32, out_raw).unwrap_or_else(|| RgbImage::new(w_u32, h_u32))
}

// ============================================================================
// 4. 坐标投影、1-Photo 解码/合成缓存、分屏卷帘合成与背景散景定位
// ============================================================================

fn hash_adjust_params(adj: &AdjustParams) -> u64 {
    let c = adj.crop.sanitized();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    adj.exposure.to_bits().hash(&mut h);
    adj.contrast.hash(&mut h);
    adj.saturation.hash(&mut h);
    adj.shadows.hash(&mut h);
    adj.highlights.hash(&mut h);
    adj.temperature.hash(&mut h);
    adj.tint.hash(&mut h);
    c.left.to_bits().hash(&mut h);
    c.top.to_bits().hash(&mut h);
    c.right.to_bits().hash(&mut h);
    c.bottom.to_bits().hash(&mut h);
    c.angle.to_bits().hash(&mut h);
    c.quarter_turns.hash(&mut h);
    c.flip_h.hash(&mut h);
    c.flip_v.hash(&mut h);
    h.finish()
}

fn focus_point_center(fp: FocusPoint) -> (f32, f32) {
    match fp.shape {
        FocusShape::Rectangle => (
            (fp.x + 0.5 * fp.width).clamp(0.0, 1.0),
            (fp.y + 0.5 * fp.height).clamp(0.0, 1.0),
        ),
        FocusShape::Point | FocusShape::Circle => (fp.x.clamp(0.0, 1.0), fp.y.clamp(0.0, 1.0)),
    }
}

fn project_point_to_crop(pt: (f32, f32), crop: &CropParams) -> Option<(f32, f32)> {
    let c = crop.sanitized();
    if c.is_identity() {
        return Some((pt.0.clamp(0.0, 1.0), pt.1.clamp(0.0, 1.0)));
    }
    let (mut x, mut y) = pt;
    match c.quarter_turns % 4 {
        1 => (x, y) = (1.0 - y, x),
        2 => (x, y) = (1.0 - x, 1.0 - y),
        3 => (x, y) = (y, 1.0 - x),
        _ => {}
    }
    if c.flip_h {
        x = 1.0 - x;
    }
    if c.flip_v {
        y = 1.0 - y;
    }
    let cw = (c.right - c.left).max(1e-4);
    let ch = (c.bottom - c.top).max(1e-4);
    let px = (x - c.left) / cw;
    let py = (y - c.top) / ch;
    if (-0.05..=1.05).contains(&px) && (-0.05..=1.05).contains(&py) {
        Some((px.clamp(0.0, 1.0), py.clamp(0.0, 1.0)))
    } else {
        None
    }
}

fn project_bbox_to_crop(b: BBox, crop: &CropParams) -> Option<BBox> {
    let c = crop.sanitized();
    if c.is_identity() {
        return Some(b);
    }
    let corners = [
        (b.x1, b.y1),
        (b.x2, b.y1),
        (b.x1, b.y2),
        (b.x2, b.y2),
    ];
    let cw = (c.right - c.left).max(1e-4);
    let ch = (c.bottom - c.top).max(1e-4);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(mut x, mut y) in &corners {
        match c.quarter_turns % 4 {
            1 => (x, y) = (1.0 - y, x),
            2 => (x, y) = (1.0 - x, 1.0 - y),
            3 => (x, y) = (y, 1.0 - x),
            _ => {}
        }
        if c.flip_h {
            x = 1.0 - x;
        }
        if c.flip_v {
            y = 1.0 - y;
        }
        let px = (x - c.left) / cw;
        let py = (y - c.top) / ch;
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    let x1 = min_x.clamp(0.0, 1.0);
    let y1 = min_y.clamp(0.0, 1.0);
    let x2 = max_x.clamp(0.0, 1.0);
    let y2 = max_y.clamp(0.0, 1.0);
    if x2 - x1 > 0.01 && y2 - y1 > 0.01 {
        Some(BBox::new(x1, y1, x2, y2))
    } else {
        None
    }
}

/// 在所有鸟体检测框外部搜索方差最低的 `128×128` 纯净散景背景补丁中心点。
fn find_lowest_variance_background_center(img: &RgbImage, subjects: &[BBox]) -> (f32, f32) {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return (0.15, 0.18);
    }
    let patch_w = 128u32.min(w);
    let patch_h = 128u32.min(h);
    let max_x0 = w.saturating_sub(patch_w);
    let max_y0 = h.saturating_sub(patch_h);
    let steps_x = 8u32;
    let steps_y = 6u32;
    let raw = img.as_raw();
    let w_usize = w as usize;

    let mut best_center = (0.15f32, 0.18f32);
    let mut best_var = f64::INFINITY;

    for gy in 0..=steps_y {
        let y0 = if steps_y == 0 { 0 } else { (max_y0 * gy) / steps_y };
        let ny1 = y0 as f32 / h as f32;
        let ny2 = (y0 + patch_h) as f32 / h as f32;
        for gx in 0..=steps_x {
            let x0 = if steps_x == 0 { 0 } else { (max_x0 * gx) / steps_x };
            let nx1 = x0 as f32 / w as f32;
            let nx2 = (x0 + patch_w) as f32 / w as f32;

            let overlaps_bird = subjects.iter().any(|b| {
                let ix1 = nx1.max(b.x1);
                let iy1 = ny1.max(b.y1);
                let ix2 = nx2.min(b.x2);
                let iy2 = ny2.min(b.y2);
                ix2 > ix1 && iy2 > iy1
            });
            if overlaps_bird {
                continue;
            }

            // 4px 步长采样评估局部亮度方差（优选平滑散景区域，避开杂乱前景树枝）
            let mut sum = 0.0f64;
            let mut sum_sq = 0.0f64;
            let mut cnt = 0u32;
            let mut py = y0;
            while py < y0 + patch_h {
                let row_off = (py as usize) * w_usize;
                let mut px = x0;
                while px < x0 + patch_w {
                    let idx = (row_off + px as usize) * 3;
                    let lum = 0.299 * raw[idx] as f64
                        + 0.587 * raw[idx + 1] as f64
                        + 0.114 * raw[idx + 2] as f64;
                    sum += lum;
                    sum_sq += lum * lum;
                    cnt += 1;
                    px += 4;
                }
                py += 4;
            }
            if cnt > 1 {
                let mean = sum / cnt as f64;
                let var = (sum_sq / cnt as f64 - mean * mean).max(0.0);
                if var < best_var {
                    best_var = var;
                    best_center = (
                        ((x0 as f32 + 0.5 * patch_w as f32) / w as f32).clamp(0.0, 1.0),
                        ((y0 as f32 + 0.5 * patch_h as f32) / h as f32).clamp(0.0, 1.0),
                    );
                }
            }
        }
    }
    best_center
}

#[derive(Clone)]
struct CachedBakedPhoto {
    path: String,
    file_size: Option<u64>,
    adjust_hash: u64,
    orig_rgb: Arc<RgbImage>,
    cropped_dims: (u32, u32),
    subjects_proj: Vec<BBox>,
    focus_proj: Option<(f32, f32)>,
    bg_center: (f32, f32),
}

#[derive(Clone)]
struct CachedPreviewBuffers {
    path: String,
    adjust_hash: u64,
    dsp_signature: u64,
    orig_rgb: Arc<RgbImage>,
    neural_base_rgb: Option<Arc<RgbImage>>,
    neural_engine: Option<String>,
    denoised_rgb: Arc<RgbImage>,
    cropped_dims: (u32, u32),
    plugin_id: String,
    plugin_name: String,
    elapsed_ms: u64,
}

static BAKED_PHOTO_CACHE: LazyLock<Mutex<Option<CachedBakedPhoto>>> =
    LazyLock::new(|| Mutex::new(None));
static PREVIEW_BUFFERS_CACHE: LazyLock<Mutex<Option<CachedPreviewBuffers>>> =
    LazyLock::new(|| Mutex::new(None));

#[derive(Clone)]
struct ActivePhotoContext {
    meta: CaptureMeta,
    source: photo_domain::SourceFile,
    adjust: AdjustParams,
    adjust_hash: u64,
    subjects_raw: Vec<BBox>,
}

fn read_active_photo_context() -> Result<ActivePhotoContext, String> {
    with_store(|store| {
        store.read(|state| {
            let Some(meta) = state
                .primary_selected_meta()
                .or_else(|| state.display_order.first().and_then(|&idx| state.items.get(idx)))
                .cloned()
            else {
                return Err("请先选择一张照片".to_owned());
            };
            if meta.is_non_image() {
                return Err("视频与录音暂不支持图像降噪".to_owned());
            }
            let Some(source) =
                pitta_tasks::source_file_of_path(&meta.primary_path, meta.file_size)
            else {
                return Err("无法定位当前照片源文件".to_owned());
            };
            if source.format.is_other() {
                return Err("当前文件格式不支持图像降噪".to_owned());
            }
            let path = &meta.primary_path;
            let rel = pitta_state::state::rel_path_for_capture(
                state.current_dir.as_deref(),
                path,
            );
            let adjust = if state.adjust_path.as_deref() == Some(path.as_str()) {
                state.adjust
            } else {
                state
                    .folder_db
                    .as_ref()
                    .and_then(|db| {
                        db.get_adjustments(&rel)
                            .ok()
                            .flatten()
                            .or_else(|| db.get_adjustments(path).ok().flatten())
                    })
                    .unwrap_or_default()
            };
            let adjust_hash = hash_adjust_params(&adjust);
            let mut subjects_raw: Vec<BBox> =
                meta.subjects.iter().map(|s| s.bbox).collect();
            if subjects_raw.is_empty()
                && let Some(tb) = meta.taxon_bbox
            {
                subjects_raw.push(tb);
            }
            Ok(ActivePhotoContext {
                meta,
                source,
                adjust,
                adjust_hash,
                subjects_raw,
            })
        })
    })
}

fn ensure_baked_photo(ctx: &ActivePhotoContext) -> Result<CachedBakedPhoto, String> {
    if let Some(hit) = BAKED_PHOTO_CACHE.lock().as_ref().filter(|c| {
        c.path == ctx.meta.primary_path
            && c.file_size == ctx.meta.file_size
            && c.adjust_hash == ctx.adjust_hash
    }) {
        return Ok(hit.clone());
    }

    let baked = photo_engine::convert::bake_rgb8_for_denoise(
        &ctx.source,
        &ctx.adjust,
        Some(PREVIEW_DENOISE_MAX_EDGE),
        None,
    )
    .map_err(|e| format!("解码照片失败: {e}"))?;

    let subjects_proj: Vec<BBox> = ctx
        .subjects_raw
        .iter()
        .filter_map(|&b| project_bbox_to_crop(b, &ctx.adjust.crop))
        .collect();
    let focus_proj = ctx
        .meta
        .focus_point
        .map(focus_point_center)
        .and_then(|pt| project_point_to_crop(pt, &ctx.adjust.crop));
    let bg_center = find_lowest_variance_background_center(&baked.image, &subjects_proj);

    let entry = CachedBakedPhoto {
        path: ctx.meta.primary_path.clone(),
        file_size: ctx.meta.file_size,
        adjust_hash: ctx.adjust_hash,
        orig_rgb: Arc::new(baked.image),
        cropped_dims: baked.cropped_dims,
        subjects_proj,
        focus_proj,
        bg_center,
    };
    *BAKED_PHOTO_CACHE.lock() = Some(entry.clone());
    Ok(entry)
}

/// 合成主画布 `RgbaFrame`：
/// - `"split"`：左侧 `orig_rgb`（原片）| `x = width * split_ratio` 处 2px 锐利分界线 | 右侧 `denoised_rgb`（降噪后）；
/// - `"after"`：全幅 `denoised_rgb`；
/// - `"before"`：全幅 `orig_rgb`。
pub fn composite_preview_rgba(
    orig_rgb: &RgbImage,
    denoised_rgb: &RgbImage,
    compare_mode: &str,
    split_ratio: f32,
) -> RgbaFrame {
    let (w, h) = denoised_rgb.dimensions();
    let w_usize = w as usize;
    let h_usize = h as usize;
    let n = w_usize * h_usize;
    let mut rgba = vec![255u8; n * 4];
    let orig_raw = orig_rgb.as_raw();
    let den_raw = denoised_rgb.as_raw();

    match normalize_compare_mode(compare_mode) {
        "after" => {
            par_rows_mut(&mut rgba, w_usize * 4, n, |y0, rows| {
                for (dy, dst_row) in rows.chunks_exact_mut(w_usize * 4).enumerate() {
                    let srow = &den_raw[(y0 + dy) * w_usize * 3..(y0 + dy + 1) * w_usize * 3];
                    for x in 0..w_usize {
                        dst_row[x * 4] = srow[x * 3];
                        dst_row[x * 4 + 1] = srow[x * 3 + 1];
                        dst_row[x * 4 + 2] = srow[x * 3 + 2];
                        dst_row[x * 4 + 3] = 255;
                    }
                }
            });
        }
        "before" => {
            par_rows_mut(&mut rgba, w_usize * 4, n, |y0, rows| {
                for (dy, dst_row) in rows.chunks_exact_mut(w_usize * 4).enumerate() {
                    let srow = &orig_raw[(y0 + dy) * w_usize * 3..(y0 + dy + 1) * w_usize * 3];
                    for x in 0..w_usize {
                        dst_row[x * 4] = srow[x * 3];
                        dst_row[x * 4 + 1] = srow[x * 3 + 1];
                        dst_row[x * 4 + 2] = srow[x * 3 + 2];
                        dst_row[x * 4 + 3] = 255;
                    }
                }
            });
        }
        _ => {
            let ratio = clamp_split_ratio(split_ratio);
            let line_w = (w_usize / 420).clamp(2, 6);
            let shadow_w = (line_w / 2).clamp(1, 2);
            let div_x = if w_usize <= 6 {
                w_usize / 2
            } else {
                ((w as f32 * ratio).round() as usize).clamp(1, w_usize.saturating_sub(line_w + 1))
            };
            let div_end = (div_x + line_w).min(w_usize);
            let left_shadow_start = div_x.saturating_sub(shadow_w);
            let right_shadow_end = (div_end + shadow_w).min(w_usize);
            let mid_y = h_usize / 2;
            let handle_half = (h_usize / 24).clamp(8, 36);

            par_rows_mut(&mut rgba, w_usize * 4, n, |y0, rows| {
                for (dy, dst_row) in rows.chunks_exact_mut(w_usize * 4).enumerate() {
                    let y = y0 + dy;
                    let orow = &orig_raw[y * w_usize * 3..(y + 1) * w_usize * 3];
                    let drow = &den_raw[y * w_usize * 3..(y + 1) * w_usize * 3];
                    for x in 0..left_shadow_start {
                        dst_row[x * 4] = orow[x * 3];
                        dst_row[x * 4 + 1] = orow[x * 3 + 1];
                        dst_row[x * 4 + 2] = orow[x * 3 + 2];
                        dst_row[x * 4 + 3] = 255;
                    }
                    for x in left_shadow_start..div_x {
                        dst_row[x * 4] = (orow[x * 3] as u16 * 45 / 100) as u8;
                        dst_row[x * 4 + 1] = (orow[x * 3 + 1] as u16 * 45 / 100) as u8;
                        dst_row[x * 4 + 2] = (orow[x * 3 + 2] as u16 * 45 / 100) as u8;
                        dst_row[x * 4 + 3] = 255;
                    }
                    let in_handle = y >= mid_y.saturating_sub(handle_half)
                        && y <= (mid_y + handle_half).min(h_usize.saturating_sub(1));
                    let line_rgb = if in_handle {
                        [116u8, 232, 162]
                    } else {
                        [242u8, 248, 244]
                    };
                    for x in div_x..div_end {
                        dst_row[x * 4] = line_rgb[0];
                        dst_row[x * 4 + 1] = line_rgb[1];
                        dst_row[x * 4 + 2] = line_rgb[2];
                        dst_row[x * 4 + 3] = 255;
                    }
                    for x in div_end..right_shadow_end {
                        dst_row[x * 4] = (drow[x * 3] as u16 * 45 / 100) as u8;
                        dst_row[x * 4 + 1] = (drow[x * 3 + 1] as u16 * 45 / 100) as u8;
                        dst_row[x * 4 + 2] = (drow[x * 3 + 2] as u16 * 45 / 100) as u8;
                        dst_row[x * 4 + 3] = 255;
                    }
                    for x in right_shadow_end..w_usize {
                        dst_row[x * 4] = drow[x * 3];
                        dst_row[x * 4 + 1] = drow[x * 3 + 1];
                        dst_row[x * 4 + 2] = drow[x * 3 + 2];
                        dst_row[x * 4 + 3] = 255;
                    }
                }
            });
        }
    }

    RgbaFrame {
        width: w,
        height: h,
        data: Arc::new(rgba),
    }
}

/// 快速采样估算背景高频残差标准差与鸟体边缘梯度保持率（耗时 `< 0.5 ms`）。
fn measure_denoise_telemetry(
    orig_rgb: &RgbImage,
    denoised_rgb: &RgbImage,
    subjects: &[BBox],
) -> (f64, f64, f64) {
    let (w, h) = orig_rgb.dimensions();
    if w < 8 || h < 8 || orig_rgb.dimensions() != denoised_rgb.dimensions() {
        return (0.0, 0.0, 100.0);
    }
    let w_usize = w as usize;
    let oraw = orig_rgb.as_raw();
    let draw = denoised_rgb.as_raw();
    let luma_at = |raw: &[u8], x: usize, y: usize| -> f64 {
        let i = (y * w_usize + x) * 3;
        0.299 * raw[i] as f64 + 0.587 * raw[i + 1] as f64 + 0.114 * raw[i + 2] as f64
    };

    let step = ((w.max(h) / 160).max(2)) as usize;
    let mut bg_lap_before_sq = 0.0f64;
    let mut bg_lap_after_sq = 0.0f64;
    let mut bg_cnt = 0usize;
    let mut edge_before_sum = 0.0f64;
    let mut edge_after_sum = 0.0f64;
    let mut edge_cnt = 0usize;

    let mut y = 2usize;
    while y + 2 < h as usize {
        let ny = y as f32 / h as f32;
        let mut x = 2usize;
        while x + 2 < w as usize {
            let nx = x as f32 / w as f32;
            let in_bird = subjects
                .iter()
                .any(|b| nx >= b.x1 && nx <= b.x2 && ny >= b.y1 && ny <= b.y2);
            if !in_bird {
                // 二阶拉普拉斯高频噪点估计（剥离平滑背景渐变，纯粹反映像素噪点强度）
                let c0 = luma_at(oraw, x, y);
                let lap0 = c0
                    - 0.25
                        * (luma_at(oraw, x - 1, y)
                            + luma_at(oraw, x + 1, y)
                            + luma_at(oraw, x, y - 1)
                            + luma_at(oraw, x, y + 1));
                let c1 = luma_at(draw, x, y);
                let lap1 = c1
                    - 0.25
                        * (luma_at(draw, x - 1, y)
                            + luma_at(draw, x + 1, y)
                            + luma_at(draw, x, y - 1)
                            + luma_at(draw, x, y + 1));
                bg_lap_before_sq += lap0 * lap0;
                bg_lap_after_sq += lap1 * lap1;
                bg_cnt += 1;
            } else {
                let gx0 = (luma_at(oraw, x + 1, y) - luma_at(oraw, x - 1, y)).abs();
                let gy0 = (luma_at(oraw, x, y + 1) - luma_at(oraw, x, y - 1)).abs();
                let g0 = gx0.max(gy0);
                if g0 >= 32.0 {
                    let gx1 = (luma_at(draw, x + 1, y) - luma_at(draw, x - 1, y)).abs();
                    let gy1 = (luma_at(draw, x, y + 1) - luma_at(draw, x, y - 1)).abs();
                    edge_before_sum += g0;
                    edge_after_sum += gx1.max(gy1);
                    edge_cnt += 1;
                }
            }
            x += step;
        }
        y += step;
    }

    let sigma_before = if bg_cnt > 0 {
        (bg_lap_before_sq / bg_cnt as f64).sqrt()
    } else {
        0.0
    };
    let sigma_after = if bg_cnt > 0 {
        (bg_lap_after_sq / bg_cnt as f64).sqrt()
    } else {
        0.0
    };
    let edge_retention = if edge_cnt > 0 && edge_before_sum > 1e-3 {
        ((edge_after_sum / edge_before_sum) * 100.0).clamp(0.0, 130.0)
    } else {
        100.0
    };
    (sigma_before, sigma_after, edge_retention)
}

fn encode_jpeg_data_uri(img: &RgbImage, quality: u8) -> Result<String, String> {
    let mut bytes = Vec::with_capacity(24 * 1024);
    let mut cursor = Cursor::new(&mut bytes);
    let mut encoder = JpegEncoder::new_with_quality(&mut cursor, quality);
    encoder
        .encode_image(img)
        .map_err(|e| format!("编码放大镜 JPEG 失败: {e}"))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:image/jpeg;base64,{b64}"))
}

fn nearest_upscale_to(src: &RgbImage, dst_w: u32, dst_h: u32) -> RgbImage {
    let (sw, sh) = src.dimensions();
    if sw == dst_w && sh == dst_h {
        return src.clone();
    }
    if sw == 0 || sh == 0 {
        return RgbImage::new(dst_w, dst_h);
    }
    RgbImage::from_fn(dst_w, dst_h, |x, y| {
        let sx = ((x * sw) / dst_w).min(sw - 1);
        let sy = ((y * sh) / dst_h).min(sh - 1);
        *src.get_pixel(sx, sy)
    })
}

fn build_loupe_split_image(before: &RgbImage, after: &RgbImage) -> RgbImage {
    let (w, h) = before.dimensions();
    let mid = w / 2;
    let div0 = mid.saturating_sub(1);
    let div1 = mid.min(w.saturating_sub(1));
    RgbImage::from_fn(w, h, |x, y| {
        if x == div0 || x == div1 {
            Rgb([238, 245, 241])
        } else if x < div0 {
            *before.get_pixel(x, y)
        } else {
            *after.get_pixel(x, y)
        }
    })
}

// ============================================================================
// 5. SCUNet 模型流式下载器（64KB chunk + `.part` 原子重命名 + 随时取消）
// ============================================================================

struct ModelDownloadTracker {
    downloading: AtomicBool,
    cancel: Mutex<Arc<AtomicBool>>,
    variant: Mutex<Option<String>>,
    downloaded_bytes: AtomicU64,
    total_bytes: AtomicU64,
    current_file: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
}

impl ModelDownloadTracker {
    fn new() -> Self {
        Self {
            downloading: AtomicBool::new(false),
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            variant: Mutex::new(None),
            downloaded_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            current_file: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }
}

static MODEL_DOWNLOAD: LazyLock<ModelDownloadTracker> = LazyLock::new(ModelDownloadTracker::new);

fn download_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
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

fn stream_download_file(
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
        fs::create_dir_all(parent).map_err(|e| format!("创建模型目录失败: {e}"))?;
    }
    let mut resp = agent
        .get(url)
        .header("User-Agent", "Pitta/0.3.3 (DenoiseStudio)")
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
        return Err(format!("刷新下载文件失败: {e}"));
    }
    drop(out_file);
    Ok(written)
}

fn files_for_download_variant(variant: &str) -> Vec<(&'static str, u64, u64)> {
    match variant {
        "gan" => vec![
            (SCUNET_GAN_ONNX_FILE, EST_SCUNET_ONNX_BYTES, 32),
            (SCUNET_GAN_DATA_FILE, EST_SCUNET_DATA_BYTES, 16),
        ],
        "both" => vec![
            (SCUNET_PSNR_ONNX_FILE, EST_SCUNET_ONNX_BYTES, 32),
            (SCUNET_PSNR_DATA_FILE, EST_SCUNET_DATA_BYTES, 16),
            (SCUNET_GAN_ONNX_FILE, EST_SCUNET_ONNX_BYTES, 32),
            (SCUNET_GAN_DATA_FILE, EST_SCUNET_DATA_BYTES, 16),
        ],
        _ => vec![
            (SCUNET_PSNR_ONNX_FILE, EST_SCUNET_ONNX_BYTES, 32),
            (SCUNET_PSNR_DATA_FILE, EST_SCUNET_DATA_BYTES, 16),
        ],
    }
}

fn run_background_scunet_download(
    cfg: DenoiseModelConfig,
    variant: String,
    model_dir: PathBuf,
    cancel: Arc<AtomicBool>,
) {
    let agent = download_http_agent();
    let files = files_for_download_variant(&variant);
    let mut sizes: Vec<u64> = files.iter().map(|&(_, est, _)| est).collect();
    let init_total: u64 = sizes.iter().sum();
    MODEL_DOWNLOAD.total_bytes.store(init_total, Ordering::Release);
    MODEL_DOWNLOAD.downloaded_bytes.store(0, Ordering::Release);

    let mut completed_bytes = 0u64;
    for (idx, &(rel_file, _, min_valid)) in files.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            cleanup_part_files(&model_dir);
            *MODEL_DOWNLOAD.current_file.lock() = None;
            MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
            return;
        }
        *MODEL_DOWNLOAD.current_file.lock() = Some(rel_file.to_owned());
        let url = match cfg.resolve_download_url(rel_file) {
            Ok(u) => u,
            Err(err) => {
                *MODEL_DOWNLOAD.last_error.lock() = Some(err);
                *MODEL_DOWNLOAD.current_file.lock() = None;
                MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
                return;
            }
        };
        let dest_path = model_dir.join(rel_file);
        let part_path = part_path_for(&dest_path);

        let dl_res = stream_download_file(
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
                MODEL_DOWNLOAD
                    .downloaded_bytes
                    .store(sum_done, Ordering::Release);
                MODEL_DOWNLOAD
                    .total_bytes
                    .store(sum_total.max(sum_done), Ordering::Release);
            },
        );

        let written = match dl_res {
            Ok(w) => w,
            Err(msg) if msg == "CANCELLED" => {
                cleanup_part_files(&model_dir);
                *MODEL_DOWNLOAD.current_file.lock() = None;
                MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
                return;
            }
            Err(err) => {
                let _ = fs::remove_file(&part_path);
                *MODEL_DOWNLOAD.last_error.lock() = Some(format!("{rel_file}: {err}"));
                *MODEL_DOWNLOAD.current_file.lock() = None;
                MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
                return;
            }
        };

        if let Err(v_err) = validate_binary_model_file(&part_path, min_valid) {
            let _ = fs::remove_file(&part_path);
            *MODEL_DOWNLOAD.last_error.lock() = Some(v_err);
            *MODEL_DOWNLOAD.current_file.lock() = None;
            MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
            return;
        }
        if let Err(e) = fs::rename(&part_path, &dest_path) {
            let _ = fs::remove_file(&part_path);
            *MODEL_DOWNLOAD.last_error.lock() = Some(format!("原子落盘 {rel_file} 失败: {e}"));
            *MODEL_DOWNLOAD.current_file.lock() = None;
            MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
            return;
        }
        sizes[idx] = written;
        completed_bytes += written;
        let sum_total: u64 = sizes.iter().sum();
        MODEL_DOWNLOAD
            .downloaded_bytes
            .store(completed_bytes, Ordering::Release);
        MODEL_DOWNLOAD
            .total_bytes
            .store(sum_total.max(completed_bytes), Ordering::Release);
    }

    photo_plugin::broker::notify_plugin_released(DENOISE_LEGACY_ID, &model_dir);
    *MODEL_DOWNLOAD.last_error.lock() = None;
    *MODEL_DOWNLOAD.current_file.lock() = None;
    MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
}

// ============================================================================
// 6. `DenoiseStudioApi` 核心业务方法实现
// ============================================================================

pub fn status_json() -> JsonValue {
    let cfg = load_model_config();
    let model_dir = denoise_model_dir();
    let downloading = MODEL_DOWNLOAD.downloading.load(Ordering::Acquire);
    let dl_variant = MODEL_DOWNLOAD.variant.lock().clone();
    let psnr_ready =
        (!downloading || dl_variant.as_deref() == Some("gan"))
            && is_scunet_variant_installed(&model_dir, "psnr");
    let gan_ready =
        (!downloading || dl_variant.as_deref() == Some("psnr"))
            && is_scunet_variant_installed(&model_dir, "gan");

    let dl_bytes = MODEL_DOWNLOAD.downloaded_bytes.load(Ordering::Acquire);
    let tot_bytes = MODEL_DOWNLOAD.total_bytes.load(Ordering::Acquire);
    let dl_pct = if downloading {
        if tot_bytes > 0 {
            (((dl_bytes as f64 / tot_bytes as f64) * 100.0).clamp(0.0, 99.9) * 10.0).round() / 10.0
        } else {
            0.0
        }
    } else if psnr_ready || gan_ready {
        100.0
    } else {
        0.0
    };
    let current_file = if downloading {
        MODEL_DOWNLOAD.current_file.lock().clone()
    } else {
        None
    };
    let download_error = MODEL_DOWNLOAD.last_error.lock().clone();
    let has_clipboard = RECIPE_CLIPBOARD.lock().is_some();

    let snap = with_store(|store| {
        store.read(|state: &State| {
            let ext_ready = state.plugin_capabilities.has_image_denoisers
                || state
                    .plugin_capabilities
                    .has_point(photo_plugin::ExtensionPointId::EnhanceDenoiser);
            let active = state
                .primary_selected_meta()
                .or_else(|| state.display_order.first().and_then(|&idx| state.items.get(idx)))
                .cloned();
            let denoising = state.is_denoising;
            let done_tiles = state.denoise_done_tiles;
            let total_tiles = state.denoise_total_tiles;
            let active_preview_path = state.denoised_preview.as_ref().map(|p| p.path.clone());
            let active_preview_dims = state.denoised_preview.as_ref().map(|p| p.output_dims);
            (
                ext_ready,
                active,
                denoising,
                done_tiles,
                total_tiles,
                active_preview_path,
                active_preview_dims,
            )
        })
    });

    let (
        external_plugin_ready,
        active_opt,
        denoising,
        done_tiles,
        total_tiles,
        active_preview_path,
        active_preview_dims,
    ) = snap;

    let (
        has_photo,
        path_str,
        file_name,
        is_non_image,
        width,
        height,
        iso,
        shutter,
        aperture,
        is_raw,
        subject_count,
        has_focus_point,
        has_active_preview,
        recipe,
    ) = match active_opt {
        Some(meta) => {
            let p = meta.primary_path.clone();
            let fname = meta.display_name();
            let non_img = meta.is_non_image();
            let raw_flag = pitta_tasks::source_file_of_path(&p, meta.file_size)
                .is_some_and(|sf| matches!(sf.format, ImageFormat::Raw(_)))
                || ImageFormat::is_raw_extension(&meta.primary_format);
            let active_prev = active_preview_path.as_deref() == Some(p.as_str());
            let cached_dims = BAKED_PHOTO_CACHE
                .lock()
                .as_ref()
                .filter(|c| c.path == p)
                .map(|c| c.orig_rgb.dimensions());
            let (w, h) = match (meta.image_width, meta.image_height) {
                (Some(mw), Some(mh)) if mw > 0 && mh > 0 => (mw, mh),
                _ => active_preview_dims
                    .filter(|_| active_prev)
                    .or(cached_dims)
                    .unwrap_or((0, 0)),
            };
            let subj_cnt = if !meta.subjects.is_empty() {
                meta.subjects.len()
            } else if meta.taxon_bbox.is_some() {
                1
            } else {
                0
            };
            let rec = load_recipe_for_photo(&p, psnr_ready);
            (
                true,
                Some(p),
                fname,
                non_img,
                w,
                h,
                meta.iso,
                meta.exposure_time.clone(),
                meta.f_number.clone(),
                raw_flag,
                subj_cnt,
                meta.focus_point.is_some(),
                active_prev,
                rec,
            )
        }
        None => (
            false,
            None,
            String::new(),
            false,
            0,
            0,
            None,
            None,
            None,
            false,
            0,
            false,
            false,
            DenoiseRecipe::default_for_env(psnr_ready),
        ),
    };

    let progress_pct = if denoising {
        if total_tiles > 0 {
            (((done_tiles as f64 / total_tiles as f64) * 100.0).clamp(0.0, 99.9) * 10.0).round()
                / 10.0
        } else {
            0.0
        }
    } else if has_active_preview {
        100.0
    } else {
        0.0
    };

    json!({
        "ok": true,
        "hasPhoto": has_photo,
        "path": path_str,
        "fileName": file_name,
        "isNonImage": is_non_image,
        "width": width,
        "height": height,
        "iso": iso,
        "shutter": shutter,
        "aperture": aperture,
        "isRaw": is_raw,
        "subjectCount": subject_count,
        "hasFocusPoint": has_focus_point,
        "hasActivePreview": has_active_preview,
        "hasDenoisedPreview": has_active_preview,
        "denoising": denoising,
        "doneTiles": done_tiles,
        "totalTiles": total_tiles,
        "progressPct": progress_pct,
        "recipe": recipe.to_json_value(),
        "compareMode": recipe.compare_mode,
        "splitRatio": recipe.split_ratio,
        "hasClipboard": has_clipboard,
        "denoiseRevision": denoise_frame_revision(),
        "psnrReady": psnr_ready,
        "ganReady": gan_ready,
        "externalPluginReady": external_plugin_ready,
        "downloading": downloading,
        "downloadVariant": dl_variant,
        "downloadProgressPct": dl_pct,
        "downloadedBytes": dl_bytes,
        "totalBytes": tot_bytes,
        "currentFile": current_file,
        "downloadError": download_error,
        "sourcePreset": cfg.source_preset,
        "baseUrl": cfg.base_url,
        "modelDir": clean_display_path(&model_dir),
    })
}

pub fn render_loupe_json(request: Option<JsonValue>) -> JsonValue {
    let started_at = Instant::now();
    let parsed = match request {
        Some(v) => match parse_json_param(v) {
            Ok(p) => p,
            Err(msg) => return json!({ "ok": false, "error": msg }),
        },
        None => json!({}),
    };

    let ctx = match read_active_photo_context() {
        Ok(c) => c,
        Err(msg) => {
            return json!({
                "ok": false,
                "hasPhoto": false,
                "beforeDataUri": JsonValue::Null,
                "afterDataUri": JsonValue::Null,
                "splitDataUri": JsonValue::Null,
                "error": msg,
            });
        }
    };
    let baked = match ensure_baked_photo(&ctx) {
        Ok(b) => b,
        Err(msg) => {
            return json!({
                "ok": false,
                "hasPhoto": true,
                "beforeDataUri": JsonValue::Null,
                "afterDataUri": JsonValue::Null,
                "splitDataUri": JsonValue::Null,
                "error": msg,
            });
        }
    };

    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let mut recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    if parsed.get("recipe").is_some()
        || parsed
            .as_object()
            .is_some_and(|o| o.contains_key("luminance") || o.contains_key("preset"))
    {
        recipe.apply_patch(&parsed, ctx.meta.iso);
    }

    let obj = parsed.as_object();
    let zoom_raw = obj
        .and_then(|o| read_num(o, "zoom"))
        .map(|v| v.round() as i32)
        .unwrap_or(1);
    let zoom: u32 = if zoom_raw == 2 || zoom_raw >= 150 { 2 } else { 1 };

    let explicit_cx = obj.and_then(|o| read_num(o, "centerX"));
    let explicit_cy = obj.and_then(|o| read_num(o, "centerY"));
    let target = obj
        .and_then(|o| o.get("target"))
        .and_then(JsonValue::as_str)
        .unwrap_or(if explicit_cx.is_some() && explicit_cy.is_some() {
            "custom"
        } else {
            "eye_focus"
        });

    let (cx_norm, cy_norm) = match target {
        "plumage" => {
            if let Some(b) = baked.subjects_proj.first() {
                (0.5 * (b.x1 + b.x2), 0.5 * (b.y1 + b.y2))
            } else {
                (0.50, 0.50)
            }
        }
        "background" => baked.bg_center,
        "custom" => (
            explicit_cx.unwrap_or(0.5).clamp(0.0, 1.0),
            explicit_cy.unwrap_or(0.5).clamp(0.0, 1.0),
        ),
        _ => {
            if let Some(fp) = baked.focus_proj {
                fp
            } else if let Some(b) = baked.subjects_proj.first() {
                (0.5 * (b.x1 + b.x2), (b.y1 + 0.25 * (b.y2 - b.y1)).clamp(0.0, 1.0))
            } else {
                (0.50, 0.38)
            }
        }
    };

    let (img_w, img_h) = baked.orig_rgb.dimensions();
    let patch_w = ((LOUPE_OUT_W / zoom).max(1)).min(img_w);
    let patch_h = ((LOUPE_OUT_H / zoom).max(1)).min(img_h);
    let center_px = (cx_norm * img_w as f32).round() as i64;
    let center_py = (cy_norm * img_h as f32).round() as i64;
    let x0 = (center_px - (patch_w as i64 / 2)).clamp(0, (img_w - patch_w) as i64) as u32;
    let y0 = (center_py - (patch_h as i64 / 2)).clamp(0, (img_h - patch_h) as i64) as u32;

    let before_crop = image::imageops::crop_imm(&*baked.orig_rgb, x0, y0, patch_w, patch_h).to_image();

    // 若当前照片在内存中已有匹配的 SCUNet 神经网络推理缓存，放大镜直接裁剪融合，否则零延迟使用光学预览
    let neural_patch = PREVIEW_BUFFERS_CACHE.lock().as_ref().and_then(|c| {
        if c.path == ctx.meta.primary_path
            && c.adjust_hash == ctx.adjust_hash
            && recipe.engine != "optical"
            && c.neural_engine.as_deref() == Some(recipe.engine.as_str())
        {
            c.neural_base_rgb.as_ref().map(|nb| {
                image::imageops::crop_imm(&**nb, x0, y0, patch_w, patch_h).to_image()
            })
        } else {
            None
        }
    });
    let used_neural = neural_patch.is_some();

    let viewport = NormalizedViewport {
        x0: x0 as f32 / img_w.max(1) as f32,
        y0: y0 as f32 / img_h.max(1) as f32,
        w: patch_w as f32 / img_w.max(1) as f32,
        h: patch_h as f32 / img_h.max(1) as f32,
    };
    let after_crop = denoise_birding_rgb(
        &before_crop,
        neural_patch.as_ref(),
        &recipe,
        &baked.subjects_proj,
        baked.focus_proj,
        viewport,
    );

    let before_out = nearest_upscale_to(&before_crop, LOUPE_OUT_W, LOUPE_OUT_H);
    let after_out = nearest_upscale_to(&after_crop, LOUPE_OUT_W, LOUPE_OUT_H);
    let split_out = build_loupe_split_image(&before_out, &after_out);

    let before_uri = match encode_jpeg_data_uri(&before_out, 92) {
        Ok(u) => u,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let after_uri = match encode_jpeg_data_uri(&after_out, 92) {
        Ok(u) => u,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let split_uri = match encode_jpeg_data_uri(&split_out, 92) {
        Ok(u) => u,
        Err(e) => return json!({ "ok": false, "error": e }),
    };

    json!({
        "ok": true,
        "hasPhoto": true,
        "path": ctx.meta.primary_path,
        "target": target,
        "centerX": (x0 as f32 + 0.5 * patch_w as f32) / img_w.max(1) as f32,
        "centerY": (y0 as f32 + 0.5 * patch_h as f32) / img_h.max(1) as f32,
        "zoom": zoom,
        "width": LOUPE_OUT_W,
        "height": LOUPE_OUT_H,
        "usedNeuralCache": used_neural,
        "elapsedMs": started_at.elapsed().as_millis() as u64,
        "beforeDataUri": before_uri,
        "afterDataUri": after_uri,
        "splitDataUri": split_uri,
    })
}

/// 当当前照片已激活主画布降噪预览时，从内存缓存重新合成（支持滑块实时精修与卷帘秒切）。
fn recomposite_active_preview_if_present(
    photo_path: &str,
    recipe: &DenoiseRecipe,
    rerun_dsp_if_needed: bool,
) -> bool {
    let active_matches = with_store(|store| {
        store.read(|s| {
            s.denoised_preview
                .as_ref()
                .is_some_and(|p| p.path == photo_path)
        })
    });
    if !active_matches {
        return false;
    }

    let cached_opt = PREVIEW_BUFFERS_CACHE
        .lock()
        .as_ref()
        .filter(|c| c.path == photo_path)
        .cloned();
    let Some(mut cached) = cached_opt else {
        return false;
    };

    let want_sig = recipe.dsp_signature();
    if rerun_dsp_if_needed && cached.dsp_signature != want_sig {
        if let Ok(ctx) = read_active_photo_context()
            && ctx.meta.primary_path == photo_path
            && let Ok(baked) = ensure_baked_photo(&ctx)
        {
            let neural_ref = if recipe.engine != "optical"
                && cached.neural_engine.as_deref() == Some(recipe.engine.as_str())
            {
                cached.neural_base_rgb.as_deref()
            } else {
                None
            };
            let new_denoised = denoise_birding_rgb(
                &cached.orig_rgb,
                neural_ref,
                recipe,
                &baked.subjects_proj,
                baked.focus_proj,
                NormalizedViewport::FULL,
            );
            cached.denoised_rgb = Arc::new(new_denoised);
            cached.dsp_signature = want_sig;
            *PREVIEW_BUFFERS_CACHE.lock() = Some(cached.clone());
        }
    }

    let frame = composite_preview_rgba(
        &cached.orig_rgb,
        &cached.denoised_rgb,
        &recipe.compare_mode,
        recipe.split_ratio,
    );
    let compare_orig = normalize_compare_mode(&recipe.compare_mode) == "before";
    let (w, h) = (frame.width, frame.height);
    let preview = pitta_state::state::DenoisedPreview {
        path: photo_path.to_owned(),
        plugin_id: cached.plugin_id.clone(),
        plugin_name: cached.plugin_name.clone(),
        frame,
        cropped_dims: cached.cropped_dims,
        output_dims: (w, h),
        elapsed_ms: cached.elapsed_ms,
    };
    bump_denoise_frame_revision();
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, move |state| {
            state.denoised_preview = Some(preview);
            state.denoise_compare_original = compare_orig;
            let mut ap = Applied::domain(RevisionDomain::Preview);
            ap.insert(RevisionDomain::View);
            ((), ap)
        });
    });
    true
}

pub fn set_recipe_json(request: JsonValue) -> JsonValue {
    let parsed = match parse_json_param(request) {
        Ok(v) => v,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let Ok(ctx) = read_active_photo_context() else {
        return json!({ "ok": false, "error": "当前未选择可降噪的照片" });
    };
    let mut recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    recipe.apply_patch(&parsed, ctx.meta.iso);
    let recipe = recipe.sanitized();
    persist_recipe_for_photo(&ctx.meta.primary_path, &recipe);
    let recomposited = recomposite_active_preview_if_present(&ctx.meta.primary_path, &recipe, true);

    let mut out = status_json();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("recomposited".into(), JsonValue::from(recomposited));
    }
    out
}

pub fn reset_recipe_json() -> JsonValue {
    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let Ok(ctx) = read_active_photo_context() else {
        return json!({ "ok": false, "error": "当前未选择可降噪的照片" });
    };
    let recipe = DenoiseRecipe::default_for_env(psnr_ready);
    persist_recipe_for_photo(&ctx.meta.primary_path, &recipe);
    let recomposited = recomposite_active_preview_if_present(&ctx.meta.primary_path, &recipe, true);
    let loupe = render_loupe_json(None);
    let st = status_json();
    let mut out = st.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("recomposited".into(), JsonValue::from(recomposited));
        obj.insert("status".into(), st);
        obj.insert("loupe".into(), loupe);
    }
    out
}

pub fn auto_match_iso_json(request: Option<JsonValue>) -> JsonValue {
    let parsed = match request {
        Some(v) => parse_json_param(v).unwrap_or_else(|_| json!({})),
        None => json!({}),
    };
    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let ctx = match read_active_photo_context() {
        Ok(c) => c,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let explicit_iso = parsed
        .as_object()
        .and_then(|o| read_num(o, "iso"))
        .map(|v| v.round().max(50.0) as u32);
    let effective_iso = explicit_iso.or(ctx.meta.iso).unwrap_or(3200);

    let mut recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    recipe.apply_iso_auto(effective_iso);
    let recipe = recipe.sanitized();
    persist_recipe_for_photo(&ctx.meta.primary_path, &recipe);
    let recomposited = recomposite_active_preview_if_present(&ctx.meta.primary_path, &recipe, true);
    let loupe = render_loupe_json(None);
    let st = status_json();

    let mut out = st.clone();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("matchedIso".into(), JsonValue::from(effective_iso));
        obj.insert("recomposited".into(), JsonValue::from(recomposited));
        obj.insert("status".into(), st);
        obj.insert("loupe".into(), loupe);
    }
    out
}

pub fn set_compare_json(request: JsonValue) -> JsonValue {
    let parsed = match parse_json_param(request) {
        Ok(v) => v,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let ctx = match read_active_photo_context() {
        Ok(c) => c,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let mut recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    if let Some(obj) = parsed.as_object() {
        if let Some(cm) = obj.get("compareMode").and_then(JsonValue::as_str) {
            recipe.compare_mode = normalize_compare_mode(cm).to_owned();
        }
        if let Some(sr) = read_num(obj, "splitRatio") {
            recipe.split_ratio = clamp_split_ratio(sr);
        }
    }
    let recipe = recipe.sanitized();
    persist_recipe_for_photo(&ctx.meta.primary_path, &recipe);

    let updated = recomposite_active_preview_if_present(&ctx.meta.primary_path, &recipe, false);
    if !updated {
        let compare_orig = recipe.compare_mode == "before";
        bump_denoise_frame_revision();
        with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::User, move |state| {
                state.denoise_compare_original = compare_orig;
                let mut ap = Applied::domain(RevisionDomain::Preview);
                ap.insert(RevisionDomain::View);
                ((), ap)
            });
        });
    }
    status_json()
}

pub fn clear_preview_json() -> JsonValue {
    *PREVIEW_BUFFERS_CACHE.lock() = None;
    bump_denoise_frame_revision();
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.denoised_preview = None;
            state.denoise_compare_original = false;
            let text = "已还原常规预览".to_owned();
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::Preview);
            ap.insert(RevisionDomain::View);
            ap.push_notice(Notice::Status { text });
            ((), ap)
        });
    });
    status_json()
}

pub fn cancel_preview_json() -> JsonValue {
    let _ = crate::tasks::cancel_denoise_task();
    status_json()
}

/// 通过 `photo-inference-broker` 调用已下载的独立 SCUNet（PSNR / GAN）模型执行分块神经网络降噪。
fn run_scunet_via_broker(
    model_dir: &Path,
    model_file: &str,
    img: &RgbImage,
    cancel: &Arc<AtomicBool>,
    mut on_tile_progress: impl FnMut(u32, u32),
) -> Result<RgbImage, String> {
    use std::sync::mpsc::RecvTimeoutError;

    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("图像尺寸不能为 0".to_owned());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".to_owned());
    }

    let mut png_bytes = Vec::new();
    {
        let mut cursor = Cursor::new(&mut png_bytes);
        image::DynamicImage::ImageRgb8(img.clone())
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| format!("编码降噪输入 PNG 失败: {e}"))?;
    }
    let image_png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    on_tile_progress(0, 1);

    let (tx, rx) = std::sync::mpsc::channel();
    let task = photo_plugin::broker::InferenceTask::new(DENOISE_LEGACY_ID, tx);
    let params = json!({
        "mode": "denoise",
        "model_file": model_file,
        "image_png_b64": image_png_b64,
        "width": w,
        "height": h,
        "strength": 1.0,
        "task_id": task.task_id(),
    });

    let mut cancel_sent = false;
    let mut last_progress: Option<(u32, u32)> = None;
    let rpc_result = std::thread::scope(|scope| {
        let handle = scope.spawn(move || {
            photo_plugin::broker::handle_inference(
                DENOISE_LEGACY_ID,
                model_dir,
                "host.inference.vision.denoise",
                params,
            )
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(p) => {
                    let done = p.current as u32;
                    let total = p.total.max(1) as u32;
                    last_progress = Some((done, total));
                    on_tile_progress(done, total);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            if cancel.load(Ordering::Acquire) && !cancel_sent {
                task.cancel();
                cancel_sent = true;
            }
            if handle.is_finished() {
                while let Ok(p) = rx.try_recv() {
                    let done = p.current as u32;
                    let total = p.total.max(1) as u32;
                    last_progress = Some((done, total));
                    on_tile_progress(done, total);
                }
                break;
            }
        }
        match handle.join() {
            Ok(res) => res,
            Err(_) => Err("推理请求线程异常退出".to_owned()),
        }
    });

    let val = match rpc_result {
        Ok(v) => v,
        Err(msg) => {
            if cancel_sent
                || cancel.load(Ordering::Acquire)
                || msg.to_ascii_lowercase().contains("cancel")
                || msg.contains("取消")
            {
                return Err("CANCELLED".to_owned());
            }
            return Err(msg);
        }
    };
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".to_owned());
    }
    let b64_out = val
        .get("image_png_b64")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "推理服务未返回 image_png_b64".to_owned())?;
    let out_bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_out)
        .map_err(|e| format!("解码降噪输出 PNG Base64 失败: {e}"))?;
    let decoded = image::load_from_memory(&out_bytes)
        .map_err(|e| format!("解码降噪输出 PNG 失败: {e}"))?
        .to_rgb8();
    if decoded.dimensions() != (w, h) {
        return Err(format!(
            "SCUNet 输出尺寸不匹配: 期望 {w}x{h}，实际 {}x{}",
            decoded.width(),
            decoded.height()
        ));
    }
    let final_tot = last_progress.map(|(_, t)| t.max(1)).unwrap_or(1);
    if last_progress != Some((final_tot, final_tot)) {
        on_tile_progress(final_tot, final_tot);
    }
    Ok(decoded)
}

pub fn apply_preview_json(request: Option<JsonValue>) -> JsonValue {
    let parsed = match request {
        Some(v) => match parse_json_param(v) {
            Ok(p) => p,
            Err(msg) => return json!({ "ok": false, "error": msg }),
        },
        None => json!({}),
    };

    let already_running = with_store(|store| store.read(|s| s.is_denoising));
    if already_running {
        return json!({ "ok": false, "error": "降噪任务正在进行中" });
    }

    let ctx = match read_active_photo_context() {
        Ok(c) => c,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };

    let model_dir = denoise_model_dir();
    let psnr_ready = is_scunet_variant_installed(&model_dir, "psnr");
    let gan_ready = is_scunet_variant_installed(&model_dir, "gan");

    let mut recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    if parsed.as_object().is_some_and(|o| !o.is_empty()) {
        recipe.apply_patch(&parsed, ctx.meta.iso);
        recipe = recipe.sanitized();
        persist_recipe_for_photo(&ctx.meta.primary_path, &recipe);
    }

    let fallback_optical = parsed
        .get("fallbackOptical")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);
    let force_sync = parsed
        .get("sync")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);

    let neural_model_file = match recipe.engine.as_str() {
        "scunet_psnr" if psnr_ready => Some((
            SCUNET_PSNR_ONNX_FILE,
            "scunet_psnr",
            "DeepPRIME 均衡 (SCUNet PSNR)",
        )),
        "scunet_gan" if gan_ready => Some((
            SCUNET_GAN_ONNX_FILE,
            "scunet_gan",
            "DeepPRIME XD 羽丝 (SCUNet GAN)",
        )),
        _ => None,
    };

    if recipe.engine != "optical" && neural_model_file.is_none() && !fallback_optical {
        return json!({
            "ok": false,
            "needsModelDownload": true,
            "error": "所选 SCUNet AI 模型尚未下载，请先下载模型或切换光学实时引擎",
        });
    }

    // 1. 光学快速路径（或 AI 模型未下载时的光学回退，或显式 `sync: true`）：~35-45ms 即时合成上屏
    if neural_model_file.is_none() || force_sync {
        let started_at = Instant::now();
        let baked = match ensure_baked_photo(&ctx) {
            Ok(b) => b,
            Err(msg) => return json!({ "ok": false, "error": msg }),
        };

        let mut neural_arc: Option<Arc<RgbImage>> = None;
        let mut engine_used = "optical";
        let mut plugin_label = "观鸟光学羽丝降噪";

        if let Some((mfile, eng_id, label)) = neural_model_file {
            let cancel = Arc::new(AtomicBool::new(false));
            match run_scunet_via_broker(&model_dir, mfile, &baked.orig_rgb, &cancel, |_, _| {}) {
                Ok(n_img) => {
                    neural_arc = Some(Arc::new(n_img));
                    engine_used = eng_id;
                    plugin_label = label;
                }
                Err(err) if !fallback_optical => {
                    return json!({ "ok": false, "error": err });
                }
                Err(_) => {}
            }
        }

        let denoised_rgb = denoise_birding_rgb(
            &baked.orig_rgb,
            neural_arc.as_deref(),
            &recipe,
            &baked.subjects_proj,
            baked.focus_proj,
            NormalizedViewport::FULL,
        );
        let (sigma_before, sigma_after, edge_retention) =
            measure_denoise_telemetry(&baked.orig_rgb, &denoised_rgb, &baked.subjects_proj);
        let elapsed_ms = started_at.elapsed().as_millis() as u64;

        let denoised_arc = Arc::new(denoised_rgb);
        *PREVIEW_BUFFERS_CACHE.lock() = Some(CachedPreviewBuffers {
            path: ctx.meta.primary_path.clone(),
            adjust_hash: ctx.adjust_hash,
            dsp_signature: recipe.dsp_signature(),
            orig_rgb: Arc::clone(&baked.orig_rgb),
            neural_base_rgb: neural_arc,
            neural_engine: (engine_used != "optical").then(|| engine_used.to_owned()),
            denoised_rgb: Arc::clone(&denoised_arc),
            cropped_dims: baked.cropped_dims,
            plugin_id: DENOISE_LEGACY_ID.to_owned(),
            plugin_name: plugin_label.to_owned(),
            elapsed_ms,
        });

        let frame = composite_preview_rgba(
            &baked.orig_rgb,
            &denoised_arc,
            &recipe.compare_mode,
            recipe.split_ratio,
        );
        let (w, h) = (frame.width, frame.height);
        let compare_orig = recipe.compare_mode == "before";
        let fallback_used = recipe.engine != "optical" && engine_used == "optical";
        let msg = if fallback_used {
            format!("已应用观鸟光学降噪预览：{w}×{h}（{elapsed_ms}ms，下载 AI 模型后可启用 DeepPRIME）")
        } else {
            format!("{plugin_label}完成：{w}×{h}（{elapsed_ms}ms）")
        };

        let preview = pitta_state::state::DenoisedPreview {
            path: ctx.meta.primary_path.clone(),
            plugin_id: DENOISE_LEGACY_ID.to_owned(),
            plugin_name: plugin_label.to_owned(),
            frame,
            cropped_dims: baked.cropped_dims,
            output_dims: (w, h),
            elapsed_ms,
        };

        let rev = bump_denoise_frame_revision();
        with_store(|store| {
            store.apply_with_origin(pitta_state::ChangeOrigin::User, move |state| {
                state.is_denoising = false;
                state.denoise_done_tiles = 0;
                state.denoise_total_tiles = 0;
                state.denoised_preview = Some(preview);
                state.denoise_compare_original = compare_orig;
                state.set_status_message(msg.clone());
                let mut ap = Applied::domain(RevisionDomain::Preview);
                ap.insert(RevisionDomain::View);
                ap.push_notice(Notice::Status { text: msg.clone() });
                ap.push_notice(Notice::Toast {
                    kind: ToastKind::Success,
                    text: msg,
                    ttl_ms: 2800,
                });
                ((), ap)
            });
        });

        let noise_drop_pct = if sigma_before > 1e-6 {
            ((1.0 - sigma_after / sigma_before) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let st = status_json();
        return json!({
            "ok": true,
            "async": false,
            "engineUsed": engine_used,
            "fallbackUsed": fallback_used,
            "hasActivePreview": true,
            "hasDenoisedPreview": true,
            "denoiseRevision": rev,
            "width": w,
            "height": h,
            "elapsedMs": elapsed_ms,
            "beforeBgSigma": sigma_before,
            "afterBgSigma": sigma_after,
            "noiseReductionPct": noise_drop_pct,
            "edgeRetentionPct": edge_retention,
            "status": st,
        });
    }

    // 2. SCUNet 神经网络后台 `TaskKey::Denoise` 分块推理管线（实时上报分块进度、支持取消）
    let (model_file, engine_id, plugin_label) = neural_model_file.expect("checked Some");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);

    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.is_denoising = true;
            state.denoise_done_tiles = 0;
            state.denoise_total_tiles = 1;
            state.denoise_cancel = Arc::clone(&cancel);
            state.denoise_compare_original = false;
            let text = format!("正在运行 {plugin_label}…");
            state.set_status_message(text.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.insert(RevisionDomain::Tasks);
            ap.push_notice(Notice::Status { text });
            ((), ap)
        });
    });

    let wake_hub = current_wake_hub();
    with_service(|service| {
        let board_bg = service.board().clone();
        let path_bg = ctx.meta.primary_path.clone();
        let recipe_bg = recipe.clone();
        let model_dir_bg = model_dir.clone();

        let started = service.clone().start_blocking(TaskKey::Denoise, None, move |task_ctx| {
            let started_at = Instant::now();
            let task_token = task_ctx.cancel_token();
            let check_cancelled = || {
                task_token.is_cancelled() || cancel_worker.load(Ordering::Acquire)
            };

            let outcome = (|| -> Result<pitta_state::state::DenoisedPreview, String> {
                let baked = ensure_baked_photo(&ctx)?;
                if check_cancelled() {
                    cancel_worker.store(true, Ordering::Release);
                    return Err("CANCELLED".to_owned());
                }

                let wake_prog = wake_hub.clone();
                let cancel_prog = Arc::clone(&cancel_worker);
                let tctx_prog = Arc::clone(&task_ctx);
                let neural_rgb = run_scunet_via_broker(
                    &model_dir_bg,
                    model_file,
                    &baked.orig_rgb,
                    &cancel_worker,
                    move |done, total| {
                        let total_safe = total.max(1);
                        tctx_prog.progress(done as u64, Some(total_safe as u64), None);
                        let cref = Arc::clone(&cancel_prog);
                        tctx_prog.commit(move |state| {
                            if !Arc::ptr_eq(&state.denoise_cancel, &cref) {
                                return Applied::none();
                            }
                            state.denoise_done_tiles = done;
                            state.denoise_total_tiles = total_safe;
                            let mut ap = Applied::domain(RevisionDomain::View);
                            ap.insert(RevisionDomain::Tasks);
                            ap
                        });
                        wake_prog.notify_commits();
                    },
                )?;
                if check_cancelled() {
                    return Err("CANCELLED".to_owned());
                }

                let denoised_rgb = denoise_birding_rgb(
                    &baked.orig_rgb,
                    Some(&neural_rgb),
                    &recipe_bg,
                    &baked.subjects_proj,
                    baked.focus_proj,
                    NormalizedViewport::FULL,
                );
                let elapsed_ms = started_at.elapsed().as_millis() as u64;
                let neural_arc = Arc::new(neural_rgb);
                let denoised_arc = Arc::new(denoised_rgb);

                *PREVIEW_BUFFERS_CACHE.lock() = Some(CachedPreviewBuffers {
                    path: path_bg.clone(),
                    adjust_hash: ctx.adjust_hash,
                    dsp_signature: recipe_bg.dsp_signature(),
                    orig_rgb: Arc::clone(&baked.orig_rgb),
                    neural_base_rgb: Some(neural_arc),
                    neural_engine: Some(engine_id.to_owned()),
                    denoised_rgb: Arc::clone(&denoised_arc),
                    cropped_dims: baked.cropped_dims,
                    plugin_id: DENOISE_LEGACY_ID.to_owned(),
                    plugin_name: plugin_label.to_owned(),
                    elapsed_ms,
                });

                let frame = composite_preview_rgba(
                    &baked.orig_rgb,
                    &denoised_arc,
                    &recipe_bg.compare_mode,
                    recipe_bg.split_ratio,
                );
                let (w, h) = (frame.width, frame.height);
                Ok(pitta_state::state::DenoisedPreview {
                    path: path_bg.clone(),
                    plugin_id: DENOISE_LEGACY_ID.to_owned(),
                    plugin_name: plugin_label.to_owned(),
                    frame,
                    cropped_dims: baked.cropped_dims,
                    output_dims: (w, h),
                    elapsed_ms,
                })
            })();

            let final_task_state = match &outcome {
                Ok(_) => TaskState::Succeeded,
                Err(m) if m == "CANCELLED" => TaskState::Cancelled,
                Err(_) => TaskState::Failed,
            };
            let compare_orig = recipe_bg.compare_mode == "before";
            let cancel_chk = Arc::clone(&cancel_worker);
            let task_gen = task_ctx.generation_value();
            bump_denoise_frame_revision();

            task_ctx.commit(move |state| {
                if board_bg.is_current(&TaskKey::Denoise, task_gen) {
                    let _ = board_bg.finish(&TaskKey::Denoise, task_gen, final_task_state, true);
                }
                if !Arc::ptr_eq(&state.denoise_cancel, &cancel_chk) {
                    return Applied::domain(RevisionDomain::Tasks);
                }
                state.is_denoising = false;
                state.denoise_done_tiles = 0;
                state.denoise_total_tiles = 0;
                let mut ap = Applied::domain(RevisionDomain::View);
                ap.insert(RevisionDomain::Tasks);
                match outcome {
                    Ok(preview) => {
                        let secs = preview.elapsed_ms as f32 / 1000.0;
                        let (w, h) = preview.output_dims;
                        let msg = format!("{plugin_label}完成：{w}×{h}（{secs:.1}s）");
                        state.denoised_preview = Some(preview);
                        state.denoise_compare_original = compare_orig;
                        state.set_status_message(msg.clone());
                        ap.insert(RevisionDomain::Preview);
                        ap.push_notice(Notice::Status { text: msg.clone() });
                        ap.push_notice(Notice::Toast {
                            kind: ToastKind::Success,
                            text: msg,
                            ttl_ms: 3000,
                        });
                    }
                    Err(m) if m == "CANCELLED" => {
                        let text = "已取消 AI 降噪".to_owned();
                        state.set_status_message(text.clone());
                        ap.push_notice(Notice::Status { text });
                    }
                    Err(err) => {
                        let text = format!("AI 降噪失败：{err}");
                        state.set_status_message(text.clone());
                        ap.push_notice(Notice::Status { text: text.clone() });
                        ap.push_notice(Notice::Toast {
                            kind: ToastKind::Error,
                            text,
                            ttl_ms: 4500,
                        });
                    }
                }
                ap
            });
            wake_hub.notify_preview();
            wake_hub.notify_commits();
        });

        match started.record() {
            Some(rec) => {
                service.sync_generation(&TaskKey::Denoise);
                json!({
                    "ok": true,
                    "async": true,
                    "engineUsed": engine_id,
                    "generation": rec.generation.get(),
                    "status": status_json(),
                })
            }
            None => {
                with_store(|store| {
                    store.apply(|state| {
                        state.is_denoising = false;
                        ((), Applied::domain(RevisionDomain::View))
                    });
                });
                json!({ "ok": false, "error": "AI 降噪任务已在运行" })
            }
        }
    })
}

fn unique_denoised_copy_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 1..10_000u32 {
        let cand = dir.join(format!("{stem}_{n}.{ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}_{}.{ext}", std::process::id()))
}

pub fn save_copy_json(request: Option<JsonValue>) -> JsonValue {
    let parsed = match request {
        Some(v) => match parse_json_param(v) {
            Ok(p) => p,
            Err(msg) => return json!({ "ok": false, "error": msg }),
        },
        None => json!({}),
    };
    let quality = parsed
        .as_object()
        .and_then(|o| read_num(o, "quality"))
        .map(|q| (q.round() as i32).clamp(60, 100) as u8)
        .unwrap_or(95);

    let ctx = match read_active_photo_context() {
        Ok(c) => c,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let src_path = PathBuf::from(&ctx.meta.primary_path);
    let Some(parent) = src_path.parent().map(Path::to_path_buf) else {
        return json!({ "ok": false, "error": "无法定位原图所在目录" });
    };
    let stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("photo");
    let output_path = unique_denoised_copy_path(&parent, &format!("{stem}_denoised"), "jpg");

    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    let want_sig = recipe.dsp_signature();

    // 若内存已缓存当前照片同配方的完整降噪图（不含分屏线），直接导出；否则即时烘焙全分辨率纯净降噪结果
    let cached_denoised = PREVIEW_BUFFERS_CACHE.lock().as_ref().and_then(|c| {
        if c.path == ctx.meta.primary_path
            && c.adjust_hash == ctx.adjust_hash
            && c.dsp_signature == want_sig
        {
            Some(Arc::clone(&c.denoised_rgb))
        } else {
            None
        }
    });

    let export_rgb: Arc<RgbImage> = match cached_denoised {
        Some(rgb) => rgb,
        None => {
            let full_baked = photo_engine::convert::bake_rgb8_for_denoise(
                &ctx.source,
                &ctx.adjust,
                None,
                None,
            )
            .map_err(|e| format!("解码原图失败: {e}"));
            let baked_img = match full_baked {
                Ok(b) => b.image,
                Err(msg) => return json!({ "ok": false, "error": msg }),
            };
            let subjects_proj: Vec<BBox> = ctx
                .subjects_raw
                .iter()
                .filter_map(|&b| project_bbox_to_crop(b, &ctx.adjust.crop))
                .collect();
            let focus_proj = ctx
                .meta
                .focus_point
                .map(focus_point_center)
                .and_then(|pt| project_point_to_crop(pt, &ctx.adjust.crop));
            Arc::new(denoise_birding_rgb(
                &baked_img,
                None,
                &recipe,
                &subjects_proj,
                focus_proj,
                NormalizedViewport::FULL,
            ))
        }
    };

    let saved = match photo_engine::convert::encode_rgb8_jpeg_to_file(&export_rgb, quality, &output_path) {
        Ok(p) => p,
        Err(e) => return json!({ "ok": false, "error": format!("导出降噪副本失败: {e}") }),
    };

    let file_name = saved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| saved.display().to_string());
    let saved_str = clean_display_path(&saved);
    let msg = format!("已导出纯净降噪副本：{file_name}");

    let saved_for_select = saved_str.clone();
    let should_rescan = with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.pending_select_path = Some(saved_for_select);
            state.set_status_message(msg.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.push_notice(Notice::Status { text: msg.clone() });
            ap.push_notice(Notice::Toast {
                kind: ToastKind::Success,
                text: msg,
                ttl_ms: 3200,
            });
            let in_open_dir = !state.is_scanning
                && state
                    .current_dir
                    .as_deref()
                    .is_some_and(|cur| cur == parent.as_path());
            (in_open_dir, ap)
        })
    });
    if should_rescan {
        let _ = crate::tasks::TaskApi::rescan();
    }

    json!({
        "ok": true,
        "path": saved_str,
        "fileName": file_name,
        "width": export_rgb.width(),
        "height": export_rgb.height(),
    })
}

pub fn copy_recipe_json() -> JsonValue {
    let psnr_ready = is_scunet_variant_installed(&denoise_model_dir(), "psnr");
    let ctx = match read_active_photo_context() {
        Ok(c) => c,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let recipe = load_recipe_for_photo(&ctx.meta.primary_path, psnr_ready);
    *RECIPE_CLIPBOARD.lock() = Some(recipe.clone());

    let msg = format!("已复制「{}」的降噪参数", ctx.meta.display_name());
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.set_status_message(msg.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.push_notice(Notice::Status { text: msg.clone() });
            ap.push_notice(Notice::Toast {
                kind: ToastKind::Info,
                text: msg,
                ttl_ms: 2200,
            });
            ((), ap)
        });
    });

    json!({
        "ok": true,
        "hasClipboard": true,
        "sourcePath": ctx.meta.primary_path,
        "recipe": recipe.to_json_value(),
    })
}

pub fn paste_recipe_json() -> JsonValue {
    let Some(clip) = RECIPE_CLIPBOARD.lock().clone() else {
        return json!({ "ok": false, "error": "剪贴板中尚无降噪参数，请先复制" });
    };

    let (targets, active_primary) = with_store(|store| {
        store.read(|state| {
            let primary = state
                .primary_selected_meta()
                .or_else(|| state.display_order.first().and_then(|&idx| state.items.get(idx)))
                .map(|m| m.primary_path.clone());
            let mut paths = Vec::new();
            if !state.selected_indices.is_empty() {
                for &idx in &state.selected_indices {
                    if let Some(m) = state.items.get(idx)
                        && !m.is_non_image()
                        && !m.primary_path.is_empty()
                    {
                        paths.push(m.primary_path.clone());
                    }
                }
            } else if let Some(p) = primary.clone() {
                paths.push(p);
            }
            (paths, primary)
        })
    });

    if targets.is_empty() {
        return json!({ "ok": false, "error": "请先选择要粘贴降噪参数的照片" });
    }

    for path in &targets {
        persist_recipe_for_photo(path, &clip);
    }
    if let Some(active_p) = active_primary.as_deref()
        && targets.iter().any(|p| p == active_p)
    {
        let _ = recomposite_active_preview_if_present(active_p, &clip, true);
    }

    let count = targets.len();
    let msg = format!("已粘贴降噪参数至 {count} 张照片");
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, |state| {
            state.set_status_message(msg.clone());
            let mut ap = Applied::domain(RevisionDomain::View);
            ap.push_notice(Notice::Status { text: msg.clone() });
            ap.push_notice(Notice::Toast {
                kind: ToastKind::Success,
                text: msg,
                ttl_ms: 2400,
            });
            ((), ap)
        });
    });

    json!({
        "ok": true,
        "pastedCount": count,
        "paths": targets,
        "recipe": clip.to_json_value(),
        "status": status_json(),
    })
}

pub fn configure_model_json(request: JsonValue) -> JsonValue {
    let parsed = match parse_json_param(request) {
        Ok(v) => v,
        Err(msg) => return json!({ "ok": false, "error": msg }),
    };
    let mut cfg = load_model_config();
    if let Err(msg) = cfg.apply_patch(&parsed) {
        return json!({ "ok": false, "error": msg });
    }
    if let Err(msg) = save_model_config(&cfg) {
        return json!({ "ok": false, "error": msg });
    }
    status_json()
}

fn parse_download_variant(parsed: &JsonValue) -> &'static str {
    let raw = parsed
        .get("variant")
        .or_else(|| parsed.get("engine"))
        .and_then(JsonValue::as_str)
        .unwrap_or("psnr");
    match raw.trim().to_ascii_lowercase().as_str() {
        "gan" | "scunet_gan" | "deepprime_xd" | "xd" => "gan",
        "both" | "all" => "both",
        _ => "psnr",
    }
}

pub fn start_model_download_json(request: Option<JsonValue>) -> JsonValue {
    let parsed = match request.filter(|v| !v.is_null()) {
        Some(req) => match parse_json_param(req) {
            Ok(p) => p,
            Err(msg) => return json!({ "ok": false, "error": msg }),
        },
        None => json!({}),
    };

    if parsed
        .as_object()
        .is_some_and(|m| m.contains_key("sourcePreset") || m.contains_key("baseUrl"))
    {
        let mut cfg = load_model_config();
        if let Err(msg) = cfg.apply_patch(&parsed) {
            return json!({ "ok": false, "error": msg });
        }
        if let Err(msg) = save_model_config(&cfg) {
            return json!({ "ok": false, "error": msg });
        }
    }

    let variant = parse_download_variant(&parsed).to_owned();
    let cfg = load_model_config();
    let files = files_for_download_variant(&variant);
    if let Err(msg) = cfg.resolve_download_url(files[0].0) {
        *MODEL_DOWNLOAD.last_error.lock() = Some(msg.clone());
        return json!({ "ok": false, "error": msg });
    }

    if MODEL_DOWNLOAD
        .downloading
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return status_json();
    }

    let cancel = Arc::new(AtomicBool::new(false));
    *MODEL_DOWNLOAD.cancel.lock() = Arc::clone(&cancel);
    *MODEL_DOWNLOAD.variant.lock() = Some(variant.clone());
    *MODEL_DOWNLOAD.last_error.lock() = None;
    *MODEL_DOWNLOAD.current_file.lock() = Some(files[0].0.to_owned());
    let est_total: u64 = files.iter().map(|&(_, est, _)| est).sum();
    MODEL_DOWNLOAD.downloaded_bytes.store(0, Ordering::Release);
    MODEL_DOWNLOAD.total_bytes.store(est_total, Ordering::Release);

    let model_dir = denoise_model_dir();
    if let Err(e) = std::thread::Builder::new()
        .name("pitta-scunet-dl".into())
        .spawn(move || run_background_scunet_download(cfg, variant, model_dir, cancel))
    {
        MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
        *MODEL_DOWNLOAD.current_file.lock() = None;
        let msg = format!("启动 SCUNet 下载线程失败: {e}");
        *MODEL_DOWNLOAD.last_error.lock() = Some(msg.clone());
        return json!({ "ok": false, "error": msg });
    }

    status_json()
}

pub fn cancel_model_download_json() -> JsonValue {
    MODEL_DOWNLOAD.cancel.lock().store(true, Ordering::Release);
    MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
    *MODEL_DOWNLOAD.current_file.lock() = None;
    cleanup_part_files(&denoise_model_dir());
    status_json()
}

pub fn remove_models_json() -> JsonValue {
    MODEL_DOWNLOAD.cancel.lock().store(true, Ordering::Release);
    MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
    *MODEL_DOWNLOAD.current_file.lock() = None;
    *MODEL_DOWNLOAD.variant.lock() = None;

    let model_dir = denoise_model_dir();
    let _ = photo_plugin::broker::evict_plugin(DENOISE_LEGACY_ID, &model_dir);
    if model_dir.exists() {
        let _ = fs::remove_dir_all(&model_dir);
    }
    let _ = fs::create_dir_all(&model_dir);

    MODEL_DOWNLOAD.downloaded_bytes.store(0, Ordering::Release);
    MODEL_DOWNLOAD.total_bytes.store(0, Ordering::Release);
    *MODEL_DOWNLOAD.last_error.lock() = None;
    status_json()
}

// ============================================================================
// 7. `#[module]` 导出桥（`DenoiseStudioApi`）
// ============================================================================

/// 观鸟计算摄影与 SCUNet 神经网络双引擎非破坏降噪工作台桥。
#[module]
pub struct DenoiseStudioApi;

#[module]
impl DenoiseStudioApi {
    /// 读取当前照片 EXIF/主体遥测、生效降噪配方、分屏卷帘状态与 SCUNet PSNR/GAN 模型就绪及下载进度。
    pub fn status(request: Option<JsonValue>) -> JsonValue {
        let _ = request;
        status_json()
    }

    /// 渲染 1:1 / 2:1 实时鸟眼与羽丝分屏放大镜（`< 25 ms`，支持 `eye_focus` / `plumage` / `background` / `custom`）。
    pub fn render_loupe(request: Option<JsonValue>) -> JsonValue {
        render_loupe_json(request)
    }

    /// 更新并持久化当前照片的非破坏降噪配方；若主画布降噪预览已激活则即时重合成并刷新 GPU 视口。
    pub fn set_recipe(request: JsonValue) -> JsonValue {
        set_recipe_json(request)
    }

    /// 重置当前照片的降噪配方为默认值并刷新放大镜与活动预览。
    pub fn reset_recipe() -> JsonValue {
        reset_recipe_json()
    }

    /// 按当前照片 EXIF ISO（缺省按 3200）自动匹配观鸟五档降噪配方并返回最新 `status` 与 `loupe`。
    pub fn auto_match_iso(request: Option<JsonValue>) -> JsonValue {
        auto_match_iso_json(request)
    }

    /// 对当前照片执行 2560px 主画布降噪预览（光学实时直出或后台 `TaskKey::Denoise` SCUNet 分块推理）。
    pub fn apply_preview(request: Option<JsonValue>) -> JsonValue {
        apply_preview_json(request)
    }

    /// 取消当前正在运行的后台 AI 降噪任务。
    pub fn cancel_preview() -> JsonValue {
        cancel_preview_json()
    }

    /// `< 15 ms` 零重算切换主画布对比模式（`split` 分屏卷帘 / `after` 降噪后 / `before` 原片）与卷帘比例 `splitRatio`。
    pub fn set_compare(request: JsonValue) -> JsonValue {
        set_compare_json(request)
    }

    /// 清除当前主画布降噪预览与内存帧缓存，恢复常规预览。
    pub fn clear_preview() -> JsonValue {
        clear_preview_json()
    }

    /// 使用当前照片降噪配方导出 95 质量纯净 JPEG 副本 `{stem}_denoised.jpg`（绝不覆盖原图）。
    pub fn save_copy(request: Option<JsonValue>) -> JsonValue {
        save_copy_json(request)
    }

    /// 复制当前照片的 `DenoiseRecipe` 至全局降噪参数剪贴板。
    pub fn copy_recipe() -> JsonValue {
        copy_recipe_json()
    }

    /// 将剪贴板中的 `DenoiseRecipe` 批量粘贴至当前全部选中照片。
    pub fn paste_recipe() -> JsonValue {
        paste_recipe_json()
    }

    /// 更新并持久化 SCUNet 模型下载源预设（默认 `hf_mirror` / `huggingface` / `custom`）与 `baseUrl`。
    pub fn configure_model(request: JsonValue) -> JsonValue {
        configure_model_json(request)
    }

    /// 异步启动后台 SCUNet PSNR 或 GAN 模型 64KB 流式分块下载（`.part` 原子重命名）。
    pub fn start_model_download(request: Option<JsonValue>) -> JsonValue {
        start_model_download_json(request)
    }

    /// 取消正在进行的 SCUNet 模型下载并清理 `.part` 临时文件。
    pub fn cancel_model_download() -> JsonValue {
        cancel_model_download_json()
    }

    /// 清理本地已下载的 SCUNet 模型文件（保留 `config.json`）并驱逐推理进程缓存。
    pub fn remove_models() -> JsonValue {
        remove_models_json()
    }

    /// 在系统临时目录中生成带主体检测框与高感颗粒噪点的合成观鸟测试图并载入内存状态机（仅写入 `temp_dir`，支持 `cleanup: true` 清理）。
    pub fn seed_synthetic_bird_fixture(request: Option<JsonValue>) -> JsonValue {
        seed_synthetic_bird_fixture_json(request)
    }
}

/// 构造高 ISO 噪点观鸟合成测试图：
/// 背景为平滑暗林底色 + 强高频明度颗粒与红绿彩斑噪点；
/// 鸟体检测框内包含高对比度精细羽丝条纹与高光鸟眼。
pub(crate) fn make_synthetic_high_iso_bird_image(w: u32, h: u32, bird_bbox: BBox) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        let nx = (x as f32 + 0.5) / w as f32;
        let ny = (y as f32 + 0.5) / h as f32;
        let in_bird =
            nx >= bird_bbox.x1 && nx <= bird_bbox.x2 && ny >= bird_bbox.y1 && ny <= bird_bbox.y2;

        // 确定性伪随机高感颗粒（零均值，含明度与红绿彩斑分量）
        let h1 = ((x.wrapping_mul(374_761_393)) ^ (y.wrapping_mul(668_265_263)))
            .wrapping_mul(1_274_126_177);
        let h2 = ((x.wrapping_mul(2_246_822_519)) ^ (y.wrapping_mul(3_266_489_917)))
            .wrapping_mul(668_265_263);
        let luma_grain = (((h1 >> 16) & 0xFF) as i32 - 128) * 30 / 128; // ~[-30, +30]
        let chroma_rg = (((h2 >> 16) & 0xFF) as i32 - 128) * 26 / 128;

        if in_bird {
            // 高对比度精细羽小枝条纹（4px 周期锐利边缘）
            let stripe = ((x / 4 + y / 12) % 2) == 0;
            let base = if stripe { 210i32 } else { 52i32 };
            let fg_grain = luma_grain / 3;
            let r = (base + fg_grain + chroma_rg / 2).clamp(0, 255) as u8;
            let g = (base + fg_grain - chroma_rg / 2).clamp(0, 255) as u8;
            let b = (base - 6 + fg_grain).clamp(0, 255) as u8;
            Rgb([r, g, b])
        } else {
            // 平坦暗林散景背景 + 强高感明度颗粒与红绿彩噪
            let r = (74 + luma_grain + chroma_rg).clamp(0, 255) as u8;
            let g = (94 + luma_grain - chroma_rg).clamp(0, 255) as u8;
            let b = (68 + luma_grain + chroma_rg / 2).clamp(0, 255) as u8;
            Rgb([r, g, b])
        }
    })
}

fn seed_synthetic_bird_fixture_json(request: Option<JsonValue>) -> JsonValue {
    use photo_domain::{
        Capture, RecognitionFailureStage, SourceFile, SubjectSource, SubjectSummary,
    };

    let parsed = match request.filter(|v| !v.is_null()) {
        Some(v) => parse_json_param(v).unwrap_or_else(|_| json!({})),
        None => json!({}),
    };

    let tmp_root = std::env::temp_dir();
    if let Some(check_path) = parsed.get("checkPath").and_then(JsonValue::as_str) {
        let p = PathBuf::from(check_path);
        if !p.starts_with(&tmp_root) {
            return json!({ "ok": false, "error": "仅允许校验临时目录下的测试文件" });
        }
        let exists = p.is_file();
        let bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        return json!({
            "ok": true,
            "exists": exists,
            "bytes": bytes,
            "path": clean_display_path(&p),
        });
    }

    let tag = parsed
        .get("tag")
        .and_then(JsonValue::as_str)
        .map(|s| {
            s.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "e2e".to_owned());

    let dir = if let Some(explicit_dir) = parsed.get("dir").and_then(JsonValue::as_str) {
        let p = PathBuf::from(explicit_dir);
        if !p.starts_with(&tmp_root) || p == tmp_root {
            return json!({ "ok": false, "error": "合成测试目录必须位于系统 temp_dir 子目录内" });
        }
        p
    } else {
        tmp_root.join(format!(
            "pitta-denoise-studio-fixture-{tag}-{}",
            std::process::id()
        ))
    };

    if parsed
        .get("cleanup")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
    {
        *PREVIEW_BUFFERS_CACHE.lock() = None;
        *BAKED_PHOTO_CACHE.lock() = None;
        MEMORY_RECIPES.lock().clear();
        *RECIPE_CLIPBOARD.lock() = None;
        bump_denoise_frame_revision();
        with_store(|store| {
            store.apply(|s| {
                s.denoised_preview = None;
                s.denoise_compare_original = false;
                s.is_denoising = false;
                ((), Applied::none())
            });
        });
        if dir.starts_with(&tmp_root) && dir != tmp_root && dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        return json!({ "ok": true, "cleaned": true, "dir": clean_display_path(&dir) });
    }

    if let Err(e) = fs::create_dir_all(&dir) {
        return json!({ "ok": false, "error": format!("创建合成测试目录失败: {e}") });
    }

    let bird_bbox = BBox::new(0.28, 0.22, 0.72, 0.80);
    let img = make_synthetic_high_iso_bird_image(360, 240, bird_bbox);
    let p1 = dir.join("robin_iso6400.jpg");
    let p2 = dir.join("heron_iso1600.jpg");
    if let Err(e) = photo_engine::convert::encode_rgb8_jpeg_to_file(&img, 98, &p1) {
        return json!({ "ok": false, "error": format!("写入合成图 1 失败: {e}") });
    }
    if let Err(e) = photo_engine::convert::encode_rgb8_jpeg_to_file(&img, 98, &p2) {
        return json!({ "ok": false, "error": format!("写入合成图 2 失败: {e}") });
    }

    let build_meta =
        |idx: usize, path: &Path, stem: &str, iso: u32, species_cn: &str, latin: &str| {
            let sz = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let mut m = CaptureMeta::from_capture(
                &Capture {
                    base_name: stem.to_owned(),
                    source_files: vec![SourceFile {
                        path: path.to_path_buf(),
                        format: ImageFormat::Jpeg,
                        file_size: Some(sz),
                    }],
                    primary_index: 0,
                },
                idx,
            );
            m.iso = Some(iso);
            m.exposure_time = Some("1/1600".to_owned());
            m.f_number = Some("f/5.6".to_owned());
            m.image_width = Some(360);
            m.image_height = Some(240);
            m.focus_point = Some(FocusPoint::point(0.50, 0.34));
            m.subjects = vec![SubjectSummary {
                index: 0,
                display_name: species_cn.to_owned(),
                latin_name: latin.to_owned(),
                confidence: Some(95.2),
                bbox: bird_bbox,
                source: SubjectSource::Auto,
                verified: true,
                failure: RecognitionFailureStage::None,
                gap_to_runner_up: Some(21.0),
                candidates: vec![],
            }];
            m
        };

    MEMORY_RECIPES.lock().clear();
    *RECIPE_CLIPBOARD.lock() = None;
    *BAKED_PHOTO_CACHE.lock() = None;
    *PREVIEW_BUFFERS_CACHE.lock() = None;
    let _ = fs::remove_file(dir.join(".pt").join("denoise_recipes.json"));

    let dir_clone = dir.clone();
    let m0 = build_meta(
        0,
        &p1,
        "robin_iso6400",
        6400,
        "红胁蓝尾鸲",
        "Tarsiger cyanurus",
    );
    let m1 = build_meta(1, &p2, "heron_iso1600", 1600, "苍鹭", "Ardea cinerea");
    bump_denoise_frame_revision();
    with_store(|store| {
        store.apply_with_origin(pitta_state::ChangeOrigin::User, move |s| {
            s.current_dir = Some(dir_clone);
            s.items = vec![m0, m1];
            s.denoised_preview = None;
            s.denoise_compare_original = false;
            s.is_denoising = false;
            s.recompute_pipeline();
            s.select_single(0);
            let mut ap = Applied::domain(RevisionDomain::Library);
            ap.insert(RevisionDomain::View);
            ap.insert(RevisionDomain::Selection);
            ap.insert(RevisionDomain::Preview);
            ((), ap)
        });
    });

    json!({
        "ok": true,
        "dir": clean_display_path(&dir),
        "primaryPath": clean_display_path(&p1),
        "secondaryPath": clean_display_path(&p2),
        "width": 360,
        "height": 240,
    })
}

// ============================================================================
// 8. 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{Capture, RecognitionFailureStage, SourceFile, SubjectSource, SubjectSummary};
    use std::net::TcpListener;
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    struct ScopedDenoiseTestEnv {
        dir: PathBuf,
    }

    impl ScopedDenoiseTestEnv {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "pitta_denoise_studio_unit_{tag}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            *TEST_DIR_OVERRIDE.lock() = Some(dir.join("plugin_data"));
            MEMORY_RECIPES.lock().clear();
            *RECIPE_CLIPBOARD.lock() = None;
            *BAKED_PHOTO_CACHE.lock() = None;
            *PREVIEW_BUFFERS_CACHE.lock() = None;
            MODEL_DOWNLOAD.downloading.store(false, Ordering::Release);
            MODEL_DOWNLOAD.downloaded_bytes.store(0, Ordering::Release);
            MODEL_DOWNLOAD.total_bytes.store(0, Ordering::Release);
            *MODEL_DOWNLOAD.current_file.lock() = None;
            *MODEL_DOWNLOAD.last_error.lock() = None;
            Self { dir }
        }
    }

    impl Drop for ScopedDenoiseTestEnv {
        fn drop(&mut self) {
            *TEST_DIR_OVERRIDE.lock() = None;
            with_store(|store| {
                store.apply(|s| {
                    s.denoised_preview = None;
                    s.denoise_compare_original = false;
                    s.is_denoising = false;
                    ((), Applied::none())
                });
            });
            bump_denoise_frame_revision();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    // 复用模块顶层 `make_synthetic_high_iso_bird_image` 构造高 ISO 合成观鸟测试图

    #[test]
    fn test_denoise_birding_rgb_reduces_bg_noise_over_45pct_and_preserves_feather_edges() {
        let bird_bbox = BBox::new(0.30, 0.20, 0.72, 0.82);
        let focus = Some((0.50f32, 0.35f32));
        let noisy = make_synthetic_high_iso_bird_image(320, 240, bird_bbox);

        let mut recipe = DenoiseRecipe::default();
        recipe.apply_scene_preset("forest_high_iso");

        let out = denoise_birding_rgb(
            &noisy,
            None,
            &recipe,
            &[bird_bbox],
            focus,
            NormalizedViewport::FULL,
        );
        assert_eq!(out.dimensions(), (320, 240));

        // 1. 精确测量鸟体外部背景区域标准差 sigma（真实背景均值恒定，像素标准差即噪点标准差）
        let bg_stats = |img: &RgbImage| -> (f64, f64) {
            let (w, h) = img.dimensions();
            let mut ys = Vec::new();
            let mut crs = Vec::new();
            for y in 4..(h - 4) {
                let ny = (y as f32 + 0.5) / h as f32;
                for x in 4..(w - 4) {
                    let nx = (x as f32 + 0.5) / w as f32;
                    if nx >= bird_bbox.x1 - 0.06
                        && nx <= bird_bbox.x2 + 0.06
                        && ny >= bird_bbox.y1 - 0.06
                        && ny <= bird_bbox.y2 + 0.06
                    {
                        continue;
                    }
                    let p = img.get_pixel(x, y).0;
                    let yv = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
                    let cr = 0.5 * p[0] as f64 - 0.418_688 * p[1] as f64 - 0.081_312 * p[2] as f64;
                    ys.push(yv);
                    crs.push(cr);
                }
            }
            let mean_y = ys.iter().sum::<f64>() / ys.len() as f64;
            let var_y = ys.iter().map(|v| (v - mean_y).powi(2)).sum::<f64>() / ys.len() as f64;
            let mean_cr = crs.iter().sum::<f64>() / crs.len() as f64;
            let var_cr = crs.iter().map(|v| (v - mean_cr).powi(2)).sum::<f64>() / crs.len() as f64;
            (var_y.sqrt(), var_cr.sqrt())
        };

        let (sigma_before, cr_before) = bg_stats(&noisy);
        let (sigma_after, cr_after) = bg_stats(&out);
        let drop_ratio = 1.0 - (sigma_after / sigma_before);
        assert!(
            drop_ratio > 0.45,
            "expected background luma noise sigma drop > 45%, got {:.1}% (before={sigma_before:.2}, after={sigma_after:.2})",
            drop_ratio * 100.0
        );
        assert!(
            cr_after < cr_before * 0.45,
            "expected strong chroma blotch suppression: before={cr_before:.2}, after={cr_after:.2}"
        );

        // 2. 验证鸟体框内高对比羽丝条纹边缘锐度保留（亮条纹中心与暗条纹中心跳变对比度保持 > 82%）
        let feather_contrast = |img: &RgbImage| -> f64 {
            let mut diffs = Vec::new();
            for y in 70..160u32 {
                for k in 26..52u32 {
                    let x_bright = k * 4 + 1;
                    let x_dark = k * 4 + 5;
                    if x_dark < 220 && x_bright > 105 {
                        let b_stripe = ((x_bright / 4 + y / 12) % 2) == 0;
                        let d_stripe = ((x_dark / 4 + y / 12) % 2) == 0;
                        if b_stripe != d_stripe {
                            let p0 = img.get_pixel(x_bright, y).0[1] as f64;
                            let p1 = img.get_pixel(x_dark, y).0[1] as f64;
                            diffs.push((p0 - p1).abs());
                        }
                    }
                }
            }
            diffs.iter().sum::<f64>() / diffs.len() as f64
        };
        let c_before = feather_contrast(&noisy);
        let c_after = feather_contrast(&out);
        assert!(
            c_after > c_before * 0.82,
            "expected sharp bird feather barbule contrast preserved (>82%), before={c_before:.1}, after={c_after:.1}"
        );
    }

    #[test]
    fn test_denoise_studio_api_end_to_end_workflow_and_preview_viewport() {
        let _guard = TEST_LOCK.lock();
        let env = ScopedDenoiseTestEnv::new("e2e");

        let bird_bbox = BBox::new(0.28, 0.22, 0.72, 0.80);
        let img1 = make_synthetic_high_iso_bird_image(320, 220, bird_bbox);
        let p1 = env.dir.join("robin_iso6400.jpg");
        photo_engine::convert::encode_rgb8_jpeg_to_file(&img1, 96, &p1).unwrap();
        let p2 = env.dir.join("heron_iso1600.jpg");
        photo_engine::convert::encode_rgb8_jpeg_to_file(&img1, 96, &p2).unwrap();

        let make_meta = |idx: usize, path: &Path, stem: &str, iso: u32| -> CaptureMeta {
            let sz = fs::metadata(path).unwrap().len();
            let mut m = CaptureMeta::from_capture(
                &Capture {
                    base_name: stem.to_owned(),
                    source_files: vec![SourceFile {
                        path: path.to_path_buf(),
                        format: ImageFormat::Jpeg,
                        file_size: Some(sz),
                    }],
                    primary_index: 0,
                },
                idx,
            );
            m.iso = Some(iso);
            m.exposure_time = Some("1/1600".to_owned());
            m.f_number = Some("f/5.6".to_owned());
            m.image_width = Some(320);
            m.image_height = Some(220);
            m.focus_point = Some(FocusPoint::point(0.50, 0.34));
            m.subjects = vec![SubjectSummary {
                index: 0,
                display_name: "红胁蓝尾鸲".to_owned(),
                latin_name: "Tarsiger cyanurus".to_owned(),
                confidence: Some(93.5),
                bbox: bird_bbox,
                source: SubjectSource::Auto,
                verified: true,
                failure: RecognitionFailureStage::None,
                gap_to_runner_up: Some(18.0),
                candidates: vec![],
            }];
            m
        };

        with_store(|store| {
            store.apply(|s| {
                s.persist_config = false;
                s.current_dir = Some(env.dir.clone());
                s.items = vec![
                    make_meta(0, &p1, "robin_iso6400", 6400),
                    make_meta(1, &p2, "heron_iso1600", 1600),
                ];
                s.recompute_pipeline();
                s.select_single(0);
                ((), Applied::none())
            });
        });

        // 1. status
        let st = DenoiseStudioApi::status(None);
        assert_eq!(st["ok"], true);
        assert_eq!(st["hasPhoto"], true);
        assert_eq!(st["iso"], 6400);
        assert_eq!(st["subjectCount"], 1);
        assert_eq!(st["hasFocusPoint"], true);
        assert_eq!(st["sourcePreset"], "hf_mirror");
        assert_eq!(st["baseUrl"], PRESET_HF_MIRROR_URL);

        // 2. renderLoupe across eye_focus / plumage / background & 2x zoom
        for (target, zoom) in [("eye_focus", 1), ("plumage", 1), ("background", 2)] {
            let loupe = DenoiseStudioApi::render_loupe(Some(json!({
                "target": target,
                "zoom": zoom,
            })));
            assert_eq!(loupe["ok"], true, "loupe {target}: {loupe}");
            assert_eq!(loupe["width"], 240);
            assert_eq!(loupe["height"], 152);
            let split_uri = loupe["splitDataUri"].as_str().expect("splitDataUri");
            assert!(split_uri.starts_with("data:image/jpeg;base64,"));
            let raw_b64 = split_uri.trim_start_matches("data:image/jpeg;base64,");
            let bytes = base64::engine::general_purpose::STANDARD.decode(raw_b64).unwrap();
            let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
            assert_eq!(decoded.dimensions(), (240, 152));
        }

        // 3. autoMatchIso & setRecipe
        let matched = DenoiseStudioApi::auto_match_iso(None);
        assert_eq!(matched["ok"], true);
        assert_eq!(matched["matchedIso"], 6400);
        assert_eq!(matched["recipe"]["preset"], "forest_high_iso");
        assert!(matched["loupe"]["splitDataUri"].as_str().is_some());

        // 4. applyPreview -> sets denoised_preview, reduces bg noise, wires into PreviewViewport!
        let applied = DenoiseStudioApi::apply_preview(None);
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["hasActivePreview"], true);
        assert!(
            applied["noiseReductionPct"].as_f64().unwrap() > 40.0,
            "expected strong noise reduction telemetry: {applied}"
        );

        // Verify PreviewGpu::load_source resolves the active denoised split frame immediately
        let vp_src = crate::preview::PreviewGpu::load_source(&p1.to_string_lossy())
            .expect("PreviewViewport resolves active denoised preview");
        let vp_frame = vp_src.decode().unwrap();
        assert_eq!((vp_frame.width, vp_frame.height), (320, 220));

        // 5. setCompare: split -> after -> before
        let cmp_split = DenoiseStudioApi::set_compare(json!({
            "compareMode": "split",
            "splitRatio": 0.25,
        }));
        assert_eq!(cmp_split["compareMode"], "split");
        assert!((cmp_split["splitRatio"].as_f64().unwrap() - 0.25).abs() < 1e-3);

        let cmp_after = DenoiseStudioApi::set_compare(json!({ "compareMode": "after" }));
        assert_eq!(cmp_after["compareMode"], "after");
        assert!(!with_store(|s| s.read(|st| st.denoise_compare_original)));

        let cmp_before = DenoiseStudioApi::set_compare(json!({ "compareMode": "before" }));
        assert_eq!(cmp_before["compareMode"], "before");
        assert!(with_store(|s| s.read(|st| st.denoise_compare_original)));

        // Switch back to after and tweak slider via setRecipe -> live recomposite + .pt persistence
        let updated = DenoiseStudioApi::set_recipe(json!({
            "compareMode": "after",
            "luminance": 82,
            "microSharpen": 34,
        }));
        assert_eq!(updated["recomposited"], true);
        assert_eq!(updated["recipe"]["preset"], "custom");
        assert!(env.dir.join(".pt").join("denoise_recipes.json").is_file());

        // 6. copyRecipe & pasteRecipe across selected photos
        let copied = DenoiseStudioApi::copy_recipe();
        assert_eq!(copied["ok"], true);
        with_store(|store| {
            store.apply(|s| {
                s.selected_indices = vec![0, 1];
                ((), Applied::none())
            });
        });
        let pasted = DenoiseStudioApi::paste_recipe();
        assert_eq!(pasted["ok"], true);
        assert_eq!(pasted["pastedCount"], 2);
        let p2_recipe = load_recipe_for_photo(&p2.to_string_lossy(), false);
        assert!((p2_recipe.luminance - 82.0).abs() < 1e-3);
        assert!((p2_recipe.micro_sharpen - 34.0).abs() < 1e-3);

        // 7. saveCopy writes unique non-overwriting {stem}_denoised.jpg without split line
        let _ = DenoiseStudioApi::set_compare(json!({ "compareMode": "split", "splitRatio": 0.5 }));
        let saved1 = DenoiseStudioApi::save_copy(None);
        assert_eq!(saved1["ok"], true, "{saved1}");
        assert_eq!(saved1["fileName"], "robin_iso6400_denoised.jpg");
        assert!(Path::new(saved1["path"].as_str().unwrap()).is_file());

        let saved2 = DenoiseStudioApi::save_copy(None);
        assert_eq!(saved2["ok"], true);
        assert_eq!(saved2["fileName"], "robin_iso6400_denoised_1.jpg");

        // 8. clearPreview
        let cleared = DenoiseStudioApi::clear_preview();
        assert_eq!(cleared["hasActivePreview"], false);
        assert!(with_store(|s| s.read(|st| st.denoised_preview.is_none())));
    }

    #[test]
    fn test_denoise_birding_rgb_2560px_scale_aware_suppresses_mid_freq_blotches_and_save_copy_queues_pending_select() {
        // 1. 构造 2560×320 主预览尺度图（w.max(h)=2560 -> res_scale=3）：
        //    背景含 4×4 中频解马赛克红绿彩斑与明度斑块（未缩放 step=1,2 难以跨越 4×4 斑块，res_scale=3 可跨斑块抹平），
        //    鸟体框内含 3px 精细羽丝条纹，必须保持锐利。
        let bird_bbox = BBox::new(0.40, 0.18, 0.62, 0.82);
        let focus = Some((0.50f32, 0.36f32));
        let w = 2560u32;
        let h = 320u32;
        let noisy_master = RgbImage::from_fn(w, h, |x, y| {
            let nx = (x as f32 + 0.5) / w as f32;
            let ny = (y as f32 + 0.5) / h as f32;
            let in_bird = nx >= bird_bbox.x1
                && nx <= bird_bbox.x2
                && ny >= bird_bbox.y1
                && ny <= bird_bbox.y2;
            let bx = x / 4;
            let by = y / 4;
            let h1 = ((bx.wrapping_mul(374_761_393)) ^ (by.wrapping_mul(668_265_263)))
                .wrapping_mul(1_274_126_177);
            let h2 = ((bx.wrapping_mul(2_246_822_519)) ^ (by.wrapping_mul(3_266_489_917)))
                .wrapping_mul(668_265_263);
            let luma_blotch = (((h1 >> 16) & 0xFF) as i32 - 128) * 28 / 128;
            let chroma_blotch = (((h2 >> 16) & 0xFF) as i32 - 128) * 26 / 128;
            if in_bird {
                let stripe = ((x / 3 + y / 10) % 2) == 0;
                let base = if stripe { 214i32 } else { 48i32 };
                Rgb([
                    (base + luma_blotch / 4).clamp(0, 255) as u8,
                    (base + luma_blotch / 4).clamp(0, 255) as u8,
                    (base - 4 + luma_blotch / 4).clamp(0, 255) as u8,
                ])
            } else {
                Rgb([
                    (78 + luma_blotch + chroma_blotch).clamp(0, 255) as u8,
                    (96 + luma_blotch - chroma_blotch).clamp(0, 255) as u8,
                    (70 + luma_blotch + chroma_blotch / 2).clamp(0, 255) as u8,
                ])
            }
        });

        let mut recipe = DenoiseRecipe::default();
        recipe.apply_scene_preset("forest_high_iso");
        let denoised_master = denoise_birding_rgb(
            &noisy_master,
            None,
            &recipe,
            &[bird_bbox],
            focus,
            NormalizedViewport::FULL,
        );

        let bg_blotch_sigma = |img: &RgbImage| -> (f64, f64) {
            let mut ys = Vec::new();
            let mut crs = Vec::new();
            for y in (16..(h - 16)).step_by(2) {
                for x in (16..900).step_by(3) {
                    let p = img.get_pixel(x, y).0;
                    let yv = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
                    let cr = 0.5 * p[0] as f64 - 0.418_688 * p[1] as f64 - 0.081_312 * p[2] as f64;
                    ys.push(yv);
                    crs.push(cr);
                }
            }
            let my = ys.iter().sum::<f64>() / ys.len() as f64;
            let vy = ys.iter().map(|v| (v - my).powi(2)).sum::<f64>() / ys.len() as f64;
            let mcr = crs.iter().sum::<f64>() / crs.len() as f64;
            let vcr = crs.iter().map(|v| (v - mcr).powi(2)).sum::<f64>() / crs.len() as f64;
            (vy.sqrt(), vcr.sqrt())
        };
        let (ly_before, cr_before) = bg_blotch_sigma(&noisy_master);
        let (ly_after, cr_after) = bg_blotch_sigma(&denoised_master);
        assert!(
            ly_after < ly_before * 0.55,
            "expected 2560px res_scale=3 luma blotch drop > 45%: before={ly_before:.2}, after={ly_after:.2}"
        );
        assert!(
            cr_after < cr_before * 0.45,
            "expected 2560px res_scale=3 chroma blotch drop > 55%: before={cr_before:.2}, after={cr_after:.2}"
        );

        // 2. 验证 save_copy_json 在触发目录重扫前写入 state.pending_select_path，确保重扫后自动选中新降噪堆栈主图
        let _guard = TEST_LOCK.lock();
        let env = ScopedDenoiseTestEnv::new("pending_sel");
        let small = make_synthetic_high_iso_bird_image(160, 120, bird_bbox);
        let p = env.dir.join("P1090123.jpg");
        photo_engine::convert::encode_rgb8_jpeg_to_file(&small, 95, &p).unwrap();
        let sz = fs::metadata(&p).unwrap().len();
        let meta = CaptureMeta::from_capture(
            &Capture {
                base_name: "P1090123".to_owned(),
                source_files: vec![SourceFile {
                    path: p.clone(),
                    format: ImageFormat::Jpeg,
                    file_size: Some(sz),
                }],
                primary_index: 0,
            },
            0,
        );
        // 设 is_scanning=true 以便阻止后台 rescan 异步消费 pending_select_path，从而直接断言 save_copy 写入的值
        with_store(|store| {
            store.apply(|s| {
                s.persist_config = false;
                s.current_dir = Some(env.dir.clone());
                s.is_scanning = true;
                s.pending_select_path = None;
                s.items = vec![meta];
                s.recompute_pipeline();
                s.select_single(0);
                ((), Applied::none())
            });
        });
        let saved = DenoiseStudioApi::save_copy(None);
        assert_eq!(saved["ok"], true, "{saved}");
        let saved_path = saved["path"].as_str().unwrap().to_owned();
        let pending = with_store(|store| store.read(|s| s.pending_select_path.clone()));
        assert_eq!(
            pending.as_deref(),
            Some(saved_path.as_str()),
            "save_copy_json must queue saved_str into state.pending_select_path"
        );
        with_store(|store| {
            store.apply(|s| {
                s.is_scanning = false;
                s.pending_select_path = None;
                ((), Applied::none())
            });
        });
    }

    #[test]
    fn test_scunet_model_config_and_streaming_download_lifecycle() {
        let _guard = TEST_LOCK.lock();
        let _env = ScopedDenoiseTestEnv::new("model_dl");

        let cfg1 = DenoiseStudioApi::configure_model(json!({ "sourcePreset": "huggingface" }));
        assert_eq!(cfg1["sourcePreset"], "huggingface");
        assert_eq!(cfg1["baseUrl"], PRESET_HUGGINGFACE_URL);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf);
                    let body = vec![0x08u8; 4096];
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                }
            }
        });

        let base_url = format!("http://{addr}");
        let dl = DenoiseStudioApi::start_model_download(Some(json!({
            "variant": "psnr",
            "sourcePreset": "custom",
            "baseUrl": base_url,
        })));
        assert_eq!(dl["ok"], true);
        assert_eq!(dl["sourcePreset"], "custom");

        let deadline = Instant::now() + Duration::from_secs(5);
        while MODEL_DOWNLOAD.downloading.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = server.join();

        let st_ready = DenoiseStudioApi::status(None);
        assert_eq!(st_ready["psnrReady"], true, "{st_ready}");
        assert_eq!(st_ready["ganReady"], false);

        let st_removed = DenoiseStudioApi::remove_models();
        assert_eq!(st_removed["psnrReady"], false);
    }
}
