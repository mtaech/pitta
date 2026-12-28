//! 全局命令面板（Ctrl+K）纯数据模型与检索排序引擎（对应 ADR 0013）。
//!
//! 特点：
//! - 无 UI / IO 依赖，完全可单元测试；
//! - 统一汇总主视图切换、侧栏与底部面板、快捷智能视图、筛选识别、整理导出与系统入口；
//! - 支持中文子串、英文大小写不敏感子串、以及拼音首字母子串/子序列检索；
//! - 最近执行过的 Top-5 匹配命令置顶，不可用命令透明保留在尾部并展示门控原因。

use std::borrow::Cow;

use photo_plugin::{ActionGroupId, BoundAction};
use photo_recognize::pinyin::{is_subsequence, pinyin_initials};

/// 命令分类（右侧展示中性分类胶囊）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    View,
    Panel,
    Triage,
    Organize,
    SmartView,
    System,
    Plugin,
}

impl CommandCategory {
    pub fn label(&self) -> &'static str {
        match self {
            Self::View => "视图",
            Self::Panel => "面板",
            Self::Triage => "筛选识别",
            Self::Organize => "整理导出",
            Self::SmartView => "快捷视图",
            Self::System => "系统",
            Self::Plugin => "插件",
        }
    }
}

/// 命令面板动作枚举（覆盖全工作区核心视图、面板、快捷视图、动作与插件动态动作）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CommandId {
    // ── 主视图 ──
    Grid,
    Preview,
    Slideshow,
    // ── 左右底面板 ──
    FileTree,
    BatchOps,
    RightInfo,
    RightAdjust,
    RightCopy,
    BottomTaskConsole,
    ToggleBottom,
    // ── 快捷视图 ──
    All,
    Pick,
    Lifer,
    Protected,
    BirdsInFlight,
    // ── 筛选与标定 ──
    SetPick,
    SetReject,
    RunImageTaggers,
    ToggleLightsOut,
    // ── 整理与导出 ──
    OpenImport,
    ExportPhotos,
    BatchRename,
    Rescan,
    // ── 系统 ──
    OpenPlugins,
    OpenSettings,
    TaskCenter,
    // ── 插件动态动作 ──
    PluginAction {
        plugin_id: String,
        action_id: String,
        command: Option<String>,
    },
}

/// 单条命令元数据与动态可用性状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEntry {
    pub id: Cow<'static, str>,
    pub cmd: CommandId,
    pub title: Cow<'static, str>,
    pub category: CommandCategory,
    pub shortcut: Option<Cow<'static, str>>,
    pub keywords: Cow<'static, str>,
    pub unavailable_reason: Option<Cow<'static, str>>,
}

/// 内置插件启用状态快照（控制命令面板内置条目的显隐门控；默认全启用以兼容基础单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledCommandFlags {
    pub bird_pose_tagger: bool,
    pub has_image_taggers: bool,
    pub has_any_recognition: bool,
    pub has_atlas: bool,
}

impl Default for BundledCommandFlags {
    fn default() -> Self {
        Self {
            bird_pose_tagger: true,
            has_image_taggers: true,
            has_any_recognition: true,
            has_atlas: true,
        }
    }
}

/// 命令可用性上下文快照（纯值传递，便于单测构造）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CommandAvailabilityCtx {
    pub has_items: bool,
    pub selected_count: usize,
    pub is_removable: bool,
    pub has_dir: bool,
    pub bundled_enabled: BundledCommandFlags,
}

fn builtin_entry(
    id: &'static str,
    cmd: CommandId,
    title: &'static str,
    category: CommandCategory,
    shortcut: Option<&'static str>,
    keywords: &'static str,
    unavailable_reason: Option<&'static str>,
) -> CommandEntry {
    CommandEntry {
        id: Cow::Borrowed(id),
        cmd,
        title: Cow::Borrowed(title),
        category,
        shortcut: shortcut.map(Cow::Borrowed),
        keywords: Cow::Borrowed(keywords),
        unavailable_reason: unavailable_reason.map(Cow::Borrowed),
    }
}

