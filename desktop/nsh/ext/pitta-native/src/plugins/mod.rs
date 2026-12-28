//! 插件桥：`PluginApi` 模块。
//!
//! 暴露官方 20 插件清单与 `legacyId -> extensionId` 映射、内存态启停切换、
//! 按旧插件 ID 命名空间隔离的设置与存储、标准槽位 `UiNode` 渲染与熔断器、
//! `UiEvent` 分发与 `PermissionGuard` 副作用校验，以及识别状态、名录搜索、
//! 主体校核与快速识图降级接口。
//!
//! 所有状态均驻留内存（线程局部），单元测试绝不触碰 `~/.config`。


mod catalog;
mod effects;
pub mod hooks;
mod market;
mod recognition;
mod runtime_state;
mod slots;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use nsh_core::JsonValue;
use nsh_core::prelude::*;

use crate::state::with_store;

#[allow(unused_imports)]
pub use catalog::{OFFICIAL_PLUGINS, PluginSpec, find_plugin, validate_storage_key};
#[allow(unused_imports)]
pub use effects::apply_checked_effects;
#[allow(unused_imports)]
pub use hooks::{
    EVENT_IMPORT_COMPLETED, ImportCompletedPayload, dispatch_event_hook, dispatch_import_completed,
    recent_event_hook_dispatches_json, register_event_hook, registered_event_hooks_json,
};
#[allow(unused_imports)]
pub use market::{
    bundles_json, cancel_install_json, check_updates_json, export_verify_report_json,
    install_local_json, install_progress_json, install_remote_json, plugin_detail_json,
    refresh_remote_json, registry_url_get_json, registry_url_set_json,
    release_inference_memory_on, rollback_plugin_json, uninstall_plugin_json, update_all_json,
    verify_plugin_json,
};
pub(crate) use recognition::lookup_builtin_family;
#[allow(unused_imports)]
pub use recognition::{
    catalog_search_json, catalog_search_with_db, mutate_subject_on, quick_identify_on,
    re_recognize_photo_on, recognition_state_of,
};
#[allow(unused_imports)]
pub use runtime_state::{
    CIRCUIT_BREAKER_THRESHOLD, action_group_contributions_from_capabilities,
    action_group_contributions_json, is_plugin_enabled, list_json,
    menu_contributions_from_capabilities, menu_contributions_json, resolve_image_source_json,
    set_enabled_json, settings_get_json, settings_set_json, storage_get_json, storage_set_json,
};
#[allow(unused_imports)]
pub use slots::{
    build_slot_node, dispatch_event_json, record_slot_failure, render_slot_json,
    reset_circuit_json,
};

/// 宿主插件与识别桥。
///
/// 提供官方 20 插件清单、启停控制、隔离设置/存储、槽位渲染与熔断、事件副作用分发、
/// 识别状态、内置名录搜索、主体校核变更与快速识图降级入口。
#[module]
pub struct PluginApi;

#[module]
impl PluginApi {
    /// 列出官方 20 插件及其当前运行状态：`{ plugins: PluginSummary[] }`。
    pub fn list() -> JsonValue {
        list_json()
    }

    /// 切换插件启用/禁用（匹配 `id` 或 `legacyId`）。
    pub fn set_enabled(id: String, enabled: bool) -> JsonValue {
        let res = set_enabled_json(&id, enabled);
        crate::trip_checklist::invalidate_rarity_cache();
        res
    }

    /// 读取插件设置项（按 `legacyId` 命名空间隔离，仅内存）。
    pub fn settings_get(plugin_id: String, key: String) -> JsonValue {
        settings_get_json(&plugin_id, &key)
    }

    /// 写入插件设置项（按 `legacyId` 命名空间隔离，仅内存）。
    pub fn settings_set(plugin_id: String, key: String, value: JsonValue) -> JsonValue {
        settings_set_json(&plugin_id, &key, value)
    }

    /// 读取插件存储项（校验键字符集并拒绝路径穿越，仅内存）。
    pub fn storage_get(plugin_id: String, key: String) -> JsonValue {
        storage_get_json(&plugin_id, &key)
    }

