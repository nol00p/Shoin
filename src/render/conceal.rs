//! Concealment — the Obsidian live-preview model.
//!
//! THE INVARIANT: the active lines (the cursor's in Insert mode, a Visual
//! selection's) are rendered 1:1 with their source; every other line may
//! conceal markup, the cursor's in Normal mode included (`layout.reveal`).
//!
//! Both directions of the mapping are asked for: SCREEN -> SOURCE
//! (`source_col`) for mouse click-to-position, and SOURCE -> SCREEN
//! (`display_index`) for the caret on a concealed line, which only ever rests
//! where `drawn_at` says. Frame overlays (search matches, the selection,
//! focus dim) are applied in SOURCE coordinates before `render` remaps them,
//! so they need no mapping of their own.

use std::cell::OnceCell;
use std::ops::Range;

use crate::config::schema::GlyphConfig;
use crate::input::mode::Mode;
use crate::text::cursor::Cursor;

use super::indent;
use super::quote;
use super::layout::{cell_width_at, cells_from, display_width, tab_stop, text_width_from};
use super::markdown::block::{BlockKind, Marker};
use super::markdown::inline::InlineSpan;
use super::math::symbols::{accent_command, env_delims, math_escape, subscript_char, superscript_char, symbol, text_of, MathAlphabet, OPERATORS};
use super::theme::{Attrs, Color, Style, Theme};
use super::StyledSpan;

/// One display-only transformation of a source range.
#[derive(Clone, Debug, PartialEq)]
pub enum Conceal {
    /// Drop these source chars from the frame entirely.
    Hide(Range<usize>),
    /// Draw this string in place of the range. Used for glyph substitution
    /// (`- ` -> ` `, `> ` -> `▎ `) and indent guides.
    ///
    /// `style` overrides what the glyph inherits: a quote bar should wear
    /// `theme.quote_bar` and a ticked task box `theme.task_done`, not the dim
    /// marker style of the source it replaces. `None` keeps the inherited one.
    Replace {
        range: Range<usize>,
        text: String,
        style: Option<Style>,
    },
}

impl Conceal {
    pub fn range(&self) -> &Range<usize> {
        match self {
            Conceal::Hide(r) => r,
            Conceal::Replace { range, .. } => range,
        }
    }

    /// A replacement with no style of its own.
    fn plain(range: Range<usize>, text: String) -> Self {
        Conceal::Replace {
            range,
            text,
            style: None,
        }
    }
}

/// Where a conceal op comes from, which decides whether it can move the
/// line's text when the cursor reveals it (`ConcealMap::leading_shift`).
///
/// No `Default`: every op is tagged where it is built, so a new kind of op
/// has to say which it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Line structure, at the start of the line: heading `#`s, quote bars,
    /// list markers, task boxes, indent guides, and a fence or rule drawn
    /// across the whole line. Only these shift a revealed line.
    Block,
    /// Styling inside the text: emphasis, code span and link markers, math
    /// (inline or a display block's line), escapes. These never shift it.
    Inline,
}

/// What concealment needs to know beyond the line itself: the glyphs to
/// substitute, the colors they wear, and the width a full-line rule spans.
pub struct ConcealCtx<'a> {
    pub glyphs: &'a GlyphConfig,
    pub theme: &'a Theme,
    /// The text measure in cells — a fence delimiter conceals to a rule this
    /// wide, so an entry built with it is only valid at that measure.
    pub measure: u16,
    /// Columns per indent level, for the indent guides.
    pub tab_width: usize,
}

/// Built per line; drawn for every line not in the active set. On an active
/// line the source is drawn as it is and the map is not used.
#[derive(Clone, Default)]
pub struct ConcealMap {
    /// Sorted by start, non-overlapping. Enforced by `build`, asserted in tests.
    pub ops: Vec<Conceal>,
    /// The [`Origin`] of each op in `ops`, index for index.
    origins: Vec<Origin>,
    /// Built when a frame first needs to seek into the concealed line.
    display_index: OnceCell<Box<DisplayIndex>>,
}

const REPLACEMENT_STEP: usize = 256;

#[derive(Clone)]
struct DisplayIndex {
    ends: Vec<usize>,
    /// Byte offsets every REPLACEMENT_STEP chars in long non-ASCII replacements.
    replacement_bytes: Vec<(usize, Vec<usize>)>,
}

struct DisplayRun {
    source: Range<usize>,
    display: Range<usize>,
    replacement: Option<(usize, usize)>,
}

/// The set of lines rendered raw this frame.
///
/// Insert (and every mode with `layout.reveal = "cursor"`) -> the cursor's line.
/// Visual/VisualLine -> every line the selection touches, so you always see
///                      the exact source you are about to operate on.
/// Normal with `layout.reveal = "insert"` -> none, but a line a search hit in
///                      hidden text revealed (`App::active_set` decides).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ActiveSet {
    pub start: usize,
    /// Inclusive.
    pub end: usize,
}

impl ActiveSet {
    /// No line at all: past the end of any document. Read-only mode and
    /// `--render`, where there is no cursor for a line to be revealed under.
    pub fn none() -> Self {
        ActiveSet { start: usize::MAX, end: usize::MAX }
    }

    pub fn compute(mode: &Mode, cursor: &Cursor, selection_anchor: Option<Cursor>) -> Self {
        match (mode, selection_anchor) {
            (Mode::Visual | Mode::VisualLine, Some(anchor)) => ActiveSet {
                start: anchor.line.min(cursor.line),
                end: anchor.line.max(cursor.line),
            },
            _ => ActiveSet {
                start: cursor.line,
                end: cursor.line,
            },
        }
    }

    pub fn contains(&self, line: usize) -> bool {
        line >= self.start && line <= self.end
    }
}

impl ConcealMap {
    /// Derive the conceal set from inline spans and block kind.
    ///
    /// `outer - inner` of each inline span IS the conceal set — the scanner
    /// already computed it, so there is no second parsing pass. Block-level
    /// markers (`## `, `> `, `- `) contribute `Hide` or `Replace` ops of their own.
    pub fn build(line: &str, block: &BlockKind, spans: &[InlineSpan], ctx: &ConcealCtx) -> Self {
        let chars: Vec<char> = line.chars().collect();
        let mut marks: Vec<Conceal> = Vec::new();
        let mut inline: Vec<Conceal> = Vec::new();

        // A display block's line is all math: inline styling, not structure.
        if *block == BlockKind::MathBlock {
            math_block_ops(&chars, &mut inline);
        } else {
            block_ops(&chars, block, ctx, 0, &mut marks);
        }

        // Inline: the markers are exactly `outer - inner`, already computed by
        // the scanner — no second parse.
        for sp in spans {
            if sp.inner.start > sp.outer.start {
                inline.push(Conceal::Hide(sp.outer.start..sp.inner.start));
            }
            if sp.outer.end > sp.inner.end {
                inline.push(Conceal::Hide(sp.inner.end..sp.outer.end));
            }
            if sp.kind == crate::render::markdown::inline::Inline::Latex {
                let inner: String = chars[sp.inner.clone()].iter().collect();
                let text = render_latex(&inner);
                if text != inner {
                    inline.push(Conceal::Replace {
                        range: sp.inner.clone(),
                        text,
                        style: None,
                    });
                }
            }
        }

        // Sort and drop any overlap (block vs inline never overlap in practice,
        // but the invariant must hold regardless). The sort is stable, so a
        // block op wins a tie.
        let mut ops: Vec<(Origin, Conceal)> = marks
            .into_iter()
            .map(|op| (Origin::Block, op))
            .chain(inline.into_iter().map(|op| (Origin::Inline, op)))
            .collect();
        ops.sort_by_key(|(_, o)| o.range().start);
        let mut map = ConcealMap::default();
        let mut last_end = 0usize;
        for (origin, op) in ops {
            if op.range().start >= last_end {
                last_end = op.range().end;
                map.ops.push(op);
                map.origins.push(origin);
            }
        }
        map
    }

