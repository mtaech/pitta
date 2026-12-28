//! 群鸟多主体校核台引擎桥（§6.3、§6.4、§6.5）。
//!
//! 单拆模块避免与 `engine_ops.rs` 耦合，封装全部校核写盘、撤销联动、名录搜索与后台裁片加载：
//! - `pick_subject_candidate`：点选 Top-5 / 按 1–5 键改判 → `Picked` + `verified = true`
//! - `set_subject_manual_taxon`：名录搜索手定物种 → `Manual` + `verified = true`
//! - `confirm_subject`：置 `verified = true` 并自动跳下一只待复核主体
//! - `delete_subject`：删除误检主体（压入 `UndoOp::Recognition`，`Ctrl+Z` 可撤销）
//! - `refresh_recognition_after_undo`：`Undo` 执行 `UndoOp::Recognition` 后即时刷新 `CaptureMeta` 与 `global_db`
//! - `schedule_catalog_search` / `run_catalog_search_now` / `search_catalog_sync`：名录模糊搜索（防空 + 去抖）
//! - `request_subject_crop` / `request_cluster_crops`：复用 2560 母版后台加载主裁片与聚合裁片墙

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use gpui_kit::{Context, WeakEntity, Window};
use photo_domain::{Recognition, TaxonMatch};
use photo_engine::global_db::SpeciesRow;
use photo_engine::undo::{UndoOp, UndoOutcome};
use photo_recognize::{CatalogDb, SpeciesSearchIndex};

use crate::image::{CLUSTER_CROP_MAX_EDGE, SUBJECT_CROP_MAX_EDGE, source_file_of};
use crate::model::adjust::rel_path_of;
use crate::model::subject_review::{aggregate_subjects_by_species, next_review_subject};

use super::app_state::{AppState, data_root};

/// 进程内共享的物种检索索引缓存（合并 `bird_catalog.db` + `zh_names.json` + 可选 `taxonomy.json`，
/// 首次按需加载，后续按键检索均为微秒级纯内存查询）。
static SPECIES_INDEX_CACHE: OnceLock<
    parking_lot::Mutex<Option<(PathBuf, Arc<SpeciesSearchIndex>)>>,
> = OnceLock::new();

fn cached_species_search_index() -> Option<Arc<SpeciesSearchIndex>> {
    let data_dir = data_root()?.join("data");
    let mutex = SPECIES_INDEX_CACHE.get_or_init(|| parking_lot::Mutex::new(None));
    let mut guard = mutex.lock();
    if let Some((cached_dir, idx)) = guard.as_ref()
        && cached_dir == &data_dir
    {
        return Some(idx.clone());
    }
    let idx = Arc::new(SpeciesSearchIndex::load_from_data_dir(&data_dir));
    if idx.is_empty() {
        return None;
    }
    *guard = Some((data_dir, idx.clone()));
    Some(idx)
}

/// 读取当前主选中照片的 `(item_idx, rel_path, Option<Recognition>)`（支持尚未识别过的照片）。
fn load_current_photo_recognition_opt(
    state: &AppState,
) -> Result<(usize, String, Option<Recognition>), String> {
    let item_idx = state
        .primary_selected_index()
        .ok_or_else(|| "未选中照片".to_string())?;
    let meta = state
        .items
        .get(item_idx)
        .ok_or_else(|| "选中照片不存在".to_string())?;
    let dir = state
        .current_dir
        .as_ref()
        .ok_or_else(|| "未打开目录".to_string())?;
    let rel_path = rel_path_of(dir, Path::new(&meta.primary_path))
        .ok_or_else(|| "无法计算照片相对路径".to_string())?;
    let db = state
        .folder_db
        .as_ref()
        .ok_or_else(|| "文件夹数据库未就绪".to_string())?;
    let rec = db
        .get_recognition(&rel_path)
        .map_err(|e| format!("读取识别记录失败: {e}"))?;
    Ok((item_idx, rel_path, rec))
}

/// 读取当前主选中照片的 `(item_idx, rel_path, 完整 Recognition)`。
fn load_current_recognition(state: &AppState) -> Result<(usize, String, Recognition), String> {
    let (item_idx, rel_path, rec) = load_current_photo_recognition_opt(state)?;
    let rec = rec.ok_or_else(|| "当前照片尚无识别记录".to_string())?;
    Ok((item_idx, rel_path, rec))
}

