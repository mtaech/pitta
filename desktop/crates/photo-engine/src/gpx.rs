//! GPX 1.0 / 1.1 轨迹解析与按照片拍摄时间戳线性插值补位引擎（纯 Rust，零外部 XML 依赖）。
//!
//! 支持：
//! - 解析 `<trkpt>` 与 `<wpt>` 节点（`lat`、`lon`、可选 `<ele>`、ISO-8601 `<time>`，兼容 `Z` 与 `±HH:MM`/`±HHMM` 时区偏移）；
//! - 按 UTC 毫秒时间戳升序排序并去重；
//! - 相邻轨迹点间隔 `<= max_gap_secs` 时做线性插值，首尾点 `<= max_gap_secs / 4` 内取端点，超时断档返回 `None`；
//! - 兼容 EXIF `"YYYY:MM:DD HH:MM:SS"` 与 ISO 时间串转 UTC 毫秒。

use std::borrow::Cow;
use std::path::Path;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};

/// 单条标准化 GPX 轨迹/航点记录（UTC 毫秒时间戳）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpxTrackPoint {
    pub lat: f64,
    pub lon: f64,
    pub elevation: Option<f64>,
    pub timestamp_ms: i64,
}

/// GPX 时间戳匹配参数配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpxMatchConfig {
    /// 允许线性插值的相邻轨迹点最大时间间隔（秒，默认 1800 = 30 分钟）。
    pub max_gap_secs: i64,
    /// 相机无时区 EXIF 时间串所用的时区偏移（分钟，默认 480 = UTC+8）。
    pub tz_offset_minutes: i32,
}

impl Default for GpxMatchConfig {
    fn default() -> Self {
        Self {
            max_gap_secs: 1800,
            tz_offset_minutes: 480,
        }
    }
}

/// 时间戳匹配命中的定位结果。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GpxFix {
    pub lat: f64,
    pub lon: f64,
    pub elevation: Option<f64>,
}

/// 从磁盘读取并解析 GPX 1.0 / 1.1 文件，返回按 `timestamp_ms` 升序去重后的轨迹点序列。
pub fn parse_gpx_file(path: &Path) -> Result<Vec<GpxTrackPoint>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("读取 GPX 文件失败 ({}): {e}", path.display()))?;
    parse_gpx_str(&raw)
}

/// 解析 GPX 1.0 / 1.1 XML 文本中的 `<trkpt>` 与 `<wpt>` 节点，按时间升序排序并去重。
pub fn parse_gpx_str(xml: &str) -> Result<Vec<GpxTrackPoint>, String> {
    let trimmed = xml.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("GPX 内容为空".to_string());
    }
    let cleaned = strip_xml_comments_and_cdata(trimmed);
    if !contains_gpx_root(&cleaned) {
        return Err("不是有效的 GPX 文档：缺少 <gpx> 根标签".to_string());
    }

    let mut points: Vec<GpxTrackPoint> = Vec::new();
    let bytes = cleaned.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let Some(rel_lt) = cleaned[i..].find('<') else {
            break;
        };
        let tag_start = i + rel_lt;
        let after_lt = tag_start + 1;
        if after_lt >= bytes.len() {
            break;
        }
        // 跳过结束标签、声明或处理指令
        if matches!(bytes[after_lt], b'/' | b'?' | b'!') {
            i = after_lt + 1;
            continue;
        }

        let Some((local_name, name_end)) = read_xml_local_name(&cleaned, after_lt) else {
            i = after_lt + 1;
            continue;
        };

        if !(local_name.eq_ignore_ascii_case("trkpt") || local_name.eq_ignore_ascii_case("wpt")) {
            i = name_end;
            continue;
        }

        let Some((attr_end, self_closing)) = find_start_tag_end(&cleaned, name_end) else {
            return Err(format!("GPX <{local_name}> 标签未闭合"));
        };
        let attr_slice = &cleaned[name_end..attr_end];
        let (lat, lon) = parse_lat_lon_attrs(attr_slice, local_name)?;

        let after_open = if self_closing {
            attr_end + 2
        } else {
            attr_end + 1
        };

        if self_closing {
            // 自闭合节点无 <time> 子元素，校验完坐标后跳过
            i = after_open;
            continue;
        }

        let Some((inner_end, next_pos)) = find_matching_close_tag(&cleaned, after_open, local_name)
        else {
            return Err(format!("GPX </{local_name}> 结束标签缺失"));
        };

        let inner = strip_extensions_blocks(&cleaned[after_open..inner_end]);
        if let Some(raw_time) = extract_child_tag_text(&inner, "time") {
            let time_trimmed = raw_time.trim();
            if !time_trimmed.is_empty() {
                let timestamp_ms = parse_iso8601_to_utc_ms(time_trimmed)
                    .ok_or_else(|| format!("无效的 GPX <time> 时间戳: {time_trimmed}"))?;
                let elevation = extract_child_tag_text(&inner, "ele")
                    .and_then(|s| s.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite());
                points.push(GpxTrackPoint {
                    lat,
                    lon,
                    elevation,
                    timestamp_ms,
                });
            }
        }

        i = next_pos;
    }

    points.sort_by_key(|p| p.timestamp_ms);
    let mut deduped: Vec<GpxTrackPoint> = Vec::with_capacity(points.len());
    for pt in points {
        if let Some(last) = deduped.last_mut()
            && last.timestamp_ms == pt.timestamp_ms
        {
            if last.elevation.is_none() && pt.elevation.is_some() {
                last.elevation = pt.elevation;
            }
            continue;
        }
        deduped.push(pt);
    }
    Ok(deduped)
}

