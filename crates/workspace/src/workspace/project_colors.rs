//! Project color persistence — keep identity colors independent of rail ordering (2026-09-07).
//!
//! Priority (UI-SPEC §1.2): `color` in `.mycoder/settings.json` > local DB `project_colors`
//! (which stores manual choices and the initial automatic assignment) > an unused palette color.
//! Colors decided by `.mycoder` / the DB are respected even if they collide in the same window
//! ("always the same color" is the basis of identification; collisions can be fixed manually).
//! Only automatic assignment avoids collisions.

use crate::workspace::*;

/// Scope representing "local" in storage.
pub(crate) const LOCAL_SCOPE: &str = "local";

/// Scope for the storage table (always local).
pub(crate) fn host_scope_key(_host: &dyn Host) -> String {
    LOCAL_SCOPE.to_string()
}

/// Key for `project_colors` (scope, path). The path is the root string as it was when opened
/// (the same as the root saved in the window session, so restoration hits the same key).
pub(crate) fn project_color_key(worktree: &Worktree) -> (String, String) {
    (
        host_scope_key(worktree.host().as_ref()),
        worktree.root().to_string_lossy().to_string(),
    )
}

/// Respect already-decided colors (`.mycoder` / DB) while assigning unused palette colors to
/// undecided slots. Undecided slots also avoid each other. Once the palette is exhausted, cycle by
/// index (as before).
pub(crate) fn assign_free_colors(pinned: &[Option<Hsla>]) -> Vec<Hsla> {
    let mut used: Vec<Hsla> = pinned.iter().flatten().copied().collect();
    pinned
        .iter()
        .enumerate()
        .map(|(index, pin)| {
            if let Some(color) = pin {
                return *color;
            }
            let color = theme_core::IDENTITY_PALETTE_HEXES
                .iter()
                .map(|&value| theme_core::color_from_hex(value))
                .find(|candidate| !used.iter().any(|taken| colors_close(*taken, *candidate)))
                .unwrap_or_else(|| project_color(index));
            used.push(color);
            color
        })
        .collect()
}

/// Resolve colors for all opened projects when building a window and bake the decided colors into
/// the DB (once before creating the sessions; accent colors of things like TodoPanel are initialized
/// from the slot color, so they must be settled first). The DB is read in one batch and only rows
/// whose values changed are written. `None` when the DB read failed (keep the tentative colors).
pub(crate) fn resolve_project_colors(
    projects: &[(Rc<Worktree>, ProjectIdentity)],
    storage: &storage::Storage,
) -> Option<Vec<Hsla>> {
    let stored: HashMap<(String, String), u32> = match storage.load_project_colors() {
        Ok(rows) => rows
            .into_iter()
            .map(|(scope, path, color)| ((scope, path), color))
            .collect(),
        Err(error) => {
            eprintln!("could not read project colors (assigning by order this time): {error:#}");
            return None;
        }
    };
    let keys: Vec<(String, String)> = projects
        .iter()
        .map(|(worktree, _)| project_color_key(worktree))
        .collect();
    let pinned: Vec<Option<Hsla>> = projects
        .iter()
        .zip(&keys)
        .map(|((_, identity), key)| {
            identity.color.or_else(|| {
                stored
                    .get(key)
                    .map(|&value| theme_core::color_from_hex(value))
            })
        })
        .collect();
    let colors = assign_free_colors(&pinned);
    for (key, color) in keys.iter().zip(&colors) {
        let value = theme_core::hex_from_color(*color);
        if stored.get(key) != Some(&value) {
            if let Err(error) = storage.set_project_color(&key.0, &key.1, value) {
                eprintln!("could not save project color: {error:#}");
            }
        }
    }
    Some(colors)
}

impl Workspace {
    /// Color baked into the DB (the next candidate from `.mycoder` when adding to the rail).
    pub(crate) fn stored_project_color(&self, worktree: &Worktree) -> Option<Hsla> {
        let storage = self.persistence.storage.as_ref()?;
        let (scope, path) = project_color_key(worktree);
        match storage.project_color(&scope, &path) {
            Ok(value) => value.map(theme_core::color_from_hex),
            Err(error) => {
                eprintln!("could not read project color: {error:#}");
                None
            }
        }
    }

