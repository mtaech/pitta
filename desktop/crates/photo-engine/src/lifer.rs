//! 个人新种（Lifer）与国家保护等级高亮评估引擎（全同步、纯算法）。
//!
//! 融合 `global.db` 的照片物种索引（`species_index`）与历史导入观鸟清单（`imported_sightings`），
//! 并借助 `ProtectionIndex`（`cn-protection.jsonl` + `species.jsonl`）实现简体/繁体/拉丁学名归并：
//! - 计算单张照片的最高保护等级（国家一级 / 国家二级 / 三有 / IUCN 受威胁等级）；
//! - 判定单张照片是否命中「个人新种（Lifer）」及其生涯首见日期与来源；
//! - 在识别完成或人工修正物种时生成新种 / 重点保护物种发现通知（供 UI Toast 提示）。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use photo_domain::{CaptureMeta, RecognitionFailureStage};
use serde::{Deserialize, Serialize};

use crate::global_db::{
    GlobalDb, GlobalDbError, GlobalImportedSightingBrief, GlobalPhotoSightingBrief,
    canonical_photo_key, normalize_date_ymd,
};
use crate::protection::{CaptureProtectionInfo, ProtectionIndex, ProtectionLevel};

/// 物种生涯首见记录的来源分类。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirstSeenSource {
    #[default]
    None,
    /// 当前照片本身即为该物种生涯首见
    CurrentCapture,
    /// 当前目录内更早的拍摄为生涯首见
    CurrentFolder,
    /// 照片库其他目录中已有更早记录
    PhotoLibrary,
    /// 历史导入观鸟清单（eBird / 中国观鸟记录中心）中已有更早记录
    ImportedChecklist,
}

impl FirstSeenSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "",
            Self::CurrentCapture => "本次新种",
            Self::CurrentFolder => "本目录首见",
            Self::PhotoLibrary => "照片库",
            Self::ImportedChecklist => "历史清单",
        }
    }
}

/// 单张照片的个人新种与国家保护综合高亮结果（供网格徽标、预览 HUD、信息栏与筛选器共用）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureHighlight {
    /// 最高保护级别信息（国家一级/二级/三有 + IUCN）
    pub protection: Option<CaptureProtectionInfo>,
    /// 是否为个人新种（Lifer）
    pub is_lifer: bool,
    /// 命中个人新种的物种展示名列表（多主体时去重保序）
    pub lifer_species: Vec<String>,
    /// 主物种（或新种物种）的生涯首见日期（规范化 `YYYY-MM-DD` / `YYYY-MM`）
    pub first_seen_date: Option<String>,
    /// 生涯首见记录来源
    pub first_seen_source: FirstSeenSource,
}

impl CaptureHighlight {
    /// 是否命中「保护物种」筛选口径（国家一级/二级/三有 或 IUCN 受威胁 CR/EN/VU/EW/EX）。
    pub fn is_protected(&self) -> bool {
        self.protection
            .as_ref()
            .is_some_and(CaptureProtectionInfo::is_protected)
    }

    /// 网格缩略图保护徽标文案（`一级` / `二级` / `三有` / `CR` / `EN` / `VU`）。
    pub fn protection_grid_badge(&self) -> Option<&'static str> {
        self.protection
            .as_ref()
            .and_then(CaptureProtectionInfo::grid_badge)
    }

    /// 国家重点保护等级（国家一级 / 二级 / 三有）。
    pub fn cn_protection_level(&self) -> Option<ProtectionLevel> {
        self.protection.as_ref().and_then(|p| p.cn_level)
    }

    /// 格式化生涯首见文案（用于信息栏 / 预览 HUD，零中点 `·`）。
    pub fn first_seen_display(&self) -> Option<String> {
        match (&self.first_seen_date, self.first_seen_source) {
            (Some(date), FirstSeenSource::None) => Some(date.clone()),
            (Some(date), src) => Some(format!("{date}（{}）", src.label())),
            (None, FirstSeenSource::CurrentCapture) => Some("本次新种（无拍摄日期）".to_string()),
            (None, FirstSeenSource::ImportedChecklist) => Some("已有历史清单记录".to_string()),
            (None, FirstSeenSource::PhotoLibrary) => Some("已有照片库记录".to_string()),
            _ => None,
        }
    }
}

/// 识别完成或人工修正后触发的高亮发现通知（用于 UI 浮标提示，零中点 `·`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryNotice {
    /// 新发现的个人新种名称（去重保序）
    pub new_lifers: Vec<String>,
    /// 发现的国家重点保护物种（一级/二级，去重并保留最高等级）
    pub key_protected: Vec<(String, ProtectionLevel)>,
}