/// 统一落盘与同步：`folder_db` → `global_db` → 内存 `CaptureMeta` → `OpJournal` → 派生管线 → 统计图谱。
fn commit_recognition_edit(
    state: &mut AppState,
    item_idx: usize,
    rel_path: &str,
    before: Option<Recognition>,
    after: Recognition,
) -> Result<(), String> {
    let db = state
        .folder_db
        .as_ref()
        .ok_or_else(|| "文件夹数据库未就绪".to_string())?;
    db.upsert_recognition(rel_path, &after)
        .map_err(|e| format!("写入识别记录失败: {e}"))?;

    // 同步全局物种索引（统计页 / eBird 自动跟随；始终按直接父目录归属，避免递归重复计数）
    if let (Some(global_db), Some(dir)) = (state.global_db.as_ref(), state.current_dir.as_ref()) {
        let (folder_str, file_rel) = photo_engine::global_db::canonical_photo_key(dir, rel_path);
        let date_taken = state
            .items
            .get(item_idx)
            .and_then(|m| m.date_taken.as_deref());
        let rows = SpeciesRow::from_recognition(&folder_str, &file_rel, &after, date_taken);
        if let Err(e) = global_db.replace_photo_rows(&folder_str, &file_rel, &rows) {
            tracing::warn!("[校核] 更新全局物种索引失败: {e}");
        }
    }

    if let Some(meta) = state.items.get_mut(item_idx) {
        meta.enrich_with_recognition(&after);
    }
    state.bump_library_content_revision();

    state.op_journal.record(vec![UndoOp::Recognition {
        rel_path: rel_path.to_string(),
        before,
        after: Some(after),
    }]);

    let next_candidate_pos = state.display_order.iter().position(|&idx| idx == item_idx);

    // 刷新个人新种/国家保护高亮与筛选排序管线；若当前图因刚确认完而离开待复核队列，自动衔接队列中下一张，避免落入空画布
    state.refresh_capture_highlights();
    state.recompute_pipeline();
    if state.selected_indices.is_empty() && !state.display_order.is_empty() {
        let fallback_pos = next_candidate_pos
            .map(|p| p.min(state.display_order.len() - 1))
            .unwrap_or(0);
        let next_item = state.display_order[fallback_pos];
        state.select_single(next_item);
    }
    // 若鸟种名录/统计页正选中某物种，同步刷新其计数与照片列表
    Ok(())
}

/// 改判为 Top-5 候选中第 `candidate_idx` 项（0 基，对应键位 `1`..`5`）。
/// 写入 `Picked` + `verified = true`，同步落库、全局索引、内存与撤销日志。
pub fn pick_subject_candidate(
    state: &mut AppState,
    subject_index: u32,
    candidate_idx: usize,
    cx: &mut Context<AppState>,
) -> bool {
    let (item_idx, rel_path, mut rec) = match load_current_recognition(state) {
        Ok(v) => v,
        Err(msg) => {
            state.set_status_message(msg);
            cx.notify();
            return false;
        }
    };
    let before = rec.clone();
    if !rec.pick_subject_candidate(subject_index, candidate_idx) {
        state.set_status_message("该候选不可用或主体不存在");
        cx.notify();
        return false;
    }
    let picked_name = rec
        .subjects
        .iter()
        .find(|s| s.index == subject_index)
        .and_then(|s| s.taxon.as_ref())
        .map(|t| t.display_name())
        .unwrap_or_default();

    if let Err(msg) = commit_recognition_edit(state, item_idx, &rel_path, Some(before), rec) {
        state.set_status_message(msg);
        cx.notify();
        return false;
    }

    state.subject_delete_confirm = None;
    state.refresh_highlights_and_notify_discoveries(&[item_idx], cx);
    state.set_status_message(format!(
        "主体 #{} 已改判为 {}",
        subject_index + 1,
        picked_name
    ));
    cx.notify();
    true
}