    /// 写入插件存储项（校验键字符集并拒绝路径穿越，仅内存）。
    pub fn storage_set(plugin_id: String, key: String, value: JsonValue) -> JsonValue {
        storage_set_json(&plugin_id, &key, value)
    }

    /// 渲染插件槽位：`{ ok: true, node, permissions }` 或 `{ ok: false, error, circuitOpen }`。
    pub fn render_slot(plugin_id: String, slot_id: String) -> JsonValue {
        render_slot_json(&plugin_id, &slot_id)
    }

    /// 重置指定插件槽位的熔断器计数。
    pub fn reset_circuit(plugin_id: String, slot_id: String) -> JsonValue {
        reset_circuit_json(&plugin_id, &slot_id)
    }

    /// 分发 `UiEvent` JSON，执行权限校验并应用安全宿主副作用。
    pub fn dispatch_event(plugin_id: String, slot_id: String, event_json: String) -> JsonValue {
        dispatch_event_json(&plugin_id, &slot_id, &event_json)
    }

    /// 获取当前识别与主体校核状态快照。
    pub fn recognition_state() -> JsonValue {
        with_store(|store| store.read(recognition_state_of))
    }

    /// 搜索内置物种名录（`limit` 夹紧在 `1..=50`）。
    pub fn catalog_search(query: String, limit: f64) -> JsonValue {
        catalog_search_json(&query, limit)
    }

    /// 执行当前照片主体校核变更（`confirm` / `correct` / `delete`）。
    pub fn mutate_subject(request_json: String) -> JsonValue {
        with_store(|store| mutate_subject_on(store, &request_json))
    }

    /// 对当前选中照片执行带临时分类范围与地区覆盖的强制重新识别（不修改用户持久化的 `app_config`）。
    pub fn re_recognize_photo(request_json: String) -> JsonValue {
        let wake_hub = Some(crate::state::current_wake_hub());
        crate::tasks::with_service(|service| {
            with_store(|store| re_recognize_photo_on(store, Some(service), wake_hub, &request_json))
        })
    }

    /// 快速识图（无本地模型权重时优雅降级返回 `no_model`）。
    pub fn quick_identify(request_json: String) -> JsonValue {
        with_store(|store| store.read(|state| quick_identify_on(state, &request_json)))
    }

    /// 异步纯内存快速识图：不持锁、不阻塞 UI 线程，返回预览 data URI、标注 data URI 与识别结果。
    pub async fn quick_identify_async(request_json: String) -> JsonValue {
        let ctx = with_store(|store| {
            store.read(|state| crate::quick_identify::QuickIdentifyCtx {
                config: state.config().clone(),
                has_global_history: state.global_db.is_some(),
                current_dir: state.current_dir.clone(),
                recognizer: Arc::clone(&state.recognizer),
                recognizer_resident: Arc::clone(&state.recognizer_resident),
            })
        });
        crate::quick_identify::run_off_thread(move || {
            crate::quick_identify::quick_identify_exec(ctx, &request_json)
        })
        .await
    }

    /// 弹出系统原生单张图片选择器，返回绝对路径与文件名。
    pub async fn pick_image_file() -> JsonValue {
        let start = with_store(|store| store.read(|state| state.current_dir.clone()));
        crate::quick_identify::run_off_thread(move || {
            crate::quick_identify::pick_image_file_blocking(start.as_deref())
        })
        .await
    }

    /// 弹出系统原生文件夹选择器（`{ title?, initialDir? }`），返回绝对路径与目录名，不枚举目录内文件。
    pub async fn pick_folder(request_json: String) -> JsonValue {
        let fallback_dir = with_store(|store| store.read(|state| state.current_dir.clone()));
        let (title, start) =
            crate::quick_identify::parse_pick_folder_request(&request_json, fallback_dir);
        crate::quick_identify::run_off_thread(move || {
            crate::quick_identify::pick_folder_blocking(title.as_deref(), start.as_deref())
        })
        .await
    }

    /// 刷新插件市场远端索引（离线或未配置地址时诚实回退内置目录）。
    pub fn refresh_remote() -> JsonValue {
        refresh_remote_json(None)
    }

