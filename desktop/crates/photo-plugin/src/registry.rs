use crate::PluginError;
use crate::capabilities::{EffectiveCapabilities, check_manifest_compat, missing_requires_for};
use crate::extension_points::{ExtensionPointId, validate_manifest_extensions};
use crate::legacy::synthesize_legacy_plugins;
use crate::manifest::PluginManifest;
use photo_config::{BirdingWorkflowMode, PluginsConfig};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 插件来源层（按优先级从高到低排列：1 > 2 > 3 > 4 > 5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PluginOrigin {
    EnvOverride,
    UserDownloaded,
    Preinstalled,
    LegacyMapped,
}

impl PluginOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::EnvOverride => "环境变量覆盖",
            Self::UserDownloaded => "用户已下载",
            Self::Preinstalled => "随包预装",
            Self::LegacyMapped => "兼容目录映射",
        }
    }

    pub fn is_writable(self) -> bool {
        matches!(self, Self::EnvOverride | Self::UserDownloaded)
    }

    pub fn is_uninstallable(self) -> bool {
        matches!(self, Self::UserDownloaded)
    }
}

/// 单个已安装/内置插件的运行状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    Enabled,
    Disabled,
    Incompatible { reason: String },
    Faulted { reason: String },
}

/// 注册表中的已发现插件条目。
#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub origin: PluginOrigin,
    pub state: PluginState,
    pub install_dir: Option<PathBuf>,
    pub asset_paths: BTreeMap<String, PathBuf>,
    pub has_backup: bool,
    pub shadows_preinstalled: bool,
    pub missing_requires: Vec<String>,
}

impl InstalledPlugin {
    pub fn is_enabled(&self) -> bool {
        matches!(self.state, PluginState::Enabled)
    }

    /// 故障插件的具体原因（非 `Faulted` 状态返回 `None`）。
    pub fn faulted_reason(&self) -> Option<&str> {
        match &self.state {
            PluginState::Faulted { reason } => Some(reason.as_str()),
            _ => None,
        }
    }

    /// 解析插件包内相对资产路径（支持 `LegacyMapped` 跨目录资产映射与普通目录安装）。
    /// 强制校验相对路径并经 `canonicalize()` 防止 `..` 或符号链接逃逸插件目录。
    pub fn resolve_asset(&self, rel: &str) -> Option<PathBuf> {
        crate::manifest::FileDecl::validate_relative_path(rel).ok()?;
        if let Some(mapped) = self.asset_paths.get(rel) {
            return mapped.exists().then(|| mapped.clone());
        }
        let dir = self.install_dir.as_ref()?;
        let canon_dir = dir.canonicalize().ok()?;
        let candidate = dir.join(rel);
        let canon_candidate = candidate.canonicalize().ok()?;
        if !canon_candidate.starts_with(&canon_dir) {
            return None;
        }
        Some(strip_windows_verbatim(canon_candidate))
    }
}

/// Windows 下剥离 `canonicalize()` 附加的 `\\?\` 扩展前缀（避免 ONNX / SQLite / 外部工具不识别），
/// 长路径（>= 260 字符）保留扩展前缀以维持系统可访问性。
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let Some(raw) = path.to_str() else {
            return path;
        };
        if let Some(rest) = raw
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        {
            let unc = format!(r"\\{rest}");
            if unc.encode_utf16().count() < 260 {
                return PathBuf::from(unc);
            }
            return path;
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/')
                && rest.encode_utf16().count() < 260
            {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

/// 单文件完整性校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVerifyResult {
    pub path: String,
    pub expected_size: u64,
    pub actual_size: Option<u64>,
    pub expected_sha256: String,
    pub actual_sha256: Option<String>,
    pub ok: bool,
    pub error: Option<String>,
}

/// 5 层插件注册表：扫描与覆盖合并、升级越界自动隔离、依赖状态解算、代数计数。
#[derive(Debug, Clone)]
pub struct PluginRegistry {
    pub generation: u64,
    pub plugins: BTreeMap<String, InstalledPlugin>,
    pub capabilities: EffectiveCapabilities,
    pub scan_warnings: Vec<String>,
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self {
            generation: 0,
            plugins: BTreeMap::new(),
            capabilities: EffectiveCapabilities::default(),
            scan_warnings: Vec::new(),
        }
    }
}

