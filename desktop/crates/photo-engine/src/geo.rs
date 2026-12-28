//! GPS 位置逆地理编码（在线 Nominatim + BigDataCloud 回退，本地网格持久化缓存）。
//!
//! - 坐标按小数点后 3 位（约 110m 网格）分桶缓存，同一观鸟点只查一次，离线/二次打开直接命中。
//! - 同时提供中国省级行政区 → eBird `CN-xx` 状态码映射，供 eBird 官方 CSV 与中国观鸟记录中心导出共用。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};

/// 逆地理编码解析后的结构化地点信息。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoPlace {
    pub country: Option<String>,
    /// ISO 3166-1 alpha-2 大写国家码（如 "CN"）
    pub country_code: Option<String>,
    pub province: Option<String>,
    pub city: Option<String>,
    pub district: Option<String>,
    /// 具体地点/公园/湿地/景区名
    pub locality: Option<String>,
    /// 面向 UI 展示的精简中文位置串（如「江苏省 南京市 玄武区 紫金山」）
    pub display_name: String,
}

impl GeoPlace {
    /// 构建精简去重后的展示名（避免「北京市 北京市」重复）。
    pub fn build_display_name(
        country: Option<&str>,
        province: Option<&str>,
        city: Option<&str>,
        district: Option<&str>,
        locality: Option<&str>,
    ) -> String {
        let mut parts: Vec<&str> = Vec::new();
        let is_china =
            country.is_some_and(|c| c.contains("中国") || c.eq_ignore_ascii_case("China"));
        let candidates = [
            if is_china { None } else { country },
            province,
            city,
            district,
            locality,
        ];
        for val in candidates {
            if let Some(s) = val.map(str::trim).filter(|s| !s.is_empty())
                && !parts.iter().any(|&p| p == s)
            {
                parts.push(s);
            }
        }
        parts.join(" ")
    }

    /// 供导出观测点名称使用：优先具体地点，其次区县/城市，最后完整展示名。
    pub fn spot_name(&self) -> Option<&str> {
        self.locality
            .as_deref()
            .or(self.district.as_deref())
            .or(self.city.as_deref())
            .or(if self.display_name.is_empty() {
                None
            } else {
                Some(self.display_name.as_str())
            })
    }
}

/// 约 110m 网格缓存键（小数点后 3 位）。
pub fn cache_key(lat: f64, lon: f64) -> String {
    format!("{:.3},{:.3}", lat, lon)
}

/// 将经纬度按 `0.1°` 网格（约市/县级 ~11km 精度）四舍五入模糊，并钳制到合法范围 `[-90, 90] × [-180, 180]`。
pub fn fuzz_coord_city_level(lat: f64, lon: f64) -> (f64, f64) {
    let clean_lat = if lat.is_nan() {
        0.0
    } else {
        lat.clamp(-90.0, 90.0)
    };
    let clean_lon = if lon.is_nan() {
        0.0
    } else {
        lon.clamp(-180.0, 180.0)
    };
    let fuzzed_lat = ((clean_lat * 10.0).round() / 10.0).clamp(-90.0, 90.0);
    let fuzzed_lon = ((clean_lon * 10.0).round() / 10.0).clamp(-180.0, 180.0);
    (
        if fuzzed_lat == 0.0 { 0.0 } else { fuzzed_lat },
        if fuzzed_lon == 0.0 { 0.0 } else { fuzzed_lon },
    )
}

/// 中国省级行政区名 → eBird State/Province 代码（`CN-xx`）。
pub fn ebird_state_code(province: &str) -> Option<&'static str> {
    let p = province.trim();
    if p.is_empty() {
        return None;
    }
    const MAP: &[(&str, &str)] = &[
        ("北京", "CN-11"),
        ("天津", "CN-12"),
        ("河北", "CN-13"),
        ("山西", "CN-14"),
        ("内蒙古", "CN-15"),
        ("辽宁", "CN-21"),
        ("吉林", "CN-22"),
        ("黑龙江", "CN-23"),
        ("上海", "CN-31"),
        ("江苏", "CN-32"),
        ("浙江", "CN-33"),
        ("安徽", "CN-34"),
        ("福建", "CN-35"),
        ("江西", "CN-36"),
        ("山东", "CN-37"),
        ("河南", "CN-41"),
        ("湖北", "CN-42"),
        ("湖南", "CN-43"),
        ("广东", "CN-44"),
        ("广西", "CN-45"),
        ("海南", "CN-46"),
        ("重庆", "CN-50"),
        ("四川", "CN-51"),
        ("贵州", "CN-52"),
        ("云南", "CN-53"),
        ("西藏", "CN-54"),
        ("陕西", "CN-61"),
        ("甘肃", "CN-62"),
        ("青海", "CN-63"),
        ("宁夏", "CN-64"),
        ("新疆", "CN-65"),
        ("台湾", "TW"),
        ("香港", "HK"),
        ("澳门", "MO"),
    ];
    MAP.iter()
        .find(|(prefix, _)| p.contains(prefix))
        .map(|(_, code)| *code)
}

struct GeoCacheState {
    loaded_from_disk: bool,
    entries: HashMap<String, GeoPlace>,
}

fn mem_cache() -> &'static Mutex<GeoCacheState> {
    static CACHE: OnceLock<Mutex<GeoCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(GeoCacheState {
            loaded_from_disk: false,
            entries: HashMap::new(),
        })
    })
}

fn ensure_disk_loaded(cache_file: Option<&Path>) {
    let Some(path) = cache_file else { return };
    let mut guard = mem_cache().lock();
    if guard.loaded_from_disk {
        return;
    }
    guard.loaded_from_disk = true;
    if let Ok(text) = std::fs::read_to_string(path)
        && let Ok(map) = serde_json::from_str::<HashMap<String, GeoPlace>>(&text)
    {
        guard.entries.extend(map);
    }
}

fn save_to_cache(key: String, place: &GeoPlace, cache_file: Option<&Path>) {
    let snapshot = {
        let mut guard = mem_cache().lock();
        guard.entries.insert(key, place.clone());
        cache_file.map(|_| guard.entries.clone())
    };
    if let (Some(path), Some(map)) = (cache_file, snapshot) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&map) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
}

/// 仅查本地缓存（零网络 I/O），命中即返回。
pub fn lookup_cached(lat: f64, lon: f64, cache_file: Option<&Path>) -> Option<GeoPlace> {
    ensure_disk_loaded(cache_file);
    let key = cache_key(lat, lon);
    mem_cache().lock().entries.get(&key).cloned()
}

/// 逆地理编码：优先命中本地缓存，未命中则请求在线服务（Nominatim → BigDataCloud 回退）并落盘缓存。
///
/// 应在后台线程调用，切勿阻塞 UI 线程。
pub fn reverse_geocode(lat: f64, lon: f64, cache_file: Option<&Path>) -> Option<GeoPlace> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return None;
    }
    if let Some(hit) = lookup_cached(lat, lon, cache_file) {
        return Some(hit);
    }
    let place = fetch_nominatim(lat, lon).or_else(|| fetch_bigdatacloud(lat, lon))?;
    if !place.display_name.is_empty() {
        save_to_cache(cache_key(lat, lon), &place, cache_file);
    }
    Some(place)
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into()
}

fn fetch_nominatim(lat: f64, lon: f64) -> Option<GeoPlace> {
    let url = format!(
        "https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat={lat:.6}&lon={lon:.6}&accept-language=zh-CN&zoom=14"
    );
    let agent = http_agent();
    let mut resp = agent
        .get(&url)
        .header(
            "User-Agent",
            concat!(
                "Pitta/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/mtaech/nest)"
            ),
        )
        .call()
        .ok()?;
    let body = resp.body_mut().read_to_string().ok()?;
    parse_nominatim_json(&body)
}

fn fetch_bigdatacloud(lat: f64, lon: f64) -> Option<GeoPlace> {
    let url = format!(
        "https://api.bigdatacloud.net/data/reverse-geocode-client?latitude={lat:.6}&longitude={lon:.6}&localityLanguage=zh"
    );
    let agent = http_agent();
    let mut resp = agent
        .get(&url)
        .header("User-Agent", concat!("Pitta/", env!("CARGO_PKG_VERSION")))
        .call()
        .ok()?;
    let body = resp.body_mut().read_to_string().ok()?;
    parse_bigdatacloud_json(&body)
}

pub(crate) fn parse_nominatim_json(body: &str) -> Option<GeoPlace> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let addr = v.get("address")?;
    let pick = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|&k| {
            addr.get(k)
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
    };
    let country = pick(&["country"]);
    let country_code = pick(&["country_code"]).map(|c| c.to_ascii_uppercase());
    let province = pick(&["state", "province", "region"]);
    let city = pick(&["city", "prefecture", "municipality", "state_district"]);
    let district = pick(&["county", "district", "suburb", "town", "borough"]);
    let locality = v
        .get("name")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            pick(&[
                "leisure",
                "natural",
                "park",
                "village",
                "hamlet",
                "neighbourhood",
            ])
        });

    let mut display_name = GeoPlace::build_display_name(
        country.as_deref(),
        province.as_deref(),
        city.as_deref(),
        district.as_deref(),
        locality.as_deref(),
    );
    if display_name.is_empty()
        && let Some(raw) = v.get("display_name").and_then(|x| x.as_str())
    {
        display_name = raw.trim().to_string();
    }
    if display_name.is_empty() {
        return None;
    }
    Some(GeoPlace {
        country,
        country_code,
        province,
        city,
        district,
        locality,
        display_name,
    })
}

