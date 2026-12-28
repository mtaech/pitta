//! 内嵌鸟种名录归一化与 eBird 省州代码映射。

use std::collections::HashMap;
use std::sync::OnceLock;

const SPECIES_SEED_JSONL: &str = include_str!("../../../../../data/seed/species.jsonl");
const SPECIES_ALIAS_JSONL: &str = include_str!("../../../../../data/seed/species_alias.jsonl");
const SPECIES_CHECKLIST_JSONL: &str =
    include_str!("../../../../../data/seed/species_checklist_names.jsonl");

#[derive(Debug, Clone)]
struct SpeciesEntry {
    cn: String,
    latin: String,
    en: String,
}

pub struct SpeciesIndex {
    entries: Vec<SpeciesEntry>,
    by_latin_lower: HashMap<String, usize>,
    by_cn: HashMap<String, usize>,
    by_en_lower: HashMap<String, usize>,
}

pub fn index() -> &'static SpeciesIndex {
    static INDEX: OnceLock<SpeciesIndex> = OnceLock::new();
    INDEX.get_or_init(build_index)
}

fn build_index() -> SpeciesIndex {
    #[derive(serde::Deserialize)]
    struct SeedRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        zh_name: String,
        #[serde(default)]
        en_name: String,
    }
    #[derive(serde::Deserialize)]
    struct AliasRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        key_type: String,
        #[serde(default)]
        key_value: String,
    }
    #[derive(serde::Deserialize)]
    struct ChecklistNameRow {
        #[serde(default)]
        scientific_name: String,
        #[serde(default)]
        sci_name: String,
        #[serde(default)]
        en_name: String,
    }

    let mut entries = Vec::new();
    let mut by_latin_lower = HashMap::new();
    let mut by_cn = HashMap::new();
    let mut by_en_lower = HashMap::new();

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
        let idx = entries.len();
        entries.push(SpeciesEntry {
            cn: cn.clone(),
            latin: latin.clone(),
            en: en.clone(),
        });
        if !latin.is_empty() {
            by_latin_lower
                .entry(latin.to_ascii_lowercase())
                .or_insert(idx);
        }
        if !cn.is_empty() {
            by_cn.entry(cn).or_insert(idx);
        }
        if !en.is_empty() {
            by_en_lower.entry(en.to_ascii_lowercase()).or_insert(idx);
        }
    }

    for line in SPECIES_ALIAS_JSONL.lines() {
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
        match alias.key_type.as_str() {
            "zh_name" => {
                by_cn.entry(val.to_string()).or_insert(idx);
            }
            "en_name" => {
                by_en_lower.entry(val.to_ascii_lowercase()).or_insert(idx);
            }
            "latin" => {
                by_latin_lower
                    .entry(val.to_ascii_lowercase())
                    .or_insert(idx);
            }
            _ => {}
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
        if !row.sci_name.trim().is_empty() {
            by_latin_lower
                .entry(row.sci_name.trim().to_ascii_lowercase())
                .or_insert(idx);
        }
        if !row.en_name.trim().is_empty() {
            by_en_lower
                .entry(row.en_name.trim().to_ascii_lowercase())
                .or_insert(idx);
        }
    }

    SpeciesIndex {
        entries,
        by_latin_lower,
        by_cn,
        by_en_lower,
    }
}

impl SpeciesIndex {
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
        if hit_idx.is_none() && !cn_clean.is_empty() {
            hit_idx = self.by_cn.get(cn_clean).copied();
        }
        if let Some(idx) = hit_idx {
            let entry = &self.entries[idx];
            let final_cn = if !entry.cn.is_empty() {
                entry.cn.clone()
            } else {
                cn_clean.to_string()
            };
            let final_latin = if !entry.latin.is_empty() {
                entry.latin.clone()
            } else {
                latin_clean
            };
            let final_en = if !entry.en.is_empty() {
                entry.en.clone()
            } else {
                en_clean
            };
            return (final_cn, final_latin, final_en, true);
        }

        (cn_clean.to_string(), latin_clean, en_clean, false)
    }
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
    raw.trim().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_parenthetical(raw: &str) -> String {
    match raw.find('(') {
        Some(idx) => raw[..idx].trim().to_string(),
        None => raw.trim().to_string(),
    }
}

struct CnProvince {
    code: &'static str,
    name: &'static str,
    short: &'static str,
}

