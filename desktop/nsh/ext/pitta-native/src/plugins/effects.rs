//! 插件 UiEvent 默认副作用映射与经 PermissionGuard 校验的安全宿主副作用应用。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nsh_core::JsonValue;
use photo_domain::{RecognitionFailureStage, RecognitionStatus, SubjectRecognition, SubjectSource};
use photo_engine::global_db::SpeciesRow;
use photo_plugin::{ExportFilePayload, HostEffect, PermissionGuard, PluginPermission, UiEvent};
use pitta_state::{ActiveDialog, Command, RevisionDomain, State, StateStore, ViewMode};

use super::catalog::{PluginSpec, find_plugin};
use super::runtime_state::settings_set_json;

/// 根据 `UiEvent` 生成受控副作用列表。
pub(super) fn effects_for_event(spec: &PluginSpec, slot_id: &str, event: &UiEvent) -> Vec<HostEffect> {
    match event {
        UiEvent::Mount | UiEvent::ContextChanged => Vec::new(),
        UiEvent::Click { id } => match id.as_str() {
            "close" | "cancel" => vec![HostEffect::CloseDialog],
            "open_settings" => vec![HostEffect::OpenDialog {
                dialog_id: "settings".to_owned(),
            }],
            "open_plugins" => vec![HostEffect::OpenDialog {
                dialog_id: "plugins".to_owned(),
            }],
            "identify" | "quick_identify" => vec![HostEffect::Notify {
                message: "已触发快速识图（无本地模型权重时使用降级模式）".to_owned(),
                is_error: false,
            }],
            "confirm_subject" => vec![HostEffect::Notify {
                message: "已收到确认主体操作".to_owned(),
                is_error: false,
            }],
            "delete_subject" => vec![HostEffect::Notify {
                message: "请通过主体校核流程确认删除".to_owned(),
                is_error: false,
            }],
            "mark_pick" => vec![HostEffect::SetMarks {
                rel_paths: Vec::new(),
                rating: None,
                flag: Some("pick".to_owned()),
                color_label: None,
            }],
            "rate_five" => vec![HostEffect::SetMarks {
                rel_paths: Vec::new(),
                rating: Some(5),
                flag: None,
                color_label: None,
            }],
            "trash_selected" => vec![HostEffect::TrashPaths {
                rel_paths: Vec::new(),
            }],
            "export_sample" => vec![HostEffect::WriteExportFiles { files: Vec::new() }],
            other => vec![HostEffect::Notify {
                message: format!("{} / {slot_id} 已处理操作: {other}", spec.name),
                is_error: false,
            }],
        },
        UiEvent::ToggleChanged { id, checked } => vec![HostEffect::Notify {
            message: format!("已切换 {id} = {checked}"),
            is_error: false,
        }],
        UiEvent::SelectChanged { id, value } => vec![HostEffect::Notify {
            message: format!("已选择 {id} = {value}"),
            is_error: false,
        }],
        UiEvent::SliderChanged { id, value } => vec![HostEffect::Notify {
            message: format!("已调整 {id} = {value:.1}"),
            is_error: false,
        }],
        UiEvent::TextChanged { .. } | UiEvent::SearchChanged { .. } => Vec::new(),
        UiEvent::TextSubmitted { id, value } => vec![HostEffect::Notify {
            message: format!("已提交 {id}: {value}"),
            is_error: false,
        }],
        UiEvent::TabChanged { id, tab_id } => vec![HostEffect::Notify {
            message: format!("已切换标签 {id} -> {tab_id}"),
            is_error: false,
        }],
        UiEvent::RowClick { id, row_id } => vec![HostEffect::Notify {
            message: format!("已选中行 {id}: {row_id}"),
            is_error: false,
        }],
    }
}

fn normalize_effect_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    s
}

fn match_item_indices_by_rel_paths(s: &State, rel_paths: &[String]) -> Vec<usize> {
    let targets: std::collections::BTreeSet<String> = rel_paths
        .iter()
        .map(|r| normalize_effect_rel_path(r))
        .filter(|r| !r.is_empty())
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    s.items
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            let rel = normalize_effect_rel_path(&pitta_state::state::rel_path_for_capture(
                s.current_dir.as_deref(),
                &m.primary_path,
            ));
            let norm_abs = normalize_effect_rel_path(&m.primary_path);
            targets.contains(&rel) || targets.contains(&norm_abs)
        })
        .map(|(i, _)| i)
        .collect()
}

