//! 观鸟记录同步共享数据模型、报告汇总、时间窗匹配与双向绑定辅助。

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use chrono::{Duration as ChronoDuration, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

fn default_tolerance() -> u32 {
    30
}

fn default_u32_one() -> u32 {
    1
}

fn default_active() -> String {
    "active".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredRecord {
    pub record_uid: String,
    pub report_key: String,
    #[serde(default)]
    pub activity_id: Option<i64>,
    #[serde(default)]
    pub serial_id: String,
    #[serde(default)]
    pub taxon_id: Option<i64>,
    #[serde(default)]
    pub raw_taxon_name: String,
    #[serde(default)]
    pub species_cn: String,
    #[serde(default)]
    pub latin_name: String,
    #[serde(default)]
    pub en_name: String,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub obs_date: String,
    #[serde(default)]
    pub province: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub district: String,
    #[serde(default)]
    pub point_name: String,
    #[serde(default = "default_u32_one")]
    pub taxon_count: u32,
    #[serde(default)]
    pub outside_type: i32,
    #[serde(default)]
    pub synced_at: String,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub duration_minutes: Option<u32>,
    #[serde(default)]
    pub ml_catalog_numbers: Vec<String>,
    #[serde(default)]
    pub comments: String,
}

impl Default for StoredRecord {
    fn default() -> Self {
        Self {
            record_uid: String::new(),
            report_key: String::new(),
            activity_id: None,
            serial_id: String::new(),
            taxon_id: None,
            raw_taxon_name: String::new(),
            species_cn: String::new(),
            latin_name: String::new(),
            en_name: String::new(),
            start_time: String::new(),
            end_time: String::new(),
            obs_date: String::new(),
            province: String::new(),
            city: String::new(),
            district: String::new(),
            point_name: String::new(),
            taxon_count: 1,
            outside_type: 0,
            synced_at: String::new(),
            lat: None,
            lon: None,
            protocol: String::new(),
            duration_minutes: None,
            ml_catalog_numbers: Vec::new(),
            comments: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// `"report"`（整份大记录/清单）或 `"record"`（具体鸟种细记录）。
    pub target_kind: String,
    pub report_key: String,
    #[serde(default)]
    pub record_uid: String,
    pub folder: String,
    pub rel_path: String,
    #[serde(default)]
    pub bind_source: String,
    #[serde(default)]
    pub match_reason: String,
    /// `"active"` 或 `"rejected"`（自动匹配解绑墓碑）。
    #[serde(default = "default_active")]
    pub status: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

impl Link {
    pub fn is_active(&self) -> bool {
        self.status == "active"
    }

    pub fn norm_rel_path(&self) -> String {
        normalize_rel(&self.rel_path)
    }

    pub fn target_uid(&self) -> &str {
        if self.target_kind == "report" {
            ""
        } else {
            self.record_uid.trim()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportSummary {
    pub report_key: String,
    #[serde(default)]
    pub activity_id: Option<i64>,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub obs_date: String,
    #[serde(default)]
    pub province: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub district: String,
    #[serde(default)]
    pub point_name: String,
    #[serde(default)]
    pub species_count: usize,
    #[serde(default)]
    pub record_count: usize,
    #[serde(default)]
    pub total_individuals: u32,
    #[serde(default)]
    pub direct_photo_count: usize,
    #[serde(default)]
    pub species_photo_count: usize,
    #[serde(default)]
    pub total_bound_photos: usize,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub duration_minutes: Option<u32>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    #[serde(default)]
    pub ml_media_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedPhoto {
    pub folder: String,
    pub rel_path: String,
    #[serde(default)]
    pub date_taken: Option<String>,
    #[serde(default)]
    pub species_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub time_tolerance_minutes: u32,
    pub auto_writeback_species: bool,
    pub sync_to_atlas: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            time_tolerance_minutes: default_tolerance(),
            auto_writeback_species: true,
            sync_to_atlas: true,
        }
    }
}

pub fn normalize_rel(rel: &str) -> String {
    rel.replace('\\', "/")
}

pub fn normalize_folder(folder: &str) -> String {
    let mut norm = normalize_rel(folder.trim());
    if let Some(rest) = norm
        .strip_prefix("//?/UNC/")
        .or_else(|| norm.strip_prefix("//?/unc/"))
    {
        norm = format!("//{rest}");
    } else if let Some(rest) = norm.strip_prefix("//?/") {
        norm = rest.to_string();
    }
    let trimmed = norm.trim_end_matches('/');
    if trimmed.is_empty() && norm.starts_with('/') {
        "/".to_string()
    } else if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && norm.ends_with('/')
    {
        format!("{trimmed}/")
    } else {
        trimmed.to_string()
    }
}

pub fn sha256_short(input: &str, hex_chars: usize) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(hex_chars);
    for b in digest {
        if out.len() >= hex_chars {
            break;
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out.truncate(hex_chars);
    out
}

/// 按本地墙钟时间解析日期/时间字符串，返回 `(NaiveDateTime, has_precise_time)`。
pub fn parse_local_naive_datetime(raw: &str) -> Option<(NaiveDateTime, bool)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let core = s
        .split('+')
        .next()
        .unwrap_or(s)
        .trim_end_matches('Z')
        .trim();
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y:%m:%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y:%m:%d %H:%M",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(core, fmt) {
            return Some((dt, true));
        }
    }
    for date_fmt in ["%Y-%m-%d", "%Y:%m:%d", "%Y/%m/%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(core.get(0..10).unwrap_or(core), date_fmt) {
            return d.and_hms_opt(0, 0, 0).map(|dt| (dt, false));
        }
    }
    None
}

pub fn extract_ymd(raw: &str) -> Option<String> {
    parse_local_naive_datetime(raw).map(|(dt, _)| dt.format("%Y-%m-%d").to_string())
}

fn record_species_key(r: &StoredRecord) -> &str {
    if !r.species_cn.trim().is_empty() {
        r.species_cn.trim()
    } else if !r.latin_name.trim().is_empty() {
        r.latin_name.trim()
    } else if !r.en_name.trim().is_empty() {
        r.en_name.trim()
    } else {
        r.raw_taxon_name.trim()
    }
}

/// 汇总报告列表（等价宿主 global_db::list_birdreport_reports 的聚合口径）。
pub fn build_reports(records: &[StoredRecord], links: &[Link]) -> Vec<ReportSummary> {
    let mut direct_photos: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    let mut species_photos: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    let mut all_photos: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    for l in links {
        if !l.is_active() {
            continue;
        }
        let photo = (normalize_folder(&l.folder), l.norm_rel_path());
        all_photos
            .entry(l.report_key.clone())
            .or_default()
            .insert(photo.clone());
        if l.target_kind == "report" {
            direct_photos
                .entry(l.report_key.clone())
                .or_default()
                .insert(photo);
        } else {
            species_photos
                .entry(l.report_key.clone())
                .or_default()
                .insert(photo);
        }
    }

    let mut groups: HashMap<String, Vec<&StoredRecord>> = HashMap::new();
    for r in records {
        groups.entry(r.report_key.clone()).or_default().push(r);
    }
    let mut out: Vec<ReportSummary> = Vec::with_capacity(groups.len());
    for (report_key, recs) in groups {
        let activity_id = recs.iter().filter_map(|r| r.activity_id).max();
        let start_time = recs
            .iter()
            .map(|r| r.start_time.trim())
            .filter(|s| !s.is_empty())
            .min()
            .unwrap_or("")
            .to_string();
        let end_time = recs
            .iter()
            .map(|r| r.end_time.trim())
            .filter(|s| !s.is_empty())
            .max()
            .unwrap_or("")
            .to_string();
        let max_field = |f: fn(&StoredRecord) -> &str| {
            recs.iter()
                .map(|r| f(r).trim())
                .max()
                .unwrap_or("")
                .to_string()
        };
        let species_set: HashSet<&str> = recs
            .iter()
            .map(|r| record_species_key(r))
            .filter(|s| !s.is_empty())
            .collect();
        let total_individuals: u32 = recs.iter().map(|r| r.taxon_count.max(1)).sum();
        let protocol = recs
            .iter()
            .map(|r| r.protocol.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        let duration_minutes = recs.iter().filter_map(|r| r.duration_minutes).max();
        let lat = recs.iter().find_map(|r| r.lat);
        let lon = recs.iter().find_map(|r| r.lon);
        let ml_set: HashSet<&str> = recs
            .iter()
            .flat_map(|r| r.ml_catalog_numbers.iter().map(|s| s.trim()))
            .filter(|s| !s.is_empty())
            .collect();
        let report_key_for_link = report_key.clone();
        out.push(ReportSummary {
            report_key,
            activity_id,
            start_time,
            end_time,
            obs_date: max_field(|r| &r.obs_date),
            province: max_field(|r| &r.province),
            city: max_field(|r| &r.city),
            district: max_field(|r| &r.district),
            point_name: max_field(|r| &r.point_name),
            species_count: species_set.len(),
            record_count: recs.len(),
            total_individuals,
            direct_photo_count: direct_photos
                .get(&report_key_for_link)
                .map_or(0, HashSet::len),
            species_photo_count: species_photos
                .get(&report_key_for_link)
                .map_or(0, HashSet::len),
            total_bound_photos: all_photos.get(&report_key_for_link).map_or(0, HashSet::len),
            protocol,
            duration_minutes,
            lat,
            lon,
            ml_media_count: ml_set.len(),
        });
    }
    out.sort_by(|a, b| {
        let ka = if a.start_time.is_empty() {
            a.obs_date.clone()
        } else {
            a.start_time.clone()
        };
        let kb = if b.start_time.is_empty() {
            b.obs_date.clone()
        } else {
            b.start_time.clone()
        };
        kb.cmp(&ka).then_with(|| b.report_key.cmp(&a.report_key))
    });
    out
}

pub fn records_of_report(records: &[StoredRecord], report_key: &str) -> Vec<StoredRecord> {
    let mut out: Vec<StoredRecord> = records
        .iter()
        .filter(|r| r.report_key == report_key)
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        a.start_time
            .cmp(&b.start_time)
            .then_with(|| record_species_key(a).cmp(record_species_key(b)))
            .then_with(|| a.record_uid.cmp(&b.record_uid))
    });
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchPhotoCandidate {
    pub folder: String,
    pub rel_path: String,
    pub date_taken: Option<String>,
    pub species_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedRecordMatch {
    pub report_key: String,
    pub record_uid: String,
    pub species_cn: String,
    pub latin_name: String,
    pub folder: String,
    pub rel_path: String,
    pub match_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedReportMatch {
    pub report_key: String,
    pub folder: String,
    pub rel_path: String,
    pub match_reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchPlan {
    pub record_matches: Vec<ProposedRecordMatch>,
    pub report_matches: Vec<ProposedReportMatch>,
}

impl MatchPlan {
    pub fn total_matches(&self) -> usize {
        self.record_matches.len() + self.report_matches.len()
    }
}

pub fn time_window_match(
    photo_dt_raw: Option<&str>,
    start_raw: &str,
    end_raw: &str,
    obs_date: &str,
    tolerance_minutes: u32,
) -> Option<&'static str> {
    let photo_str = photo_dt_raw?.trim();
    let (photo_dt, photo_has_time) = parse_local_naive_datetime(photo_str)?;
    let photo_date = photo_dt.date();

    let start_parsed = parse_local_naive_datetime(start_raw);
    let end_parsed = parse_local_naive_datetime(end_raw);
    let tol = ChronoDuration::minutes(i64::from(tolerance_minutes));

    match (start_parsed, end_parsed) {
        (Some((st, true)), Some((en, true))) if photo_has_time => {
            let lo = st - tol;
            let hi = en.max(st) + tol;
            (photo_dt >= lo && photo_dt <= hi).then_some("时间窗精确命中")
        }
        (Some((st, true)), _) if photo_has_time => {
            let lo = st - tol;
            let hi = st + ChronoDuration::hours(12) + tol;
            if photo_dt >= lo && photo_dt <= hi {
                Some("起止同段命中")
            } else if photo_date == st.date() {
                Some("同日拍摄命中")
            } else {
                None
            }
        }
        (Some((st, _)), Some((en, _))) => {
            let d_lo = st.date().min(en.date());
            let d_hi = st.date().max(en.date());
            (photo_date >= d_lo && photo_date <= d_hi).then_some("同日拍摄命中")
        }
        (Some((st, _)), None) => (photo_date == st.date()).then_some("同日拍摄命中"),
        _ => {
            let (obs_dt, _) = parse_local_naive_datetime(obs_date)?;
            (photo_date == obs_dt.date()).then_some("同日拍摄命中")
        }
    }
}

fn photo_matches_record_species(photo_species: &[String], record: &StoredRecord) -> bool {
    let rec_cn = record.species_cn.trim();
    let raw_cn = record.raw_taxon_name.trim();
    let rec_latin = record.latin_name.trim();
    let rec_en = record.en_name.trim();
    photo_species.iter().any(|sp| {
        let s = sp.trim();
        if s.is_empty() {
            return false;
        }
        (!rec_cn.is_empty() && s == rec_cn)
            || (!raw_cn.is_empty() && s == raw_cn)
            || (!rec_latin.is_empty() && s.eq_ignore_ascii_case(rec_latin))
            || (!rec_en.is_empty() && s.eq_ignore_ascii_case(rec_en))
    })
}

/// 绑定/墓碑的稳定键：必须包含 `report_key`，避免跨报告的同照片记录相互误拒。
pub type LinkKey = (String, String, String, String, String);

pub fn link_key(l: &Link) -> LinkKey {
    (
        l.report_key.clone(),
        l.target_kind.clone(),
        l.target_uid().to_string(),
        normalize_folder(&l.folder),
        l.norm_rel_path(),
    )
}

/// 为单份观鸟报告计算自动匹配提案，避开已有绑定与人工解绑墓碑。
pub fn compute_report_match_plan(
    report: &ReportSummary,
    records: &[StoredRecord],
    candidates: &[MatchPhotoCandidate],
    existing_links: &[Link],
    rejected_keys: &HashSet<LinkKey>,
    tolerance_minutes: u32,
) -> MatchPlan {
    let mut active_set: HashSet<LinkKey> = HashSet::new();
    for l in existing_links {
        if l.is_active() {
            active_set.insert(link_key(l));
        }
    }

    let mut plan = MatchPlan::default();
    let mut seen_record_keys: HashSet<(String, String, String)> = HashSet::new();
    let mut seen_report_keys: HashSet<(String, String)> = HashSet::new();

    for cand in candidates {
        let norm_folder = normalize_folder(&cand.folder);
        let norm_rel = normalize_rel(&cand.rel_path);
        let Some(report_time_reason) = time_window_match(
            cand.date_taken.as_deref(),
            &report.start_time,
            &report.end_time,
            &report.obs_date,
            tolerance_minutes,
        ) else {
            continue;
        };

        let mut matched_any_record = false;
        for rec in records {
            if !photo_matches_record_species(&cand.species_names, rec) {
                continue;
            }
            let rec_reason = time_window_match(
                cand.date_taken.as_deref(),
                if rec.start_time.is_empty() {
                    &report.start_time
                } else {
                    &rec.start_time
                },
                if rec.end_time.is_empty() {
                    &report.end_time
                } else {
                    &rec.end_time
                },
                if rec.obs_date.is_empty() {
                    &report.obs_date
                } else {
                    &rec.obs_date
                },
                tolerance_minutes,
            )
            .unwrap_or(report_time_reason);

            matched_any_record = true;
            let key = (
                report.report_key.clone(),
                "record".to_string(),
                rec.record_uid.clone(),
                norm_folder.clone(),
                norm_rel.clone(),
            );
            if active_set.contains(&key) || rejected_keys.contains(&key) {
                continue;
            }
            if !seen_record_keys.insert((
                rec.record_uid.clone(),
                norm_folder.clone(),
                norm_rel.clone(),
            )) {
                continue;
            }
            let display_cn = if rec.species_cn.trim().is_empty() {
                if !rec.en_name.trim().is_empty() {
                    rec.en_name.clone()
                } else {
                    rec.raw_taxon_name.clone()
                }
            } else {
                rec.species_cn.clone()
            };
            plan.record_matches.push(ProposedRecordMatch {
                report_key: report.report_key.clone(),
                record_uid: rec.record_uid.clone(),
                species_cn: display_cn,
                latin_name: rec.latin_name.clone(),
                folder: cand.folder.clone(),
                rel_path: norm_rel.clone(),
                match_reason: format!("{rec_reason} + 物种匹配"),
            });
        }

        if !matched_any_record {
            let rep_key = (
                report.report_key.clone(),
                "report".to_string(),
                String::new(),
                norm_folder.clone(),
                norm_rel.clone(),
            );
            if !active_set.contains(&rep_key)
                && !rejected_keys.contains(&rep_key)
                && seen_report_keys.insert((norm_folder, norm_rel.clone()))
            {
                plan.report_matches.push(ProposedReportMatch {
                    report_key: report.report_key.clone(),
                    folder: cand.folder.clone(),
                    rel_path: norm_rel,
                    match_reason: report_time_reason.to_string(),
                });
            }
        }
    }
    plan
}

/// 汇总多份报告的匹配预览。
pub fn compute_match_plan_for_reports(
    reports: &[ReportSummary],
    records: &[StoredRecord],
    candidates: &[MatchPhotoCandidate],
    links: &[Link],
    tolerance_minutes: u32,
) -> MatchPlan {
    let mut combined = MatchPlan::default();
    let mut rejected_all: HashSet<LinkKey> = HashSet::new();
    for l in links {
        if l.status == "rejected" {
            rejected_all.insert(link_key(l));
        }
    }
    for rep in reports {
        let recs = records_of_report(records, &rep.report_key);
        let rep_links: Vec<Link> = links
            .iter()
            .filter(|l| l.report_key == rep.report_key)
            .cloned()
            .collect();
        let sub = compute_report_match_plan(
            rep,
            &recs,
            candidates,
            &rep_links,
            &rejected_all,
            tolerance_minutes,
        );
        combined.record_matches.extend(sub.record_matches);
        combined.report_matches.extend(sub.report_matches);
    }
    combined
}

/// 写入物种时判断现有主体是否已包含目标物种（按中文名精确、学名忽略大小写）。
pub fn subject_matches_species(
    existing_cn: &str,
    existing_latin: &str,
    target_cn: &str,
    target_latin: &str,
) -> bool {
    let cn = target_cn.trim();
    let lat = target_latin.trim();
    (!lat.is_empty() && existing_latin.trim().eq_ignore_ascii_case(lat))
        || (!cn.is_empty() && existing_cn.trim() == cn)
}

pub fn unbind_link(links: &mut Vec<Link>, idx: usize, now: &str) -> bool {
    if idx >= links.len() {
        return false;
    }
    if links[idx].bind_source == "auto" {
        links[idx].status = "rejected".to_string();
        links[idx].updated_at = now.to_string();
    } else {
        links.remove(idx);
    }
    true
}

pub fn unbind_token(link: &Link) -> String {
    let key = link_key(link);
    let bytes = serde_json::to_vec(&key).unwrap_or_default();
    BASE64_URL.encode(bytes)
}

pub fn find_link_by_token(links: &[Link], token: &str) -> Option<usize> {
    links.iter().position(|link| unbind_token(link) == token)
}

pub fn upsert_link(
    links: &mut Vec<Link>,
    target_kind: &str,
    report_key: &str,
    record_uid: &str,
    folder: &str,
    rel_path: &str,
    bind_source: &str,
    match_reason: &str,
    now: &str,
) -> bool {
    let norm_folder = normalize_folder(folder);
    let norm_rel = normalize_rel(rel_path);
    let target_uid = if target_kind == "report" {
        ""
    } else {
        record_uid.trim()
    };
    if let Some(existing) = links.iter_mut().find(|l| {
        l.target_kind == target_kind
            && l.report_key == report_key
            && l.target_uid() == target_uid
            && normalize_folder(&l.folder) == norm_folder
            && l.norm_rel_path() == norm_rel
    }) {
        if bind_source == "auto" && existing.status == "rejected" {
            return false;
        }
        existing.bind_source = bind_source.to_string();
        if !match_reason.is_empty() {
            existing.match_reason = match_reason.to_string();
        }
        existing.status = "active".to_string();
        existing.updated_at = now.to_string();
        return true;
    }
    links.push(Link {
        target_kind: target_kind.to_string(),
        report_key: report_key.to_string(),
        record_uid: target_uid.to_string(),
        folder: folder.to_string(),
        rel_path: norm_rel,
        bind_source: bind_source.to_string(),
        match_reason: match_reason.to_string(),
        status: "active".to_string(),
        created_at: now.to_string(),
        updated_at: now.to_string(),
    });
    true
}

pub fn available_years(reports: &[ReportSummary]) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();
    for report in reports {
        let date = report.obs_date.trim();
        if date.chars().count() >= 4 {
            set.insert(date.chars().take(4).collect::<String>());
        }
    }
    let mut years: Vec<String> = set.into_iter().collect();
    years.sort_by(|a, b| b.cmp(a));
    years
}

pub fn report_date_label(report: &ReportSummary) -> String {
    if !report.start_time.trim().is_empty() {
        if !report.end_time.trim().is_empty() && report.end_time.trim() != report.start_time.trim()
        {
            format!("{} 至 {}", report.start_time.trim(), report.end_time.trim())
        } else {
            report.start_time.trim().to_string()
        }
    } else if !report.obs_date.trim().is_empty() {
        report.obs_date.trim().to_string()
    } else {
        "日期未知".to_string()
    }
}

pub fn report_location_label(report: &ReportSummary) -> String {
    let parts: Vec<&str> = [
        report.province.trim(),
        report.city.trim(),
        report.district.trim(),
        report.point_name.trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    if parts.is_empty() {
        "地点未知".to_string()
    } else {
        parts.join(" ")
    }
}

pub fn report_option_label(report: &ReportSummary) -> String {
    format!(
        "{} {}",
        report_date_label(report),
        report_location_label(report)
    )
}

pub fn link_display(
    link: &Link,
    records: &[StoredRecord],
    reports: &HashMap<String, ReportSummary>,
    whole_report_label: &str,
) -> (String, String) {
    let source = if link.bind_source == "auto" {
        "自动绑定"
    } else {
        "手动绑定"
    };
    if link.target_kind == "report" {
        let base = reports
            .get(&link.report_key)
            .map(report_option_label)
            .unwrap_or_else(|| link.report_key.clone());
        (whole_report_label.to_string(), format!("{base}  {source}"))
    } else {
        let rec = records.iter().find(|r| r.record_uid == link.record_uid);
        let title = rec
            .map(|r| {
                let name = record_species_key(r);
                if name.is_empty() {
                    "鸟种记录".to_string()
                } else {
                    name.to_string()
                }
            })
            .unwrap_or_else(|| "鸟种记录".to_string());
        let sub = match rec {
            Some(r) => {
                let date = if r.obs_date.trim().is_empty() {
                    r.start_time.trim().to_string()
                } else {
                    r.obs_date.trim().to_string()
                };
                let place = if !r.point_name.trim().is_empty() {
                    r.point_name.trim().to_string()
                } else if !r.city.trim().is_empty() {
                    r.city.trim().to_string()
                } else {
                    r.province.trim().to_string()
                };
                format!("{date} {place}  {source}")
            }
            None => format!("{}  {source}", link.match_reason),
        };
        (title, sub)
    }
}

pub fn filtered_reports<'a>(
    reports: &'a [ReportSummary],
    search_query: &str,
    year_filter: Option<&str>,
    binding_filter: &str,
) -> Vec<&'a ReportSummary> {
    let query = search_query.trim().to_ascii_lowercase();
    reports
        .iter()
        .filter(|report| {
            if let Some(year) = year_filter
                && !report.obs_date.starts_with(year)
            {
                return false;
            }
            match binding_filter {
                "bound" => {
                    if report.total_bound_photos == 0 {
                        return false;
                    }
                }
                "unbound" => {
                    if report.total_bound_photos > 0 {
                        return false;
                    }
                }
                _ => {}
            }
            if !query.is_empty() {
                let hay = format!(
                    "{} {} {} {} {} {} {}",
                    report.obs_date,
                    report.province,
                    report.city,
                    report.district,
                    report.point_name,
                    report.report_key,
                    report.protocol
                )
                .to_ascii_lowercase();
                if !hay.contains(&query) {
                    return false;
                }
            }
            true
        })
        .collect()
}
