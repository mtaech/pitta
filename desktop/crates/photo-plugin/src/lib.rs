pub mod broker;
pub mod capabilities;
pub mod condition;
pub mod extension_points;
pub mod host_services;
pub mod installer;
pub mod legacy;
pub mod manifest;
pub mod plugin_ids;
pub mod process;
pub mod registry;
pub mod remote;
pub mod runtime;
pub mod transport;
pub mod ui_ir;

pub use installer::{
    PLUGIN_PACKAGE_EXT, PluginQuiesceHook, clear_plugin_quiesce_hook, quiesce_plugin_for_fs,
    set_plugin_quiesce_hook,
};

pub use capabilities::{
    BoundAction, BoundMenu, BundleSpec, CompatibilityReport, DependencySpec, EffectiveCapabilities,
    ExtensionBinding, builtin_bundles, check_manifest_compat, dependents_affected_by_disable,
    missing_requires_for, resolve_install_queue,
};
pub use condition::{ConditionContext, evaluate_condition, evaluate_condition_reason};
pub use extension_points::{
    ActionGroupId, ExtensionPointDescriptor, ExtensionPointId, HostSupport, PluginPermission,
    all_extension_point_descriptors, validate_manifest_extensions,
};
// 兼容旧名：两个插件 ID 常量仍被识别与界面代码引用。
pub use host_services::{
    HostLibraryBackend, HostServiceHandler, RecognitionHostContext, SettingsChangedListener,
    TaskProgressListener, UiActionsUpdatedListener, UiSlotInvalidatedListener,
    clear_host_service_handler, clear_settings_changed_listener, clear_task_progress_listener,
    clear_ui_actions_updated_listener, clear_ui_slot_invalidated_listener, dispatch_host_service,
    has_dirty_settings, merge_missing_plugin_settings, recognition_host_context,
    resolve_inference_broker_binary, set_host_service_handler, set_inference_broker_binary,
    set_library_backend, set_recognition_host_context, set_settings_changed_listener,
    set_task_progress_listener, set_ui_actions_updated_listener, set_ui_slot_invalidated_listener,
    take_dirty_settings_plugins, update_plugin_settings, update_recognition_host_context,
    update_recognition_host_paths,
};
pub use manifest::{
    ActionDecl, DependenciesDecl, ExtensionDecl, FileDecl, MenuDecl, PluginManifest, ProcessDecl,
    SettingFieldKind, SettingFieldSchema, SettingOption, validate_plugin_id,
};
pub use plugin_ids::{
    BIRD_POSE_TAGGER_ID as BUNDLED_BIRD_POSE_TAGGER_ID,
    BIRDREPORT_SYNC_ID as BUNDLED_BIRDREPORT_SYNC_ID, EBIRD_SYNC_ID as BUNDLED_EBIRD_SYNC_ID,
};
pub use process::{
    ProcessClient, ProcessPool, ProcessPoolKey, SharedProcessClient, global_process_pool,
    shared_process_client, shutdown_all as shutdown_all_plugin_processes,
    shutdown_plugin as shutdown_plugin_process, shutdown_plugin_or_dir,
};
pub use registry::{FileVerifyResult, InstalledPlugin, PluginOrigin, PluginRegistry, PluginState};
pub use remote::{
    ReleaseResolution, RemoteBundle, RemoteFileInfo, RemotePlugin, RemoteRegistry, RemoteRelease,
    ResolvedRelease, builtin_default_registry, download_and_install_release, fetch_registry,
    resolve_best_release,
};
pub use runtime::{
    ActionPresentationsTicket, BackgroundJobTicket, DEFAULT_BACKGROUND_TIMEOUT,
    DEFAULT_UI_RENDER_TIMEOUT, DeclarativeExecutor, PluginExecutor, PluginRuntime, ProcessExecutor,
    RenderTicket, UiRenderOutcome, WasmAbiValidator, build_fault_fallback_node,
    has_active_background_job,
};
pub use transport::{HostCaller, HostClient, RpcConnection, RpcError};
pub use ui_ir::{
    ActionPresentation, Align, BadgeSpec, ButtonVariant, DisabledOption, EmptyStateAction,
    ExportFilePayload, GeoJsonFeature, GeoJsonGeometry, HostEffect, ImageOverlayBox, ImageSource,
    ListItem, MapLayerDecl, MediaInfoSummary, OverlayContextAction, PermissionGuard,
    PhotoContextSummary, PreviewOverlayItem, QualityEntry, RecordExporterDecl, SelectOption,
    SemanticTone, Spacing, StudioTemplateDecl, TabItem, TableColumn, TableRow, TextStyle, Tone,
    UiContextSnapshot, UiContribution, UiEvent, UiNode, UiResponse, load_map_layer_geojson,
    load_record_exporter, load_studio_template, load_ui_tree_json,
};

