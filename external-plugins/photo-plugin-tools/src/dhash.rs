//! dHash 感知哈希与汉明距离贪心聚类（从宿主 photo-engine::phash 迁入插件进程）。

use sha2::{Digest, Sha256};

/// 默认汉明距离阈值（与 `pitta.bundled.duplicates/plugin.toml` `default_value` 一致）
pub const DEFAULT_HASH_THRESHOLD: u32 = 8;
/// 汉明距离阈值下限（与 `plugin.toml` `min = 0.0` 一致）
pub const MIN_HASH_THRESHOLD: u32 = 0;
/// 汉明距离阈值上限（与 `plugin.toml` `max = 16.0` 一致）
pub const MAX_HASH_THRESHOLD: u32 = 16;
/// 可调阈值档位
pub const THRESHOLD_OPTIONS: [u32; 8] = [0, 2, 4, 6, 8, 10, 12, 16];

/// 差分哈希：图像字节 → 64bit（缩到 9x8 灰度网格，逐行比较相邻像素亮度，左 < 右 记 1 位）。
pub fn dhash_bytes(bytes: &[u8]) -> Result<u64, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let luma = img.to_luma8();
    let grid = image::imageops::resize(&luma, 9, 8, image::imageops::FilterType::Triangle);
    let mut hash: u64 = 0;
    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = grid.get_pixel(x, y)[0];
            let right = grid.get_pixel(x + 1, y)[0];
            if left < right {
                hash |= 1 << (y * 8 + x);
            }
        }
    }
    Ok(hash)
}

/// 汉明距离：两哈希差异 bit 数。
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// 稳定的重复分组标识：按组内所有成员相对路径（排序后）计算哈希，
/// 避免使用容易随扫描顺序变化的数组下标。
pub fn group_id(members: &[String]) -> String {
    let mut sorted: Vec<&str> = members.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let mut hasher = Sha256::new();
    for rel in sorted {
        hasher.update(rel.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for b in digest.iter().take(8) {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 贪心聚类：按输入顺序，每张与已有组锚点比较，汉明距离 ≤ threshold 并入该组。
pub fn group_duplicates(pairs: Vec<(String, u64)>, threshold: u32) -> Vec<Vec<String>> {
    let mut groups: Vec<(u64, Vec<String>)> = Vec::new();
    for (path, hash) in pairs {
        let mut joined = false;
        for (anchor, members) in groups.iter_mut() {
            if hamming(*anchor, hash) <= threshold {
                members.push(path.clone());
                joined = true;
                break;
            }
        }
        if !joined {
            groups.push((hash, vec![path]));
        }
    }
    groups
        .into_iter()
        .map(|(_, members)| members)
        .filter(|members| members.len() >= 2)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hamming_and_grouping() {
        assert_eq!(hamming(0, 0), 0);
        assert_eq!(hamming(0b1010, 0b1111), 2);
        let groups = group_duplicates(
            vec![("a".into(), 0), ("b".into(), 1), ("c".into(), 0xFFFF_FFFF)],
            4,
        );
        assert_eq!(groups, vec![vec!["a".to_string(), "b".to_string()]]);
    }
}
