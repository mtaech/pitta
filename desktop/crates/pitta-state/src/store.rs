//! StateStore：唯一写入口（apply/subscribe/commit_from_task）。

use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::RwLock;

use crate::dispatch::{Applied, ChangeOrigin, Command, Notice, Sink, StateEvent, TaskSnapshot};
use crate::revision::{CommitSequence, DomainSet, Revision, RevisionDomain, Revisions};
use crate::state::State;

/// 任务世代表（S2 的最小实现，替代完整 TaskBoard）。
///
/// 每个任务键记录最近一次 `begin` 分配的世代；`commit_from_task` 只在任务键的当前世代
/// 等于传入世代时才执行写回。
#[derive(Debug, Default)]
pub(crate) struct TaskGenerations {
    next: std::collections::HashMap<String, u64>,
    current: std::collections::HashMap<String, u64>,
}

impl TaskGenerations {
    /// 为任务键开启新一代：旧世代立即过期，返回新世代号。
    pub(crate) fn begin(&mut self, key: &str) -> u64 {
        let entry = self.next.entry(key.to_string()).or_insert(0);
        *entry = entry.wrapping_add(1);
        let generation = *entry;
        self.current.insert(key.to_string(), generation);
        generation
    }

    /// 任务键的当前世代。
    pub(crate) fn current(&self, key: &str) -> Option<u64> {
        self.current.get(key).copied()
    }

    /// 结束任务键（之后所有世代的写回都会被拒绝）。
    pub(crate) fn finish(&mut self, key: &str) {
        self.current.remove(key);
    }
}

struct Inner {
    state: RwLock<State>,
    revisions: RwLock<Revisions>,
    commit: CommitSequence,
    sinks: RwLock<Vec<(u64, Sink)>>,
    next_sink_id: AtomicU64,
    generations: RwLock<TaskGenerations>,
}

/// 订阅句柄。drop 即退订；已销毁的 store 上 drop 是空操作。
pub struct Subscription {
    store: Weak<StateStore>,
    id: u64,
}

impl Subscription {
    /// 订阅标识（测试与调试用）。
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 提前退订（幂等；drop 时也会退订）。
    pub fn unsubscribe(self) {
        drop(self);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(store) = self.store.upgrade() {
            store.unsubscribe(self.id);
        }
    }
}

/// StateStore：唯一写入口。
///
/// - `read` 只读访问（持锁期间不得 await、不得回调 sink）。
/// - `apply` 事务写：闭包返回 (R, Applied)，返回后统一递增域修订号并通知订阅者。
/// - 订阅回调在锁外执行，且只携带 StateEvent。
/// - `commit_from_task` 写回前校验任务世代，过期则拒绝并返回 false。
pub struct StateStore {
    inner: Inner,
}

impl StateStore {
    /// 新建 store 并包装成 Arc。
    pub fn new(init: State) -> Arc<Self> {
        Arc::new(Self {
            inner: Inner {
                state: RwLock::new(init),
                revisions: RwLock::new(Revisions::default()),
                commit: CommitSequence::new(),
                sinks: RwLock::new(Vec::new()),
                next_sink_id: AtomicU64::new(1),
                generations: RwLock::new(TaskGenerations::default()),
            },
        })
    }

    /// 只读访问。
    pub fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        let guard = self.inner.state.read();
        f(&guard)
    }

    /// 事务写：闭包返回本次涉及的域与副作用；返回后统一通知。
    pub fn apply<R>(&self, f: impl FnOnce(&mut State) -> (R, Applied)) -> R {
        self.apply_with_origin(ChangeOrigin::System, f)
    }

    /// 带来源的事务写。
    pub fn apply_with_origin<R>(
        &self,
        origin: ChangeOrigin,
        f: impl FnOnce(&mut State) -> (R, Applied),
    ) -> R {
        let (result, applied) = {
            let mut guard = self.inner.state.write();
            f(&mut guard)
        };
        if !applied.domains.is_empty() || !applied.notices.is_empty() {
            self.publish(applied.domains, origin, applied.notices, Vec::new());
        }
        result
    }

    /// 当前某域的修订号。
    pub fn revision(&self, d: RevisionDomain) -> Revision {
        self.inner.revisions.read().get(d)
    }

    /// 全部 9 域的修订号快照。
    pub fn revisions(&self) -> Revisions {
        *self.inner.revisions.read()
    }

    /// 最近一次提交的全局序号（无提交时为 0）。
    pub fn commit_revision(&self) -> Revision {
        self.inner.commit.load()
    }

    /// 订阅状态事件；返回的 Subscription drop 即退订。
    pub fn subscribe(self: &Arc<Self>, sink: Sink) -> Subscription {
        let id = self.inner.next_sink_id.fetch_add(1, Ordering::AcqRel);
        self.inner.sinks.write().push((id, sink));
        Subscription {
            store: Arc::downgrade(self),
            id,
        }
    }

    /// 当前订阅者数量。
    pub fn subscriber_count(&self) -> usize {
        self.inner.sinks.read().len()
    }

    fn unsubscribe(&self, id: u64) {
        self.inner.sinks.write().retain(|(sid, _)| *sid != id);
    }

    /// 任务线程写回：世代过期时拒绝并返回 false。
    ///
    /// 任务键当前世代必须等于传入的 generation 才执行闭包；否则不修改状态、不通知。
    pub fn commit_from_task(
        &self,
        key: &str,
        generation: u64,
        f: impl FnOnce(&mut State) -> Applied,
    ) -> bool {
        {
            let gens = self.inner.generations.read();
            if gens.current(key) != Some(generation) {
                return false;
            }
        }
        let applied = {
            let mut guard = self.inner.state.write();
            f(&mut guard)
        };
        if !applied.domains.is_empty() || !applied.notices.is_empty() {
            self.publish(
                applied.domains,
                ChangeOrigin::Task(key.to_string(), generation),
                applied.notices,
                Vec::new(),
            );
        }
        true
    }

    /// 为任务键开启新一代（S3 TaskBoard 的轻量替代：只分配并记录世代号）。
    pub fn begin_task(&self, key: &str) -> u64 {
        self.inner.generations.write().begin(key)
    }

    /// 结束任务键（之后该键的 `commit_from_task` 全部拒绝）。
    pub fn finish_task(&self, key: &str) {
        self.inner.generations.write().finish(key);
    }

    /// 任务键当前世代。
    pub fn current_generation(&self, key: &str) -> Option<u64> {
        self.inner.generations.read().current(key)
    }

    /// 应用一条命令并返回本次的 Applied（同时通知订阅者）。
    pub fn apply_command(&self, cmd: Command) -> Applied {
        let mut out = Applied::none();
        self.apply_with_origin(ChangeOrigin::User, |state| {
            let applied = apply_command_to_state(state, cmd);
            out = applied.clone();
            ((), applied)
        });
        out
    }

    /// 通知订阅者：先递增域修订号与全局提交序号，再在锁外回调每个 sink。
    fn publish(
        &self,
        domains: DomainSet,
        origin: ChangeOrigin,
        notices: Vec<Notice>,
        tasks: Vec<TaskSnapshot>,
    ) {
        let event = {
            let mut revs = self.inner.revisions.write();
            for d in domains.iter() {
                revs.bump(d);
            }
            let revision = self.inner.commit.bump();
            StateEvent {
                revision,
                domains,
                origin,
                tasks,
                notices,
            }
        };
        let sinks: Vec<Sink> = self
            .inner
            .sinks
            .read()
            .iter()
            .map(|(_, sink)| Arc::clone(sink))
            .collect();
        for sink in sinks {
            sink(&event);
        }
    }
}

