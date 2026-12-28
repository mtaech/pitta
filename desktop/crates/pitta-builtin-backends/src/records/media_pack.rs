//! 平台配图代表照缩图打包（供中国观鸟记录中心 / eBird 批量配图上传）。
//!
//! 特性：
//! - 按 `(日期, 物种)` 对连拍去重挑选识别置信度最高且可读的代表照（不做美学或锐度评分）；
//! - 使用 `image` crate 缩放长边至 `max_image_edge`（默认 1600px）并重新编码为纯净 RGB JPEG（质量默认 85），
//!   天然零原始 EXIF / GPS / 设备序列号元数据字节；
//! - 输出路径：`<dest_dir>/<YYYY-MM-DD>_<安全地点名>/<中文名或学名>_01.jpg`；
//! - 当开启 `fuzz_sensitive_coords` 且命中敏感鸟种（国家一/二级重点保护或 IUCN 受威胁种）时，
//!   子目录名自动隐去精确小地名，改用省市级行政区或仅保留日期。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;

use chrono::Datelike as _;
use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};

use super::geo;
use super::html_report::{
    HtmlReportObservation, extract_date, extract_timestamp_ms, strip_win_extended_prefix,
};
use super::species;

const DEFAULT_MEDIA_PACK_MAX_EDGE: u32 = 1600;
const MIN_MEDIA_PACK_EDGE: u32 = 240;
const MAX_MEDIA_PACK_EDGE: u32 = 4096;
const DEFAULT_MEDIA_PACK_JPEG_QUALITY: u8 = 85;
const MIN_MEDIA_PACK_JPEG_QUALITY: u8 = 40;
const MAX_MEDIA_PACK_JPEG_QUALITY: u8 = 98;
const BURST_WINDOW_MS: i64 = 2000;

fn default_max_image_edge() -> u32 {
    DEFAULT_MEDIA_PACK_MAX_EDGE
}

fn default_jpeg_quality() -> u8 {
    DEFAULT_MEDIA_PACK_JPEG_QUALITY
}

fn default_true() -> bool {
    true
}

/// 代表照缩图打包选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaPackOptions {
    /// 输出图片最大长边像素（默认 1600）
    #[serde(default = "default_max_image_edge")]
    pub max_image_edge: u32,
    /// 输出 JPEG 质量（默认 85）
    #[serde(default = "default_jpeg_quality")]
    pub jpeg_quality: u8,
    /// 是否对敏感鸟种自动隐去目录名中的精确小地名（默认 true）
    #[serde(default = "default_true")]
    pub fuzz_sensitive_coords: bool,
}

impl Default for MediaPackOptions {
    fn default() -> Self {
        Self {
            max_image_edge: DEFAULT_MEDIA_PACK_MAX_EDGE,
            jpeg_quality: DEFAULT_MEDIA_PACK_JPEG_QUALITY,
            fuzz_sensitive_coords: true,
        }
    }
}

/// 代表照缩图打包统计结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPackSummary {
    pub exported_files: usize,
    pub species_count: usize,
    pub dest_dir: String,
}

