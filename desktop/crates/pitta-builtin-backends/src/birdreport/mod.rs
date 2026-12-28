//! 观鸟记录中心进程插件（pitta.bundled.birdreport-sync）。
//!
//! 宿主不再内置业务实现：本进程通过 Socket JSON-RPC 2.0 提供中心视图、
//! 右侧检查器绑定节、绑定弹窗与三个动作，账号/记录/绑定库存经 host.storage 持久化。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::birding_sync_core::host::{
    HostRpc, PhotoWriteState, WritebackCounters, ctx_active_folder, ctx_active_photo_rel,
    fetch_library_photo_index, fetch_obs_max, import_atlas_records as core_import_atlas_records,
    load_settings, load_settings_from_ctx_or_host, selected_rel_paths, storage_get, storage_set,
    writeback_species,
};
use crate::birding_sync_core::ui::{
    badge_node, button_node, caption_node, hstack_node, kv_node, notify_effect, section_node,
    start_job_effect, text_node, vstack_node,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use photo_plugin::transport::RpcConnection;
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ImageSource, ListItem, SelectOption, SemanticTone, Spacing,
    TextStyle, Tone, UiEvent, UiNode, UiResponse,
};
use serde_json::{Value, json};

mod api;
mod model;

use model::*;

/// Socket 进程插件协议版本（与宿主 PROCESS_PROTOCOL_VERSION 一致）。
pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-birdreport";
const PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];

const ACTION_OPEN: &str = "view.open_birdreport";
const ACTION_SYNC: &str = "birdreport.sync_now";
const ACTION_BIND: &str = "birdreport.bind_selected";
const SLOT_CENTER: &str = "birdreport";
const SLOT_INSPECTOR: &str = "birdreport_links";
const SLOT_BIND_DIALOG: &str = "birdreport.bind";

const KEY_SESSION: &str = "session";
const KEY_RECORDS: &str = "records";
const KEY_LINKS: &str = "links";
const KEY_PHOTO_INDEX: &str = "photo_index";

pub const JOB_CAPTCHA: &str = "birdreport.captcha";
pub const JOB_LOGIN: &str = "birdreport.login";
pub const JOB_SYNC: &str = "birdreport.sync";
pub const JOB_MATCH_COMPUTE: &str = "birdreport.match_compute";
pub const JOB_MATCH_COMPUTE_REPORT: &str = "birdreport.match_compute_report";
pub const JOB_MATCH_RECORDS: &str = "birdreport.match_apply_records";
pub const JOB_MATCH_REPORTS: &str = "birdreport.match_apply_reports";

fn is_action_slot(slot: &str) -> bool {
    matches!(slot, ACTION_OPEN | ACTION_SYNC | ACTION_BIND)
}

#[derive(Default)]
pub struct PluginState {
    session: Option<Session>,
    records: Option<Vec<StoredRecord>>,
    links: Option<Vec<Link>>,
    photo_index: Option<Vec<IndexedPhoto>>,
    draft_loaded: bool,
    account_input: String,
    password_input: String,
    vercode_input: String,
    remember_draft: bool,
    captcha_auth_token: String,
    captcha_png_b64: Option<String>,
    captcha_error: Option<String>,
    captcha_pending: bool,
    login_pending: bool,
    syncing: bool,
    matching: bool,
    selected_report_key: Option<String>,
    search_query: String,
    year_filter: Option<String>,
    binding_filter: String,
    bind_report_key: Option<String>,
    match_preview: Option<MatchPlan>,
    match_scope: String,
    status_message: Option<String>,
    error_message: Option<String>,
}

fn lock_state(state: &Mutex<PluginState>) -> std::sync::MutexGuard<'_, PluginState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn ensure_loaded_shared<H: HostRpc>(host: &mut H, state: &Mutex<PluginState>) {
    let (need_session, need_records, need_links, need_photo_index) = {
        let guard = lock_state(state);
        (
            guard.session.is_none(),
            guard.records.is_none(),
            guard.links.is_none(),
            guard.photo_index.is_none(),
        )
    };
    if !need_session && !need_records && !need_links && !need_photo_index {
        return;
    }
    let session = need_session.then(|| {
        storage_get(host, KEY_SESSION)
            .and_then(|value| serde_json::from_value::<Session>(value).ok())
            .unwrap_or_default()
    });
    let records = need_records.then(|| {
        storage_get(host, KEY_RECORDS)
            .and_then(|value| serde_json::from_value::<Vec<StoredRecord>>(value).ok())
            .unwrap_or_default()
    });
    let links = need_links.then(|| {
        storage_get(host, KEY_LINKS)
            .and_then(|value| serde_json::from_value::<Vec<Link>>(value).ok())
            .unwrap_or_default()
    });
    let photo_index = need_photo_index.then(|| {
        storage_get(host, KEY_PHOTO_INDEX)
            .and_then(|value| serde_json::from_value::<Vec<IndexedPhoto>>(value).ok())
            .unwrap_or_default()
    });
    let mut guard = lock_state(state);
    if guard.session.is_none()
        && let Some(session) = session
    {
        if !guard.draft_loaded {
            guard.remember_draft = session.remember_account;
            guard.account_input = if session.remember_account {
                session.account.clone()
            } else {
                String::new()
            };
            guard.draft_loaded = true;
        }
        guard.session = Some(session);
    }
    if guard.records.is_none()
        && let Some(records) = records
    {
        guard.records = Some(records);
    }
    if guard.links.is_none()
        && let Some(links) = links
    {
        guard.links = Some(links);
    }
    if guard.photo_index.is_none()
        && let Some(photo_index) = photo_index
    {
        guard.photo_index = Some(photo_index);
    }
}

fn save_session_val<H: HostRpc>(host: &mut H, session: &Session) -> Result<(), String> {
    let value = serde_json::to_value(session).map_err(|err| err.to_string())?;
    storage_set(host, KEY_SESSION, &value)
}

fn save_records_val<H: HostRpc>(host: &mut H, records: &[StoredRecord]) -> Result<(), String> {
    let value = serde_json::to_value(records).map_err(|err| err.to_string())?;
    storage_set(host, KEY_RECORDS, &value)
}

fn save_links_val<H: HostRpc>(host: &mut H, links: &[Link]) -> Result<(), String> {
    let value = serde_json::to_value(links).map_err(|err| err.to_string())?;
    storage_set(host, KEY_LINKS, &value)
}

fn save_photo_index_val<H: HostRpc>(host: &mut H, index: &[IndexedPhoto]) -> Result<(), String> {
    let value = serde_json::to_value(index).map_err(|err| err.to_string())?;
    storage_set(host, KEY_PHOTO_INDEX, &value)
}

fn save_session<H: HostRpc>(host: &mut H, state: &PluginState) -> Result<(), String> {
    let session = state.session.clone().unwrap_or_default();
    save_session_val(host, &session)
}

fn save_links<H: HostRpc>(host: &mut H, state: &PluginState) -> Result<(), String> {
    let links = state.links.clone().unwrap_or_default();
    save_links_val(host, &links)
}

// ============================================================================
// UI 渲染
// ============================================================================

fn render_slot_response_with_settings(
    state: &mut PluginState,
    slot: &str,
    ctx: &Value,
    settings: Settings,
) -> Result<UiResponse, String> {
    if is_action_slot(slot) {
        return action_response(state, slot, ctx);
    }
    let tree = match slot {
        SLOT_CENTER => render_center(state, ctx, settings)?,
        SLOT_INSPECTOR => render_inspector(state, ctx),
        SLOT_BIND_DIALOG => render_bind_dialog(state, ctx),
        other => vstack_node(
            Spacing::Sm,
            vec![caption_node(format!("未知槽位：{other}"), Tone::Muted)],
        ),
    };
    Ok(UiResponse {
        tree: Some(tree),
        effects: Vec::new(),
    })
}

fn link_display(
    link: &Link,
    records: &[StoredRecord],
    reports: &HashMap<String, ReportSummary>,
) -> (String, String) {
    crate::birding_sync_core::model::link_display(link, records, reports, "整份观鸟报告")
}

fn filtered_reports<'a>(
    reports: &'a [ReportSummary],
    state: &PluginState,
) -> Vec<&'a ReportSummary> {
    crate::birding_sync_core::model::filtered_reports(
        reports,
        &state.search_query,
        state.year_filter.as_deref(),
        state.binding_filter.as_str(),
    )
}

