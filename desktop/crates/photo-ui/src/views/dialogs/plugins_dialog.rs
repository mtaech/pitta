//! 插件管理工作台模态框（`ActiveDialog::Plugins`，对应 ADR 0012 §插件管理页设计）。
//!
//! 视觉与结构规范：
//! - 自适应双栏居中模态框 `w = min(1040, vw - 64)`、`h = min(640, vh - 64)`；
//! - 严格分离 44px 顶栏 / 38px 筛选栏 / 36px 左对齐动作栏 + 自适应左列表 / 吸顶右详情；
//! - 全界面 `0.5px` 发丝边框（`BORDER_WIDTH`）、三档字号（14 / 13 / 12px）、同心圆角、
//!   严禁中点 `·` 分隔符与卡片左边缘彩色线条；
//! - 全色走 `cx.theme()` 与 `theme::semantic_colors(cx)`，兼顾深色暗房与浅色宣纸主题。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use gpui_kit::assets::IconName;
use gpui_kit::base::Popover;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::{Progress, ProgressCircle};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, ClickEvent, Context, Entity, Hsla, IntoElement, MouseButton,
    SharedString, TestSupportExt as _, Window, div, prelude::*, px,
};
use photo_config::BirdingWorkflowMode;
use photo_plugin::{
    InstalledPlugin, PluginManifest, PluginPermission, PluginState, RemotePlugin, ResolvedRelease,
    builtin_bundles, builtin_default_registry,
};

use crate::state::engine_ops::defer_entity_action;
use crate::state::engine_ops::plugins::{
    PendingConfirmKind, PluginDetailTab, PluginDownloadTask, PluginsDialogTab,
    install_plugin_from_path, pick_local_plugin_archive_async, refresh_remote_registry,
    release_all_inference_memory, rollback_plugin, set_birding_workflow_mode, start_bundle_install,
    start_plugin_download, toggle_plugin_enabled, uninstall_plugin, update_all_compatible,
    verify_plugin,
};
use crate::state::{ActiveDialog, AppState};
use crate::theme::{BORDER_WIDTH, overlay_shadow, semantic_colors};
use crate::views::plugin_ui::{ensure_plugin_settings_inputs, render_plugin_settings_form};
use crate::views::scroll_area::scroll_area_v;

/// 分段控制器内部滑块圆角（外轨 `radius = 4px`，内边距 `2px` 对应同心内角 `2px`）。
const SEG_INNER_RADIUS: f32 = 2.0;

/// 下拉菜单行圆角（外框 `radius_lg = 6px`，内边距 `3px` 对应同心内角 `3px`）。
const MENU_INNER_RADIUS: f32 = 3.0;

const CATEGORY_OPTIONS: &[(Option<&str>, &str)] = &[
    (None, "全部类别"),
    (Some("recognition"), "识别"),
    (Some("tagging"), "标签"),
    (Some("enhance"), "增强"),
    (Some("taxonomy"), "名录"),
    (Some("culling"), "选片"),
    (Some("interop"), "协同"),
    (Some("studio"), "工坊"),
    (Some("view"), "视图"),
    (Some("sync"), "同步"),
];

const STATUS_OPTIONS: &[(Option<&str>, &str)] = &[
    (None, "全部状态"),
    (Some("enabled"), "已启用"),
    (Some("disabled"), "已禁用"),
    (Some("outdated"), "可更新"),
    (Some("incompatible"), "不兼容"),
    (Some("faulted"), "已熔断"),
];

/// 统一读取插件熔断原因：同时覆盖注册表静态熔断与运行时 UI/进程渲染熔断。
fn effective_fault_reason<'a>(plugin: &'a InstalledPlugin, state: &'a AppState) -> Option<&'a str> {
    plugin
        .faulted_reason()
        .or_else(|| state.plugin_runtime.faulted_reason(&plugin.manifest.id))
}

fn category_display_name(cat: &str) -> &str {
    match cat {
        "recognition" => "识别",
        "tagging" => "标签",
        "enhance" => "增强",
        "taxonomy" => "名录",
        "culling" => "选片",
        "interop" => "协同",
        "studio" => "工坊",
        "view" => "视图",
        "sync" => "同步",
        other => other,
    }
}

fn category_icon(cat: &str) -> IconName {
    match cat {
        "recognition" => IconName::Sparkles,
        "tagging" => IconName::Scan,
        "enhance" => IconName::SlidersHorizontal,
        "taxonomy" => IconName::BookOpen,
        "culling" => IconName::Star,
        "interop" => IconName::ExternalLink,
        "studio" => IconName::Frame,
        "view" => IconName::LayoutGrid,
        "sync" => IconName::RefreshCw,
        _ => IconName::Blocks,
    }
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes == 0 {
        return "0 MiB".to_string();
    }
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if mib >= 1024.0 {
        format!("{:.2} GB", mib / 1024.0)
    } else if mib >= 1.0 {
        format!("{:.1} MiB", mib)
    } else {
        format!("{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
    }
}

fn close_plugins_dialog(
    state: &mut AppState,
    window: Option<&mut Window>,
    cx: &mut Context<AppState>,
) {
    if state.active_dialog == Some(ActiveDialog::Plugins) {
        state.active_dialog = None;
    }
    if let (Some(win), Some(focus)) = (window, state.focus_handle.clone()) {
        win.on_next_frame(move |w, cx| focus.focus(w, cx));
    } else {
        state.pending_focus_root = true;
    }
    cx.notify();
}

fn ensure_plugins_inputs(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) {
    if state.plugins_ui.search_input.is_none() {
        let initial = state.plugins_ui.search_query.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial)
                .placeholder("搜索插件名称或扩展点")
        });
        let sub = cx.subscribe(&input, |this, entity, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let next = entity.read(cx).value().to_string();
                if this.plugins_ui.search_query != next {
                    this.plugins_ui.search_query = next;
                    cx.notify();
                }
            }
        });
        state.plugins_ui.search_input = Some(input);
        state.plugins_ui._search_sub = Some(sub);
    }

    if state.plugins_ui.pending_focus_search {
        state.plugins_ui.pending_focus_search = false;
        if let Some(input) = state.plugins_ui.search_input.clone() {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    if state.plugins_ui.repo_editor_open && state.plugins_ui.repo_input.is_none() {
        let joined = state.app_config.plugins.repositories.join(", ");
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(joined)
                .placeholder("输入 registry.json 地址，多源以逗号分隔，留空使用官方源")
        });
        state.plugins_ui.repo_input = Some(input);
    }
}

struct ParsedQuery<'a> {
    only_outdated: bool,
    only_incompatible: bool,
    only_faulted: bool,
    terms: Vec<&'a str>,
}

fn parse_search_query(raw: &str) -> ParsedQuery<'_> {
    let mut pq = ParsedQuery {
        only_outdated: false,
        only_incompatible: false,
        only_faulted: false,
        terms: Vec::new(),
    };
    for tok in raw.split_whitespace() {
        match tok {
            "/outdated" => pq.only_outdated = true,
            "/incompatible" => pq.only_incompatible = true,
            "/faulted" => pq.only_faulted = true,
            other => pq.terms.push(other),
        }
    }
    pq
}

fn manifest_matches_terms(manifest: &PluginManifest, terms: &[&str]) -> bool {
    if terms.is_empty() {
        return true;
    }
    terms.iter().all(|term| {
        let q = term.to_lowercase();
        manifest.id.to_lowercase().contains(&q)
            || manifest.name.to_lowercase().contains(&q)
            || manifest
                .summary
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(&q))
            || manifest
                .vendor
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(&q))
            || manifest.extensions.iter().any(|ext| {
                ext.point.as_str().to_lowercase().contains(&q)
                    || ext.point.display_name().to_lowercase().contains(&q)
            })
    })
}

fn remote_matches_terms(plugin: &RemotePlugin, terms: &[&str]) -> bool {
    if terms.is_empty() {
        return true;
    }
    terms.iter().all(|term| {
        let q = term.to_lowercase();
        plugin.id.to_lowercase().contains(&q)
            || plugin.name.to_lowercase().contains(&q)
            || plugin
                .summary
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(&q))
            || plugin
                .vendor
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(&q))
    })
}

fn has_compatible_update(
    installed: &InstalledPlugin,
    resolved_map: &HashMap<String, ResolvedRelease>,
) -> Option<ResolvedRelease> {
    let resolved = resolved_map.get(&installed.manifest.id)?;
    if matches!(installed.state, PluginState::Incompatible { .. }) {
        return Some(resolved.clone());
    }
    let remote_v = semver::Version::parse(resolved.release.version.trim()).ok()?;
    let local_v = installed.manifest.parsed_version().ok()?;
    (remote_v > local_v).then(|| resolved.clone())
}

fn matches_installed_filters(
    plugin: &InstalledPlugin,
    state: &AppState,
    pq: &ParsedQuery<'_>,
    category_filter: Option<&str>,
    status_filter: Option<&str>,
    resolved_map: &HashMap<String, ResolvedRelease>,
) -> bool {
    let is_faulted = effective_fault_reason(plugin, state).is_some();
    if pq.only_incompatible && !matches!(plugin.state, PluginState::Incompatible { .. }) {
        return false;
    }
    if pq.only_faulted && !is_faulted {
        return false;
    }
    let has_update = has_compatible_update(plugin, resolved_map).is_some();
    if pq.only_outdated && !has_update {
        return false;
    }

    if let Some(cat) = category_filter
        && plugin.manifest.category != cat
    {
        return false;
    }

    if let Some(st) = status_filter {
        let ok = match st {
            "enabled" => matches!(plugin.state, PluginState::Enabled) && !is_faulted,
            "disabled" => matches!(plugin.state, PluginState::Disabled),
            "outdated" => has_update,
            "incompatible" => matches!(plugin.state, PluginState::Incompatible { .. }),
            "faulted" => is_faulted,
            _ => true,
        };
        if !ok {
            return false;
        }
    }

    manifest_matches_terms(&plugin.manifest, &pq.terms)
}

/// 0.5px 竖向发丝分割线（替代中点分隔符）。
fn hairline_v(height: f32, border: Hsla) -> gpui_kit::Div {
    div()
        .w(BORDER_WIDTH)
        .h(px(height))
        .flex_shrink_0()
        .bg(border)
}

/// 常规分类与属性中性标签（0.5px 发丝框，低干扰表面）。
fn neutral_tag(label: &str, cx: &App) -> AnyElement {
    let t = cx.theme();
    div()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.))
        .rounded(t.radius)
        .bg(t.muted.opacity(0.55))
        .border(BORDER_WIDTH)
        .border_color(t.border.opacity(0.75))
        .text_xs()
        .text_color(t.muted_foreground)
        .child(label.to_string())
        .into_any_element()
}

/// 语义状态徽章（仅用于状态、风险、合规或高敏感权限）。
fn status_badge(label: impl Into<SharedString>, color: Hsla, cx: &App) -> AnyElement {
    let radius = cx.theme().radius;
    div()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.))
        .rounded(radius)
        .bg(color.opacity(0.12))
        .border(BORDER_WIDTH)
        .border_color(color.opacity(0.42))
        .text_xs()
        .font_medium()
        .text_color(color)
        .child(label.into())
        .into_any_element()
}

/// 右栏统一内嵌分组盒（0.5px 发丝框，次级表面，行间以 0.5px 内线分割）。
fn inset_group_box(cx: &App) -> gpui_kit::Div {
    let t = cx.theme();
    v_flex()
        .w_full()
        .rounded(t.radius)
        .bg(t.sidebar)
        .border(BORDER_WIDTH)
        .border_color(t.border.opacity(0.8))
        .overflow_hidden()
}

/// 右栏详情区块标题行（13px `font_semibold` + 可选等宽弱灰计数 + 右侧补充或操作）。
fn detail_section_header(
    title: impl Into<SharedString>,
    count: Option<usize>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_semibold()
                        .text_color(t.foreground)
                        .child(title.into()),
                )
                .when_some(count, |row, n| {
                    row.child(
                        div()
                            .font_family(t.mono_font_family.clone())
                            .text_xs()
                            .text_color(t.muted_foreground)
                            .child(format!("{n}")),
                    )
                }),
        )
        .when_some(trailing, |row, right| {
            row.child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .child(right),
            )
        })
        .into_any_element()
}