/// 按 `(日期, 物种)` 连拍去重并导出纯净无 EXIF 的代表照缩图包。
pub fn export_representative_media_pack(
    observations: &[HtmlReportObservation],
    opts: &MediaPackOptions,
    dest_dir: &Path,
) -> Result<MediaPackSummary, String> {
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("创建代表照导出目录失败 ({}): {e}", dest_dir.display()))?;

    let max_edge = opts
        .max_image_edge
        .clamp(MIN_MEDIA_PACK_EDGE, MAX_MEDIA_PACK_EDGE);
    let quality = opts
        .jpeg_quality
        .clamp(MIN_MEDIA_PACK_JPEG_QUALITY, MAX_MEDIA_PACK_JPEG_QUALITY);
    let idx = species::index();

    // 按 (日期, 归一化物种键) 归组
    let mut groups: BTreeMap<(String, String), Vec<&HtmlReportObservation>> = BTreeMap::new();
    for obs in observations {
        let raw_sci = obs.sci_name.trim();
        let raw_zh = obs.zh_name.as_deref().unwrap_or("").trim();
        let raw_en = obs.en_name.as_deref().unwrap_or("").trim();
        if raw_sci.is_empty() && raw_zh.is_empty() && raw_en.is_empty() {
            continue;
        }
        let date = resolve_observation_date(obs);
        let (_norm_cn, norm_sci, _norm_en, matched) = idx.normalize(raw_zh, raw_sci, raw_en);
        let species_key = if matched && !norm_sci.is_empty() {
            norm_sci.to_ascii_lowercase()
        } else if !raw_sci.is_empty() {
            raw_sci.to_ascii_lowercase()
        } else if !raw_zh.is_empty() {
            raw_zh.to_string()
        } else {
            raw_en.to_ascii_lowercase()
        };
        groups.entry((date, species_key)).or_default().push(obs);
    }

    let mut exported_files = 0usize;
    let mut exported_species: BTreeSet<String> = BTreeSet::new();
    let mut per_dir_species_seq: HashMap<(String, String), usize> = HashMap::new();

    for ((date, species_key), items) in groups {
        let raw_sci = items
            .iter()
            .map(|o| o.sci_name.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("");
        let raw_zh = items
            .iter()
            .filter_map(|o| o.zh_name.as_deref().map(str::trim))
            .find(|s| !s.is_empty())
            .unwrap_or("");
        let raw_en = items
            .iter()
            .filter_map(|o| o.en_name.as_deref().map(str::trim))
            .find(|s| !s.is_empty())
            .unwrap_or("");

        let (norm_cn, norm_sci, _norm_en, matched) = idx.normalize(raw_zh, raw_sci, raw_en);
        let species_stem_raw = if matched && !norm_cn.is_empty() {
            norm_cn.as_str()
        } else if !raw_zh.is_empty() {
            raw_zh
        } else if matched && !norm_sci.is_empty() {
            norm_sci.as_str()
        } else if !raw_sci.is_empty() {
            raw_sci
        } else {
            raw_en
        };
        let safe_species_stem = {
            let s = sanitize_path_component(species_stem_raw);
            if s.is_empty() {
                "bird".to_string()
            } else {
                s
            }
        };

        let is_sensitive = opts.fuzz_sensitive_coords
            && items.iter().any(|o| {
                idx.is_sensitive(
                    o.zh_name.as_deref().unwrap_or(""),
                    &o.sci_name,
                    o.en_name.as_deref().unwrap_or(""),
                    o.cn_protection.as_deref(),
                )
            });

        let clusters = cluster_bursts(&items, BURST_WINDOW_MS);
        for cluster in clusters {
            let Some((rep, img)) = pick_best_readable_in_cluster(&cluster) else {
                continue;
            };
            let jpeg_bytes = encode_clean_resized_jpeg(img, max_edge, quality)?;
            let sub_dir_name = build_subdir_name(&date, rep, is_sensitive);
            let sub_dir_path = dest_dir.join(&sub_dir_name);
            std::fs::create_dir_all(&sub_dir_path)
                .map_err(|e| format!("创建日期地点子目录失败 ({}): {e}", sub_dir_path.display()))?;

            let seq = per_dir_species_seq
                .entry((sub_dir_name, safe_species_stem.clone()))
                .or_insert(0);
            *seq += 1;
            let file_name = format!("{safe_species_stem}_{:02}.jpg", *seq);
            let out_path = sub_dir_path.join(file_name);
            std::fs::write(&out_path, jpeg_bytes)
                .map_err(|e| format!("写入代表照缩图失败 ({}): {e}", out_path.display()))?;

            exported_files += 1;
            exported_species.insert(species_key.clone());
        }
    }

    Ok(MediaPackSummary {
        exported_files,
        species_count: exported_species.len(),
        dest_dir: dest_dir.to_string_lossy().to_string(),
    })
}

fn resolve_observation_date(obs: &HtmlReportObservation) -> String {
    if let Some(d) = extract_date(obs) {
        return d;
    }
    if let Some(raw_path) = obs.photo_path.as_deref() {
        let cleaned = strip_win_extended_prefix(raw_path.trim());
        if !cleaned.is_empty()
            && let Ok(meta) = std::fs::metadata(cleaned)
            && meta.is_file()
            && let Ok(modified) = meta.modified()
        {
            let dt: chrono::DateTime<chrono::Local> = modified.into();
            return format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day());
        }
    }
    "1970-01-01".to_string()
}

