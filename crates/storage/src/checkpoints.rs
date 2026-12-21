//! Checkpoints: metadata rows plus content-addressed bodies in the blob directory (SHA-256).

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use crate::schema::{
    CheckpointFileRecord, CheckpointPostFile, CheckpointRecord, CheckpointRow, CHECKPOINTS,
    CHECKPOINT_FILES, META,
};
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
/// Public so the agent panel can compare a file's current content with a stamped post-turn hash.
pub fn sha256_hex(bytes: &[u8]) -> String {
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
                            post_turn: None,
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

    /// Stamp a checkpoint with the post-turn state: for each file, the SHA-256 of its content after the
    /// turn (`None` = the file did not exist). Only hashes are stored (the post-turn content is not kept).
    /// Overwrites a previous stamp. The row keeps its pre-change snapshot; old rows without a stamp read unchanged.
    pub fn stamp_checkpoint(
        &self,
        checkpoint_id: i64,
        files: Vec<(PathBuf, Option<String>)>,
    ) -> Result<()> {
        let checkpoint_id = checkpoint_id.max(0) as u64;
        let post: Vec<CheckpointPostFile> = files
            .into_iter()
            .map(|(path, content)| CheckpointPostFile {
                path: path.to_string_lossy().into_owned(),
                hash: content.map(|content| sha256_hex(content.as_bytes())),
            })
            .collect();
        self.run(move |db| {
            let txn = db.begin_write().context("checkpoints write")?;
            {
                let mut table = txn.open_table(CHECKPOINTS).context("checkpoints table")?;
                let row = table
                    .get(checkpoint_id)
                    .context("checkpoints read")?
                    .map(|row| row.value().to_string());
                let Some(row) = row else {
                    anyhow::bail!("checkpoint not found: {checkpoint_id}");
                };
                let mut checkpoint: CheckpointRow = de(&row)?;
                checkpoint.post_turn = Some(post);
                table
                    .insert(checkpoint_id, json(&checkpoint).as_str())
                    .context("failed to stamp checkpoint")?;
            }
            txn.commit().context("checkpoints commit")?;
            Ok(())
        })
    }

    /// Load one checkpoint as the card shows it: pre-change contents from the blobs plus the stamped
    /// post-turn hashes (if the turn end hook has run). Fails when the checkpoint does not exist.
    pub fn load_checkpoint_card(
        &self,
        checkpoint_id: i64,
        blobs_dir: &Path,
    ) -> Result<CheckpointRecord> {
        let blobs_dir = blobs_dir.to_path_buf();
        let checkpoint_id = checkpoint_id.max(0) as u64;
        self.run(move |db| {
            let txn = db.begin_read().context("checkpoints read")?;
            let row = {
                let table = txn.open_table(CHECKPOINTS).context("checkpoints table")?;
                let row = table
                    .get(checkpoint_id)
                    .context("checkpoints read")?
                    .map(|row| row.value().to_string());
                row
            };
            let Some(row) = row else {
                anyhow::bail!("checkpoint not found: {checkpoint_id}");
            };
            let checkpoint: CheckpointRow = de(&row)?;
            let stamped = checkpoint.post_turn.is_some();
            let mut post: std::collections::HashMap<String, Option<String>> = checkpoint
                .post_turn
                .unwrap_or_default()
                .into_iter()
                .map(|file| (file.path, file.hash))
                .collect();
            let files_table = txn
                .open_table(CHECKPOINT_FILES)
                .context("checkpoint_files table")?;
            let mut files = Vec::new();
            for (key, hash) in scan_prefix(&files_table, &checkpoint_id.to_be_bytes())? {
                // Key shape: `u64be(id) \0 path` — the path follows the 9-byte prefix.
                let path = String::from_utf8(key[9..].to_vec()).context("checkpoint path")?;
                let before = if hash.is_empty() {
                    None
                } else {
                    Some(read_blob(&blobs_dir, &hash)?)
                };
                let after = post.remove(&path).flatten();
                files.push(CheckpointFileRecord {
                    path: PathBuf::from(path),
                    before,
                    after,
                });
            }
            Ok(CheckpointRecord {
                id: checkpoint_id as i64,
                label: checkpoint.label,
                created_at: checkpoint.created_at,
                stamped,
                files,
            })
        })
    }
}