/// 渲染插件管理主模态框。
pub fn render_plugins_dialog(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> impl IntoElement + use<> {
    ensure_plugins_inputs(state, window, cx);

    let vp = window.viewport_size();
    let modal_w = (f32::from(vp.width) - 64.0).clamp(320.0, 1040.0);
    let modal_h = (f32::from(vp.height) - 64.0).clamp(320.0, 640.0);
    let left_w = (modal_w * 0.37).clamp(240.0, 380.0);

    let (
        overlay,
        popover,
        sidebar,
        list_head,
        tab_bar,
        border,
        fg,
        muted,
        primary,
        selection,
        hover_bg,
        radius,
        radius_lg,
        mono,
    ) = {
        let t = cx.theme();
        (
            t.overlay,
            t.popover,
            t.sidebar,
            t.list_head,
            t.tab_bar,
            t.border,
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.selection,
            t.accent,
            t.radius,
            t.radius_lg,
            t.mono_font_family.clone(),
        )
    };
    let sem = semantic_colors(cx);
    let app_entity = cx.entity().clone();

    let resolutions = state
        .plugin_manager
        .resolve_remote_registry(&state.plugins_ui.remote_registry);
    let resolved_map: HashMap<String, ResolvedRelease> = resolutions
        .iter()
        .filter_map(|r| {
            r.resolved
                .as_ref()
                .map(|rel| (r.plugin_id.clone(), rel.clone()))
        })
        .collect();
    let remote_incompat_map: HashMap<String, String> = resolutions
        .iter()
        .filter_map(|r| {
            r.incompatible_reason
                .as_ref()
                .map(|reason| (r.plugin_id.clone(), reason.clone()))
        })
        .collect();

    let total_installed = state.plugin_manager.registry.plugins.len();
    let enabled_installed = state
        .plugin_manager
        .registry
        .plugins
        .values()
        .filter(|p| p.is_enabled())
        .count();
    let alert_stats = state.plugin_alert_stats_with_resolved(&resolved_map);
    let update_count = alert_stats.update_count;
    let incompatible_count = alert_stats.incompatible_count;
    let faulted_count = alert_stats.faulted_count;
    let ram_est_mb = state.plugin_manager.total_estimated_ram_mb();

    let query_text = state.plugins_ui.search_query.clone();
    let pq = parse_search_query(&query_text);
    let category_filter = state.plugins_ui.category_filter.clone();
    let status_filter = state.plugins_ui.status_filter.clone();
    let has_active_filter =
        !query_text.trim().is_empty() || category_filter.is_some() || status_filter.is_some();

    let mut installed_items: Vec<&InstalledPlugin> = state
        .plugin_manager
        .registry
        .all()
        .into_iter()
        .filter(|p| {
            matches_installed_filters(
                p,
                state,
                &pq,
                category_filter.as_deref(),
                status_filter.as_deref(),
                &resolved_map,
            )
        })
        .collect();
    installed_items.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));

    let total_remote = state.plugins_ui.remote_registry.plugins.len();
    let remote_items: Vec<&RemotePlugin> = state
        .plugins_ui
        .remote_registry
        .plugins
        .iter()
        .filter(|rp| {
            if let Some(cat) = category_filter.as_deref()
                && rp.category != cat
            {
                return false;
            }
            if let Some(st) = status_filter.as_deref() {
                let inst = state.plugin_manager.registry.get(&rp.id);
                let ok = match st {
                    "enabled" => inst.is_some_and(|p| {
                        p.is_enabled() && effective_fault_reason(p, state).is_none()
                    }),
                    "disabled" => inst.is_some_and(|p| matches!(p.state, PluginState::Disabled)),
                    "outdated" => {
                        inst.is_some_and(|p| has_compatible_update(p, &resolved_map).is_some())
                    }
                    "incompatible" => {
                        inst.is_some_and(|p| matches!(p.state, PluginState::Incompatible { .. }))
                    }
                    "faulted" => inst.is_some_and(|p| effective_fault_reason(p, state).is_some()),
                    _ => true,
                };
                if !ok {
                    return false;
                }
            }
            remote_matches_terms(rp, &pq.terms)
        })
        .collect();

    // 确定当前右侧详情页要展示的选中插件 ID
    let effective_selected_id: Option<String> = state
        .plugins_ui
        .selected_id
        .clone()
        .filter(|id| {
            state.plugin_manager.registry.get(id).is_some()
                || state
                    .plugins_ui
                    .remote_registry
                    .plugins
                    .iter()
                    .any(|rp| &rp.id == id)
        })
        .or_else(|| match state.plugins_ui.tab {
            PluginsDialogTab::Marketplace => remote_items.first().map(|p| p.id.clone()),
            PluginsDialogTab::Installed => installed_items.first().map(|p| p.manifest.id.clone()),
        });

    // 首屏默认选中项可能尚未写入 selected_id；补一次设置表单输入框初始化，避免首帧抖动为静态文本。
    if let Some(pid) = effective_selected_id.as_deref()
        && let Some(plugin) = state.plugin_manager.registry.get(pid).cloned()
    {
        ensure_plugin_settings_inputs(
            &plugin.manifest.id,
            &plugin.manifest.settings_schema,
            state,
            window,
            cx,
        );
    }

    let active_tab = state.plugins_ui.tab;
    let active_detail_tab = state.plugins_ui.detail_tab;
    let workflow_mode = state.app_config.plugins.birding_workflow;
    let has_search_text = !query_text.is_empty();

    let shown_installed = installed_items.len();
    let count_summary = match active_tab {
        PluginsDialogTab::Marketplace => {
            if has_active_filter {
                format!("{} / {total_remote} 项", remote_items.len())
            } else {
                format!("共 {total_remote} 项")
            }
        }
        PluginsDialogTab::Installed => {
            if has_active_filter {
                format!("{shown_installed} / {total_installed} 项")
            } else {
                format!("已启用 {enabled_installed} / {total_installed}")
            }
        }
    };

    let cat_label = CATEGORY_OPTIONS
        .iter()
        .find(|(val, _)| *val == category_filter.as_deref())
        .map(|(_, l)| *l)
        .unwrap_or("全部类别");
    let status_label = STATUS_OPTIONS
        .iter()
        .find(|(val, _)| *val == status_filter.as_deref())
        .map(|(_, l)| *l)
        .unwrap_or("全部状态");

    // 按插件 ID 去重汇总告警计数（复用 AppState 统一口径，与左侧活动栏徽标完全一致）。
    let alert_count = alert_stats.total_alerts;
    let alert_color = if incompatible_count > 0 || faulted_count > 0 {
        sem.reject
    } else {
        sem.review
    };

    div()
        .id("plugins-modal-overlay")
        .test_support()
        .occlude()
        .absolute()
        .inset_0()
        .bg(overlay)
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                close_plugins_dialog(this, Some(window), cx);
            }),
        )
        .child(
            v_flex()
                .id("plugins-dialog")
                .test_support()
                .w(px(modal_w))
                .h(px(modal_h))
                .bg(popover)
                .rounded(radius_lg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                // ── 1. 44px 顶栏（标题 + 同心分段页签 | 内存遥测 + 关闭） ──
                .child(
                    h_flex()
                        .w_full()
                        .h(px(44.))
                        .flex_shrink_0()
                        .px_4()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .bg(sidebar)
                        .border_b(BORDER_WIDTH)
                        .border_color(border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::Blocks)
                                                .size(px(15.))
                                                .text_color(primary),
                                        )
                                        .child(
                                            div()
                                                .font_semibold()
                                                .text_size(px(14.))
                                                .text_color(fg)
                                                .child("插件管理"),
                                        ),
                                )
                                .child(hairline_v(16.0, border))
                                .child(
                                    h_flex()
                                        .h(px(28.))
                                        .p(px(2.))
                                        .gap(px(2.))
                                        .rounded(radius)
                                        .bg(tab_bar)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .items_center()
                                        .child(top_segment_tab(
                                            "plugins-tab-marketplace",
                                            "市场".into(),
                                            None,
                                            None,
                                            active_tab == PluginsDialogTab::Marketplace,
                                            cx,
                                            cx.listener(|this, _, _, cx| {
                                                this.plugins_ui.tab = PluginsDialogTab::Marketplace;
                                                cx.notify();
                                            }),
                                        ))
                                        .child(top_segment_tab(
                                            "plugins-tab-installed",
                                            "已安装".into(),
                                            Some(total_installed),
                                            (alert_count > 0).then_some((alert_count, alert_color)),
                                            active_tab == PluginsDialogTab::Installed,
                                            cx,
                                            cx.listener(|this, _, _, cx| {
                                                this.plugins_ui.tab = PluginsDialogTab::Installed;
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2p5()
                                .child(
                                    h_flex()
                                        .id("plugins-ram-pill")
                                        .h(px(24.))
                                        .px_2()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded(radius)
                                        .bg(popover)
                                        .border(BORDER_WIDTH)
                                        .border_color(border.opacity(0.75))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("已启用插件预估常驻推理内存")
                                                .build(window, cx)
                                        })
                                        .child(
                                            Icon::new(IconName::Cpu)
                                                .size(px(12.))
                                                .text_color(muted),
                                        )
                                        .child(div().text_xs().text_color(muted).child("内存"))
                                        .child(
                                            div()
                                                .font_family(mono.clone())
                                                .text_xs()
                                                .font_medium()
                                                .text_color(if ram_est_mb > 0 { fg } else { muted })
                                                .child(format!("{ram_est_mb} MB")),
                                        ),
                                )
                                .child(
                                    Button::new("plugins-dialog-x")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .tooltip("关闭 (Esc)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            close_plugins_dialog(this, Some(window), cx);
                                        })),
                                ),
                        ),
                )
                // ── 2. 38px 筛选栏（复合检索框 + 有序下拉 Popover + 统计计数） ──
                .child(
                    h_flex()
                        .w_full()
                        .h(px(38.))
                        .flex_shrink_0()
                        .px_4()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .bg(popover)
                        .border_b(BORDER_WIDTH)
                        .border_color(border.opacity(0.75))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .items_center()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .id("plugins-search-input")
                                        .test_support()
                                        .flex_1()
                                        .min_w(px(180.))
                                        .max_w(px(320.))
                                        .h(px(26.))
                                        .px_2()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded(radius)
                                        .bg(tab_bar)
                                        .border(BORDER_WIDTH)
                                        .border_color(if has_search_text {
                                            primary.opacity(0.55)
                                        } else {
                                            border
                                        })
                                        .child(
                                            Icon::new(IconName::Search).size(px(12.)).text_color(
                                                if has_search_text { primary } else { muted },
                                            ),
                                        )
                                        .when_some(
                                            state.plugins_ui.search_input.clone(),
                                            |box_el, inp| {
                                                box_el.child(
                                                    div().flex_1().min_w(px(0.)).child(
                                                        Input::new(&inp)
                                                            .appearance(false)
                                                            .small()
                                                            .w_full(),
                                                    ),
                                                )
                                            },
                                        )
                                        .when(has_search_text, |box_el| {
                                            box_el.child(
                                                div()
                                                    .id("plugins-search-clear")
                                                    .flex_shrink_0()
                                                    .w(px(16.))
                                                    .h(px(16.))
                                                    .rounded(px(3.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover_bg))
                                                    .tooltip(|window, cx| {
                                                        Tooltip::new("清空搜索").build(window, cx)
                                                    })
                                                    .child(
                                                        Icon::new(IconName::X)
                                                            .size(px(11.))
                                                            .text_color(muted),
                                                    )
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.plugins_ui.search_query.clear();
                                                            if let Some(inp) =
                                                                this.plugins_ui.search_input.clone()
                                                            {
                                                                inp.update(cx, |s, cx| {
                                                                    s.set_value("", window, cx)
                                                                });
                                                            }
                                                            cx.notify();
                                                            cx.stop_propagation();
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .child(render_category_popover(
                                    app_entity.clone(),
                                    category_filter.is_some(),
                                    cat_label,
                                    cx,
                                ))
                                .child(render_status_popover(
                                    app_entity,
                                    status_filter.is_some(),
                                    status_label,
                                    update_count,
                                    incompatible_count,
                                    faulted_count,
                                    cx,
                                ))
                                .when(has_active_filter, |row| {
                                    row.child(
                                        Button::new("plugins-filter-reset")
                                            .ghost()
                                            .xsmall()
                                            .label("重置")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.plugins_ui.search_query.clear();
                                                this.plugins_ui.category_filter = None;
                                                this.plugins_ui.status_filter = None;
                                                if let Some(inp) =
                                                    this.plugins_ui.search_input.clone()
                                                {
                                                    inp.update(cx, |s, cx| {
                                                        s.set_value("", window, cx)
                                                    });
                                                }
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(muted)
                                .child(count_summary),
                        ),
                )
                // ── 3. 36px 独立左对齐动作栏 ──
                .child(
                    h_flex()
                        .w_full()
                        .h(px(36.))
                        .flex_shrink_0()
                        .px_4()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .bg(list_head)
                        .border_b(BORDER_WIDTH)
                        .border_color(border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    Button::new("plugins-install-local")
                                        .xsmall()
                                        .secondary()
                                        .icon(IconName::FolderOpen)
                                        .label("从本地安装…")
                                        .on_click(cx.listener(|_, _, window, cx| {
                                            pick_local_plugin_archive_async(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("plugins-update-all")
                                        .xsmall()
                                        .when(update_count > 0, |b| b.primary())
                                        .when(update_count == 0, |b| b.ghost())
                                        .disabled(update_count == 0)
                                        .icon(IconName::Download)
                                        .label(if update_count > 0 {
                                            format!("全部更新 ({update_count})")
                                        } else {
                                            "全部更新".to_string()
                                        })
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            let app = cx.entity().clone();
                                            defer_entity_action(cx, app, |app, cx| {
                                                update_all_compatible(app, cx);
                                            });
                                        })),
                                )
                                .child(hairline_v(14.0, border))
                                .child(
                                    Button::new("plugins-release-memory")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Cpu)
                                        .label("释放推理内存")
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            let app = cx.entity().clone();
                                            defer_entity_action(cx, app, |app, cx| {
                                                release_all_inference_memory(app, cx);
                                            });
                                        })),
                                )
                                .child(
                                    h_flex()
                                        .id("plugins-repo-toggle")
                                        .test_support()
                                        .h(px(24.))
                                        .px_2()
                                        .gap_1()
                                        .items_center()
                                        .rounded(radius)
                                        .border(BORDER_WIDTH)
                                        .cursor_pointer()
                                        .text_xs()
                                        .when(state.plugins_ui.repo_editor_open, |d| {
                                            d.bg(selection)
                                                .border_color(primary.opacity(0.5))
                                                .text_color(primary)
                                                .font_medium()
                                        })
                                        .when(!state.plugins_ui.repo_editor_open, |d| {
                                            d.bg(border.opacity(0.0))
                                                .border_color(border.opacity(0.0))
                                                .text_color(muted)
                                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.plugins_ui.repo_editor_open =
                                                !this.plugins_ui.repo_editor_open;
                                            if this.plugins_ui.repo_editor_open {
                                                ensure_plugins_inputs(this, window, cx);
                                            }
                                            cx.notify();
                                        }))
                                        .child(
                                            Icon::new(IconName::SlidersHorizontal)
                                                .size(px(12.))
                                                .text_color(if state.plugins_ui.repo_editor_open {
                                                    primary
                                                } else {
                                                    muted
                                                }),
                                        )
                                        .child("仓库源"),
                                )
                                .child(
                                    h_flex()
                                        .id("plugins-refresh-remote")
                                        .test_support()
                                        .h(px(24.))
                                        .px_2()
                                        .gap_1()
                                        .items_center()
                                        .rounded(radius)
                                        .text_xs()
                                        .text_color(muted)
                                        .when(state.plugins_ui.remote_loading, |d| d.opacity(0.6))
                                        .when(!state.plugins_ui.remote_loading, |d| {
                                            d.cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg).text_color(fg))
                                                .on_click(cx.listener(|_, _, _, cx| {
                                                    let app = cx.entity().clone();
                                                    defer_entity_action(cx, app, |app, cx| {
                                                        refresh_remote_registry(app, cx);
                                                    });
                                                }))
                                        })
                                        .child(if state.plugins_ui.remote_loading {
                                            ProgressCircle::new("plugins-remote-spin")
                                                .xsmall()
                                                .into_any_element()
                                        } else {
                                            Icon::new(IconName::RefreshCw)
                                                .size(px(12.))
                                                .text_color(muted)
                                                .into_any_element()
                                        })
                                        .child(if state.plugins_ui.remote_loading {
                                            "刷新中"
                                        } else {
                                            "刷新列表"
                                        }),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap_2()
                                .child(div().text_xs().text_color(muted).child("工作流"))
                                .child(
                                    h_flex()
                                        .h(px(26.))
                                        .p(px(2.))
                                        .gap(px(2.))
                                        .rounded(radius)
                                        .bg(tab_bar)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .items_center()
                                        .child(workflow_segment_pill(
                                            "plugins-wf-auto",
                                            "自动",
                                            workflow_mode == BirdingWorkflowMode::Auto,
                                            BirdingWorkflowMode::Auto,
                                            cx,
                                        ))
                                        .child(workflow_segment_pill(
                                            "plugins-wf-bird",
                                            "观鸟",
                                            workflow_mode == BirdingWorkflowMode::Enabled,
                                            BirdingWorkflowMode::Enabled,
                                            cx,
                                        ))
                                        .child(workflow_segment_pill(
                                            "plugins-wf-photo",
                                            "纯摄影",
                                            workflow_mode == BirdingWorkflowMode::Disabled,
                                            BirdingWorkflowMode::Disabled,
                                            cx,
                                        )),
                                ),
                        ),
                )
                // ── 可选：仓库源编辑条 ──
                .when(state.plugins_ui.repo_editor_open, |col| {
                    col.child(render_repo_editor_strip(state, cx))
                })
                // ── 可选：宿主升级不兼容隔离横幅 ──
                .when(incompatible_count > 0, |col| {
                    col.child(render_quarantine_banner(
                        incompatible_count,
                        update_count,
                        cx,
                    ))
                })
                // ── 可选：内联单步连带/权限确认条 ──
                .when_some(state.plugins_ui.pending_confirm.clone(), |col, confirm| {
                    col.child(render_confirm_banner(&confirm, cx))
                })
                // ── 可选：错误提示条 ──
                .when_some(state.plugins_ui.last_error.clone(), |col, err| {
                    col.child(render_error_banner(&err, cx))
                })
                // ── 4. Master-Detail 主体分栏（自适应左列表 + 吸顶右详情） ──
                .child(
                    h_flex()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .w(px(left_w))
                                .h_full()
                                .flex_shrink_0()
                                .bg(sidebar)
                                .border_r(BORDER_WIDTH)
                                .border_color(border)
                                .child(scroll_area_v(
                                    "plugins-master-scroll",
                                    &state.plugins_ui.list_scroll,
                                    render_master_list(
                                        state,
                                        active_tab,
                                        effective_selected_id.as_deref(),
                                        has_active_filter,
                                        &remote_items,
                                        &installed_items,
                                        &resolved_map,
                                        &remote_incompat_map,
                                        cx,
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .h_full()
                                .bg(popover)
                                .overflow_hidden()
                                .child(render_detail_inspector(
                                    state,
                                    effective_selected_id.as_deref(),
                                    active_detail_tab,
                                    &resolved_map,
                                    &remote_incompat_map,
                                    cx,
                                )),
                        ),
                ),
        )
        .into_any_element()
}