fn render_center(
    state: &mut PluginState,
    ctx: &Value,
    settings: Settings,
) -> Result<UiNode, String> {
    let session = state.session.clone().unwrap_or_default();
    let logged_in = session.is_logged_in();
    let mut root: Vec<UiNode> = Vec::new();

    let mut header_children = vec![
        text_node("观鸟记录中心", TextStyle::Title, Tone::Primary),
        badge_node(
            if logged_in { "已登录" } else { "未登录" },
            if logged_in {
                SemanticTone::Success
            } else {
                SemanticTone::Neutral
            },
        ),
    ];
    if logged_in {
        let display_name = if session.username.trim().is_empty() {
            session.account.clone()
        } else {
            session.username.clone()
        };
        if !display_name.trim().is_empty() {
            header_children.push(caption_node(display_name, Tone::Primary));
        }
        header_children.push(button_node(
            "birdreport.sync",
            if state.syncing {
                "同步中"
            } else {
                "同步记录"
            },
            ButtonVariant::Primary,
            state.syncing,
        ));
        header_children.push(button_node(
            "birdreport.logout",
            "退出登录",
            ButtonVariant::Ghost,
            false,
        ));
    }
    root.push(hstack_node(Spacing::Sm, Align::Center, header_children));
    if let Some(err) = state.error_message.clone() {
        root.push(caption_node(err, Tone::Danger));
    } else if let Some(msg) = state.status_message.clone() {
        root.push(caption_node(msg, Tone::Muted));
    }

    if !logged_in {
        let captcha_node = if let Some(b64) = state.captcha_png_b64.clone() {
            UiNode::Image {
                source: ImageSource::Base64Png { data: b64 },
                aspect: Some(2.5),
                clickable_action: Some("login.captcha".to_string()),
                overlays: Vec::new(),
            }
        } else {
            caption_node("尚未获取验证码", Tone::Muted)
        };
        let mut login_children = vec![
            UiNode::TextInput {
                id: "login.account".to_string(),
                placeholder: "账号".to_string(),
                value: state.account_input.clone(),
                secret: false,
            },
            UiNode::TextInput {
                id: "login.password".to_string(),
                placeholder: "密码".to_string(),
                value: String::new(),
                secret: true,
            },
            UiNode::TextInput {
                id: "login.vercode".to_string(),
                placeholder: "验证码".to_string(),
                value: state.vercode_input.clone(),
                secret: false,
            },
        ];
        login_children.push(hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                captcha_node,
                vstack_node(
                    Spacing::Sm,
                    vec![
                        button_node(
                            "login.captcha",
                            if state.captcha_png_b64.is_some() {
                                "刷新验证码"
                            } else {
                                "获取验证码"
                            },
                            ButtonVariant::Secondary,
                            state.captcha_pending,
                        ),
                        button_node(
                            "login.submit",
                            if state.login_pending {
                                "登录中"
                            } else {
                                "登录"
                            },
                            ButtonVariant::Primary,
                            state.login_pending,
                        ),
                    ],
                ),
            ],
        ));
        login_children.push(UiNode::Toggle {
            id: "login.remember".to_string(),
            label: "记住账号".to_string(),
            checked: state.remember_draft,
        });
        if let Some(err) = state.captcha_error.clone() {
            login_children.push(caption_node(err, Tone::Danger));
        }
        root.push(section_node("登录中国观鸟记录中心", login_children));
        return Ok(vstack_node(Spacing::Md, root));
    }

    let records = state.records.clone().unwrap_or_default();
    let links = state.links.clone().unwrap_or_default();
    let reports = build_reports(&records, &links);
    let selected_key = state
        .selected_report_key
        .clone()
        .filter(|key| reports.iter().any(|r| &r.report_key == key))
        .or_else(|| reports.first().map(|r| r.report_key.clone()));
    state.selected_report_key = selected_key.clone();
    let active_link_count = links.iter().filter(|l| l.is_active()).count();
    let mut account_children = vec![
        kv_node(
            "当前账号",
            if session.username.trim().is_empty() {
                session.account.clone()
            } else {
                session.username.clone()
            },
        ),
        kv_node(
            "最近同步",
            session
                .last_sync_at
                .clone()
                .unwrap_or_else(|| "尚未同步".to_string()),
        ),
        kv_node(
            "官方统计",
            format!(
                "物种 {}  报告 {}  记录 {}",
                session.official_species_count,
                session.official_report_count,
                session.official_record_count
            ),
        ),
        kv_node(
            "本地缓存",
            format!(
                "观鸟报告 {}  物种记录 {}  活跃绑定 {}",
                reports.len(),
                records.len(),
                active_link_count
            ),
        ),
        kv_node(
            "匹配设置",
            format!(
                "时间容差 {} 分钟  自动反写 {}  合并图谱 {}",
                settings.time_tolerance_minutes,
                if settings.auto_writeback_species {
                    "开"
                } else {
                    "关"
                },
                if settings.sync_to_atlas { "开" } else { "关" },
            ),
        ),
    ];
    account_children.push(kv_node(
        "照片索引",
        format!(
            "已缓存 {} 张照片的拍摄时间与物种",
            state.photo_index.as_ref().map_or(0, Vec::len)
        ),
    ));
    root.push(section_node("账号与同步", account_children));

    let mut reports_children: Vec<UiNode> = Vec::new();
    let mut select_options = vec![SelectOption {
        value: String::new(),
        label: "全部年份".to_string(),
    }];
    for year in available_years(&reports) {
        select_options.push(SelectOption {
            value: year.clone(),
            label: year,
        });
    }
    reports_children.push(hstack_node(
        Spacing::Sm,
        Align::Center,
        vec![
            UiNode::TextInput {
                id: "reports.search".to_string(),
                placeholder: "搜索日期或地点".to_string(),
                value: state.search_query.clone(),
                secret: false,
            },
            UiNode::Select {
                id: "reports.year".to_string(),
                label: "年份".to_string(),
                value: state.year_filter.clone().unwrap_or_default(),
                options: select_options,
            },
        ],
    ));
    reports_children.push(hstack_node(
        Spacing::Sm,
        Align::Center,
        vec![
            UiNode::Select {
                id: "reports.binding".to_string(),
                label: "绑定".to_string(),
                value: if state.binding_filter.is_empty() {
                    "all".to_string()
                } else {
                    state.binding_filter.clone()
                },
                options: vec![
                    SelectOption {
                        value: "all".to_string(),
                        label: "全部报告".to_string(),
                    },
                    SelectOption {
                        value: "bound".to_string(),
                        label: "已绑定照片".to_string(),
                    },
                    SelectOption {
                        value: "unbound".to_string(),
                        label: "未绑定照片".to_string(),
                    },
                ],
            },
            button_node(
                "birdreport.match.compute",
                if state.matching {
                    "计算中"
                } else {
                    "时间窗匹配"
                },
                ButtonVariant::Secondary,
                reports.is_empty() || state.matching,
            ),
        ],
    ));
    if reports.is_empty() {
        reports_children.push(caption_node(
            "暂无观鸟记录，请先同步观鸟记录中心",
            Tone::Muted,
        ));
    } else {
        let filtered = filtered_reports(&reports, state);
        let items: Vec<ListItem> = filtered
            .iter()
            .map(|report| ListItem {
                id: report.report_key.clone(),
                title: format!(
                    "{} {}",
                    report_date_label(report),
                    report_location_label(report)
                ),
                subtitle: Some(format!(
                    "物种 {}  记录 {}  个体 {}  照片 {}",
                    report.species_count,
                    report.record_count,
                    report.total_individuals,
                    report.total_bound_photos
                )),
                badge: if report.total_bound_photos > 0 {
                    Some(format!("{} 张", report.total_bound_photos))
                } else {
                    None
                },
                action_id: Some(format!("birdreport.select:{}", report.report_key)),
            })
            .collect();
        reports_children.push(UiNode::ScrollArea {
            max_height: Some(300.0),
            child: Box::new(UiNode::List {
                items,
                empty_text: "没有符合条件的观鸟报告".to_string(),
            }),
        });
    }
    root.push(section_node("观鸟记录", reports_children));

    let selected_count = selected_rel_paths(ctx).len();
    if let Some(selected_key) = selected_key {
        if let Some(report) = reports
            .iter()
            .find(|r| r.report_key == selected_key)
            .cloned()
        {
            let recs = records_of_report(&records, &report.report_key);
            let mut detail_children = vec![
                kv_node("时间", report_date_label(&report)),
                kv_node("地点", report_location_label(&report)),
                kv_node(
                    "统计",
                    format!(
                        "物种 {}  记录 {}  个体 {}  绑定照片 {}",
                        report.species_count,
                        report.record_count,
                        report.total_individuals,
                        report.total_bound_photos
                    ),
                ),
                hstack_node(
                    Spacing::Sm,
                    Align::Center,
                    vec![
                        button_node(
                            "birdreport.bind.report",
                            "绑定选中照片到整份报告",
                            ButtonVariant::Secondary,
                            selected_count == 0,
                        ),
                        button_node(
                            "birdreport.match.compute_report",
                            if state.matching {
                                "计算中"
                            } else {
                                "匹配当前报告"
                            },
                            ButtonVariant::Secondary,
                            state.matching,
                        ),
                    ],
                ),
            ];
            let record_items: Vec<ListItem> = recs
                .iter()
                .map(|rec| ListItem {
                    id: rec.record_uid.clone(),
                    title: if rec.species_cn.trim().is_empty() {
                        rec.raw_taxon_name.clone()
                    } else {
                        rec.species_cn.clone()
                    },
                    subtitle: Some(format!(
                        "{} {}  数量 {}",
                        if rec.obs_date.trim().is_empty() {
                            rec.start_time.trim().to_string()
                        } else {
                            rec.obs_date.trim().to_string()
                        },
                        rec.point_name.trim(),
                        rec.taxon_count.max(1)
                    )),
                    badge: None,
                    action_id: Some(format!("birdreport.bind.record:{}", rec.record_uid)),
                })
                .collect();
            detail_children.push(caption_node("点击鸟种记录绑定选中照片", Tone::Muted));
            detail_children.push(UiNode::List {
                items: record_items,
                empty_text: "该报告暂无鸟种记录".to_string(),
            });
            root.push(section_node("报告详情", detail_children));

            let report_map: HashMap<String, ReportSummary> = reports
                .iter()
                .cloned()
                .map(|r| (r.report_key.clone(), r))
                .collect();
            let bound_links: Vec<&Link> = links
                .iter()
                .filter(|l| l.is_active() && l.report_key == report.report_key)
                .collect();
            if !bound_links.is_empty() {
                let mut bound_children = Vec::new();
                for link in bound_links {
                    let (title, subtitle) = link_display(link, &records, &report_map);
                    bound_children.push(hstack_node(
                        Spacing::Sm,
                        Align::Center,
                        vec![
                            vstack_node(
                                Spacing::Xs,
                                vec![
                                    text_node(title, TextStyle::Body, Tone::Primary),
                                    caption_node(subtitle, Tone::Muted),
                                ],
                            ),
                            button_node(
                                unbind_action_id(link),
                                "解绑",
                                ButtonVariant::Ghost,
                                false,
                            ),
                        ],
                    ));
                }
                root.push(section_node("已绑定照片", bound_children));
            }
        }
    }

    if let Some(plan) = state.match_preview.clone() {
        let mut preview_children = vec![caption_node(
            format!(
                "范围 {}  细记录 {} 项  大记录 {} 项",
                state.match_scope,
                plan.record_matches.len(),
                plan.report_matches.len()
            ),
            Tone::Secondary,
        )];
        let record_items: Vec<ListItem> = plan
            .record_matches
            .iter()
            .enumerate()
            .map(|(i, m)| ListItem {
                id: format!("mr:{i}"),
                title: format!("{} {}", m.species_cn, m.latin_name),
                subtitle: Some(format!("{}  {}", m.rel_path, m.match_reason)),
                badge: None,
                action_id: None,
            })
            .collect();
        if !record_items.is_empty() {
            preview_children.push(UiNode::List {
                items: record_items,
                empty_text: String::new(),
            });
        }
        let report_items: Vec<ListItem> = plan
            .report_matches
            .iter()
            .enumerate()
            .map(|(i, m)| ListItem {
                id: format!("mp:{i}"),
                title: "整份观鸟报告".to_string(),
                subtitle: Some(format!("{}  {}", m.rel_path, m.match_reason)),
                badge: None,
                action_id: None,
            })
            .collect();
        if !report_items.is_empty() {
            preview_children.push(UiNode::List {
                items: report_items,
                empty_text: String::new(),
            });
        }
        preview_children.push(hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                button_node(
                    "birdreport.match.apply_records",
                    "应用细记录匹配",
                    ButtonVariant::Primary,
                    plan.record_matches.is_empty(),
                ),
                button_node(
                    "birdreport.match.apply_reports",
                    "应用大记录匹配",
                    ButtonVariant::Secondary,
                    plan.report_matches.is_empty(),
                ),
                button_node(
                    "birdreport.match.clear",
                    "清除预览",
                    ButtonVariant::Ghost,
                    false,
                ),
            ],
        ));
        root.push(section_node("时间窗匹配预览", preview_children));
    }

    Ok(vstack_node(Spacing::Md, root))
}

fn render_inspector(state: &PluginState, ctx: &Value) -> UiNode {
    let rel = ctx_active_photo_rel(ctx);
    let Some(rel) = rel else {
        return vstack_node(Spacing::Sm, vec![caption_node("未选择照片", Tone::Muted)]);
    };
    let folder = ctx_active_folder(ctx)
        .map(|f| normalize_folder(&f))
        .unwrap_or_default();
    let records = state.records.clone().unwrap_or_default();
    let links = state.links.clone().unwrap_or_default();
    let reports = build_reports(&records, &links);
    let report_map: HashMap<String, ReportSummary> = reports
        .iter()
        .cloned()
        .map(|r| (r.report_key.clone(), r))
        .collect();
    let matching: Vec<&Link> = links
        .iter()
        .filter(|l| {
            l.is_active() && normalize_folder(&l.folder) == folder && l.norm_rel_path() == rel
        })
        .collect();
    let mut children = Vec::new();
    if matching.is_empty() {
        children.push(caption_node("未绑定观鸟记录", Tone::Muted));
    } else {
        for link in matching {
            let (title, subtitle) = link_display(link, &records, &report_map);
            children.push(hstack_node(
                Spacing::Sm,
                Align::Center,
                vec![
                    vstack_node(
                        Spacing::Xs,
                        vec![
                            text_node(title, TextStyle::Body, Tone::Primary),
                            caption_node(subtitle, Tone::Muted),
                        ],
                    ),
                    button_node(unbind_action_id(link), "解绑", ButtonVariant::Ghost, false),
                ],
            ));
        }
    }
    children.push(button_node(
        "birdreport.open_bind",
        "绑定到观鸟记录",
        ButtonVariant::Secondary,
        false,
    ));
    vstack_node(Spacing::Sm, children)
}

