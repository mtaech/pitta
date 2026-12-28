//! 插件事件钩子（`event.hook`）总线：支持内置插件与原生/扩展插件订阅生命周期事件。
//!
//! 首批标准事件：
//! - `import.completed`：存储卡导入（`import_folder`）或原地入库（`ingest_in_place`）成功完成，
//!   载荷包含 `{ source, destinationDir, importedPaths, importedCount }`。
//!   内置 `com.pitta.ext.semantic-vlm`（SigLIP 2）挂载此钩子，在模型就绪且开启自动索引时，
//!   自动对新导入照片执行后台增量全画幅向量提取。

use std::sync::{Arc, LazyLock};

use nsh_core::JsonValue;
use parking_lot::Mutex;
use serde_json::json;

use super::is_plugin_enabled;

/// 图片导入 / 原地入库完成的标准事件钩子名。
pub const EVENT_IMPORT_COMPLETED: &str = "import.completed";

const MAX_RECENT_DISPATCHES: usize = 32;

/// `import.completed` 事件钩子标准载荷。
#[derive(Debug, Clone)]
pub struct ImportCompletedPayload {
    pub source: String,
    pub destination_dir: String,
    pub imported_paths: Vec<String>,
    pub imported_count: usize,
}

impl ImportCompletedPayload {
    pub fn to_json_value(&self) -> JsonValue {
        json!({
            "source": self.source,
            "destinationDir": self.destination_dir,
            "importedPaths": self.imported_paths,
            "importedCount": self.imported_count,
        })
    }
}

pub type NativeHookHandler = Arc<dyn Fn(&JsonValue) -> JsonValue + Send + Sync>;

struct RegisteredHook {
    plugin_id: String,
    event: String,
    description: String,
    handler: NativeHookHandler,
}

static EVENT_HOOKS: LazyLock<Mutex<Vec<RegisteredHook>>> = LazyLock::new(|| {
    let mut initial = Vec::new();
    initial.push(RegisteredHook {
        plugin_id: crate::semantic_vlm::SEMANTIC_PLUGIN_ID.to_owned(),
        event: EVENT_IMPORT_COMPLETED.to_owned(),
        description: "图片导入完成后自动对新照片执行 SigLIP 2 全画幅增量索引".to_owned(),
        handler: Arc::new(|payload| crate::semantic_vlm::on_import_completed_hook(payload)),
    });
    Mutex::new(initial)
});

static RECENT_DISPATCHES: LazyLock<Mutex<Vec<JsonValue>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// 注册原生事件钩子（同 `(plugin_id, event)` 幂等覆盖，避免重复触发）。
#[allow(dead_code)]
pub fn register_event_hook(
    plugin_id: impl Into<String>,
    event: impl Into<String>,
    description: impl Into<String>,
    handler: NativeHookHandler,
) {
    let plugin_id = plugin_id.into();
    let event = event.into();
    let description = description.into();
    let mut guard = EVENT_HOOKS.lock();
    if let Some(existing) = guard
        .iter_mut()
        .find(|h| h.plugin_id == plugin_id && h.event == event)
    {
        existing.description = description;
        existing.handler = handler;
    } else {
        guard.push(RegisteredHook {
            plugin_id,
            event,
            description,
            handler,
        });
    }
}

/// 卸载指定插件在指定事件上的钩子（主要用于测试隔离）。
#[cfg(test)]
#[allow(dead_code)]
pub fn unregister_event_hook(plugin_id: &str, event: &str) {
    EVENT_HOOKS
        .lock()
        .retain(|h| !(h.plugin_id == plugin_id && h.event == event));
}

