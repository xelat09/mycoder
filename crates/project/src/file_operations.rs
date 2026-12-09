//! Undo for Explorer file operations (H30, local only).
//!
//! Creation, rename, move, duplicate, and trash are undone one step at a time, newest first, with
//! ⌘Z (only when the Explorer has focus). Only "what was moved where" is recorded; file contents
//! are not stored. Undoing also **never overwrites** (refuses if a same-named item exists at the
//! destination) and **never completely deletes anything with content** (when undoing a creation,
//! non-empty items go to the trash).
//!
//! Approach inspired by stablyai/orca@646e9a5
//! `src/renderer/src/components/right-sidebar/fileExplorerUndoRedo.ts` (linear history, 50-step
//! limit). Orca cannot restore from the trash, but mycoder remembers the "location inside the
//! trash" reported by macOS's `/usr/bin/trash -v` and restores from it
//! ([`crate::move_to_trash_local`]).

use std::path::{Path, PathBuf};

/// One Explorer file operation (the information needed to undo it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOperation {
    /// `path` was created by a new file/folder, duplicate, or copy from Finder.
    Created { path: PathBuf },
    /// A rename or a move within the Explorer.
    Moved { from: PathBuf, to: PathBuf },
    /// Moved to the trash. `trashed` is the location inside the trash (`None` = cannot restore).
    Trashed {
        original: PathBuf,
        trashed: Option<PathBuf>,
    },
}

/// Why an undo failed. The wording is localized in the UI (this crate knows nothing about i18n).
#[derive(Debug)]
pub enum UndoError {
    /// Where in the trash it went is unknown (old path via Finder, or non-macOS).
    TrashLocationUnknown { original: PathBuf },
    /// No longer in the trash (trash was emptied, or Finder's "Put Back" was used).
    MissingFromTrash { original: PathBuf },
    /// A same-named item exists at the destination (never overwrite).
    DestinationExists { path: PathBuf },
    /// The item to restore no longer exists (deleted or moved externally).
    SourceMissing { path: PathBuf },
    /// Filesystem failure (permissions, missing parent folder, etc.).
    Io(anyhow::Error),
}

impl std::fmt::Display for UndoError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UndoError::TrashLocationUnknown { original } => write!(
                formatter,
                "unknown location inside the trash: {}",
                original.display()
            ),
            UndoError::MissingFromTrash { original } => {
                write!(formatter, "not found in the trash: {}", original.display())
            }
            UndoError::DestinationExists { path } => {
                write!(formatter, "destination already exists: {}", path.display())
            }
            UndoError::SourceMissing { path } => {
                write!(formatter, "item to restore not found: {}", path.display())
            }
            UndoError::Io(error) => write!(formatter, "{error:#}"),
        }
    }
}

/// Undo history. One user action = one step (dropping multiple files is one step too). The newest
/// step is at the end.
#[derive(Debug, Default)]
pub struct FileOperationHistory {
    steps: Vec<Vec<FileOperation>>,
}

impl FileOperationHistory {
    /// Maximum number of remembered steps. Older steps are dropped past this limit.
    pub const LIMIT: usize = 50;

    /// Record one step (no-op if empty).
    pub fn record(&mut self, operations: Vec<FileOperation>) {
        if operations.is_empty() {
            return;
        }
        self.steps.push(operations);
        if self.steps.len() > Self::LIMIT {
            self.steps.remove(0);
        }
    }

    /// Pop the newest step (whether undo succeeds or fails, the same step is never undone twice).
    pub fn pop(&mut self) -> Option<Vec<FileOperation>> {
        self.steps.pop()
    }

    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// Undo one step (multiple operations) in reverse order. Stops at the first failure (operations
/// before it stay undone; the file state itself shows how far the undo got).
pub fn undo_file_operations_local(operations: &[FileOperation]) -> Result<(), UndoError> {
    for operation in operations.iter().rev() {
        undo_file_operation_local(operation)?;
    }
    Ok(())
}

/// Undo a single operation.
pub fn undo_file_operation_local(operation: &FileOperation) -> Result<(), UndoError> {
    match operation {
        FileOperation::Created { path } => remove_created(path),
        FileOperation::Moved { from, to } => move_back(to, from),
        FileOperation::Trashed { original, trashed } => {
            let Some(location) = trashed else {
                return Err(UndoError::TrashLocationUnknown {
                    original: original.clone(),
                });
            };
            if location.symlink_metadata().is_err() {
                return Err(UndoError::MissingFromTrash {
                    original: original.clone(),
                });
            }
            move_back(location, original)
        }
    }
}

/// Clean up created items. Delete empty files and folders (nothing is lost); move non-empty ones
/// to the trash (so one undo does not completely destroy content written after creation).
fn remove_created(path: &Path) -> Result<(), UndoError> {
    let Ok(metadata) = path.symlink_metadata() else {
        return Err(UndoError::SourceMissing {
            path: path.to_path_buf(),
        });
    };
    let removed = if metadata.is_file() && metadata.len() == 0 {
        std::fs::remove_file(path).map_err(anyhow::Error::from)
    } else if metadata.is_dir() && directory_is_empty(path) {
        std::fs::remove_dir(path).map_err(anyhow::Error::from)
    } else {
        crate::move_to_trash_local(path).map(|_location| ())
    };
    removed.map_err(|error| {
        UndoError::Io(error.context(format!("failed to clean up: {}", path.display())))
    })
}

fn directory_is_empty(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

/// Move `current` back to `destination` (never overwrite).
fn move_back(current: &Path, destination: &Path) -> Result<(), UndoError> {
    if current.symlink_metadata().is_err() {
        return Err(UndoError::SourceMissing {
            path: current.to_path_buf(),
        });
    }
    if destination.symlink_metadata().is_ok() {
        return Err(UndoError::DestinationExists {
            path: destination.to_path_buf(),
        });
    }
    std::fs::rename(current, destination).map_err(|error| {
        UndoError::Io(anyhow::Error::from(error).context(format!(
            "cannot restore: {} → {}",
            current.display(),
            destination.display()
        )))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "mycoder_file_operations_{tag}_{}",
            std::process::id()
        ));
        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("remove the previous temp directory");
        }
        std::fs::create_dir_all(&directory).expect("create the temp directory");
        directory
    }

