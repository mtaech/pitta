//! 预览视口：`PreviewViewport` 组件与 `pitta/preview` GPU 渲染器。
//!
//! 渲染器用 `pitta-gpu` 的 `PreviewRenderer` 绘制；TSX 用 `<PreviewViewport src state />` 挂载。
//! 属性绑定到 GPU 视图的 `prop`：属性变化时，渲染器在下一帧前收到新值。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use nsh_gpu::{GpuFrame, GpuRenderer, GpuViewExt, GpuWaker};
use pitta_gpu::{PreviewRenderer, PreviewRendererConfig, PreviewSource, PreviewState};
use pitta_imaging::{BoundedLru, EncodedImage, ImageManager, RgbaFrame, THUMB_SIZE_GRID};

type PendingFrame = Arc<parking_lot::Mutex<Option<(u64, RgbaFrame)>>>;
type SharedWaker = Arc<parking_lot::Mutex<Option<GpuWaker>>>;

/// 预览解码帧 LRU 缓存容量（6 张 × ~12-16MB，前后翻片 ~0ms 命中且内存有界）。
const PREVIEW_FRAME_LRU_CAPACITY: usize = 6;
/// RAW 快速渐进预览（阶段 2）所需的最小内嵌 JPEG 长边（如 DC-S1RM2 1920x1280 JpgFromRaw）。
const RAW_FAST_EMBEDDED_MIN_EDGE: u32 = 1280;

/// 全局降噪预览帧修订号：每次更新 `state.denoised_preview` 或 `state.denoise_compare_original` 时递增，
/// 确保即使调用方未显式传入 `denoiseRevision` 也能强制刷新 GPU 纹理。
static DENOISE_FRAME_REVISION: AtomicU64 = AtomicU64::new(1);

/// 递增全局降噪预览帧修订号并返回新值。
pub fn bump_denoise_frame_revision() -> u64 {
    DENOISE_FRAME_REVISION.fetch_add(1, Ordering::AcqRel) + 1
}

/// 读取当前全局降噪预览帧修订号。
pub fn denoise_frame_revision() -> u64 {
    DENOISE_FRAME_REVISION.load(Ordering::Acquire)
}

/// 预览渲染参数量化键：纳入 LRU 缓存键，确保调色/裁切/暗部提亮/1:1/曝光溢出/对焦峰值/降噪修订各自独立缓存且不溢出 6 槽上限。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PreviewRenderParamsKey {
    exposure_q: i32,
    contrast: i32,
    saturation: i32,
    shadows: i32,
    highlights: i32,
    temperature: i32,
    tint: i32,
    crop_x_q: i32,
    crop_y_q: i32,
    crop_w_q: i32,
    crop_h_q: i32,
    crop_rotation_q: i32,
    crop_quarter_turns: u8,
    crop_flip_h: bool,
    crop_flip_v: bool,
    shadow_boost: bool,
    one_to_one: bool,
    clipping: bool,
    peaking_mode: u8,
    peaking_color: u8,
    peaking_sensitivity_q: i32,
    denoise_revision: u64,
    before_after: bool,
}

/// 预览帧 LRU 缓存键。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PreviewFrameKey {
    src: String,
    file_size: Option<u64>,
    params: PreviewRenderParamsKey,
}

/// 预览渲染参数（色调调整 + 非破坏裁切 + 仅预览暗部提亮 + 1:1 全尺寸标志 + 曝光溢出警告 + 对焦峰值 + 降噪状态）。
#[derive(Debug, Clone, PartialEq)]
struct PreviewRenderParams {
    adjust: photo_domain::AdjustParams,
    shadow_boost: bool,
    one_to_one: bool,
    clipping: bool,
    focus_peaking: photo_engine::peaking::FocusPeakingConfig,
    denoise_revision: u64,
    before_after: bool,
}

impl Default for PreviewRenderParams {
    fn default() -> Self {
        Self {
            adjust: photo_domain::AdjustParams::default(),
            shadow_boost: false,
            one_to_one: false,
            clipping: false,
            focus_peaking: photo_engine::peaking::FocusPeakingConfig::default(),
            denoise_revision: 0,
            before_after: false,
        }
    }
}

fn quantize_f32(v: f32, scale: f32) -> i32 {
    if !v.is_finite() {
        0
    } else {
        (v * scale).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
    }
}

impl PreviewRenderParams {
    fn is_crop_identity(&self) -> bool {
        self.adjust.crop.sanitized().is_identity()
    }

    fn needs_bake(&self) -> bool {
        !self.adjust.is_tone_neutral() || !self.is_crop_identity() || self.shadow_boost
    }

    fn has_optical_overlay(&self) -> bool {
        self.clipping || self.focus_peaking.mode.is_active()
    }

    fn cache_key(&self) -> PreviewRenderParamsKey {
        let crop = self.adjust.crop.sanitized();
        let peaking_mode = match self.focus_peaking.mode {
            photo_engine::peaking::FocusPeakingMode::Off => 0,
            photo_engine::peaking::FocusPeakingMode::Details => 1,
            photo_engine::peaking::FocusPeakingMode::Edge => 2,
        };
        let (peaking_color, peaking_sensitivity_q) = if peaking_mode == 0 {
            (0, 0)
        } else {
            let color = match self.focus_peaking.color {
                photo_engine::peaking::FocusPeakingColor::Green => 0,
                photo_engine::peaking::FocusPeakingColor::Red => 1,
                photo_engine::peaking::FocusPeakingColor::Cyan => 2,
            };
            (
                color,
                quantize_f32(self.focus_peaking.sanitized_sensitivity(), 100.0),
            )
        };
        PreviewRenderParamsKey {
            exposure_q: quantize_f32(self.adjust.exposure, 10_000.0),
            contrast: self.adjust.contrast.clamp(-100, 100),
            saturation: self.adjust.saturation.clamp(-100, 100),
            shadows: self.adjust.shadows.clamp(-100, 100),
            highlights: self.adjust.highlights.clamp(-100, 100),
            temperature: self.adjust.temperature.clamp(-100, 100),
            tint: self.adjust.tint.clamp(-100, 100),
            crop_x_q: quantize_f32(crop.left, 10_000.0),
            crop_y_q: quantize_f32(crop.top, 10_000.0),
            crop_w_q: quantize_f32(crop.right - crop.left, 10_000.0),
            crop_h_q: quantize_f32(crop.bottom - crop.top, 10_000.0),
            crop_rotation_q: quantize_f32(crop.angle, 1_000.0),
            crop_quarter_turns: crop.quarter_turns % 4,
            crop_flip_h: crop.flip_h,
            crop_flip_v: crop.flip_v,
            shadow_boost: self.shadow_boost,
            one_to_one: self.one_to_one,
            clipping: self.clipping,
            peaking_mode,
            peaking_color,
            peaking_sensitivity_q,
            denoise_revision: self.denoise_revision,
            before_after: self.before_after,
        }
    }
}

fn parse_f32_field(obj: &serde_json::Map<String, JsonValue>, key: &str, default: f32) -> f32 {
    obj.get(key)
        .and_then(JsonValue::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v as f32)
        .unwrap_or(default)
}

fn parse_i32_field(obj: &serde_json::Map<String, JsonValue>, key: &str, default: i32) -> i32 {
    obj.get(key)
        .and_then(JsonValue::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.round() as i32)
        .unwrap_or(default)
}

fn parse_crop_object(crop: &serde_json::Map<String, JsonValue>) -> photo_domain::CropParams {
    let x = parse_f32_field(crop, "x", 0.0);
    let y = parse_f32_field(crop, "y", 0.0);
    let w = parse_f32_field(crop, "w", 1.0);
    let h = parse_f32_field(crop, "h", 1.0);
    let rotation = parse_f32_field(crop, "rotation", 0.0);
    let quarter_turns = crop
        .get("quarterTurns")
        .and_then(JsonValue::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| (v.round() as i64).rem_euclid(4) as u8)
        .unwrap_or(0);
    let flip_h = crop.get("flipH").and_then(JsonValue::as_bool).unwrap_or(false);
    let flip_v = crop.get("flipV").and_then(JsonValue::as_bool).unwrap_or(false);
    photo_domain::CropParams {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
        angle: rotation,
        quarter_turns,
        flip_h,
        flip_v,
        aspect_locked: false,
        aspect_ratio: None,
    }
    .sanitized()
}

/// 从视口状态 JSON 解析渲染参数（支持顶层 `crop` 或 `adjust.crop`）。
fn parse_render_params(state: &JsonValue) -> PreviewRenderParams {
    let mut out = PreviewRenderParams::default();
    let Some(obj) = state.as_object() else {
        return out;
    };
    if let Some(adj) = obj.get("adjust").and_then(JsonValue::as_object) {
        out.adjust.exposure = parse_f32_field(adj, "exposure", 0.0).clamp(-3.0, 3.0);
        out.adjust.contrast = parse_i32_field(adj, "contrast", 0).clamp(-100, 100);
        out.adjust.saturation = parse_i32_field(adj, "saturation", 0).clamp(-100, 100);
        out.adjust.shadows = parse_i32_field(adj, "shadows", 0).clamp(-100, 100);
        out.adjust.highlights = parse_i32_field(adj, "highlights", 0).clamp(-100, 100);
        out.adjust.temperature = parse_i32_field(adj, "temperature", 0).clamp(-100, 100);
        out.adjust.tint = parse_i32_field(adj, "tint", 0).clamp(-100, 100);
    }
    let crop_obj = obj
        .get("crop")
        .and_then(JsonValue::as_object)
        .or_else(|| {
            obj.get("adjust")
                .and_then(JsonValue::as_object)
                .and_then(|a| a.get("crop"))
                .and_then(JsonValue::as_object)
        });
    if let Some(crop) = crop_obj {
        out.adjust.crop = parse_crop_object(crop);
    }
    out.shadow_boost = obj
        .get("shadow_boost")
        .or_else(|| obj.get("shadowBoost"))
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    out.one_to_one = obj
        .get("one_to_one")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    out.clipping = obj
        .get("clipping")
        .or_else(|| obj.get("show_clipping"))
        .or_else(|| obj.get("showClipping"))
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    out.denoise_revision = obj
        .get("denoiseRevision")
        .or_else(|| obj.get("denoise_revision"))
        .and_then(JsonValue::as_u64)
        .unwrap_or(0);
    out.before_after = obj
        .get("beforeAfter")
        .or_else(|| obj.get("before_after"))
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    if let Some(fp) = obj
        .get("focus_peaking")
        .or_else(|| obj.get("focusPeaking"))
        .and_then(JsonValue::as_object)
    {
        out.focus_peaking.mode = match fp.get("mode").and_then(JsonValue::as_str) {
            Some("details") => photo_engine::peaking::FocusPeakingMode::Details,
            Some("edge") => photo_engine::peaking::FocusPeakingMode::Edge,
            _ => photo_engine::peaking::FocusPeakingMode::Off,
        };
        out.focus_peaking.color = match fp.get("color").and_then(JsonValue::as_str) {
            Some("red") => photo_engine::peaking::FocusPeakingColor::Red,
            Some("cyan") => photo_engine::peaking::FocusPeakingColor::Cyan,
            _ => photo_engine::peaking::FocusPeakingColor::Green,
        };
        out.focus_peaking.sensitivity = match fp.get("sensitivity") {
            Some(JsonValue::String(s)) => match s.as_str() {
                "low" => 0.30,
                "high" => 0.80,
                _ => 0.55,
            },
            Some(JsonValue::Number(n)) => n
                .as_f64()
                .filter(|v| v.is_finite())
                .map(|v| (v as f32).clamp(0.0, 1.0))
                .unwrap_or(photo_engine::peaking::DEFAULT_PEAKING_SENSITIVITY),
            _ => photo_engine::peaking::DEFAULT_PEAKING_SENSITIVITY,
        };
    }
    out
}

