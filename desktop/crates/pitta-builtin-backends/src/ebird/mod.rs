//! eBird 观鸟记录进程插件（`pitta.bundled.ebird-sync`）。
//!
//! 双通道官方合规同步：
//! - 通道 A：`MyEBirdData.csv` / `.zip`（及 19 列 Record Format CSV）全量基线与目录增量导入；
//! - 通道 B：eBird API 2.0（`X-eBirdApiToken`）按清单链接或 `S...` 编号秒拉。
//! 两条通道统一生成 `sub:{SUB_ID}` 清单主键与确定性 `ebrec:` 记录主键，支持跨通道去重、
//! 时间窗匹配、双向绑定、人工解绑墓碑与多鸟同框非破坏物种追加反写。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::birding_sync_core::host::{
    HostRpc, PhotoWriteState, WritebackCounters, ctx_active_folder, ctx_active_photo_rel,
    fetch_library_photo_index, fetch_obs_max, import_atlas_records as core_import_atlas_records,
    load_settings, load_settings_from_ctx_or_host, selected_rel_paths, storage_get, storage_set,
    writeback_species,
};
use crate::birding_sync_core::model::*;
use crate::birding_sync_core::ui::{
    badge_node, button_node, caption_node, hstack_node, jump_action_id, kv_node, notify_effect,
    parse_jump_action, section_node, start_job_effect, text_node, vstack_node,
};
use photo_plugin::transport::RpcConnection;
use photo_plugin::{
    Align, ButtonVariant, HostEffect, ListItem, SelectOption, SemanticTone, Spacing, TextStyle,
    Tone, UiEvent, UiNode, UiResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod api;
pub mod parser;
pub mod species;

use api::{CachedTaxon, DEFAULT_API_BASE, HotspotInfo};

pub const PROTOCOL_VERSION: u32 = 2;
const PLUGIN_NAME: &str = "photo-plugin-ebird";
const PLUGIN_METHODS: [&str; 4] = ["initialize", "ui.render", "ui.event", "background.run"];

pub const ACTION_OPEN: &str = "view.open_ebird";
pub const ACTION_SYNC: &str = "ebird.sync_now";
pub const ACTION_BIND: &str = "ebird.bind_selected";
pub const SLOT_CENTER: &str = "ebird";
pub const SLOT_INSPECTOR: &str = "ebird_links";
pub const SLOT_BIND_DIALOG: &str = "ebird.bind";

const KEY_CONFIG: &str = "config";
const KEY_RECORDS: &str = "records";
const KEY_LINKS: &str = "links";
const KEY_PHOTO_INDEX: &str = "photo_index";

pub const JOB_IMPORT_FILE: &str = "ebird.import_file";
pub const JOB_SYNC_DIR: &str = "ebird.sync_dir";
pub const JOB_SYNC_NOW: &str = "ebird.sync_now";
pub const JOB_FETCH_CHECKLISTS: &str = "ebird.fetch_checklists";
pub const JOB_MATCH_COMPUTE: &str = "ebird.match_compute";
pub const JOB_MATCH_COMPUTE_REPORT: &str = "ebird.match_compute_report";
pub const JOB_MATCH_RECORDS: &str = "ebird.match_apply_records";
pub const JOB_MATCH_REPORTS: &str = "ebird.match_apply_reports";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EbirdConfig {
    pub api_key: String,
    pub sync_dir: String,
    pub last_import_path: String,
    pub last_sync_at: Option<String>,
    pub last_sync_source: Option<String>,
    pub taxonomy_cache: HashMap<String, CachedTaxon>,
    pub hotspot_cache: HashMap<String, HotspotInfo>,
}

impl EbirdConfig {
    pub fn has_api_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    pub fn api_key_masked(&self) -> String {
        let trimmed = self.api_key.trim();
        if trimmed.is_empty() {
            return "未配置".to_string();
        }
        let count = trimmed.chars().count();
        if count >= 6 {
            let tail: String = trimmed
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("已配置 (****{tail})")
        } else {
            "已配置".to_string()
        }
    }
}

#[derive(Default)]
pub struct PluginState {
    config: Option<EbirdConfig>,
    records: Option<Vec<StoredRecord>>,
    links: Option<Vec<Link>>,
    photo_index: Option<Vec<IndexedPhoto>>,
    draft_loaded: bool,
    api_key_input: String,
    api_base_override: Option<String>,
    import_path_input: String,
    sync_dir_input: String,
    checklist_input: String,
    syncing: bool,
    fetching: bool,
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

fn is_action_slot(slot: &str) -> bool {
    matches!(slot, ACTION_OPEN | ACTION_SYNC | ACTION_BIND)
}

fn lock_state(state: &Mutex<PluginState>) -> std::sync::MutexGuard<'_, PluginState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn ensure_loaded_shared<H: HostRpc>(host: &mut H, state: &Mutex<PluginState>) {
    let (need_cfg, need_records, need_links, need_photo_index) = {
        let guard = lock_state(state);
        (
            guard.config.is_none(),
            guard.records.is_none(),
            guard.links.is_none(),
            guard.photo_index.is_none(),
        )
    };
    if !need_cfg && !need_records && !need_links && !need_photo_index {
        return;
    }
    let config = need_cfg.then(|| {
        storage_get(host, KEY_CONFIG)
            .and_then(|v| serde_json::from_value::<EbirdConfig>(v).ok())
            .unwrap_or_default()
    });
    let records = need_records.then(|| {
        storage_get(host, KEY_RECORDS)
            .and_then(|v| serde_json::from_value::<Vec<StoredRecord>>(v).ok())
            .unwrap_or_default()
    });
    let links = need_links.then(|| {
        storage_get(host, KEY_LINKS)
            .and_then(|v| serde_json::from_value::<Vec<Link>>(v).ok())
            .unwrap_or_default()
    });
    let photo_index = need_photo_index.then(|| {
        storage_get(host, KEY_PHOTO_INDEX)
            .and_then(|v| serde_json::from_value::<Vec<IndexedPhoto>>(v).ok())
            .unwrap_or_default()
    });
    let mut guard = lock_state(state);
    if guard.config.is_none()
        && let Some(cfg) = config
    {
        if !guard.draft_loaded {
            guard.import_path_input = cfg.last_import_path.clone();
            guard.sync_dir_input = cfg.sync_dir.clone();
            guard.draft_loaded = true;
        }
        guard.config = Some(cfg);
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

fn save_config_val<H: HostRpc>(host: &mut H, config: &EbirdConfig) -> Result<(), String> {
    let value = serde_json::to_value(config).map_err(|e| e.to_string())?;
    storage_set(host, KEY_CONFIG, &value)
}

fn save_records_val<H: HostRpc>(host: &mut H, records: &[StoredRecord]) -> Result<(), String> {
    let value = serde_json::to_value(records).map_err(|e| e.to_string())?;
    storage_set(host, KEY_RECORDS, &value)
}

fn save_links_val<H: HostRpc>(host: &mut H, links: &[Link]) -> Result<(), String> {
    let value = serde_json::to_value(links).map_err(|e| e.to_string())?;
    storage_set(host, KEY_LINKS, &value)
}

fn save_photo_index_val<H: HostRpc>(host: &mut H, index: &[IndexedPhoto]) -> Result<(), String> {
    let value = serde_json::to_value(index).map_err(|e| e.to_string())?;
    storage_set(host, KEY_PHOTO_INDEX, &value)
}

fn save_links<H: HostRpc>(host: &mut H, state: &PluginState) -> Result<(), String> {
    let links = state.links.clone().unwrap_or_default();
    save_links_val(host, &links)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MergeStats {
    pub total: usize,
    pub inserted: usize,
    pub updated: usize,
    pub checklists: usize,
}

/// 按 `report_key` 增量合入新记录：覆盖同清单旧记录（实现 API 与 CSV 无缝升级），保留其他清单。
pub fn merge_records_by_report(
    existing: &[StoredRecord],
    incoming: &[StoredRecord],
) -> (Vec<StoredRecord>, MergeStats) {
    let mut seen_incoming_uid: HashSet<String> = HashSet::new();
    let mut deduped_incoming: Vec<StoredRecord> = Vec::with_capacity(incoming.len());
    for rec in incoming {
        if seen_incoming_uid.insert(rec.record_uid.clone()) {
            deduped_incoming.push(rec.clone());
        }
    }

    let incoming_reports: HashSet<String> = deduped_incoming
        .iter()
        .map(|r| r.report_key.clone())
        .collect();
    let existing_uids: HashSet<String> = existing.iter().map(|r| r.record_uid.clone()).collect();

    let inserted = deduped_incoming
        .iter()
        .filter(|r| !existing_uids.contains(&r.record_uid))
        .count();
    let updated = deduped_incoming
        .iter()
        .filter(|r| existing_uids.contains(&r.record_uid))
        .count();

    let mut merged: Vec<StoredRecord> = existing
        .iter()
        .filter(|r| !incoming_reports.contains(&r.report_key))
        .cloned()
        .collect();
    merged.extend(deduped_incoming);

    let stats = MergeStats {
        total: merged.len(),
        inserted,
        updated,
        checklists: incoming_reports.len(),
    };
    (merged, stats)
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
        SLOT_CENTER => render_center(state, ctx, settings),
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

fn record_display_title(rec: &StoredRecord) -> String {
    if !rec.species_cn.trim().is_empty() {
        if !rec.latin_name.trim().is_empty() {
            format!("{} ({})", rec.species_cn.trim(), rec.latin_name.trim())
        } else {
            rec.species_cn.trim().to_string()
        }
    } else if !rec.en_name.trim().is_empty() {
        if !rec.latin_name.trim().is_empty() {
            format!("{} ({})", rec.en_name.trim(), rec.latin_name.trim())
        } else {
            rec.en_name.trim().to_string()
        }
    } else if !rec.latin_name.trim().is_empty() {
        rec.latin_name.trim().to_string()
    } else {
        rec.raw_taxon_name.trim().to_string()
    }
}

fn record_species_for_writeback(rec: &StoredRecord) -> (String, String) {
    let cn = if !rec.species_cn.trim().is_empty() {
        rec.species_cn.trim().to_string()
    } else if !rec.en_name.trim().is_empty() {
        rec.en_name.trim().to_string()
    } else {
        rec.latin_name.trim().to_string()
    };
    (cn, rec.latin_name.trim().to_string())
}

fn format_sub_id_display(report_key: &str) -> String {
    report_key
        .strip_prefix("sub:")
        .unwrap_or(report_key)
        .to_string()
}

fn link_display_ebird(
    link: &Link,
    records: &[StoredRecord],
    reports: &HashMap<String, ReportSummary>,
) -> (String, String) {
    link_display(link, records, reports, "整份 eBird 清单")
}

fn unbind_action_id(link: &Link) -> String {
    format!("ebird.unbind:{}", unbind_token(link))
}

fn render_center(state: &mut PluginState, ctx: &Value, settings: Settings) -> UiNode {
    let config = state.config.clone().unwrap_or_default();
    let records = state.records.clone().unwrap_or_default();
    let links = state.links.clone().unwrap_or_default();
    let reports = build_reports(&records, &links);
    let selected_key = state
        .selected_report_key
        .clone()
        .filter(|key| reports.iter().any(|r| &r.report_key == key))
        .or_else(|| reports.first().map(|r| r.report_key.clone()));
    state.selected_report_key = selected_key.clone();

    let busy = state.syncing || state.fetching;
    let mut root: Vec<UiNode> = Vec::new();

    let (badge_label, badge_tone) = if busy {
        ("同步中", SemanticTone::Info)
    } else if !reports.is_empty() {
        ("已同步", SemanticTone::Success)
    } else {
        ("待同步", SemanticTone::Neutral)
    };
    root.push(hstack_node(
        Spacing::Sm,
        Align::Center,
        vec![
            text_node("eBird 观鸟记录", TextStyle::Title, Tone::Primary),
            badge_node(badge_label, badge_tone),
            button_node(
                "ebird.sync_now",
                if state.syncing { "同步中" } else { "同步" },
                ButtonVariant::Primary,
                busy,
            ),
        ],
    ));

    if let Some(err) = state.error_message.clone() {
        root.push(caption_node(err, Tone::Danger));
    } else if let Some(msg) = state.status_message.clone() {
        root.push(caption_node(msg, Tone::Muted));
    }

    let species_set: HashSet<&str> = records
        .iter()
        .map(|r| {
            if !r.latin_name.trim().is_empty() {
                r.latin_name.trim()
            } else if !r.species_cn.trim().is_empty() {
                r.species_cn.trim()
            } else {
                r.raw_taxon_name.trim()
            }
        })
        .filter(|s| !s.is_empty())
        .collect();
    let active_link_count = links.iter().filter(|l| l.is_active()).count();

    let sync_children = vec![
        hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                UiNode::TextInput {
                    id: "ebird.import_path".to_string(),
                    placeholder: "MyEBirdData.csv 或 .zip 文件路径".to_string(),
                    value: state.import_path_input.clone(),
                    secret: false,
                },
                button_node(
                    "ebird.pick_file",
                    "选择文件",
                    ButtonVariant::Secondary,
                    busy,
                ),
                button_node(
                    "ebird.import_file",
                    "导入记录",
                    ButtonVariant::Primary,
                    busy,
                ),
            ],
        ),
        hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                UiNode::TextInput {
                    id: "ebird.sync_dir".to_string(),
                    placeholder: "自动拾取导出包目录".to_string(),
                    value: state.sync_dir_input.clone(),
                    secret: false,
                },
                button_node("ebird.pick_dir", "选择目录", ButtonVariant::Secondary, busy),
                button_node(
                    "ebird.sync_dir_btn",
                    "扫描目录",
                    ButtonVariant::Secondary,
                    busy,
                ),
            ],
        ),
        hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                UiNode::TextInput {
                    id: "ebird.api_key".to_string(),
                    placeholder: "eBird API Key (X-eBirdApiToken)".to_string(),
                    value: String::new(),
                    secret: true,
                },
                button_node(
                    "ebird.save_api_key",
                    "保存 Key",
                    ButtonVariant::Secondary,
                    busy,
                ),
                button_node(
                    "ebird.clear_api_key",
                    "清除 Key",
                    ButtonVariant::Ghost,
                    !config.has_api_key() || busy,
                ),
            ],
        ),
        hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                UiNode::TextInput {
                    id: "ebird.checklist_ids".to_string(),
                    placeholder: "粘贴清单链接或 S 编号 (如 S123456789)".to_string(),
                    value: state.checklist_input.clone(),
                    secret: false,
                },
                button_node(
                    "ebird.fetch_checklists",
                    if state.fetching {
                        "拉取中"
                    } else {
                        "拉取清单"
                    },
                    ButtonVariant::Primary,
                    busy,
                ),
            ],
        ),
        kv_node(
            "最近同步",
            match (&config.last_sync_at, &config.last_sync_source) {
                (Some(ts), Some(src)) => format!("{ts} ({src})"),
                (Some(ts), None) => ts.clone(),
                _ => "尚未同步".to_string(),
            },
        ),
        kv_node("API Key", config.api_key_masked()),
        kv_node(
            "本地缓存",
            format!(
                "清单 {}  物种 {}  记录 {}  活跃绑定 {}",
                reports.len(),
                species_set.len(),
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
        kv_node(
            "照片索引",
            format!(
                "已缓存 {} 张照片的拍摄时间与物种",
                state.photo_index.as_ref().map_or(0, Vec::len)
            ),
        ),
    ];
    root.push(section_node("数据同步", sync_children));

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
    let mut lists_children = vec![
        hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                UiNode::TextInput {
                    id: "reports.search".to_string(),
                    placeholder: "搜索日期、地点或清单编号".to_string(),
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
        ),
        hstack_node(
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
                            label: "全部清单".to_string(),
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
                    "ebird.match.compute",
                    if state.matching {
                        "计算中"
                    } else {
                        "时间窗匹配"
                    },
                    ButtonVariant::Secondary,
                    reports.is_empty() || state.matching,
                ),
            ],
        ),
    ];

    if reports.is_empty() {
        lists_children.push(caption_node(
            "暂无 eBird 清单，请导入 MyEBirdData.csv / .zip 或粘贴清单号拉取",
            Tone::Muted,
        ));
    } else {
        let filtered = filtered_reports(
            &reports,
            &state.search_query,
            state.year_filter.as_deref(),
            &state.binding_filter,
        );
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
                    "{}  物种 {}  记录 {}  个体 {}  照片 {}",
                    format_sub_id_display(&report.report_key),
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
                action_id: Some(format!("ebird.select:{}", report.report_key)),
            })
            .collect();
        lists_children.push(UiNode::ScrollArea {
            max_height: Some(300.0),
            child: Box::new(UiNode::List {
                items,
                empty_text: "没有符合条件的 eBird 清单".to_string(),
            }),
        });
    }
    root.push(section_node("观鸟清单", lists_children));

    let selected_count = selected_rel_paths(ctx).len();
    if let Some(selected_key) = selected_key
        && let Some(report) = reports
            .iter()
            .find(|r| r.report_key == selected_key)
            .cloned()
    {
        let recs = records_of_report(&records, &report.report_key);
        let mut detail_children = vec![
            kv_node("清单编号", format_sub_id_display(&report.report_key)),
            kv_node("时间", report_date_label(&report)),
            kv_node("地点", report_location_label(&report)),
        ];
        if !report.protocol.trim().is_empty() || report.duration_minutes.is_some() {
            let proto = if report.protocol.trim().is_empty() {
                "未知协议".to_string()
            } else {
                report.protocol.trim().to_string()
            };
            let dur = report
                .duration_minutes
                .map(|m| format!("  {m} 分钟"))
                .unwrap_or_default();
            detail_children.push(kv_node("协议", format!("{proto}{dur}")));
        }
        if let (Some(lat), Some(lon)) = (report.lat, report.lon) {
            detail_children.push(kv_node("坐标", format!("{lat:.5}, {lon:.5}")));
        }
        let media_suffix = if report.ml_media_count > 0 {
            format!("  ML 媒体 {}", report.ml_media_count)
        } else {
            String::new()
        };
        detail_children.push(kv_node(
            "统计",
            format!(
                "物种 {}  记录 {}  个体 {}  绑定照片 {}{}",
                report.species_count,
                report.record_count,
                report.total_individuals,
                report.total_bound_photos,
                media_suffix
            ),
        ));
        detail_children.push(hstack_node(
            Spacing::Sm,
            Align::Center,
            vec![
                button_node(
                    "ebird.bind.report",
                    "绑定选中照片到整份清单",
                    ButtonVariant::Secondary,
                    selected_count == 0,
                ),
                button_node(
                    "ebird.match.compute_report",
                    if state.matching {
                        "计算中"
                    } else {
                        "匹配当前清单"
                    },
                    ButtonVariant::Secondary,
                    state.matching,
                ),
            ],
        ));
        let record_items: Vec<ListItem> = recs
            .iter()
            .map(|rec| {
                let ml_note = if rec.ml_catalog_numbers.is_empty() {
                    String::new()
                } else {
                    format!("  ML {}", rec.ml_catalog_numbers.join(" "))
                };
                ListItem {
                    id: rec.record_uid.clone(),
                    title: record_display_title(rec),
                    subtitle: Some(format!(
                        "{} {}  数量 {}{}",
                        if rec.obs_date.trim().is_empty() {
                            rec.start_time.trim().to_string()
                        } else {
                            rec.obs_date.trim().to_string()
                        },
                        rec.point_name.trim(),
                        rec.taxon_count.max(1),
                        ml_note
                    )),
                    badge: None,
                    action_id: Some(format!("ebird.bind.record:{}", rec.record_uid)),
                }
            })
            .collect();
        detail_children.push(caption_node("点击鸟种记录绑定选中照片", Tone::Muted));
        detail_children.push(UiNode::List {
            items: record_items,
            empty_text: "该清单暂无鸟种记录".to_string(),
        });
        root.push(section_node("清单详情", detail_children));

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
                let (title, subtitle) = link_display_ebird(link, &records, &report_map);
                bound_children.push(hstack_node(
                    Spacing::Sm,
                    Align::Center,
                    vec![
                        vstack_node(
                            Spacing::Xs,
                            vec![
                                text_node(title, TextStyle::Body, Tone::Primary),
                                caption_node(format!("{}  {subtitle}", link.rel_path), Tone::Muted),
                            ],
                        ),
                        button_node(
                            jump_action_id("ebird.jump", &link.folder, &link.rel_path),
                            "定位",
                            ButtonVariant::Ghost,
                            false,
                        ),
                        button_node(unbind_action_id(link), "解绑", ButtonVariant::Ghost, false),
                    ],
                ));
            }
            root.push(section_node("已绑定照片", bound_children));
        }
    }

    if let Some(plan) = state.match_preview.clone() {
        let mut preview_children = vec![caption_node(
            format!(
                "范围 {}  细记录 {} 项  整份清单 {} 项",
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
                title: "整份 eBird 清单".to_string(),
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
                    "ebird.match.apply_records",
                    "应用细记录匹配",
                    ButtonVariant::Primary,
                    plan.record_matches.is_empty(),
                ),
                button_node(
                    "ebird.match.apply_reports",
                    "应用清单匹配",
                    ButtonVariant::Secondary,
                    plan.report_matches.is_empty(),
                ),
                button_node("ebird.match.clear", "清除预览", ButtonVariant::Ghost, false),
            ],
        ));
        root.push(section_node("时间窗匹配预览", preview_children));
    }

    vstack_node(Spacing::Md, root)
}