pub(crate) fn parse_bigdatacloud_json(body: &str) -> Option<GeoPlace> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let pick = |key: &str| -> Option<String> {
        v.get(key)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let country = pick("countryName");
    let country_code = pick("countryCode").map(|c| c.to_ascii_uppercase());
    let province = pick("principalSubdivision");
    let city = pick("city");
    let locality = pick("locality");

    let display_name = GeoPlace::build_display_name(
        country.as_deref(),
        province.as_deref(),
        city.as_deref(),
        None,
        locality.as_deref(),
    );
    if display_name.is_empty() {
        return None;
    }
    Some(GeoPlace {
        country,
        country_code,
        province,
        city,
        district: None,
        locality,
        display_name,
    })
}

// ============================================================================
// 离线中国省级边界、世界大洲轮廓、地图投影与足迹点位聚类（100% 离线）
// ============================================================================

/// 离线中国省级行政区定义（内置简化多边形与质心，零网络依赖）。
#[derive(Debug, Clone, Copy)]
pub struct ChinaProvince {
    /// eBird / ISO 区域代码（如 `CN-32`、`TW`、`HK`、`MO`）
    pub code: &'static str,
    /// 标准中文全称（如 `江苏省`）
    pub name: &'static str,
    /// 简洁中文简称（如 `江苏`）
    pub short_name: &'static str,
    /// 英文名（用于匹配 eBird / 英文记录）
    pub en_name: &'static str,
    /// 质心坐标 `(lat, lon)`
    pub centroid: (f64, f64),
    /// 近似经纬度多边形顶点 `(lat, lon)`（闭合顺序）
    pub polygon: &'static [(f64, f64)],
    /// 优先判定权重（直辖市/特别行政区等嵌入省内的小区优先匹配）
    pub priority: u8,
}

/// 从外部 `data/geo/provinces.json`（可选 GeoJSON）加载的省级多边形。
#[derive(Debug, Clone)]
pub struct LoadedProvincePolygon {
    pub code: String,
    pub name: String,
    pub short_name: String,
    pub centroid: (f64, f64),
    /// 多环集合：每个环为 `(lat, lon)` 顶点序列
    pub rings: Vec<Vec<(f64, f64)>>,
}

/// 插件运行时提供的省级边界覆盖层（线程安全，可热替换；为空时完全回退内置数据）。
fn plugin_region_layers() -> &'static RwLock<Vec<LoadedProvincePolygon>> {
    static LAYERS: OnceLock<RwLock<Vec<LoadedProvincePolygon>>> = OnceLock::new();
    LAYERS.get_or_init(|| RwLock::new(Vec::new()))
}

/// 安装或替换插件提供的省级边界覆盖层（例如驱动按 `geojson_file` 加载的 GeoJSON）。
pub fn set_plugin_region_layers(layers: Vec<LoadedProvincePolygon>) {
    *plugin_region_layers().write() = layers;
}

/// 清空插件省级覆盖层，坐标判定回退到内置静态数据。
pub fn clear_plugin_region_layers() {
    plugin_region_layers().write().clear();
}

/// 当前是否已安装非空的插件省级覆盖层。
pub fn has_plugin_region_layers() -> bool {
    !plugin_region_layers().read().is_empty()
}

