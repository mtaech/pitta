//! XMP 旁车生成（评分、色标、旗标、关键词、物种层级与可选调色/裁切参数）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::archive::ArchiveSourceItem;

const NS_X: &str = "adobe:ns:meta/";
const NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const NS_XMP: &str = "http://ns.adobe.com/xap/1.0/";
const NS_XMP_DM: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const NS_DC: &str = "http://purl.org/dc/elements/1.1/";
const NS_LR: &str = "http://ns.adobe.com/lightroom/1.0/";
const NS_CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";

const XPACKET_BEGIN: &str = "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>";
const XPACKET_END: &str = "<?xpacket end=\"w\"?>";

static XMP_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default)]
struct Adjustments {
    exposure: f64,
    contrast: i64,
    saturation: i64,
    shadows: i64,
    highlights: i64,
    temperature: i64,
    tint: i64,
    crop: Option<(f64, f64, f64, f64, f64)>,
}

impl Adjustments {
    fn is_neutral(&self) -> bool {
        self.exposure.abs() < 1e-4
            && self.contrast == 0
            && self.saturation == 0
            && self.shadows == 0
            && self.highlights == 0
            && self.temperature == 0
            && self.tint == 0
            && self.crop.is_none()
    }
}

fn parse_adjustments(meta: &Value) -> Option<Adjustments> {
    let adj = meta.get("adjustments")?;
    if !adj.is_object() {
        return None;
    }
    let f = |key: &str| adj.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let i = |key: &str| adj.get(key).and_then(Value::as_i64).unwrap_or(0);
    let crop = adj.get("crop").and_then(|c| {
        if !c.is_object() {
            return None;
        }
        let left = c.get("left").and_then(Value::as_f64).unwrap_or(0.0);
        let top = c.get("top").and_then(Value::as_f64).unwrap_or(0.0);
        let right = c.get("right").and_then(Value::as_f64).unwrap_or(1.0);
        let bottom = c.get("bottom").and_then(Value::as_f64).unwrap_or(1.0);
        let angle = c.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
        let identity = left.abs() < 1e-6
            && top.abs() < 1e-6
            && (right - 1.0).abs() < 1e-6
            && (bottom - 1.0).abs() < 1e-6
            && angle.abs() < 1e-6;
        (!identity).then_some((left, top, right, bottom, angle))
    });
    Some(Adjustments {
        exposure: f("exposure"),
        contrast: i("contrast"),
        saturation: i("saturation"),
        shadows: i("shadows"),
        highlights: i("highlights"),
        temperature: i("temperature"),
        tint: i("tint"),
        crop,
    })
}

fn meta_str<'a>(meta: Option<&'a Value>, key: &str) -> Option<&'a str> {
    meta?
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn color_label_to_xmp(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "red" => Some("Red"),
        "yellow" => Some("Yellow"),
        "green" => Some("Green"),
        "blue" => Some("Blue"),
        "purple" => Some("Purple"),
        _ => None,
    }
}

fn is_placeholder_species(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty()
        || trimmed == "<未识别>"
        || trimmed == "未识别"
        || trimmed.eq_ignore_ascii_case("unknown")
}

/// 依据 `subjects[].ranks`（七级分类 `[界, 门, 纲, 目, 科, 属, 种]`）、`taxon_id` 与 `is_bird`
/// 推断 `lr:hierarchicalSubject` 根节点；未知或非鸟类绝不误标为 `Bird`。
fn taxonomy_root(ranks: &[String], taxon_id: Option<i64>, is_bird: Option<bool>) -> &'static str {
    let class = ranks
        .get(2)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match class.as_str() {
        "aves" => return "Bird",
        "mammalia" => return "Mammal",
        "insecta" => return "Insect",
        "reptilia" => return "Reptile",
        "amphibia" => return "Amphibian",
        "arachnida" => return "Arachnid",
        "actinopterygii" | "chondrichthyes" => return "Fish",
        _ => {}
    }

    let kingdom = ranks
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match kingdom.as_str() {
        "plantae" => return "Plant",
        "fungi" => return "Fungi",
        "animalia" => return "Animal",
        _ => {}
    }

    if is_bird == Some(false) {
        return "Wildlife";
    }
    if is_bird == Some(true) || taxon_id.is_some() {
        "Bird"
    } else {
        "Wildlife"
    }
}