/// 名录搜索手定物种：写入 `Manual` + `verified = true`，同步落库、全局索引、内存与撤销日志。
pub fn set_subject_manual_taxon(
    state: &mut AppState,
    subject_index: u32,
    taxon: TaxonMatch,
    cx: &mut Context<AppState>,
) -> bool {
    let (item_idx, rel_path, mut rec) = match load_current_recognition(state) {
        Ok(v) => v,
        Err(msg) => {
            state.set_status_message(msg);
            cx.notify();
            return false;
        }
    };
    let before = rec.clone();
    let display = taxon.display_name();
    if !rec.set_subject_manual_taxon(subject_index, taxon) {
        state.set_status_message("指定物种失败：主体不存在");
        cx.notify();
        return false;
    }

    if let Err(msg) = commit_recognition_edit(state, item_idx, &rel_path, Some(before), rec) {
        state.set_status_message(msg);
        cx.notify();
        return false;
    }

    state.subject_delete_confirm = None;
    state.refresh_highlights_and_notify_discoveries(&[item_idx], cx);
    state.set_status_message(format!("主体 #{} 已指定为 {}", subject_index + 1, display));
    cx.notify();
    true
}

/// 确认当前主体（置 `verified = true`），落库并自动跳至本张下一只待复核主体。
pub fn confirm_subject(
    state: &mut AppState,
    subject_index: u32,
    cx: &mut Context<AppState>,
) -> bool {
    let (item_idx, rel_path, mut rec) = match load_current_recognition(state) {
        Ok(v) => v,
        Err(msg) => {
            state.set_status_message(msg);
            cx.notify();
            return false;
        }
    };
    let before = rec.clone();
    if !rec.set_subject_verified(subject_index, true) {
        state.set_status_message("确认失败：主体不存在");
        cx.notify();
        return false;
    }

    if let Err(msg) = commit_recognition_edit(state, item_idx, &rel_path, Some(before), rec) {
        state.set_status_message(msg);
        cx.notify();
        return false;
    }

    state.subject_delete_confirm = None;
    let threshold = state.app_config.recognition_review_threshold;
    let gap_threshold = state.app_config.recognition_review_gap_threshold;
    let next_idx = state.primary_selected_meta().and_then(|meta| {
        next_review_subject(
            &meta.subjects,
            Some(subject_index),
            threshold,
            gap_threshold,
        )
    });

    if let Some(next_idx) = next_idx {
        state.select_subject(next_idx, cx);
        state.set_status_message(format!(
            "已确认主体 #{}，跳转主体 #{}",
            subject_index + 1,
            next_idx + 1
        ));
    } else {
        state.set_status_message(format!("已确认主体 #{}", subject_index + 1));
    }
    cx.notify();
    true
}

/// 删除误检主体：重排剩余主体序号、落库、压入 `UndoOp::Recognition`（`Ctrl+Z` 可恢复）。
pub fn delete_subject(
    state: &mut AppState,
    subject_index: u32,
    cx: &mut Context<AppState>,
) -> bool {
    let (item_idx, rel_path, mut rec) = match load_current_recognition(state) {
        Ok(v) => v,
        Err(msg) => {
            state.set_status_message(msg);
            cx.notify();
            return false;
        }
    };
    let before = rec.clone();
    if !rec.remove_subject(subject_index) {
        state.set_status_message("删除失败：主体不存在");
        cx.notify();
        return false;
    }

    if let Err(msg) = commit_recognition_edit(state, item_idx, &rel_path, Some(before), rec) {
        state.set_status_message(msg);
        cx.notify();
        return false;
    }

    // 主体序号重排后旧裁片与聚合缓存作废
    state.subject_delete_confirm = None;
    state.subject_crop_image = None;
    state.subject_crop_request = None;
    state.subject_cluster_crops.clear();
    state.subject_cluster_crop_request = None;

    let next_selected = state.primary_selected_meta().and_then(|meta| {
        meta.subjects
            .iter()
            .find(|s| s.index == subject_index)
            .or_else(|| meta.subjects.last())
            .map(|s| s.index)
    });
    state.selected_subject_index = next_selected;
    if next_selected.is_none() {
        state.subject_cluster_species = None;
    } else {
        request_subject_crop(state, cx);
    }

    state.set_status_message("已删除主体（Ctrl+Z 可撤销）");
    cx.notify();
    true
}

