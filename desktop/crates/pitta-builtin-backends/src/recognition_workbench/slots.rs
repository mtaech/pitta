//! 工作台 7 个核心 UI 槽位与命令响应渲染/事件分发（纯声明式 `UiNode` + `HostEffect`）。

use photo_plugin::{
    Align, BadgeSpec, ButtonVariant, DisabledOption, EmptyStateAction, HostEffect, ImageOverlayBox,
    ImageSource, ListItem, SelectOption, SemanticTone, Spacing, TextStyle, Tone, UiContextSnapshot,
    UiEvent, UiNode, UiResponse,
};
use serde_json::{Value, json};

use super::{HostRpc, QuickIdentifyItem, QuickIdentifySubject, WorkbenchState};

pub const SLOT_RECOGNIZE_OPTIONS: &str = "recognize_options";
pub const SLOT_RECOGNITION_CARD: &str = "recognition_card";
pub const SLOT_SUBJECT_REVIEW: &str = "subject_review";
pub const SLOT_RECOGNITION_SETTINGS: &str = "recognition_settings";
pub const SLOT_QUICK_IDENTIFY: &str = "quick_identify";
pub const SLOT_SPECIES_CORRECT: &str = "species_correct";
pub const SLOT_RECOGNITION_STATUS: &str = "recognition_status";

fn fetch_recognition_state<H: HostRpc>(host: &mut H) -> Result<Value, String> {
    host.call("host.recognition.state", json!({}))
}

fn empty_response() -> UiResponse {
    UiResponse {
        tree: None,
        effects: Vec::new(),
    }
}

fn reset_species_correct(state: &mut WorkbenchState, ctx: &UiContextSnapshot) {
    state.species_correct_photo = ctx.active_photo.as_ref().map(|p| p.rel_path.clone());
    state.species_correct_query.clear();
    state.species_correct_latin.clear();
    state.species_correct_results.clear();
    state.species_correct_results_query.clear();
    state.species_correct_selected = 0;
}

fn effects_only(effects: Vec<HostEffect>) -> UiResponse {
    UiResponse {
        tree: None,
        effects,
    }
}

fn run_host_action(action_id: &str, args: Value) -> HostEffect {
    HostEffect::RunHostAction {
        action_id: action_id.to_string(),
        args,
    }
}

pub fn render_slot<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    slot: &str,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    match slot {
        SLOT_RECOGNIZE_OPTIONS => render_recognize_options(host, ctx),
        SLOT_RECOGNITION_CARD => render_recognition_card(host, ctx),
        SLOT_SUBJECT_REVIEW => render_subject_review(host, state, ctx),
        SLOT_RECOGNITION_SETTINGS => render_recognition_settings(host),
        SLOT_QUICK_IDENTIFY => render_quick_identify(host, state),
        SLOT_SPECIES_CORRECT => render_species_correct(host, state, ctx),
        SLOT_RECOGNITION_STATUS => render_recognize_options(host, ctx),
        _ => Ok(UiResponse {
            tree: Some(UiNode::EmptyState {
                icon: Some("info".into()),
                title: format!("未知工作台槽位：{slot}"),
                description: None,
                action: None,
            }),
            effects: Vec::new(),
        }),
    }
}

fn is_ui_slot(slot: &str) -> bool {
    matches!(
        slot,
        SLOT_RECOGNIZE_OPTIONS
            | SLOT_RECOGNITION_CARD
            | SLOT_SUBJECT_REVIEW
            | SLOT_RECOGNITION_SETTINGS
            | SLOT_QUICK_IDENTIFY
            | SLOT_SPECIES_CORRECT
            | SLOT_RECOGNITION_STATUS
    )
}

pub fn handle_event<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    slot: &str,
    event: UiEvent,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    if is_ui_slot(slot) && matches!(event, UiEvent::Mount | UiEvent::ContextChanged) {
        if slot == SLOT_SPECIES_CORRECT && matches!(event, UiEvent::Mount) {
            let active_rel = ctx.active_photo.as_ref().map(|p| p.rel_path.clone());
            if state.species_correct_photo != active_rel {
                reset_species_correct(state, ctx);
            }
        }
        return render_slot(host, state, slot, ctx);
    }

    match slot {
        "recognize_main" => {
            let scope = if ctx.view_mode.as_deref() == Some("preview") {
                "selected"
            } else {
                "filtered"
            };
            return Ok(effects_only(vec![run_host_action(
                "pipeline.recognize",
                json!({ "scope": scope }),
            )]));
        }
        "grid_recognize" => {
            let scope = if ctx.selected_paths.is_empty() {
                "unrecognized"
            } else {
                "selected"
            };
            return Ok(effects_only(vec![run_host_action(
                "pipeline.recognize",
                json!({ "scope": scope }),
            )]));
        }
        "ctx_recognize" => {
            return Ok(effects_only(vec![run_host_action(
                "pipeline.recognize",
                json!({ "scope": "selected" }),
            )]));
        }
        "preview_bbox" => {
            return Ok(effects_only(vec![run_host_action(
                "recognition.toggle_bbox",
                json!({}),
            )]));
        }
        "preview_region" => {
            return Ok(effects_only(vec![run_host_action(
                "recognition.toggle_region_select",
                json!({}),
            )]));
        }
        "preview_review" | "open_subject_review" => {
            return Ok(effects_only(vec![HostEffect::OpenToolWindow {
                slot_id: SLOT_SUBJECT_REVIEW.to_string(),
                placement: "right".to_string(),
            }]));
        }
        "preview_find_similar" => {
            return Ok(effects_only(vec![run_host_action(
                "recognition.find_similar",
                json!({ "toggle": true }),
            )]));
        }
        "filter_needs_review" => {
            return Ok(effects_only(vec![run_host_action(
                "filter.set",
                json!({ "toggle_needs_review": true }),
            )]));
        }
        "open_quick_identify" => {
            return Ok(effects_only(vec![HostEffect::OpenDialog {
                dialog_id: SLOT_QUICK_IDENTIFY.to_string(),
            }]));
        }
        "open_species_correct" => {
            reset_species_correct(state, ctx);
            return Ok(effects_only(vec![HostEffect::OpenDialog {
                dialog_id: SLOT_SPECIES_CORRECT.to_string(),
            }]));
        }
        _ => {}
    }

    if is_ui_slot(slot) {
        let mut resp = match slot {
            SLOT_RECOGNIZE_OPTIONS | SLOT_RECOGNITION_STATUS => {
                handle_recognize_options_event(host, event, ctx)?
            }
            SLOT_RECOGNITION_CARD => handle_recognition_card_event(event)?,
            SLOT_SUBJECT_REVIEW => handle_subject_review_event(host, state, event, ctx)?,
            SLOT_RECOGNITION_SETTINGS => handle_recognition_settings_event(host, event)?,
            SLOT_QUICK_IDENTIFY => handle_quick_identify_event(host, state, event)?,
            SLOT_SPECIES_CORRECT => handle_species_correct_event(host, state, event, ctx)?,
            _ => unreachable!(),
        };
        let closing = resp
            .effects
            .iter()
            .any(|e| matches!(e, HostEffect::CloseDialog | HostEffect::ClosePopover));
        if resp.tree.is_none() && !closing {
            resp.tree = render_slot(host, state, slot, ctx)?.tree;
        }
        return Ok(resp);
    }

    Ok(empty_response())
}

fn country_options(rec_state: &Value) -> Vec<SelectOption> {
    rec_state
        .get("countries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let code = item.get("code")?.as_str()?.to_string();
                    let label = item.get("label")?.as_str()?.to_string();
                    Some(SelectOption { value: code, label })
                })
                .collect()
        })
        .unwrap_or_else(|| {
            vec![
                SelectOption {
                    value: "CN".into(),
                    label: "中国 (CN)".into(),
                },
                SelectOption {
                    value: "GLOBAL".into(),
                    label: "全球（不限地区）".into(),
                },
            ]
        })
}

