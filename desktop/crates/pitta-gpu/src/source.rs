//! 预览纹理源：把 pitta-imaging 的 RgbaFrame 或 EncodedImage 归一成可上传的像素帧。
//!
//! 解码 EncodedImage 时使用本 crate 依赖的 `image`（工作区已开 jpeg/png 等特性）。
//! 该模块不触碰 GPU，纹理上传在 [crate::renderer] 里完成。

use std::sync::Arc;

use pitta_imaging::{EncodedImage, RgbaFrame};

/// 渲染器接收的纹理源。
#[derive(Clone, Debug)]
pub enum PreviewSource {
    /// 已解码的 RGBA 像素帧（行优先，每像素 4 字节）。
    Frame(RgbaFrame),
    /// 编码后的图片字节（JPEG/PNG 等，按 mime 或魔数识别）。
    Encoded(EncodedImage),
}

impl PreviewSource {
    /// 已经是 RGBA 帧的源。
    pub fn from_frame(frame: RgbaFrame) -> Self {
        Self::Frame(frame)
    }

    /// 编码图片字节的源。
    pub fn from_encoded(image: EncodedImage) -> Self {
        Self::Encoded(image)
    }

    /// 归一成 RGBA 像素帧；帧尺寸与数据长度不匹配时返回错误。
    /// 解码失败时返回可读的中文错误信息（不 panic）。
    pub fn decode(self) -> Result<RgbaFrame, SourceError> {
        match self {
            Self::Frame(frame) => validate_frame(frame),
            Self::Encoded(enc) => decode_encoded(&enc),
        }
    }
}

/// 纹理源错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// 帧宽或高为 0。
    EmptyDimensions,
    /// 数据长度与 `width * height * 4` 不匹配。
    DataLengthMismatch { width: u32, height: u32, len: usize },
    /// 编码字节为空。
    EmptyBytes,
    /// 解码失败（含未知格式）。
    DecodeFailed(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyDimensions => write!(f, "图片尺寸为 0"),
            Self::DataLengthMismatch { width, height, len } => {
                write!(f, "RGBA 数据长度 {} 与 {}×{} 不匹配", len, width, height)
            }
            Self::EmptyBytes => write!(f, "编码图片字节为空"),
            Self::DecodeFailed(e) => write!(f, "图片解码失败：{e}"),
        }
    }
}

impl std::error::Error for SourceError {}

/// 校验 RgbaFrame 的形状。
pub fn validate_frame(frame: RgbaFrame) -> Result<RgbaFrame, SourceError> {
    if frame.width == 0 || frame.height == 0 {
        return Err(SourceError::EmptyDimensions);
    }
    let need = frame.width as usize * frame.height as usize * 4;
    if frame.data.len() != need {
        return Err(SourceError::DataLengthMismatch {
            width: frame.width,
            height: frame.height,
            len: frame.data.len(),
        });
    }
    Ok(frame)
}

/// 解码编码图片为 RGBA 帧，并自动读取、套用 EXIF Orientation 旋正像素（与缩略图、2560 母版及 AI 检测框坐标系对齐）。
pub fn decode_encoded(enc: &EncodedImage) -> Result<RgbaFrame, SourceError> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation;

    if enc.bytes.is_empty() {
        return Err(SourceError::EmptyBytes);
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(enc.bytes.as_slice()))
        .with_guessed_format()
        .map_err(|e| SourceError::DecodeFailed(e.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| SourceError::DecodeFailed(e.to_string()))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| SourceError::DecodeFailed(e.to_string()))?;
    img.apply_orientation(orientation);
    let rgba = img.into_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    let data = rgba.into_raw();
    Ok(RgbaFrame {
        width,
        height,
        data: Arc::new(data),
    })
}

/// 源类型标记：用于渲染器跳过未变化的重复源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKindHint {
    Frame,
    Encoded,
}

impl PreviewSource {
    pub fn kind_hint(&self) -> SourceKindHint {
        match self {
            Self::Frame(_) => SourceKindHint::Frame,
            Self::Encoded(_) => SourceKindHint::Encoded,
        }
    }
}

