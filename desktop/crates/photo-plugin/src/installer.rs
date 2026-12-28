use crate::PluginError;
use crate::capabilities::check_manifest_compat;
use crate::manifest::{FileDecl, PluginManifest, validate_plugin_id};
use crate::registry::{InstalledPlugin, PluginOrigin, PluginState, sha256_file_hex};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

/// 宿主插件文件替换/卸载前的静默驱逐钩子（用于同步释放宿主常驻识别器与 UI 运行时句柄）。
pub type PluginQuiesceHook = Arc<dyn Fn(&str, &Path) + Send + Sync + 'static>;

static QUIESCE_HOOK: OnceLock<RwLock<Option<PluginQuiesceHook>>> = OnceLock::new();

fn quiesce_hook_slot() -> &'static RwLock<Option<PluginQuiesceHook>> {
    QUIESCE_HOOK.get_or_init(|| RwLock::new(None))
}

/// 注册插件目录被覆盖安装、回滚或卸载前的宿主静默驱逐钩子。
pub fn set_plugin_quiesce_hook(hook: PluginQuiesceHook) {
    *quiesce_hook_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(hook);
}

/// 清空宿主静默驱逐钩子（主要用于测试隔离）。
pub fn clear_plugin_quiesce_hook() {
    *quiesce_hook_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// 对即将发生目录重命名/删除的插件执行统一静默驱逐：
/// 1. 触发宿主钩子释放常驻推理句柄与 UI 运行时执行器；
/// 2. 终止并同步等待 `global_process_pool()` 中匹配插件 ID 或安装目录的子进程退出（释放 `.exe` 句柄）；
/// 3. 通知 `photo-inference-broker` 驱逐该插件的全部 `.onnx` 会话句柄。
pub fn quiesce_plugin_for_fs(plugin_id: &str, target_dir: &Path) {
    let hook = quiesce_hook_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = hook {
        cb(plugin_id, target_dir);
    }
    crate::process::shutdown_plugin_or_dir(plugin_id, Some(target_dir));
    let _ = crate::broker::evict_plugin(plugin_id, target_dir);
}

/// 单个 `.pp` / `.ppb` 归档允许的最大条目数（防止条目洪水型 ZIP 炸弹）。
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;
/// 单个 `.pp` / `.ppb` 归档允许的最大累计解压字节数（2 GiB，覆盖大型模型包同时拦截 ZIP 炸弹）。
pub const MAX_ARCHIVE_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 归档内清单文件（`plugin.toml` / `ppb.toml`）最大读取字节数（4 MiB）。
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

struct StagingGuard {
    path: PathBuf,
}

impl StagingGuard {
    fn new(user_plugins_dir: &Path, prefix: &str) -> Result<Self, PluginError> {
        let staging_root = user_plugins_dir.join(".staging");
        std::fs::create_dir_all(&staging_root)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = staging_root.join(format!("{prefix}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        Ok(Self { path: dir })
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.path.exists() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Pitta 插件包文件扩展名（`.pp`，标准 ZIP 容器，内部大权重 `ZIP_STORED` 零压缩）。
pub const PLUGIN_PACKAGE_EXT: &str = "pp";

/// 打包指定插件目录为 `.pp`（`.onnx`/`.data`/`.npy` 使用 `Stored`，其余文件使用 `Deflated`）。
pub fn create_plugin_archive(source_dir: &Path, output_archive: &Path) -> Result<(), PluginError> {
    let manifest_path = source_dir.join("plugin.toml");
    let _manifest = PluginManifest::from_toml_file(&manifest_path)?;

    if let Some(parent) = output_archive.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_archive = output_archive.with_extension(format!("{PLUGIN_PACKAGE_EXT}.tmp"));
    let file = std::fs::File::create(&tmp_archive)?;
    let mut zip = zip::ZipWriter::new(file);

    fn write_dir_recursive(
        base: &Path,
        dir: &Path,
        zip: &mut zip::ZipWriter<std::fs::File>,
    ) -> Result<(), PluginError> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .collect();
        entries.sort();

        for path in entries {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            let sym_meta = std::fs::symlink_metadata(&path)?;
            if sym_meta.file_type().is_symlink() {
                return Err(PluginError::PathTraversal(format!(
                    "插件目录禁止包含符号链接: {}",
                    path.display()
                )));
            }
            if sym_meta.is_dir() {
                write_dir_recursive(base, &path, zip)?;
            } else if sym_meta.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .map_err(|e| PluginError::InvalidManifest(e.to_string()))?;
                let rel_unix = rel.to_string_lossy().replace('\\', "/");
                FileDecl::validate_relative_path(&rel_unix)?;

                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let method = if matches!(ext.as_str(), "onnx" | "data" | "npy") {
                    CompressionMethod::Stored
                } else {
                    CompressionMethod::Deflated
                };
                #[allow(unused_mut)]
                let mut opts = SimpleFileOptions::default().compression_method(method);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = sym_meta.permissions().mode();
                    opts = opts.unix_permissions(0o100000 | (mode & 0o777));
                }
                zip.start_file(&rel_unix, opts)?;
                let mut f = std::fs::File::open(&path)?;
                std::io::copy(&mut f, zip)?;
            }
        }
        Ok(())
    }

    write_dir_recursive(source_dir, source_dir, &mut zip)?;
    zip.finish()?.flush()?;
    std::fs::rename(&tmp_archive, output_archive)?;
    Ok(())
}

/// 原子安装 `.pp` 归档：
/// 严格拦截路径穿越、软链与 ZIP 炸弹 → `.staging` 解压 → 清单与 4D 兼容校验 → 逐文件大小与 SHA-256 校验 →
/// 旧版移入 `.backup/<id>` 并原子 `rename` 就位（失败自动回滚）。
pub fn install_archive(
    archive_path: &Path,
    user_plugins_dir: &Path,
) -> Result<InstalledPlugin, PluginError> {
    install_archive_with_limits(
        archive_path,
        user_plugins_dir,
        MAX_ARCHIVE_ENTRIES,
        MAX_ARCHIVE_TOTAL_BYTES,
    )
}

fn install_archive_with_limits(
    archive_path: &Path,
    user_plugins_dir: &Path,
    max_entries: usize,
    max_total_bytes: u64,
) -> Result<InstalledPlugin, PluginError> {
    std::fs::create_dir_all(user_plugins_dir)?;
    let staging = StagingGuard::new(user_plugins_dir, "archive")?;

    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.len() > max_entries {
        return Err(PluginError::InvalidManifest(format!(
            "归档条目数超出安全上限: {} > {max_entries}",
            archive.len()
        )));
    }

    let mut total_bytes: u64 = 0;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw_name = entry.name().to_string();

        // 拒绝符号链接
        if let Some(mode) = entry.unix_mode()
            && (mode & 0o170000) == 0o120000
        {
            return Err(PluginError::PathTraversal(format!(
                "归档禁止包含符号链接: {raw_name}"
            )));
        }

        let trimmed_dir = raw_name.trim_end_matches('/');
        if !trimmed_dir.is_empty() {
            FileDecl::validate_relative_path(trimmed_dir)?;
        }

        let enclosed = entry.enclosed_name().ok_or_else(|| {
            PluginError::PathTraversal(format!("归档条目包含非法路径穿越: {raw_name}"))
        })?;
        let out_path = staging.path.join(&enclosed);
        #[cfg(unix)]
        let unix_mode = entry.unix_mode();

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            let remaining = max_total_bytes.saturating_sub(total_bytes);
            if entry.size() > remaining {
                return Err(PluginError::InvalidManifest(format!(
                    "归档解压总大小超出安全上限（{max_total_bytes} 字节）"
                )));
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out_file = std::fs::File::create(&out_path)?;
            // 无论 ZIP 头宣称多少字节，均以真实解压字节数执行硬限制，防伪造头部的 ZIP 炸弹。
            let mut limited = (&mut entry).take(remaining.saturating_add(1));
            let copied = std::io::copy(&mut limited, &mut out_file)?;
            if copied > remaining {
                return Err(PluginError::InvalidManifest(format!(
                    "归档实际解压总大小超出安全上限（{max_total_bytes} 字节）"
                )));
            }
            total_bytes = total_bytes.saturating_add(copied);
            #[cfg(unix)]
            if let Some(mode) = unix_mode {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(mode & 0o777))?;
            }
        }
    }

    finalize_staged_install(&staging.path, user_plugins_dir)
}

