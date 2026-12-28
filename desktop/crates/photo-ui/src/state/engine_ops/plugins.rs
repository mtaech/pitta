//! 插件系统生命周期、安装/下载/回滚/校验与受控宿主副作用执行引擎（ADR 0012 Wave 2）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::InputState;
use gpui_kit::{App, Context, Entity, ScrollHandle, Subscription, Window};
use photo_config::BirdingWorkflowMode;
use photo_domain::{
    ColorLabel, Flag, Rating, RecognitionFailureStage, RecognitionStatus, SubjectRecognition,
    SubjectSource, TaxonMatch,
};
use photo_engine::global_db::SpeciesRow;
use photo_plugin::{
    FileDecl, HostEffect, PluginError, PluginManifest, PluginPermission, PluginState, RemotePlugin,
    RemoteRegistry, ResolvedRelease, UiContextSnapshot, UiEvent, UiRenderOutcome, builtin_bundles,
    builtin_default_registry, download_and_install_release, fetch_registry, installer,
    resolve_best_release,
};

use super::super::app_state::{ActiveDialog, AppState, PendingPluginTrash};
use super::batch::normalize_keywords;
use super::import::ImportSessionOverrides;
use super::recognize::open_stats_photo;
use super::semantic::rel_path_for_capture;

#[derive(Debug, Clone)]
struct TaskProgressUpdate {
    plugin_id: String,
    task_id: String,
    done: Option<f64>,
    total: Option<f64>,
    message: Option<String>,
}

#[derive(Debug, Clone)]
enum PluginUiPushEvent {
    UpdateActions {
        plugin_id: String,
        presentations: Vec<photo_plugin::ActionPresentation>,
    },
    InvalidateSlot {
        plugin_id: String,
        slot_id: Option<String>,
    },
}

fn task_progress_queue() -> &'static parking_lot::Mutex<Vec<TaskProgressUpdate>> {
    static QUEUE: OnceLock<parking_lot::Mutex<Vec<TaskProgressUpdate>>> = OnceLock::new();
    QUEUE.get_or_init(|| parking_lot::Mutex::new(Vec::new()))
}

fn plugin_ui_push_queue() -> &'static parking_lot::Mutex<Vec<PluginUiPushEvent>> {
    static QUEUE: OnceLock<parking_lot::Mutex<Vec<PluginUiPushEvent>>> = OnceLock::new();
    QUEUE.get_or_init(|| parking_lot::Mutex::new(Vec::new()))
}

/// 注册宿主服务事件监听（`host.task.progress`、`host.ui.update_actions`、`host.ui.invalidate_slot`），
/// 进程生命周期内仅初始化一次。
pub fn ensure_host_service_listeners() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        photo_plugin::set_task_progress_listener(Arc::new(
            |plugin_id: &str,
             task_id: &str,
             done: Option<f64>,
             total: Option<f64>,
             message: Option<&str>| {
                let mut guard = task_progress_queue().lock();
                if guard.len() > 256 {
                    let drop_n = guard.len() - 128;
                    guard.drain(..drop_n);
                }
                guard.push(TaskProgressUpdate {
                    plugin_id: plugin_id.to_string(),
                    task_id: task_id.to_string(),
                    done,
                    total,
                    message: message.map(str::to_string),
                });
            },
        ));
        photo_plugin::set_ui_actions_updated_listener(Arc::new(
            |plugin_id: &str, presentations: Vec<photo_plugin::ActionPresentation>| {
                let mut guard = plugin_ui_push_queue().lock();
                if guard.len() > 256 {
                    let drop_n = guard.len() - 128;
                    guard.drain(..drop_n);
                }
                guard.push(PluginUiPushEvent::UpdateActions {
                    plugin_id: plugin_id.to_string(),
                    presentations,
                });
            },
        ));
        photo_plugin::set_ui_slot_invalidated_listener(Arc::new(
            |plugin_id: &str, slot_id: Option<&str>| {
                let mut guard = plugin_ui_push_queue().lock();
                if guard.len() > 256 {
                    let drop_n = guard.len() - 128;
                    guard.drain(..drop_n);
                }
                guard.push(PluginUiPushEvent::InvalidateSlot {
                    plugin_id: plugin_id.to_string(),
                    slot_id: slot_id.map(str::to_string),
                });
            },
        ));
    });
}

/// 排空并应用插件通过 `host.ui.update_actions` / `host.ui.invalidate_slot` 推送的 UI 更新。
pub fn drain_plugin_ui_pushes(_state: &mut AppState) -> bool {
    let pushes = {
        let mut guard = plugin_ui_push_queue().lock();
        if guard.is_empty() {
            return false;
        }
        std::mem::take(&mut *guard)
    };
    for push in pushes {
        match push {
            PluginUiPushEvent::UpdateActions {
                plugin_id,
                presentations,
            } => {
                crate::views::plugin_ui::apply_pushed_action_presentations(
                    &plugin_id,
                    presentations,
                );
            }
            PluginUiPushEvent::InvalidateSlot { plugin_id, slot_id } => {
                crate::views::plugin_ui::invalidate_plugin_slot(&plugin_id, slot_id.as_deref());
            }
        }
    }
    true
}

/// 排空并应用插件通过 `host.task.progress` 上报的实时进度到 `AppState.active_plugin_jobs`。
/// 返回 `true` 表示至少更新了一条活跃任务状态。
pub fn drain_task_progress_updates(state: &mut AppState) -> bool {
    let updates = {
        let mut guard = task_progress_queue().lock();
        if guard.is_empty() {
            return false;
        }
        std::mem::take(&mut *guard)
    };
    let mut changed = false;
    for upd in updates {
        let job_idx = if !upd.task_id.is_empty() {
            state
                .active_plugin_jobs
                .iter()
                .position(|j| j.plugin_id == upd.plugin_id && j.id == upd.task_id)
                .or_else(|| {
                    let mut matches = state
                        .active_plugin_jobs
                        .iter()
                        .enumerate()
                        .filter_map(|(i, j)| (j.plugin_id == upd.plugin_id).then_some(i));
                    let first = matches.next()?;
                    matches.next().is_none().then_some(first)
                })
        } else {
            state
                .active_plugin_jobs
                .iter()
                .position(|j| j.plugin_id == upd.plugin_id)
        };
        let Some(job) = job_idx.and_then(|idx| state.active_plugin_jobs.get_mut(idx)) else {
            continue;
        };
        let next_progress = match (upd.done, upd.total) {
            (Some(d), Some(t)) if d.is_finite() && t.is_finite() && t > 0.0 => {
                Some((d / t).clamp(0.0, 1.0) as f32)
            }
            (Some(d), None) if d.is_finite() => {
                let frac = if d > 1.0 { d / 100.0 } else { d };
                Some(frac.clamp(0.0, 1.0) as f32)
            }
            _ => None,
        };
        if let Some(p) = next_progress
            && job.progress != Some(p)
        {
            job.progress = Some(p);
            changed = true;
        }
        if let Some(msg) = upd.message {
            let trimmed = msg.trim().to_string();
            let next_msg = (!trimmed.is_empty()).then_some(trimmed);
            if job.current_item != next_msg {
                job.current_item = next_msg;
                changed = true;
            }
        }
    }
    changed
}

/// 共享鸟声识别器句柄（Phase 3 BirdNET ONNX / 占位实现）。
pub type SharedAudioRecognizer =
    Arc<parking_lot::Mutex<Option<Box<dyn photo_recognize::AudioRecognizer>>>>;

/// 插件请求对识别主体或校核状态执行变更的载荷（通过 `host.recognition.mutate_subject` 排队）。
#[derive(Debug, Clone)]
pub struct SubjectMutationRequest {
    pub op: String,
    pub subject_index: Option<u32>,
    pub candidate_index: Option<usize>,
    pub delta: Option<isize>,
    pub species_name: Option<String>,
    pub query: Option<String>,
    pub latin_name: Option<String>,
    pub taxon_id: Option<i64>,
    pub cn_level: Option<String>,
    pub ranks: Vec<String>,
}

/// 插件通过宿主服务请求、由 UI 主线程下一帧排空执行的待处理动作。
#[derive(Debug, Clone)]
pub enum PendingHostAction {
    OpenImportWorkspace {
        source: Option<String>,
        mode: String,
        recursive: bool,
        skip_duplicates: bool,
    },
    ApplyAudioRecognition {
        rel_path: String,
        recognition: photo_domain::Recognition,
    },
    UpdateRecognitionConfig(serde_json::Value),
    MutateSubject(SubjectMutationRequest),
}

/// 在主线程执行一条插件宿主服务挂起的动作（由 `app.rs` 每帧 drain 队列后调用）。
pub fn apply_pending_host_action(
    state: &mut AppState,
    window: &mut Window,
    action: PendingHostAction,
    cx: &mut Context<AppState>,
) {
    match action {
        PendingHostAction::OpenImportWorkspace {
            source,
            mode,
            recursive,
            skip_duplicates,
        } => {
            let import_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "move" => photo_engine::ingest::ImportMode::Move,
                "add" => photo_engine::ingest::ImportMode::Add,
                _ => photo_engine::ingest::ImportMode::Copy,
            };
            let source_path = source
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            if let Some(ref src) = source_path
                && !src.is_dir()
            {
                state.set_status_message(format!(
                    "无法打开导入工作区：来源目录不存在 ({})",
                    src.display()
                ));
                cx.notify();
                return;
            }
            let overrides = ImportSessionOverrides {
                mode: Some(import_mode),
                recursive: Some(recursive),
                skip_duplicates: Some(skip_duplicates),
            };
            let entity = cx.entity().clone();
            // 当前正处于 `entity.update` 借用内，`open_import_with_options` 会重新读取 AppState；
            // 延迟到下一轮 effect 再关闭 PluginModal 并以单次会话参数打开，绝不污染 `AppConfig.import`。
            window.defer(cx, move |window, cx| {
                entity.update(cx, |state, cx| {
                    if let Some(ActiveDialog::PluginModal { plugin_id, .. }) =
                        state.active_dialog.clone()
                    {
                        crate::views::plugin_ui::invalidate_plugin_slots(&plugin_id);
                        state.active_dialog = None;
                        cx.notify();
                    }
                });
                super::import::open_import_with_options(
                    entity.clone(),
                    source_path,
                    None,
                    overrides,
                    window,
                    cx,
                );
                if entity.read(cx).active_dialog != Some(ActiveDialog::Import) {
                    entity.update(cx, |state, cx| {
                        state.set_status_message("无法打开导入工作区：当前有弹窗或任务进行中");
                        cx.notify();
                    });
                }
            });
        }
        PendingHostAction::ApplyAudioRecognition {
            rel_path,
            recognition,
        } => {
            if let Some(idx) = find_item_index_by_rel_path(state, &rel_path)
                && let Some(item) = state.items.get_mut(idx)
            {
                item.enrich_with_recognition(&recognition);
                state.bump_library_content_revision();
                state.refresh_highlights_and_notify_discoveries(&[idx], cx);
                state.recompute_pipeline();
                cx.notify();
            }
        }
        PendingHostAction::UpdateRecognitionConfig(patch) => {
            apply_recognition_config_patch(state, &patch, cx);
        }
        PendingHostAction::MutateSubject(req) => {
            apply_subject_mutation_request(state, window, req, cx);
        }
    }
}

fn parse_cn_level(raw: Option<&str>) -> photo_domain::CnLevel {
    match raw.map(str::trim).unwrap_or("") {
        "Genus" | "genus" => photo_domain::CnLevel::Genus,
        "Family" | "family" => photo_domain::CnLevel::Family,
        "Missing" | "missing" => photo_domain::CnLevel::Missing,
        _ => photo_domain::CnLevel::Species,
    }
}

fn apply_recognition_config_patch(
    state: &mut AppState,
    patch: &serde_json::Value,
    cx: &mut Context<AppState>,
) {
    let mut cfg_changed = false;
    let mut pipeline_changed = false;

    if let Some(raw) = patch.get("detection_source").and_then(|v| v.as_str()) {
        let next = match raw.trim().to_ascii_lowercase().as_str() {
            "focus" => photo_config::DetectionSource::Focus,
            _ => photo_config::DetectionSource::Yolo,
        };
        if state.app_config.detection_source != next {
            state.app_config.detection_source = next;
            cfg_changed = true;
        }
    }
    if let Some(country) = patch.get("recognition_country").and_then(|v| v.as_str()) {
        let next = country.trim().to_ascii_uppercase();
        if !next.is_empty() && state.app_config.recognition_country != next {
            state.app_config.recognition_country = next;
            if state.app_config.recognition_country != photo_recognize::CHINA_COUNTRY_CODE {
                state.app_config.recognition_region.clear();
            }
            cfg_changed = true;
        }
    }
    if let Some(region) = patch.get("recognition_region").and_then(|v| v.as_str()) {
        let next = region.trim().to_string();
        if state.app_config.recognition_region != next {
            state.app_config.recognition_region = next;
            cfg_changed = true;
        }
    }
    if let Some(mode) = patch
        .get("recognition_classifier_mode")
        .and_then(|v| v.as_str())
    {
        let next = match mode.trim().to_ascii_lowercase().as_str() {
            "birdtrace" | "bird_trace_only" | "birdtraceonly" | "bird" => {
                photo_config::RecognitionClassifierMode::BirdTraceOnly
            }
            "bioclip" | "bioclip_only" | "biocliponly" | "all" => {
                photo_config::RecognitionClassifierMode::BioClipOnly
            }
            _ => photo_config::RecognitionClassifierMode::Auto,
        };
        if state.app_config.recognition_classifier_mode != next {
            state.app_config.recognition_classifier_mode = next;
            cfg_changed = true;
        }
    }
    if let Some(tile) = patch.get("tile_detection").and_then(|v| v.as_str()) {
        let next = match tile.trim().to_ascii_lowercase().as_str() {
            "always" => photo_config::TileDetectionMode::Always,
            "off" => photo_config::TileDetectionMode::Off,
            _ => photo_config::TileDetectionMode::Auto,
        };
        if state.app_config.tile_detection != next {
            state.app_config.tile_detection = next;
            cfg_changed = true;
        }
    }
    if let Some(max_s) = patch
        .get("recognition_max_subjects")
        .and_then(|v| v.as_u64())
    {
        let next = (max_s as usize).clamp(1, 64);
        if state.app_config.recognition_max_subjects != next {
            state.app_config.recognition_max_subjects = next;
            cfg_changed = true;
        }
    }
    if let Some(th) = patch
        .get("recognition_review_threshold")
        .and_then(|v| v.as_f64())
    {
        let next = (th as f32).clamp(0.0, 100.0);
        if (state.app_config.recognition_review_threshold - next).abs() > 0.01 {
            state.app_config.recognition_review_threshold = next;
            state.criteria.review_threshold = next;
            cfg_changed = true;
            pipeline_changed = true;
        }
    }
    if let Some(gap) = patch
        .get("recognition_review_gap_threshold")
        .and_then(|v| v.as_f64())
    {
        let next = (gap as f32).clamp(0.0, 100.0);
        if (state.app_config.recognition_review_gap_threshold - next).abs() > 0.01 {
            state.app_config.recognition_review_gap_threshold = next;
            state.criteria.review_gap_threshold = next;
            cfg_changed = true;
            pipeline_changed = true;
        }
    }
    if let Some(mins) = patch
        .get("recognizer_idle_unload_minutes")
        .and_then(|v| v.as_u64())
    {
        let next = mins as u32;
        if state.app_config.recognizer_idle_unload_minutes != next {
            state.app_config.recognizer_idle_unload_minutes = next;
            cfg_changed = true;
        }
    }
    if let Some(force) = patch.get("force_overwrite").and_then(|v| v.as_bool())
        && state.recognize_force_overwrite != force
    {
        state.recognize_force_overwrite = force;
        cx.notify();
    }

    if pipeline_changed {
        state.recompute_pipeline();
    }
    if cfg_changed {
        state.save_config();
    }
    if cfg_changed || pipeline_changed {
        state.bump_library_content_revision();
        cx.notify();
    }
}