    /// Bake a slot's current color into the DB (manual choice or addition to the rail).
    pub(crate) fn persist_project_color(&self, project_index: usize) {
        let (Some(storage), Some(slot)) = (
            self.persistence.storage.as_ref(),
            self.project_sessions.projects.get(project_index),
        ) else {
            return;
        };
        let (scope, path) = project_color_key(&slot.worktree);
        let value = theme_core::hex_from_color(slot.color);
        if let Err(error) = storage.set_project_color(&scope, &path, value) {
            eprintln!("could not save project color: {error:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(index: usize) -> Hsla {
        theme_core::color_from_hex(theme_core::IDENTITY_PALETTE_HEXES[index])
    }

    #[test]
    fn pinned_colors_are_kept_even_when_they_collide() {
        // Don't change colors decided by `.mycoder` / the DB even if they collide ("always the
        // same color" wins).
        let red = palette(0);
        let colors = assign_free_colors(&[Some(red), Some(red)]);
        assert!(colors_close(colors[0], red));
        assert!(colors_close(colors[1], red));
    }

    #[test]
    fn free_slots_avoid_pinned_and_each_other() {
        // Pinned red and blue → the two undecided slots get green and orange (first free in
        // palette order).
        let pinned = [Some(palette(0)), None, Some(palette(2)), None];
        let colors = assign_free_colors(&pinned);
        assert!(colors_close(colors[0], palette(0)));
        assert!(colors_close(colors[1], palette(1)));
        assert!(colors_close(colors[2], palette(2)));
        assert!(colors_close(colors[3], palette(3)));
        for (left, first) in colors.iter().enumerate() {
            for second in colors.iter().skip(left + 1) {
                assert!(
                    !colors_close(*first, *second),
                    "two identical colors were assigned"
                );
            }
        }
    }

    #[test]
    fn exhausted_palette_falls_back_to_rotation() {
        // After all 10 palette colors are used, the 11th onward cycles by index (no panic; a
        // color is still produced).
        let pinned: Vec<Option<Hsla>> = vec![None; theme_core::IDENTITY_PALETTE_HEXES.len() + 2];
        let colors = assign_free_colors(&pinned);
        assert_eq!(colors.len(), pinned.len());
        let last = theme_core::IDENTITY_PALETTE_HEXES.len() + 1;
        assert!(colors_close(colors[last], project_color(last)));
    }

    #[test]
    fn scope_key_is_local() {
        // The scope is fixed.
        assert_eq!(
            host_scope_key(host::LocalHost::shared().as_ref()),
            LOCAL_SCOPE
        );
    }

    /// Build a window and return each slot's color (for tests; includes cleanup).
    fn colors_of(
        roots: Vec<PathBuf>,
        storage: &storage::Storage,
        cx: &mut gpui::TestAppContext,
    ) -> Vec<Hsla> {
        let persistence = WindowPersistence {
            storage: Some(storage.clone()),
            window_id: None,
        };
        let (workspace, cx) = cx.add_window_view(|_window, cx| {
            Workspace::new(roots, Theme::dark(), Some(persistence), cx)
        });
        let colors = workspace.update_in(cx, |workspace, _window, _cx| {
            for session in workspace.project_sessions.sessions_mut() {
                session._watch = None;
                session._watch_pump = None;
            }
            workspace
                .project_sessions
                .projects
                .iter()
                .map(|slot| slot.color)
                .collect::<Vec<_>>()
        });
        colors
    }

    #[gpui::test]
    fn project_colors_survive_reorder_and_restart(cx: &mut gpui::TestAppContext) {
        let root =
            std::env::temp_dir().join(format!("mycoder_project_colors_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Worktrees are passed through `paths::canonicalize` (to absorb macOS /var →
        // /private/var and the Windows `\\?\` prefix). DB keys use that same string, so the test
        // uses the same function.
        let root = paths::canonicalize(&root).unwrap();
        let project_a = root.join("a");
        let project_b = root.join("b");
        let project_c = root.join("c");
        for dir in [&project_a, &project_b, &project_c] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let settings_path = root.join("settings.json");
        std::fs::write(&settings_path, r#"{"onboarded":true}"#).unwrap();
        cx.update(|cx| settings::init(Some(settings_path), None, cx));
        let db_path = root.join("mycoder.db");
        let storage = storage::Storage::open(&db_path).unwrap();

        // First run: assigned by order and baked into the DB right away.
        let first = colors_of(vec![project_a.clone(), project_b.clone()], &storage, cx);
        assert!(
            !colors_close(first[0], first[1]),
            "started with two identical colors"
        );
        let stored_a = storage
            .project_color(LOCAL_SCOPE, &project_a.to_string_lossy())
            .unwrap()
            .expect("a's color was not baked into the DB");
        assert!(colors_close(theme_core::color_from_hex(stored_a), first[0]));

        // After a restart (rebuild a different window), reordering and adding c leave a/b's
        // colors as before. c gets a free color that doesn't collide with a/b.
        let second = colors_of(
            vec![project_c.clone(), project_b.clone(), project_a.clone()],
            &storage,
            cx,
        );
        assert!(
            colors_close(second[2], first[0]),
            "a's color changed with the ordering"
        );
        assert!(
            colors_close(second[1], first[1]),
            "b's color changed with the ordering"
        );
        assert!(!colors_close(second[0], first[0]) && !colors_close(second[0], first[1]));

        // The color in `.mycoder/settings.json` overrides the DB (a color shared by the team).
        std::fs::create_dir_all(project_a.join(".mycoder")).unwrap();
        std::fs::write(
            project_a.join(".mycoder/settings.json"),
            r##"{"color":"#d946ef"}"##,
        )
        .unwrap();
        let third = colors_of(vec![project_a.clone()], &storage, cx);
        assert!(colors_close(third[0], theme_core::color_from_hex(0xd946ef)));
        // That color is also written to the DB (so it opens the same even if `.mycoder` is removed).
        assert_eq!(
            storage
                .project_color(LOCAL_SCOPE, &project_a.to_string_lossy())
                .unwrap(),
            Some(0xd946ef)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