/// 原子安装本地插件目录（包含 `plugin.toml` 与 `[[files]]` 声明文件）。
pub fn install_directory(
    source_dir: &Path,
    user_plugins_dir: &Path,
) -> Result<InstalledPlugin, PluginError> {
    if !source_dir.is_dir() {
        return Err(PluginError::InvalidManifest(format!(
            "插件源目录不存在: {}",
            source_dir.display()
        )));
    }
    std::fs::create_dir_all(user_plugins_dir)?;
    let staging = StagingGuard::new(user_plugins_dir, "dir")?;
    copy_dir_contents(source_dir, &staging.path)?;
    finalize_staged_install(&staging.path, user_plugins_dir)
}

/// Pitta 插件套装包扩展名（`.ppb`，ZIP 容器：`ppb.toml` + `plugins/*.pp`）。
pub const PLUGIN_BUNDLE_EXT: &str = "ppb";

/// `.ppb` 内的套装清单（`ppb.toml`）。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct BundleManifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub plugins: Vec<String>,
}

fn read_limited_bytes<R: Read>(
    reader: &mut R,
    limit: u64,
    label: &str,
) -> Result<Vec<u8>, PluginError> {
    let mut buf = Vec::new();
    let copied = reader.take(limit.saturating_add(1)).read_to_end(&mut buf)? as u64;
    if copied > limit {
        return Err(PluginError::InvalidManifest(format!(
            "{label} 解压大小超出安全上限（{limit} 字节）"
        )));
    }
    Ok(buf)
}