/// 顶栏同心分段页签按钮（保持 `plugins-tab-*` ID 与 `.test_support()`）。
fn top_segment_tab(
    id: &'static str,
    label: SharedString,
    count: Option<usize>,
    alert: Option<(usize, Hsla)>,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let t = cx.theme();
    let fg = t.foreground;
    let muted = t.muted_foreground;
    let transparent_border = t.border.opacity(0.0);

    h_flex()
        .id(id)
        .test_support()
        .h_full()
        .px_2p5()
        .gap_1p5()
        .items_center()
        .rounded(px(SEG_INNER_RADIUS))
        .border(BORDER_WIDTH)
        .cursor_pointer()
        .when(active, |d| {
            d.bg(t.popover)
                .border_color(t.border)
                .text_color(fg)
                .font_medium()
        })
        .when(!active, |d| {
            d.border_color(transparent_border)
                .text_color(muted)
                .hover(move |s| s.text_color(fg))
        })
        .on_click(on_click)
        .child(div().text_size(px(13.)).child(label))
        .when_some(count, |row, n| {
            row.child(
                div()
                    .font_family(t.mono_font_family.clone())
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{n}")),
            )
        })
        .when_some(alert.filter(|(n, _)| *n > 0), |row, (n, col)| {
            row.child(
                div()
                    .px_1()
                    .rounded(px(SEG_INNER_RADIUS))
                    .bg(col.opacity(0.14))
                    .border(BORDER_WIDTH)
                    .border_color(col.opacity(0.45))
                    .font_family(t.mono_font_family.clone())
                    .text_xs()
                    .font_medium()
                    .text_color(col)
                    .child(format!("{n}")),
            )
        })
        .into_any_element()
}

/// 动作栏右侧工作流同心分段选项（保持 `plugins-wf-*` ID 与 `.test_support()`）。
fn workflow_segment_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    mode: BirdingWorkflowMode,
    cx: &Context<AppState>,
) -> AnyElement {
    let t = cx.theme();
    let fg = t.foreground;
    let muted = t.muted_foreground;
    let transparent_border = t.border.opacity(0.0);

    h_flex()
        .id(id)
        .test_support()
        .h_full()
        .px_2()
        .items_center()
        .rounded(px(SEG_INNER_RADIUS))
        .border(BORDER_WIDTH)
        .text_xs()
        .cursor_pointer()
        .when(active, |d| {
            d.bg(t.popover)
                .border_color(t.border)
                .text_color(fg)
                .font_medium()
        })
        .when(!active, |d| {
            d.border_color(transparent_border)
                .text_color(muted)
                .hover(move |s| s.text_color(fg))
        })
        .on_click(cx.listener(move |_, _, _, cx| {
            let app = cx.entity().clone();
            defer_entity_action(cx, app, move |app, cx| {
                set_birding_workflow_mode(app, mode, cx);
            });
        }))
        .child(label)
        .into_any_element()
}

/// 下拉触发按钮（统一 26px 高度与光学内边距）。
fn dropdown_trigger_pill(
    id: &'static str,
    prefix: &'static str,
    current_label: &'static str,
    active: bool,
    is_open: bool,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let highlighted = active || is_open;
    let hover_bg = t.accent;
    let fg = t.foreground;
    let muted = t.muted_foreground;
    let primary = t.primary;

    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(26.))
        .px_2()
        .gap_1()
        .items_center()
        .rounded(t.radius)
        .border(BORDER_WIDTH)
        .cursor_pointer()
        .text_xs()
        .when(highlighted, |d| {
            d.bg(t.selection)
                .border_color(primary.opacity(0.5))
                .text_color(primary)
                .font_medium()
        })
        .when(!highlighted, |d| {
            d.bg(t.tab_bar)
                .border_color(t.border)
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg))
        })
        .child(
            div()
                .text_color(if highlighted { primary } else { muted })
                .child(prefix),
        )
        .child(
            div()
                .text_color(if highlighted { primary } else { fg })
                .child(if active { current_label } else { "全部" }),
        )
        .child(
            Icon::new(if is_open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .size(px(11.))
            .text_color(if highlighted { primary } else { muted }),
        )
        .into_any_element()
}

/// 类别筛选下拉 Popover（保留 `plugins-cat-{i}` ID）。
fn render_category_popover(
    app: Entity<AppState>,
    active: bool,
    current_label: &'static str,
    _cx: &App,
) -> AnyElement {
    let app_content = app;
    Popover::new("plugins-cat-popover")
        .anchor(Anchor::TopLeft)
        .offset(px(4.))
        .overlay_closable(true)
        .trigger_with(move |is_open, _window, cx| {
            dropdown_trigger_pill(
                "plugins-cat-trigger",
                "类别",
                current_label,
                active,
                is_open,
                cx,
            )
        })
        .content(move |_pop, _window, cx| {
            let cur_cat = app_content.read(cx).plugins_ui.category_filter.clone();
            let pop_entity = cx.entity().clone();
            let t = cx.theme();
            let popover_bg = t.popover;
            let border = t.border;
            let fg = t.foreground;
            let muted = t.muted_foreground;
            let primary = t.primary;
            let selection = t.selection;
            let hover_bg = t.list_hover;
            let radius_lg = t.radius_lg;

            v_flex()
                .id("plugins-cat-menu")
                .w(px(152.))
                .p(px(3.))
                .gap(px(1.))
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .children(
                    CATEGORY_OPTIONS
                        .iter()
                        .enumerate()
                        .map(|(i, (val, label))| {
                            let selected = cur_cat.as_deref() == *val;
                            let next_val = val.map(str::to_string);
                            let app_item = app_content.clone();
                            let pop_close = pop_entity.clone();
                            h_flex()
                                .id(SharedString::from(format!("plugins-cat-{i}")))
                                .test_support()
                                .w_full()
                                .h(px(26.))
                                .px_2()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .rounded(px(MENU_INNER_RADIUS))
                                .cursor_pointer()
                                .when(selected, |d| d.bg(selection))
                                .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                                .on_click(move |_, window, cx| {
                                    app_item.update(cx, |state, cx| {
                                        state.plugins_ui.category_filter = next_val.clone();
                                        cx.notify();
                                    });
                                    pop_close.update(cx, |p, cx| p.dismiss(window, cx));
                                    cx.stop_propagation();
                                })
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            Icon::new(
                                                val.map(category_icon).unwrap_or(IconName::Blocks),
                                            )
                                            .size(px(12.))
                                            .text_color(if selected { primary } else { muted }),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .when(selected, |d| d.font_medium())
                                                .text_color(if selected { primary } else { fg })
                                                .child(*label),
                                        ),
                                )
                                .when(selected, |row| {
                                    row.child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(primary),
                                    )
                                })
                        }),
                )
                .into_any_element()
        })
        .into_any_element()
}

/// 状态筛选下拉 Popover（保留 `plugins-status-{i}` ID）。
fn render_status_popover(
    app: Entity<AppState>,
    active: bool,
    current_label: &'static str,
    update_count: usize,
    incompatible_count: usize,
    faulted_count: usize,
    _cx: &App,
) -> AnyElement {
    let app_content = app;
    Popover::new("plugins-status-popover")
        .anchor(Anchor::TopLeft)
        .offset(px(4.))
        .overlay_closable(true)
        .trigger_with(move |is_open, _window, cx| {
            dropdown_trigger_pill(
                "plugins-status-trigger",
                "状态",
                current_label,
                active,
                is_open,
                cx,
            )
        })
        .content(move |_pop, _window, cx| {
            let cur_status = app_content.read(cx).plugins_ui.status_filter.clone();
            let pop_entity = cx.entity().clone();
            let sem = semantic_colors(cx);
            let t = cx.theme();
            let popover_bg = t.popover;
            let border = t.border;
            let fg = t.foreground;
            let primary = t.primary;
            let selection = t.selection;
            let hover_bg = t.list_hover;
            let radius_lg = t.radius_lg;
            let mono = t.mono_font_family.clone();

            v_flex()
                .id("plugins-status-menu")
                .w(px(164.))
                .p(px(3.))
                .gap(px(1.))
                .rounded(radius_lg)
                .bg(popover_bg)
                .border(BORDER_WIDTH)
                .border_color(border)
                .shadow(overlay_shadow())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .children(STATUS_OPTIONS.iter().enumerate().map(|(i, (val, label))| {
                    let selected = cur_status.as_deref() == *val;
                    let next_val = val.map(str::to_string);
                    let app_item = app_content.clone();
                    let pop_close = pop_entity.clone();
                    let hint_count: Option<(usize, Hsla)> = match *val {
                        Some("outdated") if update_count > 0 => Some((update_count, sem.review)),
                        Some("incompatible") if incompatible_count > 0 => {
                            Some((incompatible_count, sem.reject))
                        }
                        Some("faulted") if faulted_count > 0 => Some((faulted_count, sem.reject)),
                        _ => None,
                    };

                    h_flex()
                        .id(SharedString::from(format!("plugins-status-{i}")))
                        .test_support()
                        .w_full()
                        .h(px(26.))
                        .px_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .rounded(px(MENU_INNER_RADIUS))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(selection))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                        .on_click(move |_, window, cx| {
                            app_item.update(cx, |state, cx| {
                                state.plugins_ui.status_filter = next_val.clone();
                                cx.notify();
                            });
                            pop_close.update(cx, |p, cx| p.dismiss(window, cx));
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .text_xs()
                                .when(selected, |d| d.font_medium())
                                .text_color(if selected { primary } else { fg })
                                .child(*label),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .when_some(hint_count, |r, (n, col)| {
                                    r.child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_xs()
                                            .text_color(col)
                                            .child(format!("{n}")),
                                    )
                                })
                                .when(selected, |r| {
                                    r.child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(primary),
                                    )
                                }),
                        )
                }))
                .into_any_element()
        })
        .into_any_element()
}

