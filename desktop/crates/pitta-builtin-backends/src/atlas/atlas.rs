//! 鸟种名录纯逻辑：物种聚合、分类元数据、筛选排序、按科分组与日期格式化。

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// 未映射到具体分类科时的统一回退科名。
pub const FALLBACK_FAMILY_CN: &str = "其他";

/// 全年 12 个月标签（下标 `0..12` 对应 1 月至 12 月）。
pub const MONTH_LABELS: [&str; 12] = [
    "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
];

/// 鸟种名录排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AtlasSortMode {
    /// 按记录数降序（默认）
    #[default]
    PhotoCount,
    /// 按最近目击日期降序
    Recent,
    /// 按生物分类「科」分组
    ByFamily,
    /// 按 IUCN 濒危等级排序
    IucnStatus,
}

impl AtlasSortMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::PhotoCount => "照片数",
            Self::Recent => "最近目击",
            Self::ByFamily => "按科分组",
            Self::IucnStatus => "IUCN",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PhotoCount => "photo_count",
            Self::Recent => "recent",
            Self::ByFamily => "by_family",
            Self::IucnStatus => "iucn",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "recent" => Self::Recent,
            "by_family" | "family" => Self::ByFamily,
            "iucn" => Self::IucnStatus,
            _ => Self::PhotoCount,
        }
    }

    pub fn all() -> [Self; 4] {
        [
            Self::PhotoCount,
            Self::Recent,
            Self::ByFamily,
            Self::IucnStatus,
        ]
    }
}

/// 物种下的一张照片记录（用于点击跳转）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeciesPhoto {
    pub folder: String,
    pub rel_path: String,
    pub base_name: Option<String>,
    pub observed_at: Option<String>,
    pub location_name: Option<String>,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
}

impl SpeciesPhoto {
    pub fn from_json(value: &Value) -> Option<Self> {
        let rel_path = str_field(value, &["rel_path", "relPath"])?.to_string();
        let folder = str_field(value, &["folder", "dir"])
            .unwrap_or("")
            .to_string();
        let base_name =
            str_field(value, &["base_name", "baseName", "file_name"]).map(str::to_string);
        let observed_at = str_field(
            value,
            &["observed_at", "observedAt", "date_taken", "dateTaken"],
        )
        .and_then(format_ymd);
        let location_name =
            str_field(value, &["location_name", "locationName"]).map(str::to_string);
        Some(Self {
            folder,
            rel_path,
            base_name,
            observed_at,
            location_name,
            lat: f64_field(value, &["lat", "latitude"]),
            lng: f64_field(value, &["lng", "lon", "longitude"]),
        })
    }

    pub fn display_name(&self) -> &str {
        self.base_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.rel_path)
    }
}

/// 单物种聚合记录（融合照片统计、分类元数据、来源照片列表与保护信息）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeciesEntry {
    /// 聚合键（优先中文名，缺失时回退学名）
    pub species_name: String,
    pub cn_name: String,
    pub latin_name: Option<String>,
    pub family_cn: Option<String>,
    pub family_latin: Option<String>,
    pub order_cn: Option<String>,
    pub genus_cn: Option<String>,
    pub photo_count: i64,
    pub imported_count: i64,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub monthly_counts: Option<[usize; 12]>,
    pub photos: Vec<SpeciesPhoto>,
    pub cn_level: Option<String>,
    pub iucn: Option<String>,
    /// 宿主 global_stats 显式给出的 lifer 标记；缺失时回退到首见日期口径。
    pub lifer: Option<bool>,
}

impl SpeciesEntry {
    pub fn new(species_name: impl Into<String>) -> Self {
        let species_name = species_name.into();
        Self {
            cn_name: species_name.clone(),
            species_name,
            ..Default::default()
        }
    }

    /// 展示名：有中文名取中文名，否则取学名。
    pub fn display_name(&self) -> &str {
        let cn = self.cn_name.trim();
        if !cn.is_empty() {
            cn
        } else {
            self.species_name.trim()
        }
    }

    /// 展示用科名：有中文科名取中文科名，否则回退「其他」。
    pub fn family_display(&self) -> &str {
        self.family_cn
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(FALLBACK_FAMILY_CN)
    }

    pub fn record_count(&self) -> i64 {
        self.photo_count.max(0) + self.imported_count.max(0)
    }

    fn merge_latin(&mut self, latin: Option<&str>) {
        if self.latin_name.is_none()
            && let Some(latin) = latin.map(str::trim).filter(|s| !s.is_empty())
        {
            self.latin_name = Some(latin.to_string());
        }
    }