    /// The LEADING RUN: the block-marker ops the line opens with. It ends at
    /// the first inline op or at visible text, whichever comes first: past
    /// either, the line's body has begun.
    fn leading_run<'a>(&'a self, chars: &'a [char]) -> impl Iterator<Item = &'a Conceal> + 'a {
        let mut src = 0usize;
        self.ops
            .iter()
            .zip(&self.origins)
            .take_while(move |(op, origin)| {
                let r = op.range();
                let open = **origin == Origin::Block && chars[src..r.start].iter().all(|c| c.is_whitespace());
                if open {
                    src = r.end;
                }
                open
            })
            .map(|(op, _)| op)
    }

    /// Which SOURCE column a display column maps to, for mouse
    /// click-to-position. A click inside a hidden or replaced
    /// region lands on that region's source start.
    ///
    /// Takes the source line so visible characters are measured at their true
    /// width: a click past a CJK glyph or an emoji lands where it looks like it
    /// should, not one column per char, and one on any cell of a tab (drawn
    /// to its stop in the concealed text) lands on the tab.
    pub fn source_col(&self, source: &str, display_col: u16, tab: usize) -> usize {
        let chars: Vec<char> = source.chars().collect();
        let cell = |c: char, at: u16| cell_width_at(c, at.into(), tab) as u16;

        let mut disp: u16 = 0;
        let mut src = 0usize;
        // Walk the visible run before each op, then the op itself.
        for op in &self.ops {
            let r = op.range();
            while src < r.start {
                let w = cell(*chars.get(src).unwrap_or(&' '), disp);
                if display_col < disp + w.max(1) {
                    return src;
                }
                disp += w;
                src += 1;
            }
            match op {
                Conceal::Hide(rr) => src = rr.end,
                Conceal::Replace { range, text, .. } => {
                    let w = text_width_from(text, disp.into(), tab);
                    if display_col < disp + w {
                        return range.start;
                    }
                    disp += w;
                    src = range.end;
                }
            }
        }
        while src < chars.len() {
            let w = cell(chars[src], disp);
            if display_col < disp + w.max(1) {
                return src;
            }
            disp += w;
            src += 1;
        }
        src
    }

    /// The column the cursor rests on for source column `col` of this line
    /// drawn concealed: `col` itself when it is drawn as itself, the start of
    /// inline text drawn in its place (math, an escape) when it is inside
    /// one, as that stands for all of it. `None` for a hidden marker or a
    /// block marker drawn as a glyph (a bullet, a quote bar, an indent
    /// guide): the cursor moves over the text, as it is seen. A word motion
    /// that lands inside `$\alpha$` has landed on the α.
    pub fn drawn_at(&self, col: usize) -> Option<usize> {
        let i = self.ops.partition_point(|op| op.range().end <= col);
        match self.ops.get(i) {
            Some(op) if op.range().start <= col => match op {
                Conceal::Replace { range, .. } if self.origins[i] == Origin::Inline => Some(range.start),
                _ => None,
            },
            _ => Some(col),
        }
    }

    /// Where the line's body starts, past its block markers and the blanks
    /// after them (`- `, `> `, `## `, indent guides): the first place the
    /// cursor rests on a line that has them. `None` for a line that opens
    /// with no block marker.
    ///
    /// Reads the line only as far as its body: no copy of a long paragraph.
    pub fn body_start(&self, source: &str) -> Option<usize> {
        // `leading_run` without its `&[char]`: the same block ops, each
        // after nothing but blanks.
        let mut chars = source.chars();
        let (mut src, mut opened) = (0usize, false);
        for (op, origin) in self.ops.iter().zip(&self.origins) {
            let r = op.range();
            if *origin != Origin::Block {
                break;
            }
            while src < r.start {
                match chars.next() {
                    Some(c) if c.is_whitespace() => src += 1,
                    // Text before this op: the body starts there.
                    _ => return opened.then_some(src),
                }
            }
            chars.by_ref().take(r.end.saturating_sub(src)).for_each(drop);
            src = r.end;
            opened = true;
        }
        opened.then(|| src + chars.take_while(|c| c.is_whitespace()).count())
    }

    /// Whether source column `col` is drawn as itself: no op hides it or
    /// draws something else in its place.
    pub fn shows(&self, col: usize) -> bool {
        let i = self.ops.partition_point(|op| op.range().end <= col);
        self.ops.get(i).is_none_or(|op| op.range().start > col)
    }

    /// The index in the drawn (concealed) text of the character source column
    /// `col` is drawn as: the start of what a replaced range draws, or, for a
    /// hidden one, the character drawn after it. Past the end, as far past
    /// the drawn text, so a line's end maps to the drawn line's end.
    pub fn display_index(&self, col: usize) -> usize {
        let (mut disp, mut src) = (0usize, 0usize);
        for op in &self.ops {
            let r = op.range();
            if col < r.start {
                break;
            }
            disp += r.start - src;
            if col < r.end {
                return disp;
            }
            if let Conceal::Replace { text, .. } = op {
                disp += text.chars().count();
            }
            src = r.end;
        }
        disp + col.saturating_sub(src)
    }

    /// Apply the map to a source line and its SOURCE-indexed styled spans,
    /// producing the concealed display string and spans re-indexed onto it.
    /// Replacement glyphs inherit the style of the source span they sit under.
    pub fn render(&self, source: &str, spans: &[StyledSpan]) -> (String, Vec<StyledSpan>) {
        let chars: Vec<char> = source.chars().collect();
        let plain = Style {
            fg: Color::None,
            bg: Color::None,
            attrs: Attrs::default(),
        };
        // The styles are looked up at source columns that only ever grow, and
        // the spans are sorted and disjoint — the cache and the frame overlays
        // keep them so — so one index that moves forward finds each in turn.
        // Searching from the start for every char made a long line with many
        // spans quadratic: 625 ms a frame for 200 KB of bold words.
        debug_assert!(
            spans.windows(2).all(|w| w[0].range.end <= w[1].range.start),
            "styled spans out of order"
        );
        let mut next = 0usize;
        let mut style_at = |src: usize| -> Style {
            while next < spans.len() && spans[next].range.end <= src {
                next += 1;
            }
            match spans.get(next) {
                Some(s) if s.range.start <= src => s.style,
                _ => plain,
            }
        };

        let mut text = String::new();
        let mut out: Vec<StyledSpan> = Vec::new();
        let mut disp = 0usize;
        let mut push = |ch: char, style: Style, text: &mut String, disp: &mut usize| {
            text.push(ch);
            match out.last_mut() {
                Some(last) if last.style == style && last.range.end == *disp => {
                    last.range.end = *disp + 1;
                }
                _ => out.push(StyledSpan {
                    range: *disp..*disp + 1,
                    style,
                }),
            }
            *disp += 1;
        };

        let mut i = 0usize;
        let mut op_idx = 0usize;
        while i < chars.len() {
            match self.ops.get(op_idx) {
                Some(op) if op.range().start == i => {
                    match op {
                        Conceal::Hide(r) => i = r.end,
                        Conceal::Replace { range, text: s, style } => {
                            let style = style.unwrap_or_else(|| style_at(range.start));
                            for ch in s.chars() {
                                push(ch, style, &mut text, &mut disp);
                            }
                            i = range.end;
                        }
                    }
                    op_idx += 1;
                }
                _ => {
                    push(chars[i], style_at(i), &mut text, &mut disp);
                    i += 1;
                }
            }
        }
        (text, out)
    }

    fn display_lookup(&self) -> &DisplayIndex {
        self.display_index.get_or_init(|| {
            let (mut src, mut disp) = (0, 0);
            let mut replacement_bytes = Vec::new();
            let ends = self.ops.iter().enumerate().map(|(i, op)| {
                let range = op.range();
                disp += range.start - src;
                if let Conceal::Replace { text, .. } = op {
                    if text.len() <= REPLACEMENT_STEP {
                        disp += text.chars().count();
                    } else if text.is_ascii() {
                        disp += text.len();
                    } else {
                        let mut offsets = Vec::new();
                        for (col, (byte, _)) in text.char_indices().enumerate() {
                            if col % REPLACEMENT_STEP == 0 {
                                offsets.push(byte);
                            }
                            disp += 1;
                        }
                        if offsets.len() > 1 {
                            replacement_bytes.push((i, offsets));
                        }
                    }
                }
                src = range.end;
                disp
            }).collect();
            Box::new(DisplayIndex { ends, replacement_bytes })
        })
    }

    pub(super) fn display_len(&self, source_len: usize) -> usize {
        self.ops.last().map_or(source_len, |op| {
            self.display_lookup().ends.last().unwrap() + (source_len - op.range().end)
        })
    }

    /// Find the first op with output at or after this display column, and
    /// the beginning of the unchanged text immediately before that op.
    fn seek_display(&self, col: usize) -> (usize, usize, usize) {
        let ends = &self.display_lookup().ends;
        let next = ends.partition_point(|&end| end <= col);
        if next == 0 {
            (0, 0, 0)
        } else {
            (next, self.ops[next - 1].range().end, ends[next - 1])
        }
    }

    fn display_runs(&self, window: Range<usize>) -> impl Iterator<Item = DisplayRun> + '_ {
        let mut start = window.start;
        std::iter::from_fn(move || {
            if start >= window.end {
                return None;
            }
            if self.ops.is_empty() {
                let display = start..window.end;
                start = window.end;
                return Some(DisplayRun { source: display.clone(), display, replacement: None });
            }
            let (next, src, disp) = self.seek_display(start);
            let op = self.ops.get(next);
            let plain_end = op.map_or(window.end, |op| disp + (op.range().start - src));
            let (source, end, replacement) = if start < plain_end {
                let end = plain_end.min(window.end);
                (src + (start - disp)..src + (end - disp), end, None)
            } else {
                // Seeking skips hides. A replacement can inherit only the
                // style of its first source column.
                let col = op.unwrap().range().start;
                let end = self.display_lookup().ends[next].min(window.end);
                (col..col + 1, end, Some((next, plain_end)))
            };
            let display = start..end;
            start = end;
            Some(DisplayRun { source, display, replacement })
        })
    }

    /// Source columns whose styles can reach the display window.
    pub(super) fn source_ranges(&self, window: Range<usize>) -> impl Iterator<Item = Range<usize>> + '_ {
        self.display_runs(window).map(|run| run.source)
    }

    fn replacement_suffix<'a>(&self, op: usize, text: &'a str, len: usize, start: usize) -> std::str::Chars<'a> {
        if text.len() == len {
            return text[start..].chars();
        }
        let block = start / REPLACEMENT_STEP;
        let (byte, skip) = if block == 0 {
            (0, start)
        } else {
            let indices = &self.display_lookup().replacement_bytes;
            let index = indices.binary_search_by_key(&op, |(op, _)| *op).unwrap();
            (indices[index].1[block], start % REPLACEMENT_STEP)
        };
        let mut chars = text[byte..].chars();
        if skip != 0 {
            chars.nth(skip - 1);
        }
        chars
    }

    /// Render a window in display char columns, with spans relative to the
    /// start of the window. Source styles and conceal ops keep their absolute
    /// columns. Only unchanged text and replacement output inside the window
    /// are emitted.
    pub(super) fn render_window(
        &self, source: ropey::RopeSlice<'_>, spans: &[StyledSpan], window: Range<usize>,
    ) -> (String, Vec<StyledSpan>) {
        let mut text = String::new();
        let mut out: Vec<StyledSpan> = Vec::new();
        let mut style_idx = 0;
        let mut push = |ch, col, style: Option<Style>, at| {
            let style = style.unwrap_or_else(|| {
                while spans.get(style_idx).is_some_and(|sp| sp.range.end <= col) {
                    style_idx += 1;
                }
                spans.get(style_idx).filter(|sp| sp.range.start <= col).map_or(
                    Style { fg: Color::None, bg: Color::None, attrs: Attrs::default() },
                    |sp| sp.style,
                )
            });
            text.push(ch);
            let at = at - window.start;
            match out.last_mut() {
                Some(last) if last.style == style => last.range.end = at + 1,
                _ => out.push(StyledSpan { range: at..at + 1, style }),
            }
        };
        for run in self.display_runs(window.clone()) {
            if let Some((op, plain_end)) = run.replacement {
                let Conceal::Replace { text, style, .. } = &self.ops[op] else { unreachable!() };
                let len = self.display_lookup().ends[op] - plain_end;
                let chars = self.replacement_suffix(op, text, len, run.display.start - plain_end);
                for (at, ch) in run.display.zip(chars) {
                    push(ch, run.source.start, *style, at);
                }
            } else {
                let from = run.source.start;
                for (offset, ch) in source.slice(run.source).chars().enumerate() {
                    push(ch, from + offset, None, run.display.start + offset);
                }
            }
        }
        (text, out)
    }

    /// How many cells further right the body text sits in the SOURCE than it
    /// does in the concealed form — i.e. the width the markers take back when
    /// the cursor lands on this line.
    ///
    /// `layout.stable_gutter` reserves exactly this much for the active line so
    /// its text stays in the same column as it is revealed. The shift is
    /// negative when the concealed markers are wider.
    ///
    /// Every op in the LEADING RUN counts, not just the first: a line's markers
    /// can conceal in several pieces — an indent guide, then a bullet, then a
    /// task's checkbox — and missing the later ones let the body text jump as
    /// the cursor arrived. Only block markers ([`Origin::Block`]) make up the
    /// run: it ends at the first inline op or the first visible character.
    /// Math, emphasis or a link at the start of a line conceals as part of
    /// the text, so revealing it moves nothing: a display formula used to
    /// shift by the whole width its TeX gains, out of the text column.
    ///
    /// Both forms are walked to the body's first character, through the
    /// blanks after the run: a tab there reaches a stop counted in each
    /// form's own cells, so `- [ ]\tx` and its box put `x` on different
    /// stops.
    pub fn leading_shift(&self, source: &str, tab: usize) -> i32 {
        if self.ops.is_empty() {
            return 0;
        }
        let chars: Vec<char> = source.chars().collect();

        // Cells each form has drawn so far.
        let (mut raw, mut shown) = (0usize, 0usize);
        let mut src = 0usize;
        for op in self.leading_run(&chars) {
            let r = op.range();
            for &c in &chars[src..r.start] {
                raw += cell_width_at(c, raw, tab);
                shown += cell_width_at(c, shown, tab);
            }
            raw += cells_from(&chars[r.clone()], raw, tab);
            if let Conceal::Replace { text, .. } = op {
                shown += usize::from(text_width_from(text, shown, tab));
            }
            src = r.end;
        }
        let body = chars[src..].iter().position(|c| !c.is_whitespace()).map_or(chars.len(), |n| src + n);
        for &c in &chars[src..body] {
            raw += cell_width_at(c, raw, tab);
            shown += cell_width_at(c, shown, tab);
        }
        let shift = raw as i32 - shown as i32;
        // A full-line replacement (such as a rule) has no body to align.
        if body == chars.len() {
            shift.max(0)
        } else {
            shift
        }
    }

    /// Source indices in the line's leading ops where the concealed form has
    /// a space the source does not: after a replacement that ends in one,
    /// such as each bar of `>>text`. A row of the concealed form may start
    /// there, so the raw wrap may too, and a line breaks at the same place as
    /// it is revealed.
    ///
    /// Unlike `leading_shift`'s LEADING RUN, inline ops count here too, up to
    /// the first visible character: a break is about wrapping, not the gutter
    /// shift, so leading math such as `$a\,$` keeps its break after `\,`.
    pub fn prefix_breaks(&self, source: &str) -> Vec<usize> {
        let chars: Vec<char> = source.chars().collect();
        let mut out = Vec::new();
        let mut src = 0usize;
        for op in &self.ops {
            let r = op.range();
            if chars[src..r.start].iter().any(|c| !c.is_whitespace()) {
                break;
            }
            if let Conceal::Replace { text, .. } = op {
                let spaced = r.end > 0 && chars.get(r.end - 1).is_some_and(|c| c.is_whitespace());
                if text.ends_with(' ') && !spaced {
                    out.push(r.end);
                }
            }
            src = r.end;
        }
        out
    }

    /// The concealed display string alone, without re-styling. The render
    /// cache needs it to wrap a line; the spans come later, once the frame's
    /// overlays are known.
    pub fn display_text(&self, source: &str) -> String {
        if self.ops.is_empty() {
            return source.to_string();
        }
        let chars: Vec<char> = source.chars().collect();
        let mut text = String::with_capacity(source.len());
        let mut i = 0usize;
        let mut op_idx = 0usize;
        while i < chars.len() {
            match self.ops.get(op_idx) {
                Some(op) if op.range().start == i => {
                    match op {
                        Conceal::Hide(r) => i = r.end,
                        Conceal::Replace { range, text: s, .. } => {
                            text.push_str(s);
                            i = range.end;
                        }
                    }
                    op_idx += 1;
                }
                _ => {
                    text.push(chars[i]);
                    i += 1;
                }
            }
        }
        text
    }
}