fn validate_trash_rel_paths(
    current_dir: Option<&std::path::Path>,
    rel_paths: &[String],
) -> Result<Vec<std::path::PathBuf>, String> {
    let dir = current_dir
        .ok_or_else(|| "当前未打开目录，拒绝插件回收站请求".to_owned())?;
    if !dir.is_dir() {
        return Err(format!("当前目录不存在，拒绝插件回收站请求: {}", dir.display()));
    }
    let canon_dir = std::fs::canonicalize(dir)
        .map_err(|e| format!("无法解析当前目录 {}: {e}", dir.display()))?;
    let mut resolved = Vec::with_capacity(rel_paths.len());
    for rel in rel_paths {
        photo_plugin::host_services::validate_rel_path(rel)?;
        let rel_path = std::path::Path::new(rel);
        for comp in rel_path.components() {
            if matches!(
                comp,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            ) {
                return Err(format!("非法回收站路径（禁止越界组件）：{rel}"));
            }
        }
        let joined = canon_dir.join(rel_path);
        if joined.exists() {
            let canon_target = std::fs::canonicalize(&joined)
                .map_err(|e| format!("无法解析目标路径 {rel}: {e}"))?;
            if !canon_target.starts_with(&canon_dir) {
                return Err(format!("非法回收站路径（逃逸出当前目录）：{rel}"));
            }
            resolved.push(canon_target);
        } else {
            resolved.push(joined);
        }
    }
    Ok(resolved)
}

fn unique_export_path(dest: &Path, rel_name: &str) -> Result<PathBuf, String> {
    let first = dest.join(rel_name);
    if !first.exists() {
        return Ok(first);
    }
    let rel = Path::new(rel_name);
    let parent_rel = rel.parent().unwrap_or_else(|| Path::new(""));
    let file_name = rel
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let (stem, ext) = match file_name.rfind('.') {
        Some(idx) if idx > 0 => (&file_name[..idx], Some(&file_name[idx + 1..])),
        _ => (file_name, None),
    };
    for n in 1..=9999u32 {
        let candidate_name = match ext {
            Some(ext) => format!("{stem}_{n}.{ext}"),
            None => format!("{stem}_{n}"),
        };
        let candidate = dest.join(parent_rel).join(candidate_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let fallback_name = match ext {
        Some(ext) => format!("{stem}_{nanos}.{ext}"),
        None => format!("{stem}_{nanos}"),
    };
    let fallback = dest.join(parent_rel).join(fallback_name);
    if !fallback.exists() {
        return Ok(fallback);
    }
    Err(format!("导出目标重名过多，无法生成唯一路径：{rel_name}"))
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "导出路径缺少父目录".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("export");
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp_path, bytes).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        e.to_string()
    })?;
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.to_string());
    }
    Ok(())
}

/// 原子写盘一组已校验相对路径的导出文件（供 `WriteExportFiles` 与单元测试共用）。
pub(crate) fn write_export_files_to_dir(
    dest: &Path,
    files: &[ExportFilePayload],
) -> Result<usize, String> {
    let mut written = 0usize;
    for payload in files {
        photo_plugin::FileDecl::validate_relative_path(&payload.rel_name)
            .map_err(|e| e.to_string())?;
        photo_plugin::host_services::validate_rel_path(&payload.rel_name)?;
        let out_path = unique_export_path(dest, &payload.rel_name)?;
        write_file_atomic(&out_path, &payload.bytes)?;
        written += 1;
    }
    Ok(written)
}

fn spawn_export_files_picker(default_dir: Option<PathBuf>, files: Vec<ExportFilePayload>) {
    let _ = std::thread::Builder::new()
        .name("plugin-export-picker".into())
        .spawn(move || {
            let picked =
                crate::quick_identify::pick_folder_blocking(Some("选择导出目录"), default_dir.as_deref());
            if picked.get("cancelled").and_then(JsonValue::as_bool) == Some(true) {
                return;
            }
            let Some(path_str) = picked
                .get("path")
                .and_then(JsonValue::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                let err = picked
                    .get("error")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("未选择导出目录");
                crate::host_library::enqueue_host_action(
                    crate::host_library::PendingHostAction::SetStatus {
                        message: format!("插件导出失败：{err}"),
                    },
                );
                return;
            };
            let dest = PathBuf::from(path_str);
            let message = match write_export_files_to_dir(&dest, &files) {
                Ok(0) => return,
                Ok(count) => format!("已导出 {count} 个文件至 {}", dest.display()),
                Err(err) => format!("插件导出失败：{err}"),
            };
            crate::host_library::enqueue_host_action(
                crate::host_library::PendingHostAction::SetStatus { message },
            );
        });
}

