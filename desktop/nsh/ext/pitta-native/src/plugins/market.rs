//! 插件市场远端索引、官方套装、本地安装/校验/回滚/卸载及推理内存释放。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use nsh_core::JsonValue;
use photo_plugin::{PluginManager, RemoteRegistry, RemoteRelease, SettingFieldKind};
use pitta_state::State;

use super::catalog::{error_obj, find_plugin};
use super::runtime_state::with_plugin_state;

const REGISTRY_URL_SETTING_KEY: &str = "plugin_registry_url";

#[derive(Debug, Clone)]
struct DownloadState {
    id: String,
    version: String,
    phase: String,
    downloaded_bytes: u64,
    total_bytes: u64,
    error: Option<String>,
    message: Option<String>,
    cancel: Arc<AtomicBool>,
}

fn download_jobs() -> &'static parking_lot::Mutex<HashMap<String, DownloadState>> {
    static JOBS: OnceLock<parking_lot::Mutex<HashMap<String, DownloadState>>> = OnceLock::new();
    JOBS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn cached_registry_slot() -> &'static parking_lot::Mutex<Option<RemoteRegistry>> {
    static REG: OnceLock<parking_lot::Mutex<Option<RemoteRegistry>>> = OnceLock::new();
    REG.get_or_init(|| parking_lot::Mutex::new(None))
}

fn custom_registry_url_slot() -> &'static parking_lot::Mutex<Option<String>> {
    static URL: OnceLock<parking_lot::Mutex<Option<String>>> = OnceLock::new();
    URL.get_or_init(|| parking_lot::Mutex::new(None))
}

