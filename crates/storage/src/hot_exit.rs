//! Hot exit: snapshots of dirty buffers, keyed by scope + path.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use std::path::{Path, PathBuf};

use crate::schema::HOT_EXIT;
use crate::util::{key2, parse_key2};
use crate::worker::Storage;

impl Storage {
    // ── hot exit (M10, snapshots of dirty buffers) ──

    /// Upsert a snapshot of a dirty buffer. `scope` is a host identifier
    /// (local = "local", remote = an SSH URI, etc.), separating the same absolute path on local and remote (M13).
    pub fn save_hot_exit(&self, scope: &str, path: &Path, content: &str) -> Result<()> {
        let key = key2(scope, &path.to_string_lossy());
        let content = content.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("hot_exit write")?;
            {
                let mut table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
                table
                    .insert(key.as_slice(), content.as_str())
                    .context("failed to write hot_exit")?;
            }
            txn.commit().context("hot_exit commit")
        })
    }

    /// Delete one snapshot (saved, tab closed, or buffer became clean).
    pub fn remove_hot_exit(&self, scope: &str, path: &Path) -> Result<()> {
        let key = key2(scope, &path.to_string_lossy());
        self.run(move |db| {
            let txn = db.begin_write().context("hot_exit write")?;
            {
                let mut table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
                table
                    .remove(key.as_slice())
                    .context("failed to delete hot_exit")?;
            }
            txn.commit().context("hot_exit commit")
        })
    }

    /// Read all snapshots (for restore suggestions at startup). Returns `(scope, path, content)`.
    pub fn load_hot_exit_all(&self) -> Result<Vec<(String, PathBuf, String)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("hot_exit read")?;
            let table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read hot_exit")? {
                let (key, content) = row.context("failed to get hot_exit row")?;
                let (scope, path) = parse_key2(key.value())?;
                result.push((scope, PathBuf::from(path), content.value().to_string()));
            }
            Ok(result)
        })
    }

    /// Discard all snapshots (normal exit or the Discard action on restore).
    pub fn clear_hot_exit(&self) -> Result<()> {
        self.run(move |db| {
            let txn = db.begin_write().context("hot_exit write")?;
            {
                let mut table = txn.open_table(HOT_EXIT).context("hot_exit table")?;
                let keys: Vec<Vec<u8>> = table
                    .iter()
                    .context("failed to read hot_exit")?
                    .filter_map(|row| row.ok())
                    .map(|(key, _)| key.value().to_vec())
                    .collect();
                for key in keys {
                    table
                        .remove(key.as_slice())
                        .context("failed to clear hot_exit")?;
                }
            }
            txn.commit().context("hot_exit commit")
        })
    }
}