fn cluster_bursts<'a>(
    items: &[&'a HtmlReportObservation],
    burst_gap_ms: i64,
) -> Vec<Vec<&'a HtmlReportObservation>> {
    let mut explicit_groups: BTreeMap<String, Vec<&'a HtmlReportObservation>> = BTreeMap::new();
    let mut with_ts: Vec<(i64, &'a HtmlReportObservation)> = Vec::new();
    let mut without_ts: Vec<&'a HtmlReportObservation> = Vec::new();

    for &obs in items {
        if let Some(gid) = obs
            .burst_group_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            explicit_groups
                .entry(gid.to_string())
                .or_default()
                .push(obs);
        } else if let Some(ts) = extract_timestamp_ms(obs) {
            with_ts.push((ts, obs));
        } else {
            without_ts.push(obs);
        }
    }

    let mut clusters: Vec<Vec<&'a HtmlReportObservation>> = explicit_groups.into_values().collect();

    with_ts.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.rel_path.cmp(&b.1.rel_path))
            .then_with(|| a.1.photo_path.cmp(&b.1.photo_path))
    });

    let mut cur_cluster: Vec<&'a HtmlReportObservation> = Vec::new();
    let mut prev_ts: Option<i64> = None;
    for (ts, obs) in with_ts {
        let same_burst = prev_ts.is_some_and(|p| (ts - p).abs() <= burst_gap_ms);
        if same_burst && !cur_cluster.is_empty() {
            cur_cluster.push(obs);
        } else {
            if !cur_cluster.is_empty() {
                clusters.push(std::mem::take(&mut cur_cluster));
            }
            cur_cluster.push(obs);
        }
        prev_ts = Some(ts);
    }
    if !cur_cluster.is_empty() {
        clusters.push(cur_cluster);
    }

    // 同日同种但未携带精确时分秒时间戳的记录归为一组代表候选
    if !without_ts.is_empty() {
        clusters.push(without_ts);
    }

    // 按每组最早时间稳定排序
    clusters.sort_by(|a, b| {
        let ta = a.iter().filter_map(|o| extract_timestamp_ms(o)).min();
        let tb = b.iter().filter_map(|o| extract_timestamp_ms(o)).min();
        ta.cmp(&tb).then_with(|| {
            let ra = a.first().map(|o| o.rel_path.as_str()).unwrap_or("");
            let rb = b.first().map(|o| o.rel_path.as_str()).unwrap_or("");
            ra.cmp(rb)
        })
    });
    clusters
}

/// 在连拍簇内按识别置信度从高到低挑选第一张实际可解码的照片（不做美学或锐度评分）。
fn pick_best_readable_in_cluster<'a>(
    cluster: &[&'a HtmlReportObservation],
) -> Option<(&'a HtmlReportObservation, DynamicImage)> {
    let mut sorted: Vec<&'a HtmlReportObservation> = cluster.to_vec();
    sorted.sort_by(|a, b| {
        let ca = a.confidence.unwrap_or(-1.0);
        let cb = b.confidence.unwrap_or(-1.0);
        cb.total_cmp(&ca)
            .then_with(|| extract_timestamp_ms(a).cmp(&extract_timestamp_ms(b)))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
            .then_with(|| a.photo_path.cmp(&b.photo_path))
    });
    for obs in sorted {
        if let Some(img) = decode_observation_image(obs) {
            return Some((obs, img));
        }
    }
    None
}

fn decode_observation_image(obs: &HtmlReportObservation) -> Option<DynamicImage> {
    if let Some(ref bytes) = obs.image_bytes
        && !bytes.is_empty()
        && let Ok(img) = image::load_from_memory(bytes)
    {
        return Some(img);
    }
    let raw_path = obs.photo_path.as_deref()?;
    let cleaned = strip_win_extended_prefix(raw_path.trim());
    if cleaned.is_empty() {
        return None;
    }
    image::open(cleaned).ok()
}

fn encode_clean_resized_jpeg(
    img: DynamicImage,
    max_edge: u32,
    quality: u8,
) -> Result<Vec<u8>, String> {
    let (w, h) = (img.width(), img.height());
    let resized = if w > max_edge || h > max_edge {
        img.resize(max_edge, max_edge, FilterType::Triangle)
    } else {
        img
    };
    let rgb = resized.to_rgb8();
    let mut buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(Cursor::new(&mut buf), quality);
    encoder
        .encode_image(&rgb)
        .map_err(|e| format!("编码代表照 JPEG 失败: {e}"))?;
    Ok(buf)
}

fn build_subdir_name(date: &str, obs: &HtmlReportObservation, fuzz_sensitive: bool) -> String {
    if fuzz_sensitive {
        let admin = geo::parse_admin_location(
            obs.location_name.as_deref(),
            obs.province.as_deref(),
            None,
        );
        if let Some(label) = admin.admin_label() {
            let safe = sanitize_path_component(&label);
            if !safe.is_empty() {
                return format!("{date}_{safe}");
            }
        }
        // 无省/市级行政区可提取时，仅用日期命名，绝不泄露具体小地名
        return date.to_string();
    }

    let raw_loc = obs
        .location_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            obs.province
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    if let Some(loc) = raw_loc {
        let safe = sanitize_path_component(loc);
        if !safe.is_empty() {
            return format!("{date}_{safe}");
        }
    }
    date.to_string()
}