fn effective_registry_url(override_url: Option<&str>) -> Option<String> {
    if let Some(u) = override_url.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(u.to_owned());
    }
    if let Some(u) = custom_registry_url_slot().lock().clone()
        && !u.trim().is_empty()
    {
        return Some(u);
    }
    if let Some(u) = crate::state::with_store(|store| {
        store.read(|s| s.extra_settings.get(REGISTRY_URL_SETTING_KEY).cloned())
    }) && !u.trim().is_empty()
    {
        return Some(u.trim().to_owned());
    }
    std::env::var("PITTA_PLUGIN_REGISTRY_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn is_newer_version(candidate: &str, current: &str) -> bool {
    let parse_nums = |s: &str| -> Vec<u64> {
        let base = s.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
        base.split('.')
            .map(|seg| seg.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let a = parse_nums(candidate);
    let b = parse_nums(current);
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

/// 读取当前自定义插件仓库源 URL。
pub fn registry_url_get_json() -> JsonValue {
    let url = effective_registry_url(None).unwrap_or_default();
    let custom = custom_registry_url_slot().lock().clone().unwrap_or_default();
    serde_json::json!({
        "ok": true,
        "url": url,
        "customUrl": custom,
    })
}

/// 设置自定义插件仓库源 URL（空串清除；仅在允许持久化时写入 `extra_settings`）。
pub fn registry_url_set_json(url: &str) -> JsonValue {
    let trimmed = url.trim().to_owned();
    if !trimmed.is_empty()
        && !trimmed.starts_with("http://")
        && !trimmed.starts_with("https://")
        && !trimmed.starts_with("file://")
        && !std::path::Path::new(&trimmed).exists()
    {
        return error_obj("仓库源需为 http://、https://、file:// 或有效本地路径");
    }
    *custom_registry_url_slot().lock() = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.clone())
    };
    crate::state::with_store(|store| {
        store.apply(|s| {
            if trimmed.is_empty() {
                s.extra_settings.remove(REGISTRY_URL_SETTING_KEY);
            } else {
                s.extra_settings
                    .insert(REGISTRY_URL_SETTING_KEY.to_owned(), trimmed.clone());
            }
            if s.persist_config && !cfg!(test) {
                s.save_config();
            }
            ((), pitta_state::Applied::domain(pitta_state::RevisionDomain::Config))
        });
    });
    serde_json::json!({
        "ok": true,
        "url": trimmed,
        "message": if trimmed.is_empty() {
            "已清除自定义仓库源"
        } else {
            "已更新仓库源"
        },
    })
}

/// 刷新远端插件市场索引（支持传入可选 URL；未配置或网络不可达时诚实返回离线内置索引）。
pub fn refresh_remote_json(url_opt: Option<&str>) -> JsonValue {
    let custom_url = effective_registry_url(url_opt);
    let (remote, source, offline, warning) = match custom_url {
        Some(ref url) => match photo_plugin::fetch_registry(url) {
            Ok(reg) => (reg, "remote", false, None),
            Err(err) => (
                photo_plugin::builtin_default_registry(),
                "builtin_fallback",
                true,
                Some(format!("远端索引拉取失败，已回退内置目录：{err}")),
            ),
        },
        None => (
            photo_plugin::builtin_default_registry(),
            "builtin",
            true,
            Some("未配置远端仓库源，当前展示内置官方目录".to_owned()),
        ),
    };
    *cached_registry_slot().lock() = Some(remote.clone());
    let installed_versions: HashMap<String, String> = with_plugin_state(|st| {
        st.ensure_manager()
            .registry
            .all()
            .map(|p| (p.manifest.id.clone(), p.manifest.version.clone()))
            .collect()
    });
    let items: Vec<JsonValue> = remote
        .plugins
        .iter()
        .map(|p| {
            let latest = p.releases.first();
            let installed_ver = installed_versions.get(&p.id);
            let latest_ver = latest.map(|r| r.version.as_str());
            let has_update = matches!((latest_ver, installed_ver), (Some(l), Some(c)) if is_newer_version(l, c));
            serde_json::json!({
                "id": p.id,
                "name": p.name,
                "category": p.category,
                "summary": p.summary,
                "vendor": p.vendor,
                "license": p.license,
                "commercialOk": p.commercial_ok,
                "estimatedRamMb": p.estimated_ram_mb,
                "latestVersion": latest_ver,
                "installedVersion": installed_ver,
                "hasUpdate": has_update,
                "sizeBytes": latest.map(|r| r.size_bytes),
                "archive": latest.map(|r| r.archive.as_str()),
            })
        })
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("ok".into(), JsonValue::from(true));
    out.insert("source".into(), JsonValue::from(source));
    out.insert("offline".into(), JsonValue::from(offline));
    out.insert("registryUrl".into(), JsonValue::from(custom_url.unwrap_or_default()));
    out.insert("updatedAt".into(), JsonValue::from(remote.updated_at.as_str()));
    out.insert("items".into(), JsonValue::Array(items));
    if let Some(msg) = warning {
        out.insert("message".into(), JsonValue::from(msg));
    }
    JsonValue::Object(out)
}

/// 异步下载并安装远端插件（支持进度轮询与取消）。
pub fn install_remote_json(plugin_id: &str) -> JsonValue {
    let pid = plugin_id.trim().to_owned();
    if pid.is_empty() {
        return error_obj("插件 ID 不能为空");
    }
    let reg = cached_registry_slot()
        .lock()
        .clone()
        .unwrap_or_else(photo_plugin::builtin_default_registry);
    let Some(remote_plugin) = reg.plugins.iter().find(|p| p.id == pid).cloned() else {
        return error_obj(format!("未在当前市场索引中找到插件：{pid}"));
    };
    let resolution = with_plugin_state(|st| st.ensure_manager().resolve_remote_registry(&reg));
    let chosen: Option<RemoteRelease> = resolution
        .into_iter()
        .find(|r| r.plugin_id == pid)
        .and_then(|r| r.resolved.map(|res| res.release))
        .or_else(|| remote_plugin.releases.first().cloned());
    let Some(release) = chosen else {
        return error_obj(format!("插件 {pid} 没有兼容的可下载版本"));
    };
    let (user_dir, existing_install_dir): (Option<PathBuf>, Option<PathBuf>) =
        with_plugin_state(|st| {
            let mgr = st.ensure_manager();
            let udir = mgr.user_dir.clone();
            let idir = mgr.registry.get(&pid).and_then(|p| p.install_dir.clone());
            (udir, idir)
        });
    let Some(user_dir) = user_dir else {
        return error_obj("未配置用户插件安装目录");
    };
    // 注册全局文件替换前静默驱逐钩子，并在存在旧版本时提前释放宿主常驻句柄、子进程与 .onnx 会话
    let _ = super::runtime_state::ensure_lifecycle_hooks_on_engine();
    if existing_install_dir.is_some() || user_dir.join(&pid).exists() {
        let target = existing_install_dir.unwrap_or_else(|| user_dir.join(&pid));
        super::runtime_state::quiesce_plugin_on_engine(&pid, Some(&target));
    }
    let mirrors = reg.mirrors.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut jobs = download_jobs().lock();
        if let Some(prev) = jobs.get(&pid)
            && (prev.phase == "downloading" || prev.phase == "installing")
        {
            return serde_json::json!({
                "ok": true,
                "started": false,
                "alreadyRunning": true,
                "id": pid,
                "version": prev.version,
                "message": "该插件正在下载中",
            });
        }
        jobs.insert(
            pid.clone(),
            DownloadState {
                id: pid.clone(),
                version: release.version.clone(),
                phase: "downloading".to_owned(),
                downloaded_bytes: 0,
                total_bytes: release.size_bytes,
                error: None,
                message: Some("正在下载".to_owned()),
                cancel: Arc::clone(&cancel),
            },
        );
    }
    let id_thread = pid.clone();
    let ver_thread = release.version.clone();
    let _ = std::thread::Builder::new()
        .name(format!("plugin-dl-{id_thread}"))
        .spawn(move || {
            let res = photo_plugin::download_and_install_release(
                &mirrors,
                &release,
                &user_dir,
                &cancel,
                |downloaded, total| {
                    if let Some(st) = download_jobs().lock().get_mut(&id_thread) {
                        st.downloaded_bytes = downloaded;
                        if total > 0 {
                            st.total_bytes = total;
                        }
                        st.phase = if total > 0 && downloaded >= total {
                            "installing".to_owned()
                        } else {
                            "downloading".to_owned()
                        };
                    }
                },
            );
            let mut jobs = download_jobs().lock();
            if let Some(st) = jobs.get_mut(&id_thread) {
                match res {
                    Ok(installed) => {
                        st.phase = "done".to_owned();
                        st.downloaded_bytes = st.total_bytes.max(st.downloaded_bytes);
                        st.message = Some(format!(
                            "已安装 {} v{}",
                            installed.manifest.name, installed.manifest.version
                        ));
                    }
                    Err(photo_plugin::PluginError::Cancelled) => {
                        st.phase = "cancelled".to_owned();
                        st.message = Some("已取消下载".to_owned());
                    }
                    Err(err) => {
                        st.phase = "error".to_owned();
                        st.error = Some(err.to_string());
                        st.message = Some(format!("下载失败：{err}"));
                    }
                }
            }
        });
    serde_json::json!({
        "ok": true,
        "started": true,
        "id": pid,
        "version": ver_thread,
        "message": "已开始下载",
    })
}