fn apply_subject_mutation_request(
    state: &mut AppState,
    window: &mut Window,
    req: SubjectMutationRequest,
    cx: &mut Context<AppState>,
) {
    let target_subj = req.subject_index.or(state.selected_subject_index);
    match req.op.as_str() {
        "confirm" => {
            if let Some(idx) = target_subj {
                crate::state::review_ops::confirm_subject(state, idx, cx);
            }
        }
        "pick_candidate" => {
            if let (Some(idx), Some(cand)) = (target_subj, req.candidate_index) {
                crate::state::review_ops::pick_subject_candidate(state, idx, cand, cx);
            }
        }
        "delete" => {
            if let Some(idx) = target_subj {
                crate::state::review_ops::delete_subject(state, idx, cx);
            }
        }
        "set_manual_taxon" => {
            let taxon = if let Some(cn) = req
                .species_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(TaxonMatch {
                    taxon_id: req.taxon_id,
                    cn_name: cn.to_string(),
                    latin_name: req.latin_name.unwrap_or_default().trim().to_string(),
                    cn_level: parse_cn_level(req.cn_level.as_deref()),
                    ranks: req.ranks,
                })
            } else if let Some(q) = req
                .query
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                crate::state::review_ops::search_catalog_sync(q, 1)
                    .into_iter()
                    .next()
                    .or_else(|| TaxonMatch::custom(q, req.latin_name.as_deref()))
            } else {
                None
            };
            if let Some(taxon) = taxon {
                let ok = crate::state::review_ops::apply_manual_species_correction(
                    state,
                    req.subject_index.or(state.selected_subject_index),
                    taxon,
                    Some(window),
                    cx,
                );
                if ok
                    && matches!(
                        state.active_dialog,
                        Some(ActiveDialog::PluginModal { ref slot_id, .. })
                        if slot_id == "species_correct"
                    )
                {
                    state.close_active_dialog(cx);
                }
            } else {
                state.set_status_message("请输入物种名称或从检索结果中选择");
                cx.notify();
            }
        }
        "select_subject" => {
            if let Some(idx) = req.subject_index {
                state.select_subject(idx, cx);
            }
        }
        "cluster_species" => {
            if let Some(species) = req
                .species_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                if state.subject_cluster_species.as_deref() == Some(species.as_str()) {
                    state.exit_species_cluster(cx);
                } else {
                    state.enter_species_cluster(species, cx);
                }
            } else {
                state.exit_species_cluster(cx);
            }
        }
        "step_subject" => {
            let delta = req.delta.unwrap_or(1);
            state.step_review_subject(delta, cx);
        }
        "step_photo" => {
            let delta = req.delta.unwrap_or(1);
            state.step_review_photo(delta, cx);
        }
        other => {
            tracing::warn!(op = %other, "忽略未知的 host.recognition.mutate_subject 操作");
        }
    }
}

// ── 宿主事件钩子与自动化触发器 ──

/// 将可选进度（0.0–1.0）映射为任务中心快照的 `(done, total)`。
pub fn progress_to_task_counts(progress: Option<f32>) -> (u64, Option<u64>) {
    match progress.filter(|p| p.is_finite()) {
        Some(p) => (((p.clamp(0.0, 1.0) * 100.0).round()) as u64, Some(100)),
        None => (0, None),
    }
}

/// 插件热卸载与文件锁规避门控：阻断并发推理与重复卸载。
#[derive(Debug, Default, Clone)]
pub struct PluginLifecycleGate {
    unloading: Arc<parking_lot::Mutex<HashSet<String>>>,
}

impl PluginLifecycleGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_unloading(&self, id: &str) -> bool {
        self.unloading.lock().contains(id)
    }

    pub fn try_begin_unload(&self, id: &str) -> bool {
        self.unloading.lock().insert(id.to_string())
    }

    pub fn finish_unload(&self, id: &str) {
        self.unloading.lock().remove(id);
    }

    pub fn is_any_unloading(&self) -> bool {
        !self.unloading.lock().is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginsDialogTab {
    #[default]
    Marketplace,
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginDetailTab {
    #[default]
    Overview,
    Extensions,
    Settings,
    Files,
}

#[derive(Debug, Clone)]
pub struct PluginDownloadTask {
    pub plugin_id: String,
    pub title: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub started_at: Instant,
    pub cancel: Arc<AtomicBool>,
    pub cancelling: bool,
}

#[derive(Debug, Clone)]
pub struct PendingPluginConfirm {
    pub title: String,
    pub summary: String,
    pub kind: PendingConfirmKind,
}

#[derive(Debug, Clone)]
pub enum PendingConfirmKind {
    DisableWithDependents {
        plugin_id: String,
        dependents: Vec<String>,
    },
    InstallWithPermissions {
        source_label: String,
        archive_or_dir: PathBuf,
        is_archive: bool,
        permissions: Vec<PluginPermission>,
    },
    RemoteInstall {
        plugin_id: String,
        resolved: ResolvedRelease,
        plugin_name: String,
        permissions: Vec<PluginPermission>,
    },
}

pub struct PluginsDialogState {
    pub tab: PluginsDialogTab,
    pub detail_tab: PluginDetailTab,
    pub selected_id: Option<String>,
    pub search_query: String,
    pub search_input: Option<Entity<InputState>>,
    pub _search_sub: Option<Subscription>,
    pub category_filter: Option<String>,
    pub status_filter: Option<String>,
    pub installed_downloaded_collapsed: bool,
    /// 当前在「推荐套装」中展开查看成员的套装 ID（点击套装卡片切换）。
    pub expanded_bundle: Option<String>,
    pub remote_registry: RemoteRegistry,
    pub remote_loading: bool,
    pub remote_error: Option<String>,
    pub download_tasks: Vec<PluginDownloadTask>,
    pub pending_confirm: Option<PendingPluginConfirm>,
    pub verify_report: Option<(String, Result<usize, String>)>,
    pub repo_editor_open: bool,
    pub repo_input: Option<Entity<InputState>>,
    pub last_error: Option<String>,
    pub list_scroll: ScrollHandle,
    pub detail_scroll: ScrollHandle,
    pub pending_focus_search: bool,
}

impl Default for PluginsDialogState {
    fn default() -> Self {
        Self {
            tab: PluginsDialogTab::default(),
            detail_tab: PluginDetailTab::default(),
            selected_id: None,
            search_query: String::new(),
            search_input: None,
            _search_sub: None,
            category_filter: None,
            status_filter: None,
            installed_downloaded_collapsed: false,
            expanded_bundle: None,
            remote_registry: builtin_default_registry(),
            remote_loading: false,
            remote_error: None,
            download_tasks: Vec::new(),
            pending_confirm: None,
            verify_report: None,
            repo_editor_open: false,
            repo_input: None,
            last_error: None,
            list_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            pending_focus_search: false,
        }
    }
}

struct TakenInferenceHandles {
    _recognizer: Option<photo_recognize::Recognizer>,
    _semantic: Option<photo_recognize::SemanticTextBackend>,
    _audio: Option<Box<dyn photo_recognize::AudioRecognizer>>,
    _tagger: Option<photo_recognize::ImageTaggerEngine>,
    _denoiser: Option<Box<dyn photo_plugins::ImageDenoiser>>,
    _upscaler: Option<Box<dyn photo_plugins::ImageUpscaler>>,
}

impl TakenInferenceHandles {
    fn any_taken(&self) -> bool {
        self._recognizer.is_some()
            || self._semantic.is_some()
            || self._audio.is_some()
            || self._tagger.is_some()
            || self._denoiser.is_some()
            || self._upscaler.is_some()
    }
}

fn take_all_inference_handles(state: &AppState) -> TakenInferenceHandles {
    let recognizer = state.recognizer.lock().take();
    state.recognizer_resident.store(false, Ordering::Release);
    let semantic = state.semantic_backend.lock().take();
    let audio = state.audio_recognizer.lock().take();
    let tagger = state.tagger_engine.lock().take();
    let denoiser = state.image_denoiser.lock().take();
    let upscaler = state.image_upscaler.lock().take();
    TakenInferenceHandles {
        _recognizer: recognizer,
        _semantic: semantic,
        _audio: audio,
        _tagger: tagger,
        _denoiser: denoiser,
        _upscaler: upscaler,
    }
}

fn effective_user_plugins_dir(state: &AppState) -> Result<PathBuf, PluginError> {
    state
        .plugin_manager
        .user_dir
        .clone()
        .or_else(|| state.plugin_manager.env_dir.clone())
        .or_else(|| photo_config::plugins_user_dir().ok())
        .ok_or_else(|| PluginError::InvalidManifest("未配置用户插件安装目录".into()))
}

/// 释放常驻推理模型句柄（识别器 / 语义塔 / 声纹），避免热卸载或占用过高内存。
pub fn release_all_inference_memory(app: Entity<AppState>, cx: &mut App) {
    let busy = app.read(cx).is_recognizer_active_busy(cx);
    if busy {
        app.update(cx, |state, cx| {
            let msg = "推理任务正在运行中，请等待完成或取消后再释放推理内存";
            state.plugins_ui.last_error = Some(msg.to_string());
            state.set_status_message(msg);
            cx.notify();
        });
        return;
    }

    let taken = app.update(cx, |state, cx| {
        let taken = take_all_inference_handles(state);
        state.plugins_ui.last_error = None;
        state.set_status_message(if taken.any_taken() {
            "已释放推理内存（识别器 / 语义塔 / 声纹 / 降噪器 / 超分器），推理服务将按需重启"
        } else {
            "已释放推理服务模型缓存，下次使用将自动按需重启"
        });
        cx.notify();
        taken
    });
    // 大对象析构与关停独立推理服务均移至后台线程，绝不在 GPUI 主线程等待进程退出。
    cx.background_executor()
        .spawn(async move {
            drop(taken);
            photo_plugin::broker::shutdown_broker();
        })
        .detach();
}

/// 切换插件启停态：禁用时校验依赖拓扑 + `PluginLifecycleGate` + 锁外释放句柄，当帧热生效。
pub fn toggle_plugin_enabled(
    app: Entity<AppState>,
    plugin_id: String,
    force_cascade: bool,
    cx: &mut App,
) {
    enum Action {
        NotFound,
        Incompatible(String),
        NeedConfirm {
            plugin_name: String,
            dependents: Vec<String>,
        },
        EnableNow {
            plugin_name: String,
        },
        DisableNow {
            plugin_name: String,
        },
    }

    let action = {
        let state = app.read(cx);
        if let Some(plugin) = state.plugin_manager.registry.get(&plugin_id) {
            match &plugin.state {
                PluginState::Incompatible { reason } => Action::Incompatible(reason.clone()),
                PluginState::Enabled => {
                    let dependents = state
                        .plugin_manager
                        .dependents_affected_by_disable(&plugin_id);
                    if !dependents.is_empty() && !force_cascade {
                        Action::NeedConfirm {
                            plugin_name: plugin.manifest.name.clone(),
                            dependents,
                        }
                    } else {
                        Action::DisableNow {
                            plugin_name: plugin.manifest.name.clone(),
                        }
                    }
                }
                PluginState::Disabled | PluginState::Faulted { .. } => Action::EnableNow {
                    plugin_name: plugin.manifest.name.clone(),
                },
            }
        } else {
            Action::NotFound
        }
    };

    match action {
        Action::NotFound => {
            app.update(cx, |state, cx| {
                let msg = format!("未找到插件: {plugin_id}");
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
                cx.notify();
            });
        }
        Action::Incompatible(reason) => {
            app.update(cx, |state, cx| {
                let msg = format!("插件 {plugin_id} 与当前宿主不兼容: {reason}");
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
                cx.notify();
            });
        }
        Action::NeedConfirm {
            plugin_name,
            dependents,
        } => {
            app.update(cx, |state, cx| {
                let dep_labels: Vec<String> = dependents
                    .iter()
                    .map(|id| {
                        state
                            .plugin_manager
                            .registry
                            .get(id)
                            .map(|p| p.manifest.name.clone())
                            .unwrap_or_else(|| id.clone())
                    })
                    .collect();
                state.plugins_ui.pending_confirm = Some(PendingPluginConfirm {
                    title: format!("确认禁用 {plugin_name}"),
                    summary: format!(
                        "禁用后将同时停用依赖它的 {} 个插件：{}",
                        dep_labels.len(),
                        dep_labels.join("、")
                    ),
                    kind: PendingConfirmKind::DisableWithDependents {
                        plugin_id: plugin_id.clone(),
                        dependents,
                    },
                });
                cx.notify();
            });
        }
        Action::EnableNow { plugin_name } => {
            app.update(cx, |state, cx| {
                state.plugin_runtime.clear_fault(&plugin_id);
                state.plugins_ui.last_error = None;
                state.plugins_ui.pending_confirm = None;

                // 若用户显式启用观鸟工作流插件，但当前处于 Disabled 或 Auto(无历史/无鸟类AI)，切到 Enabled 保证即刻生效
                if photo_plugin::plugin_ids::enables_birding_workflow(&plugin_id)
                    && state.app_config.plugins.birding_workflow != BirdingWorkflowMode::Enabled
                {
                    state.app_config.plugins.birding_workflow = BirdingWorkflowMode::Enabled;
                    state.plugin_manager.config.birding_workflow = BirdingWorkflowMode::Enabled;
                }

                if let Err(err) = state.plugin_manager.set_plugin_enabled(&plugin_id, true) {
                    let msg = format!("启用插件失败: {err}");
                    state.plugins_ui.last_error = Some(msg.clone());
                    state.set_status_message(msg);
                    cx.notify();
                    return;
                }

                state.app_config.plugins.disabled = state.plugin_manager.config.disabled.clone();
                state.save_config();
                state.rescan_plugins(cx);

                if let Some(p) = state.plugin_manager.registry.get(&plugin_id)
                    && !p.missing_requires.is_empty()
                {
                    let msg = format!(
                        "已解除 {plugin_name} 禁用状态，但缺少强依赖：{}",
                        p.missing_requires.join("、")
                    );
                    state.plugins_ui.last_error = Some(msg.clone());
                    state.set_status_message(msg);
                } else {
                    state.set_status_message(format!("已启用插件：{plugin_name}"));
                }
                cx.notify();
            });
        }
        Action::DisableNow { plugin_name } => {
            let gate_acquired = app
                .read(cx)
                .plugin_lifecycle_gate
                .try_begin_unload(&plugin_id);
            if !gate_acquired {
                app.update(cx, |state, cx| {
                    state.set_status_message("该插件正在卸载中，请稍候");
                    cx.notify();
                });
                return;
            }

            if app.read(cx).is_recognizer_active_busy(cx) {
                app.read(cx).plugin_lifecycle_gate.finish_unload(&plugin_id);
                app.update(cx, |state, cx| {
                    let msg = "当前有推理任务正在执行，请等待或取消后再禁用插件";
                    state.plugins_ui.last_error = Some(msg.to_string());
                    state.set_status_message(msg);
                    cx.notify();
                });
                return;
            }

            let taken = app.update(cx, |state, _| take_all_inference_handles(state));

            // 驱逐推理服务中该插件（含级联禁用依赖）的模型缓存，并在后台线程终止其进程池实例。
            let (shutdown_ids, evict_targets): (Vec<String>, Vec<(String, PathBuf)>) = {
                let state = app.read(cx);
                let mut ids = state
                    .plugin_manager
                    .dependents_affected_by_disable(&plugin_id);
                ids.push(plugin_id.clone());
                let evicts = ids
                    .iter()
                    .filter_map(|id| {
                        state
                            .plugin_manager
                            .registry
                            .get(id)
                            .and_then(|p| p.install_dir.clone())
                            .map(|dir| (id.clone(), dir))
                    })
                    .collect();
                (ids, evicts)
            };
            // 进程关闭、模型析构、驱逐与关停 broker 都在后台线程执行，绝不阻塞 GPUI 主线程。
            let app_task = app.clone();
            let plugin_id_task = plugin_id.clone();
            let plugin_name_task = plugin_name.clone();
            cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                async_cx
                    .background_executor()
                    .spawn(async move {
                        drop(taken);
                        for id in &shutdown_ids {
                            photo_plugin::process::shutdown_plugin(id);
                        }
                        for (id, dir) in evict_targets {
                            if let Err(err) = photo_plugin::broker::evict_plugin(&id, &dir) {
                                tracing::warn!(
                                    plugin = %id,
                                    "驱逐插件推理缓存失败，关闭推理服务兜底: {err}"
                                );
                                photo_plugin::broker::shutdown_broker();
                            }
                        }
                    })
                    .await;
                let _ = async_cx.update(|cx| {
                    // 驱逐期间若又启动推理任务，放弃本次禁用并释放门控。
                    if app_task.read(cx).is_recognizer_active_busy(cx) {
                        app_task
                            .read(cx)
                            .plugin_lifecycle_gate
                            .finish_unload(&plugin_id_task);
                        app_task.update(cx, |state, cx| {
                            let msg = "当前有推理任务正在执行，请等待或取消后再禁用插件";
                            state.plugins_ui.last_error = Some(msg.to_string());
                            state.set_status_message(msg);
                            cx.notify();
                        });
                        return;
                    }
                    app_task.update(cx, |state, cx| {
                        state.plugins_ui.last_error = None;
                        state.plugins_ui.pending_confirm = None;
                        state.plugin_runtime.unregister(&plugin_id_task);

                        match state
                            .plugin_manager
                            .set_plugin_enabled(&plugin_id_task, false)
                        {
                            Ok(affected) => {
                                state.app_config.plugins.disabled =
                                    state.plugin_manager.config.disabled.clone();
                                state.save_config();
                                state.rescan_plugins(cx);
                                if affected.len() > 1 {
                                    state.set_status_message(format!(
                                        "已禁用 {plugin_name_task} 及 {} 个依赖插件",
                                        affected.len() - 1
                                    ));
                                } else {
                                    state.set_status_message(format!(
                                        "已禁用插件：{plugin_name_task}"
                                    ));
                                }
                            }
                            Err(err) => {
                                let msg = format!("禁用插件失败: {err}");
                                state.plugins_ui.last_error = Some(msg.clone());
                                state.set_status_message(msg);
                            }
                        }
                        state.plugin_lifecycle_gate.finish_unload(&plugin_id_task);
                        cx.notify();
                    });
                });
            })
            .detach();
        }
    }
}