/// 曝光溢出警示层叠加不透明度（约 0.7，与 GPUI `preview.rs` `.opacity(0.7)` 对齐）。
const CLIPPING_OVERLAY_ALPHA: u32 = 179;

/// 按 Porter-Duff source-over 把 `mask` 合成到 `dst` RGBA 缓冲（`scale_alpha` 为 0..=255 额外不透明度）。
fn blend_mask_onto_rgba(dst: &mut [u8], mask: &image::RgbaImage, scale_alpha: u32) {
    for (dpx, mpx) in dst.chunks_exact_mut(4).zip(mask.as_raw().chunks_exact(4)) {
        let ma = (u32::from(mpx[3]) * scale_alpha + 127) / 255;
        if ma == 0 {
            continue;
        }
        let inv = 255 - ma;
        dpx[0] = ((u32::from(dpx[0]) * inv + u32::from(mpx[0]) * ma + 127) / 255) as u8;
        dpx[1] = ((u32::from(dpx[1]) * inv + u32::from(mpx[1]) * ma + 127) / 255) as u8;
        dpx[2] = ((u32::from(dpx[2]) * inv + u32::from(mpx[2]) * ma + 127) / 255) as u8;
        dpx[3] = 255;
    }
}

/// 在 `RgbImage` 上依次叠加曝光溢出警告（红/蓝，0.7 透明）与对焦峰值掩码，输出 RGBA 帧。
fn composite_optical_overlays_rgb(
    rgb: &image::RgbImage,
    clipping: bool,
    peaking: photo_engine::peaking::FocusPeakingConfig,
) -> RgbaFrame {
    let (w, h) = rgb.dimensions();
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in rgb.as_raw().chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    if clipping {
        let clip_mask = photo_engine::histogram::clipping_mask_rgba(rgb);
        blend_mask_onto_rgba(&mut rgba, &clip_mask, CLIPPING_OVERLAY_ALPHA);
    }
    if peaking.mode.is_active() {
        let peak_mask = photo_engine::peaking::focus_peaking_mask_rgba(rgb, peaking);
        blend_mask_onto_rgba(&mut rgba, &peak_mask, 255);
    }
    RgbaFrame {
        width: w,
        height: h,
        data: Arc::new(rgba),
    }
}

/// 若启用了曝光溢出警告或对焦峰值，将其直接叠加到解码后的 `RgbaFrame` 上；否则零拷贝透传。
fn apply_optical_overlays_to_rgba(
    frame: RgbaFrame,
    clipping: bool,
    peaking: photo_engine::peaking::FocusPeakingConfig,
) -> RgbaFrame {
    if !clipping && !peaking.mode.is_active() {
        return frame;
    }
    let expected = (frame.width as usize)
        .saturating_mul(frame.height as usize)
        .saturating_mul(4);
    if frame.data.len() != expected || frame.width == 0 || frame.height == 0 {
        return frame;
    }
    let mut rgb_raw = Vec::with_capacity((frame.width as usize) * (frame.height as usize) * 3);
    for px in frame.data.chunks_exact(4) {
        rgb_raw.extend_from_slice(&[px[0], px[1], px[2]]);
    }
    let Some(rgb) = image::RgbImage::from_raw(frame.width, frame.height, rgb_raw) else {
        return frame;
    };
    composite_optical_overlays_rgb(&rgb, clipping, peaking)
}

fn convert_rgb8_to_rgba(w: u32, h: u32, raw_rgb: &[u8]) -> RgbaFrame {
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in raw_rgb.chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    RgbaFrame {
        width: w,
        height: h,
        data: Arc::new(rgba),
    }
}

type FrameLruCache = Arc<parking_lot::Mutex<BoundedLru<PreviewFrameKey, RgbaFrame>>>;

/// 组件属性：`src` 为图片源，`state` 为视口状态 JSON。
#[derive(Debug, Clone, PartialEq, Props)]
pub struct PreviewViewportProps {
    /// 图片源：`data:` URI 或文件路径。
    pub src: Prop<SharedString>,
    /// 视口状态 JSON：`{ zoom, pan: { x, y } }`。
    pub state: Prop<SharedString>,
}

/// 属性共享槽：渲染线程按名字读取最新的 src 与 state。
#[derive(Clone)]
pub struct SharedProps {
    inner: Arc<SharedPropsInner>,
}

struct SharedPropsInner {
    src: parking_lot::Mutex<String>,
    state: parking_lot::Mutex<JsonValue>,
    render_params: parking_lot::Mutex<PreviewRenderParams>,
    generation: AtomicU64,
    state_generation: AtomicU64,
    decode_generation: AtomicU64,
    last_denoise_frame_rev: AtomicU64,
}

impl SharedProps {
    /// 读取当前图片源。
    pub fn src(&self) -> String {
        self.inner.src.lock().clone()
    }

    /// 读取当前状态 JSON。
    pub fn state(&self) -> JsonValue {
        self.inner.state.lock().clone()
    }

    /// 读取当前渲染参数快照。
    fn render_params(&self) -> PreviewRenderParams {
        self.inner.render_params.lock().clone()
    }