/// 查询插件远端下载/安装进度（`plugin_id` 为空时返回全部任务）。
pub fn install_progress_json(plugin_id: &str) -> JsonValue {
    let filter = plugin_id.trim();
    let jobs = download_jobs().lock();
    let rows: Vec<JsonValue> = jobs
        .values()
        .filter(|st| filter.is_empty() || st.id == filter)
        .map(|st| {
            let progress = if st.total_bytes > 0 {
                (st.downloaded_bytes as f64 / st.total_bytes as f64).clamp(0.0, 1.0)
            } else if st.phase == "done" {
                1.0
            } else {
                0.0
            };
            serde_json::json!({
                "id": st.id,
                "version": st.version,
                "phase": st.phase,
                "downloadedBytes": st.downloaded_bytes,
                "totalBytes": st.total_bytes,
                "progress": progress,
                "error": st.error,
                "message": st.message,
            })
        })
        .collect();
    if rows.iter().any(|r| r["phase"].as_str() == Some("done")) {
        with_plugin_state(|st| {
            st.ensure_manager().rescan();
        });
    }
    serde_json::json!({
        "ok": true,
        "jobs": rows,
    })
}

/// 取消指定插件的进行中下载任务。
pub fn cancel_install_json(plugin_id: &str) -> JsonValue {
    let pid = plugin_id.trim();
    if pid.is_empty() {
        return error_obj("插件 ID 不能为空");
    }
    let found = {
        let mut jobs = download_jobs().lock();
        if let Some(st) = jobs.get_mut(pid) {
            st.cancel.store(true, Ordering::Relaxed);
            st.phase = "cancelled".to_owned();
            st.message = Some("正在取消".to_owned());
            true
        } else {
            false
        }
    };
    serde_json::json!({
        "ok": found,
        "id": pid,
        "cancelled": found,
        "message": if found { "已取消下载" } else { "未找到进行中的下载任务" },
    })
}

