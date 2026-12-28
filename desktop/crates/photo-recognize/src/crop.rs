//! 主体裁切几何与分类前处理辅助（主机与原生推理共用，不依赖任何模型运行时）。
//!
//! 统一提供「以检测框为中心、带真实背景的正方形裁切」前处理函数，避免将矩形主体框强行压扁成
//! 正方形导致鸟体比例失真；批处理（`classify_batch`）与单张快速识图共用同一裁切实现。

use image::{DynamicImage, GenericImageView, Rgb, RgbImage, imageops::FilterType};
use photo_domain::BBox;

/// 裁片默认上下文外扩比例（四边各按原始宽/高的 15% 外扩，clamp 到 `[0, 1]`）。
/// 保留向后兼容；鸟类分类推荐优先使用 [`crop_square_for_classifier`] / [`compute_square_crop_region`]。
pub const DEFAULT_CONTEXT_PAD_RATIO: f32 = 0.15;

/// 正方形裁切边长相对主体长边的默认外扩倍率（1.30 = 四周约留 15% 真实背景上下文）。
pub const DEFAULT_SQUARE_PAD_SCALE: f32 = 1.30;

/// 仅当主体本身长边大于源图短边时用于居中补边的中性灰像素（与检测 LetterBox 一致）。
pub const SQUARE_CROP_PAD_RGB: [u8; 3] = [114, 114, 114];

/// 小裁片保护默认短边阈值（像素，按外扩前原始主体框计算）。
///
/// 结合 `SOURCE_MAX_SIDE = 2048` 选定 32px：
/// - 2048×1365 源图上，切片检出占画面 2% 宽（~41px）或 2.5% 高（~34px）的远处小鸟
///   仍能正常送入分类器，避免把切片/补救刚救回来的小鸟又被过高阈值拒掉；
/// - 短边 < 32px 的极小光斑直接保护为待复核。
pub const DEFAULT_MIN_CROP_SHORT_SIDE: u32 = 32;

/// 以检测框为中心按真实背景扩展的正方形裁切几何描述（原图像素坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SquareCropRegion {
    /// 原图实际裁取区域左上角 X（满足 `x + w <= img_w`）
    pub x: u32,
    /// 原图实际裁取区域左上角 Y（满足 `y + h <= img_h`）
    pub y: u32,
    /// 原图实际裁取宽度（像素）
    pub w: u32,
    /// 原图实际裁取高度（像素）
    pub h: u32,
    /// 最终正方形画布边长（当主体适配原图短边时等于 `w == h`，完全使用真实背景无需补边）
    pub square_side: u32,
    /// 原图裁片贴入正方形画布时的 X 偏移（无需补边时恒为 0）
    pub dst_x: u32,
    /// 原图裁片贴入正方形画布时的 Y 偏移（无需补边时恒为 0）
    pub dst_y: u32,
}

impl SquareCropRegion {
    /// 是否需要中性灰补边（仅当检测框自身长边大于源图短边时为 `true`）。
    pub fn uses_padding(&self) -> bool {
        self.w < self.square_side || self.h < self.square_side
    }

    /// 返回原图真实背景裁切区域在 `[0, 1]` 归一化坐标系下的边界框。
    pub fn normalized_bbox(&self, img_w: u32, img_h: u32) -> BBox {
        if img_w == 0 || img_h == 0 || self.w == 0 || self.h == 0 {
            return BBox::new(0.0, 0.0, 0.0, 0.0);
        }
        let iw = img_w as f32;
        let ih = img_h as f32;
        BBox::new(
            (self.x as f32 / iw).clamp(0.0, 1.0),
            (self.y as f32 / ih).clamp(0.0, 1.0),
            ((self.x + self.w) as f32 / iw).clamp(0.0, 1.0),
            ((self.y + self.h) as f32 / ih).clamp(0.0, 1.0),
        )
    }
}

