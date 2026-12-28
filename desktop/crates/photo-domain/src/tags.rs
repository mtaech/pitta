use serde::{Deserialize, Serialize};

/// 标准内置飞版姿态标签键。
pub const TAG_KEY_IN_FLIGHT: &str = "pose:in_flight";
/// 标准内置停栖姿态标签键。
pub const TAG_KEY_PERCHED: &str = "pose:perched";

/// AI 自动标签的用户核验状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagStatus {
    /// AI 自动判定，未经过人工确认或否决。
    #[default]
    Auto,
    /// 用户人工确认（重跑插件时受保护保留）。
    Confirmed,
    /// 用户人工否决墓碑（重跑插件时跳过，不复活）。
    Rejected,
}

impl TagStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "confirmed" => Some(Self::Confirmed),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }

    /// 是否处于激活可见状态（未否决）。
    pub fn is_active(self) -> bool {
        matches!(self, Self::Auto | Self::Confirmed)
    }
}

/// 单条 AI 图片自动标签记录（与手动 `keywords` 分表持久化于 `photo_tags`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhotoTag {
    /// 规范键（如 `"pose:in_flight"`、`"scene:wetland"`）。
    pub tag_key: String,
    /// 界面展示名（如 `"飞版"`、`"湿地"`）。
    pub label: String,
    /// 命名空间（如 `"pose"`、`"behavior"`、`"scene"`、`"general"`）。
    pub namespace: String,
    /// 产出该标签的插件 ID（如 `"pitta.bundled.bird-pose-tagger"`）。
    pub plugin_id: String,
    /// 置信度（`0.0..=1.0`）。
    pub confidence: f32,
    /// 人工核验态（`auto` / `confirmed` / `rejected`）。
    pub status: TagStatus,
    /// 是否作为缩略图角标候选展示。
    #[serde(default)]
    pub show_badge: bool,
    /// 最近一次写入/决策时间（RFC3339）。
    #[serde(default)]
    pub updated_at: String,
}

impl PhotoTag {
    pub fn is_active(&self) -> bool {
        self.status.is_active()
    }

    /// 规范化标签键：去首尾空白、统一小写、空白序列替换为下划线。
    pub fn normalized_key(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut prev_sep = false;
        for ch in raw.trim().chars() {
            if ch.is_whitespace() {
                if !prev_sep && !out.is_empty() {
                    out.push('_');
                    prev_sep = true;
                }
            } else {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
                prev_sep = ch == '_' || ch == ':' || ch == '-';
            }
        }
        while out.ends_with('_') {
            out.pop();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, CaptureMeta};

    const TEST_POSE_TAGGER_ID: &str = "pitta.bundled.bird-pose-tagger";

    fn make_tag(
        key: &str,
        label: &str,
        confidence: f32,
        status: TagStatus,
        badge: bool,
    ) -> PhotoTag {
        PhotoTag {
            tag_key: key.to_string(),
            label: label.to_string(),
            namespace: "pose".to_string(),
            plugin_id: TEST_POSE_TAGGER_ID.to_string(),
            confidence,
            status,
            show_badge: badge,
            updated_at: "2026-12-16T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn test_photo_tag_serde_and_normalized_key() {
        assert_eq!(TagStatus::Auto.as_str(), "auto");
        assert_eq!(TagStatus::Confirmed.as_str(), "confirmed");
        assert_eq!(TagStatus::Rejected.as_str(), "rejected");
        assert_eq!(TagStatus::parse("CONFIRMED"), Some(TagStatus::Confirmed));
        assert_eq!(TagStatus::parse("unknown"), None);
        assert!(TagStatus::Auto.is_active());
        assert!(TagStatus::Confirmed.is_active());
        assert!(!TagStatus::Rejected.is_active());

        assert_eq!(
            PhotoTag::normalized_key("  Pose:In Flight "),
            "pose:in_flight"
        );
        assert_eq!(
            PhotoTag::normalized_key("water reflection"),
            "water_reflection"
        );

        let tag = make_tag(TAG_KEY_IN_FLIGHT, "飞版", 0.82, TagStatus::Confirmed, true);
        let json = serde_json::to_string(&tag).unwrap();
        let back: PhotoTag = serde_json::from_str(&json).unwrap();
        assert_eq!(back, tag);
    }

    #[test]
    fn test_effective_in_flight_rejection_and_legacy_fallback() {
        let mut meta = CaptureMeta::from_capture(
            &Capture {
                base_name: "BIF_1".into(),
                source_files: vec![],
                primary_index: 0,
            },
            0,
        );

        // Legacy fallback when no auto_tags exist
        meta.is_in_flight = Some(true);
        assert_eq!(meta.effective_in_flight(), Some(true));
        assert!(meta.has_tag("飞版"));
        assert!(meta.has_tag(TAG_KEY_IN_FLIGHT));

        // Rejected pose:in_flight overrides legacy Some(true)
        meta.auto_tags = vec![make_tag(
            TAG_KEY_IN_FLIGHT,
            "飞版",
            0.70,
            TagStatus::Rejected,
            true,
        )];
        assert_eq!(meta.effective_in_flight(), Some(false));
        assert!(!meta.has_tag(TAG_KEY_IN_FLIGHT));
        assert!(!meta.has_tag("飞版"));

        // Manual keyword "飞版" still matches has_tag even if AI tag rejected
        meta.keywords = vec!["飞版".into()];
        assert!(meta.has_tag("飞版"));

        // Perched active tag resolves to Some(false) when no in_flight tag present
        let mut meta2 = CaptureMeta::default();
        meta2.enrich_with_tags(vec![make_tag(
            TAG_KEY_PERCHED,
            "停栖",
            0.75,
            TagStatus::Auto,
            false,
        )]);
        assert_eq!(meta2.effective_in_flight(), Some(false));
        assert_eq!(meta2.is_in_flight, Some(false));

        // Active in_flight projects true
        meta2.enrich_with_tags(vec![make_tag(
            TAG_KEY_IN_FLIGHT,
            "飞版",
            0.88,
            TagStatus::Confirmed,
            true,
        )]);
        assert_eq!(meta2.effective_in_flight(), Some(true));
        assert_eq!(meta2.is_in_flight, Some(true));
    }

    #[test]
    fn test_badge_tags_order_dedup_and_cap() {
        let mut meta = CaptureMeta::default();
        meta.auto_tags = vec![
            make_tag("scene:wetland", "湿地", 0.65, TagStatus::Auto, true),
            make_tag("pose:in_flight", "飞版", 0.91, TagStatus::Confirmed, true),
            PhotoTag {
                plugin_id: "other.plugin".into(),
                ..make_tag("other:in_flight", "飞版", 0.72, TagStatus::Auto, true)
            },
            make_tag("behavior:feeding", "觅食", 0.80, TagStatus::Auto, true),
            make_tag("hidden:tag", "隐藏", 0.99, TagStatus::Auto, false),
            make_tag("bad:tag", "已否决", 0.99, TagStatus::Rejected, true),
        ];

        let badges = meta.badge_tags(2);
        assert_eq!(badges.len(), 2);
        assert_eq!(badges[0].label, "飞版");
        assert_eq!(badges[1].label, "觅食");
    }
}