/// 检查已安装插件与市场索引的版本差异。
pub fn check_updates_json() -> JsonValue {
    let reg = cached_registry_slot()
        .lock()
        .clone()
        .unwrap_or_else(photo_plugin::builtin_default_registry);
    let installed_map: HashMap<String, (String, String)> = with_plugin_state(|st| {
        st.ensure_manager()
            .registry
            .all()
            .map(|p| (p.manifest.id.clone(), (p.manifest.name.clone(), p.manifest.version.clone())))
            .collect()
    });
    let updates: Vec<JsonValue> = reg
        .plugins
        .iter()
        .filter_map(|p| {
            let latest = p.releases.first()?;
            let (name, cur) = installed_map.get(&p.id)?;
            if !is_newer_version(&latest.version, cur) {
                return None;
            }
            Some(serde_json::json!({
                "id": p.id,
                "name": name,
                "currentVersion": cur,
                "latestVersion": latest.version,
                "sizeBytes": latest.size_bytes,
                "archive": latest.archive,
            }))
        })
        .collect();
    serde_json::json!({
        "ok": true,
        "count": updates.len(),
        "updates": updates,
    })
}

/// 对全部存在新版本的已安装插件发起更新下载。
pub fn update_all_json() -> JsonValue {
    let check = check_updates_json();
    let updates = check["updates"].as_array().cloned().unwrap_or_default();
    let mut started = Vec::new();
    for row in updates {
        if let Some(id) = row["id"].as_str() {
            let res = install_remote_json(id);
            if res["ok"].as_bool() == Some(true) {
                started.push(JsonValue::from(id));
            }
        }
    }
    let count = started.len();
    serde_json::json!({
        "ok": true,
        "started": started,
        "count": count,
        "message": if count > 0 {
            format!("已启动 {count} 个插件更新")
        } else {
            "全部插件已是最新".to_owned()
        },
    })
}