fn province_options(rec_state: &Value) -> Vec<SelectOption> {
    let mut out = vec![SelectOption {
        value: String::new(),
        label: "全国".into(),
    }];
    if let Some(arr) = rec_state.get("china_provinces").and_then(Value::as_array) {
        for item in arr {
            if let Some(name) = item.as_str() {
                out.push(SelectOption {
                    value: name.to_string(),
                    label: name.to_string(),
                });
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClassifierAvailability {
    has_specialist: bool,
    has_all_species: bool,
}

impl ClassifierAvailability {
    fn from_rec_state(rec_state: &Value) -> Self {
        let providers = &rec_state["providers"];
        let has_enabled = |key: &str| {
            providers
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                })
        };
        Self {
            has_specialist: has_enabled("specialists"),
            has_all_species: has_enabled("embedders") && has_enabled("taxon_indices"),
        }
    }

    fn disabled_options(self) -> Vec<DisabledOption> {
        let mut out = Vec::new();
        if !self.has_specialist && !self.has_all_species {
            let msg = "尚未安装物种分类模型插件，请先在插件管理中安装".to_string();
            for val in ["auto", "birdtrace", "bioclip"] {
                out.push(DisabledOption {
                    value: val.into(),
                    reason: Some(msg.clone()),
                });
            }
            return out;
        }
        if !self.has_specialist {
            out.push(DisabledOption {
                value: "birdtrace".into(),
                reason: Some("未安装专职鸟类模型包（如 BirdTrace），请在插件管理中安装".into()),
            });
        }
        if !self.has_all_species {
            out.push(DisabledOption {
                value: "bioclip".into(),
                reason: Some("未安装全物种模型包（如 BioCLIP 2.5），请在插件管理中安装".into()),
            });
        }
        out
    }

    fn disabled_reason(self, mode: &str) -> Option<String> {
        self.disabled_options()
            .into_iter()
            .find(|d| d.value == mode)
            .and_then(|d| d.reason)
    }

    fn effective_mode(self, raw: &str) -> String {
        match (self.has_specialist, self.has_all_species) {
            (false, false) => String::new(),
            (true, false) => {
                if raw == "bioclip" {
                    "birdtrace".to_string()
                } else {
                    raw.to_string()
                }
            }
            (false, true) => {
                if raw == "birdtrace" {
                    "bioclip".to_string()
                } else {
                    raw.to_string()
                }
            }
            (true, true) => raw.to_string(),
        }
    }

    fn missing_hint(self) -> Option<&'static str> {
        match (self.has_specialist, self.has_all_species) {
            (true, true) => None,
            (true, false) => Some("未安装全物种模型包（如 BioCLIP 2.5），当前仅鸟类模型可用"),
            (false, true) => Some("未安装专职鸟类模型包（如 BirdTrace），当前仅全物种模型可用"),
            (false, false) => Some("尚未安装物种分类模型插件，请先在插件管理中安装"),
        }
    }
}

fn classifier_mode_options() -> Vec<SelectOption> {
    vec![
        SelectOption {
            value: "auto".into(),
            label: "自动".into(),
        },
        SelectOption {
            value: "birdtrace".into(),
            label: "仅鸟类".into(),
        },
        SelectOption {
            value: "bioclip".into(),
            label: "全物种".into(),
        },
    ]
}

// ── 1. 顶栏识别选项浮层 ──────────────────────────────────────────────────────

fn render_recognize_options<H: HostRpc>(
    host: &mut H,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    let rec_state = fetch_recognition_state(host)?;
    let cfg = &rec_state["config"];
    let country = cfg["recognition_country"]
        .as_str()
        .unwrap_or("CN")
        .to_string();
    let region = cfg["recognition_region"].as_str().unwrap_or("").to_string();
    let mode = cfg["recognition_classifier_mode"]
        .as_str()
        .unwrap_or("auto")
        .to_string();
    let avail = ClassifierAvailability::from_rec_state(&rec_state);
    let effective_mode = avail.effective_mode(&mode);
    let force_overwrite = cfg["force_overwrite"].as_bool().unwrap_or(false);
    let is_china = country == "CN";

    let scope_summary = if ctx.view_mode.as_deref() == Some("preview") {
        "当前预览 1 张".to_string()
    } else if ctx.unrecognized_count > 0 {
        format!("当前范围 {} 张未识别", ctx.unrecognized_count)
    } else {
        format!("当前范围 {} 张", ctx.filtered_items)
    };

    let mut region_row = vec![UiNode::Combobox {
        id: "rec_country".into(),
        label: String::new(),
        value: country,
        placeholder: "中国 (CN)".into(),
        search_placeholder: "搜索国家或地区".into(),
        options: country_options(&rec_state),
        clearable: false,
    }];
    if is_china {
        region_row.push(UiNode::Combobox {
            id: "rec_province".into(),
            label: String::new(),
            value: region,
            placeholder: "全国".into(),
            search_placeholder: "搜索省份".into(),
            options: province_options(&rec_state),
            clearable: true,
        });
    }

    let tree = UiNode::VStack {
        gap: Spacing::Sm,
        children: vec![
            UiNode::VStack {
                gap: Spacing::Xs,
                children: vec![
                    UiNode::Text {
                        value: "识别地区".into(),
                        style: TextStyle::Caption,
                        tone: Tone::Muted,
                    },
                    UiNode::HStack {
                        gap: Spacing::Xs,
                        align: Align::Center,
                        children: region_row,
                    },
                ],
            },
            UiNode::VStack {
                gap: Spacing::Xs,
                children: {
                    let mut mode_children = vec![
                        UiNode::Text {
                            value: "识别物种范围".into(),
                            style: TextStyle::Caption,
                            tone: Tone::Muted,
                        },
                        UiNode::Segmented {
                            id: "rec_classifier_mode".into(),
                            value: effective_mode,
                            options: classifier_mode_options(),
                            disabled_options: avail.disabled_options(),
                        },
                    ];
                    if let Some(hint) = avail.missing_hint() {
                        mode_children.push(UiNode::Text {
                            value: hint.into(),
                            style: TextStyle::Caption,
                            tone: Tone::Muted,
                        });
                    }
                    mode_children
                },
            },
            UiNode::Toggle {
                id: "rec_force_overwrite".into(),
                label: "覆盖人工核实记录".into(),
                checked: force_overwrite,
            },
            UiNode::Divider,
            UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Center,
                children: vec![
                    UiNode::Text {
                        value: scope_summary,
                        style: TextStyle::Caption,
                        tone: Tone::Muted,
                    },
                    UiNode::Button {
                        id: "rec_start".into(),
                        label: "开始识别".into(),
                        variant: ButtonVariant::Primary,
                        disabled: ctx.filtered_items == 0,
                    },
                ],
            },
        ],
    };

    Ok(UiResponse {
        tree: Some(tree),
        effects: Vec::new(),
    })
}

fn handle_recognize_options_event<H: HostRpc>(
    host: &mut H,
    event: UiEvent,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    match event {
        UiEvent::SelectChanged { id, value } => match id.as_str() {
            "rec_country" => {
                host.call(
                    "host.recognition.set_config",
                    json!({ "recognition_country": value }),
                )?;
                render_recognize_options(host, ctx)
            }
            "rec_province" => {
                host.call(
                    "host.recognition.set_config",
                    json!({ "recognition_region": value }),
                )?;
                render_recognize_options(host, ctx)
            }
            "rec_classifier_mode" => {
                let rec_state = fetch_recognition_state(host)?;
                let avail = ClassifierAvailability::from_rec_state(&rec_state);
                if let Some(reason) = avail.disabled_reason(&value) {
                    let mut resp = render_recognize_options(host, ctx)?;
                    resp.effects.push(HostEffect::Notify {
                        message: reason,
                        is_error: true,
                    });
                    return Ok(resp);
                }
                host.call(
                    "host.recognition.set_config",
                    json!({ "recognition_classifier_mode": value }),
                )?;
                render_recognize_options(host, ctx)
            }
            _ => Ok(empty_response()),
        },
        UiEvent::ToggleChanged { id, checked } if id == "rec_force_overwrite" => {
            host.call(
                "host.recognition.set_config",
                json!({ "force_overwrite": checked }),
            )?;
            render_recognize_options(host, ctx)
        }
        UiEvent::Click { id } if id == "rec_start" => {
            let rec_state = fetch_recognition_state(host)?;
            let force = rec_state["config"]["force_overwrite"]
                .as_bool()
                .unwrap_or(false);
            let scope = if ctx.view_mode.as_deref() == Some("preview") {
                "selected"
            } else {
                "filtered"
            };
            Ok(effects_only(vec![
                HostEffect::ClosePopover,
                run_host_action(
                    "pipeline.recognize",
                    json!({ "scope": scope, "force": force }),
                ),
            ]))
        }
        _ => Ok(empty_response()),
    }
}

// ── 2. 右栏「信息」面板：物种识别卡 ──────────────────────────────────────────