pub(super) fn render_latex(input: &str) -> String {
    render_latex_with_spaces(input, None)
}

fn render_latex_with_spaces(input: &str, mut math_spaces: Option<&mut Vec<usize>>) -> String {
    let mut out = String::new();
    let chars: Vec<char> = input.trim().chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        if ch == '\\' {
            if chars.get(i) == Some(&'\\') {
                let is_trailing = chars[i + 1..].iter().all(|c| c.is_whitespace());
                if !is_trailing {
                    out.push_str(" │ ");
                }
                i += 1;
                continue;
            }
            if let Some(escaped) = chars.get(i).copied().and_then(math_escape) {
                out.push_str(&escaped);
                i += 1;
                continue;
            }
            let end = name_end(&chars, i);
            let name: String = chars[i..end].iter().collect();
            i = end;
            // `\operatorname*` only moves where limits go, which one line
            // cannot show anyway.
            if name == "operatorname" && chars.get(i) == Some(&'*') {
                i += 1;
            }
            if matches!(name.as_str(), "frac" | "dfrac") {
                if let Some((numerator, next)) = braced(&chars, i) {
                    if let Some((denominator, end)) = braced(&chars, next) {
                        let num = if numerator.chars().count() > 1 {
                            format!("({numerator})")
                        } else {
                            numerator
                        };
                        let den = if denominator.chars().count() > 1 {
                            format!("({denominator})")
                        } else {
                            denominator
                        };
                        out.push_str(&format!("{num}⁄{den}"));
                        i = end;
                        continue;
                    }
                }
            }
            if name == "sqrt" {
                if let Some((value, end)) = braced(&chars, i) {
                    out.push('√');
                    if value.chars().count() > 1 {
                        out.push('(');
                        out.push_str(&value);
                        out.push(')');
                    } else {
                        out.push_str(&value);
                    }
                    i = end;
                    continue;
                }
            }
            if let Some(alphabet) = MathAlphabet::from_command(&name) {
                let (mapped, end) = render_alphabet(alphabet, &chars, i);
                if let Some(mapped) = mapped {
                    out.push_str(&mapped);
                } else {
                    out.push('\\');
                    out.push_str(&name);
                    out.extend(&chars[i..end]);
                }
                i = end;
                continue;
            }
            if matches!(name.as_str(), "vec" | "mathbf" | "bm" | "boldsymbol") {
                if let Some((value, end)) = argument(&chars, i) {
                    out.push_str(&if name == "vec" { accent_command("vec", &value) } else { value });
                    i = end;
                    continue;
                }
            }
            if name == "hat" {
                if let Some((value, end)) = argument(&chars, i) {
                    out.push_str(&accent_command("hat", &value));
                    i = end;
                    continue;
                }
            }
            if matches!(name.as_str(), "text" | "mathrm") {
                if let Some((value, end)) = braced_raw(&chars, i) {
                    out.push_str(&text_of(&value));
                    i = end;
                    continue;
                }
            }
            if name == "operatorname" {
                if let Some((value, end)) = braced_raw(&chars, i) {
                    push_operator(&mut out, &text_of(&value), &chars, end);
                    i = end;
                    continue;
                }
            }
            if name == "begin" {
                if let Some((env, end)) = braced_raw(&chars, i) {
                    let env = env.trim();
                    let end_tag: Vec<char> = format!("\\end{{{env}}}").chars().collect();
                    match chars[end..].windows(end_tag.len()).position(|w| w == end_tag) {
                        Some(len) => {
                            let inner: String = chars[end..end + len].iter().collect();
                            out.push_str(&render_environment(env, &inner));
                            i = end + len + end_tag.len();
                        }
                        // The `\end` is on a later line: open what this line can.
                        None => {
                            out.push_str(env_delims(env).0);
                            i = end;
                        }
                    }
                    continue;
                }
            }
            if name == "end" {
                if let Some((env, end)) = braced_raw(&chars, i) {
                    out.push_str(env_delims(env.trim()).1);
                    i = end;
                    continue;
                }
            }
            // Sizing and limit placement: nothing a single line can show.
            if SILENT.contains(&name.as_str()) {
                continue;
            }
            if OPERATORS.contains(&name.as_str()) {
                push_operator(&mut out, &name, &chars, i);
                continue;
            }
            let replacement = symbol(&name);
            if replacement.is_empty() {
                out.push('\\');
                out.push_str(&name);
            } else {
                out.push_str(replacement);
            }
        } else if ch == '&' {
            out.push_str("  ");
        } else if ch == '^' || ch == '_' {
            let superscript = ch == '^';
            // Only a group that closes counts as braced: while `x^{2` is
            // being typed, its `{` is just the next character.
            let mut is_braced = false;
            let mut value = String::new();
            let mut ignored_spaces = Vec::new();
            if let Some((group, end)) = braced_raw(&chars, i) {
                value = render_latex_with_spaces(&group, Some(&mut ignored_spaces));
                i = end;
                is_braced = true;
            } else if chars.get(i) == Some(&'\\') {
                // An unbraced command, with its own arguments, is the whole
                // argument: `e^\pi` is e to the π, `a_\text{max}` is a sub max.
                let end = command_span(&chars, i);
                value = render_latex(&chars[i..end].iter().collect::<String>());
                i = end;
            } else if i < chars.len() {
                value.push(chars[i]);
                i += 1;
            }

            // Convert to Unicode scripts only if every character in the group has a script form.
            // Otherwise, keep the marker and value as written (e.g. F_z -> F_z, e^{i\pi} -> e^{iπ}).
            // Ignore source math whitespace for conversion while preserving it in the fallback.
            let mut ignored_spaces = ignored_spaces.into_iter().peekable();
            let mapped: Option<String> = value
                .char_indices()
                .filter_map(|(offset, c)| {
                    if ignored_spaces.next_if_eq(&offset).is_some() { None } else { Some(c) }
                })
                .map(|c| if superscript { superscript_char(c) } else { subscript_char(c) })
                .collect();

            if let Some(converted) = mapped {
                out.push_str(&converted);
            } else {
                out.push(ch);
                if is_braced {
                    out.push('{');
                    out.push_str(&value);
                    out.push('}');
                } else {
                    out.push_str(&value);
                }
            }
        } else {
            if ch.is_ascii_whitespace() {
                if let Some(spaces) = &mut math_spaces {
                    spaces.push(out.len());
                }
            }
            out.push(ch);
        }
    }
    out
}