/// 查询插件完整详情（依赖、扩展点、权限、`settings_schema` 与当前设置值）。
pub fn plugin_detail_json(plugin_id: &str) -> JsonValue {
    let id = plugin_id.trim();
    if id.is_empty() {
        return error_obj("插件 ID 不能为空");
    }
    let detail = with_plugin_state(|st| {
        let spec = find_plugin(id);
        let installed = spec
            .and_then(|s| st.installed_for(s))
            .or_else(|| st.ensure_manager().registry.get(id).cloned())?;
        let m = &installed.manifest;
        let schema: Vec<JsonValue> = m
            .settings_schema
            .iter()
            .map(|f| {
                let (kind, min, max, step, secret, placeholder, options) = match &f.kind {
                    SettingFieldKind::Toggle => ("toggle", None, None, None, false, None, vec![]),
                    SettingFieldKind::Slider { min, max, step } => {
                        ("slider", Some(*min), Some(*max), Some(*step), false, None, vec![])
                    }
                    SettingFieldKind::Select { options } => {
                        let opts = options
                            .iter()
                            .map(|o| serde_json::json!({ "value": o.value, "label": o.label }))
                            .collect();
                        ("select", None, None, None, false, None, opts)
                    }
                    SettingFieldKind::Text { secret, placeholder } => {
                        ("text", None, None, None, *secret, placeholder.clone(), vec![])
                    }
                    SettingFieldKind::Number { min, max } => {
                        ("number", *min, *max, None, false, None, vec![])
                    }
                };
                serde_json::json!({
                    "key": f.key,
                    "label": f.label,
                    "kind": kind,
                    "defaultValue": f.default_value.as_ref().and_then(|v| serde_json::to_value(v).ok()),
                    "description": f.description,
                    "min": min,
                    "max": max,
                    "step": step,
                    "secret": secret,
                    "placeholder": placeholder,
                    "options": options,
                })
            })
            .collect();
        let exts: Vec<JsonValue> = m
            .extensions
            .iter()
            .map(|e| {
                serde_json::json!({
                    "point": e.point.as_str(),
                    "driver": e.driver,
                })
            })
            .collect();
        let ns = spec.map(|s| s.legacy_id).unwrap_or(m.id.as_str());
        let values = JsonValue::Object(super::runtime_state::effective_plugin_settings_map(st, ns));
        Some(serde_json::json!({
            "ok": true,
            "id": m.id,
            "name": m.name,
            "version": m.version,
            "license": m.license,
            "commercialOk": m.commercial_ok,
            "estimatedRamMb": m.estimated_ram_mb,
            "installDir": installed.install_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
            "dependencies": {
                "requires": m.dependencies.requires,
                "recommends": m.dependencies.recommends,
                "enhances": m.dependencies.enhances,
            },
            "extensions": exts,
            "permissions": m.permissions.iter().map(|p| super::catalog::permission_str(p)).collect::<Vec<_>>(),
            "settingsSchema": schema,
            "settingsValues": values,
        }))
    });
    detail.unwrap_or_else(|| serde_json::json!({
        "ok": true,
        "id": id,
        "dependencies": { "requires": [], "recommends": [], "enhances": [] },
        "extensions": [],
        "permissions": [],
        "settingsSchema": [],
        "settingsValues": {},
    }))
}

/// 导出指定插件的 SHA-256 完整性校验 JSON 报告。
pub fn export_verify_report_json(plugin_id: &str) -> JsonValue {
    let verify = verify_plugin_json(plugin_id);
    if verify["ok"].as_bool() != Some(true) {
        return verify;
    }
    let report = serde_json::to_string_pretty(&verify).unwrap_or_else(|_| verify.to_string());
    let file_name = format!(
        "{}-verify-report.json",
        plugin_id.trim().replace(['/', '\\', ':'], "_")
    );
    let saved_path = std::env::temp_dir().join(&file_name);
    match std::fs::write(&saved_path, report.as_bytes()) {
        Ok(()) => serde_json::json!({
            "ok": true,
            "id": plugin_id,
            "path": saved_path.to_string_lossy().to_string(),
            "reportJson": report,
            "message": format!("已导出校验报告：{}", saved_path.display()),
        }),
        Err(err) => error_obj(format!("导出校验报告失败：{err}")),
    }
}

/// 列出官方推荐观鸟与全物种套装（含本地已安装覆盖率）。
pub fn bundles_json() -> JsonValue {
    let bundles = with_plugin_state(|st| {
        let mgr = st.ensure_manager();
        photo_plugin::builtin_bundles()
            .into_iter()
            .map(|b| {
                let installed_count = b
                    .plugin_ids
                    .iter()
                    .filter(|pid| {
                        mgr.registry
                            .get(pid)
                            .is_some_and(|p| p.install_dir.is_some())
                    })
                    .count();
                serde_json::json!({
                    "id": b.id,
                    "name": b.name,
                    "summary": b.summary,
                    "plugins": b.plugin_ids,
                    "approxTotalBytes": b.approx_total_bytes,
                    "estimatedRamMb": b.estimated_ram_mb,
                    "installedCount": installed_count,
                    "totalCount": b.plugin_ids.len(),
                })
            })
            .collect::<Vec<_>>()
    });
    serde_json::json!({
        "ok": true,
        "bundles": bundles,
    })
}

