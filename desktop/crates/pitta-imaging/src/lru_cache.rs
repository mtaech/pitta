//! 通用有界 LRU 缓存（改写自 photo-ui 的 LruImageCache，去掉 GPUI ImageCache trait）。
//!
//! 容量上限 + 访问续期 + 淘汰最久未用项。条目可选标记为错误项（如加载/解码失败），
//! 满载时优先淘汰错误项，其次按最久未用淘汰——与原 LruImageCache 的淘汰口径一致。
//! 框架适配层的图片纹理缓存可直接套用本结构，淘汰回调负责释放纹理。

use std::collections::HashMap;
use std::hash::Hash;

/// 淘汰决策所需的轻量元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EvictMeta {
    last_used: u64,
    is_error: bool,
}

/// 选择要淘汰的缓存键：优先淘汰错误项，其次按最久未用淘汰。
fn select_eviction_key<K: Copy>(items: impl IntoIterator<Item = (K, EvictMeta)>) -> Option<K> {
    items
        .into_iter()
        .min_by_key(|(_, meta)| (!meta.is_error, meta.last_used))
        .map(|(k, _)| k)
}

struct CacheEntry<V> {
    last_used: u64,
    is_error: bool,
    value: V,
}

/// 通用有界 LRU 缓存。
pub struct BoundedLru<K, V> {
    capacity: usize,
    tick: u64,
    entries: HashMap<K, CacheEntry<V>>,
}

impl<K: Eq + Hash + Clone, V> BoundedLru<K, V> {
    /// 创建容量至少为 1 的 LRU 缓存。
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            tick: 0,
            entries: HashMap::with_capacity(capacity.min(256)),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// 当前条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 缓存是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// 读取并刷新最近使用时间。
    pub fn get(&mut self, key: &K) -> Option<&V> {
        if !self.entries.contains_key(key) {
            return None;
        }
        let now = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = now;
        Some(&entry.value)
    }

    /// 读取但不刷新最近使用时间。
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|e| &e.value)
    }

    /// 插入条目；若满载则先淘汰一项并返回被淘汰的值。
    /// `is_error` 标记为错误项时，满载优先被淘汰。
    pub fn insert(&mut self, key: K, value: V, is_error: bool) -> Option<V> {
        let evicted = self.evict_if_full();
        let now = self.next_tick();
        self.entries.insert(
            key,
            CacheEntry {
                last_used: now,
                is_error,
                value,
            },
        );
        evicted
    }

    /// 取出并移除条目（不参与淘汰）。
    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.entries.remove(key).map(|e| e.value)
    }

    /// 清空全部条目，返回被清除的值。
    pub fn clear(&mut self) -> Vec<V> {
        let drained = std::mem::take(&mut self.entries);
        drained.into_values().map(|e| e.value).collect()
    }

    fn evict_if_full(&mut self) -> Option<V> {
        if self.entries.len() < self.capacity {
            return None;
        }
        let victim = select_eviction_key(self.entries.iter().map(|(k, entry)| {
            (
                k,
                EvictMeta {
                    last_used: entry.last_used,
                    is_error: entry.is_error,
                },
            )
        }))?;
        let victim = victim.clone();
        self.entries.remove(&victim).map(|e| e.value)
    }
}

impl<K: Eq + Hash + Clone, V> std::fmt::Debug for BoundedLru<K, V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedLru")
            .field("capacity", &self.capacity)
            .field("len", &self.entries.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lru_capacity_cap_and_recency_refresh() {
        let mut lru: BoundedLru<u64, ()> = BoundedLru::new(3);
        assert_eq!(lru.insert(1, (), false), None);
        assert_eq!(lru.insert(2, (), false), None);
        assert_eq!(lru.insert(3, (), false), None);
        assert_eq!(lru.len(), 3);

        // 命中 1：刷新 1 的最近使用时间，此时最久未用变为 2
        assert!(lru.get(&1).is_some());

        // 插入 4：应淘汰 2，保持容量上限 3
        assert_eq!(lru.insert(4, (), false), Some(()));
        assert_eq!(lru.len(), 3);
        assert!(lru.peek(&1).is_some());
        assert!(lru.peek(&2).is_none());
        assert!(lru.peek(&3).is_some());
        assert!(lru.peek(&4).is_some());
    }

    #[test]
    fn test_lru_evicts_errors_before_valid_entries() {
        let mut lru: BoundedLru<u64, ()> = BoundedLru::new(3);
        assert_eq!(lru.insert(1, (), false), None);
        assert_eq!(lru.insert(2, (), true), None);
        assert_eq!(lru.insert(3, (), false), None);
        // 满载插入 4：虽然 1 更旧，但 2 是失败项，应优先淘汰 2
        assert_eq!(lru.insert(4, (), false), Some(()));
        assert!(lru.peek(&1).is_some());
        assert!(lru.peek(&2).is_none());
        assert!(lru.peek(&3).is_some());
        assert!(lru.peek(&4).is_some());
    }

    #[test]
    fn test_lru_evicts_oldest_error_among_multiple_errors() {
        let mut lru: BoundedLru<u64, ()> = BoundedLru::new(3);
        assert_eq!(lru.insert(10, (), true), None);
        assert_eq!(lru.insert(20, (), false), None);
        assert_eq!(lru.insert(30, (), true), None);
        assert_eq!(lru.insert(40, (), false), Some(()));
        assert!(lru.peek(&10).is_none());
        assert!(lru.peek(&30).is_some());
        assert_eq!(lru.insert(50, (), false), Some(()));
        assert!(lru.peek(&20).is_some());
        assert!(lru.peek(&30).is_none());
    }

    #[test]
    fn test_lru_clear_returns_values_and_get_refreshes() {
        let mut lru: BoundedLru<u64, u64> = BoundedLru::new(2);
        lru.insert(1, 10, false);
        lru.insert(2, 20, false);
        assert_eq!(lru.get(&1), Some(&10));
        assert_eq!(lru.insert(3, 30, false), Some(20));
        let mut values = lru.clear();
        values.sort();
        assert_eq!(values, vec![10, 30]);
        assert!(lru.is_empty());
        assert_eq!(BoundedLru::<u64, ()>::new(0).capacity(), 1);
    }
}