/// Commands that only size delimiters or place limits: dropped.
const SILENT: &[&str] = &["left", "right", "limits", "nolimits"];

/// Where a command name starting at `from` ends: its run of letters.
fn name_end(chars: &[char], from: usize) -> usize {
    from + chars[from..].iter().take_while(|c| c.is_ascii_alphabetic()).count()
}

/// Where the command at the backslash `start` ends, together with the
/// `{…}` arguments it takes (`\frac{1}{2}`, `\text{max}`); a command that is
/// not a run of letters is the one character after the backslash.
fn command_span(chars: &[char], start: usize) -> usize {
    let mut end = name_end(chars, start + 1);
    if end == start + 1 {
        return (start + 2).min(chars.len());
    }
    let name: String = chars[start + 1..end].iter().collect();
    if let Some(alphabet) = MathAlphabet::from_command(&name) {
        return render_alphabet(alphabet, chars, end).1;
    }
    let arity = match name.as_str() {
        "frac" | "dfrac" => 2,
        "text" | "mathrm" | "operatorname" | "sqrt" | "vec" | "hat" | "mathbf" | "bm"
        | "boldsymbol" => 1,
        _ => 0,
    };
    for _ in 0..arity {
        match braced_raw(chars, end) {
            Some((_, next)) => end = next,
            None => break,
        }
    }
    end
}

/// Render one letter-style argument. On rejection, include following groups
/// in the literal command span, including the rest of an unclosed group.
fn render_alphabet(alphabet: MathAlphabet, chars: &[char], start: usize) -> (Option<String>, usize) {
    let at = skip_math_spaces(chars, start);
    let (mapped, mut end) = match chars.get(at) {
        Some('{') => match braced_raw(chars, at) {
            Some((raw, end)) => (alphabet.render(&raw), end),
            None => return (None, chars.len()),
        },
        Some('\\') if chars.get(at + 1) != Some(&'\\') => {
            (None, name_end(chars, at + 1).max((at + 2).min(chars.len())))
        }
        Some(&c) if !matches!(c, '}' | '^' | '_' | '&' | '\\') => {
            (alphabet.render(c.encode_utf8(&mut [0; 4])), at + 1)
        }
        _ => return (None, start),
    };
    if mapped.is_none() {
        loop {
            let group = skip_math_spaces(chars, end);
            if chars.get(group) != Some(&'{') {
                break;
            }
            let Some((_, next)) = braced_raw(chars, group) else { return (None, chars.len()) };
            end = next;
        }
    }
    (mapped, end)
}

fn skip_math_spaces(chars: &[char], start: usize) -> usize {
    start + chars[start..].iter().take_while(|c| c.is_whitespace()).count()
}

/// A command's one argument, rendered: a `{…}` group, a command, or a single
/// character, after any spaces (`\vec v`, `\hat\theta`).
fn argument(chars: &[char], start: usize) -> Option<(String, usize)> {
    let at = start + chars[start..].iter().take_while(|c| **c == ' ').count();
    if let Some(group) = braced(chars, at) {
        return Some(group);
    }
    match chars.get(at) {
        Some('\\') if name_end(chars, at + 1) > at + 1 => {
            let end = command_span(chars, at);
            Some((render_latex(&chars[at..end].iter().collect::<String>()), end))
        }
        Some(c) if c.is_alphanumeric() => Some((c.to_string(), at + 1)),
        _ => None,
    }
}

/// Write an operator name upright, kept apart from the letters around it:
/// `a\sin x` → `a sin x`, `\sin\theta` → `sin θ`, but `\sin(x)` and
/// `\sin\left(x\right)` → `sin(x)`. `next` is where the source goes on.
fn push_operator(out: &mut String, name: &str, chars: &[char], next: usize) {
    if out.chars().last().is_some_and(|c| c.is_alphanumeric()) {
        out.push(' ');
    }
    out.push_str(name);
    let spaced = match chars.get(next) {
        Some(c) if c.is_alphanumeric() => true,
        Some('\\') => {
            let end = name_end(chars, next + 1);
            let follower: String = chars[next + 1..end].iter().collect();
            end > next + 1 && !SILENT.contains(&follower.as_str())
        }
        _ => false,
    };
    if spaced {
        out.push(' ');
    }
}

/// A matrix body as rows of cells: split on `\\` and `&`, but not on an
/// escaped `\&`, which stays in its cell for `render_latex` to write as `&`.
fn cells(content: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = content.chars().collect();
    let mut rows = vec![vec![String::new()]];
    let mut k = 0;
    while k < chars.len() {
        let row = rows.last_mut().expect("never empty");
        match chars[k] {
            '\\' if chars.get(k + 1) == Some(&'\\') => {
                rows.push(vec![String::new()]);
                k += 2;
                continue;
            }
            '\\' => {
                let cell = row.last_mut().expect("never empty");
                cell.push('\\');
                cell.extend(chars.get(k + 1));
                k += 2;
                continue;
            }
            '&' => row.push(String::new()),
            c => row.last_mut().expect("never empty").push(c),
        }
        k += 1;
    }
    rows
}

fn render_environment(env: &str, content: &str) -> String {
    let (open, close) = env_delims(env);
    let rendered_rows: Vec<String> = cells(content)
        .into_iter()
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
        .map(|row| {
            let cols: Vec<String> = row.iter().map(|cell| render_latex(cell.trim())).collect();
            cols.join("  ")
        })
        .collect();

    if open.is_empty() {
        rendered_rows.join(" │ ")
    } else {
        format!("{open} {} {close}", rendered_rows.join(" │ "))
    }
}

/// A `{…}` group starting at `start`, rendered, and the index after it.
fn braced(chars: &[char], start: usize) -> Option<(String, usize)> {
    braced_raw(chars, start).map(|(inner, end)| (render_latex(&inner), end))
}

/// A `{…}` group starting at `start`, as written, and the index after it.
fn braced_raw(chars: &[char], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&'{') {
        return None;
    }
    let mut depth = 0;
    let mut out = String::new();
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            // An escaped brace is text, not nesting: `\text{a\}b}`.
            '\\' => {
                out.push('\\');
                out.extend(chars.get(i + 1));
                i += 2;
                continue;
            }
            '{' => {
                depth += 1;
                if depth > 1 {
                    out.push('{');
                }
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((out, i + 1));
                }
                out.push('}');
            }
            c => out.push(c),
        }
        i += 1;
    }
    None
}

/// The bullet a list item at this indent wears: the two glyphs alternate by
/// nesting level, the way a printed list alternates • and ◦, so a sublist reads
/// as a different rank at a glance. `depth` is the item's indent in COLUMNS.
fn bullet_for(depth: u8, ctx: &ConcealCtx) -> String {
    let level = depth as usize / ctx.tab_width.max(1);
    if level.is_multiple_of(2) {
        ctx.glyphs.bullet.clone()
    } else {
        ctx.glyphs.bullet_alt.clone()
    }
}

/// Depth-colored indent guides: each completed indent level trades
/// its first space for the guide glyph. One char for one char, so the conceal
/// map costs nothing in width and every column downstream stays put. A level
/// that starts on a tab trades the tab for the glyph padded with spaces to the
/// tab's stop, so the cells stay put there too. `from` is the cell `chars`
/// start at in the source line: 0 for a whole line, past the markers for a
/// quoted item.
///
/// The glyph carries NO style of its own — `indent::apply` has already colored
/// those columns by depth in the styled spans, and a `plain` replacement
/// inherits what it lands on. That split is the whole reason the two halves of
/// the feature can live in different modules.
///
/// Only concealed lines get the guides, like every other conceal op: the line
/// under the cursor shows its source, spaces and all.
fn indent_guide_ops(chars: &[char], block: &BlockKind, ctx: &ConcealCtx, from: usize, ops: &mut Vec<Conceal>) {
    if ctx.glyphs.indent_guide.is_empty() {
        return;
    }
    let line: String = chars.iter().collect();
    let glyph = &ctx.glyphs.indent_guide;
    // The cell char `pos` is drawn at, carried from guide to guide: the
    // marks come in order, so the indent is measured once.
    let (mut pos, mut at) = (0usize, from);
    for (col, _depth) in indent::guides_for(&line, block, ctx.tab_width).marks {
        let col_end = col.min(chars.len());
        if col_end > pos {
            at += cells_from(&chars[pos..col_end], at, ctx.tab_width);
            pos = col_end;
        }
        match chars.get(col) {
            Some(' ') => ops.push(Conceal::plain(col..col + 1, glyph.clone())),
            // The glyph alone would take a tab's cells back and move every
            // column after it; padded, it fills them to the tab's stop. A
            // glyph wider than the tab leaves the tab be. The guides before
            // it are as wide as what they replace, so its stop is the
            // source's.
            Some('\t') => {
                let pad = tab_stop(at, ctx.tab_width).checked_sub(display_width(glyph) as usize);
                if let Some(pad) = pad {
                    ops.push(Conceal::plain(col..col + 1, format!("{glyph}{}", " ".repeat(pad))));
                }
            }
            _ => {}
        }
    }
}