fn render_recognition_card<H: HostRpc>(
    host: &mut H,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    let rec_state = fetch_recognition_state(host)?;
    let Some(photo) = rec_state.get("active_photo").filter(|v| !v.is_null()) else {
        return Ok(UiResponse {
            tree: Some(UiNode::EmptyState {
                icon: Some("sparkles".into()),
                title: "未选择照片".into(),
                description: None,
                action: None,
            }),
            effects: Vec::new(),
        });
    };

    let status_badge = match photo["recognition_status"].as_str() {
        Some("confirmed") => BadgeSpec {
            label: "已识别".into(),
            tone: SemanticTone::Success,
        },
        Some("needs_review") => BadgeSpec {
            label: "待复核".into(),
            tone: SemanticTone::Warning,
        },
        Some("unrecognized") => BadgeSpec {
            label: "未识别".into(),
            tone: SemanticTone::Neutral,
        },
        _ => BadgeSpec {
            label: "未检测".into(),
            tone: SemanticTone::Neutral,
        },
    };
    let human_verified = photo["human_verified"].as_bool().unwrap_or(false);
    let mut card_badges = Vec::new();
    if human_verified {
        card_badges.push(BadgeSpec {
            label: "人工核实".into(),
            tone: SemanticTone::Success,
        });
    }
    card_badges.push(status_badge);

    let species_name = photo["taxon_name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("无记录")
        .to_string();
    let latin_name = photo["latin_name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);

    let mut children = Vec::new();
    children.push(UiNode::Card {
        id: "card_species_summary".into(),
        title: species_name,
        subtitle: latin_name,
        badges: card_badges,
        clickable_action: Some("card_open_species_correct".into()),
        active: false,
        children: Vec::new(),
    });

    if let Some(hl) = photo.get("highlights").filter(|v| !v.is_null()) {
        let mut hl_badges = Vec::new();
        if hl["is_lifer"].as_bool().unwrap_or(false) {
            hl_badges.push(UiNode::Badge {
                label: "个人新种".into(),
                tone: SemanticTone::Warning,
            });
        }
        if let Some(cn_level) = hl["cn_level"].as_str() {
            hl_badges.push(UiNode::Badge {
                label: cn_level.to_string(),
                tone: SemanticTone::Danger,
            });
        }
        if let Some(iucn) = hl["iucn_label"].as_str() {
            let threatened = hl["iucn_threatened"].as_bool().unwrap_or(false);
            hl_badges.push(UiNode::Badge {
                label: format!("IUCN {iucn}"),
                tone: if threatened {
                    SemanticTone::Warning
                } else {
                    SemanticTone::Neutral
                },
            });
        }
        if !hl_badges.is_empty() {
            children.push(UiNode::HStack {
                gap: Spacing::Xs,
                align: Align::Center,
                children: hl_badges,
            });
        }
        if let Some(fs) = hl["first_seen"].as_str() {
            children.push(UiNode::KeyValue {
                label: "生涯首见".into(),
                value: fs.to_string(),
                mono: true,
            });
        }
    }

    if let Some(conf) = photo["taxon_confidence"].as_f64() {
        let val = match photo["taxon_gap"].as_f64() {
            Some(gap) => format!("{conf:.1}% / 间隔 {gap:.1}"),
            None => format!("{conf:.1}%"),
        };
        children.push(UiNode::KeyValue {
            label: "相似度".into(),
            value: val,
            mono: true,
        });
    }
    if let Some(backend) = photo["backend_label"].as_str() {
        children.push(UiNode::KeyValue {
            label: "识别后端".into(),
            value: backend.to_string(),
            mono: true,
        });
    }
    if let Some(failure) = photo["failure_stage"].as_str() {
        children.push(UiNode::Text {
            value: format!("失败：{failure}"),
            style: TextStyle::Caption,
            tone: Tone::Danger,
        });
    }
    if let Some(cands) = photo["candidates"].as_array()
        && !cands.is_empty()
    {
        let joined: Vec<String> = cands
            .iter()
            .filter_map(|c| {
                let name = c["display_name"].as_str()?;
                Some(match c["confidence"].as_f64() {
                    Some(conf) => format!("{name} {conf:.1}%"),
                    None => name.to_string(),
                })
            })
            .collect();
        if !joined.is_empty() {
            children.push(UiNode::Text {
                value: format!("最接近：{}", joined.join(" / ")),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            });
        }
    }

    let subjects = photo["subjects"].as_array().cloned().unwrap_or_default();
    if !subjects.is_empty() {
        let selected_idx = rec_state["selected_subject_index"].as_u64();
        let mut items = Vec::with_capacity(subjects.len());
        for subj in &subjects {
            let idx = subj["index"].as_u64().unwrap_or(0);
            let name = subj["display_name"].as_str().unwrap_or("未识别");
            let conf = subj["confidence"].as_f64().map(|c| format!("{c:.0}%"));
            let verified = subj["verified"].as_bool().unwrap_or(false);
            let needs_review = subj["needs_review"].as_bool().unwrap_or(false);
            let badge = if verified {
                Some(match conf {
                    Some(c) => format!("{c} 已确认"),
                    None => "已确认".into(),
                })
            } else if needs_review {
                Some(match conf {
                    Some(c) => format!("{c} 待复核"),
                    None => "待复核".into(),
                })
            } else {
                conf
            };
            let marker = if selected_idx == Some(idx) { ">" } else { "" };
            items.push(ListItem {
                id: format!("select_subj_{idx}"),
                title: format!("{marker}{}. {name}", idx + 1),
                subtitle: None,
                badge,
                action_id: Some(format!("select_subj_{idx}")),
            });
        }
        children.push(UiNode::Section {
            title: format!("主体 ({})", subjects.len()),
            collapsible: false,
            children: vec![UiNode::List {
                items,
                empty_text: "暂无主体".into(),
            }],
        });
    }

    let is_non_image = photo["is_non_image"].as_bool().unwrap_or(false);
    let mut actions = Vec::new();
    if !is_non_image {
        actions.push(UiNode::Button {
            id: "card_toggle_bbox".into(),
            label: if ctx.show_bbox {
                "隐藏检测框".into()
            } else {
                "检测框".into()
            },
            variant: if ctx.show_bbox {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            disabled: false,
        });
    }
    let has_species = photo["taxon_name"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty());
    actions.push(UiNode::Button {
        id: "card_open_species_correct".into(),
        label: if is_non_image && !has_species {
            "标注".into()
        } else {
            "修正".into()
        },
        variant: ButtonVariant::Secondary,
        disabled: false,
    });
    if !is_non_image {
        actions.push(UiNode::Button {
            id: "card_open_review".into(),
            label: "校核".into(),
            variant: ButtonVariant::Secondary,
            disabled: false,
        });
    }
    children.push(UiNode::HStack {
        gap: Spacing::Xs,
        align: Align::Center,
        children: actions,
    });

    Ok(UiResponse {
        tree: Some(UiNode::VStack {
            gap: Spacing::Sm,
            children,
        }),
        effects: Vec::new(),
    })
}

fn handle_recognition_card_event(event: UiEvent) -> Result<UiResponse, String> {
    match event {
        UiEvent::Click { id } => {
            if let Some(raw) = id.strip_prefix("select_subj_")
                && let Ok(idx) = raw.parse::<u32>()
            {
                return Ok(effects_only(vec![
                    run_host_action(
                        "recognition.select_subject",
                        json!({ "subject_index": idx, "open_review": true }),
                    ),
                    HostEffect::OpenToolWindow {
                        slot_id: SLOT_SUBJECT_REVIEW.into(),
                        placement: "right".into(),
                    },
                ]));
            }
            match id.as_str() {
                "card_toggle_bbox" => Ok(effects_only(vec![run_host_action(
                    "recognition.toggle_bbox",
                    json!({}),
                )])),
                "card_open_species_correct" => Ok(effects_only(vec![HostEffect::OpenDialog {
                    dialog_id: SLOT_SPECIES_CORRECT.into(),
                }])),
                "card_open_review" => Ok(effects_only(vec![HostEffect::OpenToolWindow {
                    slot_id: SLOT_SUBJECT_REVIEW.into(),
                    placement: "right".into(),
                }])),
                _ => Ok(empty_response()),
            }
        }
        _ => Ok(empty_response()),
    }
}

// ── 3. 右栏「校核」停靠工具面板 ───────────────────────────────────────────────

fn render_subject_review<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    _ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    let rec_state = fetch_recognition_state(host)?;
    let review_photos = rec_state["review_queue"]["photos"].as_u64().unwrap_or(0);
    let review_subjects = rec_state["review_queue"]["subjects"].as_u64().unwrap_or(0);

    let Some(photo) = rec_state.get("active_photo").filter(|v| !v.is_null()) else {
        return Ok(UiResponse {
            tree: Some(UiNode::EmptyState {
                icon: Some("square_check".into()),
                title: "未选中照片".into(),
                description: Some("在图库或预览中选择照片开始主体校核".into()),
                action: None,
            }),
            effects: Vec::new(),
        });
    };

    let rel_path = photo["rel_path"].as_str().unwrap_or("").to_string();
    let subjects = photo["subjects"].as_array().cloned().unwrap_or_default();
    if subjects.is_empty() {
        return Ok(UiResponse {
            tree: Some(UiNode::EmptyState {
                icon: Some("sparkles".into()),
                title: "当前照片暂无主体框".into(),
                description: Some("可先运行 AI 识别或使用预览框选识别添加主体".into()),
                action: Some(EmptyStateAction {
                    id: "rev_open_correct".into(),
                    label: "手动标注物种".into(),
                    variant: ButtonVariant::Secondary,
                }),
            }),
            effects: Vec::new(),
        });
    }

    let selected_idx = rec_state["selected_subject_index"]
        .as_u64()
        .map(|n| n as u32)
        .filter(|idx| {
            subjects
                .iter()
                .any(|s| s["index"].as_u64() == Some(*idx as u64))
        })
        .or_else(|| {
            subjects
                .first()
                .and_then(|s| s["index"].as_u64())
                .map(|n| n as u32)
        })
        .unwrap_or(0);

    let active_subj = subjects
        .iter()
        .find(|s| s["index"].as_u64() == Some(selected_idx as u64))
        .unwrap_or(&subjects[0]);

    let mut children = Vec::new();
    // 顶部队列进度 + 前后照片导航
    children.push(UiNode::HStack {
        gap: Spacing::Xs,
        align: Align::Center,
        children: vec![
            UiNode::Badge {
                label: if review_photos > 0 {
                    format!("待复核 {review_photos}张 {review_subjects}只")
                } else {
                    "已全部核实".into()
                },
                tone: if review_photos > 0 {
                    SemanticTone::Warning
                } else {
                    SemanticTone::Success
                },
            },
            UiNode::Button {
                id: "rev_prev_photo".into(),
                label: "上张 (P)".into(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
            UiNode::Button {
                id: "rev_next_photo".into(),
                label: "下张 (N)".into(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
        ],
    });

    // 同种聚合切换墙（存在 >1 个同名主体时提供）
    let clusters = photo["clusters"].as_array().cloned().unwrap_or_default();
    let multi_clusters: Vec<&Value> = clusters
        .iter()
        .filter(|c| c["indices"].as_array().is_some_and(|arr| arr.len() > 1))
        .collect();
    if !multi_clusters.is_empty() {
        let cur_cluster = rec_state["cluster_species"].as_str();
        let mut cluster_btns = Vec::new();
        for c in &multi_clusters {
            let sp = c["species"].as_str().unwrap_or("").to_string();
            let count = c["indices"].as_array().map(|a| a.len()).unwrap_or(0);
            let active = cur_cluster == Some(sp.as_str());
            cluster_btns.push(UiNode::Button {
                id: format!("rev_cluster:{sp}"),
                label: format!("{sp} ({count})"),
                variant: if active {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                disabled: false,
            });
        }
        children.push(UiNode::HStack {
            gap: Spacing::Xs,
            align: Align::Center,
            children: cluster_btns,
        });

        // 同种聚合展开时渲染可点选个体缩略图网格，点击某一只即聚焦到对应主体框
        if let Some(active_sp) = cur_cluster.filter(|s| !s.is_empty())
            && let Some(cluster_entry) = multi_clusters
                .iter()
                .find(|c| c["species"].as_str() == Some(active_sp))
            && let Some(indices) = cluster_entry["indices"].as_array()
        {
            let grid_items: Vec<UiNode> = indices
                .iter()
                .filter_map(|v| v.as_u64().map(|n| n as u32))
                .map(|idx| {
                    let crop = load_subject_crop_cached(host, state, &rel_path, idx);
                    let mut tile_children = Vec::new();
                    if let Some(b64) = crop {
                        tile_children.push(UiNode::Image {
                            source: ImageSource::Base64Png { data: b64 },
                            aspect: Some(1.0),
                            clickable_action: Some(format!("rev_select_subj:{idx}")),
                            overlays: Vec::new(),
                        });
                    }
                    tile_children.push(UiNode::Button {
                        id: format!("rev_select_subj:{idx}"),
                        label: format!("#{}", idx + 1),
                        variant: if idx == selected_idx {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        },
                        disabled: false,
                    });
                    UiNode::VStack {
                        gap: Spacing::Xs,
                        children: tile_children,
                    }
                })
                .collect();
            if !grid_items.is_empty() {
                children.push(UiNode::Grid {
                    columns: 3,
                    gap: Spacing::Xs,
                    children: grid_items,
                });
            }
        }
    }

    // 主体选择行（仅保留干净序号与名称）
    if subjects.len() > 1 {
        children.push(UiNode::HStack {
            gap: Spacing::Xs,
            align: Align::Center,
            children: vec![
                UiNode::Button {
                    id: "rev_prev_subj".into(),
                    label: "上只 (←)".into(),
                    variant: ButtonVariant::Ghost,
                    disabled: false,
                },
                UiNode::Text {
                    value: format!("主体 #{}/{}", selected_idx + 1, subjects.len()),
                    style: TextStyle::MonoCaption,
                    tone: Tone::Primary,
                },
                UiNode::Button {
                    id: "rev_next_subj".into(),
                    label: "下只 (→)".into(),
                    variant: ButtonVariant::Ghost,
                    disabled: false,
                },
            ],
        });
    }

    // 放大裁片预览（带插件内存缓存，避免重复编码）
    if let Some(crop_b64) = load_subject_crop_cached(host, state, &rel_path, selected_idx) {
        children.push(UiNode::Image {
            source: ImageSource::Base64Png { data: crop_b64 },
            aspect: Some(1.33),
            clickable_action: None,
            overlays: Vec::new(),
        });
    }

    let subj_name = active_subj["display_name"]
        .as_str()
        .unwrap_or("未识别")
        .to_string();
    let subj_latin = active_subj["latin_name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let verified = active_subj["verified"].as_bool().unwrap_or(false);
    let mut subj_badges = Vec::new();
    if let Some(c) = active_subj["confidence"].as_f64() {
        subj_badges.push(BadgeSpec {
            label: format!("{c:.1}%"),
            tone: if verified {
                SemanticTone::Success
            } else {
                SemanticTone::Accent
            },
        });
    }
    if verified {
        subj_badges.push(BadgeSpec {
            label: "已确认".into(),
            tone: SemanticTone::Success,
        });
    }
    children.push(UiNode::Card {
        id: "rev_active_subject".into(),
        title: format!("#{} {subj_name}", selected_idx + 1),
        subtitle: subj_latin,
        badges: subj_badges,
        clickable_action: None,
        active: true,
        children: Vec::new(),
    });

    // Top-5 AI 候选一键改判（快捷键 1-5 同步）
    let cands = active_subj["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !cands.is_empty() {
        let mut cand_items = Vec::with_capacity(cands.len());
        for (i, c) in cands.iter().take(5).enumerate() {
            let name = c["display_name"].as_str().unwrap_or("未知").to_string();
            let latin = c["latin_name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            let conf = c["confidence"].as_f64().map(|v| format!("{v:.1}%"));
            cand_items.push(ListItem {
                id: format!("rev_pick:{selected_idx}:{i}"),
                title: format!("[{}] {name}", i + 1),
                subtitle: latin,
                badge: conf,
                action_id: Some(format!("rev_pick:{selected_idx}:{i}")),
            });
        }
        children.push(UiNode::Section {
            title: "候选物种（1-5）".into(),
            collapsible: false,
            children: vec![UiNode::List {
                items: cand_items,
                empty_text: "无候选物种".into(),
            }],
        });
    }

    let delete_armed = state.review_delete_armed == Some((rel_path, selected_idx));
    children.push(UiNode::HStack {
        gap: Spacing::Xs,
        align: Align::Center,
        children: vec![
            UiNode::Button {
                id: format!("rev_confirm:{selected_idx}"),
                label: "确认 (Enter)".into(),
                variant: ButtonVariant::Primary,
                disabled: false,
            },
            UiNode::Button {
                id: "rev_open_correct".into(),
                label: "修正物种".into(),
                variant: ButtonVariant::Secondary,
                disabled: false,
            },
            UiNode::Button {
                id: format!("rev_delete:{selected_idx}"),
                label: if delete_armed {
                    "确认删除".into()
                } else {
                    "删除框".into()
                },
                variant: ButtonVariant::Danger,
                disabled: false,
            },
        ],
    });

    Ok(UiResponse {
        tree: Some(UiNode::VStack {
            gap: Spacing::Sm,
            children,
        }),
        effects: Vec::new(),
    })
}

fn load_subject_crop_cached<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    rel_path: &str,
    subject_index: u32,
) -> Option<String> {
    let key = (rel_path.to_string(), subject_index);
    if let Some((cached_key, b64)) = &state.review_crop_cache
        && cached_key == &key
    {
        return Some(b64.clone());
    }
    let resp = host
        .call(
            "host.recognition.subject_crop",
            json!({
                "rel_path": rel_path,
                "subject_index": subject_index,
                "max_edge": 256,
            }),
        )
        .ok()?;
    let b64 = resp.get("image_png_b64")?.as_str()?.to_string();
    state.review_crop_cache = Some((key, b64.clone()));
    Some(b64)
}

fn handle_subject_review_event<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    event: UiEvent,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    let UiEvent::Click { id } = event else {
        return Ok(empty_response());
    };
    if id == "rev_prev_photo" {
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "step_photo", "delta": -1 }),
        )?;
        state.review_delete_armed = None;
        return render_subject_review(host, state, ctx);
    }
    if id == "rev_next_photo" {
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "step_photo", "delta": 1 }),
        )?;
        state.review_delete_armed = None;
        return render_subject_review(host, state, ctx);
    }
    if id == "rev_prev_subj" {
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "step_subject", "delta": -1 }),
        )?;
        state.review_delete_armed = None;
        return render_subject_review(host, state, ctx);
    }
    if id == "rev_next_subj" {
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "step_subject", "delta": 1 }),
        )?;
        state.review_delete_armed = None;
        return render_subject_review(host, state, ctx);
    }
    if let Some(sp) = id.strip_prefix("rev_cluster:") {
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "cluster_species", "species_name": sp }),
        )?;
        return render_subject_review(host, state, ctx);
    }
    if let Some(si) = id
        .strip_prefix("rev_select_subj:")
        .and_then(|s| s.parse::<u32>().ok())
    {
        state.review_delete_armed = None;
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "select_subject", "subject_index": si }),
        )?;
        return render_subject_review(host, state, ctx);
    }
    if let Some(rest) = id.strip_prefix("rev_pick:") {
        let mut parts = rest.split(':');
        if let (Some(si), Some(ci)) = (
            parts.next().and_then(|s| s.parse::<u32>().ok()),
            parts.next().and_then(|s| s.parse::<usize>().ok()),
        ) {
            state.review_delete_armed = None;
            state.review_crop_cache = None;
            host.call(
                "host.recognition.mutate_subject",
                json!({
                    "op": "pick_candidate",
                    "subject_index": si,
                    "candidate_index": ci,
                }),
            )?;
            return render_subject_review(host, state, ctx);
        }
    }
    if let Some(si) = id
        .strip_prefix("rev_confirm:")
        .and_then(|s| s.parse::<u32>().ok())
    {
        state.review_delete_armed = None;
        host.call(
            "host.recognition.mutate_subject",
            json!({ "op": "confirm", "subject_index": si }),
        )?;
        return render_subject_review(host, state, ctx);
    }
    if let Some(si) = id
        .strip_prefix("rev_delete:")
        .and_then(|s| s.parse::<u32>().ok())
    {
        let rel = ctx
            .active_photo
            .as_ref()
            .map(|p| p.rel_path.clone())
            .unwrap_or_default();
        let key = (rel, si);
        if state.review_delete_armed.as_ref() == Some(&key) {
            state.review_delete_armed = None;
            state.review_crop_cache = None;
            host.call(
                "host.recognition.mutate_subject",
                json!({ "op": "delete", "subject_index": si }),
            )?;
        } else {
            state.review_delete_armed = Some(key);
        }
        return render_subject_review(host, state, ctx);
    }
    if id == "rev_open_correct" {
        reset_species_correct(state, ctx);
        return Ok(effects_only(vec![HostEffect::OpenDialog {
            dialog_id: SLOT_SPECIES_CORRECT.into(),
        }]));
    }
    Ok(empty_response())
}

