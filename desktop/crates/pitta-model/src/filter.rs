//! 筛选纯逻辑（对应 §4.1）。

use std::collections::HashSet;

use chrono::NaiveDate;
use photo_domain::{
    CaptureMeta, ColorLabel, Flag, ImageFormat, MediaKind, Rating, RecognitionFilter,
    RecognitionStatus,
};
use photo_engine::protection::ProtectionIndex;
use serde::{Deserialize, Serialize};

/// 默认待复核相似度阈值（与 `AppConfig.recognition_review_threshold` 一致）
pub const DEFAULT_REVIEW_THRESHOLD: f32 = 50.0;
/// 默认待复核 Top-1/Top-2 间隔阈值（与 `AppConfig.recognition_review_gap_threshold` 一致）
pub const DEFAULT_REVIEW_GAP_THRESHOLD: f32 = 3.0;

fn default_review_threshold() -> f32 {
    DEFAULT_REVIEW_THRESHOLD
}

fn default_review_gap_threshold() -> f32 {
    DEFAULT_REVIEW_GAP_THRESHOLD
}

/// UI 级筛选条件（包含 photo_domain::FilterCriteria 全部字段 + ISO/焦距/镜头/关键词筛选）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterCriteria {
    /// 媒体类型过滤（照片 / 视频 / 录音；None = 全部）
    #[serde(default)]
    pub media_kind: Option<MediaKind>,
    /// 格式精确匹配（大小写归一；RAW 为通配语义）
    pub format_filter: Option<ImageFormat>,
    /// 物种多选（命中任一即保留，空 = 不限）
    pub taxon_names: Vec<String>,
    /// 拍摄日期范围（闭区间，比较 YYYY-MM-DD）
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    /// 拍摄日期多选（规范化 YYYY-MM-DD，命中任一即保留，空 = 不限）
    #[serde(default)]
    pub date_filter: Vec<String>,
    /// 最低评分（>= N 语义）
    pub min_rating: Option<Rating>,
    /// 颜色标签精确匹配
    pub color_label: Option<ColorLabel>,
    /// 旗标精确匹配（Pick/Reject）
    pub flag_filter: Option<Flag>,
    /// 只显示无旗标（与 flag_filter 互斥）
    pub unflagged_filter: bool,
    /// 只看**源文件为空**（0 字节）的照片：复制/传输中断的残骸，便于筛出来重拷或删除
    pub empty_source_only: bool,
    /// 识别状态过滤
    pub recognition_filter: RecognitionFilter,
    /// ISO 闭区间 [iso_min, iso_max]
    pub iso_min: Option<u32>,
    pub iso_max: Option<u32>,
    /// 焦距闭区间 [focal_min, focal_max]（mm）
    pub focal_min: Option<f64>,
    pub focal_max: Option<f64>,
    /// 镜头多选（精确匹配 EXIF lens 串，空 = 不限）
    pub lens_filter: Vec<String>,
    /// 关键词筛选（包含任一选中关键词即中，空 = 不限）
    pub keyword_filter: Vec<String>,
    /// 图片自动标签筛选（包含任一选中标签键或名称即中，空 = 不限）
    #[serde(default)]
    pub tag_filter: Vec<String>,
    /// 自由文本检索词（不区分大小写子串匹配展示文件名 / 物种名 / 主体名 / 镜头 / 机身 / 关键词）
    #[serde(default)]
    pub search_query: String,
    /// 待复核主体判定：相似度阈值（低于此值进入复核队列；不计入 has_active_filters）
    #[serde(default = "default_review_threshold")]
    pub review_threshold: f32,
    /// 待复核主体判定：Top-1/Top-2 间隔阈值（低于此值进入复核队列；不计入 has_active_filters）
    #[serde(default = "default_review_gap_threshold")]
    pub review_gap_threshold: f32,
    /// 只看飞版（Bird in Flight, BIF）照片
    #[serde(default)]
    pub bif_only: bool,
    /// 最低综合画质分（>= N 语义；未评估画质者排除）
    #[serde(default)]
    pub min_quality_score: Option<f32>,
    /// 仅显示个人新种（Lifer）照片
    #[serde(default)]
    pub lifer_only: bool,
    /// 仅显示国家重点保护（一级/二级/三有）或 IUCN 受威胁物种照片
    #[serde(default)]
    pub protected_only: bool,
}

