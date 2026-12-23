//! Small shared helpers: composite keys, JSON row encoding, prefix scans, autoincrement ids,
//! and map bookkeeping.

use anyhow::{Context as _, Result};
use redb::ReadableTable;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::ops::Bound;
use std::time::{SystemTime, UNIX_EPOCH};

// ── small helpers ───────────────────────────────────────────────────────────────────

pub(crate) fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// `\0`-joined two-part key (parts must not contain NUL; ids/paths don't).
pub(crate) fn key2(a: &str, b: &str) -> Vec<u8> {
    let mut key = a.as_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(b.as_bytes());
    key
}

/// `\0`-joined key with a big-endian integer part, so prefix scans iterate in numeric order.
pub(crate) fn key2_num(a: &str, n: u64) -> Vec<u8> {
    let mut key = a.as_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(&n.to_be_bytes());
    key
}

pub(crate) fn parse_key2(key: &[u8]) -> Result<(String, String)> {
    let Some(split) = key.iter().position(|&byte| byte == 0) else {
        anyhow::bail!("composite key is missing the separator");
    };
    let (a, b) = (&key[..split], &key[split + 1..]);
    Ok((
        String::from_utf8(a.to_vec()).context("key part is not UTF-8")?,
        String::from_utf8(b.to_vec()).context("key part is not UTF-8")?,
    ))
}

/// `\0`-joined key: big-endian integer first, string second (`id \0 path`).
pub(crate) fn key_id_str(id: u64, rest: &str) -> Vec<u8> {
    let mut key = id.to_be_bytes().to_vec();
    key.push(0);
    key.extend_from_slice(rest.as_bytes());
    key
}

pub(crate) fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("storage row is serializable")
}

pub(crate) fn de<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).context("stored row does not decode")
}

/// Exclusive upper bound that ends a `prefix` scan (last byte incremented, with carry).
/// `None` when every byte is `0xFF` (the scan has no upper bound).
pub(crate) fn prefix_upper(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut end = prefix.to_vec();
    for byte in end.iter_mut().rev() {
        if *byte < 0xFF {
            *byte += 1;
            return Some(end);
        }
    }
    None
}

/// Collect all `(key, value)` pairs whose key starts with `prefix` (in key order).
pub(crate) fn scan_prefix(
    table: &impl ReadableTable<&'static [u8], &'static str>,
    prefix: &[u8],
) -> Result<Vec<(Vec<u8>, String)>> {
    let upper = prefix_upper(prefix);
    let range = match upper.as_deref() {
        Some(end) => (Bound::Included(prefix), Bound::Excluded(end)),
        None => (Bound::Included(prefix), Bound::Unbounded),
    };
    let mut result = Vec::new();
    for row in table.range(range).context("prefix scan failed")? {
        let (key, value) = row.context("row read failed")?;
        result.push((key.value().to_vec(), value.value().to_string()));
    }
    Ok(result)
}

/// Advance an autoincrement counter in the open write transaction and return the new id.
pub(crate) fn next_id(meta: &mut redb::Table<'_, &'static str, u64>, name: &str) -> Result<u64> {
    let next = meta.get(name)?.map(|value| value.value()).unwrap_or(0) + 1;
    meta.insert(name, next)?;
    Ok(next)
}

/// Record `value` under `key`, keeping the larger of the two (a running maximum per key).
pub(crate) fn keep_max<K: Eq + Hash, V: Ord + Copy>(map: &mut HashMap<K, V>, key: K, value: V) {
    map.entry(key)
        .and_modify(|latest| *latest = (*latest).max(value))
        .or_insert(value);
}

/// `INSERT OR IGNORE` equivalent for path lists: dedupe while keeping the given order.
pub(crate) fn dedupe_preserving_order(paths: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    paths
        .iter()
        .filter(|path| seen.insert((*path).clone()))
        .cloned()
        .collect()
}