fn render_repo_editor_strip(state: &AppState, cx: &mut Context<AppState>) -> AnyElement {
    let sem = semantic_colors(cx);
    let (sidebar, tab_bar, border, muted, radius) = {
        let t = cx.theme();
        (t.sidebar, t.tab_bar, t.border, t.muted_foreground, t.radius)
    };
    h_flex()
        .w_full()
        .px_4()
        .py_2()
        .gap_2()
        .items_center()
        .bg(sidebar)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(muted)
                .child("索引源 URL"),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(180.))
                .h(px(26.))
                .px_2()
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .flex()
                .items_center()
                .when_some(state.plugins_ui.repo_input.clone(), |d, inp| {
                    d.child(Input::new(&inp).appearance(false).small().w_full())
                }),
        )
        .when_some(state.plugins_ui.remote_error.clone(), |row, err| {
            row.child(
                div()
                    .max_w(px(220.))
                    .truncate()
                    .text_xs()
                    .text_color(sem.reject)
                    .child(err),
            )
        })
        .child(
            Button::new("plugins-repo-save")
                .xsmall()
                .primary()
                .label("保存并刷新")
                .on_click(cx.listener(|this, _, _, cx| {
                    let raw = this
                        .plugins_ui
                        .repo_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().to_string())
                        .unwrap_or_default();
                    let list: Vec<String> = raw
                        .split([',', '，', ';'])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    this.app_config.plugins.repositories = list.clone();
                    this.plugin_manager.config.repositories = list;
                    this.save_config();
                    let app = cx.entity().clone();
                    defer_entity_action(cx, app, |app, cx| {
                        refresh_remote_registry(app, cx);
                    });
                })),
        )
        .child(
            Button::new("plugins-repo-reset")
                .xsmall()
                .ghost()
                .label("恢复官方源")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.app_config.plugins.repositories.clear();
                    this.plugin_manager.config.repositories.clear();
                    this.save_config();
                    this.plugins_ui.remote_registry = builtin_default_registry();
                    this.plugins_ui.remote_error = None;
                    if let Some(inp) = this.plugins_ui.repo_input.clone() {
                        inp.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                    this.set_status_message("已恢复官方内置插件市场目录");
                    cx.notify();
                })),
        )
        .into_any_element()
}

fn render_quarantine_banner(
    incompatible_count: usize,
    update_count: usize,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let sem = semantic_colors(cx);
    let fg = cx.theme().foreground;
    h_flex()
        .id("plugins-quarantine-banner")
        .test_support()
        .w_full()
        .px_4()
        .py_2()
        .items_center()
        .justify_between()
        .gap_3()
        .bg(sem.review.opacity(0.10))
        .border_b(BORDER_WIDTH)
        .border_color(sem.review.opacity(0.42))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(14.))
                        .text_color(sem.review),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_medium()
                        .text_color(fg)
                        .child(format!(
                            "已隔离 {incompatible_count} 个不兼容插件，原配置已保留，更新至适配版后自动恢复"
                        )),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(
                    Button::new("plugins-quarantine-view")
                        .xsmall()
                        .secondary()
                        .label("查看隔离项")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.plugins_ui.tab = PluginsDialogTab::Installed;
                            this.plugins_ui.status_filter = Some("incompatible".to_string());
                            this.plugins_ui.search_query = "/incompatible".to_string();
                            if let Some(inp) = this.plugins_ui.search_input.clone() {
                                inp.update(cx, |s, cx| {
                                    s.set_value("/incompatible", window, cx);
                                });
                            }
                            cx.notify();
                        })),
                )
                .when(update_count > 0, |row| {
                    row.child(
                        Button::new("plugins-quarantine-update")
                            .xsmall()
                            .primary()
                            .label("一键更新适配版")
                            .on_click(cx.listener(|_, _, _, cx| {
                                let app = cx.entity().clone();
                                defer_entity_action(cx, app, |app, cx| {
                                    update_all_compatible(app, cx);
                                });
                            })),
                    )
                }),
        )
        .into_any_element()
}

fn render_confirm_banner(
    confirm: &crate::state::engine_ops::plugins::PendingPluginConfirm,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let sem = semantic_colors(cx);
    let (primary, fg, muted) = {
        let t = cx.theme();
        (t.primary, t.foreground, t.muted_foreground)
    };
    let (is_disable, perms): (bool, Vec<PluginPermission>) = match &confirm.kind {
        PendingConfirmKind::DisableWithDependents { .. } => (true, Vec::new()),
        PendingConfirmKind::InstallWithPermissions { permissions, .. }
        | PendingConfirmKind::RemoteInstall { permissions, .. } => (false, permissions.clone()),
    };
    let kind_accept = confirm.kind.clone();
    let banner_col = if is_disable { sem.review } else { primary };
    let banner_icon = if is_disable {
        IconName::TriangleAlert
    } else {
        IconName::ShieldCheck
    };

    h_flex()
        .id("plugins-confirm-banner")
        .test_support()
        .w_full()
        .px_4()
        .py_2()
        .items_center()
        .justify_between()
        .gap_3()
        .bg(banner_col.opacity(0.08))
        .border_b(BORDER_WIDTH)
        .border_color(banner_col.opacity(0.38))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_start()
                .gap_2()
                .child(
                    div()
                        .pt(px(2.))
                        .flex_shrink_0()
                        .child(Icon::new(banner_icon).size(px(14.)).text_color(banner_col)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_semibold()
                                        .text_color(fg)
                                        .child(confirm.title.clone()),
                                )
                                .children(perms.iter().map(|perm| {
                                    if perm.is_elevated() {
                                        status_badge(perm.display_name(), sem.review, cx)
                                    } else {
                                        neutral_tag(perm.display_name(), cx)
                                    }
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(confirm.summary.clone()),
                        ),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(
                    Button::new("plugins-confirm-cancel")
                        .xsmall()
                        .ghost()
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.plugins_ui.pending_confirm = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("plugins-confirm-accept")
                        .xsmall()
                        .primary()
                        .label("确认")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.plugins_ui.pending_confirm = None;
                            let app = cx.entity().clone();
                            match kind_accept.clone() {
                                PendingConfirmKind::DisableWithDependents { plugin_id, .. } => {
                                    defer_entity_action(cx, app, move |app, cx| {
                                        toggle_plugin_enabled(app, plugin_id, true, cx);
                                    });
                                }
                                PendingConfirmKind::InstallWithPermissions {
                                    archive_or_dir,
                                    ..
                                } => {
                                    defer_entity_action(cx, app, move |app, cx| {
                                        install_plugin_from_path(app, archive_or_dir, true, cx);
                                    });
                                }
                                PendingConfirmKind::RemoteInstall {
                                    plugin_id,
                                    resolved,
                                    ..
                                } => {
                                    let rp_opt = this
                                        .plugins_ui
                                        .remote_registry
                                        .plugins
                                        .iter()
                                        .find(|p| p.id == plugin_id)
                                        .cloned();
                                    if let Some(rp) = rp_opt {
                                        defer_entity_action(cx, app, move |app, cx| {
                                            start_plugin_download(app, rp, resolved, true, cx);
                                        });
                                    }
                                }
                            }
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
}

fn render_error_banner(err: &str, cx: &mut Context<AppState>) -> AnyElement {
    let sem = semantic_colors(cx);
    h_flex()
        .w_full()
        .px_4()
        .py_2()
        .items_center()
        .justify_between()
        .gap_2()
        .bg(sem.reject.opacity(0.10))
        .border_b(BORDER_WIDTH)
        .border_color(sem.reject.opacity(0.42))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(14.))
                        .text_color(sem.reject),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(sem.reject)
                        .child(err.to_string()),
                ),
        )
        .child(
            Button::new("plugins-error-dismiss")
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.plugins_ui.last_error = None;
                    cx.notify();
                })),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_master_list(
    state: &AppState,
    tab: PluginsDialogTab,
    selected_id: Option<&str>,
    has_active_filter: bool,
    remote_items: &[&RemotePlugin],
    installed_items: &[&InstalledPlugin],
    resolved_map: &HashMap<String, ResolvedRelease>,
    remote_incompat_map: &HashMap<String, String>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (border, muted, popover, radius, mono) = {
        let t = cx.theme();
        (
            t.border,
            t.muted_foreground,
            t.popover,
            t.radius,
            t.mono_font_family.clone(),
        )
    };
    let mut col = v_flex().w_full().p_2p5().gap_1p5();

    match tab {
        PluginsDialogTab::Marketplace => {
            let bundles = if state.plugins_ui.remote_registry.bundles.is_empty() {
                builtin_bundles()
                    .into_iter()
                    .map(|b| photo_plugin::RemoteBundle {
                        id: b.id.to_string(),
                        name: b.name.to_string(),
                        summary: b.summary.to_string(),
                        plugins: b.plugin_ids.iter().map(|s| s.to_string()).collect(),
                        total_bytes: b.approx_total_bytes,
                        estimated_ram_mb: b.estimated_ram_mb,
                    })
                    .collect()
            } else {
                state.plugins_ui.remote_registry.bundles.clone()
            };

            let installed_set: HashSet<&str> = state
                .plugin_manager
                .registry
                .plugins
                .iter()
                .filter(|(_, p)| !matches!(p.state, PluginState::Incompatible { .. }))
                .map(|(id, _)| id.as_str())
                .collect();

            col = col.child(
                h_flex()
                    .w_full()
                    .px_1()
                    .pb_0p5()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(muted)
                            .child("推荐套装"),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{}", bundles.len())),
                    ),
            );

            for bundle in bundles {
                let expanded =
                    state.plugins_ui.expanded_bundle.as_deref() == Some(bundle.id.as_str());
                col = col.child(render_bundle_card(
                    state,
                    &bundle,
                    &installed_set,
                    resolved_map,
                    selected_id,
                    expanded,
                    cx,
                ));
            }

            col = col.child(
                h_flex()
                    .w_full()
                    .mt_1p5()
                    .pt_2()
                    .px_1()
                    .pb_0p5()
                    .border_t(BORDER_WIDTH)
                    .border_color(border.opacity(0.6))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(muted)
                            .child("全部可用插件"),
                    )
                    .child(
                        div()
                            .font_family(mono)
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{}", remote_items.len())),
                    ),
            );

            if state.plugins_ui.remote_loading && remote_items.is_empty() {
                col = col.child(
                    h_flex()
                        .w_full()
                        .py_8()
                        .gap_2()
                        .items_center()
                        .justify_center()
                        .child(ProgressCircle::new("plugins-master-loading").xsmall())
                        .child(div().text_xs().text_color(muted).child("正在获取插件目录…")),
                );
            } else if remote_items.is_empty() {
                col = col.child(render_filter_empty_state(
                    "没有匹配的插件",
                    has_active_filter,
                    cx,
                ));
            } else {
                for rp in remote_items {
                    let dl_task = state
                        .plugins_ui
                        .download_tasks
                        .iter()
                        .find(|task| task.plugin_id == rp.id);
                    let installed = state.plugin_manager.registry.get(&rp.id);
                    let resolved = resolved_map.get(&rp.id);
                    let incompat_reason = remote_incompat_map.get(&rp.id).map(String::as_str);
                    let is_selected = selected_id == Some(rp.id.as_str());
                    col = col.child(render_marketplace_row(
                        rp,
                        installed,
                        resolved,
                        incompat_reason,
                        dl_task,
                        is_selected,
                        cx,
                    ));
                }
            }
        }

        PluginsDialogTab::Installed => {
            if installed_items.is_empty() && has_active_filter {
                col = col.child(render_filter_empty_state("没有匹配的已安装插件", true, cx));
                return col.into_any_element();
            }

            let dl_collapsed = state.plugins_ui.installed_downloaded_collapsed;

            // 已安装插件（预装与用户下载统一列表）
            col = col.child(render_installed_group_header(
                "plugins-group-downloaded",
                "已安装",
                format!("{}", installed_items.len()),
                dl_collapsed,
                cx,
                cx.listener(|this, _, _, cx| {
                    this.plugins_ui.installed_downloaded_collapsed =
                        !this.plugins_ui.installed_downloaded_collapsed;
                    cx.notify();
                }),
            ));

            if !dl_collapsed {
                if installed_items.is_empty() {
                    col =
                        col.child(
                            h_flex()
                                .w_full()
                                .px_3()
                                .py_2p5()
                                .rounded(radius)
                                .bg(popover.opacity(0.6))
                                .border(BORDER_WIDTH)
                                .border_color(border.opacity(0.75))
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().text_xs().text_color(muted).child(
                                    if has_active_filter {
                                        "无匹配的外部插件"
                                    } else {
                                        "尚未安装插件"
                                    },
                                ))
                                .when(!has_active_filter, |row| {
                                    row.child(
                                        Button::new("plugins-empty-goto-market")
                                            .ghost()
                                            .xsmall()
                                            .label("前往市场")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.plugins_ui.tab = PluginsDialogTab::Marketplace;
                                                cx.notify();
                                            })),
                                    )
                                }),
                        );
                } else {
                    for plugin in installed_items {
                        let is_selected = selected_id == Some(plugin.manifest.id.as_str());
                        let update = has_compatible_update(plugin, resolved_map);
                        let is_unloading = state
                            .plugin_lifecycle_gate
                            .is_unloading(&plugin.manifest.id);
                        let fault_reason = effective_fault_reason(plugin, state);
                        col = col.child(render_installed_row(
                            plugin,
                            update.as_ref(),
                            is_unloading,
                            fault_reason,
                            is_selected,
                            cx,
                        ));
                    }
                }
            }
        }
    }

    col.into_any_element()
}

