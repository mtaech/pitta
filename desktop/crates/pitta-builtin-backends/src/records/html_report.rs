//! 单文件离线 HTML 观鸟行程报告生成器。
//!
//! 特性：
//! - 将一批观鸟照片/观测记录聚合成单个完全自包含的 `.html` 文件；
//! - 包含行程概览（日期范围、地点、鸟种数、个人新种/国家保护种统计）；
//! - 按鸟种分组展示卡片，并对同种连拍组自动去重挑选代表照（基于连拍组 ID 或时间窗与识别置信度，
//!   **不做美学评分或锐度评星**）；
//! - 图片经缩放重编码为 JPEG base64 后**直接内联在 `<img src="data:image/jpeg;base64,...">`**，
//!   不依赖 JavaScript、不依赖任何外部 CDN，确保微信/邮件/Quick Look 直接可见；
//! - 视觉干净克制：不使用中点 `·` 分隔，不添加冗余装饰文案。

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::Path;

use base64::Engine as _;
use chrono::NaiveDateTime;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};

use super::export::parse_observed_at;
use super::geo;
use super::species::{self, TaxonomyScheme};

const DEFAULT_MAX_IMAGE_EDGE: u32 = 960;
const MIN_IMAGE_EDGE: u32 = 240;
const MAX_IMAGE_EDGE: u32 = 1920;
const DEFAULT_JPEG_QUALITY: u8 = 82;
const MIN_JPEG_QUALITY: u8 = 40;
const MAX_JPEG_QUALITY: u8 = 95;
const DEFAULT_MAX_PHOTOS_PER_SPECIES: usize = 4;
const DEFAULT_BURST_GAP_MS: i64 = 2000;

fn default_max_image_edge() -> u32 {
    DEFAULT_MAX_IMAGE_EDGE
}

fn default_jpeg_quality() -> u8 {
    DEFAULT_JPEG_QUALITY
}

fn default_max_photos_per_species() -> usize {
    DEFAULT_MAX_PHOTOS_PER_SPECIES
}

fn default_burst_gap_ms() -> i64 {
    DEFAULT_BURST_GAP_MS
}

fn default_true() -> bool {
    true
}

/// 单条观鸟照片/观测输入。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HtmlReportObservation {
    /// 照片磁盘绝对路径（若存在且可读，将缩放编码为 JPEG base64 直接内联）
    #[serde(default)]
    pub photo_path: Option<String>,
    /// 可选：已加载的图像字节（优先于 `photo_path`，便于测试与内存直传）
    #[serde(skip)]
    pub image_bytes: Option<Vec<u8>>,
    /// 相对路径或文件名（用于稳定排序与去重兜底）
    #[serde(default)]
    pub rel_path: String,
    /// 拉丁学名
    #[serde(default)]
    pub sci_name: String,
    /// 中文名
    #[serde(default)]
    pub zh_name: Option<String>,
    /// 英文名（可选，缺省时从离线名录自动补全）
    #[serde(default)]
    pub en_name: Option<String>,
    /// 观测时间（支持 EXIF / ISO / YYYY-MM-DD）
    #[serde(default)]
    pub observed_at: Option<String>,
    /// 拍摄时间（Unix 毫秒，用于连拍自动归组去重）
    #[serde(default)]
    pub captured_ms: Option<i64>,
    /// 显式连拍组 ID（提供时优先按此去重；否则按同种时间窗归组）
    #[serde(default)]
    pub burst_group_id: Option<String>,
    /// 地点名称
    #[serde(default)]
    pub location_name: Option<String>,
    /// 省份
    #[serde(default)]
    pub province: Option<String>,
    /// 纬度
    #[serde(default)]
    pub lat: Option<f64>,
    /// 经度
    #[serde(default)]
    pub lng: Option<f64>,
    /// 个体数（默认 1）
    #[serde(default)]
    pub count: Option<u32>,
    /// 是否个人新种（lifer）
    #[serde(default)]
    pub is_lifer: bool,
    /// 国家重点保护级别（可选，缺省时按离线名录自动补齐）
    #[serde(default)]
    pub cn_protection: Option<String>,
    /// 物种识别置信度（0.0..=1.0，仅用于在连拍组内挑选更可靠的识别代表帧）
    #[serde(default)]
    pub confidence: Option<f32>,
    /// 备注
    #[serde(default)]
    pub notes: Option<String>,
}

/// HTML 行程报告生成选项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HtmlReportOptions {
    /// 报告标题（留空时自动生成）
    #[serde(default)]
    pub title: Option<String>,
    /// 鸟名显示体系
    #[serde(default)]
    pub scheme: TaxonomyScheme,
    /// 内联照片最大长边像素（默认 960，范围 240..=1920）
    #[serde(default = "default_max_image_edge")]
    pub max_image_edge: u32,
    /// JPEG 压缩质量（默认 82，范围 40..=95）
    #[serde(default = "default_jpeg_quality")]
    pub jpeg_quality: u8,
    /// 每个鸟种卡片最多展示的去重后代表照数（默认 4）
    #[serde(default = "default_max_photos_per_species")]
    pub max_photos_per_species: usize,
    /// 同物种连拍去重时间窗（毫秒，默认 2000）
    #[serde(default = "default_burst_gap_ms")]
    pub burst_gap_ms: i64,
    /// 是否对敏感鸟种（国家一/二级重点保护或 IUCN 受威胁物种）自动模糊位置（默认 true）
    #[serde(default = "default_true")]
    pub fuzz_sensitive_coords: bool,
}

