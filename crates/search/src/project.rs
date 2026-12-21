//! Streaming, cancellable project-wide search on top of the blocking `Host` seam.
//!
//! The search panel runs this inside one GPUI background task: batches arrive in path order
//! while the search is still running, so the first results show up in milliseconds on a warm
//! cache. The inner loop is ripgrep's library (`grep-searcher` + `grep-regex`) — binary
//! detection, line numbering and UTF-16 BOM transcoding stay battle-tested there. We only add
//! what the panel needs: bounded line previews (a single minified line must not hand
//! megabytes to the UI thread), skip counters instead of silent caps, and a cancel flag.

use crate::{bound_line, FileMatch, Match, PREVIEW_BYTES};
use anyhow::{Context as _, Result};
use grep_matcher::Matcher;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{SearcherBuilder, Sink, SinkMatch};
use host::Host;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

/// Listing cap passed to `Host::list_files`. Reaching it is reported (`files_limited`),
/// never silently ignored like the old 5,000-file cap.
pub const FILE_LIST_LIMIT: usize = 200_000;

/// Default safety cap on collected matches (`ProjectSearchSpec::max_matches`). The panel
/// virtualizes its list, so this only bounds memory, not what is shown.
pub const MAX_MATCHES_CAP: usize = 20_000;

/// Files per chunk. A chunk is one parallel unit and one emitted batch, so this trades batch
/// latency against coordination overhead.
const CHUNK: usize = 32;

/// Worker threads per chunk.
const WORKERS: usize = 8;

/// Above this size a file counts as `skipped_large` instead of being read.
const LARGE_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// A NUL byte anywhere marks a binary file (`skipped_binary`) — the same signal ripgrep uses.
const NUL: u8 = 0;

/// What one search did. Reached through [`SearchUpdate::Done`] after the last batch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchSummary {
    pub files_listed: usize,
    pub files_searched: usize,
    pub skipped_binary: usize,
    pub skipped_large: usize,
    pub matches: usize,
    /// The match cap was reached; remaining matches were not collected.
    pub truncated: bool,
    /// The listing cap was reached; files beyond it were not searched.
    pub files_limited: bool,
}

/// Incremental results. Batches arrive strictly in path order; `Done` or `Failed` arrives last.
#[derive(Debug)]
pub enum SearchUpdate {
    Batch(Vec<FileMatch>),
    Done(SearchSummary),
    /// The listing or the pattern failed; no batches will follow.
    Failed(String),
}

/// What and where to search. Built by the panel after `SearchQuery::new` validated the
/// pattern, so an invalid pattern surfaces instantly while typing.
#[derive(Debug, Clone)]
pub struct ProjectSearchSpec {
    pub pattern: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    /// Dot-directories are excluded by default (like ripgrep); the toggle includes them.
    pub include_hidden: bool,
    pub max_matches: usize,
}

impl ProjectSearchSpec {
    pub fn new(
        pattern: impl Into<String>,
        is_regex: bool,
        case_sensitive: bool,
        include_hidden: bool,
    ) -> Self {
        Self {
            pattern: pattern.into(),
            is_regex,
            case_sensitive,
            include_hidden,
            max_matches: MAX_MATCHES_CAP,
        }
    }
}

/// Counters shared by the worker threads (`AtomicUsize` sums; the summary is built at the end).
#[derive(Default)]
struct Counters {
    searched: AtomicUsize,
    binary: AtomicUsize,
    large: AtomicUsize,
    matches: AtomicUsize,
}

