//! Rows of the quick-tools gallery: local transforms and "Ask Agent" instructions.

/// Local (LSP-independent) actions of the quick-tools launcher: TRANSFORM edits the
/// selection in place, LINES utilities map the whole lines a selection touches (a caret
/// maps the whole file).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalAction {
    UpperCase,
    LowerCase,
    SortAsc,
    SortDesc,
    /// LINES utilities (see [`editor_core::LineUtility`]): a selection maps the whole lines it
    /// touches, otherwise the whole file.
    DedupeLines,
    ReverseLines,
    TrimTrailing,
    RemoveBlankLines,
    NumberLines,
}

/// The "Ask Agent" ⌘. rows: which instruction is placed above the quoted selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentAsk {
    Explain,
    Tests,
    Refactor,
}

impl AgentAsk {
    /// i18n key of the row label.
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Explain => "tools.ask_explain",
            Self::Tests => "tools.ask_tests",
            Self::Refactor => "tools.ask_refactor",
        }
    }

    /// i18n key of the instruction placed above the quote in the composer.
    pub(crate) fn prompt_key(self) -> &'static str {
        match self {
            Self::Explain => "tools.ask_explain_prompt",
            Self::Tests => "tools.ask_tests_prompt",
            Self::Refactor => "tools.ask_refactor_prompt",
        }
    }
}

impl LocalAction {
    /// i18n key of the row label.
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::UpperCase => "tools.action_uppercase",
            Self::LowerCase => "tools.action_lowercase",
            Self::SortAsc => "tools.action_sort_asc",
            Self::SortDesc => "tools.action_sort_desc",
            Self::DedupeLines => "tools.action_dedupe",
            Self::ReverseLines => "tools.action_reverse",
            Self::TrimTrailing => "tools.action_trim_trailing",
            Self::RemoveBlankLines => "tools.action_remove_blank",
            Self::NumberLines => "tools.action_number",
        }
    }

    /// Hidden search synonyms (type-to-filter matches label + these).
    pub(crate) fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::UpperCase => &["upper case", "caps", "capitalize"],
            Self::LowerCase => &["lower case"],
            Self::SortAsc => &["order", "a-z", "az", "ascending"],
            Self::SortDesc => &["order", "z-a", "za", "descending", "reverse"],
            Self::DedupeLines => &["duplicate", "unique", "collapse"],
            Self::ReverseLines => &["flip", "invert order"],
            Self::TrimTrailing => &["whitespace", "trailing spaces", "clean"],
            Self::RemoveBlankLines => &["empty lines", "delete blanks"],
            Self::NumberLines => &["line numbers", "counter", "prefix"],
        }
    }
}