    /// 更新图片源；若与当前值相同则不递增代次，避免重复触发预览解码与 GPU 重绘。
    pub fn set_src(&self, src: String) -> u64 {
        let mut guard = self.inner.src.lock();
        if *guard == src {
            return self.inner.generation.load(Ordering::Acquire);
        }
        *guard = src;
        self.inner.decode_generation.fetch_add(1, Ordering::AcqRel);
        self.inner.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 更新状态 JSON；内容相同且降噪帧修订未变时返回 `false` 且不递增状态代次。
    /// 若 `adjust`/`crop`/`shadow_boost`/`one_to_one`/`denoiseRevision`/`beforeAfter` 或全局 `DENOISE_FRAME_REVISION` 变化，同时递增 `decode_generation`。
    pub fn set_state(&self, state: JsonValue) -> bool {
        let cur_denoise_rev = denoise_frame_revision();
        let prev_denoise_rev = self
            .inner
            .last_denoise_frame_rev
            .swap(cur_denoise_rev, Ordering::AcqRel);
        let denoise_rev_changed = cur_denoise_rev != prev_denoise_rev;
        let mut guard = self.inner.state.lock();
        if *guard == state && !denoise_rev_changed {
            return false;
        }
        *guard = state.clone();
        drop(guard);
        let next_params = parse_render_params(&state);
        let mut params_guard = self.inner.render_params.lock();
        let decode_changed =
            denoise_rev_changed || params_guard.cache_key() != next_params.cache_key();
        if decode_changed {
            *params_guard = next_params;
            self.inner.decode_generation.fetch_add(1, Ordering::AcqRel);
        }
        self.inner.state_generation.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// 当前图片源代次。
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    /// 当前状态代次。
    pub fn state_generation(&self) -> u64 {
        self.inner.state_generation.load(Ordering::Acquire)
    }

    /// 当前解码/烘焙代次（`src` 或渲染参数变化时递增；纯缩放/平移不变）。
    pub fn decode_generation(&self) -> u64 {
        self.inner.decode_generation.load(Ordering::Acquire)
    }
}

/// 为一次组件渲染创建属性共享槽。
pub fn shared_props(src: String, state: JsonValue) -> SharedProps {
    let params = parse_render_params(&state);
    SharedProps {
        inner: Arc::new(SharedPropsInner {
            src: parking_lot::Mutex::new(src),
            state: parking_lot::Mutex::new(state),
            render_params: parking_lot::Mutex::new(params),
            generation: AtomicU64::new(1),
            state_generation: AtomicU64::new(1),
            decode_generation: AtomicU64::new(1),
            last_denoise_frame_rev: AtomicU64::new(denoise_frame_revision()),
        }),
    }
}

/// 预览视口：包一张可缩放平移的图片，由 pitta-gpu 的 GPU 渲染器绘制。
///
/// `src` 是图片源（`data:` URI 或文件路径），`state` 是视口状态 JSON。
#[component]
pub fn PreviewViewport(props: PreviewViewportProps) -> impl IntoElement {
    let PreviewViewportProps { src, state } = props;
    let shared = shared_props(src.get().to_string(), parse_state(&state.get()));
    gpu_view()
        .renderer(move || PreviewGpu::from_shared(shared.clone()))
        .prop("src", move || JsonValue::String(src.get().to_string()))
        .prop("state", move || parse_state(&state.get()))
        .size_full()
}

/// 1x1 透明占位源：保证空 src 或异步加载期间 `PreviewRenderer` 始终存在。
fn transparent_fallback_source() -> PreviewSource {
    PreviewSource::from_frame(pitta_gpu::solid_frame(1, 1, [0, 0, 0, 0]))
}

/// 只读候选缓存目录：`<photo_parent>/.pt/thumbs`、`<photo_parent>/../.pt/thumbs` 与集中缓存目录。
/// 仅返回磁盘上已存在的目录，绝不在照片目录内创建 `.pt/thumbs`。
fn candidate_cache_dirs(path: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(3);
    let mut push_if_exists = |dir: PathBuf| {
        if dir.is_dir() && !dirs.iter().any(|existing| existing == &dir) {
            dirs.push(dir);
        }
    };
    if let Some(parent) = path.parent() {
        push_if_exists(parent.join(".pt").join("thumbs"));
        if let Some(grandparent) = parent.parent() {
            push_if_exists(grandparent.join(".pt").join("thumbs"));
        }
    }
    if let Some(default_dir) = pitta_tasks::scan::default_thumb_cache_dir() {
        push_if_exists(default_dir);
    }
    dirs
}

/// 按候选目录只读查找已落盘的 2560px 母版 JPEG 字节。
fn find_cached_master_bytes(
    source: &photo_domain::SourceFile,
    dirs: &[PathBuf],
) -> Option<Vec<u8>> {
    for dir in dirs {
        let manager = ImageManager::new_lazy(Some(dir.clone()));
        if let Some(bytes) = manager.cached_master_bytes(source) {
            return Some(bytes);
        }
    }
    None
}

/// 按候选目录只读查找已落盘的 440px 网格缩略图字节（异步母版解码前的即时占位）。
fn find_cached_thumb_bytes(
    source: &photo_domain::SourceFile,
    dirs: &[PathBuf],
) -> Option<Vec<u8>> {
    for dir in dirs {
        let manager = ImageManager::new_lazy(Some(dir.clone()));
        if let Some(thumb_path) = manager.get_cached_thumb_path(source, THUMB_SIZE_GRID)
            && let Ok(bytes) = std::fs::read(&thumb_path)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
    }
    None
}

/// 根据路径扩展名推断常规图片的 MIME 类型（不用于 RAW 格式）。
fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("tif" | "tiff") => "image/tiff",
        Some("bmp") => "image/bmp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    }
}

/// 是否为 RAW 格式。RAW 字节绝不能直接交给 `image::load_from_memory`。
fn is_raw_source(source: &photo_domain::SourceFile) -> bool {
    matches!(source.format, photo_domain::ImageFormat::Raw(_))
}

/// 预览源的两阶段加载计划。
enum LoadPlan {
    /// 可立即同步上传到 GPU（data URI 或已命中的 2560px 母版）。
    Ready(PreviewSource),
    /// 先展示可选的 440px 缩略图，同时在后台单工线程渐进解码/烘焙并唤醒渲染器。
    ThumbThenDecode {
        immediate: Option<PreviewSource>,
        cache_key: PreviewFrameKey,
        path: PathBuf,
        source: photo_domain::SourceFile,
        params: PreviewRenderParams,
    },
    /// 无效或空源。
    Empty,
}

/// 若当前照片在 `State` 中存在生效的降噪预览帧（且未处于 `beforeAfter` 或 `denoise_compare_original` 原片模式），
/// 立即提取并按需叠加光学辅助层（曝光溢出警告 / 对焦峰值）后返回可直接上传 GPU 的 `RgbaFrame`。
fn resolve_active_denoised_frame(path_str: &str, params: &PreviewRenderParams) -> Option<RgbaFrame> {
    if params.before_after || path_str.is_empty() {
        return None;
    }
    let raw_frame = crate::state::with_store(|store| {
        store.read(|s| {
            if s.denoise_compare_original {
                return None;
            }
            let dp = s.denoised_preview.as_ref()?;
            if dp.path == path_str
                || crate::clipboard::resolve_local_path_str(&dp.path) == path_str
            {
                Some(dp.frame.clone())
            } else {
                None
            }
        })
    })?;
    Some(apply_optical_overlays_to_rgba(
        raw_frame,
        params.clipping,
        params.focus_peaking,
    ))
}

fn plan_source_load(src: &str, params: &PreviewRenderParams) -> LoadPlan {
    let text = src.trim();
    if text.is_empty() {
        return LoadPlan::Empty;
    }
    if let Some(bytes) = decode_data_uri(text) {
        let encoded = EncodedImage::new("image/png", bytes);
        if params.has_optical_overlay()
            && let Ok(frame) = pitta_gpu::decode_encoded(&encoded)
        {
            let overlaid = apply_optical_overlays_to_rgba(
                frame,
                params.clipping,
                params.focus_peaking,
            );
            return LoadPlan::Ready(PreviewSource::from_frame(overlaid));
        }
        return LoadPlan::Ready(PreviewSource::from_encoded(encoded));
    }
    let path_str = crate::clipboard::resolve_local_path_str(text);
    if path_str.is_empty() {
        return LoadPlan::Empty;
    }
    if let Some(frame) = resolve_active_denoised_frame(&path_str, params) {
        return LoadPlan::Ready(PreviewSource::from_frame(frame));
    }
    let path = PathBuf::from(&path_str);
    let file_size = std::fs::metadata(&path).ok().map(|m| m.len());
    let Some(source) = pitta_tasks::source_file_of_path(&path_str, file_size) else {
        return LoadPlan::Empty;
    };
    let needs_bake = params.needs_bake();
    let has_overlay = params.has_optical_overlay();
    let wants_full_res = params.one_to_one;
    let cache_key = PreviewFrameKey {
        src: path_str.to_owned(),
        file_size,
        params: params.cache_key(),
    };
    let dirs = candidate_cache_dirs(&path);
    if !needs_bake
        && !has_overlay
        && !wants_full_res
        && let Some(bytes) = find_cached_master_bytes(&source, &dirs)
    {
        return LoadPlan::Ready(PreviewSource::from_encoded(EncodedImage::jpeg(bytes)));
    }
    let immediate = if needs_bake || has_overlay {
        None
    } else {
        find_cached_thumb_bytes(&source, &dirs)
            .map(|bytes| PreviewSource::from_encoded(EncodedImage::jpeg(bytes)))
    };
    LoadPlan::ThumbThenDecode {
        immediate,
        cache_key,
        path,
        source,
        params: params.clone(),
    }
}

/// 单条预览后台解码请求。
struct DecodeJob {
    decode_generation: u64,
    cache_key: PreviewFrameKey,
    path: PathBuf,
    source: photo_domain::SourceFile,
    params: PreviewRenderParams,
    shared: SharedProps,
    waker: SharedWaker,
    pending_frame: PendingFrame,
    frame_cache: FrameLruCache,
    cancel: Arc<AtomicBool>,
}

struct WorkerQueue {
    latest: Option<DecodeJob>,
    active_cancel: Arc<AtomicBool>,
    shutdown: bool,
    started: bool,
    #[cfg(test)]
    spawn_count: usize,
}

/// 单工最新优先（latest-wins）预览解码器：
/// - 每个 `PreviewGpu` 最多惰性派生 1 条后台线程，绝不因快速翻片无限 `thread::spawn`；
/// - 新请求到达立即置位旧请求取消令牌并覆盖待跑槽位，使 FlashRaw 解码中途快速中断；
/// - `Drop` 时置位退出与取消标记，线程干净收尾。
struct PreviewDecodeWorker {
    state: Arc<(parking_lot::Mutex<WorkerQueue>, parking_lot::Condvar)>,
}

impl PreviewDecodeWorker {
    fn new() -> Self {
        Self {
            state: Arc::new((
                parking_lot::Mutex::new(WorkerQueue {
                    latest: None,
                    active_cancel: Arc::new(AtomicBool::new(false)),
                    shutdown: false,
                    started: false,
                    #[cfg(test)]
                    spawn_count: 0,
                }),
                parking_lot::Condvar::new(),
            )),
        }
    }

    fn cancel_active(&self) {
        let (lock, _cv) = &*self.state;
        let mut q = lock.lock();
        q.active_cancel.store(true, Ordering::Release);
        q.latest = None;
    }

    fn submit(&self, job: DecodeJob) {
        let (lock, cv) = &*self.state;
        let should_spawn = {
            let mut q = lock.lock();
            if q.shutdown {
                return;
            }
            q.active_cancel.store(true, Ordering::Release);
            q.active_cancel = Arc::clone(&job.cancel);
            q.latest = Some(job);
            if !q.started {
                q.started = true;
                #[cfg(test)]
                {
                    q.spawn_count += 1;
                }
                true
            } else {
                false
            }
        };
        if should_spawn {
            let state = Arc::clone(&self.state);
            let _ = std::thread::Builder::new()
                .name("pitta-preview-worker".to_owned())
                .spawn(move || preview_worker_loop(state));
        }
        cv.notify_one();
    }
}

impl Drop for PreviewDecodeWorker {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        {
            let mut q = lock.lock();
            q.shutdown = true;
            q.active_cancel.store(true, Ordering::Release);
            q.latest = None;
        }
        cv.notify_one();
    }
}

fn preview_worker_loop(state: Arc<(parking_lot::Mutex<WorkerQueue>, parking_lot::Condvar)>) {
    let (lock, cv) = &*state;
    loop {
        let job = {
            let mut q = lock.lock();
            while q.latest.is_none() && !q.shutdown {
                cv.wait(&mut q);
            }
            if q.shutdown {
                return;
            }
            q.latest.take()
        };
        let Some(job) = job else {
            continue;
        };
        run_decode_job(job);
    }
}

fn publish_preview_frame(
    pending_frame: &PendingFrame,
    waker: &SharedWaker,
    shared: &SharedProps,
    decode_generation: u64,
    cancel: &AtomicBool,
    frame: RgbaFrame,
) {
    if cancel.load(Ordering::Acquire) || shared.decode_generation() != decode_generation {
        return;
    }
    *pending_frame.lock() = Some((decode_generation, frame));
    let current_waker = waker.lock().clone();
    if let Some(w) = current_waker {
        w.wake();
    }
}