/// Run a project search and emit incremental results. Blocks until done, cancelled, or the
/// receiver goes away. Call it from a background thread — never the UI thread.
///
/// `emit` returning `false` (a dropped receiver) stops the search early. `Err` means the
/// listing or the pattern failed; per-file problems are skipped and counted instead.
pub fn search_project(
    host: Arc<dyn Host>,
    root: PathBuf,
    spec: ProjectSearchSpec,
    cancel: Arc<AtomicBool>,
    emit: impl Fn(SearchUpdate) -> bool + Send + Sync + 'static,
) -> Result<()> {
    let matcher = build_matcher(&spec)?;
    let files = host
        .list_files(&root, FILE_LIST_LIMIT)
        .with_context(|| format!("could not list files under {}", root.display()))?;
    let mut summary = SearchSummary {
        files_listed: files.len(),
        files_limited: files.len() >= FILE_LIST_LIMIT,
        ..Default::default()
    };
    // Hidden files are filtered here, not in `Host::list_files`: ⌘P and the Explorer keep
    // seeing them, only search excludes them by default.
    let visible: Vec<PathBuf> = if spec.include_hidden {
        files
    } else {
        files
            .into_iter()
            .filter(|path| {
                !path
                    .strip_prefix(&root)
                    .unwrap_or(path)
                    .components()
                    .any(|component| component.as_os_str().to_string_lossy().starts_with('.'))
            })
            .collect()
    };
    if spec.pattern.is_empty() || cancel.load(Ordering::Relaxed) {
        let _ = emit(SearchUpdate::Done(summary));
        return Ok(());
    }

    let counters = Counters::default();
    for chunk in visible.chunks(CHUNK) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // One chunk = one batch. The workers run in parallel, but their results are joined
        // in path order, so the list fills top-down and never reorders mid-search.
        let batch: Vec<FileMatch> = thread::scope(|scope| {
            let workers = WORKERS.min(chunk.len());
            let per_worker = chunk.len().div_ceil(workers);
            let mut handles = Vec::new();
            let mut start = 0;
            while start < chunk.len() {
                let slice = &chunk[start..(start + per_worker).min(chunk.len())];
                handles.push(scope.spawn(|| {
                    slice
                        .iter()
                        .filter_map(|path| {
                            search_one(host.as_ref(), path, &matcher, &cancel, &counters)
                        })
                        .collect::<Vec<_>>()
                }));
                start += per_worker;
            }
            handles
                .into_iter()
                .flat_map(|handle| handle.join().unwrap_or_default())
                .collect()
        });
        if counters.matches.load(Ordering::Relaxed) >= spec.max_matches {
            summary.truncated = true;
        }
        if !batch.is_empty() && !emit(SearchUpdate::Batch(batch)) {
            // The panel dropped the receiver: it moved on to a different query or closed.
            // The cancel flag is set on that path too; stop without a Done update.
            return Ok(());
        }
        if summary.truncated {
            break;
        }
    }
    summary.files_searched = counters.searched.load(Ordering::Relaxed);
    summary.skipped_binary = counters.binary.load(Ordering::Relaxed);
    summary.skipped_large = counters.large.load(Ordering::Relaxed);
    summary.matches = counters.matches.load(Ordering::Relaxed);
    let _ = emit(SearchUpdate::Done(summary));
    Ok(())
}

/// Literal patterns are escaped, regex patterns pass through — the same rule as
/// `SearchQuery::new`, which the panel uses to surface errors instantly while typing.
fn build_matcher(spec: &ProjectSearchSpec) -> Result<grep_regex::RegexMatcher> {
    let pattern = if spec.is_regex {
        spec.pattern.clone()
    } else {
        regex::escape(&spec.pattern)
    };
    RegexMatcherBuilder::new()
        .case_insensitive(!spec.case_sensitive)
        .build(&pattern)
        .context("invalid search pattern")
}

