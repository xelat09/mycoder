//! Conversion of LSP locations into search-panel file matches.

use crate::workspace::*;

/// Converts LSP `Location[]` into [`search::FileMatch`]es for the search panel (preview lines
/// are made by reading files).
pub(crate) fn locations_to_file_matches(
    host: &dyn Host,
    value: &serde_json::Value,
) -> Vec<search::FileMatch> {
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    // path → (line, start_char, end_char)
    let mut by_file: Vec<(PathBuf, Vec<(u32, u32, u32)>)> = Vec::new();
    for location in array {
        let Some(uri) = location.get("uri").and_then(|uri| uri.as_str()) else {
            continue;
        };
        let Some(path) = lang::lsp::uri_to_path(uri) else {
            continue;
        };
        let (Some(line), Some(start_char), Some(end_char)) = (
            location
                .pointer("/range/start/line")
                .and_then(|v| v.as_u64()),
            location
                .pointer("/range/start/character")
                .and_then(|v| v.as_u64()),
            location
                .pointer("/range/end/character")
                .and_then(|v| v.as_u64()),
        ) else {
            continue;
        };
        match by_file.iter_mut().find(|(existing, _)| existing == &path) {
            Some((_, hits)) => hits.push((line as u32, start_char as u32, end_char as u32)),
            None => by_file.push((
                path,
                vec![(line as u32, start_char as u32, end_char as u32)],
            )),
        }
    }
    let mut results = Vec::new();
    for (path, mut hits) in by_file {
        hits.sort_unstable();
        let lines: Vec<String> = host
            .read_file(&path)
            .ok()
            .and_then(|content| String::from_utf8(content.bytes).ok())
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default();
        let matches = hits
            .into_iter()
            .map(|(line, start_char, end_char)| {
                let line_text = lines.get(line as usize).cloned().unwrap_or_default();
                // UTF-16 char → byte within the line.
                let to_byte = |character: u32| -> usize {
                    let mut utf16 = 0usize;
                    for (offset, c) in line_text.char_indices() {
                        if utf16 >= character as usize {
                            return offset;
                        }
                        utf16 += c.len_utf16();
                    }
                    line_text.len()
                };
                let column = to_byte(start_char);
                let end = to_byte(end_char).max(column);
                // Bound the preview: a reference in a minified single-line file must not
                // hand the whole line to the UI.
                let (bounded, offset) =
                    search::bound_line(&line_text, column, end, search::PREVIEW_BYTES);
                search::Match {
                    line: line as usize,
                    column: column - offset,
                    byte_range: 0..(end - column), // only the length is used (highlight width)
                    line_text: bounded,
                    line_text_offset: offset,
                }
            })
            .collect();
        results.push(search::FileMatch { path, matches });
    }
    results
}

/// Converts the raw LSP diagnostics map into [`search::FileMatch`]es for the search panel:
/// one match per diagnostic, sorted by line, with the first message line as the preview
/// (✗ for errors, ▲ for other severities). Lives here beside the other search-panel
/// builders; `editor_area/diagnostics.rs` stays under its size budget.
pub(crate) fn diagnostics_to_file_matches(
    raw: &std::collections::HashMap<PathBuf, serde_json::Value>,
) -> Vec<search::FileMatch> {
    let mut results = Vec::new();
    let mut files: Vec<&PathBuf> = raw.keys().collect();
    files.sort();
    for path in files {
        let Some(array) = raw.get(path).and_then(|value| value.as_array()) else {
            continue;
        };
        let mut matches: Vec<search::Match> = array
            .iter()
            .filter_map(|diagnostic| {
                let line = diagnostic.pointer("/range/start/line")?.as_u64()? as usize;
                let message = diagnostic.get("message")?.as_str()?;
                let severity = diagnostic
                    .get("severity")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(1);
                let icon = if severity == 1 { "✗" } else { "▲" };
                Some(search::Match {
                    line,
                    column: 0,
                    byte_range: 0..0,
                    line_text: format!("{icon} {}", message.lines().next().unwrap_or("")),
                    line_text_offset: 0,
                })
            })
            .collect();
        if matches.is_empty() {
            continue;
        }
        matches.sort_by_key(|found| found.line);
        results.push(search::FileMatch {
            path: path.clone(),
            matches,
        });
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnostics_convert_into_line_sorted_matches() {
        let path = std::path::PathBuf::from("/p/a.rs");
        let mut raw = std::collections::HashMap::new();
        raw.insert(
            path.clone(),
            json!([
                { "range": { "start": { "line": 4 } }, "message": "second", "severity": 1 },
                { "range": { "start": { "line": 2 } }, "message": "first", "severity": 2 }
            ]),
        );
        let results = diagnostics_to_file_matches(&raw);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].path, path);
        let matches = &results[0].matches;
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].line, 2, "sorted by line");
        assert_eq!(matches[0].line_text, "▲ first");
        assert_eq!(matches[1].line, 4);
        assert_eq!(matches[1].line_text, "✗ second");
    }

    #[test]
    fn locations_group_by_file_with_preview_lines() {
        let dir = std::env::temp_dir().join(format!("mycoder_refs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.rs");
        std::fs::write(&file, "struct Thing;\nfn use_it(t: Thing) {}\n").unwrap();
        let uri = format!("file://{}", file.display());
        let value = json!([
            { "uri": uri, "range": { "start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 12} } },
            { "uri": uri, "range": { "start": {"line": 1, "character": 13}, "end": {"line": 1, "character": 18} } }
        ]);
        let results = locations_to_file_matches(host::LocalHost::shared().as_ref(), &value);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].matches.len(), 2);
        assert_eq!(results[0].matches[0].line, 0);
        assert_eq!(results[0].matches[0].line_text, "struct Thing;");
        assert_eq!(results[0].matches[1].column, 13);
        assert_eq!(results[0].matches[1].byte_range.len(), 5); // "Thing"
        let _ = std::fs::remove_dir_all(&dir);
    }
}
