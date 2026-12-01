//! links — find "path-like tokens" and URLs in text (GPUI-independent, pure text).
//!
//! Two consumers. **Both pick up the same candidates; each view decides whether to link them**:
//! - `terminal_view`: cargo/rustc/grep `path:line(:col)` (only those with line numbers become links) and URLs
//! - `agent_panel`: agent response bodies (only those **resolving to a real file** in the project index become links)
//!
//! ## Why not decide by shape alone (2026-09-16, measured on a real 2,734-turn thread)
//!
//! Collecting every `name.extension`-like token from real agent output yields 3,939 candidates, of which
//! **only 421 are real paths**. The rest are fragments of version numbers, domains and URLs such as
//! `0.5` / `1.5` / `v0.1.17` / `Apache-2.0` / `crates.io` / `//127.0.0.1:8000`, and
//! underlining all of them would make the text unreadable.
//!
//! So this layer only **checks shape** (`looks_like_path`) and leaves existence checks to callers.
//! Rejected at the shape stage: extensions made only of digits (= version numbers) and tokens containing no letters.
//!
//! ## Scheme-less local URLs (2026-09-26)
//!
//! Dev servers often print their listen address **without a scheme**, e.g. `localhost:3000` / `127.0.0.1:5173` / `[::1]:8080`.
//! Reading these as `path:line` (`localhost` + line 3000) made them
//! look unlike paths, so they were discarded and never linked. **Only when the host is local (`localhost` /
//! IPv4 / `[IPv6]`) and a port is present** do we pick them up as URLs with `http://` added.
//! `127.0.0.1` without a port is indistinguishable from a version number, so it is skipped.

use std::ops::Range;

/// A link destination.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LinkTarget {
    /// `http(s)://…`. Opened in the OS default browser.
    Url(String),
    /// A path. `line`/`column` are **1-based** (kept as displayed; the opener converts to 0-based).
    Path {
        path: String,
        line: Option<u32>,
        column: Option<u32>,
    },
}

/// One link in the body text. `range` is a **byte range** of the text (same units as `StyledText` highlights).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TextLink {
    pub range: Range<usize>,
    pub target: LinkTarget,
}

/// Characters that may form a path (ASCII only = 1 byte, so a token ends where non-ASCII text begins).
fn is_path_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '/' | '~' | '-' | '+')
}

/// Characters that end a URL (closing brackets, quotes, Japanese punctuation and quotes).
fn ends_url(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '"' | '\''
                | '`'
                | '<'
                | '>'
                | ')'
                | ']'
                | '}'
                | '、'
                | '。'
                | '，'
                | '．'
                | '「'
                | '」'
                | '『'
                | '』'
                | '（'
                | '）'
                | '　'
        )
}

/// Do not include trailing punctuation in a link (the `.` in `settings.json.` or the `,` in `…rs:42,`).
fn trim_trailing_punctuation(token: &str) -> &str {
    token.trim_end_matches(['.', ',', ';', ':', '!', '?'])
}

/// Byte length of an IPv6 literal starting with `[` (`[::1]` / `[fe80::1%en0]`). None if the shape is wrong.
/// Since `]` is a URL terminator, consume the brackets in the host part here first.
fn ipv6_literal_length(text: &str) -> Option<usize> {
    let inner = text.strip_prefix('[')?;
    let close = inner.find(']')?;
    // After `%` comes a zone ID (alphanumeric, e.g. `en0`).
    let (address, zone) = inner[..close]
        .split_once('%')
        .unwrap_or((&inner[..close], ""));
    let well_formed = address.contains(':')
        && address
            .chars()
            .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'))
        && zone
            .chars()
            .all(|character| character.is_ascii_alphanumeric());
    well_formed.then_some(close + 2)
}

/// Byte length of a URL starting with `http(s)://` (trailing punctuation is stripped later).
fn url_length(text: &str) -> usize {
    let mut length = text.find("://").map_or(0, |offset| offset + "://".len());
    if let Some(literal) = ipv6_literal_length(&text[length..]) {
        length += literal;
    }
    length
        + text[length..]
            .char_indices()
            .find(|(_, character)| ends_url(*character))
            .map_or(text.len() - length, |(offset, _)| offset)
}

