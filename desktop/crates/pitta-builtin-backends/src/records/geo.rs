//! 省级行政区与 eBird 州省代码的最小离线映射。

pub struct Province {
    pub name: &'static str,
    pub short: &'static str,
    pub code: &'static str,
}

pub const PROVINCES: &[Province] = &[
    Province {
        name: "北京市",
        short: "北京",
        code: "CN-11",
    },
    Province {
        name: "天津市",
        short: "天津",
        code: "CN-12",
    },
    Province {
        name: "河北省",
        short: "河北",
        code: "CN-13",
    },
    Province {
        name: "山西省",
        short: "山西",
        code: "CN-14",
    },
    Province {
        name: "内蒙古自治区",
        short: "内蒙古",
        code: "CN-15",
    },
    Province {
        name: "辽宁省",
        short: "辽宁",
        code: "CN-21",
    },
    Province {
        name: "吉林省",
        short: "吉林",
        code: "CN-22",
    },
    Province {
        name: "黑龙江省",
        short: "黑龙江",
        code: "CN-23",
    },
    Province {
        name: "上海市",
        short: "上海",
        code: "CN-31",
    },
    Province {
        name: "江苏省",
        short: "江苏",
        code: "CN-32",
    },
    Province {
        name: "浙江省",
        short: "浙江",
        code: "CN-33",
    },
    Province {
        name: "安徽省",
        short: "安徽",
        code: "CN-34",
    },
    Province {
        name: "福建省",
        short: "福建",
        code: "CN-35",
    },
    Province {
        name: "江西省",
        short: "江西",
        code: "CN-36",
    },
    Province {
        name: "山东省",
        short: "山东",
        code: "CN-37",
    },
    Province {
        name: "河南省",
        short: "河南",
        code: "CN-41",
    },
    Province {
        name: "湖北省",
        short: "湖北",
        code: "CN-42",
    },
    Province {
        name: "湖南省",
        short: "湖南",
        code: "CN-43",
    },
    Province {
        name: "广东省",
        short: "广东",
        code: "CN-44",
    },
    Province {
        name: "广西壮族自治区",
        short: "广西",
        code: "CN-45",
    },
    Province {
        name: "海南省",
        short: "海南",
        code: "CN-46",
    },
    Province {
        name: "重庆市",
        short: "重庆",
        code: "CN-50",
    },
    Province {
        name: "四川省",
        short: "四川",
        code: "CN-51",
    },
    Province {
        name: "贵州省",
        short: "贵州",
        code: "CN-52",
    },
    Province {
        name: "云南省",
        short: "云南",
        code: "CN-53",
    },
    Province {
        name: "西藏自治区",
        short: "西藏",
        code: "CN-54",
    },
    Province {
        name: "陕西省",
        short: "陕西",
        code: "CN-61",
    },
    Province {
        name: "甘肃省",
        short: "甘肃",
        code: "CN-62",
    },
    Province {
        name: "青海省",
        short: "青海",
        code: "CN-63",
    },
    Province {
        name: "宁夏回族自治区",
        short: "宁夏",
        code: "CN-64",
    },
    Province {
        name: "新疆维吾尔自治区",
        short: "新疆",
        code: "CN-65",
    },
    Province {
        name: "台湾省",
        short: "台湾",
        code: "CN-71",
    },
    Province {
        name: "香港特别行政区",
        short: "香港",
        code: "CN-91",
    },
    Province {
        name: "澳门特别行政区",
        short: "澳门",
        code: "CN-92",
    },
];

pub fn province_by_name_or_code(raw: &str) -> Option<&'static Province> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    PROVINCES.iter().find(|p| {
        t == p.name
            || t == p.short
            || t.eq_ignore_ascii_case(p.code)
            || t.starts_with(p.name)
            || t.starts_with(p.short)
    })
}

pub fn ebird_state_code(province: &str) -> Option<&'static str> {
    province_by_name_or_code(province).map(|p| p.code)
}

