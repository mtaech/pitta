//! 插件宿主运行态、启停切换、命名空间隔离设置/存储及图片源解析。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, OnceLock, RwLock};
use std::time::Duration;

use nsh_core::JsonValue;
use photo_plugin::{InstalledPlugin, PluginManager, PluginRuntime, ProcessExecutor};
use pitta_state::StateStore;

use crate::state::with_store;

/// 跨线程共享的常驻推理实例句柄槽位（均为 `Send + Sync` `Arc`，可在 `StateStore` 锁外或后台下载线程安全释放）。
#[derive(Clone)]
pub(super) struct ResidentInferenceHandles {
    pub recognizer: pitta_state::state::SharedRecognizer,
    pub recognizer_resident: Arc<AtomicBool>,
    pub tagger_engine: Arc<parking_lot::Mutex<Option<pitta_state::state::SharedImageTagger>>>,
    pub image_denoiser: Arc<parking_lot::Mutex<Option<pitta_state::state::SharedImageDenoiser>>>,
    pub image_upscaler: Arc<parking_lot::Mutex<Option<pitta_state::state::SharedImageUpscaler>>>,
    pub audio_recognizer: Arc<parking_lot::Mutex<Option<pitta_state::state::SharedAudioRecognizer>>>,
}

impl ResidentInferenceHandles {
    pub(super) fn capture_from_state(s: &pitta_state::State) -> Self {
        Self {
            recognizer: Arc::clone(&s.recognizer),
            recognizer_resident: Arc::clone(&s.recognizer_resident),
            tagger_engine: Arc::clone(&s.tagger_engine),
            image_denoiser: Arc::clone(&s.image_denoiser),
            image_upscaler: Arc::clone(&s.image_upscaler),
            audio_recognizer: Arc::clone(&s.audio_recognizer),
        }
    }

    /// 在 `StateStore` 锁外释放与 `plugin_id` 关联的常驻推理句柄（使用有界 `try_lock` 防止死锁）。
    pub(super) fn release_for_plugin(&self, plugin_id: &str) {
        let legacy = find_plugin(plugin_id)
            .map(|s| s.legacy_id)
            .unwrap_or(plugin_id);
        let affects_recognizer = legacy.starts_with("pitta.detector.")
            || legacy.starts_with("pitta.classifier.")
            || legacy == "pitta.bundled.bird-pose-tagger"
            || !OFFICIAL_PLUGINS.iter().any(|s| s.legacy_id == legacy);
        let affects_tagger = legacy == "pitta.bundled.bird-pose-tagger"
            || legacy.starts_with("pitta.classifier.")
            || !OFFICIAL_PLUGINS.iter().any(|s| s.legacy_id == legacy);
        let affects_enhance =
            legacy.starts_with("pitta.enhance.") || !OFFICIAL_PLUGINS.iter().any(|s| s.legacy_id == legacy);
        let affects_audio = legacy.starts_with("pitta.audio.")
            || legacy == "pitta.bundled.multimodal-media"
            || !OFFICIAL_PLUGINS.iter().any(|s| s.legacy_id == legacy);

        let try_take_with_backoff = |f: &dyn Fn() -> bool| {
            for _ in 0..25 {
                if f() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        if affects_recognizer {
            try_take_with_backoff(&|| {
                if let Some(mut g) = self.recognizer.try_lock() {
                    let _ = g.take();
                    self.recognizer_resident.store(false, Ordering::Release);
                    true
                } else {
                    false
                }
            });
        }
        if affects_tagger {
            try_take_with_backoff(&|| {
                if let Some(mut g) = self.tagger_engine.try_lock() {
                    let _ = g.take();
                    true
                } else {
                    false
                }
            });
        }
        if affects_enhance {
            try_take_with_backoff(&|| {
                let mut ok = true;
                if let Some(mut g) = self.image_denoiser.try_lock() {
                    let _ = g.take();
                } else {
                    ok = false;
                }
                if let Some(mut g) = self.image_upscaler.try_lock() {
                    let _ = g.take();
                } else {
                    ok = false;
                }
                ok
            });
        }
        if affects_audio {
            try_take_with_backoff(&|| {
                if let Some(mut g) = self.audio_recognizer.try_lock() {
                    let _ = g.take();
                    true
                } else {
                    false
                }
            });
        }
    }
}

fn resident_handles_slot() -> &'static RwLock<Option<ResidentInferenceHandles>> {
    static HANDLES: OnceLock<RwLock<Option<ResidentInferenceHandles>>> = OnceLock::new();
    HANDLES.get_or_init(|| RwLock::new(None))
}

/// 在引擎线程刷新常驻推理句柄快照，并确保 `photo_plugin` 静默驱逐钩子与设置写回监听已注册。
pub(super) fn ensure_lifecycle_hooks_on_engine() -> ResidentInferenceHandles {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        photo_plugin::set_plugin_quiesce_hook(Arc::new(|plugin_id, target_dir| {
            // 可能在引擎线程或后台下载线程触发：仅用 try_borrow_mut + 全局共享 Arc 句柄，绝不发生 RefCell 恐慌或锁死
            let _ = PLUGIN_STATE.try_with(|slot| {
                if let Ok(mut st) = slot.try_borrow_mut() {
                    st.unregister_runtime_entries(plugin_id);
                }
            });
            let handles = resident_handles_slot()
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(h) = handles {
                h.release_for_plugin(plugin_id);
            }
            let _ = target_dir;
        }));
        photo_plugin::set_settings_changed_listener(Arc::new(|_plugin_id| {
            crate::host_library::enqueue_host_action(
                crate::host_library::PendingHostAction::SyncPluginSettings,
            );
        }));
    });
    let handles = with_store(|store| store.read(ResidentInferenceHandles::capture_from_state));
    *resident_handles_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(handles.clone());
    handles
}