    fn record_date(&mut self, date: Option<String>) {
        let Some(date) = date else { return };
        if self
            .first_date
            .as_deref()
            .is_none_or(|cur| date.as_str() < cur)
        {
            self.first_date = Some(date.clone());
        }
        if self
            .last_date
            .as_deref()
            .is_none_or(|cur| date.as_str() > cur)
        {
            self.last_date = Some(date);
        }
    }

    fn dedup_photos(&mut self) {
        let mut seen: HashSet<(String, String)> = HashSet::new();
        self.photos
            .retain(|p| seen.insert((p.folder.clone(), p.rel_path.clone())));
    }
}

/// 保护等级与 IUCN 查询结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CnLevel {
    Class1,
    Class2,
    SanYou,
}

impl CnLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Class1 => "国家一级保护",
            Self::Class2 => "国家二级保护",
            Self::SanYou => "三有保护",
        }
    }

    /// 是否属于国家重点保护野生动物（国家一级/二级，与 smart-cull 及清单配置口径一致）。
    pub fn is_national_key(self) -> bool {
        matches!(self, Self::Class1 | Self::Class2)
    }
}

/// 兼容宿主的规范代码（class1/class2/sanyou）与中文标签（国家一级保护 / 二级 / 三有）。
pub fn parse_cn_level(raw: &str) -> Option<CnLevel> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "class1" | "class_1" | "national1" => return Some(CnLevel::Class1),
        "class2" | "class_2" | "national2" => return Some(CnLevel::Class2),
        "sanyou" | "san_you" => return Some(CnLevel::SanYou),
        _ => {}
    }
    if trimmed.contains("一级") {
        Some(CnLevel::Class1)
    } else if trimmed.contains("二级") {
        Some(CnLevel::Class2)
    } else if trimmed.contains("三有") {
        Some(CnLevel::SanYou)
    } else {
        None
    }
}

pub fn canonical_cn_level(raw: &str) -> Option<&'static str> {
    parse_cn_level(raw).map(|level| match level {
        CnLevel::Class1 => "class1",
        CnLevel::Class2 => "class2",
        CnLevel::SanYou => "sanyou",
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectionInfo {
    pub cn_level: Option<String>,
    pub iucn: Option<String>,
    pub latin_name: Option<String>,
}

impl ProtectionInfo {
    pub fn from_value(value: &Value) -> Option<Self> {
        let cn_level = str_field(value, &["cn_level", "cnLevel"])
            .map(|raw| canonical_cn_level(raw).unwrap_or(raw).to_string());
        let iucn = str_field(value, &["iucn"]).map(str::to_string);
        let latin_name = str_field(value, &["latin_name", "latinName"]).map(str::to_string);
        if cn_level.is_none() && iucn.is_none() && latin_name.is_none() {
            None
        } else {
            Some(Self {
                cn_level,
                iucn,
                latin_name,
            })
        }
    }

    pub fn from_entry(entry: &SpeciesEntry) -> Option<Self> {
        if entry.cn_level.is_none() && entry.iucn.is_none() {
            None
        } else {
            Some(Self {
                cn_level: entry.cn_level.clone(),
                iucn: entry.iucn.clone(),
                latin_name: entry.latin_name.clone(),
            })
        }
    }

    /// 用外部查询结果覆盖/合并条目自带信息（外部非空字段优先）。
    pub fn merged(self, overlay: Option<Self>) -> Self {
        let Some(other) = overlay else { return self };
        Self {
            cn_level: other.cn_level.or(self.cn_level),
            iucn: other.iucn.or(self.iucn),
            latin_name: other.latin_name.or(self.latin_name),
        }
    }

    pub fn level_label(&self) -> Option<&'static str> {
        parse_cn_level(self.cn_level.as_deref()?).map(CnLevel::label)
    }

    /// 是否属于国家重点保护野生动物（仅国家一级/二级，不含三有）。
    pub fn is_national_key(&self) -> bool {
        self.cn_level
            .as_deref()
            .and_then(parse_cn_level)
            .is_some_and(CnLevel::is_national_key)
    }

    /// 统一重点保护过滤口径：与 `is_national_key()`、`smart-cull` 及清单描述一致。
    #[allow(dead_code)]
    pub fn is_protected(&self) -> bool {
        self.is_national_key()
    }

    pub fn iucn_label(&self) -> Option<String> {
        self.iucn
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|c| format!("IUCN {}", c.to_ascii_uppercase()))
    }
}

