//! 快速识图引擎桥（纯内存解码与识别：不创建 `.pt/`、不写入 `folder_db` / `global.db`）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_domain::{BBox, ImageFormat, Recognition};
use photo_recognize::{
    ClassifierMode, RecognizeInput, RecognizeMode, RecognizeOptions, TileDetectionMode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::app_state::SharedRecognizer;
use crate::state::clipboard_file::{
    ClipboardImagePayload, GpuiClipboardSnapshot, read_clipboard_image,
};
use crate::state::engine_ops::plugins::PluginLifecycleGate;
use crate::state::engine_ops::recognize::ensure_recognizer;

const QUICK_RECOGNIZE_MAX_SIDE: u32 = 2048;
const QUICK_PREVIEW_PNG_MAX_EDGE: u32 = 1600;

struct QuickActiveGuard(Arc<AtomicUsize>);

impl QuickActiveGuard {
    fn enter(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for QuickActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuickIdentifyRequest {
    pub source: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub classifier_mode: Option<String>,
    #[serde(default)]
    pub manual_bbox: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuickIdentifySubjectJson {
    pub index: u32,
    pub display_name: String,
    pub latin_name: String,
    pub confidence: Option<f32>,
    pub bbox: [f32; 4],
    pub candidates: Vec<QuickIdentifyCandidateJson>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuickIdentifyCandidateJson {
    pub display_name: String,
    pub latin_name: String,
    pub confidence: Option<f32>,
}

fn decode_local_image_for_quick_identify(path: &Path) -> Result<image::DynamicImage, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let format = ImageFormat::from_extension(&ext).unwrap_or(ImageFormat::Other);
    if format.is_other() {
        return Err(format!("视频或录音暂不支持快速识图：{}", path.display()));
    }
    photo_engine::thumbnail::decode_image_for_recognition(path, &format, QUICK_RECOGNIZE_MAX_SIDE)
        .map_err(|e| format!("读取图片失败：{e}"))
}

fn encode_rgb_jpeg_b64(rgb: &image::RgbImage, context: &str) -> Result<String, String> {
    let (w, h) = (rgb.width().max(1), rgb.height().max(1));
    let mut buf = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 90);
    encoder
        .encode(rgb.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("{context}：{e}"))?;
    Ok(BASE64.encode(&buf))
}

fn encode_png_b64(img: &image::DynamicImage) -> Result<(String, u32, u32), String> {
    let long = img.width().max(img.height());
    let scaled = if long > QUICK_PREVIEW_PNG_MAX_EDGE {
        std::borrow::Cow::Owned(img.resize(
            QUICK_PREVIEW_PNG_MAX_EDGE,
            QUICK_PREVIEW_PNG_MAX_EDGE,
            image::imageops::FilterType::Triangle,
        ))
    } else {
        std::borrow::Cow::Borrowed(img)
    };
    let rgb = scaled.to_rgb8();
    let (w, h) = (rgb.width().max(1), rgb.height().max(1));
    let b64 = encode_rgb_jpeg_b64(&rgb, "编码快速识图预览 JPEG 失败")?;
    Ok((b64, w, h))
}

fn draw_rect_outline(rgb: &mut image::RgbImage, bbox: BBox, color: image::Rgb<u8>) {
    let (w, h) = (rgb.width(), rgb.height());
    if w < 4 || h < 4 {
        return;
    }
    let x1 = ((bbox.x1.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y1 = ((bbox.y1.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    let x2 = ((bbox.x2.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y2 = ((bbox.y2.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    if x2 <= x1 || y2 <= y1 {
        return;
    }
    let stroke = (w.max(h) / 500).clamp(2, 4);
    for t in 0..stroke {
        let top = (y1 + t).min(h - 1);
        let bot = y2.saturating_sub(t);
        for x in x1..=x2 {
            rgb.put_pixel(x, top, color);
            rgb.put_pixel(x, bot, color);
        }
        let left = (x1 + t).min(w - 1);
        let right = x2.saturating_sub(t);
        for y in y1..=y2 {
            rgb.put_pixel(left, y, color);
            rgb.put_pixel(right, y, color);
        }
    }
}

fn glyph_5x7_index(ch: char) -> [u8; 7] {
    match ch {
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        _ => [0; 7],
    }
}

fn draw_index_badge(
    rgb: &mut image::RgbImage,
    bbox: BBox,
    text: &str,
    is_primary: bool,
    border_color: image::Rgb<u8>,
) {
    let (w, h) = (rgb.width(), rgb.height());
    if w < 16 || h < 16 || text.is_empty() {
        return;
    }
    let x1 = ((bbox.x1.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y1 = ((bbox.y1.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    let x2 = ((bbox.x2.clamp(0.0, 1.0) * w as f32).round() as u32).min(w - 1);
    let y2 = ((bbox.y2.clamp(0.0, 1.0) * h as f32).round() as u32).min(h - 1);
    if x2 <= x1 || y2 <= y1 {
        return;
    }

    let stroke = (w.max(h) / 500).clamp(2, 4);
    let scale = (w.max(h) / 500).clamp(2, 4);
    let chars: Vec<char> = text.chars().collect();
    let count = chars.len() as u32;
    let text_w = count * 6 * scale - scale;
    let text_h = 7 * scale;
    let pad_x = scale * 2;
    let pad_y = scale;
    let badge_w = (text_w + pad_x * 2).min(w);
    let badge_h = (text_h + pad_y * 2).min(h);

    let bx = (if y2.saturating_sub(y1) < badge_h + stroke * 2 + 4 && y1 >= badge_h + 2 {
        x1
    } else {
        x1.saturating_add(stroke)
    })
    .min(w.saturating_sub(badge_w));
    let by = if y2.saturating_sub(y1) < badge_h + stroke * 2 + 4 && y1 >= badge_h + 2 {
        y1.saturating_sub(badge_h + 1)
    } else {
        y1.saturating_add(stroke).min(h.saturating_sub(badge_h))
    };

    let (bg_col, fg_col) = if is_primary {
        (image::Rgb([235, 179, 52]), image::Rgb([20, 20, 20]))
    } else {
        (image::Rgb([24, 30, 40]), image::Rgb([255, 255, 255]))
    };

    for py in by..(by + badge_h).min(h) {
        for px in bx..(bx + badge_w).min(w) {
            let on_border = !is_primary
                && (px == bx || px + 1 == bx + badge_w || py == by || py + 1 == by + badge_h);
            rgb.put_pixel(px, py, if on_border { border_color } else { bg_col });
        }
    }

    let mut cx = bx + pad_x;
    let cy = by + pad_y;
    for ch in chars {
        let rows = glyph_5x7_index(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits & (1 << (4 - rx))) != 0 {
                    let px0 = cx + rx * scale;
                    let py0 = cy + (ry as u32) * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = px0 + dx;
                            let py = py0 + dy;
                            if px < w && py < h {
                                rgb.put_pixel(px, py, fg_col);
                            }
                        }
                    }
                }
            }
        }
        cx = cx.saturating_add(6 * scale);
    }
}

fn encode_annotated_png_b64(
    img: &image::DynamicImage,
    rec: &Recognition,
) -> Result<String, String> {
    let long = img.width().max(img.height());
    let scaled = if long > QUICK_PREVIEW_PNG_MAX_EDGE {
        std::borrow::Cow::Owned(img.resize(
            QUICK_PREVIEW_PNG_MAX_EDGE,
            QUICK_PREVIEW_PNG_MAX_EDGE,
            image::imageops::FilterType::Triangle,
        ))
    } else {
        std::borrow::Cow::Borrowed(img)
    };
    let mut rgb = scaled.to_rgb8();
    let mut boxes: Vec<(bool, u32, BBox)> = if !rec.subjects.is_empty() {
        rec.subjects
            .iter()
            .enumerate()
            .map(|(i, s)| (i == 0, s.index + 1, s.bbox))
            .collect()
    } else if let Some(b) = rec.bbox {
        vec![(true, 1, b)]
    } else {
        Vec::new()
    };
    boxes.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| {
                b.2.area()
                    .partial_cmp(&a.2.area())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.1.cmp(&b.1))
    });
    for (is_primary, display_num, bbox) in boxes {
        let color = if is_primary {
            image::Rgb([235, 179, 52])
        } else {
            image::Rgb([96, 165, 250])
        };
        draw_rect_outline(&mut rgb, bbox, color);
        draw_index_badge(
            &mut rgb,
            bbox,
            &format!("#{display_num}"),
            is_primary,
            color,
        );
    }
    encode_rgb_jpeg_b64(&rgb, "编码快速识图框标注 JPEG 失败")
}

fn parse_classifier_mode(raw: Option<&str>, fallback: ClassifierMode) -> ClassifierMode {
    match raw.map(str::trim).unwrap_or("") {
        "auto" | "Auto" => ClassifierMode::Auto,
        "birdtrace" | "BirdTraceOnly" | "bird_only" => ClassifierMode::BirdTraceOnly,
        "bioclip" | "BioClipOnly" | "all_species" => ClassifierMode::BioClipOnly,
        _ => fallback,
    }
}

/// 纯内存一次性快速识图（供 `host.recognition.quick_identify` RPC 调用，不落盘任何目录库/全局库）。
#[allow(clippy::too_many_arguments)]
pub fn run_quick_identify_blocking(
    req: QuickIdentifyRequest,
    recognizer_slot: &SharedRecognizer,
    gate: &PluginLifecycleGate,
    registry: &photo_plugin::PluginRegistry,
    plugins_config: &photo_config::PluginsConfig,
    data_root: Option<&Path>,
    active_counter: &Arc<AtomicUsize>,
    default_country: &str,
    default_region: &str,
    default_classifier_mode: ClassifierMode,
    tile_detection: TileDetectionMode,
    max_subjects: usize,
) -> Result<Value, String> {
    let _guard = QuickActiveGuard::enter(active_counter.clone());

    let (decoded, display_name, source_path): (image::DynamicImage, String, Option<String>) =
        match req.source.trim() {
            "clipboard" => match read_clipboard_image(GpuiClipboardSnapshot::default())? {
                ClipboardImagePayload::EncodedBytes(bytes) => {
                    let img = photo_engine::thumbnail::decode_bytes_for_recognition(
                        &bytes,
                        QUICK_RECOGNIZE_MAX_SIDE,
                    )
                    .map_err(|e| format!("解码剪贴板图片失败：{e}"))?;
                    (img, "剪贴板图片".to_string(), None)
                }
                ClipboardImagePayload::Rgba {
                    width,
                    height,
                    bytes,
                } => {
                    let rgba = image::RgbaImage::from_raw(width, height, bytes)
                        .ok_or_else(|| "剪贴板图像像素缓冲无效".to_string())?;
                    (
                        image::DynamicImage::ImageRgba8(rgba),
                        "剪贴板图片".to_string(),
                        None,
                    )
                }
                ClipboardImagePayload::FilePath(path) => {
                    let img = decode_local_image_for_quick_identify(&path)?;
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("剪贴板文件")
                        .to_string();
                    (img, name, Some(path.to_string_lossy().into_owned()))
                }
            },
            "file" => {
                let raw_path = req
                    .path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "快速识图缺少图片路径 path".to_string())?;
                let path = PathBuf::from(raw_path);
                let img = decode_local_image_for_quick_identify(&path)?;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(raw_path)
                    .to_string();
                (img, name, Some(path.to_string_lossy().into_owned()))
            }
            other => return Err(format!("不支持的快速识图来源：{other}")),
        };

    let country = req
        .country
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_country);
    let region_val = req.region.as_deref().unwrap_or(default_region);
    let region_spec = photo_recognize::format_region_spec(country, region_val);
    let classifier_mode =
        parse_classifier_mode(req.classifier_mode.as_deref(), default_classifier_mode);

    let builtin_data_dir = data_root
        .map(|r| r.join("data"))
        .unwrap_or_else(|| PathBuf::from("data"));
    let catalog_db = builtin_data_dir.join("bird_catalog.db");

    ensure_recognizer(
        recognizer_slot,
        gate,
        registry,
        plugins_config,
        &builtin_data_dir,
        &catalog_db,
        &region_spec,
    )
    .map_err(|e| e.into_message())?;

    let long = decoded.width().max(decoded.height());
    let capped = if long > QUICK_RECOGNIZE_MAX_SIDE {
        decoded.resize(
            QUICK_RECOGNIZE_MAX_SIDE,
            QUICK_RECOGNIZE_MAX_SIDE,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    let mode = if let Some([x1, y1, x2, y2]) = req.manual_bbox {
        RecognizeMode::Region(BBox::new(x1, y1, x2, y2))
    } else {
        RecognizeMode::Auto {
            focus_override: None,
        }
    };
    let opts = RecognizeOptions {
        tile_detection,
        max_subjects: max_subjects.clamp(1, 64),
        classifier_mode,
        ..RecognizeOptions::default()
    };

    let rec = {
        let mut guard = recognizer_slot.lock();
        let recognizer = guard.as_mut().ok_or_else(|| "识别器未就绪".to_string())?;
        recognizer.set_region(&region_spec);
        let input = RecognizeInput::Decoded {
            base_name: &display_name,
            image: capped.clone(),
        };
        recognizer
            .recognize_input_with_options(input, mode, opts, None)
            .map_err(|e| e.to_string())?
    };

    let (image_png_b64, width, height) = encode_png_b64(&capped)?;
    let annotated_png_b64 = encode_annotated_png_b64(&capped, &rec)?;
    let subjects: Vec<QuickIdentifySubjectJson> = rec
        .subjects
        .iter()
        .map(|s| QuickIdentifySubjectJson {
            index: s.index,
            display_name: s
                .taxon
                .as_ref()
                .map(|t| t.display_name())
                .unwrap_or_else(|| "未识别".to_string()),
            latin_name: s
                .taxon
                .as_ref()
                .map(|t| t.latin_name.clone())
                .unwrap_or_default(),
            confidence: s.confidence,
            bbox: [s.bbox.x1, s.bbox.y1, s.bbox.x2, s.bbox.y2],
            candidates: s
                .candidates
                .iter()
                .take(5)
                .map(|c| QuickIdentifyCandidateJson {
                    display_name: c
                        .taxon
                        .as_ref()
                        .map(|t| t.display_name())
                        .unwrap_or_else(|| format!("类别 #{}", c.class_index)),
                    latin_name: c
                        .taxon
                        .as_ref()
                        .map(|t| t.latin_name.clone())
                        .unwrap_or_default(),
                    confidence: Some(c.confidence),
                })
                .collect(),
        })
        .collect();

    Ok(json!({
        "display_name": display_name,
        "source_path": source_path,
        "width": width,
        "height": height,
        "orig_width": capped.width(),
        "orig_height": capped.height(),
        "image_png_b64": image_png_b64,
        "annotated_png_b64": annotated_png_b64,
        "bbox": rec.bbox.map(|b| [b.x1, b.y1, b.x2, b.y2]),
        "taxon_name": rec.taxon.as_ref().map(|t| t.display_name()),
        "latin_name": rec.taxon.as_ref().map(|t| t.latin_name.clone()),
        "confidence": rec.confidence,
        "failure_stage": format!("{:?}", rec.failure_stage),
        "region_display": photo_recognize::format_region_display(country, region_val),
        "subjects": subjects,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{
        RecognitionFailureStage, RecognitionStatus, SubjectRecognition, SubjectSource,
    };

    fn make_subject(index: u32, bbox: BBox) -> SubjectRecognition {
        SubjectRecognition {
            index,
            bbox,
            taxon: None,
            class_index: None,
            confidence: Some(85.0),
            candidates: Vec::new(),
            failure: RecognitionFailureStage::None,
            source: SubjectSource::Auto,
            verified: false,
            backend: None,
        }
    }

    #[test]
    fn encode_annotated_png_draws_index_badges_for_multi_and_tiny_boxes() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            1000,
            600,
            image::Rgb([128, 128, 128]),
        ));
        let rec = Recognition {
            status: RecognitionStatus::Confirmed,
            subjects: vec![
                make_subject(0, BBox::new(0.1, 0.2, 0.4, 0.7)),
                make_subject(1, BBox::new(0.55, 0.25, 0.85, 0.75)),
                make_subject(11, BBox::new(0.92, 0.90, 0.98, 0.96)),
            ],
            ..Recognition::default()
        };

        let b64 = encode_annotated_png_b64(&img, &rec).expect("encode annotated jpeg");
        let bytes = BASE64.decode(b64).expect("decode base64");
        let decoded = image::load_from_memory(&bytes)
            .expect("decode jpeg")
            .to_rgb8();
        assert_eq!(decoded.dimensions(), (1000, 600));

        // #1 主框左上内侧应有金黄色角标底色且内部含深色字形像素（非纯灰背景）
        let mut has_primary_badge_bg = false;
        let mut has_primary_badge_ink = false;
        for y in 122..165 {
            for x in 102..160 {
                let p = decoded.get_pixel(x, y);
                if p[0] > 200 && p[1] > 150 && p[2] < 80 {
                    has_primary_badge_bg = true;
                }
                if p[0] < 50 && p[1] < 50 && p[2] < 50 {
                    has_primary_badge_ink = true;
                }
            }
        }
        assert!(has_primary_badge_bg, "missing #1 badge background");
        assert!(has_primary_badge_ink, "missing #1 badge text ink");

        // #2 次框左上内侧应有深底白字角标
        let mut has_secondary_badge_bg = false;
        let mut has_secondary_badge_ink = false;
        for y in 152..195 {
            for x in 552..610 {
                let p = decoded.get_pixel(x, y);
                if p[0] < 50 && p[1] < 55 && p[2] < 65 {
                    has_secondary_badge_bg = true;
                }
                if p[0] > 220 && p[1] > 220 && p[2] > 220 {
                    has_secondary_badge_ink = true;
                }
            }
        }
        assert!(has_secondary_badge_bg, "missing #2 badge background");
        assert!(has_secondary_badge_ink, "missing #2 badge text ink");
    }
}