struct CandidateEntry {
    manifest: PluginManifest,
    origin: PluginOrigin,
    install_dir: Option<PathBuf>,
    asset_paths: BTreeMap<String, PathBuf>,
}

impl PluginRegistry {
    /// 扫描 5 层目录并合成能力快照（`generation` 每次递增）。
    pub fn scan(
        env_dir: Option<&Path>,
        user_dir: Option<&Path>,
        data_root: Option<&Path>,
        config: &PluginsConfig,
        has_global_history: bool,
        generation: u64,
    ) -> Self {
        let host_ver = crate::host_version();
        let mut scan_warnings = Vec::new();
        let mut preinstalled_ids = BTreeSet::new();
        let mut by_id: BTreeMap<String, CandidateEntry> = BTreeMap::new();

        // 4. LegacyMapped（<data_root>/models + <data_root>/data/taxon）
        if let Some(root) = data_root {
            for leg in synthesize_legacy_plugins(root) {
                by_id.insert(
                    leg.manifest.id.clone(),
                    CandidateEntry {
                        manifest: leg.manifest,
                        origin: PluginOrigin::LegacyMapped,
                        install_dir: Some(leg.root_dir),
                        asset_paths: leg.asset_paths,
                    },
                );
            }

            // 3. Preinstalled（<data_root>/plugins/）
            let pre_dir = root.join("plugins");
            for (manifest, dir) in scan_plugin_dir(&pre_dir, &mut scan_warnings) {
                preinstalled_ids.insert(manifest.id.clone());
                by_id.insert(
                    manifest.id.clone(),
                    CandidateEntry {
                        manifest,
                        origin: PluginOrigin::Preinstalled,
                        install_dir: Some(dir),
                        asset_paths: BTreeMap::new(),
                    },
                );
            }
        }

        // 2. UserDownloaded
        if let Some(udir) = user_dir {
            for (manifest, dir) in scan_plugin_dir(udir, &mut scan_warnings) {
                by_id.insert(
                    manifest.id.clone(),
                    CandidateEntry {
                        manifest,
                        origin: PluginOrigin::UserDownloaded,
                        install_dir: Some(dir),
                        asset_paths: BTreeMap::new(),
                    },
                );
            }
        }

        // 1. EnvOverride（最高优先级；当 env_dir 与 user_dir 指向同一目录时不覆盖 UserDownloaded）
        let same_as_user_dir = match (env_dir, user_dir) {
            (Some(e), Some(u)) => {
                e == u
                    || matches!(
                        (e.canonicalize(), u.canonicalize()),
                        (Ok(ce), Ok(cu)) if ce == cu
                    )
            }
            _ => false,
        };
        if !same_as_user_dir && let Some(edir) = env_dir {
            for (manifest, dir) in scan_plugin_dir(edir, &mut scan_warnings) {
                by_id.insert(
                    manifest.id.clone(),
                    CandidateEntry {
                        manifest,
                        origin: PluginOrigin::EnvOverride,
                        install_dir: Some(dir),
                        asset_paths: BTreeMap::new(),
                    },
                );
            }
        }

        // 初步判定 4D 兼容性与显式禁用状态
        let mut installed: BTreeMap<String, InstalledPlugin> = BTreeMap::new();

        for (id, entry) in by_id {
            let compat = check_manifest_compat(
                &entry.manifest,
                &host_ver,
                crate::HOST_MAX_SCHEMA,
                crate::HOST_MAX_ONNX_OPSET,
                crate::SUPPORTED_WIT_WORLDS,
                "desktop",
            );
            let has_backup = user_dir
                .map(|u| u.join(".backup").join(&id).join("plugin.toml").is_file())
                .unwrap_or(false);
            let shadows_preinstalled = matches!(
                entry.origin,
                PluginOrigin::UserDownloaded | PluginOrigin::EnvOverride
            ) && preinstalled_ids.contains(&id);

            let state = if !compat.compatible {
                PluginState::Incompatible {
                    reason: compat.summary().unwrap_or_else(|| "版本不兼容".into()),
                }
            } else if let Err(err) = validate_manifest_extensions(&entry.manifest) {
                let reason = err.to_string();
                scan_warnings.push(format!(
                    "插件 '{}' 扩展点声明无效，已标记故障: {reason}",
                    entry.manifest.id
                ));
                PluginState::Faulted { reason }
            } else if config.disabled.contains(&id) {
                PluginState::Disabled
            } else {
                PluginState::Enabled
            };

            installed.insert(
                id,
                InstalledPlugin {
                    manifest: entry.manifest,
                    origin: entry.origin,
                    state,
                    install_dir: entry.install_dir,
                    asset_paths: entry.asset_paths,
                    has_backup,
                    shadows_preinstalled,
                    missing_requires: Vec::new(),
                },
            );
        }

        // 处理 BirdingWorkflowMode（Auto / Enabled / Disabled）
        let birding_workflow_ids: BTreeSet<String> = installed
            .keys()
            .filter(|id| crate::plugin_ids::is_birding_workflow_plugin(id))
            .cloned()
            .collect();
        let has_aves_ai = installed.values().any(|p| {
            p.is_enabled()
                && p.manifest.extensions.iter().any(|ext| match ext.point {
                    ExtensionPointId::RecognizeSpecialist => {
                        ext.domains().iter().any(|d| d == "Aves")
                            || ext.trigger_classes().iter().any(|c| c == "bird")
                    }
                    ExtensionPointId::RecognizeDetector => {
                        ext.provided_classes().iter().any(|c| c == "bird")
                            || ext.is_bird_specialist()
                    }
                    ExtensionPointId::RecognizeTaxonIndex => true,
                    _ => false,
                })
        });

        for bw_id in &birding_workflow_ids {
            if let Some(p) = installed.get_mut(bw_id)
                && !matches!(
                    p.state,
                    PluginState::Incompatible { .. } | PluginState::Faulted { .. }
                )
            {
                match config.birding_workflow {
                    BirdingWorkflowMode::Disabled => {
                        p.state = PluginState::Disabled;
                    }
                    BirdingWorkflowMode::Enabled => {
                        if !config.disabled.contains(bw_id) {
                            p.state = PluginState::Enabled;
                        }
                    }
                    BirdingWorkflowMode::Auto => {
                        if !config.disabled.contains(bw_id) && (has_aves_ai || has_global_history) {
                            p.state = PluginState::Enabled;
                        } else {
                            p.state = PluginState::Disabled;
                        }
                    }
                }
            }
        }

        // 不动点迭代校验 requires：未满足强依赖的插件自动退为 Disabled 并记录 missing_requires
        loop {
            let enabled_manifests: Vec<PluginManifest> = installed
                .values()
                .filter(|p| p.is_enabled())
                .map(|p| p.manifest.clone())
                .collect();
            let enabled_refs: Vec<&PluginManifest> = enabled_manifests.iter().collect();

            let mut changed = false;
            for plugin in installed.values_mut() {
                if matches!(
                    plugin.state,
                    PluginState::Incompatible { .. } | PluginState::Faulted { .. }
                ) {
                    continue;
                }
                let missing = missing_requires_for(&plugin.manifest, &enabled_refs);
                plugin.missing_requires = missing.clone();
                if plugin.is_enabled() && !missing.is_empty() {
                    plugin.state = PluginState::Disabled;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let enabled_manifests: Vec<&PluginManifest> = installed
            .values()
            .filter(|p| p.is_enabled())
            .map(|p| &p.manifest)
            .collect();
        let mut capabilities = EffectiveCapabilities::from_enabled_manifests(enabled_manifests);
        // 记录已启用插件的来源层，供 capability 查询区分内置与外部插件
        for (id, plugin) in &installed {
            if plugin.is_enabled() {
                capabilities.origins.insert(id.clone(), plugin.origin);
            }
        }
        // 记录安装目录，供原生进程插件（`[process]`）解析相对可执行文件路径。
        let dirs: std::collections::BTreeMap<String, std::path::PathBuf> = installed
            .iter()
            .filter_map(|(id, p)| p.install_dir.clone().map(|d| (id.clone(), d)))
            .collect();
        for binding in &mut capabilities.bindings {
            binding.install_dir = dirs.get(&binding.plugin_id).cloned();
        }

        Self {
            generation,
            plugins: installed,
            capabilities,
            scan_warnings,
        }
    }

    pub fn get(&self, id: &str) -> Option<&InstalledPlugin> {
        self.plugins.get(id)
    }

    pub fn all(&self) -> impl Iterator<Item = &InstalledPlugin> {
        self.plugins.values()
    }

    pub fn incompatible_plugins(&self) -> Vec<&InstalledPlugin> {
        self.plugins
            .values()
            .filter(|p| matches!(p.state, PluginState::Incompatible { .. }))
            .collect()
    }

    /// 校验指定已安装插件的 `[[files]]` 磁盘大小与 SHA-256 完整性。
    pub fn verify_plugin_files(&self, id: &str) -> Result<Vec<FileVerifyResult>, PluginError> {
        let plugin = self
            .plugins
            .get(id)
            .ok_or_else(|| PluginError::PluginNotFound(id.to_string()))?;

        let mut results = Vec::with_capacity(plugin.manifest.files.len());
        for file in &plugin.manifest.files {
            let Some(path) = plugin.resolve_asset(&file.path) else {
                results.push(FileVerifyResult {
                    path: file.path.clone(),
                    expected_size: file.size_bytes,
                    actual_size: None,
                    expected_sha256: file.sha256.clone(),
                    actual_sha256: None,
                    ok: false,
                    error: Some("文件缺失".into()),
                });
                continue;
            };

            let meta = match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    results.push(FileVerifyResult {
                        path: file.path.clone(),
                        expected_size: file.size_bytes,
                        actual_size: None,
                        expected_sha256: file.sha256.clone(),
                        actual_sha256: None,
                        ok: false,
                        error: Some(e.to_string()),
                    });
                    continue;
                }
            };

            let actual_size = meta.len();
            if file.sha256.is_empty() {
                let ok = actual_size == file.size_bytes;
                results.push(FileVerifyResult {
                    path: file.path.clone(),
                    expected_size: file.size_bytes,
                    actual_size: Some(actual_size),
                    expected_sha256: String::new(),
                    actual_sha256: None,
                    ok,
                    error: (!ok).then(|| {
                        format!(
                            "文件大小不匹配: 期望 {}, 实际 {}",
                            file.size_bytes, actual_size
                        )
                    }),
                });
                continue;
            }

            match sha256_file_hex(&path) {
                Ok(actual_sha) => {
                    let ok = actual_size == file.size_bytes
                        && actual_sha.eq_ignore_ascii_case(&file.sha256);
                    let error = if ok {
                        None
                    } else if actual_size != file.size_bytes {
                        Some(format!(
                            "文件大小不匹配: 期望 {}, 实际 {}",
                            file.size_bytes, actual_size
                        ))
                    } else {
                        Some(format!(
                            "SHA-256 不匹配: 期望 {}, 实际 {}",
                            file.sha256, actual_sha
                        ))
                    };
                    results.push(FileVerifyResult {
                        path: file.path.clone(),
                        expected_size: file.size_bytes,
                        actual_size: Some(actual_size),
                        expected_sha256: file.sha256.clone(),
                        actual_sha256: Some(actual_sha),
                        ok,
                        error,
                    });
                }
                Err(e) => {
                    results.push(FileVerifyResult {
                        path: file.path.clone(),
                        expected_size: file.size_bytes,
                        actual_size: Some(actual_size),
                        expected_sha256: file.sha256.clone(),
                        actual_sha256: None,
                        ok: false,
                        error: Some(e.to_string()),
                    });
                }
            }
        }
        Ok(results)
    }
}

pub(crate) fn sha256_file_hex(path: &Path) -> Result<String, PluginError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hex_lower(&hasher.finalize()))
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn scan_plugin_dir(dir: &Path, warnings: &mut Vec<String>) -> Vec<(PluginManifest, PathBuf)> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let toml_path = path.join("plugin.toml");
        if !toml_path.is_file() {
            continue;
        }
        match PluginManifest::from_toml_file(&toml_path) {
            Ok(manifest) => found.push((manifest, path)),
            Err(e) => {
                let msg = format!("解析 {} 失败: {e}", toml_path.display());
                tracing::warn!("{msg}");
                warnings.push(msg);
            }
        }
    }
    found.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_test_plugin(root: &Path, id: &str, version: &str, pitta_req: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let payload = format!("payload-{id}-{version}");
        std::fs::write(dir.join("data.bin"), payload.as_bytes()).unwrap();
        let sha = sha256_file_hex(&dir.join("data.bin")).unwrap();
        let toml = format!(
            r#"
schema = 1
id = "{id}"
name = "Plugin {id}"
version = "{version}"
category = "recognition"
pitta_version = "{pitta_req}"
license = "MIT"
commercial_ok = true

[process]
command = "plugin-bin"

[[extensions]]
point = "recognize.detector"
driver = "process"
classes = ["bird"]

[[files]]
path = "data.bin"
size_bytes = {}
sha256 = "{sha}"
"#,
            payload.len()
        );
        std::fs::write(dir.join("plugin.toml"), toml).unwrap();
    }

    fn write_test_plugin_with_driver(
        root: &Path,
        id: &str,
        version: &str,
        point: &str,
        driver: &str,
    ) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = format!(
            r#"
schema = 1
id = "{id}"
name = "Plugin {id}"
version = "{version}"
category = "interop"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "{point}"
driver = "{driver}"
"#
        );
        std::fs::write(dir.join("plugin.toml"), toml).unwrap();
    }

    /// 把 external-plugins 中的 13 个官方业务插件复制到预装插件目录。
    fn write_official_templates(root: &Path) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        let tpl_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../external-plugins");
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
            let dst = root.join(&manifest.id);
            std::fs::create_dir_all(&dst).unwrap();
            std::fs::copy(&toml, dst.join("plugin.toml")).unwrap();
            ids.insert(manifest.id);
        }
        assert_eq!(ids.len(), 13, "external-plugins 应包含 13 个官方业务插件");
        ids
    }

    #[test]
    fn test_5_layer_precedence_and_quarantine() {
        let tmp = TempDir::new().unwrap();
        let env_dir = tmp.path().join("env");
        let user_dir = tmp.path().join("user");
        let data_root = tmp.path().join("data_root");
        let pre_dir = data_root.join("plugins");
        write_official_templates(&pre_dir);

        // 同 ID 在 Preinstalled(1.0.0), UserDownloaded(1.1.0), EnvOverride(1.2.0)
        write_test_plugin(&pre_dir, "pitta.detector.bird", "1.0.0", ">=0.2.0, <2.0.0");
        write_test_plugin(&user_dir, "pitta.detector.bird", "1.1.0", ">=0.2.0, <2.0.0");
        write_test_plugin(&env_dir, "pitta.detector.bird", "1.2.0", ">=0.2.0, <2.0.0");

        // 越界版本插件 → Incompatible 隔离态但不删盘
        write_test_plugin(&user_dir, "pitta.future.only", "2.0.0", ">=99.0.0");

        let reg = PluginRegistry::scan(
            Some(&env_dir),
            Some(&user_dir),
            Some(&data_root),
            &PluginsConfig::default(),
            false,
            1,
        );

        let bird = reg.get("pitta.detector.bird").unwrap();
        assert_eq!(bird.origin, PluginOrigin::EnvOverride);
        assert_eq!(bird.manifest.version, "1.2.0");
        assert!(bird.shadows_preinstalled);
        assert!(bird.is_enabled());

        // 存在 bird 检测器时，BirdingWorkflowMode::Auto 自动激活 birding-atlas、birding-records、bird-pose-tagger 与 birdreport-sync
        assert!(reg.get("pitta.bundled.birding-atlas").unwrap().is_enabled());
        assert!(
            reg.get("pitta.bundled.birding-records")
                .unwrap()
                .is_enabled()
        );
        assert!(
            reg.get("pitta.bundled.bird-pose-tagger")
                .unwrap()
                .is_enabled()
        );
        assert!(
            reg.get("pitta.bundled.birdreport-sync")
                .unwrap()
                .is_enabled()
        );
        assert!(reg.get("pitta.bundled.ebird-sync").unwrap().is_enabled());
        assert!(reg.capabilities.has_image_taggers);

        // 越界插件进入 Incompatible 隔离态
        let future = reg.get("pitta.future.only").unwrap();
        assert!(matches!(future.state, PluginState::Incompatible { .. }));
        assert!(
            user_dir
                .join("pitta.future.only")
                .join("plugin.toml")
                .is_file()
        );

        // 文件校验通过
        let checks = reg.verify_plugin_files("pitta.detector.bird").unwrap();
        assert_eq!(checks.len(), 1);
        assert!(checks[0].ok);
    }

    #[test]
    fn test_birding_workflow_auto_off_when_no_aves_or_history() {
        let tmp = TempDir::new().unwrap();
        let data_root = tmp.path().join("data_root");
        write_official_templates(&data_root.join("plugins"));
        let reg = PluginRegistry::scan(
            None,
            None,
            Some(&data_root),
            &PluginsConfig::default(),
            false,
            1,
        );
        assert!(!reg.get("pitta.bundled.birding-atlas").unwrap().is_enabled());
        assert!(
            !reg.get("pitta.bundled.birding-records")
                .unwrap()
                .is_enabled()
        );
        assert!(
            !reg.get("pitta.bundled.bird-pose-tagger")
                .unwrap()
                .is_enabled()
        );
        assert!(
            !reg.get("pitta.bundled.birdreport-sync")
                .unwrap()
                .is_enabled()
        );
        assert!(!reg.get("pitta.bundled.ebird-sync").unwrap().is_enabled());
        assert!(!reg.capabilities.has_image_taggers);
        // 非观鸟工作流插件保持启用
        assert!(reg.get("pitta.bundled.footprint-map").unwrap().is_enabled());
        assert_eq!(reg.all().count(), 13);

        // 若有 global.db 历史记录，Auto 自动开启观鸟工作流插件
        let reg_hist = PluginRegistry::scan(
            None,
            None,
            Some(&data_root),
            &PluginsConfig::default(),
            true,
            2,
        );
        assert!(
            reg_hist
                .get("pitta.bundled.birding-atlas")
                .unwrap()
                .is_enabled()
        );
        assert!(
            reg_hist
                .get("pitta.bundled.birding-records")
                .unwrap()
                .is_enabled()
        );
        assert!(
            reg_hist
                .get("pitta.bundled.bird-pose-tagger")
                .unwrap()
                .is_enabled()
        );
        assert!(
            reg_hist
                .get("pitta.bundled.birdreport-sync")
                .unwrap()
                .is_enabled()
        );
        assert!(
            reg_hist
                .get("pitta.bundled.ebird-sync")
                .unwrap()
                .is_enabled()
        );
        assert!(reg_hist.capabilities.has_image_taggers);
    }

    #[test]
    fn test_registry_fills_origins_for_enabled_plugins() {
        let tmp = TempDir::new().unwrap();
        let data_root = tmp.path().join("data_root");
        write_official_templates(&data_root.join("plugins"));
        let reg = PluginRegistry::scan(
            None,
            None,
            Some(&data_root),
            &PluginsConfig::default(),
            false,
            1,
        );
        assert_eq!(
            reg.capabilities.origins.get("pitta.bundled.footprint-map"),
            Some(&PluginOrigin::Preinstalled)
        );
        // 自动关闭的观鸟工作流插件不进入已启用来源表
        assert!(
            !reg.capabilities
                .origins
                .contains_key("pitta.bundled.bird-pose-tagger")
        );
        assert!(
            !reg.capabilities
                .is_enabled("pitta.bundled.bird-pose-tagger")
        );

        let reg_hist = PluginRegistry::scan(
            None,
            None,
            Some(&data_root),
            &PluginsConfig::default(),
            true,
            2,
        );
        assert_eq!(
            reg_hist
                .capabilities
                .origins
                .get("pitta.bundled.bird-pose-tagger"),
            Some(&PluginOrigin::Preinstalled)
        );
        assert!(
            reg_hist
                .capabilities
                .is_enabled("pitta.bundled.bird-pose-tagger")
        );
    }

    #[test]
    fn test_scan_marks_invalid_extension_driver_as_faulted_with_reason() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user");
        write_test_plugin_with_driver(
            &user_dir,
            "org.example.bad-ext",
            "1.0.0",
            "metadata.sidecar",
            "builtin_x",
        );
        write_test_plugin_with_driver(
            &user_dir,
            "org.example.good-ext",
            "1.0.0",
            "metadata.sidecar",
            "process",
        );
        // process 驱动需要 [process] 配置，这里单独写一个缺配置的故障插件
        let reg = PluginRegistry::scan(
            None,
            Some(&user_dir),
            None,
            &PluginsConfig::default(),
            false,
            1,
        );
        let bad = reg.get("org.example.bad-ext").unwrap();
        assert!(matches!(bad.state, PluginState::Faulted { .. }));
        let reason = bad.faulted_reason().expect("故障插件应记录 faulted_reason");
        assert!(
            reason.contains("不支持") || reason.contains("驱动"),
            "实际原因: {reason}"
        );
        assert!(!reg.capabilities.is_enabled("org.example.bad-ext"));
        assert!(
            reg.scan_warnings
                .iter()
                .any(|w| w.contains("org.example.bad-ext"))
        );

        let good = reg.get("org.example.good-ext").unwrap();
        assert!(matches!(good.state, PluginState::Faulted { .. }));
        assert!(good.faulted_reason().unwrap().contains("[process]"));
    }

    #[test]
    fn test_resolve_asset_rejects_traversal_and_escaping_symlink() {
        let tmp = TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("plugin");
        std::fs::create_dir_all(plugin_dir.join("assets")).unwrap();
        std::fs::write(plugin_dir.join("assets/ok.png"), b"png").unwrap();
        let secret = tmp.path().join("secret.txt");
        std::fs::write(&secret, b"top-secret").unwrap();

        let manifest = PluginManifest::from_toml_str(
            r#"
schema = 1
id = "org.example.asset-check"
name = "Asset Check"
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
        let inst = InstalledPlugin {
            manifest,
            origin: PluginOrigin::UserDownloaded,
            state: PluginState::Enabled,
            install_dir: Some(plugin_dir.clone()),
            asset_paths: BTreeMap::new(),
            has_backup: false,
            shadows_preinstalled: false,
            missing_requires: Vec::new(),
        };

        assert!(inst.resolve_asset("assets/ok.png").is_some());
        assert!(inst.resolve_asset("../secret.txt").is_none());
        assert!(inst.resolve_asset("assets/../../secret.txt").is_none());
        assert!(inst.resolve_asset("/etc/passwd").is_none());
        assert!(inst.resolve_asset("C:\\Windows\\win.ini").is_none());
        assert!(inst.resolve_asset("C:secret.txt").is_none());

        #[cfg(unix)]
        {
            let link = plugin_dir.join("assets/escape.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(
                inst.resolve_asset("assets/escape.txt").is_none(),
                "指向插件目录外的符号链接必须被 resolve_asset 拒绝"
            );
        }
    }

    #[test]
    fn test_birding_workflow_preserves_faulted_state_and_env_override_not_uninstallable() {
        assert!(!PluginOrigin::EnvOverride.is_uninstallable());
        assert!(PluginOrigin::UserDownloaded.is_uninstallable());
        assert!(!PluginOrigin::Preinstalled.is_uninstallable());
        assert!(!PluginOrigin::LegacyMapped.is_uninstallable());

        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user");
        // 构造一个驱动非法（Faulted）的观鸟工作流插件 pitta.bundled.birding-atlas
        write_test_plugin_with_driver(
            &user_dir,
            "pitta.bundled.birding-atlas",
            "0.2.0",
            "ui.center_view",
            "broken_driver",
        );

        let mut cfg_enabled = PluginsConfig::default();
        cfg_enabled.birding_workflow = BirdingWorkflowMode::Enabled;
        let reg_enabled = PluginRegistry::scan(None, Some(&user_dir), None, &cfg_enabled, true, 1);
        let atlas_enabled = reg_enabled.get("pitta.bundled.birding-atlas").unwrap();
        assert!(
            matches!(atlas_enabled.state, PluginState::Faulted { .. }),
            "BirdingWorkflowMode::Enabled 不得把 Faulted 插件翻回 Enabled: {:?}",
            atlas_enabled.state
        );

        let mut cfg_auto = PluginsConfig::default();
        cfg_auto.birding_workflow = BirdingWorkflowMode::Auto;
        let reg_auto = PluginRegistry::scan(None, Some(&user_dir), None, &cfg_auto, true, 2);
        let atlas_auto = reg_auto.get("pitta.bundled.birding-atlas").unwrap();
        assert!(
            matches!(atlas_auto.state, PluginState::Faulted { .. }),
            "BirdingWorkflowMode::Auto 不得把 Faulted 插件翻回 Enabled: {:?}",
            atlas_auto.state
        );
    }

    #[test]
    fn test_same_env_and_user_dir_preserves_user_downloaded_origin() {
        let tmp = TempDir::new().unwrap();
        let shared = tmp.path().join("shared_plugins");
        let distinct_env = tmp.path().join("env_plugins");
        write_test_plugin_with_driver(
            &shared,
            "org.example.shared-plugin",
            "1.0.0",
            "ui.tool_window",
            "declarative_ui",
        );
        write_test_plugin_with_driver(
            &distinct_env,
            "org.example.env-only",
            "1.0.0",
            "ui.tool_window",
            "declarative_ui",
        );

        let reg_same = PluginRegistry::scan(
            Some(&shared),
            Some(&shared),
            None,
            &PluginsConfig::default(),
            false,
            1,
        );
        let same_plugin = reg_same.get("org.example.shared-plugin").unwrap();
        assert_eq!(same_plugin.origin, PluginOrigin::UserDownloaded);
        assert!(same_plugin.origin.is_uninstallable());

        let reg_distinct = PluginRegistry::scan(
            Some(&distinct_env),
            Some(&shared),
            None,
            &PluginsConfig::default(),
            false,
            2,
        );
        let env_plugin = reg_distinct.get("org.example.env-only").unwrap();
        assert_eq!(env_plugin.origin, PluginOrigin::EnvOverride);
        assert!(!env_plugin.origin.is_uninstallable());
    }
}
