//! 照片右键菜单的菜单项与键盘导航纯逻辑（§13.4）。
//!
//! GPUI 版此前**没有任何右键菜单**；而 gpui-component 的 PopupMenu 只处理点击、
//! 全模块没有一处键盘处理（grep 无 on_key_down / ArrowUp），直接用它只会把
//! 「右键菜单无键盘导航」这条缺口原样搬过来。所以菜单由应用自己画
//! （app.rs 的 render 与 views/context_menu.rs），这里只放可单测的纯逻辑：
//! 菜单项表、初始选中、上下移动（跳过置灰项、到边界不环绕）。

use photo_domain::MediaKind;

/// 菜单项要执行的动作（点击与回车走同一条分发：engine_ops::apply_context_menu_action）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuAction {
    OpenPreview,
    /// 使用系统默认播放器播放视频或鸟声录音（Linux `xdg-open` / macOS `open` / Windows `cmd /C start`）
    PlayExternal,
    CopyImage,
    CopyPath,
    OpenFolder,
    /// 在外部编辑器中打开命中/选中的照片（支持自定义编辑器或系统默认应用）
    SetPick,
    SetReject,
    ClearFlag,
    RateFive,
    MoveToTrash,
    /// 快速确认预览画布上右键命中的单个识别主体（`SubjectSummary.index`；`Ctrl+Z` 可撤销）
    ConfirmSubject(u32),
    /// 快速修正预览画布上右键命中的单个识别主体物种（`SubjectSummary.index`）
    CorrectSubject(u32),
    /// 删除预览画布上右键命中的单个识别主体框（`SubjectSummary.index`；`Ctrl+Z` 可撤销）
    DeleteSubject(u32),
    /// 插件向 `PhotoContextMenu` 动作组注册的动作（下标指向菜单的 `plugin_actions`）
    PluginAction(usize),
}

/// 插件在照片右键菜单中贡献的动作元数据（供视图派发与上下文构造）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginContextAction {
    pub plugin_id: String,
    pub action_id: String,
    pub command: Option<String>,
    pub label: String,
    pub icon: Option<String>,
}

/// 一个菜单项
#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem {
    pub label: String,
    pub action: ContextMenuAction,
    pub disabled: bool,
}

fn item(label: impl Into<String>, action: ContextMenuAction, disabled: bool) -> MenuItem {
    MenuItem {
        label: label.into(),
        action,
        disabled,
    }
}

/// 右键菜单能力门控：未安装识别/视觉编码插件时不暴露对应 AI 菜单项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextMenuCapabilities {
    pub has_recognition: bool,
    pub has_visual_embedder: bool,
}

impl ContextMenuCapabilities {
    pub const ALL: Self = Self {
        has_recognition: true,
        has_visual_embedder: true,
    };

    pub const NONE: Self = Self {
        has_recognition: false,
        has_visual_embedder: false,
    };
}

/// 照片右键菜单基础动作项（识别 / 物种修正 / 找相似由识别工作台插件通过 `PhotoContextMenu` 注入）。
pub fn photo_menu_items(in_preview: bool, affected: usize) -> Vec<MenuItem> {
    photo_menu_items_with_caps(in_preview, affected, ContextMenuCapabilities::ALL)
}

/// 按插件能力门控生成照片右键菜单基础项。
pub fn photo_menu_items_with_caps(
    in_preview: bool,
    affected: usize,
    _caps: ContextMenuCapabilities,
) -> Vec<MenuItem> {
    let affected = affected.max(1);
    let batch = affected > 1;
    let scope = |base: &str| {
        if batch {
            format!("{base}（{affected} 张）")
        } else {
            base.to_string()
        }
    };
    vec![
        item("在预览中打开", ContextMenuAction::OpenPreview, in_preview),
        item("复制图片到剪贴板", ContextMenuAction::CopyImage, false),
        item(
            if batch {
                format!("复制 {affected} 个文件路径")
            } else {
                "复制文件路径".to_string()
            },
            ContextMenuAction::CopyPath,
            false,
        ),
        item("打开所在文件夹", ContextMenuAction::OpenFolder, false),
        item(scope("标识为 Pick"), ContextMenuAction::SetPick, false),
        item(scope("标为 Reject"), ContextMenuAction::SetReject, false),
        item(scope("清除旗标"), ContextMenuAction::ClearFlag, false),
        item(scope("评 5 星"), ContextMenuAction::RateFive, false),
        item(scope("移至回收站…"), ContextMenuAction::MoveToTrash, false),
    ]
}