fn apply_run_host_action(
    plugin_id: &str,
    slot_id: &str,
    action_id: &str,
    args: &JsonValue,
    store: &StateStore,
) {
    match action_id {
        "filter.set" => {
            store.apply(|s| {
                if args.get("reset").and_then(JsonValue::as_bool).unwrap_or(false) {
                    s.criteria = pitta_model::filter::default_filter_criteria();
                }
                if let Some(query) = args.get("query").and_then(JsonValue::as_str) {
                    s.criteria.search_query = query.to_owned();
                }
                if let Some(flag_val) = args.get("flag") {
                    match flag_val.as_str() {
                        Some("pick") => {
                            s.criteria.flag_filter = Some(photo_domain::Flag::Pick);
                            s.criteria.unflagged_filter = false;
                        }
                        Some("reject") => {
                            s.criteria.flag_filter = Some(photo_domain::Flag::Reject);
                            s.criteria.unflagged_filter = false;
                        }
                        Some("unflagged") => {
                            s.criteria.flag_filter = None;
                            s.criteria.unflagged_filter = true;
                        }
                        _ => {
                            s.criteria.flag_filter = None;
                            s.criteria.unflagged_filter = false;
                        }
                    }
                }
                if args
                    .get("toggle_needs_review")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false)
                {
                    if s.criteria.recognition_filter
                        == photo_domain::RecognitionFilter::NeedsReviewSubject
                    {
                        s.criteria.recognition_filter = photo_domain::RecognitionFilter::All;
                        if s.sort_by == photo_domain::SortBy::LowestConfidence {
                            s.sort_by = photo_domain::SortBy::FileName;
                        }
                    } else {
                        s.criteria.review_threshold = s.app_config.recognition_review_threshold;
                        s.criteria.review_gap_threshold =
                            s.app_config.recognition_review_gap_threshold;
                        s.criteria.recognition_filter =
                            photo_domain::RecognitionFilter::NeedsReviewSubject;
                        s.sort_by = photo_domain::SortBy::LowestConfidence;
                        s.sort_direction = photo_domain::SortDirection::Ascending;
                    }
                } else if let Some(rf) = args.get("recognition_filter").and_then(JsonValue::as_str) {
                    if rf == "needs_review" {
                        s.criteria.review_threshold = s.app_config.recognition_review_threshold;
                        s.criteria.review_gap_threshold =
                            s.app_config.recognition_review_gap_threshold;
                    }
                    s.criteria.recognition_filter = match rf {
                        "recognized" => photo_domain::RecognitionFilter::Confirmed,
                        "unrecognized" => photo_domain::RecognitionFilter::NotRecognized,
                        "needs_review" => photo_domain::RecognitionFilter::NeedsReviewSubject,
                        _ => photo_domain::RecognitionFilter::All,
                    };
                }
                if let Some(sb) = args.get("sort_by").and_then(JsonValue::as_str) {
                    match sb {
                        "lowest_confidence" => {
                            s.sort_by = photo_domain::SortBy::LowestConfidence;
                            s.sort_direction = photo_domain::SortDirection::Ascending;
                        }
                        "file_name" => {
                            s.sort_by = photo_domain::SortBy::FileName;
                        }
                        _ => {}
                    }
                }
                let toggle_tag = args
                    .get("toggle_tag")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                if let Some(tag) = args.get("tag").and_then(JsonValue::as_str) {
                    if tag.is_empty() {
                        s.criteria.tag_filter.clear();
                        s.criteria.bif_only = false;
                        s.set_status_message("已清除标签筛选");
                    } else if toggle_tag && s.criteria.tag_filter.iter().any(|t| t == tag) {
                        s.criteria.tag_filter.retain(|t| t != tag);
                        if tag == photo_domain::TAG_KEY_IN_FLIGHT {
                            s.criteria.bif_only = false;
                        }
                        s.set_status_message("已取消筛选");
                    } else {
                        s.criteria.tag_filter = vec![tag.to_owned()];
                        if tag == photo_domain::TAG_KEY_IN_FLIGHT {
                            s.criteria.bif_only = false;
                        }
                        s.set_status_message(if tag == photo_domain::TAG_KEY_IN_FLIGHT {
                            "已筛选飞版"
                        } else {
                            "已应用标签筛选"
                        });
                    }
                } else if let Some(tags) = args.get("tags").and_then(JsonValue::as_array) {
                    s.criteria.tag_filter = tags
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                }
                if args
                    .get("toggle_bif")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false)
                {
                    s.criteria.bif_only = !s.criteria.bif_only;
                    s.set_status_message(if s.criteria.bif_only {
                        "已筛选飞版"
                    } else {
                        "已取消飞版筛选"
                    });
                } else if let Some(bif) = args.get("bif_only").and_then(JsonValue::as_bool) {
                    s.criteria.bif_only = bif;
                }
                s.recompute_pipeline();
                let mut applied = pitta_state::Applied::domain(RevisionDomain::Library);
                applied.insert(RevisionDomain::View);
                ((), applied)
            });
        }
        "dialog.pick_files" => {
            if cfg!(test) {
                return;
            }
            let pid = plugin_id.to_owned();
            let sid = if slot_id.is_empty() {
                pid.clone()
            } else {
                slot_id.to_owned()
            };
            let target_id = args
                .get("target_id")
                .and_then(JsonValue::as_str)
                .unwrap_or("picked_path")
                .to_owned();
            let pick_mode = args
                .get("mode")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .unwrap_or("image")
                .to_ascii_lowercase();
            let default_dir = store.read(|s| s.current_dir.clone());
            let _ = std::thread::Builder::new()
                .name("plugin-file-picker".into())
                .spawn(move || {
                    let res = match pick_mode.as_str() {
                        "folder" => crate::quick_identify::pick_folder_blocking(
                            Some("选择目录"),
                            default_dir.as_deref(),
                        ),
                        _ => crate::quick_identify::pick_image_file_blocking(default_dir.as_deref()),
                    };
                    if let Some(path) = res
                        .get("path")
                        .and_then(JsonValue::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        crate::host_library::enqueue_host_action(
                            crate::host_library::PendingHostAction::DispatchSlotEvent {
                                plugin_id: pid,
                                slot_id: sid,
                                event: UiEvent::TextSubmitted {
                                    id: target_id,
                                    value: path.to_owned(),
                                },
                            },
                        );
                    }
                });
        }
        "pipeline.recognize" => {
            let scope = args
                .get("scope")
                .and_then(JsonValue::as_str)
                .unwrap_or("unrecognized");
            let force = args
                .get("force")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            match scope {
                "selected" => {
                    let _ = crate::tasks::TaskApi::recognize_selected();
                }
                "all" => {
                    let _ = crate::tasks::TaskApi::recognize_all(true);
                }
                "filtered" => {
                    let has_sel = store.read(|s| {
                        s.view_mode == ViewMode::Preview && !s.selected_indices.is_empty()
                    });
                    if has_sel {
                        let _ = crate::tasks::TaskApi::recognize_selected();
                    } else {
                        let _ = crate::tasks::TaskApi::recognize_all(force);
                    }
                }
                _ => {
                    let _ = crate::tasks::TaskApi::recognize_all(force);
                }
            }
        }
        "recognition.toggle_bbox" => {
            store.apply(|s| {
                let next = args
                    .get("enabled")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(!s.show_bbox);
                s.show_bbox = next;
                let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                ((), applied)
            });
        }
        "recognition.toggle_region_select" => {
            store.apply(|s| {
                let next = args
                    .get("enabled")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(!s.region_select);
                if next {
                    s.region_select = true;
                    s.region_drag_start = None;
                } else {
                    s.region_select = false;
                    s.region_drag_start = None;
                }
                let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                ((), applied)
            });
        }
        "recognition.find_similar" => {
            let toggle_off = store.read(|s| {
                args.get("toggle").and_then(JsonValue::as_bool).unwrap_or(true)
                    && s.similarity_target.is_some()
            });
            if toggle_off {
                store.apply(|s| {
                    s.clear_semantic_state();
                    s.recompute_pipeline();
                    let mut applied = pitta_state::Applied::domain(RevisionDomain::Library);
                    applied.insert(RevisionDomain::View);
                    ((), applied)
                });
            } else {
                let has_target = store.read(|s| s.primary_selected_meta().is_some());
                if has_target {
                    store.apply_command(Command::FindSimilar);
                } else {
                    store.apply_command(Command::SetStatusMessage("请先选中参考照片".to_owned()));
                }
            }
        }
        "recognition.select_subject" => {
            let subj_idx = args
                .get("subject_index")
                .and_then(JsonValue::as_u64)
                .map(|n| n as u32);
            let open_review = args
                .get("open_review")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            store.apply(|s| {
                if let Some(idx) = subj_idx {
                    s.selected_subject_index = Some(idx);
                }
                if open_review {
                    s.subject_review_focus = true;
                    s.active_plugin_tool_windows.right =
                        Some("pitta.recognition.workbench::subject_review".to_owned());
                }
                let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                ((), applied)
            });
        }
        "clipboard.copy_text" => {
            if let Some(text) = args.get("text").and_then(JsonValue::as_str) {
                let copied = arboard::Clipboard::new()
                    .and_then(|mut cb| cb.set_text(text.to_owned()))
                    .is_ok();
                store.apply_command(Command::SetStatusMessage(if copied {
                    "已复制到剪贴板".to_owned()
                } else {
                    "复制失败".to_owned()
                }));
            }
        }
        _ => {}
    }
}

