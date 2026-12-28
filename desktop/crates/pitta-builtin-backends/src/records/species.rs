//! 内嵌鸟种名录索引、多维鸟名瞬搜与命名体系切换后端。
//!
//! 职责：
//! 1. 保留既有 `normalize` / `english_name` 归一化接口（供导入与导出模块复用）；
//! 2. 提供纯 Rust 多维瞬搜与结构化详情服务：支持中文名/别名、英文名、拉丁学名、
//!    拼音首字母、eBird 6 字母代码、4 字母标准缩写代码检索；
//! 3. 支持可切换的英文/显示名体系（`Default` / `AviList2025` / `ClementsEbird` /
//!    `BirdLife` / `ScientificOnly`），平滑兼容离线名录数据。
//!
//! 数据来自仓库 `data/seed/`、`data/cn-protection.jsonl` 与 `data/species-intro.jsonl`，编译期嵌入。

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

const SPECIES_SEED_JSONL: &str = include_str!("../../../../../data/seed/species.jsonl");
const SPECIES_ALIAS_JSONL: &str = include_str!("../../../../../data/seed/species_alias.jsonl");
const SPECIES_CHECKLIST_JSONL: &str =
    include_str!("../../../../../data/seed/species_checklist_names.jsonl");
const EBIRD_OVERRIDES_JSONL: &str =
    include_str!("../../../../../data/seed/ebird_species_overrides.jsonl");
const CN_PROTECTION_JSONL: &str = include_str!("../../../../../data/cn-protection.jsonl");
const SPECIES_INTRO_JSONL: &str = include_str!("../../../../../data/species-intro.jsonl");

/// 鸟名英文/显示命名体系。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxonomyScheme {
    /// 默认体系（中国鸟类分类与分布名录第四版中文名 + 骨干英/学名）
    #[default]
    #[serde(alias = "default")]
    Default,
    /// AviList 2025 统一全球鸟类名录
    #[serde(alias = "avilist2025", alias = "avilist")]
    AviList2025,
    /// Clements / eBird 命名体系
    #[serde(alias = "clements", alias = "ebird")]
    ClementsEbird,
    /// BirdLife / HBW 命名体系（离线名录中若无专用项则平滑回退至 AviList / 默认）
    #[serde(alias = "birdlife", alias = "hbw")]
    BirdLife,
    /// 仅拉丁学名显示模式
    #[serde(alias = "scientific", alias = "latin")]
    ScientificOnly,
}

impl TaxonomyScheme {
    /// 从前端/配置字符串宽容解析命名体系。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "avi_list2025" | "avilist2025" | "avilist" | "avi_list" => Self::AviList2025,
            "clements_ebird" | "clements" | "ebird" | "clements-ebird" => Self::ClementsEbird,
            "bird_life" | "birdlife" | "hbw" | "birdlife_hbw" => Self::BirdLife,
            "scientific_only" | "scientific" | "latin" | "latin_only" => Self::ScientificOnly,
            _ => Self::Default,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AviList2025 => "avi_list2025",
            Self::ClementsEbird => "clements_ebird",
            Self::BirdLife => "bird_life",
            Self::ScientificOnly => "scientific_only",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "默认（中文标准名）",
            Self::AviList2025 => "AviList 2025",
            Self::ClementsEbird => "Clements / eBird",
            Self::BirdLife => "BirdLife / HBW",
            Self::ScientificOnly => "仅拉丁学名",
        }
    }
}

/// 命名体系元信息（供前端切换下拉框展示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxonomySchemeInfo {
    pub id: &'static str,
    pub scheme: TaxonomyScheme,
    pub label: &'static str,
}

/// 匹配命中维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeciesMatchKind {
    ChineseExact,
    ChinesePrefix,
    ChineseContains,
    ChineseAlias,
    ScientificExact,
    ScientificPrefix,
    ScientificContains,
    EnglishExact,
    EnglishPrefix,
    EnglishContains,
    PinyinExact,
    PinyinPrefix,
    PinyinSubsequence,
    EbirdCodeExact,
    EbirdCodePrefix,
    Alpha4CodeExact,
}

/// 鸟种结构化详情（中/英/学名、拼音、代码、保护级别、目科、简介）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeciesDetail {
    /// 骨干标准拉丁学名（唯一键）
    pub scientific_name: String,
    /// 当前命名体系下展示的拉丁学名
    pub scheme_scientific_name: String,
    /// 中文标准名
    pub zh_name: String,
    /// 中文别名列表
    pub zh_aliases: Vec<String>,
    /// 当前命名体系下的英文名
    pub en_name: String,
    /// 当前命名体系下的首选显示名
    pub display_name: String,
    /// 中文名拼音首字母（小写，如 `ptcn`）
    pub pinyin_initials: String,
    /// eBird 6 字母物种代码（如 `comkin1`）
    pub ebird_code: Option<String>,
    /// 4 字母标准缩写代码（如 `COKI`）
    pub alpha4_code: Option<String>,
    /// 国家重点保护级别（`"国家一级"` / `"国家二级"`）
    pub cn_protection: Option<String>,
    /// IUCN 红色名录受威胁等级（如 `"LC"` / `"VU"` / `"EN"` / `"CR"`）
    pub iucn: Option<String>,
    /// 目（中文）
    pub order_zh: String,
    /// 目（拉丁）
    pub order_sci: String,
    /// 科（中文）
    pub family_zh: String,
    /// 科（拉丁）
    pub family_sci: String,
    /// 物种中文简介
    pub intro: Option<String>,
    /// Avibase ID（若有）
    pub avibase_id: Option<String>,
    /// 当前生效的命名体系
    pub scheme: TaxonomyScheme,
}

/// 瞬搜候选命中项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeciesSearchHit {
    pub detail: SpeciesDetail,
    pub match_kind: SpeciesMatchKind,
    /// 排序分值（越高越靠前）
    pub score: u32,
}

#[derive(Debug, Clone, Default)]
struct ChecklistName {
    sci: String,
    en: String,
}

#[derive(Debug, Clone)]
struct SpeciesEntry {
    cn: String,
    latin: String,
    latin_lower: String,
    en: String,
    en_lower: String,
    avibase_id: Option<String>,
    taxon_order: f64,
    order_zh: String,
    order_sci: String,
    family_zh: String,
    family_sci: String,
    iucn: Option<String>,
    cn_protection: Option<String>,
    intro: Option<String>,
    pinyin: String,
    zh_aliases: Vec<String>,
    alias_pinyins: Vec<String>,
    en_aliases_lower: Vec<String>,
    latin_aliases_lower: Vec<String>,
    ebird_codes: Vec<String>,
    primary_alpha4: Option<String>,
    secondary_alpha4: Vec<String>,
    avilist: Option<ChecklistName>,
    ebird: Option<ChecklistName>,
    birdlife: Option<ChecklistName>,
}

impl SpeciesEntry {
    fn scheme_names(&self, scheme: TaxonomyScheme) -> (&str, &str) {
        match scheme {
            TaxonomyScheme::Default | TaxonomyScheme::ScientificOnly => (&self.latin, &self.en),
            TaxonomyScheme::AviList2025 => {
                if let Some(ref c) = self.avilist {
                    let sci = if !c.sci.is_empty() {
                        &c.sci
                    } else {
                        &self.latin
                    };
                    let en = if !c.en.is_empty() { &c.en } else { &self.en };
                    (sci, en)
                } else {
                    (&self.latin, &self.en)
                }
            }
            TaxonomyScheme::ClementsEbird => {
                if let Some(ref c) = self.ebird {
                    let sci = if !c.sci.is_empty() {
                        &c.sci
                    } else {
                        &self.latin
                    };
                    let en = if !c.en.is_empty() { &c.en } else { &self.en };
                    (sci, en)
                } else {
                    (&self.latin, &self.en)
                }
            }
            TaxonomyScheme::BirdLife => {
                if let Some(ref c) = self.birdlife {
                    let sci = if !c.sci.is_empty() {
                        &c.sci
                    } else {
                        &self.latin
                    };
                    let en = if !c.en.is_empty() { &c.en } else { &self.en };
                    (sci, en)
                } else if let Some(ref c) = self.avilist {
                    let sci = if !c.sci.is_empty() {
                        &c.sci
                    } else {
                        &self.latin
                    };
                    let en = if !c.en.is_empty() { &c.en } else { &self.en };
                    (sci, en)
                } else {
                    (&self.latin, &self.en)
                }
            }
        }
    }

    fn display_name(&self, scheme: TaxonomyScheme) -> String {
        let (scheme_sci, scheme_en) = self.scheme_names(scheme);
        match scheme {
            TaxonomyScheme::Default => {
                if !self.cn.is_empty() {
                    self.cn.clone()
                } else if !scheme_en.is_empty() {
                    scheme_en.to_string()
                } else {
                    scheme_sci.to_string()
                }
            }
            TaxonomyScheme::AviList2025
            | TaxonomyScheme::ClementsEbird
            | TaxonomyScheme::BirdLife => {
                if !scheme_en.is_empty() {
                    scheme_en.to_string()
                } else if !self.cn.is_empty() {
                    self.cn.clone()
                } else {
                    scheme_sci.to_string()
                }
            }
            TaxonomyScheme::ScientificOnly => scheme_sci.to_string(),
        }
    }

