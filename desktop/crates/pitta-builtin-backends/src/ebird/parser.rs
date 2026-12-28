//! eBird 官方导出文件（`MyEBirdData.csv` / `.zip` 及 19 列 Record Format CSV）解析器。

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::birding_sync_core::model::{StoredRecord, sha256_short};
use chrono::{Datelike as _, Duration as ChronoDuration, NaiveDate, NaiveTime};
use flate2::read::DeflateDecoder;

use super::species::{self, normalize_province};

const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
const ZIP_MAX_ENTRIES: usize = 64;
const ZIP_MAX_ENTRY_BYTES: usize = 64 * 1024 * 1024;
const ZIP_MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug)]
pub enum ParseError {
    Io(String),
    Empty,
    TooLarge,
    InvalidZip(String),
    UnrecognizedFormat,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "读取文件失败：{msg}"),
            Self::Empty => write!(f, "文件为空或未解析到有效 eBird 记录"),
            Self::TooLarge => write!(
                f,
                "文件超过大小上限（最大 {} MiB）",
                MAX_FILE_BYTES / (1024 * 1024)
            ),
            Self::InvalidZip(msg) => write!(f, "解析 ZIP 压缩包失败：{msg}"),
            Self::UnrecognizedFormat => {
                write!(
                    f,
                    "无法识别 eBird 导出格式（请确认是 MyEBirdData.csv / .zip 或 eBird Record CSV）"
                )
            }
        }
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone)]
pub struct ParsedEbirdFile {
    pub file_name: String,
    pub total_rows: usize,
    pub invalid_rows: usize,
    pub matched_species: usize,
    pub unmatched_species: usize,
    pub checklist_count: usize,
    pub records: Vec<StoredRecord>,
}

/// 统一的 eBird 清单主键：`sub:{SUB_ID}`（有 Submission ID 时）或 `subhash:{16hex}`。
pub fn make_ebird_report_key(
    sub_id: &str,
    obs_date: &str,
    start_time: &str,
    province: &str,
    city: &str,
    point_name: &str,
) -> String {
    let trimmed = sub_id.trim();
    if !trimmed.is_empty() {
        format!("sub:{}", trimmed.to_ascii_uppercase())
    } else {
        format!(
            "subhash:{}",
            sha256_short(
                &format!("{obs_date}|{start_time}|{province}|{city}|{point_name}"),
                16
            )
        )
    }
}

/// 统一的 eBird 单条观鸟记录主键（与 API 通道口径完全一致，支持跨通道合并去重）。
pub fn make_ebird_record_uid(
    report_key: &str,
    latin_name: &str,
    en_name: &str,
    raw_name: &str,
    ord: usize,
) -> String {
    let species_uid_key = if !latin_name.trim().is_empty() {
        latin_name.trim().to_ascii_lowercase()
    } else if !en_name.trim().is_empty() {
        en_name.trim().to_ascii_lowercase()
    } else {
        raw_name.trim().to_ascii_lowercase()
    };
    format!(
        "ebrec:{}",
        sha256_short(&format!("ebird|{report_key}|{species_uid_key}|{ord}"), 24)
    )
}

pub fn parse_ebird_file(path: &Path, synced_at: &str) -> Result<ParsedEbirdFile, ParseError> {
    let meta = std::fs::metadata(path).map_err(|e| ParseError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(ParseError::Io("仅支持读取普通文件".to_string()));
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err(ParseError::TooLarge);
    }
    let file = std::fs::File::open(path).map_err(|e| ParseError::Io(e.to_string()))?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_FILE_BYTES));
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ParseError::Io(e.to_string()))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ParseError::TooLarge);
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    parse_ebird_bytes(&bytes, &file_name, synced_at)
}

pub fn parse_ebird_bytes(
    bytes: &[u8],
    file_name: &str,
    synced_at: &str,
) -> Result<ParsedEbirdFile, ParseError> {
    if bytes.is_empty() {
        return Err(ParseError::Empty);
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ParseError::TooLarge);
    }

    let (csv_bytes, effective_name) = if bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04" {
        let (entry_name, data) = extract_ebird_csv_from_zip(bytes)?;
        (data, entry_name)
    } else {
        (bytes.to_vec(), file_name.to_string())
    };

    let text = decode_text_bytes(&csv_bytes);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() {
        return Err(ParseError::Empty);
    }
    let delimiter = detect_delimiter(trimmed);
    let rows = parse_delimited_csv(trimmed, delimiter);
    if rows.is_empty() {
        return Err(ParseError::Empty);
    }

    parse_rows(&rows, &effective_name, synced_at)
}

