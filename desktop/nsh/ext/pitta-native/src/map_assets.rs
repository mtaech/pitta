//! 离线 DataV 矢量地图加载器：解析 `desktop/assets/maps/datav/` 下的 `index.json` 与 SVG，
//! 返回给前端 `<Canvas>` 使用的墨卡托参数、包围盒、区域与边界路径数据（含图四色着色与
//! 本地磁盘缓存的道路/地形 XYZ 瓦片下载器）。

use parking_lot::Mutex;
use serde_json::{Map, Value as JsonValue};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const DEFAULT_ADCODE: &str = "100000";
const ADJACENCY_CELL_PX: f64 = 2.0;
const FOUR_COLOR_BACKTRACK_BUDGET: usize = 50_000;
const TILE_MIN_BYTES: usize = 100;

#[derive(Clone, Debug)]
struct Mercator {
    scale: f64,
    tx: f64,
    ty: f64,
}

impl Mercator {
    fn project(&self, lng: f64, lat: f64) -> [f64; 2] {
        let mx = lng.to_radians();
        let lat_c = lat.clamp(-85.0, 85.0);
        let my = (std::f64::consts::FRAC_PI_4 + lat_c.to_radians() * 0.5).tan().ln();
        [mx * self.scale + self.tx, self.ty - my * self.scale]
    }

    fn to_json(&self) -> JsonValue {
        let mut m = Map::new();
        m.insert("scale".into(), JsonValue::from(self.scale));
        m.insert("tx".into(), JsonValue::from(self.tx));
        m.insert("ty".into(), JsonValue::from(self.ty));
        JsonValue::Object(m)
    }
}

#[derive(Clone, Debug)]
struct MapChild {
    center: Option<[f64; 2]>,
}

#[derive(Clone, Debug)]
struct MapEntry {
    adcode: String,
    name: String,
    level: String,
    parent: Option<String>,
    file: String,
    mercator: Mercator,
    bounds: JsonValue,
    center: Option<[f64; 2]>,
    children: HashMap<String, MapChild>,
}

#[derive(Debug)]
struct MapIndex {
    root: PathBuf,
    width: f64,
    height: f64,
    country: MapEntry,
    provinces: HashMap<String, MapEntry>,
    cities: HashMap<String, MapEntry>,
}

impl MapIndex {
    fn get(&self, adcode: &str) -> Option<&MapEntry> {
        if adcode == DEFAULT_ADCODE {
            Some(&self.country)
        } else {
            self.provinces.get(adcode).or_else(|| self.cities.get(adcode))
        }
    }

    fn has_map(&self, adcode: &str) -> bool {
        self.provinces.contains_key(adcode) || self.cities.contains_key(adcode)
    }

    fn ancestors_of(&self, adcode: &str) -> Vec<JsonValue> {
        let mut chain: Vec<&MapEntry> = Vec::new();
        let mut cur = Some(adcode);
        let mut guard = 0usize;
        while let Some(code) = cur {
            if guard >= 8 {
                break;
            }
            guard += 1;
            let Some(entry) = self.get(code) else {
                break;
            };
            chain.push(entry);
            if code == DEFAULT_ADCODE {
                break;
            }
            cur = entry.parent.as_deref();
        }
        chain.reverse();
        chain
            .into_iter()
            .map(|e| {
                let display_name = if e.adcode == DEFAULT_ADCODE {
                    "全国"
                } else {
                    e.name.as_str()
                };
                let mut o = Map::new();
                o.insert("adcode".into(), JsonValue::from(e.adcode.as_str()));
                o.insert("name".into(), JsonValue::from(display_name));
                o.insert("level".into(), JsonValue::from(e.level.as_str()));
                JsonValue::Object(o)
            })
            .collect()
    }
}