/// Byte length of a decimal IPv4 (`127.0.0.1`). None unless there are 4 octets, each 0–255.
fn ipv4_length(text: &str) -> Option<usize> {
    let mut length = 0;
    for part in 0..4 {
        if part > 0 {
            if !text[length..].starts_with('.') {
                return None;
            }
            length += 1;
        }
        let digits = text[length..]
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0 || digits > 3 || text[length..length + digits].parse::<u8>().is_err() {
            return None;
        }
        length += digits;
    }
    Some(length)
}

/// Byte length of a scheme-less local URL (`localhost:3000/path` / `127.0.0.1:5173` / `[::1]:8080`).
/// A port is required (without one it is indistinguishable from a version number or word). Exclude trailing punctuation.
fn local_url_length(text: &str) -> Option<usize> {
    let host = if text.starts_with("localhost") {
        "localhost".len()
    } else if text.starts_with('[') {
        ipv6_literal_length(text)?
    } else {
        ipv4_length(text)?
    };
    let rest = text[host..].strip_prefix(':')?;
    let port_digits = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if port_digits == 0 || rest[..port_digits].parse::<u16>().is_err() {
        return None;
    }
    let mut length = host + 1 + port_digits;
    // An alphanumeric immediately after the port means a different word (`localhost:3000abc`).
    let next = text[length..].chars().next();
    if next.is_some_and(|character| character.is_ascii_alphanumeric() || character == '_') {
        return None;
    }
    if next == Some('/') {
        length += text[length..]
            .char_indices()
            .find(|(_, character)| ends_url(*character))
            .map_or(text.len() - length, |(offset, _)| offset);
    }
    Some(trim_trailing_punctuation(&text[..length]).len())
}

/// Filter bare tokens without directories by whether they look like a file name.
///
/// Keep: `agent_panel.rs` / `Cargo.toml` / `.gitignore` / `docs/ROADMAP.md` (anything with `/`)
/// Drop: `0.5` / `1.5` / `v0.1.17` / `Apache-2.0` (digit-only extension) / `README` (no extension)
fn looks_like_path(token: &str) -> bool {
    if token.is_empty()
        || !token
            .chars()
            .any(|character| character.is_ascii_alphabetic())
    {
        return false;
    }
    if token.contains('/') {
        return true;
    }
    let Some((_stem, extension)) = token.rsplit_once('.') else {
        return false;
    };
    // An extension must start with a letter and contain only alphanumerics. This drops version numbers and
    // durations like `1.5s` / `v0.1.17` / `Apache-2.0` (cost: digit-leading extensions such as `.7z` are missed).
    let starts_with_letter = extension
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic());
    if !starts_with_letter
        || !extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        return false;
    }
    // At this point it has the `name.extension` shape. Also allow dotfiles such as `.gitignore` / `.env`.
    true
}

/// Byte length of a Windows drive prefix (`C:\\…` / `C:/…`). 0 if absent.
/// Used to exclude it from position (`:line:column`) parsing.
fn drive_prefix_length(token: &str) -> usize {
    let bytes = token.as_bytes();
    let looks_drive = bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/');
    if looks_drive {
        2
    } else {
        0
    }
}

/// Split `path:line:column` (also used for markdown link destinations).
/// **Detach the drive letter first** — applying a plain `rsplitn(3, ':')` to `C:\Users\…\ROADMAP.md:157`
/// consumes the leading `C`, so it misses the `path:line` branch and loses the line number (2026-09-18, Windows CI).
fn split_position(token: &str) -> (&str, Option<u32>, Option<u32>) {
    let drive = drive_prefix_length(token);
    let (path, line, column) = split_position_after_drive(&token[drive..]);
    (&token[..drive + path.len()], line, column)
}

/// Split the part after the drive prefix. The returned path must be a prefix of the input (rejoined above).
fn split_position_after_drive(token: &str) -> (&str, Option<u32>, Option<u32>) {
    let mut parts = token.rsplitn(3, ':');
    let (last, middle, head) = (parts.next(), parts.next(), parts.next());
    match (head, middle, last) {
        // `path:line:column`
        (Some(path), Some(line), Some(column))
            if !line.is_empty()
                && line.chars().all(|character| character.is_ascii_digit())
                && !column.is_empty()
                && column.chars().all(|character| character.is_ascii_digit()) =>
        {
            (path, line.parse().ok(), column.parse().ok())
        }
        // `path:line`
        (None, Some(path), Some(line))
            if !line.is_empty() && line.chars().all(|character| character.is_ascii_digit()) =>
        {
            (path, line.parse().ok(), None)
        }
        _ => (token, None, None),
    }
}