/// `Undo` 执行 `UndoOp::Recognition` 后即时刷新内存 `CaptureMeta` 与 `global_db`。
/// 返回处理的识别撤销条数（调用方据此判断无需整目录重扫）。
pub fn refresh_recognition_after_undo(
    state: &mut AppState,
    outcomes: &[UndoOutcome],
    cx: &mut Context<AppState>,
) -> usize {
    let Some(dir) = state.current_dir.clone() else {
        return 0;
    };
    let mut refreshed = 0usize;
    let mut last_undone_item: Option<usize> = None;

    for outcome in outcomes {
        if outcome.result.is_err() {
            continue;
        }
        let UndoOp::Recognition {
            rel_path, before, ..
        } = &outcome.op
        else {
            continue;
        };

        let norm_target = rel_path.replace('\\', "/");
        let item_idx = state.items.iter().position(|m| {
            rel_path_of(&dir, Path::new(&m.primary_path))
                .is_some_and(|rp| rp.replace('\\', "/") == norm_target)
        });

        let date_taken = item_idx
            .and_then(|i| state.items.get(i))
            .and_then(|m| m.date_taken.clone());

        match before {
            Some(rec) => {
                if let Some(idx) = item_idx
                    && let Some(meta) = state.items.get_mut(idx)
                {
                    meta.enrich_with_recognition(rec);
                }
                if let Some(global_db) = state.global_db.as_ref() {
                    let (canon_folder, file_rel) =
                        photo_engine::global_db::canonical_photo_key(&dir, &norm_target);
                    let rows = SpeciesRow::from_recognition(
                        &canon_folder,
                        &file_rel,
                        rec,
                        date_taken.as_deref(),
                    );
                    if let Err(e) = global_db.replace_photo_rows(&canon_folder, &file_rel, &rows) {
                        tracing::warn!("[校核撤销] 更新全局物种索引失败: {e}");
                    }
                }
            }
            None => {
                if let Some(idx) = item_idx
                    && let Some(meta) = state.items.get_mut(idx)
                {
                    meta.taxon_name = None;
                    meta.taxon_confidence = None;
                    meta.taxon_gap = None;
                    meta.recognition_status = None;
                    meta.taxon_bbox = None;
                    meta.subjects.clear();
                    meta.failure_stage = None;
                    meta.candidates.clear();
                    meta.human_verified = false;
                }
                if let Some(global_db) = state.global_db.as_ref() {
                    let (canon_folder, file_rel) =
                        photo_engine::global_db::canonical_photo_key(&dir, &norm_target);
                    if let Err(e) = global_db.replace_photo_rows(&canon_folder, &file_rel, &[]) {
                        tracing::warn!("[校核撤销] 清空全局物种索引失败: {e}");
                    }
                }
            }
        }
        if let Some(idx) = item_idx {
            last_undone_item = Some(idx);
        }
        refreshed += 1;
    }

    if refreshed > 0 {
        state.bump_library_content_revision();
        state.subject_delete_confirm = None;
        state.subject_crop_image = None;
        state.subject_crop_request = None;
        state.subject_cluster_crops.clear();
        state.subject_cluster_crop_request = None;
        state.refresh_capture_highlights();
        state.recompute_pipeline();

        if state.primary_selected_index().is_none()
            && let Some(idx) = last_undone_item
            && state.display_order.contains(&idx)
        {
            state.select_single(idx);
        }

        // 若恢复后当前选中的主体号已越界或为 None，回落到有效主体并刷新裁片
        let valid_selected = state.primary_selected_meta().and_then(|meta| {
            state
                .selected_subject_index
                .filter(|&idx| meta.subjects.iter().any(|s| s.index == idx))
                .or_else(|| meta.subjects.first().map(|s| s.index))
        });
        state.selected_subject_index = valid_selected;
        if valid_selected.is_some() {
            request_subject_crop(state, cx);
        }
    }

    refreshed
}