/// 按照片 UTC 毫秒时间戳在 GPX 轨迹中匹配坐标：
/// - 相邻轨迹点间隔 `<= max_gap_secs` 时做线性插值；
/// - 落在首尾点外侧 `<= max_gap_secs / 4` 内取首/尾端点；
/// - 超出时间间隔（含轨迹断档区间 `> max_gap_secs`）返回 `None`。
pub fn match_timestamp_ms(
    points: &[GpxTrackPoint],
    photo_utc_ms: i64,
    max_gap_secs: i64,
) -> Option<GpxFix> {
    if points.is_empty() || max_gap_secs < 0 {
        return None;
    }

    // 兼容调用方直接传入未排序/含重复时间戳的切片（已严格递增时零分配复用原切片）
    let sorted: Cow<'_, [GpxTrackPoint]> =
        if points.windows(2).all(|w| w[0].timestamp_ms < w[1].timestamp_ms) {
            Cow::Borrowed(points)
        } else {
            let mut owned = points.to_vec();
            owned.sort_by_key(|p| p.timestamp_ms);
            let mut deduped: Vec<GpxTrackPoint> = Vec::with_capacity(owned.len());
            for pt in owned {
                if let Some(last) = deduped.last_mut()
                    && last.timestamp_ms == pt.timestamp_ms
                {
                    if last.elevation.is_none() && pt.elevation.is_some() {
                        last.elevation = pt.elevation;
                    }
                    continue;
                }
                deduped.push(pt);
            }
            Cow::Owned(deduped)
        };

    let pts = sorted.as_ref();
    let max_gap_ms = max_gap_secs.saturating_mul(1000);
    let endpoint_tol_ms = max_gap_ms / 4;

    let first = pts.first()?;
    if photo_utc_ms <= first.timestamp_ms {
        let diff = first.timestamp_ms.checked_sub(photo_utc_ms)?;
        return (diff <= endpoint_tol_ms).then_some(GpxFix {
            lat: first.lat,
            lon: first.lon,
            elevation: first.elevation,
        });
    }

    let last = pts.last()?;
    if photo_utc_ms >= last.timestamp_ms {
        let diff = photo_utc_ms.checked_sub(last.timestamp_ms)?;
        return (diff <= endpoint_tol_ms).then_some(GpxFix {
            lat: last.lat,
            lon: last.lon,
            elevation: last.elevation,
        });
    }

    // 此时 first.timestamp_ms < photo_utc_ms < last.timestamp_ms，必有 pts.len() >= 2
    let idx = pts.partition_point(|p| p.timestamp_ms < photo_utc_ms);
    let p1 = &pts[idx];
    if p1.timestamp_ms == photo_utc_ms {
        return Some(GpxFix {
            lat: p1.lat,
            lon: p1.lon,
            elevation: p1.elevation,
        });
    }
    let p0 = &pts[idx - 1];
    let gap_ms = p1.timestamp_ms.checked_sub(p0.timestamp_ms)?;
    if gap_ms <= 0 || gap_ms > max_gap_ms {
        return None;
    }

    let ratio = (photo_utc_ms - p0.timestamp_ms) as f64 / (gap_ms as f64);
    let lat = (p0.lat + (p1.lat - p0.lat) * ratio).clamp(-90.0, 90.0);

    // 支持跨越 ±180° 国际日期变更线的最短弧经度插值；常规区间内与 p0.lon + (p1.lon - p0.lon) * ratio 完全等价
    let mut dlon = p1.lon - p0.lon;
    let lon = if dlon.abs() <= 180.0 {
        p0.lon + dlon * ratio
    } else {
        if dlon > 180.0 {
            dlon -= 360.0;
        } else if dlon < -180.0 {
            dlon += 360.0;
        }
        let mut wrapped = p0.lon + dlon * ratio;
        if wrapped > 180.0 {
            wrapped -= 360.0;
        } else if wrapped < -180.0 {
            wrapped += 360.0;
        }
        wrapped
    };

    let elevation = match (p0.elevation, p1.elevation) {
        (Some(e0), Some(e1)) => Some(e0 + (e1 - e0) * ratio),
        (Some(e0), None) => Some(e0),
        (None, Some(e1)) => Some(e1),
        (None, None) => None,
    };

    Some(GpxFix {
        lat,
        lon,
        elevation,
    })
}

