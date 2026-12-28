//! 排序比较纯逻辑（对应 §4.2）。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use photo_domain::{CaptureMeta, SortBy, SortDirection};

use super::filter::{FilterCriteria, filter_captures_with_lifers, rating_value};

const SPECIES_SEED_JSONL: &str = include_str!("../../../../../data/seed/species.jsonl");

struct IucnIndex {
    by_latin_lower: HashMap<String, u8>,
    by_zh: HashMap<String, u8>,
    by_en_lower: HashMap<String, u8>,
}

fn iucn_code_rank(code: &str) -> Option<u8> {
    match code.trim().to_ascii_uppercase().as_str() {
        "EX" => Some(0),
        "EW" => Some(1),
        "CR" => Some(2),
        "EN" => Some(3),
        "VU" => Some(4),
        "NT" => Some(5),
        "LC" => Some(6),
        "DD" => Some(7),
        _ => None,
    }
}

fn iucn_index() -> &'static IucnIndex {
    static INDEX: OnceLock<IucnIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        #[derive(serde::Deserialize)]
        struct SeedRow {
            #[serde(default)]
            scientific_name: String,
            #[serde(default)]
            zh_name: String,
            #[serde(default)]
            en_name: String,
            #[serde(default)]
            iucn: Option<String>,
        }
        let mut by_latin_lower = HashMap::new();
        let mut by_zh = HashMap::new();
        let mut by_en_lower = HashMap::new();
        for line in SPECIES_SEED_JSONL.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<SeedRow>(line) else {
                continue;
            };
            let Some(rank) = row.iucn.as_deref().and_then(iucn_code_rank) else {
                continue;
            };
            if !row.scientific_name.is_empty() {
                by_latin_lower.insert(row.scientific_name.trim().to_ascii_lowercase(), rank);
            }
            if !row.zh_name.is_empty() {
                by_zh.insert(row.zh_name.trim().to_string(), rank);
            }
            if !row.en_name.is_empty() {
                by_en_lower.insert(row.en_name.trim().to_ascii_lowercase(), rank);
            }
        }
        IucnIndex {
            by_latin_lower,
            by_zh,
            by_en_lower,
        }
    })
}

/// 查询物种的 IUCN 濒危等级序号（越小越濒危：EX=0, EW=1, CR=2, EN=3, VU=4, NT=5, LC=6, DD=7）。
pub fn iucn_rank_for_species(name: &str, latin: Option<&str>) -> Option<u8> {
    let idx = iucn_index();
    if let Some(l) = latin.map(str::trim).filter(|s| !s.is_empty())
        && let Some(&rank) = idx.by_latin_lower.get(&l.to_ascii_lowercase())
    {
        return Some(rank);
    }
    let n = name.trim();
    if n.is_empty() || n == "<未识别>" {
        return None;
    }
    idx.by_zh
        .get(n)
        .or_else(|| idx.by_latin_lower.get(&n.to_ascii_lowercase()))
        .or_else(|| idx.by_en_lower.get(&n.to_ascii_lowercase()))
        .copied()
}

/// 取单张照片的最高 IUCN 濒危等级（多主体时取最濒危的一只）。
pub fn iucn_rank_for_capture(meta: &CaptureMeta) -> Option<u8> {
    let mut best: Option<u8> = None;
    let mut consider = |rank: Option<u8>| {
        if let Some(r) = rank {
            best = Some(best.map_or(r, |cur| cur.min(r)));
        }
    };
    for subj in &meta.subjects {
        let latin = (!subj.latin_name.trim().is_empty()).then_some(subj.latin_name.as_str());
        consider(iucn_rank_for_species(&subj.display_name, latin));
    }
    if let Some(taxon) = meta.taxon_name.as_deref() {
        consider(iucn_rank_for_species(taxon, None));
    }
    best
}

