//! lang — Syntax highlighting with tree-sitter (M7). GPUI independent and testable.
//!
//! ROADMAP M7 "tree-sitter highlight (from Rust. Connected to theme's syn-* token)".
//! Output is a column of [`HighlightSpan`]s, **unique and in ascending start order**. Only [`HighlightKind`] is
//! returned, without color; the drawing side (editor_view) maps it to theme_core's syn-* (= this crate does not know theme).
// Clippy baseline: large_enum_variant: the rare large variant is kept inline for exhaustive matching.
#![allow(clippy::large_enum_variant)]

use anyhow::{Context as _, Result};
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::ops::Range;
use std::path::Path;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter as TsHighlighter};

pub mod fold;
/// LSP client (rust-analyzer). M7.
pub mod lsp;

/// Type corresponding to syn-* token (UI-SPEC §1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightKind {
    Keyword,
    Function,
    Type,
    String,
    Number,
    Comment,
    Macro,
    Punctuation,
    /// Markdown heading body.
    Heading,
    /// Markdown link string/URL.
    Link,
    /// Markdown bold.
    Strong,
    /// Markdown italics.
    Emphasis,
    /// Markdown inline code/code block.
    Code,
}

/// Language that supports parsing. Editor, Explorer, and ACP use the same judgment table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LanguageId {
    Rust,
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Go,
    Json,
    Yaml,
    Toml,
    Html,
    Css,
    Markdown,
    Bash,
    C,
    Cpp,
    Java,
    Ruby,
    Php,
    Sql,
    Dockerfile,
    Lua,
    Elixir,
    Zig,
    Make,
    CMake,
    Protobuf,
    GraphQl,
}

impl LanguageId {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::JavaScript => "JavaScript",
            Self::TypeScript | Self::Tsx => "TypeScript",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Json => "JSON",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Markdown => "Markdown",
            Self::Bash => "Shell",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Java => "Java",
            Self::Ruby => "Ruby",
            Self::Php => "PHP",
            Self::Sql => "SQL",
            Self::Dockerfile => "Dockerfile",
            Self::Lua => "Lua",
            Self::Elixir => "Elixir",
            Self::Zig => "Zig",
            Self::Make => "Makefile",
            Self::CMake => "CMake",
            Self::Protobuf => "Protocol Buffers",
            Self::GraphQl => "GraphQL",
        }
    }

    /// Canonical form used as code fence name and extension for ACP.
    pub const fn canonical_id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Python => "python",
            Self::Go => "go",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Html => "html",
            Self::Css => "css",
            Self::Markdown => "markdown",
            Self::Bash => "bash",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Java => "java",
            Self::Ruby => "ruby",
            Self::Php => "php",
            Self::Sql => "sql",
            Self::Dockerfile => "dockerfile",
            Self::Lua => "lua",
            Self::Elixir => "elixir",
            Self::Zig => "zig",
            Self::Make => "make",
            Self::CMake => "cmake",
            Self::Protobuf => "proto",
            Self::GraphQl => "graphql",
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        let extension = extension.trim_start_matches('.').to_ascii_lowercase();
        Some(match extension.as_str() {
            "rs" => Self::Rust,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "py" | "pyw" => Self::Python,
            "go" => Self::Go,
            "json" | "jsonc" => Self::Json,
            "yml" | "yaml" => Self::Yaml,
            "toml" => Self::Toml,
            "html" | "htm" => Self::Html,
            "css" => Self::Css,
            "md" | "markdown" | "mdown" | "mkd" | "mkdn" => Self::Markdown,
            "sh" | "bash" | "zsh" => Self::Bash,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Self::Cpp,
            "java" => Self::Java,
            "rb" | "rake" | "gemspec" | "ru" => Self::Ruby,
            "php" | "phtml" => Self::Php,
            "sql" => Self::Sql,
            "dockerfile" | "containerfile" => Self::Dockerfile,
            "lua" => Self::Lua,
            "ex" | "exs" => Self::Elixir,
            "zig" | "zon" => Self::Zig,
            "mk" | "mak" => Self::Make,
            "cmake" => Self::CMake,
            "proto" => Self::Protobuf,
            "graphql" | "graphqls" | "gql" => Self::GraphQl,
            _ => return None,
        })
    }

    /// Normalize human-written language names, including Markdown info strings.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name
            .trim()
            .trim_start_matches('{')
            .trim_end_matches('}')
            .trim_start_matches('.')
            .to_ascii_lowercase();
        Some(match name.as_str() {
            "rust" | "rs" => Self::Rust,
            "javascript" | "js" | "jsx" | "node" | "nodejs" => Self::JavaScript,
            "typescript" | "ts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "python" | "py" => Self::Python,
            "go" | "golang" => Self::Go,
            "json" | "jsonc" => Self::Json,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "html" | "htm" => Self::Html,
            "css" => Self::Css,
            "markdown" | "md" | "mdown" | "mkd" | "mkdn" => Self::Markdown,
            "bash" | "sh" | "shell" | "zsh" | "console" => Self::Bash,
            "c" => Self::C,
            "cpp" | "c++" | "cc" | "cxx" => Self::Cpp,
            "java" => Self::Java,
            "ruby" | "rb" => Self::Ruby,
            "php" => Self::Php,
            "sql" | "postgresql" | "postgres" | "mysql" | "sqlite" => Self::Sql,
            "dockerfile" | "docker" | "containerfile" => Self::Dockerfile,
            "lua" => Self::Lua,
            "elixir" | "ex" | "exs" => Self::Elixir,
            "zig" => Self::Zig,
            "make" | "makefile" | "mk" => Self::Make,
            "cmake" => Self::CMake,
            "proto" | "protobuf" => Self::Protobuf,
            "graphql" | "gql" => Self::GraphQl,
            _ => return Self::from_extension(&name),
        })
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let file_name = path.file_name()?.to_str()?.to_ascii_lowercase();
        match file_name.as_str() {
            "cargo.lock" => return Some(Self::Toml),
            ".bashrc" | ".bash_profile" | ".zshrc" | ".zprofile" | ".profile" => {
                return Some(Self::Bash)
            }
            // Standard file name without an extension (or the extension indicates its purpose).
            "dockerfile" | "containerfile" => return Some(Self::Dockerfile),
            "makefile" | "gnumakefile" => return Some(Self::Make),
            "cmakelists.txt" => return Some(Self::CMake),
            "gemfile" | "rakefile" | "podfile" | "fastfile" | "brewfile" | "vagrantfile"
            | "guardfile" => return Some(Self::Ruby),
            _ => {}
        }
        path.extension()
            .and_then(|extension| extension.to_str())
            .and_then(Self::from_extension)
            .or_else(|| {
                // Variants like `Dockerfile.dev` that are not determined by the extension (`Dockerfile.md` remains Markdown).
                (file_name.starts_with("dockerfile.") || file_name.starts_with("containerfile."))
                    .then_some(Self::Dockerfile)
            })
    }
}

pub fn language_for_path(path: &Path) -> Option<LanguageId> {
    LanguageId::from_path(path)
}

pub fn language_for_name(name: &str) -> Option<LanguageId> {
    LanguageId::from_path(Path::new(name)).or_else(|| LanguageId::from_name(name))
}

/// byte range + type. Non-duplicate/start Returns in ascending order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub kind: HighlightKind,
}

/// Capture name of tree-sitter. The order of `configure` becomes the index of [`HighlightEvent`].
const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "comment",
    "constant",
    "constant.builtin",
    "constructor",
    "escape",
    "function",
    "function.macro",
    "function.method",
    "keyword",
    "label",
    "operator",
    "property",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "string",
    "type",
    "type.builtin",
    "variable",
    "variable.builtin",
    "variable.parameter",
    "text.title",
    "text.literal",
    "text.uri",
    "text.reference",
    "text.emphasis",
    "text.strong",
    // Name used by nvim-treesitter style queries (Zig, Lua, SQL, CMake, etc.). Adding at the end is
    // To avoid changing the winning order of ties between existing names (partial match length is the same).
    "number",
    "float",
    "boolean",
    "character",
    "conditional",
    "repeat",
    "exception",
    "include",
    "storageclass",
    "method",
    // Don't let `keyword.function` be "function" and `type.qualifier` be "type" (match 2 words).
    "keyword.function",
    "type.qualifier",
];