/// 向所有已启用且订阅该事件的插件派发事件钩子，返回各插件执行摘要。
pub fn dispatch_event_hook(event: &str, payload: &JsonValue) -> JsonValue {
    let targets: Vec<(String, NativeHookHandler)> = {
        let guard = EVENT_HOOKS.lock();
        guard
            .iter()
            .filter(|h| h.event == event)
            .map(|h| (h.plugin_id.clone(), Arc::clone(&h.handler)))
            .collect()
    };

    let mut results = Vec::with_capacity(targets.len());
    let mut handled_count = 0usize;

    for (plugin_id, handler) in targets {
        if !is_plugin_enabled(&plugin_id) {
            results.push(json!({
                "pluginId": plugin_id,
                "handled": false,
                "skippedReason": "plugin_disabled",
            }));
            continue;
        }
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(payload)));
        match res {
            Ok(mut val) => {
                let handled = val
                    .get("handled")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                if handled {
                    handled_count += 1;
                }
                if let Some(obj) = val.as_object_mut() {
                    obj.entry("pluginId".to_owned())
                        .or_insert_with(|| JsonValue::from(plugin_id.clone()));
                }
                results.push(val);
            }
            Err(_) => {
                results.push(json!({
                    "pluginId": plugin_id,
                    "handled": false,
                    "error": "事件钩子处理器发生内部异常",
                }));
            }
        }
    }

    let summary = json!({
        "ok": true,
        "event": event,
        "subscribers": results.len(),
        "handledCount": handled_count,
        "results": results,
    });

    {
        let mut recent = RECENT_DISPATCHES.lock();
        if recent.len() >= MAX_RECENT_DISPATCHES {
            let overflow = recent.len() + 1 - MAX_RECENT_DISPATCHES;
            recent.drain(0..overflow);
        }
        recent.push(summary.clone());
    }

    summary
}

/// 便捷派发 `import.completed` 钩子。
pub fn dispatch_import_completed(payload: &ImportCompletedPayload) -> JsonValue {
    dispatch_event_hook(EVENT_IMPORT_COMPLETED, &payload.to_json_value())
}

/// 列出当前已注册的事件钩子清单及各插件启用态。
pub fn registered_event_hooks_json() -> JsonValue {
    let hooks: Vec<JsonValue> = {
        let guard = EVENT_HOOKS.lock();
        guard
            .iter()
            .map(|h| {
                json!({
                    "pluginId": h.plugin_id,
                    "event": h.event,
                    "description": h.description,
                    "enabled": is_plugin_enabled(&h.plugin_id),
                })
            })
            .collect()
    };
    json!({
        "ok": true,
        "hooks": hooks,
    })
}

/// 返回最近派发的事件钩子记录（供诊断与测试校验）。
#[allow(dead_code)]
pub fn recent_event_hook_dispatches_json() -> JsonValue {
    let entries = RECENT_DISPATCHES.lock().clone();
    json!({
        "ok": true,
        "dispatches": entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn test_custom_event_hook_registration_and_dispatch() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let plugin_id = crate::semantic_vlm::SEMANTIC_PLUGIN_ID;
        let disabled_id = "com.pitta.test.uninstalled-hook";
        let event_name = "test.import.completed";

        register_event_hook(
            plugin_id,
            event_name,
            "自定义测试钩子",
            Arc::new(move |payload| {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                json!({
                    "handled": true,
                    "count": payload.get("importedCount").and_then(JsonValue::as_u64).unwrap_or(0),
                })
            }),
        );
        register_event_hook(
            disabled_id,
            event_name,
            "未安装插件钩子（应被跳过）",
            Arc::new(|_| json!({ "handled": true })),
        );

        let res = dispatch_event_hook(event_name, &json!({ "importedCount": 3 }));
        assert_eq!(res["ok"], true);
        assert_eq!(res["subscribers"], 2);
        assert_eq!(res["handledCount"], 1);
        assert_eq!(res["results"][0]["count"], 3);
        assert_eq!(res["results"][1]["skippedReason"], "plugin_disabled");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        unregister_event_hook(plugin_id, event_name);
        unregister_event_hook(disabled_id, event_name);
        let res2 = dispatch_event_hook(event_name, &json!({ "importedCount": 3 }));
        assert_eq!(res2["subscribers"], 0);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
