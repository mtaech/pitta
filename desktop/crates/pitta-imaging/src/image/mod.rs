//! 图片管线与三档缓存（对应 §7 与 §12.5）。
//!
//! 三档图源：
//! 1. thumb: 磁盘缓存的网格缩略图 JPEG（.pt/thumbs/{hash}.jpg）
//! 2. master: 预览母版（长边 2560）
//! 3. full: 1:1 全分辨率原图

pub use crate::lru_cache::BoundedLru;

use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

// 框架无关的编码图片与 RGBA 帧（替代 gpui 的 Image 与 RenderImage）。

/// 编码后的图片字节与 MIME 类型。
///
/// 适配层按 MIME 转成目标框架的图片源（如 nsh 的 data URI 或本地文件路径）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedImage {
    pub mime: String,
    pub bytes: Arc<Vec<u8>>,
}

impl EncodedImage {
    pub fn new(mime: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            mime: mime.into(),
            bytes: Arc::new(bytes),
        }
    }
    pub fn jpeg(bytes: Vec<u8>) -> Self {
        Self::new("image/jpeg", bytes)
    }
    pub fn png(bytes: Vec<u8>) -> Self {
        Self::new("image/png", bytes)
    }
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// 解码或渲染后的 RGBA 像素帧（行优先，每通道 8-bit）。
///
/// 适配层把像素上传为纹理，或编码成 PNG 供目标框架显示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub data: Arc<Vec<u8>>,
}

impl RgbaFrame {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            data: Arc::new(data),
        }
    }
}

/// 源图上归一化 bbox 换算出的像素矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CropPixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 主体裁片默认外扩留白比例（12%）。
pub const SUBJECT_CROP_PADDING_RATIO: f32 = 0.12;

/// 归一化 bbox 换算成源图像素裁片矩形（带上下文留白并钳制到图界）。
/// 公式与 photo-ui 的 model::subject_review::crop_pixel_rect 一致。
fn crop_pixel_rect(
    bbox: BBox,
    img_w: u32,
    img_h: u32,
    padding_ratio: f32,
) -> Option<CropPixelRect> {
    if img_w == 0 || img_h == 0 {
        return None;
    }
    let x1 = bbox.x1.clamp(0.0, 1.0);
    let y1 = bbox.y1.clamp(0.0, 1.0);
    let x2 = bbox.x2.clamp(0.0, 1.0);
    let y2 = bbox.y2.clamp(0.0, 1.0);
    let bw = x2 - x1;
    let bh = y2 - y1;
    if !(bw > 0.0 && bh > 0.0) {
        return None;
    }
    let pad = padding_ratio.clamp(0.0, 0.5);
    let pad_x = bw * pad;
    let pad_y = bh * pad;
    let nx1 = (x1 - pad_x).clamp(0.0, 1.0);
    let ny1 = (y1 - pad_y).clamp(0.0, 1.0);
    let nx2 = (x2 + pad_x).clamp(0.0, 1.0);
    let ny2 = (y2 + pad_y).clamp(0.0, 1.0);
    let x = (nx1 * img_w as f32).floor().clamp(0.0, (img_w - 1) as f32) as u32;
    let y = (ny1 * img_h as f32).floor().clamp(0.0, (img_h - 1) as f32) as u32;
    let x2_px = (nx2 * img_w as f32)
        .ceil()
        .clamp((x + 1) as f32, img_w as f32) as u32;
    let y2_px = (ny2 * img_h as f32)
        .ceil()
        .clamp((y + 1) as f32, img_h as f32) as u32;
    Some(CropPixelRect {
        x,
        y,
        width: (x2_px - x).max(1),
        height: (y2_px - y).max(1),
    })
}

use photo_domain::{
    AdjustParams, BBox, CaptureMeta, CropParams, ImageFormat as DomainFormat, SourceFile,
};
use photo_engine::adjustments::{
    ToneParams, apply_shadow_boost_preview8, apply_shadow_boost_preview16, apply_tone8,
    apply_tone16,
};
use photo_engine::convert::{decode_raw16_master_cancellable, rgb16_to_rgb8};
use photo_engine::crop::{ResampleQuality, apply_crop8, apply_crop16, render_rotated_canvas_bgra};
use photo_engine::histogram::{HistogramData, clipping_mask_rgba, compute_histogram};
use photo_engine::peaking::{FocusPeakingConfig, focus_peaking_mask_png};
use photo_engine::thumbnail::ThumbnailCache;
use photo_engine::thumbnail_scheduler::ThumbReadyIndex;

pub const THUMB_SIZE_GRID: u32 = 440;
pub const MASTER_SIZE: u32 = 2560;
/// 调整预览的像素源长边（ADR 0007 的「显示链路恒 1600px」，2026-09-24 实测后落地）：
/// 2560 链路单帧 69.8ms、其中 JPEG 编码 58.9ms（**84%**）；1600 链路 27.6ms。
/// tone 变换本身 11.3ms(2560) / 4.7ms(1600)——ADR 的性能预算管的是这一段，编码才是瓶颈。
/// 1600 在「适应窗口」下已 ≥ 视口；1:1 与高倍放大由全分辨率链路兜底（render_adjusted_full）。
pub const ADJUST_SOURCE_SIZE: u32 = 1600;

/// 调整预览重编码的 JPEG 质量：母版本身已是 JPEG，二次编码留足质量余量（ADR 0007 §预览）。
const ADJUST_JPEG_QUALITY: u8 = 90;
/// 1:1 全分辨率调整帧的 JPEG 质量：这是"最终看画质"的那一张，比即时预览给得高。
const ADJUST_FULL_JPEG_QUALITY: u8 = 92;

/// 主体裁片渲染产物（自带编码后的像素尺寸，适配层按原比例摆放，避免图片被拉伸或裁切）。
#[derive(Clone)]
pub struct SubjectCrop {
    pub image: Arc<EncodedImage>,
    pub width: u32,
    pub height: u32,
}

/// 裁片缓存键：(路径, 文件大小, 量化 bbox 四元组, 目标长边上限)。
type SubjectCropKey = (String, u64, i32, i32, i32, i32, u32);

/// 校核裁片编码质量：用于人眼分辨羽色细节，留足画质余量。
const SUBJECT_CROP_JPEG_QUALITY: u8 = 88;
/// 校核主裁片默认长边上限（px）。
pub const SUBJECT_CROP_MAX_EDGE: u32 = 420;
/// 聚合裁片墙缩略裁片长边上限（px）。
pub const CLUSTER_CROP_MAX_EDGE: u32 = 180;

/// 统一取消错误文本（与 `photo_engine::thumbnail::ThumbnailError::Cancelled` Display 一致）。
pub const CANCELLED_ERR: &str = "Cancelled";

/// 判断错误字符串是否表示解码/加载任务已被取消（静默丢弃，不弹错误提示）。
pub fn is_cancelled_err(err: &str) -> bool {
    err == CANCELLED_ERR || err == "已取消" || err.contains("Cancelled")
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}

#[derive(Clone)]
pub struct ImageManager {
    thumbnail_cache: Option<ThumbnailCache>,
    ready_thumbs: Option<ThumbReadyIndex>,
    master_cache: Arc<RwLock<HashMap<(String, u64), Arc<EncodedImage>>>>,
    /// 1:1 全分辨率图源缓存（只留 1 张）
    full_cache: Arc<RwLock<HashMap<(String, u64), Arc<EncodedImage>>>>,
    /// 调整预览用的母版 8-bit 像素缓存（键 = 路径 + 文件大小，只留最近 2 张）。
    /// 拖动滑杆时只需"重算色调 + 重编码"，不必重新解码母版——这是实时预览的前提。
    base_cache: Arc<RwLock<HashMap<(String, u64), Arc<image::RgbImage>>>>,
    /// 校核裁片用的 2560 预览母版解码像素缓存（键 = 路径 + 文件大小，只留最近 2 张）：
    /// 单张群鸟照展开聚合墙连续裁多只鸟时，母版只解码一次，绝不重解原图。
    master_rgb_cache: Arc<RwLock<HashMap<(String, u64), Arc<image::RgbImage>>>>,
    /// 主体裁片内存缓存（主裁片与聚合墙缩略裁片共用，上限 64 项）。
    subject_crop_cache: Arc<RwLock<HashMap<SubjectCropKey, SubjectCrop>>>,
    /// 原图（中性）直方图缓存（键 = 路径 + 文件大小，只留最近 8 张）：
    /// 调整时每帧都要拿它当基线对比，但每张图只算一次。
    hist_cache: Arc<RwLock<HashMap<(String, u64), HistogramData>>>,
    /// RAW 调整用的 16-bit 母版（half_size + 16bit；6MP ≈ 36MB，只留最近 1 张）。
    /// 8-bit 母版拉大曝光会条带，16-bit 母版把这段动态范围留住（ADR 0007）。
    base16_cache:
        Arc<RwLock<HashMap<(String, u64), Arc<image::ImageBuffer<image::Rgb<u16>, Vec<u16>>>>>>,
}