fn render_installed_group_header(
    id: &'static str,
    title: &'static str,
    count_text: String,
    collapsed: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let t = cx.theme();
    let hover_bg = t.list_hover;
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .h(px(28.))
        .px_2()
        .rounded(t.radius)
        .items_center()
        .justify_between()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .child(
                    Icon::new(if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .size(px(12.))
                    .text_color(t.muted_foreground),
                )
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(t.muted_foreground)
                        .child(title),
                ),
        )
        .child(
            div()
                .font_family(t.mono_font_family.clone())
                .text_xs()
                .text_color(t.muted_foreground)
                .child(count_text),
        )
        .into_any_element()
}

fn render_filter_empty_state(
    message: &'static str,
    show_reset: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.theme();
    v_flex()
        .w_full()
        .py_8()
        .px_4()
        .gap_2p5()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(32.))
                .rounded(t.radius)
                .bg(t.popover)
                .border(BORDER_WIDTH)
                .border_color(t.border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Search)
                        .size(px(14.))
                        .text_color(t.muted_foreground),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.muted_foreground)
                .child(message),
        )
        .when(show_reset, |col| {
            col.child(
                Button::new("plugins-empty-reset")
                    .xsmall()
                    .secondary()
                    .label("重置筛选")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.plugins_ui.search_query.clear();
                        this.plugins_ui.category_filter = None;
                        this.plugins_ui.status_filter = None;
                        if let Some(inp) = this.plugins_ui.search_input.clone() {
                            inp.update(cx, |s, cx| s.set_value("", window, cx));
                        }
                        cx.notify();
                    })),
            )
        })
        .into_any_element()
}

fn render_bundle_card(
    state: &AppState,
    bundle: &photo_plugin::RemoteBundle,
    installed_set: &HashSet<&str>,
    resolved_map: &HashMap<String, ResolvedRelease>,
    selected_id: Option<&str>,
    expanded: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, popover, border, radius, mono, primary, tab_bar) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.popover,
            t.border,
            t.radius,
            t.mono_font_family.clone(),
            t.primary,
            t.tab_bar,
        )
    };
    let sem = semantic_colors(cx);

    let mut missing_count = 0usize;
    let mut remaining_bytes = 0u64;
    for pid in &bundle.plugins {
        if !installed_set.contains(pid.as_str()) {
            missing_count += 1;
            if let Some(rel) = resolved_map.get(pid) {
                remaining_bytes += rel.release.size_bytes;
            }
        }
    }
    if remaining_bytes == 0 && missing_count > 0 {
        remaining_bytes = bundle.total_bytes;
    }
    let downloading = bundle.plugins.iter().any(|pid| {
        state
            .plugins_ui
            .download_tasks
            .iter()
            .any(|t| &t.plugin_id == pid)
    });
    let bundle_id = bundle.id.clone();
    let toggle_bundle_id = bundle.id.clone();

    // 展开时列出套装内全部插件，点击成员直接选中查看详情或安装。
    let member_rows: Vec<AnyElement> = if expanded {
        bundle
            .plugins
            .iter()
            .map(|pid| {
                let remote = state
                    .plugins_ui
                    .remote_registry
                    .plugins
                    .iter()
                    .find(|rp| &rp.id == pid);
                let installed = state.plugin_manager.registry.get(pid);
                let name = installed
                    .map(|p| p.manifest.name.clone())
                    .or_else(|| remote.map(|r| r.name.clone()))
                    .unwrap_or_else(|| pid.clone());
                let version = installed
                    .map(|p| p.manifest.version.clone())
                    .or_else(|| resolved_map.get(pid).map(|r| r.release.version.clone()));
                let (status_text, status_color) = match installed {
                    Some(inst) => {
                        if matches!(inst.state, PluginState::Incompatible { .. }) {
                            ("不兼容", Some(sem.reject))
                        } else if effective_fault_reason(inst, state).is_some() {
                            ("已熔断", Some(sem.reject))
                        } else if matches!(inst.state, PluginState::Enabled) {
                            ("已启用", Some(sem.verified))
                        } else {
                            ("已禁用", None)
                        }
                    }
                    None if resolved_map.contains_key(pid) => ("未安装", None),
                    None => ("无兼容版本", Some(sem.review)),
                };
                let is_selected = selected_id == Some(pid.as_str());
                let member_id = pid.clone();
                v_flex()
                    .id(SharedString::from(format!(
                        "plugin-bundle-member-{}-{}",
                        bundle.id, pid
                    )))
                    .test_support()
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap(px(2.))
                    .rounded(radius)
                    .when(is_selected, |d| d.bg(tab_bar))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.plugins_ui.selected_id = Some(member_id.clone());
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(fg)
                                    .child(name),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap_1()
                                    .font_family(mono.clone())
                                    .text_xs()
                                    .when_some(version, |row, ver| row.child(ver))
                                    .child(
                                        div()
                                            .text_color(status_color.unwrap_or(muted))
                                            .child(status_text),
                                    ),
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    } else {
        Vec::new()
    };

    v_flex()
        .id(SharedString::from(format!("plugin-bundle-{}", bundle.id)))
        .test_support()
        .w_full()
        .px_3()
        .py_2()
        .gap_1()
        .rounded(radius)
        .bg(popover)
        .border(BORDER_WIDTH)
        .border_color(if expanded { primary } else { border })
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| {
            let same =
                this.plugins_ui.expanded_bundle.as_deref() == Some(toggle_bundle_id.as_str());
            this.plugins_ui.expanded_bundle = if same {
                None
            } else {
                Some(toggle_bundle_id.clone())
            };
            cx.notify();
        }))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(13.))
                        .font_semibold()
                        .text_color(fg)
                        .child(bundle.name.clone()),
                )
                .child(if missing_count == 0 {
                    h_flex()
                        .flex_shrink_0()
                        .px_1p5()
                        .py(px(1.))
                        .gap_1()
                        .items_center()
                        .rounded(radius)
                        .bg(sem.verified.opacity(0.12))
                        .border(BORDER_WIDTH)
                        .border_color(sem.verified.opacity(0.42))
                        .text_xs()
                        .font_medium()
                        .text_color(sem.verified)
                        .child(
                            Icon::new(IconName::Check)
                                .size(px(11.))
                                .text_color(sem.verified),
                        )
                        .child("已装齐")
                        .into_any_element()
                } else {
                    Button::new(SharedString::from(format!(
                        "plugin-bundle-install-{}",
                        bundle.id
                    )))
                    .xsmall()
                    .primary()
                    .disabled(downloading)
                    .label(if downloading {
                        "下载中…"
                    } else {
                        "一键补齐"
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let app = cx.entity().clone();
                        let bid = bundle_id.clone();
                        defer_entity_action(cx, app, move |app, cx| {
                            start_bundle_install(app, bid, cx);
                        });
                        cx.stop_propagation();
                    }))
                    .into_any_element()
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(bundle.summary.clone()),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .font_family(mono)
                .text_xs()
                .text_color(muted)
                .child(format!("{} 组件", bundle.plugins.len()))
                .when(missing_count > 0, |row| {
                    row.child(hairline_v(10.0, border))
                        .child(format!("需下载 {}", format_bytes_human(remaining_bytes)))
                })
                .child(hairline_v(10.0, border))
                .child(format!("内存 ~{} MB", bundle.estimated_ram_mb))
                .child(hairline_v(10.0, border))
                .child(if expanded { "收起" } else { "点击查看" }),
        )
        .children(member_rows)
        .into_any_element()
}

fn render_marketplace_row(
    rp: &RemotePlugin,
    installed: Option<&InstalledPlugin>,
    resolved: Option<&ResolvedRelease>,
    incompat_reason: Option<&str>,
    dl_task: Option<&PluginDownloadTask>,
    selected: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, primary, tab_bar, selection, border, hover_bg, radius, mono) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.tab_bar,
            t.selection,
            t.border,
            t.list_hover,
            t.radius,
            t.mono_font_family.clone(),
        )
    };
    let transparent_border = border.opacity(0.0);
    let sem = semantic_colors(cx);
    let pid = rp.id.clone();
    let act_pid = rp.id.clone();

    let action_el: AnyElement = if let Some(task) = dl_task {
        let cancel_flag = task.cancel.clone();
        Button::new(SharedString::from(format!("market-cancel-{}", rp.id)))
            .xsmall()
            .ghost()
            .label(if task.cancelling {
                "取消中"
            } else {
                "取消"
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                cancel_flag.store(true, Ordering::Relaxed);
                cx.notify();
                cx.stop_propagation();
            }))
            .into_any_element()
    } else if let Some(rel) = resolved {
        let needs_update = installed.and_then(|inst| {
            has_compatible_update(inst, &[(rp.id.clone(), rel.clone())].into_iter().collect())
        });
        if installed.is_none() || needs_update.is_some() {
            let rp_c = rp.clone();
            let rel_c = rel.clone();
            let label = if needs_update.is_some() {
                "更新"
            } else {
                "安装"
            };
            Button::new(SharedString::from(format!("market-install-{}", rp.id)))
                .xsmall()
                .primary()
                .label(label)
                .on_click(cx.listener(move |_, _, _, cx| {
                    let app = cx.entity().clone();
                    let rp_inner = rp_c.clone();
                    let rel_inner = rel_c.clone();
                    defer_entity_action(cx, app, move |app, cx| {
                        start_plugin_download(app, rp_inner, rel_inner, false, cx);
                    });
                    cx.stop_propagation();
                }))
                .into_any_element()
        } else {
            status_badge("已安装", sem.verified, cx)
        }
    } else {
        status_badge(incompat_reason.unwrap_or("不兼容"), sem.reject, cx)
    };

    let size_text = resolved
        .map(|r| format_bytes_human(r.release.size_bytes))
        .unwrap_or_else(|| "未知体积".to_string());
    let ver_text = resolved
        .map(|r| format!("v{}", r.release.version))
        .unwrap_or_else(|| "无兼容版".to_string());

    v_flex()
        .id(SharedString::from(format!("market-plugin-{}", rp.id)))
        .test_support()
        .w_full()
        .px_2p5()
        .py_2()
        .gap_1p5()
        .rounded(radius)
        .border(BORDER_WIDTH)
        .when(selected, |d| {
            d.bg(selection).border_color(primary.opacity(0.5))
        })
        .when(!selected, |d| {
            d.border_color(transparent_border)
                .hover(move |s| s.bg(hover_bg))
        })
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.plugins_ui.selected_id = Some(pid.clone());
            cx.notify();
        }))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .size(px(28.))
                        .flex_shrink_0()
                        .rounded(radius)
                        .bg(if selected {
                            primary.opacity(0.14)
                        } else {
                            tab_bar
                        })
                        .border(BORDER_WIDTH)
                        .border_color(if selected {
                            primary.opacity(0.45)
                        } else {
                            border.opacity(0.75)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(category_icon(&rp.category))
                                .size(px(14.))
                                .text_color(if selected { primary } else { muted }),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(13.))
                                .font_medium()
                                .text_color(fg)
                                .child(rp.name.clone()),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .text_color(muted)
                                .child(category_display_name(&rp.category).to_string())
                                .child(hairline_v(10.0, border))
                                .child(div().font_family(mono.clone()).child(ver_text))
                                .child(div().font_family(mono.clone()).child(size_text))
                                .when_some(rp.estimated_ram_mb, |r, mb| {
                                    r.child(
                                        div().font_family(mono.clone()).child(format!("~{mb} MB")),
                                    )
                                })
                                .when(!rp.commercial_ok, |r| {
                                    r.child(status_badge("非商用", sem.review, cx))
                                }),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("market-act-{act_pid}")))
                        .flex_shrink_0()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(action_el),
                ),
        )
        .when_some(dl_task, |col, task| {
            let pct = if task.total_bytes > 0 {
                (task.done_bytes as f32 / task.total_bytes as f32 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            col.child(
                v_flex()
                    .w_full()
                    .pl(px(38.))
                    .gap_1()
                    .child(
                        Progress::new(SharedString::from(format!("market-prog-{}", rp.id)))
                            .loading(task.total_bytes == 0)
                            .value(pct),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(format!(
                                "{} / {}",
                                format_bytes_human(task.done_bytes),
                                format_bytes_human(task.total_bytes),
                            ))
                            .child(format!("{pct:.0}%")),
                    ),
            )
        })
        .into_any_element()
}

fn render_installed_row(
    plugin: &InstalledPlugin,
    update: Option<&ResolvedRelease>,
    is_unloading: bool,
    fault_reason: Option<&str>,
    selected: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, primary, tab_bar, selection, border, hover_bg, radius, mono) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.primary,
            t.tab_bar,
            t.selection,
            t.border,
            t.list_hover,
            t.radius,
            t.mono_font_family.clone(),
        )
    };
    let transparent_border = border.opacity(0.0);
    let sem = semantic_colors(cx);
    let pid = plugin.manifest.id.clone();
    let act_pid = pid.clone();
    let pid_toggle = pid.clone();
    let is_incompatible = matches!(plugin.state, PluginState::Incompatible { .. });
    let is_faulted = fault_reason.is_some();
    let is_enabled = plugin.is_enabled();
    let app = cx.entity().clone();

    let status_chip: Option<(&str, Hsla)> = if is_unloading {
        Some(("卸载中", sem.review))
    } else if is_incompatible {
        Some(("不兼容", sem.reject))
    } else if !plugin.missing_requires.is_empty() {
        Some(("缺依赖", sem.review))
    } else if is_faulted {
        Some(("已熔断", sem.reject))
    } else {
        None
    };

    let icon_color = if is_incompatible || is_faulted {
        sem.reject
    } else if selected {
        primary
    } else {
        muted
    };

    let bytes = plugin.manifest.total_files_bytes();
    let ram = plugin
        .manifest
        .estimated_ram_mb
        .filter(|&m| m > 0)
        .map(|m| format!(" ~{m} MB"))
        .unwrap_or_default();
    let meta_text = format!(
        "v{} {}{}",
        plugin.manifest.version,
        format_bytes_human(bytes),
        ram
    );

    h_flex()
        .id(SharedString::from(format!(
            "installed-plugin-{}",
            plugin.manifest.id
        )))
        .test_support()
        .w_full()
        .px_2p5()
        .py_2()
        .gap_2p5()
        .items_center()
        .rounded(radius)
        .border(BORDER_WIDTH)
        .when(selected, |d| {
            d.bg(selection).border_color(primary.opacity(0.5))
        })
        .when(!selected, |d| {
            d.border_color(transparent_border)
                .hover(move |s| s.bg(hover_bg))
        })
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.plugins_ui.selected_id = Some(pid.clone());
            cx.notify();
        }))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2p5()
                .when(!is_enabled && !is_incompatible, |d| d.opacity(0.72))
                .child(
                    div()
                        .size(px(28.))
                        .flex_shrink_0()
                        .rounded(radius)
                        .bg(if selected {
                            primary.opacity(0.14)
                        } else {
                            tab_bar
                        })
                        .border(BORDER_WIDTH)
                        .border_color(if selected {
                            primary.opacity(0.45)
                        } else {
                            border.opacity(0.75)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(category_icon(&plugin.manifest.category))
                                .size(px(14.))
                                .text_color(icon_color),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(13.))
                                .font_medium()
                                .text_color(if is_incompatible || !is_enabled {
                                    muted
                                } else {
                                    fg
                                })
                                .child(plugin.manifest.name.clone()),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .text_color(muted)
                                .child(category_display_name(&plugin.manifest.category).to_string())
                                .child(hairline_v(10.0, border))
                                .child(div().font_family(mono).child(meta_text))
                                .when_some(status_chip, |row, (text, col)| {
                                    row.child(status_badge(text, col, cx))
                                }),
                        )
                        .when_some(fault_reason, |col, reason| {
                            col.child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(sem.reject)
                                    .child(reason.to_string()),
                            )
                        }),
                ),
        )
        .child(
            h_flex()
                .id(SharedString::from(format!("installed-act-{act_pid}")))
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .on_click(|_, _, cx| cx.stop_propagation())
                .when_some(update.cloned(), |row, rel| {
                    let rp_id = plugin.manifest.id.clone();
                    row.child(
                        Button::new(SharedString::from(format!("plugin-row-update-{rp_id}")))
                            .xsmall()
                            .primary()
                            .label("更新")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(rp) = this
                                    .plugins_ui
                                    .remote_registry
                                    .plugins
                                    .iter()
                                    .find(|p| p.id == rp_id)
                                    .cloned()
                                {
                                    let app = cx.entity().clone();
                                    let rel_c = rel.clone();
                                    defer_entity_action(cx, app, move |app, cx| {
                                        start_plugin_download(app, rp, rel_c, false, cx);
                                    });
                                }
                                cx.stop_propagation();
                            })),
                    )
                })
                .child(
                    Switch::new(SharedString::from(format!(
                        "plugin-toggle-{}",
                        plugin.manifest.id
                    )))
                    .checked(is_enabled)
                    .disabled(is_incompatible || is_unloading)
                    .on_change(move |_, _window, cx| {
                        let pid_c = pid_toggle.clone();
                        let app_c = app.clone();
                        cx.spawn(async move |async_cx: &mut gpui_kit::AsyncApp| {
                            let _ = async_cx.update(|cx| {
                                toggle_plugin_enabled(app_c, pid_c, false, cx);
                            });
                        })
                        .detach();
                    }),
                ),
        )
        .into_any_element()
}

