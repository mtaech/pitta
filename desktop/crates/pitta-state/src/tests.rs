//! StateStore 的 S2 单元测试：apply 递增域修订号、订阅收到事件、commit_from_task 世代校验。
//! 另含从 photo-ui app_state.rs 迁入的纯方法测试。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use photo_config::AppConfig;
use photo_domain::{SortBy, SortDirection};

use crate::dispatch::{Applied, ChangeOrigin, Command, StateEvent};
use crate::revision::{DomainSet, RevisionDomain};
use crate::state::{ActiveDialog, PluginsDialogState, State, ViewMode};
use crate::store::StateStore;

fn test_state() -> State {
    State::with_config(AppConfig::default(), None, 0, PluginsDialogState::default())
}

fn recording_store() -> (Arc<StateStore>, Arc<parking_lot::Mutex<Vec<StateEvent>>>) {
    let store = StateStore::new(test_state());
    let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let _sub = store.subscribe(Arc::new(move |ev: &StateEvent| {
        sink_events.lock().push(ev.clone());
    }));
    std::mem::forget(_sub);
    (store, events)
}

#[test]
fn test_apply_bumps_domain_revision() {
    let store = StateStore::new(test_state());
    assert_eq!(store.revision(RevisionDomain::Selection), 0);
    store.apply(|s| {
        s.select_single(0);
        ((), Applied::domain(RevisionDomain::Selection))
    });
    assert_eq!(store.revision(RevisionDomain::Selection), 1);
    assert_eq!(store.revision(RevisionDomain::View), 0);
    store.apply(|s| {
        s.view_mode = ViewMode::Preview;
        ((), Applied::domain(RevisionDomain::View))
    });
    assert_eq!(store.revision(RevisionDomain::View), 1);
    assert_eq!(store.revision(RevisionDomain::Selection), 1);
}

#[test]
fn test_apply_bumps_multiple_domains_once() {
    let store = StateStore::new(test_state());
    store.apply(|_s| {
        (
            (),
            Applied {
                domains: DomainSet::single(RevisionDomain::Library)
                    .union(DomainSet::single(RevisionDomain::Lifer)),
                notices: Vec::new(),
            },
        )
    });
    assert_eq!(store.revision(RevisionDomain::Library), 1);
    assert_eq!(store.revision(RevisionDomain::Lifer), 1);
    assert_eq!(store.revision(RevisionDomain::Pipeline), 0);
}

#[test]
fn test_apply_without_domains_does_not_notify() {
    let (store, events) = recording_store();
    store.apply(|_s| ((), Applied::none()));
    assert!(events.lock().is_empty());
    assert_eq!(store.commit_revision(), 0);
}

#[test]
fn test_subscribe_receives_state_event() {
    let store = StateStore::new(test_state());
    let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let _sub = store.subscribe(Arc::new(move |ev: &StateEvent| {
        sink_events.lock().push(ev.clone());
    }));
    store.apply_command(Command::SelectSingle(0));
    let events = events.lock();
    assert_eq!(events.len(), 1);
    let ev = &events[0];
    assert_eq!(ev.revision, 1);
    assert!(ev.domains.contains(RevisionDomain::Selection));
    assert_eq!(ev.origin, ChangeOrigin::User);
}

#[test]
fn test_apply_command_returns_applied_with_domains() {
    let store = StateStore::new(test_state());
    let applied = store.apply_command(Command::SetViewMode(ViewMode::Preview));
    assert!(applied.domains.contains(RevisionDomain::View));
    assert_eq!(store.read(|s| s.view_mode), ViewMode::Preview);
}

#[test]
fn test_set_status_message_emits_notice() {
    let store = StateStore::new(test_state());
    let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let _sub = store.subscribe(Arc::new(move |ev: &StateEvent| {
        sink_events.lock().push(ev.clone());
    }));
    let applied = store.apply_command(Command::SetStatusMessage("hello".into()));
    assert_eq!(applied.notices.len(), 1);
    let events = events.lock();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].notices.len(), 1);
}

#[test]
fn test_revision_monotonic_per_domain() {
    let store = StateStore::new(test_state());
    for _ in 0..5 {
        store.apply(|_| ((), Applied::domain(RevisionDomain::Library)));
    }
    assert_eq!(store.revision(RevisionDomain::Library), 5);
    assert_eq!(store.commit_revision(), 5);
}

