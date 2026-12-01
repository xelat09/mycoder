//! Real-world measurement of ⌘P's in-process fuzzy matching (M13, terminal-stack-2026 §4
//! "can it beat fzf+rg in a huge repo?"). Measures the actual cost of rescoreing every item on
//! each keystroke against a zed clone (tens of thousands of files).
//! Budget: 1 refilter < 16ms (within one frame is imperceptible). Exits 1 if exceeded.
//! In addition to measuring scoring alone, this also measures `rank_items`, which includes the
//! Picker's reordering (⌘P with and without a boost for recently opened files).
//!
//! Run: `cargo run --release -p ui --example bench_fuzzy -- [dir=./zed]`

use std::time::Instant;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "./zed".to_string());
    let started = Instant::now();
    let files: Vec<String> = walk(&std::path::PathBuf::from(&dir));
    let listed_ms = started.elapsed().as_millis();
    println!("Listed: {} files in {listed_ms}ms ({dir})", files.len());

    // Score every item in both the real repo and a synthetic 50k-item "huge repo"
    // (equivalent to Picker::refilter = the load for each keystroke).
    let mut synthetic: Vec<String> = Vec::with_capacity(50_000);
    let mut generation = 0usize;
    while synthetic.len() < 50_000 {
        for file in &files {
            synthetic.push(if generation == 0 {
                file.clone()
            } else {
                format!("vendor{generation}/{file}")
            });
            if synthetic.len() >= 50_000 {
                break;
            }
        }
        generation += 1;
        if files.is_empty() {
            break;
        }
    }
    let queries = ["ed", "editor", "wrksp", "term_view", "gpui/src/win"];
    let mut failed = false;
    for (label, set) in [("measured", &files), ("50k synthetic", &synthetic)] {
        println!("{label} ({} items):", set.len());
        for query in queries {
            let started = Instant::now();
            let mut matched = 0usize;
            for file in set {
                if ui::fuzzy_score_for_bench(query, file).is_some() {
                    matched += 1;
                }
            }
            let micros = started.elapsed().as_micros();
            let mark = if micros > 16_000 {
                failed = true;
                "FAIL"
            } else {
                "ok"
            };
            println!("  {mark:4} query={query:14} {matched:>6} matches  {micros:>7} µs / refilter");
        }
    }
    // The body of Picker::refilter (score + boost + sort). ⌘P boosts the 20 most recently
    // opened files (D19). Check that the boost makes no difference (i.e. it doesn't eat the
    // per-keystroke budget).
    for (label, boosted) in [
        ("rank no boost", 0usize),
        ("rank boost 20 recent", 20),
    ] {
        let items: Vec<ui::PickerItem> = synthetic
            .iter()
            .enumerate()
            .map(|(id, path)| {
                let boost = if id % 2_500 == 0 && id / 2_500 < boosted {
                    10_000
                } else {
                    0
                };
                ui::PickerItem::new(id, path.clone()).with_boost(boost)
            })
            .collect();
        println!("{label} ({} items):", items.len());
        for query in queries {
            let started = Instant::now();
            let ranked = ui::rank_items(query, &items);
            let micros = started.elapsed().as_micros();
            let mark = if micros > 16_000 {
                failed = true;
                "FAIL"
            } else {
                "ok"
            };
            println!(
                "  {mark:4} query={query:14} {:>6} matches  {micros:>7} µs / refilter",
                ranked.len()
            );
        }
    }
    if failed {
        eprintln!(
            "⌘P refilter exceeded one frame (16ms) — consider moving it to a subprocess (rg/fzf approach)"
        );
        std::process::exit(1);
    }
}

/// Naive recursive enumeration (only excludes .git and target; ignore handling is simplified
/// because I/O is out of scope for this benchmark).
fn walk(root: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name == ".git" || name == "target" || name == "node_modules" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(relative) = path.strip_prefix(root) {
                out.push(relative.display().to_string());
            }
        }
    }
    out
}
