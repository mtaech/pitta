//! 连拍鸟种统一纯函数模块（无 IO、无数据库依赖、结果完全确定）。
//!
//! 典型观鸟连拍中，同一只鸟在 1–2 秒内连续拍摄 5–20 张：部分帧因转头、遮挡或飞版虚焦导致
//! 物种识别掉置信度甚至错认成近似种。本模块提供两类纯函数能力：
//! 1. **自动连拍统一**（[`unify_burst_group_species`] / [`unify_burst_groups_species`]）：
//!    同一连拍组内按「达到置信度阈值且置信度最高单帧」的物种统一全组鸟种（置信度并列时按稳定
//!    排序键如文件名字典序决胜）；组内无帧达标则整组原样保留，不强行传播低置信猜测。
//! 2. **人工改种/确认一键同步**（[`sync_species_to_burst_group`] / [`sync_photo_species_to_burst`]）：
//!    用户对连拍组中任意单张照片完成人工改种或确认后，一键将该物种同步至整组连拍，并各自保留
//!    每帧原有的检测框（`bbox`）。

use std::cmp::Ordering;
use std::collections::BTreeMap;

use photo_domain::{
    BBox, Recognition, RecognitionFailureStage, RecognitionStatus, SubjectRecognition,
    SubjectSource, TaxonMatch,
};

/// 自动连拍鸟种统一的默认最低置信度门槛（与 `Recognition.confidence` 同标度 `0.0..=100.0`）。
pub const DEFAULT_BURST_UNIFY_MIN_CONFIDENCE: f32 = 50.0;

/// 参与连拍鸟种统一的单帧输入视图。
#[derive(Debug, Clone, PartialEq)]
pub struct BurstFrame {
    /// 照片稳定唯一标识（如相对路径或 capture key）
    pub photo_id: String,
    /// 稳定决胜排序键（如文件名 `DSC_0001.NEF`；置信度并列时按升序取较小者）
    pub sort_key: String,
    /// 所属连拍组 ID；`None` 表示孤立单张，不参与连拍组统一
    pub burst_group_id: Option<String>,
    /// 该帧当前的识别结果
    pub recognition: Recognition,
}

/// 自动连拍鸟种统一配置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstUnifyConfig {
    /// 竞选连拍主导鸟种的最低置信度门槛（`0.0..=100.0`，默认 [`DEFAULT_BURST_UNIFY_MIN_CONFIDENCE`]）
    pub min_confidence: f32,
    /// 是否保护已人工核实（`human_verified == true`）的单帧不被自动统一覆写（默认 `true`）
    pub preserve_human_verified: bool,
}

impl Default for BurstUnifyConfig {
    fn default() -> Self {
        Self {
            min_confidence: DEFAULT_BURST_UNIFY_MIN_CONFIDENCE,
            preserve_human_verified: true,
        }
    }
}

/// 连拍组内胜出的主导帧摘要。
#[derive(Debug, Clone, PartialEq)]
pub struct BurstWinner {
    pub photo_id: String,
    pub sort_key: String,
    pub frame_index: usize,
    pub taxon: TaxonMatch,
    pub confidence: f32,
    pub backend: Option<String>,
}

/// 单组连拍自动统一结果。
#[derive(Debug, Clone, PartialEq)]
pub struct BurstGroupUnifyResult {
    pub burst_group_id: Option<String>,
    /// 胜出的主导帧；若组内无任何达标帧则为 `None`，且 `frames` 保持原样
    pub winner: Option<BurstWinner>,
    /// 统一后的整组帧（顺序与输入严格一致）
    pub frames: Vec<BurstFrame>,
    /// 实际发生物种更新的照片 ID 列表
    pub updated_photo_ids: Vec<String>,
    /// 因 `human_verified == true` 被保护跳过的照片 ID 列表
    pub skipped_human_verified_ids: Vec<String>,
}