/// 按媒体类型生成右键菜单项（默认全能力，兼容纯逻辑单测）。
pub fn media_menu_items(in_preview: bool, affected: usize, kind: MediaKind) -> Vec<MenuItem> {
    media_menu_items_with_caps(in_preview, affected, kind, ContextMenuCapabilities::ALL)
}

/// 按媒体类型与插件能力门控生成右键菜单项。
pub fn media_menu_items_with_caps(
    in_preview: bool,
    affected: usize,
    kind: MediaKind,
    caps: ContextMenuCapabilities,
) -> Vec<MenuItem> {
    if kind.is_image() {
        return photo_menu_items_with_caps(in_preview, affected, caps);
    }
    let affected = affected.max(1);
    let batch = affected > 1;
    let scope = |base: &str| {
        if batch {
            format!("{base}（{affected} 项）")
        } else {
            base.to_string()
        }
    };
    vec![
        item("在预览中打开", ContextMenuAction::OpenPreview, in_preview),
        item("外部播放", ContextMenuAction::PlayExternal, false),
        item(
            if batch {
                format!("复制 {affected} 个文件路径")
            } else {
                "复制文件路径".to_string()
            },
            ContextMenuAction::CopyPath,
            false,
        ),
        item("打开所在文件夹", ContextMenuAction::OpenFolder, false),
        item(scope("标识为 Pick"), ContextMenuAction::SetPick, false),
        item(scope("标为 Reject"), ContextMenuAction::SetReject, false),
        item(scope("清除旗标"), ContextMenuAction::ClearFlag, false),
        item(scope("评 5 星"), ContextMenuAction::RateFive, false),
        item(scope("移至回收站…"), ContextMenuAction::MoveToTrash, false),
    ]
}

/// 打开菜单时的初始选中项：第一个可用项；全置灰时回 0。
pub fn initial_selection(items: &[MenuItem]) -> usize {
    items.iter().position(|i| !i.disabled).unwrap_or(0)
}

/// 上下移动选中项：跳过置灰项，到边界**停住**（不环绕——环绕会让「按到底」突然跳回
/// 第一项，回车就成了误触；菜单里宁可停在最后一项）。
pub fn move_selection(items: &[MenuItem], current: usize, delta: i32) -> usize {
    if items.is_empty() {
        return 0;
    }
    let mut sel = current.min(items.len() - 1);
    let step = if delta >= 0 { 1i32 } else { -1i32 };
    let mut remaining = delta.unsigned_abs();
    while remaining > 0 {
        let mut next = sel as i32 + step;
        while next >= 0 && (next as usize) < items.len() && items[next as usize].disabled {
            next += step;
        }
        if next < 0 || next as usize >= items.len() {
            break;
        }
        sel = next as usize;
        remaining -= 1;
    }
    sel
}

/// 菜单单项高度（视图与「内容高」换算共用同一常量）
pub const ITEM_H: f32 = 28.0;

/// 菜单内容高 = 项数 × 单项高 + 上下内边距。
///
/// 内边距给了 16px（实际 py_1 只有 7.5px 左右）：留几像素余量，
/// 免得小数取整后内容比卡片高 1-2px——那种"看起来全在，却能滚一点"的缝隙很像 bug。
pub fn content_height(item_count: usize) -> f32 {
    item_count as f32 * ITEM_H + 16.0
}

/// 菜单实际高度 = 内容高，但不超过「窗口高 - 边距」——**放得下就不滚动**。
///
/// 用户报过「右键菜单太矮」：原来是固定 240px 上限，10 项（288px）被砍掉两项还得滚。
/// 现在按内容给高，只有真的放不下（项很多 / 窗口很矮）才限高滚动。
pub fn menu_height(item_count: usize, viewport_height: f32) -> f32 {
    let cap = (viewport_height - 8.0).max(120.0);
    content_height(item_count).min(cap)
}

/// 该菜单是否需要滚动（内容高超过实际高度）
pub fn needs_scroll(item_count: usize, viewport_height: f32) -> bool {
    content_height(item_count) > menu_height(item_count, viewport_height) + 0.5
}

#[cfg(test)]
mod tests {
    use super::{ITEM_H, content_height, menu_height, needs_scroll};

