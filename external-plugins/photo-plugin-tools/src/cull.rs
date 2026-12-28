//! AI 智能初筛（Smart Auto-Cull）策略引擎（从 photo-engine::auto_cull 迁入 smart-cull 插件进程）。
//!
//! 宿主仅提供照片元数据（host.library.list）与保护名录查询（host.catalog.protection），
//! 预设阈值、分位数、连拍分组择优、保护物种豁免与星级建议全部在本插件进程内计算。

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use chrono::{NaiveDate, TimeZone, Utc};
use photo_domain::{Flag, Rating};
use serde::{Deserialize, Serialize};

/// 默认连拍分组间隔（毫秒）
pub const DEFAULT_BURST_GAP_MS: i64 = 2000;

/// 国家野生动物保护等级
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProtectionLevel {
    Class1,
    Class2,
    SanYou,
}

impl ProtectionLevel {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Class1 => "国家一级",
            Self::Class2 => "国家二级",
            Self::SanYou => "三有",
        }
    }

    pub fn is_national_key(self) -> bool {
        matches!(self, Self::Class1 | Self::Class2)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "class1" => Some(Self::Class1),
            "class2" => Some(Self::Class2),
            "sanyou" => Some(Self::SanYou),
            _ => None,
        }
    }
}

/// 单张待初筛照片的元数据快照。
#[derive(Debug, Clone)]
pub struct CullItem {
    pub rel_path: String,
    pub date_taken: Option<String>,
    pub file_size: Option<u64>,
    pub rating: Rating,
    pub flag: Option<Flag>,
    pub quality_score: Option<f32>,
    pub subject_sharpness: Option<f32>,
    pub head_sharpness: Option<f32>,
    pub taxon_name: Option<String>,
    /// (中文名, 拉丁学名)
    pub subjects: Vec<(String, String)>,
}

fn opt_f32(v: &serde_json::Value) -> Option<f32> {
    v.as_f64().map(|f| f as f32)
}

