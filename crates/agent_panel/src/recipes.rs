//! Recipes (O16, per-repo canned prompts): expose `.mycoder/recipes/<name>.md` in the composer's `/` completion
//! as `mycoder:<name>`; selecting one **puts the body into the composer** (does not send it — the user checks it and presses ⌘⏎).
//! Usable with any agent (Claude's `.claude/commands` is Claude-only, and Codex skills are Codex-only).
//!
//! - If the first line starts with `# `, use it as the description and remove it from the body (otherwise the description is the first line of the body).
//! - Read when the destination (project) changes and when the user starts typing `/` (if more than
//!   [`RECIPE_STALE_AFTER`] has elapsed since the last read). Read in the background via Host (same over SSH). Never read during render.
//! - Limits: [`MAX_RECIPES`] recipes, [`MAX_RECIPE_BYTES`] per recipe (larger ones are skipped).

use super::*;

/// The marker attached to recipe names in `/` completion (so they are not confused with agent commands).
pub(crate) const RECIPE_PREFIX: &str = "mycoder:";
/// How long to wait before re-reading (so we do not hit the filesystem on every `/` keystroke).
pub(crate) const RECIPE_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(10);
const MAX_RECIPES: usize = 100;
const MAX_RECIPE_BYTES: u64 = 64 * 1024;

/// A single recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Recipe {
    /// The file name (without `.md`).
    pub(crate) name: String,
    pub(crate) description: String,
    /// The body to put into the composer.
    pub(crate) body: String,
}

/// Read a recipe file (pure function). The first `# ` line becomes the description and is removed from the body.
pub(crate) fn parse_recipe(name: &str, text: &str) -> Recipe {
    let text = text.trim_start_matches('\u{feff}');
    let (description, body) = match text.split_once('\n') {
        Some((first, rest)) if first.starts_with("# ") => {
            (first[2..].trim().to_string(), rest.trim().to_string())
        }
        _ if text.starts_with("# ") => (text[2..].trim().to_string(), String::new()),
        _ => (
            text.lines().next().unwrap_or("").trim().to_string(),
            text.trim().to_string(),
        ),
    };
    Recipe {
        name: name.to_string(),
        description,
        body,
    }
}

/// Read `<root>/.mycoder/recipes/*.md` (called in the background). Empty if none. Sorted by name.
pub(crate) fn load_recipes(host: &dyn Host, root: &Path) -> Vec<Recipe> {
    let folder = root.join(".mycoder").join("recipes");
    let Ok(entries) = host.read_dir(&folder) else {
        return Vec::new();
    };
    let mut recipes: Vec<Recipe> = entries
        .into_iter()
        .filter(|entry| !entry.is_dir && entry.name.ends_with(".md"))
        .take(MAX_RECIPES)
        .filter_map(|entry| {
            let size = host.metadata(&entry.path).ok()?.len;
            if size > MAX_RECIPE_BYTES {
                return None;
            }
            let content = host.read_file(&entry.path).ok()?;
            let text = String::from_utf8_lossy(&content.bytes);
            let name = entry.name.trim_end_matches(".md");
            Some(parse_recipe(name, &text))
        })
        .collect();
    recipes.sort_by(|left, right| left.name.cmp(&right.name));
    recipes
}

impl AgentPanel {
    /// Re-read the recipes for the destination in the background.
    pub(crate) fn refresh_recipes(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.dest_cwd.clone() else {
            self.recipes.clear();
            return;
        };
        let host = self.dest_host.clone();
        self.recipes_read_at = Some(std::time::Instant::now());
        cx.spawn(async move |panel, cx| {
            let recipes = cx
                .background_executor()
                .spawn(async move { load_recipes(host.as_ref(), &root) })
                .await;
            // Err = the panel closed while reading.
            panel
                .update(cx, |panel, cx| {
                    if panel.recipes != recipes {
                        panel.recipes = recipes;
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// The user started typing `/`: re-read if enough time has passed since the last read (so newly added files appear immediately).
    pub(crate) fn refresh_recipes_if_stale(&mut self, cx: &mut Context<Self>) {
        let stale = self
            .recipes_read_at
            .is_none_or(|read_at| read_at.elapsed() >= RECIPE_STALE_AFTER);
        if stale {
            self.refresh_recipes(cx);
        }
    }

    /// Recipe candidates to add to `/` completion.
    pub(crate) fn recipe_commands(&self) -> impl Iterator<Item = acp_client::SlashCommand> + '_ {
        self.recipes.iter().map(|recipe| acp_client::SlashCommand {
            name: format!("{RECIPE_PREFIX}{}", recipe.name),
            description: recipe.description.clone(),
            hint: None,
        })
    }

    /// The body of the `mycoder:<name>` recipe.
    pub(crate) fn recipe_body(&self, command_name: &str) -> Option<String> {
        let name = command_name.strip_prefix(RECIPE_PREFIX)?;
        self.recipes
            .iter()
            .find(|recipe| recipe.name == name)
            .map(|recipe| recipe.body.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heading_line_becomes_the_description() {
        let recipe = parse_recipe(
            "review",
            "# Review the changes and give feedback\n\nRead the diff,\nlist the issues.\n",
        );
        assert_eq!(recipe.description, "Review the changes and give feedback");
        assert_eq!(recipe.body, "Read the diff,\nlist the issues.");
        let plain = parse_recipe("fix", "Fix the tests\nuntil everything passes");
        assert_eq!(plain.description, "Fix the tests");
        assert_eq!(
            plain.body, "Fix the tests\nuntil everything passes",
            "without a heading the body is left as-is"
        );
    }

    #[test]
    fn recipes_are_read_from_the_project_folder() {
        let root = std::env::temp_dir().join(format!("mycoder_recipes_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let folder = root.join(".mycoder/recipes");
        std::fs::create_dir_all(folder.join("nested")).expect("can create");
        std::fs::write(
            folder.join("review.md"),
            "# Read and give feedback\nRead the diff",
        )
        .expect("can write");
        std::fs::write(folder.join("audit.md"), "Check the dependencies").expect("can write");
        std::fs::write(folder.join("notes.txt"), "not md").expect("can write");
        let recipes = load_recipes(&LocalHost, &root);
        assert_eq!(
            recipes
                .iter()
                .map(|recipe| recipe.name.as_str())
                .collect::<Vec<_>>(),
            vec!["audit", "review"],
            "sorted by name, only md, folders are skipped"
        );
        assert!(load_recipes(&LocalHost, &root.join("nowhere")).is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