    /// 高度口径：10 项一次看全；项多或窗口矮才限高滚动
    #[test]
    fn test_menu_height_fits_content_until_viewport_limits() {
        assert_eq!(content_height(0), 16.0);
        assert_eq!(content_height(10), 10.0 * ITEM_H + 16.0);
        // 10 项（296px）在 760px 窗口里放得下 → 不滚动，高度就是内容高
        assert_eq!(menu_height(10, 760.0), 296.0);
        assert!(!needs_scroll(10, 760.0));
        // 30 项（856px）超过 760-8 → 限高并需要滚动
        assert_eq!(menu_height(30, 760.0), 752.0);
        assert!(needs_scroll(30, 760.0));
        // 窗口极矮也要留一个可用的最小值（120px），不能算成 0
        assert_eq!(menu_height(10, 60.0), 120.0);
        assert!(needs_scroll(10, 60.0));
    }

    use super::*;

    fn items_with_disabled() -> Vec<MenuItem> {
        vec![
            item("a", ContextMenuAction::OpenPreview, false),
            item("b", ContextMenuAction::CopyImage, true),
            item("c", ContextMenuAction::CopyPath, true),
            item("d", ContextMenuAction::OpenFolder, false),
        ]
    }

    #[test]
    fn test_photo_menu_items_has_scrollable_size_and_preview_gate() {
        let items = photo_menu_items(false, 1);
        assert_eq!(items.len(), 9);
        assert!(items.iter().all(|i| !i.disabled), "不在预览里时每项都可用");

        // 已经在预览里 → 「在预览中打开」置灰，但仍然占位（菜单项位置稳定）
        let in_preview = photo_menu_items(true, 1);
        assert!(in_preview[0].disabled);
        assert!(!in_preview[1].disabled);
    }

    #[test]
    fn test_photo_menu_items_labels_scale_with_selection_scope() {
        let single = photo_menu_items(false, 1);
        assert_eq!(single[2].label, "复制文件路径");
        assert_eq!(single[4].label, "标识为 Pick");
        assert_eq!(single[8].label, "移至回收站…");

        let batch = photo_menu_items(false, 3);
        assert_eq!(batch.len(), 9);
        assert_eq!(batch[2].label, "复制 3 个文件路径");
        assert_eq!(batch[4].label, "标识为 Pick（3 张）");
        assert_eq!(batch[5].label, "标为 Reject（3 张）");
        assert_eq!(batch[6].label, "清除旗标（3 张）");
        assert_eq!(batch[7].label, "评 5 星（3 张）");
        assert_eq!(batch[8].label, "移至回收站…（3 张）");

        // 只作用于命中那一张的动作：文案恒定（剪贴板一次只装得下一张图）
        assert_eq!(batch[0].label, "在预览中打开");
        assert_eq!(batch[1].label, "复制图片到剪贴板");
        assert_eq!(batch[3].label, "打开所在文件夹");

        let zero = photo_menu_items(false, 0);
        assert_eq!(zero[4].label, "标识为 Pick");
        assert!(!zero[5].label.contains('0'));
    }

    #[test]
    fn test_initial_selection_skips_disabled() {
        assert_eq!(initial_selection(&items_with_disabled()), 0);
        let mut items = items_with_disabled();
        items[0].disabled = true;
        assert_eq!(initial_selection(&items), 3, "前两项置灰 → 落到 d");
        assert_eq!(initial_selection(&[]), 0);
    }

    #[test]
    fn test_move_selection_skips_disabled_and_stops_at_edges() {
        let items = items_with_disabled();
        // 0 → 跳过 b/c → d
        assert_eq!(move_selection(&items, 0, 1), 3);
        // 到底了再按不环绕
        assert_eq!(move_selection(&items, 3, 1), 3);
        // 往回同样跳过置灰项
        assert_eq!(move_selection(&items, 3, -1), 0);
        // 到顶了再按不环绕
        assert_eq!(move_selection(&items, 0, -1), 0);
        // 连按两次 = 一次一步
        let all_enabled: Vec<MenuItem> = vec![
            item("a", ContextMenuAction::OpenPreview, false),
            item("b", ContextMenuAction::CopyImage, false),
            item("c", ContextMenuAction::CopyPath, false),
        ];
        assert_eq!(move_selection(&all_enabled, 0, 2), 2);
        assert_eq!(move_selection(&[], 0, 1), 0);
    }

    #[test]
    fn test_media_menu_items_provides_external_play() {
        let video_items = media_menu_items(false, 1, MediaKind::Video);
        assert!(
            video_items
                .iter()
                .any(|i| i.action == ContextMenuAction::PlayExternal && i.label == "外部播放")
        );
        assert_eq!(video_items.len(), 9);

        let audio_in_preview = media_menu_items(true, 1, MediaKind::Audio);
        assert!(audio_in_preview[0].disabled);
        assert_eq!(audio_in_preview[1].action, ContextMenuAction::PlayExternal);
        assert!(!audio_in_preview[1].disabled);
    }
}