#[test]
fn test_subscription_drop_unsubscribes() {
    let store = StateStore::new(test_state());
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let sub = store.subscribe(Arc::new(move |_ev: &StateEvent| {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(store.subscriber_count(), 1);
    store.apply(|_| ((), Applied::domain(RevisionDomain::View)));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    drop(sub);
    assert_eq!(store.subscriber_count(), 0);
    store.apply(|_| ((), Applied::domain(RevisionDomain::View)));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn test_commit_from_task_accepts_current_generation() {
    let store = StateStore::new(test_state());
    let g1 = store.begin_task("scan");
    let ok = store.commit_from_task("scan", g1, |s| {
        s.is_scanning = true;
        Applied::domain(RevisionDomain::Tasks)
    });
    assert!(ok);
    assert!(store.read(|s| s.is_scanning));
    assert_eq!(store.revision(RevisionDomain::Tasks), 1);
}

#[test]
fn test_commit_from_task_rejects_stale_generation() {
    let store = StateStore::new(test_state());
    let g1 = store.begin_task("scan");
    let g2 = store.begin_task("scan");
    assert_ne!(g1, g2);
    let ok = store.commit_from_task("scan", g1, |s| {
        s.scan_done = 99;
        Applied::domain(RevisionDomain::Tasks)
    });
    assert!(!ok);
    assert_eq!(store.read(|s| s.scan_done), 0);
    assert_eq!(store.revision(RevisionDomain::Tasks), 0);
    let ok = store.commit_from_task("scan", g2, |s| {
        s.scan_done = 5;
        Applied::domain(RevisionDomain::Tasks)
    });
    assert!(ok);
    assert_eq!(store.read(|s| s.scan_done), 5);
}

#[test]
fn test_commit_from_task_rejects_unknown_key() {
    let store = StateStore::new(test_state());
    let ok = store.commit_from_task("nope", 1, |_| Applied::domain(RevisionDomain::Tasks));
    assert!(!ok);
    assert_eq!(store.revision(RevisionDomain::Tasks), 0);
}

#[test]
fn test_finish_task_invalidates_generation() {
    let store = StateStore::new(test_state());
    let g = store.begin_task("recognize");
    store.finish_task("recognize");
    let ok = store.commit_from_task("recognize", g, |_| Applied::domain(RevisionDomain::Tasks));
    assert!(!ok);
}

#[test]
fn test_commit_from_task_origin_is_task() {
    let store = StateStore::new(test_state());
    let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let _sub = store.subscribe(Arc::new(move |ev: &StateEvent| {
        sink_events.lock().push(ev.clone());
    }));
    let g = store.begin_task("export");
    store.commit_from_task("export", g, |_| Applied::domain(RevisionDomain::Tasks));
    let events = events.lock();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].origin, ChangeOrigin::Task("export".into(), g));
}

#[test]
fn test_subscribe_callback_does_not_hold_write_lock() {
    let store = StateStore::new(test_state());
    let seen = Arc::new(AtomicUsize::new(0));
    let seen2 = seen.clone();
    let _sub = store.subscribe(Arc::new(move |ev: &StateEvent| {
        seen2.fetch_add(ev.domains.len(), Ordering::SeqCst);
    }));
    store.apply(|_| ((), Applied::domain(RevisionDomain::View)));
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    // 回调返回后 store 仍可读写
    assert_eq!(store.read(|s| s.view_mode), ViewMode::Grid);
}

// ── 纯方法测试（迁自 photo-ui app_state.rs 的口径）──

#[test]
fn test_select_single_resets_zoom_and_anchor() {
    let mut s = test_state();
    s.preview_zoom = 3.0;
    s.preview_pan = (10.0, 10.0);
    s.select_single(2);
    assert_eq!(s.selected_indices, vec![2]);
    assert_eq!(s.anchor_index, Some(2));
    assert_eq!(s.preview_zoom, 1.0);
    assert_eq!(s.preview_pan, (0.0, 0.0));
    assert_eq!(s.primary_selected_index(), Some(2));
}

#[test]
fn test_toggle_select_and_range() {
    let mut s = test_state();
    s.display_order = vec![0, 1, 2, 3];
    s.select_single(1);
    s.toggle_select(3);
    assert_eq!(s.selected_indices, vec![1, 3]);
    assert_eq!(s.primary_selected_index(), Some(3));
    s.anchor_index = Some(0);
    s.select_range(2);
    assert_eq!(s.selected_indices, vec![0, 1, 2]);
}

#[test]
fn test_recompute_pipeline_filters_and_prunes_selection() {
    let mut s = test_state();
    s.criteria.search_query = "abc".into();
    s.recompute_pipeline();
    assert_eq!(s.pipeline_version, 1);
    assert!(s.display_order.is_empty());
    // 筛选变化后撤销全目录批量确认
    s.batch_ignore_filter = true;
    s.recompute_pipeline();
    assert!(!s.batch_ignore_filter);
}

#[test]
fn test_try_open_dialog_blocks_import_override() {
    let mut s = test_state();
    assert!(s.try_open_dialog(ActiveDialog::Import));
    assert!(!s.try_open_dialog(ActiveDialog::Settings));
    assert_eq!(s.active_dialog, Some(ActiveDialog::Import));
    assert!(s.try_open_dialog(ActiveDialog::Import));
}

#[test]
fn test_enter_and_cancel_crop_restores_origin() {
    let mut s = test_state();
    s.enter_crop_draft(Default::default());
    s.crop_draft.angle = 1.0;
    assert!(s.crop_mode);
    s.cancel_crop_draft();
    assert!(!s.crop_mode);
    assert_eq!(s.crop_draft.angle, 0.0);
}

#[test]
fn test_rotate_lights_out_cycle() {
    let store = StateStore::new(test_state());
    let before = store.read(|s| s.lights_out);
    store.apply_command(Command::CycleLightsOut);
    assert_ne!(store.read(|s| s.lights_out), before);
    assert_eq!(store.revision(RevisionDomain::View), 1);
}

#[test]
fn test_zoom_preview_step_bumps_preview_domain() {
    let store = StateStore::new(test_state());
    store.read(|s| {
        assert_eq!(s.preview_zoom, 1.0);
    });
    store.apply_command(Command::ZoomPreviewStep(1.2));
    assert_eq!(store.revision(RevisionDomain::Preview), 1);
}

#[test]
fn test_set_sort_command_recomputes_pipeline() {
    let store = StateStore::new(test_state());
    store.apply_command(Command::SetSort {
        by: SortBy::FileName,
        direction: SortDirection::Descending,
    });
    assert_eq!(store.read(|s| s.sort_direction), SortDirection::Descending);
    assert_eq!(store.revision(RevisionDomain::Pipeline), 1);
    assert_eq!(store.read(|s| s.pipeline_version), 1);
}

#[test]
fn test_clear_semantic_state_command() {
    let store = StateStore::new(test_state());
    store.apply_command(Command::ClearSemanticState);
    assert!(store.read(|s| s.semantic_chips.is_empty()));
    assert_eq!(store.revision(RevisionDomain::Pipeline), 1);
}

#[test]
fn test_bif_filter_toggle() {
    let mut s = test_state();
    assert!(!s.is_bif_filter_active());
    s.toggle_bif_filter();
    assert!(s.is_bif_filter_active());
    s.toggle_bif_filter();
    assert!(!s.is_bif_filter_active());
}

#[test]
fn test_enter_region_mode_exit() {
    let mut s = test_state();
    s.region_select = true;
    s.region_bbox = Some(photo_domain::BBox {
        x1: 0.1,
        y1: 0.1,
        x2: 0.3,
        y2: 0.3,
    });
    s.exit_region_mode();
    assert!(!s.region_select);
    assert!(s.region_bbox.is_none());
}

#[test]
fn test_revision_domain_names_roundtrip() {
    for d in RevisionDomain::ALL {
        assert_eq!(RevisionDomain::parse(d.name()), Some(d));
    }
    assert_eq!(RevisionDomain::ALL.len(), 9);
    assert_eq!(
        DomainSet::from_iter([RevisionDomain::Library, RevisionDomain::Library]).len(),
        1
    );
}

// ── 目录打开、关闭与重扫（Phase 3 数据层） ──

/// 构造最小 Capture（用于搭建 items 清单）。
fn tiny_capture(path: &str) -> photo_domain::Capture {
    photo_domain::Capture {
        base_name: std::path::Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        source_files: vec![photo_domain::SourceFile {
            path: std::path::PathBuf::from(path),
            format: photo_domain::ImageFormat::Jpeg,
            file_size: Some(1024),
        }],
        primary_index: 0,
    }
}

#[test]
fn test_open_directory_sets_dir_and_clears_old_items() {
    let store = StateStore::new(test_state());
    store.apply(|s| {
        s.items.push(photo_domain::CaptureMeta::from_capture(
            &tiny_capture("/old/a.jpg"),
            0,
        ));
        s.items.push(photo_domain::CaptureMeta::from_capture(
            &tiny_capture("/old/b.jpg"),
            1,
        ));
        s.selected_indices.push(1);
        s.recompute_pipeline();
        ((), Applied::domain(RevisionDomain::Library))
    });
    assert_eq!(store.read(|s| s.items.len()), 2);
    let applied = store.apply_command(Command::OpenDirectory("/new/dir".to_owned()));
    assert!(applied.domains.contains(RevisionDomain::Library));
    assert!(applied.domains.contains(RevisionDomain::Pipeline));
    assert!(applied.domains.contains(RevisionDomain::Selection));
    let (dir, items, selected, order) = store.read(|s| {
        (
            s.current_dir.clone(),
            s.items.len(),
            s.selected_indices.len(),
            s.display_order.len(),
        )
    });
    assert_eq!(dir, Some(std::path::PathBuf::from("/new/dir")));
    assert_eq!(items, 0);
    assert_eq!(selected, 0);
    assert_eq!(order, 0);
}

#[test]
fn test_close_directory_clears_dir_items_and_thumb_cache() {
    let mut s = test_state();
    s.open_directory(std::path::PathBuf::from("/a"));
    s.items.push(photo_domain::CaptureMeta::from_capture(
        &tiny_capture("/a/x.jpg"),
        0,
    ));
    s.remember_thumb_path(
        "/a/x.jpg",
        Some(1024),
        440,
        std::path::PathBuf::from("/cache/x.jpg"),
    );
    assert!(s.cached_thumb_path("/a/x.jpg", Some(1024), 440).is_some());
    s.close_directory();
    assert!(s.current_dir.is_none());
    assert!(s.items.is_empty());
    assert!(s.cached_thumb_path("/a/x.jpg", Some(1024), 440).is_none());
}

#[test]
fn test_rescan_keeps_dir_and_clears_items() {
    let mut s = test_state();
    s.open_directory(std::path::PathBuf::from("/a"));
    s.scan_recursive = true;
    s.items.push(photo_domain::CaptureMeta::from_capture(
        &tiny_capture("/a/x.jpg"),
        0,
    ));
    s.recompute_pipeline();
    s.rescan_directory();
    assert_eq!(s.current_dir, Some(std::path::PathBuf::from("/a")));
    assert!(s.scan_recursive);
    assert!(s.items.is_empty());
    assert!(s.display_order.is_empty());
}

#[test]
fn test_rescan_without_open_directory_is_noop() {
    let store = StateStore::new(test_state());
    let before = store.commit_revision();
    let applied = store.apply_command(Command::Rescan);
    assert!(applied.domains.is_empty());
    assert_eq!(store.commit_revision(), before);
}

#[test]
fn test_item_page_slices_items_safely() {
    let mut s = test_state();
    for i in 0..5 {
        s.items.push(photo_domain::CaptureMeta::from_capture(
            &tiny_capture(&format!("/a/{i}.jpg")),
            i,
        ));
    }
    assert_eq!(s.item_page(0, 2).len(), 2);
    assert_eq!(s.item_page(4, 10).len(), 1);
    assert_eq!(s.item_page(5, 2).len(), 0);
    assert_eq!(s.item_page(0, 0).len(), 0);
}

#[test]
fn test_thumb_cache_lru_evicts_oldest_and_reports() {
    let mut s = test_state();
    for i in 0..(crate::state::THUMB_LRU_CAPACITY + 1) {
        s.remember_thumb_path(
            &format!("/a/{i}.jpg"),
            Some(1),
            440,
            std::path::PathBuf::from(format!("/cache/{i}.jpg")),
        );
    }
    assert!(s.cached_thumb_path("/a/0.jpg", Some(1), 440).is_none());
    assert!(s.cached_thumb_path("/a/1.jpg", Some(1), 440).is_some());
    let last = crate::state::THUMB_LRU_CAPACITY;
    assert!(
        s.cached_thumb_path(&format!("/a/{last}.jpg"), Some(1), 440)
            .is_some()
    );
}

#[test]
fn test_thumb_cache_key_normalizes_backslash_and_size() {
    assert_eq!(
        crate::state::thumb_cache_key("C:\\a\\b.jpg", Some(5), 440),
        "C:/a/b.jpg\05\0440"
    );
    assert_eq!(
        crate::state::thumb_cache_key("C:/a/b.jpg", None, 256),
        "C:/a/b.jpg\0-\0256"
    );
}

// ── Task 4: SetSetting 与配置隔离 ──

fn make_item(path: &str, idx: usize) -> photo_domain::CaptureMeta {
    photo_domain::CaptureMeta::from_capture(&tiny_capture(path), idx)
}

fn make_subject(
    index: u32,
    name: &str,
    confidence: f32,
    verified: bool,
) -> photo_domain::SubjectSummary {
    photo_domain::SubjectSummary {
        index,
        display_name: name.to_string(),
        latin_name: format!("Taxon {index}"),
        confidence: Some(confidence),
        bbox: photo_domain::BBox::full(),
        source: photo_domain::SubjectSource::Auto,
        verified,
        failure: photo_domain::RecognitionFailureStage::None,
        gap_to_runner_up: Some(10.0),
        candidates: vec![
            photo_domain::TaxonCandidateSummary {
                display_name: format!("{name}-alt0"),
                latin_name: "Alt zero".to_string(),
                confidence: Some(80.0),
            },
            photo_domain::TaxonCandidateSummary {
                display_name: format!("{name}-alt1"),
                latin_name: "Alt one".to_string(),
                confidence: Some(72.0),
            },
        ],
    }
}

#[test]
fn test_set_setting_updates_config_and_does_not_touch_home_config() {
    let config_path = photo_config::determine_config_path().ok();
    let before_bytes = config_path.as_deref().and_then(|p| std::fs::read(p).ok());
    let before_mtime = config_path
        .as_deref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());

    let store = StateStore::new(test_state());
    assert!(store.read(|s| !s.persist_config));

    let ev = store.apply_command(Command::SetSetting {
        key: "theme".into(),
        value: "light".into(),
    });
    assert!(ev.domains.contains(RevisionDomain::Config));
    assert!(ev.domains.contains(RevisionDomain::View));
    assert!(!ev.notices.is_empty());
    assert_eq!(
        store.read(|s| s.app_config.theme),
        photo_config::Theme::Light
    );
    assert_eq!(
        store.read(|s| s.extra_setting("theme_mode").map(str::to_owned)),
        Some("light".into())
    );

    store.apply_command(Command::SetSetting {
        key: "theme_mode".into(),
        value: "system".into(),
    });
    assert_eq!(
        store.read(|s| s.extra_setting("theme_mode").map(str::to_owned)),
        Some("system".into())
    );

    store.apply_command(Command::SetSetting {
        key: "density".into(),
        value: "compact".into(),
    });
    assert_eq!(
        store.read(|s| s.extra_setting("grid_density").map(str::to_owned)),
        Some("compact".into())
    );

    store.apply_command(Command::SetSetting {
        key: "filter_guard".into(),
        value: "confirm".into(),
    });
    assert_eq!(
        store.read(|s| s.extra_setting("batch_filter_guard").map(str::to_owned)),
        Some("confirm".into())
    );

    store.apply_command(Command::SetSetting {
        key: "accent".into(),
        value: "3B82F6".into(),
    });
    assert_eq!(
        store.read(|s| s.app_config.accent_color.clone()),
        Some("#3b82f6".into())
    );

    store.apply_command(Command::SetSetting {
        key: "accent_color".into(),
        value: "default".into(),
    });
    assert_eq!(store.read(|s| s.app_config.accent_color.clone()), None);

    store.apply_command(Command::SetSetting {
        key: "grid_columns".into(),
        value: "99".into(),
    });
    assert_eq!(store.read(|s| s.app_config.grid_columns), 5);
    assert_eq!(store.read(|s| s.grid_columns), 5);

    store.apply_command(Command::SetSetting {
        key: "recursive_scan".into(),
        value: "true".into(),
    });
    assert!(store.read(|s| s.app_config.include_subdirectories && s.scan_recursive));

    store.apply_command(Command::SetSetting {
        key: "skip_raw_on_removable".into(),
        value: "false".into(),
    });
    assert!(!store.read(|s| s.app_config.skip_raw_on_removable));

    store.apply_command(Command::SetSetting {
        key: "custom_plugin_flag".into(),
        value: "enabled".into(),
    });
    assert_eq!(
        store.read(|s| s.extra_setting("custom_plugin_flag").map(str::to_owned)),
        Some("enabled".into())
    );

    // 无效值不应改动原值或触发 Config 域修订
    let rev_before = store.revision(RevisionDomain::Config);
    let invalid = store.apply_command(Command::SetSetting {
        key: "theme".into(),
        value: "neon".into(),
    });
    assert!(!invalid.domains.contains(RevisionDomain::Config));
    assert_eq!(store.revision(RevisionDomain::Config), rev_before);

    // 确认用户真实 ~/.config 未被触碰
    let after_bytes = config_path.as_deref().and_then(|p| std::fs::read(p).ok());
    let after_mtime = config_path
        .as_deref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());
    assert_eq!(before_bytes, after_bytes);
    assert_eq!(before_mtime, after_mtime);
}

#[test]
fn test_set_setting_writes_to_override_path() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let mut s = test_state();
    s.set_config_path_override(Some(cfg_path.clone()));
    let store = StateStore::new(s);
    store.apply_command(Command::SetSetting {
        key: "theme".into(),
        value: "dark".into(),
    });
    store.apply_command(Command::SetSetting {
        key: "grid_columns".into(),
        value: "3".into(),
    });
    let loaded = photo_config::load_config(&cfg_path).unwrap();
    assert_eq!(loaded.theme, photo_config::Theme::Dark);
    assert_eq!(loaded.grid_columns, 3);
}