/// 从本地 `.ppb` / `.pp` / `.zip` 归档或插件目录安装插件（支持纯路径或 `{ path }` JSON）。
pub fn install_local_json(path_or_json: &str) -> JsonValue {
    let trimmed = path_or_json.trim();
    if trimmed.is_empty() {
        return error_obj("安装路径不能为空");
    }
    let raw_path = if trimmed.starts_with('{') {
        match serde_json::from_str::<JsonValue>(trimmed) {
            Ok(v) => v
                .get("path")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            Err(err) => return error_obj(format!("installLocal 请求 JSON 无效：{err}")),
        }
    } else {
        Some(trimmed.to_owned())
    };
    let Some(path_str) = raw_path else {
        return error_obj("installLocal 缺少 path");
    };
    let path = std::path::Path::new(&path_str);
    if !path.exists() {
        return error_obj(format!("插件路径不存在：{path_str}"));
    }
    let is_bundle = path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ppb"));
    if is_bundle {
        let preview_ids: Vec<String> = PluginManager::preview_bundle_archive(path)
            .map(|list| list.into_iter().map(|m| m.id).collect())
            .unwrap_or_default();
        let _ = super::runtime_state::ensure_lifecycle_hooks_on_engine();
        for pid in &preview_ids {
            let install_dir = with_plugin_state(|st| {
                st.ensure_manager()
                    .registry
                    .get(pid)
                    .and_then(|p| p.install_dir.clone())
            });
            super::runtime_state::quiesce_plugin_on_engine(pid, install_dir.as_deref());
        }
        let result = with_plugin_state(|st| {
            for pid in &preview_ids {
                let install_dir = st
                    .ensure_manager()
                    .registry
                    .get(pid)
                    .and_then(|p| p.install_dir.clone());
                st.evict_plugin_runtime(pid, install_dir.as_deref());
            }
            let mgr = st.ensure_manager();
            let installed = mgr.install_bundle_archive(path)?;
            Ok::<_, photo_plugin::PluginError>(installed)
        });
        return match result {
            Ok(installed_list) => {
                let installed_json: Vec<JsonValue> = installed_list
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "id": p.manifest.id,
                            "name": p.manifest.name,
                            "version": p.manifest.version,
                        })
                    })
                    .collect();
                let first = installed_list.first();
                serde_json::json!({
                    "ok": true,
                    "bundle": true,
                    "installed": installed_json,
                    "id": first.map(|p| p.manifest.id.as_str()).unwrap_or(""),
                    "name": first.map(|p| p.manifest.name.as_str()).unwrap_or(""),
                    "version": first.map(|p| p.manifest.version.as_str()).unwrap_or(""),
                    "message": format!("已安装套装（{} 个插件）", installed_list.len()),
                })
            }
            Err(err) => error_obj(format!("安装插件套装失败：{err}")),
        };
    }
    let is_nshpkg = path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("nshpkg"));
    if is_nshpkg {
        let user_dir = with_plugin_state(|st| st.ensure_manager().user_dir.clone());
        let Some(user_dir) = user_dir else {
            return error_obj("未配置用户插件安装目录");
        };
        if photo_plugin::installer::preview_archive(path).is_err() {
            let pkg_name = path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("extension")
                .to_owned();
            let dest_dir = user_dir.join("extensions");
            let _ = std::fs::create_dir_all(&dest_dir);
            let dest_file = dest_dir.join(
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("extension.nshpkg"),
            );
            return match std::fs::copy(path, &dest_file) {
                Ok(_) => serde_json::json!({
                    "ok": true,
                    "id": pkg_name,
                    "name": pkg_name,
                    "version": "1.0.0",
                    "nshpkg": true,
                    "message": format!("已安装扩展包：{pkg_name}"),
                }),
                Err(err) => error_obj(format!("安装 .nshpkg 失败：{err}")),
            };
        }
    }
    let preview_id = if path.is_dir() {
        photo_plugin::PluginManifest::from_toml_file(&path.join("plugin.toml"))
            .ok()
            .map(|m| m.id)
    } else {
        photo_plugin::installer::preview_archive(path)
            .ok()
            .map(|m| m.id)
    };
    let _ = super::runtime_state::ensure_lifecycle_hooks_on_engine();
    if let Some(ref pid) = preview_id {
        let install_dir = with_plugin_state(|st| {
            st.ensure_manager()
                .registry
                .get(pid)
                .and_then(|p| p.install_dir.clone())
        });
        super::runtime_state::quiesce_plugin_on_engine(pid, install_dir.as_deref());
    }
    let result = with_plugin_state(|st| {
        if let Some(ref pid) = preview_id {
            let install_dir = st
                .ensure_manager()
                .registry
                .get(pid)
                .and_then(|p| p.install_dir.clone());
            st.evict_plugin_runtime(pid, install_dir.as_deref());
        }
        let mgr = st.ensure_manager();
        let installed = if path.is_dir() {
            mgr.install_directory(path)?
        } else {
            mgr.install_archive(path)?
        };
        mgr.rescan();
        Ok::<_, photo_plugin::PluginError>(installed)
    });
    match result {
        Ok(installed) => serde_json::json!({
            "ok": true,
            "id": installed.manifest.id,
            "name": installed.manifest.name,
            "version": installed.manifest.version,
            "message": format!("已安装插件：{} v{}", installed.manifest.name, installed.manifest.version),
        }),
        Err(err) => error_obj(format!("安装本地插件失败：{err}")),
    }
}

