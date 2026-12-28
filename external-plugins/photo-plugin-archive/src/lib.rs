//! 原生进程业务插件：模板归档导出与存储卡/目录导入来源。
//!
//! 通过宿主 Socket 全双工并发 JSON-RPC 2.0 通信；照片清单、观测记录与元数据来自宿主通用服务，
//! 归档文件由插件进程通过 std::fs 流式复制，导入核心文件传输仍由宿主导入工作区执行。

mod archive;
#[allow(dead_code)]
mod ingest;
mod template;
mod xmp;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use photo_plugin::transport::{HostCaller, RpcConnection, RpcError};
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ListItem, SelectOption, Spacing, TextStyle, Tone, UiEvent,
    UiNode, UiResponse,
};
use serde_json::{Value, json};

use archive::{
    ArchiveExportOptions, ArchiveExportReport, ArchivePlan, ArchiveSourceItem, build_archive_plan,
    build_archive_preview, execute_archive_plan,
};
use template::ArchiveTemplatePreset;

/// Socket 进程插件协议版本（与宿主 PROCESS_PROTOCOL_VERSION 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-archive";
const PLUGIN_METHODS: [&str; 6] = [
    "initialize",
    "ui.render",
    "ui.event",
    "background.run",
    "archive.export",
    "ingest.list_sources",
];
const ACTION_ARCHIVE: &str = "archive.export";
const DIALOG_ARCHIVE: &str = "archive.dialog";
const SETTING_DEST_DIR: &str = "dest_dir";
const JOB_ARCHIVE: &str = "archive.export";
const MAX_PREVIEW_SAMPLES: usize = 60;

/// 归档弹窗草稿状态（与目录缓存解耦，按键编辑模板绝不触发元数据 RPC 或磁盘 I/O）。
#[derive(Debug, Clone)]
pub struct ArchiveDialogState {
    pub loaded: bool,
    pub dest_dir: String,
    pub folder_template: String,
    pub filename_template: String,
    pub include_siblings: bool,
    pub generate_xmp: bool,
    pub xmp_include_adjustments: bool,
    pub scope_selected: bool,
    pub running: bool,
    pub progress: Option<(usize, usize, String)>,
    pub report: Option<ArchiveExportReport>,
    pub status: Option<String>,
}

impl Default for ArchiveDialogState {
    fn default() -> Self {
        let def = ArchiveTemplatePreset::default();
        Self {
            loaded: false,
            dest_dir: String::new(),
            folder_template: def.folder_template().to_string(),
            filename_template: def.filename_template().to_string(),
            include_siblings: true,
            generate_xmp: false,
            xmp_include_adjustments: true,
            scope_selected: false,
            running: false,
            progress: None,
            report: None,
            status: None,
        }
    }
}

/// 目录轻量照片清单缓存（仅来源于单次 `host.library.list`，与模板草稿完全分离）。
#[derive(Debug, Clone)]
struct ArchiveDirCache {
    folder: String,
    entries: Vec<(String, ArchiveSourceItem)>,
}

/// 插件进程内存状态（受 `Arc<Mutex<PluginState>>` 保护，严禁持锁执行任何 RPC 或磁盘 I/O）。
#[derive(Default)]
pub struct PluginState {
    archive: ArchiveDialogState,
    dir_cache: Option<ArchiveDirCache>,
}

/// 宿主 RPC 抽象：线程安全、可克隆，便于并发工作线程与单测注入假宿主。
pub(crate) trait HostRpc: Clone + Send + Sync + 'static {
    fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}

impl HostRpc for HostCaller {
    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match HostCaller::request(self, method, params) {
            Ok(value) => Ok(value),
            Err(RpcError::Remote(message)) => Err(message),
            Err(err) => Err(format!("宿主服务请求失败: {err}")),
        }
    }
}

fn notify_effect(message: &str, is_error: bool) -> HostEffect {
    HostEffect::Notify {
        message: message.to_string(),
        is_error,
    }
}

fn ctx_active_folder(ctx: &Value) -> String {
    ctx.get("activeFolder")
        .or_else(|| ctx.get("active_folder"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn ctx_selected_paths(ctx: &Value) -> Vec<String> {
    ctx.get("selectedPaths")
        .or_else(|| ctx.get("selected_paths"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn ctx_setting<'a>(ctx: &'a Value, key: &str) -> Option<&'a Value> {
    ctx.get("settings").and_then(|s| s.get(key))
}

fn meta_str<'a>(meta: Option<&'a Value>, key: &str) -> Option<&'a str> {
    meta?
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_placeholder_species(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed == "<未识别>"
        || trimmed == "未识别"
        || trimmed.eq_ignore_ascii_case("unknown")
}

fn clean_species(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !is_placeholder_species(s))
        .map(str::to_string)
}

fn clean_province(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| {
            !s.is_empty() && *s != "未知" && *s != "未知省份" && *s != "未识别" && *s != "<未识别>"
        })
        .map(str::to_string)
}

/// 统一规范化相对路径用于选中匹配：剥离 `activeFolder` 前缀（兼容 Windows `\\?\` 与大小写）、前导 `./` 与冗余分隔符。
fn normalize_rel_for_match(raw: &str, active_folder: &str) -> String {
    let strip_verbatim = |v: &str| -> String {
        let norm = v.trim().replace('\\', "/");
        if let Some(rest) = norm
            .strip_prefix("//?/UNC/")
            .or_else(|| norm.strip_prefix("//?/unc/"))
        {
            format!("//{rest}")
        } else if let Some(rest) = norm.strip_prefix("//?/") {
            rest.to_string()
        } else {
            norm
        }
    };
    let mut s = strip_verbatim(raw);
    let folder_norm = strip_verbatim(active_folder)
        .trim_end_matches('/')
        .to_string();
    if !folder_norm.is_empty() {
        if let Some(rest) = s.strip_prefix(&folder_norm)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            s = rest.trim_start_matches('/').to_string();
        } else {
            #[cfg(windows)]
            {
                let f_low = folder_norm.to_lowercase();
                let s_low = s.to_lowercase();
                if s_low.starts_with(&f_low) {
                    let rest = &s[folder_norm.len()..];
                    if rest.is_empty() || rest.starts_with('/') {
                        s = rest.trim_start_matches('/').to_string();
                    }
                }
            }
        }
    }
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    let parts: Vec<&str> = s
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    parts.join("/")
}

