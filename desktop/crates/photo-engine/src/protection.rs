//! 国家重点保护野生动物与 IUCN 濒危物种查询索引（通用名录数据服务）。
//!
//! - 加载仓库 `data/cn-protection.jsonl`（国家重点保护野生动物名录 2021：国家一级 / 国家二级），
//!   并与 `data/seed/species.jsonl` 按学名交叉补齐简体中文名，确保无论识别结果带简体/繁体中文名
//!   还是仅带拉丁学名都能准确命中保护等级。
//! - 提供三档初筛预设：`Relaxed`（宽松 / 新手）、`Standard`（标准 / 进阶）、`Strict`（严格 / 大师）。
//! - 结合「同批相对分位数 + 连拍组内择优 + 绝对画质门槛」给出 `Pick / Reject / 中性` 与 `1–3★` 建议，
//!   同时对国家一级/二级保护物种提供**绝不自动淘汰**豁免与加权保留。

use std::collections::HashMap;
use std::sync::OnceLock;

use photo_domain::CaptureMeta;
use serde::{Deserialize, Serialize};

const CN_PROTECTION_JSONL: &str = include_str!("../../../../data/cn-protection.jsonl");
const SPECIES_SEED_JSONL: &str = include_str!("../../../../data/seed/species.jsonl");

/// 默认连拍分组间隔（毫秒），与 `photo-ui` 连拍检测保持一致
pub const DEFAULT_BURST_GAP_MS: i64 = 2000;

/// 国家野生动物保护等级
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProtectionLevel {
    /// 国家一级重点保护野生动物
    Class1,
    /// 国家二级重点保护野生动物
    Class2,
    /// 国家「三有」保护陆生野生动物（有重要生态、科学、社会价值）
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

    /// 网格缩略图紧凑徽标文案
    pub fn short_badge(self) -> &'static str {
        match self {
            Self::Class1 => "一级",
            Self::Class2 => "二级",
            Self::SanYou => "三有",
        }
    }

    /// 详情面板 / 预览 HUD 完整保护等级名称
    pub fn full_label(self) -> &'static str {
        match self {
            Self::Class1 => "国家一级重点保护",
            Self::Class2 => "国家二级重点保护",
            Self::SanYou => "国家三有保护",
        }
    }

    /// 是否属于国家重点保护野生动物（一级/二级：智能初筛豁免与高优提示）
    pub fn is_national_key(self) -> bool {
        matches!(self, Self::Class1 | Self::Class2)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.contains("一级") || s.eq_ignore_ascii_case("I") || s.eq_ignore_ascii_case("class1") {
            Some(Self::Class1)
        } else if s.contains("二级")
            || s.eq_ignore_ascii_case("II")
            || s.eq_ignore_ascii_case("class2")
        {
            Some(Self::Class2)
        } else if s.contains("三有")
            || s.eq_ignore_ascii_case("III")
            || s.eq_ignore_ascii_case("sanyou")
            || s.eq_ignore_ascii_case("three_has")
        {
            Some(Self::SanYou)
        } else {
            None
        }
    }
}

/// IUCN 红色名录受威胁等级（按受威胁程度升序排列：EX < EW < CR < EN < VU < NT < LC < DD）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IucnCategory {
    Ex,
    Ew,
    Cr,
    En,
    Vu,
    Nt,
    Lc,
    Dd,
}

impl IucnCategory {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "EX" => Some(Self::Ex),
            "EW" => Some(Self::Ew),
            "CR" => Some(Self::Cr),
            "EN" => Some(Self::En),
            "VU" => Some(Self::Vu),
            "NT" => Some(Self::Nt),
            "LC" => Some(Self::Lc),
            "DD" => Some(Self::Dd),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Ex => "EX",
            Self::Ew => "EW",
            Self::Cr => "CR",
            Self::En => "EN",
            Self::Vu => "VU",
            Self::Nt => "NT",
            Self::Lc => "LC",
            Self::Dd => "DD",
        }
    }

    pub fn zh_label(self) -> &'static str {
        match self {
            Self::Ex => "灭绝 (EX)",
            Self::Ew => "野外灭绝 (EW)",
            Self::Cr => "极危 (CR)",
            Self::En => "濒危 (EN)",
            Self::Vu => "易危 (VU)",
            Self::Nt => "近危 (NT)",
            Self::Lc => "无危 (LC)",
            Self::Dd => "数据缺乏 (DD)",
        }
    }

    /// 是否属于 IUCN 受威胁（Threatened）或已灭绝等级（CR / EN / VU / EW / EX）
    pub fn is_threatened(self) -> bool {
        matches!(self, Self::Ex | Self::Ew | Self::Cr | Self::En | Self::Vu)
    }
}

