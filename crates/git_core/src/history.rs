//! Commit history: `git log` parsing, graph lane layout, and per-commit detail.
//!
//! Reads are deliberately split: the graph list is cheap and always needed, while
//! the changed-file list and patches are loaded only for the selected commit.

use crate::command::{self, run, run_cancellable, stdout_text};
use crate::types::{CommitDetail, CommitFile, GraphCommit, RebaseCommit, StatusKind};
use anyhow::Result;
use host::Host;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const FIELD: char = '\u{1f}';
/// `%H` full oid, `%h` short oid, `%p` parents, `%s` subject, `%D` ref names, `%ct` commit time.
const LOG_FORMAT: &str = "--pretty=format:%H%x1f%h%x1f%p%x1f%s%x1f%D%x1f%ct";

/// Read the last `limit` commits in topological order with lane assignment.
pub fn log(host: &dyn Host, dir: &Path, limit: usize) -> Result<Vec<GraphCommit>> {
    log_for(host, dir, limit, None)
}

/// Log of one revision (branch / tag / commit), or HEAD when `None`.
pub fn log_for(
    host: &dyn Host,
    dir: &Path,
    limit: usize,
    revision: Option<&str>,
) -> Result<Vec<GraphCommit>> {
    let args = log_args(limit, revision);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run(host, dir, &refs)?;
    if !output.success() {
        // An empty repository has no commits: that is an empty list, not an error.
        return Ok(Vec::new());
    }
    Ok(parse_log(&stdout_text(&output)))
}

/// Cancellable log read for superseded UI requests.
pub fn log_cancellable(
    host: &dyn Host,
    dir: &Path,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Option<Vec<GraphCommit>>> {
    log_for_cancellable(host, dir, limit, None, cancel)
}

/// Cancellable variant of [`log_for`].
pub fn log_for_cancellable(
    host: &dyn Host,
    dir: &Path,
    limit: usize,
    revision: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Option<Vec<GraphCommit>>> {
    let args = log_args(limit, revision);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(output) = run_cancellable(host, dir, &refs, cancel)? else {
        return Ok(None);
    };
    if !output.success() {
        return Ok(Some(Vec::new()));
    }
    Ok(Some(parse_log(&stdout_text(&output))))
}

fn log_args(limit: usize, revision: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--no-optional-locks".to_string(),
        "log".to_string(),
        format!("-n{limit}"),
        "--topo-order".to_string(),
        LOG_FORMAT.to_string(),
    ];
    // Never forward option-looking text as a revision.
    if let Some(revision) = revision.filter(|rev| !rev.is_empty() && !rev.starts_with('-')) {
        args.push(revision.to_string());
        args.push("--".to_string());
    }
    args
}

struct RawCommit {
    oid: String,
    short: String,
    parents: Vec<String>,
    summary: String,
    refs: Vec<String>,
    time_unix_secs: i64,
}

fn parse_log(text: &str) -> Vec<GraphCommit> {
    let raws: Vec<RawCommit> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(FIELD);
            let oid = parts.next().filter(|oid| !oid.is_empty())?.to_string();
            let short = parts.next().unwrap_or_default().to_string();
            let parents = parts
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let summary = parts.next().unwrap_or_default().to_string();
            let refs = parts
                .next()
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|reference| !reference.is_empty())
                .map(str::to_string)
                .collect();
            let time_unix_secs = parts
                .next()
                .and_then(|time| time.trim().parse().ok())
                .unwrap_or(0);
            Some(RawCommit {
                oid,
                short,
                parents,
                summary,
                refs,
                time_unix_secs,
            })
        })
        .collect();
    layout_graph(&raws)
}

