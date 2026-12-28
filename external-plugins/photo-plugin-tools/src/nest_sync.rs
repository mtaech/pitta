//! Nest 个人行程与目击同步客户端（从 photo-engine::nest_sync 迁入插件进程）。
//!
//! - `POST /api/auth/login` 获取 session_token；
//! - `POST /api/me/photos` 上传 1024px 代表照缩略图（服务端 503 时优雅降级）；
//! - `POST /api/me/sync` 按日聚合确定性行程与目击记录（每批 ≤ 500 条）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Cursor;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use image::codecs::jpeg::JpegEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_BATCH_SIZE: usize = 500;

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct NestLoginResponse {
    pub id: i64,
    pub username: String,
    pub role: String,
    #[serde(default)]
    pub session_token: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NestObservationInput {
    pub folder: String,
    pub rel_path: String,
    pub subject_index: usize,
    pub sci_name: String,
    pub zh_name: String,
    pub observed_at: Option<String>,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    #[serde(default)]
    pub location_name: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TripDto {
    pub client_uid: String,
    pub source: String,
    pub title: String,
    pub location_name: String,
    pub start_time: String,
    pub end_time: Option<String>,
    pub start_lat: Option<f64>,
    pub start_lng: Option<f64>,
    pub protocol: String,
    pub distance_km: Option<f64>,
    pub duration_minutes: Option<i64>,
    pub notes: Option<String>,
    pub is_completed: bool,
    pub updated_at: String,
    pub deleted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ObservationDto {
    pub client_uid: String,
    pub trip_client_uid: Option<String>,
    pub source: String,
    pub species_id: Option<i64>,
    pub avibase_id: Option<String>,
    pub sci_name: String,
    pub zh_name: String,
    pub count: i64,
    pub observed_at: String,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub altitude: Option<f64>,
    pub location_name: Option<String>,
    pub photo_urls: Vec<String>,
    pub notes: Option<String>,
    pub updated_at: String,
    pub deleted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPushRequest {
    pub trips: Vec<TripDto>,
    pub observations: Vec<ObservationDto>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SyncPushResponse {
    pub server_time: String,
    pub accepted_trips: usize,
    pub skipped_trips: usize,
    pub accepted_observations: usize,
    pub skipped_observations: usize,
    #[serde(default)]
    pub uploaded_photos: usize,
}

#[derive(Debug, Deserialize)]
struct UploadPhotoResponse {
    url: String,
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    message: String,
}

fn sha256_prefix(input: &str, hex_chars: usize) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(hex_chars);
    for b in digest {
        if out.len() >= hex_chars {
            break;
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out.truncate(hex_chars);
    out
}

/// 将 EXIF 时间（`YYYY:MM:DD HH:MM:SS` / RFC 3339）规范化为 RFC 3339 UTC。
/// 不带时区的 EXIF 时间按相机本地时区解释，再换算成 UTC。
pub fn normalize_timestamp(raw: Option<&str>, fallback_now: &str) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback_now.to_string();
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return dt.with_timezone(&Utc).to_rfc3339();
    }
    for fmt in [
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y:%m:%d %H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            if let Some(local) = Local.from_local_datetime(&naive).earliest() {
                return local.with_timezone(&Utc).to_rfc3339();
            }
            return naive.and_utc().to_rfc3339();
        }
    }
    fallback_now.to_string()
}

/// 行程按拍摄地本地日期聚合：不带时区的 EXIF 时间取本地日期，
/// 避免换算 UTC 后跨零点导致行程日期偏移。
fn capture_day_key(raw: Option<&str>, normalized: &str) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return normalized.get(0..10).unwrap_or("unknown").to_string();
    };
    if DateTime::parse_from_rfc3339(s).is_ok() {
        return normalized.get(0..10).unwrap_or("unknown").to_string();
    }
    for fmt in [
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y:%m:%d %H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            return naive.format("%Y-%m-%d").to_string();
        }
    }
    normalized.get(0..10).unwrap_or("unknown").to_string()
}