impl DiscoveryNotice {
    pub fn is_notable(&self) -> bool {
        !self.new_lifers.is_empty() || !self.key_protected.is_empty()
    }

    /// 合并多条发现通知（批量识别收口汇总，避免逐张弹几十条 Toast）。
    pub fn merge_from(&mut self, other: DiscoveryNotice) {
        for sp in other.new_lifers {
            if !self.new_lifers.iter().any(|x| x == &sp) {
                self.new_lifers.push(sp);
            }
        }
        for (sp, lv) in other.key_protected {
            if let Some((_, existing_lv)) = self.key_protected.iter_mut().find(|(s, _)| s == &sp) {
                *existing_lv = (*existing_lv).min(lv);
            } else {
                self.key_protected.push((sp, lv));
            }
        }
        self.key_protected
            .sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    }

    /// 生成 UI Toast 标题与副文案（简洁中文、零中点 `·`）。
    pub fn format_toast(&self) -> Option<(String, String)> {
        if !self.is_notable() {
            return None;
        }
        let fmt_names = |names: &[String]| -> String {
            if names.len() <= 3 {
                names.join("、")
            } else {
                format!("{} 等 {} 种", names[..3].join("、"), names.len())
            }
        };
        let prot_names: Vec<String> = self
            .key_protected
            .iter()
            .map(|(sp, lv)| format!("{sp}（{}）", lv.label()))
            .collect();

        match (self.new_lifers.is_empty(), self.key_protected.is_empty()) {
            (false, false) => {
                // 单种同时是新种又是重点保护物种时合并成更精炼的庆祝文案
                if self.new_lifers.len() == 1
                    && self.key_protected.len() == 1
                    && self.new_lifers[0] == self.key_protected[0].0
                {
                    let (sp, lv) = &self.key_protected[0];
                    Some((format!("发现个人新种（{}）", lv.label()), sp.clone()))
                } else {
                    Some((
                        format!(
                            "发现 {} 个个人新种与 {} 个重点保护物种",
                            self.new_lifers.len(),
                            self.key_protected.len()
                        ),
                        format!(
                            "新种：{}  保护：{}",
                            fmt_names(&self.new_lifers),
                            fmt_names(&prot_names)
                        ),
                    ))
                }
            }
            (false, true) => {
                let title = if self.new_lifers.len() == 1 {
                    "发现个人新种".to_string()
                } else {
                    format!("发现 {} 个个人新种", self.new_lifers.len())
                };
                Some((title, fmt_names(&self.new_lifers)))
            }
            (true, false) => {
                let has_class1 = self
                    .key_protected
                    .iter()
                    .any(|(_, lv)| *lv == ProtectionLevel::Class1);
                let title = if has_class1 {
                    "发现国家一级保护物种".to_string()
                } else {
                    "发现国家二级保护物种".to_string()
                };
                Some((title, fmt_names(&prot_names)))
            }
            (true, true) => None,
        }
    }
}

/// 单个规范化物种在用户生涯库中的目击汇总记录。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SpeciesLifeRecord {
    external_photo_count: usize,
    external_photo_earliest: Option<String>,
    imported_count: usize,
    imported_earliest: Option<String>,
    folder_earliest: Option<String>,
}

/// 用户生涯名录内存快照：一次查询即可 O(1) 评估整个目录的 Lifer 与保护高亮。
pub struct LifeListSnapshot<'a> {
    protection: &'a ProtectionIndex,
    /// 是否加载了真实生涯库（`false` 表示 `global.db` 不可用，仅评估保护等级，不误报新种）
    has_life_list: bool,
    records: HashMap<String, SpeciesLifeRecord>,
}

impl<'a> LifeListSnapshot<'a> {
    /// 仅评估国家保护/IUCN 等级（`global.db` 不可用时的安全降级）。
    pub fn protection_only(protection: &'a ProtectionIndex) -> Self {
        Self {
            protection,
            has_life_list: false,
            records: HashMap::new(),
        }
    }