// ── 4. 偏好设置页：AI 识别与性能 ──────────────────────────────────────────────

fn provider_summary(items: Option<&Value>, empty_label: &str) -> (String, SemanticTone) {
    let Some(arr) = items.and_then(Value::as_array) else {
        return (empty_label.into(), SemanticTone::Neutral);
    };
    let enabled: Vec<&str> = arr
        .iter()
        .filter(|item| item["enabled"].as_bool().unwrap_or(false))
        .filter_map(|item| item["name"].as_str())
        .collect();
    if !enabled.is_empty() {
        return (enabled.join(" / "), SemanticTone::Success);
    }
    if !arr.is_empty() {
        return (
            format!("已安装 {} 个（当前禁用）", arr.len()),
            SemanticTone::Warning,
        );
    }
    (empty_label.into(), SemanticTone::Neutral)
}

fn render_recognition_settings<H: HostRpc>(host: &mut H) -> Result<UiResponse, String> {
    let rec_state = fetch_recognition_state(host)?;
    let cfg = &rec_state["config"];
    let detection_source = cfg["detection_source"]
        .as_str()
        .unwrap_or("yolo")
        .to_string();
    let country = cfg["recognition_country"]
        .as_str()
        .unwrap_or("CN")
        .to_string();
    let region = cfg["recognition_region"].as_str().unwrap_or("").to_string();
    let classifier_mode = cfg["recognition_classifier_mode"]
        .as_str()
        .unwrap_or("auto")
        .to_string();
    let avail = ClassifierAvailability::from_rec_state(&rec_state);
    let effective_mode = avail.effective_mode(&classifier_mode);
    let tile_mode = cfg["tile_detection"].as_str().unwrap_or("auto").to_string();
    let max_subjects = cfg["recognition_max_subjects"].as_u64().unwrap_or(16) as f32;
    let review_th = cfg["recognition_review_threshold"].as_f64().unwrap_or(60.0) as f32;
    let review_gap = cfg["recognition_review_gap_threshold"]
        .as_f64()
        .unwrap_or(0.0) as f32;
    let idle_mins = cfg["recognizer_idle_unload_minutes"]
        .as_u64()
        .unwrap_or(0)
        .to_string();
    let resident = rec_state["resident"].as_bool().unwrap_or(false);
    let ram_mb = rec_state["ram_mb"].as_u64().unwrap_or(0);
    let providers = &rec_state["providers"];

    let mut region_controls = vec![UiNode::Combobox {
        id: "set_country".into(),
        label: "国家或地区".into(),
        value: country.clone(),
        placeholder: "中国 (CN)".into(),
        search_placeholder: "搜索国家或代码".into(),
        options: country_options(&rec_state),
        clearable: false,
    }];
    if country == "CN" {
        region_controls.push(UiNode::Combobox {
            id: "set_province".into(),
            label: "中国省份".into(),
            value: region,
            placeholder: "全国".into(),
            search_placeholder: "搜索省份".into(),
            options: province_options(&rec_state),
            clearable: true,
        });
    }

    let (det_text, det_tone) = provider_summary(providers.get("detectors"), "未安装主体检测插件");
    let (emb_text, emb_tone) = provider_summary(providers.get("embedders"), "未安装全物种分类插件");
    let (spec_text, spec_tone) =
        provider_summary(providers.get("specialists"), "未启用专职鸟类插件");
    let catalog_ok = providers["catalog_available"].as_bool().unwrap_or(false);

    let tree = UiNode::VStack {
        gap: Spacing::Md,
        children: vec![
            UiNode::Section {
                title: "目标检测与识别策略".into(),
                collapsible: false,
                children: vec![
                    UiNode::VStack {
                        gap: Spacing::Xs,
                        children: vec![
                            UiNode::Text {
                                value: "主体定位来源".into(),
                                style: TextStyle::Caption,
                                tone: Tone::Muted,
                            },
                            UiNode::Segmented {
                                id: "set_detection_source".into(),
                                value: detection_source,
                                options: vec![
                                    SelectOption {
                                        value: "yolo".into(),
                                        label: "全图 YOLO 检测".into(),
                                    },
                                    SelectOption {
                                        value: "focus".into(),
                                        label: "相机对焦点 ROI".into(),
                                    },
                                ],
                                disabled_options: Vec::new(),
                            },
                        ],
                    },
                    UiNode::HStack {
                        gap: Spacing::Sm,
                        align: Align::Center,
                        children: region_controls,
                    },
                    UiNode::VStack {
                        gap: Spacing::Xs,
                        children: {
                            let mut mode_children = vec![
                                UiNode::Text {
                                    value: "分类模式".into(),
                                    style: TextStyle::Caption,
                                    tone: Tone::Muted,
                                },
                                UiNode::Segmented {
                                    id: "set_classifier_mode".into(),
                                    value: effective_mode,
                                    options: classifier_mode_options(),
                                    disabled_options: avail.disabled_options(),
                                },
                            ];
                            if let Some(hint) = avail.missing_hint() {
                                mode_children.push(UiNode::Text {
                                    value: hint.into(),
                                    style: TextStyle::Caption,
                                    tone: Tone::Muted,
                                });
                            }
                            mode_children
                        },
                    },
                    UiNode::VStack {
                        gap: Spacing::Xs,
                        children: vec![
                            UiNode::Text {
                                value: "群鸟切片检测".into(),
                                style: TextStyle::Caption,
                                tone: Tone::Muted,
                            },
                            UiNode::Segmented {
                                id: "set_tile_detection".into(),
                                value: tile_mode,
                                options: vec![
                                    SelectOption {
                                        value: "auto".into(),
                                        label: "自动".into(),
                                    },
                                    SelectOption {
                                        value: "always".into(),
                                        label: "始终".into(),
                                    },
                                    SelectOption {
                                        value: "off".into(),
                                        label: "关闭".into(),
                                    },
                                ],
                                disabled_options: Vec::new(),
                            },
                        ],
                    },
                    UiNode::Slider {
                        id: "set_max_subjects".into(),
                        label: "单图主体上限（只）".into(),
                        value: max_subjects,
                        min: 1.0,
                        max: 64.0,
                        step: 1.0,
                    },
                    UiNode::Slider {
                        id: "set_review_threshold".into(),
                        label: "复核相似度阈值（%）".into(),
                        value: review_th,
                        min: 0.0,
                        max: 100.0,
                        step: 5.0,
                    },
                    UiNode::Slider {
                        id: "set_review_gap_threshold".into(),
                        label: "复核冠亚军间隔阈值（%）".into(),
                        value: review_gap,
                        min: 0.0,
                        max: 50.0,
                        step: 1.0,
                    },
                ],
            },
            UiNode::Section {
                title: "推理内存与扩展提供者".into(),
                collapsible: false,
                children: vec![
                    UiNode::HStack {
                        gap: Spacing::Sm,
                        align: Align::Center,
                        children: vec![
                            UiNode::Button {
                                id: "set_release_recognizer".into(),
                                label: if resident {
                                    if ram_mb > 0 {
                                        format!("释放识别器（约 {ram_mb} MB）")
                                    } else {
                                        "释放识别器".into()
                                    }
                                } else {
                                    "识别器未装配".into()
                                },
                                variant: ButtonVariant::Secondary,
                                disabled: !resident,
                            },
                            UiNode::Segmented {
                                id: "set_idle_unload".into(),
                                value: idle_mins,
                                options: vec![
                                    SelectOption {
                                        value: "0".into(),
                                        label: "常驻".into(),
                                    },
                                    SelectOption {
                                        value: "5".into(),
                                        label: "5 分钟".into(),
                                    },
                                    SelectOption {
                                        value: "15".into(),
                                        label: "15 分钟".into(),
                                    },
                                    SelectOption {
                                        value: "30".into(),
                                        label: "30 分钟".into(),
                                    },
                                ],
                                disabled_options: Vec::new(),
                            },
                        ],
                    },
                    UiNode::Grid {
                        columns: 2,
                        gap: Spacing::Sm,
                        children: vec![
                            UiNode::Card {
                                id: "prov_detector".into(),
                                title: "主体检测定位".into(),
                                subtitle: Some(det_text),
                                badges: vec![BadgeSpec {
                                    label: "recognize.detector".into(),
                                    tone: det_tone,
                                }],
                                clickable_action: Some("open_plugins_detectors".into()),
                                active: false,
                                children: Vec::new(),
                            },
                            UiNode::Card {
                                id: "prov_bioclip".into(),
                                title: "全物种语义识别".into(),
                                subtitle: Some(emb_text),
                                badges: vec![BadgeSpec {
                                    label: "recognize.visual_embedder".into(),
                                    tone: emb_tone,
                                }],
                                clickable_action: Some("open_plugins_bioclip".into()),
                                active: false,
                                children: Vec::new(),
                            },
                            UiNode::Card {
                                id: "prov_specialist".into(),
                                title: "专职鸟类精认".into(),
                                subtitle: Some(spec_text),
                                badges: vec![BadgeSpec {
                                    label: "recognize.specialist".into(),
                                    tone: spec_tone,
                                }],
                                clickable_action: Some("open_plugins_installed".into()),
                                active: false,
                                children: Vec::new(),
                            },
                            UiNode::Card {
                                id: "prov_catalog".into(),
                                title: "离线物种名录库".into(),
                                subtitle: Some("bird_catalog.db (SQLite)".into()),
                                badges: vec![BadgeSpec {
                                    label: if catalog_ok {
                                        "已就绪".into()
                                    } else {
                                        "未找到".into()
                                    },
                                    tone: if catalog_ok {
                                        SemanticTone::Success
                                    } else {
                                        SemanticTone::Warning
                                    },
                                }],
                                clickable_action: None,
                                active: false,
                                children: Vec::new(),
                            },
                        ],
                    },
                ],
            },
        ],
    };

    Ok(UiResponse {
        tree: Some(tree),
        effects: Vec::new(),
    })
}

