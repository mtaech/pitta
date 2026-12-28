use nsh_core::JsonValue;
use photo_domain::{
    BBox, Capture, CaptureMeta, ImageFormat, RecognitionFailureStage, SourceFile, SubjectSource,
    SubjectSummary, TaxonCandidateSummary,
};
use photo_plugin::{HostEffect, PluginManager, PluginPermission, UiEvent};
use photo_recognize::CatalogDb;
use pitta_state::{ActiveDialog, State, StateStore};

use crate::state::with_store;

use super::catalog::parse_permissions;
use super::effects::effects_for_event;
use super::runtime_state::{persist_plugin_setting_to_store, with_plugin_state};
use super::*;

fn store_with_subject() -> std::sync::Arc<StateStore> {
    let mut state = State::new();
    state.persist_config = false;
    let mut meta = CaptureMeta::from_capture(
        &Capture {
            base_name: "egret".to_owned(),
            source_files: vec![SourceFile {
                path: std::path::PathBuf::from("/tmp/egret.jpg"),
                format: ImageFormat::Jpeg,
                file_size: Some(1234),
            }],
            primary_index: 0,
        },
        0,
    );
    meta.taxon_name = Some("白鹭".to_owned());
    meta.subjects = vec![SubjectSummary {
        index: 0,
        display_name: "白鹭".to_owned(),
        latin_name: "Egretta garzetta".to_owned(),
        confidence: Some(42.0),
        bbox: BBox::full(),
        source: SubjectSource::Auto,
        verified: false,
        failure: RecognitionFailureStage::None,
        gap_to_runner_up: Some(2.0),
        candidates: vec![
            TaxonCandidateSummary {
                display_name: "白鹭".to_owned(),
                latin_name: "Egretta garzetta".to_owned(),
                confidence: Some(42.0),
            },
            TaxonCandidateSummary {
                display_name: "大白鹭".to_owned(),
                latin_name: "Ardea alba".to_owned(),
                confidence: Some(40.0),
            },
        ],
    }];
    state.items = vec![meta];
    state.recompute_pipeline();
    state.select_single(0);
    state.selected_subject_index = Some(0);
    StateStore::new(state)
}

#[test]
fn test_list_covers_20_official_plugins_and_id_mapping() {
    let json = list_json();
    let plugins = json.get("plugins").and_then(JsonValue::as_array).unwrap();
    assert_eq!(plugins.len(), 22);

    let ext_count = plugins
        .iter()
        .filter(|p| p.get("kind").and_then(JsonValue::as_str) == Some("extension"))
        .count();
    let worker_count = plugins
        .iter()
        .filter(|p| p.get("kind").and_then(JsonValue::as_str) == Some("extension_worker"))
        .count();
    let process_count = plugins
        .iter()
        .filter(|p| p.get("kind").and_then(JsonValue::as_str) == Some("process"))
        .count();
    assert_eq!(ext_count, 7);
    assert_eq!(worker_count, 10);
    assert_eq!(process_count, 5);

    for p in plugins {
        let kind = p.get("kind").and_then(JsonValue::as_str).unwrap();
        let legacy = p.get("legacyId").and_then(JsonValue::as_str).unwrap();
        let ext_id = p.get("extensionId").unwrap();
        if kind == "process" {
            assert!(ext_id.is_null(), "process plugin {legacy} must have null extensionId");
            assert_eq!(p.get("state").and_then(JsonValue::as_str), Some("process_ready"));
        } else {
            let s = ext_id.as_str().unwrap();
            assert!(s.starts_with("com.pitta.ext."), "bad extensionId {s} for {legacy}");
            assert_eq!(p.get("id").and_then(JsonValue::as_str), Some(s));
            assert_eq!(p.get("state").and_then(JsonValue::as_str), Some("running"));
        }
    }
}

