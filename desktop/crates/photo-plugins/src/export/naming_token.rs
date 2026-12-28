//! `export.naming_token` 扩展点的声明式 token 收集。

use std::collections::BTreeMap;

use photo_plugin::{EffectiveCapabilities, ExtensionPointId};

/// 按 `export.naming_token` 绑定收集命名模板额外 token（`{token}` → `value`）。
/// 仅消费驱动 `declarative_token`；同名 token 以优先级更高（先出现）的绑定为准。
pub fn collect_tokens(caps: &EffectiveCapabilities) -> BTreeMap<String, String> {
    let mut tokens = BTreeMap::new();
    for binding in caps.bindings_for(ExtensionPointId::ExportNamingToken) {
        let decl = &binding.decl;
        if decl.driver.as_deref() != Some("declarative_token") {
            continue;
        }
        let Some(token) = decl.get_str("token") else {
            continue;
        };
        let key = token
            .trim()
            .trim_start_matches('{')
            .trim_end_matches('}')
            .trim();
        if key.is_empty() {
            continue;
        }
        let value = if let Some(v) = decl.get_str("value") {
            v.to_string()
        } else if let Some(v) = decl.get_i64("value") {
            v.to_string()
        } else if let Some(v) = decl.get_bool("value") {
            v.to_string()
        } else if let Some(v) = decl.get_f64("value") {
            v.to_string()
        } else {
            continue;
        };
        tokens.entry(key.to_string()).or_insert(value);
    }
    tokens
}