impl Default for HtmlReportOptions {
    fn default() -> Self {
        Self {
            title: None,
            scheme: TaxonomyScheme::Default,
            max_image_edge: DEFAULT_MAX_IMAGE_EDGE,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            max_photos_per_species: DEFAULT_MAX_PHOTOS_PER_SPECIES,
            burst_gap_ms: DEFAULT_BURST_GAP_MS,
            fuzz_sensitive_coords: true,
        }
    }
}

/// HTML 行程报告统计摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlReportSummary {
    pub title: String,
    pub date_range: String,
    pub locations: Vec<String>,
    pub species_count: usize,
    pub observation_count: usize,
    pub lifer_count: usize,
    pub protected_species_count: usize,
    pub class1_count: usize,
    pub class2_count: usize,
    pub embedded_photo_count: usize,
    pub deduplicated_burst_count: usize,
}

/// HTML 行程报告生成结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HtmlReportResult {
    pub html: String,
    pub summary: HtmlReportSummary,
}

/// 默认报告文件名。
pub fn default_report_file_name(today_ymd: &str) -> String {
    format!("观鸟行程报告_{today_ymd}.html")
}

/// 生成单文件离线 HTML 观鸟行程报告，并直接写入目标路径。
pub fn generate_html_report_to_file(
    observations: &[HtmlReportObservation],
    options: &HtmlReportOptions,
    output_path: &Path,
) -> Result<HtmlReportSummary, std::io::Error> {
    let result = generate_html_report(observations, options);
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_path, result.html.as_bytes())?;
    Ok(result.summary)
}

#[derive(Debug, Clone)]
struct EmbeddedPhoto {
    data_uri: String,
    caption: String,
    alt: String,
}

struct SpeciesCard {
    taxon_order: f64,
    display_name: String,
    scientific_name: String,
    secondary_name: Option<String>,
    order_family: String,
    is_lifer: bool,
    cn_protection: Option<String>,
    iucn: Option<String>,
    sensitive_location_fuzzed: bool,
    total_count: u32,
    record_count: usize,
    dates: BTreeSet<String>,
    locations: BTreeSet<String>,
    notes: Vec<String>,
    photos: Vec<EmbeddedPhoto>,
}

