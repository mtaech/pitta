//! 历史观鸟记录清单逆向导入引擎（eBird / 中国观鸟记录中心）。
//!
//! 支持格式（100% 纯 Rust 离线解析，零网络请求）：
//! - **eBird**：官方 `MyEBirdData.csv`（含表头）与 eBird Record Format Extended（19 列，含/无表头）；
//! - **中国观鸟记录中心**：标准 `.csv` / `.tsv`（UTF-8 / UTF-8 BOM / GBK / GB18030）、
//!   HTML 表格伪装 `.xls`，以及原生 OOXML `.xlsx` 工作簿；
//! - **物种归一化**：结合内嵌 `data/seed/species.jsonl` + 别名表 + 运行时 `bird_catalog.db` / `zh_names.json`
//!   将中文名 / 拉丁学名 / 英文名统一映射到标准中文名与双名法学名；
//! - **去重与落库**：按确定性 `dedup_key` 幂等写入 `global.db::imported_sightings`，
//!   并可自动按 `(物种, YYYY-MM-DD)` 跳过已有照片记录覆盖的观测行。

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::Path;
use std::sync::OnceLock;

use chrono::{Datelike as _, Duration, NaiveDate};
use flate2::read::DeflateDecoder;
use thiserror::Error;

use crate::geo;
use crate::global_db::{GlobalDb, GlobalDbError, ImportPersistStats, ImportedSighting};

const SPECIES_SEED_JSONL: &str = include_str!("../../../../data/seed/species.jsonl");
const SPECIES_ALIAS_JSONL: &str = include_str!("../../../../data/seed/species_alias.jsonl");
const SPECIES_CHECKLIST_JSONL: &str =
    include_str!("../../../../data/seed/species_checklist_names.jsonl");

#[derive(Error, Debug)]
pub enum ImportRecordError {
    #[error("读取文件失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("数据库错误: {0}")]
    Db(#[from] GlobalDbError),
    #[error("文件为空或未解析到有效表格行")]
    EmptyFile,
    #[error(
        "无法识别观鸟清单格式（请确认是 eBird 或中国观鸟记录中心导出的 CSV / XLSX / XLS 文件）"
    )]
    UnrecognizedFormat,
    #[error("解析 XLSX 工作簿失败: {0}")]
    InvalidXlsx(String),
}

/// 观鸟清单来源平台。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChecklistSource {
    Ebird,
    BirdReport,
}

impl ChecklistSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ebird => "ebird",
            Self::BirdReport => "birdreport",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ebird => "eBird",
            Self::BirdReport => "中国观鸟记录中心",
        }
    }
}

/// 导入时的来源识别提示（默认自动识别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChecklistSourceHint {
    #[default]
    Auto,
    Ebird,
    BirdReport,
}

/// 归一化后的单条待导入观鸟记录。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSighting {
    pub source: ChecklistSource,
    pub dedup_key: String,
    pub species_cn: String,
    pub latin_name: String,
    pub en_name: String,
    pub raw_species: String,
    /// 是否成功匹配到本地标准名录
    pub normalized: bool,
    /// `YYYY-MM-DD`
    pub obs_date: String,
    pub count: u32,
    pub province: String,
    pub location_name: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// 坐标是否为离线省份质心兜底（原始记录无精确 GPS 时为 true）
    pub used_province_centroid: bool,
    pub submission_id: String,
    pub note: String,
}

impl ParsedSighting {
    pub fn into_imported_sighting(&self, imported_at: &str) -> ImportedSighting {
        ImportedSighting {
            id: 0,
            source: self.source.as_str().to_string(),
            dedup_key: self.dedup_key.clone(),
            species_cn: self.species_cn.clone(),
            latin_name: self.latin_name.clone(),
            en_name: self.en_name.clone(),
            obs_date: self.obs_date.clone(),
            count: self.count.max(1),
            province: self.province.clone(),
            location_name: self.location_name.clone(),
            lat: self.lat,
            lon: self.lon,
            submission_id: self.submission_id.clone(),
            note: self.note.clone(),
            imported_at: imported_at.to_string(),
        }
    }
}

/// 解析后的完整清单摘要（尚未写库）。
#[derive(Debug, Clone)]
pub struct ParsedChecklist {
    pub source: ChecklistSource,
    pub file_name: String,
    pub total_rows_read: usize,
    pub invalid_rows: usize,
    pub sightings: Vec<ParsedSighting>,
    pub matched_species_rows: usize,
    pub unmatched_species_rows: usize,
    pub unique_species: usize,
    pub warnings: Vec<String>,
}

/// 单条记录对照 `global.db` 后的干跑分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportRowStatus {
    New,
    DuplicateImported,
    CoveredByPhoto,
}

/// 对照 `global.db` 后的导入干跑预览（供 UI 确认导入前展示精确去重结果）。
#[derive(Debug, Clone)]
pub struct ImportPreview {
    pub source: ChecklistSource,
    pub file_name: String,
    pub total_parsed: usize,
    pub invalid_rows: usize,
    pub new_count: usize,
    pub duplicate_imported_count: usize,
    pub photo_overlap_count: usize,
    pub matched_species_rows: usize,
    pub unmatched_species_rows: usize,
    pub unique_species: usize,
    /// 前若干条预览行（含分类状态，供弹窗表格展示）
    pub sample_rows: Vec<(ParsedSighting, ImportRowStatus)>,
    pub warnings: Vec<String>,
}

// ============================================================================
// 物种名称归一化索引（内嵌 seed + 可选运行时 bird_catalog.db / zh_names.json）
// ============================================================================

#[derive(Debug, Clone)]
struct CanonicalSpecies {
    cn_name: String,
    latin_name: String,
    en_name: String,
}

struct SeedTaxonomyIndex {
    entries: Vec<CanonicalSpecies>,
    by_latin_lower: HashMap<String, usize>,
    by_cn: HashMap<String, usize>,
    by_en_lower: HashMap<String, usize>,
}

fn seed_taxonomy_index() -> &'static SeedTaxonomyIndex {
    static INDEX: OnceLock<SeedTaxonomyIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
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
            entries.push(CanonicalSpecies {
                cn_name: cn.clone(),
                latin_name: latin.clone(),
                en_name: en.clone(),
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

        // 别名补充（中英文俗名 / 历史拉丁名 / 郑四与 eBird 口径差异）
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

        SeedTaxonomyIndex {
            entries,
            by_latin_lower,
            by_cn,
            by_en_lower,
        }
    })
}

/// 可选运行时扩展名录（`data/taxon/zh_names.json` + `data/bird_catalog.db`），用于补齐海外全球鸟种。
pub struct SpeciesNormalizer {
    zh_by_latin_lower: HashMap<String, (String, String)>, // latin_lower -> (latin_orig, cn)
    latin_by_cn: HashMap<String, String>,
    catalog_conn: Option<rusqlite::Connection>,
}

impl SpeciesNormalizer {
    /// 加载运行时可选资产（文件缺失时优雅回退到内嵌名录，不报错）。
    pub fn load(data_root: Option<&Path>) -> Self {
        let mut zh_by_latin_lower = HashMap::new();
        let mut latin_by_cn = HashMap::new();
        let mut catalog_conn = None;

        if let Some(root) = data_root {
            let zh_path = root.join("data").join("taxon").join("zh_names.json");
            if let Ok(raw) = std::fs::read_to_string(&zh_path)
                && let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw)
            {
                for (latin, cn) in map {
                    let lat_t = latin.trim();
                    let cn_t = cn.trim();
                    if lat_t.is_empty() || cn_t.is_empty() {
                        continue;
                    }
                    zh_by_latin_lower
                        .entry(lat_t.to_ascii_lowercase())
                        .or_insert_with(|| (lat_t.to_string(), cn_t.to_string()));
                    if lat_t.contains(' ') {
                        latin_by_cn
                            .entry(cn_t.to_string())
                            .or_insert_with(|| lat_t.to_string());
                    }
                }
            }
            let db_path = root.join("data").join("bird_catalog.db");
            if db_path.is_file() {
                catalog_conn = rusqlite::Connection::open_with_flags(
                    &db_path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                )
                .ok();
            }
        }

