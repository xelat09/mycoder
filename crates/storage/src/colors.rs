//! Project colors and the recent-local-projects list.

use anyhow::{Context as _, Result};
use redb::{ReadableDatabase as _, ReadableTable as _};

use crate::schema::{LocalProjectRow, LOCAL_PROJECTS, PROJECT_COLORS};
use crate::util::{de, json, key2, parse_key2, unix_ms};
use crate::worker::Storage;

impl Storage {
    // ── Project colors (scope + path → 0xRRGGBB): both manual choices and initial automatic assignments are baked here ──
    //
    // Ledger that keeps identity colors independent of rail order (2026-09-07). scope is always "local".
    // `.mycoder/settings.json` takes precedence if present; this table is a copy plus a record of automatic assignments.

    /// Read all project colors as (scope, path, color) in one bulk read at startup.
    pub fn load_project_colors(&self) -> Result<Vec<(String, String, u32)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("project_colors read")?;
            let table = txn
                .open_table(PROJECT_COLORS)
                .context("project_colors table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read project_colors")? {
                let (key, color) = row.context("failed to get project_colors row")?;
                let (scope, path) = parse_key2(key.value())?;
                result.push((scope, path, color.value() as u32));
            }
            Ok(result)
        })
    }

    /// Read the color (0xRRGGBB) of one project; `None` if absent.
    pub fn project_color(&self, scope: &str, path: &str) -> Result<Option<u32>> {
        let key = key2(scope, path);
        self.run(move |db| {
            let txn = db.begin_read().context("project_colors read")?;
            let table = txn
                .open_table(PROJECT_COLORS)
                .context("project_colors table")?;
            let color = table
                .get(key.as_slice())
                .context("failed to read project_colors")?
                .map(|value| value.value() as u32);
            Ok(color)
        })
    }

    /// Assign and save a color (0xRRGGBB) for one project (upsert).
    pub fn set_project_color(&self, scope: &str, path: &str, color: u32) -> Result<()> {
        let key = key2(scope, path);
        self.run(move |db| {
            let txn = db.begin_write().context("project_colors write")?;
            {
                let mut table = txn
                    .open_table(PROJECT_COLORS)
                    .context("project_colors table")?;
                table
                    .insert(key.as_slice(), color as u64)
                    .context("failed to write project_colors")?;
            }
            txn.commit().context("project_colors commit")
        })
    }

    /// Record a locally opened project (upsert by path, updating opened_at).
    /// Shown under Recent in the unified + Open flow (closed local projects can still be found).
    pub fn record_local_project(&self, path: &str, name: &str) -> Result<()> {
        let path = path.to_string();
        let name = name.to_string();
        let now = unix_ms();
        self.run(move |db| {
            let txn = db.begin_write().context("local_projects write")?;
            {
                let mut table = txn
                    .open_table(LOCAL_PROJECTS)
                    .context("local_projects table")?;
                table
                    .insert(
                        path.as_str(),
                        json(&LocalProjectRow {
                            name,
                            opened_at: now,
                        })
                        .as_str(),
                    )
                    .context("failed to write local_projects")?;
            }
            txn.commit().context("local_projects commit")
        })
    }

    /// Recently opened local projects (opened_at descending). Returns (path, name, opened_at).
    pub fn recent_local_projects(&self) -> Result<Vec<(String, String, i64)>> {
        self.run(move |db| {
            let txn = db.begin_read().context("local_projects read")?;
            let table = txn
                .open_table(LOCAL_PROJECTS)
                .context("local_projects table")?;
            let mut result = Vec::new();
            for row in table.iter().context("failed to read local_projects")? {
                let (path, value) = row.context("failed to get local_projects row")?;
                let project: LocalProjectRow = de(value.value())?;
                result.push((path.value().to_string(), project.name, project.opened_at));
            }
            result.sort_by_key(|a| std::cmp::Reverse(a.2));
            Ok(result)
        })
    }

    /// Remove a local project from Recent (take it out of the history).
    pub fn forget_recent_project(&self, path: &str) -> Result<()> {
        let path = path.to_string();
        self.run(move |db| {
            let txn = db.begin_write().context("local_projects write")?;
            {
                let mut table = txn
                    .open_table(LOCAL_PROJECTS)
                    .context("local_projects table")?;
                table
                    .remove(path.as_str())
                    .context("failed to delete local_projects")?;
            }
            txn.commit().context("local_projects commit")
        })
    }
}