/// 测试与示例用：构造纯色 RGBA 帧。
pub fn solid_frame(width: u32, height: u32, rgba: [u8; 4]) -> RgbaFrame {
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width as usize * height as usize {
        data.extend_from_slice(&rgba);
    }
    RgbaFrame {
        width,
        height,
        data: Arc::new(data),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_with_valid_length_decodes_as_is() {
        let f = solid_frame(4, 3, [10, 20, 30, 255]);
        let out = PreviewSource::from_frame(f).decode().unwrap();
        assert_eq!((out.width, out.height), (4, 3));
        assert_eq!(out.data.len(), 48);
    }

    #[test]
    fn frame_with_wrong_length_is_rejected() {
        let f = RgbaFrame {
            width: 2,
            height: 2,
            data: Arc::new(vec![0; 7]),
        };
        let err = PreviewSource::from_frame(f).decode().unwrap_err();
        assert_eq!(
            err,
            SourceError::DataLengthMismatch {
                width: 2,
                height: 2,
                len: 7
            }
        );
    }

    #[test]
    fn empty_dimensions_and_bytes_are_rejected() {
        let f = RgbaFrame::new(0, 5, Vec::new());
        assert_eq!(
            PreviewSource::from_frame(f).decode().unwrap_err(),
            SourceError::EmptyDimensions
        );
        let e = EncodedImage::png(Vec::new());
        assert_eq!(
            PreviewSource::from_encoded(e).decode().unwrap_err(),
            SourceError::EmptyBytes
        );
    }

    #[test]
    fn garbage_bytes_fail_without_panic() {
        let e = EncodedImage::jpeg(vec![1, 2, 3, 4, 5, 6, 7, 8]);
        let err = PreviewSource::from_encoded(e).decode().unwrap_err();
        assert!(matches!(err, SourceError::DecodeFailed(_)));
    }

    #[test]
    fn png_encoded_image_decodes_to_rgba_frame() {
        let img = image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba([x as u8 * 100, y as u8 * 100, 50, 255])
        });
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let e = EncodedImage::png(bytes);
        let f = PreviewSource::from_encoded(e).decode().unwrap();
        assert_eq!((f.width, f.height), (2, 2));
        assert_eq!(f.data.len(), 16);
        assert_eq!(&f.data[0..4], &[0, 0, 50, 255]);
        assert_eq!(&f.data[12..16], &[100, 100, 50, 255]);
    }

    #[test]
    fn empty_jpeg_bytes_report_decode_error_not_link_error() {
        let e = EncodedImage::jpeg(vec![0xff, 0xd8, 0xff, 0xd9]);
        assert!(matches!(
            PreviewSource::from_encoded(e).decode(),
            Err(SourceError::DecodeFailed(_))
        ));
    }

    #[test]
    fn exif_orientation_6_jpeg_decodes_to_upright_rgba_frame() {
        let mut raw_img = image::RgbImage::from_pixel(40, 20, image::Rgb([10, 20, 200]));
        for y in 0..10 {
            for x in 0..10 {
                raw_img.put_pixel(x, y, image::Rgb([240, 10, 10]));
            }
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode(raw_img.as_raw(), 40, 20, image::ExtendedColorType::Rgb8)
            .unwrap();
        let tiff: [u8; 26] = [
            b'I', b'I', 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let seg_len = (2 + 6 + tiff.len()) as u16;
        let mut oriented = Vec::with_capacity(jpeg.len() + 36);
        oriented.extend_from_slice(&jpeg[..2]);
        oriented.extend_from_slice(&[0xFF, 0xE1]);
        oriented.extend_from_slice(&seg_len.to_be_bytes());
        oriented.extend_from_slice(b"Exif\0\0");
        oriented.extend_from_slice(&tiff);
        oriented.extend_from_slice(&jpeg[2..]);

        let frame = decode_encoded(&EncodedImage::jpeg(oriented)).unwrap();
        assert_eq!((frame.width, frame.height), (20, 40));
        // 顺时针 90° 后右上角 (15, 5) 为红色
        let idx = ((5 * 20 + 15) * 4) as usize;
        assert!(frame.data[idx] > 180 && frame.data[idx + 2] < 80);
    }
}