/// 将相机 EXIF 时间串（如 `"YYYY:MM:DD HH:MM:SS"`）或 ISO-8601 时间串解析为 UTC 毫秒时间戳。
///
/// - 若字符串自带时区偏移（`Z` 或 `±HH:MM` / `±HHMM`），优先采用其自带时区；
/// - 若字符串无时区信息，按 `tz_offset_minutes`（如东八区 `480`）解释为本地拍摄时刻并换算至 UTC。
pub fn parse_exif_to_utc_ms(exif_dt: &str, tz_offset_minutes: i32) -> Option<i64> {
    let trimmed = exif_dt
        .trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if trimmed.len() < 19 || trimmed.starts_with("0000") {
        return None;
    }

    // 校验时区偏移范围（±23:59，即 -1439..=1439 分钟）
    let offset_secs = tz_offset_minutes.checked_mul(60)?;
    let fallback_tz = FixedOffset::east_opt(offset_secs)?;

    // 若前 10 字节形如 "YYYY:MM:DD" 或 "YYYY/MM/DD"，先将日期分隔符规范化为 '-'
    let normalized_date = normalize_date_prefix(trimmed);

    // 1) 若尾部携带显式时区（Z / z / ±HH:MM / ±HHMM / ±HH），优先按自带时区解析
    if has_explicit_tz_suffix(&normalized_date) {
        return parse_iso8601_with_explicit_tz(&normalized_date);
    }

    // 2) 无显式时区：解析 NaiveDateTime（兼容亚秒小数）并附加 tz_offset_minutes
    let naive = parse_naive_datetime(&normalized_date)?;
    let dt = fallback_tz.from_local_datetime(&naive).single()?;
    Some(dt.timestamp_millis())
}

// ============================================================================
// 内部 XML / ISO-8601 辅助解析器
// ============================================================================

