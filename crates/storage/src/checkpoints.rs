//! Checkpoints: metadata rows plus content-addressed bodies in the blob directory (SHA-256).

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use crate::schema::{CheckpointRow, CHECKPOINTS, CHECKPOINT_FILES, META};
use crate::util::{de, json, key_id_str, next_id, scan_prefix, unix_ms};
use crate::worker::Storage;

/// Write content to a blob using SHA-256 (do not rewrite if present, i.e. deduplicate). Returns the hash in hex.
fn write_blob(blobs_dir: &Path, content: &str) -> Result<String> {
    let hash = sha256_hex(content.as_bytes());
    let dir = blobs_dir.join(&hash[..2]);
    let path = dir.join(&hash);
    if !path.exists() {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("could not create blob directory: {}", dir.display()))?;
        // Temporary file → rename (never leave a partially written blob).
        let temp = dir.join(format!("{hash}.tmp"));
        std::fs::write(&temp, content).with_context(|| format!("failed to write blob: {hash}"))?;
        std::fs::rename(&temp, &path)
            .with_context(|| format!("failed to finalize blob: {hash}"))?;
    }
    Ok(hash)
}

fn read_blob(blobs_dir: &Path, hash: &str) -> Result<String> {
    let path = blobs_dir.join(&hash[..2]).join(hash);
    std::fs::read_to_string(&path).with_context(|| format!("could not read blob: {hash}"))
}
/// SHA-256 of the bytes as lowercase hex (checkpoint content addressing).
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Storage {
    // ── checkpoints (M12-2, content-addressed; DECISIONS log 2026-07-17) ──

    /// Record one checkpoint. `files` is (path, content at that time; `None` = the file did not exist then).
    /// Content is stored in the blob directory by SHA-256 (identical content is stored once, deduplicated). Returns the checkpoint id.
    pub fn save_checkpoint(
        &self,
        thread_id: &str,
        label: &str,
        files: Vec<(PathBuf, Option<String>)>,
        blobs_dir: &Path,
    ) -> Result<i64> {
        let (thread_id, label) = (thread_id.to_string(), label.to_string());
        let blobs_dir = blobs_dir.to_path_buf();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("checkpoints write")?;
            let id = {
                let mut table = txn.open_table(CHECKPOINTS).context("checkpoints table")?;
                let mut meta = txn.open_table(META).context("meta table")?;
                let id = next_id(&mut meta, "next_checkpoint_id")?;
                table
                    .insert(
                        id,
                        json(&CheckpointRow {
                            thread_id,
                            label,
                            created_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to append checkpoints")?;
                let mut files_table = txn
                    .open_table(CHECKPOINT_FILES)
                    .context("checkpoint_files table")?;
                for (path, content) in files {
                    let hash = match content {
                        Some(content) => Some(write_blob(&blobs_dir, &content)?),
                        None => None,
                    };
                    files_table
                        .insert(
                            key_id_str(id, &path.to_string_lossy()).as_slice(),
                            hash.as_deref().unwrap_or(""),
                        )
                        .context("failed to append checkpoint_files")?;
                }
                id
            };
            txn.commit().context("checkpoints commit")?;
            Ok(id as i64)
        })
    }

    /// Checkpoint contents (path, content at that time; `None` = absent then, so restore deletes the file).
    pub fn load_checkpoint(
        &self,
        checkpoint_id: i64,
        blobs_dir: &Path,
    ) -> Result<Vec<(PathBuf, Option<String>)>> {
        let blobs_dir = blobs_dir.to_path_buf();
        let checkpoint_id = checkpoint_id.max(0) as u64;
        self.run(move |db| {
            let txn = db.begin_read().context("checkpoints read")?;
            let files = txn
                .open_table(CHECKPOINT_FILES)
                .context("checkpoint_files table")?;
            let mut result = Vec::new();
            for (key, hash) in scan_prefix(&files, &checkpoint_id.to_be_bytes())? {
                // Key shape: `u64be(id) \0 path` — the path follows the 9-byte prefix.
                let path = String::from_utf8(key[9..].to_vec()).context("checkpoint path")?;
                let content = if hash.is_empty() {
                    None
                } else {
                    Some(read_blob(&blobs_dir, &hash)?)
                };
                result.push((PathBuf::from(path), content));
            }
            Ok(result)
        })
    }

    /// Checkpoints of a thread (newest first): (id, label, created_at).
    pub fn list_checkpoints(&self, thread_id: &str) -> Result<Vec<(i64, String, i64)>> {
        let thread_id = thread_id.to_string();
        self.run(move |db| {
            let txn = db.begin_read().context("checkpoints read")?;
            let table = txn.open_table(CHECKPOINTS).context("checkpoints table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read checkpoints")? {
                let (id, value) = row.context("failed to get checkpoints row")?;
                let checkpoint: CheckpointRow = de(value.value())?;
                if checkpoint.thread_id == thread_id {
                    result.push((id.value() as i64, checkpoint.label, checkpoint.created_at));
                }
            }
            result.sort_by_key(|a| std::cmp::Reverse(a.0));
            Ok(result)
        })
    }
}
