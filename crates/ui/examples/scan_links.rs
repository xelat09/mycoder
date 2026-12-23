//! scan_links — runs link detection over real agent output so you can eyeball what gets picked up.
//!
//! Judging by shape alone causes false positives (`0.5` / `v0.1.17` / `Apache-2.0`), so when you change the rules,
//! check them against a **real transcript**. mycoder's real threads live in the local redb store, so
//! export or copy the agent turn text from a transcript into a text file and feed it in:
//!
//! ```sh
//! cargo run -p ui --example scan_links -- /tmp/agent_turns.txt
//! ```
//!
//! Pass a project root as the second argument to also count whether the picked-up paths **actually exist**
//! (agent_panel only links paths that resolve to real files, so you can see the yield).

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;

fn main() {
    let mut arguments = std::env::args().skip(1);
    let Some(corpus) = arguments.next() else {
        eprintln!("Usage: scan_links <text file> [project root]");
        return;
    };
    let root = arguments.next();
    let text = match std::fs::read_to_string(&corpus) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("Could not read {corpus}: {error}");
            return;
        }
    };
    let mut urls = 0usize;
    let mut paths: BTreeMap<String, usize> = BTreeMap::new();
    let mut with_line = 0usize;
    for link in ui::links::find_links(&text) {
        match link.target {
            ui::links::LinkTarget::Url(_) => urls += 1,
            ui::links::LinkTarget::Path { path, line, .. } => {
                if line.is_some() {
                    with_line += 1;
                }
                *paths.entry(path).or_default() += 1;
            }
        }
    }
    let total: usize = paths.values().sum();
    println!(
        "URLs: {urls} / paths: {total} (of which {with_line} have line numbers) · types {}",
        paths.len()
    );
    if let Some(root) = root {
        let root = Path::new(&root);
        let (mut hit, mut miss) = (0usize, 0usize);
        let mut missed: Vec<(usize, String)> = Vec::new();
        for (path, count) in &paths {
            let candidate = if Path::new(path).is_absolute() {
                Path::new(path).to_path_buf()
            } else {
                root.join(path)
            };
            if candidate.exists() {
                hit += count;
            } else {
                miss += count;
                missed.push((*count, path.clone()));
            }
        }
        println!("{hit} exist directly under the root / {miss} do not exist");
        missed.sort_by_key(|left| Reverse(left.0));
        println!("--- Top 30 that did not exist (eyeball for false positives) ---");
        for (count, path) in missed.into_iter().take(30) {
            println!("{count:5}  {path}");
        }
    }
}