const CN_PROVINCES: &[CnProvince] = &[
    CnProvince {
        code: "CN-11",
        name: "北京市",
        short: "北京",
    },
    CnProvince {
        code: "CN-12",
        name: "天津市",
        short: "天津",
    },
    CnProvince {
        code: "CN-13",
        name: "河北省",
        short: "河北",
    },
    CnProvince {
        code: "CN-14",
        name: "山西省",
        short: "山西",
    },
    CnProvince {
        code: "CN-15",
        name: "内蒙古自治区",
        short: "内蒙古",
    },
    CnProvince {
        code: "CN-21",
        name: "辽宁省",
        short: "辽宁",
    },
    CnProvince {
        code: "CN-22",
        name: "吉林省",
        short: "吉林",
    },
    CnProvince {
        code: "CN-23",
        name: "黑龙江省",
        short: "黑龙江",
    },
    CnProvince {
        code: "CN-31",
        name: "上海市",
        short: "上海",
    },
    CnProvince {
        code: "CN-32",
        name: "江苏省",
        short: "江苏",
    },
    CnProvince {
        code: "CN-33",
        name: "浙江省",
        short: "浙江",
    },
    CnProvince {
        code: "CN-34",
        name: "安徽省",
        short: "安徽",
    },
    CnProvince {
        code: "CN-35",
        name: "福建省",
        short: "福建",
    },
    CnProvince {
        code: "CN-36",
        name: "江西省",
        short: "江西",
    },
    CnProvince {
        code: "CN-37",
        name: "山东省",
        short: "山东",
    },
    CnProvince {
        code: "CN-41",
        name: "河南省",
        short: "河南",
    },
    CnProvince {
        code: "CN-42",
        name: "湖北省",
        short: "湖北",
    },
    CnProvince {
        code: "CN-43",
        name: "湖南省",
        short: "湖南",
    },
    CnProvince {
        code: "CN-44",
        name: "广东省",
        short: "广东",
    },
    CnProvince {
        code: "CN-45",
        name: "广西壮族自治区",
        short: "广西",
    },
    CnProvince {
        code: "CN-46",
        name: "海南省",
        short: "海南",
    },
    CnProvince {
        code: "CN-50",
        name: "重庆市",
        short: "重庆",
    },
    CnProvince {
        code: "CN-51",
        name: "四川省",
        short: "四川",
    },
    CnProvince {
        code: "CN-52",
        name: "贵州省",
        short: "贵州",
    },
    CnProvince {
        code: "CN-53",
        name: "云南省",
        short: "云南",
    },
    CnProvince {
        code: "CN-54",
        name: "西藏自治区",
        short: "西藏",
    },
    CnProvince {
        code: "CN-61",
        name: "陕西省",
        short: "陕西",
    },
    CnProvince {
        code: "CN-62",
        name: "甘肃省",
        short: "甘肃",
    },
    CnProvince {
        code: "CN-63",
        name: "青海省",
        short: "青海",
    },
    CnProvince {
        code: "CN-64",
        name: "宁夏回族自治区",
        short: "宁夏",
    },
    CnProvince {
        code: "CN-65",
        name: "新疆维吾尔自治区",
        short: "新疆",
    },
    CnProvince {
        code: "CN-71",
        name: "台湾省",
        short: "台湾",
    },
    CnProvince {
        code: "CN-91",
        name: "香港特别行政区",
        short: "香港",
    },
    CnProvince {
        code: "CN-92",
        name: "澳门特别行政区",
        short: "澳门",
    },
];

/// 将 eBird State/Province 代码或名称映射到中文标准省名（海外代码原样保留）。
pub fn normalize_province(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let upper = t.to_ascii_uppercase();
    if upper == "HK" || upper == "CN-HK" || upper.starts_with("HK-") {
        return "香港特别行政区".to_string();
    }
    if upper == "MO" || upper == "CN-MO" || upper.starts_with("MO-") {
        return "澳门特别行政区".to_string();
    }
    if upper == "TW" || upper == "CN-TW" || upper.starts_with("TW-") {
        return "台湾省".to_string();
    }
    for p in CN_PROVINCES {
        if t == p.name
            || t == p.short
            || upper == p.code
            || t.starts_with(p.name)
            || t.starts_with(p.short)
        {
            return p.name.to_string();
        }
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_binomial_and_subspecies() {
        let idx = index();
        let (cn, latin, en, matched) = idx.normalize("", "Turdus merula", "");
        assert!(matched);
        assert_eq!(latin, "Turdus merula");
        assert!(!cn.is_empty());
        assert!(!en.is_empty());

        let (cn2, latin2, _en2, matched2) = idx.normalize("", "Alcedo atthis bengalensis", "");
        assert!(matched2);
        assert_eq!(latin2, "Alcedo atthis");
        assert_eq!(cn2, "普通翠鸟");
    }

    #[test]
    fn test_normalize_province_codes() {
        assert_eq!(normalize_province("CN-32"), "江苏省");
        assert_eq!(normalize_province("HK-NT"), "香港特别行政区");
        assert_eq!(normalize_province("CN-HK"), "香港特别行政区");
        assert_eq!(normalize_province("MO"), "澳门特别行政区");
        assert_eq!(normalize_province("TW"), "台湾省");
        assert_eq!(normalize_province("US-NY"), "US-NY");
    }
}