fn build_selected_set(ctx: &Value, folder: &str) -> HashSet<String> {
    ctx_selected_paths(ctx)
        .into_iter()
        .map(|p| normalize_rel_for_match(&p, folder))
        .filter(|p| !p.is_empty())
        .collect()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_report(report: &ArchiveExportReport) -> String {
    format!(
        "复制 {} 个文件，跳过同路径 {}，失败 {}；XMP 写入 {}，跳过 {}，失败 {}",
        report.copied_files,
        report.skipped_same_path,
        report.failed_files,
        report.xmp_written,
        report.xmp_skipped,
        report.xmp_failed
    )
}

fn resolve_photo_path(folder: &str, rel_path: &str) -> PathBuf {
    let p = Path::new(rel_path);
    if p.is_absolute() || folder.trim().is_empty() {
        p.to_path_buf()
    } else {
        Path::new(folder).join(p)
    }
}

fn metadata_error_is_unsupported(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("未支持")
        || lower.contains("不支持")
        || lower.contains("未知方法")
        || lower.contains("unknown method")
        || lower.contains("method not found")
        || lower.contains("not supported")
        || lower.contains("unsupported")
}

fn fetch_metadata<H: HostRpc>(host: &H, rel: &str, state: &mut (bool, bool)) -> Option<Value> {
    if state.1 {
        return None;
    }
    match host.call("host.library.metadata", json!({ "rel_path": rel })) {
        Ok(value) if value.is_object() => Some(value),
        Ok(_) => None,
        Err(err) => {
            // 仅当宿主明确不支持该方法时才对整批降级；单张失败继续尝试后续照片。
            if metadata_error_is_unsupported(&err) {
                state.1 = true;
            }
            None
        }
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() && !path.is_absolute() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn absolute_lexical(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    lexical_normalize(&abs)
}

fn canonicalize_nearest_existing(path: &Path) -> PathBuf {
    let abs = absolute_lexical(path);
    let mut cur = Some(abs.as_path());
    while let Some(candidate) = cur {
        if let Ok(real) = std::fs::canonicalize(candidate) {
            return match abs.strip_prefix(candidate) {
                Ok(rel) if !rel.as_os_str().is_empty() => real.join(rel),
                _ => real,
            };
        }
        cur = candidate.parent();
    }
    abs
}

fn plugin_install_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(raw) = std::env::var_os("PITTA_PLUGIN_DIR") {
        let p = PathBuf::from(raw);
        if !p.as_os_str().is_empty() {
            dirs.push(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.to_path_buf());
        if parent.file_name().is_some_and(|n| n == "bin")
            && let Some(root) = parent.parent()
        {
            dirs.push(root.to_path_buf());
        }
    }
    dirs
}

fn validate_dest_root(dest_root: &Path) -> Result<(), String> {
    if dest_root.as_os_str().is_empty() {
        return Err("请填写归档目标目录".to_string());
    }
    if !dest_root.is_absolute() {
        return Err("归档目标目录必须是绝对路径".to_string());
    }
    let dest_norm = canonicalize_nearest_existing(dest_root);
    for plugin_dir in plugin_install_dirs() {
        let plugin_norm = canonicalize_nearest_existing(&plugin_dir);
        if dest_norm == plugin_norm || dest_norm.starts_with(&plugin_norm) {
            return Err("归档目标目录不能位于插件目录内".to_string());
        }
    }
    Ok(())
}

/// 从 `host.library.list` 单条照片 JSON 构造轻量 `ArchiveSourceItem`（零额外 RPC、零磁盘 I/O）。
fn source_item_from_list_photo(folder: &str, photo: &Value) -> Option<(String, ArchiveSourceItem)> {
    let rel = photo
        .get("rel_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let rel_norm = normalize_rel_for_match(&rel, folder);
    let primary_path = resolve_photo_path(folder, &rel);
    let base_name = photo
        .get("base_name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            primary_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let first_subject = photo
        .get("subjects")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let species = clean_species(photo.get("taxon_name").and_then(Value::as_str)).or_else(|| {
        clean_species(
            first_subject
                .and_then(|s| s.get("display_name"))
                .and_then(Value::as_str),
        )
    });
    let latin_name = first_subject
        .and_then(|s| s.get("latin_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let date_taken = photo
        .get("date_taken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let province = clean_province(photo.get("province").and_then(Value::as_str));
    let rating = photo
        .get("rating")
        .and_then(Value::as_u64)
        .map(|v| v.min(5) as u8)
        .unwrap_or(0);
    let flag = photo
        .get("flag")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let file_size = photo.get("file_size").and_then(Value::as_u64).unwrap_or(0);
    let is_bird = photo.get("is_bird").and_then(Value::as_bool);
    Some((
        rel_norm,
        ArchiveSourceItem {
            primary_path,
            base_name,
            species,
            latin_name,
            date_taken,
            location: None,
            province,
            camera: None,
            file_size,
            rating,
            flag,
            color_label: None,
            keywords: Vec::new(),
            is_bird,
            metadata: None,
        },
    ))
}

fn load_dir_cache_from_host<H: HostRpc>(host: &H, ctx: &Value) -> Result<ArchiveDirCache, String> {
    let list = host.call("host.library.list", json!({}))?;
    let folder = {
        let from_ctx = ctx_active_folder(ctx);
        if from_ctx.trim().is_empty() {
            list.get("folder")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            from_ctx
        }
    };
    let photos = list
        .get("photos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entries = photos
        .iter()
        .filter_map(|p| source_item_from_list_photo(&folder, p))
        .collect();
    Ok(ArchiveDirCache { folder, entries })
}

fn ensure_dir_cache<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    ctx: &Value,
) -> Result<ArchiveDirCache, String> {
    let active_folder = ctx_active_folder(ctx);
    {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = guard.dir_cache.as_ref()
            && (active_folder.is_empty() || cache.folder == active_folder)
        {
            return Ok(cache.clone());
        }
    }
    let loaded = load_dir_cache_from_host(host, ctx)?;
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    guard.dir_cache = Some(loaded.clone());
    Ok(loaded)
}

fn filter_cached_items(
    cache: &ArchiveDirCache,
    ctx: &Value,
    scope_selected: bool,
) -> Vec<ArchiveSourceItem> {
    if !scope_selected {
        return cache.entries.iter().map(|(_, item)| item.clone()).collect();
    }
    let selected_set = build_selected_set(ctx, &cache.folder);
    // 严格安全守卫：仅归档选中模式且无选中项时返回空集合，绝不回退为归档整个目录。
    if selected_set.is_empty() {
        return Vec::new();
    }
    cache
        .entries
        .iter()
        .filter(|(rel_norm, _)| selected_set.contains(rel_norm))
        .map(|(_, item)| item.clone())
        .collect()
}

/// 生成完整归档计划（包含 N+1 完整元数据查询、兄弟文件发现与磁盘冲突检测），仅由后台任务或显式导出 RPC 调用。
fn build_plan_from_host<H: HostRpc>(
    host: &H,
    ctx: &Value,
    options: &ArchiveExportOptions,
    scope_selected: bool,
) -> Result<ArchivePlan, String> {
    let list = host.call("host.library.list", json!({}))?;
    let folder = {
        let from_ctx = ctx_active_folder(ctx);
        if from_ctx.trim().is_empty() {
            list.get("folder")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            from_ctx
        }
    };
    let selected_set = if scope_selected {
        let set = build_selected_set(ctx, &folder);
        // 严格安全守卫：scope_selected && selected_norm.is_empty() 必须返回空计划，绝不归档整个目录！
        if set.is_empty() {
            return Ok(ArchivePlan::default());
        }
        Some(set)
    } else {
        None
    };

    let photos = list
        .get("photos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let obs_map: HashMap<String, Value> = host
        .call("host.library.observations", json!({}))
        .ok()
        .and_then(|v| v.get("observations").and_then(Value::as_array).cloned())
        .map(|arr| {
            let mut map = HashMap::new();
            for obs in arr {
                if let Some(rel) = obs.get("rel_path").and_then(Value::as_str) {
                    map.entry(normalize_rel_for_match(rel, &folder))
                        .or_insert_with(|| obs.clone());
                }
            }
            map
        })
        .unwrap_or_default();

    let mut meta_state = (false, false);
    let mut items: Vec<ArchiveSourceItem> = Vec::new();
    for photo in photos {
        let rel = photo
            .get("rel_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if rel.trim().is_empty() {
            continue;
        }
        let rel_norm = normalize_rel_for_match(&rel, &folder);
        if let Some(ref selected) = selected_set
            && !selected.contains(&rel_norm)
        {
            continue;
        }
        let primary_path = resolve_photo_path(&folder, &rel);
        let meta = fetch_metadata(host, &rel, &mut meta_state);
        let obs = obs_map.get(&rel_norm);
        let base_name = photo
            .get("base_name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                primary_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let first_photo_subject = photo
            .get("subjects")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first());
        let first_subject_latin = first_photo_subject
            .and_then(|s| s.get("latin_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let species = clean_species(meta_str(meta.as_ref(), "taxon_name"))
            .or_else(|| {
                clean_species(
                    meta.as_ref()
                        .and_then(|m| m.get("subjects"))
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(|s| s.get("display_name"))
                        .and_then(Value::as_str),
                )
            })
            .or_else(|| clean_species(photo.get("taxon_name").and_then(Value::as_str)))
            .or_else(|| {
                clean_species(
                    first_photo_subject
                        .and_then(|s| s.get("display_name"))
                        .and_then(Value::as_str),
                )
            })
            .or_else(|| clean_species(obs.and_then(|o| o.get("zh_name")).and_then(Value::as_str)));
        let latin_name = meta_str(meta.as_ref(), "species_latin")
            .map(str::to_string)
            .or_else(|| {
                meta.as_ref()
                    .and_then(|m| m.get("subjects"))
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|s| s.get("latin_name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                obs.and_then(|o| o.get("sci_name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .or(first_subject_latin);
        let date_taken = meta_str(meta.as_ref(), "date_taken")
            .map(str::to_string)
            .or_else(|| {
                photo
                    .get("date_taken")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .or_else(|| {
                obs.and_then(|o| o.get("observed_at"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let location = meta_str(meta.as_ref(), "location")
            .map(str::to_string)
            .or_else(|| {
                obs.and_then(|o| o.get("location_name"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let province = clean_province(meta_str(meta.as_ref(), "province"))
            .or_else(|| clean_province(photo.get("province").and_then(Value::as_str)));
        let camera = meta_str(meta.as_ref(), "camera_model").map(str::to_string);
        let rating = meta
            .as_ref()
            .and_then(|m| m.get("rating"))
            .and_then(Value::as_u64)
            .map(|v| v.min(5) as u8)
            .or_else(|| {
                photo
                    .get("rating")
                    .and_then(Value::as_u64)
                    .map(|v| v.min(5) as u8)
            })
            .unwrap_or(0);
        let flag = meta_str(meta.as_ref(), "flag")
            .map(str::to_string)
            .or_else(|| {
                photo
                    .get("flag")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let color_label = meta_str(meta.as_ref(), "color_label").map(str::to_string);
        let keywords = meta
            .as_ref()
            .and_then(|m| m.get("keywords"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let file_size = photo
            .get("file_size")
            .and_then(Value::as_u64)
            .or_else(|| {
                meta.as_ref()
                    .and_then(|m| m.get("file_size"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(0);
        let is_bird = meta
            .as_ref()
            .and_then(|m| m.get("is_bird"))
            .and_then(Value::as_bool)
            .or_else(|| photo.get("is_bird").and_then(Value::as_bool));
        items.push(ArchiveSourceItem {
            primary_path,
            base_name,
            species,
            latin_name,
            date_taken,
            location,
            province,
            camera,
            file_size,
            rating,
            flag,
            color_label,
            keywords,
            is_bird,
            metadata: meta,
        });
    }
    Ok(build_archive_plan(&items, options))
}

fn execute_archive_with_host<H: HostRpc, F: FnMut(archive::ArchiveExportProgress)>(
    host: &H,
    ctx: &Value,
    options: &ArchiveExportOptions,
    scope_selected: bool,
    task_id: &str,
    mut on_progress: F,
) -> Result<(ArchivePlan, ArchiveExportReport), String> {
    let plan = build_plan_from_host(host, ctx, options, scope_selected)?;
    let cancel = AtomicBool::new(false);
    let mut cb = |p: archive::ArchiveExportProgress| {
        let _ = host.call(
            "host.task.progress",
            json!({
                "task_id": task_id,
                "current": p.done_files as u64,
                "total": p.total_files as u64,
                "message": p.current_file
            }),
        );
        on_progress(p);
    };
    let report = execute_archive_plan(&plan, options, &cancel, &mut cb);
    Ok((plan, report))
}

fn archive_options_from_draft(draft: &ArchiveDialogState) -> ArchiveExportOptions {
    ArchiveExportOptions {
        dest_root: PathBuf::from(draft.dest_dir.trim()),
        folder_template: draft.folder_template.clone(),
        filename_template: draft.filename_template.clone(),
        include_siblings: draft.include_siblings,
        generate_xmp: draft.generate_xmp,
        xmp_include_adjustments: draft.xmp_include_adjustments,
        start_seq: 1,
    }
}

fn ensure_archive_init<H: HostRpc>(host: &H, state: &Arc<Mutex<PluginState>>, ctx: &Value) {
    let already_loaded = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .archive
        .loaded;
    if already_loaded {
        return;
    }
    let from_ctx = ctx_setting(ctx, SETTING_DEST_DIR)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let from_host = if from_ctx.is_some() {
        from_ctx
    } else {
        host.call("host.settings.get", json!({ "key": SETTING_DEST_DIR }))
            .ok()
            .and_then(|resp| {
                resp.get("value")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .filter(|s| !s.trim().is_empty())
    };
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if guard.archive.loaded {
        return;
    }
    if let Some(value) = from_host {
        guard.archive.dest_dir = value;
    }
    if guard.archive.dest_dir.trim().is_empty() {
        let folder = ctx_active_folder(ctx);
        if !folder.trim().is_empty() {
            guard.archive.dest_dir = Path::new(&folder)
                .join("archive")
                .to_string_lossy()
                .to_string();
        }
    }
    guard.archive.scope_selected = ctx_selected_paths(ctx).len() > 1;
    guard.archive.loaded = true;
}

fn render_archive_dialog<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    ctx: &Value,
) -> Result<UiResponse, String> {
    ensure_archive_init(host, state, ctx);
    let dir_cache_res = ensure_dir_cache(host, state, ctx);
    let draft = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .archive
        .clone();

    let preset_value = ArchiveTemplatePreset::ALL
        .iter()
        .find(|p| {
            p.folder_template() == draft.folder_template.trim()
                && p.filename_template() == draft.filename_template.trim()
        })
        .map(|p| p.key().to_string())
        .unwrap_or_else(|| "自定义".to_string());
    let preset_options: Vec<SelectOption> = ArchiveTemplatePreset::ALL
        .iter()
        .map(|p| SelectOption {
            value: p.key().to_string(),
            label: format!("{}  {}", p.label(), p.display_pattern()),
        })
        .collect();

    let mut children: Vec<UiNode> = Vec::new();
    children.push(UiNode::Section {
        title: "目标目录".to_string(),
        collapsible: false,
        children: vec![
            UiNode::TextInput {
                id: "archive.dest_dir".to_string(),
                placeholder: "目标归档目录".to_string(),
                value: draft.dest_dir.clone(),
                secret: false,
            },
            UiNode::Toggle {
                id: "archive.scope_selected".to_string(),
                label: "仅归档当前选中照片".to_string(),
                checked: draft.scope_selected,
            },
        ],
    });
    children.push(UiNode::Section {
        title: "归档模板".to_string(),
        collapsible: false,
        children: vec![
            UiNode::Select {
                id: "archive.preset".to_string(),
                label: "预设".to_string(),
                value: preset_value,
                options: preset_options,
            },
            UiNode::TextInput {
                id: "archive.folder_template".to_string(),
                placeholder: "目录模板，如 {year}/{month}/{species}".to_string(),
                value: draft.folder_template.clone(),
                secret: false,
            },
            UiNode::TextInput {
                id: "archive.filename_template".to_string(),
                placeholder: "文件名模板，如 {name}".to_string(),
                value: draft.filename_template.clone(),
                secret: false,
            },
        ],
    });
    let mut option_children = vec![
        UiNode::Toggle {
            id: "archive.include_siblings".to_string(),
            label: "包含同名兄弟文件（RAW+JPEG 配对）".to_string(),
            checked: draft.include_siblings,
        },
        UiNode::Toggle {
            id: "archive.generate_xmp".to_string(),
            label: "同时生成 .xmp 旁车".to_string(),
            checked: draft.generate_xmp,
        },
    ];
    if draft.generate_xmp {
        option_children.push(UiNode::Toggle {
            id: "archive.xmp_adjustments".to_string(),
            label: "XMP 含调色与裁切".to_string(),
            checked: draft.xmp_include_adjustments,
        });
    }
    children.push(UiNode::Section {
        title: "选项".to_string(),
        collapsible: false,
        children: option_children,
    });
    children.push(UiNode::HStack {
        gap: Spacing::Sm,
        align: Align::Center,
        children: vec![
            UiNode::Button {
                id: "archive.start".to_string(),
                label: if draft.running {
                    "归档中…".to_string()
                } else {
                    "开始归档".to_string()
                },
                variant: ButtonVariant::Primary,
                disabled: draft.running,
            },
            UiNode::Button {
                id: "archive.close".to_string(),
                label: "关闭".to_string(),
                variant: ButtonVariant::Ghost,
                disabled: false,
            },
        ],
    });

    let validation =
        template::validate_archive_templates(&draft.folder_template, &draft.filename_template);
    let mut preview_children: Vec<UiNode> = Vec::new();
    match validation {
        Err(err) => preview_children.push(UiNode::Text {
            value: err,
            style: TextStyle::Body,
            tone: Tone::Danger,
        }),
        Ok(()) => match dir_cache_res {
            Err(err) => preview_children.push(UiNode::Text {
                value: err,
                style: TextStyle::Body,
                tone: Tone::Danger,
            }),
            Ok(cache) => {
                let matched = filter_cached_items(&cache, ctx, draft.scope_selected);
                let options = archive_options_from_draft(&draft);
                let preview = build_archive_preview(&matched, &options, MAX_PREVIEW_SAMPLES);
                let mut summary = format!(
                    "{} 组 / 约 {}",
                    preview.total_groups,
                    format_bytes(preview.total_bytes)
                );
                if preview.in_batch_collisions > 0 {
                    summary.push_str(&format!(" / 批内重名顺延 {}", preview.in_batch_collisions));
                }
                if draft.include_siblings {
                    summary.push_str(" / 含兄弟文件（执行时检测）");
                }
                if draft.generate_xmp {
                    summary.push_str(" / 生成 XMP");
                }
                preview_children.push(UiNode::Text {
                    value: summary,
                    style: TextStyle::Caption,
                    tone: Tone::Muted,
                });
                let items: Vec<ListItem> = preview
                    .samples
                    .iter()
                    .enumerate()
                    .map(|(idx, sample)| ListItem {
                        id: format!("archive.preview:{idx}"),
                        title: sample.rel_display.clone(),
                        subtitle: Some("样例目标路径".to_string()),
                        badge: Some(format_bytes(sample.file_size)),
                        action_id: None,
                    })
                    .collect();
                preview_children.push(UiNode::List {
                    items,
                    empty_text: "当前范围没有可归档照片".to_string(),
                });
            }
        },
    }
    children.push(UiNode::Section {
        title: "路径预览".to_string(),
        collapsible: false,
        children: preview_children,
    });

    if draft.running {
        let label = draft.progress.as_ref().map(|(done, total, file)| {
            if file.trim().is_empty() {
                format!("{done}/{total}")
            } else {
                format!("{done}/{total} {file}")
            }
        });
        let value = draft.progress.as_ref().and_then(|(done, total, _)| {
            (*total > 0).then_some((*done as f32 / *total as f32).clamp(0.0, 1.0))
        });
        children.push(UiNode::Progress { value, label });
    }
    if let Some(report) = &draft.report {
        let failed = report.failed_files > 0 || report.xmp_failed > 0;
        children.push(UiNode::Text {
            value: format_report(report),
            style: TextStyle::Body,
            tone: if failed { Tone::Warning } else { Tone::Success },
        });
        if !report.errors.is_empty() {
            let items: Vec<ListItem> = report
                .errors
                .iter()
                .take(30)
                .enumerate()
                .map(|(i, (source, message))| ListItem {
                    id: format!("archive.error:{i}"),
                    title: message.clone(),
                    subtitle: Some(source.clone()),
                    badge: None,
                    action_id: None,
                })
                .collect();
            children.push(UiNode::List {
                items,
                empty_text: String::new(),
            });
        }
    }
    if let Some(status) = &draft.status {
        children.push(UiNode::Text {
            value: status.clone(),
            style: TextStyle::Caption,
            tone: Tone::Secondary,
        });
    }

    Ok(UiResponse {
        tree: Some(UiNode::VStack {
            gap: Spacing::Md,
            children,
        }),
        effects: Vec::new(),
    })
}

fn handle_archive_event<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    ensure_archive_init(host, state, ctx);
    let mut effects: Vec<HostEffect> = Vec::new();
    match event {
        UiEvent::Click { id } if id == "archive.close" => {
            return Ok(UiResponse {
                tree: None,
                effects: vec![HostEffect::CloseDialog],
            });
        }
        UiEvent::Click { id } if id == "archive.start" => {
            let draft = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .archive
                .clone();
            if draft.running {
                effects.push(notify_effect("归档任务正在进行中", false));
            } else if let Err(err) = template::validate_archive_templates(
                &draft.folder_template,
                &draft.filename_template,
            ) {
                effects.push(notify_effect(&err, true));
            } else if let Err(err) = validate_dest_root(Path::new(draft.dest_dir.trim())) {
                // 先校验 dest_root 合法性（非空、绝对路径、不在插件目录内），再保存设置或启动后台任务！
                effects.push(notify_effect(&err, true));
            } else {
                match ensure_dir_cache(host, state, ctx) {
                    Ok(cache) => {
                        let matched = filter_cached_items(&cache, ctx, draft.scope_selected);
                        if matched.is_empty() {
                            effects.push(notify_effect("当前范围没有可归档照片", true));
                        } else {
                            let dest_trimmed = draft.dest_dir.trim().to_string();
                            let _ = host.call(
                                "host.settings.set",
                                json!({ "key": SETTING_DEST_DIR, "value": dest_trimmed }),
                            );
                            {
                                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                                guard.archive.running = true;
                                guard.archive.report = None;
                                guard.archive.status = None;
                                guard.archive.progress = Some((0, matched.len(), String::new()));
                            }
                            // 在优雅取消协议接入前设为 cancellable: false，避免宿主中途强杀进程残留 .tmp 文件
                            effects.push(HostEffect::StartBackgroundJob {
                                job_id: JOB_ARCHIVE.to_string(),
                                label: "模板归档导出".to_string(),
                                progress: None,
                                cancellable: false,
                            });
                        }
                    }
                    Err(err) => effects.push(notify_effect(&err, true)),
                }
            }
        }
        UiEvent::SelectChanged { id, value } if id == "archive.preset" => {
            if let Some(preset) = ArchiveTemplatePreset::from_key(&value) {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.archive.folder_template = preset.folder_template().to_string();
                guard.archive.filename_template = preset.filename_template().to_string();
            }
        }
        UiEvent::ToggleChanged { id, checked } => {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            match id.as_str() {
                "archive.include_siblings" => guard.archive.include_siblings = checked,
                "archive.generate_xmp" => guard.archive.generate_xmp = checked,
                "archive.xmp_adjustments" => guard.archive.xmp_include_adjustments = checked,
                "archive.scope_selected" => guard.archive.scope_selected = checked,
                _ => {}
            }
        }
        UiEvent::TextChanged { id, value } | UiEvent::TextSubmitted { id, value } => {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            match id.as_str() {
                "archive.dest_dir" => guard.archive.dest_dir = value,
                "archive.folder_template" => guard.archive.folder_template = value,
                "archive.filename_template" => guard.archive.filename_template = value,
                _ => {}
            }
        }
        UiEvent::ContextChanged => {
            let active = ctx_active_folder(ctx);
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .dir_cache
                .as_ref()
                .is_some_and(|c| !active.is_empty() && c.folder != active)
            {
                guard.dir_cache = None;
            }
        }
        _ => {}
    }
    let mut resp = render_archive_dialog(host, state, ctx)?;
    resp.effects = effects;
    Ok(resp)
}

fn render_slot<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    slot: &str,
    ctx: &Value,
) -> Result<UiResponse, String> {
    match slot {
        ACTION_ARCHIVE => Ok(UiResponse {
            tree: None,
            effects: vec![HostEffect::OpenDialog {
                dialog_id: DIALOG_ARCHIVE.to_string(),
            }],
        }),
        DIALOG_ARCHIVE => render_archive_dialog(host, state, ctx),
        other => Ok(UiResponse {
            tree: Some(UiNode::Text {
                value: format!("未知界面槽位：{other}"),
                style: TextStyle::Caption,
                tone: Tone::Muted,
            }),
            effects: Vec::new(),
        }),
    }
}

fn handle_event<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    match slot {
        ACTION_ARCHIVE => Ok(UiResponse {
            tree: None,
            effects: vec![HostEffect::OpenDialog {
                dialog_id: DIALOG_ARCHIVE.to_string(),
            }],
        }),
        DIALOG_ARCHIVE => handle_archive_event(host, state, event, ctx),
        other => render_slot(host, state, other, ctx),
    }
}

fn run_archive_export_job<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    ctx: &Value,
) -> Vec<HostEffect> {
    let (options, scope_selected) = {
        let guard = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            archive_options_from_draft(&guard.archive),
            guard.archive.scope_selected,
        )
    };
    if let Err(err) =
        template::validate_archive_templates(&options.folder_template, &options.filename_template)
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.archive.running = false;
        guard.archive.status = Some(err.clone());
        return vec![notify_effect(&err, true)];
    }
    if let Err(err) = validate_dest_root(&options.dest_root) {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        guard.archive.running = false;
        guard.archive.status = Some(err.clone());
        return vec![notify_effect(&err, true)];
    }
    let state_progress = Arc::clone(state);
    let result =
        execute_archive_with_host(host, ctx, &options, scope_selected, JOB_ARCHIVE, move |p| {
            let mut guard = state_progress.lock().unwrap_or_else(|e| e.into_inner());
            guard.archive.progress = Some((p.done_files, p.total_files, p.current_file));
        });
    match result {
        Ok((plan, report)) => {
            let summary = format_report(&report);
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.archive.running = false;
                guard.archive.progress = Some((plan.total_files, plan.total_files, String::new()));
                guard.archive.report = Some(report.clone());
                guard.archive.status = Some(summary.clone());
            }
            let _ = host.call(
                "host.log.write",
                json!({ "level": "info", "message": summary }),
            );
            let failed = report.failed_files > 0 || report.xmp_failed > 0;
            vec![notify_effect(&summary, failed)]
        }
        Err(err) => {
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.archive.running = false;
                guard.archive.status = Some(err.clone());
            }
            vec![notify_effect(&err, true)]
        }
    }
}

fn handle_background<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    params: &Value,
) -> Result<Value, String> {
    let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    let effects = match job_id {
        JOB_ARCHIVE => run_archive_export_job(host, state, &ctx),
        _ => Vec::new(),
    };
    serde_json::to_value(effects).map_err(|e| e.to_string())
}

fn params_str(params: &Value, key: &str) -> Option<String> {
    params.get(key).and_then(Value::as_str).map(str::to_string)
}

fn handle_archive_export_rpc<H: HostRpc>(host: &H, params: &Value) -> Result<Value, String> {
    let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
    let options = ArchiveExportOptions {
        dest_root: PathBuf::from(
            params_str(params, "dest_root")
                .or_else(|| params_str(params, "dest_dir"))
                .unwrap_or_default(),
        ),
        folder_template: params_str(params, "folder_template")
            .unwrap_or_else(|| "{year}/{month}/{species}".to_string()),
        filename_template: params_str(params, "filename_template")
            .unwrap_or_else(|| "{name}".to_string()),
        include_siblings: params
            .get("include_siblings")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        generate_xmp: params
            .get("generate_xmp")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        xmp_include_adjustments: params
            .get("xmp_include_adjustments")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        start_seq: params
            .get("start_seq")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as u32,
    };
    template::validate_archive_templates(&options.folder_template, &options.filename_template)?;
    validate_dest_root(&options.dest_root)?;
    let scope_selected = params
        .get("scope_selected")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (_plan, report) = execute_archive_with_host(
        host,
        &ctx,
        &options,
        scope_selected,
        "archive.export",
        |_| {},
    )?;
    Ok(json!({
        "copied_files": report.copied_files,
        "skipped_same_path": report.skipped_same_path,
        "failed_files": report.failed_files,
        "xmp_written": report.xmp_written,
        "xmp_skipped": report.xmp_skipped,
        "xmp_failed": report.xmp_failed,
        "cancelled": report.cancelled,
        "errors": report
            .errors
            .iter()
            .map(|(source, message)| json!({ "source": source, "message": message }))
            .collect::<Vec<_>>()
    }))
}

fn handle_ingest_list_sources_rpc(params: &Value) -> Result<Value, String> {
    let folder = params
        .get("active_folder")
        .or_else(|| params.get("activeFolder"))
        .and_then(Value::as_str);
    let sources = ingest::gather_sources(folder);
    Ok(json!({
        "sources": sources
            .iter()
            .map(|s| json!({
                "path": s.path,
                "label": s.label,
                "kind": s.kind,
                "detail": s.detail,
            }))
            .collect::<Vec<_>>()
    }))
}

fn handle_request<H: HostRpc>(
    host: &H,
    state: &Arc<Mutex<PluginState>>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "name": PLUGIN_NAME,
            "methods": PLUGIN_METHODS,
        })),
        "ui.render" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = render_slot(host, state, slot, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "ui.event" => {
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let event = params
                .get("event")
                .cloned()
                .and_then(|v| serde_json::from_value::<UiEvent>(v).ok())
                .unwrap_or(UiEvent::Mount);
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let resp = handle_event(host, state, slot, event, &ctx)?;
            serde_json::to_value(resp).map_err(|e| e.to_string())
        }
        "background.run" => handle_background(host, state, params),
        "archive.export" => handle_archive_export_rpc(host, params),
        "ingest.list_sources" => handle_ingest_list_sources_rpc(params),
        other => Err(format!("未知方法: {other}")),
    }
}

/// 启动全双工并发 Socket JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let state = Arc::new(Mutex::new(PluginState::default()));
    if let Err(err) = RpcConnection::serve_from_env(move |host, method, params| {
        handle_request(&host, &state, &method, &params)
    }) {
        eprintln!("photo-plugin-archive 服务循环退出失败: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct FakeHostInner {
        calls: Vec<(String, Value)>,
        settings: HashMap<String, Value>,
        folder: Option<String>,
        photos: Vec<Value>,
        observations: Vec<Value>,
        metadata: HashMap<String, Value>,
        open_ingest_result: Result<Value, String>,
        metadata_entered_tx: Option<std::sync::mpsc::Sender<()>>,
        metadata_release_rx: Option<std::sync::mpsc::Receiver<()>>,
    }

    #[derive(Clone)]
    struct FakeHost(Arc<Mutex<FakeHostInner>>);

    impl FakeHost {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(FakeHostInner {
                calls: Vec::new(),
                settings: HashMap::new(),
                folder: None,
                photos: Vec::new(),
                observations: Vec::new(),
                metadata: HashMap::new(),
                open_ingest_result: Ok(json!({ "opened": true })),
                metadata_entered_tx: None,
                metadata_release_rx: None,
            })))
        }

        fn calls(&self) -> Vec<(String, Value)> {
            self.0.lock().unwrap().calls.clone()
        }

        fn clear_calls(&self) {
            self.0.lock().unwrap().calls.clear();
        }
    }

    impl HostRpc for FakeHost {
        fn call(&self, method: &str, params: Value) -> Result<Value, String> {
            let (entered_tx, release_rx) = {
                let mut inner = self.0.lock().unwrap();
                inner.calls.push((method.to_string(), params.clone()));
                if method == "host.library.metadata" {
                    (
                        inner.metadata_entered_tx.take(),
                        inner.metadata_release_rx.take(),
                    )
                } else {
                    (None, None)
                }
            };
            if let Some(tx) = entered_tx {
                let _ = tx.send(());
            }
            if let Some(rx) = release_rx {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
            }
            let mut inner = self.0.lock().unwrap();
            match method {
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(json!({ "value": inner.settings.get(key).cloned().unwrap_or(Value::Null) }))
                }
                "host.settings.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    inner.settings.insert(key, value);
                    Ok(Value::Null)
                }
                "host.library.list" => Ok(json!({
                    "folder": inner.folder,
                    "photos": inner.photos,
                })),
                "host.library.observations" => Ok(json!({
                    "observations": inner.observations,
                })),
                "host.library.metadata" => {
                    let rel = params.get("rel_path").and_then(Value::as_str).unwrap_or("");
                    inner
                        .metadata
                        .get(rel)
                        .cloned()
                        .ok_or_else(|| format!("未找到元数据：{rel}"))
                }
                "host.ingest.open" => inner.open_ingest_result.clone(),
                "host.task.progress" => Ok(Value::Null),
                "host.log.write" => Ok(Value::Null),
                _ => Ok(Value::Null),
            }
        }
    }

    fn photo_entry(rel: &str, base: &str, species: &str) -> Value {
        json!({
            "rel_path": rel,
            "base_name": base,
            "is_image": true,
            "date_taken": "2026:05:12 07:30:00",
            "file_size": 3,
            "rating": 0,
            "taxon_name": species,
            "is_bird": true,
            "subjects": [{ "display_name": species, "latin_name": "Alcedo atthis" }]
        })
    }

    #[test]
    fn test_initialize_and_actions_open_dialogs() {
        let host = FakeHost::new();
        let state = Arc::new(Mutex::new(PluginState::default()));
        let init = handle_request(&host, &state, "initialize", &json!({})).unwrap();
        assert_eq!(init.get("protocolVersion").and_then(Value::as_u64), Some(2));
        let resp = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": ACTION_ARCHIVE,
                "event": { "type": "click", "id": ACTION_ARCHIVE }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: DIALOG_ARCHIVE.to_string()
            }]
        );
        // 冗余导入弹窗入口已下线，避免与宿主原生导入工作区冲突
        for legacy_slot in ["ingest.open_dialog", "ingest.dialog"] {
            let unexposed = handle_request(
                &host,
                &state,
                "ui.event",
                &json!({
                    "slotId": legacy_slot,
                    "event": { "type": "click", "id": legacy_slot }
                }),
            )
            .unwrap();
            let parsed_legacy: UiResponse = serde_json::from_value(unexposed).unwrap();
            assert!(
                parsed_legacy.effects.is_empty(),
                "{legacy_slot} must not emit OpenDialog effects"
            );
        }
    }

    #[test]
    fn test_ui_render_and_text_changed_never_issue_n_plus_1_metadata_rpcs() {
        let tmp = TempDir::new().unwrap();
        let folder = tmp.path().to_string_lossy().to_string();
        let host = FakeHost::new();
        {
            let mut inner = host.0.lock().unwrap();
            inner.folder = Some(folder.clone());
            for i in 0..50 {
                inner.photos.push(photo_entry(
                    &format!("DSC_{i:04}.JPG"),
                    &format!("DSC_{i:04}"),
                    "普通翠鸟",
                ));
            }
        }
        let state = Arc::new(Mutex::new(PluginState::default()));
        let ctx = json!({
            "activeFolder": folder,
            "settings": { "dest_dir": tmp.path().join("out").to_string_lossy() }
        });

        // 首次渲染：仅允许 1 次 host.library.list，绝不允许调用 host.library.metadata
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_ARCHIVE, "ctx": ctx }),
        )
        .unwrap();
        let initial_calls = host.calls();
        assert_eq!(
            initial_calls
                .iter()
                .filter(|(m, _)| m == "host.library.list")
                .count(),
            1
        );
        assert!(
            initial_calls
                .iter()
                .all(|(m, _)| m != "host.library.metadata" && m != "host.library.observations"),
            "ui.render must never call N+1 host.library.metadata: {initial_calls:?}"
        );

        // 后续 TextChanged / TextSubmitted / ToggleChanged：必须 0 次 RPC！
        host.clear_calls();
        for event in [
            json!({ "type": "text_changed", "id": "archive.folder_template", "value": "{year}/{species}" }),
            json!({ "type": "text_submitted", "id": "archive.filename_template", "value": "{date}_{name}" }),
            json!({ "type": "toggle_changed", "id": "archive.generate_xmp", "checked": true }),
            json!({ "type": "text_changed", "id": "archive.dest_dir", "value": "/nonexistent/target" }),
        ] {
            let _ = handle_request(
                &host,
                &state,
                "ui.event",
                &json!({ "slotId": DIALOG_ARCHIVE, "ctx": ctx, "event": event }),
            )
            .unwrap();
        }
        assert!(
            host.calls().is_empty(),
            "keystrokes and template edits must issue ZERO RPCs: {:?}",
            host.calls()
        );
        assert_eq!(
            state.lock().unwrap().archive.filename_template,
            "{date}_{name}"
        );
    }

    #[test]
    fn test_empty_selection_with_scope_selected_returns_empty_plan() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("photos");
        let dst_dir = tmp.path().join("out");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("A.JPG"), b"aaa").unwrap();
        std::fs::write(src_dir.join("B.JPG"), b"bbb").unwrap();
        let folder = src_dir.to_string_lossy().to_string();

        let host = FakeHost::new();
        {
            let mut inner = host.0.lock().unwrap();
            inner.folder = Some(folder.clone());
            inner.photos = vec![
                photo_entry("A.JPG", "A", "白鹭"),
                photo_entry("B.JPG", "B", "苍鹭"),
            ];
        }
        let opts = ArchiveExportOptions {
            dest_root: dst_dir.clone(),
            folder_template: "{species}".into(),
            filename_template: "{name}".into(),
            include_siblings: false,
            generate_xmp: false,
            xmp_include_adjustments: false,
            start_seq: 1,
        };

        // scope_selected=true 且 selectedPaths=[]：必须返回空计划，绝不能归档整个目录！
        let empty_ctx = json!({ "activeFolder": folder, "selectedPaths": [] });
        let plan = build_plan_from_host(&host, &empty_ctx, &opts, true).unwrap();
        assert!(
            plan.groups.is_empty(),
            "empty selection under scope_selected must yield empty plan"
        );

        // 带 ./ 与 activeFolder 前缀的 selectedPaths 应精准匹配单张照片
        let prefixed_ctx = json!({
            "activeFolder": folder,
            "selectedPaths": [format!("{folder}/./A.JPG")]
        });
        let matched = build_plan_from_host(&host, &prefixed_ctx, &opts, true).unwrap();
        assert_eq!(matched.groups.len(), 1);
        assert_eq!(matched.groups[0].source_item.base_name, "A");
    }

    #[test]
    fn test_archive_start_validates_dest_root_before_saving_setting() {
        let tmp = TempDir::new().unwrap();
        let folder = tmp.path().to_string_lossy().to_string();
        let host = FakeHost::new();
        {
            let mut inner = host.0.lock().unwrap();
            inner.folder = Some(folder.clone());
            inner.photos = vec![photo_entry("A.JPG", "A", "普通翠鸟")];
        }
        let state = Arc::new(Mutex::new(PluginState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.archive.loaded = true;
            guard.archive.dest_dir = "relative/invalid/dest".to_string();
        }
        let ctx = json!({ "activeFolder": folder });
        let resp = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_ARCHIVE,
                "ctx": ctx,
                "event": { "type": "click", "id": "archive.start" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(resp).unwrap();
        assert!(
            parsed
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::Notify { is_error: true, .. }))
        );
        assert!(
            !parsed
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::StartBackgroundJob { .. }))
        );
        assert!(
            host.calls().iter().all(|(m, _)| m != "host.settings.set"),
            "invalid dest_root must not be persisted via host.settings.set"
        );
    }

    #[test]
    fn test_archive_dialog_render_start_and_background_export_with_province_and_non_bird() {
        let tmp = TempDir::new().unwrap();
        let source_dir = tmp.path().join("photos");
        let dest_dir = tmp.path().join("out");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(source_dir.join("DSC_0001.JPG"), b"jpg").unwrap();
        std::fs::write(source_dir.join("DSC_0001.NEF"), b"raw").unwrap();
        std::fs::write(source_dir.join("PANDA_02.JPG"), b"panda").unwrap();
        let folder = source_dir.to_string_lossy().to_string();
        let host = FakeHost::new();
        {
            let mut inner = host.0.lock().unwrap();
            inner.folder = Some(folder.clone());
            inner.photos = vec![
                photo_entry("DSC_0001.JPG", "DSC_0001", "普通翠鸟"),
                json!({
                    "rel_path": "PANDA_02.JPG",
                    "base_name": "PANDA_02",
                    "is_image": true,
                    "date_taken": "2026:05:12 08:00:00",
                    "file_size": 5,
                    "rating": 4,
                    "taxon_name": "大熊猫",
                    "is_bird": false,
                    "subjects": [{ "display_name": "大熊猫", "latin_name": "Ailuropoda melanoleuca" }]
                }),
            ];
            inner.metadata.insert(
                "DSC_0001.JPG".to_string(),
                json!({
                    "rel_path": "DSC_0001.JPG",
                    "taxon_name": "普通翠鸟",
                    "species_latin": "Alcedo atthis",
                    "province": "江苏省",
                    "rating": 5,
                    "flag": "pick",
                    "color_label": "green",
                    "is_bird": true,
                    "date_taken": "2026:05:12 07:30:00",
                    "camera_model": "NIKON Z8",
                    "adjustments": { "exposure": 0.35 }
                }),
            );
            inner.metadata.insert(
                "PANDA_02.JPG".to_string(),
                json!({
                    "rel_path": "PANDA_02.JPG",
                    "taxon_name": "大熊猫",
                    "species_latin": "Ailuropoda melanoleuca",
                    "province": "四川省",
                    "rating": 4,
                    "is_bird": false,
                    "subjects": [{
                        "display_name": "大熊猫",
                        "latin_name": "Ailuropoda melanoleuca",
                        "ranks": ["Animalia", "Chordata", "Mammalia", "Carnivora", "Ursidae", "Ailuropoda", "Ailuropoda melanoleuca"],
                        "taxon_id": null
                    }],
                    "date_taken": "2026:05:12 08:00:00"
                }),
            );
        }
        let state = Arc::new(Mutex::new(PluginState::default()));
        let ctx = json!({ "activeFolder": folder });
        let render = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_ARCHIVE, "ctx": ctx }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(render).unwrap();
        assert!(parsed.tree.is_some());
        let _ = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_ARCHIVE,
                "ctx": ctx,
                "event": { "type": "text_changed", "id": "archive.folder_template", "value": "{province}/{species}" }
            }),
        )
        .unwrap();
        let _ = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_ARCHIVE,
                "ctx": ctx,
                "event": { "type": "toggle_changed", "id": "archive.generate_xmp", "checked": true }
            }),
        )
        .unwrap();
        let _ = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_ARCHIVE,
                "ctx": ctx,
                "event": { "type": "text_submitted", "id": "archive.dest_dir", "value": dest_dir.to_string_lossy() }
            }),
        )
        .unwrap();
        let started = handle_request(
            &host,
            &state,
            "ui.event",
            &json!({
                "slotId": DIALOG_ARCHIVE,
                "ctx": ctx,
                "event": { "type": "click", "id": "archive.start" }
            }),
        )
        .unwrap();
        let parsed: UiResponse = serde_json::from_value(started).unwrap();
        assert!(matches!(
            parsed.effects.first(),
            Some(HostEffect::StartBackgroundJob { job_id, cancellable: false, .. }) if job_id == JOB_ARCHIVE
        ));
        let bg = handle_request(
            &host,
            &state,
            "background.run",
            &json!({ "jobId": JOB_ARCHIVE, "ctx": ctx }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(bg).unwrap();
        assert!(matches!(
            effects.first(),
            Some(HostEffect::Notify {
                is_error: false,
                ..
            })
        ));
        let bird_dir = dest_dir.join("江苏省").join("普通翠鸟");
        assert_eq!(
            std::fs::read(bird_dir.join("DSC_0001.JPG")).unwrap(),
            b"jpg"
        );
        assert_eq!(
            std::fs::read(bird_dir.join("DSC_0001.NEF")).unwrap(),
            b"raw"
        );
        let xmp_bird = std::fs::read_to_string(bird_dir.join("DSC_0001.xmp")).unwrap();
        assert!(xmp_bird.contains("xmp:Rating=\"5\""));
        assert!(xmp_bird.contains("Bird|普通翠鸟|Alcedo atthis"));
        assert!(xmp_bird.contains("crs:Exposure2012=\"+0.35\""));

        let panda_dir = dest_dir.join("四川省").join("大熊猫");
        assert_eq!(
            std::fs::read(panda_dir.join("PANDA_02.JPG")).unwrap(),
            b"panda"
        );
        let xmp_panda = std::fs::read_to_string(panda_dir.join("PANDA_02.xmp")).unwrap();
        assert!(xmp_panda.contains("Mammal|大熊猫|Ailuropoda melanoleuca"));
        assert!(!xmp_panda.contains("Bird|"));
        assert!(!source_dir.join("DSC_0001.xmp").exists());
    }

    #[test]
    fn test_ingest_dialog_retired_from_plugin_ui() {
        let host = FakeHost::new();
        let state = Arc::new(Mutex::new(PluginState::default()));
        for slot in ["ingest.open_dialog", "ingest.dialog"] {
            let render = handle_request(
                &host,
                &state,
                "ui.render",
                &json!({ "slotId": slot, "ctx": {} }),
            )
            .unwrap();
            let parsed: UiResponse = serde_json::from_value(render).unwrap();
            assert!(parsed.effects.is_empty());
            let tree_str = serde_json::to_string(&parsed.tree).unwrap();
            assert!(tree_str.contains("未知界面槽位"));
        }
    }

    #[test]
    fn test_ingest_list_sources_rpc_and_archive_export_rpc() {
        let tmp = TempDir::new().unwrap();
        let source_dir = tmp.path().join("photos");
        let dest_dir = tmp.path().join("out");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(source_dir.join("A.JPG"), b"abc").unwrap();
        let folder = source_dir.to_string_lossy().to_string();
        let host = FakeHost::new();
        {
            let mut inner = host.0.lock().unwrap();
            inner.folder = Some(folder.clone());
            inner.photos = vec![photo_entry("A.JPG", "A", "白鹭")];
        }
        let state = Arc::new(Mutex::new(PluginState::default()));
        let sources = handle_request(
            &host,
            &state,
            "ingest.list_sources",
            &json!({ "activeFolder": folder }),
        )
        .unwrap();
        let entries = sources.get("sources").and_then(Value::as_array).unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e.get("path").and_then(Value::as_str) == Some(folder.as_str()))
        );
        let report = handle_request(
            &host,
            &state,
            "archive.export",
            &json!({
                "ctx": { "activeFolder": folder },
                "dest_root": dest_dir.to_string_lossy(),
                "folder_template": "{species}",
                "filename_template": "{name}",
                "include_siblings": false
            }),
        )
        .unwrap();
        assert_eq!(report.get("copied_files").and_then(Value::as_u64), Some(1));
        assert_eq!(
            std::fs::read(dest_dir.join("白鹭").join("A.JPG")).unwrap(),
            b"abc"
        );
    }

    #[test]
    fn test_fetch_metadata_continues_after_single_failure_and_degrades_unsupported() {
        let host = FakeHost::new();
        host.0
            .lock()
            .unwrap()
            .metadata
            .insert("B.JPG".to_string(), json!({ "rating": 5 }));
        let mut state = (false, false);
        assert!(fetch_metadata(&host, "A.JPG", &mut state).is_none());
        assert!(!state.1, "单张失败不应禁用整批元数据");
        let got = fetch_metadata(&host, "B.JPG", &mut state).unwrap();
        assert_eq!(got.get("rating").and_then(Value::as_u64), Some(5));

        #[derive(Clone, Default)]
        struct UnsupportedHost(Arc<Mutex<usize>>);
        impl HostRpc for UnsupportedHost {
            fn call(&self, _method: &str, _params: Value) -> Result<Value, String> {
                *self.0.lock().unwrap() += 1;
                Err("未知方法: host.library.metadata".to_string())
            }
        }
        let unsupported = UnsupportedHost::default();
        let mut state = (false, false);
        assert!(fetch_metadata(&unsupported, "A.JPG", &mut state).is_none());
        assert!(state.1);
        assert!(fetch_metadata(&unsupported, "B.JPG", &mut state).is_none());
        assert_eq!(
            *unsupported.0.lock().unwrap(),
            1,
            "不支持方法后不应继续请求"
        );
    }

    #[test]
    fn test_validate_dest_root_rejects_relative_and_plugin_dir() {
        assert!(validate_dest_root(Path::new("relative/out")).is_err());
        let exe_dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        assert!(validate_dest_root(&exe_dir).is_err());
        assert!(validate_dest_root(&exe_dir.join("nested")).is_err());
        let tmp = TempDir::new().unwrap();
        assert!(validate_dest_root(tmp.path()).is_ok());
    }

    #[test]
    fn test_bundled_manifest_no_deprecated_ui_action_and_declares_dest_dir() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pitta.bundled.archive-ingest/plugin.toml");
        let manifest = photo_plugin::PluginManifest::from_toml_file(&manifest_path)
            .expect("archive-ingest plugin.toml must parse cleanly");
        assert!(
            manifest
                .extensions
                .iter()
                .all(|ext| ext.point.as_str() != "ui.action"),
            "deprecated ui.action extension must be removed"
        );
        assert!(
            manifest
                .actions
                .iter()
                .all(|act| act.id != "ingest.open_dialog"),
            "redundant ingest.open_dialog action must be removed from plugin.toml"
        );
        assert!(
            manifest.actions.iter().any(|act| act.id == ACTION_ARCHIVE),
            "archive.export action must remain in plugin.toml"
        );
        let keys: Vec<&str> = manifest
            .settings_schema
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert!(keys.contains(&"skip_duplicates"));
        assert!(keys.contains(&SETTING_DEST_DIR));
    }

    #[test]
    fn test_ui_render_does_not_block_behind_running_background_archive() {
        let tmp = TempDir::new().unwrap();
        let src_dir = tmp.path().join("photos");
        let dst_dir = tmp.path().join("out");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("DSC_0001.JPG"), b"jpg").unwrap();
        let folder = src_dir.to_string_lossy().to_string();

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let host = FakeHost::new();
        {
            let mut inner = host.0.lock().unwrap();
            inner.folder = Some(folder.clone());
            inner.photos = vec![photo_entry("DSC_0001.JPG", "DSC_0001", "普通翠鸟")];
            inner.metadata_entered_tx = Some(entered_tx);
            inner.metadata_release_rx = Some(release_rx);
        }
        let state = Arc::new(Mutex::new(PluginState::default()));
        let ctx = json!({
            "activeFolder": folder,
            "settings": { "dest_dir": dst_dir.to_string_lossy() }
        });

        // 先打开弹窗预热目录缓存
        let _ = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_ARCHIVE, "ctx": ctx }),
        )
        .unwrap();
        state.lock().unwrap().archive.running = true;

        // 在后台线程启动慢归档任务（阻塞在 host.library.metadata）
        let host_bg = host.clone();
        let state_bg = Arc::clone(&state);
        let ctx_bg = ctx.clone();
        let bg_handle = std::thread::spawn(move || {
            handle_request(
                &host_bg,
                &state_bg,
                "background.run",
                &json!({ "jobId": JOB_ARCHIVE, "ctx": ctx_bg }),
            )
            .unwrap()
        });

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("background.run must reach host.library.metadata");

        // 在后台归档阻塞期间并发调用 ui.render，必须立即返回（不持锁阻塞）
        let t0 = std::time::Instant::now();
        let render = handle_request(
            &host,
            &state,
            "ui.render",
            &json!({ "slotId": DIALOG_ARCHIVE, "ctx": ctx }),
        )
        .unwrap();
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(500),
            "ui.render must never block behind background.run"
        );
        let tree = serde_json::to_string(&render["tree"]).unwrap();
        assert!(tree.contains("归档中"));

        let _ = release_tx.send(());
        let bg_res = bg_handle.join().unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(bg_res).unwrap();
        assert!(matches!(
            effects.first(),
            Some(HostEffect::Notify {
                is_error: false,
                ..
            })
        ));
    }
}