/// 将任意地点或鸟名清洗为跨平台安全单级路径段（防路径穿越、非法文件名字符与空白折叠）。
fn sanitize_path_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        let is_bad = ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\u{00B7}'
            )
            || ch.is_whitespace();
        if is_bad {
            if !out.is_empty() && !prev_sep {
                out.push('_');
                prev_sep = true;
            }
        } else {
            out.push(ch);
            prev_sep = false;
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '.');
    trimmed.chars().take(80).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// 生成附带伪造 `APP1`（`0xFFE1` Exif + GPS 字节）的真实 JPEG，用于验证导出后零 EXIF/GPS 残留。
    fn make_jpeg_with_fake_exif_gps(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let mut img = RgbImage::new(width, height);
        for p in img.pixels_mut() {
            *p = Rgb(color);
        }
        let mut clean_jpeg = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(Cursor::new(&mut clean_jpeg), 92);
        enc.encode_image(&img).unwrap();
        assert_eq!(&clean_jpeg[0..2], &[0xFF, 0xD8]);

        // 在 SOI (0xFFD8) 后注入 APP1 (0xFFE1) Exif + GPS 敏感位置段
        let fake_app1_payload = b"Exif\0\0GPS_SECRET_32.0618_118.8524_CAMERA_SERIAL_998877";
        let seg_len = (fake_app1_payload.len() + 2) as u16;
        let mut with_exif = Vec::with_capacity(clean_jpeg.len() + fake_app1_payload.len() + 4);
        with_exif.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        with_exif.extend_from_slice(&seg_len.to_be_bytes());
        with_exif.extend_from_slice(fake_app1_payload);
        with_exif.extend_from_slice(&clean_jpeg[2..]);
        with_exif
    }

    fn contains_jpeg_app1_marker(jpeg: &[u8]) -> bool {
        if jpeg.len() < 4 || &jpeg[0..2] != &[0xFF, 0xD8] {
            return false;
        }
        let mut pos = 2usize;
        while pos + 1 < jpeg.len() {
            if jpeg[pos] != 0xFF {
                break;
            }
            while pos < jpeg.len() && jpeg[pos] == 0xFF {
                pos += 1;
            }
            if pos >= jpeg.len() {
                break;
            }
            let marker = jpeg[pos];
            pos += 1;
            if marker == 0xE1 {
                return true;
            }
            // SOS (0xDA) 或 EOI (0xD9) 后进入熵编码流或结束
            if marker == 0xDA || marker == 0xD9 {
                break;
            }
            if matches!(marker, 0xD0..=0xD8 | 0x01) {
                continue;
            }
            if pos + 2 > jpeg.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([jpeg[pos], jpeg[pos + 1]]) as usize;
            if seg_len < 2 || pos + seg_len > jpeg.len() {
                break;
            }
            pos += seg_len;
        }
        false
    }

    #[test]
    fn test_media_pack_burst_dedup_resize_zero_exif_and_sensitive_dir_privacy() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let dest_dir = dir.path().join("pack");
        std::fs::create_dir_all(&src_dir).unwrap();

        let low_conf_path = src_dir.join("kf_low.jpg");
        let high_conf_path = src_dir.join("kf_high.jpg");
        let eagle_city_path = src_dir.join("eagle_city.jpg");
        let eagle_secret_path = src_dir.join("eagle_secret.jpg");

        // 写入 2400x1800 并带伪造 EXIF+GPS 的原图
        std::fs::write(
            &low_conf_path,
            make_jpeg_with_fake_exif_gps(2400, 1800, [30, 60, 90]),
        )
        .unwrap();
        std::fs::write(
            &high_conf_path,
            make_jpeg_with_fake_exif_gps(2400, 1800, [210, 120, 40]),
        )
        .unwrap();
        std::fs::write(
            &eagle_city_path,
            make_jpeg_with_fake_exif_gps(2000, 1500, [80, 70, 60]),
        )
        .unwrap();
        std::fs::write(
            &eagle_secret_path,
            make_jpeg_with_fake_exif_gps(1800, 1200, [90, 90, 50]),
        )
        .unwrap();
        // 确认输入原图确实包含 APP1 EXIF 段与敏感字符串
        let orig_bytes = std::fs::read(&high_conf_path).unwrap();
        assert!(contains_jpeg_app1_marker(&orig_bytes));
        assert!(orig_bytes.windows(10).any(|w| w == b"GPS_SECRET"));

        let observations = vec![
            // 普通翠鸟连拍簇：3 帧（含 1 帧最高置信度但路径损坏不可读、1 帧次高可读 0.94、1 帧低置信度 0.71）
            HtmlReportObservation {
                photo_path: Some(src_dir.join("missing.jpg").to_string_lossy().to_string()),
                rel_path: "kf_00.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:30:00".into()),
                captured_ms: Some(1_765_697_400_000),
                location_name: Some("南京玄武湖东岸".into()),
                confidence: Some(0.99),
                ..Default::default()
            },
            HtmlReportObservation {
                photo_path: Some(low_conf_path.to_string_lossy().to_string()),
                rel_path: "kf_01.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:30:00".into()),
                captured_ms: Some(1_765_697_400_300),
                location_name: Some("南京玄武湖东岸".into()),
                confidence: Some(0.71),
                ..Default::default()
            },
            HtmlReportObservation {
                photo_path: Some(high_conf_path.to_string_lossy().to_string()),
                rel_path: "kf_02.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:30:01".into()),
                captured_ms: Some(1_765_697_400_700),
                location_name: Some("南京玄武湖东岸".into()),
                confidence: Some(0.94),
                ..Default::default()
            },
            // 敏感种 1（含省市 + 林区点位 -> 目录名仅保留省市）
            HtmlReportObservation {
                photo_path: Some(eagle_city_path.to_string_lossy().to_string()),
                rel_path: "eagle_1.jpg".into(),
                sci_name: "Aquila chrysaetos".into(),
                zh_name: Some("金雕".into()),
                observed_at: Some("2026-12-14 11:00:00".into()),
                captured_ms: Some(1_765_710_000_000),
                location_name: Some("江苏省 南京市 玄武区 紫金山深处林区".into()),
                confidence: Some(0.91),
                ..Default::default()
            },
            // 敏感种 2（无省市信息，仅有精确私密小地名 -> 目录名仅保留日期，绝不暴露小地名）
            HtmlReportObservation {
                photo_path: Some(eagle_secret_path.to_string_lossy().to_string()),
                rel_path: "spoonbill_1.jpg".into(),
                sci_name: "Platalea minor".into(),
                zh_name: Some("黑脸琵鹭".into()),
                observed_at: Some("2026-12-15 08:20:00".into()),
                captured_ms: Some(1_765_786_800_000),
                location_name: Some("隐秘芦苇荡三号桩".into()),
                confidence: Some(0.93),
                ..Default::default()
            },
        ];

        let opts = MediaPackOptions::default();
        assert_eq!(opts.max_image_edge, 1600);
        assert_eq!(opts.jpeg_quality, 85);
        assert!(opts.fuzz_sensitive_coords);

        let summary = export_representative_media_pack(&observations, &opts, &dest_dir).unwrap();
        assert_eq!(summary.exported_files, 3);
        assert_eq!(summary.species_count, 3);
        assert_eq!(summary.dest_dir, dest_dir.to_string_lossy());

        // 1. 普通翠鸟：目录保留安全地点名，且选出可读的最高置信度帧（暖橙色 [210, 120, 40]），缩放至长边 1600
        let kf_out = dest_dir.join("2026-12-14_南京玄武湖东岸/普通翠鸟_01.jpg");
        assert!(kf_out.is_file(), "应生成 {}", kf_out.display());
        let kf_bytes = std::fs::read(&kf_out).unwrap();
        assert!(
            !contains_jpeg_app1_marker(&kf_bytes),
            "重编码 JPEG 必须零 APP1/EXIF 段"
        );
        assert!(!kf_bytes.windows(4).any(|w| w == b"Exif"));
        assert!(!kf_bytes.windows(10).any(|w| w == b"GPS_SECRET"));

        let decoded_kf = image::load_from_memory(&kf_bytes).unwrap().to_rgb8();
        assert_eq!(decoded_kf.width(), 1600);
        assert_eq!(decoded_kf.height(), 1200);
        let center_px = decoded_kf.get_pixel(800, 600);
        assert!(
            center_px[0] > 180 && center_px[2] < 80,
            "应命中置信度 0.94 的可读暖色帧，实际像素={center_px:?}"
        );

        // 2. 金雕（有省市信息）：目录名仅含省市，不含 "紫金山深处林区"
        let eagle_out = dest_dir.join("2026-12-14_江苏省_南京市/金雕_01.jpg");
        assert!(eagle_out.is_file(), "应生成 {}", eagle_out.display());

        // 3. 黑脸琵鹭（无省市信息）：目录名仅含日期，绝不暴露 "隐秘芦苇荡三号桩"
        let sp_out = dest_dir.join("2026-12-15/黑脸琵鹭_01.jpg");
        assert!(sp_out.is_file(), "应生成 {}", sp_out.display());
    }
}
