//! 中国观鸟记录中心原生 OOXML `.xlsx` 导出。
//!
//! 特性：
//! - 纯 Rust 生成标准 OOXML `.xlsx`（`flate2` DEFLATE + IEEE 802.3 CRC-32 最小 ZIP 写入器，零新增外部依赖）；
//! - 字符串统一写入 `xl/sharedStrings.xml`（单元格 `t="s"`），绝不使用 `inlineStr`，
//!   兼容 Microsoft Excel、WPS Office、微信文件预览及本模块 `records/import.rs` 的原生 XLSX 解析器；
//! - 物种名经编译期内嵌 `species::index()` 归一化，按 `(日期, 地点, 物种)` 聚合；
//! - 支持开启 `fuzz_sensitive_coords` 对国家一/二级重点保护及 IUCN 受威胁鸟种自动按 `0.1°` 网格模糊经纬度。

use std::collections::HashMap;
use std::io::Write as _;
use std::path::Path;

use flate2::Compression;
use flate2::write::DeflateEncoder;

use super::export::{self, ExportRow, ExportScope, Observation, TripChecklistMeta, TripSpeciesItem};
use super::geo;
use super::species;

const HEADERS: [&str; 10] = [
    "中文名",
    "拉丁学名",
    "数量",
    "观测日期",
    "省份",
    "城市",
    "观测地点",
    "纬度",
    "经度",
    "备注",
];

/// 按 `(日期, 地点, 物种)` 聚合并导出中国观鸟记录中心原生 `.xlsx` 文件，返回写出的数据记录行数（不含表头）。
pub fn export_birdreport_xlsx_to_file(
    observations: &[Observation],
    scope: ExportScope,
    fuzz_sensitive_coords: bool,
    dest: &Path,
) -> Result<usize, String> {
    let (bytes, row_count) =
        build_birdreport_xlsx_bytes(observations, scope, fuzz_sensitive_coords)?;
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建导出目录失败 ({}): {e}", parent.display()))?;
    }
    std::fs::write(dest, bytes)
        .map_err(|e| format!("写入 XLSX 文件失败 ({}): {e}", dest.display()))?;
    Ok(row_count)
}

/// 构建中国观鸟记录中心原生 `.xlsx` 字节流，返回 `(xlsx_bytes, 数据记录行数)`。
pub fn build_birdreport_xlsx_bytes(
    observations: &[Observation],
    scope: ExportScope,
    fuzz_sensitive_coords: bool,
) -> Result<(Vec<u8>, usize), String> {
    let rows = export::build_export_rows_with_options(observations, scope, fuzz_sensitive_coords);
    build_birdreport_xlsx_from_rows(&rows)
}

/// 基于单次行程元数据和已勾选物种列表生成中国观鸟记录中心原生 `.xlsx` 文件。
pub fn export_trip_birdreport_xlsx_to_file(
    meta: &TripChecklistMeta,
    items: &[TripSpeciesItem],
    dest: &Path,
) -> Result<usize, String> {
    let rows: Vec<ExportRow> = export::build_trip_export_rows(meta, items)
        .into_iter()
        .map(|tr| tr.row)
        .collect();
    let (bytes, row_count) = build_birdreport_xlsx_from_rows(&rows)?;
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建导出目录失败 ({}): {e}", parent.display()))?;
    }
    std::fs::write(dest, bytes)
        .map_err(|e| format!("写入 XLSX 文件失败 ({}): {e}", dest.display()))?;
    Ok(row_count)
}