impl Default for FilterCriteria {
    fn default() -> Self {
        Self {
            media_kind: None,
            format_filter: None,
            taxon_names: Vec::new(),
            date_from: None,
            date_to: None,
            date_filter: Vec::new(),
            min_rating: None,
            color_label: None,
            flag_filter: None,
            unflagged_filter: false,
            empty_source_only: false,
            recognition_filter: RecognitionFilter::All,
            iso_min: None,
            iso_max: None,
            focal_min: None,
            focal_max: None,
            lens_filter: Vec::new(),
            keyword_filter: Vec::new(),
            tag_filter: Vec::new(),
            search_query: String::new(),
            review_threshold: DEFAULT_REVIEW_THRESHOLD,
            review_gap_threshold: DEFAULT_REVIEW_GAP_THRESHOLD,
            bif_only: false,
            min_quality_score: None,
            lifer_only: false,
            protected_only: false,
        }
    }
}

/// 从当前目录照片收集「拍摄日期」筛选候选项（规范化 `YYYY-MM-DD`，去重并按日期倒序排列）。
pub fn date_options(items: &[CaptureMeta]) -> Vec<String> {
    let mut dates: Vec<NaiveDate> = items
        .iter()
        .filter_map(|m| m.date_taken.as_deref().and_then(parse_date_taken))
        .collect();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.dedup();
    dates
        .into_iter()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .collect()
}