/// Block-level marker concealment, at the start of the line only — except for
/// the fence delimiters, which take the whole line.
///
/// `from` is the cell `chars` start at in the source line, for the stops of
/// a tab in a list item's indent: 0 for a whole line, past the markers for a
/// quoted item.
fn block_ops(chars: &[char], block: &BlockKind, ctx: &ConcealCtx, from: usize, ops: &mut Vec<Conceal>) {
    let len = chars.len();
    let glyphs = ctx.glyphs;
    match block {
        // `## ` vanishes; the heading text keeps its styling.
        BlockKind::Heading(_) => {
            let mut m = chars.iter().take_while(|c| **c == '#').count();
            while m < len && (chars[m] == ' ' || chars[m] == '\t') {
                m += 1;
            }
            if m > 0 {
                ops.push(Conceal::Hide(0..m));
            }
        }
        // The `>` run becomes ONE BAR PER LEVEL, so a nested quote still reads
        // as nested instead of collapsing to a single bar.
        //
        // The bars take the markers and the marker's space; the rest of the
        // line is drawn as it would be outside the quote (`quote::Inner`), so
        // a nested item keeps its indent, bullet and guides.
        BlockKind::Quote(depth) => quote_ops(chars, *depth, ctx, ops),
        // `- ` / `* ` become a real bullet — one char for one char, so the text
        // keeps its column. An ORDINAL is content, not markup ("2." says which
        // item this is), so a numbered list keeps its number. A TASK concealsr
        // its whole `- [ ] ` prefix to one checkbox, which then stands in the
        // bullet column like any other marker. The leading whitespace picks up
        // its indent guides on the way past.
        BlockKind::ListItem { marker, checked, depth } => {
            let indent = chars.iter().take_while(|c| **c == ' ' || **c == '\t').count();
            indent_guide_ops(chars, block, ctx, from, ops);

            // End of the marker itself: `-`, or `12.`.
            let mut p = indent;
            match marker {
                Marker::Ordered => {
                    while p < len && chars[p].is_ascii_digit() {
                        p += 1;
                    }
                    p += 1; // the `.` or `)`
                }
                _ => p += 1,
            }
            p = p.min(len);

            // A checkbox directly after the marker, if this is a task.
            let mut q = p;
            if q < len && (chars[q] == ' ' || chars[q] == '\t') {
                q += 1;
            }
            let box_end = (q + 3 <= len && chars[q] == '[').then_some(q + 3);

            match (checked, box_end) {
                // `- [x] ` -> `☑`, marker and all. One op for the whole prefix
                // so `leading_shift` can give the columns back on the active
                // line — two ops used to leave the text jumping by two.
                (Some(done), Some(end)) => {
                    let (glyph, color) = if *done {
                        (&glyphs.task_done, ctx.theme.task_done)
                    } else {
                        (&glyphs.task_todo, ctx.theme.list_bullet)
                    };
                    // An ordered task keeps its number (and the space after it)
                    // in front of the box.
                    let mut text: String = match marker {
                        Marker::Ordered => chars[indent..q].iter().collect(),
                        _ => String::new(),
                    };
                    text.push_str(glyph);
                    ops.push(Conceal::Replace {
                        range: indent..end,
                        text,
                        style: Some(Style::fg(color)),
                    });
                }
                // A plain bullet. `bullet = ""` blanks instead — blank, never
                // dropped, or the text would sit one column left of its
                // neighbours with nothing to explain why.
                (_, _) if !matches!(marker, Marker::Ordered) && p > indent => {
                    let bullet = bullet_for(*depth, ctx);
                    if bullet.is_empty() {
                        ops.push(Conceal::plain(indent..p, " ".into()));
                    } else {
                        ops.push(Conceal::Replace {
                            range: indent..p,
                            text: bullet,
                            style: Some(Style::fg(ctx.theme.list_bullet)),
                        });
                    }
                }
                _ => {}
            }
        }
        // ``` and ~~~ conceal to a rule across the measure: the code block gets
        // a visible top and bottom without its delimiters shouting.
        // A thematic break (`---`) is the same idea and gets the same drawing.
        BlockKind::FenceOpen(_) | BlockKind::FenceClose | BlockKind::Rule if len > 0 => {
            let color = if matches!(block, BlockKind::Rule) {
                ctx.theme.rule
            } else {
                ctx.theme.fence_bar
            };
            ops.push(Conceal::Replace {
                range: 0..len,
                text: rule(&glyphs.rule, ctx.measure, ctx.tab_width),
                style: Some(Style::fg(color)),
            });
        }
        // `ConcealMap::build` gives a display block's lines their ops itself:
        // they are math, not markers.
        _ => {}
    }
}

/// A quote line's ops: one bar per level in place of the markers and the
/// marker's space, then the ops the rest of the line would have outside the
/// quote, moved onto the source's columns.
///
/// A tab after the last marker is the marker's space plus `pad` columns of
/// the rest. The bars then leave off their last space and the tab draws it,
/// with the `pad` columns after it, cut or filled with spaces so the text
/// after the tab starts at the cell it does in the source (the tab's stop);
/// an indent guide that falls in those columns is drawn inside it.
fn quote_ops(chars: &[char], depth: u8, ctx: &ConcealCtx, ops: &mut Vec<Conceal>) {
    let bars = quote::bars(&ctx.glyphs.quote_bar, depth);
    let bar_style = Some(Style::fg(ctx.theme.quote_bar));
    let line: String = chars.iter().collect();
    let Some(inner) = quote::Inner::of(&line, depth, ctx.tab_width) else {
        let m = chars.iter().take_while(|c| matches!(**c, ' ' | '\t' | '>')).count();
        if m > 0 {
            ops.push(Conceal::Replace { range: 0..m, text: bars, style: bar_style });
        }
        return;
    };
    let cut = &inner.cut;
    let mut pad: Vec<String> = vec![" ".to_string(); cut.pad];
    // Give each bar its own source range so a click can distinguish the
    // markers with or without intervening spaces.
    let end = if cut.pad == 0 { cut.keep + cut.skip } else { cut.keep };
    let mut start = 0;
    // Cells the bars take, where the tab's replacement starts.
    let mut shown = 0usize;
    let markers = chars[..cut.keep].iter().enumerate().filter_map(|(i, &c)| (c == '>').then_some(i));
    for next in markers.skip(1).chain(std::iter::once(end)) {
        let text = if next == end && cut.pad > 0 {
            ctx.glyphs.quote_bar.clone()
        } else {
            quote::bars(&ctx.glyphs.quote_bar, 1)
        };
        shown += usize::from(display_width(&text));
        ops.push(Conceal::Replace { range: start..next, text, style: bar_style });
        start = next;
    }
    // A tab after the last marker reaches its stop in the source, and the
    // text after it starts there.
    let stop = (cut.pad > 0).then(|| {
        let at = cells_from(&chars[..cut.keep], 0, ctx.tab_width);
        at + tab_stop(at, ctx.tab_width)
    });
    let mut rest = Vec::new();
    if inner.is_item() {
        // The cell the view starts at in the source: past the markers and
        // their space, or, past a tab, `pad` spaces before that tab's stop.
        // A guide on a tab in its indent is as wide as that tab is in the
        // source, so the item's text is where the source puts it, give or
        // take what the bars add over the markers, as for a space indent.
        let from = match stop {
            Some(stop) => stop.saturating_sub(cut.pad),
            None => cells_from(&chars[..cut.doc_col(0)], 0, ctx.tab_width),
        };
        let view: Vec<char> = cut.view.chars().collect();
        block_ops(&view, &inner.block, ctx, from, &mut rest);
    }
    let mut moved = Vec::with_capacity(rest.len());
    for op in rest {
        let r = op.range().clone();
        if r.start < cut.pad {
            // Only a guide on one space can sit in the tab's columns: the
            // view has nothing else there.
            if let Conceal::Replace { text, .. } = &op {
                if r.len() == 1 {
                    pad[r.start] = text.clone();
                }
            }
            continue;
        }
        let range = cut.doc_col(r.start)..cut.doc_col(r.end);
        moved.push(match op {
            Conceal::Hide(_) => Conceal::Hide(range),
            Conceal::Replace { text, style, .. } => Conceal::Replace { range, text, style },
        });
    }
    if let Some(stop) = stop {
        let fill = stop.saturating_sub(shown).saturating_sub(1);
        pad.resize(fill.max(cut.pad), " ".to_string());
        ops.push(Conceal::plain(cut.keep..cut.keep + 1, format!(" {}", pad[..fill].concat())));
    }
    ops.extend(moved);
}

/// One line of a display block: its `$$` delimiters hide and what is between
/// them conceals the way inline math does.
fn math_block_ops(chars: &[char], ops: &mut Vec<Conceal>) {
    let blank = |c: &&char| **c == ' ' || **c == '\t';
    let start = chars.iter().take_while(blank).count();
    let end = chars.len() - chars[start..].iter().rev().take_while(blank).count();
    let body = &chars[start..end];
    if body.is_empty() {
        return;
    }
    if body == ['$', '$'] {
        ops.push(Conceal::Hide(0..chars.len()));
        return;
    }
    // The opening `$$` hides with the spaces after it, the closing one with
    // the spaces before it; leading indentation stays on every line, so a
    // block under a list item stays under it.
    let opens = body.starts_with(&['$', '$']);
    let from = if opens {
        start + 2 + chars[start + 2..end].iter().take_while(blank).count()
    } else {
        start
    };
    let closes = end - from >= 2
        && chars[from..end].ends_with(&['$', '$'])
        && !crate::render::markdown::inline::is_escaped(chars, end - 2);
    let to = if closes { end - 2 } else { chars.len() };
    if opens {
        ops.push(Conceal::Hide(start..from));
    }
    if from < to {
        let inner: String = chars[from..to].iter().collect();
        ops.push(Conceal::Replace { range: from..to, text: render_latex(&inner), style: None });
    }
    if closes {
        ops.push(Conceal::Hide(to..chars.len()));
    }
}