fn xml_escape_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
    out
}

fn xml_escape_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
    out
}

fn is_valid_xml_char(c: char) -> bool {
    let n = c as u32;
    matches!(
        n,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

fn format_rdf_bag_element(tag: &str, items: &[String]) -> String {
    let mut s = String::new();
    s.push_str("   <");
    s.push_str(tag);
    s.push_str(">\n    <rdf:Bag>\n");
    for item in items {
        s.push_str("     <rdf:li>");
        s.push_str(&xml_escape_text(item));
        s.push_str("</rdf:li>\n");
    }
    s.push_str("    </rdf:Bag>\n   </");
    s.push_str(tag);
    s.push_str(">\n");
    s
}

struct TaxonEntry {
    cn: String,
    latin: String,
    ranks: Vec<String>,
    taxon_id: Option<i64>,
}

/// 生成 XMP 旁车 XML；无可导出元数据时返回 `None`。
pub fn build_xmp_for_item(item: &ArchiveSourceItem, include_adjustments: bool) -> Option<String> {
    let meta = item.metadata.as_ref();
    let rating = meta
        .and_then(|m| m.get("rating"))
        .and_then(Value::as_u64)
        .map(|v| v.min(5) as u8)
        .unwrap_or(item.rating);
    let flag = meta_str(meta, "flag")
        .map(str::to_string)
        .or_else(|| item.flag.clone());
    let color_label = meta_str(meta, "color_label")
        .map(str::to_string)
        .or_else(|| item.color_label.clone());

    let mut attrs: Vec<(&'static str, String)> = Vec::new();
    if rating > 0 {
        attrs.push(("xmp:Rating", rating.to_string()));
    } else if flag.as_deref() == Some("reject") {
        attrs.push(("xmp:Rating", "-1".to_string()));
    }
    if let Some(label) = color_label.as_deref().and_then(color_label_to_xmp) {
        attrs.push(("xmp:Label", label.to_string()));
    }
    match flag.as_deref() {
        Some("pick") => {
            attrs.push(("xmpDM:pick", "1".to_string()));
            attrs.push(("xmpDM:good", "True".to_string()));
        }
        Some("reject") => {
            attrs.push(("xmpDM:pick", "-1".to_string()));
            attrs.push(("xmpDM:good", "False".to_string()));
        }
        _ => {}
    }
    if include_adjustments
        && let Some(adj) = meta.and_then(parse_adjustments)
        && !adj.is_neutral()
    {
        attrs.push(("crs:ProcessVersion", "11.0".to_string()));
        attrs.push(("crs:HasSettings", "True".to_string()));
        if adj.exposure.is_finite() && adj.exposure.abs() >= 1e-4 {
            attrs.push(("crs:Exposure2012", format!("{:+.2}", adj.exposure)));
        }
        if adj.contrast != 0 {
            attrs.push(("crs:Contrast2012", format!("{:+}", adj.contrast)));
        }
        if adj.saturation != 0 {
            attrs.push(("crs:Saturation", format!("{:+}", adj.saturation)));
        }
        if adj.highlights != 0 {
            attrs.push(("crs:Highlights2012", format!("{:+}", adj.highlights)));
        }
        if adj.shadows != 0 {
            attrs.push(("crs:Shadows2012", format!("{:+}", adj.shadows)));
        }
        if adj.temperature != 0 {
            attrs.push((
                "crs:IncrementalTemperature",
                format!("{:+}", adj.temperature),
            ));
        }
        if adj.tint != 0 {
            attrs.push(("crs:IncrementalTint", format!("{:+}", adj.tint)));
        }
        if let Some((left, top, right, bottom, angle)) = adj.crop {
            let norm = |v: f64| if v.abs() < 1e-6 { 0.0 } else { v };
            attrs.push(("crs:HasCrop", "True".to_string()));
            attrs.push(("crs:CropLeft", format!("{:.6}", norm(left))));
            attrs.push(("crs:CropTop", format!("{:.6}", norm(top))));
            attrs.push(("crs:CropRight", format!("{:.6}", norm(right))));
            attrs.push(("crs:CropBottom", format!("{:.6}", norm(bottom))));
            attrs.push(("crs:CropAngle", format!("{:.6}", norm(angle))));
            attrs.push(("crs:CropConstrainToWarp", "0".to_string()));
        }
    }

    let mut dc: Vec<String> = Vec::new();
    let mut dc_seen = std::collections::HashSet::new();
    let mut lr: Vec<String> = Vec::new();
    let mut lr_seen = std::collections::HashSet::new();
    let mut push_dc = |value: &str| {
        let trimmed = value.trim();
        if !is_placeholder_species(trimmed) && dc_seen.insert(trimmed.to_string()) {
            dc.push(trimmed.to_string());
        }
    };
    let mut push_lr = |value: String| {
        let trimmed = value.trim().to_string();
        if !is_placeholder_species(&trimmed) && lr_seen.insert(trimmed.clone()) {
            lr.push(trimmed);
        }
    };

    let item_is_bird = meta
        .and_then(|m| m.get("is_bird"))
        .and_then(Value::as_bool)
        .or(item.is_bird);

    let mut taxa: Vec<TaxonEntry> = Vec::new();
    if let Some(subjects) = meta
        .and_then(|m| m.get("subjects"))
        .and_then(Value::as_array)
    {
        for subject in subjects {
            let cn = subject
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let latin = subject
                .get("latin_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let ranks: Vec<String> = subject
                .get("ranks")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .collect()
                })
                .unwrap_or_default();
            let taxon_id = subject.get("taxon_id").and_then(Value::as_i64);
            if !is_placeholder_species(cn) || !is_placeholder_species(latin) {
                taxa.push(TaxonEntry {
                    cn: cn.to_string(),
                    latin: latin.to_string(),
                    ranks,
                    taxon_id,
                });
            }
        }
    }
    if taxa.is_empty() {
        let cn = meta_str(meta, "taxon_name")
            .map(str::to_string)
            .or_else(|| item.species.clone())
            .unwrap_or_default();
        let latin = meta_str(meta, "species_latin")
            .map(str::to_string)
            .or_else(|| item.latin_name.clone())
            .unwrap_or_default();
        if !is_placeholder_species(&cn) || !is_placeholder_species(&latin) {
            taxa.push(TaxonEntry {
                cn: cn.trim().to_string(),
                latin: latin.trim().to_string(),
                ranks: Vec::new(),
                taxon_id: None,
            });
        }
    }
    for entry in &taxa {
        let root = taxonomy_root(&entry.ranks, entry.taxon_id, item_is_bird);
        let cn_seg = entry.cn.trim().replace('|', "/");
        let latin_seg = entry.latin.trim().replace('|', "/");
        let cn_seg = if is_placeholder_species(&cn_seg) {
            String::new()
        } else {
            cn_seg
        };
        let latin_seg = if is_placeholder_species(&latin_seg) {
            String::new()
        } else {
            latin_seg
        };
        if !cn_seg.is_empty() {
            push_dc(&cn_seg);
        }
        if !latin_seg.is_empty() {
            push_dc(&latin_seg);
        }
        match (!cn_seg.is_empty(), !latin_seg.is_empty()) {
            (true, true) if cn_seg != latin_seg => push_lr(format!("{root}|{cn_seg}|{latin_seg}")),
            (true, _) => push_lr(format!("{root}|{cn_seg}")),
            (false, true) => push_lr(format!("{root}|{latin_seg}")),
            (false, false) => {}
        }
    }

    let keywords: Vec<String> = meta
        .and_then(|m| m.get("keywords"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| item.keywords.clone());
    for kw in &keywords {
        let trimmed = kw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains('|') {
            push_lr(trimmed.to_string());
            if let Some(leaf) = trimmed.rsplit('|').next() {
                push_dc(leaf);
            }
        } else {
            push_dc(trimmed);
        }
    }

    if attrs.is_empty() && dc.is_empty() && lr.is_empty() {
        return None;
    }

    let need_xmp = attrs.iter().any(|(k, _)| k.starts_with("xmp:"));
    let need_xmp_dm = attrs.iter().any(|(k, _)| k.starts_with("xmpDM:"));
    let need_crs = attrs.iter().any(|(k, _)| k.starts_with("crs:"));
    let need_dc = !dc.is_empty();
    let need_lr = !lr.is_empty();

    let mut out = String::with_capacity(1024);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str(XPACKET_BEGIN);
    out.push('\n');
    out.push_str("<x:xmpmeta xmlns:x=\"");
    out.push_str(NS_X);
    out.push_str("\" x:xmptk=\"Pitta Archive\">\n");
    out.push_str(" <rdf:RDF xmlns:rdf=\"");
    out.push_str(NS_RDF);
    out.push_str("\">\n");
    out.push_str("  <rdf:Description rdf:about=\"\"");
    if need_xmp {
        out.push_str("\n    xmlns:xmp=\"");
        out.push_str(NS_XMP);
        out.push('"');
    }
    if need_xmp_dm {
        out.push_str("\n    xmlns:xmpDM=\"");
        out.push_str(NS_XMP_DM);
        out.push('"');
    }
    if need_dc {
        out.push_str("\n    xmlns:dc=\"");
        out.push_str(NS_DC);
        out.push('"');
    }
    if need_lr {
        out.push_str("\n    xmlns:lr=\"");
        out.push_str(NS_LR);
        out.push('"');
    }
    if need_crs {
        out.push_str("\n    xmlns:crs=\"");
        out.push_str(NS_CRS);
        out.push('"');
    }
    for (name, val) in &attrs {
        out.push_str("\n    ");
        out.push_str(name);
        out.push_str("=\"");
        out.push_str(&xml_escape_attr(val));
        out.push('"');
    }
    if dc.is_empty() && lr.is_empty() {
        out.push_str("/>\n");
    } else {
        out.push_str(">\n");
        if need_dc {
            out.push_str(&format_rdf_bag_element("dc:subject", &dc));
        }
        if need_lr {
            out.push_str(&format_rdf_bag_element("lr:hierarchicalSubject", &lr));
        }
        out.push_str("  </rdf:Description>\n");
    }
    out.push_str(" </rdf:RDF>\n");
    out.push_str("</x:xmpmeta>\n");
    out.push_str(XPACKET_END);
    out.push('\n');
    Some(out)
}

fn create_xmp_staging(parent: &Path, file_name: &str, content: &str) -> Result<PathBuf, String> {
    let pid = std::process::id();
    let seq = XMP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut last_err: Option<std::io::Error> = None;
    for attempt in 0..32u32 {
        let tmp = parent.join(format!(".{file_name}.tmp.{pid}.{seq}.{attempt}"));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
                continue;
            }
            Err(err) => return Err(format!("创建 XMP 临时文件失败: {err}")),
        };
        let write_res = (|| -> std::io::Result<()> {
            file.write_all(content.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        match write_res {
            Ok(()) => return Ok(tmp),
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("写入 XMP 临时文件失败: {err}"));
            }
        }
    }
    Err(format!(
        "无法创建唯一 XMP 临时文件: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "临时文件重名过多".to_string())
    ))
}

fn commit_staging_no_overwrite(tmp: &Path, dst: &Path) -> Result<(), std::io::Error> {
    if let Ok(meta) = std::fs::symlink_metadata(dst)
        && meta.is_dir()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "目标路径已是目录",
        ));
    }
    match std::fs::hard_link(tmp, dst) {
        Ok(()) => {
            let _ = std::fs::remove_file(tmp);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(err),
        Err(_) => match std::fs::symlink_metadata(dst) {
            Ok(_) => Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "目标文件已存在",
            )),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => std::fs::rename(tmp, dst),
            Err(err) => Err(err),
        },
    }
}

