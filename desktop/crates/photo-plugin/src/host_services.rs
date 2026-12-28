//! 宿主能力服务分发：处理插件通过 Socket 发来的 `host.*` 请求。
//!
//! 一期提供 `inference`、`log`、`task`、`settings` 四类服务；`asset` 保留待接入。
//! 进程插件不是安全沙箱，权限声明仅约束宿主服务暴露面，不能阻止插件直接访问系统。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use serde_json::{Value, json};

use crate::broker;

/// 自定义宿主服务处理器（测试或宿主扩展使用）。
pub trait HostServiceHandler: Send + Sync + 'static {
    fn handle(
        &self,
        plugin_id: &str,
        plugin_dir: &Path,
        method: &str,
        params: Value,
    ) -> Result<Value, String>;
}

static CUSTOM_HANDLER: RwLock<Option<Arc<dyn HostServiceHandler>>> = RwLock::new(None);

/// 宿主图库后端：由宿主 UI 注册，供进程插件通过 `host.library.*` / `host.asset.thumbnail` 读取当前目录与缩略图。
pub trait HostLibraryBackend: Send + Sync + 'static {
    /// 返回当前目录照片清单：`{ "folder": String|null, "photos": [{ "rel_path", "base_name", "is_image" }] }`。
    fn list(&self) -> Result<Value, String>;
    /// 返回指定照片的 PNG 缩略图：`{ "image_png_b64": String, "width": u32, "height": u32 }`。
    fn thumbnail(&self, rel_path: &str, max_side: u32) -> Result<Value, String>;
    /// 返回当前目录已识别观鸟记录：`{ "observations": [{ folder, rel_path, subject_index, sci_name, zh_name, observed_at, lat, lng, location_name, notes }] }`。
    fn observations(&self) -> Result<Value, String>;
    /// 按中文名或拉丁学名查询保护名录。
    fn protection(&self, params: &Value) -> Result<Value, String>;
    /// 对当前目录中的音频文件运行一次宿主声纹识别（经 RecognizeAudioClassifier 插件），返回预测与落库结论。
    fn recognize_audio(&self, params: &Value) -> Result<Value, String>;
    /// 按相对路径返回单张照片的完整元数据（EXIF/物种/评分/关键词/调整参数/裁切）。
    fn metadata(&self, params: &Value) -> Result<Value, String>;
    /// 历史观鸟记录导入：干跑去重预览或写回全局索引库。
    fn import_records(&self, params: &Value) -> Result<Value, String>;
    /// 全局观鸟统计（照片+导入记录）：点位、物种、省份与个人新种。
    fn global_stats(&self, params: &Value) -> Result<Value, String>;
    /// 打开导入工作区：`params { source, mode, recursive, skip_duplicates }`，返回 `{ "opened": bool }`。
    fn ingest_open(&self, params: &Value) -> Result<Value, String>;
    /// 返回指定照片按长边缩放的 PNG 渲染结果：`{ "image_png_b64", "width", "height" }`。
    fn render_asset(&self, rel_path: &str, max_side: u32) -> Result<Value, String>;
    /// 返回当前识别配置、区域目录、识别器驻留内存、可用扩展提供者及当前照片多主体识别详情。
    fn recognition_state(&self) -> Result<Value, String> {
        Err("未接入识别宿主服务".to_string())
    }
    /// 更新宿主识别配置项（国家/省份、检测源、模式、切片、阈值、空闲释放与覆盖开关）。
    fn recognition_set_config(&self, _params: &Value) -> Result<Value, String> {
        Err("未接入识别宿主服务".to_string())
    }
    /// 返回指定照片指定主体的裁切预览（Base64 PNG）。
    fn recognition_subject_crop(&self, _params: &Value) -> Result<Value, String> {
        Err("未接入识别宿主服务".to_string())
    }
    /// 执行主体校核/物种修正变更（确认、Top-5 改判、手定物种、删除、切主体/切图/同种聚合）。
    fn recognition_mutate_subject(&self, _params: &Value) -> Result<Value, String> {
        Err("未接入识别宿主服务".to_string())
    }
    /// 纯内存一次性快速识图（不写入 `.pt/`、`folder_db` 或 `global.db`）。
    fn recognition_quick_identify(&self, _params: &Value) -> Result<Value, String> {
        Err("未接入识别宿主服务".to_string())
    }
    /// 检索离线物种名录库（支持中文、拉丁学名与拼音首字母）。
    fn catalog_search(&self, _params: &Value) -> Result<Value, String> {
        Err("未接入名录检索服务".to_string())
    }
}

fn library_backend_slot() -> &'static RwLock<Option<Arc<dyn HostLibraryBackend>>> {
    static BACKEND: OnceLock<RwLock<Option<Arc<dyn HostLibraryBackend>>>> = OnceLock::new();
    BACKEND.get_or_init(|| RwLock::new(None))
}

/// 注册宿主图库后端（重复调用会替换旧后端）。
pub fn set_library_backend(backend: Arc<dyn HostLibraryBackend>) {
    *library_backend_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(backend);
}

fn library_backend() -> Option<Arc<dyn HostLibraryBackend>> {
    library_backend_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 宿主识别上下文：由宿主识别装配时写入，转发给推理服务用。
#[derive(Clone, Default)]
pub struct RecognitionHostContext {
    pub builtin_data_dir: Option<PathBuf>,
    pub catalog_db: Option<PathBuf>,
    pub plugin_settings: BTreeMap<String, toml::Table>,
}

fn recognition_context_slot() -> &'static RwLock<RecognitionHostContext> {
    static CONTEXT: OnceLock<RwLock<RecognitionHostContext>> = OnceLock::new();
    CONTEXT.get_or_init(|| RwLock::new(RecognitionHostContext::default()))
}

/// 设置宿主的识别上下文（内置资产目录、名录库、各插件设置）。
pub fn set_recognition_host_context(context: RecognitionHostContext) {
    *recognition_context_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = context;
}