fn render_detail_inspector(
    state: &AppState,
    selected_id: Option<&str>,
    active_detail_tab: PluginDetailTab,
    resolved_map: &HashMap<String, ResolvedRelease>,
    remote_incompat_map: &HashMap<String, String>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, border, popover, sidebar, tab_bar, primary, radius, radius_lg, mono) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.popover,
            t.sidebar,
            t.tab_bar,
            t.primary,
            t.radius,
            t.radius_lg,
            t.mono_font_family.clone(),
        )
    };
    let sem = semantic_colors(cx);

    let Some(pid) = selected_id else {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2p5()
            .px_6()
            .child(
                div()
                    .size(px(40.))
                    .rounded(radius_lg)
                    .bg(sidebar)
                    .border(BORDER_WIDTH)
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Blocks).size(px(18.)).text_color(muted)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_medium()
                    .text_color(fg)
                    .child("未选择插件"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("在左侧列表中选择一个插件查看详情与配置"),
            )
            .into_any_element();
    };

    let installed = state.plugin_manager.registry.get(pid);
    let remote = state
        .plugins_ui
        .remote_registry
        .plugins
        .iter()
        .find(|p| p.id == pid);
    let resolved = resolved_map.get(pid);
    let dl_task = state
        .plugins_ui
        .download_tasks
        .iter()
        .find(|task| task.plugin_id == pid);

    if installed.is_none() && remote.is_none() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("未找到选定插件的元数据"),
            )
            .into_any_element();
    }

    let name = installed
        .map(|p| p.manifest.name.clone())
        .or_else(|| remote.map(|r| r.name.clone()))
        .unwrap_or_else(|| pid.to_string());
    let category = installed
        .map(|p| p.manifest.category.as_str())
        .or_else(|| remote.map(|r| r.category.as_str()))
        .unwrap_or("view");
    let origin_label = installed.map(|p| p.origin.label()).unwrap_or("市场在线包");
    let version = installed
        .map(|p| p.manifest.version.clone())
        .or_else(|| resolved.map(|r| r.release.version.clone()))
        .unwrap_or_else(|| "无兼容版本".to_string());
    let vendor = installed
        .and_then(|p| p.manifest.vendor.clone())
        .or_else(|| remote.and_then(|r| r.vendor.clone()))
        .unwrap_or_else(|| "Pitta".to_string());

    let skipped_newer = resolved.and_then(|r| r.skipped_newer_version.as_deref());
    let update_rel = installed.and_then(|inst| has_compatible_update(inst, resolved_map));
    let is_unloading = state.plugin_lifecycle_gate.is_unloading(pid);
    let fault_reason = installed.and_then(|inst| effective_fault_reason(inst, state));

    let (state_text, state_col): (&str, Option<Hsla>) = if is_unloading {
        ("卸载中", Some(sem.review))
    } else if let Some(inst) = installed {
        if matches!(inst.state, PluginState::Incompatible { .. }) {
            ("不兼容", Some(sem.reject))
        } else if fault_reason.is_some() {
            ("已熔断", Some(sem.reject))
        } else if matches!(inst.state, PluginState::Enabled) {
            ("已启用", Some(sem.verified))
        } else {
            ("已禁用", None)
        }
    } else {
        ("未安装", None)
    };

    // ── 1. 吸顶头部（身份卡 + 动作条 + 条件提示） ──
    let mut primary_actions = h_flex().flex_wrap().items_center().gap_2();
    let mut danger_action: Option<AnyElement> = None;

    if let Some(inst) = installed {
        let toggle_id = inst.manifest.id.clone();
        let enabled = inst.is_enabled();
        let incompatible = matches!(inst.state, PluginState::Incompatible { .. });
        primary_actions = primary_actions.child(
            Button::new("plugin-detail-toggle")
                .small()
                .when(enabled, |b| b.secondary())
                .when(!enabled, |b| b.primary())
                .disabled(incompatible || is_unloading)
                .label(if enabled { "禁用" } else { "启用" })
                .on_click(cx.listener(move |_, _, _, cx| {
                    let app = cx.entity().clone();
                    let id = toggle_id.clone();
                    defer_entity_action(cx, app, move |app, cx| {
                        toggle_plugin_enabled(app, id, false, cx);
                    });
                })),
        );

        if fault_reason.is_some() {
            let retry_id = inst.manifest.id.clone();
            primary_actions = primary_actions.child(
                Button::new("plugin-detail-retry")
                    .small()
                    .primary()
                    .icon(IconName::RotateCcw)
                    .disabled(incompatible || is_unloading)
                    .label("重置/重试插件")
                    .on_click(cx.listener(move |state, _, _, cx| {
                        let was_registry_faulted = state
                            .plugin_manager
                            .registry
                            .plugins
                            .get_mut(&retry_id)
                            .is_some_and(|p| {
                                if matches!(p.state, PluginState::Faulted { .. }) {
                                    p.state = PluginState::Enabled;
                                    true
                                } else {
                                    false
                                }
                            });
                        state.plugin_runtime.clear_fault(&retry_id);
                        crate::views::plugin_ui::invalidate_plugin_slots(&retry_id);
                        if was_registry_faulted {
                            state.rescan_plugins(cx);
                        }
                        state.set_status_message(format!("已重置并重试插件：{retry_id}"));
                        cx.notify();
                    })),
            );
        }

        if let Some(rel) = update_rel
            && let Some(rp) = remote.cloned()
        {
            let ver_label = format!("更新至 v{}", rel.release.version);
            primary_actions = primary_actions.child(
                Button::new("plugin-detail-update")
                    .small()
                    .primary()
                    .disabled(dl_task.is_some())
                    .icon(IconName::Download)
                    .label(ver_label)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let app = cx.entity().clone();
                        let rp_c = rp.clone();
                        let rel_c = rel.clone();
                        defer_entity_action(cx, app, move |app, cx| {
                            start_plugin_download(app, rp_c, rel_c, false, cx);
                        });
                    })),
            );
        }

        if !inst.manifest.files.is_empty() {
            let ver_id = inst.manifest.id.clone();
            primary_actions = primary_actions.child(
                Button::new("plugin-detail-verify")
                    .small()
                    .secondary()
                    .icon(IconName::ShieldCheck)
                    .label("校验完整性")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let app = cx.entity().clone();
                        let id = ver_id.clone();
                        defer_entity_action(cx, app, move |app, cx| {
                            verify_plugin(app, id, cx);
                        });
                    })),
            );
        }

        if inst.has_backup || inst.shadows_preinstalled {
            let rb_id = inst.manifest.id.clone();
            let rb_label = if inst.has_backup {
                "回退至上一版本"
            } else {
                "回退随包版本"
            };
            primary_actions = primary_actions.child(
                Button::new("plugin-detail-rollback")
                    .small()
                    .secondary()
                    .icon(IconName::RotateCcw)
                    .disabled(is_unloading)
                    .label(rb_label)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let app = cx.entity().clone();
                        let id = rb_id.clone();
                        defer_entity_action(cx, app, move |app, cx| {
                            rollback_plugin(app, id, cx);
                        });
                    })),
            );
        }

        if inst.origin.is_uninstallable() {
            let uninst_id = inst.manifest.id.clone();
            danger_action = Some(
                Button::new("plugin-detail-uninstall")
                    .small()
                    .danger()
                    .disabled(is_unloading)
                    .label("卸载")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let app = cx.entity().clone();
                        let id = uninst_id.clone();
                        defer_entity_action(cx, app, move |app, cx| {
                            uninstall_plugin(app, id, cx);
                        });
                    }))
                    .into_any_element(),
            );
        }
    } else if let (Some(rp), Some(rel)) = (remote.cloned(), resolved.cloned()) {
        primary_actions = primary_actions.child(
            Button::new("plugin-detail-install")
                .small()
                .primary()
                .icon(IconName::Download)
                .disabled(dl_task.is_some())
                .label(if dl_task.is_some() {
                    "正在下载安装…".to_string()
                } else {
                    format!("下载并安装 v{}", rel.release.version)
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    let app = cx.entity().clone();
                    let rp_c = rp.clone();
                    let rel_c = rel.clone();
                    defer_entity_action(cx, app, move |app, cx| {
                        start_plugin_download(app, rp_c, rel_c, false, cx);
                    });
                })),
        );
    }

    let mut header_card = v_flex()
        .w_full()
        .flex_shrink_0()
        .px_5()
        .pt_4()
        .pb_3()
        .gap_2p5()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .size(px(36.))
                        .flex_shrink_0()
                        .rounded(radius_lg)
                        .bg(sidebar)
                        .border(BORDER_WIDTH)
                        .border_color(border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(category_icon(category))
                                .size(px(18.))
                                .text_color(primary),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1()
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_size(px(14.))
                                        .font_semibold()
                                        .text_color(fg)
                                        .child(name),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1p5()
                                        .child(neutral_tag(origin_label, cx))
                                        .child(if let Some(col) = state_col {
                                            status_badge(state_text, col, cx)
                                        } else {
                                            neutral_tag(state_text, cx)
                                        }),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .text_xs()
                                .text_color(muted)
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .truncate()
                                        .font_family(mono.clone())
                                        .child(pid.to_string()),
                                )
                                .child(hairline_v(10.0, border))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(mono.clone())
                                        .child(format!("v{version}")),
                                )
                                .child(hairline_v(10.0, border))
                                .child(div().flex_shrink_0().child(vendor)),
                        ),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(primary_actions)
                .when_some(danger_action, |row, btn| row.child(btn)),
        );

    if let Some(task) = dl_task {
        let pct = if task.total_bytes > 0 {
            (task.done_bytes as f32 / task.total_bytes as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let cancel_flag = task.cancel.clone();
        header_card = header_card.child(
            v_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_1p5()
                .rounded(radius)
                .bg(tab_bar)
                .border(BORDER_WIDTH)
                .border_color(border)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(fg)
                                .child(format!(
                                    "{} / {} ({pct:.0}%)",
                                    format_bytes_human(task.done_bytes),
                                    format_bytes_human(task.total_bytes)
                                )),
                        )
                        .child(
                            Button::new("plugin-detail-cancel-dl")
                                .xsmall()
                                .ghost()
                                .label(if task.cancelling {
                                    "取消中"
                                } else {
                                    "取消下载"
                                })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cancel_flag.store(true, Ordering::Relaxed);
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    Progress::new("plugin-detail-dl-progress")
                        .loading(task.total_bytes == 0)
                        .value(pct),
                ),
        );
    }

    if let Some(newer) = skipped_newer {
        header_card = header_card.child(
            h_flex()
                .w_full()
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded(radius)
                .bg(sem.review.opacity(0.10))
                .border(BORDER_WIDTH)
                .border_color(sem.review.opacity(0.4))
                .child(
                    Icon::new(IconName::Info)
                        .size(px(13.))
                        .text_color(sem.review),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(sem.review)
                        .child(format!("远端已有新版本 v{newer}，升级宿主后可用")),
                ),
        );
    }

    if let Some(inst) = installed {
        if let PluginState::Incompatible { reason } = &inst.state {
            header_card = header_card.child(
                h_flex()
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .rounded(radius)
                    .bg(sem.reject.opacity(0.10))
                    .border(BORDER_WIDTH)
                    .border_color(sem.reject.opacity(0.4))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(13.))
                            .text_color(sem.reject),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(sem.reject)
                            .child(format!("已隔离：{reason}")),
                    ),
            );
        } else if let Some(reason) = fault_reason {
            header_card = header_card.child(
                h_flex()
                    .w_full()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .rounded(radius)
                    .bg(sem.reject.opacity(0.10))
                    .border(BORDER_WIDTH)
                    .border_color(sem.reject.opacity(0.4))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(13.))
                            .text_color(sem.reject),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(sem.reject)
                            .child(format!("运行异常已熔断：{reason}")),
                    ),
            );
        }
    } else if let Some(reason) = remote_incompat_map.get(pid) {
        header_card = header_card.child(
            h_flex()
                .w_full()
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded(radius)
                .bg(sem.reject.opacity(0.10))
                .border(BORDER_WIDTH)
                .border_color(sem.reject.opacity(0.4))
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(13.))
                        .text_color(sem.reject),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(sem.reject)
                        .child(format!("当前宿主无兼容版本：{reason}")),
                ),
        );
    }

    // ── 2. 吸顶下划线子页签栏 ──
    let ext_count = installed.map(|i| i.manifest.extensions.len());
    let cfg_count = installed.map(|i| i.manifest.settings_schema.len());
    let file_count = installed.map(|i| i.manifest.files.len());

    let detail_tabs = h_flex()
        .w_full()
        .h(px(36.))
        .flex_shrink_0()
        .px_5()
        .gap_5()
        .items_center()
        .bg(popover)
        .border_b(BORDER_WIDTH)
        .border_color(border)
        .child(detail_tab_btn(
            "plugin-detail-tab-overview",
            "概览",
            None,
            active_detail_tab == PluginDetailTab::Overview,
            PluginDetailTab::Overview,
            cx,
        ))
        .child(detail_tab_btn(
            "plugin-detail-tab-extensions",
            "扩展点与权限",
            ext_count,
            active_detail_tab == PluginDetailTab::Extensions,
            PluginDetailTab::Extensions,
            cx,
        ))
        .child(detail_tab_btn(
            "plugin-detail-tab-settings",
            "插件配置",
            cfg_count,
            active_detail_tab == PluginDetailTab::Settings,
            PluginDetailTab::Settings,
            cx,
        ))
        .child(detail_tab_btn(
            "plugin-detail-tab-files",
            "文件与校验",
            file_count,
            active_detail_tab == PluginDetailTab::Files,
            PluginDetailTab::Files,
            cx,
        ));

    // ── 3. 独立滚动正文区 ──
    let body_content: AnyElement = match active_detail_tab {
        PluginDetailTab::Overview => render_detail_overview(state, installed, remote, resolved, cx),
        PluginDetailTab::Extensions => render_detail_extensions(installed, cx),
        PluginDetailTab::Settings => {
            if let Some(inst) = installed {
                div()
                    .w_full()
                    .px_5()
                    .py_4()
                    .child(render_plugin_settings_form(
                        &inst.manifest.id,
                        &inst.manifest.settings_schema,
                        state,
                        cx,
                    ))
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .px_5()
                    .py_4()
                    .child(
                        inset_group_box(cx).child(
                            h_flex()
                                .w_full()
                                .px_3()
                                .py_4()
                                .gap_2()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::SlidersHorizontal)
                                        .size(px(14.))
                                        .text_color(muted),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("安装插件后可在此配置参数"),
                                ),
                        ),
                    )
                    .into_any_element()
            }
        }
        PluginDetailTab::Files => render_detail_files(state, installed, resolved, cx),
    };

    v_flex()
        .size_full()
        .min_h(px(0.))
        .overflow_hidden()
        .child(header_card)
        .child(detail_tabs)
        .child(div().flex_1().min_h(px(0.)).w_full().child(scroll_area_v(
            "plugins-detail-scroll",
            &state.plugins_ui.detail_scroll,
            body_content,
        )))
        .into_any_element()
}