    /// 从 `GlobalDb` 构建当前目录上下文的生涯名录快照。
    ///
    /// 将 `current_items` 对应的 `(folder, rel_path)` 归入「当前目录」桶而非「外部照片库」桶，
    /// 从而在重开已扫描目录、目录内多张同种拍摄以及历史导入清单共存时都保持准确口径。
    pub fn from_global_db(
        db: &GlobalDb,
        protection: &'a ProtectionIndex,
        current_folder: Option<&Path>,
        current_items: &[CaptureMeta],
    ) -> Result<Self, GlobalDbError> {
        let photo_briefs = db.all_photo_sighting_briefs()?;
        let imported_briefs = db.all_imported_sighting_briefs()?;
        Ok(Self::from_briefs(
            protection,
            &photo_briefs,
            &imported_briefs,
            current_folder,
            current_items,
        ))
    }

    /// 从轻量目击摘要切片构建生涯名录快照（纯内存，便于单测）。
    pub fn from_briefs(
        protection: &'a ProtectionIndex,
        photo_briefs: &[GlobalPhotoSightingBrief],
        imported_briefs: &[GlobalImportedSightingBrief],
        current_folder: Option<&Path>,
        current_items: &[CaptureMeta],
    ) -> Self {
        let current_keys: HashSet<(String, String)> = current_items
            .iter()
            .filter_map(|m| canonical_key_for_primary_path(current_folder, &m.primary_path))
            .collect();

        let mut records: HashMap<String, SpeciesLifeRecord> = HashMap::new();

        // 1. 聚合外部照片库记录（排除当前目录内照片，避免重扫本目录时把自己当成「外部历史」）
        for brief in photo_briefs {
            if current_keys.contains(&(brief.folder.clone(), brief.rel_path.clone())) {
                continue;
            }
            let Some(key) = protection.canonical_species_key(Some(&brief.species_name), None)
            else {
                continue;
            };
            let entry = records.entry(key).or_default();
            entry.external_photo_count += 1;
            update_min_date(
                &mut entry.external_photo_earliest,
                brief.date_ymd.as_deref(),
            );
        }

        // 2. 聚合历史导入观鸟记录（eBird / 中国观鸟记录中心）
        for imp in imported_briefs {
            let latin = (!imp.latin_name.trim().is_empty()).then_some(imp.latin_name.as_str());
            let cn = (!imp.species_cn.trim().is_empty()).then_some(imp.species_cn.as_str());
            let Some(key) = protection.canonical_species_key(cn, latin) else {
                continue;
            };
            let entry = records.entry(key).or_default();
            entry.imported_count += 1;
            update_min_date(&mut entry.imported_earliest, imp.obs_date_ymd.as_deref());
        }

        // 3. 聚合当前目录照片的最早拍摄日期（识别同目录跨多天行程中的首见日）
        for meta in current_items {
            let cap_ymd = meta.date_taken.as_deref().and_then(normalize_date_ymd);
            for (disp, latin) in extract_capture_species(meta) {
                let Some(key) =
                    protection.canonical_species_key(Some(disp.as_str()), latin.as_deref())
                else {
                    continue;
                };
                let entry = records.entry(key).or_default();
                update_min_date(&mut entry.folder_earliest, cap_ymd.as_deref());
            }
        }

        Self {
            protection,
            has_life_list: true,
            records,
        }
    }

    /// 评估单张照片的保护等级、Lifer 状态与生涯首见日期。
    pub fn evaluate_capture(&self, meta: &CaptureMeta) -> CaptureHighlight {
        let protection = self.protection.lookup_capture_detail(meta);
        if !self.has_life_list {
            return CaptureHighlight {
                protection,
                ..CaptureHighlight::default()
            };
        }

        let species_list = extract_capture_species(meta);
        if species_list.is_empty() {
            return CaptureHighlight {
                protection,
                ..CaptureHighlight::default()
            };
        }

        let cap_ymd = meta.date_taken.as_deref().and_then(normalize_date_ymd);
        let mut lifer_species: Vec<String> = Vec::new();
        let mut lifer_seen_keys: HashSet<String> = HashSet::new();
        let mut primary_first: Option<(Option<String>, FirstSeenSource)> = None;
        let mut lifer_first: Option<(Option<String>, FirstSeenSource)> = None;

        for (disp, latin) in species_list {
            let Some(key) = self
                .protection
                .canonical_species_key(Some(disp.as_str()), latin.as_deref())
            else {
                continue;
            };
            let rec = self.records.get(&key);
            let eval = evaluate_species_lifer(rec, cap_ymd.as_deref());
            if primary_first.is_none() {
                primary_first = Some((eval.first_seen_date.clone(), eval.first_seen_source));
            }
            if eval.is_lifer {
                if lifer_first.is_none() {
                    lifer_first = Some((eval.first_seen_date, eval.first_seen_source));
                }
                if lifer_seen_keys.insert(key) {
                    lifer_species.push(disp);
                }
            }
        }

        let is_lifer = !lifer_species.is_empty();
        let (first_seen_date, first_seen_source) = lifer_first
            .or(primary_first)
            .unwrap_or((None, FirstSeenSource::None));

        CaptureHighlight {
            protection,
            is_lifer,
            lifer_species,
            first_seen_date,
            first_seen_source,
        }
    }