/// Lane assignment for a topo-ordered history. Pure function, unit tested.
///
/// `lanes[l]` holds the commit hash that lane `l` is waiting to draw next. A commit
/// takes the lane waiting for it (or a free lane, or a new one), first parent
/// continues there, later parents branch into other lanes, and merge children
/// converging on the same commit are folded back with a connector.
fn layout_graph(raws: &[RawCommit]) -> Vec<GraphCommit> {
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut result = Vec::with_capacity(raws.len());

    for raw in raws {
        let lanes_in: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter_map(|(index, lane)| lane.as_ref().map(|_| index))
            .collect();

        let dot_lane = match lanes
            .iter()
            .position(|lane| lane.as_deref() == Some(raw.oid.as_str()))
        {
            Some(lane) => lane,
            None => match lanes.iter().position(Option::is_none) {
                Some(lane) => lane,
                None => {
                    lanes.push(None);
                    lanes.len() - 1
                }
            },
        };

        let mut connectors = Vec::new();
        for (index, lane) in lanes.iter_mut().enumerate() {
            if index != dot_lane && lane.as_deref() == Some(raw.oid.as_str()) {
                *lane = None;
                connectors.push(index);
            }
        }

        match raw.parents.first() {
            Some(first) => lanes[dot_lane] = Some(first.clone()),
            None => lanes[dot_lane] = None,
        }
        for parent in raw.parents.iter().skip(1) {
            let target = lanes
                .iter()
                .position(|lane| lane.as_deref() == Some(parent.as_str()))
                .or_else(|| lanes.iter().position(Option::is_none))
                .unwrap_or_else(|| {
                    lanes.push(None);
                    lanes.len() - 1
                });
            lanes[target] = Some(parent.clone());
            connectors.push(target);
        }

        while lanes.last() == Some(&None) {
            lanes.pop();
        }

        let lanes_out: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter_map(|(index, lane)| lane.as_ref().map(|_| index))
            .collect();

        result.push(GraphCommit {
            oid: raw.oid.clone(),
            short_hash: raw.short.clone(),
            summary: raw.summary.clone(),
            refs: raw.refs.clone(),
            time_unix_secs: raw.time_unix_secs,
            dot_lane,
            lanes_in,
            lanes_out,
            connectors,
        });
    }
    result
}

/// Commits `upstream..HEAD` in the order the interactive rebase todo wants
/// (oldest first). Refuses merge commits: the generated todo would flatten them
/// silently, which is worse than an explicit error.
pub fn rebase_candidates(host: &dyn Host, dir: &Path, upstream: &str) -> Result<Vec<RebaseCommit>> {
    if upstream.is_empty() || upstream.starts_with('-') {
        anyhow::bail!("invalid upstream");
    }
    let range = format!("{upstream}..HEAD");
    let count = |extra: &[&str]| -> usize {
        let mut args = vec!["rev-list", "--count"];
        args.extend(extra);
        args.push(range.as_str());
        run(host, dir, &args)
            .ok()
            .filter(|output| output.success())
            .and_then(|output| stdout_text(&output).trim().parse().ok())
            .unwrap_or(0)
    };
    let total = count(&[]);
    let linear = count(&["--no-merges"]);
    if total != linear {
        anyhow::bail!("interactive rebase does not flatten merge commits");
    }
    let output = run(
        host,
        dir,
        &[
            "--no-optional-locks",
            "log",
            "--reverse",
            "--no-merges",
            "--pretty=format:%H%x1f%h%x1f%s",
            range.as_str(),
        ],
    )?;
    if !output.success() {
        anyhow::bail!("could not read the commits to rebase");
    }
    Ok(stdout_text(&output)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\u{1f}');
            Some(RebaseCommit {
                oid: fields.next()?.to_string(),
                short: fields.next()?.to_string(),
                summary: fields.next().unwrap_or_default().to_string(),
            })
        })
        .collect())
}

/// Commits that touched one path (`--follow`, newest first). Feeds the file
/// history pane in the Git workspace.
pub fn file_log(
    host: &dyn Host,
    dir: &Path,
    path: &Path,
    limit: usize,
) -> Result<Vec<GraphCommit>> {
    let count = format!("-n{limit}");
    let path = path.to_string_lossy();
    let output = run(
        host,
        dir,
        &[
            "--no-optional-locks",
            "log",
            count.as_str(),
            "--follow",
            "--topo-order",
            LOG_FORMAT,
            "--",
            path.as_ref(),
        ],
    )?;
    if !output.success() {
        return Ok(Vec::new());
    }
    Ok(parse_log(&stdout_text(&output)))
}

