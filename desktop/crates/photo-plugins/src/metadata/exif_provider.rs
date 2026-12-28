//! `metadata.exif_provider` 扩展点的内置驱动装配。

use std::sync::Arc;

use photo_engine::exif::{ExifProvider, ExifToolProvider, FlashRawProvider};
use photo_plugin::{EffectiveCapabilities, ExtensionPointId};

/// 内置 EXIF 驱动名：exiftool 长驻后端。
pub const EXIF_DRIVER_EXIFTOOL: &str = "builtin_exiftool";
/// 内置 EXIF 驱动名：FlashRaw 回退后端。
pub const EXIF_DRIVER_FLASHRAW: &str = "builtin_flashraw";

/// 按驱动名构造独立的 EXIF provider（不写入全局 `PROVIDER` 状态）。
///
/// - `builtin_exiftool`：尝试启动 exiftool 长驻进程，成功返回 `Some`，失败返回 `None`；
/// - `builtin_flashraw`：返回 FlashRaw 回退后端；
/// - 其他名称：返回 `None`。
pub fn provider_for_driver(driver: &str) -> Option<Arc<dyn ExifProvider>> {
    match driver.trim() {
        EXIF_DRIVER_EXIFTOOL => match ExifToolProvider::spawn() {
            Ok(p) => Some(Arc::new(p)),
            Err(e) => {
                tracing::warn!("exiftool 驱动不可用（{e}），无法按需装配 builtin_exiftool");
                None
            }
        },
        EXIF_DRIVER_FLASHRAW => Some(Arc::new(FlashRawProvider)),
        _ => None,
    }
}

/// 当前内置支持的 EXIF 驱动名称列表。
pub fn supported_driver_names() -> &'static [&'static str] {
    &[EXIF_DRIVER_EXIFTOOL, EXIF_DRIVER_FLASHRAW]
}

/// 按 `metadata.exif_provider` 绑定优先级装配全局 EXIF provider；
/// 取第一个驱动可构造的绑定，全部不可构造时清空回落到惰性默认（exiftool → FlashRaw）。
pub fn sync_from_capabilities(caps: &EffectiveCapabilities) {
    for binding in caps.bindings_for(ExtensionPointId::MetadataExifProvider) {
        let Some(driver) = binding.decl.driver.as_deref() else {
            continue;
        };
        if let Some(provider) = provider_for_driver(driver) {
            photo_engine::exif::set_provider(provider);
            return;
        }
    }
    photo_engine::exif::clear_provider();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exif_driver_constants_and_flashraw_lookup() {
        assert_eq!(EXIF_DRIVER_EXIFTOOL, "builtin_exiftool");
        assert_eq!(EXIF_DRIVER_FLASHRAW, "builtin_flashraw");
        assert_eq!(
            supported_driver_names(),
            &[EXIF_DRIVER_EXIFTOOL, EXIF_DRIVER_FLASHRAW]
        );
        let provider = provider_for_driver(EXIF_DRIVER_FLASHRAW).expect("FlashRaw 驱动应可构造");
        assert!(
            provider
                .as_any()
                .downcast_ref::<FlashRawProvider>()
                .is_some()
        );
        assert!(provider_for_driver("").is_none());
        assert!(provider_for_driver("unknown").is_none());
    }
}