/// 统一的插件静默驱逐入口（覆盖安装、远端下载替换前、回滚、卸载、禁用前调用）：
/// 1. 在 `StateStore` 锁外释放 `State.{recognizer, tagger_engine, image_denoiser, image_upscaler, audio_recognizer}`；
/// 2. 从 `PluginRuntime` 注销 UI/后台执行器；
/// 3. 调用 `photo_plugin::shutdown_plugin_or_dir` 关闭共享进程池中的子进程并等待退出（释放 `.exe` 句柄）；
/// 4. 调用 `photo_plugin::broker::evict_plugin` 驱逐推理服务中的 `.onnx` 会话句柄。
pub(super) fn quiesce_plugin_on_engine(plugin_id: &str, install_dir: Option<&std::path::Path>) {
    let handles = ensure_lifecycle_hooks_on_engine();
    handles.release_for_plugin(plugin_id);

    let spec = find_plugin(plugin_id);
    let _ = PLUGIN_STATE.try_with(|slot| {
        if let Ok(mut st) = slot.try_borrow_mut() {
            st.unregister_runtime_entries(plugin_id);
            if let Some(sp) = spec {
                st.unregister_runtime_entries(sp.legacy_id);
                if sp.id != sp.legacy_id {
                    st.unregister_runtime_entries(sp.id);
                }
            }
        }
    });

    photo_plugin::shutdown_plugin_or_dir(plugin_id, install_dir);
    if let Some(sp) = spec {
        if sp.legacy_id != plugin_id {
            photo_plugin::shutdown_plugin_or_dir(sp.legacy_id, install_dir);
        }
        if sp.id != plugin_id {
            photo_plugin::shutdown_plugin_or_dir(sp.id, None);
        }
    }
    if let Some(dir) = install_dir {
        let _ = photo_plugin::broker::evict_plugin(plugin_id, dir);
        if let Some(sp) = spec
            && sp.legacy_id != plugin_id
        {
            let _ = photo_plugin::broker::evict_plugin(sp.legacy_id, dir);
        }
    }
}

use super::catalog::{
    OFFICIAL_PLUGINS, PluginSpec, canonical_namespace, error_obj, find_plugin, parse_permissions,
    parse_version_triple, permission_str, plugin_origin_str, validate_storage_key,
};

/// 连续失败多少次后打开该槽位熔断器。
pub const CIRCUIT_BREAKER_THRESHOLD: u32 = 3;

/// 单槽位熔断器状态。
#[derive(Debug, Clone, Default)]
pub(super) struct SlotCircuit {
    pub(super) consecutive_failures: u32,
    pub(super) open: bool,
    pub(super) last_error: Option<String>,
}

/// 进程内（引擎线程）插件运行态。
pub(super) struct PluginHostState {
    /// 启停覆盖表（键为 `legacy_id`）。
    pub(super) enabled: BTreeMap<String, bool>,
    /// 插件设置（外键为 `legacy_id`）。
    pub(super) settings: BTreeMap<String, BTreeMap<String, JsonValue>>,
    /// 插件键值存储（外键为 `legacy_id`）。
    pub(super) storage: BTreeMap<String, BTreeMap<String, JsonValue>>,
    /// 槽位熔断表（键为 `(legacy_id, slot_id)`）。
    pub(super) circuits: BTreeMap<(String, String), SlotCircuit>,
    /// 惰性发现的磁盘插件管理器（尊重 `PITTA_PLUGINS_DIR` / `user_dir` / `data_root`）。
    pub(super) manager: Option<PluginManager>,
    /// 惰性创建的进程插件运行时（带 UI 与后台超时隔离）。
    pub(super) runtime: Option<PluginRuntime>,
    /// 已注册到 `runtime` 的插件 ID 集合。
    pub(super) registered_executors: BTreeMap<String, bool>,
    /// 回调请求了尚未接入的宿主图库服务的进程插件，跳过重复进程往返直接走内置 `build_slot_node`。
    pub(super) host_service_fallback: BTreeMap<String, bool>,
}

impl Default for PluginHostState {
    fn default() -> Self {
        Self {
            enabled: BTreeMap::new(),
            settings: BTreeMap::new(),
            storage: BTreeMap::new(),
            circuits: BTreeMap::new(),
            manager: None,
            runtime: None,
            registered_executors: BTreeMap::new(),
            host_service_fallback: BTreeMap::new(),
        }
    }
}

impl PluginHostState {
    pub(super) fn ensure_manager(&mut self) -> &mut PluginManager {
        if self.manager.is_none() {
            let (cfg, has_global) = with_store(|store| {
                store.read(|s| (s.config().plugins.clone(), s.global_db.is_some()))
            });
            self.manager = Some(PluginManager::discover(&cfg, has_global));
        }
        self.manager.as_mut().expect("manager initialized")
    }

    /// 生产环境（`!cfg!(test) && persist_config`）下从 `State.config().plugins.disabled` 同步启停真源。
    pub(super) fn sync_enabled_from_store(&mut self) {
        let disabled = with_store(|store| {
            store.read(|s| {
                if s.persist_config && !cfg!(test) {
                    Some(s.config().plugins.disabled.clone())
                } else {
                    None
                }
            })
        });
        let Some(disabled) = disabled else {
            return;
        };
        for spec in OFFICIAL_PLUGINS {
            let is_disabled =
                disabled.contains(spec.legacy_id) || disabled.contains(spec.id);
            self.enabled.insert(spec.legacy_id.to_owned(), !is_disabled);
        }
        let external_ids: Vec<String> = self
            .ensure_manager()
            .registry
            .all()
            .filter(|p| find_plugin(&p.manifest.id).is_none())
            .map(|p| p.manifest.id.clone())
            .collect();
        for ext_id in external_ids {
            let is_disabled = disabled.contains(&ext_id);
            self.enabled.insert(ext_id, !is_disabled);
        }
    }

    pub(super) fn unregister_runtime_entries(&mut self, plugin_id: &str) {
        if let Some(rt) = self.runtime.as_mut() {
            rt.unregister(plugin_id);
        }
        self.registered_executors.remove(plugin_id);
        self.host_service_fallback.remove(plugin_id);
        let builtin_id = format!("builtin::{plugin_id}");
        if let Some(rt) = self.runtime.as_mut() {
            rt.unregister(&builtin_id);
        }
        self.registered_executors.remove(&builtin_id);
    }

