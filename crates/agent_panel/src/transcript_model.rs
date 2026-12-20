use super::*;

/// Identity of a selectable transcript region (entry index, then a sequence number within that entry).
/// Tuple order equals top-to-bottom screen order. Even when one entry splits into several markdown blocks, selection
/// stays intact because we look not only at the entry index but also at the block sequence number.
///
/// The key point: it is **not registration order**. `list` draws only the visible range, but also draws off-screen entries
/// in a "measure-only" pass to learn their height. Moreover, while tail-following it draws from bottom to top,
/// so registration order does not match screen order (the cause of the 2026-09-11 crash).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct RegionId {
    /// Index of the transcript item (i.e. entry).
    pub(crate) item: usize,
    /// Order in which it was pushed within that entry (one per markdown block).
    pub(crate) sub: usize,
}

/// A selectable transcript region (rebuilt every frame, M13).
/// One transcript link (byte range fixed at render time plus a resolved destination).
///
/// Detection uses `ui::links` (shared with the terminal), but **the decision to linkify is made here**: in measurements,
/// about 80% of path-looking tokens are non-paths such as `0.5`, `v0.1.17`, or `ja/en`, so
/// only those resolvable via the project index or found on disk get underlined (2026-09-16, JOURNAL).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct TranscriptLink {
    pub(crate) range: Range<usize>,
    pub(crate) destination: LinkDestination,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum LinkDestination {
    /// Open in the OS default browser.
    Url(SharedString),
    /// Open in mycoder (`line`/`column` are 1-based).
    File {
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
    },
}

/// Small LRU from block body hash → resolved link list (avoids rescanning and re-resolving on every render).
#[derive(Default)]
pub(crate) struct TranscriptLinkCache {
    pub(crate) items: HashMap<ContentCacheKey, (SharedString, Rc<Vec<TranscriptLink>>)>,
    pub(crate) order: VecDeque<ContentCacheKey>,
}

impl TranscriptLinkCache {
    pub(crate) const CAPACITY: usize = 256;
}

pub(crate) struct SelectableRegion {
    /// Identity determined by on-screen position. Selection ranges are compared in this order.
    pub(crate) id: RegionId,
    /// The displayed text itself (copies are sliced from here; offsets are relative to this text).
    pub(crate) text: SharedString,
    /// Persistent View in the hash cache; the latest TextLayout is read at hit-test time.
    pub(crate) styled: Entity<CachedStyledTextView>,
    /// Rectangle **actually painted** (recorded at paint time). `None` = not on screen this frame
    /// (i.e. only pushed during `list`'s measure-only pass). Hit testing looks only at regions with this set.
    pub(crate) bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Links inside this region (byte ranges relative to this text). Used for click hit testing.
    pub(crate) links: Rc<Vec<TranscriptLink>>,
}

/// Index array of pushed regions in **screen order (id order)**. If the same id is pushed twice
/// (`list` draws the same entry twice: once for request_layout measurement and once for prepaint),
/// keep the painted one and collapse to a single entry.
pub(crate) fn ordered_region_indices(regions: &[SelectableRegion]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..regions.len()).collect();
    // For the same id, put the one with bounds (i.e. painted) first so dedup drops the later one.
    indices.sort_by_key(|&index| (regions[index].id, regions[index].bounds.get().is_none()));
    indices.dedup_by_key(|&mut index| regions[index].id);
    indices
}