/// Header + changed-file list for one commit.
pub fn detail(host: &dyn Host, dir: &Path, oid: &str) -> Result<Option<CommitDetail>> {
    if oid.is_empty() || oid.starts_with('-') {
        return Ok(None);
    }
    let format = "--pretty=format:%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%ct%x1f%D%x1f%s%x1f%b";
    let output = run(host, dir, &["show", "-s", format, oid, "--"])?;
    if !output.success() {
        return Ok(None);
    }
    let text = stdout_text(&output);
    let mut parts = text.split(FIELD);
    let mut detail = CommitDetail {
        oid: parts.next().unwrap_or_default().to_string(),
        short_oid: parts.next().unwrap_or_default().to_string(),
        parents: parts
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        author: parts.next().unwrap_or_default().to_string(),
        email: parts.next().unwrap_or_default().to_string(),
        time_unix_secs: parts
            .next()
            .and_then(|time| time.trim().parse().ok())
            .unwrap_or(0),
        refs: parts
            .next()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|reference| !reference.is_empty())
            .map(str::to_string)
            .collect(),
        summary: parts.next().unwrap_or_default().to_string(),
        body: parts.next().unwrap_or_default().trim().to_string(),
        files: Vec::new(),
    };
    detail.files = changed_files(host, dir, oid)?;
    Ok(Some(detail))
}

/// Files changed by a commit, with line counts.
pub fn changed_files(host: &dyn Host, dir: &Path, oid: &str) -> Result<Vec<CommitFile>> {
    let counts = run(
        host,
        dir,
        &[
            "show",
            "--format=",
            "--numstat",
            "--no-renames",
            "-z",
            oid,
            "--",
        ],
    )?;
    let kinds = run(
        host,
        dir,
        &[
            "show",
            "--format=",
            "--name-status",
            "--no-renames",
            "-z",
            oid,
            "--",
        ],
    )?;
    let counts = if counts.success() {
        parse_numstat(&counts.stdout)
    } else {
        Vec::new()
    };
    let kinds = if kinds.success() {
        parse_name_status(&kinds.stdout)
    } else {
        Vec::new()
    };
    let mut files: Vec<CommitFile> = kinds
        .into_iter()
        .map(|(kind, path)| {
            let (added, deleted) = counts
                .iter()
                .find(|(_, _, candidate)| candidate == &path)
                .map_or((0, 0), |(added, deleted, _)| (*added, *deleted));
            CommitFile {
                path,
                kind,
                added,
                deleted,
            }
        })
        .collect();
    // A binary rename with no content change can be missing from --name-status;
    // keep any count-only rows too rather than dropping changed files.
    for (added, deleted, path) in counts {
        if !files.iter().any(|file| file.path == path) {
            files.push(CommitFile {
                path,
                kind: StatusKind::Modified,
                added,
                deleted,
            });
        }
    }
    Ok(files)
}

/// `--numstat -z` rows: `<added>\t<deleted>\t<path>\0`. Binary files are `-` (held as 0).
pub fn parse_numstat(bytes: &[u8]) -> Vec<(usize, usize, PathBuf)> {
    let mut rows = Vec::new();
    for entry in bytes.split(|byte| *byte == 0) {
        let entry = String::from_utf8_lossy(entry);
        let mut fields = entry.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        rows.push((
            added.parse().unwrap_or(0),
            deleted.parse().unwrap_or(0),
            PathBuf::from(path),
        ));
    }
    rows
}

/// `--name-status -z` rows: `<letter>\0<path>\0` (a `<letter>\t<path>` chunk is tolerated too).
pub fn parse_name_status(bytes: &[u8]) -> Vec<(StatusKind, PathBuf)> {
    let mut rows = Vec::new();
    // With `-z` this is `M\0path\0`; tolerate a `M\tpath` chunk as well.
    let mut fields = bytes.split(|byte| *byte == 0);
    while let Some(letter) = fields.next() {
        if letter.is_empty() {
            continue;
        }
        let mut letter = letter;
        let mut path = None;
        if let Some(tab) = letter.iter().position(|byte| *byte == b'\t') {
            path = Some(PathBuf::from(
                String::from_utf8_lossy(&letter[tab + 1..]).into_owned(),
            ));
            letter = &letter[..tab];
        }
        let Some(path) = path.or_else(|| {
            fields
                .next()
                .map(|raw| PathBuf::from(String::from_utf8_lossy(raw).into_owned()))
        }) else {
            break;
        };
        let kind = match letter.first() {
            Some(b'A') => StatusKind::Added,
            Some(b'D') => StatusKind::Deleted,
            Some(b'U') => StatusKind::Conflicted,
            _ => StatusKind::Modified,
        };
        rows.push((kind, path));
    }
    rows
}