/// 从地点文本中提取省份：优先匹配完整省名，再匹配短名。
pub fn detect_province_in_text(text: &str) -> Option<&'static Province> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    PROVINCES
        .iter()
        .find(|p| t.contains(p.name))
        .or_else(|| PROVINCES.iter().find(|p| t.contains(p.short)))
}

/// 将单轴经纬度按 `0.1°` 网格模糊（约市/县级 ~11km 精度）。
pub fn fuzz_coord_01(val: f64) -> f64 {
    if !val.is_finite() {
        return val;
    }
    let rounded = (val * 10.0).round() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// 将经纬度对按 `0.1°` 网格模糊：`((lat * 10.0).round() / 10.0, (lon * 10.0).round() / 10.0)`。
#[allow(dead_code)]
pub fn fuzz_coord_pair_01(lat: f64, lon: f64) -> (f64, f64) {
    (fuzz_coord_01(lat), fuzz_coord_01(lon))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminLocation {
    pub province: Option<String>,
    pub city: Option<String>,
    pub has_finer_spot: bool,
}

impl AdminLocation {
    /// 返回省/市级展示名（例如 `"江苏省 南京市"`、`"北京市"`、`"云南省"`）。
    pub fn admin_label(&self) -> Option<String> {
        match (self.province.as_deref(), self.city.as_deref()) {
            (Some(p), Some(c)) if !p.is_empty() && !c.is_empty() && p != c => {
                Some(format!("{p} {c}"))
            }
            (Some(p), _) if !p.is_empty() => Some(p.to_string()),
            (_, Some(c)) if !c.is_empty() => Some(c.to_string()),
            _ => None,
        }
    }
}

fn is_municipality_or_sar(prov_name: &str) -> bool {
    matches!(
        prov_name,
        "北京市" | "天津市" | "上海市" | "重庆市" | "香港特别行政区" | "澳门特别行政区"
    )
}

fn trim_loc_seps(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '/' | '\\' | ',' | '，' | '-' | '_' | '—')
    })
}

fn split_city_prefix(s: &str) -> Option<(String, &str)> {
    let s = trim_loc_seps(s);
    if s.is_empty() {
        return None;
    }
    // 1. 先检查由分隔符切出的首段（如 "南京市 玄武区 紫金山"）
    let first_end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '/' | '\\' | ',' | '，' | '-' | '_' | '—'))
        .unwrap_or(s.len());
    let first_tok = &s[..first_end];
    let tok_chars = first_tok.chars().count();
    if (2..=12).contains(&tok_chars)
        && (first_tok.ends_with("自治州")
            || first_tok.ends_with("地区")
            || first_tok.ends_with('市')
            || (tok_chars >= 3 && first_tok.ends_with('盟')))
    {
        return Some((first_tok.to_string(), trim_loc_seps(&s[first_end..])));
    }

    // 2. 再处理无空格连续中文地址（如 "南京市玄武湖公园"、"西双版纳傣族自治州勐腊县望天树"）
    const STOP_CHARS: &[char] = &[
        '区', '县', '镇', '乡', '村', '山', '林', '园', '湖', '湿', '岛', '湾', '河', '江', '谷',
        '岭', '省',
    ];
    if let Some(pos) = s.find("自治州") {
        let prefix = &s[..pos];
        let n = prefix.chars().count();
        if (2..=10).contains(&n) && !prefix.chars().any(|c| STOP_CHARS.contains(&c)) {
            let end = pos + "自治州".len();
            return Some((s[..end].to_string(), trim_loc_seps(&s[end..])));
        }
    }
    if let Some(pos) = s.find('市') {
        let prefix = &s[..pos];
        let n = prefix.chars().count();
        if (1..=5).contains(&n) && !prefix.chars().any(|c| STOP_CHARS.contains(&c)) {
            let end = pos + '市'.len_utf8();
            return Some((s[..end].to_string(), trim_loc_seps(&s[end..])));
        }
    }
    None
}