/// 移除 XML 注释 `<!-- ... -->`，并将 `<![CDATA[ ... ]]>` 解包为文本内容，避免干扰标签扫描。
fn strip_xml_comments_and_cdata(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(idx) = rest.find("<!") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx..];
        if let Some(comment_body) = after.strip_prefix("<!--") {
            if let Some(end) = comment_body.find("-->") {
                rest = &comment_body[end + 3..];
            } else {
                return out;
            }
        } else if let Some(cdata_body) = after.strip_prefix("<![CDATA[") {
            if let Some(end) = cdata_body.find("]]>") {
                out.push_str(&cdata_body[..end]);
                rest = &cdata_body[end + 3..];
            } else {
                out.push_str(cdata_body);
                return out;
            }
        } else {
            out.push_str("<!");
            rest = &after[2..];
        }
    }
    out.push_str(rest);
    out
}

fn contains_gpx_root(xml: &str) -> bool {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    while let Some(rel) = xml[i..].find('<') {
        let lt = i + rel;
        let next = lt + 1;
        if next >= bytes.len() {
            break;
        }
        if !matches!(bytes[next], b'/' | b'?' | b'!')
            && let Some((local, _)) = read_xml_local_name(xml, next)
            && local.eq_ignore_ascii_case("gpx")
        {
            return true;
        }
        i = next;
    }
    false
}

/// 读取从 `start` 开始的 XML 元素名，剥离可选命名空间前缀（如 `gpx:trkpt` -> `trkpt`）。
fn read_xml_local_name(xml: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = xml.as_bytes();
    let mut end = start;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.') {
            end += 1;
        } else {
            break;
        }
    }
    if end == start {
        return None;
    }
    let full = &xml[start..end];
    let local = full.rsplit_once(':').map_or(full, |(_, l)| l);
    if local.is_empty() {
        return None;
    }
    Some((local, end))
}

/// 在起始标签属性区定位闭合 `>` 或 `/>`（正确跳过单双引号内的 `>`）。
fn find_start_tag_end(xml: &str, from: usize) -> Option<(usize, bool)> {
    let bytes = xml.as_bytes();
    let mut pos = from;
    let mut quote: Option<u8> = None;
    while pos < bytes.len() {
        let b = bytes[pos];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            let prev_slash = pos > from && bytes[pos - 1] == b'/';
            let attr_end = if prev_slash { pos - 1 } else { pos };
            return Some((attr_end, prev_slash));
        }
        pos += 1;
    }
    None
}

/// 查找匹配的 `</tag_name>`（忽略命名空间前缀与大小写），返回 `(内容结束下标, 结束标签后下标)`。
fn find_matching_close_tag(xml: &str, from: usize, target_local: &str) -> Option<(usize, usize)> {
    let bytes = xml.as_bytes();
    let mut i = from;
    while let Some(rel) = xml[i..].find("</") {
        let close_start = i + rel;
        let name_start = close_start + 2;
        if let Some((local, name_end)) = read_xml_local_name(xml, name_start)
            && local.eq_ignore_ascii_case(target_local)
        {
            let mut gt = name_end;
            while gt < bytes.len() && bytes[gt].is_ascii_whitespace() {
                gt += 1;
            }
            if gt < bytes.len() && bytes[gt] == b'>' {
                return Some((close_start, gt + 1));
            }
        }
        i = name_start;
    }
    None
}

/// 移除 `<extensions>...</extensions>` 块，防止扩展内自定义 `<time>` 干扰主节点时间戳。
fn strip_extensions_blocks(inner: &str) -> Cow<'_, str> {
    if !inner.to_ascii_lowercase().contains("extensions") {
        return Cow::Borrowed(inner);
    }
    let mut out = String::with_capacity(inner.len());
    let mut i = 0usize;
    let bytes = inner.as_bytes();
    while let Some(rel) = inner[i..].find('<') {
        let lt = i + rel;
        out.push_str(&inner[i..lt]);
        let after_lt = lt + 1;
        if after_lt < bytes.len()
            && !matches!(bytes[after_lt], b'/' | b'?' | b'!')
            && let Some((local, name_end)) = read_xml_local_name(inner, after_lt)
            && local.eq_ignore_ascii_case("extensions")
            && let Some((attr_end, self_closing)) = find_start_tag_end(inner, name_end)
        {
            if self_closing {
                i = attr_end + 2;
                continue;
            }
            let after_open = attr_end + 1;
            if let Some((_, next_pos)) = find_matching_close_tag(inner, after_open, "extensions") {
                i = next_pos;
                continue;
            }
        }
        out.push('<');
        i = after_lt;
    }
    out.push_str(&inner[i..]);
    Cow::Owned(out)
}

