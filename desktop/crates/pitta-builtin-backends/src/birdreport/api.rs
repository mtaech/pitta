//! 中国观鸟记录中心（birdreport.cn）直连 HTTP 客户端。
//!
//! 仅依赖公网 API：图形验证码、账号登录、全量记录拉取与 CH4 统计。

use std::fmt;
use std::time::{Duration, UNIX_EPOCH};

use aes::Aes256;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, generic_array::GenericArray};
use serde::Deserialize;
use serde_json::{Value, json};

pub const BASE_URL: &str = "https://api.birdreport.cn";
pub const WEB_URL: &str = "https://www.birdreport.cn";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const AES_KEY: &[u8; 32] = b"C8EB5514AF5ADDB94B2207B08C66601C";
const AES_IV: &[u8; 16] = b"55DD79C6F04E1A67";

#[derive(Debug)]
pub enum ApiError {
    Http(String),
    Api { code: i64, message: String },
    AuthExpired,
    Decrypt(String),
    Json(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(msg) => write!(f, "网络请求失败: {msg}"),
            Self::Api { code, message } => write!(f, "{message} (错误码 {code})"),
            Self::AuthExpired => write!(f, "登录态已失效，请重新登录中国观鸟记录中心"),
            Self::Decrypt(msg) => write!(f, "密文解密失败: {msg}"),
            Self::Json(msg) => write!(f, "JSON 解析失败: {msg}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct Captcha {
    pub auth_token: String,
    pub image_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub account: String,
    pub username: String,
    pub token: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TotalStats {
    pub taxon_num: u32,
    pub taxon_error_num: u32,
    pub report_num: u32,
    pub record_num: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RemoteRecord {
    #[serde(default, deserialize_with = "de_opt_i64")]
    pub taxon_id: Option<i64>,
    #[serde(default)]
    pub taxon_name: String,
    #[serde(default, alias = "latinname")]
    pub latin_name: String,
    #[serde(default, alias = "englishname")]
    pub english_name: String,
    #[serde(default)]
    pub start_time: String,
    #[serde(default)]
    pub end_time: String,
    #[serde(default)]
    pub point_name: String,
    #[serde(default)]
    pub city_name: String,
    #[serde(default)]
    pub province_name: String,
    #[serde(default)]
    pub district_name: String,
    #[serde(default, deserialize_with = "de_opt_i64")]
    pub activity_id: Option<i64>,
    #[serde(default)]
    pub serial_id: String,
    #[serde(default = "default_one_u32", deserialize_with = "de_u32_or_one")]
    pub taxon_count: u32,
    #[serde(default, deserialize_with = "de_i32_or_zero")]
    pub outside_type: i32,
}

fn default_one_u32() -> u32 {
    1
}

fn de_opt_i64<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(match val {
        Some(Value::Number(n)) => n.as_i64().filter(|&v| v > 0),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok().filter(|&v| v > 0),
        _ => None,
    })
}

fn de_u32_or_one<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let val = Option::<Value>::deserialize(deserializer)?;
    let n = match val {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(1) as u32,
        Some(Value::String(s)) => s.trim().parse::<u32>().unwrap_or(1),
        _ => 1,
    };
    Ok(n.max(1))
}

fn de_i32_or_zero<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(match val {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(0),
        _ => 0,
    })
}

fn make_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn bytemuck_blocks_mut(buf: &mut [u8]) -> &mut [GenericArray<u8, aes::cipher::typenum::U16>] {
    debug_assert_eq!(buf.len() % 16, 0);
    let len = buf.len() / 16;
    // SAFETY: GenericArray<u8, U16> 与 [u8; 16] 内存布局一致且对齐为 1。
    unsafe {
        std::slice::from_raw_parts_mut(
            buf.as_mut_ptr() as *mut GenericArray<u8, aes::cipher::typenum::U16>,
            len,
        )
    }
}

/// 解密观鸟记录中心 `data` 字段（Base64 + AES-256-CBC + PKCS#7）。
pub fn decrypt_payload(payload: &str) -> Result<String, ApiError> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return Ok("[]".to_string());
    }
    let mut raw = BASE64
        .decode(trimmed)
        .map_err(|e| ApiError::Decrypt(format!("Base64 解码失败: {e}")))?;
    if raw.is_empty() || raw.len() % 16 != 0 {
        return Err(ApiError::Decrypt(format!(
            "密文长度非法（{} 字节，非 AES 16 字节对齐）",
            raw.len()
        )));
    }

    type Aes256CbcDec = cbc::Decryptor<Aes256>;
    let mut dec = Aes256CbcDec::new(AES_KEY.into(), AES_IV.into());
    let blocks = bytemuck_blocks_mut(&mut raw);
    dec.decrypt_blocks_mut(blocks);

    let pad = *raw.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > raw.len() {
        return Err(ApiError::Decrypt("PKCS7 填充字节无效".into()));
    }
    if !raw[raw.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err(ApiError::Decrypt(
            "PKCS7 填充校验失败（密钥或密文不匹配）".into(),
        ));
    }
    raw.truncate(raw.len() - pad);

    let mut text =
        String::from_utf8(raw).map_err(|e| ApiError::Decrypt(format!("UTF-8 解码失败: {e}")))?;
    let trimmed_start = text.trim_start();
    if trimmed_start.starts_with('[') {
        if let Some(idx) = text.rfind(']') {
            text.truncate(idx + 1);
        }
    } else if trimmed_start.starts_with('{')
        && let Some(idx) = text.rfind('}')
    {
        text.truncate(idx + 1);
    }
    Ok(text)
}