fn run_decode_job(job: DecodeJob) {
    let is_stale = || {
        job.cancel.load(Ordering::Acquire) || job.shared.decode_generation() != job.decode_generation
    };
    if is_stale() {
        return;
    }
    // 1. 先查 LRU 缓存（可能被刚完成的同图同参数请求填热）。
    if let Some(cached) = job.frame_cache.lock().get(&job.cache_key).cloned() {
        publish_preview_frame(
            &job.pending_frame,
            &job.waker,
            &job.shared,
            job.decode_generation,
            &job.cancel,
            cached,
        );
        return;
    }
    let is_raw = is_raw_source(&job.source);
    // 2. 带调色/裁切/暗部提亮时，后台执行可取消烘焙（fit 走 2560px，1:1 放开 RAW 与常规图全尺寸）。
    if job.params.needs_bake() {
        let long_edge = if job.params.one_to_one {
            None
        } else {
            Some(pitta_imaging::MASTER_SIZE)
        };
        if let Ok(baked) = photo_engine::convert::bake_rgb8_for_denoise(
            &job.source,
            &job.params.adjust,
            long_edge,
            Some(Arc::clone(&job.cancel)),
        ) {
            if is_stale() {
                return;
            }
            let final_img = if job.params.shadow_boost {
                photo_engine::adjustments::apply_shadow_boost_preview8(&baked.image)
            } else {
                baked.image
            };
            if is_stale() {
                return;
            }
            let frame = if job.params.has_optical_overlay() {
                composite_optical_overlays_rgb(
                    &final_img,
                    job.params.clipping,
                    job.params.focus_peaking,
                )
            } else {
                convert_rgb8_to_rgba(final_img.width(), final_img.height(), final_img.as_raw())
            };
            if is_stale() {
                return;
            }
            job.frame_cache
                .lock()
                .insert(job.cache_key, frame.clone(), false);
            publish_preview_frame(
                &job.pending_frame,
                &job.waker,
                &job.shared,
                job.decode_generation,
                &job.cancel,
                frame,
            );
        }
        return;
    }
    // 3. 中性且 1:1：跳过 2560px 母版，直接解码原文件全分辨率（常规图与 RAW 均放开）。
    if job.params.one_to_one {
        if is_raw {
            if let Ok(baked) = photo_engine::convert::bake_rgb8_for_denoise(
                &job.source,
                &photo_domain::AdjustParams::default(),
                None,
                Some(Arc::clone(&job.cancel)),
            ) {
                if is_stale() {
                    return;
                }
                let frame = if job.params.has_optical_overlay() {
                    composite_optical_overlays_rgb(
                        &baked.image,
                        job.params.clipping,
                        job.params.focus_peaking,
                    )
                } else {
                    convert_rgb8_to_rgba(
                        baked.image.width(),
                        baked.image.height(),
                        baked.image.as_raw(),
                    )
                };
                if is_stale() {
                    return;
                }
                job.frame_cache
                    .lock()
                    .insert(job.cache_key, frame.clone(), false);
                publish_preview_frame(
                    &job.pending_frame,
                    &job.waker,
                    &job.shared,
                    job.decode_generation,
                    &job.cancel,
                    frame,
                );
            }
            return;
        }
        if let Ok(bytes) = std::fs::read(&job.path)
            && !bytes.is_empty()
            && !is_stale()
        {
            let encoded = EncodedImage::new(mime_for_path(&job.path), bytes);
            if let Ok(frame) = pitta_gpu::decode_encoded(&encoded) {
                let frame = apply_optical_overlays_to_rgba(
                    frame,
                    job.params.clipping,
                    job.params.focus_peaking,
                );
                if is_stale() {
                    return;
                }
                job.frame_cache
                    .lock()
                    .insert(job.cache_key, frame.clone(), false);
                publish_preview_frame(
                    &job.pending_frame,
                    &job.waker,
                    &job.shared,
                    job.decode_generation,
                    &job.cancel,
                    frame,
                );
            }
        }
        return;
    }
    // 4. RAW 阶段 2 快路径：提取 >= 1280px 相机内嵌 JPEG（如 DC-S1RM2 1920x1280 JpgFromRaw），
    //    约 10ms 呈现清晰过渡帧，随后再继续可取消的 2560px 母版解码。
    if is_raw
        && let Ok(embedded) = photo_engine::thumbnail::extract_raw_embedded_jpeg(&job.path)
        && let Some((w, h)) = photo_engine::thumbnail::jpeg_dimensions(&embedded)
        && w.max(h) >= RAW_FAST_EMBEDDED_MIN_EDGE
        && !is_stale()
        && let Ok(fast_frame) = pitta_gpu::decode_encoded(&EncodedImage::jpeg(embedded))
    {
        let fast_frame = apply_optical_overlays_to_rgba(
            fast_frame,
            job.params.clipping,
            job.params.focus_peaking,
        );
        publish_preview_frame(
            &job.pending_frame,
            &job.waker,
            &job.shared,
            job.decode_generation,
            &job.cancel,
            fast_frame,
        );
    }
    if is_stale() {
        return;
    }
    // 5. 阶段 3 完整 2560px 母版解码（带取消令牌，快速翻片可中断 FlashRaw）。
    let write_cache_dir = pitta_tasks::scan::default_thumb_cache_dir();
    let decoded = (|| -> Option<RgbaFrame> {
        if write_cache_dir.is_some() {
            let manager = ImageManager::new(write_cache_dir);
            if let Ok(encoded) = manager.load_master_image(&job.source, Some(Arc::clone(&job.cancel))) {
                if is_stale() {
                    return None;
                }
                if let Ok(frame) = pitta_gpu::decode_encoded(&encoded) {
                    return Some(frame);
                }
            }
        }
        if !is_raw && !is_stale() {
            let bytes = std::fs::read(&job.path).ok()?;
            if bytes.is_empty() {
                return None;
            }
            let encoded = EncodedImage::new(mime_for_path(&job.path), bytes);
            return pitta_gpu::decode_encoded(&encoded).ok();
        }
        None
    })();
    if let Some(frame) = decoded {
        let frame = apply_optical_overlays_to_rgba(
            frame,
            job.params.clipping,
            job.params.focus_peaking,
        );
        if is_stale() {
            return;
        }
        job.frame_cache
            .lock()
            .insert(job.cache_key, frame.clone(), false);
        publish_preview_frame(
            &job.pending_frame,
            &job.waker,
            &job.shared,
            job.decode_generation,
            &job.cancel,
            frame,
        );
    }
}

/// 预览 GPU 状态辅助：无真实纹理帧时使用透明背景与 0 不透明度，让底层缩略图直接透出。
fn state_with_initial_transparency(state: &JsonValue, has_real_frame: bool) -> JsonValue {
    if has_real_frame {
        return state.clone();
    }
    let mut obj = match state.as_object() {
        Some(map) => map.clone(),
        None => serde_json::Map::new(),
    };
    obj.insert("background".into(), JsonValue::from("#00000000"));
    obj.insert("opacity".into(), JsonValue::from(0.0));
    JsonValue::Object(obj)
}

/// pitta-gpu 预览渲染器：持有渲染线程上的 PreviewRenderer、有界帧 LRU 缓存与单工最新优先解码器。
pub struct PreviewGpu {
    renderer: Option<PreviewRenderer>,
    shared: Option<SharedProps>,
    loaded_src_generation: u64,
    loaded_decode_generation: u64,
    loaded_denoise_frame_rev: u64,
    applied_state_generation: u64,
    has_real_frame: bool,
    waker: SharedWaker,
    pending_frame: PendingFrame,
    frame_cache: FrameLruCache,
    worker: PreviewDecodeWorker,
}

impl PreviewGpu {
    /// 从组件的属性共享槽构造。
    pub fn from_shared(shared: SharedProps) -> Self {
        Self {
            renderer: None,
            shared: Some(shared),
            loaded_src_generation: 0,
            loaded_decode_generation: 0,
            loaded_denoise_frame_rev: 0,
            applied_state_generation: 0,
            has_real_frame: false,
            waker: Arc::new(parking_lot::Mutex::new(None)),
            pending_frame: Arc::new(parking_lot::Mutex::new(None)),
            frame_cache: Arc::new(parking_lot::Mutex::new(BoundedLru::new(
                PREVIEW_FRAME_LRU_CAPACITY,
            ))),
            worker: PreviewDecodeWorker::new(),
        }
    }

    /// 构造初始渲染器配置（即使 `src` 为空或未就绪，也会给出 1x1 透明占位源）。
    #[allow(dead_code)]
    pub fn build_initial_config(src: &str, state: &JsonValue) -> PreviewRendererConfig {
        let source = Self::load_source(src).unwrap_or_else(transparent_fallback_source);
        let mut preview_state = PreviewState {
            zoom: 1.0,
            ..Default::default()
        };
        if let Some(v) = state.get("zoom").and_then(JsonValue::as_f64) {
            preview_state.zoom = v;
        }
        PreviewRendererConfig::new(source).with_state(preview_state)
    }

    /// 同步加载预览源（`data:` URI、已缓存 2560px 母版，或小体积常规图片）。
    ///
    /// RAW 文件未命中母版缓存时返回 `None`（由 `PreviewGpu` 后台线程解码），
    /// 绝不把原始 RAW 字节当作 JPEG 交给 `image::load_from_memory`。
    #[allow(dead_code)]
    pub fn load_source(src: &str) -> Option<PreviewSource> {
        match plan_source_load(src, &PreviewRenderParams::default()) {
            LoadPlan::Ready(source) => Some(source),
            LoadPlan::ThumbThenDecode {
                immediate,
                path,
                source,
                ..
            } => {
                if !is_raw_source(&source)
                    && let Ok(bytes) = std::fs::read(&path)
                    && !bytes.is_empty()
                {
                    let mime = mime_for_path(&path);
                    return Some(PreviewSource::from_encoded(EncodedImage::new(mime, bytes)));
                }
                immediate
            }
            LoadPlan::Empty => None,
        }
    }

    /// 按「内存 LRU 缓存 -> 已缓存母版 -> 缩略图 + 单工最新优先后台解码/烘焙」策略启动加载。
    /// 当 `keep_previous_on_miss` 为 `true`（同图仅调整参数变化）且未命中缓存时返回 `None`，
    /// 让渲染器继续保留上一帧纹理，避免调色或切换 1:1 时闪烁。
    fn start_load(
        &self,
        src: &str,
        params: PreviewRenderParams,
        shared: SharedProps,
        decode_generation: u64,
        keep_previous_on_miss: bool,
    ) -> Option<PreviewSource> {
        *self.pending_frame.lock() = None;
        let trimmed = src.trim();
        if !trimmed.is_empty() && !trimmed.starts_with("data:") {
            let path_str = crate::clipboard::resolve_local_path_str(trimmed);
            if let Some(denoised_frame) = resolve_active_denoised_frame(&path_str, &params) {
                self.worker.cancel_active();
                return Some(PreviewSource::from_frame(denoised_frame));
            }
            let file_size = std::fs::metadata(&path_str).ok().map(|m| m.len());
            let key = PreviewFrameKey {
                src: path_str,
                file_size,
                params: params.cache_key(),
            };
            if let Some(cached) = self.frame_cache.lock().get(&key).cloned() {
                self.worker.cancel_active();
                return Some(PreviewSource::from_frame(cached));
            }
        }
        match plan_source_load(src, &params) {
            LoadPlan::Ready(source) => {
                self.worker.cancel_active();
                Some(source)
            }
            LoadPlan::ThumbThenDecode {
                immediate,
                cache_key,
                path,
                source,
                params,
            } => {
                self.worker.submit(DecodeJob {
                    decode_generation,
                    cache_key,
                    path,
                    source,
                    params,
                    shared,
                    waker: Arc::clone(&self.waker),
                    pending_frame: self.pending_frame.clone(),
                    frame_cache: self.frame_cache.clone(),
                    cancel: Arc::new(AtomicBool::new(false)),
                });
                if keep_previous_on_miss {
                    None
                } else {
                    Some(immediate.unwrap_or_else(transparent_fallback_source))
                }
            }
            LoadPlan::Empty => {
                self.worker.cancel_active();
                Some(transparent_fallback_source())
            }
        }
    }

