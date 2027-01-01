//! Zero-dependency bounded LRU cache for tenant-scoped prefix affinity & token calibration.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// Lightweight observability statistics for [`BoundedLruCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LruCacheStats {
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Bounded LRU cache backed by a `HashMap` + recency `VecDeque`.
/// Avoids `HashMap::clear()` latency cliffs and guarantees hot keys stay resident.
#[derive(Debug, Clone)]
pub struct BoundedLruCache<K, V> {
    capacity: usize,
    map: HashMap<K, V>,
    order: VecDeque<K>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<K: Eq + Hash + Clone, V> BoundedLruCache<K, V> {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            map: HashMap::with_capacity(cap.min(256)),
            order: VecDeque::with_capacity(cap.min(256)),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    fn touch(&mut self, key: &K) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        if self.map.contains_key(key) {
            self.hits = self.hits.saturating_add(1);
            self.touch(key);
            self.map.get(key)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        if self.map.contains_key(key) {
            self.hits = self.hits.saturating_add(1);
            self.touch(key);
            self.map.get_mut(key)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    pub fn insert(&mut self, key: K, value: V) {
        if self.map.contains_key(&key) {
            self.map.insert(key.clone(), value);
            self.touch(&key);
            return;
        }
        while self.map.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                if self.map.remove(&oldest).is_some() {
                    self.evictions = self.evictions.saturating_add(1);
                }
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    #[must_use]
    pub fn stats(&self) -> LruCacheStats {
        LruCacheStats {
            entries: self.map.len(),
            capacity: self.capacity,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_lru_keeps_hot_key_evicts_oldest_and_isolates_tenants() {
        let cap = 32usize;
        let mut cache: BoundedLruCache<(String, String), String> = BoundedLruCache::new(cap);
        let hot_a = ("tenant-a".to_string(), "prefix-shared".to_string());
        let tenant_b = ("tenant-b".to_string(), "prefix-shared".to_string());

        cache.insert(hot_a.clone(), "provider-a".to_string());

        for i in 0..(cap + 100) {
            let cold = ("tenant-a".to_string(), format!("cold-{i}"));
            cache.insert(cold, format!("prov-{i}"));
            if i % 5 == 0 {
                assert_eq!(cache.get(&hot_a).map(String::as_str), Some("provider-a"));
            }
        }

        let stats = cache.stats();
        assert_eq!(stats.entries, cap);
        assert!(stats.evictions >= 100);
        // Hot key survived all evictions
        assert_eq!(cache.get(&hot_a).map(String::as_str), Some("provider-a"));
        // Oldest cold key evicted
        assert!(cache
            .get(&("tenant-a".to_string(), "cold-0".to_string()))
            .is_none());
        // Strict tenant isolation: Tenant B never resolves Tenant A's prefix hash
        assert!(cache.get(&tenant_b).is_none());
    }
}