/// 从本地 `.pp` 插件包或插件目录安装，首次遇到高权限声明时弹出内联单步确认。
pub fn install_plugin_from_path(
    app: Entity<AppState>,
    path: PathBuf,
    confirmed_perms: bool,
    cx: &mut App,
) {
    if !path.exists() {
        app.update(cx, |state, cx| {
            let msg = format!("插件路径不存在：{}", path.display());
            state.plugins_ui.last_error = Some(msg.clone());
            state.set_status_message(msg);
            cx.notify();
        });
        return;
    }

    let is_archive = path.is_file();
    let is_bundle = is_archive
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ppb"));
    let user_dir = match effective_user_plugins_dir(app.read(cx)) {
        Ok(dir) => dir,
        Err(err) => {
            app.update(cx, |state, cx| {
                let msg = err.to_string();
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
                cx.notify();
            });
            return;
        }
    };

    // 先在后台线程检查清单与敏感权限（含 Network / FsExport / PhotoDelete），避免阻塞 GPUI 主线程。
    if !confirmed_perms {
        let app_bg = app.clone();
        let path_bg = path.clone();
        app.update(cx, |state, cx| {
            state.set_status_message("正在读取插件清单与权限声明…");
            cx.notify();
        });
        cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
            let preview_res: Result<Vec<PluginManifest>, PluginError> = async_cx
                .background_executor()
                .spawn(async move {
                    if is_bundle {
                        installer::preview_bundle_archive(&path_bg)
                    } else if is_archive {
                        installer::preview_archive(&path_bg).map(|m| vec![m])
                    } else {
                        PluginManifest::from_toml_file(&path_bg.join("plugin.toml"))
                            .map(|m| vec![m])
                    }
                })
                .await;

            let _ = async_cx.update(|cx| match preview_res {
                Ok(manifests) => {
                    let elevated: Vec<PluginPermission> = manifests
                        .iter()
                        .flat_map(|m| m.permissions.iter().copied())
                        .filter(|p| {
                            matches!(
                                p,
                                PluginPermission::Network
                                    | PluginPermission::FsExport
                                    | PluginPermission::PhotoDelete
                            )
                        })
                        .collect();
                    let mut all_permissions: Vec<PluginPermission> = manifests
                        .iter()
                        .flat_map(|m| m.permissions.iter().copied())
                        .collect();
                    all_permissions.sort_by_key(|p| format!("{p:?}"));
                    all_permissions.dedup();
                    if !elevated.is_empty() {
                        let source_label = path
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        let (title, summary) = if is_bundle {
                            let names: Vec<String> = manifests
                                .iter()
                                .map(|m| format!("{} v{}", m.name, m.version))
                                .collect();
                            (
                                format!(
                                    "确认安装套装 {}（{} 个插件）",
                                    source_label,
                                    manifests.len()
                                ),
                                format!(
                                    "包含：{}；声明高敏感权限：{}",
                                    names.join("、"),
                                    elevated
                                        .iter()
                                        .map(|p| p.display_name())
                                        .collect::<Vec<_>>()
                                        .join("、")
                                ),
                            )
                        } else {
                            let manifest = &manifests[0];
                            (
                                format!("确认安装 {} ({})", manifest.name, manifest.version),
                                format!(
                                    "来自 {}，声明高敏感权限：{}",
                                    source_label,
                                    elevated
                                        .iter()
                                        .map(|p| p.display_name())
                                        .collect::<Vec<_>>()
                                        .join("、")
                                ),
                            )
                        };
                        app_bg.update(cx, |state, cx| {
                            state.plugins_ui.pending_confirm = Some(PendingPluginConfirm {
                                title,
                                summary,
                                kind: PendingConfirmKind::InstallWithPermissions {
                                    source_label,
                                    archive_or_dir: path,
                                    is_archive,
                                    permissions: all_permissions,
                                },
                            });
                            cx.notify();
                        });
                    } else {
                        install_plugin_from_path(app_bg, path, true, cx);
                    }
                }
                Err(err) => {
                    app_bg.update(cx, |state, cx| {
                        let msg = format!("读取插件包失败：{err}");
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                        cx.notify();
                    });
                }
            });
        })
        .detach();
        return;
    }

    if app.read(cx).is_recognizer_active_busy(cx) {
        app.update(cx, |state, cx| {
            let msg = "当前有推理任务正在运行，请等待完成或取消后再安装/更新插件";
            state.plugins_ui.last_error = Some(msg.to_string());
            state.set_status_message(msg);
            cx.notify();
        });
        return;
    }

    let taken = app.update(cx, |state, cx| {
        state.plugins_ui.pending_confirm = None;
        state.plugins_ui.last_error = None;
        state.set_status_message("正在校验并安装插件包…");
        cx.notify();
        take_all_inference_handles(state)
    });

    let source_label = if is_bundle {
        path.file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    } else {
        String::new()
    };
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let res: Result<Vec<photo_plugin::InstalledPlugin>, PluginError> = async_cx
            .background_executor()
            .spawn(async move {
                // 在后台线程停止插件进程池、析构模型句柄并关闭推理服务，绝不阻塞主线程。
                drop(taken);
                photo_plugin::process::shutdown_all();
                photo_plugin::broker::shutdown_broker();
                if is_bundle {
                    installer::install_bundle_archive(&path, &user_dir)
                        .map(|(_bundle, plugins)| plugins)
                } else if is_archive {
                    installer::install_archive(&path, &user_dir).map(|p| vec![p])
                } else {
                    installer::install_directory(&path, &user_dir).map(|p| vec![p])
                }
            })
            .await;

        let _ = async_cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.plugin_runtime.shutdown_all();
                match res {
                    Ok(installed) => {
                        let mut ids = Vec::new();
                        for plugin in &installed {
                            let id = plugin.manifest.id.clone();
                            state.app_config.plugins.disabled.remove(&id);
                            state.plugin_manager.config.disabled.remove(&id);
                            ids.push(id);
                        }
                        state.save_config();
                        state.rescan_plugins(cx);
                        state.plugins_ui.tab = PluginsDialogTab::Installed;
                        state.plugins_ui.last_error = None;
                        if installed.len() == 1 {
                            let plugin = &installed[0];
                            let id = plugin.manifest.id.clone();
                            let name = plugin.manifest.name.clone();
                            let ver = plugin.manifest.version.clone();
                            state.plugins_ui.selected_id = Some(id);
                            state.set_status_message(format!("已安装插件：{name} v{ver}"));
                        } else {
                            let ids_list: Vec<String> = installed
                                .iter()
                                .map(|p| format!("{} v{}", p.manifest.name, p.manifest.version))
                                .collect();
                            state.plugins_ui.selected_id = ids.first().cloned();
                            state.set_status_message(format!(
                                "已安装套装 {}（{} 个插件）：{}",
                                source_label,
                                installed.len(),
                                ids_list.join("、")
                            ));
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        let msg = format!("安装插件失败：{err}");
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                        // 安装失败时恢复已启用插件的运行时执行器，避免 UI 停留在未注册状态
                        state.rescan_plugins(cx);
                        cx.notify();
                    }
                }
            });
        });
    })
    .detach();
}

/// 卸载用户已安装插件（经过 `PluginLifecycleGate` + 后台线程停进程/删目录，绝不阻塞主线程）。
pub fn uninstall_plugin(app: Entity<AppState>, plugin_id: String, cx: &mut App) {
    if !app
        .read(cx)
        .plugin_lifecycle_gate
        .try_begin_unload(&plugin_id)
    {
        app.update(cx, |state, cx| {
            state.set_status_message("插件正在卸载中，请稍候");
            cx.notify();
        });
        return;
    }

    if app.read(cx).is_recognizer_active_busy(cx) {
        app.read(cx).plugin_lifecycle_gate.finish_unload(&plugin_id);
        app.update(cx, |state, cx| {
            let msg = "当前有推理任务正在执行，请等待或取消后再卸载插件";
            state.plugins_ui.last_error = Some(msg.to_string());
            state.set_status_message(msg);
            cx.notify();
        });
        return;
    }

    let prep: Result<(PathBuf, PathBuf), PluginError> = {
        let state = app.read(cx);
        let Some(plugin) = state.plugin_manager.registry.get(&plugin_id) else {
            state.plugin_lifecycle_gate.finish_unload(&plugin_id);
            let msg = format!("卸载插件失败：未找到插件 {plugin_id}");
            app.update(cx, |s, cx| {
                s.plugins_ui.last_error = Some(msg.clone());
                s.set_status_message(msg);
                cx.notify();
            });
            return;
        };
        if !plugin.origin.is_uninstallable() {
            Err(PluginError::NotUninstallable(plugin_id.clone()))
        } else {
            let user_dir = state
                .plugin_manager
                .user_dir
                .clone()
                .ok_or_else(|| PluginError::NotUninstallable(plugin_id.clone()));
            let install_dir = plugin
                .install_dir
                .clone()
                .ok_or_else(|| PluginError::NotUninstallable(plugin_id.clone()));
            user_dir.and_then(|ud| install_dir.map(|id| (id, ud)))
        }
    };
    let (install_dir, user_dir) = match prep {
        Ok(pair) => pair,
        Err(err) => {
            app.read(cx).plugin_lifecycle_gate.finish_unload(&plugin_id);
            app.update(cx, |state, cx| {
                let msg = format!("卸载插件失败：{err}");
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
                cx.notify();
            });
            return;
        }
    };

    let taken = app.update(cx, |state, cx| {
        state.plugins_ui.last_error = None;
        state.set_status_message(format!("正在卸载插件 {plugin_id}…"));
        cx.notify();
        take_all_inference_handles(state)
    });

    let plugin_id_bg = plugin_id.clone();
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let res: Result<(), PluginError> = async_cx
            .background_executor()
            .spawn(async move {
                drop(taken);
                photo_plugin::process::shutdown_plugin(&plugin_id_bg);
                photo_plugin::broker::shutdown_broker();
                installer::uninstall_plugin_dir(&plugin_id_bg, &install_dir, &user_dir)
            })
            .await;

        let _ = async_cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.plugin_runtime.unregister(&plugin_id);
                match res {
                    Ok(()) => {
                        state.plugin_manager.config.disabled.remove(&plugin_id);
                        state.app_config.plugins.disabled =
                            state.plugin_manager.config.disabled.clone();
                        state.save_config();
                        state.rescan_plugins(cx);
                        if state.plugins_ui.selected_id.as_deref() == Some(plugin_id.as_str())
                            && state.plugin_manager.registry.get(&plugin_id).is_none()
                        {
                            state.plugins_ui.selected_id = None;
                        }
                        if state
                            .plugins_ui
                            .verify_report
                            .as_ref()
                            .is_some_and(|(id, _)| id == &plugin_id)
                        {
                            state.plugins_ui.verify_report = None;
                        }
                        state.set_status_message(format!("已卸载插件：{plugin_id}"));
                    }
                    Err(err) => {
                        let msg = format!("卸载插件失败：{err}");
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                        state.rescan_plugins(cx);
                    }
                }
                state.plugin_lifecycle_gate.finish_unload(&plugin_id);
                cx.notify();
            });
        });
    })
    .detach();
}