use photo_config::PluginsConfig;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// 当前宿主编译期版本号（来自 workspace package version）。
pub const HOST_VERSION_STR: &str = env!("CARGO_PKG_VERSION");
/// 宿主支持的最高 `plugin.toml` 清单 schema 版本。
pub const HOST_MAX_SCHEMA: u32 = 1;
/// 宿主内置 `ort` 运行时支持的最高 ONNX opset 版本。
pub const HOST_MAX_ONNX_OPSET: u32 = 21;
/// 宿主支持的 WASM Component WIT World 版本列表。
pub const SUPPORTED_WIT_WORLDS: &[&str] = &["pitta:plugin@0.1.0"];

pub fn host_version() -> semver::Version {
    semver::Version::parse(HOST_VERSION_STR).unwrap_or_else(|_| semver::Version::new(0, 2, 0))
}

#[derive(Error, Debug)]
pub enum PluginError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("清单 TOML 解析失败: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("清单 TOML 序列化失败: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ZIP 归档读取失败: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("SemVer 解析失败: {0}")]
    Semver(#[from] semver::Error),
    #[error("网络请求失败: {0}")]
    Http(String),
    #[error("插件清单非法: {0}")]
    InvalidManifest(String),
    #[error("插件与当前宿主不兼容: {0}")]
    Incompatible(String),
    #[error("检测到非法路径穿越: {0}")]
    PathTraversal(String),
    #[error("文件完整性校验失败 ({file}): {reason}")]
    IntegrityMismatch { file: String, reason: String },
    #[error("未找到插件: {0}")]
    PluginNotFound(String),
    #[error("内置或只读插件不支持卸载: {0}")]
    NotUninstallable(String),
    #[error("未找到可回滚的上一版本备份: {0}")]
    NoBackup(String),
    #[error("插件 '{plugin_id}' 缺少所需权限 '{permission}'")]
    PermissionDenied {
        plugin_id: String,
        permission: String,
    },
    #[error("插件 '{plugin_id}' 执行超过 {timeout_ms}ms 超时")]
    RuntimeTimeout { plugin_id: String, timeout_ms: u64 },
    #[error("插件运行时异常: {0}")]
    RuntimeFault(String),
    #[error("操作已取消")]
    Cancelled,
}

/// 插件系统统一门面：封装 5 层扫描、启停依赖解算、原子安装/回滚/卸载与远端版本匹配。
#[derive(Debug, Clone)]
pub struct PluginManager {
    pub env_dir: Option<PathBuf>,
    pub user_dir: Option<PathBuf>,
    pub data_root: Option<PathBuf>,
    pub config: PluginsConfig,
    pub has_global_history: bool,
    pub registry: PluginRegistry,
}