fn build_birdreport_xlsx_from_rows(rows: &[ExportRow]) -> Result<(Vec<u8>, usize), String> {
    let idx = species::index();

    let mut sst = SharedStrings::default();
    let mut sheet_rows_xml = String::with_capacity(512 + rows.len() * 256);

    // 第 1 行：表头
    sheet_rows_xml.push_str("<row r=\"1\">");
    for (col_idx, title) in HEADERS.iter().enumerate() {
        let ss_id = sst.intern(title);
        let col = col_letter(col_idx);
        sheet_rows_xml.push_str(&format!("<c r=\"{col}1\" t=\"s\"><v>{ss_id}</v></c>"));
    }
    sheet_rows_xml.push_str("</row>");

    // 第 2..N+1 行：聚合后的观测记录
    for (i, r) in rows.iter().enumerate() {
        let excel_row = i + 2;
        let (norm_cn, norm_sci, _norm_en, matched) =
            idx.normalize(&r.species_cn, &r.species_sci, &r.species_en);
        let cn = if matched && !norm_cn.is_empty() {
            norm_cn
        } else if !r.species_cn.trim().is_empty() {
            r.species_cn.trim().to_string()
        } else {
            r.species_sci.trim().to_string()
        };
        let sci = if matched && !norm_sci.is_empty() {
            norm_sci
        } else {
            r.species_sci.trim().to_string()
        };
        let city = if !r.city.trim().is_empty() {
            r.city.trim().to_string()
        } else {
            geo::parse_admin_location(Some(&r.location_name), Some(&r.province), None)
                .city
                .unwrap_or_default()
        };

        sheet_rows_xml.push_str(&format!("<row r=\"{excel_row}\">"));
        push_str_cell(&mut sheet_rows_xml, &mut sst, 0, excel_row, &cn);
        push_str_cell(&mut sheet_rows_xml, &mut sst, 1, excel_row, &sci);
        push_num_cell(
            &mut sheet_rows_xml,
            2,
            excel_row,
            &r.count.max(1).to_string(),
        );
        push_str_cell(&mut sheet_rows_xml, &mut sst, 3, excel_row, &r.date);
        push_str_cell(&mut sheet_rows_xml, &mut sst, 4, excel_row, &r.province);
        push_str_cell(&mut sheet_rows_xml, &mut sst, 5, excel_row, &city);
        push_str_cell(
            &mut sheet_rows_xml,
            &mut sst,
            6,
            excel_row,
            &r.location_name,
        );
        if let Some(lat) = r.lat.filter(|v| v.is_finite()) {
            push_num_cell(&mut sheet_rows_xml, 7, excel_row, &fmt_xlsx_coord(lat));
        }
        if let Some(lon) = r.lon.filter(|v| v.is_finite()) {
            push_num_cell(&mut sheet_rows_xml, 8, excel_row, &fmt_xlsx_coord(lon));
        }
        if let Some(note) = r.note.as_deref() {
            push_str_cell(&mut sheet_rows_xml, &mut sst, 9, excel_row, note);
        }
        sheet_rows_xml.push_str("</row>");
    }

    let last_row = rows.len() + 1;
    let sheet_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <dimension ref=\"A1:J{last_row}\"/>\
         <sheetData>{sheet_rows_xml}</sheetData>\
         </worksheet>"
    );
    let shared_strings_xml = sst.to_xml();

    let entries: [(&str, &[u8]); 7] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
        ("xl/workbook.xml", WORKBOOK_XML.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS_XML.as_bytes()),
        ("xl/styles.xml", STYLES_XML.as_bytes()),
        ("xl/sharedStrings.xml", shared_strings_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ];

    let zip_bytes = write_minimal_zip(&entries)?;
    Ok((zip_bytes, rows.len()))
}

const CONTENT_TYPES_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>\
</Types>";

const ROOT_RELS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
</Relationships>";

const WORKBOOK_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
<sheets><sheet name=\"观鸟记录\" sheetId=\"1\" r:id=\"rId1\"/></sheets>\
</workbook>";

const WORKBOOK_RELS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>\
</Relationships>";

const STYLES_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>\
<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>\
<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
<cellXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/></cellXfs>\
</styleSheet>";

#[derive(Default)]
struct SharedStrings {
    by_text: HashMap<String, usize>,
    items: Vec<String>,
    total_refs: usize,
}

impl SharedStrings {
    fn intern(&mut self, raw: &str) -> usize {
        let cleaned = sanitize_xml_text(raw);
        self.total_refs += 1;
        if let Some(&idx) = self.by_text.get(&cleaned) {
            return idx;
        }
        let idx = self.items.len();
        self.by_text.insert(cleaned.clone(), idx);
        self.items.push(cleaned);
        idx
    }

    fn to_xml(&self) -> String {
        let mut xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
             <sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"{}\" uniqueCount=\"{}\">",
            self.total_refs,
            self.items.len()
        );
        for item in &self.items {
            let preserve_space = item.starts_with(char::is_whitespace)
                || item.ends_with(char::is_whitespace)
                || item.contains('\n');
            if preserve_space {
                xml.push_str("<si><t xml:space=\"preserve\">");
            } else {
                xml.push_str("<si><t>");
            }
            xml.push_str(&escape_xml(item));
            xml.push_str("</t></si>");
        }
        xml.push_str("</sst>");
        xml
    }
}

fn push_str_cell(
    out: &mut String,
    sst: &mut SharedStrings,
    col_idx: usize,
    row_num: usize,
    val: &str,
) {
    if val.is_empty() {
        return;
    }
    let ss_id = sst.intern(val);
    let col = col_letter(col_idx);
    out.push_str(&format!("<c r=\"{col}{row_num}\" t=\"s\"><v>{ss_id}</v></c>"));
}