/// Full patch of a commit (no color, no external diff).
pub fn commit_patch(host: &dyn Host, dir: &Path, oid: &str) -> Result<String> {
    let output = run(
        host,
        dir,
        &[
            "--no-optional-locks",
            "show",
            "--format=",
            "--patch",
            "--unified=8",
            "--no-color",
            "--no-ext-diff",
            oid,
            "--",
        ],
    )?;
    command::ensure_success(&output, "git show failed")?;
    Ok(stdout_text(&output))
}

/// Patch of one file inside a commit.
pub fn commit_file_patch(host: &dyn Host, dir: &Path, oid: &str, path: &Path) -> Result<String> {
    let path = path.to_string_lossy();
    let output = run(
        host,
        dir,
        &[
            "--no-optional-locks",
            "show",
            "--format=",
            "--patch",
            "--unified=8",
            "--no-color",
            "--no-ext-diff",
            oid,
            "--",
            path.as_ref(),
        ],
    )?;
    command::ensure_success(&output, "git show failed")?;
    Ok(stdout_text(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(oid: &str, parents: &[&str]) -> RawCommit {
        RawCommit {
            oid: oid.to_string(),
            short: oid[..4.min(oid.len())].to_string(),
            parents: parents.iter().map(|parent| parent.to_string()).collect(),
            summary: oid.to_string(),
            refs: Vec::new(),
            time_unix_secs: 0,
        }
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let graph = layout_graph(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert!(graph.iter().all(|row| row.dot_lane == 0));
        assert_eq!(graph[0].lanes_out, vec![0]);
        assert_eq!(graph[2].lanes_out, Vec::<usize>::new());
    }

    #[test]
    fn merge_splits_and_folds_lanes() {
        // m merges a and b; both parents get lanes, then a and b each take theirs.
        let graph = layout_graph(&[
            commit("m", &["a", "b"]),
            commit("a", &["r"]),
            commit("b", &["r"]),
            commit("r", &[]),
        ]);
        assert_eq!(graph[0].dot_lane, 0);
        assert_eq!(graph[0].lanes_out, vec![0, 1]);
        // r is waited for by two lanes: the second folds into the first with a connector.
        let root = &graph[3];
        assert_eq!(root.dot_lane, 0);
        assert_eq!(root.connectors, vec![1]);
    }

    #[test]
    fn parses_log_fields() {
        let line = format!(
            "abc123{field}abc{field}def456{field}fix the thing{field}HEAD -> main, origin/main{field}1700000000",
            field = FIELD
        );
        let graph = parse_log(&line);
        assert_eq!(graph.len(), 1);
        assert_eq!(graph[0].oid, "abc123");
        assert_eq!(graph[0].short_hash, "abc");
        assert_eq!(graph[0].summary, "fix the thing");
        assert_eq!(graph[0].refs, vec!["HEAD -> main", "origin/main"]);
        assert_eq!(graph[0].time_unix_secs, 1_700_000_000);
    }

    #[test]
    fn parses_numstat_and_name_status() {
        let counts = parse_numstat(b"12\t3\tsrc/a.rs\0-\t-\timage.png\0");
        assert_eq!(counts[0], (12, 3, PathBuf::from("src/a.rs")));
        assert_eq!(counts[1], (0, 0, PathBuf::from("image.png")));

        let kinds = parse_name_status(b"M\0src/a.rs\0A\0new.rs\0");
        assert_eq!(kinds[0], (StatusKind::Modified, PathBuf::from("src/a.rs")));
        assert_eq!(kinds[1], (StatusKind::Added, PathBuf::from("new.rs")));
    }
}
