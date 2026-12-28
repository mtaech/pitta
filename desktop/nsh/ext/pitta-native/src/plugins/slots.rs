//! 插件槽位渲染、确定性回退 UI 树、熔断器管理与事件分发。

use nsh_core::JsonValue;
use photo_plugin::{
    Align, BadgeSpec, ButtonVariant, HostEffect, SelectOption, SemanticTone, Spacing, TextStyle,
    Tone, UiContextSnapshot, UiEvent, UiNode, UiRenderOutcome,
};

use crate::state::with_store;

use super::catalog::{
    PluginSpec, canonical_namespace, error_obj, find_plugin, parse_permissions, permission_str,
};
use super::effects::{apply_checked_effects_with_slot, effects_for_event};
use super::runtime_state::{CIRCUIT_BREAKER_THRESHOLD, PluginHostState, with_plugin_state};

/// 记录一次槽位渲染/事件失败；达到阈值时返回 `true`（熔断器已打开）。
#[allow(dead_code)]
pub fn record_slot_failure(plugin_id: &str, slot_id: &str, error: impl Into<String>) -> bool {
    let ns = canonical_namespace(plugin_id);
    with_plugin_state(|st| st.record_failure(&ns, slot_id, error.into()))
}

/// 重置指定插件槽位的熔断器状态（支持官方与动态发现的第三方外部插件）。
pub fn reset_circuit_json(plugin_id: &str, slot_id: &str) -> JsonValue {
    if let Some(spec) = find_plugin(plugin_id) {
        with_plugin_state(|st| st.reset_circuit(spec.legacy_id, slot_id));
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert("pluginId".into(), JsonValue::from(spec.id));
        out.insert("slotId".into(), JsonValue::from(slot_id));
        out.insert("circuitOpen".into(), JsonValue::from(false));
        return JsonValue::Object(out);
    }
    let found = with_plugin_state(|st| {
        let installed = st.installed_external_by_id(plugin_id)?;
        let real_id = installed.manifest.id.clone();
        st.reset_circuit(&real_id, slot_id);
        st.ensure_runtime().clear_fault(&real_id);
        Some(real_id)
    });
    let Some(real_id) = found else {
        return error_obj(format!("未知插件: {plugin_id}"));
    };
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(real_id.as_str()));
    out.insert("slotId".into(), JsonValue::from(slot_id));
    out.insert("circuitOpen".into(), JsonValue::from(false));
    JsonValue::Object(out)
}