fn render_bind_dialog(state: &mut PluginState, ctx: &Value) -> UiNode {
    let records = state.records.clone().unwrap_or_default();
    let links = state.links.clone().unwrap_or_default();
    let reports = build_reports(&records, &links);
    let selected = selected_rel_paths(ctx);
    let valid_key = |key: &String| reports.iter().any(|r| &r.report_key == key);
    let bind_key = state
        .bind_report_key
        .clone()
        .filter(valid_key)
        .or_else(|| state.selected_report_key.clone().filter(valid_key))
        .or_else(|| reports.first().map(|r| r.report_key.clone()));
    state.bind_report_key = bind_key.clone();

    let mut children = vec![
        text_node("绑定选中照片到观鸟记录", TextStyle::Title, Tone::Primary),
        if selected.is_empty() {
            caption_node("未选择照片", Tone::Warning)
        } else {
            caption_node(format!("已选 {} 张照片", selected.len()), Tone::Secondary)
        },
    ];
    if reports.is_empty() {
        children.push(caption_node(
            "暂无可绑定的观鸟报告，请先同步观鸟记录中心",
            Tone::Muted,
        ));
    } else {
        children.push(UiNode::Select {
            id: "bind.report".to_string(),
            label: "观鸟报告".to_string(),
            value: bind_key.clone().unwrap_or_default(),
            options: reports
                .iter()
                .map(|r| SelectOption {
                    value: r.report_key.clone(),
                    label: report_option_label(r),
                })
                .collect(),
        });
        if let Some(key) = bind_key {
            let recs = records_of_report(&records, &key);
            children.push(caption_node("点击鸟种记录完成绑定", Tone::Muted));
            let items: Vec<ListItem> = recs
                .iter()
                .map(|rec| ListItem {
                    id: rec.record_uid.clone(),
                    title: if rec.species_cn.trim().is_empty() {
                        rec.raw_taxon_name.clone()
                    } else {
                        rec.species_cn.clone()
                    },
                    subtitle: Some(format!(
                        "{} {}  数量 {}",
                        if rec.obs_date.trim().is_empty() {
                            rec.start_time.trim().to_string()
                        } else {
                            rec.obs_date.trim().to_string()
                        },
                        rec.point_name.trim(),
                        rec.taxon_count.max(1)
                    )),
                    badge: None,
                    action_id: Some(format!("birdreport.bind.record:{}", rec.record_uid)),
                })
                .collect();
            children.push(UiNode::List {
                items,
                empty_text: "该报告暂无鸟种记录".to_string(),
            });
            children.push(button_node(
                "birdreport.bind.report",
                "绑定整份报告",
                ButtonVariant::Primary,
                selected.is_empty(),
            ));
        }
    }
    children.push(button_node(
        "birdreport.bind.close",
        "取消",
        ButtonVariant::Ghost,
        false,
    ));
    vstack_node(Spacing::Sm, children)
}

// ============================================================================
// 动作与事件
// ============================================================================

fn action_response(state: &mut PluginState, slot: &str, ctx: &Value) -> Result<UiResponse, String> {
    match slot {
        ACTION_OPEN => Ok(UiResponse {
            tree: None,
            effects: vec![HostEffect::OpenCenterView {
                slot_id: SLOT_CENTER.to_string(),
            }],
        }),
        ACTION_SYNC => {
            let logged_in = state
                .session
                .as_ref()
                .map(Session::is_logged_in)
                .unwrap_or(false);
            if !logged_in {
                Ok(UiResponse {
                    tree: None,
                    effects: vec![
                        HostEffect::OpenCenterView {
                            slot_id: SLOT_CENTER.to_string(),
                        },
                        notify_effect("请先登录中国观鸟记录中心", true),
                    ],
                })
            } else if state.syncing {
                Ok(UiResponse {
                    tree: None,
                    effects: vec![
                        HostEffect::OpenCenterView {
                            slot_id: SLOT_CENTER.to_string(),
                        },
                        notify_effect("观鸟记录同步正在进行中", false),
                    ],
                })
            } else {
                state.syncing = true;
                state.error_message = None;
                Ok(UiResponse {
                    tree: None,
                    effects: vec![
                        HostEffect::OpenCenterView {
                            slot_id: SLOT_CENTER.to_string(),
                        },
                        start_job_effect(JOB_SYNC, "同步观鸟记录中心", true),
                    ],
                })
            }
        }
        ACTION_BIND => {
            if selected_rel_paths(ctx).is_empty() {
                Ok(UiResponse {
                    tree: None,
                    effects: vec![notify_effect("请先选择要绑定的照片", true)],
                })
            } else {
                let records = state.records.clone().unwrap_or_default();
                let links = state.links.clone().unwrap_or_default();
                let reports = build_reports(&records, &links);
                state.bind_report_key = state
                    .selected_report_key
                    .clone()
                    .filter(|k| reports.iter().any(|r| &r.report_key == k))
                    .or_else(|| reports.first().map(|r| r.report_key.clone()));
                Ok(UiResponse {
                    tree: None,
                    effects: vec![HostEffect::OpenDialog {
                        dialog_id: SLOT_BIND_DIALOG.to_string(),
                    }],
                })
            }
        }
        _ => Ok(UiResponse {
            tree: None,
            effects: Vec::new(),
        }),
    }
}

fn handle_event<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    slot: &str,
    event: UiEvent,
    ctx: &Value,
) -> Result<UiResponse, String> {
    if is_action_slot(slot) {
        return action_response(state, slot, ctx);
    }
    let mut effects: Vec<HostEffect> = Vec::new();
    let mut close = false;
    match event {
        UiEvent::Click { id } => {
            close = process_click(host, state, slot, &id, ctx, &mut effects)?;
        }
        UiEvent::SelectChanged { id, value } => match id.as_str() {
            "reports.year" => {
                let trimmed = value.trim();
                state.year_filter = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            "reports.binding" => {
                state.binding_filter = match value.trim() {
                    "bound" => "bound".to_string(),
                    "unbound" => "unbound".to_string(),
                    _ => "all".to_string(),
                };
            }
            "bind.report" => {
                state.bind_report_key = Some(value);
            }
            _ => {}
        },
        UiEvent::TextChanged { id, value } => {
            apply_text_change(state, &id, value);
        }
        UiEvent::TextSubmitted { id, value } => {
            apply_text_change(state, &id, value);
            if id == "login.vercode" {
                start_login_click(state, &mut effects);
            }
        }
        UiEvent::ToggleChanged { id, checked } => {
            if id == "login.remember" {
                state.remember_draft = checked;
            }
        }
        UiEvent::Mount
        | UiEvent::ContextChanged
        | UiEvent::SliderChanged { .. }
        | UiEvent::TabChanged { .. }
        | UiEvent::RowClick { .. }
        | UiEvent::SearchChanged { .. } => {}
    }
    if close {
        return Ok(UiResponse {
            tree: None,
            effects,
        });
    }
    let mut response = {
        let settings = if slot == SLOT_CENTER {
            load_settings_from_ctx_or_host(host, ctx)
        } else {
            Settings::default()
        };
        render_slot_response_with_settings(state, slot, ctx, settings)?
    };
    if !effects.is_empty() {
        effects.append(&mut response.effects);
        response.effects = effects;
    }
    Ok(response)
}

fn apply_text_change(state: &mut PluginState, id: &str, value: String) {
    match id {
        "login.account" => state.account_input = value,
        "login.password" => state.password_input = value,
        "login.vercode" => state.vercode_input = value,
        "reports.search" => state.search_query = value,
        _ => {}
    }
}

fn start_login_click(state: &mut PluginState, effects: &mut Vec<HostEffect>) {
    if state.login_pending {
        return;
    }
    if state.account_input.trim().is_empty()
        || state.password_input.is_empty()
        || state.vercode_input.trim().is_empty()
    {
        let msg = "请完整填写账号、密码与验证码";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return;
    }
    if state.captcha_auth_token.trim().is_empty() {
        let msg = "请先获取验证码";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return;
    }
    state.login_pending = true;
    state.error_message = None;
    effects.push(start_job_effect(JOB_LOGIN, "登录观鸟记录中心", true));
}

fn process_click<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    slot: &str,
    id: &str,
    ctx: &Value,
    effects: &mut Vec<HostEffect>,
) -> Result<bool, String> {
    let mut close = false;
    match id {
        "login.captcha" => {
            if !state.captcha_pending {
                state.captcha_pending = true;
                state.captcha_error = None;
                state.error_message = None;
                effects.push(start_job_effect(JOB_CAPTCHA, "获取验证码", true));
            }
        }
        "login.submit" => {
            start_login_click(state, effects);
        }
        "birdreport.sync" => {
            let logged_in = state
                .session
                .as_ref()
                .map(Session::is_logged_in)
                .unwrap_or(false);
            if !logged_in {
                let msg = "请先登录中国观鸟记录中心";
                state.error_message = Some(msg.to_string());
                effects.push(notify_effect(msg, true));
            } else if state.syncing {
                effects.push(notify_effect("观鸟记录同步正在进行中", false));
            } else {
                state.syncing = true;
                state.error_message = None;
                effects.push(start_job_effect(JOB_SYNC, "同步观鸟记录中心", true));
            }
        }
        "birdreport.logout" => {
            if let Some(session) = state.session.as_mut() {
                session.token.clear();
                session.username.clear();
                session.member_id = 0;
                if !session.remember_account {
                    session.account.clear();
                }
            }
            save_session(host, state)?;
            state.password_input.clear();
            state.vercode_input.clear();
            state.captcha_auth_token.clear();
            state.captcha_png_b64 = None;
            state.captcha_error = None;
            state.error_message = None;
            if let Some(session) = state.session.as_ref() {
                state.remember_draft = session.remember_account;
                state.account_input = if session.remember_account {
                    session.account.clone()
                } else {
                    String::new()
                };
            }
            let msg = "已退出观鸟记录中心账号（本地记录与照片绑定已保留）";
            state.status_message = Some(msg.to_string());
            effects.push(notify_effect(msg, false));
        }
        "birdreport.match.compute" | "birdreport.match.compute_report" => {
            if !state.matching {
                let single = id == "birdreport.match.compute_report";
                state.matching = true;
                state.error_message = None;
                state.status_message = Some("正在计算时间窗匹配".to_string());
                effects.push(start_job_effect(
                    if single {
                        JOB_MATCH_COMPUTE_REPORT
                    } else {
                        JOB_MATCH_COMPUTE
                    },
                    if single {
                        "匹配当前观鸟报告"
                    } else {
                        "计算时间窗匹配"
                    },
                    false,
                ));
            }
        }
        "birdreport.match.apply_records" => {
            let has = state
                .match_preview
                .as_ref()
                .map(|p| !p.record_matches.is_empty())
                .unwrap_or(false);
            if !has {
                effects.push(notify_effect(
                    "没有可应用的细记录匹配，请先计算时间窗匹配",
                    true,
                ));
            } else {
                effects.push(start_job_effect(JOB_MATCH_RECORDS, "应用细记录匹配", false));
            }
        }
        "birdreport.match.apply_reports" => {
            let has = state
                .match_preview
                .as_ref()
                .map(|p| !p.report_matches.is_empty())
                .unwrap_or(false);
            if !has {
                effects.push(notify_effect(
                    "没有可应用的大记录匹配，请先计算时间窗匹配",
                    true,
                ));
            } else {
                effects.push(start_job_effect(JOB_MATCH_REPORTS, "应用大记录匹配", false));
            }
        }
        "birdreport.match.clear" => {
            state.match_preview = None;
            state.match_scope.clear();
            state.status_message = Some("已清除匹配预览".to_string());
        }
        "birdreport.open_bind" => {
            let records = state.records.clone().unwrap_or_default();
            let links = state.links.clone().unwrap_or_default();
            let reports = build_reports(&records, &links);
            state.bind_report_key = state
                .selected_report_key
                .clone()
                .filter(|k| reports.iter().any(|r| &r.report_key == k))
                .or_else(|| reports.first().map(|r| r.report_key.clone()));
            effects.push(HostEffect::OpenDialog {
                dialog_id: SLOT_BIND_DIALOG.to_string(),
            });
        }
        "birdreport.bind.close" => {
            effects.push(HostEffect::CloseDialog);
            close = true;
        }
        "birdreport.bind.report" => {
            if selected_rel_paths(ctx).is_empty() {
                effects.push(notify_effect("请先选择要绑定的照片", true));
            } else {
                let report_key = if slot == SLOT_BIND_DIALOG {
                    state.bind_report_key.clone()
                } else {
                    state.selected_report_key.clone()
                };
                if let Some(report_key) = report_key.filter(|k| !k.trim().is_empty()) {
                    if slot == SLOT_BIND_DIALOG {
                        effects.push(HostEffect::CloseDialog);
                        close = true;
                    }
                    effects.push(start_job_effect(
                        format!("birdreport.bind_report:{report_key}"),
                        "绑定照片到整份观鸟报告",
                        false,
                    ));
                } else {
                    effects.push(notify_effect("请先选择观鸟报告", true));
                }
            }
        }
        _ => {
            if let Some(rest) = id.strip_prefix("birdreport.select:") {
                state.selected_report_key = Some(rest.to_string());
            } else if let Some(uid) = id.strip_prefix("birdreport.bind.record:") {
                let records = state.records.clone().unwrap_or_default();
                if let Some(rec) = records.iter().find(|r| r.record_uid == uid).cloned() {
                    if selected_rel_paths(ctx).is_empty() {
                        effects.push(notify_effect("请先选择要绑定的照片", true));
                    } else {
                        let label = format!(
                            "绑定照片到「{}」",
                            if rec.species_cn.trim().is_empty() {
                                rec.raw_taxon_name.clone()
                            } else {
                                rec.species_cn.clone()
                            }
                        );
                        if slot == SLOT_BIND_DIALOG {
                            effects.push(HostEffect::CloseDialog);
                            close = true;
                        }
                        effects.push(start_job_effect(
                            format!("birdreport.bind_record:{}", rec.record_uid),
                            label,
                            false,
                        ));
                    }
                } else {
                    effects.push(notify_effect("未找到目标鸟种记录", true));
                }
            } else if let Some(rest) = id.strip_prefix("birdreport.unbind:") {
                let mut links = state.links.clone().unwrap_or_default();
                if let Some(idx) = find_link_by_token(&links, rest) {
                    let was_auto = links[idx].bind_source == "auto";
                    let now = chrono::Utc::now().to_rfc3339();
                    if unbind_link(&mut links, idx, &now) {
                        state.links = Some(links);
                        save_links(host, state)?;
                        let msg = if was_auto {
                            "已解绑观鸟记录关联（自动匹配不会再次绑回）"
                        } else {
                            "已解绑观鸟记录关联（本地照片与已有识别结果不受影响）"
                        };
                        state.status_message = Some(msg.to_string());
                        effects.push(notify_effect(msg, false));
                    }
                } else {
                    effects.push(notify_effect("未找到目标绑定记录", true));
                }
            }
        }
    }
    Ok(close)
}