/// 生成单文件离线 HTML 观鸟行程报告。
pub fn generate_html_report(
    observations: &[HtmlReportObservation],
    options: &HtmlReportOptions,
) -> HtmlReportResult {
    let idx = species::index();
    let max_edge = options.max_image_edge.clamp(MIN_IMAGE_EDGE, MAX_IMAGE_EDGE);
    let quality = options
        .jpeg_quality
        .clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
    let max_photos = options.max_photos_per_species.max(1);
    let burst_gap_ms = options.burst_gap_ms.max(0);

    let mut all_dates: BTreeSet<String> = BTreeSet::new();
    let mut all_locations: BTreeSet<String> = BTreeSet::new();
    let mut groups: BTreeMap<String, Vec<&HtmlReportObservation>> = BTreeMap::new();
    let mut valid_observation_count = 0usize;

    for obs in observations {
        let raw_sci = obs.sci_name.trim();
        let raw_zh = obs.zh_name.as_deref().unwrap_or("").trim();
        let raw_en = obs.en_name.as_deref().unwrap_or("").trim();
        if raw_sci.is_empty() && raw_zh.is_empty() && raw_en.is_empty() {
            continue;
        }
        valid_observation_count += 1;

        if let Some(date) = extract_date(obs) {
            all_dates.insert(date);
        }
        let obs_sensitive = options.fuzz_sensitive_coords
            && idx.is_sensitive(raw_zh, raw_sci, raw_en, obs.cn_protection.as_deref());
        let resolved_loc = if obs_sensitive {
            geo::coarsen_location_if_detailed(
                obs.location_name.as_deref(),
                obs.province.as_deref(),
                None,
            )
            .0
        } else {
            clean_location(obs)
        };
        if let Some(loc) = resolved_loc {
            all_locations.insert(loc);
        }

        let (_norm_cn, norm_sci, _norm_en, matched) = idx.normalize(raw_zh, raw_sci, raw_en);
        let group_key = if matched && !norm_sci.is_empty() {
            norm_sci.to_ascii_lowercase()
        } else if !raw_sci.is_empty() {
            raw_sci.to_ascii_lowercase()
        } else if !raw_zh.is_empty() {
            raw_zh.to_string()
        } else {
            raw_en.to_ascii_lowercase()
        };
        groups.entry(group_key).or_default().push(obs);
    }

    let mut cards: Vec<SpeciesCard> = Vec::with_capacity(groups.len());
    let mut lifer_count = 0usize;
    let mut class1_count = 0usize;
    let mut class2_count = 0usize;
    let mut embedded_photo_count = 0usize;
    let mut deduplicated_burst_count = 0usize;

    for (_group_key, items) in groups {
        let first = items[0];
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

        let lookup_key = if !raw_sci.is_empty() {
            raw_sci
        } else if !raw_zh.is_empty() {
            raw_zh
        } else {
            raw_en
        };
        let detail = idx.detail(lookup_key, options.scheme);

        let scientific_name = detail
            .as_ref()
            .map(|d| d.scheme_scientific_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| raw_sci.to_string());

        let display_name = detail
            .as_ref()
            .map(|d| d.display_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if !raw_zh.is_empty() {
                    raw_zh.to_string()
                } else if !raw_en.is_empty() {
                    raw_en.to_string()
                } else {
                    raw_sci.to_string()
                }
            });

        let secondary_name = match options.scheme {
            TaxonomyScheme::Default => detail
                .as_ref()
                .map(|d| d.en_name.clone())
                .filter(|s| !s.is_empty() && s != &display_name)
                .or_else(|| {
                    (!raw_en.is_empty() && raw_en != display_name).then(|| raw_en.to_string())
                }),
            TaxonomyScheme::ScientificOnly => detail
                .as_ref()
                .map(|d| d.zh_name.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| (!raw_zh.is_empty()).then(|| raw_zh.to_string())),
            TaxonomyScheme::AviList2025
            | TaxonomyScheme::ClementsEbird
            | TaxonomyScheme::BirdLife => detail
                .as_ref()
                .map(|d| d.zh_name.clone())
                .filter(|s| !s.is_empty() && s != &display_name)
                .or_else(|| {
                    (!raw_zh.is_empty() && raw_zh != display_name).then(|| raw_zh.to_string())
                }),
        };

        let order_family = detail
            .as_ref()
            .map(|d| match (d.order_zh.is_empty(), d.family_zh.is_empty()) {
                (false, false) => format!("{} / {}", d.order_zh, d.family_zh),
                (false, true) => d.order_zh.clone(),
                (true, false) => d.family_zh.clone(),
                (true, true) => String::new(),
            })
            .unwrap_or_default();

        let taxon_order = detail
            .as_ref()
            .and_then(|d| idx.taxon_order(&d.scientific_name))
            .unwrap_or(f64::MAX);

        let is_lifer = items.iter().any(|o| o.is_lifer);
        if is_lifer {
            lifer_count += 1;
        }

        let cn_protection = items
            .iter()
            .filter_map(|o| o.cn_protection.as_deref().map(str::trim))
            .find(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| detail.as_ref().and_then(|d| d.cn_protection.clone()));
        if let Some(ref prot) = cn_protection {
            if prot.contains("一级") {
                class1_count += 1;
            } else if prot.contains("二级") {
                class2_count += 1;
            }
        }

        let iucn = detail.as_ref().and_then(|d| d.iucn.clone());
        let card_is_sensitive = options.fuzz_sensitive_coords
            && (cn_protection
                .as_deref()
                .is_some_and(species::is_protected_cn_level)
                || iucn.as_deref().is_some_and(species::is_threatened_iucn)
                || items.iter().any(|o| {
                    idx.is_sensitive(
                        o.zh_name.as_deref().unwrap_or(""),
                        &o.sci_name,
                        o.en_name.as_deref().unwrap_or(""),
                        o.cn_protection.as_deref(),
                    )
                }));

        let mut dates = BTreeSet::new();
        let mut locations = BTreeSet::new();
        let mut notes = Vec::new();
        let mut total_count = 0u32;
        let mut sensitive_location_fuzzed = false;

        for obs in &items {
            if let Some(date) = extract_date(obs) {
                dates.insert(date);
            }
            if card_is_sensitive {
                let (loc_opt, was_coarsened) = geo::coarsen_location_if_detailed(
                    obs.location_name.as_deref(),
                    obs.province.as_deref(),
                    None,
                );
                if was_coarsened || obs.lat.is_some() || obs.lng.is_some() {
                    sensitive_location_fuzzed = true;
                }
                if let Some(loc) = loc_opt {
                    locations.insert(loc);
                }
            } else if let Some(loc) = clean_location(obs) {
                locations.insert(loc);
            }
            if let Some(note) = obs
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && !notes.iter().any(|n| n == note)
            {
                notes.push(note.to_string());
            }
            total_count = total_count.saturating_add(obs.count.unwrap_or(1).max(1));
        }

        // 按连拍组去重选代表照
        let (reps, collapsed) = deduplicate_bursts(&items, burst_gap_ms);
        deduplicated_burst_count += collapsed;

        let mut photos = Vec::new();
        for rep in select_representative_subset(&reps, max_photos) {
            if let Some(data_uri) = encode_observation_jpeg_data_uri(rep, max_edge, quality) {
                let caption = build_photo_caption(rep, card_is_sensitive);
                let alt = if !display_name.is_empty() {
                    display_name.clone()
                } else {
                    first.rel_path.clone()
                };
                photos.push(EmbeddedPhoto {
                    data_uri,
                    caption,
                    alt,
                });
            }
        }
        embedded_photo_count += photos.len();

        cards.push(SpeciesCard {
            taxon_order,
            display_name,
            scientific_name,
            secondary_name,
            order_family,
            is_lifer,
            cn_protection,
            iucn,
            sensitive_location_fuzzed,
            total_count,
            record_count: items.len(),
            dates,
            locations,
            notes,
            photos,
        });
    }

    cards.sort_by(|a, b| {
        a.taxon_order
            .total_cmp(&b.taxon_order)
            .then_with(|| a.scientific_name.cmp(&b.scientific_name))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    let date_range = match (all_dates.first(), all_dates.last()) {
        (Some(start), Some(end)) if start == end => start.clone(),
        (Some(start), Some(end)) => format!("{start} 至 {end}"),
        _ => "未记录日期".to_string(),
    };

    let title = options
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if all_dates.is_empty() {
                "观鸟行程报告".to_string()
            } else {
                format!("观鸟行程报告 {date_range}")
            }
        });

    let locations: Vec<String> = all_locations.into_iter().collect();
    let protected_species_count = class1_count + class2_count;

    let summary = HtmlReportSummary {
        title,
        date_range,
        locations,
        species_count: cards.len(),
        observation_count: valid_observation_count,
        lifer_count,
        protected_species_count,
        class1_count,
        class2_count,
        embedded_photo_count,
        deduplicated_burst_count,
    };

    let any_sensitive_fuzzed = cards.iter().any(|c| c.sensitive_location_fuzzed);
    let html = render_html(&summary, &cards, any_sensitive_fuzzed);
    HtmlReportResult { html, summary }
}