/// 单张人工改种/确认「一键同步至整组连拍」的同步选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManualBurstSyncOptions {
    /// 写入主主体时的来源标记（改种默认 `Manual`，确认可保持/设为 `Picked` 或 `Manual`）
    pub subject_source: SubjectSource,
    /// 同步后是否将整组标记为 `human_verified = true`（默认 `true`）
    pub mark_human_verified: bool,
    /// 同步后是否清空原 AI 置信度（人工改种默认 `true`，人工确认保留同种原置信度时可设 `false`）
    pub clear_ai_confidence: bool,
    /// 是否覆盖组内其他已人工核实的帧（一键整组同步默认 `true`）
    pub overwrite_human_verified: bool,
}

impl Default for ManualBurstSyncOptions {
    fn default() -> Self {
        Self::manual_override()
    }
}

impl ManualBurstSyncOptions {
    /// 人工改种同步预设：写入 `SubjectSource::Manual`、置 `human_verified = true`、清空旧 AI 置信度。
    pub const fn manual_override() -> Self {
        Self {
            subject_source: SubjectSource::Manual,
            mark_human_verified: true,
            clear_ai_confidence: true,
            overwrite_human_verified: true,
        }
    }

    /// 人工确认同步预设：确认原物种并推广至全组，保留同物种帧的既有 AI 置信度，异种/未识别帧清空置信度。
    pub const fn manual_confirm() -> Self {
        Self {
            subject_source: SubjectSource::Picked,
            mark_human_verified: true,
            clear_ai_confidence: false,
            overwrite_human_verified: true,
        }
    }
}

/// 人工改种/确认「一键同步至整组连拍」结果。
#[derive(Debug, Clone, PartialEq)]
pub struct BurstSyncResult {
    pub taxon: TaxonMatch,
    pub frames: Vec<BurstFrame>,
    pub updated_photo_ids: Vec<String>,
    pub skipped_photo_ids: Vec<String>,
}

fn has_valid_species(taxon: &TaxonMatch) -> bool {
    !taxon.latin_name.trim().is_empty() || !taxon.cn_name.trim().is_empty()
}

fn same_taxon_identity(a: &TaxonMatch, b: &TaxonMatch) -> bool {
    let a_latin = a.latin_name.trim();
    let b_latin = b.latin_name.trim();
    if !a_latin.is_empty() && !b_latin.is_empty() {
        return a_latin.eq_ignore_ascii_case(b_latin);
    }
    !a.cn_name.trim().is_empty() && a.cn_name.trim() == b.cn_name.trim()
}

fn frame_species_and_confidence(rec: &Recognition) -> Option<(&TaxonMatch, f32, Option<&str>)> {
    if let Some(taxon) = rec.taxon.as_ref().filter(|t| has_valid_species(t))
        && let Some(conf) = rec.confidence.filter(|c| c.is_finite())
    {
        return Some((taxon, conf, rec.backend.as_deref()));
    }
    let primary = rec.subjects.first()?;
    let taxon = primary.taxon.as_ref().filter(|t| has_valid_species(t))?;
    let conf = primary.confidence.filter(|c| c.is_finite())?;
    Some((
        taxon,
        conf,
        primary.backend.as_deref().or(rec.backend.as_deref()),
    ))
}

fn extract_confirmed_taxon(rec: &Recognition) -> Option<TaxonMatch> {
    if let Some(taxon) = rec.taxon.as_ref().filter(|t| has_valid_species(t)) {
        return Some(taxon.clone());
    }
    rec.subjects
        .first()
        .and_then(|s| s.taxon.as_ref())
        .filter(|t| has_valid_species(t))
        .cloned()
}

fn compare_winner_candidates(a: &BurstWinner, b: &BurstWinner) -> Ordering {
    // 置信度更高者胜出；完全并列（差值 <= EPSILON）时按稳定排序键（文件名）升序决胜，
    // 再按 photo_id 与原始索引兜底，保证输入乱序下结果 100% 确定。
    if (a.confidence - b.confidence).abs() > f32::EPSILON {
        a.confidence
            .partial_cmp(&b.confidence)
            .unwrap_or(Ordering::Equal)
    } else {
        b.sort_key
            .cmp(&a.sort_key)
            .then_with(|| b.photo_id.cmp(&a.photo_id))
            .then_with(|| b.frame_index.cmp(&a.frame_index))
    }
}