fn extract_child_tag_text<'a>(inner: &'a str, target_local: &str) -> Option<&'a str> {
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while let Some(rel) = inner[i..].find('<') {
        let lt = i + rel;
        let after_lt = lt + 1;
        if after_lt >= bytes.len() {
            break;
        }
        if matches!(bytes[after_lt], b'/' | b'?' | b'!') {
            i = after_lt + 1;
            continue;
        }
        if let Some((local, name_end)) = read_xml_local_name(inner, after_lt)
            && local.eq_ignore_ascii_case(target_local)
            && let Some((attr_end, self_closing)) = find_start_tag_end(inner, name_end)
        {
            if self_closing {
                return Some("");
            }
            let content_start = attr_end + 1;
            if let Some((content_end, _)) =
                find_matching_close_tag(inner, content_start, target_local)
            {
                return Some(&inner[content_start..content_end]);
            }
        }
        i = after_lt + 1;
    }
    None
}

fn parse_lat_lon_attrs(attr_slice: &str, tag_name: &str) -> Result<(f64, f64), String> {
    let lat_str = extract_xml_attr(attr_slice, "lat")
        .ok_or_else(|| format!("GPX <{tag_name}> 缺少 lat 属性"))?;
    let lon_str = extract_xml_attr(attr_slice, "lon")
        .ok_or_else(|| format!("GPX <{tag_name}> 缺少 lon 属性"))?;

    let lat: f64 = lat_str
        .trim()
        .parse()
        .map_err(|_| format!("GPX <{tag_name}> lat 属性不是有效浮点数: {lat_str}"))?;
    let lon: f64 = lon_str
        .trim()
        .parse()
        .map_err(|_| format!("GPX <{tag_name}> lon 属性不是有效浮点数: {lon_str}"))?;

    if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return Err(format!("GPX <{tag_name}> 纬度超出合法范围 [-90, 90]: {lat}"));
    }
    if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
        return Err(format!(
            "GPX <{tag_name}> 经度超出合法范围 [-180, 180]: {lon}"
        ));
    }
    Ok((lat, lon))
}

fn extract_xml_attr<'a>(attrs: &'a str, target_attr: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let Some((local_name, mut cur)) = read_xml_local_name(attrs, pos) else {
            pos += 1;
            continue;
        };
        while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
            cur += 1;
        }
        if cur >= bytes.len() || bytes[cur] != b'=' {
            pos = cur + 1;
            continue;
        }
        cur += 1;
        while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
            cur += 1;
        }
        if cur >= bytes.len() {
            break;
        }
        let q = bytes[cur];
        if q != b'"' && q != b'\'' {
            pos = cur + 1;
            continue;
        }
        let val_start = cur + 1;
        let rel_end = attrs[val_start..].find(q as char)?;
        let val_end = val_start + rel_end;
        if local_name.eq_ignore_ascii_case(target_attr) {
            return Some(&attrs[val_start..val_end]);
        }
        pos = val_end + 1;
    }
    None
}

/// 解析 GPX `<time>` ISO-8601 时间串（支持 `Z`、`±HH:MM`、`±HHMM`、空格连接符，无时区后缀按 GPX 规范视为 UTC）。
fn parse_iso8601_to_utc_ms(raw: &str) -> Option<i64> {
    let s = normalize_date_prefix(raw.trim());
    if has_explicit_tz_suffix(&s) {
        return parse_iso8601_with_explicit_tz(&s);
    }
    let naive = parse_naive_datetime(&s)?;
    Some(naive.and_utc().timestamp_millis())
}