fn handle_recognition_settings_event<H: HostRpc>(
    host: &mut H,
    event: UiEvent,
) -> Result<UiResponse, String> {
    match event {
        UiEvent::SelectChanged { id, value } => {
            let patch = match id.as_str() {
                "set_detection_source" => json!({ "detection_source": value }),
                "set_country" => json!({ "recognition_country": value }),
                "set_province" => json!({ "recognition_region": value }),
                "set_classifier_mode" => {
                    let rec_state = fetch_recognition_state(host)?;
                    let avail = ClassifierAvailability::from_rec_state(&rec_state);
                    if let Some(reason) = avail.disabled_reason(&value) {
                        let mut resp = render_recognition_settings(host)?;
                        resp.effects.push(HostEffect::Notify {
                            message: reason,
                            is_error: true,
                        });
                        return Ok(resp);
                    }
                    json!({ "recognition_classifier_mode": value })
                }
                "set_tile_detection" => json!({ "tile_detection": value }),
                "set_idle_unload" => {
                    let mins = value.parse::<u64>().unwrap_or(0);
                    json!({ "recognizer_idle_unload_minutes": mins })
                }
                _ => return Ok(empty_response()),
            };
            host.call("host.recognition.set_config", patch)?;
            render_recognition_settings(host)
        }
        UiEvent::SliderChanged { id, value } => {
            let patch = match id.as_str() {
                "set_max_subjects" => {
                    json!({ "recognition_max_subjects": (value.round() as u64).clamp(1, 64) })
                }
                "set_review_threshold" => {
                    json!({ "recognition_review_threshold": value.clamp(0.0, 100.0) })
                }
                "set_review_gap_threshold" => {
                    json!({ "recognition_review_gap_threshold": value.clamp(0.0, 50.0) })
                }
                _ => return Ok(empty_response()),
            };
            host.call("host.recognition.set_config", patch)?;
            render_recognition_settings(host)
        }
        UiEvent::Click { id } => match id.as_str() {
            "set_release_recognizer" => Ok(effects_only(vec![run_host_action(
                "recognition.release_recognizer",
                json!({}),
            )])),
            "open_plugins_detectors" => Ok(effects_only(vec![run_host_action(
                "recognition.open_plugins_market",
                json!({ "tab": "detectors" }),
            )])),
            "open_plugins_bioclip" => Ok(effects_only(vec![run_host_action(
                "recognition.open_plugins_market",
                json!({ "tab": "bioclip" }),
            )])),
            "open_plugins_installed" => Ok(effects_only(vec![run_host_action(
                "recognition.open_plugins_market",
                json!({ "tab": "installed" }),
            )])),
            _ => Ok(empty_response()),
        },
        _ => Ok(empty_response()),
    }
}