#[test]
fn test_set_setting_extended_keys_valid_and_invalid() {
    let config_path = photo_config::determine_config_path().ok();
    let before_bytes = config_path.as_deref().and_then(|p| std::fs::read(p).ok());
    let before_mtime = config_path
        .as_deref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());

    let mut s = test_state();
    assert!(!s.persist_config);
    s.items.push(make_item("/lib/a.jpg", 0));
    s.items.push(make_item("/lib/a.nef", 1));
    s.recompute_pipeline();
    let store = StateStore::new(s);

    // Accent semantic presets (case-insensitive)
    for (preset, expected) in [
        ("moss", "#4e7a5b"),
        ("KINGFISHER", "#3b7a9e"),
        ("Sandstone", "#9e6b43"),
        ("ink", "#52525b"),
    ] {
        let ev = store.apply_command(Command::SetSetting {
            key: "accent_color".into(),
            value: preset.into(),
        });
        assert!(
            ev.domains.contains(RevisionDomain::Config),
            "preset {preset}"
        );
        assert_eq!(
            store.read(|st| st.app_config.accent_color.clone()),
            Some(expected.to_string()),
            "preset {preset}"
        );
    }

    // auto_advance_after_mark
    store.apply_command(Command::SetSetting {
        key: "auto_advance_after_mark".into(),
        value: "true".into(),
    });
    assert!(store.read(|st| st.app_config.auto_advance_after_mark));

    // remember_browse_position
    store.apply_command(Command::SetSetting {
        key: "remember_browse_position".into(),
        value: "false".into(),
    });
    assert!(!store.read(|st| st.app_config.remember_browse_position));

    // stack_mode recomputes pipeline
    let pv0 = store.read(|st| st.pipeline_version);
    store.apply_command(Command::SetSetting {
        key: "stack_mode".into(),
        value: "by_file_name".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.stack_mode),
        photo_config::StackMode::ByFileName
    );
    assert!(store.read(|st| st.pipeline_version) > pv0);
    store.apply_command(Command::SetSetting {
        key: "stack_mode".into(),
        value: "by_time".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.stack_mode),
        photo_config::StackMode::ByTime
    );
    store.apply_command(Command::SetSetting {
        key: "stack_mode".into(),
        value: "none".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.stack_mode),
        photo_config::StackMode::None
    );

    // viewing_background
    for (val, expected) in [
        ("black", photo_config::ViewingBackground::Black),
        ("charcoal", photo_config::ViewingBackground::Charcoal),
        ("mid_gray", photo_config::ViewingBackground::MidGray),
        ("gray18", photo_config::ViewingBackground::Gray18),
        ("follow_theme", photo_config::ViewingBackground::FollowTheme),
    ] {
        store.apply_command(Command::SetSetting {
            key: "viewing_background".into(),
            value: val.into(),
        });
        assert_eq!(
            store.read(|st| st.app_config.viewing_background),
            expected,
            "bg {val}"
        );
    }

    // include_subdirectories alias
    store.apply_command(Command::SetSetting {
        key: "include_subdirectories".into(),
        value: "true".into(),
    });
    assert!(store.read(|st| st.app_config.include_subdirectories && st.scan_recursive));
    store.apply_command(Command::SetSetting {
        key: "include_subdirectories".into(),
        value: "false".into(),
    });
    assert!(store.read(|st| !st.app_config.include_subdirectories && !st.scan_recursive));

    // font_family
    store.apply_command(Command::SetSetting {
        key: "font_family".into(),
        value: "  Inter  ".into(),
    });
    assert_eq!(store.read(|st| st.app_config.font_family.clone()), "Inter");

    // detection_source
    store.apply_command(Command::SetSetting {
        key: "detection_source".into(),
        value: "focus".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.detection_source),
        photo_config::DetectionSource::Focus
    );
    store.apply_command(Command::SetSetting {
        key: "detection_source".into(),
        value: "yolo".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.detection_source),
        photo_config::DetectionSource::Yolo
    );

    // recognition_classifier_mode (including aliases)
    for (val, expected) in [
        (
            "birds_only",
            photo_config::RecognitionClassifierMode::BirdTraceOnly,
        ),
        (
            "bird_trace_only",
            photo_config::RecognitionClassifierMode::BirdTraceOnly,
        ),
        (
            "all_species",
            photo_config::RecognitionClassifierMode::BioClipOnly,
        ),
        (
            "bio_clip_only",
            photo_config::RecognitionClassifierMode::BioClipOnly,
        ),
        ("auto", photo_config::RecognitionClassifierMode::Auto),
    ] {
        store.apply_command(Command::SetSetting {
            key: "recognition_classifier_mode".into(),
            value: val.into(),
        });
        assert_eq!(
            store.read(|st| st.app_config.recognition_classifier_mode),
            expected,
            "mode {val}"
        );
    }

    // recognition_country & recognition_region
    store.apply_command(Command::SetSetting {
        key: "recognition_country".into(),
        value: " jp ".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognition_country.clone()),
        "JP"
    );
    store.apply_command(Command::SetSetting {
        key: "recognition_country".into(),
        value: "global".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognition_country.clone()),
        "GLOBAL"
    );

    store.apply_command(Command::SetSetting {
        key: "recognition_region".into(),
        value: " 浙江省 ".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognition_region.clone()),
        "浙江省"
    );
    store.apply_command(Command::SetSetting {
        key: "recognition_region".into(),
        value: "   ".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognition_region.clone()),
        ""
    );

    // tile_detection (including "never" alias for Off)
    for (val, expected) in [
        ("always", photo_config::TileDetectionMode::Always),
        ("off", photo_config::TileDetectionMode::Off),
        ("never", photo_config::TileDetectionMode::Off),
        ("auto", photo_config::TileDetectionMode::Auto),
    ] {
        store.apply_command(Command::SetSetting {
            key: "tile_detection".into(),
            value: val.into(),
        });
        assert_eq!(
            store.read(|st| st.app_config.tile_detection),
            expected,
            "tile {val}"
        );
    }

    // numeric clamped fields
    store.apply_command(Command::SetSetting {
        key: "recognition_max_subjects".into(),
        value: "0".into(),
    });
    assert_eq!(store.read(|st| st.app_config.recognition_max_subjects), 1);
    store.apply_command(Command::SetSetting {
        key: "recognition_max_subjects".into(),
        value: "999".into(),
    });
    assert_eq!(store.read(|st| st.app_config.recognition_max_subjects), 64);

    store.apply_command(Command::SetSetting {
        key: "recognition_review_threshold".into(),
        value: "-5.0".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognition_review_threshold),
        0.0
    );
    store.apply_command(Command::SetSetting {
        key: "recognition_review_threshold".into(),
        value: "120.5".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognition_review_threshold),
        100.0
    );
    assert_eq!(store.read(|st| st.criteria.review_threshold), 100.0);

    store.apply_command(Command::SetSetting {
        key: "recognizer_idle_unload_minutes".into(),
        value: "500".into(),
    });
    assert_eq!(
        store.read(|st| st.app_config.recognizer_idle_unload_minutes),
        240
    );

    // Invalid values must not bump Config revision
    let rev_before = store.revision(RevisionDomain::Config);
    for (key, val) in [
        ("accent_color", "not_a_color"),
        ("auto_advance_after_mark", "maybe"),
        ("remember_browse_position", "2"),
        ("stack_mode", "by_size"),
        ("viewing_background", "sepia"),
        ("include_subdirectories", "nope"),
        ("font_family", "   "),
        ("detection_source", "manual"),
        ("recognition_classifier_mode", "cats_only"),
        ("recognition_country", "   "),
        ("tile_detection", "sometimes"),
        ("recognition_max_subjects", "abc"),
        ("recognition_review_threshold", "NaN"),
        ("recognizer_idle_unload_minutes", "-1"),
    ] {
        let ev = store.apply_command(Command::SetSetting {
            key: key.into(),
            value: val.into(),
        });
        assert!(
            !ev.domains.contains(RevisionDomain::Config),
            "invalid {key}={val} should not change Config"
        );
    }
    assert_eq!(store.revision(RevisionDomain::Config), rev_before);

    // Verify user config file untouched
    let after_bytes = config_path.as_deref().and_then(|p| std::fs::read(p).ok());
    let after_mtime = config_path
        .as_deref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());
    assert_eq!(before_bytes, after_bytes);
    assert_eq!(before_mtime, after_mtime);
}

// ── Task 5: RunContextMenuItem 与 context_menu_action_id ──

#[test]
fn test_context_menu_action_id_stability() {
    use pitta_model::context_menu::ContextMenuAction as A;
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::OpenPreview),
        "open_preview"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::PlayExternal),
        "play_external"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::CopyImage),
        "copy_image"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::CopyPath),
        "copy_path"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::OpenFolder),
        "open_folder"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::SetPick),
        "set_pick"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::SetReject),
        "set_reject"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::ClearFlag),
        "clear_flag"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::RateFive),
        "rate_five"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::MoveToTrash),
        "move_to_trash"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::CorrectSubject(2)),
        "correct_subject:2"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::DeleteSubject(1)),
        "delete_subject:1"
    );
    assert_eq!(
        crate::dispatch::context_menu_action_id(A::PluginAction(3)),
        "plugin:3"
    );
}

#[test]
fn test_run_context_menu_item_actions_and_guards() {
    use pitta_model::context_menu::{ContextMenuAction as A, MenuItem, PluginContextAction};

    let mut s = test_state();
    s.items.push(make_item("/lib/a.jpg", 0));
    s.items.push(make_item("/lib/b.jpg", 1));
    s.recompute_pipeline();
    let store = StateStore::new(s);

    // 菜单未打开时安全空操作
    let closed = store.apply_command(Command::RunContextMenuItem {
        id: "set_pick".into(),
    });
    assert!(closed.domains.is_empty());

    let open_with_items = |store: &StateStore, items: Vec<MenuItem>| {
        store.apply(|s| {
            s.context_menu = Some(crate::state::PhotoContextMenu {
                x: 10.0,
                y: 20.0,
                target: "/lib/a.jpg".into(),
                items,
                selected: 0,
                plugin_actions: vec![PluginContextAction {
                    plugin_id: "demo".into(),
                    action_id: "act".into(),
                    command: None,
                    label: "演示动作".into(),
                    icon: None,
                }],
            });
            ((), Applied::domain(RevisionDomain::View))
        });
    };

    // 置灰项不执行
    open_with_items(
        &store,
        vec![MenuItem {
            label: "预览".into(),
            action: A::OpenPreview,
            disabled: true,
        }],
    );
    let disabled = store.apply_command(Command::RunContextMenuItem {
        id: "open_preview".into(),
    });
    assert_eq!(store.read(|s| s.view_mode), ViewMode::Grid);
    assert!(!disabled.notices.is_empty());

    // 未知 ID 不崩溃
    let unknown = store.apply_command(Command::RunContextMenuItem {
        id: "no_such_item".into(),
    });
    assert!(!unknown.notices.is_empty());

    // OpenPreview
    open_with_items(
        &store,
        pitta_model::context_menu::photo_menu_items(false, 1),
    );
    store.apply_command(Command::RunContextMenuItem {
        id: "open_preview".into(),
    });
    assert_eq!(store.read(|s| s.view_mode), ViewMode::Preview);
    assert!(store.read(|s| s.context_menu.is_none()));

    // SetPick / SetReject / ClearFlag / RateFive
    open_with_items(&store, pitta_model::context_menu::photo_menu_items(true, 1));
    store.apply_command(Command::RunContextMenuItem {
        id: "set_pick".into(),
    });
    assert_eq!(
        store.read(|s| s.items[0].flag),
        Some(photo_domain::Flag::Pick)
    );

    open_with_items(&store, pitta_model::context_menu::photo_menu_items(true, 1));
    store.apply_command(Command::RunContextMenuItem {
        id: "set_reject".into(),
    });
    assert_eq!(
        store.read(|s| s.items[0].flag),
        Some(photo_domain::Flag::Reject)
    );

    open_with_items(&store, pitta_model::context_menu::photo_menu_items(true, 1));
    store.apply_command(Command::RunContextMenuItem {
        id: "clear_flag".into(),
    });
    assert_eq!(store.read(|s| s.items[0].flag), None);

    open_with_items(&store, pitta_model::context_menu::photo_menu_items(true, 1));
    store.apply_command(Command::RunContextMenuItem {
        id: "rate_five".into(),
    });
    assert_eq!(
        store.read(|s| s.items[0].rating),
        photo_domain::Rating::Five
    );

    // MoveToTrash 打开 DeleteConfirm
    open_with_items(&store, pitta_model::context_menu::photo_menu_items(true, 1));
    store.apply_command(Command::RunContextMenuItem {
        id: "move_to_trash".into(),
    });
    assert_eq!(
        store.read(|s| s.active_dialog.clone()),
        Some(ActiveDialog::DeleteConfirm)
    );

    // CopyPath 发状态 notice
    open_with_items(&store, pitta_model::context_menu::photo_menu_items(true, 1));
    let copy_ev = store.apply_command(Command::RunContextMenuItem {
        id: "copy_path".into(),
    });
    assert!(!copy_ev.notices.is_empty());

    // CorrectSubject / DeleteSubject / PluginAction
    open_with_items(
        &store,
        vec![
            MenuItem {
                label: "修正".into(),
                action: A::CorrectSubject(1),
                disabled: false,
            },
            MenuItem {
                label: "删除".into(),
                action: A::DeleteSubject(2),
                disabled: false,
            },
            MenuItem {
                label: "插件".into(),
                action: A::PluginAction(0),
                disabled: false,
            },
        ],
    );
    store.apply_command(Command::RunContextMenuItem {
        id: "correct_subject:1".into(),
    });
    assert_eq!(store.read(|s| s.selected_subject_index), Some(1));
    assert!(store.read(|s| s.subject_review_focus));

    open_with_items(
        &store,
        vec![MenuItem {
            label: "删除".into(),
            action: A::DeleteSubject(2),
            disabled: false,
        }],
    );
    store.apply_command(Command::RunContextMenuItem {
        id: "delete_subject:2".into(),
    });
    assert_eq!(store.read(|s| s.subject_delete_confirm), Some(2));

    open_with_items(
        &store,
        vec![MenuItem {
            label: "插件".into(),
            action: A::PluginAction(0),
            disabled: false,
        }],
    );
    let plug_ev = store.apply_command(Command::RunContextMenuItem {
        id: "plugin:0".into(),
    });
    assert!(!plug_ev.notices.is_empty());
}