/// 计算以检测框为中心、优先使用真实背景的正方形裁切区域（像素坐标，无拉伸变形）。
///
/// 规则：
/// 1. `raw_max = max(bw_px, bh_px)`，`desired_side = raw_max * pad_scale`（`pad_scale < 1` 或非有限值回退默认）。
/// 2. 当 `raw_max <= min(img_w, img_h)` 时，将边长钳制到 `<= min(img_w, img_h)` 并将正方形中心平移到
///    图像边界内：100% 使用真实背景、零灰边、零形变且完整包住原始检测框。
/// 3. 仅当检测框自身长边超出源图短边（例如满幅横构图飞鸟或整图 `BBox::full()`）时，
///    长轴继续按真实背景平移裁剪，短轴保留全部真实图像并用 [`SQUARE_CROP_PAD_RGB`] 对称补齐为正方形。
pub fn compute_square_crop_region(
    img_w: u32,
    img_h: u32,
    bbox: BBox,
    pad_scale: f32,
) -> SquareCropRegion {
    if img_w == 0 || img_h == 0 {
        return SquareCropRegion {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            square_side: 0,
            dst_x: 0,
            dst_y: 0,
        };
    }

    let x1 = bbox.x1.min(bbox.x2).clamp(0.0, 1.0) * img_w as f32;
    let y1 = bbox.y1.min(bbox.y2).clamp(0.0, 1.0) * img_h as f32;
    let x2 = bbox.x2.max(bbox.x1).clamp(0.0, 1.0) * img_w as f32;
    let y2 = bbox.y2.max(bbox.y1).clamp(0.0, 1.0) * img_h as f32;

    let scale = if pad_scale.is_finite() {
        pad_scale.max(1.0)
    } else {
        DEFAULT_SQUARE_PAD_SCALE
    };

    let bw = (x2 - x1).max(0.0);
    let bh = (y2 - y1).max(0.0);
    let cx = (x1 + x2) * 0.5;
    let cy = (y1 + y2) * 0.5;
    let raw_max = bw.max(bh).max(1.0);
    let desired_side = (raw_max * scale).max(1.0);
    let min_dim = img_w.min(img_h);
    let max_dim = img_w.max(img_h);

    if raw_max <= min_dim as f32 {
        let side_u = (desired_side.round() as u32).clamp(1, min_dim);
        let max_x = (img_w - side_u) as f32;
        let max_y = (img_h - side_u) as f32;
        let sx = (cx - side_u as f32 * 0.5).clamp(0.0, max_x).round() as u32;
        let sy = (cy - side_u as f32 * 0.5).clamp(0.0, max_y).round() as u32;
        return SquareCropRegion {
            x: sx,
            y: sy,
            w: side_u,
            h: side_u,
            square_side: side_u,
            dst_x: 0,
            dst_y: 0,
        };
    }

    let raw_min_side = (raw_max.ceil() as u32).clamp(min_dim, max_dim);
    let canvas_side = (desired_side.round() as u32).clamp(raw_min_side, max_dim);

    let (crop_x, crop_w, dst_x) = if canvas_side <= img_w {
        let max_x = (img_w - canvas_side) as f32;
        let sx = (cx - canvas_side as f32 * 0.5).clamp(0.0, max_x).round() as u32;
        (sx, canvas_side, 0)
    } else {
        (0, img_w, (canvas_side - img_w) / 2)
    };

    let (crop_y, crop_h, dst_y) = if canvas_side <= img_h {
        let max_y = (img_h - canvas_side) as f32;
        let sy = (cy - canvas_side as f32 * 0.5).clamp(0.0, max_y).round() as u32;
        (sy, canvas_side, 0)
    } else {
        (0, img_h, (canvas_side - img_h) / 2)
    };

    SquareCropRegion {
        x: crop_x,
        y: crop_y,
        w: crop_w,
        h: crop_h,
        square_side: canvas_side,
        dst_x,
        dst_y,
    }
}