/// 扫描目录顶层匹配 `myebirddata*.csv`、`*ebird*.zip`、`*ebird*.csv`，返回最新修改的文件。
pub fn find_latest_ebird_file_in_dir(dir: &Path) -> Result<Option<PathBuf>, String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("读取同步目录 {} 失败：{e}", dir.display()))?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let matched = (lower.starts_with("myebirddata") && lower.ends_with(".csv"))
            || (lower.contains("ebird") && (lower.ends_with(".zip") || lower.ends_with(".csv")));
        if !matched {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        match &best {
            Some((cur_mtime, cur_path))
                if mtime < *cur_mtime || (mtime == *cur_mtime && path <= *cur_path) => {}
            _ => best = Some((mtime, path)),
        }
    }
    Ok(best.map(|(_, p)| p))
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

struct ZipCsvRef {
    name: String,
    lower: String,
    method: u16,
    comp_size: usize,
    local_off: usize,
}

fn extract_ebird_csv_from_zip(bytes: &[u8]) -> Result<(String, Vec<u8>), ParseError> {
    let search_start = bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (search_start..=bytes.len().saturating_sub(22)).rev() {
        if &bytes[i..i + 4] == b"PK\x05\x06" {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| ParseError::InvalidZip("缺少 ZIP 目录尾".into()))?;
    let cd_size = read_u32_le(bytes, eocd + 12)
        .ok_or_else(|| ParseError::InvalidZip("ZIP 头损坏".into()))? as usize;
    let cd_offset = read_u32_le(bytes, eocd + 16)
        .ok_or_else(|| ParseError::InvalidZip("ZIP 偏移无效".into()))? as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| ParseError::InvalidZip("ZIP 中央目录越界".into()))?;

    let mut chosen: Option<ZipCsvRef> = None;
    let mut entry_count = 0usize;
    let mut pos = cd_offset;
    while pos + 46 <= cd_end {
        if &bytes[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        entry_count += 1;
        if entry_count > ZIP_MAX_ENTRIES {
            return Err(ParseError::InvalidZip(format!(
                "ZIP 条目数超过上限 ({ZIP_MAX_ENTRIES})"
            )));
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

        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".csv") || lower.starts_with("__macosx/") {
            continue;
        }
        let replace = match chosen.as_ref() {
            None => true,
            Some(cur) => {
                let cur_pref = cur.lower.contains("myebirddata");
                let new_pref = lower.contains("myebirddata");
                (!cur_pref && new_pref) || (cur_pref == new_pref && lower < cur.lower)
            }
        };
        if replace {
            chosen = Some(ZipCsvRef {
                name,
                lower,
                method,
                comp_size,
                local_off,
            });
        }
    }

    let entry =
        chosen.ok_or_else(|| ParseError::InvalidZip("ZIP 压缩包中未找到 .csv 文件".into()))?;
    if entry.local_off + 30 > bytes.len()
        || &bytes[entry.local_off..entry.local_off + 4] != b"PK\x03\x04"
    {
        return Err(ParseError::InvalidZip(format!(
            "ZIP 条目 {} 本地头损坏",
            entry.name
        )));
    }
    let l_name_len = read_u16_le(bytes, entry.local_off + 26).unwrap_or(0) as usize;
    let l_extra_len = read_u16_le(bytes, entry.local_off + 28).unwrap_or(0) as usize;
    let data_start = entry.local_off + 30 + l_name_len + l_extra_len;
    let Some(data_end) = data_start
        .checked_add(entry.comp_size)
        .filter(|&e| e <= bytes.len())
    else {
        return Err(ParseError::InvalidZip(format!(
            "ZIP 条目 {} 数据越界",
            entry.name
        )));
    };
    let limit = ZIP_MAX_ENTRY_BYTES.min(ZIP_MAX_TOTAL_BYTES);
    let raw_slice = &bytes[data_start..data_end];
    let decoded = match entry.method {
        0 => {
            if raw_slice.len() > limit {
                return Err(ParseError::InvalidZip(format!(
                    "ZIP 条目 {} 超过大小上限",
                    entry.name
                )));
            }
            raw_slice.to_vec()
        }
        8 => {
            let dec = DeflateDecoder::new(raw_slice);
            let mut out = Vec::new();
            dec.take(limit as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| ParseError::InvalidZip(format!("解压失败：{e}")))?;
            if out.len() > limit {
                return Err(ParseError::InvalidZip(format!(
                    "ZIP 条目 {} 解压后超过大小上限",
                    entry.name
                )));
            }
            out
        }
        other => {
            return Err(ParseError::InvalidZip(format!(
                "不支持的 ZIP 压缩方式 {other}"
            )));
        }
    };
    Ok((entry.name, decoded))
}

fn decode_text_bytes(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return cow.into_owned();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return cow.into_owned();
    }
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

#[derive(Default)]
struct EbirdColumns {
    submission_id: Option<usize>,
    common_name: Option<usize>,
    scientific_name: Option<usize>,
    genus: Option<usize>,
    species: Option<usize>,
    count: Option<usize>,
    state_province: Option<usize>,
    county: Option<usize>,
    location: Option<usize>,
    latitude: Option<usize>,
    longitude: Option<usize>,
    date: Option<usize>,
    time: Option<usize>,
    protocol: Option<usize>,
    duration_min: Option<usize>,
    obs_details: Option<usize>,
    checklist_comments: Option<usize>,
    ml_catalog: Option<usize>,
}

fn norm_header(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .replace([' ', '_', '-', '(', ')', '/', '.', ':'], "")
}

fn detect_ebird_columns(row: &[String]) -> Option<(EbirdColumns, bool)> {
    let mut map = EbirdColumns::default();
    let mut hits = 0usize;
    for (i, raw) in row.iter().enumerate() {
        match norm_header(raw).as_str() {
            "submissionid" => {
                map.submission_id = Some(i);
                hits += 2;
            }
            "commonname" | "englishname" => {
                map.common_name = Some(i);
                hits += 2;
            }
            "scientificname" | "latinname" => {
                map.scientific_name = Some(i);
                hits += 2;
            }
            "genus" => {
                map.genus = Some(i);
                hits += 1;
            }
            "species" => {
                map.species = Some(i);
                hits += 1;
            }
            "count" | "number" => {
                map.count = Some(i);
                hits += 1;
            }
            "stateprovince" | "state" => {
                map.state_province = Some(i);
                hits += 2;
            }
            "county" => {
                map.county = Some(i);
                hits += 1;
            }
            "location" | "locationname" => {
                map.location = Some(i);
                hits += 2;
            }
            "latitude" | "lat" => {
                map.latitude = Some(i);
                hits += 1;
            }
            "longitude" | "lon" | "lng" => {
                map.longitude = Some(i);
                hits += 1;
            }
            "date" | "observationdate" => {
                map.date = Some(i);
                hits += 2;
            }
            "time" | "starttime" => {
                map.time = Some(i);
                hits += 1;
            }
            "protocol" => {
                map.protocol = Some(i);
                hits += 1;
            }
            "durationmin" | "durationminutes" | "duration" => {
                map.duration_min = Some(i);
                hits += 1;
            }
            "observationdetails" | "speciescomments" => {
                map.obs_details = Some(i);
                hits += 1;
            }
            "checklistcomments" => {
                map.checklist_comments = Some(i);
                hits += 1;
            }
            "mlcatalognumbers" | "mlcatalognumber" => {
                map.ml_catalog = Some(i);
                hits += 1;
            }
            _ => {}
        }
    }

    let has_species = map.common_name.is_some()
        || map.scientific_name.is_some()
        || (map.genus.is_some() && map.species.is_some());
    if has_species && map.date.is_some() && hits >= 3 {
        return Some((map, true));
    }

    // eBird Record Format (Extended) 19 列无表头格式兜底：第 9 列（索引 8）为日期。
    if row.len() >= 13 && parse_ebird_date(row.get(8).map(String::as_str).unwrap_or("")).is_some() {
        let ext = EbirdColumns {
            common_name: Some(0),
            genus: Some(1),
            species: Some(2),
            count: Some(3),
            obs_details: Some(4),
            location: Some(5),
            latitude: Some(6),
            longitude: Some(7),
            date: Some(8),
            time: Some(9),
            state_province: Some(10),
            protocol: Some(12),
            duration_min: Some(14),
            checklist_comments: Some(18),
            ..Default::default()
        };
        return Some((ext, false));
    }
    None
}

fn cell(row: &[String], idx: Option<usize>) -> &str {
    idx.and_then(|i| row.get(i))
        .map(String::as_str)
        .unwrap_or("")
        .trim()
}

fn parse_rows(
    rows: &[Vec<String>],
    file_name: &str,
    synced_at: &str,
) -> Result<ParsedEbirdFile, ParseError> {
    let mut detected = None;
    let mut header_idx = 0usize;
    for (idx, row) in rows.iter().take(5).enumerate() {
        if let Some(d) = detect_ebird_columns(row) {
            detected = Some(d);
            header_idx = idx;
            break;
        }
    }
    let Some((cols, has_header)) = detected else {
        return Err(ParseError::UnrecognizedFormat);
    };
    let data_rows = if has_header {
        &rows[header_idx + 1..]
    } else {
        &rows[header_idx..]
    };

    let normalizer = species::index();
    let mut out: Vec<StoredRecord> = Vec::with_capacity(data_rows.len());
    let mut dup_counter: HashMap<String, usize> = HashMap::new();
    let mut checklist_keys: HashSet<String> = HashSet::new();
    let mut invalid_rows = 0usize;
    let mut matched_species = 0usize;
    let mut unmatched_species = 0usize;

    for row in data_rows {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let Some(date) = parse_ebird_date(cell(row, cols.date)) else {
            invalid_rows += 1;
            continue;
        };
        let obs_date = date.format("%Y-%m-%d").to_string();

        let raw_en = cell(row, cols.common_name);
        let raw_sci_direct = cell(row, cols.scientific_name);
        let raw_sci = if !raw_sci_direct.is_empty() {
            raw_sci_direct.to_string()
        } else {
            let g = cell(row, cols.genus);
            let s = cell(row, cols.species);
            if !g.is_empty() && !s.is_empty() {
                format!("{g} {s}")
            } else {
                g.to_string()
            }
        };
        let (eff_cn, eff_en) = if has_cjk(raw_en) {
            (raw_en, "")
        } else {
            ("", raw_en)
        };
        if eff_cn.is_empty() && raw_sci.is_empty() && eff_en.is_empty() {
            invalid_rows += 1;
            continue;
        }

        let raw_taxon_name = if !eff_en.is_empty() {
            eff_en.to_string()
        } else if !raw_sci.is_empty() {
            raw_sci.clone()
        } else {
            eff_cn.to_string()
        };
        let (species_cn, latin_name, en_name, matched) =
            normalizer.normalize(eff_cn, &raw_sci, eff_en);
        if matched {
            matched_species += 1;
        } else {
            unmatched_species += 1;
        }

        let duration_minutes = parse_duration_minutes(cell(row, cols.duration_min));
        let parsed_time = parse_ebird_time(cell(row, cols.time));
        let (start_time, end_time) = build_start_end_time(date, parsed_time, duration_minutes);

        let province = normalize_province(cell(row, cols.state_province));
        let city = cell(row, cols.county).to_string();
        let point_name = cell(row, cols.location).to_string();
        let sub_id = cell(row, cols.submission_id);

        let report_key = make_ebird_report_key(
            sub_id,
            &obs_date,
            &start_time,
            &province,
            &city,
            &point_name,
        );
        checklist_keys.insert(report_key.clone());

        let uid_sig = format!(
            "{report_key}|{}",
            if !latin_name.trim().is_empty() {
                latin_name.trim().to_ascii_lowercase()
            } else if !en_name.trim().is_empty() {
                en_name.trim().to_ascii_lowercase()
            } else {
                raw_taxon_name.trim().to_ascii_lowercase()
            }
        );
        let ord = dup_counter
            .entry(uid_sig)
            .and_modify(|c| *c += 1)
            .or_insert(0);
        let record_uid =
            make_ebird_record_uid(&report_key, &latin_name, &en_name, &raw_taxon_name, *ord);

        let raw_lat = parse_coord(cell(row, cols.latitude), -90.0, 90.0);
        let raw_lon = parse_coord(cell(row, cols.longitude), -180.0, 180.0);
        let (lat, lon) = match (raw_lat, raw_lon) {
            (Some(la), Some(lo)) if !(la.abs() < 1e-9 && lo.abs() < 1e-9) => (Some(la), Some(lo)),
            _ => (None, None),
        };

        let obs_note = cell(row, cols.obs_details);
        let list_note = cell(row, cols.checklist_comments);
        let comments = match (obs_note.is_empty(), list_note.is_empty()) {
            (false, false) if obs_note != list_note => format!("{obs_note}；{list_note}"),
            (false, _) => obs_note.to_string(),
            (true, false) => list_note.to_string(),
            (true, true) => String::new(),
        };

        let ml_catalog_numbers: Vec<String> = cell(row, cols.ml_catalog)
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();

        out.push(StoredRecord {
            record_uid,
            report_key,
            serial_id: sub_id.to_ascii_uppercase(),
            raw_taxon_name,
            species_cn,
            latin_name,
            en_name,
            start_time,
            end_time,
            obs_date,
            province,
            city,
            point_name,
            taxon_count: parse_count(cell(row, cols.count)),
            synced_at: synced_at.to_string(),
            lat,
            lon,
            protocol: cell(row, cols.protocol).to_string(),
            duration_minutes,
            ml_catalog_numbers,
            comments,
            ..StoredRecord::default()
        });
    }

    if out.is_empty() {
        return Err(ParseError::Empty);
    }

    Ok(ParsedEbirdFile {
        file_name: file_name.to_string(),
        total_rows: out.len(),
        invalid_rows,
        matched_species,
        unmatched_species,
        checklist_count: checklist_keys.len(),
        records: out,
    })
}

pub fn has_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF))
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

