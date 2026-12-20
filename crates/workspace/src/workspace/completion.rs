//! LSP completion popup state, trigger classification and result parsing.

use crate::workspace::*;

// ── LSP completion popup (M7) ──

/// One completion candidate.
pub(crate) struct CompletionItem {
    pub(crate) label: SharedString,
    /// Insert text (textEdit.newText → insertText → label).
    pub(crate) insert_text: String,
    pub(crate) detail: Option<SharedString>,
    /// Short symbol for the kind (fn/struct/let, etc.).
    pub(crate) kind: SharedString,
    /// Caret position after insertion (byte position inside `insert_text`; `None` = end). Only the slash-menu
    /// shape (e.g. inside code fences) uses this.
    pub(crate) caret: Option<usize>,
}

/// Completion popup (overlay) shown just below the editor caret. Takes focus and handles up/down/confirm/cancel.
/// Printable keys are type-through (inserted into the editor, then **filtered client-side** by prefix; no LSP re-request).
pub(crate) struct CompletionState {
    /// All candidates returned by LSP (before filtering).
    pub(crate) items: Vec<CompletionItem>,
    /// Current filter prefix (the identifier before the caret; grows as you type).
    pub(crate) prefix: String,
    /// Selection position in the filtered list.
    pub(crate) selected: usize,
    pub(crate) position: Point<gpui::Pixels>,
    pub(crate) focus: FocusHandle,
    /// Markdown slash menu (O29): confirming replaces the leading `/` as well.
    pub(crate) slash: bool,
}

impl CompletionState {
    /// Indices of candidates filtered by prefix (indexes into `items`).
    pub(crate) fn filtered(&self) -> Vec<usize> {
        filter_completion_indices(&self.items, &self.prefix)
    }
}

/// Filters candidates by prefix (case-insensitive starts-with) and returns the remaining indices.
pub(crate) fn filter_completion_indices(items: &[CompletionItem], prefix: &str) -> Vec<usize> {
    if prefix.is_empty() {
        return (0..items.len()).collect();
    }
    let needle = prefix.to_lowercase();
    (0..items.len())
        .filter(|&index| items[index].label.to_lowercase().starts_with(&needle))
        .collect()
}

/// Whether typed text triggers completion automatically (M10).
/// `before` is the text just before the caret (after insertion; two bytes are enough).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionTrigger {
    /// Identifier character (keep filtering, or open the popup for a new word).
    Identifier,
    /// `.` / `::` (request member/path completion).
    Fresh,
    /// No trigger (close the popup if open).
    None,
}

pub(crate) fn classify_completion_trigger(typed: &str, before: &str) -> CompletionTrigger {
    let Some(last) = typed.chars().last() else {
        return CompletionTrigger::None;
    };
    if last.is_ascii_alphanumeric() || last == '_' {
        return CompletionTrigger::Identifier;
    }
    if last == '.' {
        return CompletionTrigger::Fresh;
    }
    // `::` = the previous two characters are "::" (do not show on the first `:`).
    if last == ':' && before.ends_with("::") {
        return CompletionTrigger::Fresh;
    }
    CompletionTrigger::None
}

/// Maps an LSP CompletionItemKind to a short symbol (for display).
fn completion_kind_label(kind: Option<u64>) -> &'static str {
    // https://microsoft.github.io/language-server-protocol/specifications/specification-current/#completionItemKind
    match kind {
        Some(2) | Some(3) => "fn",    // Method / Function
        Some(5) => "field",           // Field
        Some(6) => "let",             // Variable
        Some(7) | Some(22) => "type", // Class / Struct
        Some(8) => "trait",           // Interface
        Some(9) => "mod",             // Module
        Some(14) => "kw",             // Keyword
        Some(21) => "const",          // Constant
        _ => "•",
    }
}

