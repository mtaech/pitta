//! `export.transcoder` 扩展点的内置驱动选择逻辑。

use photo_plugin::{EffectiveCapabilities, ExtensionPointId};

/// 导出转码器：由当前启用插件的 `export.transcoder` 绑定驱动决定。
///
/// 驱动白名单：`builtin_jpeg` / `builtin_png`。无绑定或驱动未知时回退 `builtin_jpeg`
/// （保持旧行为：固定导出 JPEG）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTranscoder {
    Jpeg,
    Png,
}

impl ExportTranscoder {
    pub const DRIVER_JPEG: &'static str = "builtin_jpeg";
    pub const DRIVER_PNG: &'static str = "builtin_png";

    /// 驱动名 → 转码器；未知驱动返回 None。
    pub fn from_driver(driver: &str) -> Option<Self> {
        match driver.trim() {
            Self::DRIVER_JPEG => Some(Self::Jpeg),
            Self::DRIVER_PNG => Some(Self::Png),
            _ => None,
        }
    }

    /// 按绑定优先级顺序取第一个已知驱动的转码器；无绑定或全是未知驱动时回退 JPEG。
    pub fn select<'a>(drivers: impl IntoIterator<Item = &'a str>) -> Self {
        drivers
            .into_iter()
            .find_map(Self::from_driver)
            .unwrap_or(Self::Jpeg)
    }

    /// 从当前启用插件的能力快照选择转码器。
    pub fn from_capabilities(caps: &EffectiveCapabilities) -> Self {
        let bindings = caps.bindings_for(ExtensionPointId::ExportTranscoder);
        Self::select(
            bindings
                .into_iter()
                .map(|b| b.decl.driver.as_deref().unwrap_or("")),
        )
    }

    /// 输出文件扩展名（不含点，小写）。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }

    /// 导出说明里展示的格式名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
        }
    }

    /// 对应的 engine 编码格式。
    pub fn engine_format(self) -> photo_engine::convert::ExportFormat {
        match self {
            Self::Jpeg => photo_engine::convert::ExportFormat::Jpeg,
            Self::Png => photo_engine::convert::ExportFormat::Png,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_plugin::PluginManifest;

    fn manifest_with_transcoder(id: &str, driver: Option<&str>, priority: Option<i32>) -> String {
        let driver_line = driver
            .map(|d| format!("driver = \"{d}\"\n"))
            .unwrap_or_default();
        let priority_line = priority
            .map(|p| format!("priority = {p}\n"))
            .unwrap_or_default();
        format!(
            r#"
schema = 1
id = "{id}"
name = "导出转码测试"
version = "1.0.0"
category = "interop"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "export.transcoder"
{driver_line}{priority_line}"#
        )
    }

    fn caps_from_manifests(sources: &[String]) -> EffectiveCapabilities {
        let manifests: Vec<PluginManifest> = sources
            .iter()
            .map(|s| PluginManifest::from_toml_str(s).unwrap())
            .collect();
        EffectiveCapabilities::from_enabled_manifests(manifests.iter())
    }

    #[test]
    fn test_export_transcoder_driver_selection_rules() {
        assert_eq!(
            ExportTranscoder::from_driver("builtin_jpeg"),
            Some(ExportTranscoder::Jpeg)
        );
        assert_eq!(
            ExportTranscoder::from_driver(" builtin_png "),
            Some(ExportTranscoder::Png)
        );
        assert_eq!(ExportTranscoder::from_driver("unknown_driver"), None);
        assert_eq!(
            ExportTranscoder::from_driver(""),
            None,
            "缺少驱动的绑定不应被识别"
        );
        assert_eq!(ExportTranscoder::select([]), ExportTranscoder::Jpeg);
        assert_eq!(
            ExportTranscoder::select(["", "unknown_driver"]),
            ExportTranscoder::Jpeg
        );
        assert_eq!(
            ExportTranscoder::select(["unknown_driver", "builtin_png", "builtin_jpeg"]),
            ExportTranscoder::Png
        );
        assert_eq!(
            ExportTranscoder::select(["builtin_jpeg", "builtin_png"]),
            ExportTranscoder::Jpeg
        );
        assert_eq!(
            ExportTranscoder::select(["builtin_png", "builtin_jpeg"]),
            ExportTranscoder::Png
        );
        assert_eq!(ExportTranscoder::Jpeg.extension(), "jpg");
        assert_eq!(ExportTranscoder::Png.extension(), "png");
        assert_eq!(ExportTranscoder::Jpeg.label(), "JPEG");
        assert_eq!(ExportTranscoder::Png.label(), "PNG");
        assert_eq!(
            ExportTranscoder::Png.engine_format(),
            photo_engine::convert::ExportFormat::Png
        );
    }

    #[test]
    fn test_export_transcoder_from_capabilities_priority_and_fallback() {
        assert_eq!(
            ExportTranscoder::from_capabilities(&EffectiveCapabilities::default()),
            ExportTranscoder::Jpeg
        );
        let caps = caps_from_manifests(&[
            manifest_with_transcoder("org.example.export-jpeg", Some("builtin_jpeg"), Some(10)),
            manifest_with_transcoder("org.example.export-png", Some("builtin_png"), Some(50)),
        ]);
        assert_eq!(
            ExportTranscoder::from_capabilities(&caps),
            ExportTranscoder::Png
        );
        let caps = caps_from_manifests(&[
            manifest_with_transcoder("org.example.export-unknown", Some("custom_x"), Some(90)),
            manifest_with_transcoder("org.example.export-png", Some("builtin_png"), Some(50)),
            manifest_with_transcoder("org.example.export-jpeg", Some("builtin_jpeg"), Some(10)),
        ]);
        assert_eq!(
            ExportTranscoder::from_capabilities(&caps),
            ExportTranscoder::Png
        );
        let caps = caps_from_manifests(&[manifest_with_transcoder(
            "org.example.export-unknown",
            Some("custom_x"),
            None,
        )]);
        assert_eq!(
            ExportTranscoder::from_capabilities(&caps),
            ExportTranscoder::Jpeg
        );
    }
}