/// 将归一化检测框在像素空间按真实背景扩展为正方形（越界时优先向图像内平移），再转回归一化坐标。
pub fn expand_bbox_square_with_context(img_w: u32, img_h: u32, bbox: BBox, pad_scale: f32) -> BBox {
    compute_square_crop_region(img_w, img_h, bbox, pad_scale).normalized_bbox(img_w, img_h)
}

/// 以检测框为中心、按真实背景裁出原生分辨率的正方形 `RgbImage`（无拉伸变形）。
pub fn crop_square_with_context(img: &DynamicImage, bbox: BBox, pad_scale: f32) -> RgbImage {
    let (img_w, img_h) = img.dimensions();
    let region = compute_square_crop_region(img_w, img_h, bbox, pad_scale);
    if region.square_side == 0 {
        return RgbImage::from_pixel(1, 1, Rgb(SQUARE_CROP_PAD_RGB));
    }
    if !region.uses_padding() {
        return img
            .crop_imm(region.x, region.y, region.w, region.h)
            .to_rgb8();
    }
    let mut canvas = RgbImage::from_pixel(
        region.square_side,
        region.square_side,
        Rgb(SQUARE_CROP_PAD_RGB),
    );
    if region.w > 0 && region.h > 0 {
        let sub = img
            .crop_imm(region.x, region.y, region.w, region.h)
            .to_rgb8();
        image::imageops::overlay(&mut canvas, &sub, region.dst_x as i64, region.dst_y as i64);
    }
    canvas
}

/// 统一的鸟类分类器正方形裁切前处理入口（BirdTrace 384 / BioCLIP 224 与单张快速识图 / 批处理共用）。
///
/// 先调用 [`crop_square_with_context`] 生成等比无变形的真实背景正方形裁片，再统一缩放到
/// `target_size × target_size`。
pub fn crop_square_for_classifier(
    img: &DynamicImage,
    bbox: BBox,
    pad_scale: f32,
    target_size: u32,
) -> RgbImage {
    let square = crop_square_with_context(img, bbox, pad_scale);
    let sz = target_size.max(16);
    if square.width() == sz && square.height() == sz {
        return square;
    }
    image::imageops::resize(&square, sz, sz, FilterType::CatmullRom)
}

/// 批处理分类裁切入口：严格复用 [`crop_square_for_classifier`]，保证与单张快速识图逐像素一致。
pub fn crop_square_batch_for_classifier(
    img: &DynamicImage,
    bboxes: &[BBox],
    pad_scale: f32,
    target_size: u32,
) -> Vec<RgbImage> {
    bboxes
        .iter()
        .map(|&bbox| crop_square_for_classifier(img, bbox, pad_scale, target_size))
        .collect()
}

/// 归一化主体框四边各按自身宽高的 `pad_ratio` 外扩上下文，并 clamp 到 `[0, 1]`。
///
/// - 自动修正反向框（`x1 > x2` / `y1 > y2`）；
/// - `pad_ratio <= 0` 或非有限数时不外扩（仅归一化并夹紧）；
/// - 整图框 `(0, 0, 1, 1)` 外扩后仍为 `(0, 0, 1, 1)`。
pub fn expand_bbox_with_context(bbox: BBox, pad_ratio: f32) -> BBox {
    let x1 = bbox.x1.min(bbox.x2).clamp(0.0, 1.0);
    let y1 = bbox.y1.min(bbox.y2).clamp(0.0, 1.0);
    let x2 = bbox.x2.max(bbox.x1).clamp(0.0, 1.0);
    let y2 = bbox.y2.max(bbox.y1).clamp(0.0, 1.0);
    let ratio = if pad_ratio.is_finite() {
        pad_ratio.max(0.0)
    } else {
        0.0
    };
    let dx = (x2 - x1) * ratio;
    let dy = (y2 - y1) * ratio;
    BBox::new(
        (x1 - dx).clamp(0.0, 1.0),
        (y1 - dy).clamp(0.0, 1.0),
        (x2 + dx).clamp(0.0, 1.0),
        (y2 + dy).clamp(0.0, 1.0),
    )
}