fn push_num_cell(out: &mut String, col_idx: usize, row_num: usize, num_text: &str) {
    let col = col_letter(col_idx);
    out.push_str(&format!("<c r=\"{col}{row_num}\"><v>{num_text}</v></c>"));
}

fn col_letter(col_idx: usize) -> char {
    debug_assert!(col_idx < 26);
    (b'A' + col_idx as u8) as char
}

fn fmt_xlsx_coord(v: f64) -> String {
    let mut s = format!("{:.6}", v);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".to_string();
    }
    s
}

/// 过滤 XML 1.0 非法控制字符，确保 Excel / WPS 严格解析器不会报 XML 损坏。
fn sanitize_xml_text(raw: &str) -> String {
    raw.chars()
        .filter(|&ch| {
            matches!(
                ch,
                '\u{0009}'
                    | '\u{000A}'
                    | '\u{000D}'
                    | '\u{0020}'..='\u{D7FF}'
                    | '\u{E000}'..='\u{FFFD}'
                    | '\u{10000}'..='\u{10FFFF}'
            )
        })
        .collect()
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// 计算标准 IEEE 802.3 CRC-32（ZIP 格式强校验，Excel / WPS / 微信预览必需）。
fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// 使用 `flate2` 原始 DEFLATE 编码生成标准 PKZIP 归档。
fn write_minimal_zip(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    const DOS_DATE_1980_01_01: u16 = 0x0021;
    const DOS_TIME_ZERO: u16 = 0x0000;

    let mut out = Vec::with_capacity(4096);
    let mut cd = Vec::with_capacity(512);

    for &(name, data) in entries {
        let local_offset = u32::try_from(out.len()).map_err(|_| "XLSX 归档超过 4GiB 上限")?;
        let uncomp_len = u32::try_from(data.len()).map_err(|_| "XLSX 单条目超过 4GiB 上限")?;
        let crc = crc32_ieee(data);

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(data)
            .map_err(|e| format!("压缩 XLSX 条目 {name} 失败: {e}"))?;
        let compressed = encoder
            .finish()
            .map_err(|e| format!("完成压缩 XLSX 条目 {name} 失败: {e}"))?;
        let comp_len =
            u32::try_from(compressed.len()).map_err(|_| "XLSX 压缩条目超过 4GiB 上限")?;

        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| "ZIP 文件名过长")?;
        let flags: u16 = if name.is_ascii() { 0 } else { 0x0800 };

        // Local File Header (PK\x03\x04)
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed (2.0)
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes()); // compression method: DEFLATE
        out.extend_from_slice(&DOS_TIME_ZERO.to_le_bytes());
        out.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra field length
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        // Central Directory File Header (PK\x01\x02)
        cd.extend_from_slice(b"PK\x01\x02");
        cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&flags.to_le_bytes());
        cd.extend_from_slice(&8u16.to_le_bytes()); // method: DEFLATE
        cd.extend_from_slice(&DOS_TIME_ZERO.to_le_bytes());
        cd.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&comp_len.to_le_bytes());
        cd.extend_from_slice(&uncomp_len.to_le_bytes());
        cd.extend_from_slice(&name_len.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra length
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment length
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        cd.extend_from_slice(&0u16.to_le_bytes()); // internal file attrs
        cd.extend_from_slice(&0u32.to_le_bytes()); // external file attrs
        cd.extend_from_slice(&local_offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).map_err(|_| "XLSX 中央目录偏移越界")?;
    let cd_size = u32::try_from(cd.len()).map_err(|_| "XLSX 中央目录大小越界")?;
    let entry_count = u16::try_from(entries.len()).map_err(|_| "XLSX 条目过多")?;

    out.extend_from_slice(&cd);
    // End of Central Directory Record (PK\x05\x06)
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // disk with central dir
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::import::{
        ChecklistSource, ChecklistSourceHint, parse_checklist_bytes, parse_checklist_file,
    };

    fn make_obs(
        rel_path: &str,
        cn: &str,
        sci: &str,
        observed_at: &str,
        location_name: &str,
        lat: f64,
        lng: f64,
        note: Option<&str>,
    ) -> Observation {
        Observation {
            folder: Some("/photos/trip".to_string()),
            rel_path: rel_path.to_string(),
            subject_index: Some(0),
            sci_name: sci.to_string(),
            zh_name: if cn.is_empty() {
                None
            } else {
                Some(cn.to_string())
            },
            observed_at: Some(observed_at.to_string()),
            taken_at: None,
            modified_at: None,
            lat: Some(lat),
            lng: Some(lng),
            location_name: Some(location_name.to_string()),
            notes: note.map(str::to_string),
            province: None,
            city: None,
            district: None,
        }
    }

    #[test]
    fn test_crc32_ieee_standard_vector() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn test_export_birdreport_xlsx_uses_shared_strings_and_roundtrips_via_import() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("birdreport_export.xlsx");

        let observations = vec![
            // 同日同地同种（一条仅学名、一条带中文名）应归一化合并为 1 行，数量 = 2
            make_obs(
                "01.jpg",
                "普通翠鸟",
                "",
                "2026:12:14 07:30:00",
                "江苏省 南京市 玄武区 玄武湖公园",
                32.0715,
                118.7982,
                Some("荷塘雄鸟 & <悬停>"),
            ),
            make_obs(
                "02.jpg",
                "",
                "Alcedo atthis",
                "2026:12:14 07:42:00",
                "江苏省 南京市 玄武区 玄武湖公园",
                32.0715,
                118.7982,
                None,
            ),
            // 国家一级保护物种：开启 fuzz_sensitive_coords=true 后经纬度模糊到 0.1°，小地名收敛至省市级
            make_obs(
                "03.jpg",
                "黑脸琵鹭",
                "Platalea minor",
                "2026:12:15 09:10:00",
                "江苏省 盐城市 亭湖区 珍禽保护区核心滩涂",
                33.5842,
                120.4927,
                Some("滩涂觅食"),
            ),
        ];

        let written =
            export_birdreport_xlsx_to_file(&observations, ExportScope::All, true, &dest).unwrap();
        assert_eq!(written, 2);
        assert!(dest.is_file());

        // 校验 ZIP 头与内部不使用 inlineStr、确实生成了 sharedStrings.xml
        let raw_bytes = std::fs::read(&dest).unwrap();
        assert_eq!(&raw_bytes[0..4], b"PK\x03\x04");
        let (built_bytes, count2) =
            build_birdreport_xlsx_bytes(&observations, ExportScope::All, true).unwrap();
        assert_eq!(count2, 2);
        assert!(!String::from_utf8_lossy(&built_bytes).contains("inlineStr"));

        // 用 records/import.rs 直接解析往返校验！
        let parsed = parse_checklist_file(&dest, ChecklistSourceHint::Auto).unwrap();
        assert_eq!(parsed.source, ChecklistSource::BirdReport);
        assert_eq!(parsed.invalid_rows, 0);
        assert_eq!(parsed.sightings.len(), 2);

        let kf = parsed
            .sightings
            .iter()
            .find(|s| s.latin_name == "Alcedo atthis")
            .expect("应解析出归一化后的普通翠鸟");
        assert_eq!(kf.species_cn, "普通翠鸟");
        assert_eq!(kf.count, 2);
        assert_eq!(kf.obs_date, "2026-12-14");
        assert_eq!(kf.province, "江苏省");
        assert_eq!(kf.lat, Some(32.0715));
        assert_eq!(kf.lon, Some(118.7982));
        assert_eq!(kf.note, "荷塘雄鸟 & <悬停>");

        let spoonbill = parsed
            .sightings
            .iter()
            .find(|s| s.latin_name == "Platalea minor")
            .expect("应解析出黑脸琵鹭");
        assert_eq!(spoonbill.species_cn, "黑脸琵鹭");
        assert_eq!(spoonbill.count, 1);
        assert_eq!(spoonbill.obs_date, "2026-12-15");
        assert_eq!(spoonbill.province, "江苏省");
        // 敏感种坐标已模糊至 0.1° 网格：(33.5842 -> 33.6, 120.4927 -> 120.5)，且不含核心滩涂小地名
        assert_eq!(spoonbill.lat, Some(33.6));
        assert_eq!(spoonbill.lon, Some(120.5));
        assert_eq!(spoonbill.location_name, "江苏省 盐城市");
        assert!(!spoonbill.location_name.contains("核心滩涂"));

        // 关闭脱敏时应保留精确经纬度与完整地点
        let (unfuzzed_bytes, _) =
            build_birdreport_xlsx_bytes(&observations, ExportScope::All, false).unwrap();
        let parsed_raw =
            parse_checklist_bytes(&unfuzzed_bytes, "raw.xlsx", ChecklistSourceHint::Auto).unwrap();
        let raw_sp = parsed_raw
            .sightings
            .iter()
            .find(|s| s.latin_name == "Platalea minor")
            .unwrap();
        assert_eq!(raw_sp.lat, Some(33.5842));
        assert_eq!(raw_sp.lon, Some(120.4927));
        assert!(raw_sp.location_name.contains("核心滩涂"));
    }
}