fn clean_location(obs: &HtmlReportObservation) -> Option<String> {
    obs.location_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            obs.province
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

pub(crate) fn extract_date(obs: &HtmlReportObservation) -> Option<String> {
    if let Some(raw) = obs.observed_at.as_deref()
        && let Some((date, _)) = parse_observed_at(raw)
    {
        return Some(date);
    }
    if let Some(ms) = obs.captured_ms
        && let Some(dt) = chrono::DateTime::from_timestamp_millis(ms)
    {
        return Some(dt.format("%Y-%m-%d").to_string());
    }
    None
}

pub(crate) fn extract_timestamp_ms(obs: &HtmlReportObservation) -> Option<i64> {
    if let Some(ms) = obs.captured_ms {
        return Some(ms);
    }
    let raw = obs.observed_at.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp_millis());
    }
    for fmt in [
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some(dt.and_utc().timestamp_millis());
        }
    }
    None
}

fn has_photo_source(obs: &HtmlReportObservation) -> bool {
    if obs.image_bytes.as_ref().is_some_and(|b| !b.is_empty()) {
        return true;
    }
    obs.photo_path
        .as_deref()
        .map(str::trim)
        .is_some_and(|p| !p.is_empty() && Path::new(p).is_file())
}

/// 将同一鸟种的观测按连拍组去重，返回（代表观测列表, 被合并的连拍帧数）。
fn deduplicate_bursts<'a>(
    items: &[&'a HtmlReportObservation],
    burst_gap_ms: i64,
) -> (Vec<&'a HtmlReportObservation>, usize) {
    let mut explicit_groups: BTreeMap<String, Vec<&'a HtmlReportObservation>> = BTreeMap::new();
    let mut ungrouped: Vec<&'a HtmlReportObservation> = Vec::new();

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
        } else {
            ungrouped.push(obs);
        }
    }

    let mut clusters: Vec<Vec<&'a HtmlReportObservation>> = explicit_groups.into_values().collect();

    // 对未带显式连拍组 ID 的观测，按拍摄时间戳聚类（同物种间隔 <= burst_gap_ms 视为同一连拍组）
    ungrouped.sort_by(|a, b| {
        extract_timestamp_ms(a)
            .cmp(&extract_timestamp_ms(b))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
            .then_with(|| a.photo_path.cmp(&b.photo_path))
    });

    let mut current_cluster: Vec<&'a HtmlReportObservation> = Vec::new();
    let mut prev_ms: Option<i64> = None;

    for obs in ungrouped {
        let cur_ms = extract_timestamp_ms(obs);
        let same_burst = match (prev_ms, cur_ms) {
            (Some(p), Some(c)) if burst_gap_ms > 0 => (c - p).abs() <= burst_gap_ms,
            _ => false,
        };
        if same_burst && !current_cluster.is_empty() {
            current_cluster.push(obs);
        } else {
            if !current_cluster.is_empty() {
                clusters.push(std::mem::take(&mut current_cluster));
            }
            current_cluster.push(obs);
        }
        prev_ms = cur_ms;
    }
    if !current_cluster.is_empty() {
        clusters.push(current_cluster);
    }

    let mut collapsed = 0usize;
    let mut reps = Vec::with_capacity(clusters.len());
    for cluster in clusters {
        if cluster.len() > 1 {
            collapsed += cluster.len() - 1;
        }
        if let Some(best) = pick_cluster_representative(&cluster) {
            reps.push(best);
        }
    }

    reps.sort_by(|a, b| {
        extract_timestamp_ms(a)
            .cmp(&extract_timestamp_ms(b))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    (reps, collapsed)
}

/// 在单个连拍组内挑选代表照：
/// 1. 优先可内联照片；
/// 2. 其次按物种识别置信度择优（仅保障物种识别可靠，绝不做美学或锐度评分）；
/// 3. 并列时按最早拍摄时间与稳定相对路径决胜。
fn pick_cluster_representative<'a>(
    cluster: &[&'a HtmlReportObservation],
) -> Option<&'a HtmlReportObservation> {
    cluster.iter().copied().min_by(|a, b| {
        let a_has = has_photo_source(a);
        let b_has = has_photo_source(b);
        b_has
            .cmp(&a_has)
            .then_with(|| {
                let ca = a.confidence.unwrap_or(-1.0);
                let cb = b.confidence.unwrap_or(-1.0);
                cb.total_cmp(&ca)
            })
            .then_with(|| extract_timestamp_ms(a).cmp(&extract_timestamp_ms(b)))
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    })
}