/// A pass-through element that only records the rectangle where its child (selectable text) was **actually painted**. Layout
/// simply returns the child's `LayoutId`, so wrapping it changes neither wrapping nor appearance. `list`'s measure-only pass
/// runs neither prepaint nor paint, so whether this record exists tells us whether the region is on screen.
/// We record at paint rather than prepaint because prepaint can be rewound when autoscroll is retried
/// (`window.transact`).
pub(crate) struct RecordedBounds {
    pub(crate) child: AnyElement,
    pub(crate) bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Element for RecordedBounds {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        self.bounds.set(Some(bounds));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct SyntaxCacheKey {
    pub(crate) language: lang::LanguageId,
    pub(crate) content_hash: u64,
    pub(crate) len: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ContentCacheKey {
    pub(crate) content_hash: u64,
    pub(crate) len: usize,
}

pub(crate) fn content_cache_key(text: &str) -> ContentCacheKey {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    ContentCacheKey {
        content_hash: hasher.finish(),
        len: text.len(),
    }
}

// Each render cache limits not only the number of entries but also the total input text. This is not a
// measured heap figure, but it prevents amplification from holding hundreds of generations of long stream prefixes.
pub(crate) const TRANSCRIPT_CACHE_SOURCE_BYTES: usize = 512 * 1024;

/// Small LRU that reuses CommonMark parse results by body hash. Partial stream fragments are also evicted
/// oldest-first under the limit, so the cache does not grow without bound even on long turns.
#[derive(Default)]
pub(crate) struct MarkdownBlockCache {
    pub(crate) blocks: HashMap<ContentCacheKey, (SharedString, Arc<Vec<markdown::Block>>)>,
    pub(crate) order: VecDeque<ContentCacheKey>,
}

impl MarkdownBlockCache {
    pub(crate) const CAPACITY: usize = 192;

    pub(crate) fn parse(&mut self, text: &str) -> Arc<Vec<markdown::Block>> {
        let key = content_cache_key(text);
        if let Some((source, blocks)) = self.blocks.get(&key) {
            if source.as_ref() == text {
                return blocks.clone();
            }
        }
        let blocks = Arc::new(markdown::parse(text));
        if text.len() > TRANSCRIPT_CACHE_SOURCE_BYTES {
            return blocks;
        }
        while self.order.len() >= Self::CAPACITY
            || self.order.iter().map(|key| key.len).sum::<usize>() + text.len()
                > TRANSCRIPT_CACHE_SOURCE_BYTES
        {
            if let Some(expired) = self.order.pop_front() {
                self.blocks.remove(&expired);
            }
        }
        self.order.push_back(key);
        self.blocks
            .insert(key, (SharedString::from(text.to_owned()), blocks.clone()));
        blocks
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct StyledTextCacheKey {
    pub(crate) content: ContentCacheKey,
    pub(crate) styles_hash: u64,
    pub(crate) styles_len: usize,
    /// Reuse body layout even when the visible range or draw order changes.
    pub(crate) region: RegionId,
    /// List may build the same region once for measurement and once for painting.
    /// Count only within that region so the same View is not used twice in a frame.
    pub(crate) occurrence: usize,
}

/// An independent View per body hash. The Entity render cache holds `StyledText` and the shaped/wrapped layout,
/// so the body Entity is not rebuilt even when the parent transcript redraws for its 1Hz display.
pub(crate) struct CachedStyledTextView {
    pub(crate) text: SharedString,
    pub(crate) base_highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub(crate) selection: Option<(Range<usize>, HighlightStyle)>,
    pub(crate) layout: TextLayout,
}

impl CachedStyledTextView {
    pub(crate) fn set_selection(
        &mut self,
        selection: Option<(Range<usize>, HighlightStyle)>,
        cx: &mut Context<Self>,
    ) {
        if self.selection == selection {
            return;
        }
        self.selection = selection;
        cx.notify();
    }
}

impl Render for CachedStyledTextView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let highlights = snap_highlights_to_char_boundaries(
            &self.text,
            gpui::combine_highlights(self.base_highlights.clone(), self.selection.clone())
                .collect(),
        );
        let mut styled = StyledText::new(self.text.clone());
        if !highlights.is_empty() {
            styled = styled.with_highlights(highlights);
        }
        self.layout = styled.layout().clone();
        styled
    }
}

#[derive(Default)]
pub(crate) struct StyledTextEntityCache {
    pub(crate) items: HashMap<
        StyledTextCacheKey,
        (
            SharedString,
            Vec<(Range<usize>, HighlightStyle)>,
            Entity<CachedStyledTextView>,
        ),
    >,
    pub(crate) order: VecDeque<StyledTextCacheKey>,
    /// Cleared each frame. It distinguishes only duplicate measurements of the same item and does not depend on other items coming or going.
    pub(crate) occurrences: HashMap<RegionId, usize>,
}

impl StyledTextEntityCache {
    pub(crate) const CAPACITY: usize = 512;
}

/// The prefix of generated text typed so far (the first `reveal` characters). If everything is visible, return the original
/// `SharedString` as-is (a clone, with no reallocation); otherwise cut by character boundaries.
pub(crate) fn revealed_prefix(text: &SharedString, reveal: usize) -> SharedString {
    if reveal >= text.chars().count() {
        text.clone()
    } else {
        text.chars().take(reveal).collect::<String>().into()
    }
}

/// Nearest UTF-8 character boundary at or below `index` (rounded inward).
pub(crate) fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Nearest UTF-8 character boundary at or above `index` (rounded inward).
pub(crate) fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    let len = text.len();
    if index >= len {
        return len;
    }
    while index < len && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// gpui's `compute_runs` → `layout_line` aborts the entire process via `split_at` if a run boundary does not land on a
/// UTF-8 character boundary of the body, or lies outside it (in release, `compute_runs`'s `debug_assert` does not fire).
/// Highlight sources (tree-sitter, markdown, or selection offsets reused across renders) cannot be guaranteed
/// to match the body exactly on every path, so right before passing to gpui we round each run's endpoints inward to
/// character boundaries (start to the next boundary, end to the previous), and drop collapsed/out-of-range runs. gpui is a
/// pinned dependency outside our control and cannot be modified, so the guard lives at this seam.
pub(crate) fn snap_highlights_to_char_boundaries(
    text: &str,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let len = text.len();
    highlights
        .into_iter()
        .filter_map(|(range, style)| {
            let start = ceil_char_boundary(text, range.start.min(len));
            let end = floor_char_boundary(text, range.end.min(len));
            (start < end).then_some((start..end, style))
        })
        .collect()
}

/// Small LRU so ACP redraws (streaming, mascot clock) do not reparse the same code.
/// Query/grammar objects are also built only once per language.
pub(crate) enum CachedSyntaxHighlighter {
    Standard(lang::Highlighter),
    Markdown(lang::IncrementalHighlighter),
}

impl CachedSyntaxHighlighter {
    pub(crate) fn new(language: lang::LanguageId) -> Option<Self> {
        if language == lang::LanguageId::Markdown {
            lang::IncrementalHighlighter::for_language(language).map(Self::Markdown)
        } else {
            lang::Highlighter::for_language(language).map(Self::Standard)
        }
    }

    pub(crate) fn highlight(&mut self, text: &str) -> Vec<lang::HighlightSpan> {
        match self {
            Self::Standard(highlighter) => highlighter.highlight(text),
            Self::Markdown(highlighter) => {
                highlighter.reparse_full(text);
                highlighter.spans(text, 0..text.len())
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct SyntaxHighlightCache {
    pub(crate) highlighters: HashMap<lang::LanguageId, CachedSyntaxHighlighter>,
    pub(crate) spans: HashMap<SyntaxCacheKey, Vec<lang::HighlightSpan>>,
    pub(crate) order: VecDeque<SyntaxCacheKey>,
}

impl SyntaxHighlightCache {
    pub(crate) const CAPACITY: usize = 256;

    pub(crate) fn highlight(
        &mut self,
        language: lang::LanguageId,
        text: &str,
    ) -> Vec<lang::HighlightSpan> {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let key = SyntaxCacheKey {
            language,
            content_hash: hasher.finish(),
            len: text.len(),
        };
        if let Some(spans) = self.spans.get(&key) {
            return spans.clone();
        }
        if let std::collections::hash_map::Entry::Vacant(e) = self.highlighters.entry(language) {
            let Some(highlighter) = CachedSyntaxHighlighter::new(language) else {
                return Vec::new();
            };
            e.insert(highlighter);
        }
        let spans = self
            .highlighters
            .get_mut(&language)
            .map(|highlighter| highlighter.highlight(text))
            .unwrap_or_default();
        let span_bytes = spans.capacity() * std::mem::size_of::<lang::HighlightSpan>();
        const SPAN_BYTES: usize = 2 * 1024 * 1024;
        if span_bytes > SPAN_BYTES {
            return spans;
        }
        while self.order.len() >= Self::CAPACITY
            || self
                .spans
                .values()
                .map(|spans| spans.capacity() * std::mem::size_of::<lang::HighlightSpan>())
                .sum::<usize>()
                + span_bytes
                > SPAN_BYTES
        {
            if let Some(expired) = self.order.pop_front() {
                self.spans.remove(&expired);
            }
        }
        self.order.push_back(key);
        self.spans.insert(key, spans.clone());
        spans
    }
}

/// One point of a transcript drag selection (region id, byte within region). Comparing tuples =
/// top-to-bottom screen order (`RegionId` follows screen order, so ordering stays stable even if registration order changes).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct TranscriptPoint {
    pub(crate) region: RegionId,
    pub(crate) offset: usize,
}

/// Drag selection in the transcript (across entries, M13). GPUI has no selection primitive, so we implement it ourselves:
/// hit-test with `StyledText`'s `TextLayout::index_for_position` and draw the selection with a highlight background.
pub(crate) struct TranscriptSelection {
    pub(crate) start: TranscriptPoint,
    pub(crate) end: TranscriptPoint,
    pub(crate) selecting: bool,
}

impl TranscriptSelection {
    pub(crate) fn normalized(&self) -> (TranscriptPoint, TranscriptPoint) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

/// Byte range of the word containing byte `offset` in `text` (double-click selection, 2026-08-18). Alphanumerics/`_`/CJK are
/// word characters; everything else and whitespace are separators. Off a word, returns the empty range `(offset, offset)`. Transcript regions are
/// `SharedString` rather than a Rope, so the same rules as `editor_core::word_range_at` were ported to `&str`.
pub(crate) fn word_range_in(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let is_word = |character: char| {
        (character.is_alphanumeric() || character == '_') && !character.is_whitespace()
    };
    // Do not select if the char immediately before or after the caret is not a word char (double-click on a symbol or whitespace).
    let after = text[offset..].chars().next();
    let before = text[..offset].chars().next_back();
    if !(after.map(is_word).unwrap_or(false) || before.map(is_word).unwrap_or(false)) {
        return (offset, offset);
    }
    let mut start = offset;
    for character in text[..offset].chars().rev() {
        if is_word(character) {
            start -= character.len_utf8();
        } else {
            break;
        }
    }
    let mut end = offset;
    for character in text[offset..].chars() {
        if is_word(character) {
            end += character.len_utf8();
        } else {
            break;
        }
    }
    (start, end)
}
