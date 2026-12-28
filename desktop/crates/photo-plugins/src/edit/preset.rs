//! `edit.preset` 扩展点的声明式调色预设解析。

use photo_config::AdjustPreset;
use photo_plugin::{EffectiveCapabilities, ExtensionPointId};

/// 读取 `edit.preset` 插件绑定的只读调色预设（驱动 `declarative_preset`）。
/// 参数按 `AdjustPreset::clamped` 同口径钳制，不写入用户配置预设列表。
pub fn collect(caps: &EffectiveCapabilities) -> Vec<AdjustPreset> {
    let mut out = Vec::new();
    for binding in caps.bindings_for(ExtensionPointId::EditPreset) {
        let decl = &binding.decl;
        if decl.driver.as_deref() != Some("declarative_preset") {
            continue;
        }
        let f32_param = |key: &str| decl.get_f64(key).map(|v| v as f32).unwrap_or(0.0);
        let i32_param = |key: &str| {
            decl.get_i64(key)
                .map(|v| v as i32)
                .or_else(|| decl.get_f64(key).map(|v| v.round() as i32))
                .unwrap_or(0)
        };
        let name = decl
            .get_str("name")
            .or_else(|| decl.get_str("title"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(binding.plugin_name.as_str())
            .to_string();
        out.push(
            AdjustPreset {
                name,
                exposure: f32_param("exposure"),
                contrast: i32_param("contrast"),
                saturation: i32_param("saturation"),
                shadows: i32_param("shadows"),
                highlights: i32_param("highlights"),
                temperature: i32_param("temperature"),
                tint: i32_param("tint"),
            }
            .clamped(),
        );
    }
    out
}
