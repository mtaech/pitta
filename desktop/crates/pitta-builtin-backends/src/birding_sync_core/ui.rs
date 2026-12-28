//! 声明式 UiNode 构造辅助与 JumpToPhoto 动作编解码。

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use photo_plugin::{
    Align, ButtonVariant, HostEffect, SemanticTone, Spacing, TextStyle, Tone, UiNode,
};

pub fn text_node(value: impl Into<String>, style: TextStyle, tone: Tone) -> UiNode {
    UiNode::Text {
        value: value.into(),
        style,
        tone,
    }
}

pub fn caption_node(value: impl Into<String>, tone: Tone) -> UiNode {
    text_node(value, TextStyle::Caption, tone)
}

pub fn button_node(
    id: impl Into<String>,
    label: impl Into<String>,
    variant: ButtonVariant,
    disabled: bool,
) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: label.into(),
        variant,
        disabled,
    }
}

pub fn hstack_node(gap: Spacing, align: Align, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        align,
        children,
    }
}

pub fn vstack_node(gap: Spacing, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack { gap, children }
}

pub fn section_node(title: impl Into<String>, children: Vec<UiNode>) -> UiNode {
    UiNode::Section {
        title: title.into(),
        collapsible: false,
        children,
    }
}

pub fn kv_node(label: impl Into<String>, value: impl Into<String>) -> UiNode {
    UiNode::KeyValue {
        label: label.into(),
        value: value.into(),
        mono: false,
    }
}

pub fn badge_node(label: impl Into<String>, tone: SemanticTone) -> UiNode {
    UiNode::Badge {
        label: label.into(),
        tone,
    }
}

pub fn notify_effect(message: impl Into<String>, is_error: bool) -> HostEffect {
    HostEffect::Notify {
        message: message.into(),
        is_error,
    }
}

pub fn start_job_effect(
    job_id: impl Into<String>,
    label: impl Into<String>,
    cancellable: bool,
) -> HostEffect {
    HostEffect::StartBackgroundJob {
        job_id: job_id.into(),
        label: label.into(),
        progress: None,
        cancellable,
    }
}

pub fn jump_action_id(prefix: &str, folder: &str, rel_path: &str) -> String {
    let payload = serde_json::to_vec(&(folder, rel_path)).unwrap_or_default();
    format!("{prefix}:{}", BASE64_URL.encode(payload))
}

pub fn parse_jump_action(id: &str, prefix: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix(prefix)?.strip_prefix(':')?;
    let bytes = BASE64_URL.decode(rest).ok()?;
    serde_json::from_slice::<(String, String)>(&bytes).ok()
}