/// 校验并把安全副作用应用到指定 `StateStore`。
#[allow(dead_code)]
pub fn apply_checked_effects(
    plugin_id: &str,
    granted: &[PluginPermission],
    effects: &[HostEffect],
    store: &StateStore,
) -> Result<Vec<JsonValue>, String> {
    apply_checked_effects_with_slot(plugin_id, "", granted, effects, store)
}

/// 校验并把安全副作用应用到指定 `StateStore`（保留触发槽位 ID）。
pub fn apply_checked_effects_with_slot(
    plugin_id: &str,
    slot_id: &str,
    granted: &[PluginPermission],
    effects: &[HostEffect],
    store: &StateStore,
) -> Result<Vec<JsonValue>, String> {
    PermissionGuard::validate_effects(plugin_id, granted, effects).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(effects.len());
    for eff in effects {
        match eff {
            HostEffect::Notify { message, .. } => {
                store.apply_command(Command::SetStatusMessage(message.clone()));
            }
            HostEffect::CloseDialog => {
                store.apply_command(Command::CloseDialog);
            }
            HostEffect::OpenDialog { dialog_id } => {
                let dialog = match dialog_id.as_str() {
                    "import" => ActiveDialog::Import,
                    "settings" => ActiveDialog::Settings,
                    "export" => ActiveDialog::Export,
                    "deleteConfirm" => ActiveDialog::DeleteConfirm,
                    "rename" => ActiveDialog::Rename,
                    "commandPalette" => ActiveDialog::CommandPalette,
                    "plugins" => ActiveDialog::Plugins,
                    other => ActiveDialog::PluginModal {
                        plugin_id: plugin_id.to_owned(),
                        slot_id: other.to_owned(),
                    },
                };
                store.apply_command(Command::OpenDialog(dialog));
            }
            HostEffect::SetMarks {
                rel_paths,
                rating,
                flag,
                color_label,
            } => {
                let parsed_flag = flag.as_deref().map(|f| match f {
                    "pick" => Some(photo_domain::Flag::Pick),
                    "reject" => Some(photo_domain::Flag::Reject),
                    _ => None,
                });
                let parsed_color = color_label.as_deref().map(|c| match c {
                    "red" => photo_domain::ColorLabel::Red,
                    "yellow" => photo_domain::ColorLabel::Yellow,
                    "green" => photo_domain::ColorLabel::Green,
                    "blue" => photo_domain::ColorLabel::Blue,
                    "purple" => photo_domain::ColorLabel::Purple,
                    _ => photo_domain::ColorLabel::None,
                });
                // 空 rel_paths 安全视为无目标空操作，严禁静默回退篡改宿主当前选中的照片。
                if !rel_paths.is_empty() {
                    store.apply(|s| {
                        let indices = match_item_indices_by_rel_paths(s, rel_paths);
                        if indices.is_empty() {
                            return ((), pitta_state::Applied::none());
                        }
                        let abs_paths: Vec<String> = indices
                            .iter()
                            .filter_map(|&i| s.items.get(i).map(|m| m.primary_path.clone()))
                            .collect();
                        if let Some(r) = rating {
                            s.set_rating_for_paths(&abs_paths, (*r).min(5));
                        }
                        if let Some(pf) = parsed_flag {
                            s.set_flag_for_paths(&abs_paths, pf);
                        }
                        if let Some(pc) = parsed_color {
                            s.apply_xmp_mark_indices(
                                &indices,
                                |item| item.color_label = pc,
                                |xmp| xmp.set_color_label(pc),
                            );
                        }
                        ((), pitta_state::Applied::domain(RevisionDomain::Library))
                    });
                }
            }
            HostEffect::UpdateKeywords {
                rel_paths,
                add,
                remove,
            } => {
                // 空 rel_paths 安全视为无目标空操作，严禁静默回退篡改宿主当前选中的照片。
                if !rel_paths.is_empty() {
                    store.apply(|s| {
                        let mut changed = false;
                        let indices = match_item_indices_by_rel_paths(s, rel_paths);
                        let db = s.folder_db.clone();
                        for idx in indices {
                            let Some(item) = s.items.get_mut(idx) else {
                                continue;
                            };
                            let mut item_changed = false;
                            for raw in add {
                                let kw = raw.trim();
                                if !kw.is_empty() && !item.keywords.iter().any(|k| k == kw) {
                                    item.keywords.push(kw.to_owned());
                                    item_changed = true;
                                }
                            }
                            for raw in remove {
                                let kw = raw.trim();
                                if !kw.is_empty() {
                                    let before = item.keywords.len();
                                    item.keywords.retain(|k| k != kw);
                                    if item.keywords.len() != before {
                                        item_changed = true;
                                    }
                                }
                            }
                            if item_changed {
                                changed = true;
                                if let Some(ref folder_db) = db {
                                    let _ = folder_db
                                        .set_keywords(&item.primary_path, &item.keywords);
                                }
                            }
                        }
                        if changed {
                            s.bump_library_content_revision();
                            s.recompute_pipeline();
                            ((), pitta_state::Applied::domain(RevisionDomain::Library))
                        } else {
                            ((), pitta_state::Applied::none())
                        }
                    });
                }
            }
            HostEffect::OpenCenterView { slot_id } => {
                store.apply(|s| {
                    s.active_plugin_center_view = Some(format!("{plugin_id}::{slot_id}"));
                    ((), pitta_state::Applied::domain(RevisionDomain::View))
                });
            }
            HostEffect::OpenToolWindow { slot_id, placement } => {
                store.apply(|s| {
                    let value = format!("{plugin_id}::{slot_id}");
                    if placement.eq_ignore_ascii_case("left") {
                        s.active_plugin_tool_windows.left = Some(value);
                    } else if placement.eq_ignore_ascii_case("bottom") {
                        s.active_plugin_tool_windows.bottom = Some(value);
                    } else {
                        s.active_plugin_tool_windows.right = Some(value);
                    }
                    ((), pitta_state::Applied::domain(RevisionDomain::View))
                });
            }
            HostEffect::ApplyTaxon {
                rel_path,
                subject_index,
                taxon,
                confidence,
                mark_verified,
                overwrite_verified,
            } => {
                store.apply(|s| {
                    let indices = match_item_indices_by_rel_paths(s, std::slice::from_ref(rel_path));
                    let Some(&idx) = indices.first() else {
                        return ((), pitta_state::Applied::none());
                    };
                    let dir = s.current_dir.clone();
                    let db = s.folder_db.clone();
                    let gdb = s.global_db.clone();
                    let primary_path = s.items[idx].primary_path.clone();
                    let date_taken = s.items[idx].date_taken.clone();
                    let canonical_rel = normalize_effect_rel_path(
                        &pitta_state::state::rel_path_for_capture(dir.as_deref(), &primary_path),
                    );
                    if s.items[idx].human_verified && !overwrite_verified {
                        return ((), pitta_state::Applied::none());
                    }
                    let existing = db
                        .as_ref()
                        .and_then(|fdb| fdb.get_recognition(&canonical_rel).ok().flatten());
                    if existing.as_ref().is_some_and(|r| r.is_human_verified())
                        && !overwrite_verified
                    {
                        return ((), pitta_state::Applied::none());
                    }
                    let mut rec = existing.unwrap_or_default();
                    let display = taxon.display_name();
                    if let Some(subj) = rec.subjects.iter_mut().find(|sub| sub.index == *subject_index)
                    {
                        if subj.verified && !overwrite_verified {
                            return ((), pitta_state::Applied::none());
                        }
                        subj.taxon = Some(taxon.clone());
                        if let Some(conf) = *confidence {
                            subj.confidence = Some(conf);
                        }
                        subj.source = if *mark_verified {
                            SubjectSource::Manual
                        } else {
                            SubjectSource::Auto
                        };
                        subj.verified = *mark_verified;
                        subj.failure = RecognitionFailureStage::None;
                    } else {
                        rec.subjects.push(SubjectRecognition {
                            index: *subject_index,
                            bbox: photo_domain::BBox::full(),
                            taxon: Some(taxon.clone()),
                            class_index: None,
                            confidence: *confidence,
                            candidates: Vec::new(),
                            failure: RecognitionFailureStage::None,
                            source: if *mark_verified {
                                SubjectSource::Manual
                            } else {
                                SubjectSource::Auto
                            },
                            verified: *mark_verified,
                            backend: None,
                        });
                    }
                    rec.taxon = rec.subjects.first().and_then(|sub| sub.taxon.clone());
                    rec.confidence = rec.subjects.first().and_then(|sub| sub.confidence);
                    rec.status = RecognitionStatus::Confirmed;
                    rec.failure_stage = RecognitionFailureStage::None;
                    rec.human_verified = rec.is_human_verified() || *mark_verified;
                    rec.recognized_at = photo_engine::species_decisions::now_iso_utc();
                    if let Some(ref folder_db) = db {
                        let _ = folder_db.upsert_recognition(&canonical_rel, &rec);
                    }
                    if let (Some(global_db), Some(folder_dir)) = (gdb.as_ref(), dir.as_deref()) {
                        let (folder_str, file_rel) =
                            photo_engine::global_db::canonical_photo_key(folder_dir, &canonical_rel);
                        let rows = SpeciesRow::from_recognition(
                            &folder_str,
                            &file_rel,
                            &rec,
                            date_taken.as_deref(),
                        );
                        let _ = global_db.replace_photo_rows(&folder_str, &file_rel, &rows);
                    }
                    if let Some(meta) = s.items.get_mut(idx) {
                        meta.enrich_with_recognition(&rec);
                    }
                    s.set_status_message(format!("已应用物种标注：{display}"));
                    s.bump_library_content_revision();
                    s.recompute_pipeline();
                    ((), pitta_state::Applied::domain(RevisionDomain::Library))
                });
            }
            HostEffect::ApplyRecognition {
                rel_path,
                recognition,
            } => {
                store.apply(|s| {
                    let indices = match_item_indices_by_rel_paths(s, std::slice::from_ref(rel_path));
                    let Some(&idx) = indices.first() else {
                        return ((), pitta_state::Applied::none());
                    };
                    let dir = s.current_dir.clone();
                    let db = s.folder_db.clone();
                    let gdb = s.global_db.clone();
                    let primary_path = s.items[idx].primary_path.clone();
                    let date_taken = s.items[idx].date_taken.clone();
                    let canonical_rel = normalize_effect_rel_path(
                        &pitta_state::state::rel_path_for_capture(dir.as_deref(), &primary_path),
                    );
                    if let Some(ref folder_db) = db {
                        let _ = folder_db.upsert_recognition(&canonical_rel, recognition);
                    }
                    if let (Some(global_db), Some(folder_dir)) = (gdb.as_ref(), dir.as_deref()) {
                        let (folder_str, file_rel) =
                            photo_engine::global_db::canonical_photo_key(folder_dir, &canonical_rel);
                        let rows = SpeciesRow::from_recognition(
                            &folder_str,
                            &file_rel,
                            recognition,
                            date_taken.as_deref(),
                        );
                        let _ = global_db.replace_photo_rows(&folder_str, &file_rel, &rows);
                    }
                    if let Some(meta) = s.items.get_mut(idx) {
                        meta.enrich_with_recognition(recognition);
                    }
                    s.bump_library_content_revision();
                    s.recompute_pipeline();
                    ((), pitta_state::Applied::domain(RevisionDomain::Library))
                });
            }
            HostEffect::SetQuality { entries } => {
                store.apply(|s| {
                    let finite = |v: Option<f32>| v.filter(|x| x.is_finite());
                    let dir = s.current_dir.clone();
                    let db = s.folder_db.clone();
                    let mut updates: Vec<(String, photo_domain::QualityMetrics)> = Vec::new();
                    for entry in entries {
                        let indices =
                            match_item_indices_by_rel_paths(s, std::slice::from_ref(&entry.rel_path));
                        for idx in indices {
                            let Some(meta) = s.items.get_mut(idx) else {
                                continue;
                            };
                            let metrics = photo_domain::QualityMetrics {
                                subject_sharpness: finite(entry.subject_sharpness),
                                head_sharpness: finite(entry.head_sharpness),
                                aesthetic_score: finite(entry.aesthetic_score),
                                quality_score: finite(entry.quality_score),
                                is_in_flight: None,
                            };
                            let canonical_rel = normalize_effect_rel_path(
                                &pitta_state::state::rel_path_for_capture(
                                    dir.as_deref(),
                                    &meta.primary_path,
                                ),
                            );
                            meta.subject_sharpness = metrics.subject_sharpness;
                            meta.head_sharpness = metrics.head_sharpness;
                            meta.aesthetic_score = metrics.aesthetic_score;
                            meta.quality_score = metrics.quality_score;
                            updates.push((canonical_rel, metrics));
                        }
                    }
                    if updates.is_empty() {
                        return ((), pitta_state::Applied::none());
                    }
                    if let Some(ref folder_db) = db {
                        let refs: Vec<(&str, &photo_domain::QualityMetrics)> = updates
                            .iter()
                            .map(|(rel, m)| (rel.as_str(), m))
                            .collect();
                        let _ = folder_db.upsert_quality_batch(&refs);
                    }
                    s.set_status_message(format!("已更新 {} 张画质评分", updates.len()));
                    s.bump_library_content_revision();
                    s.recompute_pipeline();
                    ((), pitta_state::Applied::domain(RevisionDomain::Library))
                });
            }
            HostEffect::JumpToPhoto { folder, rel_path } => {
                if let Err(err) = photo_plugin::host_services::validate_rel_path(rel_path) {
                    store.apply_command(Command::SetStatusMessage(format!("无效跳转路径：{err}")));
                    out.push(serde_json::to_value(eff).unwrap_or(JsonValue::Null));
                    continue;
                }
                let cross_folder_scan: Option<(PathBuf, bool)> = store.apply(|s| {
                    let same_folder = folder.trim().is_empty()
                        || s.current_dir.as_deref().is_some_and(|dir| {
                            normalize_effect_rel_path(&dir.to_string_lossy())
                                == normalize_effect_rel_path(folder)
                        });
                    if same_folder {
                        let indices =
                            match_item_indices_by_rel_paths(s, std::slice::from_ref(rel_path));
                        if let Some(&idx) = indices.first() {
                            s.ensure_item_visible_for_jump(idx);
                            if let Some(group) =
                                s.stack_groups.iter_mut().find(|g| g.members.contains(&idx))
                            {
                                group.active = idx;
                            }
                            s.clear_plugin_center_view();
                            s.view_mode = ViewMode::Grid;
                            s.select_single(idx);
                            let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
                            applied.insert(RevisionDomain::Selection);
                            applied.insert(RevisionDomain::Library);
                            return (None, applied);
                        }
                        s.set_status_message(format!("当前目录未找到照片：{rel_path}"));
                        return (None, pitta_state::Applied::domain(RevisionDomain::View));
                    }
                    let target_dir = PathBuf::from(folder);
                    if !target_dir.is_dir() {
                        s.set_status_message(format!("目标目录不存在：{folder}"));
                        return (None, pitta_state::Applied::domain(RevisionDomain::View));
                    }
                    let full = target_dir.join(rel_path);
                    s.pending_select_path = Some(full.to_string_lossy().to_string());
                    s.clear_plugin_center_view();
                    s.view_mode = ViewMode::Grid;
                    let recursive = s.app_config.include_subdirectories;
                    (Some((target_dir, recursive)), pitta_state::Applied::domain(RevisionDomain::View))
                });
                if let Some((target_dir, recursive)) = cross_folder_scan {
                    let req = serde_json::json!({
                        "path": target_dir.to_string_lossy().to_string(),
                        "recursive": recursive,
                    });
                    let _ = crate::tasks::TaskApi::open_directory(req.to_string());
                }
            }
            HostEffect::SetSetting { key, value } => {
                let _ = settings_set_json(plugin_id, key, value.clone());
            }
            HostEffect::ClosePopover => {
                store.apply(|s| {
                    s.active_plugin_popover = None;
                    ((), pitta_state::Applied::domain(RevisionDomain::View))
                });
            }
            HostEffect::SetPreviewOverlay { overlays } => {
                store.apply(|s| {
                    s.plugin_preview_overlays = overlays.clone();
                    s.plugin_preview_overlay_source =
                        Some((plugin_id.to_owned(), slot_id.to_owned()));
                    let mut applied = pitta_state::Applied::domain(RevisionDomain::View);
                    applied.insert(RevisionDomain::Preview);
                    ((), applied)
                });
            }
            HostEffect::StartBackgroundJob {
                job_id,
                label,
                progress,
                cancellable,
            } => {
                let plugin_name = find_plugin(plugin_id)
                    .map(|s| s.name.to_owned())
                    .unwrap_or_else(|| plugin_id.to_owned());
                let cancel = Arc::new(AtomicBool::new(false));
                store.apply(|s| {
                    s.active_plugin_jobs.retain(|j| {
                        let same = j.plugin_id == plugin_id && j.id == *job_id;
                        if same {
                            j.cancel.store(true, Ordering::Relaxed);
                        }
                        !same
                    });
                    s.active_plugin_jobs.push(pitta_state::state::PluginBackgroundJob {
                        id: job_id.clone(),
                        plugin_id: plugin_id.to_owned(),
                        plugin_name,
                        label: label.clone(),
                        started_at: std::time::Instant::now(),
                        cancel: Arc::clone(&cancel),
                        progress: *progress,
                        current_item: None,
                        cancellable: *cancellable,
                    });
                    ((), pitta_state::Applied::domain(RevisionDomain::Tasks))
                });
                if let Some(mut ticket) =
                    super::slots::try_start_background_job(plugin_id, job_id, "background")
                {
                    let pid = plugin_id.to_owned();
                    let jid = job_id.clone();
                    let lbl = label.clone();
                    let perms = granted.to_vec();
                    let _ = std::thread::Builder::new()
                        .name(format!("plugin-bg-watch-{pid}"))
                        .spawn(move || {
                            loop {
                                if cancel.load(Ordering::Relaxed) {
                                    ticket.cancel();
                                    crate::host_library::enqueue_host_action(
                                        crate::host_library::PendingHostAction::FinishBackgroundJob {
                                            plugin_id: pid,
                                            job_id: jid,
                                            status_message: Some(format!("已取消任务：{lbl}")),
                                            granted: perms,
                                            effects: Vec::new(),
                                        },
                                    );
                                    break;
                                }
                                if let Some(result) = ticket.poll() {
                                    let (msg, effects) = match result {
                                        Ok(effs) => (Some(format!("任务完成：{lbl}")), effs),
                                        Err(err) => (Some(format!("任务失败：{lbl} {err}")), Vec::new()),
                                    };
                                    crate::host_library::enqueue_host_action(
                                        crate::host_library::PendingHostAction::FinishBackgroundJob {
                                            plugin_id: pid,
                                            job_id: jid,
                                            status_message: msg,
                                            granted: perms,
                                            effects,
                                        },
                                    );
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        });
                }
            }
            HostEffect::TrashPaths { rel_paths } => {
                let plugin_name = find_plugin(plugin_id)
                    .map(|s| s.name.to_owned())
                    .unwrap_or_else(|| plugin_id.to_owned());
                let res: Result<(), String> = store.apply(|s| {
                    let pending_paths = match validate_trash_rel_paths(s.current_dir.as_deref(), rel_paths) {
                        Ok(paths) => paths,
                        Err(err) => return (Err(err), pitta_state::Applied::none()),
                    };
                    s.set_pending_plugin_trash(pitta_state::state::PendingPluginTrash {
                        plugin_id: plugin_id.to_owned(),
                        plugin_name,
                        paths: pending_paths,
                    });
                    (Ok(()), pitta_state::Applied::domain(RevisionDomain::View))
                });
                res?;
            }
            HostEffect::WriteExportFiles { files } => {
                if !files.is_empty() {
                    for payload in files {
                        photo_plugin::FileDecl::validate_relative_path(&payload.rel_name)
                            .map_err(|e| e.to_string())?;
                        photo_plugin::host_services::validate_rel_path(&payload.rel_name)?;
                    }
                    if !cfg!(test) {
                        let default_dir =
                            store.read(|s| s.current_dir.as_ref().map(|d| d.join("exports")));
                        spawn_export_files_picker(default_dir, files.clone());
                    }
                }
            }
            HostEffect::RunHostAction { action_id, args } => {
                apply_run_host_action(plugin_id, slot_id, action_id, args, store);
            }
            // UpdateActions 已通过权限校验，原样透传给上层 nsh-ui 消费。
            HostEffect::UpdateActions { .. } => {}
        }
        out.push(serde_json::to_value(eff).unwrap_or(JsonValue::Null));
    }
    Ok(out)
}