    fn to_detail(&self, scheme: TaxonomyScheme) -> SpeciesDetail {
        let (scheme_sci, scheme_en) = self.scheme_names(scheme);
        let alpha4 = compute_alpha4_code(scheme_en).or_else(|| self.primary_alpha4.clone());
        SpeciesDetail {
            scientific_name: self.latin.clone(),
            scheme_scientific_name: scheme_sci.to_string(),
            zh_name: self.cn.clone(),
            zh_aliases: self.zh_aliases.clone(),
            en_name: scheme_en.to_string(),
            display_name: self.display_name(scheme),
            pinyin_initials: self.pinyin.clone(),
            ebird_code: self.ebird_codes.first().cloned(),
            alpha4_code: alpha4,
            cn_protection: self.cn_protection.clone(),
            iucn: self.iucn.clone(),
            order_zh: self.order_zh.clone(),
            order_sci: self.order_sci.clone(),
            family_zh: self.family_zh.clone(),
            family_sci: self.family_sci.clone(),
            intro: self.intro.clone(),
            avibase_id: self.avibase_id.clone(),
            scheme,
        }
    }
}

pub struct SpeciesIndex {
    entries: Vec<SpeciesEntry>,
    by_latin_lower: HashMap<String, usize>,
    by_cn: HashMap<String, usize>,
    by_en_lower: HashMap<String, usize>,
    by_ebird_code: HashMap<String, usize>,
    by_alpha4_lower: HashMap<String, Vec<usize>>,
    protected_latin_raw: HashSet<String>,
    protected_cn_raw: HashSet<String>,
}

pub fn index() -> &'static SpeciesIndex {
    static INDEX: OnceLock<SpeciesIndex> = OnceLock::new();
    INDEX.get_or_init(build_index)
}

/// 顶层公开 API：多维鸟名瞬搜（支持中文/英文/拉丁学名/拼音首字母/eBird 6 字母码/4 字母码）。
pub fn search_species(query: &str, scheme: TaxonomyScheme, limit: usize) -> Vec<SpeciesSearchHit> {
    index().search(query, scheme, limit)
}

/// 顶层公开 API：空查询默认鸟种列表（按分类学顺序返回前 `limit` 条鸟种）。
pub fn default_species(scheme: TaxonomyScheme, limit: usize) -> Vec<SpeciesSearchHit> {
    index().default_entries(scheme, limit)
}

/// 顶层公开 API：按学名、中文名/别名、英文名、eBird 码或 4 字母码获取结构化鸟种详情。
pub fn get_species_detail(key: &str, scheme: TaxonomyScheme) -> Option<SpeciesDetail> {
    index().detail(key, scheme)
}

/// 顶层公开 API：获取物种的分类学名录序号（用于仿照观鸟记录中心按分类顺序排序）。
pub fn lookup_taxon_order(key: &str) -> Option<f64> {
    index().taxon_order(key)
}

/// 顶层公开 API：按指定命名体系解析物种首选显示名。
pub fn resolve_display_name(scientific_or_zh: &str, scheme: TaxonomyScheme) -> Option<String> {
    index().resolve_display_name(scientific_or_zh, scheme)
}

/// 顶层公开 API：列出全部支持的命名体系元信息。
pub fn list_taxonomy_schemes() -> Vec<TaxonomySchemeInfo> {
    [
        TaxonomyScheme::Default,
        TaxonomyScheme::AviList2025,
        TaxonomyScheme::ClementsEbird,
        TaxonomyScheme::BirdLife,
        TaxonomyScheme::ScientificOnly,
    ]
    .into_iter()
    .map(|scheme| TaxonomySchemeInfo {
        id: scheme.as_str(),
        scheme,
        label: scheme.label(),
    })
    .collect()
}

/// 顶层公开 API：返回离线名录收录物种总数。
pub fn species_count() -> usize {
    index().len()
}

/// 判断国家重点保护级别字符串是否属于国家一级或国家二级重点保护。
pub fn is_protected_cn_level(level: &str) -> bool {
    let t = level.trim();
    t.contains("一级") || t.contains("二级")
}

/// 判断 IUCN 红色名录等级是否属于受威胁/灭绝等级（`CR`/`EN`/`VU`/`EW`/`EX`）。
pub fn is_threatened_iucn(iucn: &str) -> bool {
    matches!(
        iucn.trim().to_ascii_uppercase().as_str(),
        "CR" | "EN" | "VU" | "EW" | "EX"
    )
}

/// 判断物种是否为需位置脱敏的敏感鸟种（命中「国家一级 / 国家二级重点保护」或 IUCN `CR`/`EN`/`VU`/`EW`/`EX`）。
pub fn is_sensitive_species(
    zh_name: &str,
    sci_name: &str,
    explicit_cn_protection: Option<&str>,
) -> bool {
    index().is_sensitive(zh_name, sci_name, "", explicit_cn_protection)
}

fn push_unique(vec: &mut Vec<String>, value: String) {
    if !value.is_empty() && !vec.iter().any(|existing| existing == &value) {
        vec.push(value);
    }
}

/// 按鸟类学 4 字母 Alpha Code 规则生成英文名 4 字母缩写（全大写，如 `Common Kingfisher` -> `COKI`）。
pub fn compute_alpha4_code(en_name: &str) -> Option<String> {
    let words: Vec<String> = en_name
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase())
        .collect();
    if words.is_empty() {
        return None;
    }
    let mut code = String::with_capacity(4);
    match words.len() {
        1 => {
            code.extend(words[0].chars().take(4));
        }
        2 => {
            code.extend(words[0].chars().take(2));
            code.extend(words[1].chars().take(2));
        }
        3 => {
            code.extend(words[0].chars().take(1));
            code.extend(words[1].chars().take(1));
            code.extend(words[2].chars().take(2));
        }
        _ => {
            for w in words.iter().take(4) {
                code.extend(w.chars().take(1));
            }
        }
    }
    if code.len() == 4 { Some(code) } else { None }
}

/// 生成拉丁双名法 2+2 四字母简码（如 `Alcedo atthis` -> `ALAT`）。
fn compute_latin_alpha4(latin: &str) -> Option<String> {
    let mut parts = latin
        .split_whitespace()
        .map(|p| {
            p.chars()
                .filter(|c| c.is_ascii_alphabetic())
                .collect::<String>()
        })
        .filter(|p| !p.is_empty());
    let genus = parts.next()?;
    let species = parts.next()?;
    let mut code = String::with_capacity(4);
    code.extend(genus.chars().take(2).map(|c| c.to_ascii_uppercase()));
    code.extend(species.chars().take(2).map(|c| c.to_ascii_uppercase()));
    if code.len() == 4 { Some(code) } else { None }
}