// ── 5. 模态弹窗：快速识图（纯内存，不写入目录库） ───────────────────────────────

fn active_selected_subject(item: &QuickIdentifyItem) -> Option<&QuickIdentifySubject> {
    item.selected_subject
        .and_then(|idx| item.subjects.iter().find(|s| s.index == idx))
        .or_else(|| item.subjects.first())
}

fn render_quick_identify<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
) -> Result<UiResponse, String> {
    let rec_state = fetch_recognition_state(host)?;
    let cfg = &rec_state["config"];
    if !state.quick_identify.initialized {
        state.quick_identify.country = cfg["recognition_country"]
            .as_str()
            .unwrap_or("CN")
            .to_string();
        state.quick_identify.region = cfg["recognition_region"].as_str().unwrap_or("").to_string();
        state.quick_identify.classifier_mode = cfg["recognition_classifier_mode"]
            .as_str()
            .unwrap_or("auto")
            .to_string();
        state.quick_identify.initialized = true;
    }

    let avail = ClassifierAvailability::from_rec_state(&rec_state);
    state.quick_identify.classifier_mode =
        avail.effective_mode(&state.quick_identify.classifier_mode);
    let qi = &state.quick_identify;
    let is_china = qi.country == "CN";
    let mut top_controls = vec![UiNode::Combobox {
        id: "quick_id_country".into(),
        label: String::new(),
        value: qi.country.clone(),
        placeholder: "中国 (CN)".into(),
        search_placeholder: "搜索国家或地区".into(),
        options: country_options(&rec_state),
        clearable: false,
    }];
    if is_china {
        top_controls.push(UiNode::Combobox {
            id: "quick_id_province".into(),
            label: String::new(),
            value: qi.region.clone(),
            placeholder: "全国".into(),
            search_placeholder: "搜索省份".into(),
            options: province_options(&rec_state),
            clearable: true,
        });
    }
    top_controls.push(UiNode::Segmented {
        id: "quick_id_mode".into(),
        value: qi.classifier_mode.clone(),
        options: classifier_mode_options(),
        disabled_options: avail.disabled_options(),
    });

    let body = if let Some(active) = qi.active() {
        let selected_subj = active_selected_subject(active);
        let selected_idx = selected_subj.map(|s| s.index);
        let overlays: Vec<ImageOverlayBox> = if !qi.show_bbox {
            Vec::new()
        } else if !active.subjects.is_empty() {
            active
                .subjects
                .iter()
                .filter_map(|s| {
                    let bbox = s.bbox?;
                    let recognized_name = s.display_name.trim();
                    let is_unrecognized = recognized_name.is_empty()
                        || recognized_name == "未识别"
                        || recognized_name == "<未识别>";
                    let tone = if is_unrecognized {
                        SemanticTone::Neutral
                    } else if s.confidence.is_none_or(|c| c < 70.0) {
                        SemanticTone::Warning
                    } else {
                        SemanticTone::Success
                    };
                    Some(ImageOverlayBox {
                        bbox,
                        label: format!("#{}", s.index + 1),
                        caption: (!is_unrecognized).then(|| recognized_name.to_string()),
                        active: selected_idx == Some(s.index),
                        tone,
                        action_id: Some(format!("quick_id_select_subj:{}", s.index)),
                    })
                })
                .collect()
        } else if let Some(bbox) = active.bbox {
            vec![ImageOverlayBox {
                bbox,
                label: "#1".into(),
                caption: active.taxon_name.clone(),
                active: true,
                tone: SemanticTone::Accent,
                action_id: None,
            }]
        } else {
            Vec::new()
        };

        let b64 = if !qi.show_bbox || !overlays.is_empty() {
            active.image_png_b64.clone()
        } else if !active.annotated_png_b64.is_empty() {
            active.annotated_png_b64.clone()
        } else {
            active.image_png_b64.clone()
        };
        let mut left_children = vec![
            UiNode::HStack {
                gap: Spacing::Xs,
                align: Align::Center,
                children: vec![
                    UiNode::Button {
                        id: "quick_id_pick_btn".into(),
                        label: "更换图片".into(),
                        variant: ButtonVariant::Secondary,
                        disabled: qi.running,
                    },
                    UiNode::Button {
                        id: "quick_id_paste_btn".into(),
                        label: "粘贴剪贴板".into(),
                        variant: ButtonVariant::Secondary,
                        disabled: qi.running,
                    },
                    UiNode::Button {
                        id: "quick_id_copy_result".into(),
                        label: "复制结果".into(),
                        variant: ButtonVariant::Secondary,
                        disabled: active.taxon_name.is_none() && selected_subj.is_none(),
                    },
                ],
            },
            UiNode::Toggle {
                id: "quick_id_show_bbox".into(),
                label: "检测框".into(),
                checked: qi.show_bbox,
            },
            UiNode::Image {
                source: ImageSource::Base64Png { data: b64 },
                aspect: Some(
                    (active.width.max(1) as f32 / active.height.max(1) as f32).clamp(0.5, 2.2),
                ),
                clickable_action: None,
                overlays,
            },
            UiNode::HStack {
                gap: Spacing::Sm,
                align: Align::Center,
                children: vec![
                    UiNode::Text {
                        value: active.display_name.clone(),
                        style: TextStyle::Caption,
                        tone: Tone::Muted,
                    },
                    UiNode::Badge {
                        label: active.region_display.clone(),
                        tone: SemanticTone::Neutral,
                    },
                ],
            },
        ];

        if qi.entries.len() > 1 {
            let hist_items: Vec<ListItem> = qi
                .entries
                .iter()
                .map(|e| ListItem {
                    id: format!("quick_id_hist:{}", e.id),
                    title: e.display_name.clone(),
                    subtitle: e.taxon_name.clone(),
                    badge: e.confidence.map(|c| format!("{c:.0}%")),
                    action_id: Some(format!("quick_id_hist:{}", e.id)),
                })
                .collect();
            left_children.push(UiNode::Section {
                title: format!("本次会话历史 ({})", qi.entries.len()),
                collapsible: true,
                children: vec![UiNode::List {
                    items: hist_items,
                    empty_text: "暂无历史".into(),
                }],
            });
        }

        let mut right_children = Vec::new();
        if let Some(sel) = selected_subj {
            right_children.push(UiNode::Card {
                id: "quick_id_primary_card".into(),
                title: format!("#{} {}", sel.index + 1, sel.display_name),
                subtitle: (!sel.latin_name.trim().is_empty()).then(|| sel.latin_name.clone()),
                badges: sel
                    .confidence
                    .map(|c| {
                        vec![BadgeSpec {
                            label: format!("{c:.1}%"),
                            tone: SemanticTone::Success,
                        }]
                    })
                    .unwrap_or_default(),
                clickable_action: None,
                active: true,
                children: Vec::new(),
            });
        } else {
            right_children.push(UiNode::Card {
                id: "quick_id_primary_card".into(),
                title: active
                    .taxon_name
                    .clone()
                    .unwrap_or_else(|| "未检出物种".into()),
                subtitle: active.latin_name.clone(),
                badges: active
                    .confidence
                    .map(|c| {
                        vec![BadgeSpec {
                            label: format!("{c:.1}%"),
                            tone: SemanticTone::Success,
                        }]
                    })
                    .unwrap_or_default(),
                clickable_action: None,
                active: true,
                children: Vec::new(),
            });
        }
        if !active.subjects.is_empty() {
            let subj_cards: Vec<UiNode> = active
                .subjects
                .iter()
                .map(|s| {
                    let cands: String = s
                        .candidates
                        .iter()
                        .take(3)
                        .map(|c| match c.confidence {
                            Some(cf) => format!("{} {cf:.0}%", c.display_name),
                            None => c.display_name.clone(),
                        })
                        .collect::<Vec<_>>()
                        .join(" / ");
                    let is_selected = selected_idx == Some(s.index);
                    UiNode::Card {
                        id: format!("quick_subj_{}", s.index),
                        title: format!("#{} {}", s.index + 1, s.display_name),
                        subtitle: (!cands.is_empty()).then_some(cands),
                        badges: s
                            .confidence
                            .map(|c| {
                                vec![BadgeSpec {
                                    label: format!("{c:.1}%"),
                                    tone: if is_selected {
                                        SemanticTone::Accent
                                    } else {
                                        SemanticTone::Neutral
                                    },
                                }]
                            })
                            .unwrap_or_default(),
                        clickable_action: Some(format!("quick_id_select_subj:{}", s.index)),
                        active: is_selected,
                        children: Vec::new(),
                    }
                })
                .collect();
            right_children.push(UiNode::Section {
                title: format!("主体明细 ({})", active.subjects.len()),
                collapsible: false,
                children: vec![UiNode::VStack {
                    gap: Spacing::Xs,
                    children: subj_cards,
                }],
            });
        }

        UiNode::Split {
            ratio: 0.64,
            left: Box::new(UiNode::VStack {
                gap: Spacing::Sm,
                children: left_children,
            }),
            right: Box::new(UiNode::ScrollArea {
                max_height: Some(620.0),
                child: Box::new(UiNode::VStack {
                    gap: Spacing::Sm,
                    children: right_children,
                }),
            }),
        }
    } else if qi.running {
        UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::Progress {
                    value: None,
                    label: Some(
                        qi.running_label
                            .clone()
                            .unwrap_or_else(|| "正在识别图片…".into()),
                    ),
                },
                UiNode::Text {
                    value: "正在后台解码与模型推理，界面保持响应".into(),
                    style: TextStyle::Caption,
                    tone: Tone::Muted,
                },
            ],
        }
    } else {
        UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::EmptyState {
                    icon: Some("scan".into()),
                    title: "选择或按 Ctrl+V 粘贴图片".into(),
                    description: Some("支持 JPEG / PNG / RAW，纯内存识别不写入图库".into()),
                    action: Some(EmptyStateAction {
                        id: "quick_id_pick_btn".into(),
                        label: "选择本地图片".into(),
                        variant: ButtonVariant::Primary,
                    }),
                },
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Text {
                            value: "也可从剪贴板直接导入".into(),
                            style: TextStyle::Caption,
                            tone: Tone::Muted,
                        },
                        UiNode::Button {
                            id: "quick_id_paste_btn".into(),
                            label: "粘贴剪贴板图片".into(),
                            variant: ButtonVariant::Secondary,
                            disabled: false,
                        },
                    ],
                },
            ],
        }
    };

    let mut stack = vec![
        UiNode::HStack {
            gap: Spacing::Sm,
            align: Align::Center,
            children: top_controls,
        },
        UiNode::Divider,
    ];
    if qi.running && qi.active().is_some() {
        stack.push(UiNode::Progress {
            value: None,
            label: Some(
                qi.running_label
                    .clone()
                    .unwrap_or_else(|| "正在重新识别…".into()),
            ),
        });
    }
    if let Some(err) = &state.quick_identify.last_error {
        stack.push(UiNode::Text {
            value: err.clone(),
            style: TextStyle::Caption,
            tone: Tone::Danger,
        });
    }
    stack.push(body);

    Ok(UiResponse {
        tree: Some(UiNode::VStack {
            gap: Spacing::Sm,
            children: stack,
        }),
        effects: Vec::new(),
    })
}