fn parse_duration_minutes(raw: &str) -> Option<u32> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = t.parse::<u32>() {
        return Some(v);
    }
    let f = t.parse::<f64>().ok()?;
    if f.is_finite() && f >= 0.0 {
        Some(f.round() as u32)
    } else {
        None
    }
}

fn parse_coord(raw: &str, min: f64, max: f64) -> Option<f64> {
    let v: f64 = raw.trim().parse().ok()?;
    if v.is_finite() && (min..=max).contains(&v) {
        Some(v)
    } else {
        None
    }
}

pub fn parse_ebird_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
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
    let parts: Vec<&str> = date_part
        .split(sep)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let nums: Vec<i64> = parts
        .iter()
        .take(3)
        .map(|p| p.parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let (year, month, day) = if nums[0] > 31 {
        (nums[0], nums[1], nums[2])
    } else if nums[2] > 31 {
        (nums[2], nums[0], nums[1])
    } else {
        (nums[0], nums[1], nums[2])
    };
    if !(1900..=2200).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)
}

/// 解析 24 小时制（`HH:MM` / `HH:MM:SS`）或 12 小时 AM/PM 制（`07:30 AM` / `12:00 PM`）。
pub fn parse_ebird_time(raw: &str) -> Option<NaiveTime> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let upper = t.to_ascii_uppercase();
    let (is_am, is_pm, core) = if let Some(rest) = upper.strip_suffix("AM") {
        (true, false, rest.trim())
    } else if let Some(rest) = upper.strip_suffix("PM") {
        (false, true, rest.trim())
    } else {
        (false, false, upper.as_str())
    };
    let segs: Vec<&str> = core.split(':').map(str::trim).collect();
    if segs.len() < 2 || segs.len() > 3 {
        return None;
    }
    let mut hour: u32 = segs[0].parse().ok()?;
    let minute: u32 = segs[1].parse().ok()?;
    let second: u32 = if segs.len() == 3 {
        segs[2].parse().ok()?
    } else {
        0
    };
    if is_am || is_pm {
        if !(1..=12).contains(&hour) {
            return None;
        }
        if is_am && hour == 12 {
            hour = 0;
        } else if is_pm && hour < 12 {
            hour += 12;
        }
    }
    NaiveTime::from_hms_opt(hour, minute, second)
}