/// 快速手动物种修正核心落盘逻辑（纯状态路径，供对话框与单测复用）：
/// - 支持已有识别记录（单主体 / 群鸟多主体中精确定位 `subject_index`）及从未识别过的照片；
/// - 置 `human_verified = true` + `status = Confirmed`，同步更新 `folder_db`、`global_db`、
///   `CaptureMeta` 与 `OpJournal`（支持 `Ctrl+Z` 撤销）。
pub fn apply_manual_species_correction_state(
    state: &mut AppState,
    subject_index: Option<u32>,
    taxon: TaxonMatch,
) -> Result<(String, Option<u32>), String> {
    let (item_idx, rel_path, existing) = load_current_photo_recognition_opt(state)?;
    let display = taxon.display_name();
    let before = existing.clone();

    let (mut after, corrected_subj) = match existing {
        Some(mut rec) => {
            let had_target = subject_index
                .filter(|&idx| rec.subjects.iter().any(|s| s.index == idx))
                .or_else(|| rec.subjects.first().map(|s| s.index));
            rec.apply_manual_species(subject_index, taxon);
            (rec, had_target)
        }
        None => (Recognition::manual(taxon, None), None),
    };

    // 保留独立的画质评估与飞版字段（photo_quality 表或内存中已有数据），避免首次人工修正覆盖为 None
    if let Some(meta) = state.items.get(item_idx) {
        if after.subject_sharpness.is_none() {
            after.subject_sharpness = meta.subject_sharpness;
        }
        if after.head_sharpness.is_none() {
            after.head_sharpness = meta.head_sharpness;
        }
        if after.aesthetic_score.is_none() {
            after.aesthetic_score = meta.aesthetic_score;
        }
        if after.quality_score.is_none() {
            after.quality_score = meta.quality_score;
        }
        if after.is_in_flight.is_none() {
            after.is_in_flight = meta.is_in_flight;
        }
    }

    commit_recognition_edit(state, item_idx, &rel_path, before, after)?;
    state.subject_delete_confirm = None;
    Ok((display, corrected_subj))
}

/// 从快速物种修正弹窗保存人工物种修正。
pub fn apply_manual_species_correction(
    state: &mut AppState,
    subject_index: Option<u32>,
    taxon: TaxonMatch,
    _window: Option<&mut Window>,
    cx: &mut Context<AppState>,
) -> bool {
    let target_idx = state.primary_selected_index();
    match apply_manual_species_correction_state(state, subject_index, taxon) {
        Ok((display, corrected_subj)) => {
            if let Some(idx) = target_idx {
                state.refresh_highlights_and_notify_discoveries(&[idx], cx);
            }
            let msg = if let Some(idx) = corrected_subj {
                format!(
                    "主体 #{} 已修正为 {display}（人工核实，Ctrl+Z 可撤销）",
                    idx + 1
                )
            } else {
                format!("物种已修正为 {display}（人工核实，Ctrl+Z 可撤销）")
            };
            state.set_status_message(msg);
            cx.notify();
            true
        }
        Err(msg) => {
            state.set_status_message(msg);
            cx.notify();
            false
        }
    }
}

/// 同步执行物种名录与全物种词表模糊查询（支持中文名、拉丁学名、拼音首字母，如 `bld`、`blfc`）。
pub fn search_catalog_sync(query: &str, limit: usize) -> Vec<TaxonMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Vec::new();
    }
    if let Some(index) = cached_species_search_index() {
        return index.search(trimmed, limit);
    }
    let Some(db_path) = data_root().map(|r| r.join("data").join("bird_catalog.db")) else {
        tracing::warn!("[名录搜索] 未找到数据目录，跳过查询");
        return Vec::new();
    };
    match CatalogDb::open(&db_path) {
        Ok(db) => db.search(trimmed, limit),
        Err(e) => {
            tracing::warn!("[名录搜索] 打开名录库失败 {}: {e}", db_path.display());
            Vec::new()
        }
    }
}

/// 后台加载当前选中主体的放大裁片（复用 2560 母版，带去重）。
pub fn request_subject_crop(state: &mut AppState, cx: &mut Context<AppState>) {
    let Some(meta) = state.primary_selected_meta() else {
        return;
    };
    let Some(subject_index) = state.selected_subject_index else {
        return;
    };
    let Some(subj) = meta.subjects.iter().find(|s| s.index == subject_index) else {
        return;
    };
    let path = meta.primary_path.clone();
    let key = (path.clone(), subject_index);

    if state
        .subject_crop_image
        .as_ref()
        .is_some_and(|(p, idx, _)| p == &path && *idx == subject_index)
    {
        return;
    }
    if state.subject_crop_request.as_ref() == Some(&key) {
        return;
    }
    let Some(source) = source_file_of(meta) else {
        return;
    };
    if source.format.is_other() {
        return;
    }
    let bbox = subj.bbox;
    let manager = state.image_manager.clone();
    state.subject_crop_request = Some(key);

    let entity = cx.entity();
    cx.spawn(
        async move |_weak: WeakEntity<AppState>, async_cx: &mut gpui_kit::AsyncApp| {
            let loaded = async_cx
                .background_executor()
                .spawn(
                    async move { manager.load_subject_crop(&source, bbox, SUBJECT_CROP_MAX_EDGE) },
                )
                .await;
            let _ = async_cx.update(|cx| {
                entity.update(cx, |state, cx| {
                    let still_same = state
                        .primary_selected_meta()
                        .is_some_and(|m| m.primary_path == path)
                        && state.selected_subject_index == Some(subject_index);
                    if !still_same {
                        return;
                    }
                    match loaded {
                        Ok(crop) => {
                            state.subject_crop_image = Some((path, subject_index, crop));
                        }
                        Err(e) => {
                            tracing::debug!("[校核裁片] 加载失败 {path} #{subject_index}: {e}");
                        }
                    }
                    cx.notify();
                });
            });
        },
    )
    .detach();
}

