use super::LanguageId;
use crate::indent::{newline_plan, newline_plans, NewlinePlan};

fn plan(text: &str, language: LanguageId, offset: usize) -> NewlinePlan {
    newline_plan(text, language, offset, 4).expect("a plan")
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle).expect("needle in text") + needle.len()
}

// ── Rust: structural brackets ──

#[test]
fn rust_brackets_give_one_level_per_open_bracket() {
    let text = "fn main() {";
    let found = plan(text, LanguageId::Rust, text.len());
    assert_eq!(found.insert, "\n    ");
    assert_eq!(found.caret, 5);
    assert_eq!(found.remove_after, 0);

    let nested = "fn main() {\n    if x {";
    assert_eq!(
        plan(nested, LanguageId::Rust, nested.len()).insert,
        "\n        "
    );
}

#[test]
fn rust_closing_bracket_pops_the_stack() {
    // Enter right after `}`: the block is closed, so no level remains.
    let text = "fn main() {\n}";
    let found = plan(text, LanguageId::Rust, text.len());
    assert_eq!(found.insert, "\n", "nothing active at top level");
}

#[test]
fn rust_enter_before_a_closer_aligns_with_the_opener_line() {
    let text = "fn main() {\n    let a = 1;}";
    let offset = text.find('}').unwrap(); // caret before `}`
    let found = plan(text, LanguageId::Rust, offset);
    assert_eq!(
        found.insert, "\n",
        "the closer line aligns with fn's column 0"
    );
    assert_eq!(found.remove_after, 0);

    // Same, with spaces between the caret and the closer: they are trimmed.
    let text = "fn main() {\n    }";
    let offset = text.find('\n').unwrap() + 1; // caret at the start of the `}` line
    let found = plan(text, LanguageId::Rust, offset);
    assert_eq!(found.insert, "\n");
    assert_eq!(found.remove_after, 4, "the skipped indentation is removed");
}

#[test]
fn rust_splits_an_empty_pair() {
    let text = "foo()";
    let offset = text.find('(').unwrap() + 1;
    let found = plan(text, LanguageId::Rust, offset);
    assert_eq!(found.insert, "\n    \n");
    assert_eq!(found.caret, 5, "caret lands on the inner line");
    assert_eq!(found.remove_after, 0);

    // Existing whitespace between the pair is removed; the edit shape reproduces it.
    let text = "foo( )";
    let offset = text.find('(').unwrap() + 1;
    let found = plan(text, LanguageId::Rust, offset);
    assert_eq!(found.remove_after, 1);
    let mut edited = text.to_string();
    edited.replace_range(offset..offset + found.remove_after, &found.insert);
    assert_eq!(edited, "foo(\n    \n)");
}

#[test]
fn rust_brackets_inside_strings_do_not_indent() {
    let text = "let s = \"{\";";
    assert_eq!(plan(text, LanguageId::Rust, text.len()).insert, "\n");
}

#[test]
fn rust_preserves_the_caret_line_indentation_without_a_context() {
    let text = "    let a = 1;";
    assert_eq!(plan(text, LanguageId::Rust, text.len()).insert, "\n    ");
}

// ── Python: constructs ──

#[test]
fn python_suite_openers_indent_the_body() {
    // Caret right after the header line's colon (no trailing newline yet).
    for header in [
        "if x:",
        "def f():",
        "for a in b:",
        "try:",
        "while x:",
        "with x:",
        "match x:",
    ] {
        assert_eq!(
            plan(header, LanguageId::Python, header.len()).insert,
            "\n    ",
            "{header}"
        );
    }
}

#[test]
fn python_nests_constructs_and_brackets() {
    let text = "def f():\n    if x:";
    assert_eq!(
        plan(text, LanguageId::Python, text.len()).insert,
        "\n        "
    );
    // A dict opened inside an if: one construct + one bracket.
    let text = "if x:\n    d = {";
    assert_eq!(
        plan(text, LanguageId::Python, text.len()).insert,
        "\n        "
    );
}

#[test]
fn python_case_body_is_two_levels_below_match() {
    let text = "match x:\n    case 1:";
    assert_eq!(
        plan(text, LanguageId::Python, text.len()).insert,
        "\n        "
    );
}