/// IUCN 代码排序权重：CR→EN→VU→NT→LC→DD。
pub fn iucn_rank_code(code: &str) -> Option<u8> {
    match code.trim().to_ascii_uppercase().as_str() {
        "CR" => Some(0),
        "EN" => Some(1),
        "VU" => Some(2),
        "NT" => Some(3),
        "LC" => Some(4),
        "DD" => Some(5),
        _ => None,
    }
}

/// 一次加载得到的鸟种名录快照。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AtlasSnapshot {
    pub entries: Vec<SpeciesEntry>,
    pub total_photos: i64,
    pub total_imported: i64,
    pub folder_count: i64,
    /// 宿主 global_stats 返回的 lifer 物种名集合（非空时作为权威新种口径）。
    pub lifer_names: HashSet<String>,
    /// 数据来自全局生涯统计服务（true）还是当前目录观测回退（false）
    pub global_source: bool,
}

impl AtlasSnapshot {
    /// 解析宿主角逐字契约 `host.library.global_stats` 的返回。
    pub fn from_global_stats(value: &Value) -> Option<Self> {
        let arr = value
            .get("species")
            .or_else(|| value.get("species_list"))
            .and_then(Value::as_array)?;
        let mut entries = Vec::with_capacity(arr.len());
        for item in arr {
            let zh_name = str_field(
                item,
                &["zh_name", "cn_name", "species_name", "speciesName", "name"],
            );
            let sci_name = str_field(item, &["latin_name", "latinName", "sci_name"]);
            let Some(name) = zh_name.or(sci_name).map(str::to_string) else {
                continue;
            };
            let cn_name = str_field(
                item,
                &[
                    "cn_name",
                    "cnName",
                    "species_name",
                    "speciesName",
                    "zh_name",
                ],
            )
            .unwrap_or(&name)
            .to_string();
            let count = i64_field(item, &["count"]).unwrap_or(0);
            let imported_opt = i64_field(item, &["imported_count", "importedCount"]);
            let photo_opt = i64_field(item, &["photo_count", "photoCount"]);
            let photo_count = photo_opt.unwrap_or_else(|| {
                if imported_opt.is_none() {
                    count
                } else {
                    (count - imported_opt.unwrap_or(0)).max(0)
                }
            });
            let imported_count = imported_opt.unwrap_or_else(|| (count - photo_count).max(0));
            let photos = item
                .get("photos")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(SpeciesPhoto::from_json)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut entry = SpeciesEntry {
                species_name: name,
                cn_name,
                latin_name: str_field(item, &["latin_name", "latinName", "sci_name"])
                    .map(str::to_string),
                family_cn: str_field(item, &["family_cn", "familyCn"]).map(str::to_string),
                family_latin: str_field(item, &["family_latin", "familyLatin"]).map(str::to_string),
                order_cn: str_field(item, &["order_cn", "orderCn"]).map(str::to_string),
                genus_cn: str_field(item, &["genus_cn", "genusCn"]).map(str::to_string),
                photo_count,
                imported_count,
                first_date: str_field(
                    item,
                    &["first_date", "firstDate", "first_seen", "firstSeen"],
                )
                .and_then(format_ymd),
                last_date: str_field(item, &["last_date", "lastDate", "last_seen", "lastSeen"])
                    .and_then(format_ymd),
                monthly_counts: item
                    .get("monthly_counts")
                    .or_else(|| item.get("monthlyCounts"))
                    .and_then(parse_monthly),
                photos,
                cn_level: str_field(item, &["cn_level", "cnLevel"])
                    .map(|raw| canonical_cn_level(raw).unwrap_or(raw).to_string()),
                iucn: str_field(item, &["iucn"]).map(str::to_string),
                lifer: item.get("lifer").and_then(Value::as_bool),
                ..Default::default()
            };
            entry.dedup_photos();
            entries.push(entry);
        }
        let total_photos = i64_field(value, &["total_photos", "totalPhotos"])
            .unwrap_or_else(|| entries.iter().map(|e| e.photo_count).sum());
        let total_imported = i64_field(value, &["total_imported", "totalImported"])
            .unwrap_or_else(|| entries.iter().map(|e| e.imported_count).sum());
        let folder_count = i64_field(value, &["folder_count", "folderCount"]).unwrap_or(0);
        let lifer_names = value
            .get("lifer")
            .and_then(Value::as_array)
            .map(|items| {
                let mut names = HashSet::new();
                for item in items {
                    for keys in [
                        &["zh_name", "cn_name", "species_name", "speciesName", "name"][..],
                        &["latin_name", "latinName", "sci_name"][..],
                    ] {
                        if let Some(name) = str_field(item, keys) {
                            names.insert(name.to_lowercase());
                        }
                    }
                }
                names
            })
            .unwrap_or_default();
        Some(Self {
            entries,
            total_photos,
            total_imported,
            folder_count,
            lifer_names,
            global_source: true,
        })
    }