/// A horizontal rule `width` cells wide, drawn from `glyph` (which may itself
/// be more than one cell): as many copies as fit, and at least one. Measured
/// as the wrapper measures it ([`cells_from`]), a tab in the glyph reaching
/// its stop, so the rule is never wider than the row it has to fit on.
fn rule(glyph: &str, width: u16, tab: usize) -> String {
    let glyph: Vec<char> = glyph.chars().collect();
    let mut out: String = glyph.iter().collect();
    let mut used = cells_from(&glyph, 0, tab);
    // A glyph of no width would never fill the rule. Past the first copy a
    // copy is never 0 wide: only a tab's width changes with where it starts.
    if used == 0 {
        return out;
    }
    loop {
        let next = used + cells_from(&glyph, used, tab);
        if next > width as usize {
            return out;
        }
        out.extend(&glyph);
        used = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema::MarkdownConfig;
    use crate::render::markdown::block::{classify, Carry, Open};
    use crate::render::markdown::inline;

    /// Build a conceal map the way the frame will: classify the line, scan it,
    /// then derive the map.
    const MEASURE: u16 = 20;

    fn map(line: &str) -> ConcealMap {
        map_in(line, &Carry::default())
    }

    /// Build a conceal map the way the frame will: classify the line, scan it,
    /// then derive the map. `carry` sets the state entering the line, which is
    /// what tells a fence delimiter from a paragraph of backticks.
    fn map_in(line: &str, carry: &Carry) -> ConcealMap {
        let (block, _) = classify(line, carry, false, true, 2);
        let cfg = MarkdownConfig { math: true, ..Default::default() };
        let spans = if block.allows_inline() {
            inline::scan_styled(line, &cfg)
        } else {
            Vec::new()
        };
        let glyphs = GlyphConfig::default();
        let theme = Theme::default();
        ConcealMap::build(
            line,
            &block,
            &spans,
            &ConcealCtx {
                glyphs: &glyphs,
                theme: &theme,
                measure: MEASURE,
                tab_width: 2,
            },
        )
    }

    /// The concealed display text, ignoring styling.
    fn shown(line: &str) -> String {
        shown_in(line, &Carry::default())
    }

    fn shown_in(line: &str, carry: &Carry) -> String {
        let styled = vec![StyledSpan {
            range: 0..line.chars().count(),
            style: Style {
                fg: Color::None,
                bg: Color::None,
                attrs: Attrs::default(),
            },
        }];
        map_in(line, carry).render(line, &styled).0
    }

    /// `body_start` reads no further than the body, and agrees with
    /// `leading_run` over the whole line.
    #[test]
    fn body_start_is_past_the_block_markers() {
        let slow = |line: &str| {
            let m = map(line);
            let chars: Vec<char> = line.chars().collect();
            let end = m.leading_run(&chars).last()?.range().end;
            Some(chars[end..].iter().position(|c| !c.is_whitespace()).map_or(chars.len(), |n| end + n))
        };
        for line in ["## Title", "- item", "  - deep", "> quote", "> - [ ] task", "- ", "#", "plain", "", "  text", "1. one", "-   wide"] {
            assert_eq!(map(line).body_start(line), slow(line), "{line:?}");
        }
        assert_eq!(map("## Title").body_start("## Title"), Some(3));
        assert_eq!(map("plain").body_start("plain"), None);
    }

    #[test]
    fn shows_is_the_source_drawn_as_itself() {
        let m = map("a **b** $x$");
        let shown: Vec<bool> = (0..11).map(|c| m.shows(c)).collect();
        assert_eq!(shown, [true, true, false, false, true, false, false, true, false, true, false], "the x of `$x$` is drawn as itself");
    }

    #[test]
    fn windows_match_slices_of_a_full_render() {
        for line in [
            "",
            "**bold** [text](hidden) $\\frac{1}{2}+\\alpha^2$ `code`",
            "> > - [x] long\tline with 中e\u{301} and **bold**",
            "----------",
            "## ",
            "plain text",
        ] {
            let map = map(line);
            let rope = ropey::Rope::from_str(line);
            let len = rope.len_chars();
            let styles: Vec<_> = (0..len).filter(|col| col % 3 != 0).map(|col| StyledSpan {
                range: col..col + 1,
                style: Style {
                    fg: if col % 2 == 0 { Color::None } else { Theme::default().text },
                    bg: Color::None,
                    attrs: Attrs::default(),
                },
            }).collect();
            let (full, spans) = map.render(line, &styles);
            let chars: Vec<_> = full.chars().collect();
            assert_eq!(map.display_len(len), chars.len(), "{line}");
            for start in 0..=chars.len() {
                for end in start..=chars.len() {
                    let expected: Vec<_> = spans.iter().filter_map(|sp| {
                        let a = sp.range.start.max(start);
                        let b = sp.range.end.min(end);
                        (a < b).then(|| StyledSpan { range: a - start..b - start, style: sp.style })
                    }).collect();
                    let (text, window) = map.render_window(rope.slice(..), &styles, start..end);
                    assert_eq!(text, chars[start..end].iter().collect::<String>(), "{line} {start}..{end}");
                    assert_eq!(window, expected, "{line} {start}..{end}");
                }
            }
        }
    }

    #[test]
    fn inline_markers_vanish() {
        assert_eq!(shown("a **bold** b"), "a bold b");
        assert_eq!(shown("some *italic* here"), "some italic here");
        assert_eq!(shown("call `code` now"), "call code now");
        assert_eq!(shown("a [label](http://x) b"), "a label b");
        assert_eq!(shown("a [[Wiki]] b"), "a Wiki b");
        assert_eq!(shown("tag #foo bar"), "tag foo bar");
        assert_eq!(shown(r"an escaped \* star"), "an escaped * star");
    }

    /// Emphasis, `~~`, `==`, code spans, escapes and tags in a link's text
    /// hide their markers too.
    #[test]
    fn markers_in_a_links_text_vanish() {
        assert_eq!(shown("a [**see** ~~old~~ ==new== _x_](u) b"), "a see old new x b");
        assert_eq!(shown(r"a [run `make` \*now\* #tag](u) b"), "a run make *now* tag b");
        assert_eq!(shown("[$\\alpha$ ok](u)"), "α ok");
        // A `]` in a code span or escaped does not end the text.
        assert_eq!(shown(r"[a `]` \] b](u)"), "a ] ] b");
        // A wiki link or address in the text is the link's text, as written.
        assert_eq!(shown("[see [[n]] <https://x.y>](u)"), "see [[n]] <https://x.y>");
    }

    /// A link, address or wiki link in emphasis hides its markers as one at
    /// the top level does, and what is in a link's text hides its own.
    #[test]
    fn markers_of_a_link_in_emphasis_vanish() {
        assert_eq!(shown("**see [docs](u)**"), "see docs");
        assert_eq!(shown("*[a](u) b [c](v)*"), "a b c");
        assert_eq!(shown("_x [a](u)_ ~~[b](v)~~ ==[c](w) y=="), "x a b c y");
        assert_eq!(shown("**see <https://x.y> [[note]]**"), "see https://x.y note");
        assert_eq!(shown("**see [_docs_](u)**"), "see docs");
        assert_eq!(shown("~~old [`x` \\*](u)~~"), "old x *");
    }

    #[test]
    fn inline_latex_renders_common_math() {
        assert_eq!(shown("flow ($\\rightarrow$ or $\\downarrow$)"), "flow (→ or ↓)");
        assert_eq!(shown("formula $x^2 + H_2O$"), "formula x² + H₂O");
        assert_eq!(shown("$\\alpha_1 + \\beta^2$"), "α₁ + β²");
        assert_eq!(shown("$\\frac{a}{b} + \\sqrt{x}$"), "a⁄b + √x");
        assert_eq!(
            shown("$$\\nabla \\cdot \\vec{E} = \\frac{Q}{\\varepsilon_0}$$"),
            "∇ · E⃗ = Q⁄(ε₀)"
        );
        assert_eq!(
            shown("$$ \\oint \\vec{E} \\cdot d\\vec{A} = \\frac{Q}{\\varepsilon_0} $$"),
            "∮ E⃗ · dA⃗ = Q⁄(ε₀)"
        );
        assert_eq!(
            shown("$$ \\nabla \\times \\vec{F} = \\begin{vmatrix} \\hat{i} & \\hat{j} & \\hat{k} \\\\ \\partial_x & \\partial_y & \\partial_z \\\\ F_x & F_y & F_z \\end{vmatrix} $$"),
            "∇ × F⃗ = | î  ĵ  k̂ │ ∂ₓ  ∂_y  ∂_z │ Fₓ  F_y  F_z |"
        );
        assert_eq!(shown("$\\frac{a+b}{c}$"), "(a+b)⁄c");
        assert_eq!(shown("$\\sqrt{x+1}$"), "√(x+1)");
        assert_eq!(shown("$\\sum_{i=1}^{n} i$"), "∑ᵢ₌₁ⁿ i");
        assert_eq!(shown("$e^{i\\pi}$"), "e^{iπ}");
        assert_eq!(shown("$\\left( x \\right)$"), "( x )");
        assert_eq!(shown("$\\phi \\neq \\varphi$"), "ϕ ≠ φ");
    }

    #[test]
    fn inline_letter_scripts() {
        for (source, expected) in [
            (r"$e^x$", "eˣ"),
            (r"$x^{ab}$", "xᵃᵇ"),
            (r"$x^q$", "x^q"),
            (r"$x^{aq}$", "x^{aq}"),
            (r"$x_y$", "x_y"),
            (r"$A^T$", "Aᵀ"),
            (r"$x_\beta$", "xᵦ"),
            (r"$x^{\alpha\beta\gamma\delta\epsilon\theta\iota\phi\chi}$", "xᵅᵝᵞᵟᵋᶿᶥᵠᵡ"),
            (r"$x_{\beta\gamma\rho\phi\chi}$", "xᵦᵧᵨᵩᵪ"),
        ] {
            assert_eq!(shown(source), expected, "{source}");
        }
    }

    #[test]
    fn inline_script_command_separator() {
        assert_eq!(shown(r"$e^{\alpha t}$"), "eᵅᵗ");
        assert_eq!(shown(r"$x^{a b}$"), "xᵃᵇ");
        assert_eq!(shown(r"$x^{a q}$"), "x^{a q}");
        assert_eq!(shown(r"$x^{a\,b}$"), "x^{a b}");
        assert_eq!(shown(r"$\alpha t$"), "α t");
    }

    #[test]
    fn operators_unbraced_scripts_and_escapes_render() {
        // Operator names lose the backslash and keep apart from what follows.
        assert_eq!(shown("$\\sin\\theta$"), "sin θ");
        assert_eq!(shown("$\\log x$"), "log x");
        assert_eq!(shown("$\\lim_{x \\to 0}$"), "lim_{x → 0}");
        // An unbraced command is a script's whole argument.
        assert_eq!(shown("$e^\\pi$"), "e^π");
        assert_eq!(shown("$x_\\alpha$"), "x_α");
        assert_eq!(shown("$\\sum_\\infty$"), "∑_∞");
        // `*` is not part of a command name.
        assert_eq!(shown("$\\sigma*\\tau$"), "σ*τ");
        // Escaped specials are the character itself, in math and in text.
        assert_eq!(shown("$a \\& b$"), "a & b");
        assert_eq!(shown("$50\\%$"), "50%");
        assert_eq!(shown("$\\text{R\\&D}$"), "R&D");
        assert_eq!(shown("$\\|v\\|$"), "‖v‖");
    }

    #[test]
    fn operators_keep_apart_from_their_neighbours() {
        assert_eq!(shown(r"$a\sin x$"), "a sin x");
        assert_eq!(shown(r"$\sin(x)$"), "sin(x)");
        assert_eq!(shown(r"$\sin\left(x\right)$"), "sin(x)");
        assert_eq!(shown(r"$\sin\,x$"), "sin x");
        assert_eq!(shown(r"$\lim\limits_{x}$"), "limₓ");
        assert_eq!(shown(r"$\operatorname{sgn}x$"), "sgn x");
        assert_eq!(shown(r"$\operatorname*{arg\,max}_x$"), "arg maxₓ");
    }

    #[test]
    fn a_command_argument_takes_the_command_and_its_own_arguments() {
        assert_eq!(shown(r"$a_\text{max}$"), "aₘₐₓ");
        assert_eq!(shown(r"$F_\text{grav}$"), "F_grav");
        assert_eq!(shown(r"$e^\frac{1}{2}$"), "e^1⁄2");
        assert_eq!(shown(r"$\hat\theta$"), "θ\u{0302}");
        assert_eq!(shown(r"$\vec v$"), "v\u{20D7}");
        assert_eq!(shown(r"$\mathbf\Omega$"), "Ω");
    }

    #[test]
    fn math_alphabets_conceal_letters_and_keep_invalid_arguments() {
        for (tex, expected) in [
            (r"\mathbb{R}^n", "ℝⁿ"),
            (r"\mathbb{RN}", "ℝℕ"),
            (r"\mathbb {R N}", "ℝℕ"),
            (r"\mathbb RN", "ℝN"),
            (r"\mathcal{O}(n)", "𝒪(n)"),
            (r"\mathscr{F}", "ℱ"),
            (r"\mathfrak{g}_1", "𝔤₁"),
            (r"\mathbb{a09}", "𝕒𝟘𝟡"),
            (r"x^\mathbb R", "x^ℝ"),
            (r"x_\mathfrak{g}", "x_𝔤"),
        ] {
            assert_eq!(shown(&format!("${tex}$")), expected, "{tex}");
        }
        for tex in [r"\mathbb{α}", r"\mathcal{1}", r"\mathbb{}", r"\mathbb{\alpha}",
            r"\mathbb{Rα}", r"\mathbb{ }", r"\mathbb{{R}}", r"\mathbb{R \hat{x}}",
            r"\mathbb α", r"\mathbb\alpha", r"\mathbb \hat{R}", r"\mathcal -",
        ] {
            assert_eq!(shown(&format!("${tex}$")), tex);
        }
    }

    #[test]
    fn rejected_alphabet_keeps_following_groups() {
        for tex in [r"\mathcal{1}{\alpha}", r"\mathcal{1}  {{\alpha}} {\beta}",
            r"\mathcal 1{\alpha}", r"\mathcal{1}{\alpha",
        ] {
            assert_eq!(shown(&format!("${tex}$")), tex);
        }
        assert_eq!(shown(r"$\mathcal{O}{\alpha}$"), "𝒪{α}");
    }

    #[test]
    fn rejected_alphabet_keeps_unclosed_bare_command_group() {
        for tex in [r"\mathbb\hat{\alpha", r"\mathbb \hat{R}  {{\alpha"] {
            assert_eq!(shown(&format!("${tex}$")), tex);
        }
        assert_eq!(shown(r"$x^\mathbb\hat{\alpha$"), r"x^\mathbb\hat{\alpha");
    }

    #[test]
    fn half_typed_and_escaped_input_shows_what_is_there() {
        // An unclosed group adds no brace of its own.
        assert_eq!(shown(r"$x^{2$"), "x^{2");
        // An escaped `&` in a matrix is a character, not a column.
        assert_eq!(shown(r"$\begin{pmatrix} a \& b \end{pmatrix}$"), "( a & b )");
        // An escaped `$` is inside the math, not its end.
        assert_eq!(shown(r"$a\$b$"), "a$b");
    }

    #[test]
    fn math_block_lines_keep_their_indentation() {
        assert_eq!(shown_in(r"  \frac{a}{b}", &Carry::from(Open::InMath)), "  a⁄b");
        assert_eq!(shown_in(r"  x = 1 $$", &Carry::from(Open::InMath)), "  x = 1");
        assert_eq!(shown("  $$ x"), "  x");
    }

    #[test]
    fn a_matrix_closed_on_a_later_line_still_opens_here() {
        assert_eq!(shown("$$\\begin{pmatrix} a & b$$"), "( a    b");
    }

    #[test]
    fn multiline_math_block_renders() {
        assert_eq!(shown_in("$$", &Carry::default()), "");
        assert_eq!(
            shown_in("\\nabla \\cdot \\vec{B} = 0", &Carry::from(Open::InMath)),
            "∇ · B⃗ = 0"
        );
        assert_eq!(shown_in("$$", &Carry::from(Open::InMath)), "");
    }

    #[test]
    fn heading_marker_hidden() {
        assert_eq!(shown("## Title"), "Title");
        assert_eq!(shown("# A **bold** head"), "A bold head");
    }

    #[test]
    fn quote_becomes_bar() {
        // Default quote_bar glyph is `▎`.
        assert_eq!(shown("> quoted"), "▎ quoted");
    }

    /// A nested quote keeps its depth: one bar per level, not one bar total.
    #[test]
    fn nested_quotes_show_one_bar_per_level() {
        assert_eq!(shown("> > deep"), "▎ ▎ deep");
        assert_eq!(shown(">>> deeper"), "▎ ▎ ▎ deeper");
    }

    /// Fence delimiters conceal to a rule the width of the measure, so a code
    /// block reads as a block without its backticks shouting.
    #[test]
    fn fence_delimiters_become_a_rule() {
        let open = shown("```rust");
        assert_eq!(display_width(&open), MEASURE);
        assert!(!open.contains('`'));
        // The closing fence needs the carry state that says we are inside one.
        let close = shown_in(
            "```",
            &Carry::from(Open::InFence { fence: "```".into(), lang: None, cont: Default::default(), base: 0 }),
        );
        assert_eq!(display_width(&close), MEASURE);
    }

    /// A rule is sized by the cells the wrapper counts: a tab in the glyph
    /// reaches its stop, so `─\t` at tab width 4 is 4 cells a copy.
    #[test]
    fn a_rule_counts_a_tab_in_its_glyph_to_the_stop() {
        assert_eq!(rule("\u{2500}\t", 8, 4), "\u{2500}\t\u{2500}\t");
        assert_eq!(rule("\u{2500}\t", 9, 4), "\u{2500}\t\u{2500}\t");
        assert_eq!(rule("\u{2500}", 5, 4), "\u{2500}".repeat(5));
        // At least one copy, however narrow; none to repeat when empty.
        assert_eq!(rule("\u{2500}\t", 2, 4), "\u{2500}\t");
        assert_eq!(rule("", 8, 4), "");
    }

    /// The bar and the box wear their own theme colors, not the dim marker
    /// style of the source characters they stand in for.
    #[test]
    fn replacement_glyphs_carry_their_own_color() {
        let theme = Theme::default();
        let styled = |line: &str| {
            let spans = vec![StyledSpan {
                range: 0..line.chars().count(),
                style: Style::fg(Color::None),
            }];
            map(line).render(line, &spans).1
        };
        assert_eq!(styled("> quoted")[0].style.fg, theme.quote_bar);
        // The tick is the line's first span now — it replaces `- [x] ` whole.
        assert_eq!(styled("- [x] done")[0].style.fg, theme.task_done);
    }

    /// Each shown char keeps the style of the span over its source char as
    /// `render` walks the sorted spans in step with the line: past a gap, an
    /// empty span, and a span that ends just before a shown char.
    #[test]
    fn rendered_chars_keep_their_source_style() {
        let line = "a **b** c **d** e";
        let st = |n: u8| Style::fg(Color::Indexed(n));
        let spans = vec![
            StyledSpan { range: 0..2, style: st(1) },
            StyledSpan { range: 3..3, style: st(9) },
            StyledSpan { range: 3..7, style: st(2) },
            StyledSpan { range: 10..17, style: st(3) },
        ];
        let (text, out) = map(line).render(line, &spans);
        assert_eq!(text, "a b c d e");
        // Display col -> source col, for this line's two hidden `**` pairs.
        let source = [0, 1, 4, 7, 8, 9, 12, 15, 16];
        for (disp, &src) in source.iter().enumerate() {
            let want = spans
                .iter()
                .find(|s| s.range.start <= src && src < s.range.end)
                .map_or(Color::None, |s| s.style.fg);
            let got = out.iter().find(|s| s.range.contains(&disp)).map(|s| s.style.fg);
            assert_eq!(got, Some(want), "display col {disp}");
        }
    }

    /// A list should LOOK like a list: `- ` and `* ` become a bullet, one char
    /// for one char, so the text stays in its content column either way.
    #[test]
    fn list_marker_becomes_a_bullet() {
        assert_eq!(shown("- item"), "• item");
        assert_eq!(shown("* item"), "• item");
        assert_eq!(shown("+ item"), "• item");
        // Sub-lists alternate to the hollow bullet (helper tab_width is 2).
        assert_eq!(shown("  - nested"), "│ ◦ nested");
        assert_eq!(shown("    - deeper"), "│ │ • deeper");
        // An ordinal is content, not markup — a numbered list keeps its number.
        assert_eq!(shown("1. item"), "1. item");
        assert_eq!(shown("12) item"), "12) item");
        // A task's checkbox IS its bullet, standing in the same column.
        assert_eq!(shown("- [ ] todo"), "☐ todo");
        // The marker swap is width-preserving. (A task box is not — `[ ]` is
        // three chars for one glyph — which is how it has always rendered.)
        for line in ["- item", "  - nested", "1. item"] {
            assert_eq!(shown(line).chars().count(), line.chars().count(), "{line:?}");
        }
    }

    /// Turning the glyph off falls back to the blank, never to a shifted line.
    #[test]
    fn an_empty_bullet_glyph_still_holds_the_column() {
        let glyphs = GlyphConfig {
            bullet: String::new(),
            ..GlyphConfig::default()
        };
        let theme = Theme::default();
        let map = ConcealMap::build(
            "- item",
            &BlockKind::ListItem { depth: 0, marker: Marker::Dash, checked: None },
            &[],
            &ConcealCtx { glyphs: &glyphs, theme: &theme, measure: MEASURE, tab_width: 2 },
        );
        assert_eq!(map.display_text("- item"), "  item");
    }

    /// Each completed indent level trades its first space for the
    /// guide glyph, one char for one char (the helper's tab_width is 2).
    #[test]
    fn indent_guides_replace_a_space_per_level() {
        assert_eq!(shown("    - nested"), "│ │ • nested");
        assert_eq!(shown("  - one level"), "│ ◦ one level");
        assert_eq!(shown("- flush"), "• flush", "no indent, no guides");
        // Width is preserved exactly, so the text does not move when the
        // line turns active.
        for line in ["    - nested", "  - one level"] {
            assert_eq!(shown(line).chars().count(), line.chars().count());
        }
    }

    /// A tab is one char but the cells to its stop; its guide is the glyph
    /// padded to those cells, so a tab-indented item shows the guides a
    /// space-indented one does, in the same cells.
    #[test]
    fn indent_guides_fill_a_tab() {
        // Two tabs are two levels (a tab is tab_width columns, 2 here), so
        // the bullet is the one `    - nested` wears.
        assert_eq!(shown("\t\t- tabbed"), "│ │ • tabbed");
        assert_eq!(shown("\t- tabbed"), "│ ◦ tabbed");
        assert_eq!(shown("\t\t- tabbed"), shown("    - tabbed"));
        // A level that starts inside a tab has no guide of its own; the tab
        // carries the one it starts.
        assert_eq!(shown(" \t - odd"), "│\t • odd");
    }

    #[test]
    fn task_checkbox_becomes_a_box_or_tick() {
        // Default glyphs are the portable ballot boxes ☐ / ☑. The box replaces
        // the WHOLE `- [ ] ` prefix, so it stands in the bullet's own column
        // and a task lines up with its plain siblings.
        assert_eq!(shown("- [ ] todo"), "☐ todo");
        assert_eq!(shown("- [x] done"), "☑ done");
        assert_eq!(shown("* [ ] starred"), "☐ starred");
        // An ordered task keeps its number in front of the box.
        assert_eq!(shown("1. [ ] first"), "1. ☐ first");
    }

    /// Each guide on a tab is sized from the width the guides before it
    /// reached, not by measuring the indent again: ten thousand leading tabs
    /// build their map in linear time.
    #[test]
    fn a_deep_tab_indent_builds_its_guides_in_linear_time() {
        let line = format!("{}- x", "\t".repeat(10_000));
        let t = std::time::Instant::now();
        let shown = shown(&line);
        let elapsed = t.elapsed();
        assert!(elapsed < std::time::Duration::from_millis(500), "{elapsed:?}");
        // At tab_width 2 each tab is the guide and one space.
        assert!(shown.starts_with(&"\u{2502} ".repeat(10_000)), "{:?}", &shown[..40]);
    }

    /// The concealed bars' spaces are break points the compact source lacks.
    #[test]
    fn prefix_breaks_are_the_spaces_only_the_concealed_form_has() {
        let breaks = |line: &str| map(line).prefix_breaks(line);
        assert_eq!(breaks(">>text"), [1, 2]);
        assert_eq!(breaks("> >text"), [3]);
        assert!(breaks("> > text").is_empty());
        assert!(breaks("- item").is_empty());
        assert!(breaks("plain text").is_empty());
        // Leading math counts here, though it doesn't shift the gutter.
        assert_eq!(breaks("- $abcdefghij\\,$tail"), [15]);
    }

    /// The reveal shift the active line has to give back: `layout.stable_gutter`
    /// uses the signed width difference to keep the body text in place.
    /// Every leading op counts toward it.
    #[test]
    fn leading_shift_covers_the_whole_marker_run() {
        let shift = |line: &str| map(line).leading_shift(line, 2);
        assert_eq!(shift("## Title"), 3, "`## ` is hidden outright");
        assert_eq!(shift("- item"), 0, "a bullet swaps one char for one");
        assert_eq!(shift("> quoted"), 0, "`> ` becomes a bar of the same width");
        assert_eq!(shift(">>- item"), -2);
        assert_eq!(shift("> >- item"), -1);
        assert_eq!(shift(">>- [ ] todo"), 2, "the wider bars offset the narrower checkbox");
        // `- [ ] ` (5 cells) down to one box.
        assert_eq!(shift("- [ ] todo"), 4);
        // Indent guides come first and cost nothing; the task prefix still counts.
        assert_eq!(shift("  - [ ] nested"), 4);
        // The run stops at the body: an inline marker further along the line
        // does not pull the text sideways.
        assert_eq!(shift("a **bold** word"), 0);
        // A rule is replaced whole and has no body to align.
        assert_eq!(shift("---"), 0);
    }

    /// Only BLOCK markers shift a revealed line. An inline op ends the run
    /// wherever it sits, even first on the line, so math, emphasis, a code
    /// span or a link conceal as part of the text and move nothing.
    #[test]
    fn leading_shift_stops_at_the_first_inline_op() {
        let shift = |line: &str| map(line).leading_shift(line, 2);
        // Display math: `$$E = mc^2$$` used to shift by its 5-cell TeX gain.
        assert_eq!(shown("$$E = mc^2$$"), "E = mc²");
        assert_eq!(shift("$$E = mc^2$$"), 0);
        assert_eq!(shift("$$\\frac{a}{b} + \\sum_{i=0}^{n} x_i^2 + \\int_0^1 f(x)\\,dx$$"), 0);
        // Inline math first on the line.
        assert_eq!(shift("$\\alpha$ decay"), 0);
        // Block markers in front of the math still count, the math does not.
        assert_eq!(shift("## $\\alpha$ decay"), 3, "the `## ` only");
        assert_eq!(shift("- $x^2$ grows"), 0, "the bullet, one for one");
        assert_eq!(shift("> $x$"), 0, "the bar, one for one");
        assert_eq!(shift("> - $x$"), 0);
        assert_eq!(shift("- [ ] $x$ todo"), 4, "the task prefix only");
        // Leading inline markup: the text moves right as its markers return.
        assert_eq!(shift("**Note:** read this"), 0);
        assert_eq!(shift("*em* then"), 0);
        assert_eq!(shift("`code` first"), 0);
        assert_eq!(shift("[link](url) first"), 0);
        assert_eq!(shift("## **Bold** title"), 3);
        assert_eq!(shift("- **a** b"), 0);
        assert_eq!(shift("- [ ] **a** b"), 4);
        // A display block's own lines, delimiters included.
        let math = Carry { open: Open::InMath, ..Default::default() };
        let inside = |line: &str| map_in(line, &math).leading_shift(line, 2);
        assert_eq!(inside("\\alpha + \\beta"), 0);
        assert_eq!(inside("$$"), 0);
    }

    #[test]
    fn source_col_inverts_the_display() {
        // "## Title" conceals "## " -> display "Title".
        let line = "## Title";
        let m = map(line);
        assert_eq!(m.source_col(line, 0, 2), 3); // display 'T' -> source col 3
        assert_eq!(m.source_col(line, 1, 2), 4); // 'i' -> 4
        // "a **bold** b" -> display "a bold b"; display col 2 = 'b' of bold.
        let line = "a **bold** b";
        let m = map(line);
        assert_eq!(m.source_col(line, 0, 2), 0); // 'a'
        assert_eq!(m.source_col(line, 2, 2), 4); // 'b' of bold is source col 4
    }

    /// Wide characters are measured in CELLS, so a click past a CJK glyph lands
    /// on the character it looks like it landed on.
    #[test]
    fn source_col_measures_wide_characters() {
        // "**b** 世界x": display "b 世界x" — 世 and 界 are two cells each.
        let line = "**b** 世界x";
        let m = map(line);
        assert_eq!(m.source_col(line, 0, 2), 2); // 'b'
        assert_eq!(m.source_col(line, 2, 2), 6); // 世 starts at display col 2
        assert_eq!(m.source_col(line, 3, 2), 6); // its second cell is still 世
        assert_eq!(m.source_col(line, 4, 2), 7); // 界
        assert_eq!(m.source_col(line, 6, 2), 8); // 'x'
    }

    /// A line separator is drawn as a one-cell `↵`, inside replaced text
    /// (inline math keeps it) as anywhere else, so a click past it is counted
    /// with that cell.
    #[test]
    fn source_col_counts_a_separator_in_replaced_text() {
        // `\alpha` makes the math one `Replace` of the whole inside: 1..9.
        let line = "$\\alpha\u{2028}b$ x";
        assert_eq!(shown(line), "\u{3b1}\u{2028}b x");
        let m = map(line);
        assert_eq!(m.source_col(line, 2, 2), 1, "inside the math lands on its start");
        assert_eq!(m.source_col(line, 3, 2), 10, "the space after it");
        assert_eq!(m.source_col(line, 4, 2), 11, "the x");
    }

    #[test]
    fn ops_are_sorted_and_non_overlapping() {
        let m = map("## a **b** `c` [d](e) #f");
        let mut last = 0;
        for op in &m.ops {
            assert!(op.range().start >= last, "overlap in {:?}", m.ops);
            last = op.range().end;
        }
    }
}

// The conceal map for a line is cached alongside the rest of that line's parse
// in `render::cache::RenderCache`, which keeps ONE cache instead of several
// keyed the same way. The active set does not invalidate those entries: a
// concealed and a raw line are two views of one parse, so cursor movement only
// re-picks the view.
