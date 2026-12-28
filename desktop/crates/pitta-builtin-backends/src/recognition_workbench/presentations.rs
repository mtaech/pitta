//! 运行时动态动作展示与状态栏/工具窗徽标计算（`ui.action_presentations`）。

use photo_plugin::{ActionPresentation, SemanticTone, UiContextSnapshot};
use serde_json::Value;

pub fn build_presentations(
    action_ids: &[String],
    ctx: &UiContextSnapshot,
    recog_state: Option<&Value>,
) -> Vec<ActionPresentation> {
    let mut out = Vec::with_capacity(action_ids.len() + 2);
    for id in action_ids {
        if let Some(pres) = presentation_for_action(id, ctx) {
            out.push(pres);
        }
    }

    // 额外附带右栏「校核」工具窗与底部状态栏微件的动态徽标/文案，供宿主按需消费。
    if !action_ids.iter().any(|id| id == "subject_review") {
        let review_subjects = ctx.review_subject_count;
        out.push(ActionPresentation {
            action_id: "subject_review".to_string(),
            badge_text: (ctx.review_count > 0 || review_subjects > 0)
                .then(|| ctx.review_count.max(review_subjects).to_string()),
            badge_tone: (ctx.review_count > 0 || review_subjects > 0)
                .then_some(SemanticTone::Warning),
            ..Default::default()
        });
    }

    if !action_ids.iter().any(|id| id == "recognition_status") {
        out.push(status_widget_presentation(recog_state));
    }

    out
}

fn presentation_for_action(id: &str, ctx: &UiContextSnapshot) -> Option<ActionPresentation> {
    match id {
        "recognize_main" => {
            let in_preview = ctx.view_mode.as_deref() == Some("preview");
            let label = if ctx.is_recognizing {
                "识别中…".to_string()
            } else if ctx.total_items == 0 || ctx.filtered_items == 0 {
                "AI 识别".to_string()
            } else if in_preview {
                if ctx
                    .active_photo
                    .as_ref()
                    .and_then(|p| p.species_cn.as_ref())
                    .is_some()
                {
                    "重认当前".to_string()
                } else {
                    "AI 识别".to_string()
                }
            } else if ctx.unrecognized_count > 0 {
                if ctx.has_active_filters {
                    format!("识别筛选 {}", ctx.unrecognized_count)
                } else {
                    format!("AI 识别 {}", ctx.unrecognized_count)
                }
            } else if ctx.has_active_filters {
                format!("重认筛选 {}", ctx.filtered_items)
            } else {
                "重认全部".to_string()
            };
            Some(ActionPresentation {
                action_id: id.to_string(),
                label: Some(label),
                busy: Some(ctx.is_recognizing),
                ..Default::default()
            })
        }
        "grid_recognize" => {
            let selected = ctx.selected_paths.len();
            let label = if ctx.is_recognizing {
                "识别中…".to_string()
            } else if selected > 0 {
                format!("识别选中 {selected}")
            } else {
                "AI 识别".to_string()
            };
            Some(ActionPresentation {
                action_id: id.to_string(),
                label: Some(label),
                busy: Some(ctx.is_recognizing),
                ..Default::default()
            })
        }
        "ctx_recognize" => {
            let selected = ctx.selected_paths.len();
            let label = if selected > 1 {
                format!("识别选中的 {selected} 张")
            } else {
                "识别这一张".to_string()
            };
            Some(ActionPresentation {
                action_id: id.to_string(),
                label: Some(label),
                busy: Some(ctx.is_recognizing),
                ..Default::default()
            })
        }
        "preview_bbox" => Some(ActionPresentation {
            action_id: id.to_string(),
            label: Some(String::new()),
            tooltip: Some("检测框 (V)".to_string()),
            checked: Some(ctx.show_bbox),
            ..Default::default()
        }),
        "preview_region" => Some(ActionPresentation {
            action_id: id.to_string(),
            label: Some(String::new()),
            tooltip: Some("框选识别（左键拖拽画框，右键或 Esc 取消）".to_string()),
            checked: Some(ctx.region_select),
            ..Default::default()
        }),
        "preview_review" => Some(ActionPresentation {
            action_id: id.to_string(),
            checked: Some(ctx.review_panel_open),
            badge_text: (ctx.review_subject_count > 0)
                .then(|| ctx.review_subject_count.to_string()),
            badge_tone: (ctx.review_subject_count > 0).then_some(SemanticTone::Warning),
            ..Default::default()
        }),
        "preview_find_similar" => Some(ActionPresentation {
            action_id: id.to_string(),
            checked: Some(ctx.similarity_active),
            ..Default::default()
        }),
        "status_review_queue" => {
            let visible = ctx.review_count > 0;
            let badge = if ctx.review_subject_count > 0 {
                Some(format!(
                    "{}张 {}只",
                    ctx.review_count, ctx.review_subject_count
                ))
            } else if ctx.review_count > 0 {
                Some(format!("{}张", ctx.review_count))
            } else {
                None
            };
            let checked = ctx.active_filter_recognition.as_deref() == Some("needs_review");
            Some(ActionPresentation {
                action_id: id.to_string(),
                visible: Some(visible),
                label: Some("待复核".to_string()),
                badge_text: badge,
                badge_tone: Some(SemanticTone::Warning),
                checked: Some(checked),
                tooltip: Some("筛选待人工复核的识别记录（点击切回全部）".to_string()),
                ..Default::default()
            })
        }
        _ => None,
    }
}

fn status_widget_presentation(recog_state: Option<&Value>) -> ActionPresentation {
    let Some(state) = recog_state else {
        return ActionPresentation {
            action_id: "recognition_status".to_string(),
            visible: Some(false),
            ..Default::default()
        };
    };

    let ram_mb = state.get("ram_mb").and_then(Value::as_u64).unwrap_or(0);
    let ram_label = state
        .get("ram_label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_default_region = state
        .get("is_default_region")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let region_display = state
        .get("region_display")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut parts = Vec::new();
    if ram_mb > 0 {
        if let Some(lbl) = ram_label {
            parts.push(format!("{lbl} {ram_mb}MB"));
        } else {
            parts.push(format!("AI {ram_mb}MB"));
        }
    }
    if !is_default_region && let Some(reg) = region_display {
        parts.push(reg.to_string());
    }

    if parts.is_empty() {
        return ActionPresentation {
            action_id: "recognition_status".to_string(),
            label: Some("AI 就绪".to_string()),
            badge_text: Some(String::new()),
            tooltip: Some("点击配置识别地区与物种模型范围".to_string()),
            ..Default::default()
        };
    }

    ActionPresentation {
        action_id: "recognition_status".to_string(),
        visible: Some(true),
        label: Some(parts.join(" ")),
        badge_text: Some(String::new()),
        tooltip: Some("已启用 AI 识别配置（点击调整地区与模型范围）".to_string()),
        ..Default::default()
    }
}