fn read_plugin_manifest_from_archive<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Result<PluginManifest, PluginError> {
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(PluginError::InvalidManifest(format!(
            "归档条目数超出安全上限: {} > {MAX_ARCHIVE_ENTRIES}",
            archive.len()
        )));
    }
    let mut manifest_entry = archive
        .by_name("plugin.toml")
        .map_err(|_| PluginError::InvalidManifest("插件包根目录缺少 plugin.toml".into()))?;
    if let Some(mode) = manifest_entry.unix_mode()
        && (mode & 0o170000) == 0o120000
    {
        return Err(PluginError::PathTraversal(
            "归档根目录 plugin.toml 禁止为符号链接".into(),
        ));
    }
    let raw = read_limited_bytes(&mut manifest_entry, 1024 * 1024, "plugin.toml")?;
    let text = String::from_utf8(raw)
        .map_err(|e| PluginError::InvalidManifest(format!("plugin.toml 不是有效 UTF-8: {e}")))?;
    let manifest = PluginManifest::from_toml_str(&text)?;
    crate::validate_manifest_extensions(&manifest)?;
    Ok(manifest)
}

fn read_plugin_manifest_from_bytes(bytes: &[u8]) -> Result<PluginManifest, PluginError> {
    let mut inner = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    read_plugin_manifest_from_archive(&mut inner)
}

/// 仅从 `.pp` 归档读取根目录 `plugin.toml` 清单（上限 1 MiB，不做全包解压，适合安装前权限预览）。
pub fn preview_archive(archive_path: &Path) -> Result<PluginManifest, PluginError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    read_plugin_manifest_from_archive(&mut archive)
}

fn read_bundle_archive(
    archive_path: &Path,
) -> Result<(BundleManifest, Vec<(String, Vec<u8>)>), PluginError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(PluginError::InvalidManifest(format!(
            "套装包条目数超出安全上限: {} > {MAX_ARCHIVE_ENTRIES}",
            archive.len()
        )));
    }
    let mut total_bytes: u64 = 0;
    let mut bundle_toml: Option<String> = None;
    let mut plugin_archives: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name().to_string();
        if let Some(mode) = entry.unix_mode()
            && (mode & 0o170000) == 0o120000
        {
            return Err(PluginError::PathTraversal(format!(
                "套装包禁止包含符号链接: {name}"
            )));
        }
        let rel = name.replace('\\', "/");
        let trimmed = rel.trim_end_matches('/');
        if !trimmed.is_empty() {
            FileDecl::validate_relative_path(trimmed)?;
        }
        if entry.is_dir() {
            continue;
        }
        if rel == "ppb.toml" {
            let raw = read_limited_bytes(&mut entry, MAX_MANIFEST_BYTES, "ppb.toml")?;
            total_bytes = total_bytes.saturating_add(raw.len() as u64);
            let text = String::from_utf8(raw).map_err(|e| {
                PluginError::InvalidManifest(format!("ppb.toml 不是有效 UTF-8: {e}"))
            })?;
            bundle_toml = Some(text);
        } else if rel.ends_with(".pp") {
            let remaining = MAX_ARCHIVE_TOTAL_BYTES.saturating_sub(total_bytes);
            let bytes = read_limited_bytes(&mut entry, remaining, &rel)?;
            total_bytes = total_bytes.saturating_add(bytes.len() as u64);
            plugin_archives.push((rel, bytes));
        }
    }
    let Some(text) = bundle_toml else {
        return Err(PluginError::InvalidManifest(
            "套装包根目录缺少 ppb.toml".into(),
        ));
    };
    let manifest: BundleManifest = toml::from_str(&text)?;
    if manifest.schema != 1 {
        return Err(PluginError::InvalidManifest(format!(
            "不支持的套装清单 schema：{}",
            manifest.schema
        )));
    }
    if manifest.id.trim().is_empty() || manifest.name.trim().is_empty() {
        return Err(PluginError::InvalidManifest(
            "套装清单缺少 id 或 name".into(),
        ));
    }
    if plugin_archives.is_empty() {
        return Err(PluginError::InvalidManifest(format!(
            "套装 '{}' 内没有插件包（plugins/*.pp）",
            manifest.id
        )));
    }
    Ok((manifest, plugin_archives))
}

/// 读取 `.ppb` 套装内全部插件清单（用于安装前的权限确认与展示）。
pub fn preview_bundle_archive(archive_path: &Path) -> Result<Vec<PluginManifest>, PluginError> {
    let (_bundle, archives) = read_bundle_archive(archive_path)?;
    let mut manifests = Vec::with_capacity(archives.len());
    for (_name, bytes) in archives {
        manifests.push(read_plugin_manifest_from_bytes(&bytes)?);
    }
    Ok(manifests)
}

