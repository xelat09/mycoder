//! Times project search the way the search panel runs it, on a real tree.
//!
//! Phase 0 of the search rework used this to record the "before" numbers (whole files read,
//! whole lines kept, stop at 300 matches). It now drives the streaming engine, so the same
//! run reports the "after" numbers: time to the first batch, total search time, and how much
//! line text is handed to the UI.
//!
//! ```sh
//! cargo run --release -p search --example bench_search -- <dir> [query]
//! ```

use host::Host;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: bench_search <dir> [query]");
    let query_text = args.next().unwrap_or_else(|| "fn".to_string());
    let root = Path::new(&dir).to_path_buf();
    let host: Arc<dyn Host> = host::LocalHost::shared();

    let listed = Instant::now();
    let files = host.list_files(&root, search::FILE_LIST_LIMIT)?;
    let listing = listed.elapsed();

    let started = Instant::now();
    let first_batch_ms = Arc::new(AtomicU64::new(0));
    let stamp = first_batch_ms.clone();
    let since_start = started;
    let (tx, rx) = std::sync::mpsc::channel();
    search::search_project(
        host.clone(),
        root.clone(),
        search::ProjectSearchSpec::new(&query_text, false, false, false),
        Arc::new(AtomicBool::new(false)),
        move |update| {
            if matches!(update, search::SearchUpdate::Batch(_)) {
                stamp
                    .compare_exchange(
                        0,
                        since_start.elapsed().as_millis() as u64,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    )
                    .ok();
            }
            tx.send(update).is_ok()
        },
    )?;

    let mut results = Vec::new();
    let mut summary = search::SearchSummary::default();
    for update in rx {
        match update {
            search::SearchUpdate::Batch(batch) => results.extend(batch),
            search::SearchUpdate::Done(done) => summary = done,
            search::SearchUpdate::Failed(error) => {
                eprintln!("search failed: {error}");
                return Ok(());
            }
        }
    }
    let searching = started.elapsed();

    let matches: usize = results.iter().map(|file| file.matches.len()).sum();
    let bytes: usize = results
        .iter()
        .map(|file| {
            file.matches
                .iter()
                .map(|m| m.line_text.len())
                .sum::<usize>()
        })
        .sum();
    let largest = results
        .iter()
        .flat_map(|file| file.matches.iter())
        .map(|m| m.line_text.len())
        .max()
        .unwrap_or(0);

    println!("root: {dir}");
    println!("query: {query_text:?} literal, case-insensitive, hidden files excluded");
    println!(
        "listed: {} files in {:.1} ms (cap {})",
        files.len(),
        listing.as_secs_f64() * 1000.0,
        search::FILE_LIST_LIMIT
    );
    println!(
        "first batch: {} ms, searched: {:.1} ms",
        first_batch_ms.load(Ordering::Relaxed),
        searching.as_secs_f64() * 1000.0
    );
    println!(
        "results: {} files, {} matches (skipped {} binary / {} large, truncated: {})",
        results.len(),
        matches,
        summary.skipped_binary,
        summary.skipped_large,
        summary.truncated
    );
    println!(
        "line_text handed to the UI: {} bytes ({:.2} MiB), largest line: {} bytes",
        bytes,
        bytes as f64 / (1024.0 * 1024.0),
        largest
    );
    Ok(())
}