fn normalize_date_prefix(s: &str) -> Cow<'_, str> {
    let b = s.as_bytes();
    if b.len() >= 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && matches!(b[4], b':' | b'/')
        && b[5..7].iter().all(u8::is_ascii_digit)
        && matches!(b[7], b':' | b'/')
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        let mut owned = s.to_string();
        let ob = unsafe { owned.as_bytes_mut() };
        ob[4] = b'-';
        ob[7] = b'-';
        Cow::Owned(owned)
    } else {
        Cow::Borrowed(s)
    }
}

fn has_explicit_tz_suffix(s: &str) -> bool {
    if s.ends_with('Z') || s.ends_with('z') {
        return true;
    }
    // 时间部分从下标 11 开始，时区偏移 +/- 出现在时间之后
    s.len() > 19 && s[19..].contains(['+', '-'])
}

fn parse_iso8601_with_explicit_tz(s: &str) -> Option<i64> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp_millis());
    }
    // 将日期与时间之间的空格替换为 'T'，并补齐紧凑时区（+0800 -> +08:00, +08 -> +08:00）
    let mut candidate = s.to_string();
    if candidate.len() > 10 && candidate.as_bytes()[10] == b' ' {
        unsafe {
            candidate.as_bytes_mut()[10] = b'T';
        }
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(&candidate) {
        return Some(dt.timestamp_millis());
    }
    if let Some(sign_rel) = candidate[19..].rfind(['+', '-']) {
        let sign_idx = 19 + sign_rel;
        let tz_digits = &candidate[sign_idx + 1..];
        if tz_digits.len() == 4 && tz_digits.bytes().all(|b| b.is_ascii_digit()) {
            let fixed = format!(
                "{}:{}{}",
                &candidate[..sign_idx + 3],
                &candidate[sign_idx + 3..sign_idx + 5],
                ""
            );
            if let Ok(dt) = DateTime::parse_from_rfc3339(&fixed) {
                return Some(dt.timestamp_millis());
            }
        } else if tz_digits.len() == 2 && tz_digits.bytes().all(|b| b.is_ascii_digit()) {
            let fixed = format!("{candidate}:00");
            if let Ok(dt) = DateTime::parse_from_rfc3339(&fixed) {
                return Some(dt.timestamp_millis());
            }
        }
    }
    None
}