fn unbind_action_id(link: &Link) -> String {
    format!("birdreport.unbind:{}", unbind_token(link))
}

// ============================================================================
// 时间窗匹配与物种反写
// ============================================================================

fn refresh_photo_index_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<(), String> {
    let Some((folder, entries)) = fetch_library_photo_index(host) else {
        return Ok(());
    };
    let updated_index = {
        let mut guard = lock_state(state);
        let mut index = guard.photo_index.take().unwrap_or_default();
        let folder_norm = normalize_folder(&folder);
        index.retain(|entry| normalize_folder(&entry.folder) != folder_norm);
        index.extend(entries);
        let snapshot = index.clone();
        guard.photo_index = Some(index);
        snapshot
    };
    save_photo_index_val(host, &updated_index)?;
    Ok(())
}

fn compute_match_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    single_report: bool,
) -> Result<String, String> {
    refresh_photo_index_shared(host, state)?;
    let _ = ctx;
    let (records, links, selected_report_key, photo_index) = {
        let guard = lock_state(state);
        (
            guard.records.clone().unwrap_or_default(),
            guard.links.clone().unwrap_or_default(),
            guard.selected_report_key.clone(),
            guard.photo_index.clone().unwrap_or_default(),
        )
    };
    let all_reports = build_reports(&records, &links);
    if all_reports.is_empty() {
        return Err("暂无可匹配的观鸟报告，请先同步观鸟记录中心".to_string());
    }
    let reports: Vec<ReportSummary> = if single_report {
        selected_report_key
            .and_then(|key| all_reports.iter().find(|r| r.report_key == key).cloned())
            .into_iter()
            .collect()
    } else {
        all_reports.clone()
    };
    if reports.is_empty() {
        return Err("请先选择一份观鸟报告".to_string());
    }
    let settings = load_settings(host);
    let candidates: Vec<MatchPhotoCandidate> = photo_index
        .into_iter()
        .map(|entry| MatchPhotoCandidate {
            folder: entry.folder,
            rel_path: entry.rel_path,
            date_taken: entry.date_taken,
            species_names: entry.species_names,
        })
        .collect();
    let plan = compute_match_plan_for_reports(
        &reports,
        &records,
        &candidates,
        &links,
        settings.time_tolerance_minutes,
    );
    let rec_n = plan.record_matches.len();
    let rep_n = plan.report_matches.len();
    let scope = if single_report {
        "当前报告".to_string()
    } else {
        format!("全部 {} 份报告", reports.len())
    };
    let msg = if plan.total_matches() == 0 {
        "未发现新的可匹配照片（可调大时间容差或先浏览照片库目录）".to_string()
    } else {
        format!("匹配预览就绪：物种细记录命中 {rec_n} 项，大记录时间窗命中 {rep_n} 项")
    };
    {
        let mut guard = lock_state(state);
        guard.match_scope = scope;
        guard.match_preview = Some(plan);
    }
    Ok(msg)
}

// writeback_species / fetch_obs_max 已抽离至 photo_plugin_birding_sync_core::host

// ============================================================================
// 后台任务
// ============================================================================

fn handle_background_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    job_id: &str,
    ctx: &Value,
) -> Result<Vec<HostEffect>, String> {
    match job_id {
        JOB_CAPTCHA => job_captcha_shared(state),
        JOB_LOGIN => job_login_shared(host, state),
        JOB_SYNC => job_sync_shared(host, state),
        JOB_MATCH_COMPUTE => job_compute_match_shared(host, state, ctx, false),
        JOB_MATCH_COMPUTE_REPORT => job_compute_match_shared(host, state, ctx, true),
        JOB_MATCH_RECORDS => job_apply_match_shared(host, state, ctx, true, false),
        JOB_MATCH_REPORTS => job_apply_match_shared(host, state, ctx, false, true),
        other => {
            if let Some(uid) = other.strip_prefix("birdreport.bind_record:") {
                job_bind_record_shared(host, state, ctx, uid)
            } else if let Some(report_key) = other.strip_prefix("birdreport.bind_report:") {
                job_bind_report_shared(host, state, ctx, report_key)
            } else {
                Ok(vec![notify_effect(format!("未知后台任务：{other}"), true)])
            }
        }
    }
}

fn captcha_to_png_b64(bytes: &[u8]) -> Result<String, String> {
    let image =
        image::load_from_memory(bytes).map_err(|err| format!("验证码图片解析失败: {err}"))?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|err| format!("验证码图片转码失败: {err}"))?;
    Ok(BASE64.encode(png))
}