    /// 按指定 URL 刷新插件市场远端索引。
    pub fn refresh_remote_with_url(url: String) -> JsonValue {
        refresh_remote_json(Some(&url))
    }

    /// 读取自定义插件仓库源 URL。
    pub fn registry_url_get() -> JsonValue {
        registry_url_get_json()
    }

    /// 设置自定义插件仓库源 URL（空串清除）。
    pub fn registry_url_set(url: String) -> JsonValue {
        registry_url_set_json(&url)
    }

    /// 异步下载并安装远端插件。
    pub fn install_remote(plugin_id: String) -> JsonValue {
        install_remote_json(&plugin_id)
    }

    /// 查询远端插件下载/安装进度。
    pub fn install_progress(plugin_id: String) -> JsonValue {
        install_progress_json(&plugin_id)
    }

    /// 取消远端插件下载任务。
    pub fn cancel_install(plugin_id: String) -> JsonValue {
        cancel_install_json(&plugin_id)
    }

    /// 检查已安装插件更新。
    pub fn check_updates() -> JsonValue {
        check_updates_json()
    }

    /// 全部更新有新版本的已安装插件。
    pub fn update_all() -> JsonValue {
        update_all_json()
    }

    /// 查询插件详情（依赖、扩展点、权限、声明式设置项 Schema）。
    pub fn plugin_detail(plugin_id: String) -> JsonValue {
        plugin_detail_json(&plugin_id)
    }

    /// 导出指定插件的 SHA-256 完整性校验报告。
    pub fn export_verify_report(plugin_id: String) -> JsonValue {
        export_verify_report_json(&plugin_id)
    }

    /// 获取官方观鸟与全物种套装目录及本地安装进度。
    pub fn bundles() -> JsonValue {
        bundles_json()
    }

    /// 从本地 `.pp` / `.zip` 归档或插件目录安装插件（接受路径字符串或 `{ path }` JSON）。
    pub fn install_local(path_or_json: String) -> JsonValue {
        install_local_json(&path_or_json)
    }

    /// 校验已安装插件的文件完整性。
    pub fn verify(plugin_id: String) -> JsonValue {
        verify_plugin_json(&plugin_id)
    }

    /// 回滚指定插件至上一版本备份。
    pub fn rollback(plugin_id: String) -> JsonValue {
        rollback_plugin_json(&plugin_id)
    }

    /// 卸载用户目录中的指定插件（随包预装插件返回诚实错误）。
    pub fn uninstall(plugin_id: String) -> JsonValue {
        uninstall_plugin_json(&plugin_id)
    }

    /// 释放常驻推理模型与推理进程缓存。
    pub fn release_inference_memory() -> JsonValue {
        with_store(|store| store.read(release_inference_memory_on))
    }

    /// 解析插件 `Image` 节点音源：`{ ok: true, src }` 或 `{ ok: false, error }`。
    pub fn resolve_image_source(plugin_id: String, kind: String, path: String) -> JsonValue {
        resolve_image_source_json(&plugin_id, &kind, &path)
    }

    /// 读取已启用插件声明的顶部菜单栏扩展贡献：`{ menus, items }`。
    pub fn menu_contributions() -> JsonValue {
        menu_contributions_json()
    }

    /// 读取指定动作组（如 `PreviewBottomHud` / `preview_bottom_hud`）的已启用插件扩展动作：`{ ok, group, items }`。
    pub fn group_actions(group: String) -> JsonValue {
        action_group_contributions_json(&group)
    }

    /// 读取预览底部 HUD（`PreviewBottomHud`）的已启用插件扩展动作：`{ ok, group, items }`。
    pub fn preview_hud_actions() -> JsonValue {
        action_group_contributions_json("PreviewBottomHud")
    }

    /// 列出已注册的事件钩子（`event.hook`）清单与启用态。
    pub fn registered_event_hooks() -> JsonValue {
        registered_event_hooks_json()
    }

    /// 主动派发标准生命周期事件钩子（如 `import.completed`），返回各订阅插件执行摘要。
    pub fn dispatch_event_hook(event: String, payload: JsonValue) -> JsonValue {
        dispatch_event_hook(&event, &payload)
    }
}