fn parse_naive_datetime(s: &str) -> Option<NaiveDateTime> {
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(dt);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_match_config() {
        let cfg = GpxMatchConfig::default();
        assert_eq!(cfg.max_gap_secs, 1800);
        assert_eq!(cfg.tz_offset_minutes, 480);
    }

    #[test]
    fn test_parse_gpx_multi_segment_cross_timezone_dedup_and_wpt() {
        let gpx = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="PittaTest" xmlns="http://www.topografix.com/GPX/1/1">
  <metadata><time>2026-05-01T00:00:00Z</time></metadata>
  <!-- 无时间戳的静态兴趣点应被安全忽略，有时间戳的 wpt 应纳入序列 -->
  <wpt lat="39.9000" lon="116.4000"><name>集合点</name></wpt>
  <wpt lon='118.7800' lat='32.0500'>
    <ele>45.5</ele>
    <time>2026-05-01T08:00:00Z</time>
  </wpt>
  <trk>
    <name>紫金山观鸟</name>
    <trkseg>
      <!-- 与首个 trkpt 同秒但带东八区 +08:00 偏移（即 08:10:00Z），故意乱序放在 08:20:00Z 之后测试排序 -->
      <trkpt lat="32.0700" lon="118.8000">
        <ele>125.0</ele>
        <time>2026-05-01T08:20:00Z</time>
        <extensions>
          <custom:time>2099-01-01T00:00:00Z</custom:time>
        </extensions>
      </trkpt>
      <trkpt lat="32.0600" lon="118.7900">
        <time>2026-05-01T16:10:00+08:00</time>
      </trkpt>
      <!-- 重复时间戳（补齐海拔）应合并去重 -->
      <trkpt lat="32.0600" lon="118.7900">
        <ele>85.0</ele>
        <time>2026-05-01T08:10:00Z</time>
      </trkpt>
    </trkseg>
    <!-- 第二段：间隔 2 小时（午休断档）后继续记录 -->
    <trkseg>
      <trkpt lat="32.1000" lon="118.8500">
        <ele>200.0</ele>
        <time>2026-05-01T18:20:00+08:00</time>
      </trkpt>
      <trkpt lat="32.1200" lon="118.8700">
        <ele>240.0</ele>
        <time>2026-05-01T10:30:00Z</time>
      </trkpt>
    </trkseg>
  </trk>
</gpx>"#;

        let pts = parse_gpx_str(gpx).expect("GPX 1.1 多段跨时区解析应成功");
        assert_eq!(pts.len(), 5, "去重后应有 5 个有效时间轨迹点");
        assert!(
            pts.windows(2).all(|w| w[0].timestamp_ms < w[1].timestamp_ms),
            "结果必须严格按时间升序且无重复时间戳"
        );
        assert_eq!(pts[0].lat, 32.05);
        assert_eq!(pts[0].elevation, Some(45.5));
        assert_eq!(pts[1].lat, 32.06);
        assert_eq!(pts[1].elevation, Some(85.0), "同时间戳合并应保留有效海拔");

        // 1) 段内中点线性插值：16:15:00 (UTC+8) = 08:15:00Z，恰在 08:10Z 与 08:20Z 正中
        let photo_mid_ms = parse_exif_to_utc_ms("2026:05:01 16:15:00", 480).unwrap();
        let fix_mid = match_timestamp_ms(&pts, photo_mid_ms, 1800).expect("段内应插值命中");
        assert!((fix_mid.lat - 32.065).abs() < 1e-6);
        assert!((fix_mid.lon - 118.795).abs() < 1e-6);
        assert!((fix_mid.elevation.unwrap() - 105.0).abs() < 1e-6);

        // 2) 多段超时断档（08:20Z 到 10:20Z 间隔 7200s > max_gap_secs=1800s）：断档期内照片应返回 None
        let photo_gap_ms = parse_exif_to_utc_ms("2026:05:01 17:00:00", 480).unwrap();
        assert!(
            match_timestamp_ms(&pts, photo_gap_ms, 1800).is_none(),
            "超过 max_gap_secs 的断档区间不得强行跨段插值"
        );
        let photo_gap_near_ms = parse_exif_to_utc_ms("2026:05:01 16:22:00", 480).unwrap();
        assert!(
            match_timestamp_ms(&pts, photo_gap_near_ms, 1800).is_none(),
            "相邻轨迹点间隔 > max_gap_secs 时段内任意时刻均应返回 None"
        );

        // 3) 首尾端点容差（max_gap_secs / 4 = 450 秒 = 7.5 分钟）
        let before_within = pts[0].timestamp_ms - 450_000;
        let before_outside = pts[0].timestamp_ms - 451_000;
        let fix_head = match_timestamp_ms(&pts, before_within, 1800).expect("起点容差内应取首点");
        assert_eq!((fix_head.lat, fix_head.lon), (pts[0].lat, pts[0].lon));
        assert!(match_timestamp_ms(&pts, before_outside, 1800).is_none());

        let after_within = pts[4].timestamp_ms + 450_000;
        let after_outside = pts[4].timestamp_ms + 451_000;
        let fix_tail = match_timestamp_ms(&pts, after_within, 1800).expect("终点容差内应取尾点");
        assert_eq!((fix_tail.lat, fix_tail.lon), (pts[4].lat, pts[4].lon));
        assert!(match_timestamp_ms(&pts, after_outside, 1800).is_none());
    }

    #[test]
    fn test_parse_gpx_1_0_file_and_exif_datetime_formats() {
        let dir = tempfile::TempDir::new().unwrap();
        let gpx_path = dir.path().join("track_v10.gpx");
        let xml = r#"<?xml version="1.0"?>
<gpx version="1.0" creator="Garmin" xmlns="http://www.topografix.com/GPX/1/0">
  <trk><trkseg>
    <trkpt lat="25.0400" lon="102.7000"><time>2026-11-15T01:00:00-05:00</time></trkpt>
    <trkpt lat="25.0600" lon="102.7400"><time>2026-11-15T01:10:00-0500</time></trkpt>
  </trkseg></trk>
</gpx>"#;
        std::fs::write(&gpx_path, xml).unwrap();

        let pts = parse_gpx_file(&gpx_path).expect("GPX 1.0 文件解析应成功");
        assert_eq!(pts.len(), 2);
        // 01:00:00-05:00 == 06:00:00Z == 14:00:00+08:00
        let t_exif = parse_exif_to_utc_ms("2026:11:15 14:05:00", 480).unwrap();
        let t_iso_z = parse_exif_to_utc_ms("2026-11-15T06:05:00Z", 480).unwrap();
        let t_iso_tz = parse_exif_to_utc_ms("2026-11-15T15:05:00+09:00", 480).unwrap();
        let t_iso_naive = parse_exif_to_utc_ms("2026-11-15T14:05:00", 480).unwrap();
        assert_eq!(t_exif, t_iso_z);
        assert_eq!(t_exif, t_iso_tz);
        assert_eq!(t_exif, t_iso_naive);

        let fix = match_timestamp_ms(&pts, t_exif, 1800).expect("跨时区 EXIF 与 GPX 应准确插值");
        assert!((fix.lat - 25.05).abs() < 1e-6);
        assert!((fix.lon - 102.72).abs() < 1e-6);
        assert_eq!(fix.elevation, None);

        // 非法或占位时间串返回 None
        assert!(parse_exif_to_utc_ms("0000:00:00 00:00:00", 480).is_none());
        assert!(parse_exif_to_utc_ms("", 480).is_none());
        assert!(parse_exif_to_utc_ms("not-a-date", 480).is_none());
    }

    #[test]
    fn test_parse_gpx_rejects_invalid_inputs() {
        assert!(parse_gpx_str("").is_err());
        assert!(parse_gpx_str("<html><body>not gpx</body></html>").is_err());
        assert!(
            parse_gpx_str(r#"<gpx><trkpt lat="95.0" lon="116.0"><time>2026-05-01T00:00:00Z</time></trkpt></gpx>"#)
                .is_err(),
            "越界纬度应报错"
        );
        assert!(
            parse_gpx_str(r#"<gpx><trkpt lat="30.0" lon="116.0"><time>bad-time</time></trkpt></gpx>"#)
                .is_err(),
            "非法时间戳应报错"
        );
    }

    #[test]
    fn test_single_point_and_antimeridian_interpolation() {
        let single = vec![GpxTrackPoint {
            lat: 31.23,
            lon: 121.47,
            elevation: Some(12.0),
            timestamp_ms: 1_700_000_000_000,
        }];
        // 单点轨迹：在 max_gap_secs / 4 = 100s 内命中首尾同一点，超出返回 None
        assert!(match_timestamp_ms(&single, 1_700_000_000_000 + 100_000, 400).is_some());
        assert!(match_timestamp_ms(&single, 1_700_000_000_000 - 100_000, 400).is_some());
        assert!(match_timestamp_ms(&single, 1_700_000_000_000 + 101_000, 400).is_none());

        // 跨越国际日期变更线（+179.9° -> -179.9°）中点应落在 ±180°，而非 0°
        let cross = vec![
            GpxTrackPoint {
                lat: -16.0,
                lon: 179.9,
                elevation: None,
                timestamp_ms: 1_000_000,
            },
            GpxTrackPoint {
                lat: -16.2,
                lon: -179.9,
                elevation: None,
                timestamp_ms: 1_600_000,
            },
        ];
        let mid = match_timestamp_ms(&cross, 1_300_000, 1800).unwrap();
        assert!((mid.lat - (-16.1)).abs() < 1e-6);
        assert!((mid.lon.abs() - 180.0).abs() < 1e-6);
    }
}
