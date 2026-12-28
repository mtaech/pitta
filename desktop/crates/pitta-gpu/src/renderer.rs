//! 预览视口渲染器：实现 `nsh_gpu::GpuRenderer`。
//!
//! 渲染线程只负责 GPU 侧：`prepare` 建管线与上传纹理，`set_prop` 读视口属性，`render` 把每帧
//! 几何写进 uniform 并画一个全屏三角形。缩放/平移/1:1 的数学全部在 [crate::state] 的纯逻辑里，
//! 几何由 [crate::state::FrameGeometry] 算出（复用 pitta-model::preview_math 的 fit 与尺寸计算）。
//!
//! # 已知限制
//!
//! - **不暴露 GPU 执行耗时**：nsh-gpu 只把 `CommandEncoder` 交给渲染器，提交发生在 `render`
//!   返回之后；nsh 0.10.1 的 `GpuFrame` 没有 GPU timestamp 查询，也没有取回提交结果的接口
//!   （`on_gpu_done` 只回调「已完成」，不给耗时）。本渲染器只记录相邻两次 `render` 的间隔与自己
//!   编码命令的 CPU 耗时（[crate::stats]），不包含 GPU 真正执行本帧的时间。
//! - **不要在 `render` 里 `device.poll(Wait)`**：提交还没发生，等待会永久阻塞（死锁）。
//!   同理不要阻塞等待任何需要本帧提交后才能完成的操作。
//! - **退出用 `nsh_core::element::desktop::quit()`**，不要 `std::process::exit`：直接退进程会跳过
//!   GTK 与 GL 的清理，在 Wayland/GTK 下可能崩在退出阶段。
//! - 渲染线程调用 `render` 时设备轮询由 nsh 自己负责；属性变化总是触发下一帧。
//!
//! 使用属性（TSX 侧 `gpuView` 的 props）：`state` 对象，见 [crate::state::PreviewState] 与
//! [crate::restrictions::prop::STATE]。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use nsh_core::JsonValue;
use nsh_gpu::{GpuContext, GpuFrame, GpuRenderer, GpuWaker, wgpu};
use pitta_imaging::{EncodedImage, RgbaFrame};

use crate::restrictions::{merge_state_into, resolve};
use crate::source::{PreviewSource, SourceError, decode_encoded, validate_frame};
use crate::state::{FrameGeometry, PreviewState, Viewport};
use crate::stats::{FrameRecord, SharedStats};

/// 小于等于此阈值的编码图片（如 1×1 透明占位图或单测微型图）直接同步解码，
/// 真实大图（2560 母版 / 45MP 原图 JPEG）一律下沉后台线程异步解码，避免在 `render()` 热循环阻塞渲染线程。
const INLINE_DECODE_MAX_BYTES: usize = 4096;

#[derive(Default)]
struct AsyncDecodeSlot {
    latest_gen: u64,
    ready: Option<(u64, Result<RgbaFrame, SourceError>)>,
}

fn is_real_visual_rgba(frame: &RgbaFrame) -> bool {
    frame.width > 0
        && frame.height > 0
        && !(frame.width <= 1 && frame.height <= 1 && frame.data.get(3) == Some(&0))
}

/// 2×2 瓦片纹理剖分方案（支持任意 `> max_texture_dimension_2d` 旗舰高像素原片无损 1:1 渲染）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileGridPlan {
    pub width: u32,
    pub height: u32,
    pub split_x: u32,
    pub split_y: u32,
    pub x0_w: u32,
    pub y0_h: u32,
    pub x1: Option<(u32, u32)>,
    pub y1: Option<(u32, u32)>,
}

/// 瓦片纹理槽位索引（对应 WGSL `@binding(0..=3)` 的 `tex00` / `tex10` / `tex01` / `tex11`）。
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TileSlot {
    Tex00,
    Tex10,
    Tex01,
    Tex11,
}

/// 纯 CPU 侧镜像 [SHADER] `fs()` 的图像坐标 → 瓦片槽位与局部采样 UV 映射结果。
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TileSampleCoord {
    /// 相对 `img_size`（视口自然尺寸）的归一化坐标（`< 0` 或 `> 1` 时片元落入背景区）。
    pub norm_uv: [f32; 2],
    /// 钳制后映射到实际已上传纹理像素空间的坐标 `0..=tex_w, 0..=tex_h`。
    pub tex_px: [f32; 2],
    /// 命中的瓦片纹理槽位。
    pub slot: TileSlot,
    /// 该瓦片纹理内的局部归一化采样坐标 `0..=1`。
    pub tile_uv: [f32; 2],
}

impl TileGridPlan {
    /// 按 GPU `max_dim` 计算 1×1 / 2×1 / 1×2 / 2×2 瓦片剖分（接缝保留 1px 重叠保证双线性采样零接缝）。
    pub(crate) fn compute(width: u32, height: u32, max_dim: u32) -> Self {
        let max_dim = max_dim.max(1);
        let (split_x, x0_w, x1) = if width <= max_dim {
            (width, width, None)
        } else if max_dim >= 4 && width <= 2 * (max_dim - 1) {
            let sx = width / 2;
            let x1_start = sx - 1;
            (sx, sx + 1, Some((x1_start, width - x1_start)))
        } else {
            let sx = (width / 2).min(max_dim);
            let w1 = (width - sx).min(max_dim);
            (sx, sx, (w1 > 0).then_some((sx, w1)))
        };

        let (split_y, y0_h, y1) = if height <= max_dim {
            (height, height, None)
        } else if max_dim >= 4 && height <= 2 * (max_dim - 1) {
            let sy = height / 2;
            let y1_start = sy - 1;
            (sy, sy + 1, Some((y1_start, height - y1_start)))
        } else {
            let sy = (height / 2).min(max_dim);
            let h1 = (height - sy).min(max_dim);
            (sy, sy, (h1 > 0).then_some((sy, h1)))
        };

        Self {
            width,
            height,
            split_x,
            split_y,
            x0_w,
            y0_h,
            x1,
            y1,
        }
    }

    pub(crate) fn max_lossless_dim(max_dim: u32) -> u32 {
        if max_dim >= 4 {
            2 * (max_dim - 1)
        } else {
            max_dim.saturating_mul(2).max(1)
        }
    }

    fn uniforms_vecs(&self) -> ([f32; 4], [f32; 4]) {
        let sx = if self.x1.is_some() {
            self.split_x as f32
        } else {
            self.width as f32 + 1.0
        };
        let sy = if self.y1.is_some() {
            self.split_y as f32
        } else {
            self.height as f32 + 1.0
        };
        let (x1_start, x1_w) = self.x1.unwrap_or((0, self.x0_w));
        let (y1_start, y1_h) = self.y1.unwrap_or((0, self.y0_h));
        (
            [sx, sy, self.x0_w as f32, self.y0_h as f32],
            [x1_start as f32, y1_start as f32, x1_w as f32, y1_h as f32],
        )
    }

