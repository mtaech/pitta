//! `geo.region_provider` 扩展点的插件省界覆盖层装配。

use photo_engine::geo::{
    LoadedProvincePolygon, clear_plugin_region_layers, load_geojson_provinces,
    set_plugin_region_layers,
};
use photo_plugin::{ExtensionPointId, PluginRegistry};

/// 按 `geo.region_provider` 绑定装配插件省界覆盖层；
/// 驱动 `geojson_regions` 读取绑定声明的 `geojson_file`（缺省回退 `file` / `geojson`）。
/// 无可用绑定时清空覆盖层，回退内置静态省界数据。
pub fn sync_from_registry(registry: &PluginRegistry) {
    let mut layers: Vec<LoadedProvincePolygon> = Vec::new();
    for binding in registry
        .capabilities
        .bindings_for(ExtensionPointId::GeoRegionProvider)
    {
        let decl = &binding.decl;
        if decl.driver.as_deref() != Some("geojson_regions") {
            continue;
        }
        let rel = decl
            .get_str("geojson_file")
            .or_else(|| decl.get_str("file"))
            .or_else(|| decl.get_str("geojson"));
        let Some(rel) = rel else {
            tracing::warn!("地理区域插件 {} 缺少 geojson_file 声明", binding.plugin_id);
            continue;
        };
        let Some(path) = registry
            .get(&binding.plugin_id)
            .and_then(|p| p.resolve_asset(rel))
        else {
            tracing::warn!("地理区域插件 {} 缺少边界文件 {}", binding.plugin_id, rel);
            continue;
        };
        match load_geojson_provinces(&path) {
            Some(mut loaded) if !loaded.is_empty() => layers.append(&mut loaded),
            _ => tracing::warn!(
                "地理区域插件 {} 的边界文件无法解析: {}",
                binding.plugin_id,
                path.display()
            ),
        }
    }
    if layers.is_empty() {
        clear_plugin_region_layers();
    } else {
        set_plugin_region_layers(layers);
    }
}