/// 从当前目录照片收集「镜头」筛选候选项（去重 + 排序；空白忽略）。
///
/// 候选只用于下拉展示；筛选语义仍由 matches_criteria 的 lens_filter 精确匹配决定
/// （候选里没有的旧筛选值不会被悄悄清掉，见 §13.3）。
pub fn lens_options(items: &[CaptureMeta]) -> Vec<String> {
    let mut out: Vec<String> = items
        .iter()
        .filter_map(|m| m.lens.as_deref())
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 从当前目录照片收集「物种」筛选候选项：顶层展示名 + 每个主体的展示名。
///
/// 为什么必须带主体名：筛选语义是「任一主体命中即保留」（见 matches_criteria），
/// 只列顶层名会让多主体照片的次要物种根本选不到。占位名「未识别」不作为候选。
pub fn taxon_options(items: &[CaptureMeta]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for meta in items {
        if let Some(name) = meta
            .taxon_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            out.push(name.to_string());
        }
        for subject in &meta.subjects {
            let name = subject.display_name.trim();
            if !name.is_empty() && name != "<未识别>" {
                out.push(name.to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

impl From<FilterCriteria> for photo_domain::FilterCriteria {
    fn from(c: FilterCriteria) -> Self {
        photo_domain::FilterCriteria {
            media_kind: c.media_kind,
            format_filter: c.format_filter,
            taxon_names: c.taxon_names,
            date_from: c.date_from,
            date_to: c.date_to,
            min_rating: c.min_rating,
            color_label: c.color_label,
            flag_filter: c.flag_filter,
            unflagged_filter: c.unflagged_filter,
            recognition_filter: c.recognition_filter,
        }
    }
}

/// Rating 转数值 (0..=5)，None=0, One=1, ..., Five=5
pub fn rating_value(r: Rating) -> u8 {
    match r {
        Rating::None => 0,
        Rating::One => 1,
        Rating::Two => 2,
        Rating::Three => 3,
        Rating::Four => 4,
        Rating::Five => 5,
    }
}

/// 非 RAW 格式的标准显示名集合
const NON_RAW_FORMAT_NAMES: &[&str] =
    &["jpeg", "png", "tiff", "heif", "webp", "bmp", "gif", "other"];

/// 格式匹配：RAW 是通配语义（若扩展名为 "RAW" 匹配任意非标准格式；若是具体扩展名如 "NEF" 精确匹配）
pub fn matches_format(primary_format: &str, fmt: &ImageFormat) -> bool {
    match fmt {
        ImageFormat::Raw(ext) => {
            let want = ext.to_ascii_uppercase();
            if want == "RAW" {
                !NON_RAW_FORMAT_NAMES
                    .iter()
                    .any(|&f| f.eq_ignore_ascii_case(primary_format))
            } else {
                primary_format.eq_ignore_ascii_case(&want)
            }
        }
        _ => primary_format.eq_ignore_ascii_case(&fmt.to_string()),
    }
}

/// 结合条目媒体类型的格式匹配：
/// - `ImageFormat::Other`（历史「视频」筛选）仅匹配视频条目，不误把音频录音混入视频；
/// - 其他格式按 `primary_format` 精确/RAW 通配匹配。
pub fn matches_format_meta(meta: &CaptureMeta, fmt: &ImageFormat) -> bool {
    match fmt {
        ImageFormat::Other => meta.is_video(),
        _ => matches_format(&meta.primary_format, fmt),
    }
}

/// 焦距字符串解析：提取第一个数值（如 "70-200mm" -> 70.0）
pub fn parse_focal_length_mm(s: &str) -> Option<f64> {
    let mut num_str = String::new();
    let mut found_num = false;
    let mut has_dot = false;

    for c in s.chars() {
        if c.is_ascii_digit() {
            num_str.push(c);
            found_num = true;
        } else if c == '.' && found_num && !has_dot {
            num_str.push(c);
            has_dot = true;
        } else if found_num {
            break;
        }
    }

    if found_num {
        num_str.parse::<f64>().ok()
    } else {
        None
    }
}

/// 拍摄时间解析为 NaiveDate
fn parse_date_taken(date_str: &str) -> Option<NaiveDate> {
    let s = date_str.trim();
    if s.len() < 10 {
        return None;
    }
    let b = s.as_bytes();
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || (b[4] != b'-' && b[4] != b':')
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || (b[7] != b'-' && b[7] != b':')
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y: i32 = s[0..4].parse().ok()?;
    let m: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..10].parse().ok()?;
    NaiveDate::from_ymd_opt(y, m, d)
}

/// 过滤照片：返回通过全部条件的下标数组（升序）
pub fn filter_captures(items: &[CaptureMeta], criteria: &FilterCriteria) -> Vec<usize> {
    filter_captures_with_lifers(items, criteria, None)
}

/// 过滤照片（支持传入预计算的个人新种路径集合 `lifer_paths`）：返回通过全部条件的下标数组（升序）。
pub fn filter_captures_with_lifers(
    items: &[CaptureMeta],
    criteria: &FilterCriteria,
    lifer_paths: Option<&HashSet<String>>,
) -> Vec<usize> {
    let mut out = Vec::new();
    let search_q = criteria.search_query.trim().to_lowercase();
    let prot_index = criteria.protected_only.then(ProtectionIndex::global);

    for (i, meta) in items.iter().enumerate() {
        // search_query: 不区分大小写子串匹配展示名 / 物种名 / 主体名 / 镜头 / 机身 / 关键词
        if !search_q.is_empty() {
            let matched = meta.display_name().to_lowercase().contains(&search_q)
                || meta
                    .taxon_name
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&search_q))
                || meta
                    .subjects
                    .iter()
                    .any(|s| s.display_name.to_lowercase().contains(&search_q))
                || meta
                    .lens
                    .as_deref()
                    .is_some_and(|l| l.to_lowercase().contains(&search_q))
                || meta
                    .camera_model
                    .as_deref()
                    .is_some_and(|m| m.to_lowercase().contains(&search_q))
                || meta
                    .keywords
                    .iter()
                    .any(|k| k.to_lowercase().contains(&search_q));
            if !matched {
                continue;
            }
        }
        // media_kind: 照片 / 视频 / 录音
        if let Some(want_kind) = criteria.media_kind {
            if meta.effective_media_kind() != want_kind {
                continue;
            }
        }

        // format_filter
        if let Some(fmt) = &criteria.format_filter {
            if !matches_format_meta(meta, fmt) {
                continue;
            }
        }

        // taxon_names: 命中任一选中项即保留（多主体：任一主体的展示名命中即可）
        if !criteria.taxon_names.is_empty() {
            let matched = meta
                .subjects
                .iter()
                .any(|s| criteria.taxon_names.iter().any(|b| b == &s.display_name))
                || meta
                    .taxon_name
                    .as_ref()
                    .is_some_and(|name| criteria.taxon_names.iter().any(|b| b == name));
            if !matched {
                continue;
            }
        }

        // date_filter: 规范化拍摄日期 YYYY-MM-DD 多选（命中任一即保留）
        if !criteria.date_filter.is_empty() {
            let matched = meta
                .date_taken
                .as_deref()
                .and_then(parse_date_taken)
                .is_some_and(|d| {
                    let day = d.format("%Y-%m-%d").to_string();
                    criteria.date_filter.iter().any(|target| target == &day)
                });
            if !matched {
                continue;
            }
        }

        // date_from / date_to
        if criteria.date_from.is_some() || criteria.date_to.is_some() {
            if let Some(date_taken) = &meta.date_taken {
                if let Some(d) = parse_date_taken(date_taken) {
                    if let Some(from) = criteria.date_from {
                        if d < from {
                            continue;
                        }
                    }
                    if let Some(to) = criteria.date_to {
                        if d > to {
                            continue;
                        }
                    }
                }
                // 解析失败：保留（对齐文档 §4.1）
            } else {
                // 无拍摄时间且设了日期范围 -> 排除
                continue;
            }
        }

        // unflagged_filter: 只显示无旗标
        if criteria.unflagged_filter && meta.flag.is_some() {
            continue;
        }

        // empty_source_only: 只看 0 字节的残骸
        if criteria.empty_source_only && !meta.is_empty_source() {
            continue;
        }

        // min_rating: 评分 >= N
        if let Some(min_r) = criteria.min_rating {
            if rating_value(meta.rating) < rating_value(min_r) {
                continue;
            }
        }

        // color_label
        if let Some(target_label) = criteria.color_label {
            if meta.color_label != target_label {
                continue;
            }
        }

        // flag_filter
        if criteria.flag_filter.is_some() && meta.flag != criteria.flag_filter {
            continue;
        }

        // iso 区间 [iso_min, iso_max]
        if criteria.iso_min.is_some() || criteria.iso_max.is_some() {
            match meta.iso {
                Some(iso) => {
                    if let Some(min_iso) = criteria.iso_min {
                        if iso < min_iso {
                            continue;
                        }
                    }
                    if let Some(max_iso) = criteria.iso_max {
                        if iso > max_iso {
                            continue;
                        }
                    }
                }
                None => continue,
            }
        }

        // 焦距区间 [focal_min, focal_max]
        if criteria.focal_min.is_some() || criteria.focal_max.is_some() {
            match &meta.focal_length {
                Some(fl) => match parse_focal_length_mm(fl) {
                    Some(mm) => {
                        if let Some(min_fl) = criteria.focal_min {
                            if mm < min_fl {
                                continue;
                            }
                        }
                        if let Some(max_fl) = criteria.focal_max {
                            if mm > max_fl {
                                continue;
                            }
                        }
                    }
                    None => continue,
                },
                None => continue,
            }
        }

        // lens_filter: 精确匹配
        if !criteria.lens_filter.is_empty() {
            let matched = match &meta.lens {
                Some(lens) => criteria.lens_filter.iter().any(|l| l == lens),
                None => false,
            };
            if !matched {
                continue;
            }
        }

        // keyword_filter: 包含任一关键词或统一标签
        if !criteria.keyword_filter.is_empty() {
            let matched = criteria
                .keyword_filter
                .iter()
                .any(|target| meta.has_tag(target));
            if !matched {
                continue;
            }
        }

        // tag_filter: 通用图片标签筛选（支持 tag_key 与展示名称）
        if !criteria.tag_filter.is_empty() {
            let matched = criteria
                .tag_filter
                .iter()
                .any(|target| meta.has_tag(target));
            if !matched {
                continue;
            }
        }

        // recognition_filter
        match criteria.recognition_filter {
            RecognitionFilter::Confirmed => {
                if meta.recognition_status != Some(RecognitionStatus::Confirmed) {
                    continue;
                }
            }
            RecognitionFilter::NeedsReview => {
                if meta.recognition_status != Some(RecognitionStatus::NeedsReview) {
                    continue;
                }
            }
            RecognitionFilter::NeedsReviewSubject => {
                if !meta.has_subject_needing_review(
                    criteria.review_threshold,
                    criteria.review_gap_threshold,
                ) {
                    continue;
                }
            }
            RecognitionFilter::Unrecognized => {
                if meta.recognition_status != Some(RecognitionStatus::Unrecognized) {
                    continue;
                }
            }
            RecognitionFilter::NotRecognized => {
                if meta.recognition_status.is_some() {
                    continue;
                }
            }
            RecognitionFilter::All => {}
        }

        // bif_only: 仅保留 AI 或人工核验为飞版（effective_in_flight == Some(true)）的照片
        if criteria.bif_only && meta.effective_in_flight() != Some(true) {
            continue;
        }

        // min_quality_score: 综合画质分 >= 阈值（未评估者排除）
        if let Some(min_q) = criteria.min_quality_score.filter(|v| v.is_finite()) {
            match meta.quality_score.filter(|v| v.is_finite()) {
                Some(q) if q >= min_q => {}
                _ => continue,
            }
        }

        // lifer_only: 仅保留当前评估为个人新种的照片
        if criteria.lifer_only {
            let is_lifer = lifer_paths.is_some_and(|set| set.contains(&meta.primary_path));
            if !is_lifer {
                continue;
            }
        }

        // protected_only: 仅保留国家保护物种（一级/二级/三有）或 IUCN 受威胁物种
        if let Some(idx) = prot_index {
            let is_prot = idx
                .lookup_capture_detail(meta)
                .is_some_and(|info| info.is_protected());
            if !is_prot {
                continue;
            }
        }

        out.push(i);
    }

    out
}

/// 默认筛选条件
pub fn default_filter_criteria() -> FilterCriteria {
    FilterCriteria::default()
}

/// 统计当前目录下需要复核的照片数与待复核主体总数（§6.2 状态栏汇总用）。
///
/// 口径与 `RecognitionFilter::NeedsReviewSubject` 一致：
/// - 照片数 = `has_subject_needing_review(threshold, gap_threshold)` 为真的照片数；
/// - 主体数 = 全部照片中 `SubjectSummary::needs_review(threshold, gap_threshold)` 为真的主体总数。
pub fn review_queue_summary(
    metas: &[CaptureMeta],
    threshold: f32,
    gap_threshold: f32,
) -> (usize, usize) {
    let mut photo_count = 0usize;
    let mut subject_count = 0usize;
    for meta in metas {
        if meta.has_subject_needing_review(threshold, gap_threshold) {
            photo_count += 1;
            subject_count += meta.needs_review_count(threshold, gap_threshold);
        }
    }
    (photo_count, subject_count)
}

/// 是否有任一筛选生效（作为批量操作的安全边界；复核阈值本身不视为激活筛选）
pub fn has_active_filters(criteria: &FilterCriteria) -> bool {
    criteria.media_kind.is_some()
        || criteria.format_filter.is_some()
        || !criteria.taxon_names.is_empty()
        || criteria.date_from.is_some()
        || criteria.date_to.is_some()
        || !criteria.date_filter.is_empty()
        || criteria.min_rating.is_some()
        || criteria.color_label.is_some()
        || criteria.flag_filter.is_some()
        || criteria.unflagged_filter
        || criteria.empty_source_only
        || criteria.recognition_filter != RecognitionFilter::All
        || criteria.iso_min.is_some()
        || criteria.iso_max.is_some()
        || criteria.focal_min.is_some()
        || criteria.focal_max.is_some()
        || !criteria.lens_filter.is_empty()
        || !criteria.keyword_filter.is_empty()
        || !criteria.tag_filter.is_empty()
        || !criteria.search_query.trim().is_empty()
        || criteria.bif_only
        || criteria.min_quality_score.is_some()
        || criteria.lifer_only
        || criteria.protected_only
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{Capture, RecognitionFailureStage, SourceFile, SubjectSummary};
    use std::path::PathBuf;

    fn make_meta(name: &str) -> CaptureMeta {
        CaptureMeta::from_capture(
            &Capture {
                base_name: name.into(),
                source_files: vec![SourceFile {
                    path: PathBuf::from(format!("/photos/{name}.jpg")),
                    format: ImageFormat::Jpeg,
                    file_size: Some(1024),
                }],
                primary_index: 0,
            },
            0,
        )
    }

    fn subj(
        index: u32,
        confidence: Option<f32>,
        gap: Option<f32>,
        verified: bool,
        failure: RecognitionFailureStage,
    ) -> SubjectSummary {
        SubjectSummary {
            index,
            display_name: format!("种#{index}"),
            confidence,
            gap_to_runner_up: gap,
            verified,
            failure,
            ..SubjectSummary::default()
        }
    }

    #[test]
    fn test_needs_review_subject_filter_and_summary() {
        // 0: 一个高分主体（不入列）
        let mut m0 = make_meta("ok");
        m0.recognition_status = Some(RecognitionStatus::Confirmed);
        m0.subjects = vec![subj(
            0,
            Some(80.0),
            Some(12.0),
            false,
            RecognitionFailureStage::None,
        )];

        // 1: 两个待复核主体（低相似度 49.9 + 低间隔 2.0）和一个已确认低分主体
        let mut m1 = make_meta("flock");
        m1.recognition_status = Some(RecognitionStatus::Confirmed);
        m1.subjects = vec![
            subj(
                0,
                Some(49.9),
                Some(10.0),
                false,
                RecognitionFailureStage::None,
            ),
            subj(
                1,
                Some(72.0),
                Some(2.0),
                false,
                RecognitionFailureStage::None,
            ),
            subj(
                2,
                Some(20.0),
                Some(0.5),
                true,
                RecognitionFailureStage::None,
            ),
        ];

        // 2: 全已确认 → 不入列
        let mut m2 = make_meta("verified");
        m2.recognition_status = Some(RecognitionStatus::Confirmed);
        m2.subjects = vec![subj(
            0,
            Some(30.0),
            Some(1.0),
            true,
            RecognitionFailureStage::None,
        )];

        // 3: 失败主体 → 入列（1 只）
        let mut m3 = make_meta("failed");
        m3.recognition_status = Some(RecognitionStatus::NeedsReview);
        m3.subjects = vec![subj(
            0,
            None,
            None,
            false,
            RecognitionFailureStage::Classification,
        )];

        let metas = vec![m0, m1, m2, m3];

        let mut criteria = FilterCriteria::default();
        assert_eq!(criteria.review_threshold, 50.0);
        assert_eq!(criteria.review_gap_threshold, 3.0);
        assert!(!has_active_filters(&criteria));

        // 仅修改阈值本身不算激活筛选（不打开批量操作安全边界）
        criteria.review_threshold = 70.0;
        criteria.review_gap_threshold = 5.0;
        assert!(!has_active_filters(&criteria));

        // 恢复默认阈值并启用 NeedsReviewSubject
        criteria.review_threshold = 50.0;
        criteria.review_gap_threshold = 3.0;
        criteria.recognition_filter = RecognitionFilter::NeedsReviewSubject;
        assert!(has_active_filters(&criteria));

        assert_eq!(filter_captures(&metas, &criteria), vec![1, 3]);
        assert_eq!(review_queue_summary(&metas, 50.0, 3.0), (2, 3));

        // 调高阈值到 85.0：m0 也命中
        criteria.review_threshold = 85.0;
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 1, 3]);
        assert_eq!(review_queue_summary(&metas, 85.0, 3.0), (3, 4));
    }

    #[test]
    fn test_search_query_matches_fields_case_insensitively_and_counts_as_active() {
        let mut m0 = make_meta("DSC04812");
        m0.taxon_name = Some("普通翠鸟".to_string());
        m0.lens = Some("FE 200-600mm F5.6-6.3 G OSS".to_string());
        m0.camera_model = Some("ILCE-1".to_string());
        m0.keywords = vec!["鄱阳湖".to_string(), "湿羽".to_string()];

        let mut m1 = make_meta("IMG_9001");
        m1.subjects = vec![SubjectSummary {
            index: 0,
            display_name: "黑脸琵鹭".to_string(),
            ..SubjectSummary::default()
        }];
        m1.camera_model = Some("NIKON Z 9".to_string());

        let metas = vec![m0, m1];

        // 空白不视为激活筛选
        let mut criteria = FilterCriteria::default();
        criteria.search_query = "   ".to_string();
        assert!(!has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 1]);

        // 文件名（大小写无关）
        criteria.search_query = "dsc04812".to_string();
        assert!(has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        // 顶层物种名
        criteria.search_query = "翠鸟".to_string();
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        // 多主体展示名
        criteria.search_query = "琵鹭".to_string();
        assert_eq!(filter_captures(&metas, &criteria), vec![1]);

        // 镜头 / 机身 / 关键词
        criteria.search_query = "200-600MM".to_string();
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        criteria.search_query = "nikon z 9".to_string();
        assert_eq!(filter_captures(&metas, &criteria), vec![1]);

        criteria.search_query = "鄱阳湖".to_string();
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);
    }

    #[test]
    fn test_date_options_and_date_filter() {
        let mut m0 = make_meta("a");
        m0.date_taken = Some("2026:12:12 08:15:00".to_string());
        let mut m1 = make_meta("b");
        m1.date_taken = Some("2026-12-14T10:30:00".to_string());
        let mut m2 = make_meta("c");
        m2.date_taken = Some("2026:12:12 16:40:00".to_string());
        let m3 = make_meta("d"); // 无拍摄日期

        let metas = vec![m0, m1, m2, m3];
        assert_eq!(
            date_options(&metas),
            vec!["2026-12-14".to_string(), "2026-12-12".to_string()]
        );

        let mut criteria = FilterCriteria::default();
        criteria.date_filter = vec!["2026-12-12".to_string()];
        assert!(has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 2]);

        criteria.date_filter = vec!["2026-12-14".to_string(), "2026-12-12".to_string()];
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 1, 2]);
    }

    #[test]
    fn test_bif_and_min_quality_filters() {
        let mut m0 = make_meta("bif_sharp");
        m0.quality_score = Some(84.0);
        m0.is_in_flight = Some(true);

        let mut m1 = make_meta("perched_sharp");
        m1.quality_score = Some(79.0);
        m1.is_in_flight = Some(false);

        let mut m2 = make_meta("bif_soft");
        m2.quality_score = Some(42.0);
        m2.is_in_flight = Some(true);

        let m3 = make_meta("unscored");

        let metas = vec![m0, m1, m2, m3];

        let mut criteria = FilterCriteria::default();
        assert!(!has_active_filters(&criteria));

        criteria.bif_only = true;
        assert!(has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 2]);

        criteria.min_quality_score = Some(65.0);
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        criteria.bif_only = false;
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 1]);
    }

    #[test]
    fn test_tag_filter_and_rejected_bif_tombstone() {
        let mut m0 = make_meta("tagged_bif");
        m0.is_in_flight = Some(true);
        m0.auto_tags.push(photo_domain::PhotoTag {
            tag_key: photo_domain::TAG_KEY_IN_FLIGHT.into(),
            label: "飞版".into(),
            namespace: "pose".into(),
            plugin_id: photo_plugin::BUNDLED_BIRD_POSE_TAGGER_ID.into(),
            confidence: 0.91,
            status: photo_domain::TagStatus::Auto,
            show_badge: true,
            updated_at: "2026-12-16T00:00:00Z".into(),
        });

        let mut m1 = make_meta("rejected_bif");
        m1.is_in_flight = Some(true);
        m1.auto_tags.push(photo_domain::PhotoTag {
            tag_key: photo_domain::TAG_KEY_IN_FLIGHT.into(),
            label: "飞版".into(),
            namespace: "pose".into(),
            plugin_id: photo_plugin::BUNDLED_BIRD_POSE_TAGGER_ID.into(),
            confidence: 0.85,
            status: photo_domain::TagStatus::Rejected,
            show_badge: true,
            updated_at: "2026-12-16T00:00:00Z".into(),
        });
        m1.keywords.push("芦苇荡".into());

        let metas = vec![m0, m1];

        let mut criteria = FilterCriteria::default();
        criteria.bif_only = true;
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        criteria.bif_only = false;
        criteria.tag_filter = vec![photo_domain::TAG_KEY_IN_FLIGHT.into()];
        assert!(has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        criteria.tag_filter = vec!["芦苇荡".into()];
        assert_eq!(filter_captures(&metas, &criteria), vec![1]);
    }

    #[test]
    fn test_media_kind_filter_separates_images_videos_and_audio() {
        let img = make_meta("bird_photo");
        let vid = CaptureMeta::from_capture(
            &Capture {
                base_name: "flight_clip".into(),
                source_files: vec![SourceFile {
                    path: PathBuf::from("/photos/flight_clip.mp4"),
                    format: ImageFormat::Other,
                    file_size: Some(4096),
                }],
                primary_index: 0,
            },
            1,
        );
        let mut wav = CaptureMeta::from_capture(
            &Capture {
                base_name: "dawn_song".into(),
                source_files: vec![SourceFile {
                    path: PathBuf::from("/photos/dawn_song.wav"),
                    format: ImageFormat::Other,
                    file_size: Some(8192),
                }],
                primary_index: 0,
            },
            2,
        );
        wav.taxon_name = Some("仙八色鸫".into());
        let flac = CaptureMeta::from_capture(
            &Capture {
                base_name: "chorus".into(),
                source_files: vec![SourceFile {
                    path: PathBuf::from("/photos/chorus.flac"),
                    format: ImageFormat::Other,
                    file_size: Some(8192),
                }],
                primary_index: 0,
            },
            3,
        );

        let metas = vec![img, vid, wav, flac];

        let mut criteria = FilterCriteria::default();
        assert!(!has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0, 1, 2, 3]);

        criteria.media_kind = Some(MediaKind::Image);
        assert!(has_active_filters(&criteria));
        assert_eq!(filter_captures(&metas, &criteria), vec![0]);

        criteria.media_kind = Some(MediaKind::Video);
        assert_eq!(filter_captures(&metas, &criteria), vec![1]);

        criteria.media_kind = Some(MediaKind::Audio);
        assert_eq!(filter_captures(&metas, &criteria), vec![2, 3]);

        // 组合筛选：录音 + 手动标注物种
        criteria.taxon_names = vec!["仙八色鸫".into()];
        assert_eq!(filter_captures(&metas, &criteria), vec![2]);

        // 格式筛选 ImageFormat::Other（历史「视频」语义）仅命中视频，绝不把录音混入视频
        let mut legacy_vid = FilterCriteria::default();
        legacy_vid.format_filter = Some(ImageFormat::Other);
        assert_eq!(filter_captures(&metas, &legacy_vid), vec![1]);
    }

    #[test]
    fn test_lifer_only_and_protected_only_filters() {
        let mut m0 = make_meta("crane");
        m0.taxon_name = Some("丹顶鹤".to_string()); // 国家一级

        let mut m1 = make_meta("sparrow");
        m1.taxon_name = Some("树麻雀".to_string()); // 无国保、LC

        let mut m2 = make_meta("duck");
        m2.taxon_name = Some("鸳鸯".to_string()); // 国家二级

        let metas = vec![m0, m1, m2];
        let mut lifers = HashSet::new();
        lifers.insert("/photos/sparrow.jpg".to_string());
        lifers.insert("/photos/duck.jpg".to_string());

        let mut criteria = FilterCriteria::default();
        assert!(!has_active_filters(&criteria));

        criteria.lifer_only = true;
        assert!(has_active_filters(&criteria));
        assert_eq!(
            filter_captures_with_lifers(&metas, &criteria, Some(&lifers)),
            vec![1, 2]
        );

        criteria.protected_only = true;
        assert_eq!(
            filter_captures_with_lifers(&metas, &criteria, Some(&lifers)),
            vec![2],
            "同时开启仅新种与保护物种时应取交集（鸳鸯）"
        );

        criteria.lifer_only = false;
        assert_eq!(
            filter_captures_with_lifers(&metas, &criteria, Some(&lifers)),
            vec![0, 2],
            "仅保护物种时应保留国家一级丹顶鹤与国家二级鸳鸯"
        );
    }
}