fn build_index() -> SpeciesIndex {
    #[derive(Deserialize)]
    struct SeedRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        avibase_id: Option<String>,
        #[serde(default)]
        zh_name: String,
        #[serde(default)]
        en_name: String,
        #[serde(default)]
        taxon_order: Option<f64>,
        #[serde(default)]
        order_zh: String,
        #[serde(default)]
        order_sci: String,
        #[serde(default)]
        family_zh: String,
        #[serde(default)]
        family_sci: String,
        #[serde(default)]
        iucn: Option<String>,
    }
    #[derive(Deserialize)]
    struct AliasRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        key_type: String,
        #[serde(default)]
        key_value: String,
    }
    #[derive(Deserialize)]
    struct ChecklistNameRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        checklist: String,
        #[serde(default)]
        sci_name: String,
        #[serde(default)]
        en_name: String,
    }
    #[derive(Deserialize)]
    struct ProtectionRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        cn_name: String,
        #[serde(default)]
        cn_protection: String,
    }
    #[derive(Deserialize)]
    struct IntroRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        intro: String,
    }

    let mut entries: Vec<SpeciesEntry> = Vec::new();
    let mut by_latin_lower: HashMap<String, usize> = HashMap::new();
    let mut by_cn: HashMap<String, usize> = HashMap::new();
    let mut by_en_lower: HashMap<String, usize> = HashMap::new();
    let mut by_ebird_code: HashMap<String, usize> = HashMap::new();
    let mut by_alpha4_lower: HashMap<String, Vec<usize>> = HashMap::new();

    for line in SPECIES_SEED_JSONL.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<SeedRow>(line) else {
            continue;
        };
        let latin = row.scientific_name.trim().to_string();
        let cn = row.zh_name.trim().to_string();
        let en = row.en_name.trim().to_string();
        if latin.is_empty() && cn.is_empty() {
            continue;
        }
        let latin_lower = latin.to_ascii_lowercase();
        let en_lower = en.to_ascii_lowercase();
        let pinyin = pinyin_initials(&cn);
        let primary_alpha4 = compute_alpha4_code(&en);
        let mut secondary_alpha4 = Vec::new();
        if let Some(lat4) = compute_latin_alpha4(&latin)
            && primary_alpha4.as_deref() != Some(lat4.as_str())
        {
            secondary_alpha4.push(lat4);
        }
        let idx = entries.len();
        entries.push(SpeciesEntry {
            cn: cn.clone(),
            latin: latin.clone(),
            latin_lower: latin_lower.clone(),
            en: en.clone(),
            en_lower: en_lower.clone(),
            avibase_id: row
                .avibase_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            taxon_order: row.taxon_order.unwrap_or(f64::MAX),
            order_zh: row.order_zh.trim().to_string(),
            order_sci: row.order_sci.trim().to_string(),
            family_zh: row.family_zh.trim().to_string(),
            family_sci: row.family_sci.trim().to_string(),
            iucn: row
                .iucn
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            cn_protection: None,
            intro: None,
            pinyin,
            zh_aliases: Vec::new(),
            alias_pinyins: Vec::new(),
            en_aliases_lower: Vec::new(),
            latin_aliases_lower: Vec::new(),
            ebird_codes: Vec::new(),
            primary_alpha4,
            secondary_alpha4,
            avilist: None,
            ebird: None,
            birdlife: None,
        });
        if !latin_lower.is_empty() {
            by_latin_lower.entry(latin_lower).or_insert(idx);
        }
        if !cn.is_empty() {
            by_cn.entry(cn).or_insert(idx);
        }
        if !en_lower.is_empty() {
            by_en_lower.entry(en_lower).or_insert(idx);
        }
    }

    for source_jsonl in [SPECIES_ALIAS_JSONL, EBIRD_OVERRIDES_JSONL] {
        for line in source_jsonl.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(alias) = serde_json::from_str::<AliasRow>(line) else {
                continue;
            };
            let sci = alias.scientific_name.trim().to_ascii_lowercase();
            let Some(&idx) = by_latin_lower.get(&sci) else {
                continue;
            };
            let val = alias.key_value.trim();
            if val.is_empty() {
                continue;
            }
            let entry = &mut entries[idx];
            match alias.key_type.as_str() {
                "zh_name" => {
                    by_cn.entry(val.to_string()).or_insert(idx);
                    if val != entry.cn {
                        push_unique(&mut entry.zh_aliases, val.to_string());
                        let py = pinyin_initials(val);
                        if py != entry.pinyin {
                            push_unique(&mut entry.alias_pinyins, py);
                        }
                    }
                }
                "en_name" => {
                    let lower = val.to_ascii_lowercase();
                    by_en_lower.entry(lower.clone()).or_insert(idx);
                    if lower != entry.en_lower {
                        push_unique(&mut entry.en_aliases_lower, lower);
                    }
                    if let Some(a4) = compute_alpha4_code(val)
                        && entry.primary_alpha4.as_deref() != Some(a4.as_str())
                    {
                        push_unique(&mut entry.secondary_alpha4, a4);
                    }
                }
                "latin" => {
                    let lower = val.to_ascii_lowercase();
                    by_latin_lower.entry(lower.clone()).or_insert(idx);
                    if lower != entry.latin_lower {
                        push_unique(&mut entry.latin_aliases_lower, lower);
                    }
                }
                "species_code" => {
                    let code_lower = val.to_ascii_lowercase();
                    by_ebird_code.entry(code_lower.clone()).or_insert(idx);
                    push_unique(&mut entry.ebird_codes, code_lower);
                }
                _ => {}
            }
        }
    }

    for line in SPECIES_CHECKLIST_JSONL.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<ChecklistNameRow>(line) else {
            continue;
        };
        let sci = row.scientific_name.trim().to_ascii_lowercase();
        let Some(&idx) = by_latin_lower.get(&sci) else {
            continue;
        };
        let row_sci = row.sci_name.trim().to_string();
        let row_en = row.en_name.trim().to_string();
        let entry = &mut entries[idx];
        if !row_sci.is_empty() {
            let lower = row_sci.to_ascii_lowercase();
            by_latin_lower.entry(lower.clone()).or_insert(idx);
            if lower != entry.latin_lower {
                push_unique(&mut entry.latin_aliases_lower, lower);
            }
        }
        if !row_en.is_empty() {
            let lower = row_en.to_ascii_lowercase();
            by_en_lower.entry(lower.clone()).or_insert(idx);
            if lower != entry.en_lower {
                push_unique(&mut entry.en_aliases_lower, lower);
            }
            if let Some(a4) = compute_alpha4_code(&row_en)
                && entry.primary_alpha4.as_deref() != Some(a4.as_str())
            {
                push_unique(&mut entry.secondary_alpha4, a4);
            }
        }
        let cname = ChecklistName {
            sci: row_sci,
            en: row_en,
        };
        match row.checklist.trim().to_ascii_lowercase().as_str() {
            "avilist" => entry.avilist = Some(cname),
            "ebird" | "clements" => entry.ebird = Some(cname),
            "birdlife" | "hbw" => entry.birdlife = Some(cname),
            _ => {}
        }
    }

    // 合并国家重点保护名录
    let mut protected_latin_raw: HashSet<String> = HashSet::new();
    let mut protected_cn_raw: HashSet<String> = HashSet::new();
    for line in CN_PROTECTION_JSONL.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<ProtectionRow>(line) else {
            continue;
        };
        let level = row.cn_protection.trim();
        if level.is_empty() {
            continue;
        }
        let sci_lower = row.scientific_name.trim().to_ascii_lowercase();
        let cn_trimmed = row.cn_name.trim();
        if is_protected_cn_level(level) {
            if !sci_lower.is_empty() {
                protected_latin_raw.insert(sci_lower.clone());
            }
            if !cn_trimmed.is_empty() {
                protected_cn_raw.insert(cn_trimmed.to_string());
            }
        }
        let hit = by_latin_lower
            .get(&sci_lower)
            .copied()
            .or_else(|| by_cn.get(cn_trimmed).copied());
        if let Some(idx) = hit {
            let current = entries[idx].cn_protection.as_deref();
            // 若同种出现多条保护级别，保留更高级别（国家一级优先于国家二级）
            if current.is_none() || (level.contains("一级") && current != Some("国家一级")) {
                entries[idx].cn_protection = Some(level.to_string());
            }
        }
    }

    // 合并物种中文简介
    for line in SPECIES_INTRO_JSONL.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<IntroRow>(line) else {
            continue;
        };
        let intro = row.intro.trim();
        if intro.is_empty() {
            continue;
        }
        if let Some(&idx) = by_latin_lower.get(&row.scientific_name.trim().to_ascii_lowercase())
            && entries[idx].intro.is_none()
        {
            entries[idx].intro = Some(intro.to_string());
        }
    }

    // 建立 4 字母代码反查表
    for (idx, entry) in entries.iter().enumerate() {
        if let Some(ref a4) = entry.primary_alpha4 {
            by_alpha4_lower
                .entry(a4.to_ascii_lowercase())
                .or_default()
                .push(idx);
        }
        for a4 in &entry.secondary_alpha4 {
            let list = by_alpha4_lower.entry(a4.to_ascii_lowercase()).or_default();
            if !list.contains(&idx) {
                list.push(idx);
            }
        }
    }

    SpeciesIndex {
        entries,
        by_latin_lower,
        by_cn,
        by_en_lower,
        by_ebird_code,
        by_alpha4_lower,
        protected_latin_raw,
        protected_cn_raw,
    }
}

impl SpeciesIndex {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 查找物种分类学排序号（用于行程报告按分类学顺序排列鸟种卡片）。
    pub fn taxon_order(&self, sci: &str) -> Option<f64> {
        let idx = self.lookup_idx(sci)?;
        let order = self.entries[idx].taxon_order;
        if order.is_finite() && order < f64::MAX {
            Some(order)
        } else {
            None
        }
    }

    /// 按任意键（拉丁学名、中文名/别名、英文名、eBird 代码、4 字母代码）定位内部索引。
    fn lookup_idx(&self, raw_key: &str) -> Option<usize> {
        let key = raw_key.trim();
        if key.is_empty() {
            return None;
        }
        let lower = key.to_ascii_lowercase();
        if let Some(&idx) = self.by_latin_lower.get(&lower) {
            return Some(idx);
        }
        let cleaned_latin = clean_latin_name(key);
        if !cleaned_latin.is_empty() {
            let cleaned_lower = cleaned_latin.to_ascii_lowercase();
            if let Some(&idx) = self.by_latin_lower.get(&cleaned_lower) {
                return Some(idx);
            }
            if let Some(bi) = binomial_prefix(&cleaned_latin)
                && let Some(&idx) = self.by_latin_lower.get(&bi.to_ascii_lowercase())
            {
                return Some(idx);
            }
        }
        if let Some(&idx) = self.by_cn.get(key) {
            return Some(idx);
        }
        if let Some(&idx) = self.by_ebird_code.get(&lower) {
            return Some(idx);
        }
        if let Some(&idx) = self.by_en_lower.get(&lower) {
            return Some(idx);
        }
        let stripped = strip_parenthetical(key);
        if !stripped.is_empty()
            && let Some(&idx) = self.by_en_lower.get(&stripped.to_ascii_lowercase())
        {
            return Some(idx);
        }
        if lower.len() == 4
            && lower.bytes().all(|b| b.is_ascii_alphabetic())
            && let Some(list) = self.by_alpha4_lower.get(&lower)
        {
            return list.first().copied();
        }
        None
    }

    /// 查找结构化鸟种详情。
    pub fn detail(&self, key: &str, scheme: TaxonomyScheme) -> Option<SpeciesDetail> {
        let idx = self.lookup_idx(key)?;
        Some(self.entries[idx].to_detail(scheme))
    }

