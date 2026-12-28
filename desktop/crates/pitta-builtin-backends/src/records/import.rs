//! 历史观鸟记录台账解析：支持 eBird / 中国观鸟记录中心 CSV、TSV、HTML 表格 XLS、原生 XLSX。
//! 物种名归一化使用编译期内嵌名录，不依赖宿主数据库。

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::Path;

use chrono::{Datelike as _, Duration, NaiveDate};
use flate2::read::DeflateDecoder;
use thiserror::Error;

use super::geo;
use super::species;

#[derive(Error, Debug)]
pub enum ImportRecordError {
    #[error("读取文件失败: {0}")]
    Io(#[from] std::io::Error),
    #[error("文件为空或未解析到有效表格行")]
    EmptyFile,
    #[error(
        "无法识别观鸟清单格式（请确认是 eBird 或中国观鸟记录中心导出的 CSV / XLSX / XLS 文件）"
    )]
    UnrecognizedFormat,
    #[error("解析 XLSX 工作簿失败: {0}")]
    InvalidXlsx(String),
    #[error("文件超过大小上限（最大 {} MiB）", IMPORT_FILE_MAX_BYTES / (1024 * 1024))]
    FileTooLarge,
}

const IMPORT_FILE_MAX_BYTES: usize = 32 * 1024 * 1024;
const XLSX_ENTRY_MAX_BYTES: usize = 32 * 1024 * 1024;
const XLSX_TOTAL_MAX_BYTES: usize = 64 * 1024 * 1024;
const XLSX_MAX_ZIP_ENTRIES: usize = 128;
const XLSX_MAX_ROWS: usize = 200_000;
const XLSX_HARD_MAX_COLUMNS: usize = 128;
const XLSX_HEADER_COL_SLACK: usize = 4;
const XLSX_MAX_TOTAL_CELLS: usize = 4_000_000;
const XLSX_MAX_SHARED_STRINGS: usize = 500_000;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChecklistSourceHint {
    #[default]
    Auto,
    Ebird,
    BirdReport,
}

impl ChecklistSourceHint {
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "ebird" => Self::Ebird,
            "birdreport" => Self::BirdReport,
            _ => Self::Auto,
        }
    }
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
    pub normalized: bool,
    pub obs_date: String,
    pub count: u32,
    pub province: String,
    pub location_name: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub submission_id: String,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct ParsedChecklist {
    pub source: ChecklistSource,
    pub file_name: String,
    #[allow(dead_code)]
    pub total_rows_read: usize,
    pub invalid_rows: usize,
    pub sightings: Vec<ParsedSighting>,
    pub matched_species_rows: usize,
    pub unmatched_species_rows: usize,
    pub unique_species: usize,
    pub warnings: Vec<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportRowStatus {
    New,
    DuplicateImported,
    CoveredByPhoto,
}

impl ImportRowStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::New => "新增",
            Self::DuplicateImported => "重复",
            Self::CoveredByPhoto => "照片已有",
        }
    }
}

#[allow(dead_code)]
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
    pub sample_rows: Vec<(ParsedSighting, ImportRowStatus)>,
    pub warnings: Vec<String>,
}

/// 本地批内去重预览（不依赖宿主数据库）。
pub fn preview_local(parsed: &ParsedChecklist) -> ImportPreview {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut new_count = 0usize;
    let mut dup_count = 0usize;
    let mut sample_rows = Vec::with_capacity(parsed.sightings.len().min(60));
    for s in &parsed.sightings {
        let status = if !seen.insert(s.dedup_key.as_str()) {
            dup_count += 1;
            ImportRowStatus::DuplicateImported
        } else {
            new_count += 1;
            ImportRowStatus::New
        };
        if sample_rows.len() < 60 {
            sample_rows.push((s.clone(), status));
        }
    }
    ImportPreview {
        source: parsed.source,
        file_name: parsed.file_name.clone(),
        total_parsed: parsed.sightings.len(),
        invalid_rows: parsed.invalid_rows,
        new_count,
        duplicate_imported_count: dup_count,
        photo_overlap_count: 0,
        matched_species_rows: parsed.matched_species_rows,
        unmatched_species_rows: parsed.unmatched_species_rows,
        unique_species: parsed.unique_species,
        sample_rows,
        warnings: parsed.warnings.clone(),
    }
}