/// 按拍摄日期分组构造确定性行程与目击载荷。
pub fn build_sync_payload(
    items: &[NestObservationInput],
    folder_label: &str,
    now_rfc3339: &str,
) -> SyncPushRequest {
    let mut trips_by_date: BTreeMap<String, TripDto> = BTreeMap::new();
    let mut observations = Vec::with_capacity(items.len());
    let clean_label = folder_label.trim();
    let base_title = if clean_label.is_empty() {
        "桌面端观鸟记录"
    } else {
        clean_label
    };

    for item in items {
        let sci = item.sci_name.trim();
        if sci.is_empty() {
            continue;
        }
        let observed_at = normalize_timestamp(item.observed_at.as_deref(), now_rfc3339);
        let day_key = capture_day_key(item.observed_at.as_deref(), &observed_at);
        let trip_uid = format!(
            "desktop-trip-{day_key}-{}",
            sha256_prefix(&format!("{}|{}", item.folder, day_key), 12)
        );
        trips_by_date
            .entry(day_key.clone())
            .and_modify(|t| {
                if observed_at < t.start_time {
                    t.start_time = observed_at.clone();
                }
                if t.end_time
                    .as_deref()
                    .map_or(true, |e| observed_at.as_str() > e)
                {
                    t.end_time = Some(observed_at.clone());
                }
                if t.start_lat.is_none() && item.lat.is_some() {
                    t.start_lat = item.lat;
                    t.start_lng = item.lng;
                }
            })
            .or_insert_with(|| TripDto {
                client_uid: trip_uid.clone(),
                source: "desktop".to_string(),
                title: format!("{base_title} ({day_key})"),
                location_name: item.location_name.clone().unwrap_or_default(),
                start_time: observed_at.clone(),
                end_time: Some(observed_at.clone()),
                start_lat: item.lat,
                start_lng: item.lng,
                protocol: "Incidental".to_string(),
                distance_km: None,
                duration_minutes: None,
                notes: Some(format!("由桌面端目录导入: {}", item.folder)),
                is_completed: true,
                updated_at: now_rfc3339.to_string(),
                deleted_at: None,
            });
        let obs_uid = format!(
            "desktop-obs-{}",
            sha256_prefix(
                &format!("{}|{}|{}", item.folder, item.rel_path, item.subject_index),
                24
            )
        );
        observations.push(ObservationDto {
            client_uid: obs_uid,
            trip_client_uid: Some(trip_uid),
            source: "desktop".to_string(),
            species_id: None,
            avibase_id: None,
            sci_name: sci.to_string(),
            zh_name: item.zh_name.trim().to_string(),
            count: 1,
            observed_at,
            lat: item.lat,
            lng: item.lng,
            altitude: None,
            location_name: item.location_name.clone(),
            photo_urls: Vec::new(),
            notes: item.notes.clone(),
            updated_at: now_rfc3339.to_string(),
            deleted_at: None,
        });
    }

    SyncPushRequest {
        trips: trips_by_date.into_values().collect(),
        observations,
    }
}

fn make_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into()
}

/// 校验主机名或 IPv4 字面量（RFC 1123 子集，拒绝全数字伪 IPv4）。
fn is_valid_host_or_ipv4(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    let mut all_numeric_labels = true;
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        if !label.bytes().all(|b| b.is_ascii_digit()) {
            all_numeric_labels = false;
        }
    }
    // 纯数字标签且未能解析为合法 IPv4（如 999.999.999.999）必须拒绝
    !all_numeric_labels
}