    /// 判断物种是否属于敏感物种（国家一级/二级重点保护，或 IUCN 受威胁等级 CR/EN/VU/EW/EX）。
    pub fn is_sensitive(
        &self,
        raw_zh: &str,
        raw_sci: &str,
        raw_en: &str,
        explicit_cn_protection: Option<&str>,
    ) -> bool {
        if explicit_cn_protection.is_some_and(is_protected_cn_level) {
            return true;
        }
        for candidate in [raw_sci, raw_zh, raw_en] {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(idx) = self.lookup_idx(trimmed) {
                let entry = &self.entries[idx];
                if entry
                    .cn_protection
                    .as_deref()
                    .is_some_and(is_protected_cn_level)
                    || entry.iucn.as_deref().is_some_and(is_threatened_iucn)
                {
                    return true;
                }
            }
        }
        let cleaned_sci = clean_latin_name(raw_sci);
        if !cleaned_sci.is_empty() {
            let lower = cleaned_sci.to_ascii_lowercase();
            if self.protected_latin_raw.contains(&lower) {
                return true;
            }
            if let Some(bi) = binomial_prefix(&cleaned_sci)
                && self.protected_latin_raw.contains(&bi.to_ascii_lowercase())
            {
                return true;
            }
        }
        let zh_t = raw_zh.trim();
        if !zh_t.is_empty() && self.protected_cn_raw.contains(zh_t) {
            return true;
        }
        false
    }

    /// 按指定命名体系返回物种首选显示名。
    pub fn resolve_display_name(&self, key: &str, scheme: TaxonomyScheme) -> Option<String> {
        let idx = self.lookup_idx(key)?;
        Some(self.entries[idx].display_name(scheme))
    }