impl CullItem {
    /// 从 host.library.list 的单张照片 JSON 构造。
    pub fn from_json(v: &serde_json::Value) -> Option<Self> {
        let rel_path = v.get("rel_path").and_then(|x| x.as_str())?.to_string();
        let rating = match v.get("rating").and_then(|x| x.as_u64()).unwrap_or(0) {
            1 => Rating::One,
            2 => Rating::Two,
            3 => Rating::Three,
            4 => Rating::Four,
            5 => Rating::Five,
            _ => Rating::None,
        };
        let flag = match v.get("flag").and_then(|x| x.as_str()) {
            Some("pick") => Some(Flag::Pick),
            Some("reject") => Some(Flag::Reject),
            _ => None,
        };
        let subjects = v
            .get("subjects")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|s| {
                        (
                            s.get("display_name")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string(),
                            s.get("latin_name")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            rel_path,
            date_taken: v
                .get("date_taken")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            file_size: v.get("file_size").and_then(|x| x.as_u64()),
            rating,
            flag,
            quality_score: v.get("quality_score").and_then(opt_f32),
            subject_sharpness: v.get("subject_sharpness").and_then(opt_f32),
            head_sharpness: v.get("head_sharpness").and_then(opt_f32),
            taxon_name: v
                .get("taxon_name")
                .and_then(|x| x.as_str())
                .map(str::to_string),
            subjects,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoCullPreset {
    /// 宽松（新手/多保留）：尽量保留清晰可读的记录，仅淘汰明显虚焦/废片
    Relaxed,
    /// 标准（进阶/平衡）：常规生态摄影初筛，兼顾锐度、连拍择优与构图
    #[default]
    Standard,
    /// 严格（大师/精选）：仅挑选高锐度高分精品，连拍严格只留拔尖帧
    Strict,
}

impl AutoCullPreset {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "relaxed" => Self::Relaxed,
            "strict" => Self::Strict,
            _ => Self::Standard,
        }
    }

    fn params(&self) -> PresetThresholds {
        match self {
            Self::Relaxed => PresetThresholds {
                pick_top_pct: 0.55,
                reject_bottom_pct: 0.22,
                min_pick_quality: 48.0,
                min_pick_sharpness: 38.0,
                hard_reject_quality: 30.0,
                hard_reject_sharpness: 22.0,
                star3_quality: 72.0,
                star2_quality: 55.0,
                star1_quality: 40.0,
                burst_near_tie_margin: 6.0,
                burst_keep_max_extra: 1,
            },
            Self::Standard => PresetThresholds {
                pick_top_pct: 0.35,
                reject_bottom_pct: 0.38,
                min_pick_quality: 58.0,
                min_pick_sharpness: 48.0,
                hard_reject_quality: 40.0,
                hard_reject_sharpness: 32.0,
                star3_quality: 78.0,
                star2_quality: 62.0,
                star1_quality: 46.0,
                burst_near_tie_margin: 3.0,
                burst_keep_max_extra: 1,
            },
            Self::Strict => PresetThresholds {
                pick_top_pct: 0.20,
                reject_bottom_pct: 0.55,
                min_pick_quality: 70.0,
                min_pick_sharpness: 60.0,
                hard_reject_quality: 52.0,
                hard_reject_sharpness: 44.0,
                star3_quality: 84.0,
                star2_quality: 70.0,
                star1_quality: 56.0,
                burst_near_tie_margin: 1.5,
                burst_keep_max_extra: 0,
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PresetThresholds {
    /// 批次高分入选比例（0.35 = 前 35%）
    pick_top_pct: f32,
    /// 批次低分淘汰比例（0.38 = 后 38%）
    reject_bottom_pct: f32,
    /// 入选所需最低综合画质分
    min_pick_quality: f32,
    /// 入选所需最低主体锐度分
    min_pick_sharpness: f32,
    /// 硬淘汰综合画质下限（低于此值即使批次偏弱也淘汰）
    hard_reject_quality: f32,
    /// 硬淘汰锐度下限
    hard_reject_sharpness: f32,
    /// 3★ 建议分（4–5★ 留给人工精选）
    star3_quality: f32,
    /// 2★ 建议分
    star2_quality: f32,
    /// 1★ 建议分
    star1_quality: f32,
    /// 连拍组内距最优帧在此分差内允许同保
    burst_near_tie_margin: f32,
    /// 连拍组内除最优帧外最多允许同保的相近帧数
    burst_keep_max_extra: usize,
}

/// 智能初筛选项
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoCullOptions {
    pub preset: AutoCullPreset,
    /// 是否跳过已有手动旗标或星级的照片（默认 true，保护人工劳动成果）
    pub preserve_existing_marks: bool,
    /// 是否同时写入 1–3 星级建议（默认 true）
    pub apply_ratings: bool,
    /// 连拍时间分组阈值（毫秒，默认 2000）
    pub burst_gap_ms: i64,
}

impl Default for AutoCullOptions {
    fn default() -> Self {
        Self {
            preset: AutoCullPreset::Standard,
            preserve_existing_marks: true,
            apply_ratings: true,
            burst_gap_ms: DEFAULT_BURST_GAP_MS,
        }
    }
}

/// 单张照片的初筛建议
#[derive(Debug, Clone, PartialEq)]
pub struct AutoCullProposal {
    /// 在输入切片中的下标
    pub index: usize,
    pub rel_path: String,
    pub proposed_flag: Option<Flag>,
    pub proposed_rating: Rating,
    pub protection: Option<ProtectionLevel>,
    /// 是否触发了国家保护物种豁免（避免了 Reject 或获得加权保护）
    pub protected_spared: bool,
    pub reason: String,
}

/// 干跑预览汇总统计
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoCullSummary {
    pub total_count: usize,
    pub scored_count: usize,
    pub unscored_count: usize,
    pub skipped_existing_count: usize,
    pub pick_count: usize,
    pub reject_count: usize,
    pub neutral_count: usize,
    pub star1_count: usize,
    pub star2_count: usize,
    pub star3_count: usize,
    pub unrated_count: usize,
    /// 触发国家保护物种豁免/加权的照片数（绝不被自动淘汰）
    pub protected_exempt_count: usize,
    /// 本次命中豁免的保护物种名称（去重排序，供弹窗展示）
    pub protected_species_names: Vec<String>,
}

/// 智能初筛完整干跑方案
#[derive(Debug, Clone, Default)]
pub struct AutoCullPlan {
    pub proposals: Vec<AutoCullProposal>,
    pub summary: AutoCullSummary,
}

/// 使用内置 `data/cn-protection.jsonl` 索引生成智能初筛方案（干跑，不修改任何数据）。
/// 使用宿主提供的保护名录查询生成智能初筛方案（干跑，不修改任何数据）。
pub fn plan_auto_cull<F>(
    items: &[CullItem],
    options: AutoCullOptions,
    mut lookup_protection: F,
) -> AutoCullPlan
where
    F: FnMut(&CullItem) -> Option<(ProtectionLevel, String)>,
{
    let mut plan = AutoCullPlan::default();
    plan.summary.total_count = items.len();
    if items.is_empty() {
        return plan;
    }

    let cfg = options.preset.params();

    // 1. 识别连拍组（按传入显示序 + EXIF 拍摄时间差 <= burst_gap_ms）
    let burst_membership = compute_burst_ranks(items, options.burst_gap_ms);

    // 2. 收集全部已评估画质的照片，计算批次相对分位数（0.0 = 最低，1.0 = 最高）
    let mut scored_indices: Vec<(usize, f32)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let q = m.quality_score.filter(|v| v.is_finite())?;
            Some((i, q))
        })
        .collect();
    plan.summary.scored_count = scored_indices.len();
    plan.summary.unscored_count = items.len().saturating_sub(scored_indices.len());

    if scored_indices.is_empty() {
        return plan;
    }

    scored_indices.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let n_scored = scored_indices.len();
    let mut percentile_of: HashMap<usize, f32> = HashMap::with_capacity(n_scored);
    for (rank, &(idx, _)) in scored_indices.iter().enumerate() {
        let pct = if n_scored <= 1 {
            0.5
        } else {
            rank as f32 / (n_scored - 1) as f32
        };
        percentile_of.insert(idx, pct);
    }

    let mut protected_names: BTreeSet<String> = BTreeSet::new();

    // 3. 逐张决策（相对分位 + 连拍组排名 + 绝对门槛 + 国家保护物种豁免）
    for (idx, meta) in items.iter().enumerate() {
        let Some(raw_q) = meta.quality_score.filter(|v| v.is_finite()) else {
            continue;
        };
        if options.preserve_existing_marks && (meta.flag.is_some() || meta.rating != Rating::None) {
            plan.summary.skipped_existing_count += 1;
            continue;
        }

        let sharp = meta
            .head_sharpness
            .filter(|v| v.is_finite())
            .zip(meta.subject_sharpness.filter(|v| v.is_finite()))
            .map(|(h, s)| 0.55 * h + 0.45 * s)
            .or_else(|| meta.subject_sharpness.filter(|v| v.is_finite()))
            .unwrap_or(raw_q);
        let pct = percentile_of.get(&idx).copied().unwrap_or(0.5);
        let burst_info = burst_membership.get(&idx).copied();
        let prot = lookup_protection(meta);

        // 基础规则判定（尚未施加保护豁免）
        let (mut flag, mut reason) = evaluate_base_flag(raw_q, sharp, pct, burst_info, &cfg);

        // 保护物种豁免与加权：国家一级 / 二级重点保护动物绝不自动淘汰！
        let mut protected_spared = false;
        let prot_level = prot.as_ref().map(|(lv, _)| *lv);
        let eff_q = match prot_level {
            Some(ProtectionLevel::Class1) => (raw_q + 12.0).min(100.0),
            Some(ProtectionLevel::Class2) => (raw_q + 7.0).min(100.0),
            Some(ProtectionLevel::SanYou) | None => raw_q,
        };

        if let Some((lv, sp_name)) = prot.filter(|(lv, _)| lv.is_national_key()) {
            if flag == Some(Flag::Reject) {
                // 原本会被淘汰 → 强制豁免！一级保护且画质尚可（或为该连拍最优帧）甚至直接入选
                protected_spared = true;
                protected_names.insert(sp_name.clone());
                let is_burst_winner = burst_info.is_none_or(|b| b.rank_in_burst == 0);
                if lv == ProtectionLevel::Class1
                    && (raw_q >= cfg.hard_reject_quality * 0.65 || is_burst_winner)
                {
                    flag = Some(Flag::Pick);
                    reason = format!("{}保护豁免入选（{}）", lv.label(), sp_name);
                } else {
                    flag = None;
                    reason = format!("{}保护豁免（{}，不自动淘汰）", lv.label(), sp_name);
                }
            } else if flag.is_none() {
                // 中性帧：保护物种获得优先入选提升
                let boost_pick_floor = match lv {
                    ProtectionLevel::Class1 => cfg.min_pick_quality - 12.0,
                    ProtectionLevel::Class2 => cfg.min_pick_quality - 7.0,
                    ProtectionLevel::SanYou => cfg.min_pick_quality,
                };
                if raw_q >= boost_pick_floor {
                    flag = Some(Flag::Pick);
                    protected_spared = true;
                    protected_names.insert(sp_name.clone());
                    reason = format!("{}保护加权入选（{}）", lv.label(), sp_name);
                }
            } else if flag == Some(Flag::Pick) {
                // 本身已入选的保护物种也计入保护物种记录提示（不虚增豁免）
            }
        }

        // 1–3★ 星级建议（保留 4–5★ 给人工精选）
        let rating = if !options.apply_ratings {
            meta.rating
        } else if flag == Some(Flag::Reject) {
            Rating::None
        } else if eff_q >= cfg.star3_quality
            || (pct >= 1.0 - (cfg.pick_top_pct * 0.45) && eff_q >= cfg.star2_quality + 4.0)
        {
            Rating::Three
        } else if eff_q >= cfg.star2_quality {
            Rating::Two
        } else if eff_q >= cfg.star1_quality || protected_spared {
            Rating::One
        } else {
            Rating::None
        };

        // 统计计数
        match flag {
            Some(Flag::Pick) => plan.summary.pick_count += 1,
            Some(Flag::Reject) => plan.summary.reject_count += 1,
            None => plan.summary.neutral_count += 1,
        }
        match rating {
            Rating::Three => plan.summary.star3_count += 1,
            Rating::Two => plan.summary.star2_count += 1,
            Rating::One => plan.summary.star1_count += 1,
            _ => plan.summary.unrated_count += 1,
        }
        if protected_spared {
            plan.summary.protected_exempt_count += 1;
        }

        plan.proposals.push(AutoCullProposal {
            index: idx,
            rel_path: meta.rel_path.clone(),
            proposed_flag: flag,
            proposed_rating: rating,
            protection: prot_level,
            protected_spared,
            reason,
        });
    }

    plan.summary.protected_species_names = protected_names.into_iter().collect();
    plan
}
fn evaluate_base_flag(
    raw_q: f32,
    sharp: f32,
    batch_pct: f32,
    burst: Option<BurstRank>,
    cfg: &PresetThresholds,
) -> (Option<Flag>, String) {
    // 1. 明显虚焦/极低画质硬淘汰
    if raw_q < cfg.hard_reject_quality || sharp < cfg.hard_reject_sharpness {
        return (
            Some(Flag::Reject),
            format!("画质/锐度低于门槛（画质 {raw_q:.0}，锐度 {sharp:.0}）"),
        );
    }

    // 2. 连拍组内相对淘汰：非最优帧若落后组内冠军超过容差或超出组内保留数，标为淘汰
    if let Some(b) = burst {
        let gap = b.best_quality - raw_q;
        if b.rank_in_burst > 0 {
            let keep_near_tie = b.rank_in_burst <= cfg.burst_keep_max_extra
                && gap <= cfg.burst_near_tie_margin
                && raw_q >= cfg.min_pick_quality;
            if !keep_near_tie {
                return (
                    Some(Flag::Reject),
                    format!(
                        "连拍组非最优帧（第 {}/{}，低于最优 {:.0} 分）",
                        b.rank_in_burst + 1,
                        b.group_size,
                        gap.max(0.0)
                    ),
                );
            }
        }
        // 连拍组冠军：达标即入选，否则留待复看（不轻易淘汰连拍冠军）
        if b.rank_in_burst == 0 && raw_q >= cfg.min_pick_quality && sharp >= cfg.min_pick_sharpness
        {
            return (Some(Flag::Pick), format!("连拍最优帧（画质 {raw_q:.0}）"));
        }
    }

    // 3. 批次相对高分入选（前 pick_top_pct 且满足绝对画质/锐度下限，或高分直通）
    let high_quality_direct = raw_q >= cfg.star2_quality + 8.0 && sharp >= cfg.min_pick_sharpness;
    let in_top_pct = batch_pct >= (1.0 - cfg.pick_top_pct)
        && raw_q >= cfg.min_pick_quality
        && sharp >= cfg.min_pick_sharpness;
    if high_quality_direct || in_top_pct {
        return (Some(Flag::Pick), format!("高画质入选（画质 {raw_q:.0}）"));
    }

    // 4. 批次相对低分淘汰（处于后 reject_bottom_pct 且画质低于入选线）
    if batch_pct < cfg.reject_bottom_pct && raw_q < cfg.min_pick_quality {
        return (
            Some(Flag::Reject),
            format!(
                "同批相对偏弱（画质 {raw_q:.0}，后 {:.0}%）",
                (batch_pct * 100.0).max(1.0)
            ),
        );
    }

    (None, format!("中等画质保留（画质 {raw_q:.0}）"))
}

#[derive(Debug, Clone, Copy)]
struct BurstRank {
    rank_in_burst: usize,
    group_size: usize,
    best_quality: f32,
}

/// 按拍摄时间差 <= `gap_ms` 分组并在每组内按画质→锐度→体积→路径排名。
/// 先按 `date_taken` 升序排列再切分连拍，确保网格按画质/锐度/文件名等非时间顺序排序时仍能正确聚类。
fn compute_burst_ranks(items: &[CullItem], gap_ms: i64) -> HashMap<usize, BurstRank> {
    let mut timed: Vec<(i64, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| parse_exif_date_ms(item.date_taken.as_deref()).map(|t| (t, idx)))
        .collect();
    timed.sort_unstable_by_key(|&(ts, idx)| (ts, idx));

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut prev_t: Option<i64> = None;

    for (t, idx) in timed {
        if let Some(pt) = prev_t
            && t.saturating_sub(pt) <= gap_ms
        {
            cur.push(idx);
        } else {
            if cur.len() >= 2 {
                groups.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            cur.push(idx);
        }
        prev_t = Some(t);
    }
    if cur.len() >= 2 {
        groups.push(cur);
    }

    let mut out = HashMap::new();
    for mut g in groups {
        g.sort_by(|&ia, &ib| compare_burst_member(&items[ia], &items[ib]));
        let best_q = items[g[0]]
            .quality_score
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let group_size = g.len();
        for (rank, idx) in g.into_iter().enumerate() {
            out.insert(
                idx,
                BurstRank {
                    rank_in_burst: rank,
                    group_size,
                    best_quality: best_q,
                },
            );
        }
    }
    out
}

fn cmp_opt_f32_desc(a: Option<f32>, b: Option<f32>) -> Ordering {
    match (a.filter(|v| v.is_finite()), b.filter(|v| v.is_finite())) {
        (Some(va), Some(vb)) => vb.total_cmp(&va),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_burst_member(a: &CullItem, b: &CullItem) -> Ordering {
    let d_q = cmp_opt_f32_desc(a.quality_score, b.quality_score);
    if d_q != Ordering::Equal {
        return d_q;
    }
    let d_s = cmp_opt_f32_desc(a.subject_sharpness, b.subject_sharpness);
    if d_s != Ordering::Equal {
        return d_s;
    }
    let d_sz = b.file_size.unwrap_or(0).cmp(&a.file_size.unwrap_or(0));
    if d_sz != Ordering::Equal {
        return d_sz;
    }
    a.rel_path.cmp(&b.rel_path)
}

fn parse_exif_date_ms(s: Option<&str>) -> Option<i64> {
    let s = s?.trim();
    if s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    if !b[0..4].iter().all(u8::is_ascii_digit)
        || b[4].is_ascii_digit()
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || b[7].is_ascii_digit()
        || !b[8..10].iter().all(u8::is_ascii_digit)
        || b[10].is_ascii_digit()
        || !b[11..13].iter().all(u8::is_ascii_digit)
        || b[13].is_ascii_digit()
        || !b[14..16].iter().all(u8::is_ascii_digit)
        || b[16].is_ascii_digit()
        || !b[17..19].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y: i32 = s[0..4].parse().ok()?;
    let mo: u32 = s[5..7].parse().ok()?;
    let d: u32 = s[8..10].parse().ok()?;
    let h: u32 = s[11..13].parse().ok()?;
    let mi: u32 = s[14..16].parse().ok()?;
    let se: u32 = s[17..19].parse().ok()?;
    let date = NaiveDate::from_ymd_opt(y, mo, d)?;
    let dt = date.and_hms_opt(h, mi, se)?;
    Some(Utc.from_utc_datetime(&dt).timestamp_millis())
}

/// 按拍摄时间差聚类连拍组，返回每组按最优帧在前排序的 rel_path 列表（仅长度 ≥ 2 的组）。
pub fn burst_groups(items: &[CullItem], gap_ms: i64) -> Vec<Vec<String>> {
    let mut timed: Vec<(i64, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| parse_exif_date_ms(item.date_taken.as_deref()).map(|t| (t, idx)))
        .collect();
    timed.sort_unstable_by_key(|&(ts, idx)| (ts, idx));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut prev_t: Option<i64> = None;
    for (t, idx) in timed {
        if let Some(pt) = prev_t
            && t.saturating_sub(pt) <= gap_ms
        {
            cur.push(idx);
        } else {
            if cur.len() >= 2 {
                groups.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            cur.push(idx);
        }
        prev_t = Some(t);
    }
    if cur.len() >= 2 {
        groups.push(cur);
    }
    groups
        .into_iter()
        .map(|mut g| {
            g.sort_by(|&ia, &ib| compare_burst_member(&items[ia], &items[ib]));
            g.into_iter().map(|i| items[i].rel_path.clone()).collect()
        })
        .collect()
}

/// 连拍选优的淘汰建议。
#[derive(Debug, Clone, PartialEq)]
pub struct BurstCullProposal {
    pub rel_path: String,
    pub proposed_flag: Option<Flag>,
    pub proposed_rating: Rating,
    pub protection: Option<ProtectionLevel>,
}

/// 连拍选优汇总。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BurstCullSummary {
    pub group_count: usize,
    pub skipped_existing_count: usize,
    pub reject_count: usize,
    pub protected_exempt_count: usize,
    pub protected_species_names: Vec<String>,
}

/// 连拍选优完整方案（干跑，不修改任何数据）。
#[derive(Debug, Clone, Default)]
pub struct BurstCullPlan {
    pub proposals: Vec<BurstCullProposal>,
    pub summary: BurstCullSummary,
}

/// 对每个连拍组保留最优帧，其余非最优帧建议标为淘汰。
/// 遵守「跳过已有手动旗标/星级」与「国家一/二级保护物种不自动淘汰」两项保护规则。
pub fn plan_burst_cull<F>(
    items: &[CullItem],
    options: AutoCullOptions,
    mut lookup_protection: F,
) -> BurstCullPlan
where
    F: FnMut(&CullItem) -> Option<(ProtectionLevel, String)>,
{
    let mut plan = BurstCullPlan::default();
    let groups = burst_groups(items, options.burst_gap_ms);
    plan.summary.group_count = groups.len();
    let mut protected_names: BTreeSet<String> = BTreeSet::new();
    for group in &groups {
        for rel in group.iter().skip(1) {
            let Some(item) = items.iter().find(|it| &it.rel_path == rel) else {
                continue;
            };
            if options.preserve_existing_marks
                && (item.flag.is_some() || item.rating != Rating::None)
            {
                plan.summary.skipped_existing_count += 1;
                continue;
            }
            let prot = lookup_protection(item);
            if let Some((_, sp_name)) = prot.as_ref().filter(|(lv, _)| lv.is_national_key()) {
                plan.summary.protected_exempt_count += 1;
                protected_names.insert(sp_name.clone());
                continue;
            }
            plan.proposals.push(BurstCullProposal {
                rel_path: rel.clone(),
                proposed_flag: Some(Flag::Reject),
                proposed_rating: item.rating,
                protection: prot.map(|(lv, _)| lv),
            });
        }
    }
    plan.summary.reject_count = plan.proposals.len();
    plan.summary.protected_species_names = protected_names.into_iter().collect();
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, q: f32, date: &str, species: Option<&str>) -> CullItem {
        CullItem {
            rel_path: format!("{name}.jpg"),
            date_taken: Some(date.to_string()),
            file_size: Some(2_000_000),
            rating: Rating::None,
            flag: None,
            quality_score: Some(q),
            subject_sharpness: Some(q),
            head_sharpness: None,
            taxon_name: species.map(str::to_string),
            subjects: species
                .map(|s| vec![(s.to_string(), String::new())])
                .unwrap_or_default(),
        }
    }

    #[test]
    fn test_plan_marks_low_quality_reject_and_high_quality_pick() {
        let items = vec![
            item("a", 85.0, "2026:12:11 08:00:00", None),
            item("b", 30.0, "2026:12:11 09:00:00", None),
        ];
        let plan = plan_auto_cull(&items, AutoCullOptions::default(), |_| None);
        assert_eq!(plan.summary.total_count, 2);
        assert!(
            plan.proposals
                .iter()
                .any(|p| p.proposed_flag == Some(Flag::Pick))
        );
        assert!(
            plan.proposals
                .iter()
                .any(|p| p.proposed_flag == Some(Flag::Reject))
        );
    }

    #[test]
    fn test_national_key_species_never_auto_rejected() {
        let items = vec![item("rare", 20.0, "2026:12:11 08:00:00", Some("朱鹮"))];
        let plan = plan_auto_cull(&items, AutoCullOptions::default(), |_| {
            Some((ProtectionLevel::Class1, "朱鹮".to_string()))
        });
        let p = &plan.proposals[0];
        assert_ne!(p.proposed_flag, Some(Flag::Reject));
        assert_eq!(plan.summary.protected_exempt_count, 1);
    }

    #[test]
    fn test_burst_group_keeps_best_frame() {
        let items = vec![
            item("a", 70.0, "2026:12:11 08:00:00", None),
            item("b", 50.0, "2026:12:11 08:00:01", None),
        ];
        let plan = plan_auto_cull(&items, AutoCullOptions::default(), |_| None);
        let best = plan
            .proposals
            .iter()
            .find(|p| p.rel_path == "a.jpg")
            .unwrap();
        let worse = plan
            .proposals
            .iter()
            .find(|p| p.rel_path == "b.jpg")
            .unwrap();
        assert_eq!(best.proposed_flag, Some(Flag::Pick));
        assert_eq!(worse.proposed_flag, Some(Flag::Reject));
    }

    #[test]
    fn test_burst_cull_respects_existing_marks() {
        let mut best = item("a", 70.0, "2026:12:11 08:00:00", None);
        let mut worse = item("b", 50.0, "2026:12:11 08:00:01", None);
        worse.rating = Rating::Two;
        best.flag = Some(Flag::Pick);
        let plan = plan_burst_cull(&[best, worse], AutoCullOptions::default(), |_| None);
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.summary.skipped_existing_count, 1);
        assert_eq!(plan.summary.reject_count, 0);
    }

    #[test]
    fn test_burst_cull_protected_species_not_rejected() {
        let items = vec![
            item("a", 70.0, "2026:12:11 08:00:00", Some("朱鹮")),
            item("b", 50.0, "2026:12:11 08:00:01", Some("朱鹮")),
        ];
        let plan = plan_burst_cull(&items, AutoCullOptions::default(), |_| {
            Some((ProtectionLevel::Class1, "朱鹮".to_string()))
        });
        assert!(plan.proposals.is_empty());
        assert_eq!(plan.summary.protected_exempt_count, 1);
        assert_eq!(plan.summary.reject_count, 0);
        assert_eq!(
            plan.summary.protected_species_names,
            vec!["朱鹮".to_string()]
        );
    }

    #[test]
    fn test_burst_cull_rejects_non_best_when_no_marks_or_protection() {
        let items = vec![
            item("a", 70.0, "2026:12:11 08:00:00", None),
            item("b", 50.0, "2026:12:11 08:00:01", None),
        ];
        let plan = plan_burst_cull(&items, AutoCullOptions::default(), |_| None);
        assert_eq!(plan.summary.group_count, 1);
        assert_eq!(plan.proposals.len(), 1);
        assert_eq!(plan.proposals[0].rel_path, "b.jpg");
        assert_eq!(plan.proposals[0].proposed_flag, Some(Flag::Reject));
        assert_eq!(plan.proposals[0].proposed_rating, Rating::None);
    }
}
