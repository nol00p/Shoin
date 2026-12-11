//! Which lines of the current document show their Markdown source, and the
//! cursor on a line that does not.
//!
//! With `layout.reveal = "insert"` (the default) Normal mode draws the
//! cursor's line rendered, as every other line: the source shows in Insert
//! mode, over a Visual selection, on the lines `:s///c` asks about, and on
//! a line a search hit landed in hidden text of. `"cursor"` keeps the
//! cursor's line raw in every mode. Neovim's `conceallevel=2` with
//! `concealcursor=n`, except that the cursor never rests on a hidden
//! character: it moves over the text as it is seen.

use crate::input::mode::Mode;
use crate::render::conceal::{ActiveSet, ConcealMap};
use crate::render::pane::PaneId;
use crate::text::cursor::Cursor;
use crate::text::motion::{self, Motion};

use super::App;

/// When the cursor's line shows its source (`layout.reveal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reveal {
    /// In Insert mode only. Normal mode draws it rendered.
    Insert,
    /// In every mode, as earlier versions did.
    Cursor,
}

impl Reveal {
    /// The setting's value, as written in `layout.reveal` or `:set reveal`.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "insert" => Some(Reveal::Insert),
            "cursor" => Some(Reveal::Cursor),
            _ => None,
        }
    }

    /// The word for it, as `parse` reads it.
    pub fn label(self) -> &'static str {
        match self {
            Reveal::Insert => "insert",
            Reveal::Cursor => "cursor",
        }
    }
}

/// A line a search revealed, its hit being in hidden text (a link's address,
/// a marker). It shows its source while the cursor stays on it, in the pane
/// and document searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Revealed {
    pane: PaneId,
    doc: usize,
    line: usize,
}

/// Where the cursor may rest on a rendered line: on what is drawn, past the
/// line's block markers and the blanks after them.
struct Rests {
    map: ConcealMap,
    /// `ConcealMap::body_start`, or 0.
    body: usize,
    len: usize,
}

impl Rests {
    /// `ConcealMap::drawn_at`, before the body nowhere.
    fn drawn_at(&self, col: usize) -> Option<usize> {
        if col < self.body {
            return None;
        }
        self.map.drawn_at(col)
    }

    fn rests_on(&self, col: usize) -> bool {
        self.drawn_at(col) == Some(col)
    }

    /// The columns the cursor may rest on, in order.
    fn cols(&self) -> Vec<usize> {
        (0..self.len).filter(|&c| self.rests_on(c)).collect()
    }
}

/// Which way a cursor left on a hidden character looks first for one it
/// can rest on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toward {
    Back,
    Forward,
}

impl App {
    /// `layout.reveal`, read as its default when it is not a word it takes
    /// (the config check names it on startup).
    pub(crate) fn reveal(&self) -> Reveal {
        Reveal::parse(&self.config.layout.reveal).unwrap_or(Reveal::Insert)
    }

    /// Whether the current document conceals at all: live preview on, in a
    /// buffer that has markup to conceal.
    fn conceals(&self) -> bool {
        self.config.layout.conceal && self.buffer.syntax.draws_math()
    }

    /// Whether the mode draws the cursor's line rendered, unless a search
    /// revealed it: editing, in a mode that edits nothing under the cursor,
    /// with `reveal = "insert"`. `:` and `/` keep the line as Normal drew it.
    pub(super) fn renders_cursor_line(&self) -> bool {
        !self.view
            && self.conceals()
            && self.reveal() == Reveal::Insert
            && matches!(self.mode, Mode::Normal | Mode::Command(_) | Mode::Search { .. } | Mode::Prompt(_))
    }

    /// The line a search revealed, while it holds in the focused pane.
    fn search_revealed(&self) -> Option<usize> {
        self.revealed.filter(|r| (r.pane, r.doc) == (self.focus_pane, self.current())).map(|r| r.line)
    }

    /// Whether `line` of the current document is drawn rendered (concealed)
    /// this frame, the cursor's line included: false for the lines in the
    /// active set, and for every line with concealment off.
    pub(crate) fn line_rendered(&self, line: usize) -> bool {
        self.conceals() && !self.active_set(self.anchor).contains(line)
    }