    /// 注销插件运行态、关闭共享进程池子进程并通知推理服务驱逐其会话缓存（覆盖安装 / 回滚 / 卸载 / 禁用前调用）。
    pub(super) fn evict_plugin_runtime(
        &mut self,
        plugin_id: &str,
        install_dir: Option<&std::path::Path>,
    ) {
        self.unregister_runtime_entries(plugin_id);
        if let Ok(handles_guard) = resident_handles_slot().read()
            && let Some(ref handles) = *handles_guard
        {
            handles.release_for_plugin(plugin_id);
        }
        photo_plugin::shutdown_plugin_or_dir(plugin_id, install_dir);
        if let Some(dir) = install_dir {
            let _ = photo_plugin::broker::evict_plugin(plugin_id, dir);
        }
    }

    pub(super) fn ensure_runtime(&mut self) -> &mut PluginRuntime {
        crate::host_library::ensure_registered();
        let _ = ensure_lifecycle_hooks_on_engine();
        with_store(|store| {
            store.read(|s| {
                // 测试环境下多个线程并发执行，避免空的线程局部 store 覆盖全局 host_library 测试快照。
                if !cfg!(test) || s.current_dir.is_some() {
                    crate::host_library::sync_snapshot_from_state(s);
                }
            })
        });
        if self.runtime.is_none() {
            self.runtime = Some(PluginRuntime::new(
                Duration::from_millis(2000),
                Duration::from_millis(10_000),
            ));
        }
        self.runtime.as_mut().expect("runtime initialized")
    }

    pub(super) fn installed_for(&mut self, spec: &PluginSpec) -> Option<InstalledPlugin> {
        let mgr = self.ensure_manager();
        mgr.registry
            .get(spec.id)
            .or_else(|| mgr.registry.get(spec.legacy_id))
            .or_else(|| spec.extension_id.and_then(|ext| mgr.registry.get(ext)))
            .cloned()
    }

    pub(super) fn has_process_ui_slot(installed: &InstalledPlugin, slot_id: &str) -> bool {
        installed.manifest.extensions.iter().any(|ext| {
            ext.driver.as_deref() == Some("process")
                && (ext.get_str("slot_id") == Some(slot_id)
                    || ext.get_str("view_id") == Some(slot_id)
                    || ext.get_str("dialog_id") == Some(slot_id))
        })
    }

    pub(super) fn resolve_process_binary(dir: &std::path::Path, command: &str) -> Option<std::path::PathBuf> {
        let direct = dir.join(command);
        if direct.is_file() {
            return Some(direct);
        }
        let exe_suffix = std::env::consts::EXE_SUFFIX;
        if !exe_suffix.is_empty() && !command.to_ascii_lowercase().ends_with(exe_suffix) {
            let with_exe = dir.join(format!("{command}{exe_suffix}"));
            if with_exe.is_file() {
                return Some(with_exe);
            }
        }
        None
    }

    pub(super) fn ensure_process_executor(&mut self, installed: &InstalledPlugin) -> bool {
        let Some(mut decl) = installed.manifest.process.clone() else {
            return false;
        };
        let Some(dir) = installed.install_dir.clone() else {
            return false;
        };
        let Some(resolved_cmd) = Self::resolve_process_binary(&dir, &decl.command) else {
            return false;
        };
        decl.command = resolved_cmd.to_string_lossy().into_owned();
        let plugin_id = installed.manifest.id.clone();
        if self.registered_executors.get(&plugin_id).copied() == Some(true) {
            return true;
        }
        let perms = installed.manifest.permissions.clone();
        let executor = Arc::new(ProcessExecutor::new_with_permissions(
            &plugin_id,
            &dir,
            decl,
            perms.clone(),
        ));
        self.ensure_runtime().register(&plugin_id, perms, executor);
        self.registered_executors.insert(plugin_id, true);
        true
    }
    pub(super) fn ensure_builtin_executor(&mut self, spec: &PluginSpec) -> Option<String> {
        if !crate::builtin_plugins::is_builtin_legacy_id(spec.legacy_id) {
            return None;
        }
        let runtime_id = format!("builtin::{}", spec.legacy_id);
        if self.registered_executors.get(&runtime_id).copied() == Some(true) {
            return Some(runtime_id);
        }
        let perms = parse_permissions(spec.permissions);
        let executor = crate::builtin_plugins::create_builtin_executor(spec.legacy_id, perms.clone())?;
        self.ensure_runtime().register(&runtime_id, perms, executor);
        self.registered_executors.insert(runtime_id.clone(), true);
        Some(runtime_id)
    }

    pub(super) fn installed_external_by_id(&mut self, id: &str) -> Option<InstalledPlugin> {
        let mgr = self.ensure_manager();
        mgr.registry.get(id).cloned()
    }

    pub(super) fn external_plugins_not_in_official(&mut self) -> Vec<InstalledPlugin> {
        let mgr = self.ensure_manager();
        mgr.registry
            .all()
            .filter(|p| find_plugin(&p.manifest.id).is_none())
            .cloned()
            .collect()
    }

    pub(super) fn has_runnable_process_binary(installed: &InstalledPlugin) -> bool {
        let (Some(decl), Some(dir)) = (installed.manifest.process.as_ref(), installed.install_dir.as_ref()) else {
            return false;
        };
        Self::resolve_process_binary(dir, &decl.command).is_some()
    }

    /// 判断磁盘上的外部进程插件是否可合法覆盖原生内置观鸟插件：
    /// 非内置插件始终允许；8 个内置观鸟插件要求外部版严格新于内置基线版本（`ext_ver > spec.version`），
    /// 防止用户目录遗留的 GPUI 0.2.0 时代旧进程副本（0.2.0 / workbench 1.0.0）劫持 0.3.0 内置实现。
    pub(super) fn can_external_override(spec: &PluginSpec, installed: &InstalledPlugin) -> bool {
        if !installed.is_enabled() || !Self::has_runnable_process_binary(installed) {
            return false;
        }
        if !crate::builtin_plugins::is_builtin_legacy_id(spec.legacy_id) {
            return true;
        }
        if !matches!(
            installed.origin,
            photo_plugin::PluginOrigin::EnvOverride
                | photo_plugin::PluginOrigin::UserDownloaded
                | photo_plugin::PluginOrigin::Preinstalled
        ) {
            return false;
        }
        match (
            parse_version_triple(&installed.manifest.version),
            parse_version_triple(spec.version),
        ) {
            (Some(ext_v), Some(builtin_v)) => ext_v > builtin_v,
            _ => false,
        }
    }

    pub(super) fn is_enabled_id(&self, id: &str, default_enabled: bool) -> bool {
        self.enabled.get(id).copied().unwrap_or(default_enabled)
    }