/// Interpret a markdown link destination (the `dest` in `[text](dest)`).
/// Treat `http(s)` as a URL and everything else as `path(:line(:col))` (`mailto:` etc. are out of scope = None).
pub fn parse_target(destination: &str) -> Option<LinkTarget> {
    let destination = destination.trim();
    if destination.is_empty() {
        return None;
    }
    if destination.starts_with("http://") || destination.starts_with("https://") {
        return Some(LinkTarget::Url(destination.to_string()));
    }
    if local_url_length(destination) == Some(destination.len()) {
        return Some(LinkTarget::Url(format!("http://{destination}")));
    }
    let destination = destination.strip_prefix("file://").unwrap_or(destination);
    if destination.starts_with('#') || destination.contains("://") {
        return None; // heading anchor or unsupported scheme
    }
    // Reject schemes such as `mailto:`. Allow `path:42` (line numbers) and Windows drive letters `C:/…`.
    if let Some((scheme, rest)) = destination.split_once(':') {
        let scheme_like = scheme.len() >= 2
            && scheme
                .chars()
                .all(|character| character.is_ascii_alphabetic());
        let looks_positional = rest
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_digit());
        if scheme_like && !looks_positional && !rest.starts_with('/') {
            return None;
        }
    }
    let (path, line, column) = split_position(destination);
    if path.is_empty() {
        return None;
    }
    Some(LinkTarget::Path {
        path: path.to_string(),
        line,
        column,
    })
}

