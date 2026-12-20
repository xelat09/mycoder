//! Conflict-marker parsing and resolution.
//!
//! Git leaves `<<<<<<< ours` / `||||||| base` / `=======` / `>>>>>>> theirs`
//! markers in the working file. The resolver parses those blocks, lets the UI
//! choose a side per block, and rebuilds the merged text (which is then edited
//! freely before it is written back and staged).

/// What to keep for one conflict block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictChoice {
    Ours,
    Theirs,
    Both,
    Base,
}

impl ConflictChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ours => "Ours",
            Self::Theirs => "Theirs",
            Self::Both => "Both",
            Self::Base => "Base",
        }
    }
}

/// One `<<<<<<<` … `>>>>>>>` region of a working file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictBlock {
    /// Line index of the opening marker.
    pub start: usize,
    /// One past the closing marker.
    pub end: usize,
    pub base: Vec<String>,
    pub ours: Vec<String>,
    pub theirs: Vec<String>,
    pub ours_label: String,
    pub theirs_label: String,
    /// Whether the base section was present (`merge.conflictStyle = diff3`).
    pub has_base: bool,
}

/// Parse every conflict block. Malformed/unterminated blocks are ignored
/// (the file stays editable as-is).
pub fn parse_blocks(text: &str) -> Vec<ConflictBlock> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if !lines[index].starts_with("<<<<<<<") {
            index += 1;
            continue;
        }
        let start = index;
        let ours_label = lines[index].trim_start_matches('<').trim().to_string();
        index += 1;
        let (mut ours, mut base, mut theirs) = (Vec::new(), Vec::new(), Vec::new());
        let (mut in_base, mut in_theirs) = (false, false);
        let mut closed = false;
        while index < lines.len() {
            let line = lines[index];
            if line.starts_with("|||||||") && !in_theirs {
                in_base = true;
            } else if line.starts_with("=======") && !in_theirs {
                in_theirs = true;
            } else if line.starts_with(">>>>>>>") {
                closed = true;
                break;
            } else if in_theirs {
                theirs.push(line.to_string());
            } else if in_base {
                base.push(line.to_string());
            } else {
                ours.push(line.to_string());
            }
            index += 1;
        }
        if !closed {
            break;
        }
        let theirs_label = lines[index].trim_start_matches('>').trim().to_string();
        index += 1;
        let has_base = !base.is_empty();
        blocks.push(ConflictBlock {
            start,
            end: index,
            base,
            ours,
            theirs,
            ours_label,
            theirs_label,
            has_base,
        });
    }
    blocks
}

/// Rebuild the merged text: untouched lines plus the chosen side of each block.
/// The result is the starting point of the editable merged buffer.
pub fn resolve(text: &str, blocks: &[ConflictBlock], choices: &[ConflictChoice]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut output = String::new();
    let mut cursor = 0;
    for (index, block) in blocks.iter().enumerate() {
        for line in &lines[cursor.min(lines.len())..block.start.min(lines.len())] {
            output.push_str(line);
            output.push('\n');
        }
        let choice = choices.get(index).copied().unwrap_or(ConflictChoice::Ours);
        let mut push = |side: &[String]| {
            for line in side {
                output.push_str(line);
                output.push('\n');
            }
        };
        match choice {
            ConflictChoice::Ours => push(&block.ours),
            ConflictChoice::Theirs => push(&block.theirs),
            ConflictChoice::Both => {
                push(&block.ours);
                push(&block.theirs);
            }
            ConflictChoice::Base => push(&block.base),
        }
        cursor = block.end;
    }
    for line in &lines[cursor.min(lines.len())..] {
        output.push_str(line);
        output.push('\n');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKING: &str = "before\n<<<<<<< HEAD\nours one\nours two\n||||||| base\nbase one\n=======\ntheirs one\n>>>>>>> feature\nafter\n";

    #[test]
    fn parses_diff3_blocks() {
        let blocks = parse_blocks(WORKING);
        assert_eq!(blocks.len(), 1);
        let block = &blocks[0];
        assert_eq!(block.ours, vec!["ours one", "ours two"]);
        assert_eq!(block.base, vec!["base one"]);
        assert_eq!(block.theirs, vec!["theirs one"]);
        assert_eq!(block.ours_label, "HEAD");
        assert_eq!(block.theirs_label, "feature");
        assert!(block.has_base);
        assert_eq!((block.start, block.end), (1, 9));
    }

    #[test]
    fn resolves_each_choice() {
        let blocks = parse_blocks(WORKING);
        for (choice, expected) in [
            (ConflictChoice::Ours, "before\nours one\nours two\nafter\n"),
            (ConflictChoice::Theirs, "before\ntheirs one\nafter\n"),
            (
                ConflictChoice::Both,
                "before\nours one\nours two\ntheirs one\nafter\n",
            ),
            (ConflictChoice::Base, "before\nbase one\nafter\n"),
        ] {
            assert_eq!(resolve(WORKING, &blocks, &[choice]), expected, "{choice:?}");
        }
    }

    #[test]
    fn multiple_blocks_and_missing_base() {
        let text =
            "<<<<<<< a\nx\n=======\ny\n>>>>>>> b\nmiddle\n<<<<<<< c\np\n=======\nq\n>>>>>>> d\n";
        let blocks = parse_blocks(text);
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|block| !block.has_base));
        let resolved = resolve(
            text,
            &blocks,
            &[ConflictChoice::Theirs, ConflictChoice::Ours],
        );
        assert_eq!(resolved, "y\nmiddle\np\n");
    }

    #[test]
    fn unterminated_marker_is_ignored() {
        let blocks = parse_blocks("<<<<<<< a\nx\n=======\ny\n");
        assert!(blocks.is_empty());
    }

    /// End to end: markers parsed, resolved text written, file staged → no
    /// unmerged entries are left (skipped without git).
    #[test]
    fn resolving_then_staging_clears_the_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q", "-b", "main"]) {
            return; // no git in this environment
        }
        assert!(git(&["config", "merge.conflictStyle", "diff3"]));
        std::fs::write(root.join("app.txt"), "one\nshared\nthree\n").unwrap();
        assert!(git(&["add", "-A"]) && git(&["commit", "-qm", "base"]));
        assert!(git(&["switch", "-qc", "feature"]));
        std::fs::write(root.join("app.txt"), "one\ntheirs\nthree\n").unwrap();
        assert!(git(&["commit", "-qam", "theirs"]));
        assert!(git(&["switch", "-q", "main"]));
        std::fs::write(root.join("app.txt"), "one\nours\nthree\n").unwrap();
        assert!(git(&["commit", "-qam", "ours"]));
        let _ = git(&["merge", "feature"]); // conflicts, exit code 1

        let path = root.join("app.txt");
        let working = std::fs::read_to_string(&path).unwrap();
        let blocks = parse_blocks(&working);
        assert_eq!(blocks.len(), 1);
        let resolved = resolve(&working, &blocks, &[ConflictChoice::Theirs; 1]);
        std::fs::write(&path, resolved).unwrap();
        let host = host::LocalHost::shared();
        crate::ops::stage(host.as_ref(), root, std::slice::from_ref(&path)).unwrap();

        let status = std::process::Command::new("git")
            .current_dir(root)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        let status = String::from_utf8_lossy(&status.stdout);
        assert!(
            !status.lines().any(|line| line.starts_with("UU")),
            "{status}"
        );
    }
}