/// Converts an LSP completion result (Array or List) into the candidate list.
pub(crate) fn parse_completion_items(value: &serde_json::Value) -> Vec<CompletionItem> {
    let array = if value.is_array() {
        value.as_array()
    } else {
        value.get("items").and_then(|items| items.as_array())
    };
    let Some(array) = array else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            // Insert text: textEdit.newText → insertText → label.
            let insert_text = item
                .get("textEdit")
                .and_then(|edit| edit.get("newText"))
                .and_then(|text| text.as_str())
                .or_else(|| item.get("insertText").and_then(|text| text.as_str()))
                .unwrap_or(&label)
                .to_string();
            let detail = item
                .get("detail")
                .and_then(|detail| detail.as_str())
                .map(|detail| SharedString::from(detail.to_string()));
            let kind = SharedString::from(completion_kind_label(
                item.get("kind").and_then(serde_json::Value::as_u64),
            ));
            Some(CompletionItem {
                label: SharedString::from(label),
                insert_text,
                detail,
                kind,
                caret: None,
            })
        })
        .take(60)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_completion_items_handles_array_and_list() {
        // Array form + textEdit/insertText/label precedence.
        let array = json!([
            { "label": "push_str", "kind": 2, "detail": "fn", "textEdit": { "newText": "push_str(${0})" } },
            { "label": "len", "kind": 2, "insertText": "len()" },
            { "label": "Vec", "kind": 22 }
        ]);
        let items = parse_completion_items(&array);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label.as_ref(), "push_str");
        assert_eq!(items[0].insert_text, "push_str(${0})"); // textEdit takes precedence
        assert_eq!(items[0].kind.as_ref(), "fn");
        assert_eq!(items[1].insert_text, "len()"); // insertText
        assert_eq!(items[2].insert_text, "Vec"); // label fallback
        assert_eq!(items[2].kind.as_ref(), "type"); // kind 22 = Struct

        // List form (`items` field).
        let list = json!({ "isIncomplete": false, "items": [ { "label": "x" } ] });
        assert_eq!(parse_completion_items(&list).len(), 1);
    }

    #[test]
    fn completion_trigger_classification() {
        use CompletionTrigger::*;
        // Identifier characters (alphanumerics and _)
        assert_eq!(classify_completion_trigger("a", "bufa"), Identifier);
        assert_eq!(classify_completion_trigger("_", "x_"), Identifier);
        assert_eq!(classify_completion_trigger("9", "v9"), Identifier);
        // `.` always triggers anew
        assert_eq!(classify_completion_trigger(".", "buf."), Fresh);
        // `::` fires on the second `:` (not the first)
        assert_eq!(classify_completion_trigger(":", "theme_core:"), None);
        assert_eq!(classify_completion_trigger(":", "theme_core::"), Fresh);
        // Do not trigger on IME commitment (multiple characters, non-ASCII) or symbols
        assert_eq!(classify_completion_trigger("üöü", "üöü"), None);
        assert_eq!(classify_completion_trigger(" ", "fn "), None);
        assert_eq!(classify_completion_trigger("(", "call("), None);
        // Trigger even on IME commitment if the end is an identifier (e.g. committing "buf" at once)
        assert_eq!(classify_completion_trigger("buf", "buf"), Identifier);
    }

    #[test]
    fn completion_filter_narrows_by_prefix() {
        let item = |label: &str| CompletionItem {
            label: SharedString::from(label.to_string()),
            insert_text: label.to_string(),
            detail: None,
            kind: SharedString::from("fn"),
            caret: None,
        };
        let items = vec![item("push"), item("push_str"), item("Pop"), item("insert")];
        assert_eq!(filter_completion_indices(&items, "pu"), vec![0, 1]);
        assert_eq!(filter_completion_indices(&items, "PO"), vec![2]); // case-insensitive
        assert!(filter_completion_indices(&items, "zz").is_empty());
        assert_eq!(filter_completion_indices(&items, "").len(), 4);
    }
}