#[test]
fn test_set_enabled_matches_id_or_legacy_and_restart_required() {
    let res = set_enabled_json("pitta.recognition.workbench", false);
    assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(res.get("enabled").and_then(JsonValue::as_bool), Some(false));
    assert_eq!(res.get("restartRequired").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(res.get("state").and_then(JsonValue::as_str), Some("disabled"));

    let worker_res = set_enabled_json("com.pitta.ext.archive-ingest", false);
    assert_eq!(worker_res.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        worker_res.get("restartRequired").and_then(JsonValue::as_bool),
        Some(false)
    );

    let re = set_enabled_json("com.pitta.ext.recognition-workbench", true);
    assert_eq!(re.get("enabled").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(re.get("state").and_then(JsonValue::as_str), Some("running"));

    let bad = set_enabled_json("pitta.unknown.missing", false);
    assert_eq!(bad.get("ok").and_then(JsonValue::as_bool), Some(false));
    assert!(bad.get("error").and_then(JsonValue::as_str).is_some());
}

#[test]
fn test_settings_isolated_by_legacy_namespace() {
    let set_res = settings_set_json(
        "com.pitta.ext.recognition-workbench",
        "auto_review",
        JsonValue::from(false),
    );
    assert_eq!(set_res.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        set_res.get("pluginId").and_then(JsonValue::as_str),
        Some("pitta.recognition.workbench")
    );

    let got = settings_get_json("pitta.recognition.workbench", "auto_review");
    assert_eq!(got.get("value").and_then(JsonValue::as_bool), Some(false));

    let other = settings_get_json("pitta.bundled.birding-atlas", "auto_review");
    assert_eq!(other.get("value"), Some(&JsonValue::Null));
}

#[test]
fn test_settings_persist_preserves_existing_keys_on_restart() {
    let _guard = crate::host_library::test_snapshot_lock();
    let tmp = std::env::temp_dir().join(format!(
        "pitta-settings-persist-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let cfg_path = tmp.join("config.toml");
    std::fs::write(
        &cfg_path,
        r#"[plugins.settings."pitta.recognition.workbench"]
existing = "keep-me"

[plugins.settings."pitta.bundled.birding-atlas"]
other = 42
"#,
    )
    .unwrap();
    let loaded_cfg = photo_config::load_config(&cfg_path).expect("load temp config");
    assert!(loaded_cfg.plugins.settings.contains_key("pitta.recognition.workbench"));
    assert!(loaded_cfg.plugins.settings.contains_key("pitta.bundled.birding-atlas"));

    // 模拟重启后 RecognitionHostContext.plugin_settings 为空。
    photo_plugin::host_services::update_plugin_settings(Default::default());

    let mut st = State::new();
    st.persist_config = false; // 绝不触碰真实 ~/.config
    st.config_path_override = Some(cfg_path.clone());
    st.app_config = loaded_cfg;
    let store = StateStore::new(st);

    persist_plugin_setting_to_store(
        "pitta.recognition.workbench",
        "new_key",
        &serde_json::json!(true),
        &tmp,
        &store,
    )
    .expect("persist new_key");

    let reloaded = photo_config::load_config(&cfg_path).expect("reload temp config");
    let wb = reloaded
        .plugins
        .settings
        .get("pitta.recognition.workbench")
        .expect("workbench table preserved");
    assert_eq!(wb.get("existing").and_then(|v| v.as_str()), Some("keep-me"));
    assert_eq!(wb.get("new_key").and_then(|v| v.as_bool()), Some(true));
    let atlas = reloaded
        .plugins
        .settings
        .get("pitta.bundled.birding-atlas")
        .expect("atlas table preserved");
    assert_eq!(atlas.get("other").and_then(|v| v.as_integer()), Some(42));

    // 写入 Null 仅删除目标键，不影响其他历史键。
    persist_plugin_setting_to_store(
        "pitta.recognition.workbench",
        "new_key",
        &JsonValue::Null,
        &tmp,
        &store,
    )
    .expect("delete new_key");
    let reloaded2 = photo_config::load_config(&cfg_path).expect("reload after delete");
    let wb2 = reloaded2.plugins.settings.get("pitta.recognition.workbench").unwrap();
    assert_eq!(wb2.get("existing").and_then(|v| v.as_str()), Some("keep-me"));
    assert!(wb2.get("new_key").is_none());
    assert_eq!(
        reloaded2
            .plugins
            .settings
            .get("pitta.bundled.birding-atlas")
            .and_then(|t| t.get("other"))
            .and_then(|v| v.as_integer()),
        Some(42)
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_storage_key_validation_and_traversal_rejection() {
    for bad in ["", "../secret", "a/../b", "/leading", "trailing/", "a\\b", "a//b", "bad key!"] {
        assert!(validate_storage_key(bad).is_err(), "expected rejection for {bad:?}");
        let r = storage_set_json("pitta.bundled.ebird-sync", bad, JsonValue::from(1));
        assert_eq!(r.get("ok").and_then(JsonValue::as_bool), Some(false));
    }

    let good = "sync/cache-v1.0_state";
    assert!(validate_storage_key(good).is_ok());
    let sr = storage_set_json(
        "com.pitta.ext.ebird-sync",
        good,
        serde_json::json!({ "cursor": 42 }),
    );
    assert_eq!(sr.get("ok").and_then(JsonValue::as_bool), Some(true));
    let gr = storage_get_json("pitta.bundled.ebird-sync", good);
    assert_eq!(gr.get("value").unwrap().get("cursor").and_then(JsonValue::as_i64), Some(42));
}

#[test]
fn test_render_slot_standard_worker_and_circuit_breaker() {
    for slot in [
        "quick_identify",
        "species_correct",
        "subject_review",
        "media_info",
        "audio_spectrogram",
        "recognition_card",
        "recognition_settings",
        "recognition_status",
        "recognize_options",
    ] {
        let res = render_slot_json("pitta.recognition.workbench", slot);
        assert_eq!(res.get("ok").and_then(JsonValue::as_bool), Some(true), "slot {slot}: {res}");
        assert!(res.get("node").and_then(|n| n.get("type")).is_some());
        assert!(res.get("permissions").and_then(JsonValue::as_array).is_some());
    }

    let worker = render_slot_json("pitta.bundled.archive-ingest", "archive.dialog");
    assert_eq!(worker.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(
        worker.get("node").and_then(|n| n.get("type")).and_then(JsonValue::as_str),
        Some("card")
    );

    // 连续 3 次失败触发熔断
    let f1 = render_slot_json("pitta.detector.bird", "bad_slot");
    assert_eq!(f1.get("ok").and_then(JsonValue::as_bool), Some(false));
    assert_eq!(f1.get("circuitOpen").and_then(JsonValue::as_bool), Some(false));

    let f2 = render_slot_json("pitta.detector.bird", "bad_slot");
    assert_eq!(f2.get("circuitOpen").and_then(JsonValue::as_bool), Some(false));

    let f3 = render_slot_json("pitta.detector.bird", "bad_slot");
    assert_eq!(f3.get("circuitOpen").and_then(JsonValue::as_bool), Some(true));

    let open = render_slot_json("pitta.detector.bird", "bad_slot");
    assert_eq!(open.get("circuitOpen").and_then(JsonValue::as_bool), Some(true));

    let listed = list_json();
    let bird_det = listed
        .get("plugins")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .find(|p| p.get("legacyId").and_then(JsonValue::as_str) == Some("pitta.detector.bird"))
        .unwrap();
    assert_eq!(bird_det.get("state").and_then(JsonValue::as_str), Some("degraded"));

    let reset = reset_circuit_json("pitta.detector.bird", "bad_slot");
    assert_eq!(reset.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(reset.get("circuitOpen").and_then(JsonValue::as_bool), Some(false));

    let after_reset = render_slot_json("pitta.detector.bird", "bad_slot");
    assert_eq!(after_reset.get("circuitOpen").and_then(JsonValue::as_bool), Some(false));

    // 扩展槽位经 record_slot_failure 连续失败 3 次也触发熔断，重置后恢复正常渲染
    assert!(!record_slot_failure("pitta.recognition.workbench", "recognition_card", "boom1"));
    assert!(!record_slot_failure("pitta.recognition.workbench", "recognition_card", "boom2"));
    assert!(record_slot_failure("pitta.recognition.workbench", "recognition_card", "boom3"));
    let tripped = render_slot_json("pitta.recognition.workbench", "recognition_card");
    assert_eq!(tripped.get("ok").and_then(JsonValue::as_bool), Some(false));
    assert_eq!(tripped.get("circuitOpen").and_then(JsonValue::as_bool), Some(true));
    reset_circuit_json("pitta.recognition.workbench", "recognition_card");
    let recovered = render_slot_json("pitta.recognition.workbench", "recognition_card");
    assert_eq!(recovered.get("ok").and_then(JsonValue::as_bool), Some(true));
}

#[test]
fn test_dispatch_event_and_permission_guard() {
    // 合法 Click 触发内置插件真实 HostEffect（如 recognize_options 的 rec_start -> ClosePopover + RunHostAction）
    let ok = dispatch_event_json(
        "pitta.recognition.workbench",
        "recognize_options",
        r#"{"type":"click","id":"rec_start"}"#,
    );
    assert_eq!(ok.get("ok").and_then(JsonValue::as_bool), Some(true), "{ok}");
    assert!(ok.get("effects").and_then(JsonValue::as_array).unwrap().len() >= 1, "{ok}");
    assert!(ok.get("node").is_some());

    // OpenDialog / CloseDialog 生效（经内置回退路径与权限守卫校验，不受本机是否安装进程二进制影响）
    let wb_spec = find_plugin("pitta.recognition.workbench").unwrap();
    let wb_perms = parse_permissions(wb_spec.permissions);
    let open_effs = effects_for_event(
        wb_spec,
        "recognition_card",
        &UiEvent::Click {
            id: "open_settings".to_owned(),
        },
    );
    with_store(|s| apply_checked_effects(wb_spec.legacy_id, &wb_perms, &open_effs, s)).unwrap();
    assert_eq!(
        with_store(|s| s.read(|st| st.active_dialog.clone())),
        Some(ActiveDialog::Settings)
    );
    let close_effs = effects_for_event(
        wb_spec,
        "quick_identify",
        &UiEvent::Click {
            id: "close".to_owned(),
        },
    );
    with_store(|s| apply_checked_effects(wb_spec.legacy_id, &wb_perms, &close_effs, s)).unwrap();
    assert_eq!(with_store(|s| s.read(|st| st.active_dialog.clone())), None);

    // 真实进程插件（若本机已安装）经 HostLibraryBackend RPC 返回有效结果，无死锁、无“宿主图库服务尚未接入”
    let real_card = dispatch_event_json(
        "pitta.recognition.workbench",
        "recognition_card",
        r#"{"type":"click","id":"card_open_species_correct"}"#,
    );
    assert_eq!(real_card.get("ok").and_then(JsonValue::as_bool), Some(true), "real_card={real_card}");
    assert!(real_card.get("node").is_some(), "real_card={real_card}");

    // 权限拒绝：workbench 没有 photo.delete，不能 TrashPaths
    let trash_effs = effects_for_event(
        wb_spec,
        "subject_review",
        &UiEvent::Click {
            id: "trash_selected".to_owned(),
        },
    );
    let denied = with_store(|s| apply_checked_effects(wb_spec.legacy_id, &wb_perms, &trash_effs, s));
    assert!(denied.is_err(), "expected permission error for trash_selected");

    // 权限通过与直接 store 副作用验证
    let store = store_with_subject();
    let res = apply_checked_effects(
        "pitta.recognition.workbench",
        &[PluginPermission::PhotoRead, PluginPermission::PhotoWriteMetadata],
        &[
            HostEffect::Notify {
                message: "ok".to_owned(),
                is_error: false,
            },
            HostEffect::SetMarks {
                rel_paths: vec!["/tmp/egret.jpg".to_owned()],
                rating: Some(5),
                flag: Some("pick".to_owned()),
                color_label: None,
            },
        ],
        &store,
    );
    assert!(res.is_ok());
    store.read(|st| {
        assert_eq!(st.items[0].rating as u8, 5);
        assert_eq!(st.items[0].flag, Some(photo_domain::Flag::Pick));
    });

    let err = apply_checked_effects(
        "pitta.bundled.birding-atlas",
        &[PluginPermission::UiPanel, PluginPermission::PhotoRead],
        &[HostEffect::SetMarks {
            rel_paths: vec![],
            rating: Some(3),
            flag: None,
            color_label: None,
        }],
        &store,
    );
    assert!(err.is_err());

    // 非法 JSON 事件被拦截
    let bad = dispatch_event_json("pitta.recognition.workbench", "quick_identify", "{bad");
    assert_eq!(bad.get("ok").and_then(JsonValue::as_bool), Some(false));
}

#[test]
fn test_recognition_state_and_mutate_subject_and_quick_identify() {
    let store = store_with_subject();
    let rs = store.read(recognition_state_of);
    assert_eq!(rs.get("subjectCount").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(rs.get("modelsLoaded").and_then(JsonValue::as_bool), Some(false));
    assert_eq!(rs.get("needsReviewCount").and_then(JsonValue::as_u64), Some(1));
    assert!(rs.get("providers").and_then(JsonValue::as_array).unwrap().len() >= 4);

    // correct by candidateIndex
    let corr = mutate_subject_on(&store, r#"{"action":"correct","candidateIndex":1}"#);
    assert_eq!(corr.get("ok").and_then(JsonValue::as_bool), Some(true));
    store.read(|st| {
        assert_eq!(st.items[0].taxon_name.as_deref(), Some("大白鹭"));
        assert!(st.items[0].subjects[0].verified);
    });

    // confirm
    let conf = mutate_subject_on(&store, r#"{"action":"confirm","subjectIndex":0}"#);
    assert_eq!(conf.get("ok").and_then(JsonValue::as_bool), Some(true));

    // delete (force)
    let del = mutate_subject_on(&store, r#"{"action":"delete","subjectIndex":0,"force":true}"#);
    assert_eq!(del.get("ok").and_then(JsonValue::as_bool), Some(true));
    store.read(|st| assert!(st.items[0].subjects.is_empty()));

    // quickIdentify 禁用识别插件时优雅降级为 no_model
    let qi = store.read(|st| {
        let mut isolated = State::new();
        isolated.persist_config = false;
        isolated.app_config = st.config().clone();
        isolated.app_config.plugins.disabled.insert("pitta.detector.bird".into());
        isolated.app_config.plugins.disabled.insert("pitta.detector.general".into());
        isolated.app_config.plugins.disabled.insert("pitta.classifier.birdtrace".into());
        isolated.app_config.plugins.disabled.insert("pitta.classifier.bioclip25".into());
        isolated.app_config.plugins.disabled.insert("pitta.audio.birdnet-v24".into());
        quick_identify_on(&isolated, r#"{"relPath":"egret.jpg"}"#)
    });
    assert_eq!(qi.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(qi.get("status").and_then(JsonValue::as_str), Some("no_model"));
    assert_eq!(qi.get("candidates").and_then(JsonValue::as_array).unwrap().len(), 0);
}

#[test]
fn test_catalog_search_clamps_limit_and_matches() {
    let clamped_low = catalog_search_json("", 0.0);
    assert_eq!(clamped_low.get("limit").and_then(JsonValue::as_u64), Some(1));
    assert_eq!(clamped_low.get("items").and_then(JsonValue::as_array).unwrap().len(), 1);

    let clamped_high = catalog_search_json("", 999.0);
    assert_eq!(clamped_high.get("limit").and_then(JsonValue::as_u64), Some(50));

    let found = catalog_search_json("丹顶鹤", 10.0);
    let items = found.get("items").and_then(JsonValue::as_array).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].get("latinName").and_then(JsonValue::as_str), Some("Grus japonensis"));
    assert_eq!(items[0].get("protection").and_then(JsonValue::as_str), Some("I"));

    let empty = catalog_search_json("不存在的鸟种xyz", 10.0);
    assert!(empty.get("items").and_then(JsonValue::as_array).unwrap().is_empty());
}

#[test]
fn test_state_parse_command_recognizes_plugin_commands() {
    let lp = crate::state::parse_command(r#"{"kind":"ListPlugins"}"#).unwrap_err();
    assert!(!lp.starts_with("未支持的命令"), "unexpected error: {lp}");

    let ps = crate::state::parse_command(r#"{"kind":"PluginSlot"}"#).unwrap_err();
    assert!(!ps.starts_with("未支持的命令"), "unexpected error: {ps}");

    let lp_res = crate::state::StateApi::dispatch(r#"{"kind":"ListPlugins"}"#.to_owned());
    assert_eq!(lp_res.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(lp_res.get("plugins").and_then(JsonValue::as_array).unwrap().len(), 22);

    let ps_probe = crate::state::StateApi::dispatch(r#"{"kind":"PluginSlot"}"#.to_owned());
    assert_eq!(ps_probe.get("ok").and_then(JsonValue::as_bool), Some(false));
    let err = ps_probe.get("error").and_then(JsonValue::as_str).unwrap();
    assert!(!err.starts_with("未支持的命令"), "unexpected probe error: {err}");

    let ps_ok = crate::state::StateApi::dispatch(
        r#"{"kind":"PluginSlot","pluginId":"pitta.recognition.workbench","slotId":"recognition_card"}"#
            .to_owned(),
    );
    assert_eq!(ps_ok.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert!(ps_ok.get("node").is_some());
}

#[test]
fn test_catalog_search_pinyin_and_installed_flag() {
    // Fallback supports pinyin initials when CatalogDb is absent.
    let pinyin = catalog_search_with_db(None, "ddh", 10.0);
    assert_eq!(pinyin["source"].as_str(), Some("builtin"));
    let items = pinyin["items"].as_array().unwrap();
    assert!(
        items.iter().any(|r| r["cnName"].as_str() == Some("丹顶鹤")),
        "expected 丹顶鹤 for pinyin 'ddh', got {items:?}"
    );

    // In-memory empty CatalogDb merges multi-kingdom zh_names/builtin index cleanly,
    // and returns empty array for non-existent query.
    let mem = CatalogDb::open_in_memory().unwrap();
    let db_res = catalog_search_with_db(Some(&mem), "alcedo", 10.0);
    assert_eq!(db_res["source"].as_str(), Some("catalog_db"));
    assert!(
        db_res["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["latinName"].as_str() == Some("Alcedo atthis"))
    );
    let db_none = catalog_search_with_db(Some(&mem), "nonexistent_species_zzz", 10.0);
    assert!(db_none["items"].as_array().unwrap().is_empty());

    // list_json exposes `installed` boolean on every summary entry.
    let listed = list_json();
    let plugins = listed["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 22);
    assert!(plugins.iter().all(|p| p["installed"].is_boolean()));
    let trip = plugins
        .iter()
        .find(|p| p["id"].as_str() == Some("com.pitta.ext.trip-checklist"))
        .expect("trip-checklist catalog entry");
    assert_eq!(trip["legacyId"].as_str(), Some("pitta.bundled.trip-checklist"));
    assert_eq!(trip["builtin"].as_bool(), Some(true));
    assert_eq!(trip["installed"].as_bool(), Some(true));
    let sem = plugins
        .iter()
        .find(|p| p["id"].as_str() == Some("com.pitta.ext.semantic-vlm"))
        .expect("semantic-vlm catalog entry");
    assert_eq!(sem["legacyId"].as_str(), Some("pitta.bundled.semantic-vlm"));
    assert_eq!(sem["builtin"].as_bool(), Some(true));
    assert_eq!(sem["installed"].as_bool(), Some(true));

    let denoise = plugins
        .iter()
        .find(|p| p["id"].as_str() == Some("com.pitta.ext.denoise-studio"))
        .expect("denoise-studio catalog entry");
    assert_eq!(denoise["legacyId"].as_str(), Some("pitta.bundled.denoise-studio"));
    assert_eq!(denoise["category"].as_str(), Some("enhance"));
    assert_eq!(denoise["builtin"].as_bool(), Some(true));
    assert_eq!(denoise["installed"].as_bool(), Some(true));
}

#[test]
fn test_plugin_market_lifecycle_apis() {
    let remote = refresh_remote_json(None);
    assert_eq!(remote["ok"].as_bool(), Some(true));
    assert_eq!(remote["offline"].as_bool(), Some(true));
    assert!(remote["items"].as_array().is_some_and(|a| !a.is_empty()));

    let unreachable = refresh_remote_json(Some("http://127.0.0.1:1/registry.json"));
    assert_eq!(unreachable["ok"].as_bool(), Some(true));
    assert_eq!(unreachable["source"].as_str(), Some("builtin_fallback"));
    assert!(unreachable["message"].as_str().is_some());

    let bundles = bundles_json();
    assert_eq!(bundles["ok"].as_bool(), Some(true));
    assert!(bundles["bundles"].as_array().is_some_and(|a| a.len() >= 3));

    let empty_install = install_local_json("");
    assert_eq!(empty_install["ok"].as_bool(), Some(false));
    let missing_install = install_local_json(r#"{"path":"/nonexistent/pitta-plugin.pp"}"#);
    assert_eq!(missing_install["ok"].as_bool(), Some(false));

    let verify_missing = verify_plugin_json("pitta.unknown.missing");
    assert_eq!(verify_missing["ok"].as_bool(), Some(false));

    let rollback_missing = rollback_plugin_json("pitta.unknown.missing");
    assert_eq!(rollback_missing["ok"].as_bool(), Some(false));

    let uninstall_missing = uninstall_plugin_json("pitta.unknown.missing");
    assert_eq!(uninstall_missing["ok"].as_bool(), Some(false));

    let store = store_with_subject();
    let released = store.read(release_inference_memory_on);
    assert_eq!(released["ok"].as_bool(), Some(true));
    assert!(released["released"].is_boolean());
    assert!(released["message"].as_str().is_some());
}

#[test]
fn test_builtin_birding_plugins_render_without_external_binaries() {
    with_plugin_state(|st| {
        st.manager = Some(PluginManager {
            env_dir: None,
            user_dir: None,
            data_root: None,
            config: Default::default(),
            has_global_history: false,
            registry: Default::default(),
        });
        st.runtime = None;
        st.registered_executors.clear();
        st.enabled.clear();
        st.circuits.clear();
    });

    let listed = list_json();
    let arr = listed["plugins"].as_array().unwrap();
    let atlas = arr.iter().find(|p| p["legacyId"] == "pitta.bundled.birding-atlas").unwrap();
    assert_eq!(atlas["builtin"].as_bool(), Some(true));
    assert_eq!(atlas["installed"].as_bool(), Some(true));
    assert_eq!(atlas["origin"].as_str(), Some("builtin"));
    assert_eq!(atlas["overridden"].as_bool(), Some(false));

    for (id, slot) in [
        ("com.pitta.ext.recognition-workbench", "quick_identify"),
        ("com.pitta.ext.birding-atlas", "species_atlas"),
        ("com.pitta.ext.footprint-map", "map"),
        ("com.pitta.ext.multimodal-media", "media_info"),
        ("com.pitta.ext.semantic-vlm", "settings"),
        ("com.pitta.ext.denoise-studio", "denoise"),
        ("com.pitta.ext.birding-records", "records.export.dialog"),
        ("com.pitta.ext.ebird-sync", "ebird"),
        ("com.pitta.ext.birdreport-sync", "birdreport"),
        ("com.pitta.ext.bird-pose-tagger", "pose_in_flight"),
    ] {
        let rendered = render_slot_json(id, slot);
        assert_eq!(rendered["ok"].as_bool(), Some(true), "failed {id}/{slot}: {rendered}");
        assert_eq!(rendered["runtime"].as_str(), Some("builtin"), "wrong runtime {id}/{slot}");
        assert!(rendered["node"].is_object(), "missing UiNode tree for {id}/{slot}");
    }

    // Disabling a built-in returns disabled error.
    let dis = set_enabled_json("com.pitta.ext.birding-atlas", false);
    assert_eq!(dis["ok"].as_bool(), Some(true));
    let denied = render_slot_json("com.pitta.ext.birding-atlas", "species_atlas");
    assert_eq!(denied["ok"].as_bool(), Some(false));
    assert!(denied["error"].as_str().unwrap().contains("禁用"));
    let _ = set_enabled_json("com.pitta.ext.birding-atlas", true);
}

#[cfg(unix)]
#[test]
fn test_external_override_and_dynamic_third_party_plugin() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = std::env::temp_dir().join(format!("pitta-ext-override-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);

    let write_fake_plugin = |id: &str, version: &str, slot: &str, label: &str| {
        let dir = tmp.join(id);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let bin = dir.join("bin/plugin.py");
        let script = format!(
            r#"#!/usr/bin/env python3
import sys, json, struct, os, socket
sock_path = os.environ.get("PITTA_SOCKET")
token = os.environ.get("PITTA_TOKEN")
if not sock_path:
    sys.exit(1)
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
def recv_msg():
    hdr = b""
    while len(hdr) < 4:
        chunk = s.recv(4 - len(hdr))
        if not chunk: return None
        hdr += chunk
    n = struct.unpack(">I", hdr)[0]
    buf = b""
    while len(buf) < n:
        chunk = s.recv(n - len(buf))
        if not chunk: return None
        buf += chunk
    return json.loads(buf.decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    s.sendall(struct.pack(">I", len(data)) + data)
if token:
    send_msg({{"jsonrpc":"2.0","id":0,"method":"pitta.handshake","params":{{"token":token}}}})
    recv_msg()
while True:
    msg = recv_msg()
    if msg is None: break
    method = msg.get("method")
    rid = msg.get("id")
    if method == "initialize":
        send_msg({{"jsonrpc":"2.0","id":rid,"result":{{"protocolVersion":2,"name":"{id}","methods":["initialize","ui.render","ui.event"]}}}})
    elif method in ("ui.render", "ui.event"):
        send_msg({{"jsonrpc":"2.0","id":rid,"result":{{"tree":{{"type":"text","value":"{label}","style":"body","tone":"primary"}},"effects":[]}}}})
    else:
        send_msg({{"jsonrpc":"2.0","id":rid,"result":{{}}}})
"#
        );
        std::fs::write(&bin, script).unwrap();
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();
        let manifest = format!(
            r#"schema = 1
id = "{id}"
name = "{label}"
version = "{version}"
category = "view"
vendor = "Test Vendor"
summary = "test plugin"
pitta_version = ">=0.1.0, <2.0.0"
license = "MIT"
commercial_ok = true
estimated_ram_mb = 0
targets = ["desktop"]
permissions = ["ui.panel"]
files = []

[process]
command = "bin/plugin.py"
args = []

[[extensions]]
point = "ui.center_view"
driver = "process"
priority = 100
slot_id = "{slot}"
view_id = "{slot}"
title = "{label}"
"#
        );
        std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    };

    write_fake_plugin("pitta.bundled.birding-atlas", "9.9.9", "species_atlas", "外部覆盖名录");
    write_fake_plugin("com.thirdparty.custom-demo", "1.2.3", "custom_slot", "第三方自定义插件");

    let mut cfg = photo_config::PluginsConfig::default();
    cfg.birding_workflow = photo_config::BirdingWorkflowMode::Enabled;
    let mgr = PluginManager::from_dirs(Some(tmp.clone()), None, None, cfg, true);
    with_plugin_state(|st| {
        st.manager = Some(mgr);
        st.runtime = None;
        st.registered_executors.clear();
        st.enabled.clear();
        st.circuits.clear();
        st.host_service_fallback.clear();
    });

    let listed = list_json();
    let arr = listed["plugins"].as_array().unwrap();
    let atlas = arr.iter().find(|p| p["legacyId"] == "pitta.bundled.birding-atlas").unwrap();
    assert_eq!(atlas["overridden"].as_bool(), Some(true));
    assert_eq!(atlas["origin"].as_str(), Some("external_override"));
    assert_eq!(atlas["overriddenOrigin"].as_str(), Some("env_override"));
    assert_eq!(atlas["overriddenVersion"].as_str(), Some("9.9.9"));

    let custom = arr.iter().find(|p| p["id"] == "com.thirdparty.custom-demo").unwrap();
    assert_eq!(custom["builtin"].as_bool(), Some(false));
    assert_eq!(custom["origin"].as_str(), Some("external"));

    let atlas_res = render_slot_json("com.pitta.ext.birding-atlas", "species_atlas");
    assert_eq!(atlas_res["ok"].as_bool(), Some(true), "{atlas_res}");
    assert_eq!(atlas_res["origin"].as_str(), Some("external_override"));
    assert_eq!(atlas_res["node"]["value"].as_str(), Some("外部覆盖名录"));

    let custom_res = render_slot_json("com.thirdparty.custom-demo", "custom_slot");
    assert_eq!(custom_res["ok"].as_bool(), Some(true), "{custom_res}");
    assert_eq!(custom_res["node"]["value"].as_str(), Some("第三方自定义插件"));

    let ev_res = dispatch_event_json("com.thirdparty.custom-demo", "custom_slot", r#"{"type":"mount"}"#);
    assert_eq!(ev_res["ok"].as_bool(), Some(true), "{ev_res}");

    let dis = set_enabled_json("com.thirdparty.custom-demo", false);
    assert_eq!(dis["ok"].as_bool(), Some(true));
    assert_eq!(render_slot_json("com.thirdparty.custom-demo", "custom_slot")["ok"].as_bool(), Some(false));
    assert_eq!(reset_circuit_json("com.thirdparty.custom-demo", "custom_slot")["ok"].as_bool(), Some(true));

    // Legacy pre-0.3.0 external process copies (e.g. GPUI 0.2.0 birding-atlas 0.2.0 / workbench 1.0.0)
    // must NOT override 0.3.0/1.1.0 built-in plugins or inject duplicate PreviewBottomHud actions.
    write_fake_plugin("pitta.bundled.birding-atlas", "0.2.0", "species_atlas", "旧版外部名录");
    write_fake_plugin("pitta.recognition.workbench", "1.0.0", "recognition_card", "旧版工作台");
    let mut cfg2 = photo_config::PluginsConfig::default();
    cfg2.birding_workflow = photo_config::BirdingWorkflowMode::Enabled;
    let mgr2 = PluginManager::from_dirs(Some(tmp.clone()), None, None, cfg2, true);
    with_plugin_state(|st| {
        st.manager = Some(mgr2);
        st.runtime = None;
        st.registered_executors.clear();
        st.enabled.clear();
        st.circuits.clear();
        st.host_service_fallback.clear();
    });
    let listed2 = list_json();
    let arr2 = listed2["plugins"].as_array().unwrap();
    let atlas2 = arr2.iter().find(|p| p["legacyId"] == "pitta.bundled.birding-atlas").unwrap();
    assert_eq!(atlas2["overridden"].as_bool(), Some(false));
    assert_eq!(atlas2["origin"].as_str(), Some("builtin"));
    let wb2 = arr2.iter().find(|p| p["legacyId"] == "pitta.recognition.workbench").unwrap();
    assert_eq!(wb2["overridden"].as_bool(), Some(false));
    assert_eq!(wb2["origin"].as_str(), Some("builtin"));
    let wb_res = render_slot_json("com.pitta.ext.recognition-workbench", "recognition_card");
    assert_eq!(wb_res["ok"].as_bool(), Some(true), "{wb_res}");
    assert_eq!(wb_res["origin"].as_str(), Some("builtin"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_trash_paths_effect_sets_pending_plugin_trash() {
    let tmp = std::env::temp_dir().join(format!(
        "pitta-trash-valid-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let a = tmp.join("a.jpg");
    let b = tmp.join("b.jpg");
    std::fs::write(&a, b"a").unwrap();
    std::fs::write(&b, b"b").unwrap();

    let store = store_with_subject();
    store.apply(|s| {
        s.current_dir = Some(tmp.clone());
        ((), pitta_state::Applied::none())
    });
    let res = apply_checked_effects(
        "com.pitta.ext.duplicates",
        &[PluginPermission::PhotoDelete],
        &[HostEffect::TrashPaths {
            rel_paths: vec!["a.jpg".to_owned(), "b.jpg".to_owned()],
        }],
        &store,
    );
    assert!(res.is_ok(), "expected valid relative paths to succeed: {res:?}");
    store.read(|s| {
        let pending = s.pending_plugin_trash.as_ref().expect("pending_plugin_trash set");
        assert_eq!(pending.plugin_id, "com.pitta.ext.duplicates");
        assert_eq!(pending.paths.len(), 2);
        assert!(matches!(s.active_dialog, Some(ActiveDialog::PluginTrashConfirm)));
    });
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_trash_paths_rejects_absolute_and_parent_traversal() {
    let tmp = std::env::temp_dir().join(format!(
        "pitta-trash-sec-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let store = store_with_subject();
    store.apply(|s| {
        s.current_dir = Some(tmp.clone());
        ((), pitta_state::Applied::none())
    });

    let abs_res = apply_checked_effects(
        "com.pitta.ext.duplicates",
        &[PluginPermission::PhotoDelete],
        &[HostEffect::TrashPaths {
            rel_paths: vec!["ok.jpg".to_owned(), "/etc/passwd".to_owned()],
        }],
        &store,
    );
    assert!(abs_res.is_err(), "absolute path must be rejected");
    store.read(|s| assert!(s.pending_plugin_trash.is_none(), "entire batch must be rejected"));

    let trav_res = apply_checked_effects(
        "com.pitta.ext.duplicates",
        &[PluginPermission::PhotoDelete],
        &[HostEffect::TrashPaths {
            rel_paths: vec!["ok.jpg".to_owned(), "../secret.jpg".to_owned()],
        }],
        &store,
    );
    assert!(trav_res.is_err(), "../ traversal must be rejected");
    store.read(|s| assert!(s.pending_plugin_trash.is_none(), "entire batch must be rejected"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_set_marks_honors_rel_paths_and_extended_effects() {
    let tmp = std::env::temp_dir().join(format!(
        "pitta-effects-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let p0 = tmp.join("first.jpg");
    let p1 = tmp.join("second.jpg");
    std::fs::write(&p0, b"0").unwrap();
    std::fs::write(&p1, b"1").unwrap();

    let make_meta = |path: &std::path::Path, base: &str| {
        CaptureMeta::from_capture(
            &Capture {
                base_name: base.to_owned(),
                source_files: vec![SourceFile {
                    path: path.to_path_buf(),
                    format: ImageFormat::Jpeg,
                    file_size: Some(1),
                }],
                primary_index: 0,
            },
            0,
        )
    };
    let mut st = State::new();
    st.persist_config = false;
    st.current_dir = Some(tmp.clone());
    st.items = vec![make_meta(&p0, "first"), make_meta(&p1, "second")];
    st.recompute_pipeline();
    st.select_single(0);
    let store = StateStore::new(st);

    let perms = [
        PluginPermission::UiPanel,
        PluginPermission::PhotoRead,
        PluginPermission::PhotoWriteMetadata,
    ];
    let res = apply_checked_effects(
        "pitta.recognition.workbench",
        &perms,
        &[
            HostEffect::SetMarks {
                rel_paths: vec!["second.jpg".to_owned()],
                rating: Some(4),
                flag: Some("pick".to_owned()),
                color_label: Some("green".to_owned()),
            },
            HostEffect::UpdateKeywords {
                rel_paths: vec!["second.jpg".to_owned()],
                add: vec!["飞版".to_owned()],
                remove: vec![],
            },
            HostEffect::OpenCenterView {
                slot_id: "species_atlas".to_owned(),
            },
            HostEffect::OpenToolWindow {
                slot_id: "subject_review".to_owned(),
                placement: "right".to_owned(),
            },
            HostEffect::JumpToPhoto {
                folder: tmp.to_string_lossy().to_string(),
                rel_path: "second.jpg".to_owned(),
            },
            HostEffect::SetSetting {
                key: "test_key".to_owned(),
                value: serde_json::json!("hello"),
            },
            HostEffect::ClosePopover,
        ],
        &store,
    );
    assert!(res.is_ok(), "effects failed: {res:?}");
    let arr = res.unwrap();
    assert_eq!(arr.len(), 7);
    store.read(|s| {
        // Only second.jpg should be marked, NOT first.jpg!
        assert_eq!(s.items[0].rating as u8, 0);
        assert_eq!(s.items[1].rating as u8, 4);
        assert_eq!(s.items[1].flag, Some(photo_domain::Flag::Pick));
        assert_eq!(s.items[1].color_label, photo_domain::ColorLabel::Green);
        assert!(s.items[1].keywords.contains(&"飞版".to_owned()));
        assert_eq!(
            s.active_plugin_tool_windows.right.as_deref(),
            Some("pitta.recognition.workbench::subject_review")
        );
        assert!(s.active_plugin_center_view.is_none()); // cleared by JumpToPhoto
        assert_eq!(s.selected_indices, vec![1]);
        assert!(s.active_plugin_popover.is_none());
    });
    assert_eq!(
        settings_get_json("pitta.recognition.workbench", "test_key")["value"].as_str(),
        Some("hello")
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_dispatch_event_consumes_pending_host_actions() {
    use photo_plugin::HostLibraryBackend as _;
    let _guard = crate::host_library::test_snapshot_lock();
    crate::host_library::ensure_registered();
    with_store(|store| {
        store.read(|s| crate::host_library::sync_snapshot_from_state(s));
    });
    let _ = crate::host_library::NativeLibraryBackend
        .recognition_set_config(&serde_json::json!({ "recognition_country": "DE" }))
        .expect("queued");
    let resp = dispatch_event_json(
        "pitta.recognition.workbench",
        "recognition_card",
        r#"{"type":"mount"}"#,
    );
    assert_eq!(resp["ok"].as_bool(), Some(true), "{resp}");
    with_store(|store| {
        store.read(|s| assert_eq!(s.app_config.recognition_country, "DE"));
    });
}

#[test]
fn test_resolve_image_source_variants() {
    let b64 = resolve_image_source_json("pitta.recognition.workbench", "base64_png", "iVBORw0KGgo=");
    assert_eq!(b64["ok"].as_bool(), Some(true));
    assert_eq!(b64["src"].as_str(), Some("data:image/png;base64,iVBORw0KGgo="));

    let bad_b64 = resolve_image_source_json("pitta.recognition.workbench", "base64_png", "  ");
    assert_eq!(bad_b64["ok"].as_bool(), Some(false));

    let bad_thumb = resolve_image_source_json("pitta.recognition.workbench", "photo_thumbnail", "../x.png");
    assert_eq!(bad_thumb["ok"].as_bool(), Some(false));

    let tmp = std::env::temp_dir().join(format!(
        "pitta-img-src-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let pdir = tmp.join("com.test.asset-plugin");
    std::fs::create_dir_all(pdir.join("assets")).unwrap();
    let img = pdir.join("assets/icon.png");
    image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30])).save(&img).unwrap();
    std::fs::write(
        pdir.join("plugin.toml"),
        r#"schema = 1
id = "com.test.asset-plugin"
name = "Asset Test"
version = "1.0.0"
category = "view"
pitta_version = ">=0.1.0, <2.0.0"
license = "MIT"
commercial_ok = true
permissions = ["ui.panel"]

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
"#,
    )
    .unwrap();
    let mgr = PluginManager::from_dirs(Some(tmp.clone()), None, None, Default::default(), true);
    with_plugin_state(|st| st.manager = Some(mgr));

    let asset_ok = resolve_image_source_json("com.test.asset-plugin", "plugin_asset", "assets/icon.png");
    assert_eq!(asset_ok["ok"].as_bool(), Some(true), "{asset_ok}");
    assert!(asset_ok["src"].as_str().is_some_and(|s| s.starts_with("data:image/png;base64,")));

    let asset_trav = resolve_image_source_json("com.test.asset-plugin", "plugin_asset", "../secret.png");
    assert_eq!(asset_trav["ok"].as_bool(), Some(false));

    let _guard = crate::host_library::test_snapshot_lock();
    let photo_path = tmp.join("bird.png");
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 100, 50])).save(&photo_path).unwrap();
    let mut s = State::new();
    s.persist_config = false;
    s.current_dir = Some(tmp.clone());
    s.items = vec![CaptureMeta::from_capture(
        &Capture {
            base_name: "bird".to_owned(),
            source_files: vec![SourceFile {
                path: photo_path,
                format: ImageFormat::Png,
                file_size: Some(10),
            }],
            primary_index: 0,
        },
        0,
    )];
    s.recompute_pipeline();
    crate::host_library::sync_snapshot_from_state(&s);
    let thumb_ok = resolve_image_source_json("com.test.asset-plugin", "photo_thumbnail", "bird.png");
    assert_eq!(thumb_ok["ok"].as_bool(), Some(true), "{thumb_ok}");
    assert!(thumb_ok["src"].as_str().is_some_and(|s| s.starts_with("data:image/png;base64,")));

    let _ = std::fs::remove_dir_all(&tmp);
}

/// 无外部依赖的最小 Stored ZIP 构建器，用于单测 `.ppb` 套装安装。
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for &(name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let nb = name.as_bytes();
        let nl = nb.len() as u16;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nl.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(data);

        cd.extend_from_slice(b"PK\x01\x02");
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&nl.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(nb);
    }
    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn test_install_local_ppb_bundle_and_evict_runtime() {
    let tmp = std::env::temp_dir().join(format!(
        "pitta-ppb-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let user_dir = tmp.join("user");
    let src_dir = tmp.join("src_plugin");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(
        src_dir.join("plugin.toml"),
        r#"schema = 1
id = "com.test.ppb-item"
name = "PPB Item"
version = "1.0.0"
category = "view"
pitta_version = ">=0.1.0, <2.0.0"
license = "MIT"
commercial_ok = true
permissions = ["ui.panel"]

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
"#,
    )
    .unwrap();
    let pp_path = tmp.join("item.pp");
    photo_plugin::installer::create_plugin_archive(&src_dir, &pp_path).unwrap();
    let pp_bytes = std::fs::read(&pp_path).unwrap();

    let ppb_manifest = br#"schema = 1
id = "com.test.suite"
name = "Test Suite"
version = "1.0.0"
plugins = ["com.test.ppb-item"]
"#;
    let ppb_bytes = build_stored_zip(&[
        ("ppb.toml", ppb_manifest),
        ("plugins/item.pp", &pp_bytes),
    ]);
    let ppb_path = tmp.join("suite.ppb");
    std::fs::write(&ppb_path, ppb_bytes).unwrap();

    let mgr = PluginManager::from_dirs(None, Some(user_dir), None, Default::default(), true);
    with_plugin_state(|st| {
        st.manager = Some(mgr);
        st.registered_executors.insert("com.test.ppb-item".to_owned(), true);
    });

    let res = install_local_json(&ppb_path.to_string_lossy());
    assert_eq!(res["ok"].as_bool(), Some(true), "{res}");
    assert_eq!(res["bundle"].as_bool(), Some(true));
    assert_eq!(res["installed"].as_array().unwrap().len(), 1);
    assert_eq!(res["id"].as_str(), Some("com.test.ppb-item"));
    with_plugin_state(|st| {
        assert!(
            !st.registered_executors.contains_key("com.test.ppb-item"),
            "evict_plugin_runtime should have cleared stale executor before overwrite"
        );
    });

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_recognition_state_active_photo_fallback_and_installed_models() {
    let mut s = State::new();
    let mut m = photo_domain::CaptureMeta::default();
    m.primary_path = "/photos/harrier.jpg".to_owned();
    m.base_name = "harrier".to_owned();
    s.items = vec![m];
    s.recompute_pipeline();
    s.selected_indices.clear();
    s.anchor_index = None;

    // Even with empty selected_indices, activePhoto falls back to display_order.first().
    let rec = recognition_state_of(&s);
    assert_eq!(rec["activePhoto"]["name"].as_str(), Some("harrier.jpg"));
    assert!(rec.get("modelsInstalled").is_some());
    assert!(rec.get("modelsInstalledCount").is_some());
    assert!(rec.get("installedModels").and_then(JsonValue::as_array).is_some());
    assert!(rec.get("modelSummary").is_some());

    // Verify installed BirdTrace plugin is surfaced with size label and summary.
    let tmp = std::env::temp_dir().join(format!("pitta-model-detect-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let bt = tmp.join("pitta.classifier.birdtrace");
    std::fs::create_dir_all(&bt).unwrap();
    std::fs::write(bt.join("model.bin"), vec![0u8; 2 * 1024 * 1024]).unwrap();
    std::fs::write(
        bt.join("plugin.toml"),
        r#"schema = 1
id = "pitta.classifier.birdtrace"
name = "BirdTrace 鸟类专精识别"
version = "1.0.0"
category = "recognition"
vendor = "Pitta"
summary = "BirdTrace"
pitta_version = ">=0.1.0, <2.0.0"
license = "MIT"
commercial_ok = true
estimated_ram_mb = 0
targets = ["desktop"]
permissions = ["photo.read"]
files = []

[process]
command = "bin/birdtrace"
args = []

[[extensions]]
point = "recognize.specialist"
driver = "process"
domains = ["Aves"]
priority = 100
"#,
    )
    .unwrap();
    let mgr = PluginManager::from_dirs(Some(tmp.clone()), None, None, Default::default(), true);
    with_plugin_state(|st| {
        st.manager = Some(mgr);
        st.enabled.clear();
    });
    let rec2 = recognition_state_of(&s);
    assert_eq!(rec2["modelsInstalled"].as_bool(), Some(true));
    assert_eq!(rec2["modelsInstalledCount"].as_u64(), Some(1));
    assert_eq!(rec2["installedModels"][0]["name"].as_str(), Some("BirdTrace"));
    assert_eq!(rec2["installedModels"][0]["sizeLabel"].as_str(), Some("2MB"));
    assert_eq!(rec2["modelSummary"].as_str(), Some("BirdTrace 2MB 就绪"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_plugin_api_menu_contributions_and_disable_filtering() {
    let tmp = std::env::temp_dir().join(format!(
        "pitta-menu-contrib-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let pdir = tmp.join("org.example.field-menu");
    std::fs::create_dir_all(&pdir).unwrap();
    std::fs::write(
        pdir.join("plugin.toml"),
        r#"schema = 1
id = "org.example.field-menu"
name = "野外菜单扩展"
version = "1.0.0"
category = "view"
pitta_version = ">=0.1.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.menu_bar"
driver = "declarative_ui"

[[menus]]
id = "field"
label = "野外"
anchor = "before:tools"
order = 5
when = "has_dir"

[[actions]]
id = "field.checklist"
label = "清单核对"
add_to_group = "MenuBarBirding"
icon = "check"
shortcut = "Ctrl+Alt+C"
anchor = "last"
priority = 20
separator_before = true

[[actions]]
id = "field.weather"
label = "天气记录"
add_to_menu = "field"
command = "open_weather"
priority = 10
separator_after = true
"#,
    )
    .unwrap();

    let mgr = PluginManager::from_dirs(Some(tmp.clone()), None, None, Default::default(), true);
    with_plugin_state(|st| {
        st.manager = Some(mgr);
        st.enabled.clear();
    });

    let res = PluginApi::menu_contributions();
    let menus = res["menus"].as_array().unwrap();
    assert_eq!(menus.len(), 1);
    assert_eq!(menus[0]["pluginId"].as_str(), Some("org.example.field-menu"));
    assert_eq!(menus[0]["id"].as_str(), Some("field"));
    assert_eq!(menus[0]["label"].as_str(), Some("野外"));
    assert_eq!(menus[0]["anchor"].as_str(), Some("before:tools"));
    assert_eq!(menus[0]["order"].as_i64(), Some(5));
    assert_eq!(menus[0]["visibleWhen"].as_str(), Some("has_dir"));
    assert_eq!(menus[0]["source"].as_str(), Some("manifest"));

    let items = res["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let bird_item = items.iter().find(|i| i["id"] == "field.checklist").unwrap();
    assert_eq!(bird_item["menuId"].as_str(), Some("birding"));
    assert_eq!(bird_item["group"].as_str(), Some("MenuBarBirding"));
    assert_eq!(bird_item["separatorBefore"].as_bool(), Some(true));
    assert_eq!(bird_item["shortcut"].as_str(), Some("Ctrl+Alt+C"));

    let custom_item = items.iter().find(|i| i["id"] == "field.weather").unwrap();
    assert_eq!(custom_item["menuId"].as_str(), Some("field"));
    assert_eq!(custom_item["command"].as_str(), Some("open_weather"));
    assert_eq!(custom_item["separatorAfter"].as_bool(), Some(true));

    // 禁用该插件后，其菜单与菜单项自动消失
    let dis = set_enabled_json("org.example.field-menu", false);
    assert_eq!(dis["ok"].as_bool(), Some(true));
    let after = PluginApi::menu_contributions();
    assert!(after["menus"].as_array().unwrap().is_empty());
    assert!(after["items"].as_array().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_plugin_api_preview_hud_and_group_actions() {
    let manifest_toml = r#"
schema = 1
id = "org.example.preview-hud-ext"
name = "预览 HUD 扩展"
version = "1.0.0"
category = "tools"
vendor = "Test"
summary = "preview hud action test"
pitta_version = ">=0.1.0, <2.0.0"
license = "MIT"
commercial_ok = true
estimated_ram_mb = 0
targets = ["desktop"]
permissions = ["ui.panel"]
files = []

[[extensions]]
point = "ui.popover"
driver = "process"
priority = 100
slot_id = "denoise_pop"

[[actions]]
id = "hud.quick_denoise"
label = "快速降噪"
icon = "sparkles"
add_to_group = "preview_bottom_hud"
priority = 10
popover_slot = "denoise_pop"

[[actions]]
id = "hud.export_card"
label = "出图卡片"
add_to_group = "PreviewBottomHud"
priority = 20
command = "open_card"
"#;
    let manifest = photo_plugin::PluginManifest::from_toml_str(manifest_toml).unwrap();
    let caps = photo_plugin::EffectiveCapabilities::from_enabled_manifests([&manifest]);
    let res = action_group_contributions_from_capabilities(
        &caps,
        photo_plugin::ActionGroupId::PreviewBottomHud,
    );
    assert_eq!(res["ok"].as_bool(), Some(true));
    assert_eq!(res["group"].as_str(), Some("PreviewBottomHud"));
    let items = res["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    // Higher priority sorts first (20 before 10)
    assert_eq!(items[0]["id"].as_str(), Some("hud.export_card"));
    assert_eq!(items[0]["command"].as_str(), Some("open_card"));
    assert_eq!(items[1]["id"].as_str(), Some("hud.quick_denoise"));
    assert_eq!(items[1]["pluginId"].as_str(), Some("org.example.preview-hud-ext"));
    assert_eq!(items[1]["popoverSlot"].as_str(), Some("denoise_pop"));

    // Invalid group returns ok: false with empty items
    let bad = PluginApi::group_actions("nonexistent_group".to_owned());
    assert_eq!(bad["ok"].as_bool(), Some(false));
    assert!(bad["items"].as_array().unwrap().is_empty());

    // Convenience preview_hud_actions returns valid structure
    let hud = PluginApi::preview_hud_actions();
    assert_eq!(hud["ok"].as_bool(), Some(true));
    assert_eq!(hud["group"].as_str(), Some("PreviewBottomHud"));
    assert!(hud["items"].is_array());
}

#[test]
fn test_empty_rel_paths_noop_and_color_label_persisted_to_folder_db() {
    let tmp = std::env::temp_dir().join(format!(
        "pitta-color-db-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let p0 = tmp.join("selected.jpg");
    let p1 = tmp.join("target.jpg");
    std::fs::write(&p0, b"0").unwrap();
    std::fs::write(&p1, b"1").unwrap();

    let db = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();
    let make_meta = |path: &std::path::Path, base: &str| {
        CaptureMeta::from_capture(
            &Capture {
                base_name: base.to_owned(),
                source_files: vec![SourceFile {
                    path: path.to_path_buf(),
                    format: ImageFormat::Jpeg,
                    file_size: Some(1),
                }],
                primary_index: 0,
            },
            0,
        )
    };
    let mut st = State::new();
    st.persist_config = false;
    st.current_dir = Some(tmp.clone());
    st.folder_db = Some(db);
    st.items = vec![make_meta(&p0, "selected"), make_meta(&p1, "target")];
    st.recompute_pipeline();
    st.select_single(0);
    let store = StateStore::new(st);

    let perms = [
        PluginPermission::PhotoRead,
        PluginPermission::PhotoWriteMetadata,
    ];
    // 空 rel_paths 必须安全 no-op，绝不篡改当前选中的 selected.jpg
    apply_checked_effects(
        "pitta.recognition.workbench",
        &perms,
        &[
            HostEffect::SetMarks {
                rel_paths: vec![],
                rating: Some(5),
                flag: Some("reject".to_owned()),
                color_label: Some("red".to_owned()),
            },
            HostEffect::UpdateKeywords {
                rel_paths: vec![],
                add: vec!["误触关键词".to_owned()],
                remove: vec![],
            },
        ],
        &store,
    )
    .unwrap();
    store.read(|s| {
        assert_eq!(s.items[0].rating as u8, 0);
        assert_eq!(s.items[0].flag, None);
        assert_eq!(s.items[0].color_label, photo_domain::ColorLabel::None);
        assert!(s.items[0].keywords.is_empty());
    });

    // 指定 rel_paths 时，color_label 必须同步写入 FolderDb
    apply_checked_effects(
        "pitta.recognition.workbench",
        &perms,
        &[HostEffect::SetMarks {
            rel_paths: vec!["target.jpg".to_owned()],
            rating: None,
            flag: None,
            color_label: Some("blue".to_owned()),
        }],
        &store,
    )
    .unwrap();
    store.read(|s| {
        assert_eq!(s.items[1].color_label, photo_domain::ColorLabel::Blue);
        let xmp = s
            .folder_db
            .as_ref()
            .unwrap()
            .get_xmp(&p1)
            .unwrap()
            .expect("xmp persisted in FolderDb");
        assert_eq!(xmp.color_label(), photo_domain::ColorLabel::Blue);
    });

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn test_mutate_subject_syncs_species_to_burst_group_preserving_bboxes() {
    let make_meta = |name: &str, dt: &str, taxon: Option<&str>, bbox: BBox| {
        let mut m = CaptureMeta::from_capture(
            &Capture {
                base_name: name.to_owned(),
                source_files: vec![SourceFile {
                    path: std::path::PathBuf::from(format!("/tmp/{name}.jpg")),
                    format: ImageFormat::Jpeg,
                    file_size: Some(100),
                }],
                primary_index: 0,
            },
            0,
        );
        m.date_taken = Some(dt.to_owned());
        m.taxon_name = taxon.map(str::to_owned);
        m.taxon_bbox = Some(bbox);
        m.subjects = vec![SubjectSummary {
            index: 0,
            display_name: taxon.unwrap_or("未识别").to_owned(),
            latin_name: String::new(),
            confidence: Some(55.0),
            bbox,
            source: SubjectSource::Auto,
            verified: false,
            failure: RecognitionFailureStage::None,
            gap_to_runner_up: None,
            candidates: vec![],
        }];
        m
    };

    let b0 = BBox::new(0.1, 0.1, 0.4, 0.4);
    let b1 = BBox::new(0.3, 0.2, 0.7, 0.6);
    let b2 = BBox::new(0.5, 0.5, 0.9, 0.9);
    let mut state = State::new();
    state.persist_config = false;
    // 前两张间隔 1 秒属同次连拍；第三张间隔 30 秒属独立照片
    state.items = vec![
        make_meta("DSC_0101", "2026:12:24 08:00:00", Some("白鹭"), b0),
        make_meta("DSC_0102", "2026:12:24 08:00:01", None, b1),
        make_meta("DSC_0103", "2026:12:24 08:00:35", Some("麻雀"), b2),
    ];
    state.recompute_pipeline();
    state.select_single(0);
    state.selected_subject_index = Some(0);
    let store = StateStore::new(state);

    let res = mutate_subject_on(
        &store,
        r#"{"action":"correct","speciesCn":"黄嘴白鹭","speciesLatin":"Egretta eulophotes"}"#,
    );
    assert_eq!(res["ok"].as_bool(), Some(true), "{res}");
    assert_eq!(res["burstSyncedCount"].as_u64(), Some(1), "{res}");

    store.read(|s| {
        assert_eq!(s.items[0].taxon_name.as_deref(), Some("黄嘴白鹭"));
        assert_eq!(s.items[1].taxon_name.as_deref(), Some("黄嘴白鹭"));
        assert!(s.items[1].human_verified);
        assert_eq!(s.items[1].subjects[0].bbox, b1, "同组连拍帧必须保留各自原 bbox");
        assert_eq!(
            s.items[2].taxon_name.as_deref(),
            Some("麻雀"),
            "非同组独立照片不得被误改"
        );
    });
}

#[test]
fn test_recognition_state_exposes_bbox_queue_pos_and_directory_species() {
    let store = store_with_subject();
    let rec = store.read(recognition_state_of);
    assert_eq!(rec["needsReviewPhotoCount"].as_u64(), Some(1));
    assert_eq!(rec["currentReviewPhotoPos"].as_u64(), Some(1));
    assert!(rec["subjects"][0]["bbox"]["x1"].is_number());
    assert!(rec["subjects"][0]["bbox"]["x2"].is_number());
    let dir_species = rec["directorySpecies"].as_array().expect("directorySpecies array");
    assert_eq!(dir_species.len(), 1);
    assert_eq!(dir_species[0]["cnName"].as_str(), Some("白鹭"));
    assert_eq!(dir_species[0]["count"].as_u64(), Some(1));
}

#[test]
fn test_mutate_subject_manual_species_on_empty_subjects_creates_full_subject() {
    let mut state = State::new();
    state.persist_config = false;
    let meta = CaptureMeta::from_capture(
        &Capture {
            base_name: "empty".to_owned(),
            source_files: vec![SourceFile {
                path: std::path::PathBuf::from("/tmp/empty.jpg"),
                format: ImageFormat::Jpeg,
                file_size: Some(123),
            }],
            primary_index: 0,
        },
        0,
    );
    state.items = vec![meta];
    state.recompute_pipeline();
    state.select_single(0);
    let store = StateStore::new(state);

    let res = mutate_subject_on(
        &store,
        r#"{"action":"correct","speciesCn":"丹顶鹤","speciesLatin":"Grus japonensis"}"#,
    );
    assert_eq!(res["ok"].as_bool(), Some(true), "{res}");
    store.read(|s| {
        assert_eq!(s.items[0].taxon_name.as_deref(), Some("丹顶鹤"));
        assert_eq!(s.items[0].subjects.len(), 1);
        assert_eq!(s.items[0].subjects[0].source, SubjectSource::Manual);
        assert!(s.items[0].subjects[0].verified);
    });
}

#[test]
fn test_uninstalled_worker_slot_does_not_claim_ready_badge() {
    with_plugin_state(|st| {
        st.manager = Some(PluginManager {
            env_dir: None,
            user_dir: None,
            data_root: None,
            config: Default::default(),
            has_global_history: false,
            registry: Default::default(),
        });
        st.runtime = None;
        st.registered_executors.clear();
    });

    let res = render_slot_json("com.pitta.ext.archive-ingest", "archive.dialog");
    assert_eq!(res["ok"].as_bool(), Some(true));
    assert_eq!(res["runtime"].as_str(), Some("not_installed"));
    assert_eq!(res["installed"].as_bool(), Some(false));
    let raw_str = res.to_string();
    assert!(
        !raw_str.contains("\"就绪\""),
        "uninstalled worker slot must never display fake 就绪 badge: {raw_str}"
    );
}

#[test]
fn test_multi_kingdom_catalog_search_and_scoped_rerecognize_contracts() {
    let mem = CatalogDb::open_in_memory().unwrap();
    for (query, expected_substr) in [
        ("蜻蜓", "蜓"),
        ("蝴蝶", "蝶"),
        ("螳螂", "螳"),
        ("天牛", "天牛"),
        ("银杏", "银杏"),
        ("荷花", "莲"),
        ("锦鲤", "锦鲤"),
        ("青蛙", "蛙"),
        ("苍鹭", "苍鹭"),
        ("Ginkgo biloba", "银杏"),
        ("yx", "银杏"),
    ] {
        let res = catalog_search_with_db(Some(&mem), query, 15.0);
        let items = res["items"].as_array().expect("items array");
        assert!(
            !items.is_empty(),
            "expected multi-kingdom matches for {query:?}, got empty"
        );
        assert!(
            items.iter().any(|r| {
                r["cnName"]
                    .as_str()
                    .is_some_and(|s| s.contains(expected_substr))
            }),
            "query {query:?} expected cnName containing {expected_substr:?}, got {items:?}"
        );
    }

    // Verify recognition_state_of exposes hasBirdTrace / hasBioClip / subject backend
    let tmp = std::env::temp_dir().join(format!(
        "pitta-rec-backend-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let fdb = photo_engine::folder_db::FolderDb::open_in_dir(&tmp).unwrap();
    let rec_row = photo_domain::Recognition {
        status: photo_domain::RecognitionStatus::Confirmed,
        taxon: photo_domain::TaxonMatch::custom("银杏", Some("Ginkgo biloba")),
        confidence: Some(91.5),
        subjects: vec![photo_domain::SubjectRecognition {
            index: 0,
            bbox: BBox::new(0.1, 0.1, 0.9, 0.9),
            taxon: photo_domain::TaxonMatch::custom("银杏", Some("Ginkgo biloba")),
            class_index: None,
            confidence: Some(91.5),
            candidates: Vec::new(),
            failure: RecognitionFailureStage::None,
            source: SubjectSource::Auto,
            verified: false,
            backend: Some("pitta.classifier.bioclip25".to_owned()),
        }],
        ..Default::default()
    };
    fdb.upsert_recognition("ginkgo.jpg", &rec_row).unwrap();

    let mut st = State::new();
    st.persist_config = false;
    st.current_dir = Some(tmp.clone());
    st.folder_db = Some(fdb);
    let mut meta = CaptureMeta::from_capture(
        &Capture {
            base_name: "ginkgo".to_owned(),
            source_files: vec![SourceFile {
                path: tmp.join("ginkgo.jpg"),
                format: ImageFormat::Jpeg,
                file_size: Some(123),
            }],
            primary_index: 0,
        },
        0,
    );
    meta.enrich_with_recognition(&rec_row);
    st.items = vec![meta];
    st.recompute_pipeline();
    st.select_single(0);
    st.app_config.plugins.disabled.insert("pitta.detector.bird".into());
    st.app_config.plugins.disabled.insert("pitta.detector.general".into());
    st.app_config.plugins.disabled.insert("pitta.classifier.birdtrace".into());
    st.app_config.plugins.disabled.insert("pitta.classifier.bioclip25".into());
    st.app_config.plugins.disabled.insert("pitta.audio.birdnet-v24".into());
    let orig_mode = st.app_config.recognition_classifier_mode;
    let orig_country = st.app_config.recognition_country.clone();
    let store = StateStore::new(st);

    let snap = store.read(recognition_state_of);
    assert!(snap["hasBirdTrace"].is_boolean());
    assert!(snap["hasBioClip"].is_boolean());
    assert_eq!(
        snap["subjects"][0]["backend"].as_str(),
        Some("pitta.classifier.bioclip25")
    );

    // re_recognize_photo_on validates mode & model state without mutating saved app_config
    let bad_mode = re_recognize_photo_on(&store, None, None, r#"{"classifierMode":"unknown"}"#);
    assert_eq!(bad_mode["ok"].as_bool(), Some(false));
    assert_eq!(bad_mode["status"].as_str(), Some("invalid_mode"));

    let no_model = re_recognize_photo_on(
        &store,
        None,
        None,
        r#"{"classifierMode":"all_species","country":"GLOBAL"}"#,
    );
    assert_eq!(no_model["ok"].as_bool(), Some(true));
    assert_eq!(no_model["started"].as_bool(), Some(false));
    assert_eq!(no_model["effectiveClassifierMode"].as_str(), Some("all_species"));
    store.read(|s| {
        assert_eq!(s.app_config.recognition_classifier_mode, orig_mode);
        assert_eq!(s.app_config.recognition_country, orig_country);
    });

    // quick_identify_on exposes classifier caps, effectiveClassifierMode & effectiveRegion
    let qi = store.read(|s| {
        quick_identify_on(
            s,
            r#"{"classifierMode":"all_species","country":"GLOBAL","bbox":[0.1,0.2,0.7,0.8]}"#,
        )
    });
    assert_eq!(qi["ok"].as_bool(), Some(true));
    assert_eq!(qi["status"].as_str(), Some("no_model"));
    assert_eq!(qi["effectiveClassifierMode"].as_str(), Some("all_species"));
    assert_eq!(qi["effectiveRegion"].as_str(), Some("全球"));
    assert_eq!(qi["hasBirdTrace"].as_bool(), Some(false));
    assert_eq!(qi["hasBioClip"].as_bool(), Some(false));
    assert!(
        qi["message"]
            .as_str()
            .is_some_and(|m| m.contains("BioCLIP"))
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
