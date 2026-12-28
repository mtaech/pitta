//! 官方业务插件的静态 ID 常量与工作流分组判定。
//!
//! 这些插件以外部插件包（仓库根 `external-plugins/pitta.bundled.*`）分发，宿主不再静态注册；
//! 这里只保留宿主代码引用插件 ID 与观鸟工作流判定所需的常量。

pub const BIRDING_ATLAS_ID: &str = "pitta.bundled.birding-atlas";
pub const FOOTPRINT_MAP_ID: &str = "pitta.bundled.footprint-map";
pub const BIRDING_RECORDS_ID: &str = "pitta.bundled.birding-records";
pub const SMART_CULL_ID: &str = "pitta.bundled.smart-cull";
pub const BIRD_POSE_TAGGER_ID: &str = "pitta.bundled.bird-pose-tagger";
pub const DUPLICATES_ID: &str = "pitta.bundled.duplicates";
pub const EXPORT_STUDIO_ID: &str = "pitta.bundled.export-studio";
pub const XMP_INTEROP_ID: &str = "pitta.bundled.xmp-interop";
pub const ARCHIVE_INGEST_ID: &str = "pitta.bundled.archive-ingest";
pub const NEST_SYNC_ID: &str = "pitta.bundled.nest-sync";
pub const MULTIMODAL_MEDIA_ID: &str = "pitta.bundled.multimodal-media";
pub const BIRDREPORT_SYNC_ID: &str = "pitta.bundled.birdreport-sync";
pub const EBIRD_SYNC_ID: &str = "pitta.bundled.ebird-sync";

/// 受观鸟工作流模式（Auto / Enabled / Disabled）控制的插件。
pub fn is_birding_workflow_plugin(id: &str) -> bool {
    matches!(
        id,
        BIRDING_ATLAS_ID
            | BIRDING_RECORDS_ID
            | BIRD_POSE_TAGGER_ID
            | BIRDREPORT_SYNC_ID
            | EBIRD_SYNC_ID
    )
}

/// 用户显式启用后需要把鸟情工作流模式切到 Enabled 的插件（与迁移前语义一致）。
pub fn enables_birding_workflow(id: &str) -> bool {
    matches!(
        id,
        BIRDING_ATLAS_ID | BIRDING_RECORDS_ID | BIRDREPORT_SYNC_ID | EBIRD_SYNC_ID
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_birding_workflow_plugin_group() {
        for id in [
            BIRDING_ATLAS_ID,
            BIRDING_RECORDS_ID,
            BIRD_POSE_TAGGER_ID,
            BIRDREPORT_SYNC_ID,
            EBIRD_SYNC_ID,
        ] {
            assert!(is_birding_workflow_plugin(id));
        }
        assert!(!is_birding_workflow_plugin(FOOTPRINT_MAP_ID));
        assert!(!is_birding_workflow_plugin(SMART_CULL_ID));
        assert!(enables_birding_workflow(BIRDING_ATLAS_ID));
        assert!(enables_birding_workflow(EBIRD_SYNC_ID));
        assert!(!enables_birding_workflow(BIRD_POSE_TAGGER_ID));
    }
}