// ── Task 6: 标记、撤销、调整复制粘贴、视图叠加、裁切与校核 ──

#[test]
fn test_marking_commands_rating_flag_color() {
    let mut s = test_state();
    s.items.push(make_item("/lib/a.jpg", 0));
    s.recompute_pipeline();
    s.select_single(0);
    let store = StateStore::new(s);

    store.apply_command(Command::SetRating(9));
    assert_eq!(
        store.read(|s| s.items[0].rating),
        photo_domain::Rating::Five
    );
    store.apply_command(Command::SetRating(2));
    assert_eq!(store.read(|s| s.items[0].rating), photo_domain::Rating::Two);
    store.apply_command(Command::SetFlag(Some(photo_domain::Flag::Pick)));
    assert_eq!(
        store.read(|s| s.items[0].flag),
        Some(photo_domain::Flag::Pick)
    );
    store.apply_command(Command::SetFlag(None));
    assert_eq!(store.read(|s| s.items[0].flag), None);
    store.apply_command(Command::SetColorLabel(photo_domain::ColorLabel::Green));
    assert_eq!(
        store.read(|s| s.items[0].color_label),
        photo_domain::ColorLabel::Green
    );
}

#[test]
fn test_undo_command_handles_empty_and_move_op() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("orig.jpg");
    let dst = dir.path().join("moved.jpg");
    std::fs::write(&dst, b"jpg").unwrap();

    let mut s = test_state();
    s.op_journal.record(vec![photo_engine::undo::UndoOp::Move {
        from: src.clone(),
        to: dst.clone(),
    }]);
    let store = StateStore::new(s);

    let ev = store.apply_command(Command::Undo);
    assert!(ev.domains.contains(RevisionDomain::Library));
    assert!(src.exists());
    assert!(!dst.exists());

    let empty_ev = store.apply_command(Command::Undo);
    assert!(!empty_ev.notices.is_empty());
}

#[test]
fn test_copy_and_paste_adjustments_preserves_crop() {
    let mut s = test_state();
    s.adjust.exposure = 1.2;
    s.adjust.contrast = 25;
    s.adjust.crop.left = 0.1;
    let store = StateStore::new(s);

    store.apply_command(Command::CopyAdjustments);
    store.apply(|s| {
        s.adjust = photo_domain::AdjustParams::default();
        s.adjust.crop.left = 0.3;
        s.adjust.crop.right = 0.9;
        ((), Applied::domain(RevisionDomain::Preview))
    });
    store.apply_command(Command::PasteAdjustments);
    let adj = store.read(|s| s.adjust);
    assert!((adj.exposure - 1.2).abs() < 1e-4);
    assert_eq!(adj.contrast, 25);
    assert!((adj.crop.left - 0.3).abs() < 1e-4);
    assert!((adj.crop.right - 0.9).abs() < 1e-4);
}

#[test]
fn test_navigation_overlays_and_theme_toggle() {
    let mut s = test_state();
    s.items.push(make_item("/lib/a.jpg", 0));
    s.items.push(make_item("/lib/b.jpg", 1));
    s.items.push(make_item("/lib/c.jpg", 2));
    s.recompute_pipeline();
    let store = StateStore::new(s);

    store.apply_command(Command::NavigateLast);
    assert_eq!(store.read(|s| s.primary_selected_index()), Some(2));
    store.apply_command(Command::NavigateFirst);
    assert_eq!(store.read(|s| s.primary_selected_index()), Some(0));

    store.apply_command(Command::ToggleSlideshowPlay);
    assert!(store.read(|s| s.slideshow_paused));
    store.apply_command(Command::ToggleSlideshowPlay);
    assert!(!store.read(|s| s.slideshow_paused));

    store.apply_command(Command::ToggleOneToOne);
    assert!(store.read(|s| s.preview_zoom) > 1.0);
    store.apply_command(Command::ResetPreviewZoom);
    assert_eq!(store.read(|s| s.preview_zoom), 1.0);

    store.apply_command(Command::ToggleCompare);
    assert!(store.read(|s| s.compare_mode));
    assert!(store.read(|s| s.compare_secondary_path.is_some()));
    store.apply_command(Command::ToggleCompare);
    assert!(!store.read(|s| s.compare_mode));
    assert!(store.read(|s| s.compare_secondary_path.is_none()));

    let b0 = store.read(|s| s.show_bbox);
    store.apply_command(Command::ToggleBbox);
    assert_eq!(store.read(|s| s.show_bbox), !b0);

    store.apply_command(Command::ToggleFocus);
    assert!(store.read(|s| s.show_focus));

    store.apply_command(Command::ToggleClipping);
    assert!(store.read(|s| s.show_clipping));

    let p0 = store.read(|s| s.preview_peaking.mode);
    store.apply_command(Command::CycleFocusPeaking);
    assert_ne!(store.read(|s| s.preview_peaking.mode), p0);

    store.apply_command(Command::ToggleShadowBoost);
    assert!(store.read(|s| s.preview_shadow_boost));

    let t0 = store.read(|s| s.app_config.theme);
    store.apply_command(Command::ToggleThemeMode);
    assert_ne!(store.read(|s| s.app_config.theme), t0);
}

#[test]
fn test_crop_commands_and_snapshot_helper() {
    let mut s = test_state();
    s.items.push(make_item("/lib/a.jpg", 0));
    s.recompute_pipeline();
    s.select_single(0);
    let store = StateStore::new(s);

    store.apply_command(Command::EnterCropMode);
    store.apply_command(Command::SetCropRect {
        x: 0.1,
        y: 0.2,
        w: 0.6,
        h: 0.5,
    });
    let snap = store.read(|s| s.crop_draft_state());
    assert!(snap.active);
    assert!((snap.rect.0 - 0.1).abs() < 1e-4);
    assert!((snap.rect.2 - 0.6).abs() < 1e-4);

    store.apply_command(Command::SetCropRotation(12.5));
    assert!((store.read(|s| s.crop_draft_state().rotation) - 12.5).abs() < 1e-3);

    let g0 = store.read(|s| s.crop_draft_state().guide);
    store.apply_command(Command::CycleCropGuide);
    assert_ne!(store.read(|s| s.crop_draft_state().guide), g0);

    store.apply_command(Command::FlipCropGuideOrientation);
    assert_eq!(store.read(|s| s.crop_draft_state().guide_orientation), 1);

    let lock0 = store.read(|s| s.crop_draft_state().aspect_locked);
    store.apply_command(Command::ToggleCropAspectLock);
    assert_eq!(store.read(|s| s.crop_draft_state().aspect_locked), !lock0);

    let v0 = store.read(|s| s.crop_draft_state().overlay_visible);
    store.apply_command(Command::CycleCropOverlayVisibility);
    assert_ne!(store.read(|s| s.crop_draft_state().overlay_visible), v0);

    store.apply_command(Command::ToggleCropStraighten);
    assert!(store.read(|s| s.crop_draft_state().straighten));

    store.apply_command(Command::FlipCropOrientation);
    store.apply_command(Command::Rotate90Cw);
    assert_eq!(store.read(|s| s.crop_draft_state().quarter_turns), 1);
    store.apply_command(Command::Rotate90Ccw);
    assert_eq!(store.read(|s| s.crop_draft_state().quarter_turns), 0);

    store.apply_command(Command::FlipHorizontal);
    assert!(store.read(|s| s.crop_draft_state().flip_h));
    store.apply_command(Command::FlipVertical);
    assert!(store.read(|s| s.crop_draft_state().flip_v));

    store.apply_command(Command::ResetCrop);
    let reset = store.read(|s| s.crop_draft_state());
    assert!(reset.crop.is_identity());
    assert!(!reset.straighten);
}

#[test]
fn test_review_commands_subject_navigation_and_exit() {
    let mut a = make_item("/lib/a.jpg", 0);
    a.subjects = vec![
        make_subject(0, "麻雀", 35.0, false),
        make_subject(1, "喜鹊", 40.0, false),
    ];
    let mut b = make_item("/lib/b.jpg", 1);
    b.subjects = vec![make_subject(0, "翠鸟", 30.0, false)];

    let mut s = test_state();
    s.items.push(a);
    s.items.push(b);
    s.recompute_pipeline();
    s.select_single(0);
    s.subject_review_focus = true;
    s.selected_subject_index = Some(0);
    let store = StateStore::new(s);

    store.apply_command(Command::ReviewNextSubject);
    assert_eq!(store.read(|s| s.selected_subject_index), Some(1));
    store.apply_command(Command::ReviewPrevSubject);
    assert_eq!(store.read(|s| s.selected_subject_index), Some(0));

    // 改判候选 1：落盘 + 自动推进到本张下一只待复核主体 #1
    store.apply_command(Command::ReviewPickCandidate(1));
    assert_eq!(
        store.read(|s| s.items[0].subjects[0].display_name.clone()),
        "麻雀-alt1"
    );
    assert!(store.read(|s| s.items[0].subjects[0].verified));
    assert_eq!(
        store.read(|s| s.items[0].taxon_name.clone()),
        Some("麻雀-alt1".into())
    );
    assert_eq!(store.read(|s| s.selected_subject_index), Some(1));

    // 确认主体 1：本张全部清完后自动推进到下一张待复核照片 b.jpg
    store.apply_command(Command::ReviewConfirmSubject);
    assert!(store.read(|s| s.items[0].subjects[1].verified));
    assert_eq!(store.read(|s| s.primary_selected_index()), Some(1));
    assert_eq!(store.read(|s| s.selected_subject_index), Some(0));

    // 切回第一张并测试单步立即删除主体 1
    store.apply_command(Command::ReviewPrevPhoto);
    assert_eq!(store.read(|s| s.primary_selected_index()), Some(0));
    store.apply_command(Command::SelectSubject(Some(1)));
    store.apply_command(Command::ReviewDeleteSubject);
    assert_eq!(store.read(|s| s.items[0].subjects.len()), 1);

    // 切图回 b.jpg 并测试跳过 / 退出
    store.apply_command(Command::ReviewNextPhoto);
    assert_eq!(store.read(|s| s.primary_selected_index()), Some(1));
    store.apply_command(Command::ReviewExit);
    assert!(!store.read(|s| s.subject_review_focus));
    assert!(store.read(|s| s.pending_focus_root));
}