    /// 与 [SHADER] `fs()` 逐行等价的图像坐标 `(p_img_x, p_img_y)` → 瓦片采样映射。
    /// `img_size` 为视口自然尺寸（例如未裁切时的 EXIF 原尺寸 `8144×5424`），
    /// `self.width / self.height` 为实际上传到 GPU 的纹理像素尺寸（例如母版 `2560×1707` 或原图 `11648×8736`）。
    #[cfg(test)]
    pub(crate) fn map_image_point(&self, p_img: [f32; 2], img_size: [f32; 2]) -> TileSampleCoord {
        let (tile0, tile1) = self.uniforms_vecs();
        let img_w = img_size[0].max(1.0);
        let img_h = img_size[1].max(1.0);
        let uv = [p_img[0] / img_w, p_img[1] / img_h];
        let tex_w = (self.width as f32).max(1.0);
        let tex_h = (self.height as f32).max(1.0);
        let p_clamped = [
            uv[0].clamp(0.0, 1.0) * tex_w,
            uv[1].clamp(0.0, 1.0) * tex_h,
        ];
        let right = p_clamped[0] >= tile0[0];
        let bottom = p_clamped[1] >= tile0[1];
        let (slot, tile_uv) = match (right, bottom) {
            (false, false) => (
                TileSlot::Tex00,
                [
                    (p_clamped[0] / tile0[2].max(1.0)).clamp(0.0, 1.0),
                    (p_clamped[1] / tile0[3].max(1.0)).clamp(0.0, 1.0),
                ],
            ),
            (true, false) => (
                TileSlot::Tex10,
                [
                    ((p_clamped[0] - tile1[0]) / tile1[2].max(1.0)).clamp(0.0, 1.0),
                    (p_clamped[1] / tile0[3].max(1.0)).clamp(0.0, 1.0),
                ],
            ),
            (false, true) => (
                TileSlot::Tex01,
                [
                    (p_clamped[0] / tile0[2].max(1.0)).clamp(0.0, 1.0),
                    ((p_clamped[1] - tile1[1]) / tile1[3].max(1.0)).clamp(0.0, 1.0),
                ],
            ),
            (true, true) => (
                TileSlot::Tex11,
                [
                    ((p_clamped[0] - tile1[0]) / tile1[2].max(1.0)).clamp(0.0, 1.0),
                    ((p_clamped[1] - tile1[1]) / tile1[3].max(1.0)).clamp(0.0, 1.0),
                ],
            ),
        };
        TileSampleCoord {
            norm_uv: uv,
            tex_px: p_clamped,
            slot,
            tile_uv,
        }
    }
}

/// 若极端全景图尺寸超出 2×2 瓦片上限（如 `> 16382px`），安全等比降采样至 `max_total_dim` 内，绝不触发 `wgpu` 纹理维度崩溃。
pub(crate) fn clamp_frame_to_grid_limit(frame: RgbaFrame, max_dim: u32) -> RgbaFrame {
    let limit = TileGridPlan::max_lossless_dim(max_dim);
    if frame.width <= limit && frame.height <= limit {
        return frame;
    }
    let scale = (limit as f64 / frame.width.max(frame.height) as f64).min(1.0);
    let dst_w = ((frame.width as f64 * scale).round() as u32).clamp(1, limit);
    let dst_h = ((frame.height as f64 * scale).round() as u32).clamp(1, limit);
    let Some(src_img) =
        image::RgbaImage::from_raw(frame.width, frame.height, (*frame.data).clone())
    else {
        return frame;
    };
    let resized = image::imageops::resize(
        &src_img,
        dst_w,
        dst_h,
        image::imageops::FilterType::Triangle,
    );
    RgbaFrame::new(dst_w, dst_h, resized.into_raw())
}

fn extract_tile_rgba(
    frame: &RgbaFrame,
    x_start: u32,
    y_start: u32,
    tile_w: u32,
    tile_h: u32,
) -> std::borrow::Cow<'_, [u8]> {
    if x_start == 0 && y_start == 0 && tile_w == frame.width && tile_h == frame.height {
        return std::borrow::Cow::Borrowed(&frame.data);
    }
    let row_stride = frame.width as usize * 4;
    let copy_bytes = tile_w as usize * 4;
    if x_start == 0 && tile_w == frame.width {
        let start = y_start as usize * row_stride;
        let end = start + tile_h as usize * row_stride;
        return std::borrow::Cow::Borrowed(&frame.data[start..end]);
    }
    let mut out = Vec::with_capacity(copy_bytes * tile_h as usize);
    for row in 0..tile_h as usize {
        let src_off = (y_start as usize + row) * row_stride + x_start as usize * 4;
        out.extend_from_slice(&frame.data[src_off..src_off + copy_bytes]);
    }
    std::borrow::Cow::Owned(out)
}

/// 渲染器构造参数：纹理源与初始状态。
#[derive(Clone)]
pub struct PreviewRendererConfig {
    /// 纹理源：RgbaFrame 或 EncodedImage。
    pub source: PreviewSource,
    /// 初始状态（属性到达之前生效）。
    pub state: PreviewState,
    /// 可选帧统计收集器（示例程序与计时用）。
    pub stats: Option<SharedStats>,
}

impl PreviewRendererConfig {
    /// 用给定源构造配置，其余取默认。
    pub fn new(source: PreviewSource) -> Self {
        Self {
            source,
            state: PreviewState::default(),
            stats: None,
        }
    }

    /// 挂上统计收集器。
    pub fn with_stats(mut self, stats: SharedStats) -> Self {
        self.stats = Some(stats);
        self
    }

    /// 指定初始状态。
    pub fn with_state(mut self, state: PreviewState) -> Self {
        self.state = state;
        self
    }
}

/// 预览视口渲染器（`nsh_gpu::GpuRenderer` 实现）。
///
/// 纹理来源在 [PreviewRendererConfig::source] 给出；也可以在 `prepare` 之后由宿主通过
/// [Self::set_source] 换源（例如从母版切到全分辨率原图）。
pub struct PreviewRenderer {
    state: PreviewState,
    viewport: Viewport,
    opacity: f32,
    background: [f32; 4],
    pending_frame: Option<Result<RgbaFrame, SourceError>>,
    /// 最近一次成功上传/入队的 CPU 帧快照（`Arc` 零拷贝共享）：
    /// `nsh 0.11.0` 在无 GPU 视图 30s 后会自动关闭旧 `wgpu::Device`，重开新 `Device` 再次调用
    /// `prepare` / `render` 时据此立即在新设备上重建纹理与绑定组，杜绝跨设备复用句柄或黑屏。
    retained_frame: Option<RgbaFrame>,
    source_gen: u64,
    async_decode: Arc<Mutex<AsyncDecodeSlot>>,
    waker: Arc<Mutex<Option<GpuWaker>>>,
    source_error: Option<SourceError>,
    stats: Option<SharedStats>,
    gpu: Option<GpuState>,
    last_render: Option<Instant>,
}

impl PreviewRenderer {
    /// 用配置构造渲染器。
    pub fn new(config: PreviewRendererConfig) -> Self {
        let (viewport, opacity, background) = resolve(&Viewport::default(), &config.state);
        let mut this = Self {
            state: config.state,
            viewport,
            opacity,
            background,
            pending_frame: None,
            retained_frame: None,
            source_gen: 0,
            async_decode: Arc::new(Mutex::new(AsyncDecodeSlot::default())),
            waker: Arc::new(Mutex::new(None)),
            source_error: None,
            stats: config.stats,
            gpu: None,
            last_render: None,
        };
        this.enqueue_source(config.source);
        this
    }