fn quick_id_display_name(source: &str, path: Option<&str>) -> String {
    if source == "clipboard" {
        return "剪贴板图片".to_string();
    }
    path.and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "图片样本".to_string())
}

fn enqueue_quick_identify(
    state: &mut WorkbenchState,
    source: &str,
    path: Option<String>,
) -> Vec<HostEffect> {
    let display_name = quick_id_display_name(source, path.as_deref());
    let qi = &mut state.quick_identify;
    qi.request_seq = qi.request_seq.wrapping_add(1);
    let seq = qi.request_seq;
    qi.running = true;
    qi.running_label = Some(format!("正在识别 {display_name}…"));
    qi.last_error = None;
    qi.pending_job = Some(super::PendingQuickIdRequest {
        seq,
        source: source.to_string(),
        path,
        display_name: display_name.clone(),
        country: qi.country.clone(),
        region: qi.region.clone(),
        classifier_mode: qi.classifier_mode.clone(),
    });

    if qi.job_active
        && !qi.job_started
        && qi
            .job_dispatched_at
            .is_some_and(|t| t.elapsed() > std::time::Duration::from_secs(15))
    {
        qi.job_active = false;
    }

    if !qi.job_active {
        qi.job_active = true;
        qi.job_started = false;
        qi.job_dispatched_at = Some(std::time::Instant::now());
        vec![HostEffect::StartBackgroundJob {
            job_id: super::JOB_QUICK_IDENTIFY.to_string(),
            label: format!("快速识图：{display_name}"),
            progress: None,
            cancellable: false,
        }]
    } else {
        Vec::new()
    }
}

fn handle_quick_identify_event<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    event: UiEvent,
) -> Result<UiResponse, String> {
    match event {
        UiEvent::Click { id } => {
            if id == "quick_id_pick_btn" {
                if state.quick_identify.running {
                    return render_quick_identify(host, state);
                }
                return Ok(effects_only(vec![run_host_action(
                    "dialog.pick_files",
                    json!({ "mode": "image", "target_id": "quick_id_pick_file" }),
                )]));
            }
            if id == "quick_id_paste_btn" || id == "paste_clipboard" {
                if state.quick_identify.running {
                    return render_quick_identify(host, state);
                }
                let effects = enqueue_quick_identify(state, "clipboard", None);
                let mut resp = render_quick_identify(host, state)?;
                resp.effects.extend(effects);
                return Ok(resp);
            }
            if id == "quick_id_copy_result" {
                if let Some(active) = state.quick_identify.active() {
                    let sel = active_selected_subject(active).filter(|s| {
                        let name = s.display_name.trim();
                        !name.is_empty() && name != "未识别" && name != "<未识别>"
                    });
                    let text = if let Some(s) = sel {
                        match (!s.latin_name.trim().is_empty(), s.confidence) {
                            (true, Some(conf)) => {
                                format!("{} ({}) {conf:.1}%", s.display_name, s.latin_name)
                            }
                            (true, None) => format!("{} ({})", s.display_name, s.latin_name),
                            (false, Some(conf)) => format!("{} {conf:.1}%", s.display_name),
                            (false, None) => s.display_name.clone(),
                        }
                    } else {
                        match (&active.taxon_name, &active.latin_name, active.confidence) {
                            (Some(zh), Some(lat), Some(conf)) => {
                                format!("{zh} ({lat}) {conf:.1}%")
                            }
                            (Some(zh), _, Some(conf)) => format!("{zh} {conf:.1}%"),
                            (Some(zh), _, None) => zh.clone(),
                            _ => active.display_name.clone(),
                        }
                    };
                    return Ok(effects_only(vec![run_host_action(
                        "clipboard.copy_text",
                        json!({ "text": text }),
                    )]));
                }
                return Ok(empty_response());
            }
            if let Some(raw) = id.strip_prefix("quick_id_select_subj:")
                && let Ok(subj_idx) = raw.parse::<u32>()
            {
                let active_id = state.quick_identify.active_id;
                if let Some(item) = state
                    .quick_identify
                    .entries
                    .iter_mut()
                    .find(|e| active_id.is_none_or(|id| e.id == id))
                    && item.subjects.iter().any(|s| s.index == subj_idx)
                {
                    item.selected_subject = Some(subj_idx);
                }
                return render_quick_identify(host, state);
            }
            if let Some(raw) = id.strip_prefix("quick_id_hist:")
                && let Ok(hist_id) = raw.parse::<u64>()
            {
                state.quick_identify.active_id = Some(hist_id);
                return render_quick_identify(host, state);
            }
            Ok(empty_response())
        }
        UiEvent::TextSubmitted { id, value } if id == "quick_id_pick_file" => {
            let effects = if !value.trim().is_empty() {
                enqueue_quick_identify(state, "file", Some(value))
            } else {
                Vec::new()
            };
            let mut resp = render_quick_identify(host, state)?;
            resp.effects.extend(effects);
            Ok(resp)
        }
        UiEvent::SelectChanged { id, value } => {
            match id.as_str() {
                "quick_id_country" => {
                    if state.quick_identify.country != value {
                        state.quick_identify.country = value;
                        if state.quick_identify.country != "CN" {
                            state.quick_identify.region.clear();
                        }
                    }
                }
                "quick_id_province" => state.quick_identify.region = value,
                "quick_id_mode" => {
                    let rec_state = fetch_recognition_state(host)?;
                    let avail = ClassifierAvailability::from_rec_state(&rec_state);
                    if let Some(reason) = avail.disabled_reason(&value) {
                        let mut resp = render_quick_identify(host, state)?;
                        resp.effects.push(HostEffect::Notify {
                            message: reason,
                            is_error: true,
                        });
                        return Ok(resp);
                    }
                    state.quick_identify.classifier_mode = value;
                }
                _ => return Ok(empty_response()),
            }
            let queued_source = state
                .quick_identify
                .pending_job
                .as_ref()
                .map(|p| (p.source.clone(), p.path.clone()))
                .or_else(|| {
                    state.quick_identify.active().and_then(|e| {
                        e.source_path
                            .as_ref()
                            .map(|p| ("file".to_string(), Some(p.clone())))
                    })
                });
            let effects = if let Some((src, path)) = queued_source {
                enqueue_quick_identify(state, &src, path)
            } else {
                Vec::new()
            };
            let mut resp = render_quick_identify(host, state)?;
            resp.effects.extend(effects);
            Ok(resp)
        }
        UiEvent::ToggleChanged { id, checked } if id == "quick_id_show_bbox" => {
            state.quick_identify.show_bbox = checked;
            render_quick_identify(host, state)
        }
        _ => Ok(empty_response()),
    }
}

// ── 6. 模态弹窗：手动物种修正 ────────────────────────────────────────────────

