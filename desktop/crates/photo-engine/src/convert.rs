use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use thiserror::Error;

use crate::adjustments::{
    Rgb16Image, apply_shadow_boost_preview8, apply_shadow_boost_preview16, apply_tone8,
    apply_tone16,
};
use crate::crop::{ResampleQuality, apply_crop8, apply_crop16};
use crate::thumbnail::{
    RawDecodeProfile, ThumbnailError, decode_raw16, decode_raw16_cancellable,
    decode_raw16_unfiltered_cancellable,
};
use image::GenericImageView;
use photo_domain::{AdjustParams, ImageFormat, SourceFile};

#[derive(Error, Debug)]
pub enum ConvertError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("RAW extraction error: {0}")]
    Raw(String),
    #[error("Unsupported format")]
    UnsupportedFormat,
    #[error("Cancelled")]
    Cancelled,
}

fn map_thumbnail_error(err: ThumbnailError) -> ConvertError {
    match err {
        ThumbnailError::Cancelled => ConvertError::Cancelled,
        ThumbnailError::DecodeDriverDisabled(_) => ConvertError::UnsupportedFormat,
        other => ConvertError::Raw(other.to_string()),
    }
}

fn enter_raw_decode() -> Result<crate::decode::DecodeGuard, ConvertError> {
    let guard = crate::decode::decode_guard();
    if crate::decode::is_raw_decode_enabled() {
        Ok(guard)
    } else {
        Err(ConvertError::UnsupportedFormat)
    }
}

fn enter_image_decode() -> Result<crate::decode::DecodeGuard, ConvertError> {
    let guard = crate::decode::decode_guard();
    if crate::decode::is_image_decode_enabled() {
        Ok(guard)
    } else {
        Err(ConvertError::UnsupportedFormat)
    }
}

/// 导出编码格式：由插件扩展点 `export.transcoder` 选定的驱动决定（`builtin_jpeg` / `builtin_png`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg,
    Png,
}

impl ExportFormat {
    /// 输出文件扩展名（不含点，小写）。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }
}

fn default_privacy_true() -> bool {
    true
}

/// 图像导出隐私保护选项（默认剥离位置/设备元数据并模糊敏感物种 GPS）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExportPrivacyOptions {
    #[serde(default = "default_privacy_true")]
    pub strip_metadata: bool,
    #[serde(default = "default_privacy_true")]
    pub fuzz_sensitive_gps: bool,
}

impl Default for ExportPrivacyOptions {
    fn default() -> Self {
        Self {
            strip_metadata: true,
            fuzz_sensitive_gps: true,
        }
    }
}