/// 单个物种的综合保护信息（国家保护等级 + IUCN 等级）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeciesProtectionDetail {
    pub cn_level: Option<ProtectionLevel>,
    pub iucn: Option<IucnCategory>,
}

impl SpeciesProtectionDetail {
    pub fn is_empty(&self) -> bool {
        self.cn_level.is_none() && self.iucn.is_none()
    }
}

/// 单张照片评估出的最高保护等级与命中物种摘要
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureProtectionInfo {
    pub cn_level: Option<ProtectionLevel>,
    pub iucn: Option<IucnCategory>,
    pub species_name: String,
    pub latin_name: Option<String>,
}

impl CaptureProtectionInfo {
    /// 是否属于「保护物种」筛选/高亮范围（国家一级/二级/三有，或 IUCN 受威胁等级 CR/EN/VU）
    pub fn is_protected(&self) -> bool {
        self.cn_level.is_some() || self.iucn.is_some_and(|c| c.is_threatened())
    }

    /// 是否属于国家重点保护野生动物（国家一级/二级）
    pub fn is_national_key(&self) -> bool {
        self.cn_level.is_some_and(ProtectionLevel::is_national_key)
    }

    /// 网格缩略图紧凑徽标（国家保护优先：`一级` / `二级` / `三有`，无国保但 IUCN 受威胁时返回 `CR` / `EN` / `VU`）
    pub fn grid_badge(&self) -> Option<&'static str> {
        self.cn_level.map(ProtectionLevel::short_badge).or_else(|| {
            self.iucn
                .filter(|c| c.is_threatened())
                .map(IucnCategory::code)
        })
    }

    /// 完整中文保护级别描述（零中点 `·`，空格分隔）
    pub fn full_label(&self) -> String {
        match (self.cn_level, self.iucn) {
            (Some(cn), Some(iucn)) => format!("{}  IUCN {}", cn.full_label(), iucn.zh_label()),
            (Some(cn), None) => cn.full_label().to_string(),
            (None, Some(iucn)) => format!("IUCN {}", iucn.zh_label()),
            (None, None) => String::new(),
        }
    }

    /// 紧凑单行标签（供水印卡片与预览 HUD 使用，零中点 `·`）
    pub fn compact_label(&self) -> Option<String> {
        match (self.cn_level, self.iucn) {
            (Some(cn), Some(iucn)) if iucn.is_threatened() => {
                Some(format!("{} {}", cn.label(), iucn.code()))
            }
            (Some(cn), _) => Some(cn.label().to_string()),
            (None, Some(iucn)) if iucn.is_threatened() => Some(format!("IUCN {}", iucn.code())),
            _ => None,
        }
    }
}

/// 国家重点保护与 IUCN 濒危物种查询索引（按拉丁学名 + 简/繁体中文名 O(1) 查询）
pub struct ProtectionIndex {
    by_latin_lower: HashMap<String, ProtectionLevel>,
    by_cn: HashMap<String, ProtectionLevel>,
    iucn_by_latin_lower: HashMap<String, IucnCategory>,
    iucn_by_cn: HashMap<String, IucnCategory>,
    latin_by_cn: HashMap<String, String>,
    cn_by_latin_lower: HashMap<String, String>,
}