fn render_species_correct<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    _ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    let rec_state = fetch_recognition_state(host)?;
    let Some(photo) = rec_state.get("active_photo").filter(|v| !v.is_null()) else {
        return Ok(UiResponse {
            tree: Some(UiNode::EmptyState {
                icon: Some("book".into()),
                title: "未选中照片".into(),
                description: None,
                action: None,
            }),
            effects: Vec::new(),
        });
    };

    let rel_path = photo["rel_path"].as_str().unwrap_or("").to_string();
    if state.species_correct_photo.as_deref() != Some(rel_path.as_str()) {
        state.species_correct_photo = Some(rel_path);
        state.species_correct_query.clear();
        state.species_correct_latin.clear();
        state.species_correct_results.clear();
        state.species_correct_results_query.clear();
        state.species_correct_selected = 0;
    }

    let subjects = photo["subjects"].as_array().cloned().unwrap_or_default();
    let target_subj = rec_state["selected_subject_index"]
        .as_u64()
        .map(|n| n as u32)
        .filter(|idx| {
            subjects
                .iter()
                .any(|s| s["index"].as_u64() == Some(*idx as u64))
        })
        .or_else(|| {
            subjects
                .first()
                .and_then(|s| s["index"].as_u64())
                .map(|n| n as u32)
        });
    let active_subj = target_subj.and_then(|idx| {
        subjects
            .iter()
            .find(|s| s["index"].as_u64() == Some(idx as u64))
    });

    let cur_name = active_subj
        .and_then(|s| s["display_name"].as_str())
        .or_else(|| photo["taxon_name"].as_str())
        .unwrap_or("未识别")
        .to_string();
    let cur_latin = active_subj
        .and_then(|s| s["latin_name"].as_str())
        .or_else(|| photo["latin_name"].as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);

    let mut children = Vec::new();
    children.push(UiNode::Card {
        id: "sc_current".into(),
        title: format!("当前物种：{cur_name}"),
        subtitle: cur_latin,
        badges: Vec::new(),
        clickable_action: None,
        active: false,
        children: Vec::new(),
    });

    if subjects.len() > 1 {
        let subj_btns: Vec<UiNode> = subjects
            .iter()
            .filter_map(|s| {
                let idx = s["index"].as_u64()? as u32;
                let name = s["display_name"].as_str().unwrap_or("主体");
                Some(UiNode::Button {
                    id: format!("sc_select_subj:{idx}"),
                    label: format!("#{} {name}", idx + 1),
                    variant: if target_subj == Some(idx) {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    disabled: false,
                })
            })
            .collect();
        children.push(UiNode::HStack {
            gap: Spacing::Xs,
            align: Align::Center,
            children: subj_btns,
        });
    }

    if let Some(subj) = active_subj
        && let Some(cands) = subj["candidates"].as_array()
        && !cands.is_empty()
    {
        let idx = target_subj.unwrap_or(0);
        let chips: Vec<UiNode> = cands
            .iter()
            .take(5)
            .enumerate()
            .map(|(ci, c)| {
                let name = c["display_name"].as_str().unwrap_or("候选");
                let label = match c["confidence"].as_f64() {
                    Some(cf) => format!("{name} {cf:.0}%"),
                    None => name.to_string(),
                };
                UiNode::Button {
                    id: format!("sc_pick_cand:{idx}:{ci}"),
                    label,
                    variant: ButtonVariant::Secondary,
                    disabled: false,
                }
            })
            .collect();
        children.push(UiNode::HStack {
            gap: Spacing::Xs,
            align: Align::Center,
            children: chips,
        });
    }

    children.push(UiNode::TextInput {
        id: "sc_query".into(),
        placeholder: "搜索物种中文名 / 拉丁学名 / 拼音首字母，或自由输入非鸟生物".into(),
        value: state.species_correct_query.clone(),
        secret: false,
    });
    children.push(UiNode::TextInput {
        id: "sc_latin".into(),
        placeholder: "可选：自定义非鸟物种拉丁学名".into(),
        value: state.species_correct_latin.clone(),
        secret: false,
    });

    let result_items: Vec<ListItem> = state
        .species_correct_results
        .iter()
        .enumerate()
        .map(|(i, hit)| ListItem {
            id: format!("sc_pick_result:{i}"),
            title: hit.display_name.clone(),
            subtitle: (!hit.latin_name.trim().is_empty()).then(|| hit.latin_name.clone()),
            badge: (i == state.species_correct_selected).then(|| "已选".into()),
            action_id: Some(format!("sc_pick_result:{i}")),
        })
        .collect();
    let empty_text = if state.species_correct_query.trim().is_empty() {
        "输入关键词检索离线物种名录（支持拼音首字母如 bld / blfc）".into()
    } else {
        format!(
            "名录未命中，点击「保存自定义物种」写入「{}」",
            state.species_correct_query.trim()
        )
    };
    children.push(UiNode::ScrollArea {
        max_height: Some(240.0),
        child: Box::new(UiNode::List {
            items: result_items,
            empty_text,
        }),
    });

    let can_confirm =
        !state.species_correct_results.is_empty() || !state.species_correct_query.trim().is_empty();
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Button {
                id: "sc_cancel".into(),
                label: "取消".into(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
            UiNode::Button {
                id: "sc_confirm".into(),
                label: if state.species_correct_results.is_empty()
                    && !state.species_correct_query.trim().is_empty()
                {
                    "保存自定义物种".into()
                } else {
                    "确认修正".into()
                },
                variant: ButtonVariant::Primary,
                disabled: !can_confirm,
            },
        ],
    });

    Ok(UiResponse {
        tree: Some(UiNode::VStack {
            gap: Spacing::Sm,
            children,
        }),
        effects: Vec::new(),
    })
}

fn sync_catalog_results<H: HostRpc>(host: &mut H, state: &mut WorkbenchState, query: &str) {
    let trimmed = query.trim();
    state.species_correct_query = query.to_string();
    if trimmed.is_empty() {
        state.species_correct_results.clear();
        state.species_correct_results_query.clear();
        state.species_correct_selected = 0;
        return;
    }
    if state.species_correct_results_query.trim() == trimmed {
        return;
    }
    if let Ok(resp) = host.call(
        "host.catalog.search",
        json!({ "query": trimmed, "limit": 24 }),
    ) && let Some(arr) = resp.get("results").and_then(Value::as_array)
    {
        state.species_correct_results = arr
            .iter()
            .filter_map(|v| {
                Some(super::CatalogHit {
                    taxon_id: v["taxon_id"].as_i64(),
                    display_name: v["display_name"].as_str()?.to_string(),
                    cn_name: v["cn_name"].as_str().unwrap_or("").to_string(),
                    latin_name: v["latin_name"].as_str().unwrap_or("").to_string(),
                    cn_level: v["cn_level"].as_str().unwrap_or("Species").to_string(),
                    ranks: v["ranks"]
                        .as_array()
                        .map(|r| {
                            r.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
            })
            .collect();
        state.species_correct_results_query = trimmed.to_string();
        state.species_correct_selected = 0;
    }
}

fn submit_species_correct<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    ctx: &UiContextSnapshot,
    selected_idx: Option<usize>,
) -> Result<UiResponse, String> {
    let q = state.species_correct_query.clone();
    sync_catalog_results(host, state, &q);

    let hit_idx = selected_idx.unwrap_or(state.species_correct_selected);
    let subject_index = ctx.selected_subject_index;
    let payload = if let Some(hit) = state.species_correct_results.get(hit_idx) {
        json!({
            "op": "set_manual_taxon",
            "subject_index": subject_index,
            "species_name": if hit.cn_name.is_empty() { &hit.display_name } else { &hit.cn_name },
            "latin_name": hit.latin_name,
            "taxon_id": hit.taxon_id,
            "cn_level": hit.cn_level,
            "ranks": hit.ranks,
        })
    } else if !q.trim().is_empty() {
        json!({
            "op": "set_manual_taxon",
            "subject_index": subject_index,
            "species_name": q.trim(),
            "latin_name": state.species_correct_latin.trim(),
        })
    } else {
        return Ok(effects_only(vec![HostEffect::Notify {
            message: "请输入物种名称或从检索结果中选择".into(),
            is_error: true,
        }]));
    };

    host.call("host.recognition.mutate_subject", payload)?;
    Ok(effects_only(vec![HostEffect::CloseDialog]))
}

fn handle_species_correct_event<H: HostRpc>(
    host: &mut H,
    state: &mut WorkbenchState,
    event: UiEvent,
    ctx: &UiContextSnapshot,
) -> Result<UiResponse, String> {
    match event {
        UiEvent::TextChanged { id, value } => {
            if id == "sc_query" {
                sync_catalog_results(host, state, &value);
                return render_species_correct(host, state, ctx);
            }
            if id == "sc_latin" {
                state.species_correct_latin = value;
                return Ok(empty_response());
            }
            Ok(empty_response())
        }
        UiEvent::TextSubmitted { id, value } => {
            if id == "sc_query" {
                sync_catalog_results(host, state, &value);
                return submit_species_correct(host, state, ctx, None);
            }
            if id == "sc_latin" {
                state.species_correct_latin = value;
                return submit_species_correct(host, state, ctx, None);
            }
            Ok(empty_response())
        }
        UiEvent::Click { id } => {
            if id == "sc_cancel" {
                return Ok(effects_only(vec![HostEffect::CloseDialog]));
            }
            if id == "sc_confirm" {
                return submit_species_correct(host, state, ctx, None);
            }
            if let Some(raw) = id.strip_prefix("sc_select_subj:")
                && let Ok(si) = raw.parse::<u32>()
            {
                host.call(
                    "host.recognition.mutate_subject",
                    json!({ "op": "select_subject", "subject_index": si }),
                )?;
                return render_species_correct(host, state, ctx);
            }
            if let Some(rest) = id.strip_prefix("sc_pick_cand:") {
                let mut parts = rest.split(':');
                if let (Some(si), Some(ci)) = (
                    parts.next().and_then(|s| s.parse::<u32>().ok()),
                    parts.next().and_then(|s| s.parse::<usize>().ok()),
                ) {
                    host.call(
                        "host.recognition.mutate_subject",
                        json!({
                            "op": "pick_candidate",
                            "subject_index": si,
                            "candidate_index": ci,
                        }),
                    )?;
                    return Ok(effects_only(vec![HostEffect::CloseDialog]));
                }
            }
            if let Some(raw) = id.strip_prefix("sc_pick_result:")
                && let Ok(ri) = raw.parse::<usize>()
            {
                state.species_correct_selected = ri;
                return submit_species_correct(host, state, ctx, Some(ri));
            }
            Ok(empty_response())
        }
        _ => Ok(empty_response()),
    }
}