fn select_representative_subset<'a>(
    reps: &[&'a HtmlReportObservation],
    max_photos: usize,
) -> Vec<&'a HtmlReportObservation> {
    let with_photos: Vec<&'a HtmlReportObservation> = reps
        .iter()
        .copied()
        .filter(|o| has_photo_source(o))
        .collect();
    if with_photos.len() <= max_photos {
        return with_photos;
    }
    // 均匀跨时间抽样，覆盖该鸟种在行程中的不同目击时段
    let mut picked = Vec::with_capacity(max_photos);
    let last_idx = with_photos.len() - 1;
    if max_photos == 1 {
        picked.push(with_photos[0]);
        return picked;
    }
    for i in 0..max_photos {
        let idx = (i * last_idx) / (max_photos - 1);
        picked.push(with_photos[idx]);
    }
    picked
}

fn encode_observation_jpeg_data_uri(
    obs: &HtmlReportObservation,
    max_edge: u32,
    quality: u8,
) -> Option<String> {
    let img = if let Some(ref bytes) = obs.image_bytes {
        image::load_from_memory(bytes).ok()?
    } else {
        let raw_path = obs.photo_path.as_deref()?;
        let cleaned = strip_win_extended_prefix(raw_path.trim());
        if cleaned.is_empty() {
            return None;
        }
        image::open(cleaned).ok()?
    };

    let (w, h) = (img.width(), img.height());
    let resized = if w > max_edge || h > max_edge {
        img.resize(max_edge, max_edge, FilterType::Triangle)
    } else {
        img
    };
    let rgb = resized.to_rgb8();
    let mut jpeg_buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(Cursor::new(&mut jpeg_buf), quality);
    encoder.encode_image(&rgb).ok()?;

    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg_buf);
    Some(format!("data:image/jpeg;base64,{b64}"))
}