    /// 用当前目录观测（以及照片清单兜底）构建单目录名录快照。
    pub fn from_observations(
        list: Option<&Value>,
        observations: &Value,
        active_folder: Option<&str>,
    ) -> Self {
        let mut map: HashMap<String, SpeciesEntry> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        fn entry_for<'a>(
            map: &'a mut HashMap<String, SpeciesEntry>,
            order: &mut Vec<String>,
            name: String,
        ) -> &'a mut SpeciesEntry {
            if !map.contains_key(&name) {
                order.push(name.clone());
            }
            let key = name.clone();
            map.entry(key).or_insert_with(|| SpeciesEntry::new(name))
        }

        if let Some(rows) = observations.get("observations").and_then(Value::as_array) {
            for row in rows {
                let Some(name) = str_field(row, &["zh_name", "sci_name"])
                    .or_else(|| str_field(row, &["sci_name"]))
                    .map(str::to_string)
                else {
                    continue;
                };
                let latin = str_field(row, &["sci_name"]).map(str::to_string);
                let date = str_field(row, &["observed_at", "observedAt"]).and_then(format_ymd);
                let folder = str_field(row, &["folder"])
                    .or(active_folder)
                    .unwrap_or("")
                    .to_string();
                let rel_path = str_field(row, &["rel_path", "relPath"])
                    .unwrap_or("")
                    .to_string();
                let location_name =
                    str_field(row, &["location_name", "locationName"]).map(str::to_string);
                let lat = f64_field(row, &["lat", "latitude"]);
                let lng = f64_field(row, &["lng", "lon", "longitude"]);
                let entry = entry_for(&mut map, &mut order, name);
                entry.merge_latin(latin.as_deref());
                entry.record_date(date.clone());
                entry.photo_count += 1;
                if !rel_path.is_empty() {
                    entry.photos.push(SpeciesPhoto {
                        folder: folder.clone(),
                        rel_path,
                        base_name: None,
                        observed_at: date,
                        location_name,
                        lat,
                        lng,
                    });
                }
            }
        }

        if order.is_empty()
            && let Some(photos) = list.and_then(|v| v.get("photos")).and_then(Value::as_array)
        {
            for photo in photos {
                let rel_path = str_field(photo, &["rel_path", "relPath"])
                    .unwrap_or("")
                    .to_string();
                if rel_path.is_empty() {
                    continue;
                }
                let date = str_field(photo, &["date_taken", "dateTaken"]).and_then(format_ymd);
                let base_name = str_field(photo, &["base_name", "baseName"]).map(str::to_string);
                let mut subjects: Vec<(String, Option<String>)> = Vec::new();
                if let Some(arr) = photo.get("subjects").and_then(Value::as_array) {
                    for subject in arr {
                        let latin =
                            str_field(subject, &["latin_name", "latinName"]).map(str::to_string);
                        if let Some(display) = str_field(subject, &["display_name", "displayName"])
                            .or(latin.as_deref())
                        {
                            subjects.push((display.to_string(), latin));
                        }
                    }
                }
                if subjects.is_empty()
                    && let Some(taxon) = str_field(photo, &["taxon_name", "taxonName"])
                {
                    subjects.push((taxon.to_string(), None));
                }
                for (name, latin) in subjects {
                    let entry = entry_for(&mut map, &mut order, name);
                    entry.merge_latin(latin.as_deref());
                    entry.record_date(date.clone());
                    entry.photo_count += 1;
                    entry.photos.push(SpeciesPhoto {
                        folder: active_folder.unwrap_or("").to_string(),
                        rel_path: rel_path.clone(),
                        base_name: base_name.clone(),
                        observed_at: date.clone(),
                        location_name: None,
                        lat: None,
                        lng: None,
                    });
                }
            }
        } else if let Some(photos) = list.and_then(|v| v.get("photos")).and_then(Value::as_array) {
            // 观测行缺 base_name 时用照片清单补齐文件名。
            let mut names: HashMap<String, String> = HashMap::new();
            for photo in photos {
                if let (Some(rel), Some(base)) = (
                    str_field(photo, &["rel_path"]).map(str::to_string),
                    str_field(photo, &["base_name"]).map(str::to_string),
                ) {
                    names.insert(rel, base);
                }
            }
            for entry in map.values_mut() {
                for photo in &mut entry.photos {
                    if photo.base_name.is_none() {
                        photo.base_name = names.get(&photo.rel_path).cloned();
                    }
                }
            }
        }

        let entries: Vec<SpeciesEntry> = order
            .into_iter()
            .filter_map(|name| map.remove(&name))
            .map(|mut entry| {
                entry.dedup_photos();
                entry
            })
            .collect();
        let total_photos = entries.iter().map(|e| e.photo_count).sum();
        Self {
            entries,
            total_photos,
            total_imported: 0,
            folder_count: if active_folder.is_some() { 1 } else { 0 },
            lifer_names: HashSet::new(),
            global_source: false,
        }
    }

    pub fn find(&self, species_name: &str) -> Option<&SpeciesEntry> {
        self.entries
            .iter()
            .find(|e| e.species_name == species_name || e.display_name() == species_name)
    }
}