    pub(super) fn is_enabled(&self, spec: &PluginSpec) -> bool {
        self.is_enabled_id(spec.legacy_id, spec.default_enabled)
    }

    pub(super) fn has_open_circuit(&self, legacy_id: &str) -> bool {
        self.circuits
            .iter()
            .any(|((pid, _), c)| pid == legacy_id && c.open)
    }

    pub(super) fn state_label(&self, spec: &PluginSpec) -> &'static str {
        if !self.is_enabled(spec) {
            "disabled"
        } else if self.has_open_circuit(spec.legacy_id) {
            "degraded"
        } else if spec.kind == "process" {
            "process_ready"
        } else {
            "running"
        }
    }

    pub(super) fn record_failure(&mut self, legacy_id: &str, slot_id: &str, error: String) -> bool {
        let entry = self
            .circuits
            .entry((legacy_id.to_owned(), slot_id.to_owned()))
            .or_default();
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        entry.last_error = Some(error);
        if entry.consecutive_failures >= CIRCUIT_BREAKER_THRESHOLD {
            entry.open = true;
        }
        entry.open
    }

    pub(super) fn record_success(&mut self, legacy_id: &str, slot_id: &str) {
        if let Some(entry) = self
            .circuits
            .get_mut(&(legacy_id.to_owned(), slot_id.to_owned()))
            && !entry.open
        {
            entry.consecutive_failures = 0;
            entry.last_error = None;
        }
    }

    pub(super) fn reset_circuit(&mut self, legacy_id: &str, slot_id: &str) {
        self.circuits
            .remove(&(legacy_id.to_owned(), slot_id.to_owned()));
    }

    pub(super) fn is_circuit_open(&self, legacy_id: &str, slot_id: &str) -> bool {
        self.circuits
            .get(&(legacy_id.to_owned(), slot_id.to_owned()))
            .is_some_and(|c| c.open)
    }
}

thread_local! {
    static PLUGIN_STATE: RefCell<PluginHostState> = RefCell::new(PluginHostState::default());
}

pub(super) fn with_plugin_state<R>(f: impl FnOnce(&mut PluginHostState) -> R) -> R {
    PLUGIN_STATE.with(|slot| f(&mut slot.borrow_mut()))
}

fn plugin_summary_json(spec: &PluginSpec, st: &PluginHostState) -> JsonValue {
    let mut out = serde_json::Map::new();
    out.insert("id".into(), JsonValue::from(spec.id));
    out.insert("legacyId".into(), JsonValue::from(spec.legacy_id));
    out.insert(
        "extensionId".into(),
        match spec.extension_id {
            Some(ext) => JsonValue::from(ext),
            None => JsonValue::Null,
        },
    );
    out.insert("name".into(), JsonValue::from(spec.name));
    out.insert("version".into(), JsonValue::from(spec.version));
    out.insert("kind".into(), JsonValue::from(spec.kind));
    out.insert("category".into(), JsonValue::from(spec.category));
    out.insert("summary".into(), JsonValue::from(spec.summary));
    out.insert(
        "permissions".into(),
        JsonValue::Array(
            spec.permissions
                .iter()
                .map(|p| JsonValue::from(*p))
                .collect(),
        ),
    );
    out.insert(
        "slots".into(),
        JsonValue::Array(spec.slots.iter().map(|s| JsonValue::from(*s)).collect()),
    );
    out.insert("enabled".into(), JsonValue::from(st.is_enabled(spec)));
    out.insert("state".into(), JsonValue::from(st.state_label(spec)));
    JsonValue::Object(out)
}

/// 查询指定插件当前是否处于启用态（供后台任务如 `run_pose_tagger_selected` 校验）。
pub fn is_plugin_enabled(id: &str) -> bool {
    match find_plugin(id) {
        Some(spec) => with_plugin_state(|st| {
            st.sync_enabled_from_store();
            st.is_enabled(spec)
        }),
        None => with_plugin_state(|st| {
            st.sync_enabled_from_store();
            let def = st
                .installed_external_by_id(id)
                .map(|p| p.is_enabled())
                .unwrap_or(false);
            st.is_enabled_id(id, def)
        }),
    }
}

fn external_summary_json(installed: &InstalledPlugin, st: &PluginHostState) -> JsonValue {
    let id = installed.manifest.id.as_str();
    let enabled = st.is_enabled_id(id, installed.is_enabled());
    let has_open_circuit = st
        .circuits
        .iter()
        .any(|((pid, _), c)| pid == id && c.open);
    let state_label = if !enabled {
        "disabled"
    } else if has_open_circuit {
        "degraded"
    } else if installed.manifest.process.is_some() {
        "running"
    } else {
        "process_ready"
    };
    let slots: Vec<JsonValue> = installed
        .manifest
        .extensions
        .iter()
        .filter_map(|ext| {
            ext.get_str("slot_id")
                .or_else(|| ext.get_str("view_id"))
                .or_else(|| ext.get_str("dialog_id"))
        })
        .map(JsonValue::from)
        .collect();
    let perms: Vec<JsonValue> = installed
        .manifest
        .permissions
        .iter()
        .map(|p| JsonValue::from(permission_str(p)))
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("id".into(), JsonValue::from(id));
    out.insert("legacyId".into(), JsonValue::from(id));
    out.insert("extensionId".into(), JsonValue::Null);
    out.insert("name".into(), JsonValue::from(installed.manifest.name.as_str()));
    out.insert("version".into(), JsonValue::from(installed.manifest.version.as_str()));
    out.insert("kind".into(), JsonValue::from("external"));
    out.insert("category".into(), JsonValue::from(installed.manifest.category.as_str()));
    out.insert(
        "summary".into(),
        JsonValue::from(installed.manifest.summary.as_deref().unwrap_or("")),
    );
    out.insert("permissions".into(), JsonValue::Array(perms));
    out.insert("slots".into(), JsonValue::Array(slots));
    out.insert("enabled".into(), JsonValue::from(enabled));
    out.insert("state".into(), JsonValue::from(state_label));
    out.insert("installed".into(), JsonValue::from(installed.install_dir.is_some()));
    out.insert("builtin".into(), JsonValue::from(false));
    out.insert("origin".into(), JsonValue::from("external"));
    out.insert("overridden".into(), JsonValue::from(false));
    out.insert(
        "externalOrigin".into(),
        JsonValue::from(plugin_origin_str(installed.origin)),
    );
    JsonValue::Object(out)
}