#[test]
fn test_review_confirm_all_cluster_skip_manual_empty_and_burst_sync() {
    use photo_domain::{BBox, Recognition, SubjectRecognition, SubjectSource, TaxonMatch};

    // 1. 整张确认 + 集群确认 + 跳过 + 无主体框手动定种 + 单步删除撤销
    let dir = tempfile::tempdir().unwrap();
    let folder_db = photo_engine::folder_db::FolderDb::open_in_dir(dir.path()).unwrap();
    let path_a = dir.path().join("a.jpg");
    let path_b = dir.path().join("b.jpg");
    let path_c = dir.path().join("c.jpg");

    let mut a = make_item(&path_a.to_string_lossy(), 0);
    a.date_taken = Some("2026:12:24 09:00:00".into());
    a.subjects = vec![
        make_subject(0, "白鹭", 35.0, false),
        make_subject(1, "白鹭", 40.0, false),
        make_subject(2, "苍鹭", 42.0, false),
    ];
    let mut b = make_item(&path_b.to_string_lossy(), 1);
    b.date_taken = Some("2026:12:24 09:00:01".into()); // 与 a 连拍
    b.subjects = vec![make_subject(0, "白鹭", 30.0, false)];
    let mut c = make_item(&path_c.to_string_lossy(), 2);
    c.date_taken = Some("2026:12:24 09:05:00".into());
    c.subjects = vec![]; // 无主体框照片

    // 写入 folder_db 让 UndoOp::Recognition 完整可撤销
    let rec_a = Recognition {
        status: photo_domain::RecognitionStatus::Confirmed,
        taxon: TaxonMatch::custom("白鹭", None),
        bbox: Some(BBox::full()),
        subjects: vec![
            SubjectRecognition {
                index: 0,
                bbox: BBox::new(0.1, 0.1, 0.3, 0.3),
                taxon: TaxonMatch::custom("白鹭", None),
                class_index: None,
                confidence: Some(35.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            },
            SubjectRecognition {
                index: 1,
                bbox: BBox::new(0.4, 0.1, 0.6, 0.3),
                taxon: TaxonMatch::custom("白鹭", None),
                class_index: None,
                confidence: Some(40.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            },
            SubjectRecognition {
                index: 2,
                bbox: BBox::new(0.7, 0.1, 0.9, 0.3),
                taxon: TaxonMatch::custom("苍鹭", None),
                class_index: None,
                confidence: Some(42.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: SubjectSource::Auto,
                verified: false,
                backend: None,
            },
        ],
        ..Default::default()
    };
    folder_db.upsert_recognition("a.jpg", &rec_a).unwrap();

    let mut s = test_state();
    s.current_dir = Some(dir.path().to_path_buf());
    s.folder_db = Some(folder_db);
    s.items = vec![a, b, c];
    s.recompute_pipeline();
    s.select_single(0);
    s.selected_subject_index = Some(0);
    let store = StateStore::new(s);

    // 跳过 0 -> 1
    store.apply_command(Command::ReviewSkipSubject);
    assert_eq!(store.read(|s| s.selected_subject_index), Some(1));

    // 按物种确认「白鹭」-> 0, 1 已核实，剩余苍鹭 2 自动被选中
    store.apply_command(Command::ReviewConfirmSpeciesCluster("白鹭".into()));
    assert!(store.read(|s| s.items[0].subjects[0].verified));
    assert!(store.read(|s| s.items[0].subjects[1].verified));
    assert!(!store.read(|s| s.items[0].subjects[2].verified));
    assert_eq!(store.read(|s| s.selected_subject_index), Some(2));

    // 整张确认剩余（苍鹭 2）并自动推进到连拍 b.jpg
    store.apply_command(Command::ReviewConfirmAllSubjects);
    assert!(store.read(|s| s.items[0].subjects[2].verified));

    // 单步删除并撤销恢复
    store.apply_command(Command::SelectSingle(0));
    store.apply_command(Command::SelectSubject(Some(2)));
    store.apply_command(Command::ReviewDeleteSubject);
    assert_eq!(store.read(|s| s.items[0].subjects.len()), 2);
    store.apply_command(Command::Undo);
    assert_eq!(store.read(|s| s.items[0].subjects.len()), 3);

    // 无主体框照片手动定种 -> 创建整图 Manual 主体并落库
    store.apply_command(Command::SelectSingle(2));
    store.apply_command(Command::ReviewSetManualSpecies {
        cn: "丹顶鹤".into(),
        latin: "Grus japonensis".into(),
    });
    store.read(|s| {
        assert_eq!(s.items[2].taxon_name.as_deref(), Some("丹顶鹤"));
        assert_eq!(s.items[2].subjects.len(), 1);
        assert_eq!(s.items[2].subjects[0].source, SubjectSource::Manual);
        assert!(s.items[2].subjects[0].verified);
    });

    // SetShowBbox 幂等
    store.apply_command(Command::SetShowBbox(false));
    assert!(!store.read(|s| s.show_bbox));
    store.apply_command(Command::SetShowBbox(true));
    assert!(store.read(|s| s.show_bbox));
}

#[test]
fn test_filter_stack_batch_guard_and_clear_commands() {
    use crate::QuickFilter;
    use photo_config::StackMode;
    use photo_domain::{Flag, MediaKind, RecognitionFilter, RecognitionStatus};

    let mut img_pick = make_item("/lib/a.jpg", 0);
    img_pick.flag = Some(Flag::Pick);
    img_pick.media_kind = MediaKind::Image;

    let mut img_review = make_item("/lib/b.jpg", 1);
    img_review.media_kind = MediaKind::Image;
    img_review.subjects = vec![make_subject(0, "麻雀", 30.0, false)];

    let mut img_unrec = make_item("/lib/c.jpg", 2);
    img_unrec.media_kind = MediaKind::Image;
    img_unrec.recognition_status = Some(RecognitionStatus::Unrecognized);

    let mut video = make_item("/lib/d.mp4", 3);
    video.media_kind = MediaKind::Video;
    video.primary_format = "OTHER".into();

    let mut s = test_state();
    s.app_config.recognition_review_threshold = 42.0;
    s.app_config.recognition_review_gap_threshold = 4.5;
    s.items = vec![img_pick, img_review, img_unrec, video];
    s.recompute_pipeline();
    let store = StateStore::new(s);

    // SetMediaKind
    store.apply_command(Command::SetMediaKind(Some(MediaKind::Video)));
    assert_eq!(store.read(|s| s.display_order.clone()), vec![3]);
    store.apply_command(Command::SetMediaKind(None));
    assert_eq!(store.read(|s| s.display_order.len()), 4);

    // SetQuickFilter
    store.apply_command(Command::SetQuickFilter(QuickFilter::Pick));
    assert_eq!(store.read(|s| s.criteria.flag_filter), Some(Flag::Pick));
    assert_eq!(store.read(|s| s.display_order.clone()), vec![0]);

    store.apply_command(Command::SetQuickFilter(QuickFilter::Review));
    assert_eq!(store.read(|s| s.criteria.flag_filter), None);
    assert_eq!(
        store.read(|s| s.criteria.recognition_filter),
        RecognitionFilter::NeedsReviewSubject
    );
    assert_eq!(store.read(|s| s.display_order.clone()), vec![1]);

    store.apply_command(Command::SetQuickFilter(QuickFilter::Unrecognized));
    assert_eq!(
        store.read(|s| s.criteria.recognition_filter),
        RecognitionFilter::Unrecognized
    );
    assert_eq!(store.read(|s| s.display_order.clone()), vec![2]);

    store.apply_command(Command::SetQuickFilter(QuickFilter::All));
    assert_eq!(store.read(|s| s.display_order.len()), 4);

    // SetStackMode
    store.apply_command(Command::SetStackMode(StackMode::ByFileName));
    assert_eq!(store.read(|s| s.config().stack_mode), StackMode::ByFileName);
    store.apply_command(Command::SetStackMode(StackMode::ByTime));
    assert_eq!(store.read(|s| s.config().stack_mode), StackMode::ByTime);
    store.apply_command(Command::SetStackMode(StackMode::None));
    assert_eq!(store.read(|s| s.config().stack_mode), StackMode::None);

    // ToggleBatchIgnoreFilter
    assert!(!store.read(|s| s.batch_ignore_filter));
    store.apply_command(Command::ToggleBatchIgnoreFilter(None));
    assert!(store.read(|s| s.batch_ignore_filter));
    store.apply_command(Command::ToggleBatchIgnoreFilter(Some(false)));
    assert!(!store.read(|s| s.batch_ignore_filter));

    // ClearAllFilters preserves review thresholds and clears search/media/quick/semantic filters.
    store.apply_command(Command::SetSearchQuery("bird".into()));
    store.apply_command(Command::SetMediaKind(Some(MediaKind::Image)));
    store.apply_command(Command::SetQuickFilter(QuickFilter::Pick));
    store.apply_command(Command::ClearAllFilters);
    store.read(|s| {
        assert!(s.criteria.search_query.is_empty());
        assert_eq!(s.criteria.media_kind, None);
        assert_eq!(s.criteria.flag_filter, None);
        assert_eq!(s.criteria.recognition_filter, RecognitionFilter::All);
        assert_eq!(s.criteria.review_threshold, 42.0);
        assert_eq!(s.criteria.review_gap_threshold, 4.5);
        assert_eq!(s.display_order.len(), 4);
    });
}

#[test]
fn test_dir_history_and_parent_navigation() {
    let mut s = test_state();
    assert!(!s.can_go_back());
    assert!(!s.can_go_up());
    assert_eq!(s.parent_dir(), None);

    s.open_directory(std::path::PathBuf::from("/a/b"));
    assert!(!s.can_go_back());
    assert!(s.can_go_up());
    assert_eq!(s.parent_dir(), Some(std::path::PathBuf::from("/a")));

    // Opening same dir must not push duplicate.
    s.open_directory(std::path::PathBuf::from("/a/b"));
    assert!(!s.can_go_back());

    // Opening new dir pushes previous dir.
    s.open_directory(std::path::PathBuf::from("/a/b/c"));
    assert!(s.can_go_back());
    assert_eq!(s.parent_dir(), Some(std::path::PathBuf::from("/a/b")));

    // Popping and navigating back without pushing avoids infinite loop.
    let prev = s.pop_dir_history().unwrap();
    assert_eq!(prev, std::path::PathBuf::from("/a/b"));
    s.open_directory_no_history(prev);
    assert!(!s.can_go_back());
    assert_eq!(s.current_dir, Some(std::path::PathBuf::from("/a/b")));

    // Root dir cannot go up.
    s.open_directory(std::path::PathBuf::from("/"));
    assert!(s.can_go_back());
    assert!(!s.can_go_up());

    // Closing clears history.
    s.close_directory();
    assert!(!s.can_go_back());
    assert!(!s.can_go_up());
}

#[test]
fn test_wave2_rating_dirs_adjust_reuse_and_smart_counts() {
    use photo_domain::{Flag, Rating, RecognitionStatus};

    let mut a = make_item("/lib/a.jpg", 0);
    a.rating = Rating::Two;
    a.flag = Some(Flag::Pick);
    a.taxon_name = Some("丹顶鹤".into());

    let mut b = make_item("/lib/b.jpg", 1);
    b.rating = Rating::Five;
    b.subjects = vec![make_subject(0, "麻雀", 25.0, false)];

    let mut c = make_item("/lib/c.jpg", 2);
    c.recognition_status = Some(RecognitionStatus::Unrecognized);

    let mut s = test_state();
    s.items = vec![a, b, c];
    s.lifer_paths.insert("/lib/a.jpg".into());
    s.recompute_pipeline();
    let store = StateStore::new(s);

    // smartCounts
    assert_eq!(store.read(|s| s.smart_counts()), (3, 1, 1, 1, 1, 1));

    // SetMinRating
    store.apply_command(Command::SetMinRating(4));
    assert_eq!(store.read(|s| s.display_order.clone()), vec![1]);
    store.apply_command(Command::SetMinRating(0));
    assert_eq!(store.read(|s| s.display_order.len()), 3);

    // ToggleFavoriteDir / RemoveRecentDir (persist_config == false, never touches ~/.config)
    let dir = std::path::PathBuf::from("/tmp/wave2-fav-test");
    store.apply_command(Command::ToggleFavoriteDir(dir.clone()));
    assert!(store.read(|s| s.favorite_dirs.contains(&dir)));
    store.apply_command(Command::ToggleFavoriteDir(dir.clone()));
    assert!(!store.read(|s| s.favorite_dirs.contains(&dir)));

    store.apply(|st| {
        st.recent_dirs.push(dir.clone());
        ((), Applied::none())
    });
    store.apply_command(Command::RemoveRecentDir(dir.clone()));
    assert!(!store.read(|s| s.recent_dirs.contains(&dir)));

    // ApplyAdjustmentsToSelection / ReusePreviousAdjustments (with real temp FolderDb so no cross-photo leak)
    let tmp = std::env::temp_dir().join(format!("pitta-state-wave2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let db = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();
    let path_a = tmp.join("a.jpg").to_string_lossy().to_string();
    let path_b = tmp.join("b.jpg").to_string_lossy().to_string();
    store.apply(|st| {
        st.current_dir = Some(tmp.clone());
        st.folder_db = Some(db);
        st.items[0].primary_path = path_a.clone();
        st.items[1].primary_path = path_b.clone();
        st.recompute_pipeline();
        st.select_single(0);
        st.adjust_path = Some(path_a.clone());
        st.adjust.exposure = 1.25;
        st.adjust.contrast = 30;
        st.adjust_dirty = true;
        st.flush_adjustments();
        st.selected_indices = vec![0, 1];
        ((), Applied::none())
    });
    store.apply_command(Command::ApplyAdjustmentsToSelection);
    assert!(store.read(|s| s.items[0].has_adjustments && s.items[1].has_adjustments));

    store.apply(|st| {
        st.select_single(1);
        ((), Applied::none())
    });
    assert!(store.read(|s| s.has_previous_photo()));
    store.apply_command(Command::ReusePreviousAdjustments);
    assert!(store.read(|s| s.items[1].has_adjustments));
    store.apply(|st| {
        st.select_single(0);
        ((), Applied::none())
    });
    assert!(!store.read(|s| s.has_previous_photo()));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_wave3_commands_state_transitions() {
    let mut s = State::new();
    s.persist_config = false;
    let mut m1 = make_item("/lib/crane.jpg", 0);
    m1.taxon_name = Some("丹顶鹤".into());
    m1.gps_lat = Some(47.25);
    m1.gps_lon = Some(124.22);
    m1.subjects.push(photo_domain::SubjectSummary {
        index: 0,
        display_name: "丹顶鹤".into(),
        latin_name: "Grus japonensis".into(),
        confidence: Some(90.0),
        bbox: photo_domain::BBox {
            x1: 0.25,
            y1: 0.25,
            x2: 0.55,
            y2: 0.55,
        },
        source: photo_domain::SubjectSource::Auto,
        verified: false,
        failure: photo_domain::RecognitionFailureStage::None,
        gap_to_runner_up: Some(10.0),
        candidates: vec![],
    });
    let mut m2 = make_item("/lib/egret.jpg", 1);
    m2.taxon_name = Some("白鹭".into());
    m2.gps_lat = Some(30.25);
    m2.gps_lon = Some(120.15);
    s.items = vec![m1, m2];
    s.gps_place_cache.insert(
        photo_engine::geo::cache_key(47.25, 124.22),
        Some(photo_engine::geo::GeoPlace {
            locality: Some("扎龙湿地".into()),
            display_name: "黑龙江省 齐齐哈尔市 扎龙湿地".into(),
            ..Default::default()
        }),
    );
    s.recompute_pipeline();
    let store = StateStore::new(s);

    store.apply_command(Command::ToggleRegionSelect(None));
    assert!(store.read(|st| st.region_select));
    store.apply_command(Command::ToggleRegionSelect(Some(false)));
    assert!(!store.read(|st| st.region_select));

    store.apply_command(Command::ToggleSemanticBar(Some(true)));
    assert!(store.read(|st| st.semantic_bar_expanded));
    store.apply_command(Command::ToggleSemanticBar(None));
    assert!(!store.read(|st| st.semantic_bar_expanded));

    store.apply_command(Command::SetClientTitleBar(true));
    assert!(store.read(|st| st.client_title_bar));

    store.apply_command(Command::SetSpeciesFilter(Some("丹顶鹤".into())));
    assert_eq!(store.read(|st| st.display_order.clone()), vec![0]);
    assert_eq!(
        store.read(|st| st.active_species_filter().map(str::to_owned)),
        Some("丹顶鹤".into())
    );
    store.apply_command(Command::SetSpeciesFilter(None));
    assert_eq!(store.read(|st| st.display_order.len()), 2);

    store.apply_command(Command::SetLocationFilter(Some("扎龙".into())));
    assert_eq!(store.read(|st| st.display_order.clone()), vec![0]);
    assert!(store.read(|st| st.has_active_semantic_or_filter()));
    store.apply_command(Command::ClearAllFilters);
    assert_eq!(store.read(|st| st.display_order.len()), 2);
    assert!(store.read(|st| st.active_location_filter.is_none()));

    store.apply_command(Command::SelectSingle(0));
    store.apply_command(Command::CenterSubject);
    assert!(store.read(|st| st.preview_zoom > 1.05));
    store.apply_command(Command::CenterSubject);
    assert!(store.read(|st| (st.preview_zoom - 1.0).abs() < 1e-6));

    store.apply_command(Command::RunImageTaggers);
    store.apply_command(Command::FindSimilar);
    store.apply_command(Command::ExtractEmbeddings);
    store.apply_command(Command::StartCopy);
    assert!(store.read(|st| !st.is_copying));
    store.apply_command(Command::CancelCopy);
    assert!(store.read(|st| !st.is_copying));
}

#[test]
fn test_ensure_adjustments_loaded_isolates_and_persists_per_photo() {
    let tmp = std::env::temp_dir().join(format!("pitta-state-adj-iso-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let db = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();
    let p0 = tmp.join("0.jpg").to_string_lossy().to_string();
    let p1 = tmp.join("1.jpg").to_string_lossy().to_string();

    let mut s = test_state();
    s.current_dir = Some(tmp.clone());
    s.folder_db = Some(db);
    s.items = vec![make_item(&p0, 0), make_item(&p1, 1)];
    s.recompute_pipeline();
    let store = StateStore::new(s);

    store.apply_command(Command::SelectSingle(0));
    let applied = store.apply_command(Command::StepAdjustField {
        field: pitta_model::adjust::AdjustField::Exposure,
        delta: 0.3,
    });
    assert!(applied.domains.contains(RevisionDomain::Preview));
    assert!(applied.domains.contains(RevisionDomain::Library));
    let applied2 = store.apply_command(Command::StepAdjustField {
        field: pitta_model::adjust::AdjustField::Exposure,
        delta: 0.3,
    });
    assert!(applied2.domains.contains(RevisionDomain::Library));
    assert!((store.read(|st| st.adjust.exposure) - 0.6).abs() < 1e-3);

    // Switching to photo 1 flushes photo 0 and loads neutral params for photo 1 (no leak).
    store.apply_command(Command::SelectSingle(1));
    assert!((store.read(|st| st.adjust.exposure) - 0.0).abs() < 1e-3);
    assert_eq!(store.read(|st| st.adjust_path.clone()), Some(p1.clone()));

    // Switching back to photo 0 reloads persisted 0.6 EV.
    store.apply_command(Command::SelectSingle(0));
    assert!((store.read(|st| st.adjust.exposure) - 0.6).abs() < 1e-3);

    // CommitCrop persists and emits Library + Preview + View.
    store.apply_command(Command::EnterCropMode);
    store.apply_command(Command::SetCropRect {
        x: 0.1,
        y: 0.1,
        w: 0.8,
        h: 0.8,
    });
    let crop_applied = store.apply_command(Command::CommitCrop);
    assert!(crop_applied.domains.contains(RevisionDomain::Library));
    assert!(crop_applied.domains.contains(RevisionDomain::Preview));
    assert!(crop_applied.domains.contains(RevisionDomain::View));
    assert!(store.read(|st| st.items[0].has_crop));

    // AddKeyword / RemoveKeyword persist to folder_db and emit Library/Pipeline/Selection.
    let kw_add = store.apply_command(Command::AddKeyword("飞版".to_owned()));
    assert!(kw_add.domains.contains(RevisionDomain::Library));
    assert!(kw_add.domains.contains(RevisionDomain::Pipeline));
    assert!(kw_add.domains.contains(RevisionDomain::Selection));
    assert_eq!(store.read(|st| st.items[0].keywords.clone()), vec!["飞版"]);
    let kw_rm = store.apply_command(Command::RemoveKeyword("飞版".to_owned()));
    assert!(kw_rm.domains.contains(RevisionDomain::Library));
    assert!(store.read(|st| st.items[0].keywords.is_empty()));

    // SetPreviewView syncs zoom & pan.
    let pv = store.apply_command(Command::SetPreviewView {
        zoom: 2.5,
        pan: (12.0, -8.0),
    });
    assert!(pv.domains.contains(RevisionDomain::Preview));
    assert_eq!(
        store.read(|st| (st.preview_zoom, st.preview_pan)),
        (2.5, (12.0, -8.0))
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_smart_counts_includes_never_recognized_photos() {
    let mut s = test_state();
    let mut p0 = make_item("/lib/raw0.RW2", 0);
    p0.recognition_status = None;
    p0.taxon_name = None;
    p0.subjects.clear();
    let mut p1 = make_item("/lib/raw1.RW2", 1);
    p1.recognition_status = Some(photo_domain::RecognitionStatus::Unrecognized);
    let mut p2 = make_item("/lib/bird.jpg", 2);
    p2.taxon_name = Some("白鹭".into());
    s.items = vec![p0, p1, p2];
    s.recompute_pipeline();
    let (all, _pick, _review, unrecognized, _lifer, _protected) = s.smart_counts();
    assert_eq!(all, 3);
    assert_eq!(unrecognized, 2);
}

#[test]
fn test_commit_crop_without_selection_preserves_crop_across_reenter() {
    let store = StateStore::new(test_state());
    store.apply_command(Command::EnterCropMode);
    store.apply_command(Command::SetCropRotation(-10.0));
    store.apply_command(Command::CommitCrop);
    assert!(!store.read(|st| st.crop_mode));
    store.apply_command(Command::EnterCropMode);
    assert!((store.read(|st| st.crop_draft.angle) - (-10.0)).abs() < 1e-4);
    store.apply_command(Command::ResetCrop);
    store.apply_command(Command::CommitCrop);
}

#[test]
fn test_open_and_close_directory_populate_and_clear_subdirs() {
    let tmp = std::env::temp_dir().join(format!("pitta-state-subdirs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("sub1")).unwrap();
    std::fs::create_dir_all(tmp.join("Alpha")).unwrap();
    std::fs::create_dir_all(tmp.join(".pt")).unwrap();
    std::fs::write(tmp.join("file.jpg"), b"x").unwrap();

    let store = StateStore::new(test_state());
    store.apply_command(Command::OpenDirectory(tmp.to_string_lossy().to_string()));
    let names: Vec<String> = store.read(|st| {
        st.subdirs
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .collect()
    });
    assert_eq!(names, vec!["Alpha", "sub1"]);

    store.apply_command(Command::CloseDirectory);
    assert!(store.read(|st| st.subdirs.is_empty()));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_select_and_delete_subject_with_folder_db_and_undo() {
    let tmp = std::env::temp_dir().join(format!("pitta-state-subj-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let p0 = tmp.join("birds.jpg");
    std::fs::write(&p0, b"img").unwrap();
    let db = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();

    let t0 = photo_domain::TaxonMatch::custom("白鹭", Some("Egretta garzetta")).unwrap();
    let t1 = photo_domain::TaxonMatch::custom("普通翠鸟", Some("Alcedo atthis")).unwrap();
    let rec = photo_domain::Recognition {
        status: photo_domain::RecognitionStatus::Confirmed,
        taxon: Some(t0.clone()),
        confidence: Some(90.0),
        bbox: Some(photo_domain::BBox::new(0.1, 0.1, 0.4, 0.5)),
        subjects: vec![
            photo_domain::SubjectRecognition {
                index: 0,
                bbox: photo_domain::BBox::new(0.1, 0.1, 0.4, 0.5),
                taxon: Some(t0),
                class_index: Some(1),
                confidence: Some(90.0),
                candidates: Vec::new(),
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            },
            photo_domain::SubjectRecognition {
                index: 1,
                bbox: photo_domain::BBox::new(0.5, 0.2, 0.8, 0.7),
                taxon: Some(t1),
                class_index: Some(2),
                confidence: Some(85.0),
                candidates: Vec::new(),
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::ManualRegion,
                verified: false,
                backend: None,
            },
        ],
        ..Default::default()
    };
    db.upsert_recognition("birds.jpg", &rec).unwrap();

    let mut meta = make_item(&p0.to_string_lossy(), 0);
    meta.enrich_with_recognition(&rec);

    let mut s = test_state();
    s.current_dir = Some(tmp.clone());
    s.folder_db = Some(db);
    s.items = vec![meta];
    s.recompute_pipeline();
    let store = StateStore::new(s);
    store.apply_command(Command::SelectSingle(0));

    // SelectSubject valid index
    let sel_ap = store.apply_command(Command::SelectSubject(Some(1)));
    assert!(sel_ap.domains.contains(RevisionDomain::Selection));
    assert!(sel_ap.domains.contains(RevisionDomain::Preview));
    assert_eq!(store.read(|st| st.selected_subject_index), Some(1));

    // SelectSubject invalid index is a safe no-op
    let bad_ap = store.apply_command(Command::SelectSubject(Some(99)));
    assert!(bad_ap.domains.is_empty());
    assert_eq!(store.read(|st| st.selected_subject_index), Some(1));

    // DeleteSubject persists to folder_db, updates selection, and pushes UndoOp::Recognition
    let del_ap = store.apply_command(Command::DeleteSubject(1));
    assert!(del_ap.domains.contains(RevisionDomain::Library));
    assert!(del_ap.domains.contains(RevisionDomain::Pipeline));
    assert!(del_ap.domains.contains(RevisionDomain::Selection));
    assert!(del_ap.domains.contains(RevisionDomain::Preview));
    store.read(|st| {
        assert_eq!(st.items[0].subjects.len(), 1);
        assert_eq!(st.items[0].subjects[0].display_name, "白鹭");
        assert_eq!(st.selected_subject_index, Some(0));
        let persisted = st
            .folder_db
            .as_ref()
            .unwrap()
            .get_recognition("birds.jpg")
            .unwrap()
            .unwrap();
        assert_eq!(persisted.subjects.len(), 1);
    });

    // Undo restores both folder_db and in-memory subjects
    let undo_ap = store.apply_command(Command::Undo);
    assert!(undo_ap.domains.contains(RevisionDomain::Library));
    assert!(undo_ap.domains.contains(RevisionDomain::Selection));
    store.read(|st| {
        assert_eq!(st.items[0].subjects.len(), 2);
        assert_eq!(st.items[0].subjects[1].display_name, "普通翠鸟");
        let persisted = st
            .folder_db
            .as_ref()
            .unwrap()
            .get_recognition("birds.jpg")
            .unwrap()
            .unwrap();
        assert_eq!(persisted.subjects.len(), 2);
    });

    // SelectSubject(None) clears selection
    let clear_ap = store.apply_command(Command::SelectSubject(None));
    assert!(clear_ap.domains.contains(RevisionDomain::Selection));
    assert_eq!(store.read(|st| st.selected_subject_index), None);

    // Deleting all subjects resets taxon_name and selected_subject_index
    store.apply_command(Command::DeleteSubject(1));
    store.apply_command(Command::DeleteSubject(0));
    store.read(|st| {
        assert!(st.items[0].subjects.is_empty());
        assert_eq!(st.items[0].taxon_name, None);
        assert_eq!(st.selected_subject_index, None);
        assert_eq!(
            st.items[0].recognition_status,
            Some(photo_domain::RecognitionStatus::Unrecognized)
        );
    });

    drop(store);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_focus_peaking_mode_color_sensitivity_and_clipping_and_focus_commands() {
    use photo_engine::peaking::{FocusPeakingColor, FocusPeakingMode};

    let store = StateStore::new(test_state());

    // ToggleFocus & ToggleClipping emit View | Preview
    let f_ap = store.apply_command(Command::ToggleFocus);
    assert!(f_ap.domains.contains(RevisionDomain::View));
    assert!(f_ap.domains.contains(RevisionDomain::Preview));
    assert!(store.read(|s| s.show_focus));

    let c_ap = store.apply_command(Command::ToggleClipping);
    assert!(c_ap.domains.contains(RevisionDomain::View));
    assert!(c_ap.domains.contains(RevisionDomain::Preview));
    assert!(store.read(|s| s.show_clipping));

    // CycleFocusPeaking: Off -> Details -> Edge -> Off
    assert_eq!(
        store.read(|s| s.preview_peaking.mode),
        FocusPeakingMode::Off
    );
    let p1 = store.apply_command(Command::CycleFocusPeaking);
    assert!(p1.domains.contains(RevisionDomain::Preview));
    assert_eq!(
        store.read(|s| s.preview_peaking.mode),
        FocusPeakingMode::Details
    );
    store.apply_command(Command::CycleFocusPeaking);
    assert_eq!(
        store.read(|s| s.preview_peaking.mode),
        FocusPeakingMode::Edge
    );
    store.apply_command(Command::CycleFocusPeaking);
    assert_eq!(
        store.read(|s| s.preview_peaking.mode),
        FocusPeakingMode::Off
    );

    // SetFocusPeakingMode explicit transitions
    let set_edge = store.apply_command(Command::SetFocusPeakingMode(FocusPeakingMode::Edge));
    assert!(set_edge.domains.contains(RevisionDomain::View));
    assert!(set_edge.domains.contains(RevisionDomain::Preview));
    assert_eq!(
        store.read(|s| s.preview_peaking.mode),
        FocusPeakingMode::Edge
    );
    store.apply_command(Command::SetFocusPeakingMode(FocusPeakingMode::Off));
    assert_eq!(
        store.read(|s| s.preview_peaking.mode),
        FocusPeakingMode::Off
    );

    // CycleFocusPeakingColor: Green -> Red -> Cyan -> Green
    assert_eq!(
        store.read(|s| s.preview_peaking.color),
        FocusPeakingColor::Green
    );
    let col1 = store.apply_command(Command::CycleFocusPeakingColor);
    assert!(col1.domains.contains(RevisionDomain::View));
    assert!(col1.domains.contains(RevisionDomain::Preview));
    assert_eq!(
        store.read(|s| s.preview_peaking.color),
        FocusPeakingColor::Red
    );
    store.apply_command(Command::CycleFocusPeakingColor);
    assert_eq!(
        store.read(|s| s.preview_peaking.color),
        FocusPeakingColor::Cyan
    );
    store.apply_command(Command::CycleFocusPeakingColor);
    assert_eq!(
        store.read(|s| s.preview_peaking.color),
        FocusPeakingColor::Green
    );

    // CycleFocusPeakingSensitivity: default(0.5=中) -> high(0.80=高) -> low(0.30=低) -> medium(0.55=中)
    assert_eq!(store.read(|s| s.preview_peaking.sensitivity_label()), "中");
    let sens1 = store.apply_command(Command::CycleFocusPeakingSensitivity);
    assert!(sens1.domains.contains(RevisionDomain::View));
    assert!(sens1.domains.contains(RevisionDomain::Preview));
    assert_eq!(store.read(|s| s.preview_peaking.sensitivity_label()), "高");
    store.apply_command(Command::CycleFocusPeakingSensitivity);
    assert_eq!(store.read(|s| s.preview_peaking.sensitivity_label()), "低");
    store.apply_command(Command::CycleFocusPeakingSensitivity);
    assert_eq!(store.read(|s| s.preview_peaking.sensitivity_label()), "中");
}

#[test]
fn test_select_stack_member_navigate_and_promote_leader() {
    let mut s = test_state();
    s.items = vec![
        make_item("/lib/a.jpg", 0),
        make_item("/lib/a.ARW", 1),
        make_item("/lib/a_2.jpg", 2),
    ];
    s.recompute_pipeline();
    s.stack_groups = vec![pitta_model::stacks::StackGroup {
        key: "stack-a".to_owned(),
        members: vec![0, 1, 2],
        active: 0,
    }];
    let store = StateStore::new(s);
    store.apply_command(Command::SelectSingle(0));

    // SelectStackMember(2) switches to item 2 and emits Selection | Preview | View
    let sel_ap = store.apply_command(Command::SelectStackMember(2));
    assert!(sel_ap.domains.contains(RevisionDomain::Selection));
    assert!(sel_ap.domains.contains(RevisionDomain::Preview));
    assert!(sel_ap.domains.contains(RevisionDomain::View));
    assert_eq!(store.read(|st| st.primary_selected_index()), Some(2));
    assert_eq!(store.read(|st| st.stack_groups[0].active), 2);

    // Out-of-bounds member index is a no-op
    let oob_ap = store.apply_command(Command::SelectStackMember(9));
    assert!(oob_ap.domains.is_empty());
    assert_eq!(store.read(|st| st.primary_selected_index()), Some(2));

    // NavigateIntraStack(-1) moves from member 2 -> member 1 and emits Preview | View
    let nav_ap = store.apply_command(Command::NavigateIntraStack(-1));
    assert!(nav_ap.domains.contains(RevisionDomain::Selection));
    assert!(nav_ap.domains.contains(RevisionDomain::Preview));
    assert_eq!(store.read(|st| st.primary_selected_index()), Some(1));

    // PromoteStackLeader moves item 1 to front of stack group
    let prom_ap = store.apply_command(Command::PromoteStackLeader);
    assert!(prom_ap.domains.contains(RevisionDomain::Pipeline));
    assert!(prom_ap.domains.contains(RevisionDomain::Selection));
    assert!(prom_ap.domains.contains(RevisionDomain::Preview));
    assert_eq!(
        store.read(|st| st.stack_groups[0].members.clone()),
        vec![1, 0, 2]
    );
    assert_eq!(store.read(|st| st.stack_groups[0].active), 1);
}

#[test]
fn test_geo_overrides_batch_assign_gpx_import_and_reload_fusion() {
    let dir = tempfile::tempdir().unwrap();
    let p0 = dir.path().join("no_gps_1.jpg");
    let p1 = dir.path().join("has_gps.jpg");
    let p2 = dir.path().join("no_gps_2.jpg");
    std::fs::write(&p0, b"0").unwrap();
    std::fs::write(&p1, b"1").unwrap();
    std::fs::write(&p2, b"2").unwrap();

    let mut m0 = make_item(&p0.to_string_lossy(), 0);
    m0.date_taken = Some("2026:05:01 08:15:00".to_owned());
    m0.taxon_name = Some("仙八色鸫".to_owned());
    m0.recognition_status = Some(photo_domain::RecognitionStatus::Confirmed);

    let mut m1 = make_item(&p1.to_string_lossy(), 1);
    m1.gps_lat = Some(31.2304);
    m1.gps_lon = Some(121.4737);
    m1.date_taken = Some("2026:05:01 08:20:00".to_owned());

    let mut m2 = make_item(&p2.to_string_lossy(), 2);
    m2.date_taken = Some("2026:05:01 12:00:00".to_owned());

    let gdb_dir = tempfile::tempdir().unwrap();
    let gdb = photo_engine::global_db::GlobalDb::open(gdb_dir.path()).unwrap();

    let mut s = test_state();
    s.current_dir = Some(dir.path().to_path_buf());
    s.folder_db = Some(
        photo_engine::folder_db::FolderDb::open_in_dir(dir.path())
            .unwrap()
            .with_subdir_routing(),
    );
    s.global_db = Some(gdb);
    s.items = vec![m0, m1, m2];
    s.recompute_pipeline();

    // 1. GPX 轨迹导入（默认仅补无 GPS 照片：m0 在 08:00~08:30 轨迹内插值命中，m1 已有 GPS 跳过，m2 超出间隔未命中）
    let gpx_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <gpx version="1.1">
      <trk><trkseg>
        <trkpt lat="32.0000" lon="118.7000"><ele>20.0</ele><time>2026-05-01T00:00:00Z</time></trkpt>
        <trkpt lat="32.1000" lon="118.8000"><ele>40.0</ele><time>2026-05-01T00:30:00Z</time></trkpt>
      </trkseg></trk>
    </gpx>"#;
    let pts = photo_engine::gpx::parse_gpx_str(gpx_xml).unwrap();
    let (matched, skipped, unmatched) = s.import_gpx_track_points(&pts, true, 1800, 480).unwrap();
    assert_eq!((matched, skipped, unmatched), (1, 1, 1));
    assert!((s.items[0].gps_lat.unwrap() - 32.05).abs() < 1e-6);
    assert!((s.items[0].gps_lon.unwrap() - 118.75).abs() < 1e-6);
    assert!(s.items[2].gps_lat.is_none());

    // 2. 批量赋位置（missing_gps 只命中最末无 GPS 的 m2，并写入 gps_place_cache）
    let updated = s
        .batch_assign_location(
            pitta_model::GeoAssignScope::MissingGps,
            32.0603,
            118.7969,
            Some("南京紫金山"),
        )
        .unwrap();
    assert_eq!(updated, 1);
    assert_eq!(s.items[2].gps_lat, Some(32.0603));
    assert_eq!(s.items[2].gps_lon, Some(118.7969));
    assert_eq!(
        s.location_label_for_item(&s.items[2]).as_deref(),
        Some("南京紫金山")
    );
    let cache_key = photo_engine::geo::cache_key(32.0603, 118.7969);
    assert!(s.gps_place_cache.contains_key(&cache_key));

    // 3. 重新扫描/加载目录时，sync_geo_overrides_from_folder_db 自动恢复覆盖坐标与地点名
    let mut fresh = test_state();
    fresh.current_dir = Some(dir.path().to_path_buf());
    fresh.folder_db = Some(
        photo_engine::folder_db::FolderDb::open_in_dir(dir.path())
            .unwrap()
            .with_subdir_routing(),
    );
    fresh.items = vec![
        make_item(&p0.to_string_lossy(), 0),
        make_item(&p1.to_string_lossy(), 1),
        make_item(&p2.to_string_lossy(), 2),
    ];
    let restored = fresh.sync_geo_overrides_from_folder_db();
    assert_eq!(restored, 2);
    assert!((fresh.items[0].gps_lat.unwrap() - 32.05).abs() < 1e-6);
    assert_eq!(fresh.items[2].gps_lat, Some(32.0603));
    assert_eq!(
        fresh.location_label_for_item(&fresh.items[2]).as_deref(),
        Some("南京紫金山")
    );
}

#[test]
fn test_system_theme_accent_density_guard_and_columns_persist_to_disk() {
    let dir = tempfile::TempDir::new().unwrap();
    let cfg_path = dir.path().join("config.toml");

    let mut state = test_state();
    state.set_config_path_override(Some(cfg_path.clone()));
    let store = StateStore::new(state);

    for (k, v) in [
        ("theme", "system"),
        ("accent_color", "system"),
        ("density", "compact"),
        ("filter_guard", "confirm"),
    ] {
        store.apply_command(Command::SetSetting {
            key: k.into(),
            value: v.into(),
        });
    }
    store.apply_command(Command::SetGridColumns(3));
    store.apply_command(Command::SetStackMode(photo_config::StackMode::ByTime));

    let loaded = photo_config::load_config(&cfg_path).expect("config.toml should be written");
    assert_eq!(loaded.theme_mode.as_deref(), Some("system"));
    assert_eq!(loaded.accent_color.as_deref(), Some("system"));
    assert_eq!(loaded.grid_density.as_deref(), Some("compact"));
    assert_eq!(loaded.batch_filter_guard.as_deref(), Some("confirm"));
    assert_eq!(loaded.grid_columns, 3);
    assert_eq!(loaded.stack_mode, photo_config::StackMode::ByTime);

    let rehydrated = State::with_config(loaded, None, 0, Default::default());
    assert_eq!(rehydrated.extra_setting("theme_mode"), Some("system"));
    assert_eq!(rehydrated.extra_setting("grid_density"), Some("compact"));
    assert_eq!(rehydrated.extra_setting("batch_filter_guard"), Some("confirm"));
    assert_eq!(rehydrated.grid_columns, 3);
    assert_eq!(rehydrated.config().accent_color.as_deref(), Some("system"));
    assert_eq!(rehydrated.config().stack_mode, photo_config::StackMode::ByTime);
}

#[test]
fn test_review_batch_correct_confirm_delete_and_single_undo() {
    let dir = tempfile::TempDir::new().unwrap();
    let p0 = dir.path().join("flock.jpg");
    std::fs::write(&p0, b"fake").unwrap();

    let mut s = test_state();
    s.current_dir = Some(dir.path().to_path_buf());
    let fdb = photo_engine::folder_db::FolderDb::open_in_dir(dir.path())
        .unwrap()
        .with_subdir_routing();
    let mut item = make_item(&p0.to_string_lossy(), 0);
    let initial_rec = photo_domain::Recognition {
        status: photo_domain::RecognitionStatus::Confirmed,
        taxon: photo_domain::TaxonMatch::custom("中白鹭", Some("Ardea intermedia")),
        bbox: Some(photo_domain::BBox::new(0.05, 0.10, 0.25, 0.40)),
        recognized_at: "2026-12-26T10:00:00Z".into(),
        subjects: vec![
            photo_domain::SubjectRecognition {
                index: 0,
                bbox: photo_domain::BBox::new(0.05, 0.10, 0.25, 0.40),
                taxon: photo_domain::TaxonMatch::custom("中白鹭", Some("Ardea intermedia")),
                class_index: None,
                confidence: Some(62.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            },
            photo_domain::SubjectRecognition {
                index: 1,
                bbox: photo_domain::BBox::new(0.30, 0.10, 0.50, 0.40),
                taxon: photo_domain::TaxonMatch::custom("苍鹭", Some("Ardea cinerea")),
                class_index: None,
                confidence: Some(88.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            },
            photo_domain::SubjectRecognition {
                index: 2,
                bbox: photo_domain::BBox::new(0.55, 0.10, 0.75, 0.40),
                taxon: photo_domain::TaxonMatch::custom("中白鹭", Some("Ardea intermedia")),
                class_index: None,
                confidence: Some(41.0),
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::None,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            },
            photo_domain::SubjectRecognition {
                index: 3,
                bbox: photo_domain::BBox::new(0.80, 0.10, 0.95, 0.40),
                taxon: None,
                class_index: None,
                confidence: None,
                candidates: vec![],
                failure: photo_domain::RecognitionFailureStage::Classification,
                source: photo_domain::SubjectSource::Auto,
                verified: false,
                backend: None,
            },
        ],
        ..Default::default()
    };
    fdb.upsert_recognition("flock.jpg", &initial_rec).unwrap();
    item.enrich_with_recognition(&initial_rec);
    s.folder_db = Some(fdb);
    s.items = vec![item];
    s.recompute_pipeline();
    s.select_single(0);

    // 1. 统一改判两只中白鹭 (#0, #2) 为大白鹭，单次操作同时标记 verified 且单步 Ctrl+Z 可完整还原
    let (changed, _, _) = s
        .review_correct_subjects_with_options(
            &[0, 2],
            "大白鹭".into(),
            "Ardea alba".into(),
            false,
            false,
        )
        .unwrap();
    assert_eq!(changed, 2);
    assert_eq!(s.items[0].subjects[0].display_name, "大白鹭");
    assert!(s.items[0].subjects[0].verified);
    assert_eq!(s.items[0].subjects[2].display_name, "大白鹭");
    assert!(s.items[0].subjects[2].verified);
    assert_eq!(s.items[0].subjects[1].display_name, "苍鹭");
    assert!(!s.items[0].subjects[1].verified);

    s.undo_last_op();
    assert_eq!(s.items[0].subjects[0].display_name, "中白鹭");
    assert!(!s.items[0].subjects[0].verified);
    assert_eq!(s.items[0].subjects[2].display_name, "中白鹭");
    assert!(!s.items[0].subjects[2].verified);

    // 2. 批量确认指定集合 (#0, #1)
    let (confirmed, _, _) = s.review_confirm_subjects_with_options(&[0, 1], false, false);
    assert_eq!(confirmed, 2);
    assert!(s.items[0].subjects[0].verified);
    assert!(s.items[0].subjects[1].verified);
    assert!(!s.items[0].subjects[2].verified);

    // 3. 批量删除误检框 (#1, #3)，剩余两只应自动连续重排为 0..2，且一次撤销可恢复 4 只
    let (deleted, _) = s.review_delete_subjects_with_options(&[1, 3], false);
    assert_eq!(deleted, 2);
    assert_eq!(s.items[0].subjects.len(), 2);
    assert_eq!(s.items[0].subjects[0].index, 0);
    assert_eq!(s.items[0].subjects[1].index, 1);
    assert_eq!(s.items[0].subjects[0].display_name, "中白鹭");
    assert_eq!(s.items[0].subjects[1].display_name, "中白鹭");

    s.undo_last_op();
    assert_eq!(s.items[0].subjects.len(), 4);
    assert_eq!(s.items[0].subjects[1].display_name, "苍鹭");
}