/// 把一条命令应用到 State，返回 () 与涉及的域/notices。
pub fn apply_command_to_state(state: &mut State, cmd: Command) -> Applied {
    let mut applied = Applied::none();
    match cmd {
        Command::SelectSingle(i) => {
            state.select_single(i);
            applied.insert(RevisionDomain::Selection);
        }
        Command::ToggleSelect(i) => {
            state.toggle_select(i);
            applied.insert(RevisionDomain::Selection);
        }
        Command::SelectRange(i) => {
            state.select_range(i);
            applied.insert(RevisionDomain::Selection);
        }
        Command::SelectAll => {
            state.select_all();
            applied.insert(RevisionDomain::Selection);
        }
        Command::DeselectAll => {
            state.deselect_all();
            applied.insert(RevisionDomain::Selection);
        }
        Command::SetSort { by, direction } => {
            state.sort_by = by;
            state.sort_direction = direction;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetSortBy(by) => {
            state.sort_by = by;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetSearchQuery(q) => {
            state.criteria.search_query = q;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::ClearSearchQuery => {
            state.criteria.search_query.clear();
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetViewMode(mode) => {
            state.view_mode = mode;
            applied.insert(RevisionDomain::View);
        }
        Command::EnterCropMode => {
            state.sync_adjustments_to_primary();
            state.enter_crop_draft(state.adjust.crop);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::CommitCrop => {
            state.sync_adjustments_to_primary();
            let _ = state.commit_crop_sync();
            applied.insert(RevisionDomain::Library);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::CancelCrop => {
            state.cancel_crop_draft();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::ZoomPreviewStep(factor) => {
            state.zoom_preview_step(factor);
            applied.insert(RevisionDomain::Preview);
        }
        Command::SetPreviewView { zoom, pan } => {
            if zoom.is_finite() {
                state.preview_zoom = zoom.clamp(0.1, 16.0);
            }
            if pan.0.is_finite() && pan.1.is_finite() {
                state.preview_pan = pan;
            }
            applied.insert(RevisionDomain::Preview);
        }
        Command::SetAdjustField { field, raw } => {
            state.sync_adjustments_to_primary();
            state.apply_adjust_field(field, raw);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::Library);
        }
        Command::StepAdjustField { field, delta } => {
            state.step_adjust_field(field, delta);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::Library);
        }
        Command::ResetAdjustField(field) => {
            state.sync_adjustments_to_primary();
            state.reset_adjust_field(field);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::Library);
        }
        Command::ResetAllAdjustments => {
            state.sync_adjustments_to_primary();
            state.reset_all_adjustments();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::Library);
        }
        Command::NavigateStackGroup(delta) => {
            state.navigate_stack_group(delta);
            applied.insert(RevisionDomain::Selection);
        }
        Command::NavigateIntraStack(delta) => {
            state.navigate_intra_stack(delta);
            applied.insert(RevisionDomain::Selection);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::OpenPhotoContextMenu { x, y, target } => {
            state.context_menu = Some(crate::state::PhotoContextMenu {
                x,
                y,
                target,
                items: Vec::new(),
                selected: 0,
                plugin_actions: Vec::new(),
            });
            applied.insert(RevisionDomain::View);
        }
        Command::CloseContextMenu => {
            if state.context_menu.take().is_some() {
                applied.insert(RevisionDomain::View);
            }
        }
        Command::MoveContextMenuSelection(delta) => {
            state.move_context_menu_selection(delta);
            applied.insert(RevisionDomain::View);
        }
        Command::OpenDialog(dialog) => {
            if state.try_open_dialog(dialog) {
                applied.insert(RevisionDomain::View);
            }
        }
        Command::CloseDialog => {
            if state.active_dialog.take().is_some() {
                applied.insert(RevisionDomain::View);
            }
        }
        Command::SetStatusMessage(text) => {
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::SetGridColumns(cols) => {
            state.grid_columns = cols.max(1);
            state.app_config.grid_columns = cols.clamp(2, 5) as u32;
            state.save_config();
            applied.insert(RevisionDomain::Config);
            applied.insert(RevisionDomain::View);
        }
        Command::SetLightsOut(mode) => {
            if state.lights_out != mode {
                state.lights_out = mode;
                state.lights_out_toast_gen = state.lights_out_toast_gen.wrapping_add(1);
                let generation = state.lights_out_toast_gen;
                state.lights_out_toast = Some((mode, generation));
                applied.insert(RevisionDomain::View);
            }
        }
        Command::CycleLightsOut => {
            let next = state.lights_out.next();
            state.lights_out = next;
            state.lights_out_toast_gen = state.lights_out_toast_gen.wrapping_add(1);
            let generation = state.lights_out_toast_gen;
            state.lights_out_toast = Some((next, generation));
            applied.insert(RevisionDomain::View);
        }
        Command::RecomputePipeline => {
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::ToggleSemanticChip(chip) => {
            state.toggle_semantic_chip(chip);
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::ClearSemanticState => {
            state.clear_semantic_state();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::OpenDirectory(dir) => {
            // 目录变化：清单、管线与选中都要刷新，状态栏同步提示。
            state.open_directory(std::path::PathBuf::from(dir.clone()));
            applied.insert(RevisionDomain::Library);
            applied.insert(RevisionDomain::Pipeline);
            applied.insert(RevisionDomain::Selection);
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status {
                text: format!("正在打开目录：{dir}"),
            });
        }
        Command::CloseDirectory => {
            state.close_directory();
            applied.insert(RevisionDomain::Library);
            applied.insert(RevisionDomain::Pipeline);
            applied.insert(RevisionDomain::Selection);
            applied.insert(RevisionDomain::View);
        }
        Command::Rescan => {
            if state.current_dir.is_some() {
                state.rescan_directory();
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
            }
        }
        Command::SetSetting { key, value } => {
            let (changed, text) = state.set_setting(&key, &value);
            if changed {
                applied.insert(RevisionDomain::Config);
            }
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::RunContextMenuItem { id } => {
            apply_context_menu_item(state, &id, &mut applied);
        }
        Command::SetRating(raw) => {
            let prev_sel = state.selected_indices.clone();
            let count = state.set_rating(raw);
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                if state.selected_indices != prev_sel {
                    applied.insert(RevisionDomain::Selection);
                }
            }
        }
        Command::SetFlag(flag) => {
            let prev_sel = state.selected_indices.clone();
            let count = state.set_flag(flag);
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                if state.selected_indices != prev_sel {
                    applied.insert(RevisionDomain::Selection);
                }
            }
        }
        Command::SetColorLabel(label) => {
            let prev_sel = state.selected_indices.clone();
            let count = state.set_color_label(label);
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                if state.selected_indices != prev_sel {
                    applied.insert(RevisionDomain::Selection);
                }
            }
        }
        Command::Undo => {
            let outcomes = state.undo_last_op();
            let text = if outcomes.is_empty() {
                "没有可撤销的操作".to_string()
            } else {
                let ok_count = outcomes.iter().filter(|o| o.result.is_ok()).count();
                let fail_count = outcomes.len() - ok_count;
                if fail_count == 0 {
                    format!("已撤销 {ok_count} 项操作")
                } else {
                    format!("已撤销 {ok_count} 项操作（{fail_count} 项失败）")
                }
            };
            state.set_status_message(text.clone());
            if !outcomes.is_empty() {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Preview);
            }
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::CopyAdjustments => {
            state.copy_adjustments();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status {
                text: "已复制调整参数".to_string(),
            });
        }
        Command::PasteAdjustments => {
            let ok = state.paste_adjustments();
            if ok {
                applied.insert(RevisionDomain::Preview);
            }
            applied.insert(RevisionDomain::View);
            let text = state
                .status_message
                .as_ref()
                .map(|(m, _)| m.clone())
                .unwrap_or_else(|| {
                    if ok {
                        "已粘贴调整参数".to_string()
                    } else {
                        "剪贴板里没有调整参数".to_string()
                    }
                });
            applied.push_notice(Notice::Status { text });
        }
        Command::NavigateFirst => {
            if let Some(&first) = state.display_order.first() {
                if state.view_mode == crate::state::ViewMode::Slideshow {
                    state.slideshow_pos = 0;
                    applied.insert(RevisionDomain::View);
                }
                state.select_single(first);
                applied.insert(RevisionDomain::Selection);
            }
        }
        Command::NavigateLast => {
            if let Some(&last) = state.display_order.last() {
                if state.view_mode == crate::state::ViewMode::Slideshow {
                    state.slideshow_pos = state.display_order.len() - 1;
                    applied.insert(RevisionDomain::View);
                }
                state.select_single(last);
                applied.insert(RevisionDomain::Selection);
            }
        }
        Command::ToggleSlideshowPlay => {
            state.slideshow_paused = !state.slideshow_paused;
            let text = if state.slideshow_paused {
                "幻灯片已暂停"
            } else {
                "幻灯片继续播放"
            }
            .to_string();
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::ResetPreviewZoom => {
            state.preview_zoom = 1.0;
            state.preview_pan = (0.0, 0.0);
            state.preview_drag_start = None;
            state.cancel_preview_full_load();
            applied.insert(RevisionDomain::Preview);
        }
        Command::ToggleOneToOne => {
            if (state.preview_zoom - 1.0).abs() > 1e-4 {
                state.preview_zoom = 1.0;
                state.preview_pan = (0.0, 0.0);
                state.preview_drag_start = None;
                state.cancel_preview_full_load();
            } else {
                let fit = state.preview_fit().unwrap_or(0.5);
                let target = (1.0 / fit.max(1e-4)).clamp(1.0, 16.0);
                state.preview_zoom = if (target - 1.0).abs() < 1e-4 {
                    2.0
                } else {
                    target
                };
            }
            applied.insert(RevisionDomain::Preview);
        }
        Command::ToggleCompare => {
            state.compare_mode = !state.compare_mode;
            if state.compare_mode {
                if state.compare_secondary_path.is_none()
                    && let Some(primary) = state.primary_selected_index()
                    && let Some(secondary) = state.pick_compare_secondary_index(primary)
                    && let Some(meta) = state.items.get(secondary)
                {
                    state.compare_secondary_path = Some(meta.primary_path.clone());
                }
            } else {
                state.compare_secondary_path = None;
                state.compare_secondary_image = None;
                state.cancel_compare_secondary_load();
            }
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
        }
        Command::ToggleBbox => {
            state.show_bbox = !state.show_bbox;
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
        }
        Command::ToggleFocus => {
            state.show_focus = !state.show_focus;
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
        }
        Command::ToggleClipping => {
            state.show_clipping = !state.show_clipping;
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
        }
        Command::CycleFocusPeaking => {
            let next = state.preview_peaking.mode.next();
            state.preview_peaking.mode = next;
            if !next.is_active() {
                state.preview_peaking_mask = None;
            }
            let text = format!("对焦峰值：{}", next.label());
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.push_notice(Notice::Status { text });
        }
        Command::SetFocusPeakingMode(mode) => {
            state.preview_peaking.mode = mode;
            if !mode.is_active() {
                state.preview_peaking_mask = None;
            }
            let text = if mode.is_active() {
                format!("对焦峰值：{}", mode.label())
            } else {
                "已关闭对焦峰值".to_owned()
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.push_notice(Notice::Status { text });
        }
        Command::CycleFocusPeakingColor => {
            state.preview_peaking.color = state.preview_peaking.color.next();
            let text = format!("对焦峰值颜色：{}", state.preview_peaking.color.label());
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.push_notice(Notice::Status { text });
        }
        Command::CycleFocusPeakingSensitivity => {
            let cur = state.preview_peaking.sanitized_sensitivity();
            state.preview_peaking.sensitivity = if cur < 0.42 {
                0.55
            } else if cur < 0.72 {
                0.80
            } else {
                0.30
            };
            let text = format!(
                "对焦峰值灵敏度：{}",
                state.preview_peaking.sensitivity_label()
            );
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.push_notice(Notice::Status { text });
        }
        Command::ToggleShadowBoost => {
            state.apply_shadow_boost_toggle_state();
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            if let Some((text, _)) = state.status_message.as_ref() {
                applied.push_notice(Notice::Status { text: text.clone() });
            }
        }
        Command::ToggleThemeMode => {
            state.toggle_theme_mode();
            applied.insert(RevisionDomain::Config);
            applied.insert(RevisionDomain::View);
            if let Some((text, _)) = state.status_message.as_ref() {
                applied.push_notice(Notice::Status { text: text.clone() });
            }
        }
        Command::SetCropRect { x, y, w, h } => {
            state.set_crop_rect(x, y, w, h);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::SetCropRotation(deg) => {
            state.set_crop_rotation(deg);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::ResetCrop => {
            state.reset_crop();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::CycleCropGuide => {
            state.crop_guide = state.crop_guide.next();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::FlipCropGuideOrientation => {
            state.flip_crop_guide_orientation();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::FlipCropOrientation => {
            state.flip_crop_orientation();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::ToggleCropAspectLock => {
            state.crop_draft.aspect_locked = !state.crop_draft.aspect_locked;
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::CycleCropOverlayVisibility => {
            state.crop_guide_visibility = state.crop_guide_visibility.next();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::ToggleCropStraighten => {
            state.crop_straighten_tool = !state.crop_straighten_tool;
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::Rotate90Cw => {
            state.rotate_crop_90(1);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::Rotate90Ccw => {
            state.rotate_crop_90(-1);
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::FlipHorizontal => {
            state.flip_crop_horizontal();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::FlipVertical => {
            state.flip_crop_vertical();
            applied.insert(RevisionDomain::Preview);
            applied.insert(RevisionDomain::View);
        }
        Command::ReviewPrevSubject => {
            if state.review_step_subject(-1).is_some() {
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
            }
        }
        Command::ReviewNextSubject => {
            if state.review_step_subject(1).is_some() {
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
            }
        }
        Command::ReviewPickCandidate(cand_idx) => {
            if let Some((_name, burst_synced, advanced_photo)) =
                state.review_pick_candidate_with_options(cand_idx, true)
            {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                if advanced_photo || burst_synced > 0 {
                    applied.insert(RevisionDomain::Selection);
                }
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                if let Some((text, _)) = state.status_message.as_ref() {
                    applied.push_notice(Notice::Status { text: text.clone() });
                }
            }
        }
        Command::ReviewConfirmSubject => {
            if let Some((_idx, burst_synced, advanced_photo)) =
                state.review_confirm_subject_with_options(true)
            {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                if advanced_photo || burst_synced > 0 {
                    applied.insert(RevisionDomain::Selection);
                }
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                if let Some((text, _)) = state.status_message.as_ref() {
                    applied.push_notice(Notice::Status { text: text.clone() });
                }
            }
        }
        Command::ReviewConfirmAllSubjects => {
            if let Some((count, burst_synced, advanced_photo)) =
                state.review_confirm_all_subjects_with_options(true)
            {
                if count > 0 || burst_synced > 0 {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                }
                if advanced_photo {
                    applied.insert(RevisionDomain::Selection);
                }
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                if let Some((text, _)) = state.status_message.as_ref() {
                    applied.push_notice(Notice::Status { text: text.clone() });
                }
            }
        }
        Command::ReviewSkipSubject => {
            if state.review_skip_subject().is_some() {
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
            }
        }
        Command::ReviewConfirmSpeciesCluster(species) => {
            let (count, burst_synced, advanced_photo) =
                state.review_confirm_species_cluster_with_options(&species, true);
            if count > 0 || burst_synced > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                if advanced_photo {
                    applied.insert(RevisionDomain::Selection);
                }
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                if let Some((text, _)) = state.status_message.as_ref() {
                    applied.push_notice(Notice::Status { text: text.clone() });
                }
            }
        }
        Command::ReviewSetManualSpecies { cn, latin } => {
            match state.review_set_manual_species(cn, latin, true) {
                Ok((_, burst_synced, advanced_photo)) => {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    if advanced_photo || burst_synced > 0 {
                        applied.insert(RevisionDomain::Selection);
                    }
                    applied.insert(RevisionDomain::View);
                    applied.insert(RevisionDomain::Preview);
                    if let Some((text, _)) = state.status_message.as_ref() {
                        applied.push_notice(Notice::Status { text: text.clone() });
                    }
                }
                Err(err) => {
                    state.set_status_message(err.clone());
                    applied.push_notice(Notice::Status { text: err });
                }
            }
        }
        Command::ReviewDeleteSubject => {
            if let Some(deleted) = state.review_delete_subject() {
                if deleted {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Pipeline);
                    applied.insert(RevisionDomain::Selection);
                }
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
                if let Some((text, _)) = state.status_message.as_ref() {
                    applied.push_notice(Notice::Status { text: text.clone() });
                }
            }
        }
        Command::ReviewExit => {
            state.review_exit();
            applied.insert(RevisionDomain::View);
        }
        Command::ReviewNextPhoto => {
            if state.review_step_photo(1).is_some() {
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
            }
        }
        Command::ReviewPrevPhoto => {
            if state.review_step_photo(-1).is_some() {
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
            }
        }
        Command::SetShowBbox(enabled) => {
            if state.show_bbox != enabled {
                state.show_bbox = enabled;
                applied.insert(RevisionDomain::View);
                applied.insert(RevisionDomain::Preview);
            }
        }
        Command::SetMediaKind(kind) => {
            state.criteria.media_kind = kind;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetQuickFilter(filter) => {
            use crate::dispatch::QuickFilter as QF;
            use photo_domain::{Flag, RecognitionFilter};
            state.criteria.unflagged_filter = false;
            match filter {
                QF::All => {
                    state.criteria.flag_filter = None;
                    state.criteria.recognition_filter = RecognitionFilter::All;
                }
                QF::Pick => {
                    state.criteria.flag_filter = Some(Flag::Pick);
                    state.criteria.recognition_filter = RecognitionFilter::All;
                }
                QF::Review => {
                    state.criteria.flag_filter = None;
                    state.criteria.recognition_filter = RecognitionFilter::NeedsReviewSubject;
                }
                QF::Unrecognized => {
                    state.criteria.flag_filter = None;
                    state.criteria.recognition_filter = RecognitionFilter::Unrecognized;
                }
            }
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetStackMode(mode) => {
            state.app_config.stack_mode = mode;
            state.recompute_pipeline();
            state.save_config();
            applied.insert(RevisionDomain::Pipeline);
            applied.insert(RevisionDomain::Config);
        }
        Command::ToggleBatchIgnoreFilter(ignore) => {
            state.batch_ignore_filter = ignore.unwrap_or(!state.batch_ignore_filter);
            applied.insert(RevisionDomain::View);
        }
        Command::ClearAllFilters => {
            state.clear_all_filters();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetMinRating(raw) => {
            let rating = match raw.min(5) {
                0 => None,
                1 => Some(photo_domain::Rating::One),
                2 => Some(photo_domain::Rating::Two),
                3 => Some(photo_domain::Rating::Three),
                4 => Some(photo_domain::Rating::Four),
                _ => Some(photo_domain::Rating::Five),
            };
            state.criteria.min_rating = rating;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::ToggleFavoriteDir(dir) => {
            let now_fav = state.toggle_favorite_dir(&dir);
            let label = if now_fav {
                format!("已收藏目录：{}", dir.display())
            } else {
                format!("已取消收藏：{}", dir.display())
            };
            state.set_status_message(label.clone());
            applied.insert(RevisionDomain::Config);
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text: label });
        }
        Command::RemoveRecentDir(dir) => {
            state.remove_recent_dir(&dir);
            let text = format!("已从最近打开移除：{}", dir.display());
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::Config);
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::ApplyAdjustmentsToSelection => {
            let count = state.apply_adjustments_to_selection();
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Preview);
            }
            applied.insert(RevisionDomain::View);
            if let Some((text, _)) = state.status_message.as_ref() {
                applied.push_notice(Notice::Status { text: text.clone() });
            }
        }
        Command::ReusePreviousAdjustments => {
            match state.reuse_previous_adjustments() {
                Some(count) if count > 0 => {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Preview);
                }
                None => {
                    state.set_status_message("没有上一张可沿用");
                }
                _ => {}
            }
            applied.insert(RevisionDomain::View);
            if let Some((text, _)) = state.status_message.as_ref() {
                applied.push_notice(Notice::Status { text: text.clone() });
            }
        }
        Command::RunImageTaggers => {
            let text = if state.selected_indices.is_empty() {
                "请先选择需要打标签的照片".to_owned()
            } else if state.tagger_engine.lock().is_none() {
                "未加载图像自动标签模型插件，请先在扩展市场安装并启用".to_owned()
            } else {
                format!(
                    "已提交 {} 张照片的图像标签请求",
                    state.selected_indices.len()
                )
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::ToggleRegionSelect(explicit) => {
            let next = explicit.unwrap_or(!state.region_select);
            state.region_select = next;
            if !next {
                state.region_drag_start = None;
                state.region_bbox = None;
            }
            let text = if next {
                "已开启框选识别模式"
            } else {
                "已关闭框选识别模式"
            }
            .to_owned();
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.push_notice(Notice::Status { text });
        }
        Command::CenterSubject => {
            let meta = state
                .selected_indices
                .first()
                .and_then(|&i| state.items.get(i));
            let bbox = meta.and_then(|m| {
                let target_idx = state.selected_subject_index;
                target_idx
                    .and_then(|idx| m.subjects.iter().find(|s| s.index == idx))
                    .or_else(|| m.subjects.first())
                    .map(|s| s.bbox)
                    .or(m.taxon_bbox)
            });
            let text = if let Some(b) = bbox {
                if state.preview_zoom > 1.05 {
                    state.preview_zoom = 1.0;
                    state.preview_pan = (0.0, 0.0);
                    "已复位主体缩放".to_owned()
                } else {
                    let bw = (b.x2 - b.x1).abs().clamp(0.05, 1.0) as f64;
                    let bh = (b.y2 - b.y1).abs().clamp(0.05, 1.0) as f64;
                    let zoom = (0.55 / bw.max(bh)).clamp(1.5, 4.0);
                    state.preview_zoom = zoom;
                    // 与 PreviewView / previewState.ts 统一使用 CSS 像素偏移；视口尺寸未知时不写归一化小值。
                    if let (Some(container), Some(m)) = (state.preview_viewport_size, meta)
                        && container.0 > 0.0
                        && container.1 > 0.0
                    {
                        let natural = (
                            m.image_width.unwrap_or(4000).max(1) as f64,
                            m.image_height.unwrap_or(3000).max(1) as f64,
                        );
                        let fit = pitta_model::preview_math::preview_fit(container, natural);
                        let disp_w = natural.0 * fit * zoom;
                        let disp_h = natural.1 * fit * zoom;
                        let cx = ((b.x1 + b.x2) * 0.5) as f64;
                        let cy = ((b.y1 + b.y2) * 0.5) as f64;
                        let max_x = ((disp_w - container.0) * 0.5).max(0.0);
                        let max_y = ((disp_h - container.1) * 0.5).max(0.0);
                        state.preview_pan = (
                            ((0.5 - cx) * disp_w).clamp(-max_x, max_x),
                            ((0.5 - cy) * disp_h).clamp(-max_y, max_y),
                        );
                    } else {
                        state.preview_pan = (0.0, 0.0);
                    }
                    format!("已居中放大主体（{zoom:.1}×）")
                }
            } else {
                "当前照片没有可居中的主体框".to_owned()
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Preview);
            applied.push_notice(Notice::Status { text });
        }
        Command::FindSimilar => {
            let target = state
                .selected_indices
                .first()
                .and_then(|&i| state.items.get(i))
                .and_then(|m| {
                    let rel = crate::state::rel_path_for_capture(
                        state.current_dir.as_deref(),
                        &m.primary_path,
                    );
                    let emb = state.photo_embeddings.get(&rel)?;
                    let vec = if !emb.vector.is_empty() {
                        emb.vector.clone()
                    } else {
                        emb.full_frame_vector.clone()?
                    };
                    Some(crate::state::SimilarityTarget {
                        primary_path: m.primary_path.clone(),
                        rel_path: rel,
                        display_name: m.base_name.clone(),
                        reference_vector: vec,
                        reference_full_frame: emb.full_frame_vector.clone(),
                        threshold: photo_engine::semantic_search::DEFAULT_SIMILARITY_THRESHOLD,
                    })
                });
            let text = if let Some(sim_target) = target {
                let name = sim_target.display_name.clone();
                state.similarity_target = Some(sim_target);
                state.semantic_bar_expanded = true;
                state.recompute_pipeline();
                applied.insert(RevisionDomain::Pipeline);
                format!("已按 {name} 检索相似画面")
            } else {
                "当前照片尚未提取语义向量，请先提取语义向量".to_owned()
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::ExtractEmbeddings => {
            let text = if state.items.is_empty() {
                "当前目录没有可提取语义向量的照片".to_owned()
            } else if state.is_extracting_embeddings {
                "语义向量提取任务正在进行中".to_owned()
            } else if !state.recognizer_resident.load(Ordering::Acquire)
                && state.recognizer.try_lock().is_some_and(|g| g.is_none())
            {
                "未加载支持语义向量的识别模型（如 BioCLIP），请先在扩展市场安装并启用".to_owned()
            } else {
                "语义向量提取请在后台识别任务中执行".to_owned()
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::ToggleSemanticBar(explicit) => {
            state.semantic_bar_expanded = explicit.unwrap_or(!state.semantic_bar_expanded);
            applied.insert(RevisionDomain::View);
        }
        Command::StartCopy => {
            let text = if state.is_copying {
                "保存到电脑任务正在进行中".to_owned()
            } else if state.copy.dest_dir.is_none() {
                "尚未设置保存目标目录，请先选择目标目录".to_owned()
            } else if state.selected_indices.is_empty() && state.items.is_empty() {
                "当前目录没有可保存的照片".to_owned()
            } else {
                "请通过 BatchCopy 指定目标目录以启动复制任务".to_owned()
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::CancelCopy => {
            state.copy_cancel.store(true, Ordering::Release);
            let was_copying = state.is_copying;
            state.is_copying = false;
            let text = if was_copying {
                "已取消保存到电脑"
            } else {
                "当前没有进行中的复制任务"
            }
            .to_owned();
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.insert(RevisionDomain::Tasks);
            applied.push_notice(Notice::Status { text });
        }
        Command::SetSpeciesFilter(species) => {
            state.set_species_filter(species.clone());
            let text = match state.active_species_filter() {
                Some(name) => format!("已按物种筛选：{name}"),
                None => "已清除物种筛选".to_owned(),
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::Pipeline);
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::SetLocationFilter(location) => {
            state.set_location_filter(location);
            let text = match state.active_location_filter.as_deref() {
                Some(name) => format!("已按地点筛选：{name}"),
                None => "已清除地点筛选".to_owned(),
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::Pipeline);
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::SetFormatFilter(format) => {
            state.criteria.format_filter = format;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetFlagFilter { flag, unflagged } => {
            if unflagged {
                state.criteria.flag_filter = None;
                state.criteria.unflagged_filter = true;
            } else {
                state.criteria.flag_filter = flag;
                state.criteria.unflagged_filter = false;
            }
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetColorFilter(color) => {
            state.criteria.color_label = match color {
                None | Some(photo_domain::ColorLabel::None) => None,
                other => other,
            };
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetRecognitionFilter(status) => {
            state.criteria.recognition_filter = status;
            state.recompute_pipeline();
            applied.insert(RevisionDomain::Pipeline);
        }
        Command::SetClientTitleBar(enabled) => {
            state.client_title_bar = enabled;
            applied.insert(RevisionDomain::Config);
            applied.insert(RevisionDomain::View);
        }
        Command::AddKeyword(kw) => {
            let count = state.add_keyword(&kw);
            if count > 0 {
                state.recompute_pipeline();
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
            }
        }
        Command::RemoveKeyword(kw) => {
            let count = state.remove_keyword(&kw);
            if count > 0 {
                state.recompute_pipeline();
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
            }
        }
        Command::ConfirmPluginTrash => {
            if state.take_pending_plugin_trash().is_some() {
                applied.insert(RevisionDomain::View);
            }
        }
        Command::CancelPluginTrash => {
            if state.take_pending_plugin_trash().is_some() {
                applied.insert(RevisionDomain::View);
                applied.push_notice(Notice::Status {
                    text: "已取消插件回收站操作".to_owned(),
                });
            }
        }
        Command::SelectSubject(idx) => {
            if state.select_subject(idx) {
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Preview);
                applied.insert(RevisionDomain::View);
            }
        }
        Command::DeleteSubject(idx) => {
            if state.delete_subject(idx) {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Preview);
                applied.insert(RevisionDomain::View);
            } else {
                applied.insert(RevisionDomain::View);
            }
            if let Some((text, _)) = state.status_message.as_ref() {
                applied.push_notice(Notice::Status { text: text.clone() });
            }
        }
        Command::SelectStackMember(member_idx) => {
            if state.select_stack_member(member_idx) {
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Preview);
                applied.insert(RevisionDomain::View);
            }
        }
        Command::PromoteStackLeader => {
            if state.promote_stack_leader() {
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Selection);
                applied.insert(RevisionDomain::Preview);
                applied.insert(RevisionDomain::View);
                if let Some((text, _)) = state.status_message.as_ref() {
                    applied.push_notice(Notice::Status { text: text.clone() });
                }
            }
        }
        Command::SaveAdjustPreset { name } => {
            let text = match state.save_adjust_preset(&name) {
                Ok(saved) => {
                    applied.insert(RevisionDomain::Config);
                    format!("已保存调色预设：{saved}")
                }
                Err(err) => err,
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::ApplyAdjustPreset { name } => {
            let text = match state.apply_adjust_preset(&name) {
                Ok(applied_name) => {
                    applied.insert(RevisionDomain::Library);
                    applied.insert(RevisionDomain::Preview);
                    format!("已应用调色预设：{applied_name}")
                }
                Err(err) => err,
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::DeleteAdjustPreset { name } => {
            let text = match state.delete_adjust_preset(&name) {
                Ok(removed) => {
                    applied.insert(RevisionDomain::Config);
                    format!("已删除调色预设：{removed}")
                }
                Err(err) => err,
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::SaveExportPreset {
            name,
            format,
            quality,
            long_edge,
            template,
        } => {
            let text = match state.save_export_preset(&name, &format, quality, long_edge, &template)
            {
                Ok(saved) => {
                    applied.insert(RevisionDomain::Config);
                    format!("已保存导出预设：{saved}")
                }
                Err(err) => err,
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::DeleteExportPreset { name } => {
            let text = match state.delete_export_preset(&name) {
                Ok(removed) => {
                    applied.insert(RevisionDomain::Config);
                    format!("已删除导出预设：{removed}")
                }
                Err(err) => err,
            };
            state.set_status_message(text.clone());
            applied.insert(RevisionDomain::View);
            applied.push_notice(Notice::Status { text });
        }
        Command::SetSimilarityThreshold(threshold) => {
            if state.set_similarity_threshold(threshold) {
                let pct = (threshold.clamp(0.0, 1.0) * 100.0).round() as u32;
                let text = format!("相似阈值已调整为 ≥{pct}%");
                state.set_status_message(text.clone());
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::View);
                applied.push_notice(Notice::Status { text });
            }
        }
        Command::ExitSimilaritySearch => {
            if state.exit_similarity_search() {
                let text = "已退出相似画面检索".to_owned();
                state.set_status_message(text.clone());
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::View);
                applied.push_notice(Notice::Status { text });
            }
        }
    }
    applied
}

fn apply_context_menu_item(state: &mut State, id: &str, applied: &mut Applied) {
    use pitta_model::context_menu::ContextMenuAction as A;

    let Some(menu) = state.context_menu.as_ref() else {
        return;
    };
    let Some(item) = menu
        .items
        .iter()
        .find(|i| crate::dispatch::context_menu_action_id(i.action) == id)
        .cloned()
    else {
        let text = format!("未知菜单项：{id}");
        state.set_status_message(text.clone());
        applied.push_notice(Notice::Status { text });
        return;
    };
    if item.disabled {
        let text = format!("菜单项不可用：{}", item.label);
        state.set_status_message(text.clone());
        applied.push_notice(Notice::Status { text });
        return;
    }

    let menu = state.context_menu.take().expect("context menu present");
    applied.insert(RevisionDomain::View);

    let target = menu.target;
    if let Some(idx) = state.items.iter().position(|m| m.primary_path == target) {
        state.focus_selection_on(idx);
        applied.insert(RevisionDomain::Selection);
    }
    let paths = state.context_menu_paths(&target);

    match item.action {
        A::OpenPreview => {
            state.clear_plugin_center_view();
            state.view_mode = crate::state::ViewMode::Preview;
            applied.insert(RevisionDomain::Preview);
        }
        A::PlayExternal => {
            let text = format!("已请求外部播放：{target}");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::CopyImage => {
            let text = format!("已请求复制图片：{target}");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::CopyPath => {
            let text = if paths.len() > 1 {
                format!("已复制 {} 个文件路径", paths.len())
            } else {
                format!("已复制路径：{target}")
            };
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::OpenFolder => {
            let text = format!("已请求打开所在文件夹：{target}");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::SetPick => {
            let count = state.set_flag_for_paths(&paths, Some(photo_domain::Flag::Pick));
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
            }
            let text = format!("已标识为 Pick（{count} 项）");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::SetReject => {
            let count = state.set_flag_for_paths(&paths, Some(photo_domain::Flag::Reject));
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
            }
            let text = format!("已标为 Reject（{count} 项）");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::ClearFlag => {
            let count = state.set_flag_for_paths(&paths, None);
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
            }
            let text = format!("已清除旗标（{count} 项）");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::RateFive => {
            let count = state.set_rating_for_paths(&paths, 5);
            if count > 0 {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
            }
            let text = format!("已评 5 星（{count} 项）");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::MoveToTrash => {
            state.try_open_dialog(crate::state::ActiveDialog::DeleteConfirm);
        }
        A::ConfirmSubject(n) => {
            state.selected_subject_index = Some(n);
            if state.review_confirm_subject().is_some() {
                applied.insert(RevisionDomain::Library);
                applied.insert(RevisionDomain::Pipeline);
                applied.insert(RevisionDomain::Preview);
                let text = format!("已确认主体 #{}", n + 1);
                state.set_status_message(text.clone());
                applied.push_notice(Notice::Status { text });
            }
        }
        A::CorrectSubject(n) => {
            state.selected_subject_index = Some(n);
            state.subject_review_focus = true;
            state.pending_activate_review_panel = true;
            let text = format!("已定位修正主体 #{}", n + 1);
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::DeleteSubject(n) => {
            state.selected_subject_index = Some(n);
            state.subject_delete_confirm = Some(n);
            let text = format!("已标记待删除主体 #{}", n + 1);
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
        A::PluginAction(n) => {
            let label = menu
                .plugin_actions
                .get(n)
                .map(|a| a.label.clone())
                .unwrap_or_else(|| format!("插件动作 #{n}"));
            let text = format!("已触发插件动作：{label}");
            state.set_status_message(text.clone());
            applied.push_notice(Notice::Status { text });
        }
    }
}

#[cfg(test)]
mod state_tasks_tests {
    use super::*;
    use photo_domain::{
        AdjustParams, BBox, CaptureMeta, ColorLabel, Flag, ImageFormat, Recognition,
        RecognitionFailureStage, RecognitionFilter, RecognitionStatus, SubjectRecognition,
        SubjectSource, TaxonCandidate, TaxonMatch,
    };
    use photo_engine::folder_db::FolderDb;
    use photo_engine::global_db::GlobalDb;
    use pitta_model::adjust::AdjustField;

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pitta-state-tasks-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_meta(path: &std::path::Path, idx: usize) -> CaptureMeta {
        CaptureMeta {
            index: idx,
            base_name: path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            primary_path: path.to_string_lossy().to_string(),
            primary_format: "JPEG".into(),
            image_width: Some(4000),
            image_height: Some(3000),
            ..Default::default()
        }
    }

    fn test_taxon(name: &str, latin: &str) -> TaxonMatch {
        TaxonMatch {
            taxon_id: None,
            cn_name: name.into(),
            latin_name: latin.into(),
            cn_level: photo_domain::CnLevel::Species,
            ranks: Vec::new(),
        }
    }

    #[test]
    fn adjustments_use_rel_path_fallback_and_undo_refreshes_state() {
        let dir = make_temp_dir("adj-rel-undo");
        let db = FolderDb::open_in_dir(&dir).unwrap();
        let p0 = dir.join("a.jpg");
        let p1 = dir.join("b.jpg");
        let p1_s = p1.to_string_lossy().to_string();

        // Write legacy absolute-path adjustment for b.jpg to verify fallback read.
        let mut legacy = AdjustParams::default();
        legacy.exposure = -0.5;
        legacy.crop.left = 0.2;
        db.put_adjustments(&p1_s, &legacy).unwrap();

        let mut s = State::with_config(
            photo_config::AppConfig::default(),
            None,
            0,
            crate::state::PluginsDialogState::default(),
        );
        s.current_dir = Some(dir.clone());
        s.folder_db = Some(db);
        s.items = vec![make_meta(&p0, 0), make_meta(&p1, 1)];
        s.recompute_pipeline();
        let store = StateStore::new(s);

        // Edit a.jpg, flush, verify stored under relative key "a.jpg".
        store.apply_command(Command::SelectSingle(0));
        store.apply_command(Command::SetAdjustField {
            field: AdjustField::Exposure,
            raw: 1.5,
        });
        store.apply(|st| {
            st.flush_adjustments();
            ((), Applied::none())
        });
        let stored_rel = store.read(|st| {
            st.folder_db
                .as_ref()
                .unwrap()
                .get_adjustments("a.jpg")
                .unwrap()
                .unwrap()
        });
        assert!((stored_rel.exposure - 1.5).abs() < 1e-3);

        // Load b.jpg falls back to legacy absolute key.
        store.apply_command(Command::SelectSingle(1));
        assert!((store.read(|st| st.adjust.exposure) - (-0.5)).abs() < 1e-3);
        assert!((store.read(|st| st.adjust.crop.left) - 0.2).abs() < 1e-3);

        // Copy from a.jpg and paste onto b.jpg -> keeps b.jpg's crop, writes under rel key, records UndoOp::Adjust.
        store.apply_command(Command::SelectSingle(0));
        store.apply_command(Command::CopyAdjustments);
        store.apply_command(Command::SelectSingle(1));
        store.apply_command(Command::PasteAdjustments);
        assert!((store.read(|st| st.adjust.exposure) - 1.5).abs() < 1e-3);
        assert!((store.read(|st| st.adjust.crop.left) - 0.2).abs() < 1e-3);
        let b_rel = store.read(|st| {
            st.folder_db
                .as_ref()
                .unwrap()
                .get_adjustments("b.jpg")
                .unwrap()
                .unwrap()
        });
        assert!((b_rel.exposure - 1.5).abs() < 1e-3);

        // Undo restores state.adjust and meta.has_adjustments.
        store.apply_command(Command::Undo);
        assert!((store.read(|st| st.adjust.exposure) - (-0.5)).abs() < 1e-3);
        assert!(store.read(|st| st.items[1].has_adjustments));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_pick_and_confirm_persist_and_undo() {
        let dir = make_temp_dir("review-db-undo");
        let db = FolderDb::open_in_dir(&dir).unwrap();
        let gdb = GlobalDb::open(&dir).unwrap();
        let p0 = dir.join("bird.jpg");
        let bbox = BBox {
            x1: 0.2,
            y1: 0.2,
            x2: 0.5,
            y2: 0.6,
        };
        let rec = Recognition {
            status: RecognitionStatus::NeedsReview,
            taxon: Some(test_taxon("麻雀", "Passer montanus")),
            class_index: Some(1),
            confidence: Some(60.0),
            bbox: Some(bbox),
            candidates: vec![TaxonCandidate {
                class_index: 2,
                confidence: 58.0,
                taxon: Some(test_taxon("山雀", "Parus minor")),
            }],
            failure_stage: RecognitionFailureStage::None,
            recognized_at: "2025-01-01T00:00:00Z".into(),
            subjects: vec![SubjectRecognition {
                index: 0,
                bbox,
                taxon: Some(test_taxon("麻雀", "Passer montanus")),
                class_index: Some(1),
                confidence: Some(60.0),
                candidates: vec![TaxonCandidate {
                    class_index: 2,
                    confidence: 58.0,
                    taxon: Some(test_taxon("山雀", "Parus minor")),
                }],
                failure: RecognitionFailureStage::None,
                verified: false,
                source: SubjectSource::Auto,
                backend: None,
            }],
            ..Default::default()
        };
        db.upsert_recognition("bird.jpg", &rec).unwrap();

        let mut meta = make_meta(&p0, 0);
        meta.enrich_with_recognition(&rec);

        let mut s = State::with_config(
            photo_config::AppConfig::default(),
            Some(gdb),
            0,
            crate::state::PluginsDialogState::default(),
        );
        s.current_dir = Some(dir.clone());
        s.folder_db = Some(db);
        s.items = vec![meta];
        s.recompute_pipeline();
        let store = StateStore::new(s);

        store.apply_command(Command::SelectSingle(0));
        store.apply_command(Command::ReviewConfirmSubject);
        let confirmed = store.read(|st| {
            st.folder_db
                .as_ref()
                .unwrap()
                .get_recognition("bird.jpg")
                .unwrap()
                .unwrap()
        });
        assert!(confirmed.subjects[0].verified);

        store.apply_command(Command::Undo);
        let reverted = store.read(|st| {
            st.folder_db
                .as_ref()
                .unwrap()
                .get_recognition("bird.jpg")
                .unwrap()
                .unwrap()
        });
        assert!(!reverted.subjects[0].verified);

        store.apply_command(Command::ReviewPickCandidate(0));
        let picked = store.read(|st| {
            st.folder_db
                .as_ref()
                .unwrap()
                .get_recognition("bird.jpg")
                .unwrap()
                .unwrap()
        });
        assert_eq!(picked.taxon.as_ref().unwrap().cn_name, "山雀");
        assert_eq!(picked.subjects[0].source, SubjectSource::Picked);

        store.apply_command(Command::Undo);
        let after_undo = store.read(|st| {
            st.folder_db
                .as_ref()
                .unwrap()
                .get_recognition("bird.jpg")
                .unwrap()
                .unwrap()
        });
        assert_eq!(after_undo.taxon.as_ref().unwrap().cn_name, "麻雀");
        assert_eq!(after_undo.subjects[0].source, SubjectSource::Auto);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_directory_flushes_adjustments_and_updates_recent_dirs() {
        let dir1 = make_temp_dir("open-d1");
        let dir2 = make_temp_dir("open-d2");
        let db1 = FolderDb::open_in_dir(&dir1).unwrap();
        let p0 = dir1.join("x.jpg");

        let mut s = State::with_config(
            photo_config::AppConfig::default(),
            None,
            0,
            crate::state::PluginsDialogState::default(),
        );
        s.current_dir = Some(dir1.clone());
        s.folder_db = Some(db1);
        s.items = vec![make_meta(&p0, 0)];
        s.recompute_pipeline();
        let store = StateStore::new(s);

        store.apply_command(Command::SelectSingle(0));
        store.apply_command(Command::SetAdjustField {
            field: AdjustField::Exposure,
            raw: 0.9,
        });
        // Switch directory without manual flush -> must flush first.
        store.apply_command(Command::OpenDirectory(dir2.to_string_lossy().to_string()));
        let reloaded_db = FolderDb::open_in_dir(&dir1).unwrap();
        let saved = reloaded_db.get_adjustments("x.jpg").unwrap().unwrap();
        assert!((saved.exposure - 0.9).abs() < 1e-3);
        assert_eq!(
            store.read(|st| st.recent_dirs.first().cloned()),
            Some(dir2.clone())
        );
        assert_eq!(
            store.read(|st| st.app_config.last_directory.clone()),
            Some(dir2.to_string_lossy().to_string())
        );

        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn auto_advance_and_center_subject_units_and_filters() {
        let mut cfg = photo_config::AppConfig::default();
        cfg.auto_advance_after_mark = true;
        let mut s = State::with_config(cfg, None, 0, crate::state::PluginsDialogState::default());
        let mut m0 = make_meta(std::path::Path::new("/lib/0.jpg"), 0);
        m0.primary_format = "JPEG".into();
        m0.taxon_bbox = Some(BBox {
            x1: 0.1,
            y1: 0.1,
            x2: 0.3,
            y2: 0.3,
        });
        let mut m1 = make_meta(std::path::Path::new("/lib/1.NEF"), 1);
        m1.primary_format = "NEF".into();
        let m2 = make_meta(std::path::Path::new("/lib/2.jpg"), 2);
        s.items = vec![m0, m1, m2];
        s.recompute_pipeline();
        let store = StateStore::new(s);

        store.apply_command(Command::SelectSingle(0));
        // Without viewport size, CenterSubject must NOT write normalized small pan values.
        store.apply_command(Command::CenterSubject);
        assert_eq!(store.read(|st| st.preview_pan), (0.0, 0.0));
        assert!(store.read(|st| st.preview_zoom > 1.5));
        // Reset, then set viewport size -> pixel pan.
        store.apply_command(Command::CenterSubject);
        store.apply(|st| {
            st.preview_viewport_size = Some((1000.0, 750.0));
            ((), Applied::domain(RevisionDomain::Preview))
        });
        store.apply_command(Command::CenterSubject);
        let pan = store.read(|st| st.preview_pan);
        assert!(
            pan.0.abs() > 50.0 && pan.1.abs() > 50.0,
            "expected pixel pan, got {pan:?}"
        );

        // Auto-advance on rating / flag / color label.
        store.apply_command(Command::SelectSingle(0));
        let r = store.apply_command(Command::SetRating(4));
        assert!(r.domains.contains(RevisionDomain::Selection));
        assert_eq!(store.read(|st| st.primary_selected_index()), Some(1));
        store.apply_command(Command::SetFlag(Some(Flag::Pick)));
        assert_eq!(store.read(|st| st.primary_selected_index()), Some(2));
        store.apply_command(Command::SetColorLabel(ColorLabel::Red));
        assert_eq!(store.read(|st| st.primary_selected_index()), Some(2));

        // New filter commands.
        store.apply_command(Command::SetFormatFilter(Some(ImageFormat::Raw(
            "NEF".into(),
        ))));
        assert_eq!(store.read(|st| st.display_order.clone()), vec![1]);
        store.apply_command(Command::SetFormatFilter(None));
        store.apply_command(Command::SetFlagFilter {
            flag: None,
            unflagged: true,
        });
        assert_eq!(store.read(|st| st.display_order.clone()), vec![0, 2]);
        store.apply_command(Command::SetFlagFilter {
            flag: None,
            unflagged: false,
        });
        store.apply_command(Command::SetColorFilter(Some(ColorLabel::Red)));
        assert_eq!(store.read(|st| st.display_order.clone()), vec![2]);
        store.apply_command(Command::SetColorFilter(None));
        store.apply_command(Command::SetRecognitionFilter(
            RecognitionFilter::NotRecognized,
        ));
        assert_eq!(store.read(|st| st.display_order.len()), 3);
    }

    #[test]
    fn adjust_and_export_presets_persist_to_override_and_similarity_commands_work() {
        let dir = make_temp_dir("batch3-presets-sim");
        let cfg_path = dir.join("config.toml");

        let mut s = State::with_config(
            photo_config::AppConfig::default(),
            None,
            0,
            crate::state::PluginsDialogState::default(),
        );
        s.set_config_path_override(Some(cfg_path.clone()));
        s.items = vec![
            make_meta(&dir.join("a.jpg"), 0),
            make_meta(&dir.join("b.jpg"), 1),
        ];
        s.recompute_pipeline();
        s.similarity_target = Some(crate::state::SimilarityTarget {
            primary_path: dir.join("a.jpg").to_string_lossy().to_string(),
            rel_path: "a.jpg".into(),
            display_name: "a".into(),
            reference_vector: vec![1.0, 0.0],
            reference_full_frame: None,
            threshold: 0.55,
        });
        let store = StateStore::new(s);

        // Save, apply, delete adjust preset (persisted strictly to cfg_path override).
        store.apply(|st| {
            st.adjust.exposure = 1.2;
            st.adjust.contrast = 20;
            ((), Applied::domain(RevisionDomain::Preview))
        });
        let save_adj = store.apply_command(Command::SaveAdjustPreset {
            name: "逆光增强".into(),
        });
        assert!(save_adj.domains.contains(RevisionDomain::Config));
        assert!(cfg_path.is_file());

        store.apply(|st| {
            st.adjust = AdjustParams::default();
            st.adjust.crop.left = 0.25;
            ((), Applied::domain(RevisionDomain::Preview))
        });
        let apply_adj = store.apply_command(Command::ApplyAdjustPreset {
            name: "逆光增强".into(),
        });
        assert!(apply_adj.domains.contains(RevisionDomain::Preview));
        assert!((store.read(|st| st.adjust.exposure) - 1.2).abs() < 1e-3);
        assert_eq!(store.read(|st| st.adjust.contrast), 20);
        assert!((store.read(|st| st.adjust.crop.left) - 0.25).abs() < 1e-3);

        let del_adj = store.apply_command(Command::DeleteAdjustPreset {
            name: "逆光增强".into(),
        });
        assert!(del_adj.domains.contains(RevisionDomain::Config));
        assert!(store.read(|st| st.app_config.adjust_presets.is_empty()));

        let base_export_count = store.read(|st| st.app_config.export_presets.len());
        // Save and delete export preset (clamped quality/long_edge).
        let save_exp = store.apply_command(Command::SaveExportPreset {
            name: "图虫分享".into(),
            format: "jpeg".into(),
            quality: 120,
            long_edge: Some(0),
            template: "{species}_{name}".into(),
        });
        assert!(save_exp.domains.contains(RevisionDomain::Config));
        let exp_preset = store.read(|st| {
            st.app_config
                .export_presets
                .iter()
                .find(|p| p.name == "图虫分享")
                .cloned()
                .unwrap()
        });
        assert_eq!(exp_preset.name, "图虫分享");
        assert_eq!(exp_preset.quality, 100);
        assert_eq!(exp_preset.long_edge, None);
        assert_eq!(exp_preset.template, "{species}_{name}");

        let reloaded = photo_config::load_config(&cfg_path).unwrap();
        assert_eq!(reloaded.export_presets.len(), base_export_count + 1);
        assert!(reloaded.export_presets.iter().any(|p| p.name == "图虫分享"));

        store.apply_command(Command::DeleteExportPreset {
            name: "图虫分享".into(),
        });
        assert_eq!(
            store.read(|st| st.app_config.export_presets.len()),
            base_export_count
        );

        // Similarity threshold & exit commands.
        let sim_adj = store.apply_command(Command::SetSimilarityThreshold(0.8));
        assert!(sim_adj.domains.contains(RevisionDomain::Pipeline));
        assert!(
            (store.read(|st| st.similarity_target.as_ref().unwrap().threshold) - 0.8).abs() < 1e-5
        );
        let sim_exit = store.apply_command(Command::ExitSimilaritySearch);
        assert!(sim_exit.domains.contains(RevisionDomain::Pipeline));
        assert!(store.read(|st| st.similarity_target.is_none()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