    /// 批量评估目录内全部照片的高亮映射（键 = `CaptureMeta.primary_path`）。
    pub fn evaluate_all(&self, items: &[CaptureMeta]) -> HashMap<String, CaptureHighlight> {
        let mut out = HashMap::with_capacity(items.len());
        for meta in items {
            let hl = self.evaluate_capture(meta);
            if hl.is_lifer || hl.protection.is_some() || hl.first_seen_date.is_some() {
                out.insert(meta.primary_path.clone(), hl);
            }
        }
        out
    }

    /// 基于当前高亮结果构建「新发现」Toast 通知（仅包含个人新种与国家一级/二级重点保护物种）。
    pub fn discovery_notice_for(&self, meta: &CaptureMeta) -> DiscoveryNotice {
        let hl = self.evaluate_capture(meta);
        let mut notice = DiscoveryNotice {
            new_lifers: hl.lifer_species,
            key_protected: Vec::new(),
        };
        let mut prot_map: HashMap<String, ProtectionLevel> = HashMap::new();
        for (disp, latin) in extract_capture_species(meta) {
            if let Some(lv) = self
                .protection
                .lookup(Some(disp.as_str()), latin.as_deref())
                && lv.is_national_key()
            {
                prot_map
                    .entry(disp)
                    .and_modify(|cur| *cur = (*cur).min(lv))
                    .or_insert(lv);
            }
        }
        let mut prot_list: Vec<(String, ProtectionLevel)> = prot_map.into_iter().collect();
        prot_list.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        notice.key_protected = prot_list;
        notice
    }
}

struct SpeciesLiferEval {
    is_lifer: bool,
    first_seen_date: Option<String>,
    first_seen_source: FirstSeenSource,
}

/// 纯函数判定单个物种记录对当前拍摄日期是否构成 Lifer，并返回首见日期与来源。
///
/// 历史记录优先规则：
/// 1. 若外部照片库或历史导入清单（`imported_sightings`）中存在更早日期的记录，则绝非 Lifer，
///    首见日期取全库最早日期（历史清单与照片库同日时保留历史清单来源标识）。
/// 2. 若从未在外部出现，且当前拍摄日期等于本目录最早日期（或均无日期），则判定为 Lifer。
/// 3. 若当前拍摄日期严格早于所有外部记录，或等于全库最早记录日期，则判定为 Lifer。
fn evaluate_species_lifer(
    rec: Option<&SpeciesLifeRecord>,
    cap_ymd: Option<&str>,
) -> SpeciesLiferEval {
    let Some(rec) = rec else {
        return SpeciesLiferEval {
            is_lifer: true,
            first_seen_date: cap_ymd.map(str::to_string),
            first_seen_source: FirstSeenSource::CurrentCapture,
        };
    };

    let seen_externally = rec.external_photo_count > 0 || rec.imported_count > 0;
    let (ext_earliest, ext_source) = earliest_external(rec);

    if !seen_externally {
        let effective_folder_earliest = match (rec.folder_earliest.as_deref(), cap_ymd) {
            (Some(fe), Some(cd)) => Some(if cd < fe { cd } else { fe }.to_string()),
            (Some(fe), None) => Some(fe.to_string()),
            (None, Some(cd)) => Some(cd.to_string()),
            (None, None) => None,
        };
        let is_lifer = match (cap_ymd, effective_folder_earliest.as_deref()) {
            (Some(cd), Some(fe)) => cd <= fe,
            _ => true,
        };
        return SpeciesLiferEval {
            is_lifer,
            first_seen_date: effective_folder_earliest,
            first_seen_source: if is_lifer {
                FirstSeenSource::CurrentCapture
            } else {
                FirstSeenSource::CurrentFolder
            },
        };
    }

    // 存在外部历史记录（历史导入清单或照片库其他目录）
    match (cap_ymd, ext_earliest.as_deref()) {
        (Some(cd), Some(ee)) if cd < ee => {
            // 当前拍摄比所有外部记录都早（如补扫老照片归档目录）
            let is_earliest_in_folder = rec.folder_earliest.as_deref().is_none_or(|fe| cd <= fe);
            let overall = rec
                .folder_earliest
                .as_deref()
                .map(|fe| if cd < fe { cd } else { fe })
                .unwrap_or(cd);
            SpeciesLiferEval {
                is_lifer: is_earliest_in_folder,
                first_seen_date: Some(overall.to_string()),
                first_seen_source: if is_earliest_in_folder {
                    FirstSeenSource::CurrentCapture
                } else {
                    FirstSeenSource::CurrentFolder
                },
            }
        }
        (Some(cd), Some(ee)) if cd == ee => {
            // 当前拍摄日期与全库最早日期完全一致（如当日外拍并同步导入当日清单 / 拆目录同日拍摄）
            let is_earliest_in_folder = rec.folder_earliest.as_deref().is_none_or(|fe| cd <= fe);
            SpeciesLiferEval {
                is_lifer: is_earliest_in_folder,
                first_seen_date: Some(ee.to_string()),
                first_seen_source: if is_earliest_in_folder {
                    FirstSeenSource::CurrentCapture
                } else {
                    ext_source
                },
            }
        }
        _ => {
            // 已有更早历史记录，或无日期可证明早于历史记录 -> 非新种
            SpeciesLiferEval {
                is_lifer: false,
                first_seen_date: ext_earliest,
                first_seen_source: ext_source,
            }
        }
    }
}