pub fn parse_checklist_file(
    path: &Path,
    hint: ChecklistSourceHint,
) -> Result<ParsedChecklist, ImportRecordError> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(ImportRecordError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "仅支持读取普通文件（拒绝目录、管道或设备文件）",
        )));
    }
    if meta.len() > IMPORT_FILE_MAX_BYTES as u64 {
        return Err(ImportRecordError::FileTooLarge);
    }
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(IMPORT_FILE_MAX_BYTES));
    file.take(IMPORT_FILE_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > IMPORT_FILE_MAX_BYTES {
        return Err(ImportRecordError::FileTooLarge);
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    parse_checklist_bytes(&bytes, &file_name, hint)
}

pub fn parse_checklist_bytes(
    bytes: &[u8],
    file_name: &str,
    hint: ChecklistSourceHint,
) -> Result<ParsedChecklist, ImportRecordError> {
    if bytes.is_empty() {
        return Err(ImportRecordError::EmptyFile);
    }
    if bytes.len() > IMPORT_FILE_MAX_BYTES {
        return Err(ImportRecordError::FileTooLarge);
    }
    let rows = extract_table_rows(bytes, file_name)?;
    if rows.is_empty() {
        return Err(ImportRecordError::EmptyFile);
    }
    parse_table_rows(rows, file_name, hint)
}

fn extract_table_rows(
    bytes: &[u8],
    file_name: &str,
) -> Result<Vec<Vec<String>>, ImportRecordError> {
    if bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04" {
        return parse_xlsx_bytes(bytes);
    }
    let ext_lower = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if bytes.len() >= 8 && &bytes[0..8] == b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1" {
        return Err(ImportRecordError::InvalidXlsx(
            "检测到旧版二进制 Excel (.xls) 文件，请在 Excel / WPS 中另存为 .xlsx 或 .csv 后再导入"
                .to_string(),
        ));
    }
    let text = decode_text_bytes(bytes);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if (ext_lower == "xls" || ext_lower == "html" || ext_lower == "htm" || trimmed.starts_with('<'))
        && (trimmed.to_ascii_lowercase().contains("<table")
            || trimmed.to_ascii_lowercase().contains("<tr"))
    {
        let rows = parse_html_table(trimmed);
        if !rows.is_empty() {
            return Ok(rows);
        }
    }
    let delimiter = detect_delimiter(trimmed);
    Ok(parse_delimited_csv(trimmed, delimiter))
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

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

struct ZipEntryRef {
    lower_name: String,
    name: String,
    method: u16,
    comp_size: usize,
    local_off: usize,
}

fn read_zip_entries(bytes: &[u8]) -> Result<HashMap<String, Vec<u8>>, ImportRecordError> {
    read_zip_entries_with_limits(
        bytes,
        XLSX_MAX_ZIP_ENTRIES,
        XLSX_ENTRY_MAX_BYTES,
        XLSX_TOTAL_MAX_BYTES,
    )
}