/// Pick URLs and `path(:line(:col))` from body text. Ranges are bytes, in display order (from the start).
pub fn find_links(text: &str) -> Vec<TextLink> {
    let mut links = Vec::new();
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        let Some(character) = rest.chars().next() else {
            break;
        };
        if rest.starts_with("http://") || rest.starts_with("https://") {
            let raw = &rest[..url_length(rest)];
            let url = trim_trailing_punctuation(raw);
            // Do not pick up a bare scheme (`https://`).
            if url.len() > "https://".len() {
                links.push(TextLink {
                    range: index..index + url.len(),
                    target: LinkTarget::Url(url.to_string()),
                });
                index += raw.len().max(1);
                continue;
            }
        }
        // Only look for scheme-less local URLs at a word start (do not pick up a fragment of `mylocalhost:3000`).
        let at_word_start = text[..index]
            .chars()
            .next_back()
            .is_none_or(|previous| !is_path_char(previous));
        if at_word_start {
            if let Some(length) = local_url_length(rest) {
                links.push(TextLink {
                    range: index..index + length,
                    target: LinkTarget::Url(format!("http://{}", &rest[..length])),
                });
                index += length;
                continue;
            }
        }
        if !is_path_char(character) {
            index += character.len_utf8();
            continue;
        }
        let start = index;
        let mut end = index;
        while let Some(next) = text[end..].chars().next() {
            if is_path_char(next) {
                end += next.len_utf8();
            } else {
                break;
            }
        }
        index = end;
        let mut token_end = end;
        let mut line = None;
        let mut column = None;
        // A following `:number` is a line number (another `:number` is a column).
        if text[token_end..].starts_with(':') {
            let digits_start = token_end + 1;
            let digits_end = digits_start
                + text[digits_start..]
                    .bytes()
                    .take_while(|byte| byte.is_ascii_digit())
                    .count();
            if digits_end > digits_start {
                line = text[digits_start..digits_end].parse().ok();
                token_end = digits_end;
                if text[token_end..].starts_with(':') {
                    let column_start = token_end + 1;
                    let column_end = column_start
                        + text[column_start..]
                            .bytes()
                            .take_while(|byte| byte.is_ascii_digit())
                            .count();
                    if column_end > column_start {
                        column = text[column_start..column_end].parse().ok();
                        token_end = column_end;
                    }
                }
                index = token_end;
            }
        }
        let path = trim_trailing_punctuation(&text[start..end]);
        if path.is_empty() || !looks_like_path(path) {
            continue;
        }
        // Shrink the range by the trailing punctuation removed (if there is a line number, the range ends there).
        let range_end = if line.is_some() {
            token_end
        } else {
            start + path.len()
        };
        links.push(TextLink {
            range: start..range_end,
            target: LinkTarget::Path {
                path: path.to_string(),
                line,
                column,
            },
        });
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(text: &str) -> Vec<(String, Option<u32>, Option<u32>)> {
        find_links(text)
            .into_iter()
            .filter_map(|link| match link.target {
                LinkTarget::Path { path, line, column } => Some((path, line, column)),
                LinkTarget::Url(_) => None,
            })
            .collect()
    }

    /// A Windows absolute path still yields the line number (drive letter is not mistaken for a position).
    /// This cannot be reproduced on mac and was only caught by Windows CI (2026-09-18).
    #[test]
    fn a_drive_letter_is_not_mistaken_for_a_position() {
        assert_eq!(
            parse_target(r"C:\Users\daichi\docs\ROADMAP.md:157"),
            Some(LinkTarget::Path {
                path: r"C:\Users\daichi\docs\ROADMAP.md".into(),
                line: Some(157),
                column: None,
            })
        );
        assert_eq!(
            parse_target("C:/work/src/main.rs:10:5"),
            Some(LinkTarget::Path {
                path: "C:/work/src/main.rs".into(),
                line: Some(10),
                column: Some(5),
            })
        );
        // A drive-qualified path without a position stays as-is.
        assert_eq!(
            parse_target(r"C:\work\Cargo.toml"),
            Some(LinkTarget::Path {
                path: r"C:\work\Cargo.toml".into(),
                line: None,
                column: None,
            })
        );
    }

    #[test]
    fn cargo_and_grep_shapes_are_found_with_line_numbers() {
        // cargo/rustc (`--> path:line:col`). Include through `:col` in the range (wider click target).
        let cargo = "  --> src/main.rs:10:5";
        let links = find_links(cargo);
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].target,
            LinkTarget::Path {
                path: "src/main.rs".into(),
                line: Some(10),
                column: Some(5),
            }
        );
        assert_eq!(&cargo[links[0].range.clone()], "src/main.rs:10:5");

        assert_eq!(paths("lib.rs:42 match")[0].1, Some(42));
        assert_eq!(paths("/tmp/a.log:7")[0].0, "/tmp/a.log");
        assert_eq!(paths("~/notes/todo.md:3")[0].0, "~/notes/todo.md");
    }

    #[test]
    fn version_numbers_and_times_are_not_paths() {
        // Top false positives from real threads (measured 2026-09-16). They must be rejected at the shape stage.
        for noise in [
            "meeting at 12:30",
            "error:42",
            "0.5x",
            "1.5s elapsed",
            "released v0.1.17",
            "Apache-2.0",
            "agent-client-protocol-1.3.0",
        ] {
            assert!(paths(noise).is_empty(), "false positive: {noise}");
        }
    }

    #[test]
    fn japanese_sentences_and_backticks_cut_tokens_cleanly() {
        assert_eq!(paths("see `docs/JOURNAL.md`")[0].0, "docs/JOURNAL.md");
        assert_eq!(
            paths("fixed crates/agent_panel/src/agent_panel.rs")[0].0,
            "crates/agent_panel/src/agent_panel.rs"
        );
        // Do not include the sentence-ending period of an English sentence in a link.
        let link = &find_links("edit settings.json.")[0];
        assert_eq!(&"edit settings.json."[link.range.clone()], "settings.json");
        // Dotfiles.
        assert_eq!(paths("added to `.gitignore`")[0].0, ".gitignore");
    }

    #[test]
    fn urls_are_found_and_do_not_leave_path_fragments() {
        let text = "See https://github.com/zed-industries/zed/issues/55470 for details.";
        let links = find_links(text);
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].target,
            LinkTarget::Url("https://github.com/zed-industries/zed/issues/55470".into())
        );
        // A localhost with a port is picked up as one URL; do not leave a `//127.0.0.1:8000` fragment.
        let local = find_links("open http://127.0.0.1:8000/mock");
        assert_eq!(local.len(), 1);
        assert_eq!(
            local[0].target,
            LinkTarget::Url("http://127.0.0.1:8000/mock".into())
        );
        // A URL closed by parentheses excludes the parenthesis.
        let wrapped = find_links("(https://example.invalid)");
        assert_eq!(
            wrapped[0].target,
            LinkTarget::Url("https://example.invalid".into())
        );
    }

    /// A pair of (visible string, URL to open).
    fn urls(text: &str) -> Vec<(String, String)> {
        find_links(text)
            .into_iter()
            .filter_map(|link| match link.target {
                LinkTarget::Url(url) => Some((text[link.range].to_string(), url)),
                LinkTarget::Path { .. } => None,
            })
            .collect()
    }

    fn url_pair(visible: &str, url: &str) -> Vec<(String, String)> {
        vec![(visible.to_string(), url.to_string())]
    }

    #[test]
    fn local_dev_server_addresses_become_urls() {
        // Add `http://` to scheme-less URLs. The visible range (underline position) stays as in the original text.
        assert_eq!(
            urls("ready on localhost:3000"),
            url_pair("localhost:3000", "http://localhost:3000")
        );
        assert_eq!(
            urls("Listening on 127.0.0.1:5173."),
            url_pair("127.0.0.1:5173", "http://127.0.0.1:5173")
        );
        assert_eq!(
            urls("open [::1]:8080/app, then"),
            url_pair("[::1]:8080/app", "http://[::1]:8080/app")
        );
        assert_eq!(
            urls("  ➜  Local:   localhost:5173/"),
            url_pair("localhost:5173/", "http://localhost:5173/")
        );
        // Do not misread as path:line and discard (`localhost` + line 3000).
        assert!(paths("localhost:3000").is_empty());
        assert!(paths("127.0.0.1:5173").is_empty());
    }

    #[test]
    fn ipv6_hosts_are_not_cut_at_the_bracket() {
        // It used to cut at `http://[::1` because `]` is a URL terminator.
        assert_eq!(
            urls("open http://[::1]:5173/"),
            url_pair("http://[::1]:5173/", "http://[::1]:5173/")
        );
        assert_eq!(
            urls("(http://[fe80::1%en0]:8000)"),
            url_pair("http://[fe80::1%en0]:8000", "http://[fe80::1%en0]:8000")
        );
        // A `]` outside the host still terminates, as before (e.g. outside markdown `[text](url)`).
        assert_eq!(
            urls("[docs](https://example.invalid/x)"),
            url_pair("https://example.invalid/x", "https://example.invalid/x")
        );
    }

    #[test]
    fn local_addresses_need_a_port_and_a_word_boundary() {
        for noise in [
            "localhost",
            "127.0.0.1 and 10.0.0.1",
            "mylocalhost:3000",
            "localhost:99999",
            "localhost:3000abc",
            "999.0.0.1:80",
            "1.2.3:80",
        ] {
            assert!(urls(noise).is_empty(), "mistaken for a URL: {noise}");
        }
        // Existing path:line forms must keep working.
        assert_eq!(paths("src/main.rs:10:5")[0].1, Some(10));
        assert_eq!(paths("localhost.rs:12")[0].0, "localhost.rs");
    }

    #[test]
    fn markdown_destinations_are_parsed() {
        assert_eq!(
            parse_target("localhost:3000"),
            Some(LinkTarget::Url("http://localhost:3000".into()))
        );
        // The most common Claude citation form in measurements.
        assert_eq!(
            parse_target("/Users/me/work/crates/acp_client/src/acp_client.rs:361"),
            Some(LinkTarget::Path {
                path: "/Users/me/work/crates/acp_client/src/acp_client.rs".into(),
                line: Some(361),
                column: None,
            })
        );
        assert_eq!(
            parse_target("https://example.com/x"),
            Some(LinkTarget::Url("https://example.com/x".into()))
        );
        assert_eq!(parse_target("#heading"), None);
        assert_eq!(parse_target("mailto:a@example.com"), None);
        assert_eq!(
            parse_target("file:///tmp/a.log"),
            Some(LinkTarget::Path {
                path: "/tmp/a.log".into(),
                line: None,
                column: None,
            })
        );
    }
}