fn kind_for_name(name: &str) -> Option<HighlightKind> {
    if let Some(kind) = match name {
        "text.title" => Some(HighlightKind::Heading),
        "text.literal" => Some(HighlightKind::Code),
        "text.uri" | "text.reference" => Some(HighlightKind::Link),
        "text.emphasis" => Some(HighlightKind::Emphasis),
        "text.strong" => Some(HighlightKind::Strong),
        // nvim Old name, content is `abstract` / `final` / Keywords such as SQL modifiers.
        "type.qualifier" => Some(HighlightKind::Keyword),
        _ => None,
    } {
        return Some(kind);
    }
    let base = name.split('.').next().unwrap_or(name);
    Some(match base {
        "keyword" | "conditional" | "repeat" | "exception" | "include" | "storageclass" => {
            HighlightKind::Keyword
        }
        "function" if name.contains("macro") => HighlightKind::Macro,
        "function" | "method" => HighlightKind::Function,
        "type" | "constructor" => HighlightKind::Type,
        // Align character literals to the same string color as Rust (`char_literal` → `@string`).
        "string" | "escape" | "character" => HighlightKind::String,
        "constant" | "number" | "float" | "boolean" => HighlightKind::Number,
        "comment" => HighlightKind::Comment,
        "attribute" => HighlightKind::Macro,
        "operator" | "punctuation" => HighlightKind::Punctuation,
        _ => return None, // variable / property / label etc. are default colors
    })
}

/// Disable conditional pattern capture that mycoder does not evaluate (common to both engines).
///
/// - `@spell` / `@nospell` is a spell check mark, not a color. tree-sitter-highlight of the same node
///   Since the last capture is taken, the comment will be colorless if it remains as `(comment) @comment @spell`.
/// - For predicates (general predicates) that tree-sitter does not evaluate, such as `#lua-match?`, the condition is passed,
///   `((identifier) @type (#lua-match? …))` makes all identifiers type-colored. I can't abide by the conditions, so I'll remove it.
/// - Remove patterns that require locals analysis, such as `(#is-not? local)`, if you do not want to pass a locals query.
///   Ruby's `((identifier) @function.method (#is-not? local))` makes all identifiers function colored.
fn restrict_to_evaluated_patterns(query: &mut tree_sitter::Query, analyzes_locals: bool) {
    for capture in ["spell", "nospell"] {
        query.disable_capture(capture);
    }
    for pattern in 0..query.pattern_count() {
        let unevaluated = !query.general_predicates(pattern).is_empty();
        let needs_locals = !analyzes_locals
            && query
                .property_predicates(pattern)
                .iter()
                .any(|(property, _)| property.key.as_ref() == "local");
        if unevaluated || needs_locals {
            query.disable_pattern(pattern);
        }
    }
}

/// Highlighter for one language. Compile the query once (`new`).
pub struct Highlighter {
    config: HighlightConfiguration,
}

impl Highlighter {
    /// Common constructor for building highlighters for any language.
    fn with_query(
        language: tree_sitter::Language,
        name: &'static str,
        highlights_query: &str,
        injections_query: &str,
        locals_query: &str,
    ) -> Result<Highlighter> {
        let mut config = HighlightConfiguration::new(
            language,
            name,
            highlights_query,
            injections_query,
            locals_query,
        )
        .with_context(|| format!("Failed to compile {name} highlight query"))?;
        restrict_to_evaluated_patterns(&mut config.query, !locals_query.is_empty());
        config.configure(HIGHLIGHT_NAMES);
        Ok(Highlighter { config })
    }

    /// [`grammar`] Table language highlighter.
    fn for_grammar(language: LanguageId) -> Result<Highlighter> {
        let grammar = grammar(language).with_context(|| {
            format!(
                "{} is not a single grammar language",
                language.canonical_id()
            )
        })?;
        Self::with_query(
            grammar.language,
            language.canonical_id(),
            &grammar.highlights,
            grammar.injections,
            grammar.locals,
        )
    }

    /// Highlighter for Rust.
    pub fn rust() -> Result<Highlighter> {
        Self::for_grammar(LanguageId::Rust)
    }

    /// Select a compatible highlighter from the extension (M11 multilingual). If the query fails to compile, None (opens without highlighting).
    pub fn for_extension(extension: &str) -> Option<Highlighter> {
        LanguageId::from_extension(extension).and_then(Self::for_language)
    }

    /// Create a highlighter from the common language ID. Markdown requires two grammars: block/inline.
    /// Normal editor [`IncrementalHighlighter`] is in charge.
    pub fn for_language(language: LanguageId) -> Option<Highlighter> {
        if language == LanguageId::Markdown {
            return None;
        }
        match Self::for_grammar(language) {
            Ok(highlighter) => Some(highlighter),
            Err(error) => {
                eprintln!(
                    "{} \u{30cf}\u{30a4}\u{30e9}\u{30a4}\u{30bf}\u{521d}\u{671f}\u{5316}\u{306b}\u{5931}\u{6557}\u{ff08}\u{7121}\u{30cf}\u{30a4}\u{30e9}\u{30a4}\u{30c8}\u{3067}\u{7d99}\u{7d9a}\u{ff09}: {error:#}",
                    language.canonical_id()
                );
                None
            }
        }
    }

    /// Highlight the text and return a span column that is unique and in start ascending order.
    pub fn highlight(&self, text: &str) -> Vec<HighlightSpan> {
        let mut highlighter = TsHighlighter::new();
        let events =
            match highlighter.highlight(&self.config, text.as_bytes(), None, None, |_| None) {
                Ok(events) => events,
                Err(_) => return Vec::new(),
            };

        let mut spans = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        for event in events {
            let Ok(event) = event else { continue };
            match event {
                HighlightEvent::HighlightStart(highlight) => stack.push(highlight.0),
                HighlightEvent::HighlightEnd => {
                    stack.pop();
                }
                HighlightEvent::Source { start, end } => {
                    if start >= end {
                        continue;
                    }
                    if let Some(&index) = stack.last() {
                        if let Some(name) = HIGHLIGHT_NAMES.get(index) {
                            if let Some(kind) = kind_for_name(name) {
                                // Concatenate if adjacent/same type as the previous span
                                match spans.last_mut() {
                                    Some(HighlightSpan {
                                        range,
                                        kind: last_kind,
                                    }) if *last_kind == kind && range.end == start => {
                                        range.end = end;
                                    }
                                    _ => spans.push(HighlightSpan {
                                        range: start..end,
                                        kind,
                                    }),
                                }
                            }
                        }
                    }
                }
            }
        }
        spans
    }
}

