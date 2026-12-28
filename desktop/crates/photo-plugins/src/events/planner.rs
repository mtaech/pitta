//! `event.hook` 与 `automation.trigger` 扩展点的纯插件逻辑：事件载荷、模板渲染与绑定匹配。

use std::collections::BTreeMap;

use photo_plugin::{EffectiveCapabilities, ExtensionBinding, ExtensionPointId};

/// 目录扫描完成事件名（`event.hook` 的 `event` 参数取值）。
pub const EVENT_SCAN_COMPLETED: &str = "scan.completed";
/// 批量物种识别完成事件名。
pub const EVENT_RECOGNITION_COMPLETED: &str = "recognition.completed";
/// 导入批次完成事件名。
pub const EVENT_IMPORT_COMPLETED: &str = "import.completed";
/// 启动自动化动作的规范事件名（用于消息模板插值）与 `on` 别名集合。
pub const EVENT_STARTUP: &str = "startup";
pub const STARTUP_AUTOMATION_ON_ALIASES: &[&str] = &["startup", "app_start", "app.startup"];

/// 内置事件驱动名：写入状态栏。
pub const DRIVER_BUILTIN_NOTIFY: &str = "builtin_notify";
/// 内置事件驱动名：写入 tracing 日志。
pub const DRIVER_BUILTIN_LOG: &str = "builtin_log";

/// 宿主事件载荷（事件名 + 字符串参数，参数可用于消息模板 `{key}` 插值）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginEvent {
    pub name: String,
    pub params: BTreeMap<String, String>,
}

impl PluginEvent {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            params: BTreeMap::new(),
        }
    }

    pub fn with_param(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.params.insert(key.into(), value.into());
        self
    }

    /// `scan.completed`：参数 `folder` / `count` / `recursive`。
    pub fn scan_completed(folder: &str, count: usize, recursive: bool) -> Self {
        Self::new(EVENT_SCAN_COMPLETED)
            .with_param("folder", folder)
            .with_param("count", count.to_string())
            .with_param("recursive", recursive.to_string())
    }

    /// `recognition.completed`：参数 `done` / `total` / `skipped_protected` / `cancelled`。
    pub fn recognition_completed(
        done: u32,
        total: u32,
        skipped_protected: u32,
        cancelled: bool,
    ) -> Self {
        Self::new(EVENT_RECOGNITION_COMPLETED)
            .with_param("done", done.to_string())
            .with_param("total", total.to_string())
            .with_param("skipped_protected", skipped_protected.to_string())
            .with_param("cancelled", cancelled.to_string())
    }

    /// `import.completed`：参数 `mode` / `succeeded` / `skipped` / `failed` / `cancelled`。
    pub fn import_completed(
        mode: &str,
        succeeded: usize,
        skipped: usize,
        failed: usize,
        cancelled: bool,
    ) -> Self {
        Self::new(EVENT_IMPORT_COMPLETED)
            .with_param("mode", mode)
            .with_param("succeeded", succeeded.to_string())
            .with_param("skipped", skipped.to_string())
            .with_param("failed", failed.to_string())
            .with_param("cancelled", cancelled.to_string())
    }

    /// 启动自动化动作载荷（无额外参数）。
    pub fn startup() -> Self {
        Self::new(EVENT_STARTUP)
    }
}

/// 事件/自动化动作的宿主交付方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginEventDelivery {
    /// 写入状态栏消息。
    Notify { message: String },
    /// 写入 tracing 日志。
    Log { message: String },
}

/// 触发来源（用于日志与测试断言）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginActionSource {
    EventHook,
    AutomationTrigger,
}

/// 一次已解析的插件事件/自动化动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPluginAction {
    pub plugin_id: String,
    pub plugin_name: String,
    pub event_name: String,
    pub source: PluginActionSource,
    pub delivery: PluginEventDelivery,
}

/// 判断 `automation.trigger` 的 `on` 是否表示启动时机。
pub fn is_startup_automation_on(raw: &str) -> bool {
    STARTUP_AUTOMATION_ON_ALIASES.contains(&raw.trim())
}