#[test]
fn python_branch_suffix_aligns_with_the_construct() {
    // Caret on the fresh body line, before a typed-out `else:`.
    let text = "if x:\n    pass\n    else:";
    let offset = text.find("    else:").unwrap();
    let found = plan(text, LanguageId::Python, offset);
    assert_eq!(found.insert, "\n", "`else` aligns with `if` at column 0");
    assert_eq!(found.remove_after, 4);

    // `except` behaves the same — also when the wrong indentation makes it parse as ERROR.
    let text = "try:\n    pass\n    except E:";
    let offset = text.find("    except").unwrap();
    assert_eq!(plan(text, LanguageId::Python, offset).insert, "\n");
}

#[test]
fn python_body_lines_keep_their_indent_after_the_block() {
    // Enter at the end of the only body line: the construct closed there, but the line's
    // own indentation carries the next statement.
    let text = "if x:\n    pass";
    let offset = at(text, "pass");
    assert_eq!(plan(text, LanguageId::Python, offset).insert, "\n    ");
    // A dedented line means the next line dedents too.
    let text = "if x:\n    pass\nnext\n";
    assert_eq!(plan(text, LanguageId::Python, text.len()).insert, "\n");
}

// ── Bash / Lua: ERROR-recovered openers ──

#[test]
fn bash_incomplete_constructs_indent_via_the_grammar() {
    // `if [ -f x ]; then` parses as if_statement with a missing zero-width `fi`.
    let text = "if [ -f x ]; then";
    assert_eq!(plan(text, LanguageId::Bash, text.len()).insert, "\n    ");
    // `while true; do` keeps a missing `done`.
    let text = "while true; do";
    assert_eq!(plan(text, LanguageId::Bash, text.len()).insert, "\n    ");
    // A brace function still indents through the structural `{`.
    let text = "f() {";
    assert_eq!(plan(text, LanguageId::Bash, text.len()).insert, "\n    ");
}

#[test]
fn bash_error_recovered_openers_indent() {
    // `if [ -f x ]` with no `then` parses as ERROR carrying a direct `if` token.
    let text = "if [ -f x ]";
    assert_eq!(plan(text, LanguageId::Bash, text.len()).insert, "\n    ");
    let text = "case $x in";
    assert_eq!(plan(text, LanguageId::Bash, text.len()).insert, "\n    ");
}

#[test]
fn lua_error_recovered_openers_indent() {
    let text = "if x then";
    assert_eq!(plan(text, LanguageId::Lua, text.len()).insert, "\n    ");
    let text = "repeat";
    assert_eq!(plan(text, LanguageId::Lua, text.len()).insert, "\n    ");
}

#[test]
fn lua_complete_constructs_indent_the_body() {
    // Half-typed `function f(a)`: the declaration is still open (missing `end`).
    let text = "function f(a)";
    assert_eq!(plan(text, LanguageId::Lua, text.len()).insert, "\n    ");
}

#[test]
fn lua_branch_suffix_aligns_with_the_construct() {
    let text = "repeat\n  a\n  until";
    let offset = text.find("  until").unwrap();
    let found = plan(text, LanguageId::Lua, offset);
    assert_eq!(found.insert, "\n", "`until` aligns with `repeat`");
    assert_eq!(found.remove_after, 2);
}

// ── YAML / HTML ──

#[test]
fn yaml_mapping_nests_by_pair() {
    let text = "root:\n  child:";
    assert_eq!(
        plan(text, LanguageId::Yaml, text.len()).insert,
        "\n        "
    );
    // A fresh sequence item is open on its bare `-` (its pair is still open too).
    let text = "list:\n  -";
    assert_eq!(
        plan(text, LanguageId::Yaml, text.len()).insert,
        "\n        "
    );
}

#[test]
fn html_start_tags_indent_and_void_tags_do_not() {
    let text = "<div>";
    assert_eq!(plan(text, LanguageId::Html, text.len()).insert, "\n    ");
    let text = "<br>";
    assert_eq!(plan(text, LanguageId::Html, text.len()).insert, "\n");
    // Self-closing tags are ignored too.
    let text = "<img />";
    assert_eq!(plan(text, LanguageId::Html, text.len()).insert, "\n");
}

