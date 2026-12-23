//! Commit graph reading and lane layout.

use super::command::run_git;
use host::{Host, LocalHost};
use std::path::Path;

// ── Git graph (M8: commit graph; color conveys direction = lane colors on the palette) ──

/// One row of the git graph (log entry + assigned lanes). Rendered railway-style: lines are drawn as rectangles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphCommit {
    pub short_hash: String,
    pub summary: String,
    /// Ref labels (`HEAD -> main`, `origin/main`, tags, etc.).
    pub refs: Vec<String>,
    /// Commit time as a unix timestamp in **seconds** (0 when unknown) → relative "2h ago" labels.
    pub time_unix_secs: i64,
    /// Lane the commit dot sits in.
    pub dot_lane: usize,
    /// Lanes of vertical lines extending into the top half (lines descending from the row above).
    pub lanes_in: Vec<usize>,
    /// Lanes of vertical lines extending into the bottom half (lines descending to the row below).
    pub lanes_out: Vec<usize>,
    /// Lanes connected horizontally to the dot (`dot_lane`) (branch = second parent / merge = converging child).
    pub connectors: Vec<usize>,
}

/// Raw commit before log analysis (parents, summary, refs). Input to lane assignment.
struct RawCommit {
    hash: String,
    parents: Vec<String>,
    summary: String,
    refs: Vec<String>,
    time_unix_secs: i64,
}

/// Return the commit graph for the last `limit` commits (`git log` → lane assignment). Empty outside a repo.
pub fn git_log_graph(dir: &Path, limit: usize) -> Vec<GraphCommit> {
    git_log_graph_on(&LocalHost, dir, limit)
}

pub fn git_log_graph_on(host: &dyn Host, dir: &Path, limit: usize) -> Vec<GraphCommit> {
    let count = format!("-n{limit}");
    let output = run_git(
        host,
        dir,
        [
            "--no-optional-locks",
            "log",
            count.as_str(),
            // topo order guarantees "children always before parents" (a lane-assumption) = same order as git log --graph.
            "--topo-order",
            // %h=short hash %p=short parents %s=summary %D=ref names %ct=committer time (unix secs).
            // 0x1f separated, one line per commit.
            "--pretty=format:%h%x1f%p%x1f%s%x1f%D%x1f%ct",
        ],
    );
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut raws = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let hash = match parts.next() {
            Some(hash) if !hash.is_empty() => hash.to_string(),
            _ => continue,
        };
        let parents = parts
            .next()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let summary = parts.next().unwrap_or("").to_string();
        let refs = parts
            .next()
            .unwrap_or("")
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect();
        let time_unix_secs = parts
            .next()
            .and_then(|time| time.trim().parse::<i64>().ok())
            .unwrap_or(0);
        raws.push(RawCommit {
            hash,
            parents,
            summary,
            refs,
            time_unix_secs,
        });
    }
    layout_graph(&raws)
}

/// Lane assignment (vertical lanes like git log --graph + branch/merge connectors). Pure function for tests.
fn layout_graph(raws: &[RawCommit]) -> Vec<GraphCommit> {
    // lanes[l] = commit hash that lane is waiting to draw next (empty if none).
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut result = Vec::with_capacity(raws.len());

    for raw in raws {
        let lanes_in = occupied_lanes(&lanes);

        // Dot lane: the lane waiting for this commit; if none, a free lane (= branch tip).
        let dot_lane = match lanes
            .iter()
            .position(|lane| lane.as_deref() == Some(raw.hash.as_str()))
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

        // Fold other lanes waiting for the same hash into dot_lane (multiple children converging).
        for (index, lane) in lanes.iter_mut().enumerate() {
            if index != dot_lane && lane.as_deref() == Some(raw.hash.as_str()) {
                *lane = None;
                connectors.push(index);
            }
        }

        // First parent continues in the same lane; no parent means a root (free the lane).
        match raw.parents.first() {
            Some(first) => lanes[dot_lane] = Some(first.clone()),
            None => lanes[dot_lane] = None,
        }
        // Second and later parents go to other lanes (reuse one already waiting, else a free lane, else create one).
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

        // Collapse trailing empty lanes (tighten width; keep interior empty lanes to preserve positions).
        while lanes.last() == Some(&None) {
            lanes.pop();
        }

        let lanes_out = occupied_lanes(&lanes);

        result.push(GraphCommit {
            short_hash: raw.hash.clone(),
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

/// Lanes that hold a pending commit at this row (the vertical lines to draw).
fn occupied_lanes(lanes: &[Option<String>]) -> Vec<usize> {
    lanes
        .iter()
        .enumerate()
        .filter_map(|(index, lane)| lane.as_ref().map(|_| index))
        .collect()
}

#[cfg(test)]
mod tests;