    /// 换源：已解码 `RgbaFrame` 在下一帧直接上传；大型编码源自动派发后台线程解码，不阻塞 `render()`。
    ///
    /// 源像素尺寸写入视口的自然尺寸；属性里若带 `natural`，下一次 `set_prop` 会再次覆盖。
    pub fn set_source(&mut self, source: PreviewSource) {
        self.source_error = None;
        self.enqueue_source(source);
    }

    /// 跨照片切换时显式清空旧照片已上传纹理与保留帧，防止异步解码期间旧图按新图宽高比拉伸闪现。
    pub fn clear_visual_frame(&mut self) {
        self.source_gen = self.source_gen.wrapping_add(1);
        {
            let mut slot = self.async_decode.lock().unwrap_or_else(|e| e.into_inner());
            slot.latest_gen = self.source_gen;
            slot.ready = None;
        }
        self.pending_frame = None;
        self.retained_frame = None;
        self.source_error = None;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.clear_textures();
        }
    }

    fn enqueue_source(&mut self, source: PreviewSource) {
        self.source_gen = self.source_gen.wrapping_add(1);
        let seq_gen = self.source_gen;
        {
            let mut slot = self.async_decode.lock().unwrap_or_else(|e| e.into_inner());
            slot.latest_gen = seq_gen;
            slot.ready = None;
        }
        match source {
            PreviewSource::Frame(frame) => {
                let validated = validate_frame(frame);
                if let Ok(f) = validated.as_ref() {
                    if !is_real_visual_rgba(f)
                        && let Some(gpu) = self.gpu.as_mut()
                    {
                        gpu.clear_textures();
                    }
                    self.retained_frame = Some(f.clone());
                }
                self.pending_frame = Some(validated);
            }
            PreviewSource::Encoded(enc) if enc.bytes.len() <= INLINE_DECODE_MAX_BYTES => {
                let decoded = decode_encoded(&enc);
                if let Ok(f) = decoded.as_ref() {
                    if !is_real_visual_rgba(f)
                        && let Some(gpu) = self.gpu.as_mut()
                    {
                        gpu.clear_textures();
                    }
                    self.retained_frame = Some(f.clone());
                }
                self.pending_frame = Some(decoded);
            }
            PreviewSource::Encoded(enc) => {
                self.pending_frame = None;
                self.spawn_background_decode(seq_gen, enc);
            }
        }
    }

    fn spawn_background_decode(&mut self, seq_gen: u64, enc: EncodedImage) {
        let slot = Arc::clone(&self.async_decode);
        let waker = Arc::clone(&self.waker);
        let enc_bg = enc.clone();
        let spawned = std::thread::Builder::new()
            .name("pitta-gpu-decode".into())
            .spawn(move || {
                let is_current = {
                    let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    guard.latest_gen == seq_gen
                };
                if !is_current {
                    return;
                }
                let res = decode_encoded(&enc_bg);
                let published = {
                    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.latest_gen == seq_gen {
                        guard.ready = Some((seq_gen, res));
                        true
                    } else {
                        false
                    }
                };
                if published {
                    let w_opt = waker.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if let Some(w) = w_opt {
                        w.wake();
                    }
                }
            });
        if spawned.is_err() {
            // 极端资源耗尽无法建线程时安全降级为同步解码，不丢帧
            let decoded = decode_encoded(&enc);
            if let Ok(f) = decoded.as_ref() {
                self.retained_frame = Some(f.clone());
            }
            self.pending_frame = Some(decoded);
        }
    }

    /// 轮询后台 `"pitta-gpu-decode"` 线程已完成的解码结果，若匹配当前代次则转入待上传槽位。
    pub fn poll_async_decoded(&mut self) {
        let mut slot = self.async_decode.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((seq_gen, _)) = slot.ready.as_ref()
            && *seq_gen == self.source_gen
            && let Some((_, res)) = slot.ready.take()
        {
            if let Ok(f) = res.as_ref() {
                self.retained_frame = Some(f.clone());
            }
            self.pending_frame = Some(res);
        }
    }

    /// 是否已有真实可显示的视觉帧（已上传到 GPU 或已完成解码排队待上传）。
    ///
    /// 1×1 全透明占位帧 `[0, 0, 0, 0]` 与尚未完成后台解码的 `> 4KB` `EncodedImage` 返回 `false`；
    /// 真实尺寸图像或 1×1 不透明测试图 `[r, g, b, 255]` 返回 `true`。
    pub fn has_real_visual_frame(&self) -> bool {
        if let Some(res) = self.pending_frame.as_ref() {
            return res.as_ref().is_ok_and(is_real_visual_rgba);
        }
        let async_ready_real = {
            let slot = self.async_decode.lock().unwrap_or_else(|e| e.into_inner());
            slot.ready.as_ref().is_some_and(|(seq_gen, res)| {
                *seq_gen == self.source_gen && res.as_ref().is_ok_and(is_real_visual_rgba)
            })
        };
        if async_ready_real {
            return true;
        }
        match self.texture_size() {
            Some((w, h)) if !(w <= 1 && h <= 1) => true,
            Some(_) => self.retained_frame.as_ref().is_some_and(is_real_visual_rgba),
            None => false,
        }
    }

    /// 手动设置视口状态（等价于一次 `set_prop("state", …)`）。
    pub fn set_state(&mut self, state: PreviewState) {
        self.state = state;
        self.apply_state();
    }

    /// 最近一次解码/上传失败的源错误（宿主可据此回退到上一源或显示占位）。
    pub fn source_error(&self) -> Option<&SourceError> {
        self.source_error.as_ref()
    }

    /// 当前纹理的自然像素尺寸（未就绪时为 None）。
    pub fn texture_size(&self) -> Option<(u32, u32)> {
        self.gpu
            .as_ref()
            .and_then(|g| g.tex00.as_ref().map(|_| (g.width, g.height)))
    }

    /// 当前规范化后的视口（测试与状态回传用）。
    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    /// 当前解析出的不透明度与背景色。
    pub fn appearance(&self) -> (f32, [f32; 4]) {
        (self.opacity, self.background)
    }

    /// 计算当前几何（纯逻辑，不触碰 GPU）。
    pub fn geometry(
        &self,
        frame_width_px: f32,
        frame_height_px: f32,
        pixels_per_point: f32,
    ) -> FrameGeometry {
        FrameGeometry::from_viewport(
            &self.viewport,
            frame_width_px,
            frame_height_px,
            pixels_per_point,
        )
    }

    fn apply_state(&mut self) {
        if self.state.natural.is_none()
            && let Some(gpu) = self.gpu.as_ref()
            && gpu.width > 0
            && gpu.height > 0
        {
            self.viewport.natural = (gpu.width as f64, gpu.height as f64);
        }
        let (vp, opacity, background) = resolve(&self.viewport, &self.state);
        self.viewport = vp;
        self.opacity = opacity;
        self.background = background;
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: RgbaFrame) {
        let max_dim = device.limits().max_texture_dimension_2d.max(1);
        let frame = clamp_frame_to_grid_limit(frame, max_dim);
        let (width, height) = (frame.width, frame.height);
        let plan = TileGridPlan::compute(width, height, max_dim);

        let create_and_write_tile =
            |label: &'static str, x_start: u32, y_start: u32, tw: u32, th: u32| -> wgpu::Texture {
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: tw,
                        height: th,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let tile_bytes = extract_tile_rgba(&frame, x_start, y_start, tw, th);
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &tile_bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(tw * 4),
                        rows_per_image: Some(th),
                    },
                    wgpu::Extent3d {
                        width: tw,
                        height: th,
                        depth_or_array_layers: 1,
                    },
                );
                tex
            };

        let tex00 = create_and_write_tile("pitta-preview-00", 0, 0, plan.x0_w, plan.y0_h);
        let tex10 = plan.x1.map(|(x1_s, x1_w)| {
            create_and_write_tile("pitta-preview-10", x1_s, 0, x1_w, plan.y0_h)
        });
        let tex01 = plan.y1.map(|(y1_s, y1_h)| {
            create_and_write_tile("pitta-preview-01", 0, y1_s, plan.x0_w, y1_h)
        });
        let tex11 = match (plan.x1, plan.y1) {
            (Some((x1_s, x1_w)), Some((y1_s, y1_h))) => Some(create_and_write_tile(
                "pitta-preview-11",
                x1_s,
                y1_s,
                x1_w,
                y1_h,
            )),
            _ => None,
        };

        self.viewport.natural = (width as f64, height as f64);
        self.retained_frame = Some(frame);
        let gpu = self.gpu.get_or_insert_with(|| GpuState::new(device));
        gpu.set_textures(tex00, tex10, tex01, tex11, plan);
    }

    /// 处理已就绪的待上传帧：上传纹理 → 清掉旧绑定组。失败时记录错误并返回。
    fn process_pending_source(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<(), SourceError> {
        self.poll_async_decoded();
        let Some(frame_res) = self.pending_frame.take() else {
            return Ok(());
        };
        let frame = frame_res?;
        self.upload(device, queue, frame);
        self.apply_state();
        Ok(())
    }

    fn try_process_source(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if let Err(e) = self.process_pending_source(device, queue) {
            tracing::warn!("pitta-gpu: 纹理源不可用: {e}");
            self.source_error = Some(e);
        }
    }
}