pub fn build_start_end_time(
    date: NaiveDate,
    time: Option<NaiveTime>,
    duration_minutes: Option<u32>,
) -> (String, String) {
    let date_str = format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day());
    match time {
        Some(tm) => {
            let start_dt = date.and_time(tm);
            let start_str = start_dt.format("%Y-%m-%d %H:%M:%S").to_string();
            let end_str = match duration_minutes {
                Some(mins) if mins > 0 => {
                    let end_dt = start_dt + ChronoDuration::minutes(i64::from(mins));
                    end_dt.format("%Y-%m-%d %H:%M:%S").to_string()
                }
                _ => String::new(),
            };
            (start_str, end_str)
        }
        None => (date_str, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn sample_my_ebird_csv() -> &'static str {
        "\u{feff}Submission ID,Common Name,Scientific Name,Taxonomic Order,Count,State/Province,County,Location ID,Location,Latitude,Longitude,Date,Time,Protocol,Duration (Min),All Obs Reported,Distance Traveled (km),Area Covered (ha),Number of Observers,Breeding Code,Observation Details,Checklist Comments,ML Catalog Numbers\n\
        S123456789,Common Kingfisher,Alcedo atthis,100,2,CN-32,南京市,L1001,玄武湖,32.071,118.798,2026-12-10,08:30 AM,Traveling,90,1,2.5,,1,,水上飞过,清晨观鸟,ML6001 ML6002\n\
        S123456789,Little Egret,Egretta garzetta,101,X,CN-32,南京市,L1001,玄武湖,32.071,118.798,2026-12-10,08:30 AM,Traveling,90,1,2.5,,1,,,,\n"
    }

    #[test]
    fn test_parse_my_ebird_csv_12h_time_duration_and_ml_numbers() {
        let parsed =
            parse_ebird_bytes(sample_my_ebird_csv().as_bytes(), "MyEBirdData.csv", "t0").unwrap();
        assert_eq!(parsed.total_rows, 2);
        assert_eq!(parsed.checklist_count, 1);
        assert_eq!(parsed.matched_species, 2);
        let r0 = &parsed.records[0];
        assert_eq!(r0.report_key, "sub:S123456789");
        assert_eq!(r0.species_cn, "普通翠鸟");
        assert_eq!(r0.latin_name, "Alcedo atthis");
        assert_eq!(r0.obs_date, "2026-12-10");
        assert_eq!(r0.start_time, "2026-12-10 08:30:00");
        assert_eq!(r0.end_time, "2026-12-10 10:00:00");
        assert_eq!(r0.province, "江苏省");
        assert_eq!(r0.city, "南京市");
        assert_eq!(r0.point_name, "玄武湖");
        assert_eq!(r0.taxon_count, 2);
        assert_eq!(r0.duration_minutes, Some(90));
        assert_eq!(r0.protocol, "Traveling");
        assert_eq!(r0.lat, Some(32.071));
        assert_eq!(r0.lon, Some(118.798));
        assert_eq!(r0.ml_catalog_numbers, vec!["ML6001", "ML6002"]);
        assert_eq!(r0.comments, "水上飞过；清晨观鸟");

        let r1 = &parsed.records[1];
        assert_eq!(r1.species_cn, "白鹭");
        assert_eq!(r1.taxon_count, 1);
        assert_ne!(r0.record_uid, r1.record_uid);
    }

    #[test]
    fn test_parse_12h_pm_and_midnight_crossing() {
        let csv = "Submission ID,Common Name,Scientific Name,Count,State/Province,Location,Date,Time,Duration (Min)\n\
                   S999,Common Kingfisher,Alcedo atthis,1,CN-33,西溪湿地,12/14/2026,11:45 PM,Stationary\n";
        // Wait: Duration (Min) above is string; use numeric duration in separate row
        let _ = csv;
        let csv2 = "Submission ID,Common Name,Scientific Name,Count,State/Province,Location,Date,Time,Duration (Min)\n\
                    S999,Common Kingfisher,Alcedo atthis,1,CN-33,西溪湿地,12/14/2026,11:45 PM,45\n\
                    S998,Little Egret,Egretta garzetta,1,CN-33,西溪湿地,2026-12-14,12:00 PM,30\n\
                    S997,Little Egret,Egretta garzetta,1,CN-33,西溪湿地,2026-12-14,12:00 AM,15\n";
        let parsed = parse_ebird_bytes(csv2.as_bytes(), "MyEBirdData.csv", "t0").unwrap();
        assert_eq!(parsed.records[0].start_time, "2026-12-14 23:45:00");
        assert_eq!(parsed.records[0].end_time, "2026-12-15 00:30:00");
        assert_eq!(parsed.records[1].start_time, "2026-12-14 12:00:00");
        assert_eq!(parsed.records[1].end_time, "2026-12-14 12:30:00");
        assert_eq!(parsed.records[2].start_time, "2026-12-14 00:00:00");
        assert_eq!(parsed.records[2].end_time, "2026-12-14 00:15:00");
    }

    #[test]
    fn test_parse_zip_with_my_ebird_data_csv() {
        let mut buf = Vec::new();
        {
            let mut zw = std::io::Cursor::new(&mut buf);
            // Minimal valid local+central ZIP writer using Deflate
            let csv_data = sample_my_ebird_csv().as_bytes();
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(csv_data).unwrap();
            let comp = enc.finish().unwrap();
            let name = b"MyEBirdData.csv";

            // Local file header
            zw.write_all(b"PK\x03\x04").unwrap();
            zw.write_all(&20u16.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&8u16.to_le_bytes()).unwrap(); // deflate
            zw.write_all(&0u32.to_le_bytes()).unwrap(); // time/date
            zw.write_all(&0u32.to_le_bytes()).unwrap(); // crc
            zw.write_all(&(comp.len() as u32).to_le_bytes()).unwrap();
            zw.write_all(&(csv_data.len() as u32).to_le_bytes())
                .unwrap();
            zw.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(name).unwrap();
            zw.write_all(&comp).unwrap();

            let cd_off = zw.position() as u32;
            zw.write_all(b"PK\x01\x02").unwrap();
            zw.write_all(&20u16.to_le_bytes()).unwrap();
            zw.write_all(&20u16.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&8u16.to_le_bytes()).unwrap();
            zw.write_all(&0u32.to_le_bytes()).unwrap();
            zw.write_all(&0u32.to_le_bytes()).unwrap();
            zw.write_all(&(comp.len() as u32).to_le_bytes()).unwrap();
            zw.write_all(&(csv_data.len() as u32).to_le_bytes())
                .unwrap();
            zw.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&0u32.to_le_bytes()).unwrap();
            zw.write_all(&0u32.to_le_bytes()).unwrap(); // local offset
            zw.write_all(name).unwrap();

            let cd_end = zw.position() as u32;
            let cd_size = cd_end - cd_off;
            zw.write_all(b"PK\x05\x06").unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
            zw.write_all(&1u16.to_le_bytes()).unwrap();
            zw.write_all(&1u16.to_le_bytes()).unwrap();
            zw.write_all(&cd_size.to_le_bytes()).unwrap();
            zw.write_all(&cd_off.to_le_bytes()).unwrap();
            zw.write_all(&0u16.to_le_bytes()).unwrap();
        }
        let parsed = parse_ebird_bytes(&buf, "ebird_export.zip", "t0").unwrap();
        assert_eq!(parsed.file_name, "MyEBirdData.csv");
        assert_eq!(parsed.total_rows, 2);
        assert_eq!(parsed.records[0].report_key, "sub:S123456789");
    }

    #[test]
    fn test_parse_ebird_headerless_19_col_csv() {
        let csv = "Common Kingfisher,Alcedo,atthis,2,,紫金山,32.06,118.79,12/14/2026,07:30,CN-32,CN,Stationary,1,45,N,,,\n";
        let parsed = parse_ebird_bytes(csv.as_bytes(), "ebird.csv", "t0").unwrap();
        assert_eq!(parsed.total_rows, 1);
        let r = &parsed.records[0];
        assert_eq!(r.species_cn, "普通翠鸟");
        assert_eq!(r.latin_name, "Alcedo atthis");
        assert_eq!(r.province, "江苏省");
        assert_eq!(r.start_time, "2026-12-14 07:30:00");
        assert_eq!(r.end_time, "2026-12-14 08:15:00");
        assert_eq!(r.duration_minutes, Some(45));
    }

    #[test]
    fn test_find_latest_ebird_file_in_dir() {
        let tmp = std::env::temp_dir().join(format!("pitta_ebird_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let older = tmp.join("ebird_2026_12_01.csv");
        let newer = tmp.join("MyEBirdData.csv");
        let ignored = tmp.join("notes.txt");
        std::fs::write(&older, b"a").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&newer, b"b").unwrap();
        std::fs::write(&ignored, b"c").unwrap();
        let found = find_latest_ebird_file_in_dir(&tmp).unwrap();
        assert_eq!(found, Some(newer));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