fn render_inspector(state: &PluginState, ctx: &Value) -> UiNode {
    let Some(rel) = ctx_active_photo_rel(ctx) else {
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
        children.push(caption_node("未绑定 eBird 清单", Tone::Muted));
    } else {
        for link in matching {
            let (title, subtitle) = link_display_ebird(link, &records, &report_map);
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
        "ebird.open_bind",
        "绑定到 eBird 清单",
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
        text_node("绑定选中照片到 eBird 清单", TextStyle::Title, Tone::Primary),
        if selected.is_empty() {
            caption_node("未选择照片", Tone::Warning)
        } else {
            caption_node(format!("已选 {} 张照片", selected.len()), Tone::Secondary)
        },
    ];
    if reports.is_empty() {
        children.push(caption_node(
            "暂无可绑定的 eBird 清单，请先导入或拉取清单",
            Tone::Muted,
        ));
    } else {
        children.push(UiNode::Select {
            id: "bind.report".to_string(),
            label: "eBird 清单".to_string(),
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
                    title: record_display_title(rec),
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
                    action_id: Some(format!("ebird.bind.record:{}", rec.record_uid)),
                })
                .collect();
            children.push(UiNode::List {
                items,
                empty_text: "该清单暂无鸟种记录".to_string(),
            });
            children.push(button_node(
                "ebird.bind.report",
                "绑定整份清单",
                ButtonVariant::Primary,
                selected.is_empty(),
            ));
        }
    }
    children.push(button_node(
        "ebird.bind.close",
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
            let config = state.config.clone().unwrap_or_default();
            let has_source = !config.sync_dir.trim().is_empty()
                || !config.last_import_path.trim().is_empty()
                || !state.sync_dir_input.trim().is_empty()
                || !state.import_path_input.trim().is_empty();
            if !has_source {
                Ok(UiResponse {
                    tree: None,
                    effects: vec![
                        HostEffect::OpenCenterView {
                            slot_id: SLOT_CENTER.to_string(),
                        },
                        notify_effect("请先在 eBird 视图选择 MyEBirdData 文件或导出目录", true),
                    ],
                })
            } else if state.syncing {
                Ok(UiResponse {
                    tree: None,
                    effects: vec![
                        HostEffect::OpenCenterView {
                            slot_id: SLOT_CENTER.to_string(),
                        },
                        notify_effect("eBird 同步正在进行中", false),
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
                        start_job_effect(JOB_SYNC_NOW, "同步 eBird 观鸟记录", true),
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

fn apply_text_change(state: &mut PluginState, id: &str, value: String) {
    match id {
        "ebird.import_path" => state.import_path_input = value,
        "ebird.sync_dir" => state.sync_dir_input = value,
        "ebird.api_key" => state.api_key_input = value,
        "ebird.checklist_ids" => state.checklist_input = value,
        "reports.search" => state.search_query = value,
        _ => {}
    }
}

fn trigger_import_file(state: &mut PluginState, effects: &mut Vec<HostEffect>) {
    if state.syncing {
        effects.push(notify_effect("eBird 同步正在进行中", false));
        return;
    }
    if state.import_path_input.trim().is_empty() {
        let msg = "请输入或选择 MyEBirdData.csv / .zip 文件";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return;
    }
    state.syncing = true;
    state.error_message = None;
    effects.push(start_job_effect(
        JOB_IMPORT_FILE,
        "导入 eBird 导出文件",
        true,
    ));
}

fn trigger_sync_dir(state: &mut PluginState, effects: &mut Vec<HostEffect>) {
    if state.syncing {
        effects.push(notify_effect("eBird 同步正在进行中", false));
        return;
    }
    if state.sync_dir_input.trim().is_empty() {
        let msg = "请输入或选择包含 eBird 导出包的目录";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return;
    }
    state.syncing = true;
    state.error_message = None;
    effects.push(start_job_effect(JOB_SYNC_DIR, "扫描 eBird 同步目录", true));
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
            match id.as_str() {
                "ebird.import_path" => trigger_import_file(state, &mut effects),
                "ebird.sync_dir" => trigger_sync_dir(state, &mut effects),
                "ebird.checklist_ids" => start_fetch_checklists_click(state, &mut effects),
                "ebird.api_key" => save_api_key_click(host, state, &mut effects)?,
                _ => {}
            }
        }
        UiEvent::Mount
        | UiEvent::ContextChanged
        | UiEvent::ToggleChanged { .. }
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
    let settings = if slot == SLOT_CENTER {
        load_settings_from_ctx_or_host(host, ctx)
    } else {
        Settings::default()
    };
    let mut response = render_slot_response_with_settings(state, slot, ctx, settings)?;
    if !effects.is_empty() {
        effects.append(&mut response.effects);
        response.effects = effects;
    }
    Ok(response)
}

fn save_api_key_click<H: HostRpc>(
    host: &mut H,
    state: &mut PluginState,
    effects: &mut Vec<HostEffect>,
) -> Result<(), String> {
    let key = std::mem::take(&mut state.api_key_input).trim().to_string();
    if key.is_empty() {
        let msg = "请输入有效的 eBird API Key";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return Ok(());
    }
    let mut cfg = state.config.clone().unwrap_or_default();
    cfg.api_key = key;
    save_config_val(host, &cfg)?;
    let masked = cfg.api_key_masked();
    state.config = Some(cfg);
    state.error_message = None;
    let msg = format!("已保存 eBird API Key ({masked})");
    state.status_message = Some(msg.clone());
    effects.push(notify_effect(msg, false));
    Ok(())
}

fn start_fetch_checklists_click(state: &mut PluginState, effects: &mut Vec<HostEffect>) {
    if state.fetching {
        effects.push(notify_effect("eBird 清单拉取正在进行中", false));
        return;
    }
    let has_key = state.config.as_ref().is_some_and(EbirdConfig::has_api_key);
    if !has_key {
        let msg = "请先配置并保存 eBird API Key";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return;
    }
    if api::parse_checklist_ids(&state.checklist_input).is_empty() {
        let msg = "请输入至少一个有效的清单编号或链接（如 S123456789）";
        state.error_message = Some(msg.to_string());
        effects.push(notify_effect(msg, true));
        return;
    }
    state.fetching = true;
    state.error_message = None;
    effects.push(start_job_effect(
        JOB_FETCH_CHECKLISTS,
        "从 eBird API 拉取清单",
        true,
    ));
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
        "ebird.pick_file" => {
            effects.push(HostEffect::RunHostAction {
                action_id: "dialog.pick_files".to_string(),
                args: json!({
                    "mode": "checklist",
                    "target_id": "ebird.import_path",
                }),
            });
        }
        "ebird.pick_dir" => {
            effects.push(HostEffect::RunHostAction {
                action_id: "dialog.pick_files".to_string(),
                args: json!({
                    "mode": "folder",
                    "target_id": "ebird.sync_dir",
                }),
            });
        }
        "ebird.import_file" => {
            trigger_import_file(state, effects);
        }
        "ebird.sync_dir_btn" => {
            trigger_sync_dir(state, effects);
        }
        "ebird.sync_now" => {
            if state.syncing {
                effects.push(notify_effect("eBird 同步正在进行中", false));
            } else {
                state.syncing = true;
                state.error_message = None;
                effects.push(start_job_effect(JOB_SYNC_NOW, "同步 eBird 观鸟记录", true));
            }
        }
        "ebird.save_api_key" => {
            save_api_key_click(host, state, effects)?;
        }
        "ebird.clear_api_key" => {
            state.api_key_input.clear();
            let mut cfg = state.config.clone().unwrap_or_default();
            cfg.api_key.clear();
            save_config_val(host, &cfg)?;
            state.config = Some(cfg);
            let msg = "已清除 eBird API Key（本地清单与照片绑定保留）";
            state.status_message = Some(msg.to_string());
            state.error_message = None;
            effects.push(notify_effect(msg, false));
        }
        "ebird.fetch_checklists" => {
            start_fetch_checklists_click(state, effects);
        }
        "ebird.match.compute" | "ebird.match.compute_report" => {
            if !state.matching {
                let single = id == "ebird.match.compute_report";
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
                        "匹配当前 eBird 清单"
                    } else {
                        "计算时间窗匹配"
                    },
                    false,
                ));
            }
        }
        "ebird.match.apply_records" => {
            let has = state
                .match_preview
                .as_ref()
                .is_some_and(|p| !p.record_matches.is_empty());
            if !has {
                effects.push(notify_effect(
                    "没有可应用的细记录匹配，请先计算时间窗匹配",
                    true,
                ));
            } else {
                effects.push(start_job_effect(JOB_MATCH_RECORDS, "应用细记录匹配", false));
            }
        }
        "ebird.match.apply_reports" => {
            let has = state
                .match_preview
                .as_ref()
                .is_some_and(|p| !p.report_matches.is_empty());
            if !has {
                effects.push(notify_effect(
                    "没有可应用的整份清单匹配，请先计算时间窗匹配",
                    true,
                ));
            } else {
                effects.push(start_job_effect(
                    JOB_MATCH_REPORTS,
                    "应用整份清单匹配",
                    false,
                ));
            }
        }
        "ebird.match.clear" => {
            state.match_preview = None;
            state.match_scope.clear();
            state.status_message = Some("已清除匹配预览".to_string());
        }
        "ebird.open_bind" => {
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
        "ebird.bind.close" => {
            effects.push(HostEffect::CloseDialog);
            close = true;
        }
        "ebird.bind.report" => {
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
                        format!("ebird.bind_report:{report_key}"),
                        "绑定照片到整份 eBird 清单",
                        false,
                    ));
                } else {
                    effects.push(notify_effect("请先选择 eBird 清单", true));
                }
            }
        }
        _ => {
            if let Some(rest) = id.strip_prefix("ebird.select:") {
                state.selected_report_key = Some(rest.to_string());
            } else if let Some((folder, rel_path)) = parse_jump_action(id, "ebird.jump") {
                effects.push(HostEffect::JumpToPhoto { folder, rel_path });
            } else if let Some(uid) = id.strip_prefix("ebird.bind.record:") {
                let records = state.records.clone().unwrap_or_default();
                if let Some(rec) = records.iter().find(|r| r.record_uid == uid).cloned() {
                    if selected_rel_paths(ctx).is_empty() {
                        effects.push(notify_effect("请先选择要绑定的照片", true));
                    } else {
                        let label = format!("绑定照片到「{}」", record_display_title(&rec));
                        if slot == SLOT_BIND_DIALOG {
                            effects.push(HostEffect::CloseDialog);
                            close = true;
                        }
                        effects.push(start_job_effect(
                            format!("ebird.bind_record:{}", rec.record_uid),
                            label,
                            false,
                        ));
                    }
                } else {
                    effects.push(notify_effect("未找到目标鸟种记录", true));
                }
            } else if let Some(rest) = id.strip_prefix("ebird.unbind:") {
                let mut links = state.links.clone().unwrap_or_default();
                if let Some(idx) = find_link_by_token(&links, rest) {
                    let was_auto = links[idx].bind_source == "auto";
                    let now = chrono::Utc::now().to_rfc3339();
                    if unbind_link(&mut links, idx, &now) {
                        state.links = Some(links);
                        save_links(host, state)?;
                        let msg = if was_auto {
                            "已解绑 eBird 记录关联（自动匹配不会再次绑回）"
                        } else {
                            "已解绑 eBird 记录关联（本地照片与已有识别结果不受影响）"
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

// ============================================================================
// 后台任务（全程不持 Mutex 锁执行 I/O、网络或宿主 RPC）
// ============================================================================

fn handle_background_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    job_id: &str,
    ctx: &Value,
) -> Result<Vec<HostEffect>, String> {
    match job_id {
        JOB_IMPORT_FILE => job_import_file_shared(host, state),
        JOB_SYNC_DIR => job_sync_dir_shared(host, state),
        JOB_SYNC_NOW => job_sync_now_shared(host, state),
        JOB_FETCH_CHECKLISTS => job_fetch_checklists_shared(host, state),
        JOB_MATCH_COMPUTE => job_compute_match_shared(host, state, ctx, false),
        JOB_MATCH_COMPUTE_REPORT => job_compute_match_shared(host, state, ctx, true),
        JOB_MATCH_RECORDS => job_apply_match_shared(host, state, ctx, true, false),
        JOB_MATCH_REPORTS => job_apply_match_shared(host, state, ctx, false, true),
        other => {
            if let Some(uid) = other.strip_prefix("ebird.bind_record:") {
                job_bind_record_shared(host, state, ctx, uid)
            } else if let Some(report_key) = other.strip_prefix("ebird.bind_report:") {
                job_bind_report_shared(host, state, ctx, report_key)
            } else {
                Ok(vec![notify_effect(format!("未知后台任务：{other}"), true)])
            }
        }
    }
}

fn merge_synced_records_to_atlas<H: HostRpc>(host: &mut H, records: &[StoredRecord]) -> String {
    let settings = load_settings(host);
    if !settings.sync_to_atlas {
        return String::new();
    }
    match core_import_atlas_records(host, records, "ebird") {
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

fn apply_imported_records_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    incoming: &[StoredRecord],
    source_label: &str,
    last_import_path: Option<String>,
    sync_dir: Option<String>,
    now: &str,
) -> Result<String, String> {
    let (existing, mut cfg) = {
        let guard = lock_state(state);
        (
            guard.records.clone().unwrap_or_default(),
            guard.config.clone().unwrap_or_default(),
        )
    };
    let (merged, stats) = merge_records_by_report(&existing, incoming);
    if let Some(p) = last_import_path {
        cfg.last_import_path = p;
    }
    if let Some(d) = sync_dir {
        cfg.sync_dir = d;
    }
    cfg.last_sync_at = Some(now.to_string());
    cfg.last_sync_source = Some(source_label.to_string());

    save_records_val(host, &merged)?;
    save_config_val(host, &cfg)?;
    {
        let mut guard = lock_state(state);
        guard.records = Some(merged.clone());
        guard.config = Some(cfg);
    }
    let atlas_note = merge_synced_records_to_atlas(host, &merged);
    Ok(format!(
        "eBird 同步完成（{source_label}）：清单 {} 份，总记录 {} 条（新增 {} / 更新 {}）{atlas_note}",
        stats.checklists, stats.total, stats.inserted, stats.updated
    ))
}

fn job_import_file_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Vec<HostEffect>, String> {
    let path_str = {
        let mut guard = lock_state(state);
        guard.error_message = None;
        guard.import_path_input.trim().to_string()
    };
    let res = (|| -> Result<String, String> {
        if path_str.is_empty() {
            return Err("请先选择或输入 MyEBirdData.csv / .zip 文件路径".to_string());
        }
        let now = chrono::Utc::now().to_rfc3339();
        let parsed =
            parser::parse_ebird_file(Path::new(&path_str), &now).map_err(|e| e.to_string())?;
        let label = format!("文件 {}", parsed.file_name);
        apply_imported_records_shared(
            host,
            state,
            &parsed.records,
            &label,
            Some(path_str),
            None,
            &now,
        )
    })();
    let mut guard = lock_state(state);
    guard.syncing = false;
    match res {
        Ok(msg) => {
            guard.status_message = Some(msg.clone());
            guard.error_message = None;
            Ok(vec![notify_effect(msg, false)])
        }
        Err(err) => {
            let msg = format!("eBird 导入失败：{err}");
            guard.error_message = Some(msg.clone());
            guard.status_message = None;
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

fn job_sync_dir_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Vec<HostEffect>, String> {
    let dir_str = {
        let mut guard = lock_state(state);
        guard.error_message = None;
        let inp = guard.sync_dir_input.trim().to_string();
        if !inp.is_empty() {
            inp
        } else {
            guard
                .config
                .as_ref()
                .map(|c| c.sync_dir.trim().to_string())
                .unwrap_or_default()
        }
    };
    let res = (|| -> Result<String, String> {
        if dir_str.is_empty() {
            return Err("请先选择或输入 eBird 导出目录".to_string());
        }
        let latest = parser::find_latest_ebird_file_in_dir(Path::new(&dir_str))?
            .ok_or_else(|| format!("目录 {} 中未找到 MyEBirdData.csv 或 eBird 压缩包", dir_str))?;
        let now = chrono::Utc::now().to_rfc3339();
        let parsed = parser::parse_ebird_file(&latest, &now).map_err(|e| e.to_string())?;
        let label = format!("目录 {}", parsed.file_name);
        apply_imported_records_shared(
            host,
            state,
            &parsed.records,
            &label,
            Some(latest.to_string_lossy().into_owned()),
            Some(dir_str),
            &now,
        )
    })();
    let mut guard = lock_state(state);
    guard.syncing = false;
    match res {
        Ok(msg) => {
            guard.status_message = Some(msg.clone());
            guard.error_message = None;
            Ok(vec![notify_effect(msg, false)])
        }
        Err(err) => {
            let msg = format!("eBird 目录同步失败：{err}");
            guard.error_message = Some(msg.clone());
            guard.status_message = None;
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

fn job_sync_now_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Vec<HostEffect>, String> {
    let (has_dir, has_file) = {
        let guard = lock_state(state);
        let cfg = guard.config.as_ref();
        let d = !guard.sync_dir_input.trim().is_empty()
            || cfg.is_some_and(|c| !c.sync_dir.trim().is_empty());
        let f = !guard.import_path_input.trim().is_empty()
            || cfg.is_some_and(|c| !c.last_import_path.trim().is_empty());
        (d, f)
    };
    if has_dir {
        job_sync_dir_shared(host, state)
    } else if has_file {
        // 确保从 config 回填路径（若输入框为空）
        {
            let mut guard = lock_state(state);
            if guard.import_path_input.trim().is_empty()
                && let Some(p) = guard
                    .config
                    .as_ref()
                    .map(|c| c.last_import_path.trim().to_string())
                    .filter(|s| !s.is_empty())
            {
                guard.import_path_input = p;
            }
        }
        job_import_file_shared(host, state)
    } else {
        let mut guard = lock_state(state);
        guard.syncing = false;
        let msg = "请先选择 MyEBirdData.csv / .zip 文件或配置同步目录";
        guard.error_message = Some(msg.to_string());
        Ok(vec![notify_effect(msg, true)])
    }
}

fn job_fetch_checklists_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
) -> Result<Vec<HostEffect>, String> {
    let (raw_ids, mut cfg, base_url) = {
        let mut guard = lock_state(state);
        guard.error_message = None;
        (
            guard.checklist_input.clone(),
            guard.config.clone().unwrap_or_default(),
            guard
                .api_base_override
                .clone()
                .unwrap_or_else(|| DEFAULT_API_BASE.to_string()),
        )
    };
    let res = (|| -> Result<String, String> {
        let api_key = cfg.api_key.trim().to_string();
        if api_key.is_empty() {
            return Err("请先配置并保存 eBird API Key".to_string());
        }
        let ids = api::parse_checklist_ids(&raw_ids);
        if ids.is_empty() {
            return Err("未识别到有效的清单编号（如 S123456789）".to_string());
        }
        let mut checklists = Vec::with_capacity(ids.len());
        let mut missing_codes: HashSet<String> = HashSet::new();
        for sid in &ids {
            let cl = api::fetch_checklist(&base_url, &api_key, sid).map_err(|e| e.to_string())?;
            if !cl.loc_id.is_empty() && !cfg.hotspot_cache.contains_key(&cl.loc_id) {
                if let Some(hs) = api::fetch_hotspot_info(&base_url, &api_key, &cl.loc_id)
                    .map_err(|e| e.to_string())?
                {
                    cfg.hotspot_cache.insert(cl.loc_id.clone(), hs);
                }
            }
            for ob in &cl.obs {
                if !cfg.taxonomy_cache.contains_key(&ob.species_code) {
                    missing_codes.insert(ob.species_code.clone());
                }
            }
            checklists.push(cl);
        }
        if !missing_codes.is_empty() {
            let code_list: Vec<String> = missing_codes.into_iter().collect();
            let fetched_taxa = api::fetch_taxonomy_subset(&base_url, &api_key, &code_list)
                .map_err(|e| e.to_string())?;
            for tax in fetched_taxa {
                cfg.taxonomy_cache.insert(tax.species_code.clone(), tax);
            }
        }
        let now = chrono::Utc::now().to_rfc3339();
        let mut incoming: Vec<StoredRecord> = Vec::new();
        for cl in &checklists {
            let hs = cfg.hotspot_cache.get(&cl.loc_id);
            incoming.extend(api::checklist_to_stored_records(
                cl,
                hs,
                &cfg.taxonomy_cache,
                &now,
            ));
        }
        let existing = { lock_state(state).records.clone().unwrap_or_default() };
        let (merged, stats) = merge_records_by_report(&existing, &incoming);
        cfg.last_sync_at = Some(now);
        cfg.last_sync_source = Some(format!("API {} 份清单", checklists.len()));
        save_records_val(host, &merged)?;
        save_config_val(host, &cfg)?;
        {
            let mut guard = lock_state(state);
            guard.records = Some(merged.clone());
            guard.config = Some(cfg);
            if let Some(first) = incoming.first() {
                guard.selected_report_key = Some(first.report_key.clone());
            }
        }
        let atlas_note = merge_synced_records_to_atlas(host, &merged);
        Ok(format!(
            "已从 eBird API 拉取 {} 份清单，共 {} 条（新增 {} / 更新 {}）{atlas_note}",
            checklists.len(),
            stats.total,
            stats.inserted,
            stats.updated
        ))
    })();
    let mut guard = lock_state(state);
    guard.fetching = false;
    match res {
        Ok(msg) => {
            guard.status_message = Some(msg.clone());
            guard.error_message = None;
            Ok(vec![notify_effect(msg, false)])
        }
        Err(err) => {
            let msg = format!("eBird API 拉取失败：{err}");
            guard.error_message = Some(msg.clone());
            guard.status_message = None;
            Ok(vec![notify_effect(msg, true)])
        }
    }
}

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
    single_report: bool,
) -> Result<String, String> {
    refresh_photo_index_shared(host, state)?;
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
        return Err("暂无可匹配的 eBird 清单，请先导入或拉取清单".to_string());
    }
    let reports: Vec<ReportSummary> = if single_report {
        selected_report_key
            .and_then(|key| all_reports.iter().find(|r| r.report_key == key).cloned())
            .into_iter()
            .collect()
    } else {
        all_reports
    };
    if reports.is_empty() {
        return Err("请先选择一份 eBird 清单".to_string());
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
        "当前清单".to_string()
    } else {
        format!("全部 {} 份清单", reports.len())
    };
    let msg = if plan.total_matches() == 0 {
        "未发现新的可匹配照片（可调大时间容差或先浏览照片库目录）".to_string()
    } else {
        format!("匹配预览就绪：物种细记录命中 {rec_n} 项，整份清单命中 {rep_n} 项")
    };
    {
        let mut guard = lock_state(state);
        guard.match_scope = scope;
        guard.match_preview = Some(plan);
    }
    Ok(msg)
}

fn job_compute_match_shared<H: HostRpc>(
    host: &mut H,
    state: &Mutex<PluginState>,
    _ctx: &Value,
    single: bool,
) -> Result<Vec<HostEffect>, String> {
    let result = compute_match_shared(host, state, single);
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
    let do_writeback = target_kind == "record"
        && settings.auto_writeback_species
        && (!species_cn.trim().is_empty() || !latin_name.trim().is_empty());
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
            "手动绑定整份 eBird 清单"
        } else {
            "手动绑定 eBird 鸟种细记录"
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
        format!("已将 {bound} 张照片绑定到整份 eBird 清单（未改写物种）")
    } else {
        let species_label = if !species_cn.trim().is_empty() {
            species_cn
        } else {
            latin_name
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
    let (eff_cn, eff_latin) = record_species_for_writeback(&rec);
    bind_selected_photos_shared(
        host,
        state,
        ctx,
        "record",
        &rec.report_key,
        &rec.record_uid,
        &eff_cn,
        &eff_latin,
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
        let msg = "未找到目标 eBird 清单";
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
            if do_writeback && (!m.species_cn.trim().is_empty() || !m.latin_name.trim().is_empty())
            {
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
        "已应用匹配：细记录 {linked_records} 项、整份清单 {linked_reports} 项（{}）",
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
        eprintln!("photo-plugin-ebird 服务循环异常退出: {err}");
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

    fn sample_ebird_record(uid: &str, report_key: &str, cn: &str, latin: &str) -> StoredRecord {
        StoredRecord {
            record_uid: uid.to_string(),
            report_key: report_key.to_string(),
            serial_id: report_key
                .strip_prefix("sub:")
                .unwrap_or(report_key)
                .to_string(),
            raw_taxon_name: cn.to_string(),
            species_cn: cn.to_string(),
            latin_name: latin.to_string(),
            en_name: "Little Egret".to_string(),
            start_time: "2026-12-10 08:30:00".to_string(),
            end_time: "2026-12-10 10:00:00".to_string(),
            obs_date: "2026-12-10".to_string(),
            province: "江苏省".to_string(),
            city: "南京市".to_string(),
            point_name: "玄武湖".to_string(),
            taxon_count: 2,
            lat: Some(32.071),
            lon: Some(118.798),
            protocol: "Traveling".to_string(),
            duration_minutes: Some(90),
            synced_at: "2026-12-18T00:00:00Z".to_string(),
            ..StoredRecord::default()
        }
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
    fn test_api_key_never_echoed_and_masked_in_ui() {
        let mut host = FakeHost::default();
        let mut state = PluginState::default();
        state.api_key_input = "ebird-secret-key-9876".to_string();
        let resp = handle_request(
            &mut host,
            &mut state,
            "ui.event",
            &json!({
                "slotId": SLOT_CENTER,
                "event": { "type": "click", "id": "ebird.save_api_key" },
                "ctx": {}
            }),
        )
        .unwrap();
        let parsed = parse_response(resp);
        let serialized = serde_json::to_string(&parsed).unwrap();
        assert!(
            !serialized.contains("ebird-secret-key-9876"),
            "saved api key plaintext must never appear in UiResponse"
        );
        assert!(tree_contains(&parsed, "****9876"));
        assert!(state.api_key_input.is_empty());
    }

    #[test]
    fn test_pick_file_action_and_text_submitted_imports_csv_and_syncs_atlas_with_lng() {
        let tmp = std::env::temp_dir().join(format!("pitta_ebird_import_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let csv_path = tmp.join("MyEBirdData.csv");
        let csv = "Submission ID,Common Name,Scientific Name,Count,State/Province,County,Location,Latitude,Longitude,Date,Time,Protocol,Duration (Min),Checklist Comments\n\
                   S123456789,Common Kingfisher,Alcedo atthis,2,CN-32,南京市,玄武湖,32.071,118.798,2026-12-10,08:30 AM,Traveling,90,清晨观察\n";
        std::fs::write(&csv_path, csv).unwrap();

        let mut host = FakeHost::default();
        let mut state = PluginState::default();

        // 点击选择文件按钮触发 dialog.pick_files
        let pick_resp = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_CENTER,
                    "event": { "type": "click", "id": "ebird.pick_file" },
                    "ctx": {}
                }),
            )
            .unwrap(),
        );
        assert!(pick_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::RunHostAction { action_id, args }
                if action_id == "dialog.pick_files"
                    && args.get("mode").and_then(Value::as_str) == Some("checklist")
        )));

        // 文件选择器回传 TextSubmitted 启动后台导入任务
        let sub_resp = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_CENTER,
                    "event": {
                        "type": "text_submitted",
                        "id": "ebird.import_path",
                        "value": csv_path.to_string_lossy()
                    },
                    "ctx": {}
                }),
            )
            .unwrap(),
        );
        assert!(sub_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::StartBackgroundJob { job_id, .. } if job_id == JOB_IMPORT_FILE
        )));

        let effects: Vec<HostEffect> = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "background.run",
                &json!({ "jobId": JOB_IMPORT_FILE, "ctx": {} }),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::Notify {
                is_error: false,
                ..
            }
        )));
        assert_eq!(host.records_imports.len(), 1);
        let imported = host.records_imports[0]
            .get("records")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(
            imported[0].get("source").and_then(Value::as_str),
            Some("ebird")
        );
        assert_eq!(imported[0].get("lat").and_then(Value::as_f64), Some(32.071));
        assert_eq!(
            imported[0].get("lng").and_then(Value::as_f64),
            Some(118.798)
        );
        assert_eq!(
            imported[0].get("submission_id").and_then(Value::as_str),
            Some("sub:S123456789")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_api_fetch_then_csv_upgrade_preserves_photo_links_and_tombstones() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("");
                let body = if path == "/product/checklist/view/S123456789" {
                    r#"{"subId":"S123456789","locId":"L1001","obsDt":"2026-12-10 08:30","durationHrs":1.5,"protocolId":"P22","obs":[{"speciesCode":"comkin1","howManyStr":"2"}]}"#
                } else if path == "/ref/hotspot/info/L1001" {
                    r#"{"locId":"L1001","name":"玄武湖","lat":32.071,"lng":118.798,"subnational1Code":"CN-32","subnational2Name":"南京市"}"#
                } else {
                    r#"[{"speciesCode":"comkin1","sciName":"Alcedo atthis","comName":"普通翠鸟"}]"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let mut host = FakeHost::default();
        host.storage.insert(
            KEY_CONFIG.to_string(),
            serde_json::to_value(EbirdConfig {
                api_key: "key-123".into(),
                ..Default::default()
            })
            .unwrap(),
        );
        let mut state = PluginState::default();
        state.api_base_override = Some(format!("http://{addr}"));
        state.checklist_input = "https://ebird.org/checklist/S123456789".into();

        // 1. 先走 API 拉取 S123456789
        let _ = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": JOB_FETCH_CHECKLISTS, "ctx": {} }),
        )
        .unwrap();
        server.join().unwrap();
        let api_uid = state.records.as_ref().unwrap()[0].record_uid.clone();

        // 2. 绑定照片到该记录
        host.metadata
            .insert("a.jpg".into(), json!({ "subjects": [], "taxon_name": "" }));
        let ctx = json!({
            "activeFolder": "/photos",
            "selectedPaths": ["/photos/a.jpg"],
            "activePhoto": { "relPath": "a.jpg" }
        });
        let _ = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": format!("ebird.bind_record:{api_uid}"), "ctx": ctx }),
        )
        .unwrap();
        assert_eq!(state.links.as_ref().unwrap().len(), 1);

        // 3. 随后导入包含 S123456789 的 MyEBirdData.csv，record_uid 一致且不破坏绑定
        let tmp = std::env::temp_dir().join(format!("pitta_ebird_merge_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let csv_path = tmp.join("MyEBirdData.csv");
        let csv = "Submission ID,Common Name,Scientific Name,Count,State/Province,County,Location,Latitude,Longitude,Date,Time,Protocol,Duration (Min),ML Catalog Numbers\n\
                   S123456789,Common Kingfisher,Alcedo atthis,2,CN-32,南京市,玄武湖,32.071,118.798,2026-12-10,08:30 AM,Traveling,90,ML9999\n";
        std::fs::write(&csv_path, csv).unwrap();
        state.import_path_input = csv_path.to_string_lossy().into_owned();
        let _ = handle_request(
            &mut host,
            &mut state,
            "background.run",
            &json!({ "jobId": JOB_IMPORT_FILE, "ctx": ctx }),
        )
        .unwrap();
        let recs = state.records.as_ref().unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].record_uid, api_uid);
        assert_eq!(recs[0].ml_catalog_numbers, vec!["ML9999"]);
        assert_eq!(state.links.as_ref().unwrap().len(), 1);
        assert_eq!(state.links.as_ref().unwrap()[0].record_uid, api_uid);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_jump_to_photo_and_unbind_and_multi_bird_writeback() {
        let mut host = FakeHost::default();
        let rec = sample_ebird_record("ebrec:1", "sub:S100", "白鹭", "Egretta garzetta");
        host.storage.insert(
            KEY_RECORDS.to_string(),
            serde_json::to_value(vec![rec]).unwrap(),
        );
        host.metadata.insert(
            "a.jpg".into(),
            json!({
                "subjects": [
                    { "display_name": "普通翠鸟", "latin_name": "Alcedo atthis" }
                ]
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

        // 绑定并校验多鸟追加 ApplyTaxon(subject_index = 1)
        let effects: Vec<HostEffect> = serde_json::from_value(
            handle_request(
                &mut host,
                &mut state,
                "background.run",
                &json!({ "jobId": "ebird.bind_record:ebrec:1", "ctx": ctx }),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(effects.iter().any(|e| matches!(
            e,
            HostEffect::ApplyTaxon { subject_index: 1, taxon, mark_verified: true, overwrite_verified: true, .. }
                if taxon.cn_name == "白鹭" && taxon.latin_name == "Egretta garzetta"
        )));

        // 中心视图渲染应包含定位按钮，点击触发 JumpToPhoto
        let render = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.render",
                &json!({ "slotId": SLOT_CENTER, "ctx": ctx }),
            )
            .unwrap(),
        );
        let jump_id = jump_action_id("ebird.jump", "/photos", "a.jpg");
        assert!(tree_contains(&render, &jump_id));

        let jump_resp = parse_response(
            handle_request(
                &mut host,
                &mut state,
                "ui.event",
                &json!({
                    "slotId": SLOT_CENTER,
                    "event": { "type": "click", "id": jump_id },
                    "ctx": ctx
                }),
            )
            .unwrap(),
        );
        assert!(jump_resp.effects.iter().any(|e| matches!(
            e,
            HostEffect::JumpToPhoto { folder, rel_path } if folder == "/photos" && rel_path == "a.jpg"
        )));
    }

    #[test]
    fn test_duplex_background_match_does_not_block_ui_render() {
        use photo_plugin::transport::{SocketListener, read_frame, write_frame};
        use std::time::Duration;

        let listener = SocketListener::bind_endpoint("tcp://127.0.0.1:0").unwrap();
        let endpoint = listener.endpoint();
        let mut init_state = PluginState::default();
        init_state.config = Some(EbirdConfig::default());
        init_state.records = Some(vec![sample_ebird_record(
            "ebrec:1",
            "sub:S100",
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

        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": 300, "method": "background.run", "params": {"jobId": JOB_MATCH_COMPUTE, "ctx": {"activeFolder": "/photos"}}}),
        )
        .unwrap();
        let list_req = read_frame(&mut stream).unwrap().unwrap();
        assert_eq!(list_req["method"], "host.library.list");
        let list_req_id = list_req["id"].clone();

        write_frame(
            &mut stream,
            &json!({
                "jsonrpc": "2.0",
                "id": 301,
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
        assert_eq!(render_reply["id"], 301);
        assert!(
            serde_json::to_string(&render_reply)
                .unwrap()
                .contains("计算中")
        );

        write_frame(
            &mut stream,
            &json!({"jsonrpc": "2.0", "id": list_req_id, "result": {"folder": "", "photos": []}}),
        )
        .unwrap();
        loop {
            let msg = read_frame(&mut stream).unwrap().unwrap();
            if msg.get("id") == Some(&json!(300)) {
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