/// 校验 Nest 服务地址：必须为 https://，仅放行 http://localhost、http://127.0.0.1 与 http://[::1]。
/// 禁止查询串 (`?`)、锚点 (`#`)、userinfo (`@`) 与非法主机/端口语法。
pub fn validate_server_url(server_url: &str) -> Result<String, String> {
    let trimmed = server_url.trim();
    if trimmed.is_empty() {
        return Err("Nest 服务端地址未配置".to_string());
    }
    let Some((scheme_raw, rest_raw)) = trimmed.split_once("://") else {
        return Err("Nest 服务地址必须使用 https://".to_string());
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err("Nest 服务地址必须使用 https://".to_string());
    }
    if rest_raw.is_empty()
        || rest_raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || rest_raw.contains(['?', '#', '\\'])
    {
        return Err("Nest 服务地址格式无效（不允许包含查询参数、锚点或空白字符）".to_string());
    }
    let (authority, path_raw) = match rest_raw.split_once('/') {
        Some((auth, path)) => (auth, Some(path)),
        None => (rest_raw, None),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("Nest 服务地址格式无效（不允许包含用户信息）".to_string());
    }
    let (host, port_str, is_ipv6_loopback) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_str, after_close)) = after_open.split_once(']') else {
            return Err("Nest 服务地址 IPv6 主机格式无效".to_string());
        };
        let ipv6: std::net::Ipv6Addr = ipv6_str
            .parse()
            .map_err(|_| "Nest 服务地址 IPv6 主机格式无效".to_string())?;
        let port = if after_close.is_empty() {
            None
        } else if let Some(p) = after_close.strip_prefix(':') {
            Some(p)
        } else {
            return Err("Nest 服务地址主机与端口格式无效".to_string());
        };
        (ipv6_str, port, ipv6.is_loopback())
    } else {
        if authority.contains('[') || authority.contains(']') {
            return Err("Nest 服务地址主机格式无效".to_string());
        }
        let (h, p) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if !is_valid_host_or_ipv4(h) {
            return Err("Nest 服务地址主机名格式无效".to_string());
        }
        (h, p, false)
    };
    if let Some(p) = port_str {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Nest 服务地址端口格式无效".to_string());
        }
        let port: u16 = p
            .parse()
            .map_err(|_| "Nest 服务地址端口超出有效范围 (1-65535)".to_string())?;
        if port == 0 {
            return Err("Nest 服务地址端口超出有效范围 (1-65535)".to_string());
        }
    }
    if scheme == "http" {
        let host_lower = host.to_ascii_lowercase();
        if host_lower != "localhost" && host_lower != "127.0.0.1" && !is_ipv6_loopback {
            return Err(
                "Nest 服务地址必须使用 https://（仅允许 http://localhost、http://127.0.0.1 或 http://[::1]）"
                    .to_string(),
            );
        }
    }
    let clean_path = path_raw.map(|p| p.trim_end_matches('/')).unwrap_or("");
    if clean_path.is_empty() {
        Ok(format!("{scheme}://{authority}"))
    } else {
        Ok(format!("{scheme}://{authority}/{clean_path}"))
    }
}

fn extract_api_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<ApiErrorBody>(body)
        .ok()
        .map(|e| {
            if !e.message.is_empty() {
                e.message
            } else {
                e.error
            }
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| body.trim().to_string());
    format!("服务端返回错误（HTTP {status}）: {msg}")
}

/// 登录 Nest 服务端获取 Bearer session_token。
pub fn login(
    server_url: &str,
    username: &str,
    password: &str,
) -> Result<NestLoginResponse, String> {
    let base = validate_server_url(server_url)?;
    let url = format!("{base}/api/auth/login");
    let body = serde_json::json!({ "username": username.trim(), "password": password });
    let agent = make_agent();
    let mut resp = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .send(body.to_string().as_bytes())
        .map_err(|e| format!("HTTP 请求失败: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("HTTP 请求失败: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(extract_api_error(status, &text));
    }
    let parsed: NestLoginResponse =
        serde_json::from_str(&text).map_err(|e| format!("响应解析失败: {e}"))?;
    if parsed.session_token.is_empty() {
        return Err(
            "服务端未返回 session_token，请确认 Nest 服务端已升级至 Phase 2.1+".to_string(),
        );
    }
    Ok(parsed)
}

fn png_to_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?.to_rgb8();
    let mut jpeg_bytes = Vec::with_capacity(128 * 1024);
    let mut cursor = Cursor::new(&mut jpeg_bytes);
    let mut enc = JpegEncoder::new_with_quality(&mut cursor, 82);
    enc.encode(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    )
    .ok()?;
    if jpeg_bytes.is_empty() || jpeg_bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    Some(jpeg_bytes)
}

/// 连续上传连接失败达到该阈值后中止整批同步，避免每个物种都卡满 20s 超时。
const MAX_CONSECUTIVE_UPLOAD_TRANSPORT_ERRORS: usize = 2;
/// 连续非鉴权/非网络上传错误（如 4xx/5xx）达到该阈值后跳过剩余缩略图上传。
const MAX_CONSECUTIVE_UPLOAD_OTHER_ERRORS: usize = 3;

#[derive(Debug)]
enum UploadPhotoError {
    /// 401/403：登录态失效或无权限，必须立即中止整批同步。
    Auth(String),
    /// 连接失败/超时/读取失败。
    Transport(String),
    /// 单张缩略图服务端错误或响应解析错误。
    Other,
}