/// 从 CaptureMeta 构造引擎侧 SourceFile。
/// 网格、胶片条、预览、缩略图管线共用同一构造口径，避免各处手拼字段漂移。
pub fn source_file_of(meta: &CaptureMeta) -> Option<SourceFile> {
    let path = PathBuf::from(&meta.primary_path);
    let ext = path.extension()?.to_str()?;
    let format = DomainFormat::from_extension(ext)?;
    Some(SourceFile {
        path,
        format,
        file_size: meta.file_size,
    })
}

/// 跨文件夹缩略图定位（统计页的跨文件夹照片列表用）。
///
/// 缩略图缓存**按照片目录隔离**（「目录/.pt/thumbs/{hash}.jpg」），且缓存键含
/// path/size/file_size（见 ThumbnailCache::cache_key）——所以不能拿当前目录的
/// ImageManager 去查别的文件夹。这里按文件夹各建一个只读查询用的实例并缓存复用。
///
/// cache 由调用方持有（一次列表解析内复用，避免逐张重建）；
/// 返回 None = 该照片的缩略图尚未落盘（统计页显示占位）。
fn resolve_thumb_in_folder(
    cache: &mut HashMap<String, ImageManager>,
    folder: &str,
    rel_path: &str,
    file_size: Option<u64>,
) -> Option<PathBuf> {
    let full = std::path::Path::new(folder).join(rel_path);
    let ext = full.extension().and_then(|e| e.to_str())?;
    let format = DomainFormat::from_extension(ext)?;
    let source = SourceFile {
        path: full,
        format,
        file_size,
    };

    // 1. 优先查询集中式缩略图缓存（整个跨文件夹列表共用一个只读索引实例）
    const CENTRAL_KEY: &str = "__central_thumbs__";
    let central = cache.entry(CENTRAL_KEY.to_string()).or_insert_with(|| {
        let cache_dir = photo_config::thumb_cache_dir().ok();
        let mgr = ImageManager::new_lazy(cache_dir);
        if let (Some(tc), Some(ready)) = (mgr.thumbnail_cache(), mgr.ready_index())
            && tc.cache_dir().is_dir()
        {
            ready.hydrate_from_disk(tc);
        }
        mgr
    });
    if let Some(hit) = central.get_cached_thumb_path(&source, THUMB_SIZE_GRID) {
        return Some(hit);
    }

    // 2. 兼容回退：只读查询旧版照片目录 `.pt/thumbs`（或可移动盘 `import-thumbs`），绝不新建目录
    let manager = cache.entry(folder.to_string()).or_insert_with(|| {
        let cache_dir =
            if photo_engine::removable::drive_of_path(std::path::Path::new(folder)).is_some() {
                photo_config::config_dir()
                    .ok()
                    .map(|d| d.join("import-thumbs"))
            } else {
                Some(std::path::Path::new(folder).join(".pt").join("thumbs"))
            };
        let mgr = ImageManager::new_lazy(cache_dir);
        if let (Some(tc), Some(ready)) = (mgr.thumbnail_cache(), mgr.ready_index())
            && tc.cache_dir().is_dir()
        {
            ready.hydrate_from_disk(tc);
        }
        mgr
    });
    manager.get_cached_thumb_path(&source, THUMB_SIZE_GRID)
}

pub fn cached_thumb_path_in_folder(
    cache: &mut HashMap<String, ImageManager>,
    folder: &str,
    rel_path: &str,
) -> Option<PathBuf> {
    let full = std::path::Path::new(folder).join(rel_path);
    // 缓存键含 file_size：必须取真实大小，否则键对不上（同名覆盖时也靠它失效）
    let file_size = std::fs::metadata(&full).ok().map(|m| m.len());
    resolve_thumb_in_folder(cache, folder, rel_path, file_size)
}

/// 跨文件夹缩略图定位（调用方已拿到 `file_size` 时使用，避免重复 `stat()`）。
pub fn cached_thumb_path_in_folder_with_size(
    cache: &mut HashMap<String, ImageManager>,
    folder: &str,
    rel_path: &str,
    file_size: u64,
) -> Option<PathBuf> {
    resolve_thumb_in_folder(cache, folder, rel_path, Some(file_size))
}

