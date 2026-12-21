use super::*;

#[test]
fn rust_outline_lists_definitions_in_order() {
    let text = "mod helpers;\n\npub struct Thing { x: u32 }\n\nimpl Thing {\n    pub fn new() -> Self { Self { x: 0 } }\n}\n\nfn main() {}\n";
    let items = outline(text, "rs");
    let summary: Vec<(&str, &str, usize)> = items
        .iter()
        .map(|item| (item.kind, item.name.as_str(), item.row))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("mod", "helpers", 0),
            ("struct", "Thing", 2),
            ("impl", "Thing", 4),
            ("fn", "new", 5),
            ("fn", "main", 8),
        ]
    );
    // Unsupported languages produce no items.
    assert!(outline(text, "md").is_empty());
}

#[test]
fn java_outline_lists_definitions_in_order() {
    let text = "package demo;\n\npublic class Thing {\n    private int count;\n    public Thing() {}\n    public void run() {}\n}\n\ninterface Job { void execute(); }\n";
    let items = outline(text, "java");
    let summary: Vec<(&str, &str, usize)> = items
        .iter()
        .map(|item| (item.kind, item.name.as_str(), item.row))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("package", "demo", 0),
            ("class", "Thing", 2),
            ("field", "count", 3),
            ("constructor", "Thing", 4),
            ("method", "run", 5),
            ("interface", "Job", 8),
            ("method", "execute", 8),
        ]
    );
}