/// 离线内置中国 34 个省级行政区多边形与质心（按简化地理坐标绘制，兼顾精度与离线渲染性能）。
pub const CHINA_PROVINCES: &[ChinaProvince] = &[
    ChinaProvince {
        code: "CN-11",
        name: "北京市",
        short_name: "北京",
        en_name: "Beijing",
        centroid: (40.18, 116.41),
        polygon: &[
            (41.05, 116.0),
            (40.95, 117.3),
            (40.15, 117.5),
            (39.45, 116.7),
            (39.45, 115.6),
            (40.25, 115.42),
        ],
        priority: 3,
    },
    ChinaProvince {
        code: "CN-12",
        name: "天津市",
        short_name: "天津",
        en_name: "Tianjin",
        centroid: (39.13, 117.30),
        polygon: &[
            (40.25, 117.15),
            (40.15, 117.95),
            (39.10, 118.02),
            (38.56, 117.50),
            (38.75, 116.72),
            (39.55, 116.75),
        ],
        priority: 3,
    },
    ChinaProvince {
        code: "CN-31",
        name: "上海市",
        short_name: "上海",
        en_name: "Shanghai",
        centroid: (31.23, 121.47),
        polygon: &[
            (31.86, 121.15),
            (31.65, 122.05),
            (30.88, 121.95),
            (30.68, 121.15),
            (31.18, 120.86),
        ],
        priority: 3,
    },
    ChinaProvince {
        code: "HK",
        name: "香港特别行政区",
        short_name: "香港",
        en_name: "Hong Kong",
        centroid: (22.35, 114.15),
        polygon: &[
            (22.56, 113.84),
            (22.56, 114.44),
            (22.15, 114.44),
            (22.15, 113.84),
        ],
        priority: 4,
    },
    ChinaProvince {
        code: "MO",
        name: "澳门特别行政区",
        short_name: "澳门",
        en_name: "Macau",
        centroid: (22.19, 113.55),
        polygon: &[
            (22.25, 113.48),
            (22.25, 113.62),
            (22.10, 113.62),
            (22.10, 113.48),
        ],
        priority: 4,
    },
    ChinaProvince {
        code: "CN-50",
        name: "重庆市",
        short_name: "重庆",
        en_name: "Chongqing",
        centroid: (29.85, 107.60),
        polygon: &[
            (32.18, 108.55),
            (31.65, 110.10),
            (29.80, 109.75),
            (28.20, 109.10),
            (28.55, 106.75),
            (29.10, 105.30),
            (30.35, 105.55),
            (31.25, 107.60),
        ],
        priority: 2,
    },
    ChinaProvince {
        code: "CN-64",
        name: "宁夏回族自治区",
        short_name: "宁夏",
        en_name: "Ningxia",
        centroid: (37.45, 106.15),
        polygon: &[
            (39.38, 106.25),
            (38.90, 107.30),
            (37.10, 107.65),
            (35.25, 106.75),
            (35.55, 105.25),
            (37.45, 104.35),
            (38.80, 105.75),
        ],
        priority: 2,
    },
    ChinaProvince {
        code: "CN-46",
        name: "海南省",
        short_name: "海南",
        en_name: "Hainan",
        centroid: (19.20, 109.75),
        polygon: &[
            (20.15, 110.20),
            (19.95, 111.05),
            (18.75, 110.65),
            (18.15, 109.55),
            (18.45, 108.65),
            (19.45, 108.65),
            (20.02, 109.55),
        ],
        priority: 2,
    },
    ChinaProvince {
        code: "TW",
        name: "台湾省",
        short_name: "台湾",
        en_name: "Taiwan",
        centroid: (23.70, 120.95),
        polygon: &[
            (25.30, 121.55),
            (24.95, 122.02),
            (23.55, 121.55),
            (21.90, 120.85),
            (22.45, 120.30),
            (23.95, 120.10),
            (25.05, 121.05),
        ],
        priority: 2,
    },
    ChinaProvince {
        code: "CN-13",
        name: "河北省",
        short_name: "河北",
        en_name: "Hebei",
        centroid: (38.85, 115.65),
        polygon: &[
            (42.60, 117.30),
            (41.50, 119.85),
            (39.95, 119.75),
            (38.30, 117.75),
            (36.05, 115.10),
            (36.45, 113.55),
            (38.45, 113.65),
            (40.15, 113.85),
            (41.95, 114.60),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-14",
        name: "山西省",
        short_name: "山西",
        en_name: "Shanxi",
        centroid: (37.65, 112.45),
        polygon: &[
            (40.70, 113.80),
            (38.60, 114.15),
            (36.00, 113.70),
            (34.60, 111.50),
            (34.65, 110.25),
            (37.40, 110.70),
            (39.50, 111.15),
            (40.55, 112.70),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-15",
        name: "内蒙古自治区",
        short_name: "内蒙古",
        en_name: "Inner Mongolia",
        centroid: (43.65, 113.90),
        polygon: &[
            (53.30, 121.40),
            (50.00, 125.50),
            (46.30, 123.30),
            (43.20, 123.60),
            (41.50, 119.85),
            (42.40, 116.80),
            (41.40, 113.50),
            (39.40, 111.10),
            (37.55, 108.40),
            (38.50, 105.60),
            (38.80, 101.00),
            (42.30, 97.20),
            (42.75, 101.50),
            (44.20, 111.80),
            (46.70, 119.50),
            (49.80, 116.80),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-21",
        name: "辽宁省",
        short_name: "辽宁",
        en_name: "Liaoning",
        centroid: (41.30, 122.60),
        polygon: &[
            (43.40, 124.20),
            (41.40, 125.70),
            (39.80, 124.30),
            (38.75, 121.25),
            (40.50, 121.95),
            (40.00, 119.70),
            (41.50, 119.20),
            (42.90, 121.80),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-22",
        name: "吉林省",
        short_name: "吉林",
        en_name: "Jilin",
        centroid: (43.65, 126.15),
        polygon: &[
            (46.25, 123.30),
            (45.50, 127.10),
            (43.90, 131.15),
            (42.45, 130.65),
            (41.40, 128.10),
            (40.95, 125.60),
            (42.85, 123.60),
            (44.60, 121.80),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-23",
        name: "黑龙江省",
        short_name: "黑龙江",
        en_name: "Heilongjiang",
        centroid: (47.85, 128.10),
        polygon: &[
            (53.55, 123.50),
            (51.40, 127.00),
            (48.35, 134.90),
            (45.10, 133.50),
            (43.40, 131.20),
            (44.50, 127.60),
            (45.70, 124.20),
            (47.80, 122.70),
            (50.30, 125.20),
            (53.30, 121.40),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-32",
        name: "江苏省",
        short_name: "江苏",
        en_name: "Jiangsu",
        centroid: (32.95, 119.45),
        polygon: &[
            (35.12, 119.20),
            (33.90, 120.60),
            (31.85, 121.95),
            (30.80, 120.90),
            (31.25, 118.80),
            (32.15, 118.35),
            (33.40, 118.25),
            (34.55, 116.40),
            (34.95, 117.90),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-33",
        name: "浙江省",
        short_name: "浙江",
        en_name: "Zhejiang",
        centroid: (29.15, 120.15),
        polygon: &[
            (31.18, 119.65),
            (30.90, 121.55),
            (29.80, 122.40),
            (27.20, 120.75),
            (27.30, 119.10),
            (28.50, 118.05),
            (30.25, 118.45),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-34",
        name: "安徽省",
        short_name: "安徽",
        en_name: "Anhui",
        centroid: (31.85, 117.25),
        polygon: &[
            (34.60, 116.50),
            (33.40, 118.25),
            (32.15, 118.40),
            (31.20, 119.55),
            (29.45, 118.50),
            (29.75, 116.65),
            (31.30, 115.40),
            (33.15, 114.90),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-35",
        name: "福建省",
        short_name: "福建",
        en_name: "Fujian",
        centroid: (26.05, 118.00),
        polygon: &[
            (28.30, 118.50),
            (27.20, 120.55),
            (25.35, 119.75),
            (23.55, 117.45),
            (24.30, 116.10),
            (25.95, 115.90),
            (27.70, 117.25),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-36",
        name: "江西省",
        short_name: "江西",
        en_name: "Jiangxi",
        centroid: (27.60, 115.70),
        polygon: &[
            (30.08, 116.55),
            (29.35, 118.45),
            (27.70, 117.25),
            (25.95, 115.95),
            (24.50, 115.30),
            (24.75, 113.85),
            (26.90, 113.65),
            (29.25, 114.20),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-37",
        name: "山东省",
        short_name: "山东",
        en_name: "Shandong",
        centroid: (36.35, 118.15),
        polygon: &[
            (38.25, 117.85),
            (37.75, 120.70),
            (37.40, 122.70),
            (36.05, 120.50),
            (35.05, 119.30),
            (34.50, 116.35),
            (34.80, 114.85),
            (36.75, 115.40),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-41",
        name: "河南省",
        short_name: "河南",
        en_name: "Henan",
        centroid: (33.88, 113.62),
        polygon: &[
            (36.35, 114.40),
            (35.30, 115.85),
            (34.45, 116.50),
            (32.15, 115.80),
            (31.40, 115.40),
            (32.30, 112.40),
            (33.40, 110.40),
            (34.80, 110.35),
            (35.40, 112.50),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-42",
        name: "湖北省",
        short_name: "湖北",
        en_name: "Hubei",
        centroid: (30.98, 112.25),
        polygon: &[
            (33.25, 110.50),
            (32.30, 112.45),
            (31.45, 115.60),
            (29.85, 116.10),
            (29.10, 114.15),
            (29.40, 111.75),
            (29.05, 109.10),
            (30.80, 108.45),
            (32.55, 109.50),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-43",
        name: "湖南省",
        short_name: "湖南",
        en_name: "Hunan",
        centroid: (27.60, 111.70),
        polygon: &[
            (30.10, 111.30),
            (29.40, 114.15),
            (26.85, 113.75),
            (24.75, 113.70),
            (24.70, 111.30),
            (25.85, 109.40),
            (27.95, 108.90),
            (29.65, 109.35),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-44",
        name: "广东省",
        short_name: "广东",
        en_name: "Guangdong",
        centroid: (23.35, 113.45),
        polygon: &[
            (25.45, 113.80),
            (24.60, 116.65),
            (23.55, 117.30),
            (22.45, 114.60),
            (21.75, 112.20),
            (20.20, 110.45),
            (21.45, 109.70),
            (23.45, 111.30),
            (25.10, 112.10),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-45",
        name: "广西壮族自治区",
        short_name: "广西",
        en_name: "Guangxi",
        centroid: (23.80, 108.80),
        polygon: &[
            (26.35, 110.90),
            (24.85, 111.80),
            (23.30, 111.35),
            (21.45, 109.75),
            (21.50, 108.00),
            (22.65, 106.50),
            (24.30, 104.55),
            (25.35, 106.20),
            (25.95, 109.10),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-51",
        name: "四川省",
        short_name: "四川",
        en_name: "Sichuan",
        centroid: (30.65, 102.70),
        polygon: &[
            (34.30, 103.00),
            (32.85, 106.30),
            (32.15, 108.55),
            (30.35, 105.50),
            (29.00, 105.30),
            (27.80, 105.60),
            (26.05, 101.80),
            (27.70, 100.20),
            (28.30, 99.00),
            (31.80, 97.45),
            (33.90, 99.60),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-52",
        name: "贵州省",
        short_name: "贵州",
        en_name: "Guizhou",
        centroid: (26.82, 106.85),
        polygon: &[
            (29.15, 107.60),
            (28.15, 109.30),
            (25.90, 109.40),
            (24.65, 106.30),
            (25.00, 104.30),
            (27.20, 103.65),
            (28.45, 105.65),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-53",
        name: "云南省",
        short_name: "云南",
        en_name: "Yunnan",
        centroid: (24.95, 101.50),
        polygon: &[
            (29.15, 98.70),
            (27.80, 100.30),
            (28.50, 104.20),
            (26.75, 104.60),
            (24.45, 106.15),
            (22.65, 104.20),
            (21.15, 101.50),
            (22.00, 99.30),
            (24.10, 97.55),
            (26.80, 98.60),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-54",
        name: "西藏自治区",
        short_name: "西藏",
        en_name: "Tibet",
        centroid: (31.50, 88.40),
        polygon: &[
            (35.80, 79.80),
            (36.30, 87.50),
            (33.70, 92.50),
            (32.10, 97.50),
            (28.40, 99.00),
            (27.80, 94.50),
            (27.20, 88.90),
            (28.50, 84.50),
            (30.40, 80.50),
            (33.60, 78.50),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-61",
        name: "陕西省",
        short_name: "陕西",
        en_name: "Shaanxi",
        centroid: (35.20, 108.90),
        polygon: &[
            (39.55, 111.15),
            (37.40, 110.70),
            (34.65, 110.35),
            (33.30, 110.60),
            (31.70, 109.55),
            (32.15, 107.60),
            (32.85, 105.50),
            (34.65, 106.45),
            (36.60, 107.70),
            (37.80, 107.40),
            (39.30, 109.60),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-62",
        name: "甘肃省",
        short_name: "甘肃",
        en_name: "Gansu",
        centroid: (37.80, 100.90),
        polygon: &[
            (42.70, 96.50),
            (41.50, 97.50),
            (39.30, 101.50),
            (37.50, 104.35),
            (35.75, 105.25),
            (36.70, 108.50),
            (34.80, 107.50),
            (32.60, 105.40),
            (33.90, 101.20),
            (35.70, 102.60),
            (37.60, 101.60),
            (39.40, 96.80),
            (39.10, 93.00),
            (41.50, 93.80),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-63",
        name: "青海省",
        short_name: "青海",
        en_name: "Qinghai",
        centroid: (35.75, 96.00),
        polygon: &[
            (39.20, 93.00),
            (39.00, 98.80),
            (37.45, 102.30),
            (35.40, 102.85),
            (33.80, 101.20),
            (32.10, 97.50),
            (33.70, 92.50),
            (35.80, 89.50),
            (38.10, 90.20),
        ],
        priority: 1,
    },
    ChinaProvince {
        code: "CN-65",
        name: "新疆维吾尔自治区",
        short_name: "新疆",
        en_name: "Xinjiang",
        centroid: (41.20, 85.20),
        polygon: &[
            (49.15, 87.60),
            (47.30, 90.50),
            (44.20, 95.50),
            (42.50, 96.40),
            (39.10, 92.80),
            (36.50, 88.50),
            (35.30, 80.50),
            (37.00, 74.50),
            (39.60, 73.60),
            (42.50, 80.10),
            (45.20, 82.00),
            (47.10, 83.00),
        ],
        priority: 1,
    },
];

/// 简化全球大陆轮廓（`(lat, lon)`，用于缩放到全球视野时渲染离线底图，零网络请求）。
pub const WORLD_LANDMASS_POLYGONS: &[(&str, &[(f64, f64)])] = &[
    (
        "Eurasia",
        &[
            (36.0, -9.0),
            (43.5, -9.0),
            (48.5, -4.5),
            (51.0, 2.0),
            (55.5, 8.5),
            (60.0, 5.5),
            (70.5, 20.0),
            (69.5, 33.0),
            (68.5, 60.0),
            (73.0, 80.0),
            (75.5, 105.0),
            (71.5, 138.0),
            (66.0, 170.0),
            (59.0, 162.0),
            (53.0, 141.0),
            (43.0, 134.0),
            (35.0, 129.0),
            (39.5, 124.0),
            (37.5, 122.5),
            (31.0, 122.0),
            (22.0, 114.0),
            (20.0, 106.0),
            (10.5, 107.0),
            (1.5, 103.5),
            (16.0, 97.0),
            (22.0, 90.0),
            (8.0, 77.5),
            (23.0, 68.5),
            (25.0, 56.5),
            (13.0, 44.0),
            (29.5, 34.5),
            (36.5, 36.0),
            (41.0, 27.0),
            (38.0, 22.0),
            (44.5, 13.5),
            (43.5, 4.5),
        ],
    ),
    (
        "Africa",
        &[
            (35.8, -5.5),
            (37.0, 10.5),
            (31.5, 25.0),
            (31.2, 32.5),
            (12.0, 43.5),
            (11.5, 51.2),
            (-1.5, 41.5),
            (-15.0, 40.5),
            (-26.0, 32.8),
            (-34.8, 20.0),
            (-32.0, 18.0),
            (-17.5, 11.8),
            (4.5, 9.5),
            (5.0, -4.0),
            (14.5, -17.5),
            (27.5, -13.0),
        ],
    ),
    (
        "NorthAmerica",
        &[
            (60.0, -165.0),
            (71.0, -156.0),
            (69.5, -133.0),
            (67.0, -95.0),
            (60.0, -64.5),
            (47.0, -53.0),
            (41.0, -70.0),
            (25.0, -80.2),
            (30.0, -88.0),
            (21.0, -97.5),
            (16.0, -84.0),
            (8.0, -78.0),
            (15.0, -93.0),
            (23.0, -106.5),
            (32.5, -117.0),
            (48.5, -124.5),
            (59.0, -138.0),
        ],
    ),
    (
        "SouthAmerica",
        &[
            (11.0, -74.5),
            (10.5, -62.0),
            (0.0, -50.0),
            (-5.5, -35.0),
            (-23.0, -43.0),
            (-35.0, -53.5),
            (-54.5, -68.0),
            (-45.0, -75.0),
            (-18.5, -70.5),
            (-5.0, -81.2),
            (4.0, -77.5),
        ],
    ),
    (
        "Australia",
        &[
            (-12.0, 131.0),
            (-11.0, 142.5),
            (-20.0, 149.0),
            (-37.5, 150.0),
            (-38.0, 141.0),
            (-32.0, 132.0),
            (-35.0, 117.5),
            (-22.0, 113.5),
        ],
    ),
    (
        "Japan",
        &[
            (45.2, 141.8),
            (43.2, 145.5),
            (40.5, 141.5),
            (35.0, 140.5),
            (31.2, 130.5),
            (34.0, 131.0),
            (37.5, 137.0),
            (41.5, 140.0),
        ],
    ),
    (
        "UK",
        &[
            (58.6, -5.0),
            (57.5, -1.8),
            (52.5, 1.8),
            (50.1, -5.5),
            (53.5, -4.5),
            (55.5, -5.8),
        ],
    ),
    (
        "Greenland",
        &[
            (82.0, -35.0),
            (72.0, -22.0),
            (60.0, -44.0),
            (68.0, -54.0),
            (78.0, -68.0),
        ],
    ),
    (
        "NewZealand",
        &[
            (-35.0, 173.0),
            (-37.8, 178.5),
            (-41.5, 175.0),
            (-46.5, 168.0),
            (-43.5, 169.5),
            (-39.0, 174.0),
        ],
    ),
];

/// 返回全部内置中国省级行政区定义。
pub fn china_provinces() -> &'static [ChinaProvince] {
    CHINA_PROVINCES
}

/// 尝试从可选 `data/geo/provinces.json` 加载更精细的 GeoJSON 省级多边形；不存在或格式异常时安静返回 `None`。
pub fn load_geojson_provinces(path: &Path) -> Option<Vec<LoadedProvincePolygon>> {
    let raw = std::fs::read_to_string(path).ok()?;
    parse_geojson_provinces(&raw)
}

/// 解析 GeoJSON `FeatureCollection` 格式的省级边界（支持 `Polygon` 与 `MultiPolygon`）。
pub fn parse_geojson_provinces(raw: &str) -> Option<Vec<LoadedProvincePolygon>> {
    let root: serde_json::Value = serde_json::from_str(raw).ok()?;
    let features = root.get("features")?.as_array()?;
    let mut out = Vec::new();
    for feat in features {
        let props = feat.get("properties");
        let name_raw = props
            .and_then(|p| {
                p.get("name")
                    .or_else(|| p.get("NL_NAME_1"))
                    .or_else(|| p.get("NAME_1"))
                    .and_then(|v| v.as_str())
            })
            .unwrap_or("")
            .trim();
        let adcode_raw = props
            .and_then(|p| {
                p.get("adcode").and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
            })
            .unwrap_or_default();
        let matched =
            province_by_name_or_code(name_raw).or_else(|| province_by_name_or_code(&adcode_raw));
        let (code, name, short_name) = if let Some(p) = matched {
            (
                p.code.to_string(),
                p.name.to_string(),
                p.short_name.to_string(),
            )
        } else if !name_raw.is_empty() {
            (
                adcode_raw.clone(),
                name_raw.to_string(),
                name_raw.to_string(),
            )
        } else {
            continue;
        };

        let Some(geom) = feat.get("geometry") else {
            continue;
        };
        let geom_type = geom.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let Some(coords) = geom.get("coordinates") else {
            continue;
        };
        let mut rings: Vec<Vec<(f64, f64)>> = Vec::new();
        let push_ring = |ring_val: &serde_json::Value, dst: &mut Vec<Vec<(f64, f64)>>| {
            let Some(arr) = ring_val.as_array() else {
                return;
            };
            let mut ring = Vec::with_capacity(arr.len());
            for pt in arr {
                if let Some(pair) = pt.as_array()
                    && pair.len() >= 2
                    && let (Some(lon), Some(lat)) = (pair[0].as_f64(), pair[1].as_f64())
                {
                    ring.push((lat, lon));
                }
            }
            if ring.len() >= 3 {
                dst.push(ring);
            }
        };
        match geom_type {
            "Polygon" => {
                if let Some(poly) = coords.as_array()
                    && let Some(outer) = poly.first()
                {
                    push_ring(outer, &mut rings);
                }
            }
            "MultiPolygon" => {
                if let Some(polys) = coords.as_array() {
                    for poly in polys {
                        if let Some(outer) = poly.as_array().and_then(|a| a.first()) {
                            push_ring(outer, &mut rings);
                        }
                    }
                }
            }
            _ => continue,
        }
        if rings.is_empty() {
            continue;
        }
        let centroid = matched
            .map(|p| p.centroid)
            .unwrap_or_else(|| ring_centroid(&rings[0]));
        out.push(LoadedProvincePolygon {
            code,
            name,
            short_name,
            centroid,
            rings,
        });
    }
    if out.is_empty() { None } else { Some(out) }
}

fn ring_centroid(ring: &[(f64, f64)]) -> (f64, f64) {
    if ring.is_empty() {
        return (35.0, 105.0);
    }
    let (sum_lat, sum_lon) = ring
        .iter()
        .fold((0.0, 0.0), |(la, lo), &(a, b)| (la + a, lo + b));
    let n = ring.len() as f64;
    (sum_lat / n, sum_lon / n)
}

/// 按中文省名、简称、英文名、eBird 代码（`CN-32`、`TW`、`HK`、`MO`）或 6 位国标码前缀查找中国省份。
pub fn province_by_name_or_code(raw: &str) -> Option<&'static ChinaProvince> {
    let q = raw.trim();
    if q.is_empty() {
        return None;
    }
    let upper = q.to_ascii_uppercase();
    // 1. 精确代码匹配（含 CN-xx / TW / HK / MO / 6 位 adcode 前两位）
    for p in CHINA_PROVINCES {
        if p.code.eq_ignore_ascii_case(&upper) {
            return Some(p);
        }
        if let Some(num) = p.code.strip_prefix("CN-") {
            if upper == num
                || (upper.len() == 6
                    && upper.starts_with(num)
                    && upper.chars().all(|c| c.is_ascii_digit()))
            {
                return Some(p);
            }
        }
    }
    // 2. 中文全称/简称包含匹配（先精确后子串，避免误命中）
    for p in CHINA_PROVINCES {
        if q == p.name || q == p.short_name {
            return Some(p);
        }
    }
    for p in CHINA_PROVINCES {
        if q.contains(p.short_name) || p.name.contains(q) {
            return Some(p);
        }
    }
    // 3. 英文名及常见拼音别名匹配
    let lower = q.to_ascii_lowercase();
    let alias_code: Option<&str> = match lower.as_str() {
        "nei mongol" | "neimenggu" | "inner mongolia" => Some("CN-15"),
        "xizang" | "tibet" => Some("CN-54"),
        "macao" | "macau" => Some("MO"),
        "hong kong" | "hongkong" => Some("HK"),
        "taiwan" => Some("TW"),
        "shanxi" => Some("CN-14"),
        "shaanxi" | "shanxi (shaanxi)" => Some("CN-61"),
        _ => None,
    };
    if let Some(code) = alias_code {
        return CHINA_PROVINCES.iter().find(|p| p.code == code);
    }
    for p in CHINA_PROVINCES {
        if lower == p.en_name.to_ascii_lowercase()
            || lower.contains(&p.en_name.to_ascii_lowercase())
        {
            return Some(p);
        }
    }
    None
}

/// 射线法判断 `(lat, lon)` 是否在多边形内部。
pub fn point_in_polygon(lat: f64, lon: f64, poly: &[(f64, f64)]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (yi, xi) = poly[i];
        let (yj, xj) = poly[j];
        let intersect =
            ((yi > lat) != (yj > lat)) && (lon < (xj - xi) * (lat - yi) / ((yj - yi) + 1e-15) + xi);
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn loaded_layer_contains(layer: &LoadedProvincePolygon, lat: f64, lon: f64) -> bool {
    // 奇偶规则统一处理 Polygon 的外环与洞环、MultiPolygon 的多个外环。
    let mut hits = 0usize;
    for ring in &layer.rings {
        if ring.iter().any(|&(a, b)| !a.is_finite() || !b.is_finite()) {
            continue;
        }
        if point_in_polygon(lat, lon, ring) {
            hits += 1;
        }
    }
    hits % 2 == 1
}

fn static_province_for_layer(layer: &LoadedProvincePolygon) -> Option<&'static ChinaProvince> {
    [
        layer.code.as_str(),
        layer.name.as_str(),
        layer.short_name.as_str(),
    ]
    .into_iter()
    .find_map(province_by_name_or_code)
}

/// 在给定插件边界层中查找坐标归属，并把结果映射回静态 `CHINA_PROVINCES` 条目。
///
/// 命中多个层时按静态省份 `priority` 取最高者；无命中、非法或无法匹配静态省份时返回 `None`。
pub fn resolve_loaded_province(
    lat: f64,
    lon: f64,
    layers: &[LoadedProvincePolygon],
) -> Option<&'static ChinaProvince> {
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    let mut best: Option<&'static ChinaProvince> = None;
    for layer in layers {
        if layer.rings.is_empty() || !loaded_layer_contains(layer, lat, lon) {
            continue;
        }
        let Some(prov) = static_province_for_layer(layer) else {
            continue;
        };
        if best.is_none_or(|cur| prov.priority > cur.priority) {
            best = Some(prov);
        }
    }
    best
}

/// 点到线段的最短近似球面距离（单位：km）。
fn point_to_polygon_edge_km(lat: f64, lon: f64, poly: &[(f64, f64)]) -> f64 {
    if poly.is_empty() {
        return f64::INFINITY;
    }
    let cos_lat = lat.to_radians().cos().abs().max(0.1);
    let mut best = f64::INFINITY;
    for i in 0..poly.len() {
        let (a_lat, a_lon) = poly[i];
        let (b_lat, b_lon) = poly[(i + 1) % poly.len()];
        let ax = (a_lon - lon) * cos_lat;
        let ay = a_lat - lat;
        let bx = (b_lon - lon) * cos_lat;
        let by = b_lat - lat;
        let dx = bx - ax;
        let dy = by - ay;
        let len2 = dx * dx + dy * dy;
        let t = if len2 < 1e-12 {
            0.0
        } else {
            (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0)
        };
        let px = ax + t * dx;
        let py = ay + t * dy;
        let deg = (px * px + py * py).sqrt();
        let km = deg * 111.32;
        if km < best {
            best = km;
        }
    }
    best
}

/// 球面 Haversine 距离（km）。
pub fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6371.0088;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().min(1.0).asin()
}

/// 100% 离线根据 GPS 坐标判断归属的中国省级行政区（优先精确命中 DataV SVG 边界，含近海滩涂容差）。
pub fn offline_province_for_coord(lat: f64, lon: f64) -> Option<&'static ChinaProvince> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(2.0..=55.5).contains(&lat)
        || !(72.0..=136.5).contains(&lon)
    {
        return None;
    }
    // 0. 插件运行时覆盖层优先于内置静态多边形
    {
        let layers = plugin_region_layers().read();
        if !layers.is_empty()
            && let Some(prov) = resolve_loaded_province(lat, lon, &layers)
        {
            return Some(prov);
        }
    }
    // 1. 多边形内命中：按 priority 降序（直辖市/港澳优先于外围大省）
    let mut best_inside: Option<&'static ChinaProvince> = None;
    for p in CHINA_PROVINCES {
        if point_in_polygon(lat, lon, p.polygon) {
            if best_inside.is_none_or(|cur| p.priority > cur.priority) {
                best_inside = Some(p);
            }
        }
    }
    if best_inside.is_some() {
        return best_inside;
    }
    // 2. 沿海滩涂/边界容差回退（≤ 65 km）
    let mut nearest: Option<(&'static ChinaProvince, f64)> = None;
    for p in CHINA_PROVINCES {
        let d = point_to_polygon_edge_km(lat, lon, p.polygon);
        if d <= 65.0 && nearest.is_none_or(|(_, cur)| d < cur) {
            nearest = Some((p, d));
        }
    }
    nearest.map(|(p, _)| p)
}

/// 离线地图投影模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapProjection {
    /// Web 墨卡托投影（视觉比例舒适，默认）
    #[default]
    WebMercator,
    /// 等距圆柱投影（经纬度线性映射）
    Equirectangular,
}

impl MapProjection {
    pub fn label(self) -> &'static str {
        match self {
            Self::WebMercator => "墨卡托",
            Self::Equirectangular => "等距投影",
        }
    }
}

/// 离线地图视口与投影变换参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapViewport {
    pub center_lat: f64,
    pub center_lon: f64,
    /// 缩放倍率（1.0 = 全球宽适配画布，约 4.2 = 中国全境）
    pub zoom: f64,
    pub width: f32,
    pub height: f32,
    pub projection: MapProjection,
}

impl Default for MapViewport {
    fn default() -> Self {
        Self::china_default(800.0, 560.0)
    }
}

const MAX_MERCATOR_LAT: f64 = 85.05112878;

fn project_normalized(lat: f64, lon: f64, projection: MapProjection) -> (f64, f64) {
    let clamped_lon = lon.clamp(-180.0, 180.0);
    let nx = (clamped_lon + 180.0) / 360.0;
    let ny = match projection {
        MapProjection::WebMercator => {
            let lat_rad = lat.clamp(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT).to_radians();
            (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI) * 0.5
        }
        MapProjection::Equirectangular => (90.0 - lat.clamp(-90.0, 90.0)) / 180.0,
    };
    (nx, ny)
}

fn unproject_normalized(nx: f64, ny: f64, projection: MapProjection) -> (f64, f64) {
    let lon = (nx.clamp(0.0, 1.0) * 360.0 - 180.0).clamp(-180.0, 180.0);
    let lat = match projection {
        MapProjection::WebMercator => {
            let n = std::f64::consts::PI * (1.0 - 2.0 * ny.clamp(0.0, 1.0));
            n.sinh()
                .atan()
                .to_degrees()
                .clamp(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT)
        }
        MapProjection::Equirectangular => (90.0 - ny.clamp(0.0, 1.0) * 180.0).clamp(-90.0, 90.0),
    };
    (lat, lon)
}

impl MapViewport {
    /// 中国全境默认视野（按画布宽高自适应 DataV 全图边界与南海诸岛）。
    pub fn china_default(width: f32, height: f32) -> Self {
        Self {
            center_lat: 35.5,
            center_lon: 104.0,
            zoom: 1.0,
            width: width.max(1.0),
            height: height.max(1.0),
            projection: MapProjection::WebMercator,
        }
    }

    /// 全球默认视野。
    pub fn world_default(width: f32, height: f32) -> Self {
        Self {
            center_lat: 22.0,
            center_lon: 15.0,
            zoom: 1.05,
            width: width.max(1.0),
            height: height.max(1.0),
            projection: MapProjection::WebMercator,
        }
    }

    fn world_px_scale(&self) -> (f64, f64) {
        let base_w = (self.width as f64).max(1.0) * self.zoom;
        let base_h = match self.projection {
            MapProjection::WebMercator => base_w,
            MapProjection::Equirectangular => base_w * 0.5,
        };
        (base_w, base_h)
    }

    /// 将地理坐标 `(lat, lon)` 投影为画布局部像素坐标 `(x, y)`。
    pub fn project(&self, lat: f64, lon: f64) -> (f32, f32) {
        let (cx, cy) = project_normalized(self.center_lat, self.center_lon, self.projection);
        let (px_n, py_n) = project_normalized(lat, lon, self.projection);
        let (world_w, world_h) = self.world_px_scale();
        let x = (self.width as f64) * 0.5 + (px_n - cx) * world_w;
        let y = (self.height as f64) * 0.5 + (py_n - cy) * world_h;
        (x as f32, y as f32)
    }

    /// 将画布局部像素坐标 `(x, y)` 反投影为地理坐标 `(lat, lon)`。
    pub fn unproject(&self, x: f32, y: f32) -> (f64, f64) {
        let (cx, cy) = project_normalized(self.center_lat, self.center_lon, self.projection);
        let (world_w, world_h) = self.world_px_scale();
        let nx = cx + ((x as f64) - (self.width as f64) * 0.5) / world_w;
        let ny = cy + ((y as f64) - (self.height as f64) * 0.5) / world_h;
        unproject_normalized(nx, ny, self.projection)
    }

    /// 围绕指定画布光标位置缩放（保持鼠标指向的地理点不漂移）。
    pub fn zoom_at(&mut self, factor: f64, cursor_x: f32, cursor_y: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let (anchor_lat, anchor_lon) = self.unproject(cursor_x, cursor_y);
        self.zoom = (self.zoom * factor).clamp(0.85, 1024.0);
        let (new_x, new_y) = self.project(anchor_lat, anchor_lon);
        self.pan_by(cursor_x - new_x, cursor_y - new_y);
    }

    /// 按画布像素增量平移视口。
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        let (cx, cy) = project_normalized(self.center_lat, self.center_lon, self.projection);
        let (world_w, world_h) = self.world_px_scale();
        let nx = (cx - (dx as f64) / world_w).clamp(0.0, 1.0);
        let ny = (cy - (dy as f64) / world_h).clamp(0.02, 0.98);
        let (lat, lon) = unproject_normalized(nx, ny, self.projection);
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// 自动调整中心与缩放，完整容纳给定坐标点集合。
    pub fn fit_points(&mut self, coords: &[(f64, f64)]) {
        let valid: Vec<(f64, f64)> = coords
            .iter()
            .copied()
            .filter(|(la, lo)| {
                la.is_finite()
                    && lo.is_finite()
                    && (-90.0..=90.0).contains(la)
                    && (-180.0..=180.0).contains(lo)
            })
            .collect();
        if valid.is_empty() {
            let def = Self::china_default(self.width, self.height);
            self.center_lat = def.center_lat;
            self.center_lon = def.center_lon;
            self.zoom = def.zoom;
            return;
        }
        if valid.len() == 1 {
            self.center_lat = valid[0].0;
            self.center_lon = valid[0].1;
            self.zoom = 14.0;
            return;
        }
        let mut min_nx = f64::INFINITY;
        let mut max_nx = f64::NEG_INFINITY;
        let mut min_ny = f64::INFINITY;
        let mut max_ny = f64::NEG_INFINITY;
        for (lat, lon) in valid {
            let (nx, ny) = project_normalized(lat, lon, self.projection);
            min_nx = min_nx.min(nx);
            max_nx = max_nx.max(nx);
            min_ny = min_ny.min(ny);
            max_ny = max_ny.max(ny);
        }
        let (clat, clon) = unproject_normalized(
            (min_nx + max_nx) * 0.5,
            (min_ny + max_ny) * 0.5,
            self.projection,
        );
        self.center_lat = clat;
        self.center_lon = clon;

        let span_x = (max_nx - min_nx).max(0.002);
        let span_y = (max_ny - min_ny).max(0.002);
        let zoom_x = 0.78 / span_x;
        let aspect = (self.height as f64).max(1.0) / (self.width as f64).max(1.0);
        let y_factor = match self.projection {
            MapProjection::WebMercator => 1.0,
            MapProjection::Equirectangular => 0.5,
        };
        let zoom_y = (0.78 * aspect) / (span_y * y_factor);
        self.zoom = zoom_x.min(zoom_y).clamp(1.0, 128.0);
    }

    /// 聚焦到指定中国省份（优先采用 DataV SVG 主板块精确包围盒）。
    pub fn focus_province(&mut self, province: &ChinaProvince) {
        self.fit_points(province.polygon);
    }
}

/// 地图足迹点位的数据来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FootprintSource {
    Photo,
    Ebird,
    BirdReport,
}

impl FootprintSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Photo => "照片",
            Self::Ebird => "eBird",
            Self::BirdReport => "观鸟记录中心",
        }
    }

    pub fn is_imported(self) -> bool {
        !matches!(self, Self::Photo)
    }
}

/// 地图足迹的标准化单条输入点位（可来自当前目录 EXIF、全局索引库或历史导入记录）。
#[derive(Debug, Clone)]
pub struct MapSightingPoint {
    pub lat: f64,
    pub lon: f64,
    pub source: FootprintSource,
    /// 物种展示名（无识别结论的照片可为空串）
    pub species_name: String,
    pub latin_name: String,
    pub date: Option<String>,
    pub province: Option<String>,
    pub location_name: Option<String>,
    /// 照片引用 `(folder, rel_path)`（导入记录为 `None`）
    pub photo_ref: Option<(String, String)>,
    /// 观测个体数量（照片默认为 1）
    pub count: u32,
}

/// 聚类图钉内的单物种汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterSpeciesSummary {
    pub species_name: String,
    pub latin_name: String,
    pub photo_count: usize,
    pub imported_count: usize,
    pub total_individuals: u64,
    pub latest_date: Option<String>,
}

/// 屏幕空间网格聚类后的地图图钉。
#[derive(Debug, Clone)]
pub struct MapCluster {
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    pub screen_x: f32,
    pub screen_y: f32,
    pub photo_count: usize,
    pub imported_count: usize,
    pub species_count: usize,
    pub species: Vec<ClusterSpeciesSummary>,
    /// 聚类内去重后的照片定位列表 `(folder, rel_path)`
    pub photo_refs: Vec<(String, String)>,
    pub province: Option<String>,
    pub label: String,
    pub pin_radius: f32,
    pub has_photos: bool,
    pub has_imported: bool,
}

/// 基于当前视口对足迹点位执行屏幕空间网格聚类（缩放时自动合并/拆分图钉）。
pub fn cluster_map_points(
    points: &[MapSightingPoint],
    viewport: &MapViewport,
    cell_px: f32,
) -> Vec<MapCluster> {
    let cell = cell_px.max(8.0);
    let mut buckets: BTreeMap<(i32, i32), Vec<&MapSightingPoint>> = BTreeMap::new();
    for pt in points {
        if !pt.lat.is_finite()
            || !pt.lon.is_finite()
            || !(-90.0..=90.0).contains(&pt.lat)
            || !(-180.0..=180.0).contains(&pt.lon)
        {
            continue;
        }
        let (sx, sy) = viewport.project(pt.lat, pt.lon);
        let gx = (sx / cell).floor() as i32;
        let gy = (sy / cell).floor() as i32;
        buckets.entry((gx, gy)).or_default().push(pt);
    }

    let mut clusters = Vec::with_capacity(buckets.len());
    for ((_gx, _gy), members) in buckets {
        let n = members.len() as f64;
        let avg_lat = members.iter().map(|m| m.lat).sum::<f64>() / n;
        let avg_lon = members.iter().map(|m| m.lon).sum::<f64>() / n;
        let (screen_x, screen_y) = viewport.project(avg_lat, avg_lon);

        let mut photo_refs_set: HashSet<(String, String)> = HashSet::new();
        let mut photo_refs: Vec<(String, String)> = Vec::new();
        let mut imported_count = 0usize;
        let mut species_map: HashMap<String, ClusterSpeciesSummary> = HashMap::new();
        let mut locality_freq: HashMap<String, usize> = HashMap::new();
        let mut province_freq: HashMap<String, usize> = HashMap::new();

        for m in &members {
            if let Some(ref pref) = m.photo_ref {
                if photo_refs_set.insert(pref.clone()) {
                    photo_refs.push(pref.clone());
                }
            }
            if m.source.is_imported() {
                imported_count += 1;
            }
            let sp = m.species_name.trim();
            if !sp.is_empty() {
                let entry =
                    species_map
                        .entry(sp.to_string())
                        .or_insert_with(|| ClusterSpeciesSummary {
                            species_name: sp.to_string(),
                            latin_name: m.latin_name.trim().to_string(),
                            photo_count: 0,
                            imported_count: 0,
                            total_individuals: 0,
                            latest_date: None,
                        });
                if entry.latin_name.is_empty() && !m.latin_name.trim().is_empty() {
                    entry.latin_name = m.latin_name.trim().to_string();
                }
                if m.source == FootprintSource::Photo {
                    entry.photo_count += 1;
                } else {
                    entry.imported_count += 1;
                }
                entry.total_individuals += m.count.max(1) as u64;
                if let Some(d) = m.date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    if entry.latest_date.as_deref().is_none_or(|cur| d > cur) {
                        entry.latest_date = Some(d.to_string());
                    }
                }
            }
            if let Some(loc) = m
                .location_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *locality_freq.entry(loc.to_string()).or_insert(0) += 1;
            }
            let resolved_prov = m
                .province
                .as_deref()
                .and_then(province_by_name_or_code)
                .map(|p| p.name.to_string())
                .or_else(|| {
                    m.province
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| offline_province_for_coord(m.lat, m.lon).map(|p| p.name.to_string()));
            if let Some(prov) = resolved_prov {
                *province_freq.entry(prov).or_insert(0) += 1;
            }
        }

        photo_refs.sort();
        let mut species: Vec<ClusterSpeciesSummary> = species_map.into_values().collect();
        species.sort_by(|a, b| {
            (b.photo_count + b.imported_count)
                .cmp(&(a.photo_count + a.imported_count))
                .then_with(|| a.species_name.cmp(&b.species_name))
        });

        let province = province_freq
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(k, _)| k);
        let top_locality = locality_freq
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .map(|(k, _)| k);
        let label = top_locality
            .or_else(|| province.clone())
            .unwrap_or_else(|| format!("{avg_lat:.2}°, {avg_lon:.2}°"));

        let photo_count = photo_refs.len();
        let species_count = species.len();
        let weight = (species_count.max(1) * 2 + photo_count + imported_count) as f32;
        let pin_radius = (8.5 + weight.ln_1p() * 3.2).clamp(9.0, 22.0);
        // 仅用地理坐标质心生成稳定 ID，不混入随平移/缩放变化的屏幕网格号
        let id = format!("{avg_lat:.3},{avg_lon:.3}");

        clusters.push(MapCluster {
            id,
            lat: avg_lat,
            lon: avg_lon,
            screen_x,
            screen_y,
            photo_count,
            imported_count,
            species_count,
            species,
            photo_refs,
            province,
            label,
            pin_radius,
            has_photos: photo_count > 0,
            has_imported: imported_count > 0,
        });
    }

    // 重要点位排在后面（绘制时居上层）
    clusters.sort_by(|a, b| {
        (a.species_count, a.photo_count + a.imported_count)
            .cmp(&(b.species_count, b.photo_count + b.imported_count))
            .then_with(|| a.id.cmp(&b.id))
    });
    clusters
}

/// 省级观鸟足迹汇总统计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvinceFootprintStat {
    pub code: String,
    pub name: String,
    pub short_name: String,
    pub species_count: usize,
    pub photo_count: usize,
    pub imported_count: usize,
    pub hotspot_count: usize,
}

/// 按省级行政区聚合足迹统计（优先物种数降序，其次照片数降序）。
pub fn summarize_by_province(points: &[MapSightingPoint]) -> Vec<ProvinceFootprintStat> {
    struct Acc {
        code: String,
        name: String,
        short_name: String,
        species: HashSet<String>,
        photos: HashSet<(String, String)>,
        imported_count: usize,
        hotspots: HashSet<String>,
    }

    let mut map: HashMap<String, Acc> = HashMap::new();
    for pt in points {
        let resolved = pt
            .province
            .as_deref()
            .and_then(province_by_name_or_code)
            .or_else(|| offline_province_for_coord(pt.lat, pt.lon));
        let (key, code, name, short_name) = if let Some(p) = resolved {
            (
                p.code.to_string(),
                p.code.to_string(),
                p.name.to_string(),
                p.short_name.to_string(),
            )
        } else if let Some(raw_p) = pt
            .province
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            (
                raw_p.to_string(),
                raw_p.to_string(),
                raw_p.to_string(),
                raw_p.to_string(),
            )
        } else {
            (
                "OTHER".to_string(),
                "OTHER".to_string(),
                "海外或其他地区".to_string(),
                "其他".to_string(),
            )
        };

        let acc = map.entry(key).or_insert_with(|| Acc {
            code,
            name,
            short_name,
            species: HashSet::new(),
            photos: HashSet::new(),
            imported_count: 0,
            hotspots: HashSet::new(),
        });
        let sp = pt.species_name.trim();
        if !sp.is_empty() {
            acc.species.insert(sp.to_string());
        }
        if let Some(ref pref) = pt.photo_ref {
            acc.photos.insert(pref.clone());
        }
        if pt.source.is_imported() {
            acc.imported_count += 1;
        }
        acc.hotspots.insert(format!("{:.2},{:.2}", pt.lat, pt.lon));
    }

    let mut out: Vec<ProvinceFootprintStat> = map
        .into_values()
        .map(|a| ProvinceFootprintStat {
            code: a.code,
            name: a.name,
            short_name: a.short_name,
            species_count: a.species.len(),
            photo_count: a.photos.len(),
            imported_count: a.imported_count,
            hotspot_count: a.hotspots.len(),
        })
        .collect();
    out.sort_by(|a, b| {
        let a_other = a.code == "OTHER";
        let b_other = b.code == "OTHER";
        a_other
            .cmp(&b_other)
            .then_with(|| b.species_count.cmp(&a.species_count))
            .then_with(|| {
                (b.photo_count + b.imported_count).cmp(&(a.photo_count + a.imported_count))
            })
            .then_with(|| a.code.cmp(&b.code))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_nominatim_chinese_place() {
        let sample = r#"{
            "name": "紫金山",
            "address": {
                "country": "中国",
                "country_code": "cn",
                "state": "江苏省",
                "city": "南京市",
                "county": "玄武区"
            }
        }"#;
        let place = parse_nominatim_json(sample).expect("应解析成功");
        assert_eq!(place.country_code.as_deref(), Some("CN"));
        assert_eq!(place.province.as_deref(), Some("江苏省"));
        assert_eq!(place.city.as_deref(), Some("南京市"));
        assert_eq!(place.district.as_deref(), Some("玄武区"));
        assert_eq!(place.locality.as_deref(), Some("紫金山"));
        assert_eq!(place.display_name, "江苏省 南京市 玄武区 紫金山");
        assert_eq!(ebird_state_code("江苏省"), Some("CN-32"));
    }

    #[test]
    fn test_parse_bigdatacloud_deduplicates_municipality() {
        let sample = r#"{
            "countryName": "中国",
            "countryCode": "CN",
            "principalSubdivision": "北京市",
            "city": "北京市",
            "locality": "野鸭湖"
        }"#;
        let place = parse_bigdatacloud_json(sample).expect("应解析成功");
        assert_eq!(place.display_name, "北京市 野鸭湖");
        assert_eq!(ebird_state_code("北京市"), Some("CN-11"));
    }

    #[test]
    fn test_cache_key_rounds_to_three_decimals() {
        assert_eq!(cache_key(32.06041, 118.79012), "32.060,118.790");
    }

    #[test]
    fn test_fuzz_coord_city_level_rounds_and_clamps() {
        let (lat, lon) = fuzz_coord_city_level(32.06041, 118.749);
        assert!((lat - 32.1).abs() < 1e-9);
        assert!((lon - 118.7).abs() < 1e-9);

        let (lat_clamp, lon_clamp) = fuzz_coord_city_level(95.6, -195.2);
        assert_eq!((lat_clamp, lon_clamp), (90.0, -180.0));

        let (z_lat, z_lon) = fuzz_coord_city_level(-0.02, -0.04);
        assert_eq!((z_lat, z_lon), (0.0, 0.0));
        assert!(!z_lat.is_sign_negative() && !z_lon.is_sign_negative());

        let (nan_lat, inf_lon) = fuzz_coord_city_level(f64::NAN, f64::INFINITY);
        assert_eq!((nan_lat, inf_lon), (0.0, 180.0));
    }

    #[test]
    fn test_offline_province_lookup_by_coord_and_code() {
        // 直辖市嵌入省内应优先命中直辖市
        assert_eq!(
            offline_province_for_coord(40.18, 116.40).map(|p| p.short_name),
            Some("北京")
        );
        assert_eq!(
            offline_province_for_coord(31.23, 121.47).map(|p| p.short_name),
            Some("上海")
        );
        assert_eq!(
            offline_province_for_coord(32.06, 118.79).map(|p| p.short_name),
            Some("江苏")
        );
        assert_eq!(
            offline_province_for_coord(25.04, 102.71).map(|p| p.short_name),
            Some("云南")
        );
        assert_eq!(
            offline_province_for_coord(29.65, 91.11).map(|p| p.short_name),
            Some("西藏")
        );
        assert_eq!(
            offline_province_for_coord(22.49, 114.04).map(|p| p.short_name),
            Some("香港")
        );
        // 海外坐标返回 None
        assert!(offline_province_for_coord(51.50, -0.12).is_none());

        // 代码 / 中文 / 英文 / 国标 6 位码反查
        assert_eq!(
            province_by_name_or_code("CN-32").map(|p| p.name),
            Some("江苏省")
        );
        assert_eq!(
            province_by_name_or_code("320100").map(|p| p.short_name),
            Some("江苏")
        );
        assert_eq!(
            province_by_name_or_code("Inner Mongolia").map(|p| p.code),
            Some("CN-15")
        );
        assert_eq!(
            province_by_name_or_code("Tibet").map(|p| p.code),
            Some("CN-54")
        );
        assert_eq!(
            province_by_name_or_code("HK").map(|p| p.short_name),
            Some("香港")
        );
        assert_eq!(CHINA_PROVINCES.len(), 34);
    }

    #[test]
    fn test_map_projection_roundtrip_and_zoom_anchor() {
        for proj in [MapProjection::WebMercator, MapProjection::Equirectangular] {
            let mut vp = MapViewport {
                projection: proj,
                ..MapViewport::china_default(960.0, 640.0)
            };
            let (lat, lon) = (32.0604, 118.7901);
            let (sx, sy) = vp.project(lat, lon);
            let (lat2, lon2) = vp.unproject(sx, sy);
            assert!(
                (lat - lat2).abs() < 1e-4,
                "proj={proj:?} lat mismatch {lat} vs {lat2}"
            );
            assert!(
                (lon - lon2).abs() < 1e-4,
                "proj={proj:?} lon mismatch {lon} vs {lon2}"
            );

            // 以光标处缩放后，该地理点仍应留在光标附近
            let cursor = (sx, sy);
            vp.zoom_at(2.0, cursor.0, cursor.1);
            let (sx_after, sy_after) = vp.project(lat, lon);
            assert!((sx_after - cursor.0).abs() < 1.5);
            assert!((sy_after - cursor.1).abs() < 1.5);
        }
    }

    #[test]
    fn test_map_clustering_merges_and_splits_by_zoom() {
        let pts = vec![
            MapSightingPoint {
                lat: 32.060,
                lon: 118.790,
                source: FootprintSource::Photo,
                species_name: "普通翠鸟".into(),
                latin_name: "Alcedo atthis".into(),
                date: Some("2026-05-01".into()),
                province: Some("江苏省".into()),
                location_name: Some("紫金山".into()),
                photo_ref: Some(("/photos/nj".into(), "a.jpg".into())),
                count: 1,
            },
            MapSightingPoint {
                lat: 32.075,
                lon: 118.810,
                source: FootprintSource::Photo,
                species_name: "白鹭".into(),
                latin_name: "Egretta garzetta".into(),
                date: Some("2026-05-02".into()),
                province: Some("江苏省".into()),
                location_name: Some("紫金山".into()),
                photo_ref: Some(("/photos/nj".into(), "b.jpg".into())),
                count: 1,
            },
            MapSightingPoint {
                lat: 40.420,
                lon: 115.840,
                source: FootprintSource::Ebird,
                species_name: "苍鹭".into(),
                latin_name: "Ardea cinerea".into(),
                date: Some("2025-10-12".into()),
                province: Some("CN-11".into()),
                location_name: Some("野鸭湖".into()),
                photo_ref: None,
                count: 3,
            },
        ];

        // 全国视角下，南京相近两点合并为 1 个图钉，与北京分开 → 共 2 个聚类
        let vp_china = MapViewport::china_default(800.0, 600.0);
        let clusters = cluster_map_points(&pts, &vp_china, 36.0);
        assert_eq!(clusters.len(), 2);
        let nj = clusters
            .iter()
            .find(|c| c.label == "紫金山")
            .expect("应包含紫金山聚类");
        assert_eq!(nj.species_count, 2);
        assert_eq!(nj.photo_count, 2);
        assert_eq!(nj.photo_refs.len(), 2);
        assert!(nj.has_photos && !nj.has_imported);

        // 放大到南京局部高倍缩放，两点自动拆分成 2 个图钉
        let vp_zoomed = MapViewport {
            center_lat: 32.067,
            center_lon: 118.800,
            zoom: 500.0,
            width: 800.0,
            height: 600.0,
            projection: MapProjection::WebMercator,
        };
        let split = cluster_map_points(&pts[..2], &vp_zoomed, 36.0);
        assert_eq!(split.len(), 2);

        // 省级汇总正确统计江苏与北京
        let summary = summarize_by_province(&pts);
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0].short_name, "江苏");
        assert_eq!(summary[0].species_count, 2);
        assert_eq!(summary[0].photo_count, 2);
        assert_eq!(summary[1].short_name, "北京");
        assert_eq!(summary[1].imported_count, 1);
    }

    #[test]
    fn test_parse_geojson_provinces_polygon_and_multipolygon() {
        let sample = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": { "name": "江苏省", "adcode": "320000" },
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[118.0, 32.0], [120.0, 32.0], [119.0, 34.0], [118.0, 32.0]]]
                    }
                },
                {
                    "type": "Feature",
                    "properties": { "adcode": 110000 },
                    "geometry": {
                        "type": "MultiPolygon",
                        "coordinates": [[[[116.0, 39.5], [117.0, 39.5], [116.5, 40.5], [116.0, 39.5]]]]
                    }
                }
            ]
        }"#;
        let loaded = parse_geojson_provinces(sample).expect("GeoJSON 解析成功");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].code, "CN-32");
        assert_eq!(loaded[0].rings[0].len(), 4);
        assert_eq!(loaded[1].code, "CN-11");
    }

    struct PluginLayerTestGuard {
        _lock: parking_lot::MutexGuard<'static, ()>,
    }

    impl Drop for PluginLayerTestGuard {
        fn drop(&mut self) {
            clear_plugin_region_layers();
        }
    }

    fn lock_plugin_layers() -> PluginLayerTestGuard {
        static LOCK: Mutex<()> = Mutex::new(());
        PluginLayerTestGuard { _lock: LOCK.lock() }
    }

    fn square_layer(
        code: &str,
        name: &str,
        min_lat: f64,
        max_lat: f64,
        min_lon: f64,
        max_lon: f64,
    ) -> LoadedProvincePolygon {
        LoadedProvincePolygon {
            code: code.to_string(),
            name: name.to_string(),
            short_name: name.to_string(),
            centroid: ((min_lat + max_lat) * 0.5, (min_lon + max_lon) * 0.5),
            rings: vec![vec![
                (min_lat, min_lon),
                (min_lat, max_lon),
                (max_lat, max_lon),
                (max_lat, min_lon),
            ]],
        }
    }

    #[test]
    fn test_plugin_region_layers_override_and_clear_restore_builtin() {
        let _guard = lock_plugin_layers();
        clear_plugin_region_layers();
        assert!(!has_plugin_region_layers());
        let baseline = offline_province_for_coord(25.0, 100.0)
            .expect("内置数据应能判定测试坐标")
            .short_name;

        // 插件层故意把该坐标标为广东，应优先于内置结果
        let plugin = vec![square_layer("CN-44", "广东省", 24.5, 25.5, 99.5, 100.5)];
        set_plugin_region_layers(plugin.clone());
        assert!(has_plugin_region_layers());
        assert_eq!(
            offline_province_for_coord(25.0, 100.0).map(|p| p.short_name),
            Some("广东")
        );
        assert_eq!(
            offline_province_for_coord(25.0, 100.0).map(|p| p.code),
            Some("CN-44")
        );

        clear_plugin_region_layers();
        assert!(!has_plugin_region_layers());
        assert_eq!(
            offline_province_for_coord(25.0, 100.0).map(|p| p.short_name),
            Some(baseline)
        );

        // 纯函数：adcode 与中文名也能匹配回静态省项
        assert_eq!(
            resolve_loaded_province(
                39.9,
                116.4,
                &[square_layer("110000", "", 39.5, 40.5, 116.0, 117.0)]
            )
            .map(|p| p.code),
            Some("CN-11")
        );
        let by_name = vec![square_layer("", "江苏省", 31.5, 32.5, 118.0, 119.5)];
        assert_eq!(
            resolve_loaded_province(32.06, 118.79, &by_name).map(|p| p.short_name),
            Some("江苏")
        );
    }

    #[test]
    fn test_plugin_region_layers_multi_ring_holes_and_invalid_inputs() {
        let _guard = lock_plugin_layers();
        clear_plugin_region_layers();
        let baseline = offline_province_for_coord(25.0, 100.0).map(|p| p.short_name);

        // 多环（MultiPolygon）：命中第二个外环即归属
        let mut multi = square_layer("CN-32", "江苏省", 20.0, 21.0, 80.0, 81.0);
        multi.rings.push(vec![
            (24.5, 99.5),
            (24.5, 100.5),
            (25.5, 100.5),
            (25.5, 99.5),
        ]);
        assert_eq!(
            resolve_loaded_province(25.0, 100.0, std::slice::from_ref(&multi))
                .map(|p| p.short_name),
            Some("江苏")
        );

        // 外环 + 洞环：洞内不命中，洞外命中
        let mut holed = square_layer("CN-33", "浙江省", 24.0, 26.0, 99.0, 101.0);
        holed.rings.push(vec![
            (24.7, 99.7),
            (24.7, 100.3),
            (25.3, 100.3),
            (25.3, 99.7),
        ]);
        assert!(resolve_loaded_province(25.0, 100.0, std::slice::from_ref(&holed)).is_none());
        assert_eq!(
            resolve_loaded_province(24.2, 99.2, std::slice::from_ref(&holed)).map(|p| p.short_name),
            Some("浙江")
        );

        // 空/非法 layer 不影响结果，并回退内置判定
        let empty = resolve_loaded_province(25.0, 100.0, &[]);
        assert!(empty.is_none());
        let mut empty_rings = square_layer("CN-44", "广东省", 24.5, 25.5, 99.5, 100.5);
        empty_rings.rings.clear();
        let mut bad_ring = square_layer("CN-44", "广东省", 24.5, 25.5, 99.5, 100.5);
        bad_ring.rings[0][0] = (f64::NAN, 100.0);
        let unknown = square_layer("999999", "不存在省", 24.5, 25.5, 99.5, 100.5);
        let invalid = vec![empty_rings, bad_ring, unknown.clone()];
        assert!(resolve_loaded_province(25.0, 100.0, &invalid).is_none());

        set_plugin_region_layers(invalid);
        assert_eq!(
            offline_province_for_coord(25.0, 100.0).map(|p| p.short_name),
            baseline
        );
        set_plugin_region_layers(vec![unknown]);
        assert_eq!(
            offline_province_for_coord(25.0, 100.0).map(|p| p.short_name),
            baseline
        );

        // 非法坐标被忽略
        assert!(resolve_loaded_province(f64::NAN, 100.0, &[multi]).is_none());
    }
}