/// 在单个连拍组中选举「达到置信度阈值且置信度最高」的主导帧。
///
/// - 仅考虑拥有有效物种（`latin_name` 或 `cn_name` 非空）且 `confidence >= min_confidence` 的帧；
/// - 置信度并列时按 `sort_key`（如文件名）升序决胜，与输入切片排列顺序无关；
/// - 组内无任何达标帧返回 `None`。
pub fn select_burst_winning_frame(
    frames: &[BurstFrame],
    min_confidence: f32,
) -> Option<BurstWinner> {
    let threshold = if min_confidence.is_finite() {
        min_confidence.max(0.0)
    } else {
        DEFAULT_BURST_UNIFY_MIN_CONFIDENCE
    };

    let mut best: Option<BurstWinner> = None;
    for (idx, frame) in frames.iter().enumerate() {
        let Some((taxon, confidence, backend)) = frame_species_and_confidence(&frame.recognition)
        else {
            continue;
        };
        if confidence < threshold {
            continue;
        }
        let cand = BurstWinner {
            photo_id: frame.photo_id.clone(),
            sort_key: frame.sort_key.clone(),
            frame_index: idx,
            taxon: taxon.clone(),
            confidence,
            backend: backend.map(str::to_string),
        };
        let replace = match &best {
            None => true,
            Some(current) => compare_winner_candidates(&cand, current) == Ordering::Greater,
        };
        if replace {
            best = Some(cand);
        }
    }
    best
}

fn apply_auto_unified_species(rec: &mut Recognition, winner: &BurstWinner) -> bool {
    let already_matches = rec
        .taxon
        .as_ref()
        .is_some_and(|t| same_taxon_identity(t, &winner.taxon))
        && rec.status == RecognitionStatus::Confirmed
        && rec.failure_stage == RecognitionFailureStage::None;
    if already_matches {
        return false;
    }

    let preserved_bbox = rec.bbox.or_else(|| rec.subjects.first().map(|s| s.bbox));
    rec.status = RecognitionStatus::Confirmed;
    rec.failure_stage = RecognitionFailureStage::None;
    rec.taxon = Some(winner.taxon.clone());
    rec.confidence = Some(winner.confidence);
    if rec.backend.is_none() {
        rec.backend = winner.backend.clone();
    }

    if let Some(primary) = rec.subjects.first_mut() {
        primary.taxon = Some(winner.taxon.clone());
        primary.confidence = Some(winner.confidence);
        primary.failure = RecognitionFailureStage::None;
        if primary.backend.is_none() {
            primary.backend = winner.backend.clone();
        }
        if rec.bbox.is_none() {
            rec.bbox = Some(primary.bbox);
        }
    } else {
        let effective_bbox = preserved_bbox.unwrap_or_else(BBox::full);
        rec.bbox = Some(effective_bbox);
        rec.subjects.push(SubjectRecognition {
            index: 0,
            bbox: effective_bbox,
            taxon: Some(winner.taxon.clone()),
            class_index: None,
            confidence: Some(winner.confidence),
            candidates: Vec::new(),
            failure: RecognitionFailureStage::None,
            source: SubjectSource::Auto,
            verified: false,
            backend: rec.backend.clone(),
        });
    }
    true
}