/// 后台批量加载单张同种聚合核对墙的缩略裁片（复用同一解码母版，零重解原图）。
pub fn request_cluster_crops(state: &mut AppState, species: &str, cx: &mut Context<AppState>) {
    let Some(meta) = state.primary_selected_meta() else {
        return;
    };
    let path = meta.primary_path.clone();
    let req_key = (path.clone(), species.to_string());
    if state.subject_cluster_crop_request.as_ref() == Some(&req_key) {
        return;
    }
    let clusters = aggregate_subjects_by_species(&meta.subjects);
    let Some(cluster) = clusters.into_iter().find(|c| c.display_name == species) else {
        return;
    };
    let targets: Vec<(u32, photo_domain::BBox)> = cluster
        .subject_indices
        .into_iter()
        .filter(|idx| !state.subject_cluster_crops.contains_key(idx))
        .filter_map(|idx| {
            meta.subjects
                .iter()
                .find(|s| s.index == idx)
                .map(|s| (idx, s.bbox))
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    let Some(source) = source_file_of(meta) else {
        return;
    };
    if source.format.is_other() {
        return;
    }
    let manager = state.image_manager.clone();
    let species_owned = species.to_string();
    state.subject_cluster_crop_request = Some(req_key);

    let entity = cx.entity();
    cx.spawn(
        async move |_weak: WeakEntity<AppState>, async_cx: &mut gpui_kit::AsyncApp| {
            let crops = async_cx
                .background_executor()
                .spawn(async move {
                    let mut out = Vec::with_capacity(targets.len());
                    for (idx, bbox) in targets {
                        if let Ok(crop) =
                            manager.load_subject_crop(&source, bbox, CLUSTER_CROP_MAX_EDGE)
                        {
                            out.push((idx, crop));
                        }
                    }
                    out
                })
                .await;
            let _ = async_cx.update(|cx| {
                entity.update(cx, |state, cx| {
                    let still_same = state
                        .primary_selected_meta()
                        .is_some_and(|m| m.primary_path == path)
                        && state.subject_cluster_species.as_deref() == Some(species_owned.as_str());
                    if !still_same {
                        return;
                    }
                    for (idx, crop) in crops {
                        state.subject_cluster_crops.insert(idx, crop);
                    }
                    cx.notify();
                });
            });
        },
    )
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{
        BBox, Capture, CaptureMeta, CnLevel, ImageFormat, RecognitionFailureStage,
        RecognitionStatus, SourceFile, SubjectRecognition, SubjectSource,
    };
    use photo_engine::folder_db::FolderDb;
    use photo_engine::global_db::GlobalDb;

    fn make_state_with_photo(tag: &str, filename: &str) -> (PathBuf, AppState) {
        let base =
            std::env::temp_dir().join(format!("ftpt-review-ops-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let photo_dir = base.join("photos");
        std::fs::create_dir_all(&photo_dir).unwrap();
        let photo_path = photo_dir.join(filename);
        std::fs::write(&photo_path, b"dummy").unwrap();

        let db = FolderDb::open_in_dir(&photo_dir).unwrap();
        let gdb = GlobalDb::open(&base.join("data")).unwrap();

        let capture = Capture {
            base_name: filename.trim_end_matches(".jpg").to_string(),
            source_files: vec![SourceFile {
                path: photo_path,
                format: ImageFormat::Jpeg,
                file_size: Some(5),
            }],
            primary_index: 0,
        };
        let mut meta = CaptureMeta::from_capture(&capture, 0);
        meta.date_taken = Some("2026:05:12 07:30:00".to_string());

        let mut state = AppState::new();
        state.current_dir = Some(photo_dir);
        state.folder_db = Some(db);
        state.global_db = Some(gdb);
        state.items = vec![meta];
        state.recompute_pipeline();
        state.select_single(0);
        (base, state)
    }

    #[test]
    fn test_manual_species_correction_on_unrecognized_and_custom_organism() {
        let (base, mut state) = make_state_with_photo("custom_unrec", "flower.jpg");
        // 模拟此前已跑过独立画质评估（无识别记录，仅有 standalone photo_quality）
        state.items[0].subject_sharpness = Some(81.5);
        state.items[0].head_sharpness = Some(88.0);
        state.items[0].aesthetic_score = Some(74.0);
        state.items[0].quality_score = Some(82.0);
        state.items[0].is_in_flight = Some(true);

        // 1. 从未识别过的非鸟生物（花卉）可直接自由输入保存并标记 human_verified = true，且保留画质/飞版字段
        let custom = TaxonMatch::custom("紫花地丁", Some("Viola philippica")).unwrap();
        let (display, subj) = apply_manual_species_correction_state(&mut state, None, custom)
            .expect("应成功保存自定义物种");
        assert_eq!(display, "紫花地丁");
        assert_eq!(subj, None);

        assert!(state.items[0].human_verified);
        assert_eq!(state.items[0].taxon_name.as_deref(), Some("紫花地丁"));
        assert_eq!(
            state.items[0].recognition_status,
            Some(RecognitionStatus::Confirmed)
        );
        assert_eq!(state.items[0].quality_score, Some(82.0));
        assert_eq!(state.items[0].subject_sharpness, Some(81.5));
        assert_eq!(state.items[0].is_in_flight, Some(true));

        let saved = state
            .folder_db
            .as_ref()
            .unwrap()
            .get_recognition("flower.jpg")
            .unwrap()
            .expect("folder_db 应写入记录");
        assert!(saved.is_human_verified());
        assert_eq!(saved.quality_score, Some(82.0));
        assert_eq!(saved.is_in_flight, Some(true));
        assert_eq!(
            saved.taxon.as_ref().map(|t| t.latin_name.as_str()),
            Some("Viola philippica")
        );

        let stats = state.global_db.as_ref().unwrap().species_stats().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].species_name, "紫花地丁");
        assert_eq!(stats[0].photo_count, 1);

        // 2. Ctrl+Z 撤销恢复为无记录状态
        let outcomes = state.undo_last_op();
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_ok());
        assert!(
            state
                .folder_db
                .as_ref()
                .unwrap()
                .get_recognition("flower.jpg")
                .unwrap()
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_manual_species_correction_targets_specific_subject_in_flock() {
        let (base, mut state) = make_state_with_photo("flock_correct", "flock.jpg");

        let make_subj = |index: u32, cn: &str, latin: &str| SubjectRecognition {
            index,
            bbox: BBox::new(0.1 * (index as f32 + 1.0), 0.1, 0.4, 0.5),
            taxon: Some(TaxonMatch {
                taxon_id: Some(index as i64 + 1),
                cn_name: cn.to_string(),
                latin_name: latin.to_string(),
                cn_level: CnLevel::Species,
                ranks: vec![],
            }),
            class_index: Some(index),
            confidence: Some(80.0),
            candidates: vec![],
            failure: RecognitionFailureStage::None,
            source: SubjectSource::Auto,
            verified: false,
            backend: None,
        };

        let initial = Recognition {
            status: RecognitionStatus::NeedsReview,
            taxon: Some(TaxonMatch {
                taxon_id: Some(1),
                cn_name: "白鹭".to_string(),
                latin_name: "Egretta garzetta".to_string(),
                cn_level: CnLevel::Species,
                ranks: vec![],
            }),
            subjects: vec![
                make_subj(0, "白鹭", "Egretta garzetta"),
                make_subj(1, "麻雀", "Passer montanus"),
            ],
            ..Default::default()
        };
        state
            .folder_db
            .as_ref()
            .unwrap()
            .upsert_recognition("flock.jpg", &initial)
            .unwrap();
        state.items[0].enrich_with_recognition(&initial);
        assert!(!state.items[0].human_verified);

        // 精确修正主体 #2（index = 1）为「白领翡翠」，不破坏主体 #1「白鹭」
        let corrected_taxon = TaxonMatch {
            taxon_id: Some(99),
            cn_name: "白领翡翠".to_string(),
            latin_name: "Todiramphus chloris".to_string(),
            cn_level: CnLevel::Species,
            ranks: vec![],
        };
        let (display, subj_idx) =
            apply_manual_species_correction_state(&mut state, Some(1), corrected_taxon)
                .expect("修正主体 #2 应成功");
        assert_eq!(display, "白领翡翠");
        assert_eq!(subj_idx, Some(1));
        assert!(state.items[0].human_verified);

        let saved = state
            .folder_db
            .as_ref()
            .unwrap()
            .get_recognition("flock.jpg")
            .unwrap()
            .unwrap();
        assert!(saved.is_human_verified());
        assert_eq!(saved.subjects[0].taxon.as_ref().unwrap().cn_name, "白鹭");
        assert_eq!(saved.subjects[0].source, SubjectSource::Auto);
        assert_eq!(
            saved.subjects[1].taxon.as_ref().unwrap().cn_name,
            "白领翡翠"
        );
        assert_eq!(saved.subjects[1].source, SubjectSource::Manual);
        assert!(saved.subjects[1].verified);

        // global_db 物种统计准确更新为「白鹭」+「白领翡翠」，旧误认「麻雀」已彻底清除
        let names: Vec<String> = state
            .global_db
            .as_ref()
            .unwrap()
            .species_stats()
            .unwrap()
            .into_iter()
            .map(|s| s.species_name)
            .collect();
        assert!(names.contains(&"白鹭".to_string()));
        assert!(names.contains(&"白领翡翠".to_string()));
        assert!(!names.contains(&"麻雀".to_string()));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_manual_species_tagging_persists_for_video_and_audio_captures() {
        let base = std::env::temp_dir().join(format!(
            "pitta_media_species_tag_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&base).unwrap();
        let wav_path = base.join("dawn_pitta.wav");
        let mp4_path = base.join("flight_clip.mp4");
        std::fs::write(&wav_path, b"RIFF0000WAVE").unwrap();
        std::fs::write(&mp4_path, b"dummy mp4").unwrap();

        let db = photo_engine::folder_db::FolderDb::open_in_dir(&base).unwrap();
        let wav_meta = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "dawn_pitta".into(),
                source_files: vec![photo_domain::SourceFile {
                    path: wav_path.clone(),
                    format: photo_domain::ImageFormat::Other,
                    file_size: Some(12),
                }],
                primary_index: 0,
            },
            0,
        );
        let mp4_meta = photo_domain::CaptureMeta::from_capture(
            &photo_domain::Capture {
                base_name: "flight_clip".into(),
                source_files: vec![photo_domain::SourceFile {
                    path: mp4_path.clone(),
                    format: photo_domain::ImageFormat::Other,
                    file_size: Some(9),
                }],
                primary_index: 0,
            },
            1,
        );

        let mut state = AppState::new();
        state.current_dir = Some(base.clone());
        state.folder_db = Some(db.clone());
        state.items = vec![wav_meta, mp4_meta];
        state.recompute_pipeline();
        state.select_single(0);

        let pitta = TaxonMatch {
            taxon_id: Some(77),
            cn_name: "仙八色鸫".to_string(),
            latin_name: "Pitta nympha".to_string(),
            cn_level: CnLevel::Species,
            ranks: vec![],
        };
        let (display, _) = apply_manual_species_correction_state(&mut state, None, pitta).unwrap();
        assert_eq!(display, "仙八色鸫");
        assert_eq!(state.items[0].taxon_name.as_deref(), Some("仙八色鸫"));
        assert!(state.items[0].human_verified);

        let stored = db.get_recognition("dawn_pitta.wav").unwrap().unwrap();
        assert_eq!(stored.taxon.unwrap().cn_name, "仙八色鸫");
        assert!(stored.human_verified);

        // 对视频也可独立手动物种标注
        state.select_single(1);
        let kingfisher = TaxonMatch::custom("普通翠鸟", Some("Alcedo atthis")).unwrap();
        apply_manual_species_correction_state(&mut state, None, kingfisher).unwrap();
        assert_eq!(state.items[1].taxon_name.as_deref(), Some("普通翠鸟"));
        let stored_v = db.get_recognition("flight_clip.mp4").unwrap().unwrap();
        assert_eq!(stored_v.taxon.unwrap().cn_name, "普通翠鸟");

        let _ = std::fs::remove_dir_all(&base);
    }
}