impl ProtectionIndex {
    /// 全局单例（编译期内嵌 `data/cn-protection.jsonl` 并与 `data/seed/species.jsonl` 交叉对齐简体名与 IUCN）
    pub fn global() -> &'static Self {
        static INDEX: OnceLock<ProtectionIndex> = OnceLock::new();
        INDEX.get_or_init(|| Self::from_jsonl_with_seed(CN_PROTECTION_JSONL, SPECIES_SEED_JSONL))
    }

    /// 从 `cn-protection.jsonl` 文本构造索引（便于单测与外部覆盖文件加载）
    pub fn from_jsonl_str(protection_jsonl: &str) -> Self {
        Self::from_jsonl_with_seed(protection_jsonl, "")
    }

    /// 从自定义保护名录与物种名录 JSONL 构造索引（便于单测 IUCN + 三有 + 简繁对齐）
    pub fn from_jsonl_with_seed_str(protection_jsonl: &str, seed_jsonl: &str) -> Self {
        Self::from_jsonl_with_seed(protection_jsonl, seed_jsonl)
    }

    /// 从磁盘 JSONL 文件加载保护名录（若文件不存在或解析失败返回 IO 错误）
    pub fn load_from_path(path: &std::path::Path) -> std::io::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        Ok(Self::from_jsonl_with_seed(&content, SPECIES_SEED_JSONL))
    }

    fn from_jsonl_with_seed(protection_jsonl: &str, seed_jsonl: &str) -> Self {
        #[derive(Deserialize)]
        struct ProtRow {
            #[serde(default)]
            scientific_name: String,
            #[serde(default)]
            cn_name: String,
            #[serde(default)]
            cn_protection: String,
            #[serde(default)]
            iucn: String,
        }
        #[derive(Deserialize)]
        struct SeedRow {
            #[serde(default)]
            scientific_name: String,
            #[serde(default)]
            zh_name: String,
            #[serde(default)]
            iucn: String,
        }

        let mut by_latin_lower: HashMap<String, ProtectionLevel> = HashMap::new();
        let mut by_cn: HashMap<String, ProtectionLevel> = HashMap::new();
        let mut iucn_by_latin_lower: HashMap<String, IucnCategory> = HashMap::new();
        let mut iucn_by_cn: HashMap<String, IucnCategory> = HashMap::new();
        let mut latin_by_cn: HashMap<String, String> = HashMap::new();
        let mut cn_by_latin_lower: HashMap<String, String> = HashMap::new();

        for line in protection_jsonl.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<ProtRow>(trimmed) else {
                continue;
            };
            let latin_orig = row.scientific_name.trim();
            let latin = latin_orig.to_ascii_lowercase();
            let cn = row.cn_name.trim();
            if !latin.is_empty() && !cn.is_empty() {
                latin_by_cn
                    .entry(cn.to_string())
                    .or_insert_with(|| latin_orig.to_string());
                cn_by_latin_lower
                    .entry(latin.clone())
                    .or_insert_with(|| cn.to_string());
            }
            if let Some(level) = ProtectionLevel::parse(&row.cn_protection) {
                if !latin.is_empty() {
                    by_latin_lower
                        .entry(latin.clone())
                        .and_modify(|cur| *cur = (*cur).min(level))
                        .or_insert(level);
                }
                if !cn.is_empty() {
                    by_cn
                        .entry(cn.to_string())
                        .and_modify(|cur| *cur = (*cur).min(level))
                        .or_insert(level);
                }
            }
            if let Some(cat) = IucnCategory::parse(&row.iucn) {
                if !latin.is_empty() {
                    iucn_by_latin_lower
                        .entry(latin)
                        .and_modify(|cur| *cur = (*cur).min(cat))
                        .or_insert(cat);
                }
                if !cn.is_empty() {
                    iucn_by_cn
                        .entry(cn.to_string())
                        .and_modify(|cur| *cur = (*cur).min(cat))
                        .or_insert(cat);
                }
            }
        }

        // 用 species.jsonl 补齐简体中文名与 IUCN 等级（cn-protection.jsonl 部分条目为繁体如「丹頂鶴」「鴛鴦」）
        for line in seed_jsonl.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<SeedRow>(trimmed) else {
                continue;
            };
            let latin_orig = row.scientific_name.trim();
            let latin = latin_orig.to_ascii_lowercase();
            let zh = row.zh_name.trim();
            if !latin.is_empty() && !zh.is_empty() {
                // 简体中文名优先覆盖繁体名作为规范中文名
                cn_by_latin_lower.insert(latin.clone(), zh.to_string());
                latin_by_cn
                    .entry(zh.to_string())
                    .or_insert_with(|| latin_orig.to_string());
            }
            if !latin.is_empty()
                && !zh.is_empty()
                && let Some(&level) = by_latin_lower.get(&latin)
            {
                by_cn
                    .entry(zh.to_string())
                    .and_modify(|cur| *cur = (*cur).min(level))
                    .or_insert(level);
            }
            if let Some(cat) = IucnCategory::parse(&row.iucn) {
                if !latin.is_empty() {
                    iucn_by_latin_lower
                        .entry(latin.clone())
                        .and_modify(|cur| *cur = (*cur).min(cat))
                        .or_insert(cat);
                }
                if !zh.is_empty() {
                    iucn_by_cn
                        .entry(zh.to_string())
                        .and_modify(|cur| *cur = (*cur).min(cat))
                        .or_insert(cat);
                }
            }
        }

        // 将 cn-protection.jsonl 中的繁体中文名也映射回 species.jsonl 的 IUCN 等级
        for (cn, latin_orig) in &latin_by_cn {
            let latin_lower = latin_orig.to_ascii_lowercase();
            if let Some(&cat) = iucn_by_latin_lower.get(&latin_lower) {
                iucn_by_cn
                    .entry(cn.clone())
                    .and_modify(|cur| *cur = (*cur).min(cat))
                    .or_insert(cat);
            }
        }

        Self {
            by_latin_lower,
            by_cn,
            iucn_by_latin_lower,
            iucn_by_cn,
            latin_by_cn,
            cn_by_latin_lower,
        }
    }

    /// 按展示名 + 可选学名查询最高国家保护等级
    pub fn lookup(
        &self,
        display_name: Option<&str>,
        latin_name: Option<&str>,
    ) -> Option<ProtectionLevel> {
        if let Some(latin) = latin_name.map(str::trim).filter(|s| !s.is_empty())
            && let Some(&level) = self.by_latin_lower.get(&latin.to_ascii_lowercase())
        {
            return Some(level);
        }
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<未识别>")?;
        self.by_cn
            .get(name)
            .or_else(|| self.by_latin_lower.get(&name.to_ascii_lowercase()))
            .copied()
    }

    /// 按展示名 + 可选学名查询 IUCN 濒危等级
    pub fn lookup_iucn(
        &self,
        display_name: Option<&str>,
        latin_name: Option<&str>,
    ) -> Option<IucnCategory> {
        if let Some(latin) = latin_name.map(str::trim).filter(|s| !s.is_empty())
            && let Some(&cat) = self.iucn_by_latin_lower.get(&latin.to_ascii_lowercase())
        {
            return Some(cat);
        }
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<未识别>")?;
        self.iucn_by_cn
            .get(name)
            .or_else(|| self.iucn_by_latin_lower.get(&name.to_ascii_lowercase()))
            .copied()
    }

    /// 按展示名 + 可选学名查询综合保护详情（国家保护等级 + IUCN 等级）
    pub fn lookup_detail(
        &self,
        display_name: Option<&str>,
        latin_name: Option<&str>,
    ) -> SpeciesProtectionDetail {
        SpeciesProtectionDetail {
            cn_level: self.lookup(display_name, latin_name),
            iucn: self.lookup_iucn(display_name, latin_name),
        }
    }

    /// 根据中文名反查拉丁学名（供 Lifer 跨中/拉丁名对齐及出图卡片补全拉丁名）
    pub fn latin_for_cn(&self, cn_name: &str) -> Option<&str> {
        self.latin_by_cn.get(cn_name.trim()).map(String::as_str)
    }

    /// 根据拉丁学名反查规范简体中文名
    pub fn cn_for_latin(&self, latin_name: &str) -> Option<&str> {
        self.cn_by_latin_lower
            .get(&latin_name.trim().to_ascii_lowercase())
            .map(String::as_str)
    }

    /// 计算物种规范匹配键：使简体中文、繁体中文与拉丁学名归并到同一物种键（用于 Lifer 生涯去重）。
    pub fn canonical_species_key(
        &self,
        display_name: Option<&str>,
        latin_name: Option<&str>,
    ) -> Option<String> {
        if let Some(latin) = latin_name.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(latin.to_ascii_lowercase());
        }
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "<未识别>")?;
        if let Some(latin) = self.latin_by_cn.get(name) {
            return Some(latin.to_ascii_lowercase());
        }
        Some(name.to_ascii_lowercase())
    }

    /// 查询单张照片的最高国家保护等级（多主体时取最高等级：国家一级优先于二级）及命中的物种名
    pub fn lookup_capture(&self, meta: &CaptureMeta) -> Option<(ProtectionLevel, String)> {
        let mut best: Option<(ProtectionLevel, String)> = None;
        let mut consider = |level: Option<ProtectionLevel>, label: String| {
            let Some(lv) = level else { return };
            let replace = match &best {
                None => true,
                Some((cur, _)) => lv < *cur, // Class1 < Class2 < SanYou
            };
            if replace {
                best = Some((lv, label));
            }
        };

        for subj in &meta.subjects {
            let latin = (!subj.latin_name.trim().is_empty()).then_some(subj.latin_name.as_str());
            let disp = (!subj.display_name.trim().is_empty()).then_some(subj.display_name.as_str());
            let label = disp.or(latin).unwrap_or("保护物种").to_string();
            consider(self.lookup(disp, latin), label);
        }
        if let Some(taxon) = meta.taxon_name.as_deref() {
            consider(self.lookup(Some(taxon), None), taxon.to_string());
        }
        best
    }

    /// 查询单张照片的综合保护信息（国家保护等级优先，辅以 IUCN 等级；多主体取最高保护优先级）。
    pub fn lookup_capture_detail(&self, meta: &CaptureMeta) -> Option<CaptureProtectionInfo> {
        let mut best: Option<CaptureProtectionInfo> = None;

        let rank_of = |info: &CaptureProtectionInfo| -> (u8, u8) {
            let cn_rank = match info.cn_level {
                Some(ProtectionLevel::Class1) => 0,
                Some(ProtectionLevel::Class2) => 1,
                Some(ProtectionLevel::SanYou) => 2,
                None => 9,
            };
            let iucn_rank = match info.iucn {
                Some(IucnCategory::Ex) => 0,
                Some(IucnCategory::Ew) => 1,
                Some(IucnCategory::Cr) => 2,
                Some(IucnCategory::En) => 3,
                Some(IucnCategory::Vu) => 4,
                Some(IucnCategory::Nt) => 5,
                Some(IucnCategory::Lc) => 6,
                Some(IucnCategory::Dd) => 7,
                None => 9,
            };
            (cn_rank, iucn_rank)
        };

        let mut consider = |disp: Option<&str>, latin: Option<&str>| {
            let detail = self.lookup_detail(disp, latin);
            if detail.is_empty() {
                return;
            }
            let species_name = disp
                .filter(|s| !s.is_empty() && *s != "<未识别>")
                .or(latin.filter(|s| !s.is_empty()))
                .unwrap_or("保护物种")
                .to_string();
            let resolved_latin = latin
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| disp.and_then(|d| self.latin_for_cn(d).map(str::to_string)));
            let cand = CaptureProtectionInfo {
                cn_level: detail.cn_level,
                iucn: detail.iucn,
                species_name,
                latin_name: resolved_latin,
            };
            let replace = match &best {
                None => true,
                Some(cur) => rank_of(&cand) < rank_of(cur),
            };
            if replace {
                best = Some(cand);
            }
        };

        for subj in &meta.subjects {
            let latin = (!subj.latin_name.trim().is_empty()).then_some(subj.latin_name.as_str());
            let disp = (!subj.display_name.trim().is_empty()).then_some(subj.display_name.as_str());
            consider(disp, latin);
        }
        if let Some(taxon) = meta.taxon_name.as_deref() {
            consider(Some(taxon), None);
        }
        best
    }

    /// 索引中的学名条目总数（诊断/单测用）
    pub fn species_count(&self) -> usize {
        self.by_latin_lower.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_protection_index_loads_cn_protection_jsonl_with_simplified_and_latin_names() {
        let idx = ProtectionIndex::global();
        assert!(idx.species_count() >= 300, "应加载全部国家重点保护名录");

        // 国家一级：金雕 / 丹顶鹤（含繁体源名与简体对齐名 + 学名）
        assert_eq!(
            idx.lookup(Some("金雕"), Some("Aquila chrysaetos")),
            Some(ProtectionLevel::Class1)
        );
        assert_eq!(
            idx.lookup(Some("丹顶鹤"), None),
            Some(ProtectionLevel::Class1)
        );
        assert_eq!(
            idx.lookup(Some("丹頂鶴"), None),
            Some(ProtectionLevel::Class1)
        );
        assert_eq!(
            idx.lookup(None, Some("Grus japonensis")),
            Some(ProtectionLevel::Class1)
        );

        // 国家二级：鸳鸯（简体名通过 species.jsonl 交叉补齐）
        assert_eq!(
            idx.lookup(Some("鸳鸯"), None),
            Some(ProtectionLevel::Class2)
        );
        assert_eq!(
            idx.lookup(None, Some("Aix galericulata")),
            Some(ProtectionLevel::Class2)
        );

        // 常见无保护鸟种：树麻雀
        assert_eq!(idx.lookup(Some("树麻雀"), Some("Passer montanus")), None);
    }
}