/// 读取当前识别上下文。
pub fn recognition_host_context() -> RecognitionHostContext {
    recognition_context_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 在写锁保护下原子更新识别上下文（用于按字段更新路径或合并设置，避免覆盖 `host.settings.set` 运行时写入）。
pub fn update_recognition_host_context<R>(f: impl FnOnce(&mut RecognitionHostContext) -> R) -> R {
    let mut ctx = recognition_context_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    f(&mut ctx)
}

/// 只更新各插件设置，保留内置资产目录与名录库。
pub fn update_plugin_settings(plugin_settings: BTreeMap<String, toml::Table>) {
    recognition_context_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .plugin_settings = plugin_settings;
}

/// 仅更新内置资产目录与名录库路径，保留当前内存中的 `plugin_settings`（避免覆盖 `host.settings.set` 运行时更新）。
pub fn update_recognition_host_paths(
    builtin_data_dir: Option<PathBuf>,
    catalog_db: Option<PathBuf>,
) {
    let mut ctx = recognition_context_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    ctx.builtin_data_dir = builtin_data_dir;
    ctx.catalog_db = catalog_db;
}

/// 合并初始插件设置：仅在尚无运行时键时补入默认值，不覆盖 `host.settings.set` 已写入的运行时值。
pub fn merge_missing_plugin_settings(defaults: BTreeMap<String, toml::Table>) {
    let mut ctx = recognition_context_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    for (plugin_id, table) in defaults {
        let entry = ctx.plugin_settings.entry(plugin_id).or_default();
        for (k, v) in table {
            entry.entry(k).or_insert(v);
        }
    }
}

/// 插件通过 `host.settings.set` 写入设置时的变更通知回调（参数为 `plugin_id`）。
pub type SettingsChangedListener = Arc<dyn Fn(&str) + Send + Sync>;

/// 插件通过 `host.task.progress` 上报进度时的监听回调：
/// `(plugin_id, task_id, current, total, message)`。
pub type TaskProgressListener =
    Arc<dyn Fn(&str, &str, Option<f64>, Option<f64>, Option<&str>) + Send + Sync>;

/// 插件通过 `host.ui.update_actions` 主动推送动作动态文案/角标的监听回调。
pub type UiActionsUpdatedListener = Arc<dyn Fn(&str, Vec<crate::ActionPresentation>) + Send + Sync>;

/// 插件通过 `host.ui.invalidate_slot` 主动失效自身某个 UI 槽位缓存的监听回调。
pub type UiSlotInvalidatedListener = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

fn settings_changed_listener_slot() -> &'static RwLock<Option<SettingsChangedListener>> {
    static LISTENER: OnceLock<RwLock<Option<SettingsChangedListener>>> = OnceLock::new();
    LISTENER.get_or_init(|| RwLock::new(None))
}

fn dirty_settings_plugins_slot() -> &'static Mutex<BTreeSet<String>> {
    static DIRTY: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
    DIRTY.get_or_init(|| Mutex::new(BTreeSet::new()))
}

fn task_progress_listener_slot() -> &'static RwLock<Option<TaskProgressListener>> {
    static LISTENER: OnceLock<RwLock<Option<TaskProgressListener>>> = OnceLock::new();
    LISTENER.get_or_init(|| RwLock::new(None))
}

fn ui_actions_updated_listener_slot() -> &'static RwLock<Option<UiActionsUpdatedListener>> {
    static LISTENER: OnceLock<RwLock<Option<UiActionsUpdatedListener>>> = OnceLock::new();
    LISTENER.get_or_init(|| RwLock::new(None))
}

fn ui_slot_invalidated_listener_slot() -> &'static RwLock<Option<UiSlotInvalidatedListener>> {
    static LISTENER: OnceLock<RwLock<Option<UiSlotInvalidatedListener>>> = OnceLock::new();
    LISTENER.get_or_init(|| RwLock::new(None))
}

/// 注册 `host.ui.update_actions` 监听器。
pub fn set_ui_actions_updated_listener(listener: UiActionsUpdatedListener) {
    *ui_actions_updated_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(listener);
}

pub fn clear_ui_actions_updated_listener() {
    *ui_actions_updated_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// 注册 `host.ui.invalidate_slot` 监听器。
pub fn set_ui_slot_invalidated_listener(listener: UiSlotInvalidatedListener) {
    *ui_slot_invalidated_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(listener);
}

pub fn clear_ui_slot_invalidated_listener() {
    *ui_slot_invalidated_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// 注册 `host.settings.set` 变更监听器（由宿主 UI 接入，用于按需持久化到 `config.toml`）。
pub fn set_settings_changed_listener(listener: SettingsChangedListener) {
    *settings_changed_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(listener);
}

/// 清除 `host.settings.set` 变更监听器。
pub fn clear_settings_changed_listener() {
    *settings_changed_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// 取出并清空自上次同步以来经由 `host.settings.set` 变更过的插件 ID 列表。
pub fn take_dirty_settings_plugins() -> Vec<String> {
    let mut dirty = dirty_settings_plugins_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *dirty).into_iter().collect()
}

/// 是否存在尚未落盘的 `host.settings.set` 变更。
pub fn has_dirty_settings() -> bool {
    !dirty_settings_plugins_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

/// 注册 `host.task.progress` 进度监听器（宿主 UI 据此实时更新任务中心进度条）。
pub fn set_task_progress_listener(listener: TaskProgressListener) {
    *task_progress_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = Some(listener);
}

/// 清除 `host.task.progress` 进度监听器。
pub fn clear_task_progress_listener() {
    *task_progress_listener_slot()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// 安装自定义宿主服务处理器；设置后覆盖默认实现。
pub fn set_host_service_handler(handler: Arc<dyn HostServiceHandler>) {
    *CUSTOM_HANDLER.write().unwrap_or_else(|e| e.into_inner()) = Some(handler);
}

/// 清除自定义处理器，恢复默认宿主服务。
pub fn clear_host_service_handler() {
    *CUSTOM_HANDLER.write().unwrap_or_else(|e| e.into_inner()) = None;
}

fn storage_root(plugin_id: &str) -> Result<PathBuf, String> {
    let invalid = |c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if plugin_id.is_empty() || plugin_id.contains("..") || plugin_id.chars().any(invalid) {
        return Err(format!("非法插件 ID：{plugin_id}"));
    }
    let cfg = photo_config::config_dir().map_err(|e| format!("无法定位配置目录：{e}"))?;
    Ok(cfg.join("plugin-data").join(plugin_id))
}

fn storage_key_valid(key: &str) -> bool {
    !key.is_empty()
        && !key.contains("..")
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        && !key.starts_with('/')
}

/// 校验宿主服务参数中的相对路径：拒绝空值、绝对路径（含 Windows 盘符）与含 `..` 的穿越路径。
pub fn validate_rel_path(rel_path: &str) -> Result<(), String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() {
        return Err("rel_path 不能为空".to_string());
    }
    let bytes = trimmed.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || has_drive_prefix
        || Path::new(trimmed).is_absolute()
    {
        return Err(format!("非法 rel_path（不允许绝对路径）：{rel_path}"));
    }
    if trimmed.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(format!("非法 rel_path（不允许包含 ..）：{rel_path}"));
    }
    Ok(())
}

fn validate_rel_path_param(params: &Value) -> Result<(), String> {
    if let Some(rel_path) = params.get("rel_path").and_then(Value::as_str) {
        validate_rel_path(rel_path)?;
    }
    Ok(())
}

fn json_to_toml(value: &Value) -> Option<toml::Value> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(toml::Value::Boolean(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(toml::Value::Integer(i))
            } else {
                n.as_f64().map(toml::Value::Float)
            }
        }
        Value::String(s) => Some(toml::Value::String(s.clone())),
        Value::Array(items) => Some(toml::Value::Array(
            items.iter().filter_map(json_to_toml).collect(),
        )),
        Value::Object(map) => {
            let mut table = toml::Table::new();
            for (k, v) in map {
                if let Some(converted) = json_to_toml(v) {
                    table.insert(k.clone(), converted);
                }
            }
            Some(toml::Value::Table(table))
        }
    }
}