/// 获取登录图形验证码。
pub fn fetch_captcha() -> Result<Captcha, ApiError> {
    let ts = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let url = format!("{BASE_URL}/member/system/auth/kaptcha?t={ts}");
    let agent = make_agent();
    let mut resp = agent
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .header("Referer", &format!("{WEB_URL}/member/login.html"))
        .header("Origin", WEB_URL)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Accept", "application/json, text/javascript, */*; q=0.01")
        .call()
        .map_err(|e| ApiError::Http(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| ApiError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(ApiError::Http(format!("获取验证码 HTTP {status}")));
    }

    let json: Value = serde_json::from_str(&body)?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 && code != 200 {
        let msg = json
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("获取验证码失败")
            .to_string();
        return Err(ApiError::Api { code, message: msg });
    }
    let data = json
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::Api {
            code,
            message: "验证码响应缺少 data".into(),
        })?;
    let auth_token = data
        .get("authToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let raw_img = data.get("image").and_then(Value::as_str).unwrap_or("");
    let b64 = raw_img
        .split_once(',')
        .map(|(_, after)| after)
        .unwrap_or(raw_img)
        .trim();
    let image_bytes = BASE64
        .decode(b64)
        .map_err(|e| ApiError::Decrypt(format!("验证码图片解码失败: {e}")))?;
    Ok(Captcha {
        auth_token,
        image_bytes,
    })
}

/// 提交账号、密码与图形验证码登录中国观鸟记录中心。
pub fn login(
    account: &str,
    password: &str,
    vercode: &str,
    auth_token: &str,
) -> Result<User, ApiError> {
    let url = format!("{BASE_URL}/member/system/auth/login");
    let payload = json!({
        "account": account.trim(),
        "password": password,
        "vercode": vercode.trim(),
        "authToken": auth_token.trim(),
        "device": "{\"os\":\"windows\"}",
        "user_agent": USER_AGENT.to_ascii_lowercase(),
    });
    let agent = make_agent();
    let mut resp = agent
        .post(&url)
        .header("User-Agent", USER_AGENT)
        .header("Referer", &format!("{WEB_URL}/member/login.html"))
        .header("Origin", WEB_URL)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Accept", "application/json, text/javascript, */*; q=0.01")
        .header("Content-Type", "application/json; charset=utf-8")
        .send(payload.to_string().as_bytes())
        .map_err(|e| ApiError::Http(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| ApiError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(ApiError::Http(format!("登录请求 HTTP {status}")));
    }

    let json: Value = serde_json::from_str(&body)?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    let msg = json
        .get("msg")
        .or_else(|| json.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("登录失败（请检查账号、密码或验证码）")
        .to_string();
    if code != 0 && code != 200 {
        return Err(ApiError::Api { code, message: msg });
    }
    let data = json
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::Api {
            code,
            message: "登录响应缺少 data".into(),
        })?;
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::Api {
            code,
            message: "登录响应缺少 token".into(),
        })?
        .to_string();
    let id = data.get("id").and_then(Value::as_i64).unwrap_or(0);
    let user_account = data
        .get("account")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(account.trim())
        .to_string();
    let username = data
        .get("username")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&user_account)
        .to_string();
    Ok(User {
        id,
        account: user_account,
        username,
        token,
    })
}