fn apply_manual_species(
    rec: &mut Recognition,
    taxon: &TaxonMatch,
    options: ManualBurstSyncOptions,
) -> bool {
    let same_species = rec
        .taxon
        .as_ref()
        .is_some_and(|t| same_taxon_identity(t, taxon));
    let keep_confidence = !options.clear_ai_confidence && same_species;
    let next_confidence = if keep_confidence {
        rec.confidence
    } else {
        None
    };
    let next_human_verified = options.mark_human_verified || rec.human_verified;

    let preserved_bbox = rec.bbox.or_else(|| rec.subjects.first().map(|s| s.bbox));
    rec.status = RecognitionStatus::Confirmed;
    rec.failure_stage = RecognitionFailureStage::None;
    rec.taxon = Some(taxon.clone());
    rec.confidence = next_confidence;
    if options.clear_ai_confidence || !same_species {
        rec.class_index = None;
        rec.candidates.clear();
        if options.subject_source == SubjectSource::Manual {
            rec.backend = None;
        }
    }
    rec.human_verified = next_human_verified;

    if let Some(primary) = rec.subjects.first_mut() {
        primary.taxon = Some(taxon.clone());
        primary.confidence = next_confidence;
        primary.failure = RecognitionFailureStage::None;
        primary.source = options.subject_source;
        primary.verified = next_human_verified;
        if options.clear_ai_confidence || !same_species {
            primary.class_index = None;
            primary.candidates.clear();
            if options.subject_source == SubjectSource::Manual {
                primary.backend = None;
            }
        }
        if rec.bbox.is_none() {
            rec.bbox = Some(primary.bbox);
        }
    } else {
        let effective_bbox = preserved_bbox.unwrap_or_else(BBox::full);
        rec.bbox = Some(effective_bbox);
        rec.subjects.push(SubjectRecognition {
            index: 0,
            bbox: effective_bbox,
            taxon: Some(taxon.clone()),
            class_index: None,
            confidence: next_confidence,
            candidates: Vec::new(),
            failure: RecognitionFailureStage::None,
            source: options.subject_source,
            verified: next_human_verified,
            backend: rec.backend.clone(),
        });
    }
    true
}

/// 对**单个连拍组**执行自动鸟种统一（纯函数）。
///
/// - 组内不足 2 帧或无任何帧达到 `config.min_confidence`：整组保持原样；
/// - 存在达标帧时，选出置信度最高单帧（并列按 `sort_key` 升序决胜）的物种统一全组，
///   同时各自保留每帧原有 `bbox`；
/// - `config.preserve_human_verified == true` 时，跳过已人工核实的帧不覆写。
pub fn unify_burst_group_species(
    frames: &[BurstFrame],
    config: BurstUnifyConfig,
) -> BurstGroupUnifyResult {
    let burst_group_id = frames.first().and_then(|f| f.burst_group_id.clone());
    if frames.len() <= 1 {
        return BurstGroupUnifyResult {
            burst_group_id,
            winner: select_burst_winning_frame(frames, config.min_confidence),
            frames: frames.to_vec(),
            updated_photo_ids: Vec::new(),
            skipped_human_verified_ids: Vec::new(),
        };
    }

    let Some(winner) = select_burst_winning_frame(frames, config.min_confidence) else {
        return BurstGroupUnifyResult {
            burst_group_id,
            winner: None,
            frames: frames.to_vec(),
            updated_photo_ids: Vec::new(),
            skipped_human_verified_ids: Vec::new(),
        };
    };

    let mut unified = frames.to_vec();
    let mut updated_photo_ids = Vec::new();
    let mut skipped_human_verified_ids = Vec::new();

    for frame in &mut unified {
        if config.preserve_human_verified && frame.recognition.human_verified {
            skipped_human_verified_ids.push(frame.photo_id.clone());
            continue;
        }
        if apply_auto_unified_species(&mut frame.recognition, &winner) {
            updated_photo_ids.push(frame.photo_id.clone());
        }
    }

    BurstGroupUnifyResult {
        burst_group_id,
        winner: Some(winner),
        frames: unified,
        updated_photo_ids,
        skipped_human_verified_ids,
    }
}

/// 对包含多个连拍组与孤立照片的整批列表按 `burst_group_id` 分组并统一鸟种（纯函数）。
///
/// - 保持返回帧列表与输入切片的原始顺序一一对应；
/// - `burst_group_id == None` 或组内仅 1 张的照片原样保留；
/// - 返回 `(统一后的完整帧列表, 各连拍组汇总报告)`。
pub fn unify_burst_groups_species(
    frames: &[BurstFrame],
    config: BurstUnifyConfig,
) -> (Vec<BurstFrame>, Vec<BurstGroupUnifyResult>) {
    let mut out = frames.to_vec();
    let mut grouped_indices: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for (idx, frame) in frames.iter().enumerate() {
        if let Some(group_id) = frame
            .burst_group_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            grouped_indices
                .entry(group_id.to_string())
                .or_default()
                .push(idx);
        }
    }

    let mut reports = Vec::with_capacity(grouped_indices.len());
    for (group_id, indices) in grouped_indices {
        let group_frames: Vec<BurstFrame> = indices.iter().map(|&i| frames[i].clone()).collect();
        let mut res = unify_burst_group_species(&group_frames, config);
        res.burst_group_id = Some(group_id);
        for (&orig_idx, updated_frame) in indices.iter().zip(res.frames.iter()) {
            out[orig_idx] = updated_frame.clone();
        }
        reports.push(res);
    }

    (out, reports)
}