/// 为标准槽位和通用 worker 槽位构造确定性 `UiNode` 回退树。
pub fn build_slot_node(spec: &PluginSpec, slot_id: &str) -> UiNode {
    match slot_id {
        "quick_identify" => UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Text {
                            value: "快速识图".to_owned(),
                            style: TextStyle::Title,
                            tone: Tone::Primary,
                        },
                        UiNode::Badge {
                            label: "就绪".to_owned(),
                            tone: SemanticTone::Info,
                        },
                    ],
                },
                UiNode::Text {
                    value: "对当前照片运行轻量物种识别（未安装本地权重时返回降级提示）。".to_owned(),
                    style: TextStyle::Caption,
                    tone: Tone::Secondary,
                },
                UiNode::List {
                    items: vec![],
                    empty_text: "暂无识别候选，请点击开始识别。".to_owned(),
                },
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Button {
                            id: "identify".to_owned(),
                            label: "开始识别".to_owned(),
                            variant: ButtonVariant::Primary,
                            disabled: false,
                        },
                        UiNode::Button {
                            id: "close".to_owned(),
                            label: "关闭".to_owned(),
                            variant: ButtonVariant::Ghost,
                            disabled: false,
                        },
                    ],
                },
            ],
        },
        "species_correct" => UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::Text {
                    value: "修正物种".to_owned(),
                    style: TextStyle::Title,
                    tone: Tone::Primary,
                },
                UiNode::TextInput {
                    id: "species_query".to_owned(),
                    placeholder: "搜索中文名或学名".to_owned(),
                    value: String::new(),
                    secret: false,
                },
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Button {
                            id: "apply_species".to_owned(),
                            label: "应用修正".to_owned(),
                            variant: ButtonVariant::Primary,
                            disabled: false,
                        },
                        UiNode::Button {
                            id: "cancel".to_owned(),
                            label: "取消".to_owned(),
                            variant: ButtonVariant::Secondary,
                            disabled: false,
                        },
                    ],
                },
            ],
        },
        "subject_review" => UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Text {
                            value: "主体校核".to_owned(),
                            style: TextStyle::Title,
                            tone: Tone::Primary,
                        },
                        UiNode::Badge {
                            label: "复核队列".to_owned(),
                            tone: SemanticTone::Warning,
                        },
                    ],
                },
                UiNode::List {
                    items: vec![],
                    empty_text: "当前照片暂无待校核主体。".to_owned(),
                },
                UiNode::HStack {
                    gap: Spacing::Sm,
                    align: Align::Center,
                    children: vec![
                        UiNode::Button {
                            id: "confirm_subject".to_owned(),
                            label: "确认主体".to_owned(),
                            variant: ButtonVariant::Primary,
                            disabled: false,
                        },
                        UiNode::Button {
                            id: "delete_subject".to_owned(),
                            label: "删除主体".to_owned(),
                            variant: ButtonVariant::Danger,
                            disabled: false,
                        },
                    ],
                },
            ],
        },
        "media_info" => UiNode::Section {
            title: "媒体信息".to_owned(),
            collapsible: true,
            children: vec![
                UiNode::KeyValue {
                    label: "插件".to_owned(),
                    value: spec.name.to_owned(),
                    mono: false,
                },
                UiNode::KeyValue {
                    label: "状态".to_owned(),
                    value: "就绪".to_owned(),
                    mono: false,
                },
            ],
        },
        "audio_spectrogram" => UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::Text {
                    value: "声纹与媒体".to_owned(),
                    style: TextStyle::Title,
                    tone: Tone::Primary,
                },
                UiNode::Text {
                    value: "选择音频文件后可触发鸟鸣声纹分析。".to_owned(),
                    style: TextStyle::Caption,
                    tone: Tone::Secondary,
                },
                UiNode::Button {
                    id: "audio_recognize".to_owned(),
                    label: "识别鸟鸣".to_owned(),
                    variant: ButtonVariant::Secondary,
                    disabled: false,
                },
            ],
        },
        "recognition_card" => UiNode::Card {
            id: "recognition_card".to_owned(),
            title: "识别结果".to_owned(),
            subtitle: Some("当前照片物种与复核状态".to_owned()),
            badges: vec![BadgeSpec {
                label: "扩展视图".to_owned(),
                tone: SemanticTone::Info,
            }],
            clickable_action: None,
            active: false,
            children: vec![
                UiNode::KeyValue {
                    label: "识别工作台".to_owned(),
                    value: spec.version.to_owned(),
                    mono: true,
                },
                UiNode::Button {
                    id: "open_settings".to_owned(),
                    label: "识别设置".to_owned(),
                    variant: ButtonVariant::Ghost,
                    disabled: false,
                },
            ],
        },
        "recognition_settings" => UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::Text {
                    value: "识别设置".to_owned(),
                    style: TextStyle::Title,
                    tone: Tone::Primary,
                },
                UiNode::Toggle {
                    id: "auto_review".to_owned(),
                    label: "低置信度自动进入复核队列".to_owned(),
                    checked: true,
                },
                UiNode::Slider {
                    id: "confidence_threshold".to_owned(),
                    label: "复核置信度阈值".to_owned(),
                    value: 80.0,
                    min: 40.0,
                    max: 99.0,
                    step: 1.0,
                },
                UiNode::Button {
                    id: "open_plugins".to_owned(),
                    label: "管理模型插件".to_owned(),
                    variant: ButtonVariant::Secondary,
                    disabled: false,
                },
            ],
        },
        "recognition_status" => UiNode::HStack {
            gap: Spacing::Xs,
            align: Align::Center,
            children: vec![
                UiNode::Badge {
                    label: "识别就绪".to_owned(),
                    tone: SemanticTone::Success,
                },
                UiNode::Text {
                    value: spec.name.to_owned(),
                    style: TextStyle::Caption,
                    tone: Tone::Secondary,
                },
            ],
        },
        "recognize_options" => UiNode::VStack {
            gap: Spacing::Sm,
            children: vec![
                UiNode::Text {
                    value: "识别选项".to_owned(),
                    style: TextStyle::Title,
                    tone: Tone::Primary,
                },
                UiNode::Select {
                    id: "provider".to_owned(),
                    label: "识别模型".to_owned(),
                    value: "auto".to_owned(),
                    options: vec![
                        SelectOption {
                            value: "auto".to_owned(),
                            label: "自动选择".to_owned(),
                        },
                        SelectOption {
                            value: "pitta.classifier.birdtrace".to_owned(),
                            label: "BirdTrace 鸟类专精".to_owned(),
                        },
                        SelectOption {
                            value: "pitta.classifier.bioclip25".to_owned(),
                            label: "BioCLIP 2.5 全物种".to_owned(),
                        },
                    ],
                },
                UiNode::Toggle {
                    id: "overwrite_verified".to_owned(),
                    label: "覆盖已人工确认结果".to_owned(),
                    checked: false,
                },
                UiNode::Button {
                    id: "identify".to_owned(),
                    label: "运行识别".to_owned(),
                    variant: ButtonVariant::Primary,
                    disabled: false,
                },
            ],
        },
        _ => {
            if spec.kind == "extension_worker" {
                build_uninstalled_worker_node(spec, slot_id)
            } else {
                UiNode::Card {
                    id: format!("{}:{slot_id}", spec.legacy_id),
                    title: spec.name.to_owned(),
                    subtitle: Some(format!("扩展槽位：{slot_id}")),
                    badges: vec![BadgeSpec {
                        label: spec.kind.to_owned(),
                        tone: SemanticTone::Info,
                    }],
                    clickable_action: None,
                    active: false,
                    children: vec![
                        UiNode::Text {
                            value: spec.summary.to_owned(),
                            style: TextStyle::Caption,
                            tone: Tone::Secondary,
                        },
                        UiNode::KeyValue {
                            label: "插件 ID".to_owned(),
                            value: spec.legacy_id.to_owned(),
                            mono: true,
                        },
                    ],
                }
            }
        }
    }
}