    /// 取出后台解码/烘焙完成且代次匹配的 RGBA 帧；丢弃过期帧。
    fn take_ready_frame(&self, current_decode_generation: u64) -> Option<RgbaFrame> {
        let mut slot = self.pending_frame.lock();
        match slot.as_ref() {
            Some((frame_gen, _)) if *frame_gen == current_decode_generation => {
                slot.take().map(|(_, f)| f)
            }
            Some((frame_gen, _)) if *frame_gen < current_decode_generation => {
                *slot = None;
                None
            }
            _ => None,
        }
    }
}

/// 解析 `data:` URI 的字节（只支持 base64）。
pub fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.contains(";base64") {
        return None;
    }
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for c in payload.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// 解析视口状态 JSON；解析失败时返回 `null`。
fn parse_state(text: &str) -> JsonValue {
    serde_json::from_str::<JsonValue>(text).unwrap_or(JsonValue::Null)
}

impl GpuRenderer for PreviewGpu {
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        let Some(shared) = &self.shared else { return };
        match name {
            "src" => {
                let next = value.and_then(JsonValue::as_str).unwrap_or("");
                let prev_gen = shared.generation();
                let next_gen = shared.set_src(next.to_owned());
                if next_gen != prev_gen
                    && let Some(waker) = self.waker.lock().clone()
                {
                    waker.wake();
                }
            }
            "state" => {
                if let Some(state) = value {
                    if shared.set_state(state.clone())
                        && let Some(waker) = self.waker.lock().clone()
                    {
                        waker.wake();
                    }
                }
            }
            _ => {}
        }
    }

    fn prepare(&mut self, cx: &nsh_gpu::GpuContext<'_>) {
        // nsh 0.11.0 会在无 GPU 视图 30s 后自动关闭旧 wgpu::Device：
        // 先显式释放绑定在旧设备上的 PreviewRenderer，并刷新共享 GpuWaker 槽位指向新设备。
        self.renderer = None;
        *self.waker.lock() = Some(cx.waker().clone());
        let Some(shared) = &self.shared else { return };
        // 首帧前始终构造渲染器（空 src 或异步加载中回退 1x1 透明占位帧）。
        let src_gen = shared.generation();
        let decode_gen = shared.decode_generation();
        let state_gen = shared.state_generation();
        let params = shared.render_params();
        let initial_source = self
            .start_load(&shared.src(), params, shared.clone(), decode_gen, false)
            .unwrap_or_else(transparent_fallback_source);
        let raw_state = shared.state();
        let mut preview_state = PreviewState {
            zoom: 1.0,
            ..Default::default()
        };
        if let Some(v) = raw_state.get("zoom").and_then(JsonValue::as_f64) {
            preview_state.zoom = v;
        }
        let config = PreviewRendererConfig::new(initial_source).with_state(preview_state);
        let mut renderer = PreviewRenderer::new(config);
        GpuRenderer::prepare(&mut renderer, cx);
        self.has_real_frame = renderer.has_real_visual_frame();
        let eff_state = state_with_initial_transparency(&raw_state, self.has_real_frame);
        GpuRenderer::set_prop(&mut renderer, "state", Some(&eff_state));
        self.renderer = Some(renderer);
        self.loaded_src_generation = src_gen;
        self.loaded_decode_generation = decode_gen;
        self.loaded_denoise_frame_rev = denoise_frame_revision();
        self.applied_state_generation = state_gen;
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let Some(shared) = &self.shared else { return };
        let src_gen = shared.generation();
        let decode_gen = shared.decode_generation();
        let cur_denoise_rev = denoise_frame_revision();
        if self.loaded_src_generation != src_gen
            || self.loaded_decode_generation != decode_gen
            || self.loaded_denoise_frame_rev != cur_denoise_rev
        {
            let keep_prev = self.loaded_src_generation == src_gen;
            let params = shared.render_params();
            if let Some(source) =
                self.start_load(&shared.src(), params, shared.clone(), decode_gen, keep_prev)
                && let Some(renderer) = self.renderer.as_mut()
            {
                if !keep_prev {
                    renderer.clear_visual_frame();
                }
                renderer.set_source(source);
                renderer.poll_async_decoded();
                self.has_real_frame = renderer.has_real_visual_frame();
                let eff_state =
                    state_with_initial_transparency(&shared.state(), self.has_real_frame);
                GpuRenderer::set_prop(renderer, "state", Some(&eff_state));
            }
            self.loaded_src_generation = src_gen;
            self.loaded_decode_generation = decode_gen;
            self.loaded_denoise_frame_rev = cur_denoise_rev;
        }
        if let Some(rgba) = self.take_ready_frame(decode_gen)
            && let Some(renderer) = self.renderer.as_mut()
        {
            renderer.set_source(PreviewSource::from_frame(rgba));
            self.has_real_frame = renderer.has_real_visual_frame();
            let eff_state = state_with_initial_transparency(&shared.state(), self.has_real_frame);
            GpuRenderer::set_prop(renderer, "state", Some(&eff_state));
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.poll_async_decoded();
            let now_has_real = renderer.has_real_visual_frame();
            let transitioned_real = now_has_real != self.has_real_frame;
            self.has_real_frame = now_has_real;
            let state_gen = shared.state_generation();
            if transitioned_real || self.applied_state_generation != state_gen {
                let eff_state =
                    state_with_initial_transparency(&shared.state(), self.has_real_frame);
                GpuRenderer::set_prop(renderer, "state", Some(&eff_state));
                self.applied_state_generation = state_gen;
            }
            GpuRenderer::render(renderer, frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pitta-preview-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_jpeg_bytes(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb(rgb));
        let mut bytes = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .unwrap();
        bytes
    }

    #[test]
    fn test_decode_data_uri_png_header() {
        let bytes = decode_data_uri("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!(&bytes[..4], b"\x89PNG");
    }

    #[test]
    fn test_load_source_rejects_empty() {
        assert!(PreviewGpu::load_source("  ").is_none());
    }

    #[test]
    fn test_empty_src_initializes_transparent_fallback_source() {
        let config = PreviewGpu::build_initial_config("", &parse_state("{\"zoom\": 1.5}"));
        assert_eq!(config.state.zoom, 1.5);
        let frame = config.source.clone().decode().unwrap();
        assert_eq!((frame.width, frame.height), (1, 1));
        assert_eq!(&*frame.data, &[0, 0, 0, 0]);
        let renderer = PreviewRenderer::new(config);
        assert_eq!(renderer.texture_size(), None);
    }

    #[test]
    fn test_candidate_cache_dirs_finds_parent_and_grandparent_pt_thumbs() {
        let root = temp_dir("candidates");
        let sub = root.join("sub");
        std::fs::create_dir_all(root.join(".pt").join("thumbs")).unwrap();
        std::fs::create_dir_all(sub.join(".pt").join("thumbs")).unwrap();
        let photo = sub.join("bird.RW2");

        let dirs = candidate_cache_dirs(&photo);
        assert!(dirs.contains(&sub.join(".pt").join("thumbs")));
        assert!(dirs.contains(&root.join(".pt").join("thumbs")));
        assert!(dirs.iter().position(|d| d == &sub.join(".pt").join("thumbs")).unwrap()
            < dirs.iter().position(|d| d == &root.join(".pt").join("thumbs")).unwrap());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_master_cache_resolution_hits_pt_thumbs_for_raw() {
        let root = temp_dir("raw-master");
        let thumbs = root.join(".pt").join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let raw_path = root.join("sample.RW2");
        std::fs::write(&raw_path, b"NOT_A_JPEG_RAW_PAYLOAD").unwrap();
        let size = std::fs::metadata(&raw_path).unwrap().len();
        let source = pitta_tasks::source_file_of_path(&raw_path.to_string_lossy(), Some(size)).unwrap();

        // 未命中母版缓存时，绝不能把 RAW 字节当作 JPEG 返回。
        assert!(PreviewGpu::load_source(&raw_path.to_string_lossy()).is_none());
        assert!(matches!(
            plan_source_load(&raw_path.to_string_lossy(), &PreviewRenderParams::default()),
            LoadPlan::ThumbThenDecode { immediate: None, .. }
        ));

        // 写入 2560px 母版到 .pt/thumbs 后，直接命中 Ready 快路径且可解码。
        let master_bytes = make_jpeg_bytes(16, 12, [20, 140, 220]);
        let mgr = ImageManager::new_lazy(Some(thumbs.clone()));
        let master_path = mgr
            .thumbnail_cache()
            .unwrap()
            .expected_path(&source, pitta_imaging::MASTER_SIZE, "std");
        std::fs::write(&master_path, &master_bytes).unwrap();

        match plan_source_load(&raw_path.to_string_lossy(), &PreviewRenderParams::default()) {
            LoadPlan::Ready(src) => {
                let frame = src.decode().unwrap();
                assert_eq!((frame.width, frame.height), (16, 12));
            }
            _ => panic!("应直接命中 .pt/thumbs 中的 2560px 母版缓存"),
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_load_source_data_uri_and_jpeg_file() {
        let root = temp_dir("jpeg-data");
        let jpeg_path = root.join("photo.jpg");
        let bytes = make_jpeg_bytes(8, 6, [200, 90, 40]);
        std::fs::write(&jpeg_path, &bytes).unwrap();

        let from_file = PreviewGpu::load_source(&jpeg_path.to_string_lossy()).unwrap();
        let f1 = from_file.decode().unwrap();
        assert_eq!((f1.width, f1.height), (8, 6));

        // 验证 file:/// URI（含空格与中文百分号编码）在 Windows/POSIX 上均能正确加载
        let unicode_path = root.join("白鹭 01.jpg");
        std::fs::write(&unicode_path, &bytes).unwrap();
        let file_uri = crate::clipboard::uri_list(&unicode_path).trim().to_owned();
        let from_file_uri = PreviewGpu::load_source(&file_uri).unwrap();
        let f_uri = from_file_uri.decode().unwrap();
        assert_eq!((f_uri.width, f_uri.height), (8, 6));

        let tiny_png_uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let from_uri = PreviewGpu::load_source(tiny_png_uri).unwrap();
        let f2 = from_uri.decode().unwrap();
        assert_eq!((f2.width, f2.height), (1, 1));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_shared_props_generation_bumps() {
        let shared = shared_props("a".into(), JsonValue::Null);
        assert_eq!(shared.generation(), 1);
        // 相同 src 不递增 generation（去重，避免冗余重载）。
        assert_eq!(shared.set_src("a".into()), 1);
        assert_eq!(shared.generation(), 1);
        // 不同 src 递增 generation。
        assert_eq!(shared.set_src("b".into()), 2);
        assert_eq!(shared.src(), "b");
        assert_eq!(shared.set_src("b".into()), 2);

        // 相同 state JSON 返回 false 且不递增 state_generation。
        let s1 = parse_state(r#"{"zoom":1.5,"pan":{"x":0,"y":0}}"#);
        assert_eq!(shared.state_generation(), 1);
        assert!(shared.set_state(s1.clone()));
        assert_eq!(shared.state_generation(), 2);
        assert!(!shared.set_state(s1));
        assert_eq!(shared.state_generation(), 2);
    }

    #[test]
    fn test_preview_frame_lru_cache_hits_synchronously_and_is_bounded() {
        let root = temp_dir("lru-hit");
        let photo = root.join("bird.jpg");
        std::fs::write(&photo, make_jpeg_bytes(12, 8, [10, 150, 220])).unwrap();
        let file_size = std::fs::metadata(&photo).unwrap().len();

        let shared = shared_props(photo.to_string_lossy().to_string(), JsonValue::Null);
        let gpu = PreviewGpu::from_shared(shared.clone());

        // 预先写入 LRU 帧缓存，验证 start_load 同步命中且不派生后台线程。
        let cached_frame = pitta_gpu::solid_frame(12, 8, [10, 150, 220, 255]);
        let default_params = PreviewRenderParams::default();
        gpu.frame_cache.lock().insert(
            PreviewFrameKey {
                src: photo.to_string_lossy().to_string(),
                file_size: Some(file_size),
                params: default_params.cache_key(),
            },
            cached_frame.clone(),
            false,
        );
        let src = gpu
            .start_load(&photo.to_string_lossy(), default_params.clone(), shared, 1, false)
            .unwrap();
        let decoded = src.decode().unwrap();
        assert_eq!((decoded.width, decoded.height), (12, 8));
        assert_eq!(gpu.worker.state.0.lock().spawn_count, 0);

        // 插入超过 PREVIEW_FRAME_LRU_CAPACITY 的帧时容量保持有界。
        {
            let mut lru = gpu.frame_cache.lock();
            for i in 0..(PREVIEW_FRAME_LRU_CAPACITY + 5) {
                lru.insert(
                    PreviewFrameKey {
                        src: format!("/tmp/photo-{i}.jpg"),
                        file_size: Some(i as u64),
                        params: default_params.cache_key(),
                    },
                    pitta_gpu::solid_frame(2, 2, [0, 0, 0, 255]),
                    false,
                );
            }
            assert_eq!(lru.len(), PREVIEW_FRAME_LRU_CAPACITY);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_preview_decode_worker_single_thread_latest_wins_and_caches_frame() {
        let root = temp_dir("worker-latest");
        let p1 = root.join("one.jpg");
        let p2 = root.join("two.jpg");
        std::fs::write(&p1, make_jpeg_bytes(16, 12, [220, 40, 40])).unwrap();
        std::fs::write(&p2, make_jpeg_bytes(20, 10, [40, 220, 80])).unwrap();

        let shared = shared_props(p1.to_string_lossy().to_string(), JsonValue::Null);
        let gpu = PreviewGpu::from_shared(shared.clone());
        let default_params = PreviewRenderParams::default();

        // 连续提交两次加载：只派生 1 条单工线程，且最终帧属于最新代次 p2。
        let _ = gpu.start_load(&p1.to_string_lossy(), default_params.clone(), shared.clone(), 1, false);
        let gen2 = shared.set_src(p2.to_string_lossy().to_string());
        assert_eq!(gen2, 2);
        let decode_gen2 = shared.decode_generation();
        let _ = gpu.start_load(&p2.to_string_lossy(), default_params.clone(), shared.clone(), decode_gen2, false);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let frame = loop {
            if let Some(f) = gpu.take_ready_frame(decode_gen2) {
                break f;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "single preview worker timed out decoding p2"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!((frame.width, frame.height), (20, 10));
        assert_eq!(
            gpu.worker.state.0.lock().spawn_count,
            1,
            "PreviewDecodeWorker must spawn at most 1 thread"
        );
        // 解码结果已进入 LRU，再次加载 p2 同步 0ms 命中。
        let hit = gpu
            .start_load(&p2.to_string_lossy(), default_params, shared, decode_gen2, false)
            .unwrap();
        let f_hit = hit.decode().unwrap();
        assert_eq!((f_hit.width, f_hit.height), (20, 10));

        drop(gpu);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_parse_state_reads_zoom() {
        let value = parse_state("{\"zoom\": 2.5}");
        assert_eq!(value.get("zoom").and_then(JsonValue::as_f64), Some(2.5));
    }

    #[test]
    fn test_parse_state_invalid_is_null() {
        assert!(parse_state("not json").is_null());
    }

    #[test]
    fn test_parse_render_params_adjust_crop_and_one_to_one() {
        let state = parse_state(
            r#"{
                "zoom": 1.0,
                "one_to_one": true,
                "shadow_boost": true,
                "adjust": {
                    "exposure": 1.25,
                    "contrast": 15,
                    "saturation": -20,
                    "shadows": 30,
                    "highlights": -10,
                    "temperature": 12,
                    "tint": -5
                },
                "crop": {
                    "x": 0.1,
                    "y": 0.2,
                    "w": 0.5,
                    "h": 0.4,
                    "rotation": 3.5,
                    "quarterTurns": 1,
                    "flipH": true,
                    "flipV": false
                }
            }"#,
        );
        let params = parse_render_params(&state);
        assert!(params.one_to_one);
        assert!(params.shadow_boost);
        assert!(params.needs_bake());
        assert!((params.adjust.exposure - 1.25).abs() < 1e-5);
        assert_eq!(params.adjust.contrast, 15);
        assert_eq!(params.adjust.saturation, -20);
        assert_eq!(params.adjust.shadows, 30);
        assert_eq!(params.adjust.highlights, -10);
        assert_eq!(params.adjust.temperature, 12);
        assert_eq!(params.adjust.tint, -5);
        let c = params.adjust.crop;
        assert!((c.left - 0.1).abs() < 1e-4);
        assert!((c.top - 0.2).abs() < 1e-4);
        assert!((c.right - 0.6).abs() < 1e-4);
        assert!((c.bottom - 0.6).abs() < 1e-4);
        assert!((c.angle - 3.5).abs() < 1e-3);
        assert_eq!(c.quarter_turns, 1);
        assert!(c.flip_h);
        assert!(!c.flip_v);

        // 也支持 crop 嵌套在 adjust.crop 中
        let nested = parse_state(
            r#"{ "adjust": { "exposure": 0, "crop": { "x": 0.25, "y": 0.0, "w": 0.5, "h": 1.0 } } }"#,
        );
        let nested_params = parse_render_params(&nested);
        assert!(nested_params.needs_bake());
        assert!((nested_params.adjust.crop.left - 0.25).abs() < 1e-4);
        assert!((nested_params.adjust.crop.right - 0.75).abs() < 1e-4);
    }

    #[test]
    fn test_preview_cache_key_and_decode_generation_track_render_params() {
        let base = parse_state(r#"{"zoom":1.0,"pan":{"x":0,"y":0},"one_to_one":false}"#);
        let panned = parse_state(r#"{"zoom":2.0,"pan":{"x":40,"y":-10},"one_to_one":false}"#);
        let exposed = parse_state(
            r#"{"zoom":2.0,"pan":{"x":40,"y":-10},"one_to_one":false,"adjust":{"exposure":1.0}}"#,
        );
        let cropped = parse_state(
            r#"{"zoom":2.0,"pan":{"x":40,"y":-10},"one_to_one":false,"adjust":{"exposure":1.0},"crop":{"x":0.1,"y":0.1,"w":0.5,"h":0.5}}"#,
        );

        let k_base = PreviewFrameKey {
            src: "/tmp/a.jpg".into(),
            file_size: Some(123),
            params: parse_render_params(&base).cache_key(),
        };
        let k_panned = PreviewFrameKey {
            src: "/tmp/a.jpg".into(),
            file_size: Some(123),
            params: parse_render_params(&panned).cache_key(),
        };
        let k_exposed = PreviewFrameKey {
            src: "/tmp/a.jpg".into(),
            file_size: Some(123),
            params: parse_render_params(&exposed).cache_key(),
        };
        let k_cropped = PreviewFrameKey {
            src: "/tmp/a.jpg".into(),
            file_size: Some(123),
            params: parse_render_params(&cropped).cache_key(),
        };
        assert_eq!(k_base, k_panned);
        assert_ne!(k_base, k_exposed);
        assert_ne!(k_exposed, k_cropped);

        let shared = shared_props("/tmp/a.jpg".into(), base);
        assert_eq!(shared.decode_generation(), 1);
        assert!(shared.set_state(panned));
        // 纯缩放/平移不触发重新解码
        assert_eq!(shared.decode_generation(), 1);
        assert!(shared.set_state(exposed));
        assert_eq!(shared.decode_generation(), 2);
        assert!(shared.set_state(cropped));
        assert_eq!(shared.decode_generation(), 3);
    }

    #[test]
    fn test_worker_bakes_exposure_and_crop_pixels_and_keeps_previous_on_miss() {
        let root = temp_dir("bake-pixels");
        let photo = root.join("gray.png");
        let img = image::RgbImage::from_pixel(40, 20, image::Rgb([80, 80, 80]));
        img.save(&photo).unwrap();
        let photo_str = photo.to_string_lossy().to_string();

        let shared = shared_props(photo_str.clone(), parse_state(r#"{"zoom":1.0}"#));
        let gpu = PreviewGpu::from_shared(shared.clone());

        let wait_frame = |decode_gen: u64| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(f) = gpu.take_ready_frame(decode_gen) {
                    return f;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for decode_gen={decode_gen}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        // 1. 中性加载（原尺寸 40x20，亮度 80）
        let _ = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), 1, false);
        let base_frame = wait_frame(1);
        assert_eq!((base_frame.width, base_frame.height), (40, 20));
        let base_r = base_frame.data[0];

        // 2. +2EV 曝光且同图刷新（keep_previous_on_miss=true 时同步返回 None 避免闪烁）
        assert!(shared.set_state(parse_state(r#"{"zoom":1.0,"adjust":{"exposure":2.0}}"#)));
        let gen_exp = shared.decode_generation();
        assert_eq!(gen_exp, 2);
        let sync_res = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), gen_exp, true);
        assert!(sync_res.is_none(), "same-src cache miss must keep previous frame visible");
        let exp_frame = wait_frame(gen_exp);
        assert_eq!((exp_frame.width, exp_frame.height), (40, 20));
        assert!(
            exp_frame.data[0] > base_r.saturating_add(40),
            "expected +2EV exposure to brighten pixel: base={base_r}, baked={}",
            exp_frame.data[0]
        );

        // 3. 裁切右半图（w=0.5, h=1.0）
        assert!(shared.set_state(parse_state(
            r#"{"zoom":1.0,"adjust":{"exposure":2.0},"crop":{"x":0.5,"y":0.0,"w":0.5,"h":1.0}}"#
        )));
        let gen_crop = shared.decode_generation();
        assert_eq!(gen_crop, 3);
        let _ = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), gen_crop, true);
        let crop_frame = wait_frame(gen_crop);
        assert_eq!((crop_frame.width, crop_frame.height), (20, 20));

        // 4. shadow_boost 暗部提亮应比中性帧更亮
        assert!(shared.set_state(parse_state(r#"{"zoom":1.0,"shadow_boost":true}"#)));
        let gen_sb = shared.decode_generation();
        let _ = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), gen_sb, true);
        let sb_frame = wait_frame(gen_sb);
        assert!(
            sb_frame.data[0] > base_r,
            "expected shadow_boost to brighten dark-mid pixel: base={base_r}, boosted={}",
            sb_frame.data[0]
        );

        drop(gpu);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_parse_render_params_clipping_and_focus_peaking_and_cache_key() {
        use photo_engine::peaking::{FocusPeakingColor, FocusPeakingMode};

        let base = parse_state(r#"{"zoom":1.0}"#);
        let clip_a = parse_state(r#"{"zoom":1.0,"clipping":true}"#);
        let clip_b = parse_state(r#"{"zoom":1.0,"show_clipping":true}"#);
        let peak_off_red = parse_state(
            r#"{"zoom":1.0,"focus_peaking":{"mode":"off","color":"red","sensitivity":"high"}}"#,
        );
        let peak_details = parse_state(
            r#"{"zoom":1.0,"focus_peaking":{"mode":"details","color":"cyan","sensitivity":"high"}}"#,
        );
        let peak_edge = parse_state(
            r#"{"zoom":1.0,"focus_peaking":{"mode":"edge","color":"red","sensitivity":"low"}}"#,
        );

        let p_base = parse_render_params(&base);
        let p_clip_a = parse_render_params(&clip_a);
        let p_clip_b = parse_render_params(&clip_b);
        let p_off_red = parse_render_params(&peak_off_red);
        let p_details = parse_render_params(&peak_details);
        let p_edge = parse_render_params(&peak_edge);

        assert!(!p_base.clipping);
        assert!(p_clip_a.clipping);
        assert!(p_clip_b.clipping);
        assert_eq!(p_clip_a.cache_key(), p_clip_b.cache_key());
        assert_ne!(p_base.cache_key(), p_clip_a.cache_key());

        // Peaking off normalizes color & sensitivity so it matches base cache key
        assert_eq!(p_base.cache_key(), p_off_red.cache_key());

        assert_eq!(p_details.focus_peaking.mode, FocusPeakingMode::Details);
        assert_eq!(p_details.focus_peaking.color, FocusPeakingColor::Cyan);
        assert!((p_details.focus_peaking.sensitivity - 0.80).abs() < 1e-4);

        assert_eq!(p_edge.focus_peaking.mode, FocusPeakingMode::Edge);
        assert_eq!(p_edge.focus_peaking.color, FocusPeakingColor::Red);
        assert!((p_edge.focus_peaking.sensitivity - 0.30).abs() < 1e-4);

        assert_ne!(p_base.cache_key(), p_details.cache_key());
        assert_ne!(p_details.cache_key(), p_edge.cache_key());

        // SharedProps bumps decode_generation on clipping / peaking changes
        let shared = shared_props("/tmp/a.jpg".into(), base);
        assert_eq!(shared.decode_generation(), 1);
        assert!(shared.set_state(clip_a));
        assert_eq!(shared.decode_generation(), 2);
        assert!(shared.set_state(peak_details));
        assert_eq!(shared.decode_generation(), 3);
    }

    #[test]
    fn test_composite_clipping_and_focus_peaking_pixel_overlays() {
        use photo_engine::peaking::{FocusPeakingColor, FocusPeakingConfig, FocusPeakingMode};

        // 1. Exposure clipping: pure white -> red tint (~0.7), pure black -> blue tint (~0.7), mid-gray unchanged
        let mut clip_img = image::RgbImage::from_pixel(12, 4, image::Rgb([120, 120, 120]));
        for y in 0..4 {
            for x in 0..4 {
                clip_img.put_pixel(x, y, image::Rgb([255, 255, 255]));
            }
            for x in 8..12 {
                clip_img.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        let clip_frame =
            composite_optical_overlays_rgb(&clip_img, true, FocusPeakingConfig::default());
        let px_at = |frame: &RgbaFrame, x: u32, y: u32| -> [u8; 4] {
            let off = ((y * frame.width + x) * 4) as usize;
            [
                frame.data[off],
                frame.data[off + 1],
                frame.data[off + 2],
                frame.data[off + 3],
            ]
        };
        // Highlight pixel (1,1): white blended with red at 0.7 -> R=255, G≈76, B≈76
        let hi = px_at(&clip_frame, 1, 1);
        assert_eq!(hi[0], 255);
        assert!((70..=85).contains(&hi[1]), "expected ~76 green on red highlight overlay, got {hi:?}");
        assert!((70..=85).contains(&hi[2]), "expected ~76 blue on red highlight overlay, got {hi:?}");
        // Mid-gray pixel (5,1): untouched
        assert_eq!(px_at(&clip_frame, 5, 1), [120, 120, 120, 255]);
        // Shadow pixel (10,1): black blended with blue at 0.7 -> R=0, G=0, B≈179
        let lo = px_at(&clip_frame, 10, 1);
        assert_eq!(lo[0], 0);
        assert_eq!(lo[1], 0);
        assert!((170..=186).contains(&lo[2]), "expected ~179 blue on shadow overlay, got {lo:?}");

        // 2. Focus peaking: high-contrast sharp edge gets highlighted with selected color
        let sharp = image::RgbImage::from_fn(24, 24, |x, y| {
            let v = if x < 12 { 30 } else if (x + y) % 2 == 0 { 225 } else { 30 };
            image::Rgb([v, v, v])
        });
        let peak_green = composite_optical_overlays_rgb(
            &sharp,
            false,
            FocusPeakingConfig {
                mode: FocusPeakingMode::Details,
                color: FocusPeakingColor::Green,
                sensitivity: 0.55,
            },
        );
        let peak_cyan_edge = composite_optical_overlays_rgb(
            &sharp,
            false,
            FocusPeakingConfig {
                mode: FocusPeakingMode::Edge,
                color: FocusPeakingColor::Cyan,
                sensitivity: 0.55,
            },
        );
        // Flat left area (x=4, y=12) stays untouched [30, 30, 30, 255]
        assert_eq!(px_at(&peak_green, 4, 12), [30, 30, 30, 255]);
        // Sharp right checkerboard has green-tinted pixels (G > R + 40)
        let green_hits = peak_green
            .data
            .chunks_exact(4)
            .filter(|p| p[1] > p[0].saturating_add(40) && p[1] > p[2].saturating_add(40))
            .count();
        assert!(green_hits > 30, "expected green peaking hits, got {green_hits}");
        // Edge cyan hits (B > R + 40 and G > R + 40)
        let cyan_hits = peak_cyan_edge
            .data
            .chunks_exact(4)
            .filter(|p| p[1] > p[0].saturating_add(40) && p[2] > p[0].saturating_add(40))
            .count();
        assert!(cyan_hits > 10, "expected cyan edge peaking hits, got {cyan_hits}");
    }

    #[test]
    fn test_worker_renders_clipping_and_focus_peaking_and_isolates_cache() {
        let root = temp_dir("optical-overlays");
        let photo = root.join("contrast.png");
        let img = image::RgbImage::from_fn(32, 16, |x, _y| {
            if x < 16 {
                image::Rgb([0, 0, 0])
            } else {
                image::Rgb([255, 255, 255])
            }
        });
        img.save(&photo).unwrap();
        let photo_str = photo.to_string_lossy().to_string();

        let shared = shared_props(photo_str.clone(), parse_state(r#"{"zoom":1.0}"#));
        let gpu = PreviewGpu::from_shared(shared.clone());

        let wait_frame = |decode_gen: u64| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(f) = gpu.take_ready_frame(decode_gen) {
                    return f;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for decode_gen={decode_gen}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        // 1. Neutral frame: left pixel pure black, right pixel pure white
        let _ = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), 1, false);
        let neutral = wait_frame(1);
        assert_eq!(&neutral.data[0..4], &[0, 0, 0, 255]);
        let right_off = ((8 * 32 + 24) * 4) as usize;
        assert_eq!(&neutral.data[right_off..right_off + 4], &[255, 255, 255, 255]);

        // 2. Enable clipping -> separate LRU entry, black->blue, white->red
        assert!(shared.set_state(parse_state(r#"{"zoom":1.0,"clipping":true}"#)));
        let gen_clip = shared.decode_generation();
        let _ = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), gen_clip, true);
        let clipped = wait_frame(gen_clip);
        assert!(clipped.data[2] > 160 && clipped.data[0] == 0, "left black pixel should tint blue");
        assert!(
            clipped.data[right_off] == 255 && clipped.data[right_off + 1] < 100,
            "right white pixel should tint red"
        );

        // 3. Enable focus peaking edge red -> boundary x=15/16 tinted red, separate LRU entry
        assert!(shared.set_state(parse_state(
            r#"{"zoom":1.0,"focus_peaking":{"mode":"edge","color":"red","sensitivity":"medium"}}"#
        )));
        let gen_peak = shared.decode_generation();
        let _ = gpu.start_load(&photo_str, shared.render_params(), shared.clone(), gen_peak, true);
        let peaked = wait_frame(gen_peak);
        let seam_off = ((8 * 32 + 15) * 4) as usize;
        assert!(
            peaked.data[seam_off] > 100 && peaked.data[seam_off] > peaked.data[seam_off + 1] + 50,
            "expected red peaking along x=15 seam, got {:?}",
            &peaked.data[seam_off..seam_off + 4]
        );

        // 4. Switching back to neutral hits original LRU entry synchronously (no red/blue tint)
        assert!(shared.set_state(parse_state(r#"{"zoom":1.0}"#)));
        let gen_back = shared.decode_generation();
        let sync_hit = gpu
            .start_load(&photo_str, shared.render_params(), shared.clone(), gen_back, true)
            .expect("neutral frame should remain cached separately in LRU");
        let cached_neutral = sync_hit.decode().unwrap();
        assert_eq!(&cached_neutral.data[0..4], &[0, 0, 0, 255]);

        drop(gpu);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_preview_resolves_active_denoised_preview_and_respects_before_after() {
        let root = temp_dir("denoise-active");
        let photo = root.join("bird_iso6400.jpg");
        std::fs::write(&photo, make_jpeg_bytes(16, 12, [30, 40, 50])).unwrap();
        let photo_str = photo.to_string_lossy().to_string();

        // Install an active denoised_preview for `photo_str` in global StateStore
        let denoised_frame = pitta_gpu::solid_frame(16, 12, [180, 210, 120, 255]);
        crate::state::with_store(|store| {
            store.apply(|s| {
                s.denoised_preview = Some(pitta_state::state::DenoisedPreview {
                    path: photo_str.clone(),
                    plugin_id: "pitta.bundled.denoise-studio".to_owned(),
                    plugin_name: "DeepPRIME 观鸟降噪工作台".to_owned(),
                    frame: denoised_frame.clone(),
                    cropped_dims: (16, 12),
                    output_dims: (16, 12),
                    elapsed_ms: 12,
                });
                s.denoise_compare_original = false;
                ((), pitta_state::Applied::none())
            });
        });
        let rev1 = bump_denoise_frame_revision();
        assert!(rev1 >= 2);

        // 1. Default render params -> Ready with denoised frame immediately!
        let p_active = parse_render_params(&parse_state(r#"{"zoom":1.0,"denoiseRevision":1}"#));
        assert_eq!(p_active.denoise_revision, 1);
        assert!(!p_active.before_after);
        match plan_source_load(&photo_str, &p_active) {
            LoadPlan::Ready(src) => {
                let f = src.decode().unwrap();
                assert_eq!(&f.data[0..4], &[180, 210, 120, 255]);
            }
            _ => panic!("expected Ready with active denoised_preview"),
        }

        // 2. Holding beforeAfter: true -> bypasses denoised_preview!
        let p_before = parse_render_params(&parse_state(
            r#"{"zoom":1.0,"denoiseRevision":1,"beforeAfter":true}"#,
        ));
        assert!(p_before.before_after);
        assert_ne!(p_active.cache_key(), p_before.cache_key());
        assert!(matches!(
            plan_source_load(&photo_str, &p_before),
            LoadPlan::ThumbThenDecode { .. }
        ));

        // 3. Setting state.denoise_compare_original = true -> bypasses denoised_preview!
        crate::state::with_store(|store| {
            store.apply(|s| {
                s.denoise_compare_original = true;
                ((), pitta_state::Applied::none())
            });
        });
        bump_denoise_frame_revision();
        assert!(matches!(
            plan_source_load(&photo_str, &p_active),
            LoadPlan::ThumbThenDecode { .. }
        ));

        // Clean up global state
        crate::state::with_store(|store| {
            store.apply(|s| {
                s.denoised_preview = None;
                s.denoise_compare_original = false;
                ((), pitta_state::Applied::none())
            });
        });
        bump_denoise_frame_revision();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_filmstrip_switch_cached_large_master_keeps_backdrop_until_async_decode_wakes_and_renders() {
        use nsh_gpu::{GpuContext, GpuFrameParts, wgpu};
        use std::sync::atomic::AtomicUsize;

        fn poll_ready<F: std::future::Future>(fut: F) -> F::Output {
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            let mut pinned = std::pin::pin!(fut);
            loop {
                if let std::task::Poll::Ready(out) = pinned.as_mut().poll(&mut cx) {
                    return out;
                }
                std::thread::yield_now();
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = poll_ready(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("wgpu adapter available");
        let (device, queue) = poll_ready(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("wgpu device available");

        let root = temp_dir("filmstrip-master-wake");
        let thumbs = root.join(".pt").join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();

        // 1. 构造未命中任何缓存的 RAW 原片（初期应保持透明，绝不涂成 #ededed 遮挡底层缩略图）
        let uncached_raw = root.join("P1090001.RW2");
        std::fs::write(&uncached_raw, b"INVALID_RAW_PLACEHOLDER").unwrap();

        // 2. 构造命中 .pt/thumbs 2560px 母版（体积 > 4096 字节，走 PreviewRenderer 异步解码）的另一张 RAW
        let cached_raw = root.join("P1090002.RW2");
        std::fs::write(&cached_raw, b"SECOND_RAW_HEADER_ONLY").unwrap();
        let raw2_size = std::fs::metadata(&cached_raw).unwrap().len();
        let raw2_source =
            pitta_tasks::source_file_of_path(&cached_raw.to_string_lossy(), Some(raw2_size))
                .unwrap();
        let noisy_master = image::RgbImage::from_fn(160, 120, |x, y| {
            let r = ((x * 131 + y * 67) & 0xFF) as u8;
            let g = ((x * 59 ^ y * 193) & 0xFF) as u8;
            let b = ((x.wrapping_mul(y).wrapping_mul(43)) & 0xFF) as u8;
            image::Rgb([r, g, b])
        });
        let mut master_jpeg = Vec::new();
        let mut enc =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut master_jpeg, 98);
        enc.encode_image(&noisy_master).unwrap();
        assert!(
            master_jpeg.len() > 4096,
            "expected >4KB master JPEG to hit PreviewRenderer async decode path, got {}",
            master_jpeg.len()
        );
        let mgr = ImageManager::new_lazy(Some(thumbs));
        let master_path = mgr
            .thumbnail_cache()
            .unwrap()
            .expected_path(&raw2_source, pitta_imaging::MASTER_SIZE, "std");
        std::fs::write(&master_path, &master_jpeg).unwrap();

        let init_state = parse_state(r##"{"zoom":1.0,"background":"#ededed","opacity":1.0}"##);
        let shared = shared_props(uncached_raw.to_string_lossy().to_string(), init_state);
        let mut gpu = PreviewGpu::from_shared(shared.clone());

        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wake_count);
        let cx = GpuContext::new(&device, &queue).with_waker(GpuWaker::new(move || {
            wake_counter.fetch_add(1, Ordering::AcqRel);
        }));

        // prepare 未缓存 RAW：回退 1x1 透明占位帧，has_real_frame 必须为 false，opacity 必须为 0.0
        GpuRenderer::prepare(&mut gpu, &cx);
        assert!(
            !gpu.has_real_frame,
            "1x1 transparent fallback must NOT mark has_real_frame=true"
        );
        assert_eq!(
            gpu.renderer.as_ref().unwrap().appearance().0,
            0.0,
            "placeholder frame must stay transparent so preview-backdrop-thumb shows through"
        );

        let target_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-preview-target"),
            size: wgpu::Extent3d {
                width: 320,
                height: 240,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let render_once = |gpu: &mut PreviewGpu| {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-preview-enc"),
            });
            let mut events = Vec::new();
            let mut frame = GpuFrame::new(GpuFrameParts::new(
                &device,
                &queue,
                &target_view,
                wgpu::TextureFormat::Bgra8UnormSrgb,
                (320, 240),
                1.0,
                std::time::Duration::ZERO,
                &mut encoder,
                &mut events,
            ));
            GpuRenderer::render(gpu, &mut frame);
            let _ = queue.submit(std::iter::once(encoder.finish()));
        };

        // 模拟点击底部胶片栏切换到已命中 >4KB 母版缓存的 P1090002.RW2（无滚轮缩放 state 更新！）
        let cached_str = JsonValue::String(cached_raw.to_string_lossy().to_string());
        GpuRenderer::set_prop(&mut gpu, "src", Some(&cached_str));
        wake_count.store(0, Ordering::Release);

        // 首帧触发 start_load(LoadPlan::Ready(Encoded(>4KB)))
        render_once(&mut gpu);

        // 若首帧时尚未解码完毕，后台 pitta-gpu-decode 完成后必须主动触发 GpuWaker::wake()
        if !gpu.has_real_frame {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while wake_count.load(Ordering::Acquire) == 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(
                wake_count.load(Ordering::Acquire) >= 1,
                "PreviewRenderer background decode must wake GpuWaker without wheel scroll"
            );
            // 唤醒后的第二帧自动完成纹理上传并将 opacity 从 0.0 恢复为 1.0
            render_once(&mut gpu);
        }

        assert!(gpu.has_real_frame, "decoded master frame must mark has_real_frame=true");
        let r = gpu.renderer.as_ref().unwrap();
        assert_eq!(r.texture_size(), Some((160, 120)));
        assert_eq!(
            r.appearance().0,
            1.0,
            "once real master frame is uploaded, opacity must transition back to 1.0"
        );

        drop(gpu);
        let _ = std::fs::remove_dir_all(&root);
    }
}