/// 两条拍摄记录的比较器
pub fn compare_captures(sort_by: SortBy, a: &CaptureMeta, b: &CaptureMeta) -> Ordering {
    match sort_by {
        SortBy::FileName => a.base_name.to_lowercase().cmp(&b.base_name.to_lowercase()),
        SortBy::DateTaken => {
            let da = a.date_taken.as_deref().unwrap_or("");
            let db = b.date_taken.as_deref().unwrap_or("");
            da.cmp(db)
        }
        SortBy::FileSize => {
            let sa = a.file_size.unwrap_or(0);
            let sb = b.file_size.unwrap_or(0);
            sa.cmp(&sb)
        }
        SortBy::Rating => rating_value(a.rating).cmp(&rating_value(b.rating)),
        SortBy::Modified => match (&a.date_taken, &b.date_taken) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(ta), Some(tb)) => ta.cmp(tb),
        },
        SortBy::LowestConfidence => {
            match (a.min_unverified_confidence(), b.min_unverified_confidence()) {
                (Some(ca), Some(cb)) => ca.total_cmp(&cb),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        }
        SortBy::IucnStatus => match (iucn_rank_for_capture(a), iucn_rank_for_capture(b)) {
            (Some(ra), Some(rb)) => ra.cmp(&rb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
        SortBy::QualityScore => match (
            a.quality_score.filter(|v| v.is_finite()),
            b.quality_score.filter(|v| v.is_finite()),
        ) {
            (Some(qa), Some(qb)) => qa.total_cmp(&qb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
        SortBy::Sharpness => match (
            a.subject_sharpness.filter(|v| v.is_finite()),
            b.subject_sharpness.filter(|v| v.is_finite()),
        ) {
            (Some(sa), Some(sb)) => sa.total_cmp(&sb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    }
}

/// 过滤 + 排序 -> display_order（即 captures.items 的下标数组）
pub fn apply_filter_and_sort(
    items: &[CaptureMeta],
    criteria: &FilterCriteria,
    sort_by: SortBy,
    sort_direction: SortDirection,
) -> Vec<usize> {
    apply_filter_and_sort_with_lifers(items, criteria, sort_by, sort_direction, None)
}

/// 过滤（含个人新种集合）+ 排序 -> display_order
pub fn apply_filter_and_sort_with_lifers(
    items: &[CaptureMeta],
    criteria: &FilterCriteria,
    sort_by: SortBy,
    sort_direction: SortDirection,
    lifer_paths: Option<&HashSet<String>>,
) -> Vec<usize> {
    let mut indices = filter_captures_with_lifers(items, criteria, lifer_paths);

    // 稳定排序（同键保持 display 原序）
    indices.sort_by(|&a, &b| {
        if sort_by == SortBy::LowestConfidence {
            // 无主体或全已确认始终沉底，仅在均有未确认主体时按方向排序
            return match (
                items[a].min_unverified_confidence(),
                items[b].min_unverified_confidence(),
            ) {
                (Some(ca), Some(cb)) => {
                    let cmp = ca.total_cmp(&cb);
                    match sort_direction {
                        SortDirection::Ascending => cmp,
                        SortDirection::Descending => cmp.reverse(),
                    }
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            };
        }
        if sort_by == SortBy::IucnStatus {
            // 未识别或无 IUCN 等级的照片始终沉底，有等级者按方向排序（升序 = CR→EN→VU→NT→LC→DD）
            return match (
                iucn_rank_for_capture(&items[a]),
                iucn_rank_for_capture(&items[b]),
            ) {
                (Some(ra), Some(rb)) => {
                    let cmp = ra.cmp(&rb);
                    match sort_direction {
                        SortDirection::Ascending => cmp,
                        SortDirection::Descending => cmp.reverse(),
                    }
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            };
        }
        if sort_by == SortBy::QualityScore || sort_by == SortBy::Sharpness {
            // 未评估画质/锐度的照片无论升降序始终沉底，仅已评估者在内部按方向排序
            let (va, vb) = if sort_by == SortBy::QualityScore {
                (
                    items[a].quality_score.filter(|v| v.is_finite()),
                    items[b].quality_score.filter(|v| v.is_finite()),
                )
            } else {
                (
                    items[a].subject_sharpness.filter(|v| v.is_finite()),
                    items[b].subject_sharpness.filter(|v| v.is_finite()),
                )
            };
            return match (va, vb) {
                (Some(fa), Some(fb)) => {
                    let cmp = fa.total_cmp(&fb);
                    match sort_direction {
                        SortDirection::Ascending => cmp,
                        SortDirection::Descending => cmp.reverse(),
                    }
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            };
        }
        let cmp = compare_captures(sort_by, &items[a], &items[b]);
        match sort_direction {
            SortDirection::Ascending => cmp,
            SortDirection::Descending => cmp.reverse(),
        }
    });

    indices
}
// ── 筛选栏下拉选项（排序方式 / 网格列数）──

/// 排序方式下拉选项：(value = 机器可读稳定值，label = 中文名)。
/// 顺序 = 下拉里的显示顺序。
pub const SORT_OPTIONS: [(&str, &str); 9] = [
    ("file_name", "文件名"),
    ("date_taken", "拍摄时间"),
    ("file_size", "文件大小"),
    ("rating", "星级评分"),
    ("quality_score", "画质评分"),
    ("sharpness", "主体锐度"),
    ("modified", "修改时间"),
    ("lowest_confidence", "最低相似度"),
    ("iucn_status", "IUCN 等级"),
];

/// 排序方式 → 下拉 value
pub fn sort_by_value(sort: SortBy) -> &'static str {
    match sort {
        SortBy::FileName => "file_name",
        SortBy::DateTaken => "date_taken",
        SortBy::FileSize => "file_size",
        SortBy::Rating => "rating",
        SortBy::Modified => "modified",
        SortBy::LowestConfidence => "lowest_confidence",
        SortBy::IucnStatus => "iucn_status",
        SortBy::QualityScore => "quality_score",
        SortBy::Sharpness => "sharpness",
    }
}

/// 下拉 value → 排序方式；未知值回退「文件名」（下拉数据坏掉也不至于乱排）
pub fn sort_by_from_value(value: &str) -> SortBy {
    SORT_OPTIONS
        .iter()
        .find(|(v, _)| *v == value)
        .map(|(v, _)| match *v {
            "date_taken" => SortBy::DateTaken,
            "file_size" => SortBy::FileSize,
            "rating" => SortBy::Rating,
            "modified" => SortBy::Modified,
            "lowest_confidence" => SortBy::LowestConfidence,
            "iucn_status" => SortBy::IucnStatus,
            "quality_score" => SortBy::QualityScore,
            "sharpness" => SortBy::Sharpness,
            _ => SortBy::FileName,
        })
        .unwrap_or(SortBy::FileName)
}

/// 网格列数下拉选项（value = 列数字符串，label = "N 列"）
pub const GRID_COL_OPTIONS: [(&str, &str); 4] =
    [("2", "2 列"), ("3", "3 列"), ("4", "4 列"), ("5", "5 列")];

/// 下拉 value → 列数；钳制到 2–5，非法值回退 4
pub fn grid_columns_from_value(value: &str) -> usize {
    value.parse::<usize>().map(|c| c.clamp(2, 5)).unwrap_or(4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{Capture, ImageFormat, RecognitionFailureStage, SourceFile, SubjectSummary};
    use std::path::PathBuf;

    fn make_meta(name: &str, subjects: Vec<SubjectSummary>) -> CaptureMeta {
        let mut meta = CaptureMeta::from_capture(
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
        );
        meta.subjects = subjects;
        meta
    }

    fn subj(
        confidence: Option<f32>,
        verified: bool,
        failure: RecognitionFailureStage,
    ) -> SubjectSummary {
        SubjectSummary {
            confidence,
            verified,
            failure,
            ..SubjectSummary::default()
        }
    }

    #[test]
    fn test_sort_by_lowest_confidence_orders_suspicious_first_and_sinks_none() {
        // 0: 无主体 → 沉底
        let m0 = make_meta("empty", vec![]);
        // 1: 最低未确认 65.0（20.0 已确认应忽略）
        let m1 = make_meta(
            "mid",
            vec![
                subj(Some(20.0), true, RecognitionFailureStage::None),
                subj(Some(65.0), false, RecognitionFailureStage::None),
                subj(Some(88.0), false, RecognitionFailureStage::None),
            ],
        );
        // 2: 全已确认 → 沉底
        let m2 = make_meta(
            "all_verified",
            vec![subj(Some(10.0), true, RecognitionFailureStage::None)],
        );
        // 3: 最低未确认 38.5
        let m3 = make_meta(
            "low",
            vec![subj(Some(38.5), false, RecognitionFailureStage::None)],
        );
        // 4: 存在失败主体（min_unverified_confidence = -1.0）→ 排最前
        let m4 = make_meta(
            "failed",
            vec![
                subj(Some(90.0), false, RecognitionFailureStage::None),
                subj(None, false, RecognitionFailureStage::Classification),
            ],
        );

        let items = vec![m0, m1, m2, m3, m4];
        let criteria = FilterCriteria::default();

        // 升序：失败(4) → 38.5(3) → 65.0(1) → 无主体/全已确认(0, 2 保持原序沉底)
        let asc = apply_filter_and_sort(
            &items,
            &criteria,
            SortBy::LowestConfidence,
            SortDirection::Ascending,
        );
        assert_eq!(asc, vec![4, 3, 1, 0, 2]);

        // 降序：65.0(1) → 38.5(3) → 失败(4) → 无主体/全已确认(0, 2 仍沉底)
        let desc = apply_filter_and_sort(
            &items,
            &criteria,
            SortBy::LowestConfidence,
            SortDirection::Descending,
        );
        assert_eq!(desc, vec![1, 3, 4, 0, 2]);
    }

    #[test]
    fn test_sort_options_includes_lowest_confidence() {
        assert_eq!(sort_by_value(SortBy::LowestConfidence), "lowest_confidence");
        assert_eq!(
            sort_by_from_value("lowest_confidence"),
            SortBy::LowestConfidence
        );
        assert!(SORT_OPTIONS.contains(&("lowest_confidence", "最低相似度")));
    }

    #[test]
    fn test_iucn_status_sorting_orders_by_threat_and_sinks_unknown() {
        // species.jsonl 中：白头硬尾鸭 = EN(3), 小白额雁 = VU(4), 灰雁 = LC(6)
        let mut m0 = make_meta("unknown", vec![]);
        m0.taxon_name = None;

        let mut m1 = make_meta("lc", vec![]);
        m1.taxon_name = Some("灰雁".to_string());

        let mut m2 = make_meta("en", vec![]);
        m2.taxon_name = Some("白头硬尾鸭".to_string());

        let mut m3 = make_meta("vu", vec![]);
        m3.taxon_name = Some("小白额雁".to_string());

        let items = vec![m0, m1, m2, m3];
        let criteria = FilterCriteria::default();

        // 升序：EN(2) → VU(3) → LC(1) → 未知(0 沉底)
        let asc = apply_filter_and_sort(
            &items,
            &criteria,
            SortBy::IucnStatus,
            SortDirection::Ascending,
        );
        assert_eq!(asc, vec![2, 3, 1, 0]);

        // 降序：LC(1) → VU(3) → EN(2) → 未知(0 仍沉底)
        let desc = apply_filter_and_sort(
            &items,
            &criteria,
            SortBy::IucnStatus,
            SortDirection::Descending,
        );
        assert_eq!(desc, vec![1, 3, 2, 0]);
    }

    #[test]
    fn test_sort_by_quality_and_sharpness_sinks_unscored() {
        let m0 = make_meta("unscored", vec![]);
        let mut m1 = make_meta("low_q_high_s", vec![]);
        m1.quality_score = Some(58.0);
        m1.subject_sharpness = Some(92.0);
        let mut m2 = make_meta("high_q_mid_s", vec![]);
        m2.quality_score = Some(86.0);
        m2.subject_sharpness = Some(78.0);

        let items = vec![m0, m1, m2];
        let criteria = FilterCriteria::default();

        // 画质降序：m2(86) → m1(58) → m0(None 沉底)
        assert_eq!(
            apply_filter_and_sort(
                &items,
                &criteria,
                SortBy::QualityScore,
                SortDirection::Descending
            ),
            vec![2, 1, 0]
        );
        // 画质升序：m1(58) → m2(86) → m0(None 仍沉底)
        assert_eq!(
            apply_filter_and_sort(
                &items,
                &criteria,
                SortBy::QualityScore,
                SortDirection::Ascending
            ),
            vec![1, 2, 0]
        );
        // 锐度降序：m1(92) → m2(78) → m0(None 沉底)
        assert_eq!(
            apply_filter_and_sort(
                &items,
                &criteria,
                SortBy::Sharpness,
                SortDirection::Descending
            ),
            vec![1, 2, 0]
        );
    }
}