fn build_uninstalled_worker_node(spec: &PluginSpec, slot_id: &str) -> UiNode {
    UiNode::Card {
        id: format!("{}:{slot_id}:uninstalled", spec.legacy_id),
        title: spec.name.to_owned(),
        subtitle: None,
        badges: vec![BadgeSpec {
            label: "未安装组件".to_owned(),
            tone: SemanticTone::Warning,
        }],
        clickable_action: None,
        active: false,
        children: vec![
            UiNode::Text {
                value: spec.summary.to_owned(),
                style: TextStyle::Caption,
                tone: Tone::Secondary,
            },
            UiNode::KeyValue {
                label: "插件 ID".to_owned(),
                value: spec.legacy_id.to_owned(),
                mono: true,
            },
            UiNode::Button {
                id: "open_plugins".to_owned(),
                label: "插件中心".to_owned(),
                variant: ButtonVariant::Secondary,
                disabled: false,
            },
        ],
    }
}

fn collect_enabled_points(st: &mut PluginHostState) -> Vec<String> {
    st.ensure_manager()
        .capabilities()
        .bindings
        .iter()
        .map(|b| b.decl.point.as_str().to_owned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn mem_settings_map(st: &PluginHostState, ns: &str) -> Option<serde_json::Map<String, JsonValue>> {
    let map = super::runtime_state::effective_plugin_settings_map(st, ns);
    (!map.is_empty()).then_some(map)
}

fn build_ui_context(
    plugin_id: &str,
    slot_id: &str,
    enabled_points: Vec<String>,
    mem_settings: Option<serde_json::Map<String, JsonValue>>,
) -> UiContextSnapshot {
    with_store(|store| {
        store.read(|state| {
            let active_folder = state
                .current_dir
                .as_ref()
                .map(|p| p.to_string_lossy().to_string());
            let selected_paths: Vec<String> = state
                .selected_indices
                .iter()
                .filter_map(|&i| state.items.get(i))
                .map(|m| {
                    pitta_state::state::rel_path_for_capture(
                        state.current_dir.as_deref(),
                        &m.primary_path,
                    )
                })
                .collect();
            let writable_dir = state.current_dir.is_some() && !state.is_current_dir_removable();
            let active_photo = state.primary_selected_meta().map(|m| {
                photo_plugin::PhotoContextSummary {
                    rel_path: pitta_state::state::rel_path_for_capture(
                        state.current_dir.as_deref(),
                        &m.primary_path,
                    ),
                    display_name: m.base_name.clone(),
                    species_cn: m.taxon_name.clone(),
                    species_latin: m
                        .subjects
                        .first()
                        .map(|s| s.latin_name.clone())
                        .filter(|s| !s.is_empty()),
                    human_verified: m.human_verified,
                    rating: m.rating as u8,
                    gps: m.gps_lat.zip(m.gps_lon),
                    taken_at: m.date_taken.clone(),
                    file_size: m.file_size,
                    media_kind: Some(
                        match m.effective_media_kind() {
                            photo_domain::MediaKind::Image => "image",
                            photo_domain::MediaKind::Video => "video",
                            photo_domain::MediaKind::Audio => "audio",
                        }
                        .to_owned(),
                    ),
                    media_info: m.media_info.as_ref().map(|info| {
                        photo_plugin::MediaInfoSummary {
                            duration_ms: info.duration_ms,
                            width: info.width,
                            height: info.height,
                            sample_rate: info.sample_rate,
                            channels: info.channels,
                            bit_depth: info.bit_depth,
                            codec: info.codec.clone(),
                            bitrate_kbps: info.bitrate_kbps,
                        }
                    }),
                }
            });
            let mut settings_map = state
                .app_config
                .plugins
                .settings
                .get(plugin_id)
                .and_then(|t| serde_json::to_value(t).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(overlay) = mem_settings {
                for (k, v) in overlay {
                    settings_map.insert(k, v);
                }
            }
            if !cfg!(test) || state.current_dir.is_some() {
                crate::host_library::sync_snapshot_from_state(state);
            }
            let review_summary = pitta_model::filter::review_queue_summary(
                &state.items,
                state.app_config.recognition_review_threshold,
                state.app_config.recognition_review_gap_threshold,
            );
            let unrecognized_count = state
                .items
                .iter()
                .filter(|m| m.taxon_name.as_deref().is_none_or(|t| t.trim().is_empty()))
                .count();
            let active_filter_recognition = match state.criteria.recognition_filter {
                photo_domain::RecognitionFilter::NeedsReviewSubject
                | photo_domain::RecognitionFilter::NeedsReview => Some("needs_review".to_owned()),
                photo_domain::RecognitionFilter::NotRecognized
                | photo_domain::RecognitionFilter::Unrecognized => Some("unrecognized".to_owned()),
                photo_domain::RecognitionFilter::Confirmed => Some("recognized".to_owned()),
                photo_domain::RecognitionFilter::All => None,
            };
            UiContextSnapshot {
                slot_id: slot_id.to_owned(),
                active_folder,
                selected_paths,
                writable_dir,
                active_photo,
                settings: JsonValue::Object(settings_map),
                view_mode: Some(crate::state::view_mode_name(state.view_mode).to_owned()),
                total_items: state.items.len(),
                filtered_items: state.display_order.len(),
                unrecognized_count,
                review_count: review_summary.0,
                has_active_filters: pitta_model::filter::has_active_filters(&state.criteria),
                enabled_points,
                is_recognizing: state.is_recognizing,
                selected_subject_index: state.selected_subject_index,
                show_bbox: state.show_bbox,
                region_select: state.region_select,
                similarity_active: state.similarity_target.is_some(),
                review_panel_open: state.subject_review_focus,
                review_subject_count: review_summary.1,
                active_filter_recognition,
            }
        })
    })
}

/// 尝试在当前插件运行时启动后台任务票据（供 `HostEffect::StartBackgroundJob` 调用）。
pub(super) fn try_start_background_job(
    plugin_id: &str,
    job_id: &str,
    slot_id: &str,
) -> Option<photo_plugin::BackgroundJobTicket> {
    with_plugin_state(|st| {
        let enabled_points = collect_enabled_points(st);
        let ns = canonical_namespace(plugin_id);
        let mem = mem_settings_map(st, &ns);
        let ctx = build_ui_context(&ns, slot_id, enabled_points, mem);
        let runtime_id = if st.registered_executors.get(plugin_id).copied() == Some(true) {
            plugin_id.to_owned()
        } else {
            let builtin_id = format!("builtin::{ns}");
            if st.registered_executors.get(&builtin_id).copied() == Some(true) {
                builtin_id
            } else {
                let spec = find_plugin(plugin_id)?;
                if let Some(installed) = st.installed_for(spec)
                    && PluginHostState::can_external_override(spec, &installed)
                    && st.ensure_process_executor(&installed)
                {
                    installed.manifest.id.clone()
                } else {
                    st.ensure_builtin_executor(spec)?
                }
            }
        };
        st.ensure_runtime()
            .start_background_job(&runtime_id, job_id, ctx)
            .ok()
    })
}

fn drain_host_actions_now() {
    with_store(|store| {
        let _ = crate::host_library::drain_pending_host_actions(store);
    });
}

/// 渲染动态发现的第三方外部插件槽位。
fn render_external_slot_json(plugin_id: &str, slot_id: &str) -> JsonValue {
    let attempt = with_plugin_state(|st| {
        st.sync_enabled_from_store();
        let Some(installed) = st.installed_external_by_id(plugin_id) else {
            return Err((format!("未知插件: {plugin_id}"), false));
        };
        let real_id = installed.manifest.id.clone();
        if !st.is_enabled_id(&real_id, installed.is_enabled()) {
            return Err((format!("插件已禁用: {real_id}"), false));
        }
        if st.is_circuit_open(&real_id, slot_id) {
            return Err((
                format!("槽位已熔断: {real_id} / {slot_id}（连续失败达到 {CIRCUIT_BREAKER_THRESHOLD} 次）"),
                true,
            ));
        }
        if !st.ensure_process_executor(&installed) {
            let err = format!("外部插件 {real_id} 缺少可执行进程二进制");
            let opened = st.record_failure(&real_id, slot_id, err.clone());
            return Err((err, opened));
        }
        let enabled_points = collect_enabled_points(st);
        let mem = mem_settings_map(st, &real_id);
        let ctx = build_ui_context(&real_id, slot_id, enabled_points, mem);
        match st.ensure_runtime().render_slot(&real_id, slot_id, ctx, None) {
            UiRenderOutcome::Ok { response, .. } => {
                st.record_success(&real_id, slot_id);
                let node_json = serde_json::to_value(&response.tree).unwrap_or(JsonValue::Null);
                let perms: Vec<JsonValue> = installed
                    .manifest
                    .permissions
                    .iter()
                    .map(|p| JsonValue::from(permission_str(p)))
                    .collect();
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("pluginId".into(), JsonValue::from(real_id.as_str()));
                out.insert("legacyId".into(), JsonValue::from(real_id.as_str()));
                out.insert("slotId".into(), JsonValue::from(slot_id));
                out.insert("runtime".into(), JsonValue::from("process"));
                out.insert("origin".into(), JsonValue::from("external"));
                out.insert("node".into(), node_json);
                out.insert("permissions".into(), JsonValue::Array(perms));
                Ok(JsonValue::Object(out))
            }
            UiRenderOutcome::Faulted { reason, .. } => {
                let opened = st.record_failure(&real_id, slot_id, reason.clone());
                Err((reason, opened))
            }
        }
    });
    drain_host_actions_now();
    match attempt {
        Ok(val) => val,
        Err((err, opened)) => {
            let mut out = serde_json::Map::new();
            out.insert("ok".into(), JsonValue::from(false));
            out.insert("error".into(), JsonValue::from(err));
            out.insert("circuitOpen".into(), JsonValue::from(opened));
            JsonValue::Object(out)
        }
    }
}

/// 渲染插件槽位为 `UiNode` JSON：
/// 1) 磁盘已启用的外部 `[process]` 插件优先走 `ProcessExecutor`（覆盖内置）；
/// 2) 否则内置观鸟插件走进程内 `BuiltinPluginExecutor`（经由同一 `PluginRuntime` 与熔断器）；
/// 3) 通用工作流插件回退到内置 `build_slot_node`；
/// 4) 不在官方清单里的第三方外部插件也会动态发现并执行。
pub fn render_slot_json(plugin_id: &str, slot_id: &str) -> JsonValue {
    let Some(spec) = find_plugin(plugin_id) else {
        return render_external_slot_json(plugin_id, slot_id);
    };
    let (enabled, circuit_open) = with_plugin_state(|st| {
        st.sync_enabled_from_store();
        (
            st.is_enabled(spec),
            st.is_circuit_open(spec.legacy_id, slot_id),
        )
    });
    if !enabled {
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("error".into(), JsonValue::from(format!("插件已禁用: {}", spec.id)));
        out.insert("circuitOpen".into(), JsonValue::from(false));
        return JsonValue::Object(out);
    }
    if circuit_open {
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(false));
        out.insert(
            "error".into(),
            JsonValue::from(format!(
                "槽位已熔断: {} / {slot_id}（连续失败达到 {CIRCUIT_BREAKER_THRESHOLD} 次）",
                spec.id
            )),
        );
        out.insert("circuitOpen".into(), JsonValue::from(true));
        return JsonValue::Object(out);
    }
    if slot_id.trim().is_empty() || spec.kind == "process" {
        let err = if slot_id.trim().is_empty() {
            "slotId 不能为空".to_owned()
        } else {
            format!("进程插件 {} 不提供 UI 槽位: {slot_id}", spec.legacy_id)
        };
        let opened = with_plugin_state(|st| st.record_failure(spec.legacy_id, slot_id, err.clone()));
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("error".into(), JsonValue::from(err));
        out.insert("circuitOpen".into(), JsonValue::from(opened));
        return JsonValue::Object(out);
    }

    // 磁盘存在带 [process] 且声明了该 process UI 槽位的已安装插件（对内置观鸟插件须严格新于内置基线版本）时，优先走真实 PluginRuntime 执行。
    let runtime_attempt: Option<Result<JsonValue, (String, bool)>> = with_plugin_state(|st| {
        let installed = st.installed_for(spec)?;
        if !PluginHostState::can_external_override(spec, &installed)
            || !PluginHostState::has_process_ui_slot(&installed, slot_id)
        {
            return None;
        }
        let real_id = installed.manifest.id.clone();
        if st.host_service_fallback.get(&real_id).copied() == Some(true) {
            return None;
        }
        if !st.ensure_process_executor(&installed) {
            return None;
        }
        let enabled_points = collect_enabled_points(st);
        let mem = mem_settings_map(st, spec.legacy_id);
        let ctx = build_ui_context(spec.legacy_id, slot_id, enabled_points, mem);
        match st.ensure_runtime().render_slot(&real_id, slot_id, ctx, None) {
            UiRenderOutcome::Ok { response, .. } => {
                st.record_success(spec.legacy_id, slot_id);
                let node_json = serde_json::to_value(&response.tree).unwrap_or(JsonValue::Null);
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("pluginId".into(), JsonValue::from(spec.id));
                out.insert("legacyId".into(), JsonValue::from(spec.legacy_id));
                out.insert("slotId".into(), JsonValue::from(slot_id));
                out.insert("runtime".into(), JsonValue::from("process"));
                out.insert(
                    "origin".into(),
                    JsonValue::from(if crate::builtin_plugins::is_builtin_legacy_id(spec.legacy_id) {
                        "external_override"
                    } else {
                        "external"
                    }),
                );
                out.insert("node".into(), node_json);
                out.insert(
                    "permissions".into(),
                    JsonValue::Array(
                        spec.permissions
                            .iter()
                            .map(|p| JsonValue::from(*p))
                            .collect(),
                    ),
                );
                Some(Ok(JsonValue::Object(out)))
            }
            UiRenderOutcome::Faulted { reason, .. } => {
                let opened = st.record_failure(spec.legacy_id, slot_id, reason.clone());
                Some(Err((reason, opened)))
            }
        }
    });
    drain_host_actions_now();
    if let Some(result) = runtime_attempt {
        return match result {
            Ok(val) => val,
            Err((err, opened)) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert("error".into(), JsonValue::from(err));
                out.insert("circuitOpen".into(), JsonValue::from(opened));
                JsonValue::Object(out)
            }
        };
    }

    // 优先级 2：8 个核心观鸟插件以进程内 BuiltinPluginExecutor 经由同一 PluginRuntime 执行。
    let builtin_attempt: Option<Result<JsonValue, (String, bool)>> = with_plugin_state(|st| {
        let runtime_id = st.ensure_builtin_executor(spec)?;
        let enabled_points = collect_enabled_points(st);
        let mem = mem_settings_map(st, spec.legacy_id);
        let ctx = build_ui_context(spec.legacy_id, slot_id, enabled_points, mem);
        match st.ensure_runtime().render_slot(&runtime_id, slot_id, ctx, None) {
            UiRenderOutcome::Ok { response, .. } => {
                st.record_success(spec.legacy_id, slot_id);
                let node_json = serde_json::to_value(&response.tree).unwrap_or(JsonValue::Null);
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(true));
                out.insert("pluginId".into(), JsonValue::from(spec.id));
                out.insert("legacyId".into(), JsonValue::from(spec.legacy_id));
                out.insert("slotId".into(), JsonValue::from(slot_id));
                out.insert("runtime".into(), JsonValue::from("builtin"));
                out.insert("origin".into(), JsonValue::from("builtin"));
                out.insert("node".into(), node_json);
                out.insert(
                    "permissions".into(),
                    JsonValue::Array(
                        spec.permissions
                            .iter()
                            .map(|p| JsonValue::from(*p))
                            .collect(),
                    ),
                );
                Some(Ok(JsonValue::Object(out)))
            }
            UiRenderOutcome::Faulted { reason, .. } => {
                let opened = st.record_failure(spec.legacy_id, slot_id, reason.clone());
                Some(Err((reason, opened)))
            }
        }
    });
    drain_host_actions_now();
    if let Some(result) = builtin_attempt {
        return match result {
            Ok(val) => val,
            Err((err, opened)) => {
                let mut out = serde_json::Map::new();
                out.insert("ok".into(), JsonValue::from(false));
                out.insert("error".into(), JsonValue::from(err));
                out.insert("circuitOpen".into(), JsonValue::from(opened));
                JsonValue::Object(out)
            }
        };
    }

    let node = build_slot_node(spec, slot_id);
    let node_json = serde_json::to_value(&node).unwrap_or(JsonValue::Null);
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(spec.id));
    out.insert("legacyId".into(), JsonValue::from(spec.legacy_id));
    out.insert("slotId".into(), JsonValue::from(slot_id));
    if spec.kind == "extension_worker" {
        out.insert("runtime".into(), JsonValue::from("not_installed"));
        out.insert("installed".into(), JsonValue::from(false));
    }
    out.insert("node".into(), node_json);
    out.insert(
        "permissions".into(),
        JsonValue::Array(
            spec.permissions
                .iter()
                .map(|p| JsonValue::from(*p))
                .collect(),
        ),
    );
    JsonValue::Object(out)
}