/// 生成插件清单 JSON：`{ plugins: PluginSummary[] }`（包含官方 19 插件 + 动态发现的第三方外部插件）。
pub fn list_json() -> JsonValue {
    let plugins = with_plugin_state(|st| {
        st.sync_enabled_from_store();
        let mut list: Vec<JsonValue> = OFFICIAL_PLUGINS
            .iter()
            .map(|spec| {
                let is_builtin = crate::builtin_plugins::is_builtin_legacy_id(spec.legacy_id);
                let installed_ext = st.installed_for(spec);
                let overridden = is_builtin
                    && installed_ext
                        .as_ref()
                        .is_some_and(|p| PluginHostState::can_external_override(spec, p));
                let installed = is_builtin
                    || installed_ext.as_ref().is_some_and(|p| p.install_dir.is_some());
                let origin = if overridden {
                    "external_override"
                } else if is_builtin {
                    "builtin"
                } else if spec.kind == "process" {
                    "process"
                } else {
                    "external"
                };
                let mut obj = plugin_summary_json(spec, st);
                if let JsonValue::Object(map) = &mut obj {
                    map.insert("installed".into(), JsonValue::from(installed));
                    map.insert("builtin".into(), JsonValue::from(is_builtin));
                    map.insert("origin".into(), JsonValue::from(origin));
                    map.insert("overridden".into(), JsonValue::from(overridden));
                    if overridden {
                        if let Some(ext) = installed_ext.as_ref() {
                            map.insert(
                                "overriddenOrigin".into(),
                                JsonValue::from(plugin_origin_str(ext.origin)),
                            );
                            map.insert(
                                "overriddenVersion".into(),
                                JsonValue::from(ext.manifest.version.as_str()),
                            );
                        }
                    }
                }
                obj
            })
            .collect();
        for ext in st.external_plugins_not_in_official() {
            list.push(external_summary_json(&ext, st));
        }
        list
    });
    let mut out = serde_json::Map::new();
    out.insert("plugins".into(), JsonValue::Array(plugins));
    JsonValue::Object(out)
}

