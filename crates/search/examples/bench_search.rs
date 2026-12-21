//! Times project search the way the search panel runs it today, on a real tree.
//!
//! Phase 0 of the search rework: this is the "before" number (whole files read, whole lines
//! stored, stopped after the first 300 matches). After the engine rewrite the same run goes
//! through `search_project` and the numbers belong to the new engine.
//!
//! ```sh
//! cargo run --release -p search --example bench_search -- <dir> [query]
//! ```

use std::path::Path;
use std::time::Instant;

/// The panel's caps today (`search_ui::FILE_LIMIT` / `MAX_ROWS`).
const FILE_LIMIT: usize = 5_000;
const MAX_MATCHES: usize = 300;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("usage: bench_search <dir> [query]");
    let query_text = args.next().unwrap_or_else(|| "fn".to_string());
    let root = Path::new(&dir);
    let host = host::LocalHost::shared();

    let listed = Instant::now();
    let files = host.list_files(root, FILE_LIMIT)?;
    let listing = listed.elapsed();

    let started = Instant::now();
    let query = search::SearchQuery::new(&query_text, false, false)?;
    let results = query.try_search_project_on(host.as_ref(), root, FILE_LIMIT, MAX_MATCHES)?;
    let searching = started.elapsed();

    let matches: usize = results.iter().map(|file| file.matches.len()).sum();
    let bytes: usize = results
        .iter()
        .map(|file| file.matches.iter().map(|m| m.line_text.len()).sum::<usize>())
        .sum();
    let largest = results
        .iter()
        .flat_map(|file| file.matches.iter())
        .map(|m| m.line_text.len())
        .max()
        .unwrap_or(0);

    println!("root: {dir}");
    println!("query: {query_text:?} literal, case-insensitive");
    println!(
        "listed: {} files in {:.1} ms (cap {FILE_LIMIT})",
        files.len(),
        listing.as_secs_f64() * 1000.0
    );
    println!(
        "searched: {:.1} ms (cap {MAX_MATCHES} matches)",
        searching.as_secs_f64() * 1000.0
    );
    println!("results: {} files, {} matches", results.len(), matches);
    println!(
        "line_text handed to the UI: {} bytes ({:.1} MiB), largest line: {} bytes",
        bytes,
        bytes as f64 / (1024.0 * 1024.0),
        largest
    );
    Ok(())
}