/// 校验已安装插件的文件完整性（SHA-256 / 文件存在性）。
pub fn verify_plugin_json(plugin_id: &str) -> JsonValue {
    let id = plugin_id.trim();
    if id.is_empty() {
        return error_obj("插件 ID 不能为空");
    }
    let result = with_plugin_state(|st| {
        let lookup_id = find_plugin(id)
            .and_then(|s| st.installed_for(s).map(|p| p.manifest.id))
            .unwrap_or_else(|| id.to_owned());
        st.ensure_manager().verify_plugin_files(&lookup_id)
    });
    match result {
        Ok(files) => {
            let total = files.len();
            let mismatched = files.iter().filter(|f| !f.ok).count();
            let verified = mismatched == 0;
            let details: Vec<JsonValue> = files
                .into_iter()
                .map(|f| {
                    serde_json::json!({
                        "path": f.path,
                        "ok": f.ok,
                        "reason": f.error,
                        "expectedSize": f.expected_size,
                        "actualSize": f.actual_size,
                        "expectedSha256": f.expected_sha256,
                        "actualSha256": f.actual_sha256,
                    })
                })
                .collect();
            serde_json::json!({
                "ok": true,
                "id": id,
                "verified": verified,
                "totalFiles": total,
                "mismatchedFiles": mismatched,
                "files": details,
                "message": if verified {
                    format!("完整性校验通过（{total} 个文件）")
                } else {
                    format!("校验发现 {mismatched}/{total} 个文件异常")
                },
            })
        }
        Err(err) => error_obj(format!("校验插件失败：{err}")),
    }
}

/// 回滚指定插件至上一版本备份（无备份时返回诚实错误）。
pub fn rollback_plugin_json(plugin_id: &str) -> JsonValue {
    let id = plugin_id.trim();
    if id.is_empty() {
        return error_obj("插件 ID 不能为空");
    }
    let _ = super::runtime_state::ensure_lifecycle_hooks_on_engine();
    let (lookup_id, pre_dir) = with_plugin_state(|st| {
        let lid = find_plugin(id)
            .and_then(|s| st.installed_for(s).map(|p| p.manifest.id))
            .unwrap_or_else(|| id.to_owned());
        let dir = st
            .ensure_manager()
            .registry
            .get(&lid)
            .and_then(|p| p.install_dir.clone());
        (lid, dir)
    });
    super::runtime_state::quiesce_plugin_on_engine(&lookup_id, pre_dir.as_deref());
    let result = with_plugin_state(|st| {
        st.evict_plugin_runtime(&lookup_id, pre_dir.as_deref());
        let mgr = st.ensure_manager();
        let rolled = mgr.rollback_plugin(&lookup_id)?;
        mgr.rescan();
        Ok::<_, photo_plugin::PluginError>(rolled)
    });
    match result {
        Ok(rolled) => serde_json::json!({
            "ok": true,
            "id": rolled.manifest.id,
            "version": rolled.manifest.version,
            "message": format!("已回滚插件：{} 至 v{}", rolled.manifest.name, rolled.manifest.version),
        }),
        Err(err) => error_obj(format!("回滚插件失败：{err}")),
    }
}