/// 单张人工改种/确认后「一键同步至整组连拍」（纯函数，直接传入目标 `TaxonMatch`）。
///
/// 整组每帧均保留各自原有检测框 `bbox`，只统一物种结论与人工确认状态。
pub fn sync_species_to_burst_group(
    frames: &[BurstFrame],
    taxon: &TaxonMatch,
    options: ManualBurstSyncOptions,
) -> BurstSyncResult {
    let mut out = frames.to_vec();
    let mut updated_photo_ids = Vec::new();
    let mut skipped_photo_ids = Vec::new();

    for frame in &mut out {
        if !options.overwrite_human_verified && frame.recognition.human_verified {
            skipped_photo_ids.push(frame.photo_id.clone());
            continue;
        }
        if apply_manual_species(&mut frame.recognition, taxon, options) {
            updated_photo_ids.push(frame.photo_id.clone());
        }
    }

    BurstSyncResult {
        taxon: taxon.clone(),
        frames: out,
        updated_photo_ids,
        skipped_photo_ids,
    }
}

/// 根据连拍组中已人工改种/确认的某张照片 `source_photo_id`，将其物种一键同步至同连拍组全部照片。
///
/// 若 `source_photo_id` 不存在或该照片没有有效物种，返回 `None`。
/// 若输入 `frames` 包含多个连拍组，则仅同步与 `source_photo_id` 具有相同 `burst_group_id` 的帧；
/// 若源帧的 `burst_group_id` 为 `None`，则仅同步该单帧本身。
pub fn sync_photo_species_to_burst(
    frames: &[BurstFrame],
    source_photo_id: &str,
    options: ManualBurstSyncOptions,
) -> Option<BurstSyncResult> {
    let source = frames.iter().find(|f| f.photo_id == source_photo_id)?;
    let taxon = extract_confirmed_taxon(&source.recognition)?;
    let target_group = source
        .burst_group_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut out = frames.to_vec();
    let mut updated_photo_ids = Vec::new();
    let mut skipped_photo_ids = Vec::new();

    for frame in &mut out {
        let in_target = match target_group {
            Some(gid) => frame
                .burst_group_id
                .as_deref()
                .map(str::trim)
                .is_some_and(|g| g == gid),
            None => frame.photo_id == source_photo_id,
        };
        if !in_target {
            continue;
        }
        if !options.overwrite_human_verified
            && frame.photo_id != source_photo_id
            && frame.recognition.human_verified
        {
            skipped_photo_ids.push(frame.photo_id.clone());
            continue;
        }
        if apply_manual_species(&mut frame.recognition, &taxon, options) {
            updated_photo_ids.push(frame.photo_id.clone());
        }
    }

    Some(BurstSyncResult {
        taxon,
        frames: out,
        updated_photo_ids,
        skipped_photo_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::CnLevel;

    fn taxon(cn: &str, latin: &str) -> TaxonMatch {
        TaxonMatch {
            taxon_id: None,
            cn_name: cn.to_string(),
            latin_name: latin.to_string(),
            cn_level: CnLevel::Species,
            ranks: vec!["Animalia".into(), "Chordata".into(), "Aves".into()],
        }
    }

    fn make_frame(
        id: &str,
        sort_key: &str,
        group: Option<&str>,
        species: Option<(&str, &str)>,
        conf: Option<f32>,
        bbox: BBox,
    ) -> BurstFrame {
        let (status, failure, t, subjects) = match species {
            Some((cn, latin)) => {
                let tm = taxon(cn, latin);
                (
                    RecognitionStatus::Confirmed,
                    RecognitionFailureStage::None,
                    Some(tm.clone()),
                    vec![SubjectRecognition {
                        index: 0,
                        bbox,
                        taxon: Some(tm),
                        class_index: Some(1),
                        confidence: conf,
                        candidates: vec![],
                        failure: RecognitionFailureStage::None,
                        source: SubjectSource::Auto,
                        verified: false,
                        backend: Some("pitta.classifier.birdtrace".into()),
                    }],
                )
            }
            None => (
                RecognitionStatus::Unrecognized,
                RecognitionFailureStage::Detection,
                None,
                vec![],
            ),
        };
        BurstFrame {
            photo_id: id.to_string(),
            sort_key: sort_key.to_string(),
            burst_group_id: group.map(str::to_string),
            recognition: Recognition {
                status,
                taxon: t,
                class_index: species.map(|_| 1),
                confidence: conf,
                bbox: species.map(|_| bbox),
                candidates: vec![],
                failure_stage: failure,
                recognized_at: "2026-04-01T08:00:00Z".into(),
                subjects,
                backend: species.map(|_| "pitta.classifier.birdtrace".into()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn test_unify_burst_group_uses_highest_confident_frame_and_preserves_bboxes() {
        let b1 = BBox::new(0.10, 0.10, 0.30, 0.30);
        let b2 = BBox::new(0.25, 0.15, 0.45, 0.35);
        let b3 = BBox::new(0.40, 0.20, 0.60, 0.40);
        let frames = vec![
            make_frame(
                "p1",
                "DSC_0001.JPG",
                Some("b1"),
                Some(("山麻雀", "Passer rutilans")),
                Some(61.0),
                b1,
            ),
            make_frame(
                "p2",
                "DSC_0002.JPG",
                Some("b1"),
                Some(("麻雀", "Passer montanus")),
                Some(94.5),
                b2,
            ),
            make_frame("p3", "DSC_0003.JPG", Some("b1"), None, None, b3),
        ];

        let res = unify_burst_group_species(&frames, BurstUnifyConfig::default());
        let winner = res.winner.expect("应选出最高置信度达标帧");
        assert_eq!(winner.photo_id, "p2");
        assert_eq!(winner.taxon.latin_name, "Passer montanus");
        assert_eq!(
            res.updated_photo_ids,
            vec!["p1".to_string(), "p3".to_string()]
        );

        // 全组物种统一为麻雀，且各帧原有 bbox 完整保留
        for f in &res.frames {
            assert_eq!(f.recognition.status, RecognitionStatus::Confirmed);
            assert_eq!(
                f.recognition.taxon.as_ref().unwrap().latin_name,
                "Passer montanus"
            );
        }
        assert_eq!(res.frames[0].recognition.bbox, Some(b1));
        assert_eq!(res.frames[0].recognition.subjects[0].bbox, b1);
        assert_eq!(res.frames[1].recognition.bbox, Some(b2));
        assert_eq!(res.frames[2].recognition.subjects[0].bbox, BBox::full());
    }

    #[test]
    fn test_unify_burst_group_tie_breaks_deterministically_by_sort_key() {
        let b = BBox::new(0.2, 0.2, 0.5, 0.5);
        // 故意倒序输入：DSC_0003 与 DSC_0001 同为 88.0%，必须稳定选出文件名靠前的 DSC_0001
        let frames = vec![
            make_frame(
                "id_c",
                "DSC_0003.NEF",
                Some("g"),
                Some(("白鹭", "Egretta garzetta")),
                Some(88.0),
                b,
            ),
            make_frame(
                "id_a",
                "DSC_0001.NEF",
                Some("g"),
                Some(("中白鹭", "Ardea intermedia")),
                Some(88.0),
                b,
            ),
            make_frame(
                "id_b",
                "DSC_0002.NEF",
                Some("g"),
                Some(("大白鹭", "Ardea alba")),
                Some(72.0),
                b,
            ),
        ];

        let res = unify_burst_group_species(&frames, BurstUnifyConfig::default());
        let winner = res.winner.expect("应决胜选出主导帧");
        assert_eq!(winner.photo_id, "id_a");
        assert_eq!(winner.sort_key, "DSC_0001.NEF");
        assert_eq!(winner.taxon.latin_name, "Ardea intermedia");
        assert!(
            res.frames
                .iter()
                .all(|f| f.recognition.taxon.as_ref().unwrap().latin_name == "Ardea intermedia")
        );
    }

    #[test]
    fn test_unify_burst_group_leaves_all_frames_unchanged_when_none_meets_threshold() {
        let b = BBox::new(0.2, 0.2, 0.5, 0.5);
        let frames = vec![
            make_frame(
                "p1",
                "IMG_001.JPG",
                Some("g"),
                Some(("麻雀", "Passer montanus")),
                Some(42.0),
                b,
            ),
            make_frame(
                "p2",
                "IMG_002.JPG",
                Some("g"),
                Some(("白头鹎", "Pycnonotus sinensis")),
                Some(49.9),
                b,
            ),
            make_frame("p3", "IMG_003.JPG", Some("g"), None, None, b),
        ];

        let res = unify_burst_group_species(
            &frames,
            BurstUnifyConfig {
                min_confidence: 50.0,
                preserve_human_verified: true,
            },
        );
        assert!(res.winner.is_none());
        assert!(res.updated_photo_ids.is_empty());
        assert_eq!(res.frames, frames, "组内无帧达标时必须完全保持原样");
    }

    #[test]
    fn test_unify_burst_groups_isolates_groups_and_protects_human_verified() {
        let b = BBox::new(0.1, 0.1, 0.4, 0.4);
        let mut verified_frame = make_frame(
            "g1_verified",
            "IMG_0001.JPG",
            Some("burst_1"),
            Some(("普通翠鸟", "Alcedo atthis")),
            Some(40.0),
            b,
        );
        verified_frame.recognition.human_verified = true;

        let frames = vec![
            verified_frame.clone(),
            make_frame(
                "g1_hi",
                "IMG_0002.JPG",
                Some("burst_1"),
                Some(("蓝翡翠", "Halcyon pileata")),
                Some(91.0),
                b,
            ),
            make_frame(
                "solo",
                "IMG_0003.JPG",
                None,
                Some(("乌鸫", "Turdus mandarinus")),
                Some(30.0),
                b,
            ),
            make_frame(
                "g2_lo",
                "IMG_0004.JPG",
                Some("burst_2"),
                Some(("灰椋鸟", "Spodiopsar cineraceus")),
                Some(45.0),
                b,
            ),
            make_frame(
                "g2_hi",
                "IMG_0005.JPG",
                Some("burst_2"),
                Some(("丝光椋鸟", "Spodiopsar sericeus")),
                Some(85.0),
                b,
            ),
        ];

        let (unified, reports) = unify_burst_groups_species(&frames, BurstUnifyConfig::default());
        assert_eq!(reports.len(), 2);
        // burst_1 中人工核实帧不被自动覆盖
        assert_eq!(
            unified[0].recognition.taxon.as_ref().unwrap().latin_name,
            "Alcedo atthis"
        );
        assert_eq!(reports[0].skipped_human_verified_ids, vec!["g1_verified"]);
        // 孤立单张不受影响
        assert_eq!(
            unified[2].recognition.taxon.as_ref().unwrap().latin_name,
            "Turdus mandarinus"
        );
        // burst_2 统一为丝光椋鸟
        assert_eq!(
            unified[3].recognition.taxon.as_ref().unwrap().latin_name,
            "Spodiopsar sericeus"
        );
        assert_eq!(
            unified[4].recognition.taxon.as_ref().unwrap().latin_name,
            "Spodiopsar sericeus"
        );
    }

    #[test]
    fn test_manual_species_sync_to_burst_group_and_from_source_photo() {
        let b1 = BBox::new(0.1, 0.1, 0.3, 0.3);
        let b2 = BBox::new(0.4, 0.2, 0.7, 0.5);
        let b3 = BBox::new(0.5, 0.3, 0.8, 0.6);

        let frames = vec![
            make_frame(
                "a1",
                "B1_01.JPG",
                Some("burst_a"),
                Some(("金眶鸻", "Thinornis dubius")),
                Some(78.0),
                b1,
            ),
            make_frame(
                "a2",
                "B1_02.JPG",
                Some("burst_a"),
                Some(("环颈鸻", "Anarhynchus alexandrinus")),
                Some(65.0),
                b2,
            ),
            make_frame(
                "b1",
                "B2_01.JPG",
                Some("burst_b"),
                Some(("红嘴鸥", "Chroicocephalus ridibundus")),
                Some(92.0),
                b3,
            ),
        ];

        // 1. 直接指定物种一键同步到单组连拍
        let manual_taxon = taxon("长嘴剑鸻", "Thinornis placidus");
        let direct = sync_species_to_burst_group(
            &frames[..2],
            &manual_taxon,
            ManualBurstSyncOptions::manual_override(),
        );
        assert_eq!(direct.updated_photo_ids, vec!["a1", "a2"]);
        for f in &direct.frames {
            assert!(f.recognition.human_verified);
            assert_eq!(f.recognition.status, RecognitionStatus::Confirmed);
            assert_eq!(f.recognition.taxon.as_ref(), Some(&manual_taxon));
            assert_eq!(f.recognition.confidence, None);
            assert_eq!(f.recognition.subjects[0].source, SubjectSource::Manual);
            assert!(f.recognition.subjects[0].verified);
        }
        assert_eq!(direct.frames[0].recognition.bbox, Some(b1));
        assert_eq!(direct.frames[1].recognition.bbox, Some(b2));

        // 2. 按源照片 ID 仅同步所属连拍组（不污染 burst_b），confirm 预设保留同种原置信度
        let synced =
            sync_photo_species_to_burst(&frames, "a1", ManualBurstSyncOptions::manual_confirm())
                .expect("源照片存在且有物种，应同步成功");
        assert_eq!(synced.updated_photo_ids, vec!["a1", "a2"]);
        assert_eq!(
            synced.frames[0]
                .recognition
                .taxon
                .as_ref()
                .unwrap()
                .latin_name,
            "Thinornis dubius"
        );
        assert_eq!(synced.frames[0].recognition.confidence, Some(78.0));
        assert_eq!(
            synced.frames[1]
                .recognition
                .taxon
                .as_ref()
                .unwrap()
                .latin_name,
            "Thinornis dubius"
        );
        assert_eq!(synced.frames[1].recognition.confidence, None);
        assert!(synced.frames[1].recognition.human_verified);
        // burst_b 保持原样不受影响
        assert_eq!(
            synced.frames[2]
                .recognition
                .taxon
                .as_ref()
                .unwrap()
                .latin_name,
            "Chroicocephalus ridibundus"
        );
        assert!(!synced.frames[2].recognition.human_verified);

        // 源照片不存在返回 None
        assert!(
            sync_photo_species_to_burst(&frames, "missing", ManualBurstSyncOptions::default())
                .is_none()
        );
    }

    #[test]
    fn test_empty_subjects_frame_keeps_top_level_bbox_in_sync_with_primary_subject() {
        let frames = vec![
            make_frame(
                "f1",
                "001.jpg",
                Some("g1"),
                Some(("普通翠鸟", "Alcedo atthis")),
                Some(91.0),
                BBox::new(0.2, 0.2, 0.6, 0.6),
            ),
            BurstFrame {
                photo_id: "f2".into(),
                sort_key: "002.jpg".into(),
                burst_group_id: Some("g1".into()),
                recognition: Recognition::default(), // bbox: None, subjects: []
            },
        ];

        let auto_res = unify_burst_group_species(&frames, BurstUnifyConfig::default());
        assert_eq!(auto_res.frames[1].recognition.subjects.len(), 1);
        assert_eq!(
            auto_res.frames[1].recognition.bbox,
            Some(auto_res.frames[1].recognition.subjects[0].bbox)
        );
        assert_eq!(auto_res.frames[1].recognition.bbox, Some(BBox::full()));

        let manual_taxon =
            TaxonMatch::custom("红头长尾山雀", Some("Aegithalos concinnus")).unwrap();
        let manual_res =
            sync_species_to_burst_group(&frames, &manual_taxon, ManualBurstSyncOptions::default());
        assert_eq!(manual_res.frames[1].recognition.subjects.len(), 1);
        assert_eq!(
            manual_res.frames[1].recognition.bbox,
            Some(manual_res.frames[1].recognition.subjects[0].bbox)
        );
    }
}
