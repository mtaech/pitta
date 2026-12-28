//! 无 GPS 照片批量补位与地理坐标校验纯逻辑。

use std::collections::HashSet;

use photo_domain::CaptureMeta;

/// 判断十进制经纬度是否在合法有限范围内（`lat ∈ [-90, 90]`，`lon ∈ [-180, 180]`）。
pub fn is_valid_gps_coord(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
}

/// 判断单张照片元数据是否具备合法有效的 GPS 经纬度。
pub fn has_valid_gps(meta: &CaptureMeta) -> bool {
    meta.gps_lat
        .zip(meta.gps_lon)
        .is_some_and(|(lat, lon)| is_valid_gps_coord(lat, lon))
}

/// 批量赋位置的作用范围（默认 `MissingGps`：仅补无有效 GPS 的照片）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GeoAssignScope {
    #[default]
    MissingGps,
    Selected,
    All,
}

impl GeoAssignScope {
    /// 解析前端传入的范围字符串（空串回退 `MissingGps`）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "missing_gps" | "missinggps" | "missing" | "no_gps" | "nogps" => {
                Some(Self::MissingGps)
            }
            "selected" => Some(Self::Selected),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MissingGps => "missing_gps",
            Self::Selected => "selected",
            Self::All => "all",
        }
    }
}

/// 按范围计算目标照片在 `items` 中的下标列表（升序且去重，越界下标自动忽略）。
pub fn geo_assign_targets(
    items: &[CaptureMeta],
    selected: &[usize],
    scope: GeoAssignScope,
) -> Vec<usize> {
    match scope {
        GeoAssignScope::Selected => {
            let mut seen = HashSet::with_capacity(selected.len());
            let mut out: Vec<usize> = selected
                .iter()
                .copied()
                .filter(|&idx| idx < items.len() && seen.insert(idx))
                .collect();
            out.sort_unstable();
            out
        }
        GeoAssignScope::MissingGps => (0..items.len())
            .filter(|&i| !has_valid_gps(&items[i]))
            .collect(),
        GeoAssignScope::All => (0..items.len()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta_with_gps(name: &str, lat: Option<f64>, lon: Option<f64>) -> CaptureMeta {
        CaptureMeta {
            base_name: name.to_string(),
            primary_path: format!("/photos/{name}.jpg"),
            gps_lat: lat,
            gps_lon: lon,
            ..CaptureMeta::default()
        }
    }

    #[test]
    fn test_is_valid_gps_coord_and_has_valid_gps() {
        assert!(is_valid_gps_coord(32.0603, 118.7969));
        assert!(is_valid_gps_coord(-90.0, 180.0));
        assert!(!is_valid_gps_coord(91.0, 118.0));
        assert!(!is_valid_gps_coord(32.0, -181.0));
        assert!(!is_valid_gps_coord(f64::NAN, 118.0));

        assert!(has_valid_gps(&meta_with_gps("a", Some(32.0), Some(118.0))));
        assert!(!has_valid_gps(&meta_with_gps("b", None, Some(118.0))));
        assert!(!has_valid_gps(&meta_with_gps("c", Some(95.0), Some(118.0))));
    }

    #[test]
    fn test_geo_assign_scope_parse_and_targets() {
        assert_eq!(GeoAssignScope::parse(""), Some(GeoAssignScope::MissingGps));
        assert_eq!(
            GeoAssignScope::parse("missing_gps"),
            Some(GeoAssignScope::MissingGps)
        );
        assert_eq!(
            GeoAssignScope::parse("missingGps"),
            Some(GeoAssignScope::MissingGps)
        );
        assert_eq!(
            GeoAssignScope::parse("selected"),
            Some(GeoAssignScope::Selected)
        );
        assert_eq!(GeoAssignScope::parse("all"), Some(GeoAssignScope::All));
        assert_eq!(GeoAssignScope::parse("unknown"), None);

        let items = vec![
            meta_with_gps("0", Some(31.2), Some(121.4)),
            meta_with_gps("1", None, None),
            meta_with_gps("2", Some(99.0), Some(121.4)),
            meta_with_gps("3", None, None),
        ];

        assert_eq!(
            geo_assign_targets(&items, &[3, 1], GeoAssignScope::MissingGps),
            vec![1, 2, 3]
        );
        assert_eq!(
            geo_assign_targets(&items, &[3, 0, 3, 99], GeoAssignScope::Selected),
            vec![0, 3]
        );
        assert_eq!(
            geo_assign_targets(&items, &[], GeoAssignScope::Selected),
            Vec::<usize>::new()
        );
        assert_eq!(
            geo_assign_targets(&items, &[], GeoAssignScope::All),
            vec![0, 1, 2, 3]
        );
    }
}