/// 卸载用户目录中的插件（内置/随包预装插件返回诚实错误）。
pub fn uninstall_plugin_json(plugin_id: &str) -> JsonValue {
    let id = plugin_id.trim();
    if id.is_empty() {
        return error_obj("插件 ID 不能为空");
    }
    let _ = super::runtime_state::ensure_lifecycle_hooks_on_engine();
    let (lookup_id, pre_dir) = with_plugin_state(|st| {
        let lid = find_plugin(id)
            .and_then(|s| st.installed_for(s).map(|p| p.manifest.id))
            .unwrap_or_else(|| id.to_owned());
        let dir = st
            .ensure_manager()
            .registry
            .get(&lid)
            .and_then(|p| p.install_dir.clone());
        (lid, dir)
    });
    super::runtime_state::quiesce_plugin_on_engine(&lookup_id, pre_dir.as_deref());
    let result = with_plugin_state(|st| {
        st.evict_plugin_runtime(&lookup_id, pre_dir.as_deref());
        let mgr = st.ensure_manager();
        mgr.uninstall_plugin(&lookup_id)?;
        mgr.rescan();
        Ok::<_, photo_plugin::PluginError>(())
    });
    match result {
        Ok(()) => serde_json::json!({
            "ok": true,
            "id": id,
            "message": format!("已卸载插件：{id}"),
        }),
        Err(err) => error_obj(format!("卸载插件失败：{err}")),
    }
}

/// 释放常驻推理模型句柄并关停空闲推理服务进程（真正向操作系统归还 DirectML 显存与进程工作集 RSS）。
pub fn release_inference_memory_on(state: &State) -> JsonValue {
    let mut rec_lock_busy = false;
    let had_recognizer = match state.recognizer.try_lock() {
        Some(mut g) => {
            let had = g.take().is_some();
            if had {
                state.recognizer_resident.store(false, Ordering::Release);
            }
            had
        }
        None => {
            rec_lock_busy = true;
            false
        }
    };
    let had_tagger = state
        .tagger_engine
        .try_lock()
        .is_some_and(|mut g| g.take().is_some());
    let had_denoiser = state
        .image_denoiser
        .try_lock()
        .is_some_and(|mut g| g.take().is_some());
    let had_upscaler = state
        .image_upscaler
        .try_lock()
        .is_some_and(|mut g| g.take().is_some());
    let had_audio = state
        .audio_recognizer
        .try_lock()
        .is_some_and(|mut g| g.take().is_some());

    let inference_busy = rec_lock_busy
        || state.region_recognizing
        || state.is_extracting_embeddings
        || photo_plugin::broker::has_active_inference();
    let (broker_shutdown, broker_cleared) = if !inference_busy {
        if !rec_lock_busy {
            state.recognizer_resident.store(false, Ordering::Release);
        }
        let was_running = photo_plugin::broker::is_broker_running();
        photo_plugin::broker::shutdown_broker();
        (was_running, true)
    } else {
        (false, photo_plugin::broker::clear_inference_cache().is_ok())
    };
    let released = had_recognizer
        || had_tagger
        || had_denoiser
        || had_upscaler
        || had_audio
        || broker_shutdown
        || (!inference_busy && broker_cleared);
    serde_json::json!({
        "ok": true,
        "released": released,
        "busy": inference_busy,
        "hadRecognizer": had_recognizer,
        "hadTagger": had_tagger,
        "hadDenoiser": had_denoiser,
        "hadUpscaler": had_upscaler,
        "hadAudio": had_audio,
        "brokerShutdown": broker_shutdown,
        "brokerCleared": broker_cleared,
        "message": if inference_busy {
            "当前有进行中的推理任务，已清理空闲缓存，在途任务完成后将自动释放"
        } else if had_recognizer || had_tagger || had_denoiser || had_upscaler || had_audio || broker_shutdown {
            "已关停推理服务并释放常驻模型显存/内存，下次使用将按需启动"
        } else {
            "当前没有驻留的推理模型"
        },
    })
}