/// 判断 `automation.trigger` 的 `on` 是否匹配给定事件名（启动别名不参与事件匹配）。
pub fn automation_on_matches_event(on: &str, event_name: &str) -> bool {
    let on = on.trim();
    !is_startup_automation_on(on) && on == event_name.trim()
}

/// 渲染事件消息：缺省或空白模板回退插件名；支持 `{plugin}`、`{event}` 与载荷参数 `{key}`。
pub fn render_plugin_event_message(
    template: Option<&str>,
    plugin_name: &str,
    event: &PluginEvent,
) -> String {
    let Some(template) = template.map(str::trim).filter(|s| !s.is_empty()) else {
        return plugin_name.to_string();
    };
    let mut rendered = template
        .replace("{plugin}", plugin_name)
        .replace("{event}", &event.name);
    for (key, value) in &event.params {
        rendered = rendered.replace(&format!("{{{key}}}"), value);
    }
    rendered
}

fn plan_driver_delivery(
    driver: Option<&str>,
    message: Option<&str>,
    plugin_name: &str,
    event: &PluginEvent,
) -> Option<PluginEventDelivery> {
    let driver = driver.map(str::trim).unwrap_or("");
    let text = render_plugin_event_message(message, plugin_name, event);
    match driver {
        DRIVER_BUILTIN_NOTIFY => Some(PluginEventDelivery::Notify { message: text }),
        DRIVER_BUILTIN_LOG => Some(PluginEventDelivery::Log { message: text }),
        _ => None,
    }
}

/// 解析单个 `event.hook` 绑定在给定事件上的动作；事件名不匹配或驱动未知时返回 `None`。
pub fn plan_event_hook_action(
    binding: &ExtensionBinding,
    event: &PluginEvent,
) -> Option<PlannedPluginAction> {
    let hook_event = binding.decl.get_str("event")?.trim();
    if hook_event != event.name.trim() {
        return None;
    }
    let delivery = plan_driver_delivery(
        binding.decl.driver.as_deref(),
        binding.decl.get_str("message"),
        &binding.plugin_name,
        event,
    )?;
    Some(PlannedPluginAction {
        plugin_id: binding.plugin_id.clone(),
        plugin_name: binding.plugin_name.clone(),
        event_name: event.name.clone(),
        source: PluginActionSource::EventHook,
        delivery,
    })
}

/// 解析单个 `automation.trigger` 绑定在给定事件上的动作（`on` 必须等于事件名）。
pub fn plan_automation_event_action(
    binding: &ExtensionBinding,
    event: &PluginEvent,
) -> Option<PlannedPluginAction> {
    let on = binding.decl.get_str("on")?;
    if !automation_on_matches_event(on, &event.name) {
        return None;
    }
    let delivery = plan_driver_delivery(
        binding.decl.driver.as_deref(),
        binding.decl.get_str("message"),
        &binding.plugin_name,
        event,
    )?;
    Some(PlannedPluginAction {
        plugin_id: binding.plugin_id.clone(),
        plugin_name: binding.plugin_name.clone(),
        event_name: event.name.clone(),
        source: PluginActionSource::AutomationTrigger,
        delivery,
    })
}

/// 解析单个 `automation.trigger` 绑定在启动时机的动作。
pub fn plan_startup_automation_action(binding: &ExtensionBinding) -> Option<PlannedPluginAction> {
    let on = binding.decl.get_str("on")?;
    if !is_startup_automation_on(on) {
        return None;
    }
    let event = PluginEvent::startup();
    let delivery = plan_driver_delivery(
        binding.decl.driver.as_deref(),
        binding.decl.get_str("message"),
        &binding.plugin_name,
        &event,
    )?;
    Some(PlannedPluginAction {
        plugin_id: binding.plugin_id.clone(),
        plugin_name: binding.plugin_name.clone(),
        event_name: event.name,
        source: PluginActionSource::AutomationTrigger,
        delivery,
    })
}