    /// Whether the cursor's line is rendered right now: Normal mode (or `:`,
    /// `/`) with `reveal = "insert"` and concealment on, and no search
    /// revealed it. Never in Insert, Visual or `:s///c`. In read-only mode,
    /// where every line conceals, whether the cursor's does.
    pub(crate) fn cursor_line_rendered(&self) -> bool {
        if self.view {
            return self.line_rendered(self.buffer.cursor.line);
        }
        self.renders_cursor_line() && self.search_revealed() != Some(self.buffer.cursor.line)
    }

    /// The active set while Normal mode renders the cursor's line: only a
    /// line a search revealed, widened over its display block by the caller.
    pub(super) fn rendered_active_set(&self) -> ActiveSet {
        match self.search_revealed() {
            Some(line) => ActiveSet { start: line, end: line },
            None => ActiveSet::none(),
        }
    }

    /// After a search moved the cursor in edit mode: reveal its line when it
    /// landed on a character the line hides.
    pub(super) fn reveal_search_hit(&mut self) {
        self.revealed = None;
        if self.view || !self.renders_cursor_line() {
            return;
        }
        let at = self.buffer.cursor;
        if !self.rests_at(at) {
            self.revealed = Some(Revealed { pane: self.focus_pane, doc: self.current(), line: at.line });
        }
    }

    /// Once per input: a search's reveal ends when the cursor leaves its
    /// line, and in Normal mode the cursor on a rendered line is moved off a
    /// hidden character, onto the nearest it can rest on, looking forward
    /// first: where its caret is drawn. An undo, a mouse click or a line
    /// motion can leave it on one. Esc out of Insert looks back, as its step
    /// back means: `**bold**` typed and left ends on the d.
    pub(super) fn settle_reveal(&mut self) {
        let here = (self.focus_pane, self.current(), self.buffer.cursor.line);
        if self.revealed.is_some_and(|r| (r.pane, r.doc, r.line) != here) {
            self.revealed = None;
        }
        let left_insert = std::mem::replace(&mut self.was_insert, matches!(self.mode, Mode::Insert));
        if matches!(self.mode, Mode::Normal) && !self.view && self.cursor_line_rendered() {
            self.rest_cursor(if left_insert { Toward::Back } else { Toward::Forward }, left_insert);
        }
    }

    /// Whether the cursor may stand on `at`: anywhere on a line shown raw;
    /// on a rendered line, only on what is drawn ([`Rests`]), unless the
    /// line has nowhere to rest (a rule, an empty list item), where anywhere
    /// will do. For the current document in edit mode.
    pub(super) fn rests_at(&self, at: Cursor) -> bool {
        self.drawn_at(at) == Some(at.col)
    }

    /// Where the cursor rests for `at` ([`Rests::drawn_at`]): itself on a
    /// line shown raw or with nowhere to rest, the start of the inline text
    /// drawn in its place inside one, `None` on a hidden character.
    fn drawn_at(&self, at: Cursor) -> Option<usize> {
        match self.rests(at.line) {
            Some(rests) if at.col < rests.len => rests.drawn_at(at.col),
            _ => Some(at.col),
        }
    }

    /// The columns of `line` the cursor may rest on, in order, while Normal
    /// mode renders it; `None` when it is shown raw or has nowhere to rest,
    /// and every column will do.
    fn rest_cols(&self, line: usize) -> Option<Vec<usize>> {
        Some(self.rests(line)?.cols())
    }

    /// Where the cursor may rest on `line` while Normal mode renders it:
    /// `None` when it is shown raw, or has nowhere to rest.
    fn rests(&self, line: usize) -> Option<Rests> {
        if !self.renders_cursor_line() || self.search_revealed() == Some(line) {
            return None;
        }
        let (source, map) = crate::render::cache::line_conceal(self, line)?;
        let rests = Rests { body: map.body_start(&source).unwrap_or(0), len: source.chars().count(), map };
        (0..rests.len).any(|c| rests.rests_on(c)).then_some(rests)
    }