/// 将日期字符串规范化为 `YYYY-MM-DD`（或 `YYYY-MM`）。
pub fn format_ymd(raw: &str) -> Option<String> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 7 || !matches!(bytes[4], b'-' | b':' | b'/') {
        return None;
    }
    let year: u32 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    if !(1000..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    if bytes.len() >= 10 && matches!(bytes[7], b'-' | b':' | b'/') {
        let day: u32 = s.get(8..10)?.parse().ok()?;
        if !(1..=31).contains(&day) {
            return None;
        }
        return Some(format!("{year:04}-{month:02}-{day:02}"));
    }
    if bytes.len() == 7 {
        return Some(format!("{year:04}-{month:02}"));
    }
    None
}

/// 格式化首末目击日期跨度（同日仅显示单日，跨日以 `/` 分隔）。
pub fn format_date_span(first: Option<&str>, last: Option<&str>) -> Option<String> {
    let f = first.and_then(format_ymd);
    let l = last.and_then(format_ymd);
    match (f, l) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(a), Some(b)) => Some(format!("{a} / {b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// 提取名录中所有出现过的科及物种数：非回退科按种数降序 + 名称升序，「其他」排末尾。
pub fn distinct_families(entries: &[SpeciesEntry]) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for entry in entries {
        *counts
            .entry(entry.family_display().to_string())
            .or_insert(0) += 1;
    }
    let mut out: Vec<(String, usize)> = counts.into_iter().collect();
    out.sort_by(|(a_name, a_cnt), (b_name, b_cnt)| {
        let a_fb = a_name == FALLBACK_FAMILY_CN;
        let b_fb = b_name == FALLBACK_FAMILY_CN;
        a_fb.cmp(&b_fb)
            .then_with(|| b_cnt.cmp(a_cnt))
            .then_with(|| a_name.cmp(b_name))
    });
    out
}

/// 按关键词（中文名 / 拉丁学名 / 目科属）与科过滤器筛选名录条目。
pub fn filter_entries(
    entries: &[SpeciesEntry],
    query: &str,
    family_filter: Option<&str>,
) -> Vec<SpeciesEntry> {
    let q = query.trim().to_lowercase();
    entries
        .iter()
        .filter(|entry| {
            if let Some(fam) = family_filter
                && entry.family_display() != fam
            {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            let matches = |opt: Option<&str>| opt.is_some_and(|s| s.to_lowercase().contains(&q));
            entry.species_name.to_lowercase().contains(&q)
                || entry.cn_name.to_lowercase().contains(&q)
                || entry.family_display().to_lowercase().contains(&q)
                || matches(entry.latin_name.as_deref())
                || matches(entry.family_latin.as_deref())
                || matches(entry.order_cn.as_deref())
                || matches(entry.genus_cn.as_deref())
        })
        .cloned()
        .collect()
}

/// 原地按指定模式排序名录条目。
pub fn sort_entries(entries: &mut [SpeciesEntry], mode: AtlasSortMode) {
    match mode {
        AtlasSortMode::PhotoCount => {
            entries.sort_by(|a, b| {
                b.record_count()
                    .cmp(&a.record_count())
                    .then_with(|| a.species_name.cmp(&b.species_name))
            });
        }
        AtlasSortMode::Recent => {
            entries.sort_by(|a, b| {
                b.last_date
                    .cmp(&a.last_date)
                    .then_with(|| b.record_count().cmp(&a.record_count()))
                    .then_with(|| a.species_name.cmp(&b.species_name))
            });
        }
        AtlasSortMode::ByFamily => {
            entries.sort_by(|a, b| {
                let fa = a.family_display();
                let fb = b.family_display();
                let a_fb = fa == FALLBACK_FAMILY_CN;
                let b_fb = fb == FALLBACK_FAMILY_CN;
                a_fb.cmp(&b_fb)
                    .then_with(|| fa.cmp(fb))
                    .then_with(|| b.record_count().cmp(&a.record_count()))
                    .then_with(|| a.species_name.cmp(&b.species_name))
            });
        }
        AtlasSortMode::IucnStatus => {
            entries.sort_by(|a, b| {
                let ra = entry_iucn_rank(a);
                let rb = entry_iucn_rank(b);
                let rank_cmp = match (ra, rb) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                rank_cmp
                    .then_with(|| b.record_count().cmp(&a.record_count()))
                    .then_with(|| a.species_name.cmp(&b.species_name))
            });
        }
    }
}

fn entry_iucn_rank(entry: &SpeciesEntry) -> Option<u8> {
    entry.iucn.as_deref().and_then(iucn_rank_code)
}

/// 按科分组后的科级聚合区块。
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyGroup {
    pub family_cn: String,
    pub family_latin: Option<String>,
    pub entries: Vec<SpeciesEntry>,
    pub total_records: i64,
}

/// 将筛选后的条目按「科」聚合成有序分组（非回退科按总记录数降序 + 科名升序，「其他」排末尾）。
pub fn group_by_family(entries: &[SpeciesEntry]) -> Vec<FamilyGroup> {
    let mut map: HashMap<String, FamilyGroup> = HashMap::new();
    for entry in entries {
        let fam_cn = entry.family_display().to_string();
        let grp = map.entry(fam_cn.clone()).or_insert_with(|| FamilyGroup {
            family_cn: fam_cn,
            family_latin: entry.family_latin.clone(),
            entries: Vec::new(),
            total_records: 0,
        });
        if grp.family_latin.is_none() && entry.family_latin.is_some() {
            grp.family_latin = entry.family_latin.clone();
        }
        grp.total_records += entry.record_count();
        grp.entries.push(entry.clone());
    }
    let mut groups: Vec<FamilyGroup> = map.into_values().collect();
    for grp in &mut groups {
        sort_entries(&mut grp.entries, AtlasSortMode::PhotoCount);
    }
    groups.sort_by(|a, b| {
        let a_fb = a.family_cn == FALLBACK_FAMILY_CN;
        let b_fb = b.family_cn == FALLBACK_FAMILY_CN;
        a_fb.cmp(&b_fb)
            .then_with(|| b.total_records.cmp(&a.total_records))
            .then_with(|| a.family_cn.cmp(&b.family_cn))
    });
    groups
}

fn parse_monthly(value: &Value) -> Option<[usize; 12]> {
    let arr = value.as_array()?;
    if arr.len() < 12 {
        return None;
    }
    let mut out = [0usize; 12];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = arr[i]
            .as_u64()
            .or_else(|| arr[i].as_i64().and_then(|v| u64::try_from(v).ok()))
            .unwrap_or(0) as usize;
    }
    Some(out)
}

fn str_field<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(raw) = obj.get(*key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn i64_field(obj: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        let Some(v) = obj.get(*key) else { continue };
        if let Some(n) = v.as_i64() {
            return Some(n);
        }
        if let Some(n) = v.as_u64() {
            return i64::try_from(n).ok();
        }
        if let Some(n) = v.as_f64() {
            return Some(n.round() as i64);
        }
    }
    None
}

fn f64_field(obj: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        let Some(v) = obj.get(*key) else { continue };
        if let Some(n) = v.as_f64() {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_from_global_stats_parses_taxonomy_counts_and_photos() {
        let value = json!({
            "total_photos": 12,
            "folder_count": 3,
            "species": [
                {
                    "species_name": "普通翠鸟",
                    "latin_name": "Alcedo atthis",
                    "family_cn": "翠鸟科",
                    "family_latin": "Alcedinidae",
                    "order_cn": "佛法僧目",
                    "genus_cn": "翠鸟属",
                    "photo_count": 5,
                    "imported_count": 2,
                    "first_date": "2026-01-02",
                    "last_date": "2026-03-04",
                    "monthly_counts": [0,1,2,0,0,0,0,0,0,0,0,0],
                    "photos": [
                        { "folder": "/photos", "rel_path": "a.jpg", "base_name": "a.jpg", "observed_at": "2026-01-02 08:00:00" }
                    ]
                }
            ]
        });
        let snap = AtlasSnapshot::from_global_stats(&value).unwrap();
        assert!(snap.global_source);
        assert_eq!(snap.total_photos, 12);
        assert_eq!(snap.folder_count, 3);
        assert_eq!(snap.entries.len(), 1);
        let entry = &snap.entries[0];
        assert_eq!(entry.display_name(), "普通翠鸟");
        assert_eq!(entry.latin_name.as_deref(), Some("Alcedo atthis"));
        assert_eq!(entry.family_display(), "翠鸟科");
        assert_eq!(entry.record_count(), 7);
        assert_eq!(entry.first_date.as_deref(), Some("2026-01-02"));
        assert_eq!(entry.monthly_counts.unwrap()[2], 2);
        assert_eq!(entry.photos.len(), 1);
        assert_eq!(entry.photos[0].observed_at.as_deref(), Some("2026-01-02"));
    }

    #[test]
    fn test_from_observations_groups_records_and_dedups_photos() {
        let obs = json!({
            "observations": [
                { "folder": "/photos", "rel_path": "a.jpg", "sci_name": "Alcedo atthis", "zh_name": "普通翠鸟", "observed_at": "2026-02-01" },
                { "folder": "/photos", "rel_path": "a.jpg", "sci_name": "Alcedo atthis", "zh_name": "普通翠鸟", "observed_at": "2026-02-01" },
                { "folder": "/photos", "rel_path": "b.jpg", "sci_name": "Ardea cinerea", "zh_name": "苍鹭", "observed_at": "2026-01-10" }
            ]
        });
        let snap = AtlasSnapshot::from_observations(None, &obs, Some("/photos"));
        assert!(!snap.global_source);
        assert_eq!(snap.folder_count, 1);
        assert_eq!(snap.entries.len(), 2);
        let kingfisher = snap.find("普通翠鸟").unwrap();
        assert_eq!(kingfisher.photo_count, 2);
        assert_eq!(kingfisher.photos.len(), 1);
        let heron = snap.find("苍鹭").unwrap();
        assert_eq!(heron.latin_name.as_deref(), Some("Ardea cinerea"));
        assert_eq!(snap.total_photos, 3);
    }

    #[test]
    fn test_list_fallback_builds_entries_when_observations_empty() {
        let list = json!({
            "photos": [
                { "rel_path": "x.jpg", "base_name": "x.jpg", "date_taken": "2026-05-01", "subjects": [{ "display_name": "乌鸫", "latin_name": "Turdus merula" }] },
                { "rel_path": "y.jpg", "base_name": "y.jpg", "date_taken": "2026-05-02", "taxon_name": "乌鸫" }
            ]
        });
        let snap = AtlasSnapshot::from_observations(
            Some(&list),
            &json!({ "observations": [] }),
            Some("/photos"),
        );
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].photo_count, 2);
        assert_eq!(snap.entries[0].photos.len(), 2);
        assert_eq!(snap.entries[0].latin_name.as_deref(), Some("Turdus merula"));
    }

    #[test]
    fn test_filter_sort_group_and_date_format() {
        let mk = |name: &str,
                  family: Option<&str>,
                  count: i64,
                  last: Option<&str>,
                  iucn: Option<&str>| SpeciesEntry {
            species_name: name.to_string(),
            cn_name: name.to_string(),
            family_cn: family.map(str::to_string),
            photo_count: count,
            last_date: last.map(str::to_string),
            iucn: iucn.map(str::to_string),
            ..Default::default()
        };
        let mut entries = vec![
            mk(
                "普通翠鸟",
                Some("翠鸟科"),
                2,
                Some("2026-03-01"),
                Some("LC"),
            ),
            mk("苍鹭", Some("鹭科"), 5, Some("2026-01-01"), Some("EN")),
            mk("未知鸟", None, 1, Some("2026-02-01"), None),
        ];
        let filtered = filter_entries(&entries, "翠鸟", None);
        assert_eq!(filtered.len(), 1);
        let by_family = filter_entries(&entries, "", Some("鹭科"));
        assert_eq!(by_family.len(), 1);
        sort_entries(&mut entries, AtlasSortMode::PhotoCount);
        assert_eq!(entries[0].species_name, "苍鹭");
        sort_entries(&mut entries, AtlasSortMode::Recent);
        assert_eq!(entries[0].species_name, "普通翠鸟");
        sort_entries(&mut entries, AtlasSortMode::IucnStatus);
        assert_eq!(entries[0].species_name, "苍鹭");
        assert_eq!(entries[2].species_name, "未知鸟");
        let groups = group_by_family(&entries);
        assert_eq!(groups.last().unwrap().family_cn, FALLBACK_FAMILY_CN);
        assert_eq!(
            format_date_span(Some("2026-01-02"), Some("2026-01-02")).as_deref(),
            Some("2026-01-02")
        );
        assert_eq!(
            format_date_span(Some("2026-01-02 08:00"), None).as_deref(),
            Some("2026-01-02")
        );
        assert_eq!(format_ymd("bad"), None);
    }

    #[test]
    fn test_protection_labels_and_merge() {
        let entry = SpeciesEntry {
            cn_level: Some("class2".to_string()),
            iucn: Some("vu".to_string()),
            ..Default::default()
        };
        let info = ProtectionInfo::from_entry(&entry)
            .unwrap()
            .merged(Some(ProtectionInfo {
                cn_level: Some("class1".to_string()),
                iucn: None,
                latin_name: Some("Alcedo atthis".to_string()),
            }));
        assert_eq!(info.level_label(), Some("国家一级保护"));
        assert!(info.is_protected());
        assert_eq!(info.iucn_label().as_deref(), Some("IUCN VU"));
        assert_eq!(iucn_rank_code("VU"), Some(2));
        assert_eq!(info.latin_name.as_deref(), Some("Alcedo atthis"));
    }

    #[test]
    fn test_cn_level_accepts_codes_and_chinese_labels() {
        assert_eq!(parse_cn_level("class1").unwrap().label(), "国家一级保护");
        assert_eq!(parse_cn_level("class2").unwrap().label(), "国家二级保护");
        assert_eq!(parse_cn_level("sanyou").unwrap().label(), "三有保护");
        assert_eq!(
            parse_cn_level("国家一级保护").unwrap().label(),
            "国家一级保护"
        );
        assert_eq!(
            parse_cn_level("国家二级保护").unwrap().label(),
            "国家二级保护"
        );
        assert_eq!(parse_cn_level("三有保护动物").unwrap().label(), "三有保护");
        let info = ProtectionInfo {
            cn_level: Some("国家二级保护".to_string()),
            ..Default::default()
        };
        assert_eq!(info.level_label(), Some("国家二级保护"));
        assert!(info.is_national_key());
        assert!(info.is_protected());
        let sanyou = ProtectionInfo {
            cn_level: Some("sanyou".to_string()),
            ..Default::default()
        };
        assert_eq!(sanyou.level_label(), Some("三有保护"));
        assert!(!sanyou.is_national_key());
        assert!(!sanyou.is_protected());
        let parsed = ProtectionInfo::from_value(&json!({ "cn_level": "国家一级保护" })).unwrap();
        assert_eq!(parsed.cn_level.as_deref(), Some("class1"));
    }

    #[test]
    fn test_from_global_stats_fixed_contract_fields_and_lifer_list() {
        let value = json!({
            "total_photos": 2,
            "total_imported": 0,
            "folder_count": 1,
            "species": [
                {
                    "zh_name": "普通翠鸟",
                    "cn_name": "普通翠鸟",
                    "species_name": "普通翠鸟",
                    "sci_name": "Alcedo atthis",
                    "latin_name": "Alcedo atthis",
                    "count": 2,
                    "first_seen": "2026-01-02",
                    "last_seen": "2026-03-04",
                    "cn_level": "国家二级保护",
                    "lifer": true,
                    "photos": [
                        { "folder": "/photos", "rel_path": "a.jpg", "date_taken": "2026-01-02", "location_name": "紫金山" }
                    ]
                }
            ],
            "lifer": [
                { "zh_name": "普通翠鸟", "sci_name": "Alcedo atthis", "count": 2 }
            ]
        });
        let snap = AtlasSnapshot::from_global_stats(&value).unwrap();
        let entry = &snap.entries[0];
        assert_eq!(entry.display_name(), "普通翠鸟");
        assert_eq!(entry.latin_name.as_deref(), Some("Alcedo atthis"));
        assert_eq!(entry.photo_count, 2);
        assert_eq!(entry.imported_count, 0);
        assert_eq!(entry.first_date.as_deref(), Some("2026-01-02"));
        assert_eq!(entry.last_date.as_deref(), Some("2026-03-04"));
        assert_eq!(entry.cn_level.as_deref(), Some("class2"));
        assert_eq!(entry.lifer, Some(true));
        assert!(snap.lifer_names.contains("普通翠鸟"));
        assert_eq!(entry.photos[0].observed_at.as_deref(), Some("2026-01-02"));
    }
}