fn is_valid_adcode(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_test_mode() -> bool {
    if cfg!(test) {
        return true;
    }
    if std::env::var_os("PITTA_DISABLE_CONFIG_PERSIST")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .is_some_and(|name| name.contains("nsh-app-") && name.contains("-test"))
}

fn resolve_maps_root() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("PITTA_DATAV_MAPS_DIR") {
        if !env_dir.is_empty() {
            let p = PathBuf::from(env_dir);
            if p.join("index.json").is_file() {
                return Some(p);
            }
        }
    }
    let find_in_ancestors = |start: &Path| -> Option<PathBuf> {
        for anc in start.ancestors() {
            for rel in ["assets/maps/datav", "desktop/assets/maps/datav"] {
                let candidate = anc.join(rel);
                if candidate.join("index.json").is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && let Some(found) = find_in_ancestors(dir)
    {
        return Some(found);
    }
    if let Some(found) = find_in_ancestors(Path::new(env!("CARGO_MANIFEST_DIR"))) {
        return Some(found);
    }
    if let Ok(cwd) = std::env::current_dir()
        && let Some(found) = find_in_ancestors(&cwd)
    {
        return Some(found);
    }
    None
}

fn parse_center(v: Option<&JsonValue>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let lng = arr[0].as_f64()?;
    let lat = arr[1].as_f64()?;
    if lng.is_finite() && lat.is_finite() {
        Some([lng, lat])
    } else {
        None
    }
}

fn parse_entry(v: &JsonValue, fallback_adcode: &str) -> Option<MapEntry> {
    let obj = v.as_object()?;
    let adcode = obj
        .get("adcode")
        .and_then(JsonValue::as_str)
        .unwrap_or(fallback_adcode)
        .to_owned();
    let name = obj
        .get("name")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_owned();
    let level = obj
        .get("level")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_owned();
    let parent = obj
        .get("parent")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);
    let file = obj.get("file").and_then(JsonValue::as_str)?.to_owned();

    let mobj = obj.get("mercator")?.as_object()?;
    let scale = mobj.get("scale")?.as_f64()?;
    let tx = mobj.get("tx")?.as_f64()?;
    let ty = mobj.get("ty")?.as_f64()?;
    if !(scale.is_finite() && tx.is_finite() && ty.is_finite()) {
        return None;
    }

    let bounds = obj.get("bounds").cloned().unwrap_or(JsonValue::Null);
    let center = parse_center(obj.get("center"));

    let mut children = HashMap::new();
    if let Some(arr) = obj.get("children").and_then(JsonValue::as_array) {
        for ch in arr {
            if let Some(co) = ch.as_object() {
                if let Some(cad) = co.get("adcode").and_then(JsonValue::as_str) {
                    children.insert(
                        cad.to_owned(),
                        MapChild {
                            center: parse_center(co.get("center")),
                        },
                    );
                }
            }
        }
    }

    Some(MapEntry {
        adcode,
        name,
        level,
        parent,
        file,
        mercator: Mercator { scale, tx, ty },
        bounds,
        center,
        children,
    })
}

fn load_index() -> Result<MapIndex, String> {
    let root = resolve_maps_root().ok_or_else(|| "未找到离线 DataV 地图目录".to_owned())?;
    let index_path = root.join("index.json");
    let raw = std::fs::read_to_string(&index_path)
        .map_err(|e| format!("读取地图索引失败: {e}"))?;
    let json: JsonValue = serde_json::from_str(&raw)
        .map_err(|e| format!("解析地图索引失败: {e}"))?;

    let width = json.get("width").and_then(JsonValue::as_f64).unwrap_or(800.0);
    let height = json.get("height").and_then(JsonValue::as_f64).unwrap_or(600.0);

    let country = json
        .get("country")
        .and_then(|v| parse_entry(v, DEFAULT_ADCODE))
        .ok_or_else(|| "地图索引缺少全国节点".to_owned())?;

    let mut provinces = HashMap::new();
    if let Some(pmap) = json.get("provinces").and_then(JsonValue::as_object) {
        for (k, v) in pmap {
            if let Some(entry) = parse_entry(v, k) {
                provinces.insert(k.clone(), entry);
            }
        }
    }

    let mut cities = HashMap::new();
    if let Some(cmap) = json.get("cities").and_then(JsonValue::as_object) {
        for (k, v) in cmap {
            if let Some(entry) = parse_entry(v, k) {
                cities.insert(k.clone(), entry);
            }
        }
    }

    Ok(MapIndex {
        root,
        width,
        height,
        country,
        provinces,
        cities,
    })
}

fn map_index() -> &'static Result<MapIndex, String> {
    static INDEX: OnceLock<Result<MapIndex, String>> = OnceLock::new();
    INDEX.get_or_init(load_index)
}

fn region_cache() -> &'static Mutex<HashMap<String, JsonValue>> {
    static CACHE: OnceLock<Mutex<HashMap<String, JsonValue>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            match ent {
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let nbytes = name.as_bytes();
    let mut i = 0usize;
    while i + nbytes.len() + 2 <= bytes.len() {
        if bytes[i].is_ascii_whitespace() && tag[i + 1..].starts_with(name) {
            let after_name = i + 1 + nbytes.len();
            if after_name < bytes.len() && bytes[after_name] == b'=' {
                let quote_idx = after_name + 1;
                if quote_idx < bytes.len()
                    && (bytes[quote_idx] == b'"' || bytes[quote_idx] == b'\'')
                {
                    let quote = bytes[quote_idx];
                    if let Some(rel_end) = bytes[quote_idx + 1..].iter().position(|&b| b == quote) {
                        let val = &tag[quote_idx + 1..quote_idx + 1 + rel_end];
                        return Some(unescape_xml(val));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_group_inner<'a>(svg: &'a str, group_id: &str) -> Option<&'a str> {
    let marker = format!(r#"id="{group_id}""#);
    let mut search_from = 0usize;
    while let Some(pos) = svg[search_from..].find("<g ") {
        let g_start = search_from + pos;
        let open_end = svg[g_start..].find('>')? + g_start;
        let open_tag = &svg[g_start..open_end];
        if open_tag.contains(&marker) {
            let inner_start = open_end + 1;
            let close_rel = svg[inner_start..].find("</g>")?;
            return Some(&svg[inner_start..inner_start + close_rel]);
        }
        search_from = open_end + 1;
    }
    None
}

fn compute_bbox_and_cells(d: &str) -> (Option<[f64; 4]>, Vec<(i32, i32)>) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut count = 0usize;
    let mut prev: Option<f64> = None;
    let mut cells: HashSet<(i32, i32)> = HashSet::new();

    let bytes = d.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() || b == b'-' || b == b'+' || b == b'.' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_digit() || c == b'.' || c == b'e' || c == b'E' {
                    i += 1;
                } else if (c == b'-' || c == b'+') && matches!(bytes[i - 1], b'e' | b'E') {
                    i += 1;
                } else {
                    break;
                }
            }
            if let Ok(val) = d[start..i].parse::<f64>() {
                if val.is_finite() {
                    if let Some(x) = prev.take() {
                        if x < min_x {
                            min_x = x;
                        }
                        if x > max_x {
                            max_x = x;
                        }
                        if val < min_y {
                            min_y = val;
                        }
                        if val > max_y {
                            max_y = val;
                        }
                        let gx = (x / ADJACENCY_CELL_PX).round() as i32;
                        let gy = (val / ADJACENCY_CELL_PX).round() as i32;
                        cells.insert((gx, gy));
                        count += 1;
                    } else {
                        prev = Some(val);
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    let bbox = if count > 0 {
        Some([
            (min_x * 100.0).round() / 100.0,
            (min_y * 100.0).round() / 100.0,
            (max_x * 100.0).round() / 100.0,
            (max_y * 100.0).round() / 100.0,
        ])
    } else {
        None
    };
    (bbox, cells.into_iter().collect())
}

fn bboxes_touch(a: [f64; 4], b: [f64; 4], tol: f64) -> bool {
    a[0] <= b[2] + tol && a[2] + tol >= b[0] && a[1] <= b[3] + tol && a[3] + tol >= b[1]
}

fn build_adjacency(bboxes: &[[f64; 4]], cell_lists: &[Vec<(i32, i32)>]) -> Vec<Vec<usize>> {
    let n = bboxes.len();
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (idx, cells) in cell_lists.iter().enumerate() {
        for &cell in cells {
            grid.entry(cell).or_default().push(idx);
        }
    }

    let mut sets: Vec<HashSet<usize>> = vec![HashSet::new(); n];
    for (idx, cells) in cell_lists.iter().enumerate() {
        for &(cx, cy) in cells {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(bucket) = grid.get(&(cx + dx, cy + dy)) {
                        for &other in bucket {
                            if other > idx && bboxes_touch(bboxes[idx], bboxes[other], ADJACENCY_CELL_PX) {
                                sets[idx].insert(other);
                                sets[other].insert(idx);
                            }
                        }
                    }
                }
            }
        }
    }

    sets.into_iter()
        .map(|s| {
            let mut v: Vec<usize> = s.into_iter().collect();
            v.sort_unstable();
            v
        })
        .collect()
}

/// DSATUR + 回溯图四色着色（超预算时回退贪心最小可用色）。
fn assign_four_colors(n: usize, adj: &[Vec<usize>]) -> Vec<u8> {
    if n == 0 {
        return Vec::new();
    }
    let mut colors: Vec<i8> = vec![-1; n];
    let mut steps = 0usize;

    fn pick_next(colors: &[i8], adj: &[Vec<usize>]) -> Option<(usize, u8)> {
        let mut best: Option<(usize, usize, usize, u8)> = None;
        for u in 0..colors.len() {
            if colors[u] != -1 {
                continue;
            }
            let mut mask = 0u8;
            for &v in &adj[u] {
                if colors[v] >= 0 && colors[v] < 4 {
                    mask |= 1u8 << (colors[v] as u8);
                }
            }
            let sat = mask.count_ones() as usize;
            let deg = adj[u].len();
            match best {
                None => best = Some((u, sat, deg, mask)),
                Some((_, bsat, bdeg, _)) if sat > bsat || (sat == bsat && deg > bdeg) => {
                    best = Some((u, sat, deg, mask));
                }
                _ => {}
            }
        }
        best.map(|(u, _, _, mask)| (u, mask))
    }

    fn backtrack(colors: &mut [i8], adj: &[Vec<usize>], steps: &mut usize) -> bool {
        let Some((u, used_mask)) = pick_next(colors, adj) else {
            return true;
        };
        *steps += 1;
        if *steps > FOUR_COLOR_BACKTRACK_BUDGET {
            return false;
        }
        for c in 0u8..4 {
            if (used_mask & (1u8 << c)) != 0 {
                continue;
            }
            colors[u] = c as i8;
            if backtrack(colors, adj, steps) {
                return true;
            }
            colors[u] = -1;
            if *steps > FOUR_COLOR_BACKTRACK_BUDGET {
                return false;
            }
        }
        false
    }

    if !backtrack(&mut colors, adj, &mut steps) {
        // 预算耗尽或存在非平面异常子图时，按 DSATUR 顺序贪心赋色（优先 0..4，避免越界）。
        colors.fill(-1);
        while let Some((u, mask)) = pick_next(&colors, adj) {
            let chosen = (0u8..4)
                .find(|&c| (mask & (1u8 << c)) == 0)
                .unwrap_or_else(|| {
                    let mut counts = [0usize; 4];
                    for &v in &adj[u] {
                        if colors[v] >= 0 && colors[v] < 4 {
                            counts[colors[v] as usize] += 1;
                        }
                    }
                    counts
                        .iter()
                        .enumerate()
                        .min_by_key(|&(_, cnt)| cnt)
                        .map(|(c, _)| c as u8)
                        .unwrap_or(0)
                });
            colors[u] = chosen as i8;
        }
    }

    colors
        .into_iter()
        .map(|c| if c >= 0 { (c as u8) & 3 } else { 0 })
        .collect()
}

fn for_each_path_tag<F: FnMut(&str)>(group_inner: &str, mut f: F) {
    let mut rest = group_inner;
    while let Some(pos) = rest.find("<path") {
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            break;
        };
        f(&after[..end]);
        rest = &after[end + 1..];
    }
}

fn error_json(msg: impl Into<String>) -> JsonValue {
    let mut o = Map::new();
    o.insert("ok".into(), JsonValue::Bool(false));
    o.insert("error".into(), JsonValue::from(msg.into()));
    JsonValue::Object(o)
}

fn build_region_json(index: &MapIndex, entry: &MapEntry) -> Result<JsonValue, String> {
    let svg_path = index.root.join(&entry.file);
    let svg = std::fs::read_to_string(&svg_path)
        .map_err(|e| format!("读取地图 SVG 失败 ({}): {e}", entry.file))?;

    struct RawRegion {
        adcode: String,
        name: String,
        level: String,
        has_map: bool,
        geo_center: Option<[f64; 2]>,
        label_pos: [f64; 2],
        bbox: [f64; 4],
        d: String,
    }

    let mut raw_regions: Vec<RawRegion> = Vec::new();
    let mut bboxes: Vec<[f64; 4]> = Vec::new();
    let mut cell_lists: Vec<Vec<(i32, i32)>> = Vec::new();

    if let Some(group) = extract_group_inner(&svg, "regions") {
        for_each_path_tag(group, |tag| {
            let Some(d) = extract_attr(tag, "d").filter(|s| !s.trim().is_empty()) else {
                return;
            };
            let r_adcode = extract_attr(tag, "data-adcode").unwrap_or_default();
            let r_name = extract_attr(tag, "data-name").unwrap_or_default();
            let r_level = extract_attr(tag, "data-level").unwrap_or_default();
            let (bbox_opt, cells) = compute_bbox_and_cells(&d);
            let bbox = bbox_opt.unwrap_or([0.0, 0.0, 0.0, 0.0]);
            let geo_center = entry
                .children
                .get(&r_adcode)
                .and_then(|c| c.center)
                .or_else(|| (r_adcode == entry.adcode).then_some(entry.center).flatten());
            let label_pos = match geo_center {
                Some([lng, lat]) => {
                    let [sx, sy] = entry.mercator.project(lng, lat);
                    [(sx * 100.0).round() / 100.0, (sy * 100.0).round() / 100.0]
                }
                None => [
                    ((bbox[0] + bbox[2]) * 50.0).round() / 100.0,
                    ((bbox[1] + bbox[3]) * 50.0).round() / 100.0,
                ],
            };
            let has_map = r_adcode != entry.adcode && index.has_map(&r_adcode);

            bboxes.push(bbox);
            cell_lists.push(cells);
            raw_regions.push(RawRegion {
                adcode: r_adcode,
                name: r_name,
                level: r_level,
                has_map,
                geo_center,
                label_pos,
                bbox,
                d,
            });
        });
    }

    let adj = build_adjacency(&bboxes, &cell_lists);
    let colors = assign_four_colors(raw_regions.len(), &adj);

    let regions: Vec<JsonValue> = raw_regions
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let mut obj = Map::new();
            obj.insert("adcode".into(), JsonValue::from(r.adcode));
            obj.insert("name".into(), JsonValue::from(r.name));
            obj.insert("level".into(), JsonValue::from(r.level));
            obj.insert("hasMap".into(), JsonValue::Bool(r.has_map));
            obj.insert("colorIndex".into(), JsonValue::from(colors[i]));
            obj.insert(
                "center".into(),
                match r.geo_center {
                    Some([lng, lat]) => JsonValue::Array(vec![JsonValue::from(lng), JsonValue::from(lat)]),
                    None => JsonValue::Null,
                },
            );
            obj.insert(
                "labelPos".into(),
                JsonValue::Array(vec![JsonValue::from(r.label_pos[0]), JsonValue::from(r.label_pos[1])]),
            );
            obj.insert(
                "bbox".into(),
                JsonValue::Array(r.bbox.into_iter().map(JsonValue::from).collect()),
            );
            obj.insert("d".into(), JsonValue::from(r.d));
            JsonValue::Object(obj)
        })
        .collect();

    let mut borders: Vec<JsonValue> = Vec::new();
    if let Some(group) = extract_group_inner(&svg, "borders") {
        for_each_path_tag(group, |tag| {
            let Some(d) = extract_attr(tag, "d").filter(|s| !s.trim().is_empty()) else {
                return;
            };
            let b_adcode = extract_attr(tag, "data-adcode").unwrap_or_default();
            let mut obj = Map::new();
            obj.insert("adcode".into(), JsonValue::from(b_adcode));
            obj.insert("d".into(), JsonValue::from(d));
            borders.push(JsonValue::Object(obj));
        });
    }

    let mut out = Map::new();
    out.insert("ok".into(), JsonValue::Bool(true));
    out.insert("adcode".into(), JsonValue::from(entry.adcode.as_str()));
    out.insert("name".into(), JsonValue::from(entry.name.as_str()));
    out.insert("level".into(), JsonValue::from(entry.level.as_str()));
    out.insert(
        "parent".into(),
        match entry.parent.as_deref() {
            Some(p) => JsonValue::from(p),
            None => JsonValue::Null,
        },
    );
    out.insert("ancestors".into(), JsonValue::Array(index.ancestors_of(&entry.adcode)));
    out.insert("width".into(), JsonValue::from(index.width));
    out.insert("height".into(), JsonValue::from(index.height));
    out.insert("mercator".into(), entry.mercator.to_json());
    out.insert("bounds".into(), entry.bounds.clone());
    out.insert(
        "center".into(),
        match entry.center {
            Some([lng, lat]) => JsonValue::Array(vec![JsonValue::from(lng), JsonValue::from(lat)]),
            None => JsonValue::Null,
        },
    );
    out.insert("regions".into(), JsonValue::Array(regions));
    out.insert("borders".into(), JsonValue::Array(borders));
    Ok(JsonValue::Object(out))
}

/// 按行政区划代码读取离线 DataV 矢量地图几何与墨卡托投影参数（空串默认 `100000` 全国）。
pub fn map_region_json(adcode: &str) -> JsonValue {
    let trimmed = adcode.trim();
    let code = if trimmed.is_empty() {
        DEFAULT_ADCODE
    } else {
        trimmed
    };
    if !is_valid_adcode(code) {
        return error_json("无效行政区划代码");
    }

    {
        let cache = region_cache().lock();
        if let Some(cached) = cache.get(code) {
            return cached.clone();
        }
    }

    let index = match map_index() {
        Ok(idx) => idx,
        Err(err) => return error_json(err.clone()),
    };
    let Some(entry) = index.get(code) else {
        return error_json("未找到行政区地图");
    };

    match build_region_json(index, entry) {
        Ok(val) => {
            region_cache().lock().insert(code.to_owned(), val.clone());
            val
        }
        Err(err) => error_json(err),
    }
}

struct TileSpec {
    ext: &'static str,
    min_z: i32,
    max_z: i32,
    url: String,
}

fn build_tile_spec(layer: &str, z: i32, x: i32, y: i32) -> Result<TileSpec, String> {
    let (ext, min_z, max_z, url) = match layer {
        "road" => (
            "png",
            3,
            16,
            format!(
                "https://webrd01.is.autonavi.com/appmaptile?lang=zh_cn&size=1&scale=2&style=8&x={x}&y={y}&z={z}"
            ),
        ),
        "terrain" => (
            "jpg",
            3,
            14,
            format!(
                "https://server.arcgisonline.com/ArcGIS/rest/services/World_Topo_Map/MapServer/tile/{z}/{y}/{x}"
            ),
        ),
        _ => return Err("不支持的底图图层".to_owned()),
    };
    if z < min_z || z > max_z {
        return Err("瓦片缩放级别超出范围".to_owned());
    }
    let limit = 1i64 << (z as u32);
    if (x as i64) < 0 || (x as i64) >= limit || (y as i64) < 0 || (y as i64) >= limit {
        return Err("瓦片坐标超出范围".to_owned());
    }
    Ok(TileSpec {
        ext,
        min_z,
        max_z,
        url,
    })
}

fn tile_cache_root() -> PathBuf {
    if let Some(env_dir) = std::env::var_os("PITTA_MAP_TILE_CACHE_DIR") {
        if !env_dir.is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    if is_test_mode() {
        return std::env::temp_dir().join("pitta-map-tiles");
    }
    photo_config::config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("pitta-map-tiles"))
        .join("map-tiles")
}

fn normalize_path_str(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").unwrap_or(&s).to_owned()
}

fn tile_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .into()
}

fn tile_inflight() -> &'static Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>> {
    static INFLIGHT: OnceLock<Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 阻塞拉取并缓存一张 XYZ 地图瓦片（`road` / `terrain`），返回 `{ ok, path }`。
pub fn map_tile_blocking(layer: &str, z: i32, x: i32, y: i32) -> JsonValue {
    let spec = match build_tile_spec(layer, z, x, y) {
        Ok(s) => s,
        Err(msg) => return error_json(msg),
    };
    let _ = (spec.min_z, spec.max_z);

    let key = format!("{layer}/{z}/{x}/{y}");
    let cache_path = tile_cache_root()
        .join(layer)
        .join(z.to_string())
        .join(x.to_string())
        .join(format!("{y}.{}", spec.ext));

    if cache_path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() >= TILE_MIN_BYTES as u64)
    {
        let mut o = Map::new();
        o.insert("ok".into(), JsonValue::Bool(true));
        o.insert("path".into(), JsonValue::from(normalize_path_str(&cache_path)));
        o.insert("cached".into(), JsonValue::Bool(true));
        return JsonValue::Object(o);
    }

    if is_test_mode() {
        return error_json("test_offline");
    }

    // 同一瓦片并发去重，避免重复网络请求。
    let key_lock = {
        let mut map = tile_inflight().lock();
        std::sync::Arc::clone(
            map.entry(key.clone())
                .or_insert_with(|| std::sync::Arc::new(Mutex::new(()))),
        )
    };
    let _guard = key_lock.lock();

    if cache_path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() >= TILE_MIN_BYTES as u64)
    {
        let mut o = Map::new();
        o.insert("ok".into(), JsonValue::Bool(true));
        o.insert("path".into(), JsonValue::from(normalize_path_str(&cache_path)));
        o.insert("cached".into(), JsonValue::Bool(true));
        return JsonValue::Object(o);
    }

    let agent = tile_http_agent();
    let mut resp = match agent
        .get(&spec.url)
        .header("User-Agent", "Mozilla/5.0")
        .call()
    {
        Ok(r) => r,
        Err(e) => return error_json(format!("瓦片请求失败: {e}")),
    };
    let bytes = match resp.body_mut().read_to_vec() {
        Ok(b) if b.len() >= TILE_MIN_BYTES => b,
        Ok(_) => return error_json("瓦片响应过小"),
        Err(e) => return error_json(format!("读取瓦片失败: {e}")),
    };

    if let Some(parent) = cache_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return error_json(format!("创建瓦片缓存目录失败: {e}"));
        }
    }
    let tmp_path = cache_path.with_extension(format!("{}.{}.tmp", spec.ext, std::process::id()));
    if let Err(e) = std::fs::write(&tmp_path, &bytes) {
        return error_json(format!("写入瓦片缓存失败: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp_path, &cache_path) {
        let _ = std::fs::remove_file(&tmp_path);
        if !cache_path.is_file() {
            return error_json(format!("保存瓦片缓存失败: {e}"));
        }
    }

    let mut o = Map::new();
    o.insert("ok".into(), JsonValue::Bool(true));
    o.insert("path".into(), JsonValue::from(normalize_path_str(&cache_path)));
    o.insert("cached".into(), JsonValue::Bool(false));
    JsonValue::Object(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_map_region_country_has_34_provinces_and_border() {
        let res = map_region_json("100000");
        assert_eq!(res["ok"].as_bool(), Some(true), "unexpected response: {res}");
        let regions = res["regions"].as_array().expect("regions array");
        assert_eq!(regions.len(), 34);
        let borders = res["borders"].as_array().expect("borders array");
        assert!(!borders.is_empty());
        assert!(borders.iter().any(|b| b["adcode"].as_str() == Some("100000_JD")));

        let js = regions
            .iter()
            .find(|r| r["adcode"].as_str() == Some("320000"))
            .expect("Jiangsu 320000");
        assert_eq!(js["hasMap"].as_bool(), Some(true));
        assert!(js["d"].as_str().unwrap_or("").starts_with('M'));
        let bbox = js["bbox"].as_array().expect("bbox");
        assert_eq!(bbox.len(), 4);
        assert!(bbox[2].as_f64().unwrap() > bbox[0].as_f64().unwrap());
        assert!(bbox[3].as_f64().unwrap() > bbox[1].as_f64().unwrap());
    }

    #[test]
    fn test_map_region_province_and_city_drilldown() {
        let js = map_region_json("320000");
        assert_eq!(js["ok"].as_bool(), Some(true));
        assert_eq!(js["ancestors"].as_array().unwrap().len(), 2);
        let js_regions = js["regions"].as_array().unwrap();
        assert_eq!(js_regions.len(), 13);
        let nj_in_js = js_regions
            .iter()
            .find(|r| r["adcode"].as_str() == Some("320100"))
            .expect("Nanjing in Jiangsu");
        assert_eq!(nj_in_js["hasMap"].as_bool(), Some(true));

        let nj = map_region_json("320100");
        assert_eq!(nj["ok"].as_bool(), Some(true));
        assert_eq!(nj["ancestors"].as_array().unwrap().len(), 3);
        let nj_regions = nj["regions"].as_array().unwrap();
        assert_eq!(nj_regions.len(), 11);
        assert!(nj_regions.iter().all(|r| r["hasMap"].as_bool() == Some(false)));

        let bj = map_region_json("110000");
        assert_eq!(bj["ok"].as_bool(), Some(true));
        assert_eq!(bj["regions"].as_array().unwrap().len(), 16);

        let tw = map_region_json("710000");
        assert_eq!(tw["ok"].as_bool(), Some(true));
        assert_eq!(tw["regions"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_map_region_rejects_invalid_adcode() {
        assert_eq!(map_region_json("../etc")["ok"].as_bool(), Some(false));
        assert_eq!(map_region_json("999999")["ok"].as_bool(), Some(false));
        assert_eq!(map_region_json("abc")["ok"].as_bool(), Some(false));
    }

    #[test]
    fn test_map_region_four_color_no_adjacent_collision() {
        for adcode in ["100000", "320000", "320100"] {
            let res = map_region_json(adcode);
            assert_eq!(res["ok"].as_bool(), Some(true));
            let regions = res["regions"].as_array().unwrap();
            let mut bboxes = Vec::new();
            let mut cells = Vec::new();
            let mut colors = Vec::new();
            let mut distinct = HashSet::new();
            for r in regions {
                let c = r["colorIndex"].as_u64().expect("colorIndex");
                assert!(c < 4, "colorIndex out of range in {adcode}: {c}");
                colors.push(c as u8);
                distinct.insert(c);
                let (bb, cl) = compute_bbox_and_cells(r["d"].as_str().unwrap());
                bboxes.push(bb.unwrap_or([0.0, 0.0, 0.0, 0.0]));
                cells.push(cl);
            }
            assert!(distinct.len() >= 3, "expected >=3 colors in {adcode}");
            let adj = build_adjacency(&bboxes, &cells);
            for (u, nbrs) in adj.iter().enumerate() {
                for &v in nbrs {
                    assert_ne!(
                        colors[u], colors[v],
                        "adjacent color collision in {adcode}: {u} and {v} both color {}",
                        colors[u]
                    );
                }
            }
        }
    }

    #[test]
    fn test_map_tile_validation_rejects_bad_inputs() {
        assert_eq!(map_tile_blocking("invalid", 5, 1, 1)["ok"].as_bool(), Some(false));
        assert_eq!(map_tile_blocking("road", 2, 0, 0)["ok"].as_bool(), Some(false));
        assert_eq!(map_tile_blocking("road", 17, 0, 0)["ok"].as_bool(), Some(false));
        assert_eq!(map_tile_blocking("terrain", 15, 0, 0)["ok"].as_bool(), Some(false));
        assert_eq!(map_tile_blocking("road", 3, -1, 0)["ok"].as_bool(), Some(false));
        assert_eq!(map_tile_blocking("road", 3, 8, 0)["ok"].as_bool(), Some(false));
        assert_eq!(map_tile_blocking("road", 3, 0, 8)["ok"].as_bool(), Some(false));
        // 测试模式离线不发起外网请求。
        assert_eq!(map_tile_blocking("road", 4, 13, 6)["ok"].as_bool(), Some(false));
    }
}
