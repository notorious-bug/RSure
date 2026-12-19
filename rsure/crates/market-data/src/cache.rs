//! A process-wide cache with expiry, standing in for the `Rails.cache` calls in Sure's market
//! data code: import locks (`write(..., unless_exist: true)`), miss markers, search results and
//! the throttled debug log. RSure runs one process, so an in-memory map is shared by every
//! request and job, as Sure's Redis cache is shared by every worker.
//!
//! Keys are Sure's own cache keys, so the two are easy to compare.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

struct Entry {
    value: Value,
    expires_at: Instant,
}

fn store() -> &'static Mutex<HashMap<String, Entry>> {
    static STORE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_store<T>(f: impl FnOnce(&mut HashMap<String, Entry>) -> T) -> T {
    let mut map = store()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = Instant::now();
    map.retain(|_, entry| entry.expires_at > now);
    f(&mut map)
}

/// `Rails.cache.read(key)`.
pub fn read(key: &str) -> Option<Value> {
    with_store(|map| map.get(key).map(|entry| entry.value.clone()))
}

/// `Rails.cache.write(key, value, expires_in: ttl)`.
pub fn write(key: &str, value: Value, ttl: Duration) {
    with_store(|map| {
        map.insert(
            key.to_string(),
            Entry {
                value,
                expires_at: Instant::now() + ttl,
            },
        );
    });
}

/// `Rails.cache.write(key, value, expires_in: ttl, unless_exist: true)`: true when this call
/// stored the value, false when a live entry was already there.
pub fn write_unless_exist(key: &str, value: Value, ttl: Duration) -> bool {
    with_store(|map| {
        if map.contains_key(key) {
            return false;
        }
        map.insert(
            key.to_string(),
            Entry {
                value,
                expires_at: Instant::now() + ttl,
            },
        );
        true
    })
}

/// `Rails.cache.delete(key)`.
pub fn delete(key: &str) {
    with_store(|map| {
        map.remove(key);
    });
}

/// Deletes the entry only while it still holds `value`: the owner-token release of Sure's import
/// locks, so a lock that expired and was taken by another worker is left alone.
pub fn delete_if(key: &str, value: &Value) {
    with_store(|map| {
        if map.get(key).is_some_and(|entry| &entry.value == value) {
            map.remove(key);
        }
    });
}

/// `Rails.cache.clear`, for `DataCacheClearJob` and tests.
pub fn clear() {
    with_store(HashMap::clear);
}