/// 解析地点文本与省/市提示，拆出省级、市级行政区以及是否包含更细粒度的林区/公园/区县点位。
pub fn parse_admin_location(
    location_name: Option<&str>,
    province_hint: Option<&str>,
    city_hint: Option<&str>,
) -> AdminLocation {
    let raw_loc = location_name.map(trim_loc_seps).unwrap_or("");
    let hint_prov = province_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|h| {
            province_by_name_or_code(h)
                .map(|p| p.name.to_string())
                .unwrap_or_else(|| h.to_string())
        });
    let hint_city = city_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut prov = hint_prov;
    let mut rest = raw_loc;

    // 匹配并剥离句首省份前缀
    if let Some(matched_p) = PROVINCES
        .iter()
        .find(|p| rest.starts_with(p.name))
        .or_else(|| PROVINCES.iter().find(|p| rest.starts_with(p.short)))
    {
        if prov.is_none() {
            prov = Some(matched_p.name.to_string());
        }
        let strip_len = if rest.starts_with(matched_p.name) {
            matched_p.name.len()
        } else {
            matched_p.short.len()
        };
        rest = trim_loc_seps(&rest[strip_len..]);
    } else if prov.is_none()
        && let Some(detected) = detect_province_in_text(rest)
    {
        prov = Some(detected.name.to_string());
    }

    let is_muni = prov.as_deref().is_some_and(is_municipality_or_sar);
    let mut city: Option<String> = None;

    if is_muni {
        if let Some(ref p_name) = prov
            && rest.starts_with(p_name.as_str())
        {
            rest = trim_loc_seps(&rest[p_name.len()..]);
        }
    } else if let Some((parsed_city, after_city)) = split_city_prefix(rest) {
        city = hint_city.or(Some(parsed_city));
        rest = after_city;
    } else if let Some(hc) = hint_city {
        let hc_short = hc.strip_suffix('市').unwrap_or(&hc);
        if rest.starts_with(hc.as_str()) {
            rest = trim_loc_seps(&rest[hc.len()..]);
        } else if !hc_short.is_empty() && rest.starts_with(hc_short) {
            rest = trim_loc_seps(&rest[hc_short.len()..]);
        }
        city = Some(hc);
    }

    let has_finer_spot = !rest.is_empty();
    AdminLocation {
        province: prov,
        city,
        has_finer_spot,
    }
}

/// 若地点同时包含省/市信息与更细粒度的点位（林区/公园/区县等），仅保留省市级并返回 `(地点, true)`。
pub fn coarsen_location_if_detailed(
    location_name: Option<&str>,
    province_hint: Option<&str>,
    city_hint: Option<&str>,
) -> (Option<String>, bool) {
    let base = location_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            province_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let admin = parse_admin_location(location_name, province_hint, city_hint);
    if admin.has_finer_spot
        && let Some(label) = admin.admin_label()
    {
        return (Some(label), true);
    }
    (base, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fuzz_coord_01_grid() {
        assert_eq!(fuzz_coord_pair_01(32.0612, 118.7964), (32.1, 118.8));
        assert_eq!(fuzz_coord_pair_01(32.0412, 118.7410), (32.0, 118.7));
        assert_eq!(fuzz_coord_pair_01(-0.02, -122.4194), (0.0, -122.4));
    }

    #[test]
    fn test_coarsen_location_if_detailed() {
        assert_eq!(
            coarsen_location_if_detailed(Some("江苏省 南京市 玄武区 紫金山"), None, None),
            (Some("江苏省 南京市".to_string()), true)
        );
        assert_eq!(
            coarsen_location_if_detailed(Some("浙江省杭州市西溪国家湿地公园"), None, None),
            (Some("浙江省 杭州市".to_string()), true)
        );
        assert_eq!(
            coarsen_location_if_detailed(Some("北京市海淀区奥林匹克森林公园"), None, None),
            (Some("北京市".to_string()), true)
        );
        assert_eq!(
            coarsen_location_if_detailed(Some("百花岭林区"), Some("云南省"), None),
            (Some("云南省".to_string()), true)
        );
        assert_eq!(
            coarsen_location_if_detailed(Some("江苏省 南京市"), None, None),
            (Some("江苏省 南京市".to_string()), false)
        );
        assert_eq!(
            coarsen_location_if_detailed(Some("后山小树林"), None, None),
            (Some("后山小树林".to_string()), false)
        );
    }
}