/// 上传代表照（PNG 字节来源由调用方提供）；服务端未配置 OSS（503）时返回 `Ok(None)`。
fn upload_photo_thumbnail(
    agent: &ureq::Agent,
    base: &str,
    token: &str,
    jpeg_bytes: &[u8],
) -> Result<Option<String>, UploadPhotoError> {
    let boundary = "----NestDesktopThumbBoundary9f8a7b6c";
    let mut body = Vec::with_capacity(jpeg_bytes.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"thumb.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(jpeg_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let url = format!("{base}/api/me/photos");
    let mut resp = agent
        .post(&url)
        .header(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .header("Authorization", &format!("Bearer {token}"))
        .send(body.as_slice())
        .map_err(|e| UploadPhotoError::Transport(format!("HTTP 请求失败: {e}")))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| UploadPhotoError::Transport(format!("HTTP 请求失败: {e}")))?;
    if status == 503 {
        return Ok(None);
    }
    if status == 401 || status == 403 {
        return Err(UploadPhotoError::Auth(extract_api_error(status, &text)));
    }
    if !(200..300).contains(&status) {
        return Err(UploadPhotoError::Other);
    }
    let parsed: UploadPhotoResponse =
        serde_json::from_str(&text).map_err(|_| UploadPhotoError::Other)?;
    Ok(Some(parsed.url))
}

/// 批量推送观鸟记录到 Nest。`thumbnail_png` 接收相对路径并返回 PNG 缩略图字节（由宿主服务提供）。
pub fn push_observations<F>(
    server_url: &str,
    session_token: &str,
    items: &[NestObservationInput],
    folder_label: &str,
    mut thumbnail_png: F,
) -> Result<SyncPushResponse, String>
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let base = validate_server_url(server_url)?;
    let token = session_token.trim();
    if token.is_empty() {
        return Err("尚未登录 Nest 账号".to_string());
    }
    let now = Utc::now().to_rfc3339();
    let mut payload = build_sync_payload(items, folder_label, &now);
    if payload.observations.is_empty() {
        return Err("没有可同步的已识别鸟种记录".to_string());
    }
    let agent = make_agent();
    let mut agg = SyncPushResponse::default();
    let mut path_by_obs_uid: HashMap<String, String> = HashMap::new();
    for item in items {
        if item.sci_name.trim().is_empty() {
            continue;
        }
        let obs_uid = format!(
            "desktop-obs-{}",
            sha256_prefix(
                &format!("{}|{}|{}", item.folder, item.rel_path, item.subject_index),
                24
            )
        );
        path_by_obs_uid
            .entry(obs_uid)
            .or_insert_with(|| item.rel_path.clone());
    }
    let mut uploaded_species_keys: HashSet<(String, String)> = HashSet::new();
    let mut oss_disabled = false;
    let mut consecutive_transport_errors: usize = 0;
    let mut consecutive_other_errors: usize = 0;
    for obs in &mut payload.observations {
        if oss_disabled {
            break;
        }
        let key = (
            obs.trip_client_uid.clone().unwrap_or_default(),
            obs.sci_name.to_lowercase(),
        );
        if !uploaded_species_keys.insert(key) {
            continue;
        }
        if let Some(rel_path) = path_by_obs_uid.get(&obs.client_uid) {
            let png = thumbnail_png(rel_path);
            let Some(jpeg) = png.as_deref().and_then(png_to_jpeg) else {
                continue;
            };
            match upload_photo_thumbnail(&agent, &base, token, &jpeg) {
                Ok(Some(url)) => {
                    consecutive_transport_errors = 0;
                    consecutive_other_errors = 0;
                    obs.photo_urls.push(url);
                    agg.uploaded_photos += 1;
                }
                Ok(None) => {
                    consecutive_transport_errors = 0;
                    consecutive_other_errors = 0;
                    oss_disabled = true;
                }
                Err(UploadPhotoError::Auth(msg)) => {
                    return Err(msg);
                }
                Err(UploadPhotoError::Transport(msg)) => {
                    consecutive_transport_errors += 1;
                    if consecutive_transport_errors >= MAX_CONSECUTIVE_UPLOAD_TRANSPORT_ERRORS {
                        return Err(format!("上传代表照连续网络失败，已中止同步：{msg}"));
                    }
                }
                Err(UploadPhotoError::Other) => {
                    consecutive_transport_errors = 0;
                    consecutive_other_errors += 1;
                    if consecutive_other_errors >= MAX_CONSECUTIVE_UPLOAD_OTHER_ERRORS {
                        oss_disabled = true;
                    }
                }
            }
        }
    }
    let url = format!("{base}/api/me/sync");
    for batch in build_push_batches(&payload) {
        let body = serde_json::to_string(&batch).map_err(|e| format!("序列化失败: {e}"))?;
        let mut resp = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Authorization", &format!("Bearer {token}"))
            .send(body.as_bytes())
            .map_err(|e| format!("HTTP 请求失败: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("HTTP 请求失败: {e}"))?;
        if !(200..300).contains(&status) {
            return Err(extract_api_error(status, &text));
        }
        let part: SyncPushResponse =
            serde_json::from_str(&text).map_err(|e| format!("响应解析失败: {e}"))?;
        agg.server_time = part.server_time;
        agg.accepted_trips += part.accepted_trips;
        agg.skipped_trips += part.skipped_trips;
        agg.accepted_observations += part.accepted_observations;
        agg.skipped_observations += part.skipped_observations;
    }
    Ok(agg)
}

/// 构造分批推送请求：先推完全部 trips，再推 observations，
/// 避免 observations 引用的 trip 落在后续批次导致引用错序。
fn build_push_batches(payload: &SyncPushRequest) -> Vec<SyncPushRequest> {
    let mut batches = Vec::new();
    for chunk in payload.trips.chunks(MAX_BATCH_SIZE) {
        batches.push(SyncPushRequest {
            trips: chunk.to_vec(),
            observations: Vec::new(),
        });
    }
    for chunk in payload.observations.chunks(MAX_BATCH_SIZE) {
        batches.push(SyncPushRequest {
            trips: Vec::new(),
            observations: chunk.to_vec(),
        });
    }
    batches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_timestamp_exif_and_rfc3339() {
        let fallback = "2026-12-12T00:00:00Z";
        let naive =
            NaiveDateTime::parse_from_str("2026:12:11 08:30:00", "%Y:%m:%d %H:%M:%S").unwrap();
        let expected_local = Local
            .from_local_datetime(&naive)
            .earliest()
            .unwrap()
            .with_timezone(&Utc)
            .to_rfc3339();
        assert_eq!(
            normalize_timestamp(Some("2026:12:11 08:30:00"), fallback),
            expected_local
        );
        assert_eq!(
            normalize_timestamp(Some("2026-12-11T08:30:00+08:00"), fallback),
            "2026-12-11T00:30:00+00:00"
        );
        assert_eq!(normalize_timestamp(None, fallback), fallback);
    }

    #[test]
    fn test_build_sync_payload_groups_by_day_and_is_deterministic() {
        let inputs = vec![
            NestObservationInput {
                folder: "/photos/xihu".into(),
                rel_path: "DSC001.JPG".into(),
                subject_index: 0,
                sci_name: "Passer montanus".into(),
                zh_name: "树麻雀".into(),
                observed_at: Some("2026:12:11 07:15:00".into()),
                lat: Some(30.25),
                lng: Some(120.13),
                location_name: Some("杭州西湖".into()),
                notes: None,
            },
            NestObservationInput {
                folder: "/photos/xihu".into(),
                rel_path: "DSC002.JPG".into(),
                subject_index: 0,
                sci_name: "Pycnonotus sinensis".into(),
                zh_name: "白头鹎".into(),
                observed_at: Some("2026:12:11 08:00:00".into()),
                lat: None,
                lng: None,
                location_name: None,
                notes: Some("手动校核".into()),
            },
            NestObservationInput {
                folder: "/photos/xihu".into(),
                rel_path: "DSC003.JPG".into(),
                subject_index: 0,
                sci_name: "Cardinalis cardinalis".into(),
                zh_name: "北美红雀".into(),
                observed_at: Some("2026:12:12 09:00:00".into()),
                lat: None,
                lng: None,
                location_name: None,
                notes: None,
            },
        ];
        let now = "2026-12-12T10:00:00Z";
        let p1 = build_sync_payload(&inputs, "西湖", now);
        let p2 = build_sync_payload(&inputs, "西湖", now);
        assert_eq!(p1.trips.len(), 2);
        assert_eq!(p1.observations.len(), 3);
        assert_eq!(p1.trips[0].client_uid, p2.trips[0].client_uid);
        assert_eq!(p1.observations[0].client_uid, p2.observations[0].client_uid);
        assert_eq!(
            p1.observations[0].trip_client_uid,
            p1.observations[1].trip_client_uid
        );
        assert_ne!(
            p1.observations[0].trip_client_uid,
            p1.observations[2].trip_client_uid
        );
    }

    #[test]
    fn test_validate_server_url_requires_https_or_loopback() {
        assert_eq!(
            validate_server_url("https://nest.example.com/").unwrap(),
            "https://nest.example.com"
        );
        assert_eq!(
            validate_server_url("https://nest.example.com:8443/sub/").unwrap(),
            "https://nest.example.com:8443/sub"
        );
        assert_eq!(
            validate_server_url("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            validate_server_url("http://127.0.0.1:8080").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(validate_server_url("http://[::1]").unwrap(), "http://[::1]");
        assert_eq!(
            validate_server_url("http://[::1]:8080/").unwrap(),
            "http://[::1]:8080"
        );
        assert_eq!(
            validate_server_url("https://[2001:db8::1]:8443").unwrap(),
            "https://[2001:db8::1]:8443"
        );
        for bad in [
            "",
            "nest.example.com",
            "http://nest.example.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://localhost@evil.com",
            "https://user:pass@nest.example.com",
            "https://nest.example.com?token=1",
            "https://nest.example.com/?a=1",
            "https://nest.example.com#section",
            "https://nest.example.com\\@evil.com",
            "https://nest.example.com:0",
            "https://nest.example.com:99999",
            "https://nest.example.com:",
            "https://nest.example.com:abc",
            "https://nest.example.com:80:80",
            "http://[::1",
            "http://[::1]extra",
            "http://[::1]:0",
            "http://[2001:db8::1]",
            "https://999.999.999.999",
            "https://-bad.example.com",
            "https://bad..example.com",
            "ftp://nest.example.com",
            "https://",
        ] {
            assert!(validate_server_url(bad).is_err(), "应拒绝: {bad}");
        }
    }

    fn tiny_png() -> Vec<u8> {
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            8,
            8,
            image::Rgb([80, 120, 160]),
        ))
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        png
    }

    fn sample_species_inputs(count: usize) -> Vec<NestObservationInput> {
        (0..count)
            .map(|i| NestObservationInput {
                folder: "/photos/xihu".into(),
                rel_path: format!("DSC{i:03}.JPG"),
                subject_index: 0,
                sci_name: format!("Species_{i} testus"),
                zh_name: format!("鸟种{i}"),
                observed_at: Some("2026:12:11 08:00:00".into()),
                lat: None,
                lng: None,
                location_name: None,
                notes: None,
            })
            .collect()
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let mut expected_total: Option<usize> = None;
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if expected_total.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        let cl = headers
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        expected_total = Some(pos + 4 + cl);
                    }
                    if let Some(total) = expected_total
                        && buf.len() >= total
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf)
            .lines()
            .next()
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn test_push_observations_aborts_immediately_on_401_and_403() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        for status in [401u16, 403u16] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let seen_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let seen_bg = Arc::clone(&seen_paths);
            let server = std::thread::spawn(move || {
                let _ = listener.set_nonblocking(false);
                // 最多接受 5 个连接，但 401/403 后客户端应在 1 次后即刻中止
                if let Ok((mut stream, _)) = listener.accept() {
                    let line = read_http_request(&mut stream);
                    seen_bg.lock().unwrap().push(line);
                    let body = format!(r#"{{"error":"unauthorized {status}"}}"#);
                    let resp = format!(
                        "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });

            let png = tiny_png();
            let items = sample_species_inputs(5);
            let err = push_observations(
                &format!("http://{addr}"),
                "expired-token",
                &items,
                "西湖",
                |_| Some(png.clone()),
            )
            .unwrap_err();
            server.join().unwrap();

            assert!(
                err.contains(&format!("HTTP {status}")),
                "错误应包含 HTTP {status}，实际: {err}"
            );
            let paths = seen_paths.lock().unwrap();
            assert_eq!(
                paths.len(),
                1,
                "遇到 {status} 应立刻中止整批，不应继续上传或 sync"
            );
            assert!(paths[0].starts_with("POST /api/me/photos "));
        }
    }

    #[test]
    fn test_push_observations_aborts_after_repeated_upload_connection_failures() {
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let server = std::thread::spawn(move || {
            for _ in 0..MAX_CONSECUTIVE_UPLOAD_TRANSPORT_ERRORS {
                if let Ok((stream, _)) = listener.accept() {
                    hits_bg.fetch_add(1, Ordering::SeqCst);
                    // 立即断连模拟网络故障
                    drop(stream);
                }
            }
        });

        let png = tiny_png();
        let items = sample_species_inputs(8);
        let err = push_observations(
            &format!("http://{addr}"),
            "valid-token",
            &items,
            "西湖",
            |_| Some(png.clone()),
        )
        .unwrap_err();
        server.join().unwrap();

        assert!(err.contains("连续网络失败"), "实际错误: {err}");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            MAX_CONSECUTIVE_UPLOAD_TRANSPORT_ERRORS,
            "连续网络失败达到上限后应立即中止，不再继续后续物种"
        );
    }

    #[test]
    fn test_push_observations_degrades_gracefully_on_503_oss_disabled() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen_paths);
        let server = std::thread::spawn(move || {
            // 1) /api/me/photos -> 503
            // 2) /api/me/sync (trips) -> 200
            // 3) /api/me/sync (observations) -> 200
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let line = read_http_request(&mut stream);
                seen_bg.lock().unwrap().push(line);
                let (status, body) = if idx == 0 {
                    (503, r#"{"error":"oss not configured"}"#.to_string())
                } else if idx == 1 {
                    (
                        200,
                        r#"{"server_time":"2026-12-17T00:00:00Z","accepted_trips":1,"skipped_trips":0,"accepted_observations":0,"skipped_observations":0}"#.to_string(),
                    )
                } else {
                    (
                        200,
                        r#"{"server_time":"2026-12-17T00:00:00Z","accepted_trips":0,"skipped_trips":0,"accepted_observations":3,"skipped_observations":0}"#.to_string(),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let png = tiny_png();
        let items = sample_species_inputs(3);
        let res = push_observations(
            &format!("http://{addr}"),
            "valid-token",
            &items,
            "西湖",
            |_| Some(png.clone()),
        )
        .unwrap();
        server.join().unwrap();

        assert_eq!(res.uploaded_photos, 0);
        assert_eq!(res.accepted_trips, 1);
        assert_eq!(res.accepted_observations, 3);
        let paths = seen_paths.lock().unwrap();
        assert_eq!(paths.len(), 3);
        assert!(paths[0].starts_with("POST /api/me/photos "));
        assert!(paths[1].starts_with("POST /api/me/sync "));
        assert!(paths[2].starts_with("POST /api/me/sync "));
    }

    #[test]
    fn test_build_push_batches_sends_all_trips_before_observations() {
        let base = NestObservationInput {
            folder: "/photos/xihu".into(),
            rel_path: "DSC001.JPG".into(),
            subject_index: 0,
            sci_name: "Passer montanus".into(),
            zh_name: "树麻雀".into(),
            observed_at: Some("2026:12:11 07:15:00".into()),
            lat: None,
            lng: None,
            location_name: None,
            notes: None,
        };
        let mut payload = build_sync_payload(&[base], "西湖", "2026-12-12T10:00:00Z");
        let trip_template = payload.trips[0].clone();
        payload.trips = (0..501)
            .map(|i| TripDto {
                client_uid: format!("trip-{i}"),
                ..trip_template.clone()
            })
            .collect();
        let obs_template = payload.observations[0].clone();
        payload.observations = (0..501)
            .map(|i| ObservationDto {
                client_uid: format!("obs-{i}"),
                trip_client_uid: Some("trip-500".to_string()),
                ..obs_template.clone()
            })
            .collect();
        let batches = build_push_batches(&payload);
        assert_eq!(batches.len(), 4);
        assert_eq!(batches[0].trips.len(), 500);
        assert!(batches[0].observations.is_empty());
        assert_eq!(batches[1].trips.len(), 1);
        assert!(batches[1].observations.is_empty());
        let mut seen_obs = false;
        for batch in &batches {
            if !batch.observations.is_empty() {
                seen_obs = true;
            }
            if seen_obs {
                assert!(batch.trips.is_empty(), "observations 之前必须已推完 trips");
            }
        }
        let obs_count: usize = batches.iter().map(|b| b.observations.len()).sum();
        assert_eq!(obs_count, 501);
    }
}