fn is_builtin_cmd_enabled(cmd: &CommandId, flags: &BundledCommandFlags) -> bool {
    match cmd {
        CommandId::BirdsInFlight => flags.bird_pose_tagger,
        CommandId::RunImageTaggers => flags.has_image_taggers,
        CommandId::Lifer | CommandId::Protected => flags.has_atlas,
        _ => true,
    }
}

/// 根据当前工作区上下文构造完整命令目录，并为不满足前置条件的命令标注门控原因。
pub fn build_command_catalog(ctx: &CommandAvailabilityCtx) -> Vec<CommandEntry> {
    build_command_catalog_with_plugins(ctx, &[])
}

/// 根据当前工作区上下文与已启用插件的 `CommandPalette` 动作贡献构造完整命令目录。
pub fn build_command_catalog_with_plugins(
    ctx: &CommandAvailabilityCtx,
    plugin_actions: &[BoundAction],
) -> Vec<CommandEntry> {
    let need_items = (!ctx.has_items).then_some("当前目录无照片");
    let need_selected = (ctx.selected_count == 0).then_some("需选中照片");
    let need_dir = (!ctx.has_dir).then_some("未打开目录");
    let readonly_card = ctx.is_removable.then_some("只读存储卡不可用");

    let mut entries = vec![
        // ── 主视图 ──
        builtin_entry(
            "view.grid",
            CommandId::Grid,
            "切换到图库视图",
            CommandCategory::View,
            Some("G"),
            "tk tuku grid gallery view 视图 图库",
            None,
        ),
        builtin_entry(
            "view.preview",
            CommandId::Preview,
            "切换到单图预览",
            CommandCategory::View,
            Some("G"),
            "yl yulan dtyl preview single view 预览 单图",
            if !ctx.has_items {
                Some("当前目录无媒体")
            } else if ctx.selected_count == 0 {
                Some("需选中媒体")
            } else {
                None
            },
        ),
        builtin_entry(
            "view.slideshow",
            CommandId::Slideshow,
            "开始幻灯片放映",
            CommandCategory::View,
            Some("S"),
            "hdp huandengpian fy slideshow play 幻灯片 放映",
            (!ctx.has_items).then_some("当前目录无媒体"),
        ),
        // ── 左右底面板 ──
        builtin_entry(
            "panel.left.file_tree",
            CommandId::FileTree,
            "切换左栏文件树与快捷视图",
            CommandCategory::Panel,
            Some("Ctrl+["),
            "wjs wenjianshu ml mulu explorer file tree left 文件树 左栏",
            None,
        ),
        builtin_entry(
            "panel.left.batch_ops",
            CommandId::BatchOps,
            "切换左栏批量操作面板",
            CommandCategory::Panel,
            None,
            "plcz piliang batch ops panel left 批处理 批量操作",
            readonly_card,
        ),
        builtin_entry(
            "panel.right.info",
            CommandId::RightInfo,
            "打开右栏照片信息面板",
            CommandCategory::Panel,
            Some("Alt+1"),
            "xx xinxi exif metadata info right panel 信息 右栏",
            None,
        ),
        builtin_entry(
            "panel.right.adjust",
            CommandId::RightAdjust,
            "打开右栏暗房调整面板",
            CommandCategory::Panel,
            Some("Alt+2"),
            "tz tiaozheng af anfang adjust crop raw 调整 暗房",
            None,
        ),
        builtin_entry(
            "panel.right.copy",
            CommandId::RightCopy,
            "打开右栏保存到电脑面板",
            CommandCategory::Panel,
            None,
            "bc baocun fz fuzhi copy transfer 保存 复制",
            None,
        ),
        builtin_entry(
            "panel.bottom.tasks",
            CommandId::BottomTaskConsole,
            "打开底部任务与日志控制台",
            CommandCategory::Panel,
            None,
            "rw renwu rz rizhi task console log bottom 任务 日志",
            None,
        ),
        builtin_entry(
            "panel.bottom.toggle",
            CommandId::ToggleBottom,
            "展开或收起底部工具抽屉",
            CommandCategory::Panel,
            Some("Ctrl+J"),
            "db dibu ct chouti bottom dock toggle 底部 抽屉",
            None,
        ),
        // ── 快捷视图 ──
        builtin_entry(
            "smart.all",
            CommandId::All,
            "快捷视图 全部媒体",
            CommandCategory::SmartView,
            None,
            "qb quanbu all media reset smart view 全部 快捷视图",
            None,
        ),
        builtin_entry(
            "smart.pick",
            CommandId::Pick,
            "快捷视图 仅看入选",
            CommandCategory::SmartView,
            None,
            "rx ruxuan pick flagged smart view 入选",
            None,
        ),
        builtin_entry(
            "smart.lifer",
            CommandId::Lifer,
            "快捷视图 个人新种 Lifer",
            CommandCategory::SmartView,
            None,
            "grxz xz xinzhong lifer new species 新种",
            None,
        ),
        builtin_entry(
            "smart.protected",
            CommandId::Protected,
            "快捷视图 重点保护物种",
            CommandCategory::SmartView,
            None,
            "zdbh bh baohu protected wildlife 保护物种",
            None,
        ),
        builtin_entry(
            "smart.bif",
            CommandId::BirdsInFlight,
            "快捷视图 飞版 BIF",
            CommandCategory::SmartView,
            None,
            "fb feiban bif birds in flight 飞版",
            None,
        ),
        // ── 筛选与标定 ──
        builtin_entry(
            "triage.set_pick",
            CommandId::SetPick,
            "标记为入选 Pick",
            CommandCategory::Triage,
            Some("P"),
            "rx ruxuan bj biaoji pick flag 入选 标记",
            need_selected,
        ),
        builtin_entry(
            "triage.set_reject",
            CommandId::SetReject,
            "标记为淘汰 Reject",
            CommandCategory::Triage,
            Some("X"),
            "tt taotai bj biaoji reject flag 淘汰 标记",
            need_selected,
        ),
        builtin_entry(
            "triage.run_image_taggers",
            CommandId::RunImageTaggers,
            "运行图片标签器",
            CommandCategory::Triage,
            None,
            "bq biaoqian dabiao tagger pose bif 标签 打标 姿态",
            need_items,
        ),
        builtin_entry(
            "triage.lights_out",
            CommandId::ToggleLightsOut,
            "切换关灯暗房模式",
            CommandCategory::Triage,
            Some("L"),
            "gd guandeng xd xideng lights out dim blackout 关灯 熄灯",
            None,
        ),
        // ── 整理与导出 ──
        builtin_entry(
            "organize.open_import",
            CommandId::OpenImport,
            "打开存储卡与目录照片导入",
            CommandCategory::Organize,
            Some("Ctrl+Shift+I"),
            "dr daoru sdk import ingest card 存储卡 导入",
            None,
        ),
        builtin_entry(
            "organize.export_photos",
            CommandId::ExportPhotos,
            "导出照片",
            CommandCategory::Organize,
            Some("Ctrl+E"),
            "dc daochu zp zhaopian export jpeg tiff 导出",
            need_items,
        ),
        builtin_entry(
            "organize.batch_rename",
            CommandId::BatchRename,
            "批量重命名照片",
            CommandCategory::Organize,
            None,
            "cmm chongmingming rename batch 重命名",
            need_items.or(readonly_card),
        ),
        builtin_entry(
            "organize.rescan",
            CommandId::Rescan,
            "重新扫描当前目录",
            CommandCategory::Organize,
            Some("F5"),
            "cs sm saomiao sx shuaxin rescan refresh 重扫 刷新",
            need_dir,
        ),
        // ── 系统 ──
        builtin_entry(
            "system.open_plugins",
            CommandId::OpenPlugins,
            "打开插件与扩展模块管理",
            CommandCategory::System,
            Some("Ctrl+Shift+X"),
            "cj chajian kz kuozhan plugins extensions 插件 扩展",
            None,
        ),
        builtin_entry(
            "system.open_settings",
            CommandId::OpenSettings,
            "打开偏好设置",
            CommandCategory::System,
            Some("Ctrl+,"),
            "sz shezhi ph pianhao settings preferences 设置",
            None,
        ),
        builtin_entry(
            "system.task_center",
            CommandId::TaskCenter,
            "打开或收起后台任务中心",
            CommandCategory::System,
            Some("Ctrl+Shift+T"),
            "rwzx renwu task center background jobs 任务中心",
            None,
        ),
    ];

    entries.retain(|e| is_builtin_cmd_enabled(&e.cmd, &ctx.bundled_enabled));

    for act in plugin_actions {
        if act.decl.add_to_group != ActionGroupId::CommandPalette {
            continue;
        }
        let unavailable_reason = match act.decl.effective_enable_when().map(str::trim) {
            Some("has_items" | "has_photos") => need_items,
            Some("has_selection") => need_selected,
            Some("writable_dir") => need_dir.or(readonly_card),
            Some("has_dir") => need_dir,
            Some("has_image_taggers") => {
                (!ctx.bundled_enabled.has_image_taggers).then_some("未启用图片标签器插件")
            }
            _ => None,
        };
        entries.push(CommandEntry {
            id: Cow::Owned(format!("plugin.{}.{}", act.plugin_id, act.decl.id)),
            cmd: CommandId::PluginAction {
                plugin_id: act.plugin_id.clone(),
                action_id: act.decl.id.clone(),
                command: act.decl.command.clone(),
            },
            title: Cow::Owned(act.decl.label.clone()),
            category: CommandCategory::Plugin,
            shortcut: act.decl.shortcut.clone().map(Cow::Owned),
            keywords: Cow::Owned(format!(
                "{} {} {}",
                act.plugin_id, act.decl.id, act.decl.label
            )),
            unavailable_reason: unavailable_reason.map(Cow::Borrowed),
        });
    }

    entries
}