/// 单个 `host.storage.set` 值序列化后的最大字节数（4 MiB）。
pub const MAX_STORAGE_VALUE_BYTES: usize = 4 * 1024 * 1024;

#[cfg(not(unix))]
const WINDOWS_RENAME_MAX_RETRIES: u32 = 3;
#[cfg(not(unix))]
const WINDOWS_RENAME_BACKOFF: std::time::Duration = std::time::Duration::from_millis(20);

fn serialize_storage_value(value: &Value) -> Result<String, String> {
    let text =
        serde_json::to_string_pretty(value).map_err(|e| format!("序列化插件存储失败：{e}"))?;
    if text.len() > MAX_STORAGE_VALUE_BYTES {
        return Err(format!(
            "插件存储值超出大小上限：{} 字节 > {MAX_STORAGE_VALUE_BYTES} 字节（4 MiB）",
            text.len()
        ));
    }
    Ok(text)
}

#[cfg(not(unix))]
fn rename_with_retry<F>(
    max_retries: u32,
    backoff: std::time::Duration,
    mut rename_fn: F,
) -> std::io::Result<()>
where
    F: FnMut() -> std::io::Result<()>,
{
    let mut attempt = 0u32;
    loop {
        match rename_fn() {
            Ok(()) => return Ok(()),
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied && attempt < max_retries =>
            {
                attempt += 1;
                std::thread::sleep(backoff);
            }
            Err(err) => return Err(err),
        }
    }
}

static PRIVATE_FILE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_sibling_path(path: &Path) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("插件存储路径缺少父目录：{}", path.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let seq = PRIVATE_FILE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    Ok(parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id())))
}

/// 原子写入插件私有存储文件：写入同目录 `0o600` 临时文件 -> `sync_all()` -> `rename`。
fn write_private_file(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let tmp_path = temp_sibling_path(path)?;
    let write_res: Result<(), String> = (|| {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| format!("创建插件存储临时文件失败：{e}"))?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("设置插件存储文件权限失败：{e}"))?;
            file
        };
        #[cfg(not(unix))]
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("创建插件存储临时文件失败：{e}"))?;

        file.write_all(text.as_bytes())
            .map_err(|e| format!("写入插件存储失败：{e}"))?;
        file.sync_all()
            .map_err(|e| format!("刷盘插件存储失败：{e}"))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    #[cfg(unix)]
    let rename_res = std::fs::rename(&tmp_path, path);
    #[cfg(not(unix))]
    let rename_res = rename_with_retry(WINDOWS_RENAME_MAX_RETRIES, WINDOWS_RENAME_BACKOFF, || {
        std::fs::rename(&tmp_path, path)
    });
    if let Err(err) = rename_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("原子替换插件存储文件失败：{err}"));
    }
    Ok(())
}

/// 逐级创建尚未存在的私有目录并在 Unix 平台强制设置 `0o700`（不修改已存在的祖先目录权限）。
#[cfg(unix)]
fn create_private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let mut missing = Vec::new();
    let mut cur = dir;
    while !cur.exists() {
        missing.push(cur.to_path_buf());
        match cur.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cur = parent,
            _ => break,
        }
    }
    for sub in missing.into_iter().rev() {
        match std::fs::DirBuilder::new().mode(0o700).create(&sub) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("创建插件存储目录失败：{err}")),
        }
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("设置插件存储目录权限失败：{e}"))?;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("设置插件存储目录权限失败：{e}"))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建插件存储目录失败：{e}"))
}

fn required_permissions_for(method: &str, params: &Value) -> Vec<crate::PluginPermission> {
    use crate::PluginPermission;
    match method {
        "host.records.import" => {
            let dry_run = params
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            vec![if dry_run {
                PluginPermission::PhotoRead
            } else {
                PluginPermission::PhotoWriteMetadata
            }]
        }
        "host.audio.recognize" => vec![
            PluginPermission::PhotoRead,
            PluginPermission::PhotoWriteMetadata,
        ],
        "host.recognition.set_config" | "host.recognition.mutate_subject" => {
            vec![PluginPermission::PhotoWriteMetadata]
        }
        "host.recognition.state"
        | "host.recognition.subject_crop"
        | "host.recognition.quick_identify" => vec![PluginPermission::PhotoRead],
        m if m.starts_with("host.inference.")
            || m.starts_with("host.asset.")
            || m.starts_with("host.library.")
            || m.starts_with("host.catalog.")
            || m.starts_with("host.audio.")
            || m.starts_with("host.ingest.") =>
        {
            vec![PluginPermission::PhotoRead]
        }
        _ => Vec::new(),
    }
}

