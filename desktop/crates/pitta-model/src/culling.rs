//! 筛片导航的纯逻辑：标记前确定下一组、删除后定位下一张存活图、按文件身份恢复筛选后的位置。
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::stacks::StackGroup;
use photo_domain::CaptureMeta;

/// 仅单选时返回原顺序中的下一组激活成员；组内格式不算下一张，末尾不循环。
pub fn next_group_after_mark(
    groups: &[StackGroup],
    active: Option<usize>,
    selected_count: usize,
) -> Option<usize> {
    if selected_count != 1 {
        return None;
    }
    let active = active?;
    let position = groups
        .iter()
        .position(|group| group.members.contains(&active))?;
    groups.get(position + 1).map(|group| group.active)
}

/// 删除后定位下一张存活照片的完整路径：
/// - 若当前焦点图未被删除，保持原焦点；
/// - 否则优先取同组存活成员，再向后找下一组存活成员；
/// - 若删的是末尾照片，则向前找最近一张存活照片；全部删空返回 `None`。
pub fn next_surviving_path_after_delete(
    groups: &[StackGroup],
    items: &[CaptureMeta],
    active: Option<usize>,
    deleted_paths: &HashSet<PathBuf>,
) -> Option<String> {
    let active = active?;
    let is_surviving = |idx: usize| -> Option<String> {
        let meta = items.get(idx)?;
        if deleted_paths.contains(Path::new(&meta.primary_path)) {
            None
        } else {
            Some(meta.primary_path.clone())
        }
    };

    if let Some(kept) = is_surviving(active) {
        return Some(kept);
    }

    let pos = groups
        .iter()
        .position(|group| group.members.contains(&active))?;

    let group_surviving = |group: &StackGroup| -> Option<String> {
        is_surviving(group.active).or_else(|| group.members.iter().copied().find_map(&is_surviving))
    };

    // 1) 同组内仍有存活成员（例如删了堆叠中的 JPG，保留同组 RAW）
    if let Some(same_group) = group_surviving(&groups[pos]) {
        return Some(same_group);
    }
    // 2) 向后找下一组存活照片
    if let Some(next) = groups[pos + 1..].iter().find_map(&group_surviving) {
        return Some(next);
    }
    // 3) 删除的是末尾照片，向前找最近一张存活照片
    groups[..pos].iter().rev().find_map(&group_surviving)
}

/// 优先按保存的完整路径恢复；文件失踪或被筛掉时选第一个有效可见项，不使用旧下标。
pub fn restore_visible_index(
    order: &[usize],
    items: &[CaptureMeta],
    saved_path: Option<&str>,
) -> Option<usize> {
    if let Some(saved) = saved_path {
        if let Some(index) = order.iter().copied().find(|&index| {
            items
                .get(index)
                .is_some_and(|meta| meta.primary_path == saved)
        }) {
            return Some(index);
        }
    }
    order
        .iter()
        .copied()
        .find(|&index| items.get(index).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_domain::{Capture, ImageFormat, SourceFile};
    fn group(members: &[usize], active: usize) -> StackGroup {
        StackGroup {
            key: format!("group-{active}"),
            members: members.to_vec(),
            active,
        }
    }
    fn meta(path: &str, index: usize) -> CaptureMeta {
        CaptureMeta::from_capture(
            &Capture {
                base_name: format!("photo-{index}"),
                primary_index: 0,
                source_files: vec![SourceFile {
                    path: path.into(),
                    format: ImageFormat::Jpeg,
                    file_size: Some(10),
                }],
            },
            index,
        )
    }
    #[test]
    fn test_next_group_skips_same_scene_formats() {
        let groups = vec![group(&[0, 1], 0), group(&[2, 3], 2), group(&[4], 4)];
        assert_eq!(next_group_after_mark(&groups, Some(1), 1), Some(2));
        assert_eq!(next_group_after_mark(&groups, Some(3), 1), Some(4));
    }
    #[test]
    fn test_next_group_never_advances_multiselection_or_loops() {
        let groups = vec![group(&[0], 0), group(&[1], 1)];
        assert_eq!(next_group_after_mark(&groups, Some(0), 2), None);
        assert_eq!(next_group_after_mark(&groups, Some(1), 1), None);
        assert_eq!(next_group_after_mark(&groups, None, 1), None);
        assert_eq!(next_group_after_mark(&groups, Some(99), 1), None);
    }
    #[test]
    fn test_restore_follows_path_after_reordering() {
        let items = vec![
            meta("/photos/a.jpg", 0),
            meta("/photos/b.jpg", 1),
            meta("/photos/c.jpg", 2),
        ];
        assert_eq!(
            restore_visible_index(&[2, 0, 1], &items, Some("/photos/b.jpg")),
            Some(1)
        );
    }

    #[test]
    fn test_next_surviving_path_after_delete_advances_or_falls_back_prev() {
        let items = vec![
            meta("/photos/a.jpg", 0),
            meta("/photos/b.jpg", 1),
            meta("/photos/c.jpg", 2),
        ];
        let groups = vec![group(&[0], 0), group(&[1], 1), group(&[2], 2)];

        // 删除中间张 -> 前进到下一张
        let del_b: HashSet<PathBuf> = [PathBuf::from("/photos/b.jpg")].into_iter().collect();
        assert_eq!(
            next_surviving_path_after_delete(&groups, &items, Some(1), &del_b).as_deref(),
            Some("/photos/c.jpg")
        );

        // 删除末尾张 -> 回退到前一张
        let del_c: HashSet<PathBuf> = [PathBuf::from("/photos/c.jpg")].into_iter().collect();
        assert_eq!(
            next_surviving_path_after_delete(&groups, &items, Some(2), &del_c).as_deref(),
            Some("/photos/b.jpg")
        );

        // 删除非焦点张 -> 留在当前焦点
        assert_eq!(
            next_surviving_path_after_delete(&groups, &items, Some(0), &del_c).as_deref(),
            Some("/photos/a.jpg")
        );

        // 连续删除多张（含焦点及后续）-> 找不到后续则回退前一张
        let del_bc: HashSet<PathBuf> = [
            PathBuf::from("/photos/b.jpg"),
            PathBuf::from("/photos/c.jpg"),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            next_surviving_path_after_delete(&groups, &items, Some(1), &del_bc).as_deref(),
            Some("/photos/a.jpg")
        );

        // 全部删除 -> None
        let del_all: HashSet<PathBuf> = [
            PathBuf::from("/photos/a.jpg"),
            PathBuf::from("/photos/b.jpg"),
            PathBuf::from("/photos/c.jpg"),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            next_surviving_path_after_delete(&groups, &items, Some(1), &del_all),
            None
        );
    }
    #[test]
    fn test_restore_missing_or_filtered_path_uses_first_visible_item() {
        let items = vec![meta("/photos/a.jpg", 0), meta("/photos/b.jpg", 1)];
        assert_eq!(
            restore_visible_index(&[1], &items, Some("/photos/a.jpg")),
            Some(1)
        );
        assert_eq!(
            restore_visible_index(&[1, 0], &items, Some("/photos/missing.jpg")),
            Some(1)
        );
        assert_eq!(restore_visible_index(&[88, 0], &items, None), Some(0));
        assert_eq!(
            restore_visible_index(&[], &items, Some("/photos/a.jpg")),
            None
        );
    }
}