fn decode_memory_rgb8_upright(bytes: &[u8]) -> Result<image::RgbImage, String> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation;

    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("母版解码失败: {e}"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("母版解码失败: {e}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img =
        image::DynamicImage::from_decoder(decoder).map_err(|e| format!("母版解码失败: {e}"))?;
    img.apply_orientation(orientation);
    Ok(img.into_rgb8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_engine::thumbnail::ThumbnailCache;

    /// 跨文件夹缩略图定位：按**各照片目录自己的** .pt/thumbs 算键，
    /// 且键含 file_size（对不上就找不到）。
    #[test]
    fn test_cached_thumb_path_in_folder_uses_per_folder_cache_and_size() {
        let root = std::env::temp_dir().join(format!("pt_thumb_resolve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder_a = root.join("A");
        let folder_b = root.join("B");
        std::fs::create_dir_all(folder_a.join(".pt").join("thumbs")).unwrap();
        std::fs::create_dir_all(&folder_b).unwrap();
        std::fs::write(folder_a.join("pic.jpg"), b"fake-jpeg-bytes").unwrap();

        let folder_a_s = folder_a.to_string_lossy().to_string();
        let folder_b_s = folder_b.to_string_lossy().to_string();

        // 按管线的口径自己算一次键，写入「已就绪的缩略图」
        let size = std::fs::metadata(folder_a.join("pic.jpg")).unwrap().len();
        let source = SourceFile {
            path: folder_a.join("pic.jpg"),
            format: DomainFormat::Jpeg,
            file_size: Some(size),
        };
        let cache = ThumbnailCache::new(folder_a.join(".pt").join("thumbs"));
        let key = cache.cache_key(&source, THUMB_SIZE_GRID, "std");
        let thumb = cache.cache_dir().join(&key);
        std::fs::write(&thumb, b"thumb-bytes").unwrap();

        let mut managers: HashMap<String, ImageManager> = HashMap::new();
        assert_eq!(
            cached_thumb_path_in_folder(&mut managers, &folder_a_s, "pic.jpg"),
            Some(thumb.clone())
        );
        // 另一个文件夹（无缓存）→ None，且不会误用 A 的目录，也不会在其下新建 .pt 目录
        assert_eq!(
            cached_thumb_path_in_folder(&mut managers, &folder_b_s, "pic.jpg"),
            None
        );
        assert!(
            !folder_b.join(".pt").exists(),
            "只读跨目录缩略图查询绝不能创建 .pt 目录"
        );
        // 同一文件夹内不存在的文件 → None
        assert_eq!(
            cached_thumb_path_in_folder(&mut managers, &folder_a_s, "missing.jpg"),
            None
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 只读母版字节查询：命中 2560px 母版才返回，绝不误用 440px 网格缩略图；RAW 支持回退 u32::MAX 母版。
    #[test]
    fn test_cached_master_bytes_only_reads_master_never_grid_thumb() {
        let root = std::env::temp_dir().join(format!("pt_master_bytes_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs_dir = root.join(".pt").join("thumbs");
        std::fs::create_dir_all(&thumbs_dir).unwrap();
        let jpg_path = root.join("bird.jpg");
        std::fs::write(&jpg_path, b"raw-jpg-placeholder").unwrap();

        let source = SourceFile {
            path: jpg_path,
            format: DomainFormat::Jpeg,
            file_size: Some(19),
        };
        let cache = ThumbnailCache::new(thumbs_dir.clone());
        let mgr = ImageManager::new(Some(thumbs_dir.clone()));

        // 仅存在 440px 网格缩略图时必须返回 None，绝不拿小图喂识别管线
        let grid_path = cache.expected_path(&source, THUMB_SIZE_GRID, "std");
        std::fs::write(&grid_path, b"small-440-thumb").unwrap();
        assert_eq!(mgr.cached_master_bytes(&source), None);

        // 写入 2560px 预览母版后命中
        let master_path = cache.expected_path(&source, MASTER_SIZE, "std");
        std::fs::write(&master_path, b"master-2560-jpeg").unwrap();
        assert_eq!(
            mgr.cached_master_bytes(&source).as_deref(),
            Some(&b"master-2560-jpeg"[..])
        );

        // RAW：无 2560px 派生时允许回退读取 u32::MAX half_size 母版
        let raw_source = SourceFile {
            path: root.join("bird.rw2"),
            format: DomainFormat::Raw("RW2".to_string()),
            file_size: Some(1024),
        };
        let raw_master_path = cache.expected_path(&raw_source, u32::MAX, "std");
        std::fs::write(&raw_master_path, b"raw-half-master").unwrap();
        assert_eq!(
            mgr.cached_master_bytes(&raw_source).as_deref(),
            Some(&b"raw-half-master"[..])
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 主体裁片必须复用 2560 母版（不碰原图占位字节），按留白裁剪并命中内存缓存。
    #[test]
    fn test_load_subject_crop_uses_cached_master_and_caches_in_memory() {
        let root = std::env::temp_dir().join(format!("pt_subject_crop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs_dir = root.join(".pt").join("thumbs");
        std::fs::create_dir_all(&thumbs_dir).unwrap();

        // 原图路径写非法字节：证明裁片确实走 2560 母版而非重新解码原图
        let jpg_path = root.join("flock.jpg");
        std::fs::write(&jpg_path, b"not-a-real-jpeg").unwrap();
        let file_size = std::fs::metadata(&jpg_path).unwrap().len();
        let source = SourceFile {
            path: jpg_path,
            format: DomainFormat::Jpeg,
            file_size: Some(file_size),
        };

        // 在 .pt/thumbs 放一张合法的 200x100 JPEG 作为 2560 预览母版
        let img = image::RgbImage::from_pixel(200, 100, image::Rgb([80, 120, 160]));
        let mut master_bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut master_bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let cache = ThumbnailCache::new(thumbs_dir.clone());
        let master_path = cache.expected_path(&source, MASTER_SIZE, "std");
        std::fs::write(&master_path, master_bytes.into_inner()).unwrap();

        let mgr = ImageManager::new(Some(thumbs_dir));
        let bbox = BBox {
            x1: 0.25,
            y1: 0.25,
            x2: 0.75,
            y2: 0.75,
        };
        let crop1 = mgr
            .load_subject_crop(&source, bbox, SUBJECT_CROP_MAX_EDGE)
            .expect("应从母版成功裁剪");
        assert!(crop1.width > 0 && crop1.height > 0);
        assert!(crop1.width <= 200 && crop1.height <= 100);

        // 删掉磁盘母版后再次调用必须直接命中内存缓存
        let _ = std::fs::remove_file(&master_path);
        let crop2 = mgr
            .load_subject_crop(&source, bbox, SUBJECT_CROP_MAX_EDGE)
            .expect("二次调用应命中内存裁片缓存");
        assert_eq!((crop1.width, crop1.height), (crop2.width, crop2.height));
        assert!(Arc::ptr_eq(&crop1.image, &crop2.image));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_ensure_master_path_returns_cached_path_and_dimensions() {
        let root = std::env::temp_dir().join(format!("pt_master_path_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs_dir = root.join("import-thumbs");
        std::fs::create_dir_all(&thumbs_dir).unwrap();

        let src_path = root.join("sample.jpg");
        let img = image::RgbImage::from_pixel(320, 200, image::Rgb([40, 90, 140]));
        img.save(&src_path).unwrap();
        let size = std::fs::metadata(&src_path).unwrap().len();
        let source = SourceFile {
            path: src_path,
            format: DomainFormat::Jpeg,
            file_size: Some(size),
        };

        let mgr = ImageManager::new(Some(thumbs_dir.clone()));
        assert_eq!(mgr.thumbnail_cache_dir(), Some(thumbs_dir.as_path()));
        let (path1, dims1) = mgr.ensure_master_path(&source, None).unwrap();
        assert!(path1.is_file());
        assert_eq!(dims1, (320, 200));

        // 命中已落盘母版：二次调用直接返回相同路径与尺寸
        let (path2, dims2) = mgr.ensure_master_path(&source, None).unwrap();
        assert_eq!(path1, path2);
        assert_eq!(dims2, (320, 200));

        // 已取消令牌立即中止返回错误
        let cancelled = Arc::new(AtomicBool::new(true));
        let err = mgr
            .ensure_master_path(&source, Some(cancelled))
            .expect_err("cancelled ensure_master_path should fail");
        assert!(is_cancelled_err(&err), "unexpected err: {err}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_is_cancelled_err_variants() {
        assert!(is_cancelled_err(CANCELLED_ERR));
        assert!(is_cancelled_err("已取消"));
        assert!(is_cancelled_err("RAW extraction error: Cancelled"));
        assert!(!is_cancelled_err("IO error: file not found"));
    }

    #[test]
    fn test_master_full_and_preview_frame_honor_cancel_token() {
        let root = std::env::temp_dir().join(format!("pt_cancel_decode_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs_dir = root.join("thumbs");
        std::fs::create_dir_all(&thumbs_dir).unwrap();

        let src_path = root.join("sample.jpg");
        let img = image::RgbImage::from_pixel(160, 120, image::Rgb([80, 120, 160]));
        img.save(&src_path).unwrap();
        let size = std::fs::metadata(&src_path).unwrap().len();
        let source = SourceFile {
            path: src_path,
            format: DomainFormat::Jpeg,
            file_size: Some(size),
        };

        let mgr = ImageManager::new(Some(thumbs_dir));
        let cancelled = Arc::new(AtomicBool::new(true));
        let active = Arc::new(AtomicBool::new(false));

        // 1. load_master_image: 已取消立即返回取消错误，未取消正常加载
        let err = mgr
            .load_master_image(&source, Some(cancelled.clone()))
            .err()
            .expect("cancelled load_master_image should fail");
        assert!(is_cancelled_err(&err), "unexpected err: {err}");
        assert!(mgr.load_master_image(&source, Some(active.clone())).is_ok());

        // 2. load_full_image: 已取消立即返回取消错误；未取消会继续进入 RAW 解码路径（非取消错误）
        let err = mgr
            .load_full_image(&source, Some(cancelled.clone()))
            .err()
            .expect("cancelled load_full_image should fail");
        assert!(is_cancelled_err(&err), "unexpected err: {err}");
        let non_raw_err = mgr
            .load_full_image(&source, Some(active.clone()))
            .err()
            .expect("JPEG source is not a RAW file for decode_raw_full");
        assert!(
            !is_cancelled_err(&non_raw_err),
            "active token should not be cancelled: {non_raw_err}"
        );

        // 3. build_preview_frame: 中性与非中性参数均响应取消令牌
        let neutral = AdjustParams::default();
        let err = mgr
            .build_preview_frame(&source, &neutral, false, Some(cancelled.clone()))
            .err()
            .expect("cancelled neutral build_preview_frame should fail");
        assert!(is_cancelled_err(&err), "unexpected err: {err}");
        assert!(
            mgr.build_preview_frame(&source, &neutral, false, Some(active.clone()))
                .is_ok()
        );

        let toned = AdjustParams {
            exposure: 0.5,
            ..AdjustParams::default()
        };
        let err = mgr
            .build_preview_frame(&source, &toned, false, Some(cancelled.clone()))
            .err()
            .expect("cancelled toned build_preview_frame should fail");
        assert!(is_cancelled_err(&err), "unexpected err: {err}");
        assert!(
            mgr.build_preview_frame(&source, &toned, false, Some(active))
                .is_ok()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_ensure_raw16_master_honors_cancel_token() {
        let mgr = ImageManager::new(None);
        let fake_raw = SourceFile {
            path: PathBuf::from("/nonexistent/sample.RW2"),
            format: DomainFormat::from_extension("RW2").unwrap(),
            file_size: Some(1024),
        };
        let cancelled = Arc::new(AtomicBool::new(true));
        let err = mgr
            .ensure_raw16_master(&fake_raw, Some(cancelled))
            .expect_err("cancelled ensure_raw16_master should fail before decode");
        assert!(is_cancelled_err(&err), "unexpected err: {err}");
        assert!(!mgr.has_raw16_master(&fake_raw));
    }

    #[test]
    fn test_build_preview_frame_with_shadow_boost_and_focus_peaking() {
        let root =
            std::env::temp_dir().join(format!("pt_preview_shadow_peaking_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let thumbs_dir = root.join("thumbs");
        std::fs::create_dir_all(&thumbs_dir).unwrap();

        // 构造一张左半暗部平坦、右半暗部带高对比细纹理的测试图（模拟逆光暗羽鸟）
        let mut img = image::RgbImage::from_pixel(128, 96, image::Rgb([24, 24, 24]));
        for y in 16..80 {
            for x in 68..120 {
                let v = if (x + y) % 2 == 0 { 16 } else { 180 };
                img.put_pixel(x, y, image::Rgb([v, v, v]));
            }
        }
        let src_path = root.join("backlit.png");
        img.save(&src_path).unwrap();
        let size = std::fs::metadata(&src_path).unwrap().len();
        let source = SourceFile {
            path: src_path,
            format: DomainFormat::Png,
            file_size: Some(size),
        };

        let mgr = ImageManager::new(Some(thumbs_dir));
        let params = AdjustParams::default();

        // 1. 仅开启对焦峰值（Details 模式）+ 无暗部提亮
        let peaking_opts = PreviewRenderOptions {
            want_clip_mask: false,
            shadow_boost: false,
            peaking: FocusPeakingConfig {
                mode: photo_engine::peaking::FocusPeakingMode::Details,
                color: photo_engine::peaking::FocusPeakingColor::Green,
                sensitivity: 0.5,
            },
        };
        let frame_peak = mgr
            .build_preview_frame_with_options(&source, &params, peaking_opts, None)
            .expect("peaking frame");
        assert!(frame_peak.peaking_mask.is_some());
        assert!(params.is_neutral());

        // 2. 开启暗部提亮（仅预览）+ 关闭对焦峰值
        let boost_opts = PreviewRenderOptions {
            want_clip_mask: false,
            shadow_boost: true,
            peaking: FocusPeakingConfig::default(),
        };
        let frame_boost = mgr
            .build_preview_frame_with_options(&source, &params, boost_opts, None)
            .expect("shadow boost frame");
        assert!(frame_boost.peaking_mask.is_none());
        // 原图基线直方图保持未提亮，显示直方图暗部已显著右移（均值更高）
        let weighted_mean = |bins: &[u32; 256]| -> f64 {
            let mut sum = 0.0_f64;
            let mut total = 0.0_f64;
            for (i, &c) in bins.iter().enumerate() {
                sum += i as f64 * c as f64;
                total += c as f64;
            }
            if total > 0.0 { sum / total } else { 0.0 }
        };
        let base_mean = weighted_mean(&frame_boost.base_histogram.luma);
        let boosted_mean = weighted_mean(&frame_boost.histogram.luma);
        assert!(
            boosted_mean > base_mean + 15.0,
            "暗部提亮应显著抬升显示亮度均值：base={base_mean:.1}, boosted={boosted_mean:.1}"
        );
        // 参数结构体本身绝未被改动
        assert_eq!(params, AdjustParams::default());

        let _ = std::fs::remove_dir_all(&root);
    }
}

impl ImageManager {
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let ready_thumbs = cache_dir.clone().map(ThumbReadyIndex::new);
        let thumbnail_cache = cache_dir.map(ThumbnailCache::new);
        Self::with_parts(thumbnail_cache, ready_thumbs)
    }

    /// 惰性构造：不提前调用 `create_dir_all`，适合只读查询与可移动介质零写卡路径。
    pub fn new_lazy(cache_dir: Option<PathBuf>) -> Self {
        let ready_thumbs = cache_dir.clone().map(ThumbReadyIndex::new);
        let thumbnail_cache = cache_dir.map(ThumbnailCache::lazy);
        Self::with_parts(thumbnail_cache, ready_thumbs)
    }

    fn with_parts(
        thumbnail_cache: Option<ThumbnailCache>,
        ready_thumbs: Option<ThumbReadyIndex>,
    ) -> Self {
        Self {
            thumbnail_cache,
            ready_thumbs,
            master_cache: Arc::new(RwLock::new(HashMap::new())),
            full_cache: Arc::new(RwLock::new(HashMap::new())),
            base_cache: Arc::new(RwLock::new(HashMap::new())),
            master_rgb_cache: Arc::new(RwLock::new(HashMap::new())),
            subject_crop_cache: Arc::new(RwLock::new(HashMap::new())),
            hist_cache: Arc::new(RwLock::new(HashMap::new())),
            base16_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn set_cache_dir(&mut self, cache_dir: Option<PathBuf>) {
        let same_dir = match (&self.thumbnail_cache, &cache_dir) {
            (Some(existing), Some(new_dir)) => existing.cache_dir() == new_dir.as_path(),
            (None, None) => true,
            _ => false,
        };
        // 同目录重扫保留 ready_thumbs 与内存母版缓存，避免网格闪烁与重复解码
        if same_dir {
            return;
        }
        self.ready_thumbs = cache_dir.clone().map(ThumbReadyIndex::new);
        self.thumbnail_cache = cache_dir.map(ThumbnailCache::new);
        self.master_cache.write().clear();
        self.full_cache.write().clear();
        self.base_cache.write().clear();
        self.master_rgb_cache.write().clear();
        self.subject_crop_cache.write().clear();
        self.hist_cache.write().clear();
        self.base16_cache.write().clear();
    }

    pub fn thumbnail_cache(&self) -> Option<&ThumbnailCache> {
        self.thumbnail_cache.as_ref()
    }

    pub fn thumbnail_cache_dir(&self) -> Option<&std::path::Path> {
        self.thumbnail_cache.as_ref().map(|c| c.cache_dir())
    }

    pub fn ready_index(&self) -> Option<ThumbReadyIndex> {
        self.ready_thumbs.clone()
    }

    /// 纯内存查询网格缩略图是否已就绪（保证 0 次系统调用，供渲染热路径使用）。
    pub fn ready_thumb_for_meta(&self, meta: &CaptureMeta) -> Option<PathBuf> {
        let cache = self.thumbnail_cache.as_ref()?;
        let ready = self.ready_thumbs.as_ref()?;
        let source = source_file_of(meta)?;
        let key = cache.cache_key(&source, THUMB_SIZE_GRID, "std");
        ready.get_ready(&key).map(|entry| entry.path)
    }

    /// 查询缩略图是否已就绪：优先命中内存就绪索引（0 次系统调用）；
    /// 索引尚未水合时（如独立基准或测试实例）回退一次磁盘探测并回写索引。
    pub fn get_cached_thumb_path(&self, source: &SourceFile, size: u32) -> Option<PathBuf> {
        let cache = self.thumbnail_cache.as_ref()?;
        let key = cache.cache_key(source, size, "std");
        if let Some(ready) = &self.ready_thumbs {
            if let Some(entry) = ready.get_ready(&key) {
                return Some(entry.path);
            }
            if ready.is_indexed() {
                return None;
            }
            let path = cache.path_for_key(&key);
            if path.exists() {
                ready.mark_ready(key, path.clone(), None);
                return Some(path);
            }
            return None;
        }
        let path = cache.path_for_key(&key);
        if path.exists() { Some(path) } else { None }
    }

    /// 只读查询已落盘的预览母版 JPEG 字节（长边 2560px；RAW 未命中时回退 `u32::MAX` half_size 母版）。
    ///
    /// 供物种识别管线快路径复用已缓存母版：未命中返回 `None`（不触发生成、不修改缓存），
    /// 绝不回退到 440px 网格缩略图（小图会严重损伤小目标检测与分类精度）。
    pub fn cached_master_bytes(&self, source: &SourceFile) -> Option<Vec<u8>> {
        let cache = self.thumbnail_cache.as_ref()?;
        let master_path = cache.expected_path(source, MASTER_SIZE, "std");
        if let Ok(bytes) = std::fs::read(&master_path)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
        if matches!(source.format, DomainFormat::Raw(_)) {
            let raw_master_path = cache.expected_path(source, u32::MAX, "std");
            if let Ok(bytes) = std::fs::read(&raw_master_path)
                && !bytes.is_empty()
            {
                return Some(bytes);
            }
        }
        None
    }

    /// 确保缩略图生成并返回其文件路径
    pub fn ensure_thumb(
        &self,
        source: &SourceFile,
        size: u32,
        cancel: Option<&AtomicBool>,
    ) -> Result<PathBuf, String> {
        let cache = self
            .thumbnail_cache
            .as_ref()
            .ok_or_else(|| "缩略图缓存未初始化".to_string())?;

        let key = cache.cache_key(source, size, "std");
        if let Some(ready) = &self.ready_thumbs
            && let Some(entry) = ready.get_ready(&key)
        {
            return Ok(entry.path);
        }

        let path = cache.path_for_key(&key);
        if path.exists() {
            if let Some(ready) = &self.ready_thumbs {
                ready.mark_ready(key, path.clone(), None);
            }
            return Ok(path);
        }

        cache
            .get_or_generate_fast_thumb(source, size, cancel)
            .map_err(|e| e.to_string())?;

        if let Some(ready) = &self.ready_thumbs {
            ready.mark_ready(key, path.clone(), None);
        }
        Ok(path)
    }

    /// 确保预览母版（长边 2560）已落盘并返回 `(磁盘路径, (width, height))`。
    ///
    /// 供导入单张预览直接交给有界 `LruImageCache` 按 `PathBuf` 加载与淘汰：
    /// 相比返回 `Arc<EncodedImage>`（GPUI `ImageSource::Image` 会绕过 `ImageCache` 落入无界全局资产表），
    /// 走磁盘路径 + 独立 `preview_cache` 可在切图与关窗时通过 `cx.drop_image` 彻底释放 GPU 纹理。
    pub fn ensure_master_path(
        &self,
        source: &SourceFile,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(PathBuf, (u32, u32)), String> {
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let cache = self
            .thumbnail_cache
            .as_ref()
            .ok_or_else(|| "缓存未初始化".to_string())?;
        let master_path = cache.expected_path(source, MASTER_SIZE, "std");
        if master_path.is_file() {
            if let Some(dims) = photo_engine::thumbnail::read_jpeg_dimensions(&master_path) {
                return Ok((master_path, dims));
            }
        }
        let bytes = cache
            .get_or_generate_cancellable(source, MASTER_SIZE, cancel.clone())
            .map_err(|e| e.to_string())?;
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let dims = photo_engine::thumbnail::jpeg_dimensions(&bytes)
            .or_else(|| photo_engine::thumbnail::read_jpeg_dimensions(&master_path))
            .unwrap_or((MASTER_SIZE, MASTER_SIZE));
        Ok((master_path, dims))
    }

    /// 加载预览母版（长边 2560），带内存缓存。
    ///
    /// **所有格式都走 ThumbnailCache**，绝不把原图字节交给渲染层——
    /// 实测一张 7232×5424（39MP）原图 RGBA 展开 **157MB**，而 2560 母版只要 19MB；
    /// 而且渲染层（image crate）根本不认 RW2。常规图在这里解码 + 缩放到 2560 后落盘复用。
    pub fn load_master_image(
        &self,
        source: &SourceFile,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Arc<EncodedImage>, String> {
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let file_size = std::fs::metadata(&source.path)
            .map(|m| m.len())
            .unwrap_or(0);
        let cache_key = (source.path.to_string_lossy().to_string(), file_size);

        if let Some(img) = self.master_cache.read().get(&cache_key).cloned() {
            return Ok(img);
        }

        let cache = self
            .thumbnail_cache
            .as_ref()
            .ok_or_else(|| "缓存未初始化".to_string())?;
        let started = std::time::Instant::now();
        let bytes = cache
            .get_or_generate_cancellable(source, MASTER_SIZE, cancel.clone())
            .map_err(|e| e.to_string())?;
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let master_bytes = bytes.len();

        let img = Arc::new(EncodedImage::jpeg(bytes));
        {
            let mut map = self.master_cache.write();
            // 简单上界：每张母版解码后约 19MB，8 张 ≈150MB。
            // 超了整体清空（粗暴但够用）——磁盘上已有 2560 母版，重载只是一次读盘。
            if map.len() >= 8 {
                map.clear();
            }
            map.insert(cache_key, img.clone());
        }
        tracing::debug!(
            "预览母版就绪 {} ({:?}, 母版 {} KB)",
            source.path.display(),
            started.elapsed(),
            master_bytes / 1024
        );
        Ok(img)
    }

    /// 加载 1:1 全分辨率图源（RAW 专用：AHD 全尺寸解码，落盘在 `full` 缓存变体）。
    ///
    /// 只在**显示尺寸超过母版可用像素**（含 1:1）时调用——母版长边只有 [`MASTER_SIZE`]，
    /// 继续放大等于放大母版，糊；这里换成真原图。代价是渲染层全尺寸 RGBA
    /// （44MP ≈ 177MB），所以内存缓存只留最后一张，切换后由新图替换。
    pub fn load_full_image(
        &self,
        source: &SourceFile,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Arc<EncodedImage>, String> {
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let file_size = std::fs::metadata(&source.path)
            .map(|m| m.len())
            .unwrap_or(0);
        let cache_key = (source.path.to_string_lossy().to_string(), file_size);

        if let Some(img) = self.full_cache.read().get(&cache_key).cloned() {
            return Ok(img);
        }

        let cache = self
            .thumbnail_cache
            .as_ref()
            .ok_or_else(|| "缓存未初始化".to_string())?;
        let started = std::time::Instant::now();
        let bytes = cache
            .get_or_generate_full_cancellable(source, cancel.clone())
            .map_err(|e| e.to_string())?;
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let full_bytes = bytes.len();

        let img = Arc::new(EncodedImage::jpeg(bytes));
        {
            let mut map = self.full_cache.write();
            // 全尺寸 RGBA 太大：只留最后一张
            map.clear();
            map.insert(cache_key, img.clone());
        }
        tracing::debug!(
            "1:1 全分辨率就绪 {} ({:?}, {} KB)",
            source.path.display(),
            started.elapsed(),
            full_bytes / 1024
        );
        Ok(img)
    }

    /// 烘焙一次预览帧（ADR 0007 + §7.4）：显示图 + 直方图（含原图基线）+ 可选剪切掩码。
    ///
    /// - 参数中性 → 显示图短路为未调整母版（零回归），直方图 = 原图基线
    /// - 有参数 → 母版像素 → apply_tone8 → JPEG 字节；直方图与掩码都算在**烘焙后的像素**上，
    ///   这样「+1 EV 之后高光溢出变多」才看得见（算原文件会出现拉了但红区没变的错觉）
    /// - 像素源是**已裁到 2560 的母版**（8-bit 语义，RAW/JPEG 同口径）：拖动滑杆只重算色调
    ///   + 重编码，不重新解码原图（RAW half_size 16-bit 解码 ≤2s，做不了实时交互）
    /// - 主线程零像素工作：调用方负责放进后台 executor
    pub fn build_preview_frame(
        &self,
        source: &SourceFile,
        params: &AdjustParams,
        want_clip_mask: bool,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<PreviewFrame, String> {
        self.build_preview_frame_with_options(
            source,
            params,
            PreviewRenderOptions {
                want_clip_mask,
                ..Default::default()
            },
            cancel,
        )
    }

    /// 烘焙一次预览帧（含预览专用暗部提亮与对焦峰值叠加）。
    ///
    /// - `opts.shadow_boost` 仅在预览渲染输出上施加暗部提亮曲线，绝不修改持久化 `AdjustParams`。
    /// - `opts.peaking` 在最终裁切/旋转后的显示像素上生成透明 PNG 峰值叠加层，天然与缩放/平移/裁切/旋转对齐。
    pub fn build_preview_frame_with_options(
        &self,
        source: &SourceFile,
        params: &AdjustParams,
        opts: PreviewRenderOptions,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<PreviewFrame, String> {
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let base = self.master_rgb8(source, cancel.clone())?;
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let base_histogram = self.base_histogram(source, &base);

        if params.is_neutral() && !opts.shadow_boost {
            let image = self.load_master_image(source, cancel.clone())?;
            if is_cancelled(cancel.as_deref()) {
                return Err(CANCELLED_ERR.to_string());
            }
            let clip_mask = if opts.want_clip_mask {
                Some(clip_mask_image(&base)?)
            } else {
                None
            };
            let peaking_mask = if opts.peaking.mode.is_active() {
                Some(peaking_mask_image(&base, opts.peaking)?)
            } else {
                None
            };
            return Ok(PreviewFrame {
                image,
                histogram: base_histogram.clone(),
                base_histogram,
                clip_mask,
                peaking_mask,
                used_raw16: false,
            });
        }

        let tone = ToneParams::from(params);
        let crop = params.crop.sanitized();
        let skip_tone = params.is_tone_neutral();
        let has_crop = !crop.is_identity();
        // RAW：优先用 16-bit 母版（8-bit 母版拉大曝光/暗部提亮会条带）。16-bit 母版首次就绪是秒级
        // half_size 解码，**不卡首帧**——先用 8-bit 出一帧，同时告诉调用方后台补一次升级，
        // 升级完成后重出同一帧（那时才走 16-bit）。
        let is_raw = matches!(source.format, DomainFormat::Raw(_));
        let (toned, used_raw16) = if is_raw {
            match self.cached_rgb16(source) {
                Some(base16) => {
                    let cropped16 =
                        has_crop.then(|| apply_crop16(&base16, &crop, ResampleQuality::Bilinear));
                    let toned16 = match (cropped16, skip_tone) {
                        (Some(c), true) => c,
                        (Some(c), false) => apply_tone16(&c, &tone),
                        (None, false) => apply_tone16(&base16, &tone),
                        (None, true) => (*base16).clone(),
                    };
                    let display16 = if opts.shadow_boost {
                        apply_shadow_boost_preview16(&toned16)
                    } else {
                        toned16
                    };
                    (rgb16_to_rgb8(&display16), true)
                }
                None => {
                    let cropped8 =
                        has_crop.then(|| apply_crop8(&base, &crop, ResampleQuality::Bilinear));
                    let toned8 = match (cropped8, skip_tone) {
                        (Some(c), true) => c,
                        (Some(c), false) => apply_tone8(&c, &tone),
                        (None, false) => apply_tone8(&base, &tone),
                        (None, true) => (*base).clone(),
                    };
                    let display8 = if opts.shadow_boost {
                        apply_shadow_boost_preview8(&toned8)
                    } else {
                        toned8
                    };
                    (display8, false)
                }
            }
        } else {
            let cropped8 = has_crop.then(|| apply_crop8(&base, &crop, ResampleQuality::Bilinear));
            let toned8 = match (cropped8, skip_tone) {
                (Some(c), true) => c,
                (Some(c), false) => apply_tone8(&c, &tone),
                (None, false) => apply_tone8(&base, &tone),
                (None, true) => (*base).clone(),
            };
            let display8 = if opts.shadow_boost {
                apply_shadow_boost_preview8(&toned8)
            } else {
                toned8
            };
            (display8, false)
        };
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let histogram = compute_histogram(&toned);
        let clip_mask = if opts.want_clip_mask {
            Some(clip_mask_image(&toned)?)
        } else {
            None
        };
        let peaking_mask = if opts.peaking.mode.is_active() {
            Some(peaking_mask_image(&toned, opts.peaking)?)
        } else {
            None
        };
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, ADJUST_JPEG_QUALITY);
        encoder
            .encode(
                toned.as_raw(),
                toned.width(),
                toned.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| format!("调整预览编码失败: {e}"))?;
        Ok(PreviewFrame {
            image: Arc::new(EncodedImage::jpeg(buf.into_inner())),
            histogram,
            base_histogram,
            clip_mask,
            peaking_mask,
            used_raw16,
        })
    }

    /// 16-bit 母版是否已就绪（只认缓存命中：解码是秒级操作，不在渲染路径上顺手做）。
    pub fn has_raw16_master(&self, source: &SourceFile) -> bool {
        self.base16_cache.read().contains_key(&cache_key_of(source))
    }

    fn cached_rgb16(
        &self,
        source: &SourceFile,
    ) -> Option<Arc<image::ImageBuffer<image::Rgb<u16>, Vec<u16>>>> {
        self.base16_cache.read().get(&cache_key_of(source)).cloned()
    }

    /// 解码并缓存 RAW 的 16-bit 预览母版（half_size + 16bit + 自动亮度 + sRGB + 相机白平衡）。
    ///
    /// 非 RAW 直接返回 Ok（JPEG 直出没有更高位宽可用）；同一张重复调用命中缓存。
    /// 内存：6MP×3×2B ≈ 36MB/张，**只留焦点图一张**（ADR 0007 的内存预算 ≤40MB）。
    pub fn ensure_raw16_master(
        &self,
        source: &SourceFile,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(), String> {
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        if !matches!(source.format, DomainFormat::Raw(_)) {
            return Ok(());
        }
        let key = cache_key_of(source);
        if self.base16_cache.read().contains_key(&key) {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let img = decode_raw16_master_cancellable(source, MASTER_SIZE, cancel.clone())
            .map_err(|e| e.to_string())?;
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let (w, h) = img.dimensions();
        {
            let mut map = self.base16_cache.write();
            map.clear();
            map.insert(key, Arc::new(img));
        }
        tracing::debug!(
            "RAW 16-bit 调整母版就绪 {} ({:?}, {w}×{h})",
            source.path.display(),
            started.elapsed()
        );
        Ok(())
    }

    /// 全分辨率调整帧（1:1 / 高倍放大用）：全尺寸解码 → tone → JPEG，交给渲染层。
    ///
    /// RAW 是 3-5s 的全尺寸 AHD 解码 + 编码，**只能异步**（ADR 0007：滑杆停手后才跑）；
    /// 调用方负责放进后台 executor 并在停手后触发。
    pub fn render_adjusted_full(
        &self,
        source: &SourceFile,
        params: &AdjustParams,
    ) -> Result<Arc<EncodedImage>, String> {
        self.render_preview_full(source, params, false)
    }

    /// 全分辨率预览帧（支持预览专用暗部提亮，绝不改写持久化调整参数）。
    pub fn render_preview_full(
        &self,
        source: &SourceFile,
        params: &AdjustParams,
        shadow_boost: bool,
    ) -> Result<Arc<EncodedImage>, String> {
        let bytes = photo_engine::convert::render_preview_full(
            source,
            params,
            shadow_boost,
            ADJUST_FULL_JPEG_QUALITY,
        )
        .map_err(|e| e.to_string())?;
        Ok(Arc::new(EncodedImage::jpeg(bytes)))
    }

    /// 原图（中性）直方图，按图片缓存——调整时每帧都要拿它当基线，
    /// 但**每张图只算一次**（2560 母版一次遍历，不在滑杆拖动链路上重复付）。
    fn base_histogram(&self, source: &SourceFile, base: &image::RgbImage) -> HistogramData {
        let key = cache_key_of(source);
        if let Some(h) = self.hist_cache.read().get(&key).cloned() {
            return h;
        }
        let h = compute_histogram(base);
        let mut map = self.hist_cache.write();
        if map.len() >= 8 {
            map.clear();
        }
        map.insert(key, h.clone());
        h
    }

    /// 取母版的 8-bit RGB 像素（带内存缓存）：同一张图连续拖滑杆只解码一次母版。
    fn master_rgb8(
        &self,
        source: &SourceFile,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Arc<image::RgbImage>, String> {
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let file_size = std::fs::metadata(&source.path)
            .map(|m| m.len())
            .unwrap_or(0);
        let cache_key = (source.path.to_string_lossy().to_string(), file_size);

        if let Some(img) = self.base_cache.read().get(&cache_key).cloned() {
            return Ok(img);
        }

        let cache = self
            .thumbnail_cache
            .as_ref()
            .ok_or_else(|| "缓存未初始化".to_string())?;
        // 调整链路的像素源按 ADJUST_SOURCE_SIZE（1600）取，而不是预览母版的 2560：
        // 实测 2560 单帧 69.8ms / 1600 单帧 27.6ms，而 tone 本身只占 11ms——省的是编码。
        let bytes = cache
            .get_or_generate_cancellable(source, ADJUST_SOURCE_SIZE, cancel.clone())
            .map_err(|e| e.to_string())?;
        if is_cancelled(cancel.as_deref()) {
            return Err(CANCELLED_ERR.to_string());
        }
        let decoded = decode_memory_rgb8_upright(&bytes)?;
        let img = Arc::new(decoded);
        {
            let mut map = self.base_cache.write();
            // 2560 母版 RGB 约 13MB/张；两张足够覆盖"上一张来回切"。
            if map.len() >= 2 {
                map.clear();
            }
            map.insert(cache_key, img.clone());
        }
        Ok(img)
    }

    /// 校核主体裁片（§6.3、§6.5）：复用 2560 预览母版裁剪并内存缓存，不重新解码原图。
    ///
    /// - 命中内存裁片缓存时 0 磁盘 IO、0 解码；
    /// - 未命中时优先走 `cached_master_bytes`（2560px 母版，RAW 回退 `u32::MAX`），
    ///   若尚未生成则由 `ThumbnailCache::get_or_generate(MASTER_SIZE)` 生成母版后裁剪；
    /// - 同张照片连裁多只（聚合墙）复用 `master_rgb_cache`，母版只解码一次。
    pub fn load_subject_crop(
        &self,
        source: &SourceFile,
        bbox: BBox,
        max_edge: u32,
    ) -> Result<SubjectCrop, String> {
        let (path_str, file_size) = cache_key_of(source);
        let crop_key: SubjectCropKey = (
            path_str.clone(),
            file_size,
            (bbox.x1 * 10_000.0).round() as i32,
            (bbox.y1 * 10_000.0).round() as i32,
            (bbox.x2 * 10_000.0).round() as i32,
            (bbox.y2 * 10_000.0).round() as i32,
            max_edge,
        );
        if let Some(cached) = self.subject_crop_cache.read().get(&crop_key).cloned() {
            return Ok(cached);
        }

        let master = self.master_rgb8_for_crop(source, (path_str, file_size))?;
        let rect = crop_pixel_rect(
            bbox,
            master.width(),
            master.height(),
            SUBJECT_CROP_PADDING_RATIO,
        )
        .ok_or_else(|| "主体框尺寸无效，无法裁剪".to_string())?;

        let mut cropped =
            image::imageops::crop_imm(master.as_ref(), rect.x, rect.y, rect.width, rect.height)
                .to_image();
        let long_edge = cropped.width().max(cropped.height());
        if max_edge > 0 && long_edge > max_edge {
            let scale = max_edge as f32 / long_edge as f32;
            let new_w = ((cropped.width() as f32 * scale).round() as u32).max(1);
            let new_h = ((cropped.height() as f32 * scale).round() as u32).max(1);
            cropped = image::imageops::resize(
                &cropped,
                new_w,
                new_h,
                image::imageops::FilterType::Triangle,
            );
        }

        let (cw, ch) = cropped.dimensions();
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, SUBJECT_CROP_JPEG_QUALITY);
        encoder
            .encode(cropped.as_raw(), cw, ch, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("主体裁片编码失败: {e}"))?;

        let crop = SubjectCrop {
            image: Arc::new(EncodedImage::jpeg(buf.into_inner())),
            width: cw,
            height: ch,
        };
        {
            let mut map = self.subject_crop_cache.write();
            if map.len() >= 64 {
                map.clear();
            }
            map.insert(crop_key, crop.clone());
        }
        Ok(crop)
    }

    /// 取 2560 预览母版解码像素（供校核裁片复用，同张图只解一次）。
    fn master_rgb8_for_crop(
        &self,
        source: &SourceFile,
        cache_key: (String, u64),
    ) -> Result<Arc<image::RgbImage>, String> {
        if let Some(img) = self.master_rgb_cache.read().get(&cache_key).cloned() {
            return Ok(img);
        }
        let bytes = if let Some(cached) = self.cached_master_bytes(source) {
            cached
        } else if let Some(cache) = self.thumbnail_cache.as_ref() {
            cache
                .get_or_generate(source, MASTER_SIZE, None)
                .map_err(|e| e.to_string())?
        } else if !matches!(source.format, DomainFormat::Raw(_)) {
            std::fs::read(&source.path).map_err(|e| format!("读取图片失败: {e}"))?
        } else {
            return Err("缩略图缓存未初始化，无法读取 RAW 母版".to_string());
        };
        let decoded = decode_memory_rgb8_upright(&bytes)?;
        let img = Arc::new(decoded);
        {
            let mut map = self.master_rgb_cache.write();
            if map.len() >= 2 {
                map.clear();
            }
            map.insert(cache_key, img.clone());
        }
        Ok(img)
    }

    /// 裁切编辑态专用：渲染「离散朝向 + 自由角度旋转 + 当前色调」后的完整外接 RGBA 帧，
    /// 零 JPEG 编解码开销，原图外像素透明，供裁切交互阶段实时预览。
    pub fn build_crop_canvas_frame(
        &self,
        source: &SourceFile,
        params: &AdjustParams,
        max_edge: u32,
    ) -> Result<RgbaFrame, String> {
        let crop = params.crop.sanitized();
        let (w, h, bgra) = if !params.is_tone_neutral() {
            let tone = ToneParams::from(params);
            let toned = if matches!(source.format, DomainFormat::Raw(_))
                && let Some(base16) = self.cached_rgb16(source)
            {
                rgb16_to_rgb8(&apply_tone16(&base16, &tone))
            } else {
                let base = self.master_rgb8(source, None)?;
                apply_tone8(&base, &tone)
            };
            render_rotated_canvas_bgra(
                &toned,
                crop.quarter_turns,
                crop.flip_h,
                crop.flip_v,
                crop.angle,
                max_edge,
            )
        } else {
            let base = self.master_rgb8(source, None)?;
            render_rotated_canvas_bgra(
                &base,
                crop.quarter_turns,
                crop.flip_h,
                crop.flip_v,
                crop.angle,
                max_edge,
            )
        };
        let rgba = image::RgbaImage::from_raw(w, h, bgra)
            .ok_or_else(|| "构造裁切画布缓冲失败".to_string())?;
        Ok(RgbaFrame::new(w, h, rgba.into_raw()))
    }

    /// 生成并缓存带裁切效果的网格/胶片条缩略图（440px 内，JPEG 82 原子落盘）。
    ///
    /// 缓存键带 `crop_{hash:016x}` 变体，与原 `"std"` 缩略图完全隔离：
    /// 撤销/重置裁切时秒切回原图缓存，零重算。
    pub fn ensure_cropped_thumb(
        &self,
        source: &SourceFile,
        crop: &CropParams,
        cancel: Option<&AtomicBool>,
    ) -> Result<(PathBuf, (u32, u32)), String> {
        let s = crop.sanitized();
        if s.is_identity() {
            let path = self.ensure_thumb(source, THUMB_SIZE_GRID, cancel)?;
            let dims = photo_engine::thumbnail::read_jpeg_dimensions(&path)
                .unwrap_or((THUMB_SIZE_GRID, THUMB_SIZE_GRID));
            return Ok((path, dims));
        }
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err("已取消".to_string());
        }
        let cache = self
            .thumbnail_cache
            .as_ref()
            .ok_or_else(|| "缩略图缓存未初始化".to_string())?;
        let variant = format!("crop_{:016x}", s.cache_hash());
        let out_path = cache.expected_path(source, THUMB_SIZE_GRID, &variant);
        if out_path.is_file()
            && let Some(dims) = photo_engine::thumbnail::read_jpeg_dimensions(&out_path)
        {
            return Ok((out_path, dims));
        }

        let master = self.master_rgb8_for_crop(source, cache_key_of(source))?;
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err("已取消".to_string());
        }
        let mut cropped = apply_crop8(&master, &s, ResampleQuality::Bilinear);
        let long_edge = cropped.width().max(cropped.height());
        if long_edge > THUMB_SIZE_GRID {
            let scale = THUMB_SIZE_GRID as f32 / long_edge as f32;
            let nw = ((cropped.width() as f32 * scale).round() as u32).max(1);
            let nh = ((cropped.height() as f32 * scale).round() as u32).max(1);
            cropped =
                image::imageops::resize(&cropped, nw, nh, image::imageops::FilterType::Triangle);
        }
        let (cw, ch) = cropped.dimensions();
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82);
        encoder
            .encode(cropped.as_raw(), cw, ch, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("裁切缩略图编码失败: {e}"))?;

        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        static CROP_THUMB_TMP_SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let seq = CROP_THUMB_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = out_path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
        std::fs::write(&tmp, buf.into_inner()).map_err(|e| format!("写入裁切缩略图失败: {e}"))?;
        if let Err(e) = std::fs::rename(&tmp, &out_path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("落盘裁切缩略图失败: {e}"));
        }
        Ok((out_path, (cw, ch)))
    }
}

/// 预览帧烘焙选项（剪切警告 / 预览专用暗部提亮 / 对焦峰值叠加）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PreviewRenderOptions {
    pub want_clip_mask: bool,
    pub shadow_boost: bool,
    pub peaking: FocusPeakingConfig,
}

/// 一次预览烘焙的产物（§7.3 / §7.4）：显示图 + 直方图 + 可选剪切掩码 + 可选对焦峰值叠加图。
pub struct PreviewFrame {
    /// 交给渲染层的编码图（未调整母版，或烘焙了参数/暗部提亮的母版）
    pub image: Arc<EncodedImage>,
    /// 当前显示图的直方图（有调整或暗部提亮时 = 当前显示像素）
    pub histogram: HistogramData,
    /// 原图（中性）基线直方图——同屏对比用
    pub base_histogram: HistogramData,
    /// 剪切警告叠加图（仅要求时生成；红 = 高光溢出、蓝 = 死黑）
    pub clip_mask: Option<Arc<EncodedImage>>,
    /// 对焦峰值叠加图（仅模式开启时生成；透明底高亮合焦边缘/细节，与缩放/平移/裁切对齐）
    pub peaking_mask: Option<Arc<EncodedImage>>,
    /// 这一帧的像素是否来自 RAW 的 16-bit 母版（8-bit 兜底 / 非 RAW 时为 false）
    pub used_raw16: bool,
}

/// 图片缓存键（路径 + 文件大小）：同名覆盖时靠大小失效，与母版缓存同口径。
fn cache_key_of(source: &SourceFile) -> (String, u64) {
    let size = std::fs::metadata(&source.path)
        .map(|m| m.len())
        .unwrap_or(0);
    (source.path.to_string_lossy().to_string(), size)
}

/// 剪切掩码 → 渲染层可直接叠放的 PNG Image。
fn clip_mask_image(rgb: &image::RgbImage) -> Result<Arc<EncodedImage>, String> {
    let rgba = clipping_mask_rgba(rgb);
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("剪切掩码编码失败: {e}"))?;
    Ok(Arc::new(EncodedImage::png(buf.into_inner())))
}

/// 对焦峰值掩码 → 渲染层可直接叠放的 PNG Image。
fn peaking_mask_image(
    rgb: &image::RgbImage,
    config: FocusPeakingConfig,
) -> Result<Arc<EncodedImage>, String> {
    let bytes =
        focus_peaking_mask_png(rgb, config).map_err(|e| format!("对焦峰值编码失败: {e}"))?;
    Ok(Arc::new(EncodedImage::png(bytes)))
}

#[cfg(test)]
mod framework_tests {
    use super::*;

    #[test]
    fn test_encoded_image_and_rgba_frame_are_framework_agnostic() {
        let jpeg = EncodedImage::jpeg(vec![0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(jpeg.mime, "image/jpeg");
        assert_eq!(jpeg.len(), 4);
        let png = EncodedImage::png(vec![1, 2, 3]);
        assert_eq!(png.mime, "image/png");
        assert!(matches!(Arc::strong_count(&png.bytes), 1));

        let frame = RgbaFrame::new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 1);
        assert_eq!(frame.data.len(), 2 * 1 * 4);
    }

    #[test]
    fn test_crop_pixel_rect_padding_and_clamp() {
        let bbox = BBox {
            x1: 0.25,
            y1: 0.25,
            x2: 0.75,
            y2: 0.75,
        };
        let rect = crop_pixel_rect(bbox, 100, 100, SUBJECT_CROP_PADDING_RATIO).unwrap();
        assert!(rect.width > 50 && rect.height > 50);
        assert_eq!(
            crop_pixel_rect(
                BBox {
                    x1: 0.0,
                    y1: 0.0,
                    x2: 1.0,
                    y2: 1.0
                },
                100,
                100,
                0.12
            )
            .unwrap(),
            CropPixelRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100
            }
        );
        assert_eq!(crop_pixel_rect(bbox, 0, 100, 0.12), None);
    }

    #[test]
    fn test_build_crop_canvas_frame_returns_rgba_frame() {
        let root =
            std::env::temp_dir().join(format!("pt_crop_canvas_frame_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let src_path = root.join("sample.png");
        image::RgbImage::from_pixel(64, 48, image::Rgb([40, 90, 140]))
            .save(&src_path)
            .unwrap();
        let size = std::fs::metadata(&src_path).unwrap().len();
        let source = SourceFile {
            path: src_path.clone(),
            format: DomainFormat::Png,
            file_size: Some(size),
        };
        let thumbs = root.join("thumbs");
        let mgr = ImageManager::new(Some(thumbs));
        let params = AdjustParams {
            crop: CropParams {
                quarter_turns: 1,
                ..CropParams::default()
            },
            ..AdjustParams::default()
        };
        let frame = mgr.build_crop_canvas_frame(&source, &params, 128).unwrap();
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.data.len() as u32, frame.width * frame.height * 4);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_load_subject_crop_aligns_with_exif_orientation_6_portrait_bbox() {
        let root =
            std::env::temp_dir().join(format!("pt_subject_crop_orient6_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 原始未旋转像素 200×100（全图深绿背景），在未旋转左上角 x in [10..50], y in [10..40] 画鲜红目标；
        // 经 EXIF Orientation=6（顺时针 90°）旋正为 100×200 竖图后：
        // 原 (x, y) -> 新 (H - 1 - y, x) = ([60..90], [10..50])，即归一化竖图 BBox(0.60, 0.05, 0.90, 0.25)。
        let mut raw_img = image::RgbImage::from_pixel(200, 100, image::Rgb([10, 120, 20]));
        for y in 10..40 {
            for x in 10..50 {
                raw_img.put_pixel(x, y, image::Rgb([245, 15, 15]));
            }
        }
        let mut jpeg_buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_buf, 95)
            .encode(raw_img.as_raw(), 200, 100, image::ExtendedColorType::Rgb8)
            .unwrap();
        let tiff: [u8; 26] = [
            b'I', b'I', 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let seg_len = (2 + 6 + tiff.len()) as u16;
        let mut oriented = Vec::with_capacity(jpeg_buf.len() + 36);
        oriented.extend_from_slice(&jpeg_buf[..2]);
        oriented.extend_from_slice(&[0xFF, 0xE1]);
        oriented.extend_from_slice(&seg_len.to_be_bytes());
        oriented.extend_from_slice(b"Exif\0\0");
        oriented.extend_from_slice(&tiff);
        oriented.extend_from_slice(&jpeg_buf[2..]);

        let src_path = root.join("portrait_bird.jpg");
        std::fs::write(&src_path, &oriented).unwrap();
        let source = SourceFile {
            path: src_path,
            format: DomainFormat::Jpeg,
            file_size: Some(oriented.len() as u64),
        };
        let mgr = ImageManager::new(Some(root.join("thumbs")));
        let bbox = BBox {
            x1: 0.62,
            y1: 0.07,
            x2: 0.88,
            y2: 0.23,
        };
        let crop = mgr.load_subject_crop(&source, bbox, 128).unwrap();
        let crop_rgb = image::load_from_memory(&crop.image.bytes)
            .unwrap()
            .to_rgb8();
        let center = crop_rgb.get_pixel(crop_rgb.width() / 2, crop_rgb.height() / 2);
        assert!(
            center[0] > 180 && center[1] < 80,
            "竖拍 EXIF Orientation=6 主体裁片必须命中鸟体红色区而非背景绿色，实际中心像素={center:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