        Self {
            zh_by_latin_lower,
            latin_by_cn,
            catalog_conn,
        }
    }

    /// 将原始 `(cn, latin, en)` 归一化为 `(species_cn, latin_name, en_name, matched)`。
    pub fn normalize(
        &self,
        raw_cn: &str,
        raw_latin: &str,
        raw_en: &str,
    ) -> (String, String, String, bool) {
        let seed = seed_taxonomy_index();
        let cn_clean = raw_cn.trim();
        let latin_clean = clean_latin_name(raw_latin);
        let en_clean = clean_en_name(raw_en);

        // 1. 内嵌种子库匹配：拉丁名精确 → 拉丁双名法 → 中文名 → 英文名精确 → 去亚种括号英文名
        let mut hit_idx: Option<usize> = None;
        if !latin_clean.is_empty() {
            hit_idx = seed
                .by_latin_lower
                .get(&latin_clean.to_ascii_lowercase())
                .copied();
            if hit_idx.is_none()
                && let Some(bi) = binomial_prefix(&latin_clean)
            {
                hit_idx = seed.by_latin_lower.get(&bi.to_ascii_lowercase()).copied();
            }
        }
        if hit_idx.is_none() && !cn_clean.is_empty() {
            hit_idx = seed.by_cn.get(cn_clean).copied();
        }
        if hit_idx.is_none() && !en_clean.is_empty() {
            hit_idx = seed
                .by_en_lower
                .get(&en_clean.to_ascii_lowercase())
                .copied();
            if hit_idx.is_none() {
                let stripped = strip_parenthetical(&en_clean);
                if !stripped.is_empty() {
                    hit_idx = seed
                        .by_en_lower
                        .get(&stripped.to_ascii_lowercase())
                        .copied();
                }
            }
        }
        if let Some(idx) = hit_idx {
            let entry = &seed.entries[idx];
            let display_cn = if !entry.cn_name.is_empty() {
                entry.cn_name.clone()
            } else if !cn_clean.is_empty() {
                cn_clean.to_string()
            } else {
                entry.latin_name.clone()
            };
            let final_en = if !entry.en_name.is_empty() {
                entry.en_name.clone()
            } else {
                en_clean
            };
            return (display_cn, entry.latin_name.clone(), final_en, true);
        }

        // 2. 运行时 `zh_names.json` 回退（覆盖全球鸟种）
        if !latin_clean.is_empty() {
            if let Some((lat_orig, cn)) = self
                .zh_by_latin_lower
                .get(&latin_clean.to_ascii_lowercase())
            {
                return (cn.clone(), lat_orig.clone(), en_clean, true);
            }
            if let Some(bi) = binomial_prefix(&latin_clean)
                && let Some((lat_orig, cn)) = self.zh_by_latin_lower.get(&bi.to_ascii_lowercase())
            {
                return (cn.clone(), lat_orig.clone(), en_clean, true);
            }
        }
        if !cn_clean.is_empty()
            && let Some(lat) = self.latin_by_cn.get(cn_clean)
        {
            return (cn_clean.to_string(), lat.clone(), en_clean, true);
        }

        // 3. 运行时 `bird_catalog.db` SQLite 回退
        if let Some(conn) = &self.catalog_conn {
            if !latin_clean.is_empty() {
                let query_candidates = [Some(latin_clean.as_str()), binomial_prefix(&latin_clean)];
                for cand in query_candidates.into_iter().flatten() {
                    if let Ok((db_cn, db_lat)) = conn.query_row(
                        "SELECT COALESCE(cn_name, ''), latin_name FROM animal_info
                         WHERE LOWER(latin_name) = LOWER(?1)
                         ORDER BY CASE WHEN cn_name IS NULL OR cn_name = '' THEN 1 ELSE 0 END
                         LIMIT 1",
                        rusqlite::params![cand],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    ) {
                        let cn = if !db_cn.trim().is_empty() {
                            db_cn.trim().to_string()
                        } else if !cn_clean.is_empty() {
                            cn_clean.to_string()
                        } else {
                            db_lat.trim().to_string()
                        };
                        return (cn, db_lat.trim().to_string(), en_clean, true);
                    }
                }
            }
            if !cn_clean.is_empty()
                && let Ok(db_lat) = conn.query_row(
                    "SELECT latin_name FROM animal_info
                     WHERE cn_name = ?1 AND latin_name IS NOT NULL AND latin_name != ''
                     ORDER BY id ASC LIMIT 1",
                    rusqlite::params![cn_clean],
                    |row| row.get::<_, String>(0),
                )
            {
                return (
                    cn_clean.to_string(),
                    db_lat.trim().to_string(),
                    en_clean,
                    true,
                );
            }
        }

        // 4. 未命中名录：保留最佳可读原名并标记 matched = false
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

fn clean_latin_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // 去掉 eBird 亚种括注或方括号，例如 "Motacilla alba [lugens Group]"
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
    iter.next()?; // 只有 >=3 词（三名法亚种）时才截双名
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

// ============================================================================
// 对外解析与落库入口
// ============================================================================

/// 读取并解析本地观鸟记录文件（`.csv` / `.tsv` / `.xls` / `.xlsx`）。
pub fn parse_checklist_file(
    path: &Path,
    hint: ChecklistSourceHint,
    data_root: Option<&Path>,
) -> Result<ParsedChecklist, ImportRecordError> {
    let bytes = std::fs::read(path)?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    parse_checklist_bytes(&bytes, &file_name, hint, data_root)
}

/// 从内存字节解析观鸟记录清单（便于单测与拖放导入）。
pub fn parse_checklist_bytes(
    bytes: &[u8],
    file_name: &str,
    hint: ChecklistSourceHint,
    data_root: Option<&Path>,
) -> Result<ParsedChecklist, ImportRecordError> {
    if bytes.is_empty() {
        return Err(ImportRecordError::EmptyFile);
    }

    let rows = extract_table_rows(bytes, file_name)?;
    if rows.is_empty() {
        return Err(ImportRecordError::EmptyFile);
    }

    let normalizer = SpeciesNormalizer::load(data_root);
    parse_table_rows(rows, file_name, hint, &normalizer)
}

/// 干跑预览：对照 `global.db` 统计新增、历史重复、与照片重叠的数量，绝不写入数据库。
pub fn preview_import_against_db(
    parsed: &ParsedChecklist,
    db: &GlobalDb,
    deduplicate_against_photos: bool,
) -> Result<ImportPreview, ImportRecordError> {
    let existing_keys = db.existing_import_dedup_keys()?;
    let photo_keys = if deduplicate_against_photos {
        db.existing_photo_species_dates()?
    } else {
        HashSet::new()
    };

    let mut batch_seen: HashSet<&str> = HashSet::new();
    let mut new_count = 0usize;
    let mut dup_count = 0usize;
    let mut photo_overlap_count = 0usize;
    let mut sample_rows = Vec::with_capacity(parsed.sightings.len().min(60));

    for s in &parsed.sightings {
        let status =
            if !batch_seen.insert(s.dedup_key.as_str()) || existing_keys.contains(&s.dedup_key) {
                dup_count += 1;
                ImportRowStatus::DuplicateImported
            } else if deduplicate_against_photos
                && (photo_keys.contains(&(s.species_cn.clone(), s.obs_date.clone()))
                    || (!s.latin_name.is_empty()
                        && photo_keys.contains(&(s.latin_name.clone(), s.obs_date.clone()))))
            {
                photo_overlap_count += 1;
                ImportRowStatus::CoveredByPhoto
            } else {
                new_count += 1;
                ImportRowStatus::New
            };
        if sample_rows.len() < 60 {
            sample_rows.push((s.clone(), status));
        }
    }

    Ok(ImportPreview {
        source: parsed.source,
        file_name: parsed.file_name.clone(),
        total_parsed: parsed.sightings.len(),
        invalid_rows: parsed.invalid_rows,
        new_count,
        duplicate_imported_count: dup_count,
        photo_overlap_count,
        matched_species_rows: parsed.matched_species_rows,
        unmatched_species_rows: parsed.unmatched_species_rows,
        unique_species: parsed.unique_species,
        sample_rows,
        warnings: parsed.warnings.clone(),
    })
}

/// 将已解析的观鸟清单正式持久化写入 `global.db`。
pub fn commit_import_to_db(
    parsed: &ParsedChecklist,
    db: &GlobalDb,
    deduplicate_against_photos: bool,
) -> Result<ImportPersistStats, ImportRecordError> {
    let now = chrono::Utc::now().to_rfc3339();
    let rows: Vec<ImportedSighting> = parsed
        .sightings
        .iter()
        .map(|s| s.into_imported_sighting(&now))
        .collect();
    Ok(db.insert_imported_sightings(&rows, deduplicate_against_photos)?)
}

// ============================================================================
// 多格式表格抽取（XLSX / HTML-table XLS / CSV / TSV + UTF-8/GB18030 解码）
// ============================================================================

fn extract_table_rows(
    bytes: &[u8],
    file_name: &str,
) -> Result<Vec<Vec<String>>, ImportRecordError> {
    // 1. ZIP 魔数 `PK\x03\x04` → 原生 OOXML `.xlsx`
    if bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04" {
        return parse_xlsx_bytes(bytes);
    }
    let ext_lower = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    // 2. 二进制 BIFF8 `.xls` 魔数（D0 CF 11 E0）提示另存为 CSV/XLSX
    if bytes.len() >= 8 && &bytes[0..8] == b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1" {
        return Err(ImportRecordError::InvalidXlsx(
            "检测到旧版二进制 Excel (.xls) 文件，请在 Excel / WPS 中另存为 .xlsx 或 .csv 后再导入"
                .to_string(),
        ));
    }
    let text = decode_text_bytes(bytes);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    // 3. HTML 表格（中国观鸟记录中心 / 网页导出的伪 `.xls` 常见形态）
    if (ext_lower == "xls" || ext_lower == "html" || ext_lower == "htm" || trimmed.starts_with('<'))
        && (trimmed.to_ascii_lowercase().contains("<table")
            || trimmed.to_ascii_lowercase().contains("<tr"))
    {
        let rows = parse_html_table(trimmed);
        if !rows.is_empty() {
            return Ok(rows);
        }
    }
    // 4. CSV / TSV（自动识别逗号或制表符分隔）
    let delimiter = detect_delimiter(trimmed);
    Ok(parse_delimited_csv(trimmed, delimiter))
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    // UTF-16 LE/BE BOM 支持
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    // 回退 GB18030（兼容中文 Windows Excel 默认导出的 GBK/GB2312 CSV）
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    cow.into_owned()
}