/// 安装 `.ppb` 套装包：逐个安装其中的 `.pp`（每个插件仍走原子安装与完整性校验）。
pub fn install_bundle_archive(
    archive_path: &Path,
    user_plugins_dir: &Path,
) -> Result<(BundleManifest, Vec<InstalledPlugin>), PluginError> {
    let (bundle, archives) = read_bundle_archive(archive_path)?;
    std::fs::create_dir_all(user_plugins_dir)?;
    let staging = StagingGuard::new(user_plugins_dir, "bundle")?;
    let mut installed = Vec::with_capacity(archives.len());
    for (idx, (name, bytes)) in archives.into_iter().enumerate() {
        let plugin_pp = staging.path.join(format!("bundle-{idx}.pp"));
        std::fs::write(&plugin_pp, &bytes)?;
        match install_archive(&plugin_pp, user_plugins_dir) {
            Ok(plugin) => installed.push(plugin),
            Err(err) => {
                return Err(PluginError::InvalidManifest(format!(
                    "套装 '{}' 中 {} 安装失败：{err}",
                    bundle.id, name
                )));
            }
        }
    }
    Ok((bundle, installed))
}

/// 将已安装插件回滚至 `.backup/<id>` 保存的上一版本（回滚前完整校验清单、兼容性、扩展点与 `[[files]]` 哈希）。
pub fn rollback_plugin(
    plugin_id: &str,
    user_plugins_dir: &Path,
) -> Result<InstalledPlugin, PluginError> {
    validate_plugin_id(plugin_id)?;
    let backup_dir = user_plugins_dir.join(".backup").join(plugin_id);
    let backup_manifest_path = backup_dir.join("plugin.toml");
    if !backup_manifest_path.is_file() {
        return Err(PluginError::NoBackup(plugin_id.to_string()));
    }

    let manifest = validate_plugin_dir(&backup_dir)?;
    if manifest.id != plugin_id {
        return Err(PluginError::InvalidManifest(format!(
            "备份清单插件 ID 不匹配: 期望 '{plugin_id}'，实际 '{}'",
            manifest.id
        )));
    }
    let target_dir = user_plugins_dir.join(plugin_id);
    let staging = StagingGuard::new(user_plugins_dir, "rollback")?;
    let displaced = staging.path.join("current");

    if target_dir.exists() {
        quiesce_plugin_for_fs(plugin_id, &target_dir);
        std::fs::rename(&target_dir, &displaced)?;
    }
    if let Err(e) = std::fs::rename(&backup_dir, &target_dir) {
        if displaced.exists() {
            let _ = std::fs::rename(&displaced, &target_dir);
        }
        return Err(PluginError::Io(e));
    }

    Ok(InstalledPlugin {
        manifest,
        origin: PluginOrigin::UserDownloaded,
        state: PluginState::Enabled,
        install_dir: Some(target_dir),
        asset_paths: BTreeMap::new(),
        has_backup: false,
        shadows_preinstalled: false,
        missing_requires: Vec::new(),
    })
}