/// 切换插件启停态（支持官方插件与动态发现的第三方外部插件；仅在 `persist_config == true` 时落盘）。
pub fn set_enabled_json(id: &str, enabled: bool) -> JsonValue {
    let _ = ensure_lifecycle_hooks_on_engine();
    let Some(spec) = find_plugin(id) else {
        // 支持动态发现的第三方外部插件启停。
        let ext_lookup = with_plugin_state(|st| {
            let installed = st.installed_external_by_id(id)?;
            Some((installed.manifest.id.clone(), installed.install_dir.clone()))
        });
        if !enabled
            && let Some((ref real_id, ref install_dir)) = ext_lookup
        {
            quiesce_plugin_on_engine(real_id, install_dir.as_deref());
        }
        let ext = with_plugin_state(|st| {
            let installed = st.installed_external_by_id(id)?;
            let real_id = installed.manifest.id.clone();
            let install_dir = installed.install_dir.clone();
            if !enabled {
                st.evict_plugin_runtime(&real_id, install_dir.as_deref());
            }
            st.enabled.insert(real_id.clone(), enabled);
            let mgr = st.ensure_manager();
            let _ = mgr.set_plugin_enabled(&real_id, enabled);
            mgr.rescan();
            let has_open_circuit = st
                .circuits
                .iter()
                .any(|((pid, _), c)| pid == &real_id && c.open);
            let label = if !enabled {
                "disabled"
            } else if has_open_circuit {
                "degraded"
            } else {
                "running"
            };
            Some((real_id, label))
        });
        let Some((real_id, state)) = ext else {
            return error_obj(format!("未知插件: {id}"));
        };
        with_store(|store| {
            store.apply(|s| {
                if s.persist_config && !cfg!(test) {
                    if enabled {
                        s.app_config.plugins.disabled.remove(&real_id);
                    } else {
                        s.app_config.plugins.disabled.insert(real_id.clone());
                    }
                    s.save_config();
                }
                ((), pitta_state::Applied::none())
            });
        });
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(true));
        out.insert("id".into(), JsonValue::from(real_id.as_str()));
        out.insert("legacyId".into(), JsonValue::from(real_id.as_str()));
        out.insert("enabled".into(), JsonValue::from(enabled));
        out.insert("restartRequired".into(), JsonValue::from(false));
        out.insert("state".into(), JsonValue::from(state));
        return JsonValue::Object(out);
    };
    if !enabled {
        let (real_id, install_dir) = with_plugin_state(|st| {
            let installed = st.installed_for(spec);
            (
                installed
                    .as_ref()
                    .map(|p| p.manifest.id.clone())
                    .unwrap_or_else(|| spec.legacy_id.to_owned()),
                installed.and_then(|p| p.install_dir),
            )
        });
        quiesce_plugin_on_engine(&real_id, install_dir.as_deref());
    }
    let state = with_plugin_state(|st| {
        if !enabled {
            let install_dir = st.installed_for(spec).and_then(|p| p.install_dir);
            let real_id = st
                .installed_for(spec)
                .map(|p| p.manifest.id)
                .unwrap_or_else(|| spec.legacy_id.to_owned());
            st.evict_plugin_runtime(&real_id, install_dir.as_deref());
            st.evict_plugin_runtime(spec.legacy_id, install_dir.as_deref());
            if spec.id != spec.legacy_id {
                st.evict_plugin_runtime(spec.id, None);
            }
        }
        st.enabled.insert(spec.legacy_id.to_owned(), enabled);
        if let Some(installed) = st.installed_for(spec) {
            let real_id = installed.manifest.id.clone();
            let mgr = st.ensure_manager();
            let _ = mgr.set_plugin_enabled(&real_id, enabled);
            mgr.rescan();
        }
        st.state_label(spec)
    });
    with_store(|store| {
        store.apply(|s| {
            if s.persist_config && !cfg!(test) {
                let mut disabled = s.config().plugins.disabled.clone();
                if enabled {
                    disabled.remove(spec.id);
                    disabled.remove(spec.legacy_id);
                } else {
                    disabled.remove(spec.id);
                    disabled.insert(spec.legacy_id.to_owned());
                }
                s.app_config.plugins.disabled = disabled;
                s.save_config();
            }
            ((), pitta_state::Applied::none())
        });
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("id".into(), JsonValue::from(spec.id));
    out.insert("legacyId".into(), JsonValue::from(spec.legacy_id));
    out.insert("enabled".into(), JsonValue::from(enabled));
    out.insert(
        "restartRequired".into(),
        JsonValue::from(spec.kind == "extension"),
    );
    out.insert("state".into(), JsonValue::from(state));
    JsonValue::Object(out)
}

fn should_persist_plugin_data() -> bool {
    with_store(|store| store.read(|s| s.persist_config && !cfg!(test)))
}

fn storage_dispatch_plugin_dir(ns: &str) -> std::path::PathBuf {
    with_plugin_state(|st| {
        st.ensure_manager()
            .registry
            .get(ns)
            .and_then(|p| p.install_dir.clone())
    })
    .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// 统一合并插件设置快照（单一权威合并顺序：`State.app_config.plugins.settings` 持久化真源
/// → 子进程 `host.settings.set` 写入的 `RecognitionHostContext.plugin_settings` → 内存/测试态 `st.settings`）。
pub(super) fn effective_plugin_settings_map(
    st: &PluginHostState,
    ns: &str,
) -> serde_json::Map<String, JsonValue> {
    let mut out = serde_json::Map::new();
    let from_cfg = with_store(|store| {
        store.read(|s| {
            s.app_config
                .plugins
                .settings
                .get(ns)
                .and_then(|t| serde_json::to_value(t).ok())
                .and_then(|v| v.as_object().cloned())
        })
    });
    if let Some(cfg_map) = from_cfg {
        for (k, v) in cfg_map {
            out.insert(k, v);
        }
    }
    if let Some(ctx_table) = photo_plugin::host_services::recognition_host_context()
        .plugin_settings
        .get(ns)
        && let Ok(JsonValue::Object(ctx_map)) = serde_json::to_value(ctx_table)
    {
        for (k, v) in ctx_map {
            out.insert(k, v);
        }
    }
    if let Some(mem_map) = st.settings.get(ns) {
        for (k, v) in mem_map {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// 读取插件设置项（按 `legacyId` 命名空间隔离；统一合并持久化配置、子进程设置上下文与内存覆盖）。
pub fn settings_get_json(plugin_id: &str, key: &str) -> JsonValue {
    if key.is_empty() {
        return error_obj("设置键不能为空");
    }
    let ns = canonical_namespace(plugin_id);
    let value = with_plugin_state(|st| {
        effective_plugin_settings_map(st, &ns)
            .remove(key)
            .unwrap_or(JsonValue::Null)
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(ns));
    out.insert("key".into(), JsonValue::from(key));
    out.insert("value".into(), value);
    JsonValue::Object(out)
}

pub(super) fn persist_plugin_setting_to_store(
    ns: &str,
    key: &str,
    value: &JsonValue,
    plugin_dir: &std::path::Path,
    store: &StateStore,
) -> Result<(), String> {
    // 先将持久化配置中尚未加载进内存的键合并入 RecognitionHostContext，避免重启后首次写入覆盖历史设置。
    let existing = store.read(|s| s.app_config.plugins.settings.clone());
    if !existing.is_empty() {
        photo_plugin::host_services::merge_missing_plugin_settings(existing);
    }
    photo_plugin::host_services::dispatch_host_service_with_permissions(
        ns,
        plugin_dir,
        Some(&[]),
        "host.settings.set",
        serde_json::json!({ "key": key, "value": value }),
    )?;
    let merged = photo_plugin::host_services::recognition_host_context().plugin_settings;
    store.apply(|s| {
        s.app_config.plugins.settings = merged;
        s.save_config();
        ((), pitta_state::Applied::none())
    });
    Ok(())
}

/// 写入插件设置项（按 `legacyId` 命名空间隔离；生产环境写入统一配置并落盘，测试环境仅驻留内存）。
pub fn settings_set_json(plugin_id: &str, key: &str, value: JsonValue) -> JsonValue {
    if key.is_empty() {
        return error_obj("设置键不能为空");
    }
    let ns = canonical_namespace(plugin_id);
    if should_persist_plugin_data() {
        let plugin_dir = storage_dispatch_plugin_dir(&ns);
        if let Err(err) =
            with_store(|store| persist_plugin_setting_to_store(&ns, key, &value, &plugin_dir, store))
        {
            return error_obj(err);
        }
    }
    with_plugin_state(|st| {
        st.settings
            .entry(ns.clone())
            .or_default()
            .insert(key.to_owned(), value.clone());
    });
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(ns));
    out.insert("key".into(), JsonValue::from(key));
    out.insert("value".into(), value);
    JsonValue::Object(out)
}

/// 读取插件隔离存储项（校验键字符集与路径穿越；生产环境共享 `<config_dir>/plugin-data/<legacy_id>/`）。
pub fn storage_get_json(plugin_id: &str, key: &str) -> JsonValue {
    if let Err(err) = validate_storage_key(key) {
        return error_obj(err);
    }
    let ns = canonical_namespace(plugin_id);
    let value = if should_persist_plugin_data() {
        let plugin_dir = storage_dispatch_plugin_dir(&ns);
        match photo_plugin::host_services::dispatch_host_service_with_permissions(
            &ns,
            &plugin_dir,
            Some(&[]),
            "host.storage.get",
            serde_json::json!({ "key": key }),
        ) {
            Ok(res) => res.get("value").cloned().unwrap_or(JsonValue::Null),
            Err(err) => return error_obj(err),
        }
    } else {
        with_plugin_state(|st| {
            st.storage
                .get(&ns)
                .and_then(|m| m.get(key))
                .cloned()
                .unwrap_or(JsonValue::Null)
        })
    };
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(ns));
    out.insert("key".into(), JsonValue::from(key));
    out.insert("value".into(), value);
    JsonValue::Object(out)
}

/// 写入插件隔离存储项（校验键字符集与路径穿越；生产环境共享 `<config_dir>/plugin-data/<legacy_id>/`）。
pub fn storage_set_json(plugin_id: &str, key: &str, value: JsonValue) -> JsonValue {
    if let Err(err) = validate_storage_key(key) {
        return error_obj(err);
    }
    let ns = canonical_namespace(plugin_id);
    if should_persist_plugin_data() {
        let plugin_dir = storage_dispatch_plugin_dir(&ns);
        if let Err(err) = photo_plugin::host_services::dispatch_host_service_with_permissions(
            &ns,
            &plugin_dir,
            Some(&[]),
            "host.storage.set",
            serde_json::json!({ "key": key, "value": value }),
        ) {
            return error_obj(err);
        }
    } else {
        with_plugin_state(|st| {
            st.storage
                .entry(ns.clone())
                .or_default()
                .insert(key.to_owned(), value.clone());
        });
    }
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("pluginId".into(), JsonValue::from(ns));
    out.insert("key".into(), JsonValue::from(key));
    out.insert("value".into(), value);
    JsonValue::Object(out)
}

fn asset_mime_for_path(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        _ => "application/octet-stream",
    }
}

/// 解析声明式 UI `Image` 节点音源为可直接渲染的 `src` data URI。
/// 支持 `kind`: `base64_png` / `photo_thumbnail` / `plugin_asset`。
pub fn resolve_image_source_json(plugin_id: &str, kind: &str, path: &str) -> JsonValue {
    use base64::Engine as _;
    use photo_plugin::HostLibraryBackend as _;

    match kind.trim() {
        "base64_png" => {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                return error_obj("base64_png 数据为空");
            }
            let src = if trimmed.starts_with("data:") {
                trimmed.to_owned()
            } else {
                format!("data:image/png;base64,{trimmed}")
            };
            serde_json::json!({ "ok": true, "src": src })
        }
        "photo_thumbnail" => {
            if let Err(err) = photo_plugin::host_services::validate_rel_path(path) {
                return error_obj(err);
            }
            crate::host_library::ensure_registered();
            match crate::host_library::NativeLibraryBackend.thumbnail(path, 512) {
                Ok(val) => match val.get("image_png_b64").and_then(JsonValue::as_str) {
                    Some(b64) if !b64.is_empty() => {
                        serde_json::json!({
                            "ok": true,
                            "src": format!("data:image/png;base64,{b64}"),
                        })
                    }
                    _ => error_obj("缩略图生成结果缺少 image_png_b64"),
                },
                Err(err) => error_obj(err),
            }
        }
        "plugin_asset" => {
            if let Err(err) = photo_plugin::host_services::validate_rel_path(path) {
                return error_obj(err);
            }
            let rel = std::path::Path::new(path);
            for comp in rel.components() {
                if matches!(
                    comp,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                ) {
                    return error_obj(format!("非法插件资源路径：{path}"));
                }
            }
            let install_dir = with_plugin_state(|st| {
                if let Some(spec) = find_plugin(plugin_id) {
                    st.installed_for(spec).and_then(|p| p.install_dir)
                } else {
                    st.installed_external_by_id(plugin_id)
                        .and_then(|p| p.install_dir)
                }
            });
            let Some(dir) = install_dir else {
                return error_obj(format!("未找到已安装插件目录：{plugin_id}"));
            };
            let canon_dir = match std::fs::canonicalize(&dir) {
                Ok(d) => d,
                Err(err) => return error_obj(format!("无法解析插件目录：{err}")),
            };
            let candidate = canon_dir.join(rel);
            let canon_asset = match std::fs::canonicalize(&candidate) {
                Ok(p) => p,
                Err(err) => return error_obj(format!("插件资源不存在 ({path})：{err}")),
            };
            if !canon_asset.starts_with(&canon_dir) || !canon_asset.is_file() {
                return error_obj(format!("非法插件资源路径（越界或非文件）：{path}"));
            }
            let bytes = match std::fs::read(&canon_asset) {
                Ok(b) => b,
                Err(err) => return error_obj(format!("读取插件资源失败：{err}")),
            };
            let mime = asset_mime_for_path(&canon_asset);
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            serde_json::json!({
                "ok": true,
                "src": format!("data:{mime};base64,{b64}"),
            })
        }
        other => error_obj(format!("不支持的图片源类型：{other}")),
    }
}

/// 将 `EffectiveCapabilities` 中的声明式顶层菜单与菜单动作序列化为 `{ menus, items }` JSON。
pub fn menu_contributions_from_capabilities(
    caps: &photo_plugin::EffectiveCapabilities,
) -> JsonValue {
    let opt_str = |v: Option<&str>| -> JsonValue {
        match v.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => JsonValue::from(s),
            None => JsonValue::Null,
        }
    };

    let bound_menus = caps.menus();
    let menus: Vec<JsonValue> = bound_menus
        .iter()
        .map(|m| {
            let mut row = serde_json::Map::new();
            row.insert("pluginId".into(), JsonValue::from(m.plugin_id.as_str()));
            row.insert("id".into(), JsonValue::from(m.decl.id.as_str()));
            row.insert("label".into(), JsonValue::from(m.decl.label.as_str()));
            row.insert("anchor".into(), opt_str(m.decl.anchor.as_deref()));
            row.insert("order".into(), JsonValue::from(m.decl.order as i64));
            row.insert("visibleWhen".into(), opt_str(m.decl.when.as_deref()));
            row.insert("source".into(), JsonValue::from("manifest"));
            JsonValue::Object(row)
        })
        .collect();

    // 收集全部需要汇总动作的目标菜单 ID（5 个内置顶层菜单 + 已声明自定义菜单 + 动作引用的其他菜单 ID）
    let mut menu_ids: Vec<String> = vec![
        "file".to_owned(),
        "view".to_owned(),
        "recognize".to_owned(),
        "birding".to_owned(),
        "tools".to_owned(),
    ];
    for m in &bound_menus {
        let id = m.decl.id.trim();
        if !id.is_empty() && !menu_ids.iter().any(|existing| existing == id) {
            menu_ids.push(id.to_owned());
        }
    }
    for act in &caps.actions {
        if let Some(mid) = act.decl.effective_menu_id()
            && !menu_ids.iter().any(|existing| existing == mid)
        {
            menu_ids.push(mid.to_owned());
        }
    }

    let mut items = Vec::new();
    for mid in &menu_ids {
        for act in caps.actions_for_menu(mid) {
            let prio = act.decl.priority.unwrap_or(0) as i64;
            let mut row = serde_json::Map::new();
            row.insert("pluginId".into(), JsonValue::from(act.plugin_id.as_str()));
            row.insert("id".into(), JsonValue::from(act.decl.id.as_str()));
            row.insert("menuId".into(), JsonValue::from(mid.as_str()));
            row.insert("label".into(), JsonValue::from(act.decl.label.as_str()));
            row.insert("icon".into(), opt_str(act.decl.icon.as_deref()));
            row.insert("shortcut".into(), opt_str(act.decl.shortcut.as_deref()));
            row.insert("anchor".into(), opt_str(act.decl.anchor.as_deref()));
            row.insert("order".into(), JsonValue::from(prio));
            row.insert("priority".into(), JsonValue::from(prio));
            row.insert(
                "separatorBefore".into(),
                JsonValue::from(act.decl.separator_before),
            );
            row.insert(
                "separatorAfter".into(),
                JsonValue::from(act.decl.separator_after),
            );
            row.insert("command".into(), opt_str(act.decl.command.as_deref()));
            row.insert(
                "popoverSlot".into(),
                opt_str(act.decl.popover_slot.as_deref()),
            );
            row.insert(
                "visibleWhen".into(),
                opt_str(act.decl.visible_when.as_deref()),
            );
            row.insert(
                "enableWhen".into(),
                opt_str(act.decl.effective_enable_when()),
            );
            row.insert(
                "group".into(),
                JsonValue::from(act.decl.add_to_group.as_str()),
            );
            row.insert("source".into(), JsonValue::from("manifest"));
            items.push(JsonValue::Object(row));
        }
    }

    let mut out = serde_json::Map::new();
    out.insert("menus".into(), JsonValue::Array(menus));
    out.insert("items".into(), JsonValue::Array(items));
    JsonValue::Object(out)
}

/// 返回当前所有已启用插件声明的顶部菜单栏扩展贡献：`{ menus, items }`。
pub fn menu_contributions_json() -> JsonValue {
    with_enabled_capabilities(|caps| menu_contributions_from_capabilities(&caps))
}

fn with_enabled_capabilities<R>(f: impl FnOnce(photo_plugin::EffectiveCapabilities) -> R) -> R {
    with_plugin_state(|st| {
        st.sync_enabled_from_store();
        let enabled_overrides = st.enabled.clone();
        let mgr = st.ensure_manager();
        let enabled_manifests: Vec<&photo_plugin::PluginManifest> = mgr
            .registry
            .all()
            .filter(|installed| {
                let id = installed.manifest.id.as_str();
                if let Some(spec) = find_plugin(id) {
                    if crate::builtin_plugins::is_builtin_legacy_id(spec.legacy_id)
                        && !PluginHostState::can_external_override(spec, installed)
                    {
                        return false;
                    }
                    enabled_overrides
                        .get(spec.legacy_id)
                        .copied()
                        .unwrap_or_else(|| installed.is_enabled())
                } else {
                    enabled_overrides
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| installed.is_enabled())
                }
            })
            .map(|installed| &installed.manifest)
            .collect();
        let caps = photo_plugin::EffectiveCapabilities::from_enabled_manifests(enabled_manifests);
        f(caps)
    })
}