/// 回滚插件到 `.backup/<id>` 上一可用版本，或退回被覆盖的随包预装版本（后台线程执行，不阻塞主线程）。
pub fn rollback_plugin(app: Entity<AppState>, plugin_id: String, cx: &mut App) {
    if !app
        .read(cx)
        .plugin_lifecycle_gate
        .try_begin_unload(&plugin_id)
    {
        return;
    }

    if app.read(cx).is_recognizer_active_busy(cx) {
        app.read(cx).plugin_lifecycle_gate.finish_unload(&plugin_id);
        app.update(cx, |state, cx| {
            let msg = "当前有推理任务正在执行，请等待或取消后再回滚插件";
            state.plugins_ui.last_error = Some(msg.to_string());
            state.set_status_message(msg);
            cx.notify();
        });
        return;
    }

    let (has_backup, shadows_preinstalled, install_dir, user_dir) = {
        let state = app.read(cx);
        let (has_backup, shadows_preinstalled, install_dir) = state
            .plugin_manager
            .registry
            .get(&plugin_id)
            .map(|p| (p.has_backup, p.shadows_preinstalled, p.install_dir.clone()))
            .unwrap_or((false, false, None));
        let user_dir = state.plugin_manager.user_dir.clone();
        (has_backup, shadows_preinstalled, install_dir, user_dir)
    };

    let taken = app.update(cx, |state, cx| {
        state.plugins_ui.last_error = None;
        state.set_status_message(format!("正在回滚插件 {plugin_id}…"));
        cx.notify();
        take_all_inference_handles(state)
    });

    let plugin_id_bg = plugin_id.clone();
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let res: Result<(String, bool), PluginError> = async_cx
            .background_executor()
            .spawn(async move {
                drop(taken);
                photo_plugin::process::shutdown_plugin(&plugin_id_bg);
                photo_plugin::broker::shutdown_broker();
                let Some(ud) = user_dir else {
                    return Err(PluginError::InvalidManifest(
                        "未配置用户插件安装目录".into(),
                    ));
                };
                if has_backup {
                    installer::rollback_plugin(&plugin_id_bg, &ud)
                        .map(|p| (format!("已回滚至上一版本 v{}", p.manifest.version), false))
                } else if shadows_preinstalled {
                    let idir = install_dir
                        .ok_or_else(|| PluginError::NotUninstallable(plugin_id_bg.clone()))?;
                    installer::uninstall_plugin_dir(&plugin_id_bg, &idir, &ud)
                        .map(|()| ("已移除用户覆盖包并恢复随包预装版本".to_string(), true))
                } else {
                    Err(PluginError::NoBackup(plugin_id_bg))
                }
            })
            .await;

        let _ = async_cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.plugin_runtime.unregister(&plugin_id);
                match res {
                    Ok((msg, removed_override)) => {
                        if removed_override {
                            state.plugin_manager.config.disabled.remove(&plugin_id);
                        }
                        state.app_config.plugins.disabled =
                            state.plugin_manager.config.disabled.clone();
                        state.save_config();
                        state.rescan_plugins(cx);
                        state.set_status_message(msg);
                    }
                    Err(err) => {
                        let msg = format!("回滚插件失败：{err}");
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                        state.rescan_plugins(cx);
                    }
                }
                state.plugin_lifecycle_gate.finish_unload(&plugin_id);
                cx.notify();
            });
        });
    })
    .detach();
}

/// 在后台线程校验插件全部声明文件的大小与 SHA-256 哈希。
pub fn verify_plugin(app: Entity<AppState>, plugin_id: String, cx: &mut App) {
    let registry = app.read(cx).plugin_manager.registry.clone();
    app.update(cx, |state, cx| {
        state.set_status_message(format!("正在校验 {plugin_id} 文件完整性…"));
        cx.notify();
    });

    let plugin_id_bg = plugin_id.clone();
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let report: Result<usize, String> = async_cx
            .background_executor()
            .spawn(async move {
                match registry.verify_plugin_files(&plugin_id_bg) {
                    Ok(results) => {
                        let failed: Vec<String> = results
                            .iter()
                            .filter(|r| !r.ok)
                            .map(|r| {
                                format!("{}: {}", r.path, r.error.as_deref().unwrap_or("校验失败"))
                            })
                            .collect();
                        if failed.is_empty() {
                            Ok(results.len())
                        } else {
                            Err(failed.join("; "))
                        }
                    }
                    Err(e) => Err(e.to_string()),
                }
            })
            .await;

        let _ = async_cx.update(|cx| {
            app.update(cx, |state, cx| {
                let msg = match &report {
                    Ok(n) => format!("完整性校验通过：共 {n} 个文件 SHA-256 一致"),
                    Err(err) => format!("完整性校验发现异常：{err}"),
                };
                state.plugins_ui.verify_report = Some((plugin_id, report));
                state.set_status_message(msg);
                cx.notify();
            });
        });
    })
    .detach();
}