/// Search one file. `None` when the file is skipped (binary, large, unreadable) or the search
/// was cancelled before it got here.
fn search_one(
    host: &dyn Host,
    path: &Path,
    matcher: &grep_regex::RegexMatcher,
    cancel: &AtomicBool,
    counters: &Counters,
) -> Option<FileMatch> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Size check through the seam; `len` without a read so huge files never reach memory.
    if let Ok(metadata) = host.metadata(path) {
        if metadata.is_file && metadata.len > LARGE_FILE_BYTES {
            counters.large.fetch_add(1, Ordering::Relaxed);
            return None;
        }
    }
    let Ok(content) = host.read_file(path) else {
        return None;
    };
    if content.bytes.len() as u64 > LARGE_FILE_BYTES {
        // A host may not have given us a size up front.
        counters.large.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    // UTF-16 files are searchable via their BOM: decode once (std only, no new dependency),
    // then treat the decoded bytes as the file text. Offsets in results refer to the decoded
    // text, which is also what the preview and the reveal need.
    let decoded;
    let bytes: &[u8] = match decode_utf16_bom(&content.bytes) {
        Some(text) => {
            decoded = text.into_bytes();
            &decoded
        }
        None => &content.bytes,
    };
    if bytes.contains(&NUL) {
        counters.binary.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let Ok(_) = std::str::from_utf8(bytes) else {
        // Not UTF-8 (and not UTF-16 with a BOM): skipped, like the old engine did.
        return None;
    };

    let mut searcher = SearcherBuilder::new().line_number(true).build();
    let mut sink = LineSink {
        matcher,
        cancel,
        matches: Vec::new(),
        line: None,
    };
    if searcher.search_slice(matcher, bytes, &mut sink).is_err() {
        return None;
    }
    sink.flush_line();
    if sink.matches.is_empty() {
        return None;
    }
    counters.searched.fetch_add(1, Ordering::Relaxed);
    counters
        .matches
        .fetch_add(sink.matches.len(), Ordering::Relaxed);
    Some(FileMatch {
        path: path.to_path_buf(),
        matches: std::mem::take(&mut sink.matches),
    })
}

/// Detect a UTF-16 BOM and decode the rest. `None` when there is no BOM.
fn decode_utf16_bom(bytes: &[u8]) -> Option<String> {
    let (little_endian, rest) = match bytes {
        [0xFF, 0xFE, rest @ ..] => (true, rest),
        [0xFE, 0xFF, rest @ ..] => (false, rest),
        _ => return None,
    };
    let units: Vec<u16> = rest
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// Groups the searcher's per-match reports into one [`Match`] per hit, sharing a bounded
/// line preview per line. `matched` fires per match, in order, so consecutive calls with the
/// same line belong to the same preview window.
struct LineSink<'a> {
    matcher: &'a grep_regex::RegexMatcher,
    cancel: &'a AtomicBool,
    matches: Vec<Match>,
    /// The line currently being grouped.
    line: Option<LineGroup>,
}

struct LineGroup {
    number: usize,
    absolute_start: usize,
    excerpt: String,
    excerpt_offset: usize,
    /// Hits as (start, end) within the trimmed line.
    hits: Vec<Range<usize>>,
}

impl Sink for LineSink<'_> {
    type Error = io::Error;

    fn matched(
        &mut self,
        _: &grep_searcher::Searcher,
        mat: &SinkMatch<'_>,
    ) -> Result<bool, io::Error> {
        if self.cancel.load(Ordering::Relaxed) {
            // Stop this file's search immediately; `finish` still runs.
            return Ok(false);
        }
        let Some(number) = mat.line_number().map(|number| number as usize - 1) else {
            return Ok(true);
        };
        let absolute_start = mat.absolute_byte_offset() as usize;
        // Trim the terminator (and a CR before it); the preview shows the trimmed line.
        let mut line_len = mat.bytes().len();
        if mat.bytes().last() == Some(&b'\n') {
            line_len -= 1;
            if line_len > 0 && mat.bytes()[line_len - 1] == b'\r' {
                line_len -= 1;
            }
        }
        // Match offsets are not part of `SinkMatch`; re-find them on the line like the
        // stock sinks do. Ends are clamped to the trimmed line: a negated class such as
        // `[^a]` can swallow the terminator, and that byte never belonged in a preview.
        let mut hits = Vec::new();
        let _ = self.matcher.find_iter(mat.bytes(), |found| {
            hits.push(found.start()..found.end().min(line_len));
            true
        });
        let first_start = hits.first().map(|hit| hit.start).unwrap_or(0);
        let first_end = hits.first().map(|hit| hit.end).unwrap_or(0);
        let line_text = String::from_utf8_lossy(&mat.bytes()[..line_len]).into_owned();
        let (excerpt, excerpt_offset) =
            bound_line(&line_text, first_start, first_end, PREVIEW_BYTES);
        match &mut self.line {
            Some(group) if group.number == number => group.hits.extend(hits),
            _ => {
                self.flush_line();
                self.line = Some(LineGroup {
                    number,
                    absolute_start,
                    excerpt,
                    excerpt_offset,
                    hits,
                });
            }
        }
        Ok(true)
    }
}

impl LineSink<'_> {
    fn flush_line(&mut self) {
        let Some(group) = self.line.take() else {
            return;
        };
        for hit in group.hits {
            // `column` is relative to the excerpt; hits further out than the window keep a
            // larger column and the row builder clips them. `byte_range` stays absolute
            // (decoded-text coordinates), like `search_text` produces.
            self.matches.push(Match {
                line: group.number,
                column: hit.start.saturating_sub(group.excerpt_offset),
                byte_range: (group.absolute_start + hit.start)..(group.absolute_start + hit.end),
                line_text: group.excerpt.clone(),
                line_text_offset: group.excerpt_offset,
            });
        }
    }
}

#[cfg(test)]
mod tests;