fn earliest_external(rec: &SpeciesLifeRecord) -> (Option<String>, FirstSeenSource) {
    match (
        rec.imported_earliest.as_deref(),
        rec.external_photo_earliest.as_deref(),
    ) {
        (Some(imp), Some(pho)) => {
            if imp <= pho {
                (Some(imp.to_string()), FirstSeenSource::ImportedChecklist)
            } else {
                (Some(pho.to_string()), FirstSeenSource::PhotoLibrary)
            }
        }
        (Some(imp), None) => (Some(imp.to_string()), FirstSeenSource::ImportedChecklist),
        (None, Some(pho)) => (Some(pho.to_string()), FirstSeenSource::PhotoLibrary),
        (None, None) => {
            if rec.imported_count > 0 {
                (None, FirstSeenSource::ImportedChecklist)
            } else if rec.external_photo_count > 0 {
                (None, FirstSeenSource::PhotoLibrary)
            } else {
                (None, FirstSeenSource::None)
            }
        }
    }
}

fn update_min_date(slot: &mut Option<String>, candidate: Option<&str>) {
    let Some(cand) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    match slot {
        Some(cur) if cand < cur.as_str() => *cur = cand.to_string(),
        None => *slot = Some(cand.to_string()),
        _ => {}
    }
}

/// 从 `CaptureMeta` 提取全部有效识别物种 `(display_name, Option<latin_name>)`（去重保序）。
pub fn extract_capture_species(meta: &CaptureMeta) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for subj in &meta.subjects {
        if subj.failure != RecognitionFailureStage::None {
            continue;
        }
        let disp = subj.display_name.trim();
        let latin = subj.latin_name.trim();
        let label = if !disp.is_empty() && disp != "<未识别>" {
            disp
        } else if !latin.is_empty() {
            latin
        } else {
            continue;
        };
        let latin_opt = (!latin.is_empty()).then(|| latin.to_string());
        if seen.insert(label.to_string()) {
            out.push((label.to_string(), latin_opt));
        }
    }

    if let Some(taxon) = meta
        .taxon_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "<未识别>")
        && seen.insert(taxon.to_string())
    {
        out.push((taxon.to_string(), None));
    }

    out
}