/// 卸载用户插件的实际安装目录（严格校验为 `user_plugins_dir` 的直接子目录且非符号链接/隐藏目录），并清理对应 `.backup/<id>`。
pub fn uninstall_plugin_dir(
    plugin_id: &str,
    install_dir: &Path,
    user_plugins_dir: &Path,
) -> Result<(), PluginError> {
    validate_plugin_id(plugin_id)?;
    let sym_meta = std::fs::symlink_metadata(install_dir)
        .map_err(|_| PluginError::PluginNotFound(plugin_id.to_string()))?;
    if sym_meta.file_type().is_symlink() || !sym_meta.is_dir() {
        return Err(PluginError::PathTraversal(format!(
            "非法插件安装目录（禁止符号链接或非目录）: {}",
            install_dir.display()
        )));
    }
    let canon_user = user_plugins_dir.canonicalize()?;
    let canon_install = install_dir.canonicalize()?;
    let is_direct_child = canon_install.parent() == Some(canon_user.as_path());
    let is_hidden = canon_install
        .file_name()
        .and_then(|n| n.to_str())
        .is_none_or(|n| n.starts_with('.'));
    if !is_direct_child || is_hidden {
        return Err(PluginError::PathTraversal(format!(
            "插件安装目录不是用户插件目录的合法直接子目录: {}",
            install_dir.display()
        )));
    }
    quiesce_plugin_for_fs(plugin_id, &canon_install);
    std::fs::remove_dir_all(&canon_install)?;

    let backup_dir = user_plugins_dir.join(".backup").join(plugin_id);
    if backup_dir.exists() {
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    Ok(())
}

/// 卸载用户插件目录（按 `<user_plugins_dir>/<plugin_id>`）及对应单版本 `.backup/<id>`。
pub fn uninstall_plugin(plugin_id: &str, user_plugins_dir: &Path) -> Result<(), PluginError> {
    validate_plugin_id(plugin_id)?;
    let target_dir = user_plugins_dir.join(plugin_id);
    uninstall_plugin_dir(plugin_id, &target_dir, user_plugins_dir)
}

fn validate_plugin_dir(dir: &Path) -> Result<PluginManifest, PluginError> {
    let manifest_path = dir.join("plugin.toml");
    if !manifest_path.is_file() {
        return Err(PluginError::InvalidManifest(
            "插件包根目录缺少 plugin.toml".into(),
        ));
    }

    let manifest = PluginManifest::from_toml_file(&manifest_path)?;
    crate::validate_manifest_extensions(&manifest)?;
    let host_ver = crate::host_version();
    let compat = check_manifest_compat(
        &manifest,
        &host_ver,
        crate::HOST_MAX_SCHEMA,
        crate::HOST_MAX_ONNX_OPSET,
        crate::SUPPORTED_WIT_WORLDS,
        "desktop",
    );
    if !compat.compatible {
        return Err(PluginError::Incompatible(
            compat.summary().unwrap_or_else(|| "版本不兼容".into()),
        ));
    }

    let canon_dir = dir.canonicalize()?;
    // 逐文件校验相对路径、非符号链接、size_bytes 与 sha256
    for file in &manifest.files {
        FileDecl::validate_relative_path(&file.path)?;
        let disk_path = dir.join(&file.path);
        let sym_meta =
            std::fs::symlink_metadata(&disk_path).map_err(|_| PluginError::IntegrityMismatch {
                file: file.path.clone(),
                reason: "声明文件在包内不存在".into(),
            })?;
        if sym_meta.file_type().is_symlink() {
            return Err(PluginError::PathTraversal(format!(
                "声明文件禁止为符号链接: {}",
                file.path
            )));
        }
        if !sym_meta.is_file() {
            return Err(PluginError::IntegrityMismatch {
                file: file.path.clone(),
                reason: "声明路径不是普通文件".into(),
            });
        }
        let canon_file = disk_path.canonicalize()?;
        if !canon_file.starts_with(&canon_dir) {
            return Err(PluginError::PathTraversal(format!(
                "声明文件逃逸插件目录: {}",
                file.path
            )));
        }
        let actual_size = sym_meta.len();
        if actual_size != file.size_bytes {
            return Err(PluginError::IntegrityMismatch {
                file: file.path.clone(),
                reason: format!("大小不匹配: 期望 {}, 实际 {}", file.size_bytes, actual_size),
            });
        }
        if !file.sha256.is_empty() {
            let actual_sha = sha256_file_hex(&disk_path)?;
            if !actual_sha.eq_ignore_ascii_case(&file.sha256) {
                return Err(PluginError::IntegrityMismatch {
                    file: file.path.clone(),
                    reason: format!("SHA-256 不匹配: 期望 {}, 实际 {}", file.sha256, actual_sha),
                });
            }
        }
    }
    Ok(manifest)
}

fn finalize_staged_install(
    staged_dir: &Path,
    user_plugins_dir: &Path,
) -> Result<InstalledPlugin, PluginError> {
    let manifest = validate_plugin_dir(staged_dir)?;

    let target_dir = user_plugins_dir.join(&manifest.id);
    let backup_root = user_plugins_dir.join(".backup");
    let backup_dir = backup_root.join(&manifest.id);

    let prev_backup_guard = StagingGuard::new(user_plugins_dir, "prev-backup")?;
    let prev_backup_tmp = prev_backup_guard.path.join("old");
    let mut had_existing = false;

    if target_dir.exists() {
        quiesce_plugin_for_fs(&manifest.id, &target_dir);
        had_existing = true;
        std::fs::create_dir_all(&backup_root)?;
        if backup_dir.exists() {
            std::fs::rename(&backup_dir, &prev_backup_tmp)?;
        }
        if let Err(e) = std::fs::rename(&target_dir, &backup_dir) {
            if prev_backup_tmp.exists() {
                let _ = std::fs::rename(&prev_backup_tmp, &backup_dir);
            }
            return Err(PluginError::Io(e));
        }
    }

    if let Err(e) = std::fs::rename(staged_dir, &target_dir) {
        if had_existing && backup_dir.exists() {
            let _ = std::fs::rename(&backup_dir, &target_dir);
            if prev_backup_tmp.exists() {
                let _ = std::fs::rename(&prev_backup_tmp, &backup_dir);
            }
        }
        return Err(PluginError::Io(e));
    }

    Ok(InstalledPlugin {
        manifest,
        origin: PluginOrigin::UserDownloaded,
        state: PluginState::Enabled,
        install_dir: Some(target_dir),
        asset_paths: BTreeMap::new(),
        has_backup: had_existing && backup_dir.join("plugin.toml").is_file(),
        shadows_preinstalled: false,
        missing_requires: Vec::new(),
    })
}

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<(), PluginError> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(PluginError::PathTraversal(format!(
                "插件目录禁止包含符号链接: {}",
                entry.path().display()
            )));
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        if file_type.is_dir() {
            std::fs::create_dir_all(&dst_path)?;
            copy_dir_contents(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn build_sample_plugin_dir(
        root: &Path,
        version: &str,
        pitta_ver: &str,
        body: &[u8],
    ) -> PathBuf {
        let dir = root.join(format!("src-{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("weights.onnx"), body).unwrap();
        let sha = sha256_file_hex(&dir.join("weights.onnx")).unwrap();
        let toml = format!(
            r#"
schema = 1
id = "pitta.test.sample"
name = "Sample Plugin"
version = "{version}"
category = "recognition"
pitta_version = "{pitta_ver}"
onnx_opset = 18
license = "MIT"
commercial_ok = true

[process]
command = "bin/photo-plugin-vision"

[[extensions]]
point = "recognize.detector"
driver = "process"

[[files]]
path = "weights.onnx"
size_bytes = {}
sha256 = "{sha}"
"#,
            body.len()
        );
        std::fs::write(dir.join("plugin.toml"), toml).unwrap();
        dir
    }

    #[test]
    fn test_install_upgrade_rollback_and_uninstall() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");

        // 打包 v1.0.0 并安装
        let src_v1 = build_sample_plugin_dir(tmp.path(), "1.0.0", ">=0.2.0", b"v1-onnx-bytes");
        let pack_v1 = tmp.path().join("sample-1.0.0.pp");
        create_plugin_archive(&src_v1, &pack_v1).unwrap();

        // 校验 .onnx 在 zip 内采用 Stored 压缩
        {
            let f = std::fs::File::open(&pack_v1).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            let onnx_entry = z.by_name("weights.onnx").unwrap();
            assert_eq!(onnx_entry.compression(), CompressionMethod::Stored);
        }

        let installed_v1 = install_archive(&pack_v1, &user_dir).unwrap();
        assert_eq!(installed_v1.manifest.version, "1.0.0");
        assert!(!installed_v1.has_backup);

        // 升级到 v1.1.0 → 自动备份 v1.0.0
        let src_v2 = build_sample_plugin_dir(tmp.path(), "1.1.0", ">=0.2.0", b"v2-onnx-bytes");
        let pack_v2 = tmp.path().join("sample-1.1.0.pp");
        create_plugin_archive(&src_v2, &pack_v2).unwrap();

        let installed_v2 = install_archive(&pack_v2, &user_dir).unwrap();
        assert_eq!(installed_v2.manifest.version, "1.1.0");
        assert!(installed_v2.has_backup);

        // 回滚回 v1.0.0
        let rolled_back = rollback_plugin("pitta.test.sample", &user_dir).unwrap();
        assert_eq!(rolled_back.manifest.version, "1.0.0");
        assert_eq!(
            std::fs::read(user_dir.join("pitta.test.sample").join("weights.onnx")).unwrap(),
            b"v1-onnx-bytes"
        );

        // 卸载清理目录
        uninstall_plugin("pitta.test.sample", &user_dir).unwrap();
        assert!(!user_dir.join("pitta.test.sample").exists());
    }

    #[test]
    fn test_install_rejects_path_traversal_and_bad_sha() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");

        // 构造含 ../evil 路径穿越条目的恶意归档
        let evil_zip = tmp.path().join("evil.pp");
        {
            let f = std::fs::File::create(&evil_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"pwned").unwrap();
            zw.finish().unwrap();
        }
        let err = install_archive(&evil_zip, &user_dir).unwrap_err();
        assert!(matches!(err, PluginError::PathTraversal(_)));
        assert!(!tmp.path().join("escape.txt").exists());

        // SHA-256 篡改校验拦截
        let src = build_sample_plugin_dir(tmp.path(), "1.0.0", ">=0.2.0", b"good");
        let pack = tmp.path().join("badsha.pp");
        // 篡改文件但保留原 plugin.toml
        std::fs::write(src.join("weights.onnx"), b"evil").unwrap();
        create_plugin_archive(&src, &pack).unwrap();
        let err = install_archive(&pack, &user_dir).unwrap_err();
        assert!(matches!(err, PluginError::IntegrityMismatch { .. }));
    }

    #[test]
    fn test_plugin_archive_stores_onnx_data_sidecar_uncompressed_and_verifies() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src_denoiser");
        let user_dir = tmp.path().join("user_plugins");
        std::fs::create_dir_all(&src).unwrap();

        let onnx_bytes = b"dummy-onnx-graph";
        let data_bytes = b"dummy-external-weights-sidecar";
        std::fs::write(src.join("scunet.onnx"), onnx_bytes).unwrap();
        std::fs::write(src.join("scunet.onnx.data"), data_bytes).unwrap();

        let sha_onnx = sha256_file_hex(&src.join("scunet.onnx")).unwrap();
        let sha_data = sha256_file_hex(&src.join("scunet.onnx.data")).unwrap();

        let toml = format!(
            r#"
schema = 1
id = "pitta.enhance.scunet-psnr"
name = "SCUNet PSNR"
version = "1.0.0"
category = "enhance"
pitta_version = ">=0.2.0, <2.0.0"
onnx_opset = 18
license = "Apache-2.0"
commercial_ok = true

[process]
command = "bin/photo-plugin-vision"

[[extensions]]
point = "enhance.denoiser"
driver = "process"

[[files]]
path = "scunet.onnx"
size_bytes = {}
sha256 = "{sha_onnx}"

[[files]]
path = "scunet.onnx.data"
size_bytes = {}
sha256 = "{sha_data}"
"#,
            onnx_bytes.len(),
            data_bytes.len(),
        );
        std::fs::write(src.join("plugin.toml"), toml).unwrap();

        let pack = tmp.path().join("scunet-1.0.0.pp");
        create_plugin_archive(&src, &pack).unwrap();

        {
            let f = std::fs::File::open(&pack).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            assert_eq!(
                z.by_name("scunet.onnx").unwrap().compression(),
                CompressionMethod::Stored
            );
            assert_eq!(
                z.by_name("scunet.onnx.data").unwrap().compression(),
                CompressionMethod::Stored
            );
        }

        let installed = install_archive(&pack, &user_dir).unwrap();
        assert_eq!(installed.manifest.id, "pitta.enhance.scunet-psnr");
        uninstall_plugin("pitta.enhance.scunet-psnr", &user_dir).unwrap();
        assert!(!user_dir.join("pitta.enhance.scunet-psnr").exists());
    }

    #[test]
    fn test_install_rejects_declared_only_point_and_unknown_driver() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");
        let write_plugin = |name: &str, point: &str, driver: &str| {
            let dir = tmp.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let toml = format!(
                r#"
schema = 1
id = "pitta.test.ext-check"
name = "扩展点校验样例"
version = "1.0.0"
category = "interop"
pitta_version = ">=0.2.0"
license = "MIT"
commercial_ok = true

[[extensions]]
point = "{point}"
driver = "{driver}"
"#
            );
            std::fs::write(dir.join("plugin.toml"), toml).unwrap();
            dir
        };

        // 已知扩展点 + 不支持的驱动拒绝安装
        let bad_driver_for_point = write_plugin("declared", "enhance.upscaler", "declarative_json");
        let err = install_directory(&bad_driver_for_point, &user_dir).unwrap_err();
        assert!(matches!(err, PluginError::InvalidManifest(_)));
        assert!(!user_dir.join("pitta.test.ext-check").exists());

        // 未知驱动拒绝安装
        let bad_driver_dir = write_plugin("bad-driver", "recognize.detector", "unknown_driver");
        let err = install_directory(&bad_driver_dir, &user_dir).unwrap_err();
        assert!(matches!(err, PluginError::InvalidManifest(_)));
        assert!(!user_dir.join("pitta.test.ext-check").exists());
    }

    #[test]
    fn test_install_archive_rejects_zip_bomb_entry_and_byte_limits() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");

        // 1. 超过条目数上限
        let many_zip = tmp.path().join("many.pp");
        {
            let f = std::fs::File::create(&many_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            for i in 0..6 {
                zw.start_file(format!("f{i}.txt"), SimpleFileOptions::default())
                    .unwrap();
                zw.write_all(b"x").unwrap();
            }
            zw.finish().unwrap();
        }
        let err = install_archive_with_limits(&many_zip, &user_dir, 4, 1024 * 1024).unwrap_err();
        assert!(matches!(err, PluginError::InvalidManifest(_)));

        // 2. 超过解压字节上限（高压缩比零字节模拟 ZIP 炸弹）
        let bomb_zip = tmp.path().join("bomb.pp");
        {
            let f = std::fs::File::create(&bomb_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(
                "zeros.bin",
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .unwrap();
            zw.write_all(&vec![0u8; 16 * 1024]).unwrap();
            zw.finish().unwrap();
        }
        let err = install_archive_with_limits(&bomb_zip, &user_dir, 100, 4096).unwrap_err();
        assert!(matches!(err, PluginError::InvalidManifest(_)));
    }

    #[cfg(unix)]
    #[test]
    fn test_create_plugin_archive_preserves_unix_executable_and_install_directory_rejects_symlinks()
    {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");
        let src = build_sample_plugin_dir(tmp.path(), "1.0.0", ">=0.2.0", b"payload");
        let bin_dir = src.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bin_path = bin_dir.join("photo-plugin-vision");
        std::fs::write(&bin_path, "#!/bin/sh\necho ok\n").unwrap();
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let archive = tmp.path().join("exec.pp");
        create_plugin_archive(&src, &archive).unwrap();
        let installed = install_archive(&archive, &user_dir).unwrap();
        let installed_bin = installed
            .install_dir
            .unwrap()
            .join("bin/photo-plugin-vision");
        let mode = std::fs::metadata(&installed_bin)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755, "打包解包后必须保留 Unix 可执行权限位");

        // install_directory 必须拒绝源目录内符号链接
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, b"secret").unwrap();
        let symlink_src = build_sample_plugin_dir(tmp.path(), "1.0.1", ">=0.2.0", b"payload");
        std::os::unix::fs::symlink(&outside, symlink_src.join("evil-link")).unwrap();
        let err = install_directory(&symlink_src, &user_dir).unwrap_err();
        assert!(
            matches!(err, PluginError::PathTraversal(_)),
            "含符号链接的插件目录应被拒绝，实际: {err:?}"
        );
    }

    #[test]
    fn test_rollback_validates_backup_hashes_and_compat_without_breaking_current() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");

        let src_v1 = build_sample_plugin_dir(tmp.path(), "1.0.0", ">=0.2.0", b"v1-bytes");
        let src_v2 = build_sample_plugin_dir(tmp.path(), "1.1.0", ">=0.2.0", b"v2-bytes");
        install_directory(&src_v1, &user_dir).unwrap();
        install_directory(&src_v2, &user_dir).unwrap();

        // 篡改 .backup/<id>/weights.onnx -> rollback 必须拒绝并保留现行 v2
        let backup_dir = user_dir.join(".backup/pitta.test.sample");
        std::fs::write(backup_dir.join("weights.onnx"), b"tampered").unwrap();
        let err = rollback_plugin("pitta.test.sample", &user_dir).unwrap_err();
        assert!(matches!(err, PluginError::IntegrityMismatch { .. }));
        assert_eq!(
            std::fs::read(user_dir.join("pitta.test.sample/weights.onnx")).unwrap(),
            b"v2-bytes",
            "回滚校验失败后现行安装不得受损"
        );

        // 恢复权重但将备份清单改为不兼容宿主版本 -> rollback 必须返回 Incompatible 并保留现行 v2
        std::fs::write(backup_dir.join("weights.onnx"), b"v1-bytes").unwrap();
        let toml_text = std::fs::read_to_string(backup_dir.join("plugin.toml")).unwrap();
        std::fs::write(
            backup_dir.join("plugin.toml"),
            toml_text.replace(">=0.2.0", ">=99.0.0"),
        )
        .unwrap();
        let err = rollback_plugin("pitta.test.sample", &user_dir).unwrap_err();
        assert!(matches!(err, PluginError::Incompatible(_)));
        assert_eq!(
            std::fs::read(user_dir.join("pitta.test.sample/weights.onnx")).unwrap(),
            b"v2-bytes"
        );
    }

    #[test]
    fn test_preview_archive_reads_only_manifest_with_size_limit() {
        let tmp = TempDir::new().unwrap();
        let src = build_sample_plugin_dir(tmp.path(), "1.0.0", ">=0.2.0", b"large-weight-blob");
        let pack = tmp.path().join("preview.pp");
        create_plugin_archive(&src, &pack).unwrap();

        let manifest = preview_archive(&pack).unwrap();
        assert_eq!(manifest.id, "pitta.test.sample");
        assert_eq!(manifest.version, "1.0.0");

        // 超出 1 MiB 上限的畸形 plugin.toml 必须被拒绝
        let huge_zip = tmp.path().join("huge_manifest.pp");
        {
            let f = std::fs::File::create(&huge_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("plugin.toml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&vec![b'#'; 1024 * 1024 + 64]).unwrap();
            zw.finish().unwrap();
        }
        let err = preview_archive(&huge_zip).unwrap_err();
        assert!(matches!(err, PluginError::InvalidManifest(_)));
    }

    #[test]
    fn test_quiesce_hook_fires_before_overwrite_rollback_and_uninstall() {
        let tmp = TempDir::new().unwrap();
        let user_dir = tmp.path().join("user_plugins");
        std::fs::create_dir_all(&user_dir).unwrap();
        let v1_src = build_sample_plugin_dir(tmp.path(), "1.0.0", ">=0.2.0", b"v1");
        let v2_src = build_sample_plugin_dir(tmp.path(), "2.0.0", ">=0.2.0", b"v2");
        let v1_pp = tmp.path().join("v1.pp");
        let v2_pp = tmp.path().join("v2.pp");
        create_plugin_archive(&v1_src, &v1_pp).unwrap();
        create_plugin_archive(&v2_src, &v2_pp).unwrap();

        let events: Arc<std::sync::Mutex<Vec<(String, bool)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let user_dir_filter = user_dir.clone();
        set_plugin_quiesce_hook(Arc::new(move |pid, dir| {
            if !dir.starts_with(&user_dir_filter) {
                return;
            }
            // 钩子触发时旧目录必须仍在原位（重命名/删除尚未执行），以便安全释放文件锁
            events_cb
                .lock()
                .unwrap()
                .push((pid.to_string(), dir.exists()));
        }));

        // 首次安装：旧目录不存在，不触发替换驱逐
        install_archive(&v1_pp, &user_dir).unwrap();
        assert!(events.lock().unwrap().is_empty());

        // 覆盖升级 v2 -> 回滚 v1 -> 卸载：每次在文件移动/删除前均先触发静默驱逐
        install_archive(&v2_pp, &user_dir).unwrap();
        rollback_plugin("pitta.test.sample", &user_dir).unwrap();
        uninstall_plugin("pitta.test.sample", &user_dir).unwrap();

        clear_plugin_quiesce_hook();

        let log = events.lock().unwrap().clone();
        assert_eq!(
            log.len(),
            3,
            "overwrite + rollback + uninstall should all quiesce: {log:?}"
        );
        for (pid, existed_before_fs_op) in log {
            assert_eq!(pid, "pitta.test.sample");
            assert!(
                existed_before_fs_op,
                "quiesce must run BEFORE fs rename/remove"
            );
        }
    }
}