fn handle_default(
    plugin_id: &str,
    plugin_dir: &Path,
    permissions: Option<&[crate::PluginPermission]>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    {
        // 宿主服务权限门控：按方法分级要求 photo.read / photo.write_metadata。
        let required = required_permissions_for(method, &params);
        if !required.is_empty() {
            let granted: Vec<crate::PluginPermission> = match permissions {
                Some(list) => list.to_vec(),
                None => {
                    let manifest =
                        crate::PluginManifest::from_toml_file(&plugin_dir.join("plugin.toml"))
                            .map_err(|e| {
                                format!("读取插件清单失败 ({}): {e}", plugin_dir.display())
                            })?;
                    manifest.permissions
                }
            };
            for permission in required {
                if !granted.contains(&permission) {
                    return Err(format!(
                        "插件 '{}' 未声明权限 '{}'，不能调用 {method}",
                        plugin_id,
                        permission.as_str()
                    ));
                }
            }
        }
        if method.starts_with("host.inference.") {
            return broker::handle_inference(plugin_id, plugin_dir, method, params);
        }
        match method {
            "host.library.list" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.list()
            }
            "host.asset.thumbnail" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                let rel_path = params
                    .get("rel_path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.asset.thumbnail 缺少 rel_path".to_string())?;
                validate_rel_path(rel_path)?;
                let max_side = params
                    .get("max_side")
                    .and_then(Value::as_u64)
                    .unwrap_or(256)
                    .clamp(32, 1024) as u32;
                backend.thumbnail(rel_path, max_side)
            }
            "host.asset.render" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                let rel_path = params
                    .get("rel_path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.asset.render 缺少 rel_path".to_string())?;
                validate_rel_path(rel_path)?;
                let max_side = params
                    .get("max_side")
                    .and_then(Value::as_u64)
                    .unwrap_or(1024)
                    .clamp(32, 7680) as u32;
                backend.render_asset(rel_path, max_side)
            }
            "host.storage.get" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.storage.get 缺少 key".to_string())?;
                if !storage_key_valid(key) {
                    return Err(format!("非法存储键：{key}"));
                }
                let path = storage_root(plugin_id)?.join(format!("{key}.json"));
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let value: Value = serde_json::from_str(&text)
                            .map_err(|e| format!("存储内容解析失败：{e}"))?;
                        Ok(json!({ "value": value }))
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        Ok(json!({ "value": null }))
                    }
                    Err(err) => Err(format!("读取插件存储失败：{err}")),
                }
            }
            "host.storage.set" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.storage.set 缺少 key".to_string())?;
                if !storage_key_valid(key) {
                    return Err(format!("非法存储键：{key}"));
                }
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                let text = serialize_storage_value(&value)?;
                let cfg_dir =
                    photo_config::config_dir().map_err(|e| format!("无法定位配置目录：{e}"))?;
                if !cfg_dir.exists() {
                    std::fs::create_dir_all(&cfg_dir)
                        .map_err(|e| format!("创建配置目录失败：{e}"))?;
                }
                let dir = storage_root(plugin_id)?;
                let path = dir.join(format!("{key}.json"));
                if let Some(parent) = path.parent() {
                    create_private_dir(parent)?;
                }
                write_private_file(&path, &text)?;
                Ok(Value::Null)
            }
            "host.library.global_stats" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.global_stats(&params)
            }
            "host.records.import" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.import_records(&params)
            }
            "host.library.metadata" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.metadata(&params)
            }
            "host.audio.recognize" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.recognize_audio(&params)
            }
            "host.ingest.open" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.ingest_open(&params)
            }
            "host.catalog.protection" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.protection(&params)
            }
            "host.catalog.search" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.catalog_search(&params)
            }
            "host.recognition.state" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.recognition_state()
            }
            "host.recognition.set_config" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.recognition_set_config(&params)
            }
            "host.recognition.subject_crop" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.recognition_subject_crop(&params)
            }
            "host.recognition.mutate_subject" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.recognition_mutate_subject(&params)
            }
            "host.recognition.quick_identify" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.recognition_quick_identify(&params)
            }
            "host.library.observations" => {
                let backend =
                    library_backend().ok_or_else(|| "宿主图库服务尚未接入".to_string())?;
                backend.observations()
            }
            "host.log.write" => {
                let level = params
                    .get("level")
                    .and_then(Value::as_str)
                    .unwrap_or("info");
                let message = params
                    .get("message")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.log.write 缺少 message".to_string())?;
                match level {
                    "error" => tracing::error!(plugin = %plugin_id, "{message}"),
                    "warn" => tracing::warn!(plugin = %plugin_id, "{message}"),
                    "debug" => tracing::debug!(plugin = %plugin_id, "{message}"),
                    "trace" => tracing::trace!(plugin = %plugin_id, "{message}"),
                    _ => tracing::info!(plugin = %plugin_id, "{message}"),
                }
                Ok(Value::Null)
            }
            "host.task.progress" => {
                let task_id = params.get("task_id").and_then(Value::as_str).unwrap_or("");
                let current = params.get("current").and_then(Value::as_f64);
                let total = params.get("total").and_then(Value::as_f64);
                let message = params.get("message").and_then(Value::as_str);
                tracing::info!(
                    plugin = %plugin_id,
                    task = %task_id,
                    ?current,
                    ?total,
                    ?message,
                    "插件任务进度"
                );
                crate::runtime::record_background_job_heartbeat(plugin_id, task_id);
                let listener = task_progress_listener_slot()
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(listener) = listener {
                    listener(plugin_id, task_id, current, total, message);
                }
                Ok(Value::Null)
            }
            "host.settings.get" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.settings.get 缺少 key".to_string())?;
                let value = recognition_host_context()
                    .plugin_settings
                    .get(plugin_id)
                    .and_then(|table| table.get(key))
                    .and_then(|value| serde_json::to_value(value).ok())
                    .unwrap_or(Value::Null);
                Ok(json!({ "value": value }))
            }
            "host.settings.set" => {
                let key = params
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "host.settings.set 缺少 key".to_string())?;
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                // RecognitionHostContext.plugin_settings 作为唯一内存真源，避免重复缓存导致恢复默认失效。
                {
                    let mut context = recognition_context_slot()
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    let table = context
                        .plugin_settings
                        .entry(plugin_id.to_string())
                        .or_default();
                    match json_to_toml(&value) {
                        Some(toml_value) => {
                            table.insert(key.to_string(), toml_value);
                        }
                        None => {
                            table.remove(key);
                        }
                    }
                }
                dirty_settings_plugins_slot()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(plugin_id.to_string());
                let listener = settings_changed_listener_slot()
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(listener) = listener {
                    listener(plugin_id);
                }
                Ok(Value::Null)
            }
            "host.ui.update_actions" => {
                let raw = params
                    .get("presentations")
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                let presentations: Vec<crate::ActionPresentation> = serde_json::from_value(raw)
                    .map_err(|e| format!("host.ui.update_actions presentations 格式错误：{e}"))?;
                let listener = ui_actions_updated_listener_slot()
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(listener) = listener {
                    listener(plugin_id, presentations);
                }
                Ok(Value::Null)
            }
            "host.ui.invalidate_slot" => {
                let slot_id = params
                    .get("slot_id")
                    .or_else(|| params.get("slotId"))
                    .and_then(Value::as_str);
                let listener = ui_slot_invalidated_listener_slot()
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(listener) = listener {
                    listener(plugin_id, slot_id);
                }
                Ok(Value::Null)
            }
            "host.asset.list" | "host.asset.get" => Err("宿主 asset 服务尚未接入".to_string()),
            other => Err(format!("未支持的宿主服务方法: {other}")),
        }
    }
}