/// 拉取用户全量原始观测记录（`POST /member/system/record/excel`）。
pub fn fetch_all_records(token: &str) -> Result<Vec<RemoteRecord>, ApiError> {
    let url = format!("{BASE_URL}/member/system/record/excel");
    let agent = make_agent();
    let mut resp = agent
        .post(&url)
        .header("User-Agent", USER_AGENT)
        .header("Referer", &format!("{WEB_URL}/member/index.html"))
        .header("Origin", WEB_URL)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Accept", "application/json, text/javascript, */*; q=0.01")
        .header("Content-Type", "application/json; charset=utf-8")
        .header("X-Auth-Token", token.trim())
        .send(br#"{"ids":""}"#.as_slice())
        .map_err(|e| ApiError::Http(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| ApiError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(ApiError::Http(format!("拉取记录 HTTP {status}")));
    }

    let json: Value = serde_json::from_str(&body)?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == -902 {
        return Err(ApiError::AuthExpired);
    }
    if code != 0 && code != 200 {
        let msg = json
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("拉取记录失败")
            .to_string();
        return Err(ApiError::Api { code, message: msg });
    }

    let list: Vec<RemoteRecord> = match json.get("data") {
        Some(Value::String(cipher_b64)) => {
            let decrypted = decrypt_payload(cipher_b64)?;
            serde_json::from_str(&decrypted)?
        }
        Some(Value::Array(arr)) => serde_json::from_value(Value::Array(arr.clone()))?,
        _ => Vec::new(),
    };
    Ok(list
        .into_iter()
        .filter(|r| !r.taxon_name.trim().is_empty())
        .collect())
}

/// 查询 CH4 官方统计数据（`POST /member/system/user/statistics/total`）。
pub fn fetch_total_stats(token: &str, member_id: i64) -> Result<TotalStats, ApiError> {
    let url = format!("{BASE_URL}/member/system/user/statistics/total");
    let payload = json!({
        "member_id": member_id,
        "version": "CH4",
        "start_min_time": "1900-01-01",
        "start_max_time": "2100-12-31",
    });
    let agent = make_agent();
    let mut resp = agent
        .post(&url)
        .header("User-Agent", USER_AGENT)
        .header("Referer", &format!("{WEB_URL}/member/index.html"))
        .header("Origin", WEB_URL)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Accept", "application/json, text/javascript, */*; q=0.01")
        .header("Content-Type", "application/json; charset=utf-8")
        .header("X-Auth-Token", token.trim())
        .send(payload.to_string().as_bytes())
        .map_err(|e| ApiError::Http(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| ApiError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(ApiError::Http(format!("查询统计 HTTP {status}")));
    }

    let json: Value = serde_json::from_str(&body)?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == -902 {
        return Err(ApiError::AuthExpired);
    }
    if code != 0 && code != 200 {
        let msg = json
            .get("msg")
            .and_then(Value::as_str)
            .unwrap_or("查询统计失败")
            .to_string();
        return Err(ApiError::Api { code, message: msg });
    }

    let data_obj: Value = match json.get("data") {
        Some(Value::String(s)) => {
            let dec = decrypt_payload(s)?;
            serde_json::from_str(&dec).unwrap_or_else(|_| json!({}))
        }
        Some(v @ Value::Object(_)) => v.clone(),
        _ => json!({}),
    };
    Ok(TotalStats {
        taxon_num: data_obj
            .get("taxon_num")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        taxon_error_num: data_obj
            .get("taxon_error_num")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        report_num: data_obj
            .get("report_num")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        record_num: data_obj
            .get("record_num")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;

    fn encrypt_test_payload(plain: &str) -> String {
        type Aes256CbcEnc = cbc::Encryptor<Aes256>;
        let mut buf = plain.as_bytes().to_vec();
        let pad = 16 - (buf.len() % 16);
        buf.resize(buf.len() + pad, pad as u8);
        let mut enc = Aes256CbcEnc::new(AES_KEY.into(), AES_IV.into());
        let blocks = bytemuck_blocks_mut(&mut buf);
        enc.encrypt_blocks_mut(blocks);
        BASE64.encode(&buf)
    }

    #[test]
    fn test_aes_256_cbc_decrypt_roundtrip() {
        let json = r#"[{"taxon_id":101,"taxon_name":"普通翠鸟","latinname":"Alcedo atthis","activity_id":999}]"#;
        let cipher_b64 = encrypt_test_payload(json);
        let decrypted = decrypt_payload(&cipher_b64).unwrap();
        assert_eq!(decrypted, json);
    }

    #[test]
    fn test_decrypt_rejects_bad_ciphertext() {
        assert!(decrypt_payload("not-base64!!").is_err());
        assert!(decrypt_payload(&BASE64.encode(b"short")).is_err());
    }

    #[test]
    fn test_make_agent_disables_redirects_and_never_forwards_auth_token() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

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
            .get(&format!("http://{redirect_addr}/api"))
            .header("X-Auth-Token", "secret-token")
            .call()
            .unwrap();
        assert_eq!(resp.status().as_u16(), 302);
        let _ = redirect_thread.join();
        let _ = target_thread.join();
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never be contacted or receive X-Auth-Token"
        );
    }
}