impl GpuRenderer for PreviewRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        // 先显式丢弃旧设备的全部管线/缓冲/纹理/绑定组，再在新设备上重建，并在无新源排队时重传保留帧
        self.gpu = None;
        self.gpu = Some(GpuState::new(cx.device()));
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
        self.poll_async_decoded();
        if self.pending_frame.is_none()
            && let Some(retained) = self.retained_frame.clone()
        {
            self.pending_frame = Some(Ok(retained));
        }
        self.try_process_source(cx.device(), cx.queue());
        if self
            .async_decode
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ready
            .is_some()
        {
            cx.waker().wake();
        }
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if matches!(name, "state" | "zoom" | "opacity") {
            self.state = merge_state_into(&self.state, name, value);
            self.apply_state();
        }
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let device = frame.device();
        let queue = frame.queue();
        let device_changed = self.gpu.as_ref().is_some_and(|g| &g.device != device);
        if self.gpu.is_none() || device_changed {
            self.gpu = None;
            self.gpu = Some(GpuState::new(device));
            if device_changed
                && self.pending_frame.is_none()
                && let Some(retained) = self.retained_frame.clone()
            {
                self.pending_frame = Some(Ok(retained));
            }
        }
        self.poll_async_decoded();
        if self.pending_frame.is_some() {
            self.try_process_source(device, queue);
        }
        let format = frame.format();
        let background = self.background;
        let opacity = self.opacity;
        let geometry = {
            // 每帧按目标尺寸重新规范化容器并钳制 pan，再算几何。
            let size = frame.size();
            self.viewport.container = (size.width.0 as f64, size.height.0 as f64);
            self.viewport.pan = self.viewport.clamped_pan();
            self.geometry(frame.width() as f32, frame.height() as f32, frame.scale())
        };
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        gpu.ensure_format(device, format);
        let (width, height) = (frame.width(), frame.height());
        if !gpu.has_texture() {
            gpu.clear_only(frame, background, opacity, format);
            self.record_frame(None, width, height);
            return;
        }
        let (tile0, tile1) = gpu.tile_plan.uniforms_vecs();
        let uniforms = Uniforms {
            scale: geometry.scale_px as f32,
            offset_x: geometry.offset_x as f32,
            offset_y: geometry.offset_y as f32,
            img_w: geometry.img_w as f32,
            img_h: geometry.img_h as f32,
            _bg_align: [0.0; 3],
            background,
            opacity,
            target_is_srgb: if format.is_srgb() { 1.0 } else { 0.0 },
            tex_size: [gpu.tile_plan.width as f32, gpu.tile_plan.height as f32],
            tile0,
            tile1,
        };
        queue.write_buffer(&gpu.uniform_buf, 0, uniforms.as_bytes());
        if gpu.bind_group.is_none() {
            gpu.build_bind_group(device);
        }
        let encode_start = Instant::now();
        let (Some(pipeline), Some(bind_group)) = (gpu.pipeline.as_ref(), gpu.bind_group.as_ref())
        else {
            return;
        };
        let target = frame.target().clone();
        let encoder = frame.encoder();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pitta-preview-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let encode_ns = encode_start.elapsed().as_nanos() as u64;
        self.record_frame(Some(encode_ns), width, height);
    }
}

impl PreviewRenderer {
    fn record_frame(&mut self, encode_ns: Option<u64>, width: u32, height: u32) {
        let now = Instant::now();
        let frame_ns = self
            .last_render
            .map(|prev| now.duration_since(prev).as_nanos() as u64);
        self.last_render = Some(now);
        if let Some(stats) = &self.stats {
            stats.record(FrameRecord {
                frame_ns,
                encode_ns: encode_ns.unwrap_or(0),
                width,
                height,
                viewport: self.viewport,
                state: self.state,
            });
        }
    }
}