/// 刷新远端 `registry.json` 索引（依次尝试 `plugins.repositories`，空列表回退官方内置目录）。
pub fn refresh_remote_registry(app: Entity<AppState>, cx: &mut App) {
    let repos = app.update(cx, |state, cx| {
        state.plugins_ui.remote_loading = true;
        state.plugins_ui.remote_error = None;
        cx.notify();
        state.app_config.plugins.repositories.clone()
    });

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let result: Result<RemoteRegistry, String> = async_cx
            .background_executor()
            .spawn(async move {
                if repos.is_empty() {
                    return Ok(builtin_default_registry());
                }
                let mut last_err = None;
                for url in repos {
                    let trimmed = url.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match fetch_registry(trimmed) {
                        Ok(reg) => return Ok(reg),
                        Err(e) => last_err = Some(format!("{trimmed}: {e}")),
                    }
                }
                Err(last_err.unwrap_or_else(|| "未配置有效插件仓库地址".to_string()))
            })
            .await;

        let _ = async_cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.plugins_ui.remote_loading = false;
                match result {
                    Ok(reg) => {
                        state.plugins_ui.remote_registry = reg;
                        state.plugins_ui.remote_error = None;
                        state.set_status_message("已刷新插件市场索引");
                    }
                    Err(err) => {
                        state.plugins_ui.remote_error = Some(err.clone());
                        state.set_status_message(format!("刷新插件市场失败：{err}"));
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// 发起远端插件下载并原子安装，实时同步字节进度到 `plugins_ui.download_tasks`。
pub fn start_plugin_download(
    app: Entity<AppState>,
    plugin: RemotePlugin,
    resolved: ResolvedRelease,
    confirmed_perms: bool,
    cx: &mut App,
) {
    // 非官方源首次下载需要确认
    if !confirmed_perms && plugin.vendor.as_deref() != Some("Pitta Official") {
        app.update(cx, |state, cx| {
            let known_permissions = state
                .plugin_manager
                .registry
                .get(&plugin.id)
                .map(|inst| inst.manifest.permissions.clone())
                .unwrap_or_default();
            let perm_hint = if known_permissions.is_empty() {
                "；安装解包后将核验清单权限"
            } else {
                ""
            };
            state.plugins_ui.pending_confirm = Some(PendingPluginConfirm {
                title: format!(
                    "确认下载并安装 {} v{}",
                    plugin.name, resolved.release.version
                ),
                summary: format!(
                    "来源：{}，大小 {:.1} MiB{}",
                    plugin.vendor.as_deref().unwrap_or("第三方源"),
                    resolved.release.size_bytes as f64 / (1024.0 * 1024.0),
                    perm_hint
                ),
                kind: PendingConfirmKind::RemoteInstall {
                    plugin_id: plugin.id.clone(),
                    resolved,
                    plugin_name: plugin.name,
                    permissions: known_permissions,
                },
            });
            cx.notify();
        });
        return;
    }

    // 避免同一插件重复排队下载
    if app
        .read(cx)
        .plugins_ui
        .download_tasks
        .iter()
        .any(|t| t.plugin_id == plugin.id)
    {
        return;
    }

    // 若已安装同名插件且当前有推理任务占用文件句柄，阻止覆盖
    let already_installed = app
        .read(cx)
        .plugin_manager
        .registry
        .get(&plugin.id)
        .is_some();
    let mut taken_handles: Option<TakenInferenceHandles> = None;
    if already_installed {
        if !app
            .read(cx)
            .plugin_lifecycle_gate
            .try_begin_unload(&plugin.id)
        {
            return;
        }
        if app.read(cx).is_recognizer_active_busy(cx) {
            app.read(cx).plugin_lifecycle_gate.finish_unload(&plugin.id);
            app.update(cx, |state, cx| {
                let msg = "当前有推理任务正在执行，请等待或取消后再更新插件";
                state.plugins_ui.last_error = Some(msg.to_string());
                state.set_status_message(msg);
                cx.notify();
            });
            return;
        }
        taken_handles = Some(app.update(cx, |state, _| take_all_inference_handles(state)));
    }

    let user_dir = match effective_user_plugins_dir(app.read(cx)) {
        Ok(dir) => dir,
        Err(err) => {
            if let Some(taken) = taken_handles {
                cx.background_executor()
                    .spawn(async move {
                        drop(taken);
                    })
                    .detach();
            }
            if already_installed {
                app.read(cx).plugin_lifecycle_gate.finish_unload(&plugin.id);
            }
            app.update(cx, |state, cx| {
                let msg = err.to_string();
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
                cx.notify();
            });
            return;
        }
    };

    let mirrors = {
        let reg_mirrors = &app.read(cx).plugins_ui.remote_registry.mirrors;
        if reg_mirrors.is_empty() {
            builtin_default_registry().mirrors
        } else {
            reg_mirrors.clone()
        }
    };

    let cancel = Arc::new(AtomicBool::new(false));
    let progress_done = Arc::new(AtomicU64::new(0));
    let progress_total = Arc::new(AtomicU64::new(resolved.release.size_bytes));
    let plugin_id = plugin.id.clone();
    let plugin_name = plugin.name.clone();
    let release = resolved.release.clone();
    let total_bytes = release.size_bytes;

    app.update(cx, |state, cx| {
        state.plugins_ui.pending_confirm = None;
        state.plugins_ui.last_error = None;
        state.plugins_ui.download_tasks.push(PluginDownloadTask {
            plugin_id: plugin_id.clone(),
            title: plugin_name.clone(),
            done_bytes: 0,
            total_bytes,
            started_at: Instant::now(),
            cancel: cancel.clone(),
            cancelling: false,
        });
        state.set_status_message(format!("开始下载：{plugin_name} v{}", release.version));
        cx.notify();
    });

    let (tx, rx) = std::sync::mpsc::channel::<Result<photo_plugin::InstalledPlugin, PluginError>>();
    let cancel_bg = cancel.clone();
    let done_bg = progress_done.clone();
    let total_bg = progress_total.clone();
    let plugin_id_bg = plugin_id.clone();

    std::thread::Builder::new()
        .name(format!("plugin-dl-{}", plugin_id))
        .spawn(move || {
            if already_installed {
                drop(taken_handles);
                photo_plugin::process::shutdown_plugin(&plugin_id_bg);
                photo_plugin::broker::shutdown_broker();
            }
            let res = download_and_install_release(
                &mirrors,
                &release,
                &user_dir,
                &cancel_bg,
                |done, total| {
                    done_bg.store(done, Ordering::Relaxed);
                    if total > 0 {
                        total_bg.store(total, Ordering::Relaxed);
                    }
                },
            );
            let _ = tx.send(res);
        })
        .ok();

    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let outcome = loop {
            match rx.try_recv() {
                Ok(res) => break Ok(res),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    let done = progress_done.load(Ordering::Relaxed);
                    let total = progress_total.load(Ordering::Relaxed);
                    let is_cancelling = cancel.load(Ordering::Relaxed);
                    let _ = async_cx.update(|cx| {
                        app.update(cx, |state, cx| {
                            if let Some(task) = state
                                .plugins_ui
                                .download_tasks
                                .iter_mut()
                                .find(|t| t.plugin_id == plugin_id)
                            {
                                task.done_bytes = done;
                                task.total_bytes = total;
                                task.cancelling = is_cancelling;
                            }
                            cx.notify();
                        });
                    });
                    async_cx
                        .background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    break Err("插件下载线程异常退出".to_string());
                }
            }
        };

        let _ = async_cx.update(|cx| {
            app.update(cx, |state, cx| {
                state
                    .plugins_ui
                    .download_tasks
                    .retain(|t| t.plugin_id != plugin_id);
                if already_installed {
                    state.plugin_runtime.unregister(&plugin_id);
                    state.plugin_lifecycle_gate.finish_unload(&plugin_id);
                }
                match outcome {
                    Ok(Ok(installed)) => {
                        let ver = installed.manifest.version.clone();
                        state.app_config.plugins.disabled.remove(&plugin_id);
                        state.plugin_manager.config.disabled.remove(&plugin_id);
                        state.save_config();
                        state.rescan_plugins(cx);
                        state.set_status_message(format!("已安装插件：{plugin_name} v{ver}"));
                    }
                    Ok(Err(PluginError::Cancelled)) => {
                        state.set_status_message(format!("已取消下载：{plugin_name}"));
                        if already_installed {
                            state.rescan_plugins(cx);
                        }
                    }
                    Ok(Err(err)) => {
                        let msg = format!("下载安装 {plugin_name} 失败：{err}");
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                        if already_installed {
                            state.rescan_plugins(cx);
                        }
                    }
                    Err(msg) => {
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                        if already_installed {
                            state.rescan_plugins(cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// 一键安装推荐场景套装（自动跳过已安装且兼容的子插件，只下载缺口或过期项）。
pub fn start_bundle_install(app: Entity<AppState>, bundle_id: String, cx: &mut App) {
    let plan: Vec<(RemotePlugin, ResolvedRelease)> = {
        let state = app.read(cx);
        let plugin_ids: Vec<String> = state
            .plugins_ui
            .remote_registry
            .bundles
            .iter()
            .find(|b| b.id == bundle_id)
            .map(|b| b.plugins.clone())
            .unwrap_or_else(|| {
                builtin_bundles()
                    .into_iter()
                    .find(|b| b.id == bundle_id)
                    .map(|b| b.plugin_ids.iter().map(|s| s.to_string()).collect())
                    .unwrap_or_default()
            });

        let host_ver = photo_plugin::host_version();
        let mut items = Vec::new();
        for pid in plugin_ids {
            let needs_install = match state.plugin_manager.registry.get(&pid) {
                None => true,
                Some(inst) => matches!(inst.state, PluginState::Incompatible { .. }),
            };
            if !needs_install {
                continue;
            }
            if let Some(rp) = state
                .plugins_ui
                .remote_registry
                .plugins
                .iter()
                .find(|p| p.id == pid)
            {
                let res = resolve_best_release(
                    rp,
                    &host_ver,
                    photo_plugin::HOST_MAX_ONNX_OPSET,
                    photo_plugin::SUPPORTED_WIT_WORLDS,
                    "desktop",
                );
                if let Some(resolved) = res.resolved {
                    items.push((rp.clone(), resolved));
                }
            }
        }
        items
    };

    if plan.is_empty() {
        app.update(cx, |state, cx| {
            let (all_installed, unresolved): (bool, Vec<String>) = {
                let list: Vec<String> = state
                    .plugins_ui
                    .remote_registry
                    .bundles
                    .iter()
                    .find(|b| b.id == bundle_id)
                    .map(|b| b.plugins.clone())
                    .unwrap_or_else(|| {
                        builtin_bundles()
                            .into_iter()
                            .find(|b| b.id == bundle_id)
                            .map(|b| b.plugin_ids.iter().map(|s| s.to_string()).collect())
                            .unwrap_or_default()
                    });
                let installed_all =
                    list.iter().all(|pid| {
                        state.plugin_manager.registry.get(pid).is_some_and(|inst| {
                            !matches!(inst.state, PluginState::Incompatible { .. })
                        })
                    });
                let missing: Vec<String> = list
                    .into_iter()
                    .filter(|pid| {
                        state
                            .plugins_ui
                            .remote_registry
                            .plugins
                            .iter()
                            .find(|p| &p.id == pid)
                            .and_then(|rp| {
                                resolve_best_release(
                                    rp,
                                    &photo_plugin::host_version(),
                                    photo_plugin::HOST_MAX_ONNX_OPSET,
                                    photo_plugin::SUPPORTED_WIT_WORLDS,
                                    "desktop",
                                )
                                .resolved
                            })
                            .is_none()
                    })
                    .collect();
                (installed_all, missing)
            };
            if all_installed {
                state.set_status_message("该套装中的插件均已安装且兼容");
            } else if !unresolved.is_empty() {
                let msg = format!(
                    "套装内有 {} 个插件暂无兼容版本或未在市场中找到：{}",
                    unresolved.len(),
                    unresolved.join("、")
                );
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
            } else {
                state.set_status_message("未找到可安装的套装组件，请刷新市场目录后重试");
            }
            cx.notify();
        });
        return;
    }

    for (rp, resolved) in plan {
        start_plugin_download(app.clone(), rp, resolved, true, cx);
    }
}

/// 更新全部有兼容新版或可修复隔离态的已安装插件。
pub fn update_all_compatible(app: Entity<AppState>, cx: &mut App) {
    let queue: Vec<(RemotePlugin, ResolvedRelease)> = {
        let state = app.read(cx);
        let resolutions = state
            .plugin_manager
            .resolve_remote_registry(&state.plugins_ui.remote_registry);
        let mut out = Vec::new();
        for res in resolutions {
            let Some(resolved) = res.resolved else {
                continue;
            };
            let Some(installed) = state.plugin_manager.registry.get(&res.plugin_id) else {
                continue;
            };
            let is_incompatible = matches!(installed.state, PluginState::Incompatible { .. });
            let has_newer = semver::Version::parse(resolved.release.version.trim())
                .ok()
                .zip(installed.manifest.parsed_version().ok())
                .is_some_and(|(remote_v, local_v)| remote_v > local_v);
            if (is_incompatible || has_newer)
                && let Some(rp) = state
                    .plugins_ui
                    .remote_registry
                    .plugins
                    .iter()
                    .find(|p| p.id == res.plugin_id)
            {
                out.push((rp.clone(), resolved));
            }
        }
        out
    };

    if queue.is_empty() {
        app.update(cx, |state, cx| {
            state.set_status_message("所有已安装插件均为当前宿主最新兼容版本");
            cx.notify();
        });
        return;
    }

    for (rp, resolved) in queue {
        start_plugin_download(app.clone(), rp, resolved, true, cx);
    }
}

/// 切换「观鸟 / 纯摄影 / 自动」一键工作流预设，立即联动观鸟工作流插件组。
pub fn set_birding_workflow_mode(app: Entity<AppState>, mode: BirdingWorkflowMode, cx: &mut App) {
    app.update(cx, |state, cx| {
        state.app_config.plugins.birding_workflow = mode;
        state.plugin_manager.config.birding_workflow = mode;
        state.save_config();
        state.rescan_plugins(cx);
        let label = match mode {
            BirdingWorkflowMode::Auto => "自动（随 AI 与观鸟历史自适应）",
            BirdingWorkflowMode::Enabled => "观鸟工作流（启用名录与记录互通）",
            BirdingWorkflowMode::Disabled => "纯摄影暗房（精简观鸟专项入口）",
        };
        state.set_status_message(format!("已切换工作流模式：{label}"));
        cx.notify();
    });
}

/// 弹系统文件选择器挑选 `.pp` 插件包或插件清单并触发本地安装。
pub fn pick_local_plugin_archive_async(window: &mut Window, cx: &mut Context<AppState>) {
    cx.spawn_in(window, async move |weak, async_cx| {
        let rx: std::sync::mpsc::Receiver<Result<Option<PathBuf>, String>> = {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("plugin-archive-picker".into())
                .spawn(move || {
                    let _ = tx.send(pick_plugin_archive_file());
                })
                .ok();
            rx
        };

        let picked = loop {
            match rx.try_recv() {
                Ok(result) => break result,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    async_cx
                        .background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    break Err("文件选择线程异常退出".to_string());
                }
            }
        };

        let _ = async_cx.update(|_window, cx| {
            let Some(entity) = weak.upgrade() else {
                return;
            };
            match picked {
                Ok(Some(path)) => install_plugin_from_path(entity, path, false, cx),
                Ok(None) => {}
                Err(msg) => {
                    entity.update(cx, |state, cx| {
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(format!("选择插件包失败：{msg}"));
                        cx.notify();
                    });
                }
            }
        });
    })
    .detach();
}

fn pick_plugin_archive_file() -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "linux")]
    {
        let kde = std::env::var("XDG_CURRENT_DESKTOP")
            .map(|v| v.to_ascii_uppercase().contains("KDE"))
            .unwrap_or(false);
        for kind in crate::state::folder_picker::picker_order(kde) {
            let out = match kind {
                crate::state::folder_picker::PickerKind::Kdialog => {
                    std::process::Command::new("kdialog")
                        .args(["--getopenfilename", "", "Pitta 插件包 (*.pp *.ppb *.zip)"])
                        .output()
                }
                crate::state::folder_picker::PickerKind::Zenity => {
                    std::process::Command::new("zenity")
                        .args([
                            "--file-selection",
                            "--file-filter=Pitta 插件包 | *.pp *.ppb *.zip",
                        ])
                        .output()
                }
            };
            if let Ok(out) = out {
                if out.status.success() {
                    return Ok(crate::state::folder_picker::parse_picker_output(
                        &out.stdout,
                    ));
                }
                if out.status.code() == Some(1) {
                    return Ok(None);
                }
            }
        }
    }

    Ok(rfd::FileDialog::new()
        .add_filter("Pitta 插件包", &["pp", "ppb", "zip"])
        .pick_file())
}

/// 构造只读 `UiContextSnapshot` 供 `PluginRuntime::render_slot` 使用。
pub fn build_ui_context_snapshot(
    state: &AppState,
    plugin_id: &str,
    slot_id: &str,
) -> UiContextSnapshot {
    let active_folder = state
        .current_dir
        .as_ref()
        .map(|p| p.to_string_lossy().to_string());
    let selected_paths: Vec<String> = state
        .selected_indices
        .iter()
        .filter_map(|&idx| state.items.get(idx))
        .map(|m| rel_path_for_capture(state.current_dir.as_deref(), &m.primary_path))
        .collect();
    let writable_dir = state.current_dir.is_some() && !state.is_current_dir_removable();
    let active_photo = state
        .primary_selected_meta()
        .map(|m| photo_plugin::PhotoContextSummary {
            rel_path: rel_path_for_capture(state.current_dir.as_deref(), &m.primary_path),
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
                .to_string(),
            ),
            media_info: m
                .media_info
                .as_ref()
                .map(|info| photo_plugin::MediaInfoSummary {
                    duration_ms: info.duration_ms,
                    width: info.width,
                    height: info.height,
                    sample_rate: info.sample_rate,
                    channels: info.channels,
                    bit_depth: info.bit_depth,
                    codec: info.codec.clone(),
                    bitrate_kbps: info.bitrate_kbps,
                }),
        });
    let settings = state
        .app_config
        .plugins
        .settings
        .get(plugin_id)
        .and_then(|t| serde_json::to_value(t).ok())
        .unwrap_or(serde_json::Value::Object(Default::default()));

    if !LIBRARY_SYNC_SUPPRESSED.with(|flag| flag.get()) {
        crate::state::plugin_library::sync_plugin_library_snapshot(state);
    }

    let caps = state.plugin_manager.capabilities();
    let review_summary = crate::model::filter::review_queue_summary(
        &state.items,
        state.app_config.recognition_review_threshold,
        state.app_config.recognition_review_gap_threshold,
    );
    let unrecognized_count = state
        .items
        .iter()
        .filter(|m| m.taxon_name.as_deref().is_none_or(|t| t.trim().is_empty()))
        .count();
    let enabled_points: Vec<String> = caps
        .bindings
        .iter()
        .map(|b| b.decl.point.as_str().to_string())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let view_mode = Some(match state.view_mode {
        crate::state::ViewMode::Grid => "grid".to_string(),
        crate::state::ViewMode::Preview => "preview".to_string(),
        crate::state::ViewMode::Slideshow => "slideshow".to_string(),
    });
    let active_filter_recognition = match state.criteria.recognition_filter {
        photo_domain::RecognitionFilter::NeedsReviewSubject
        | photo_domain::RecognitionFilter::NeedsReview => Some("needs_review".to_string()),
        photo_domain::RecognitionFilter::NotRecognized
        | photo_domain::RecognitionFilter::Unrecognized => Some("unrecognized".to_string()),
        photo_domain::RecognitionFilter::Confirmed => Some("recognized".to_string()),
        photo_domain::RecognitionFilter::All => None,
    };

    UiContextSnapshot {
        slot_id: slot_id.to_string(),
        active_folder,
        selected_paths,
        writable_dir,
        active_photo,
        settings,
        view_mode,
        total_items: state.items.len(),
        filtered_items: state.display_order.len(),
        unrecognized_count,
        review_count: review_summary.0,
        has_active_filters: crate::model::filter::has_active_filters(&state.criteria),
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
}

thread_local! {
    /// 渲染帧内禁用图库快照重建：渲染帧只读现有快照，刷新由宿主 RPC / 交互入口触发。
    static LIBRARY_SYNC_SUPPRESSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 在闭包执行期间跳过图库快照同步（供渲染热路径 `slot_cache_lookup` 使用）。
pub fn without_library_snapshot_sync<R>(f: impl FnOnce() -> R) -> R {
    LIBRARY_SYNC_SUPPRESSED.with(|flag| {
        let previous = flag.replace(true);
        let result = f();
        flag.set(previous);
        result
    })
}

/// 以宿主 `RecognitionHostContext.plugin_settings` 为真源同步到 `AppConfig.plugins.settings`，
/// 变更时落盘。同时清空脏标记避免重复落盘。
pub fn sync_plugin_settings_from_host(state: &mut AppState) {
    let _ = photo_plugin::take_dirty_settings_plugins();
    let host_settings = photo_plugin::recognition_host_context().plugin_settings;
    if host_settings != state.app_config.plugins.settings {
        state.app_config.plugins.settings = host_settings.clone();
        state.plugin_manager.config.settings = host_settings;
        state.save_config();
    }
}

/// 异步触发插件 UI 点击事件：在独立线程渲染，主线程非阻塞轮询，完成后应用副作用。
///
/// 供标题栏、筛选栏动作按钮与命令面板等「一次性点击」入口使用，避免同步等待
/// 2000ms 渲染超时冻结 GPUI 主线程。
#[allow(clippy::too_many_arguments)]
pub fn dispatch_plugin_click_async(
    app: Entity<AppState>,
    plugin_id: String,
    slot_id: String,
    ctx: UiContextSnapshot,
    event: UiEvent,
    success_message: Option<String>,
    failure_prefix: &'static str,
    cx: &mut App,
) {
    let mut ticket = {
        let state = app.read(cx);
        state
            .plugin_runtime
            .start_render_slot(&plugin_id, &slot_id, ctx, Some(event))
    };
    let app_task = app.clone();
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let outcome = loop {
            if let Some(outcome) = ticket.poll() {
                break outcome;
            }
            async_cx
                .background_executor()
                .timer(Duration::from_millis(16))
                .await;
        };
        let _ = async_cx.update(|cx| match outcome {
            UiRenderOutcome::Ok { response, .. } => {
                if response.effects.is_empty() {
                    app_task.update(cx, |state, _| {
                        state.sync_plugin_settings_if_dirty();
                    });
                    if let Some(message) = success_message {
                        app_task.update(cx, |state, cx| {
                            state.set_status_message(message);
                            cx.notify();
                        });
                    }
                } else {
                    apply_host_effects_for_plugin_slot(
                        app_task.clone(),
                        Some(plugin_id.as_str()),
                        Some(slot_id.as_str()),
                        response.effects,
                        None,
                        cx,
                    );
                }
            }
            UiRenderOutcome::Faulted { ref reason, .. } => {
                let plugin_id = plugin_id.clone();
                let reason_text = reason.clone();
                app_task.update(cx, |state, cx| {
                    state
                        .plugin_runtime
                        .note_render_outcome(&plugin_id, &outcome);
                    state.set_status_message(format!("{failure_prefix}：{reason_text}"));
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

/// 执行插件声明的受控宿主副作用（写盘/DB/元数据统一收口到宿主逻辑，尊重 `human_verified` 保护）。
pub fn apply_host_effects(
    app: Entity<AppState>,
    effects: Vec<HostEffect>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    apply_host_effects_for_plugin(app, None, effects, window, cx);
}

/// 执行受控宿主副作用；`plugin_id` 为副作用来源插件的显式上下文（后台任务归属用），
/// 缺省时回退到插件对话框当前选中插件。
pub fn apply_host_effects_for_plugin(
    app: Entity<AppState>,
    plugin_id: Option<&str>,
    effects: Vec<HostEffect>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    apply_host_effects_for_plugin_slot(app, plugin_id, None, effects, window, cx);
}

/// 执行受控宿主副作用，并附带产生副作用的 `source_slot`（供预览叠加事件与 `dialog.pick_files` 回传使用）。
pub fn apply_host_effects_for_plugin_slot(
    app: Entity<AppState>,
    plugin_id: Option<&str>,
    source_slot: Option<&str>,
    effects: Vec<HostEffect>,
    mut window: Option<&mut Window>,
    cx: &mut App,
) {
    if effects.is_empty() {
        return;
    }

    app.update(cx, |state, _| {
        state.sync_plugin_settings_if_dirty();
    });

    for effect in effects {
        match effect {
            HostEffect::Notify { message, is_error } => {
                app.update(cx, |state, cx| {
                    if is_error {
                        state.plugins_ui.last_error = Some(message.clone());
                    }
                    state.set_status_message(message);
                    cx.notify();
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
                app.update(cx, |state, cx| {
                    apply_taxon_effect_in_state(
                        state,
                        &rel_path,
                        subject_index,
                        taxon,
                        confidence,
                        mark_verified,
                        overwrite_verified,
                        cx,
                    );
                });
            }
            HostEffect::UpdateKeywords {
                rel_paths,
                add,
                remove,
            } => {
                app.update(cx, |state, cx| {
                    apply_keywords_effect_in_state(state, &rel_paths, &add, &remove, cx);
                });
            }
            HostEffect::SetMarks {
                rel_paths,
                rating,
                flag,
                color_label,
            } => {
                app.update(cx, |state, cx| {
                    apply_marks_effect_in_state(
                        state,
                        &rel_paths,
                        rating,
                        flag.as_deref(),
                        color_label.as_deref(),
                        cx,
                    );
                });
            }
            HostEffect::OpenCenterView { slot_id } => {
                let Some(pid) = plugin_id else {
                    continue;
                };
                app.update(cx, |state, cx| {
                    if !state.plugin_manager.is_plugin_enabled(pid) {
                        tracing::warn!(plugin = %pid, slot = %slot_id, "忽略未启用插件的 OpenCenterView 请求");
                        return;
                    }
                    let caps = state.plugin_manager.capabilities();
                    let declared = caps
                        .bindings_for(photo_plugin::ExtensionPointId::UiCenterView)
                        .into_iter()
                        .any(|b| {
                            b.plugin_id == pid
                                && b.decl
                                    .get_str("view_id")
                                    .or_else(|| b.decl.get_str("slot_id"))
                                    .unwrap_or(&b.plugin_id)
                                    == slot_id
                        });
                    if !declared {
                        tracing::warn!(plugin = %pid, slot = %slot_id, "忽略未声明该中央主视图的 OpenCenterView 请求");
                        return;
                    }
                    state.activate_plugin_center_view(pid, &slot_id, cx);
                });
            }
            HostEffect::OpenToolWindow { slot_id, placement } => {
                let Some(pid) = plugin_id else {
                    continue;
                };
                let (resolved_placement, resolved_text) = {
                    let state = app.read(cx);
                    if !state.plugin_manager.is_plugin_enabled(pid) {
                        tracing::warn!(plugin = %pid, slot = %slot_id, "忽略未启用插件的 OpenToolWindow 请求");
                        continue;
                    }
                    let caps = state.plugin_manager.capabilities();
                    let bindings = caps.bindings_for(photo_plugin::ExtensionPointId::UiToolWindow);
                    let binding = bindings
                        .iter()
                        .find(|b| {
                            b.plugin_id == pid
                                && b.decl.get_str("slot_id") == Some(slot_id.as_str())
                        })
                        .or_else(|| bindings.iter().find(|b| b.plugin_id == pid));
                    let raw = binding
                        .and_then(|b| b.decl.placement())
                        .or_else(|| {
                            let p = placement.trim();
                            (!p.is_empty()).then_some(p)
                        })
                        .unwrap_or("right");
                    if raw.eq_ignore_ascii_case("left") {
                        (crate::model::workspace::ToolWindowPlacement::Left, "left")
                    } else if raw.eq_ignore_ascii_case("bottom") {
                        (
                            crate::model::workspace::ToolWindowPlacement::Bottom,
                            "bottom",
                        )
                    } else {
                        (crate::model::workspace::ToolWindowPlacement::Right, "right")
                    }
                };
                let Some(window) = window.as_deref_mut() else {
                    app.update(cx, |state, cx| {
                        state.pending_plugin_effects.push((
                            pid.to_string(),
                            vec![HostEffect::OpenToolWindow {
                                slot_id: slot_id.clone(),
                                placement: resolved_text.to_string(),
                            }],
                        ));
                        cx.notify();
                    });
                    continue;
                };
                app.update(cx, |state, cx| {
                    state.open_plugin_tool_window(pid, &slot_id, resolved_placement, window, cx);
                });
            }
            HostEffect::ApplyRecognition {
                rel_path,
                recognition,
            } => {
                app.update(cx, |state, cx| {
                    if let Some(idx) = find_item_index_by_rel_path(state, &rel_path)
                        && let Some(item) = state.items.get_mut(idx)
                    {
                        item.enrich_with_recognition(&recognition);
                        state.bump_library_content_revision();
                        state.refresh_highlights_and_notify_discoveries(&[idx], cx);
                        state.recompute_pipeline();
                        cx.notify();
                    }
                });
            }
            HostEffect::SetQuality { entries } => {
                app.update(cx, |state, cx| {
                    apply_quality_effect_in_state(state, &entries);
                    cx.notify();
                });
            }
            HostEffect::TrashPaths { rel_paths } => {
                let pid_str = plugin_id.unwrap_or("unknown").to_string();
                app.update(cx, |state, cx| {
                    if state.current_dir.is_none() || state.is_current_dir_removable() {
                        state.set_status_message(
                            "当前目录未打开或位于只读存储卡，已拒绝插件移至回收站请求",
                        );
                        cx.notify();
                        return;
                    }
                    let mut seen: HashSet<PathBuf> = HashSet::new();
                    let paths: Vec<PathBuf> = rel_paths
                        .iter()
                        .filter_map(|rel| {
                            photo_plugin::host_services::validate_rel_path(rel).ok()?;
                            let idx = find_item_index_by_rel_path(state, rel)?;
                            let item = state.items.get(idx)?;
                            let path = PathBuf::from(&item.primary_path);
                            if let Some(dir) = state.current_dir.as_ref()
                                && path.is_absolute()
                                && !path.starts_with(dir)
                            {
                                return None;
                            }
                            seen.insert(path.clone()).then_some(path)
                        })
                        .collect();
                    if paths.is_empty() {
                        state.set_status_message("插件删除请求未匹配当前目录中的有效照片");
                        cx.notify();
                        return;
                    }
                    let plugin_name = state
                        .plugin_manager
                        .registry
                        .get(&pid_str)
                        .map(|p| p.manifest.name.clone())
                        .unwrap_or_else(|| pid_str.clone());
                    state.pending_plugin_trash = Some(PendingPluginTrash {
                        plugin_id: pid_str,
                        plugin_name,
                        paths,
                    });
                    if state.try_open_dialog(ActiveDialog::PluginTrashConfirm) {
                        cx.notify();
                    } else {
                        state.pending_plugin_trash = None;
                        state
                            .set_status_message("当前有导入任务弹窗打开，已取消插件移至回收站请求");
                        cx.notify();
                    }
                });
            }
            HostEffect::WriteExportFiles { files } => {
                if files.is_empty() {
                    continue;
                }
                let default_dir = app.read(cx).current_dir.as_ref().map(|d| d.join("exports"));
                let app_export = app.clone();
                cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                    // 系统目录对话框放在独立 OS 线程，绝不占用 GPUI background_executor 线程池。
                    let rx = {
                        let (tx, rx) =
                            std::sync::mpsc::channel::<Result<Option<PathBuf>, String>>();
                        std::thread::Builder::new()
                            .name("plugin-export-picker".into())
                            .spawn(move || {
                                let res = crate::state::folder_picker::pick_folder(
                                    default_dir.as_deref(),
                                );
                                let _ = tx.send(res);
                            })
                            .ok();
                        rx
                    };
                    let picked = loop {
                        match rx.try_recv() {
                            Ok(res) => break res,
                            Err(std::sync::mpsc::TryRecvError::Empty) => {
                                async_cx
                                    .background_executor()
                                    .timer(Duration::from_millis(80))
                                    .await;
                            }
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                break Err("目录选择线程异常退出".to_string());
                            }
                        }
                    };
                    let dest = match picked {
                        Ok(Some(dir)) => dir,
                        Ok(None) => return,
                        Err(err) => {
                            let _ = async_cx.update(|cx| {
                                app_export.update(cx, |state, cx| {
                                    state.plugins_ui.last_error = Some(err.clone());
                                    state.set_status_message(format!("插件导出失败：{err}"));
                                    cx.notify();
                                });
                            });
                            return;
                        }
                    };

                    let write_res: Result<(PathBuf, usize), String> = async_cx
                        .background_executor()
                        .spawn(async move {
                            let mut written = 0usize;
                            for payload in files {
                                FileDecl::validate_relative_path(&payload.rel_name)
                                    .map_err(|e| e.to_string())?;
                                photo_plugin::host_services::validate_rel_path(&payload.rel_name)?;
                                let out_path = unique_export_path(&dest, &payload.rel_name)?;
                                write_file_atomic(&out_path, &payload.bytes)?;
                                written += 1;
                            }
                            Ok((dest, written))
                        })
                        .await;

                    let _ = async_cx.update(|cx| {
                        app_export.update(cx, |state, cx| {
                            match write_res {
                                Ok((_, 0)) => {}
                                Ok((dest, count)) => {
                                    state.set_status_message(format!(
                                        "插件已导出 {count} 个文件至 {}",
                                        dest.display()
                                    ));
                                }
                                Err(err) => {
                                    state.plugins_ui.last_error = Some(err.clone());
                                    state.set_status_message(format!("插件导出失败：{err}"));
                                }
                            }
                            cx.notify();
                        });
                    });
                })
                .detach();
            }
            HostEffect::JumpToPhoto { folder, rel_path } => {
                open_stats_photo(app.clone(), folder, rel_path, cx);
            }
            HostEffect::OpenDialog { dialog_id } => {
                let needs_window = matches!(
                    dialog_id.as_str(),
                    "settings"
                        | "export"
                        | "command_palette"
                        | "command-palette"
                        | "rename"
                        | "import"
                );
                if needs_window && window.is_none() {
                    let pid = plugin_id.unwrap_or_default().to_string();
                    app.update(cx, |state, cx| {
                        state.pending_plugin_effects.push((
                            pid,
                            vec![HostEffect::OpenDialog {
                                dialog_id: dialog_id.clone(),
                            }],
                        ));
                        cx.notify();
                    });
                    continue;
                }
                match dialog_id.as_str() {
                    "plugins" => {
                        app.update(cx, |state, cx| {
                            state.open_plugins_dialog(cx);
                        });
                    }
                    "settings" => {
                        if let Some(win) = window.as_deref_mut() {
                            app.update(cx, |state, cx| {
                                if state.active_dialog == Some(ActiveDialog::Import) {
                                    return;
                                }
                                state.sync_accent_input(win, cx);
                                state.sync_font_input(win, cx);
                                state.sync_font_select(win, cx);
                                if state.try_open_dialog(ActiveDialog::Settings) {
                                    cx.notify();
                                }
                            });
                        }
                    }
                    "export" => {
                        if let Some(win) = window.as_deref_mut() {
                            app.update(cx, |state, cx| {
                                state.open_export_dialog(win, cx);
                            });
                        }
                    }
                    "rename" => {
                        if let Some(win) = window.as_deref_mut() {
                            app.update(cx, |state, cx| {
                                state.open_rename_dialog(win, cx);
                            });
                        }
                    }
                    "command_palette" | "command-palette" => {
                        if let Some(win) = window.as_deref_mut() {
                            app.update(cx, |state, cx| {
                                state.open_command_palette(win, cx);
                            });
                        }
                    }
                    "import" => {
                        if let Some(win) = window.as_deref_mut() {
                            let app_imp = app.clone();
                            win.defer(cx, move |win, cx| {
                                super::import::open_import(app_imp, win, cx);
                            });
                        }
                    }
                    _ => {
                        if let Some(pid) = plugin_id {
                            app.update(cx, |state, cx| {
                                if !state.plugin_manager.is_plugin_enabled(pid) {
                                    return;
                                }
                                if state.try_open_dialog(ActiveDialog::PluginModal {
                                    plugin_id: pid.to_string(),
                                    slot_id: dialog_id,
                                }) {
                                    cx.notify();
                                }
                            });
                        }
                    }
                }
            }
            HostEffect::CloseDialog => {
                app.update(cx, |state, cx| {
                    if let Some(pid) = plugin_id {
                        crate::views::plugin_ui::invalidate_plugin_slots(pid);
                    }
                    state.close_active_dialog(cx);
                    cx.notify();
                });
            }
            HostEffect::SetPreviewOverlay { overlays } => {
                let src =
                    plugin_id.map(|pid| (pid.to_string(), source_slot.unwrap_or(pid).to_string()));
                app.update(cx, |state, cx| {
                    if overlays.is_empty() {
                        state.plugin_preview_overlays.clear();
                        state.plugin_preview_overlay_source = None;
                    } else {
                        state.show_bbox = true;
                        state.set_status_message(format!(
                            "插件已更新 {} 处预览标注",
                            overlays.len()
                        ));
                        state.plugin_preview_overlays = overlays;
                        state.plugin_preview_overlay_source = src;
                    }
                    cx.notify();
                });
            }
            HostEffect::StartBackgroundJob {
                job_id,
                label,
                progress,
                cancellable,
            } => {
                run_plugin_background_job(
                    app.clone(),
                    plugin_id.map(str::to_string),
                    job_id,
                    label,
                    progress,
                    cancellable,
                    cx,
                );
            }
            HostEffect::ClosePopover => {
                app.update(cx, |state, cx| {
                    state.active_plugin_popover = None;
                    state.plugin_overflow_popover = None;
                    cx.notify();
                });
            }
            HostEffect::UpdateActions { presentations } => {
                if let Some(pid) = plugin_id {
                    crate::views::plugin_ui::apply_pushed_action_presentations(pid, presentations);
                    app.update(cx, |_, cx| cx.notify());
                }
            }
            HostEffect::SetSetting { key, value } => {
                if let Some(pid) = plugin_id {
                    app.update(cx, |state, cx| {
                        crate::views::plugin_ui::write_setting_json(pid, &key, value, state, cx);
                    });
                }
            }
            HostEffect::RunHostAction { action_id, args } => {
                apply_run_host_action(
                    app.clone(),
                    plugin_id.map(str::to_string),
                    source_slot.map(str::to_string),
                    &action_id,
                    args,
                    cx,
                );
            }
        }
    }
}

fn apply_run_host_action(
    app: Entity<AppState>,
    plugin_id: Option<String>,
    source_slot: Option<String>,
    action_id: &str,
    args: serde_json::Value,
    cx: &mut App,
) {
    match action_id {
        "filter.set" => {
            app.update(cx, |state, cx| {
                if args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false) {
                    state.criteria = crate::model::filter::default_filter_criteria();
                }
                if let Some(query) = args.get("query").and_then(|v| v.as_str()) {
                    state.criteria.search_query = query.to_string();
                }
                if let Some(flag_val) = args.get("flag") {
                    match flag_val.as_str() {
                        Some("pick") => {
                            state.criteria.flag_filter = Some(photo_domain::Flag::Pick);
                            state.criteria.unflagged_filter = false;
                        }
                        Some("reject") => {
                            state.criteria.flag_filter = Some(photo_domain::Flag::Reject);
                            state.criteria.unflagged_filter = false;
                        }
                        Some("unflagged") => {
                            state.criteria.flag_filter = None;
                            state.criteria.unflagged_filter = true;
                        }
                        _ => {
                            state.criteria.flag_filter = None;
                            state.criteria.unflagged_filter = false;
                        }
                    }
                }
                if args
                    .get("toggle_needs_review")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    if state.criteria.recognition_filter
                        == photo_domain::RecognitionFilter::NeedsReviewSubject
                    {
                        state.criteria.recognition_filter = photo_domain::RecognitionFilter::All;
                        if state.sort_by == photo_domain::SortBy::LowestConfidence {
                            state.sort_by = photo_domain::SortBy::FileName;
                        }
                    } else {
                        state.criteria.review_threshold =
                            state.app_config.recognition_review_threshold;
                        state.criteria.review_gap_threshold =
                            state.app_config.recognition_review_gap_threshold;
                        state.criteria.recognition_filter =
                            photo_domain::RecognitionFilter::NeedsReviewSubject;
                        state.sort_by = photo_domain::SortBy::LowestConfidence;
                        state.sort_direction = photo_domain::SortDirection::Ascending;
                    }
                } else if let Some(rf) = args.get("recognition_filter").and_then(|v| v.as_str()) {
                    if rf == "needs_review" {
                        state.criteria.review_threshold =
                            state.app_config.recognition_review_threshold;
                        state.criteria.review_gap_threshold =
                            state.app_config.recognition_review_gap_threshold;
                    }
                    state.criteria.recognition_filter = match rf {
                        "recognized" => photo_domain::RecognitionFilter::Confirmed,
                        "unrecognized" => photo_domain::RecognitionFilter::NotRecognized,
                        "needs_review" => photo_domain::RecognitionFilter::NeedsReviewSubject,
                        _ => photo_domain::RecognitionFilter::All,
                    };
                }
                if let Some(sb) = args.get("sort_by").and_then(|v| v.as_str()) {
                    match sb {
                        "lowest_confidence" => {
                            state.sort_by = photo_domain::SortBy::LowestConfidence;
                            state.sort_direction = photo_domain::SortDirection::Ascending;
                        }
                        "file_name" => {
                            state.sort_by = photo_domain::SortBy::FileName;
                        }
                        _ => {}
                    }
                }
                if let Some(tag) = args.get("tag").and_then(|v| v.as_str()) {
                    state.criteria.tag_filter = if tag.is_empty() {
                        Vec::new()
                    } else {
                        vec![tag.to_string()]
                    };
                } else if let Some(tags) = args.get("tags").and_then(|v| v.as_array()) {
                    state.criteria.tag_filter = tags
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                }
                state.recompute_pipeline();
                cx.notify();
            });
        }
        "dialog.pick_files" => {
            let Some(pid) = plugin_id else {
                return;
            };
            let slot_id = source_slot.unwrap_or_else(|| pid.clone());
            let target_id = args
                .get("target_id")
                .and_then(|v| v.as_str())
                .unwrap_or("picked_path")
                .to_string();
            let pick_mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("image")
                .to_ascii_lowercase();
            let default_dir = app.read(cx).current_dir.clone();
            let app_cb = app.clone();
            cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                let (tx, rx) = std::sync::mpsc::channel::<Result<Option<PathBuf>, String>>();
                let _ = std::thread::Builder::new()
                    .name("plugin-file-picker".into())
                    .spawn(move || {
                        let res = match pick_mode.as_str() {
                            "folder" => {
                                crate::state::folder_picker::pick_folder(default_dir.as_deref())
                            }
                            "checklist" => crate::state::folder_picker::pick_checklist_file(
                                default_dir.as_deref(),
                            ),
                            _ => {
                                crate::state::folder_picker::pick_image_file(default_dir.as_deref())
                            }
                        };
                        let _ = tx.send(res);
                    });
                let picked = loop {
                    match rx.try_recv() {
                        Ok(res) => break res,
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            async_cx
                                .background_executor()
                                .timer(Duration::from_millis(80))
                                .await;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    }
                };
                if let Ok(Some(path)) = picked {
                    let _ = async_cx.update(|cx| {
                        crate::views::plugin_ui::start_slot_render_task(
                            app_cb.clone(),
                            pid,
                            slot_id,
                            UiEvent::TextSubmitted {
                                id: target_id,
                                value: path.to_string_lossy().into_owned(),
                            },
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
        "pipeline.recognize" => {
            if !app
                .read(cx)
                .plugin_manager
                .capabilities()
                .has_any_recognition
            {
                return;
            }
            let scope = args
                .get("scope")
                .and_then(|v| v.as_str())
                .unwrap_or("unrecognized");
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            match scope {
                "selected" => {
                    let targets = app.read(cx).mark_indices();
                    let use_force = force || app.read(cx).recognize_force_overwrite;
                    super::recognize::start_recognition_targets_with_policy(
                        app, targets, use_force, cx,
                    );
                }
                "filtered" => {
                    let (targets, use_force) = {
                        let s = app.read(cx);
                        let is_preview = s.view_mode == crate::state::ViewMode::Preview;
                        let list: Vec<usize> = if is_preview {
                            s.primary_selected_index().into_iter().collect()
                        } else {
                            let scope_indices: Vec<usize> = s.display_order.clone();
                            let unrec: Vec<usize> = scope_indices
                                .iter()
                                .copied()
                                .filter(|&i| {
                                    s.items.get(i).is_some_and(|m| {
                                        m.is_image() && m.recognition_status.is_none()
                                    })
                                })
                                .collect();
                            if !unrec.is_empty() {
                                unrec
                            } else {
                                scope_indices
                                    .into_iter()
                                    .filter(|&i| s.items.get(i).is_some_and(|m| m.is_image()))
                                    .collect()
                            }
                        };
                        (list, force || s.recognize_force_overwrite)
                    };
                    super::recognize::start_recognition_targets_with_policy(
                        app, targets, use_force, cx,
                    );
                }
                "all" => {
                    super::recognize::start_recognition(app, false, true, cx);
                }
                _ => {
                    let force_override = args.get("force").and_then(|v| v.as_bool());
                    if let Some(f) = force_override {
                        app.update(cx, |s, _| {
                            s.recognize_force_overwrite = f;
                        });
                    }
                    super::recognize::start_recognition(app, true, false, cx);
                }
            }
        }
        "recognition.toggle_bbox" => {
            app.update(cx, |state, cx| {
                let next = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(!state.show_bbox);
                state.show_bbox = next;
                cx.notify();
            });
        }
        "recognition.toggle_region_select" => {
            app.update(cx, |state, cx| {
                if !state.plugin_manager.capabilities().has_any_recognition {
                    return;
                }
                let next = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(!state.region_select);
                if next {
                    state.region_select = true;
                    state.region_drag_start = None;
                } else {
                    state.exit_region_mode();
                }
                state.pending_focus_root = true;
                cx.notify();
            });
        }
        "recognition.find_similar" => {
            let toggle_off = {
                let s = app.read(cx);
                args.get("toggle").and_then(|v| v.as_bool()).unwrap_or(true)
                    && s.similarity_target.is_some()
            };
            if toggle_off {
                app.update(cx, |state, cx| {
                    state.clear_semantic_state();
                    state.recompute_pipeline();
                    cx.notify();
                });
            } else {
                let target_opt = app
                    .read(cx)
                    .primary_selected_meta()
                    .map(|m| m.primary_path.clone());
                if let Some(path) = target_opt {
                    super::semantic::start_find_similar_for_path(app, path, cx);
                } else {
                    app.update(cx, |state, cx| {
                        state.set_status_message("请先选中一张参考照片，再执行「找相似画面」");
                        cx.notify();
                    });
                }
            }
        }
        "recognition.release_recognizer" => {
            super::recognize::release_recognizer(app, cx);
        }
        "recognition.select_subject" => {
            let subj_idx = args
                .get("subject_index")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let open_review = args
                .get("open_review")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            app.update(cx, |state, cx| {
                if let Some(idx) = subj_idx {
                    state.select_subject(idx, cx);
                }
                if open_review {
                    state.open_subject_review(cx);
                }
            });
        }
        "recognition.open_plugins_market" => {
            let tab = args.get("tab").and_then(|v| v.as_str()).unwrap_or("market");
            app.update(cx, |state, cx| match tab {
                "detectors" => state.open_plugins_for_detectors(cx),
                "bioclip" => state.open_plugins_for_bioclip(cx),
                "installed" => state.open_plugins_tab(PluginsDialogTab::Installed, cx),
                _ => state.open_plugins_tab(PluginsDialogTab::Marketplace, cx),
            });
        }
        "clipboard.copy_text" => {
            if let Some(text) = args.get("text").and_then(|v| v.as_str()) {
                let text = text.to_string();
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                app.update(cx, |state, cx| {
                    state.set_status_message("已复制到剪贴板");
                    cx.notify();
                });
            }
        }
        other => {
            tracing::warn!(action_id = %other, "忽略未在白名单内的 RunHostAction 请求");
        }
    }
}

fn find_item_index_by_rel_path(state: &AppState, rel_path: &str) -> Option<usize> {
    let dir = state.current_dir.as_deref();
    let target = normalize_plugin_rel_path(rel_path);
    if target.is_empty() {
        return None;
    }
    state.items.iter().position(|item| {
        normalize_plugin_rel_path(&rel_path_for_capture(dir, &item.primary_path)) == target
            || normalize_plugin_rel_path(&item.primary_path) == target
    })
}

fn normalize_plugin_rel_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s
}

fn unique_export_path(dest: &Path, rel_name: &str) -> Result<PathBuf, String> {
    let first = dest.join(rel_name);
    if !first.exists() {
        return Ok(first);
    }
    let rel = Path::new(rel_name);
    let parent_rel = rel.parent().unwrap_or_else(|| Path::new(""));
    let file_name = rel.file_name().and_then(|n| n.to_str()).unwrap_or("file");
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
        .ok_or_else(|| "导出路径缺少父目录".to_string())?;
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

fn apply_taxon_effect_in_state(
    state: &mut AppState,
    rel_path: &str,
    subject_index: u32,
    taxon: TaxonMatch,
    confidence: Option<f32>,
    mark_verified: bool,
    overwrite_verified: bool,
    cx: &mut gpui_kit::Context<AppState>,
) {
    let Some(item_idx) = find_item_index_by_rel_path(state, rel_path) else {
        state.set_status_message(format!("未在当前目录找到目标照片：{rel_path}"));
        cx.notify();
        return;
    };
    let Some(dir) = state.current_dir.as_deref() else {
        return;
    };
    let canonical_rel = rel_path_for_capture(Some(dir), &state.items[item_idx].primary_path);
    let Some(db) = state.folder_db.as_ref() else {
        return;
    };

    let existing = db.get_recognition(&canonical_rel).ok().flatten();
    if existing.as_ref().is_some_and(|r| r.is_human_verified()) && !overwrite_verified {
        state.set_status_message(format!(
            "已跳过覆盖人工核实记录（{}）",
            state.items[item_idx].base_name
        ));
        cx.notify();
        return;
    }

    let mut rec = existing.unwrap_or_default();
    let display = taxon.display_name();
    if let Some(subj) = rec.subjects.iter_mut().find(|s| s.index == subject_index) {
        subj.taxon = Some(taxon);
        if let Some(conf) = confidence {
            subj.confidence = Some(conf);
        }
        subj.source = if mark_verified {
            SubjectSource::Manual
        } else {
            SubjectSource::Auto
        };
        subj.verified = mark_verified;
        subj.failure = RecognitionFailureStage::None;
    } else {
        rec.subjects.push(SubjectRecognition {
            index: subject_index,
            bbox: photo_domain::BBox::full(),
            taxon: Some(taxon),
            class_index: None,
            confidence,
            candidates: Vec::new(),
            failure: RecognitionFailureStage::None,
            source: if mark_verified {
                SubjectSource::Manual
            } else {
                SubjectSource::Auto
            },
            verified: mark_verified,
            backend: None,
        });
    }
    rec.taxon = rec.subjects.first().and_then(|s| s.taxon.clone());
    rec.confidence = rec.subjects.first().and_then(|s| s.confidence);
    rec.status = RecognitionStatus::Confirmed;
    rec.failure_stage = RecognitionFailureStage::None;
    rec.human_verified = rec.is_human_verified() || mark_verified;
    rec.recognized_at = chrono::Utc::now().to_rfc3339();

    if let Err(e) = db.upsert_recognition(&canonical_rel, &rec) {
        state.set_status_message(format!("写入插件识别结果失败：{e}"));
        cx.notify();
        return;
    }
    if let Some(gdb) = state.global_db.as_ref() {
        let (folder_str, file_rel) =
            photo_engine::global_db::canonical_photo_key(dir, &canonical_rel);
        let date_taken = state.items[item_idx].date_taken.as_deref();
        let rows = SpeciesRow::from_recognition(&folder_str, &file_rel, &rec, date_taken);
        let _ = gdb.replace_photo_rows(&folder_str, &file_rel, &rows);
    }
    state.items[item_idx].enrich_with_recognition(&rec);
    state.bump_library_content_revision();
    state.refresh_capture_highlights();
    state.recompute_pipeline();
    state.set_status_message(format!("已应用插件物种标注：{display}"));
    cx.notify();
}

fn apply_keywords_effect_in_state(
    state: &mut AppState,
    rel_paths: &[String],
    add: &[String],
    remove: &[String],
    cx: &mut gpui_kit::Context<AppState>,
) {
    let target_indices: Vec<usize> = rel_paths
        .iter()
        .filter_map(|p| find_item_index_by_rel_path(state, p))
        .collect();
    if target_indices.is_empty() {
        return;
    }
    let remove_set: HashSet<&str> = remove.iter().map(String::as_str).collect();
    let mut updated = 0usize;
    for idx in target_indices {
        let Some(item) = state.items.get_mut(idx) else {
            continue;
        };
        let mut list: Vec<String> = item
            .keywords
            .iter()
            .filter(|k| !remove_set.contains(k.as_str()))
            .cloned()
            .collect();
        list.extend(add.iter().cloned());
        let next = normalize_keywords(&list);
        if item.keywords != next {
            item.keywords = next.clone();
            if let Some(db) = state.folder_db.as_ref() {
                let _ = db.set_keywords(&item.primary_path, &next);
            }
            updated += 1;
        }
    }
    if updated > 0 {
        state.bump_library_content_revision();
        state.recompute_pipeline();
        state.set_status_message(format!("已更新 {updated} 张照片的关键词"));
        cx.notify();
    }
}

fn apply_quality_effect_in_state(state: &mut AppState, entries: &[photo_plugin::QualityEntry]) {
    let finite = |v: Option<f32>| v.filter(|x| x.is_finite());
    let mut updates: Vec<(String, photo_domain::QualityMetrics)> = Vec::new();
    for entry in entries {
        let rel = normalize_plugin_rel_path(&entry.rel_path);
        let Some(idx) = find_item_index_by_rel_path(state, &rel) else {
            continue;
        };
        let metrics = photo_domain::QualityMetrics {
            subject_sharpness: finite(entry.subject_sharpness),
            head_sharpness: finite(entry.head_sharpness),
            aesthetic_score: finite(entry.aesthetic_score),
            quality_score: finite(entry.quality_score),
            is_in_flight: None,
        };
        let canonical_rel = normalize_plugin_rel_path(&rel_path_for_capture(
            state.current_dir.as_deref(),
            &state.items[idx].primary_path,
        ));
        if let Some(item) = state.items.get_mut(idx) {
            item.subject_sharpness = metrics.subject_sharpness;
            item.head_sharpness = metrics.head_sharpness;
            item.aesthetic_score = metrics.aesthetic_score;
            item.quality_score = metrics.quality_score;
        }
        updates.push((canonical_rel, metrics));
    }
    if updates.is_empty() {
        return;
    }
    if let Some(db) = state.folder_db.as_ref() {
        let refs: Vec<(&str, &photo_domain::QualityMetrics)> =
            updates.iter().map(|(rel, m)| (rel.as_str(), m)).collect();
        if let Err(e) = db.upsert_quality_batch(&refs) {
            tracing::warn!("写入插件画质结果失败（{} 条）: {e}", refs.len());
        }
    }
    state.bump_library_content_revision();
    state.recompute_pipeline();
    state.set_status_message(format!("已更新 {} 张照片的画质评分", updates.len()));
}

fn apply_marks_effect_in_state(
    state: &mut AppState,
    rel_paths: &[String],
    rating: Option<u8>,
    flag: Option<&str>,
    color_label: Option<&str>,
    cx: &mut gpui_kit::Context<AppState>,
) {
    let parsed_rating = rating.map(|r| match r {
        1 => Rating::One,
        2 => Rating::Two,
        3 => Rating::Three,
        4 => Rating::Four,
        5 => Rating::Five,
        _ => Rating::None,
    });
    let parsed_flag = flag.map(|f| match f.trim().to_ascii_lowercase().as_str() {
        "pick" => Some(Flag::Pick),
        "reject" => Some(Flag::Reject),
        _ => None,
    });
    let parsed_color = color_label.map(|c| match c.trim().to_ascii_lowercase().as_str() {
        "red" => ColorLabel::Red,
        "yellow" => ColorLabel::Yellow,
        "green" => ColorLabel::Green,
        "blue" => ColorLabel::Blue,
        "purple" => ColorLabel::Purple,
        _ => ColorLabel::None,
    });

    let mut paths = Vec::new();
    for rel in rel_paths {
        if let Some(idx) = find_item_index_by_rel_path(state, rel)
            && let Some(item) = state.items.get_mut(idx)
        {
            if let Some(r) = parsed_rating {
                item.rating = r;
            }
            if let Some(f) = parsed_flag {
                item.flag = f;
            }
            if let Some(c) = parsed_color {
                item.color_label = c;
            }
            paths.push(PathBuf::from(&item.primary_path));
        }
    }

    if !paths.is_empty() {
        if let Some(db) = state.folder_db.as_ref() {
            let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
            let _ = db.update_xmp_batch(&refs, |xmp| {
                if let Some(r) = parsed_rating {
                    xmp.set_rating(r);
                }
                if let Some(f) = parsed_flag {
                    xmp.set_flag(f);
                }
                if let Some(c) = parsed_color {
                    xmp.set_color_label(c);
                }
            });
        }
        state.bump_library_content_revision();
        state.recompute_pipeline();
        state.set_status_message(format!("已更新 {} 张照片的筛选标记", paths.len()));
        cx.notify();
    }
}

fn run_plugin_background_job(
    app: Entity<AppState>,
    explicit_plugin_id: Option<String>,
    job_id: String,
    label: String,
    progress: Option<f32>,
    cancellable: bool,
    cx: &mut App,
) {
    let cancel = Arc::new(AtomicBool::new(false));
    let target_plugin_id = {
        let state = app.read(cx);
        explicit_plugin_id
            .filter(|id| state.plugin_manager.is_plugin_enabled(id))
            .or_else(|| {
                state
                    .plugins_ui
                    .selected_id
                    .clone()
                    .filter(|id| state.plugin_manager.is_plugin_enabled(id))
            })
            .unwrap_or_default()
    };
    if target_plugin_id.is_empty() {
        app.update(cx, |state, cx| {
            state.set_status_message(format!("插件后台任务「{label}」未找到活跃插件上下文"));
            cx.notify();
        });
        return;
    }

    let (plugin_name, ticket) = {
        let state = app.read(cx);
        let plugin_name = state
            .plugin_manager
            .registry
            .get(&target_plugin_id)
            .map(|p| p.manifest.name.clone())
            .unwrap_or_else(|| target_plugin_id.clone());
        let ctx = build_ui_context_snapshot(state, &target_plugin_id, "background");
        let ticket = state
            .plugin_runtime
            .start_background_job(&target_plugin_id, &job_id, ctx);
        (plugin_name, ticket)
    };
    let mut ticket = match ticket {
        Ok(ticket) => ticket,
        Err(err) => {
            app.update(cx, |state, cx| {
                let msg = format!("后台任务「{label}」失败：{err}");
                state.plugins_ui.last_error = Some(msg.clone());
                state.set_status_message(msg);
                cx.notify();
            });
            return;
        }
    };

    app.update(cx, |state, cx| {
        state.active_plugin_jobs.retain(|j| {
            let same = j.plugin_id == target_plugin_id && j.id == job_id;
            if same {
                j.cancel.store(true, Ordering::Relaxed);
            }
            !same
        });
        state
            .active_plugin_jobs
            .push(super::super::app_state::PluginBackgroundJob {
                id: job_id.clone(),
                plugin_id: target_plugin_id.clone(),
                plugin_name: plugin_name.clone(),
                label: label.clone(),
                started_at: Instant::now(),
                cancel: cancel.clone(),
                progress,
                current_item: None,
                cancellable,
            });
        cx.notify();
    });

    // 在异步任务中定时轮询票据并实时排空 `host.task.progress`，绝不在主线程阻塞等待插件进程。
    let app_task = app.clone();
    let job_id_task = job_id.clone();
    let label_task = label.clone();
    let plugin_id_task = target_plugin_id.clone();
    let plugin_id_cleanup = target_plugin_id.clone();
    cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
        let outcome = loop {
            // 任务中心取消或插件已停用/卸载：停止执行器并安全结束票据；同步最新进度。
            let still_enabled = async_cx.update(|cx| {
                let enabled = app_task
                    .read(cx)
                    .plugin_manager
                    .is_plugin_enabled(&plugin_id_task);
                app_task.update(cx, |state, cx| {
                    if drain_task_progress_updates(state) {
                        cx.notify();
                    }
                });
                enabled
            });
            if cancel.load(Ordering::Relaxed) || !still_enabled {
                ticket.cancel();
            }
            if let Some(res) = ticket.poll() {
                break res;
            }
            async_cx
                .background_executor()
                .timer(Duration::from_millis(50))
                .await;
        };

        let _ = async_cx.update(|cx| {
            let effects = app_task.update(cx, |state, cx| {
                let _ = drain_task_progress_updates(state);
                state
                    .active_plugin_jobs
                    .retain(|j| !(j.plugin_id == plugin_id_cleanup && j.id == job_id_task));
                state.sync_plugin_settings_if_dirty();
                let mut effects = Vec::new();
                match outcome {
                    Ok(effects_ok) => {
                        if effects_ok.is_empty() {
                            state.set_status_message(format!("后台任务已完成：{label_task}"));
                        } else {
                            effects = effects_ok;
                        }
                    }
                    Err(PluginError::Cancelled) => {
                        state.set_status_message(format!("已取消后台任务：{label_task}"));
                    }
                    Err(err) => {
                        let msg = format!("后台任务「{label_task}」失败：{err}");
                        state.plugins_ui.last_error = Some(msg.clone());
                        state.set_status_message(msg);
                    }
                }
                crate::views::plugin_ui::invalidate_plugin_slots(&plugin_id_task);
                cx.notify();
                effects
            });
            if !effects.is_empty() {
                apply_host_effects_for_plugin(
                    app_task.clone(),
                    Some(plugin_id_task.as_str()),
                    effects,
                    None,
                    cx,
                );
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_progress_to_task_counts() {
        assert_eq!(progress_to_task_counts(None), (0, None));
        assert_eq!(progress_to_task_counts(Some(0.5)), (50, Some(100)));
        assert_eq!(progress_to_task_counts(Some(0.0)), (0, Some(100)));
        assert_eq!(progress_to_task_counts(Some(1.0)), (100, Some(100)));
        assert_eq!(progress_to_task_counts(Some(-0.2)), (0, Some(100)));
        assert_eq!(progress_to_task_counts(Some(2.0)), (100, Some(100)));
        assert_eq!(progress_to_task_counts(Some(f32::NAN)), (0, None));
    }

    #[test]
    fn test_unique_export_path_avoids_overwrite() {
        let root = std::env::temp_dir().join(format!(
            "pt_plugin_export_unique_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("nested")).unwrap();
        write_file_atomic(&root.join("shot.jpg"), b"first").unwrap();
        let second = unique_export_path(&root, "shot.jpg").unwrap();
        assert_eq!(
            second.file_name().and_then(|n| n.to_str()),
            Some("shot_1.jpg")
        );
        write_file_atomic(&second, b"second").unwrap();
        let third = unique_export_path(&root, "shot.jpg").unwrap();
        assert_eq!(
            third.file_name().and_then(|n| n.to_str()),
            Some("shot_2.jpg")
        );
        write_file_atomic(&root.join("nested").join("shot.jpg"), b"nested").unwrap();
        let nested_second = unique_export_path(&root, "nested/shot.jpg").unwrap();
        assert_eq!(
            nested_second.file_name().and_then(|n| n.to_str()),
            Some("shot_1.jpg")
        );
        assert_eq!(std::fs::read(root.join("shot.jpg")).unwrap(), b"first");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_normalize_plugin_rel_path() {
        assert_eq!(normalize_plugin_rel_path(".\\sub\\a.jpg"), "sub/a.jpg");
        assert_eq!(normalize_plugin_rel_path("  ./a.jpg "), "a.jpg");
    }

    #[test]
    fn test_drain_task_progress_updates_live_job() {
        let mut state = AppState::new();
        state
            .active_plugin_jobs
            .push(super::super::super::app_state::PluginBackgroundJob {
                id: "job-1".into(),
                plugin_id: "org.pitta.demo".into(),
                plugin_name: "Demo".into(),
                label: "扫描中".into(),
                started_at: Instant::now(),
                cancel: Arc::new(AtomicBool::new(false)),
                progress: None,
                current_item: None,
                cancellable: true,
            });
        task_progress_queue().lock().push(TaskProgressUpdate {
            plugin_id: "org.pitta.demo".into(),
            task_id: "job-1".into(),
            done: Some(3.0),
            total: Some(10.0),
            message: Some("IMG_003.JPG".into()),
        });
        assert!(drain_task_progress_updates(&mut state));
        assert!((state.active_plugin_jobs[0].progress.unwrap() - 0.3).abs() < 1e-6);
        assert_eq!(
            state.active_plugin_jobs[0].current_item.as_deref(),
            Some("IMG_003.JPG")
        );
    }
}