/// Returns the part of `highlights` (non-overlapping, start ascending order) that overlaps with `[start, end)`.
pub fn spans_in_range(highlights: &[HighlightSpan], start: usize, end: usize) -> &[HighlightSpan] {
    let first = highlights.partition_point(|span| span.range.end <= start);
    let last = highlights.partition_point(|span| span.range.start < end);
    &highlights[first..last]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_keywords_strings_comments() {
        let highlighter = Highlighter::rust().expect("You can make Rust highlighter");
        let source = "fn main() {\n    let x = \"hi\"; // c\n}\n";
        let spans = highlighter.highlight(source);
        assert!(!spans.is_empty(), "span appears");

        // start ascending order/non-duplicate
        for pair in spans.windows(2) {
            assert!(pair[0].range.start <= pair[1].range.start);
            assert!(pair[0].range.end <= pair[1].range.start, "Non-duplicate");
        }

        let kind_of = |needle: &str| {
            let at = source.find(needle).unwrap();
            spans
                .iter()
                .find(|span| span.range.start <= at && at < span.range.end)
                .map(|span| span.kind)
        };
        assert_eq!(kind_of("fn"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("let"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("\"hi\""), Some(HighlightKind::String));
        assert_eq!(kind_of("// c"), Some(HighlightKind::Comment));
    }

    #[test]
    fn highlight_span_boundaries_are_char_boundaries() {
        // Even in code that includes full-width characters (Japanese comments/symbols), span boundaries are UTF-8 character boundaries
        // To ride. If you don't ride it, gpui's layout_line will abort with `split_at` (crash reproduction).
        let languages = [
            LanguageId::Rust,
            LanguageId::JavaScript,
            LanguageId::TypeScript,
            LanguageId::Tsx,
            LanguageId::Python,
            LanguageId::Go,
            LanguageId::Json,
            LanguageId::Yaml,
            LanguageId::Toml,
            LanguageId::Html,
            LanguageId::Css,
            LanguageId::Markdown,
            LanguageId::Bash,
            LanguageId::C,
            LanguageId::Cpp,
            LanguageId::Java,
            LanguageId::Ruby,
            LanguageId::Php,
            LanguageId::Sql,
            LanguageId::Dockerfile,
            LanguageId::Lua,
            LanguageId::Elixir,
            LanguageId::Zig,
            LanguageId::Make,
            LanguageId::CMake,
            LanguageId::Protobuf,
            LanguageId::GraphQl,
        ];
        // Fragment where full-width characters (comments, strings, symbols) are adjacent to identifiers/symbols. crash log
        // ` TextRun(=` / Pass shapes whose boundaries tend to fall inside full-width, including `as is)`, into each language.
        let sources = [
            "let run; // TextRun\u{ff08}=\u{30d5}\u{30a9}\u{30f3}\u{30c8}\u{30e9}\u{30f3}\u{5883}\u{754c}\u{ff09}\nname = \"\u{306e}\u{307e}\u{307e}\u{ff09}\"\n",
            "// name,color_index,project,branch,model,... \u{306e}\u{307e}\u{307e}\u{ff09}\nx = 1\n",
            "x = '\u{ff08}\u{5168}\u{89d2}\u{ff09}'  # \u{306e}\u{307e}\u{307e}\u{ff09}\n",
            "{\"\u{30ad}\u{30fc}\": \"\u{306e}\u{307e}\u{307e}\u{ff09}\", \"a\": 1}\n",
            "key: \"\u{306e}\u{307e}\u{307e}\u{ff09}\"  # \u{30b3}\u{30e1}\u{30f3}\u{30c8}\u{ff08}\u{ff1d}\u{672b}\u{5c3e}\u{ff09}\n",
            "<div>\u{306e}\u{307e}\u{307e}\u{ff09}</div>\n",
            ".c { color: red } /* \u{306e}\u{307e}\u{307e}\u{ff09}*/\n",
            "# \u{898b}\u{51fa}\u{3057}\u{ff08}\u{ff1d}\u{ff09}\n\n\u{672c}\u{6587} `TextRun\u{ff08}=` \u{306e}\u{307e}\u{307e}\u{ff09}\n",
            "echo \"\u{306e}\u{307e}\u{307e}\u{ff09}\"  # \u{30d5}\u{30a9}\u{30f3}\u{30c8}\u{30e9}\u{30f3}\u{ff08}=\u{5883}\u{754c}\u{ff09}\n",
        ];
        for language in languages {
            let Some(highlighter) = Highlighter::for_language(language) else {
                continue;
            };
            for source in sources {
                for span in highlighter.highlight(source) {
                    assert!(
                        span.range.end <= source.len()
                            && source.is_char_boundary(span.range.start)
                            && source.is_char_boundary(span.range.end),
                        "{language:?}: span {:?} \u{304c}\u{6587}\u{5b57}\u{5883}\u{754c}\u{306b}\u{4e57}\u{3089}\u{306a}\u{3044}\u{ff08}source={source:?}\u{ff09}",
                        span.range,
                    );
                }
            }
        }
    }

    #[test]
    fn for_extension_selects_rust_only() {
        assert!(Highlighter::for_extension("rs").is_some());
        assert!(Highlighter::for_extension("txt").is_none());
    }

    #[test]
    fn spans_in_range_filters() {
        let spans = vec![
            HighlightSpan {
                range: 0..3,
                kind: HighlightKind::Keyword,
            },
            HighlightSpan {
                range: 5..8,
                kind: HighlightKind::String,
            },
            HighlightSpan {
                range: 10..12,
                kind: HighlightKind::Comment,
            },
        ];
        let slice = spans_in_range(&spans, 4, 9);
        assert_eq!(slice.len(), 1);
        assert_eq!(slice[0].kind, HighlightKind::String);
    }

    #[test]
    fn language_registry_normalizes_paths_and_fence_names() {
        assert_eq!(LanguageId::from_name("rust"), Some(LanguageId::Rust));
        assert_eq!(LanguageId::from_name("c++"), Some(LanguageId::Cpp));
        assert_eq!(LanguageId::from_name("shell"), Some(LanguageId::Bash));
        assert_eq!(
            language_for_path(Path::new("docs/Guide.MD")),
            Some(LanguageId::Markdown)
        );
        assert_eq!(
            language_for_path(Path::new("config/settings.yaml")),
            Some(LanguageId::Yaml)
        );
        assert_eq!(
            language_for_path(Path::new("Cargo.lock")),
            Some(LanguageId::Toml)
        );
        assert_eq!(
            language_for_path(Path::new(".zshrc")),
            Some(LanguageId::Bash)
        );
    }

    #[test]
    fn language_registry_detects_added_languages() {
        let paths = [
            ("src/Main.java", LanguageId::Java),
            ("app/models/user.rb", LanguageId::Ruby),
            ("lib/tasks/db.rake", LanguageId::Ruby),
            ("Gemfile", LanguageId::Ruby),
            ("ios/Podfile", LanguageId::Ruby),
            ("public/index.php", LanguageId::Php),
            ("db/schema.sql", LanguageId::Sql),
            ("Dockerfile", LanguageId::Dockerfile),
            ("docker/Dockerfile.dev", LanguageId::Dockerfile),
            ("Containerfile", LanguageId::Dockerfile),
            ("build/app.dockerfile", LanguageId::Dockerfile),
            ("nvim/init.lua", LanguageId::Lua),
            ("mix.exs", LanguageId::Elixir),
            ("lib/app.ex", LanguageId::Elixir),
            ("build.zig", LanguageId::Zig),
            ("build.zig.zon", LanguageId::Zig),
            ("Makefile", LanguageId::Make),
            ("GNUmakefile", LanguageId::Make),
            ("rules.mk", LanguageId::Make),
            ("CMakeLists.txt", LanguageId::CMake),
            ("cmake/deps.cmake", LanguageId::CMake),
            ("api/user.proto", LanguageId::Protobuf),
            ("schema.graphql", LanguageId::GraphQl),
            ("queries/user.gql", LanguageId::GraphQl),
        ];
        for (path, expected) in paths {
            assert_eq!(language_for_path(Path::new(path)), Some(expected), "{path}");
        }
        // .txt other than CMakeLists.txt is not included. Known extensions take precedence over filename conventions.
        assert_eq!(language_for_path(Path::new("requirements.txt")), None);
        assert_eq!(
            language_for_path(Path::new("docs/Dockerfile.md")),
            Some(LanguageId::Markdown)
        );

        // Markdown / ACP code fence name.
        let fences = [
            ("java", LanguageId::Java),
            ("ruby", LanguageId::Ruby),
            ("rb", LanguageId::Ruby),
            ("php", LanguageId::Php),
            ("sql", LanguageId::Sql),
            ("postgresql", LanguageId::Sql),
            ("dockerfile", LanguageId::Dockerfile),
            ("docker", LanguageId::Dockerfile),
            ("lua", LanguageId::Lua),
            ("elixir", LanguageId::Elixir),
            ("zig", LanguageId::Zig),
            ("makefile", LanguageId::Make),
            ("cmake", LanguageId::CMake),
            ("protobuf", LanguageId::Protobuf),
            ("graphql", LanguageId::GraphQl),
        ];
        for (name, expected) in fences {
            assert_eq!(LanguageId::from_name(name), Some(expected), "{name}");
        }
        // Language label for statusbar.
        assert_eq!(LanguageId::Make.label(), "Makefile");
        assert_eq!(LanguageId::Protobuf.label(), "Protocol Buffers");
    }
}

/// Language grammar and queries in a single grammar. All queries are included in the grammar crate.
struct Grammar {
    language: tree_sitter::Language,
    highlights: Cow<'static, str>,
    /// Only used by the tree-sitter-highlight route ([`Highlighter`]). Incremental routes only have highlights.
    injections: &'static str,
    locals: &'static str,
}

impl Grammar {
    fn highlights_only(language: tree_sitter::Language, highlights: &'static str) -> Self {
        Self {
            language,
            highlights: Cow::Borrowed(highlights),
            injections: "",
            locals: "",
        }
    }
}

/// Language → grammar and queries (tables common to both engines). Markdown has block/inline 2 grammar.
/// It does not have one, and a dedicated [`MarkdownIncrementalHighlighter`] is in charge of it.
fn grammar(language_id: LanguageId) -> Option<Grammar> {
    Some(match language_id {
        LanguageId::Rust => Grammar::highlights_only(
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::HIGHLIGHTS_QUERY,
        ),
        LanguageId::JavaScript => Grammar {
            language: tree_sitter_javascript::LANGUAGE.into(),
            highlights: Cow::Borrowed(tree_sitter_javascript::HIGHLIGHT_QUERY),
            injections: tree_sitter_javascript::INJECTIONS_QUERY,
            locals: tree_sitter_javascript::LOCALS_QUERY,
        },
        // TS/TSX concatenates JS query + TS difference query (tree-sitter-typescript style).
        LanguageId::TypeScript => Grammar {
            language: tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            highlights: Cow::Owned(format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            )),
            injections: "",
            locals: tree_sitter_javascript::LOCALS_QUERY,
        },
        LanguageId::Tsx => Grammar {
            language: tree_sitter_typescript::LANGUAGE_TSX.into(),
            highlights: Cow::Owned(format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            )),
            injections: "",
            locals: tree_sitter_javascript::LOCALS_QUERY,
        },
        LanguageId::Python => Grammar::highlights_only(
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Go => Grammar::highlights_only(
            tree_sitter_go::LANGUAGE.into(),
            tree_sitter_go::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Json => Grammar::highlights_only(
            tree_sitter_json::LANGUAGE.into(),
            tree_sitter_json::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Yaml => Grammar::highlights_only(
            tree_sitter_yaml::LANGUAGE.into(),
            tree_sitter_yaml::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Toml => Grammar::highlights_only(
            tree_sitter_toml_ng::LANGUAGE.into(),
            tree_sitter_toml_ng::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Html => Grammar {
            language: tree_sitter_html::LANGUAGE.into(),
            highlights: Cow::Borrowed(tree_sitter_html::HIGHLIGHTS_QUERY),
            injections: tree_sitter_html::INJECTIONS_QUERY,
            locals: "",
        },
        LanguageId::Css => Grammar::highlights_only(
            tree_sitter_css::LANGUAGE.into(),
            tree_sitter_css::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Bash => Grammar::highlights_only(
            tree_sitter_bash::LANGUAGE.into(),
            tree_sitter_bash::HIGHLIGHT_QUERY,
        ),
        LanguageId::C => Grammar::highlights_only(
            tree_sitter_c::LANGUAGE.into(),
            tree_sitter_c::HIGHLIGHT_QUERY,
        ),
        // Non-core languages below (crates/lang/Cargo.toml [features]). Files still open without
        // highlighting when the feature is off.
        #[cfg(feature = "lang-cpp")]
        LanguageId::Cpp => Grammar::highlights_only(
            tree_sitter_cpp::LANGUAGE.into(),
            tree_sitter_cpp::HIGHLIGHT_QUERY,
        ),
        // For languages added in O30, only the highlights are passed (if locals is passed, only the tree-sitter-highlight route is passed)
        // Because the color changes and conflicts with the editor (incremental path).
        LanguageId::Java => Grammar::highlights_only(
            tree_sitter_java::LANGUAGE.into(),
            tree_sitter_java::HIGHLIGHTS_QUERY,
        ),
        #[cfg(feature = "lang-ruby")]
        LanguageId::Ruby => Grammar::highlights_only(
            tree_sitter_ruby::LANGUAGE.into(),
            tree_sitter_ruby::HIGHLIGHTS_QUERY,
        ),
        #[cfg(feature = "lang-php")]
        LanguageId::Php => Grammar::highlights_only(
            tree_sitter_php::LANGUAGE_PHP.into(),
            tree_sitter_php::HIGHLIGHTS_QUERY,
        ),
        #[cfg(feature = "lang-sql")]
        LanguageId::Sql => Grammar::highlights_only(
            tree_sitter_sequel::LANGUAGE.into(),
            tree_sitter_sequel::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Dockerfile => Grammar::highlights_only(
            tree_sitter_containerfile::LANGUAGE.into(),
            tree_sitter_containerfile::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Lua => Grammar::highlights_only(
            tree_sitter_lua::LANGUAGE.into(),
            tree_sitter_lua::HIGHLIGHTS_QUERY,
        ),
        #[cfg(feature = "lang-elixir")]
        LanguageId::Elixir => Grammar::highlights_only(
            tree_sitter_elixir::LANGUAGE.into(),
            tree_sitter_elixir::HIGHLIGHTS_QUERY,
        ),
        #[cfg(feature = "lang-zig")]
        LanguageId::Zig => Grammar::highlights_only(
            tree_sitter_zig::LANGUAGE.into(),
            tree_sitter_zig::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Make => Grammar::highlights_only(
            tree_sitter_make::LANGUAGE.into(),
            tree_sitter_make::HIGHLIGHTS_QUERY,
        ),
        LanguageId::CMake => Grammar::highlights_only(
            tree_sitter_cmake::LANGUAGE.into(),
            tree_sitter_cmake::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Protobuf => Grammar::highlights_only(
            arborium_proto::language().into(),
            arborium_proto::HIGHLIGHTS_QUERY,
        ),
        LanguageId::GraphQl => Grammar::highlights_only(
            arborium_graphql::language().into(),
            arborium_graphql::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Markdown => return None,
        // Non-core language whose feature is off (see crates/lang/Cargo.toml [features]):
        // no grammar → opens without highlighting.
        _ => return None,
    })
}

struct StandardIncrementalHighlighter {
    parser: tree_sitter::Parser,
    query: tree_sitter::Query,
    capture_kinds: Vec<Option<HighlightKind>>,
    tree: Option<tree_sitter::Tree>,
}

impl StandardIncrementalHighlighter {
    fn new(language_id: LanguageId) -> Option<Self> {
        let grammar = grammar(language_id)?;
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&grammar.language).ok()?;
        let mut query = match tree_sitter::Query::new(&grammar.language, &grammar.highlights) {
            Ok(query) => query,
            Err(error) => {
                eprintln!(
                    "{} \u{306e}\u{30cf}\u{30a4}\u{30e9}\u{30a4}\u{30c8}\u{30af}\u{30a8}\u{30ea}\u{304c}\u{4e0d}\u{6b63}\u{ff08}\u{7121}\u{30cf}\u{30a4}\u{30e9}\u{30a4}\u{30c8}\u{3067}\u{7d99}\u{7d9a}\u{ff09}: {error}",
                    language_id.canonical_id()
                );
                return None;
            }
        };
        // Incremental routes do not parse locals.
        restrict_to_evaluated_patterns(&mut query, false);
        let capture_kinds = query
            .capture_names()
            .iter()
            .map(|name| kind_for_name(name))
            .collect();
        Some(Self {
            parser,
            query,
            capture_kinds,
            tree: None,
        })
    }

    fn reparse_full(&mut self, text: &str) {
        self.tree = self.parser.parse(text, None);
    }

    fn apply_edit(&mut self, text: &str, start: usize, old: &str, new: &str) {
        let Some(tree) = self.tree.as_mut() else {
            self.reparse_full(text);
            return;
        };
        // The text up to start is the same before and after editing → Get the point of start from the new text.
        let start_point = point_at(text, start);
        let edit = tree_sitter::InputEdit {
            start_byte: start,
            old_end_byte: start + old.len(),
            new_end_byte: start + new.len(),
            start_position: start_point,
            old_end_position: advance_point(start_point, old),
            new_end_position: advance_point(start_point, new),
        };
        tree.edit(&edit);
        self.tree = self.parser.parse(text, self.tree.as_ref());
    }

    fn spans(&self, text: &str, range: Range<usize>) -> Vec<HighlightSpan> {
        use tree_sitter::StreamingIterator as _;
        let Some(tree) = self.tree.as_ref() else {
            return Vec::new();
        };
        let mut cursor = tree_sitter::QueryCursor::new();
        cursor.set_byte_range(range.clone());
        let mut collected: Vec<HighlightSpan> = Vec::new();
        let mut matches = cursor.matches(&self.query, tree.root_node(), text.as_bytes());
        while let Some(found) = matches.next() {
            for capture in found.captures() {
                let Some(kind) = self.capture_kinds[capture.index as usize] else {
                    continue;
                };
                let node_range = capture.node.byte_range();
                let start = node_range.start.max(range.start);
                let end = node_range.end.min(range.end);
                if start < end {
                    collected.push(HighlightSpan {
                        range: start..end,
                        kind,
                    });
                }
            }
        }
        normalize_spans(collected)
    }
}

/// Markdown grammar is divided into block and inline, so update both Trees with the same edit.
struct MarkdownTrees {
    block: tree_sitter::Tree,
    inline: Vec<tree_sitter::Tree>,
}

impl MarkdownTrees {
    fn edit(&mut self, edit: &tree_sitter::InputEdit) {
        self.block.edit(edit);
        for tree in &mut self.inline {
            tree.edit(edit);
        }
    }
}

struct MarkdownIncrementalHighlighter {
    parser: tree_sitter::Parser,
    block_language: tree_sitter::Language,
    inline_language: tree_sitter::Language,
    block_query: tree_sitter::Query,
    inline_query: tree_sitter::Query,
    block_capture_kinds: Vec<Option<HighlightKind>>,
    inline_capture_kinds: Vec<Option<HighlightKind>>,
    trees: Option<MarkdownTrees>,
    /// Parse the fence body only once in each language's Highlighter, and only cut off the visible range when drawing.
    fence_spans: Vec<HighlightSpan>,
    fence_highlighters: std::collections::HashMap<LanguageId, Highlighter>,
    fence_cache: std::collections::HashMap<FenceCacheKey, Vec<HighlightSpan>>,
    fence_cache_order: std::collections::VecDeque<FenceCacheKey>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FenceCacheKey {
    language: LanguageId,
    content_hash: u64,
    len: usize,
}

impl MarkdownIncrementalHighlighter {
    fn new() -> Option<Self> {
        let block_language: tree_sitter::Language = tree_sitter_md::LANGUAGE.into();
        let inline_language: tree_sitter::Language = tree_sitter_md::INLINE_LANGUAGE.into();
        let block_query =
            tree_sitter::Query::new(&block_language, tree_sitter_md::HIGHLIGHT_QUERY_BLOCK).ok()?;
        let inline_query =
            tree_sitter::Query::new(&inline_language, tree_sitter_md::HIGHLIGHT_QUERY_INLINE)
                .ok()?;
        let block_capture_kinds = block_query
            .capture_names()
            .iter()
            .map(|name| kind_for_name(name))
            .collect();
        let inline_capture_kinds = inline_query
            .capture_names()
            .iter()
            .map(|name| kind_for_name(name))
            .collect();
        Some(Self {
            parser: tree_sitter::Parser::new(),
            block_language,
            inline_language,
            block_query,
            inline_query,
            block_capture_kinds,
            inline_capture_kinds,
            trees: None,
            fence_spans: Vec::new(),
            fence_highlighters: std::collections::HashMap::new(),
            fence_cache: std::collections::HashMap::new(),
            fence_cache_order: std::collections::VecDeque::new(),
        })
    }

    fn parse(&mut self, text: &str, old: Option<&MarkdownTrees>) -> Option<MarkdownTrees> {
        self.parser.set_included_ranges(&[]).ok()?;
        self.parser.set_language(&self.block_language).ok()?;
        let block = self.parser.parse(text, old.map(|trees| &trees.block))?;
        self.parser.set_language(&self.inline_language).ok()?;
        let mut inline = Vec::new();
        let mut cursor = block.walk();
        let mut index = 0usize;

        'outer: loop {
            let node = loop {
                let kind = cursor.node().kind();
                if kind == "inline" || kind == "pipe_table_cell" || !cursor.goto_first_child() {
                    while !cursor.goto_next_sibling() {
                        if !cursor.goto_parent() {
                            break 'outer;
                        }
                    }
                }
                let kind = cursor.node().kind();
                if kind == "inline" || kind == "pipe_table_cell" {
                    break cursor.node();
                }
            };

            let mut range = node.range();
            let mut ranges = Vec::new();
            if cursor.goto_first_child() {
                while cursor.goto_next_sibling() {
                    if !cursor.node().is_named() {
                        continue;
                    }
                    let child_range = cursor.node().range();
                    ranges.push(tree_sitter::Range {
                        start_byte: range.start_byte,
                        start_point: range.start_point,
                        end_byte: child_range.start_byte,
                        end_point: child_range.start_point,
                    });
                    range.start_byte = child_range.end_byte;
                    range.start_point = child_range.end_point;
                }
                cursor.goto_parent();
            }
            ranges.push(range);
            self.parser.set_included_ranges(&ranges).ok()?;
            let tree = self
                .parser
                .parse(text, old.and_then(|trees| trees.inline.get(index)))?;
            inline.push(tree);
            index += 1;
        }
        drop(cursor);
        Some(MarkdownTrees { block, inline })
    }

    fn reparse_full(&mut self, text: &str) {
        self.trees = self.parse(text, None);
        self.refresh_fence_spans(text);
    }

    fn apply_edit(&mut self, text: &str, start: usize, old: &str, new: &str) {
        let Some(mut previous) = self.trees.take() else {
            self.reparse_full(text);
            return;
        };
        let start_point = point_at(text, start);
        previous.edit(&tree_sitter::InputEdit {
            start_byte: start,
            old_end_byte: start + old.len(),
            new_end_byte: start + new.len(),
            start_position: start_point,
            old_end_position: advance_point(start_point, old),
            new_end_position: advance_point(start_point, new),
        });
        self.trees = self.parse(text, Some(&previous));
        self.refresh_fence_spans(text);
    }

    fn refresh_fence_spans(&mut self, text: &str) {
        self.fence_spans.clear();
        let Some(trees) = &self.trees else { return };
        collect_fenced_code(
            trees.block.root_node(),
            text,
            &mut self.fence_highlighters,
            &mut self.fence_cache,
            &mut self.fence_cache_order,
            &mut self.fence_spans,
        );
        self.fence_spans = normalize_spans(std::mem::take(&mut self.fence_spans));
    }

    fn spans(&self, text: &str, range: Range<usize>) -> Vec<HighlightSpan> {
        let Some(trees) = &self.trees else {
            return Vec::new();
        };
        let mut spans = Vec::new();
        collect_query_spans(
            &self.block_query,
            &self.block_capture_kinds,
            &trees.block,
            text,
            range.clone(),
            &mut spans,
        );
        let first_inline = trees
            .inline
            .partition_point(|tree| tree.root_node().byte_range().end <= range.start);
        for tree in trees.inline[first_inline..]
            .iter()
            .take_while(|tree| tree.root_node().byte_range().start < range.end)
        {
            collect_query_spans(
                &self.inline_query,
                &self.inline_capture_kinds,
                tree,
                text,
                range.clone(),
                &mut spans,
            );
        }
        for span in spans_in_range(&self.fence_spans, range.start, range.end) {
            let mut clipped = span.clone();
            clipped.range.start = clipped.range.start.max(range.start);
            clipped.range.end = clipped.range.end.min(range.end);
            if clipped.range.start < clipped.range.end {
                spans.push(clipped);
            }
        }
        normalize_spans(spans)
    }
}

fn collect_query_spans(
    query: &tree_sitter::Query,
    capture_kinds: &[Option<HighlightKind>],
    tree: &tree_sitter::Tree,
    text: &str,
    range: Range<usize>,
    spans: &mut Vec<HighlightSpan>,
) {
    use tree_sitter::StreamingIterator as _;
    let mut cursor = tree_sitter::QueryCursor::new();
    cursor.set_byte_range(range.clone());
    let mut matches = cursor.matches(query, tree.root_node(), text.as_bytes());
    while let Some(found) = matches.next() {
        for capture in found.captures() {
            let Some(kind) = capture_kinds[capture.index as usize] else {
                continue;
            };
            let node_range = capture.node.byte_range();
            let start = node_range.start.max(range.start);
            let end = node_range.end.min(range.end);
            if start < end {
                spans.push(HighlightSpan {
                    range: start..end,
                    kind,
                });
            }
        }
    }
}

fn collect_fenced_code(
    node: tree_sitter::Node<'_>,
    text: &str,
    highlighters: &mut std::collections::HashMap<LanguageId, Highlighter>,
    cache: &mut std::collections::HashMap<FenceCacheKey, Vec<HighlightSpan>>,
    cache_order: &mut std::collections::VecDeque<FenceCacheKey>,
    spans: &mut Vec<HighlightSpan>,
) {
    if node.kind() == "fenced_code_block" {
        let content = descendant_of_kind(node, "code_fence_content");
        let language = descendant_of_kind(node, "language")
            .and_then(|node| node.utf8_text(text.as_bytes()).ok())
            .and_then(LanguageId::from_name);
        if let Some(content) = content {
            let content_range = content.byte_range();
            // Even if unspecified/unsupported, at least distinguish it as the code body.
            spans.push(HighlightSpan {
                range: content_range.clone(),
                kind: HighlightKind::Code,
            });
            if let Some(language) = language.filter(|language| *language != LanguageId::Markdown) {
                if let std::collections::hash_map::Entry::Vacant(e) = highlighters.entry(language) {
                    if let Some(highlighter) = Highlighter::for_language(language) {
                        e.insert(highlighter);
                    }
                }
                if let Some(highlighter) = highlighters.get(&language) {
                    if let Ok(source) = content.utf8_text(text.as_bytes()) {
                        let mut hasher = DefaultHasher::new();
                        source.hash(&mut hasher);
                        let key = FenceCacheKey {
                            language,
                            content_hash: hasher.finish(),
                            len: source.len(),
                        };
                        let relative_spans = if let Some(cached) = cache.get(&key) {
                            cached.clone()
                        } else {
                            let highlighted = highlighter.highlight(source);
                            while cache_order.len() >= 256 {
                                if let Some(expired) = cache_order.pop_front() {
                                    cache.remove(&expired);
                                }
                            }
                            cache_order.push_back(key);
                            cache.insert(key, highlighted.clone());
                            highlighted
                        };
                        spans.extend(relative_spans.into_iter().map(|span| HighlightSpan {
                            range: content_range.start + span.range.start
                                ..content_range.start + span.range.end,
                            kind: span.kind,
                        }));
                    }
                }
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_fenced_code(child, text, highlighters, cache, cache_order, spans);
    }
}

fn descendant_of_kind<'tree>(
    node: tree_sitter::Node<'tree>,
    kind: &str,
) -> Option<tree_sitter::Node<'tree>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut cursor = node.walk();
    let found = node
        .children(&mut cursor)
        .find_map(|child| descendant_of_kind(child, kind));
    found
}

fn highlight_priority(kind: HighlightKind) -> u8 {
    match kind {
        HighlightKind::Code => 0,
        HighlightKind::Heading => 1,
        HighlightKind::Emphasis => 2,
        HighlightKind::Strong | HighlightKind::Link => 3,
        HighlightKind::Keyword
        | HighlightKind::Function
        | HighlightKind::Type
        | HighlightKind::String
        | HighlightKind::Number
        | HighlightKind::Comment
        | HighlightKind::Macro => 4,
        HighlightKind::Punctuation => 5,
    }
}

/// Decompose the nested capture into winners for each endpoint and return to the non-overlapping, ascending invariant condition.
fn normalize_spans(spans: Vec<HighlightSpan>) -> Vec<HighlightSpan> {
    let mut boundaries = Vec::with_capacity(spans.len() * 2);
    for span in &spans {
        if span.range.start < span.range.end {
            boundaries.push(span.range.start);
            boundaries.push(span.range.end);
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut result: Vec<HighlightSpan> = Vec::new();
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        let Some(winner) = spans
            .iter()
            .filter(|span| span.range.start <= start && span.range.end >= end)
            .max_by_key(|span| (highlight_priority(span.kind), usize::MAX - span.range.len()))
        else {
            continue;
        };
        match result.last_mut() {
            Some(last) if last.kind == winner.kind && last.range.end == start => {
                last.range.end = end;
            }
            _ => result.push(HighlightSpan {
                range: start..end,
                kind: winner.kind,
            }),
        }
    }
    result
}

enum IncrementalEngine {
    Standard(StandardIncrementalHighlighter),
    Markdown(MarkdownIncrementalHighlighter),
}

/// Incremental highlighter (M11-8). Maintain Tree and edit with `Tree::edit` + differential parsing.
/// Span extraction is performed using QueryCursor only for the visible byte range. The same goes for Markdown code fences.
/// [`LanguageId`] Delegate to inner language in registry.
pub struct IncrementalHighlighter {
    language: LanguageId,
    engine: IncrementalEngine,
}

impl IncrementalHighlighter {
    pub fn for_extension(extension: &str) -> Option<Self> {
        LanguageId::from_extension(extension).and_then(Self::for_language)
    }

    pub fn for_path(path: &Path) -> Option<Self> {
        LanguageId::from_path(path).and_then(Self::for_language)
    }

    pub fn for_language(language: LanguageId) -> Option<Self> {
        let engine = if language == LanguageId::Markdown {
            IncrementalEngine::Markdown(MarkdownIncrementalHighlighter::new()?)
        } else {
            IncrementalEngine::Standard(StandardIncrementalHighlighter::new(language)?)
        };
        Some(Self { language, engine })
    }

    pub const fn language(&self) -> LanguageId {
        self.language
    }

    pub fn reparse_full(&mut self, text: &str) {
        match &mut self.engine {
            IncrementalEngine::Standard(highlighter) => highlighter.reparse_full(text),
            IncrementalEngine::Markdown(highlighter) => highlighter.reparse_full(text),
        }
    }

    pub fn apply_edit(&mut self, text: &str, start: usize, old: &str, new: &str) {
        match &mut self.engine {
            IncrementalEngine::Standard(highlighter) => {
                highlighter.apply_edit(text, start, old, new)
            }
            IncrementalEngine::Markdown(highlighter) => {
                highlighter.apply_edit(text, start, old, new)
            }
        }
    }

    pub fn spans(&self, text: &str, range: Range<usize>) -> Vec<HighlightSpan> {
        match &self.engine {
            IncrementalEngine::Standard(highlighter) => highlighter.spans(text, range),
            IncrementalEngine::Markdown(highlighter) => highlighter.spans(text, range),
        }
    }
}

/// (row, column) Point at byte offset in the text.
fn point_at(text: &str, offset: usize) -> tree_sitter::Point {
    let prefix = &text[..offset.min(text.len())];
    let row = prefix.bytes().filter(|byte| *byte == b'\n').count();
    let column = prefix
        .rfind('\n')
        .map(|last| offset - last - 1)
        .unwrap_or(offset);
    tree_sitter::Point::new(row, column)
}

/// Point advanced by the string `s` from Point.
fn advance_point(start: tree_sitter::Point, s: &str) -> tree_sitter::Point {
    let newlines = s.bytes().filter(|byte| *byte == b'\n').count();
    if newlines == 0 {
        tree_sitter::Point::new(start.row, start.column + s.len())
    } else {
        let tail = s.rfind('\n').map(|last| s.len() - last - 1).unwrap_or(0);
        tree_sitter::Point::new(start.row + newlines, tail)
    }
}

/// One outline entry (Cmd+Shift+O). Driven by tree-sitter queries, so it works
/// without an LSP server for every language with an outline query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub name: String,
    /// Short kind label (fn/struct/enum/trait/impl/mod/const, or a Java kind).
    pub kind: &'static str,
    /// Zero-based row.
    pub row: usize,
}

/// Return the outline of `text` for the supported extensions, in definition order.
pub fn outline(text: &str, extension: &str) -> Vec<OutlineItem> {
    match extension {
        "rs" => outline_rust(text),
        "java" => outline_java(text),
        _ => Vec::new(),
    }
}

fn outline_rust(text: &str) -> Vec<OutlineItem> {
    use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator as _};
    let language: tree_sitter::Language = tree_sitter_rust::LANGUAGE.into();
    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    // Each name capture maps to a kind. For `impl` the type name is used as the label.
    const QUERY: &str = r#"
        (function_item name: (identifier) @fn)
        (struct_item name: (type_identifier) @struct)
        (enum_item name: (type_identifier) @enum)
        (trait_item name: (type_identifier) @trait)
        (impl_item type: (type_identifier) @impl)
        (mod_item name: (identifier) @mod)
        (const_item name: (identifier) @const)
        (static_item name: (identifier) @const)
    "#;
    let Ok(query) = Query::new(&language, QUERY) else {
        return Vec::new();
    };
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut items = Vec::new();
    let mut matches = cursor.matches(&query, tree.root_node(), text.as_bytes());
    while let Some(found) = matches.next() {
        for capture in found.captures() {
            let node = capture.node;
            let Ok(name) = node.utf8_text(text.as_bytes()) else {
                continue;
            };
            let kind: &'static str = match names[capture.index as usize] {
                "fn" => "fn",
                "struct" => "struct",
                "enum" => "enum",
                "trait" => "trait",
                "impl" => "impl",
                "mod" => "mod",
                "const" => "const",
                _ => "•",
            };
            items.push(OutlineItem {
                name: name.to_string(),
                kind,
                row: node.start_position().row,
            });
        }
    }
    items.sort_by_key(|item| item.row);
    items
}

/// Java outline using the query from zed-java-eclipse-jdtls (see `queries/java-outline.scm`).
/// `name` supplies the label; the kind is taken from the `item` declaration node.
fn outline_java(text: &str) -> Vec<OutlineItem> {
    use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator as _};
    const QUERY: &str = include_str!("../queries/java-outline.scm");
    let language: tree_sitter::Language = tree_sitter_java::LANGUAGE.into();
    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let Ok(query) = Query::new(&language, QUERY) else {
        return Vec::new();
    };
    let capture_names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut items = Vec::new();
    let mut matches = cursor.matches(&query, tree.root_node(), text.as_bytes());
    while let Some(found) = matches.next() {
        let mut name = None;
        let mut declaration = None;
        for capture in found.captures() {
            match capture_names[capture.index as usize] {
                "name" => name = capture.node.utf8_text(text.as_bytes()).ok(),
                "item" => declaration = Some(capture.node),
                _ => {}
            }
        }
        let (Some(name), Some(declaration)) = (name, declaration) else {
            continue;
        };
        items.push(OutlineItem {
            name: name.to_string(),
            kind: java_outline_kind(declaration.kind()),
            row: declaration.start_position().row,
        });
    }
    items.sort_by_key(|item| item.row);
    items
}

fn java_outline_kind(node_kind: &str) -> &'static str {
    match node_kind {
        "module_declaration" => "module",
        "package_declaration" => "package",
        "class_declaration" => "class",
        "record_declaration" => "record",
        "interface_declaration" => "interface",
        "annotation_type_declaration" => "interface",
        "enum_declaration" => "enum",
        "field_declaration" => "field",
        "constructor_declaration" => "constructor",
        "method_declaration" => "method",
        _ => "•",
    }
}

/// Extension → line comment prefix (⌘/ Minimal table for toggle; to be integrated into M11 language table).
/// Languages with only block comments (html/css/md) are not v1 compatible = None.
pub fn comment_prefix(extension: &str) -> Option<&'static str> {
    match extension {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "c" | "h" | "cpp" | "cc" | "cxx"
        | "hpp" | "go" | "java" | "swift" | "kt" | "json" | "jsonc" => Some("//"),
        "py" | "sh" | "zsh" | "bash" | "rb" | "yml" | "yaml" | "toml" => Some("#"),
        "sql" | "lua" => Some("--"),
        _ => None,
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    #[test]
    fn incremental_matches_full_reparse_after_edits() {
        let mut incremental = IncrementalHighlighter::for_extension("rs").unwrap();
        let v1 = "fn main() { let x = 1; }";
        incremental.reparse_full(v1);
        let full_spans = |text: &str| {
            let mut fresh = IncrementalHighlighter::for_extension("rs").unwrap();
            fresh.reparse_full(text);
            fresh.spans(text, 0..text.len())
        };
        assert_eq!(incremental.spans(v1, 0..v1.len()), full_spans(v1));

        // Single edit of "1" → "\"hello\"" (coordinates before change start=22, old="1")
        let v2 = "fn main() { let x = \"hello\"; }";
        incremental.apply_edit(v2, 20, "1", "\"hello\"");
        assert_eq!(incremental.spans(v2, 0..v2.len()), full_spans(v2));

        // Edit across line breaks
        let v3 = "fn main() { let x = \"hello\";\n    let y = 2; }";
        incremental.apply_edit(v3, 28, "", "\n    let y = 2;");
        assert_eq!(incremental.spans(v3, 0..v3.len()), full_spans(v3));

        // Visible range query = return only within range
        let ranged = incremental.spans(v3, 0..10);
        assert!(ranged.iter().all(|span| span.range.end <= 10));
        assert!(!ranged.is_empty());
    }

    #[test]
    fn markdown_combines_block_inline_and_fenced_rust() {
        let source = concat!(
            "# Beautiful title\n\n",
            "Text with **strong words**, *soft words*, and [a link](https://example.com).\n\n",
            "```rust\nfn main() { let value = \"hello\"; }\n```\n"
        );
        let mut highlighter = IncrementalHighlighter::for_extension("md").unwrap();
        highlighter.reparse_full(source);
        let spans = highlighter.spans(source, 0..source.len());
        let kind_of = |needle: &str| {
            let at = source.find(needle).unwrap();
            spans
                .iter()
                .find(|span| span.range.start <= at && at < span.range.end)
                .map(|span| span.kind)
        };
        assert_eq!(kind_of("Beautiful"), Some(HighlightKind::Heading));
        assert_eq!(kind_of("strong words"), Some(HighlightKind::Strong));
        assert_eq!(kind_of("soft words"), Some(HighlightKind::Emphasis));
        assert_eq!(kind_of("a link"), Some(HighlightKind::Link));
        assert_eq!(kind_of("fn main"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("\"hello\""), Some(HighlightKind::String));
        for pair in spans.windows(2) {
            assert!(
                pair[0].range.end <= pair[1].range.start,
                "span must not overlap"
            );
        }
    }

    #[test]
    fn markdown_incremental_edit_matches_a_fresh_parse() {
        let before = "# Title\n\nA **bold** value.\n";
        let after = "# Title\n\nA **strong** value.\n";
        let start = before.find("bold").unwrap();
        let mut incremental = IncrementalHighlighter::for_extension("markdown").unwrap();
        incremental.reparse_full(before);
        incremental.apply_edit(after, start, "bold", "strong");

        let mut fresh = IncrementalHighlighter::for_extension("md").unwrap();
        fresh.reparse_full(after);
        assert_eq!(
            incremental.spans(after, 0..after.len()),
            fresh.spans(after, 0..after.len())
        );
    }

    #[test]
    fn point_helpers_count_rows_and_columns() {
        let text = "ab\ncde\nf";
        assert_eq!(point_at(text, 0), tree_sitter::Point::new(0, 0));
        assert_eq!(point_at(text, 4), tree_sitter::Point::new(1, 1));
        assert_eq!(point_at(text, 8), tree_sitter::Point::new(2, 1)); // after "f"
        assert_eq!(
            advance_point(tree_sitter::Point::new(1, 2), "xy"),
            tree_sitter::Point::new(1, 4)
        );
        assert_eq!(
            advance_point(tree_sitter::Point::new(1, 2), "x\nyz"),
            tree_sitter::Point::new(2, 2)
        );
    }
}

#[cfg(test)]
mod multilang_tests {
    use super::*;

    #[test]
    fn highlighters_compile_and_produce_spans_for_all_languages() {
        // Non-core samples are appended below only when their feature is on, so `mut` is
        // conditional (same pattern as `updater.rs`).
        #[cfg_attr(
            not(any(
                feature = "lang-cpp",
                feature = "lang-ruby",
                feature = "lang-php",
                feature = "lang-sql",
                feature = "lang-elixir",
                feature = "lang-zig"
            )),
            allow(unused_mut)
        )]
        let mut samples: Vec<(&str, &str)> = vec![
            ("rs", "fn main() { let x = 1; }"),
            ("js", "function f(a) { return a + 1; }"),
            ("ts", "function f(a: number): number { return a; }"),
            ("tsx", "const x = <div className=\"a\">hi</div>;"),
            ("py", "def f(a):\n    return a + 1\n"),
            ("go", "package main\nfunc main() { x := 1 }\n"),
            ("json", "{ \"key\": [1, 2, true] }"),
            ("yml", "key: value\nlist:\n  - 1\n"),
            ("toml", "[table]\nkey = \"value\"\n"),
            ("html", "<html><body class=\"x\">hi</body></html>"),
            ("css", ".cls { color: red; }"),
            ("sh", "#!/bin/sh\nname=world\necho \"hello $name\"\n"),
            ("c", "int main(void) { return 0; }"),
            ("java", "class A { int f() { return 1; } }"),
            ("dockerfile", "FROM alpine\nRUN echo hi\n"),
            ("lua", "local function f(a) return a + 1 end"),
            ("mk", "all: main.o\n\tcc -o app main.o\n"),
            ("cmake", "project(app LANGUAGES C)\n"),
            (
                "proto",
                "syntax = \"proto3\";\nmessage A { string b = 1; }\n",
            ),
            ("graphql", "query A { b(c: 1) { d } }"),
        ];
        // Non-core languages are only sample-tested when their feature is on.
        #[cfg(feature = "lang-cpp")]
        samples.push((
            "cpp",
            "class Thing { public: int value() const { return 1; } };",
        ));
        #[cfg(feature = "lang-ruby")]
        samples.push(("rb", "def f(a)\n  a + 1\nend\n"));
        #[cfg(feature = "lang-php")]
        samples.push(("php", "<?php\nfunction f($a) { return $a + 1; }\n"));
        #[cfg(feature = "lang-sql")]
        samples.push(("sql", "SELECT a FROM t WHERE b = 'c';"));
        #[cfg(feature = "lang-elixir")]
        samples.push(("ex", "defmodule A do\n  def f(a), do: a + 1\nend\n"));
        #[cfg(feature = "lang-zig")]
        samples.push(("zig", "pub fn f(a: u32) u32 { return a + 1; }"));
        for (extension, sample) in samples {
            let highlighter = Highlighter::for_extension(extension)
                .unwrap_or_else(|| panic!("Unable to create highlighter for {extension}"));
            let spans = highlighter.highlight(sample);
            assert!(!spans.is_empty(), "{extension} span is empty");
            // Invariant condition of non-overlapping and ascending order
            for pair in spans.windows(2) {
                assert!(
                    pair[0].range.end <= pair[1].range.start,
                    "{extension} \u{3067}\u{91cd}\u{8907} span"
                );
            }
        }
    }

    #[test]
    fn yaml_values_receive_syntax_kinds() {
        let source = "name: \"mycoder\"\nenabled: true\ncount: 3\n";
        let highlighter = Highlighter::for_extension("yaml").unwrap();
        let spans = highlighter.highlight(source);
        let string_at = source.find("\"mycoder\"").unwrap();
        assert!(spans
            .iter()
            .any(|span| { span.kind == HighlightKind::String && span.range.contains(&string_at) }));
        assert!(!spans.is_empty());
    }

    /// Type of span covering the first byte of `needle` (both engines). None if colorless.
    fn kinds_at(
        language: LanguageId,
        source: &str,
        needle: &str,
    ) -> (Option<HighlightKind>, Option<HighlightKind>) {
        let at = source
            .find(needle)
            .unwrap_or_else(|| panic!("{language:?}: {needle:?} is missing from the sample"));
        let kind_at = |spans: &[HighlightSpan]| {
            spans
                .iter()
                .find(|span| span.range.start <= at && at < span.range.end)
                .map(|span| span.kind)
        };
        let highlighter = Highlighter::for_language(language)
            .unwrap_or_else(|| panic!("Cannot create highlighter for {language:?}"));
        let mut incremental = IncrementalHighlighter::for_language(language)
            .unwrap_or_else(|| panic!("Unable to create incremental highlighter for {language:?}"));
        incremental.reparse_full(source);
        (
            kind_at(&highlighter.highlight(source)),
            kind_at(&incremental.spans(source, 0..source.len())),
        )
    }

    /// `(needle, expectation type)`. None means no color.
    type Expectation<'a> = (&'a str, Option<HighlightKind>);

    /// Verify the type of expectation in both the tree-sitter-highlight path, such as chat, and the incremental path in the editor.
    fn assert_kinds(language: LanguageId, source: &str, expected: &[Expectation]) {
        for (needle, kind) in expected {
            let (highlighted, incremental) = kinds_at(language, source, needle);
            assert_eq!(highlighted, *kind, "{language:?} {needle:?}(Highlighter)");
            assert_eq!(incremental, *kind, "{language:?} {needle:?} (increment)");
        }
    }

    #[test]
    fn added_languages_highlight_keywords_strings_comments_and_numbers() {
        use HighlightKind::{Comment, Function, Keyword, Number, String, Type};
        // Non-core cases are appended below only when their feature is on (see `samples` above).
        #[cfg_attr(
            not(any(
                feature = "lang-ruby",
                feature = "lang-php",
                feature = "lang-sql",
                feature = "lang-elixir",
                feature = "lang-zig"
            )),
            allow(unused_mut)
        )]
        let mut cases: Vec<(LanguageId, &str, &[Expectation])> = vec![
            (
                LanguageId::Java,
                "// greet the user\npublic class Greeter {\n    private static final int COUNT = 42;\n    public String greet(String name) {\n        return \"Hello, \" + name;\n    }\n}\n",
                &[
                    ("// greet", Some(Comment)),
                    ("public class", Some(Keyword)),
                    ("Greeter {", Some(Type)),
                    ("42", Some(Number)),
                    ("String greet", Some(Type)),
                    ("greet(", Some(Function)),
                    ("return", Some(Keyword)),
                    ("\"Hello, \"", Some(String)),
                ],
            ),
            (
                LanguageId::Dockerfile,
                "# build stage\nFROM rust:1.95 AS build\nRUN cargo build --release\nENV PORT=8080\nCMD [\"./mycoder\"]\n",
                &[
                    ("# build", Some(Comment)),
                    ("FROM", Some(Keyword)),
                    ("AS build", Some(Keyword)),
                    ("RUN", Some(Keyword)),
                    ("ENV", Some(Keyword)),
                    ("CMD", Some(Keyword)),
                    ("\"./mycoder\"", Some(String)),
                ],
            ),
            (
                LanguageId::Lua,
                "-- greet the user\nlocal function greet(name)\n  local count = 42\n  return \"Hello, \" .. name\nend\n",
                &[
                    ("-- greet", Some(Comment)),
                    ("local function", Some(Keyword)),
                    ("function greet", Some(Keyword)),
                    ("greet(", Some(Function)),
                    ("42", Some(Number)),
                    ("return", Some(Keyword)),
                    ("\"Hello, \"", Some(String)),
                    ("end\n", Some(Keyword)),
                ],
            ),
            (
                LanguageId::Make,
                "# build everything\ninclude common.mk\nCC := gcc\nifeq ($(OS),Darwin)\n  FLAGS += -O2\nendif\nall: main.o\n\t$(CC) -o app main.o\n",
                &[
                    ("# build", Some(Comment)),
                    ("include", Some(Keyword)),
                    ("ifeq", Some(Keyword)),
                    ("endif", Some(Keyword)),
                ],
            ),
            (
                LanguageId::CMake,
                "# project setup\ncmake_minimum_required(VERSION 3.20)\nset(NAME \"neco\")\nif(APPLE)\n  message(STATUS \"mac\")\nendif()\nfunction(add_neco target)\n  return()\nendfunction()\n",
                &[
                    ("# project", Some(Comment)),
                    ("cmake_minimum_required", Some(Function)),
                    ("\"neco\"", Some(String)),
                    ("if(", Some(Keyword)),
                    ("endif", Some(Keyword)),
                    ("function(", Some(Keyword)),
                    ("add_neco", Some(Function)),
                    ("return", Some(Keyword)),
                ],
            ),
            (
                LanguageId::Protobuf,
                "// user record\nsyntax = \"proto3\";\nmessage User {\n  string name = 1;\n  int32 age = 2;\n}\n",
                &[
                    ("// user", Some(Comment)),
                    ("syntax", Some(Keyword)),
                    ("\"proto3\"", Some(String)),
                    ("message", Some(Keyword)),
                    ("User {", Some(Type)),
                    ("string", Some(Type)),
                    ("1;", Some(Number)),
                ],
            ),
            (
                LanguageId::GraphQl,
                "# fetch a user\nquery GetUser {\n  user(id: \"42\", first: 10, active: true) { name }\n}\n",
                &[
                    ("# fetch", Some(Comment)),
                    ("query", Some(Keyword)),
                    ("\"42\"", Some(String)),
                    ("10", Some(Number)),
                    ("true", Some(Number)),
                ],
            ),
        ];
        // Non-core languages: same assertions, only compiled when their feature is on.
        #[cfg(feature = "lang-ruby")]
        cases.push((
            LanguageId::Ruby,
            "# greet the user\nclass Greeter\n  def greet(name)\n    count = 42\n    puts \"Hello, #{name}\"\n  end\nend\n",
            &[
                ("# greet", Some(Comment)),
                ("class", Some(Keyword)),
                ("Greeter\n", Some(Type)),
                ("def", Some(Keyword)),
                ("greet(", Some(Function)),
                ("42", Some(Number)),
                ("puts", Some(Function)),
                ("\"Hello", Some(String)),
                ("end", Some(Keyword)),
            ],
        ));
        #[cfg(feature = "lang-php")]
        cases.push((
            LanguageId::Php,
            "<?php\n// greet the user\nfunction greet(string $name): string {\n    $count = 42;\n    return \"Hello, \" . $name;\n}\n",
            &[
                ("// greet", Some(Comment)),
                ("function", Some(Keyword)),
                ("greet(", Some(Function)),
                ("string $name", Some(Type)),
                ("42", Some(Number)),
                ("return", Some(Keyword)),
                ("\"Hello, \"", Some(String)),
            ],
        ));
        #[cfg(feature = "lang-sql")]
        cases.push((
            LanguageId::Sql,
            "-- active users\nSELECT id, name FROM users WHERE age > 42 AND name = 'neco';\n",
            &[
                ("-- active", Some(Comment)),
                ("SELECT", Some(Keyword)),
                ("FROM", Some(Keyword)),
                ("WHERE", Some(Keyword)),
                ("AND", Some(Keyword)),
                ("'neco'", Some(String)),
            ],
        ));
        #[cfg(feature = "lang-elixir")]
        cases.push((
            LanguageId::Elixir,
            "# greet the user\ndefmodule Greeter do\n  def greet(name) do\n    count = 42\n    \"Hello, #{name}\"\n  end\nend\n",
            &[
                ("# greet", Some(Comment)),
                ("defmodule", Some(Keyword)),
                ("def greet", Some(Keyword)),
                ("greet(", Some(Function)),
                ("42", Some(Number)),
                ("\"Hello", Some(String)),
                ("end\n", Some(Keyword)),
            ],
        ));
        #[cfg(feature = "lang-zig")]
        cases.push((
            LanguageId::Zig,
            "// greet the user\nconst std = @import(\"std\");\npub fn main() void {\n    const count: u32 = 42;\n    const initial = 'n';\n    std.debug.print(\"Hello {d}\\n\", .{count});\n}\n",
            &[
                ("// greet", Some(Comment)),
                ("'n'", Some(String)),
                ("const std", Some(Keyword)),
                ("pub", Some(Keyword)),
                ("fn", Some(Keyword)),
                ("main", Some(Function)),
                ("u32", Some(Type)),
                ("42", Some(Number)),
                ("\"std\"", Some(String)),
                ("print", Some(Function)),
            ],
        ));
        for (language, source, expected) in cases {
            assert_kinds(language, source, expected);
        }
    }

    #[test]
    fn numbers_and_booleans_use_the_number_kind() {
        // Add `@number` / `@boolean` to syn-num (previously, existing languages were also colorless).
        let cases = [
            (LanguageId::JavaScript, "const answer = 42;\n", "42"),
            (LanguageId::Python, "ratio = 3.14\n", "3.14"),
            (LanguageId::Json, "{\"count\": 7}\n", "7"),
            (LanguageId::Yaml, "enabled: true\n", "true"),
            (LanguageId::Toml, "enabled = false\n", "false"),
        ];
        for (language, source, needle) in cases {
            assert_kinds(language, source, &[(needle, Some(HighlightKind::Number))]);
        }
    }

    #[test]
    fn unevaluated_predicates_and_locals_do_not_paint_every_identifier() {
        // Remove Zig's `((identifier) @type (#lua-match? …))` because the condition cannot be evaluated
        // (If you don't remove it, even lowercase variables will be type-colored).
        #[cfg(feature = "lang-zig")]
        {
            let zig =
                "const std = @import(\"std\");\npub fn main() void {\n    const count: u32 = 42;\n}\n";
            assert_kinds(LanguageId::Zig, zig, &[("count:", None), ("std =", None)]);
        }
        // Ruby's `((identifier) @function.method (#is-not? local))` requires locals analysis.
        #[cfg(feature = "lang-ruby")]
        {
            let ruby = "def greet(name)\n  count = 42\n  count + name.size\nend\n";
            assert_kinds(
                LanguageId::Ruby,
                ruby,
                &[("count =", None), ("count +", None)],
            );
        }
        // `(comment) @comment @spell`'s @spell does not erase the comment color.
        #[cfg(feature = "lang-sql")]
        {
            assert_kinds(
                LanguageId::Sql,
                "-- note\nSELECT 1;\n",
                &[("-- note", Some(HighlightKind::Comment))],
            );
        }
    }
}

#[cfg(test)]
mod outline_tests {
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
}