    /// Move the cursor off a hidden character of its rendered line, onto the
    /// nearest one it can rest on, looking `toward` first. `goal` sets the
    /// column `j` and `k` keep, as a horizontal motion does; a vertical one
    /// keeps its own.
    fn rest_cursor(&mut self, toward: Toward, goal: bool) {
        let at = self.buffer.cursor;
        let Some(rests) = self.rests(at.line) else { return };
        if at.col >= rests.len {
            return;
        }
        let col = match rests.drawn_at(at.col) {
            Some(col) if col == at.col => return,
            // Inside math drawn in its place: on the math.
            Some(col) => col,
            None => {
                let cols = rests.cols();
                let i = cols.partition_point(|&c| c < at.col);
                let after = cols.get(i).copied();
                let before = i.checked_sub(1).map(|i| cols[i]);
                let Some(col) = (match toward {
                    Toward::Forward => after.or(before),
                    Toward::Back => before.or(after),
                }) else {
                    return;
                };
                col
            }
        };
        if goal {
            self.buffer.cursor.set_col(col);
        } else {
            self.buffer.cursor.col = col;
        }
    }

    /// A cursor motion in Normal mode on a rendered line, made over the text
    /// as it is drawn: `h` and `l` step over the characters the cursor can
    /// rest on, and the word motions go on past a word that is all hidden
    /// (`**`, a link's `](url)`). True when `m` was handled here; the other
    /// motions are made as on raw text, and [`App::rest_after_move`] then
    /// moves the cursor off a hidden character.
    pub(super) fn rendered_move(&mut self, m: Motion, count: usize) -> bool {
        if !matches!(self.mode, Mode::Normal) || self.view {
            return false;
        }
        // From where the caret is drawn: a cursor still on a hidden character
        // (a file opened on a heading's `#`) is drawn on the one after it.
        if matches!(m, Motion::Left | Motion::Right | Motion::WordForward { .. } | Motion::WordBack { .. } | Motion::WordEnd { .. }) {
            self.rest_cursor(Toward::Forward, false);
        }
        match m {
            Motion::Left | Motion::Right => {
                let at = self.buffer.cursor;
                let Some(cols) = self.rest_cols(at.line) else { return false };
                let i = cols.partition_point(|&c| c < at.col);
                let col = if m == Motion::Left {
                    // The rest before the cursor, `count` back, as far as the first.
                    match i.checked_sub(count.min(i)) {
                        Some(j) if j < i => cols[j],
                        _ => return true,
                    }
                } else {
                    // On a rest, the next one is past it; off one, `i` is
                    // already the next.
                    let on = cols.get(i) == Some(&at.col);
                    let from = if on { i + 1 } else { i };
                    if from >= cols.len() {
                        return true;
                    }
                    cols[(from + count - 1).min(cols.len() - 1)]
                };
                self.buffer.cursor.set_col(col);
                true
            }
            Motion::WordForward { .. } | Motion::WordBack { .. } | Motion::WordEnd { .. } => {
                if !self.renders_cursor_line() {
                    return false;
                }
                let page = self.viewport_height();
                let tab = self.config.editor.tab_width;
                'count: for _ in 0..count {
                    // A step that lands on a hidden word takes another, as
                    // many as the hidden words in a row; a step that cannot
                    // move ends the motion where it is. One inside math drawn
                    // in place of its source lands on what is drawn, its
                    // start, unless that is where the word began.
                    let start = self.buffer.cursor;
                    loop {
                        let from = self.buffer.cursor;
                        let Some(res) = motion::resolve(&self.buffer, m, 1, page, false, tab) else { break 'count };
                        if (res.target.line, res.target.col) == (from.line, from.col) {
                            break 'count;
                        }
                        self.buffer.cursor = res.target;
                        let drawn = self.drawn_at(res.target);
                        if let Some(col) = drawn.filter(|&c| (res.target.line, c) != (start.line, start.col)) {
                            self.buffer.cursor.set_col(col);
                            break;
                        }
                    }
                }
                let toward = if matches!(m, Motion::WordBack { .. }) { Toward::Back } else { Toward::Forward };
                self.rest_cursor(toward, true);
                true
            }
            _ => false,
        }
    }

    /// After any other cursor motion in Normal mode: off a hidden character
    /// of a rendered line. `$` looks back (the last character drawn), the
    /// rest forward. A line motion keeps its goal column.
    pub(super) fn rest_after_move(&mut self, m: Motion) {
        if !matches!(self.mode, Mode::Normal) || self.view {
            return;
        }
        let toward = if m == Motion::LineEnd { Toward::Back } else { Toward::Forward };
        let horizontal = matches!(
            m,
            Motion::LineStart | Motion::LineFirstNonBlank | Motion::FindChar { .. } | Motion::RepeatFind { .. }
        );
        self.rest_cursor(toward, horizontal);
    }
}