/// 原子写入 XMP 文件：`create_new(true)` 唯一临时文件 + `sync_all()` + 非覆盖提交（拒绝静默覆盖已有文件）。
#[allow(dead_code)]
pub fn write_xmp_atomic(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "无效的 XMP 目标路径".to_string())?;
    let tmp = create_xmp_staging(parent, &file_name, content)?;
    if let Err(err) = commit_staging_no_overwrite(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

/// 冲突安全原子写入 XMP：若规划与写入间出现 TOCTOU 同名文件，不覆盖原文件并顺延唯一后缀。
pub fn write_xmp_atomic_conflict_safe(path: &Path, content: &str) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "无效的 XMP 目标路径".to_string())?;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.clone());
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("xmp");
    let tmp = create_xmp_staging(parent, &file_name, content)?;
    for suffix in 0..=9999u32 {
        let candidate = if suffix == 0 {
            path.to_path_buf()
        } else {
            parent.join(format!("{stem}_{suffix:03}.{ext}"))
        };
        if let Ok(meta) = std::fs::symlink_metadata(&candidate)
            && meta.is_dir()
        {
            if suffix == 0 {
                let _ = std::fs::remove_file(&tmp);
                return Err("目标 XMP 路径已是目录".to_string());
            }
            continue;
        }
        match commit_staging_no_overwrite(&tmp, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(err.to_string());
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err("无法为 XMP 分配不冲突的目标文件名".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_xmp_build_and_escape() {
        let mut item = ArchiveSourceItem::default();
        item.species = Some("普通翠鸟".into());
        item.latin_name = Some("Alcedo atthis".into());
        item.rating = 5;
        item.flag = Some("reject".into());
        item.color_label = Some("blue".into());
        item.metadata = Some(serde_json::json!({
            "is_bird": true,
            "adjustments": { "exposure": 0.6, "contrast": 15, "saturation": -10, "shadows": 30, "highlights": -25, "temperature": 0, "tint": 0 }
        }));
        let xml = build_xmp_for_item(&item, true).unwrap();
        assert!(xml.contains("xmp:Rating=\"5\""));
        assert!(xml.contains("xmp:Label=\"Blue\""));
        assert!(xml.contains("xmpDM:pick=\"-1\""));
        assert!(xml.contains("crs:Exposure2012=\"+0.60\""));
        assert!(xml.contains("<rdf:li>普通翠鸟</rdf:li>"));
        assert!(xml.contains("Bird|普通翠鸟|Alcedo atthis"));
        let none = build_xmp_for_item(&ArchiveSourceItem::default(), true);
        assert!(none.is_none());
    }

    #[test]
    fn test_xmp_non_bird_hierarchy_uses_ranks_and_is_bird() {
        // 哺乳类：通过 subjects[].ranks 推断为 Mammal，严禁标成 Bird|...
        let mammal = ArchiveSourceItem {
            metadata: Some(serde_json::json!({
                "is_bird": false,
                "subjects": [{
                    "display_name": "大熊猫",
                    "latin_name": "Ailuropoda melanoleuca",
                    "ranks": ["Animalia", "Chordata", "Mammalia", "Carnivora", "Ursidae", "Ailuropoda", "Ailuropoda melanoleuca"],
                    "taxon_id": null
                }]
            })),
            ..Default::default()
        };
        let xml_mammal = build_xmp_for_item(&mammal, false).unwrap();
        assert!(xml_mammal.contains("Mammal|大熊猫|Ailuropoda melanoleuca"));
        assert!(!xml_mammal.contains("Bird|"));

        // 植物：通过 kingdom 推断为 Plant
        let plant = ArchiveSourceItem {
            metadata: Some(serde_json::json!({
                "subjects": [{
                    "display_name": "荷花",
                    "latin_name": "Nelumbo nucifera",
                    "ranks": ["Plantae", "Tracheophyta", "Magnoliopsida"],
                    "taxon_id": null
                }]
            })),
            ..Default::default()
        };
        let xml_plant = build_xmp_for_item(&plant, false).unwrap();
        assert!(xml_plant.contains("Plant|荷花|Nelumbo nucifera"));
        assert!(!xml_plant.contains("Bird|"));

        // 无 ranks 且非鸟类 / 未知类群：使用 Wildlife 而非 Bird
        let unknown_wildlife = ArchiveSourceItem {
            species: Some("梅花鹿".into()),
            latin_name: Some("Cervus nippon".into()),
            is_bird: Some(false),
            ..Default::default()
        };
        let xml_wildlife = build_xmp_for_item(&unknown_wildlife, false).unwrap();
        assert!(xml_wildlife.contains("Wildlife|梅花鹿|Cervus nippon"));
        assert!(!xml_wildlife.contains("Bird|"));

        // 离线鸟类名录 taxon_id 存在且非 is_bird=false：归入 Bird
        let catalog_bird = ArchiveSourceItem {
            metadata: Some(serde_json::json!({
                "subjects": [{
                    "display_name": "白头鹎",
                    "latin_name": "Pycnonotus sinensis",
                    "ranks": [],
                    "taxon_id": 1024
                }]
            })),
            ..Default::default()
        };
        let xml_bird = build_xmp_for_item(&catalog_bird, false).unwrap();
        assert!(xml_bird.contains("Bird|白头鹎|Pycnonotus sinensis"));
    }

    #[test]
    fn test_xml_escape() {
        assert_eq!(xml_escape_text("a&b<c>"), "a&amp;b&lt;c&gt;");
        assert_eq!(xml_escape_attr("\"x\"\n"), "&quot;x&quot;&#xA;");
    }

    #[test]
    fn test_xmp_filters_placeholder_species() {
        for placeholder in ["<未识别>", "未识别", "unknown"] {
            let item = ArchiveSourceItem {
                species: Some(placeholder.to_string()),
                latin_name: Some("unknown".to_string()),
                rating: 4,
                ..Default::default()
            };
            let xml = build_xmp_for_item(&item, false).unwrap();
            assert!(xml.contains("xmp:Rating=\"4\""));
            assert!(!xml.contains("未识别"));
            assert!(!xml.contains("unknown"));
        }

        let item_with_meta = ArchiveSourceItem {
            metadata: Some(serde_json::json!({
                "subjects": [{ "display_name": "未识别", "latin_name": "Grus japonensis", "ranks": ["Animalia", "Chordata", "Aves"] }]
            })),
            rating: 5,
            ..Default::default()
        };
        let xml = build_xmp_for_item(&item_with_meta, false).unwrap();
        assert!(!xml.contains("未识别"));
        assert!(xml.contains("Bird|Grus japonensis"));
    }

    #[test]
    fn test_write_xmp_atomic_no_overwrite_and_cleanup() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("shot.xmp");
        write_xmp_atomic(&path, "<xmp>v1</xmp>").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "<xmp>v1</xmp>");
        // 已存在时拒绝静默覆盖
        assert!(write_xmp_atomic(&path, "<xmp>v2</xmp>").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "<xmp>v1</xmp>");
        // 冲突安全写入不覆盖原文件
        let renamed = write_xmp_atomic_conflict_safe(&path, "<xmp>v2</xmp>").unwrap();
        assert_eq!(renamed, tmp.path().join("shot_001.xmp"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "<xmp>v1</xmp>");
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "<xmp>v2</xmp>");
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());
    }
}