/// 将 `EffectiveCapabilities` 中指定动作组（如 `PreviewBottomHud`）的插件动作序列化为 `{ ok, group, items }` JSON。
pub fn action_group_contributions_from_capabilities(
    caps: &photo_plugin::EffectiveCapabilities,
    group: photo_plugin::ActionGroupId,
) -> JsonValue {
    let opt_str = |v: Option<&str>| -> JsonValue {
        match v.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => JsonValue::from(s),
            None => JsonValue::Null,
        }
    };
    let items: Vec<JsonValue> = caps
        .actions_for(group)
        .into_iter()
        .map(|act| {
            let prio = act.decl.priority.unwrap_or(0) as i64;
            let mut row = serde_json::Map::new();
            row.insert("pluginId".into(), JsonValue::from(act.plugin_id.as_str()));
            row.insert("id".into(), JsonValue::from(act.decl.id.as_str()));
            row.insert("label".into(), JsonValue::from(act.decl.label.as_str()));
            row.insert("icon".into(), opt_str(act.decl.icon.as_deref()));
            row.insert("shortcut".into(), opt_str(act.decl.shortcut.as_deref()));
            row.insert("anchor".into(), opt_str(act.decl.anchor.as_deref()));
            row.insert("order".into(), JsonValue::from(prio));
            row.insert("priority".into(), JsonValue::from(prio));
            row.insert(
                "separatorBefore".into(),
                JsonValue::from(act.decl.separator_before),
            );
            row.insert(
                "separatorAfter".into(),
                JsonValue::from(act.decl.separator_after),
            );
            row.insert("command".into(), opt_str(act.decl.command.as_deref()));
            row.insert(
                "popoverSlot".into(),
                opt_str(act.decl.popover_slot.as_deref()),
            );
            row.insert(
                "visibleWhen".into(),
                opt_str(act.decl.visible_when.as_deref()),
            );
            row.insert(
                "enableWhen".into(),
                opt_str(act.decl.effective_enable_when()),
            );
            row.insert(
                "group".into(),
                JsonValue::from(act.decl.add_to_group.as_str()),
            );
            row.insert("source".into(), JsonValue::from("manifest"));
            JsonValue::Object(row)
        })
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("group".into(), JsonValue::from(group.as_str()));
    out.insert("items".into(), JsonValue::Array(items));
    JsonValue::Object(out)
}

/// 返回指定动作组（如 `PreviewBottomHud` / `preview_bottom_hud`）的已启用插件动作：`{ ok, group, items }`。
pub fn action_group_contributions_json(group_id: &str) -> JsonValue {
    let Some(group) = photo_plugin::ActionGroupId::parse(group_id.trim()) else {
        let mut out = serde_json::Map::new();
        out.insert("ok".into(), JsonValue::from(false));
        out.insert("error".into(), JsonValue::from(format!("未知动作组: {group_id}")));
        out.insert("items".into(), JsonValue::Array(Vec::new()));
        return JsonValue::Object(out);
    };
    with_enabled_capabilities(|caps| action_group_contributions_from_capabilities(&caps, group))
}