fn read_zip_entries_with_limits(
    bytes: &[u8],
    max_entries: usize,
    entry_max_bytes: usize,
    total_max_bytes: usize,
) -> Result<HashMap<String, Vec<u8>>, ImportRecordError> {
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

    // 第一遍仅扫描目录项（不解压）：限制条目总数并选定唯一目标工作表与 sharedStrings。
    let mut shared_strings_ref: Option<ZipEntryRef> = None;
    let mut target_sheet_ref: Option<ZipEntryRef> = None;
    let mut entry_count = 0usize;
    let mut pos = cd_offset;
    while pos + 46 <= cd_end {
        if &bytes[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        entry_count += 1;
        if entry_count > max_entries {
            return Err(ImportRecordError::InvalidXlsx(format!(
                "ZIP 条目数超过上限 ({max_entries})"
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

        let lower_name = name.to_ascii_lowercase();
        if lower_name == "xl/sharedstrings.xml" {
            shared_strings_ref = Some(ZipEntryRef {
                lower_name,
                name,
                method,
                comp_size,
                local_off,
            });
        } else if lower_name.starts_with("xl/worksheets/sheet") && lower_name.ends_with(".xml") {
            let replace = match target_sheet_ref.as_ref() {
                None => true,
                Some(cur) => {
                    if cur.lower_name == "xl/worksheets/sheet1.xml" {
                        false
                    } else if lower_name == "xl/worksheets/sheet1.xml" {
                        true
                    } else {
                        lower_name < cur.lower_name
                    }
                }
            };
            if replace {
                target_sheet_ref = Some(ZipEntryRef {
                    lower_name,
                    name,
                    method,
                    comp_size,
                    local_off,
                });
            }
        }
    }

    // 第二遍仅解压 sharedStrings（如有）与选中的单个工作表，严格控制总解压字节数。
    let mut entries = HashMap::new();
    let mut total_decompressed = 0usize;
    for entry in shared_strings_ref.into_iter().chain(target_sheet_ref) {
        if entry.local_off + 30 > bytes.len()
            || &bytes[entry.local_off..entry.local_off + 4] != b"PK\x03\x04"
        {
            return Err(ImportRecordError::InvalidXlsx(format!(
                "ZIP 条目 {} 的本地文件头损坏或越界",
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
            return Err(ImportRecordError::InvalidXlsx(format!(
                "ZIP 条目 {} 数据越界",
                entry.name
            )));
        };
        let remaining = total_max_bytes.saturating_sub(total_decompressed);
        let limit = entry_max_bytes.min(remaining);
        let raw_slice = &bytes[data_start..data_end];
        let decoded = decode_zip_entry(entry.method, raw_slice, limit)?;
        total_decompressed = total_decompressed.saturating_add(decoded.len());
        if total_decompressed > total_max_bytes {
            return Err(ImportRecordError::InvalidXlsx(format!(
                "ZIP 总解压大小超过上限 {} 字节",
                total_max_bytes
            )));
        }
        entries.insert(entry.lower_name, decoded);
    }
    Ok(entries)
}

fn decode_zip_entry(
    method: u16,
    raw_slice: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, ImportRecordError> {
    match method {
        0 => {
            if raw_slice.len() > max_bytes {
                return Err(ImportRecordError::InvalidXlsx(format!(
                    "ZIP 条目未压缩大小 {} 字节超过上限 {} 字节",
                    raw_slice.len(),
                    max_bytes
                )));
            }
            Ok(raw_slice.to_vec())
        }
        8 => {
            let dec = DeflateDecoder::new(raw_slice);
            let mut out = Vec::new();
            dec.take(max_bytes as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| ImportRecordError::InvalidXlsx(format!("解压失败: {e}")))?;
            if out.len() > max_bytes {
                return Err(ImportRecordError::InvalidXlsx(format!(
                    "ZIP 条目解压后大小超过上限 {} 字节",
                    max_bytes
                )));
            }
            Ok(out)
        }
        other => Err(ImportRecordError::InvalidXlsx(format!(
            "不支持的 ZIP 压缩方式 {other}"
        ))),
    }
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

    parse_xlsx_sheet_xml(&String::from_utf8_lossy(sheet_xml), &shared_strings)
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    let mut strings = Vec::new();
    let mut cur = 0usize;
    while let Some(rel) = xml[cur..].find("<si") {
        if strings.len() >= XLSX_MAX_SHARED_STRINGS {
            break;
        }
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

fn parse_xlsx_sheet_xml(
    xml: &str,
    shared_strings: &[String],
) -> Result<Vec<Vec<String>>, ImportRecordError> {
    parse_xlsx_sheet_xml_with_limits(xml, shared_strings, XLSX_MAX_ROWS, XLSX_MAX_TOTAL_CELLS)
}

fn parse_xlsx_sheet_xml_with_limits(
    xml: &str,
    shared_strings: &[String],
    max_rows: usize,
    max_total_cells: usize,
) -> Result<Vec<Vec<String>>, ImportRecordError> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut col_limit = XLSX_HARD_MAX_COLUMNS;
    let mut header_detected = false;
    let mut total_cells = 0usize;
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

            let col_idx = match xml_attr(open_tag, "r") {
                Some(cell_ref) => match xlsx_col_index(cell_ref) {
                    Some(idx) if idx < col_limit => idx,
                    _ => continue,
                },
                None => {
                    if cells.len() >= col_limit {
                        continue;
                    }
                    cells.len()
                }
            };
            let cell_type = xml_attr(open_tag, "t").unwrap_or("");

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

            if value.is_empty() {
                if col_idx < cells.len() {
                    cells[col_idx].clear();
                }
                continue;
            }

            if cells.len() <= col_idx {
                cells.resize(col_idx + 1, String::new());
            }
            cells[col_idx] = value;
        }
        if cells.iter().any(|c| !c.trim().is_empty()) {
            if rows.len() >= max_rows {
                return Err(ImportRecordError::InvalidXlsx(format!(
                    "工作表行数超过上限 ({max_rows})"
                )));
            }
            if !header_detected && rows.len() < 5 {
                if let Some((_, cols, has_header)) =
                    detect_header_and_source(&cells, ChecklistSourceHint::Auto)
                {
                    let max_col = cols.max_col().unwrap_or(cells.len().saturating_sub(1));
                    let needed = if has_header {
                        max_col + 1
                    } else {
                        (max_col + 1).max(19)
                    };
                    col_limit = (needed + XLSX_HEADER_COL_SLACK).min(XLSX_HARD_MAX_COLUMNS);
                    header_detected = true;
                }
            }
            total_cells = total_cells.saturating_add(cells.len());
            if total_cells > max_total_cells {
                return Err(ImportRecordError::InvalidXlsx(format!(
                    "工作表单元格总数超过上限 ({max_total_cells})"
                )));
            }
            rows.push(cells);
        }
    }
    Ok(rows)
}

const XLSX_MAX_COLUMNS: usize = 16_384;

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

impl ColumnMap {
    fn max_col(&self) -> Option<usize> {
        [
            self.submission_id,
            self.common_en,
            self.species_cn,
            self.scientific,
            self.genus,
            self.species_epithet,
            self.count,
            self.date,
            self.province,
            self.city,
            self.district,
            self.location,
            self.lat,
            self.lon,
            self.note,
        ]
        .into_iter()
        .flatten()
        .max()
    }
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
) -> Result<ParsedChecklist, ImportRecordError> {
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

    let normalizer = species::index();
    let mut sightings = Vec::with_capacity(data_rows.len());
    let mut invalid_rows = 0usize;
    let mut matched_species_rows = 0usize;
    let mut unmatched_species_rows = 0usize;
    let mut unique_species_set = HashSet::new();
    let mut warnings = Vec::new();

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
        let (lat, lon) = match (raw_lat, raw_lon) {
            (Some(la), Some(lo)) if !(la.abs() < 1e-9 && lo.abs() < 1e-9) => (Some(la), Some(lo)),
            _ => (None, None),
        };

        let raw_prov = cell(row, cols.province);
        let raw_city = cell(row, cols.city);
        let raw_district = cell(row, cols.district);
        let raw_loc = cell(row, cols.location);

        let province = geo::province_by_name_or_code(raw_prov)
            .map(|p| p.name.to_string())
            .unwrap_or_else(|| raw_prov.to_string());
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
            submission_id,
            note,
        });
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

pub fn has_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF))
}

fn build_location_label(province: &str, city: &str, district: &str, spot: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in [province, city, district, spot] {
        let t = seg.trim();
        if t.is_empty() {
            continue;
        }
        if parts.iter().any(|&p| p == t || p.contains(t)) {
            continue;
        }
        parts.retain(|&p| !t.contains(p));
        parts.push(t);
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

/// 宽松解析 eBird / 中国观鸟记录中心 / Excel 序列号日期 → YYYY-MM-DD。
pub fn parse_flexible_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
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
    let d = NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)?;
    Some(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ebird_my_data_csv() -> &'static str {
        "Submission ID,Common Name,Scientific Name,Count,State/Province,County,Location,Latitude,Longitude,Date,Time,Protocol,Observation Details\nS1,White-headed Duck,Oxyura leucocephala,3,CN-32,南京市,紫金山,32.06,118.79,2026-12-14,07:30,Stationary,看到 3 只\n"
    }

    fn sample_birdreport_csv() -> &'static str {
        "\u{feff}观测日期,鸟类名称,拉丁名,数量,省份,市,区县,观测地点,纬度,经度,备注\n2026-12-14,乌鸫,Turdus merula,2,江苏省,南京市,玄武区,紫金山,32.06,118.79,\n"
    }

    #[test]
    fn test_parse_ebird_my_data_csv() {
        let parsed = parse_checklist_bytes(
            sample_ebird_my_data_csv().as_bytes(),
            "MyEBirdData.csv",
            ChecklistSourceHint::Auto,
        )
        .unwrap();
        assert_eq!(parsed.source, ChecklistSource::Ebird);
        assert_eq!(parsed.sightings.len(), 1);
        let s = &parsed.sightings[0];
        assert_eq!(s.obs_date, "2026-12-14");
        assert_eq!(s.latin_name, "Oxyura leucocephala");
        assert_eq!(s.count, 3);
        assert_eq!(s.province, "江苏省");
        assert_eq!(s.lat, Some(32.06));
    }

    #[test]
    fn test_parse_birdreport_csv() {
        let parsed = parse_checklist_bytes(
            sample_birdreport_csv().as_bytes(),
            "birdreport.csv",
            ChecklistSourceHint::Auto,
        )
        .unwrap();
        assert_eq!(parsed.source, ChecklistSource::BirdReport);
        assert_eq!(parsed.sightings.len(), 1);
        assert_eq!(parsed.sightings[0].latin_name, "Turdus merula");
        assert_eq!(parsed.sightings[0].count, 2);
    }

    #[test]
    fn test_parse_ebird_record_format_headerless_roundtrip() {
        let csv = "White-headed Duck,Oxyura,leucocephala,3,,紫金山,32.06,118.79,12/14/2026,07:30,CN-32,CN,Stationary,1,45,N,,,\n";
        let parsed =
            parse_checklist_bytes(csv.as_bytes(), "ebird.csv", ChecklistSourceHint::Auto).unwrap();
        assert_eq!(parsed.source, ChecklistSource::Ebird);
        assert_eq!(parsed.sightings.len(), 1);
        assert_eq!(parsed.sightings[0].obs_date, "2026-12-14");
        assert_eq!(parsed.sightings[0].latin_name, "Oxyura leucocephala");
        assert_eq!(parsed.sightings[0].location_name, "江苏省 紫金山");
        assert_eq!(parsed.sightings[0].count, 3);
    }

    #[test]
    fn test_preview_local_marks_duplicates() {
        let csv = "观测日期,中文名,拉丁名,数量,观测点名称\n2026-12-14,乌鸫,Turdus merula,2,紫金山\n2026-12-14,乌鸫,Turdus merula,1,紫金山\n";
        let parsed =
            parse_checklist_bytes(csv.as_bytes(), "br.csv", ChecklistSourceHint::Auto).unwrap();
        let preview = preview_local(&parsed);
        assert_eq!(preview.new_count, 1);
        assert_eq!(preview.duplicate_imported_count, 1);
        assert_eq!(preview.sample_rows[1].1, ImportRowStatus::DuplicateImported);
    }

    #[test]
    fn test_parse_flexible_date_variants() {
        assert_eq!(parse_flexible_date("2026-12-14"), Some("2026-12-14".into()));
        assert_eq!(parse_flexible_date("12/14/2026"), Some("2026-12-14".into()));
        assert_eq!(
            parse_flexible_date("2025年5月12日"),
            Some("2025-05-12".into())
        );
        assert_eq!(parse_flexible_date("bad"), None);
    }

    #[test]
    fn test_build_location_label_dedups_without_dropping_province() {
        assert_eq!(
            build_location_label("江苏省", "南京市", "玄武区", "南京市 玄武区 紫金山"),
            "江苏省 南京市 玄武区 紫金山"
        );
        assert_eq!(
            build_location_label("江苏省", "江苏省 南京市", "玄武区", "玄武区 紫金山"),
            "江苏省 南京市 玄武区 紫金山"
        );
        assert_eq!(
            build_location_label("江苏省", "", "", "紫金山"),
            "江苏省 紫金山"
        );
    }

    #[test]
    fn test_zip_entry_oversize_returns_error_instead_of_truncating() {
        let stored = decode_zip_entry(0, b"12345678", 4);
        assert!(stored.is_err());
        assert!(stored.unwrap_err().to_string().contains("超过上限"));

        use flate2::Compression;
        use flate2::write::DeflateEncoder;
        use std::io::Write as _;
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(b"hello world hello world hello world")
            .unwrap();
        let compressed = encoder.finish().unwrap();
        let inflated = decode_zip_entry(8, &compressed, 8);
        assert!(inflated.is_err());
        assert!(inflated.unwrap_err().to_string().contains("超过上限"));
    }

    fn build_test_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::DeflateEncoder;
        use std::io::Write as _;

        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data, deflate) in entries {
            let local_off = out.len() as u32;
            let (method, payload): (u16, Vec<u8>) = if *deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };
            let name_bytes = name.as_bytes();
            let comp_len = payload.len() as u32;
            let uncomp_len = data.len() as u32;

            // Local file header
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes()); // version
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&uncomp_len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            // Central directory header
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&uncomp_len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        let count = entries.len() as u16;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn test_xlsx_sparse_column_xfd_bomb_is_ignored_without_oom() {
        let mut xml = String::from(
            r#"<worksheet><sheetData>
            <row r="1">
                <c r="A1" t="inlineStr"><is><t>观测日期</t></is></c>
                <c r="B1" t="inlineStr"><is><t>中文名</t></is></c>
                <c r="C1" t="inlineStr"><is><t>拉丁名</t></is></c>
                <c r="D1" t="inlineStr"><is><t>数量</t></is></c>
                <c r="E1" t="inlineStr"><is><t>观测点名称</t></is></c>
                <c r="XFD1" t="inlineStr"><is><t>BOMB</t></is></c>
            </row>"#,
        );
        for i in 2..=200 {
            xml.push_str(&format!(
                r#"<row r="{i}">
                    <c r="A{i}" t="inlineStr"><is><t>2026-12-14</t></is></c>
                    <c r="B{i}" t="inlineStr"><is><t>乌鸫</t></is></c>
                    <c r="C{i}" t="inlineStr"><is><t>Turdus merula</t></is></c>
                    <c r="D{i}"><v>1</v></c>
                    <c r="E{i}" t="inlineStr"><is><t>紫金山</t></is></c>
                    <c r="CZ{i}" t="inlineStr"><is><t>OUTSIDE_HEADER</t></is></c>
                    <c r="XFD{i}" t="inlineStr"><is><t>BOMB</t></is></c>
                </row>"#
            ));
        }
        xml.push_str("</sheetData></worksheet>");
        let rows = parse_xlsx_sheet_xml(&xml, &[]).unwrap();
        assert_eq!(rows.len(), 200);
        // 每一行长度都不应膨胀到 XFD（16384）甚至 CZ（104）
        for row in &rows {
            assert!(
                row.len() <= 10,
                "sparse col should not bloat row: len={}",
                row.len()
            );
        }
        let parsed = parse_table_rows(rows, "bomb.xlsx", ChecklistSourceHint::Auto).unwrap();
        assert_eq!(parsed.sightings.len(), 199);
    }

    #[test]
    fn test_xlsx_row_cap_rejects_oversize_sheet() {
        let mut xml = String::from("<worksheet><sheetData>");
        for i in 1..=12 {
            xml.push_str(&format!(
                r#"<row r="{i}"><c r="A{i}" t="inlineStr"><is><t>x</t></is></c></row>"#
            ));
        }
        xml.push_str("</sheetData></worksheet>");
        let err = parse_xlsx_sheet_xml_with_limits(&xml, &[], 10, 1000).unwrap_err();
        assert!(err.to_string().contains("行数超过上限"));
    }

    #[test]
    fn test_xlsx_multi_sheet_only_decompresses_target_and_enforces_caps() {
        let sheet1 = r#"<worksheet><sheetData>
            <row r="1">
                <c r="A1" t="inlineStr"><is><t>观测日期</t></is></c>
                <c r="B1" t="inlineStr"><is><t>中文名</t></is></c>
                <c r="C1" t="inlineStr"><is><t>拉丁名</t></is></c>
            </row>
            <row r="2">
                <c r="A2" t="inlineStr"><is><t>2026-12-14</t></is></c>
                <c r="B2" t="inlineStr"><is><t>乌鸫</t></is></c>
                <c r="C2" t="inlineStr"><is><t>Turdus merula</t></is></c>
            </row>
        </sheetData></worksheet>"#
            .as_bytes();
        // sheet2 是超大重复数据炸弹（远大于 total_max_bytes），但绝不应被解压
        let bomb_sheet2 = vec![b'A'; 512 * 1024];
        let zip = build_test_zip(&[
            ("xl/worksheets/sheet1.xml", sheet1, true),
            ("xl/worksheets/sheet2.xml", &bomb_sheet2, true),
        ]);
        let entries = read_zip_entries_with_limits(&zip, 16, 64 * 1024, 64 * 1024).unwrap();
        assert!(entries.contains_key("xl/worksheets/sheet1.xml"));
        assert!(!entries.contains_key("xl/worksheets/sheet2.xml"));

        // 超过条目数上限必须拒绝
        let mut many_entries: Vec<(String, Vec<u8>)> = Vec::new();
        for i in 0..10 {
            many_entries.push((format!("xl/worksheets/sheet{i}.xml"), b"x".to_vec()));
        }
        let refs: Vec<(&str, &[u8], bool)> = many_entries
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_slice(), false))
            .collect();
        let many_zip = build_test_zip(&refs);
        let err = read_zip_entries_with_limits(&many_zip, 5, 64 * 1024, 64 * 1024).unwrap_err();
        assert!(err.to_string().contains("条目数超过上限"));

        // 总解压字节上限（sharedStrings + sheet1）超过 total_max_bytes 必须拒绝
        let shared = vec![b'B'; 4000];
        let sheet_big = vec![b'C'; 4000];
        let total_zip = build_test_zip(&[
            ("xl/sharedStrings.xml", &shared, true),
            ("xl/worksheets/sheet1.xml", &sheet_big, true),
        ]);
        let err = read_zip_entries_with_limits(&total_zip, 16, 5000, 6000).unwrap_err();
        assert!(err.to_string().contains("超过上限"));
    }

    #[test]
    fn test_parse_checklist_file_rejects_directory() {
        let dir = std::env::temp_dir();
        let err = parse_checklist_file(&dir, ChecklistSourceHint::Auto).unwrap_err();
        assert!(err.to_string().contains("普通文件"));
    }
}
