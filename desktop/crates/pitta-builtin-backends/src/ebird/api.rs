//! eBird API 2.0 官方只读客户端（`X-eBirdApiToken`）。
//!
//! 用于按清单号 / 分享链接快速拉取单份或批量观鸟清单，并按需缓存热点点位与物种编码映射。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use crate::birding_sync_core::model::StoredRecord;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::parser::{
    build_start_end_time, has_cjk, make_ebird_record_uid, make_ebird_report_key, parse_ebird_date,
    parse_ebird_time,
};
use super::species::{self, normalize_province};

pub const DEFAULT_API_BASE: &str = "https://api.ebird.org/v2";
const USER_AGENT: &str = "Pitta-eBird-Sync/0.2.0";

#[derive(Debug)]
pub enum ApiError {
    InvalidApiKey,
    NotFound(String),
    RateLimited,
    Http(String),
    Json(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidApiKey => write!(f, "eBird API Key 无效或未授权，请检查配置"),
            Self::NotFound(id) => {
                write!(f, "未找到清单 {id}（请确认清单编号正确且非受限隐私清单）")
            }
            Self::RateLimited => write!(f, "eBird API 请求过于频繁，请稍后重试"),
            Self::Http(msg) => write!(f, "网络请求失败：{msg}"),
            Self::Json(msg) => write!(f, "响应解析失败：{msg}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err.to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedTaxon {
    pub species_code: String,
    pub cn_name: String,
    pub latin_name: String,
    pub en_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HotspotInfo {
    pub loc_id: String,
    pub name: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub subnational1_code: String,
    pub subnational2_name: String,
}

#[derive(Debug, Clone)]
pub struct RemoteChecklistObs {
    pub species_code: String,
    pub count: u32,
    pub comments: String,
}

#[derive(Debug, Clone)]
pub struct RemoteChecklist {
    pub sub_id: String,
    pub loc_id: String,
    pub obs_dt: String,
    pub duration_minutes: Option<u32>,
    pub protocol: String,
    pub comments: String,
    pub obs: Vec<RemoteChecklistObs>,
}

fn make_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// 从任意文本或分享链接中提取合法 eBird 清单编号（`S` + 5~15 位数字，去重保序）。
pub fn parse_checklist_ids(raw: &str) -> Vec<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if (b == b'S' || b == b's') && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let digit_len = j - (i + 1);
            let next_ok = j >= bytes.len() || !bytes[j].is_ascii_alphabetic();
            if (5..=15).contains(&digit_len) && next_ok {
                let id = format!("S{}", &raw[i + 1..j]);
                if seen.insert(id.clone()) {
                    out.push(id);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn map_protocol_id(protocol_id: &str) -> String {
    match protocol_id.trim() {
        "P21" => "Stationary".to_string(),
        "P22" => "Traveling".to_string(),
        "P20" => "Incidental".to_string(),
        "P23" => "Area".to_string(),
        "P62" => "Historical".to_string(),
        other => other.to_string(),
    }
}

fn parse_obs_count(obs: &Value) -> u32 {
    if let Some(s) = obs.get("howManyStr").and_then(Value::as_str) {
        let t = s.trim();
        if let Ok(v) = t.parse::<u32>() {
            return v.max(1);
        }
    }
    if let Some(n) = obs.get("howManyAtleast").and_then(Value::as_u64) {
        return (n as u32).max(1);
    }
    1
}

fn get_json(url: &str, api_key: &str, not_found_ctx: &str) -> Result<(u16, String), ApiError> {
    let agent = make_agent();
    let mut resp = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json")
        .header("X-eBirdApiToken", api_key.trim())
        .call()
        .map_err(|e| ApiError::Http(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| ApiError::Http(e.to_string()))?;

    match status {
        200..=299 => Ok((status, body)),
        401 | 403 => Err(ApiError::InvalidApiKey),
        404 => Err(ApiError::NotFound(not_found_ctx.to_string())),
        429 => Err(ApiError::RateLimited),
        _ => Err(ApiError::Http(format!("HTTP {status}"))),
    }
}

pub fn fetch_checklist(
    base_url: &str,
    api_key: &str,
    sub_id: &str,
) -> Result<RemoteChecklist, ApiError> {
    let base = base_url.trim_end_matches('/');
    let sid = sub_id.trim().to_ascii_uppercase();
    let url = format!("{base}/product/checklist/view/{sid}");
    let (_, body) = get_json(&url, api_key, &sid)?;
    let v: Value = serde_json::from_str(&body)?;

    let resolved_sub_id = v
        .get("subId")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or(sid);
    let loc_id = v
        .get("locId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let obs_dt = v
        .get("obsDt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let duration_minutes = v
        .get("durationHrs")
        .and_then(Value::as_f64)
        .filter(|&h| h.is_finite() && h > 0.0)
        .map(|h| (h * 60.0).round() as u32);
    let protocol = v
        .get("protocolId")
        .and_then(Value::as_str)
        .map(map_protocol_id)
        .unwrap_or_default();
    let comments = v
        .get("comments")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let mut obs = Vec::new();
    if let Some(arr) = v.get("obs").and_then(Value::as_array) {
        for item in arr {
            let species_code = item
                .get("speciesCode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if species_code.is_empty() {
                continue;
            }
            let item_comments = item
                .get("comments")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            obs.push(RemoteChecklistObs {
                species_code,
                count: parse_obs_count(item),
                comments: item_comments,
            });
        }
    }

    Ok(RemoteChecklist {
        sub_id: resolved_sub_id,
        loc_id,
        obs_dt,
        duration_minutes,
        protocol,
        comments,
        obs,
    })
}

pub fn fetch_hotspot_info(
    base_url: &str,
    api_key: &str,
    loc_id: &str,
) -> Result<Option<HotspotInfo>, ApiError> {
    let loc = loc_id.trim();
    if loc.is_empty() {
        return Ok(None);
    }
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/ref/hotspot/info/{loc}");
    match get_json(&url, api_key, loc) {
        Ok((_, body)) => {
            let v: Value = serde_json::from_str(&body)?;
            let name = v
                .get("name")
                .or_else(|| v.get("locName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let lat = v.get("lat").and_then(Value::as_f64);
            let lon = v
                .get("lng")
                .or_else(|| v.get("lon"))
                .and_then(Value::as_f64);
            let subnational1_code = v
                .get("subnational1Code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let subnational2_name = v
                .get("subnational2Name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            Ok(Some(HotspotInfo {
                loc_id: loc.to_string(),
                name,
                lat,
                lon,
                subnational1_code,
                subnational2_name,
            }))
        }
        Err(ApiError::NotFound(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn fetch_taxonomy_subset(
    base_url: &str,
    api_key: &str,
    species_codes: &[String],
) -> Result<Vec<CachedTaxon>, ApiError> {
    let mut unique: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for code in species_codes {
        let c = code.trim();
        if !c.is_empty() && seen.insert(c.to_string()) {
            unique.push(c.to_string());
        }
    }
    if unique.is_empty() {
        return Ok(Vec::new());
    }

    let base = base_url.trim_end_matches('/');
    let normalizer = species::index();
    let mut out = Vec::new();

    for chunk in unique.chunks(80) {
        let joined = chunk.join(",");
        let url = format!("{base}/ref/taxonomy/ebird?fmt=json&locale=zh&species={joined}");
        let (_, body) = get_json(&url, api_key, &joined)?;
        let arr: Vec<Value> = serde_json::from_str(&body)?;
        for item in arr {
            let code = item
                .get("speciesCode")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if code.is_empty() {
                continue;
            }
            let sci = item
                .get("sciName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let com = item
                .get("comName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let (raw_cn, raw_en) = if has_cjk(com) { (com, "") } else { ("", com) };
            let (cn_name, latin_name, en_name, _) = normalizer.normalize(raw_cn, sci, raw_en);
            out.push(CachedTaxon {
                species_code: code,
                cn_name,
                latin_name,
                en_name,
            });
        }
    }
    Ok(out)
}

/// 将单份 eBird API 清单转换为与 CSV 通道键口径完全一致的 `StoredRecord` 列表。
pub fn checklist_to_stored_records(
    checklist: &RemoteChecklist,
    hotspot: Option<&HotspotInfo>,
    taxonomy_cache: &HashMap<String, CachedTaxon>,
    synced_at: &str,
) -> Vec<StoredRecord> {
    let date = parse_ebird_date(&checklist.obs_dt);
    let time_part = checklist
        .obs_dt
        .split([' ', 'T'])
        .nth(1)
        .unwrap_or("")
        .trim();
    let parsed_time = parse_ebird_time(time_part);

    let (obs_date, start_time, end_time) = match date {
        Some(d) => {
            let ymd = d.format("%Y-%m-%d").to_string();
            let (st, en) = build_start_end_time(d, parsed_time, checklist.duration_minutes);
            (ymd, st, en)
        }
        None => (String::new(), checklist.obs_dt.clone(), String::new()),
    };

    let (province, city, point_name, lat, lon) = match hotspot {
        Some(hs) => (
            normalize_province(&hs.subnational1_code),
            hs.subnational2_name.clone(),
            if hs.name.is_empty() {
                checklist.loc_id.clone()
            } else {
                hs.name.clone()
            },
            hs.lat,
            hs.lon,
        ),
        None => (
            String::new(),
            String::new(),
            checklist.loc_id.clone(),
            None,
            None,
        ),
    };

    let report_key = make_ebird_report_key(
        &checklist.sub_id,
        &obs_date,
        &start_time,
        &province,
        &city,
        &point_name,
    );

    let mut out = Vec::with_capacity(checklist.obs.len());
    let mut dup_counter: HashMap<String, usize> = HashMap::new();
    let normalizer = species::index();

    for ob in &checklist.obs {
        let (species_cn, latin_name, en_name, raw_taxon_name) =
            if let Some(tax) = taxonomy_cache.get(&ob.species_code) {
                let (cn, lat, en, _) =
                    normalizer.normalize(&tax.cn_name, &tax.latin_name, &tax.en_name);
                let raw = if !tax.en_name.is_empty() {
                    tax.en_name.clone()
                } else if !tax.latin_name.is_empty() {
                    tax.latin_name.clone()
                } else {
                    ob.species_code.clone()
                };
                (cn, lat, en, raw)
            } else {
                (
                    String::new(),
                    String::new(),
                    String::new(),
                    ob.species_code.clone(),
                )
            };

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

        let comments = match (
            ob.comments.trim().is_empty(),
            checklist.comments.trim().is_empty(),
        ) {
            (false, false) if ob.comments.trim() != checklist.comments.trim() => {
                format!("{}；{}", ob.comments.trim(), checklist.comments.trim())
            }
            (false, _) => ob.comments.trim().to_string(),
            (true, false) => checklist.comments.trim().to_string(),
            (true, true) => String::new(),
        };

        out.push(StoredRecord {
            record_uid,
            report_key: report_key.clone(),
            serial_id: checklist.sub_id.clone(),
            raw_taxon_name,
            species_cn,
            latin_name,
            en_name,
            start_time: start_time.clone(),
            end_time: end_time.clone(),
            obs_date: obs_date.clone(),
            province: province.clone(),
            city: city.clone(),
            point_name: point_name.clone(),
            taxon_count: ob.count.max(1),
            synced_at: synced_at.to_string(),
            lat,
            lon,
            protocol: checklist.protocol.clone(),
            duration_minutes: checklist.duration_minutes,
            comments,
            ..StoredRecord::default()
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::parser::parse_ebird_bytes;
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn test_parse_checklist_ids_urls_and_dedup() {
        let input = "https://ebird.org/checklist/S123456789 \n https://ebird.org/mychecklists?subID=s987654321, S123456789 fooS111111";
        let ids = parse_checklist_ids(input);
        assert_eq!(
            ids,
            vec!["S123456789".to_string(), "S987654321".to_string()]
        );
    }

    #[test]
    fn test_make_agent_disables_redirects_and_never_forwards_api_key() {
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_clone = Arc::clone(&target_hit);
        target_listener.set_nonblocking(true).unwrap();

        let redirect_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect_addr = redirect_listener.local_addr().unwrap();
        let redirect_thread = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = redirect_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let target_thread = std::thread::spawn(move || {
            for _ in 0..20 {
                if target_listener.accept().is_ok() {
                    target_hit_clone.store(true, Ordering::SeqCst);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        let agent = make_agent();
        let resp = agent
            .get(&format!(
                "http://{redirect_addr}/v2/product/checklist/view/S123456"
            ))
            .header("X-eBirdApiToken", "secret-ebird-key")
            .call()
            .unwrap();
        assert_eq!(resp.status().as_u16(), 302);
        let _ = redirect_thread.join();
        let _ = target_thread.join();
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never be contacted or receive X-eBirdApiToken"
        );
    }

    #[test]
    fn test_fetch_checklist_hotspot_taxonomy_and_key_parity_with_csv() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("");
                assert!(
                    req.to_ascii_lowercase()
                        .contains("x-ebirdapitoken: test-key"),
                    "missing token header in {req}"
                );
                let body = if path == "/product/checklist/view/S123456789" {
                    r#"{
                        "subId": "S123456789",
                        "locId": "L1001",
                        "obsDt": "2026-12-10 08:30",
                        "durationHrs": 1.5,
                        "protocolId": "P22",
                        "comments": "清晨观鸟",
                        "obs": [
                            { "speciesCode": "comkin1", "howManyStr": "2", "comments": "水上飞过" }
                        ]
                    }"#
                } else if path == "/ref/hotspot/info/L1001" {
                    r#"{
                        "locId": "L1001",
                        "name": "玄武湖",
                        "lat": 32.071,
                        "lng": 118.798,
                        "subnational1Code": "CN-32",
                        "subnational2Name": "南京市"
                    }"#
                } else if path.starts_with("/ref/taxonomy/ebird") {
                    r#"[
                        { "speciesCode": "comkin1", "sciName": "Alcedo atthis", "comName": "普通翠鸟" }
                    ]"#
                } else {
                    "{}"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let base = format!("http://{addr}");
        let cl = fetch_checklist(&base, "test-key", "S123456789").unwrap();
        let hs = fetch_hotspot_info(&base, "test-key", &cl.loc_id).unwrap();
        let taxes = fetch_taxonomy_subset(&base, "test-key", &["comkin1".to_string()]).unwrap();
        server.join().unwrap();

        let mut cache = HashMap::new();
        for t in taxes {
            cache.insert(t.species_code.clone(), t);
        }
        let api_records = checklist_to_stored_records(&cl, hs.as_ref(), &cache, "t1");
        assert_eq!(api_records.len(), 1);

        let csv = "Submission ID,Common Name,Scientific Name,Count,State/Province,County,Location,Latitude,Longitude,Date,Time,Protocol,Duration (Min)\n\
                   S123456789,Common Kingfisher,Alcedo atthis,2,CN-32,南京市,玄武湖,32.071,118.798,2026-12-10,08:30 AM,Traveling,90\n";
        let csv_parsed = parse_ebird_bytes(csv.as_bytes(), "MyEBirdData.csv", "t2").unwrap();

        assert_eq!(api_records[0].report_key, csv_parsed.records[0].report_key);
        assert_eq!(api_records[0].record_uid, csv_parsed.records[0].record_uid);
        assert_eq!(api_records[0].species_cn, csv_parsed.records[0].species_cn);
        assert_eq!(api_records[0].start_time, csv_parsed.records[0].start_time);
        assert_eq!(api_records[0].end_time, csv_parsed.records[0].end_time);
    }
}