pub(crate) fn strip_win_extended_prefix(path: &str) -> &str {
    path.strip_prefix(r"\\?\").unwrap_or(path)
}

fn build_photo_caption(obs: &HtmlReportObservation, fuzz_sensitive: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(raw) = obs.observed_at.as_deref()
        && let Some((date, minute)) = parse_observed_at(raw)
    {
        if let Some(m) = minute {
            parts.push(format!("{date} {:02}:{:02}", m / 60, m % 60));
        } else {
            parts.push(date);
        }
    } else if let Some(date) = extract_date(obs) {
        parts.push(date);
    }
    let loc_opt = if fuzz_sensitive {
        geo::coarsen_location_if_detailed(
            obs.location_name.as_deref(),
            obs.province.as_deref(),
            None,
        )
        .0
    } else {
        clean_location(obs)
    };
    if let Some(loc) = loc_opt {
        parts.push(loc);
    }
    parts.join(" / ")
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn render_html(
    summary: &HtmlReportSummary,
    cards: &[SpeciesCard],
    any_sensitive_fuzzed: bool,
) -> String {
    let mut html = String::with_capacity(4096 + cards.len() * 1024);
    html.push_str("<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    html.push_str("<title>");
    html.push_str(&escape_html(&summary.title));
    html.push_str("</title>\n<style>\n");
    html.push_str(REPORT_CSS);
    html.push_str("\n</style>\n</head>\n<body>\n<main class=\"page\">\n");

    // 行程概览头
    html.push_str("<header class=\"overview\">\n<h1>");
    html.push_str(&escape_html(&summary.title));
    html.push_str("</h1>\n<div class=\"meta-line\">");
    html.push_str("<span>");
    html.push_str(&escape_html(&summary.date_range));
    html.push_str("</span>");
    if !summary.locations.is_empty() {
        html.push_str("<span class=\"sep\">/</span><span>");
        html.push_str(&escape_html(&summary.locations.join(" / ")));
        html.push_str("</span>");
    }
    if any_sensitive_fuzzed {
        html.push_str("<span class=\"sep\">/</span><span class=\"privacy-note\">敏感物种位置已模糊</span>");
    }
    html.push_str("</div>\n<section class=\"stats\" aria-label=\"行程统计\">\n");
    push_stat(&mut html, "鸟种数", &summary.species_count.to_string());
    push_stat(&mut html, "个人新种", &summary.lifer_count.to_string());
    push_stat(
        &mut html,
        "国家保护种",
        &summary.protected_species_count.to_string(),
    );
    push_stat(
        &mut html,
        "观测记录",
        &summary.observation_count.to_string(),
    );
    push_stat(
        &mut html,
        "代表照片",
        &summary.embedded_photo_count.to_string(),
    );
    html.push_str("</section>\n</header>\n");

    // 鸟种分组卡片列表
    if cards.is_empty() {
        html.push_str("<section class=\"empty\">暂无观鸟记录</section>\n");
    } else {
        html.push_str("<section class=\"species-list\" aria-label=\"鸟种清单\">\n");
        for card in cards {
            html.push_str(
                "<article class=\"card\">\n<div class=\"card-head\">\n<div class=\"titles\">\n<h2>",
            );
            html.push_str(&escape_html(&card.display_name));
            html.push_str("</h2>\n");
            if !card.scientific_name.is_empty() && card.scientific_name != card.display_name {
                html.push_str("<span class=\"sci\">");
                html.push_str(&escape_html(&card.scientific_name));
                html.push_str("</span>\n");
            }
            if let Some(ref secondary) = card.secondary_name {
                html.push_str("<span class=\"sub-name\">");
                html.push_str(&escape_html(secondary));
                html.push_str("</span>\n");
            }
            html.push_str("</div>\n<div class=\"badges\">\n");
            if card.is_lifer {
                html.push_str("<span class=\"badge badge-lifer\">个人新种</span>");
            }
            if let Some(ref prot) = card.cn_protection {
                let cls = if prot.contains("一级") {
                    "badge badge-prot1"
                } else {
                    "badge badge-prot2"
                };
                html.push_str("<span class=\"");
                html.push_str(cls);
                html.push_str("\">");
                html.push_str(&escape_html(prot));
                html.push_str("</span>");
            }
            if let Some(ref iucn) = card.iucn
                && matches!(iucn.as_str(), "CR" | "EN" | "VU" | "EW" | "EX" | "NT")
            {
                html.push_str("<span class=\"badge badge-iucn\">IUCN ");
                html.push_str(&escape_html(iucn));
                html.push_str("</span>");
            }
            if card.sensitive_location_fuzzed {
                html.push_str("<span class=\"badge badge-privacy\">敏感物种位置已模糊</span>");
            }
            html.push_str("</div>\n</div>\n");

            // 分类与记录信息行
            let mut info_parts: Vec<String> = Vec::new();
            if !card.order_family.is_empty() {
                info_parts.push(card.order_family.clone());
            }
            info_parts.push(format!("数量 {}", card.total_count));
            if card.record_count > 1 {
                info_parts.push(format!("{} 条记录", card.record_count));
            }
            if !card.dates.is_empty() {
                let date_text = if card.dates.len() == 1 {
                    card.dates.first().cloned().unwrap_or_default()
                } else {
                    format!(
                        "{} 至 {}",
                        card.dates.first().map(String::as_str).unwrap_or(""),
                        card.dates.last().map(String::as_str).unwrap_or("")
                    )
                };
                info_parts.push(date_text);
            }
            if !card.locations.is_empty() {
                let locs: Vec<&str> = card.locations.iter().map(String::as_str).collect();
                info_parts.push(locs.join(" / "));
            }
            html.push_str("<div class=\"card-meta\">");
            html.push_str(&escape_html(&info_parts.join(" / ")));
            html.push_str("</div>\n");

            if !card.photos.is_empty() {
                html.push_str("<div class=\"photos\">\n");
                for photo in &card.photos {
                    html.push_str("<figure class=\"photo\">\n<img src=\"");
                    html.push_str(&photo.data_uri);
                    html.push_str("\" alt=\"");
                    html.push_str(&escape_html(&photo.alt));
                    html.push_str("\">\n");
                    if !photo.caption.is_empty() {
                        html.push_str("<figcaption>");
                        html.push_str(&escape_html(&photo.caption));
                        html.push_str("</figcaption>\n");
                    }
                    html.push_str("</figure>\n");
                }
                html.push_str("</div>\n");
            }

            if !card.notes.is_empty() {
                html.push_str("<p class=\"notes\">");
                html.push_str(&escape_html(&card.notes.join(" / ")));
                html.push_str("</p>\n");
            }
            html.push_str("</article>\n");
        }
        html.push_str("</section>\n");
    }

    html.push_str("</main>\n</body>\n</html>\n");
    html
}

fn push_stat(html: &mut String, label: &str, value: &str) {
    html.push_str("<div class=\"stat\"><span class=\"stat-value\">");
    html.push_str(&escape_html(value));
    html.push_str("</span><span class=\"stat-label\">");
    html.push_str(&escape_html(label));
    html.push_str("</span></div>\n");
}

const REPORT_CSS: &str = r#":root {
  color-scheme: light dark;
  --bg: #fafafa;
  --surface: #ffffff;
  --text: #18181b;
  --muted: #64748b;
  --border: rgba(24, 24, 27, 0.12);
  --accent: #0f766e;
  --accent-bg: rgba(15, 118, 110, 0.10);
  --prot1: #b91c1c;
  --prot1-bg: rgba(185, 28, 28, 0.10);
  --prot2: #b45309;
  --prot2-bg: rgba(180, 83, 9, 0.10);
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #111315;
    --surface: #181b1f;
    --text: #f1f5f9;
    --muted: #94a3b8;
    --border: rgba(241, 245, 249, 0.14);
    --accent: #2dd4bf;
    --accent-bg: rgba(45, 212, 191, 0.14);
    --prot1: #f87171;
    --prot1-bg: rgba(248, 113, 113, 0.16);
    --prot2: #fbbf24;
    --prot2-bg: rgba(251, 191, 36, 0.16);
  }
}
* { box-sizing: border-box; }
body {
  margin: 0;
  background: var(--bg);
  color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
  font-size: 13px;
  line-height: 1.5;
}
.page {
  max-width: 1040px;
  margin: 0 auto;
  padding: 24px 16px 40px;
}
.overview {
  padding-bottom: 16px;
  border-bottom: 0.5px solid var(--border);
  margin-bottom: 20px;
}
.overview h1 {
  margin: 0 0 6px;
  font-size: 18px;
  font-weight: 600;
}
.meta-line {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  color: var(--muted);
  font-size: 12px;
}
.sep { opacity: 0.6; }
.stats {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(112px, 1fr));
  gap: 10px;
  margin-top: 14px;
}
.stat {
  background: var(--surface);
  border: 0.5px solid var(--border);
  border-radius: 4px;
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.stat-value {
  font-size: 16px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}
.stat-label {
  font-size: 12px;
  color: var(--muted);
}
.species-list {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.card {
  background: var(--surface);
  border: 0.5px solid var(--border);
  border-radius: 4px;
  padding: 14px;
  break-inside: avoid;
}
.card-head {
  display: flex;
  justify-content: space-between;
  align-items: baseline;
  flex-wrap: wrap;
  gap: 8px;
}
.titles {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 8px;
}
.titles h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
}
.sci {
  font-style: italic;
  color: var(--muted);
  font-size: 12px;
}
.sub-name {
  color: var(--muted);
  font-size: 12px;
}
.badges {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.badge {
  font-size: 12px;
  padding: 1px 6px;
  border-radius: 3px;
}
.badge-lifer { color: var(--accent); background: var(--accent-bg); }
.badge-prot1 { color: var(--prot1); background: var(--prot1-bg); }
.badge-prot2 { color: var(--prot2); background: var(--prot2-bg); }
.badge-iucn { color: var(--muted); border: 0.5px solid var(--border); }
.badge-privacy { color: var(--muted); border: 0.5px solid var(--border); }
.privacy-note { color: var(--muted); }
.card-meta {
  margin-top: 6px;
  color: var(--muted);
  font-size: 12px;
}
.photos {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
  gap: 10px;
  margin-top: 12px;
}
.photo {
  margin: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.photo img {
  width: 100%;
  height: auto;
  display: block;
  border-radius: 3px;
  background: var(--bg);
}
.photo figcaption {
  font-size: 12px;
  color: var(--muted);
}
.notes {
  margin: 10px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.empty {
  padding: 24px 0;
  color: var(--muted);
}
@media print {
  body { background: #ffffff; color: #000000; }
  .page { max-width: none; padding: 0; }
  .card { break-inside: avoid; }
}"#;

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn make_png_bytes(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
        let mut img = RgbImage::new(width, height);
        for p in img.pixels_mut() {
            *p = Rgb(color);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn test_generate_html_report_inlines_jpeg_base64_and_no_js_or_cdn() {
        let img1 = make_png_bytes(1600, 1200, [40, 120, 180]);
        let img2 = make_png_bytes(800, 600, [180, 110, 40]);

        let observations = vec![
            HtmlReportObservation {
                image_bytes: Some(img1),
                rel_path: "kf_01.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026:12:14 07:30:00".into()),
                captured_ms: Some(1_765_697_400_000),
                location_name: Some("南京玄武湖".into()),
                is_lifer: true,
                confidence: Some(0.92),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(img2),
                rel_path: "spoonbill_01.jpg".into(),
                sci_name: "Platalea minor".into(),
                zh_name: Some("黑脸琵鹭".into()),
                observed_at: Some("2026:12:15 09:10:00".into()),
                captured_ms: Some(1_765_789_800_000),
                location_name: Some("盐城湿地".into()),
                is_lifer: true,
                confidence: Some(0.95),
                ..Default::default()
            },
        ];

        let res = generate_html_report(&observations, &HtmlReportOptions::default());
        assert_eq!(res.summary.species_count, 2);
        assert_eq!(res.summary.lifer_count, 2);
        assert_eq!(res.summary.protected_species_count, 1);
        assert_eq!(res.summary.class1_count, 1);
        assert_eq!(res.summary.embedded_photo_count, 2);
        assert_eq!(res.summary.date_range, "2026-12-14 至 2026-12-15");

        // 关键约束校验：直嵌 JPEG base64、无 JS、无外部 CDN、无中点 ·
        assert!(res.html.contains("<img src=\"data:image/jpeg;base64,"));
        assert!(!res.html.contains("<script"));
        assert!(!res.html.contains("http://"));
        assert!(!res.html.contains("https://"));
        assert!(!res.html.contains('·'), "HTML 报告不得包含中点 ·");
        assert!(res.html.contains("普通翠鸟"));
        assert!(res.html.contains("黑脸琵鹭"));
        assert!(res.html.contains("国家一级"));
    }

    #[test]
    fn test_burst_deduplication_picks_single_representative_per_burst() {
        let low = make_png_bytes(400, 300, [10, 10, 10]);
        let high = make_png_bytes(400, 300, [200, 200, 200]);
        let other = make_png_bytes(400, 300, [80, 160, 80]);

        // 同物种 3 张连拍（间隔 400ms）+ 1 张 10 分钟后独立拍摄
        let observations = vec![
            HtmlReportObservation {
                image_bytes: Some(low.clone()),
                rel_path: "b01.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:30:00".into()),
                captured_ms: Some(1_000_000),
                confidence: Some(0.70),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(high),
                rel_path: "b02.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:30:00".into()),
                captured_ms: Some(1_000_400),
                confidence: Some(0.96),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(low),
                rel_path: "b03.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:30:01".into()),
                captured_ms: Some(1_000_800),
                confidence: Some(0.82),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(other),
                rel_path: "b04.jpg".into(),
                sci_name: "Alcedo atthis".into(),
                zh_name: Some("普通翠鸟".into()),
                observed_at: Some("2026-12-14 07:40:00".into()),
                captured_ms: Some(1_600_000),
                confidence: Some(0.88),
                ..Default::default()
            },
        ];

        let res = generate_html_report(&observations, &HtmlReportOptions::default());
        assert_eq!(res.summary.species_count, 1);
        assert_eq!(res.summary.observation_count, 4);
        assert_eq!(res.summary.deduplicated_burst_count, 2);
        assert_eq!(res.summary.embedded_photo_count, 2);
    }

    #[test]
    fn test_explicit_burst_group_id_and_html_escaping() {
        let img = make_png_bytes(320, 240, [90, 90, 90]);
        let observations = vec![
            HtmlReportObservation {
                image_bytes: Some(img.clone()),
                rel_path: "a.jpg".into(),
                sci_name: "Passer montanus".into(),
                zh_name: Some("麻雀".into()),
                burst_group_id: Some("burst-42".into()),
                location_name: Some("公园 <script>alert(1)</script>".into()),
                confidence: Some(0.8),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(img),
                rel_path: "b.jpg".into(),
                sci_name: "Passer montanus".into(),
                zh_name: Some("麻雀".into()),
                burst_group_id: Some("burst-42".into()),
                location_name: Some("公园 <script>alert(1)</script>".into()),
                confidence: Some(0.9),
                ..Default::default()
            },
        ];

        let res = generate_html_report(&observations, &HtmlReportOptions::default());
        assert_eq!(res.summary.deduplicated_burst_count, 1);
        assert_eq!(res.summary.embedded_photo_count, 1);
        assert!(!res.html.contains("<script>alert(1)</script>"));
        assert!(res.html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }

    #[test]
    fn test_generate_html_report_to_file_and_disk_image() {
        let dir = tempfile::tempdir().unwrap();
        let photo_path = dir.path().join("bird.png");
        let report_path = dir.path().join("trip_report.html");
        std::fs::write(&photo_path, make_png_bytes(1200, 800, [50, 140, 90])).unwrap();

        let obs = vec![HtmlReportObservation {
            photo_path: Some(photo_path.to_string_lossy().to_string()),
            rel_path: "bird.png".into(),
            sci_name: "Aegithalos concinnus".into(),
            zh_name: Some("红头长尾山雀".into()),
            observed_at: Some("2026-12-14 08:00:00".into()),
            location_name: Some("紫金山".into()),
            ..Default::default()
        }];
        let opts = HtmlReportOptions {
            title: Some("紫金山冬候鸟记录".into()),
            scheme: TaxonomyScheme::ClementsEbird,
            max_image_edge: 480,
            ..Default::default()
        };
        let summary = generate_html_report_to_file(&obs, &opts, &report_path).unwrap();
        assert_eq!(summary.species_count, 1);
        assert_eq!(summary.embedded_photo_count, 1);

        let html = std::fs::read_to_string(&report_path).unwrap();
        assert!(html.contains("紫金山冬候鸟记录"));
        assert!(html.contains("Black-throated Tit"));
        assert!(html.contains("<img src=\"data:image/jpeg;base64,"));
    }

    #[test]
    fn test_sensitive_species_location_fuzzing_in_html_report() {
        let img = make_png_bytes(400, 300, [60, 120, 90]);
        let observations = vec![
            HtmlReportObservation {
                image_bytes: Some(img.clone()),
                rel_path: "eagle.jpg".into(),
                sci_name: "Aquila chrysaetos".into(),
                zh_name: Some("金雕".into()),
                observed_at: Some("2026-12-14 09:00:00".into()),
                location_name: Some("江苏省 南京市 玄武区 紫金山林区".into()),
                lat: Some(32.0618),
                lng: Some(118.8524),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(img.clone()),
                rel_path: "duck.jpg".into(),
                sci_name: "Clangula hyemalis".into(),
                zh_name: Some("长尾鸭".into()),
                observed_at: Some("2026-12-14 10:00:00".into()),
                location_name: Some("浙江省杭州市西溪国家湿地公园".into()),
                ..Default::default()
            },
            HtmlReportObservation {
                image_bytes: Some(img),
                rel_path: "blackbird.jpg".into(),
                sci_name: "Turdus merula".into(),
                zh_name: Some("乌鸫".into()),
                observed_at: Some("2026-12-14 11:00:00".into()),
                location_name: Some("上海市世纪公园".into()),
                ..Default::default()
            },
        ];

        // 默认开启 fuzz_sensitive_coords = true
        let default_opts = HtmlReportOptions::default();
        assert!(default_opts.fuzz_sensitive_coords);
        let fuzzed_res = generate_html_report(&observations, &default_opts);
        assert!(fuzzed_res.html.contains("敏感物种位置已模糊"));
        assert!(fuzzed_res.html.contains("江苏省 南京市"));
        assert!(fuzzed_res.html.contains("浙江省 杭州市"));
        assert!(!fuzzed_res.html.contains("紫金山林区"));
        assert!(!fuzzed_res.html.contains("西溪国家湿地公园"));
        // 非敏感常见鸟种保留具体公园名称
        assert!(fuzzed_res.html.contains("上海市世纪公园"));
        assert!(!fuzzed_res.html.contains('·'));

        // 显式关闭脱敏时，保留原始具体林区/公园点位且不提示已模糊
        let unfuzzed_opts = HtmlReportOptions {
            fuzz_sensitive_coords: false,
            ..Default::default()
        };
        let unfuzzed_res = generate_html_report(&observations, &unfuzzed_opts);
        assert!(!unfuzzed_res.html.contains("敏感物种位置已模糊"));
        assert!(unfuzzed_res.html.contains("紫金山林区"));
        assert!(unfuzzed_res.html.contains("西溪国家湿地公园"));
    }
}
