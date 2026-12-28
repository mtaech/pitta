//! `decode.provider` 扩展点的绑定解析与宿主解码门控装配。

use photo_plugin::{ExtensionPointId, PluginRegistry};

/// 按 `decode.provider` 绑定的驱动设置内置解码门控；无绑定时恢复默认（图像与 RAW 均启用）。
pub fn sync_from_registry(registry: &PluginRegistry) {
    let bindings = registry
        .capabilities
        .bindings_for(ExtensionPointId::DecodeProvider);
    if bindings.is_empty() {
        photo_engine::decode::clear_available_drivers();
        return;
    }
    let drivers: Vec<&str> = bindings
        .iter()
        .filter_map(|b| b.decl.driver.as_deref())
        .filter(|d| !d.is_empty())
        .collect();
    photo_engine::decode::set_available_drivers(Some(&drivers));
}