fn detail_tab_btn(
    id: &'static str,
    label: &'static str,
    count: Option<usize>,
    active: bool,
    tab: PluginDetailTab,
    cx: &Context<AppState>,
) -> AnyElement {
    let t = cx.theme();
    let fg = t.foreground;
    let muted = t.muted_foreground;
    let primary = t.primary;
    let mono = t.mono_font_family.clone();

    h_flex()
        .id(id)
        .test_support()
        .relative()
        .h_full()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .when(!active, |d| d.hover(move |s| s.text_color(fg)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.plugins_ui.detail_tab = tab;
            cx.notify();
        }))
        .child(
            div()
                .text_size(px(13.))
                .when(active, |d| d.font_semibold())
                .when(!active, |d| d.font_medium())
                .text_color(if active { fg } else { muted })
                .child(label),
        )
        .when_some(count.filter(|&n| n > 0), |row, n| {
            row.child(
                div()
                    .font_family(mono)
                    .text_xs()
                    .text_color(if active { primary } else { muted })
                    .child(format!("{n}")),
            )
        })
        .when(active, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(2.))
                    .rounded_t(px(1.))
                    .bg(primary),
            )
        })
        .into_any_element()
}

fn spec_cell(label: &'static str, value: AnyElement, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .flex_1()
        .min_w(px(0.))
        .px_3()
        .py_2()
        .gap_0p5()
        .child(div().text_xs().text_color(muted).child(label))
        .child(value)
        .into_any_element()
}

fn render_detail_overview(
    state: &AppState,
    installed: Option<&InstalledPlugin>,
    remote: Option<&RemotePlugin>,
    resolved: Option<&ResolvedRelease>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, border, mono) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.mono_font_family.clone(),
        )
    };
    let sem = semantic_colors(cx);

    let summary = installed
        .and_then(|p| p.manifest.summary.clone())
        .or_else(|| remote.and_then(|r| r.summary.clone()))
        .unwrap_or_else(|| "暂无详细简介".to_string());
    let targets = installed
        .map(|p| p.manifest.targets.clone())
        .or_else(|| remote.map(|r| r.targets.clone()))
        .unwrap_or_default();
    let version = installed
        .map(|p| p.manifest.version.clone())
        .or_else(|| resolved.map(|r| r.release.version.clone()))
        .unwrap_or_else(|| "—".to_string());
    let size_bytes = installed
        .map(|p| p.manifest.total_files_bytes())
        .or_else(|| resolved.map(|r| r.release.size_bytes))
        .unwrap_or(0);
    let ram_mb = installed
        .and_then(|p| p.manifest.estimated_ram_mb)
        .or_else(|| remote.and_then(|r| r.estimated_ram_mb))
        .unwrap_or(0);
    let license = installed
        .map(|p| p.manifest.license.clone())
        .or_else(|| remote.map(|r| r.license.clone()))
        .unwrap_or_else(|| "未知".to_string());
    let commercial_ok = installed
        .map(|p| p.manifest.commercial_ok)
        .or_else(|| remote.map(|r| r.commercial_ok))
        .unwrap_or(true);
    let pitta_ver_req = installed
        .and_then(|p| p.manifest.pitta_version.clone())
        .or_else(|| resolved.map(|r| r.release.pitta_version.clone()))
        .unwrap_or_else(|| ">=0.2.0".to_string());

    let (requires, recommends, enhances) = if let Some(inst) = installed {
        (
            inst.manifest.dependencies.requires.clone(),
            inst.manifest.dependencies.recommends.clone(),
            inst.manifest.dependencies.enhances.clone(),
        )
    } else if let Some(rel) = resolved {
        (
            rel.release.requires.clone(),
            rel.release.recommends.clone(),
            rel.release.enhances.clone(),
        )
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let targets_text = if targets.is_empty() {
        "desktop".to_string()
    } else {
        targets.join(" / ")
    };

    let mut seen_deps: HashSet<String> = HashSet::new();
    let mut dep_rows: Vec<(&'static str, String, bool)> = Vec::new();
    for (kind_label, deps, is_required) in [
        ("强依赖", &requires, true),
        ("推荐", &recommends, false),
        ("协同", &enhances, false),
    ] {
        for dep in deps {
            let dedup_id = resolve_dep_provider_id(dep, state)
                .unwrap_or_else(|| dep.trim().to_ascii_lowercase());
            if !seen_deps.insert(dedup_id) {
                continue;
            }
            dep_rows.push((kind_label, dep.clone(), is_required));
        }
    }
    let total_deps = dep_rows.len();

    let mut col = v_flex()
        .w_full()
        .px_5()
        .py_4()
        .gap_4()
        .child(
            div()
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(fg)
                .child(summary),
        )
        // 2 × 3 光学对齐规格网格
        .child(
            inset_group_box(cx)
                .child(
                    h_flex()
                        .w_full()
                        .items_stretch()
                        .border_b(BORDER_WIDTH)
                        .border_color(border.opacity(0.6))
                        .child(spec_cell(
                            "版本",
                            div()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .font_medium()
                                .text_color(fg)
                                .child(format!("v{version}"))
                                .into_any_element(),
                            cx,
                        ))
                        .child(div().w(BORDER_WIDTH).bg(border.opacity(0.6)))
                        .child(spec_cell(
                            "体积",
                            div()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .font_medium()
                                .text_color(fg)
                                .child(format_bytes_human(size_bytes))
                                .into_any_element(),
                            cx,
                        ))
                        .child(div().w(BORDER_WIDTH).bg(border.opacity(0.6)))
                        .child(spec_cell(
                            "预估内存",
                            div()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .font_medium()
                                .text_color(if ram_mb == 0 { muted } else { fg })
                                .child(if ram_mb == 0 {
                                    "无常驻".to_string()
                                } else {
                                    format!("~{ram_mb} MB")
                                })
                                .into_any_element(),
                            cx,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_stretch()
                        .child(spec_cell(
                            "许可协议",
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(fg)
                                        .child(license),
                                )
                                .child(if commercial_ok {
                                    neutral_tag("可商用", cx)
                                } else {
                                    status_badge("非商用", sem.review, cx)
                                })
                                .into_any_element(),
                            cx,
                        ))
                        .child(div().w(BORDER_WIDTH).bg(border.opacity(0.6)))
                        .child(spec_cell(
                            "兼容宿主",
                            div()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .font_medium()
                                .text_color(fg)
                                .child(format!("Pitta {pitta_ver_req}"))
                                .into_any_element(),
                            cx,
                        ))
                        .child(div().w(BORDER_WIDTH).bg(border.opacity(0.6)))
                        .child(spec_cell(
                            "适用端",
                            div()
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .font_medium()
                                .text_color(fg)
                                .child(targets_text)
                                .into_any_element(),
                            cx,
                        )),
                ),
        )
        // 依赖与协同区块
        .child(detail_section_header(
            "依赖与协同",
            (total_deps > 0).then_some(total_deps),
            None,
            cx,
        ));

    if total_deps == 0 {
        col = col.child(
            inset_group_box(cx).child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(IconName::Check)
                            .size(px(13.))
                            .text_color(sem.verified),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("无外部强依赖，可独立运行"),
                    ),
            ),
        );
    } else {
        let mut group = inset_group_box(cx);
        let mut row_idx = 0usize;
        for (kind_label, dep, is_required) in dep_rows {
            let satisfied = is_dep_satisfied(&dep, state);
            let provider_id = resolve_dep_provider_id(&dep, state);
            let action_btn: Option<AnyElement> = if !satisfied {
                if let Some(target_id) = provider_id {
                    if let Some(inst_target) = state.plugin_manager.registry.get(&target_id) {
                        if !inst_target.is_enabled() {
                            let tid = target_id.clone();
                            Some(
                                Button::new(SharedString::from(format!("dep-enable-{tid}")))
                                    .xsmall()
                                    .primary()
                                    .label("启用")
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        let app = cx.entity().clone();
                                        let id = tid.clone();
                                        defer_entity_action(cx, app, move |app, cx| {
                                            toggle_plugin_enabled(app, id, false, cx);
                                        });
                                    }))
                                    .into_any_element(),
                            )
                        } else {
                            None
                        }
                    } else if let Some(rp) = state
                        .plugins_ui
                        .remote_registry
                        .plugins
                        .iter()
                        .find(|p| p.id == target_id)
                        .cloned()
                    {
                        let host_ver = photo_plugin::host_version();
                        let res = photo_plugin::resolve_best_release(
                            &rp,
                            &host_ver,
                            photo_plugin::HOST_MAX_ONNX_OPSET,
                            photo_plugin::SUPPORTED_WIT_WORLDS,
                            "desktop",
                        );
                        res.resolved.map(|rel| {
                            Button::new(SharedString::from(format!("dep-install-{}", rp.id)))
                                .xsmall()
                                .primary()
                                .label("补齐")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let app = cx.entity().clone();
                                    let rp_c = rp.clone();
                                    let rel_c = rel.clone();
                                    defer_entity_action(cx, app, move |app, cx| {
                                        start_plugin_download(app, rp_c, rel_c, false, cx);
                                    });
                                }))
                                .into_any_element()
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            group = group.child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .when(row_idx > 0, |r| {
                        r.border_t(BORDER_WIDTH).border_color(border.opacity(0.55))
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap_2()
                            .child(neutral_tag(kind_label, cx))
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .font_family(mono.clone())
                                    .text_xs()
                                    .text_color(fg)
                                    .child(dep.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .child(if satisfied {
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(sem.verified)
                                    .child("已满足")
                            } else {
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(if is_required { sem.reject } else { sem.review })
                                    .child("未满足")
                            })
                            .when_some(action_btn, |r, btn| r.child(btn)),
                    ),
            );
            row_idx += 1;
        }
        col = col.child(group);
    }

    col.into_any_element()
}