/// 分发一次宿主服务请求。
///
/// 由传输层在独立工作线程中并发调用（单连接上限 16）。此处不做沙箱隔离：
/// 插件进程不是安全沙箱，权限声明仅约束宿主服务暴露面。
pub fn dispatch_host_service(
    plugin_id: &str,
    plugin_dir: &Path,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    dispatch_host_service_with_permissions(plugin_id, plugin_dir, None, method, params)
}

/// 带权限快照分发：进程插件启动时捕获 `plugin.toml` 权限，避免每次 RPC 重复读盘。
pub fn dispatch_host_service_with_permissions(
    plugin_id: &str,
    plugin_dir: &Path,
    permissions: Option<&[crate::PluginPermission]>,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    validate_rel_path_param(&params)?;
    let custom = CUSTOM_HANDLER
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match custom {
        Some(handler) => handler.handle(plugin_id, plugin_dir, method, params),
        None => handle_default(plugin_id, plugin_dir, permissions, method, params),
    }
}

/// 指定推理服务二进制路径。
pub fn set_inference_broker_binary(path: std::path::PathBuf) {
    broker::set_broker_binary(path);
}

/// 解析当前可用的推理服务二进制路径（优先显式覆盖与环境变量，其次可执行文件同级目录）。
pub fn resolve_inference_broker_binary() -> Option<std::path::PathBuf> {
    broker::resolve_broker_binary()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::manifest::ProcessDecl;
    use crate::process::ProcessClient;
    use std::os::unix::fs::PermissionsExt;

    fn write_script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn test_settings_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    #[test]
    fn test_default_host_services_log_task_settings() {
        let _lock = test_settings_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::path::Path::new("/tmp");
        assert_eq!(
            dispatch_host_service(
                "org.example.svc",
                dir,
                "host.log.write",
                json!({"level": "warn", "message": "测试日志"})
            )
            .unwrap(),
            Value::Null
        );
        assert_eq!(
            dispatch_host_service(
                "org.example.svc",
                dir,
                "host.task.progress",
                json!({"task_id": "t1", "current": 1, "total": 2, "message": "进行中"})
            )
            .unwrap(),
            Value::Null
        );
        dispatch_host_service(
            "org.example.svc",
            dir,
            "host.settings.set",
            json!({"key": "threshold", "value": 0.7}),
        )
        .unwrap();
        let got = dispatch_host_service(
            "org.example.svc",
            dir,
            "host.settings.get",
            json!({"key": "threshold"}),
        )
        .unwrap();
        assert_eq!(got["value"], json!(0.7));
        let missing = dispatch_host_service(
            "org.example.svc",
            dir,
            "host.settings.get",
            json!({"key": "nope"}),
        )
        .unwrap();
        assert_eq!(missing["value"], Value::Null);
    }

    #[test]
    fn test_update_plugin_settings_preserves_context_paths() {
        let _lock = test_settings_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        set_recognition_host_context(RecognitionHostContext {
            builtin_data_dir: Some(PathBuf::from("/tmp/pitta-data")),
            catalog_db: Some(PathBuf::from("/tmp/pitta-data/bird_catalog.db")),
            plugin_settings: BTreeMap::new(),
        });
        let mut settings = BTreeMap::new();
        let mut table = toml::Table::new();
        table.insert("tile_size".into(), toml::Value::Integer(512));
        settings.insert("org.example.svc".into(), table);
        update_plugin_settings(settings);
        let context = recognition_host_context();
        assert_eq!(
            context.builtin_data_dir,
            Some(PathBuf::from("/tmp/pitta-data"))
        );
        assert_eq!(
            context.catalog_db,
            Some(PathBuf::from("/tmp/pitta-data/bird_catalog.db"))
        );
        assert!(context.plugin_settings.contains_key("org.example.svc"));
    }

    #[test]
    fn test_process_client_can_call_host_service() {
        let _lock = test_settings_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
import socket, struct, json, os
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(os.environ['PITTA_SOCKET'])
def read_msg():
    h = b''
    while len(h) < 4:
        c = s.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    s.sendall(struct.pack('>I', len(b)) + b)
next_id = 1
def call_host(method, params):
    global next_id
    rid = next_id
    next_id += 1
    write_msg({'jsonrpc': '2.0', 'id': rid, 'method': method, 'params': params})
    while True:
        msg = read_msg()
        if msg is None:
            raise RuntimeError('closed')
        if msg.get('method'):
            write_msg({'jsonrpc': '2.0', 'id': msg.get('id'), 'result': {}})
            continue
        if msg.get('id') == rid:
            return msg.get('result')
for req in iter(read_msg, None):
    method = req.get('method')
    rid = req.get('id')
    if method == 'initialize':
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
    elif method == 'ping':
        call_host('host.settings.set', {'key': 'greeting', 'value': 'hi'})
        got = call_host('host.settings.get', {'key': 'greeting'})
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {'host_value': got.get('value')}})
    else:
        write_msg({'jsonrpc': '2.0', 'id': rid, 'result': {}})