const MAX_RECENT_PINNED: usize = 5;

/// 按查询词过滤并排序命令列表：
/// 1. 支持中文子串、英文大小写不敏感子串、以及拼音首字母子串/子序列匹配；
/// 2. 可用命令优先，不可用命令排在尾部（保留门控提示原因）；
/// 3. 最近执行过的 Top-5 匹配命令置顶（仅限可用命令，保持不可用命令沉底）。
pub fn filter_and_rank_commands(
    catalog: &[CommandEntry],
    query: &str,
    recent_ids: &[String],
) -> Vec<CommandEntry> {
    let q_trimmed = query.trim().to_lowercase();
    let tokens: Vec<&str> = q_trimmed.split_whitespace().collect();

    let mut pinned_recent: Vec<&str> = Vec::with_capacity(MAX_RECENT_PINNED);
    for rid in recent_ids {
        if pinned_recent.len() >= MAX_RECENT_PINNED {
            break;
        }
        if !pinned_recent.contains(&rid.as_str())
            && catalog
                .iter()
                .any(|e| e.id.as_ref() == rid && e.unavailable_reason.is_none())
        {
            pinned_recent.push(rid.as_str());
        }
    }

    let mut ranked: Vec<(u8, usize, u8, usize, CommandEntry)> = Vec::with_capacity(catalog.len());

    for (orig_idx, entry) in catalog.iter().enumerate() {
        let match_score = if tokens.is_empty() {
            Some(0)
        } else {
            score_entry(entry, &tokens)
        };

        let Some(score) = match_score else {
            continue;
        };

        let unavailable_rank: u8 = if entry.unavailable_reason.is_some() {
            1
        } else {
            0
        };
        let recent_rank = if unavailable_rank == 0 {
            pinned_recent
                .iter()
                .position(|&id| id == entry.id.as_ref())
                .unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };

        ranked.push((
            unavailable_rank,
            recent_rank,
            score,
            orig_idx,
            entry.clone(),
        ));
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    ranked
        .into_iter()
        .map(|(_, _, _, _, entry)| entry)
        .collect()
}

fn score_entry(entry: &CommandEntry, tokens: &[&str]) -> Option<u8> {
    let title_lower = entry.title.to_lowercase();
    let keywords_lower = entry.keywords.to_lowercase();
    let category_lower = entry.category.label().to_lowercase();
    let id_lower = entry.id.to_lowercase();
    let title_initials = pinyin_initials(&entry.title);

    let mut worst_score: u8 = 0;

    for &tok in tokens {
        let tok_score = if title_lower.starts_with(tok) {
            Some(0)
        } else if title_lower.contains(tok) {
            Some(1)
        } else if title_initials.starts_with(tok) || title_initials.contains(tok) {
            Some(2)
        } else if keywords_lower
            .split_whitespace()
            .any(|kw| kw == tok || kw.starts_with(tok))
        {
            Some(2)
        } else if keywords_lower.contains(tok) || category_lower.contains(tok) {
            Some(3)
        } else if id_lower.contains(tok) {
            Some(4)
        } else if tok.is_ascii() && tok.len() >= 2 && is_subsequence(tok, &title_initials) {
            Some(5)
        } else {
            None
        }?;

        worst_score = worst_score.max(tok_score);
    }

    Some(worst_score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_ctx() -> CommandAvailabilityCtx {
        CommandAvailabilityCtx {
            has_items: true,
            selected_count: 2,
            is_removable: false,
            has_dir: true,
            bundled_enabled: BundledCommandFlags::default(),
        }
    }

    #[test]
    fn test_catalog_contains_all_required_commands_and_no_middle_dot() {
        let catalog = build_command_catalog(&full_ctx());
        assert!(catalog.len() >= 25);
        for entry in &catalog {
            assert!(
                !entry.title.contains('\u{00B7}'),
                "middle dot in title: {}",
                entry.title
            );
            assert!(
                !entry.category.label().contains('\u{00B7}'),
                "middle dot in category: {}",
                entry.category.label()
            );
            if let Some(reason) = entry.unavailable_reason.as_deref() {
                assert!(
                    !reason.contains('\u{00B7}'),
                    "middle dot in reason: {reason}"
                );
            }
        }
        // 抽样确认四大类关键命令都在目录中
        for required_cmd in [
            CommandId::Grid,
            CommandId::BottomTaskConsole,
            CommandId::ToggleBottom,
            CommandId::Lifer,
            CommandId::OpenPlugins,
            CommandId::TaskCenter,
        ] {
            assert!(
                catalog.iter().any(|e| e.cmd == required_cmd),
                "missing command {required_cmd:?}"
            );
        }
    }

    #[test]
    fn test_chinese_english_and_pinyin_initial_matching() {
        let catalog = build_command_catalog(&full_ctx());

        // 拼音首字母（keywords + title initials）
        let py_tk = filter_and_rank_commands(&catalog, "tk", &[]);
        assert!(
            py_tk.iter().any(|e| e.cmd == CommandId::Grid),
            "expected 'tk' to match Grid"
        );

        // 中文标题首字母子序列（"打开插件" -> "dkcj"）
        let py_subseq = filter_and_rank_commands(&catalog, "dkcj", &[]);
        assert!(
            py_subseq.iter().any(|e| e.cmd == CommandId::OpenPlugins),
            "expected 'dkcj' to match OpenPlugins"
        );
    }

    #[test]
    fn test_recent_top5_pinned_first_and_unavailable_at_tail() {
        let ctx = CommandAvailabilityCtx {
            has_items: true,
            selected_count: 0,
            is_removable: true,
            has_dir: true,
            bundled_enabled: BundledCommandFlags::default(),
        };
        let catalog = build_command_catalog(&ctx);

        // 把不可用的 "triage.set_pick" 和两个可用的命令放进 recent_ids
        // 即使第 6 条也在 recent_ids 中，仅 Top-5 置顶，且不可用命令必须沉底
        let recent = vec![
            "triage.set_pick".to_string(),
            "system.open_plugins".to_string(),
            "view.grid".to_string(),
            "panel.bottom.tasks".to_string(),
            "system.open_settings".to_string(),
            "smart.pick".to_string(),
            "smart.lifer".to_string(), // 第 7 位不应被置顶
        ];

        let ranked = filter_and_rank_commands(&catalog, "", &recent);
        assert_eq!(ranked[0].id, "system.open_plugins");
        assert_eq!(ranked[1].id, "view.grid");
        assert_eq!(ranked[2].id, "panel.bottom.tasks");
        assert_eq!(ranked[3].id, "system.open_settings");
        assert_eq!(ranked[4].id, "smart.pick");

        // 所有可用命令都在不可用命令之前
        let first_unavail = ranked
            .iter()
            .position(|e| e.unavailable_reason.is_some())
            .expect("expected unavailable commands in removable/unselected ctx");
        assert!(
            ranked[first_unavail..]
                .iter()
                .all(|e| e.unavailable_reason.is_some()),
            "unavailable commands must stay grouped at tail"
        );

        // 不可用命令即便名字匹配也排在可用匹配之后且保留 reason
        let pick_matches = filter_and_rank_commands(&catalog, "入选", &recent);
        assert_eq!(pick_matches[0].id, "smart.pick");
        let set_pick = pick_matches
            .iter()
            .find(|e| e.id == "triage.set_pick")
            .expect("triage.set_pick should remain visible for transparent gating");
        assert_eq!(set_pick.unavailable_reason.as_deref(), Some("需选中照片"));
        assert!(
            pick_matches.iter().position(|e| e.id == "triage.set_pick")
                > pick_matches.iter().position(|e| e.id == "smart.pick")
        );
    }

    #[test]
    fn test_empty_dir_gating_reasons() {
        let ctx = CommandAvailabilityCtx {
            has_items: false,
            selected_count: 0,
            is_removable: false,
            has_dir: false,
            bundled_enabled: BundledCommandFlags::default(),
        };
        let catalog = build_command_catalog(&ctx);
        let export = catalog
            .iter()
            .find(|e| e.cmd == CommandId::ExportPhotos)
            .unwrap();
        assert_eq!(export.unavailable_reason.as_deref(), Some("当前目录无照片"));

        let rescan = catalog.iter().find(|e| e.cmd == CommandId::Rescan).unwrap();
        assert_eq!(rescan.unavailable_reason.as_deref(), Some("未打开目录"));

        let plugins = catalog
            .iter()
            .find(|e| e.cmd == CommandId::OpenPlugins)
            .unwrap();
        assert_eq!(plugins.unavailable_reason, None);
    }

    #[test]
    fn test_bundled_gating_and_dynamic_plugin_actions() {
        let ctx = CommandAvailabilityCtx {
            has_items: true,
            selected_count: 0,
            is_removable: false,
            has_dir: true,
            bundled_enabled: BundledCommandFlags {
                bird_pose_tagger: false,
                has_image_taggers: false,
                ..BundledCommandFlags::default()
            },
        };
        let actions = vec![BoundAction {
            plugin_id: "org.pitta.sample".into(),
            decl: photo_plugin::ActionDecl {
                id: "sample.run".into(),
                label: "示例插件动作".into(),
                add_to_group: ActionGroupId::CommandPalette,
                add_to_menu: None,
                separator_before: false,
                separator_after: false,
                when: Some("has_selection".into()),
                shortcut: None,
                priority: Some(10),
                command: Some("run_sample".into()),
                icon: None,
                variant: None,
                kind: None,
                popover_slot: None,
                anchor: None,
                visible_when: None,
                enable_when: None,
                dynamic_presentation: false,
            },
        }];

        let catalog = build_command_catalog_with_plugins(&ctx, &actions);
        for hidden in [CommandId::BirdsInFlight, CommandId::RunImageTaggers] {
            assert!(
                !catalog.iter().any(|e| e.cmd == hidden),
                "{hidden:?} should be hidden when bundled plugin is disabled"
            );
        }
        assert!(catalog.iter().any(|e| e.cmd == CommandId::ExportPhotos));

        let plugin_entry = catalog
            .iter()
            .find(|e| e.id.as_ref() == "plugin.org.pitta.sample.sample.run")
            .expect("dynamic CommandPalette plugin action should be appended");
        assert_eq!(
            plugin_entry.unavailable_reason.as_deref(),
            Some("需选中照片")
        );

        let tagger_actions = vec![
            BoundAction {
                plugin_id: "org.pitta.sample".into(),
                decl: photo_plugin::ActionDecl {
                    id: "sample.tag".into(),
                    label: "运行标签".into(),
                    add_to_group: ActionGroupId::CommandPalette,
                    add_to_menu: None,
                    separator_before: false,
                    separator_after: false,
                    when: Some("has_image_taggers".into()),
                    shortcut: None,
                    priority: None,
                    command: None,
                    icon: None,
                    variant: None,
                    kind: None,
                    popover_slot: None,
                    anchor: None,
                    visible_when: None,
                    enable_when: None,
                    dynamic_presentation: false,
                },
            },
            BoundAction {
                plugin_id: "org.pitta.sample".into(),
                decl: photo_plugin::ActionDecl {
                    id: "sample.write".into(),
                    label: "写入目录".into(),
                    add_to_group: ActionGroupId::CommandPalette,
                    add_to_menu: None,
                    separator_before: false,
                    separator_after: false,
                    when: Some("writable_dir".into()),
                    shortcut: None,
                    priority: None,
                    command: None,
                    icon: None,
                    variant: None,
                    kind: None,
                    popover_slot: None,
                    anchor: None,
                    visible_when: None,
                    enable_when: None,
                    dynamic_presentation: false,
                },
            },
        ];
        let cat2 = build_command_catalog_with_plugins(&ctx, &tagger_actions);
        let tag_entry = cat2
            .iter()
            .find(|e| e.id.as_ref() == "plugin.org.pitta.sample.sample.tag")
            .unwrap();
        assert_eq!(
            tag_entry.unavailable_reason.as_deref(),
            Some("未启用图片标签器插件")
        );

        let no_dir_ctx = CommandAvailabilityCtx {
            has_dir: false,
            ..full_ctx()
        };
        let cat3 = build_command_catalog_with_plugins(&no_dir_ctx, &tagger_actions);
        let write_entry = cat3
            .iter()
            .find(|e| e.id.as_ref() == "plugin.org.pitta.sample.sample.write")
            .unwrap();
        assert_eq!(
            write_entry.unavailable_reason.as_deref(),
            Some("未打开目录")
        );
    }

    #[test]
    fn test_recognition_and_atlas_commands_hidden_when_disabled() {
        let ctx = CommandAvailabilityCtx {
            has_items: true,
            selected_count: 1,
            is_removable: false,
            has_dir: true,
            bundled_enabled: BundledCommandFlags {
                has_any_recognition: false,
                has_atlas: false,
                ..BundledCommandFlags::default()
            },
        };
        let catalog = build_command_catalog(&ctx);
        for hidden in [CommandId::Lifer, CommandId::Protected] {
            assert!(
                !catalog.iter().any(|e| e.cmd == hidden),
                "{hidden:?} should be hidden when atlas capability is disabled"
            );
        }
        assert!(catalog.iter().any(|e| e.cmd == CommandId::OpenPlugins));
    }

    #[test]
    fn test_plugin_command_prefers_enable_when_over_legacy_when() {
        let ctx = CommandAvailabilityCtx {
            has_items: true,
            selected_count: 0,
            is_removable: false,
            has_dir: true,
            bundled_enabled: BundledCommandFlags::default(),
        };
        let plugin_actions = vec![BoundAction {
            plugin_id: "org.pitta.sample".into(),
            decl: photo_plugin::ActionDecl {
                id: "sample.enable_when".into(),
                label: "扩展门控".into(),
                add_to_group: ActionGroupId::CommandPalette,
                add_to_menu: None,
                separator_before: false,
                separator_after: false,
                when: Some("has_items".into()),
                shortcut: None,
                priority: None,
                command: None,
                icon: None,
                variant: None,
                kind: None,
                popover_slot: None,
                anchor: None,
                visible_when: Some("has_items".into()),
                enable_when: Some("has_selection".into()),
                dynamic_presentation: false,
            },
        }];
        let catalog = build_command_catalog_with_plugins(&ctx, &plugin_actions);
        let entry = catalog
            .iter()
            .find(|e| e.id.as_ref() == "plugin.org.pitta.sample.sample.enable_when")
            .unwrap();
        assert_eq!(entry.unavailable_reason.as_deref(), Some("需选中照片"));
    }
}