    /// 空查询默认鸟种列表：按分类学顺序返回前 `limit` 条含中文名的鸟种条目（供速查词典初始打开即展示）。
    pub fn default_entries(
        &self,
        scheme: TaxonomyScheme,
        limit: usize,
    ) -> Vec<SpeciesSearchHit> {
        if limit == 0 {
            return Vec::new();
        }
        let mut indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.cn.trim().is_empty())
            .map(|(i, _)| i)
            .collect();
        indices.sort_by(|&a, &b| {
            self.entries[a]
                .taxon_order
                .total_cmp(&self.entries[b].taxon_order)
                .then_with(|| self.entries[a].latin.cmp(&self.entries[b].latin))
        });
        indices
            .into_iter()
            .take(limit)
            .map(|idx| SpeciesSearchHit {
                detail: self.entries[idx].to_detail(scheme),
                match_kind: SpeciesMatchKind::ChinesePrefix,
                score: 0,
            })
            .collect()
    }

    /// 多维鸟名瞬搜：中文名/别名、英文名、拉丁学名、拼音首字母、eBird 6 字母代码、4 字母代码。
    pub fn search(
        &self,
        query: &str,
        scheme: TaxonomyScheme,
        limit: usize,
    ) -> Vec<SpeciesSearchHit> {
        let q = query.trim();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let q_lower = q.to_ascii_lowercase();
        let is_ascii_only = q.is_ascii();
        let is_ascii_alnum = is_ascii_only && q_lower.bytes().all(|b| b.is_ascii_alphanumeric());
        let is_ascii_alpha = is_ascii_only && q_lower.bytes().all(|b| b.is_ascii_alphabetic());

        let mut scored: Vec<(u32, SpeciesMatchKind, usize)> = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            if let Some((score, kind)) =
                score_entry(entry, q, &q_lower, is_ascii_alnum, is_ascii_alpha, scheme)
            {
                scored.push((score, kind, idx));
            }
        }

        scored.sort_by(|a, b| {
            Reverse(a.0)
                .cmp(&Reverse(b.0))
                .then_with(|| {
                    self.entries[a.2]
                        .taxon_order
                        .total_cmp(&self.entries[b.2].taxon_order)
                })
                .then_with(|| self.entries[a.2].latin.cmp(&self.entries[b.2].latin))
        });

        let mut seen = HashSet::with_capacity(limit.min(scored.len()));
        let mut out = Vec::with_capacity(limit.min(scored.len()));
        for (score, kind, idx) in scored {
            if seen.insert(idx) {
                out.push(SpeciesSearchHit {
                    detail: self.entries[idx].to_detail(scheme),
                    match_kind: kind,
                    score,
                });
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    /// 查找英文俗名：先按拉丁学名，再按中文名（兼容既有调用）。
    pub fn english_name(&self, zh: &str, sci: &str) -> String {
        let sci_t = sci.trim();
        if !sci_t.is_empty()
            && let Some(&idx) = self.by_latin_lower.get(&sci_t.to_ascii_lowercase())
        {
            let en = self.entries[idx].en.trim();
            if !en.is_empty() {
                return en.to_string();
            }
        }
        let zh_t = zh.trim();
        if !zh_t.is_empty()
            && let Some(&idx) = self.by_cn.get(zh_t)
        {
            let en = self.entries[idx].en.trim();
            if !en.is_empty() {
                return en.to_string();
            }
        }
        String::new()
    }

    /// 将原始 `(cn, latin, en)` 归一化为 `(species_cn, latin_name, en_name, matched)`。
    pub fn normalize(
        &self,
        raw_cn: &str,
        raw_latin: &str,
        raw_en: &str,
    ) -> (String, String, String, bool) {
        let cn_clean = raw_cn.trim();
        let latin_clean = clean_latin_name(raw_latin);
        let en_clean = clean_en_name(raw_en);

        let mut hit_idx: Option<usize> = None;
        if !latin_clean.is_empty() {
            hit_idx = self
                .by_latin_lower
                .get(&latin_clean.to_ascii_lowercase())
                .copied();
            if hit_idx.is_none()
                && let Some(bi) = binomial_prefix(&latin_clean)
            {
                hit_idx = self.by_latin_lower.get(&bi.to_ascii_lowercase()).copied();
            }
        }
        if hit_idx.is_none() && !cn_clean.is_empty() {
            hit_idx = self.by_cn.get(cn_clean).copied();
        }
        if hit_idx.is_none() && !en_clean.is_empty() {
            hit_idx = self
                .by_en_lower
                .get(&en_clean.to_ascii_lowercase())
                .copied();
            if hit_idx.is_none() {
                let stripped = strip_parenthetical(&en_clean);
                if !stripped.is_empty() {
                    hit_idx = self
                        .by_en_lower
                        .get(&stripped.to_ascii_lowercase())
                        .copied();
                }
            }
        }
        if let Some(idx) = hit_idx {
            let entry = &self.entries[idx];
            let display_cn = if !entry.cn.is_empty() {
                entry.cn.clone()
            } else if !cn_clean.is_empty() {
                cn_clean.to_string()
            } else {
                entry.latin.clone()
            };
            let final_en = if !entry.en.is_empty() {
                entry.en.clone()
            } else {
                en_clean
            };
            return (display_cn, entry.latin.clone(), final_en, true);
        }

        let display = if !cn_clean.is_empty() {
            cn_clean.to_string()
        } else if !latin_clean.is_empty() {
            latin_clean.clone()
        } else {
            en_clean.clone()
        };
        (display, latin_clean, en_clean, false)
    }
}

fn update_best(best: &mut Option<(u32, SpeciesMatchKind)>, score: u32, kind: SpeciesMatchKind) {
    if best.is_none_or(|(cur, _)| score > cur) {
        *best = Some((score, kind));
    }
}

fn score_entry(
    entry: &SpeciesEntry,
    q: &str,
    q_lower: &str,
    is_ascii_alnum: bool,
    is_ascii_alpha: bool,
    scheme: TaxonomyScheme,
) -> Option<(u32, SpeciesMatchKind)> {
    let mut best: Option<(u32, SpeciesMatchKind)> = None;

    // 1. 中文标准名 & 别名
    if !entry.cn.is_empty() {
        if entry.cn == q {
            update_best(&mut best, 1000, SpeciesMatchKind::ChineseExact);
        } else if entry.cn.starts_with(q) {
            update_best(&mut best, 890, SpeciesMatchKind::ChinesePrefix);
        } else if entry.cn.contains(q) {
            update_best(&mut best, 780, SpeciesMatchKind::ChineseContains);
        }
    }
    for alias in &entry.zh_aliases {
        if alias == q {
            update_best(&mut best, 950, SpeciesMatchKind::ChineseAlias);
        } else if alias.starts_with(q) {
            update_best(&mut best, 830, SpeciesMatchKind::ChineseAlias);
        } else if alias.contains(q) {
            update_best(&mut best, 740, SpeciesMatchKind::ChineseAlias);
        }
    }

    // 2. 拉丁学名（骨干 + 体系学名 + 同物异名）
    let (scheme_sci, scheme_en) = entry.scheme_names(scheme);
    let scheme_sci_lower = scheme_sci.to_ascii_lowercase();
    if entry.latin_lower == q_lower || scheme_sci_lower == q_lower {
        update_best(&mut best, 990, SpeciesMatchKind::ScientificExact);
    } else if entry.latin_lower.starts_with(q_lower) || scheme_sci_lower.starts_with(q_lower) {
        update_best(&mut best, 855, SpeciesMatchKind::ScientificPrefix);
    } else if entry.latin_lower.contains(q_lower) || scheme_sci_lower.contains(q_lower) {
        update_best(&mut best, 715, SpeciesMatchKind::ScientificContains);
    }
    for lat in &entry.latin_aliases_lower {
        if lat == q_lower {
            update_best(&mut best, 965, SpeciesMatchKind::ScientificExact);
        } else if lat.starts_with(q_lower) {
            update_best(&mut best, 835, SpeciesMatchKind::ScientificPrefix);
        } else if lat.contains(q_lower) {
            update_best(&mut best, 695, SpeciesMatchKind::ScientificContains);
        }
    }

    // 3. eBird 6 字母代码
    if is_ascii_alnum {
        for code in &entry.ebird_codes {
            if code == q_lower {
                update_best(&mut best, 980, SpeciesMatchKind::EbirdCodeExact);
            } else if q_lower.len() >= 2 && code.starts_with(q_lower) {
                update_best(&mut best, 865, SpeciesMatchKind::EbirdCodePrefix);
            }
        }
    }

    // 4. 英文名（当前体系优先，再覆盖默认名与所有名录别名）
    let scheme_en_lower = scheme_en.to_ascii_lowercase();
    if !scheme_en_lower.is_empty() {
        if scheme_en_lower == q_lower {
            update_best(&mut best, 975, SpeciesMatchKind::EnglishExact);
        } else if scheme_en_lower.starts_with(q_lower) {
            update_best(&mut best, 845, SpeciesMatchKind::EnglishPrefix);
        } else if scheme_en_lower.contains(q_lower) {
            update_best(&mut best, 730, SpeciesMatchKind::EnglishContains);
        }
    }
    if !entry.en_lower.is_empty() && entry.en_lower != scheme_en_lower {
        if entry.en_lower == q_lower {
            update_best(&mut best, 970, SpeciesMatchKind::EnglishExact);
        } else if entry.en_lower.starts_with(q_lower) {
            update_best(&mut best, 840, SpeciesMatchKind::EnglishPrefix);
        } else if entry.en_lower.contains(q_lower) {
            update_best(&mut best, 725, SpeciesMatchKind::EnglishContains);
        }
    }
    for en_alias in &entry.en_aliases_lower {
        if en_alias == q_lower {
            update_best(&mut best, 955, SpeciesMatchKind::EnglishExact);
        } else if en_alias.starts_with(q_lower) {
            update_best(&mut best, 825, SpeciesMatchKind::EnglishPrefix);
        } else if en_alias.contains(q_lower) {
            update_best(&mut best, 705, SpeciesMatchKind::EnglishContains);
        }
    }

    // 5. 4 字母标准缩写代码（英文 Alpha4 及拉丁 2+2 码）
    if is_ascii_alpha && q_lower.len() == 4 {
        let q_upper = q_lower.to_ascii_uppercase();
        if let Some(scheme_a4) = compute_alpha4_code(scheme_en)
            && scheme_a4 == q_upper
        {
            update_best(&mut best, 962, SpeciesMatchKind::Alpha4CodeExact);
        }
        if entry.primary_alpha4.as_deref() == Some(q_upper.as_str()) {
            update_best(&mut best, 960, SpeciesMatchKind::Alpha4CodeExact);
        } else if entry.secondary_alpha4.iter().any(|c| c == &q_upper) {
            update_best(&mut best, 930, SpeciesMatchKind::Alpha4CodeExact);
        }
    }

    // 6. 拼音首字母匹配（仅对纯 ASCII 字母查询启用）
    if is_ascii_alpha {
        if !entry.pinyin.is_empty() {
            if entry.pinyin == q_lower {
                update_best(&mut best, 940, SpeciesMatchKind::PinyinExact);
            } else if entry.pinyin.starts_with(q_lower) {
                update_best(&mut best, 820, SpeciesMatchKind::PinyinPrefix);
            } else if q_lower.len() >= 2 && is_subsequence(q_lower, &entry.pinyin) {
                update_best(&mut best, 620, SpeciesMatchKind::PinyinSubsequence);
            }
        }
        for py in &entry.alias_pinyins {
            if py == q_lower {
                update_best(&mut best, 910, SpeciesMatchKind::PinyinExact);
            } else if py.starts_with(q_lower) {
                update_best(&mut best, 790, SpeciesMatchKind::PinyinPrefix);
            } else if q_lower.len() >= 2 && is_subsequence(q_lower, py) {
                update_best(&mut best, 600, SpeciesMatchKind::PinyinSubsequence);
            }
        }
    }

    best
}

fn clean_latin_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let no_bracket = trimmed
        .split('[')
        .next()
        .unwrap_or(trimmed)
        .split('(')
        .next()
        .unwrap_or(trimmed)
        .trim();
    no_bracket.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn binomial_prefix(latin: &str) -> Option<&str> {
    let mut iter = latin.split_whitespace();
    let _g = iter.next()?;
    let _s = iter.next()?;
    iter.next()?;
    let second_end = latin
        .match_indices(char::is_whitespace)
        .nth(1)
        .map(|(i, _)| i)?;
    Some(latin[..second_end].trim())
}

fn clean_en_name(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_parenthetical(raw: &str) -> String {
    match raw.find('(') {
        Some(idx) => raw[..idx].trim().to_string(),
        None => raw.trim().to_string(),
    }
}

// ============================================================================
// 零依赖纯 Rust 汉字拼音首字母查表（与 photo-recognize/src/pinyin.rs 同源覆盖）
// ============================================================================

/// `U+4E00..=U+9FFF`（20,992 码位）单字节拼音首字母表，`b'.'` 表示未收录字。
const PINYIN_INITIAL_U4E00_U9FFF: &[u8] = concat!(
    "yd.q...wzssx.by..c.zq.s.qbycds....d.ly.s..gy.z..f.c.l...wdwz.lj.",
    "...n.j..my.zwzhfl.ppq.g.cy...jqyxx....s.........ml.r..........q.",
    "......l.yz.se.yk.yh.wj....yx.....wk.jhychm.xjtl...q.......r....y",
    "sr...jpc..jj.rc..l.czstzfx.....q...dly....y.m...y.z...jj...r.f.f",
    ".q........y..wjffx.....zyhh...swc...s.l...w....bg...b.l.s.s.s...",
    "...d..d......wdzzy.t.h...y.fz...n..y.....p..l..yb..j...........s",
    "....z...c..l.s.z.......d...g.y..x..l.jzcqk....wh.....q.........b",
    "...ce.....j....ql......sf....by..x.......l...jxf.j........a.....",
    ".............b....d.j...thy....j.c....j...n...............z.z.q.",
    ".......j.......p..........z.t........j................ot.......c",
    "k....f..l....b.....................d....c...c.....a........s....",
    "...............x..........l............s...........s.j.....p....",
    "..................r..............l.............................e",
    "wy.yxcz.xg.k.m...d..t.....d.d.....j..r..q..bgl..lg.gxbqjdz.yjs..",
    "j....n..gr..cz....m..m.r.x.jn...g...y.......d..fb.cj.kyl...d....",
    "j...q.z..l.dl..j.c.........l.n..jf..f......f.p.kh..d..x.tacj.h.z",
    "dd.r..fq..k......xh....llzgc.c..s...p...pl.b..g.d.....zsqsck.g..",
    ".djt......x..q..gj..t.p..............b.j.sj....f..g............j",
    "........p..................l.qbgjw.l....dznj.....ljl...........s",
    "...b...y.m.x......l.....k......m....q.....................s...gw",
    "y....bc.x.............hb.c...z..jk.x......f..............pqy...n",
    ".s.q...swhb...hx.bzz.dmn..b.b.b.zkl.l..w...w...myw.jql.jx......q",
    "..c.etl..l.yy........c..l.h....y..x...x.cj.................q...x",
    ".sc.....ycjysf...f..s.qsbx.p....d..kgjl...zjzbdkt.sy..yhst..dj..",
    ".y.cg...hjd.tmhltx.x.l.m...j.ltyf.....fbdf.htksq.z..wc..xc.wh.w.",
    "y.....d.c.g.....n....o..y..qw.....n.....z..........w.h..p..shm..",
    "j.....p....zh.jyf.z..gk..l..............z...y..k.z.k....x....y..",
    "ap..h.dwhz...xa..y.....h.......y.....go.sln..kx...z.......b.h...",
    ".y....sc.a......t...................h.......h.sw.c............t.",
    "...kz.s...a......................f..psl...p...n.........x...t...",
    "k.w.s..l.hh.............ch..xh.........x...........z...p...y....",
    ".....x...s.........s........s....w.s.........................s..",
    ".........j....g.........x..m.....................zc.z.s....x...h",
    "..............y.........................q.z.s.........g.........",
    "..............ht...................x...................r....j...",
    "..........n...............qs..h.y.t.d........y..kc..w.....g..gt.",
    "...p..y.q......................t...s....z....g..d.........c...j.",
    "z......j..f..tkhzk.....k..jt.bwfzp..k.t...p....p.......k........",
    "..cll......x......l........d......gy..k....d..k.................",
    "..ga.......m..c.....p..........yb........................pj.....",
    "..t...d..........q...d...........b..d.....k.....y....d..........",
    "............tc...s..t...t.....s............t....................",
    "...j.s............sm.....q....zx........md......................",
    ".b...................h..............r......sr.z.s..k..h..y......",
    "....c..b.....f.x.....xw...d.y..g.......d.ttf..yh.s..t..ykjd.....",
    "....y..qnf.f..kz.q..b.jt........d.s..a.............nn.n.jt...h..",
    "..r.w.zfm.r.......dj..y..m...........t..f.....n..........m.q....",
    "......m....s....jg.xw.....y.j........l..y...j..............y...z",
    ".w.wl..j................n...n..js....e...m.......y....q.........",
    "......p..w................h...............l.........y.s........x",
    "..................m.......m........................x............",
    ".js......j..x....................d.......n......................",
    "................................................................",
    "................z...ky.zcs..zx.m...jg.x..hl.....s....f....r..n..",
    ".n.t.z.ysa.sw..h.......zgzdwybs.cskxs.h...xg....z..hyxj..r...kbs",
    "..j.jymk....f...m.hy.........qmc.g...l..z...............cdsxd..s",
    ".f..s.j..wz....x.s..e.j.c.s..c......y..y.........j......syc.njwn",
    "jpc..j..qtjw..sp.x...z........s.tl...l.........t.s.......y.....y",
    ".sq.................c..g...d.............y...l.....y....a......k",
    ".........................z.......x....l.e.y..q..f..........j....",
    ".......c......q.....c.y..................b...z..................",
    "............q...................................................",
    "................................................................",
    ".............w...............cz..xc..gzqjg.w..c..jysb..x......j.",
    ".bsb.sf.s...x...z....pt.l.zbzd........dz.....xb.........c....m..",
    "..m..f......h........m............c...............gpn.b.x..hyy.g",
    "....z.qb..c....xl..kyd.d.mg.f.pf......dz.....t........sky.......",
    ".........ll........k..l...............................yt..j.....",
    "k.yqn.....b....s...g.y.fh..c...dz....mxh.......w.r.......dq.....",
    "..................gd.l.......y....x.t.y..cb.bp..zy.......y.cb...",
    "wz..jd..h.hl....x.t....dp........y........x...w........d.....h..",
    "...x.by.....jr.........zwm......z......y...k.....c...n.....x.h.f",
    "hts...........z...n.zpb.....ls..d....j.xy.g....q...........z....",
    "...s.......l.h..k.h..s............h.x...he.dtg.xq..k..e.....n..y",
    "....q....x...h......h..........wy..h..y.n...x..m..b.....j...d...",
    ".....q....jw.....h...t......x..wh.....djcc.b.cdgd..x..h..rx.....",
    ".c......yy.....y..........y....g....f..k.......................y",
    "........c...h.s..s...m............m....hk.......w......k........",
    "...........b..z.........................h.....................h.",
    "..d.....x.a.......l...................n.........................",
    "........g.w.xsrxcwj...h.z.q...............j...l....cd..h.......f",
    "sb.....s...s.cz..pbdr...t..k.......k..qz.k.synbcr..b..f..p..e.zc",
    "j...c....jb......ysz.tdkz.fp....klq.hb..p..pt....b...d...m..yc.m",
    "..f.zdcmnl..bpl.g.jtb.t.jz.zb..n..lj.ylnbz..ks.z.g.qs..k....pzsn",
    ".cg....z.a....k..t....w...zl.wtxnd.zjh..a.nc...z..........t..w..",
    "..w..tk..z..bhsnj....b........ls.jhd...p......j.......cj...n....",
    "x.d....dsd..z..tq.p...y.j.......l.tc.j.ktyc........l...zd.c.....",
    ".........r...z.mt.c...y..........w.c.....kj..j......y........l..",
    "cgl..j.........bc..cs.......s.g...........t.bd............x..c..",
    "....s.byb.t.........s...z..............c.m..............mm......",
    "..l..j.p.........cs..s........z.....c....l..qbc.z....n......h...",
    "..l..s.......cq...q...........s.......c.........................",
    "p.................z.....r..................j...z......s..g.g..fz",
    ".....g..x...d..m.j....a..j.l.bc...gs..d.....j...s.q.z..f........",
    ".......w...zb....b.....d.l..x..z.w..jc.f.z...d.sx........f...s..",
    ".p...l.....x...z.......q........w.j..rdjzz..xx...h....sk..w.....",
    "..a...k.....c.mh...yx..........xy....c.mz....z.s............z.x.",
    "...h.......js.....sx.y....w.........w.h.c.....pjx...q.j...z...l.",
    "..z....x.........s....na......................m.....b....x......",
    ".........................s...p..................y.qyg....c..m.zt",
    "z.......yy.p.f......s..l...w.c.q........m.wmbz.s.z..pd....j..x..",
    "s.zq..g..s....lxcc.s..z.....d..sgt...l..y....h.bj.............sb",
    ".j..g....w......x....z.l..m.gz....sz......qf...k......jj........",
    "....b..........bmgqrr.......g.z.n....c......j..k.z.lc..........s",
    "z....z.bz..d..ll.s.s..ql.........x........z............yhg..gz..",
    "..gt.wk.a...z...ts.hj..............d.qhgjz............t.........",
    ".l...mb............z...g..........s...mwl....s.tx..s............",
    "j........m.q.g....b..z..j.p.....t.............s..l...k....g.....",
    ".....y.....l.zz...j..........................t..y............c.c",
    "....................x.....c..ll.n......................kqy..l...",
    "..g...y.l...........lr.....zb...........z...........l..q........",
    "................h..........j...b.............q....h..........c.j",
    "..........f....................z.m........h......y..............",
    ".......q.................c.......x...............c..............",
    "t...x.......................................m...................",
    "................................................................",
    "................................qchx...o..........y.......q...k.",
    ".......x.q..g.....................zzcbwq..w..............d.sj...",
    "...y..d..xsc..........z.............................od.y.......d",
    ".h...y.....w.m.m..d.bbbp.b.m.....z.........h...t................",
    "...............s.m.mq.n....f...f..q...hya.....dlq...s...y.......",
    "tzq....h.h......x....s.h...x.rgjcw..t.....w.....t.j......x...qf.",
    ".qyw....sc.....q.........s.p...g.m..ollc..hm..j....h....fy.zzgzy",
    "....xq...qb.m........f.....f..n..pbq.n..z.l.....t..y.b.....xpz..",
    ".j.........y......s....x...l..d......j....h......ez........hwqp.",
    ".l...qjj..zc..j..h.n.....zj...........p..hl...f.....y..hj.......",
    "..t..n..xs..y.x......t.....t.l.l.w.hd.rjzsf....y..y..h..h.......",
    "d...z.x....lt....s....n.t........d..y......yc.h..s.c...h.y.t....",
    ".....q....y..z..j...y..s.....y..qd.zb....w...w.g....k...y.m.....",
    "...p.........t........h.x..z..................................ws",
    "...k.j...g......y...........l.....y.......x....s......r...n.....",
    ".c.....d...z.....h.zt.....g...z..m..lll.bt..........d...........",
    "..p...q........l...ly...........m..........m.....s.z..........y.",
    ".............w..........p...q.l.......l......tc.................",
    "....c...c.....p.............l....z.................a............",
    "j.................b.............................................",
    ".................p..............................................",
    "............g..............................h.m.dh....lz.j...z.zc",
    ".........lc...y...c.qk...z..................jtpj...b....zd..lc..",
    ".slt....l...............hl.z...y....k.fs.h.tjr.x.......w.p...f..",
    ".........yh..........h...bf...........j.........y.....r.........",
    "............h.j...............s.....m..z......z..............s..",
    "....x.....x....x....r....x.....s............a...................",
    "...r..........l......y...............z..........................",
    "......b...................................z.p....a...jfybd...s..",
    ".......pb...p............y.n...m.ml...mm.w........s..q...tx.....",
    "xl........d.................................q..f......z..y......",
    "..k.d...b....p..h.f....g.j....n.hj..........dxs.zy......l...l...",
    ".l............l......mc....mc.s..........xzmw.x.....h.........hy",
    "................z............................t......m.........h.",
    "....x..l.y.w..........j....m.............w.m...hx.l........b....",
    "..........s..z..f...............z............b..................",
    "...q.ll..l......s.................z................lqpp.....q...",
    ".........................nh...rs................g.....y.........",
    "...l............................................................",
    "............................g.....pbr.w.......w.......pc........",
    "....z...................g.s.t..s.....s..ys.f.b..tyjs.d.nd..h....",
    ".....c......j..w....p....l..x........lq...f.........c...j.......",
    "......j........s.y.....l.gj....n.y.ybj.....y..cf..p..c...z..tjj.",
    ".....b.zyjq.......y.zh..d..t..p...lz......h.....t...c....b......",
    ".c.............................w....l.s..dbt........z...q.......",
    "............a......................x....................g..d.bb.",
    "..z.d.jh...g.....a....w.......................p..z.............m",
    "..y..zp.y.y...azyjh.k.gdp..s...m..............md..m.z...x...p.d.",
    ".s.......m.k...................zm.......zx.....m......kj..t.y...",
    "zz.........................j.....s.d..m....jc............d......",
    "....mc........x...m..................p.q.zd.s......t.......z....",
    ".......................c...m......sy.z...j.j.da....s..j......xfk",
    ".ms.........qk....p.y.z...y............z........p...p..sz.....l.",
    "c....g............x..s.......x.............ly.q........j....p...",
    ".........d..las..b.....wd......d.......b........pj.tc.........n.",
    ".c...b....lc....p....k..................m..............l..h.....",
    ".j........................................................s.l.s.",
    ".q......q.............z......zss.....x..p....j.........dh.......",
    ".j..l..........f.........................................y.l.qh.",
    "xs.t..g..b.q.z...km.....m......z....c.qy.z.....jc.......j..y.h..",
    "x..........c.ss........b..z.....c..................w.......djj.g",
    "......m................s............................x.jq..k....c",
    ".t.qz........q...yz...jcj...cw.k.....k.........................l",
    "...........l..........s..z....jjz..j.t.......j.d.........z.....g",
    "......b....s.....x..b......d..........f.b...d.............j.l...",
    ".........d.j...fkzt.d.c....s...........................k.c....q.",
    "j............g......bj.s.........g.......l...j...x..............",
    "......zp...........l.....g.......c............l..l.....p........",
    ".......c...............................h.......................b",
    ".............j.....................................m.......l.z..",
    ".........f........l..p.cz......s....yz....f...l..l.j.....c....j.",
    "..........h..........gt..c..m..zk..............n...........x....",
    "..........w.....................s.s....j...z...l................",
    "..............................................x.................",
    "................................................................",
    "................................................................",
    "................................................................",
    ".f..............................................................",
    "..z.............................j.h.x.yj..jrw..c.sgn.zlfzwf..n.x",
    "...lzsxzz.b..syj.brj.r..hgxjljjt..jx.stj.jx..x.fc..swm.bc...zz.l",
    "z...jml..j....d....hdlb.y.f..f..c.......ys....s.....j...g.q.....",
    "................gw...h.l..f.......b......zz...z...s.............",
    "..........y.q.m.....g.....l...x..x..q....................g...y..",
    ".w...c......y.l.....x...q......dcf..............ha.........fy...",
    "yl.k.z......es..n....g.hyb................p........e..y.s..c.d.g",
    "..n.......llz.......l...p.j...............c.....................",
    "...sy.sz.r.lj.........x.z.dg.g..cgz.ff...jf...ak..y.......f...sz",
    "zx.w..d.....b.t.......p...p.s.b..h.........j...ky..g..j.x.a..n..",
    "..z...c..mj....zqn.n..b...j....................f.t......l.....p.",
    "......t...ly....ff..qw...............x........s.y........fxn..tt",
    "b.........b....g........b..tmx..........p..........s............",
    "t.by..y............................c......z..c.....zz......zj...",
    "y....jy.....ss....s.t.......s.wz..........h.b...jc...dbx.c......",
    ".......t................s......................lj.sy......y...a.",
    "..j........y.s....m......f..wz.......jl.....fb.x.h.f...z.q...y..",
    ".......w.....c.s.y.lt..m...k..bg.....rk....s...b.y.......p......",
    ".zmfqm...m....j........m...............jc..mc..f.....yc.rr......",
    "......j..c......j.h.l.....j......d.rh..y...y...y.......h...d....",
    "......p..l....s............................m.....ll....h.yy..m..",
    ".......g..j.j..h......c.....c...b........p.......lf.............",
    "....t.......mpw..............l......yy.xs........x..........el..",
    ".......................z...g.....p.d.......hz....c...k..........",
    "..d........j.............m..s.....................p.....z......h",
    "....x....r.......s....b......l.j............p...............l...",
    ".................m.m...z..w......c.........ns..........q..l.ab..",
    "........xjr..............h..............j...........y.........l.",
    "....b..w...................x..............x...ss................",
    ".........j.....zm..x.o..............t....f.................z....",
    ".................m......................................z.......",
    "..............hlnl........x...y............c.....s.......h...sx.",
    "sym.......w.b......y.c......y......gz.......x....z..............",
    "z.....qs.lgd..l.q...h....w.z..k.....g.........m.zj.......y....e.",
    "s.f.....wf...c....yt.t.wz.f.m....lm..x..............y......q....",
    ".......ygc....x....y...h........f..y..........f.....h.d......cr.",
    "..l.....y....r.................m........m..........t......l..z..",
    "s.....m....xc.....m......................................x....c.",
    "..........l..........r............c.............................",
    "x....x......xy......x..j.y.......h.y.b..b..sc...s......z........",
    ".y..a......d.p....t...x.....w..............b.x...f..............",
    ".cl..z..............yy...q..........k..............sp...lg......",
    "..g.............h.b..................r....t...........z.........",
    "....x..........................j...............................x",
    ".y....f.........................................................",
    ".jg.gms.lj........j................j..c.........................",
    "y...............................................................",
    ".........................................................z......",
    ".........yt........s............................................",
    "................................................................",
    "................................................................",
    "......................................j.....p...................",
    ".................................jdfrj..tr.q.xyxj.jh..y.xel.sfsf",
    "jz..pzs.zsz.zc...y...s.s..cz.hd..gxy.gxc...jwy.w.yh.ss.qz.nd.fk.",
    ".s.d.lz.t.ym.dh.x..w...c..y.m.....xyb.q.jm..mt..lp..q..g........",
    ".h....d.....w.............t......xh.......hy.............bc.....",
    "..d......h..m...................................................",
    "................................................................",
    ".............................bzf.gczxbzhzftpbgzgej..tg.dmfh.z.jh",
    ".llzz.....sfd.ssc...p.l.z.zs..z.zsygc.s....h.z..z...fzgq........",
    ".c...c....yq...................t...q...............zp.........z.",
    "...y.......bd....p....zf.....j.g........k.g....l...t.j.q..d.....",
    "..........y.c..t..............j...t......cz.....................",
    "....t...d..t..........................b.....dc....d.........p..c",
    ".z.....c...................................sg..q..d.......t.....",
    "................................................................",
    "................................................................",
    "......................................czgx..z.lrh...z......q.z.j",
    "...j.fl.bhg.....fj.s.yxz.z.xg.cb...l....bb.b....cr.......b...ld.",
    ".qy.qx.gm.....y.yj..f...hz.jywlc..t.......dp.d..s......mbj...z..",
    "tsst..n..xx....tz.d.t..d..tg.scsz.f...........d.........y..lb.y.",
    ".ds....y.....b.e...d...y...........q.y.......zz......z.........b",
    "y................y.d..............xn..b...x...yh.q...s...z.l....",
    ".y........j...l..z...........h...j.....yb....g......c...d....d..",
    "..e......................b......................................",
    ".........y.qzp....j....x..f..yt....h.s....l.c.t..j...jmks......n",
    ".......c.z.c......x.......mq....................................",
    ".......c.ys.lcyl.j..........f...................................",
    "................................................................",
    "....................................................j...........",
    "................................................................",
    "................................................................",
    "................................................................",
    "................................................................",
    "................................................................",
    "................................................................",
    "................................................................",
    "................................................................",
    "........zd....q...fd.....g...dcznbg..yqjwg....n..q.q.b.....z..j.",
    "ytbl.qm.....................tl...z.x........gm..jyc...y.z.p...l.",
    "xs..cg..x..fx...rt.....z.cm......x.lczj.x....djjm........q.d....",
    "dm.....z..n..n..gb..........j......l.........l..l.....x........c",
    "................................................................",
    "........................................m.s..bwcr.x.j..mzngw.m..",
    "fgh..y...y....y.cl..k.......f..d..............r...fyyzj....z...a",
    "t...fjllc..lmj..x....s.....b.....dy.c...yxp..........ltx........",
    ".....yl....s...sy...g...ax..z..........s..............l.....s.n.",
    "qy..xyjg.z..cy.c.....d..................y.x...........ll.b....w.",
    "x...x..z.m...h.....n..l.....s.x...................l.....bp......",
    "..................q...j..j.d..f.kmm......g.........jx.b.........",
    "...........x.a..........q.......j............b..................",
    "......................................wr.h...j.....y.ys.........",
    "................................................................",
    ".....................................................ydq.xsx.wgd",
    ".bs.yllpj.j....kyp.th.ykt...ye..d...c..q........................",
    "..............f.........p.....fs................................",
    "................c...............................................",
    ".....................................j.......fyjsbs..er...j.b..e",
    ".n...xg.k..c...l..m...s..x......................................",
    "................................................................",
    "................................................................",
    "............................................mytxcq.bl.s..j.zt.j.",
    "..m.j.lh...cy..j.q.....p..s......l..z...g...............h.......",
    "...................s....g.......................................",
    "...z........................................................g...",
    ".kh.p..........w....m...........................................",
    "................................................................",
    "................................................................",
    "................................................................",
    "............................................................y...",
    ".l......l....b..............x..x...jl...s..j.........n..j.......",
    "...se................xbm......l..........j............y......js.",
    ".........y........l..t.......qx.........y......e...yh..l.......g",
    "................wjyb.....j..te.k.w.............bd.q....y........",
    ".......d.c..............h.e..........m.........y..w.h.....j....c",
    "..y.....tt.........z...o.zl...........j........l..jx....y.l....p",
    "..........p.h..m.....l....yg...njjym.oy.b.gdlyxylcqy.t....xh.g.h",
    "w.lj.e.xtwq.a.bp.c...h.e..cm..ywlj..h.yzlljjylh.yhmg...........l",
    "..j....j...m.......l.........s........m....................m....",
    "....h........sl..h..q...m.......................................",
    "..............d....g............s........q..y..w.........y.b....",
    "................q..............................................c",
    "....l......q.............lg....g................................",
    "................................................................"
)
.as_bytes();

/// 查询单个汉字的拼音首字母（ASCII 小写 `a`..=`z`）；非汉字或未收录返回 `None`。
#[inline]
pub fn hanzi_pinyin_initial(ch: char) -> Option<char> {
    match ch {
        '䴙' => return Some('p'),
        '䴘' => return Some('t'),
        '䴓' => return Some('s'),
        '䴕' => return Some('l'),
        _ => {}
    }
    let cp = ch as u32;
    if (0x4E00..=0x9FFF).contains(&cp) {
        let b = PINYIN_INITIAL_U4E00_U9FFF[(cp - 0x4E00) as usize];
        if b != b'.' {
            return Some(b as char);
        }
    }
    None
}

/// 提取中文名称的拼音首字母小写串（如 `普通翠鸟` -> `ptcn`、`小䴙䴘` -> `xpt`）。
pub fn pinyin_initials(text: &str) -> String {
    let mut out = String::with_capacity(text.chars().count());
    for ch in text.chars() {
        if let Some(init) = hanzi_pinyin_initial(ch) {
            out.push(init);
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

#[inline]
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut nb = needle.bytes();
    let mut cur = match nb.next() {
        Some(b) => b,
        None => return true,
    };
    for hb in haystack.bytes() {
        if hb == cur {
            match nb.next() {
                Some(next) => cur = next,
                None => return true,
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_known_species() {
        let idx = index();
        let (cn, latin, en, matched) = idx.normalize("", "Turdus merula", "");
        assert!(matched);
        assert_eq!(latin, "Turdus merula");
        assert!(!cn.is_empty());
        assert!(!en.is_empty());
    }

    #[test]
    fn test_normalize_unknown_keeps_raw() {
        let idx = index();
        let (cn, latin, _en, matched) = idx.normalize("不存在的鸟", "Foo bar", "");
        assert!(!matched);
        assert_eq!(cn, "不存在的鸟");
        assert_eq!(latin, "Foo bar");
    }

    #[test]
    fn test_english_name_lookup() {
        let idx = index();
        let en = idx.english_name("", "Turdus merula");
        assert!(!en.is_empty());
    }

    #[test]
    fn test_multidimensional_search_zh_en_latin_pinyin_ebird_alpha4() {
        // 中文名精确命中
        let zh_hits = search_species("普通翠鸟", TaxonomyScheme::Default, 5);
        assert_eq!(zh_hits[0].detail.scientific_name, "Alcedo atthis");
        assert_eq!(zh_hits[0].match_kind, SpeciesMatchKind::ChineseExact);

        // 拼音首字母精确命中
        let py_hits = search_species("ptcn", TaxonomyScheme::Default, 5);
        assert_eq!(py_hits[0].detail.scientific_name, "Alcedo atthis");
        assert_eq!(py_hits[0].match_kind, SpeciesMatchKind::PinyinExact);

        // eBird 6 字母代码精确命中
        let eb_hits = search_species("comkin1", TaxonomyScheme::Default, 5);
        assert_eq!(eb_hits[0].detail.scientific_name, "Alcedo atthis");
        assert_eq!(eb_hits[0].match_kind, SpeciesMatchKind::EbirdCodeExact);

        // 4 字母缩写代码精确命中
        let a4_hits = search_species("COKI", TaxonomyScheme::Default, 5);
        assert!(
            a4_hits
                .iter()
                .any(|h| h.detail.scientific_name == "Alcedo atthis"
                    && h.match_kind == SpeciesMatchKind::Alpha4CodeExact)
        );

        // 英文名命中
        let en_hits = search_species("Black-faced Spoonbill", TaxonomyScheme::Default, 5);
        assert_eq!(en_hits[0].detail.scientific_name, "Platalea minor");
        assert_eq!(en_hits[0].detail.cn_protection.as_deref(), Some("国家一级"));

        // 拉丁学名命中
        let sci_hits = search_species("Platalea minor", TaxonomyScheme::Default, 5);
        assert_eq!(sci_hits[0].detail.zh_name, "黑脸琵鹭");
        assert_eq!(sci_hits[0].match_kind, SpeciesMatchKind::ScientificExact);
    }

    #[test]
    fn test_taxonomy_scheme_switching() {
        let d_default =
            get_species_detail("Aegithalos concinnus", TaxonomyScheme::Default).unwrap();
        let d_avilist =
            get_species_detail("Aegithalos concinnus", TaxonomyScheme::AviList2025).unwrap();
        let d_ebird =
            get_species_detail("Aegithalos concinnus", TaxonomyScheme::ClementsEbird).unwrap();
        let d_birdlife =
            get_species_detail("Aegithalos concinnus", TaxonomyScheme::BirdLife).unwrap();
        let d_sci =
            get_species_detail("Aegithalos concinnus", TaxonomyScheme::ScientificOnly).unwrap();

        assert_eq!(d_default.display_name, "红头长尾山雀");
        assert_eq!(d_avilist.en_name, "Black-throated Bushtit");
        assert_eq!(d_avilist.display_name, "Black-throated Bushtit");
        assert_eq!(d_ebird.en_name, "Black-throated Tit");
        assert_eq!(d_ebird.display_name, "Black-throated Tit");
        // BirdLife 平滑回退到 AviList / 默认英文名，不返回空
        assert!(!d_birdlife.en_name.is_empty());
        assert!(!d_birdlife.display_name.is_empty());
        // ScientificOnly 显示名为纯拉丁学名
        assert_eq!(d_sci.display_name, "Aegithalos concinnus");
        assert_eq!(d_sci.scheme, TaxonomyScheme::ScientificOnly);
    }

    #[test]
    fn test_detail_fields_protection_taxonomy_intro_and_codes() {
        let detail = get_species_detail("blfspo1", TaxonomyScheme::Default).unwrap();
        assert_eq!(detail.scientific_name, "Platalea minor");
        assert_eq!(detail.zh_name, "黑脸琵鹭");
        assert_eq!(detail.pinyin_initials, "hlpl");
        assert_eq!(detail.ebird_code.as_deref(), Some("blfspo1"));
        assert_eq!(detail.alpha4_code.as_deref(), Some("BFSP"));
        assert_eq!(detail.cn_protection.as_deref(), Some("国家一级"));
        assert!(!detail.order_zh.is_empty());
        assert!(!detail.family_zh.is_empty());
        assert!(detail.intro.as_deref().is_some_and(|s| !s.is_empty()));
    }

    #[test]
    fn test_scheme_parse_and_list() {
        assert_eq!(
            TaxonomyScheme::parse("avilist2025"),
            TaxonomyScheme::AviList2025
        );
        assert_eq!(
            TaxonomyScheme::parse("clements"),
            TaxonomyScheme::ClementsEbird
        );
        assert_eq!(TaxonomyScheme::parse("birdlife"), TaxonomyScheme::BirdLife);
        assert_eq!(
            TaxonomyScheme::parse("scientific"),
            TaxonomyScheme::ScientificOnly
        );
        assert_eq!(TaxonomyScheme::parse("unknown"), TaxonomyScheme::Default);
        assert_eq!(list_taxonomy_schemes().len(), 5);
    }

    #[test]
    fn test_alpha4_code_rules() {
        assert_eq!(compute_alpha4_code("Osprey").as_deref(), Some("OSPR"));
        assert_eq!(
            compute_alpha4_code("Common Kingfisher").as_deref(),
            Some("COKI")
        );
        assert_eq!(
            compute_alpha4_code("Eurasian Tree Sparrow").as_deref(),
            Some("ETSP")
        );
        assert_eq!(
            compute_alpha4_code("Black-faced Spoonbill").as_deref(),
            Some("BFSP")
        );
        assert_eq!(
            compute_alpha4_code("Greater White-fronted Goose").as_deref(),
            Some("GWFG")
        );
    }

    #[test]
    fn test_sensitive_species_detection_cn_protection_and_iucn() {
        // 国家一级重点保护
        assert!(is_sensitive_species("黑脸琵鹭", "Platalea minor", None));
        assert!(is_sensitive_species("金雕", "Aquila chrysaetos", None));
        // 国家二级重点保护（IUCN 为 LC，但属国家二级）
        assert!(is_sensitive_species("雀鹰", "Accipiter nisus", None));
        // IUCN 受威胁物种（VU / EN / CR）
        assert!(is_sensitive_species("长尾鸭", "Clangula hyemalis", None));
        assert!(is_sensitive_species(
            "白头硬尾鸭",
            "Oxyura leucocephala",
            None
        ));
        // 显式传入 cn_protection
        assert!(is_sensitive_species(
            "某种罕见鸟",
            "Unknownus rara",
            Some("国家二级")
        ));
        // 非敏感常见种（无国家重点保护，且 IUCN 为 LC 或 NT）
        assert!(!is_sensitive_species("乌鸫", "Turdus merula", None));
        assert!(!is_sensitive_species("普通翠鸟", "Alcedo atthis", None));
        assert!(!is_sensitive_species("黑海番鸭", "Melanitta americana", None));
    }
}