/// 分发动态发现的第三方外部插件 `UiEvent`。
fn dispatch_external_event_json(plugin_id: &str, slot_id: &str, event_json: &str) -> JsonValue {
    let event: UiEvent = match serde_json::from_str(event_json) {
        Ok(ev) => ev,
        Err(err) => return error_obj(format!("UiEvent 解析失败: {err}")),
    };
    let attempt = with_plugin_state(|st| {
        st.sync_enabled_from_store();
        let Some(installed) = st.installed_external_by_id(plugin_id) else {
            return Err((format!("未知插件: {plugin_id}"), false));
        };
        let real_id = installed.manifest.id.clone();
        if !st.is_enabled_id(&real_id, installed.is_enabled()) {
            return Err((format!("插件已禁用: {real_id}"), false));
        }
        if st.is_circuit_open(&real_id, slot_id) {
            return Err((format!("槽位已熔断: {real_id} / {slot_id}"), true));
        }
        if !st.ensure_process_executor(&installed) {
            let err = format!("外部插件 {real_id} 缺少可执行进程二进制");
            let opened = st.record_failure(&real_id, slot_id, err.clone());
            return Err((err, opened));
        }
        let enabled_points = collect_enabled_points(st);
        let mem = mem_settings_map(st, &real_id);
        let ctx = build_ui_context(&real_id, slot_id, enabled_points, mem);
        match st
            .ensure_runtime()
            .render_slot(&real_id, slot_id, ctx, Some(event.clone()))
        {
            UiRenderOutcome::Ok { response, .. } => {
                st.record_success(&real_id, slot_id);
                let node_json = serde_json::to_value(&response.tree).unwrap_or(JsonValue::Null);
                Ok((real_id, installed.manifest.permissions.clone(), response.effects, node_json))
            }
            UiRenderOutcome::Faulted { reason, .. } => {
                let opened = st.record_failure(&real_id, slot_id, reason.clone());
                Err((reason, opened))
            }
        }
    });
    drain_host_actions_now();
    let (real_id, granted, effects, node_json) = match attempt {
        Ok(ok) => ok,
        Err((msg, opened)) => {
            let mut out = error_obj(msg);
            if let JsonValue::Object(map) = &mut out {
                map.insert("circuitOpen".into(), JsonValue::from(opened));
            }
            return out;
        }
    };
    let applied = with_store(|store| {
        apply_checked_effects_with_slot(&real_id, slot_id, &granted, &effects, store)
    });
    let effects_json = match applied {
        Ok(list) => list,
        Err(err) => {
            let mut out = error_obj(err);
            if let JsonValue::Object(map) = &mut out {
                map.insert("permissionDenied".into(), JsonValue::from(true));
            }
            return out;
        }
    };
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("effects".into(), JsonValue::Array(effects_json));
    out.insert("node".into(), node_json);
    JsonValue::Object(out)
}

