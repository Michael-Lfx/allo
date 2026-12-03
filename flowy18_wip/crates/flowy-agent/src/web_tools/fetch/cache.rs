//! Small bounded cache with a per-entry time to live.
//!
//! Used for `robots.txt` rules and for fetched pages. Every method that reads
//! the clock has an `_at` twin taking the instant, so tests are deterministic.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

struct Entry<V> {
    value: V,
    expires: Instant,
}

/// Bounded `HashMap` whose entries expire. When full, expired entries go
/// first, then the one that would expire soonest.
pub struct TtlCache<K, V> {
    capacity: usize,
    ttl: Duration,
    entries: Mutex<HashMap<K, Entry<V>>>,
}

impl<K: Eq + Hash + Clone, V: Clone> TtlCache<K, V> {
    #[must_use]
    pub fn new(capacity: usize, ttl: Duration) -> Self {
        Self {
            capacity,
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn get(&self, key: &K) -> Option<V> {
        self.get_at(key, Instant::now())
    }

    #[must_use]
    pub fn get_at(&self, key: &K, now: Instant) -> Option<V> {
        let mut entries =
            self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let hit = entries
            .get(key)
            .map(|entry| (entry.expires > now).then(|| entry.value.clone()));
        match hit {
            Some(Some(value)) => Some(value),
            Some(None) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    /// Insert with the cache's default time to live.
    pub fn insert(&self, key: K, value: V) {
        self.insert_at(key, value, self.ttl, Instant::now());
    }

    /// Insert with a specific time to live.
    pub fn insert_for(&self, key: K, value: V, ttl: Duration) {
        self.insert_at(key, value, ttl, Instant::now());
    }

    pub fn insert_at(&self, key: K, value: V, ttl: Duration, now: Instant) {
        if self.capacity == 0 {
            return;
        }
        let mut entries =
            self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if !entries.contains_key(&key) && entries.len() >= self.capacity {
            entries.retain(|_, entry| entry.expires > now);
            if entries.len() >= self.capacity {
                let victim = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires)
                    .map(|(key, _)| key.clone());
                if let Some(victim) = victim {
                    entries.remove(&victim);
                }
            }
        }
        entries.insert(
            key,
            Entry {
                value,
                expires: now + ttl,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEN: Duration = Duration::from_secs(10);
    const HUNDRED: Duration = Duration::from_secs(100);

    fn cache(capacity: usize) -> TtlCache<&'static str, u32> {
        TtlCache::new(capacity, TEN)
    }

    #[test]
    fn entries_expire_exactly_at_their_deadline() {
        let cache = cache(4);
        let t0 = Instant::now();
        cache.insert_at("a", 1, TEN, t0);
        assert_eq!(cache.get_at(&"a", t0 + Duration::from_secs(9)), Some(1));
        assert_eq!(cache.get_at(&"a", t0 + TEN), None);
        assert_eq!(cache.len(), 0, "an expired read removes the entry");
    }

    #[test]
    fn each_entry_can_have_its_own_ttl() {
        let cache = cache(4);
        let t0 = Instant::now();
        cache.insert_at("short", 1, TEN, t0);
        cache.insert_at("long", 2, HUNDRED, t0);
        let later = t0 + Duration::from_secs(50);
        assert_eq!(cache.get_at(&"short", later), None);
        assert_eq!(cache.get_at(&"long", later), Some(2));
    }

    #[test]
    fn a_full_cache_drops_expired_entries_before_live_ones() {
        let cache = cache(2);
        let t0 = Instant::now();
        cache.insert_at("old", 1, TEN, t0);
        cache.insert_at("live", 2, HUNDRED, t0);
        let later = t0 + Duration::from_secs(20);
        cache.insert_at("new", 3, HUNDRED, later);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get_at(&"live", later), Some(2));
        assert_eq!(cache.get_at(&"new", later), Some(3));
    }

    #[test]
    fn a_full_cache_of_live_entries_drops_the_one_expiring_first() {
        let cache = cache(2);
        let t0 = Instant::now();
        cache.insert_at("keep", 1, HUNDRED, t0);
        cache.insert_at("soon", 2, TEN, t0);
        let later = t0 + Duration::from_secs(1);
        cache.insert_at("new", 3, HUNDRED, later);
        assert_eq!(cache.get_at(&"soon", later), None);
        assert_eq!(cache.get_at(&"keep", later), Some(1));
        assert_eq!(cache.get_at(&"new", later), Some(3));
    }

    #[test]
    fn replacing_a_key_never_evicts_another() {
        let cache = cache(2);
        let t0 = Instant::now();
        cache.insert_at("a", 1, HUNDRED, t0);
        cache.insert_at("b", 2, HUNDRED, t0);
        cache.insert_at("a", 9, HUNDRED, t0);
        assert_eq!(cache.get_at(&"a", t0), Some(9));
        assert_eq!(cache.get_at(&"b", t0), Some(2));
    }

    #[test]
    fn zero_capacity_stores_nothing() {
        let cache = cache(0);
        cache.insert("a", 1);
        assert_eq!(cache.get(&"a"), None);
    }
}