/// 汇总给定宿主事件应触发的全部动作（`event.hook` + 事件型 `automation.trigger`）。
pub fn plan_event_dispatch(
    caps: &EffectiveCapabilities,
    event: &PluginEvent,
) -> Vec<PlannedPluginAction> {
    let mut actions = Vec::new();
    for binding in caps.bindings_for(ExtensionPointId::EventHook) {
        if let Some(action) = plan_event_hook_action(binding, event) {
            actions.push(action);
        }
    }
    for binding in caps.bindings_for(ExtensionPointId::AutomationTrigger) {
        if let Some(action) = plan_automation_event_action(binding, event) {
            actions.push(action);
        }
    }
    actions
}

/// 汇总启动时机应触发的全部 `automation.trigger` 动作。
pub fn plan_startup_dispatch(caps: &EffectiveCapabilities) -> Vec<PlannedPluginAction> {
    caps.bindings_for(ExtensionPointId::AutomationTrigger)
        .into_iter()
        .filter_map(plan_startup_automation_action)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(
        plugin_id: &str,
        plugin_name: &str,
        point: &str,
        driver: &str,
        extra: &str,
    ) -> ExtensionBinding {
        let json = format!(r#"{{"point":"{point}","driver":"{driver}"{extra}}}"#);
        let decl: photo_plugin::ExtensionDecl = serde_json::from_str(&json).unwrap();
        ExtensionBinding {
            plugin_id: plugin_id.to_string(),
            plugin_name: plugin_name.to_string(),
            decl,
            process: None,
            install_dir: None,
        }
    }

    fn caps(bindings: Vec<ExtensionBinding>) -> EffectiveCapabilities {
        let mut caps = EffectiveCapabilities::default();
        caps.bindings = bindings;
        caps
    }

    #[test]
    fn test_event_hook_matching_and_driver_actions() {
        let caps = caps(vec![
            binding(
                "plugin.notify",
                "扫描通知插件",
                "event.hook",
                "builtin_notify",
                ",\"event\":\"scan.completed\",\"message\":\"扫描完成 {count} 张（{plugin}）\"",
            ),
            binding(
                "plugin.default",
                "默认文案插件",
                "event.hook",
                "builtin_notify",
                ",\"event\":\"scan.completed\"",
            ),
            binding(
                "plugin.log",
                "日志插件",
                "event.hook",
                "builtin_log",
                ",\"event\":\"scan.completed\",\"message\":\"记录 {folder}\"",
            ),
            binding(
                "plugin.unknown",
                "未知驱动插件",
                "event.hook",
                "unknown_driver",
                ",\"event\":\"scan.completed\"",
            ),
            binding(
                "plugin.other",
                "其他事件插件",
                "event.hook",
                "builtin_notify",
                ",\"event\":\"recognition.completed\"",
            ),
            binding(
                "plugin.auto",
                "自动化插件",
                "automation.trigger",
                "builtin_notify",
                ",\"on\":\"scan.completed\",\"message\":\"{event} 自动化：{count}\"",
            ),
            binding(
                "plugin.startup",
                "启动插件",
                "automation.trigger",
                "builtin_notify",
                ",\"on\":\"startup\",\"message\":\"已启动\"",
            ),
        ]);
        let event = PluginEvent::scan_completed("/photos", 3, true);
        let actions = plan_event_dispatch(&caps, &event);
        assert_eq!(actions.len(), 4, "未知驱动/其他事件/启动自动化不应命中");
        assert_eq!(actions[0].plugin_id, "plugin.notify");
        assert_eq!(actions[0].source, PluginActionSource::EventHook);
        assert_eq!(
            actions[0].delivery,
            PluginEventDelivery::Notify {
                message: "扫描完成 3 张（扫描通知插件）".into()
            }
        );
        assert_eq!(actions[1].plugin_id, "plugin.default");
        assert_eq!(
            actions[1].delivery,
            PluginEventDelivery::Notify {
                message: "默认文案插件".into()
            }
        );
        assert_eq!(actions[2].plugin_id, "plugin.log");
        assert_eq!(
            actions[2].delivery,
            PluginEventDelivery::Log {
                message: "记录 /photos".into()
            }
        );
        assert_eq!(actions[3].plugin_id, "plugin.auto");
        assert_eq!(actions[3].source, PluginActionSource::AutomationTrigger);
        assert_eq!(
            actions[3].delivery,
            PluginEventDelivery::Notify {
                message: "scan.completed 自动化：3".into()
            }
        );
    }

    #[test]
    fn test_automation_startup_aliases_and_event_mapping() {
        let caps = caps(vec![
            binding(
                "plugin.s1",
                "启动甲",
                "automation.trigger",
                "builtin_notify",
                ",\"on\":\"startup\"",
            ),
            binding(
                "plugin.s2",
                "启动乙",
                "automation.trigger",
                "builtin_log",
                ",\"on\":\"app_start\",\"message\":\"{plugin} 启动了\"",
            ),
            binding(
                "plugin.s3",
                "启动丙",
                "automation.trigger",
                "builtin_notify",
                ",\"on\":\"app.startup\",\"message\":\"{event} 完成\"",
            ),
            binding(
                "plugin.ev",
                "事件插件",
                "automation.trigger",
                "builtin_notify",
                ",\"on\":\"recognition.completed\",\"message\":\"识别 {done}/{total}\"",
            ),
            binding(
                "plugin.unknown",
                "未知驱动",
                "automation.trigger",
                "unknown_driver",
                ",\"on\":\"startup\"",
            ),
        ]);
        let startup_actions = plan_startup_dispatch(&caps);
        assert_eq!(startup_actions.len(), 3);
        assert!(
            startup_actions
                .iter()
                .all(|a| a.event_name == EVENT_STARTUP)
        );
        assert_eq!(
            startup_actions[0].delivery,
            PluginEventDelivery::Notify {
                message: "启动甲".into()
            }
        );
        assert_eq!(
            startup_actions[1].delivery,
            PluginEventDelivery::Log {
                message: "启动乙 启动了".into()
            }
        );
        assert_eq!(
            startup_actions[2].delivery,
            PluginEventDelivery::Notify {
                message: "startup 完成".into()
            }
        );
        assert!(!automation_on_matches_event(
            "startup",
            EVENT_RECOGNITION_COMPLETED
        ));
        let event = PluginEvent::recognition_completed(4, 5, 1, false);
        let event_actions = plan_event_dispatch(&caps, &event);
        assert_eq!(event_actions.len(), 1);
        assert_eq!(event_actions[0].plugin_id, "plugin.ev");
        assert_eq!(
            event_actions[0].delivery,
            PluginEventDelivery::Notify {
                message: "识别 4/5".into()
            }
        );
    }

    #[test]
    fn test_plugin_event_payload_and_message_rendering() {
        let import = PluginEvent::import_completed("copy", 2, 1, 0, false);
        assert_eq!(import.name, EVENT_IMPORT_COMPLETED);
        assert_eq!(import.params.get("mode").map(String::as_str), Some("copy"));
        assert_eq!(
            import.params.get("succeeded").map(String::as_str),
            Some("2")
        );
        assert_eq!(import.params.get("skipped").map(String::as_str), Some("1"));
        assert_eq!(import.params.get("failed").map(String::as_str), Some("0"));
        assert_eq!(
            import.params.get("cancelled").map(String::as_str),
            Some("false")
        );

        assert_eq!(
            render_plugin_event_message(None, "插件甲", &import),
            "插件甲"
        );
        assert_eq!(
            render_plugin_event_message(Some("  "), "插件甲", &import),
            "插件甲"
        );
        assert_eq!(
            render_plugin_event_message(
                Some("{plugin} {event} {mode} {succeeded} {missing}"),
                "插件甲",
                &import
            ),
            "插件甲 import.completed copy 2 {missing}"
        );
        assert_eq!(
            render_plugin_event_message(Some("直接文案"), "插件甲", &import),
            "直接文案"
        );
    }
}