fn is_dep_satisfied(raw_dep: &str, state: &AppState) -> bool {
    let Ok(spec) = photo_plugin::DependencySpec::parse(raw_dep) else {
        return false;
    };
    let enabled: Vec<&PluginManifest> = state
        .plugin_manager
        .registry
        .plugins
        .values()
        .filter(|p| p.is_enabled())
        .map(|p| &p.manifest)
        .collect();
    spec.is_satisfied_by(&enabled)
}

fn resolve_dep_provider_id(raw_dep: &str, state: &AppState) -> Option<String> {
    let spec = photo_plugin::DependencySpec::parse(raw_dep).ok()?;
    match &spec {
        photo_plugin::DependencySpec::Plugin { id, .. } => Some(id.clone()),
        photo_plugin::DependencySpec::Extension { point, .. } => {
            // 1. 优先从当前启用能力绑定按优先级匹配满足参数约束的插件
            if let Some(binding) = state
                .plugin_manager
                .capabilities()
                .bindings_for(*point)
                .iter()
                .find(|b| {
                    state
                        .plugin_manager
                        .registry
                        .get(&b.plugin_id)
                        .is_some_and(|p| spec.references_plugin(&p.manifest))
                })
            {
                return Some(binding.plugin_id.clone());
            }
            // 2. 次选已安装（可能暂被禁用）且提供该扩展点与参数约束的插件
            state
                .plugin_manager
                .registry
                .plugins
                .values()
                .find(|p| spec.references_plugin(&p.manifest))
                .map(|p| p.manifest.id.clone())
        }
    }
}

fn render_detail_extensions(
    installed: Option<&InstalledPlugin>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, border, popover, radius, mono) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.popover,
            t.radius,
            t.mono_font_family.clone(),
        )
    };
    let sem = semantic_colors(cx);
    let Some(inst) = installed else {
        return div()
            .w_full()
            .px_5()
            .py_4()
            .child(
                inset_group_box(cx).child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_4()
                        .gap_2()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::Layers).size(px(14.)).text_color(muted))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child("安装插件后展示完整扩展点与权限清单"),
                        ),
                ),
            )
            .into_any_element();
    };

    let mut col = v_flex().w_full().px_5().py_4().gap_4();

    // 1. 挂载扩展点
    col = col.child(detail_section_header(
        "挂载扩展点",
        Some(inst.manifest.extensions.len()),
        None,
        cx,
    ));
    if inst.manifest.extensions.is_empty() {
        col = col.child(
            inset_group_box(cx).child(
                div()
                    .px_3()
                    .py_2p5()
                    .text_xs()
                    .text_color(muted)
                    .child("未声明外部扩展点"),
            ),
        );
    } else {
        let mut ext_group = inset_group_box(cx);
        for (i, ext) in inst.manifest.extensions.iter().enumerate() {
            ext_group = ext_group.child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .when(i > 0, |r| {
                        r.border_t(BORDER_WIDTH).border_color(border.opacity(0.55))
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_0p5()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_medium()
                                    .text_color(fg)
                                    .child(ext.point.display_name()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(mono.clone())
                                    .text_xs()
                                    .text_color(muted)
                                    .child(ext.point.as_str().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .py(px(1.))
                            .rounded(radius)
                            .bg(popover)
                            .border(BORDER_WIDTH)
                            .border_color(border)
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(ext.driver.as_deref().unwrap_or("declarative").to_string()),
                    ),
            );
        }
        col = col.child(ext_group);
    }

    // 2. 注入动作组
    if !inst.manifest.actions.is_empty() {
        col = col.child(detail_section_header(
            "注入动作",
            Some(inst.manifest.actions.len()),
            None,
            cx,
        ));
        let mut act_group = inset_group_box(cx);
        for (i, act) in inst.manifest.actions.iter().enumerate() {
            act_group = act_group.child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .when(i > 0, |r| {
                        r.border_t(BORDER_WIDTH).border_color(border.opacity(0.55))
                    })
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(13.))
                            .font_medium()
                            .text_color(fg)
                            .child(act.label.clone()),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .child(neutral_tag(act.add_to_group.as_str(), cx))
                            .when_some(act.shortcut.clone(), |r, sc| {
                                r.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded(radius)
                                        .bg(popover)
                                        .border(BORDER_WIDTH)
                                        .border_color(border)
                                        .font_family(mono.clone())
                                        .text_xs()
                                        .text_color(fg)
                                        .child(sc),
                                )
                            }),
                    ),
            );
        }
        col = col.child(act_group);
    }

    // 3. 声明权限
    let elevated_count = inst
        .manifest
        .permissions
        .iter()
        .filter(|p| p.is_elevated())
        .count();
    let perm_summary = if inst.manifest.permissions.is_empty() {
        None
    } else if elevated_count > 0 {
        Some(
            div()
                .text_xs()
                .font_medium()
                .text_color(sem.review)
                .child(format!("含 {elevated_count} 项敏感权限"))
                .into_any_element(),
        )
    } else {
        Some(
            div()
                .text_xs()
                .text_color(muted)
                .child("仅基础权限")
                .into_any_element(),
        )
    };

    col = col.child(detail_section_header(
        "声明权限",
        Some(inst.manifest.permissions.len()),
        perm_summary,
        cx,
    ));

    if inst.manifest.permissions.is_empty() {
        col = col.child(
            inset_group_box(cx).child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(IconName::ShieldCheck)
                            .size(px(13.))
                            .text_color(sem.verified),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("仅基础只读权限，无网络或写盘访问"),
                    ),
            ),
        );
    } else {
        col = col.child(h_flex().w_full().flex_wrap().gap_1p5().children(
            inst.manifest.permissions.iter().map(|perm| {
                let elevated = perm.is_elevated();
                if elevated {
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded(radius)
                        .bg(sem.review.opacity(0.12))
                        .border(BORDER_WIDTH)
                        .border_color(sem.review.opacity(0.45))
                        .child(
                            Icon::new(IconName::ShieldCheck)
                                .size(px(12.))
                                .text_color(sem.review),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(sem.review)
                                .child(perm.display_name()),
                        )
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(sem.review.opacity(0.85))
                                .child(perm.as_str()),
                        )
                        .into_any_element()
                } else {
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded(radius)
                        .bg(cx.theme().sidebar)
                        .border(BORDER_WIDTH)
                        .border_color(border.opacity(0.8))
                        .child(div().text_xs().text_color(fg).child(perm.display_name()))
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(muted)
                                .child(perm.as_str()),
                        )
                        .into_any_element()
                }
            }),
        ));
    }

    col.into_any_element()
}

fn render_detail_files(
    state: &AppState,
    installed: Option<&InstalledPlugin>,
    resolved: Option<&ResolvedRelease>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let (fg, muted, border, list_head, radius, mono) = {
        let t = cx.theme();
        (
            t.foreground,
            t.muted_foreground,
            t.border,
            t.list_head,
            t.radius,
            t.mono_font_family.clone(),
        )
    };
    let sem = semantic_colors(cx);
    let mut col = v_flex().w_full().px_5().py_4().gap_4();

    if let Some(inst) = installed {
        let dir_str = inst
            .install_dir
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "未记录安装目录".to_string());
        let dir_tip = dir_str.clone();
        col = col.child(
            inset_group_box(cx).child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .child(Icon::new(IconName::Folder).size(px(13.)).text_color(muted))
                            .child(div().text_xs().text_color(muted).child("安装目录")),
                    )
                    .child(
                        div()
                            .id("plugin-install-dir-path")
                            .min_w(px(0.))
                            .truncate()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(fg)
                            .tooltip(move |window, cx| {
                                Tooltip::new(dir_tip.clone()).build(window, cx)
                            })
                            .child(dir_str),
                    ),
            ),
        );

        // 校验报告（若刚运行过 verify_plugin）
        if let Some((report_id, report)) = &state.plugins_ui.verify_report
            && report_id == &inst.manifest.id
        {
            let (ok, msg) = match report {
                Ok(n) => (true, format!("SHA-256 完整性校验通过：全部 {n} 个文件一致")),
                Err(e) => (false, format!("SHA-256 校验异常：{e}")),
            };
            let col_s = if ok { sem.verified } else { sem.reject };
            let icon = if ok {
                IconName::ShieldCheck
            } else {
                IconName::TriangleAlert
            };
            col = col.child(
                h_flex()
                    .id("plugins-verify-report")
                    .test_support()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .rounded(radius)
                    .bg(col_s.opacity(0.10))
                    .border(BORDER_WIDTH)
                    .border_color(col_s.opacity(0.42))
                    .child(Icon::new(icon).size(px(14.)).text_color(col_s))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_medium()
                            .text_color(col_s)
                            .child(msg),
                    ),
            );
        }

        // 文件清单
        let verify_btn = (!inst.manifest.files.is_empty()).then(|| {
            let vid = inst.manifest.id.clone();
            Button::new("plugin-files-verify-btn")
                .xsmall()
                .secondary()
                .icon(IconName::ShieldCheck)
                .label("校验 SHA-256")
                .on_click(cx.listener(move |_, _, _, cx| {
                    let app = cx.entity().clone();
                    let id = vid.clone();
                    defer_entity_action(cx, app, move |app, cx| {
                        verify_plugin(app, id, cx);
                    });
                }))
                .into_any_element()
        });

        col = col.child(detail_section_header(
            "受校验文件",
            Some(inst.manifest.files.len()),
            verify_btn,
            cx,
        ));

        if inst.manifest.files.is_empty() {
            col = col.child(
                inset_group_box(cx).child(
                    div()
                        .px_3()
                        .py_2p5()
                        .text_xs()
                        .text_color(muted)
                        .child("该插件不包含需要校验的文件"),
                ),
            );
        } else {
            let mut table = inset_group_box(cx).child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .bg(list_head)
                    .border_b(BORDER_WIDTH)
                    .border_color(border.opacity(0.75))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_medium()
                            .text_color(muted)
                            .child("文件路径"),
                    )
                    .child(
                        h_flex()
                            .w(px(72.))
                            .flex_shrink_0()
                            .justify_end()
                            .text_xs()
                            .font_medium()
                            .text_color(muted)
                            .child("大小"),
                    )
                    .child(
                        h_flex()
                            .w(px(96.))
                            .flex_shrink_0()
                            .justify_end()
                            .text_xs()
                            .font_medium()
                            .text_color(muted)
                            .child("SHA-256"),
                    ),
            );
            for (i, f) in inst.manifest.files.iter().enumerate() {
                let sha_short: String = f.sha256.chars().take(12).collect();
                table = table.child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .when(i > 0, |r| {
                            r.border_t(BORDER_WIDTH).border_color(border.opacity(0.55))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(fg)
                                .child(f.path.clone()),
                        )
                        .child(
                            h_flex()
                                .w(px(72.))
                                .flex_shrink_0()
                                .justify_end()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(muted)
                                .child(format_bytes_human(f.size_bytes)),
                        )
                        .child(
                            h_flex()
                                .w(px(96.))
                                .flex_shrink_0()
                                .justify_end()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(muted)
                                .child(if sha_short.is_empty() {
                                    "—".to_string()
                                } else {
                                    sha_short
                                }),
                        ),
                );
            }
            col = col.child(table);
        }
    } else if let Some(rel) = resolved {
        col = col.child(
            inset_group_box(cx)
                .child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_2()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .border_b(BORDER_WIDTH)
                        .border_color(border.opacity(0.55))
                        .child(div().text_xs().text_color(muted).child("待下载归档"))
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(fg)
                                .child(rel.release.archive.clone()),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_2()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_xs().text_color(muted).child("归档体积"))
                        .child(
                            div()
                                .font_family(mono)
                                .text_xs()
                                .text_color(fg)
                                .child(format_bytes_human(rel.release.size_bytes)),
                        ),
                ),
        );
    } else {
        col = col.child(
            inset_group_box(cx).child(
                div()
                    .px_3()
                    .py_3()
                    .text_xs()
                    .text_color(muted)
                    .child("当前无可展示的文件清单"),
            ),
        );
    }

    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_options_includes_faulted_at_tail_preserving_existing_indices() {
        assert_eq!(STATUS_OPTIONS[0].0, None);
        assert_eq!(STATUS_OPTIONS[1].0, Some("enabled"));
        assert_eq!(STATUS_OPTIONS[2].0, Some("disabled"));
        assert_eq!(STATUS_OPTIONS[3].0, Some("outdated"));
        assert_eq!(STATUS_OPTIONS[4].0, Some("incompatible"));
        assert_eq!(STATUS_OPTIONS[5].0, Some("faulted"));
    }

    #[test]
    fn parse_search_query_recognizes_faulted_outdated_incompatible() {
        let pq = parse_search_query("/faulted /outdated /incompatible bird");
        assert!(pq.only_faulted);
        assert!(pq.only_outdated);
        assert!(pq.only_incompatible);
        assert_eq!(pq.terms, vec!["bird"]);
    }
}