// ── CMake ──

#[test]
fn cmake_blocks_and_elseif_align() {
    let text = "if(X)";
    assert_eq!(plan(text, LanguageId::CMake, text.len()).insert, "\n    ");
    // Enter before `elseif` aligns with `if`.
    let text = "if(X)\n    elseif(Y)";
    let offset = text.find("    elseif").unwrap();
    let found = plan(text, LanguageId::CMake, offset);
    assert_eq!(found.insert, "\n");
    assert_eq!(found.remove_after, 4);
    // The elseif body sits one level below the elseif line (outdent before indent).
    let text = "if(X)\n  elseif(Y)";
    assert_eq!(plan(text, LanguageId::CMake, text.len()).insert, "\n      ");
}

// ── Dockerfile / Make / fallback ──

#[test]
fn dockerfile_continuation_lines_indent() {
    let text = "RUN apt update \\";
    assert_eq!(
        plan(text, LanguageId::Dockerfile, text.len()).insert,
        "\n    "
    );
    let text = "RUN apt update";
    assert_eq!(plan(text, LanguageId::Dockerfile, text.len()).insert, "\n");
}

#[test]
fn make_preserves_recipe_tabs_and_colons() {
    let text = "\ttarget: deps";
    assert_eq!(plan(text, LanguageId::Make, text.len()).insert, "\n\t");
    let text = "target:";
    assert_eq!(plan(text, LanguageId::Make, text.len()).insert, "\n");
}

#[test]
fn languages_without_a_query_fall_back() {
    assert_eq!(newline_plan("a\nb", LanguageId::Markdown, 3, 4), None);
    // Batch form matches the single form.
    let plans = newline_plans("if x:", LanguageId::Python, &[5], 4);
    assert_eq!(plans, vec![Some(plan("if x:", LanguageId::Python, 5))]);
    assert!(newline_plans("x", LanguageId::Python, &[], 4).is_empty());
}

#[test]
fn json_and_toml_and_css_use_brackets() {
    let text = "{\n  \"a\": [";
    assert_eq!(
        plan(text, LanguageId::Json, text.len()).insert,
        "\n        "
    );
    let text = "[table]\ncity = { x = 1, y = ";
    assert_eq!(plan(text, LanguageId::Toml, text.len()).insert, "\n    ");
    let text = ".card {";
    assert_eq!(plan(text, LanguageId::Css, text.len()).insert, "\n    ");
}

#[cfg(feature = "lang-ruby")]
mod ruby_tests {
    use super::*;

    fn plan(text: &str, offset: usize) -> NewlinePlan {
        newline_plan(text, LanguageId::Ruby, offset, 4).expect("a plan")
    }

    #[test]
    fn ruby_constructs_indent_the_body() {
        // A bare opener parses as ERROR carrying the keyword token.
        for header in [
            "def f", "if x", "while x", "case x", "begin", "class C", "module M",
        ] {
            assert_eq!(plan(header, header.len()).insert, "\n    ", "{header}");
        }
    }

    #[test]
    fn ruby_end_suffix_aligns_with_the_construct() {
        let text = "if x\n  a\n  end";
        let offset = text.find("  end").unwrap();
        let found = plan(text, offset);
        assert_eq!(found.insert, "\n");
        assert_eq!(found.remove_after, 2);
    }
}

#[cfg(feature = "lang-sql")]
mod sql_tests {
    use super::*;

    #[test]
    fn sql_case_stays_open_without_end() {
        let text = "SELECT CASE WHEN x THEN 1";
        let found = newline_plan(text, LanguageId::Sql, text.len(), 4).expect("a plan");
        assert_eq!(
            found.insert, "\n    ",
            "the missing keyword_end keeps CASE open"
        );
    }
}

#[cfg(feature = "lang-elixir")]
mod elixir_tests {
    use super::*;

    #[test]
    fn elixir_do_blocks_indent() {
        let text = "if x do";
        let found = newline_plan(text, LanguageId::Elixir, text.len(), 4).expect("a plan");
        assert_eq!(found.insert, "\n    ", "trailing `do` keeps the block open");
    }
}