fn detect_delimiter(text: &str) -> char {
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let commas = first_line.matches(',').count();
    let tabs = first_line.matches('\t').count();
    if tabs > commas && tabs >= 2 {
        '\t'
    } else {
        ','
    }
}

/// 严格 RFC 4180 CSV/TSV 解析器（支持引号字段、双引号转义、字段内换行与 CRLF）。
pub fn parse_delimited_csv(input: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            in_quotes = true;
        } else if c == delimiter {
            row.push(std::mem::take(&mut field));
        } else if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            if row.iter().any(|cell| !cell.trim().is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            if row.iter().any(|cell| !cell.trim().is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|cell| !cell.trim().is_empty()) {
            rows.push(row);
        }
    }
    rows
}

/// 解析 HTML 表格（中国网页导出 `.xls` 常见格式）。
fn parse_html_table(html: &str) -> Vec<Vec<String>> {
    let lower = html.to_ascii_lowercase();
    let mut rows = Vec::new();
    let mut cursor = 0usize;
    while let Some(tr_rel) = lower[cursor..].find("<tr") {
        let tr_start = cursor + tr_rel;
        let Some(tr_tag_end_rel) = lower[tr_start..].find('>') else {
            break;
        };
        let content_start = tr_start + tr_tag_end_rel + 1;
        let tr_end = lower[content_start..]
            .find("</tr>")
            .map(|r| content_start + r)
            .unwrap_or(html.len());
        let row_slice = &html[content_start..tr_end];
        let row_lower = &lower[content_start..tr_end];

        let mut cells = Vec::new();
        let mut cell_cur = 0usize;
        while cell_cur < row_lower.len() {
            let next_td = row_lower[cell_cur..].find("<td");
            let next_th = row_lower[cell_cur..].find("<th");
            let next = match (next_td, next_th) {
                (Some(a), Some(b)) => Some((a.min(b), a <= b)),
                (Some(a), None) => Some((a, true)),
                (None, Some(b)) => Some((b, false)),
                (None, None) => None,
            };
            let Some((rel, is_td)) = next else {
                break;
            };
            let tag_pos = cell_cur + rel;
            let Some(gt_rel) = row_lower[tag_pos..].find('>') else {
                break;
            };
            let val_start = tag_pos + gt_rel + 1;
            let close_tag = if is_td { "</td>" } else { "</th>" };
            let val_end = row_lower[val_start..]
                .find(close_tag)
                .map(|r| val_start + r)
                .unwrap_or(row_slice.len());
            let cleaned = decode_xml_entities(&strip_html_tags(&row_slice[val_start..val_end]));
            cells.push(cleaned.trim().to_string());
            cell_cur = (val_end + close_tag.len()).min(row_slice.len());
        }
        if cells.iter().any(|c| !c.is_empty()) {
            rows.push(cells);
        }
        cursor = (tr_end + 5).min(html.len());
    }
    rows
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 12
        {
            let ent = &after[..semi];
            let replaced = match ent {
                "amp" => Some("&".to_string()),
                "lt" => Some("<".to_string()),
                "gt" => Some(">".to_string()),
                "quot" => Some("\"".to_string()),
                "apos" => Some("'".to_string()),
                "nbsp" => Some(" ".to_string()),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if ent.starts_with('#') => ent[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(ch) = replaced {
                out.push_str(&ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

// ============================================================================
// 纯 Rust OOXML (.xlsx) 解析器（ZIP Central Directory + flate2 + XML 表格抽取）
// ============================================================================

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_zip_entries(bytes: &[u8]) -> Result<HashMap<String, Vec<u8>>, ImportRecordError> {
    // 在末尾 64KB 内逆向查找 End of Central Directory (PK\x05\x06)
    let search_start = bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (search_start..=bytes.len().saturating_sub(22)).rev() {
        if &bytes[i..i + 4] == b"PK\x05\x06" {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| ImportRecordError::InvalidXlsx("缺少 ZIP 目录尾".into()))?;
    let cd_size = read_u32_le(bytes, eocd + 12)
        .ok_or_else(|| ImportRecordError::InvalidXlsx("ZIP 头损坏".into()))?
        as usize;
    let cd_offset = read_u32_le(bytes, eocd + 16)
        .ok_or_else(|| ImportRecordError::InvalidXlsx("ZIP 偏移无效".into()))?
        as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| ImportRecordError::InvalidXlsx("ZIP 中央目录越界".into()))?;

    let mut entries = HashMap::new();
    let mut pos = cd_offset;
    while pos + 46 <= cd_end {
        if &bytes[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = read_u16_le(bytes, pos + 10).unwrap_or(0);
        let comp_size = read_u32_le(bytes, pos + 20).unwrap_or(0) as usize;
        let name_len = read_u16_le(bytes, pos + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(bytes, pos + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(bytes, pos + 32).unwrap_or(0) as usize;
        let local_off = read_u32_le(bytes, pos + 42).unwrap_or(0) as usize;

        let name_end = pos + 46 + name_len;
        if name_end > cd_end {
            break;
        }
        let name = String::from_utf8_lossy(&bytes[pos + 46..name_end]).to_string();
        pos = name_end + extra_len + comment_len;

        // 只解压读取工作簿所需的 XML（省内存与防 ZIP 炸弹）
        let lower_name = name.to_ascii_lowercase();
        let wanted = lower_name == "xl/sharedstrings.xml"
            || (lower_name.starts_with("xl/worksheets/sheet") && lower_name.ends_with(".xml"));
        if !wanted {
            continue;
        }
        if local_off + 30 > bytes.len() || &bytes[local_off..local_off + 4] != b"PK\x03\x04" {
            continue;
        }
        let l_name_len = read_u16_le(bytes, local_off + 26).unwrap_or(0) as usize;
        let l_extra_len = read_u16_le(bytes, local_off + 28).unwrap_or(0) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let Some(data_end) = data_start
            .checked_add(comp_size)
            .filter(|&e| e <= bytes.len())
        else {
            continue;
        };
        let raw_slice = &bytes[data_start..data_end];
        let decoded = match method {
            0 => raw_slice.to_vec(),
            8 => {
                let dec = DeflateDecoder::new(raw_slice);
                let mut out = Vec::new();
                // 单表安全上限 32 MB
                dec.take(32 * 1024 * 1024)
                    .read_to_end(&mut out)
                    .map_err(|e| ImportRecordError::InvalidXlsx(format!("解压失败: {e}")))?;
                out
            }
            other => {
                return Err(ImportRecordError::InvalidXlsx(format!(
                    "不支持的 ZIP 压缩方式 {other}"
                )));
            }
        };
        entries.insert(lower_name, decoded);
    }
    Ok(entries)
}

fn parse_xlsx_bytes(bytes: &[u8]) -> Result<Vec<Vec<String>>, ImportRecordError> {
    let entries = read_zip_entries(bytes)?;
    let shared_strings = entries
        .get("xl/sharedstrings.xml")
        .map(|b| parse_xlsx_shared_strings(&String::from_utf8_lossy(b)))
        .unwrap_or_default();

    let sheet_xml = entries
        .get("xl/worksheets/sheet1.xml")
        .or_else(|| {
            entries
                .iter()
                .filter(|(k, _)| k.starts_with("xl/worksheets/sheet"))
                .min_by(|a, b| a.0.cmp(b.0))
                .map(|(_, v)| v)
        })
        .ok_or_else(|| ImportRecordError::InvalidXlsx("工作簿中未找到工作表 sheet1.xml".into()))?;

    Ok(parse_xlsx_sheet_xml(
        &String::from_utf8_lossy(sheet_xml),
        &shared_strings,
    ))
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut cur = 0usize;
    while let Some(rel) = xml[cur..].find("<si") {
        let start = cur + rel;
        let Some(gt) = xml[start..].find('>') else {
            break;
        };
        let body_start = start + gt + 1;
        let Some(end_rel) = xml[body_start..].find("</si>") else {
            break;
        };
        let si_body = &xml[body_start..body_start + end_rel];
        strings.push(extract_xlsx_t_text(si_body));
        cur = body_start + end_rel + 5;
    }
    strings
}

fn extract_xlsx_t_text(fragment: &str) -> String {
    let mut out = String::new();
    let mut cur = 0usize;
    while let Some(rel) = fragment[cur..].find("<t") {
        let start = cur + rel;
        let after_t = fragment.as_bytes().get(start + 2).copied();
        if !matches!(after_t, Some(b'>' | b' ' | b'/')) {
            cur = start + 2;
            continue;
        }
        let Some(gt) = fragment[start..].find('>') else {
            break;
        };
        if fragment[start..start + gt].ends_with('/') {
            cur = start + gt + 1;
            continue;
        }
        let val_start = start + gt + 1;
        let Some(end_rel) = fragment[val_start..].find("</t>") else {
            break;
        };
        out.push_str(&decode_xml_entities(
            &fragment[val_start..val_start + end_rel],
        ));
        cur = val_start + end_rel + 4;
    }
    out
}

fn parse_xlsx_sheet_xml(xml: &str, shared_strings: &[String]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut cur = 0usize;
    while let Some(row_rel) = xml[cur..].find("<row") {
        let row_start = cur + row_rel;
        let after_row = xml.as_bytes().get(row_start + 4).copied();
        if !matches!(after_row, Some(b'>' | b' ' | b'/')) {
            cur = row_start + 4;
            continue;
        }
        let Some(gt) = xml[row_start..].find('>') else {
            break;
        };
        if xml[row_start..row_start + gt].ends_with('/') {
            cur = row_start + gt + 1;
            continue;
        }
        let body_start = row_start + gt + 1;
        let Some(end_rel) = xml[body_start..].find("</row>") else {
            break;
        };
        let row_body = &xml[body_start..body_start + end_rel];
        cur = body_start + end_rel + 6;

        let mut cells: Vec<String> = Vec::new();
        let mut c_cur = 0usize;
        while let Some(c_rel) = row_body[c_cur..].find("<c") {
            let c_start = c_cur + c_rel;
            let after_c = row_body.as_bytes().get(c_start + 2).copied();
            if !matches!(after_c, Some(b'>' | b' ' | b'/')) {
                c_cur = c_start + 2;
                continue;
            }
            let Some(c_gt) = row_body[c_start..].find('>') else {
                break;
            };
            let open_tag = &row_body[c_start..c_start + c_gt];
            let self_closing = open_tag.ends_with('/');
            let col_idx = match xml_attr(open_tag, "r") {
                Some(cell_ref) => match xlsx_col_index(cell_ref) {
                    Some(idx) => idx,
                    None => {
                        // 越界或畸形单元格引用（如超 XFD 列上限）：安全跳过，绝不 OOM 或 panic
                        if self_closing {
                            c_cur = c_start + c_gt + 1;
                        } else if let Some(c_end) = row_body[c_start + c_gt + 1..].find("</c>") {
                            c_cur = c_start + c_gt + 1 + c_end + 4;
                        } else {
                            break;
                        }
                        continue;
                    }
                },
                None => {
                    if cells.len() >= XLSX_MAX_COLUMNS {
                        break;
                    }
                    cells.len()
                }
            };
            let cell_type = xml_attr(open_tag, "t").unwrap_or("");

            let cell_body = if self_closing {
                c_cur = c_start + c_gt + 1;
                ""
            } else {
                let b_start = c_start + c_gt + 1;
                let Some(c_end) = row_body[b_start..].find("</c>") else {
                    break;
                };
                c_cur = b_start + c_end + 4;
                &row_body[b_start..b_start + c_end]
            };

            let value = if cell_type == "inlineStr" {
                extract_xlsx_t_text(cell_body)
            } else if let Some(v_raw) = extract_xml_tag_body(cell_body, "v") {
                let decoded = decode_xml_entities(v_raw.trim());
                if cell_type == "s" {
                    decoded
                        .parse::<usize>()
                        .ok()
                        .and_then(|idx| shared_strings.get(idx))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    decoded
                }
            } else {
                String::new()
            };

            if cells.len() <= col_idx {
                cells.resize(col_idx + 1, String::new());
            }
            cells[col_idx] = value;
        }
        if cells.iter().any(|c| !c.trim().is_empty()) {
            rows.push(cells);
        }
    }
    rows
}

/// Excel OOXML 单工作表最大列数上限（A..=XFD = 16,384 列），防止畸形 cell ref 触发整数溢出或 OOM。
const XLSX_MAX_COLUMNS: usize = 16_384;

/// 从 XML 开始标签中按空白边界精确提取属性值（支持双引号与单引号，避免 `ext="1"` 误命中 `t`）。
fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let name_bytes = name.as_bytes();
    let mut pos = 0usize;
    while pos + name_bytes.len() + 2 <= bytes.len() {
        if bytes[pos].is_ascii_whitespace() {
            let mut k = pos + 1;
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k + name_bytes.len() < bytes.len() && &bytes[k..k + name_bytes.len()] == name_bytes {
                let mut eq = k + name_bytes.len();
                while eq < bytes.len() && bytes[eq].is_ascii_whitespace() {
                    eq += 1;
                }
                if eq < bytes.len() && bytes[eq] == b'=' {
                    let mut q = eq + 1;
                    while q < bytes.len() && bytes[q].is_ascii_whitespace() {
                        q += 1;
                    }
                    if q < bytes.len() && matches!(bytes[q], b'"' | b'\'') {
                        let quote = bytes[q];
                        let val_start = q + 1;
                        if let Some(end_rel) = bytes[val_start..].iter().position(|&b| b == quote) {
                            return tag.get(val_start..val_start + end_rel);
                        }
                    }
                }
            }
            pos = k;
        } else {
            pos += 1;
        }
    }
    None
}

fn extract_xml_tag_body<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let pos = xml.find(&open)?;
    let gt = xml[pos..].find('>')?;
    let start = pos + gt + 1;
    let end = xml[start..].find(&close)?;
    Some(&xml[start..start + end])
}

fn xlsx_col_index(cell_ref: &str) -> Option<usize> {
    let mut col: usize = 0;
    let mut seen = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            seen = true;
            let digit = (b.to_ascii_uppercase() - b'A') as usize + 1;
            col = col.checked_mul(26)?.checked_add(digit)?;
            if col > XLSX_MAX_COLUMNS {
                return None;
            }
        } else {
            break;
        }
    }
    if seen && col > 0 { Some(col - 1) } else { None }
}

// ============================================================================
// 表格列映射与 eBird / 中国观鸟记录中心语义解析
// ============================================================================

#[derive(Default)]
struct ColumnMap {
    submission_id: Option<usize>,
    common_en: Option<usize>,
    species_cn: Option<usize>,
    scientific: Option<usize>,
    genus: Option<usize>,
    species_epithet: Option<usize>,
    count: Option<usize>,
    date: Option<usize>,
    province: Option<usize>,
    city: Option<usize>,
    district: Option<usize>,
    location: Option<usize>,
    lat: Option<usize>,
    lon: Option<usize>,
    note: Option<usize>,
}

fn norm_header(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .replace([' ', '_', '-', '（', '）', '(', ')', '/', '：', ':'], "")
}

fn detect_header_and_source(
    header: &[String],
    hint: ChecklistSourceHint,
) -> Option<(ChecklistSource, ColumnMap, bool)> {
    let mut map = ColumnMap::default();
    let mut ebird_hits = 0usize;
    let mut birdreport_hits = 0usize;

    for (i, raw) in header.iter().enumerate() {
        let h = norm_header(raw);
        let orig = raw.trim();
        match h.as_str() {
            "submissionid" => {
                map.submission_id = Some(i);
                ebird_hits += 2;
            }
            "报告编号" | "记录编号" | "清单编号" | "编号" => {
                map.submission_id = Some(i);
                birdreport_hits += 1;
            }
            "commonname" | "englishname" | "英文名" => {
                map.common_en = Some(i);
                ebird_hits += 2;
            }
            "scientificname" | "latinname" => {
                map.scientific = Some(i);
                ebird_hits += 2;
            }
            "genus" => {
                map.genus = Some(i);
                ebird_hits += 1;
            }
            "species" => {
                map.species_epithet = Some(i);
                ebird_hits += 1;
            }
            "中文名" | "鸟种名" | "鸟种中文名" | "物种中文名" | "鸟种" | "物种" | "物种名"
            | "中文种名" => {
                map.species_cn = Some(i);
                birdreport_hits += 2;
            }
            "拉丁名" | "学名" | "拉丁学名" | "物种拉丁名" | "拉丁种名" => {
                map.scientific = Some(i);
                birdreport_hits += 2;
            }
            "count" | "number" => {
                map.count = Some(i);
                ebird_hits += 1;
            }
            "鸟种数量" | "数量" | "个体数" | "计数" | "只数" => {
                map.count = Some(i);
                birdreport_hits += 1;
            }
            "date" | "observationdate" => {
                map.date = Some(i);
                ebird_hits += 1;
            }
            "观测日期" | "观察日期" | "日期" | "记录日期" => {
                map.date = Some(i);
                birdreport_hits += 2;
            }
            "观测开始时间" | "观察开始时间" | "开始时间" | "记录时间" => {
                if map.date.is_none() {
                    map.date = Some(i);
                }
                birdreport_hits += 1;
            }
            "stateprovince" | "state" => {
                map.province = Some(i);
                ebird_hits += 2;
            }
            "省" | "省份" | "省直辖市" | "province" => {
                map.province = Some(i);
                birdreport_hits += 1;
            }
            "county" => {
                map.city = Some(i);
                ebird_hits += 1;
            }
            "市" | "城市" | "地级市" | "city" => {
                map.city = Some(i);
                birdreport_hits += 1;
            }
            "区县" | "县" | "区" | "district" => {
                map.district = Some(i);
                birdreport_hits += 1;
            }
            "location" | "locationname" => {
                map.location = Some(i);
                ebird_hits += 2;
            }
            "观测点名称" | "观鸟点" | "观测地点" | "调查地点" | "地点" | "观测点" | "地点名称" =>
            {
                map.location = Some(i);
                birdreport_hits += 2;
            }
            "latitude" | "lat" => {
                map.lat = Some(i);
                ebird_hits += 1;
            }
            "纬度" => {
                map.lat = Some(i);
                birdreport_hits += 1;
            }
            "longitude" | "lon" | "lng" => {
                map.lon = Some(i);
                ebird_hits += 1;
            }
            "经度" => {
                map.lon = Some(i);
                birdreport_hits += 1;
            }
            "observationdetails" | "speciescomments" | "checklistcomments" => {
                if map.note.is_none() {
                    map.note = Some(i);
                }
                ebird_hits += 1;
            }
            "备注" | "记录备注" | "说明" | "note" => {
                map.note = Some(i);
                birdreport_hits += 1;
            }
            _ => {
                // 部分自定义/旧版中文表头模糊兜底
                if map.species_cn.is_none() && (orig.contains("鸟种") || orig.contains("中文名"))
                {
                    map.species_cn = Some(i);
                    birdreport_hits += 1;
                } else if map.scientific.is_none()
                    && (orig.contains("拉丁") || orig.contains("学名"))
                {
                    map.scientific = Some(i);
                    birdreport_hits += 1;
                } else if map.date.is_none() && orig.contains("日期") {
                    map.date = Some(i);
                    birdreport_hits += 1;
                } else if map.location.is_none() && orig.contains("观测点") {
                    map.location = Some(i);
                    birdreport_hits += 1;
                }
            }
        }
    }

    let has_species_col = map.species_cn.is_some()
        || map.scientific.is_some()
        || map.common_en.is_some()
        || (map.genus.is_some() && map.species_epithet.is_some());
    if has_species_col && map.date.is_some() {
        let source = match hint {
            ChecklistSourceHint::Ebird => ChecklistSource::Ebird,
            ChecklistSourceHint::BirdReport => ChecklistSource::BirdReport,
            ChecklistSourceHint::Auto => {
                if ebird_hits > birdreport_hits {
                    ChecklistSource::Ebird
                } else {
                    ChecklistSource::BirdReport
                }
            }
        };
        return Some((source, map, true));
    }

    // 无表头的 eBird Record Format (Extended) 19 列格式检测
    // 0:Common, 1:Genus, 2:Species, 3:Count, 4:Comment, 5:Location, 6:Lat, 7:Lon, 8:Date, 10:State
    if header.len() >= 13
        && parse_flexible_date(header.get(8).map(String::as_str).unwrap_or("")).is_some()
    {
        let ebird_ext = ColumnMap {
            common_en: Some(0),
            genus: Some(1),
            species_epithet: Some(2),
            count: Some(3),
            note: Some(4),
            location: Some(5),
            lat: Some(6),
            lon: Some(7),
            date: Some(8),
            province: Some(10),
            ..Default::default()
        };
        let source = match hint {
            ChecklistSourceHint::BirdReport => ChecklistSource::BirdReport,
            ChecklistSourceHint::Auto | ChecklistSourceHint::Ebird => ChecklistSource::Ebird,
        };
        return Some((source, ebird_ext, false));
    }

    None
}

fn parse_table_rows(
    rows: Vec<Vec<String>>,
    file_name: &str,
    hint: ChecklistSourceHint,
    normalizer: &SpeciesNormalizer,
) -> Result<ParsedChecklist, ImportRecordError> {
    // 某些导出表格顶部可能有标题行，在前 5 行中定位真正的表头
    let mut detected = None;
    let mut header_row_idx = 0usize;
    for (idx, row) in rows.iter().take(5).enumerate() {
        if let Some(d) = detect_header_and_source(row, hint) {
            detected = Some(d);
            header_row_idx = idx;
            break;
        }
    }
    let Some((source, cols, has_header)) = detected else {
        return Err(ImportRecordError::UnrecognizedFormat);
    };

    let data_rows = if has_header {
        &rows[header_row_idx + 1..]
    } else {
        &rows[header_row_idx..]
    };

    fn cell(row: &[String], idx: Option<usize>) -> &str {
        idx.and_then(|i| row.get(i))
            .map(String::as_str)
            .unwrap_or("")
            .trim()
    }

    let mut sightings = Vec::with_capacity(data_rows.len());
    let mut invalid_rows = 0usize;
    let mut matched_species_rows = 0usize;
    let mut unmatched_species_rows = 0usize;
    let mut unique_species_set = HashSet::new();
    let mut warnings = Vec::new();
    let mut centroid_fallback_count = 0usize;

    for row in data_rows {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let raw_date = cell(row, cols.date);
        let Some(obs_date) = parse_flexible_date(raw_date) else {
            invalid_rows += 1;
            continue;
        };

        let raw_cn = cell(row, cols.species_cn);
        let raw_en = cell(row, cols.common_en);
        let raw_sci_direct = cell(row, cols.scientific);
        let combined_sci = if !raw_sci_direct.is_empty() {
            raw_sci_direct.to_string()
        } else {
            let g = cell(row, cols.genus);
            let s = cell(row, cols.species_epithet);
            if !g.is_empty() && !s.is_empty() {
                format!("{g} {s}")
            } else {
                g.to_string()
            }
        };
        // 若常见名列本身包含中文字符（例如 eBird 导出回退写入中文名），兼容识别为中文名
        let (eff_cn, eff_en) = if raw_cn.is_empty() && has_cjk(raw_en) {
            (raw_en, "")
        } else {
            (raw_cn, raw_en)
        };
        if eff_cn.is_empty() && combined_sci.is_empty() && eff_en.is_empty() {
            invalid_rows += 1;
            continue;
        }

        let raw_species = if !eff_cn.is_empty() {
            eff_cn.to_string()
        } else if !combined_sci.is_empty() {
            combined_sci.clone()
        } else {
            eff_en.to_string()
        };

        let (species_cn, latin_name, en_name, matched) =
            normalizer.normalize(eff_cn, &combined_sci, eff_en);
        if species_cn.is_empty() {
            invalid_rows += 1;
            continue;
        }
        if matched {
            matched_species_rows += 1;
        } else {
            unmatched_species_rows += 1;
        }
        unique_species_set.insert(species_cn.clone());

        let count = parse_count(cell(row, cols.count));
        let raw_lat = parse_coord(cell(row, cols.lat), -90.0, 90.0);
        let raw_lon = parse_coord(cell(row, cols.lon), -180.0, 180.0);
        let (mut lat, mut lon) = match (raw_lat, raw_lon) {
            (Some(la), Some(lo)) if !(la.abs() < 1e-9 && lo.abs() < 1e-9) => (Some(la), Some(lo)),
            _ => (None, None),
        };

        let raw_prov = cell(row, cols.province);
        let raw_city = cell(row, cols.city);
        let raw_district = cell(row, cols.district);
        let raw_loc = cell(row, cols.location);

        let matched_prov = geo::province_by_name_or_code(raw_prov).or_else(|| {
            lat.zip(lon)
                .and_then(|(la, lo)| geo::offline_province_for_coord(la, lo))
        });
        let province = matched_prov
            .map(|p| p.name.to_string())
            .unwrap_or_else(|| raw_prov.to_string());

        let mut used_province_centroid = false;
        if (lat.is_none() || lon.is_none())
            && let Some(p) = matched_prov
        {
            lat = Some(p.centroid.0);
            lon = Some(p.centroid.1);
            used_province_centroid = true;
            centroid_fallback_count += 1;
        }

        let location_name = build_location_label(&province, raw_city, raw_district, raw_loc);
        let submission_id = cell(row, cols.submission_id).to_string();
        let note = cell(row, cols.note).to_string();

        let species_key = if !latin_name.is_empty() {
            latin_name.to_ascii_lowercase()
        } else {
            species_cn.to_lowercase()
        };
        let loc_key = if !location_name.is_empty() {
            location_name.to_lowercase()
        } else if let (Some(la), Some(lo)) = (lat, lon) {
            format!("{la:.3},{lo:.3}")
        } else {
            province.to_lowercase()
        };
        let dedup_key = format!(
            "{}|{}|{}|{}",
            source.as_str(),
            species_key,
            obs_date,
            loc_key
        );

        sightings.push(ParsedSighting {
            source,
            dedup_key,
            species_cn,
            latin_name,
            en_name,
            raw_species,
            normalized: matched,
            obs_date,
            count,
            province,
            location_name,
            lat,
            lon,
            used_province_centroid,
            submission_id,
            note,
        });
    }

    if centroid_fallback_count > 0 {
        warnings.push(format!(
            "{centroid_fallback_count} 条记录缺少精确经纬度，已按归属省份质心在足迹地图上定位"
        ));
    }
    if unmatched_species_rows > 0 {
        warnings.push(format!(
            "{unmatched_species_rows} 条记录未命中本地鸟种名录，将保留原始名称导入"
        ));
    }
    if invalid_rows > 0 {
        warnings.push(format!("已忽略 {invalid_rows} 行缺少物种或日期无效的记录"));
    }

    Ok(ParsedChecklist {
        source,
        file_name: file_name.to_string(),
        total_rows_read: data_rows.len(),
        invalid_rows,
        sightings,
        matched_species_rows,
        unmatched_species_rows,
        unique_species: unique_species_set.len(),
        warnings,
    })
}

fn has_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF))
}

fn build_location_label(province: &str, city: &str, district: &str, spot: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in [province, city, district, spot] {
        let t = seg.trim();
        if !t.is_empty() && !parts.iter().any(|&p| p == t || t.contains(p)) {
            parts.push(t);
        } else if !t.is_empty()
            && parts
                .last()
                .is_some_and(|p| t.contains(p) && t.len() > p.len())
        {
            // 若具体观测点已包含前面省市名（如「江苏省 南京市 玄武区 紫金山」），直接采用更完整名
            parts.clear();
            parts.push(t);
        }
    }
    parts.join(" ")
}

fn parse_count(raw: &str) -> u32 {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("x") {
        return 1;
    }
    if let Ok(v) = t.parse::<u32>() {
        return v.max(1);
    }
    if let Ok(f) = t.parse::<f64>()
        && f.is_finite()
        && f >= 1.0
    {
        return (f.round() as u32).max(1);
    }
    1
}

fn parse_coord(raw: &str, min: f64, max: f64) -> Option<f64> {
    let v: f64 = raw.trim().parse().ok()?;
    if v.is_finite() && (min..=max).contains(&v) {
        Some(v)
    } else {
        None
    }
}

/// 宽松解析 eBird / 中国观鸟记录中心 / Excel 序列号日期 → `YYYY-MM-DD`。
pub fn parse_flexible_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // 1. Excel 日期序列号（1900 基准，支持 1970..=2100 即约 25569..=73050）
    if let Ok(num) = s.parse::<f64>()
        && num.is_finite()
        && (20_000.0..=80_000.0).contains(&num)
    {
        let days = num.floor() as i64;
        if let Some(base) = NaiveDate::from_ymd_opt(1899, 12, 30) {
            let d = base + Duration::days(days);
            return Some(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()));
        }
    }
    // 2. 中文日期形态 `2025年5月12日`
    if s.contains('年') && s.contains('月') {
        let digits: Vec<u32> = s
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse().ok())
            .collect();
        if digits.len() >= 3
            && let Some(d) = NaiveDate::from_ymd_opt(digits[0] as i32, digits[1], digits[2])
        {
            return Some(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()));
        }
    }
    // 3. 截取日期部分（去时间后缀）
    let date_part = s.split([' ', 'T', 't']).next().unwrap_or(s).trim();
    let sep = if date_part.contains('-') {
        '-'
    } else if date_part.contains('/') {
        '/'
    } else if date_part.contains(':') {
        ':'
    } else if date_part.contains('.') {
        '.'
    } else {
        return None;
    };
    let parts: Vec<&str> = date_part.split(sep).collect();
    if parts.len() != 3 {
        return None;
    }
    let a: u32 = parts[0].parse().ok()?;
    let b: u32 = parts[1].parse().ok()?;
    let c: u32 = parts[2].parse().ok()?;

    // YYYY-M-D 或 M/D/YYYY（eBird 经典格式）
    let (year, month, day) = if parts[0].len() == 4 && (1900..=2100).contains(&a) {
        (a as i32, b, c)
    } else if parts[2].len() == 4 && (1900..=2100).contains(&c) {
        // MM/DD/YYYY（若第一位 > 12 则兜底 DD/MM/YYYY）
        if a <= 12 && b <= 31 {
            (c as i32, a, b)
        } else if b <= 12 && a <= 31 {
            (c as i32, b, a)
        } else {
            return None;
        }
    } else {
        return None;
    };

    let d = NaiveDate::from_ymd_opt(year, month, day)?;
    Some(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_db::SpeciesRow;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use photo_domain::{
        BBox, CnLevel, Recognition, RecognitionStatus, SubjectRecognition, TaxonMatch,
    };
    use std::io::Write as _;
    use tempfile::TempDir;

    fn sample_ebird_my_data_csv() -> &'static str {
        concat!(
            "Submission ID,Common Name,Scientific Name,Taxonomic Order,Count,State/Province,County,Location ID,Location,Latitude,Longitude,Date,Time,Protocol,Duration (Min),All Obs Reported,Distance Traveled (km),Area Covered (ha),Number of Observers,Breeding Code,Observation Details,Checklist Comments,ML Catalog Numbers\n",
            "S123456,Common Kingfisher,Alcedo atthis,1234,2,CN-32,Nanjing,L100,\"Zijinshan, Nanjing\",32.0604,118.7901,2025-05-12,07:30,Stationary,45,1,,,1,,Perching by lake,,\n",
            "S123456,Little Egret,Egretta garzetta,2345,X,CN-32,Nanjing,L100,\"Zijinshan, Nanjing\",32.0604,118.7901,05/12/2025,07:30,Stationary,45,1,,,1,,,,\n",
            "S999999,White Wagtail (Black-backed),Motacilla alba lugens,3456,3,CN-11,,L200,Yeyahu Wetland,,,2024-10-01,08:00,Traveling,60,1,,,2,,,,\n"
        )
    }

    fn sample_birdreport_csv() -> &'static str {
        concat!(
            "\u{feff}观测日期,观测开始时间,观测结束时间,中文名,拉丁名,鸟种数量,省,市,区/县,观测点名称,纬度,经度,备注\n",
            "2026-03-18,2026-03-18 07:10,2026-03-18 09:20,普通翠鸟,Alcedo atthis,3,江苏省,南京市,玄武区,紫金山,32.0604,118.7901,湿地边停栖\n",
            "2026/3/19,2026-03-19 08:00,2026-03-19 10:00,黑脸琵鹭,Platalea minor,5,香港特别行政区,,,米埔自然保护区,22.49,114.04,\n",
            "2026年3月20日,,,东方白鹳,,2,江西省,九江市,,鄱阳湖,,,无坐标测试\n"
        )
    }

    #[test]
    fn test_parse_ebird_my_data_csv_and_normalize() {
        let parsed = parse_checklist_bytes(
            sample_ebird_my_data_csv().as_bytes(),
            "MyEBirdData.csv",
            ChecklistSourceHint::Auto,
            None,
        )
        .expect("eBird CSV 应解析成功");
        assert_eq!(parsed.source, ChecklistSource::Ebird);
        assert_eq!(parsed.sightings.len(), 3);
        assert_eq!(parsed.invalid_rows, 0);
        assert_eq!(parsed.matched_species_rows, 3);

        // 1. Common Kingfisher -> 普通翠鸟, CN-32 -> 江苏省, 引号内逗号保留
        let s0 = &parsed.sightings[0];
        assert_eq!(s0.species_cn, "普通翠鸟");
        assert_eq!(s0.latin_name, "Alcedo atthis");
        assert_eq!(s0.count, 2);
        assert_eq!(s0.province, "江苏省");
        assert_eq!(s0.obs_date, "2025-05-12");
        assert!(s0.location_name.contains("Zijinshan, Nanjing"));
        assert!(!s0.used_province_centroid);

        // 2. Count "X" -> 1, MM/DD/YYYY -> YYYY-MM-DD
        let s1 = &parsed.sightings[1];
        assert_eq!(s1.species_cn, "白鹭");
        assert_eq!(s1.count, 1);
        assert_eq!(s1.obs_date, "2025-05-12");

        // 3. 三名法亚种 Motacilla alba lugens -> 白鹡鸰，且无 GPS 时用北京质心兜底
        let s2 = &parsed.sightings[2];
        assert_eq!(s2.species_cn, "白鹡鸰");
        assert_eq!(s2.province, "北京市");
        assert!(s2.used_province_centroid);
        assert!(s2.lat.is_some() && s2.lon.is_some());
    }

    #[test]
    fn test_parse_ebird_record_format_headerless_roundtrip() {
        let csv = "Common Kingfisher,Alcedo,atthis,2,湖边,紫金山,32.0604,118.7901,05/12/2026,07:30,CN-32,CN,Stationary,1,30,N,,,\n";
        let parsed = parse_checklist_bytes(
            csv.as_bytes(),
            "ebird_20260512.csv",
            ChecklistSourceHint::Auto,
            None,
        )
        .expect("无表头 eBird 19 列格式应解析成功");
        assert_eq!(parsed.source, ChecklistSource::Ebird);
        assert_eq!(parsed.sightings.len(), 1);
        assert_eq!(parsed.sightings[0].species_cn, "普通翠鸟");
        assert_eq!(parsed.sightings[0].obs_date, "2026-05-12");
        assert_eq!(parsed.sightings[0].province, "江苏省");
    }

    #[test]
    fn test_parse_birdreport_csv_html_xls_and_gbk() {
        let parsed = parse_checklist_bytes(
            sample_birdreport_csv().as_bytes(),
            "birdreport_export.csv",
            ChecklistSourceHint::Auto,
            None,
        )
        .expect("中国观鸟记录中心 CSV 解析成功");
        assert_eq!(parsed.source, ChecklistSource::BirdReport);
        assert_eq!(parsed.sightings.len(), 3);
        assert_eq!(parsed.sightings[0].species_cn, "普通翠鸟");
        assert_eq!(parsed.sightings[1].species_cn, "黑脸琵鹭");
        assert_eq!(parsed.sightings[1].obs_date, "2026-03-19");
        assert_eq!(parsed.sightings[2].species_cn, "东方白鹳");
        assert_eq!(parsed.sightings[2].latin_name, "Ciconia boyciana");
        assert_eq!(parsed.sightings[2].obs_date, "2026-03-20");
        assert!(parsed.sightings[2].used_province_centroid);

        // GBK 编码 CSV 支持
        let (gbk_bytes, _, _) = encoding_rs::GB18030
            .encode("观测日期,中文名,数量,省,观测点名称\n2025-11-01,普通翠鸟,2,江苏省,玄武湖\n");
        let parsed_gbk = parse_checklist_bytes(
            &gbk_bytes,
            "gbk_birdreport.csv",
            ChecklistSourceHint::Auto,
            None,
        )
        .expect("GBK CSV 应正确解码");
        assert_eq!(parsed_gbk.sightings.len(), 1);
        assert_eq!(parsed_gbk.sightings[0].species_cn, "普通翠鸟");

        // HTML 表格伪 .xls 支持
        let html_xls = "<html><body><table><tr><th>观测日期</th><th>中文名</th><th>拉丁名</th><th>数量</th><th>省</th><th>观测点名称</th></tr><tr><td>2025-04-02</td><td>苍鹭</td><td>Ardea cinerea</td><td>4</td><td>浙江省</td><td>西溪湿地</td></tr></table></body></html>";
        let parsed_html = parse_checklist_bytes(
            html_xls.as_bytes(),
            "report.xls",
            ChecklistSourceHint::Auto,
            None,
        )
        .expect("HTML .xls 应解析成功");
        assert_eq!(parsed_html.source, ChecklistSource::BirdReport);
        assert_eq!(parsed_html.sightings.len(), 1);
        assert_eq!(parsed_html.sightings[0].species_cn, "苍鹭");
        assert_eq!(parsed_html.sightings[0].province, "浙江省");
    }

    /// 构造一个最小合法 `.xlsx` ZIP 包用于单测纯 Rust OOXML 解析。
    fn build_minimal_xlsx(shared_strings_xml: &str, sheet_xml: &str) -> Vec<u8> {
        let files: Vec<(&str, Vec<u8>)> = vec![
            (
                "xl/sharedStrings.xml",
                shared_strings_xml.as_bytes().to_vec(),
            ),
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec()),
        ];
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in &files {
            let local_offset = out.len() as u32;
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            let comp = enc.finish().unwrap();

            // Local file header
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes()); // Deflate
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&comp);

            // Central directory header
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&8u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        // EOCD
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn test_parse_native_xlsx_workbook_with_excel_serial_date() {
        let ss = r#"<sst><si><t>观测日期</t></si><si><t>中文名</t></si><si><t>数量</t></si><si><t>省</t></si><si><t>普通翠鸟</t></si><si><t>江苏省</t></si></sst>"#;
        // Excel serial date 45788 = 2025-05-11
        let sheet = r#"<worksheet><sheetData>
            <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>2</v></c><c r="D1" t="s"><v>3</v></c></row>
            <row r="2"><c r="A2"><v>45788</v></c><c r="B2" t="s"><v>4</v></c><c r="C2"><v>3</v></c><c r="D2" t="s"><v>5</v></c></row>
        </sheetData></worksheet>"#;
        let xlsx = build_minimal_xlsx(ss, sheet);
        let parsed =
            parse_checklist_bytes(&xlsx, "birdreport.xlsx", ChecklistSourceHint::Auto, None)
                .expect("原生 XLSX 解析成功");
        assert_eq!(parsed.source, ChecklistSource::BirdReport);
        assert_eq!(parsed.sightings.len(), 1);
        assert_eq!(parsed.sightings[0].species_cn, "普通翠鸟");
        assert_eq!(parsed.sightings[0].latin_name, "Alcedo atthis");
        assert_eq!(parsed.sightings[0].obs_date, "2025-05-11");
        assert_eq!(parsed.sightings[0].count, 3);
        assert_eq!(parsed.sightings[0].province, "江苏省");
    }

    #[test]
    fn test_xlsx_col_index_caps_overflow_and_xml_attr_respects_boundaries() {
        // 列上限严格限制在 Excel XFD（16,384 列），溢出/超大引用绝不 panic 或 OOM
        assert_eq!(xlsx_col_index("A1"), Some(0));
        assert_eq!(xlsx_col_index("Z9"), Some(25));
        assert_eq!(xlsx_col_index("AA2"), Some(26));
        assert_eq!(xlsx_col_index("XFD1"), Some(16_383));
        assert_eq!(xlsx_col_index("XFE1"), None);
        assert_eq!(xlsx_col_index("ZZZZZZ1"), None);
        assert_eq!(xlsx_col_index("ZZZZZZZZZZZZZZZZZ1"), None);
        assert_eq!(xlsx_col_index("123"), None);

        // 属性名必须以空白起始，不能被 ext="1" / other="Z9" 等后缀撞名劫持
        let tag = r#"<c ext="1" other="Z9" r="B2" t="s">"#;
        assert_eq!(xml_attr(tag, "t"), Some("s"));
        assert_eq!(xml_attr(tag, "r"), Some("B2"));
        assert_eq!(
            xml_attr(r#"<c ext="1" r='C3' t='inlineStr'>"#, "t"),
            Some("inlineStr")
        );
        assert_eq!(xml_attr(r#"<c ext="1" r="A1">"#, "t"), None);

        // 含撞名属性与畸形超大列号的工作表应安全解析、跳过畸形单元格且保留正常列
        let shared = vec!["普通翠鸟".to_string()];
        let sheet = r#"<worksheet><sheetData>
            <row r="1">
                <c ext="1" other="Z9" r="A1" t="s"><v>0</v></c>
                <c r="ZZZZZZ1"><v>999</v></c>
                <c ext="2" r="B1"><v>42</v></c>
            </row>
        </sheetData></worksheet>"#;
        let rows = parse_xlsx_sheet_xml(sheet, &shared);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0], vec!["普通翠鸟".to_string(), "42".to_string()]);
    }

    #[test]
    fn test_preview_and_commit_dedup_against_global_db_photos() {
        let tmp = TempDir::new().unwrap();
        let db = GlobalDb::open(tmp.path()).unwrap();

        // 预先在照片索引里写入 2025-05-12 的普通翠鸟
        let rec = Recognition {
            status: RecognitionStatus::Confirmed,
            taxon: Some(TaxonMatch {
                taxon_id: Some(1),
                cn_name: "普通翠鸟".into(),
                latin_name: "Alcedo atthis".into(),
                cn_level: CnLevel::Species,
                ranks: vec![],
            }),
            subjects: vec![SubjectRecognition {
                index: 0,
                bbox: BBox::full(),
                taxon: Some(TaxonMatch {
                    taxon_id: Some(1),
                    cn_name: "普通翠鸟".into(),
                    latin_name: "Alcedo atthis".into(),
                    cn_level: CnLevel::Species,
                    ranks: vec![],
                }),
                class_index: None,
                confidence: Some(95.0),
                candidates: vec![],
                failure: Default::default(),
                source: Default::default(),
                verified: true,
                backend: None,
            }],
            recognized_at: "2025-05-12T10:00:00Z".into(),
            ..Default::default()
        };
        let photo_rows =
            SpeciesRow::from_recognition("E:/NJ", "kf.jpg", &rec, Some("2025:05:12 08:00:00"));
        db.upsert_rows(&photo_rows).unwrap();

        let parsed = parse_checklist_bytes(
            sample_ebird_my_data_csv().as_bytes(),
            "MyEBirdData.csv",
            ChecklistSourceHint::Auto,
            None,
        )
        .unwrap();

        // 干跑预览：1 条照片重叠（普通翠鸟 2025-05-12），2 条新增
        let preview = preview_import_against_db(&parsed, &db, true).unwrap();
        assert_eq!(preview.new_count, 2);
        assert_eq!(preview.photo_overlap_count, 1);
        assert_eq!(preview.duplicate_imported_count, 0);

        // 首次落库
        let committed = commit_import_to_db(&parsed, &db, true).unwrap();
        assert_eq!(committed.inserted, 2);
        assert_eq!(committed.skipped_photo_overlap, 1);

        // 二次重复预览与落库：全量幂等跳过
        let preview2 = preview_import_against_db(&parsed, &db, true).unwrap();
        assert_eq!(preview2.new_count, 0);
        assert_eq!(preview2.duplicate_imported_count, 2);
        assert_eq!(preview2.photo_overlap_count, 1);
    }
}
