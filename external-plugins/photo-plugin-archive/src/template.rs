//! 归档模板预设、占位符校验与文件名安全清洗（与宿主 template/archive_export 口径一致）。

use std::path::PathBuf;

const MAX_FILENAME_BYTES: usize = 180;

/// 归档模板预设（4 套常用观鸟归档目录/命名规范）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArchiveTemplatePreset {
    #[default]
    YearMonthSpecies,
    SpeciesDate,
    DateLocationSpecies,
    DateSpeciesSeq,
}

impl ArchiveTemplatePreset {
    pub const ALL: [Self; 4] = [
        Self::YearMonthSpecies,
        Self::SpeciesDate,
        Self::DateLocationSpecies,
        Self::DateSpeciesSeq,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::YearMonthSpecies => "year_month_species",
            Self::SpeciesDate => "species_date",
            Self::DateLocationSpecies => "date_location_species",
            Self::DateSpeciesSeq => "date_species_seq",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "year_month_species" => Some(Self::YearMonthSpecies),
            "species_date" => Some(Self::SpeciesDate),
            "date_location_species" => Some(Self::DateLocationSpecies),
            "date_species_seq" => Some(Self::DateSpeciesSeq),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::YearMonthSpecies => "年/月/鸟种",
            Self::SpeciesDate => "鸟种/日期",
            Self::DateLocationSpecies => "日期_地点/鸟种",
            Self::DateSpeciesSeq => "日期_鸟种_序号",
        }
    }

    pub fn folder_template(self) -> &'static str {
        match self {
            Self::YearMonthSpecies => "{year}/{month}/{species}",
            Self::SpeciesDate => "{species}/{date}",
            Self::DateLocationSpecies => "{date}_{location}/{species}",
            Self::DateSpeciesSeq => "",
        }
    }

    pub fn filename_template(self) -> &'static str {
        match self {
            Self::YearMonthSpecies => "{name}",
            Self::SpeciesDate => "{name}",
            Self::DateLocationSpecies => "{name}",
            Self::DateSpeciesSeq => "{date}_{species}_{seq}",
        }
    }

    pub fn display_pattern(self) -> &'static str {
        match self {
            Self::YearMonthSpecies => "{year}/{month}/{species}",
            Self::SpeciesDate => "{species}/{date}",
            Self::DateLocationSpecies => "{date}_{location}/{species}",
            Self::DateSpeciesSeq => "{date}_{species}_{seq}",
        }
    }
}

/// 校验目录与文件名归档模板的花括号平衡与占位符合法性。
pub fn validate_archive_templates(
    folder_template: &str,
    filename_template: &str,
) -> Result<(), String> {
    if folder_template.trim().is_empty() && filename_template.trim().is_empty() {
        return Err("目录模板与文件名模板不能同时为空".into());
    }
    for tpl in [folder_template, filename_template] {
        let mut rest = tpl;
        while let Some(pos) = rest.find('{') {
            if rest[..pos].contains('}') {
                return Err("模板包含多余的右花括号".into());
            }
            let after = &rest[pos + 1..];
            let Some(end) = after.find('}') else {
                return Err("模板包含未闭合的花括号".into());
            };
            let key = &after[..end];
            if !is_supported_archive_token(key) {
                return Err(format!("不支持的占位符 {{{key}}}"));
            }
            rest = &after[end + 1..];
        }
        if rest.contains('}') {
            return Err("模板包含多余的右花括号".into());
        }
    }
    Ok(())
}

pub(crate) fn is_supported_archive_token(key: &str) -> bool {
    matches!(
        key,
        "year"
            | "month"
            | "day"
            | "date"
            | "date_compact"
            | "date_dash"
            | "time"
            | "species"
            | "latin"
            | "location"
            | "province"
            | "camera"
            | "name"
            | "seq"
    ) || parse_seq_width(key).is_some()
}

pub(crate) fn parse_seq_width(key: &str) -> Option<usize> {
    let rest = key.strip_prefix("seq:")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let width: usize = rest.parse().ok()?;
    (1..=8).contains(&width).then_some(width)
}

pub(crate) struct ParsedDate<'a> {
    pub(crate) year: &'a str,
    pub(crate) month: &'a str,
    pub(crate) day: &'a str,
    pub(crate) time: Option<String>,
}