fn job_captcha_shared(state: &Mutex<PluginState>) -> Result<Vec<HostEffect>, String> {
    // 网络请求与图片转码均不持锁，确保并发 ui.render 立即可响应。
    let fetched = api::fetch_captcha();
    let mut guard = lock_state(state);
    guard.captcha_pending = false;
    match fetched {
        Ok(captcha) => match captcha_to_png_b64(&captcha.image_bytes) {
            Ok(b64) => {
                guard.captcha_auth_token = captcha.auth_token;
                guard.captcha_png_b64 = Some(b64);
                guard.captcha_error = None;
                guard.error_message = None;
                Ok(Vec::new())
            }
            Err(err) => {
                guard.captcha_error = Some(err.clone());
                Ok(vec![notify_effect(format!("验证码处理失败：{err}"), true)])
            }
        },
        Err(err) => {
            let msg = format!("获取验证码失败：{err}");
            guard.captcha_error = Some(msg.clone());
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

fn job_compute_match_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    single: bool,
) -> Result<Vec<HostEffect>, String> {
    let result = compute_match_shared(host, state, ctx, single);
    let mut guard = lock_state(state);
    guard.matching = false;
    match result {
        Ok(msg) => {
            guard.error_message = None;
            guard.status_message = Some(msg.clone());
            Ok(vec![notify_effect(msg, false)])
        }
        Err(msg) => {
            guard.error_message = Some(msg.clone());
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

fn job_login_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Vec<HostEffect>, String> {
    // 入口即以 std::mem::take 取走并清空 password_input，避免任何早退/失败分支在内存中残留明文密码。
    let (account, password, vercode, auth_token, remember) = {
        let mut guard = lock_state(state);
        guard.login_pending = false;
        (
            guard.account_input.trim().to_string(),
            std::mem::take(&mut guard.password_input),
            guard.vercode_input.trim().to_string(),
            guard.captcha_auth_token.clone(),
            guard.remember_draft,
        )
    };
    if account.is_empty() || password.is_empty() || vercode.is_empty() {
        let msg = "请完整填写账号、密码与验证码";
        lock_state(state).error_message = Some(msg.to_string());
        return Ok(vec![notify_effect(msg, true)]);
    }
    if auth_token.trim().is_empty() {
        let msg = "请先获取验证码";
        lock_state(state).error_message = Some(msg.to_string());
        return Ok(vec![notify_effect(msg, true)]);
    }
    let login_res = api::login(&account, &password, &vercode, &auth_token);
    drop(password);
    match login_res {
        Ok(user) => {
            let session_to_save = {
                let mut guard = lock_state(state);
                if let Some(session) = guard.session.as_mut() {
                    session.remember_account = remember;
                    session.account = if remember {
                        user.account.clone()
                    } else {
                        String::new()
                    };
                    session.username = user.username.clone();
                    session.member_id = user.id;
                    session.token = user.token.clone();
                }
                guard.session.clone().unwrap_or_default()
            };
            save_session_val(host, &session_to_save)?;
            {
                let mut guard = lock_state(state);
                guard.remember_draft = remember;
                guard.account_input = if remember {
                    user.account.clone()
                } else {
                    String::new()
                };
                guard.password_input.clear();
                guard.vercode_input.clear();
                guard.captcha_auth_token.clear();
                guard.captcha_png_b64 = None;
                guard.captcha_error = None;
                guard.error_message = None;
                guard.syncing = true;
            }
            let sync_result = perform_sync_shared(host, state);
            let mut guard = lock_state(state);
            guard.syncing = false;
            match sync_result {
                Ok(msg) => {
                    let full = format!("已登录中国观鸟记录中心（{}）。{msg}", user.username);
                    guard.status_message = Some(full.clone());
                    Ok(vec![notify_effect(full, false)])
                }
                Err(err) => {
                    let full = format!(
                        "已登录中国观鸟记录中心（{}），但同步失败：{err}",
                        user.username
                    );
                    guard.error_message = Some(full.clone());
                    guard.status_message = None;
                    Ok(vec![notify_effect(full, true)])
                }
            }
        }
        Err(err) => {
            let msg = format!("观鸟记录中心登录失败：{err}");
            let refreshed_captcha = api::fetch_captcha().ok().and_then(|captcha| {
                captcha_to_png_b64(&captcha.image_bytes)
                    .ok()
                    .map(|b64| (captcha.auth_token, b64))
            });
            let mut guard = lock_state(state);
            guard.error_message = Some(msg.clone());
            guard.vercode_input.clear();
            if let Some((token, b64)) = refreshed_captcha {
                guard.captcha_auth_token = token;
                guard.captcha_png_b64 = Some(b64);
                guard.captcha_error = None;
            }
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

fn perform_sync_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<String, String> {
    let session = { lock_state(state).session.clone().unwrap_or_default() };
    let token = session.token.trim().to_string();
    if token.is_empty() {
        return Err("请先登录中国观鸟记录中心".to_string());
    }
    let member_id = session.member_id;
    let stats = if member_id > 0 {
        api::fetch_total_stats(&token, member_id).ok()
    } else {
        None
    };
    let remote = match api::fetch_all_records(&token) {
        Ok(remote) => remote,
        Err(api::ApiError::AuthExpired) => {
            let expired_session = {
                let mut guard = lock_state(state);
                if let Some(session) = guard.session.as_mut() {
                    session.token.clear();
                    session.username.clear();
                    session.member_id = 0;
                }
                guard.session.clone().unwrap_or_default()
            };
            save_session_val(host, &expired_session)?;
            return Err("登录态已失效，请重新登录中国观鸟记录中心".to_string());
        }
        Err(err) => return Err(err.to_string()),
    };
    let now = chrono::Utc::now().to_rfc3339();
    let stored = normalize_remote_records(&remote, &now);
    let mut seen: HashSet<String> = HashSet::new();
    let deduped: Vec<StoredRecord> = stored
        .into_iter()
        .filter(|r| seen.insert(r.record_uid.clone()))
        .collect();
    let existing = { lock_state(state).records.clone().unwrap_or_default() };
    let existing_uids: HashSet<String> = existing.iter().map(|r| r.record_uid.clone()).collect();
    let incoming_uids: HashSet<String> = deduped.iter().map(|r| r.record_uid.clone()).collect();
    let inserted = deduped
        .iter()
        .filter(|r| !existing_uids.contains(&r.record_uid))
        .count();
    let updated = deduped
        .iter()
        .filter(|r| existing_uids.contains(&r.record_uid))
        .count();
    let removed = existing_uids
        .iter()
        .filter(|uid| !incoming_uids.contains(*uid))
        .count();
    let total = deduped.len();
    let updated_session = {
        let mut guard = lock_state(state);
        guard.records = Some(deduped.clone());
        if let Some(session) = guard.session.as_mut() {
            session.last_sync_at = Some(now);
            if let Some(st) = stats {
                session.official_species_count = st.taxon_num;
                session.official_report_count = st.report_num;
                session.official_record_count = st.record_num;
            }
        }
        guard.session.clone().unwrap_or_default()
    };
    save_records_val(host, &deduped)?;
    save_session_val(host, &updated_session)?;
    let atlas_note = merge_synced_records_to_atlas(host, &deduped);
    Ok(format!(
        "观鸟记录中心同步完成：共 {total} 条（新增 {inserted} / 更新 {updated} / 移出 {removed}）{atlas_note}"
    ))
}

fn merge_synced_records_to_atlas<H: HostRpc>(host: &mut H, records: &[StoredRecord]) -> String {
    let settings = load_settings(host);
    if !settings.sync_to_atlas {
        return String::new();
    }
    match core_import_atlas_records(host, records, "birdreport") {
        Ok(summary) if summary.total > 0 => {
            format!(
                "，合并图谱 {} 条（新增 {}）",
                summary.total, summary.imported
            )
        }
        Ok(_) => String::new(),
        Err(err) => format!("，合并图谱失败：{err}"),
    }
}

fn job_sync_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Vec<HostEffect>, String> {
    lock_state(state).error_message = None;
    let result = perform_sync_shared(host, state);
    let mut guard = lock_state(state);
    guard.syncing = false;
    match result {
        Ok(msg) => {
            guard.status_message = Some(msg.clone());
            Ok(vec![notify_effect(msg, false)])
        }
        Err(err) => {
            let msg = format!("观鸟记录同步失败：{err}");
            guard.error_message = Some(msg.clone());
            guard.status_message = None;
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

fn bind_selected_photos_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    target_kind: &str,
    report_key: &str,
    record_uid: &str,
    species_cn: &str,
    latin_name: &str,
) -> Result<Vec<HostEffect>, String> {
    let selected = selected_rel_paths(ctx);
    let folder = ctx_active_folder(ctx).unwrap_or_default();
    if selected.is_empty() || folder.trim().is_empty() {
        let msg = if selected.is_empty() {
            "未选择照片"
        } else {
            "当前未打开照片目录"
        };
        lock_state(state).error_message = Some(msg.to_string());
        return Ok(vec![notify_effect(msg, true)]);
    }
    let settings = load_settings(host);
    let now = chrono::Utc::now().to_rfc3339();
    let mut links = { lock_state(state).links.clone().unwrap_or_default() };
    let active_folder_norm = normalize_folder(&folder);
    let do_writeback =
        target_kind == "record" && settings.auto_writeback_species && !species_cn.trim().is_empty();
    let obs_max = if do_writeback {
        fetch_obs_max(host)
    } else {
        HashMap::new()
    };
    let mut cache: HashMap<String, PhotoWriteState> = HashMap::new();
    let mut writeback_effects: Vec<HostEffect> = Vec::new();
    let mut counters = WritebackCounters::default();
    let mut bound = 0usize;
    for rel in &selected {
        let norm_rel = normalize_rel(rel);
        let reason = if target_kind == "report" {
            "手动绑定整份观鸟报告"
        } else {
            "手动绑定鸟种细记录"
        };
        if upsert_link(
            &mut links,
            target_kind,
            report_key,
            record_uid,
            &folder,
            &norm_rel,
            "manual",
            reason,
            &now,
        ) {
            bound += 1;
        }
        if do_writeback {
            writeback_species(
                host,
                &active_folder_norm,
                &folder,
                &norm_rel,
                species_cn,
                latin_name,
                &mut cache,
                &obs_max,
                &mut writeback_effects,
                &mut counters,
            )?;
        }
    }
    save_links_val(host, &links)?;
    let msg = if target_kind == "report" {
        format!("已将 {bound} 张照片绑定到整份观鸟报告（未改写物种）")
    } else {
        let species_label = if species_cn.trim().is_empty() {
            "目标鸟种"
        } else {
            species_cn
        };
        let mut notes: Vec<String> = Vec::new();
        if counters.first > 0 {
            notes.push(format!("写入物种 {} 张", counters.first));
        }
        if counters.appended > 0 {
            notes.push(format!("多鸟追加 {} 张", counters.appended));
        }
        if counters.already > 0 {
            notes.push(format!("已包含该物种 {} 张", counters.already));
        }
        if counters.skipped_folder > 0 {
            notes.push(format!("非当前目录跳过 {} 张", counters.skipped_folder));
        }
        if counters.metadata_failed > 0 {
            notes.push(format!("元数据不可用跳过 {} 张", counters.metadata_failed));
        }
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!("（{}）", notes.join("，"))
        };
        format!("已将 {bound} 张照片绑定到「{species_label}」{suffix}")
    };
    {
        let mut guard = lock_state(state);
        guard.links = Some(links);
        guard.status_message = Some(msg.clone());
        guard.error_message = None;
    }
    let mut effects = writeback_effects;
    effects.push(notify_effect(msg, false));
    Ok(effects)
}

fn job_bind_record_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    record_uid: &str,
) -> Result<Vec<HostEffect>, String> {
    let rec = {
        lock_state(state)
            .records
            .as_ref()
            .and_then(|records| records.iter().find(|r| r.record_uid == record_uid).cloned())
    };
    let Some(rec) = rec else {
        let msg = "未找到目标鸟种记录";
        lock_state(state).error_message = Some(msg.to_string());
        return Ok(vec![notify_effect(msg, true)]);
    };
    bind_selected_photos_shared(
        host,
        state,
        ctx,
        "record",
        &rec.report_key,
        &rec.record_uid,
        &rec.species_cn,
        &rec.latin_name,
    )
}

fn job_bind_report_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    report_key: &str,
) -> Result<Vec<HostEffect>, String> {
    let exists = {
        lock_state(state)
            .records
            .as_ref()
            .is_some_and(|records| records.iter().any(|r| r.report_key == report_key))
    };
    if !exists {
        let msg = "未找到目标观鸟报告";
        lock_state(state).error_message = Some(msg.to_string());
        return Ok(vec![notify_effect(msg, true)]);
    }
    bind_selected_photos_shared(host, state, ctx, "report", report_key, "", "", "")
}

fn job_apply_match_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    ctx: &Value,
    apply_records: bool,
    apply_reports: bool,
) -> Result<Vec<HostEffect>, String> {
    let (plan, mut links) = {
        let guard = lock_state(state);
        (
            guard.match_preview.clone(),
            guard.links.clone().unwrap_or_default(),
        )
    };
    let Some(plan) = plan else {
        let msg = "匹配预览已失效，请重新计算";
        lock_state(state).error_message = Some(msg.to_string());
        return Ok(vec![notify_effect(msg, true)]);
    };
    let settings = load_settings(host);
    let now = chrono::Utc::now().to_rfc3339();
    let active_folder = ctx_active_folder(ctx).unwrap_or_default();
    let active_norm = normalize_folder(&active_folder);
    let do_writeback = apply_records && settings.auto_writeback_species;
    let obs_max = if do_writeback {
        fetch_obs_max(host)
    } else {
        HashMap::new()
    };
    let mut cache: HashMap<String, PhotoWriteState> = HashMap::new();
    let mut writeback_effects: Vec<HostEffect> = Vec::new();
    let mut counters = WritebackCounters::default();
    let mut linked_records = 0usize;
    let mut linked_reports = 0usize;
    if apply_records {
        for m in &plan.record_matches {
            if upsert_link(
                &mut links,
                "record",
                &m.report_key,
                &m.record_uid,
                &m.folder,
                &m.rel_path,
                "auto",
                &m.match_reason,
                &now,
            ) {
                linked_records += 1;
            }
            if do_writeback && !m.species_cn.trim().is_empty() {
                writeback_species(
                    host,
                    &active_norm,
                    &m.folder,
                    &normalize_rel(&m.rel_path),
                    &m.species_cn,
                    &m.latin_name,
                    &mut cache,
                    &obs_max,
                    &mut writeback_effects,
                    &mut counters,
                )?;
            }
        }
    }
    if apply_reports {
        for m in &plan.report_matches {
            if upsert_link(
                &mut links,
                "report",
                &m.report_key,
                "",
                &m.folder,
                &m.rel_path,
                "auto",
                &m.match_reason,
                &now,
            ) {
                linked_reports += 1;
            }
        }
    }
    save_links_val(host, &links)?;
    let mut notes = vec![format!("反写物种 {} 张", counters.first)];
    if counters.appended > 0 {
        notes.push(format!("多鸟追加 {} 张", counters.appended));
    }
    if counters.already > 0 {
        notes.push(format!("已包含该物种 {} 张", counters.already));
    }
    if counters.skipped_folder > 0 {
        notes.push(format!("非当前目录未反写 {} 张", counters.skipped_folder));
    }
    if counters.metadata_failed > 0 {
        notes.push(format!(
            "元数据不可用未反写 {} 张",
            counters.metadata_failed
        ));
    }
    let msg = format!(
        "已应用匹配：细记录 {linked_records} 项、大记录 {linked_reports} 项（{}）",
        notes.join("，")
    );
    {
        let mut guard = lock_state(state);
        guard.links = Some(links);
        guard.match_preview = None;
        guard.match_scope.clear();
        guard.status_message = Some(msg.clone());
        guard.error_message = None;
    }
    let mut effects = writeback_effects;
    effects.push(notify_effect(msg, false));
    Ok(effects)
}

// ============================================================================
// JSON-RPC 协议循环
// ============================================================================

#[cfg(test)]
fn handle_request<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let shared = Mutex::new(std::mem::take(state));
    let res = handle_request_shared(host, &shared, method, params);
    *state = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    res
}

fn handle_request_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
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
            ensure_loaded_shared(host, state);
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let settings = if slot == SLOT_CENTER {
                load_settings_from_ctx_or_host(host, &ctx)
            } else {
                Settings::default()
            };
            let mut guard = lock_state(state);
            let response = render_slot_response_with_settings(&mut guard, slot, &ctx, settings)?;
            serde_json::to_value(response).map_err(|err| err.to_string())
        }
        "ui.event" => {
            ensure_loaded_shared(host, state);
            let slot = params.get("slotId").and_then(Value::as_str).unwrap_or("");
            let event = params
                .get("event")
                .cloned()
                .and_then(|value| serde_json::from_value::<UiEvent>(value).ok())
                .unwrap_or(UiEvent::Mount);
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let mut guard = lock_state(state);
            let response = handle_event(host, &mut guard, slot, event, &ctx)?;
            serde_json::to_value(response).map_err(|err| err.to_string())
        }
        "background.run" => {
            ensure_loaded_shared(host, state);
            let job_id = params.get("jobId").and_then(Value::as_str).unwrap_or("");
            let ctx = params.get("ctx").cloned().unwrap_or(Value::Null);
            let effects = handle_background_shared(host, state, job_id, &ctx)?;
            serde_json::to_value(effects).map_err(|err| err.to_string())
        }
        other => Err(format!("未知方法: {other}")),
    }
}

/// 启动全双工 Socket JSON-RPC 服务循环（常驻进程插件入口）。
pub fn run() {
    let state = Arc::new(Mutex::new(PluginState::default()));
    if let Err(err) = RpcConnection::serve_from_env(move |mut caller, method, params| {
        handle_request_shared(&mut caller, &state, &method, &params)
    }) {
        eprintln!("photo-plugin-birdreport 服务循环异常退出: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeHost {
        settings: HashMap<String, Value>,
        storage: HashMap<String, Value>,
        folder: Option<String>,
        photos: Vec<Value>,
        metadata: HashMap<String, Value>,
        observations: Vec<Value>,
        records_imports: Vec<Value>,
    }

    impl HostRpc for FakeHost {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            match method {
                "host.settings.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(json!({
                        "value": self.settings.get(key).cloned().unwrap_or(Value::Null)
                    }))
                }
                "host.settings.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.settings.insert(key, value);
                    Ok(Value::Null)
                }
                "host.storage.get" => {
                    let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(json!({
                        "value": self.storage.get(key).cloned().unwrap_or(Value::Null)
                    }))
                }
                "host.storage.set" => {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let value = params.get("value").cloned().unwrap_or(Value::Null);
                    self.storage.insert(key, value);
                    Ok(Value::Null)
                }
                "host.library.list" => Ok(json!({
                    "folder": self.folder,
                    "photos": self.photos,
                })),
                "host.library.metadata" => {
                    let rel = params.get("rel_path").and_then(Value::as_str).unwrap_or("");
                    self.metadata
                        .get(rel)
                        .cloned()
                        .ok_or_else(|| format!("当前目录未找到照片：{rel}"))
                }
                "host.library.observations" => Ok(json!({
                    "observations": self.observations,
                })),
                "host.records.import" => {
                    self.records_imports.push(params.clone());
                    let total = params
                        .get("records")
                        .and_then(Value::as_array)
                        .map(Vec::len)
                        .unwrap_or(0);
                    Ok(json!({
                        "total": total,
                        "imported": total,
                        "skipped": 0,
                        "rows": [],
                    }))
                }
                _ => Ok(Value::Null),
            }
        }
    }

    fn sample_record(uid: &str, report_key: &str, cn: &str, latin: &str) -> StoredRecord {
        StoredRecord {
            record_uid: uid.to_string(),
            report_key: report_key.to_string(),
            activity_id: Some(5001),
            serial_id: "BR-1".to_string(),
            taxon_id: Some(1),
            raw_taxon_name: cn.to_string(),
            species_cn: cn.to_string(),
            latin_name: latin.to_string(),
            en_name: String::new(),
            start_time: "2026-12-10 08:30".to_string(),
            end_time: "2026-12-10 10:15".to_string(),
            obs_date: "2026-12-10".to_string(),
            province: "浙江省".to_string(),
            city: "杭州市".to_string(),
            district: "西湖区".to_string(),
            point_name: "西溪湿地".to_string(),
            taxon_count: 1,
            outside_type: 0,
            synced_at: "2026-12-17T00:00:00Z".to_string(),
            ..StoredRecord::default()
        }
    }

    fn seed_logged_in(host: &mut FakeHost) {
        host.storage.insert(
            KEY_SESSION.to_string(),
            json!({
                "account": "birder@example.com",
                "username": "观鸟人",
                "member_id": 42,
                "token": "tok_abc",
                "remember_account": true,
                "last_sync_at": null,
                "official_species_count": 0,
                "official_report_count": 0,
                "official_record_count": 0,
            }),
        );
    }

    fn parse_response(value: Value) -> UiResponse {
        serde_json::from_value(value).unwrap()
    }

    fn tree_contains(response: &UiResponse, needle: &str) -> bool {
        response
            .tree
            .as_ref()
            .map(|tree| serde_json::to_string(tree).unwrap().contains(needle))
            .unwrap_or(false)
    }

    #[test]
    fn test_initialize_reports_protocol_and_methods() {
        let mut host = FakeHost::default();
        let mut state = PluginState::default();
        let init = handle_request(&mut host, &mut state, "initialize", &json!({})).unwrap();
        assert_eq!(init.get("protocolVersion").and_then(Value::as_u64), Some(2));
        let methods = init.get("methods").and_then(Value::as_array).unwrap();
        assert!(methods.iter().any(|m| m == "ui.render"));
        assert!(methods.iter().any(|m| m == "background.run"));
    }

    #[test]
    fn test_open_center_view_and_sync_action_when_logged_out() {
        let mut host = FakeHost::default();
        let mut state = PluginState::default();
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_OPEN,
                "event": { "type": "click", "id": ACTION_OPEN },
                "ctx": {}
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenCenterView {
                slot_id: SLOT_CENTER.to_string(),
            }]
        );

        let render = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": SLOT_CENTER, "ctx": {} }),
        )
        .unwrap();
        let parsed = parse_response(render);
        assert!(tree_contains(&parsed, "登录中国观鸟记录中心"));

        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_SYNC,
                "event": { "type": "click", "id": ACTION_SYNC },
                "ctx": {}
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert!(
            parsed
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::Notify { is_error: true, .. }))
        );
        assert!(parsed.effects.iter().any(|e| matches!(
            e,
            HostEffect::OpenCenterView { slot_id } if slot_id == SLOT_CENTER
        )));
    }

    #[test]
    fn test_sync_action_when_logged_in_starts_background_job() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        let mut state = PluginState::default();
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_SYNC,
                "event": { "type": "click", "id": ACTION_SYNC },
                "ctx": {}
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert!(parsed.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_SYNC
        )));
    }

    #[test]
    fn test_inspector_lists_bindings_and_unbind_marks_tombstone_or_deletes() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        let rec = sample_record("rec:1", "rep:1", "普通翠鸟", "Alcedo atthis");
        host.storage.insert(
            KEY_RECORDS.to_string(),
            serde_json::to_value(vec![rec]).unwrap(),
        );
        let links = vec![
            Link {
                target_kind: "record".to_string(),
                report_key: "rep:1".to_string(),
                record_uid: "rec:1".to_string(),
                folder: "/photos".to_string(),
                rel_path: "a.jpg".to_string(),
                bind_source: "auto".to_string(),
                match_reason: "时间窗精确命中 + 物种匹配".to_string(),
                status: "active".to_string(),
                created_at: "2026-12-17T00:00:00Z".to_string(),
                updated_at: "2026-12-17T00:00:00Z".to_string(),
            },
            Link {
                target_kind: "report".to_string(),
                report_key: "rep:1".to_string(),
                record_uid: String::new(),
                folder: "/photos".to_string(),
                rel_path: "a.jpg".to_string(),
                bind_source: "manual".to_string(),
                match_reason: "手动绑定整份观鸟报告".to_string(),
                status: "active".to_string(),
                created_at: "2026-12-17T00:00:00Z".to_string(),
                updated_at: "2026-12-17T00:00:00Z".to_string(),
            },
        ];
        let auto_unbind_id = unbind_action_id(&links[0]);
        let manual_unbind_id = unbind_action_id(&links[1]);
        host.storage.insert(
            KEY_LINKS.to_string(),
            serde_json::to_value(links.clone()).unwrap(),
        );
        let ctx = json!({
            "activeFolder": "/photos",
            "activePhoto": { "relPath": "a.jpg" }
        });
        let mut state = PluginState::default();
        let render = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": SLOT_INSPECTOR, "ctx": ctx }),
        )
        .unwrap();
        let parsed = parse_response(render);
        assert!(tree_contains(&parsed, "普通翠鸟"));
        assert!(tree_contains(&parsed, &auto_unbind_id));
        assert!(tree_contains(&parsed, &manual_unbind_id));

        let unbind = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_INSPECTOR,
                "event": { "type": "click", "id": auto_unbind_id },
                "ctx": ctx
            }),
        )
        .unwrap();
        let parsed = parse_response(unbind);
        assert!(parsed.effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify {
                is_error: false,
                ..
            }
        )));
        let stored: Vec<Link> =
            serde_json::from_value(host.storage.get(KEY_LINKS).cloned().unwrap()).unwrap();
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[0].status, "rejected");
        assert_eq!(stored[1].status, "active");

        handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_INSPECTOR,
                "event": { "type": "click", "id": manual_unbind_id },
                "ctx": ctx
            }),
        )
        .unwrap();
        let stored: Vec<Link> =
            serde_json::from_value(host.storage.get(KEY_LINKS).cloned().unwrap()).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].status, "rejected");
    }

    #[test]
    fn test_bind_record_appends_new_subject_and_skips_duplicate_species() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        let rec = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        let record_uid = rec.record_uid.clone();
        host.storage.insert(
            KEY_RECORDS.to_string(),
            serde_json::to_value(vec![rec]).unwrap(),
        );
        host.metadata.insert(
            "a.jpg".to_string(),
            json!({
                "subjects": [
                    { "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" }
                ],
                "taxon_name": "普通翠鸟",
                "species_latin": "Alcedo atthis"
            }),
        );
        host.observations = vec![json!({
            "folder": "/photos",
            "rel_path": "a.jpg",
            "subject_index": 0
        })];
        let ctx = json!({
            "activeFolder": "/photos",
            "selectedPaths": ["/photos/a.jpg"],
            "activePhoto": { "relPath": "a.jpg" }
        });
        let mut state = PluginState::default();
        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({
                "jobId": format!("birdreport.bind_record:{record_uid}"),
                "ctx": ctx
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        let taxon_effects: Vec<&HostEffect> = effects
            .iter()
            .filter(|e| matches!(e, HostEffect::ApplyTaxon { .. }))
            .collect();
        assert_eq!(taxon_effects.len(), 1);
        match taxon_effects[0] {
            HostEffect::ApplyTaxon {
                subject_index,
                taxon,
                mark_verified,
                overwrite_verified,
                ..
            } => {
                assert_eq!(*subject_index, 1);
                assert_eq!(taxon.cn_name, "白鹭");
                assert_eq!(taxon.latin_name, "Egretta garzetta");
                assert!(*mark_verified);
                assert!(*overwrite_verified);
            }
            _ => unreachable!(),
        }
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify {
                is_error: false,
                ..
            }
        )));
        let stored_links: Vec<Link> =
            serde_json::from_value(host.storage.get(KEY_LINKS).cloned().unwrap()).unwrap();
        assert_eq!(stored_links.len(), 1);
        assert_eq!(stored_links[0].target_kind, "record");
        assert_eq!(stored_links[0].record_uid, record_uid);
        assert_eq!(stored_links[0].bind_source, "manual");
        assert_eq!(stored_links[0].status, "active");

        // 同一照片再次绑定同一鸟种：不重复追加主体。
        host.metadata.insert(
            "a.jpg".to_string(),
            json!({
                "subjects": [
                    { "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" },
                    { "display_name": "白鹭", "latin_name": "Egretta garzetta" }
                ]
            }),
        );
        host.observations = vec![json!({
            "folder": "/photos",
            "rel_path": "a.jpg",
            "subject_index": 1
        })];
        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({
                "jobId": format!("birdreport.bind_record:{record_uid}"),
                "ctx": ctx
            }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, HostEffect::ApplyTaxon { .. }))
        );
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify {
                is_error: false,
                ..
            }
        )));
    }

    #[test]
    fn test_match_compute_and_apply_records_binds_and_skips_existing_species() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        host.folder = Some("/photos".to_string());
        let rec = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        host.storage.insert(
            KEY_RECORDS.to_string(),
            serde_json::to_value(vec![rec]).unwrap(),
        );
        host.photos = vec![json!({
            "rel_path": "a.jpg",
            "base_name": "a",
            "is_image": true,
            "date_taken": "2026-12-10 09:00",
            "subjects": [
                { "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" },
                { "display_name": "白鹭", "latin_name": "Egretta garzetta" }
            ],
            "taxon_name": "白鹭"
        })];
        host.metadata.insert(
            "a.jpg".to_string(),
            json!({
                "subjects": [
                    { "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" },
                    { "display_name": "白鹭", "latin_name": "Egretta garzetta" }
                ]
            }),
        );
        host.observations = vec![json!({
            "folder": "/photos",
            "rel_path": "a.jpg",
            "subject_index": 1
        })];
        let ctx = json!({ "activeFolder": "/photos" });
        let mut state = PluginState::default();
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_CENTER,
                "event": { "type": "click", "id": "birdreport.match.compute" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert!(parsed.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_MATCH_COMPUTE
        )));
        assert!(state.matching);

        let bg = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": JOB_MATCH_COMPUTE, "ctx": ctx }),
        )
        .unwrap();
        let bg_effects: Vec<HostEffect> = serde_json::from_value(bg).unwrap();
        assert!(!state.matching);
        assert!(bg_effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify {
                is_error: false,
                ..
            }
        )));
        let plan = state.match_preview.clone().unwrap();
        assert_eq!(plan.record_matches.len(), 1);
        assert_eq!(plan.record_matches[0].species_cn, "白鹭");

        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_CENTER,
                "event": { "type": "click", "id": "birdreport.match.apply_records" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert!(parsed.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_MATCH_RECORDS
        )));

        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": JOB_MATCH_RECORDS, "ctx": ctx }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, HostEffect::ApplyTaxon { .. }))
        );
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify { message, is_error: false } if message.contains("已包含该物种 1 张")
        )));
        assert!(state.match_preview.is_none());
        let stored_links: Vec<Link> =
            serde_json::from_value(host.storage.get(KEY_LINKS).cloned().unwrap()).unwrap();
        assert_eq!(stored_links.len(), 1);
        assert_eq!(stored_links[0].bind_source, "auto");
        assert!(stored_links[0].match_reason.contains("物种匹配"));
    }

    #[test]
    fn test_logout_clears_token_and_keeps_records_and_links() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        let rec = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        host.storage.insert(
            KEY_RECORDS.to_string(),
            serde_json::to_value(vec![rec]).unwrap(),
        );
        let link = Link {
            target_kind: "report".to_string(),
            report_key: "rep:1".to_string(),
            record_uid: String::new(),
            folder: "/photos".to_string(),
            rel_path: "a.jpg".to_string(),
            bind_source: "manual".to_string(),
            match_reason: "手动".to_string(),
            status: "active".to_string(),
            created_at: "t".to_string(),
            updated_at: "t".to_string(),
        };
        host.storage.insert(
            KEY_LINKS.to_string(),
            serde_json::to_value(vec![link]).unwrap(),
        );
        let mut state = PluginState::default();
        handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_CENTER,
                "event": { "type": "click", "id": "birdreport.logout" },
                "ctx": {}
            }),
        )
        .unwrap();
        let session: Session =
            serde_json::from_value(host.storage.get(KEY_SESSION).cloned().unwrap()).unwrap();
        assert!(session.token.is_empty());
        assert_eq!(session.account, "birder@example.com");
        let records: Vec<StoredRecord> =
            serde_json::from_value(host.storage.get(KEY_RECORDS).cloned().unwrap()).unwrap();
        assert_eq!(records.len(), 1);
        let links: Vec<Link> =
            serde_json::from_value(host.storage.get(KEY_LINKS).cloned().unwrap()).unwrap();
        assert_eq!(links.len(), 1);
    }

    #[test]
    fn test_bind_action_requires_selection_and_dialog_binds_record() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        let rec = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        host.storage.insert(
            KEY_RECORDS.to_string(),
            serde_json::to_value(vec![rec]).unwrap(),
        );
        let mut state = PluginState::default();
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_BIND,
                "event": { "type": "click", "id": ACTION_BIND },
                "ctx": { "activeFolder": "/photos", "selectedPaths": [] }
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert!(
            parsed
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::Notify { is_error: true, .. }))
        );
        let ctx = json!({
            "activeFolder": "/photos",
            "selectedPaths": ["/photos/a.jpg"]
        });
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": ACTION_BIND,
                "event": { "type": "click", "id": ACTION_BIND },
                "ctx": ctx
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert_eq!(
            parsed.effects,
            vec![HostEffect::OpenDialog {
                dialog_id: SLOT_BIND_DIALOG.to_string(),
            }]
        );
        let render = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": SLOT_BIND_DIALOG, "ctx": ctx }),
        )
        .unwrap();
        let parsed = parse_response(render);
        assert!(tree_contains(&parsed, "白鹭"));
        assert!(tree_contains(&parsed, "已选 1 张照片"));

        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_BIND_DIALOG,
                "event": { "type": "click", "id": "birdreport.bind.record:rec:1" },
                "ctx": ctx
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        assert!(parsed.tree.is_none());
        assert!(
            parsed
                .effects
                .iter()
                .any(|e| matches!(e, HostEffect::CloseDialog))
        );
        assert!(parsed.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. }
                if job_id == "birdreport.bind_record:rec:1"
        )));
    }

    #[test]
    fn test_normalize_remote_records_deterministic_and_shared_serial() {
        let remote = vec![
            api::RemoteRecord {
                taxon_id: Some(1),
                taxon_name: "普通翠鸟".into(),
                latin_name: "Alcedo atthis".into(),
                english_name: "Common Kingfisher".into(),
                start_time: "2026-12-10 08:30".into(),
                end_time: "2026-12-10 10:15".into(),
                point_name: "杭州西溪湿地".into(),
                city_name: "杭州市".into(),
                province_name: "浙江省".into(),
                district_name: "西湖区".into(),
                activity_id: Some(5001),
                serial_id: "BR-2026-001".into(),
                taxon_count: 2,
                outside_type: 0,
            },
            api::RemoteRecord {
                taxon_id: Some(2),
                taxon_name: "白鹭".into(),
                latin_name: "Egretta garzetta".into(),
                english_name: "Little Egret".into(),
                start_time: "2026-12-10 08:30".into(),
                end_time: "2026-12-10 10:15".into(),
                point_name: "杭州西溪湿地".into(),
                city_name: "杭州市".into(),
                province_name: "浙江省".into(),
                district_name: "西湖区".into(),
                activity_id: Some(5001),
                serial_id: "BR-2026-001".into(),
                taxon_count: 5,
                outside_type: 0,
            },
        ];
        let first = normalize_remote_records(&remote, "t1");
        let second = normalize_remote_records(&remote, "t2");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].report_key, "act:5001");
        assert_eq!(first[1].report_key, "act:5001");
        assert_ne!(first[0].record_uid, first[1].record_uid);
        assert_eq!(first[0].record_uid, second[0].record_uid);
        assert_eq!(first[1].record_uid, second[1].record_uid);
        assert_eq!(first[0].obs_date, "2026-12-10");
    }

    #[test]
    fn test_match_plan_respects_time_window_and_rejected_tombstone() {
        let rec = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        let reports = build_reports(std::slice::from_ref(&rec), &[]);
        assert_eq!(reports.len(), 1);
        let inside = vec![MatchPhotoCandidate {
            folder: "/photos".to_string(),
            rel_path: "a.jpg".to_string(),
            date_taken: Some("2026-12-10 09:00".to_string()),
            species_names: vec!["白鹭".to_string()],
        }];
        let outside = vec![MatchPhotoCandidate {
            folder: "/photos".to_string(),
            rel_path: "b.jpg".to_string(),
            date_taken: Some("2026-12-11 09:00".to_string()),
            species_names: vec!["白鹭".to_string()],
        }];
        let plan = compute_match_plan_for_reports(&reports, &[rec.clone()], &inside, &[], 30);
        assert_eq!(plan.record_matches.len(), 1);
        let plan = compute_match_plan_for_reports(&reports, &[rec.clone()], &outside, &[], 30);
        assert_eq!(plan.total_matches(), 0);
        let rejected = vec![Link {
            target_kind: "record".to_string(),
            report_key: "rep:1".to_string(),
            record_uid: "rec:1".to_string(),
            folder: "/photos".to_string(),
            rel_path: "a.jpg".to_string(),
            bind_source: "auto".to_string(),
            match_reason: String::new(),
            status: "rejected".to_string(),
            created_at: String::new(),
            updated_at: String::new(),
        }];
        let plan = compute_match_plan_for_reports(&reports, &[rec], &inside, &rejected, 30);
        assert_eq!(plan.total_matches(), 0);
    }

    #[test]
    fn test_link_key_rejection_is_scoped_to_report() {
        let rec1 = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        let rec2 = sample_record("rec:2", "rep:2", "白鹭", "Egretta garzetta");
        let reports = build_reports(&[rec1.clone(), rec2.clone()], &[]);
        let candidates = vec![MatchPhotoCandidate {
            folder: "/photos".to_string(),
            rel_path: "a.jpg".to_string(),
            date_taken: Some("2026-12-10 09:00".to_string()),
            species_names: Vec::new(),
        }];
        let rejected = vec![Link {
            target_kind: "report".to_string(),
            report_key: "rep:1".to_string(),
            record_uid: String::new(),
            folder: "/photos".to_string(),
            rel_path: "a.jpg".to_string(),
            bind_source: "auto".to_string(),
            match_reason: String::new(),
            status: "rejected".to_string(),
            created_at: String::new(),
            updated_at: String::new(),
        }];
        let plan =
            compute_match_plan_for_reports(&reports, &[rec1, rec2], &candidates, &rejected, 30);
        let by_report: HashSet<&str> = plan
            .report_matches
            .iter()
            .map(|m| m.report_key.as_str())
            .collect();
        assert!(
            by_report.contains("rep:2"),
            "另一份报告的整份记录匹配不应被误拒"
        );
        assert!(!by_report.contains("rep:1"));
    }

    #[test]
    fn test_sync_merge_to_atlas_respects_setting_and_payload() {
        let rec = sample_record("rec:1", "rep:1", "普通翠鸟", "Alcedo atthis");
        let mut host = FakeHost::default();
        let note = merge_synced_records_to_atlas(&mut host, &[rec.clone()]);
        assert!(note.contains("合并图谱 1 条"));
        assert_eq!(host.records_imports.len(), 1);
        let params = &host.records_imports[0];
        assert_eq!(params.get("dry_run"), Some(&json!(false)));
        let payload = params.get("records").and_then(Value::as_array).unwrap();
        assert_eq!(payload.len(), 1);
        assert_eq!(
            payload[0].get("source").and_then(Value::as_str),
            Some("birdreport")
        );
        assert_eq!(
            payload[0].get("zh_name").and_then(Value::as_str),
            Some("普通翠鸟")
        );
        assert_eq!(
            payload[0].get("observed_at").and_then(Value::as_str),
            Some("2026-12-10")
        );
        assert_eq!(
            payload[0].get("dedup_key").and_then(Value::as_str),
            Some("birdreport|rec:1")
        );

        host.settings
            .insert("sync_to_atlas".to_string(), json!(false));
        host.records_imports.clear();
        let note = merge_synced_records_to_atlas(&mut host, &[rec]);
        assert!(note.is_empty());
        assert!(host.records_imports.is_empty());
    }

    #[test]
    fn test_available_years_is_char_safe() {
        let rec = sample_record("rec:1", "rep:1", "白鹭", "Egretta garzetta");
        let mut reports = build_reports(&[rec], &[]);
        reports[0].obs_date = "一二三四".to_string();
        let years = available_years(&reports);
        assert_eq!(years, vec!["一二三四".to_string()]);
    }

    #[test]
    fn test_password_not_echoed_and_cleared_immediately_on_login_entry() {
        let mut host = FakeHost::default();
        let mut state = PluginState::default();
        state.account_input = "birder".to_string();
        state.password_input = "TopSecret123!".to_string();
        state.vercode_input = "1234".to_string();
        // captcha_auth_token 故意为空以触发早退路径

        let render = handle_request(
            &mut host,
            &mut state,
            "ui.render",
            &json!({ "slotId": SLOT_CENTER, "ctx": {} }),
        )
        .unwrap();
        let serialized = serde_json::to_string(&render).unwrap();
        assert!(
            !serialized.contains("TopSecret123!"),
            "render_center must never echo plaintext password_input"
        );

        let effects = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": JOB_LOGIN, "ctx": {} }),
        )
        .unwrap();
        let effects: Vec<HostEffect> = serde_json::from_value(effects).unwrap();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, HostEffect::Notify { is_error: true, .. }))
        );
        assert!(
            state.password_input.is_empty(),
            "password_input must be zeroed/taken immediately at job_login entry even on early return"
        );
    }

    #[test]
    fn test_selected_rel_paths_keeps_unix_colons_and_normalizes_link_key_folder() {
        let ctx = json!({
            "activeFolder": "/photos",
            "selectedPaths": [
                "2026-12-10 08:30/IMG_0001.JPG",
                "/photos/2026-12-10 09:00/IMG_0002.JPG",
                "C:\\other\\IMG_0003.JPG"
            ]
        });
        let rels = selected_rel_paths(&ctx);
        assert_eq!(
            rels,
            vec![
                "2026-12-10 08:30/IMG_0001.JPG".to_string(),
                "2026-12-10 09:00/IMG_0002.JPG".to_string(),
                "IMG_0003.JPG".to_string(),
            ]
        );

        let l1 = Link {
            target_kind: "report".into(),
            report_key: "rep:1".into(),
            record_uid: String::new(),
            folder: "C:\\photos\\birding\\".into(),
            rel_path: "sub\\a.jpg".into(),
            bind_source: "auto".into(),
            match_reason: String::new(),
            status: "rejected".into(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let l2 = Link {
            folder: "C:/photos/birding".into(),
            rel_path: "sub/a.jpg".into(),
            ..l1.clone()
        };
        assert_eq!(link_key(&l1), link_key(&l2));
    }

    #[test]
    fn test_reentrancy_guards_on_sync_and_captcha() {
        let mut host = FakeHost::default();
        seed_logged_in(&mut host);
        let mut state = PluginState::default();

        // ACTION_SYNC 首次启动任务，第二次重入不再重复启动
        let r1 = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({ "slotId": ACTION_SYNC, "event": { "type": "click", "id": ACTION_SYNC }, "ctx": {} }),
            )
            .unwrap(),
        );
        assert!(r1.effects.iter().any(
            |e| matches!(e, HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_SYNC)
        ));

        let r2 = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({ "slotId": ACTION_SYNC, "event": { "type": "click", "id": ACTION_SYNC }, "ctx": {} }),
            )
            .unwrap(),
        );
        assert!(
            !r2.effects
                .iter()
                .any(|e| matches!(e, HostEffect::StartBackgroundJob { .. }))
        );

        // birdreport.sync 同样防重入
        let r3 = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({ "slotId": SLOT_CENTER, "event": { "type": "click", "id": "birdreport.sync" }, "ctx": {} }),
            )
            .unwrap(),
        );
        assert!(
            !r3.effects
                .iter()
                .any(|e| matches!(e, HostEffect::StartBackgroundJob { .. }))
        );

        // login.captcha 防重入
        let c1 = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({ "slotId": SLOT_CENTER, "event": { "type": "click", "id": "login.captcha" }, "ctx": {} }),
            )
            .unwrap(),
        );
        assert!(c1.effects.iter().any(
            |e| matches!(e, HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_CAPTCHA)
        ));
        let c2 = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({ "slotId": SLOT_CENTER, "event": { "type": "click", "id": "login.captcha" }, "ctx": {} }),
            )
            .unwrap(),
        );
        assert!(
            !c2.effects
                .iter()
                .any(|e| matches!(e, HostEffect::StartBackgroundJob { .. }))
        );
    }

    #[test]
    fn test_duplex_background_match_does_not_block_ui_render() {
        use photo_plugin::transport::{SocketListener, read_frame, write_frame};
        use std::time::Duration;

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let mut init_state = PluginState::default();
        init_state.session = Some(Session {
            account: "birder@example.com".into(),
            username: "观鸟人".into(),
            member_id: 42,
            token: "tok".into(),
            ..Default::default()
        });
        init_state.records = Some(vec![sample_record(
            "rec:1",
            "rep:1",
            "白鹭",
            "Egretta garzetta",
        )]);
        init_state.links = Some(Vec::new());
        init_state.photo_index = Some(Vec::new());
        init_state.matching = true;

        let state = Arc::new(Mutex::new(init_state));
        let state_srv = Arc::clone(&state);
        let handle = std::thread::spawn(move || {
            RpcConnection::connect_and_serve(&endpoint, None, move |mut caller, method, params| {
                handle_request_shared(&mut caller, &state_srv, &method, &params)
            })
            .unwrap();
        });
        let mut stream = loop {
            match listener.accept().unwrap() {
                Some(s) => break s,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };

        // 1. 下发 background.run (JOB_MATCH_COMPUTE)，它会向宿主发 host.library.list 并阻塞等待
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 200, "method": "background.run", "params": {"jobId": JOB_MATCH_COMPUTE, "ctx": {"activeFolder": "/photos"}}}),
        )
        .unwrap();
        let list_req = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(list_req["method"], "host.library.list");
        let list_req_id = list_req["id"].clone();

        // 2. 在 host.library.list 未返回之前，并发发送 ui.render，应立即返回！
        write_frame(
            &mut stream,
            &json!({
                "jsonrpc": "2.0",
                "id": 201,
                "method": "ui.render",
                "params": {
                    "slotId": SLOT_CENTER,
                    "ctx": {
                        "activeFolder": "/photos",
                        "settings": {
                            "time_tolerance_minutes": 30,
                            "auto_writeback_species": true,
                            "sync_to_atlas": true
                        }
                    }
                }
            }),
        )
        .unwrap();
        let render_reply = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(render_reply["id"], 201);
        let render_json = serde_json::to_string(&render_reply).unwrap();
        assert!(render_json.contains("计算中"));

        // 3. 回复 host.library.list 及后续 settings/storage 请求使后台任务完成
        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": list_req_id, "result": {"folder": "", "photos": []}}),
        )
        .unwrap();
        loop {
            let msg = read_frame(&mut stream).unwrap().unwrap();
            if msg.get("id") == Some(&json!(200)) {
                assert!(msg.get("result").is_some());
                break;
            }
            if let Some(req_id) = msg.get("id").cloned() {
                write_frame(
                    &mut stream,
                    &json!({"jsonrpc": "2.0", "id": req_id, "result": {"value": null}}),
                )
                .unwrap();
            }
        }

        drop(stream);
        handle.join().unwrap();
    }
}

// ── 进程内宿主直调适配器（append-only，不影响独立进程入口）──

struct InProcessHost<'a>(&'a mut dyn FnMut(&str, Value) -> Result<Value, String>);

impl HostRpc for InProcessHost<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        (self.0)(method, params)
    }
}

/// 进程内会话状态（包装插件自身 `PluginState`）。
#[derive(Default)]
pub struct InProcessSession(Mutex<PluginState>);

/// 进程内直调入口：与独立进程 JSON-RPC 服务共用完全一致的 `handle_request_shared`。
pub fn handle_in_process_request(
    session: &InProcessSession,
    host_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let mut host = InProcessHost(host_call);
    handle_request_shared(&mut host, &session.0, method, params)
}