impl PluginManager {
    /// 按宿主标准环境变量与平台路径发现 5 层插件并构建注册表。
    pub fn discover(config: &PluginsConfig, has_global_history: bool) -> Self {
        let env_dir = std::env::var_os("PITTA_PLUGINS_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let user_dir = photo_config::plugins_user_dir().ok();
        let data_root = photo_config::data_root();
        Self::from_dirs(
            env_dir,
            user_dir,
            data_root,
            config.clone(),
            has_global_history,
        )
    }

    /// 按宿主标准环境变量与平台路径发现 5 层插件，并显式指定 `data_root`（便于 CLI/示例调用）。
    pub fn discover_with_data_root(
        data_root: PathBuf,
        config: &PluginsConfig,
        has_global_history: bool,
    ) -> Self {
        let env_dir = std::env::var_os("PITTA_PLUGINS_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let user_dir = photo_config::plugins_user_dir().ok();
        Self::from_dirs(
            env_dir,
            user_dir,
            Some(data_root),
            config.clone(),
            has_global_history,
        )
    }

    /// 使用显式目录构造插件管理器（适合无头冒烟与单元测试）。
    pub fn from_dirs(
        env_dir: Option<PathBuf>,
        user_dir: Option<PathBuf>,
        data_root: Option<PathBuf>,
        config: PluginsConfig,
        has_global_history: bool,
    ) -> Self {
        let registry = PluginRegistry::scan(
            env_dir.as_deref(),
            user_dir.as_deref(),
            data_root.as_deref(),
            &config,
            has_global_history,
            1,
        );
        Self {
            env_dir,
            user_dir,
            data_root,
            config,
            has_global_history,
            registry,
        }
    }

    pub fn reload(&mut self, config: PluginsConfig, has_global_history: bool) {
        self.config = config;
        self.has_global_history = has_global_history;
        let next_gen = self.registry.generation.saturating_add(1);
        self.registry = PluginRegistry::scan(
            self.env_dir.as_deref(),
            self.user_dir.as_deref(),
            self.data_root.as_deref(),
            &self.config,
            self.has_global_history,
            next_gen,
        );
    }

    pub fn rescan(&mut self) {
        let cfg = self.config.clone();
        self.reload(cfg, self.has_global_history);
    }

    pub fn generation(&self) -> u64 {
        self.registry.generation
    }

    pub fn capabilities(&self) -> EffectiveCapabilities {
        self.registry.capabilities.clone()
    }

    pub fn is_plugin_enabled(&self, id: &str) -> bool {
        self.registry
            .get(id)
            .map(|p| p.is_enabled())
            .unwrap_or(false)
    }

    pub fn total_estimated_ram_mb(&self) -> u32 {
        self.registry.capabilities.total_estimated_ram_mb
    }

    /// 启停插件（禁用时自动连带禁用强依赖它的上层插件，返回全部受影响 ID）。
    pub fn set_plugin_enabled(
        &mut self,
        id: &str,
        enabled: bool,
    ) -> Result<Vec<String>, PluginError> {
        if self.registry.get(id).is_none() {
            return Err(PluginError::PluginNotFound(id.to_string()));
        }
        let mut affected = Vec::new();
        if enabled {
            self.config.disabled.remove(id);
            affected.push(id.to_string());
        } else {
            let enabled_manifests: Vec<PluginManifest> = self
                .registry
                .plugins
                .values()
                .filter(|p| p.is_enabled())
                .map(|p| p.manifest.clone())
                .collect();
            let refs: Vec<&PluginManifest> = enabled_manifests.iter().collect();
            let cascade = dependents_affected_by_disable(id, &refs);
            self.config.disabled.insert(id.to_string());
            affected.push(id.to_string());
            for dep in cascade {
                self.config.disabled.insert(dep.clone());
                affected.push(dep);
            }
        }
        self.rescan();
        Ok(affected)
    }

    pub fn dependents_affected_by_disable(&self, id: &str) -> Vec<String> {
        let enabled_manifests: Vec<PluginManifest> = self
            .registry
            .plugins
            .values()
            .filter(|p| p.is_enabled())
            .map(|p| p.manifest.clone())
            .collect();
        let refs: Vec<&PluginManifest> = enabled_manifests.iter().collect();
        dependents_affected_by_disable(id, &refs)
    }

    pub fn install_archive(&mut self, archive_path: &Path) -> Result<InstalledPlugin, PluginError> {
        let user_dir = self
            .user_dir
            .as_deref()
            .ok_or_else(|| PluginError::InvalidManifest("未配置用户插件安装目录".into()))?;
        let installed = installer::install_archive(archive_path, user_dir)?;
        self.rescan();
        Ok(installed)
    }

    pub fn preview_bundle_archive(archive_path: &Path) -> Result<Vec<PluginManifest>, PluginError> {
        installer::preview_bundle_archive(archive_path)
    }

    pub fn install_bundle_archive(
        &mut self,
        archive_path: &Path,
    ) -> Result<Vec<InstalledPlugin>, PluginError> {
        let user_dir = self
            .user_dir
            .as_deref()
            .ok_or_else(|| PluginError::InvalidManifest("未配置用户插件安装目录".into()))?;
        let (_bundle, installed) = installer::install_bundle_archive(archive_path, user_dir)?;
        self.rescan();
        Ok(installed)
    }

    pub fn install_directory(&mut self, dir: &Path) -> Result<InstalledPlugin, PluginError> {
        let user_dir = self
            .user_dir
            .as_deref()
            .ok_or_else(|| PluginError::InvalidManifest("未配置用户插件安装目录".into()))?;
        let installed = installer::install_directory(dir, user_dir)?;
        self.rescan();
        Ok(installed)
    }

    pub fn rollback_plugin(&mut self, id: &str) -> Result<InstalledPlugin, PluginError> {
        let user_dir = self
            .user_dir
            .as_deref()
            .ok_or_else(|| PluginError::InvalidManifest("未配置用户插件安装目录".into()))?;
        let rolled = installer::rollback_plugin(id, user_dir)?;
        self.rescan();
        Ok(rolled)
    }

    pub fn uninstall_plugin(&mut self, id: &str) -> Result<(), PluginError> {
        let plugin = self
            .registry
            .get(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;
        if !plugin.origin.is_uninstallable() {
            return Err(PluginError::NotUninstallable(id.to_string()));
        }
        let user_dir = self
            .user_dir
            .as_deref()
            .ok_or_else(|| PluginError::NotUninstallable(id.to_string()))?;
        let install_dir = plugin
            .install_dir
            .clone()
            .ok_or_else(|| PluginError::NotUninstallable(id.to_string()))?;

        installer::uninstall_plugin_dir(id, &install_dir, user_dir)?;
        self.config.disabled.remove(id);
        self.rescan();
        Ok(())
    }

    pub fn verify_plugin_files(&self, id: &str) -> Result<Vec<FileVerifyResult>, PluginError> {
        self.registry.verify_plugin_files(id)
    }

    pub fn resolve_remote_registry(&self, remote: &RemoteRegistry) -> Vec<ReleaseResolution> {
        let host_ver = host_version();
        remote
            .plugins
            .iter()
            .map(|p| {
                resolve_best_release(
                    p,
                    &host_ver,
                    HOST_MAX_ONNX_OPSET,
                    SUPPORTED_WIT_WORLDS,
                    "desktop",
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_plugin_manager_facade_lifecycle() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user");
        let data_root = tmp.path().join("data_root");
        let pre_dir = data_root.join("plugins");
        std::fs::create_dir_all(&pre_dir).unwrap();
        // 官方业务插件是外部插件包：测试从仓库根 external-plugins 复制到随包预装层。
        let tpl_root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../external-plugins");
        for entry in std::fs::read_dir(&tpl_root).unwrap() {
            let dir = entry.unwrap().path();
            let toml = dir.join("plugin.toml");
            if !toml.is_file() {
                continue;
            }
            let manifest = PluginManifest::from_toml_file(&toml).unwrap();
            if !manifest.id.starts_with("pitta.bundled.") {
                continue;
            }
            let dst = pre_dir.join(&manifest.id);
            std::fs::create_dir_all(&dst).unwrap();
            std::fs::copy(&toml, dst.join("plugin.toml")).unwrap();
        }
        let mut mgr = PluginManager::from_dirs(
            None,
            Some(user_dir.clone()),
            Some(data_root),
            PluginsConfig::default(),
            true,
        );
        assert_eq!(mgr.generation(), 1);
        assert!(mgr.is_plugin_enabled("pitta.bundled.birding-atlas"));
        assert!(mgr.is_plugin_enabled("pitta.bundled.birding-records"));

        // 禁用 birding-atlas 连带禁用 birding-records
        let affected = mgr
            .set_plugin_enabled("pitta.bundled.birding-atlas", false)
            .unwrap();
        assert!(affected.contains(&"pitta.bundled.birding-atlas".to_string()));
        assert!(affected.contains(&"pitta.bundled.birding-records".to_string()));
        assert!(!mgr.is_plugin_enabled("pitta.bundled.birding-atlas"));
        assert!(!mgr.is_plugin_enabled("pitta.bundled.birding-records"));
        assert_eq!(mgr.generation(), 2);

        // 随包预装插件只读，不可卸载
        assert!(matches!(
            mgr.uninstall_plugin("pitta.bundled.footprint-map"),
            Err(PluginError::NotUninstallable(_))
        ));
    }

    #[test]
    fn test_uninstall_uses_actual_install_dir_and_rejects_env_override() {
        let tmp = TempDir::new().unwrap();
        let env_dir = tmp.path().join("env");
        let user_dir = tmp.path().join("user");
        // 用户插件安装在自定义目录名 custom-folder（与 manifest.id 不同）
        let custom_dir = user_dir.join("custom-folder");
        std::fs::create_dir_all(&custom_dir).unwrap();
        std::fs::write(
            custom_dir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.custom-folder-plugin"
name = "自定义目录插件"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
"#,
        )
        .unwrap();

        // EnvOverride 插件不可卸载
        let env_plugin_dir = env_dir.join("org.example.env-plugin");
        std::fs::create_dir_all(&env_plugin_dir).unwrap();
        std::fs::write(
            env_plugin_dir.join("plugin.toml"),
            r#"
schema = 1
id = "org.example.env-plugin"
name = "环境变量覆盖插件"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
"#,
        )
        .unwrap();

        let mut mgr = PluginManager::from_dirs(
            Some(env_dir),
            Some(user_dir),
            None,
            PluginsConfig::default(),
            false,
        );

        assert!(matches!(
            mgr.uninstall_plugin("org.example.env-plugin"),
            Err(PluginError::NotUninstallable(_))
        ));
        assert!(env_plugin_dir.exists());

        mgr.uninstall_plugin("org.example.custom-folder-plugin")
            .unwrap();
        assert!(!custom_dir.exists(), "应删除插件实际 install_dir");
        assert!(
            mgr.registry
                .get("org.example.custom-folder-plugin")
                .is_none()
        );
    }

    #[test]
    fn test_plugin_manager_preview_and_install_bundle_archive() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user");

        let make_pp = |id: &str, name: &str| -> Vec<u8> {
            let plugin_dir = tmp.path().join(format!("src-{id}"));
            std::fs::create_dir_all(&plugin_dir).unwrap();
            std::fs::write(
                plugin_dir.join("plugin.toml"),
                format!(
                    r#"
schema = 1
id = "{id}"
name = "{name}"
version = "1.0.0"
category = "view"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "ui.tool_window"
driver = "declarative_ui"
"#
                ),
            )
            .unwrap();
            let pp_path = tmp.path().join(format!("{id}.pp"));
            installer::create_plugin_archive(&plugin_dir, &pp_path).unwrap();
            std::fs::read(&pp_path).unwrap()
        };

        let pp_a = make_pp("org.example.bundle-a", "Bundle Plugin A");
        let pp_b = make_pp("org.example.bundle-b", "Bundle Plugin B");

        let bundle_path = tmp.path().join("sample.ppb");
        {
            let file = std::fs::File::create(&bundle_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("ppb.toml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                br#"
schema = 1
id = "org.example.sample-bundle"
name = "Sample Bundle"
version = "1.0.0"
plugins = ["org.example.bundle-a", "org.example.bundle-b"]
"#,
            )
            .unwrap();
            zw.start_file("plugins/a.pp", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&pp_a).unwrap();
            zw.start_file("plugins/b.pp", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&pp_b).unwrap();
            zw.finish().unwrap();
        }

        let preview = PluginManager::preview_bundle_archive(&bundle_path).unwrap();
        assert_eq!(preview.len(), 2);
        let preview_ids: Vec<&str> = preview.iter().map(|m| m.id.as_str()).collect();
        assert!(preview_ids.contains(&"org.example.bundle-a"));
        assert!(preview_ids.contains(&"org.example.bundle-b"));

        let mut mgr = PluginManager::from_dirs(
            None,
            Some(user_dir.clone()),
            None,
            PluginsConfig::default(),
            false,
        );
        assert_eq!(mgr.generation(), 1);

        let installed = mgr.install_bundle_archive(&bundle_path).unwrap();
        assert_eq!(installed.len(), 2);
        assert_eq!(
            mgr.generation(),
            2,
            "安装套装后必须调用 rescan 递增 generation"
        );
        assert!(mgr.is_plugin_enabled("org.example.bundle-a"));
        assert!(mgr.is_plugin_enabled("org.example.bundle-b"));
        assert!(user_dir.join("org.example.bundle-a").is_dir());
        assert!(user_dir.join("org.example.bundle-b").is_dir());
    }
}