/// 分发 `UiEvent` JSON：解析校验、熔断检查、权限校验并应用安全宿主副作用。
pub fn dispatch_event_json(plugin_id: &str, slot_id: &str, event_json: &str) -> JsonValue {
    let Some(spec) = find_plugin(plugin_id) else {
        return dispatch_external_event_json(plugin_id, slot_id, event_json);
    };
    let (enabled, circuit_open) = with_plugin_state(|st| {
        st.sync_enabled_from_store();
        (
            st.is_enabled(spec),
            st.is_circuit_open(spec.legacy_id, slot_id),
        )
    });
    if !enabled {
        return error_obj(format!("插件已禁用: {}", spec.id));
    }
    if circuit_open {
        let mut out = error_obj(format!("槽位已熔断: {} / {slot_id}", spec.id));
        if let JsonValue::Object(map) = &mut out {
            map.insert("circuitOpen".into(), JsonValue::from(true));
        }
        return out;
    }
    let event: UiEvent = match serde_json::from_str(event_json) {
        Ok(ev) => ev,
        Err(err) => {
            let msg = format!("UiEvent 解析失败: {err}");
            let opened =
                with_plugin_state(|st| st.record_failure(spec.legacy_id, slot_id, msg.clone()));
            let mut out = error_obj(msg);
            if let JsonValue::Object(map) = &mut out {
                map.insert("circuitOpen".into(), JsonValue::from(opened));
            }
            return out;
        }
    };
    let runtime_dispatch: Option<Result<(Vec<HostEffect>, JsonValue), (String, bool)>> =
        if spec.kind != "process" && !slot_id.trim().is_empty() {
            with_plugin_state(|st| {
                let installed = st.installed_for(spec)?;
                if !PluginHostState::can_external_override(spec, &installed)
                    || !PluginHostState::has_process_ui_slot(&installed, slot_id)
                {
                    return None;
                }
                let real_id = installed.manifest.id.clone();
                if st.host_service_fallback.get(&real_id).copied() == Some(true) {
                    return None;
                }
                if !st.ensure_process_executor(&installed) {
                    return None;
                }
                let enabled_points = collect_enabled_points(st);
                let mem = mem_settings_map(st, spec.legacy_id);
                let ctx = build_ui_context(spec.legacy_id, slot_id, enabled_points, mem);
                match st
                    .ensure_runtime()
                    .render_slot(&real_id, slot_id, ctx, Some(event.clone()))
                {
                    UiRenderOutcome::Ok { response, .. } => {
                        st.record_success(spec.legacy_id, slot_id);
                        let node_json =
                            serde_json::to_value(&response.tree).unwrap_or(JsonValue::Null);
                        Some(Ok((response.effects, node_json)))
                    }
                    UiRenderOutcome::Faulted { reason, .. } => {
                        let opened = st.record_failure(spec.legacy_id, slot_id, reason.clone());
                        Some(Err((reason, opened)))
                    }
                }
            })
        } else {
            None
        };
    drain_host_actions_now();
    let runtime_dispatch = match runtime_dispatch {
        Some(res) => Some(res),
        None if spec.kind != "process" && !slot_id.trim().is_empty() => with_plugin_state(|st| {
            let runtime_id = st.ensure_builtin_executor(spec)?;
            let enabled_points = collect_enabled_points(st);
            let mem = mem_settings_map(st, spec.legacy_id);
            let ctx = build_ui_context(spec.legacy_id, slot_id, enabled_points, mem);
            match st
                .ensure_runtime()
                .render_slot(&runtime_id, slot_id, ctx, Some(event.clone()))
            {
                UiRenderOutcome::Ok { response, .. } => {
                    st.record_success(spec.legacy_id, slot_id);
                    let node_json =
                        serde_json::to_value(&response.tree).unwrap_or(JsonValue::Null);
                    Some(Ok((response.effects, node_json)))
                }
                UiRenderOutcome::Faulted { reason, .. } => {
                    let opened = st.record_failure(spec.legacy_id, slot_id, reason.clone());
                    Some(Err((reason, opened)))
                }
            }
        }),
        None => None,
    };
    drain_host_actions_now();
    let (effects, runtime_node) = match runtime_dispatch {
        Some(Ok((eff, node))) => (eff, Some(node)),
        Some(Err((msg, opened))) => {
            let mut out = error_obj(msg);
            if let JsonValue::Object(map) = &mut out {
                map.insert("circuitOpen".into(), JsonValue::from(opened));
            }
            return out;
        }
        None => (effects_for_event(spec, slot_id, &event), None),
    };
    let granted = parse_permissions(spec.permissions);
    let applied = with_store(|store| {
        apply_checked_effects_with_slot(spec.legacy_id, slot_id, &granted, &effects, store)
    });
    let effects_json = match applied {
        Ok(list) => list,
        Err(err) => {
            let mut out = error_obj(err);
            if let JsonValue::Object(map) = &mut out {
                map.insert("permissionDenied".into(), JsonValue::from(true));
            }
            return out;
        }
    };
    let node_json = runtime_node.or_else(|| {
        if spec.kind != "process" && !slot_id.trim().is_empty() {
            serde_json::to_value(build_slot_node(spec, slot_id)).ok()
        } else {
            None
        }
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("effects".into(), JsonValue::Array(effects_json));
    if let Some(node) = node_json {
        out.insert("node".into(), node);
    }
    JsonValue::Object(out)
}