/// 计算归一化主体框在 `img_w × img_h` 图像上的像素宽高 `(w, h)`（不含上下文外扩）。
pub fn crop_pixel_dimensions(img_w: u32, img_h: u32, bbox: BBox) -> (u32, u32) {
    if img_w == 0 || img_h == 0 {
        return (0, 0);
    }
    let x1 = bbox.x1.min(bbox.x2).clamp(0.0, 1.0);
    let y1 = bbox.y1.min(bbox.y2).clamp(0.0, 1.0);
    let x2 = bbox.x2.max(bbox.x1).clamp(0.0, 1.0);
    let y2 = bbox.y2.max(bbox.y1).clamp(0.0, 1.0);
    let w = ((x2 - x1) * img_w as f32).round() as u32;
    let h = ((y2 - y1) * img_h as f32).round() as u32;
    (w, h)
}

/// 判断主体框在源图上的像素短边是否小于 `min_short_side`（按外扩前原始框计算）。
pub fn is_crop_too_small(img_w: u32, img_h: u32, bbox: BBox, min_short_side: u32) -> bool {
    let (w, h) = crop_pixel_dimensions(img_w, img_h, bbox);
    w.min(h) < min_short_side
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_bbox_with_context_center_edge_and_full_frame() {
        // 居中框 (0.2, 0.3) -> (0.4, 0.5)，宽高均为 0.2，四边各外扩 15% = 0.03
        let expanded =
            expand_bbox_with_context(BBox::new(0.2, 0.3, 0.4, 0.5), DEFAULT_CONTEXT_PAD_RATIO);
        assert!((expanded.x1 - 0.17).abs() < 1e-6);
        assert!((expanded.y1 - 0.27).abs() < 1e-6);
        assert!((expanded.x2 - 0.43).abs() < 1e-6);
        assert!((expanded.y2 - 0.53).abs() < 1e-6);

        // 贴边框：外扩后严格 clamp 到 [0, 1]
        let edge =
            expand_bbox_with_context(BBox::new(0.01, 0.85, 0.21, 0.99), DEFAULT_CONTEXT_PAD_RATIO);
        assert_eq!(edge.x1, 0.0);
        assert_eq!(edge.y2, 1.0);
        assert!((edge.x2 - 0.24).abs() < 1e-6);
        assert!((edge.y1 - (0.85 - 0.14 * 0.15)).abs() < 1e-6);

        // 整图框外扩仍为整图
        let full =
            expand_bbox_with_context(BBox::new(0.0, 0.0, 1.0, 1.0), DEFAULT_CONTEXT_PAD_RATIO);
        assert_eq!(full, BBox::new(0.0, 0.0, 1.0, 1.0));

        // 零比例 / 负比例 / NaN：不外扩
        let raw = BBox::new(0.2, 0.2, 0.6, 0.6);
        assert_eq!(expand_bbox_with_context(raw, 0.0), raw);
        assert_eq!(expand_bbox_with_context(raw, -0.5), raw);
        assert_eq!(expand_bbox_with_context(raw, f32::NAN), raw);
    }

    #[test]
    fn test_compute_square_crop_region_real_background_and_boundary_shift() {
        // 1600×1000 横图上的细长竖鸟框：宽 100px × 高 200px，居中于 (800, 500)
        // 按 1.30 倍率取正方形边长 260×260，100% 真实背景、不压扁、无灰边
        let tall_bird = BBox::new(
            750.0 / 1600.0,
            400.0 / 1000.0,
            850.0 / 1600.0,
            600.0 / 1000.0,
        );
        let region = compute_square_crop_region(1600, 1000, tall_bird, DEFAULT_SQUARE_PAD_SCALE);
        assert_eq!((region.w, region.h, region.square_side), (260, 260, 260));
        assert!(!region.uses_padding());
        assert_eq!((region.x, region.y), (670, 370));

        // 贴左上角的鸟框（10..130, 10..210）：越界按边界平移到 (0, 0)，仍完整包含原框且 100% 真实背景
        let corner_bird = BBox::new(10.0 / 1600.0, 10.0 / 1000.0, 130.0 / 1600.0, 210.0 / 1000.0);
        let corner = compute_square_crop_region(1600, 1000, corner_bird, DEFAULT_SQUARE_PAD_SCALE);
        assert_eq!((corner.x, corner.y, corner.w, corner.h), (0, 0, 260, 260));
        assert!(!corner.uses_padding());
        assert!(corner.x + corner.w >= 130 && corner.y + corner.h >= 210);

        // 贴右下角的鸟框（1480..1590, 820..990）：平移贴齐右下边，不越界
        let br_bird = BBox::new(
            1480.0 / 1600.0,
            820.0 / 1000.0,
            1590.0 / 1600.0,
            990.0 / 1000.0,
        );
        let br = compute_square_crop_region(1600, 1000, br_bird, DEFAULT_SQUARE_PAD_SCALE);
        assert_eq!(br.x + br.w, 1600);
        assert_eq!(br.y + br.h, 1000);
        assert_eq!(br.w, br.h);
        assert!(!br.uses_padding());
    }

    #[test]
    fn test_compute_square_crop_region_clamps_padding_before_gray_bars_and_pads_wide_subject() {
        // 原框 800×700（<= 短边 1000），仅因 1.30 外扩到 1040 > 1000：
        // 优先钳制边长到 1000×1000，保留 100% 真实背景，不引入人工灰边
        let big_bird = BBox::new(
            350.0 / 1500.0,
            150.0 / 1000.0,
            1150.0 / 1500.0,
            850.0 / 1000.0,
        );
        let r_big = compute_square_crop_region(1500, 1000, big_bird, DEFAULT_SQUARE_PAD_SCALE);
        assert_eq!((r_big.w, r_big.h, r_big.square_side), (1000, 1000, 1000));
        assert!(!r_big.uses_padding());
        assert!(r_big.x <= 350 && r_big.x + r_big.w >= 1150);

        // 原框自身宽 1200 > 短边 1000（如宽展翅飞鸟）：保留完整翼展，水平真实背景 + 垂直中性灰补齐正方形
        let wide_bif = BBox::new(
            100.0 / 1500.0,
            300.0 / 1000.0,
            1300.0 / 1500.0,
            700.0 / 1000.0,
        );
        let r_wide = compute_square_crop_region(1500, 1000, wide_bif, DEFAULT_SQUARE_PAD_SCALE);
        assert_eq!(r_wide.square_side, 1500);
        assert_eq!((r_wide.x, r_wide.w, r_wide.dst_x), (0, 1500, 0));
        assert_eq!((r_wide.y, r_wide.h, r_wide.dst_y), (0, 1000, 250));
        assert!(r_wide.uses_padding());
    }

    #[test]
    fn test_crop_square_single_and_batch_are_bit_exact_for_birdtrace_and_bioclip() {
        // 构造带位置梯度颜色的横图，验证单张快速识图与批处理逐像素完全一致，且不会压扁比例
        let mut rgb = RgbImage::new(600, 400);
        for y in 0..400u32 {
            for x in 0..600u32 {
                rgb.put_pixel(x, y, Rgb([(x % 256) as u8, (y % 256) as u8, 90]));
            }
        }
        let img = DynamicImage::ImageRgb8(rgb);
        let b1 = BBox::new(0.10, 0.20, 0.25, 0.70);
        let b2 = BBox::new(0.75, 0.02, 0.98, 0.28);

        // BirdTrace 384×384 与 BioCLIP 224×224 共用同一套正方形真实背景裁切入口
        for target_size in [224u32, 384u32] {
            let single_1 =
                crop_square_for_classifier(&img, b1, DEFAULT_SQUARE_PAD_SCALE, target_size);
            let single_2 =
                crop_square_for_classifier(&img, b2, DEFAULT_SQUARE_PAD_SCALE, target_size);
            let batch = crop_square_batch_for_classifier(
                &img,
                &[b1, b2],
                DEFAULT_SQUARE_PAD_SCALE,
                target_size,
            );
            assert_eq!(single_1.dimensions(), (target_size, target_size));
            assert_eq!(single_2.dimensions(), (target_size, target_size));
            assert_eq!(batch.len(), 2);
            assert_eq!(batch[0].as_raw(), single_1.as_raw());
            assert_eq!(batch[1].as_raw(), single_2.as_raw());
        }

        // 整图横幅补齐正方形时，上下填充中性灰且中间保留真实像素
        let full_crop = crop_square_with_context(&img, BBox::full(), 1.0);
        assert_eq!(full_crop.dimensions(), (600, 600));
        assert_eq!(*full_crop.get_pixel(300, 10), Rgb(SQUARE_CROP_PAD_RGB));
        assert_eq!(
            *full_crop.get_pixel(300, 300),
            Rgb([(300 % 256) as u8, (200 % 256) as u8, 90])
        );

        // expand_bbox_square_with_context 与像素裁切坐标一致
        let norm_sq = expand_bbox_square_with_context(600, 400, b1, DEFAULT_SQUARE_PAD_SCALE);
        let (pw, ph) = crop_pixel_dimensions(600, 400, norm_sq);
        assert_eq!(pw, ph, "归一化正方形框映射回像素空间应保持 1:1 正方形");
    }

    #[test]
    fn test_is_crop_too_small_thresholds_and_flock_small_bird() {
        // 2048×1365 源图上，占 2% 宽 × 2.5% 高的远处小鸟（~41×34 px）：
        // 在默认 32px 阈值下应放行，不会被误拒
        let flock_bird = BBox::new(0.50, 0.50, 0.52, 0.525);
        assert_eq!(crop_pixel_dimensions(2048, 1365, flock_bird), (41, 34));
        assert!(!is_crop_too_small(
            2048,
            1365,
            flock_bird,
            DEFAULT_MIN_CROP_SHORT_SIDE
        ));

        // 短边恰好 = 32px（边界）：放行
        let exact_32 = BBox::new(0.0, 0.0, 32.0 / 2048.0, 64.0 / 1365.0);
        assert!(!is_crop_too_small(
            2048,
            1365,
            exact_32,
            DEFAULT_MIN_CROP_SHORT_SIDE
        ));

        // 短边 31px（< 32px）：触发小裁片保护
        let tiny_31 = BBox::new(0.0, 0.0, 31.0 / 2048.0, 64.0 / 1365.0);
        assert!(is_crop_too_small(
            2048,
            1365,
            tiny_31,
            DEFAULT_MIN_CROP_SHORT_SIDE
        ));

        // 细长框：长边很大（200px）但短边仅 20px → 仍判定过小
        let thin = BBox::new(0.1, 0.1, 0.1 + 200.0 / 2048.0, 0.1 + 20.0 / 1365.0);
        assert!(is_crop_too_small(
            2048,
            1365,
            thin,
            DEFAULT_MIN_CROP_SHORT_SIDE
        ));

        // 零尺寸图或退化框 → 判定过小；阈值为 0 → 不拦截
        assert!(is_crop_too_small(
            0,
            0,
            flock_bird,
            DEFAULT_MIN_CROP_SHORT_SIDE
        ));
        assert!(is_crop_too_small(
            2048,
            1365,
            BBox::new(0.5, 0.5, 0.5, 0.5),
            DEFAULT_MIN_CROP_SHORT_SIDE
        ));
        assert!(!is_crop_too_small(2048, 1365, tiny_31, 0));
    }
}