    #[test]
    fn history_pops_newest_first_and_forgets_beyond_the_limit() {
        let mut history = FileOperationHistory::default();
        history.record(Vec::new());
        assert!(history.is_empty(), "don't record empty steps");
        for index in 0..FileOperationHistory::LIMIT + 5 {
            history.record(vec![FileOperation::Created {
                path: PathBuf::from(format!("/tmp/{index}")),
            }]);
        }
        assert_eq!(history.len(), FileOperationHistory::LIMIT);
        assert_eq!(
            history.pop(),
            Some(vec![FileOperation::Created {
                path: PathBuf::from(format!("/tmp/{}", FileOperationHistory::LIMIT + 4)),
            }]),
            "undo newest steps first"
        );
    }

    #[test]
    fn undoing_a_create_removes_the_new_empty_file_and_folder() {
        let root = scratch("create");
        let file = root.join("new.rs");
        let folder = root.join("new-folder");
        crate::create_file_local(&file).expect("create the file");
        crate::create_dir_local(&folder).expect("create the folder");
        let mut history = FileOperationHistory::default();
        history.record(vec![FileOperation::Created { path: file.clone() }]);
        history.record(vec![FileOperation::Created {
            path: folder.clone(),
        }]);

        let step = history.pop().expect("folder creation step");
        undo_file_operations_local(&step).expect("undo folder creation");
        assert!(!folder.exists(), "empty folder is removed");
        assert!(file.exists(), "undo one step at a time (file remains)");

        let step = history.pop().expect("file creation step");
        undo_file_operations_local(&step).expect("undo file creation");
        assert!(!file.exists(), "empty file is removed");
        assert!(history.pop().is_none());

        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn undoing_a_rename_puts_the_old_name_back_without_overwriting() {
        let root = scratch("rename");
        let before = root.join("before.txt");
        let after = root.join("after.txt");
        std::fs::write(&before, "content").expect("original file");
        crate::rename_local(&before, &after).expect("rename");
        let operation = FileOperation::Moved {
            from: before.clone(),
            to: after.clone(),
        };

        // If a same-named item appeared at the destination, refuse and touch neither.
        std::fs::write(&before, "other").expect("place a same-named item");
        assert!(matches!(
            undo_file_operation_local(&operation),
            Err(UndoError::DestinationExists { .. })
        ));
        assert_eq!(std::fs::read_to_string(&before).expect("read"), "other");
        assert!(after.exists());

        std::fs::remove_file(&before).expect("remove the same-named item");
        undo_file_operation_local(&operation).expect("undo the rename");
        assert_eq!(std::fs::read_to_string(&before).expect("read"), "content");
        assert!(!after.exists());

        // If the target is gone (deleted externally), return SourceMissing.
        assert!(matches!(
            undo_file_operation_local(&operation),
            Err(UndoError::SourceMissing { .. })
        ));

        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn undoing_a_move_and_a_duplicate() {
        let root = scratch("move");
        let source = root.join("a.txt");
        let target_dir = root.join("sub");
        std::fs::create_dir_all(&target_dir).expect("destination");
        std::fs::write(&source, "a").expect("original");
        let moved = target_dir.join("a.txt");
        crate::rename_local(&source, &moved).expect("move");
        let copy = crate::duplicate_local(&moved).expect("duplicate");
        std::fs::write(&copy, "").expect("empty the copy to exercise the removal branch");

        undo_file_operations_local(&[
            FileOperation::Moved {
                from: source.clone(),
                to: moved.clone(),
            },
            FileOperation::Created { path: copy.clone() },
        ])
        .expect("undo in reverse order");
        assert!(!copy.exists(), "duplicate is removed");
        assert!(source.exists(), "move returns to the original location");
        assert!(!moved.exists());

        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    /// Without touching the real trash, use a temp folder as a stand-in for the "location inside
    /// the trash" to verify restoration.
    #[test]
    fn undoing_a_trash_restores_from_the_recorded_location() {
        let root = scratch("trash");
        let fake_trash = root.join(".Trash");
        std::fs::create_dir_all(&fake_trash).expect("stand-in trash");
        let original = root.join("notes.md");
        let trashed = fake_trash.join("notes 2.md");
        std::fs::write(&trashed, "keep this").expect("item in the trash");

        let operation = FileOperation::Trashed {
            original: original.clone(),
            trashed: Some(trashed.clone()),
        };
        undo_file_operation_local(&operation).expect("restore from the trash");
        assert_eq!(
            std::fs::read_to_string(&original).expect("read"),
            "keep this"
        );
        assert!(!trashed.exists());

        // Doing it again = no longer in the trash (restored via Finder, or emptied).
        std::fs::remove_file(&original).expect("remove the original");
        assert!(matches!(
            undo_file_operation_local(&operation),
            Err(UndoError::MissingFromTrash { .. })
        ));
        // Unknown location = cannot restore.
        assert!(matches!(
            undo_file_operation_local(&FileOperation::Trashed {
                original,
                trashed: None,
            }),
            Err(UndoError::TrashLocationUnknown { .. })
        ));

        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