/// 全屏三角形；片元把目标像素反算成图片像素并支持 2×2 瓦片无缝拼接采样。背景色、不透明度与输出色彩空间走 uniform。
const SHADER: &str = r#"
struct U {
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    img_w: f32,
    img_h: f32,
    background: vec4<f32>,
    opacity: f32,
    target_is_srgb: f32,
    tex_size: vec2<f32>,
    tile0: vec4<f32>,
    tile1: vec4<f32>,
};
@group(0) @binding(0) var tex00: texture_2d<f32>;
@group(0) @binding(1) var tex10: texture_2d<f32>;
@group(0) @binding(2) var tex01: texture_2d<f32>;
@group(0) @binding(3) var tex11: texture_2d<f32>;
@group(0) @binding(4) var samp: sampler;
@group(0) @binding(5) var<uniform> u: U;
struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
fn srgb_to_linear_c(v: f32) -> f32 {
    let c = clamp(v, 0.0, 1.0);
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}
fn linear_to_srgb_c(v: f32) -> f32 {
    let c = clamp(v, 0.0, 1.0);
    if (c <= 0.0031308) {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}
fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_to_linear_c(rgb.r), srgb_to_linear_c(rgb.g), srgb_to_linear_c(rgb.b));
}
fn linear_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(linear_to_srgb_c(rgb.r), linear_to_srgb_c(rgb.g), linear_to_srgb_c(rgb.b));
}
@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VOut;
    o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = p;
    return o;
}
@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let px = in.pos.xy;
    let p_img = (px - vec2<f32>(u.offset_x, u.offset_y)) / max(u.scale, 1e-6);
    let img_size = max(vec2<f32>(u.img_w, u.img_h), vec2<f32>(1.0));
    let uv = p_img / img_size;
    let tex_size = max(u.tex_size, vec2<f32>(1.0));
    let p_clamped = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)) * tex_size;
    let right = p_clamped.x >= u.tile0.x;
    let bottom = p_clamped.y >= u.tile0.y;
    var c: vec4<f32>;
    if (!right && !bottom) {
        let uv00 = clamp(p_clamped / max(u.tile0.zw, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
        c = textureSampleLevel(tex00, samp, uv00, 0.0);
    } else if (right && !bottom) {
        let uv10 = clamp(
            vec2<f32>((p_clamped.x - u.tile1.x) / max(u.tile1.z, 1.0), p_clamped.y / max(u.tile0.w, 1.0)),
            vec2<f32>(0.0),
            vec2<f32>(1.0),
        );
        c = textureSampleLevel(tex10, samp, uv10, 0.0);
    } else if (!right && bottom) {
        let uv01 = clamp(
            vec2<f32>(p_clamped.x / max(u.tile0.z, 1.0), (p_clamped.y - u.tile1.y) / max(u.tile1.w, 1.0)),
            vec2<f32>(0.0),
            vec2<f32>(1.0),
        );
        c = textureSampleLevel(tex01, samp, uv01, 0.0);
    } else {
        let uv11 = clamp(
            (p_clamped - u.tile1.xy) / max(u.tile1.zw, vec2<f32>(1.0)),
            vec2<f32>(0.0),
            vec2<f32>(1.0),
        );
        c = textureSampleLevel(tex11, samp, uv11, 0.0);
    }
    let bg_a = clamp(u.background.a, 0.0, 1.0);
    let bg_lin = srgb_to_linear(u.background.rgb);
    var rgb_lin = bg_lin * bg_a;
    var out_a = bg_a;
    if (!(uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0)) {
        let fg_a = clamp(u.opacity, 0.0, 1.0) * clamp(c.a, 0.0, 1.0);
        rgb_lin = mix(bg_lin * bg_a, c.rgb, fg_a);
        out_a = fg_a + bg_a * (1.0 - fg_a);
    }
    if (u.target_is_srgb > 0.5) {
        return vec4<f32>(rgb_lin, out_a);
    }
    if (out_a <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(linear_to_srgb(rgb_lin / max(out_a, 1e-6)) * out_a, out_a);
}
"#;

/// IEC 61966-2-1 sRGB → linear（与 [SHADER] 里的 `srgb_to_linear_c` 逐项一致）。
pub(crate) fn srgb_to_linear_c(v: f32) -> f32 {
    let c = v.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// IEC 61966-2-1 linear → sRGB（与 [SHADER] 里的 `linear_to_srgb_c` 逐项一致，供单测验证）。
#[cfg(test)]
pub(crate) fn linear_to_srgb_c(v: f32) -> f32 {
    let c = v.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// 把 `Rgba8UnormSrgb` 采样到的线性颜色按目标格式编码（模拟片元输出，供单测验证）。
#[cfg(test)]
fn encode_for_target(rgb_lin: [f32; 3], format: wgpu::TextureFormat) -> [f32; 3] {
    if format.is_srgb() {
        rgb_lin
    } else {
        rgb_lin.map(linear_to_srgb_c)
    }
}

/// 按目标格式计算清屏颜色：仅在 sRGB 目标上把 sRGB `background` 转为线性，并保留透明占位态 `alpha`。
fn clear_color_for_format(
    background: [f32; 4],
    opacity: f32,
    format: wgpu::TextureFormat,
) -> wgpu::Color {
    let clamped_opacity = opacity.clamp(0.0, 1.0);
    let bg_a = (background[3].clamp(0.0, 1.0) * clamped_opacity) as f64;
    let ch = |c: f32| -> f64 {
        if format.is_srgb() {
            (srgb_to_linear_c(c) * bg_a as f32) as f64
        } else {
            (c * bg_a as f32).clamp(0.0, 1.0) as f64
        }
    };
    wgpu::Color {
        r: ch(background[0]),
        g: ch(background[1]),
        b: ch(background[2]),
        a: bg_a,
    }
}

/// 与 [SHADER] 对应的 uniform 布局（96 字节）。
/// `tex_size` 位于偏移 56..64（`[tex_w, tex_h]`），
/// `tile0` 位于偏移 64..80（`[split_x, split_y, x0_w, y0_h]`），
/// `tile1` 位于偏移 80..96（`[x1_start, y1_start, x1_w, y1_h]`）。
#[repr(C)]
#[derive(Clone, Copy)]
struct Uniforms {
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    img_w: f32,
    img_h: f32,
    _bg_align: [f32; 3],
    background: [f32; 4],
    opacity: f32,
    target_is_srgb: f32,
    tex_size: [f32; 2],
    tile0: [f32; 4],
    tile1: [f32; 4],
}

impl Uniforms {
    fn as_bytes(&self) -> &[u8] {
        debug_assert_eq!(std::mem::size_of::<Uniforms>(), 96);
        // SAFETY: Uniforms 是 #[repr(C)] 的纯 f32 结构体，无指针；字节切片只在
        // write_buffer 调用期间被读取。
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        }
    }
}

const _: () = assert!(std::mem::size_of::<Uniforms>() == 96);

struct GpuState {
    device: wgpu::Device,
    layout: wgpu::BindGroupLayout,
    pipeline: Option<wgpu::RenderPipeline>,
    format: Option<wgpu::TextureFormat>,
    sampler: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,
    tex00: Option<wgpu::Texture>,
    tex10: Option<wgpu::Texture>,
    tex01: Option<wgpu::Texture>,
    tex11: Option<wgpu::Texture>,
    tile_plan: TileGridPlan,
    bind_group: Option<wgpu::BindGroup>,
    width: u32,
    height: u32,
}

impl GpuState {
    fn new(device: &wgpu::Device) -> Self {
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pitta-preview-layout"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pitta-preview-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pitta-preview-uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            device: device.clone(),
            layout,
            pipeline: None,
            format: None,
            sampler,
            uniform_buf,
            tex00: None,
            tex10: None,
            tex01: None,
            tex11: None,
            tile_plan: TileGridPlan::compute(1, 1, 8192),
            bind_group: None,
            width: 0,
            height: 0,
        }
    }

    fn has_texture(&self) -> bool {
        self.tex00.is_some()
    }

    fn clear_textures(&mut self) {
        self.tex00 = None;
        self.tex10 = None;
        self.tex01 = None;
        self.tex11 = None;
        self.bind_group = None;
        self.width = 0;
        self.height = 0;
    }

    fn set_textures(
        &mut self,
        tex00: wgpu::Texture,
        tex10: Option<wgpu::Texture>,
        tex01: Option<wgpu::Texture>,
        tex11: Option<wgpu::Texture>,
        plan: TileGridPlan,
    ) {
        self.tex00 = Some(tex00);
        self.tex10 = tex10;
        self.tex01 = tex01;
        self.tex11 = tex11;
        self.width = plan.width;
        self.height = plan.height;
        self.tile_plan = plan;
        self.bind_group = None;
    }

    fn ensure_format(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if self.pipeline.is_some() && self.format == Some(format) {
            return;
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pitta-preview-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(SHADER)),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pitta-preview-pipeline-layout"),
            bind_group_layouts: &[Some(&self.layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pitta-preview-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipeline = Some(pipeline);
        self.format = Some(format);
    }

    fn build_bind_group(&mut self, device: &wgpu::Device) {
        let Some(tex00) = self.tex00.as_ref() else {
            return;
        };
        let view00 = tex00.create_view(&wgpu::TextureViewDescriptor::default());
        let view10_owned = self
            .tex10
            .as_ref()
            .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let view01_owned = self
            .tex01
            .as_ref()
            .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let view11_owned = self
            .tex11
            .as_ref()
            .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));

        let view10 = view10_owned.as_ref().unwrap_or(&view00);
        let view01 = view01_owned.as_ref().unwrap_or(&view00);
        let view11 = view11_owned.as_ref().unwrap_or(&view00);

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pitta-preview-bg"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view00),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view10),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(view01),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(view11),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.uniform_buf.as_entire_binding(),
                },
            ],
        });
        self.bind_group = Some(bg);
    }

    /// 没有纹理时的退路：整帧清成背景色。
    fn clear_only(
        &self,
        frame: &mut GpuFrame<'_>,
        background: [f32; 4],
        opacity: f32,
        format: wgpu::TextureFormat,
    ) {
        let target = frame.target().clone();
        let encoder = frame.encoder();
        let color = clear_color_for_format(background, opacity, format);
        let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pitta-preview-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_layout_matches_wgsl_spec() {
        assert_eq!(std::mem::size_of::<Uniforms>(), 96);
        assert_eq!(std::mem::offset_of!(Uniforms, background), 32);
        assert_eq!(std::mem::offset_of!(Uniforms, opacity), 48);
        assert_eq!(std::mem::offset_of!(Uniforms, target_is_srgb), 52);
        assert_eq!(std::mem::offset_of!(Uniforms, tex_size), 56);
        assert_eq!(std::mem::offset_of!(Uniforms, tile0), 64);
        assert_eq!(std::mem::offset_of!(Uniforms, tile1), 80);
    }

    #[test]
    fn srgb_linear_round_trip_and_midgray_preserved_on_unorm() {
        for i in 0..=255u8 {
            let srgb = i as f32 / 255.0;
            let lin = srgb_to_linear_c(srgb);
            let back = linear_to_srgb_c(lin);
            assert!(
                (back - srgb).abs() < 1e-5,
                "round-trip drift at {i}: srgb={srgb}, lin={lin}, back={back}"
            );
        }
        // 0.5 sRGB decoded by Rgba8UnormSrgb sampler is ~0.214 linear;
        // output to non-sRGB Rgba8Unorm must re-encode back to ~0.5 (not ~0.214).
        let mid_lin = srgb_to_linear_c(0.5);
        assert!((mid_lin - 0.214041).abs() < 1e-4);
        let unorm_out = encode_for_target([mid_lin; 3], wgpu::TextureFormat::Rgba8Unorm);
        assert!((unorm_out[0] - 0.5).abs() < 1e-5);
        let srgb_out = encode_for_target([mid_lin; 3], wgpu::TextureFormat::Rgba8UnormSrgb);
        assert!((srgb_out[0] - mid_lin).abs() < 1e-5);
    }

    #[test]
    fn clear_color_linearizes_only_for_srgb_target() {
        let bg = [0.5, 0.5, 0.5, 1.0];
        let unorm = clear_color_for_format(bg, 1.0, wgpu::TextureFormat::Rgba8Unorm);
        assert!((unorm.r - 0.5).abs() < 1e-6);
        let srgb = clear_color_for_format(bg, 1.0, wgpu::TextureFormat::Rgba8UnormSrgb);
        assert!((srgb.r - 0.214041).abs() < 1e-4);
    }

    #[test]
    fn tile_grid_plan_keeps_all_flagship_camera_tiles_within_max_texture_limit() {
        let max_dim = 8192u32;
        // 1. 常规 2560 母版：1×1 单纹理零切分
        let p_master = TileGridPlan::compute(2560, 1707, max_dim);
        assert!(p_master.x1.is_none() && p_master.y1.is_none());
        assert_eq!((p_master.x0_w, p_master.y0_h), (2560, 1707));

        // 2. Nikon Z8/Z9 (8256×5504)、Sony A1 (8640×5760)、Sony A7RV (9504×6336)：2×1 切分且每瓦片 <= 8192
        for (w, h) in [(8256, 5504), (8640, 5760), (9504, 6336), (5504, 8256)] {
            let plan = TileGridPlan::compute(w, h, max_dim);
            assert!(plan.x0_w <= max_dim && plan.y0_h <= max_dim);
            if let Some((_, x1_w)) = plan.x1 {
                assert!(x1_w <= max_dim, "{w}x{h}: x1_w={x1_w} > {max_dim}");
            }
            if let Some((_, y1_h)) = plan.y1 {
                assert!(y1_h <= max_dim, "{w}x{h}: y1_h={y1_h} > {max_dim}");
            }
        }

        // 3. Fujifilm GFX100 (11648×8736)：2×2 四瓦片全部 <= 8192 且保留 1px 接缝重叠
        let p_gfx = TileGridPlan::compute(11648, 8736, max_dim);
        assert!(p_gfx.x0_w <= max_dim && p_gfx.y0_h <= max_dim);
        let (x1_s, x1_w) = p_gfx.x1.expect("宽超 8192 必须切出右瓦片");
        let (y1_s, y1_h) = p_gfx.y1.expect("高超 8192 必须切出下瓦片");
        assert!(x1_w <= max_dim && y1_h <= max_dim);
        assert_eq!(
            x1_s + 2,
            p_gfx.x0_w,
            "左右瓦片在 split_x 两侧各有 1px 重叠以消除双线性接缝"
        );
        assert_eq!(
            y1_s + 2,
            p_gfx.y0_h,
            "上下瓦片在 split_y 两侧各有 1px 重叠以消除双线性接缝"
        );

        // 4. 极端超宽全景 (> 2*(max_dim-1))：clamp_frame_to_grid_limit 安全收敛至瓦片上限内
        let tiny_max = 16u32;
        let huge = crate::source::solid_frame(80, 40, [100, 150, 200, 255]);
        let clamped = clamp_frame_to_grid_limit(huge, tiny_max);
        assert!(clamped.width <= TileGridPlan::max_lossless_dim(tiny_max));
        let p_clamped = TileGridPlan::compute(clamped.width, clamped.height, tiny_max);
        assert!(p_clamped.x0_w <= tiny_max && p_clamped.y0_h <= tiny_max);
        if let Some((_, w1)) = p_clamped.x1 {
            assert!(w1 <= tiny_max);
        }

        // 5. extract_tile_rgba 接缝重叠像素一致性校验
        let mut ramp = Vec::with_capacity(10 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..10u8 {
                ramp.extend_from_slice(&[x * 20, y * 50, 99, 255]);
            }
        }
        let ramp_frame = RgbaFrame::new(10, 4, ramp);
        let p_ramp = TileGridPlan::compute(10, 4, 6);
        let (rx1_s, rx1_w) = p_ramp.x1.unwrap();
        let left_tile = extract_tile_rgba(&ramp_frame, 0, 0, p_ramp.x0_w, p_ramp.y0_h);
        let right_tile = extract_tile_rgba(&ramp_frame, rx1_s, 0, rx1_w, p_ramp.y0_h);
        // 左瓦片最后两列 (x=4,5) 必须与右瓦片前两列 (x=4,5) 逐字节一致
        let l_seam = &left_tile[(4 * 4)..(6 * 4)];
        let r_seam = &right_tile[0..(2 * 4)];
        assert_eq!(l_seam, r_seam);
    }

    #[test]
    fn large_encoded_source_decodes_asynchronously_off_render_thread() {
        // 构造 > 4096 字节的噪声 PNG 以触发后台解码分支
        let img = image::RgbaImage::from_fn(96, 96, |x, y| {
            let r = ((x * 73 + y * 31) & 0xFF) as u8;
            let g = ((x * 17 ^ y * 139) & 0xFF) as u8;
            let b = ((x.wrapping_mul(y).wrapping_mul(53)) & 0xFF) as u8;
            image::Rgba([r, g, b, 255])
        });
        let mut png_bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        assert!(png_bytes.len() > INLINE_DECODE_MAX_BYTES);

        let mut renderer = PreviewRenderer::new(PreviewRendererConfig::new(
            PreviewSource::from_encoded(EncodedImage::png(png_bytes)),
        ));
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while renderer.pending_frame.is_none() && Instant::now() < deadline {
            renderer.poll_async_decoded();
            if renderer.pending_frame.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let decoded = renderer
            .pending_frame
            .take()
            .expect("后台解码应在超时前就绪")
            .expect("PNG 后台解码应成功");
        assert_eq!((decoded.width, decoded.height), (96, 96));
        assert_eq!(
            renderer
                .retained_frame
                .as_ref()
                .map(|f| (f.width, f.height)),
            Some((96, 96)),
            "解码完成后必须保留 retained_frame 以支撑 30s 空闲关闭后新 wgpu::Device 重建重传"
        );
    }

    #[test]
    fn retained_frame_tracks_latest_source_for_device_reopen() {
        let f1 = crate::source::solid_frame(16, 12, [10, 20, 30, 255]);
        let mut renderer =
            PreviewRenderer::new(PreviewRendererConfig::new(PreviewSource::from_frame(f1)));
        assert_eq!(
            renderer
                .retained_frame
                .as_ref()
                .map(|f| (f.width, f.height)),
            Some((16, 12))
        );
        // 模拟首轮设备已消费 pending_frame
        let _ = renderer.pending_frame.take();
        assert!(renderer.pending_frame.is_none());
        assert_eq!(
            renderer
                .retained_frame
                .as_ref()
                .map(|f| (f.width, f.height)),
            Some((16, 12)),
            "消费 pending_frame 后 retained_frame 仍须保留供新设备 prepare/render 重传"
        );

        // 换新源后 retained_frame 同步切换到新帧，不残留旧帧
        let f2 = crate::source::solid_frame(32, 24, [40, 50, 60, 255]);
        renderer.set_source(PreviewSource::from_frame(f2));
        assert_eq!(
            renderer
                .retained_frame
                .as_ref()
                .map(|f| (f.width, f.height)),
            Some((32, 24))
        );
    }

    fn create_test_device() -> (wgpu::Device, wgpu::Queue) {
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
        #[cfg(windows)]
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        #[cfg(not(windows))]
        let instance = wgpu::Instance::default();
        let adapter = poll_ready(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("wgpu Vulkan/GL adapter 应可用");
        poll_ready(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("wgpu device 应可创建")
    }

    #[test]
    fn master_2560_texture_with_8144_exif_natural_maps_full_canvas_to_tile00() {
        let plan = TileGridPlan::compute(2560, 1707, 8192);
        let exif_natural = [8144.0, 5424.0];

        for (p_img, expected_uv) in [
            ([0.0, 0.0], [0.0, 0.0]),
            ([8144.0, 0.0], [1.0, 0.0]),
            ([0.0, 5424.0], [0.0, 1.0]),
            ([8144.0, 5424.0], [1.0, 1.0]),
            ([4072.0, 2712.0], [0.5, 0.5]),
        ] {
            let mapped = plan.map_image_point(p_img, exif_natural);
            assert_eq!(
                mapped.slot,
                TileSlot::Tex00,
                "p_img={p_img:?} 必须命中 tile 00，不得越界至 tex10/01/11"
            );
            assert!(
                (mapped.tile_uv[0] - expected_uv[0]).abs() < 1e-6
                    && (mapped.tile_uv[1] - expected_uv[1]).abs() < 1e-6,
                "p_img={p_img:?}: got tile_uv={:?}, expected={expected_uv:?}",
                mapped.tile_uv
            );
        }

        // 画布外边界像素 norm_uv 落在 [0,1] 之外（由片元背景色分支接管），且钳制后依然留在 Tex00
        let outside = plan.map_image_point([8200.0, 5500.0], exif_natural);
        assert!(outside.norm_uv[0] > 1.0 && outside.norm_uv[1] > 1.0);
        assert_eq!(outside.slot, TileSlot::Tex00);
    }

    #[test]
    fn four_tile_11648x8736_one_to_one_sampling_is_continuous_across_seams() {
        let plan = TileGridPlan::compute(11648, 8736, 8192);
        let img_size = [11648.0, 8736.0];
        let (x1_start, x1_w) = plan.x1.expect("宽 11648 应切分左右瓦片");
        let (y1_start, y1_h) = plan.y1.expect("高 8736 应切分上下瓦片");

        let reconstruct_global = |m: TileSampleCoord| -> [f32; 2] {
            let (ox, tw) = match m.slot {
                TileSlot::Tex00 | TileSlot::Tex01 => (0.0, plan.x0_w as f32),
                TileSlot::Tex10 | TileSlot::Tex11 => (x1_start as f32, x1_w as f32),
            };
            let (oy, th) = match m.slot {
                TileSlot::Tex00 | TileSlot::Tex10 => (0.0, plan.y0_h as f32),
                TileSlot::Tex01 | TileSlot::Tex11 => (y1_start as f32, y1_h as f32),
            };
            [ox + m.tile_uv[0] * tw, oy + m.tile_uv[1] * th]
        };

        let sx = plan.split_x as f32;
        let sy = plan.split_y as f32;
        let eps = 1e-2_f32;

        // 覆盖水平接缝、垂直接缝与中心四瓦片交点两侧
        let tl = plan.map_image_point([sx - eps, sy - eps], img_size);
        let tr = plan.map_image_point([sx + eps, sy - eps], img_size);
        let bl = plan.map_image_point([sx - eps, sy + eps], img_size);
        let br = plan.map_image_point([sx + eps, sy + eps], img_size);
        assert_eq!(tl.slot, TileSlot::Tex00);
        assert_eq!(tr.slot, TileSlot::Tex10);
        assert_eq!(bl.slot, TileSlot::Tex01);
        assert_eq!(br.slot, TileSlot::Tex11);

        let g_tl = reconstruct_global(tl);
        let g_tr = reconstruct_global(tr);
        let g_bl = reconstruct_global(bl);
        let g_br = reconstruct_global(br);

        // 跨垂直与水平接缝重建回原图像素坐标连续无跳变（步长 2*eps = 0.02px）
        assert!((g_tr[0] - g_tl[0] - 2.0 * eps).abs() < 2e-3, "g_tl={g_tl:?}, g_tr={g_tr:?}");
        assert!((g_tr[1] - g_tl[1]).abs() < 2e-3, "g_tl={g_tl:?}, g_tr={g_tr:?}");
        assert!((g_bl[1] - g_tl[1] - 2.0 * eps).abs() < 2e-3, "g_tl={g_tl:?}, g_bl={g_bl:?}");
        assert!((g_bl[0] - g_tl[0]).abs() < 2e-3, "g_tl={g_tl:?}, g_bl={g_bl:?}");
        assert!((g_br[0] - g_bl[0] - 2.0 * eps).abs() < 2e-3, "g_bl={g_bl:?}, g_br={g_br:?}");
        assert!((g_br[1] - g_tr[1] - 2.0 * eps).abs() < 2e-3, "g_tr={g_tr:?}, g_br={g_br:?}");

        // 接缝处采样点距各瓦片重叠边缘均留有 ~1px 余量，保证线性插值绝不触碰 clamp 边界
        assert!((1.0 - tl.tile_uv[0]) * plan.x0_w as f32 > 0.95);
        assert!(tr.tile_uv[0] * x1_w as f32 > 0.95);
        assert!((1.0 - tl.tile_uv[1]) * plan.y0_h as f32 > 0.95);
        assert!(bl.tile_uv[1] * y1_h as f32 > 0.95);
    }

    #[test]
    fn apply_state_restores_uploaded_texture_natural_when_state_natural_cleared() {
        let (device, queue) = create_test_device();
        let master_frame = crate::source::solid_frame(320, 240, [64, 128, 192, 255]);
        let mut renderer = PreviewRenderer::new(PreviewRendererConfig::new(
            PreviewSource::from_frame(master_frame),
        ));
        renderer
            .process_pending_source(&device, &queue)
            .expect("上传纹理应成功");
        assert_eq!(renderer.texture_size(), Some((320, 240)));
        assert_eq!(renderer.viewport().natural, (320.0, 240.0));

        // 同时验证新 WGSL SHADER + Uniforms (96B, tex_size@56) 在 wgpu 下编译与建管线/绑定组零错误
        {
            let gpu = renderer.gpu.as_mut().expect("gpu 状态已初始化");
            gpu.ensure_format(&device, wgpu::TextureFormat::Bgra8UnormSrgb);
            gpu.build_bind_group(&device);
            assert!(gpu.pipeline.is_some() && gpu.bind_group.is_some());
        }

        // 未裁切态：前端传入 EXIF 原尺寸 natural = Some(8144×5424)
        let mut uncropped = PreviewState::default();
        uncropped.natural = Some(crate::state::ImageSize::new(8144, 5424));
        renderer.set_state(uncropped);
        assert_eq!(renderer.viewport().natural, (8144.0, 5424.0));

        // 切入裁切态：state.natural 变为 None，viewport.natural 必须回退到已上传纹理尺寸而非残留 8144×5424
        let cropped = PreviewState::default();
        assert!(cropped.natural.is_none());
        renderer.set_state(cropped);
        assert_eq!(
            renderer.viewport().natural,
            (320.0, 240.0),
            "state.natural 从 Some 变 None 时 viewport.natural 必须回退到已上传纹理尺寸"
        );
    }

    #[test]
    fn has_real_visual_frame_and_gpu_waker_transition_on_large_async_decode() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (device, queue) = create_test_device();
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wake_count);
        let cx = GpuContext::new(&device, &queue).with_waker(GpuWaker::new(move || {
            wake_counter.fetch_add(1, Ordering::AcqRel);
        }));

        // 1. 1×1 全透明占位帧 `[0,0,0,0]`：prepare 前后均不视为真实视觉帧，且清屏颜色保持 alpha=0
        let mut renderer = PreviewRenderer::new(PreviewRendererConfig::new(
            PreviewSource::from_frame(crate::source::solid_frame(1, 1, [0, 0, 0, 0])),
        ));
        assert!(!renderer.has_real_visual_frame());
        GpuRenderer::prepare(&mut renderer, &cx);
        assert_eq!(renderer.texture_size(), Some((1, 1)));
        assert!(
            !renderer.has_real_visual_frame(),
            "1x1 [0,0,0,0] 占位帧上传后仍应返回 false 以透出底层缩略图"
        );
        let transparent_clear =
            clear_color_for_format([0.0, 0.0, 0.0, 0.0], 0.0, wgpu::TextureFormat::Bgra8UnormSrgb);
        assert_eq!(transparent_clear.a, 0.0);

        // 2. 1×1 不透明测试帧 `[200, 100, 50, 255]`：prepare 前后均视为真实视觉帧
        renderer.set_source(PreviewSource::from_frame(crate::source::solid_frame(
            1,
            1,
            [200, 100, 50, 255],
        )));
        assert!(renderer.has_real_visual_frame());
        renderer
            .process_pending_source(&device, &queue)
            .expect("1x1 不透明测试图应成功上传");
        assert!(renderer.has_real_visual_frame());

        // 3. 切换到 > 4096 字节的编码母版：清空旧图后初始返回 false，后台解码完成必须自动触发 GpuWaker::wake() 并转为 true
        let img = image::RgbaImage::from_fn(112, 84, |x, y| {
            let r = ((x * 97 + y * 53) & 0xFF) as u8;
            let g = ((x * 41 ^ y * 173) & 0xFF) as u8;
            let b = ((x.wrapping_mul(y).wrapping_mul(29)) & 0xFF) as u8;
            image::Rgba([r, g, b, 255])
        });
        let mut png_bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        assert!(png_bytes.len() > INLINE_DECODE_MAX_BYTES);

        wake_count.store(0, Ordering::Release);
        renderer.clear_visual_frame();
        renderer.set_source(PreviewSource::from_encoded(EncodedImage::png(png_bytes)));

        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while wake_count.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(
            wake_count.load(Ordering::Acquire) >= 1,
            "后台解码 >4KB 母版完成后必须主动调用 GpuWaker::wake() 触发下一帧重绘"
        );
        assert!(
            renderer.has_real_visual_frame(),
            "后台解码就绪后 has_real_visual_frame() 必须立即返回 true"
        );
        renderer
            .process_pending_source(&device, &queue)
            .expect("异步解码帧应上传成功");
        assert_eq!(renderer.texture_size(), Some((112, 84)));
        assert!(renderer.has_real_visual_frame());
    }
}