"#;
        write_script(tmp.path(), "plugin.py", script);
        let client = ProcessClient::new(
            "org.example.hostcall",
            tmp.path(),
            ProcessDecl {
                command: "plugin.py".into(),
                timeout_ms: Some(5000),
                ..Default::default()
            },
        );
        let result = client.request("ping", json!({})).unwrap();
        assert_eq!(result.get("host_value").and_then(Value::as_str), Some("hi"));
        client.shutdown();
    }

    #[test]
    fn test_inference_broker_proxy_with_fake_broker() {
        let tmp = tempfile::TempDir::new().unwrap();
        let script = r#"#!/usr/bin/env python3
import socket, struct, json, sys, os
args = sys.argv
endpoint = args[args.index('--socket') + 1]
if endpoint.startswith('tcp://'):
    host, port = endpoint[6:].split(':')
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((host, int(port)))
else:
    if os.path.exists(endpoint):
        os.remove(endpoint)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(endpoint)
srv.listen(1)
conn, _ = srv.accept()
def read_msg():
    h = b''
    while len(h) < 4:
        c = conn.recv(4 - len(h))
        if not c: return None
        h += c
    n = struct.unpack('>I', h)[0]
    b = b''
    while len(b) < n:
        c = conn.recv(n - len(b))
        if not c: return None
        b += c
    return json.loads(b)
def write_msg(m):
    b = json.dumps(m).encode()
    conn.sendall(struct.pack('>I', len(b)) + b)
for req in iter(read_msg, None):
    method = req.get('method')
    rid = req.get('id')
    if method == 'host.inference.vision.embed':
        result = {'vector': [0.5, 0.25]}
    elif method == 'host.inference.session.open':
        result = {'session_id': 's1', 'input_names': ['x'], 'output_names': ['y']}
    else:
        result = {}
    write_msg({'jsonrpc': '2.0', 'id': rid, 'result': result})
"#;
        let broker_path = write_script(tmp.path(), "fake-broker.py", script);
        let manifest = r#"
schema = 1
id = "org.example.broker"
name = "假推理代理插件"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
permissions = ["photo.read"]

[process]
command = "fake-broker.py"

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
"#;
        std::fs::write(tmp.path().join("plugin.toml"), manifest).unwrap();
        crate::broker::set_broker_binary(broker_path);
        let result = dispatch_host_service(
            "org.example.broker",
            tmp.path(),
            "host.inference.vision.embed",
            json!({"mode": "bioclip", "image_png_b64": "", "bbox": [0,0,1,1], "width": 1, "height": 1}),
        )
        .unwrap();
        assert_eq!(result["vector"], json!([0.5, 0.25]));

        let rejected = dispatch_host_service(
            "org.example.broker",
            tmp.path(),
            "host.inference.session.open",
            json!({"model_path": "/etc/passwd"}),
        )
        .unwrap_err();
        assert!(rejected.contains("插件目录内"), "实际错误: {rejected}");

        let tmp_no_perm = tempfile::TempDir::new().unwrap();
        let denied_manifest =
            manifest.replace("permissions = [\"photo.read\"]", "permissions = []");
        std::fs::write(tmp_no_perm.path().join("plugin.toml"), denied_manifest).unwrap();
        let denied = dispatch_host_service(
            "org.example.broker",
            tmp_no_perm.path(),
            "host.inference.vision.embed",
            json!({}),
        )
        .unwrap_err();
        assert!(denied.contains("未声明权限"), "实际错误: {denied}");
    }

    struct StubBackend;

    impl HostLibraryBackend for StubBackend {
        fn list(&self) -> Result<Value, String> {
            Ok(json!({"folder": null, "photos": []}))
        }
        fn thumbnail(&self, rel_path: &str, max_side: u32) -> Result<Value, String> {
            Ok(json!({"rel_path": rel_path, "max_side": max_side}))
        }
        fn observations(&self) -> Result<Value, String> {
            Ok(json!({"observations": []}))
        }
        fn protection(&self, _params: &Value) -> Result<Value, String> {
            Ok(json!({}))
        }
        fn recognize_audio(&self, params: &Value) -> Result<Value, String> {
            Ok(json!({"ok": true, "rel_path": params.get("rel_path")}))
        }
        fn metadata(&self, params: &Value) -> Result<Value, String> {
            Ok(json!({"rel_path": params.get("rel_path")}))
        }
        fn import_records(&self, params: &Value) -> Result<Value, String> {
            Ok(json!({"dry_run": params.get("dry_run")}))
        }
        fn global_stats(&self, _params: &Value) -> Result<Value, String> {
            Ok(json!({}))
        }
        fn ingest_open(&self, params: &Value) -> Result<Value, String> {
            Ok(json!({"opened": params.get("source").is_some()}))
        }
        fn render_asset(&self, rel_path: &str, max_side: u32) -> Result<Value, String> {
            Ok(
                json!({"rel_path": rel_path, "max_side": max_side, "image_png_b64": "", "width": 1, "height": 1}),
            )
        }
    }

    #[test]
    fn test_host_service_permission_gating_and_rel_path_validation() {
        use crate::PluginPermission::{PhotoRead, PhotoWriteMetadata};
        set_library_backend(Arc::new(StubBackend));
        let dir = Path::new("/tmp");
        let call = |perms: &[crate::PluginPermission], method: &str, params: Value| {
            dispatch_host_service_with_permissions(
                "org.example.gate",
                dir,
                Some(perms),
                method,
                params,
            )
        };

        // records.import：dry_run 分级
        assert!(call(&[], "host.records.import", json!({"dry_run": true})).is_err());
        assert!(
            call(
                &[PhotoRead],
                "host.records.import",
                json!({"dry_run": true})
            )
            .is_ok()
        );
        let denied = call(
            &[PhotoRead],
            "host.records.import",
            json!({"dry_run": false}),
        )
        .unwrap_err();
        assert!(
            denied.contains("photo.write_metadata"),
            "实际错误: {denied}"
        );
        assert!(
            call(
                &[PhotoWriteMetadata],
                "host.records.import",
                json!({"dry_run": false})
            )
            .is_ok()
        );

        // audio.recognize：需要 photo.read + photo.write_metadata
        let denied = call(
            &[PhotoRead],
            "host.audio.recognize",
            json!({"rel_path": "a.wav"}),
        )
        .unwrap_err();
        assert!(
            denied.contains("photo.write_metadata"),
            "实际错误: {denied}"
        );
        let denied = call(
            &[PhotoWriteMetadata],
            "host.audio.recognize",
            json!({"rel_path": "a.wav"}),
        )
        .unwrap_err();
        assert!(denied.contains("photo.read"), "实际错误: {denied}");
        assert!(
            call(
                &[PhotoRead, PhotoWriteMetadata],
                "host.audio.recognize",
                json!({"rel_path": "a.wav"})
            )
            .is_ok()
        );

        // ingest.open 与 asset.render 需要 photo.read
        assert!(call(&[], "host.ingest.open", json!({"source": "x"})).is_err());
        assert_eq!(
            call(&[PhotoRead], "host.ingest.open", json!({"source": "x"})).unwrap()["opened"],
            json!(true)
        );
        assert!(call(&[], "host.asset.render", json!({"rel_path": "a.jpg"})).is_err());
        let rendered = call(
            &[PhotoRead],
            "host.asset.render",
            json!({"rel_path": "a.jpg", "max_side": 800}),
        )
        .unwrap();
        assert_eq!(rendered["max_side"], json!(800));

        // 统一拒绝绝对路径与含 .. 的 rel_path
        for bad in [
            "/etc/passwd",
            "C:\\Windows\\a.jpg",
            "../secret.jpg",
            "sub/../../x.jpg",
        ] {
            for method in [
                "host.asset.thumbnail",
                "host.asset.render",
                "host.library.metadata",
                "host.audio.recognize",
            ] {
                let err = call(
                    &[PhotoRead, PhotoWriteMetadata],
                    method,
                    json!({"rel_path": bad}),
                )
                .unwrap_err();
                assert!(
                    err.contains("非法 rel_path"),
                    "{method} 应拒绝 {bad}，实际错误: {err}"
                );
            }
        }
        assert!(validate_rel_path("sub/a.jpg").is_ok());
        assert!(validate_rel_path("").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn test_storage_private_file_and_dir_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("plugin-data").join("org.example.svc");
        create_private_dir(&dir).unwrap();
        let file = dir.join("state.json");
        write_private_file(&file, "{}").unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // 原子覆盖写回且不残留临时文件
        write_private_file(&file, "{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"v\":2}");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // 新创建的 plugin-data 父目录也必须强制为 0o700
        assert_eq!(
            std::fs::metadata(tmp.path().join("plugin-data"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1, "原子写入后不应残留临时文件");
    }

    #[test]
    fn test_settings_single_source_of_truth_dirty_hooks_and_asset_render_7680() {
        use crate::PluginPermission::PhotoRead;

        let _lock = test_settings_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = Path::new("/tmp");
        let pid = "org.example.sot-settings";
        let notified = Arc::new(Mutex::new(Vec::<String>::new()));
        let notified_cb = Arc::clone(&notified);
        set_settings_changed_listener(Arc::new(move |plugin_id| {
            notified_cb.lock().unwrap().push(plugin_id.to_string());
        }));
        let _ = take_dirty_settings_plugins();

        dispatch_host_service(
            pid,
            dir,
            "host.settings.set",
            json!({"key": "gamma", "value": 1.5}),
        )
        .unwrap();
        assert!(has_dirty_settings());
        let dirty = take_dirty_settings_plugins();
        assert!(dirty.contains(&pid.to_string()));
        assert!(!has_dirty_settings());
        assert!(notified.lock().unwrap().iter().any(|p| p == pid));
        clear_settings_changed_listener();

        // 模拟「恢复默认」清空 RecognitionHostContext.plugin_settings 后，绝不能从幽灵缓存读回旧值！
        update_recognition_host_context(|ctx| {
            ctx.plugin_settings.remove(pid);
        });
        let after_reset =
            dispatch_host_service(pid, dir, "host.settings.get", json!({"key": "gamma"})).unwrap();
        assert_eq!(after_reset["value"], Value::Null);

        // 原子路径更新与缺失默认合并不得覆盖运行时 host.settings.set 值
        dispatch_host_service(
            pid,
            dir,
            "host.settings.set",
            json!({"key": "runtime_key", "value": "live"}),
        )
        .unwrap();
        update_recognition_host_paths(
            Some(PathBuf::from("/tmp/data-x")),
            Some(PathBuf::from("/tmp/cat-x.db")),
        );
        let mut defaults = BTreeMap::new();
        let mut tbl = toml::Table::new();
        tbl.insert("runtime_key".into(), toml::Value::String("stale".into()));
        tbl.insert("default_only".into(), toml::Value::Integer(42));
        defaults.insert(pid.to_string(), tbl);
        merge_missing_plugin_settings(defaults);
        let got_live =
            dispatch_host_service(pid, dir, "host.settings.get", json!({"key": "runtime_key"}))
                .unwrap();
        let got_def = dispatch_host_service(
            pid,
            dir,
            "host.settings.get",
            json!({"key": "default_only"}),
        )
        .unwrap();
        assert_eq!(got_live["value"], json!("live"));
        assert_eq!(got_def["value"], json!(42));

        // host.asset.render 放宽至 7680px 并夹紧超限值
        set_library_backend(Arc::new(StubBackend));
        let rendered_8k = dispatch_host_service_with_permissions(
            pid,
            dir,
            Some(&[PhotoRead]),
            "host.asset.render",
            json!({"rel_path": "a.jpg", "max_side": 7680}),
        )
        .unwrap();
        assert_eq!(rendered_8k["max_side"], json!(7680));
        let clamped = dispatch_host_service_with_permissions(
            pid,
            dir,
            Some(&[PhotoRead]),
            "host.asset.render",
            json!({"rel_path": "a.jpg", "max_side": 99999}),
        )
        .unwrap();
        assert_eq!(clamped["max_side"], json!(7680));

        // host.task.progress 监听器回调验证
        let progress_events = Arc::new(Mutex::new(Vec::<(
            String,
            String,
            Option<f64>,
            Option<f64>,
            Option<String>,
        )>::new()));
        let progress_cb = Arc::clone(&progress_events);
        set_task_progress_listener(Arc::new(move |plugin, task, cur, tot, msg| {
            progress_cb.lock().unwrap().push((
                plugin.to_string(),
                task.to_string(),
                cur,
                tot,
                msg.map(str::to_string),
            ));
        }));
        dispatch_host_service(
            pid,
            dir,
            "host.task.progress",
            json!({"task_id": "export.1", "current": 3, "total": 10, "message": "处理中"}),
        )
        .unwrap();
        clear_task_progress_listener();
        let events = progress_events.lock().unwrap();
        assert!(events.iter().any(|e| {
            e.0 == pid
                && e.1 == "export.1"
                && e.2 == Some(3.0)
                && e.3 == Some(10.0)
                && e.4.as_deref() == Some("处理中")
        }));

        // host.ui.update_actions / host.ui.invalidate_slot 监听验证
        let pushed_actions = Arc::new(Mutex::new(
            Vec::<(String, Vec<crate::ActionPresentation>)>::new(),
        ));
        let pushed_cb = Arc::clone(&pushed_actions);
        set_ui_actions_updated_listener(Arc::new(move |plugin, pres| {
            pushed_cb.lock().unwrap().push((plugin.to_string(), pres));
        }));
        let invalidated = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
        let inv_cb = Arc::clone(&invalidated);
        set_ui_slot_invalidated_listener(Arc::new(move |plugin, slot| {
            inv_cb
                .lock()
                .unwrap()
                .push((plugin.to_string(), slot.map(str::to_string)));
        }));
        dispatch_host_service(
            pid,
            dir,
            "host.ui.update_actions",
            json!({
                "presentations": [
                    { "actionId": "act.demo", "label": "已就绪 (5)", "badgeText": "5" }
                ]
            }),
        )
        .unwrap();
        dispatch_host_service(
            pid,
            dir,
            "host.ui.invalidate_slot",
            json!({ "slotId": "popover.opts" }),
        )
        .unwrap();
        clear_ui_actions_updated_listener();
        clear_ui_slot_invalidated_listener();
        assert_eq!(pushed_actions.lock().unwrap().len(), 1);
        assert_eq!(
            pushed_actions.lock().unwrap()[0].1[0].label.as_deref(),
            Some("已就绪 (5)")
        );
        assert_eq!(
            invalidated.lock().unwrap().as_slice(),
            &[(pid.to_string(), Some("popover.opts".to_string()))]
        );
    }
}

#[cfg(test)]
mod p2_2_tests {
    use super::*;

    #[test]
    fn test_storage_set_rejects_oversized_value_before_disk_write() {
        let dir = Path::new(".");
        // 字符串序列化后带双引号，MAX_STORAGE_VALUE_BYTES 个 'a' 必然超限。
        let oversized = "a".repeat(MAX_STORAGE_VALUE_BYTES);
        let err = dispatch_host_service(
            "org.example.quota",
            dir,
            "host.storage.set",
            json!({ "key": "blob", "value": oversized }),
        )
        .unwrap_err();
        assert!(err.contains("超出大小上限"), "实际错误: {err}");
        assert!(err.contains("4 MiB"), "实际错误: {err}");
    }

    #[test]
    fn test_serialize_storage_value_exact_quota_boundary() {
        // JSON 字符串占 2 个字节（首尾引号），因此 payload 为 MAX - 2 时恰好等于上限。
        let exact = Value::String("x".repeat(MAX_STORAGE_VALUE_BYTES - 2));
        let ok = serialize_storage_value(&exact).unwrap();
        assert_eq!(ok.len(), MAX_STORAGE_VALUE_BYTES);

        let over = Value::String("x".repeat(MAX_STORAGE_VALUE_BYTES - 1));
        let err = serialize_storage_value(&over).unwrap_err();
        assert!(err.contains("超出大小上限"), "实际错误: {err}");
    }

    #[cfg(not(unix))]
    #[test]
    fn test_windows_rename_retry_on_permission_denied() {
        use std::io::{Error, ErrorKind};

        // 前 3 次 PermissionDenied，第 4 次（第 3 次重试）成功。
        let mut calls = 0u32;
        let res = rename_with_retry(WINDOWS_RENAME_MAX_RETRIES, WINDOWS_RENAME_BACKOFF, || {
            calls += 1;
            if calls <= 3 {
                Err(Error::new(ErrorKind::PermissionDenied, "busy"))
            } else {
                Ok(())
            }
        });
        assert!(res.is_ok());
        assert_eq!(calls, 4);

        // 持续 PermissionDenied：最多重试 3 次（共 4 次调用）后返回错误。
        let mut always_denied_calls = 0u32;
        let err = rename_with_retry(WINDOWS_RENAME_MAX_RETRIES, WINDOWS_RENAME_BACKOFF, || {
            always_denied_calls += 1;
            Err(Error::new(ErrorKind::PermissionDenied, "locked"))
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert_eq!(always_denied_calls, 4);

        // 非 PermissionDenied 错误不重试。
        let mut other_err_calls = 0u32;
        let err = rename_with_retry(WINDOWS_RENAME_MAX_RETRIES, WINDOWS_RENAME_BACKOFF, || {
            other_err_calls += 1;
            Err(Error::new(ErrorKind::NotFound, "missing"))
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(other_err_calls, 1);
    }

    #[cfg(not(unix))]
    #[test]
    fn test_write_private_file_atomic_overwrite_no_temp_left() {
        let tmp = tempfile::TempDir::new().unwrap();
        let file = tmp.path().join("state.json");
        write_private_file(&file, "{\"v\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"v\":1}");
        write_private_file(&file, "{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"v\":2}");
        let entries: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1, "原子写入后不应残留临时文件");
    }
}