/// 纯 Rust 剥离 JPEG 字节流中的所有 `0xFFE1`（Exif / GPS / XMP APP1）、`0xFFED`（IPTC APP13）
/// 与 `0xFFFE`（COM 注释）元数据段，完整保留 `0xFFE2`（ICC Profile）、JFIF/Adobe 色彩头与图像帧熵编码数据。
///
/// 非 JPEG 输入（魔数非 `0xFFD8`）或畸形截断段原样返回，绝不产生损坏图像。
pub fn strip_jpeg_exif_app1(jpeg_bytes: &[u8]) -> Vec<u8> {
    if jpeg_bytes.len() < 4 || jpeg_bytes[0] != 0xFF || jpeg_bytes[1] != 0xD8 {
        return jpeg_bytes.to_vec();
    }

    let mut out = Vec::with_capacity(jpeg_bytes.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut pos = 2usize;

    while pos < jpeg_bytes.len() {
        if jpeg_bytes[pos] != 0xFF {
            // 标记边界处遇到非 0xFF 字节：非标准或伪造 SOI 数据，原样返回避免截断
            return jpeg_bytes.to_vec();
        }
        while pos < jpeg_bytes.len() && jpeg_bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= jpeg_bytes.len() {
            break;
        }
        let marker = jpeg_bytes[pos];
        pos += 1;

        match marker {
            0x00 => {
                // 扫描段之外不应出现字节填充 0xFF00
                return jpeg_bytes.to_vec();
            }
            0xD9 => {
                // EOI：写出图像结束标记并停止（同时剔除 EOI 之后可能附带的尾部私密元数据）
                out.extend_from_slice(&[0xFF, 0xD9]);
                break;
            }
            0x01 | 0xD0..=0xD8 => {
                // 无长度字段的独立标记（TEM / RST0..7 / 重复 SOI）
                out.extend_from_slice(&[0xFF, marker]);
            }
            0xDA => {
                // SOS（Start of Scan）：2 字节大端头长 + 熵编码图像流（兼容渐进式多扫描段 JPEG）
                if pos + 2 > jpeg_bytes.len() {
                    return jpeg_bytes.to_vec();
                }
                let hdr_len = u16::from_be_bytes([jpeg_bytes[pos], jpeg_bytes[pos + 1]]) as usize;
                if hdr_len < 2 || pos + hdr_len > jpeg_bytes.len() {
                    return jpeg_bytes.to_vec();
                }
                out.extend_from_slice(&[0xFF, 0xDA]);
                out.extend_from_slice(&jpeg_bytes[pos..pos + hdr_len]);
                pos += hdr_len;

                let scan_start = pos;
                while pos < jpeg_bytes.len() {
                    if jpeg_bytes[pos] != 0xFF {
                        pos += 1;
                        continue;
                    }
                    let ff_start = pos;
                    while pos < jpeg_bytes.len() && jpeg_bytes[pos] == 0xFF {
                        pos += 1;
                    }
                    if pos >= jpeg_bytes.len() {
                        break;
                    }
                    let next_byte = jpeg_bytes[pos];
                    if next_byte == 0x00 || (0xD0..=0xD7).contains(&next_byte) {
                        // 0xFF00 字节填充或 RST0..RST7 重启标记仍属当前熵编码流
                        pos += 1;
                        continue;
                    }
                    // 命中下一真实标记（如 EOI 0xFFD9、渐进式后续 DHT/SOS 或尾部 APP1/COM），交回外层循环判定
                    pos = ff_start;
                    break;
                }
                out.extend_from_slice(&jpeg_bytes[scan_start..pos]);
            }
            _ => {
                if pos + 2 > jpeg_bytes.len() {
                    return jpeg_bytes.to_vec();
                }
                let seg_len = u16::from_be_bytes([jpeg_bytes[pos], jpeg_bytes[pos + 1]]) as usize;
                if seg_len < 2 || pos + seg_len > jpeg_bytes.len() {
                    return jpeg_bytes.to_vec();
                }
                let seg_end = pos + seg_len;
                // 剥离 APP1 (0xE1: Exif/GPS/XMP)、APP13 (0xED: IPTC/Photoshop) 与 COM (0xFE: 注释)；
                // 保留 APP2 (0xE2: ICC Profile)、APP0 (JFIF)、APP14 (Adobe) 及全部帧/量化/霍夫曼段
                if !matches!(marker, 0xE1 | 0xED | 0xFE) {
                    out.extend_from_slice(&[0xFF, marker]);
                    out.extend_from_slice(&jpeg_bytes[pos..seg_end]);
                }
                pos = seg_end;
            }
        }
    }

    out
}

/// 导出调整结果（ADR 0007）：源图 → 烘焙色调调整 → JPEG（质量 95）。
///
/// - RAW：全尺寸 16-bit 解码（`RawDecodeProfile::Quality`：FlashRaw 自动去马赛克 + 16-bit sRGB）
/// - 常规图：原文件解码（8-bit 语义，直出即 8-bit 无高位信息）
/// - `output_path` 的命名/防覆盖由调用方保证（`{stem}_adjusted.jpg` + 序号）
/// - 全同步，调用方负责 worker 线程
pub fn export_adjusted(
    source: &SourceFile,
    params: &AdjustParams,
    output_path: &Path,
) -> Result<PathBuf, ConvertError> {
    // 原尺寸 + 质量 95 即预设导出的特例（保持既有行为与命名）
    export_with_preset(source, params, None, 95, output_path)
}

/// 预设导出（T1 批次）：源图 → 可选长边缩放 → 色调调整 → JPEG 写出。
///
/// - `long_edge`：输出长边像素上限（None = 原尺寸）。RAW 走全尺寸 16-bit quality
///   解码后缩放（三角形滤波，保持导出高质量语义）；常规图原图解码后缩放。
/// - `quality`：JPEG 质量（1-100，内部钳制；0/越界值不产生非法编码器状态）
/// - `output_path` 的命名/防覆盖由调用方保证（模板渲染 + 序号去重）
/// - 全同步，调用方负责 worker 线程
pub fn export_with_preset(
    source: &SourceFile,
    params: &AdjustParams,
    long_edge: Option<u32>,
    quality: u8,
    output_path: &Path,
) -> Result<PathBuf, ConvertError> {
    export_with_preset_format(
        source,
        params,
        long_edge,
        quality,
        output_path,
        ExportFormat::Jpeg,
    )
}

/// 预设导出（指定编码格式）：与 `export_with_preset` 共用同一烘焙链路，
/// 最后按 `format` 写出 JPEG（质量生效）或 PNG（无损，`quality` 不参与）。
pub fn export_with_preset_format(
    source: &SourceFile,
    params: &AdjustParams,
    long_edge: Option<u32>,
    quality: u8,
    output_path: &Path,
    format: ExportFormat,
) -> Result<PathBuf, ConvertError> {
    let rgb8 = bake_rgb8(source, params, long_edge)?;
    encode_rgb8_to_file(&rgb8, quality, output_path, format)
}

/// 将 8-bit RGB 缓冲编码为内存 JPEG 字节（质量 1–100）。
pub fn encode_rgb8_jpeg_bytes(
    rgb8: &image::RgbImage,
    quality: u8,
) -> Result<Vec<u8>, ConvertError> {
    let mut buf = Cursor::new(Vec::new());
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
    encoder.encode(
        rgb8.as_raw(),
        rgb8.width(),
        rgb8.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(buf.into_inner())
}

/// 将 8-bit RGB 缓冲编码为 JPEG 文件（自动建父目录，质量 1–100）。
pub fn encode_rgb8_jpeg_to_file(
    rgb8: &image::RgbImage,
    quality: u8,
    output_path: &Path,
) -> Result<PathBuf, ConvertError> {
    encode_rgb8_to_file(rgb8, quality, output_path, ExportFormat::Jpeg)
}

/// 将 8-bit RGB 缓冲编码为指定格式文件（自动建父目录）。
/// JPEG 按 `quality`（1-100 钳制）；PNG 无损、忽略 `quality`。
pub fn encode_rgb8_to_file(
    rgb8: &image::RgbImage,
    quality: u8,
    output_path: &Path,
    format: ExportFormat,
) -> Result<PathBuf, ConvertError> {
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = match format {
        ExportFormat::Jpeg => encode_rgb8_jpeg_bytes(rgb8, quality)?,
        ExportFormat::Png => encode_rgb8_png_bytes(rgb8)?,
    };
    std::fs::write(output_path, bytes)?;
    Ok(output_path.to_path_buf())
}

/// 将 8-bit RGB 缓冲编码为内存 PNG 字节（无损 RGB8）。
fn encode_rgb8_png_bytes(rgb8: &image::RgbImage) -> Result<Vec<u8>, ConvertError> {
    let mut buf = Cursor::new(Vec::new());
    let encoder = image::codecs::png::PngEncoder::new(&mut buf);
    image::ImageEncoder::write_image(
        encoder,
        rgb8.as_raw(),
        rgb8.width(),
        rgb8.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(buf.into_inner())
}

/// AI 降噪前置烘焙结果：含输入模型的 8-bit RGB 图与裁切后的原始像素尺寸。
pub struct DenoiseBakeOutput {
    pub image: image::RgbImage,
    /// 裁切后、长边缩放前的尺寸（用于提示用户预览是否受限边缩放）。
    pub cropped_dims: (u32, u32),
}

fn is_cancelled_flag(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}

fn open_image_upright(path: &std::path::Path) -> Result<image::DynamicImage, image::ImageError> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation;

    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// 专供外部 AI 降噪插件使用的烘焙链路：
/// RAW 关闭 FlashRaw 预设彩噪滤波 → 16-bit 几何裁切 → 可选长边缩放 → 16-bit 色调调整 → 8-bit RGB。
pub fn bake_rgb8_for_denoise(
    source: &SourceFile,
    params: &AdjustParams,
    long_edge: Option<u32>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<DenoiseBakeOutput, ConvertError> {
    if source.format.is_other() {
        return Err(ConvertError::UnsupportedFormat);
    }
    let _decode_gate = if matches!(source.format, ImageFormat::Raw(_)) {
        enter_raw_decode()?
    } else {
        enter_image_decode()?
    };
    if is_cancelled_flag(cancel.as_deref()) {
        return Err(ConvertError::Cancelled);
    }
    let tone: crate::adjustments::ToneParams = params.into();
    let skip_tone = params.is_tone_neutral();
    let crop = params.crop.sanitized();

    match &source.format {
        ImageFormat::Raw(_) => {
            let img16 = decode_raw16_unfiltered_cancellable(
                &source.path,
                RawDecodeProfile::Quality,
                cancel.clone(),
            )
            .map_err(map_thumbnail_error)?;
            if is_cancelled_flag(cancel.as_deref()) {
                return Err(ConvertError::Cancelled);
            }
            let img16 = if crop.is_identity() {
                img16
            } else {
                apply_crop16(&img16, &crop, ResampleQuality::Bicubic)
            };
            if is_cancelled_flag(cancel.as_deref()) {
                return Err(ConvertError::Cancelled);
            }
            let cropped_dims = img16.dimensions();
            let (w, h) = cropped_dims;
            let scale = scale_for_long_edge(w, h, long_edge);
            let work16 = if scale < 1.0 {
                let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                image::imageops::resize(&img16, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                img16
            };
            if is_cancelled_flag(cancel.as_deref()) {
                return Err(ConvertError::Cancelled);
            }
            let toned = if skip_tone {
                work16
            } else {
                apply_tone16(&work16, &tone)
            };
            Ok(DenoiseBakeOutput {
                image: rgb16_to_rgb8(&toned),
                cropped_dims,
            })
        }
        _ => {
            let img = open_image_upright(&source.path)?;
            if is_cancelled_flag(cancel.as_deref()) {
                return Err(ConvertError::Cancelled);
            }
            let cropped = if crop.is_identity() {
                None
            } else {
                Some(apply_crop8(&img.to_rgb8(), &crop, ResampleQuality::Bicubic))
            };
            let cropped_dims = cropped
                .as_ref()
                .map(|c| c.dimensions())
                .unwrap_or_else(|| img.dimensions());
            let (w, h) = cropped_dims;
            let scale = scale_for_long_edge(w, h, long_edge);
            let rgb8 = if let Some(c) = cropped {
                if scale < 1.0 {
                    let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                    let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                    image::imageops::resize(&c, nw, nh, image::imageops::FilterType::Triangle)
                } else {
                    c
                }
            } else if scale < 1.0 {
                let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
                    .to_rgb8()
            } else {
                img.to_rgb8()
            };
            if is_cancelled_flag(cancel.as_deref()) {
                return Err(ConvertError::Cancelled);
            }
            let final_rgb = if skip_tone {
                rgb8
            } else {
                apply_tone8(&rgb8, &tone)
            };
            Ok(DenoiseBakeOutput {
                image: final_rgb,
                cropped_dims,
            })
        }
    }
}

/// 解码 + 先几何裁切（Bicubic） + 可选长边缩放 + 色调调整 → 8-bit RGB（导出与剪贴板烘焙共用）。
/// 与 `render_adjusted`（预览 half_size + Bilinear 语义）分离，导出与剪贴板烘焙始终走全尺寸高质量解码。
pub fn bake_rgb8(
    source: &SourceFile,
    params: &AdjustParams,
    long_edge: Option<u32>,
) -> Result<image::RgbImage, ConvertError> {
    if source.format.is_other() {
        return Err(ConvertError::UnsupportedFormat);
    }
    let _decode_gate = if matches!(source.format, ImageFormat::Raw(_)) {
        enter_raw_decode()?
    } else {
        enter_image_decode()?
    };
    let tone: crate::adjustments::ToneParams = params.into();
    let skip_tone = params.is_tone_neutral();
    let crop = params.crop.sanitized();
    match &source.format {
        ImageFormat::Raw(_) => {
            let img16 = decode_raw16(&source.path, RawDecodeProfile::Quality, None)
                .map_err(map_thumbnail_error)?;
            let img16 = if crop.is_identity() {
                img16
            } else {
                apply_crop16(&img16, &crop, ResampleQuality::Bicubic)
            };
            let (w, h) = img16.dimensions();
            let scale = scale_for_long_edge(w, h, long_edge);
            let work16 = if scale < 1.0 {
                let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                image::imageops::resize(&img16, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                img16
            };
            let toned = if skip_tone {
                work16
            } else {
                apply_tone16(&work16, &tone)
            };
            Ok(rgb16_to_rgb8(&toned))
        }
        _ => {
            let img = open_image_upright(&source.path)?;
            let cropped = if crop.is_identity() {
                None
            } else {
                Some(apply_crop8(&img.to_rgb8(), &crop, ResampleQuality::Bicubic))
            };
            let (w, h) = cropped
                .as_ref()
                .map(|c| c.dimensions())
                .unwrap_or_else(|| img.dimensions());
            let scale = scale_for_long_edge(w, h, long_edge);
            let rgb8 = if let Some(c) = cropped {
                if scale < 1.0 {
                    let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                    let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                    image::imageops::resize(&c, nw, nh, image::imageops::FilterType::Triangle)
                } else {
                    c
                }
            } else if scale < 1.0 {
                let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
                    .to_rgb8()
            } else {
                img.to_rgb8()
            };
            if skip_tone {
                Ok(rgb8)
            } else {
                Ok(apply_tone8(&rgb8, &tone))
            }
        }
    }
}

/// 长边缩放系数：`long_edge` 为 None 或大于原长边时返回 1.0（不放大）。
fn scale_for_long_edge(w: u32, h: u32, long_edge: Option<u32>) -> f32 {
    match long_edge {
        Some(m) if m > 0 => (m as f32 / w.max(h) as f32).min(1.0),
        _ => 1.0,
    }
}

/// 解码 RAW 的 **16-bit 预览母版**（ADR 0007）：HalfSize + 16-bit sRGB + `Tone::Standard` + 相机白平衡，
/// 长边缩到 max_size 内（**保持 16-bit 精度**，缩放用三角形滤波）。
///
/// 这是调整预览的像素源：8-bit 母版在大范围拉曝光时会条带，16-bit 母版把这段动态范围留住。
/// 非 RAW 源没有更高位宽可用，调用方应走 8-bit 链路（本函数不校验格式，解码失败会报 Raw 错误）。
pub fn decode_raw16_master(source: &SourceFile, max_size: u32) -> Result<Rgb16Image, ConvertError> {
    decode_raw16_master_cancellable(source, max_size, None)
}

/// 可中断版 RAW **16-bit 预览母版**解码：将 `Arc<AtomicBool>` 包装为 FlashRaw 原生
/// `CancelToken` 透传到解码器内部，切图或退出调色页时可在数毫秒内中止解码并返回 `ConvertError::Cancelled`。
pub fn decode_raw16_master_cancellable(
    source: &SourceFile,
    max_size: u32,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<Rgb16Image, ConvertError> {
    let _decode_gate = enter_raw_decode()?;
    let img16 = decode_raw16_cancellable(&source.path, RawDecodeProfile::Preview, cancel)
        .map_err(map_thumbnail_error)?;
    Ok(fit_long_edge16(img16, max_size))
}

/// 16-bit 图按长边上限缩小（只缩不放）。按值接收，尺寸未超限时零拷贝直接返回。
pub fn fit_long_edge16(img: Rgb16Image, max_size: u32) -> Rgb16Image {
    let (w, h) = img.dimensions();
    if max_size == 0 || w.max(h) <= max_size {
        return img;
    }
    let scale = max_size as f32 / w.max(h) as f32;
    let nw = ((w as f32 * scale).round().max(1.0)) as u32;
    let nh = ((h as f32 * scale).round().max(1.0)) as u32;
    image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
}

/// 16-bit RGB 缓冲降为 8-bit（sRGB 编码值直接截高 8 位，语义一致）。
/// 遍历连续切片便于 LLVM 自动向量化。
///
/// 公开给 UI 侧：16-bit 调整帧算完色调后，直方图 / 剪切掩码 / JPEG 显示都要先降到 8-bit。
pub fn rgb16_to_rgb8(img: &Rgb16Image) -> image::RgbImage {
    let raw: Vec<u8> = img.as_raw().iter().map(|&v| (v >> 8) as u8).collect();
    image::RgbImage::from_raw(img.width(), img.height(), raw)
        .expect("Rgb16Image raw buffer length matches width * height * 3")
}

/// 全分辨率调整渲染（ADR 0007 的 1:1 闭环）：源图 → 全尺寸解码 → 色调调整 → JPEG 字节。
///
/// RAW 走全尺寸 `RawDecodeProfile::Quality`（16-bit）；常规图直接解码原文件。
/// 与 render_adjusted 的差别是**不缩尺寸**——只给 1:1 / 高倍放大用，且由调用方在
/// 滑杆停手后异步触发（拖动中仍走 1600px 即时链路）。
pub fn render_adjusted_full(
    source: &SourceFile,
    params: &AdjustParams,
    quality: u8,
) -> Result<Vec<u8>, ConvertError> {
    render_preview_full(source, params, false, quality)
}

/// 预览专用全分辨率渲染：在 `params` 之上可选叠加「暗部提亮（仅预览）」，绝不改动持久化参数。
/// RAW 在 16-bit 域叠加暗部提亮避免色带；导出路径 `export_*` 恒不调用此开关。
pub fn render_preview_full(
    source: &SourceFile,
    params: &AdjustParams,
    shadow_boost: bool,
    quality: u8,
) -> Result<Vec<u8>, ConvertError> {
    let _decode_gate = match &source.format {
        ImageFormat::Raw(_) => enter_raw_decode()?,
        ImageFormat::Other => return Err(ConvertError::UnsupportedFormat),
        _ => enter_image_decode()?,
    };
    let rgb8 = if !shadow_boost {
        bake_rgb8(source, params, None)?
    } else {
        let tone: crate::adjustments::ToneParams = params.into();
        let skip_tone = params.is_tone_neutral();
        let crop = params.crop.sanitized();
        match &source.format {
            ImageFormat::Raw(_) => {
                let img16 = decode_raw16(&source.path, RawDecodeProfile::Quality, None)
                    .map_err(map_thumbnail_error)?;
                let img16 = if crop.is_identity() {
                    img16
                } else {
                    apply_crop16(&img16, &crop, ResampleQuality::Bicubic)
                };
                let toned = if skip_tone {
                    img16
                } else {
                    apply_tone16(&img16, &tone)
                };
                rgb16_to_rgb8(&apply_shadow_boost_preview16(&toned))
            }
            _ => {
                let rgb8 = bake_rgb8(source, params, None)?;
                apply_shadow_boost_preview8(&rgb8)
            }
        }
    };
    let mut buf = Cursor::new(Vec::new());
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
    encoder.encode(
        rgb8.as_raw(),
        rgb8.width(),
        rgb8.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(buf.into_inner())
}

/// 调整渲染（内存版，ADR 0007）：源图 → 色调调整 → JPEG 字节（质量 85，预览用）。
///
/// 供 ptimg:// 协议 master 预览带调整参数时输出；与 `export_adjusted` 的差异是
/// 不写文件、长边缩放到 `max_size` 内（避免全尺寸逐像素遍历拖慢预览）。
/// - RAW：HalfSize 16-bit 解码（`RawDecodeProfile::Preview`）→ 16-bit tone → 降 8-bit
/// - 常规图：原图解码（8-bit 语义，直出即 8-bit 无高位信息）→ 8-bit tone
pub fn render_adjusted(
    source: &SourceFile,
    params: &AdjustParams,
    max_size: u32,
) -> Result<Vec<u8>, ConvertError> {
    if source.format.is_other() {
        return Err(ConvertError::UnsupportedFormat);
    }
    let _decode_gate = if matches!(source.format, ImageFormat::Raw(_)) {
        enter_raw_decode()?
    } else {
        enter_image_decode()?
    };
    let tone: crate::adjustments::ToneParams = params.into();
    let skip_tone = params.is_tone_neutral();
    let crop = params.crop.sanitized();
    let rgb8 = match &source.format {
        ImageFormat::Raw(_) => {
            let img16 = decode_raw16(&source.path, RawDecodeProfile::Preview, None)
                .map_err(map_thumbnail_error)?;
            let img16 = if crop.is_identity() {
                img16
            } else {
                apply_crop16(&img16, &crop, ResampleQuality::Bilinear)
            };
            let (w, h) = img16.dimensions();
            let scale = (max_size as f32 / w.max(h) as f32).min(1.0);
            let work16 = if scale < 1.0 {
                let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                image::imageops::resize(&img16, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                img16
            };
            let toned = if skip_tone {
                work16
            } else {
                apply_tone16(&work16, &tone)
            };
            rgb16_to_rgb8(&toned)
        }
        _ => {
            let img = open_image_upright(&source.path)?;
            let cropped = if crop.is_identity() {
                None
            } else {
                Some(apply_crop8(
                    &img.to_rgb8(),
                    &crop,
                    ResampleQuality::Bilinear,
                ))
            };
            let (w, h) = cropped
                .as_ref()
                .map(|c| c.dimensions())
                .unwrap_or_else(|| img.dimensions());
            let scale = (max_size as f32 / w.max(h) as f32).min(1.0);
            let rgb8 = if let Some(c) = cropped {
                if scale < 1.0 {
                    let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                    let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                    image::imageops::resize(&c, nw, nh, image::imageops::FilterType::Triangle)
                } else {
                    c
                }
            } else if scale < 1.0 {
                let nw = ((w as f32 * scale).round().max(1.0)) as u32;
                let nh = ((h as f32 * scale).round().max(1.0)) as u32;
                img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
                    .to_rgb8()
            } else {
                img.to_rgb8()
            };
            if skip_tone {
                rgb8
            } else {
                apply_tone8(&rgb8, &tone)
            }
        }
    };
    let mut buf = Cursor::new(Vec::new());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85);
    encoder.encode(
        rgb8.as_raw(),
        rgb8.width(),
        rgb8.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 全分辨率调整渲染：输出保持原尺寸（不缩放）
    #[test]
    fn test_render_adjusted_full_keeps_source_size() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("full.png");
        let img = image::RgbImage::from_fn(320, 200, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        img.save(&path).unwrap();
        let source = SourceFile {
            path,
            format: ImageFormat::Png,
            file_size: None,
        };
        let bytes = render_adjusted_full(
            &source,
            &AdjustParams {
                exposure: 1.0,
                contrast: 0,
                saturation: 0,
                ..AdjustParams::default()
            },
            92,
        )
        .unwrap();
        let out = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            (out.width(), out.height()),
            (320, 200),
            "全分辨率不该被缩放"
        );
    }

    /// 16-bit 母版的长边缩放：只缩不放，未超限时零拷贝原样返回，且保持 16-bit（值不被截断）。
    #[test]
    fn test_fit_long_edge16_scales_down_only() {
        let img = Rgb16Image::from_fn(200, 100, |x, y| {
            image::Rgb([(x as u16) * 300 + (y as u16), 4000, 60000])
        });
        let expected_corner = img.get_pixel(199, 99)[0];
        let orig_ptr = img.as_raw().as_ptr();
        // 长边在限内：零拷贝原样返回（不放大、不克隆底层 Vec）
        let same = fit_long_edge16(img, 2560);
        assert_eq!(same.dimensions(), (200, 100));
        assert_eq!(
            same.as_raw().as_ptr(),
            orig_ptr,
            "未超限时应零拷贝复用原缓冲"
        );
        assert_eq!(same.get_pixel(199, 99)[0], expected_corner);
        // 0 视为"不限制"，同样零拷贝返回
        let unlimited = fit_long_edge16(same, 0);
        assert_eq!(unlimited.dimensions(), (200, 100));
        assert_eq!(unlimited.as_raw().as_ptr(), orig_ptr);
        // 长边超限：按长边缩，宽高比保持
        let small = fit_long_edge16(unlimited, 100);
        assert_eq!(small.dimensions(), (100, 50));
        // 缩的是 16-bit 数据本身：最大值仍是 16-bit 量级（不是被截成 8-bit）
        assert!(small.pixels().map(|p| p[2]).max().unwrap() > 255);
    }

    #[test]
    fn test_rgb16_to_rgb8_matches_high_byte_truncation() {
        let img = Rgb16Image::from_fn(17, 13, |x, y| {
            let r = ((x * 3800 + y * 200) & 0xFFFF) as u16;
            let g = (0xFFFFu16).saturating_sub((x * 1500) as u16);
            let b = ((y * 5000 + 0x00FF) & 0xFFFF) as u16;
            image::Rgb([r, g, b])
        });
        let out = rgb16_to_rgb8(&img);
        assert_eq!(out.dimensions(), (17, 13));
        for y in 0..13 {
            for x in 0..17 {
                let p16 = img.get_pixel(x, y);
                let p8 = out.get_pixel(x, y);
                assert_eq!(
                    p8.0,
                    [
                        (p16[0] >> 8) as u8,
                        (p16[1] >> 8) as u8,
                        (p16[2] >> 8) as u8
                    ],
                    "pixel ({x}, {y}) mismatch"
                );
            }
        }
    }

    #[test]
    fn test_decode_raw16_master_cancellable_pre_cancelled_returns_cancelled() {
        let dir = TempDir::new().unwrap();
        let fake_raw = dir.path().join("fake.rw2");
        std::fs::write(&fake_raw, b"non-empty-placeholder").unwrap();
        let source = SourceFile {
            path: fake_raw,
            format: ImageFormat::from_extension("rw2").unwrap(),
            file_size: Some(21),
        };
        let cancel = Arc::new(AtomicBool::new(true));
        let err = decode_raw16_master_cancellable(&source, 2560, Some(cancel)).unwrap_err();
        assert!(
            matches!(err, ConvertError::Cancelled),
            "预取消令牌应返回 ConvertError::Cancelled，实际: {err:?}"
        );
    }
    use image::GenericImageView;
    use tempfile::TempDir;

    fn create_test_jpeg(dir: &TempDir, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.path().join(name);
        let img = image::RgbImage::new(width, height);
        img.save(&path).unwrap();
        path
    }

    #[test]
    fn test_export_adjusted_jpeg_tone_applied() {
        let dir = TempDir::new().unwrap();
        let input = create_test_jpeg(&dir, "shot.jpg", 400, 300);
        let out_dir = TempDir::new().unwrap();
        let out = out_dir.path().join("shot_adjusted.jpg");
        let source = SourceFile {
            path: input,
            format: ImageFormat::Jpeg,
            file_size: Some(0),
        };
        let params = photo_domain::AdjustParams {
            exposure: 1.0,
            contrast: 20,
            saturation: -30,
            ..AdjustParams::default()
        };
        let result = export_adjusted(&source, &params, &out).unwrap();
        assert_eq!(result, out);
        assert!(out.exists());
        let loaded = image::open(&out).unwrap();
        // 无裁切：全尺寸输出
        assert_eq!(loaded.dimensions(), (400, 300));
    }

    #[test]
    fn test_export_adjusted_neutral_jpeg_full_size() {
        let dir = TempDir::new().unwrap();
        let input = create_test_jpeg(&dir, "shot.jpg", 400, 300);
        let out_dir = TempDir::new().unwrap();
        let out = out_dir.path().join("out.jpg");
        let source = SourceFile {
            path: input,
            format: ImageFormat::Jpeg,
            file_size: Some(0),
        };
        let result = export_adjusted(&source, &AdjustParams::default(), &out).unwrap();
        let loaded = image::open(result).unwrap();
        assert_eq!(loaded.dimensions(), (400, 300));
    }

    #[test]
    fn test_export_with_preset_long_edge_scales_down() {
        let dir = TempDir::new().unwrap();
        let input = create_test_jpeg(&dir, "big.jpg", 1200, 800);
        let out_dir = TempDir::new().unwrap();
        let out = out_dir.path().join("out.jpg");
        let source = SourceFile {
            path: input,
            format: ImageFormat::Jpeg,
            file_size: Some(0),
        };
        // 长边 600 → 等比缩到 600×400
        let result =
            export_with_preset(&source, &AdjustParams::default(), Some(600), 90, &out).unwrap();
        let loaded = image::open(result).unwrap();
        assert_eq!(loaded.dimensions(), (600, 400));
    }

    #[test]
    fn test_export_with_preset_no_upscale() {
        let dir = TempDir::new().unwrap();
        let input = create_test_jpeg(&dir, "small.jpg", 200, 100);
        let out_dir = TempDir::new().unwrap();
        let out = out_dir.path().join("out.jpg");
        let source = SourceFile {
            path: input,
            format: ImageFormat::Jpeg,
            file_size: Some(0),
        };
        // 长边限制大于原尺寸 → 不放大
        let result =
            export_with_preset(&source, &AdjustParams::default(), Some(1000), 90, &out).unwrap();
        let loaded = image::open(result).unwrap();
        assert_eq!(loaded.dimensions(), (200, 100));
    }

    #[test]
    fn test_export_with_preset_none_long_edge_original_size() {
        let dir = TempDir::new().unwrap();
        let input = create_test_jpeg(&dir, "orig.jpg", 400, 300);
        let out_dir = TempDir::new().unwrap();
        let out = out_dir.path().join("out.jpg");
        let source = SourceFile {
            path: input,
            format: ImageFormat::Jpeg,
            file_size: Some(0),
        };
        let result = export_with_preset(&source, &AdjustParams::default(), None, 80, &out).unwrap();
        let loaded = image::open(result).unwrap();
        assert_eq!(loaded.dimensions(), (400, 300));
    }

    #[test]
    fn test_export_with_crop_rotation_and_long_edge_produces_exact_dimensions_without_black_corners()
     {
        let dir = TempDir::new().unwrap();
        let src_path = dir.path().join("bright.png");
        let img = image::RgbImage::from_pixel(600, 400, image::Rgb([190, 210, 140]));
        img.save(&src_path).unwrap();

        let out_dir = TempDir::new().unwrap();
        let out = out_dir.path().join("cropped.jpg");
        let source = SourceFile {
            path: src_path,
            format: ImageFormat::Png,
            file_size: None,
        };
        let crop = crate::crop::rotate_crop_preserving_frame(
            &photo_domain::CropParams {
                quarter_turns: 1,
                ..Default::default()
            },
            15.0,
            600,
            400,
        );
        let params = AdjustParams {
            crop,
            ..Default::default()
        };
        let (expected_w, expected_h) = crop.output_dimensions(600, 400);
        let result = export_with_preset(&source, &params, None, 95, &out).unwrap();
        let loaded = image::open(&result).unwrap().to_rgb8();
        assert_eq!(loaded.dimensions(), (expected_w, expected_h));
        for &(x, y) in &[
            (0, 0),
            (expected_w - 1, 0),
            (0, expected_h - 1),
            (expected_w - 1, expected_h - 1),
        ] {
            let p = loaded.get_pixel(x, y);
            assert!(
                p[0] > 160 && p[1] > 180 && p[2] > 110,
                "黑角 ({x},{y}): {p:?}"
            );
        }

        // long_edge 作用于裁切后尺寸
        let out_scaled = out_dir.path().join("cropped_scaled.jpg");
        export_with_preset(&source, &params, Some(120), 92, &out_scaled).unwrap();
        let loaded_scaled = image::open(&out_scaled).unwrap();
        assert_eq!(loaded_scaled.width().max(loaded_scaled.height()), 120);
    }

    #[test]
    fn test_bake_rgb8_for_denoise_crop_long_edge_cancel_and_jpeg_write() {
        let dir = TempDir::new().unwrap();
        let src_path = dir.path().join("bird.png");
        let img = image::RgbImage::from_fn(800, 600, |x, y| {
            image::Rgb([(x % 200) as u8, (y % 200) as u8, 120])
        });
        img.save(&src_path).unwrap();
        let source = SourceFile {
            path: src_path,
            format: ImageFormat::Png,
            file_size: None,
        };

        // 1) 预取消直接返回 Cancelled
        let cancelled = Arc::new(AtomicBool::new(true));
        let err = match bake_rgb8_for_denoise(
            &source,
            &AdjustParams::default(),
            Some(500),
            Some(cancelled),
        ) {
            Ok(_) => panic!("预取消应返回 ConvertError::Cancelled"),
            Err(e) => e,
        };
        assert!(matches!(err, ConvertError::Cancelled));

        // 2) 裁切到一半区域（400×300），再限长边 200 → cropped_dims=(400, 300), image=(200, 150)
        let params = AdjustParams {
            crop: photo_domain::CropParams {
                left: 0.25,
                top: 0.25,
                right: 0.75,
                bottom: 0.75,
                ..Default::default()
            },
            exposure: 0.3,
            ..Default::default()
        };
        let baked = bake_rgb8_for_denoise(&source, &params, Some(200), None).unwrap();
        assert_eq!(baked.cropped_dims, (400, 300));
        assert_eq!(baked.image.dimensions(), (200, 150));

        // 3) 编码到磁盘可正常解码
        let out = dir.path().join("sub").join("bird_denoised.jpg");
        encode_rgb8_jpeg_to_file(&baked.image, 95, &out).unwrap();
        let decoded = image::open(&out).unwrap();
        assert_eq!(decoded.dimensions(), (200, 150));
    }

    #[test]
    fn test_encode_rgb8_to_file_formats_magic_and_size() {
        let dir = TempDir::new().unwrap();
        let rgb8 = image::RgbImage::from_fn(64, 48, |x, y| {
            image::Rgb([
                ((x * 7 + y * 3) % 256) as u8,
                ((x * 5 + y * 11) % 256) as u8,
                ((x * 13 + y * 17) % 256) as u8,
            ])
        });
        let jpg_path = dir.path().join("out.jpg");
        let png_path = dir.path().join("nested").join("out.png");
        encode_rgb8_to_file(&rgb8, 90, &jpg_path, ExportFormat::Jpeg).unwrap();
        encode_rgb8_to_file(&rgb8, 90, &png_path, ExportFormat::Png).unwrap();

        let jpg = std::fs::read(&jpg_path).unwrap();
        let png = std::fs::read(&png_path).unwrap();
        assert!(jpg.starts_with(&[0xFF, 0xD8]), "JPEG 应带 SOI 魔数");
        assert!(
            png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "PNG 应带 8 字节签名"
        );
        assert!(
            jpg.len() > 100 && jpg.len() < 100_000,
            "JPEG 体积异常: {}",
            jpg.len()
        );
        assert!(
            png.len() > 100 && png.len() < 100_000,
            "PNG 体积异常: {}",
            png.len()
        );
        assert_eq!(ExportFormat::Jpeg.extension(), "jpg");
        assert_eq!(ExportFormat::Png.extension(), "png");

        let jpg_img = image::open(&jpg_path).unwrap();
        assert_eq!(jpg_img.dimensions(), (64, 48));
        let png_img = image::open(&png_path).unwrap().to_rgb8();
        assert_eq!(png_img.dimensions(), (64, 48));
        assert_eq!(png_img, rgb8, "PNG 应无损保留 RGB8 像素");
    }

    #[test]
    fn test_export_with_preset_format_png_and_legacy_jpeg() {
        let dir = TempDir::new().unwrap();
        let input = create_test_jpeg(&dir, "shot.jpg", 800, 600);
        let source = SourceFile {
            path: input,
            format: ImageFormat::Jpeg,
            file_size: Some(0),
        };
        let out_dir = TempDir::new().unwrap();
        let png_out = out_dir.path().join("shot.png");
        export_with_preset_format(
            &source,
            &AdjustParams {
                exposure: 0.5,
                ..AdjustParams::default()
            },
            Some(400),
            90,
            &png_out,
            ExportFormat::Png,
        )
        .unwrap();
        let png = std::fs::read(&png_out).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        let loaded = image::open(&png_out).unwrap();
        assert_eq!(loaded.dimensions(), (400, 300), "长边缩放链路应保留");

        // 旧入口保持 JPEG 行为不变
        let jpg_out = out_dir.path().join("shot.jpg");
        export_with_preset(&source, &AdjustParams::default(), Some(400), 90, &jpg_out).unwrap();
        let jpg = std::fs::read(&jpg_out).unwrap();
        assert!(jpg.starts_with(&[0xFF, 0xD8]));
        assert_eq!(image::open(&jpg_out).unwrap().dimensions(), (400, 300));
    }

    /// 关闭 RAW 驱动：convert 的所有 RAW 解码路径在门控处返回 UnsupportedFormat，不触达文件 IO。
    #[test]
    fn test_raw_decode_disabled_returns_unsupported_format() {
        let _iso = crate::decode::test_isolate();
        crate::decode::set_available_drivers(Some(&[crate::decode::DECODE_DRIVER_IMAGE]));

        let source = SourceFile {
            path: PathBuf::from("/nonexistent/pt-convert-raw-gate/test.rw2"),
            format: ImageFormat::from_extension("rw2").unwrap(),
            file_size: None,
        };
        let params = AdjustParams::default();

        assert!(matches!(
            decode_raw16_master(&source, 2560),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            decode_raw16_master_cancellable(&source, 2560, None),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            bake_rgb8(&source, &params, None),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            bake_rgb8_for_denoise(&source, &params, None, None),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            render_adjusted(&source, &params, 512),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            render_adjusted_full(&source, &params, 90),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            render_preview_full(&source, &params, true, 90),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            export_with_preset(
                &source,
                &params,
                None,
                90,
                Path::new("/tmp/pt-raw-gate-unused-output.jpg")
            ),
            Err(ConvertError::UnsupportedFormat)
        ));
    }

    /// 关闭图像驱动：convert 的常规图分支返回 UnsupportedFormat；RAW 分支仍由 RAW 开关决定。
    #[test]
    fn test_image_decode_disabled_returns_unsupported_format() {
        let _iso = crate::decode::test_isolate();
        crate::decode::set_available_drivers(Some(&[crate::decode::DECODE_DRIVER_RAW]));

        let source = SourceFile {
            path: PathBuf::from("/nonexistent/pt-convert-image-gate/test.jpg"),
            format: ImageFormat::Jpeg,
            file_size: None,
        };
        let params = AdjustParams::default();

        assert!(matches!(
            bake_rgb8(&source, &params, None),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            bake_rgb8_for_denoise(&source, &params, None, None),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            render_adjusted(&source, &params, 512),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            render_adjusted_full(&source, &params, 90),
            Err(ConvertError::UnsupportedFormat)
        ));
        assert!(matches!(
            export_with_preset(
                &source,
                &params,
                None,
                90,
                Path::new("/tmp/pt-image-gate-unused-output.jpg")
            ),
            Err(ConvertError::UnsupportedFormat)
        ));

        // 仅关闭图像驱动时，RAW 门控不受影响：不存在路径落到 Raw 错误而不是 UnsupportedFormat
        let raw_source = SourceFile {
            path: PathBuf::from("/nonexistent/pt-convert-raw-still-on/test.rw2"),
            format: ImageFormat::from_extension("rw2").unwrap(),
            file_size: None,
        };
        let raw_err = decode_raw16_master(&raw_source, 2560).unwrap_err();
        assert!(
            matches!(raw_err, ConvertError::Raw(_)),
            "关闭图像驱动不应影响 RAW 解码门控，实际 {raw_err:?}"
        );
    }

    #[test]
    fn test_bake_rgb8_applies_exif_orientation_6() {
        let _iso = crate::decode::test_isolate();
        crate::decode::set_available_drivers(None);

        let dir = tempfile::TempDir::new().unwrap();
        let img = image::RgbImage::from_pixel(100, 60, image::Rgb([80, 120, 160]));
        let mut raw_jpeg = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw_jpeg, 90);
        enc.encode(img.as_raw(), 100, 60, image::ExtendedColorType::Rgb8)
            .unwrap();

        // 注入最小 EXIF APP1 Orientation = 6（90° CW -> 60×100）
        let tiff: [u8; 26] = [
            b'I', b'I', 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let seg_len = (2 + 6 + tiff.len()) as u16;
        let mut oriented = Vec::with_capacity(raw_jpeg.len() + 36);
        oriented.extend_from_slice(&raw_jpeg[..2]);
        oriented.extend_from_slice(&[0xFF, 0xE1]);
        oriented.extend_from_slice(&seg_len.to_be_bytes());
        oriented.extend_from_slice(b"Exif\0\0");
        oriented.extend_from_slice(&tiff);
        oriented.extend_from_slice(&raw_jpeg[2..]);

        let p = dir.path().join("orient6.jpg");
        std::fs::write(&p, &oriented).unwrap();
        let source = SourceFile {
            path: p,
            format: ImageFormat::Jpeg,
            file_size: Some(oriented.len() as u64),
        };
        let params = AdjustParams::default();
        let baked = bake_rgb8(&source, &params, None).unwrap();
        assert_eq!(baked.dimensions(), (60, 100));
        let denoise_baked = bake_rgb8_for_denoise(&source, &params, None, None).unwrap();
        assert_eq!(denoise_baked.image.dimensions(), (60, 100));
    }

    #[test]
    fn test_export_privacy_options_defaults_true() {
        let opts = ExportPrivacyOptions::default();
        assert!(opts.strip_metadata);
        assert!(opts.fuzz_sensitive_gps);
        let parsed: ExportPrivacyOptions = serde_json::from_str("{}").unwrap();
        assert!(parsed.strip_metadata);
        assert!(parsed.fuzz_sensitive_gps);
    }

    #[test]
    fn test_strip_jpeg_exif_app1_removes_exif_xmp_com_preserves_icc_and_decodes() {
        let img = image::RgbImage::from_fn(96, 64, |x, y| {
            image::Rgb([(x * 2) as u8, (y * 3) as u8, ((x + y) % 200) as u8])
        });
        let base_jpeg = encode_rgb8_jpeg_bytes(&img, 92).unwrap();
        assert!(base_jpeg.starts_with(&[0xFF, 0xD8]));

        let make_seg = |marker: u8, payload: &[u8]| -> Vec<u8> {
            let len = (2 + payload.len()) as u16;
            let mut v = Vec::with_capacity(2 + 2 + payload.len());
            v.extend_from_slice(&[0xFF, marker]);
            v.extend_from_slice(&len.to_be_bytes());
            v.extend_from_slice(payload);
            v
        };

        // 构造含 GPS 坐标字面量与内嵌 0xFFD8/0xFFD9 缩略图伪字节的 Exif APP1、XMP APP1、ICC APP2 与 COM 段
        let mut exif_payload = b"Exif\0\0II*\0\x08\0\0\0GPS:32.0604,118.7901;Serial:SECRET123".to_vec();
        exif_payload.extend_from_slice(&[0xFF, 0xD8, 0x11, 0x22, 0xFF, 0xD9]);
        let xmp_payload =
            b"http://ns.adobe.com/xap/1.0/\0<rdf:Description exif:GPSLatitude=\"32,3.62N\"/>";
        let icc_payload = b"ICC_PROFILE\0\x01\x01sRGB-IEC61966-2.1-TEST-PAYLOAD";
        let com_payload = b"GPS comment: 32.0604N 118.7901E Shot on TestCam";
        let iptc_payload = b"Photoshop 3.0\08BIM\x04\x04secret-location";

        let mut rich_jpeg = Vec::new();
        rich_jpeg.extend_from_slice(&base_jpeg[..2]); // SOI
        rich_jpeg.extend_from_slice(&make_seg(0xE1, &exif_payload));
        rich_jpeg.extend_from_slice(&make_seg(0xE2, icc_payload));
        rich_jpeg.extend_from_slice(&make_seg(0xE1, xmp_payload));
        rich_jpeg.extend_from_slice(&make_seg(0xED, iptc_payload));
        rich_jpeg.extend_from_slice(&make_seg(0xFE, com_payload));
        // 在 EOI 之前也插入一个尾部 COM 段测试扫描后剥离
        let body_without_eoi = &base_jpeg[2..base_jpeg.len() - 2];
        rich_jpeg.extend_from_slice(body_without_eoi);
        rich_jpeg.extend_from_slice(&make_seg(0xFE, b"trailing-gps-comment"));
        rich_jpeg.extend_from_slice(&[0xFF, 0xD9]);

        let stripped = strip_jpeg_exif_app1(&rich_jpeg);

        // 1) 所有 Exif / XMP / GPS / COM 敏感净荷彻底清除
        let contains_subslice =
            |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
        assert!(!contains_subslice(&stripped, b"Exif\0\0"));
        assert!(!contains_subslice(&stripped, b"SECRET123"));
        assert!(!contains_subslice(&stripped, b"GPSLatitude"));
        assert!(!contains_subslice(&stripped, b"32.0604"));
        assert!(!contains_subslice(&stripped, b"secret-location"));
        assert!(!contains_subslice(&stripped, b"trailing-gps-comment"));

        // 2) ICC Profile (0xFFE2) 完整保留
        assert!(
            contains_subslice(&stripped, icc_payload),
            "0xFFE2 ICC Profile 段必须完整保留"
        );

        // 3) 剥离后的 JPEG 仍可被图像解码器完整解码，尺寸与像素一致
        let decoded_orig = image::load_from_memory(&base_jpeg).unwrap().to_rgb8();
        let decoded_stripped = image::load_from_memory(&stripped).unwrap().to_rgb8();
        assert_eq!(decoded_stripped.dimensions(), (96, 64));
        assert_eq!(decoded_stripped, decoded_orig);

        // 4) 非 JPEG（如 PNG / 任意字节）原样返回
        let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
        assert_eq!(strip_jpeg_exif_app1(&png_bytes), png_bytes);
        assert_eq!(strip_jpeg_exif_app1(b"plain"), b"plain".to_vec());
        // 伪造 0xFFD8 但后续并非合法 JPEG 标记流的数据也安全原样返回
        let fake_soi = vec![0xFF, 0xD8, 0x12, 0x34, 0x56];
        assert_eq!(strip_jpeg_exif_app1(&fake_soi), fake_soi);

        // 5) 用 zune-jpeg 二次校验剥离后的 JPEG 解码无损通过，且头部不含任何 0xFFE1 段
        let mut zdec = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(&stripped));
        let zpixels = zdec.decode().expect("zune-jpeg 应能正常解码剥离后的 JPEG");
        assert_eq!(zpixels.len(), 96 * 64 * 3);
    }
}