pub(crate) fn parse_date_parts(raw: Option<&str>) -> Option<ParsedDate<'_>> {
    let s = raw?.trim();
    let b = s.as_bytes();
    if s.len() < 10 || !b[..10].iter().all(|c| c.is_ascii()) {
        return None;
    }
    let year = &s[..4];
    let month = &s[5..7];
    let day = &s[8..10];
    let sep_ok = matches!(b[4], b':' | b'-' | b'/') && matches!(b[7], b':' | b'-' | b'/');
    if !(sep_ok
        && year.bytes().all(|c| c.is_ascii_digit())
        && month.bytes().all(|c| c.is_ascii_digit())
        && day.bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let time = if s.len() >= 19
        && b[10..19].iter().all(|c| c.is_ascii())
        && matches!(b[10], b' ' | b'T' | b't')
        && matches!(b[13], b':' | b'-')
        && matches!(b[16], b':' | b'-')
        && b[11..13].iter().all(|c| c.is_ascii_digit())
        && b[14..16].iter().all(|c| c.is_ascii_digit())
        && b[17..19].iter().all(|c| c.is_ascii_digit())
    {
        Some(format!("{}{}{}", &s[11..13], &s[14..16], &s[17..19]))
    } else {
        None
    };
    Some(ParsedDate {
        year,
        month,
        day,
        time,
    })
}

/// 判定首段主干是否为 Windows 保留设备名（不区分大小写，忽略首段尾部空格）。
fn is_windows_reserved_head(head: &str) -> bool {
    let trimmed = head.trim_end();
    if trimmed.is_empty() || trimmed.len() > 4 || !trimmed.is_ascii() {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    if let Some(d) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    {
        return d.len() == 1 && matches!(d.as_bytes()[0], b'1'..=b'9');
    }
    false
}

fn defang_windows_reserved_name(name: &mut String) {
    let dot_pos = name.find('.');
    let head = match dot_pos {
        Some(pos) => &name[..pos],
        None => name.as_str(),
    };
    if !is_windows_reserved_head(head) {
        return;
    }
    match dot_pos {
        Some(pos) => {
            let trimmed_head = head.trim_end().to_string();
            let rest = name[pos..].to_string();
            name.clear();
            name.push_str(&trimmed_head);
            name.push('_');
            name.push_str(&rest);
        }
        None => name.push('_'),
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 文件名清洗：去除非法字符与控制字符，折叠空白，截断并拦截 Windows 保留设备名。
pub fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_space = false;
    for c in name.chars() {
        if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
            }
            prev_space = true;
            continue;
        }
        if c.is_control() {
            continue;
        }
        prev_space = false;
        out.push(c);
    }
    if out.len() > MAX_FILENAME_BYTES {
        out.truncate(truncate_utf8_bytes(&out, MAX_FILENAME_BYTES).len());
    }
    while out.ends_with(' ') || out.ends_with('.') {
        out.pop();
    }
    defang_windows_reserved_name(&mut out);
    if out.len() > MAX_FILENAME_BYTES {
        out.truncate(truncate_utf8_bytes(&out, MAX_FILENAME_BYTES).len());
        while out.ends_with(' ') || out.ends_with('.') {
            out.pop();
        }
    }
    out
}

/// 路径是否位于可移动设备常见挂载前缀内（模板测试使用）。
#[allow(dead_code)]
pub(crate) fn normalized_join(parts: &[&str]) -> PathBuf {
    let mut out = PathBuf::new();
    for part in parts {
        if !part.is_empty() {
            out.push(part);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_template_validation_and_presets() {
        assert!(validate_archive_templates("{year}/{species}", "{name}_{seq:4}").is_ok());
        assert!(validate_archive_templates("{bad_token}", "{name}").is_err());
        assert!(validate_archive_templates("{year", "{name}").is_err());
        assert!(validate_archive_templates("", "").is_err());
        assert_eq!(
            ArchiveTemplatePreset::YearMonthSpecies.folder_template(),
            "{year}/{month}/{species}"
        );
        assert_eq!(
            ArchiveTemplatePreset::from_key("date_species_seq").map(|p| p.filename_template()),
            Some("{date}_{species}_{seq}")
        );
    }

    #[test]
    fn test_sanitize_filename_rules() {
        assert_eq!(sanitize_filename("a/b\\c:d*e?f\"g<h>i|j"), "abcdefghij");
        assert_eq!(sanitize_filename("  a   b\t\tc\n "), "a b c");
        assert_eq!(sanitize_filename("CON"), "CON_");
        assert_eq!(sanitize_filename("CON.jpg"), "CON_.jpg");
        assert_eq!(sanitize_filename("IMG_001."), "IMG_001");
        let long_cn = "白头鹎".repeat(40);
        let cleaned = sanitize_filename(&long_cn);
        assert!(cleaned.len() <= MAX_FILENAME_BYTES);
    }

    #[test]
    fn test_parse_date_parts() {
        let dt = parse_date_parts(Some("2026:05:12 07:30:00")).unwrap();
        assert_eq!(dt.year, "2026");
        assert_eq!(dt.month, "05");
        assert_eq!(dt.day, "12");
        assert_eq!(dt.time.as_deref(), Some("073000"));
        assert!(parse_date_parts(Some("昨天拍的")).is_none());
        assert_eq!(parse_seq_width("seq:4"), Some(4));
        assert_eq!(parse_seq_width("seq:9"), None);
    }
}