/// 将单张照片主路径归一为与 `global.db` 一致的 `(direct_parent_folder, file_name)` 键。
fn canonical_key_for_primary_path(
    current_folder: Option<&Path>,
    primary_path: &str,
) -> Option<(String, String)> {
    let path = Path::new(primary_path);
    if let Some(dir) = current_folder
        && let Ok(rel) = path.strip_prefix(dir)
    {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !rel_str.is_empty() {
            return Some(canonical_photo_key(dir, &rel_str));
        }
    }
    let parent = path.parent()?;
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    if file_name.is_empty() {
        return None;
    }
    Some((parent.to_string_lossy().into_owned(), file_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_db::{ImportedSighting, SpeciesRow};
    use crate::protection::IucnCategory;
    use photo_domain::{Capture, ImageFormat, SourceFile, SubjectSummary};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn make_meta(
        path: &str,
        date_taken: Option<&str>,
        cn: Option<&str>,
        latin: Option<&str>,
    ) -> CaptureMeta {
        let base = Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("IMG");
        let mut meta = CaptureMeta::from_capture(
            &Capture {
                base_name: base.to_string(),
                source_files: vec![SourceFile {
                    path: PathBuf::from(path),
                    format: ImageFormat::Jpeg,
                    file_size: Some(1_000_000),
                }],
                primary_index: 0,
            },
            0,
        );
        meta.date_taken = date_taken.map(str::to_string);
        meta.taxon_name = cn.map(str::to_string);
        if cn.is_some() || latin.is_some() {
            meta.subjects.push(SubjectSummary {
                display_name: cn.unwrap_or("").to_string(),
                latin_name: latin.unwrap_or("").to_string(),
                ..SubjectSummary::default()
            });
        }
        meta
    }

    fn make_species_row(folder: &str, rel: &str, species: &str, date: Option<&str>) -> SpeciesRow {
        SpeciesRow {
            folder: folder.to_string(),
            rel_path: rel.to_string(),
            subject_index: 0,
            species_name: species.to_string(),
            confidence: Some(92.0),
            status: "confirmed".to_string(),
            date_taken: date.map(str::to_string),
            updated_at: "2026-04-12T00:00:00Z".to_string(),
            subject_sharpness: None,
            head_sharpness: None,
            aesthetic_score: None,
            quality_score: None,
            is_in_flight: None,
            gps_lat: None,
            gps_lon: None,
            province: None,
            location_name: None,
        }
    }

    fn make_imported(cn: &str, latin: &str, date: &str, key: &str) -> ImportedSighting {
        ImportedSighting {
            id: 0,
            source: "ebird".to_string(),
            dedup_key: key.to_string(),
            species_cn: cn.to_string(),
            latin_name: latin.to_string(),
            en_name: String::new(),
            obs_date: date.to_string(),
            count: 1,
            province: "云南".to_string(),
            location_name: "百花岭".to_string(),
            lat: None,
            lon: None,
            submission_id: "S1".to_string(),
            note: String::new(),
            imported_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn test_protection_levels_including_sanyou_and_iucn() {
        let custom_prot = r#"
{"scientific_name": "Grus japonensis", "cn_name": "丹顶鹤", "cn_protection": "国家一级", "iucn": "VU"}
{"scientific_name": "Aix galericulata", "cn_name": "鸳鸯", "cn_protection": "国家二级"}
{"scientific_name": "Alcedo atthis", "cn_name": "普通翠鸟", "cn_protection": "三有"}
"#;
        let custom_seed = r#"
{"scientific_name": "Oxyura leucocephala", "zh_name": "白头硬尾鸭", "iucn": "EN"}
{"scientific_name": "Passer montanus", "zh_name": "树麻雀", "iucn": "LC"}
"#;
        let idx = ProtectionIndex::from_jsonl_with_seed_str(custom_prot, custom_seed);

        let crane = make_meta(
            "/a/1.jpg",
            Some("2026:04:12 08:00:00"),
            Some("丹顶鹤"),
            Some("Grus japonensis"),
        );
        let crane_info = idx.lookup_capture_detail(&crane).unwrap();
        assert_eq!(crane_info.cn_level, Some(ProtectionLevel::Class1));
        assert_eq!(crane_info.iucn, Some(IucnCategory::Vu));
        assert_eq!(crane_info.grid_badge(), Some("一级"));
        assert!(crane_info.is_protected());
        assert!(crane_info.is_national_key());
        assert!(!crane_info.full_label().contains('·'));

        let kf = make_meta("/a/2.jpg", None, Some("普通翠鸟"), Some("Alcedo atthis"));
        let kf_info = idx.lookup_capture_detail(&kf).unwrap();
        assert_eq!(kf_info.cn_level, Some(ProtectionLevel::SanYou));
        assert_eq!(kf_info.grid_badge(), Some("三有"));
        assert!(kf_info.is_protected());
        assert!(!kf_info.is_national_key());

        let duck = make_meta("/a/3.jpg", None, Some("白头硬尾鸭"), None);
        let duck_info = idx.lookup_capture_detail(&duck).unwrap();
        assert_eq!(duck_info.cn_level, None);
        assert_eq!(duck_info.iucn, Some(IucnCategory::En));
        assert_eq!(duck_info.grid_badge(), Some("EN"));
        assert!(duck_info.is_protected());

        let sparrow = make_meta("/a/4.jpg", None, Some("树麻雀"), Some("Passer montanus"));
        let sparrow_info = idx.lookup_capture_detail(&sparrow).unwrap();
        assert_eq!(sparrow_info.cn_level, None);
        assert_eq!(sparrow_info.iucn, Some(IucnCategory::Lc));
        assert_eq!(sparrow_info.grid_badge(), None);
        assert!(!sparrow_info.is_protected());
    }

    #[test]
    fn test_lifer_respects_historical_imported_sightings_precedence() {
        let tmp = TempDir::new().unwrap();
        let gdb = GlobalDb::open(tmp.path()).unwrap();

        // 历史 eBird 清单在 2022-05-10 已记录过「丹顶鹤」（甚至只传拉丁名/繁体也能按学名对齐！）
        gdb.insert_imported_sightings(
            &[make_imported(
                "丹頂鶴",
                "Grus japonensis",
                "2022-05-10",
                "k-crane-2022",
            )],
            false,
        )
        .unwrap();

        // 照片库另一个老目录在 2024-03-01 拍过「普通翠鸟」
        gdb.replace_folder(
            "/archive/2024",
            &[make_species_row(
                "/archive/2024",
                "old.jpg",
                "普通翠鸟",
                Some("2024:03:01 09:00:00"),
            )],
        )
        .unwrap();

        // 当前目录（2026-04-12）包含：
        // 1) 丹顶鹤（历史导入已有更早记录 → 非新种，首见 = 2022-05-10 历史清单）
        // 2) 普通翠鸟（其他目录已有更早照片 → 非新种，首见 = 2024-03-01 照片库）
        // 3) 蓝翅八色鸫（全库从未出现 → 个人新种！）
        let cur_dir = Path::new("/trips/2026-04-12");
        let items = vec![
            make_meta(
                "/trips/2026-04-12/crane.jpg",
                Some("2026:04:12 07:30:00"),
                Some("丹顶鹤"),
                Some("Grus japonensis"),
            ),
            make_meta(
                "/trips/2026-04-12/kf.jpg",
                Some("2026:04:12 08:00:00"),
                Some("普通翠鸟"),
                None,
            ),
            make_meta(
                "/trips/2026-04-12/pitta.jpg",
                Some("2026:04:12 09:15:00"),
                Some("蓝翅八色鸫"),
                Some("Pitta moluccensis"),
            ),
        ];

        // 即使当前目录也已经同步写入了 global.db，重开本目录仍应正确识别出「蓝翅八色鸫」为新种！
        gdb.replace_folder(
            "/trips/2026-04-12",
            &[
                make_species_row(
                    "/trips/2026-04-12",
                    "crane.jpg",
                    "丹顶鹤",
                    Some("2026:04:12 07:30:00"),
                ),
                make_species_row(
                    "/trips/2026-04-12",
                    "kf.jpg",
                    "普通翠鸟",
                    Some("2026:04:12 08:00:00"),
                ),
                make_species_row(
                    "/trips/2026-04-12",
                    "pitta.jpg",
                    "蓝翅八色鸫",
                    Some("2026:04:12 09:15:00"),
                ),
            ],
        )
        .unwrap();

        let snap = LifeListSnapshot::from_global_db(
            &gdb,
            ProtectionIndex::global(),
            Some(cur_dir),
            &items,
        )
        .unwrap();

        let crane_hl = snap.evaluate_capture(&items[0]);
        assert!(
            !crane_hl.is_lifer,
            "历史清单 2022 年已记录，2026 年拍摄不应判为新种"
        );
        assert_eq!(crane_hl.first_seen_date.as_deref(), Some("2022-05-10"));
        assert_eq!(
            crane_hl.first_seen_source,
            FirstSeenSource::ImportedChecklist
        );
        assert_eq!(
            crane_hl.cn_protection_level(),
            Some(ProtectionLevel::Class1)
        );

        let kf_hl = snap.evaluate_capture(&items[1]);
        assert!(
            !kf_hl.is_lifer,
            "照片库 2024 年已记录，2026 年拍摄不应判为新种"
        );
        assert_eq!(kf_hl.first_seen_date.as_deref(), Some("2024-03-01"));
        assert_eq!(kf_hl.first_seen_source, FirstSeenSource::PhotoLibrary);

        let pitta_hl = snap.evaluate_capture(&items[2]);
        assert!(pitta_hl.is_lifer, "全库从未出现过，应判为个人新种");
        assert_eq!(pitta_hl.lifer_species, vec!["蓝翅八色鸫".to_string()]);
        assert_eq!(pitta_hl.first_seen_date.as_deref(), Some("2026-04-12"));
        assert_eq!(pitta_hl.first_seen_source, FirstSeenSource::CurrentCapture);
        assert_eq!(
            pitta_hl.cn_protection_level(),
            Some(ProtectionLevel::Class2)
        );

        // 同时命中新种 + 国家二级重点保护时的 Toast 文案（零中点）
        let notice = snap.discovery_notice_for(&items[2]);
        let (title, body) = notice.format_toast().expect("应生成发现提示");
        assert!(title.contains("个人新种") && title.contains("国家二级"));
        assert_eq!(body, "蓝翅八色鸫");
        assert!(!title.contains('·') && !body.contains('·'));
    }

    #[test]
    fn test_lifer_marks_earlier_archived_folder_and_first_day_in_multiday_folder() {
        let tmp = TempDir::new().unwrap();
        let gdb = GlobalDb::open(tmp.path()).unwrap();

        // 历史清单记录在 2025-06-01
        gdb.insert_imported_sightings(
            &[make_imported(
                "鸳鸯",
                "Aix galericulata",
                "2025-06-01",
                "k-duck-2025",
            )],
            false,
        )
        .unwrap();

        // 打开一个 2023 年老归档目录，里面有 2023-11-02 和 2023-11-05 两天的鸳鸯照片
        let cur_dir = Path::new("/archive/2023");
        let items = vec![
            make_meta(
                "/archive/2023/day1.jpg",
                Some("2023:11:02 07:00:00"),
                Some("鸳鸯"),
                Some("Aix galericulata"),
            ),
            make_meta(
                "/archive/2023/day2.jpg",
                Some("2023:11:05 08:00:00"),
                Some("鸳鸯"),
                Some("Aix galericulata"),
            ),
        ];

        let snap = LifeListSnapshot::from_global_db(
            &gdb,
            ProtectionIndex::global(),
            Some(cur_dir),
            &items,
        )
        .unwrap();

        let day1 = snap.evaluate_capture(&items[0]);
        let day2 = snap.evaluate_capture(&items[1]);
        assert!(
            day1.is_lifer,
            "2023-11-02 早于 2025 历史清单且为目录首日，应为新种"
        );
        assert_eq!(day1.first_seen_date.as_deref(), Some("2023-11-02"));
        assert!(!day2.is_lifer, "同目录 3 天后的再次拍摄不应重复判为新种");
        assert_eq!(day2.first_seen_date.as_deref(), Some("2023-11-02"));
        assert_eq!(day2.first_seen_source, FirstSeenSource::CurrentFolder);
    }

    #[test]
    fn test_multisubject_lifer_and_batch_discovery_notice_merge() {
        let tmp = TempDir::new().unwrap();
        let gdb = GlobalDb::open(tmp.path()).unwrap();
        gdb.insert_imported_sightings(
            &[make_imported(
                "树麻雀",
                "Passer montanus",
                "2021-01-10",
                "k-sparrow",
            )],
            false,
        )
        .unwrap();

        let cur_dir = Path::new("/trips/multi");
        let mut mixed = make_meta(
            "/trips/multi/mixed.jpg",
            Some("2026:04:12 10:00:00"),
            Some("树麻雀"),
            Some("Passer montanus"),
        );
        mixed.subjects.push(SubjectSummary {
            index: 1,
            display_name: "白枕鹤".to_string(),
            latin_name: "Antigone vipio".to_string(),
            ..SubjectSummary::default()
        });

        let snap = LifeListSnapshot::from_global_db(
            &gdb,
            ProtectionIndex::global(),
            Some(cur_dir),
            &[mixed.clone()],
        )
        .unwrap();

        let hl = snap.evaluate_capture(&mixed);
        assert!(hl.is_lifer, "多主体中包含未见过的白枕鹤应判定为新种");
        assert_eq!(hl.lifer_species, vec!["白枕鹤".to_string()]);
        assert_eq!(hl.cn_protection_level(), Some(ProtectionLevel::Class2));

        let mut merged = DiscoveryNotice::default();
        merged.merge_from(snap.discovery_notice_for(&mixed));
        merged.merge_from(snap.discovery_notice_for(&mixed)); // 重复合并不应翻倍
        assert_eq!(merged.new_lifers, vec!["白枕鹤".to_string()]);
        assert_eq!(
            merged.key_protected,
            vec![("白枕鹤".to_string(), ProtectionLevel::Class2)]
        );
        let (title, body) = merged.format_toast().unwrap();
        assert!(title.contains("个人新种") && title.contains("国家二级"));
        assert_eq!(body, "白枕鹤");
        assert!(!title.contains('·') && !body.contains('·'));
    }
}
